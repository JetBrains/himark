// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The history WIRE driver: owns the per-folder history channel
//! subscribe/poll chains, the subscriptions of the commits' change
//! sets (docs/channels.md), and the grow/commit dispatch asks — and applies every landing through
//! the `History` collection's public mutation doors, in the
//! collection's own MIRROR types. The wire vocabulary (clients,
//! channels, `history_wire` payloads) lives here and never in the
//! model.

use std::sync::Arc;

use crate::changes::{digest_actions, digest_state, entry_serves, CatalogEntry};
use ahp_types::actions::StateAction;
use ahp_state::changeset::ChangesetState;
use ahp_wire::channels::{self, Offer};
use ahp_wire::client::{ChannelUri, HostId};
use ahp_wire::effects::{DispatchChatActionEffect, PollChangesetEffect, SubscribeHistoryEffect};
use changesview::hichanges::Changes;
use changesview::hihistory::{
    CommitAuthor, CommitInfo, CommitRef, History, HistoryDelta, HistoryHead, HistorySnapshot,
};
use editor::location::ResourceLocation;
use himark_ahp_ext_types::history as history_wire;
use imba::command::{Fx, Verb};
use imba::{effect::AnyEffect, store::Store};

/// One folder's wire: the claimed channel once a catalogue answers,
/// and the commit →
/// changeset-channel map harvested from the landed commits (the
/// model's rows never carry wire uris).
#[derive(Clone)]
struct FolderWire {
    channel: Option<ahp_wire::client::ChannelUri>,
    commit_channels: rpds::HashTrieMapSync<String, ahp_wire::client::ChannelUri>,
}

/// The driver's row — wire state only, minted by the ceremony
/// beside the collection it drives.
#[derive(Clone)]
pub struct HistoryWire {
    history: imba::store::Id<History>,
    changes: imba::store::Id<changesview::hichanges::ChangeSets>,
    uris: Option<Arc<dyn ahp_wire::client::ResourceUriMap>>,

    /// The host and its client, known from the first folder
    /// attached: every channel of this driver is the host's.
    host: Option<(HostId, ahp_wire::client::Client)>,
    folders: rpds::HashTrieMapSync<ResourceLocation, FolderWire>,
}

impl HistoryWire {
    pub fn wired(
        history: imba::store::Id<History>,
        changes: imba::store::Id<changesview::hichanges::ChangeSets>,
        uris: Option<Arc<dyn ahp_wire::client::ResourceUriMap>>,
    ) -> Self {
        Self {
            history,
            changes,
            uris,
            host: None,
            folders: rpds::HashTrieMapSync::new_sync(),
        }
    }

    pub fn stamp_uris(
        store: &mut Store,
        wire: imba::store::Id<HistoryWire>,
        uris: &Arc<dyn ahp_wire::client::ResourceUriMap>,
    ) {
        update(store, wire, |row| row.uris = Some(Arc::clone(uris)));
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }
}

fn of(store: &Store, wire: imba::store::Id<HistoryWire>) -> Option<&HistoryWire> {
    store.entity(wire)
}

/// Mutate in place; a gone driver takes no write — never minted
/// from `Default`.
fn update(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    mutate: impl FnOnce(&mut HistoryWire),
) {
    let Some(mut row) = store.entity::<HistoryWire>(wire).cloned() else {
        return;
    };
    mutate(&mut row);
    store.put_entity(wire, row);
}

/// Attach a folder: the host and its client are carried from the
/// changes driver's route; the model gets an empty row.
pub(crate) fn ensure_folder(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    host: HostId,
    client: &ahp_wire::client::Client,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    if row.folders.contains_key(folder) {
        return;
    }
    let (history, changes) = (row.history, row.changes);
    let client = client.clone();
    update(store, wire, |row| {
        row.host = Some((host, client));
        row.folders.insert_mut(
            folder.clone(),
            FolderWire {
                channel: None,
                commit_channels: rpds::HashTrieMapSync::new_sync(),
            },
        );
    });
    History::ensure_folder(store, history, folder);
    Changes::nudge_folder(store, changes, folder);
}

