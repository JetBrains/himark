// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The Documents extension (docs/ahp/ahp-documents.md) served by the
//! client itself, for a host that does not serve it: the same
//! channels, built on what every host has — reading, writing and
//! watching a resource. The client is then the party that orders a
//! document's operations, so it runs the host's own document
//! (`himark_ahp_ext_types::mirror`): a watch event reads the resource
//! again and the difference goes out as one `document/applied`.
//!
//! Whoever holds a document cannot tell which side serves it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ahp_types::actions::{ActionEnvelope, ActionOrigin, StateAction};
use himark_ahp_ext_types::documents::{
    DocumentApplied, DocumentRow, DocumentState, DocumentsState, OpenDocumentResult,
    DOCUMENT_APPLIED,
};

use crate::channels::{ChannelState, ConnectionEvent, ConnectionEvents, ConnectionId, ServerSeq};
use himark_ahp_ext_types::mirror::{mint, Document};

use crate::client::{
    ChannelUri, ClientFuture, DocumentsClient, DocumentsNews, ResourceClient, ResourceUri,
    WatchEvent, WatchHandle,
};

/// The channels of the documents that the client serves. Never on
/// the wire: the host has no such channel.
pub const CHANNEL_PREFIX: &str = "client-document:/";

/// How long a document waits before it asks again for a watch that
/// the host could not give.
const WATCH_BACKOFF: std::time::Duration = std::time::Duration::from_secs(3);

struct ServedDocument {
    /// The mirrored resource; `None` for a document opened from text.
    uri: Option<ResourceUri>,
    document: Document,
    /// What the resource read when the document last agreed with it.
    disk: Option<String>,
    /// The operations that the subscriber has not polled yet.
    applied: Vec<DocumentApplied>,
    wake: Arc<tokio::sync::Notify>,
    /// Ends the task that follows the resource.
    stop: Arc<tokio::sync::Notify>,
    /// The loop that subscribed the channel, and the number of the
    /// last operation told to it.
    follower: Option<ConnectionEvents>,
    server_seq: u64,
}

impl ServedDocument {
    /// Tell the subscriber an operation that the document applied.
    fn tell(&mut self, channel: &str, action: DocumentApplied, origin: Option<ActionOrigin>) {
        if let Some(follower) = &self.follower {
            self.server_seq += 1;
            follower.send(ConnectionEvent::Envelope(ActionEnvelope {
                channel: channel.to_owned(),
                action: wire_action(&action),
                server_seq: self.server_seq,
                origin,
                rejection_reason: None,
            }));
        }
        self.applied.push(action);
        self.wake.notify_waiters();
    }

    fn state(&self) -> DocumentState {
        DocumentState {
            uri: self.uri.as_ref().map(|uri| uri.as_str().to_owned()),
            text: himark_ahp_ext_types::text::materialize(self.document.text()),
            version: self.document.version(),
        }
    }
}

/// A document operation as an action of the protocol.
pub fn wire_action(action: &DocumentApplied) -> StateAction {
    let mut value = serde_json::to_value(action).expect("an action serializes");
    value["type"] = serde_json::Value::String(DOCUMENT_APPLIED.to_owned());
    StateAction::Unknown(value)
}

/// The document operation that an action of the protocol carries.
pub fn document_action(action: &StateAction) -> Option<DocumentApplied> {
    match action {
        StateAction::Unknown(value) if value["type"] == DOCUMENT_APPLIED => {
            serde_json::from_value(value.clone()).ok()
        }
        _ => None,
    }
}

#[derive(Default)]
struct ServedDocuments {
    minted: u64,
    documents: HashMap<String, ServedDocument>,
    /// The channel of each mirrored resource: one resource, one
    /// document.
    channels: HashMap<ResourceUri, String>,
    news: Vec<DocumentsNews>,
}

impl ServedDocuments {
    fn value(&self, life: &str) -> DocumentsState {
        let mut rows: Vec<(u64, DocumentRow)> = self
            .documents
            .iter()
            .map(|(channel, entry)| {
                (
                    channel[CHANNEL_PREFIX.len()..].parse().unwrap_or(u64::MAX),
                    DocumentRow {
                        document: channel.clone(),
                        uri: entry.uri.as_ref().map(|uri| uri.as_str().to_owned()),
                    },
                )
            })
            .collect();
        rows.sort_by_key(|(seq, _)| *seq);
        DocumentsState {
            host: life.to_owned(),
            documents: rows.into_iter().map(|(_, row)| row).collect(),
        }
    }
}

