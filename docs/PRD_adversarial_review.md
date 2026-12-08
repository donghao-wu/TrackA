# TrackA PRD v1.0 对抗性审核报告（Red-Team Audit）

> [!CAUTION]
> **审核结论：当前 PRD v1.0 若直接按原方案编码，存在 4 个会导致“安全越权”、“高频误报被秒卸载”或“核心功能在 Windows 真实环境下失效”的 P0 级致命缺陷。**  
> 本报告从**挑刺者 / 破坏者视角**结合你本机真实环境（已探明存在 **WSL2 Ubuntu**、**`.codex/config.toml`**、**`.claude/settings.json`**、共享 **`.gemini/`** 目录）逐条拆解漏洞，并给出可直接合入 **PRD v1.1** 的工程修正方案。

---

## 一、 🔴 P0 级致命缺陷（不改必翻车，编码前必须修正）

### P0-1：【安全与副作用灾难】`PreToolUse` 的“零副作用只读假设”不成立，甚至可能替用户自动放行高危命令！
- **PRD 原文假设**：第 7.2 节宣称“Hook 仅做只读观测，绝不修改或影响 Agent 行为”；架构方案假设所有 Hook 统一返回空 JSON `{}` + `exit 0` 即可安全放行。
- **残酷事实（已核对官方契约）**：
  1. **Antigravity 的 `PreToolUse` 契约没有“透传（Passthrough）”语义**：其官方规范要求 `stdout` JSON **必须包含必填字段 `"decision"`**，且枚举值仅有 `"allow" | "deny" | "ask" | "force_ask"`。
     - 若返回 `{"decision": "allow"}` 👉 **直接绕过用户原有的审批防线，自动批准所有危险命令（重大安全事故）**！
     - 若返回 `{"decision": "ask"}` 👉 把用户原本免批的读文件等常规操作全部弹窗卡死！
     - 若返回 `{}` 👉 违反必填字段契约！
  2. **Prompt 污染风险**：在 Claude Code 的 `UserPromptSubmit` / `SessionStart` 等事件中，若 `stdout` 意外打印了任何空白文本或警告日志，会被直接当作**注入上下文塞进 LLM Prompt**，消耗 Token 并干扰推理。
- **PRD v1.1 修正方案**：
  - **制定《分 Agent 严格无副作用挂载矩阵》**：
    - 对 **Antigravity**：**禁止挂载 `PreToolUse`**！仅挂载纯观测安全的 `SessionStart`、`PreInvocation`、`PostToolUse`、`PostInvocation`、`Stop`（`Stop` 返回非 `"continue"` 值即可正常放行停止），并结合 `transcript.jsonl` 与本地 `ConversationService` 补齐状态。
    - 对其他 Agent：每个事件单独定义严格 `stdout` 字节契约（绝不通用返回 `{}`），且 `tracka-hook` 内部强制劫持屏蔽一切非契约标准输出。

---

### P0-2：【误报轰炸灾难】“`PreToolUse` 停滞 5 秒 = 🟠 待审批强提醒”会把所有正常编译/测试命令误报成卡审批！
- **PRD 原文假设**：第 4.1 节 F2 与第 5 节规定“`PreToolUse` 触发后 5 秒未收到 `PostToolUse`，即切为 `WAITING_APPROVAL`，触发橙色闪烁 + 强弹窗 + 提示音”。
- **残酷事实**：
  - `PreToolUse` 在工具执行**前**触发，`PostToolUse` 在工具**跑完后**才触发。
  - 只要用户已经批准（或开启了自动执行），Agent 跑一次 `npm test`、`cargo build`、`pytest`、`git clone` 或长耗时联网搜索（耗时 10–120 秒），**超过 5 秒的那一刻都会被误判为“待审批”并疯狂弹窗响铃**！
  - 用户跑一轮正常任务被假警报轰炸 6 次，**30 分钟内必关软件或卸载**。
