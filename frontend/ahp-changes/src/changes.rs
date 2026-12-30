// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The changes WIRE driver: subscribes the change-set channels of
//! the folders (docs/channels.md), reads the change-set catalogue of
//! the sessions that list them, and applies every offer through the
//! `Changes` collection's public mutation doors. The collection holds
//! NO client, channel or session state — that is all here, in the
//! driver's own row, minted by the session ceremony beside the
//! collection it drives.

use std::sync::Arc;

use ahp_state::changeset::ChangesetState;
use ahp_state::session::SessionState;
use ahp_types::actions::StateAction;
use ahp_types::state::{ChangesetFile, ChangesetStatus};
use ahp_wire::channels::{self, Offer};
use ahp_wire::client::{ChannelUri, HostId};
use changesview::hichanges::{
    before_ref_location, ChangeAction, ChangeEntry, ChangeSets, Changes, ChangesStatus,
    DigestedChangeset,
};
use editor::{location::ResourceLocation, location::ResourceType};
use himark_ahp_ext_types::history as history_wire;
use imba::command::Fx;
use imba::store::Store;

/// One folder's wire: the claimed channel once a catalogue answers.
#[derive(Clone)]
#[doc(hidden)]
pub struct FolderWire {
    pub channel: Option<ChannelUri>,
}

/// Subscribes the channel of a session for the driver that reads its
/// catalogue. One channel has one subscription, and the mirror of the
/// session follows the same one, so the session's own collection
/// gives this: it hands the catalogue back through `adopt_session`
/// and `adopt_catalog`, and a closed channel through `session_closed`.
pub type FollowSession = Arc<
    dyn Fn(&mut Store, &mut Fx<'_>, imba::store::Id<ChangesWire>, &ahp_wire::SessionId)
        + Send
        + Sync,
>;

/// The driver's row — wire state only. One for a host: the change
/// sets of a folder are a fact of the machine, and a session only
/// lists the folders it works in (docs/ahp/vcs.md). A folder is
/// attached while a session lists it.
#[derive(Clone)]
pub struct ChangesWire {
    changes: imba::store::Id<ChangeSets>,
    history_wire: imba::store::Id<crate::history::HistoryWire>,

    /// The host's location↔uri translation, stamped by the ceremony
    /// (mint, or the heal after a placeholder rekey).
    uris: Option<Arc<dyn ahp_wire::client::ResourceUriMap>>,

    follow: FollowSession,

    /// The host and its client, known from the first folder that a
    /// session lists: every channel of this driver is the host's.
    host: Option<(HostId, ahp_wire::client::Client)>,

    /// The sessions whose catalogue this driver reads.
    sessions: rpds::HashTrieSetSync<ahp_wire::client::SessionUri>,

    /// The folder list of each session in the model
    /// (`Changes::folders`): the driver keeps no copy of the folders.
    session_lists:
        rpds::HashTrieMapSync<ahp_wire::client::SessionUri, changesview::hichanges::FolderListId>,

    folders: rpds::HashTrieMapSync<ResourceLocation, FolderWire>,

    /// The channels of the folders that were detached, until a
    /// command that has effects unsubscribes them.
    dropped: rpds::VectorSync<ChannelUri>,
}

impl ChangesWire {
    /// Test seam: seed the host and a folder's wire the way
    /// `ensure_folder` would after routing, and subscribe the
    /// folder's channel — the unit tests play the offers of a host
    /// with `channels::subscribed_on`, `host_applies` and
    /// `host_replaces_state`.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn seed_folder_for_tests(
        store: &mut Store,
        wire: imba::store::Id<ChangesWire>,
        host: (HostId, ahp_wire::client::Client),
        folder: ResourceLocation,
        held: FolderWire,
    ) {
        update(store, wire, |row| {
            row.host = Some(host);
            row.folders.insert_mut(folder, held);
        });
    }

    pub fn wired(
        changes: imba::store::Id<ChangeSets>,
        history_wire: imba::store::Id<crate::history::HistoryWire>,
        uris: Option<Arc<dyn ahp_wire::client::ResourceUriMap>>,
        follow: FollowSession,
    ) -> Self {
        Self {
            changes,
            history_wire,
            uris,
            follow,
            host: None,
            sessions: rpds::HashTrieSetSync::new_sync(),
            session_lists: rpds::HashTrieMapSync::new_sync(),
            folders: rpds::HashTrieMapSync::new_sync(),
            dropped: rpds::VectorSync::new_sync(),
        }
    }

    pub fn stamp_uris(
        store: &mut Store,
        wire: imba::store::Id<ChangesWire>,
        uris: &Arc<dyn ahp_wire::client::ResourceUriMap>,
    ) {
        update(store, wire, |row| row.uris = Some(Arc::clone(uris)));
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.folders.is_empty()
    }
}

