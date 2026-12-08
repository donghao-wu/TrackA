# 跨 Agent 会话追踪与上下文助手：可行性调研与技术实现方案

> [!IMPORTANT]
> **核心结论**：该想法在 **产品需求** 与 **技术实现** 上均具备**极高可行性**。2026 年主流 AI Coding Agent（Claude Code、Antigravity、Cursor、Codex CLI、Gemini CLI）已全面收敛到 **「生命周期 Hook（stdin JSON）+ 本地 JSONL 会话日志」** 双轨架构，这使得零侵入、低延迟、跨工具的统一会话追踪完全可行。
>
> **形态建议**：**不要做成纯 IDE 插件，也不要做成重型任务编排大盘**，而应采用 **「本地常驻轻量桌面悬浮胶囊/托盘 App（核心展现）+ 各 Agent 极薄 Hook 适配插件（事件采集）」的混合形态**。

---

## 1. 痛点验证与 2026 竞品格局分析

开发者同时运行 3–6 个跨工具（终端 CLI + IDE + 独立 Agent App）并行会话时，效率下降的本质是**两类叠加损耗**：

1. **注意力黑洞（State Blindness）**：忘记某个终端或 IDE 窗口里的 Agent 已经执行完毕、报错中断，或卡在“请求审批命令/回答澄清问题”上，白白搁置十几分钟甚至数小时。
2. **上下文重建税（Context Reconstruction Tax）**：40 分钟后再切回某个并行会话时，需要上下翻聊天记录、查 `git diff` 才能想起来“我刚才让它干嘛来着？做到哪一步了？现在卡在哪个决策点？”。

### 现有同类工具格局与空白机会

| 阵营 | 代表项目 | 核心机制 | 解决的问题 | 尚未解决的明显短板 |
| :--- | :--- | :--- | :--- | :--- |
| **重型编排器** | Vibe Kanban、Claude Squad、Conductor | 强制在其 Web 看板或 `tmux` + `git worktree` 容器内启动和管理 CLI Agent | 隔离并行开发、集中看板 | **侵入性强**：必须改变原有工作流；无法追踪原生打开的 Cursor/Antigravity GUI 会话；多 Worktree 带来严重的合并冲突税。 |
| **轻量提醒器** | Next Notify、AgentTray、AgentHUD | 借助 Hook 或本地状态轮询，在托盘/悬浮条显示状态点并弹窗提醒、点击跳转窗口 | 解决“状态变化提醒”和“快速切窗” | **几乎无上下文记忆**：只告诉你“某会话待输入/已完成”，不提供任务进度清单、改动文件摘要、阻塞原因和搁置告警；部分纯 Hook 方案在 Agent 崩溃时会产生“僵尸运行态”。 |
| **本产品定位（空白切入点）** | **被动感知的跨 Agent 认知驾驶舱** | **Push（Hook）+ Pull（日志/进程校准）双通道**，不接管启动方式，原生兼容 CLI + IDE + 独立 Agent | **状态精准追踪 + 智能防打扰提醒 + 3 秒上下文恢复卡片** | 专注成为开发者的**外部工作记忆（External Working Memory）与注意力路由器**。 |

> [!TIP]
> **差异化护城河**不在于“又做一个托盘红绿灯”，而在于把 **「提醒你回去」** 升级为 **「在提醒的那一刻，用 3 秒钟帮你想起全部上下文和当前阻塞点，并一键直达现场」**。

---

## 2. 产品形态深度对比：为什么不是“纯插件”？

用户最初设想是“轻量桌面插件（形式有待商榷）”。我们对 5 种主流形态做了系统评估：

