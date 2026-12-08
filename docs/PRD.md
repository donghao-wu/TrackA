# 产品需求文档（PRD v1.0 定稿）

**产品名称**：TrackA  
**产品定位**：面向多 Agent 并行开发者的轻量桌面**会话状态雷达**与 **3 秒上下文恢复助手**  
**文档状态**：v1.0 已定稿（全部核心产品与技术决策已确认，可进入 Phase 1 PoC）  
**目标平台**：Windows 11/10 & macOS（优先确保当前开发机 Windows 体验打磨，架构天然跨平台）  
**技术栈**：Tauri v2（Rust 后端 + 原生 Rust Hook Relay CLI）+ React 19 / TypeScript / Tailwind CSS + SQLite (WAL)

---

## 1. 背景与目标

### 1.1 问题陈述
现代开发者日常会在 **Claude Code、Antigravity、Cursor、Codex CLI、Gemini CLI** 等多个 AI Agent 工具之间高频切换，同时并行推进多个项目/分支的任务。这种工作流带来了显著的“伪并发”效率陷阱：

1. **任务遗忘与长尾空等**：向 Agent A 发出指令后切去处理任务 B，Agent A 很快卡在“请求执行命令审批”或“已跑完等你验收”，但用户直到 30 分钟后才偶然发现。
2. **上下文失忆与切换损耗**：同时挂着 4–5 个会话，切回任意一个时忘记了它的原始目标、完成了哪些子步骤、改了哪些文件、当前到底卡在什么问题上，每次切换都要花 1–3 分钟重新翻聊天记录。
3. **工具割裂**：终端里的 CLI Agent、IDE 里的 Composer、独立桌面 Agent App 各管各的，缺乏统一视角和统一提醒策略。

### 1.2 产品愿景与核心价值
打造一款**极轻、零侵入、本地优先**的桌面辅助工具：
- **不改变用户原有习惯**：继续在你喜欢的终端、Cursor、Antigravity 中原生启动和使用 Agent，无需迁入新的“全家桶工作台”。
- **全局态势一目了然**：通过极简悬浮胶囊与系统托盘，实时聚合所有活跃 Agent 会话的运行状态。
- **精准防打扰提醒**：仅在“真正需要你介入”或“搁置过久”且你不在当前窗口时主动通知。
- **3 秒上下文恢复**：每个会话自动沉淀结构化“认知快照”（目标、进度条、最近动作、阻塞原因、改动文件、手动备忘），点击即可一键跳回对应窗口继续工作。

### 1.3 核心成功指标（个人效率与产品验证指标）
- **阻塞响应时间（TTRA）**：Agent 进入 `待审批/待输入` 状态到用户切回处理的平均间隔缩短 **70%+**。
- **上下文恢复耗时**：切回陌生并行会话后，看懂进度并做出下一步决策的耗时控制在 **5 秒内**。
- **轻量性能红线**：常驻内存 **< 50MB**，对宿主 Agent 的 Hook 延迟 **< 20ms**，零阻塞、零崩溃。

---

## 2. 目标用户与典型场景

### 目标用户画像
- **重度多 Agent 开发者**：同时使用 2 种及以上 AI 编程工具（例如 Antigravity + Claude Code + Cursor），日常保持 2–8 个并发开发/调研/修 Bug 会话的工程师或独立开发者。

### 核心用户故事（User Stories）

| 编号 | 场景 | 用户故事 | 期望结果 |
| :--- | :--- | :--- | :--- |
| **US-01** | 防遗忘审批 | 我在 Claude Code 里让它跑重构并切去写 Cursor 里的前端代码，2 分钟后 Claude Code 弹出危险命令权限确认。 | 桌面弹出带命令摘要的通知，悬浮胶囊亮黄呼吸；我点击通知直接切回该终端按 `y`，全程不被遗忘。 |
| **US-02** | 防搁置兜底 | 我让 Antigravity 调研方案并完成了输出，但我当时正在开会没理会，过了 15 分钟彻底忘了这事。 | 15 分钟后收到一条温和的“已搁置提醒”，悬浮胶囊显示 `已等待 15m`，避免任务烂尾。 |
| **US-03** | 3 秒恢复上下文 | 下午开了 4 个不同项目的 Agent 会话，切回项目 C 前完全忘了刚才让它改什么、做到哪一步了。 | 按快捷键呼出抽屉，一眼看到项目 C 的**任务目标、3/5 进度清单、最近修改的 4 个文件、以及我随手记的 1 句备忘**，瞬间接上思路。 |
| **US-04** | 不被打扰 | 我正盯着 Cursor 窗口看它实时写代码，它每调一个工具或写完一轮回复。 | 工具识别到当前 OS 焦点就在 Cursor 窗口，**静默更新状态、不弹任何通知**，零打扰。 |
| **US-05** | 极简接入 | 我不想手动去改 4 个不同工具复杂的 JSON 配置文件。 | 在设置页点击“自动扫描本机 Agent -> 一键接入”，自动无损配置 Hook，卸载时一键无痕还原。 |