/// The folders of `session`, read off its list in the model.
fn folders_of_session(
    store: &Store,
    wire: imba::store::Id<ChangesWire>,
    session: &ahp_wire::client::SessionUri,
) -> Vec<ResourceLocation> {
    let Some(row) = of(store, wire) else {
        return Vec::new();
    };
    match row.session_lists.get(session) {
        Some(list) => Changes::folders(store, row.changes, *list),
        None => Vec::new(),
    }
}

fn of(store: &Store, wire: imba::store::Id<ChangesWire>) -> Option<&ChangesWire> {
    store.entity(wire)
}

/// The collection a wire drives — the addressed-refetch consult.
pub fn changes_of(
    store: &Store,
    wire: imba::store::Id<ChangesWire>,
) -> Option<imba::store::Id<ChangeSets>> {
    of(store, wire).map(|row| row.changes)
}

/// Mutate in place; a gone driver takes no write — never minted from
/// `Default` (a dangling id must not resurrect).
fn update(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    mutate: impl FnOnce(&mut ChangesWire),
) {
    let Some(mut row) = store.entity::<ChangesWire>(wire).cloned() else {
        return;
    };
    mutate(&mut row);
    store.put_entity(wire, row);
}

/// The folders of `session` become exactly `folders`: its views show
/// them, each is attached, and a folder that no session has any more
/// is detached.
pub fn sync_folders(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    session: &ahp_wire::client::SessionUri,
    list: changesview::hichanges::FolderListId,
    folders: Vec<ResourceLocation>,
    fx: &mut Fx<'_>,
) {
    let Some(changes) = of(store, wire).map(|row| row.changes) else {
        return;
    };
    // The folders that the session keeps stay listed: the host knows
    // them already. `ensure_folder` lists the new ones and tells the
    // host. The list takes the session's order at the end.
    let kept: Vec<ResourceLocation> = Changes::folders(store, changes, list)
        .into_iter()
        .filter(|folder| folders.contains(folder))
        .collect();
    Changes::set_folders(store, changes, list, &kept);
    for folder in &folders {
        ensure_folder(store, wire, session, list, folder.clone(), fx);
    }
    Changes::set_folders(store, changes, list, &folders);
    detach_unused_folders(store, wire);
    unsubscribe_dropped(store, wire, fx);
}

/// The session is gone: its folders leave, and its catalogue is read
/// no more.
pub fn remove_session(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    session: &ahp_wire::client::SessionUri,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let changes = row.changes;
    let list = row.session_lists.get(session).copied();
    update(store, wire, |row| {
        row.session_lists.remove_mut(session);
        row.sessions.remove_mut(session);
    });
    if let Some(list) = list {
        Changes::drop_folders(store, changes, list);
    }
    detach_unused_folders(store, wire);
}

/// Detach each folder that no session has. Its channel is
/// unsubscribed by `unsubscribe_dropped`.
fn detach_unused_folders(store: &mut Store, wire: imba::store::Id<ChangesWire>) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let history_wire = row.history_wire;
    let in_use = Changes::all_folders(store, row.changes);
    update(store, wire, |row| {
        for (folder, held) in row.folders.clone().iter() {
            if in_use.contains(folder) {
                continue;
            }
            row.folders.remove_mut(folder);
            if let Some(channel) = &held.channel {
                row.dropped.push_back_mut(channel.clone());
            }
        }
    });
    crate::history::keep_folders(store, history_wire, &in_use);
}

