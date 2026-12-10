# TrackA 产品需求文档（PRD v0.3 — 真·灵动岛提醒、微动效与交互深度升级版）

**产品名称**：TrackA  
**版本跨度**：`v0.2.2`（多平台控制舱 + 原生 macOS 全空间适配） → `v0.3.0`（灵动岛态势感知 + 生命感微动效 + 个性化悬浮形态）  
**目标平台**：macOS（原生 `NSPanel` 全桌面/全屏跟随，支持刘海/顶部停靠）& Windows 11/10（`SWP_NOACTIVATE` 无焦点悬浮）  
**视觉与交互铁律（沿袭并强化）**：
- 极简精工仪表风（Obsidian / Monochrome 默认 + 6 主题 × 6 本地离线字体）、全量官方 Agent 矢量品牌 Logo、**UI 严格 0 Emoji**；
- 语义色不变量：**青蓝 = 进行中 / 翠绿 = 已完成 / 琥珀 = 待审批·待回复 / 猩红 = 异常·高危**；
- **零打扰红线**：所有灵动岛变形、悬浮预览、状态弹窗均保持非激活（不抢前景应用焦点、不触发 macOS 全屏 Space 切换），且支持**首击即响应**（`acceptFirstMouse`）；
- **动效克制与可达性**：仅用 GPU 合成属性（`transform`、`opacity`、`clip-path`、`grid-template-rows`），支持系统 `prefers-reduced-motion` 及应用内「动效强度」三档开关。

---

## 1. 背景与核心痛点

`v0.2.x` 已完成完整的多 Agent 监控、Token 账本、Git Diff、记忆锚点与 macOS 全桌面/全屏原生适配，但在日常高频使用中存在三个显著体验短板：

1. **面板静态感强、交互反馈与下钻缺失**：
   - 控件缺少统一的 `hover` / `active` 触感反馈与过渡动效，切换 Tab / 筛选 / 展开详情偏生硬；
   - 大量信息依赖浏览器原生 `title="..."` 提示，在 macOS 非激活 `NSPanel` 中延迟长达 1 秒甚至无法稳定触发；
   - 数据可视化“只看不点”：如「用量」页的日消耗柱状图只能看高低、不能点击某一天下钻查看当天的平台与项目明细；「历史」「用量」「会话」之间缺少点击联动。
2. **状态变动提醒体验割裂且信息密度低**：
   - 系统原生 Toast 容易被 macOS 专注模式折叠、样式平庸且缺少 Agent Logo 与一键操作按钮；
   - 现有悬浮胶囊在报警时仅拉长为一条拥挤的单行条，且在任务完成、错误、状态恢复等关键跃迁时缺少“聚焦一眼看懂变化”的动态呈现。
3. **悬浮胶囊形态与人格化表达单一**：
   - 只有单一横向药丸形态，长时间常驻在代码区上方偶有遮挡感；缺少边缘磁吸半隐、迷你雷达球、顶部刘海贴合以及个性化状态形象/皮肤。

### v0.3 核心成功指标
- **首击响应与 0 失焦**：灵动岛弹出态任意按钮（秒跳 / 展开详情 / 已阅）首击响应率 **100%**，全屏 IDE/终端下展开与收起 **0 次空间跳切、0 次焦点劫持**。
- **数据下钻效率**：用量页从发现异常消耗日到查看该日按 Agent/按项目归因，从“无法查看”缩短至 **1 次点击（< 100ms）**。
- **渲染与资源红线**：动效全程稳定 **60 fps**，展开/收起 **0 闪烁/0 窗口抖动**，静息状态下 OS 窗口缩回紧凑包围盒（0 透明死区拦截点击），常驻内存仍控制在 **< 60 MB**。

---

## 2. 功能架构总览

