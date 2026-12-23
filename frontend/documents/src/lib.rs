// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use editor::document::Document;
use imba::store::Store;

pub mod diff_views;
pub mod diffs;
pub mod dynamic;
pub mod entity_view;
pub mod lanes;
pub mod lifecycle;
pub mod read;
pub mod reveal;
pub mod save;
pub mod scroll_stripes;
pub mod sync;
pub mod text_ext;
pub mod watch;

/// Read the text of a resource. Whoever builds a document from it
/// has a text of their own: it is not the document of the resource,
/// and does not follow it. To have that document, open it
/// (`OpenDocumentEffect`).
pub struct FetchDocumentEffect {
    pub location: editor::location::ResourceLocation,
}

/// Open the document of a resource: ask its host for it
/// (docs/ahp/ahp-documents.md). The document that is then registered
/// at the location stands on the host's channel — it follows the
/// resource and is stored through the host.
pub struct OpenDocumentEffect {
    pub location: editor::location::ResourceLocation,
}

impl std::fmt::Display for OpenDocumentEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "open document /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for OpenDocumentEffect {
    type Result = Result<OpenedDocumentText, String>;
}

/// The host's text of an opened document: a rope, built where the
/// answer arrived. Whoever takes it builds the document from this
/// very rope — no thread makes it a second time.
pub struct OpenedDocumentText {
    pub text: text::text::Text,

    /// Keeps the host's channel until the document is registered at
    /// the location; registering takes it over. Drop it after the
    /// registration — or instead of it, and the channel is released.
    /// `None`: a document already stands at the location, and
    /// whoever registers will find it there.
    pub channel: Option<ChannelGuard>,
}

pub type ChannelGuard = std::sync::Arc<dyn std::any::Any + Send + Sync>;

impl std::fmt::Display for FetchDocumentEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "fetch document /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for FetchDocumentEffect {
    type Result = Option<String>;
}

pub struct FetchResourceBytesEffect {
    pub origin: editor::location::ResourceLocation,

    pub reference: String,
}

impl std::fmt::Display for FetchResourceBytesEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "fetch resource {}", self.reference)
    }
}

impl imba::effect::Effect for FetchResourceBytesEffect {
    type Result = Option<Vec<u8>>;
}

/// Build a Document from fetched text, off the UI thread — the base
/// chain's second leg (BaseFetched -> BaseBuilt).
pub struct BuildDocumentEffect {
    pub location: editor::location::ResourceLocation,
    pub text: String,
}

impl std::fmt::Display for BuildDocumentEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "build document /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for BuildDocumentEffect {
    type Result = BuiltDocument;
}

#[derive(Clone)]
pub struct BuiltDocument {
    pub document: Document,
}

#[derive(Clone, Default)]
pub struct ScratchMint(u64);

impl ScratchMint {
    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

pub fn next_scratch_location(
    store: &mut Store,
    scratch_names: imba::store::Id<ScratchMint>,
) -> editor::location::ResourceLocation {
    let mut minted = 0;
    store.update_entity(scratch_names, |mint: &mut ScratchMint| {
        mint.0 += 1;
        minted = mint.0;
    });
    let name = match minted {
        1 => "scratch".to_owned(),
        n => format!("scratch {n}"),
    };
    editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("scratch"),
        vec![name],
    )
}

pub fn is_scratch(location: &editor::location::ResourceLocation) -> bool {
    location.authority().as_str() == "scratch"
}

pub fn is_synthetic(location: &editor::location::ResourceLocation) -> bool {
    location.is_synthetic()
}

impl OpenDocuments {
    pub fn set_location(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        location: editor::location::ResourceLocation,
    ) {
        let mut left = None;
        Self::write(store, documents, |documents| {
            let Some(entity) = documents.entries.get(&document) else {
                return;
            };
            let mut entity = entity.clone();
            if let Some(old) = &entity.location {
                documents.by_location.remove_mut(old);
            }
            left = entity.location.clone();
            documents.by_location.insert_mut(location.clone(), document);
            entity.location = Some(location);
            documents.entries.insert_mut(document, entity);
            documents.note_write(document);
            documents.read.count();
        });
        if let Some(left) = left {
            for hook in Self::hooks(store, documents) {
                hook.relocated(store, documents, document, &left);
            }
        }
    }

