// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use editor::location::ResourceLocation;

use crate::client::{Client, HostId, ResourceClient, WatchHandle};

const SUBSCRIPTION_BASE: u64 = 1 << 48;

pub struct ClientDirectory {
    clients: Mutex<HashMap<HostId, Client>>,

    local: Mutex<Option<HostId>>,
    watches: Mutex<HashMap<u64, (Arc<dyn ResourceClient>, WatchHandle)>>,
    next: AtomicU64,

    deliver: Arc<dyn Fn(u64) + Send + Sync>,

    /// A watch DIED with its connection — the entry is already
    /// dropped (nothing tracks a watch past its life); the owner
    /// re-opens if it still cares.
    deliver_died: Arc<dyn Fn(u64) + Send + Sync>,
}

impl ClientDirectory {
    pub fn new(
        deliver: Arc<dyn Fn(u64) + Send + Sync>,
        deliver_died: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Self {
        Self {
            clients: Mutex::new(HashMap::new()),
            local: Mutex::new(None),
            watches: Mutex::new(HashMap::new()),
            next: AtomicU64::new(SUBSCRIPTION_BASE),
            deliver,
            deliver_died,
        }
    }

    /// The wire said a watch's stream ended: forget the entry and
    /// tell the owner. An id already released (the owner
    /// unsubscribed first) reports nothing.
    pub fn watch_died(&self, id: u64) {
        let known = self
            .watches
            .lock()
            .expect("watch table")
            .remove(&id)
            .is_some();
        if known {
            (self.deliver_died)(id);
        }
    }

    pub fn set_local(&self, server: HostId) {
        *self.local.lock().expect("client directory") = Some(server);
    }

    pub(crate) fn local_client(&self) -> Option<Client> {
        let server = (*self.local.lock().expect("client directory"))?;
        self.client(server)
    }

    pub fn record(&self, server: HostId, client: Client) {
        self.clients
            .lock()
            .expect("client directory")
            .insert(server, client);
    }

    pub fn client(&self, server: HostId) -> Option<Client> {
        self.clients
            .lock()
            .expect("client directory")
            .get(&server)
            .cloned()
    }

    pub fn adopt_watch(&self, client: Arc<dyn ResourceClient>, handle: WatchHandle) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.watches
            .lock()
            .expect("watch table")
            .insert(id, (client, handle));
        id
    }

    pub fn release_watch(
        &self,
        subscription: u64,
    ) -> Option<(Arc<dyn ResourceClient>, WatchHandle)> {
        self.watches
            .lock()
            .expect("watch table")
            .remove(&subscription)
    }

    pub fn deliver(&self) -> Arc<dyn Fn(u64) + Send + Sync> {
        Arc::clone(&self.deliver)
    }
}

const LOCAL_AUTHORITY: &str = "local";

/// The client of the host that serves an authority.
pub fn client_of_authority(
    directory: &ClientDirectory,
    authority: &str,
) -> Option<crate::client::Client> {
    if crate::client::scoped(authority) {
        return directory.client(crate::client::parse(authority)?);
    }
    if authority == LOCAL_AUTHORITY {
        return directory.local_client();
    }
    None
}

pub fn client_of(
    directory: &ClientDirectory,
    location: &ResourceLocation,
) -> Option<crate::client::Client> {
    client_of_authority(directory, location.authority().as_str())
}

/// Whether the location names a file that a host keeps as a document:
/// such a location is opened (`openDocument`), any other is read.
pub fn opens_as_document(location: &ResourceLocation) -> bool {
    served(location) && location.kind().is_document()
}

pub fn served(location: &ResourceLocation) -> bool {
    let authority = location.authority().as_str();
    crate::client::scoped(authority) || authority == LOCAL_AUTHORITY
}
