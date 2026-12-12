<p align="right">
  <a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <strong>日本語</strong>
</p>

<p align="center">
  <img src="./assets/readme/ja/hero.svg" width="100%" alt="TrackA：Windows・macOS・WSL2 向けのマルチ Agent デスクトップセッションレーダー＆3秒コンテキスト復帰 HUD。フォーカス非奪取カプセル、高リスク承認ガード、セッション復帰カードを表示。">
</p>

<p align="center">
  <a href="https://github.com/donghao-wu/TrackA/releases"><img src="https://img.shields.io/badge/release-v0.5.1-18181b?style=flat-square&labelColor=0e0f12" alt="リリース v0.5.1"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20WSL2-18181b?style=flat-square&labelColor=0e0f12" alt="対応プラットフォーム：Windows、macOS、WSL2">
  <img src="https://img.shields.io/badge/stack-Tauri%20v2%20%C2%B7%20Rust%20%C2%B7%20React%2019-18181b?style=flat-square&labelColor=0e0f12" alt="技術スタック：Tauri v2、Rust、React 19">
  <img src="https://img.shields.io/badge/tests-136%20passing-142a22?style=flat-square&labelColor=0e0f12&color=3da678" alt="136 テスト通過">
  <img src="https://img.shields.io/badge/license-MIT-18181b?style=flat-square&labelColor=0e0f12" alt="MIT ライセンス">
</p>

**TrackA** は、複数の AI コーディングエージェント（**Claude Code**、**Antigravity**、**Cursor**、**Codex CLI**、**Gemini CLI**、およびカスタム JSON 拡張）を並列稼働させる開発者のための、ローカルファーストなデスクトップセッションレーダー＆**3 秒コンテキスト復帰 HUD** です。

独自のターミナルラッパーや worktree サンドボックスを強制せず、5ms 未満のネイティブ Rust フックで各エージェントを裏側から静かに観測し、対応が必要な瞬間だけをフォーカスを奪わずに提示します。

---

## なぜ TrackA なのか

複数の端末・IDE・WSL2 で 4〜8 個の AI セッションを同時進行すると、**見かけだけの並列化**が起きます。

- **見落とされるブロッカー**: 権限承認プロンプトや確認質問、あるいは早期完了に気づかないまま、30 分以上エージェントが待機状態になる。
- **文脈復帰の摩擦**: 止まっていたタブに戻るたび、長いチャット履歴と `git diff` を読み直して目的・進捗・変更ファイルを思い出す必要がある。
- **大雑把なウィンドウ切替**: 通常のタスク切替ではアプリ本体へ戻るだけで、待機中の正確なセッションやタブまで辿り着けない。

TrackA は **非侵襲な外部ワーキングメモリと注意ルーター** として機能し、クラウド依存なしで 3 秒以内の文脈復帰を実現します。

---

<p align="center">
  <img src="./assets/readme/ja/capabilities.svg" width="100%" alt="TrackA の 4 つのコア機能：ダイナミックアイランドと常駐 HUD、精密タブ復帰とクイック返信、ローカル Token 台帳と即時 Git Diff、ローカルファーストの安全性境界。">
</p>

## 主な機能

### 1. フォーカス非奪取ダイナミックアイランド＆常駐 HUD
- **入力を邪魔しない常駐設計**: 最前面フローティングカプセル（Windows は `WS_EX_NOACTIVATE`、macOS は全操作スペース・フルスクリーン対応のネイティブ `NSPanel`）と、システムトレイ / メニューバー常駐（`LSUIElement`）を両立。
- **緻密な外観カスタマイズ**: **4 形態**（クラシックカプセル、ミニレーダー球、エッジドック、物理ノッチを包む macOS ノッチアイランド）、**4 アバター**（精密レーダー、メカアイ、ピクセル猫、ローカル画像アップロード）、**6 配色**、**6 フォント**、**3 段階の同期文字スケール**（`Ctrl/⌘ + / - / 0`）を搭載。
- **ホバー速覧とフルスクリーンステルス**: 待機カプセルにカーソルを重ねるだけで稼働セッションを即座にプレビュー。フルスクリーン作業中は静かに隠れ、承認待ちやエラー時のみ一時的に浮上して自動収納します。
- **整理されたライフサイクル**: 待機カプセル直近（`8px` 間隔）に吸い付くリサイズ／全画面対応ドロワーと、非アクティブセッションの自動アーカイブ TTL（`2h / 6h / 12h / 24h / オフ`、既定 `12h`）を備えます。

