// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::collections::VecDeque;

pub mod channel;
pub mod driver;

pub trait Action: Clone {
    type State: Clone;

    fn apply(self, state: &mut Self::State) -> Option<Self>;
}

#[derive(Clone, Debug)]
struct Entry<I, A: Action> {
    id: I,
    action: A,
    after: A::State,
}

#[derive(Clone, Debug)]
pub struct Dispatch<I, A: Action> {
    pub id: I,
    pub base: I,
    pub action: A,
    pub before: A::State,
}

#[derive(Clone, Debug)]
pub struct RebaseLog<I, A: Action> {
    committed: A::State,
    version: I,
    speculation: Vec<Entry<I, A>>,

    rebasing: VecDeque<(I, A)>,
}

impl<I: Clone + Eq, A: Action> RebaseLog<I, A> {
    pub fn new(state: A::State, version: I) -> Self {
        Self {
            committed: state,
            version,
            speculation: Vec::new(),
            rebasing: VecDeque::new(),
        }
    }

    pub fn display(&self) -> &A::State {
        match self.speculation.last() {
            Some(entry) => &entry.after,
            None => &self.committed,
        }
    }

    pub fn committed(&self) -> &A::State {
        &self.committed
    }

    pub fn version(&self) -> &I {
        &self.version
    }

    pub(crate) fn is_rebasing(&self) -> bool {
        !self.rebasing.is_empty()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn is_settled(&self) -> bool {
        self.speculation.is_empty() && self.rebasing.is_empty()
    }

    pub fn pending(&self) -> usize {
        self.speculation.len() + self.rebasing.len()
    }

    pub fn local(&mut self, id: I, action: A) -> Option<Dispatch<I, A>> {
        if self.is_rebasing() {
            self.rebasing.push_back((id, action));
            return None;
        }
        self.push(id, action)
    }

    /// Answers whether the action applied to the committed state.
    pub fn remote(&mut self, version: I, action: A) -> bool {
        let applied = action.apply(&mut self.committed).is_some();
        self.version = version;
        self.requeue();
        applied
    }

    pub fn ack(&mut self, id: &I) -> bool {
        let Some(head) = self.speculation.first() else {
            return false;
        };
        if head.id != *id {
            return false;
        }
        let head = self.speculation.remove(0);
        self.committed = head.after;
        self.version = head.id;
        true
    }

    /// A local action that its author has applied already, on the
    /// state this log displays: it goes on the tip with `after` as its
    /// result. Mid-rebase the display is not what the author stood on,
    /// and the action waits its turn like any other.
    pub fn local_applied(&mut self, id: I, action: A, after: A::State) -> Option<Dispatch<I, A>> {
        if self.is_rebasing() {
            self.rebasing.push_back((id, action));
            return None;
        }
        let base = match self.speculation.last() {
            Some(entry) => entry.id.clone(),
            None => self.version.clone(),
        };
        let before = self.display().clone();
        self.speculation.push(Entry {
            id: id.clone(),
            action: action.clone(),
            after,
        });
        Some(Dispatch {
            id,
            base,
            action,
            before,
        })
    }

    /// Does the log hold a speculation under this id?
    pub fn holds(&self, id: &I) -> bool {
        self.speculation.iter().any(|entry| entry.id == *id)
            || self.rebasing.iter().any(|(held, _)| held == id)
    }

    /// The head speculation, when the log is settled on it.
    pub fn head(&self) -> Option<(&I, &A)> {
        self.speculation
            .first()
            .map(|entry| (&entry.id, &entry.action))
    }

    /// The speculations, oldest first: those applied, then those still
    /// waiting to be applied again.
    pub fn speculations(&self) -> impl Iterator<Item = (&I, &A)> {
        self.speculation
            .iter()
            .map(|entry| (&entry.id, &entry.action))
            .chain(self.rebasing.iter().map(|(id, action)| (id, action)))
    }

    /// The server refused a speculation: it leaves the log, and every
    /// speculation after it is applied again without it.
    pub fn reject(&mut self, id: &I) -> bool {
        if let Some(at) = self.speculation.iter().position(|entry| entry.id == *id) {
            for entry in self.speculation.drain(at..).skip(1).rev() {
                self.rebasing.push_front((entry.id, entry.action));
            }
            return true;
        }
        match self.rebasing.iter().position(|(held, _)| held == id) {
            Some(at) => {
                self.rebasing.remove(at);
                true
            }
            None => false,
        }
    }

    /// Every speculation waits to be applied again, in order, as after
    /// a remote action: `step` answers each as a dispatch. For a
    /// connection that was lost: what the server has not answered, it
    /// never received.
    pub fn requeue(&mut self) {
        for entry in self.speculation.drain(..).rev() {
            self.rebasing.push_front((entry.id, entry.action));
        }
    }

    /// The server's state, taken whole: it is the committed state, and
    /// no speculation survives it.
    pub fn reset(&mut self, state: A::State, version: I) {
        self.committed = state;
        self.version = version;
        self.speculation.clear();
        self.rebasing.clear();
    }

    pub fn step(&mut self) -> Option<Dispatch<I, A>> {
        while let Some((id, action)) = self.rebasing.pop_front() {
            if let Some(dispatch) = self.push(id, action) {
                return Some(dispatch);
            }
        }
        None
    }

    fn push(&mut self, id: I, action: A) -> Option<Dispatch<I, A>> {
        let base = match self.speculation.last() {
            Some(entry) => entry.id.clone(),
            None => self.version.clone(),
        };
        let before = self.display().clone();
        let mut after = before.clone();
        let action = action.apply(&mut after)?;
        self.speculation.push(Entry {
            id: id.clone(),
            action: action.clone(),
            after,
        });
        Some(Dispatch {
            id,
            base,
            action,
            before,
        })
    }
}

#[cfg(test)]
mod channel_tests;
#[cfg(test)]
mod tests;
