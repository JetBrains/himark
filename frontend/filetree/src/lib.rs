// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The session file tree (the Files dock tab): a lazy directory
//! forest over the host fs effects, with watches on expanded
//! folders, inline rename/create, the row context menu and the
//! focus-follow reveal. The view is WINDOWLESS — the session
//! context (folder mirror, remove dispatch, focus probe) rides
//! injected closures; the shell's dock glue lives in himark
//! (`hifiles`).

pub mod chrome;

use std::sync::Arc;

use editor::location::ResourceLocation;
use gfx::Size;
use hikit::menu::MenuView;
use hikit::tree_item::{TreeItemView, TreeLabel, TreeLabelCommand, TreeTint};
use hikit::{
    list_keyboard::ListKeyCommand, list_keyboard::ListKeyboardController, modal::ModalRequest,
    modal::ModalView,
};
use imba::list::{ActivateTrigger, ListOps};
use imba::with_overlay::{Placement, WithOverlay, WithOverlayCommand};
use imba::{
    arena::Arena,
    constraints::Constraints,
    container::container,
    event::{Event, EventResult, Key as InputKey},
    layout::{Layout as _, LayoutExt as _},
    leaf::leaf,
    list::{ListCommand, ListSlice, ListView},
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    View, Widget,
};

enum Activation {
    Done,

    List(ResourceLocation),

    Collapsed(ResourceLocation),

    Open(ResourceLocation),
}

/// The hikit tree label, set at the side column's TEXT EDGE: the
/// tree frame insets its labels by its own `text_x`; the Files tab
/// reads at the column's edge, so the label takes the difference as
/// its lead — the row itself (and its selection wash) still runs
/// edge to edge.
#[derive(Clone)]
pub struct EdgeLabel(TreeLabel);

impl View for EdgeLabel {
    type Command = TreeLabelCommand;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        self.0.perform(store, ui, command, fx)
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        self.0
            .display(arena, store, ui)
            .pad_insets(imba::layout::Insets {
                left: edge_lead(store),
                ..Default::default()
            })
            // The lead is a part of the row: a secondary press on it
            // asks for the menu of the row.
            .on_event(|_arena: &Arena, event: &Event<'_>, _size| match event {
                Event::MouseDown { button, mods, .. }
                    if hikit::tree_item::secondary_press(*button, mods) =>
                {
                    EventResult::command(TreeLabelCommand::Context)
                }
                _ => EventResult::Ignored,
            })
    }
}

/// What the column's text edge stands past the tree frame's inset.
fn edge_lead(store: &Store) -> f32 {
    let theme = editor::env::Themes::of(store);
    (theme
        .part(::editor::theme::WindowChrome::KEY)
        .side_text_edge
        - theme.part(::hikit::chrome::TreeChrome::KEY).text_x)
        .max(0.0)
}

type TreeRow = TreeItemView<EdgeLabel>;

/// A tree row with its context menu standing on it when one is open.
type Row = WithOverlay<TreeRow, MenuView>;
type TreeList = ListView<Row, ResourceLocation>;

/// The compact rows of a tree: the head of a chain of one-child
/// directories, and all the members of the chain with the head first.
type Chains = rpds::HashTrieMapSync<ResourceLocation, Arc<[ResourceLocation]>>;

/// The names of the members of a chain, for a row label.
fn chain_names(members: &[ResourceLocation]) -> Vec<String> {
    members
        .iter()
        .map(|member| member.name().to_owned())
        .collect()
}

/// The speed search reads a compact row by its whole path, so the
/// searcher holds the chains of the tree.
#[derive(Clone)]
struct LocationSearcher {
    chains: Chains,
}

impl hikit::list_keyboard::Searcher for LocationSearcher {
    type View = TreeList;
    type Key = ResourceLocation;

    fn capture(&self, view: &Self::View) -> hikit::list_keyboard::ItemSource<ResourceLocation> {
        let keys = view.structure_keys();
        let chains = self.chains.clone();
        Box::new(move || {
            keys.ordered_keys()
                .into_iter()
                .map(|location| {
                    let name = chains
                        .get(&location)
                        .map(|members| chain_names(members).join("/"))
                        .unwrap_or_else(|| location.name().to_owned());
                    (name, location)
                })
                .collect()
        })
    }

    fn generation(&self, view: &Self::View) -> u64 {
        view.generation()
    }
}

#[derive(Clone)]
struct LocationTree {
    list: ListKeyboardController<TreeList, LocationSearcher>,

    pending: rpds::HashTrieSetSync<ResourceLocation>,

    watches: rpds::HashTrieMapSync<ResourceLocation, documents::watch::Subscription>,

    by_subscription: rpds::HashTrieMapSync<documents::watch::Subscription, ResourceLocation>,

    /// The compact rows. A directory whose one entry is a directory
    /// shares its row with that entry: "src/main/java". The key of the
    /// row is the head of the chain. A chain of a row that left the
    /// tree stays here until a new row of the same key replaces it.
    chains: Chains,

    /// A member of a chain that is not the head → the head.
    heads: rpds::HashTrieMapSync<ResourceLocation, ResourceLocation>,

    rows: Rows,
}

/// How a tree shows a directory whose one entry is a directory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// The directory shares its row with that entry: "src/main/java".
    Compact,

    /// Each directory has a row of its own. A picker of a folder
    /// needs this, because its cursor must reach each directory.
    Plain,
}

/// What a listing changed outside the rows.
#[derive(Default)]
struct Landed {
    /// The directories that left the tree: their watches go.
    removed: Vec<ResourceLocation>,

    /// The next member of a chain, to list now.
    next: Option<ResourceLocation>,
}

impl LocationTree {
    fn new(store: &Store, ui: &imba::ui::UiCtx) -> Self {
        Self {
            list: ListKeyboardController::searchable(
                ListView::empty().with_selection(hikit::rows::selection_style(store)),
                LocationSearcher {
                    chains: rpds::HashTrieMapSync::new_sync(),
                },
                store,
                ui,
            )
            .with_folds(),
            pending: rpds::HashTrieSetSync::new_sync(),
            watches: rpds::HashTrieMapSync::new_sync(),
            by_subscription: rpds::HashTrieMapSync::new_sync(),
            chains: rpds::HashTrieMapSync::new_sync(),
            heads: rpds::HashTrieMapSync::new_sync(),
            rows: Rows::Compact,
        }
    }

    /// The key of the row that shows `location`: the head of its
    /// chain, or the location itself.
    fn row_key<'k>(&'k self, location: &'k ResourceLocation) -> &'k ResourceLocation {
        self.heads.get(location).unwrap_or(location)
    }

    /// The directories of the row `head`, the head first.
    fn members(&self, head: &ResourceLocation) -> Arc<[ResourceLocation]> {
        self.chains
            .get(head)
            .cloned()
            .unwrap_or_else(|| Arc::from([head.clone()]))
    }

    /// The directory whose entries hang under the row `head`.
    fn tail(&self, head: &ResourceLocation) -> ResourceLocation {
        self.chains
            .get(head)
            .and_then(|members| members.last())
            .unwrap_or(head)
            .clone()
    }

    /// Sets the directories of the row `head`. One member is a plain row.
    fn set_chain(&mut self, head: &ResourceLocation, members: &[ResourceLocation]) {
        for member in self.members(head).iter().skip(1) {
            self.heads.remove_mut(member);
        }
        match members.len() > 1 {
            true => {
                for member in &members[1..] {
                    self.heads.insert_mut(member.clone(), head.clone());
                }
                self.chains.insert_mut(head.clone(), Arc::from(members));
            }
            false => {
                self.chains.remove_mut(head);
            }
        }
        self.list.set_searcher(LocationSearcher {
            chains: self.chains.clone(),
        });
    }

    /// True while a listing of a member of the row `head` is on its way.
    fn chain_pending(&self, head: &ResourceLocation) -> bool {
        self.members(head)
            .iter()
            .any(|member| self.pending.contains(member))
    }

    /// True when the row `key` shows entries under it.
    fn expanded(&self, key: &ResourceLocation) -> bool {
        self.list
            .inner()
            .row_range(key)
            .is_some_and(|range| range.len() > 1)
    }