| 模块 | 名称 | 核心解决的问题 | 优先级 |
|---|---|---|---|
| **M7** | **真·灵动岛状态变形与悬停速览（True Dynamic Island）** | 状态变动时胶囊高亮流光并有机变形成信息卡片；悬停胶囊快速预览任务列表并一键秒跳 | **P0** |
| **M8** | **面板生命感微动效与交互补全（Living HUD & Drill-Down）** | 全站 hover/press 触感、滑动指示器、零延迟 HUD Tooltip、用量页点击日期下钻与跨页联动 | **P0** |
| **M9** | **胶囊形态、磁吸停靠与形象自定义（Capsule Form & Persona）** | 4 种悬浮形态（药丸 / 雷达球 / 侧边磁吸条 / 顶部灵动岛停靠）+ 状态伴侣形象/自定义头像 + 实时预览 | **P1** |
| **M10** | **触感微音效与动效偏好中心（Motion & Acoustic Controls）** | 动效强度三档调节、Web Audio 零依赖精工提示音、勿扰联动 | **P2** |

---

## 3. 模块详细规格

---

### M7. 真·灵动岛状态变形与悬停速览（True Dynamic Island）

#### 3.1 设计理念与状态机
悬浮胶囊本身即是“灵动岛”，不再另起孤立的通知条，而是根据实时状态在 **4 种连续形态** 之间通过弹簧曲线有机变形：

```mermaid
stateDiagram-v2
    [*] --> Resting: 静息态 (紧凑胶囊 / 雷达球 / 侧边细条)
    Resting --> AlertIsland: 关键状态跃迁 (待审批 / 待回复 / 异常 / 完成 / 卡死)
    Resting --> PeekIsland: 鼠标悬停 >= 240ms (且无活跃报警卡)
    AlertIsland --> Resting: 倒计时结束 / 点击「已阅」 / 焦点已在该窗口
    AlertIsland --> Drawer: 点击「展开详情」 (抽屉打开并定位展开该 Session)
    AlertIsland --> TargetWindow: 点击「秒跳」 (直达 IDE/终端并标已读)
    PeekIsland --> Resting: 鼠标移出 >= 260ms
    PeekIsland --> TargetWindow: 点击列表中任一 Session (一键秒跳)
    PeekIsland --> Drawer: 点击底部「打开完整控制舱」
```

#### 3.2 状态跃迁触发与防打扰规则
- **支持触发的跃迁事件**（复用后端既有 `StatusTransitionEvent { session, previous_status }`，新增向 `pill` 窗口推送 `island:transition` 事件）：
  1. `→ WAITING_APPROVAL`（高危命令猩红高亮 + `[高危]` 徽标；常规审批琥珀高亮）
  2. `→ WAITING_INPUT`（琥珀高亮）
  3. `→ ERROR`（猩红高亮）
  4. `→ STALLED`（琥珀高亮，含已搁置时长）
  5. `→ COMPLETED`（翠绿高亮，遵循 `notify_on_completed` 设置）
  6. 可选（默认关）：`→ RUNNING`（青蓝轻扫光脉冲，仅胶囊本体高亮，不强制展开大卡）
- **智能静默抑制（零冗余打扰）**：
  - 勿扰模式（`dnd = true`）或单会话静音（`muted = true`）时，**不弹出灵动岛卡片**；
  - 若当前前台窗口已精准命中该 Session（复用 `foreground_matches_session`），仅在胶囊边缘闪过 1 次极轻流光，不展开卡片；
  - **系统原生通知降级策略**：新增设置项 `notification_style`（默认 `"island"`：仅灵动岛变形；可选 `"both"`：灵动岛 + 系统原生通知；或 `"native"`：仅系统通知），避免同一事件弹窗轰炸两次。

#### 3.3 灵动岛变形卡片视觉与交互规范（Alert Island）
- **两段式物理动效**：
  1. **T+0ms（胶囊高亮预触发）**：胶囊边框立刻扫过 1 圈语义色渐变流光（Conic Border Sweep），胶囊做 1 次轻量弹性膨胀（`scale(1.03)`）。
  2. **T+40ms（有机变形展开）**：胶囊以**自身当前锚点**为原点，经弹簧曲线（`280ms`, `cubic-bezier(0.22, 1.12, 0.36, 1)`）平滑扩张为 `348 × 132~156px`（逻辑像素）、`border-radius: 18px` 的圆角灵动岛卡片；内部文字与按钮做 `60ms` 错峰淡入上移。