- **PRD v1.1 修正方案**：
  - **拆分置信度，严禁靠简单超时触发强提醒**：
    1. **有显式事件的 Agent（Claude Code / Codex CLI / Gemini CLI）**：**废除 `PreToolUse` 超时猜审批逻辑**，100% 仅依据显式的 `PermissionRequest` / `Notification` 事件触发 `WAITING_APPROVAL` 强提醒。
    2. **无显式审批事件的 Agent（如 Cursor）**：引入**子进程存活交叉校验**——若 Shell 工具已实际派生出活跃子进程（`powershell`/`cmd`/`bash`/`node`/`cargo`），说明命令**已在运行中**，保持 `RUNNING`；即便疑似停滞，也仅在胶囊上显示温和的“疑似等待确认”浅色标记，**禁止触发强弹窗与提示音**。

---

### P0-3：【核心功能失效】“靠父进程 PID 找 `HWND` 一键跳回窗口”在 Windows 11 真实进程模型下大面积失灵！
- **PRD 原文假设**：Hook 上报父进程 `PID`，回溯进程树拿到 `HWND`，调 `SetForegroundWindow` 即可精准跳回原窗口。
- **残酷事实**：
  1. **Windows Terminal 单实例陷阱**：`WindowsTerminal.exe` 是多窗口、多标签共用的单例服务进程，且 ConPTY / `OpenConsole.exe` 常常与父进程树脱钩。仅靠 PID 回溯，在开了 2–3 个终端窗口时要么找不到顶层窗口，要么**跳错窗口**。
  2. **Cursor / VS Code / Antigravity 多窗口共享根进程**：同时开 3 个不同项目的 Cursor 窗口，Hook 子进程挂在共享进程组下，靠 PID 根本分不清哪个 `HWND` 对应项目 A、哪个对应项目 B。
  3. **Win32 前台抢焦点限制**：Windows 内核禁止普通后台线程直接 `SetForegroundWindow` 抢焦点（会静默失败变成任务栏闪黄灯），必须在用户点击 TrackA UI/通知的输入上下文内完成焦点移交。
- **PRD v1.1 修正方案**：
  - 升级为 **「三级复合窗口定位器（Composite Window Locator）」**：
    1. **IDE / GUI Agent（Cursor / Antigravity）**：优先按 **`应用进程名 + 顶层窗口标题包含工作区目录名（Workspace Folder Name）`** 精确匹配 `HWND`；Cursor 额外配备 `cursor://file/<workspace_path>` URI 协议兜底（天然激活对应项目的窗口）。
    2. **终端 Agent（Windows Terminal / PowerShell / iTerm2）**：结合进程树 + 窗口当前活动标题匹配；对外部无法切内部隐藏 Tab 的终端，卡片上显式标注 **`[Windows Terminal · 目录: my-api]`**，跳到终端窗口后肉眼 1 秒对号入座（可选提供终端 OSC Title 自动注入开关）。
    3. **合规绕过 Win32 焦点锁**：确保跳转调用严格发生在用户点击悬浮胶囊/抽屉/通知的 UI 主线程事件链内，并对最小化窗口先执行 `ShowWindow(hwnd, SW_RESTORE)` 再 `SetForegroundWindow(hwnd)`。

---

### P0-4：【本机真实盲区】完全漏掉了 WSL2 跨子系统场景与 TOML 配置格式！
- **你本机的实测证据**：你机器上同时存在 **WSL2 (`Ubuntu`)** 和 **`.codex/config.toml`**！
- **残酷事实**：
  1. Windows 开发者极常在 **WSL2 Ubuntu** 里跑 Claude Code / Codex CLI。此时配置在 `\\wsl.localhost\Ubuntu\home\<user>\.claude\settings.json`，路径也是 `/home/...`。如果只管 Windows 宿主目录和 Windows Named Pipe，**WSL2 里的所有 Agent 会话将 100% 失明**。
  2. Codex CLI 的核心配置是 **TOML (`config.toml`)**，而 PRD F1 只写了“JSON 无损合并写入”——用普通序列化器改 TOML 会把用户手写的注释全删光。
  3. Antigravity 与 Gemini CLI **共用 `~/.gemini/` 根目录**，一键扫描器若只看目录存在会误判安装状态。
