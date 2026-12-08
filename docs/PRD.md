# 产品需求文档（PRD v1.1 强化定稿版）

**产品名称**：TrackA  
**产品定位**：面向多 Agent 并行开发者的轻量桌面**会话状态雷达**与 **3 秒上下文恢复助手**  
**文档状态**：v1.1 强化定稿（已合入红队对抗性审核全部 8 项安全、防误报与架构修正）  
**目标平台**：Windows 11/10（含 WSL2 跨子系统环境）& macOS  
**技术栈**：Tauri v2（Rust 后端 + 原生无异步运行时 `tracka-hook` CLI）+ React 19 / TypeScript / Tailwind CSS + SQLite (WAL)

---

## 1. 背景与目标

### 1.1 问题陈述
现代开发者日常会在 **Claude Code、Antigravity、Cursor、Codex CLI、Gemini CLI** 等多个 AI Agent 工具（分布在原生终端、WSL2 终端、IDE、独立桌面端）之间高频切换，并行推进多个项目任务。这种工作流带来了显著的“伪并发”效率陷阱：

1. **任务遗忘与长尾空等**：向 Agent A 发出指令后切去处理任务 B，Agent A 很快卡在“请求执行命令审批”或“已跑完等你验收”，但用户直到 30 分钟后才偶然发现。
2. **上下文失忆与切换损耗**：同时挂着 4–5 个会话，切回任意一个时忘记了它的原始目标、完成了哪些子步骤、改了哪些文件、当前到底卡在什么问题上，每次切换都要花 1–3 分钟重新翻聊天记录。
3. **工具与环境割裂**：Windows 原生终端、WSL2 Linux 终端、IDE 内部面板、独立 Agent App 各管各的，缺乏统一态势感知与统一提醒策略。

### 1.2 产品愿景与核心价值
打造一款**极轻、零侵入、零副作用、本地优先**的桌面辅助工具：
- **不改变用户原有习惯**：继续在原生终端、WSL2、Cursor、Antigravity 中启动和使用 Agent，无需迁入重型工作台。
- **全局态势一目了然**：通过极简置顶悬浮胶囊与系统托盘，实时聚合所有主会话（自动折叠子代理噪音）的运行状态。
- **高置信度防打扰提醒**：严格区分“确切待审批”与“正常长耗时执行”，结合细粒度焦点抑制与焦点驻留自动消警，做到**零误报轰炸、零手动消红点负担**。
- **3 秒上下文恢复**：即便面对粘贴报错堆栈、“继续”等碎片化脏输入，也能通过确定性清洗与多级回退链呈现高质量认知快照，并支持一键跳回目标窗口。

### 1.3 核心成功指标
- **阻塞响应时间（TTRA）**：Agent 进入确切 `待审批/待输入` 状态到用户切回处理的平均间隔缩短 **70%+**。
- **误报率红线**：长耗时命令（编译/测试/搜索）触发“待审批”强提醒的**误报率趋近 0%**。
- **上下文恢复耗时**：切回并行会话后看懂进度并做出下一步决策的耗时控制在 **5 秒内**。
- **轻量性能红线**：常驻内存 **< 50MB**，Hook 执行耗时 **P99 < 20ms**，零越权审批副作用。

---

## 2. 目标用户与典型场景

### 目标用户画像
- **重度多 Agent 开发者**：同时使用 2 种及以上 AI 编程工具（跨 Windows 宿主、WSL2、IDE 与独立端），日常保持 2–8 个并发开发/调研/修 Bug 会话的工程师或独立开发者。

### 核心用户故事（User Stories）

