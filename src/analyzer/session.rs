//! rust-analyzer プロセスとの通信セッション。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use lsp_types::{DidOpenTextDocumentParams, TextDocumentItem, Url};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Notify};
use tokio::time::{Duration, sleep, timeout};

use crate::analyzer::{AnalyzerConfig, LaunchStrategy};
use crate::lsp::requests::{self, HoverParams, ReferencesParams};
use crate::lsp::responses::Location;
use crate::util::path::{windows_to_wsl, wsl_to_windows};
use crate::{Error, Result};

/// rust-analyzer との通信状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyzerStatus {
    /// 起動中または初期化待ち。
    Starting,
    /// `initialize` 完了済みでリクエストを受け付け可能。
    Ready,
    /// 異常または明示的に停止した状態。
    Stopped,
}

/// rust-analyzer プロセスのラッパー。
pub struct AnalyzerSession {
    config: AnalyzerConfig,
    status: Arc<Mutex<AnalyzerStatus>>,
    child: Arc<Mutex<Option<Child>>>,
    writer: Arc<Mutex<Option<ChildStdin>>>,
    reader: Arc<Mutex<Option<BufReader<ChildStdout>>>>,
    request_counter: AtomicI64,
    opened_documents: Arc<Mutex<HashSet<PathBuf>>>,
    document_states: Arc<Mutex<HashMap<PathBuf, DocumentState>>>,
}

#[derive(Debug)]
struct DocumentState {
    ready: bool,
    notify: Arc<Notify>,
}

impl DocumentState {
    fn pending() -> Self {
        Self {
            ready: false,
            notify: Arc::new(Notify::new()),
        }
    }

    fn mark_ready(&mut self) {
        if !self.ready {
            self.ready = true;
            self.notify.notify_waiters();
        }
    }
}

impl AnalyzerSession {
    /// セッションを起動し、`initialize` 完了まで待機する。
    pub async fn start(config: AnalyzerConfig) -> Result<Self> {
        let config = config.validate()?;
        let session = Self {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(1),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        session
            .spawn_process()
            .await
            .map_err(|err| Error::Analyzer(format!("failed to launch process: {err}")))?;
        session
            .perform_initialize()
            .await
            .map_err(|err| Error::Analyzer(format!("failed to complete initialize: {err}")))?;
        {
            let mut status = session.status.lock().await;
            *status = AnalyzerStatus::Ready;
        }
        Ok(session)
    }

    /// 現在の状態を取得する。
    pub async fn status(&self) -> AnalyzerStatus {
        *self.status.lock().await
    }

    /// `textDocument/definition` のリクエストを生成する。
    pub fn build_definition_request(&self, uri: &str, line: u32, character: u32) -> Value {
        let params = requests::definition_params(uri, line, character);
        self.wrap_request("textDocument/definition", &params)
    }

    /// `textDocument/references` のリクエストを生成する。
    pub fn build_references_request(&self, params: &ReferencesParams) -> Value {
        self.wrap_request("textDocument/references", params)
    }

    /// `textDocument/hover` のリクエストを生成する。
    pub fn build_hover_request(&self, params: &HoverParams) -> Value {
        self.wrap_request("textDocument/hover", params)
    }

    /// 指定した URI の文書を rust-analyzer に通知する。
    pub async fn ensure_document(&self, uri: &str) -> Result<()> {
        let path = self
            .uri_to_path(uri)
            .ok_or_else(|| Error::Analyzer(format!("failed to convert URI into a path: {uri}")))?;

        {
            let opened = self.opened_documents.lock().await;
            if opened.contains(&path) {
                return Ok(());
            }
        }

        let text = tokio::fs::read_to_string(&path)
            .await
            .map_err(|err| Error::Analyzer(format!("failed to read file: {err}")))?;

        let server_url = self
            .path_to_server_url(&path)
            .map_err(|err| Error::Analyzer(format!("failed to compute URI: {err}")))?;
        let server_url_string = server_url.to_string();

        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: server_url.clone(),
                language_id: "rust".to_string(),
                version: 1,
                text,
            },
        };

        eprintln!(
            "[rust-analyzer] didOpen client_path={} server_uri={server_url_string}",
            path.display()
        );

        self.send_notification(
            "textDocument/didOpen",
            serde_json::to_value(&params).map_err(|err| {
                Error::Analyzer(format!("failed to serialize didOpen request: {err}"))
            })?,
        )
        .await?;

