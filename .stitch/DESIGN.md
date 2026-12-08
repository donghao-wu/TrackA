# Design System: TrackA Desktop HUD
**Skill:** stitch-design-taste
**Target Platform:** Desktop Native Floating HUD (Tauri v2 · Windows 11 / macOS / WSL2)
**Revision:** v2 (Multi-Theme · Multi-Font · Official Agent Brand Logos · Blue=Running / Green=Completed)

---

## Configuration — Taste Dials

| Dial | Level | Rationale |
|------|-------|-----------|
| **Creativity** | `4` | Disciplined Swiss-technical instrumentation — crisp utility, zero decorative noise |
| **Density** | `8` | High-density cockpit telemetry — tabular monospace alignment, 1px hairline separation |
| **Variance** | `3` | Predictable, scannable row rhythm for 3-second context recovery under cognitive load |
| **Motion Intent** | `6` | Fluid spring morphing on the floating pill; restrained micro-pulse strictly on active signals |

---

## 1. Visual Theme & Atmosphere
TrackA is a minimalist, high-precision technical instrument designed to live quietly on the edge of a developer's peripheral vision—over code editors, terminals, and fullscreen video alike. Every pixel earns its rent; every label is surgical; emojis and decorative marketing prose are strictly eliminated.

When AI agents run smoothly, TrackA recedes into near-invisibility (`44%` ambient opacity on a compact micro-pill with a calm **blue** running LED). Only when human intervention is genuinely required (permission approval, user input, or error) does the capsule smoothly morph open to surface a single high-contrast calibrated signal.

---

## 2. Semantic Status Signals (Invariant Across ALL Themes)
Status colors are **strictly consistent** regardless of which color theme preset the user picks:

| State | Chinese Label | Semantic Color | Dark Mode Hex | Light Mode Hex | Usage |
|-------|---------------|----------------|---------------|----------------|-------|
| `RUNNING` | **进行中 / 运行中** | **Telemetry Blue** | `#38BDF8` / `#3B82F6` | `#2563EB` | Active running LED, calm low-presence pill dot, running row rail/dot, progress fill, tray running state |
| `COMPLETED` | **已完成** | **Calibrated Green** | `#3DA678` / `#22C55E` | `#16A34A` | Completed session LED, finished checklist checkmarks, completed history rows, unread-done indicator |
| `WAITING_APPROVAL` / `WAITING_INPUT` | **待审批 / 待回复** | **Amber Action** | `#E5A93C` | `#D97706` | Action-required expanded pill border & LED, 2px left blocker rail, blocker cue text |
| `ERROR` | **异常** | **Crimson Fault** | `#E05A6D` | `#DC2626` | Error ticker border & LED, exit code alert, error tray state |
| `IDLE` / `ARCHIVED` | **空闲 / 已归档** | **Neutral Slate** | `#64748B` | `#94A3B8` | Idle pill, DND indicator, archived rows |

---

## 3. Selectable Color Theme Presets (User-Switchable in `接入 → 外观`)

TrackA ships with **6 curated, minimalist techy color presets** (5 dark + 1 matte daylight) using CSS custom properties so users can switch live without restart:

1. **Monochrome Stealth (`mono`) — Default (极简灰阶)**
   - Base `#111113` · Well `#18181B` · Hover `#222226` · Hairline `rgba(255,255,255,0.09)` · Ink `#F4F4F5` · Interactive Accent `#E4E4E7` (pure achromatic shell — ONLY semantic status LEDs and official agent logos carry color)
2. **Obsidian Cyan (`obsidian`)**
   - Base `#0D0F12` · Well `#14171C` · Hover `#1B1F26` · Hairline `rgba(255,255,255,0.08)` · Ink `#F2F4F7` · Interactive Accent `#38BDF8`
3. **Industrial Graphite (`graphite`)**
   - Base `#0A0C0F` · Well `#12151A` · Hover `#191D24` · Hairline `rgba(255,255,255,0.07)` · Ink `#EEF2F6` · Interactive Accent `#3B82F6` (electric cobalt)