| 编号 | 场景 | 用户故事 | 期望结果 |
| :--- | :--- | :--- | :--- |
| **US-01** | 精准防遗忘审批 | 我在 WSL2 / Windows 终端的 Claude Code 里跑重构并切去写 Cursor，2 分钟后 Claude 触发 `PermissionRequest`。 | 桌面弹出带命令摘要的强通知，悬浮胶囊亮橙呼吸；点击通知定位回对应终端窗口处理，而正常跑 60 秒的 `cargo test` 绝不会误报。 |
| **US-02** | 防搁置与自动消警 | Antigravity 完成了方案输出，我若一直没看，15 分钟后收到温和搁置提醒；若我自己 `Alt+Tab` 切回去看了 3 秒以上。 | 系统自动感知我已查看该窗口，**自动清除未读蓝点并取消后续搁置提醒**，无需我去 TrackA 手动打卡消红点。 |
| **US-03** | 脏输入下的 3 秒上下文恢复 | 我第一句直接粘了 200 行报错堆栈，后面连回了三次“继续”，且该 Agent 没生成 Todo 清单。 | 抽屉卡片自动剥离堆栈噪音提取标题/摘要，展示**“已执行 12 步工具 · 修改 3 个文件”**以及 **Agent 最新回复的首段结论**，外加我的手写备忘，3 秒接上思路。 |
| **US-04** | 同终端多 Tab 防漏报 | 我在同一个 Windows Terminal 窗口开了 Tab 1（项目 A）和 Tab 2（项目 B），正盯着 Tab 1。 | Tab 2 完成或请求审批时，因当前窗口活动标题并非项目 B，系统**不会吞掉提醒**，仍通过胶囊变色与轻量提醒告知我 Tab 2 需关注。 |
| **US-05** | 跨格式与 WSL2 一键接入 | 我的工具既有 JSON 配置也有 `.codex/config.toml`，还有装在 WSL2 Ubuntu 里的 Claude Code。 | 点击“扫描并一键接入”，自动无损合并 JSON 与 TOML（完整保留原有注释与已有 Hook），同时覆盖 Windows 与 WSL2 环境，支持一键无痕还原。 |

---

## 3. 产品形态与信息架构

### 3.1 形态组合（默认：悬浮胶囊 + 系统托盘并存，双窗分离架构）
1. **默认主入口 — 迷你置顶悬浮胶囊（Floating Pill Window，默认开启）**：
   - 独立迷你无边框透明窗，**置顶且严格不抢夺键盘焦点**（Win32 `WS_EX_NOACTIVATE`）。
   - 支持磁吸贴边、拖拽定位、**多显示器热插拔越界自动回弹主屏**、**全屏演示/游戏自动临时隐身**、一键收进系统托盘。
   - 单行聚合主会话计数与呼吸态（例：`●2  ▲1  ✓1`，子代理不挤占顶层计数）。
2. **核心交互面 — 会话上下文抽屉（Drawer Window）**：
   - 预热隐藏的独立弹出窗，点击胶囊、点击托盘图标、或按下全局热键（默认 `Alt+Shift+A`）在 `<10ms` 内唤出，失焦或按 `Esc` 自动收起（支持钉住）。
   - 按**紧急度优先**分组排序：`待处理（确切审批/提问/报错）` > `运行中（含疑似等待确认标记）` > `已完成（未读）` > `已归档/历史`。
3. **静默常驻 — 系统托盘（System Tray，与胶囊并存）**：
   - 托盘图标随最高优先级状态动态变色，右键菜单支持“显示/隐藏胶囊 / 勿扰模式 / 暂停提醒 / 设置 / 退出”。
4. **主动触达 — 细粒度焦点感知桌面通知（Toast Notification）**：
   - 包含 `[Agent 图标] 项目名(#消歧序号) · 状态`，展示具体阻塞命令/提问或 Agent 最新结论首句，点击直达目标窗口。

### 3.2 会话卡片信息结构（含多级回退与同项目消歧）