/// Unsubscribe the channels of the folders that were detached.
fn unsubscribe_dropped(store: &mut Store, wire: imba::store::Id<ChangesWire>, fx: &mut Fx<'_>) {
    let Some(row) = of(store, wire).filter(|row| !row.dropped.is_empty()) else {
        return;
    };
    let (dropped, host) = (row.dropped.clone(), row.host.clone());
    update(store, wire, |row| {
        row.dropped = rpds::VectorSync::new_sync();
    });
    let Some((host, _)) = host else {
        return;
    };
    for channel in dropped.iter() {
        channels::unsubscribe(store, fx, host, channel);
    }
}

/// `folder` is a folder of `session`: the host is told that the
/// session's agent works in it, the session's catalogue is read, and
/// the folder is attached if no session had it before.
pub fn ensure_folder(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    session: &ahp_wire::client::SessionUri,
    list: changesview::hichanges::FolderListId,
    folder: ResourceLocation,
    fx: &mut Fx<'_>,
) {
    // The folder's own authority names the host that serves it.
    let Some((host, client)) = ahp_wire::client::route_client(store, folder.authority().as_str())
    else {
        return;
    };
    let scope = ahp_wire::SessionId {
        host,
        session: session.clone(),
    };
    let Some(row) = of(store, wire) else {
        return;
    };
    let Some(uris) = row.uris.clone() else {
        eprintln!("[hichanges] folder NOT attached: no uri map stamped on the driver");
        return;
    };
    let (changes, history_wire) = (row.changes, row.history_wire);
    let attached = row.folders.contains_key(&folder);
    let feed_known = row.sessions.contains(session);
    let mut listed_folders = Changes::folders(store, changes, list);
    let listed = listed_folders.contains(&folder);

    update(store, wire, |row| {
        row.host = Some((host, client.clone()));
        row.session_lists.insert_mut(session.clone(), list);
    });
    if !attached {
        update(store, wire, |row| {
            row.folders
                .insert_mut(folder.clone(), FolderWire { channel: None });
        });
        // The MODEL half: the set exists (a canvas may have opened it
        // detached already — the door is idempotent and keeps it).
        Changes::ensure_working_set(store, changes, &folder);
        crate::history::ensure_folder(store, history_wire, &folder, host, &client);
    }
    let held = channels::state::<SessionState>(store, host, &session.as_channel());
    if !listed {
        listed_folders.push(folder.clone());
        Changes::set_folders(store, changes, list, &listed_folders);
        Changes::nudge_folder(store, changes, &folder);
        // An action applies to the state that the channel has. Before
        // the first offer of the session's channel there is none, and
        // `adopt_session` tells the host then.
        if held.is_some() {
            tell_folder(store, &scope, uris.uri_of(&folder).into_string());
        }
    }
    if !feed_known {
        update(store, wire, |row| {
            row.sessions.insert_mut(session.clone());
        });
        let follow = of(store, wire).map(|row| Arc::clone(&row.follow));
        if let Some(follow) = follow {
            follow(store, fx, wire, &scope);
        }
    }
    // A channel that has its state has made its first reconcile: the
    // catalogue it holds is claimed here. One that has none brings
    // the catalogue with that reconcile.
    if let Some(state) = held.filter(|_| !attached || !feed_known) {
        adopt_catalog(
            store,
            &scope,
            wire,
            state.changesets().unwrap_or_default(),
            fx,
        );
    }
}

/// Tell the host that the agent of `session` works in `directory`.
/// `ensure_folder` runs inside the commands of other entities, so the
/// action is applied from the request queue.
fn tell_folder(store: &mut Store, session: &ahp_wire::SessionId, directory: String) {
    imba::command::Requests::push(
        store,
        Arc::new(ahp_wire::SessionAction {
            host: session.host,
            session: session.session.clone(),
            action: StateAction::SessionWorkingDirectorySet(
                ahp_types::actions::SessionWorkingDirectorySetAction { directory },
            ),
        }),
    );
}

