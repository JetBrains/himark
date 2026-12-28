// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The workbench as DATA (docs/scripting-api.md, "Workbench
//! surface"): a [`Snapshot`] reads the windows, their panes and the
//! open documents, one member at a time; an [`Operation`] lists the
//! palette's commands, runs one, or opens a place. Reads are the
//! state the windows paint from, and operations take the roads a
//! user's gesture takes.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use ahp_wire::SessionId;
use documents::OpenDocuments;
use imba::command::{Fx, OneShot, Verb};
use imba::store::{Id, Store};
use imba::ui::UiCtx;
use serde_json::{json, Value};
use workbench::window::{LayerFocus, Window, WindowId, Windows};
use workbench::workbench_node::{PaneSlot, WorkbenchNode};

use crate::place_codecs::PlaceCodecs;

/// How an operation answers: once, when the client has taken it.
pub type OnDone = hiahp::api::OnDone;

/// The workbench at one moment: the store, a persistent value, and
/// the window the reader acts in. Nothing is read until a node of
/// [`Snapshot::value`] is asked, on whatever thread asks.
pub struct Snapshot {
    store: Store,
    focused: Option<WindowId>,
    /// What a reader can tell of each window, taken the first time
    /// this capture is compared.
    windows: std::sync::OnceLock<Vec<workbench::summary::Summary>>,
}

/// On the UI thread, and it walks NOTHING: the store's clone is one
/// reference count on the root of its persistent map, whatever the
/// number of windows, panes and documents. Every node below reads
/// through that clone when it is asked — the `Windows` component for
/// a window, an `OpenDocuments` row for a document — so a member the
/// reader never asks for is never looked at.
pub fn capture(store: &Store, _ui: &UiCtx) -> Snapshot {
    Snapshot {
        store: store.clone(),
        focused: None,
        windows: std::sync::OnceLock::new(),
    }
}

impl Snapshot {
    /// Names the window the reader acts in (a script's: the one it
    /// was run in) — `focusedWindow`. The store holds no such fact,
    /// so the snapshot has none until the caller gives it.
    pub fn focused(self, window: WindowId) -> Self {
        Self {
            focused: Some(window),
            ..self
        }
    }

    /// `WorkbenchState` of docs/scripting-api.md: the root record the
    /// script reads, every member on demand.
    pub fn value(&self) -> hisnapshot::Value {
        hisnapshot::Value::node(Root {
            store: self.store.clone(),
            focused: self.focused,
        })
    }

    /// False whenever the two captures could read differently. Runs
    /// where the reader is, off the UI thread, and costs the UI
    /// thread nothing: documents compare by the count their write
    /// doors keep (`OpenDocuments::read_revision`: opened, closed,
    /// edited, saved or moved, in any collection), windows by what a
    /// reader can tell of each (`Summary`), taken from each capture's
    /// own store once — a walk of the windows' pane trees, bounded by
    /// what is on screen. A paint, a scroll or an animation changes
    /// neither.
    pub fn same(&self, other: &Snapshot) -> bool {
        self.focused == other.focused
            && OpenDocuments::read_revision(&self.store)
                == OpenDocuments::read_revision(&other.store)
            && self.windows() == other.windows()
    }

    fn windows(&self) -> &[workbench::summary::Summary] {
        self.windows.get_or_init(|| Windows::summaries(&self.store))
    }

    /// The whole walk; the tests' oracle.
    pub fn json(&self) -> Value {
        hisnapshot::materialize(&self.value())
    }
}

fn object(fields: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?)))
            .collect(),
    )
}

struct Root {
    store: Store,
    focused: Option<WindowId>,
}

impl hisnapshot::Node for Root {
    fn keys(&self) -> Vec<&'static str> {
        self.focused
            .map(|_| "focusedWindow")
            .into_iter()
            .chain(["windows", "documents"])
            .collect()
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        match key {
            "focusedWindow" => self
                .focused
                .map(|window| hisnapshot::Value::json(window.raw())),
            "windows" => Some(hisnapshot::Value::node(WindowList {
                store: self.store.clone(),
            })),
            "documents" => Some(hisnapshot::Value::node(DocumentList {
                store: self.store.clone(),
                collections: OnceLock::new(),
            })),
            _ => None,
        }
    }
}

/// The windows in id order (`Windows::nth`).
struct WindowList {
    store: Store,
}

impl hisnapshot::Node for WindowList {
    fn len(&self) -> Option<usize> {
        Some(self.store.get::<Windows>().map_or(0, Windows::count))
    }

    fn at(&self, index: usize) -> Option<hisnapshot::Value> {
        let (id, _) = self.store.get::<Windows>()?.nth(index)?;
        Some(hisnapshot::Value::node(WindowRecord {
            store: self.store.clone(),
            id,
        }))
    }
}

/// One window; a field is computed when it is asked. `panes` and
/// `chat` are JSON: bounded by what one window shows.
struct WindowRecord {
    store: Store,
    id: WindowId,
}

