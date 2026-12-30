// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The wire state of a changeset channel. Mirrors
//! `ahp::reducers::apply_action_to_changeset`.

use std::sync::Arc;

use ahp_types::actions::StateAction;
use ahp_types::state::{
    ChangesetFile, ChangesetOperation, ChangesetOperationStatus, ChangesetStatus, ErrorInfo,
};
use rpds::VectorSync;

use crate::sequence::Sequence;
use crate::WireState;

#[derive(Clone, Debug)]
pub struct ChangesetState {
    status: ChangesetStatus,
    error: Option<Arc<ErrorInfo>>,

    /// A file set anew stays where it stood; a new one goes last.
    files: Sequence<Arc<ChangesetFile>>,

    operations: Option<VectorSync<Arc<ChangesetOperation>>>,
}

impl ChangesetState {
    pub fn status(&self) -> &ChangesetStatus {
        &self.status
    }

    pub fn error(&self) -> Option<&ErrorInfo> {
        self.error.as_deref()
    }

    pub fn files(&self) -> impl Iterator<Item = &ChangesetFile> + '_ {
        self.files.iter().map(|file| &**file)
    }

    pub fn file(&self, id: &str) -> Option<&ChangesetFile> {
        self.files().find(|file| file.id == id)
    }

    pub fn operations(&self) -> Option<impl Iterator<Item = &ChangesetOperation> + '_> {
        self.operations
            .as_ref()
            .map(|operations| operations.iter().map(|operation| &**operation))
    }
}

impl WireState for ChangesetState {
    type Wire = ahp_types::state::ChangesetState;

    fn of_wire(wire: Self::Wire) -> Self {
        Self {
            status: wire.status,
            error: wire.error.map(Arc::new),
            files: wire.files.into_iter().map(Arc::new).collect(),
            operations: wire
                .operations
                .map(|operations| operations.into_iter().map(Arc::new).collect()),
        }
    }

    fn to_wire(&self) -> Self::Wire {
        ahp_types::state::ChangesetState {
            status: self.status.clone(),
            error: self.error.as_deref().cloned(),
            files: self.files().cloned().collect(),
            operations: self
                .operations()
                .map(|operations| operations.cloned().collect()),
        }
    }

    fn apply(&mut self, action: &StateAction) -> bool {
        match action {
            StateAction::ChangesetStatusChanged(a) => {
                // An error is carried only by the status that is one.
                self.status = a.status.clone();
                self.error = match a.status {
                    ChangesetStatus::Error => a.error.clone().map(Arc::new),
                    _ => None,
                };
                true
            }
            StateAction::ChangesetFileSet(a) => {
                let file = Arc::new(a.file.clone());
                self.files.put(file.clone(), |held| held.id == file.id);
                true
            }
            StateAction::ChangesetFileRemoved(a) => {
                self.files.remove_first(|file| file.id == a.file_id)
            }
            StateAction::ChangesetFilesReviewChanged(a) => {
                let named: std::collections::HashSet<&String> = a.files.iter().collect();
                let mut changed = false;
                let files = self.files.clone();
                for (at, file) in files.iter().enumerate() {
                    if !named.contains(&file.id) || file.reviewed == Some(a.reviewed) {
                        continue;
                    }
                    let mut file = (**file).clone();
                    file.reviewed = Some(a.reviewed);
                    self.files.set(at, Arc::new(file));
                    changed = true;
                }
                changed
            }
            StateAction::ChangesetContentChanged(a) => {
                self.files = a.files.iter().cloned().map(Arc::new).collect();
                if let Some(operations) = &a.operations {
                    self.operations = Some(operations.iter().cloned().map(Arc::new).collect());
                }
                true
            }
            StateAction::ChangesetOperationsChanged(a) => {
                self.operations = a
                    .operations
                    .as_ref()
                    .map(|operations| operations.iter().cloned().map(Arc::new).collect());
                true
            }
            StateAction::ChangesetOperationStatusChanged(a) => {
                let Some(operations) = self.operations.as_mut() else {
                    return false;
                };
                let Some(at) = operations
                    .iter()
                    .position(|operation| operation.id == a.operation_id)
                else {
                    return false;
                };
                let mut operation = (*operations[at]).clone();
                operation.status = a.status.clone();
                operation.error = match a.status {
                    ChangesetOperationStatus::Error => a.error.clone(),
                    _ => None,
                };
                operations.set_mut(at, Arc::new(operation));
                true
            }
            StateAction::ChangesetCleared(_) => {
                if self.files.is_empty() {
                    return false;
                }
                self.files = Sequence::new();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