/// Ask the host to compute the standing working-copy change sets
/// again (the refresh chip). What it computes arrives on the channels
/// as actions.
pub fn refetch(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    only: Option<&ResourceLocation>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let Some((_, client)) = &row.host else {
        return;
    };
    for (_, held) in row
        .folders
        .iter()
        .filter(|(folder, _)| only.is_none_or(|only| *folder == only))
    {
        if let Some(channel) = &held.channel {
            client.changes.recompute_changeset(channel);
        }
    }
}

/// The channel of a session gave its state, with no actions: its
/// catalogue is claimed. With the `first` offer of the channel the
/// host is told the folders that the session lists here and does not
/// hold (`ensure_folder` could not tell it: there was no state to
/// apply the action to).
pub fn adopt_session(
    store: &mut Store,
    home: &ahp_wire::SessionId,
    wire: imba::store::Id<ChangesWire>,
    state: &SessionState,
    first: bool,
    fx: &mut Fx<'_>,
) {
    if first {
        if let Some(uris) = of(store, wire).and_then(|row| row.uris.clone()) {
            for folder in folders_of_session(store, wire, &home.session) {
                let directory = uris.uri_of(&folder).into_string();
                let known = state
                    .working_directories()
                    .is_some_and(|mut held| held.any(|held| held == directory));
                if !known {
                    tell_folder(store, home, directory);
                }
            }
        }
    }
    adopt_catalog(
        store,
        home,
        wire,
        state.changesets().unwrap_or_default(),
        fx,
    );
}

/// The channel of a session closed: the host refused the subscribe,
/// or a reconnect found the session gone. Only a folder that waits
/// for this catalogue fails: one that another session's catalogue
/// already served stands. The next folder sync of the session
/// subscribes anew.
pub fn session_closed(
    store: &mut Store,
    wire: imba::store::Id<ChangesWire>,
    session: &ahp_wire::client::SessionUri,
    reason: &str,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    eprintln!("[hichanges] session channel closed: {reason}");
    let (changes, history_wire) = (row.changes, row.history_wire);
    let riding: Vec<ResourceLocation> = folders_of_session(store, wire, session)
        .into_iter()
        .filter(|folder| {
            row.folders
                .get(folder)
                .is_some_and(|held| held.channel.is_none())
        })
        .collect();
    update(store, wire, |row| {
        row.sessions.remove_mut(session);
    });
    for folder in &riding {
        Changes::fold_error(store, changes, folder, reason);
    }
    Changes::nudge_all_in(store, changes);
    crate::history::session_failed(store, history_wire, &riding, reason);
}

/// The change-set catalogue of a session, as its channel holds it.
pub fn adopt_catalog(
    store: &mut Store,
    home: &ahp_wire::SessionId,
    wire: imba::store::Id<ChangesWire>,
    changesets: &[ahp_types::state::Changeset],
    fx: &mut Fx<'_>,
) {
    subscribe_fresh(store, home, wire, digest_catalog(changesets), fx);
}

/// Match catalog entries to the folders of a session that hold no
/// channel yet — the one exact-serve rule plus the
/// lone-folder fallback. Pure, so the claim is unit-testable.
#[doc(hidden)]
pub fn claim_channels(
    folders: &rpds::HashTrieMapSync<ResourceLocation, FolderWire>,
    session_folders: &[ResourceLocation],
    entries: &[CatalogEntry],
) -> Vec<(ResourceLocation, ahp_wire::client::ChannelUri)> {
    let changesets: Vec<&CatalogEntry> = entries
        .iter()
        .filter(|entry| entry.kind == "uncommitted")
        .collect();
    let lone_folder = session_folders.len() == 1;
    session_folders
        .iter()
        .filter_map(|folder| Some((folder, folders.get(folder)?)))
        .filter(|(_, held)| held.channel.is_none())
        .filter_map(|(folder, _)| {
            changesets
                .iter()
                .find(|candidate| entry_serves(folder, candidate))
                .or_else(|| (lone_folder && changesets.len() == 1).then(|| &changesets[0]))
                .map(|matched| (folder.clone(), matched.uri.clone()))
        })
        .collect()
}

