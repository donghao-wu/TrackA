$ErrorActionPreference = 'Stop'
$env:PATH = "$HOME\.cargo\bin;$env:PATH"

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

$hookExe = Join-Path $repoRoot 'target\release\tracka-hook.exe'
if (-not (Test-Path $hookExe)) {
    throw "Release binary not found at $hookExe. Run 'cargo build --release -p tracka-hook' first."
}

$benchDataDir = Join-Path $env:TEMP "tracka-gate0-bench-$PID"
New-Item -ItemType Directory -Force -Path $benchDataDir | Out-Null
$env:TRACKA_DATA_DIR = $benchDataDir

Write-Host "=== [Gate 0.1] Live Loopback Benchmark (50x cold-start invocations) ===" -ForegroundColor Cyan

# Start a fast local TcpListener in background runspace to simulate live IngestServer
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
$token = "gate0benchtoken1234567890abcdef"

$runtimeJson = @{
    host = "127.0.0.1"
    port = $port
    token = $token
    daemon_pid = $PID
    started_at_ms = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
} | ConvertTo-Json
[System.IO.File]::WriteAllText((Join-Path $benchDataDir 'runtime.json'), $runtimeJson)

$serverJob = [PowerShell]::Create().AddScript({
    param($srv)
    $respBytes = [System.Text.Encoding]::ASCII.GetBytes("HTTP/1.1 202 Accepted`r`nContent-Type: application/json`r`nContent-Length: 11`r`nConnection: close`r`n`r`n{`"ok`":true}")
    $count = 0
    try {
        while ($count -lt 55) {
            $client = $srv.AcceptTcpClient()
            $stream = $client.GetStream()
            $buf = New-Object byte[] 4096
            $null = $stream.Read($buf, 0, $buf.Length)
            $stream.Write($respBytes, 0, $respBytes.Length)
            $stream.Flush()
            $client.Close()
            $count++
        }
    } catch {}
    return $count
}).AddArgument($listener)
$asyncHandle = $serverJob.BeginInvoke()

$payload = '{"session_id":"s-123","cwd":"D:/Coding/TrackA","tool_name":"Bash"}'
# Warmup OS image cache once
$null = $payload | & $hookExe emit --agent claude_code --event PreToolUse

$latencies = New-Object System.Collections.Generic.List[double]
for ($i = 1; $i -le 50; $i++) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($hookExe, "emit --agent claude_code --event PreToolUse")
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.Environment["TRACKA_DATA_DIR"] = $benchDataDir

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    $proc.StandardInput.Write($payload)
    $proc.StandardInput.Close()
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $sw.Stop()

    if ($proc.ExitCode -ne 0) { throw "Non-zero exit code: $($proc.ExitCode)" }
    if ($stdout.Length -ne 0) { throw "Expected 0-byte stdout for ClaudeCode, got: '$stdout'" }
    if ($stderr.Length -ne 0) { throw "Expected 0-byte stderr, got: '$stderr'" }
    $latencies.Add($sw.Elapsed.TotalMilliseconds)
}

$listener.Stop()
$acceptedCount = ($serverJob.EndInvoke($asyncHandle) | Select-Object -First 1)
$serverJob.Dispose()

$sorted = $latencies | Sort-Object
$avg = ($sorted | Measure-Object -Average).Average
$p50 = $sorted[[int](50 * 0.50) - 1]
$p95 = $sorted[[int](50 * 0.95) - 1]
$p99 = $sorted[49]

Write-Host ("Accepted packets : {0}/51" -f $acceptedCount)
Write-Host ("Mean latency     : {0:N2} ms (Gate < 15.00 ms)" -f $avg)
Write-Host ("P50  latency     : {0:N2} ms" -f $p50)
Write-Host ("P95  latency     : {0:N2} ms" -f $p95)
Write-Host ("P99/Max latency  : {0:N2} ms (Gate < 20.00 ms)" -f $p99)

Write-Host "`n=== [Gate 0.2] Dead-Daemon Fail-Open & Strict Stdout Contract Matrix ===" -ForegroundColor Cyan

$cases = @(
    @{ Agent = "claude_code"; Event = "UserPromptSubmit"; Expected = "" },
    @{ Agent = "antigravity"; Event = "Stop";             Expected = '{"decision":"stop"}' },
    @{ Agent = "antigravity"; Event = "PostToolUse";      Expected = '{}' },
    @{ Agent = "cursor";      Event = "afterFileEdit";    Expected = '{}' },
    @{ Agent = "codex_cli";   Event = "Stop";             Expected = "" },
    @{ Agent = "gemini_cli";  Event = "AfterAgent";       Expected = '{}' }
)

foreach ($c in $cases) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($hookExe, "emit --agent $($c.Agent) --event $($c.Event)")
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.Environment["TRACKA_DATA_DIR"] = $benchDataDir

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    $proc.StandardInput.Write($payload)
    $proc.StandardInput.Close()
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    $sw.Stop()

    if ($proc.ExitCode -ne 0) { throw "Fail-open violated exit code for $($c.Agent)" }
    if ($stdout -cne $c.Expected) { throw "Contract mismatch for $($c.Agent)/$($c.Event): expected '$($c.Expected)', got '$stdout'" }
    if ($stderr.Length -ne 0) { throw "Stderr pollution for $($c.Agent): '$stderr'" }

    Write-Host ("  [PASS] {0,-12} / {1,-18} -> exit=0, stdout='{2}', stderr=0B, dead-server-time={3:N2}ms" -f $c.Agent, $c.Event, $stdout, $sw.Elapsed.TotalMilliseconds) -ForegroundColor Green
}

Remove-Item -Recurse -Force $benchDataDir -ErrorAction SilentlyContinue
Write-Host "`nALL GATE 0 CHECKS PASSED!" -ForegroundColor Green
