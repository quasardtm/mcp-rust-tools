use mcp_rust_tools::mcp::server::{McpServer, build_default_config};
use mcp_rust_tools::{Error, Result};

/// エントリーポイント。現在はサーバー起動処理の土台のみを提供する。
#[tokio::main]
async fn main() -> Result<()> {
    let workspace_root = std::env::current_dir()
        .map_err(|err| Error::Internal(format!("作業ディレクトリの取得に失敗しました: {err}")))?;
    let config = build_default_config(workspace_root)?;
    let server = McpServer::from_config(config).await?;
    server.run_stdio().await
}
