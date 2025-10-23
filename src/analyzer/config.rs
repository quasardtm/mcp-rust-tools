//! AnalyzerSession の起動に必要な設定値。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Error, Result};

const ENV_RA_ENV: &str = "MCP_RUST_TOOLS_RA_ENV";
const ENV_RA_STRATEGY: &str = "MCP_RUST_TOOLS_RA_STRATEGY";
const ENV_RUSTUP_PATH: &str = "MCP_RUST_TOOLS_RUSTUP_PATH";
const ENV_DIRECT_PATH: &str = "MCP_RUST_TOOLS_DIRECT_PATH";

/// rust-analyzer を起動するための基本設定。
#[derive(Debug, Clone)]
pub struct AnalyzerConfig {
    /// ワークスペースルート。
    pub workspace_root: PathBuf,
    /// 使用するツールチェーン設定。
    pub toolchain: ToolchainConfig,
    /// プロセス起動モード。
    pub launcher: LauncherConfig,
}

impl AnalyzerConfig {
    /// 環境変数を読み取り、既定値を組み合わせた設定を生成する。
    pub fn from_env(workspace_root: PathBuf) -> Result<Self> {
        let environment = resolve_environment_from_env()?;
        let strategy = resolve_strategy_from_env(environment)?;
        Ok(Self {
            workspace_root,
            toolchain: ToolchainConfig {
                channel: None,
                ensure_rust_analyzer: true,
            },
            launcher: LauncherConfig::new(environment, strategy),
        })
    }

    /// 必須項目の検証を行い、整形済み設定を生成する。
    pub fn validate(mut self) -> Result<Self> {
        if !self.workspace_root.exists() {
            return Err(Error::Config(format!(
                "workspace does not exist: {}",
                self.workspace_root.display()
            )));
        }
        if !self.workspace_root.is_dir() {
            return Err(Error::Config(format!(
                "workspace must be a directory: {}",
                self.workspace_root.display()
            )));
        }
        self.launcher.validate()?;
        let resolved_toolchain = self
            .toolchain
            .resolve(&self.workspace_root, &self.launcher)?;
        self.toolchain = resolved_toolchain;
        Ok(self)
    }
}

/// rust-toolchain.toml から読み取られる情報。
#[derive(Debug, Clone, Default)]
pub struct ToolchainConfig {
    /// `nightly-2025-10-01` などのチャンネル名。
    pub channel: Option<String>,
    /// `rust-analyzer` コンポーネントが有効化されているかどうか。
    pub ensure_rust_analyzer: bool,
}

impl ToolchainConfig {
    /// チャンネルが未指定の場合のフォールバック。
    pub fn channel_or_default(&self) -> &str {
        self.channel.as_deref().unwrap_or("stable")
    }

    /// rustup / rust-toolchain.toml を用いて不足情報を補完する。
    pub fn resolve(self, workspace_root: &Path, launcher: &LauncherConfig) -> Result<Self> {
        match launcher.strategy() {
            LaunchStrategy::Rustup { command_path } => {
                resolve_with_rustup(self, workspace_root, command_path)
            }
            LaunchStrategy::Direct { .. } => self.resolve_from_toolchain_file(workspace_root),
        }
    }

    fn resolve_from_toolchain_file(mut self, workspace_root: &Path) -> Result<Self> {
        let need_channel = self.channel.is_none();
        if !need_channel {
            return Ok(self);
        }

        let spec = match RustToolchainSpec::load(workspace_root)? {
            Some(spec) => spec,
            None => {
                self.channel.get_or_insert_with(|| "stable".to_string());
                return Ok(self);
            }
        };

        if let Some(channel) = spec.channel {
            self.channel = Some(channel);
        } else {
            return Err(Error::Config(
                "rust-toolchain.toml does not contain a channel entry".into(),
            ));
        }

        Ok(self)
    }
}

/// rust-analyzer の起動設定。
#[derive(Debug, Clone)]
pub struct LauncherConfig {
    environment: ExecutionEnvironment,
    strategy: LaunchStrategy,
}

impl LauncherConfig {
    /// 新しい設定を生成する。
    pub fn new(environment: ExecutionEnvironment, strategy: LaunchStrategy) -> Self {
        Self {
            environment,
            strategy,
        }
    }

    /// 既定の WSL + rustup 設定を生成する。
    pub fn wsl_rustup() -> Self {
        Self::new(
            ExecutionEnvironment::Wsl,
            LaunchStrategy::Rustup {
                command_path: PathBuf::from("rustup"),
            },
        )
    }

    /// 既定の Windows + rustup 設定を生成する。
    pub fn windows_rustup() -> Self {
        Self::new(
            ExecutionEnvironment::Windows,
            LaunchStrategy::Rustup {
                command_path: PathBuf::from("rustup.exe"),
            },
        )
    }