/// Detach each folder that is not in `folders`. The polls of a
/// detached folder end at their next landing, and the change set of
/// a commit of it is unsubscribed at its next offer.
pub(crate) fn keep_folders(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folders: &[ResourceLocation],
) {
    update(store, wire, |row| {
        row.folders = row
            .folders
            .iter()
            .filter(|(folder, _)| folders.contains(folder))
            .map(|(folder, held)| (folder.clone(), held.clone()))
            .collect();
    });
}

/// Claim history channels off a session's catalogue for the folders
/// of that session, then subscribe each fresh claim.
pub(crate) fn subscribe_fresh(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    session_folders: &[ResourceLocation],
    entries: &[CatalogEntry],
    fx: &mut Fx<'_>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let changes = row.changes;
    let histories: Vec<&CatalogEntry> = entries
        .iter()
        .filter(|entry| entry.kind == history_wire::HISTORY_CHANGE_KIND)
        .collect();
    if histories.is_empty() {
        return;
    }
    let Some((_, client)) = row.host.clone() else {
        return;
    };
    let fresh: Vec<(ResourceLocation, ahp_wire::client::ChannelUri)> = row
        .folders
        .iter()
        .filter(|(folder, held)| session_folders.contains(folder) && held.channel.is_none())
        .filter_map(|(folder, _)| {
            histories
                .iter()
                .find(|candidate| entry_serves(folder, candidate))
                .map(|matched| (folder.clone(), matched.uri.clone()))
        })
        .collect();
    update(store, wire, |row| {
        for (folder, channel) in &fresh {
            if let Some(mut held) = row.folders.get(folder).cloned() {
                held.channel = Some(channel.clone());
                row.folders.insert_mut(folder.clone(), held);
            }
        }
    });
    Changes::nudge_all_in(store, changes);
    for (folder, channel) in fresh {
        let landing = folder.clone();
        fx.push(
            AnyEffect::new(SubscribeHistoryEffect {
                client: client.history.clone(),
                channel,
            })
            .map(move |result| {
                Verb::Dynamic(Arc::new(SnapshotLanded {
                    wire,
                    folder: landing.clone(),
                    result: result.map(digest_snapshot),
                }))
            }),
        );
    }
}

/// A session channel failed: the folders that waited for its
/// catalogue (`riding`) report it.
pub(crate) fn session_failed(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    riding: &[ResourceLocation],
    error: &str,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let (history, changes) = (row.history, row.changes);
    let waiting: Vec<&ResourceLocation> = riding
        .iter()
        .filter(|folder| {
            row.folders
                .get(folder)
                .is_some_and(|held| held.channel.is_none())
        })
        .collect();
    for folder in waiting {
        History::fold_error(store, history, folder, error);
    }
    Changes::nudge_all_in(store, changes);
}

fn digest_status(
    status: history_wire::HistoryStatus,
    error: Option<String>,
) -> changesview::hichanges::ChangesStatus {
    match status {
        history_wire::HistoryStatus::Computing => changesview::hichanges::ChangesStatus::Computing,
        history_wire::HistoryStatus::Ready => changesview::hichanges::ChangesStatus::Ready,
        history_wire::HistoryStatus::Error => changesview::hichanges::ChangesStatus::Error(
            error.unwrap_or_else(|| "history error".to_owned()),
        ),
    }
}

/// WIRE → MIRROR: the model's state types, built on the effect
/// worker. The commits' changeset uris are harvested separately —
/// driver state, never the model's.
#[doc(hidden)]
pub fn digest_snapshot(state: history_wire::HistoryState) -> (HistorySnapshot, Harvest) {
    let harvest = harvest_channels(&state.commits);
    let snapshot = HistorySnapshot {
        status: digest_status(state.status, state.error),
        head: digest_head(&state.head),
        commits: state.commits.into_iter().map(digest_commit).collect(),
        more: state.more,
    };
    (snapshot, harvest)
}

type Harvest = Vec<(String, ahp_wire::client::ChannelUri)>;

fn harvest_channels(commits: &[history_wire::Commit]) -> Harvest {
    commits
        .iter()
        .map(|commit| {
            (
                commit.id.clone(),
                ahp_wire::client::ChannelUri::new(commit.changeset.clone()),
            )
        })
        .collect()
}

fn digest_head(head: &history_wire::HistoryHead) -> HistoryHead {
    HistoryHead {
        branch: head.branch.clone(),
        upstream: head.upstream.clone(),
        ahead: head.ahead,
        behind: head.behind,
    }
}

