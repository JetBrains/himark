// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Document-channel sync: one LIFE per location.
//!
//! ```text
//! (no entry) ──ensure──▶ Connecting ──adopt──▶ Live
//!                            │                  │
//!                       detach/decline        detach
//!                            ▼                  ▼
//!                        Draining { reopen } ◀──┘
//!                            │
//!                         Drained ──reopen queued?──▶ Connecting …
//! ```
//!
//! The store's `SyncClients` holds the per-location state; the spawned
//! life task (`channel_life`) owns the wire: open → subscribe →
//! adopt → pumps → poll. Shutdown is COOPERATIVE (a stop signal,
//! never an abort): every exit past the subscribe UNSUBSCRIBES the
//! channel, awaited, and then posts `Drained` — so a reopen queued
//! on a draining client connects strictly AFTER the old subscription
//! is gone. One location, one subscription, ever.

pub mod codec;
use codec::{resolve_wire, wire_operation};
mod rules;
pub mod speculation;

use std::sync::Arc;

use ahp_wire::client::DocumentsClient;
use editor::location::ResourceLocation;
use himark_ahp_ext_types::documents::{DocumentApplied, Uid};
use imba::command::Verb;
use imba::store::Store;
use rebase::{driver::Local, driver::Offer, RebaseLog};
use tokio::sync::{mpsc, oneshot, watch};

use documents::sync::{SyncEdit, SyncState};
use editor::edit_log::EditIdentity;

#[doc(hidden)]
#[derive(Clone)]
struct Client {
    /// The document's channel on the host.
    channel: himark_ahp_ext_types::Uri,

    server: Arc<dyn DocumentsClient>,

    /// Whether the documents channel of the host has listed the
    /// document. A document that was listed and is listed no more is
    /// lost; one that was never listed is only newer than the value.
    listed: bool,

    edits: mpsc::UnboundedSender<Local<SyncEdit>>,

    stop: mpsc::UnboundedSender<()>,

    attached_at: u64,

    taken: u64,

    applied: Option<EditIdentity>,
}

/// A client waiting to connect again once the draining life is gone.
#[derive(Clone)]
struct Reopen {
    client: Arc<dyn DocumentsClient>,

    /// The host lost the document that the draining life held. The
    /// next life takes the host's new document as the confirmed text
    /// and sends the edits made since the last save on top of it.
    lost: bool,
}

#[derive(Clone)]
enum ClientState {
    Connecting {
        stop: mpsc::UnboundedSender<()>,

        since: u64,
    },
    Live(Client),
    /// The life was told to stop and is unsubscribing; `Drained`
    /// retires the entry. An open arriving meanwhile parks here and
    /// connects from `Drained` — never beside the dying life.
    Draining {
        reopen: Option<Reopen>,
    },
}

impl ClientState {
    /// COOPERATIVE shutdown, never an abort: the life task owns the
    /// channel subscription and must live long enough to unsubscribe
    /// it — an aborted task cannot, and a leaked subscription doubles
    /// every broadcast the next time the location opens.
    fn stop(&self) {
        match self {
            Self::Connecting { stop, .. } => {
                let _ = stop.send(());
            }
            Self::Live(client) => {
                let _ = client.stop.send(());
            }
            Self::Draining { .. } => {}
        }
    }
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Default)]
#[doc(hidden)]
pub struct SyncClients {
    clients: rpds::HashTrieMapSync<ResourceLocation, ClientState>,
}

impl SyncClients {
    fn of(store: &Store) -> Self {
        store
            .get::<SyncClients>()
            .map(|clients| clients.clone())
            .unwrap_or_default()
    }

    fn client(store: &Store, location: &ResourceLocation) -> Option<Client> {
        match store.get::<SyncClients>()?.clients.get(location)? {
            ClientState::Live(client) => Some(client.clone()),
            ClientState::Connecting { .. } | ClientState::Draining { .. } => None,
        }
    }

    fn connecting(
        store: &Store,
        location: &ResourceLocation,
    ) -> Option<(mpsc::UnboundedSender<()>, u64)> {
        match store.get::<SyncClients>()?.clients.get(location)? {
            ClientState::Connecting { stop, since } => Some((stop.clone(), *since)),
            ClientState::Live(_) | ClientState::Draining { .. } => None,
        }
    }

    fn known(store: &Store, location: &ResourceLocation) -> bool {
        store
            .get::<SyncClients>()
            .is_some_and(|clients| clients.clients.contains_key(location))
    }

    fn draining(store: &Store, location: &ResourceLocation) -> bool {
        store.get::<SyncClients>().is_some_and(|clients| {
            matches!(
                clients.clients.get(location),
                Some(ClientState::Draining { .. })
            )
        })
    }

    fn put(store: &mut Store, location: ResourceLocation, state: ClientState) {
        let mut clients = Self::of(store);
        clients.clients.insert_mut(location, state);
        store.put(clients);
    }

    fn expect(store: &mut Store, location: &ResourceLocation, identity: EditIdentity) {
        let Some(client) = Self::client(store, location) else {
            return;
        };
        Self::put(
            store,
            location.clone(),
            ClientState::Live(Client {
                applied: Some(identity),
                ..client
            }),
        );
    }

    fn took(store: &mut Store, location: &ResourceLocation) {
        let Some(client) = Self::client(store, location) else {
            return;
        };
        Self::put(
            store,
            location.clone(),
            ClientState::Live(Client {
                taken: client.taken + 1,
                ..client
            }),
        );
    }

