<p align="right">
  <a href="./README.md">English</a> · <strong>简体中文</strong> · <a href="./README.ja.md">日本語</a>
</p>

<p align="center">
  <img src="./assets/readme/zh-CN/hero.svg" width="100%" alt="TrackA：多 Agent 桌面会话雷达与 3 秒上下文恢复 HUD，展示零抢焦点悬浮胶囊、高危命令拦截卡片与精准会话跳回卡片。">
</p>

<p align="center">
  <a href="https://github.com/donghao-wu/TrackA/releases"><img src="https://img.shields.io/badge/release-v0.5.1-18181b?style=flat-square&labelColor=0e0f12" alt="发布版本 v0.5.1"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20WSL2-18181b?style=flat-square&labelColor=0e0f12" alt="支持平台：Windows、macOS、WSL2">
  <img src="https://img.shields.io/badge/stack-Tauri%20v2%20%C2%B7%20Rust%20%C2%B7%20React%2019-18181b?style=flat-square&labelColor=0e0f12" alt="技术栈：Tauri v2、Rust、React 19">
  <img src="https://img.shields.io/badge/tests-136%20passing-142a22?style=flat-square&labelColor=0e0f12&color=3da678" alt="136 项工作区测试通过">
  <img src="https://img.shields.io/badge/license-MIT-18181b?style=flat-square&labelColor=0e0f12" alt="MIT 开源协议">
</p>

**TrackA** 是一款本地优先（Local-First）的多 Agent 桌面会话雷达与 **3 秒上下文恢复 HUD**，专为同时驱动多个 AI 编程助手（**Claude Code**、**Antigravity**、**Cursor**、**Codex CLI**、**Gemini CLI** 及自定义 JSON 扩展）的工程师打造。

它不强迫你更换习惯的终端或 IDE，也不引入额外的 worktree 沙箱外壳；而是通过亚 5 毫秒的原生 Rust 生命周期钩子被动观测全局会话，只在真正需要你介入的瞬间安静浮现。

---

## 为什么需要 TrackA？

当你在终端、IDE 与 WSL2 间并发运行 4–8 个 AI 编程会话时，很容易陷入**伪并发**：

- **被遗忘的卡点**：某个 Agent 卡在权限审批、提出澄清问题或早已跑完，而你正在另一个仓库里专注排查，导致它白白空转半小时。
- **高昂的上下文切换成本**：切回一个暂停的窗口时，不得不翻看冗长对话记录和 `git diff`，才能想起目标、已完成步骤、改动文件与下一步动作。
- **切窗不精准**：常规任务栏或窗口切换只能切回 IDE/终端应用本身，无法直达等待你的具体会话或标签页。

TrackA 作为你的**被动式外部工作记忆与注意力路由器**，零抢焦点、零云端绑定，帮你 3 秒接上思路。

---

<p align="center">
  <img src="./assets/readme/zh-CN/capabilities.svg" width="100%" alt="TrackA 四大核心能力：灵动岛与隐身胶囊 HUD、精准会话跳回与快捷回复、本地 Token 账本与实时 Git Diff、默认零外网与安全边界。">
</p>

## 核心能力

### 1. 零抢焦点灵动岛与隐身胶囊 HUD
- **绝不打断输入**：常驻置顶悬浮胶囊（Windows 采用 `WS_EX_NOACTIVATE`，macOS 采用原生 `NSPanel` 全桌面/全屏非激活浮层），与系统托盘 / 菜单栏（`LSUIElement`）无缝协同。
- **高自由度视觉仪表**：提供 **4 种胶囊形态**（经典胶囊、迷你雷达球、侧边磁吸条、macOS 物理刘海包裹灵动岛）、**4 款胶囊形象**（精工雷达、机甲微眼、像素猫、本地自定义图片）、**6 套配色**、**6 套字体** 与 **3 档双窗同步字号**（`Ctrl/⌘ + / - / 0`）。
- **悬停速览与全屏隐身**：鼠标轻触静息胶囊即可速览活跃会话，无需展开主抽屉；全屏运行应用或视频时自动隐藏静息胶囊，仅在出现待审批或异常时临时浮出提醒并自动收隐。
- **清爽的生命周期管理**：完整看板紧贴静息胶囊弹出（`8px` 间距），支持自由缩放、宽屏预设与全屏切换；支持可配置的非活跃会话自动归档（`2h / 6h / 12h / 24h / 关闭`，默认 `12h`）。