- **卡片信息结构（1 秒扫读）**：
  - **顶栏**：语义状态呼吸点 + 官方 Agent Logo + 项目名（分支芯片）+ **跃迁胶囊**（如 `进行中 → 待审批` / `进行中 → 已完成`，高危命令显示猩红 `高危` 标签）+ 关闭按钮（`×`）。
  - **主体（最多 2 行截断）**：
    - `WAITING_APPROVAL`：显示待审批命令摘要（等宽字体高亮，如 `git push --force origin main`）；
    - `COMPLETED`：优先显示记忆锚点 `进展` 或 `last_agent_conclusion`，附带改动文件数（如 `改动 4 个文件`）；
    - `ERROR / STALLED / WAITING_INPUT`：显示 `status_reason` 或等待提示。
  - **底栏操作与队列**：
    - 左侧主动作：**`秒跳窗口`**（主色高亮按钮）+ **`展开详情`**（打开抽屉并自动切到「活跃」Tab、滚动并展开该 Session 卡片）；
    - 右侧：**`已阅`** 按钮；若同时有多条未消费跃迁，显示 **`1 / 3` 翻页徽标**（支持点击或滚轮切换）。
  - **底部极细倒计时进度条（2px）**：
    - `COMPLETED` 默认 **5 秒** 自动缩回静息胶囊；
    - `WAITING_APPROVAL / WAITING_INPUT / ERROR` 默认 **10 秒** 后自动缩回**紧凑提醒胶囊**（保留待处理计数与状态色，不丢状态），或用户可配置“待审批保持展开直到处理”；
    - **悬停暂停**：鼠标移入卡片即刻暂停倒计时，移出后继续剩余时间（保底至少 1.5s）。

#### 3.4 胶囊悬停快速预览（Hover Quick-Peek）
- 当处于静息态且鼠标悬停在胶囊上超过 **240ms**（非拖拽状态、抽屉未打开）：
  - 胶囊自动以同样丝滑的灵动岛方式展开为 **迷你任务速览岛**（宽 `320px`，高自适应 `110~236px`）；
  - 展示按紧急度排序的前 **4 条活跃会话**（每行：状态点 + Agent Logo + 项目名 + 精简状态/耗时，整行可点击直接 **`秒跳窗口`**）；
  - 底部提供一行轻入口：`展开全部 N 个会话（点击打开抽屉）`；
  - 鼠标移出岛区域 **260ms** 后平滑缩回静息胶囊。

#### 3.5 真·灵动岛“零闪烁”工程方案（透明舞台容器法）
为彻底规避逐帧调用 OS 窗口 `setFrame` 造成的 WebKit 重排闪烁，统一采用 **“单次原子扩张舞台 + CSS GPU 弹簧变形 + 收起完毕再收缩窗口”** 架构：

1. **锚点自感知扩张（Smart Anchor Expansion）**：
   - 根据胶囊中心点在所在显示器工作区中的位置自动判定扩张方向：
     - **顶部停靠 / 刘海模式**：以**顶部居中**为锚点向左右和下方对称展开；
     - **屏幕左上 / 右上**：以**左上角 / 右上角**为锚点向下展开；
     - **屏幕左下 / 右下**：以**左下角 / 右下角**为锚点向上展开；
     - 确保变形期间**静息胶囊原本的位置纹丝不动**，绝不跳动或漂移。
