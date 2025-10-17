use mcp_rust_tools::analyzer::{AnalyzerConfig, AnalyzerSession, LauncherConfig, ToolchainConfig};
use mcp_rust_tools::lsp::requests;
use mcp_rust_tools::lsp::responses::Location;
use mcp_rust_tools::{Error, Result};
use tempfile::TempDir;

fn create_workspace() -> Result<(TempDir, String, String)> {
    let temp_dir =
        TempDir::new().map_err(|err| Error::Internal(format!("tempdir error: {err}")))?;
    let dir = temp_dir.path();
    std::fs::create_dir_all(dir.join("src"))
        .map_err(|err| Error::Internal(format!("create dir error: {err}")))?;
    std::fs::write(
        dir.join("Cargo.toml"),
        r#"[package]
name = "ra_integration"
version = "0.1.0"
edition = "2021"

[lib]
name = "ra_integration"
path = "src/lib.rs"
"#,
    )
    .map_err(|err| Error::Internal(format!("write cargo error: {err}")))?;
    std::fs::write(
        dir.join("rust-toolchain.toml"),
        r#"[toolchain]
channel = "stable"
components = ["rust-analyzer"]
"#,
    )
    .map_err(|err| Error::Internal(format!("write toolchain error: {err}")))?;
    let source = "pub fn greet() -> u32 { 42 }\n\npub fn call() -> u32 { greet() }\n";
    std::fs::write(dir.join("src/lib.rs"), source)
        .map_err(|err| Error::Internal(format!("write source error: {err}")))?;

    let uri = format!("file://{}", dir.join("src/lib.rs").display());
    Ok((temp_dir, uri, source.into()))
}

#[tokio::test]
async fn real_rust_analyzer_definition() -> Result<()> {
    if std::env::var("RUN_REAL_RA_TEST").is_err() {
        return Ok(());
    }

    let (temp_dir, uri, source) = create_workspace()?;
    let workspace_root = temp_dir.path().to_path_buf();
    let config = AnalyzerConfig {
        workspace_root,
        toolchain: ToolchainConfig {
            channel: Some("stable".into()),
            ensure_rust_analyzer: true,
        },
        launcher: LauncherConfig::wsl(),
    };

    let session = AnalyzerSession::start(config).await?;
    session.ensure_document(&uri).await?;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let call_line = source.lines().nth(2).expect("call line");
    let character = call_line.find("greet").expect("greet position") as u32;
    let params = requests::definition_params(&uri, 2, character);
    let mut response = Vec::<Location>::new();
    for attempt in 0..10 {
        response = session
            .request(
                "textDocument/definition",
                serde_json::to_value(&params)
                    .map_err(|err| Error::Internal(format!("serialize error: {err}")))?,
            )
            .await?;
        if !response.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        eprintln!(
            "definition attempt {} returned empty, retrying",
            attempt + 1
        );
    }

    assert!(
        !response.is_empty(),
        "definition response should not be empty: {:?}",
        response
    );

    session.shutdown().await?;
    Ok(())
}