/// Claim catalog channels for the folders of this session, then
/// subscribe each fresh claim. Pure WIRE bookkeeping — the collection
/// first hears of it when the first offer of a channel lands.
fn subscribe_fresh(
    store: &mut Store,
    home: &ahp_wire::SessionId,
    wire: imba::store::Id<ChangesWire>,
    entries: Vec<CatalogEntry>,
    fx: &mut Fx<'_>,
) {
    let Some(row) = of(store, wire) else {
        return;
    };
    let (changes, history_wire) = (row.changes, row.history_wire);
    let session_folders = folders_of_session(store, wire, &home.session);
    let fresh = claim_channels(&row.folders, &session_folders, &entries);
    update(store, wire, |row| {
        for (folder, channel) in &fresh {
            if let Some(mut held) = row.folders.get(folder).cloned() {
                held.channel = Some(channel.clone());
                row.folders.insert_mut(folder.clone(), held);
            }
        }
    });
    Changes::nudge_all_in(store, changes);

    crate::history::subscribe_fresh(store, history_wire, &session_folders, &entries, fx);
    unsubscribe_dropped(store, wire, fx);
    let Some((uris, host)) = of(store, wire).and_then(|row| {
        let (host, _) = row.host.as_ref()?;
        Some((row.uris.clone()?, *host))
    }) else {
        return;
    };
    for (folder, channel) in fresh {
        subscribe_set(store, fx, wire, host, folder, &channel, uris.clone());
    }
}

/// Subscribe the change set of one folder. Its offers and its close
/// go to the `Changes` collection.
fn subscribe_set(
    store: &mut Store,
    fx: &mut Fx<'_>,
    wire: imba::store::Id<ChangesWire>,
    host: HostId,
    folder: ResourceLocation,
    channel: &ChannelUri,
    uris: Arc<dyn ahp_wire::client::ResourceUriMap>,
) {
    channels::subscribe::<ChangesetState>(
        store,
        fx,
        host,
        channel,
        Arc::new(FolderSetOfferFunction { wire, folder, uris }),
    );
}

/// The offer function of a folder's change-set channel.
pub struct FolderSetOfferFunction {
    pub wire: imba::store::Id<ChangesWire>,
    pub folder: ResourceLocation,
    pub uris: Arc<dyn ahp_wire::client::ResourceUriMap>,
}

impl FolderSetOfferFunction {
    /// The set of the folder becomes what `state` says, or fails
    /// with the reason why its channel closed.
    fn adopt(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut Fx<'_>,
        state: Result<&ChangesetState, &str>,
    ) {
        let Some(changes) = of(store, self.wire).map(|row| row.changes) else {
            return; // the driver went while the message was made
        };
        let digested = state
            .map(|state| digest_state(&*self.uris, &self.folder, state))
            .map_err(str::to_owned);
        Changes::adopt_snapshot(store, changes, &self.folder, digested);
        run_tail(ui, store, changes, fx);
    }
}

impl channels::OfferFunction<ChangesetState> for FolderSetOfferFunction {
    /// The actions received fold into the set, in order. An offer
    /// that undoes a speculation has no action that says so: the set
    /// is built from its state.
    fn offer(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut Fx<'_>,
        offer: &Offer<ChangesetState>,
    ) {
        if offer.undoes() {
            return self.adopt(store, ui, fx, Ok(&offer.new_state));
        }
        let Some(changes) = of(store, self.wire).map(|row| row.changes) else {
            return;
        };
        let actions = digest_actions(
            &*self.uris,
            &self.folder,
            offer.received.iter().map(|action| action.get()),
        );
        Changes::fold_folder(store, changes, &self.folder, actions);
        run_tail(ui, store, changes, fx);
    }

    fn reconcile(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut Fx<'_>,
        reconcile: &channels::Reconcile<ChangesetState>,
    ) {
        self.adopt(store, ui, fx, Ok(&reconcile.new_state));
    }

