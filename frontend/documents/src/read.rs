// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The collection as a reader meets it: its documents by index, and
//! a count of the writes a reader can tell. A reader holds a store
//! clone and asks for one document at a time (the scripting
//! snapshot), so the index and the count are kept as data by the
//! write doors — never derived by a walk over the entries.

use imba::store::Store;

use crate::{DocumentId, OpenDocument, OpenDocuments};

/// What a reader can tell of one document besides its location: the
/// slot it is listed at, its revision and the revision last saved.
#[derive(Clone, Copy, PartialEq)]
struct Row {
    slot: usize,
    revision: u64,
    saved: u64,
}

/// The documents of one collection in listing order, with the
/// collection's count of readable writes.
#[derive(Clone, Default)]
pub(crate) struct ReadIndex {
    /// Registration order, until a document closes: its slot goes to
    /// the last one, so a close costs O(log n) and no slot is empty.
    order: rpds::VectorSync<DocumentId>,
    rows: rpds::HashTrieMapSync<DocumentId, Row>,
    revision: u64,
}

impl ReadIndex {
    /// An entry was written or removed: list it, unlist it, and count
    /// the write when a reader can tell it. O(log n).
    pub(crate) fn note(&mut self, id: DocumentId, entry: Option<&OpenDocument>) {
        let listed = self.rows.get(&id).copied();
        let now = entry.map(|entry| Row {
            slot: listed.map_or(self.order.len(), |row| row.slot),
            revision: entry.document.revision(),
            saved: entry.saved_revision,
        });
        if listed != now {
            match (listed, now) {
                (None, Some(row)) => {
                    self.order.push_back_mut(id);
                    self.rows.insert_mut(id, row);
                }
                (Some(_), Some(row)) => {
                    self.rows.insert_mut(id, row);
                }
                (Some(row), None) => self.unlist(id, row.slot),
                (None, None) => {}
            }
            self.revision += 1;
        }
    }

    /// A write `note` cannot tell from the entry it is shown (a
    /// document's location).
    pub(crate) fn count(&mut self) {
        self.revision += 1;
    }

    fn unlist(&mut self, id: DocumentId, slot: usize) {
        let last = self.order.last().copied().filter(|last| *last != id);
        if let Some(last) = last {
            self.order.set_mut(slot, last);
            if let Some(moved) = self.rows.get(&last).copied() {
                self.rows.insert_mut(last, Row { slot, ..moved });
            }
        }
        self.order.drop_last_mut();
        self.rows.remove_mut(&id);
    }
}

/// The count of readable writes over every collection of the store:
/// equal counts mean no document was opened, closed, edited, saved or
/// moved in between.
#[derive(Clone, Copy, Default)]
struct ReadRevision(u64);

impl OpenDocuments {
    /// How many documents the collection lists.
    pub fn count(&self) -> usize {
        self.read.order.len()
    }

    /// The document listed at `index`, in O(log n). The order is the
    /// registration order with one exception: a closed document's
    /// place is taken by the one registered last.
    pub fn nth(&self, index: usize) -> Option<(DocumentId, &OpenDocument)> {
        let id = *self.read.order.get(index)?;
        Some((id, self.entries.get(&id)?))
    }

    /// See [`ReadRevision`]. O(1).
    pub fn read_revision(store: &Store) -> u64 {
        store.get::<ReadRevision>().map_or(0, |revision| revision.0)
    }

    /// A write of the collection through the store, counted in the
    /// store when a reader can tell it. Every door that can reach
    /// `note_write` with the store in hand writes through here; the
    /// leased perform counts at its tail (`count_since`).
    pub(crate) fn write(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        mutate: impl FnOnce(&mut OpenDocuments),
    ) {
        let before = Self::collection_revision(store, documents);
        store.update_entity(documents, mutate);
        if Self::collection_revision(store, documents) != before {
            store.update::<ReadRevision>(|revision| revision.0 += 1);
        }
    }

    fn collection_revision(store: &Store, documents: imba::store::Id<OpenDocuments>) -> u64 {
        store
            .entity(documents)
            .map_or(0, |documents| documents.read.revision)
    }

    /// The collection's own count, for `count_since`.
    pub(crate) fn readable_writes(&self) -> u64 {
        self.read.revision
    }

    /// The tail of a write made on the row itself (a leased perform,
    /// a clone about to be put): counts it in the store when the row
    /// has readable writes past `before`.
    pub(crate) fn count_since(&self, store: &mut Store, before: u64) {
        if self.read.revision != before {
            store.update::<ReadRevision>(|revision| revision.0 += 1);
        }
    }
}
