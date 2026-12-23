// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use imba::effect::Effect;
use imba::store::Store;

use editor::location::ResourceLocation;

/// The watch capability's doors — the flag is a `Registry` field.
pub struct Watching;

impl Watching {
    pub fn install(store: &mut Store) {
        crate::Registry::update(store, |registry| registry.watching = true);
    }

    pub fn installed(store: &Store) -> bool {
        crate::Registry::of(store).is_some_and(|registry| registry.watching)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Subscription(pub u64);

pub struct SubscribeEffect {
    pub location: ResourceLocation,
}

impl std::fmt::Display for SubscribeEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "subscribe watch /{}", self.location.path().join("/"))
    }
}

impl Effect for SubscribeEffect {
    type Result = Option<Subscription>;
}

pub struct UnsubscribeEffect {
    pub subscription: Subscription,
}

impl std::fmt::Display for UnsubscribeEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "unsubscribe watch {:?}", self.subscription)
    }
}

impl Effect for UnsubscribeEffect {
    type Result = ();
}

pub struct FilesChanged(pub std::sync::Arc<std::collections::HashSet<Subscription>>);

/// The DIED twin: these watches ended with their connection. An
/// owner that still shows the folder re-opens it — list and watch
/// again, the same road a fresh expand takes.
pub struct WatchesDied(pub std::sync::Arc<std::collections::HashSet<Subscription>>);

pub struct FileChanged {
    pub subscription: Subscription,
}
