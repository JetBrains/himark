// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use ahp_types::state::{AgentInfo, SessionSummary};
use ahp_wire::client::HostId;
use ahp_wire::client::SessionChannel;
use ahp_wire::client::SessionUri;
use imba::store::{Id, Store};

use super::agents::Agents;

#[derive(Clone, Debug)]
pub enum HostStatus {
    Idle,
    Connecting,
    Connected,
    /// Was connected; the link dropped. The wire redials on its own
    /// and the lane keeps polling it — the row reads offline, its
    /// sessions are the last ones heard, until the link is back.
    Reconnecting,
    Failed(String),
}

#[derive(Clone)]
pub struct Host {
    /// The name the host was REGISTERED under — the embedder's word
    /// (a saved label, a URL). The heading prefers `machine` once the
    /// connect answers it.
    pub name: String,
    pub status: HostStatus,
    pub agents: rpds::VectorSync<AgentInfo>,

    /// Who the host says it is (`RootInfo.machine`, `RootInfo.os`):
    /// the machine's name and its OS word. `None` until a connect
    /// answers, or forever for a host that does not say.
    pub machine: Option<String>,
    pub os: Option<String>,
    /// The host's stable identity (`RootInfo.identity`), once a
    /// connect answers it. Two rows that answer one identity are one
    /// host reached by two roads; the catalog keeps one
    /// (`Hosts::retire_duplicate`).
    pub identity: Option<String>,

    /// The host's suggested browse root (a `file:` uri — the user's
    /// home on the reference host), as the connect answered it
    /// (`RootInfo.default_directory`); the folder picker opens here.
    pub home: Option<String>,

    /// The sessions the host listed, most recent first: the order,
    /// and the summary behind each uri. Two structures over one key
    /// set, written only by the `session_*` folds below.
    listed: rpds::VectorSync<SessionUri>,
    summaries: rpds::HashTrieMapSync<SessionUri, SessionSummary>,

    /// Written through [`Host::put_channel`], which stamps the
    /// channel's revision.
    pub states: rpds::HashTrieMapSync<SessionUri, SessionChannel>,

    /// The catalog's generation at the write in progress
    /// (`Hosts::update` sets it before it hands the row out) — what
    /// the stamps below are taken from, so a stamp is never shared by
    /// two values of one catalog.
    written: u64,
    /// The stamp of the last write of the record's own fields: name,
    /// status, agents, machine, os, identity, home.
    revision: u64,
    /// The stamp of the last write of the sessions list.
    sessions_revision: u64,

    rows: rpds::HashTrieMapSync<SessionUri, SessionState>,

    /// The rows the sweep has SEEN hold content. A newborn row is
    /// empty because nothing landed in it yet, not because its
    /// content went away — only a row that once held something is
    /// garbage when it reads empty again (`sweep_empty`).
    filled: rpds::HashTrieSetSync<SessionUri>,

    uris: Option<Arc<dyn ahp_wire::client::ResourceUriMap>>,

    /// The collections of the host's own things, minted with the row.
    collections: HostCollections,
}

/// A session's session row: the IDS of the collections it owns
/// (docs/entities.md). The values live in the store's flat entity
/// table — which rides `globals`, so every gather carries them whole
/// and every collection is reached by its OWN id under any scope (the
/// property chats pioneered, now structural for all of them). The
/// row is minted once (`mint`) and its ids never change; disposal
/// retracts what the ids name.
#[derive(Clone)]
pub struct SessionState {
    pub chats: Id<ahp_chat::chats::Chats>,

    pub trees: Id<filetree::SessionTree>,

    pub recents: Id<recents::RecentLocations>,

    pub changes: Id<changesview::hichanges::Changes>,

    pub changes_wire: Id<ahp_changes::changes::ChangesWire>,

    pub canvas_router: Id<canvas::canvases::CanvasRouter>,

    pub history_wire: Id<ahp_changes::history::HistoryWire>,

    pub comments_wire: Id<ahp_comments::CommentsWire>,

    pub diagnostics_wire: Id<ahp_lsp::diagnostics::DiagnosticsWire>,

    pub enrich_wire: Id<ahp_lsp::enrich::EnrichWire>,

    pub history: Id<changesview::hihistory::History>,

    pub comments: Id<comments::Comments>,

    pub terminals: Id<terminals::Terminals>,

    pub documents: Id<documents::OpenDocuments>,

    pub lists: Id<locations::LocationLists>,

    pub locations_wire: Id<ahp_locations::driver::LocationsWire>,

    pub scratch_names: Id<documents::ScratchMint>,

    /// The list of this session's folders in the host's change sets:
    /// what its Changes and History views show.
    pub folder_list: changesview::hichanges::FolderListId,

    /// The markup of this session in a document of the host. The
    /// editors of the session's windows show it, and no other editor
    /// does: it holds what the session adds to the document (the
    /// anchors of its comment cards), and it tells which session an
    /// editor belongs to (`Hosts::session_of_editor_markups`).
    pub markup: editor::markup::MarkupId,
}

/// The ids of the collections that belong to the HOST
/// (docs/ahp/host-and-session.md): its open documents and the drivers
/// of its language services. The host row mints them once; each
/// session of the host holds the same ids and owns none of them.
#[derive(Clone)]
pub struct HostCollections {
    pub documents: Id<documents::OpenDocuments>,
    pub diagnostics_wire: Id<ahp_lsp::diagnostics::DiagnosticsWire>,
    pub enrich_wire: Id<ahp_lsp::enrich::EnrichWire>,

    /// The change sets and the histories of the host's folders, with
    /// their drivers and the canvases over them (docs/ahp/vcs.md).
    pub changes: Id<changesview::hichanges::Changes>,
    pub changes_wire: Id<ahp_changes::changes::ChangesWire>,
    pub history: Id<changesview::hihistory::History>,
    pub history_wire: Id<ahp_changes::history::HistoryWire>,
    pub canvas_router: Id<canvas::canvases::CanvasRouter>,
}