/// TEST SUPPORT: no production caller outside this crate.
#[doc(hidden)]
pub fn digest_commit(commit: history_wire::Commit) -> CommitInfo {
    CommitInfo {
        id: commit.id,
        summary: commit.summary,
        message: commit.message,
        author: CommitAuthor {
            name: commit.author.name,
            email: commit.author.email,
            timestamp: commit.author.timestamp,
        },
        refs: commit
            .refs
            .into_iter()
            .map(|reference| CommitRef {
                name: reference.name,
            })
            .collect(),
    }
}

/// Parse the channel's streamed actions into the model's deltas.
pub fn digest_deltas(actions: &[StateAction]) -> (Vec<HistoryDelta>, Harvest) {
    let mut harvest = Vec::new();
    let deltas = actions
        .iter()
        .filter_map(|action| match action {
            StateAction::Unknown(value) if value["type"] == history_wire::HISTORY_RESET => {
                serde_json::from_value::<history_wire::HistoryReset>(value.clone())
                    .ok()
                    .map(|reset| {
                        let (snapshot, channels) = digest_snapshot(reset.state);
                        harvest.extend(channels);
                        HistoryDelta::Reset(snapshot)
                    })
            }
            StateAction::Unknown(value) if value["type"] == history_wire::HISTORY_STATUS => {
                serde_json::from_value::<history_wire::HistoryStatusChanged>(value.clone())
                    .ok()
                    .map(|changed| HistoryDelta::Status(digest_status(changed.status, None)))
            }
            StateAction::Unknown(value) if value["type"] == history_wire::HISTORY_APPENDED => {
                serde_json::from_value::<history_wire::HistoryAppended>(value.clone())
                    .ok()
                    .map(|appended| {
                        harvest.extend(harvest_channels(&appended.commits));
                        HistoryDelta::Appended {
                            commits: appended.commits.into_iter().map(digest_commit).collect(),
                            more: appended.more,
                        }
                    })
            }
            StateAction::Unknown(value) if value["type"] == history_wire::HISTORY_PREPENDED => {
                serde_json::from_value::<history_wire::HistoryPrepended>(value.clone())
                    .ok()
                    .map(|prepended| {
                        harvest.extend(harvest_channels(&prepended.commits));
                        HistoryDelta::Prepended {
                            head: digest_head(&prepended.head),
                            commits: prepended.commits.into_iter().map(digest_commit).collect(),
                        }
                    })
            }
            _ => None,
        })
        .collect();
    (deltas, harvest)
}

fn store_harvest(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    harvest: Harvest,
) {
    if harvest.is_empty() {
        return;
    }
    update(store, wire, |row| {
        if let Some(mut held) = row.folders.get(folder).cloned() {
            for (id, channel) in harvest {
                held.commit_channels.insert_mut(id, channel);
            }
            row.folders.insert_mut(folder.clone(), held);
        }
    });
}

fn relaunch_poll(
    store: &Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    fx: &mut Fx<'_>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let Some(held) = row.folders.get(folder) else {
        return;
    };
    let Some(channel) = held.channel.clone() else {
        return;
    };
    let Some((_, client)) = row.host.clone() else {
        return;
    };
    let landing = folder.clone();
    fx.push(
        AnyEffect::new(PollChangesetEffect {
            client: client.changes.clone(),
            channel,
        })
        .map(move |actions| {
            let (deltas, harvest) = digest_deltas(&actions);
            Verb::Dynamic(Arc::new(Polled {
                wire,
                folder: landing.clone(),
                deltas,
                harvest,
            }))
        }),
    );
}

/// A history subscribe answered for one folder.
struct SnapshotLanded {
    wire: imba::store::Id<HistoryWire>,
    folder: ResourceLocation,
    result: Result<(HistorySnapshot, Harvest), String>,
}

impl imba::command::DynamicCommand for SnapshotLanded {
    fn id(&self) -> &'static str {
        "history.snapshot"
    }
    fn name(&self) -> String {
        "History Snapshot".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, fx: &mut Fx<'_>) {
        let Some(row) = of(store, self.wire) else {
            return;
        };
        let (history, changes) = (row.history, row.changes);
        match self.result.clone() {
            Ok((snapshot, harvest)) => {
                store_harvest(store, self.wire, &self.folder, harvest);
                History::land_snapshot(store, history, &self.folder, snapshot);
                Changes::nudge_folder(store, changes, &self.folder);
                relaunch_poll(store, self.wire, &self.folder, fx);
            }
            Err(error) => {
                History::fold_error(store, history, &self.folder, &error);
                Changes::nudge_folder(store, changes, &self.folder);
            }
        }
    }
}