    fn closed(&self, store: &mut Store, ui: &imba::ui::UiCtx, fx: &mut Fx<'_>, reason: &str) {
        self.adopt(store, ui, fx, Err(reason));
    }
}

/// The landing's application tail: the stripe bases under the
/// folders the mutation touched re-ask. The model NOTES the folders
/// (its own row schema); the driver drains and runs the asks.
fn run_tail(
    ui: &imba::ui::UiCtx,
    store: &mut Store,
    changes: imba::store::Id<ChangeSets>,
    fx: &mut Fx<'_>,
) {
    let Some((documents, rearms)) = Changes::take_rearms(store, changes) else {
        return;
    };
    for folder in rearms {
        let authority = folder.authority().clone();
        let prefix = format!("/{}/", folder.path().join("/"));
        documents::diffs::rearm_base_asks(store, documents, &|location| {
            location.authority() == &authority
                && format!("/{}", location.path().join("/")).starts_with(&prefix)
        });
        documents::lanes::sync_stripe_bases(store, documents, ui, fx);
    }
}

// ---------------------------------------------------------------
// WIRE → MIRROR digestion: the changeset payload translation, run
// in the offer function — the model never sees an ahp type
// (docs/entities.md; the collection speaks its own mirrors).

#[derive(serde::Deserialize)]
struct WireSide {
    uri: String,
    #[serde(default)]
    content: Option<WireContent>,
}

#[derive(serde::Deserialize)]
struct WireContent {
    uri: String,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WireCounts {
    #[serde(default)]
    added: Option<i64>,
    #[serde(default)]
    removed: Option<i64>,
}

pub(crate) fn entry_of(
    uris: &dyn ahp_wire::client::ResourceUriMap,
    folder: &ResourceLocation,
    file: &ChangesetFile,
) -> Option<ChangeEntry> {
    use serde::Deserialize as _;
    // Deserialized BY REFERENCE: the wire `Value` trees are arbitrary
    // and large, and this reads two strings out of them — never pay a
    // deep clone for that (docs/perf-issue.md §2).
    let side = |value: &Option<serde_json::Value>| -> Option<WireSide> {
        value
            .as_ref()
            .and_then(|value| WireSide::deserialize(value).ok())
    };
    let before = side(&file.edit.before);
    let after = side(&file.edit.after);
    let working = after.as_ref().or(before.as_ref()).and_then(|side| {
        uris.location_of(
            &ahp_wire::client::ResourceUri::new(side.uri.as_str()),
            ResourceType::document(),
            folder.authority(),
        )
    })?;
    if !working.path().starts_with(folder.path()) {
        return None;
    }
    let rel: Vec<String> = working.path()[folder.path().len()..].to_vec();
    if rel.is_empty() {
        return None;
    }
    let path: Vec<String> = working.path().to_vec();
    let after_ref = after.and_then(|side| side.content).map(|content| {
        before_ref_location(folder.authority().as_str(), &content.uri, path.clone())
    });
    let before = before.and_then(|side| side.content).map(|content| {
        before_ref_location(folder.authority().as_str(), &content.uri, path.clone())
    });
    let counts: WireCounts = file
        .edit
        .diff
        .as_ref()
        .and_then(|value| WireCounts::deserialize(value).ok())
        .unwrap_or_default();
    Some(ChangeEntry::assembled(
        file.id.clone(),
        rel,
        working,
        before,
        after_ref,
        counts.added,
        counts.removed,
    ))
}

pub fn digest_state(
    uris: &dyn ahp_wire::client::ResourceUriMap,
    folder: &ResourceLocation,
    state: &ChangesetState,
) -> DigestedChangeset {
    DigestedChangeset {
        status: status_of_wire(
            state.status(),
            state.error().map(|error| error.message.as_str()),
        ),
        entries: state
            .files()
            .filter_map(|file| entry_of(uris, folder, file))
            .collect(),
    }
}

pub fn digest_actions<'a>(
    uris: &dyn ahp_wire::client::ResourceUriMap,
    folder: &ResourceLocation,
    actions: impl IntoIterator<Item = &'a StateAction>,
) -> Vec<ChangeAction> {
    let actions: Vec<&StateAction> = actions.into_iter().collect();
    // A full snapshot wholesale replaces the file list, so every file
    // mutation BEFORE the batch's last one is superseded — skip its
    // conversion entirely; only status changes survive in order
    // (docs/perf-issue.md §4 measure 3).
    let last_content = actions
        .iter()
        .rposition(|action| matches!(action, StateAction::ChangesetContentChanged(_)));
    let mut digested = Vec::new();
    for (at, action) in actions.into_iter().enumerate() {
        let superseded = last_content.is_some_and(|last| at < last);
        match action {
            StateAction::ChangesetContentChanged(content) if !superseded => {
                digested.push(ChangeAction::Content(
                    content
                        .files
                        .iter()
                        .filter_map(|file| entry_of(uris, folder, file))
                        .collect(),
                ));
            }
            StateAction::ChangesetStatusChanged(status) => {
                digested.push(ChangeAction::Status(status_of_wire(
                    &status.status,
                    status.error.as_ref().map(|error| error.message.as_str()),
                )));
            }
            StateAction::ChangesetFileSet(set) if !superseded => {
                digested.push(ChangeAction::FileSet {
                    id: set.file.id.clone(),
                    entry: entry_of(uris, folder, &set.file),
                });
            }
            StateAction::ChangesetFileRemoved(removed) if !superseded => {
                digested.push(ChangeAction::FileRemoved(removed.file_id.clone()));
            }
            StateAction::ChangesetCleared(_) if !superseded => {
                digested.push(ChangeAction::Cleared);
            }
            _ => {}
        }
    }
    digested
}