/// The documents that a client serves over the resources of one host.
pub struct ResourceDocuments {
    /// Names this collection, as a host names one life of its process.
    life: String,
    runtime: tokio::runtime::Handle,
    state: Mutex<ServedDocuments>,
    news: tokio::sync::Notify,
}

impl ResourceDocuments {
    pub fn new(runtime: tokio::runtime::Handle, life: String) -> Arc<Self> {
        Arc::new(Self {
            life,
            runtime,
            state: Mutex::new(ServedDocuments::default()),
            news: tokio::sync::Notify::new(),
        })
    }

    /// The documents as a client of their own, over `resources`.
    pub fn over(
        self: &Arc<Self>,
        resources: Arc<dyn ResourceClient>,
    ) -> Arc<dyn DocumentsClient> {
        Arc::new(ResourceDocumentsClient {
            documents: Arc::clone(self),
            resources,
        })
    }

    pub fn serves(channel: &ChannelUri) -> bool {
        channel.as_str().starts_with(CHANNEL_PREFIX)
    }

    fn update<R>(&self, mutate: impl FnOnce(&mut ServedDocuments) -> R) -> R {
        mutate(&mut self.state.lock().expect("the client's documents"))
    }

    fn announce(&self, state: &mut ServedDocuments) {
        state.news.push(DocumentsNews::Value(state.value(&self.life)));
        self.news.notify_waiters();
    }

    pub async fn open_document(
        self: Arc<Self>,
        resources: Arc<dyn ResourceClient>,
        uri: Option<ResourceUri>,
        text: Option<String>,
    ) -> Result<OpenDocumentResult, String> {
        let opened = |state: &ServedDocuments, channel: &str| {
            state.documents.get(channel).map(|entry| OpenDocumentResult {
                document: channel.to_owned(),
                version: entry.document.version(),
            })
        };
        let mut watched = None;
        let text = match (&uri, text) {
            (Some(_), Some(_)) => return Err("openDocument: both uri and text".to_owned()),
            (Some(uri), None) => {
                let known = self.update(|state| {
                    let channel = state.channels.get(uri)?;
                    opened(state, channel)
                });
                if let Some(known) = known {
                    return Ok(known);
                }
                // Watch first, read second: a change between the two
                // is then an event, never a text nobody heard of.
                watched = watch(&resources, uri).await;
                match resources.resource_read(uri.clone()).await {
                    Some(text) => text,
                    None => {
                        if let Some((watch, _)) = watched {
                            resources.resource_unwatch(watch).await;
                        }
                        return Err(format!("openDocument: cannot read {}", uri.as_str()));
                    }
                }
            }
            (None, text) => text.unwrap_or_default(),
        };
        let (result, follow) = self.update(|state| {
            // Two opens of one resource raced through the read: the
            // first one made the document.
            if let Some(known) = uri
                .as_ref()
                .and_then(|uri| state.channels.get(uri))
                .and_then(|channel| opened(state, channel))
            {
                return (known, None);
            }
            state.minted += 1;
            let channel = format!("{CHANNEL_PREFIX}{}", state.minted);
            let document = Document::open(&text, mint(state.minted));
            let version = document.version();
            let stop = Arc::new(tokio::sync::Notify::new());
            state.documents.insert(
                channel.clone(),
                ServedDocument {
                    uri: uri.clone(),
                    document,
                    disk: uri.as_ref().map(|_| text.clone()),
                    applied: Vec::new(),
                    wake: Arc::new(tokio::sync::Notify::new()),
                    stop: Arc::clone(&stop),
                    follower: None,
                    server_seq: 0,
                },
            );
            if let Some(uri) = &uri {
                state.channels.insert(uri.clone(), channel.clone());
            }
            self.announce(state);
            let follow = uri.clone().map(|uri| (channel.clone(), uri, stop));
            (
                OpenDocumentResult {
                    document: channel,
                    version,
                },
                follow,
            )
        });
        match follow {
            Some((channel, uri, stop)) => {
                self.runtime.spawn(Arc::clone(&self).follow(
                    resources,
                    channel,
                    uri,
                    stop,
                    watched,
                ));
            }
            // The other open of this resource made the document, and
            // its watch stands.
            None => {
                if let Some((watch, _)) = watched {
                    resources.resource_unwatch(watch).await;
                }
            }
        }
        Ok(result)
    }

