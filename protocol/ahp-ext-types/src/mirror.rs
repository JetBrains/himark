// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The text of one document as the party that orders its operations
//! holds it (docs/ahp/ahp-documents.md): the agent host for its
//! documents, and a client for the documents that it serves itself
//! over a host without the Documents extension.

use crate::documents::{DocumentApplied, Uid};
use crate::text;
use himark_text::text::Text;
use serde_json::Value;

#[derive(Clone)]
pub struct Document {
    text: Text,
    version: Uid,
}

impl Document {
    pub fn open(text: &str, version: Uid) -> Document {
        Document {
            text: Text::from_string_exact(text),
            version,
        }
    }

    pub fn version(&self) -> Uid {
        self.version
    }

    pub fn text(&self) -> &Text {
        &self.text
    }

    pub fn snapshot(&self, uri: Option<&str>) -> Value {
        let mut state = serde_json::json!({
            "text": text::materialize(&self.text),
            "version": self.version.to_string(),
        });
        if let Some(uri) = uri {
            state["uri"] = Value::String(uri.to_owned());
        }
        state
    }

    pub fn dispatch(&mut self, action: &DocumentApplied) -> bool {
        if action.base != self.version {
            return false;
        }
        let Ok(next) = text::apply(&self.text, &action.operation) else {
            return false;
        };
        self.text = next;
        self.version = action.id;
        true
    }

    /// The mirrored resource reads `fetched` now, and read `disk`
    /// when the document last agreed with it. Brings the document to
    /// the resource — three-way over `disk` when the document holds
    /// edits that were never stored — and answers the operation that
    /// did it, for the subscribers. `None`: nothing changed. `disk`
    /// becomes `fetched` either way.
    pub fn reload(
        &mut self,
        disk: &mut Option<String>,
        fetched: String,
        mint: impl FnOnce() -> Uid,
    ) -> Option<DocumentApplied> {
        let current = text::materialize(&self.text);
        let base = disk.clone().unwrap_or_else(|| current.clone());
        if fetched == base {
            return None;
        }
        let target = match current == base {
            true => fetched.clone(),
            false => reload::merged(&base, &current, &fetched),
        };
        let spans = reload::spans(&current, &target);
        *disk = Some(fetched);
        if spans.is_empty() {
            return None;
        }
        let action = DocumentApplied {
            base: self.version,
            operation: text::wire_of(&self.text, &spans),
            id: mint(),
            origin: None,
        };
        self.dispatch(&action).then_some(action)
    }
}

/// A version identifier that no other document of this process, and
/// in practice of no other, was given: the clock over a counter.
pub fn mint(seq: u64) -> Uid {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos())
        .unwrap_or(0);
    Uid((nanos << 32) ^ u128::from(seq))
}

pub mod reload;

#[cfg(test)]
mod tests;
