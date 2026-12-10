# TrackA

**TrackA** is a lightweight, local-first desktop session radar and **3-second context recovery HUD** for developers running multiple AI coding agents concurrently (**Claude Code**, **Antigravity**, **Cursor**, **Codex CLI**, **Gemini CLI**, and more).

## Why TrackA?

Running multiple AI coding sessions across terminals, IDEs, and standalone agent apps often creates **pseudo-concurrency**:
- **Forgotten Sessions**: An agent pauses on a permission prompt, asks a clarifying question, or finishes early while you are deep in another project—sitting idle for 30+ minutes.
- **Context Thrashing**: Switching back across 4–6 active sessions forces you to re-read chat transcripts and `git diff` just to remember the goal, completed steps, modified files, and current blocker.

TrackA acts as your **passive external working memory and attention router**—without forcing you into a custom terminal wrapper or git-worktree sandbox.

## Core Design Principles

- **Zero-Invasion Passive Tracking**: Keep using your favorite terminals and IDEs natively. TrackA observes sessions via ultra-fast lifecycle hooks (`< 5ms` Rust relay, strict fail-open) paired with local transcript/process reconciliation.
- **Always-On-Top Mini Capsule + System Tray**: Non-activating floating pill HUD (`alwaysOnTop`, zero focus stealing) coexisting with a system tray icon and global hotkey drawer.
- **100% Local Deterministic Context Snapshots**: Extracts goal, step checklist progress, modified files, git branch, active blocker, elapsed wait time, and user quick-notes with zero external LLM cost and zero data leaving your machine.
- **Focus-Aware Notifications & Deep-Link Jump**: Suppresses noisy popups when you are already viewing the target window, alerts on actionable state changes or stale wait timeouts, and jumps straight back to the host window on click.

## What's New in v0.2.0

- **Zero-Mouse Keyboard Flow & Batch Ping-Pong Instant Jump**: Customizable 3 global hotkeys (`Alt+Shift+A` toggle drawer, `Alt+Shift+J` batch urgent jump + Ping-Pong return to origin window, `Alt+Shift+P` tray-free pill recall) and full Raycast-grade drawer navigation (`j/k`, `1-9`, `Enter`, `Space`, `/`, `c`, `Ctrl+1..4`).
- **Approval Command Risk Radar**: Quote- and subshell-aware lexical risk classifier (`Low / Medium / High`) with crimson alert morphing for destructive or remote-execution commands.
- **Cross-Platform Exact Local Token Ledger & Context Bloat Alerts**: Normalized disjoint token & cache hit accounting across Claude Code, Antigravity, Codex CLI, and Gemini CLI (native + WSL2 30-day startup backfill), dedicated **Usage** analytics tab, and `120K / 160K ctx` bloat alerts with one-click handoff compression.
- **On-Demand Live Git Diff & Safe IDE File Deep-Links**: 5s-cached `--numstat` + untracked file stats, 40-line secret-scrubbed inline unified diff preview, and allowlisted `cursor://`, `windsurf://`, `antigravity://`, and `vscode://` file deep-links (including WSL2 remote URIs).
- **Optional 3-Source LLM Memory Anchors & Daily Engineering Digest**: Factory-off (`0` outbound traffic by default); supports Cloud BYOK (encrypted in Windows Credential Manager / macOS Keychain, zero plaintext on disk, SSRF-hardened), Local Ollama (`127.0.0.1` loopback), and Local CLI reuse (`TRACKA_INTERNAL=1` recursion guard), plus one-click Markdown Daily/Weekly Digest export.

## Tech Stack

- **Desktop & Core Daemon**: Tauri v2 + Rust
- **Hook Relay CLI**: Native single-binary Rust CLI (`tracka-hook`)
- **Frontend UI**: React 19 + TypeScript + Tailwind CSS
- **Storage**: Local SQLite (WAL mode)

## Quick Start & Packaging

### Windows (PowerShell)

```powershell
# 1. Install frontend dependencies
npm install

# 2. Build zero-tokio hook binary & run full test suite (Gates 0–4)
cargo build --release -p tracka-hook
cargo test --workspace

# 3. Launch TrackA HUD in development mode (run in normal desktop terminal)
npm run tauri dev

# 4. Package Windows release installers (NSIS / MSI) & portable ZIP
powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
```

### macOS (Apple Silicon & Intel, macOS 12+)

```bash
# 1. Install frontend dependencies
npm install

# 2. Build zero-tokio hook CLI & run full Rust workspace tests
cargo build --release -p tracka-hook
cargo test --workspace

# 3. Launch TrackA HUD in development mode
npm run tauri dev

# 4. Package macOS .app bundle & .dmg installer
./scripts/package_macos.sh
```

> **macOS Permissions Note**: TrackA runs as a lightweight Menu Bar accessory (`LSUIElement`) with native non-activating Spaces/fullscreen pill support. Grant **Privacy & Security → Accessibility** (one-click prompt inside **「接入与设置」**) for exact foreground window title matching, 3-second dwell auto-acknowledge, and 1-click jump back to specific IDE/terminal windows.

## Supported Agents & Declarative Custom Adapters

- **Built-in First-Class Adapters**: Claude Code, Antigravity, Cursor, Codex CLI (lossless `toml_edit` + `notify` chaining), and Gemini CLI across **Windows Native**, **WSL2 Linux**, and **macOS**.
- **Community Presets & Declarative JSON Specs**: Enable **OpenCode**, **Windsurf Cascade**, **Cline / Roo Code**, or **Aider CLI** in one click from **「接入与设置」**, or drop any custom `*.json` adapter spec into `~/.tracka/adapters/` and hot-reload without recompiling TrackA.

## Documentation

- [Feasibility & Technical Architecture](./docs/feasibility_and_architecture.md)
- [Product Requirements Document (PRD v0.1)](./docs/PRD.md)
- [PRD Adversarial Review (Red-Team Audit)](./docs/PRD_adversarial_review.md)
- [Detailed Technical Construction Blueprint (v0.1)](./docs/technical_blueprint.md)
- [Product Requirements Document (PRD v0.2)](./docs/PRD_v0.2.md)
- [Detailed Technical Construction Blueprint (v0.2)](./docs/TECHNICAL_BLUEPRINT_v0.2.md)
