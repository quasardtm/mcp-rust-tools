//! 簡易デバッグ用の hover リクエスト発行ツール。
//! 指定ワークスペースで AnalyzerSession を起動し、hover の結果もしくはエラーを表示する。

use std::env;
use std::path::PathBuf;

use mcp_rust_tools::Result as ToolResult;
use mcp_rust_tools::analyzer::{AnalyzerConfig, AnalyzerSession};
use mcp_rust_tools::lsp::requests;
use mcp_rust_tools::lsp::responses::Hover;

#[tokio::main]
async fn main() -> ToolResult<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        eprintln!("Usage: debug_hover <workspace_root> <file_path> <line> <character>");
        std::process::exit(1);
    }

    let workspace_root = PathBuf::from(&args[1]);
    let file_path = PathBuf::from(&args[2]);
    let line: u32 = args[3]
        .parse()
        .map_err(|err| mcp_rust_tools::Error::Config(format!("line parse error: {err}")))?;
    let character: u32 = args[4]
        .parse()
        .map_err(|err| mcp_rust_tools::Error::Config(format!("character parse error: {err}")))?;

    let file_uri = if file_path.starts_with("file://") {
        file_path
            .to_str()
            .ok_or_else(|| {
                mcp_rust_tools::Error::Config("URI contains non UTF-8 characters".into())
            })?
            .to_string()
    } else {
        let abs_path = if file_path.is_absolute() {
            file_path
        } else {
            workspace_root.join(file_path)
        };
        let uri = lsp_types::Url::from_file_path(&abs_path).map_err(|_| {
            mcp_rust_tools::Error::Config(format!(
                "failed to convert file path to URI: {}",
                abs_path.display()
            ))
        })?;
        uri.to_string()
    };

    println!("Workspace   : {}", workspace_root.display());
    println!("Target file : {file_uri}");
    println!("Position    : line={line}, character={character}");

    let config = AnalyzerConfig::from_env(workspace_root.clone())?;
    println!(
        "Resolved env: {:?}, strategy: {:?}",
        config.launcher.environment(),
        config.launcher.strategy()
    );
    println!("Toolchain   : {}", config.toolchain.channel_or_default());

    let session = AnalyzerSession::start(config).await?;
    session.ensure_document(&file_uri).await?;

    let params = requests::hover_params(&file_uri, line, character);
    let payload = serde_json::to_value(&params).map_err(|err| {
        mcp_rust_tools::Error::Internal(format!("hover params serialize error: {err}"))
    })?;
    match session
        .request::<Option<Hover>>("textDocument/hover", payload.clone())
        .await
    {
        Ok(Some(hover)) => {
            println!("Hover result: {:?}", hover);
        }
        Ok(None) => {
            println!("Hover result: <none>");
        }
        Err(err) => {
            eprintln!("Hover call failed: {err}");
        }
    }

    let def_params = requests::definition_params(&file_uri, line, character);
    let def_payload = serde_json::to_value(&def_params).map_err(|err| {
        mcp_rust_tools::Error::Internal(format!("definition params serialize error: {err}"))
    })?;
    match session
        .request::<Vec<mcp_rust_tools::lsp::responses::Location>>(
            "textDocument/definition",
            def_payload,
        )
        .await
    {
        Ok(locations) if locations.is_empty() => {
            println!("Definition   : <none>");
        }
        Ok(locations) => {
            println!("Definition   : {locations:?}");
        }
        Err(err) => {
            eprintln!("Definition call failed: {err}");
        }
    }
    session.shutdown().await?;
    Ok(())
}
