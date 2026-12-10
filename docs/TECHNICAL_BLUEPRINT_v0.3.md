# TrackA v0.3.0 技术施工方案（Technical Implementation Blueprint）

**关联需求**：[PRD_v0.3.md](file:///Users/wdy/Desktop/my_project/TrackA/docs/PRD_v0.3.md)  
**基线状态**：`origin/main`（`7427875`）已完成原生 macOS 全桌面/全屏 `NSPanel` 适配与 `acceptFirstMouse` 首击修复。  
**工程红线**：
- **零重型依赖引入**：前端**不引入** Framer Motion / GSAP 等重动画库（纯 CSS Compositor + Web Animations + React 19 Portal），Rust 侧**0 新增外部 Crate**（复用已有 `base64` / `serde` / `objc2` / `windows`）；
- **渲染与体积红线**：安装包增量 `< 150 KB`，常驻内存 `< 60 MB`，动效全程 `60 fps` 仅驱动 GPU 合成属性，严格遵守 `prefers-reduced-motion` 与 `motion_level`；
- **安全与无打扰红线**：沿用严格 CSP（`img-src 'self' data:`），自定义头像**禁止原始 SVG**（防脚本注入），所有灵动岛展开/收起保持 `NonactivatingPanel` / `SWP_NOACTIVATE` **0 焦点劫持、0 空间跳切、0 坐标漂移**；UI 严格 **0 Emoji**。

---

## 1. 跨层模块拓扑与变更文件清单

```mermaid
flowchart TB
  subgraph Proto["crates/tracka-protocol"]
    PLib["lib.rs\n+ UsageReportPayload 扩展 selected_day_start_ms / selected_day_label"]
  end

  subgraph Platform["crates/tracka-platform"]
    PGeo["lib.rs\n+ IslandAnchorX / IslandAnchorY / IslandStageGeometry\n+ compute_island_stage_rect() / compute_edge_dock_rect()\n+ compute_notch_island_rect() (纯函数 + 单测)"]
    PMac["macos_impl.rs\n+ 支持 margin=0 贴边/贴顶的原子 setFrame 定位"]
  end

  subgraph Engine["crates/tracka-engine"]
    EEng["engine.rs\n+ AppSettings 新增 11 个向后兼容字段 + sanitize_v03_preferences()\n+ get_usage_report_for_day(days, selected_day_start_ms)"]
    EStore["storage.rs\n+ query_usage_report 支持 selected_day_start_ms 单日下钻\n  (保留完整 daily_trend, 精确切分 totals / by_agent / by_project)"]
  end

  subgraph Desktop["src-tauri/src/lib.rs"]
    TState["AppState\n+ PillIslandState (Resting / Alert / Peek 锁与 resting_rect 快照)\n+ 防 WindowEvent::Moved / sync_pill_window_bounds 竞态"]
    TCommands["新增/升级 IPC 命令\n+ cmd_get_usage_report(days, selectedDayStartMs)\n+ cmd_set_pill_island_bounds / cmd_restore_pill_resting_bounds\n+ cmd_open_drawer_for_session / cmd_simulate_island_alert\n+ cmd_save_pill_avatar / cmd_load_pill_avatar / cmd_clear_pill_avatar"]
    TEvents["新增实时事件通道\n+ island:transition (状态跃迁推送至 pill)\n+ drawer:shown / drawer:focus_session / drawer:filter_history_project"]
  end

  subgraph Frontend["src/ (React 19 + Tailwind v4)"]
    FMotion["styles.css & theme.ts\n+ 动效令牌 data-motion=full|subtle|off\n+ 灵动岛弹簧变形 / 流光扫边 / grid 60fps 折叠 / Running 微光"]
    FCommon["components/HudTooltip.tsx (新增)\ncomponents/SlidingTabs.tsx (新增)\nutils/sound.ts (新增 Web Audio 合成音效)"]
    FIsland["components/PillView.tsx (重构升级)\ncomponents/IslandAvatars.tsx (新增 3 套矢量动态形象)\ncomponents/IslandAlertCard.tsx (新增 变动卡片 + 倒计时 + 队列)\ncomponents/IslandPeekCard.tsx (新增 悬停 240ms 任务速览)"]
    FDrawer["DrawerView / UsageAnalyticsView / SessionCard /\nHistoryTimelineView / AgentsSettingsPanel"]
  end

  PLib --> EStore
  PGeo --> TState
  PMac --> TState
  EEng --> TCommands
  EStore --> EEng
  TState --> TCommands
  TCommands --> TEvents
  TEvents --> FIsland
  TEvents --> FDrawer
  FCommon --> FDrawer
  FMotion --> FIsland
  FMotion --> FDrawer
```

### 1.1 精确文件变更矩阵

| 层级 | 文件路径 | 动作 | 所属阶段 |
|---|---|---|---|
| Protocol | `crates/tracka-protocol/src/lib.rs` | 修改 | Phase 11 |
| Engine | `crates/tracka-engine/src/storage.rs` | 修改 | Phase 11 |
| Engine | `crates/tracka-engine/src/engine.rs` | 修改 | Phase 11 / 12 / 13 |
| Platform | `crates/tracka-platform/src/lib.rs` | 修改 | Phase 12 / 13 |
| Tauri | `src-tauri/src/lib.rs` | 修改 | Phase 11 / 12 / 13 |
| Frontend | `src/types.ts`、`src/theme.ts`、`src/styles.css`、`src/App.tsx` | 修改 | Phase 11 / 12 / 13 |
| Frontend | `src/components/HudTooltip.tsx`、`src/components/SlidingTabs.tsx` | 新增 | Phase 11 |
| Frontend | `src/components/UsageAnalyticsView.tsx`、`DrawerView.tsx`、`SessionCard.tsx`、`HistoryTimelineView.tsx` | 修改 | Phase 11 |
| Frontend | `src/components/PillView.tsx` | 重构 | Phase 12 / 13 |
| Frontend | `src/components/IslandAlertCard.tsx`、`src/components/IslandPeekCard.tsx` | 新增 | Phase 12 |
| Frontend | `src/components/IslandAvatars.tsx`、`src/utils/sound.ts` | 新增 | Phase 13 |
| Frontend | `src/components/AgentsSettingsPanel.tsx` | 修改 | Phase 11 / 12 / 13 |
| Tests | `crates/tracka-engine/tests/gate11_v03_motion_and_island.rs` | 新增 | Phase 11–13 |

---

## 2. 核心架构深潜与关键不变量设计

### 2.1 真·灵动岛“透明舞台 + 零漂移状态机”（防闪烁、防竞态、防坐标飘移）

#### 问题根因与设计约束
1. **不能逐帧调用 `setFrame`**：在 macOS AppKit / WKWebView 下高频改 OS 窗口尺寸会导致 WebKit 合成层撕裂与闪烁。
2. **不能污染 `pill_x / pill_y`**：当灵动岛向上或向左扩张时，OS 窗口左上角 `(x, y)` 必然变化并触发 `WindowEvent::Moved`；如果原有 400ms 防抖回调 `snap_and_save_pill` 此时写入 SQLite，胶囊收起后就会发生永久漂移。
3. **不能被 `sessions:updated` 打断**：灵动岛展开期间，后台 Hook 持续推送 `sessions:updated`，`sync_pill_window_bounds` 若强行把窗口改回紧凑胶囊尺寸，会瞬间截断正在显示的变动卡片。

#### 解决方案：Rust 权威状态机 `PillIslandState` + 锚点纯几何函数

在 `src-tauri/src/lib.rs` 的 `AppState` 中新增：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IslandStageMode {
    Resting,
    Alert,
    Peek,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct IslandStageResponse {
    pub anchor_x: &'static str, // "left" | "center" | "right"
    pub anchor_y: &'static str, // "top" | "bottom"
    pub resting_w: u32,
    pub resting_h: u32,
    pub stage_w: u32,
    pub stage_h: u32,
    pub dock_edge: Option<&'static str>, // "left" | "right" | "top_center"
}

struct PillIslandState {
    mode: IslandStageMode,
    /// 展开前快照的静息胶囊包围盒 (logical x, y, w, h on macOS; physical on Win)
    resting_rect: Option<(i32, i32, u32, u32)>,
    /// 程序化改窗后 550ms 内屏蔽 WindowEvent::Moved 落盘，彻底杜绝坐标漂移
    suppress_move_save_until: Option<Instant>,
    /// edge_dock 模式下当前吸附的侧边（Some("left") | Some("right")）
    docked_side: Option<DockSide>,
}
```

#### 纯几何锚点扩张算法（放进 `crates/tracka-platform/src/lib.rs` 做完备单测）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandAnchorX { Left, Center, Right }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandAnchorY { Top, Bottom }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IslandStageGeometry {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub anchor_x: IslandAnchorX,
    pub anchor_y: IslandAnchorY,
}

/// 以 resting_rect 为不动锚点，计算灵动岛展开后的舞台窗口坐标与锚向：
/// - horizontal:
///   - force_center == true (notch_island) -> Center，居中向两侧展开
///   - resting 中心在屏幕右半侧 -> Right，右边缘严格对齐 resting_x + resting_w
///   - resting 中心在屏幕左半侧 -> Left，左边缘严格对齐 resting_x
/// - vertical:
///   - 若下方剩余空间 >= target_h + margin -> Top（向下展开，顶边对齐 resting_y）
///   - 否则 -> Bottom（向上翻转展开，底边对齐 resting_y + resting_h）
/// - 最终在所属显示器 MonitorRect 内钳位，确保多屏/小屏绝不越界裁切
pub fn compute_island_stage_rect(
    monitors: &[MonitorRect],
    resting_x: i32,
    resting_y: i32,
    resting_w: u32,
    resting_h: u32,
    target_w: u32,
    target_h: u32,
    force_center: bool,
    allow_flush_edge: bool,
) -> IslandStageGeometry
```

#### 零闪烁展开/收起双阶段时序协议

```mermaid
sequenceDiagram
    participant Engine as TrackaEngine
    participant Tauri as src-tauri (AppState)
    participant Pill as PillView (WKWebView)

    Engine->>Tauri: StatusTransitionEvent (e.g. RUNNING -> WAITING_APPROVAL)
    Tauri->>Tauri: 检查 DND / muted / foreground_matches_session
    Tauri->>Pill: emit("island:transition", payload)
    Note over Pill: T+0ms: 胶囊本体启动流光扫边 (.island-glow-sweep) + 轻脉冲
    Pill->>Tauri: invoke("cmd_set_pill_island_bounds", { mode: "alert", width: 356, height: 158 })
    Tauri->>Tauri: 快照 resting_rect, 设置 mode=Alert, suppress_move_save_until = now+550ms
    Tauri->>Tauri: compute_island_stage_rect() -> 原子非激活 resize_and_move_non_activating_pill()
    Tauri-->>Pill: 返回 { anchor_x, anchor_y, resting_w, resting_h, stage_w, stage_h }
    Note over Pill: 首帧: .island-surface 锁定为 (resting_w, resting_h), border-radius: 9999px, 贴齐 (anchor_x, anchor_y)
    Note over Pill: 下一帧 (rAF): CSS 弹簧过渡到 (stage_w, stage_h), border-radius: 18px (280ms)
    Note over Pill: T+60ms: 内部卡片内容错峰淡入 (opacity 0->1, translateY 4px->0)
    Note over Pill: ... 倒计时完成或点击「已阅」 ...
    Note over Pill: 先由 CSS 将 .island-surface 弹簧缩回 (resting_w, resting_h) + radius 9999px (220ms)
    Pill->>Tauri: transitionend (或 260ms 兜底) -> invoke("cmd_restore_pill_resting_bounds")
    Tauri->>Tauri: 重算最新 resting 尺寸 (按当前活跃 Agent 数), 原子缩回窗口, mode=Resting
```

#### 四个关键竞态兜底
1. **防拖动冲突**：当用户按下胶囊开始拖动时（`pointermove >= 4px`），若处于 `Peek` / `Alert` 展开态，先瞬时收敛回 `Resting` 再 `startDragging()`；拖动结束时若处于 `edge_dock` 模式，调用 `compute_edge_dock_rect()` 弹性吸附最近屏幕边缘。
2. **防 `sessions:updated` 打断**：`sync_pill_window_bounds()` 首行检查 `island_state.mode != IslandStageMode::Resting`，若正在展开则**直接返回**（收起时会按最新会话数重算静息尺寸）。
3. **防同会话刷屏**：`PillView` 维护事件队列 `alertQueue: IslandAlertItem[]`（上限 8 条）：
   - 相同 `session_id` 在队列中已存在时**原地替换**（并重置倒计时与扫光），避免同一 Agent 连续状态变化堆满多条旧卡；
   - 不同 `session_id` 按优先级排序（`HighRisk Approval > Error > Approval/Input > Stalled > Completed`），底栏展示 `1 / N` 与 `< >` / 滚轮切换。
4. **防悬停与报警打架**：
   - `Alert` 优先级严格高于 `Peek`：当报警卡显示时，鼠标悬停仅**暂停倒计时**，不切到 `Peek`；
   - 当抽屉 `drawer` 正在可见状态时，禁止胶囊展开 `Peek`（避免抽屉与胶囊浮卡互相遮挡）。

---

### 2.2 用量页单日下钻后端改造（[storage.rs](file:///Users/wdy/Desktop/my_project/TrackA/crates/tracka-engine/src/storage.rs)）

目前 `storage::query_usage_report(days, now_ms, tz_offset_ms, pricing)` 已一次性读取 `query_cutoff_ms` 以来（至少 7 天或 30 天）的全部 `usage_ledger` 记录，并同时生成 `daily_trend`、`today_quick`、`totals`、`by_agent`、`by_project`。

升级方案非常干净且 **O(N) 零额外 SQL 查询**：
1. 函数签名增加 `selected_day_start_ms: Option<i64>`：
   - 校验合法性：仅当 `selected_day_start_ms` 落在 `[query_cutoff_ms, today_start_ms]` 区间且对齐日边界（按 `local_day_start_epoch_ms(ts, tz_offset_ms)` 归一化）时生效，否则自动回退为 `None`（多日汇总模式）；
   - `daily_trend` 与 `today_quick` 的聚合逻辑**完全不变**（保证柱状图始终展示完整 7 天 / 30 天趋势，底栏始终展示真实今日消耗）；
   - `totals` / `by_agent` / `by_project` 的归集条件从：
     ```rust
     if row.recorded_at_ms >= window_start_ms
     ```
     升级为：
     ```rust
     let in_selected_slice = match normalized_selected_day {
         Some(day_start) => row_day_start == day_start,
         None => row.recorded_at_ms >= window_start_ms,
     };
     if in_selected_slice { ... }
     ```
2. `UsageReportPayload`（[crates/tracka-protocol/src/lib.rs](file:///Users/wdy/Desktop/my_project/TrackA/crates/tracka-protocol/src/lib.rs)）扩展两个向后兼容字段：
   ```rust
   #[serde(default)]
   pub selected_day_start_ms: Option<i64>,
   #[serde(default)]
   pub selected_day_label: Option<String>,
   ```
3. `UsageDailyBucket` 补充 `cache_write_tokens: u64` 与 `turn_count: u64`（带 `#[serde(default)]`），让前端柱状图 hover 浮层能 100% 精确展示当天轮次和四维构成，无需再次请求后端！

---

### 2.3 全站动效体系、零延迟 HUD Tooltip 与 WebKit 60fps 折叠

#### 1. `motion_level` 全局控制（[src/theme.ts](file:///Users/wdy/Desktop/my_project/TrackA/src/theme.ts) + [src/styles.css](file:///Users/wdy/Desktop/my_project/TrackA/src/styles.css)）
在 `document.documentElement` 上同步 `data-motion="full" | "subtle" | "off"`（并缓存至 `localStorage` 防首帧闪烁）：
- `full`：完整弹簧曲线 `--ease-spring: cubic-bezier(0.22, 1.12, 0.36, 1)`、`--ease-smooth: cubic-bezier(0.22, 1, 0.36, 1)`、扫光/微光动效全部启用；
- `subtle`：`--ease-spring` 退化为无过冲 `ease-out`，关闭循环 shimmer / 边框扫光，保留所有 hover / 展开 / 滑块过渡；
- `off` 或 `@media (prefers-reduced-motion: reduce)`：所有过渡时长设为 `0ms`、所有循环 `@keyframes` 置 `none`。

#### 2. `<HudTooltip>` 零延迟自定义浮层（`src/components/HudTooltip.tsx`）
- 基于 `createPortal(..., document.body)` + `getBoundingClientRect()` 实时计算位置（避免被 `overflow-hidden` 容器裁切）；
- 默认 `delayMs = 120`（图表柱子传 `delayMs = 0` 即时跟随）；
- 自动做视口上下/左右防溢出翻转（贴近窗口顶部时翻到下方，贴近左右边时平移钳位）；
- 支持纯文本或自定义 React 节点（如用量柱子的三色堆叠构成条 + 费用卡片）；
- `pointer-events: none`，绝不抢鼠标或引发闪烁。

#### 3. `<SlidingTabs>` 与 `<SlidingSegment>`（`src/components/SlidingTabs.tsx`）
- 接收当前 `activeKey` 与各选项 `ref`，用 `offsetLeft` + `offsetWidth` + `ResizeObserver` 计算指示条位置；
- 仅驱动 `transform: translateX(...)` 与 `width`（220ms `--ease-smooth`），零布局抖动；
- 应用于：
  - `DrawerView` 主导航 4 Tab（底部 2px 滑动下划线）；
  - `DrawerView` `列表 / 仓库` 切换块；
  - `UsageAnalyticsView` `今日 / 7 天 / 30 天` 切换块。

#### 4. `SessionCard` 60fps 跨平台平滑展开（[SessionCard.tsx](file:///Users/wdy/Desktop/my_project/TrackA/src/components/SessionCard.tsx)）
- 将 `<details>` + `::details-content` 改为显式受控容器：
  - 外层 `<article>` + `<div role="button" aria-expanded={effectiveOpen}>` 头部摘要行；
  - 详情体包裹在：
    ```css
    .accordion-shell {
      display: grid;
      grid-template-rows: 0fr;
      opacity: 0;
      transition: grid-template-rows 210ms var(--ease-smooth), opacity 160ms ease-out;
    }
    .accordion-shell[data-open="true"] {
      grid-template-rows: 1fr;
      opacity: 1;
    }
    .accordion-inner { overflow: hidden; min-height: 0; }
    ```
  - 优点：在 macOS WKWebView（Safari/WebKit）和 Windows WebView2 上均为 100% 稳定 60fps，且保留 `effectiveOpen` 控制、延迟加载 Git Diff（仅展开时挂载内部内容或保持卸载态）与 `viewTransitionName` 排序冒泡动画！
- 头部右侧折叠箭头 `<ChevronDownIcon>` 随 `effectiveOpen` 平滑 `rotate-180`；左侧 2px 状态光条在 hover 时由 `opacity-0` 平滑亮起至 `opacity-100`；`RUNNING` 态卡片顶部/状态标签叠加极克制 `tracka-shimmer` 微光扫过。

---

### 2.4 胶囊 4 种形态、3 套动态形象与自定义头像安全链路

#### 1. 四种形态的尺寸与锚点规则（`src-tauri/src/lib.rs` + `PillView.tsx`）

| `pill_style` | 静息尺寸（逻辑 px） | 悬停 / 展开行为 | 拖拽与停靠行为 |
|---|---|---|---|
| `capsule`（默认） | `92..244 × 38`（compact 密度固定 `72 × 36`） | 悬停 240ms 展开 `320 × 116..236` 速览岛；跃迁展开 `356 × 136..162` 变动岛 | 自由拖拽，四边防出界钳位 |
| `orb` | `44 × 44`（圆球 + 呼吸环 + 角标数字） | 悬停即变形成胶囊/速览岛；跃迁直接由圆球变形成变动岛 | 自由拖拽，防出界钳位 |
| `edge_dock` | 贴边收起态 `12 × 64`（实绘 `5 × 56` 发光侧条） | 鼠标滑入 `12px` 边缘热区立刻弹性滑出完整胶囊/速览岛；跃迁直接从侧边滑出变动岛 | 拖拽松手自动吸附最近左/右屏边（`margin = 0`） |
| `notch_island` | `124..220 × 32`（平顶圆底贴顶条） | 以**顶部居中**为锚点向左右和下方对称绽放 | 锁定在主屏 `x = center, y = mon.top`（支持点击「重新居中」） |

> **macOS `notch_island` 坐标细节**：`mon.top` 来自 `NSScreen.visibleFrame`（即菜单栏下沿），因此在带刘海 MacBook 内置屏和外接普通显示器（如 `2560×1440`）上都能精准贴齐顶部菜单栏下沿，既不遮挡系统菜单项也不被刘海截断。

#### 2. 内置 3 套矢量动态形象（`src/components/IslandAvatars.tsx`）
全部使用纯内联 SVG + CSS 动画（`< 4 KB`），接收 `{ avatar, status, riskLevel, compact }`：
- **`radar`**：同心圆雷达 + 扫描指针（`RUNNING` 旋转扫描、`WAITING` 脉冲锁环、`COMPLETED` 翠绿实心、`ERROR` 猩红警环、`IDLE` 柔和静息）；
- **`companion_eye`**：几何黑框护目镜 + 双瞳（`IDLE` 半闭眼呼吸、`RUNNING` 专注左右微扫、`WAITING` 睁大双眨、`COMPLETED` 弯月微笑眼、`ERROR` 交叉警瞳）；
- **`companion_cat`**：极简线条几何猫耳+双眸轮廓（随状态耳尖微摆、闭眼打盹、警觉竖耳、开心眯眼）；
- **`custom_image`**：渲染经 Rust 校验返回的 `data:image/...;base64,...` 圆形头像，外圈叠加 1.5px 当前语义色呼吸环。

#### 3. 自定义头像安全上传与读取链路（0 新增 Crate）
- **前端**：`<input type="file" accept="image/png,image/jpeg,image/webp,image/gif" />` → 校验 `file.size <= 2 * 1024 * 1024` → 用 `FileReader` 转 base64 调 `cmd_save_pill_avatar(dataBase64)`；
- **Rust 后端（`src-tauri/src/lib.rs`）**：
  1. 解码 base64（复用 `base64::engine::general_purpose::STANDARD`）；
  2. 强校验解码后字节数 `<= 2 * 1024 * 1024`；
  3. **魔数嗅探**（严禁信任前端扩展名，**显式拒绝 SVG** 防 XSS）：
     - PNG：`[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]` → `custom.png`
     - JPEG：`[0xFF, 0xD8, 0xFF]` → `custom.jpg`
     - GIF：`b"GIF87a"` 或 `b"GIF89a"` → `custom.gif`
     - WebP：`&bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"` → `custom.webp`
  4. 清理旧 `~/.tracka/avatars/custom.*`，原子写入新文件，把**固定短文件名**（如 `"custom.png"`）保存至 `AppSettings.pill_custom_avatar_file`；
  5. `cmd_load_pill_avatar()` 仅允许读取白名单固定文件名并返回 `data:image/<mime>;base64,...`，天然符合现有严格 CSP `"img-src 'self' data:"`。

---

### 2.5 Web Audio 零依赖微音效引擎（`src/utils/sound.ts`）
- 懒加载单例 `AudioContext`（若自动播放策略挂起则静默跳过，不报错）；
- 三套精工合成音色（总音量极轻 `gain <= 0.06`，总时长 `< 260ms`）：
  - `completed`：`880Hz → 1320Hz` 短促正弦清音（玻璃轻鸣感）；
  - `attention`（待审批/待回复）：两拍 `660Hz` + `880Hz` 柔和三角波轻敲；
  - `error`（异常/高危）：低频 `330Hz → 240Hz` 轻脉冲提示。
- 勿扰模式或前台焦点已命中目标会话时严格静音；设置页提供「试听」按钮。

---

## 3. 分阶段施工计划（Phase 11 → Phase 12 → Phase 13）

### Phase 11 — 面板动效体系、HUD Tooltip 与用量/卡片交互下钻
**改动清单**：
1. **后端（Rust）**：
   - `crates/tracka-protocol/src/lib.rs`：扩展 `UsageReportPayload`（`selected_day_start_ms`、`selected_day_label`）与 `UsageDailyBucket`（`cache_write_tokens`、`turn_count`）。
   - `crates/tracka-engine/src/storage.rs` & `engine.rs`：`query_usage_report` / `get_usage_report_for_day` 支持按日下钻；`AppSettings` 新增 `motion_level`（及后续所有 v0.3 字段一次性定义并做好 `sanitize` 与向后兼容默认值，避免后面反复改结构体）。
   - `src-tauri/src/lib.rs`：升级 `cmd_get_usage_report` 接收可选 `selected_day_start_ms`；抽屉打开时派发 `drawer:shown` 事件；新增 `cmd_open_drawer_for_session`（派发 `drawer:focus_session`）。
2. **前端（React + CSS）**：
   - `src/types.ts`、`src/theme.ts`、`src/styles.css`：接入 `data-motion` 令牌、微交互工具类（`.hud-btn`、`.hud-card-hover`、`.accordion-shell`、`.drawer-enter`、`.running-shimmer`）。
   - 新增 `src/components/HudTooltip.tsx` 与 `src/components/SlidingTabs.tsx`。
   - 升级 `DrawerView.tsx`：主导航滑动下划线、`列表/仓库` 滑动开关、抽屉进场动画、支持跨 Tab 接收 `filterHistoryProject` 和 `drawer:focus_session` 定位展开脉冲。
   - 升级 `UsageAnalyticsView.tsx`：柱状图即时 HUD Tooltip、**点击任意日期柱子单日下钻** + 选中态指针 + `返回 N 天汇总` 芯片、KPI 悬停精确四维拆分、Agent/项目行悬停与**点击项目直跳历史筛选**。
   - 升级 `SessionCard.tsx`：60fps `grid-template-rows` 丝滑折叠、折叠箭头旋转、hover 光条与快捷按钮浮现、Running 微光、定位脉冲高亮。
   - 升级 `HistoryTimelineView.tsx`：日期分组点击折叠/展开、行 hover 快捷操作浮现、点击项目芯片快速筛选、接入外部传入初始项目筛选。
   - 升级 `AgentsSettingsPanel.tsx`：新增「动效强度（灵动 / 精简 / 关闭）」设置项与主题色块 hover 反馈。
3. **验证与测试**：
   - Rust 单测验证 `query_usage_report` 多日模式 vs `selected_day_start_ms` 单日下钻精确性（`daily_trend` 保持全周期、`today_quick` 保持今日、`totals/by_agent/by_project` 仅含选中日）与非法日期兜底回退；
   - `npm run build` + `cargo test --workspace` 全绿，打包安装到 `/Applications/TrackA.app` 实测体验。

---

### Phase 12 — 真·灵动岛状态变形提醒与悬停速览
**改动清单**：
1. **平台几何与 Tauri 壳（Rust）**：
   - `crates/tracka-platform/src/lib.rs`：实现 `compute_island_stage_rect()` 及其多显示器/四角/顶部居中/边界钳位单元测试。
   - `src-tauri/src/lib.rs`：
     - `AppState` 引入 `PillIslandState`；
     - `WindowEvent::Moved` 与 `sync_pill_window_bounds` 全部接入 `PillIslandState` 保护（0 漂移、0 截断）；
     - 新增 `cmd_set_pill_island_bounds`、`cmd_restore_pill_resting_bounds`、`cmd_simulate_island_alert`；
     - 升级 `dispatch_status_toast`：根据 `settings.notification_style`（默认 `"island"`）派发 `island:transition` 事件至 `pill`（携带 `previous_status`、`session`、`suppressed_by_focus`）；仅当 `"both"` 或 `"native"` 时调用系统原生通知；`dispatch_nag_toast` 同步触发灵动岛搁置提醒；
     - `show_pill_silently` 确保在 `idle_stealth` 或触发灵动岛时以非激活方式浮出胶囊。
2. **前端灵动岛（React + CSS）**：
   - 新增 `src/components/IslandAlertCard.tsx`：状态跃迁头（`进行中 → 待审批/已完成` + 高危红标）、2 行命令/结论摘要、倒计时进度条（hover 暂停）、`1 / N` 多事件队列翻页、首击即用「秒跳窗口 / 展开详情 / 已阅」按钮。
   - 新增 `src/components/IslandPeekCard.tsx`：悬停 240ms 展开的迷你活跃任务速览列表（前 4 条点击直跳 + 底部打开完整控制舱）。
   - 重构 `src/components/PillView.tsx`：实现透明舞台锚点定位、两段式扫光+弹簧变形展开、CSS 收起完毕回调 `cmd_restore_pill_resting_bounds`、拖拽冲突保护。
   - `src/components/AgentsSettingsPanel.tsx`：新增「提醒样式（灵动岛 / 灵动岛+系统通知 / 仅系统通知）」「灵动岛停留时长」「悬停速览开关」及「**试看灵动岛提醒**」测试按钮。
3. **验证与测试**：
   - 平台几何单测 + `gate11` 设置序列化与校验单测；
   - 在 macOS 全屏 Antigravity 空间与普通桌面实测：点击「试看灵动岛提醒」及真实 Hook 事件触发，验证 0 闪烁、0 空间切走、0 坐标漂移、首击秒跳与展开详情精准定位、收起后透明区 100% 穿透。

---

### Phase 13 — 胶囊 4 形态自定义、动态伴侣形象与微音效
**改动清单**：
1. **平台停靠与头像安全存储（Rust）**：
   - `crates/tracka-platform/src/lib.rs`：实现 `compute_edge_dock_rect()`（左右贴边 `margin = 0`）与 `compute_notch_island_rect()`（主屏顶部居中 `y = mon.top`）及单测；
   - `src-tauri/src/lib.rs`：
     - 根据 `pill_style` + `pill_density` 动态计算 `desired_pill_physical_dims` 和静息停靠位置；
     - 拖拽结束后对 `edge_dock` 执行自动磁吸贴边；切换至 `notch_island` 时立即居中停靠顶部；
     - 实现 `cmd_save_pill_avatar`（2MB 限制 + PNG/JPEG/GIF/WebP 魔数校验 + 禁 SVG）、`cmd_load_pill_avatar`（返回 `data:image/...;base64,...`）、`cmd_clear_pill_avatar`。
2. **前端形象与设置预览台（React + CSS）**：
   - 新增 `src/components/IslandAvatars.tsx`（`radar` / `companion_eye` / `companion_cat` / `custom_image` 四种渲染器）；
   - 新增 `src/utils/sound.ts`（Web Audio 合成微音效 + 试听）；
   - `PillView.tsx` 完整适配 `capsule` / `orb` / `edge_dock`（含 2s 自动贴边收起成 `5×56px` 发光细边、滑过弹开）/ `notch_island`（贴顶圆底对称展开）四种形态，应用 `pill_idle_opacity`、`pill_density`、`pill_border_glow`；
   - `AgentsSettingsPanel.tsx` 新增「胶囊外观与个性」分区：交互式实时胶囊预览台（可切换形态、形象、预览各状态表情、上传/清除自定义头像、调节透明度/密度/流光、开启并试听提示音）。
3. **验证与测试**：
   - Rust 头像安全单测（拒绝 SVG、拒绝伪装魔数、拒绝超 2MB、正常 PNG/WebP 读写与清理）；
   - 磁吸停靠 / 顶部灵动岛多屏几何单测；
   - 全量 `cargo test --workspace` + `./scripts/package_macos.sh` 打包并安装 `/Applications/TrackA.app` 实测验收。

---

## 4. 验证与回归门禁（Gate 11）

新增测试套件 `crates/tracka-engine/tests/gate11_v03_motion_and_island.rs` 与 `tracka-platform` 几何单测，覆盖以下强制断言：
1. **单日用量下钻精确性**：30 天账本数据下，指定历史某一天 `selected_day_start_ms` 时，`totals` / `by_agent` / `by_project` 仅包含该日记录，同时 `daily_trend` 完整保持 30 天且 `today_quick` 恒等于今日真实消耗；
2. **设置向后兼容与清洗**：老版本 JSON（不含 v0.3 任何新字段）无损反序列化出合法默认值；非法枚举值与越界数值（如 `pill_idle_opacity = 5` 或 `island_auto_dismiss_secs = 999`）被安全清洗；
3. **灵动岛锚点零漂移与多屏不越界**：胶囊位于主屏四角、副屏负坐标、顶部中央时，`compute_island_stage_rect` 均精确对齐锚点且结果 100% 落在所属显示器工作区内；
4. **自定义头像安全红线**：校验拒绝 `<svg><script>...`、拒绝非图片字节、拒绝 > 2MB 载荷、验证合法 PNG/JPEG/GIF/WebP 魔数通过且文件名固定无路径穿越；
5. **跨平台编译与运行门禁**：`cargo test --workspace` 全绿 + `npm run build` 0 TypeScript 错误 + `./scripts/package_macos.sh` 生成 `.app`/`.dmg` 无告警。