    /// The one exit door: stop the life (it will unsubscribe and
    /// post `Drained`) and mark the entry draining. Detaching a
    /// still-draining entry only clears a queued reopen — the
    /// document that wanted back in is itself gone.
    fn detach(store: &mut Store, location: &ResourceLocation) {
        let Some(state) = store
            .get::<SyncClients>()
            .and_then(|clients| clients.clients.get(location))
        else {
            return;
        };
        state.stop();
        Self::put(
            store,
            location.clone(),
            ClientState::Draining { reopen: None },
        );
    }

    fn queue_reopen(store: &mut Store, location: &ResourceLocation, reopen: Reopen) {
        let Some(ClientState::Draining { reopen: queued }) = Self::of(store).clients.get(location).cloned()
        else {
            return;
        };
        // A lost document stays lost whoever asks next: its base is
        // the last save, not the text of the moment.
        let lost = reopen.lost || queued.is_some_and(|queued| queued.lost);
        Self::put(
            store,
            location.clone(),
            ClientState::Draining {
                reopen: Some(Reopen { lost, ..reopen }),
            },
        );
    }

    /// Compare the live documents of one host with what its
    /// documents channel says. Each life that no longer stands on a
    /// document of the host is told to stop, and `Drained` asks the
    /// host for the document again:
    ///
    /// - the value lists the document: it is marked listed;
    /// - a listed document is listed no more, or the host began a new
    ///   life (`reborn`): the host lost it, and with it every edit
    ///   since the last save;
    /// - no value (`None`): the link lost operations. The host still
    ///   has the documents, each with every edit it confirmed; only
    ///   this client's chain is broken, so it takes the host's text
    ///   as it is.
    fn reconcile(
        store: &mut Store,
        authority: &editor::location::Authority,
        value: Option<&himark_ahp_ext_types::documents::DocumentsState>,
        reborn: bool,
        host: &Arc<dyn DocumentsClient>,
    ) {
        let live: Vec<(ResourceLocation, Client)> = Self::of(store)
            .clients
            .iter()
            .filter(|(location, _)| location.authority() == authority)
            .filter_map(|(location, state)| match state {
                ClientState::Live(client) => Some((location.clone(), client.clone())),
                _ => None,
            })
            .collect();
        for (location, client) in live {
            let there = value.map(|value| {
                value
                    .documents
                    .iter()
                    .any(|row| row.document == client.channel)
            });
            let lost = match there {
                None => Some(false),
                Some(there) if reborn || (client.listed && !there) => Some(true),
                Some(_) => None,
            };
            if let Some(lost) = lost {
                tracing::warn!(
                    document = %client.channel,
                    lost,
                    "docsync: the life no longer stands on the host's document — opening it again"
                );
                let _ = client.stop.send(());
                Self::put(
                    store,
                    location,
                    ClientState::Draining {
                        reopen: Some(Reopen {
                            client: Arc::clone(host),
                            lost,
                        }),
                    },
                );
            } else if there == Some(true) && !client.listed {
                Self::put(
                    store,
                    location,
                    ClientState::Live(Client {
                        listed: true,
                        ..client
                    }),
                );
            }
        }
    }

    fn retire(store: &mut Store, location: &ResourceLocation) -> Option<ClientState> {
        let mut clients = Self::of(store);
        let retired = clients.clients.get(location).cloned();
        clients.clients.remove_mut(location);
        store.put(clients);
        retired
    }

    /// Whether the document at `location` stands on a channel now.
    #[doc(hidden)]
    pub fn live(store: &Store, location: &ResourceLocation) -> bool {
        Self::client(store, location).is_some()
    }

    #[doc(hidden)]
    pub fn count(store: &Store) -> usize {
        Self::of(store).clients.size()
    }
}

/// What the documents channel of each host said last: the
/// collection that `OpenDocuments` is a subscriber of
/// (docs/ahp/ahp-documents.md §8).
#[derive(Clone, Default)]
pub struct HostDocuments {
    values: rpds::HashTrieMapSync<
        editor::location::Authority,
        himark_ahp_ext_types::documents::DocumentsState,
    >,
}

impl HostDocuments {
    /// The life of the host that the last value named.
    fn life(store: &Store, authority: &editor::location::Authority) -> Option<String> {
        store
            .get::<HostDocuments>()?
            .values
            .get(authority)
            .map(|value| value.host.clone())
    }

    fn put(
        store: &mut Store,
        authority: editor::location::Authority,
        value: himark_ahp_ext_types::documents::DocumentsState,
    ) {
        let mut known = store
            .get::<HostDocuments>()
            .map(|known| known.clone())
            .unwrap_or_default();
        known.values.insert_mut(authority, value);
        store.put(known);
    }
}

/// The save lane of a live document channel: the flush marker rides
/// the same queue as the edits, so the host's dump lands only after
/// every edit enqueued before the save is committed.
#[derive(Clone)]
pub struct StoreHandle {
    edits: mpsc::UnboundedSender<Local<SyncEdit>>,
    server: Arc<dyn DocumentsClient>,
    channel: himark_ahp_ext_types::Uri,
}

impl StoreHandle {
    pub async fn store(self, uri: ahp_wire::client::ResourceUri) -> bool {
        let (done, landed) = oneshot::channel();
        if self.edits.send(Local::Flush(done)).is_err() {
            return false;
        }
        if landed.await.is_err() {
            return false;
        }
        match self
            .server
            .store_document(ahp_wire::client::ChannelUri::new(self.channel), uri)
            .await
        {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "docsync: the host could not store the document");
                false
            }
        }
    }
}

/// Everything the channels object tracks, as ONE persistent value
/// behind one lock — the lock is a swap latch, never a region to
/// think inside.
#[derive(Clone, Default)]
struct ChannelState {
    /// The action-id mint (salted at construction).
    minted: u64,

    /// The save routes: a watch per location so a save can outwait
    /// the connecting window; `Some(handle)` once the channel
    /// adopted.
    stores: rpds::HashTrieMapSync<ResourceLocation, watch::Sender<StoreState>>,