impl HostCollections {
    fn mint() -> Self {
        Self {
            documents: Id::mint(),
            diagnostics_wire: Id::mint(),
            enrich_wire: Id::mint(),
            changes: Id::mint(),
            changes_wire: Id::mint(),
            history: Id::mint(),
            history_wire: Id::mint(),
            canvas_router: Id::mint(),
        }
    }

    /// The host is gone: retract what it owned.
    fn retract_all(&self, store: &mut Store) {
        store.retract(self.changes);
        store.retract(self.changes_wire);
        store.retract(self.canvas_router);
        store.retract(self.history_wire);
        store.retract(self.history);
        // The diagnostics channel's poll chain dies with the wire row
        // (the locations-wire precedent).
        store.retract(self.diagnostics_wire);
        store.retract(self.enrich_wire);
        // The ceremony installed the scoped hooks and commands; the
        // ceremony retires them (law 6 symmetry).
        documents::OpenDocuments::retire_scope(store, self.documents);
        store.dispose(self.documents);
    }
}

impl SessionState {
    pub fn chats(&self) -> Id<ahp_chat::chats::Chats> {
        self.chats
    }

    pub fn trees(&self) -> Id<filetree::SessionTree> {
        self.trees
    }

    pub fn recents(&self) -> Id<recents::RecentLocations> {
        self.recents
    }

    pub fn changes(&self) -> Id<changesview::hichanges::Changes> {
        self.changes
    }

    pub fn changes_wire(&self) -> Id<ahp_changes::changes::ChangesWire> {
        self.changes_wire
    }

    pub fn canvas_router(&self) -> Id<canvas::canvases::CanvasRouter> {
        self.canvas_router
    }

    pub fn history_wire(&self) -> Id<ahp_changes::history::HistoryWire> {
        self.history_wire
    }

    pub fn comments_wire(&self) -> Id<ahp_comments::CommentsWire> {
        self.comments_wire
    }

    pub fn diagnostics_wire(&self) -> Id<ahp_lsp::diagnostics::DiagnosticsWire> {
        self.diagnostics_wire
    }

    pub fn enrich_wire(&self) -> Id<ahp_lsp::enrich::EnrichWire> {
        self.enrich_wire
    }

    pub fn history(&self) -> Id<changesview::hihistory::History> {
        self.history
    }

    pub fn comments(&self) -> Id<comments::Comments> {
        self.comments
    }

    pub fn terminals(&self) -> Id<terminals::Terminals> {
        self.terminals
    }

    pub fn documents(&self) -> Id<documents::OpenDocuments> {
        self.documents
    }

    pub fn lists(&self) -> Id<locations::LocationLists> {
        self.lists
    }

    pub fn locations_wire(&self) -> Id<ahp_locations::driver::LocationsWire> {
        self.locations_wire
    }

    pub fn scratch_names(&self) -> Id<documents::ScratchMint> {
        self.scratch_names
    }

    pub fn folder_list(&self) -> changesview::hichanges::FolderListId {
        self.folder_list
    }

    pub fn markup(&self) -> editor::markup::MarkupId {
        self.markup
    }

    fn mint(collections: &HostCollections) -> Self {
        Self {
            chats: Id::mint(),
            trees: Id::mint(),
            recents: Id::mint(),
            changes: collections.changes,
            changes_wire: collections.changes_wire,
            canvas_router: collections.canvas_router,
            history_wire: collections.history_wire,
            comments_wire: Id::mint(),
            diagnostics_wire: collections.diagnostics_wire,
            enrich_wire: collections.enrich_wire,
            history: collections.history,
            comments: Id::mint(),
            terminals: Id::mint(),
            documents: collections.documents,
            lists: Id::mint(),
            locations_wire: Id::mint(),
            scratch_names: Id::mint(),
            folder_list: changesview::hichanges::FolderListId::mint(),
            markup: editor::markup::MarkupId::mint(),
        }
    }

    fn is_empty(&self, store: &Store) -> bool {
        fn empty<T: imba::store::Component>(
            store: &Store,
            id: Id<T>,
            is_empty: impl Fn(&T) -> bool,
        ) -> bool {
            store.entity(id).is_none_or(is_empty)
        }
        empty(store, self.chats, |it| it.is_empty())
            && empty(store, self.comments_wire, |it| it.is_empty())
            && empty(store, self.trees, |it| it.is_empty())
            && empty(store, self.recents, |it| it.is_empty())
            && empty(store, self.comments, |it| it.is_empty())
            && empty(store, self.terminals, |it| it.is_empty())
            && empty(store, self.lists, |it| it.is_empty())
            && empty(store, self.locations_wire, |it| it.is_empty())
            && empty(store, self.scratch_names, |it| it.is_empty())
    }

    /// Manual lifecycle (docs/entities.md): the owner retracts what
    /// its ids name when the row goes.
    fn retract_all(&self, store: &mut Store, session: &SessionUri) {
        store.dispose(self.chats);
        store.retract(self.trees);
        store.retract(self.recents);
        // The change sets are the host's: the session only stops
        // naming its folders.
        ahp_changes::changes::remove_session(store, self.changes_wire, session);
        store.retract(self.comments_wire);
        // The documents and the drivers of the language services are
        // the host's: they stay (`HostCollections::retract_all`).
        comments::Comments::uninstall(store, self.comments);
        store.retract(self.comments);
        store.retract(self.terminals);
        store.retract(self.lists);
        // The lists' live streams die with the WIRE row: the poll
        // tokens and channel ends drop with it (the Terminals
        // precedent).
        store.retract(self.locations_wire);
        store.retract(self.scratch_names);
    }
}