| 候选形态 | 跨 Agent 覆盖能力 | 常驻可见性 / 防遗忘 | 上下文展示空间 | 资源开销 | 综合结论 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **A. 纯 IDE 插件**（VS Code / Cursor Extension） | 差（IDE 关闭或最小化即失效，难管独立终端里的 Claude Code 与 Antigravity） | 差（切到浏览器、终端或另一个 IDE 窗口就被挡住） | 中（Sidebar） | 低 | **不推荐作为主形态** |
| **B. 纯 Web Dashboard**（localhost 网页） | 强（后端 Daemon 采集） | 极差（容易被淹没在 30 个浏览器 Tab 里，用户会忘记去看） | 极大 | 中 | **仅适合作为可选扩展视图** |
| **C. 纯系统托盘 + 系统通知** | 强 | 中（通知闪过易漏，托盘藏在折叠区看不见全局进度） | 极小 | 极低 | **信息密度不足，难承载上下文** |
| **D. 终端 TUI / tmux 状态栏** | 弱（只适合纯 CLI 重度用户） | 中 | 小 | 极低 | **排除了大量 GUI/IDE 用户** |
| **E. 混合形态：轻量桌面悬浮胶囊（HUD）+ 系统托盘 + 极薄 Hook 插件（推荐）** | **极强（统一覆盖 CLI / IDE / 独立 App）** | **极强（边缘常驻小胶囊，不抢焦点，异常状态呼吸高亮）** | **弹性（收起 1 行状态点，展开为完整任务卡片抽屉）** | **极低（Tauri v2 约 25–45MB RAM）** | **最佳形态（推荐采用）** |

### 推荐形态的三层结构

1. **视觉与交互层（独立轻量桌面端）**：
   - **常态**：屏幕边缘/角落的极简**悬浮状态胶囊（Floating Pill）**，例如 `[ 🟢 2 运行 | 🟡 1 待审批 | 🔵 1 已完成 ]`，置顶但**不抢占键盘焦点**，支持一键收进系统托盘或贴边隐藏。
   - **按需展开**：悬停/点击胶囊，或按下全局快捷键（如 `Alt+Space` / `Ctrl+Shift+A`），弹出**会话上下文抽屉（Session Drawer）**，展示每个项目的进度清单、当前步骤、等待时长、改动文件与阻塞问题，点击直接跳回目标窗口。
   - **主动触达**：状态跃迁或任务搁置超时时，触发带上下文摘要的 OS 原生通知（支持前台焦点抑制，避免打扰）。
2. **核心引擎层（本地 Daemon）**：统一接收事件、维护有限状态机、监听本地日志做故障校准、管理 SQLite 状态库与 OS 窗口跳转。
3. **采集插件层（真正的“插件”角色）**：由桌面端**一键自动安装/检测**，向各 Agent 写入极轻量的 Hook 配置文件（如 `~/.claude/settings.json`、`~/.cursor/hooks.json`、`~/.gemini/config/hooks.json`），零侵入用户原有习惯。

---

## 3. 各主流 Agent 技术接入可行性矩阵

经过对各工具官方文档与本地运行机制的核实，主流 AI Coding Agent 的采集能力如下：

