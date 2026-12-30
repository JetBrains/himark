// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! One channel's side of the rebase loop (docs/channels.md §6, §7): a
//! value, with no transport and no task. The loop that owns it feeds
//! it what arrives — dispatches and `took` from the UI, envelopes and
//! reconnect answers from the host — and takes from it what must
//! leave: actions for the wire, and offers and reconciles for the UI.

use rpds::VectorSync;

use crate::{Action, Dispatch, RebaseLog};

/// What the UI dispatches: a function of the state it is applied to,
/// to the action that it is there. The log applies it again each time
/// the state under it moves, and the action may come out another one.
///
/// It is pure: the same state gives the same action. On a channel
/// whose host applies whatever it is sent, it gives the same action on
/// every state where it gives one: an action that came out another one
/// is sent again, and such a host would apply both.
pub trait Speculation: Clone {
    /// What the host applies and the wire carries.
    type Action: Action + PartialEq;

    /// The action that this is on `state`; nothing when it means
    /// nothing there.
    fn action(&self, state: &State<Self>) -> Option<Self::Action>;
}

/// The state that the actions of a speculation apply to.
pub type State<S> = <<S as Speculation>::Action as Action>::State;

/// What the log applies: the host's action to the wire state, or a
/// speculation to the state before it.
#[derive(Clone)]
enum Logged<S: Speculation> {
    Host(S::Action),
    Own {
        speculation: S,

        /// The action that the speculation was when it was last
        /// applied. Nothing before it is: then the host was never sent
        /// one.
        action: Option<S::Action>,

        /// The last application gave another action than the one
        /// before it, or the first.
        changed: bool,
    },
}

impl<S: Speculation> Action for Logged<S> {
    type State = State<S>;

    fn apply(self, state: &mut State<S>) -> Option<Self> {
        match self {
            Logged::Host(action) => action.apply(state).map(Logged::Host),
            Logged::Own {
                speculation,
                action: before,
                ..
            } => {
                let action = speculation.action(state)?.apply(state)?;
                Some(Logged::Own {
                    speculation,
                    changed: before.as_ref() != Some(&action),
                    action: Some(action),
                })
            }
        }
    }
}

/// A speculation that the log just applied, for the wire.
struct Applied<A> {
    client_seq: ClientSeq,
    action: A,
    changed: bool,
}

fn applied<S: Speculation>(dispatch: Dispatch<EntryId, Logged<S>>) -> Option<Applied<S::Action>> {
    match (dispatch.id, dispatch.action) {
        (
            EntryId::Client(client_seq),
            Logged::Own {
                action: Some(action),
                changed,
                ..
            },
        ) => Some(Applied {
            client_seq,
            action,
            changed,
        }),
        _ => None,
    }
}

/// The number that the host gives to each action it applies
/// (`serverSeq`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerSeq(pub u64);

/// The number that a client gives to each action it dispatches
/// (`clientSeq`); the host's answer carries it back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientSeq(pub u64);

/// What an entry of the log is known by: the host's sequence number
/// for what the host confirmed, the client's for a speculation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryId {
    Host(ServerSeq),
    Client(ClientSeq),
}

/// An action for the wire, under the client sequence number that the
/// host's answer will carry.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing<A> {
    pub client_seq: ClientSeq,
    pub action: A,
}

/// The host's word on one action.
#[derive(Clone, Debug, PartialEq)]
pub struct Envelope<A> {
    /// The number of the action. A rejection has none of its own: the
    /// host applied nothing.
    pub server_seq: ServerSeq,

    /// The dispatch of this client that the envelope answers.
    pub own: Option<ClientSeq>,

    /// The host refused the dispatch.
    pub rejected: bool,

    pub action: A,
}

/// The action of a speculation that the host has not confirmed.
#[derive(Clone, Debug)]
struct Unconfirmed<A> {
    client_seq: ClientSeq,
    action: A,
}