### 2. 决策队列、3 秒上下文恢复、精准跳回与快捷回复
- **100% 本地确定性快照与近期对话流**：零外部 LLM 开销即可提取会话标题、目标意图、步骤进度、修改文件、Git 分支、当前卡点、脱敏近期对话片段（`64 KiB` 尾部零拷贝读取）、折叠子代理树与个人内联备忘，全部落盘本地 SQLite（WAL 模式）。
- **聚焦决策队列（`q` 快捷键）**：将所有待审批、待回复与报错会话收敛为逐条单任务队列，配合内联近期对话上下文 3 秒拍板清空卡点。
- **精准跳回目标会话**：在 Windows 上结合 Win32 COM / UI Automation（支持 Windows Terminal 标签页切换及 Electron/IDE 左侧边栏会话消歧与切换后标题二次核验），在 macOS 上结合 `AXUIElement`，一键直达对应会话。
- **往返秒跳全局热键**：随时按下 `Alt+Shift+J` 秒跳至最紧急的待处理窗口；全部处理完毕再按一次，自动弹回刚才的工作窗口（Ping-Pong 往返）。
- **风险分级远程审批与快捷回复**：
  - 具备引号与子 Shell 感知的命令风险词法分类器（`低危 / 中危 / 高危`），高危破坏性命令自动触发猩红警示。
  - 可按需开启 Claude Code `PermissionRequest` 远程审批（55 秒超时自动回退原终端）；默认仅放行低/中危，亦可在设置中按需解锁高危远程确认（桌面端二次点击确认、飞书端原生确认弹窗防误触）。
  - 空闲 CLI 会话优先支持无感后台 `--resume` 续聊；活跃窗口采用前台二次核验后安全粘贴（`Ctrl+V` / `Cmd+V`，绝不盲按回车），并支持自定义 6 条快捷短语。

### 3. 5 小时滚动配额雷达、Token 账本与实时 Git Diff
- **官方实时额度同步与本地 5h 速率雷达**：可选开启 **Codex CLI**（`wham/usage` + 本地日志回退）、**Claude Code**（v2.1.80+ 零外网 `statusLine` 捕获 + OAuth 接口）、**Cursor**（`GetCurrentPeriodUsage` / 系统凭据库 Session Token）与 **Gemini CLI**（`retrieveUserQuota`）官方真实剩余额度与重置倒计时，同时保留本地 5 小时燃烧率雷达（在 **用量** 页与 **胶囊悬停速览** 同步呈现）。
- **跨平台精准 Token 账本**：在独立 **用量（Usage）** 标签页中统一去重核算 Claude Code、Antigravity、Codex CLI 与 Gemini CLI 的输入、输出及缓存命中 Token（支持原生与 WSL2 启动自动 30 天回填）。
- **上下文膨胀预警**：会话上下文达到 `120K / 160K` 阈值时主动提示，支持一键压缩生成高密度接力 Prompt。
- **按需实时 Git Diff 与跨会话视图**：5 秒缓存的 `git diff --numstat` 与未追踪文件统计、40 行密钥脱敏内联 Diff 预览、白名单 IDE 文件深链、跨会话文件修改冲突检测，以及多会话接力 Markdown 与每日/每周研发日报。

### 4. 移动端双向通信（飞书 / Lark 官方长连接 + 个人微信 / Webhook 推送）
- **零公网 IP 飞书 / Lark 双向长连接**：基于官方主动出站 `wss://`（`pbbp2`）长连接协议，无需穿透、无需公网服务器，出厂默认关闭（零外网请求）。
- **6 位 `/bind` 本人身份白名单**：先在桌面端生成 5 分钟有效配对码并在飞书私聊发送 `/bind 6位码` 锁定本人 `open_id`，随后即可在手机端点击交互卡片审批（含高危原生弹窗二次确认）、引用卡片直接回复对应会话，或发送 `/status`、`/tail #N`、`/approve #N`、`/deny #N`、`/reply #N <内容>` 远程掌控全局。
- **个人微信与自定义 HTTPS 轻推送**：支持 **WxPusher**、**Server酱 Turbo** 及内置 SSRF IP 钉扎保护的自定义 HTTPS Webhook 单向提醒；推送策略支持 `实时同步`、手动开启 `仅离桌 AFK`（系统级键鼠空闲检测）与 `仅被动查询`，全部密钥加密存入系统凭据库。

