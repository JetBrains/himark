// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! A document channel in the terms of the rebase loop
//! (docs/channels.md): its state, the action that the host applies,
//! and an edit made here as a speculation.
//!
//! The host applies an edit only when it was made on the version that
//! the document has (`base`), and says nothing of one that it did not
//! apply. The client learns of it from the edit that moved the
//! document: its own edit is applied again on top, comes out another
//! action — carried over the foreign edit, on the new base — and is
//! sent again.

use documents::sync::{SyncEdit, SyncState};
use editor::edit_log::EditIdentity;
use himark_ahp_ext_types::documents::{DocumentApplied, Uid};
use operation::operation::Operation;
use rebase::channel::Speculation;

use crate::codec::{resolve_wire, wire_operation};

/// The text of a document, the edits that led to it, and the version
/// that the host knows it by: the id of the last edit applied.
#[derive(Clone, Debug)]
pub struct DocumentState {
    pub sync: SyncState,
    pub version: Uid,
}

/// An edit as the host applies it and the wire carries it.
#[derive(Clone, Debug)]
pub struct DocumentAction {
    pub applied: DocumentApplied,

    /// The operation in bytes and the identity that it is recorded
    /// under, for an edit made here. The host's edit has none until it
    /// is applied to a text.
    made_here: Option<(Operation, EditIdentity)>,
}

impl DocumentAction {
    /// An edit that the host sent.
    pub fn of_host(applied: DocumentApplied) -> Self {
        Self {
            applied,
            made_here: None,
        }
    }
}

/// Two actions are one when the host could not tell them apart.
impl PartialEq for DocumentAction {
    fn eq(&self, other: &Self) -> bool {
        self.applied.base == other.applied.base
            && self.applied.id == other.applied.id
            && self.applied.operation == other.applied.operation
    }
}

/// An edit made here: the operation on the text it was made on, and
/// the id that the host will know the document by once it applied it.
/// The id stays with the edit however often it is carried over.
#[derive(Clone, Debug)]
pub struct DocumentEdit {
    pub edit: SyncEdit,
    pub id: Uid,
}

impl rebase::Action for DocumentAction {
    type State = DocumentState;

    /// As the host applies it: only on the version it was made on.
    fn apply(self, state: &mut DocumentState) -> Option<Self> {
        if self.applied.base != state.version {
            return None;
        }
        let (operation, identity) = match &self.made_here {
            Some(made_here) => made_here.clone(),
            None => (
                resolve_wire(self.applied.operation.clone())(&state.sync.text)?,
                EditIdentity::mint(),
            ),
        };
        state.sync.edit(&operation, identity);
        state.version = self.applied.id;
        Some(self)
    }
}

impl Speculation for DocumentEdit {
    type Action = DocumentAction;

    fn action(&self, state: &DocumentState) -> Option<DocumentAction> {
        let (operation, identity) = self.edit.on(&state.sync)?;
        Some(DocumentAction {
            applied: DocumentApplied {
                base: state.version,
                operation: wire_operation(&state.sync.text, &operation),
                id: self.id,
                origin: None,
            },
            made_here: Some((operation, identity)),
        })
    }
}

#[cfg(test)]
mod tests;