    fn row(&self, location: &ResourceLocation, depth: u16, expanded: bool) -> Row {
        let directory = location.kind().is_directory();
        let parts = self
            .chains
            .get(location)
            .map(|members| chain_names(members))
            .unwrap_or_default();
        let name = match parts.is_empty() {
            true => location.name().to_owned(),
            false => parts.join("/"),
        };
        let label = EdgeLabel(
            TreeLabel::new(name, !directory, false)
                .tinted(match directory {
                    true => TreeTint::Directory,
                    false => TreeTint::File,
                })
                .with_parts(parts),
        );
        let row = match directory {
            true => TreeItemView::branch(label, depth, expanded).toggling_on_body(),
            false => TreeItemView::leaf(label, depth),
        };
        WithOverlay::new(row, Placement::Below).dismissing_on_outside_press()
    }

    fn len(&self) -> usize {
        self.list.inner().len()
    }

    /// True when a row shows `location`, alone or in a chain.
    fn is_visible(&self, location: &ResourceLocation) -> bool {
        self.list
            .inner()
            .row_range(self.row_key(location))
            .is_some()
    }

    /// True when the entries of `location` are in the tree. A member
    /// of a chain that is not the tail has its one entry in the row.
    fn is_listed(&self, location: &ResourceLocation) -> bool {
        let head = self.row_key(location);
        self.tail(head) != *location || self.expanded(head)
    }

    fn select_and_reveal(&mut self, location: &ResourceLocation) {
        let key = self.row_key(location).clone();
        self.list.inner_mut().select_only(key.clone());
        // The ask that gives the name its second half: the armed
        // keyed reveal rides the result chain to whichever scroller
        // mounts the tree — selection alone moved nothing.
        self.list
            .inner_mut()
            .reveal_row(key, imba::event::Placement::EnsureVisible);
    }