---

## 3. 产品形态与信息架构

### 3.1 形态组合（默认：悬浮胶囊 + 系统托盘并存）
1. **默认主入口 — 迷你置顶悬浮胶囊（Floating Pill HUD，默认开启）**：
   - 停靠屏幕边缘/角落，可拖拽、支持磁吸贴边、支持半透明，可随时一键收进系统托盘并在两者间无缝切换。
   - **置顶不抢焦点**，单行显示聚合状态计数与呼吸动效（例：`●2  ▲1  ✓1`）。
2. **核心交互面 — 会话上下文抽屉（Session Drawer）**：
   - 点击胶囊、点击托盘图标、或按下全局热键（默认 `Alt+Shift+A`，可自定义）展开。
   - 按**紧急度优先**分组排序：`待处理（审批/提问/报错）` > `运行中` > `已完成（未读）` > `已搁置/历史`。
3. **静默常驻 — 系统托盘（System Tray，与胶囊并存）**：
   - 托盘图标随最高优先级状态变色（绿/黄/红/灰），右键快捷菜单支持“显示/隐藏悬浮胶囊 / 勿扰模式 / 暂停提醒 / 退出”。
4. **主动触达 — 原生桌面通知（Toast Notification）**：
   - 包含 `[Agent 图标] 项目名 · 状态`，正文展示具体上下文（如待审批命令/提问内容/完成摘要），支持点击直接聚焦目标窗口。

### 3.2 会话卡片信息结构（实现“3 秒上下文恢复”）

每张活跃会话卡片在抽屉中展示以下精炼结构（收起态 2 行，展开态完整上下文）：

```text
┌──────────────────────────────────────────────────────────┐
│ [🟡 待审批 · 4m]  my-backend-api (feat/oauth)   [Claude] │
│ 目标: 重构 OAuth token 刷新逻辑并补充单元测试            │
│ 阻塞: 请求执行 `npm test -- auth.spec.ts`                │
│ 进度: ▓▓▓░░ 3/5  · 当前: 运行认证模块集成测试            │
│ ──────────────────────────────────────────────────────── │
│ (展开区)                                                 │
│ ☑ 分析现有 refresh_token 并发竞态问题                    │
│ ☑ 实现分布式锁防重入刷新                                 │
│ ☑ 补充 mock 测试用例                                     │
│ ☐ 修复失败的边界断言  /  ☐ 更新文档                      │
│ 改动文件 (3): auth.ts, tokenStore.ts, auth.spec.ts       │
│ 我的备忘: [ 记得测一下 401 并发重放场景... (点击可编辑) ] │
│                              [ 置顶 ] [ 归档 ] [ 跳回窗口 ]│
└──────────────────────────────────────────────────────────┘
```

---

## 4. 功能需求清单（分优先级）

### 4.1 P0 — MVP 核心必做（跑通端到端闭环）

