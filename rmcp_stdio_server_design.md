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

---

## 2. 運用前提と環境

- **Windows 11 + WSL2 (Ubuntu 24.04 例)**  
  - Codex CLI: WSL 内で実行  
  - ゲームソース: Windows か WSL いずれにも配置可（両対応設計）
- **Rust**: nightly を主に使用。**`rust-toolchain.toml`** をワークスペースルートに配置
- **rust-analyzer**: `rustup component add rust-analyzer --toolchain <channel>` で各 toolchain に導入
- **RMCP**: `modelcontextprotocol/rust-sdk`（Rust 実装）を採用

---

## 3. 全体アーキテクチャ

```
Codex CLI (WSL) ──(STDIO/JSON-RPC over MCP)──> RMCP Server (WSLプロセス)
                                                  │
                                                  ├─(A) rustup run <channel> rust-analyzer (WSL内)
                                                  │
                                                  └─(B) Windows 側 rust-analyzer.exe を起動
                                                      （\\wsl$ 経由 or /mnt/c/ 経由 / PowerShell 経由）
```

- 既定は (A) WSL 内の toolchain を用いる。  
- (B) を選ぶ場合は **パス翻訳・環境変数・権限**に注意し、起動ヘルパーを挟む。

---

## 4. コンポーネント設計

### 4.1 RMCP サーバー（`mcp-rust-tools` 想定）
- **Transport**: STDIO（Codex CLI が要求）。
- **ServerHandler**: `list_tools`, `call_tool` を実装。主要ツールを提供：
  - `ra.symbols`（ワークスペースシンボル）
  - `ra.definition`（定義へジャンプ）
  - `ra.references`（参照検索）
  - `ra.hover`（型情報）
  - `ra.complete`（補完）
  - `ra.resolvePath`（WSL/Windows パス相互変換ユーティリティ）
  - `ra.reload`（rust-analyzer 再起動）
- **起動戦略**: `rust-toolchain.toml` を読み、`rustup run <channel> rust-analyzer` を既定。  
  `components` に `rust-analyzer` が無い場合は、起動前チェックで明確に失敗理由を返す（提案: `MissingComponent` エラー）。

### 4.2 rust-analyzer サブプロセス管理
- **起動**: tokio の `Command`。`stdin/stdout` をパイプ接続。  
- **ヘルスチェック**: LSP の `initialize` 応答、`progress` 通知、`didChangeConfiguration` 応答で判定。  
- **再起動**: 異常終了・ハング時は **指数バックオフ**再起動。連続失敗は上限回数でエラー昇格。  
- **ログ**: 起動コマンド・toolchain・バージョン・作業ディレクトリ・エラー出力を構造化ログで記録。

### 4.3 WSL ⇄ Windows ブリッジ（オプション B）
- **起動ヘルパー**（例: `ra-launcher.ps1`）：Windows 側で `rustup run <channel> rust-analyzer` を起動し、**標準入出力を WSL に転送**。  
- **WSL からの実行**: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File <mnt-path-to>/ra-launcher.ps1 --channel <channel> --workspace <path>`  
- **パス変換**: `C:\path\to\repo` ⇄ `/mnt/c/path/to/repo` を双方向に変換するユーティリティを MCP ツールとして提供。

---

## 5. 設定（MCP 側 JSON 例）

`mcp-rust-tools` の設定（環境変数 or TOML）を MCP ツールから変更できるようにする。

```toml
# mcp-rust-tools.toml
[server]
transport = "stdio"

[workspace]
# Codex が開く既定ワークスペース
root = "/workspaces/ckmb"  # or "C:\\dev\\ckmb"

[toolchain]
# rust-toolchain.toml のあるディレクトリ（通常は workspace.root と同じ）
detect_from = "/workspaces/ckmb"
# 明示上書き（未設定なら detect_from から自動検出）
channel = ""  # 例: "nightly-2025-10-01"

[launcher]
# "wsl" | "windows"
mode = "wsl"
# Windows 実行に切替える場合のスクリプトパス（WSLから/mnt/c/で参照）
windows_launcher = "/mnt/c/dev/tools/ra-launcher.ps1"
```

---

## 6. `rust-toolchain.toml` 連携（nightly 対応）

1. **検出**: `detect_from`（既定はワークスペースルート）から `rust-toolchain.toml` を探索して読み取る。  
2. **チャンネル決定**: `toolchain.channel` を優先。未設定なら `rust-toolchain.toml` の `channel` を採用。  
3. **コンポーネント検証**: `components` に `rust-analyzer` が含まれているか確認。なければ起動前に明確なエラーを返す。  
4. **起動コマンド**: 既定 `rustup run <channel> rust-analyzer` 。  
5. **バージョン出力**: 起動直後に `--version` を実行してログに記録。

> 補足: `rust-toolchain.toml` で `components = ["rust-analyzer", "clippy"]` のように指定しておくと、指定ツールチェーンにバンドルされた `rust-analyzer` を利用できます（一般的な運用知見）。

---

## 7. MCP ツール定義（抜粋）

### 7.1 `ra.definition`
- **目的**: 位置（ファイル+行列）から定義へジャンプ先を取得。  
- **引数**:
  - `uri: string`（`file://` または `path`。WSL/Windows 相互に解決）
  - `line: number`, `character: number`
- **戻り**: 定義位置 `{ uri, range: { start: {line,character}, end:{...} } }[]`

### 7.2 `ra.symbols`
- **目的**: ワークスペース全体のシンボル一覧を取得（フィルタ文字列オプション）。
- **引数**: `query?: string`
- **戻り**: シンボル配列（名前、kind、location、containerName）

### 7.3 `ra.complete`
- **目的**: 補完候補取得（`CompletionItem[]`）。
- **引数**: `uri`, `line`, `character`, `triggerKind?`
- **戻り**: 候補配列（label, detail, insertText …）

### 7.4 `ra.resolvePath`
- **目的**: `/mnt/c/...` ⇄ `C:\...` 変換。Codex からの編集/参照で混在するパスを統一。

### 7.5 `ra.reload`
- **目的**: rust-analyzer の再起動（クラッシュ/ハング時の手動復旧用）。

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

- `definition`/`references` などの LSP 呼び出しの完全実装とテスト（統合テスト：最小ワークスペースを用意）。
- `proc-macro` サンドボックス。  
- キャッシュ層（シンボル・参照の二次インデックス）。  
- `mcp-proxy`/`mcp-remote` 互換のブリッジ作成（SSE⇄STDIO）。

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