    fn descend_toward(&mut self, target: &ResourceLocation) -> Descend {
        let nearest = (1..=target.path().len().saturating_sub(1))
            .rev()
            .map(|len| {
                ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    target.authority().clone(),
                    target.path()[..len].to_vec(),
                )
            })
            .find(|ancestor| self.is_visible(ancestor));
        match nearest {
            _ if self.is_visible(target) => Descend::Reached(target.clone()),
            Some(ancestor) => {
                // A compact row opens from its head: the listings
                // walk the chain and check each member.
                let head = self.row_key(&ancestor).clone();
                match (self.chain_pending(&head), self.is_listed(&ancestor)) {
                    (true, _) => Descend::Wait,
                    (false, true) => Descend::Dead,
                    (false, false) => {
                        self.pending.insert_mut(head.clone());
                        Descend::Fetch(head)
                    }
                }
            }
            // An EMPTY tree is no verdict: a follow can arrive in the
            // very batch that mounts the tree, before the roots are
            // ensured — wait; the first listing re-drives. Dead is for
            // a POPULATED tree that genuinely cannot reach the target.
            None if self.len() == 0 => Descend::Wait,
            None => Descend::Dead,
        }
    }

    fn ensure_roots(&mut self, folders: &[ResourceLocation], store: &Store, ui: &UiCtx) {
        let mut slice: ListSlice<Row, ResourceLocation> = ListSlice::new();
        for folder in folders {
            if self.is_visible(folder) {
                continue;
            }
            slice.push_keyed(folder.clone(), self.row(folder, 0, false), store, ui);
        }
        if slice.is_empty() {
            return;
        }
        let len = self.len();
        self.list.inner_mut().splice_slice(len..len, slice);
    }

    fn activate_key(
        &mut self,
        location: &ResourceLocation,
        store: &Store,
        ui: &UiCtx,
    ) -> Activation {
        self.list.inner_mut().select_only(location.clone());
        if !location.kind().is_directory() {
            return Activation::Open(location.clone());
        }
        let Some(range) = self.list.inner().row_range(location) else {
            return Activation::Done;
        };
        if range.len() > 1 {
            let depth = self.list.inner().depth_at(range.start) as u16;
            let mut slice: ListSlice<Row, ResourceLocation> = ListSlice::new();
            slice.push_keyed(
                location.clone(),
                self.row(location, depth, false),
                store,
                ui,
            );
            self.list.inner_mut().splice_slice_animated(range, slice);
            return Activation::Collapsed(location.clone());
        }

        if self.chain_pending(location) {
            return Activation::Done;
        }
        self.pending.insert_mut(location.clone());
        Activation::List(location.clone())
    }

    /// Lands the entries of `parent`. `parent` is the directory of a
    /// plain row or a member of a compact row.
    fn splice_listing(
        &mut self,
        parent: ResourceLocation,
        entries: Option<Vec<ResourceLocation>>,
        store: &Store,
        ui: &UiCtx,
    ) -> Landed {
        self.pending.remove_mut(&parent);
        let head = self.row_key(&parent).clone();
        let range = self.list.inner().row_range(&head);
        match (entries, range) {
            (Some(entries), Some(range)) => {
                self.land_listing(&head, &parent, entries, range, store, ui)
            }
            (None, _) => {
                eprintln!("[hifiles] listing failed: {parent:?}");
                Landed::default()
            }
            (Some(_), None) => Landed::default(),
        }
    }

    fn land_listing(
        &mut self,
        head: &ResourceLocation,
        parent: &ResourceLocation,
        entries: Vec<ResourceLocation>,
        range: std::ops::Range<usize>,
        store: &Store,
        ui: &UiCtx,
    ) -> Landed {
        let depth = self.list.inner().depth_at(range.start) as u16;
        let members = self.members(head);
        let position = members
            .iter()
            .position(|member| member == parent)
            .unwrap_or(members.len() - 1);
        let kept = &members[..=position];
        let follower = members.get(position + 1);
        // A session folder keeps its own row: only the rows under it
        // are compact.
        let only = match entries.as_slice() {
            [entry] if entry.kind().is_directory() && depth > 0 && self.rows == Rows::Compact => {
                Some(entry)
            }
            _ => None,
        };
        match (follower, only) {
            // The chain stands. A row with no entries under it waits
            // for its tail, so the walk goes on.
            (Some(follower), Some(only)) if follower == only => Landed {
                removed: Vec::new(),
                next: (range.len() == 1 && !self.pending.contains(follower))
                    .then(|| follower.clone()),
            },
            (follower, Some(only)) => {
                let removed = match follower {
                    Some(follower) => vec![follower.clone()],
                    None => self
                        .child_blocks(&range)
                        .into_iter()
                        .map(|(key, _)| key)
                        .collect(),
                };
                let chain: Vec<ResourceLocation> = kept.iter().chain([only]).cloned().collect();
                self.set_chain(head, &chain);
                let mut slice: ListSlice<Row, ResourceLocation> = ListSlice::new();
                slice.push_keyed(head.clone(), self.row(head, depth, false), store, ui);
                self.list.inner_mut().splice_slice_animated(range, slice);
                Landed {
                    removed,
                    next: (!self.pending.contains(only)).then(|| only.clone()),
                }
            }
            // The member holds other entries now: the chain ends at it,
            // and the rows of the old tail go.
            (Some(follower), None) => {
                self.set_chain(head, kept);
                self.land_rows(head, entries, range, depth, Vec::new(), store, ui);
                Landed {
                    removed: vec![follower.clone()],
                    next: None,
                }
            }
            (None, None) => {
                let blocks = self.child_blocks(&range);
                Landed {
                    removed: self.land_rows(head, entries, range, depth, blocks, store, ui),
                    next: None,
                }
            }
        }
    }

    /// The rows directly under the row at `range.start`: the key of
    /// each and the rows of its subtree.
    fn child_blocks(
        &self,
        range: &std::ops::Range<usize>,
    ) -> Vec<(ResourceLocation, std::ops::Range<usize>)> {
        let content = self.list.inner();
        std::iter::successors(Some(range.start + 1), |index| {
            content.key_at(*index).map(|key| {
                content
                    .row_range(key)
                    .map_or(index + 1, |span| span.end.max(index + 1))
            })
        })
        .take_while(|index| *index < range.end)
        .filter_map(|index| {
            let key = content.key_at(index)?.clone();
            let end = content
                .row_range(&key)
                .map_or(index + 1, |span| span.end.max(index + 1));
            Some((key, index..end))
        })
        .collect()
    }

    /// Replaces the rows under the row `head` with `entries`. A row of
    /// `blocks` whose key is still an entry keeps its subtree. Answers
    /// the keys of `blocks` that left.
    #[allow(clippy::too_many_arguments)]
    fn land_rows(
        &mut self,
        head: &ResourceLocation,
        entries: Vec<ResourceLocation>,
        range: std::ops::Range<usize>,
        depth: u16,
        blocks: Vec<(ResourceLocation, std::ops::Range<usize>)>,
        store: &Store,
        ui: &UiCtx,
    ) -> Vec<ResourceLocation> {
        let unchanged = range.len() > 1
            && blocks.len() == entries.len()
            && blocks
                .iter()
                .zip(&entries)
                .all(|((key, _), entry)| key == entry);
        match unchanged {
            true => Vec::new(),
            false => self.replace_rows(head, entries, range, depth, blocks, store, ui),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_rows(
        &mut self,
        head: &ResourceLocation,
        entries: Vec<ResourceLocation>,
        range: std::ops::Range<usize>,
        depth: u16,
        blocks: Vec<(ResourceLocation, std::ops::Range<usize>)>,
        store: &Store,
        ui: &UiCtx,
    ) -> Vec<ResourceLocation> {
        let old_rows: Vec<Row> = self
            .list
            .inner()
            .rows_from(range.start)
            .take(range.len())
            .collect();
        let old_sizes: Vec<Size> = range
            .clone()
            .map(|index| {
                self.list
                    .inner()
                    .laid_size_at(index)
                    .unwrap_or(Size::new(0.0, 1.0))
            })
            .collect();
        let old_keys: Vec<Option<ResourceLocation>> = range
            .clone()
            .map(|index| self.list.inner().key_at(index).cloned())
            .collect();
        let expanded = self.list.inner().spans_within(range.clone());

        let mut slice: ListSlice<Row, ResourceLocation> = ListSlice::new();
        slice.push_keyed(head.clone(), self.row(head, depth, true), store, ui);

        let by_key: std::collections::HashMap<&ResourceLocation, &std::ops::Range<usize>> =
            blocks.iter().map(|(key, span)| (key, span)).collect();

        let mut carried: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
        for child in &entries {
            match by_key.get(child).map(|span| (child, *span)) {
                Some((_, span)) => {
                    let landing = slice.len();
                    for index in span.clone() {
                        let at = index - range.start;
                        let Some(key) = old_keys[at].clone() else {
                            continue;
                        };
                        // Carried rows BRING their measured sizes;
                        // only fresh rows measure themselves.
                        slice.push_keyed_laid(key, old_rows[at].clone(), old_sizes[at]);
                    }
                    carried.push((span.clone(), landing));
                }
                None => {
                    // A new row starts plain: a chain of an old row
                    // of the same key is out of date.
                    if self.chains.contains_key(child) {
                        self.set_chain(child, std::slice::from_ref(child));
                    }
                    slice.push_keyed(child.clone(), self.row(child, depth + 1, false), store, ui);
                }
            }
        }
        slice.cover(head.clone(), 0..slice.len());
        for (key, span) in expanded {
            if key == *head {
                continue;
            }
            let Some((block, landing)) = carried
                .iter()
                .find(|(block, _)| span.start >= block.start && span.end <= block.end)
            else {
                continue;
            };
            let start = span.start - block.start + landing;
            let end = span.end - block.start + landing;
            slice.cover(key, start..end);
        }
        let survivors: std::collections::HashSet<&ResourceLocation> = entries.iter().collect();
        let removed: Vec<ResourceLocation> = blocks
            .iter()
            .filter(|(key, _)| !survivors.contains(key))
            .map(|(key, _)| key.clone())
            .collect();
        self.list.inner_mut().splice_slice_animated(range, slice);
        removed
    }
}

enum Descend {
    Reached(ResourceLocation),
    Fetch(ResourceLocation),
    Wait,
    Dead,
}

#[derive(Clone, Default)]
pub struct SessionTree(Option<LocationTree>);

impl SessionTree {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Addressed by its own id, threaded from the owning session's
    /// session row — never by whatever session the batch was gathered
    /// for.
    fn find_or_create(
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        trees: imba::store::Id<Self>,
    ) -> LocationTree {
        store
            .entity(trees)
            .and_then(|trees| trees.0.clone())
            .unwrap_or_else(|| LocationTree::new(store, ui))
    }

    fn persist(store: &mut Store, trees: imba::store::Id<Self>, tree: &LocationTree) {
        store.update_entity(trees, |trees| {
            *trees = SessionTree(Some(tree.clone()));
        });
    }
}

#[derive(Clone)]
pub enum TreeCommand {
    Rows(ListKeyCommand<<TreeList as imba::View>::Command>),

    Retheme,

    Listed {
        parent: ResourceLocation,
        entries: Option<Vec<ResourceLocation>>,
    },

    Watched {
        parent: ResourceLocation,
        subscription: Option<documents::watch::Subscription>,
    },

    Changed(Vec<documents::watch::Subscription>),
    WatchesDied(Vec<documents::watch::Subscription>),

    /// The roots drifted from the session's folders — folders join
    /// and leave the session while the dock stands open.
    SyncRoots {
        missing: Vec<ResourceLocation>,
        stale: Vec<ResourceLocation>,
    },

    /// The inline row editor's traffic while a rename/create rides.
    Edit(::editor::editor_view::EditorCommand),

    CommitEdit,

    CancelEdit,

    /// A file operation landed — relist the owning folder and, on
    /// success, reveal what the operation produced.
    Mutated {
        parent: ResourceLocation,
        select: Option<ResourceLocation>,
        ok: bool,
    },

    /// The remove-from-session dispatch answered; the row itself
    /// leaves via the stale-roots gate when the echo lands.
    Dispatched(Result<(), String>),

    Dismiss,

    Follow {
        location: ResourceLocation,
        generation: u64,
    },
}

impl std::fmt::Display for TreeCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeCommand::Rows(command) => command.fmt(out),
            TreeCommand::Edit(command) => command.fmt(out),
            TreeCommand::Retheme => out.write_str("tree retheme"),
            TreeCommand::Listed { .. } => out.write_str("tree listed"),
            TreeCommand::Watched { .. } => out.write_str("tree watched"),
            TreeCommand::Changed(_) => out.write_str("tree changed"),
            TreeCommand::WatchesDied(_) => out.write_str("tree watches died"),
            TreeCommand::SyncRoots { .. } => out.write_str("tree sync roots"),
            TreeCommand::CommitEdit => out.write_str("tree commit edit"),
            TreeCommand::CancelEdit => out.write_str("tree cancel edit"),
            TreeCommand::Mutated { .. } => out.write_str("tree mutated"),
            TreeCommand::Dispatched(_) => out.write_str("tree dispatched"),
            TreeCommand::Dismiss => out.write_str("tree dismiss"),
            TreeCommand::Follow { .. } => out.write_str("tree follow"),
        }
    }
}

#[derive(Clone)]
enum EditTarget {
    Rename(ResourceLocation),

    /// Creating under `parent`: a transient placeholder row hosts
    /// the editor until commit or cancel removes it. The
    /// placeholder's KIND is what gets made — a file or a folder.
    Create {
        parent: ResourceLocation,
        placeholder: ResourceLocation,
    },
}

#[derive(Clone)]
struct RowEdit {
    target: EditTarget,
    input: ::editor::editor_view::EditorView,
}

impl RowEdit {
    fn row_key(&self) -> &ResourceLocation {
        match &self.target {
            EditTarget::Rename(location) => location,
            EditTarget::Create { placeholder, .. } => placeholder,
        }
    }
}

pub struct SessionTreeView {
    tree: LocationTree,

    /// The persisted tree's id, threaded at open; `workspace` stays
    /// for the PROTOCOL roles (seat, uris, folders) — the session
    /// context this panel legitimately is.
    trees: imba::store::Id<SessionTree>,

    pending_reveal: Option<ResourceLocation>,