/// A message from the rebase loop: the host applied actions that the
/// UI has not seen, or a speculation of the UI's is gone. It carries
/// everything; the offer function uses what its policy needs.
#[derive(Clone)]
pub struct Offer<S: Speculation> {
    /// The dispatches the loop had received when it made the offer.
    /// The UI takes the offer only if it has dispatched exactly that
    /// many; otherwise it has moved on and the offer is dropped.
    pub count: u64,

    /// The wire state as the host confirmed it.
    pub wire: State<S>,

    /// The speculative state the UI stands on.
    pub old_state: State<S>,

    /// The speculative state to stand on.
    pub new_state: State<S>,

    pub old_speculations: VectorSync<S::Action>,

    pub new_speculations: VectorSync<S::Action>,

    /// The actions received since the UI's state, in order. It is
    /// empty when only the speculations differ: a rejection receives
    /// nothing.
    pub received: VectorSync<S::Action>,
}

/// A message from the rebase loop: the host gave a state, and the
/// actions that led to it are lost. The offer function works from the
/// states alone.
#[derive(Clone)]
pub struct Reconcile<S: Speculation> {
    /// As in `Offer`.
    pub count: u64,

    /// The wire state as the host gave it.
    pub wire: State<S>,

    /// The wire state under `old_state`: what the host had confirmed
    /// when the UI last heard of it. `None` when `old_state` is.
    pub old_wire: Option<State<S>>,

    /// The speculative state the UI stands on. `None` for a channel
    /// that was just subscribed: there was no state.
    pub old_state: Option<State<S>>,

    /// The speculative state to stand on.
    pub new_state: State<S>,

    pub old_speculations: VectorSync<S::Action>,

    pub new_speculations: VectorSync<S::Action>,
}

/// What the rebase loop has for the UI.
#[derive(Clone)]
pub enum Update<S: Speculation> {
    Offer(Offer<S>),
    Reconcile(Reconcile<S>),
}

impl<S: Speculation> Update<S> {
    pub fn count(&self) -> u64 {
        match self {
            Update::Offer(offer) => offer.count,
            Update::Reconcile(reconcile) => reconcile.count,
        }
    }

    pub fn wire(&self) -> &State<S> {
        match self {
            Update::Offer(offer) => &offer.wire,
            Update::Reconcile(reconcile) => &reconcile.wire,
        }
    }

    pub fn new_state(&self) -> &State<S> {
        match self {
            Update::Offer(offer) => &offer.new_state,
            Update::Reconcile(reconcile) => &reconcile.new_state,
        }
    }

    pub fn new_speculations(&self) -> &VectorSync<S::Action> {
        match self {
            Update::Offer(offer) => &offer.new_speculations,
            Update::Reconcile(reconcile) => &reconcile.new_speculations,
        }
    }
}

impl<S: Speculation> Offer<S> {
    /// Does the offer undo something: is a speculation that the UI
    /// stands on gone without the host confirming it as it was sent?
    /// A rejection, an answer with another action, a speculation that
    /// is another action now or none, and a reconnect all do.
    pub fn undoes(&self) -> bool {
        self.old_speculations
            .iter()
            .any(|old| !self.new_speculations.iter().any(|new| new == old))
    }
}

/// Where the UI stands: its speculative state and its speculations,
/// each under its client sequence number.
#[derive(Clone)]
struct UiState<S: Speculation> {
    /// The wire state under `state`.
    wire: Option<State<S>>,
    state: Option<State<S>>,
    speculations: VectorSync<Unconfirmed<S::Action>>,
}

impl<S: Speculation> UiState<S> {
    fn actions(&self) -> VectorSync<S::Action> {
        self.speculations
            .iter()
            .map(|speculation| speculation.action.clone())
            .collect()
    }

    /// The host confirmed a speculation as it was sent: it is state
    /// now, and no speculation of the UI's.
    fn confirm(&mut self, client_seq: ClientSeq) {
        self.speculations = self
            .speculations
            .iter()
            .filter(|speculation| speculation.client_seq != client_seq)
            .cloned()
            .collect();
    }
}