---

<p align="center">
  <img src="./assets/readme/zh-CN/workflow.svg" width="100%" alt="TrackA 零侵入四段式本地架构：原生与 WSL2 Agent 经由亚 5 毫秒 Rust 钩子中继进入 SQLite 记忆引擎，最终驱动零抢焦点桌面 HUD。">
</p>

## 工作原理与模块化架构

TrackA 将极速钩子中继、本地确定性引擎、系统窗口自动化与前端 HUD 清晰解耦为 6 个 Rust Crate 与模块化 React 前端：

```text
TrackA/
├── crates/
│   ├── tracka-protocol/   # 共享钩子协议、状态机模型、离线缓冲队列与安全校验
│   ├── tracka-hook/       # 零 Tokio 单文件原生 Rust 钩子 CLI（<5ms，严格 fail-open）
│   ├── tracka-adapters/   # 内置 Agent 适配器、无损 TOML/JSON 安装器、风险雷达、WSL2 桥接
│   ├── tracka-platform/   # 跨屏几何定位、Win32 UIA / macOS AX 精准切窗与系统凭据库
│   └── tracka-engine/     # 本地摄入服务、状态机、SQLite WAL 存储、Token 账本、Git Diff 与 LLM 引擎
├── src-tauri/             # Tauri v2 桌面壳（命令桥、全局热键、胶囊/抽屉定位、通知与托盘）
└── src/                   # React 19 + TypeScript + Tailwind CSS v4 桌面界面（胶囊、抽屉、用量、设置）
```

---

## 支持的 Agent 与平台矩阵

| Agent | 接入方式 | Windows 原生 | WSL2 Linux | macOS 12+ |
| :--- | :--- | :---: | :---: | :---: |
| **Claude Code** | 生命周期 Hook + 可选低/中危远程审批 + `--resume` | 支持 | 支持 | 支持 |
| **Antigravity** | 生命周期 Hook + 原生会话标题解析 | 支持 | 支持 | 支持 |
| **Cursor** | 生命周期 Hook + UIA / AX 精准会话跳回 | 支持 | 支持 | 支持 |
| **Codex CLI** | 无损 `toml_edit` `notify` 链式挂载 + `--resume` | 支持 | 支持 | 支持 |
| **Gemini CLI** | 生命周期 Hook + `--resume` | 支持 | 支持 | 支持 |
| **OpenCode / Windsurf / Cline / Aider** | 设置页一键开启社区 JSON 预设 | 支持 | 支持 | 支持 |
| **自定义 Agent** | 在 `~/.tracka/adapters/` 放入声明式 `*.json` 并热重载 | 支持 | 支持 | 支持 |

---

## 快速上手