4. **Warm Titanium Carbon (`titanium`)**
   - Base `#141312` · Well `#1C1A18` · Hover `#24211E` · Hairline `rgba(255,248,238,0.08)` · Ink `#EDEAE4` · Interactive Accent `#38BDF8` (warm neutral shell, easy on the eyes)
5. **Midnight Nord Slate (`nord`)**
   - Base `#0B121F` · Well `#121C2E` · Hover `#1A273F` · Hairline `rgba(148,197,255,0.10)` · Ink `#EDF3FC` · Interactive Accent `#22D3EE` (ice-cyan cockpit)
6. **Alabaster Precision Light (`light`)**
   - Base `#FFFFFF` · Canvas `#F2F4F7` · Well `#F7F9FC` · Hover `#EEF2F6` · Hairline `#DCE2EA` · Ink `#0F172A` · Interactive Accent `#2563EB` (Braun / Dieter Rams daylight instrument)

### Banned Visual Effects (Across All Themes)
- Pure `#000000` black voids, generic purple-pink AI gradients, loud neon outer box-shadow glows, and high-saturation rainbow badge clusters.

---

## 4. Selectable Typography Presets (User-Switchable in `接入 → 外观` — Full CJK + Latin + Mono)

All presets enforce `font-variant-numeric: tabular-nums` and switch **both Chinese glyph families AND Latin/monospace families together** using zero-latency OS/installed fonts (no webfont download stalls):

1. **人文宋体 (`editorial`) — Default**: `"Georgia", "Noto Serif SC", "Songti SC", "STSong", serif` + `"Cascadia Code", "Consolas", monospace` — refined literary serif Chinese paired with razor-sharp monospace telemetry.
2. **思源黑体 (`modern`)**: `"Inter", "Noto Sans SC", "PingFang SC"` + `"Cascadia Code", "SF Mono"` — clean balanced modern SaaS cockpit.
3. **工业等线 (`industrial`)**: `"Bahnschrift", "DIN Alternate", "DengXian", "等线", "Hiragino Sans GB"` + `"Cascadia Mono"` — German DIN condensed numerals + slender geometric Chinese strokes (aviation/Braun hardware feel).
4. **全等宽终端 (`terminal`)**: `"Cascadia Code", "SF Mono", "Ubuntu Mono", "STXihei", "华文细黑"` — full-HUD monospace hacker terminal aesthetic.
5. **科技圆等宽 (`cyber`)**: `"Ubuntu Mono", "Microsoft JhengHei UI", "PingFang TC"` + `"Ubuntu Mono"` — distinctive rounded tech numerals + geometric CJK.
6. **原生极清 (`native`)**: `"Segoe UI Variable", -apple-system, "SF Pro Text", "Microsoft YaHei UI", "PingFang SC"` + `"Consolas"` — maximum native OS ClearType sharpness.

---

## 5. Brand Mark & Official Agent Logos (Strict Zero-Emoji Policy)
- **Zero Emojis Anywhere:** No emojis in UI chrome, status tags, notes, buttons, tooltips, or empty states.
- **TrackA Brand Emblem:** Minimalist `16×16` geometric vector radar icon — an open concentric arc paired with a center telemetry dot (`1.5px` stroke). Doubles as the dynamic-color `32×32` system tray icon.
- **Official Recognizable Agent Brand Logos (`14×14` / `16×16` crisp vector SVGs):** Every supported agent displays its **own authentic, recognizable brand logo** (never generic placeholder icons or text-only abbreviations):
  - **Claude Code:** Anthropic Claude's signature multi-ray starburst spark logo (`#D97757` warm terracotta).
  - **Antigravity:** Google Antigravity's signature rising orbital `"A"` arch mark (`#4285F4` → `#38BDF8` clean blue-cyan stroke/fill).
  - **Cursor:** Cursor's iconic 3D isometric faceted hexagonal cube with inner cursor silhouette (theme-adaptive crisp contrast).
  - **Codex CLI:** OpenAI's official 6-petal interlocking hexagonal knot / blossom logo (theme-adaptive crisp contrast).
  - **Gemini CLI:** Google Gemini's official 4-pointed concave curved sparkle star (`#4285F4` → `#38BDF8`).
  - **Community Adapters (`OpenCode`, `Windsurf`, `Cline`, `Aider`):** Dedicated vector brand marks for each preset adapter, plus clean monospace badge fallback for user-defined custom adapters.
