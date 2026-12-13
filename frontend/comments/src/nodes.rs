// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The comments as a script reads them (docs/scripting-api.md, "Data
//! model"): nodes over the collection's persistent values. A node
//! keeps what it stands for and looks a member up when it is read;
//! an entry's text is its rope, read by line and by range.

use std::ops::Range;

use hisnapshot::{Node, StringText, TextModel, Value};
use text::line_number::LineNumber;
use text::text::Text;

use crate::{AnnotationId, CommentRecord, Comments, EntryRecord};

impl Comments {
    /// The records as a script reads them: a list in the collection's
    /// own order. O(1) — pointer bumps.
    pub fn node(&self) -> CommentsNode {
        CommentsNode {
            records: self.records.clone(),
            order: self.order.clone(),
            revision: self.generation,
        }
    }
}

/// The comment records, in the collection's order.
#[derive(Clone)]
pub struct CommentsNode {
    records: rpds::HashTrieMapSync<AnnotationId, CommentRecord>,
    order: rpds::VectorSync<AnnotationId>,
    revision: u64,
}

impl CommentsNode {
    /// The collection's generation at capture: two nodes of ONE
    /// collection with one revision hold the same records.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl Node for CommentsNode {
    fn len(&self) -> Option<usize> {
        Some(self.order.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        let id = self.order.get(index)?;
        Some(Value::node(RecordNode {
            id: id.clone(),
            record: self.records.get(id)?.clone(),
        }))
    }
}

/// One record: `id, location, range?, turnId?, resolved, entries`.
struct RecordNode {
    id: AnnotationId,
    record: CommentRecord,
}

impl Node for RecordNode {
    fn keys(&self) -> Vec<&'static str> {
        ["id", "location"]
            .into_iter()
            .chain(self.record.range.is_some().then_some("range"))
            .chain((!self.record.turn_id.is_empty()).then_some("turnId"))
            .chain(["resolved", "entries"])
            .collect()
    }

    fn get(&self, key: &str) -> Option<Value> {
        let record = &self.record;
        let position = |at: &documents::text_ext::LineCol| serde_json::json!({ "line": at.line, "col": at.col });
        match key {
            "id" => Some(Value::json(self.id.as_str())),
            "location" => Some(Value::json(format!(
                "/{}",
                record.location.path().join("/")
            ))),
            "range" => record.range.as_ref().map(|range| {
                Value::Json(
                    serde_json::json!({ "start": position(&range.start), "end": position(&range.end) }),
                )
            }),
            "turnId" => (!record.turn_id.is_empty()).then(|| Value::json(record.turn_id.as_str())),
            "resolved" => Some(Value::json(record.resolved)),
            "entries" => Some(Value::node(EntriesNode(record.entries.clone()))),
            _ => None,
        }
    }
}

struct EntriesNode(rpds::VectorSync<EntryRecord>);

impl Node for EntriesNode {
    fn len(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        Some(Value::node(EntryNode(self.0.get(index)?.clone())))
    }
}

/// One entry of a thread: `id, text, ours`.
struct EntryNode(EntryRecord);

impl Node for EntryNode {
    fn keys(&self) -> Vec<&'static str> {
        vec!["id", "text", "ours"]
    }

    fn get(&self, key: &str) -> Option<Value> {
        match key {
            "id" => Some(Value::json(self.0.id.as_str())),
            "text" => Some(Value::text(RopeText(self.0.text.clone()))),
            "ours" => Some(Value::json(self.0.ours)),
            _ => None,
        }
    }
}

/// A rope read as a [`TextModel`]: lines and offsets resolve by the
/// rope's own seeks, and only what a method answers is copied.
pub struct RopeText(pub Text);

impl RopeText {
    fn bytes(&self) -> usize {
        self.0.byte_count()
    }

    /// The bytes of a line, without its terminator.
    fn line_bytes(&self, line: usize) -> Option<Range<usize>> {
        (line < self.line_count()).then(|| {
            let mut view = self.0.view();
            let start = view.line_start_offset(LineNumber(line));
            let next = view.line_end_offset(LineNumber(line));
            let ends =
                |end: usize, byte: u8| end > start && self.0.page_at(end - 1, end, 1) == [byte];
            let end = match ends(next, b'\n') {
                true => next - 1,
                false => next,
            };
            match ends(end, b'\r') {
                true => start..end - 1,
                false => start..end,
            }
        })
    }