| Agent 工具 | 实时推送（Push / Hooks） | 校准与兜底（Pull / Watch） | 任务进度 & 上下文数据来源 | 窗口唤起 / 跳转机制 | 可行性评级 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Claude Code** | `~/.claude/settings.json` 支持 `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PostToolUseFailure`、`PermissionRequest`、`Notification`、`Stop`、`SubagentStop`、`SessionEnd`（`stdin` 传 JSON） | 监听 `~/.claude/projects/<proj>/*.jsonl` + 父进程 PID 存活探测 | `stdin` 含 `session_id`、`transcript_path`、`cwd`、`tool_name`；JSONL 解析 `TodoWrite` / `TaskCreate` / `TaskUpdate` / `AskUserQuestion` | 沿 Hook 进程树追踪宿主终端 HWND（Windows Terminal / PowerShell / VS Code / iTerm2）或 `tmux` pane | **S 级（原生完备）** |
| **Antigravity** | `~/.gemini/config/hooks.json` 支持 `SessionStart`、`PreInvocation`、`PreToolUse`、`PostToolUse`、`PostInvocation`、`Stop`（`stdin` 传 camelCase JSON，含 `conversationId`、`workspacePaths`、`transcriptPath`、`lastUserInput`、`terminationReason`、`fullyIdle`） | 监听 `transcript.jsonl`；可选对接本地 `ConversationService` HTTP+JSON（`ListConversations` / `GetConversation` 返回 `runState` 与 `summary`） | `PreToolUse` 直接捕获 `update_steps`（结构化任务清单）、`update_focus`（当前焦点短语）、`ask_question`（等待用户决策），信息结构化程度极高 | 进程/窗口标题匹配聚焦 + 项目路径关联 | **S 级（原生完备）** |
| **Cursor** | `~/.cursor/hooks.json`（version 1）支持 `sessionStart`、`beforeSubmitPrompt`、`preToolUse`、`postToolUse`、`postToolUseFailure`、`afterFileEdit`、`subagentStart`、`subagentStop`、`afterAgentResponse`、`stop`、`sessionEnd` | 只读方式参考本地 workspace 元数据与文件修改时间戳（避免锁冲突） | `beforeSubmitPrompt` 提取任务目标，`afterFileEdit` 追踪修改文件，`afterAgentResponse` 提取最新结论，`preToolUse` 计时器推断审批等待 | `cursor://file/<workspace_path>` URI 协议 + 窗口标题匹配聚焦 | **A 级（高度可行）** |
| **Codex CLI** | `hooks.json` / `config.toml` `notify` 支持 `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PermissionRequest`、`PostToolUse`、`Stop`、`SessionEnd` | 监听 `~/.codex/sessions/.../rollout-*.jsonl` + 进程检测 | Hook payload 含 `transcript_path` 与事件内容，解析 JSONL 补全上下文 | 终端进程树 HWND / AppleScript 聚焦 | **S 级（原生完备）** |
| **Gemini CLI** | `hooks.json` 支持 `SessionStart`、`BeforeAgent`、`BeforeTool`、`AfterTool`、`AfterAgent`、`Notification`、`SessionEnd` | 监听 `~/.gemini/tmp/<hash>/chats/*.jsonl` | `stdin` JSON 含 `transcript_path`，流式解析 JSONL | 终端进程树聚焦 | **A+ 级（原生完备）** |
| **Windsurf / OpenCode / 其他** | 开放标准 Local Webhook / 通用 Adapter SDK | 文件目录监听 + 进程启发式扫描 | 通用摘要解析 + 可选手动登记/快捷备注 | 通用窗口标题/路径匹配 | **B+ 级（可扩展）** |

---

## 4. 技术架构设计蓝图

### 4.1 总体架构（Push + Pull 双通道）

```mermaid
flowchart LR
    subgraph Agents["异构 Agent 工具层"]
        CC["Claude Code"]
        AG["Antigravity"]
        CU["Cursor"]
        CX["Codex / Gemini CLI"]
    end

    subgraph Adapters["极薄采集层 (Relay CLI <5ms)"]
        HK["agent-pulse-hook 原生二进制"]
        FS["本地 JSONL 文件监听与进程探活"]
    end

    subgraph Core["本地 Rust Daemon 核心引擎"]
        ING["事件归一化管道 (Event Normalizer)"]
        FSM["统一会话状态机 + Watchdog 计时器"]
        CTX["双层上下文提取引擎 (规则解析 + 可选轻量 LLM)"]
        DB["SQLite WAL 本地持久化"]
        NOT["焦点感知通知路由器 (Focus-Aware Notifier)"]
        WIN["OS 窗口聚焦桥 (Win32 HWND / macOS AppleScript)"]
    end

    subgraph UI["Tauri v2 桌面呈现层"]
        HUD["置顶悬浮胶囊 (Floating Pill)"]
        DRW["上下文抽屉面板 (Quick Drawer)"]
        TRY["系统托盘 (System Tray)"]
    end

    CC --> HK
    AG --> HK
    CU --> HK
    CX --> HK
    CC -.-> FS
    AG -.-> FS
    CX -.-> FS

    HK -->|"Named Pipe / UDS / localhost HTTP (超时30ms)"| ING
    FS --> ING
    ING --> FSM
    ING --> CTX
    FSM --> DB
    CTX --> DB
    FSM --> NOT
    DB --> HUD
    DB --> DRW
    DB --> TRY
    DRW -->|"一键跳转"| WIN
    NOT -->|"点击通知"| WIN
```

### 4.2 统一会话状态机（Unified Session FSM）

所有 Agent 的异构事件均映射为 **7 个标准状态**，解决不同工具语义不一致的问题：