2. **展开时序**：
   - Rust 后端通过新增指令 `cmd_set_pill_island_bounds(mode, width, height, anchor_mode)`，一次性以非激活方式（macOS `setFrame:display:animate:NO` / Win32 `SWP_NOACTIVATE`）将透明 `pill` 窗口扩至目标舞台尺寸，并同步把锚点方位传给前端；
   - 前端 `.island-surface` 在首帧保持与静息胶囊完全一致的几何尺寸与 `border-radius: 9999px` 并贴齐对应锚角，下一动画帧由 CSS `transition` 弹簧平滑变形至大卡片。
3. **收起时序**：
   - 先由前端 CSS 将 `.island-surface` 弹簧缩回静息胶囊尺寸（`220ms`）；
   - 待 `transitionend` 触发（加 `280ms` 兜底定时器）后再调用 Rust 原子缩回紧凑窗口尺寸，保证静息时屏幕上**零多余透明点击拦截区**。

---

### M8. 面板生命感微动效与交互深度补全（Living HUD & Drill-Down）

#### 8.1 全站统一动效语言与自定义 HUD Tooltip
- **统一动效令牌（`styles.css`）**：
  - `Hover`：`140ms ease-out`（背景微亮、边框从 `--hairline` 提亮至 `--rim`、图标不透明度从 `0.65 → 1`）；
  - `Press`：`90ms ease-out`（交互按钮统一 `active:scale-[0.97]`）；
  - `Spring`：`240ms cubic-bezier(0.22, 1, 0.36, 1)`（滑块切换、灵动岛变形、卡片展开）；
  - `Drawer Entrance`：抽屉每次由隐藏变显示时监听 `drawer:shown` 事件，触发一次 `150ms` 淡入 + 微缩放位移（`opacity: 0 → 1`, `translateY(-5px) scale(0.985) → none`）。
- **全站自定义零延迟 HUD Tooltip 组件（`<HudTooltip>`）**：
  - 替换所有核心按钮、柱状图、KPI 明细、风险徽标、状态灯上的原生 `title` 属性；
  - 延迟 `120ms` 出现（图表柱子 `0ms` 即时跟随），带 `100ms` 淡入微移与边界防溢出定位，统一采用 TrackA 精工暗色/亮色浮层风格。
- **滑动指示器（Segmented & Tab Inkbar）**：
  - 主导航 4 Tab（`活跃 | 历史 | 用量 | 接入`）底部指示条改为平滑滑动的下划线；
  - 抽屉内所有分段开关（`列表 / 仓库`、`今日 / 7 天 / 30 天`）增加底层滑动高亮块（sliding pill indicator）。

#### 8.2 「用量」页可探索与点击下钻（[UsageAnalyticsView.tsx](file:///Users/wdy/Desktop/my_project/TrackA/src/components/UsageAnalyticsView.tsx)）
1. **日消耗柱状图交互升级**：
   - **Hover 即时浮层**：鼠标滑过任意日期柱子时，当前柱子高亮微抬、其他柱子柔和退淡（`opacity: 0.45`），柱顶上方立即浮出结构化 HUD 卡片：
     - 日期（如 `12-08 · 周二`）
     - 总 Token + 等效费用（如 `2.41M tok · $4.82`）
     - 3 段迷你比例色条：新增输入 / 缓存命中 / 输出
   - **Click 点击选中某一天（单日下钻）**：
     - 点击任意日期柱子后该柱子进入「锁定选中态」（顶部小三角指针 + 亮色边框）；
     - 调用升级后的 `cmd_get_usage_report({ days, selectedDayStartMs })`（后端 `storage::query_usage_report` 按 `[day_start_ms, day_start_ms + 86_400_000)` 过滤统计，同时保留完整 `daily_trend` 趋势数组）；
     - 上方 **3 列 KPI 指标卡**、下方 **按 Agent 平台分布**、**按项目仓库归因** 全部联动刷新为**选中那一天的真实数据**；
     - 顶部趋势栏出现清晰的状态芯片：`正在查看 12-08 单日明细  [返回 30 天汇总]`（再次点击同一柱子或按 `Esc` 也可退出单日筛选）。