/// The pump's landing: fold, then poll again while the stream runs.
struct Polled {
    wire: imba::store::Id<HistoryWire>,
    folder: ResourceLocation,
    deltas: Vec<HistoryDelta>,
    harvest: Harvest,
}

impl imba::command::DynamicCommand for Polled {
    fn id(&self) -> &'static str {
        "history.polled"
    }
    fn name(&self) -> String {
        "History Update".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, fx: &mut Fx<'_>) {
        let Some(row) = of(store, self.wire) else {
            return;
        };
        let (history, changes) = (row.history, row.changes);
        store_harvest(store, self.wire, &self.folder, self.harvest.clone());
        History::fold_deltas(store, history, &self.folder, self.deltas.clone());
        Changes::nudge_folder(store, changes, &self.folder);
        relaunch_poll(store, self.wire, &self.folder, fx);
    }
}

/// Fetch a commit's files into its change set: the commit's channel
/// is subscribed while the set computes.
pub(crate) fn fetch_commit_files(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    commit: &changesview::hichanges::Revision,
    fx: &mut Fx<'_>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let changes = row.changes;
    if Changes::commit_generation(store, changes, folder, commit) > 0 {
        return;
    }
    let Some(held) = row.folders.get(folder) else {
        return;
    };
    let Some(channel) = held.commit_channels.get(commit.as_str()).cloned() else {
        return;
    };
    let (Some(uris), Some((host, _))) = (row.uris.clone(), row.host.clone()) else {
        return;
    };
    // Mark the SET computing (it exists from the row's birth).
    Changes::mark_commit_computing(store, changes, folder, commit);
    channels::subscribe::<ChangesetState>(
        store,
        fx,
        host,
        &channel,
        Arc::new(CommitSetOfferFunction {
            wire,
            host,
            folder: folder.clone(),
            commit: commit.to_owned(),
            channel: channel.clone(),
            uris,
        }),
    );
}

/// The offer function of a commit's change-set channel. A set that
/// computes no more is whole, and its channel is unsubscribed.
struct CommitSetOfferFunction {
    wire: imba::store::Id<HistoryWire>,
    host: HostId,
    folder: ResourceLocation,
    commit: changesview::hichanges::Revision,
    channel: ChannelUri,
    uris: Arc<dyn ahp_wire::client::ResourceUriMap>,
}

impl CommitSetOfferFunction {
    /// The collection that holds the set. With the folder detached
    /// while the set computed there is none, and the channel is
    /// unsubscribed.
    fn changes(&self, store: &mut Store, fx: &mut Fx<'_>) -> Option<imba::store::Id<changesview::hichanges::ChangeSets>> {
        let changes = of(store, self.wire)
            .filter(|row| row.folders.contains_key(&self.folder))
            .map(|row| row.changes);
        if changes.is_none() {
            channels::unsubscribe(store, fx, self.host, &self.channel);
        }
        changes
    }

    fn unsubscribe_when_whole(
        &self,
        store: &mut Store,
        changes: imba::store::Id<changesview::hichanges::ChangeSets>,
        fx: &mut Fx<'_>,
    ) {
        let computing = Changes::commit_set(store, changes, &self.folder, &self.commit)
            .is_some_and(|set| {
                matches!(set.status, changesview::hichanges::ChangesStatus::Computing)
            });
        if !computing {
            channels::unsubscribe(store, fx, self.host, &self.channel);
        }
    }

    fn adopt(&self, store: &mut Store, fx: &mut Fx<'_>, state: &ChangesetState) {
        let Some(changes) = self.changes(store, fx) else {
            return;
        };
        let digested = digest_state(&*self.uris, &self.folder, state);
        Changes::adopt_commit_state(store, changes, &self.folder, &self.commit, &Ok(digested));
        self.unsubscribe_when_whole(store, changes, fx);
    }
}

