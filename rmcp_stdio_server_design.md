# RMCP による STDIO MCP サーバー設計書（Codex CLI 向け）

> 状態: 提案版（Draft） / 対象: Windows をメインターゲットにしたゲーム開発（WSL からの利用を含む）  
> 言語/実装: Rust（RMCP: modelcontextprotocol/rust-sdk） / トランスポート: STDIO / Codex CLI 互換

---

## 1. 目的と要件

### 1.1 目的
- Codex CLI から **rust-analyzer** の機能（定義ジャンプ、参照取得、補完、シンボル探索など）を間接利用し、ゲームの Rust コードベースに対する解析を安定化させる。
- Codex CLI で自走（自動実行・再試行・エラー報告）できる **MCP サーバー** を **STDIO** トランスポートで提供する。

### 1.2 重要要件
- **RMCP** を使用して MCP サーバーを実装する（Rust）。
- **STDIO** トランスポートで Codex CLI と接続できること。
- **WSL 上の Codex** から **Windows 側の rust-analyzer** を実行可能であること（同一環境内実行も可能）。
- リポジトリ **ルートの `rust-toolchain.toml`** を尊重し、**そこに指定された toolchain の `rust-analyzer`** を起動すること（nightly を含む）。
- 大規模ワークスペース（複数 crate、ビルドスクリプト、生成物）での動作を念頭に、**プロセス監視・再起動・診断ログ**を備えること。
- **MVP の MCP ツールは `definition`・`references`・`hover` の 3 つ**。これらが安定して動作することを最優先とし、以降の拡張は段階的に実施する。

---

## 2. 運用前提と環境

- **Windows 11 + WSL2 (Ubuntu 24.04 例)**  
  - Codex CLI: WSL 内で実行  
  - ゲームソース: Windows か WSL いずれにも配置可（両対応設計）
- **Rust**: nightly を主に使用。**`rust-toolchain.toml`** をワークスペースルートに配置
- **rust-analyzer**: `rustup component add rust-analyzer --toolchain <channel>` で各 toolchain に導入
- **RMCP**: `modelcontextprotocol/rust-sdk`（Rust 実装）を採用

### 2.1 参考実装の調査結果（2025年時点）

