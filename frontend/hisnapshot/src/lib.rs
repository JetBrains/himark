// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Rust values a script reads in place (docs/scripting-api.md,
//! "Reading and waiting"). The client's state is persistent, so a
//! read captures it in O(1) and the script walks the capture itself:
//! a [`Node`] answers one field or one item at a time, a
//! [`TextModel`] one line or one range. Nothing is copied to the
//! script that it did not ask for.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// What a field or an item of a [`Node`] is.
#[derive(Clone)]
pub enum Value {
    /// A bounded value, copied: a scalar, a small record.
    Json(serde_json::Value),
    Text(Arc<dyn TextModel>),
    Node(Arc<dyn Node>),
    /// A value a script holds and passes back but cannot read.
    Opaque(Arc<dyn std::any::Any + Send + Sync>),
}

impl Value {
    pub fn json(value: impl Into<serde_json::Value>) -> Self {
        Value::Json(value.into())
    }

    pub fn node(node: impl Node + 'static) -> Self {
        Value::Node(Arc::new(node))
    }

    pub fn text(text: impl TextModel + 'static) -> Self {
        Value::Text(Arc::new(text))
    }

    pub fn opaque(value: impl std::any::Any + Send + Sync) -> Self {
        Value::Opaque(Arc::new(value))
    }
}

/// A record with a fixed set of fields.
pub struct Fields(pub Vec<(&'static str, Value)>);

impl Node for Fields {
    fn keys(&self) -> Vec<&'static str> {
        self.0.iter().map(|(key, _)| *key).collect()
    }

    fn get(&self, key: &str) -> Option<Value> {
        self.0
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.clone())
    }
}

/// A list of values.
pub struct Items(pub Vec<Value>);

impl Node for Items {
    fn len(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        self.0.get(index).cloned()
    }
}

/// A record (`keys`, `get`) or a list (`len`, `at`) read one member
/// at a time. Every method costs at most O(log n) in the size of
/// what the node stands for; `keys` is the record's fixed names.
pub trait Node: Send + Sync {
    /// The names of a record's present fields, in reading order.
    fn keys(&self) -> Vec<&'static str> {
        Vec::new()
    }

    fn get(&self, _key: &str) -> Option<Value> {
        None
    }

    /// `Some` for a list.
    fn len(&self) -> Option<usize> {
        None
    }

    fn at(&self, _index: usize) -> Option<Value> {
        None
    }
}

/// A text read by line and by range — Monaco's `ITextModel`, the
/// read half. Offsets and columns count UTF-16 code units, as a
/// script's strings do; lines and columns here count from 0 (the
/// script's side adds Monaco's 1).
pub trait TextModel: Send + Sync {
    /// The length in UTF-16 code units.
    fn length(&self) -> usize;

    fn line_count(&self) -> usize;

    /// A line without its terminator.
    fn line(&self, line: usize) -> Option<String>;

    /// The text between two offsets, clamped.
    fn slice(&self, range: Range<usize>) -> String;

    /// The offset of a line and column, clamped to the text.
    fn offset_at(&self, line: usize, column: usize) -> usize;

    /// The line and column of an offset, clamped to the text.
    fn position_at(&self, offset: usize) -> (usize, usize);

    /// Up to `limit` occurrences of `needle` at or after `from`, as
    /// offset ranges. Linear in what it scans.
    fn find(&self, needle: &str, from: usize, limit: usize) -> Vec<Range<usize>>;

    /// The whole text. Linear: the script asks for it by name.
    fn value(&self) -> String;
}

/// The whole of a value as JSON: the walk a script does when it
/// asks for everything, and the oracle of the lazy reads. Linear.
pub fn materialize(value: &Value) -> serde_json::Value {
    match value {
        Value::Json(value) => value.clone(),
        Value::Text(text) => text.value().into(),
        Value::Opaque(_) => serde_json::Value::Null,
        Value::Node(node) => match node.len() {
            Some(len) => (0..len)
                .filter_map(|index| node.at(index))
                .map(|item| materialize(&item))
                .collect(),
            None => node
                .keys()
                .into_iter()
                .filter_map(|key| Some((key.to_owned(), materialize(&node.get(key)?))))
                .collect::<serde_json::Map<String, serde_json::Value>>()
                .into(),
        },
    }
}

/// A string some owner holds, read as a [`TextModel`]. The owner is
/// kept, the string is not copied. The line index is built the first
/// time a line is asked for, so a text read whole costs no index.
pub struct StringText<Owner> {
    owner: Owner,
    read: fn(&Owner) -> &str,
    /// The byte offset each line starts at.
    lines: OnceLock<Vec<usize>>,
}

impl<Owner: Send + Sync> StringText<Owner> {
    pub fn new(owner: Owner, read: fn(&Owner) -> &str) -> Self {
        Self {
            owner,
            read,
            lines: OnceLock::new(),
        }
    }

    fn text(&self) -> &str {
        (self.read)(&self.owner)
    }

    fn lines(&self) -> &[usize] {
        self.lines.get_or_init(|| {
            std::iter::once(0)
                .chain(self.text().match_indices('\n').map(|(at, _)| at + 1))
                .collect()
        })
    }

    /// The bytes of a line, without its terminator.
    fn line_bytes(&self, line: usize) -> Option<Range<usize>> {
        let lines = self.lines();
        let start = *lines.get(line)?;
        let text = self.text();
        let end = lines.get(line + 1).map_or(text.len(), |next| next - 1);
        let end = match text[start..end].ends_with('\r') {
            true => end - 1,
            false => end,
        };
        Some(start..end)
    }

