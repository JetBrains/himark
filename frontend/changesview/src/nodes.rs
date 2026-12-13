// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The change sets as a script reads them (docs/scripting-api.md,
//! "Data model"): nodes over the collection's persistent values. A
//! node keeps what it stands for and looks a member up when it is
//! read.

use editor::location::ResourceLocation;
use hisnapshot::{Node, Value};

use crate::hichanges::{
    ChangeEntry, ChangeSet, ChangeSetId, ChangeSetSource, ChangeSets, ChangesStatus,
};

/// A location as a script reads it: the absolute path on its host.
fn path_of(location: &ResourceLocation) -> String {
    format!("/{}", location.path().join("/"))
}

impl ChangeSets {
    /// The sets as a script reads them: a list, working copies and
    /// commits, in the order the client minted them. O(1) — pointer
    /// bumps.
    pub fn node(&self) -> SetsNode {
        SetsNode {
            sets: self.sets_map().clone(),
            order: self.set_order().clone(),
            revision: self.revision(),
        }
    }
}

/// The change sets, in mint order.
#[derive(Clone)]
pub struct SetsNode {
    sets: rpds::HashTrieMapSync<ChangeSetId, ChangeSet>,
    order: rpds::VectorSync<ChangeSetId>,
    revision: u64,
}

impl SetsNode {
    /// The collection's revision at capture: two nodes of ONE
    /// collection with one revision hold the same sets.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl Node for SetsNode {
    fn len(&self) -> Option<usize> {
        Some(self.order.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        let set = self.sets.get(self.order.get(index)?)?;
        Some(Value::node(SetNode(set.clone())))
    }
}

/// One set: `label, folder, revision?, status, entries`.
struct SetNode(ChangeSet);

impl SetNode {
    fn folder(&self) -> &ResourceLocation {
        match &self.0.source {
            ChangeSetSource::WorkingCopy { folder } => folder,
            ChangeSetSource::Commit { folder, .. } => folder,
        }
    }

    fn revision(&self) -> Option<&str> {
        match &self.0.source {
            ChangeSetSource::WorkingCopy { .. } => None,
            ChangeSetSource::Commit { revision, .. } => Some(revision.as_str()),
        }
    }
}

impl Node for SetNode {
    fn keys(&self) -> Vec<&'static str> {
        ["label", "folder"]
            .into_iter()
            .chain(self.revision().map(|_| "revision"))
            .chain(["status", "entries"])
            .collect()
    }

    fn get(&self, key: &str) -> Option<Value> {
        match key {
            "label" => Some(Value::json(self.folder().name())),
            "folder" => Some(Value::json(path_of(self.folder()))),
            "revision" => self.revision().map(Value::json),
            "status" => Some(Value::Json(match &self.0.status {
                ChangesStatus::Computing => serde_json::json!("computing"),
                ChangesStatus::Ready => serde_json::json!("ready"),
                ChangesStatus::Error(error) => serde_json::json!({ "error": error }),
            })),
            "entries" => Some(Value::node(EntriesNode(self.0.files.clone()))),
            _ => None,
        }
    }
}

/// The files of a set, each `{ status, path, additions?, deletions? }`
/// with the status letter the client shows.
struct EntriesNode(rpds::VectorSync<ChangeEntry>);

impl Node for EntriesNode {
    fn len(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        let file = self.0.get(index)?;
        let status = match file.before.is_some() {
            true => "M",
            false => "A",
        };
        Some(Value::Json(
            [
                Some(("status", serde_json::json!(status))),
                Some(("path", serde_json::json!(file.rel.join("/")))),
                file.added
                    .map(|added| ("additions", serde_json::json!(added))),
                file.removed
                    .map(|removed| ("deletions", serde_json::json!(removed))),
            ]
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.to_owned(), value))
            .collect::<serde_json::Map<String, serde_json::Value>>()
            .into(),
        ))
    }
}
