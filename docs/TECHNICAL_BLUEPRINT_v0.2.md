# TrackA v0.2.0 技术施工方案（Technical Implementation Blueprint）

**关联需求**：`docs/PRD_v0.2.md`  
**基线状态**：Phase 0–5 已推送 `origin/main`（`75aa609`）；Phase 6（三层零感启动闭环 + `2.92 MiB` NSIS 安装包 + `46/46` 测试）已在本地工作区完工。  
**工程红线**：安装包体积 **< 3.5 MiB**（严禁引入 `tokio`/`reqwest` 运行时膨胀）、常驻内存 **< 55 MB**、`tracka-hook` P99 **< 20 ms**、全界面与文档 **严格 0 Emoji**、状态色彩恒定（**蓝 = 进行中 / 绿 = 已完成 / 琥珀 = 待处理 / 猩红 = 异常或高危**）。

---

## 1. 跨 Crate 模块拓扑与新增文件清单

```mermaid
flowchart TB
  subgraph Hook["crates/tracka-hook"]
    HMain["main.rs\n+ TRACKA_INTERNAL=1 首行静默旁路\n(保留 stdout 契约 · 0 网络 · 0 唤醒)"]
  end

  subgraph Proto["crates/tracka-protocol"]
    PLib["lib.rs\n+ CommandRiskLevel / MemoryAnchor\n+ TokenTurnRecord / UsageSummary\n+ GitDiffSnapshot / LlmProviderConfig"]
  end

  subgraph Adapters["crates/tracka-adapters"]
    ARisk["risk.rs (新增)\n复合 Shell 词法切分 + 三级风险定级"]
    AParsers["claude.rs / antigravity.rs /\ncodex.rs / gemini.rs / cursor.rs\n+ 归一化 TokenTurnUsage 增量提取"]
  end

  subgraph Platform["crates/tracka-platform"]
    PVault["vault.rs (新增)\nWin32 CredWriteW / macOS Keychain\n+ MemoryVault 单测隔离"]
    PFocus["windows_impl.rs / macos_impl.rs\n+ focus_hwnd(hwnd) 往返切窗\n+ IDE 文件 URI 唤起"]
  end

  subgraph Engine["crates/tracka-engine"]
    EStore["storage.rs\nSchema v2 在线幂等迁移\n+ usage_ledger / session_ai_summaries\n+ telemetry_scan_cursors"]
    ETele["telemetry.rs (新增)\n后台 30 天本地日志增量回填\n+ pricing.json 单价折算"]
    EGit["git_diff.rs (新增)\n按需 400ms 超时 numstat/patch\n原生 git + WSL2 wsl.exe 直通"]
    ELlm["llm.rs (新增)\n单工作线程 Condvar 队列\nBYOK ureq(native-tls) / Ollama / CLI"]
    EDigest["digest.rs (新增)\n今日/昨日/7天跨仓库复盘日报生成"]
  end

  subgraph Desktop["src-tauri & React 19 前端"]
    TLib["src-tauri/src/lib.rs\n动态三热键注册表 + Ping-Pong 栈\n+ 新增 IPC 命令集"]
    UI["DrawerView (4 栏 + 键盘流) /\nUsageAnalyticsView (新增) /\nSessionCard (锚点 + Diff + 水位) /\nHotkeyRecorder & LlmSettings"]
  end

  HMain --> PLib
  ARisk --> PLib
  AParsers --> ARisk
  ETele --> AParsers
  ETele --> EStore
  EGit --> EStore
  ELlm --> PVault
  ELlm --> EStore
  EDigest --> EStore
  EDigest --> ELlm
  TLib --> Engine
  TLib --> Platform
  UI --> TLib
```

### 1.1 依赖体积预算控制（守护 `< 3.5 MiB` 安装包）
- **凭据加密存储（0 新增第三方依赖）**：
  - Windows 直接启用现有 `crates/tracka-platform/Cargo.toml` 中 `windows = "0.62"` 的 `"Win32_Security_Credentials"` feature，调用系统原生 `CredWriteW` / `CredReadW` / `CredDeleteW`（`CRED_TYPE_GENERIC`）。
  - macOS 通过 `stdin` 管道调用 `/usr/bin/security -i`（绝不在命令行 `argv` 中传递密钥，防止 `ps aux` 泄露）。
- **HTTPS 客户端（轻量同步栈）**：
  - Phase 10 在 `crates/tracka-engine/Cargo.toml` 仅引入纯同步 `ureq`（启用系统原生 TLS / Schannel / SecureTransport），不引入 `tokio` 或内置 CA 证书包，二进制增量 **< 180 KB**，且自动兼容企业系统根证书。

---

## 2. SQLite Schema v2 在线无损迁移与数据契约