    /// The byte at a UTF-16 offset counted from the byte `start`,
    /// clamped to `end`.
    fn byte_at(&self, start: usize, end: usize, units: usize) -> usize {
        let mut left = units;
        for (at, char) in self.text()[start..end].char_indices() {
            if left < char.len_utf16() {
                return start + at;
            }
            left -= char.len_utf16();
        }
        end
    }

    fn units(&self, bytes: Range<usize>) -> usize {
        self.text()[bytes].chars().map(char::len_utf16).sum()
    }
}

impl From<String> for StringText<String> {
    fn from(text: String) -> Self {
        StringText::new(text, |text| text.as_str())
    }
}

impl<Owner: Send + Sync> TextModel for StringText<Owner> {
    fn length(&self) -> usize {
        let text = self.text();
        self.units(0..text.len())
    }

    fn line_count(&self) -> usize {
        self.lines().len()
    }

    fn line(&self, line: usize) -> Option<String> {
        Some(self.text()[self.line_bytes(line)?].to_owned())
    }

    fn slice(&self, range: Range<usize>) -> String {
        let text = self.text();
        let start = self.byte_at(0, text.len(), range.start);
        let end = self.byte_at(start, text.len(), range.end.saturating_sub(range.start));
        text[start..end].to_owned()
    }

    fn offset_at(&self, line: usize, column: usize) -> usize {
        let text = self.text();
        match self.line_bytes(line) {
            Some(bytes) => {
                let at = self.byte_at(bytes.start, bytes.end, column);
                self.units(0..at)
            }
            None => self.units(0..text.len()),
        }
    }

    fn position_at(&self, offset: usize) -> (usize, usize) {
        let text = self.text();
        let at = self.byte_at(0, text.len(), offset);
        let lines = self.lines();
        let line = lines.partition_point(|start| *start <= at) - 1;
        let end = self.line_bytes(line).map_or(at, |bytes| bytes.end);
        (line, self.units(lines[line]..at.min(end)))
    }

    fn find(&self, needle: &str, from: usize, limit: usize) -> Vec<Range<usize>> {
        if needle.is_empty() {
            return Vec::new();
        }
        let text = self.text();
        let start = self.byte_at(0, text.len(), from);
        let width = needle.chars().map(char::len_utf16).sum::<usize>();
        let mut at = start;
        let mut units = from.min(self.units(0..start));
        text[start..]
            .match_indices(needle)
            .take(limit)
            .map(|(found, _)| {
                units += self.units(at..start + found);
                at = start + found;
                units..units + width
            })
            .collect()
    }

    fn value(&self) -> String {
        self.text().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(of: &str) -> StringText<String> {
        StringText::from(of.to_owned())
    }

    #[test]
    fn lines_read_without_their_terminators() {
        let text = text("one\r\ntwo\n\nlast");
        assert_eq!(text.line_count(), 4);
        assert_eq!(text.line(0).as_deref(), Some("one"));
        assert_eq!(text.line(1).as_deref(), Some("two"));
        assert_eq!(text.line(2).as_deref(), Some(""));
        assert_eq!(text.line(3).as_deref(), Some("last"));
        assert_eq!(text.line(4), None);
        assert_eq!(super::text_lines(""), 1);
    }

    #[test]
    fn offsets_and_columns_count_utf16_units() {
        // "é" is one unit and two bytes, "😀" two units and four bytes.
        let text = text("aé😀b\nc😀d");
        assert_eq!(text.length(), 10);
        assert_eq!(text.slice(1..4), "é😀");
        assert_eq!(text.slice(4..100), "b\nc😀d");
        assert_eq!(text.offset_at(1, 3), 9);
        assert_eq!(text.offset_at(1, 1), 7);
        assert_eq!(text.offset_at(0, 100), 5, "a column clamps to its line");
        assert_eq!(text.offset_at(9, 0), 10, "a line clamps to the text");
        assert_eq!(text.position_at(0), (0, 0));
        assert_eq!(text.position_at(4), (0, 4));
        assert_eq!(text.position_at(6), (1, 0));
        assert_eq!(text.position_at(9), (1, 3));
        assert_eq!(text.position_at(100), (1, 4));
    }

    #[test]
    fn find_answers_ranges_from_an_offset_up_to_a_limit() {
        let text = text("😀ab ab ab");
        assert_eq!(text.find("ab", 0, 10), vec![2..4, 5..7, 8..10]);
        assert_eq!(text.find("ab", 3, 10), vec![5..7, 8..10]);
        assert_eq!(text.find("ab", 0, 1), vec![2..4]);
        assert_eq!(text.find("", 0, 10), Vec::<Range<usize>>::new());
    }

    #[test]
    fn a_node_materializes_to_the_json_it_stands_for() {
        struct Pair;
        impl Node for Pair {
            fn keys(&self) -> Vec<&'static str> {
                vec!["name", "items"]
            }
            fn get(&self, key: &str) -> Option<Value> {
                match key {
                    "name" => Some(Value::text(text("pair"))),
                    "items" => Some(Value::node(Items)),
                    _ => None,
                }
            }
        }
        struct Items;
        impl Node for Items {
            fn len(&self) -> Option<usize> {
                Some(2)
            }
            fn at(&self, index: usize) -> Option<Value> {
                (index < 2).then(|| Value::json(index))
            }
        }
        assert_eq!(
            materialize(&Value::node(Pair)),
            serde_json::json!({ "name": "pair", "items": [0, 1] })
        );
    }
}

#[cfg(test)]
fn text_lines(of: &str) -> usize {
    StringText::from(of.to_owned()).line_count()
}
