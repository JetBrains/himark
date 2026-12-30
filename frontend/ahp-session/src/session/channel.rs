// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The session channel (docs/channels.md). A session has one
//! subscription, whoever asks for it: the client that entered the
//! session and the driver that reads its change-set catalogue share
//! it. Its offer function moves the session's mirror in the catalog
//! and fans the rest out to the collections that own it.

use std::sync::Arc;

use ahp_changes::changes::ChangesWire;
use ahp_state::session::SessionState;
use ahp_types::actions::StateAction;
use ahp_types::state::ChatSummary;
use ahp_wire::channels::{self, Offer, OfferFunction, Reconcile};
use ahp_wire::client::{ChatUri, Servers, SessionChannel};
use ahp_wire::SessionId;
use imba::command::{Fx, OneShot};
use imba::store::{Id, Store};
use imba::ui::UiCtx;

use super::agents::Agents;

/// What follows an `enter`, once: the mirror stands, or the reason
/// why the channel closed before it did.
pub type Entered = Box<dyn FnOnce(&mut Store, &mut Fx<'_>, Result<(), String>) + Send + Sync>;

#[derive(Clone, Default)]
struct SessionChannels {
    /// The sessions whose channel is subscribed.
    subscribed: rpds::HashTrieSetSync<SessionId>,

    /// The driver that reads the change-set catalogue of a session.
    catalogs: rpds::HashTrieMapSync<SessionId, Id<ChangesWire>>,

    /// Who waits for the first reconcile of a session.
    waiting: rpds::HashTrieMapSync<SessionId, rpds::VectorSync<OneShot<Entered>>>,

    /// The sessions that left, until a command that has effects
    /// unsubscribes their channels.
    left: rpds::VectorSync<SessionId>,
}

fn held(store: &Store) -> SessionChannels {
    store.get::<SessionChannels>().cloned().unwrap_or_default()
}

/// Subscribe the channel of `key`, unless it is subscribed.
pub fn subscribe(store: &mut Store, fx: &mut Fx<'_>, key: &SessionId) {
    unsubscribe_left(store, fx);
    if held(store).subscribed.contains(key) {
        return;
    }
    store.update::<SessionChannels>(|held| {
        held.subscribed.insert_mut(key.clone());
    });
    channels::subscribe::<SessionState>(
        store,
        fx,
        key.host,
        &key.session.as_channel(),
        Arc::new(SessionOfferFunction { key: key.clone() }),
    );
}

/// Enter a session: its channel is subscribed and the mirror follows
/// it. `entered` hears the mirror stand: at once when the channel has
/// its state, else with the first reconcile.
pub fn enter(store: &mut Store, fx: &mut Fx<'_>, key: &SessionId, entered: Entered) {
    if Servers::client(store, key.host).is_none() {
        entered(store, fx, Err("the host is not registered".to_owned()));
        return;
    }
    subscribe(store, fx, key);
    match channels::state::<SessionState>(store, key.host, &key.session.as_channel()) {
        Some(state) => {
            reconcile(store, key, &state, fx);
            entered(store, fx, Ok(()));
        }
        None => store.update::<SessionChannels>(|held| {
            let waiting = held.waiting.get(key).cloned().unwrap_or_default();
            held.waiting
                .insert_mut(key.clone(), waiting.push_back(OneShot::new(entered)));
        }),
    }
}

/// The driver `wire` reads the change-set catalogue of `key`: the
/// channel is subscribed, and its catalogue goes to the driver.
pub fn follow_catalog(store: &mut Store, fx: &mut Fx<'_>, wire: Id<ChangesWire>, key: &SessionId) {
    store.update::<SessionChannels>(|held| {
        held.catalogs.insert_mut(key.clone(), wire);
    });
    subscribe(store, fx, key);
}

/// No driver reads the catalogue of `key` any more. A session that
/// was not entered has no other reader, and leaves.
pub(crate) fn leave_catalog(store: &mut Store, key: &SessionId) {
    store.update::<SessionChannels>(|held| {
        held.catalogs.remove_mut(key);
    });
    if Agents::channel(store, key).is_none() {
        leave(store, key);
    }
}

/// The session is gone from this client: nothing follows its channel.
/// The channel is unsubscribed by the next command that has effects.
pub(crate) fn leave(store: &mut Store, key: &SessionId) {
    if !held(store).subscribed.contains(key) {
        return;
    }
    store.update::<SessionChannels>(|held| {
        held.subscribed.remove_mut(key);
        held.catalogs.remove_mut(key);
        held.waiting.remove_mut(key);
        held.left.push_back_mut(key.clone());
    });
}

/// Unsubscribe the channels of the sessions that left.
pub(crate) fn unsubscribe_left(store: &mut Store, fx: &mut Fx<'_>) {
    let left = held(store).left;
    if left.is_empty() {
        return;
    }
    store.update::<SessionChannels>(|held| {
        held.left = rpds::VectorSync::new_sync();
    });
    for key in left.iter() {
        channels::unsubscribe(store, fx, key.host, &key.session.as_channel());
    }
}

fn take_waiting(store: &mut Store, key: &SessionId) -> rpds::VectorSync<OneShot<Entered>> {
    let waiting = held(store).waiting.get(key).cloned().unwrap_or_default();
    if !waiting.is_empty() {
        store.update::<SessionChannels>(|held| {
            held.waiting.remove_mut(key);
        });
    }
    waiting
}

/// The offer function of a session channel.
struct SessionOfferFunction {
    key: SessionId,
}

impl SessionOfferFunction {
    /// The mirror and the catalogue become what `state` says: the
    /// actions that lead to it are not known. `first` is the state of
    /// the subscribe.
    fn build_from(&self, store: &mut Store, state: &SessionState, first: bool, fx: &mut Fx<'_>) {
        let key = &self.key;
        let waiting = take_waiting(store, key);
        // A session that was not entered has no mirror: only its
        // catalogue is read.
        if Agents::channel(store, key).is_some() || !waiting.is_empty() {
            reconcile(store, key, state, fx);
        }
        if let Some(wire) = held(store).catalogs.get(key).copied() {
            ahp_changes::changes::adopt_session(store, key, wire, state, first, fx);
        }
        for entered in waiting.iter().filter_map(OneShot::take) {
            entered(store, fx, Ok(()));
        }
    }
}

impl OfferFunction<SessionState> for SessionOfferFunction {
    fn offer(&self, store: &mut Store, _ui: &UiCtx, fx: &mut Fx<'_>, offer: &Offer<SessionState>) {
        if offer.undoes() {
            self.build_from(store, &offer.new_state, false, fx);
        } else {
            apply_channel_actions(
                store,
                &self.key,
                offer.received.iter().map(|action| action.get()),
                fx,
            );
        }
    }

    fn reconcile(
        &self,
        store: &mut Store,
        _ui: &UiCtx,
        fx: &mut Fx<'_>,
        reconcile: &Reconcile<SessionState>,
    ) {
        let first = reconcile.old_state.is_none();
        self.build_from(store, &reconcile.new_state, first, fx);
    }

    /// The host refused the subscribe, or a reconnect found the
    /// session gone. The mirror stays as the catalog has it.
    fn closed(&self, store: &mut Store, _ui: &UiCtx, fx: &mut Fx<'_>, reason: &str) {
        let key = &self.key;
        let waiting = take_waiting(store, key);
        let catalog = held(store).catalogs.get(key).copied();
        store.update::<SessionChannels>(|held| {
            held.subscribed.remove_mut(key);
            held.catalogs.remove_mut(key);
        });
        if let Some(wire) = catalog {
            ahp_changes::changes::session_closed(store, wire, &key.session, reason);
        }
        for entered in waiting.iter().filter_map(OneShot::take) {
            entered(store, fx, Err(reason.to_owned()));
        }
    }
}

/// The mirror of a session whose channel stands on `state`.
fn mirror_of(state: &SessionState) -> SessionChannel {
    let mut channel = SessionChannel {
        provider: state.provider().to_owned(),
        default_chat: state.default_chat().map(ChatUri::new),
        working_directories: state
            .working_directories()
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect(),
        config: state.config_schema().map(|schema| {
            Arc::new(ahp_types::state::SessionConfigState {
                schema: schema.clone(),
                values: state
                    .config_values()
                    .into_iter()
                    .flatten()
                    .map(|(key, value)| (key.to_owned(), value.clone()))
                    .collect(),
            })
        }),
        ..SessionChannel::default()
    };
    channel.set_chats(state.chats().cloned().collect());
    channel
}

/// The mirror becomes what `state` says, whole, and the collections
/// that hold the folders of the session follow.
fn reconcile(store: &mut Store, key: &SessionId, state: &SessionState, fx: &mut Fx<'_>) {
    Agents::set_channel(store, key, mirror_of(state));
    sync_folders(store, key, true, fx);
}

/// The collections that hold the folders of the session take the
/// folders of the mirror: the change sets hold exactly them, and with
/// `grew` the comments and the diagnostics of each are armed.
fn sync_folders(store: &mut Store, key: &SessionId, grew: bool, fx: &mut Fx<'_>) {
    let Some(state) = super::state::Hosts::state(store, key).cloned() else {
        return;
    };
    let folders = super::folders::session_folders(store, key);
    ahp_changes::changes::sync_folders(
        store,
        state.changes_wire(),
        &key.session,
        state.folder_list(),
        folders.clone(),
        fx,
    );
    if grew {
        let (comments, diagnostics) = (state.comments_wire(), state.diagnostics_wire());
        for folder in folders {
            ahp_comments::ensure(store, comments, &folder, fx);
            ahp_lsp::diagnostics::ensure(store, diagnostics, &folder, fx);
        }
    }
}

/// Apply actions of the session channel, in order: to the mirror, if
/// the session has one, and the change-set catalogue to the driver
/// that reads it.
pub fn apply_channel_actions<'a>(
    store: &mut Store,
    key: &SessionId,
    actions: impl IntoIterator<Item = &'a StateAction>,
    fx: &mut Fx<'_>,
) {
    let mut mirror = Agents::channel(store, key);
    let mut changed = false;
    let mut folders_grew = false;
    let mut folders_shrank = false;
    for action in actions {
        if let StateAction::SessionChangesetsChanged(changed) = action {
            if let Some(wire) = held(store).catalogs.get(key).copied() {
                ahp_changes::changes::adopt_catalog(
                    store,
                    key,
                    wire,
                    changed.changesets.as_deref().unwrap_or_default(),
                    fx,
                );
            }
            continue;
        }
        let Some(channel) = mirror.as_mut() else {
            continue;
        };
        changed |= matches!(
            action,
            StateAction::SessionChatAdded(_)
                | StateAction::SessionChatRemoved(_)
                | StateAction::SessionChatUpdated(_)
                | StateAction::SessionWorkingDirectorySet(_)
                | StateAction::SessionWorkingDirectoryRemoved(_)
                | StateAction::SessionConfigChanged(_)
        );
        match action {
            StateAction::SessionChatAdded(added) => {
                let kept: rpds::VectorSync<ChatSummary> = channel
                    .chats
                    .iter()
                    .filter(|held| held.resource != added.summary.resource)
                    .cloned()
                    .collect();
                let mut chats = kept;
                chats.push_back_mut(added.summary.clone());
                channel.set_chats(chats);
            }
            StateAction::SessionChatRemoved(removed) => {
                let kept = channel
                    .chats
                    .iter()
                    .filter(|held| held.resource != removed.chat)
                    .cloned()
                    .collect();
                channel.set_chats(kept);
            }
            StateAction::SessionChatUpdated(updated) => {
                let merged = channel
                    .chats
                    .iter()
                    .map(|held| {
                        let mut held = held.clone();
                        if held.resource == updated.chat {
                            merge_chat_summary(&mut held, updated);
                        }
                        held
                    })
                    .collect();
                channel.set_chats(merged);
            }
            StateAction::SessionWorkingDirectorySet(set) => {
                if !channel
                    .working_directories
                    .iter()
                    .any(|held| held == &set.directory)
                {
                    channel
                        .working_directories
                        .push_back_mut(set.directory.clone());
                    folders_grew = true;
                }
            }
            StateAction::SessionWorkingDirectoryRemoved(removed) => {
                folders_shrank |= channel
                    .working_directories
                    .iter()
                    .any(|held| *held == removed.directory);
                channel.working_directories = channel
                    .working_directories
                    .iter()
                    .filter(|held| **held != removed.directory)
                    .cloned()
                    .collect();
            }

            StateAction::SessionConfigChanged(changed) => {
                if let Some(held) = &channel.config {
                    let mut config = (**held).clone();
                    if changed.replace.unwrap_or(false) {
                        config.values = changed.config.clone();
                    } else {
                        for (key, value) in &changed.config {
                            config.values.insert(key.clone(), value.clone());
                        }
                    }
                    channel.config = Some(Arc::new(config));
                }
            }
            _ => {}
        }
    }
    // An action that the mirror does not hold leaves it as it is:
    // who reads the catalog sees no change.
    let Some(channel) = mirror.filter(|_| changed) else {
        return;
    };
    Agents::set_channel(store, key, channel);

    if folders_grew || folders_shrank {
        sync_folders(store, key, folders_grew, fx);
    }
}

fn merge_chat_summary(
    summary: &mut ChatSummary,
    updated: &ahp_types::actions::SessionChatUpdatedAction,
) {
    let changes = &updated.changes;
    if let Some(title) = &changes.title {
        summary.title = title.clone();
    }
    if let Some(status) = changes.status {
        summary.status = status;
    }
    if let Some(activity) = &changes.activity {
        summary.activity = Some(activity.clone());
    }
    if let Some(modified) = &changes.modified_at {
        summary.modified_at = modified.clone();
    }
}