- [terhechte/cursor-rust-tools](https://github.com/terhechte/cursor-rust-tools): MCP から rust-analyzer を操作し、ドキュメント生成や cargo コマンドまで提供。UI 設定やプロジェクト登録機構を持つが、Codex CLI とは統合前提が異なり、WSL/Windows クロス起動は未対応。
- [EmilLindfors/language-server-mcp-rs](https://github.com/EmilLindfors/language-server-mcp-rs): `rmcp` クレートを用いたシンプルな構成。`hover`・`goto_definition`・`find_references` など LSP 主要コマンドを単一 rust-analyzer セッションから提供し、`textDocument/didOpen` のキャッシュや同期初期化など実用的な実装が揃っている。
- [dexwritescode/rust-mcp](https://github.com/dexwritescode/rust-mcp): 豊富な MCP ツールを列挙しているが、多くはスタブ状態。`RUST_ANALYZER_PATH` でバイナリ指定、単一セッションで LSP 要求を処理する設計は参考になる。

**設計への反映ポイント**
- LSP セッションは 1 プロセス共有 + ドキュメントオープンキャッシュ方式が一般的で、起動時に `initialize` を完了させてからツールを受け付ける構成が多い。
- 環境設定は「パス指定（環境変数）」か「ワークスペースルート引数」のどちらかを要求する実装が多いが、`rust-toolchain.toml` 読み取りとクロス OS 対応は未整備。ここを本プロジェクトの差別化ポイントとする。
- LSP 応答のラップやエラー処理は MCP 側でメッセージ化し、ユーザーに再試行や設定変更を促す文面を返している。
---

## 3. 全体アーキテクチャ

```
Codex CLI (WSL) ──(STDIO/JSON-RPC over MCP)──> RMCP Server (WSLプロセス)
                                                  │
                                                  ├─(A) rustup run <channel> rust-analyzer (WSL内) ──┐
                                                  │                                                   │ 単一 LSP セッション
                                                  └─(B) Windows 側 rust-analyzer.exe を起動 ────────┘
                                                      （\\wsl$ 経由 or /mnt/c/ 経由 / PowerShell 経由）
```

- 既定は (A) WSL 内の toolchain を用いる。  
- (B) を選ぶ場合は **パス翻訳・環境変数・権限**に注意し、起動ヘルパーを挟む。
- **MCP サーバーは rust-analyzer と 1:1 で常駐接続し、`textDocument/didOpen` 通知をキャッシュ**して低レイテンシで LSP ツール呼び出しに応じる。
- MCP 側は STDIO で Codex CLI からのリクエストを受け、LSP リクエストに橋渡しした結果を JSON 化して返す。

---

## 4. コンポーネント設計

### 4.1 RMCP サーバー構成（`mcp-rust-tools` 想定）
- **Transport**: STDIO（Codex CLI 要件）。
- **ServerCore**: `rmcp::ServerHandler` を実装し、初期化時に AnalyzerSession を起動。
  - MCP ツール定義（MVP）  
    - `ra.definition`：定義ジャンプ  
    - `ra.references`：参照検索  
    - `ra.hover`：ホバー情報  
  - ユーティリティ  
    - `workspace_resolve_path`：WSL ↔ Windows パス変換  
    - `ra_control_reload`：rust-analyzer 再起動（将来の復旧手段として設計に残す）
- **RequestRouter**: ツール毎にパラメータバリデーション → LSP リクエスト発行 → 結果整形を行うレイヤー。
- **起動戦略**: `ExecutionEnvironment`（WSL / Windows）と `LaunchStrategy`（`rustup` 経由 / 直接コマンド）の 2 軸で構成する。環境は `Auto` 判定で WSL 上実行なら WSL、純 Windows 実行なら Windows を採用する。`LaunchStrategy::Rustup` を既定とし、`rustup run <channel> rust-analyzer(.exe)` を構築する。`components` に `rust-analyzer` が無い場合は起動前チェックでエラーを返し、対処方法を提示する。

### 4.2 起動設定（環境・戦略）
- **環境判定**: `AnalyzerConfig::from_env(workspace_root)` が起動時に `MCP_RUST_TOOLS_RA_ENV` を読み取り、`"wsl"` / `"windows"` を明示指定できる。未設定または `"auto"` の場合はプロセスが WSL 上かどうかを判定し、WSL であれば WSL 環境、そうでなければ Windows 環境を採用する。
- **起動戦略**: `MCP_RUST_TOOLS_RA_STRATEGY` で `"rustup"` / `"direct"` を選択する。既定は `"rustup"` で、`MCP_RUST_TOOLS_RUSTUP_PATH`（未指定時は `rustup` もしくは `rustup.exe`）を用いて `rustup run <channel> rust-analyzer(.exe)` を構築する。`"direct"` を選ぶ場合は `MCP_RUST_TOOLS_DIRECT_PATH` に起動したいコマンド（モック LSP など）を必ず指定する。
- **責務分担**: `ExecutionEnvironment` は `/mnt/<drive>` ⇔ `D:\` のパス変換や `rust-analyzer.exe` の拡張子切替を担当し、`LaunchStrategy` は `rustup` 経由実行か直接実行かを切り替える。`LaunchStrategy::Direct` では toolchain の channel 参照を行わず、指定コマンドをそのまま起動する。
- **バリデーション**: `AnalyzerConfig::validate` は環境変数から得た設定を検証し、存在しないパスや実行権限不足を事前に検出する。`rustup` 戦略では `rust-toolchain.toml` の `components` に `rust-analyzer` が含まれていることを確認し、欠如時はエラーとする。

### 4.3 rust-analyzer サブプロセス管理
- **起動**: tokio の `Command` で `stdin/stdout` をパイプ接続。Windows 実行モードでは PowerShell 経由起動に切替。  
- **初期化フロー**: 起動直後に `initialize` → `initialized` → 必要な文書の `didOpen`/`didChange` を同期的に完了させ、MCP ツール実行前に `AnalyzerSession::wait_ready()` を通過させる。
- **ドキュメントキャッシュ**: LSP 仕様上 `didOpen` → `didClose` がペアになることに注意し、`HashSet` でオープンドキュメントを追跡し重複通知を避ける。
- **ヘルスチェック**: `initialize` 応答、既定タイムアウト内の `responses` 受信をもって成功判定。通知が途切れた場合は子プロセス状態確認を行い、異常時に再起動。
- **再起動ポリシー**: 異常終了・ハング時は **指数バックオフ**で再起動。連続失敗は上限回数を設定し、MCP エラーで Codex に報告する。
- **ログ**: 起動コマンド・toolchain・バージョン・作業ディレクトリ・stderr を構造化ログとして出力（WSL/Windows いずれのモードでも共通）。

### 4.4 WSL ⇄ Windows ブリッジ（オプション B）
- **起動ヘルパー**（例: `ra-launcher.ps1`）：Windows 側で `rustup run <channel> rust-analyzer` を起動し、**標準入出力を WSL に転送**。  
- **WSL からの実行**: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File <mnt-path-to>/ra-launcher.ps1 --channel <channel> --workspace <path>`  
- **パス変換**: `C:\path\to\repo` ⇄ `/mnt/c/path/to/repo` を双方向に変換するユーティリティを MCP ツールとして提供。
- **環境セットアップ**: `RUSTUP_HOME`・`CARGO_HOME` を Windows 側 toolchain に合わせて PowerShell スクリプト内で設定。`rust-toolchain.toml` チャンネルを引数で渡し、WSL からの起動時に整合性を確保する。

### 4.5 AnalyzerSession API（内部設計）
- `AnalyzerSession::start(config) -> Result<Self>`：toolchain 解決 → rust-analyzer 起動 → `initialize` 完了までを同期的に実施。
- `AnalyzerSession::request(method, params) -> Result<Value>`：JSON-RPC メッセージを生成し、`Content-Length` ヘッダー付きで送信。応答読み込みは `expected_id` でフィルタ。
- `AnalyzerSession::ensure_document(uri, path)`：`didOpen`・`didChange` を送信し、開いたファイルをキャッシュ。`language-server-mcp-rs` の実装を参考に、`HashSet` 管理を導入。
- `AnalyzerSession::reload()`：rust-analyzer プロセスの安全な再起動を提供。再起動後は既存キャッシュをリプレイ。
- `AnalyzerSession::shutdown()`：`shutdown` → `exit` を送信し、プロセスを明示的に終了。

---

## 5. 設定（MCP 側 JSON 例）

`mcp-rust-tools` の設定は MVP では環境変数を中心に行い、将来的に MCP ツールで変更できる余地を残す。主要な環境変数は次のとおり。

| 変数名 | 既定値 | 意味 |
| --- | --- | --- |
| `MCP_RUST_TOOLS_RA_ENV` | `auto` | `wsl` / `windows` を明示指定。`auto` はプロセスが WSL 上で動いているかを判定して切替える。 |
| `MCP_RUST_TOOLS_RA_STRATEGY` | `rustup` | `rustup` 経由で起動するか、`direct` で任意コマンドを実行するかを選択。 |
| `MCP_RUST_TOOLS_RUSTUP_PATH` | `rustup` または `rustup.exe` | `rustup` 戦略時に使用する実行ファイル。フルパス指定も可能。 |
| `MCP_RUST_TOOLS_DIRECT_PATH` | なし | `direct` 戦略時に実行するコマンド。モック LSP などテスト用途で使用。 |

上記に加えて、ワークスペースルートや追加設定を TOML で補助することも可能だが、既定では発見した `rust-toolchain.toml` を尊重する運用とする。

---

## 6. `rust-toolchain.toml` 連携（nightly 対応）

1. **検出**: `detect_from`（既定はワークスペースルート）から `rust-toolchain.toml` を探索して読み取る。  
2. **チャンネル決定**: `toolchain.channel` を優先。未設定なら `rust-toolchain.toml` の `channel` を採用。  
3. **コンポーネント検証**: `components` に `rust-analyzer` が含まれているか確認。なければ起動前に明確なエラーを返す。  
4. **起動コマンド**: 既定 `rustup run <channel> rust-analyzer` 。  
5. **バージョン出力**: 起動直後に `--version` を実行してログに記録。

> 補足: `rust-toolchain.toml` で `components = ["rust-analyzer", "clippy"]` のように指定しておくと、指定ツールチェーンにバンドルされた `rust-analyzer` を利用できます（一般的な運用知見）。

---

## 7. MCP ツール定義（MVP）

### 7.1 `ra.definition`
- **目的**: 指定位置（ファイル + 行・列）から定義先ロケーションを取得する。  
- **引数**:
  - `uri: string`（`file://` またはパス文字列。WSL/Windows に応じて変換）
  - `line: number`, `character: number`（いずれも 1 始まりで受け取り、内部で LSP 仕様に合わせて 0 始まりへ正規化）
- **戻り値**: `{ uri, range: { start: {line, character}, end: {...} } }[]`
- **補足**: 複数候補が返る場合は Codex で選択できるよう、順位付け情報（`is_primary` フラグ）を付加することを検討。

### 7.2 `ra.references`
- **目的**: シンボルの参照箇所を列挙する。  
- **引数**: `uri`, `line`, `character`, `include_declaration?: bool`（既定 `true`。`line` と `character` は 1 始まりとして受け付け、内部で 0 始まりへ変換）  
- **戻り値**: 参照ロケーション配列。多数発生時に備え、最大件数（例: 512 件）を設定し、超過時は注記を返す。
- **補足**: Codex での後段処理を容易にするため、同一ファイル内はまとめて返す（ファイル→行リスト構造）。

### 7.3 `ra.hover`
- **目的**: 型情報・ドキュメント抜粋を取得する。  
- **引数**: `uri`, `line`, `character`（1 始まり入力を受け、0 始まりへ正規化）  
- **戻り値**: `Markdown` または `PlainText` セクション。LSP の `Hover` 構造を MCP 上の `Content::markdown` 等に変換。
- **補足**: 表示長が大きい場合は先頭数百文字のサマリと全文 URL（`file://`）を別コンテンツとして返す。

### 7.4 `workspace_resolve_path`
- **目的**: `/mnt/c/...` ⇄ `C:\...` 変換。Codex のファイル操作と rust-analyzer の LSP 期待値を同期。
- **引数**: `input: string`, `direction?: "auto"|"to_windows"|"to_wsl"`  
- **戻り値**: 変換後文字列。変換不可の場合は理由（例: 未知ドライブ）をメッセージ化して返す。

### 7.5 `ra_control_reload`
- **目的**: rust-analyzer セッションを手動で再起動する。異常時の復旧コマンドとして提供。
- **引数**: なし（内部状態を初期化し、`didOpen` キャッシュを再送信）。
- **戻り値**: 再起動結果メッセージ（成功時はバージョン情報を含める）。

---

## 8. 実装スケルトン（RMCP）

```rust
use rmcp::{
    handler::server::router::tool::ToolRouter,
    model::*,
    tool, tool_handler, tool_router,
    transport::stdio,
    ErrorData as McpError, ServiceExt,
};
use tokio::{io, process::Command};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct Server {
    tool_router: ToolRouter<Self>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    workspace_root: PathBuf,
    channel: String, // e.g. nightly-2025-10-01
}

#[tool_router]
impl Server {
    fn new(state: State) -> Self {
        Self { tool_router: Self::tool_router(), state: Arc::new(Mutex::new(state)) }
    }

    // 例: 定義ジャンプ
    #[tool(description = "Go to definition")]
    async fn definition(&self, uri: String, line: u32, character: u32)
        -> Result<CallToolResult, McpError>
    {
        // 1) LSP: initialize → textDocument/definition を rust-analyzer に転送
        // 2) パス解決（WSL/Windows）
        // 3) 結果整形
        Ok(CallToolResult::success(vec![Content::text(\"TODO: impl\")]))

    }

    // 例: パス変換
    #[tool(description = \"Convert path between WSL and Windows\") ]
    async fn resolve_path(&self, path: String)
        -> Result<CallToolResult, McpError>
    {
        // 変換ロジックを実装して返す
        Ok(CallToolResult::success(vec![Content::text(path)]))
    }
}

#[tool_handler]
impl rmcp::ServerHandler for Server {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            instructions: Some(\"rust-analyzer bridge server\".into()),
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            ..Default::default()
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1) rust-toolchain.toml 読み込み → channel 決定
    // 2) rustup / launcher 経由で rust-analyzer 子プロセス起動（LSP）
    // 3) MCP サーバーを STDIO で開始
    let server = Server::new(State::default());
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
```

> 備考: LSP と MCP のメッセージ変換層は分離して実装（ra/LspClient、mcp/ToolFacade など）。

---

## 9. 異常系と運用

- **起動失敗**: toolchain 未検出 / `rust-analyzer` コンポーネント無し / 起動タイムアウト → エラーコードと対処法を返す。
- **ハング**: LSP リクエストのタイムアウトで再起動（バックオフ）。未保存の変更は Codex 側のバッファを優先。
- **大規模ワークスペース**: `rust-project.json` 生成オプション、`proc-macro` の有効化/無効化切替、`cargo check` の並列度調整を exposed 設定にする。
- **監視**: Prometheus 互換のメトリクス出力（任意）、構造化ログ（JSON）で保守容易性を確保。

---

## 10. セキュリティ/権限

- Windows 側実行時は PowerShell スクリプトの実行ポリシー、PATH/`RUSTUP_HOME`/`CARGO_HOME` を明示。
- ワークスペース外のファイル操作は原則禁止。必要な場合のみ `allowlist` で許可。

---

## 11. 導入手順（最短）

1) **依存追加**（例）  
```toml
[dependencies]
rmcp = { git = \"https://github.com/modelcontextprotocol/rust-sdk\", features=[\"server\",\"transport-io\",\"transport-child-process\",\"macros\"] }
tokio = { version = \"1\", features=[\"rt-multi-thread\",\"macros\",\"process\"] }
serde = { version = \"1\", features=[\"derive\"] }
serde_json = \"1\"
```

2) **ビルド & 配置**  
- `cargo build --release` → 生成バイナリ `mcp-rust-tools` を Codex CLI の MCP 定義で登録（STDIO）。

3) **rust-analyzer 準備**  
- `rustup toolchain install <channel>`  
- `rustup component add rust-analyzer --toolchain <channel>`  
- `rust-toolchain.toml` に `channel` と `components=[\"rust-analyzer\"]` を記述推奨。