| 模块 | 功能点 | 详细需求描述 |
| :--- | :--- | :--- |
| **F1. 采集与一键接入** | 首批全覆盖 5 大主力 Agent + 开放适配层 | MVP 原生支持 **Antigravity、Claude Code、Cursor、Codex CLI、Gemini CLI** 五大主流 Agent；并抽象统一的 **Adapter 注册机制**（标准 Local Event Protocol + JSONL/Watch 适配器接口），以便后续快速接入 OpenCode、Windsurf、Cline、Roo Code、Aider 等其他主流 Agent。 |
| | 一键自动接入 / 卸载 | 扫描本机已安装的 Agent 配置目录；JSON 无损合并写入 Hook 配置（保留用户原有 Hook，写前自动备份）；支持一键无痕移除。 |
| | 极速防阻塞 Hook Relay | 原生编译轻量上报器，单次执行 < 20ms，Daemon 未启动时静默 Fail-Open，绝不影响 Agent 正常运行。 |
| | Push + Pull 状态校准 | 后台 Watchdog 每 5 秒校验关联进程存活与本地 JSONL 文件活跃度，自动清理或标灰“僵尸会话”。 |
| **F2. 统一状态机** | 6 大活跃状态追踪 | 准确识别并展示：`RUNNING（运行中）`、`WAITING_APPROVAL（待审批）`、`WAITING_INPUT（待回复）`、`COMPLETED（已完成）`、`ERROR（异常）`、`STALLED（疑似卡死）`。 |
| | Pre-to-Post 审批推断 | 针对缺少显式权限 Hook 的工具，支持 `PreToolUse` 停滞超时（默认 5 秒可配）自动标记“待确认”。 |
| | 耗时与搁置计时 | 实时显示“本轮已运行 Xm”、“等你处理已 Xm”，直观暴露被搁置的任务。 |
| **F3. 3 秒上下文快照** | 确定性结构化提取 | 自动提取：项目名、工作路径、Git 分支、Agent 类型与模型、任务目标（首条/最新 Prompt）、结构化步骤清单（解析 `TodoWrite` / `update_steps` 等）、最近工具动作、改动文件列表、阻塞点原文。 |
| | 手动轻量上下文备忘 | 允许用户在任意会话卡片上补充 1 句自定义标签/备忘（如“先合并 PR #42 再继续”）与手动置顶（Pin），弥补 AI 看不见的个人意图。 |
| **F4. 桌面 HUD 与交互** | 置顶悬浮状态胶囊 | 迷你无边框置顶浮窗（不抢焦点），实时显示各状态数量，有待处理项时柔和呼吸提示；支持拖动定位与贴边收起。 |
| | 会话抽屉面板 | 全局热键/点击展开；支持按状态筛选、按项目分组、关键词搜索；支持一键归档/清空已完成会话。 |
| | 一键跳回目标窗口 | 点击卡片或通知，直接激活并置顶对应的终端窗口、Cursor 窗口或 Antigravity 窗口。 |
| **F5. 智能防打扰提醒** | 分级状态变更通知 | 默认仅对 `WAITING_APPROVAL`、`WAITING_INPUT`、`ERROR`、`COMPLETED` 触发桌面通知（可按状态逐项开关音效/弹窗）。 |
| | 前景焦点抑制 | 检测 OS 当前前台窗口，若用户正在查看目标会话所在窗口，自动抑制弹窗和提示音。 |
| | 搁置超时再提醒 | 若会话处于 `WAITING_*` 或 `COMPLETED（未读）` 超过设定阈值（如 15 分钟），发送一次温和的防遗忘提醒（支持一键关闭或自定义间隔）。 |

### 4.2 P1 — 体验增强（v1.0 完善）

- **更多主流 Agent 生态扩展**：基于统一 Adapter 协议快速扩展 OpenCode、Windsurf、Cline / Roo Code、Aider、GitHub Copilot CLI 等。
- **会话时间轴与历史回溯（Session History）**：本地 SQLite 保留近 30 天归档会话，支持按项目/日期回看“昨天我在多个项目里分别让 Agent 做了什么”，方便站会/周报同步或断点续做。
- **多项目“任务组（Workspace Group）”视图**：将同一项目下由不同 Agent 跑的多个会话自动聚合（例如同一仓库里 Cursor 改前端 + Claude Code 改后端 + Antigravity 做测试），一眼看清项目整体进度。
- **自定义规则与勿扰日程**：如“全屏演示/会议软件运行时自动静默”、按特定项目屏蔽提醒。
- **（可选扩展，默认关闭）高级本地解析规则增强**：针对不同框架/Agent 的日志格式持续增强确定性提取规则（如更精准的测试结果解析、PR/Commit 关联、Subagent 树状进度展示），全程保持 100% 本地零外部 LLM 依赖。

### 4.3 P2 — 远期探索（v2.0 想象空间）

- **跨 Agent 上下文接力（Context Handoff）**：一键将某会话的“目标 + 已完成步骤 + 改动文件 + 阻塞结论”复制为标准 Markdown Handoff Prompt，粘贴给另一个 Agent 无缝接手。
- **通知卡片内轻量快捷操作**：针对支持的 Agent，探索直接在抽屉/通知中查看审批命令详情或做快捷标记（需严格评估安全边界，坚持“观察为主、不越权执行”原则）。
- **Token / 用量与效率洞察**：统计每日并发会话数、平均等待响应时长、各 Agent 耗时分布与本地 Token 消耗趋势。

---

## 5. 核心状态与提醒规则表