    /// 任意の環境で直接コマンドを起動する設定を生成する。
    pub fn direct(environment: ExecutionEnvironment, command_path: PathBuf) -> Self {
        Self::new(environment, LaunchStrategy::Direct { command_path })
    }

    /// 実行環境を返す。
    pub fn environment(&self) -> ExecutionEnvironment {
        self.environment
    }

    /// 起動戦略を返す。
    pub fn strategy(&self) -> &LaunchStrategy {
        &self.strategy
    }

    /// 追加チェックを行う。
    pub fn validate(&self) -> Result<()> {
        match &self.strategy {
            LaunchStrategy::Rustup { command_path } => validate_command_path(command_path, true),
            LaunchStrategy::Direct { command_path } => validate_command_path(command_path, true),
        }
    }
}

/// rust-analyzer を起動する実行環境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionEnvironment {
    /// WSL / Linux 上で起動する。
    Wsl,
    /// Windows 上で起動する。
    Windows,
}

impl ExecutionEnvironment {
    /// Windows 環境かどうかを返す。
    pub fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }
}

/// rust-analyzer の起動戦略。
#[derive(Debug, Clone)]
pub enum LaunchStrategy {
    /// `rustup run <channel> rust-analyzer(.exe)` を実行する。
    Rustup {
        /// 利用する `rustup` のコマンドまたはパス。
        command_path: PathBuf,
    },
    /// 任意のコマンドを直接実行する。
    Direct {
        /// 実行するコマンドのパス。
        command_path: PathBuf,
    },
}

impl LaunchStrategy {
    /// コマンドパスを取得する。
    pub fn command_path(&self) -> &Path {
        match self {
            LaunchStrategy::Rustup { command_path } => command_path,
            LaunchStrategy::Direct { command_path } => command_path,
        }
    }
}

fn validate_command_path(path: &Path, require_executable: bool) -> Result<()> {
    if !command_requires_fs_check(path) {
        return Ok(());
    }
    if !path.exists() {
        return Err(Error::Config(format!(
            "specified command does not exist: {}",
            path.display()
        )));
    }
    if require_executable && !is_executable(path) {
        return Err(Error::Config(format!(
            "specified command is not executable: {}",
            path.display()
        )));
    }
    Ok(())
}

fn command_requires_fs_check(path: &Path) -> bool {
    path.components().count() > 1
}

fn resolve_with_rustup(
    mut config: ToolchainConfig,
    workspace_root: &Path,
    command_path: &Path,
) -> Result<ToolchainConfig> {
    let working_dir = workspace_root.to_path_buf();
    let mut rustup_error = None;
    match query_active_toolchain(command_path, &working_dir) {
        Ok(toolchain) => {
            config.channel = Some(toolchain);
        }
        Err(err) => {
            rustup_error = Some(err);
            config = config.resolve_from_toolchain_file(workspace_root)?;
        }
    }

    if config.ensure_rust_analyzer
        && let Err(err) = query_rust_analyzer_path(command_path, &working_dir)
    {
        return Err(Error::Config(format!(
            "failed to run `rustup which rust-analyzer`: {err}"
        )));
    }

    if config.channel.is_none() {
        if let Some(err) = rustup_error {
            return Err(err);
        }
        return Err(Error::Config("failed to determine toolchain to use".into()));
    }

    Ok(config)
}

fn query_active_toolchain(command_path: &Path, working_dir: &Path) -> Result<String> {
    let output = Command::new(command_path)
        .arg("show")
        .arg("active-toolchain")
        .current_dir(working_dir)
        .output()
        .map_err(|err| {
            Error::Config(format!(
                "failed to run `rustup show active-toolchain`: {err}"
            ))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Config(format!(
            "`rustup show active-toolchain` exited with error: {stderr}"
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|err| {
        Error::Config(format!(
            "`rustup show active-toolchain` produced non UTF-8 output: {err}"
        ))
    })?;
    stdout
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed
                    .split_whitespace()
                    .next()
                    .map(|token| token.to_string())
            }
        })
        .ok_or_else(|| {
            Error::Config(
                "failed to parse toolchain from `rustup show active-toolchain` output".into(),
            )
        })
}