impl channels::OfferFunction<ChangesetState> for CommitSetOfferFunction {
    /// The actions received fold into the set, in order. An offer
    /// that undoes a speculation has no action that says so: the set
    /// is built from its state.
    fn offer(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut Fx<'_>,
        offer: &Offer<ChangesetState>,
    ) {
        if offer.undoes() {
            return self.adopt(store, fx, &offer.new_state);
        }
        let Some(changes) = self.changes(store, fx) else {
            return;
        };
        let actions = digest_actions(
            &*self.uris,
            &self.folder,
            offer.received.iter().map(|action| action.get()),
        );
        Changes::fold_commit_actions(store, changes, &self.folder, &self.commit, actions);
        self.unsubscribe_when_whole(store, changes, fx);
    }

    fn reconcile(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut Fx<'_>,
        reconcile: &channels::Reconcile<ChangesetState>,
    ) {
        self.adopt(store, fx, &reconcile.new_state);
    }

    fn closed(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut Fx<'_>, reason: &str) {
        let Some(changes) = of(store, self.wire).map(|row| row.changes) else {
            return;
        };
        Changes::adopt_commit_state(
            store,
            changes,
            &self.folder,
            &self.commit,
            &Err(reason.to_owned()),
        );
    }
}

/// Ask the host for older commits — the model's cursor, the
/// driver's wire.
pub(crate) fn grow(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    fx: &mut Fx<'_>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let Some(before) = History::more(store, row.history, folder) else {
        return;
    };
    let Some(held) = row.folders.get(folder) else {
        return;
    };
    let Some(channel) = held.channel.clone() else {
        return;
    };
    let Some((_, client)) = of(store, wire).and_then(|row| row.host.clone()) else {
        return;
    };
    fx.push(
        AnyEffect::new(DispatchChatActionEffect {
            client: client.session.clone(),
            channel,
            action: StateAction::Unknown(history_wire::action_value(
                history_wire::HISTORY_GROW,
                &history_wire::HistoryGrow {
                    before,
                    limit: None,
                },
            )),
        })
        .map(move |result| Verb::Dynamic(Arc::new(Dispatched { result }))),
    );
}

/// Commit the working copy with a message.
pub(crate) fn commit(
    store: &mut Store,
    wire: imba::store::Id<HistoryWire>,
    folder: &ResourceLocation,
    message: String,
    fx: &mut Fx<'_>,
) {
    let Some(held) = of(store, wire).and_then(|row| row.folders.get(folder)) else {
        return;
    };
    let Some(channel) = held.channel.clone() else {
        return;
    };
    let Some((_, client)) = of(store, wire).and_then(|row| row.host.clone()) else {
        return;
    };
    fx.push(
        AnyEffect::new(DispatchChatActionEffect {
            client: client.session.clone(),
            channel,
            action: StateAction::Unknown(history_wire::action_value(
                history_wire::HISTORY_COMMIT,
                &history_wire::HistoryCommit {
                    message: message.clone(),
                },
            )),
        })
        .map(move |result| Verb::Dynamic(Arc::new(Dispatched { result }))),
    );
}

/// The answer to a dispatch on the history channel, which is not a
/// channel of the rebase loop: a send that failed is logged.
struct Dispatched {
    result: Result<(), String>,
}

impl imba::command::DynamicCommand for Dispatched {
    fn id(&self) -> &'static str {
        "history.dispatched"
    }
    fn name(&self) -> String {
        "History Dispatch".to_owned()
    }
    fn perform(&self, _store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut Fx<'_>) {
        if let Err(error) = &self.result {
            eprintln!("[hihistory] dispatch failed: {error}");
        }
    }
}

/// The batch-tail history lane: drain the model's asks onto the
/// folder wires — a clean collection costs a map read.
pub fn sync(store: &mut Store, wire: imba::store::Id<HistoryWire>, fx: &mut Fx<'_>) {
    let Some(history) = of(store, wire).map(|row| row.history) else {
        return;
    };
    if !History::owes_asks(store, history) {
        return;
    }
    for ask in History::take_asks(store, history) {
        match ask {
            changesview::hihistory::HistoryAsk::Grow(folder) => grow(store, wire, &folder, fx),
            changesview::hihistory::HistoryAsk::CommitFiles(folder, commit) => {
                fetch_commit_files(store, wire, &folder, &commit, fx)
            }
            changesview::hihistory::HistoryAsk::Commit(folder, message) => {
                commit(store, wire, &folder, message, fx)
            }
        }
    }
}