struct PendingUpdate<S: Speculation> {
    count: u64,

    /// Where the UI stands once it took the offer.
    ui: UiState<S>,

    /// The update is a reconcile: it carries the host's state.
    replaces_state: bool,
}

pub struct Channel<S: Speculation> {
    log: RebaseLog<EntryId, Logged<S>>,

    /// A speculation that was applied again came out another action
    /// and was sent again: every one after it is sent again too, until
    /// none waits. The host that refused the first for the state it
    /// was made on refused those after it with it.
    sending_rest: bool,

    /// The dispatches received.
    count: u64,

    ui: UiState<S>,

    /// The actions received since `ui`.
    received: VectorSync<S::Action>,

    /// The host gave a state since `ui`: the actions that led to it
    /// are lost, and the offer that carries it carries none.
    state_replaced: bool,

    /// The actions received since the pending offer was made. It
    /// does not carry them; the offer after it will.
    received_after: VectorSync<S::Action>,

    /// The wire state moved and the UI has not been offered it.
    due: bool,

    /// The offer made and not yet taken.
    pending: Option<PendingUpdate<S>>,
}

impl<S: Speculation> Channel<S> {
    /// A channel that was just subscribed, on the host's snapshot. Its
    /// first offer is due: from no state, with no actions.
    pub fn new(state: State<S>, server_seq: ServerSeq) -> Self {
        Self {
            log: RebaseLog::new(state, EntryId::Host(server_seq)),
            sending_rest: false,
            count: 0,
            ui: UiState {
                wire: None,
                state: None,
                speculations: VectorSync::new_sync(),
            },
            received: VectorSync::new_sync(),
            state_replaced: true,
            received_after: VectorSync::new_sync(),
            due: true,
            pending: None,
        }
    }

    /// The wire state as the host confirmed it.
    pub fn wire(&self) -> &State<S> {
        self.log.committed()
    }

    /// The speculations that the host has not answered.
    pub fn unanswered(&self) -> usize {
        self.log.pending()
    }

    /// A dispatch from the UI: a speculation, the action that it is on
    /// the state the UI stands on, and the state that the action gave.
    /// Answers what goes to the wire, if anything does.
    pub fn dispatch(
        &mut self,
        client_seq: ClientSeq,
        after: State<S>,
        speculation: S,
        action: S::Action,
    ) -> Option<Outgoing<S::Action>> {
        self.count += 1;
        let ahead = self.due || self.pending.is_some();
        self.ui = UiState {
            wire: self.ui.wire.clone(),
            state: Some(after.clone()),
            speculations: self.ui.speculations.push_back(Unconfirmed {
                client_seq,
                action: action.clone(),
            }),
        };
        let placed = if ahead || self.log.is_rebasing() {
            // Made on a state this log has left: the offer in flight
            // does not fit the UI any more and is dropped there. The
            // speculation is applied where the log stands, and a new
            // offer is due.
            self.drop_pending();
            self.log.local(
                EntryId::Client(client_seq),
                Logged::Own {
                    speculation,
                    action: None,
                    changed: true,
                },
            )
        } else {
            self.log.local_applied(
                EntryId::Client(client_seq),
                Logged::Own {
                    speculation,
                    action: Some(action),
                    changed: true,
                },
                after,
            )
        };
        placed.and_then(applied).map(|applied| Outgoing {
            client_seq: applied.client_seq,
            action: applied.action,
        })
    }