### 2. デシジョンキュー・3 秒コンテキスト復帰・精密タブジャンプ
- **100% ローカルの決定的スナップショット＆直近会話テール**: 外部 LLM 費用ゼロで、セッション名・目標・ステップ進捗・変更ファイル・Git ブランチ・秘匿情報除去済みの直近会話（`64 KiB` 末尾シーク読込）・折りたたみサブエージェントツリー・個人メモを SQLite（WAL）に集約。
- **フォーカス・デシジョンキュー（`q` キー）**: 承認待ち・質問待ち・エラーを 1 件ずつ順番にさばける専用キューを提供。
- **対象セッションへの精密復帰**: Windows では Win32 COM / UI Automation（Windows Terminal タブ切替および Electron/IDE 左サイドバーのセッション識別＋切替後タイトル検証）、macOS では Accessibility（`AXUIElement`）を用いて該当セッションへ直行します。
- **往復ホットキー（Ping-Pong ジャンプ）**: `Alt+Shift+J` で最優先のブロッカーへ即ジャンプ。対応完了後にもう一度押すと、元の作業ウィンドウへ自動で戻ります。
- **リスク判定つきリモート承認＆クイック返信**:
  - クォートやサブシェルを解釈する語彙リスク分類器（`低 / 中 / 高`）で破壊的コマンドを赤色で強調。
  - 任意有効化で Claude Code の `PermissionRequest` をリモート承認可能（55 秒タイムアウトで安全フォールバック）。既定は低・中リスクのみ許可し、設定で高リスクのリモート確認を有効化した場合も二段階確認（デスクトップ二回クリック／Feishu ネイティブ確認モーダル）を強制します。
  - 待機中の CLI セッションは裏側で `--resume` 継続、稼働中ウィンドウは前面ウィンドウ再検証後に安全ペースト（`Ctrl+V` / `Cmd+V`、自動 Enter なし）を実行。定型フレーズは最大 6 件編集可能です。

### 3. 5 時間ローリング配額レーダー・Token 台帳・即時 Git Diff
- **公式リアルタイム配額同期＆ローカル 5h レーダー**：任意有効化で **Codex CLI**・**Claude Code**（v2.1.80+ `statusLine` ゼロ外部通信取得＋OAuth API）・**Cursor**・**Gemini CLI** の公式残量％とリセット残り時間をリアルタイム表示しつつ、ローカル 5 時間バーンレートレーダーも併用可能。
- **複数 Agent 横断の精密 Token 集計**: Claude Code、Antigravity、Codex CLI、Gemini CLI の入力・出力・キャッシュ読込トークンを重複なく正規化集計（Native / WSL2 30 日分バックフィル対応）。
- **コンテキスト膨張アラート＆即時 Git Diff**: `120K / 160K` 警告、5 秒キャッシュの `git diff --numstat`・40 行秘匿除去 Diff プレビュー、IDE ディープリンク、ファイル編集衝突検知、および日報・引き継ぎ Markdown 出力を搭載。

### 4. モバイル双方向ブリッジ（Feishu / Lark WebSocket ＋ 個人 WeChat / Webhook 通知）
- **公開 IP 不要の Feishu / Lark 公式長接続**: アウトバウンド専用 `wss://`（`pbbp2`）プロトコルを採用し、トンネルや公開サーバは一切不要。出荷時は完全オフ（外部通信ゼロ）。
- **6 桁 `/bind` 本人認証**: デスクトップ発行の 6 桁コードで本人の `open_id` を紐付け、インタラクティブカード承認（高リスクはネイティブ確認ダイアログ付き）、カード引用返信、および `/status`・`/tail #N`・`/approve #N`・`/deny #N`・`/reply #N <内容>` コマンドを安全に処理。
- **個人 WeChat ＆ カスタム HTTPS 通知**: **WxPusher**、**ServerChan Turbo**、および SSRF IP ピン留め対応のカスタム HTTPS Webhook に対応。通知ポリシーは `リアルタイム`・手動有効化の `離席時のみ (AFK)`・`手動照会のみ` から選択でき、すべての秘密鍵は OS 資格情報ストアに暗号化保存されます。