    /// The session's folders as the channel mirror carries them —
    /// injected at open (the shell closes over its session); the
    /// display gate folds the drift in.
    folders: Arc<dyn Fn(&Store) -> Vec<ResourceLocation> + Send + Sync>,

    /// The remove-from-session dispatch, injected at open — answers
    /// the effect or `None` when the session cannot take it.
    remove_from_session: Arc<
        dyn Fn(&Store, ResourceLocation) -> Option<imba::effect::AnyEffect<TreeCommand>>
            + Send
            + Sync,
    >,

    /// the focused location and the focus generation it stands at.
    followed: u64,
    request: Option<ModalRequest>,

    edit: Option<RowEdit>,

    /// The directory that the standing row menu acts on. A compact
    /// row has a menu for each of its members.
    menu_target: Option<ResourceLocation>,
}

impl Clone for SessionTreeView {
    fn clone(&self) -> Self {
        Self {
            tree: self.tree.clone(),
            trees: self.trees,
            pending_reveal: self.pending_reveal.clone(),
            folders: self.folders.clone(),
            remove_from_session: self.remove_from_session.clone(),
            followed: self.followed,

            request: None,
            edit: self.edit.clone(),
            menu_target: self.menu_target.clone(),
        }
    }
}

impl SessionTreeView {
    /// The caller closes over what the panel ACTUALLY addresses: its
    /// tree collection id and the session's folders at open. The
    /// session context rides the INJECTED closures (the folder
    /// mirror, the remove dispatch) — never a store road.
    pub fn open(
        store: &mut Store,
        ui: &UiCtx,
        trees: imba::store::Id<SessionTree>,
        folders: &[ResourceLocation],
        folders_mirror: Arc<dyn Fn(&Store) -> Vec<ResourceLocation> + Send + Sync>,
        remove_from_session: Arc<
            dyn Fn(&Store, ResourceLocation) -> Option<imba::effect::AnyEffect<TreeCommand>>
                + Send
                + Sync,
        >,
        reveal: Option<ResourceLocation>,
        rows: Rows,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) -> Self {
        let mut tree = SessionTree::find_or_create(store, ui, trees);
        tree.rows = rows;
        tree.ensure_roots(folders, store, ui);
        let mut panel = Self {
            tree,
            trees,
            pending_reveal: reveal,
            folders: folders_mirror,
            remove_from_session,
            followed: 0,
            request: None,
            edit: None,
            menu_target: None,
        };
        panel.drive_reveal(store, fx);
        panel.persist(store);
        panel
    }