    /// The life of a mirror: read the resource again on every event
    /// of its watch. A watch dies with the connection it was made
    /// on; the next one is asked for, and the resource is read once
    /// more for what changed while nothing watched.
    async fn follow(
        self: Arc<Self>,
        resources: Arc<dyn ResourceClient>,
        channel: String,
        uri: ResourceUri,
        stop: Arc<tokio::sync::Notify>,
        mut watched: Option<Watched>,
    ) {
        loop {
            let (watch, mut heard) = match watched.take() {
                Some(watched) => watched,
                None => {
                    let asked = tokio::select! {
                        () = stop.notified() => return,
                        asked = watch(&resources, &uri) => asked,
                    };
                    let Some(watched) = asked else {
                        tokio::select! {
                            () = stop.notified() => return,
                            () = tokio::time::sleep(WATCH_BACKOFF) => continue,
                        }
                    };
                    self.reload(&resources, &channel, &uri).await;
                    watched
                }
            };
            loop {
                tokio::select! {
                    () = stop.notified() => {
                        resources.resource_unwatch(watch).await;
                        return;
                    }
                    event = heard.recv() => match event {
                        Some(WatchEvent::Changed) => {
                            self.reload(&resources, &channel, &uri).await;
                        }
                        Some(WatchEvent::Died) | None => break,
                    },
                }
            }
        }
    }

    async fn reload(&self, resources: &Arc<dyn ResourceClient>, channel: &str, uri: &ResourceUri) {
        // Gone or unreadable: the document keeps its text.
        let Some(fetched) = resources.resource_read(uri.clone()).await else {
            return;
        };
        self.update(|state| {
            let seq = &mut state.minted;
            let Some(entry) = state.documents.get_mut(channel) else {
                return;
            };
            let action = entry.document.reload(&mut entry.disk, fetched, || {
                *seq += 1;
                mint(*seq)
            });
            if let Some(action) = action {
                entry.tell(channel, action, None);
            }
        });
    }

    /// Subscribe a loop to the channel: it hears the state, and after
    /// it every operation that the document applies.
    pub fn follow_document(&self, channel: &str, events: ConnectionEvents) -> Result<(), String> {
        self.update(|state| {
            let entry = state
                .documents
                .get_mut(channel)
                .ok_or_else(|| format!("no channel {channel}"))?;
            events.send(ConnectionEvent::Subscribed {
                connection: ConnectionId::default(),
                channel: channel.to_owned(),
                state: ChannelState::Extension(
                    serde_json::to_value(entry.state()).expect("a state serializes"),
                ),
                server_seq: ServerSeq(entry.server_seq),
            });
            entry.follower = Some(events);
            Ok(())
        })
    }

    /// The ordering authority, for a dispatch of the loop: the
    /// operation is applied and told back with its origin, or
    /// discarded with no answer (§3.3).
    pub fn send_document(&self, channel: &str, origin: ActionOrigin, action: &StateAction) {
        let Some(action) = document_action(action) else {
            return;
        };
        self.update(|state| {
            let Some(entry) = state.documents.get_mut(channel) else {
                return;
            };
            if entry.document.dispatch(&action) {
                entry.tell(channel, action, Some(origin));
            }
        });
    }

    pub fn subscribe_document(&self, channel: &ChannelUri) -> Result<DocumentState, String> {
        self.update(|state| {
            let entry = state
                .documents
                .get(channel.as_str())
                .ok_or_else(|| format!("no channel {}", channel.as_str()))?;
            Ok(entry.state())
        })
    }

    pub async fn poll_document(self: Arc<Self>, channel: ChannelUri) -> Vec<DocumentApplied> {
        loop {
            let Some(wake) = self.update(|state| {
                state
                    .documents
                    .get(channel.as_str())
                    .map(|entry| Arc::clone(&entry.wake))
            }) else {
                // A disposed document says nothing more.
                return std::future::pending().await;
            };
            let woken = wake.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let applied = self.update(|state| {
                state
                    .documents
                    .get_mut(channel.as_str())
                    .map(|entry| std::mem::take(&mut entry.applied))
                    .unwrap_or_default()
            });
            if !applied.is_empty() {
                return applied;
            }
            woken.await;
        }
    }

    /// The ordering authority: an operation whose base is the
    /// document's version is applied and told to the subscriber —
    /// its sender included, that is how it learns the outcome; any
    /// other is discarded (§3.3).
    pub fn dispatch_document(&self, channel: &ChannelUri, action: DocumentApplied) {
        self.update(|state| {
            let Some(entry) = state.documents.get_mut(channel.as_str()) else {
                return;
            };
            if entry.document.dispatch(&action) {
                entry.tell(channel.as_str(), action, None);
            }
        });
    }