impl Host {
    fn new(name: String) -> Self {
        Self {
            name,
            status: HostStatus::Idle,
            agents: rpds::VectorSync::new_sync(),
            machine: None,
            os: None,
            identity: None,
            home: None,
            listed: rpds::VectorSync::new_sync(),
            summaries: rpds::HashTrieMapSync::new_sync(),
            states: rpds::HashTrieMapSync::new_sync(),
            written: 0,
            revision: 0,
            sessions_revision: 0,
            rows: rpds::HashTrieMapSync::new_sync(),
            filled: rpds::HashTrieSetSync::new_sync(),
            uris: None,
            collections: HostCollections::mint(),
        }
    }

    /// The heading's word for the host: the machine's own name when
    /// the connect brought one, else the registered name.
    pub fn display_name(&self) -> &str {
        self.machine
            .as_deref()
            .filter(|machine| !machine.trim().is_empty())
            .unwrap_or(&self.name)
    }

    /// The summary of one session, by key.
    pub fn summary(&self, session: &SessionUri) -> Option<&SessionSummary> {
        self.summaries.get(session)
    }

    /// The listed sessions, most recent first.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionSummary> + '_ {
        self.listed.iter().filter_map(|uri| self.summaries.get(uri))
    }

    pub fn session_count(&self) -> usize {
        self.listed.len()
    }

    /// The listed session at a place, most recent first.
    pub fn session_at(&self, index: usize) -> Option<&SessionSummary> {
        self.summaries.get(self.listed.get(index)?)
    }

    /// The stamp of the last write of the record's own fields: two
    /// rows of one catalog with one revision show the same host.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The stamp of the last write of the sessions list.
    pub fn sessions_revision(&self) -> u64 {
        self.sessions_revision
    }

    /// One of the record's own fields was written.
    pub(super) fn touched(&mut self) {
        self.revision = self.written;
    }

    /// A page of the sessions list: the first replaces the list, the
    /// next ones join its end. A session listed twice keeps its
    /// place and takes the later summary.
    pub(super) fn sessions_listed(&mut self, page: Vec<SessionSummary>, first: bool) {
        if first {
            self.listed = rpds::VectorSync::new_sync();
            self.summaries = rpds::HashTrieMapSync::new_sync();
        }
        for summary in page {
            let uri = SessionUri::new(summary.resource.clone());
            if !self.summaries.contains_key(&uri) {
                self.listed.push_back_mut(uri.clone());
            }
            self.summaries.insert_mut(uri, summary);
        }
        self.sessions_revision = self.written;
    }

    /// A session joins the head of the list, leaving the place it
    /// had.
    pub(super) fn session_added(&mut self, summary: SessionSummary) {
        let uri = SessionUri::new(summary.resource.clone());
        self.lead_with(&uri);
        self.summaries.insert_mut(uri, summary);
        self.sessions_revision = self.written;
    }

    pub(super) fn session_removed(&mut self, session: &SessionUri) {
        if self.summaries.remove_mut(session) {
            self.listed = self
                .listed
                .iter()
                .filter(|held| *held != session)
                .cloned()
                .collect();
            self.sessions_revision = self.written;
        }
    }

    /// A listed session's summary changes where it stands, or — when
    /// `moved` — at the head of the list.
    pub(super) fn session_changed(
        &mut self,
        session: &SessionUri,
        moved: bool,
        merge: impl FnOnce(&mut SessionSummary),
    ) {
        let Some(mut summary) = self.summaries.get(session).cloned() else {
            return;
        };
        merge(&mut summary);
        if moved {
            self.lead_with(session);
        }
        self.summaries.insert_mut(session.clone(), summary);
        self.sessions_revision = self.written;
    }

    /// The order with `session` at its head.
    fn lead_with(&mut self, session: &SessionUri) {
        self.listed = std::iter::once(session)
            .chain(self.listed.iter().filter(|held| *held != session))
            .cloned()
            .collect();
    }

    /// The session's channel mirror becomes `channel`, stamped with
    /// this write: the one place a channel is put.
    pub(super) fn put_channel(&mut self, session: SessionUri, mut channel: SessionChannel) {
        channel.revision = self.written;
        self.states.insert_mut(session, channel);
    }
}

/// What an embedder does when a host row LEAVES the catalog
/// (`Hosts::retire`): the tailnet scanner marks the saved row so it
/// is not redialed next boot. Installed at boot, run store-in-hand.
#[derive(Clone, Default)]
pub struct HostRetiredHooks(Vec<HostRetiredHook>);

/// The hook hears the row that left and the identity it had
/// answered, if any (the row itself is already gone).
pub type HostRetiredHook = Arc<dyn Fn(&mut Store, HostId, Option<&str>) + Send + Sync>;

impl HostRetiredHooks {
    pub fn install(store: &mut Store, hook: HostRetiredHook) {
        store.update::<HostRetiredHooks>(|hooks| hooks.0.push(hook));
    }

    fn list(store: &Store) -> Vec<HostRetiredHook> {
        store
            .get::<HostRetiredHooks>()
            .map(|hooks| hooks.0.clone())
            .unwrap_or_default()
    }
}

#[derive(Clone, Default)]
pub struct Hosts {
    entries: rpds::HashTrieMapSync<HostId, Host>,
    order: rpds::VectorSync<HostId>,

    generation: u64,

    /// The generation of the last write that changed what the hosts
    /// LIST shows: a row born or retired, a record's own fields
    /// (`Host::revision`). Session lists and channels move the
    /// generation and leave this alone.
    revision: u64,
}

impl Hosts {
    pub fn list(store: &Store) -> Vec<(HostId, Host)> {
        let Some(hosts) = store.get::<Hosts>() else {
            return Vec::new();
        };
        hosts
            .order
            .iter()
            .filter_map(|id| hosts.entries.get(id).map(|host| (*id, host.clone())))
            .collect()
    }

    /// Every host in catalog order — for a reader that holds the
    /// catalog itself (a clone of it is a snapshot).
    pub fn iter(&self) -> impl Iterator<Item = (HostId, &Host)> + '_ {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id).map(|host| (*id, host)))
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The host at a place in catalog order.
    pub fn host_at(&self, index: usize) -> Option<&Host> {
        self.entries.get(self.order.get(index)?)
    }