    /// The byte at a UTF-16 offset, clamped to the text; an offset
    /// inside a surrogate pair is the pair's start.
    fn byte_of(&self, units: usize) -> usize {
        let mut view = self.0.view();
        let at = view.utf16_to_byte(units.min(u32::MAX as usize) as u32) as usize;
        match self.units_of(at) > units {
            true => (1..=4)
                .filter_map(|back| at.checked_sub(back))
                .find(|byte| view.is_char_boundary(*byte))
                .unwrap_or(at),
            false => at,
        }
    }

    fn units_of(&self, byte: usize) -> usize {
        self.0
            .view()
            .byte_to_utf16(byte.min(u32::MAX as usize) as u32) as usize
    }
}

impl TextModel for RopeText {
    fn length(&self) -> usize {
        self.units_of(self.bytes())
    }

    fn line_count(&self) -> usize {
        self.0.line_count().0
    }

    fn line(&self, line: usize) -> Option<String> {
        let bytes = self.line_bytes(line)?;
        Some(self.0.view().byte_string(bytes.start, bytes.end))
    }

    fn slice(&self, range: Range<usize>) -> String {
        // The end is counted from where the start landed, as
        // `StringText` counts it.
        let start = self.byte_of(range.start);
        let length = range.end.saturating_sub(range.start);
        let end = self.byte_of(self.units_of(start) + length).max(start);
        self.0.view().byte_string(start, end)
    }

    fn offset_at(&self, line: usize, column: usize) -> usize {
        match self.line_bytes(line) {
            Some(bytes) => {
                let column = (self.units_of(bytes.start) + column).min(self.units_of(bytes.end));
                self.units_of(self.byte_of(column))
            }
            None => self.length(),
        }
    }

    fn position_at(&self, offset: usize) -> (usize, usize) {
        let at = self.byte_of(offset);
        let line = self.0.view().line_at(at).0;
        let bytes = self.line_bytes(line).unwrap_or(at..at);
        (
            line,
            self.units_of(at.min(bytes.end)) - self.units_of(bytes.start),
        )
    }

    /// Linear, as the trait says: the rope is read whole and searched
    /// as a string.
    fn find(&self, needle: &str, from: usize, limit: usize) -> Vec<Range<usize>> {
        StringText::from(self.value()).find(needle, from, limit)
    }

    fn value(&self) -> String {
        self.0.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rope reads as the string does: `StringText` is the oracle,
    /// over terminators of both kinds and characters of one and two
    /// UTF-16 units.
    #[test]
    fn a_rope_reads_as_its_string_does() {
        for of in [
            "",
            "one line",
            "one\r\ntwo\n\nlast",
            "ends with a newline\n",
            "aé😀b\nc😀d\r\n",
            "😀😀\n\n😀",
        ] {
            let rope = RopeText(Text::from_string_exact(of));
            let string = StringText::from(of.to_owned());
            assert_eq!(rope.value(), of);
            assert_eq!(rope.length(), string.length(), "{of:?}");
            assert_eq!(rope.line_count(), string.line_count(), "{of:?}");
            for line in 0..string.line_count() + 1 {
                assert_eq!(rope.line(line), string.line(line), "{of:?} line {line}");
                for column in 0..6 {
                    assert_eq!(
                        rope.offset_at(line, column),
                        string.offset_at(line, column),
                        "{of:?} at {line}:{column}"
                    );
                }
            }
            // Every offset, the middle of a surrogate pair too: it
            // reads as the pair's start.
            for start in 0..string.length() + 2 {
                assert_eq!(
                    rope.position_at(start),
                    string.position_at(start),
                    "{of:?} offset {start}"
                );
                for end in start..string.length() + 2 {
                    assert_eq!(
                        rope.slice(start..end),
                        string.slice(start..end),
                        "{of:?} {start}..{end}"
                    );
                }
            }
            assert_eq!(rope.position_at(1_000), string.position_at(1_000), "{of:?}");
            assert_eq!(rope.find("😀", 0, 10), string.find("😀", 0, 10), "{of:?}");
        }
    }
}
