<p align="right">
  <strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.ja.md">日本語</a>
</p>

<p align="center">
  <img src="./assets/readme/en/hero.svg" width="100%" alt="TrackA: multi-agent desktop session radar and 3-second context recovery HUD for Windows, macOS, and WSL2, showing a non-activating floating capsule, high-risk command approval guard, and session recovery card.">
</p>

<p align="center">
  <a href="https://github.com/donghao-wu/TrackA/releases"><img src="https://img.shields.io/badge/release-v0.5.1-18181b?style=flat-square&labelColor=0e0f12" alt="Release v0.5.1"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20WSL2-18181b?style=flat-square&labelColor=0e0f12" alt="Platforms: Windows, macOS, WSL2">
  <img src="https://img.shields.io/badge/stack-Tauri%20v2%20%C2%B7%20Rust%20%C2%B7%20React%2019-18181b?style=flat-square&labelColor=0e0f12" alt="Built with Tauri v2, Rust, and React 19">
  <img src="https://img.shields.io/badge/tests-136%20passing-142a22?style=flat-square&labelColor=0e0f12&color=3da678" alt="136 workspace tests passing">
  <img src="https://img.shields.io/badge/license-MIT-18181b?style=flat-square&labelColor=0e0f12" alt="MIT License">
</p>

**TrackA** is a local-first desktop session radar and **3-second context recovery HUD** for engineers running multiple AI coding agents concurrently (**Claude Code**, **Antigravity**, **Cursor**, **Codex CLI**, **Gemini CLI**, and custom JSON adapters).

Instead of wrapping your workflow inside another terminal emulator or worktree sandbox, TrackA stays completely out of the way—observing sessions passively through sub-5ms native Rust hooks and surfacing only what needs your attention.

---

## Why TrackA?

Running 4–8 AI coding sessions across terminals, IDEs, and WSL2 introduces **pseudo-concurrency**:

- **Forgotten blockers**: An agent pauses on a shell permission prompt, asks a clarifying question, or finishes early while you are deep in another repository—sitting idle for 30+ minutes.
- **Context thrashing**: Returning to a paused tab forces you to scroll chat logs and run `git diff` just to recall the goal, completed steps, touched files, and next action.
- **Blind switching**: Generic window switchers focus the IDE or terminal app, not the exact session tab waiting on you.

TrackA acts as a **passive external working memory and attention router** with zero focus stealing and zero cloud lock-in.

---

<p align="center">
  <img src="./assets/readme/en/capabilities.svg" width="100%" alt="TrackA four core capabilities: Dynamic Island and stealth HUD, exact session jump and quick reply, local token ledger and live Git diff, and local-first privacy boundary.">
</p>

## Key Capabilities

### 1. Non-Activating Dynamic Island & Stealth HUD
- **Zero focus stealing**: Floating `alwaysOnTop` capsule (`WS_EX_NOACTIVATE` on Windows; native `NSPanel` all-Spaces/fullscreen support on macOS) coexists cleanly with a System Tray / Menu Bar accessory (`LSUIElement`).
- **Customizable presence**: Choose from **4 form factors** (Classic Capsule, Mini Radar Orb, Edge Dock, and macOS Top Notch Island with physical notch wrapping), **4 personas** (Precision Radar, Mecha Eye, Pixel Cat, or Custom Local Image), **6 themes**, **6 font presets**, and **3 synchronized UI scales** (`Ctrl/⌘ + / - / 0`).
- **Hover Peek & Fullscreen Stealth**: Hover the resting capsule to preview live sessions without opening the drawer; auto-hide the calm capsule during fullscreen apps/video while still revealing urgent approval or error alerts transiently.
- **Lifecycle hygiene**: Tightly anchored resizable/fullscreen drawer (`8px` offset beside the resting pill) with configurable inactive-session auto-archive TTL (`2h / 6h / 12h / 24h / off`, default `12h`).

### 2. Decision Queue, 3-Second Context Recovery, Exact Jump & Quick Reply
- **Deterministic local snapshots & scrubbed transcript tail**: Extracts session title, goal, step progress, modified files, git branch, active blocker, recent scrubbed conversation turns (`64 KiB` seek-end reader), folded subagent trees, and inline personal quick-notes directly into SQLite (WAL) with zero LLM cost.
- **Focused Decision Queue (`q`)**: Clears pending approvals, questions, and errors one-at-a-time with inline transcript context before returning to flow.
- **Session-accurate jump**: Uses Win32 COM / UI Automation (Windows Terminal tab switching + Electron/IDE left sidebar session disambiguation with post-switch verification) and macOS Accessibility (`AXUIElement`) to return straight to the target session.
- **Ping-Pong global hotkeys**: Press `Alt+Shift+J` to jump to the highest-priority blocker across all sessions; once cleared, press again to bounce directly back to your previous working window.
- **Risk-gated remote approval & quick reply**:
  - Quote- and subshell-aware lexical risk classifier (`Low` / `Medium` / `High`) highlights destructive or remote-execution commands in crimson.
  - Optional remote approval for Claude Code `PermissionRequest` hooks with a 55-second fail-safe fallback; high-risk commands stay terminal-only by default, or can be explicitly unlocked with mandatory 2-step confirmation (double-click on desktop, native confirmation modal on Feishu).
  - Reply inline via headless `--resume` continuation for idle CLI sessions, or foreground-verified focus-and-paste (`Ctrl+V` / `Cmd+V`, never blind Enter), backed by customizable preset phrases.