- **Utility Action Glyphs (`14×14`, `1.5px` stroke):** Jump (`arrow-up-right`), Expand (`chevron-down`), Pin (`pin`), Mute (`bell-off`), Mark Read (`check`), Copy Summary (`copy`), Archive (`archive`), Search (`search`), DND (`moon-slash`).

---

## 6. Component Specifications
- **Dynamic Morphing Floating Pill (`pill`):**
  - **Calm Running (`~84×32px`, `44%` opacity):** Displays ONLY the `6px` **Blue** running LED + tabular count (e.g. `● 2`), zero brand text clutter. Hover elevates to `94%` opacity with quick expand (`⌄`) and hide (`×`).
  - **Completed / All Done (`~84×32px`, `44%` opacity):** Subtle **Green** LED + count.
  - **Action Required / Error (`~272×36px`, `94%` opacity):** Smooth horizontal morph expansion displaying `[Amber/Crimson LED]` + `Project` + `blocker verb` + `elapsed` + `1 / 2` counter. Never steals window focus or triggers Windows taskbar over fullscreen video (`SW_SHOWNOACTIVATE`).
- **Command Drawer (`420×560px`):**
  - 3 tabs (`活跃` / `历史` / `接入`), hairline-separated collapsed rows (status LED + elapsed + project/branch + official agent SVG logo + 1-line goal/blocker + `↗` Jump), click-to-expand detail well (`2/3` progress, checklist, modified files, conclusion, inline note, quiet icon bar with **`复制摘要`** + **`跳回窗口 ↗`**).
  - `接入` tab includes compact single-line **配色主题** swatch picker & **界面字体** segmented selector right inside `偏好设置`, zero filler prose.

---

## 7. Modern Web Engineering Standards (Tauri v2 · WebView2 + WKWebView)
- **Native Intrinsic-Size Accordion:** Use `interpolate-size: allow-keywords` + `<details>`/`::details-content` with `transition-behavior: allow-discrete` and `contain: layout` for zero-JS silky height reveal on session rows (instant graceful degradation where unsupported).
- **View Transitions for Priority Bubbling:** Wrap session reorder updates in `document.startViewTransition()` with unique `view-transition-name` + shared `view-transition-class`, `:root { view-transition-name: none; }`, and `::view-transition { pointer-events: none; }` so urgent sessions smoothly slide to the top without blocking clicks.
- **Physics-Based `linear()` Pill Morph & Motion Safety:** Use calibrated CSS `linear()` damped-spring easing on transform/size only (never bounce `opacity`); gate persistent LED breathing strictly inside `@media (prefers-reduced-motion: no-preference)`.
- **Zero-FOUC Theme & Contrast Integrity:** Declare `<meta name="color-scheme" content="dark light">` and set `color-scheme` on `:root`; keep ≥4.5:1 text contrast & ≥3:1 hairline/control contrast; never convey status by color alone; never mix near-neutral grays in `oklch` (avoid Chromium magenta-shift bug — use explicit tokens or `oklab`); honor `@media (forced-colors: active)`.
- **Zero-JS Scroll Affordances & Thin Scrollbars:** Style drawer scrollbars via `scrollbar-width: thin` + `scrollbar-color` (never transition `scrollbar-color` due to WebKit flicker bug; provide `@supports not (scrollbar-color: auto)` WebKit fallback), paired with pure-CSS sticky scroll shadows (`container-type: scroll-state` with `animation-timeline: scroll()` fallback).
- **30-Day History Rendering Performance:** Apply `content-visibility: auto; contain-intrinsic-size: auto none auto 64px;` strictly to off-screen history rows below the initial fold.
