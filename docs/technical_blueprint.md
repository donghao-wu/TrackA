# TrackA 详细技术施工方案：功能模块拆分与分阶段设计

**对应需求基线**：[PRD.md (v1.1)](file:///d:/Coding/my_project/TrackA/docs/PRD.md)  
**工程目标**：以“高内聚、低耦合、核心逻辑可脱离 GUI 独立测试、每阶段都有可量化验收门禁（Gate）”为原则，将 TrackA 拆解为 **7 大功能模块** 与 **5 个递进施工阶段（Phase 0 – Phase 4）**。

---

## 第一部分：工程目录结构与 7 大功能模块拆分

### 1.1 仓库工程拓扑（Cargo Workspace + Dual-Window Frontend）

```text
TrackA/
├── Cargo.toml                      # Rust Workspace 根配置
├── crates/
│   ├── tracka-protocol/            # [M1] 协议与领域模型层（纯数据结构，零重型依赖）
│   ├── tracka-hook/                # [M2] 极速零副作用 Hook 上报 CLI（零 tokio，单二进制 <1.5MB）
│   ├── tracka-adapters/            # [M3] 多 Agent 适配器、无损配置注入器（JSON/TOML/WSL2）与上下文清洗器
│   ├── tracka-engine/              # [M4] 核心状态机、Ingest 服务、Watchdog 校准器与 SQLite WAL 存储
│   └── tracka-platform/            # [M5] OS 原生桥接层（Win32 窗口定位/焦点钩子/多屏防越界 + macOS 预留）
├── src-tauri/                      # [M6] Tauri v2 桌面宿主层（双窗口编排、托盘、热键、原生通知路由）
└── ui/                             # [M7] React 19 + TS + Tailwind 前端层（Pill 胶囊视图 + Drawer 抽屉视图）
```

### 1.2 模块依赖关系图

```mermaid
flowchart TD
    M1["M1: tracka-protocol (共享协议与领域类型)"]
    M2["M2: tracka-hook (独立极速 CLI 二进制)"]
    M3["M3: tracka-adapters (5大Agent解析/清洗/注入/WSL2)"]
    M4["M4: tracka-engine (Ingest HTTP/FSM/Watchdog/SQLite)"]
    M5["M5: tracka-platform (Win32/macOS 窗口与焦点桥)"]
    M6["M6: src-tauri (双窗宿主/托盘/热键/通知)"]
    M7["M7: ui (React Pill 胶囊窗 + Drawer 抽屉窗)"]

    M2 --> M1
    M3 --> M1
    M4 --> M1
    M4 --> M3
    M4 --> M5
    M5 --> M1
    M6 --> M4
    M6 --> M5
    M7 <-->|"Tauri Events & Commands"| M6
    M2 -.->|"127.0.0.1 HTTP POST (<25ms)"| M4
```

### 1.3 为什么要这样拆？（三大关键架构决策）

1. **`M2 (tracka-hook)` 与 `tokio` 彻底物理隔离**：
   - `tracka-hook` 每次被 Agent 同步调用时都会经历操作系统进程冷启动。将其独立为仅依赖 `tracka-protocol` + `serde_json` + 标准库 `std::net::TcpStream` 的极简二进制，体积控制在 ~1MB 内，冷启动 **< 3ms**。
2. **`M4 (tracka-engine)` 与 `M6 (Tauri GUI)` 解耦**：
   - 状态机、5 大 Agent 的 JSONL/Hook 解析、防误报逻辑、SQLite 读写全部封装在纯 Rust 库 `tracka-engine` + `tracka-adapters` 中。无需启动桌面窗口即可通过 `cargo test` 回放录制的真实 Agent 事件流做 100% 确定性回归测试。
3. **`M6/M7` 采用“双预热独立窗口”而非“单窗口动态缩放”**：
   - 单透明窗口在 Windows 下频繁从 `160x36` 动态 resize 到 `420x580` 会出现边缘闪烁和鼠标穿透死区。拆分为常驻无焦点 **`pill` 窗** 与预热隐藏的 **`drawer` 窗**，点击展开耗时 `< 10ms` 且完全消除闪烁。

---

## 第二部分：各功能模块详细设计规格

### 2.1 M1：`tracka-protocol`（协议与领域模型层）

#### 本地服务发现与鉴权文件（`~/.tracka/runtime.json`）
Daemon 启动时绑定 `127.0.0.1:43115`（若端口占用则递增尝试 `43115..43125`），生成随机 128-bit Token，原子写入 `~/.tracka/runtime.json`：
```json
{
  "port": 43115,
  "token": "9f8e7d6c5b4a3210...",
  "daemon_pid": 18420,
  "started_at": "2026-12-08T21:00:00+08:00"
}
```

#### 核心传输信封（`RawHookEnvelope`）
`tracka-hook` 不做重型业务解析（保证毫秒级退出），仅收集轻量宿主环境元数据并将原始 `stdin` 打包发给 `tracka-engine`：
```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawHookEnvelope {
    pub agent: AgentKind,           // ClaudeCode | Antigravity | Cursor | CodexCli | GeminiCli | Custom(String)
    pub raw_event_name: String,     // 如 "PermissionRequest", "Stop", "postToolUse"
    pub environment: EnvContext,    // WindowsNative | Wsl { distro: String }
    pub cwd: Option<String>,
    pub client_pid: u32,
    pub parent_pid: Option<u32>,
    pub captured_at_ms: i64,
    pub stdin_json: serde_json::Value,
}
```

---

### 2.2 M2：`tracka-hook`（极速零副作用采集器）

#### 调用签名
```bash
tracka-hook emit --agent claude_code --event PermissionRequest
```

#### 零副作用与极速执行流水线（总预算 < 20ms）
1. **读取 `stdin`**（设非阻塞/短读保护，最大截断阈值 256KB 防止超大文件 diff 撑爆内存）。
2. **立即根据 `--agent` 与 `--event` 准备标准返回字节流**（无论后续上报成功与否，退出前**只允许输出该契约字节**，彻底杜绝意外 `println!` 污染 LLM Prompt）。
3. **读取 `~/.tracka/runtime.json`** -> `TcpStream::connect_timeout(127.0.0.1:port, 15ms)` -> `set_write_timeout(10ms)` -> 发送极简 HTTP/1.1 `POST /v1/events`（带 `Authorization: Bearer <token>`）-> **无需苦等复杂响应体，写完刷出即断开**。
4. **任何环节报错/超时**：静默吞掉错误（仅在显式开启 `TRACKA_HOOK_DEBUG=1` 时写本地临时日志文件，绝不写 `stdout`/`stderr`），输出安全契约并 `exit(0)`。

#### 《5 大 Agent 严格无副作用 Hook 挂载与 Stdout 契约矩阵》

| Agent | 允许挂载的事件白名单 | 明确禁挂事件（原因） | `tracka-hook` 精确 `stdout` 输出 | 退出码 |
| :--- | :--- | :--- | :--- | :---: |
| **Claude Code** | `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `Notification`, `SubagentStart`, `SubagentStop`, `Stop`, `SessionEnd` | 无（空输出 `exit 0` 在 Claude Code 中为严格纯透传，不改审批结果，也不注入 Prompt） | **0 字节（完全空输出）** | `0` |
| **Antigravity** | `SessionStart`, `PreInvocation`, `PostToolUse`, `PostInvocation`, `Stop` | **禁挂 `PreToolUse`**（因其必填 `decision: allow/ask/deny`，无透传选项，挂载会篡改用户安全审批策略！） | `Stop` 输出 `{"decision":"stop"}`；其余事件输出 `{}` | `0` |
| **Cursor** | `sessionStart`, `beforeSubmitPrompt`, `postToolUse`, `postToolUseFailure`, `afterFileEdit`, `subagentStart`, `subagentStop`, `afterAgentResponse`, `stop`, `sessionEnd` | 默认**不挂 `preToolUse` / `beforeShellExecution`**（避免介入 `permission` 审批链；靠 `afterFileEdit` + `postToolUse` + 子进程探针即可追踪活跃度） | `{}` | `0` |
| **Codex CLI** | `SessionStart`, `UserPromptSubmit`, `PermissionRequest`, `PostToolUse`, `SubagentStart`, `SubagentStop`, `Stop`, `SessionEnd`（或 `config.toml` `notify`） | 避开返回阻塞指令字段 | **0 字节（或 `{}` 视子版本契约自适应）** | `0` |
| **Gemini CLI** | `SessionStart`, `BeforeAgent`, `AfterTool`, `AfterAgent`, `Notification`, `SessionEnd` | 默认不挂 `BeforeTool`（避免干预工具审批） | `{}` | `0` |

---

### 2.3 M3：`tracka-adapters`（多 Agent 适配、无损注入、WSL2 与清洗器）

#### 统一适配器接口（`AgentAdapter` Trait）
```rust
pub trait AgentAdapter: Send + Sync {
    fn kind(&self) -> AgentKind;
    /// 探测指定环境（Windows 原生或特定 WSL 发行版）中的安装与已接入状态
    fn detect(&self, env: &EnvTarget) -> Result<DetectReport>;
    /// 无损合并注入 Hook 配置（自动快照备份原文件到 ~/.tracka/backups/）
    fn install_hooks(&self, env: &EnvTarget, hook_bin_path: &Path) -> Result<BackupId>;
    /// 精确移除 TrackA 命名/标记的 Hook 条目（保留用户其他 Hook；若为空则还原结构）
    fn uninstall_hooks(&self, env: &EnvTarget) -> Result<()>;
    /// 将原始 Hook 信封归一化为内部标准事件列表
    fn normalize_hook(&self, env: &RawHookEnvelope) -> Result<Vec<NormalizedEvent>>;
    /// 从本地 Transcript JSONL 新增字节偏移处增量提取摘要、Checklist、最新回复首段
    fn parse_transcript_delta(&self, path: &Path, from_offset: u64) -> Result<TranscriptDelta>;
}
```

#### 5 大 Agent 配置注入与同目录消歧细则
1. **Claude Code**：`~/.claude/settings.json` -> JSON AST 合并，在 `hooks.<Event>` 数组中追加带有 `"_tracka_managed": true`（或命令特征串 `tracka-hook emit --agent claude_code`）的 Handler。
2. **Antigravity vs Gemini CLI（`~/.gemini/` 同目录消歧）**：
   - **Antigravity**：配置位于 `~/.gemini/config/hooks.json`（顶层键为命名 Hook，写入 `"tracka-observer": { ... }`，卸载时直接删该顶层键即可，最干净！），探测标志为存在 `~/.gemini/antigravity`。
   - **Gemini CLI**：配置位于 `~/.gemini/settings.json`，日志位于 `~/.gemini/tmp/<hash>/chats/*.jsonl`。两者互不干扰。
3. **Cursor**：`~/.cursor/hooks.json`（`"version": 1`）-> JSON AST 合并，按命令特征串幂等更新/卸载。
4. **Codex CLI**：`~/.codex/config.toml`（及新版 `~/.codex/hooks.json`）-> 使用 Rust **`toml_edit::DocumentMut`** 解析修改，**100% 保留用户原有注释、空行与键顺序**。

#### WSL2 跨子系统完整打通方案（避开 Windows `wsl.exe` 编码坑）
- **编码坑防御**：Windows 下 `wsl.exe -l -q` 默认输出 **UTF-16LE（带 NUL 字节）**！探测模块必须按 UTF-16LE 解码（或设置 `WSL_UTF8=1` 环境变量），提取诸如 `Ubuntu` 的真实发行版列表，并排除 `docker-desktop` / `docker-desktop-data` 系统容器发行版。
- **跨边界配置路径**：通过 UNC 路径 `\\wsl.localhost\<Distro>\home\<linux_user>\` 直接无损读写 WSL 内的 `.claude/settings.json` 与 `.codex/config.toml`。
- **跨边界通信与二进制调用**：
  - 首选：WSL2 默认开启 Windows Interop，WSL 内 Hook 直接调用挂载路径 `/mnt/c/Users/<user>/.tracka/bin/tracka-hook.exe emit --env wsl:Ubuntu ...`（实测耗时 ~12–18ms，直接连宿主 `127.0.0.1:port`）。
  - 兜底（若用户关闭了 Interop）：自动降级注入一行极简 `curl -sS --max-time 0.03 -X POST http://127.0.0.1:<port>/v1/events` 脚本。
- **路径双向归一化**：将 WSL 上报的 `/mnt/d/Coding/proj` 自动映射为 `D:/Coding/proj`（用于匹配 IDE 窗口和 Git 分支），原生 Linux 路径 `/home/user/proj` 映射为 `\\wsl.localhost\Ubuntu\home\user\proj`（用于 Windows 侧 `notify` 增量读取 JSONL）。

#### 确定性上下文清洗与三级回退流水线（`context_cleaner`）
1. **脏输入剥离器（Prompt Sanitizer）**：
   - 自动剥离 `<USER_REQUEST>...</USER_REQUEST>` 等包装标签、三反引号代码块 ` ```...``` `、连续超过 2 行的堆栈报错行（匹配 `at Object.`、`Traceback`、`File "..."`、`error[E0...]`）以及纯路径串。
   - 忽略无意义短促追问（如 `"继续"`, `"1"`, `"ok"`, `"再试一次"`, `"y"`, 长度 `< 4` 的口令），不让它们覆盖会话原有的核心 `goal`。
2. **三级目标标题回退**：`user_note_title` > `Agent 原生 summary/title`（Antigravity `state.summary` / Claude JSONL `summary`）> `首条清洗后有效句（截断至 60 字）`。
3. **Agent 最新结论提取**：每当收到 `Stop` / `afterAgentResponse` / `AfterAgent`，从 payload 或 `transcript_path` 尾部最后一条 Assistant 文本消息提取**第一段非代码自然语言文本（80–100 字）**存入 `last_agent_conclusion`。
4. **敏感凭据脱敏器（Secret Scrubber）**：落库前正则掩码 `sk-[A-Za-z0-9_-]{16,}`、`gh[pousr]_[A-Za-z0-9]{20,}`、`AIza[0-9A-Za-z_-]{35}`、`AKIA[0-9A-Z]{16}`、`Bearer [A-Za-z0-9._-]+` 及 URL 密码段。

---

### 2.4 M4：`tracka-engine`（状态机、Watchdog 与 SQLite 存储）

#### 核心有限状态机（FSM）防噪与防误报规则
1. **子代理自动折叠**：若事件携带 `parent_conversation_id`（Antigravity）或为 `SubagentStart/Stop`：
   - 不创建顶层独立卡片，仅维护父会话的 `active_subagent_count`（`+1` / `-1`），且子代理结束**绝不触发**桌面通知。
2. **瞬时与非交互会话过滤**：
   - 会话从 `SessionStart` 到 `SessionEnd/Stop` 总时长 `< 5s` 且无阻塞事件、无用户二次交互（典型如 `claude -p` 生成 commit message），自动静默归档，不进未读提醒队列。
3. **待审批双级置信度**：
   - **`Confirmed`（强提醒）**：仅由显式 `PermissionRequest`、`ask_question` 或明确要求输入的 `Notification` 触发。
   - **`Suspected`（仅胶囊温和视觉提示，禁弹窗/禁音效）**：针对无显式权限 Hook 的 Agent，当检测到会话处于工具阶段超过 8 秒，**且 Watchdog 扫描其宿主进程下无任何活跃子工作进程（如 `cargo`/`node`/`pytest`/`powershell`）且 JSONL 无新写入**时标记。

#### Watchdog 5 秒周期协程（Pull 通道校准）
每 5 秒对所有非归档活跃会话执行一次轻量巡检：
1. **进程存活校准**：检查 `client_pid` 是否存活；若已消亡且状态仍为 `RUNNING`，读取一次 `transcript_path` 尾部判断是正常结束还是中断，自动收敛状态，彻底消灭“僵尸运行态”。
2. **JSONL 增量补偿**：若文件 `len > last_read_offset`，调用对应 Adapter 的 `parse_transcript_delta` 补全最新的 `steps`（如 `TodoWrite` / `update_steps`）和 `last_agent_conclusion`。
3. **搁置超时调度器（Stale Nag Scheduler）**：检查 `WAITING_APPROVAL(Confirmed)`（默认 10m）、`WAITING_INPUT`（15m）、`ERROR`（15m）、`COMPLETED && unread`（20m）是否超时且尚未发送二次温和提醒。

#### SQLite (WAL) 核心表结构 DDL
```sql
CREATE TABLE IF NOT EXISTS sessions (
    session_id              TEXT PRIMARY KEY,
    parent_session_id       TEXT,
    agent_kind              TEXT NOT NULL,
    environment             TEXT NOT NULL,
    project_name            TEXT NOT NULL,
    disambiguation_idx      INTEGER NOT NULL DEFAULT 1,
    workspace_path          TEXT,
    git_branch              TEXT,
    model_name              TEXT,
    status                  TEXT NOT NULL,
    approval_confidence     TEXT,
    status_reason           TEXT,
    goal                    TEXT,
    goal_source             TEXT,
    current_focus           TEXT,
    steps_json              TEXT NOT NULL DEFAULT '[]',
    modified_files_json     TEXT NOT NULL DEFAULT '[]',
    tool_call_count         INTEGER NOT NULL DEFAULT 0,
    last_tool_call          TEXT,
    last_agent_conclusion   TEXT,
    user_note               TEXT,
    host_window_json        TEXT NOT NULL DEFAULT '{}',
    transcript_path         TEXT,
    transcript_offset       INTEGER NOT NULL DEFAULT 0,
    active_subagent_count   INTEGER NOT NULL DEFAULT 0,
    pinned                  INTEGER NOT NULL DEFAULT 0,
    unread                  INTEGER NOT NULL DEFAULT 0,
    muted                   INTEGER NOT NULL DEFAULT 0,
    archived                INTEGER NOT NULL DEFAULT 0,
    nag_sent                INTEGER NOT NULL DEFAULT 0,
    created_at_ms           INTEGER NOT NULL,
    turn_started_at_ms      INTEGER,
    status_changed_at_ms    INTEGER NOT NULL,
    last_heartbeat_at_ms    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_active ON sessions(archived, status, status_changed_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_workspace ON sessions(workspace_path, archived);

CREATE TABLE IF NOT EXISTS hook_backups (
    backup_id       TEXT PRIMARY KEY,
    agent_kind      TEXT NOT NULL,
    environment     TEXT NOT NULL,
    target_path     TEXT NOT NULL,
    backup_path     TEXT NOT NULL,
    installed_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
```

---

### 2.5 M5：`tracka-platform`（OS 原生窗口、焦点与屏幕管理）

通过统一 Trait 隔离平台细节，Phase 1–3 完整实现 Windows (`windows` crate)，Phase 4 补齐 macOS：

```rust
pub trait PlatformBridge: Send + Sync {
    /// 将胶囊窗设为置顶、工具窗、不抢夺键盘焦点 (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
    fn configure_non_activating_pill(&self, raw_window_handle: usize) -> Result<()>;
    /// 获取当前前台窗口信息（HWND、进程名、窗口标题、是否全屏）
    fn get_foreground_window_info(&self) -> Option<ForegroundInfo>;
    /// 三级复合定位并激活目标会话窗口（必须在用户点击 UI 触发链路中调用）
    fn focus_session_window(&self, target: &HostWindowRef) -> Result<FocusOutcome>;
    /// 启动系统级前台切换钩子，回调用于“3秒驻留自动已读”与“全屏自动隐身”
    fn start_foreground_watcher(&self, on_change: Box<dyn Fn(ForegroundInfo) + Send + Sync>) -> Result<()>;
    /// 校验胶囊坐标是否在当前有效显示器工作区内，若拔掉副屏越界则返回修正后的主屏安全坐标
    fn clamp_to_visible_monitors(&self, x: i32, y: i32, w: u32, h: u32) -> (i32, i32);
}
```

#### Windows 三大关键实现机制
1. **三级复合窗口定位器（`focus_session_window`）**：
   - **Level 1（最准）**：枚举可见顶层窗口（`EnumWindows`），匹配 `宿主进程名（Cursor.exe / Antigravity.exe / Code.exe / WindowsTerminal.exe）` **且** `窗口标题包含项目目录名（workspace_matcher）`。命中后若 `IsIconic(hwnd)` 先调 `ShowWindow(hwnd, SW_RESTORE)`，再调 `SetForegroundWindow(hwnd)`。
   - **Level 2（IDE 协议兜底）**：若为 Cursor / VS Code 且存在 `workspace_path`，调用 `cursor://file/<workspace_path>` URI 协议精准唤起对应工作区窗口。
   - **Level 3（进程树回溯兜底）**：通过 `CreateToolhelp32Snapshot` 沿 `client_pid` 向上查找首个拥有可见顶层窗口的祖先进程 `HWND` 并激活。
2. **细粒度焦点抑制判定**：
   - 仅当 `foreground.app_name == session.host_app` **且** `foreground.window_title.contains(session.project_name)` 时返回 `UserIsViewingExactSession = true`（抑制弹窗）；若仅 `app_name` 相同但标题是另一个项目（典型如同一终端另一后台 Tab），返回 `false`，不吞掉提醒！
3. **3 秒驻留自动消警（Auto-Ack）**：
   - `SetWinEventHook(EVENT_SYSTEM_FOREGROUND, ...)` 监听窗口切换（零 CPU 轮询）。当切入某个匹配 `unread == true` 会话的窗口时启动一个 3 秒异步延时任务；3 秒后复核前台仍为该窗口，则自动触发 `mark_session_read(session_id)`，蓝点消失、搁置倒计时归零。

---

### 2.6 M6 & M7：`src-tauri` + `ui`（双窗宿主与前端交互）

#### 双窗口协同几何计算
- **`pill` 窗**（默认尺寸 `176 x 38`）：展示品牌微标 + 状态胶囊计数（`🟠1` 待处理闪烁 / `🟢2` 运行脉冲 / `🔵1` 未读完成），支持左键点击切换 `drawer`、按住拖拽、右键快捷菜单。
- **`drawer` 窗**（默认尺寸 `420 x 560`）：点击 `pill` 或按 `Alt+Shift+A` 时，由 Rust 根据 `pill` 当前所处显示器象限动态计算锚定坐标（胶囊在屏幕右半侧则抽屉向左下对齐，在屏幕底部则向右上展开，保证 100% 不出屏幕），然后执行 `show() + set_focus()`。

#### 前后端事件驱动协议（零前端轮询）
- **Rust -> UI Push Events**：
  - `sessions:snapshot`（初始化全量列表 + 聚合计数）
  - `sessions:upserted`（单个会话状态或上下文增量更新）
  - `sessions:removed`（归档或清理）
  - `pill:AutoHideChanged`（全屏应用进入/退出时通知胶囊淡出/淡入）
- **UI -> Rust Commands**：
  - `cmd_jump_to_session(session_id)`
  - `cmd_update_user_note(session_id, note)` / `cmd_toggle_pin(session_id)` / `cmd_archive_session(session_id)`
  - `cmd_scan_agents()` / `cmd_install_agent_hooks(targets)` / `cmd_uninstall_agent_hooks(targets)`

---

## 第三部分：分阶段详细施工计划（Phased Construction Plan）

### 模块施工先后依赖图

```mermaid
flowchart LR
    P0["Phase 0: 工程骨架与 <5ms Hook 通信底座"] --> P1["Phase 1: 核心状态机引擎 + 3类代表性 Agent 贯通"]
    P1 --> P2["Phase 2: 双窗 HUD + Win32 切窗/焦点钩子 + 通知闭环"]
    P2 --> P3["Phase 3: Codex(TOML)/Gemini 补齐 + WSL2 跨子系统"]
    P3 --> P4["Phase 4: v1.0 历史回溯/任务组/开放Adapter/macOS"]
```

---

### Phase 0：工程基建与极速无副作用通信底座（预计 1–2 天）

- **阶段目标**：装好本机 Rust 环境，建立完整 Cargo Workspace + Tauri v2 双窗口工程骨架，跑通并实测证明 `tracka-hook` 的 `< 20ms` 性能红线与绝对 Fail-Open 安全性。
- **涉及模块**：`M1 (tracka-protocol)`、`M2 (tracka-hook)`、`M4 (ingest_server 最小骨架)`、`M6/M7 (Tauri + Vite 空双窗脚手架)`。
- **施工任务清单**：
  1. 安装 `rustup`（`stable-x86_64-pc-windows-msvc`），初始化根目录 Cargo Workspace 与前端 Vite + React 19 + Tailwind CSS + Tauri v2 配置。
  2. 完成 `M1` 核心类型定义与 `~/.tracka/runtime.json` 原子读写工具。
  3. 完成 `M2 (tracka-hook)` 纯 `std::net::TcpStream` 上报实现 + 5 大 Agent 精确 `stdout` 契约输出表。
  4. 完成 `M4` 本地 `127.0.0.1:43115` HTTP 接收端骨架，打印收到的 `RawHookEnvelope`。
- **准出验收门禁（Gate 0）**：
  - [ ] 在 Windows PowerShell 中连续调用 50 次 `tracka-hook.exe emit`，实测单次平均耗时 **< 15ms**（P99 < 20ms）。
  - [ ] 杀掉接收端服务后再测，`tracka-hook.exe` 严格在 **< 30ms** 内返回 `exit 0`，`stdout` 字节与各 Agent 契约分毫不差，`stderr` 为 0 字节。
  - [ ] `cargo build` 与 `npm run tauri dev` 双窗口空壳正常启动。

---

### Phase 1：核心状态引擎 + 首批 3 类异构 Agent 真实贯通（预计 3–4 天）

- **阶段目标**：在不被 UI 细节分散精力的前提下，先在纯 Rust 后端彻底跑通 **SQLite 存储 + 防误报状态机 + 脏输入上下文清洗回退 + Watchdog 校准**，并在本机真实接通 **Claude Code（CLI 代表）+ Antigravity（独立 Agent 代表）+ Cursor（IDE 代表）**。
- **涉及模块**：`M3 (tracka-adapters 首批3家 + JSON注入器 + 清洗脱敏)`、`M4 (FSM + SQLite WAL + Watchdog)`。
- **施工任务清单**：
  1. 实现 `M4` SQLite WAL 建表、CRUD 与会话同目录自动消歧（`#1 / #2`）。
  2. 实现 `M4` 统一 FSM（含子代理折叠、`<5s` 瞬时脚本过滤、`Confirmed` vs `Suspected` 待审批分级）。
  3. 实现 `M3` 上下文清洗器（剥离标签/代码块/报错堆栈、三级标题回退、无 Steps 时的动作统计回退、Secret 正则脱敏）。
  4. 实现 **Claude Code**、**Antigravity**（严格禁挂 `PreToolUse`！解析 `update_steps`/`update_focus`/`ask_question`/`Stop` + `transcript.jsonl`）、**Cursor** 三套 Adapter 及 JSON 无损备份注入/还原器。
  5. 实现 `M4` 5 秒周期 Watchdog（进程探活清理僵尸态 + 子进程扫描防误报 + JSONL 增量 tail）。
- **准出验收门禁（Gate 1）**：
  - [ ] `cargo test` 覆盖脏堆栈输入、长耗时命令（模拟 30s `cargo build` 不误报审批）、子代理派生折叠、进程强杀后 5 秒收敛等全部单测/集成测试。
  - [ ] 在本机对真实 `.claude/settings.json`、`~/.gemini/config/hooks.json`、`~/.cursor/hooks.json` 执行安装与卸载测试：原文件自定义配置 100% 无损保留，真实对话能实时驱动 SQLite 会话卡片精准更新。

---

### Phase 2：桌面双窗 HUD、Win32 原生桥接与防打扰通知闭环（预计 4–5 天）

- **阶段目标**：把后端引擎装进高质感桌面双窗 HUD，打通 Windows 复合窗口跳转、焦点抑制与 3 秒驻留自动消警，达到 **“可全天候挂在自己桌面上真正提效”** 的 MVP 里程碑。
- **涉及模块**：`M5 (tracka-platform Win32)`、`M6 (src-tauri)`、`M7 (ui Pill + Drawer + Settings)`。
- **施工任务清单**：
  1. 实现 `M5` Win32 能力：`pill` 窗 `WS_EX_NOACTIVATE` 不抢焦点、显示器越界自愈、全屏检测、`EVENT_SYSTEM_FOREGROUND` 监听（3 秒驻留自动已读）、三级复合窗口定位与 `SW_RESTORE + SetForegroundWindow`。
  2. 实现 `M6` 系统托盘（动态状态图标 + 右键菜单）、全局热键（`Alt+Shift+A`）、双窗口坐标自适应展开、细粒度焦点感知 Toast 通知与搁置超时再提醒。
  3. 实现 `M7` 前端：
     - **迷你悬浮胶囊**：毛玻璃深浅色自适应、状态计数、待审批橙色呼吸动效、丝滑拖拽与贴边收起；
     - **上下文抽屉面板**：按紧急度分组卡片、进度条/统计无缝切换、改动文件折叠标签、Agent 最新结论预览、点击即改个人备忘、一键跳窗/置顶/归档；
     - **接入与设置面板**：可视化展示各 Agent 检测状态，一键接入/一键无痕断开、提醒策略开关。
- **准出验收门禁（Gate 2 — 日常可用里程碑）**：
  - [ ] 点击或拖拽悬浮胶囊时，当前正在输入代码的编辑器**焦点绝不丢失**；拔插/切换分辨率胶囊不飞出屏幕。
  - [ ] 同时打开 2 个不同项目的 Cursor 窗口 + 2 个 Windows Terminal 窗口并发工作：点击抽屉卡片能精准唤起对应窗口；自己 `Alt+Tab` 切过去看满 3 秒后未读蓝点自动消失；常驻内存实测 **< 50 MB**。

---

### Phase 3：补齐 Codex CLI / Gemini CLI 与 WSL2 跨子系统贯通（预计 3–4 天）

- **阶段目标**：在稳固的 MVP 底座上，兑现 PRD v1.1 全部 5 大主力 Agent 承诺，并彻底打通本机 **WSL2 Ubuntu** 跨子系统会话追踪。
- **涉及模块**：`M3 (Codex TOML Adapter + Gemini CLI Adapter + WSL2 Bridge)`、`M5/M7 (WSL 环境徽标与路径跳转适配)`。
- **施工任务清单**：
  1. 基于 `toml_edit` 实现 `.codex/config.toml` 保留注释的无损注入/卸载，完成 **Codex CLI Adapter**（含 `rollout-*.jsonl` 增量解析）。
  2. 完成 **Gemini CLI Adapter**（精确区分 `~/.gemini/settings.json` 与 Antigravity 配置，解析 `chats/*.jsonl`）。
  3. 实现 **WSL2 扫描与桥接器**：UTF-16LE 安全解析 `wsl -l -q`、读写 `\\wsl.localhost\<Distro>\home\<user>\` 配置、部署 WSL Interop 调用链与 Linux/Windows 路径双向归一化。
- **准出验收门禁（Gate 3 — MVP 全量交付）**：
  - [ ] 5 大 Agent（Antigravity、Claude Code、Cursor、Codex CLI、Gemini CLI）在接入面板全部可一键启用与无痕还原，`.codex/config.toml` 原有注释一字不丢。
  - [ ] 在 WSL2 Ubuntu 终端内启动 Claude Code / Codex CLI，Windows 桌面悬浮胶囊实时显示 `[WSL:Ubuntu]` 标签、准确更新上下文并在点击时唤起对应的 WSL 终端窗口。

---

### Phase 4：v1.0 体验深化、开放社区 Adapter 与跨平台打包（预计 4–5 天）

- **阶段目标**：从“实时雷达”延伸到“复盘与多工具扩展生态”，完成正式发布级打包。
- **施工任务清单**：
  1. **30 天历史会话时间轴与全文检索**（支持按项目/日期回看昨日并行工作成果）。
  2. **同仓库多 Agent 任务组（Workspace Group）折叠视图** + **一键导出 Markdown Handoff 接力卡片**。
  3. **声明式 Custom Adapter 扩展协议**（允许通过简单 JSON/TOML 映射规则接入 OpenCode、Windsurf、Cline、Aider 等其他主流 Agent）。
  4. **macOS `PlatformBridge` 实现**（`NSPanel` 无焦点浮窗 + `NSWorkspace` 焦点监听 + AppleScript/AXUIElement 窗口聚焦）与 MSI / NSIS / DMG 自动化构建流水线。
