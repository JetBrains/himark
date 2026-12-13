// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The one node the script reads share (docs/scripting-api.md,
//! "Reading and waiting"): a persistent vector of bounded wire values
//! as a list.

/// A persistent vector read as a list, one item at a time: `at`
/// copies that one item as JSON. For items that are bounded — a
/// summary, an option, a path.
pub struct JsonList<T>(pub rpds::VectorSync<T>);

impl<T: serde::Serialize + Send + Sync> hisnapshot::Node for JsonList<T> {
    fn len(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn at(&self, index: usize) -> Option<hisnapshot::Value> {
        serde_json::to_value(self.0.get(index)?)
            .ok()
            .map(hisnapshot::Value::Json)
    }
}
