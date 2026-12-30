// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use ::editor::{edit_log::bridge, edit_log::EditIdentity, edit_log::EditLog};
use operation::operation::Operation;
use text::text::Text;

#[derive(Clone, Debug)]
pub struct SyncState {
    pub text: Text,
    pub log: EditLog,
}

impl SyncState {
    pub fn new(text: Text, log: EditLog) -> Self {
        Self { text, log }
    }

    pub fn slice_from(&self, base: &EditLog) -> Option<Operation> {
        bridge(base, &self.log)
    }
}

pub type Resolve = std::sync::Arc<dyn Fn(&Text) -> Option<Operation> + Send + Sync>;

#[derive(Clone)]
pub enum SyncEdit {
    Ours {
        base: EditLog,
        op: Operation,

        identity: EditIdentity,
    },

    Theirs {
        resolve: Resolve,
    },
}

impl std::fmt::Debug for SyncEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ours { base, identity, .. } => {
                write!(f, "Ours({base:?}, {identity:?})")
            }
            Self::Theirs { .. } => write!(f, "Theirs(unresolved)"),
        }
    }
}

impl SyncEdit {
    pub fn captured(base: EditLog, op: Operation, identity: EditIdentity) -> Self {
        Self::Ours { base, op, identity }
    }

    pub fn operation(&self) -> Option<&Operation> {
        match self {
            Self::Ours { op, .. } => Some(op),
            Self::Theirs { .. } => None,
        }
    }

    pub fn identity(&self) -> Option<EditIdentity> {
        match self {
            Self::Ours { identity, .. } => Some(*identity),
            Self::Theirs { .. } => None,
        }
    }
}

impl SyncEdit {
    /// The operation that this edit is on `state`, and the identity
    /// that it is recorded under there; nothing when nothing of it is
    /// left. An edit made on another state than this one is carried
    /// over what happened between the two, and is a new instance.
    pub fn on(&self, state: &SyncState) -> Option<(Operation, EditIdentity)> {
        let (op, identity) = match self {
            Self::Theirs { resolve } => (resolve(&state.text)?, EditIdentity::mint()),

            Self::Ours {
                base: made_on,
                op,
                identity,
            } => match made_on.head() == state.log.head() {
                true => (op.clone(), *identity),

                false => {
                    let arrow = bridge(made_on, &state.log)
                        .filter(|arrow| arrow.old_len() == op.old_len())?;
                    (op.transform(&arrow), EditIdentity::mint())
                }
            },
        };
        let nothing = op.is_empty()
            || op
                .iter()
                .all(|step| matches!(step, operation::op::Op::Retain(_)));
        (!nothing).then_some((op, identity))
    }
}

impl SyncState {
    /// Apply an operation and record it under `identity`.
    pub fn edit(&mut self, op: &Operation, identity: EditIdentity) {
        let old_len = self.text.byte_count().min(u32::MAX as usize) as u32;
        self.text = self.text.edit(op);
        self.log.record_as(identity, op, old_len);
    }
}

impl rebase::Action for SyncEdit {
    type State = SyncState;

    fn apply(self, state: &mut SyncState) -> Option<Self> {
        let base = state.log.clone();
        let (op, identity) = self.on(state)?;
        state.edit(&op, identity);
        Some(Self::Ours { base, op, identity })
    }
}

#[cfg(test)]
mod tests;