    /// The hosts whose documents channel is being listened to.
    listening: rpds::HashTrieSetSync<editor::location::Authority>,

    /// The locations whose closed document still unsubscribes. An
    /// open of one waits: its subscription would be the one that the
    /// unsubscribe takes away.
    draining: rpds::HashTrieSetSync<ResourceLocation>,

    /// The documents that the host opened and that no registered
    /// document stands on yet.
    pending: rpds::HashTrieMapSync<ResourceLocation, PendingChannel>,
}

/// How a save reaches the document at a location.
#[derive(Clone)]
enum StoreState {
    /// A channel is being asked for: the save waits, so that it
    /// cannot slip under a channel that is being adopted.
    Connecting,
    /// The host gave no channel when last asked, and will be asked
    /// again: the save writes the resource. Whoever serves the
    /// channel later reads the resource as it is then.
    NoChannel,
    Ready(StoreHandle),
}

/// A document of the host that this client subscribed to: its
/// channel, and the text and version of the subscription's snapshot.
#[derive(Clone)]
struct SubscribedDocument {
    server: Arc<dyn DocumentsClient>,
    opened: himark_ahp_ext_types::documents::OpenDocumentResult,
    /// The snapshot of the subscription, as a rope: built once, by
    /// the task that subscribed, and shared from there on.
    text: text::text::Text,
    version: Uid,
}

/// A channel that an open asked the host for, before the document
/// that will stand on it is registered at the location.
#[derive(Clone)]
enum PendingChannel {
    /// The host is being asked.
    BeingOpened,
    /// The host opened it and the client subscribed. Released when
    /// the last `PendingChannelGuard` drops before a document was
    /// registered.
    Unclaimed(SubscribedDocument, std::sync::Weak<PendingChannelGuard>),
    /// The document was registered; its life begins.
    Claimed,
}

/// Keeps a pending channel while the document that will stand on it
/// is built. Dropped before the document was registered, it releases
/// the subscription.
pub struct PendingChannelGuard {
    channels: Arc<DocumentChannels>,
    location: ResourceLocation,
}

impl Drop for PendingChannelGuard {
    fn drop(&mut self) {
        let abandoned = self.channels.update(|state| match state.pending.get(&self.location) {
            Some(PendingChannel::Unclaimed(opened, _)) => {
                let opened = opened.clone();
                state.pending.remove_mut(&self.location);
                Some(opened)
            }
            _ => None,
        });
        if let Some(opened) = abandoned {
            self.channels.runtime.spawn(async move {
                opened
                    .server
                    .unsubscribe_document(&ahp_wire::client::ChannelUri::new(
                        opened.opened.document,
                    ))
                    .await;
            });
        }
    }
}

pub struct DocumentChannels {
    post: Arc<dyn Fn(Verb) + Send + Sync>,
    uris: Arc<dyn ahp_wire::client::ResourceUriMap>,
    runtime: tokio::runtime::Handle,

    salt: u128,
    state: std::sync::Mutex<ChannelState>,

    /// Rung when a location stops draining.
    drained: tokio::sync::Notify,
}

impl DocumentChannels {
    pub fn new(
        runtime: tokio::runtime::Handle,
        post: Arc<dyn Fn(Verb) + Send + Sync>,
        uris: Arc<dyn ahp_wire::client::ResourceUriMap>,
    ) -> Arc<Self> {
        let salt = {
            use std::hash::{BuildHasher, Hasher};
            let high = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish();
            let low = std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish();
            (u128::from(high) << 64) | u128::from(low)
        };
        Arc::new(Self {
            post,
            uris,
            runtime,
            salt,
            state: std::sync::Mutex::new(ChannelState::default()),
            drained: tokio::sync::Notify::new(),
        })
    }

    fn update<R>(&self, mutate: impl FnOnce(&mut ChannelState) -> R) -> R {
        let mut state = self.state.lock().expect("docsync channel state");
        mutate(&mut state)
    }

    fn store_connecting(&self, location: &ResourceLocation) {
        let (route, _) = watch::channel(StoreState::Connecting);
        self.update(|state| state.stores.insert_mut(location.clone(), route));
    }

    fn set_store_state(&self, location: &ResourceLocation, to: StoreState) {
        if let Some(route) = self.update(|state| state.stores.get(location).cloned()) {
            // send_replace: a plain send is DROPPED while no save is
            // subscribed, and the route must outwait its receivers.
            route.send_replace(to);
        }
    }

    fn store_ready(&self, location: &ResourceLocation, handle: StoreHandle) {
        self.set_store_state(location, StoreState::Ready(handle));
    }

    pub(crate) fn forget_store(&self, location: &ResourceLocation) {
        self.update(|state| {
            state.stores.remove_mut(location);
        });
    }

    /// `None`: no document channel at the location — the text is
    /// written to the resource. `Some`: the document stands on a
    /// channel and the save must flow through it. Waits out the
    /// connecting window so a save cannot slip UNDER a channel being
    /// adopted.
    pub async fn store_handle(&self, location: &ResourceLocation) -> Option<StoreHandle> {
        let mut route = self
            .update(|state| state.stores.get(location).cloned())?
            .subscribe();
        loop {
            match route.borrow().clone() {
                StoreState::Ready(handle) => return Some(handle),
                StoreState::NoChannel => return None,
                StoreState::Connecting => {}
            }
            if route.changed().await.is_err() {
                return None;
            }
        }
    }