### 3. 5-Hour Rolling Quota Radar, Token Telemetry & Live Git Diff
- **Official real-time quota sync & 5h local radar**: Opt-in real-time official quota sync for **Codex CLI** (`chatgpt.com/backend-api/wham/usage` + rollout log fallback), **Claude Code** (v2.1.80+ zero-network `statusLine` capture + OAuth API), **Cursor** (`GetCurrentPeriodUsage` / OS-vault session token), and **Gemini CLI** (`retrieveUserQuota`), paired with the local 5-hour rolling token & 15-minute burn-rate radar (surfaced in both **Usage** and **Hover Peek**).
- **Exact cross-platform token ledger**: Normalized disjoint input, output, and cache-read token accounting across Claude Code, Antigravity, Codex CLI, and Gemini CLI (native + WSL2 with 30-day startup backfill) inside the dedicated **Usage** tab.
- **Context bloat guard**: Flags sessions crossing `120K` / `160K` context tokens and generates compact handoff prompts for fresh sessions.
- **On-demand live Git diff & cross-session briefs**: 5-second cached `git diff --numstat` + untracked file stats, 40-line secret-scrubbed inline unified diff preview, allowlisted IDE file deep-links, cross-session file collision detection, and one-click Markdown handoffs or Daily/Weekly digests.

### 4. Mobile Two-Way Bridge (Feishu/Lark WebSocket + Personal WeChat / Webhook Push)
- **Zero-public-IP Feishu / Lark long connection**: Uses the official outbound `wss://` (`pbbp2`) protocol—zero tunnels, zero public servers, factory-off by default.
- **6-digit `/bind` owner authentication**: Strictly verifies the bound Feishu `open_id` before accepting interactive card approvals (with native confirmation modal for high-risk commands), quoted-card replies, or slash commands (`/status`, `/tail #N`, `/approve #N`, `/deny #N`, `/reply #N <text>`).
- **Personal WeChat & custom HTTPS push**: Optional 1-way mobile alerts via **WxPusher**, **ServerChan Turbo**, or SSRF-pinned custom HTTPS webhooks, paired with selectable push policies (`Always`, manual opt-in `AFK Only` via OS idle detection, or `Manual Query Only`). All tokens live strictly in the OS Credential Vault.

---

<p align="center">
  <img src="./assets/readme/en/workflow.svg" width="100%" alt="TrackA zero-invasion four-stage local pipeline: Native and WSL2 agents emit lifecycle events through a sub-5ms Rust hook relay into the SQLite engine, driving the non-activating desktop HUD.">
</p>

## How It Works

TrackA separates fast hook ingestion, deterministic local state management, OS window automation, and desktop UI into a clean modular workspace:

```text
TrackA/
├── crates/
│   ├── tracka-protocol/   # Shared hook envelopes, FSM types, spool queue & security guards
│   ├── tracka-hook/       # Zero-Tokio single-binary Rust relay (<5ms, strict fail-open)
│   ├── tracka-adapters/   # Built-in adapters, lossless TOML/JSON installers, risk classifier, WSL2 bridge
│   ├── tracka-platform/   # Cross-platform geometry, Win32 UIA / macOS AX focus & OS Credential Vault
│   └── tracka-engine/     # Local ingest server, FSM, SQLite WAL storage, token ledger, Git diff & LLM worker
├── src-tauri/             # Tauri v2 shell (commands, hotkeys, pill/drawer geometry, notifications, tray)
└── src/                   # React 19 + TypeScript + Tailwind CSS v4 HUD (Pill, Drawer, Usage, Settings)
```

---

## Supported Agents & Platforms

| Agent | Integration Method | Windows Native | WSL2 Linux | macOS 12+ |
| :--- | :--- | :---: | :---: | :---: |
| **Claude Code** | Lifecycle hooks + optional low/medium remote approval + `--resume` | Yes | Yes | Yes |
| **Antigravity** | Lifecycle hooks + native session title resolution | Yes | Yes | Yes |
| **Cursor** | Lifecycle hooks + UIA / AX exact session jump | Yes | Yes | Yes |
| **Codex CLI** | Lossless `toml_edit` `notify` chaining + `--resume` | Yes | Yes | Yes |
| **Gemini CLI** | Lifecycle hooks + `--resume` | Yes | Yes | Yes |
| **OpenCode / Windsurf / Cline / Aider** | One-click community JSON presets in Settings | Yes | Yes | Yes |
| **Custom Agents** | Drop declarative `*.json` specs in `~/.tracka/adapters/` and hot-reload | Yes | Yes | Yes |

---