    fn drive_reveal(&mut self, store: &Store, fx: &mut imba::effect::Effects<'_, TreeCommand>) {
        let Some(target) = self.pending_reveal.clone() else {
            return;
        };
        let verdict = self.tree.descend_toward(&target);
        if std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
            eprintln!(
                "[follow] drive: {}",
                match &verdict {
                    Descend::Reached(_) => "reached",
                    Descend::Fetch(_) => "fetch",
                    Descend::Wait => "wait",
                    Descend::Dead => "DEAD",
                }
            );
        }
        match verdict {
            Descend::Reached(location) => {
                self.pending_reveal = None;
                self.tree.select_and_reveal(&location);
            }
            Descend::Fetch(parent) => {
                self.open_folder(parent, store, fx);
            }
            Descend::Wait => {}
            Descend::Dead => self.pending_reveal = None,
        }
    }

    pub fn row_count(&self) -> usize {
        self.tree.len()
    }

    /// TEST SUPPORT: where row `index` stands under the tab's top and
    /// how tall it is — the tree's top gap, then the rows above it as
    /// the list measured them. Mirrors `display`.
    #[doc(hidden)]
    pub fn row_span(&self, store: &Store, ui: &UiCtx, _width: f32, index: usize) -> (f32, f32) {
        let rows_top = editor::env::Themes::of(store)
            .part(crate::chrome::FilesChrome::KEY)
            .tree_top;
        let list = self.tree.list.inner();
        let above: f32 = (0..index).filter_map(|at| list.height_at(at)).sum();
        (rows_top + above, list.height_at(index).unwrap_or(0.0))
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn selected_name(&self) -> Option<String> {
        Some(self.tree.list.inner().cursor()?.name().to_owned())
    }

    /// The cursor's location — the folder picker reads its choice off
    /// the same tree the Files tab shows.
    pub fn selected_location(&self) -> Option<ResourceLocation> {
        self.tree.list.inner().cursor().cloned()
    }

    /// An inline rename/create rides — a hosting face must leave the
    /// keys to it (docs/ui/list-keyboard.md).
    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }

    pub fn reveal_pending(&self) -> bool {
        self.pending_reveal.is_some()
    }

    fn persist(&self, store: &mut Store) {
        SessionTree::persist(store, self.trees, &self.tree);
    }

    /// Open a folder's listing road: SUBSCRIBE first when the
    /// watch road stands (the listing lands covered), list
    /// directly when it does not (no watch road, or this folder
    /// already watches). The caller marked `pending`.
    fn open_folder(
        &self,
        parent: ResourceLocation,
        store: &Store,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        if documents::watch::Watching::installed(store) && !self.tree.watches.contains_key(&parent)
        {
            let landing = parent.clone();
            let _ = fx.push(
                imba::effect::AnyEffect::new(documents::watch::SubscribeEffect {
                    location: parent,
                })
                .map(move |subscription| TreeCommand::Watched {
                    parent: landing,
                    subscription,
                }),
            );
        } else {
            let _ = fx.push(self.list_effect(parent));
        }
    }

    fn list_effect(&self, parent: ResourceLocation) -> imba::effect::AnyEffect<TreeCommand> {
        let landing = parent.clone();
        imba::effect::AnyEffect::new(documents::ListDirectoryEffect { location: parent }).map(
            move |entries| TreeCommand::Listed {
                parent: landing,
                entries,
            },
        )
    }

    pub fn activate(
        &mut self,
        index: usize,
        store: &Store,
        ui: &UiCtx,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        let Some(location) = self.tree.list.inner().key_at(index).cloned() else {
            return;
        };
        self.activate_key(&location, store, ui, fx);
    }

    fn activate_key(
        &mut self,
        location: &ResourceLocation,
        store: &Store,
        ui: &UiCtx,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        self.pending_reveal = None;
        match self.tree.activate_key(location, store, ui) {
            Activation::Done => {}
            Activation::List(parent) => {
                self.open_folder(parent, store, fx);
            }
            Activation::Collapsed(folder) => self.drop_watches_under(&folder, fx),
            Activation::Open(location) => {
                self.request = Some(ModalRequest::OpenLocations(vec![location]));
            }
        }
    }

    fn drop_watches_under(
        &mut self,
        folder: &ResourceLocation,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        let stale: Vec<(ResourceLocation, documents::watch::Subscription)> = self
            .tree
            .watches
            .iter()
            .filter(|(watched, _)| watched.path().starts_with(folder.path()))
            .map(|(watched, live)| (watched.clone(), *live))
            .collect();
        for (watched, subscription) in stale {
            self.tree.watches.remove_mut(&watched);
            self.tree.by_subscription.remove_mut(&subscription);
            fx.notify(documents::watch::UnsubscribeEffect { subscription });
        }
    }

    /// The menu stands on its row: shown through the row's own
    /// command, it anchors there and rides to the window as the
    /// row's overlay.
    /// `part` names the member of a compact row that took the press.
    /// Without it, the menu is for the tail: the directory whose
    /// entries hang under the row.
    fn open_menu(
        &mut self,
        index: usize,
        part: Option<usize>,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        let Some(key) = self.tree.list.inner().key_at(index).cloned() else {
            return;
        };
        let members = self.tree.members(&key);
        let target = part
            .and_then(|part| members.get(part))
            .or(members.last())
            .unwrap_or(&key)
            .clone();
        let root = self.tree.list.inner().depth_at(index) == 0;
        self.tree.list.inner_mut().select_only(key);
        self.pending_reveal = None;
        self.menu_target = Some(target.clone());
        // The row takes the focus with the menu: a standing menu
        // owns the keys (see `focus_data`).
        let reveal = documents::reveal::FileManager::offers(store, &target);
        let menu = MenuView::new(store, ui, menu_items(&target, root, reveal));
        let show = ListKeyCommand::Inner(ListCommand::Focus(
            index,
            Some(Box::new(ListCommand::Child(
                index,
                WithOverlayCommand::Show(menu),
            ))),
        ));
        fx.scope(TreeCommand::Rows, |fx| {
            self.tree.list.perform(store, ui, show, fx)
        });
    }

    fn menu_pick(
        &mut self,
        id: &str,
        target: ResourceLocation,
        store: &Store,
        ui: &UiCtx,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        match id {
            NEW_FILE => self.start_create(
                target,
                editor::location::ResourceType::document(),
                store,
                ui,
            ),
            NEW_FOLDER => self.start_create(
                target,
                editor::location::ResourceType::directory(),
                store,
                ui,
            ),
            RENAME => self.start_rename(&target, store, ui),
            DELETE => {
                let Some(parent) = parent_of(&target) else {
                    return;
                };
                let recursive = target.kind().is_directory();
                let _ = fx.push(
                    imba::effect::AnyEffect::new(documents::DeleteResourceEffect {
                        location: target,
                        recursive,
                    })
                    .map(move |ok| TreeCommand::Mutated {
                        parent,
                        select: None,
                        ok,
                    }),
                );
            }
            REMOVE_ROOT => {
                if let Some(effect) = (self.remove_from_session)(store, target) {
                    let _ = fx.push(effect);
                }
            }
            REVEAL => {
                documents::reveal::FileManager::reveal(store, &target);
            }
            _ => {}
        }
    }

    fn start_rename(&mut self, target: &ResourceLocation, store: &Store, ui: &UiCtx) {
        let name = target.name().to_owned();
        let mut input = seeded_input(store, ui, &name);
        // The stem is the likely edit; the extension stays put until
        // typed over.
        let stem = name.rfind('.').filter(|at| *at > 0).unwrap_or(name.len());
        input.document.set_carets(
            input.editor,
            ::editor::caret::MultiCaret::one(::editor::caret::Caret::selecting(0, stem as u32)),
        );
        self.edit = Some(RowEdit {
            target: EditTarget::Rename(target.clone()),
            input,
        });
        self.pending_reveal = None;
    }

    fn start_create(
        &mut self,
        parent: ResourceLocation,
        kind: editor::location::ResourceType,
        store: &Store,
        ui: &UiCtx,
    ) {
        let Some(range) = self.tree.list.inner().row_range(self.tree.row_key(&parent)) else {
            return;
        };
        let depth = self.tree.list.inner().depth_at(range.start) as u16;
        let placeholder = parent.child(kind, "");
        if self.tree.is_visible(&placeholder) {
            return;
        }
        let mut slice: ListSlice<Row, ResourceLocation> = ListSlice::new();
        slice.push_keyed(
            placeholder.clone(),
            self.tree.row(&placeholder, depth + 1, false),
            store,
            ui,
        );
        let at = range.start + 1;
        self.tree.list.inner_mut().splice_slice(at..at, slice);
        let mut input = ::editor::editor_view::EditorView::input_styled(
            600.0,
            store,
            ui,
            ::editor::theme::StyleId::Field,
        );
        input.focus_text();
        self.edit = Some(RowEdit {
            target: EditTarget::Create {
                parent,
                placeholder,
            },
            input,
        });
        self.pending_reveal = None;
    }

    fn commit_edit(&mut self, fx: &mut imba::effect::Effects<'_, TreeCommand>) {
        let Some(edit) = self.edit.take() else {
            return;
        };
        let name = edit_text(&edit.input).trim().to_owned();
        if !valid_file_name(&name) {
            // An unusable name keeps the editor for another try.
            self.edit = Some(edit);
            return;
        }
        match edit.target {
            EditTarget::Rename(location) => {
                let Some(parent) = parent_of(&location) else {
                    return;
                };
                if location.name() == name {
                    return;
                }
                let to = parent.child(location.kind().clone(), name);
                let reveal = to.clone();
                let _ = fx.push(
                    imba::effect::AnyEffect::new(documents::MoveResourceEffect {
                        from: location,
                        to,
                    })
                    .map(move |ok| TreeCommand::Mutated {
                        parent,
                        select: ok.then_some(reveal),
                        ok,
                    }),
                );
            }
            EditTarget::Create {
                parent,
                placeholder,
            } => {
                self.remove_row(&placeholder);
                let location = parent.child(placeholder.kind().clone(), name);
                let reveal = location.clone();
                let create = match location.kind().is_directory() {
                    true => {
                        imba::effect::AnyEffect::new(documents::CreateDirectoryEffect { location })
                    }
                    false => {
                        imba::effect::AnyEffect::new(documents::CreateDocumentEffect { location })
                    }
                };
                let _ = fx.push(create.map(move |ok| TreeCommand::Mutated {
                    parent,
                    select: ok.then_some(reveal),
                    ok,
                }));
            }
        }
    }

    fn abort_edit(&mut self) {
        if let Some(edit) = self.edit.take() {
            if let EditTarget::Create { placeholder, .. } = edit.target {
                self.remove_row(&placeholder);
            }
        }
    }

    /// Removes a single childless row — the create placeholder.
    fn remove_row(&mut self, key: &ResourceLocation) {
        let Some(range) = self
            .tree
            .list
            .inner()
            .row_range(key)
            .filter(|range| range.len() == 1)
        else {
            return;
        };
        let empty: ListSlice<Row, ResourceLocation> = ListSlice::new();
        self.tree.list.inner_mut().splice_slice(range, empty);
    }

    /// Splices a departed root and its whole subtree out, with the
    /// watches, pending fetches and reveal that pointed under it.
    fn remove_root(
        &mut self,
        root: &ResourceLocation,
        fx: &mut imba::effect::Effects<'_, TreeCommand>,
    ) {
        let Some(range) = self.tree.list.inner().row_range(root) else {
            return;
        };
        if self.tree.list.inner().depth_at(range.start) != 0 {
            return;
        }
        if self
            .edit
            .as_ref()
            .is_some_and(|edit| edit.row_key().path().starts_with(root.path()))
        {
            self.abort_edit();
        }
        self.drop_watches_under(root, fx);
        let Some(range) = self.tree.list.inner().row_range(root) else {
            return;
        };
        let empty: ListSlice<Row, ResourceLocation> = ListSlice::new();
        self.tree.list.inner_mut().splice_slice(range, empty);
        let under: Vec<ResourceLocation> = self
            .tree
            .pending
            .iter()
            .filter(|held| held.path().starts_with(root.path()))
            .cloned()
            .collect();
        for held in under {
            self.tree.pending.remove_mut(&held);
        }
        if self
            .pending_reveal
            .as_ref()
            .is_some_and(|held| held.path().starts_with(root.path()))
        {
            self.pending_reveal = None;
        }
    }
}

const NEW_FILE: &str = "new-file";
const NEW_FOLDER: &str = "new-folder";
const RENAME: &str = "rename";
const DELETE: &str = "delete";
const REMOVE_ROOT: &str = "remove-root";
const REVEAL: &str = "reveal";

/// A command addressed to one row of the tree list.
fn row_command(
    index: usize,
    command: <Row as imba::View>::Command,
) -> ListKeyCommand<<TreeList as imba::View>::Command> {
    ListKeyCommand::Inner(ListCommand::Child(index, command))
}

/// The items of a row menu. `reveal` adds the file manager item.
fn menu_items(
    target: &ResourceLocation,
    root: bool,
    reveal: bool,
) -> Vec<hikit::combo::ComboOption> {
    use hikit::combo::ComboOption;
    let create = [
        ComboOption::plain(NEW_FILE, "New File"),
        ComboOption::plain(NEW_FOLDER, "New Folder"),
    ];
    let own = match root {
        true => vec![ComboOption::plain(REMOVE_ROOT, "Remove from Session")],
        false => vec![
            ComboOption::plain(RENAME, "Rename"),
            ComboOption::plain(DELETE, "Delete"),
        ],
    };
    create
        .into_iter()
        .filter(|_| target.kind().is_directory())
        .chain(own)
        .chain(reveal.then(|| ComboOption::plain(REVEAL, documents::reveal::LABEL)))
        .collect()
}