在 `crates/tracka-engine/src/storage.rs` 的 `SessionStore::init_conn` 中采用 `PRAGMA user_version` + 列存在性探测执行幂等在线升级，**100% 保留老用户会话、外观设置与 Hook 备份**。

### 2.1 新增表与列 DDL

```sql
-- 1) sessions 表在线扩展列（若不存在则 ALTER TABLE ADD COLUMN）
ALTER TABLE sessions ADD COLUMN risk_level TEXT;
ALTER TABLE sessions ADD COLUMN latest_context_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN total_session_tokens INTEGER NOT NULL DEFAULT 0;

-- 2) 跨平台归一化每轮 Token 账本表（不相交四维列：未缓存输入 / 缓存写入 / 缓存命中 / 输出）
CREATE TABLE IF NOT EXISTS usage_ledger (
    id                      INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id              TEXT NOT NULL,
    turn_uid                TEXT NOT NULL,
    agent_kind              TEXT NOT NULL,
    environment             TEXT NOT NULL,
    project_name            TEXT NOT NULL,
    workspace_path          TEXT,
    model_name              TEXT,
    uncached_input_tokens   INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens      INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens           INTEGER NOT NULL DEFAULT 0,
    context_window_tokens   INTEGER NOT NULL DEFAULT 0,
    is_estimated            INTEGER NOT NULL DEFAULT 0,
    recorded_at_ms          INTEGER NOT NULL,
    UNIQUE(session_id, turn_uid)
);

CREATE INDEX IF NOT EXISTS idx_usage_recorded_at
    ON usage_ledger(recorded_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_usage_project_time
    ON usage_ledger(project_name, recorded_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_usage_session
    ON usage_ledger(session_id);

-- 3) 本地历史日志增量回填游标表（重启免重扫，Codex 累计值断点续算）
CREATE TABLE IF NOT EXISTS telemetry_scan_cursors (
    file_path               TEXT PRIMARY KEY,
    last_size_bytes         INTEGER NOT NULL DEFAULT 0,
    last_mtime_ms           INTEGER NOT NULL DEFAULT 0,
    last_offset             INTEGER NOT NULL DEFAULT 0,
    cum_uncached_in         INTEGER NOT NULL DEFAULT 0,
    cum_cache_read          INTEGER NOT NULL DEFAULT 0,
    cum_output              INTEGER NOT NULL DEFAULT 0
);

-- 4) LLM 三行记忆锚点与接力 Prompt 缓存表
CREATE TABLE IF NOT EXISTS session_ai_summaries (
    session_id              TEXT PRIMARY KEY,
    source_hash             TEXT NOT NULL,
    why_line                TEXT NOT NULL,
    now_line                TEXT NOT NULL,
    next_line               TEXT NOT NULL,
    handoff_prompt          TEXT,
    model_used              TEXT,
    updated_at_ms           INTEGER NOT NULL
);
```

> [!IMPORTANT]
> **跨平台 Token 口径归一化铁律（实测校准）**  
> 不同平台原始日志中的 `input_tokens` 语义不同：Anthropic（Claude Code）与 Antigravity 的 `input_tokens` 为**不含缓存的新增输入**；而 OpenAI（Codex CLI）与 Gemini CLI 的 `input_tokens` 为**含缓存在内的总输入**。  
> 因此适配器入库前统一折算为互不重叠的四列：`uncached_input_tokens`、`cache_write_tokens`、`cache_read_tokens`、`output_tokens`。任何平台的 `context_window_tokens = uncached_input + cache_write + cache_read`，缓存命中率恒为 `cache_read / context_window_tokens`（严格落在 `0% ~ 100%`）。

---

## 3. 分阶段详细施工设计（Phases 7 → 8 → 9 → 10）

### Phase 7：自定义全局三热键、免托盘召回、纯键盘流与审批命令风险雷达
1. **协议与设置扩展**：
   - `tracka-protocol` 新增 `CommandRiskLevel`（`Low | Medium | High`，实现 `Ord`）；`SessionRecord` 新增 `risk_level: Option<CommandRiskLevel>`。
   - `AppSettings` 新增 `hotkey_toggle_drawer`（默认 `"Alt+Shift+A"`）、`hotkey_instant_jump`（默认 `"Alt+Shift+J"`）、`hotkey_toggle_pill`（默认 `"Alt+Shift+P"`），强制校验至少一个修饰键且互不冲突。
