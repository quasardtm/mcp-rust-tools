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
}
