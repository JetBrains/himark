// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The position conversion for a language server that does not
//! accept utf-8 positions. The AHP wire carries utf-8 code units
//! within the line (docs/ahp/ahp-lsp.md §4). A server that answers no
//! `positionEncoding`, or `utf-16`, counts utf-16 code units: the
//! IntelliJ server does. The conversion needs the text of the line a
//! position names, so every entry point takes a text source.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// utf-8 columns of the wire → utf-16 columns of the server.
    ToServer,
    /// utf-16 columns of the server → utf-8 columns of the wire.
    ToClient,
}

/// The texts of one conversion, read once per uri. `None` in the
/// cache = no conversion for that document: it has no text, or it is
/// ASCII, where the two encodings agree.
pub(crate) struct Texts<'a> {
    source: &'a dyn Fn(&str) -> Option<Arc<str>>,
    cache: HashMap<String, Option<(Arc<str>, Vec<usize>)>>,
}

impl<'a> Texts<'a> {
    pub(crate) fn new(source: &'a dyn Fn(&str) -> Option<Arc<str>>) -> Texts<'a> {
        Texts {
            source,
            cache: HashMap::new(),
        }
    }

    fn line(&mut self, uri: &str, line: usize) -> Option<&str> {
        let source = self.source;
        self.cache
            .entry(uri.to_owned())
            .or_insert_with(|| {
                source(uri).filter(|text| !text.is_ascii()).map(|text| {
                    let starts = line_starts(&text);
                    (text, starts)
                })
            })
            .as_ref()
            .and_then(|(text, starts)| line_of(text, starts, line))
    }
}

pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// The content of a line, without its terminator.
pub(crate) fn line_of<'t>(text: &'t str, starts: &[usize], line: usize) -> Option<&'t str> {
    starts.get(line).map(|start| {
        let end = starts.get(line + 1).map_or(text.len(), |next| next - 1);
        text[*start..end]
            .strip_suffix('\r')
            .unwrap_or(&text[*start..end])
    })
}

/// A utf-8 column to the utf-16 column of the same place. A column
/// past the line end, or inside a character, clamps to a boundary.
pub(crate) fn utf8_to_utf16(line: &str, column: usize) -> usize {
    let mut boundary = column.min(line.len());
    while !line.is_char_boundary(boundary) {
        boundary -= 1;
    }
    line[..boundary].chars().map(char::len_utf16).sum()
}

pub(crate) fn utf16_to_utf8(line: &str, column: usize) -> usize {
    let mut units = 0;
    line.char_indices()
        .find(|(_, character)| {
            let here = units >= column;
            units += character.len_utf16();
            here
        })
        .map_or(line.len(), |(at, _)| at)
}

fn convert_column(line: &str, column: usize, direction: Direction) -> usize {
    match direction {
        Direction::ToServer => utf8_to_utf16(line, column),
        Direction::ToClient => utf16_to_utf8(line, column),
    }
}

fn position_of(map: &serde_json::Map<String, Value>) -> Option<(usize, usize)> {
    (map.len() == 2)
        .then(|| {
            map.get("line")
                .and_then(Value::as_u64)
                .zip(map.get("character").and_then(Value::as_u64))
        })
        .flatten()
        .map(|(line, character)| (line as usize, character as usize))
}

/// Convert every LSP `Position` inside `value`. A position belongs to
/// the document that the nearest enclosing object names: `uri`,
/// `textDocument.uri`, the key of a `changes` map, or `targetUri` for
/// the `target*` members of a `LocationLink`. `uri` is the document of
/// the request, which a position with no nearer name belongs to.
pub(crate) fn convert(
    value: &mut Value,
    uri: Option<&str>,
    direction: Direction,
    texts: &mut Texts,
) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| convert(item, uri, direction, texts)),
        Value::Object(map) => match (position_of(map), uri) {
            (Some((line, character)), Some(uri)) => {
                if let Some(text) = texts.line(uri, line) {
                    map.insert(
                        "character".to_owned(),
                        Value::from(convert_column(text, character, direction)),
                    );
                }
            }
            (Some(_), None) => {}
            (None, _) => {
                let own = map
                    .get("uri")
                    .and_then(Value::as_str)
                    .or_else(|| map.pointer_str("textDocument", "uri"))
                    .map(str::to_owned);
                let target = map
                    .get("targetUri")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let inherited = own.as_deref().or(uri);
                map.iter_mut().for_each(|(key, member)| {
                    match (key.as_str(), member, target.as_deref()) {
                        ("changes", Value::Object(per_uri), _) => {
                            per_uri.iter_mut().for_each(|(document, edits)| {
                                convert(edits, Some(document.as_str()), direction, texts)
                            })
                        }
                        (key, member, Some(target)) if key.starts_with("target") => {
                            convert(member, Some(target), direction, texts)
                        }
                        (_, member, _) => convert(member, inherited, direction, texts),
                    }
                });
            }
        },
        _ => {}
    }
}

trait PointerStr {
    fn pointer_str(&self, object: &str, key: &str) -> Option<&str>;
}

