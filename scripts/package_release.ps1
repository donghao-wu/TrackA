Param(
    [switch]$SkipInstaller
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

if (Test-Path "$HOME\.cargo\bin") {
    $env:PATH = "$HOME\.cargo\bin;$env:PATH"
}

Write-Host "==> [1/4] Building zero-tokio release hook CLI (tracka-hook.exe)..." -ForegroundColor Cyan
cargo build --release -p tracka-hook
if ($LASTEXITCODE -ne 0) { throw "tracka-hook release build failed" }

$HookExe = Join-Path $RepoRoot "target\release\tracka-hook.exe"
if (-not (Test-Path $HookExe)) {
    throw "Expected $HookExe not found"
}

Write-Host "==> [2/4] Running workspace verification tests..." -ForegroundColor Cyan
cargo test --workspace
if ($LASTEXITCODE -ne 0) { throw "Workspace tests failed" }

$BundleConfig = Join-Path $RepoRoot "src-tauri\tauri.bundle.windows.json"

if ($SkipInstaller) {
    Write-Host "==> [3/4] Building embedded TrackA desktop release binary (--no-bundle)..." -ForegroundColor Cyan
    npx tauri build --no-bundle --config $BundleConfig
    if ($LASTEXITCODE -ne 0) { throw "tauri build --no-bundle failed" }
} else {
    Write-Host "==> [3/4] Building TrackA Windows installers (NSIS / MSI) + embedded binary..." -ForegroundColor Cyan
    npx tauri build --config $BundleConfig
    if ($LASTEXITCODE -ne 0) { throw "tauri installer build failed" }
}

Write-Host "==> [4/4] Packaging portable release archive..." -ForegroundColor Cyan
$OutDir = Join-Path $RepoRoot "target\release\portable"
if (Test-Path $OutDir) { Remove-Item -Recurse -Force $OutDir }
New-Item -ItemType Directory -Path $OutDir | Out-Null

Copy-Item (Join-Path $RepoRoot "target\release\tracka-desktop.exe") (Join-Path $OutDir "TrackA.exe")
Copy-Item $HookExe (Join-Path $OutDir "tracka-hook.exe")

$ZipPath = Join-Path $RepoRoot "target\release\TrackA-windows-x64-portable.zip"
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path "$OutDir\*" -DestinationPath $ZipPath

Write-Host "Release artifacts ready:" -ForegroundColor Green
Write-Host "  Portable ZIP: $ZipPath" -ForegroundColor Green
if (-not $SkipInstaller) {
    Write-Host "  Installers:   $RepoRoot\target\release\bundle\" -ForegroundColor Green
}
