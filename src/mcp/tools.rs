//! MCP ツールの入力パラメータと LSP への変換ヘルパー。

use schemars::JsonSchema;
use serde::Deserialize;

use crate::lsp::requests;

/// `definition` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct DefinitionInput {
    /// 解析対象の URI。
    pub uri: String,
    /// 行番号（0 始まり）。
    pub line: u32,
    /// 桁番号（0 始まり）。
    pub character: u32,
}

impl DefinitionInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::DefinitionParams {
        requests::definition_params(&self.uri, self.line, self.character)
    }
}

/// `references` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct ReferencesInput {
    /// 対象 URI。
    pub uri: String,
    /// 行番号。
    pub line: u32,
    /// 桁番号。
    pub character: u32,
    /// 宣言を含めるかどうか。
    #[serde(default = "default_include_declaration")]
    pub include_declaration: bool,
}

impl ReferencesInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::ReferencesParams {
        requests::references_params(
            &self.uri,
            self.line,
            self.character,
            self.include_declaration,
        )
    }
}

/// `hover` ツールの入力。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq, JsonSchema)]
pub struct HoverInput {
    /// 対象 URI。
    pub uri: String,
    /// 行番号。
    pub line: u32,
    /// 桁番号。
    pub character: u32,
}

impl HoverInput {
    /// LSP パラメータへ変換する。
    pub fn to_lsp_params(&self) -> requests::HoverParams {
        requests::hover_params(&self.uri, self.line, self.character)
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
        assert_eq!(value["position"]["line"], 5);
        assert_eq!(value["position"]["character"], 12);
    }

    #[test]
    fn references_input_defaults_include_declaration() {
        let input_json = json!({
            "uri": "file:///src/lib.rs",
            "line": 0,
            "character": 0
        });
        let input: ReferencesInput = serde_json::from_value(input_json).expect("references");
        assert!(input.include_declaration);
    }

    #[test]
    fn hover_input_serializes_to_position() {
        let input = HoverInput {
            uri: "file:///src/lib.rs".into(),
            line: 1,
            character: 3,
        };
        let params = input.to_lsp_params();
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(value["position"]["line"], 1);
        assert_eq!(value["position"]["character"], 3);
    }
}