impl PointerStr for serde_json::Map<String, Value> {
    fn pointer_str(&self, object: &str, key: &str) -> Option<&str> {
        self.get(object)
            .and_then(|inner| inner.get(key))
            .and_then(Value::as_str)
    }
}

/// Convert the relative encoding of `SemanticTokens.data` from the
/// utf-16 columns of the server to utf-8: five integers per token,
/// `deltaLine`, `deltaStart`, `length`, type, modifiers.
pub(crate) fn convert_semantic_tokens(data: &mut [Value], text: &str) {
    let starts = line_starts(text);
    let (mut line, mut start16, mut start8) = (0usize, 0usize, 0usize);
    data.chunks_exact_mut(5).for_each(|token| {
        let delta_line = token[0].as_u64().unwrap_or(0) as usize;
        let delta_start = token[1].as_u64().unwrap_or(0) as usize;
        let length = token[2].as_u64().unwrap_or(0) as usize;
        let same_line = delta_line == 0;
        line += delta_line;
        let previous8 = if same_line { start8 } else { 0 };
        start16 = if same_line {
            start16 + delta_start
        } else {
            delta_start
        };
        let content = line_of(text, &starts, line).unwrap_or_default();
        start8 = utf16_to_utf8(content, start16);
        let end8 = utf16_to_utf8(content, start16 + length);
        token[1] = Value::from(start8 - previous8.min(start8));
        token[2] = Value::from(end8.saturating_sub(start8));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TEXT: &str = "let a = 1;\nlet é = \"😀\"; x\nend";

    fn source(uri: &str) -> Option<Arc<str>> {
        (uri == "file:///a").then(|| Arc::from(TEXT))
    }

    #[test]
    fn columns_convert_both_ways() {
        let line = "let é = \"😀\"; x";
        // `x` sits after é (2 bytes, 1 unit) and 😀 (4 bytes, 2 units).
        let utf8 = line.find('x').unwrap();
        assert_eq!(utf8, 17);
        assert_eq!(utf8_to_utf16(line, utf8), 14);
        assert_eq!(utf16_to_utf8(line, 14), utf8);
        assert_eq!(utf8_to_utf16(line, 999), line.encode_utf16().count());
        assert_eq!(utf16_to_utf8(line, 999), line.len());
        // A column inside a character clamps to its start.
        assert_eq!(utf8_to_utf16(line, 5), 4);
    }

    #[test]
    fn request_positions_use_the_request_document() {
        let mut params = json!({
            "textDocument": {"uri": "file:///a"},
            "position": {"line": 1, "character": 17},
        });
        convert(
            &mut params,
            None,
            Direction::ToServer,
            &mut Texts::new(&source),
        );
        assert_eq!(params["position"]["character"], 14);
    }

    #[test]
    fn result_positions_follow_the_nearest_uri() {
        let mut result = json!([
            {"uri": "file:///a", "range": {"start": {"line": 1, "character": 14},
                                             "end": {"line": 1, "character": 15}}},
            {"uri": "file:///ascii", "range": {"start": {"line": 1, "character": 14},
                                                 "end": {"line": 1, "character": 15}}},
            {"targetUri": "file:///a",
             "originSelectionRange": {"start": {"line": 1, "character": 14}, "end": {"line": 1, "character": 14}},
             "targetSelectionRange": {"start": {"line": 1, "character": 14}, "end": {"line": 1, "character": 14}}},
        ]);
        convert(
            &mut result,
            Some("file:///other"),
            Direction::ToClient,
            &mut Texts::new(&source),
        );
        assert_eq!(result[0]["range"]["start"]["character"], 17);
        assert_eq!(result[0]["range"]["end"]["character"], 18);
        assert_eq!(result[1]["range"]["start"]["character"], 14);
        assert_eq!(result[2]["targetSelectionRange"]["start"]["character"], 17);
        assert_eq!(result[2]["originSelectionRange"]["start"]["character"], 14);
    }

    #[test]
    fn workspace_edit_changes_are_keyed_by_uri() {
        let mut edit = json!({"changes": {"file:///a": [
            {"range": {"start": {"line": 1, "character": 14}, "end": {"line": 1, "character": 15}},
             "newText": "y"}]}});
        convert(
            &mut edit,
            None,
            Direction::ToClient,
            &mut Texts::new(&source),
        );
        assert_eq!(
            edit["changes"]["file:///a"][0]["range"]["start"]["character"],
            17
        );
    }

    #[test]
    fn semantic_tokens_convert_in_the_relative_encoding() {
        // Line 1: `é` at utf-16 4 (len 1), `x` at utf-16 14 (len 1);
        // line 2: `end` at 0.
        let mut data: Vec<Value> = [1, 4, 1, 0, 0, 0, 10, 1, 0, 0, 1, 0, 3, 0, 0]
            .into_iter()
            .map(Value::from)
            .collect();
        convert_semantic_tokens(&mut data, TEXT);
        let numbers: Vec<u64> = data.iter().map(|value| value.as_u64().unwrap()).collect();
        // `é` at utf-8 4 (len 2); `x` at utf-8 17, delta 13.
        assert_eq!(numbers, [1, 4, 2, 0, 0, 0, 13, 1, 0, 0, 1, 0, 3, 0, 0]);
    }
}
