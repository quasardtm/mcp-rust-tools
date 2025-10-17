//! AnalyzerSession の起動に必要な設定値。

use std::fs;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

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
    /// 必須項目の検証を行い、整形済み設定を生成する。
    pub fn validate(mut self) -> Result<Self> {
        if !self.workspace_root.exists() {
            return Err(Error::Config(format!(
                "ワークスペースが存在しません: {}",
                self.workspace_root.display()
            )));
        }
        if !self.workspace_root.is_dir() {
            return Err(Error::Config(format!(
                "ワークスペースはディレクトリである必要があります: {}",
                self.workspace_root.display()
            )));
        }
        self.launcher.validate()?;
        let resolved_toolchain = self
            .toolchain
            .resolve_from_workspace(&self.workspace_root)?;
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

    /// ワークスペースの `rust-toolchain.toml` を参照して不足情報を補完する。
    pub fn resolve_from_workspace(self, workspace_root: &Path) -> Result<Self> {
        let mut config = self;
        let need_channel = config.channel.is_none();
        let need_component_check = config.ensure_rust_analyzer;

        if !need_channel && !need_component_check {
            return Ok(config);
        }

        let spec = match RustToolchainSpec::load(workspace_root) {
            Ok(spec) => spec,
            Err(err) => {
                if need_component_check {
                    return Err(err);
                }
                if need_channel {
                    config.channel.get_or_insert_with(|| "stable".to_string());
                }
                return Ok(config);
            }
        };

        if need_channel {
            let channel = spec.channel.as_deref().ok_or_else(|| {
                Error::Config("rust-toolchain.toml に channel が見つかりません".into())
            })?;
            config.channel = Some(channel.to_string());
        }

        if need_component_check && !spec.contains_component("rust-analyzer") {
            return Err(Error::Config(
                "`rust-toolchain.toml` の components に rust-analyzer が含まれていません".into(),
            ));
        }

        Ok(config)
    }
}

/// rust-analyzer の起動モード。
#[derive(Debug, Clone)]
pub struct LauncherConfig {
    kind: LauncherKind,
}

impl LauncherConfig {
    /// WSL 内で `rustup run` を用いる。
    pub fn wsl() -> Self {
        Self {
            kind: LauncherKind::WslRustup,
        }
    }

    /// Windows 側で PowerShell スクリプトから起動する。
    pub fn windows(script_path: PathBuf) -> Self {
        Self {
            kind: LauncherKind::WindowsProcess { script_path },
        }
    }

    /// 任意のコマンドを直接実行する。
    pub fn direct(command_path: PathBuf) -> Self {
        Self {
            kind: LauncherKind::Direct { command_path },
        }
    }

    /// 内部判定用の参照。
    pub fn kind(&self) -> &LauncherKind {
        &self.kind
    }

    /// 追加チェックを行う。
    pub fn validate(&self) -> Result<()> {
        match &self.kind {
            LauncherKind::WslRustup => Ok(()),
            LauncherKind::WindowsProcess { script_path } => {
                if !script_path.exists() {
                    return Err(Error::Config(format!(
                        "Windows ランチャースクリプトが存在しません: {}",
                        script_path.display()
                    )));
                }
                if !is_executable(script_path) {
                    return Err(Error::Config(format!(
                        "Windows ランチャースクリプトに実行権限がありません: {}",
                        script_path.display()
                    )));
                }
                Ok(())
            }
            LauncherKind::Direct { command_path } => {
                if !command_path.exists() {
                    return Err(Error::Config(format!(
                        "指定されたコマンドが存在しません: {}",
                        command_path.display()
                    )));
                }
                if !is_executable(command_path) {
                    return Err(Error::Config(format!(
                        "指定されたコマンドに実行権限がありません: {}",
                        command_path.display()
                    )));
                }
                Ok(())
            }
        }
    }
}

/// rust-analyzer をどの環境で起動するか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherKind {
    /// WSL 内で `rustup` 経由実行する。
    WslRustup,
    /// Windows 側の `rust-analyzer.exe` を PowerShell 経由で起動する。
    WindowsProcess {
        /// PowerShell スクリプトのパス。
        script_path: PathBuf,
    },
    /// 直接実行するバイナリ。
    Direct {
        /// 実行するコマンドのパス。
        command_path: PathBuf,
    },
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
    components: Vec<String>,
}

impl RustToolchainSpec {
    /// 指定ワークスペースから `rust-toolchain.toml` を読み取る。
    fn load(workspace_root: &Path) -> Result<Self> {
        let path = workspace_root.join("rust-toolchain.toml");
        if !path.exists() {
            return Err(Error::Config(format!(
                "{} に rust-toolchain.toml が存在しません",
                workspace_root.display()
            )));
        }
        let content = fs::read_to_string(&path).map_err(|err| {
            Error::Config(format!(
                "rust-toolchain.toml の読み込みに失敗しました: {err}"
            ))
        })?;
        let value: toml::Value = content.parse().map_err(|err| {
            Error::Config(format!("rust-toolchain.toml のパースに失敗しました: {err}"))
        })?;
        let toolchain_value = value.get("toolchain").ok_or_else(|| {
            Error::Config("rust-toolchain.toml に [toolchain] セクションが存在しません".into())
        })?;
        match toolchain_value {
            toml::Value::Table(table) => Ok(Self::from_table(table)),
            toml::Value::String(channel) => Ok(Self {
                channel: Some(channel.trim().to_string()),
                ..Default::default()
            }),
            _ => Err(Error::Config(
                "rust-toolchain.toml の toolchain セクションの形式が不正です".into(),
            )),
        }
    }

    fn from_table(table: &toml::value::Table) -> Self {
        let channel = table
            .get("channel")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string());
        let components = table
            .get("components")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            channel,
            components,
        }
    }

    fn contains_component(&self, name: &str) -> bool {
        self.components
            .iter()
            .any(|component| component.eq_ignore_ascii_case(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn write_toolchain(dir: &Path, content: &str) {
        let path = dir.join("rust-toolchain.toml");
        fs::write(&path, content).expect("write rust-toolchain.toml");
    }

    #[test]
    fn resolve_reads_channel_and_validates_component() {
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
            .resolve_from_workspace(temp.path())
            .expect("resolve config");
        assert_eq!(resolved.channel.as_deref(), Some("nightly-2025-01-01"));
    }

    #[test]
    fn resolve_errors_when_component_missing() {
        let temp = TempDir::new().expect("tempdir");
        write_toolchain(
            temp.path(),
            r#"[toolchain]
channel = "stable"
components = ["rustfmt"]
"#,
        );
        let config = ToolchainConfig {
            channel: None,
            ensure_rust_analyzer: true,
        };
        let err = config
            .resolve_from_workspace(temp.path())
            .expect_err("missing component should error");
        assert!(
            matches!(err, Error::Config(ref message) if message.contains("rust-analyzer")),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn resolve_falls_back_to_stable_when_not_required() {
        let temp = TempDir::new().expect("tempdir");
        let config = ToolchainConfig {
            channel: None,
            ensure_rust_analyzer: false,
        };
        let resolved = config
            .resolve_from_workspace(temp.path())
            .expect("resolve without toolchain file");
        assert_eq!(resolved.channel_or_default(), "stable");
    }
}