    /// Ask the host for the document of `location`: open it and
    /// subscribe. The answer is the host's text, and a `PendingChannelGuard` that
    /// keeps the subscription until a document is registered at the
    /// location and takes it over (`DocsyncHook::opened`).
    ///
    /// `Ok(None)`: a document already stands at the location, or is
    /// about to. Nothing is asked: whoever registers will find it.
    pub async fn open(
        self: &Arc<Self>,
        location: ResourceLocation,
        client: Arc<dyn DocumentsClient>,
    ) -> Result<Option<(text::text::Text, Arc<PendingChannelGuard>)>, String> {
        enum Found {
            Shared(text::text::Text, Arc<PendingChannelGuard>),
            Held,
            Ask,
        }
        loop {
            let drained = self.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if !self.update(|state| state.draining.contains(&location)) {
                break;
            }
            drained.await;
        }
        let found = self.update(|state| {
            if state.stores.contains_key(&location) {
                return Found::Held;
            }
            match state.pending.get(&location) {
                Some(PendingChannel::Unclaimed(opened, guard)) => match guard.upgrade() {
                    Some(guard) => Found::Shared(opened.text.clone(), guard),
                    None => Found::Held,
                },
                Some(_) => Found::Held,
                None => {
                    state.pending.insert_mut(location.clone(), PendingChannel::BeingOpened);
                    Found::Ask
                }
            }
        });
        match found {
            Found::Shared(text, guard) => return Ok(Some((text, guard))),
            Found::Held => return Ok(None),
            Found::Ask => {}
        }
        let asked = async {
            let opened = client
                .open_document(Some(self.uris.uri_of(&location)), None)
                .await?;
            let channel = ahp_wire::client::ChannelUri::new(opened.document.clone());
            match client.subscribe_document(channel.clone()).await {
                Ok(snapshot) => Ok((opened, snapshot)),
                Err(error) => {
                    client.unsubscribe_document(&channel).await;
                    Err(error)
                }
            }
        }
        .await;
        let (opened, snapshot) = match asked {
            Ok(asked) => asked,
            Err(error) => {
                self.update(|state| state.pending.remove_mut(&location));
                return Err(error);
            }
        };
        let text = text::text::Text::from_string_exact(&snapshot.text);
        let guard = Arc::new(PendingChannelGuard {
            channels: Arc::clone(self),
            location: location.clone(),
        });
        self.update(|state| {
            state.pending.insert_mut(
                location,
                PendingChannel::Unclaimed(
                    SubscribedDocument {
                        server: client,
                        opened,
                        text: text.clone(),
                        version: snapshot.version,
                    },
                    Arc::downgrade(&guard),
                ),
            )
        });
        Ok(Some((text, guard)))
    }

    /// The document of `location` was registered: take the channel
    /// that is pending for it.
    fn claim(&self, location: &ResourceLocation) -> Option<SubscribedDocument> {
        self.update(|state| match state.pending.get(location) {
            Some(PendingChannel::Unclaimed(opened, _)) => {
                let opened = opened.clone();
                state
                    .pending
                    .insert_mut(location.clone(), PendingChannel::Claimed);
                Some(opened)
            }
            _ => None,
        })
    }

    fn draining(&self, location: &ResourceLocation) {
        self.update(|state| state.draining.insert_mut(location.clone()));
    }

    fn drained(&self, location: &ResourceLocation) {
        self.update(|state| {
            state.draining.remove_mut(location);
        });
        self.drained.notify_waiters();
    }

    fn forget_pending(&self, location: &ResourceLocation) {
        self.update(|state| {
            state.pending.remove_mut(location);
        });
    }

    fn mint(&self) -> Uid {
        let minted = self.update(|state| {
            state.minted += 1;
            state.minted
        });
        Uid(self.salt ^ u128::from(minted))
    }

    /// Put a registered document on a channel of the host: the one
    /// that an open `subscribed` for it, or — a document that was stored to
    /// a resource it was not opened from (Save As) — one that is
    /// asked for now. The hook holds the collection, so every
    /// landing of this life carries it (docs/entities.md law 3).
    fn attach(
        self: &Arc<Self>,
        documents: imba::store::Id<documents::OpenDocuments>,
        location: ResourceLocation,
        client: Arc<dyn DocumentsClient>,
        base: BaseRevision,
        subscribed: Option<SubscribedDocument>,
    ) {
        self.listen(location.authority().clone(), Arc::clone(&client));
        self.post(EnsureSync {
            channels: Arc::clone(self),
            documents,
            location,
            client,
            base,
            subscribed,
        });
    }

