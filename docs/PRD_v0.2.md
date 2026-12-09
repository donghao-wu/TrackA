# TrackA 产品需求文档（PRD v0.2 — 主动生产力中枢版）

**产品名称**：TrackA  
**产品定位**：面向多 Agent 并行开发者的极简桌面**态势控制舱**、**3 秒记忆恢复中枢**与**本地 AI 研发效能遥测仪**  
**版本跨度**：`v0.1.0`（被动会话状态雷达） → `v0.2.0`（主动生产力效率工具）  
**目标平台**：Windows 11/10（原生 + WSL2 跨子系统）& macOS  
**视觉与交互铁律**：极简灰阶 + 人文宋体默认（内置 6 配色 × 6 本地离线中英字体）、全量官方 Agent 矢量品牌 Logo、**严格 0 Emoji**、**蓝色 = 进行中 / 绿色 = 已完成 / 琥珀 = 待处理 / 猩红 = 异常**、动态变形低存在感胶囊。

---

## 1. 版本演进背景与 v0.2 核心目标

### 1.1 从「看见状态」到「倍增效率」的痛点跃迁
`v0.1.0` 解决了多开 Claude Code、Antigravity、Cursor、Codex CLI、Gemini CLI 时「漏看审批、找不到窗口」的基础问题。但在真实高强度并行开发中，仍有 5 个高频效率损耗点：

1. **看见了字，却想不起前因后果**：首条原始输入常为碎片指令（如 `"做吧"`、`"修一下"` 或粘贴报错堆栈），切回会话时仍需翻聊天记录才能找回「主线目标、当前进展、下一步该干嘛」。
2. **多平台 Token 消耗与上下文水位失控**：同时在多个终端与 WSL2 里跑不同模型，既不知道今天各平台/各项目烧了多少 Token，也不知道哪个长会话上下文已膨胀到 `150K+`（变慢、降智、昂贵）急需切新窗口接力。
3. **重度依赖鼠标与系统托盘**：缺少「不碰鼠标一键切去最紧急待处理窗口」的全局快捷键；胶囊关闭后需钻进系统托盘翻找；抽屉打开后缺少纯键盘流导航。
4. **多开审批疲劳导致手滑放行高危命令**：并行批复多个终端 `Bash` 请求时，容易把夹在复合命令里的 `rm -rf`、`git reset --hard`、`git push -f` 当成普通测试命令误放行。
5. **验收缺少代码改动体感与每日产出沉淀**：只看改动文件名不知道改了 3 行还是 500 行；一天多线作战结束，缺少一键汇总今日跨 Agent 研发产出的复盘清单。

### 1.2 v0.2 核心成功指标
- **记忆唤醒耗时**：切回搁置 30 分钟以上的并行会话，看懂「意图 / 进展 / 下一步」的时间 **≤ 3 秒**。
- **零鼠标响应闭环**：从感知阻塞提醒到跳转目标窗口批复完毕再切回原工作的全流程 **0 次鼠标点击**（纯快捷键闭环）。
- **遥测准确度与零侵入**：主力 4 大落盘 Agent（Claude Code / Antigravity / Codex CLI / Gemini CLI，含 WSL2）Token 统计与本地官方账单字段 **100% 精确一致**，0 网页爬虫、0 Admin Key 依赖。
- **轻量与安全红线保持不变**：安装包体积 **< 5 MB**，常驻内存 **< 55 MB**，`tracka-hook` P99 **< 20 ms**，所有云端 LLM 能力 **100% 显式 Opt-In 且先脱敏后出境**。

---

## 2. 核心功能模块详细规格