    /// The store of `document` landed: its text at `revision` is the
    /// text of its location.
    pub fn stored(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        revision: u64,
    ) {
        Self::mark_saved(store, documents, document, revision);
        let Some(location) = Self::location(store, documents, document) else {
            return;
        };
        for hook in Self::hooks(store, documents) {
            hook.stored(store, documents, document, &location);
        }
    }
}

/// What the documents collection answers to, behind its `At` address
/// (docs/entities.md law 5): the editor road plus every
/// document-addressed landing. The variants carry the collection's
/// PRIVATE keys (`DocumentId`); the table never sees them.
#[derive(Clone)]
pub enum DocumentsCommand {
    Editor(DocumentId, editor::editor_view::EditorCommand),

    /// A command for a STORE-HELD diff view, routed by the
    /// collection and the view id — the dressing's own road
    /// (docs/model-view.md step 1): marks-job landings and resyncs
    /// reach the view with no panel involved.
    DiffView(
        crate::diffs::DiffViewId,
        Box<editor::unified_diff::UnifiedDiffCommand>,
    ),

    BaseLocated {
        document: DocumentId,
        base: Option<editor::location::ResourceLocation>,
    },

    BaseFetched {
        document: DocumentId,
        base: editor::location::ResourceLocation,
        text: Option<String>,
    },

    BaseBuilt {
        document: DocumentId,
        base: editor::location::ResourceLocation,
        built: Document,
    },

    /// A Save All store came home for one document.
    Stored {
        document: DocumentId,
        revision: u64,
        stored: bool,
    },

    /// A normalize lane came home: the minimal diff for a tracked
    /// pair, stamped with its collection at launch.
    Normalized {
        diff: editor::diff::DiffId,
        operation: operation::operation::Operation,
        markup: editor::markup::Markup,
        changed: Vec<std::ops::Range<u32>>,
        base_revision: u64,
        target_revision: u64,
    },
}

// The leaf labels are grepped in reconcile traces — keep them stable.
impl std::fmt::Display for DocumentsCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DocumentsCommand::Editor(_, command) => command.fmt(out),
            DocumentsCommand::DiffView(_, command) => command.fmt(out),
            DocumentsCommand::BaseLocated { .. } => out.write_str("base located"),
            DocumentsCommand::BaseFetched { .. } => out.write_str("base fetched"),
            DocumentsCommand::BaseBuilt { .. } => out.write_str("base built"),
            DocumentsCommand::Stored { .. } => out.write_str("document stored"),
            DocumentsCommand::Normalized { .. } => out.write_str("diff normalized"),
        }
    }
}

/// The one command road (docs/entities.md law 5): the router leases
/// the row and hands it effects already scoped to `DocumentsCommand`
/// — every push and every nested scope lands back at this collection
/// without naming the application's command type.
impl imba::store::Entity for OpenDocuments {
    type Command = DocumentsCommand;

    fn perform(
        &mut self,
        id: imba::store::Id<Self>,
        command: DocumentsCommand,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::effect::Effects<'_, DocumentsCommand>,
    ) {
        let before = self.readable_writes();
        self.perform_row(id, command, store, ui, fx);
        self.count_since(store, before);
    }

    fn destroy(&mut self, _store: &mut Store) {
        // The records are the collection's PRIVATE schema, not table
        // entities — nothing to retract; watches and editors die with
        // the drop.
    }
}

