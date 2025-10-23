//! MCP サーバー本体。AnalyzerSession と MCP の橋渡しを担当する。

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::router::tool::ToolRouter,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content, ServerCapabilities, ServerInfo},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use tokio::sync::Mutex;

use crate::analyzer::{AnalyzerConfig, AnalyzerSession};
use crate::lsp::responses::{Hover, HoverContents, Location};
use crate::mcp::tools::{
    DefinitionInput, HoverInput, ReferencesInput, ReloadInput, ResolvePathDirection,
    ResolvePathInput,
};
use crate::util::path::{windows_to_wsl, wsl_to_windows};
use serde_json::json;

#[derive(Clone)]
pub struct McpServer {
    tool_router: ToolRouter<Self>,
    analyzer: Arc<Mutex<AnalyzerSession>>,
}

impl McpServer {
    /// LSP `Location` の一覧を 1 始まりの行・桁に整形する。
    fn format_locations(locations: &[Location]) -> String {
        locations
            .iter()
            .enumerate()
            .map(|(idx, loc)| {
                format!(
                    "{}. {}:{}:{}",
                    idx + 1,
                    loc.uri,
                    loc.range.start.line + 1,
                    loc.range.start.character + 1
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// パス変換を実行する。
    fn convert_path(input: &ResolvePathInput) -> Result<String, String> {
        let trimmed = input.input.trim();
        if trimmed.is_empty() {
            return Err("input path is empty".to_string());
        }
        match input.direction {
            ResolvePathDirection::ToWsl => Self::convert_to_wsl(trimmed),
            ResolvePathDirection::ToWindows => Self::convert_to_windows(trimmed),
            ResolvePathDirection::Auto => Self::convert_auto(trimmed),
        }
    }

    fn convert_auto(input: &str) -> Result<String, String> {
        if Self::looks_like_wsl(input) {
            return Self::convert_to_windows(input);
        }
        if Self::looks_like_windows(input) {
            return Self::convert_to_wsl(input);
        }
        Self::convert_to_windows(input).or_else(|_| Self::convert_to_wsl(input))
    }

    fn convert_to_wsl(input: &str) -> Result<String, String> {
        let path = Path::new(input);
        windows_to_wsl(path)
            .map(|converted| converted.to_string_lossy().into_owned())
            .ok_or_else(|| format!("failed to convert to WSL path: {input}"))
    }

    fn convert_to_windows(input: &str) -> Result<String, String> {
        let path = Path::new(input);
        wsl_to_windows(path)
            .map(|converted| converted.to_string_lossy().into_owned())
            .ok_or_else(|| format!("failed to convert to Windows path: {input}"))
    }

    fn looks_like_wsl(input: &str) -> bool {
        input.starts_with("/mnt/")
    }

    fn looks_like_windows(input: &str) -> bool {
        let trimmed = input.trim_start_matches('/');
        let mut chars = trimmed.chars();
        matches!(
            (chars.next(), chars.next()),
            (Some(drive), Some(':')) if drive.is_ascii_alphabetic()
        )
    }

    /// 設定値から MCP サーバーを初期化する。
    pub async fn from_config(config: AnalyzerConfig) -> crate::Result<Self> {
        let session = AnalyzerSession::start(config).await?;
        Ok(Self::new(Arc::new(Mutex::new(session))))
    }

    /// AnalyzerSession を明示的に終了する。
    pub async fn shutdown(&self) -> crate::Result<()> {
        let session = self.analyzer.lock().await;
        session.shutdown().await
    }

    /// MCP サーバーを起動する（標準入出力）。
    pub async fn run_stdio(self) -> crate::Result<()> {
        let service = self
            .serve(stdio())
            .await
            .map_err(|err| crate::Error::Internal(format!("failed to start MCP server: {err}")))?;
        service.waiting().await.map_err(|err| {
            crate::Error::Internal(format!("failed while waiting for MCP server: {err}"))
        })?;
        Ok(())
    }

    async fn handle_definition(
        &self,
        input: DefinitionInput,
    ) -> std::result::Result<CallToolResult, McpError> {
        {
            let session = self.analyzer.lock().await;
            session
                .ensure_document(&input.uri)
                .await
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        }
        let params = input.to_lsp_params();
        let raw = serde_json::to_value(&params).map_err(|err| {
            McpError::internal_error(format!("failed to serialize parameters: {err}"), None)
        })?;
        let analyzer = self.analyzer.lock().await;
        let locations: Vec<Location> = analyzer
            .request("textDocument/definition", raw)
            .await
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        let output = if locations.is_empty() {
            "No definitions found".to_string()
        } else {
            Self::format_locations(&locations)
        };
        Ok(CallToolResult::success(vec![Content::text(output)]))
    }

    async fn handle_references(
        &self,
        input: ReferencesInput,
    ) -> std::result::Result<CallToolResult, McpError> {
        {
            let session = self.analyzer.lock().await;
            session
                .ensure_document(&input.uri)
                .await
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        }
        let params = input.to_lsp_params();
        let raw = serde_json::to_value(&params).map_err(|err| {
            McpError::internal_error(format!("failed to serialize parameters: {err}"), None)
        })?;
        let analyzer = self.analyzer.lock().await;
        let locations: Vec<Location> = analyzer
            .request("textDocument/references", raw)
            .await
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        let output = if locations.is_empty() {
            "No references found".to_string()
        } else {
            Self::format_locations(&locations)
        };
        Ok(CallToolResult::success(vec![Content::text(output)]))
    }

    async fn handle_hover(
        &self,
        input: HoverInput,
    ) -> std::result::Result<CallToolResult, McpError> {
        {
            let session = self.analyzer.lock().await;
            session
                .ensure_document(&input.uri)
                .await
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        }
        let params = input.to_lsp_params();
        let raw = serde_json::to_value(&params).map_err(|err| {
            McpError::internal_error(format!("failed to serialize parameters: {err}"), None)
        })?;
        let analyzer = self.analyzer.lock().await;
        let hover: Option<Hover> = analyzer
            .request("textDocument/hover", raw)
            .await
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        let content = match hover {
            Some(hover) => match hover.contents {
                HoverContents::Markup(markup) => Content::text(markup.value),
                HoverContents::String(text) => Content::text(text),
                HoverContents::Strings(list) => Content::text(list.join("\n")),
            },
            None => Content::text("No hover information available"),
        };
        Ok(CallToolResult::success(vec![content]))
    }

    fn build_resolve_path_payload(result: Result<String, String>) -> serde_json::Value {
        match result {
            Ok(path) => json!({
                "status": "ok",
                "path": path,
            }),
            Err(message) => json!({
                "status": "error",
                "message": message,
            }),
        }
    }

    async fn handle_resolve_path(
        &self,
        input: ResolvePathInput,
    ) -> std::result::Result<CallToolResult, McpError> {
        let payload = Self::build_resolve_path_payload(Self::convert_path(&input));
        Ok(CallToolResult::success(vec![Content::text(
            payload.to_string(),
        )]))
    }

    async fn handle_reload(&self) -> std::result::Result<CallToolResult, McpError> {
        let session = self.analyzer.lock().await;
        session
            .reload()
            .await
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        drop(session);
        Ok(CallToolResult::success(vec![Content::text(
            "rust-analyzer has been restarted",
        )]))
    }
}

#[tool_router]
impl McpServer {
    fn new(analyzer: Arc<Mutex<AnalyzerSession>>) -> Self {
        Self {
            tool_router: Self::tool_router(),
            analyzer,
        }
    }

    #[tool(
        name = "ra_definition",
        description = "Locate the definition for a file URI and 1-based line/character position"
    )]
    async fn definition(
        &self,
        Parameters(input): Parameters<DefinitionInput>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.handle_definition(input).await
    }

    #[tool(
        name = "ra_references",
        description = "List references for a file URI and 1-based line/character position"
    )]
    async fn references(
        &self,
        Parameters(input): Parameters<ReferencesInput>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.handle_references(input).await
    }