```mermaid
stateDiagram-v2
    [*] --> RUNNING: SessionStart / UserPromptSubmit / PreInvocation
    RUNNING --> WAITING_APPROVAL: PermissionRequest 或 PreToolUse停滞超时
    RUNNING --> WAITING_INPUT: Notification / ask_question
    RUNNING --> COMPLETED: Stop(正常结束) / afterAgentResponse
    RUNNING --> ERROR: PostToolUseFailure(致命) / Stop(ERROR)
    RUNNING --> STALLED: Watchdog检测无心跳且进程仍存活

    WAITING_APPROVAL --> RUNNING: PostToolUse / 新工具开始
    WAITING_INPUT --> RUNNING: UserPromptSubmit / PreInvocation
    COMPLETED --> RUNNING: 用户追问新轮次
    ERROR --> RUNNING: 用户重试或修复
    STALLED --> RUNNING: 收到新事件或JSONL写入

    WAITING_APPROVAL --> ARCHIVED: 会话结束或手动归档
    WAITING_INPUT --> ARCHIVED: 会话结束或手动归档
    COMPLETED --> ARCHIVED: 超过自动归档时长或手动归档
    ERROR --> ARCHIVED: SessionEnd或进程退出
    STALLED --> ARCHIVED: 关联进程已退出(PID Gone)
    ARCHIVED --> [*]
```

### 4.3 五大核心技术难题与工程解法

1. **难题一：同步 Hook 绝不能拖慢或卡死 Agent**
   - **事实约束**：Antigravity 与 Claude Code 的命令型 Hook 均为同步执行，若脚本冷启动慢（如拉起 Python/Node 需要 150–400ms）或等待网络超时，会直接拖垮 Agent 响应速度。
   - **解法**：使用 Rust 编译一个无外部依赖的极速单文件 CLI（`pulse-hook.exe` / `pulse-hook`，冷启动 < 5ms）。读取 `stdin` 后通过 **Windows Named Pipe / Unix Domain Socket（或本地 UDP/HTTP 30ms 硬超时）** 发送即返回；若 Daemon 未运行，**严格静默 Fail-Open**（返回合法空 JSON `{}` 并 `exit 0`），确保对宿主 Agent 零副作用。

2. **难题二：并非所有 Agent 都有显式 `PermissionRequest` 事件**
   - **现实情况**：Claude Code / Codex 有 `PermissionRequest`，但 Antigravity 和 Cursor 在某些审批场景下只触发 `PreToolUse`，随后挂起等待用户点击“允许”。
   - **解法**：**Pre-to-Post 停滞启发式检测**。对高风险需审批工具（如 `run_command`、`Shell`、`Write`、`MCP`），当 `PreToolUse` 触发后超过可配置阈值（如 4 秒）仍未收到同 `toolCall.id` 的 `PostToolUse`（且非长耗时测试命令白名单），状态机自动将其从 `RUNNING` 提升为 `WAITING_APPROVAL`（带“可能等待确认”标签）；一旦 `PostToolUse` 到达立即切回 `RUNNING`。

3. **难题三：崩溃、强杀（`Ctrl+C`）导致的“僵尸运行态”**
   - **解法**：**Push + Pull Watchdog 校准**。Hook 上报时顺带采集父/祖父进程链 `PID` 与 `transcript_path`；Daemon 每 5 秒执行轻量探活：
     - 若宿主 CLI 进程已退出 -> 自动结束会话，标记为 `COMPLETED`（如果最后状态正常）或 `INTERRUPTED`；
     - 若 `transcript.jsonl` 长时间无字节增长且无 Hook 心跳 -> 标记 `STALLED` 提示用户排查是否网络卡死/限流。

4. **难题四：低成本、高隐私的“重要上下文与任务进度”提取**
   - **Layer 1（确定性本地解析，MVP 核心，零费用、零外传）**：
     - **任务清单**：直接解析 Antigravity `update_steps`、Claude Code `TodoWrite` / `TaskCreate` / `TaskUpdate`、以及 Markdown Checkbox（`- [x] / - [ ]`），得到精准进度条（如 `3/5 步骤完成`）。
     - **目标与焦点**：抽取首条 Prompt（任务总目标）+ 最近一条 User Prompt + `update_focus` / 最新工具调用描述。
     - **代码上下文**：读取工作区 `.git/HEAD` 获取分支名，通过 Hook `afterFileEdit` / `Edit` / `Write` 维护本会话改动文件清单。
     - **阻塞点原文**：截取 `ask_question` 问题文案、`PermissionRequest` 待执行命令或 `ERROR` 报错摘要。
   - **Layer 2（可选异步语义压缩，v1.1 增强）**：
     - 仅在用户主动开启并配置 **本地 Ollama** 或 **BYOK 廉价快模型** 时，在 `Stop` 事件后异步生成 1 句 30 字以内的“人话进展总结”和“下一步待办建议”。默认关闭，代码和提示词 100% 不出本机。

