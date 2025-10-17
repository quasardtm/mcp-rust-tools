//! LSP リクエストのパラメータ定義。

use serde::Serialize;

/// `textDocument` フィールドに渡す識別子。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TextDocumentIdentifier {
    /// `file://` 形式または絶対パスを含む URI。
    #[serde(rename = "uri")]
    pub uri: String,
}

impl TextDocumentIdentifier {
    /// URI を受け取って識別子を生成する。
    pub fn new(uri: impl Into<String>) -> Self {
        Self { uri: uri.into() }
    }
}

/// LSP の `Position` を表す。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Position {
    /// 0 始まりの行番号。
    pub line: u32,
    /// 0 始まりの桁番号。
    pub character: u32,
}

impl Position {
    /// 行と桁から位置を生成する。
    pub fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// `textDocument/definition` 用のパラメータ。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DefinitionParams {
    #[serde(rename = "textDocument")]
    pub text_document: TextDocumentIdentifier,
    pub position: Position,
}

/// `textDocument/references` 用のパラメータ。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReferencesParams {
    #[serde(rename = "textDocument")]
    pub text_document: TextDocumentIdentifier,
    pub position: Position,
    pub context: ReferenceContext,
}

/// 参照検索時の追加情報。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceContext {
    pub include_declaration: bool,
}

/// `textDocument/hover` 用のパラメータ。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HoverParams {
    #[serde(rename = "textDocument")]
    pub text_document: TextDocumentIdentifier,
    pub position: Position,
}

/// `textDocument/definition` 向けパラメータを生成する。
pub fn definition_params(uri: &str, line: u32, character: u32) -> DefinitionParams {
    DefinitionParams {
        text_document: TextDocumentIdentifier::new(uri),
        position: Position::new(line, character),
    }
}

/// `textDocument/references` 向けパラメータを生成する。
pub fn references_params(
    uri: &str,
    line: u32,
    character: u32,
    include_declaration: bool,
) -> ReferencesParams {
    ReferencesParams {
        text_document: TextDocumentIdentifier::new(uri),
        position: Position::new(line, character),
        context: ReferenceContext {
            include_declaration,
        },
    }
}

/// `textDocument/hover` 向けパラメータを生成する。
pub fn hover_params(uri: &str, line: u32, character: u32) -> HoverParams {
    HoverParams {
        text_document: TextDocumentIdentifier::new(uri),
        position: Position::new(line, character),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn definition_params_are_serialized_as_expected() {
        let params = definition_params("file:///a.rs", 3, 7);
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(value["textDocument"]["uri"], "file:///a.rs");
        assert_eq!(value["position"]["line"], 3);
        assert_eq!(value["position"]["character"], 7);
    }

    #[test]
    fn references_params_toggle_declaration_flag() {
        let params = references_params("file:///a.rs", 0, 0, false);
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(
            value["context"]["includeDeclaration"],
            serde_json::Value::Bool(false)
        );
    }

    #[test]
    fn hover_params_match_definition_shape() {
        let params = hover_params("file:///src/lib.rs", 1, 2);
        let value = serde_json::to_value(&params).expect("serialize");
        assert_eq!(value["textDocument"]["uri"], "file:///src/lib.rs");
        assert_eq!(value["position"]["line"], 1);
        assert_eq!(value["position"]["character"], 2);
    }
}
