//! MCP ツールの入力パラメータと LSP への変換ヘルパー。

use schemars::JsonSchema;
use serde::Deserialize;

use crate::lsp::requests;

/// `definition` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct DefinitionInput {
    /// 解析対象の URI。
    pub uri: String,
    /// 行番号（1 始まり）。
    pub line: u32,
    /// 桁番号（1 始まり）。
    pub character: u32,
}

impl DefinitionInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::DefinitionParams {
        let line = self.line.saturating_sub(1);
        let character = self.character.saturating_sub(1);
        requests::definition_params(&self.uri, line, character)
    }
}

/// `references` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct ReferencesInput {
    /// 対象 URI。
    pub uri: String,
    /// 行番号（1 始まり）。
    pub line: u32,
    /// 桁番号（1 始まり）。
    pub character: u32,
    /// 宣言を含めるかどうか。
    #[serde(default = "default_include_declaration")]
    pub include_declaration: bool,
}

impl ReferencesInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::ReferencesParams {
        let line = self.line.saturating_sub(1);
        let character = self.character.saturating_sub(1);
        requests::references_params(&self.uri, line, character, self.include_declaration)
    }
}

/// `hover` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct HoverInput {
    /// 対象 URI。
    pub uri: String,
    /// 行番号（1 始まり）。
    pub line: u32,
    /// 桁番号（1 始まり）。
    pub character: u32,
}

impl HoverInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::HoverParams {
        let line = self.line.saturating_sub(1);
        let character = self.character.saturating_sub(1);
        requests::hover_params(&self.uri, line, character)
    }
}

fn default_include_declaration() -> bool {
    true
}

/// パス変換方向。
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResolvePathDirection {
    /// 入力から自動判定する。
    Auto,
    /// WSL 形式へ変換する。
    ToWsl,
    /// Windows 形式へ変換する。
    ToWindows,
}

impl Default for ResolvePathDirection {
    fn default() -> Self {
        Self::Auto
    }
}

/// `workspace_resolve_path` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(default)]
pub struct ResolvePathInput {
    /// 変換対象のパス文字列。
    pub input: String,
    /// 変換方向の指定。未指定時は自動判定。
    pub direction: ResolvePathDirection,
}

impl Default for ResolvePathInput {
    fn default() -> Self {
        Self {
            input: String::new(),
            direction: ResolvePathDirection::Auto,
        }
    }
}

/// `ra_control_reload` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema, Default)]
#[serde(default)]
pub struct ReloadInput {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn definition_input_converts_to_lsp_params() {
        let input = DefinitionInput {
            uri: "file:///src/main.rs".into(),
            line: 5,
            character: 12,
        };
        let params = input.to_lsp_params();
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(value["textDocument"]["uri"], "file:///src/main.rs");
        assert_eq!(value["position"]["line"], 4);
        assert_eq!(value["position"]["character"], 11);
    }

    #[test]
    fn references_input_defaults_include_declaration() {
        let input_json = json!({
            "uri": "file:///src/lib.rs",
            "line": 1,
            "character": 1
        });
        let input: ReferencesInput = serde_json::from_value(input_json).expect("references");
        assert!(input.include_declaration);
    }

    #[test]
    fn hover_input_serializes_to_position() {
        let input = HoverInput {
            uri: "file:///src/lib.rs".into(),
            line: 2,
            character: 4,
        };
        let params = input.to_lsp_params();
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(value["position"]["line"], 1);
        assert_eq!(value["position"]["character"], 3);
    }

    #[test]
    fn resolve_path_defaults_to_auto_direction() {
        let json = json!({
            "input": "C:/dev/project"
        });
        let input: ResolvePathInput = serde_json::from_value(json).expect("resolve path");
        assert_eq!(input.direction, ResolvePathDirection::Auto);
    }

    #[test]
    fn reload_input_deserializes_from_empty_object() {
        let input: ReloadInput = serde_json::from_value(json!({})).expect("reload input");
        assert_eq!(input, ReloadInput::default());
    }
}