impl OpenDocuments {
    fn perform_row(
        &mut self,
        id: imba::store::Id<Self>,
        command: DocumentsCommand,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::effect::Effects<'_, DocumentsCommand>,
    ) {
        // The arms that reach a PLUGIN BOUNDARY (editor performs,
        // markup destroys, enricher installs — code that legitimately
        // opens and releases SIBLINGS in this collection) give the row
        // BACK for the duration and pick up the fresh state after; the
        // lease marker guards only the collection's own bookkeeping.
        macro_rules! with_row_home {
            ($body:expr) => {{
                store.unlease(id, std::mem::take(self));
                let out = $body;
                *self = store.lease(id).unwrap_or_default();
                out
            }};
        }
        match command {
            DocumentsCommand::Editor(document, command) => {
                if self.contains_id(document) {
                    with_row_home!(fx.scope(
                        move |command| DocumentsCommand::Editor(document, command),
                        |fx| crate::lifecycle::deliver(store, id, ui, document, command, fx),
                    ));
                }
            }
            DocumentsCommand::DiffView(view, command) => {
                with_row_home!(crate::diff_views::perform_diff_view(
                    store, id, ui, view, *command, fx
                ));
            }
            DocumentsCommand::BaseLocated { document, base } => {
                with_row_home!(crate::diffs::land_base_located(
                    store, id, ui, document, base, fx
                ));
            }
            DocumentsCommand::BaseFetched {
                document,
                base,
                text,
            } => {
                let Some(text) = text else {
                    return;
                };
                if !self.contains_id(document) {
                    return;
                }
                let _ = fx.push(
                    imba::effect::AnyEffect::new(BuildDocumentEffect {
                        location: base.clone(),
                        text,
                    })
                    .map(move |built| DocumentsCommand::BaseBuilt {
                        document,
                        base,
                        built: built.document,
                    }),
                );
            }
            DocumentsCommand::BaseBuilt {
                document,
                base,
                built,
            } => {
                with_row_home!(crate::diffs::land_base_built(
                    store, id, ui, document, base, built, fx
                ));
            }
            DocumentsCommand::Stored {
                document,
                revision,
                stored,
            } => match stored {
                // The `stored` hooks are a plugin boundary.
                true => with_row_home!(Self::stored(store, id, document, revision)),
                false => eprintln!("[documents] store failed for an open document"),
            },
            DocumentsCommand::Normalized {
                diff,
                operation,
                markup,
                changed,
                base_revision,
                target_revision,
            } => {
                let landed_at = crate::diffs::probe().then(std::time::Instant::now);
                if self.land_normalized_row(diff, operation, base_revision, target_revision) {
                    if let Some(started) = landed_at {
                        eprintln!("[diffs] land_normalized_row: {:?}", started.elapsed());
                    }
                    if let Some(handle) = self.diff_handle_row(diff) {
                        let document = handle.target;
                        let started = crate::diffs::probe().then(std::time::Instant::now);
                        // The markup swap destroys replaced inlays —
                        // a plugin boundary.
                        with_row_home!(fx.scope(
                            move |command| DocumentsCommand::Editor(document, command),
                            |fx| {
                                crate::diffs::land_diff_markup(
                                    store,
                                    id,
                                    ui,
                                    diff,
                                    markup,
                                    changed,
                                    target_revision,
                                    fx,
                                )
                            },
                        ));
                        if let Some(started) = started {
                            eprintln!("[diffs] land_diff_markup: {:?}", started.elapsed());
                        }
                    }
                    // No push here: every visible diff face notices the
                    // landed generation itself, on its next paint (the
                    // staleness probe in hidiff's GatheredSplit).
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DocumentId(u64);

impl DocumentId {
    #[doc(hidden)]
    pub fn raw(self) -> u64 {
        self.0
    }

    #[doc(hidden)]
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

#[derive(Clone)]
pub struct OpenDocument {
    pub(crate) document: Document,

    pub(crate) location: Option<editor::location::ResourceLocation>,

    pub(crate) title: String,

    pub(crate) registered: u64,

    pub(crate) last_opened: u64,

    pub(crate) saved_revision: u64,

    pub(crate) save_token: Option<imba::effect::CancellationToken>,

    pub(crate) base_requested: bool,
}

impl OpenDocument {
    pub fn name(&self) -> String {
        match &self.location {
            Some(location) => location.name().to_owned(),
            None => self.title.clone(),
        }
    }

    pub fn location(&self) -> Option<&editor::location::ResourceLocation> {
        self.location.as_ref()
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn saved_revision(&self) -> u64 {
        self.saved_revision
    }

    /// Whether edits stand that no store has landed for.
    pub fn modified(&self) -> bool {
        self.document.revision() != self.saved_revision
    }


    pub fn base_requested(&self) -> bool {
        self.base_requested
    }

    pub fn save_token(&self) -> Option<imba::effect::CancellationToken> {
        self.save_token
    }
}

/// Registration/release observers. They receive the FACTS (the
/// document's location) rather than reading the collection back by
/// id — hooks run inside the collection's own doors, where a row
/// read would be lease reentrancy (docs/entities.md law 5).
pub trait DocumentHook: Send + Sync {
    fn opened(
        &self,
        store: &mut imba::store::Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        location: Option<&editor::location::ResourceLocation>,
    );
    fn closing(
        &self,
        store: &mut imba::store::Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        location: Option<&editor::location::ResourceLocation>,
        doc: &Document,
    );

    /// The document left `from`: it is the document of another
    /// resource now (Save As), and was not stored there yet.
    fn relocated(
        &self,
        _store: &mut imba::store::Store,
        _documents: imba::store::Id<OpenDocuments>,
        _document: DocumentId,
        _from: &editor::location::ResourceLocation,
    ) {
    }

    /// The document's text was stored to its location.
    fn stored(
        &self,
        _store: &mut imba::store::Store,
        _documents: imba::store::Id<OpenDocuments>,
        _document: DocumentId,
        _location: &editor::location::ResourceLocation,
    ) {
    }
}

#[derive(Clone, Default)]
pub struct OpenDocuments {
    pub(crate) entries: rpds::HashTrieMapSync<DocumentId, OpenDocument>,

    by_location: rpds::HashTrieMapSync<editor::location::ResourceLocation, DocumentId>,


    pub(crate) diffs: crate::diffs::Diffs,

    pub(crate) pending: PendingSweeps,

    /// The listing and the count a reader goes by (`read`).
    pub(crate) read: crate::read::ReadIndex,
}

/// The batch-tail lanes' work queues: every entry write enqueues the
/// document for each lane, and a lane drains ITS queue when it runs —
/// O(touched since the last sweep), never O(all documents ever)
/// (docs/perf-issue.md). Three queues, one per lane: the lanes run at
/// different tail positions, so a shared queue drained by the first
/// would starve the rest. `theme` is the stripe lane's last-swept
/// theme — stripes derive from theme colors, so a switch re-queues
/// every document once.
#[derive(Clone)]
pub(crate) struct PendingSweeps {
    pub(crate) diff_lanes: rpds::HashTrieSetSync<DocumentId>,
    pub(crate) stripes: rpds::HashTrieSetSync<DocumentId>,
    pub(crate) dressing: rpds::HashTrieSetSync<DocumentId>,
    pub(crate) theme: Option<String>,

    /// The diff views the dressing touched this batch — written by
    /// the sweep and the id-routed landings, taken by the canvas
    /// lane (`take_dressed`), which resizes exactly these rows.
    pub(crate) dressed: Vec<crate::diffs::DiffViewId>,
}

impl Default for PendingSweeps {
    fn default() -> Self {
        Self {
            diff_lanes: rpds::HashTrieSetSync::new_sync(),
            stripes: rpds::HashTrieSetSync::new_sync(),
            dressing: rpds::HashTrieSetSync::new_sync(),
            theme: None,
            dressed: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
struct DocumentHooks {
    global: rpds::VectorSync<std::sync::Arc<dyn DocumentHook>>,

    /// Hooks WIRED to one collection — installed by the session
    /// ceremony with their sibling ids in hand (docs/entities.md
    /// law 4), retired with the collection.
    scoped: rpds::HashTrieMapSync<
        imba::store::Id<OpenDocuments>,
        rpds::VectorSync<std::sync::Arc<dyn DocumentHook>>,
    >,
}

/// The ONE closed home for this crate's registries (docs/entities.md
/// law 3): commands, hooks, the stripe-base resolver and the watch
/// capability are NAMED fields behind their modules' doors — never
/// anonymous components grabbed from the store by type.
#[derive(Clone, Default)]
pub(crate) struct Registry {
    pub(crate) commands: crate::dynamic::DocumentCommands,
    pub(crate) hooks: DocumentHooks,
    pub(crate) stripe_bases: Option<std::sync::Arc<dyn crate::diffs::StripeBaseResolver>>,
    pub(crate) watching: bool,
}

impl Registry {
    pub(crate) fn of(store: &Store) -> Option<&Registry> {
        store.get::<Registry>()
    }

    pub(crate) fn update(store: &mut Store, mutate: impl FnOnce(&mut Registry)) {
        store.update::<Registry>(mutate);
    }
}

impl OpenDocuments {
    pub fn register(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: Document,
        location: Option<editor::location::ResourceLocation>,
        title: String,
        saved_revision: u64,
    ) -> DocumentId {
        // The outside door mints the row lazily, as it always has; a
        // leased perform calls `register_row` on the row it holds.
        let mut rows = store.entity(documents).cloned().unwrap_or_default();
        let before = rows.readable_writes();
        let id = rows.register_row(store, documents, document, location, title, saved_revision);
        rows.count_since(store, before);
        store.put_entity(documents, rows);
        id
    }

    pub(crate) fn register_row(
        &mut self,
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: Document,
        location: Option<editor::location::ResourceLocation>,
        title: String,
        saved_revision: u64,
    ) -> DocumentId {
        // Monotonic and never reused — the `Id::mint` pattern.
        static MINT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = DocumentId(MINT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let stamp = Self::next_stamp(self);
        if let Some(location) = &location {
            self.by_location.insert_mut(location.clone(), id);
        }
        let hook_location = location.clone();
        self.entries.insert_mut(
            id,
            OpenDocument {
                document,
                location,
                title,
                registered: stamp,
                last_opened: stamp,
                saved_revision,
                save_token: None,
                base_requested: false,
            },
        );
        self.note_write(id);
        for hook in Self::hooks(store, documents) {
            hook.opened(store, documents, id, hook_location.as_ref());
        }
        id
    }

    pub fn install_hook(store: &mut Store, hook: std::sync::Arc<dyn DocumentHook>) {
        Registry::update(store, |registry| registry.hooks.global.push_back_mut(hook));
    }

    pub fn install_scoped_hook(
        store: &mut Store,
        scope: imba::store::Id<OpenDocuments>,
        hook: std::sync::Arc<dyn DocumentHook>,
    ) {
        Registry::update(store, |registry| {
            let mut entries = registry
                .hooks
                .scoped
                .get(&scope)
                .cloned()
                .unwrap_or_default();
            entries.push_back_mut(hook);
            registry.hooks.scoped.insert_mut(scope, entries);
        });
    }

    /// Retire everything the ceremony wired to this collection: its
    /// scoped hooks and scoped commands. The owner calls this from
    /// its `destroy` — teardown cascades by ownership (law 6).
    pub fn retire_scope(store: &mut Store, scope: imba::store::Id<OpenDocuments>) {
        Registry::update(store, |registry| {
            registry.hooks.scoped.remove_mut(&scope);
        });
        crate::dynamic::DocumentCommands::retire_scope(store, scope);
    }

    fn hooks(
        store: &Store,
        scope: imba::store::Id<OpenDocuments>,
    ) -> Vec<std::sync::Arc<dyn DocumentHook>> {
        let Some(hooks) = Registry::of(store).map(|registry| &registry.hooks) else {
            return Vec::new();
        };
        hooks
            .scoped
            .get(&scope)
            .into_iter()
            .flat_map(|entries| entries.iter())
            .chain(hooks.global.iter())
            .cloned()
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.diffs.is_empty()
    }

    pub fn contains_id(&self, document: DocumentId) -> bool {
        self.entries.contains_key(&document)
    }


    pub fn document(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        id: DocumentId,
    ) -> Option<Document> {
        Self::document_ref(store, documents, id).cloned()
    }

    pub fn document_ref(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        id: DocumentId,
    ) -> Option<&Document> {
        store.entity(documents)?.document_row(id)
    }

    /// The row forms (`*_row`): the collection speaking for itself —
    /// what a leased perform uses, where a store read of the own id
    /// would be reentrancy (docs/entities.md law 5). The `(store, id)`
    /// statics stay as the outside doors and delegate here.
    pub(crate) fn document_row(&self, id: DocumentId) -> Option<&Document> {
        self.entries.get(&id).map(|entity| &entity.document)
    }

    pub fn put_document(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        id: DocumentId,
        document: Document,
    ) {
        Self::update_entity(store, documents, id, |entity| entity.document = document);
    }

    pub(crate) fn update_row(&mut self, id: DocumentId, mutate: impl FnOnce(&mut OpenDocument)) {
        let Some(mut entity) = self.entries.get(&id).cloned() else {
            return;
        };
        mutate(&mut entity);
        self.entries.insert_mut(id, entity);
        self.note_write(id);
    }

    /// An entry write the batch-tail lanes care about: queue the
    /// document for each lane's next sweep. Every door that replaces
    /// an entry calls this — the lanes see exactly the writes, so
    /// their sweeps stay O(touched) (docs/perf-issue.md).
    pub(crate) fn note_write(&mut self, id: DocumentId) {
        self.pending.diff_lanes.insert_mut(id);
        self.pending.stripes.insert_mut(id);
        self.pending.dressing.insert_mut(id);
        self.read.note(id, self.entries.get(&id));
    }

    pub(crate) fn take_diff_lane_pending(&mut self) -> rpds::HashTrieSetSync<DocumentId> {
        std::mem::take(&mut self.pending.diff_lanes)
    }

    /// Drain the stripe lane's queue. A theme switch — and the very
    /// first sweep — re-queues EVERY document once: the stripes derive
    /// from theme colors, which no entry write announces.
    pub(crate) fn take_stripe_pending(&mut self, theme: &str) -> Vec<DocumentId> {
        if self.pending.theme.as_deref() != Some(theme) {
            self.pending.theme = Some(theme.to_owned());
            self.pending.stripes = rpds::HashTrieSetSync::new_sync();
            return self.entries.keys().copied().collect();
        }
        let drained = std::mem::take(&mut self.pending.stripes);
        drained.iter().copied().collect()
    }

    pub fn contains(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        id: DocumentId,
    ) -> bool {
        Self::document_ref(store, documents, id).is_some()
    }

    pub fn list(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
    ) -> Vec<(DocumentId, OpenDocument)> {
        let mut entries: Vec<(DocumentId, OpenDocument)> = store
            .entity(documents)
            .map(|documents| {
                documents
                    .entries
                    .iter()
                    .map(|(id, entity)| (*id, entity.clone()))
                    .collect()
            })
            .unwrap_or_default();
        entries.sort_by_key(|(_, entity)| entity.registered);
        entries
    }

    pub fn list_recent(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
    ) -> Vec<(DocumentId, OpenDocument)> {
        let mut entries = Self::list(store, documents);
        entries.sort_by(|(_, a), (_, b)| b.last_opened.cmp(&a.last_opened));
        entries
    }

    pub fn name(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
    ) -> Option<String> {
        Self::entity(store, documents, document).map(|entity| entity.name())
    }

    pub fn location(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
    ) -> Option<editor::location::ResourceLocation> {
        store.entity(documents)?.location_row(document)
    }

    pub(crate) fn location_row(
        &self,
        document: DocumentId,
    ) -> Option<editor::location::ResourceLocation> {
        self.entries.get(&document)?.location.clone()
    }

    pub fn entity(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
    ) -> Option<OpenDocument> {
        store.entity(documents)?.entity_row(document)
    }

    pub(crate) fn entity_row(&self, document: DocumentId) -> Option<OpenDocument> {
        self.entries.get(&document).cloned()
    }

    pub fn by_location(
        store: &Store,
        documents: imba::store::Id<OpenDocuments>,
        location: &editor::location::ResourceLocation,
    ) -> Option<DocumentId> {
        store.entity(documents)?.by_location_row(location)
    }

    pub(crate) fn by_location_row(
        &self,
        location: &editor::location::ResourceLocation,
    ) -> Option<DocumentId> {
        self.by_location.get(location).copied()
    }

    pub fn touch(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
    ) {
        let Some(rows_ref) = store.entity(documents) else {
            return;
        };
        let stamp = Self::next_stamp(rows_ref);
        Self::update_entity(store, documents, document, |entity| {
            entity.last_opened = stamp
        });
    }

    pub fn set_save_token(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        token: Option<imba::effect::CancellationToken>,
    ) {
        Self::update_entity(store, documents, document, |entity| {
            entity.save_token = token
        });
    }

    pub(crate) fn set_base_requested(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
    ) {
        Self::update_entity(store, documents, document, |entity| {
            entity.base_requested = true
        });
    }

    pub fn mark_saved(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        revision: u64,
    ) {
        Self::update_entity(store, documents, document, |entity| {
            entity.saved_revision = revision;
        });
    }

    pub(crate) fn mark_saved_row(&mut self, document: DocumentId, revision: u64) {
        self.update_row(document, |entity| {
            entity.saved_revision = revision;
        });
    }

    pub fn edit_external(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        ui: &imba::ui::UiCtx,
        document_id: DocumentId,
        base_revision: u64,
        operation: &operation::operation::Operation,
        fx: &mut imba::effect::Effects<'_, editor::editor_view::EditorCommand>,
    ) {
        let Some(mut document) = Self::document(store, documents, document_id) else {
            return;
        };
        if document.revision() != base_revision {
            return;
        }
        if operation
            .iter()
            .all(|op| matches!(op, operation::op::Op::Retain(_)))
        {
            return;
        }
        let text_before = document.text().clone();
        let theme = ::editor::env::Themes::of(store);
        document.edit(operation, store, ui, &theme, fx);
        if let Some(parsers) = ::editor::env::Parsers::of(store) {
            document.launch_reparse(parsers, fx);
        }
        document.clear_undo_history();
        if let Some(location) = Self::location(store, documents, document_id) {
            for sink in ::editor::change_sink::InstalledChangeSink::of(store) {
                sink.changed(store, &document, &location, base_revision, &text_before, fx);
            }
        }

        let revision = document.revision();
        Self::put_document(store, documents, document_id, document);
        Self::mark_saved(store, documents, document_id, revision);
    }

    pub fn edit_shared(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        ui: &imba::ui::UiCtx,
        document_id: DocumentId,
        identity: ::editor::edit_log::EditIdentity,
        base_revision: u64,
        operation: &operation::operation::Operation,
        fx: &mut imba::effect::Effects<'_, editor::editor_view::EditorCommand>,
    ) -> bool {
        let Some(mut document) = Self::document(store, documents, document_id) else {
            return false;
        };
        if document.revision() != base_revision {
            return false;
        }
        if operation
            .iter()
            .all(|op| matches!(op, operation::op::Op::Retain(_)))
        {
            return false;
        }
        let text_before = document.text().clone();
        let theme = ::editor::env::Themes::of(store);
        document.edit_shared(identity, operation, store, ui, &theme, fx);
        if let Some(parsers) = ::editor::env::Parsers::of(store) {
            document.launch_reparse(parsers, fx);
        }
        if let Some(location) = Self::location(store, documents, document_id) {
            for sink in ::editor::change_sink::InstalledChangeSink::of(store) {
                sink.changed(store, &document, &location, base_revision, &text_before, fx);
            }
        }
        Self::put_document(store, documents, document_id, document);
        true
    }

    pub fn remove_if_editorless<R: 'static>(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        ui: &imba::ui::UiCtx,
        document: DocumentId,
        fx: &mut imba::effect::Effects<'_, R>,
    ) {
        Self::release_editorless(store, documents, ui, document, fx, true)
    }

    pub fn remove_on_close<R: 'static>(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        ui: &imba::ui::UiCtx,
        document: DocumentId,
        fx: &mut imba::effect::Effects<'_, R>,
    ) {
        Self::release_editorless(store, documents, ui, document, fx, false)
    }

    fn release_editorless<R: 'static>(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        ui: &imba::ui::UiCtx,
        document: DocumentId,
        fx: &mut imba::effect::Effects<'_, R>,
        spare_scratch: bool,
    ) {
        let Some(entity) = Self::entity(store, documents, document) else {
            return;
        };
        if entity.document.editor_ids().next().is_some() {
            return;
        }
        if entity.modified() {
            return;
        }
        if spare_scratch && entity.location.as_ref().is_some_and(is_scratch) {
            return;
        }

        if Self::untrack_stripes(store, documents, ui, document, fx) {
            return;
        }

        if store
            .entity(documents)
            .is_some_and(|docs| docs.diffs.touches(document))
        {
            return;
        }
        {
            let mut document = entity.document.clone();
            document.release_enrichment(store);
        }

        for hook in Self::hooks(store, documents) {
            hook.closing(
                store,
                documents,
                document,
                entity.location.as_ref(),
                &entity.document,
            );
        }
        Self::write(store, documents, |documents| {
            let location = documents
                .entries
                .get(&document)
                .and_then(|entity| entity.location.clone());
            if let Some(location) = location {
                if documents.by_location.get(&location) == Some(&document) {
                    documents.by_location.remove_mut(&location);
                }
            }
            documents.entries.remove_mut(&document);
            documents.note_write(document);
        });
    }

    pub fn update_entity(
        store: &mut Store,
        documents: imba::store::Id<OpenDocuments>,
        document: DocumentId,
        mutate: impl FnOnce(&mut OpenDocument),
    ) {
        Self::write(store, documents, |documents| {
            documents.update_row(document, mutate);
        });
    }

    fn next_stamp(documents: &OpenDocuments) -> u64 {
        documents
            .entries
            .values()
            .map(|entity| entity.registered.max(entity.last_opened))
            .max()
            .unwrap_or(0)
            + 1
    }
}

#[cfg(test)]
mod tests;

// The workspace file operations the shells route to their hosts
// (fsroute): plain location-addressed asks, no window anywhere.

pub struct StoreDocumentEffect {
    pub location: editor::location::ResourceLocation,
    pub text: String,
}

impl std::fmt::Display for StoreDocumentEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "store document /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for StoreDocumentEffect {
    type Result = bool;
}

pub struct ListDirectoryEffect {
    pub location: editor::location::ResourceLocation,
}

impl std::fmt::Display for ListDirectoryEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "list directory /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for ListDirectoryEffect {
    type Result = Option<Vec<editor::location::ResourceLocation>>;
}

/// Creates an empty file; never overwrites — false when the
/// location already exists.
pub struct CreateDocumentEffect {
    pub location: editor::location::ResourceLocation,
}

impl std::fmt::Display for CreateDocumentEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "create document /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for CreateDocumentEffect {
    type Result = bool;
}

/// Creates a directory, missing parents included; false when a
/// file stands at the location.
pub struct CreateDirectoryEffect {
    pub location: editor::location::ResourceLocation,
}

impl std::fmt::Display for CreateDirectoryEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "create directory /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for CreateDirectoryEffect {
    type Result = bool;
}

pub struct DeleteResourceEffect {
    pub location: editor::location::ResourceLocation,
    pub recursive: bool,
}

impl std::fmt::Display for DeleteResourceEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "delete resource /{}", self.location.path().join("/"))
    }
}

impl imba::effect::Effect for DeleteResourceEffect {
    type Result = bool;
}

/// A rename: fails when the destination exists.
pub struct MoveResourceEffect {
    pub from: editor::location::ResourceLocation,
    pub to: editor::location::ResourceLocation,
}

impl std::fmt::Display for MoveResourceEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "move resource /{} -> /{}",
            self.from.path().join("/"),
            self.to.path().join("/")
        )
    }
}

impl imba::effect::Effect for MoveResourceEffect {
    type Result = bool;
}

pub struct PickSaveEffect {
    pub suggested: String,
}

impl std::fmt::Display for PickSaveEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "pick save {}", self.suggested)
    }
}

impl imba::effect::Effect for PickSaveEffect {
    type Result = Option<editor::location::ResourceLocation>;
}