fn query_rust_analyzer_path(command_path: &Path, working_dir: &Path) -> Result<PathBuf> {
    let output = Command::new(command_path)
        .arg("which")
        .arg("rust-analyzer")
        .current_dir(working_dir)
        .output()
        .map_err(|err| {
            Error::Config(format!("failed to run `rustup which rust-analyzer`: {err}"))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Config(format!(
            "`rustup which rust-analyzer` exited with error: {stderr}"
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|err| {
        Error::Config(format!(
            "`rustup which rust-analyzer` produced non UTF-8 output: {err}"
        ))
    })?;
    let path = stdout.trim();
    if path.is_empty() {
        return Err(Error::Config(
            "`rustup which rust-analyzer` returned an empty path".into(),
        ));
    }
    Ok(PathBuf::from(path))
}

fn resolve_environment_from_env() -> Result<ExecutionEnvironment> {
    match env::var(ENV_RA_ENV) {
        Ok(value) => {
            let normalized = value.trim().to_ascii_lowercase();
            match normalized.as_str() {
                "" | "auto" => Ok(detect_execution_environment_auto()),
                "wsl" => Ok(ExecutionEnvironment::Wsl),
                "windows" => Ok(ExecutionEnvironment::Windows),
                _ => Err(Error::Config(format!(
                    "environment variable {ENV_RA_ENV} is invalid: {value}"
                ))),
            }
        }
        Err(env::VarError::NotPresent) => Ok(detect_execution_environment_auto()),
        Err(env::VarError::NotUnicode(_)) => Err(Error::Config(format!(
            "environment variable {ENV_RA_ENV} contains non UTF-8 data"
        ))),
    }
}

fn detect_execution_environment_auto() -> ExecutionEnvironment {
    #[cfg(windows)]
    {
        ExecutionEnvironment::Windows
    }

    #[cfg(not(windows))]
    {
        let _ = is_running_in_wsl();
        ExecutionEnvironment::Wsl
    }
}

fn is_running_in_wsl() -> bool {
    if env::var_os("WSL_DISTRO_NAME").is_some() || env::var_os("WSL_INTEROP").is_some() {
        return true;
    }
    if let Ok(content) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        let lowered = content.to_ascii_lowercase();
        if lowered.contains("microsoft") || lowered.contains("wsl") {
            return true;
        }
    }
    false
}

fn resolve_strategy_from_env(environment: ExecutionEnvironment) -> Result<LaunchStrategy> {
    let strategy_value = match env::var(ENV_RA_STRATEGY) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => String::new(),
        Err(env::VarError::NotUnicode(_)) => {
            return Err(Error::Config(format!(
                "environment variable {ENV_RA_STRATEGY} contains non UTF-8 data"
            )));
        }
    };
    let normalized = strategy_value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" | "rustup" => {
            let command = match env::var(ENV_RUSTUP_PATH) {
                Ok(value) => {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        return Err(Error::Config(format!(
                            "environment variable {ENV_RUSTUP_PATH} is empty"
                        )));
                    }
                    PathBuf::from(trimmed)
                }
                Err(env::VarError::NotPresent) => default_rustup_command(environment),
                Err(env::VarError::NotUnicode(_)) => {
                    return Err(Error::Config(format!(
                        "environment variable {ENV_RUSTUP_PATH} contains non UTF-8 data"
                    )));
                }
            };
            Ok(LaunchStrategy::Rustup {
                command_path: command,
            })
        }
        "direct" => {
            let direct = match env::var(ENV_DIRECT_PATH) {
                Ok(value) => {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        return Err(Error::Config(format!(
                            "environment variable {ENV_DIRECT_PATH} is empty"
                        )));
                    }
                    PathBuf::from(trimmed)
                }
                Err(env::VarError::NotPresent) => {
                    return Err(Error::Config(format!(
                        "environment variable {ENV_DIRECT_PATH} is not set"
                    )));
                }
                Err(env::VarError::NotUnicode(_)) => {
                    return Err(Error::Config(format!(
                        "environment variable {ENV_DIRECT_PATH} contains non UTF-8 data"
                    )));
                }
            };
            Ok(LaunchStrategy::Direct {
                command_path: direct,
            })
        }
        _ => Err(Error::Config(format!(
            "environment variable {ENV_RA_STRATEGY} is invalid: {strategy_value}"
        ))),
    }
}

fn default_rustup_command(environment: ExecutionEnvironment) -> PathBuf {
    if environment.is_windows() {
        PathBuf::from("rustup.exe")
    } else {
        PathBuf::from("rustup")
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(path) {
            let mode = metadata.permissions().mode();
            return mode & 0o111 != 0;
        }
        false
    }

    #[cfg(not(unix))]
    {
        path.exists()
    }
}

/// `rust-toolchain.toml` の情報を表すヘルパー。
#[derive(Debug, Default)]
struct RustToolchainSpec {
    channel: Option<String>,
}

