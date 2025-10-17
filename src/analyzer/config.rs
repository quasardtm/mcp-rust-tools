//! AnalyzerSession の起動に必要な設定値。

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
    pub fn validate(self) -> Result<Self> {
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
        Ok(Self { ..self })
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