```text
┌──────────────────────────────────────────────────────────┐
│ [🟠 待审批 · 4m]  my-api #1 (feat/oauth)  [Claude · WSL] │
│ 目标: 修复 refresh_token 并发重放导致的 401 退出问题     │
│ 阻塞: 请求执行 `npm test -- auth.spec.ts`                │
│ 进度: ▓▓▓░░ 3/5 · 子代理: 1 活跃 · 终端: WindowsTerminal │
│ ──────────────────────────────────────────────────────── │
│ (无结构化 Steps 时的自动回退展示样式)                    │
│ 进展: 已执行 14 次工具 · 编辑 3 个文件 · 耗时 6m         │
│ 最新结论: "已定位到锁超时未续期问题，准备跑回归测试..."  │
│ 改动文件 (3): auth.ts, tokenStore.ts, auth.spec.ts       │
│ 我的备忘: [ 跑通后记得顺手清理测试账号... (点击即改) ]   │
│                              [ 置顶 ] [ 归档 ] [ 跳回窗口 ]│
└──────────────────────────────────────────────────────────┘
```

---

## 4. 功能需求清单（分优先级）

### 4.1 P0 — MVP 核心必做

| 模块 | 功能点 | 详细需求描述（v1.1 强化规格） |
| :--- | :--- | :--- |
| **F1. 安全采集与跨环境接入** | 5 大主力 Agent 覆盖 + 开放接口 | 架构统一支持 **Claude Code、Antigravity、Cursor、Codex CLI、Gemini CLI**（区分共用 `~/.gemini/` 目录下的两套配置），并抽象标准 `AgentAdapter` 接口供扩展其他主流 Agent。 |
| | 分 Agent 严格无副作用契约 | **严禁通用盲返 `{}`**：建立分 Agent 事件挂载白名单与精确 `stdout` 契约（例如 **Antigravity 禁用无透传语义的 `PreToolUse`** 以防越权放行命令；拦截一切意外 `stdout` 防止污染 LLM Prompt）。 |
| | JSON + TOML 无损注入与 WSL2 支持 | 支持 JSON 无损合并与 **TOML 保留注释 AST 编辑（`toml_edit`）**；自动扫描 Windows 宿主及已安装 **WSL2 发行版**配置，修改前自动快照备份，支持一键无痕还原。 |
| | `127.0.0.1` 极速回环通信 | `tracka-hook` 无异步运行时单二进制（冷启动 `<5ms`），通过 `127.0.0.1:<动态发现端口>` + 本地 Bearer Token 上报（`25ms` 硬超时 Fail-Open），天然贯通 Windows 原生与 WSL2。 |
| | Push + Pull Watchdog 校准 | 每 5 秒增量观测活跃会话 JSONL 日志变动与宿主/子进程存活状态，自动清理崩溃/强杀遗留的“僵尸运行态”，并将 WSL Linux 路径与 Windows 路径双向归一化。 |
| **F2. 高置信度状态机** | 6 大主状态 + 审批置信度分级 | 支持 `RUNNING`、`WAITING_APPROVAL`、`WAITING_INPUT`、`COMPLETED`、`ERROR`、`STALLED`。**废除粗糙的 `PreToolUse` 5 秒超时弹强提醒**：仅显式 `PermissionRequest`/`Notification` 触发强提醒；无显式事件工具结合**子进程探活**仅做温和胶囊视觉提示，杜绝长命令误报。 |
| | 子代理折叠与瞬时噪音过滤 | 自动识别 `parentConversationId` 与 `SubagentStart/Stop`，将子代理折叠进父会话卡片内计数（不弹独立完成通知）；自动过滤 `-p`/headless 或存活 `<5s` 的一次性脚本调用。 |
| | 同目录多会话自动消歧 | 同一工作区路径同时存在 `>=2` 个活跃会话时，自动附加 `#1 / #2` 序号、Agent 标签与运行环境标签（如 `WSL`）。 |
| **F3. 3 秒上下文快照引擎** | 确定性清洗与三级回退链 | ① **目标回退**：`手动备注标题` > `Agent 原生摘要字段` > `剥离堆栈/代码块/XML标签后的首条自然语言句`；② **进度回退**：有结构化 Checklist（`TodoWrite`/`update_steps`）显示进度条，无则显示 `工具步数 + 改动文件数`；③ **结论提取**：抓取 Agent 最新回复首段摘要（而不仅看用户的“继续”）；④ **敏感脱敏**：展示与落库前自动掩码疑似 Token/Key。 |
| | 手动轻量备忘与置顶 | 支持在任意卡片一键添加/修改个人备忘短句与置顶（Pin）。 |
| **F4. 桌面双窗 HUD 与复合切窗** | 不抢焦点胶囊 + 桌面防坑 | 置顶不抢焦点迷你胶囊；支持贴边半隐、多屏拔插越界自动回主屏、全屏应用自动临时隐藏。 |
| | 三级复合窗口定位器 | 摒弃脆弱的纯 PID 查找，采用 **`应用进程 + 顶层窗口标题工作区匹配` -> `IDE URI 协议 (cursor://)` -> `进程树 HWND`** 三级定位；在 UI 点击主线程内合规执行 `SW_RESTORE + SetForegroundWindow`，并在卡片上明示宿主终端名与目录名辅助多 Tab 识别。 |
| **F5. 智能提醒与自动消警** | 细粒度焦点抑制 | 仅当 **`前台 HWND 匹配` 且 `当前活动窗口标题包含该会话项目特征`** 时才完全静默通知，防止同一终端后台 Tab 漏报；耗时 `<8s` 的极短问答默认不弹完成通知。 |
| | 焦点驻留自动已读（Auto-Ack） | 监听系统级前台窗口切换事件，当用户自行 `Alt+Tab` 切回目标会话窗口并驻留 **`>= 3 秒`**（或发起新输入），自动清除未读状态并取消搁置超时再提醒。 |