    /// A dispatch from a UI that sends the speculation alone: the
    /// action is what the speculation is on the state the UI stands
    /// on, and that state with the action applied is where it stands
    /// next. The messages of a UI arrive in the order it sent them, so
    /// the state it stands on is the one this channel knows.
    pub fn dispatch_speculation(
        &mut self,
        client_seq: ClientSeq,
        speculation: S,
    ) -> Option<Outgoing<S::Action>> {
        let applied = self.ui.state.clone().and_then(|mut after| {
            let action = speculation.action(&after)?.apply(&mut after)?;
            Some((after, action))
        });
        match applied {
            Some((after, action)) => self.dispatch(client_seq, after, speculation, action),
            // It is nothing where the UI stands: the UI counts it, and
            // the next update starts from where the UI stood.
            None => {
                self.count += 1;
                self.drop_pending();
                None
            }
        }
    }

    /// The UI dispatched on the state it stood on: the offer in
    /// flight does not fit it any more, and another is due.
    fn drop_pending(&mut self) {
        if self.pending.take().is_some() {
            // What the dropped offer carried and what came after it
            // are one run again, for the offer to come.
            let received_after =
                std::mem::replace(&mut self.received_after, VectorSync::new_sync());
            for action in received_after.iter() {
                self.received.push_back_mut(action.clone());
            }
        }
        self.due = true;
    }

    /// The UI took the offer made at this count.
    pub fn took(&mut self, count: u64) {
        match self.pending.take() {
            Some(taken) if taken.count == count => {
                self.ui = taken.ui;
                self.received = std::mem::replace(&mut self.received_after, VectorSync::new_sync());
                if taken.replaces_state {
                    self.state_replaced = false;
                }
            }
            other => self.pending = other,
        }
    }

    /// An envelope of the channel. `own` is the client sequence number
    /// in its origin when the origin is this client; `rejected` is the
    /// presence of a rejection reason.
    pub fn envelope(
        &mut self,
        server_seq: ServerSeq,
        own: Option<ClientSeq>,
        rejected: bool,
        action: S::Action,
    ) {
        let held = own.map(EntryId::Client).filter(|id| self.log.holds(id));
        match held {
            Some(id) if rejected => {
                self.log.reject(&id);
                self.due = true;
            }
            Some(id) => {
                let as_sent = self.log.head().is_some_and(|(head, sent)| {
                    *head == id
                        && matches!(sent, Logged::Own { action: Some(sent), .. } if *sent == action)
                });
                if as_sent {
                    // The speculative state does not change: no offer.
                    self.log.ack(&id);
                    if let Some(client_seq) = own {
                        self.ui.confirm(client_seq);
                        if let Some(pending) = &mut self.pending {
                            pending.ui.confirm(client_seq);
                        }
                    }
                    return;
                }
                // The host answered with another action than the one
                // sent, or out of the order they were sent in: the
                // speculation goes, and what the host applied is
                // applied.
                self.log.reject(&id);
                self.foreign(server_seq, action);
            }
            // A rejection of something this log does not hold: a
            // reconnect dropped it already.
            None if rejected => {}
            None => self.foreign(server_seq, action),
        }
    }

    fn foreign(&mut self, server_seq: ServerSeq, action: S::Action) {
        // An action that means nothing on the wire state is no part of
        // an offer: the offer function would apply to local state what
        // the wire state refused.
        if !self
            .log
            .remote(EntryId::Host(server_seq), Logged::Host(action.clone()))
        {
            return;
        }
        match self.pending {
            Some(_) => self.received_after.push_back_mut(action),
            None => self.received.push_back_mut(action),
        }
        self.due = true;
    }

    /// A reconnect that the host answered with the envelopes missed,
    /// in order. They are taken as live ones are. A speculation that
    /// none of them answers never reached the host: each is applied
    /// again and answered here, in order, to be sent again.
    pub fn replay(
        &mut self,
        envelopes: impl IntoIterator<Item = Envelope<S::Action>>,
    ) -> Vec<Outgoing<S::Action>> {
        for envelope in envelopes {
            self.envelope(
                envelope.server_seq,
                envelope.own,
                envelope.rejected,
                envelope.action,
            );
            // Whole before the next one, as between live envelopes:
            // an answer is matched against the head speculation.
            while self.log.step().is_some() {}
        }
        let held = self.log.pending();
        self.log.requeue();
        let mut unanswered = Vec::new();
        while let Some(dispatch) = self.log.step() {
            if let Some(applied) = applied(dispatch) {
                unanswered.push(Outgoing {
                    client_seq: applied.client_seq,
                    action: applied.action,
                });
            }
        }
        self.sending_rest = false;
        // A speculation that means nothing any more left the log.
        self.due |= self.log.pending() < held;
        unanswered
    }