impl RustToolchainSpec {
    /// 指定ワークスペースから `rust-toolchain.toml` を読み取る。
    fn load(workspace_root: &Path) -> Result<Option<Self>> {
        let path = workspace_root.join("rust-toolchain.toml");
        if !path.exists() {
            return Ok(None);
        }
        let content = fs::read_to_string(&path)
            .map_err(|err| Error::Config(format!("failed to read rust-toolchain.toml: {err}")))?;
        let value: toml::Value = content
            .parse()
            .map_err(|err| Error::Config(format!("failed to parse rust-toolchain.toml: {err}")))?;
        let toolchain_value = value.get("toolchain").ok_or_else(|| {
            Error::Config("rust-toolchain.toml does not contain a [toolchain] section".into())
        })?;
        match toolchain_value {
            toml::Value::Table(table) => Ok(Some(Self::from_table(table))),
            toml::Value::String(channel) => Ok(Some(Self {
                channel: Some(channel.trim().to_string()),
            })),
            _ => Err(Error::Config(
                "rust-toolchain.toml has an invalid toolchain section format".into(),
            )),
        }
    }

    fn from_table(table: &toml::value::Table) -> Self {
        let channel = table
            .get("channel")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string());
        Self { channel }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};
    use tempfile::TempDir;

    fn write_toolchain(dir: &Path, content: &str) {
        let path = dir.join("rust-toolchain.toml");
        fs::write(&path, content).expect("write rust-toolchain.toml");
    }

    #[test]
    fn resolve_reads_channel_from_toolchain_file() {
        let temp = TempDir::new().expect("tempdir");
        write_toolchain(
            temp.path(),
            r#"[toolchain]
channel = "nightly-2025-01-01"
components = ["rust-analyzer", "clippy"]
"#,
        );
        let config = ToolchainConfig {
            channel: None,
            ensure_rust_analyzer: true,
        };
        let resolved = config
            .resolve_from_toolchain_file(temp.path())
            .expect("resolve config");
        assert_eq!(resolved.channel.as_deref(), Some("nightly-2025-01-01"));
    }

    #[test]
    fn resolve_falls_back_to_stable_when_not_required() {
        let temp = TempDir::new().expect("tempdir");
        let config = ToolchainConfig {
            channel: None,
            ensure_rust_analyzer: false,
        };
        let resolved = config
            .resolve_from_toolchain_file(temp.path())
            .expect("resolve without toolchain file");
        assert_eq!(resolved.channel_or_default(), "stable");
    }

    #[test]
    fn resolve_without_toolchain_file_and_ensure_flag() {
        let temp = TempDir::new().expect("tempdir");
        let config = ToolchainConfig {
            channel: None,
            ensure_rust_analyzer: true,
        };
        let resolved = config
            .resolve_from_toolchain_file(temp.path())
            .expect("resolve without toolchain file even when ensure flag is set");
        assert_eq!(resolved.channel_or_default(), "stable");
        assert!(resolved.ensure_rust_analyzer);
    }

    #[test]
    fn from_env_defaults_to_wsl_rustup() {
        with_env_lock(|| {
            clear_env();
            unsafe {
                // SAFETY: テスト内で一時的に環境変数を変更し、直後に必ず `clear_env` で元に戻す。
                env::set_var(ENV_RA_ENV, "wsl");
            }
            let temp = TempDir::new().expect("tempdir");
            let config =
                AnalyzerConfig::from_env(temp.path().to_path_buf()).expect("from_env should work");
            assert_eq!(config.launcher.environment(), ExecutionEnvironment::Wsl);
            match config.launcher.strategy() {
                LaunchStrategy::Rustup { command_path } => {
                    assert_eq!(command_path, &PathBuf::from("rustup"));
                }
                other => panic!("expected rustup strategy, got {other:?}"),
            }
            clear_env();
        });
    }

    #[test]
    fn from_env_direct_requires_command_path() {
        with_env_lock(|| {
            clear_env();
            unsafe {
                // SAFETY: テスト内で一時的に環境変数を変更し、直後に必ず `clear_env` で元に戻す。
                env::set_var(ENV_RA_ENV, "wsl");
                env::set_var(ENV_RA_STRATEGY, "direct");
            }
            let temp = TempDir::new().expect("tempdir");
            let err = AnalyzerConfig::from_env(temp.path().to_path_buf())
                .expect_err("direct strategy without path should error");
            match err {
                Error::Config(message) => {
                    assert!(
                        message.contains(ENV_DIRECT_PATH),
                        "unexpected message: {message}"
                    );
                }
                other => panic!("expected config error, got {other:?}"),
            }
            clear_env();
        });
    }

    fn with_env_lock<F: FnOnce()>(f: F) {
        static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = ENV_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .expect("lock");
        f();
    }

    fn clear_env() {
        for key in [
            ENV_RA_ENV,
            ENV_RA_STRATEGY,
            ENV_RUSTUP_PATH,
            ENV_DIRECT_PATH,
        ] {
            unsafe {
                // SAFETY: テスト終了時に環境変数を既定状態へ戻すための操作であり、副作用はテストスコープに限定される。
                env::remove_var(key);
            }
        }
    }
}