const WINDOW_KEYS: [&str; 10] = [
    "id",
    "size",
    "session",
    "focus",
    "focusedPane",
    "panes",
    "chat",
    "dock",
    "drawer",
    "modal",
];

impl WindowRecord {
    fn window(&self) -> Option<&Window> {
        Windows::window_ref(&self.store, self.id)
    }

    fn field(&self, window: &Window, key: &str) -> Option<Value> {
        let store = &self.store;
        let workbench = window.workbench();
        let home = || crate::workspace::entity_session(window);
        match key {
            "id" => Some(self.id.raw().into()),
            "size" => {
                let size = window.viewport_size();
                Some(json!([size.width.0, size.height.0]))
            }
            "session" => Some(crate::place_codecs::session_json(store, &home())),
            "focus" => Some(focus(window).into()),
            "focusedPane" => {
                let focused = workbench
                    .chat()
                    .filter(|_| workbench.chat_focused())
                    .map(|chat| chat.slot())
                    .unwrap_or_else(|| workbench.root.focused_slot());
                Some(focused.panel_id().raw().into())
            }
            "panes" => Some(node_json(store, &home(), &workbench.root)),
            "chat" => workbench.chat().map(|chat| {
                object(pane_fields(store, &home(), chat.slot()).into_iter().chain([
                    ("fronted", Some(workbench.chat_fronted().into())),
                    ("minimized", Some(workbench.chat_minimized().into())),
                ]))
            }),
            "dock" => window.dock_owner().map(|owner| json!({ "owner": owner })),
            "drawer" => window.side_panel_side().map(|side| {
                json!({ "side": match side {
                    workbench::columns::DrawerSide::Left => "left",
                    workbench::columns::DrawerSide::Right => "right",
                } })
            }),
            // A modal has no place of its own to report.
            "modal" => window.has_modal().then(|| json!({})),
            _ => None,
        }
    }
}

/// Is the field there, without computing it.
fn present(window: &Window, key: &str) -> bool {
    match key {
        "chat" => window.workbench().chat().is_some(),
        "dock" => window.dock_owner().is_some(),
        "drawer" => window.side_panel_side().is_some(),
        "modal" => window.has_modal(),
        _ => true,
    }
}

impl hisnapshot::Node for WindowRecord {
    fn keys(&self) -> Vec<&'static str> {
        self.window()
            .map(|window| {
                WINDOW_KEYS
                    .into_iter()
                    .filter(|key| present(window, key))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        self.field(self.window()?, key).map(hisnapshot::Value::Json)
    }
}

/// Where the keyboard is: the modal while one stands, else the
/// drawer, else the layer the window remembers.
fn focus(window: &Window) -> &'static str {
    match (
        window.has_modal(),
        window.has_side_panel(),
        window.layer_focus(),
    ) {
        (true, _, _) => "modal",
        (false, true, _) => "drawer",
        (false, false, LayerFocus::Toolbar) => "toolbar",
        (false, false, LayerFocus::Content) => "content",
        (false, false, LayerFocus::Dock) => "dock",
    }
}

fn node_json(store: &Store, home: &SessionId, node: &WorkbenchNode) -> Value {
    match node {
        WorkbenchNode::Leaf(slot) => object(pane_fields(store, home, slot)),
        WorkbenchNode::Split(split) => object([
            (
                "split",
                Some(
                    match split.arrangement() {
                        imba::split::Arrangement::Row => "row",
                        imba::split::Arrangement::Column => "column",
                    }
                    .into(),
                ),
            ),
            ("ratio", Some(split.ratio().into())),
            ("first", Some(node_json(store, home, split.first()))),
            ("second", Some(node_json(store, home, split.second()))),
        ]),
    }
}