### M0. 三层零感启动闭环（已在 Phase 6 完成落地，随 v0.2 正式发布）
1. **单实例原生安装包**：Windows 用户级 NSIS 安装包（`< 3 MB`，免管理员 UAC）与 macOS `.dmg`；内置单实例锁（用户重复双击桌面/开始菜单图标直接唤出抽屉；后台唤醒撞车静默合并），启动自动热更新 `~/.tracka/bin/tracka-hook`。
2. **开机静默自启 + 空闲隐身**：开启后以 `--autostart` 随系统登录静默驻留托盘，无活跃 AI 会话时桌面 0 胶囊；首个会话激活时以 `SW_SHOWNOACTIVATE` 无焦点浮出。
3. **Agent 按需唤醒 + Spool 零丢包**：平时 0 后台进程；任一已接入 Agent（含 WSL2 内）发出首条事件时，`tracka-hook` 先将事件原子写入 `~/.tracka/spool/`（上限 32 条）再后台无窗口拉起主程序，主程序启动即回放清空 `spool`，并受可执行文件名白名单、禁 UNC 校验、`wake.lock` 防并发风暴及托盘主动退出 `60s` 冷却期保护。

---

### M1. LLM 智能记忆锚点与深度接力压缩引擎（Memory Anchor & Smart Handoff）

1. **结构化「三行记忆锚点」**（展开卡片顶部展示，每行 `≤ 38` 字，零寒暄）：
   - **`意图` (Why)**：跨多轮对话还原该会话正在解决的真实工程目标；
   - **`进展` (Now)**：已完成的核心改动与当前所处阶段/阻塞点；
   - **`下一步` (Next)**：开发者切回窗口后应立即执行的第一个动作。
   - 未启用 LLM 时无缝降级至现有确定性清洗快照。
2. **上下文接力压缩包（Smart Handoff Prompt）**：
   - 点击 `复制摘要` 或上下文超限时的 `压缩开新会话`，一键提炼「最终目标 + 已锁定约束/避坑结论 + 已改动文件职责 + 未完成步骤与首条建议指令」。
3. **三源可插拔模型架构（严格 Opt-In）**：
   - **模式 A（云端轻量 API BYOK）**：支持 OpenAI / Anthropic / Gemini 兼容接口；API Key 强制存入系统凭据库（Windows Credential Locker / macOS Keychain），出境前强制过 `scrub_secrets()` 脱敏。
   - **模式 B（本地离线 Ollama / LM Studio）**：仅允许 `127.0.0.1` / `localhost` 回环端点，0 费用不出本机。
   - **模式 C（复用本机已登录 CLI）**：调用 `claude -p` / `gemini` 非交互子进程，强制注入 `TRACKA_INTERNAL=1` 使 `tracka-hook` 瞬时跳过，彻底杜绝递归唤醒死循环。
4. **节流与缓存**：仅在 `Stop/Completed`、进入 `WAITING_APPROVAL/INPUT` 或手动触发时异步执行，按 `(session_id, tool_call_count, status)` 哈希缓存进 SQLite。

---

### M2. 跨平台每日 Token 遥测与上下文膨胀预警（Token & Context Telemetry）

1. **本地官方日志增量精确解析（0 爬虫 · 0 Admin Key）**：
   - **Claude Code**（Win + WSL2 `~/.claude/projects/**/*.jsonl`）：`input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`, `model`。
   - **Antigravity**（`brain/*/.system_generated/logs/transcript.jsonl`）：`input_tokens`, `cache_read_tokens`, `output_tokens`, `model`。
   - **Codex CLI**（Win + WSL2 `~/.codex/sessions/**/*.jsonl`）：`input_tokens`, `cached_input_tokens`, `output_tokens`, `reasoning_output_tokens`, `model`（相邻快照差分）。
   - **Gemini CLI**（Win + WSL2 `~/.gemini/tmp/*/chats/session-*.json`）：`tokens.input / output / cached / thoughts`, `model`。
   - **Cursor / 自定义**：无落盘精确字段时采用字符启发式估算并标注 `~`。
2. **新增第 4 标签页 `用量`（`活跃 | 历史 | 用量 | 接入`）**：
   - 支持 `今日 / 7 天 / 30 天` 切换，展示总 Token、**缓存命中率（Cache Hit %）**、**等效 API 成本参考值**（内置模型单价表，支持 `~/.tracka/pricing.json` 覆盖），以及 **按 Agent 分布** 与 **按项目仓库归因排行**。