2. **动态热键重绑与批量 Ping-Pong 秒跳**：
   - `src-tauri/src/lib.rs` 维护 `Arc<RwLock<HotkeyBindings>>`，修改即时 `unregister_all` + 重注册，占用冲突自动回滚并报错。
   - `Alt+Shift+J` 记录初始工作窗口 `return_hwnd`：依次聚焦所有紧急待处理会话（每次跳转自动标记已读）；当所有紧急会话批复完毕后再次按下 `Alt+Shift+J`，调用 `PlatformBridge::focus_hwnd(return_hwnd)` 一键弹回最初的工作窗口。
   - 抽屉顶栏右侧新增「胶囊显隐切换按钮」，配合 `Alt+Shift+P` 实现免托盘双通道召回。
3. **抽屉纯键盘流与按键录制器**：
   - `DrawerView.tsx` 支持 `↑/↓`、`j/k`、`Enter`（跳窗）、`Space`（展开/折叠）、`1~9`（直跳对应序号）、`c`（复制摘要）、`/`（聚焦搜索）、`Ctrl+1..4`（切标签页）；`AgentsSettingsPanel.tsx` 新增 `HotkeyRecorder`。
4. **复合 Shell 命令三级风险雷达（`crates/tracka-adapters/src/risk.rs`）**：
   - 感知引号与转义，递归切分 `;`、`&&`、`||`、`|`、`\n`、`$()`、反引号及 `bash -c` / `pwsh -Command` / `cmd /c` / `wsl --` / `sudo`（最大深度 4 层），混淆参数 `-EncodedCommand` / `-enc` 直判 `High`；取子命令最高风险定级为 `只读 (Low)` / `变更 (Medium)` / `高危 (High)`，联动胶囊猩红描边、会话行风险标与 `[高危审批]` 桌面通知。

### Phase 8：跨平台本地精确 Token 账本、上下文膨胀预警与「用量」第 4 标签页
1. **四大平台精确解析 + Cursor 估算兜底**：
   - Claude Code（按 `message.id` 对多块流式记录取 `MAX()` 防重计）、Antigravity（按 `agy:step:{step_index}` 提取）、Codex CLI（按 `codex:tot:{total_tokens}` 与 `last_token_usage` / 游标差分提取）、Gemini CLI（`.json` 与 `.jsonl` 将 `thoughts` 计入输出）；Cursor 无精确字段时按字节启发式估算并标注 `~`。
2. **启动后台 30 天增量回填与参考单价折算（`telemetry.rs`）**：
   - 启动后后台增量扫描本机与 WSL2 近 30 天官方日志目录，首开即呈现完整今日/7天/30天数据；内置主流模型离线单价表并支持 `~/.tracka/pricing.json` 覆盖。
3. **新增 `用量` 第 4 标签页（`UsageAnalyticsView.tsx`）与单会话水位预警**：
   - 导航栏升级为 `活跃 | 历史 | 用量 | 接入`，底栏常驻今日 Token 与缓存命中率；单会话 `>= 120K / 160K ctx` 亮起上下文膨胀标识并提供一键接力入口。

### Phase 9：工作区实时 Git Diff 快照与一键安全 IDE 深链
1. **按需 400ms 采集器（`git_diff.rs`）**：
   - 仅在展开卡片或点看单文件预览时触发，带 `5s` 内存缓存；原生目录执行 `CREATE_NO_WINDOW` `git -C <wp> diff --numstat HEAD`（无 `HEAD` 自动回退），WSL2 目录直通 `wsl.exe -d <distro> -- git -C <linux_wp> diff --numstat HEAD` 避免 Plan9 慢速扫盘；拦截 UNC 路径与 `-` 选项注入，`400ms` 超时强杀回收，前 40 行 Diff 强制 `scrub_secrets()` 脱敏。
2. **文件增删芯片与白名单 IDE 深链**：
   - 展示 `N files · +added -removed` 及单文件 `+/-` 行数，点击文件芯片经 `is_allowed_deep_link_uri` 白名单唤起 `cursor://` / `vscode://` / `windsurf://` / `antigravity://` 打开源码。

### Phase 10：三源可选 LLM 记忆锚点、上下文接力压缩与每日复盘日报
1. **系统凭据库与零默认出境（`vault.rs`）**：
   - 出厂 `llm_mode = "off"`；API Key 仅存于 Windows Credential Manager / macOS Keychain，SQLite 零明文。
2. **三源驱动与 `TRACKA_INTERNAL=1` 防递归铁律（`llm.rs` & `tracka-hook`）**：
   - `tracka-hook` 首行检测 `TRACKA_INTERNAL`：输出契约 `stdout` 后立即 `exit(0)`，0 网络、0 `spool`、0 唤醒；
   - 云端 BYOK 强制 `https://` + 禁重定向 + 禁私网/元数据 IP；本地 Ollama/LM Studio 强制仅连 `127.0.0.1` / `[::1]`；CLI 复用注入 `TRACKA_INTERNAL=1` + `12s` 超时；出境前与入库前双重 `scrub_secrets()`，按 `source_hash` 幂等缓存于 `session_ai_summaries`。