    /// A reconnect that the host answered with its state: the actions
    /// that led to it are lost. The log keeps no speculation: the
    /// reconcile carries the state that the UI stood on, and the offer
    /// function dispatches anew what the host's state lacks.
    pub fn snapshot(&mut self, state: State<S>, server_seq: ServerSeq) {
        self.log.reset(state, EntryId::Host(server_seq));
        // An offer in flight is from before the state: the UI may still
        // take it, and the reconcile follows from where that one ends.
        // No action received before the state is due after it.
        if let Some(pending) = &mut self.pending {
            pending.replaces_state = false;
        }
        self.received_after = VectorSync::new_sync();
        self.received = VectorSync::new_sync();
        self.state_replaced = true;
        self.due = true;
    }

    pub fn is_rebasing(&self) -> bool {
        self.log.is_rebasing()
    }

    /// Apply one waiting speculation again. Answers its action for
    /// the wire when the host was not sent it: it came out another
    /// action, it was never sent, or one before it was sent again.
    pub fn step(&mut self) -> Option<Outgoing<S::Action>> {
        let applied = self.log.step().and_then(applied);
        let outgoing = applied.and_then(|applied| {
            self.sending_rest |= applied.changed;
            self.sending_rest.then_some(Outgoing {
                client_seq: applied.client_seq,
                action: applied.action,
            })
        });
        if !self.log.is_rebasing() {
            self.sending_rest = false;
        }
        outgoing
    }

    /// Apply every waiting speculation again. Answers the actions for
    /// the wire, in order.
    pub fn apply_again(&mut self) -> Vec<Outgoing<S::Action>> {
        let mut outgoing = Vec::new();
        while self.is_rebasing() {
            outgoing.extend(self.step());
        }
        outgoing
    }

    /// What the UI is due, when something is, the log is whole and
    /// nothing is waiting to be taken. One at a time: each starts
    /// where the one before it ends.
    pub fn update(&mut self) -> Option<Update<S>> {
        if !self.due || self.pending.is_some() || self.log.is_rebasing() {
            return None;
        }
        self.due = false;
        let ui = UiState {
            wire: Some(self.log.committed().clone()),
            state: Some(self.log.display().clone()),
            speculations: self
                .log
                .speculations()
                .filter_map(|(id, logged)| match (id, logged) {
                    (
                        EntryId::Client(client_seq),
                        Logged::Own {
                            action: Some(action),
                            ..
                        },
                    ) => Some(Unconfirmed {
                        client_seq: *client_seq,
                        action: action.clone(),
                    }),
                    _ => None,
                })
                .collect(),
        };
        let update = match (&self.ui.state, self.state_replaced) {
            (Some(old_state), false) => Update::Offer(Offer {
                count: self.count,
                wire: self.log.committed().clone(),
                old_state: old_state.clone(),
                new_state: self.log.display().clone(),
                old_speculations: self.ui.actions(),
                new_speculations: ui.actions(),
                received: self.received.clone(),
            }),
            (old_state, _) => Update::Reconcile(Reconcile {
                count: self.count,
                wire: self.log.committed().clone(),
                old_wire: self.ui.wire.clone(),
                old_state: old_state.clone(),
                new_state: self.log.display().clone(),
                old_speculations: self.ui.actions(),
                new_speculations: ui.actions(),
            }),
        };
        self.pending = Some(PendingUpdate {
            count: self.count,
            ui,
            replaces_state: self.state_replaced,
        });
        Some(update)
    }
}
