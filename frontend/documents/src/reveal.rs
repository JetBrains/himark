// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The door to the file manager of the system: Finder on macOS. The
//! shell that can show a file seats the door. Without the door, no
//! face offers the command.

use std::path::PathBuf;
use std::sync::Arc;

use editor::location::ResourceLocation;
use imba::store::Store;

/// The name of the command, in the words of the platform.
pub const LABEL: &str = match cfg!(target_os = "macos") {
    true => "Reveal in Finder",
    false => "Show in File Manager",
};

#[derive(Clone)]
pub struct FileManager {
    /// The path of a location on this machine. A location of another
    /// host has none.
    resolve: Arc<dyn Fn(&Store, &ResourceLocation) -> Option<PathBuf> + Send + Sync>,
    show: Arc<dyn Fn(PathBuf) + Send + Sync>,
}

impl FileManager {
    pub fn new(
        resolve: Arc<dyn Fn(&Store, &ResourceLocation) -> Option<PathBuf> + Send + Sync>,
        show: Arc<dyn Fn(PathBuf) + Send + Sync>,
    ) -> Self {
        Self { resolve, show }
    }

    fn path(store: &Store, location: &ResourceLocation) -> Option<(Self, PathBuf)> {
        let door = store
            .get::<FileManager>()
            .filter(|_| !location.is_synthetic())?
            .clone();
        let path = (door.resolve)(store, location)?;
        Some((door, path))
    }

    /// True when the door stands and `location` is on this machine.
    pub fn offers(store: &Store, location: &ResourceLocation) -> bool {
        Self::path(store, location).is_some()
    }

    /// Shows `location` in the file manager. Answers whether it did.
    pub fn reveal(store: &Store, location: &ResourceLocation) -> bool {
        Self::path(store, location)
            .map(|(door, path)| (door.show)(path))
            .is_some()
    }
}

/// The editor's command: show the file of the focused document.
pub struct RevealDocument;

impl crate::dynamic::DocumentCommand for RevealDocument {
    fn id(&self) -> &'static str {
        "file.reveal"
    }

    fn name(&self) -> String {
        LABEL.to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _documents: imba::store::Id<crate::OpenDocuments>,
        _document_id: crate::DocumentId,
        _document: &mut editor::document::Document,
        _editor: editor::editor::EditorId,
        location: &ResourceLocation,
        _payload: Option<Box<dyn std::any::Any + Send + Sync>>,
        _fx: &mut editor::editor::EditorEffects<'_>,
    ) {
        FileManager::reveal(store, location);
    }
}