fn parent_of(location: &ResourceLocation) -> Option<ResourceLocation> {
    (location.path().len() > 1).then(|| {
        ResourceLocation::new(
            editor::location::ResourceType::directory(),
            location.authority().clone(),
            location.path()[..location.path().len() - 1].to_vec(),
        )
    })
}

fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| matches!(c, '/' | '\\' | '\0'))
}

fn edit_text(input: &::editor::editor_view::EditorView) -> String {
    let text = input.document.text();
    let end = text.byte_count().min(u32::MAX as usize) as u32;
    text.view().substring(0..end)
}

fn seeded_input(store: &Store, ui: &UiCtx, text: &str) -> ::editor::editor_view::EditorView {
    let mut markup = editor::markup::Markup::new();
    markup.push_styled_covering(
        0..text.len() as u32,
        editor::theme::StyleId::Field,
        editor::markup::StyleWeight::UNDERLAY,
    );
    let document =
        editor::document::Document::new(text::text::Text::from_string_exact(text), markup);
    let mut input = ::editor::editor_view::EditorView::of_document(
        document,
        600.0,
        store,
        ui,
        &editor::theme::embedded(),
    );
    input
        .document
        .mark_input(input.editor, editor::theme::StyleId::Field);
    input.set_caret(text.len() as u32);
    input.focus_text();
    input
}

/// The visible depth-0 keys that no longer belong to the session —
/// O(roots × log n): each root's range jumps the walk past its
/// subtree.
fn stale_roots(
    content: &ListView<Row, ResourceLocation>,
    folders: &[ResourceLocation],
) -> Vec<ResourceLocation> {
    let mut stale = Vec::new();
    let mut index = 0;
    while index < content.len() {
        let Some(key) = content.key_at(index) else {
            break;
        };
        let Some(range) = content.row_range(key) else {
            break;
        };
        if !folders.contains(key) {
            stale.push(key.clone());
        }
        index = range.end.max(index + 1);
    }
    stale
}

impl SessionTreeView {
    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn search_query(&self) -> String {
        self.tree.list.query()
    }

    /// TEST SUPPORT: the directory that the last row menu acts on.
    #[doc(hidden)]
    pub fn menu_target(&self) -> Option<&ResourceLocation> {
        self.menu_target.as_ref()
    }

    /// TEST SUPPORT: the names that the row `index` shows, joined.
    #[doc(hidden)]
    pub fn row_label(&self, index: usize) -> Option<String> {
        let key = self.tree.list.inner().key_at(index)?;
        Some(chain_names(&self.tree.members(key)).join("/"))
    }
}

impl View for SessionTreeView {
    type Command = TreeCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, TreeCommand> {
        use imba::focus::FocusData;
        if let Some(edit) = &self.edit {
            let own = FocusData {
                on_key: Some(Box::new(|key, _mods| match key {
                    InputKey::Enter => EventResult::command(TreeCommand::CommitEdit),
                    InputKey::Escape => EventResult::command(TreeCommand::CancelEdit),
                    _ => EventResult::Ignored,
                })),
                ..FocusData::default()
            };
            return own.merge_under(edit.input.focus_data(store, ui).map(TreeCommand::Edit));
        }
        // A standing row menu owns the keys ahead of the controller's
        // table.
        let content = self.tree.list.inner();
        if let Some(index) = content.focused() {
            if content
                .view_at(index)
                .is_some_and(|row| row.overlay().is_some())
            {
                return self
                    .tree
                    .list
                    .inner()
                    .focus_data(store, ui)
                    .map(|command| TreeCommand::Rows(ListKeyCommand::Inner(command)));
            }
        }
        // The key table is the controller's; the surface keeps only
        // its own dismissal.
        let searching = self.tree.list.searching();
        let own = FocusData {
            on_key: Some(Box::new(move |key, _mods| match key {
                InputKey::Escape if !searching => EventResult::command(TreeCommand::Dismiss),
                _ => EventResult::Ignored,
            })),
            ..FocusData::default()
        };
        own.merge_under(self.tree.list.focus_data(store, ui).map(TreeCommand::Rows))
    }

    fn destroy(&mut self, store: &mut Store, fx: &mut imba::effect::Effects<'_, Self::Command>) {
        // Teardown-only: `View::destroy` carries no UiCtx.
        let ui = &imba::ui::UiCtx::dont_use_too_slow();
        fx.scope(TreeCommand::Rows, |fx| self.tree.list.clear(store, ui, fx));
        self.persist(store);
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            TreeCommand::Rows(command) => {
                // Any other row interaction is a focus shift off the
                // inline editor — the edit cancels first.
                if self.edit.is_some() {
                    self.abort_edit();
                }
                type Rows = ListKeyboardController<TreeList, LocationSearcher>;
                // A pick in a row's menu: the menu goes, the pick acts
                // on the row it stood on.
                if let ListKeyCommand::Inner(ListCommand::Child(
                    index,
                    WithOverlayCommand::Overlay(pick),
                )) = &command
                {
                    let index = *index;
                    let content = self.tree.list.inner();
                    let picked = content
                        .view_at(index)
                        .and_then(|row| row.overlay().and_then(|menu| menu.picked(pick)));
                    let target = self
                        .menu_target
                        .clone()
                        .or_else(|| content.key_at(index).cloned());
                    if let (Some(id), Some(target)) = (picked, target) {
                        fx.scope(TreeCommand::Rows, |fx| {
                            self.tree.list.perform(
                                store,
                                ui,
                                row_command(index, WithOverlayCommand::Dismiss),
                                fx,
                            )
                        });
                        self.menu_pick(&id, target, store, ui, fx);
                        return self.persist(store);
                    }
                }
                match &command {
                    // The bespoke lazy fold: Right lists an unlisted
                    // directory, Left collapses a listed one or walks
                    // to the visible parent.
                    ListKeyCommand::Fold { expand, .. } => {
                        let expand = *expand;
                        self.pending_reveal = None;
                        let Some(location) = self.tree.list.inner().cursor().cloned() else {
                            return self.persist(store);
                        };
                        let directory = location.kind().is_directory();
                        let listed = self.tree.expanded(&location);
                        match (expand, directory, listed) {
                            (true, true, false) => self.activate_key(&location, store, ui, fx),

                            (false, true, true) => self.activate_key(&location, store, ui, fx),

                            (false, _, _) => {
                                if location.path().len() > 1 {
                                    let parent = ResourceLocation::new(
                                        editor::location::ResourceType::directory(),
                                        location.authority().clone(),
                                        location.path()[..location.path().len() - 1].to_vec(),
                                    );
                                    if self.tree.is_visible(&parent) {
                                        self.tree.select_and_reveal(&parent);
                                    }
                                }
                            }
                            _ => {}
                        }
                        return;
                    }
                    ListKeyCommand::Inner(inner) => {
                        if let Some((index, part)) = hikit::tree_item::tree_context_part(inner) {
                            self.open_menu(index, part, store, ui, fx);
                            return self.persist(store);
                        }
                        if let Some(index) = hikit::tree_item::tree_toggle(inner) {
                            self.activate(index, store, ui, fx);
                            return self.persist(store);
                        }
                    }
                    _ => {}
                }
                if Rows::selected_index(&command).is_some() {
                    self.pending_reveal = None;
                }
                if let Some((index, trigger)) = Rows::activated(&command) {
                    let searching = self.tree.list.searching();
                    self.activate(index, store, ui, fx);
                    self.persist(store);
                    match trigger {
                        // The deliberate pick ends the search in the
                        // same stroke.
                        ActivateTrigger::Enter if searching => {
                            return self.perform(
                                store,
                                ui,
                                TreeCommand::Rows(ListKeyCommand::Clear),
                                fx,
                            );
                        }
                        ActivateTrigger::Enter | ActivateTrigger::Click => {}
                    }
                }
                fx.scope(TreeCommand::Rows, |fx| {
                    self.tree.list.perform(store, ui, command, fx)
                });
            }
            TreeCommand::Retheme => {
                self.tree
                    .list
                    .inner_mut()
                    .set_selection_style(hikit::rows::selection_style(store));
            }
            TreeCommand::Listed { parent, entries } => {
                let landed = self.tree.splice_listing(parent.clone(), entries, store, ui);

                for gone in landed
                    .removed
                    .iter()
                    .filter(|location| location.kind().is_directory())
                {
                    self.drop_watches_under(gone, fx);
                }
                // A compact row lists the next member of its chain.
                if let Some(next) = landed.next {
                    self.tree.pending.insert_mut(next.clone());
                    self.open_folder(next, store, fx);
                }

                self.drive_reveal(store, fx);
            }
            TreeCommand::Watched {
                parent,
                subscription,
            } => {
                // WATCH FIRST, THEN LIST: the host's watcher
                // baselines the folder at creation, so a listing
                // taken before the watch stands can go stale in the
                // gap. The watch landing is what lists — the first
                // listing is born covered. A host that refuses the
                // watch (`None`) still lists, unwatched.
                if let Some(subscription) = subscription {
                    self.tree.watches.insert_mut(parent.clone(), subscription);
                    self.tree
                        .by_subscription
                        .insert_mut(subscription, parent.clone());
                }
                let _ = fx.push(self.list_effect(parent));
            }
            TreeCommand::WatchesDied(subscriptions) => {
                // The watches ended with their connection. Forget
                // them and RE-OPEN each folder still shown — the
                // same watch-first road a fresh expand takes, so
                // the refresh re-subscribes and re-lists in one
                // motion.
                for subscription in subscriptions {
                    let Some(parent) = self.tree.by_subscription.get(&subscription).cloned() else {
                        continue;
                    };
                    self.tree.watches.remove_mut(&parent);
                    self.tree.by_subscription.remove_mut(&subscription);
                    if self.tree.is_visible(&parent) && !self.tree.pending.contains(&parent) {
                        self.tree.pending.insert_mut(parent.clone());
                        self.open_folder(parent, store, fx);
                    }
                }
            }
            TreeCommand::Changed(subscriptions) => {
                for subscription in subscriptions {
                    let Some(parent) = self.tree.by_subscription.get(&subscription).cloned() else {
                        continue;
                    };

                    if !self.tree.pending.contains(&parent) {
                        self.tree.pending.insert_mut(parent.clone());
                        let _ = fx.push(self.list_effect(parent));
                    }
                }
            }
            TreeCommand::SyncRoots { missing, stale } => {
                for root in &stale {
                    self.remove_root(root, fx);
                }
                self.tree.ensure_roots(&missing, store, ui);
            }
            TreeCommand::Edit(command) => {
                let Some(edit) = self.edit.as_mut() else {
                    return;
                };
                fx.scope(TreeCommand::Edit, |fx| {
                    edit.input.perform(store, ui, command, fx)
                });
            }
            TreeCommand::CommitEdit => {
                self.commit_edit(fx);
            }
            TreeCommand::CancelEdit => {
                self.abort_edit();
            }
            TreeCommand::Mutated { parent, select, ok } => {
                if !ok {
                    eprintln!("[hifiles] file operation failed under {parent:?}");
                }
                if let Some(select) = select {
                    self.pending_reveal = Some(select);
                }
                // The relist is the one truth either way — a success
                // shows the outcome, a failure resyncs the rows.
                if !self.tree.pending.contains(&parent) {
                    self.tree.pending.insert_mut(parent.clone());
                    let _ = fx.push(self.list_effect(parent));
                }
            }
            TreeCommand::Dispatched(result) => {
                if let Err(error) = result {
                    eprintln!("[hifiles] session folder removal failed: {error}");
                }
            }
            TreeCommand::Dismiss => {
                self.request = Some(ModalRequest::Close);
            }
            TreeCommand::Follow {
                location,
                generation,
            } => {
                self.followed = generation;
                let standing = self
                    .tree
                    .list
                    .inner()
                    .cursor()
                    .is_some_and(|held| held == &location);
                if !standing {
                    self.pending_reveal = Some(location);
                    self.drive_reveal(store, fx);
                }
            }
        };