/// WIRE → MIRROR for the changeset status.
pub(crate) fn status_of_wire(status: &ChangesetStatus, error: Option<&str>) -> ChangesStatus {
    match status {
        ChangesetStatus::Computing => ChangesStatus::Computing,
        ChangesetStatus::Ready => ChangesStatus::Ready,
        ChangesetStatus::Error => {
            ChangesStatus::Error(error.unwrap_or("changeset error").to_owned())
        }
        // A status from a newer protocol: not an error, not
        // provably ready — keep the chip spinning.
        ChangesetStatus::Unknown(_) => ChangesStatus::Computing,
    }
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct CatalogEntry {
    pub uri: ChannelUri,
    pub description: Option<String>,

    pub kind: String,
}

pub(crate) fn digest_catalog(changesets: &[ahp_types::state::Changeset]) -> Vec<CatalogEntry> {
    changesets
        .iter()
        .filter(|entry| {
            (entry.change_kind == "uncommitted"
                || entry.change_kind == history_wire::HISTORY_CHANGE_KIND)
                && !entry.uri_template.contains('{')
        })
        .map(|entry| CatalogEntry {
            uri: ahp_wire::client::ChannelUri::new(entry.uri_template.clone()),
            description: entry.description.clone(),
            kind: entry.change_kind.clone(),
        })
        .collect()
}

pub(crate) fn entry_serves(folder: &ResourceLocation, entry: &CatalogEntry) -> bool {
    let abs = format!("/{}", folder.path().join("/"));
    entry.description.as_deref() == Some(abs.as_str()) || entry.uri.as_str().ends_with(&abs)
}

/// The batch-tail changes lane: unsubscribe what was detached, and
/// drain the model's refetch asks onto the wire — a clean collection
/// costs a map read.
pub fn sync(store: &mut Store, wire: imba::store::Id<ChangesWire>, fx: &mut Fx<'_>) {
    unsubscribe_dropped(store, wire, fx);
    let Some(changes) = of(store, wire).map(|row| row.changes) else {
        return;
    };
    if !Changes::owes_refetch(store, changes) {
        return;
    }
    for only in Changes::take_refetch_asks(store, changes) {
        refetch(store, wire, only.as_ref());
    }
}