    pub async fn store_document(
        self: Arc<Self>,
        resources: Arc<dyn ResourceClient>,
        channel: ChannelUri,
        uri: ResourceUri,
    ) -> Result<(), String> {
        // The resource agrees with the document from the moment of
        // the write: said before it, so that the watch event of this
        // very write finds nothing to reload.
        let (text, before) = self.update(|state| {
            let entry = state
                .documents
                .get_mut(channel.as_str())
                .ok_or_else(|| format!("no channel {}", channel.as_str()))?;
            let text = himark_ahp_ext_types::text::materialize(entry.document.text());
            let mirrored = entry.uri.as_ref() == Some(&uri);
            let before = mirrored.then(|| entry.disk.replace(text.clone()));
            Ok::<_, String>((text, before))
        })?;
        if resources.resource_write(uri.clone(), text.clone()).await {
            return Ok(());
        }
        if let Some(before) = before {
            self.update(|state| {
                if let Some(entry) = state.documents.get_mut(channel.as_str()) {
                    if entry.disk.as_ref() == Some(&text) {
                        entry.disk = before;
                    }
                }
            });
        }
        Err(format!("storeDocument: cannot write {}", uri.as_str()))
    }

    /// The one subscriber left: the document is disposed.
    pub fn unsubscribe_document(&self, channel: &ChannelUri) {
        self.update(|state| {
            let Some(entry) = state.documents.remove(channel.as_str()) else {
                return;
            };
            entry.stop.notify_one();
            entry.wake.notify_waiters();
            if let Some(uri) = &entry.uri {
                state.channels.remove(uri);
            }
            self.announce(state);
        });
    }

    pub fn subscribe_documents(&self) -> DocumentsState {
        self.update(|state| state.value(&self.life))
    }

    pub async fn poll_documents(self: Arc<Self>) -> Vec<DocumentsNews> {
        loop {
            let woken = self.news.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let news = self.update(|state| std::mem::take(&mut state.news));
            if !news.is_empty() {
                return news;
            }
            woken.await;
        }
    }
}

/// A watch that stands, and what it reports.
type Watched = (
    WatchHandle,
    tokio::sync::mpsc::UnboundedReceiver<WatchEvent>,
);

async fn watch(resources: &Arc<dyn ResourceClient>, uri: &ResourceUri) -> Option<Watched> {
    let (events, heard) = tokio::sync::mpsc::unbounded_channel();
    let watch = resources
        .resource_watch(
            uri.clone(),
            Arc::new(move |event| {
                let _ = events.send(event);
            }),
        )
        .await?;
    Some((watch, heard))
}

struct ResourceDocumentsClient {
    documents: Arc<ResourceDocuments>,
    resources: Arc<dyn ResourceClient>,
}

impl DocumentsClient for ResourceDocumentsClient {
    fn open_document(
        &self,
        uri: Option<ResourceUri>,
        text: Option<String>,
    ) -> ClientFuture<Result<OpenDocumentResult, String>> {
        Box::pin(Arc::clone(&self.documents).open_document(
            Arc::clone(&self.resources),
            uri,
            text,
        ))
    }

    fn subscribe_document(&self, channel: ChannelUri) -> ClientFuture<Result<DocumentState, String>> {
        Box::pin(std::future::ready(
            self.documents.subscribe_document(&channel),
        ))
    }

    fn poll_document(&self, channel: ChannelUri) -> ClientFuture<Vec<DocumentApplied>> {
        Box::pin(Arc::clone(&self.documents).poll_document(channel))
    }

    fn subscribe_documents(&self) -> ClientFuture<Result<DocumentsState, String>> {
        Box::pin(std::future::ready(Ok(self.documents.subscribe_documents())))
    }

    fn poll_documents(&self) -> ClientFuture<Vec<DocumentsNews>> {
        Box::pin(Arc::clone(&self.documents).poll_documents())
    }

    fn dispatch_document(&self, channel: &ChannelUri, action: DocumentApplied) -> ClientFuture<()> {
        self.documents.dispatch_document(channel, action);
        Box::pin(std::future::ready(()))
    }

    fn store_document(
        &self,
        channel: ChannelUri,
        uri: ResourceUri,
    ) -> ClientFuture<Result<(), String>> {
        Box::pin(Arc::clone(&self.documents).store_document(
            Arc::clone(&self.resources),
            channel,
            uri,
        ))
    }

    fn unsubscribe_document(&self, channel: &ChannelUri) -> ClientFuture<()> {
        self.documents.unsubscribe_document(channel);
        Box::pin(std::future::ready(()))
    }
}