- **PRD v1.1 修正方案**：
  - **IPC 通信统一改用 `127.0.0.1:<本地端口>` 极简 HTTP + 本地 Token 鉴权**（替代纯 Windows Named Pipe）：在本机回环网卡上延迟同样 `< 2ms`，却能天然打通 **Windows 原生进程 + WSL2 Ubuntu 进程 + DevContainer**！
  - **配置注入器支持 JSON + `toml_edit`（保留注释的无损 TOML AST 编辑）**，并支持扫描和一键接入已启动的 WSL2 发行版环境。

---

## 二、 🟠 P1 级高危体验与架构陷阱（决定产品“好不好用、留不留得住”）

### P1-1：同窗口多 Tab 下的“焦点抑制漏报”
- **问题**：你在同一个 Windows Terminal 里开了 Tab 1（项目 A）和 Tab 2（项目 B），或者同一个 IDE 里开了后台 Agent。你正看着 Tab 1，前台窗口确实是 Windows Terminal —— 按原 PRD“前台窗口匹配就不弹窗”的规则，**Tab 2 卡住或跑完的通知会被直接吞掉**，导致 Tab 2 继续被遗忘！
- **修正**：焦点抑制必须满足 **`前台 HWND 匹配` 且 `窗口当前标题包含该会话项目名`** 才完全静默；若只是同一终端软件但处于后台 Tab，仍触发胶囊变色呼吸与轻量无声提醒。

### P1-2：“3 秒上下文恢复”在真实脏输入下的坍塌（Garbage-In 陷阱）
- **问题**：PRD 里的卡片示例太理想化。真实开发中：
  - 首条 Prompt 经常是直接粘贴 **200 行报错堆栈**或 `<USER_REQUEST>` 标签；
  - 最新 Prompt 经常是 **`"继续"`、`"不对"`、`"1"`、`"再试下"`**；
  - Cursor 和中短对话经常**根本不调用** `TodoWrite` / `update_steps`（步骤列表为空）。
  - 结果整张卡片只剩一堆乱码堆栈和 `0/0` 空进度条，完全丧失上下文恢复能力！
- **修正**：增加 **「确定性上下文清洗与多级回退链」**：
  1. **目标提取回退链**：`用户自定义备注/标题` > `Agent 原生摘要字段`（如 Antigravity `state.summary`、Claude JSONL `summary`）> `剥离代码块/路径/堆栈后的首条有效自然语言句`。
  2. **无步骤时的进度回退**：无结构化 Steps 时隐藏 `0/0` 进度条，自动退化显示 **动作统计摘要**（如 `已执行 12 次工具 · 修改 4 个文件`）。
  3. **抓取 Agent 侧结论而非只看用户输入**：在 `Stop` / 轮次结束时，从 JSONL / Hook 提取 **Agent 最后一条回复的首段摘要（前 80–100 字，去 Markdown 符号）**——“Agent 最后汇报了什么/问了什么”远比用户的“继续”有价值。

### P1-3：子代理风暴（Subagent Flood）与一次性脚本噪音
- **问题**：Claude Code 的 `Task`、Antigravity 的 `invoke_subagent`、Cursor 的 `subagentStart` 在一次任务里可能拉起 5–10 个子会话；外加 `claude -p` 等单次自动化脚本调用。如果全部作为独立会话上屏，胶囊计数和完成弹窗会瞬间爆炸。
- **修正**：
  - 识别 `parentConversationId` 与 `Subagent*` 事件，**子代理默认折叠进父会话卡片内**（显示 `2 个子代理运行中`），绝不单独弹完成通知；
  - 自动过滤非交互式（headless / `-p`）或生命周期 `< 5 秒` 且无阻塞的瞬时调用。