        {
            let mut opened = self.opened_documents.lock().await;
            opened.insert(path.clone());
        }
        self.mark_document_pending(&path).await;
        Ok(())
    }

    fn uri_to_path(&self, uri: &str) -> Option<PathBuf> {
        if let Ok(url) = Url::parse(uri) {
            url.to_file_path().ok()
        } else {
            Some(PathBuf::from(uri))
        }
    }

    /// 指定メソッドで JSON-RPC リクエストを発行し、結果をデシリアライズする。
    pub async fn request<R>(&self, method: &str, params: Value) -> Result<R>
    where
        R: DeserializeOwned,
    {
        const MAX_RETRIES: usize = 3;
        let doc_path = self.extract_document_path(method, &params);
        for attempt in 0..=MAX_RETRIES {
            if let Some(path) = doc_path.as_ref() {
                self.wait_for_document_ready(path, Duration::from_secs(5))
                    .await?;
            }

            let adjusted_params = self.convert_params_for_server(method, params.clone())?;
            let request = self.wrap_request(method, &adjusted_params);
            let response = self
                .send_request(request)
                .await
                .map_err(|err| Error::Analyzer(format!("failed to send request: {err}")))?;

            if let Some(error) = response.get("error") {
                if Self::is_content_modified_error(error) && attempt < MAX_RETRIES {
                    sleep(Duration::from_millis(200)).await;
                    continue;
                }
                return Err(Error::Analyzer(format!("rust-analyzer error: {error}")));
            }

            let result = response.get("result").ok_or_else(|| {
                Error::Analyzer("response does not contain a result field".into())
            })?;
            let converted_result = self.convert_result_from_server(method, result.clone())?;
            if let Some(path) = doc_path.as_ref()
                && !self.is_document_ready(path).await
                && Self::result_indicates_unready(method, &converted_result)
                && attempt < MAX_RETRIES
            {
                self.wait_for_document_ready(path, Duration::from_secs(5))
                    .await?;
                continue;
            }
            return serde_json::from_value(converted_result)
                .map_err(|err| Error::Analyzer(format!("failed to parse response: {err}")));
        }
        Err(Error::Analyzer(
            "failed to obtain response from rust-analyzer (retry limit reached)".into(),
        ))
    }

    fn is_content_modified_error(value: &Value) -> bool {
        value
            .get("code")
            .and_then(|code| code.as_i64())
            .map(|code| code == -32801)
            .unwrap_or(false)
    }

    fn result_indicates_unready(method: &str, result: &Value) -> bool {
        match method {
            "textDocument/hover" => result.is_null(),
            "textDocument/definition" | "textDocument/references" => {
                result.as_array().map(|arr| arr.is_empty()).unwrap_or(false)
            }
            _ => false,
        }
    }

    fn extract_document_path(&self, method: &str, params: &Value) -> Option<PathBuf> {
        match method {
            "textDocument/definition" | "textDocument/references" | "textDocument/hover" => params
                .get("textDocument")?
                .get("uri")?
                .as_str()
                .and_then(|uri| self.uri_to_path(uri)),
            _ => None,
        }
    }

    async fn mark_document_pending(&self, path: &Path) {
        let mut states = self.document_states.lock().await;
        states.insert(path.to_path_buf(), DocumentState::pending());
    }

    async fn mark_document_ready(&self, path: &Path) {
        let mut states = self.document_states.lock().await;
        if let Some(state) = states.get_mut(path) {
            state.mark_ready();
        } else {
            let mut state = DocumentState::pending();
            state.mark_ready();
            states.insert(path.to_path_buf(), state);
        }
    }

    async fn is_document_ready(&self, path: &Path) -> bool {
        let states = self.document_states.lock().await;
        states.get(path).map(|state| state.ready).unwrap_or(true)
    }

    async fn wait_for_document_ready(&self, path: &Path, limit: Duration) -> Result<()> {
        let notify = {
            let mut states = self.document_states.lock().await;
            match states.get_mut(path) {
                Some(state) if state.ready => return Ok(()),
                Some(state) => state.notify.clone(),
                None => return Ok(()),
            }
        };

        if timeout(limit, notify.notified()).await.is_err() {
            eprintln!(
                "[rust-analyzer] publishDiagnostics timed out: {}",
                path.display()
            );
        }
        Ok(())
    }

    async fn process_notification(&self, message: &Value) {
        if let Some(method) = message.get("method").and_then(|m| m.as_str()) {
            match method {
                "textDocument/publishDiagnostics" => {
                    if let Some(params) = message.get("params")
                        && let Some(uri) = params.get("uri").and_then(|u| u.as_str())
                        && let Some(path) = self.notification_uri_to_path(uri)
                    {
                        self.mark_document_ready(&path).await;
                    }
                }
                _ => {
                    if let Some(params) = message.get("params") {
                        eprintln!("[rust-analyzer-notify] method={method} params={}", params);
                    } else {
                        eprintln!("[rust-analyzer-notify] method={method}");
                    }
                }
            }
        }
    }

    fn notification_uri_to_path(&self, uri: &str) -> Option<PathBuf> {
        let mut path_opt = self.uri_to_path(uri);
        if path_opt.is_none()
            && let Ok(url) = Url::parse(uri)
            && let Ok(path) = url.to_file_path()
        {
            path_opt = Some(path);
        }
        if let Some(path) = path_opt {
            if self.uses_windows_environment()
                && let Some(wsl_path) = windows_to_wsl(&path)
            {
                return Some(wsl_path);
            }
            return Some(path);
        }
        None
    }

    /// プロセスを終了させる。
    pub async fn shutdown(&self) -> Result<()> {
        {
            let mut status = self.status.lock().await;
            *status = AnalyzerStatus::Stopped;
        }
        {
            let mut writer = self.writer.lock().await;
            *writer = None;
        }
        {
            let mut reader = self.reader.lock().await;
            *reader = None;
        }
        let mut child_lock = self.child.lock().await;
        if let Some(child) = child_lock.as_mut() {
            child.start_kill().map_err(|err| {
                Error::Analyzer(format!(
                    "failed to send termination signal to rust-analyzer: {err}"
                ))
            })?;
        }
        *child_lock = None;
        Ok(())
    }

    /// セッションを再起動する。
    pub async fn reload(&self) -> Result<()> {
        self.shutdown().await?;
        {
            let mut status = self.status.lock().await;
            *status = AnalyzerStatus::Starting;
        }
        self.spawn_process()
            .await
            .map_err(|err| Error::Analyzer(format!("failed to restart session: {err}")))?;
        self.perform_initialize()
            .await
            .map_err(|err| Error::Analyzer(format!("failed to initialize after restart: {err}")))?;
        {
            let mut status = self.status.lock().await;
            *status = AnalyzerStatus::Ready;
        }
        Ok(())
    }

    /// 内部で利用するリクエスト ID を採番し、JSON-RPC メッセージを生成する。
    fn wrap_request<P>(&self, method: &str, params: &P) -> Value
    where
        P: Serialize,
    {
        let id = self.next_request_id();
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })
    }

    fn next_request_id(&self) -> i64 {
        self.request_counter.fetch_add(1, Ordering::SeqCst)
    }

    async fn spawn_process(&self) -> Result<()> {
        let mut command = self.build_command()?;
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|err| Error::Analyzer(format!("failed to spawn rust-analyzer: {err}")))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Analyzer("failed to acquire rust-analyzer stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Analyzer("failed to acquire rust-analyzer stdout".into()))?;

        {
            let mut writer = self.writer.lock().await;
            *writer = Some(stdin);
        }
        {
            let mut reader = self.reader.lock().await;
            *reader = Some(BufReader::new(stdout));
        }
        if let Some(stderr) = child.stderr.take() {
            let workspace = self.config.workspace_root.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line).await {
                        Ok(0) => break,
                        Ok(_) => {
                            let trimmed = line.trim_end();
                            if !trimmed.is_empty() {
                                eprintln!("[rust-analyzer][{}] {}", workspace.display(), trimmed);
                            }
                        }
                        Err(err) => {
                            eprintln!(
                                "[rust-analyzer][{}] failed to read stderr: {err}",
                                workspace.display()
                            );
                            break;
                        }
                    }
                }
            });
        }
        let mut child_lock = self.child.lock().await;
        *child_lock = Some(child);
        Ok(())
    }

    fn build_command(&self) -> Result<Command> {
        let environment = self.config.launcher.environment();
        match self.config.launcher.strategy() {
            LaunchStrategy::Rustup { command_path } => {
                if environment.is_windows() {
                    self.build_windows_rustup_command(command_path)
                } else {
                    self.build_wsl_rustup_command(command_path)
                }
            }
            LaunchStrategy::Direct { command_path } => {
                if environment.is_windows() {
                    let _ = self.windows_workspace_path()?;
                }
                self.build_direct_command(command_path)
            }
        }
    }

    fn build_wsl_rustup_command(&self, command_path: &Path) -> Result<Command> {
        let channel = self.config.toolchain.channel_or_default();
        let mut command = Command::new(command_path);
        command.arg("run");
        command.arg(channel);
        command.arg("rust-analyzer");
        command.current_dir(&self.config.workspace_root);
        eprintln!(
            "[rust-analyzer] spawn rustup (WSL): {:?} run {} rust-analyzer (cwd={})",
            command_path,
            channel,
            self.config.workspace_root.display()
        );
        Ok(command)
    }

    fn build_windows_rustup_command(&self, command_path: &Path) -> Result<Command> {
        // 変換可能かどうかを事前に検証するだけで、プロセスのカレントディレクトリは
        // WSL パスのままにする。Windows パスを current_dir に渡すと WSL 側で
        // パス解決に失敗するため。
        let _ = self.windows_workspace_path()?;
        let channel = self.config.toolchain.channel_or_default();
        let mut command = Command::new(command_path);
        command.arg("run");
        command.arg(channel);
        command.arg("rust-analyzer.exe");
        command.current_dir(&self.config.workspace_root);
        eprintln!(
            "[rust-analyzer] spawn rustup (Windows): {:?} run {} rust-analyzer.exe (cwd={})",
            command_path,
            channel,
            self.config.workspace_root.display()
        );
        Ok(command)
    }

    fn build_direct_command(&self, command_path: &Path) -> Result<Command> {
        let mut command = Command::new(command_path);
        command.current_dir(&self.config.workspace_root);
        Ok(command)
    }

    fn windows_workspace_path(&self) -> Result<PathBuf> {
        self.path_for_server(&self.config.workspace_root)
            .map_err(|err| {
                Error::Config(format!(
                    "running in a Windows environment requires path conversion: {err}"
                ))
            })
    }

    fn uses_windows_environment(&self) -> bool {
        self.config.launcher.environment().is_windows()
    }

    fn path_for_server(&self, path: &Path) -> Result<PathBuf> {
        if !self.uses_windows_environment() {
            return Ok(path.to_path_buf());
        }
        if let Some(converted) = wsl_to_windows(path) {
            return Ok(converted);
        }
        let path_str = path.to_str().ok_or_else(|| {
            Error::Analyzer(format!(
                "path contains non UTF-8 characters and cannot be converted: {}",
                path.display()
            ))
        })?;
        if path_str.contains(':') || path_str.starts_with("\\\\") {
            return Ok(PathBuf::from(path_str));
        }
        Err(Error::Analyzer(format!(
            "failed to convert path for Windows rust-analyzer: {}",
            path.display()
        )))
    }

    fn path_to_server_url(&self, path: &Path) -> Result<Url> {
        if self.uses_windows_environment() {
            let server_path = self.path_for_server(path)?;
            let path_str = server_path.to_str().ok_or_else(|| {
                Error::Analyzer(format!(
                    "file path contains non UTF-8 characters and cannot produce a URI: {}",
                    server_path.display()
                ))
            })?;
            let is_unc = path_str.starts_with("\\\\");
            let normalized = path_str.replace('\\', "/");
            let trimmed = if is_unc {
                normalized.trim_start_matches('/')
            } else {
                normalized.as_str()
            };
            let encoded = utf8_percent_encode(trimmed, WINDOWS_URI_ENCODE).to_string();
            let prefix = if is_unc { "file://" } else { "file:///" };
            let uri = format!("{prefix}{encoded}");
            return Url::parse(&uri)
                .map_err(|err| Error::Analyzer(format!("failed to build URI ({uri}): {err}")));
        }
        Url::from_file_path(path).map_err(|_| {
            Error::Analyzer(format!(
                "failed to convert file path to URI: {}",
                path.display()
            ))
        })
    }

    fn convert_params_for_server(&self, method: &str, mut params: Value) -> Result<Value> {
        if !self.uses_windows_environment() {
            return Ok(params);
        }
        match method {
            "textDocument/definition" | "textDocument/references" | "textDocument/hover" => {
                self.rewrite_text_document_uri(&mut params)?;
                Ok(params)
            }
            _ => Ok(params),
        }
    }

    fn rewrite_text_document_uri(&self, params: &mut Value) -> Result<()> {
        let map = match params.as_object_mut() {
            Some(map) => map,
            None => return Ok(()),
        };
        let text_document = match map.get_mut("textDocument") {
            Some(value) => value,
            None => return Ok(()),
        };
        let doc_map = match text_document.as_object_mut() {
            Some(map) => map,
            None => return Ok(()),
        };
        let uri_value = match doc_map.get_mut("uri") {
            Some(value) => value,
            None => return Ok(()),
        };
        let uri_str = match uri_value.as_str() {
            Some(uri) => uri,
            None => return Ok(()),
        };
        let client_path = self.uri_to_path(uri_str).ok_or_else(|| {
            Error::Analyzer(format!("failed to convert URI into a path: {uri_str}"))
        })?;
        let server_url = self.path_to_server_url(&client_path)?;
        *uri_value = Value::String(server_url.to_string());
        Ok(())
    }

    fn convert_result_from_server(&self, method: &str, result: Value) -> Result<Value> {
        if result.is_null() {
            return match method {
                "textDocument/definition" | "textDocument/references" => {
                    Ok(Value::Array(Vec::new()))
                }
                _ => Ok(Value::Null),
            };
        }
        if !self.uses_windows_environment() {
            return Ok(result);
        }
        match method {
            "textDocument/definition" | "textDocument/references" => {
                let mut locations: Vec<Location> = serde_json::from_value(result.clone())
                    .map_err(|err| Error::Analyzer(format!("failed to parse response: {err}")))?;
                for location in &mut locations {
                    self.rewrite_location_uri(location)?;
                }
                serde_json::to_value(locations)
                    .map_err(|err| Error::Internal(format!("failed to serialize response: {err}")))
            }
            _ => Ok(result),
        }
    }

    fn rewrite_location_uri(&self, location: &mut Location) -> Result<()> {
        let path = match self.uri_to_path(&location.uri) {
            Some(path) => path,
            None => return Ok(()),
        };
        if let Some(wsl_path) = windows_to_wsl(&path) {
            let uri = Url::from_file_path(&wsl_path).map_err(|_| {
                Error::Analyzer(format!(
                    "failed to convert location path to URI: {}",
                    wsl_path.display()
                ))
            })?;
            location.uri = uri.to_string();
        }
        Ok(())
    }

    async fn perform_initialize(&self) -> Result<()> {
        {
            let mut opened = self.opened_documents.lock().await;
            opened.clear();
        }

        let workspace = &self.config.workspace_root;
        let workspace_uri = self
            .path_to_server_url(workspace)
            .map_err(|err| Error::Analyzer(format!("failed to compute workspace URI: {err}")))?;
        let workspace_name = workspace
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");

        let init_params = json!({
            "processId": null,
            "clientInfo": {
                "name": "mcp-rust-tools",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "rootUri": workspace_uri.clone(),
            "capabilities": {},
            "workspaceFolders": [{
                "uri": workspace_uri,
                "name": workspace_name,
            }],
        });

        let id = self.next_request_id();
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": init_params,
        });
        self.send_message(&request).await?;
        self.read_response(id).await?;

        self.send_notification("initialized", json!({})).await?;

        // 実際の実装では設定通知などを追加予定。現状は待機のみ。
        sleep(Duration::from_millis(10)).await;
        Ok(())
    }

    async fn send_request(&self, request: Value) -> Result<Value> {
        let id = request
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| Error::Analyzer("request does not include an id".into()))?;
        self.send_message(&request).await?;
        self.read_response(id).await
    }

    async fn send_message(&self, message: &Value) -> Result<()> {
        let payload = serde_json::to_string(message)
            .map_err(|err| Error::Internal(format!("failed to serialize JSON: {err}")))?;
        let header = format!("Content-Length: {}\r\n\r\n", payload.len());
        let mut writer = self.writer.lock().await;
        let writer = writer
            .as_mut()
            .ok_or_else(|| Error::Analyzer("rust-analyzer stdin is unavailable".into()))?;
        writer
            .write_all(header.as_bytes())
            .await
            .map_err(|err| Error::Analyzer(format!("failed to write header: {err}")))?;
        writer
            .write_all(payload.as_bytes())
            .await
            .map_err(|err| Error::Analyzer(format!("failed to write body: {err}")))?;
        writer
            .flush()
            .await
            .map_err(|err| Error::Analyzer(format!("failed to flush writer: {err}")))?;
        Ok(())
    }

    async fn send_notification(&self, method: &str, params: Value) -> Result<()> {
        let notification = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_message(&notification).await
    }

    async fn read_response(&self, expected_id: i64) -> Result<Value> {
        loop {
            let message = self.read_message().await?;
            match message.get("id").and_then(|v| v.as_i64()) {
                Some(id) if id == expected_id => return Ok(message),
                Some(_) => continue,
                None => {
                    self.process_notification(&message).await;
                    continue;
                }
            }
        }
    }

    async fn read_message(&self) -> Result<Value> {
        let mut reader = self.reader.lock().await;
        let reader = reader
            .as_mut()
            .ok_or_else(|| Error::Analyzer("rust-analyzer stdout is unavailable".into()))?;

        let mut content_length: Option<usize> = None;
        loop {
            let mut header_line = String::new();
            let bytes = reader
                .read_line(&mut header_line)
                .await
                .map_err(|err| Error::Analyzer(format!("failed to read header: {err}")))?;
            if bytes == 0 {
                return Err(Error::Analyzer("rust-analyzer has exited".into()));
            }
            let trimmed = header_line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(value) = trimmed.strip_prefix("Content-Length:") {
                let len = value.trim().parse::<usize>().map_err(|err| {
                    Error::Analyzer(format!("failed to parse Content-Length: {err}"))
                })?;
                content_length = Some(len);
            }
        }

        let length = content_length
            .ok_or_else(|| Error::Analyzer("Content-Length header is missing".into()))?;
        let mut buffer = vec![0u8; length];
        reader
            .read_exact(&mut buffer)
            .await
            .map_err(|err| Error::Analyzer(format!("failed to read body: {err}")))?;
        let message: Value = serde_json::from_slice(&buffer)
            .map_err(|err| Error::Analyzer(format!("failed to parse JSON: {err}")))?;
        Ok(message)
    }
}
const WINDOWS_URI_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::{ExecutionEnvironment, LauncherConfig, ToolchainConfig};
    use crate::lsp::responses::{Hover, Location};
    use tempfile::TempDir;

    fn dummy_config() -> AnalyzerConfig {
        let workspace_root = std::env::temp_dir();
        AnalyzerConfig {
            workspace_root,
            toolchain: ToolchainConfig {
                channel: Some("nightly-2025-01-01".into()),
                ensure_rust_analyzer: true,
            },
            launcher: LauncherConfig::wsl_rustup(),
        }
    }

    #[tokio::test]
    async fn initialize_via_mock_process() -> Result<()> {
        let temp_dir = TempDir::new().expect("tempdir");
        let workspace_root = temp_dir.path().to_path_buf();

        let mock_path = create_mock_process_script(temp_dir.path());
        std::fs::write(
            temp_dir.path().join("rust-toolchain.toml"),
            r#"[toolchain]
channel = "stable"
components = ["rust-analyzer"]
"#,
        )
        .expect("write rust-toolchain.toml");
        let config = AnalyzerConfig {
            workspace_root,
            toolchain: ToolchainConfig {
                channel: Some("stable".into()),
                ensure_rust_analyzer: true,
            },
            launcher: LauncherConfig::direct(ExecutionEnvironment::Wsl, mock_path.clone()),
        };

        let session = AnalyzerSession::start(config).await?;

        // definition
        let workspace_root = temp_dir.path();
        let src_dir = workspace_root.join("src");
        std::fs::create_dir_all(&src_dir).expect("create src directory");
        let file_path = src_dir.join("main.rs");
        std::fs::write(
            &file_path,
            "pub fn value() -> u32 { 1 }\n\npub fn call() -> u32 { value() }\n",
        )
        .expect("write sample file");
        let file_uri = Url::from_file_path(&file_path).expect("uri").to_string();

        let params = requests::definition_params(&file_uri, 2, 21);
        session
            .ensure_document(&file_uri)
            .await
            .expect("ensure document");
        let response: Vec<Location> = session
            .request(
                "textDocument/definition",
                serde_json::to_value(&params).expect("serialize"),
            )
            .await?;
        assert_eq!(response.len(), 1);
        assert_eq!(response[0].uri, "file:///src/lib.rs");

        // hover
        let hover_params = requests::hover_params(&file_uri, 0, 0);
        session
            .ensure_document(&file_uri)
            .await
            .expect("ensure document");
        let hover: Hover = session
            .request(
                "textDocument/hover",
                serde_json::to_value(&hover_params).expect("serialize"),
            )
            .await?;
        match hover.contents {
            crate::lsp::responses::HoverContents::Markup(markup) => {
                assert!(markup.value.contains("mock-type"));
            }
            _ => panic!("unexpected hover response"),
        }

        session.shutdown().await?;
        Ok(())
    }

    pub(crate) fn create_mock_process_script(dir: &Path) -> PathBuf {
        let script_path = dir.join("mock_ra.py");
        std::fs::write(
            &script_path,
            r#"#!/usr/bin/env python3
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
    sys.stdout.write(f"Content-Length: {len(encoded)}\r\n\r\n{encoded}")
    sys.stdout.flush()

while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    if method == "initialize":
        response = {"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {}}}
        send_message(response)
    elif method == "shutdown":
        response = {"jsonrpc": "2.0", "id": message["id"], "result": None}
        send_message(response)
    elif method == "exit":
        break
    elif method == "textDocument/definition":
        response = {
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": [{
                "uri": "file:///src/lib.rs",
                "range": {
                    "start": {"line": 1, "character": 0},
                    "end": {"line": 1, "character": 3}
                }
            }]
        }
        send_message(response)
    elif method == "textDocument/hover":
        response = {
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": {
                "contents": {
                    "kind": "markdown",
                    "value": "**mock-type**"
                }
            }
        }
        send_message(response)
    elif method == "textDocument/references":
        response = {
            "jsonrpc": "2.0",
            "id": message["id"],
            "result": []
        }
        send_message(response)
    else:
        # ignore notifications such as "initialized"
        continue