### 方式一：直接下载安装包
前往 **[GitHub Releases](https://github.com/donghao-wu/TrackA/releases)** 下载对应平台的 Windows（`.exe` NSIS / `.msi`）或 macOS（`.dmg`）安装包。

启动 TrackA 后，打开 **接入与设置**（`Ctrl+4` / `⌘+4`），点击检测到的本机或 WSL2 Agent 旁的 **接入** 即可。接入前会自动备份原配置，卸载时无损还原。

### 方式二：从源码构建

**环境要求**：Rust 稳定版工具链（`1.80+`）与 Node.js（`20+` / `22+`）。

#### Windows（PowerShell）
```powershell
# 1. 安装前端依赖
npm install

# 2. 构建零 Tokio 钩子二进制并运行全部 136 项工作区测试
cargo build --release -p tracka-hook
cargo test --workspace

# 3. 在常规桌面终端中以开发模式启动 TrackA HUD
npm run tauri dev

# 4. 打包 Windows 安装包（NSIS / MSI）与绿色便携包
powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
```

#### macOS（Apple Silicon & Intel，macOS 12+）
```bash
# 1. 安装前端依赖
npm install

# 2. 构建零 Tokio 钩子二进制并运行全量工作区测试
cargo build --release -p tracka-hook
cargo test --workspace

# 3. 以开发模式启动 TrackA HUD
npm run tauri dev

# 4. 打包 macOS .app 与 .dmg 安装镜像
./scripts/package_macos.sh
```

> **macOS 权限说明**：TrackA 以轻量菜单栏应用（`LSUIElement`）形态运行并原生支持全屏/多桌面非激活浮层。请在 **系统设置 → 隐私与安全性 → 辅助功能** 中勾选 TrackA（可在「接入与设置」中一键触发），以启用前台窗口标题精准识别、3 秒驻留自动已读与一键切回指定窗口。

---

## 快捷键速查

### 全局快捷键（设置页支持实时重绑）
| 默认快捷键 | 功能 |
| :--- | :--- |
| `Alt+Shift+A` | 在任意桌面位置一键呼出 / 收起主会话抽屉 |
| `Alt+Shift+J` | 秒跳至最紧急待处理窗口；全部处理完毕再按一次自动弹回原工作窗 |
| `Alt+Shift+P` | 免翻找托盘，一键显示 / 隐藏桌面悬浮胶囊 |

### 主抽屉键盘流
| 快捷键 | 功能 |
| :--- | :--- |
| `j` / `k` 或 `↑` / `↓` | 上下移动选中会话 |
| `1` – `9` | 直接跳回对应编号的活跃会话 |
| `Enter` | 跳回当前选中的会话窗口 |
| `Space` | 展开 / 收起会话详情（Git Diff、记忆锚点、快捷回复） |
| `/` | 聚焦搜索与过滤框 |
| `c` | 复制当前会话的脱敏 Markdown 上下文接力摘要 |
| `Ctrl+1..4` / `⌘+1..4` | 快速切换视图（活跃、历史、用量、设置） |
| `Ctrl+=/−/0` / `⌘+=/−/0` | 缩放全局界面字号（胶囊与主抽屉同步生效） |

---

## 隐私与安全边界

TrackA 从底层架构贯彻严格本地优先原则：

| 安全边界 | 工程保障 |
| :--- | :--- |
| **默认零外网** | 出厂默认 **0 外网请求**，智能摘要引擎默认关闭，所有核心追踪与 Token 账本 100% 本地完成。 |
| **可选云端 BYOK** | 强制 `https://`、**SSRF 与 DNS Rebinding IP 钉扎校验**（拦截回环、私网 RFC1918、CGNAT、云元数据、NAT64/6to4/SIIT）、禁用重定向；API Key 加密存入 **Windows 凭据管理器 / macOS 钥匙串**，零明文落盘。 |
| **可选本地 Ollama / CLI** | Ollama 模式强制仅限 `127.0.0.1` / `[::1]` 回环且绝不读取云端 Key；本机 CLI 复用在独立空沙箱目录执行并注入 `TRACKA_INTERNAL=1`，彻底杜绝 Hook 递归。 |
| **全链路密钥脱敏** | 在日志采集、40 行内联 Diff 预览、Markdown 导出及出站 LLM Prompt 边界统一执行密钥与敏感凭据脱敏。 |
| **钩子高可靠设计** | `tracka-hook` 严格 fail-open（`<5ms`）——即便主程序未启动也绝不卡死你的编码 Agent；事件先本地落盘缓冲，按需自动唤醒主程序补吃首条事件。 |

---

## 设计与架构文档

- [可行性与技术架构说明](./docs/feasibility_and_architecture.md)
- [产品需求文档（PRD v0.1）](./docs/PRD.md)
- [PRD 对抗性红队评审](./docs/PRD_adversarial_review.md)
- [详细技术施工方案（v0.1）](./docs/technical_blueprint.md)
- [产品需求文档（PRD v0.2）](./docs/PRD_v0.2.md)
- [详细技术施工方案（v0.2）](./docs/TECHNICAL_BLUEPRINT_v0.2.md)
- [产品需求文档（PRD v0.3）](./docs/PRD_v0.3.md)
- [详细技术施工方案（v0.3）](./docs/TECHNICAL_BLUEPRINT_v0.3.md)

## 开源协议

MIT — 详见 [Cargo.toml](./Cargo.toml)。