## Quick Start

### Option 1 · Prebuilt Installers
Download the latest Windows (`.exe` NSIS / `.msi`) or macOS (`.dmg`) release from **[GitHub Releases](https://github.com/donghao-wu/TrackA/releases)**.

After launching TrackA, open **Integrations & Settings** (`Ctrl+4` / `⌘+4`) and click **Connect** next to any detected local or WSL2 agent. Existing hooks and configs are automatically backed up before modification and restored cleanly on uninstall.

### Option 2 · Build from Source

**Prerequisites**: Rust stable toolchain (`1.80+`) and Node.js (`20+` / `22+`).

#### Windows (PowerShell)
```powershell
# 1. Install frontend dependencies
npm install

# 2. Build the zero-Tokio hook relay & verify all 136 workspace tests
cargo build --release -p tracka-hook
cargo test --workspace

# 3. Run TrackA in development mode (from a standard desktop terminal)
npm run tauri dev

# 4. Package Windows release installers (NSIS / MSI) & portable archive
powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
```

#### macOS (Apple Silicon & Intel, macOS 12+)
```bash
# 1. Install frontend dependencies
npm install

# 2. Build the zero-Tokio hook relay & verify all workspace tests
cargo build --release -p tracka-hook
cargo test --workspace

# 3. Run TrackA in development mode
npm run tauri dev

# 4. Package macOS .app bundle & .dmg installer
./scripts/package_macos.sh
```

> **macOS Permissions**: TrackA runs as a lightweight Menu Bar accessory (`LSUIElement`) with non-activating Spaces/fullscreen pill support. Grant **System Settings → Privacy & Security → Accessibility** (one-click prompt in **Integrations & Settings**) to enable foreground window title matching, 3-second dwell auto-acknowledge, and exact window jump.

---

## Keyboard Shortcuts

### Global Hotkeys (Live-Rebindable in Settings)
| Default Shortcut | Action |
| :--- | :--- |
| `Alt+Shift+A` | Toggle the main session drawer anywhere on desktop |
| `Alt+Shift+J` | Instant jump to the most urgent blocker; press again when clear for Ping-Pong return |
| `Alt+Shift+P` | Show or hide the floating capsule without hunting in the system tray |

### Drawer Navigation
| Shortcut | Action |
| :--- | :--- |
| `j` / `k` or `↑` / `↓` | Move session selection |
| `1` – `9` | Jump directly to numbered active session |
| `Enter` | Jump to selected session |
| `Space` | Expand or collapse session detail card (Git diff, memory anchor, quick reply) |
| `/` | Focus search & filter bar |
| `c` | Copy sanitized Markdown context handoff for selected session |
| `Ctrl+1..4` / `⌘+1..4` | Switch tabs (Active, History, Usage, Settings) |
| `Ctrl+=/−/0` / `⌘+=/−/0` | Adjust UI typography scale across both pill and drawer |

---

## Privacy & Security Architecture

TrackA is engineered for strict local-first operation:

| Boundary | Guarantee |
| :--- | :--- |
| **Default Network Posture** | **Zero outbound network traffic** out of the box. The 3-source LLM Summary Engine is factory-off. |
| **Optional Cloud BYOK Mode** | HTTPS-only, **SSRF & DNS-rebinding pinned IP validation** (blocks loopback, RFC1918, CGNAT, link-local/IMDS, NAT64/6to4/SIIT), 0 redirects, API keys encrypted in **Windows Credential Manager / macOS Keychain** (never written to plaintext config). |
| **Optional Local Ollama / CLI** | Ollama mode strictly enforces `127.0.0.1` / `[::1]` loopback and never reads cloud vault keys. Local CLI reuse runs inside an empty sandbox directory with `TRACKA_INTERNAL=1` to eliminate hook recursion. |
| **Secret Scrubbing** | Automated redaction of tokens, private keys, and credentials across transcript ingestion, inline Git diff previews, Markdown exports, and outbound LLM prompts. |
| **Hook Reliability** | `tracka-hook` is strictly fail-open (`<5ms`)—even if the desktop daemon is closed, your coding agent never stalls; events spool locally and auto-wake TrackA if enabled. |

---

## Documentation

- [Feasibility & Technical Architecture](./docs/feasibility_and_architecture.md)
- [Product Requirements Document (PRD v0.1)](./docs/PRD.md)
- [PRD Adversarial Review (Red-Team Audit)](./docs/PRD_adversarial_review.md)
- [Detailed Technical Blueprint (v0.1)](./docs/technical_blueprint.md)
- [Product Requirements Document (PRD v0.2)](./docs/PRD_v0.2.md)
- [Detailed Technical Blueprint (v0.2)](./docs/TECHNICAL_BLUEPRINT_v0.2.md)
- [Product Requirements Document (PRD v0.3)](./docs/PRD_v0.3.md)
- [Detailed Technical Blueprint (v0.3)](./docs/TECHNICAL_BLUEPRINT_v0.3.md)

## License

MIT — see [Cargo.toml](./Cargo.toml).