    /// Subscribe to the documents channel of a host, once: every
    /// value it sends is compared with the documents that this client
    /// holds there. The lane ends when the host cannot be asked; the
    /// next document that is ensured starts it again.
    fn listen(
        self: &Arc<Self>,
        authority: editor::location::Authority,
        client: Arc<dyn DocumentsClient>,
    ) {
        let started = self.update(|state| {
            let fresh = !state.listening.contains(&authority);
            state.listening.insert_mut(authority.clone());
            fresh
        });
        if !started {
            return;
        }
        let channels = Arc::clone(self);
        self.runtime.spawn(async move {
            match client.subscribe_documents().await {
                Ok(value) => {
                    channels.post(ReconcileHostDocuments {
                        authority: authority.clone(),
                        news: ahp_wire::client::DocumentsNews::Value(value),
                        host: Arc::clone(&client),
                    });
                    loop {
                        for news in client.poll_documents().await {
                            channels.post(ReconcileHostDocuments {
                                authority: authority.clone(),
                                news,
                                host: Arc::clone(&client),
                            });
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "docsync: no documents channel");
                    channels.update(|state| {
                        state.listening.remove_mut(&authority);
                    });
                }
            }
        });
    }

    fn post(&self, command: impl imba::command::DynamicCommand + 'static) {
        (self.post)(Verb::Dynamic(Arc::new(command)));
    }
}

/// Spawn a fresh life for the location. Callers guarantee no other
/// life exists: `EnsureSync` connects only an unknown location, and
/// `Drained` connects only after the previous life unsubscribed.
fn connect(
    channels: &Arc<DocumentChannels>,
    store: &mut Store,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: &ResourceLocation,
    client: &Arc<dyn DocumentsClient>,
    base: BaseRevision,
    subscribed: Option<SubscribedDocument>,
) {
    channels.store_connecting(location);
    let since = documents::OpenDocuments::by_location(store, documents, location)
        .and_then(|id| documents::OpenDocuments::entity(store, documents, id))
        .map(|entity| match base {
            BaseRevision::Current => entity.document().revision(),
            BaseRevision::LastSave => entity.saved_revision(),
        })
        .unwrap_or_default();
    let (stop, stopped) = mpsc::unbounded_channel();
    channels.runtime.spawn(channel_life(
        Arc::clone(channels),
        documents,
        location.clone(),
        Arc::clone(client),
        subscribed,
        stopped,
    ));
    SyncClients::put(
        store,
        location.clone(),
        ClientState::Connecting { stop, since },
    );
}

/// The revision of the client's document that the host's document is
/// compared with when a life begins. The edits after it are the
/// client's own, and go to the host on top of its snapshot.
#[derive(Clone, Copy)]
enum BaseRevision {
    /// The text was just read from the resource, or every edit so far
    /// was confirmed by a channel that still stands.
    Current,
    /// The host lost the document, and with it every edit since the
    /// last save. The client's text is the only copy of them.
    LastSave,
}

type Seeded = (SyncState, Uid, mpsc::UnboundedReceiver<Local<SyncEdit>>);

async fn channel_life(
    channels: Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: ResourceLocation,
    server: Arc<dyn DocumentsClient>,
    subscribed: Option<SubscribedDocument>,
    mut stopped: mpsc::UnboundedReceiver<()>,
) {
    life(&channels, documents, &location, server, subscribed, &mut stopped).await;
    // The last word, ALWAYS: whatever road ended the life, the
    // subscription is gone by now, so a queued reopen may connect.
    channels.post(Drained {
        channels: Arc::clone(&channels),
        documents,
        location,
    });
}

/// How long a life waits before it asks the host for its document
/// again: at first, and at most.
const RETRY_FIRST: std::time::Duration = std::time::Duration::from_secs(1);
const RETRY_LAST: std::time::Duration = std::time::Duration::from_secs(60);

async fn life(
    channels: &Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: &ResourceLocation,
    server: Arc<dyn DocumentsClient>,
    subscribed: Option<SubscribedDocument>,
    stopped: &mut mpsc::UnboundedReceiver<()>,
) {
    let uri = channels.uris.uri_of(location);
    // The host could not be asked, or could not read the resource
    // just now: the document was asked to be open, so the host is
    // asked again, ever less often. Nothing else is tried.
    let mut patience = RETRY_FIRST;
    let (opened, snapshot, version) = loop {
        // The open already asked, and holds the subscription.
        if let Some(subscribed) = subscribed {
            break (subscribed.opened, subscribed.text, subscribed.version);
        }
        channels.set_store_state(location, StoreState::Connecting);
        let asked = tokio::select! {
            biased;
            // Stopped before the subscribe was ever sent: nothing to
            // release — an open at most mints (or re-finds) the channel.
            _ = stopped.recv() => return,
            opened = server.open_document(Some(uri.clone()), None) => opened,
        };
        let failed = match asked {
            // From here the subscription exists (or may): EVERY exit
            // below unsubscribes, awaited — the one subscription dies
            // with the life that made it. A leaked subscription
            // re-subscribes later and every broadcast arrives twice:
            // the character-doubling bug.
            Ok(opened) => match server
                .subscribe_document(ahp_wire::client::ChannelUri::new(opened.document.clone()))
                .await
            {
                Ok(snapshot) => {
                    break (
                        opened,
                        text::text::Text::from_string_exact(&snapshot.text),
                        snapshot.version,
                    )
                }
                Err(error) => {
                    server
                        .unsubscribe_document(&ahp_wire::client::ChannelUri::new(
                            opened.document.clone(),
                        ))
                        .await;
                    error
                }
            },
            Err(error) => error,
        };
        tracing::warn!(error = %failed, ?patience, "docsync: the host gave no document — asking again");
        channels.set_store_state(location, StoreState::NoChannel);
        tokio::select! {
            biased;
            _ = stopped.recv() => return,
            () = tokio::time::sleep(patience) => {}
        }
        patience = (patience * 2).min(RETRY_LAST);
    };
    if stopped.try_recv().is_ok() {
        server
            .unsubscribe_document(&ahp_wire::client::ChannelUri::new(opened.document.clone()))
            .await;
        return;
    }

    // The difference between the document and the snapshot is found
    // here, off the UI thread: the UI thread hands over the rope of
    // the document at its base revision, and takes the answer back.
    let (based, mut base) = mpsc::channel::<(u64, text::text::Text)>(1);
    channels.post(CaptureBaseText {
        channels: Arc::clone(channels),
        documents,
        location: location.clone(),
        based,
    });
    let base = tokio::select! {
        biased;
        _ = stopped.recv() => None,
        base = base.recv() => base,
    };
    let (seeded, mut seed) = mpsc::channel::<Seeded>(1);
    if let Some((since, at_base)) = base {
        // A patch, not a picture: the minimal exact edit
        // (docs/editor/diff.md §9, decision 1).
        let adopt = myersdiff::diff(&at_base, &snapshot);
        channels.post(AdoptSnapshot {
            channels: Arc::clone(channels),
            documents,
            server: Arc::clone(&server),
            document: opened.document.clone(),
            location: location.clone(),
            since,
            base_len: at_base.byte_count().min(u32::MAX as usize) as u32,
            snapshot,
            adopt,
            version,
            seeded,
        });
    }
    let adopted = tokio::select! {
        biased;
        _ = stopped.recv() => None,
        seeded = seed.recv() => seeded,
    };
    let Some((state, version, edits)) = adopted else {
        // Adoption declined (no registered document), or the document
        // closed while we were connecting: release the channel.
        server
            .unsubscribe_document(&ahp_wire::client::ChannelUri::new(opened.document.clone()))
            .await;
        return;
    };

    let (actions, actions_rx) = mpsc::channel(64);
    let (wire, mut wire_rx) = mpsc::channel(64);
    let (offers, mut offers_rx) = mpsc::channel(8);
    let mint = {
        let channels = Arc::clone(channels);
        move || channels.mint()
    };
    channels.runtime.spawn(rebase::driver::run(
        RebaseLog::new(state, version),
        edits,
        actions_rx,
        wire,
        offers,
        mint,
    ));

    {
        let server = Arc::clone(&server);
        let channel = ahp_wire::client::ChannelUri::new(opened.document.clone());
        channels.runtime.spawn(async move {
            while let Some(dispatch) = wire_rx.recv().await {
                let Some(operation) = dispatch.action.operation() else {
                    continue;
                };
                // Awaited: the next edit chains on this one, and the
                // host refuses an edit that arrives before its base.
                server
                    .dispatch_document(
                        &channel,
                        DocumentApplied {
                            base: dispatch.base,
                            operation: wire_operation(&dispatch.before.text, operation),
                            id: dispatch.id,
                            origin: None,
                        },
                    )
                    .await;
            }
        });
    }

    {
        let channels = Arc::clone(channels);
        let location = location.clone();
        let runtime = channels.runtime.clone();
        runtime.spawn(async move {
            while let Some(offer) = offers_rx.recv().await {
                channels.post(ApplyOffer {
                    documents,
                    location: location.clone(),
                    offer,
                });
            }
        });
    }

    loop {
        let heard = tokio::select! {
            biased;
            _ = stopped.recv() => {
                server.unsubscribe_document(&ahp_wire::client::ChannelUri::new(opened.document.clone())).await;
                return;
            }
            heard = server.poll_document(ahp_wire::client::ChannelUri::new(opened.document.clone())) => heard,
        };
        for action in heard {
            let applied = rebase::driver::Applied {
                id: action.id,
                action: SyncEdit::Theirs {
                    resolve: resolve_wire(action.operation),
                },
            };
            if actions.send(applied).await.is_err() {
                server
                    .unsubscribe_document(&ahp_wire::client::ChannelUri::new(
                        opened.document.clone(),
                    ))
                    .await;
                return;
            }
        }
    }
}

struct EnsureSync {
    channels: Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: ResourceLocation,
    client: Arc<dyn DocumentsClient>,
    base: BaseRevision,
    subscribed: Option<SubscribedDocument>,
}

impl imba::command::DynamicCommand for EnsureSync {
    fn id(&self) -> &'static str {
        "docsync.ensure"
    }
    fn name(&self) -> String {
        "Sync Document".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut imba::command::Fx<'_>) {
        if SyncClients::draining(store, &self.location) {
            SyncClients::queue_reopen(
                store,
                &self.location,
                Reopen {
                    client: Arc::clone(&self.client),
                    lost: false,
                },
            );
            return;
        }
        if SyncClients::known(store, &self.location) {
            return;
        }
        connect(
            &self.channels,
            store,
            self.documents,
            &self.location,
            &self.client,
            self.base,
            self.subscribed.clone(),
        );
        // The save route of the life stands for the location now.
        self.channels.forget_pending(&self.location);
    }
}