        self.persist(store);
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        imba::layout::laid(move |_arena: &'a Arena, constraints: Constraints| {
            // SCROLLER-FREE: the view lays its content height; the
            // scroll sits where the view is MOUNTED — the workbench
            // pane's ScrollView, a native shell's scroller. Reveals
            // ride the regular result chain to whichever it is.
            let theme = editor::env::Themes::of(store);
            let files = theme.part(crate::chrome::FilesChrome::KEY);
            let rows_top = files.tree_top;
            // A panning scroll gives no width limit: the list then
            // answers the width of its widest row, and the tree
            // takes that width.
            let rows = imba::layout::Layout::layout(
                self.tree.list.display(arena, store, ui),
                arena,
                match constraints.open_width() {
                    true => Constraints {
                        min: Size::new(constraints.min.width.max(1.0), 0.0),
                        max: Size::new(constraints.max.width, f32::INFINITY),
                    },
                    false => Constraints {
                        min: Size::new(constraints.max.width.max(1.0), 0.0),
                        max: Size::new(constraints.max.width.max(1.0), f32::INFINITY),
                    },
                },
            )
            .map(TreeCommand::Rows);
            let width = imba::Thunk::size(&rows).width;
            let size = Size::new(width, imba::Thunk::size(&rows).height + rows_top);
            let mut overlay = container(arena, size);
            overlay.place(0.0, rows_top, rows);

            // The key table lives in the controller's own overlay;
            // the surface keeps only its dismissal and retheme.
            let searching = self.tree.list.searching();
            let editing = self.edit.is_some();
            let keymap =
                leaf::<TreeCommand>(size.width, size.height).event(move |_arena, event, _size| {
                    if editing {
                        return match event {
                            Event::KeyDown {
                                key: InputKey::Enter,
                                ..
                            } => EventResult::command(TreeCommand::CommitEdit),
                            Event::KeyDown {
                                key: InputKey::Escape,
                                ..
                            } => EventResult::command(TreeCommand::CancelEdit),
                            Event::ThemeChanged => EventResult::command(TreeCommand::Retheme),
                            _ => EventResult::Ignored,
                        };
                    }
                    match event {
                        Event::KeyDown {
                            key: InputKey::Escape,
                            ..
                        } if !searching => EventResult::command(TreeCommand::Dismiss),

                        Event::ThemeChanged => EventResult::command(TreeCommand::Retheme),
                        _ => EventResult::Ignored,
                    }
                });
            overlay.place(0.0, 0.0, keymap);

            // The CURRENT row stands in its own words over the wash:
            // the name in the title weight, the LIVE dot hanging left
            // of it. The list's rows are shared ropes that never learn
            // the cursor, so the mark is derived here, per frame.
            let edited = self
                .edit
                .as_ref()
                .map(|edit| self.tree.row_key(edit.row_key()).clone());
            if let Some((index, location)) = self
                .tree
                .list
                .inner()
                .cursor_index()
                .and_then(|index| Some((index, self.tree.list.inner().key_at(index)?.clone())))
            {
                if edited.as_ref() != Some(&location) {
                    if let Some((top, height)) = self.tree.list.inner().row_span(index) {
                        let depth = self.tree.list.inner().depth_at(index) as f32;
                        overlay.place(
                            0.0,
                            rows_top + top,
                            CurrentRow::new(store, ui, &self.tree.members(&location), depth)
                                .layout(arena, Constraints::tight(Size::new(width, height))),
                        );
                    }
                }
            }

            // The inline rename/create: a BARE input in the place of
            // the name, a hairline under it — no well.
            let edit_row = self.edit.as_ref().and_then(|edit| {
                let row = self.tree.row_key(edit.row_key());
                let index = self.tree.list.inner().row_range(row)?.start;
                let (top, height) = self.tree.list.inner().row_span(index)?;
                Some((edit, row, index, top, height))
            });
            if let Some((edit, row, index, top, height)) = edit_row {
                let window = theme.part(::editor::theme::WindowChrome::KEY);
                let depth = self.tree.list.inner().depth_at(index) as f32;
                // A rename hides the label of the row under the wash.
                // The members of a compact row that stand before the
                // renamed one show again, and the input follows them.
                let members = self.tree.members(row);
                let before = members
                    .iter()
                    .position(|member| member == edit.row_key())
                    .unwrap_or(0);
                let lead = &members[..before];
                let lead_width = CurrentRow::new(store, ui, lead, depth).names_width(arena);
                if matches!(edit.target, EditTarget::Rename(_)) {
                    overlay.place(
                        0.0,
                        rows_top + top,
                        CurrentRow::new(store, ui, lead, depth)
                            .layout(arena, Constraints::tight(Size::new(width, height))),
                    );
                }
                let x = text_x(store, depth) + lead_width;
                let field_width = (size.width - x - window.side_trailing).max(1.0);
                let field_height = edit.input.content_height().clamp(1.0, height);
                let input =
                    imba::layout::laid(move |arena: &'a Arena, constraints: Constraints| {
                        imba::layout::Layout::layout(
                            edit.input.display(arena, store, ui),
                            arena,
                            Constraints::tight(Size::new(
                                constraints.max.width.max(1.0),
                                field_height,
                            )),
                        )
                        .map(TreeCommand::Edit)
                        .focus_scope(true)
                    })
                    .align(imba::layout::Alignment::CenterStart)
                    .height(height);
                overlay.place(
                    x,
                    rows_top + top,
                    hikit::ui::Hairline::new(files.field_rule.0).bottom().wrap(
                        input.layout(arena, Constraints::tight(Size::new(field_width, height))),
                    ),
                );
            }