### P1-4：“未读/搁置”没有自动消警闭环，反而给用户制造“消红点”负担
- **问题**：用户平时习惯直接 `Alt+Tab` 切回终端或 IDE 看结果，不会每次都点 TrackA 卡片。如果 TrackA 不知道用户已经看过了，15 分钟后还会弹“你搁置了该任务”的假提醒，逼着用户每天手动去抽屉里点“已读”，本末倒置。
- **修正**：引入 **「焦点驻留自动消警（Auto-Acknowledge on Focus）」** —— 利用系统级前台切换事件钩子（Win32 `EVENT_SYSTEM_FOREGROUND`，零轮询开销），一旦检测到用户切到目标会话窗口并停留 `> 3 秒`（或发起了新对话），自动清除 `未读` 蓝点并取消搁置倒计时。

---

## 三、 🟡 P2 级排期失真与桌面边界坑

| 编号 | 隐患点 | 对抗性质疑 | 建议修正 |
| :--- | :--- | :--- | :--- |
| **P2-1** | **5 大 Agent 同时并行开发导致联调爆炸** | 5 个工具配置格式、大小写、状态细节全不同，第 1 周同时铺开 5 个极易卡在琐碎兼容上，迟迟看不到完整 UI 闭环。 | **架构一次兼容 5 家，交付拆为两小步**：Phase 1 先打穿最具代表性的 3 种形态（**Claude Code + Antigravity + Cursor**）跑通端到端；紧接着用 2–3 天按成熟模板接入 **Codex CLI + Gemini CLI**。对外依然是 MVP 完整支持 5 家，但工程风险减半。 |
| **P2-2** | **同一项目目录开多个并发会话撞名** | 同一仓库同时开 2 个终端跑 Agent 时，抽屉里出现两张同名 `TrackA` 卡片，分不清谁在干嘛。 | 同目录存在多活跃会话时，自动启用 **`项目名 #序号 · Agent名`** 消歧，并将各自任务目标置顶放大。 |
| **P2-3** | **置顶胶囊挡按钮 / 拔外接屏“消失” / 投屏尴尬** | 笔记本拔掉副屏后胶囊坐标越界看不见；或者胶囊刚好挡住 IDE 右上角按钮；开会投屏时一直挂着。 | ① 显示器变动自动校准越界坐标回主屏；② 支持贴边半隐藏或快捷键一键隐身；③ 检测全屏应用自动临时隐藏。 |

---

## 四、 汇总：建议合入 PRD v1.1 的改动确认单

如果以上对抗性审查结论你认可，我将把以下 **8 项核心修正** 合入仓库中的 `docs/PRD.md`（升级为 **v1.1 强化版**）并提交：

1. **安全红线加固**：废弃通用 `{}` 返回假设，建立分 Agent 无副作用 Hook 契约表（Antigravity 禁用有越权风险的 `PreToolUse`）。
2. **防误报重构**：砍掉粗糙的“`PreToolUse` 5 秒超时弹强提醒”，仅对显式审批事件弹强提醒，其余改用子进程存活交叉校验 + 温和视觉提示。
3. **三级复合窗口定位**：改单一 PID 为 `窗口标题工作区匹配 + URI Scheme + 进程树` 复合定位，并在 UI 点击事件链内合规调用 Win32 前台激活。
4. **原生打通 WSL2 与 TOML**：本地通信改用 `127.0.0.1` HTTP + 本地随机 Token；配置器支持 JSON + `toml_edit` 无损修改与 WSL2 扫描。
5. **细粒度焦点抑制 + 焦点驻留自动已读**：防同终端多 Tab 漏报，且 `Alt+Tab` 切回目标窗口满 3 秒自动消掉未读/搁置提醒。
6. **脏输入上下文多级回退链**：剥离堆栈代码噪音，无 Steps 时回退展示工具/文件统计，并提取 Agent 最后回复首段结论。
7. **子代理折叠与瞬时脚本过滤**：防止 Subagent 风暴淹没主会话胶囊。
8. **物理桌面防坑与 MVP 两步交付节奏**：同项目多会话消歧、多屏越界自愈、M1(3家底座)+M2(补齐5家) 稳健推进。