2. **KPI 指标卡 & 排行行交互**：
   - 3 列 KPI 单元格支持 `hover` 亮底，移入「总消耗 Token」即时浮出精确到个位数的四项拆分（新增输入 / 缓存写入 / 缓存读取 / 输出）；
   - 「按 Agent 平台」与「按项目仓库」行支持 `hover` 整行高亮 + 进度条提亮；
   - **点击项目仓库行**：支持一键跳转到「历史」Tab 并自动填入该 `projectFilter`，直接回看那个项目做了哪些任务！
   - 柱状图与横向进度条在切换周期/选中日期时带平滑高度/宽度过渡动画。

#### 8.3 「活跃」会话卡片交互升级（[SessionCard.tsx](file:///Users/wdy/Desktop/my_project/TrackA/src/components/SessionCard.tsx)）
- **Hover 层次与微反馈**：
  - 鼠标移入会话行时，左侧 2px 语义状态光条平滑点亮（即使非阻塞态也呈现柔和的 `--accent` 微光）；
  - 折叠箭头随展开状态做 `180°` 平滑旋转；
  - 次级行内操作（复制摘要 / 置顶 / 静音 / 归档）在悬停或键盘选中时以 `opacity + translateX` 顺滑浮出，视觉平时更干净、操作时触手可及。
- **跨平台 60fps 丝滑折叠展开**：
  - 将当前对 WebKit 兼容性不稳定的 `::details-content` 过渡升级为基于 `grid-template-rows: 0fr → 1fr` + `opacity` 的展开容器，在 macOS WKWebView 与 Windows WebView2 上均保持丝滑 60fps。
- **进行中（`RUNNING`）生命感微光**：
  - 正在运行的会话卡片状态标签或行底边缘增加一条极克制的循环微光扫描线（仅在 `motion_level = "full"` 且未开启系统减弱动态时启用）。
- **抽屉定位高亮（配合 M7 灵动岛「展开详情」）**：
  - 新增 `drawer:focus_session` 事件，抽屉打开后自动切到「活跃」Tab、滚动到目标 `session_id`、自动展开该卡片并闪过一次 600ms 的柔和边框脉冲提示位置。

