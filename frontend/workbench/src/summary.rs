// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! What a reader of a window can tell apart (the scripting snapshot:
//! size, session, focus, the pane tree with each pane's title, place
//! and history depths, chat, dock, drawer, modal) — and nothing a
//! paint, a scroll or an animation moves. Two captures of the
//! workbench read the same when their windows' summaries are equal.
//!
//! Taking one walks a window's pane tree. It is taken by the reader,
//! off the UI thread, from its own capture of the store — never on a
//! window's write.

use gfx::Size;
use imba::store::Store;

use crate::columns::DrawerSide;
use crate::window::{LayerFocus, Window, Workspace};
use crate::workbench_node::{PaneSlot, PanelId, WorkbenchNode};

#[derive(PartialEq)]
pub struct Summary {
    size: Size,
    /// The shown workspace, then the stashed ones: the session a
    /// reader is told, and the document collections it lists.
    workspaces: Vec<Held>,
    focus: LayerFocus,
    modal: bool,
    drawer: Option<DrawerSide>,
    dock: Option<&'static str>,
    chat: Option<Chat>,
    focused: PanelId,
    panes: Tree,
}

impl Summary {
    pub fn of(store: &Store, window: &Window) -> Self {
        let workbench = window.workbench();
        Self {
            size: window.viewport_size(),
            workspaces: window
                .workspaces()
                .map(|workspace| Held(workspace.clone_workspace()))
                .collect(),
            focus: window.layer_focus(),
            modal: window.has_modal(),
            drawer: window.side_panel_side(),
            dock: window.dock_owner(),
            chat: workbench.chat().map(|chat| Chat {
                pane: Pane::of(store, chat.slot()),
                focused: workbench.chat_focused(),
                fronted: workbench.chat_fronted(),
                minimized: workbench.chat_minimized(),
            }),
            focused: workbench.root.focused_slot().panel_id(),
            panes: Tree::of(store, &workbench.root),
        }
    }
}

struct Held(Box<dyn Workspace>);

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        self.0.same(other.0.as_ref())
    }
}

#[derive(PartialEq)]
struct Chat {
    pane: Pane,
    focused: bool,
    fronted: bool,
    minimized: bool,
}

#[derive(PartialEq)]
enum Tree {
    Pane(Pane),
    Split {
        arrangement: imba::split::Arrangement,
        ratio: f32,
        first: Box<Tree>,
        second: Box<Tree>,
    },
}

impl Tree {
    fn of(store: &Store, node: &WorkbenchNode) -> Self {
        match node {
            WorkbenchNode::Leaf(slot) => Tree::Pane(Pane::of(store, slot)),
            WorkbenchNode::Split(split) => Tree::Split {
                arrangement: split.arrangement(),
                ratio: split.ratio(),
                first: Box::new(Tree::of(store, split.first())),
                second: Box::new(Tree::of(store, split.second())),
            },
        }
    }
}

#[derive(PartialEq)]
struct Pane {
    id: PanelId,
    title: String,
    subtitle: Option<String>,
    place: Place,
    history: (usize, usize),
}

impl Pane {
    fn of(store: &Store, slot: &PaneSlot) -> Self {
        let panel = &slot.panel.panel;
        Self {
            id: slot.panel_id(),
            title: panel.title(store),
            subtitle: panel.subtitle(store),
            place: Place(panel.navigation_location(store)),
            history: slot.history_depths(),
        }
    }
}

struct Place(Option<hikit::navigation::NavigationLocation>);

impl PartialEq for Place {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(place), Some(other)) => place.same(other),
            (None, None) => true,
            _ => false,
        }
    }
}
