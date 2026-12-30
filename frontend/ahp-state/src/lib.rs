// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Wire state (docs/channels.md §1, §4): the state of an AHP channel
//! as the protocol specifies it, held as a persistent value of our
//! own. It is applied to on the UI thread, kept once per speculation
//! in the rebase log, and carried in every dispatch and offer, so a
//! copy must cost nothing and a change must cost the change.
//!
//! The `ahp_types` structs are how a state is encoded on the wire.
//! They are turned into ours where a snapshot arrives (`of_wire`),
//! and the reference reducers over them (`ahp::reducers`) are the
//! contract that each `apply` here is tested against.

use std::marker::PhantomData;
use std::sync::Arc;

use ahp_types::actions::StateAction;

pub mod annotations;
pub mod changeset;
pub mod chat;
mod sequence;
pub mod session;

pub trait WireState: Clone + Send + Sync + 'static {
    /// The protocol's own struct for this state.
    type Wire;

    fn of_wire(wire: Self::Wire) -> Self;

    /// The state in the protocol's struct. Linear in the state: for a
    /// reconcile and for tests, never for an action.
    fn to_wire(&self) -> Self::Wire;

    /// Apply an action. Answers false, with the state as it was, when
    /// the action means nothing here: it names something the state
    /// does not hold, or belongs to another kind of channel.
    fn apply(&mut self, action: &StateAction) -> bool;
}

/// A wire state that a subscribe answers with: which member of the
/// protocol's snapshot it is.
pub trait FromSnapshot: WireState {
    fn from_snapshot(snapshot: ahp_types::state::SnapshotState) -> Option<Self::Wire>;
}

impl FromSnapshot for changeset::ChangesetState {
    fn from_snapshot(snapshot: ahp_types::state::SnapshotState) -> Option<Self::Wire> {
        match snapshot {
            ahp_types::state::SnapshotState::Changeset(state) => Some(*state),
            _ => None,
        }
    }
}

impl FromSnapshot for chat::ChatState {
    fn from_snapshot(snapshot: ahp_types::state::SnapshotState) -> Option<Self::Wire> {
        match snapshot {
            ahp_types::state::SnapshotState::Chat(state) => Some(*state),
            _ => None,
        }
    }
}

impl FromSnapshot for session::SessionState {
    fn from_snapshot(snapshot: ahp_types::state::SnapshotState) -> Option<Self::Wire> {
        match snapshot {
            ahp_types::state::SnapshotState::Session(state) => Some(*state),
            _ => None,
        }
    }
}

impl FromSnapshot for annotations::AnnotationsState {
    fn from_snapshot(snapshot: ahp_types::state::SnapshotState) -> Option<Self::Wire> {
        match snapshot {
            ahp_types::state::SnapshotState::Annotations(state) => Some(*state),
            _ => None,
        }
    }
}

/// An action of a channel whose wire state is `S`: what a dispatch
/// and an offer carry, and the speculation that the rebase log holds.
pub struct Action<S> {
    action: Arc<StateAction>,
    state: PhantomData<fn() -> S>,
}

impl<S> Action<S> {
    pub fn new(action: StateAction) -> Self {
        Self {
            action: Arc::new(action),
            state: PhantomData,
        }
    }

    /// The action as the wire holds it, shared.
    pub fn shared(action: Arc<StateAction>) -> Self {
        Self {
            action,
            state: PhantomData,
        }
    }

    pub fn get(&self) -> &StateAction {
        &self.action
    }

    pub fn arc(&self) -> &Arc<StateAction> {
        &self.action
    }
}

impl<S> Clone for Action<S> {
    fn clone(&self) -> Self {
        Self {
            action: Arc::clone(&self.action),
            state: PhantomData,
        }
    }
}

impl<S> PartialEq for Action<S> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.action, &other.action) || *self.action == *other.action
    }
}

impl<S> std::fmt::Debug for Action<S> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.action.fmt(out)
    }
}

impl<S: WireState> rebase::Action for Action<S> {
    type State = S;

    fn apply(self, state: &mut S) -> Option<Self> {
        state.apply(&self.action).then_some(self)
    }
}

/// An action is the same action on every state: the host applies
/// whatever it is sent, so it is sent once.
impl<S: WireState> rebase::channel::Speculation for Action<S> {
    type Action = Self;

    fn action(&self, _: &S) -> Option<Self> {
        Some(self.clone())
    }
}