3. **单会话上下文膨胀预警**：
   - 追踪会话最新单轮上下文水位（`input + cache_read + cache_write`），超过 `120K / 160K`（可配）时标记 `164K ctx` 并联动 M1 一键压缩开新会话。

---

### M3. 自定义全局热键、免托盘召回与纯键盘流（Raycast-Grade Keyboard Flow）

1. **三大可自定义全局热键**（支持设置页按键录制、冲突检测、即时生效）：
   - `Alt + Shift + A`（默认）：呼出 / 收起主抽屉（抽屉顶栏同步提供「胶囊显隐切换图标」免托盘召回）；
   - `Alt + Shift + J`（默认 · **Instant Jump**）：不弹抽屉直接秒跳当前最紧急待处理窗口（若已在该窗口前景则支持 Ping-Pong 切回原工作窗口）；
   - `Alt + Shift + P`（默认）：一键显示 / 隐藏桌面悬浮胶囊。
2. **抽屉内纯键盘导航**：
   - `↑/↓`（或 `j/k`）移动高亮行、`Enter` 跳回窗口、`Space` 展开/收起详情、`1~9` 直跳第 N 条会话、`c` 复制摘要、`/` 聚焦搜索、`Ctrl+1..4` 切标签页。

---

### M4. 待审批命令「风险雷达分级」（Approval Command Risk Radar）

- `<0.5ms` 本地确定性词法分析，自动拆解 `;`、`&&`、`||`、`|`、`$()`、`bash -c`、`pwsh -Command`、`wsl --` 复合子命令并取最高风险等级：
  - **`只读`**（低风险）：只读查询、编译检查、单元测试指令；
  - **`变更`**（中风险）：常规安装、构建、本地提交；
  - **`高危`**（高风险，猩红高亮标 + 强通知前缀）：递归强删（`rm -rf` / `Remove-Item -Recurse -Force`）、Git 历史破坏（`reset --hard` / `clean -f` / `push -f`）、高危 SQL（`DROP` / `TRUNCATE`）、远程脚本管道直执（`curl | sh` / `iwr | iex`）等。

---

### M5. 工作区实时 Git Diff 快照与一键 IDE 跳转（Live Git Diff & File Deep-Link）

- 展开详情时按需异步执行 `git diff --numstat HEAD`（兼容本机与 WSL2 路径，`CREATE_NO_WINDOW` + `400ms` 超时 + `5s` 缓存）；
- 展示总增删行数（`+142 -38`）及单文件增删行数，支持抽屉内联 `40` 行脱敏 Diff 速览，以及点击文件芯片安全唤起 `cursor://` / `vscode://` 直达对应文件。

---

### M6. 一键「今日 AI 研发复盘日报」导出（Daily AI Engineering Standup Digest）

- 在 `历史` 与 `用量` 页提供 `导出日报`（今日 / 昨日 / 近 7 天），自动按项目归组汇总完成目标、分支、改动文件数与 Token 消耗；未启用 LLM 时 0ms 离线结构化导出，已启用 LLM 时支持合并碎片会话提炼站会/周报交付要点。

---

## 3. 分阶段交付路线图

- **Phase 6（已完成）**：三层零感启动闭环（单实例 `<3MB` 安装包、开机静默自启空闲隐身、`tracka-hook` 按需唤醒 + `spool` 回放 + 退出 60s 冷却）。
- **Phase 7**：自定义三热键（含 `Alt+Shift+J` 秒跳与往返）+ 免托盘召回 + 抽屉纯键盘流 + 审批命令三级风险雷达。
- **Phase 8**：跨平台（含 WSL2）4 大主力日志精确增量 Token 账本 + 第 4 标签页 `用量` + 单会话上下文膨胀预警。
- **Phase 9**：工作区实时 `git diff --numstat` 行数统计 + 内联 40 行脱敏 Diff 预览 + 点击文件芯片唤起 IDE。
- **Phase 10**：三源 LLM 记忆锚点（系统凭据库密钥 / 本地 Ollama / CLI 复用防死循环）+ `>140K` 一键压缩接力 + 今日 AI 研发日报导出 + Bug Hunter 终审发版 `v0.2.0`。