#### 8.4 「历史」与「接入/设置」页交互补全
- **历史页（[HistoryTimelineView.tsx](file:///Users/wdy/Desktop/my_project/TrackA/src/components/HistoryTimelineView.tsx)）**：
  - 日期分组标题（`今天 / 昨天 / YYYY-MM-DD`）可点击折叠/展开，并显示折叠箭头与该日条数；
  - 列表项支持 `hover` 高亮底色与快捷操作按钮丝滑浮现；
  - 点击条目中的项目名标签，可直接设为当前项目筛选条件（支持一键清空筛选）。
- **接入与设置页（[AgentsSettingsPanel.tsx](file:///Users/wdy/Desktop/my_project/TrackA/src/components/AgentsSettingsPanel.tsx)）**：
  - 主题色板支持 `hover` 即时微放大 + 选中态发光外圈；
  - 新增「胶囊外观与动效」分区，内嵌**实时可交互胶囊预览台**（无需关抽屉即可切换形态/形象/触发一次模拟提醒观看灵动岛展开效果！）。

---

### M9. 胶囊形态、磁吸停靠与形象自定义（Capsule Form & Persona）

#### 9.1 四种胶囊悬浮形态（`pill_style`）
所有形态均支持**真·灵动岛状态变形**，仅静息态外观与停靠策略不同：

1. **`capsule`（经典横向胶囊，默认）**：
   - 保持当前低存在感横向药丸，展示状态灯 + Agent 品牌 Logo 与计数。
2. **`orb`（迷你雷达球）**：
   - 静息时仅 `40 × 40px` 圆形雷达徽章 + 状态呼吸环 + 角标总数，占地最小；
   - 鼠标 `hover` 或有状态跃迁时直接以圆心/锚角为原点变形为灵动岛卡片。
3. **`edge_dock`（侧边磁吸隐身条）**：
   - 拖动胶囊靠近屏幕左/右边缘（阈值 `≤ 20px`）时自动吸附贴边；
   - 静息 2 秒后平滑收进屏幕边缘，仅露出一根 `6 × 56px` 的半圆发光状态指示条（**对 IDE/代码区几乎零遮挡**）；
   - 鼠标滑过边缘或发生状态变动时，从屏幕侧边弹性滑出完整胶囊或灵动岛卡片。
4. **`notch_island`（macOS 顶部灵动岛停靠，推荐）**：
   - 一键停靠主屏顶部正中（贴合菜单栏下沿 / MacBook 刘海区域）；
   - 静息时呈极窄深色贴顶条，悬停或报警时以顶部居中为锚点向下优雅绽放，原生感拉满。

#### 9.2 胶囊形象与皮肤自定义（`pill_avatar`）
严格遵循 TrackA 极简精工气质，**拒绝廉价 Emoji**，全部采用高精度矢量 SVG 或用户自定义图片：

1. **`radar`（精工雷达仪表，默认）**：
   - 动态 SVG 同心雷达环：`RUNNING` 时扫描扇区平滑旋转，`WAITING` 时雷达中心锁定闪烁，`COMPLETED` 时稳定常亮翠绿。
2. **`companion_eye`（机甲微眼伙伴）**：
   - 极简几何双瞳/单镜片动态表情（与 Obsidian 黑白美学无缝融合）：
     - `IDLE`：半眯眼慢呼吸打盹；
     - `RUNNING`：专注微亮、视线间歇左右巡检；
     - `WAITING_APPROVAL / INPUT`：睁大眼轻眨 + 琥珀提示光环；
     - `COMPLETED`：眯眼微笑弧线 + 翠绿亮光；
     - `ERROR`：交叉警戒瞳 + 猩红微颤。
3. **`companion_cat`（极简像素猫 / 几何小宠物）**：
   - 线条克制的单色/双色矢量小猫轮廓，耳朵与尾尖随状态微动（运行轻摇、待审批竖耳、空闲蜷缩）。
4. **`custom_image`（自定义头像 / 动图）**：
   - 支持从本地选择 `PNG / JPG / SVG / WebP / GIF`（限制 `≤ 2 MB`，复制到 `~/.tracka/avatars/` 本地持久化，支持圆角裁切），在胶囊左侧作为专属形象显示，外圈自动叠加当前语义状态光环。

#### 9.3 胶囊外观微调项
- **静息透明度**：滑块调节 `35% ~ 100%`（默认 `55%`，悬停与灵动岛展开时自动恢复 `96%` 清晰可读）；
- **信息密度**：`极简（仅状态灯/形象+总数）` / `标准（Logo+分平台计数，默认）`；
- **边缘语义流光开关**：开启后在 `RUNNING` / `WAITING` / `ERROR` 状态显示细腻的边框扫光。

---

### M10. 触感微音效与动效偏好中心（Motion & Acoustic Controls）

- **动效强度（`motion_level`）**：
  - `full`（灵动，默认）：完整弹簧变形、微光扫描、滑动指示器、卡片过渡；
  - `subtle`（精简）：保留基础淡入淡出与 hover 反馈，关闭循环微光与弹簧过冲；
  - `off`（极简/零动画）：所有过渡归零，与系统 `prefers-reduced-motion: reduce` 自动联动。
- **可选轻量合成提示音（`sound_cues`，默认关闭）**：
  - 纯前端 Web Audio API 实时合成（0 外部音频文件、不增加包体积）：
    - `COMPLETED`：单音清脆高频玻璃轻鸣（~180ms）；
    - `WAITING_APPROVAL / INPUT`：柔和双音轻敲；
    - `ERROR / HIGH_RISK`：低沉双脉冲警示音；
  - 勿扰模式开启或当前焦点已在该窗口时自动静音；设置页提供「试听」按钮。

---

## 4. 数据结构、IPC 契约与架构变更清单

### 4.1 `AppSettings` 新增字段（全部带 `#[serde(default)]` 向后兼容）
位于 [crates/tracka-engine/src/engine.rs](file:///Users/wdy/Desktop/my_project/TrackA/crates/tracka-engine/src/engine.rs) 与 [src/types.ts](file:///Users/wdy/Desktop/my_project/TrackA/src/types.ts)：
- `notification_style: String` — `"island"`（默认）| `"both"` | `"native"`
- `island_auto_dismiss_secs: u32` — 默认 `6`（范围 `3..=30`，完成态取 `min(val, 5)`）
- `island_hover_peek: bool` — 默认 `true`（胶囊悬停速览开关）
- `pill_style: String` — `"capsule"`（默认）| `"orb"` | `"edge_dock"` | `"notch_island"`
- `pill_avatar: String` — `"radar"`（默认）| `"companion_eye"` | `"companion_cat"` | `"custom_image"`
- `pill_custom_avatar_path: Option<String>` — 指向 `~/.tracka/avatars/<file>` 的安全本地路径（校验路径遍历与白名单扩展名）
- `pill_idle_opacity: u8` — 默认 `55`（范围 `35..=100`）
- `pill_density: String` — `"standard"`（默认）| `"compact"`
- `pill_border_glow: bool` — 默认 `true`
- `motion_level: String` — `"full"`（默认）| `"subtle"` | `"off"`
- `sound_cues: bool` — 默认 `false`

### 4.2 新增 / 升级 Tauri Commands & Events
- **Usage 单日下钻**：
  - 升级 `cmd_get_usage_report(days: Option<u32>, selected_day_start_ms: Option<i64>) -> UsageReportPayload`
  - `UsageReportPayload` 新增 `selected_day_start_ms: Option<i64>` 与 `selected_day_label: Option<String>`，确保前端明确区分“多日汇总”与“单日下钻”。
- **真·灵动岛窗口舞台控制**：
  - 新增 `cmd_set_pill_island_bounds(width: u32, height: u32, anchor: Option<String>) -> PillAnchorInfo`：按当前胶囊锚点原子扩张/收缩透明窗口并返回实际展开方向（`anchor_x: "left" | "center" | "right"`, `anchor_y: "top" | "bottom"`），同时在窗口内保持防出界钳位（`clamp_to_visible_monitors`）。
  - 新增 `cmd_open_drawer_for_session(session_id: String)`：打开抽屉并派发 `drawer:focus_session` 事件，直接定位并展开该会话卡片。
  - 新增 `cmd_pick_or_save_pill_avatar(data_base64: String, ext: String) -> Result<String, String>`（带严格体积 ≤ 2MB、魔数校验与后缀白名单）。
  - 新增 `cmd_simulate_island_alert()`：供设置页「胶囊预览台」一键触发测试态灵动岛效果。
- **后端 → 前端事件**：
  - `island:transition`：携带 `{ event_id, session, previous_status, timestamp_ms, suppressed_by_focus }`，由 `dispatch_status_toast` 统一触发（与聚焦抑制、勿扰规则共用同一道防线）；
  - `drawer:shown`：抽屉由隐藏变为可见时派发，驱动进场微动效；
  - `drawer:focus_session`：携带 `{ session_id }`，驱动抽屉切换 Tab、滚动、展开并高亮脉冲；
  - `drawer:filter_history_project`：跨 Tab 联动（从「用量」页项目行直跳「历史」页并筛选该项目）。

---

## 5. 分阶段交付路线图与验收标准

### Phase 11 — 面板动效体系与交互下钻（预计最先落地）
- **交付范围**：
  - 全站动效令牌、`motion_level` 开关与 `<HudTooltip>` 零延迟浮层；
  - 主导航 Tab 滑动下划线 + 分段控件滑动滑块 + 抽屉进场微动效；
  - **用量页完整升级**：柱状图 hover 即时构成浮层、**点击任意日期下钻单日 KPI/Agent/项目归因**（含后端 `selected_day_start_ms` 查询与单元测试）、点击项目行跨 Tab 跳历史筛选；
  - **会话卡片 & 历史页升级**：hover 光条/操作浮现、`grid-template-rows` 60fps 丝滑折叠、Running 微光、历史日期分组折叠与项目点击筛选。
- **验收标准**：
  - 在「用量」页选 `30 天` 后点击任意历史柱子，KPI、按 Agent、按项目在 `< 100ms` 内准确切到该日数据，点返回恢复汇总；
  - macOS 全屏与普通桌面下所有 hover、Tooltip、Tab 切换、卡片展开均 60fps 无卡顿、无原生 `title` 遮挡或失灵。

### Phase 12 — 真·灵动岛状态变形与悬停速览（核心亮点）
- **交付范围**：
  - `cmd_set_pill_island_bounds` 透明舞台锚点扩张/收缩协议（兼容 macOS `NSPanel` 全屏/全桌面 & Windows `SWP_NOACTIVATE`）；
  - `island:transition` 实时状态跃迁推送、胶囊语义流光脉冲 + 弹簧变形信息卡、多事件队列翻页、悬停暂停倒计时、首击直接「秒跳 / 展开详情 / 已阅」；
  - 胶囊悬停 240ms 迷你任务速览岛（Hover Quick-Peek）；
  - 设置页「提醒方式（灵动岛 / 双重 / 仅系统）」与「试看一次灵动岛提醒」按钮。
- **验收标准**：
  - 全屏 IDE 编码时后台 Agent 进入 `WAITING_APPROVAL` 或 `COMPLETED`：胶囊先扫光再从原地丝滑变形成信息卡，**不切桌面、不抢输入焦点**；
  - 鼠标移入卡片倒计时暂停，点击「秒跳」一次即切到目标窗口，点击「展开详情」直接打开抽屉并展开高亮该卡片；
  - 卡片收起后胶囊窗口恢复紧凑包围盒，原卡片覆盖的屏幕区域点击完全穿透给底层 IDE。

### Phase 13 — 胶囊形态自定义、形象伴侣与微音效
- **交付范围**：
  - 4 种胶囊形态（经典药丸 / 迷你雷达球 / 侧边磁吸隐身条 / macOS 顶部灵动岛停靠）；
  - 3 套内置动态矢量形象（精工雷达 / 机甲微眼 / 极简像素猫）+ 本地自定义图片上传（含魔数与大小校验）；
  - 静息透明度、信息密度、流光开关、Web Audio 合成微音效与设置页实时交互预览台。
- **验收标准**：
  - 切换任意形态与形象即时生效且跨重启持久化；
  - 侧边磁吸条贴边后不遮挡代码编辑区，滑过即滑出、遇报警自动变形成灵动岛；
  - 顶部灵动岛模式在 macOS 主屏顶部居中向下对称展开，无出界与遮挡菜单栏异常。

---

## 6. 风险与边界兜底

1. **多显示器 / 异形屏坐标安全**：`cmd_set_pill_island_bounds` 必须基于当前显示器 `MonitorRect` 计算锚点与边界钳位；若胶囊位于副屏底部或靠近屏幕角，展开方向自动翻转，绝不截断卡片按钮。
2. **灵动岛展开期间拖拽冲突**：岛展开时仅在顶部标题区保留拖动能力，或拖动开始时自动退出展开态再移动，避免拖拽与按钮点击打架。
3. **快速连续状态切换防抖与队列合并**：同一 `session_id` 在 1.5s 内连续多次状态变化时原地更新当前岛卡片而非重复堆积多张旧卡；高频并发不同会话自动合并进 `1 / N` 队列。
4. **自定义头像安全红线**：校验图片魔数（PNG/JPEG/GIF/WebP/SVG 清洗或禁外部脚本 SVG）、限制 `≤ 2MB`、写入 `~/.tracka/avatars/` 并禁用路径穿越，延续 TrackA 既有安全基线。