    #[tool(
        name = "ra_hover",
        description = "Fetch hover information for a file URI and 1-based line/character position"
    )]
    async fn hover(
        &self,
        Parameters(input): Parameters<HoverInput>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.handle_hover(input).await
    }

    #[tool(
        name = "workspace_resolve_path",
        description = "Convert between Windows and WSL path formats"
    )]
    async fn resolve_path(
        &self,
        Parameters(input): Parameters<ResolvePathInput>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.handle_resolve_path(input).await
    }

    #[tool(
        name = "ra_control_reload",
        description = "Restart the rust-analyzer process managed by this server"
    )]
    async fn reload(
        &self,
        Parameters(_input): Parameters<ReloadInput>,
    ) -> std::result::Result<CallToolResult, McpError> {
        self.handle_reload().await
    }
}

#[tool_handler]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            instructions: Some(
                "MCP server that exposes rust-analyzer capabilities. Configure the workspace root, then call tools with file URIs and 1-based positions. The server automatically reads rust-toolchain.toml and launches the matching rust-analyzer.".into(),
            ),
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            ..Default::default()
        }
    }
}

/// 既定構成を構築するヘルパー。
pub fn build_default_config(workspace_root: PathBuf) -> crate::Result<AnalyzerConfig> {
    AnalyzerConfig::from_env(workspace_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::{ExecutionEnvironment, LauncherConfig, ToolchainConfig};
    use crate::lsp::responses::{Position, Range};
    use crate::mcp::tools::{ReloadInput, ResolvePathDirection, ResolvePathInput};
    use lsp_types::Url;
    use serde_json::Value;
    use tempfile::TempDir;

    #[test]
    fn format_locations_returns_numbered_entries() {
        let locations = vec![Location {
            uri: "file:///src/lib.rs".into(),
            range: Range {
                start: Position {
                    line: 4,
                    character: 7,
                },
                end: Position {
                    line: 4,
                    character: 12,
                },
            },
        }];
        let formatted = McpServer::format_locations(&locations);
        assert_eq!(formatted, "1. file:///src/lib.rs:5:8");
    }

    #[test]
    fn resolve_path_auto_converts_windows_to_wsl() {
        let input = ResolvePathInput {
            input: r"C:\dev\project".into(),
            direction: ResolvePathDirection::Auto,
        };
        let converted = McpServer::convert_path(&input).expect("convert to wsl");
        assert_eq!(converted, "/mnt/c/dev/project");
    }

    #[test]
    fn resolve_path_auto_converts_wsl_to_windows() {
        let input = ResolvePathInput {
            input: "/mnt/d/src/lib.rs".into(),
            direction: ResolvePathDirection::Auto,
        };
        let converted = McpServer::convert_path(&input).expect("convert to windows");
        assert_eq!(converted, r"D:\src\lib.rs");
    }

    #[test]
    fn resolve_path_reports_failure_for_unknown_format() {
        let input = ResolvePathInput {
            input: "/home/user/project".into(),
            direction: ResolvePathDirection::Auto,
        };
        let error = McpServer::convert_path(&input).expect_err("conversion should fail");
        assert!(error.contains("convert"));
    }

    #[test]
    fn resolve_path_payload_marks_success() {
        let payload = McpServer::build_resolve_path_payload(Ok("/mnt/c/dev".into()));
        assert_eq!(payload["status"], Value::String("ok".into()));
        assert_eq!(payload["path"], Value::String("/mnt/c/dev".into()));
    }

    #[test]
    fn resolve_path_payload_marks_error() {
        let payload = McpServer::build_resolve_path_payload(Err("failed".into()));
        assert_eq!(payload["status"], Value::String("error".into()));
        assert_eq!(payload["message"], Value::String("failed".into()));
    }

    #[tokio::test]
    async fn definition_tool_returns_locations() {
        let temp_dir = TempDir::new().expect("tempdir");
        let workspace_root = temp_dir.path().to_path_buf();
        let src_dir = workspace_root.join("src");
        std::fs::create_dir_all(&src_dir).expect("create src directory");
        let file_path = src_dir.join("main.rs");
        std::fs::write(
            &file_path,
            "pub fn value() -> u32 { 1 }\n\npub fn call() -> u32 { value() }\n",
        )
        .expect("write source");
        let file_uri = Url::from_file_path(&file_path).expect("uri").to_string();
        let mock_path = create_mock_process_script(temp_dir.path());
        let config = AnalyzerConfig {
            workspace_root,
            toolchain: ToolchainConfig::default(),
            launcher: LauncherConfig::direct(ExecutionEnvironment::Wsl, mock_path),
        };
        let server = McpServer::from_config(config).await.expect("server");
        let result = server
            .definition(Parameters(DefinitionInput {
                uri: file_uri.clone(),
                line: 2,
                character: 21,
            }))
            .await
            .expect("definition");
        assert!(!result.content.is_empty());
        server.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn reload_tool_restarts_session() {
        let temp_dir = TempDir::new().expect("tempdir");
        let workspace_root = temp_dir.path().to_path_buf();
        let src_dir = workspace_root.join("src");
        std::fs::create_dir_all(&src_dir).expect("create src directory");
        std::fs::write(src_dir.join("main.rs"), "fn main() {}").expect("write source");
        let mock_path = create_mock_process_script(temp_dir.path());
        let config = AnalyzerConfig {
            workspace_root,
            toolchain: ToolchainConfig::default(),
            launcher: LauncherConfig::direct(ExecutionEnvironment::Wsl, mock_path),
        };
        let server = McpServer::from_config(config).await.expect("server");
        let result = server
            .reload(Parameters(ReloadInput::default()))
            .await
            .expect("reload");
        assert_eq!(
            result.content,
            vec![Content::text(
                "rust-analyzer has been restarted".to_string()
            )]
        );
        server.shutdown().await.expect("shutdown");
    }

    fn create_mock_process_script(dir: &std::path::Path) -> PathBuf {
        let script_path = dir.join("mock_ra_server.py");
        let script = r#"#!/usr/bin/env python3
import sys
import json

def read_message():
    content_length = None
    while True:
        line = sys.stdin.readline()
        if line == '':
            return None
        if line.strip() == '':
            break
        if line.lower().startswith('content-length:'):
            content_length = int(line.split(':', 1)[1].strip())
    if content_length is None:
        return None
    content = sys.stdin.read(content_length)
    if not content:
        return None
    return json.loads(content)

def send_message(payload):
    encoded = json.dumps(payload)
    sys.stdout.write("Content-Length: {}\r\n\r\n{}".format(len(encoded), encoded))
    sys.stdout.flush()

while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    if method == "initialize":
        send_message({"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {}}})
    elif method == "shutdown":
        send_message({"jsonrpc": "2.0", "id": message["id"], "result": None})
    elif method == "exit":
        break
    elif method == "textDocument/definition":
        send_message({
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": [{
                "uri": "file:///src/lib.rs",
                "range": {
                    "start": {"line": 1, "character": 0},
                    "end": {"line": 1, "character": 3}
                }
            }]
        })
    elif method == "textDocument/hover":
        send_message({
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": {"contents": {"kind": "markdown", "value": "**mock-type**"}}
        })
    elif method == "textDocument/references":
        send_message({"jsonrpc": "2.0", "id": message["id"], "result": []})
    else:
        continue
"#;
        std::fs::write(&script_path, script).expect("write mock ra script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script_path)
                .expect("metadata")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script_path, perms).expect("chmod");
        }
        script_path
    }
}
