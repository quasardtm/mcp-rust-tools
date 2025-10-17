//! LSP レスポンスの抽象化。

use serde::{Deserialize, Serialize};

/// LSP の位置情報。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Location {
    #[serde(rename = "uri")]
    pub uri: String,
    pub range: Range,
}

/// LSP の範囲。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

/// LSP の位置。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

/// `textDocument/hover` のレスポンス。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Hover {
    pub contents: HoverContents,
}

/// Hover の内容。Markdown やプレーンテキストの可能性がある。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum HoverContents {
    /// Markdown 等のマークアップ付きコンテンツ。
    Markup(MarkupContent),
    /// 単一の文字列。
    String(String),
    /// 文字列リスト（`MarkedString[]`）。
    Strings(Vec<String>),
}

/// マークアップ付きの hover コンテンツ。
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct MarkupContent {
    pub kind: String,
    pub value: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn location_can_be_deserialized() {
        let value = json!({
            "uri": "file:///src/lib.rs",
            "range": {
                "start": { "line": 1, "character": 2 },
                "end": { "line": 1, "character": 5 }
            }
        });
        let location: Location = serde_json::from_value(value).expect("location");
        assert_eq!(location.uri, "file:///src/lib.rs");
        assert_eq!(location.range.start.line, 1);
    }

    #[test]
    fn hover_markup_content_can_be_deserialized() {
        let value = json!({
            "contents": {
                "kind": "markdown",
                "value": "```rust\nfn example() {}\n```"
            }
        });
        let hover: Hover = serde_json::from_value(value).expect("hover");
        match hover.contents {
            HoverContents::Markup(markup) => {
                assert_eq!(markup.kind, "markdown");
            }
            _ => panic!("expected markup"),
        }
    }

    #[test]
    fn hover_plain_string_can_be_deserialized() {
        let value = json!({
            "contents": "String hover"
        });
        let hover: Hover = serde_json::from_value(value).expect("hover");
        assert!(matches!(hover.contents, HoverContents::String(_)));
    }
}