### 4.2 P1 — 体验增强（v1.0 完善）
- **更多主流 Agent 生态扩展**：基于 `AgentAdapter` 扩展 OpenCode、Windsurf、Cline / Roo Code、Aider、GitHub Copilot CLI 等。
- **会话时间轴与 30 天历史回溯**：按日期/项目检索历史会话目标、改动文件与结论，辅助站会复盘与断点续做。
- **同仓库多 Agent 任务组（Workspace Group）聚合视图**：将同一项目下前端 Cursor + 后端 Claude Code + 测试 Antigravity 自动归组展示。
- **自定义免打扰日程与会议/投屏自动勿扰**、**macOS 平台原生桥接完整适配**。

### 4.3 P2 — 远期探索（v2.0）
- **跨 Agent 上下文接力（One-Click Handoff Markdown）**：一键导出当前会话“目标 + 已完成步骤 + 改动文件 + 最新结论”交由另一 Agent 接手。
- **个人并发效率与耗时统计洞察**。

---

## 5. 核心状态与分级提醒规则表

| 状态 | 置信度 / 子类 | 颜色标识 | 触发条件 | 默认桌面通知 | 搁置超时再提醒 |
| :--- | :--- | :---: | :--- | :---: | :---: |
| **WAITING_APPROVAL** | **Confirmed（确切）** | 🟠 橙色闪烁 | 显式 `PermissionRequest` / 权限类 `Notification` | **强提醒**（弹窗 + 可选轻提示音） | 是（10 分钟） |
| **WAITING_APPROVAL** | **Suspected（疑似）** | 🟡 浅橙常亮 | 无显式权限事件的 Agent 工具停滞且**无活跃子进程** | **不弹窗**（仅胶囊/卡片温和提示） | 否 |
| **WAITING_INPUT** | Confirmed | 🟡 黄色呼吸 | `ask_question` / 等待输入类 `Notification` | **标准提醒**（弹窗） | 是（15 分钟） |
| **ERROR** | Confirmed | 🔴 红色常亮 | `Stop(ERROR)` / 致命异常中断 | **强提醒**（弹窗） | 是（15 分钟） |
| **COMPLETED** | 未读且轮次 `>=8s` | 🔵 蓝色标记 | `Stop(NO_TOOL_CALL)` / 正常完成（主会话） | **轻提醒**（弹窗） | 可选（20 分钟，焦点驻留 3s 自动取消） |
| **RUNNING** | 含子代理聚合 | 🟢 绿色脉冲 | `SessionStart` / `UserPromptSubmit` / 子进程活跃 | 否 | 否 |
| **STALLED** | Watchdog 判定 | 🟣 紫色提示 | `RUNNING` 态无子进程且 `>5m` 无事件/JSONL 写入 | **轻提醒** | 否 |