3. **三行记忆锚点（`意图 / 进展 / 下一步`）、接力压缩与今日复盘日报（`digest.rs`）**：
   - 会话展开顶部展示三行锚点（未开启 LLM 无缝回退确定性视图）；`历史` 与 `用量` 页提供 **`导出日报`**（今日/昨日/近 7 天，支持本地 `0ms` 直出与可选 LLM 合并提炼）。

---

## 4. 全新增 Tauri IPC 命令契约汇总

| 阶段 | Tauri 命令名 | 入参 | 返回类型 | 职责说明 |
| :---: | :--- | :--- | :--- | :--- |
| **P7** | `cmd_get_pill_visible` | 无 | `bool` | 查询悬浮胶囊当前是否处于桌面可见态 |
| **P7** | `cmd_toggle_pill` | 无 | `bool` | 免托盘一键切换胶囊显隐并广播状态 |
| **P7** | `cmd_instant_jump` | 无 | `InstantJumpResult` | 手动或热键触发紧急窗口秒跳 / Ping-Pong 弹回 |
| **P8** | `cmd_get_usage_report` | `days: u32` (`1 \| 7 \| 30`) | `UsageReportPayload` | 返回周期总计、缓存命中率、参考成本、日趋势、按 Agent 与按仓库排行 |
| **P8** | `cmd_rescan_usage_logs` | 无 | `usize` | 手动触发一次本地与 WSL2 日志增量对账扫描 |
| **P9** | `cmd_get_workspace_git_diff` | `session_id: String` | `GitDiffSnapshot` | 按需获取 5s 缓存的工作区 `--numstat` 文件增删行数统计 |
| **P9** | `cmd_get_file_diff_preview` | `session_id: String, rel_path: String` | `String` | 按需获取单文件前 40 行已脱敏 Unified Diff |
| **P9** | `cmd_open_workspace_file` | `session_id: String, rel_path: String` | `bool` | 白名单 IDE URI 深链直接打开改动源码文件 |
| **P10** | `cmd_get_llm_key_status` | 无 | `LlmKeyStatus` | 查询系统凭据库是否已存 Key 及掩码尾号（绝不返回明文） |
| **P10** | `cmd_set_llm_api_key` | `api_key: String` | `LlmKeyStatus` | 将 API Key 写入 OS 原生加密凭据库 |
| **P10** | `cmd_clear_llm_api_key` | 无 | `LlmKeyStatus` | 从 OS 凭据库彻底抹除已存 API Key |
| **P10** | `cmd_test_llm_connection` | 无 | `LlmTestResult` | 发送最小探测请求验证三源配置连通性与延迟 |
| **P10** | `cmd_refresh_memory_anchor` | `session_id: String` | `MemoryAnchor` | 按需刷新指定会话的三行记忆锚点 |
| **P10** | `cmd_generate_smart_handoff` | `session_id: String` | `String` | 生成上下文接力压缩 Prompt（未开 LLM 自动走增强本地模板） |
| **P10** | `cmd_export_daily_digest` | `range: String, use_llm: bool` | `String` | 导出今日/昨日/近 7 天跨 Agent 研发复盘日报 Markdown |

---

## 5. 分阶段执行顺序与自动化门禁（Gates 7 ~ 10）

1. **Step 0（基线固化）**：提交并推送已验证完毕的 **Phase 6（零感启动闭环）** + `docs/PRD_v0.2.md` + `docs/TECHNICAL_BLUEPRINT_v0.2.md`。
2. **Phase 7 + `gate7_keyboard_and_risk.rs`**：复合命令防绕过词法单测、热键重绑校验单测、Ping-Pong 批量跳窗状态机单测、`npm run build` 0 错误。
3. **Phase 8 + `gate8_token_telemetry.rs`**：4 大平台真实日志口径归一化与幂等去重单测、Schema v1 → v2 在线无损迁移单测、`UsageAnalyticsView` 渲染验证。
4. **Phase 9 + `gate9_git_diff.rs`**：真实 Git 仓库 `numstat` / 无 `HEAD` 回退 / 选项注入拦截 / 40 行脱敏预览 / IDE URI 白名单单测。
5. **Phase 10 + `gate10_llm_and_digest.rs` + 全量 Bug Hunter 终审**：`MemoryVault` 密钥零落盘、`TRACKA_INTERNAL=1` 防递归锁、出境 `scrub_secrets()` 脱敏断言、`source_hash` 缓存命中、复盘日报导出，通过全量审计后重编 `< 3.5 MiB` NSIS 安装包并打 `v0.2.0` 标签。