/// A life ended and its subscription is gone. Retire the client entry;
/// a reopen that queued behind the drain connects HERE — strictly
/// after the old unsubscribe.
struct Drained {
    channels: Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: ResourceLocation,
}

impl imba::command::DynamicCommand for Drained {
    fn id(&self) -> &'static str {
        "docsync.drained"
    }
    fn name(&self) -> String {
        "Retire Document Channel".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut imba::command::Fx<'_>) {
        self.channels.drained(&self.location);
        match SyncClients::retire(store, &self.location) {
            Some(ClientState::Draining {
                reopen: Some(reopen),
            }) => {
                connect(
                    &self.channels,
                    store,
                    self.documents,
                    &self.location,
                    &reopen.client,
                    if reopen.lost {
                        BaseRevision::LastSave
                    } else {
                        BaseRevision::Current
                    },
                    None,
                );
            }
            Some(ClientState::Live(client)) => {
                // The life ended on its own: its text and the host's
                // may have parted. Ask for the document again and take
                // the host's text as it is.
                connect(
                    &self.channels,
                    store,
                    self.documents,
                    &self.location,
                    &client.server,
                    BaseRevision::Current,
                    None,
                );
            }
            _ => {
                self.channels.forget_store(&self.location);
            }
        }
    }
}

/// The first half of an attach: the rope of the document at the
/// revision that the host's snapshot is compared with. Persistent
/// ropes make this a hand-over, not a copy.
struct CaptureBaseText {
    channels: Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    location: ResourceLocation,
    based: mpsc::Sender<(u64, text::text::Text)>,
}