            let watched = self.tree.by_subscription.clone();
            let inner = overlay.event(move |_arena, event, _size| match event {
                Event::UserEvent(payload) => {
                    if let Some(changed) = payload.downcast_ref::<documents::watch::FilesChanged>()
                    {
                        let ours: Vec<documents::watch::Subscription> = changed
                            .0
                            .iter()
                            .copied()
                            .filter(|subscription| watched.contains_key(subscription))
                            .collect();
                        return match ours.is_empty() {
                            true => EventResult::Ignored,
                            false => EventResult::command(TreeCommand::Changed(ours)),
                        };
                    }
                    if let Some(died) = payload.downcast_ref::<documents::watch::WatchesDied>() {
                        let ours: Vec<documents::watch::Subscription> = died
                            .0
                            .iter()
                            .copied()
                            .filter(|subscription| watched.contains_key(subscription))
                            .collect();
                        return match ours.is_empty() {
                            true => EventResult::Ignored,
                            false => EventResult::command(TreeCommand::WatchesDied(ours)),
                        };
                    }
                    EventResult::Ignored
                }
                _ => EventResult::Ignored,
            });

            // Folders join AND leave the session while the dock
            // stands open — the paint gate folds the drift in as
            // soon as the channel mirror carries it, and closes
            // itself once the roots match.
            let folders = (self.folders)(store);
            let missing_roots: Vec<ResourceLocation> = folders
                .iter()
                .filter(|folder| !self.tree.is_visible(folder))
                .cloned()
                .collect();
            let stale_roots = stale_roots(self.tree.list.inner(), &folders);
            let editing = self.edit.is_some();
            inner.wrap(move |inner| FollowShell {
                inner,
                missing_roots,
                stale_roots,
                editing,
            })
        })
    }
}

/// A ramp-shaped role the tab owns (the folder's name, the filter),
/// resolved on the chrome face.
fn role_style(
    ui: &UiCtx,
    role: &editor::theme::TypeRole,
    color: gfx::Color,
) -> hikit::ui::TextStyle {
    hikit::ui::TextStyle {
        font: hikit::fonts::role_font(ui, role),
        color,
        tracking: role.tracking,
        shaper: imba::layout::TextShaper::of(ui),
    }
}

/// Where a row's label stands at `depth`: the column's text edge
/// (never short of the tree frame's own inset), one indent per level.
fn text_x(store: &Store, depth: f32) -> f32 {
    let theme = editor::env::Themes::of(store);
    let tree = &theme.part(::hikit::chrome::TreeChrome::KEY);
    theme
        .part(::editor::theme::WindowChrome::KEY)
        .side_text_edge
        .max(tree.text_x)
        + depth * tree.indent
}

/// The cursor's row restated over the selection wash: the name in
/// the title weight and brightest ink, a directory's dim "/" kept.
/// The wash alone says "current" — no mark.
struct CurrentRow {
    /// A name and the dim "/" after it, for each directory of the
    /// row. A file is one name with no "/".
    parts: Vec<(imba::layout::Text, Option<imba::layout::Text>)>,
    lead: f32,
    wash: gfx::Color,
}

impl CurrentRow {
    /// `members` are the directories of a compact row, or the one
    /// location of a plain row.
    fn new(store: &Store, ui: &UiCtx, members: &[ResourceLocation], depth: f32) -> Self {
        let theme = editor::env::Themes::of(store);
        let files = theme.part(crate::chrome::FilesChrome::KEY);
        let ink = theme.part(::editor::theme::InkChrome::KEY);
        let tree = theme.part(::hikit::chrome::TreeChrome::KEY);
        let row = hikit::ui::row(store, ui).sized(tree.font_size);
        let name = role_style(ui, &files.current, ink.ink_bright.0);
        let slash = row.colored(ink.ink_3.0);
        Self {
            parts: members
                .iter()
                .map(|member| {
                    (
                        hikit::ui::text(&name, member.name()),
                        member
                            .kind()
                            .is_directory()
                            .then(|| hikit::ui::text(&slash, "/")),
                    )
                })
                .collect(),
            lead: text_x(store, depth),
            wash: ink.selected.0,
        }
    }
}

impl CurrentRow {
    fn names<'a, Command: 'a>(
        parts: Vec<(imba::layout::Text, Option<imba::layout::Text>)>,
        arena: &'a Arena,
    ) -> imba::layout::Row<'a, Command> {
        parts
            .into_iter()
            .fold(imba::layout::Row::new(arena), |row, (name, slash)| {
                let row = row.child_by_baseline(name);
                match slash {
                    Some(slash) => row.child_by_baseline(slash),
                    None => row,
                }
            })
    }

    /// The width of the names and their "/", without the lead.
    fn names_width(self, arena: &Arena) -> f32 {
        let names: imba::ThunkBox<'_, ()> = Self::names(self.parts, arena).layout(
            arena,
            Constraints {
                min: Size::default(),
                max: Size::new(f32::INFINITY, f32::INFINITY),
            },
        );
        imba::Thunk::size(&names).width
    }
}

impl imba::layout::LayoutValue for CurrentRow {}

impl<'a, Command: 'a> imba::layout::Layout<'a, Command> for CurrentRow {
    fn layout(self, arena: &'a Arena, constraints: Constraints) -> imba::ThunkBox<'a, Command> {
        Self::names(self.parts, arena)
            .weighted(1.0, imba::layout::Fill::new().height(0.0))
            .pad_insets(imba::layout::Insets {
                left: self.lead,
                ..Default::default()
            })
            .align(imba::layout::Alignment::CenterStart)
            .backdrop(hikit::ui::ground(self.wash))
            .layout(arena, constraints)
    }
}

struct FollowShell<Inner> {
    inner: Inner,
    missing_roots: Vec<ResourceLocation>,
    stale_roots: Vec<ResourceLocation>,

    /// An inline edit rides — an unfocused paint is its focus loss.
    editing: bool,
}

impl<'a, Inner: Widget<'a, TreeCommand>> Widget<'a, TreeCommand> for FollowShell<Inner> {
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, TreeCommand>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<TreeCommand> {
        let mut result = self.inner.handle_event(arena, event, viewport);
        if matches!(event, Event::Paint { .. }) {
            if !self.missing_roots.is_empty() || !self.stale_roots.is_empty() {
                result = result.merge(EventResult::command(TreeCommand::SyncRoots {
                    missing: self.missing_roots.clone(),
                    stale: self.stale_roots.clone(),
                }));
            }
            if let Event::Paint { focused: false, .. } = event {
                if self.editing {
                    result = result.merge(EventResult::command(TreeCommand::CancelEdit));
                }
            }
        }
        result
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, TreeCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}

impl ModalView for SessionTreeView {
    fn clone_modal(&self) -> Box<dyn ModalView> {
        Box::new(self.clone())
    }

    fn take_request(&mut self) -> Option<ModalRequest> {
        self.request.take()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests;
