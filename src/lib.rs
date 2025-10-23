//! MCP サーバー本体のモジュール構成。
//!
//! 現時点では AnalyzerSession を中心に土台となる要素を配置し、
//! MVP ツール（definition/references/hover）の実装に備える。

pub mod analyzer;
pub mod lsp;
pub mod mcp;
pub mod util;

/// ライブラリ共通の結果型。
pub type Result<T> = std::result::Result<T, crate::Error>;

/// ライブラリ共通のエラー。
#[derive(thiserror::Error, Debug)]
pub enum Error {
    /// 設定値が不足または無効な場合。
    #[error("configuration error: {0}")]
    Config(String),
    /// AnalyzerSession まわりで発生する汎用エラー。
    #[error("analyzer error: {0}")]
    Analyzer(String),
    /// 予期せぬ内部エラー。
    #[error("internal error: {0}")]
    Internal(String),
}