fn pane_fields(
    store: &Store,
    home: &SessionId,
    slot: &PaneSlot,
) -> [(&'static str, Option<Value>); 6] {
    let panel = &slot.panel.panel;
    let (back, forward) = slot.history_depths();
    [
        ("id", Some(slot.panel_id().raw().into())),
        ("title", Some(panel.title(store).into())),
        ("subtitle", panel.subtitle(store).map(Value::from)),
        (
            "place",
            panel
                .navigation_location(store)
                .and_then(|place| PlaceCodecs::encode(store, home, &place)),
        ),
        ("back", Some(back.into())),
        ("forward", Some(forward.into())),
    ]
}

/// Every open document of the sessions the windows hold, each
/// collection once.
///
/// The order: the collections as the windows hold them (windows in
/// id order, a window's shown session before its stashed ones, a
/// collection at its first holder), each collection in its own
/// listing order (`OpenDocuments::nth`: registration order, a closed
/// document's place taken by the one registered last). Both are read
/// from the snapshot's store, a value no later write reaches, so an
/// index names the same document for as long as the snapshot lives.
struct DocumentList {
    store: Store,
    /// Each collection with the number of documents listed up to its
    /// end. Built by the first `len` or `at`: one pass over the
    /// sessions the windows hold — not over documents or panes.
    collections: OnceLock<Vec<(Id<OpenDocuments>, usize)>>,
}

impl DocumentList {
    fn collections(&self) -> &[(Id<OpenDocuments>, usize)] {
        self.collections.get_or_init(|| {
            let store = &self.store;
            let windows = store.get::<Windows>();
            let mut seen = HashSet::new();
            (0..windows.map_or(0, Windows::count))
                .filter_map(|index| windows?.nth(index))
                .flat_map(|(_, window)| window.workspaces().map(|workspace| workspace.documents()))
                .filter(|documents| seen.insert(*documents))
                .scan(0, |end, documents| {
                    *end += store.entity(documents).map_or(0, OpenDocuments::count);
                    Some((documents, *end))
                })
                .collect()
        })
    }
}

impl hisnapshot::Node for DocumentList {
    fn len(&self) -> Option<usize> {
        Some(self.collections().last().map_or(0, |(_, end)| *end))
    }

    fn at(&self, index: usize) -> Option<hisnapshot::Value> {
        let collections = self.collections();
        let at = collections.partition_point(|(_, end)| *end <= index);
        let (documents, _) = collections.get(at)?;
        let start = at.checked_sub(1).map_or(0, |before| collections[before].1);
        let (id, open) = self.store.entity(*documents)?.nth(index - start)?;
        Some(hisnapshot::Value::Json(object([
            ("id", Some(id.raw().into())),
            (
                "location",
                open.location().map(|location| {
                    crate::place_codecs::location_string(&self.store, location).into()
                }),
            ),
            ("revision", Some(open.document().revision().into())),
            ("dirty", Some(open.modified().into())),
        ])))
    }
}

/// What a script does to the workbench. `window` omitted is the
/// window that has focus.
#[derive(serde::Deserialize, Clone, Debug)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Operation {
    /// What the palette offers at the window's focus: `[{id, name}]`.
    Commands { window: Option<u64> },
    /// Run one of those commands: `false` when none has that id.
    Run {
        command: String,
        window: Option<u64>,
    },
    /// Hand a place to the shell: `false` when it declines.
    Open { place: Value, window: Option<u64> },
}

impl Operation {
    fn window(&self) -> Option<u64> {
        match self {
            Operation::Commands { window }
            | Operation::Run { window, .. }
            | Operation::Open { window, .. } => *window,
        }
    }
}

/// Runs on the UI thread; `done` is called exactly once. With a
/// window named, it is called before this returns. Without, the
/// operation waits as an app request for the next command with a
/// window bound, the way a followed link does.
pub fn perform(store: &mut Store, ui: &UiCtx, operation: Operation, done: OnDone, fx: &mut Fx<'_>) {
    match operation.window().map(WindowId::from_raw) {
        Some(window) => done(perform_at(store, ui, window, &operation, fx)),
        None => himark::commands::AppRequests::push(
            store,
            Arc::new(AtBoundWindow {
                operation,
                done: OneShot::new(done),
            }),
        ),
    }
}

fn perform_at(
    store: &mut Store,
    ui: &UiCtx,
    window: WindowId,
    operation: &Operation,
    fx: &mut Fx<'_>,
) -> Result<Value, String> {
    let home = Windows::window_ref(store, window)
        .map(crate::workspace::entity_session)
        .ok_or_else(|| format!("no window {}", window.raw()))?;
    match operation {
        Operation::Commands { .. } => Ok(crate::app::palette_commands(store, ui, window)
            .into_iter()
            .map(|command| json!({ "id": command.id, "name": command.name }))
            .collect()),
        Operation::Run { command, .. } => {
            // The palette's own road: the picked command rides the
            // verb lane as a shell payload.
            let picked = crate::app::palette_commands(store, ui, window)
                .into_iter()
                .find(|offered| offered.id == command)
                .map(|offered| fx.follow_up(Verb::shell(Box::new(offered.command))));
            Ok(picked.is_some().into())
        }
        Operation::Open { place, .. } => {
            let place = PlaceCodecs::decode(store, &home, place)?;
            let shell = store.get::<himark::himark::InstalledShell>().cloned();
            let origin = himark::bridge::ViewBridgeId::from_raw(window.raw());
            Ok(shell
                .is_some_and(|shell| shell.0.navigate(origin, place, store, ui, fx))
                .into())
        }
    }
}

/// An operation that named no window, waiting for the bindings of
/// the command that drains it.
struct AtBoundWindow {
    operation: Operation,
    done: OneShot<OnDone>,
}

impl himark::commands::HimarkCommand for AtBoundWindow {
    fn id(&self) -> &'static str {
        "workbench.perform-operation"
    }

    fn name(&self) -> String {
        "Perform Workbench Operation".to_owned()
    }

    fn perform(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(done) = self.done.take() else {
            return;
        };
        done(match bound.bound::<WindowId>().copied() {
            Some(window) => fx.scope(himark::app::AppCommand::Verb, |fx| {
                perform_at(store, ui, window, &self.operation, fx)
            }),
            None => Err("no window has focus".to_owned()),
        });
    }
}
