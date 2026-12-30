// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! A document channel in the rebase loop (docs/channels.md §11).
//!
//! The host gives the text of a document and nothing of how the
//! document here came to its own. So the channel begins unadopted:
//! it tells the UI the host's text, and the UI answers with that text
//! as a state whose edit log continues the document's. From there it
//! is a `Channel<DocumentEdit>`. A reconnect that lost the edits
//! between gives a text again, and the channel is unadopted again.

use std::sync::Arc;

use ahp_types::actions::StateAction;
use ahp_wire::channels::{ChannelState, ClientSeq, Erased, ErasedChannel, ServerSeq};
use ahp_wire::resource_documents::{document_action, wire_action};
use documents::sync::SyncState;
use himark_ahp_ext_types::documents::Uid;
use rebase::channel::{Channel, Envelope, Outgoing, Update};
use text::text::Text;

use crate::speculation::{DocumentAction, DocumentEdit, DocumentState};

/// What the UI dispatches on a document channel.
pub(crate) enum DocumentDispatch {
    /// The document stands on the host's text of `version`: `state` is
    /// that text, with an edit log that continues the document's.
    Adopted { state: SyncState, version: Uid },

    Edit(DocumentEdit),
}

/// What a document channel has for the UI.
pub(crate) enum DocumentUpdate {
    /// The host gave the text of the document: at the subscribe, or at
    /// a reconnect that lost the edits between.
    Opened { text: Text, version: Uid },

    Moved(Update<DocumentEdit>),
}

pub(crate) struct DocumentChannel(Phase);

enum Phase {
    Unadopted {
        text: Text,
        version: Uid,
        server_seq: ServerSeq,

        /// The UI was told the text.
        told: bool,

        /// What the host applied to the text since.
        held: Vec<Envelope<DocumentAction>>,
    },
    Live(Channel<DocumentEdit>),
}

fn unadopted(state: ChannelState, server_seq: ServerSeq) -> Option<Phase> {
    let ChannelState::Extension(state) = state else {
        return None;
    };
    let state: himark_ahp_ext_types::documents::DocumentState =
        serde_json::from_value(state).ok()?;
    Some(Phase::Unadopted {
        text: Text::from_string_exact(&state.text),
        version: state.version,
        server_seq,
        told: false,
        held: Vec::new(),
    })
}

pub(crate) fn make(state: ChannelState, server_seq: ServerSeq) -> Option<Box<dyn ErasedChannel>> {
    Some(Box::new(DocumentChannel(unadopted(state, server_seq)?)))
}

fn of_host(envelope: Envelope<StateAction>) -> Option<Envelope<DocumentAction>> {
    Some(Envelope {
        server_seq: envelope.server_seq,
        own: envelope.own,
        rejected: envelope.rejected,
        action: DocumentAction::of_host(document_action(&envelope.action)?),
    })
}

fn for_wire(outgoing: Outgoing<DocumentAction>) -> Outgoing<Arc<StateAction>> {
    Outgoing {
        client_seq: outgoing.client_seq,
        action: Arc::new(wire_action(&outgoing.action.applied)),
    }
}

impl ErasedChannel for DocumentChannel {
    fn dispatch(&mut self, client_seq: ClientSeq, dispatch: Erased) -> Option<Arc<StateAction>> {
        let dispatch = *dispatch.downcast::<DocumentDispatch>().ok()?;
        match (&mut self.0, dispatch) {
            (
                Phase::Unadopted {
                    version,
                    server_seq,
                    held,
                    ..
                },
                DocumentDispatch::Adopted {
                    state,
                    version: adopted,
                },
            ) if *version == adopted => {
                let mut channel = Channel::new(
                    DocumentState {
                        sync: state,
                        version: adopted,
                    },
                    *server_seq,
                );
                // The UI stands on the state: it made it.
                if let Some(first) = channel.update() {
                    channel.took(first.count());
                }
                channel.replay(std::mem::take(held));
                self.0 = Phase::Live(channel);
                None
            }
            (Phase::Live(channel), DocumentDispatch::Edit(edit)) => channel
                .dispatch_speculation(client_seq, edit)
                .map(|outgoing| for_wire(outgoing).action),
            // An adoption of a text that the host has replaced since;
            // an edit made before the UI heard of the host's text: the
            // adoption of that text carries it.
            _ => None,
        }
    }

    fn took(&mut self, count: u64) {
        if let Phase::Live(channel) = &mut self.0 {
            channel.took(count);
        }
    }

    fn envelope(
        &mut self,
        server_seq: ServerSeq,
        own: Option<ClientSeq>,
        rejected: bool,
        action: StateAction,
    ) {
        let Some(envelope) = of_host(Envelope {
            server_seq,
            own,
            rejected,
            action,
        }) else {
            return;
        };
        match &mut self.0 {
            Phase::Unadopted { held, .. } => held.push(envelope),
            Phase::Live(channel) => channel.envelope(
                envelope.server_seq,
                envelope.own,
                envelope.rejected,
                envelope.action,
            ),
        }
    }

    fn replay(&mut self, envelopes: Vec<Envelope<StateAction>>) -> Vec<Outgoing<Arc<StateAction>>> {
        let envelopes = envelopes.into_iter().filter_map(of_host);
        match &mut self.0 {
            Phase::Unadopted { held, .. } => {
                held.extend(envelopes);
                Vec::new()
            }
            Phase::Live(channel) => channel.replay(envelopes).into_iter().map(for_wire).collect(),
        }
    }

    fn snapshot(&mut self, state: ChannelState, server_seq: ServerSeq) -> bool {
        match unadopted(state, server_seq) {
            Some(phase) => {
                self.0 = phase;
                true
            }
            None => false,
        }
    }

    fn apply_again(&mut self) -> Vec<Outgoing<Arc<StateAction>>> {
        match &mut self.0 {
            Phase::Unadopted { .. } => Vec::new(),
            Phase::Live(channel) => channel.apply_again().into_iter().map(for_wire).collect(),
        }
    }

    fn update(&mut self) -> Option<Erased> {
        let update = match &mut self.0 {
            Phase::Unadopted {
                text,
                version,
                told,
                ..
            } => {
                if std::mem::replace(told, true) {
                    return None;
                }
                DocumentUpdate::Opened {
                    text: text.clone(),
                    version: *version,
                }
            }
            Phase::Live(channel) => DocumentUpdate::Moved(channel.update()?),
        };
        Some(Box::new(update))
    }

    /// An unadopted channel has the document's own edits to hear of
    /// yet: nothing is answered until it has.
    fn unanswered(&self) -> usize {
        match &self.0 {
            Phase::Unadopted { .. } => 1,
            Phase::Live(channel) => channel.unanswered(),
        }
    }

    /// A host holds its documents in memory, and numbers their
    /// channels from one in every life.
    fn outlives_host(&self) -> bool {
        false
    }
}