"#,
        )
        .expect("write mock script");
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

    #[test]
    fn build_definition_request_generates_valid_json() {
        let config = dummy_config();
        let session = AnalyzerSession {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(1),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        let payload = session.build_definition_request("file:///path/to/main.rs", 10, 4);
        assert_eq!(payload["jsonrpc"], "2.0");
        assert_eq!(payload["method"], "textDocument/definition");
        assert_eq!(
            payload["params"]["textDocument"]["uri"],
            "file:///path/to/main.rs"
        );
        assert_eq!(payload["params"]["position"]["line"], 10);
        assert_eq!(payload["params"]["position"]["character"], 4);
    }

    #[test]
    fn request_id_increments_sequentially() {
        let config = dummy_config();
        let session = AnalyzerSession {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(1),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        let first = session.wrap_request("example/method", &json!({}));
        let second = session.wrap_request("example/method", &json!({}));
        assert!(first["id"].as_i64().unwrap() < second["id"].as_i64().unwrap());
    }

    #[test]
    fn build_references_request_wraps_include_flag() {
        let config = dummy_config();
        let session = AnalyzerSession {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(32),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        let params = requests::references_params("file:///src/lib.rs", 2, 8, false);
        let payload = session.build_references_request(&params);
        assert_eq!(payload["method"], "textDocument/references");
        assert_eq!(payload["params"]["context"]["includeDeclaration"], false);
    }

    #[tokio::test]
    async fn opened_document_cache_is_initially_empty() {
        let config = dummy_config();
        let session = AnalyzerSession {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(1),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        let size = { session.opened_documents.lock().await.len() };
        assert_eq!(size, 0);
    }

    #[test]
    fn windows_launcher_requires_convertible_workspace() {
        let temp = TempDir::new().expect("tempdir");
        let config = AnalyzerConfig {
            workspace_root: temp.path().to_path_buf(),
            toolchain: ToolchainConfig {
                channel: Some("stable".into()),
                ensure_rust_analyzer: false,
            },
            launcher: LauncherConfig::windows_rustup(),
        };
        let session = AnalyzerSession {
            config,
            status: Arc::new(Mutex::new(AnalyzerStatus::Starting)),
            child: Arc::new(Mutex::new(None)),
            writer: Arc::new(Mutex::new(None)),
            reader: Arc::new(Mutex::new(None)),
            request_counter: AtomicI64::new(1),
            opened_documents: Arc::new(Mutex::new(HashSet::new())),
            document_states: Arc::new(Mutex::new(HashMap::new())),
        };
        let error = session
            .build_command()
            .expect_err("workspace under /mnt/? should be required");
        match error {
            Error::Config(message) => {
                assert!(
                    message.contains("Windows environment"),
                    "unexpected message: {message}"
                );
            }
            other => panic!("expected config error, got {other:?}"),
        }
    }
}