---

<p align="center">
  <img src="./assets/readme/ja/workflow.svg" width="100%" alt="TrackA の非侵襲 4 段階ローカルパイプライン：Native・WSL2 Agent から 5ms 未満の Rust フック経由で SQLite エンジンに集約し、ステルス HUD を駆動。">
</p>

## アーキテクチャ概要

TrackA は超軽量フック中継、ローカル状態エンジン、OS ウィンドウ自動化、およびデスクトップ UI を明確に分離したモジュラー構成を採用しています。

```text
TrackA/
├── crates/
│   ├── tracka-protocol/   # 共通フック型、FSM モデル、オフラインスプール＆安全ガード
│   ├── tracka-hook/       # Zero-Tokio 単一 Rust バイナリ中継（<5ms、厳格 fail-open）
│   ├── tracka-adapters/   # 標準アダプタ、無損失 TOML/JSON 導入、リスク分類、WSL2 橋渡し
│   ├── tracka-platform/   # マルチモニタ幾何計算、Win32 UIA / macOS AX 切替、OS 資格情報ストア
│   └── tracka-engine/     # ローカル受信サーバ、FSM、SQLite WAL、Token 台帳、Git Diff、LLM エンジン
├── src-tauri/             # Tauri v2 デスクトップシェル（IPC、ホットキー、カプセル/ドロワー制御、トレイ）
└── src/                   # React 19 + TypeScript + Tailwind CSS v4 HUD（カプセル、ドロワー、集計、設定）
```

---

## 対応エージェント＆プラットフォーム

| Agent | 連携方式 | Windows Native | WSL2 Linux | macOS 12+ |
| :--- | :--- | :---: | :---: | :---: |
| **Claude Code** | ライフサイクル Hook + 任意低/中リスク承認 + `--resume` | 対応 | 対応 | 対応 |
| **Antigravity** | ライフサイクル Hook + ネイティブセッション名解決 | 対応 | 対応 | 対応 |
| **Cursor** | ライフサイクル Hook + UIA / AX 精密セッション復帰 | 対応 | 対応 | 対応 |
| **Codex CLI** | 無損失 `toml_edit` `notify` チェーン + `--resume` | 対応 | 対応 | 対応 |
| **Gemini CLI** | ライフサイクル Hook + `--resume` | 対応 | 対応 | 対応 |
| **OpenCode / Windsurf / Cline / Aider** | 設定画面からワンクリックでコミュニティ JSON プリセット有効化 | 対応 | 対応 | 対応 |
| **カスタム Agent** | `~/.tracka/adapters/` に宣言的 `*.json` を配置しホットリロード | 対応 | 対応 | 対応 |

---

## クイックスタート