---

## 6. 核心数据模型（概要）

```json
{
  "session_id": "claude:a1b2c3d4",
  "parent_session_id": null,
  "active_subagent_count": 1,
  "agent_type": "claude_code | antigravity | cursor | codex_cli | gemini_cli",
  "environment": "windows_native | wsl:Ubuntu",
  "project_name": "my-backend-api",
  "disambiguation_index": 1,
  "workspace_path": "D:/Coding/my-backend-api",
  "git_branch": "feat/oauth",
  "model_name": "claude-sonnet-4-6",
  "status": "WAITING_APPROVAL",
  "approval_confidence": "confirmed",
  "status_reason": "请求执行终端命令: npm test -- auth.spec.ts",
  "turn_started_at": "2026-12-08T20:26:00+08:00",
  "status_changed_at": "2026-12-08T20:30:12+08:00",
  "last_heartbeat_at": "2026-12-08T20:30:12+08:00",
  "host_window": {
    "client_pid": 24812,
    "host_app": "WindowsTerminal.exe",
    "workspace_matcher": "my-backend-api",
    "deep_link_uri": null
  },
  "context_snapshot": {
    "goal": "修复 refresh_token 并发重放导致的 401 退出问题",
    "goal_source": "agent_summary | cleaned_prompt | user_note",
    "current_focus": "运行认证模块集成测试",
    "steps": [
      { "title": "分析现有 refresh_token 并发竞态问题", "status": "done" },
      { "title": "实现分布式锁防重入刷新", "status": "done" },
      { "title": "运行认证模块集成测试", "status": "in_progress" }
    ],
    "tool_call_count": 14,
    "modified_files": ["src/auth.ts", "src/tokenStore.ts", "tests/auth.spec.ts"],
    "last_agent_conclusion": "已定位到锁超时未续期问题，准备跑回归测试验证。",
    "last_tool_call": "Bash: npm test -- auth.spec.ts",
    "user_note": "跑通后记得顺手清理测试账号"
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

## 7. 技术选型与非功能性红线

1. **工程技术栈**：Tauri v2 (Rust) + 零异步运行时 `tracka-hook` 原生二进制 + React 19 / TypeScript / Tailwind CSS + SQLite (WAL, `rusqlite`) + `toml_edit` + `notify` + `windows` crate。
2. **隐私与安全（Local-First & Zero-Override）**：数据 100% 本地存储，默认零外网请求；Hook 严格遵循分 Agent 只读契约，**绝不触碰或覆盖宿主 Agent 的权限审批决策**；敏感凭据自动脱敏。
3. **性能红线**：常驻内存 `< 50 MB`，空闲 CPU `< 1%`，`tracka-hook` 端到端 P99 耗时 `< 20 ms`（硬超时 `25 ms` Fail-Open）。

---

## 8. 交付节奏（架构一次到位，适配器分步合龙）

- **Phase 0（基建与极速通信底座）**：Cargo Workspace + Tauri v2 双窗骨架 + `127.0.0.1` 回环协议 + `<5ms` `tracka-hook` 验证。
- **Phase 1（核心引擎 + 首批 3 类代表性 Agent 贯通）**：SQLite 状态机 + 上下文回退清洗 + Watchdog + **Claude Code / Antigravity / Cursor** 真实联调。
- **Phase 2（双窗 HUD + Win32 复合切窗 + 焦点感知提醒闭环）**：达到个人日常全天候挂机自用标准。
- **Phase 3（补齐 Codex CLI / Gemini CLI + WSL2 跨边界支持）**：完整兑现 MVP 5 大主力 Agent 跨环境一键接入。
- **Phase 4（v1.0 历史回溯、任务组视图、开放社区 Adapter 与 macOS 适配）**。