| 状态 | 颜色标识 | 触发条件示例 | 默认桌面通知 | 搁置超时再提醒 |
| :--- | :---: | :--- | :---: | :---: |
| **WAITING_APPROVAL**（待审批） | 🟠 橙色闪烁 | `PermissionRequest` / `PreToolUse` 停滞超时 | **强提醒**（弹窗 + 可选轻提示音） | 是（默认 10 分钟） |
| **WAITING_INPUT**（待回复） | 🟡 黄色呼吸 | `Notification(idle)` / `ask_question` | **标准提醒**（弹窗） | 是（默认 15 分钟） |
| **ERROR**（异常中断） | 🔴 红色常亮 | `Stop(ERROR)` / 关键工具连续失败 | **强提醒**（弹窗） | 是（默认 15 分钟） |
| **COMPLETED**（已完成未读） | 🔵 蓝色标记 | `Stop(NO_TOOL_CALL)` 且非静默中断 | **轻提醒**（弹窗，耗时 < 10 秒的短对话可静默） | 可选（默认 20 分钟） |
| **RUNNING**（运行中） | 🟢 绿色脉冲 | `SessionStart` / `UserPromptSubmit` / 工具活跃 | 否 | 否（无心跳超阈值转 `STALLED`） |
| **STALLED**（疑似卡死） | 🟣 紫色提示 | 处于 `RUNNING` 但进程活跃且 >5m 无事件/日志写入 | **轻提醒** | 否 |

> [!NOTE]
> **短任务防噪规则**：如果一轮对话从发起到完成仅耗时 `< 8 秒`（例如随手问了个小问题），默认不弹完成通知，避免高频打断。

---

## 6. 核心数据模型（SQLite 概要）

```json
{
  "session_id": "claude:a1b2c3d4",
  "agent_type": "claude_code | antigravity | cursor | codex_cli | gemini_cli",
  "project_name": "my-backend-api",
  "workspace_path": "d:/Coding/my-backend-api",
  "git_branch": "feat/oauth",
  "model_name": "claude-sonnet-4-6",
  "status": "WAITING_APPROVAL",
  "status_reason": "请求执行终端命令: npm test -- auth.spec.ts",
  "status_changed_at": "2026-12-08T20:30:12+08:00",
  "last_heartbeat_at": "2026-12-08T20:30:12+08:00",
  "host_window": {
    "pid": 24812,
    "app_name": "WindowsTerminal.exe",
    "window_title": "my-backend-api - Claude Code",
    "deep_link_uri": null
  },
  "context_snapshot": {
    "goal": "重构 OAuth token 刷新逻辑并补充单元测试",
    "current_focus": "运行认证模块集成测试",
    "steps": [
      { "title": "分析现有 refresh_token 并发竞态问题", "status": "done" },
      { "title": "实现分布式锁防重入刷新", "status": "done" },
      { "title": "运行认证模块集成测试", "status": "in_progress" }
    ],
    "modified_files": ["src/auth.ts", "src/tokenStore.ts", "tests/auth.spec.ts"],
    "last_tool_call": "Bash: npm test -- auth.spec.ts",
    "ai_summary": null,
    "user_note": "记得测一下 401 并发重放场景"
  },
  "flags": {
    "pinned": false,
    "unread": true,
    "muted": false,
    "archived": false
  }
}
```

---

## 7. 技术选型与非功能性需求

### 7.1 确认技术栈（方案 A：Tauri v2 + Rust 全原生后端）
- **桌面壳与守护引擎**：**Tauri v2 (Rust)** — 常驻内存目标 25–45 MB，安装包 ~10–15 MB，原生支持透明置顶无边框胶囊（`alwaysOnTop` + `skipTaskbar` + Win32 `WS_EX_NOACTIVATE` / macOS `NSFloatingWindowLevel` 不抢焦点）、系统托盘与全局热键。
- **极速 Hook 上报器**：**独立编译的 Rust 单二进制 CLI（`pulse-hook`）** — 与主引擎共享 Rust 协议 crate，冷启动 **2–5 ms**，通过本地 Named Pipe / Unix Socket（或 localhost 30ms 硬超时通道）发完即退，Daemon 未运行时静默 Fail-Open。
- **前端界面**：**React 19 + TypeScript + Tailwind CSS** — 构建高质感悬浮胶囊与快速上下文抽屉面板。
- **持久化与监听**：**SQLite（WAL 模式，`rusqlite`）** + **Rust `notify` crate** 原生文件监听 + **Win32 (`windows` crate) / macOS (`objc2` / AppleScript)** 原生窗口聚焦与焦点检测。

