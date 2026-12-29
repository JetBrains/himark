// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use imba::store::Store;

/// How many times its authored size the interface is drawn at, for
/// every window of the app: a store resident a shell reads at its
/// boundary. A shell paints at its surface's pixels per point times
/// the zoom and gives the window its host size divided by the zoom,
/// so layout sees a zoom as a resize and nothing below the shell
/// knows of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterfaceZoom(pub f32);

impl Default for InterfaceZoom {
    fn default() -> Self {
        Self(1.0)
    }
}

impl InterfaceZoom {
    pub fn of(store: &Store) -> InterfaceZoom {
        store.get::<InterfaceZoom>().copied().unwrap_or_default()
    }
}