### 方法 1 · ビルド済みインストーラ
**[GitHub Releases](https://github.com/donghao-wu/TrackA/releases)** から Windows（`.exe` NSIS / `.msi`）または macOS（`.dmg`）の最新インストーラを入手します。

起動後、**設定（Integrations & Settings）**（`Ctrl+4` / `⌘+4`）を開き、検出されたローカル／WSL2 エージェントの **接続（Connect）** をクリックするだけです。既存設定は自動バックアップされ、解除時に元の状態へ復元されます。

### 方法 2 · ソースからビルド

**前提環境**: Rust stable ツールチェーン（`1.80+`）および Node.js（`20+` / `22+`）。

#### Windows（PowerShell）
```powershell
# 1. フロントエンド依存関係をインストール
npm install

# 2. Zero-Tokio フック CLI をビルドし、全 136 テストを検証
cargo build --release -p tracka-hook
cargo test --workspace

# 3. 通常のデスクトップ端末から開発モードで起動
npm run tauri dev

# 4. Windows インストーラ（NSIS / MSI）＆ポータブル ZIP をパッケージ
powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
```

#### macOS（Apple Silicon & Intel、macOS 12+）
```bash
# 1. フロントエンド依存関係をインストール
npm install

# 2. Zero-Tokio フック CLI をビルドし、全ワークスペーステストを検証
cargo build --release -p tracka-hook
cargo test --workspace

# 3. 開発モードで起動
npm run tauri dev

# 4. macOS .app バンドル＆.dmg インストーラをパッケージ
./scripts/package_macos.sh
```

> **macOS 権限について**: TrackA は軽量なメニューバー常駐アプリ（`LSUIElement`）として動作し、全操作スペース・フルスクリーンでのフォーカス非奪取表示に対応します。**システム設定 → プライバシーとセキュリティ → アクセシビリティ** で TrackA を許可すると（設定画面からワンクリック申請可能）、前面ウィンドウ識別・3 秒自動既読・正確なウィンドウ復帰が有効になります。

---

## キーボードショートカット

### グローバルホットキー（設定画面で即時変更可能）
| 既定ショートカット | 動作 |
| :--- | :--- |
| `Alt+Shift+A` | デスクトップ上のどこからでもメインドロワーを開閉 |
| `Alt+Shift+J` | 最優先ブロッカーへ即時ジャンプ。解消後に再押下で元ウィンドウへ往復復帰 |
| `Alt+Shift+P` | トレイを探さずにフローティングカプセルを表示 / 非表示 |

### ドロワー内ナビゲーション
| ショートカット | 動作 |
| :--- | :--- |
| `j` / `k` または `↑` / `↓` | セッション選択の移動 |
| `1` – `9` | 番号付きアクティブセッションへ直接ジャンプ |
| `Enter` | 選択中セッションのウィンドウへ復帰 |
| `Space` | 詳細カード（Git Diff・メモリ記憶アンカー・クイック返信）の展開 / 折りたたみ |
| `/` | 検索・フィルタ欄へフォーカス |
| `c` | 選択中セッションの秘匿情報除去済み Markdown ハンドオフをコピー |
| `Ctrl+1..4` / `⌘+1..4` | タブ切替（アクティブ、履歴、使用量、設定） |
| `Ctrl+=/−/0` / `⌘+=/−/0` | カプセルとドロワー双方の文字スケールを同期調整 |

---

## プライバシー＆セキュリティ境界

| 境界領域 | 設計上の保証 |
| :--- | :--- |
| **初期状態は外部通信ゼロ** | 工場出荷状態で **外部ネットワーク通信 0**。3 方式 LLM 要約エンジンは既定オフ。 |
| **任意 Cloud BYOK モード** | HTTPS 専用、**SSRF・DNS Rebinding 対策の IP ピン留め検証**（ループバック・RFC1918・CGNAT・IMDS・NAT64/6to4/SIIT を遮断）、リダイレクト無効。API キーは **Windows 資格情報マネージャー / macOS キーチェーン** に暗号化保存され、平文設定ファイルには一切書き込まれません。 |
| **任意 Local Ollama / CLI** | Ollama は `127.0.0.1` / `[::1]` ループバックのみ許可し、クラウド資格情報は読み出しません。ローカル CLI 再利用は空のサンドボックスディレクトリで `TRACKA_INTERNAL=1` を注入してフック再帰を完全遮断します。 |
| **秘匿情報マスキング** | ログ取り込み、40 行 Diff プレビュー、Markdown エクスポート、および外部 LLM 送信境界のすべてでトークンや鍵を自動マスクします。 |
| **フックの非ブロッキング性** | `tracka-hook` は厳格な fail-open（`<5ms`）設計。本体が未起動でもコーディングエージェントを止めず、イベントをローカル保持して必要時に自動起動します。 |

---

## ドキュメント

- [Feasibility & Technical Architecture](./docs/feasibility_and_architecture.md)
- [Product Requirements Document (PRD v0.1)](./docs/PRD.md)
- [PRD Adversarial Review (Red-Team Audit)](./docs/PRD_adversarial_review.md)
- [Detailed Technical Blueprint (v0.1)](./docs/technical_blueprint.md)
- [Product Requirements Document (PRD v0.2)](./docs/PRD_v0.2.md)
- [Detailed Technical Blueprint (v0.2)](./docs/TECHNICAL_BLUEPRINT_v0.2.md)
- [Product Requirements Document (PRD v0.3)](./docs/PRD_v0.3.md)
- [Detailed Technical Blueprint (v0.3)](./docs/TECHNICAL_BLUEPRINT_v0.3.md)

## ライセンス

MIT — 詳細は [Cargo.toml](./Cargo.toml) を参照してください。