impl imba::command::DynamicCommand for CaptureBaseText {
    fn id(&self) -> &'static str {
        "docsync.base"
    }
    fn name(&self) -> String {
        "Base Text for Document Channel".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut imba::command::Fx<'_>) {
        let Some((_, since)) = SyncClients::connecting(store, &self.location) else {
            return;
        };
        let document = documents::OpenDocuments::by_location(store, self.documents, &self.location)
            .and_then(|id| documents::OpenDocuments::document_ref(store, self.documents, id));
        let Some(document) = document else {
            SyncClients::detach(store, &self.location);
            self.channels.forget_store(&self.location);
            return;
        };
        let log = document.log();
        let since = since.min(log.revision());
        let at_base = match log.compose_since(since) {
            Some(meanwhile) => document.text().edit(&meanwhile.invert()),
            None => document.text().clone(),
        };
        let _ = self.based.try_send((since, at_base));
    }
}

/// The second half: everything that is linear in the text — the rope
/// of the snapshot, the difference `adopt` from the base to it — was
/// made by the channel's task.
struct AdoptSnapshot {
    channels: Arc<DocumentChannels>,
    documents: imba::store::Id<documents::OpenDocuments>,
    server: Arc<dyn DocumentsClient>,
    document: himark_ahp_ext_types::Uri,
    location: ResourceLocation,
    /// The base revision that `adopt` was computed from.
    since: u64,
    base_len: u32,
    snapshot: text::text::Text,
    adopt: operation::operation::Operation,
    version: Uid,
    seeded: mpsc::Sender<Seeded>,
}

impl imba::command::DynamicCommand for AdoptSnapshot {
    fn id(&self) -> &'static str {
        "docsync.adopt"
    }
    fn name(&self) -> String {
        "Adopt Document Channel".to_owned()
    }
    fn perform(&self, store: &mut Store, ui: &imba::ui::UiCtx, fx: &mut imba::command::Fx<'_>) {
        let Some((stop, since)) = SyncClients::connecting(store, &self.location) else {
            return;
        };
        let documents = self.documents;
        let Some(document_id) =
            documents::OpenDocuments::by_location(store, documents, &self.location)
        else {
            SyncClients::detach(store, &self.location);
            self.channels.forget_store(&self.location);
            return;
        };
        let Some(document) =
            documents::OpenDocuments::document_ref(store, documents, document_id).cloned()
        else {
            SyncClients::detach(store, &self.location);
            self.channels.forget_store(&self.location);
            return;
        };
        let log = document.log();
        // The life that asked for the base is the life that lands:
        // another base means another life took the location over.
        if since.min(log.revision()) != self.since {
            return;
        }
        let since = self.since;
        let mut history = log.as_of(since);
        let adopted = !rules::is_identity(&self.adopt);
        if adopted {
            history.record(&self.adopt, self.base_len);
        }
        let committed = SyncState::new(self.snapshot.clone(), history);

        // The client's own edits since `since`. When the host's text
        // differs from the one they were made on, they are carried
        // over the difference here, exactly as the driver carries an
        // edit over what it had not seen: `shown` is then the text
        // that the document must show, and the driver starts from the
        // same edits under the same identities. An edit that the
        // difference leaves nothing of is not sent, and not counted.
        let own = (since..)
            .zip(log.entries_since(since))
            .map(|(revision, (identity, op))| {
                SyncEdit::captured(log.as_of(revision), op.clone(), identity)
            });
        let mut shown = committed.clone();
        let mut dissolved = 0;
        let own: Vec<SyncEdit> = if adopted {
            own.filter_map(|edit| {
                let carried = rebase::Action::apply(edit, &mut shown);
                dissolved += u64::from(carried.is_none());
                carried
            })
            .collect()
        } else {
            own.collect()
        };
        let (edits, edits_rx) = mpsc::unbounded_channel();
        for edit in own {
            let _ = edits.send(Local::Edit(edit));
        }
        SyncClients::put(
            store,
            self.location.clone(),
            ClientState::Live(Client {
                channel: self.document.clone(),
                server: Arc::clone(&self.server),
                listed: false,
                edits: edits.clone(),
                stop,
                attached_at: since + dissolved,
                taken: 0,
                applied: None,
            }),
        );
        self.channels.store_ready(
            &self.location,
            StoreHandle {
                edits,
                server: Arc::clone(&self.server),
                channel: self.document.clone(),
            },
        );

        if adopted {
            let length = document.text().byte_count().min(u32::MAX as usize) as u32;
            let base_revision = document.revision();
            let landing = shown
                .slice_from(document.log())
                .filter(|slice| !rules::is_identity(slice) && slice.old_len() == length)
                .and_then(|slice| Some((shown.log.head()?, slice)));
            if let Some((identity, slice)) = landing {
                SyncClients::expect(store, &self.location, identity);
                let applied = fx.scope(
                    move |command| {
                        Verb::at(
                            documents,
                            documents::DocumentsCommand::Editor(document_id, command),
                        )
                    },
                    |fx| {
                        documents::OpenDocuments::edit_shared(
                            store,
                            documents,
                            ui,
                            document_id,
                            identity,
                            base_revision,
                            &slice,
                            fx,
                        )
                    },
                );
                if applied {
                    SyncClients::took(store, &self.location);
                }
            }
        }

        let _ = self.seeded.try_send((committed, self.version, edits_rx));
    }
}

/// News of the documents channel of one host, landed on the store.
struct ReconcileHostDocuments {
    authority: editor::location::Authority,
    news: ahp_wire::client::DocumentsNews,
    host: Arc<dyn DocumentsClient>,
}

impl imba::command::DynamicCommand for ReconcileHostDocuments {
    fn id(&self) -> &'static str {
        "docsync.reconcile"
    }
    fn name(&self) -> String {
        "ReconcileHostDocuments Documents".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut imba::command::Fx<'_>) {
        match &self.news {
            ahp_wire::client::DocumentsNews::Value(value) => {
                // Another life of the host: every channel name of the
                // old one is void, whatever the new value lists.
                let reborn = HostDocuments::life(store, &self.authority)
                    .is_some_and(|life| life != value.host);
                SyncClients::reconcile(store, &self.authority, Some(value), reborn, &self.host);
                HostDocuments::put(store, self.authority.clone(), value.clone());
            }
            ahp_wire::client::DocumentsNews::Gap => {
                SyncClients::reconcile(store, &self.authority, None, false, &self.host);
            }
        }
    }
}