5. **难题五：Windows / macOS 精准一键跳回原窗口（Deep Link）**
   - **Windows 实现**：使用 Rust `windows` crate 调用 Win32 API（`EnumWindows`、`GetWindowThreadProcessId`、`GetWindowTextW`、`ShowWindow`、`SetForegroundWindow`）。
     - CLI 类 Agent：Hook 触发时向上回溯进程树（`CreateToolhelp32Snapshot`）找到宿主窗口进程（如 `WindowsTerminal.exe`、`Code.exe`、`Cursor.exe`、`WezTerm`），直接匹配其 `HWND` 置顶聚焦。
     - IDE 类 Agent：优先按 `HWND` + 窗口标题包含工作区目录名匹配聚焦；兜底使用 `cursor://file/<path>` 或 `vscode://file/<path>`。
   - **macOS 实现**：通过 `NSRunningApplication` / Accessibility API / AppleScript 激活对应 App 并按窗口标题匹配聚焦（支持 iTerm2、Warp、Terminal、Cursor、VS Code、Antigravity）。

---

## 5. 推荐技术栈与性能指标预期

| 模块 | 推荐选型 | 理由 |
| :--- | :--- | :--- |
| **桌面框架 + 后台引擎** | **Tauri v2 (Rust)** | 原生系统托盘、透明置顶无边框悬浮窗（`alwaysOnTop` + `skipTaskbar`）、内置 Rust 后端直接跑 Daemon 和 OS 原生 API，内存仅为 Electron 的 1/6。 |
| **前端 UI** | **React 19 + TypeScript + Tailwind CSS** | 开发效率高，生态成熟，轻松实现流畅的胶囊展开动画与快捷键交互。 |
| **Hook 上报器** | **Rust 独立子命令 / 单二进制** | 与 Daemon 共享协议类型定义，冷启动 < 5ms，跨平台无 Runtime 依赖（不依赖用户装 Node/Python）。 |
| **本地存储** | **SQLite (WAL 模式, `rusqlite`)** | 零配置单文件，支持会话历史检索、统计分析、断电/重启秒级恢复状态。 |
| **文件监听** | **Rust `notify` crate** | 基于操作系统原生事件（Windows `ReadDirectoryChangesW` / macOS `FSEvents`），空闲 CPU 占用 < 0.5%。 |

### 预期资源与体验红线
- **常驻内存**：< 50 MB（胶囊收起态目标 25–40 MB）
- **空闲 CPU**：< 1%
- **Hook 执行延迟**：P99 < 20 ms（绝不感知卡顿）
- **状态同步延迟**：Hook 通道 < 150 ms；兜底轮询通道 < 5 s

---

## 6. 风险评估与缓解策略

| 风险项 | 风险等级 | 缓解策略 |
| :--- | :--- | :--- |
| **上游 Agent 更新导致 Hook Schema 或 JSONL 格式变更** | 高 | 采用 **Adapter 插件隔离层** + 宽松反序列化（只强依赖极少数核心字段，其余降级）；提供社区可热更的 Schema 映射规则。 |
| **Windows Terminal 多标签页内部切 Tab 困难** | 中 | Windows Terminal 暂未开放外部精确切 Tab API；一期做到**精准聚焦到对应的终端窗口**并在卡片上标注窗口/目录信息，对 `tmux`/VS Code 集成终端支持更细粒度切换，同时探索 OSC 窗口标题注入（自动将当前目录/任务摘要写入终端标题方便肉眼识别）。 |
| **频繁弹窗引起开发者反感（通知疲劳）** | 高 | 默认开启**前景焦点抑制**（正在看该窗口时不提醒）+ **分级提醒策略**（审批/阻塞 > 错误 > 完成）+ 一键勿扰模式（DND）。 |
| **修改用户全局 Agent 配置文件引发冲突** | 中 | 一键接入器必须采用 **AST/JSON 无损合并写入**（仅追加命名 Hook，绝不覆盖用户已有 Hook），写入前自动备份，并支持一键无痕卸载还原。 |