4) **Codex CLI 側設定**（例）  
- MCP エンドポイントに `mcp-rust-tools`（stdio 実行コマンド）を登録。  
- ワークスペースパスと launcher モード（wsl/windows）を渡す。

---

## 12. 今後の拡張

- `completion` や `workspaceSymbols` など追加 LSP ツールの段階的公開（MVP ツールの安定化後）。
- `proc-macro` サンドボックス。  
- キャッシュ層（シンボル・参照の二次インデックス）。  
- `cargo check` / `clippy` / `rustfmt` などビルド系ツールの MCP 連携。  
- `mcp-proxy`/`mcp-remote` 互換のブリッジ作成（SSE⇄STDIO）。

## 13. テスト方針（MVP）

- **ユニットテスト**: `AnalyzerSession` のメッセージ生成・レスポンスパース、パス変換ユーティリティなどを Fokus とする。rust-analyzer を直接起動せず、スタブプロセス（テスト用 JSON スクリプト）で検証する。
- **Example**: `examples/minimal.rs` を用意し、実ワークスペースに対して `definition`/`references`/`hover` を呼び出すワークフローをドキュメント化。
- **手動検証**: Windows rust-analyzer 経由のクロス実行は自動化が難しいため、手順書（README or docs）で確認方法を記録する。
- **CI**: Linux 上でのユニットテスト・`cargo fmt`・`cargo clippy -- -D warnings` を必須化。Windows 経由テストは任意のジョブとして追加を検討。

---

## 付録 A: `rust-toolchain.toml` サンプル

```toml
[toolchain]
channel = \"nightly-2025-10-01\"
components = [\"rust-analyzer\", \"clippy\", \"rustfmt\"]

[profile]
# 必要に応じて
```

## 付録 B: Windows ランチャー（例）

```powershell
# ra-launcher.ps1
param(
  [string]$Channel,
  [string]$Workspace
)

$env:RUSTUP_TOOLCHAIN = $Channel
$env:WORKSPACE = $Workspace

# rustup 経由で toolchain 固有の rust-analyzer を起動（標準入出力に結線）
& rustup run $Channel rust-analyzer --log-file NUL
```

---

以上。