struct ApplyOffer {
    documents: imba::store::Id<documents::OpenDocuments>,
    location: ResourceLocation,
    offer: Offer<SyncState>,
}

impl imba::command::DynamicCommand for ApplyOffer {
    fn id(&self) -> &'static str {
        "docsync.offer"
    }
    fn name(&self) -> String {
        "Apply Document Offer".to_owned()
    }
    fn perform(&self, store: &mut Store, ui: &imba::ui::UiCtx, fx: &mut imba::command::Fx<'_>) {
        let Some(client) = SyncClients::client(store, &self.location) else {
            return;
        };
        let documents = self.documents;
        let Some(document_id) =
            documents::OpenDocuments::by_location(store, documents, &self.location)
        else {
            return;
        };
        let Some(document) = documents::OpenDocuments::document_ref(store, documents, document_id)
        else {
            return;
        };
        let shown = document.text().byte_count().min(u32::MAX as usize) as u32;
        if self.offer.seen_local
            != rules::sent(document.revision(), client.attached_at, client.taken)
        {
            return;
        }

        let _ = client.edits.send(Local::Took {
            seen_local: self.offer.seen_local,
        });
        let Some((identity, slice)) = rules::offer_landing(
            document.log(),
            document.revision(),
            client.attached_at,
            client.taken,
            shown,
            &self.offer,
        ) else {
            return;
        };
        let base_revision = document.revision();

        SyncClients::expect(store, &self.location, identity);
        let applied = fx.scope(
            move |command| {
                Verb::at(
                    documents,
                    documents::DocumentsCommand::Editor(document_id, command),
                )
            },
            |fx| {
                documents::OpenDocuments::edit_shared(
                    store,
                    documents,
                    ui,
                    document_id,
                    identity,
                    base_revision,
                    &slice,
                    fx,
                )
            },
        );
        if applied {
            SyncClients::took(store, &self.location);
        }
    }
}

pub struct SyncSink;

impl editor::change_sink::ChangeSink for SyncSink {
    fn changed(
        &self,
        store: &Store,
        document: &editor::document::Document,
        location: &editor::location::ResourceLocation,
        base_revision: u64,
        _text_before: &text::text::Text,
        _fx: &mut editor::editor::EditorEffects<'_>,
    ) {
        let Some(client) = SyncClients::client(store, location) else {
            return;
        };
        let Some(edit) = rules::seam_edit(document.log(), base_revision, client.applied) else {
            return;
        };
        let _ = client.edits.send(Local::Edit(edit));
    }
}

pub struct DocsyncHook {
    pub channels: Arc<DocumentChannels>,
    pub directory: Arc<ahp_wire::fs::ClientDirectory>,
}

impl documents::DocumentHook for DocsyncHook {
    fn opened(
        &self,
        _store: &mut Store,
        documents: imba::store::Id<documents::OpenDocuments>,
        _document: documents::DocumentId,
        location: Option<&editor::location::ResourceLocation>,
    ) {
        let Some(location) = location else {
            return;
        };
        if documents::is_synthetic(location) || !location.kind().is_document() {
            return;
        }
        // A document stands on a channel when it was opened from
        // the host (`DocumentChannels::open`): the channel waits for
        // this registration. A document that was only built from a
        // resource's text is registered without one, and stays a
        // text of its own.
        let Some(subscribed) = self.channels.claim(location) else {
            return;
        };
        self.channels.attach(
            documents,
            location.clone(),
            Arc::clone(&subscribed.server),
            BaseRevision::Current,
            Some(subscribed),
        );
    }

    fn relocated(
        &self,
        store: &mut Store,
        _documents: imba::store::Id<documents::OpenDocuments>,
        _document: documents::DocumentId,
        from: &editor::location::ResourceLocation,
    ) {
        self.release(store, from);
    }

    fn stored(
        &self,
        store: &mut Store,
        documents: imba::store::Id<documents::OpenDocuments>,
        _document: documents::DocumentId,
        location: &editor::location::ResourceLocation,
    ) {
        // A document that stands on no channel was stored to a
        // resource: a scratch saved as a file, a document saved under
        // another name. It is the document of that resource now, so
        // the host is asked for one, and this text stands on it. The
        // host reads what was just written; the edits made since are
        // the client's own.
        if SyncClients::known(store, location)
            || documents::is_synthetic(location)
            || !location.kind().is_document()
        {
            return;
        }
        let Some(client) = ahp_wire::fs::client_of(&self.directory, location) else {
            return;
        };
        self.channels.attach(
            documents,
            location.clone(),
            client.documents,
            BaseRevision::LastSave,
            None,
        );
    }

    fn closing(
        &self,
        store: &mut Store,
        _documents: imba::store::Id<documents::OpenDocuments>,
        _document: documents::DocumentId,
        location: Option<&editor::location::ResourceLocation>,
        _doc: &editor::document::Document,
    ) {
        // The row leaves the collection right after this hook — no
        // flag writes back into it.
        if let Some(location) = location {
            self.release(store, location);
        }
    }
}

impl DocsyncHook {
    /// The document at `location` leaves its channel: the life is
    /// told to stop, and an open of the location waits until it has
    /// unsubscribed.
    fn release(&self, store: &mut Store, location: &ResourceLocation) {
        if SyncClients::known(store, location) {
            self.channels.draining(location);
        }
        SyncClients::detach(store, location);
        self.channels.forget_store(location);
    }
}