### 7.2 非功能性需求
1. **隐私与安全（Local-First）**：所有会话日志、提示词、文件路径和状态数据 **100% 存储在本地 SQLite**，默认**零网络外发**；敏感字段（如环境变量、疑似 API Key/Token）在展示与日志缓存前做脱敏过滤。
2. **零副作用原则**：Hook 上报器仅做只读观测，绝不拦截、修改或拒绝用户的正常 Agent 行为；即使软件崩溃或未启动，所有 Agent 照常运行。
3. **跨平台兼容性**：核心 Daemon 与 UI 基于 Tauri v2 + Rust，OS 相关能力（窗口聚焦、前景检测、通知）封装在清晰的 Platform Trait 下，一期优先打磨 Windows（Win32），同步预留 macOS 实现。
4. **轻量性能红线**：常驻内存 < 50 MB，空闲 CPU < 1%，Hook 端到端 P99 耗时 < 20 ms。

---

## 8. 分阶段研发路线图

```mermaid
flowchart LR
    M1["Phase 1: 技术验证 PoC (1周)"] --> M2["Phase 2: MVP 个人可用版 (2-3周)"]
    M2 --> M3["Phase 3: v1.0 完整体验版 (2-3周)"]
    M3 --> M4["Phase 4: v2.0 生态扩展"]
```

- **Phase 1 — 技术验证 PoC（1 周）**：
  - 跑通极速 Hook Relay + 本地 Daemon 通信（验证 < 20ms 延迟与 Fail-Open 安全兜底）。
  - 抽象统一 Adapter 接口，并在本机实测 **Antigravity + Claude Code + Cursor + Codex CLI + Gemini CLI** 的 Hook 事件与 JSONL 解析流转。
  - 验证 Windows Win32 进程树回溯与 `SetForegroundWindow` 精准切窗。
- **Phase 2 — MVP 个人可用版（2–3 周）**：
  - 完成迷你置顶悬浮胶囊（默认）+ 会话上下文抽屉 + 系统托盘并存交互。
  - 上线 100% 本地确定性上下文卡片（目标、步骤进度、改动文件、阻塞原因、手动备忘）。
  - 上线焦点抑制通知 + 搁置超时再提醒 + 一键无损安装/卸载 5 大 Agent Hook 配置器。
- **Phase 3 — v1.0 完整体验版（2–3 周）**：
  - 扩展 OpenCode / Windsurf / Cline 等社区主流 Agent 适配器。
  - 上线历史会话回溯、项目任务组聚合、Subagent 树状进度、勿扰规则与 macOS 适配。
- **Phase 4 — v2.0 生态扩展**：
  - 跨 Agent 上下文 Handoff 导出、效率统计洞察、开放自定义 Adapter 插件协议。

---

## 9. 已确认核心决策清单（All Locked）

- [x] **接入范围**：Antigravity + Claude Code + Cursor + Codex CLI + Gemini CLI 全部纳入首批核心，并设计通用 Adapter 架构兼容其他主流 Agent（OpenCode / Windsurf / Cline 等）。
- [x] **视觉形态**：迷你置顶悬浮胶囊与系统托盘**并存**，默认显示迷你置顶悬浮胶囊（支持随时切换与全局快捷键展开抽屉）。
- [x] **上下文策略**：采用 **100% 本地确定性结构化提取**（零外部 LLM 费用、零延迟、数据完全不出本机）。
- [x] **技术栈选型**：采用 **方案 A — Tauri v2（Rust 后端 + 原生 Rust Hook Relay CLI）+ React/TypeScript/Tailwind CSS + SQLite (WAL)**。

---

## 10. 下一步执行准备（Phase 1 PoC 启动清单）

1. **环境初始化**：安装 Rust 工具链（`rustup`）与 Windows MSVC Build Tools（WebView2 若已预装则无需额外安装）。
2. **建立工程骨架**：在选定目录初始化 Cargo Workspace（`crates/protocol`、`crates/pulse-hook`、`crates/core-daemon`、`src-tauri`）与 React/Vite 前端。
3. **PoC 核心验收目标**：
   - `pulse-hook.exe` 实测冷启动 + 上报延迟 < 20ms 且 Fail-Open 安全；
   - 在本机真实捕获至少 2–3 个已安装 Agent（如 Antigravity / Cursor / Claude Code）的生命周期事件并驱动统一状态机；
   - 跑通置顶不抢焦点的迷你悬浮胶囊 + 点击抽屉卡片精准聚焦 Windows 目标窗口。