    /// The generation of the last write that changed what the hosts
    /// list shows.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A row for a host the catalog does not hold yet: it joins the
    /// order, and the caller files it. The one place a row is born.
    fn born(&mut self, id: HostId, name: String) -> Host {
        self.generation += 1;
        self.revision = self.generation;
        self.order.push_back_mut(id);
        let mut host = Host::new(name);
        host.written = self.generation;
        host.revision = self.generation;
        host
    }

    pub fn host(store: &Store, id: HostId) -> Option<Host> {
        store.get::<Hosts>()?.entries.get(&id).cloned()
    }

    pub fn generation(store: &Store) -> u64 {
        store
            .get::<Hosts>()
            .map(|hosts| hosts.generation)
            .unwrap_or(0)
    }

    pub fn install_uris(
        store: &mut Store,
        id: HostId,
        map: Arc<dyn ahp_wire::client::ResourceUriMap>,
    ) {
        Self::update(store, id, |host| host.uris = Some(Arc::clone(&map)));
        // Families minted before the map arrived read their own
        // stamp — heal them now (docs/entities.md law 4).
        Self::stamp_host_uris(store, id);
    }

    /// Stamp the host's uri map onto every session it holds: the mint
    /// stamps, and the two moves that outrun it — a map installed
    /// after a mint, the local placeholder rekeyed to the real
    /// host — heal here.
    pub fn stamp_host_uris(store: &mut Store, id: HostId) {
        let Some(map) = Self::uris(store, id) else {
            return;
        };
        let states: Vec<SessionState> = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&id))
            .map(|host| host.rows.values().cloned().collect())
            .unwrap_or_default();
        for state in states {
            ahp_changes::changes::ChangesWire::stamp_uris(store, state.changes_wire, &map);
            ahp_changes::history::HistoryWire::stamp_uris(store, state.history_wire, &map);
            ahp_comments::CommentsWire::stamp_uris(store, state.comments_wire, &map);
            ahp_lsp::diagnostics::DiagnosticsWire::stamp_uris(store, state.diagnostics_wire, &map);
            ahp_lsp::enrich::EnrichWire::stamp_uris(store, state.enrich_wire, &map);
        }
    }

    pub fn uris(store: &Store, id: HostId) -> Option<Arc<dyn ahp_wire::client::ResourceUriMap>> {
        store.get::<Hosts>()?.entries.get(&id)?.uris.clone()
    }

    pub(super) fn update(store: &mut Store, id: HostId, mutate: impl FnOnce(&mut Host)) {
        store.update::<Hosts>(|hosts| {
            let Some(mut host) = hosts.entries.get(&id).cloned() else {
                return;
            };
            hosts.generation += 1;
            host.written = hosts.generation;
            let shown = host.revision;
            mutate(&mut host);
            if host.revision != shown {
                hosts.revision = hosts.generation;
            }
            hosts.entries.insert_mut(id, host);
        });
    }

    pub fn host_ref(store: &Store, id: HostId) -> Option<&Host> {
        store.get::<Hosts>()?.entries.get(&id)
    }

    pub(super) fn ensure_row(store: &mut Store, id: HostId, name: String) {
        store.update::<Hosts>(|hosts| {
            if hosts.entries.contains_key(&id) {
                return;
            }
            let host = hosts.born(id, name);
            hosts.entries.insert_mut(id, host);
        });
    }

    /// Drop a host's row from the catalog: its order slot, its
    /// entry, every session state it held. The wire seat behind it
    /// stays registered (seats are never unminted); nothing lists or
    /// drains it any more.
    pub fn retire(store: &mut Store, id: HostId) {
        let identity = Self::host_ref(store, id).and_then(|host| host.identity.clone());
        let sessions: Vec<ahp_wire::SessionId> = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&id))
            .map(|host| {
                host.rows
                    .keys()
                    .map(|session| ahp_wire::SessionId {
                        host: id,
                        session: session.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        for session in sessions {
            Self::dispose_state(store, &session);
        }
        if let Some(collections) = Self::host_ref(store, id).map(|host| host.collections.clone()) {
            collections.retract_all(store);
        }
        store.update::<Hosts>(|hosts| {
            if hosts.entries.remove_mut(&id) {
                hosts.order = hosts
                    .order
                    .iter()
                    .copied()
                    .filter(|held| *held != id)
                    .collect();
                hosts.generation += 1;
                hosts.revision = hosts.generation;
            }
        });
        for hook in HostRetiredHooks::list(store) {
            hook(store, id, identity.as_deref());
        }
    }

    /// One host, one row: when `id`'s identity is already another
    /// row's, one of the two leaves — the designated LOCAL host
    /// always stays (it is the socket road, the one that works
    /// offline); else the newcomer goes — unless the row it twins
    /// is not connected: `id` has just answered, so a twin that is
    /// down is the dead road (the host re-enrolled under a new
    /// name) and IT goes. Answers the retired row.
    pub fn retire_duplicate(store: &mut Store, id: HostId) -> Option<HostId> {
        let identity = Self::host_ref(store, id)?.identity.clone()?;
        let twin = store.get::<Hosts>()?.order.iter().copied().find(|held| {
            *held != id
                && store
                    .get::<Hosts>()
                    .and_then(|hosts| hosts.entries.get(held))
                    .is_some_and(|host| host.identity.as_deref() == Some(identity.as_str()))
        })?;
        let local = store
            .get::<ahp_wire::client::LocalHost>()
            .and_then(|local| local.0);
        let retired = match local {
            Some(local) if local == twin => id,
            Some(local) if local == id => twin,
            _ => match Self::host_ref(store, twin).map(|host| &host.status) {
                Some(HostStatus::Connected) => id,
                _ => twin,
            },
        };
        Self::retire(store, retired);
        Some(retired)
    }

    /// The all-empty housekeeping sweep, run by the shell at batch
    /// tails: a session whose every collection emptied leaves the
    /// catalog, and its rows leave the table. Nothing is projected
    /// and nothing comes back — the store is single and global, and
    /// the table IS the data.
    pub fn sweep_empty(store: &mut Store) {
        /// What the sweep makes of one session row.
        enum Verdict {
            /// It holds content — LATCH it, so the next time it reads
            /// empty we know the content went away.
            Filled,
            /// Empty but not garbage: either nothing has landed in it
            /// yet (a newborn row, mid-setup) or a live window holds
            /// it across a retraction it may yet walk back from.
            Spared,
            /// Filled once, empty now, unheld — garbage.
            Collect,
        }

        let mut hosts = store.take::<Hosts>().unwrap_or_default();
        let rows: Vec<(ahp_wire::SessionId, SessionState, bool)> = hosts
            .entries
            .iter()
            .flat_map(|(host, entry)| {
                entry.rows.iter().map(move |(session, row)| {
                    let scope = ahp_wire::SessionId {
                        host: *host,
                        session: session.clone(),
                    };
                    (scope, row.clone(), entry.filled.contains(session))
                })
            })
            .collect();

        // DECIDE first, over the table as it stands: no row's verdict
        // can depend on another's, since rows name disjoint ids.
        let verdicts: Vec<(ahp_wire::SessionId, SessionState, Verdict)> = rows
            .into_iter()
            .map(|(scope, row, filled)| {
                let verdict = if !row.is_empty(store) {
                    Verdict::Filled
                } else if !filled || Self::held_by_a_window(store, &scope) {
                    Verdict::Spared
                } else {
                    Verdict::Collect
                };
                (scope, row, verdict)
            })
            .collect();

        // Then APPLY.
        for (scope, row, verdict) in verdicts {
            match verdict {
                Verdict::Spared => {}
                Verdict::Filled => hosts.latch(&scope),
                Verdict::Collect => {
                    row.retract_all(store, &scope.session);
                    hosts.drop_row(&scope);
                }
            }
        }
        store.put(hosts);
    }

    fn held_by_a_window(store: &Store, scope: &ahp_wire::SessionId) -> bool {
        store
            .get::<WindowGrip>()
            .is_some_and(|grip| (grip.0)(store, scope))
    }

    /// Record that a row HAS held content — the sweep's latch, which
    /// is what tells an emptied row apart from a newborn one.
    fn latch(&mut self, scope: &ahp_wire::SessionId) {
        let Some(host) = self.entries.get(&scope.host) else {
            return;
        };
        if host.filled.contains(&scope.session) {
            return;
        }
        let mut host = host.clone();
        host.filled.insert_mut(scope.session.clone());
        self.entries.insert_mut(scope.host, host);
    }

    /// Drop a collected row from the catalog.
    fn drop_row(&mut self, scope: &ahp_wire::SessionId) {
        let Some(host) = self.entries.get(&scope.host) else {
            return;
        };
        let mut host = host.clone();
        host.rows.remove_mut(&scope.session);
        host.filled.remove_mut(&scope.session);
        self.entries.insert_mut(scope.host, host);
    }

    /// A session's conversations, reached by its own id whatever the
    /// batch was gathered for.
    /// A session's own state, addressed by its id. `Hosts` rides EVERY
    /// gather whole, so this road works under any scope — or none.
    /// That is the point: state reached this way cannot be filed into
    /// the session a batch happened to be gathered for, and cannot be
    /// dropped by a scopeless scatter.
    /// `HostId::LOCAL` is a PLACEHOLDER until the local client registers
    /// and `rekey_local_sessions` moves the session to the real id — and
    /// it moves the session, not the ids panes and landings already hold.
    /// So an address naming the placeholder resolves to the live local
    /// host, and vice versa: the id a caller carries never goes stale.
    fn addressed(store: &Store, session: &ahp_wire::SessionId) -> ahp_wire::SessionId {
        let live = store
            .get::<ahp_wire::client::LocalHost>()
            .and_then(|local| local.0);
        let Some(live) = live else {
            return session.clone();
        };
        let known = |host: HostId| {
            store.get::<Hosts>().is_some_and(|hosts| {
                hosts
                    .entries
                    .get(&host)
                    .is_some_and(|row| row.rows.contains_key(&session.session))
            })
        };
        if session.host == HostId::LOCAL && !known(HostId::LOCAL) {
            return ahp_wire::SessionId {
                host: live,
                session: session.session.clone(),
            };
        }
        if session.host == live && !known(live) && known(HostId::LOCAL) {
            return ahp_wire::SessionId {
                host: HostId::LOCAL,
                session: session.session.clone(),
            };
        }
        session.clone()
    }

    /// Every session session, host order — the batch tail's domain:
    /// the sync lanes run over all of them, each lane draining its own
    /// pending queue, so a clean session costs map reads. A session is a
    /// row of ids; the clone is pointer bumps.
    pub fn states(store: &Store) -> Vec<SessionState> {
        let Some(hosts) = store.get::<Hosts>() else {
            return Vec::new();
        };
        hosts
            .entries
            .values()
            .flat_map(|host| host.rows.values().cloned())
            .collect()
    }

    pub fn state<'a>(store: &'a Store, session: &ahp_wire::SessionId) -> Option<&'a SessionState> {
        let session = Self::addressed(store, session);
        store
            .get::<Hosts>()?
            .entries
            .get(&session.host)?
            .rows
            .get(&session.session)
    }

    /// The session whose window an editor stands in: the one whose
    /// markup is among the markups that the editor shows.
    pub fn session_of_editor_markups(
        store: &Store,
        shown: &[editor::markup::MarkupId],
    ) -> Option<(ahp_wire::SessionId, SessionState)> {
        let hosts = store.get::<Hosts>()?;
        hosts.entries.iter().find_map(|(host, row)| {
            row.rows.iter().find_map(|(session, state)| {
                shown.contains(&state.markup).then(|| {
                    (
                        ahp_wire::SessionId {
                            host: *host,
                            session: session.clone(),
                        },
                        state.clone(),
                    )
                })
            })
        })
    }

    /// A session that a location is at home in: one of its host whose
    /// folders hold it, else the local file workspace. A location
    /// names a host and no session, and the documents belong to the
    /// host (docs/ahp/host-and-session.md), so two sessions with the
    /// same folder both qualify; the first is answered.
    pub fn home_of_location(
        store: &Store,
        location: &editor::location::ResourceLocation,
    ) -> ahp_wire::SessionId {
        let fallback = ahp_wire::SessionId::local_default(store);
        let Some(host) = ahp_wire::client::route(store, location.authority().as_str()) else {
            return fallback;
        };
        let Some(record) = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&host))
        else {
            return fallback;
        };
        record
            .rows
            .keys()
            .map(|uri| ahp_wire::SessionId {
                host,
                session: uri.clone(),
            })
            .find(|key| {
                crate::session::folders::session_folders(store, key)
                    .iter()
                    .any(|folder| {
                        folder.authority() == location.authority()
                            && location.path().starts_with(folder.path())
                    })
            })
            .unwrap_or(fallback)
    }

    /// The session's session row, minted into `Hosts` on first touch.
    /// Minting is STRUCTURAL (a new row in the catalog's map), so it
    /// bumps the generation; content writes land in the entity table
    /// and touch `Hosts` not at all.
    pub fn ensure_state(store: &mut Store, session: &ahp_wire::SessionId) -> SessionState {
        let session = &Self::addressed(store, session);
        if let Some(state) = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&session.host))
            .and_then(|host| host.rows.get(&session.session))
        {
            return state.clone();
        }
        let collections = Self::ensure_host_collections(store, session.host);
        let state = SessionState::mint(&collections);
        let minted = state.clone();
        // The collections that hold SIBLING ids are put wired, here,
        // the one place that knows the whole wiring (law 4) — the
        // host's uri map rides in with them (a placeholder host has
        // none yet; the designate/rekey heal stamps it after).
        let uris = Self::uris(store, session.host);
        comments::Comments::install(
            store,
            state.comments,
            comments::Comments::wired(state.documents, state.markup),
        );
        // The driver's catalog consults, closed over HERE — the
        // ceremony is the one place that knows the catalog and the
        // sibling ids (law 4); the driver below holds only the roads.
        let roads = ahp_comments::CatalogRoads {
            default_chat: std::sync::Arc::new(move |store, host, session| {
                let key = ahp_wire::SessionId {
                    host,
                    session: session.clone(),
                };
                if let Some(chat) =
                    Agents::channel(store, &key).and_then(|channel| channel.default_chat)
                {
                    return Some(chat);
                }
                // The fallback is the live session of the comments'
                // own session — the catalog names it; no window
                // consulted.
                let bound = Agents::live_session(store, &key).filter(|bound| bound.host == host)?;
                Agents::channel(store, &bound).and_then(|channel| channel.default_chat)
            }),
            latest_turn: std::sync::Arc::new(|store, host, session| {
                Agents::latest_turn(
                    store,
                    &ahp_wire::SessionId {
                        host,
                        session: session.clone(),
                    },
                )
            }),
        };
        store.put_entity(
            state.comments_wire,
            ahp_comments::CommentsWire::wired(state.comments, uris, roads, &session.session),
        );
        // The comment cards and the search washes of this session
        // reach the host's documents through the host's one hook
        // (`SessionDocumentHook`), which reads the sessions off the catalog.
        store.put_entity(
            state.lists,
            locations::LocationLists::wired(state.documents, Some(state.markup)),
        );
        store.put_entity(
            state.locations_wire,
            ahp_locations::driver::LocationsWire::wired(state.lists),
        );
        store.put_entity(
            state.chats,
            ahp_chat::chats::Chats::wired(
                state.recents,
                ahp_chat::chats::Catalog {
                    uris: std::sync::Arc::new(Hosts::uris),
                    agents: std::sync::Arc::new(|store, host| {
                        Hosts::host_ref(store, host)
                            .map(|row| row.agents.iter().cloned().collect())
                            .unwrap_or_default()
                    }),
                    channel: std::sync::Arc::new(Agents::channel),
                    note_turn: std::sync::Arc::new(Agents::note_turn),
                    folders: std::sync::Arc::new(|store, session| {
                        super::folders::session_folders(store, session)
                    }),
                    folder_picks: std::sync::Arc::new(|store, session| {
                        // Newborn until the host retitles it on the
                        // first prompt; a summary not yet landed
                        // reads as newborn too (the session was just
                        // created here).
                        let fresh = Hosts::host_ref(store, session.host)
                            .and_then(|host| host.summary(&session.session))
                            .is_none_or(super::summary::is_placeholder);
                        ahp_chat::session_toolbar::FolderPicks {
                            fresh,
                            recent: super::folders::host_recent_folders(store, session.host),
                        }
                    }),
                    session_title: std::sync::Arc::new(|store, session| {
                        Hosts::host_ref(store, session.host)
                            .and_then(|host| host.summary(&session.session))
                            .map(|summary| summary.title.clone())
                    }),
                },
            ),
        );
        store.update::<Hosts>(|hosts| {
            let mut host = match hosts.entries.get(&session.host) {
                Some(host) => host.clone(),
                None => hosts.born(session.host, "Local".to_owned()),
            };
            host.rows.insert_mut(session.session.clone(), state.clone());
            hosts.entries.insert_mut(session.host, host);
            hosts.generation += 1;
        });
        minted
    }

    /// The host's own collections, wired on first touch: the
    /// documents and the drivers of the language services
    /// (docs/ahp/host-and-session.md). One of each for a host,
    /// whatever the number of its sessions.
    fn ensure_host_collections(store: &mut Store, host: HostId) -> HostCollections {
        if store
            .get::<Hosts>()
            .is_none_or(|hosts| !hosts.entries.contains_key(&host))
        {
            store.update::<Hosts>(|hosts| {
                let born = hosts.born(host, "Local".to_owned());
                hosts.entries.insert_mut(host, born);
            });
        }
        let collections = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&host))
            .map(|row| row.collections.clone())
            .expect("the host row was just born");
        if store.entity(collections.diagnostics_wire).is_some() {
            return collections;
        }
        let uris = Self::uris(store, host);
        store.put_entity(
            collections.changes,
            changesview::hichanges::ChangeSets::wired(collections.documents, collections.history),
        );
        store.put_entity(
            collections.canvas_router,
            canvas::canvases::CanvasRouter::wired(collections.changes),
        );
        store.put_entity(
            collections.changes_wire,
            ahp_changes::changes::ChangesWire::wired(
                collections.changes,
                collections.history_wire,
                uris.clone(),
            ),
        );
        store.put_entity(
            collections.history_wire,
            ahp_changes::history::HistoryWire::wired(
                collections.history,
                collections.changes,
                uris.clone(),
            ),
        );
        store.put_entity(
            collections.history,
            changesview::hihistory::History::wired(collections.changes),
        );
        store.put_entity(
            collections.diagnostics_wire,
            ahp_lsp::diagnostics::DiagnosticsWire::wired(collections.documents, uris.clone()),
        );
        documents::OpenDocuments::install_scoped_hook(
            store,
            collections.documents,
            std::sync::Arc::new(ahp_lsp::diagnostics::DiagnosticsHook {
                wire: collections.diagnostics_wire,
            }),
        );
        store.put_entity(
            collections.enrich_wire,
            ahp_lsp::enrich::EnrichWire::wired(collections.documents, uris),
        );
        documents::OpenDocuments::install_scoped_hook(
            store,
            collections.documents,
            std::sync::Arc::new(ahp_lsp::enrich::EnrichHook {
                wire: collections.enrich_wire,
            }),
        );
        documents::OpenDocuments::install_scoped_hook(
            store,
            collections.documents,
            std::sync::Arc::new(SessionDocumentHook),
        );
        documents::dynamic::DocumentCommands::register_scoped(
            store,
            collections.documents,
            std::sync::Arc::new(comments::view::AddComment),
        );
        collections
    }

    /// The session siblings of a documents collection: the comments
    /// and the location lists of every session that reads it.
    fn comments_and_lists_of_sessions(
        store: &Store,
        documents: Id<documents::OpenDocuments>,
    ) -> Vec<(Id<comments::Comments>, Id<locations::LocationLists>)> {
        let Some(hosts) = store.get::<Hosts>() else {
            return Vec::new();
        };
        hosts
            .entries
            .values()
            .flat_map(|host| host.rows.values())
            .filter(|state| state.documents == documents)
            .map(|state| (state.comments, state.lists))
            .collect()
    }

    /// The other half of the ceremony (docs/entities.md step 2,
    /// law 6): the session is the LIFETIME of everything its session
    /// row names. Removing the row RETRACTS every entity it minted —
    /// terminals' PTYs hang up on the drop, the backstop they always
    /// had. Removal is structural, so the generation bumps. The ONE
    /// deletion road; `scatter_session`'s all-empty sweep is mere
    /// housekeeping over the same retract.
    pub(crate) fn dispose_state(store: &mut Store, session: &ahp_wire::SessionId) {
        let session = &Self::addressed(store, session);
        super::driver::HostFeeds::forget_session_poll(store, session);
        let Some(state) = store
            .get::<Hosts>()
            .and_then(|hosts| hosts.entries.get(&session.host))
            .and_then(|host| host.rows.get(&session.session))
            .cloned()
        else {
            return;
        };
        store.update::<Hosts>(|hosts| {
            let Some(host) = hosts.entries.get(&session.host) else {
                return;
            };
            let mut host = host.clone();
            host.rows.remove_mut(&session.session);
            hosts.entries.insert_mut(session.host, host);
            hosts.generation += 1;
        });
        state.retract_all(store, &session.session);
    }

    /// A session RENAMED (the composer's placeholder uri becomes the
    /// provider's real one): the session row moves to the new key — the
    /// ids never change, only the catalog's name for them. Windows
    /// keep their bundle through the rekey; this keeps the catalog
    /// telling the same story.
    pub fn rekey_state(store: &mut Store, from: &ahp_wire::SessionId, to: &ahp_wire::SessionId) {
        if from == to {
            return;
        }
        let Some(state) = Self::state(store, from).cloned() else {
            return;
        };
        if Self::state(store, to).is_some() {
            eprintln!("[higent] NOT rekeying {from:?} -> {to:?}: the target has a state");
            return;
        }
        store.update::<Hosts>(|hosts| {
            let Some(source) = hosts.entries.get(&from.host) else {
                return;
            };
            let mut source = source.clone();
            source.rows.remove_mut(&from.session);
            hosts.entries.insert_mut(from.host, source);
            let mut target = match hosts.entries.get(&to.host) {
                Some(host) => host.clone(),
                None => hosts.born(to.host, "Local".to_owned()),
            };
            target.rows.insert_mut(to.session.clone(), state.clone());
            hosts.entries.insert_mut(to.host, target);
            hosts.generation += 1;
        });
        // The driver that reads the session's own channel follows it
        // to its new id, and the session stops naming its folders
        // under the old one: the next folder sync names them again.
        ahp_changes::changes::remove_session(store, state.changes_wire, &from.session);
        ahp_comments::CommentsWire::stamp_session(store, state.comments_wire, &to.session);
        if from.host != to.host {
            // Crossed hosts: the session's stamped uri map is the old
            // host's — re-stamp with the new one's.
            Self::stamp_host_uris(store, to.host);
        }
    }

    // No typed per-session doors here, deliberately: Hosts answers one
    // question — WHICH ids a session's session holds (`session`,
    // `ensure_state`) — and the collections are then read and written
    // BY ID (`store.entity` / `store.update_entity`), threaded to the
    // use sites (docs/entities.md law 3). A helper here that takes a
    // `SessionId` per read would remarry every collection to Hosts.

    /// Which session owns a documents collection — an ID COMPARE over
    /// the session rows, no content resolution: an addressed command
    /// scopes to its owner whether or not the addressed record still
    /// exists. The per-collection compares live with the collections
    /// (retired with AppEntity); this is their one iteration.

    /// The collections of the host whose documents these are: the
    /// siblings of a documents collection (its change sets, for the
    /// stripe bases).
    pub fn collections_of_documents(
        store: &Store,
        documents: Id<documents::OpenDocuments>,
    ) -> Option<&HostCollections> {
        store
            .get::<Hosts>()?
            .entries
            .values()
            .map(|host| &host.collections)
            .find(|collections| collections.documents == documents)
    }

    /// The sessions of the host whose documents these are. A
    /// documents collection belongs to a host, not to one of them.
    pub fn states_of_documents(
        store: &Store,
        documents: Id<documents::OpenDocuments>,
    ) -> Vec<SessionState> {
        let Some(hosts) = store.get::<Hosts>() else {
            return Vec::new();
        };
        hosts
            .entries
            .values()
            .filter(|host| host.collections.documents == documents)
            .flat_map(|host| host.rows.values().cloned())
            .collect()
    }

    /// Which documents collection holds a document — the cold road
    /// for a landing that names only the document.
    pub fn documents_of_document(
        store: &Store,
        document: documents::DocumentId,
    ) -> Option<Id<documents::OpenDocuments>> {
        let hosts = store.get::<Hosts>()?;
        for (_, host) in hosts.entries.iter() {
            for (_, states) in host.rows.iter() {
                let documents = states.documents;
                if store
                    .entity(documents)
                    .is_some_and(|docs| docs.contains_id(document))
                {
                    return Some(documents);
                }
            }
        }
        None
    }

    /// Which session rides a watch — the ONE id-less border road:
    /// file events arrive from the watcher with a subscription and
    /// nothing else.
    /// Which documents collection holds a diff view — the cold
    /// re-mint road for a session row that names only the pair.
    /// The documents collection riding a watch subscription — the one
    /// id-less border road (file events arrive with a subscription and
    /// nothing else), found once, here.
    pub fn documents_of_watch(
        store: &Store,
        subscription: documents::watch::Subscription,
    ) -> Option<Id<documents::OpenDocuments>> {
        let hosts = store.get::<Hosts>()?;
        hosts.entries.values().find_map(|host| {
            host.rows.values().find_map(|states| {
                store
                    .entity(states.documents)
                    .is_some_and(|documents| documents.rides_watch(subscription))
                    .then_some(states.documents)
            })
        })
    }

    pub fn rekey_local_sessions(&mut self, previous: Option<HostId>, target: HostId) {
        let fs = SessionUri::new(ahp_wire::LOCAL_FS_SESSION);
        let mut sources = vec![HostId::LOCAL];
        if let Some(previous) = previous {
            sources.push(previous);
        }
        for source in sources {
            if source == target {
                continue;
            }
            let Some(row) = self.entries.get(&source) else {
                continue;
            };
            let Some(states) = row.rows.get(&fs).cloned() else {
                continue;
            };
            let collections = row.collections.clone();
            let mut row = row.clone();
            row.rows.remove_mut(&fs);
            self.entries.insert_mut(source, row);
            let mut host = match self.entries.get(&target) {
                Some(host) => host.clone(),
                None => {
                    self.order.push_back_mut(target);
                    Host::new("Local".to_owned())
                }
            };
            if host.rows.is_empty() {
                // The session keeps the documents it opened under the
                // placeholder: the host that takes it takes them too.
                host.collections = collections;
            }
            if !host.rows.contains_key(&fs) {
                host.rows.insert_mut(fs.clone(), states);
            }
            self.entries.insert_mut(target, host);
        }
    }
}

/// The session halves of a host document's opening and closing: the
/// comment cards and the search washes of every session of the host.
/// One hook for the host's documents; it reads the sessions off the
/// catalog, so a session that comes or goes installs nothing.
struct SessionDocumentHook;

impl documents::DocumentHook for SessionDocumentHook {
    fn opened(
        &self,
        store: &mut Store,
        documents: Id<documents::OpenDocuments>,
        document: documents::DocumentId,
        location: Option<&editor::location::ResourceLocation>,
    ) {
        for (comments, lists) in Hosts::comments_and_lists_of_sessions(store, documents) {
            comments::cards::CommentsHook { comments }.opened(store, documents, document, location);
            locations::views::LocationsWashHook { lists }
                .opened(store, documents, document, location);
        }
    }

    fn closing(
        &self,
        store: &mut Store,
        documents: Id<documents::OpenDocuments>,
        document: documents::DocumentId,
        location: Option<&editor::location::ResourceLocation>,
        doc: &editor::document::Document,
    ) {
        for (comments, lists) in Hosts::comments_and_lists_of_sessions(store, documents) {
            comments::cards::CommentsHook { comments }
                .closing(store, documents, document, location, doc);
            locations::views::LocationsWashHook { lists }
                .closing(store, documents, document, location, doc);
        }
    }
}

/// The shell's window grip, installed at boot: a session a live
/// window HOLDS is not garbage, however empty — the sweep asks
/// through this road instead of knowing windows.
#[derive(Clone)]
pub struct WindowGrip(
    pub std::sync::Arc<dyn Fn(&Store, &ahp_wire::SessionId) -> bool + Send + Sync>,
);
