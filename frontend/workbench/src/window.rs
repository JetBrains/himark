// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Pt, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    dyn_view::DynView as _,
    effect::Effects,
    event::{Event, EventResult},
    store::Store,
    ui::UiCtx,
    Thunk, View, Widget,
};

use imba::scroll::ScrollView;

use crate::workbench::panel_width;

use crate::workbench::Workbench;
use crate::workbench::WorkbenchCommand;
use crate::workbench_node::Panel;
use crate::workbench_node::WorkbenchNode;
use documents::entity_view::EditorIdView;
use hikit::modal::ModalRequest;
use hikit::modal::ModalView;

#[derive(Clone)]
pub enum WindowCommand {
    Base(WorkbenchCommand),

    Toolbar(crate::toolbar::ToolbarCommand),

    Side(imba::dyn_view::DynCommand),

    Dock(imba::dyn_view::DynCommand),
    Modal(imba::dyn_view::DynCommand),

    SideFocusLost,

    Focus(LayerFocus),
}

impl std::fmt::Display for WindowCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WindowCommand::Base(command) => command.fmt(out),
            WindowCommand::Toolbar(command) => command.fmt(out),
            WindowCommand::Side(command) => command.fmt(out),
            WindowCommand::Dock(command) => command.fmt(out),
            WindowCommand::Modal(command) => command.fmt(out),
            WindowCommand::SideFocusLost => out.write_str("side focus lost"),
            WindowCommand::Focus(_) => out.write_str("layer focus"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LayerFocus {
    Toolbar,
    Content,

    Dock,
}

#[derive(Clone)]
struct Layers {
    toolbar: crate::toolbar::Toolbar,

    focus: LayerFocus,
    workbench: Workbench,

    side: Option<crate::drawer::Drawer>,
    modal: Option<Box<dyn ModalView>>,
}

impl View for Layers {
    type Command = WindowCommand;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: WindowCommand,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        match command {
            WindowCommand::Base(command) => fx.scope(WindowCommand::Base, |fx| {
                self.workbench.perform(store, ui, command, fx)
            }),
            WindowCommand::Toolbar(crate::toolbar::ToolbarCommand::RollAwayChat) => {
                fx.scope(WindowCommand::Base, |fx| {
                    self.workbench
                        .perform(store, ui, WorkbenchCommand::MaximizeTree, fx)
                })
            }
            WindowCommand::Toolbar(command) => fx.scope(WindowCommand::Toolbar, |fx| {
                self.toolbar.perform(store, ui, command, fx)
            }),
            WindowCommand::Side(command) => {
                if let Some(side) = &mut self.side {
                    fx.scope(WindowCommand::Side, |fx| {
                        imba::dyn_view::DynView::perform_dyn(side, store, ui, command, fx)
                    });
                }
            }
            WindowCommand::Dock(command) => {
                fx.scope(WindowCommand::Dock, |fx| {
                    self.workbench.perform_dock(store, ui, command, fx)
                });
            }
            WindowCommand::Modal(command) => {
                if let Some(modal) = &mut self.modal {
                    fx.scope(WindowCommand::Modal, |fx| {
                        modal.as_mut().perform_dyn(store, ui, command, fx)
                    });
                }
            }
            WindowCommand::SideFocusLost => {
                if let Some(side) = &mut self.side {
                    side.focus_lost();
                }
            }
            WindowCommand::Focus(focus) => {
                self.focus = focus;
            }
        }
    }

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, WindowCommand> {
        use imba::event::EventResult;
        use imba::focus::FocusData;
        let focus = self.focus;

        let toolbar = self
            .toolbar
            .focus_data(store, ui)
            .map(WindowCommand::Toolbar);
        let modal = self.modal.as_ref().map(|modal| {
            modal
                .as_ref()
                .focus_data_dyn(store, ui)
                .map(WindowCommand::Modal)
        });
        let side = self
            .side
            .as_ref()
            .map(|side| side.focus_data_dyn(store, ui).map(WindowCommand::Side));
        let dock = self
            .workbench
            .dock()
            .map(|dock| dock.focus_data_dyn(store, ui).map(WindowCommand::Dock));
        let base = self
            .workbench
            .focus_data(store, ui)
            .map(WindowCommand::Base);
        let has_modal = modal.is_some();
        let has_side = side.is_some();

        let mut commands = Vec::new();
        let mut modal = modal.unwrap_or_default();
        let mut side = side.unwrap_or_default();
        let mut dock = dock.unwrap_or_default();
        let mut toolbar = toolbar;
        let mut base = base;
        if has_modal {
            if focus == LayerFocus::Toolbar {
                commands.append(&mut toolbar.commands);
            }
            commands.append(&mut modal.commands);
        } else {
            commands.append(&mut side.commands);
            if focus == LayerFocus::Dock {
                commands.append(&mut dock.commands);
            }
            commands.append(&mut base.commands);
            if focus != LayerFocus::Dock {
                commands.append(&mut dock.commands);
            }
        }

        fn try_key<C>(
            handler: &mut Option<imba::focus::KeyHandler<'_, C>>,
            key: imba::event::Key,
            mods: imba::event::Modifiers,
        ) -> EventResult<C> {
            match handler {
                Some(handler) => handler(key, mods),
                None => EventResult::Ignored,
            }
        }
        fn try_text<C>(
            handler: &mut Option<imba::focus::TextHandler<'_, C>>,
            text: &str,
        ) -> EventResult<C> {
            match handler {
                Some(handler) => handler(text),
                None => EventResult::Ignored,
            }
        }

        let mut key_parts = (
            modal.on_key.take(),
            side.on_key.take(),
            dock.on_key.take(),
            toolbar.on_key.take(),
            base.on_key.take(),
        );
        let on_key = Some(Box::new(move |key, mods| {
            let (modal, side, dock, toolbar, base) = (
                &mut key_parts.0,
                &mut key_parts.1,
                &mut key_parts.2,
                &mut key_parts.3,
                &mut key_parts.4,
            );

            if has_modal {
                return match try_key(modal, key, mods) {
                    EventResult::Ignored => try_key(toolbar, key, mods),
                    result => result,
                };
            }
            let mut below = |key, mods| {
                if focus == LayerFocus::Dock {
                    match try_key(dock, key, mods) {
                        EventResult::Ignored => {}
                        result => return result,
                    }
                }
                match try_key(toolbar, key, mods) {
                    EventResult::Ignored => {}
                    result => return result,
                }
                try_key(base, key, mods)
            };

            if has_side {
                match try_key(side, key, mods) {
                    EventResult::Ignored => {
                        return match below(key, mods) {
                            EventResult::Ignored => EventResult::Ignored,
                            result => {
                                result.merge(EventResult::command(WindowCommand::SideFocusLost))
                            }
                        };
                    }
                    result => return result,
                }
            }
            below(key, mods)
        }) as imba::focus::KeyHandler<'w, WindowCommand>);

        let mut text_parts = (
            modal.on_text.take(),
            side.on_text.take(),
            dock.on_text.take(),
            toolbar.on_text.take(),
            base.on_text.take(),
        );
        let on_text = Some(Box::new(move |text: &str| {
            let (modal, side, dock, toolbar, base) = (
                &mut text_parts.0,
                &mut text_parts.1,
                &mut text_parts.2,
                &mut text_parts.3,
                &mut text_parts.4,
            );

            if focus == LayerFocus::Toolbar {
                match try_text(toolbar, text) {
                    EventResult::Ignored => {}
                    result => return result,
                }
            }
            if has_modal {
                return match try_text(modal, text) {
                    EventResult::Ignored => try_text(toolbar, text),
                    result => result,
                };
            }
            if has_side {
                match try_text(side, text) {
                    EventResult::Ignored => {}
                    result => return result,
                }
            }
            if focus == LayerFocus::Dock {
                match try_text(dock, text) {
                    EventResult::Ignored => {}
                    result => return result,
                }
            }
            match try_text(toolbar, text) {
                EventResult::Ignored => {}
                result => return result,
            }
            try_text(base, text)
        }) as imba::focus::TextHandler<'w, WindowCommand>);

        fn first<T>(clients: Vec<Option<T>>) -> Option<T> {
            clients.into_iter().flatten().next()
        }
        let (clipboard, location, seat) = {
            let t = (
                toolbar.clipboard.take(),
                toolbar.location.take(),
                toolbar.seat.take(),
            );
            let m = (
                modal.clipboard.take(),
                modal.location.take(),
                modal.seat.take(),
            );
            let sd = (
                side.clipboard.take(),
                side.location.take(),
                side.seat.take(),
            );
            let d = (
                dock.clipboard.take(),
                dock.location.take(),
                dock.seat.take(),
            );
            let ba = (
                base.clipboard.take(),
                base.location.take(),
                base.seat.take(),
            );
            let toolbar_first = focus == LayerFocus::Toolbar;
            macro_rules! route_seat {
                ($slot:tt) => {{
                    if has_modal {
                        match toolbar_first {
                            true => first(vec![t.$slot, m.$slot]),
                            false => first(vec![m.$slot, t.$slot]),
                        }
                    } else {
                        let banded = |gate: bool, client| if gate { client } else { None };
                        let dock_seat = banded(focus == LayerFocus::Dock, d.$slot);
                        match toolbar_first {
                            true => first(vec![t.$slot, sd.$slot, dock_seat, ba.$slot]),
                            false => first(vec![sd.$slot, dock_seat, t.$slot, ba.$slot]),
                        }
                    }
                }};
            }
            (route_seat!(0), route_seat!(1), route_seat!(2))
        };

        // The focused layer's facts answer first: the modal over the
        // toolbar; otherwise the dock when it holds focus, then the
        // workbench content, the side panel, the toolbar.
        let bindings = {
            let mut layers = Vec::new();
            if has_modal {
                layers.push(std::mem::take(&mut modal.bindings));
                layers.push(std::mem::take(&mut toolbar.bindings));
            } else {
                if focus == LayerFocus::Dock {
                    layers.push(std::mem::take(&mut dock.bindings));
                }
                layers.push(std::mem::take(&mut base.bindings));
                layers.push(std::mem::take(&mut side.bindings));
                layers.push(std::mem::take(&mut toolbar.bindings));
            }
            layers
                .into_iter()
                .reduce(|inner, outer| inner.merge_under(outer))
                .unwrap_or_default()
        };

        FocusData {
            commands,
            on_key,
            on_text,
            clipboard,
            location,
            seat,
            bindings,
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, WindowCommand> + imba::layout::LayoutValue + 'a {
        WindowFrame {
            layers: self,
            store,
            ui,
            link: None,
        }
    }
}

fn below_layer<'a, Command: 'a>(
    arena: &'a Arena,
    size: Size,
    x: Pt,
    top: Pt,
    thunk: imba::ThunkBox<'a, Command>,
) -> imba::container::Container<'a, Command> {
    let mut layer = imba::container::container(arena, size);
    layer.place_boxed(x, top, thunk);
    layer
}

struct LayersWidget<BaseWidget, ToolbarWidget, DynWidget> {
    base: BaseWidget,
    toolbar: ToolbarWidget,
    side: Option<DynWidget>,
    dock: Option<DynWidget>,
    modal: Option<DynWidget>,

    focus: LayerFocus,

    /// The dock's left edge and the band's height: a press right of
    /// the edge, under the band, moves the keyboard to the dock.
    dock_edge: Option<(Pt, Pt)>,
}

impl<'a, BaseThunk, ToolbarThunk, DynThunk> Thunk<'a, WindowCommand>
    for LayersWidget<BaseThunk, ToolbarThunk, DynThunk>
where
    BaseThunk: Thunk<'a, WorkbenchCommand> + 'a,
    ToolbarThunk: Thunk<'a, crate::toolbar::ToolbarCommand> + 'a,
    DynThunk: Thunk<'a, imba::dyn_view::DynCommand> + 'a,
{
    fn size(&self) -> Size {
        self.base.size()
    }

    fn realize(self, arena: &'a Arena, viewport: gfx::Rect) -> imba::WidgetBox<'a, WindowCommand> {
        let LayersWidget {
            base,
            toolbar,
            side,
            dock,
            modal,
            focus,
            dock_edge,
        } = self;

        imba::WidgetBox::new(
            arena,
            RealizedLayers {
                base: base.realize(arena, viewport),
                toolbar: toolbar.realize(arena, viewport),
                side: side.map(|side| side.realize(arena, viewport)),
                dock: dock.map(|dock| dock.realize(arena, viewport)),
                modal: modal.map(|modal| modal.realize(arena, viewport)),
                focus,
                dock_edge,
            },
        )
    }
}

struct RealizedLayers<'a> {
    base: imba::WidgetBox<'a, WorkbenchCommand>,
    toolbar: imba::WidgetBox<'a, crate::toolbar::ToolbarCommand>,
    side: Option<imba::WidgetBox<'a, imba::dyn_view::DynCommand>>,
    dock: Option<imba::WidgetBox<'a, imba::dyn_view::DynCommand>>,
    modal: Option<imba::WidgetBox<'a, imba::dyn_view::DynCommand>>,
    focus: LayerFocus,
    dock_edge: Option<(Pt, Pt)>,
}

impl<'a> Widget<'a, WindowCommand> for RealizedLayers<'a> {
    fn size(&self) -> Size {
        Widget::size(&self.base)
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, WindowCommand>> {
        use imba::overlay::map_overlays;
        let mut overlays = map_overlays(self.base.overlays(), &WindowCommand::Base);
        overlays.append(&mut map_overlays(
            self.toolbar.overlays(),
            &WindowCommand::Toolbar,
        ));
        if let Some(side) = &mut self.side {
            overlays.append(&mut map_overlays(side.overlays(), &WindowCommand::Side));
        }
        if let Some(dock) = &mut self.dock {
            overlays.append(&mut map_overlays(dock.overlays(), &WindowCommand::Dock));
        }
        if let Some(modal) = &mut self.modal {
            overlays.append(&mut map_overlays(modal.overlays(), &WindowCommand::Modal));
        }
        overlays
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, WindowCommand>
    where
        'a: 'w,
    {
        // A DUMB fold: no copy of the region priority lives here.
        // The target key names the client; exactly one region
        // contains it.
        let mut folded = self.base.layout_data(target).map(WindowCommand::Base);
        folded = self
            .toolbar
            .layout_data(target)
            .map(WindowCommand::Toolbar)
            .merge_over(folded);
        if let Some(side) = &mut self.side {
            folded = side
                .layout_data(target)
                .map(WindowCommand::Side)
                .merge_over(folded);
        }
        if let Some(dock) = &mut self.dock {
            folded = dock
                .layout_data(target)
                .map(WindowCommand::Dock)
                .merge_over(folded);
        }
        if let Some(modal) = &mut self.modal {
            folded = modal
                .layout_data(target)
                .map(WindowCommand::Modal)
                .merge_over(folded);
        }
        folded
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<WindowCommand> {
        if let Event::Paint { .. }
        | Event::AnimationClock { .. }
        | Event::ThemeChanged
        | Event::UserEvent(_) = event
        {
            let scoped = |to: bool| match event {
                Event::Paint {
                    canvas,
                    grid,
                    focused,
                } => Event::Paint {
                    canvas: *canvas,
                    grid: *grid,
                    focused: *focused && to,
                },
                other => *other,
            };
            let mut result = self
                .base
                .handle_event(
                    arena,
                    &scoped(self.modal.is_none() && self.focus == LayerFocus::Content),
                    viewport,
                )
                .map(WindowCommand::Base);
            result = result.merge(
                self.toolbar
                    .handle_event(arena, &scoped(self.focus == LayerFocus::Toolbar), viewport)
                    .map(WindowCommand::Toolbar),
            );
            // The dock under the drawers: a right drawer stands OVER the
            // side column, so it paints after it.
            if let Some(dock) = &self.dock {
                result = result.merge(
                    dock.handle_event(
                        arena,
                        &scoped(self.modal.is_none() && self.focus == LayerFocus::Dock),
                        viewport,
                    )
                    .map(WindowCommand::Dock),
                );
            }
            if let Some(side) = &self.side {
                result = result.merge(
                    side.handle_event(arena, &scoped(self.focus != LayerFocus::Toolbar), viewport)
                        .map(WindowCommand::Side),
                );
            }
            if let Some(modal) = &self.modal {
                result = result.merge(
                    modal
                        .handle_event(arena, &scoped(self.focus != LayerFocus::Toolbar), viewport)
                        .map(WindowCommand::Modal),
                );
            }
            return result;
        }

        self.route(arena, event, viewport)
    }
}

impl<'a> RealizedLayers<'a> {
    fn route(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<WindowCommand> {
        if let Event::HitTest { point, miss, mods } = event {
            // Top-down, and the OUTCOME is the hit test: the first
            // layer whose dispatch answers an unclaimed ask owns the
            // pointer; everything beneath hears the miss (and still
            // gets the event — standing hovers let go on it). The
            // band's words claim their asks; bare ground falls
            // through, exactly where a press would.
            let mut claimed = *miss;
            let ask = |claimed: bool| Event::HitTest {
                point: *point,
                miss: claimed,
                mods: *mods,
            };
            let mut merged: EventResult<WindowCommand> = EventResult::Ignored;
            if let Some(modal) = &self.modal {
                merged = merged.merge(
                    modal
                        .handle_event(arena, &ask(claimed), viewport)
                        .map(WindowCommand::Modal),
                );
                // The modal SCRIMS the window whole: claimed no
                // matter what stood under the pointer.
                claimed = true;
            }
            if let Some(side) = &self.side {
                let result = side.handle_event(arena, &ask(claimed), viewport);
                claimed = claimed || !matches!(result, EventResult::Ignored);
                merged = merged.merge(result.map(WindowCommand::Side));
            }
            if let Some(dock) = &self.dock {
                let result = dock.handle_event(arena, &ask(claimed), viewport);
                claimed = claimed || !matches!(result, EventResult::Ignored);
                merged = merged.merge(result.map(WindowCommand::Dock));
            }
            let result = self.toolbar.handle_event(arena, &ask(claimed), viewport);
            claimed = claimed || !matches!(result, EventResult::Ignored);
            merged = merged.merge(result.map(WindowCommand::Toolbar));
            merged = merged.merge(
                self.base
                    .handle_event(arena, &ask(claimed), viewport)
                    .map(WindowCommand::Base),
            );
            return merged;
        }

        if let Some(modal) = &self.modal {
            return match modal.handle_event(arena, event, viewport) {
                EventResult::Ignored => self
                    .toolbar
                    .handle_event(arena, event, viewport)
                    .map(WindowCommand::Toolbar),
                result => result.map(WindowCommand::Modal),
            };
        }

        if let Some(side) = &self.side {
            match side.handle_event(arena, event, viewport) {
                EventResult::Ignored => {
                    let below = self.below_side(arena, event, viewport);
                    let focus_moved = match event {
                        Event::MouseDown { .. } => true,
                        Event::KeyDown { .. } => !matches!(below, EventResult::Ignored),
                        _ => false,
                    };
                    let below = self.flip_down(below, event);
                    return match focus_moved {
                        true => below.merge(EventResult::command(WindowCommand::SideFocusLost)),
                        false => below,
                    };
                }
                // The drawer CLAIMED the press — the OUTCOME names the
                // layer, no probe: the window flips off the dock.
                result => {
                    let result = result.map(WindowCommand::Side);
                    return match event {
                        Event::MouseDown { .. } if self.focus != LayerFocus::Content => result
                            .merge(EventResult::command(WindowCommand::Focus(
                                LayerFocus::Content,
                            ))),
                        _ => result,
                    };
                }
            }
        }

        self.flip_down(self.below_side(arena, event, viewport), event)
    }

    /// The layer-focus flip a press carries once it fell PAST the
    /// drawer, by geometry: the handle straddles the edge — a press
    /// on its left half is the dock's too.
    fn flip_down(
        &self,
        result: EventResult<WindowCommand>,
        event: &Event<'_>,
    ) -> EventResult<WindowCommand> {
        let Event::MouseDown { point, .. } = event else {
            return result;
        };
        let in_dock = self.dock_edge.is_some_and(|(edge, band)| {
            point.x >= edge - crate::dock::HANDLE_REACH && point.y >= band
        });
        let target = if in_dock {
            LayerFocus::Dock
        } else {
            LayerFocus::Content
        };
        match target != self.focus {
            true => result.merge(EventResult::command(WindowCommand::Focus(target))),
            false => result,
        }
    }

    fn below_side(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<WindowCommand> {
        let drag_path = matches!(event, Event::MouseDrag { .. } | Event::MouseUp { .. });
        let focus_routed = drag_path;

        if let Some(dock) = &self.dock {
            if !focus_routed || self.focus == LayerFocus::Dock {
                match dock.handle_event(arena, event, viewport) {
                    EventResult::Ignored => {}
                    result => return result.map(WindowCommand::Dock),
                }
            }
        }

        if !drag_path || self.focus == LayerFocus::Toolbar {
            match self.toolbar.handle_event(arena, event, viewport) {
                EventResult::Ignored => {}
                result => return result.map(WindowCommand::Toolbar),
            }
        }
        self.base
            .handle_event(arena, event, viewport)
            .map(WindowCommand::Base)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct WindowId(u64);

impl WindowId {
    #[doc(hidden)]
    pub fn raw(self) -> u64 {
        self.0
    }

    #[doc(hidden)]
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

#[derive(Clone, Default)]
pub struct Windows {
    entries: rpds::HashTrieMapSync<WindowId, Window>,

    next: u64,
}

impl Windows {
    pub fn add(store: &mut imba::store::Store, entity: Window) -> WindowId {
        let mut windows = store.get::<Windows>().cloned().unwrap_or_default();
        let id = WindowId(windows.next);
        windows.next += 1;
        windows.entries.insert_mut(id, entity);
        store.put(windows);
        id
    }

    /// What a reader can tell of every window, in id order. Walks
    /// each window's pane tree: for a reader off the UI thread.
    pub fn summaries(store: &imba::store::Store) -> Vec<crate::summary::Summary> {
        let Some(windows) = store.get::<Windows>() else {
            return Vec::new();
        };
        (0..windows.count())
            .filter_map(|index| windows.nth(index))
            .map(|(_, window)| crate::summary::Summary::of(store, window))
            .collect()
    }

    /// How many windows there are. O(1).
    pub fn count(&self) -> usize {
        self.entries.size()
    }

    /// The window listed at `index`, in id order: ids are minted
    /// densely from 0 and no window is ever retired, so the index IS
    /// the id.
    pub fn nth(&self, index: usize) -> Option<(WindowId, &Window)> {
        let id = WindowId(index as u64);
        Some((id, self.entries.get(&id)?))
    }

    pub fn window(store: &imba::store::Store, id: WindowId) -> Option<Window> {
        Self::window_ref(store, id).cloned()
    }

    pub fn window_ref(store: &imba::store::Store, id: WindowId) -> Option<&Window> {
        store.get::<Windows>()?.entries.get(&id)
    }

    /// Does ANY window hold this workspace — showing it or stashing
    /// it? The hold is what the shell's housekeeping spares.
    pub fn any_window_holds(store: &imba::store::Store, workspace: &dyn Workspace) -> bool {
        store.get::<Windows>().is_some_and(|windows| {
            windows
                .entries
                .values()
                .any(|window| window.holds(workspace))
        })
    }

    pub fn put(store: &mut imba::store::Store, id: WindowId, entity: Window) {
        store.update::<Windows>(|windows| {
            windows.entries.insert_mut(id, entity);
        });
    }

    pub fn list(store: &imba::store::Store) -> Vec<WindowId> {
        store
            .get::<Windows>()
            .map(|windows| windows.entries.keys().copied().collect())
            .unwrap_or_default()
    }

    pub fn primary(&self) -> Option<WindowId> {
        self.entries.keys().min_by_key(|id| id.0).copied()
    }

    pub fn ids(&self) -> Vec<WindowId> {
        let mut ids: Vec<WindowId> = self.entries.keys().copied().collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    pub fn entity(&self, id: WindowId) -> Option<&Window> {
        self.entries.get(&id)
    }

    /// Hand an opaque adoption payload to every window's workspaces
    /// (the shell's local-host rekey).
    pub fn adopt_workspaces_all(&mut self, payload: &dyn std::any::Any) {
        let ids: Vec<WindowId> = self.entries.keys().copied().collect();
        for id in ids {
            let Some(entity) = self.entries.get(&id) else {
                continue;
            };
            let mut entity = entity.clone();
            if entity.adopt_workspaces(payload) {
                self.entries.insert_mut(id, entity);
            }
        }
    }
}

/// The window's WORKSPACE — what the window shows, OPAQUE to
/// the shell. The workbench compares, clones and stashes by it, asks
/// it for the few things a window needs from its workspace (the
/// documents collection, the chat pane, the recency note); what it
/// NAMES — a session, its collections — is the app's business alone.
pub trait Workspace: Send + Sync {
    /// The documents collection this workspace reads through.
    fn documents(&self) -> imba::store::Id<documents::OpenDocuments>;

    /// The markups that this workspace adds to a document for its own
    /// editors (its comment cards). The documents belong to the host;
    /// another workspace that reads the same document does not show
    /// them.
    fn session_markups(&self, store: &Store) -> Vec<::editor::markup::MarkupId> {
        let _ = store;
        Vec::new()
    }

    /// The state of the link to the agent host that this workspace
    /// lives on. The band shows its mark at the right end. `None`
    /// shows nothing.
    fn link(&self, store: &Store) -> Option<hikit::ui::LinkState> {
        let _ = store;
        None
    }

    /// Note a visited location in the workspace's own bookkeeping.
    fn touched(&self, store: &mut Store, target: &hikit::navigation::NavigationLocation);

    /// The workspace's chat pane for a first front — minted and its
    /// feed booted — or None when it has nothing to show yet.
    fn front_chat_pane(&self, store: &mut Store) -> Option<Box<dyn hikit::panel::DynPanelView>>;

    /// Is this pane a CHAT pane? One home: the chat slot.
    fn is_chat_pane(&self, pane: &dyn hikit::panel::DynPanelView) -> bool;

    /// A chat pane is about to dock — boot whatever feed it rides.
    fn boot_chat(&self, store: &mut Store, pane: &dyn hikit::panel::DynPanelView);

    fn same(&self, other: &dyn Workspace) -> bool;

    fn clone_workspace(&self) -> Box<dyn Workspace>;

    fn as_any(&self) -> &dyn std::any::Any;

    /// Apply an opaque adoption payload (the shell's local-host
    /// rekey); answers whether anything changed.
    fn adopt(&mut self, payload: &dyn std::any::Any) -> bool;
}

pub struct Window {
    content: Layers,

    viewport_size: Size,

    /// The workspace shown NOW.
    workspace: Box<dyn Workspace>,

    dock_width: Pt,

    /// Workbenches stashed per workspace — restored whole on a walk
    /// back. Keyed by workspace identity (`Workspace::same`); the stash count is
    /// a handful, the walk linear.
    workbenches: Vec<(Box<dyn Workspace>, Workbench)>,

    focused_location: Option<editor::location::ResourceLocation>,
    focus_generation: u64,
}

impl Clone for Window {
    fn clone(&self) -> Self {
        Self {
            content: self.content.clone(),
            viewport_size: self.viewport_size,
            workspace: self.workspace.clone_workspace(),
            dock_width: self.dock_width,
            workbenches: self
                .workbenches
                .iter()
                .map(|(workspace, workbench)| (workspace.clone_workspace(), workbench.clone()))
                .collect(),
            focused_location: self.focused_location.clone(),
            focus_generation: self.focus_generation,
        }
    }
}

impl Window {
    pub fn focused_location(&self) -> Option<&editor::location::ResourceLocation> {
        self.focused_location.as_ref()
    }

    pub fn focus_generation(&self) -> u64 {
        self.focus_generation
    }

    pub fn note_focused_location(&mut self, location: editor::location::ResourceLocation) {
        if self.focused_location.as_ref() != Some(&location) {
            self.focused_location = Some(location);
            self.focus_generation += 1;
        }
    }

    pub fn new(root: WorkbenchNode, workspace: Box<dyn Workspace>) -> Self {
        Self {
            content: Layers {
                toolbar: crate::toolbar::Toolbar::default(),
                focus: LayerFocus::Content,
                workbench: Workbench::new(root),
                side: None,
                modal: None,
            },
            viewport_size: Size::new(Pt(0.5), Pt(0.5)),
            // Unset until the first dock opens — the theme answers then.
            dock_width: Pt::ZERO,
            workspace,
            workbenches: Vec::new(),
            focused_location: None,
            focus_generation: 0,
        }
    }

    /// The workspace, read in place. The shell DOWNCASTS this to
    /// whatever it installed; the workbench only compares and carries.
    pub fn workspace(&self) -> &dyn Workspace {
        self.workspace.as_ref()
    }

    /// Every workspace this window keeps alive: the shown workspace and
    /// every stashed one.
    pub fn workspaces(&self) -> impl Iterator<Item = &dyn Workspace> + '_ {
        std::iter::once(self.workspace.as_ref()).chain(
            self.workbenches
                .iter()
                .map(|(workspace, _)| workspace.as_ref()),
        )
    }

    /// Does this window hold the workspace — showing it or keeping
    /// its stashed workbench? The hold is what spares a workspace
    /// from the shell's housekeeping.
    pub fn holds(&self, workspace: &dyn Workspace) -> bool {
        self.workspaces().any(|held| held.same(workspace))
    }

    #[must_use = "the displaced workspace is the caller's to retire"]
    pub fn switch_to(&mut self, workspace: Box<dyn Workspace>) -> Option<Box<dyn Workspace>> {
        if self.workspace.same(workspace.as_ref()) {
            return None;
        }

        if matches!(self.content.focus, LayerFocus::Dock) {
            self.content.focus = LayerFocus::Content;
        }
        let restored = self
            .workbenches
            .iter()
            .position(|(held, _)| held.same(workspace.as_ref()));
        let Some(at) = restored else {
            return Some(std::mem::replace(&mut self.workspace, workspace));
        };
        let (_, restored) = self.workbenches.remove(at);
        let stashed = std::mem::replace(&mut self.content.workbench, restored);
        let previous = std::mem::replace(&mut self.workspace, workspace);
        self.workbenches.push((previous, stashed));
        self.content.workbench.settle_dock();
        None
    }

    /// A rekey changes the workspace's NAME, not its identity: the
    /// bundle stays — the caller moves the catalog row with it.
    pub fn rekey_current(&mut self, workspace: Box<dyn Workspace>) -> bool {
        if self.workspace.same(workspace.as_ref()) {
            return true;
        }
        if self
            .workbenches
            .iter()
            .any(|(held, _)| held.same(workspace.as_ref()))
        {
            return false;
        }
        self.workspace = workspace;
        true
    }

    pub fn install_fresh(&mut self, previous: Box<dyn Workspace>, fresh: Workbench) {
        let stashed = std::mem::replace(&mut self.content.workbench, fresh);
        self.workbenches.push((previous, stashed));
    }

    /// Hand an opaque adoption payload to every workspace this window
    /// keeps (the shell's local-host rekey); answers whether anything
    /// changed.
    pub fn adopt_workspaces(&mut self, payload: &dyn std::any::Any) -> bool {
        let mut changed = self.workspace.adopt(payload);
        for (workspace, _) in &mut self.workbenches {
            changed |= workspace.adopt(payload);
        }
        changed
    }

    pub fn stashed_workbenches(&self) -> impl Iterator<Item = (&dyn Workspace, &Workbench)> + '_ {
        self.workbenches
            .iter()
            .map(|(workspace, workbench)| (workspace.as_ref(), workbench))
    }

    pub fn viewport_size(&self) -> Size {
        self.viewport_size
    }

    pub fn viewport_stale(&self, size: Size) -> bool {
        (self.viewport_size.width - size.width).abs() > Pt(f32::EPSILON)
            || (self.viewport_size.height - size.height).abs() > Pt(f32::EPSILON)
    }

    pub fn set_viewport_size(&mut self, size: Size) {
        self.viewport_size = size;
    }

    pub fn workbench(&self) -> &Workbench {
        &self.content.workbench
    }

    pub fn workbench_mut(&mut self) -> &mut Workbench {
        &mut self.content.workbench
    }

    pub fn show_modal(
        &mut self,
        store: &mut Store,
        modal: Box<dyn ModalView>,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        self.dismiss_side_panel(store, fx);
        self.dismiss_modal(store, fx);
        self.content.modal = Some(modal);
    }

    pub fn dismiss_modal(&mut self, store: &mut Store, fx: &mut Effects<'_, WindowCommand>) {
        self.release_modal_for_swap(store, fx);
        self.content.focus = LayerFocus::Content;
    }

    pub(crate) fn release_modal_for_swap(
        &mut self,
        store: &mut Store,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        let released = self
            .content
            .modal
            .as_mut()
            .map(|view| view.release_widgets())
            .unwrap_or_default();
        self.restore_widgets(released);
        if let Some(mut modal) = self.content.modal.take() {
            fx.scope(WindowCommand::Modal, |fx| {
                imba::dyn_view::DynView::destroy_dyn(modal.as_mut(), store, fx)
            });
        }
    }

    pub fn plugin_modal(&self) -> Option<&dyn ModalView> {
        self.content.modal.as_ref().map(|view| view.as_ref())
    }

    pub fn has_modal(&self) -> bool {
        self.content.modal.is_some()
    }

    /// A drawer over one of the side columns: from the LEFT it covers
    /// the chat column (Sessions), from the RIGHT the side column
    /// (Contents) — each exactly as wide as the column it covers.
    pub fn show_side_panel(
        &mut self,
        store: &mut Store,
        panel: Box<dyn ModalView>,
        side: crate::columns::DrawerSide,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        self.dismiss_side_panel(store, fx);
        let width = self
            .content
            .workbench
            .columns(store, self.viewport_size())
            .drawer_span(side)
            .width;
        self.content.side = Some(crate::drawer::Drawer::new(panel, width, side));
        self.workbench_mut().set_drawer(Some(side));
    }

    /// Which edge the standing drawer rolled in from, if one stands.
    pub fn side_panel_side(&self) -> Option<crate::columns::DrawerSide> {
        self.content.side.as_ref().map(|drawer| drawer.side())
    }

    pub fn dismiss_side_panel(&mut self, store: &mut Store, fx: &mut Effects<'_, WindowCommand>) {
        self.workbench_mut().set_drawer(None);
        let released = self
            .content
            .side
            .as_mut()
            .map(|view| view.release_widgets())
            .unwrap_or_default();
        self.restore_widgets(released);
        if let Some(mut side) = self.content.side.take() {
            fx.scope(WindowCommand::Side, |fx| {
                imba::dyn_view::DynView::destroy_dyn(&mut side, store, fx)
            });
        }
    }

    pub fn side_panel(&self) -> Option<&dyn ModalView> {
        self.content.side.as_ref().map(|drawer| drawer.content())
    }

    /// Is the chat SHOWING right now — does the window's one column
    /// derivation give it a column at this viewport?
    fn chat_showing(&self, store: &Store) -> bool {
        self.workbench()
            .columns(store, self.viewport_size())
            .chat
            .is_some()
    }

    /// `chat.composer` (the toolbar bubble, ⌘I): the chat is ALWAYS
    /// open from the workbench's point of view — this fills the slot
    /// on first use and gives it the keyboard. Whether it is VISIBLE
    /// is the layout's call alone (full when the tree is vacant, the
    /// left column when the window fits both, hidden otherwise).
    pub fn front_chat(&mut self, store: &mut Store, ui: &UiCtx, fx: &mut imba::command::Fx<'_>) {
        let _ = (ui, fx);
        if self.has_modal() {
            return;
        }
        // The Chat tab over an open Sessions drawer: the drawer rolls
        // away and the chat it covered stands. A Contents drawer over
        // the dock is nobody's business here.
        if self.side_panel_side() == Some(crate::columns::DrawerSide::Left) {
            self.roll_away_side_panel();
        }
        if self.workbench().chat().is_none() {
            let Some(pane) = self.workspace.front_chat_pane(store) else {
                return;
            };
            self.workbench_mut().dock_chat(Panel::Plugin(pane));
        }
        // Cmd-I always brings the chat back from a maximize.
        self.workbench_mut().restore_chat();
        self.workbench_mut().focus_chat(true);
        // Hidden by the single-panel presentation? Cmd-I means SHOW
        // it — front the chat until a panel is opened again.
        if !self.chat_showing(store) {
            self.workbench_mut().front_chat_over_panels();
        }
        self.content.focus = LayerFocus::Content;
    }

    /// A freshly minted chat pane lands in the workbench's chat slot —
    /// never in the split tree.
    pub fn open_chat_panel<R: 'static>(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        pane: Box<dyn hikit::panel::DynPanelView>,
        fx: &mut Effects<'_, R>,
    ) -> bool {
        if self.has_modal() {
            return false;
        }
        self.workspace.boot_chat(store, pane.as_ref());
        match self.workbench_mut().chat_mut() {
            Some(chat) => {
                let displaced = chat.replace_panel(Panel::Plugin(pane));
                self.retire_displaced(store, ui, displaced, fx);
            }
            None => {
                self.workbench_mut().dock_chat(Panel::Plugin(pane));
            }
        }
        self.workbench_mut().focus_chat(true);
        self.content.focus = LayerFocus::Content;
        true
    }

    pub fn roll_away_side_panel(&mut self) {
        if let Some(drawer) = &mut self.content.side {
            drawer.focus_lost();
        }
    }

    pub fn has_side_panel(&self) -> bool {
        self.content.side.is_some()
    }

    pub fn show_dock(
        &mut self,
        store: &mut Store,
        panel: Box<dyn ModalView>,
        owner: &'static str,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        match self.content.workbench.dock_mut() {
            Some(dock) => {
                let released = dock.release_widgets();
                self.restore_widgets(released);
                let mut outgoing = self
                    .content
                    .workbench
                    .dock_mut()
                    .as_mut()
                    .expect("matched Some above")
                    .swap(panel, owner);
                fx.scope(WindowCommand::Dock, |fx| {
                    fx.scope(
                        |command| {
                            imba::dyn_view::DynCommand::new(crate::dock::DockCommand::Content(
                                command,
                            ))
                        },
                        |fx| imba::dyn_view::DynView::destroy_dyn(outgoing.as_mut(), store, fx),
                    )
                });
            }
            None => {
                // The first open takes the chrome's side width; a
                // dragged width survives dismissals.
                if self.dock_width <= Pt::ZERO {
                    self.dock_width = ::editor::env::Themes::of(store)
                        .part(::editor::theme::WindowChrome::KEY)
                        .side_width;
                }
                *self.content.workbench.dock_mut() =
                    Some(crate::dock::Dock::new(panel, owner, self.dock_width));
            }
        }
        self.content.focus = LayerFocus::Dock;
    }

    pub fn dismiss_dock(&mut self, store: &mut Store, fx: &mut Effects<'_, WindowCommand>) {
        if std::env::var_os("HIMARK_TRACE_DOCK").is_some()
            && self.content.workbench.dock().is_some()
        {
            eprintln!(
                "[dock] dismiss_dock:\n{}",
                std::backtrace::Backtrace::force_capture()
            );
        }
        let released = self
            .content
            .workbench
            .dock_mut()
            .as_mut()
            .map(|dock| dock.release_widgets())
            .unwrap_or_default();
        self.restore_widgets(released);
        if let Some(mut dock) = self.content.workbench.dock_mut().take() {
            self.dock_width = dock.width();
            fx.scope(WindowCommand::Dock, |fx| {
                imba::dyn_view::DynView::destroy_dyn(&mut dock, store, fx)
            });
        }
        if self.content.focus == LayerFocus::Dock {
            self.content.focus = LayerFocus::Content;
        }
    }

    /// Which layer below a modal or a drawer holds the keyboard.
    pub fn layer_focus(&self) -> LayerFocus {
        self.content.focus
    }

    /// The keyboard goes to the dock — a re-invoked dock command
    /// (cmd-shift-f on an already-open search) FOCUSES instead of
    /// toggling away.
    /// True while the keyboard is in the panes, not in the dock or the toolbar.
    pub fn content_focused(&self) -> bool {
        self.content.focus == LayerFocus::Content
    }

    pub fn focus_dock(&mut self) {
        self.content.focus = LayerFocus::Dock;
    }

    pub fn roll_away_dock(&mut self) {
        if let Some(dock) = self.content.workbench.dock_mut() {
            dock.roll_away();
        }
        if self.content.focus == LayerFocus::Dock {
            self.content.focus = LayerFocus::Content;
        }
    }

    pub fn dock_panel(&self) -> Option<&dyn ModalView> {
        self.content.workbench.dock().map(|dock| dock.content())
    }

    pub fn dock_panel_mut(&mut self) -> Option<&mut Box<dyn ModalView>> {
        self.content
            .workbench
            .dock_mut()
            .as_mut()
            .map(|dock| dock.content_mut())
    }

    pub fn dock_owner(&self) -> Option<&'static str> {
        self.content
            .workbench
            .dock()
            .filter(|dock| dock.target_width() > Pt::ZERO)
            .map(|dock| dock.owner())
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn has_dock(&self) -> bool {
        self.content.workbench.dock().is_some()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn dock_target_width(&self) -> Pt {
        self.content
            .workbench
            .dock()
            .map_or(Pt::ZERO, crate::dock::Dock::target_width)
    }

    pub fn take_dock_request(&mut self) -> Option<ModalRequest> {
        self.content
            .workbench
            .dock_mut()
            .as_mut()
            .and_then(|dock| dock.take_request())
    }

    pub fn take_modal_request(&mut self) -> Option<ModalRequest> {
        self.content
            .modal
            .as_mut()
            .and_then(|view| view.take_request())
    }

    pub fn take_toolbar_request(&mut self) -> Option<crate::toolbar::ToolbarRequest> {
        self.content.toolbar.take_request()
    }

    pub fn take_side_request(&mut self) -> Option<ModalRequest> {
        self.content
            .side
            .as_mut()
            .and_then(|view| view.take_request())
    }

    pub fn take_panel_request(&mut self) -> Option<hikit::panel::PanelRequest> {
        let mut request = None;
        if let Some(chat) = self.workbench_mut().chat_mut() {
            if let Panel::Plugin(view) = chat.panel_mut() {
                request = view.take_request();
            }
        }
        self.workbench_mut().root.for_each_pane_mut(&mut |panel| {
            if request.is_none() {
                if let Panel::Plugin(view) = panel {
                    request = view.take_request();
                }
            }
        });
        request
    }

    /// The keyboard follows a deliberate jump: the same transition
    /// `WindowCommand::Focus(LayerFocus::Content)` performs, reachable
    /// from the app road (`show_document` with `focus`).
    fn focus_content_layer(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let _ = (store, ui, window, fx);
        self.content.focus = LayerFocus::Content;
    }

    pub(crate) fn replace_focused_panel(
        &mut self,
        store: &mut Store,
        panel: crate::workbench_node::Panel,
    ) {
        let displaced = self.workbench_mut().root.replace_focused_panel(panel);

        self.stash_displaced(store, displaced);
    }

    pub fn focused_document_id(&self) -> Option<documents::DocumentId> {
        Some(
            self.workbench()
                .root
                .focused_pane()
                .editor()?
                .content()
                .document(),
        )
    }

    /// The displaced panel's last word before it is dropped: a pane
    /// that parked state elsewhere (the chat's laid mount) hands it over
    /// now, so the walk back adopts it.
    fn stash_displaced(&mut self, store: &mut Store, mut displaced: Panel) {
        displaced.displaced(store);
    }

    pub fn unmount_all_widgets(
        &mut self,
    ) -> Vec<(
        hikit::panel::WidgetOrigin,
        Box<dyn hikit::panel::DynPanelView>,
    )> {
        let mut widgets = Vec::new();
        let mut index = 0usize;
        self.workbench_mut().root.for_each_pane_mut(&mut |panel| {
            if matches!(panel, Panel::Plugin(_)) && !panel.is_blank() {
                let taken = std::mem::replace(panel, Panel::blank());
                if let Panel::Plugin(widget) = taken {
                    widgets.push((hikit::panel::WidgetOrigin::Pane(index), widget));
                }
            }
            index += 1;
        });
        widgets
    }

    pub(crate) fn restore_widgets(
        &mut self,
        widgets: Vec<(
            hikit::panel::WidgetOrigin,
            Box<dyn hikit::panel::DynPanelView>,
        )>,
    ) {
        for (origin, widget) in widgets {
            match origin {
                hikit::panel::WidgetOrigin::Pane(target) => {
                    let mut index = 0usize;
                    let mut widget = Some(widget);
                    self.workbench_mut().root.for_each_pane_mut(&mut |panel| {
                        if index == target && panel.is_blank() {
                            if let Some(widget) = widget.take() {
                                *panel = Panel::Plugin(widget);
                            }
                        }
                        index += 1;
                    });
                }
                hikit::panel::WidgetOrigin::Row => {}
            }
        }
    }

    pub fn mount_focused(
        &mut self,
        store: &mut Store,
        widget: Box<dyn hikit::panel::DynPanelView>,
    ) {
        self.workbench_mut().yield_chat();
        let displaced = self
            .workbench_mut()
            .root
            .replace_focused_panel(Panel::Plugin(widget));
        self.stash_displaced(store, displaced);
    }

    pub fn open_panel<R: 'static>(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        panel: Box<dyn hikit::panel::DynPanelView>,
        fx: &mut Effects<'_, R>,
    ) -> bool {
        // A chat pane has ONE home, whatever road carried it here:
        // the workbench's chat slot, never a tree leaf.
        if self.workspace.is_chat_pane(panel.as_ref()) {
            return self.open_chat_panel(store, ui, panel, fx);
        }
        if self.has_modal() {
            return false;
        }
        self.install_panel(store, ui, Panel::Plugin(panel), fx);
        true
    }

    pub fn close_current(&mut self, store: &mut Store) -> bool {
        if self.has_modal() {
            return false;
        }

        // The chat never closes; content merely displaces it. The
        // guard holds only while the chat is actually SHOWING — a
        // hidden chat's stale focus must not block closing the panel.
        if self.workbench().chat_focused() && self.chat_showing(store) {
            return false;
        }

        let displaced =
            std::mem::replace(self.workbench_mut().root.focused_pane_mut(), Panel::blank());
        let closed = match self.workbench_mut().root.close_focused() {
            true => {
                self.stash_displaced(store, displaced);
                true
            }
            false => {
                *self.workbench_mut().root.focused_pane_mut() = displaced;
                false
            }
        };
        // Closing the last panel hands the workbench back to the chat.
        if self.workbench().root.is_vacant() {
            self.workbench_mut().focus_chat(true);
        }
        closed
    }

    pub fn split_current(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        if self.has_modal() {
            return;
        }

        let Some(entity) = self
            .workbench()
            .root
            .focused_pane()
            .editor()
            .map(|pane| *pane.content())
        else {
            return;
        };
        let document_id = entity.document();
        let width = panel_width(store, self.workbench().root.focused_pane())
            .unwrap_or_else(|| crate::workbench::fallback_pane_editor_width(store));
        let documents = self.workspace.documents();
        let Some(mut document) = documents::OpenDocuments::document(store, documents, document_id)
        else {
            return;
        };
        let theme = ::editor::env::Themes::of(store);
        let shown = self.workspace.session_markups(store);
        let new_editor = fx.scope(
            move |command| {
                imba::command::Verb::at(
                    documents,
                    documents::DocumentsCommand::Editor(document_id, command),
                )
            },
            |fx| {
                document.add_editor(
                    width,
                    None,
                    ::editor::document::EditorBuild::Bounded,
                    &shown,
                    store,
                    ui,
                    &theme,
                    fx,
                )
            },
        );
        documents::scroll_stripes::enable_scroll_stripes(
            store,
            documents,
            document_id,
            &mut document,
            new_editor,
        );

        documents::OpenDocuments::put_document(store, documents, document_id, document);

        let pane_height = documents::OpenDocuments::document_ref(store, documents, document_id)
            .and_then(|document| document.viewport(entity.editor()))
            .map(|band| band.end - band.start);
        let pane_width = width
            + ::editor::env::Themes::of(store)
                .part(::editor::theme::EditorGutterChrome::KEY)
                .width;
        let arrangement = match pane_height {
            Some(height) if pane_width < height => imba::split::Arrangement::Column,

            _ => imba::split::Arrangement::Row,
        };
        self.workbench_mut().root.split_focused(
            Panel::Editor(ScrollView::new(
                EditorIdView::new(documents, document_id, new_editor).with_gutter(),
            )),
            arrangement,
            false,
        );
    }

    pub fn navigate(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        target: &hikit::navigation::NavigationLocation,
        fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        if let Some(walk) = self.workbench_mut().root.focused_slot_mut().pending.take() {
            if same_editor_location(&walk.target, target)
                && self.complete_walk(store, ui, window, &walk.target, walk.step, fx)
            {
                self.workbench_mut().yield_chat();
                return true;
            }
        }
        {
            let slot = self.workbench_mut().root.focused_slot_mut();
            let outgoing = slot.panel.navigation_location(store);
            if slot.panel.navigate_to(store, ui, target, fx) {
                if let Some(place) = outgoing {
                    if !place.same(target) {
                        slot.back.push_back_mut(place);
                        slot.forward = rpds::VectorSync::new_sync();
                    }
                }
                self.workspace.touched(store, target);
                // The focused pane absorbed the location — a landing
                // all the same: the fronted chat hands the window back.
                self.workbench_mut().yield_chat();
                return true;
            }
        }
        let Some(panel) = crate::navigation::Navigators::navigate(store, ui, window, target, fx)
        else {
            return false;
        };
        self.install_panel(store, ui, panel, fx);
        self.workspace.touched(store, target);
        true
    }

    fn complete_walk(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        target: &hikit::navigation::NavigationLocation,
        step: crate::workbench_node::WalkStep,
        fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        use crate::workbench_node::WalkStep;
        let (outgoing, taken_in_place) = {
            let slot = self.workbench_mut().root.focused_slot_mut();
            let outgoing = slot.panel.navigation_location(store);
            (outgoing, slot.panel.navigate_to(store, ui, target, fx))
        };
        let panel = match taken_in_place {
            true => None,
            false => match crate::navigation::Navigators::navigate(store, ui, window, target, fx) {
                Some(panel) => Some(panel),
                None => return false,
            },
        };
        let slot = self.workbench_mut().root.focused_slot_mut();
        match step {
            WalkStep::Back => {
                if slot.back.last().is_some_and(|top| top.same(target)) {
                    slot.back.drop_last_mut();
                }
                if let Some(place) = outgoing {
                    slot.forward.push_back_mut(place);
                }
            }
            WalkStep::Forward => {
                if slot.forward.last().is_some_and(|top| top.same(target)) {
                    slot.forward.drop_last_mut();
                }
                if let Some(place) = outgoing {
                    slot.back.push_back_mut(place);
                }
            }
            WalkStep::Replace => {}
        }
        if let Some(panel) = panel {
            let displaced = slot.replace_panel(panel);
            self.retire_displaced(store, ui, displaced, fx);
        }
        self.workspace.touched(store, target);
        true
    }

    pub fn close_focused_widget(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        if self.has_modal() {
            return false;
        }

        // The chat never closes; content merely displaces it. The
        // guard holds only while the chat is actually SHOWING — a
        // hidden chat's stale focus must not block closing the panel.
        if self.workbench().chat_focused() && self.chat_showing(store) {
            return false;
        }
        let closed = {
            let slot = self.workbench_mut().root.focused_slot_mut();
            slot.replace_panel(Panel::blank())
        };
        match closed {
            Panel::Editor(pane) => {
                let view = *pane.content();
                documents::lifecycle::close_editor(
                    store,
                    view.documents(),
                    view.document(),
                    view.editor(),
                );
                documents::OpenDocuments::remove_on_close(
                    store,
                    view.documents(),
                    ui,
                    view.document(),
                    fx,
                );
            }
            Panel::Plugin(mut view) => {
                if !view.as_any().is::<crate::workbench_node::ClosedPanel>() {
                    view.dismantle(store);
                }
            }
        }

        let target = {
            let slot = self.workbench_mut().root.focused_slot_mut();
            let target = slot.back.last().cloned();
            if target.is_some() {
                slot.back.drop_last_mut();
            }
            target
        };
        if let Some(target) = target {
            use crate::workbench_node::{PendingWalk, WalkStep};
            if !self.complete_walk(store, ui, window, &target, WalkStep::Replace, fx)
                && target.place::<hikit::navigation::EditorPlace>().is_some()
            {
                let slot = self.workbench_mut().root.focused_slot_mut();
                slot.pending = Some(PendingWalk {
                    target,
                    step: WalkStep::Replace,
                });
            }
        }
        // Closing the last panel hands the workbench back to the chat.
        if self.workbench().root.is_vacant() {
            self.workbench_mut().focus_chat(true);
        }
        true
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn focused_history_depths(&self) -> (usize, usize) {
        self.workbench().root.focused_slot().history_depths()
    }

    fn install_panel<R: 'static>(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        panel: Panel,
        fx: &mut Effects<'_, R>,
    ) {
        // A panel landing in the tree takes the window back from the
        // chat — keyboard and any fronting.
        self.workbench_mut().yield_chat();
        let slot = self.workbench_mut().root.focused_slot_mut();
        if let Some(place) = slot.panel.navigation_location(store) {
            slot.back.push_back_mut(place);
            slot.forward = rpds::VectorSync::new_sync();
        }
        let displaced = slot.replace_panel(panel);
        self.retire_displaced(store, ui, displaced, fx);
    }

    pub fn navigate_back(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        self.navigate_history(store, ui, window, fx, true)
    }

    pub fn navigate_forward(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        self.navigate_history(store, ui, window, fx, false)
    }

    fn navigate_history(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        fx: &mut imba::command::Fx<'_>,
        back: bool,
    ) -> bool {
        use crate::workbench_node::{PendingWalk, WalkStep};
        let target = {
            let slot = self.workbench_mut().root.focused_slot_mut();
            let stack = if back { &slot.back } else { &slot.forward };
            match stack.last().cloned() {
                Some(target) => target,
                None => return false,
            }
        };
        let step = if back {
            WalkStep::Back
        } else {
            WalkStep::Forward
        };
        if self.complete_walk(store, ui, window, &target, step, fx) {
            // Walking history is tree work — the fronted chat yields.
            self.workbench_mut().yield_chat();
            return true;
        }

        match target.place::<hikit::navigation::EditorPlace>().is_some() {
            true => {
                let slot = self.workbench_mut().root.focused_slot_mut();
                slot.pending = Some(PendingWalk { target, step });
                self.workbench_mut().yield_chat();
                true
            }
            false => false,
        }
    }

    fn retire_displaced<R: 'static>(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        displaced: Panel,
        fx: &mut Effects<'_, R>,
    ) {
        if let Panel::Editor(pane) = &displaced {
            let view = *pane.content();
            documents::lifecycle::close_editor(
                store,
                view.documents(),
                view.document(),
                view.editor(),
            );
            documents::OpenDocuments::remove_if_editorless(
                store,
                view.documents(),
                ui,
                view.document(),
                fx,
            );
        }
        self.stash_displaced(store, displaced);
    }

    pub fn show_document(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        window: crate::window::WindowId,
        document_id: documents::DocumentId,
        target: Option<std::ops::Range<documents::text_ext::LineCol>>,
        focus: bool,
        fx: &mut imba::command::Fx<'_>,
    ) {
        if focus {
            self.focus_content_layer(store, ui, window, fx);
        }
        // The document lands in the tree — the window comes back from
        // the chat.
        self.workbench_mut().yield_chat();
        let documents = self.workspace.documents();
        let Some(mut document) = documents::OpenDocuments::document(store, documents, document_id)
        else {
            return;
        };

        if let Some(location) = documents::OpenDocuments::location(store, documents, document_id) {
            if target.is_none() {
                let walk_waits = self
                    .workbench()
                    .root
                    .focused_slot()
                    .pending
                    .as_ref()
                    .is_some_and(|walk| {
                        walk.target
                            .place::<hikit::navigation::EditorPlace>()
                            .is_some_and(|place| place.location == location)
                    });
                let already_shown =
                    self.workbench()
                        .root
                        .focused_pane()
                        .editor()
                        .is_some_and(|pane| {
                            documents::OpenDocuments::location(
                                store,
                                pane.content().documents(),
                                pane.content().document(),
                            )
                            .as_ref()
                                == Some(&location)
                        });
                if already_shown && !walk_waits {
                    documents::OpenDocuments::touch(store, documents, document_id);
                    return;
                }
            }
            let caret = target
                .as_ref()
                .map(|target| {
                    documents::text_ext::offset_at(&mut document.text().view(), target.start) as u32
                })
                .unwrap_or(0);
            drop(document);
            let place = hikit::navigation::EditorPlace {
                location,
                caret,
                scroll_y: Pt(0.0),
            };
            if self.navigate(
                store,
                ui,
                window,
                &hikit::navigation::NavigationLocation::new(place),
                fx,
            ) {
                return;
            }
            let Some(document_again) =
                documents::OpenDocuments::document(store, documents, document_id)
            else {
                return;
            };
            document = document_again;
        }
        let width = panel_width(store, self.workbench().root.focused_pane())
            .unwrap_or_else(|| crate::workbench::fallback_pane_editor_width(store));
        let documents = self.workspace.documents();
        let shown = self.workspace.session_markups(store);
        let editor_id = fx.scope(
            move |command| {
                imba::command::Verb::at(
                    documents,
                    documents::DocumentsCommand::Editor(document_id, command),
                )
            },
            |fx| {
                documents::lifecycle::mount_editor(
                    store,
                    ui,
                    &mut document,
                    width,
                    target,
                    &shown,
                    fx,
                )
            },
        );
        documents::scroll_stripes::enable_scroll_stripes(
            store,
            documents,
            document_id,
            &mut document,
            editor_id,
        );
        documents::OpenDocuments::put_document(store, documents, document_id, document);
        documents::OpenDocuments::touch(store, documents, document_id);
        self.replace_focused_panel(
            store,
            Panel::Editor(ScrollView::new(
                EditorIdView::new(documents, document_id, editor_id).with_gutter(),
            )),
        );
    }
}

impl View for Window {
    type Command = WindowCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, WindowCommand> {
        self.content.focus_data(store, ui)
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: WindowCommand,
        fx: &mut Effects<'_, WindowCommand>,
    ) {
        self.content.perform(store, ui, command, fx)
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, WindowCommand> + imba::layout::LayoutValue + 'a {
        let _ = arena;
        WindowFrame {
            layers: &self.content,
            store,
            ui,
            link: self.workspace.link(store),
        }
    }
}

fn same_editor_location(
    a: &hikit::navigation::NavigationLocation,
    b: &hikit::navigation::NavigationLocation,
) -> bool {
    match (
        a.place::<hikit::navigation::EditorPlace>(),
        b.place::<hikit::navigation::EditorPlace>(),
    ) {
        (Some(a), Some(b)) => a.location == b.location,
        _ => false,
    }
}

/// The window WIREFRAME, reified (docs/ui/UI.md stage 2): toolbar band,
/// base workbench, side/dock layers — geometry cut per
/// constraints, composed into the focus-routing `LayersWidget`.
/// Captures the store/ui borrows the `laid` closure used to hide;
/// hoisting the child `display` calls up is this view's next verse.
struct WindowFrame<'a> {
    layers: &'a Layers,
    store: &'a Store,
    ui: &'a UiCtx,
    /// The link of the window's workspace, for the band's mark.
    link: Option<hikit::ui::LinkState>,
}

impl imba::layout::LayoutValue for WindowFrame<'_> {}

impl<'a> imba::layout::Layout<'a, WindowCommand> for WindowFrame<'a> {
    type Thunk = imba::ThunkBox<'a, WindowCommand>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, WindowCommand> {
        let WindowFrame {
            layers,
            store,
            ui,
            link,
        } = self;
        let link = *link;
        imba::ThunkBox::new(arena, {
            let size = constraints.max;
            // ONE column derivation for every layer: the band's
            // sections, the body's columns, the drawer over the chat
            // column and the dock all stand on it. The modal stands
            // over the whole window.
            let columns = layers.workbench.columns(store, size);
            let full = Constraints::tight(size);
            let body_top = columns.body_top();
            let body =
                Constraints::tight(Size::new(size.width.max(Pt(0.5)), columns.body_height()));

            LayersWidget {
                focus: layers.focus,
                dock_edge: columns.dock.map(|dock| (dock.span.x, body_top)),
                base: below_layer(
                    arena,
                    size,
                    Pt::ZERO,
                    Pt::ZERO,
                    imba::ThunkBox::new(
                        arena,
                        imba::layout::Layout::layout(
                            layers.workbench.display(arena, store, ui),
                            arena,
                            full,
                        ),
                    ),
                ),
                toolbar: layers
                    .toolbar
                    .layout(arena, store, ui, &layers.workbench, &columns, link),
                side: layers.side.as_ref().map(|side| {
                    let drawer = columns.body_rect(columns.drawer_span(side.side()));
                    below_layer(
                        arena,
                        size,
                        drawer.left,
                        drawer.top,
                        side.layout_dyn(
                            arena,
                            store,
                            ui,
                            Constraints::tight(Size::new(drawer.width(), drawer.height())),
                        ),
                    )
                }),
                dock: layers.workbench.dock().map(|dock| {
                    below_layer(
                        arena,
                        size,
                        Pt::ZERO,
                        body_top,
                        dock.layout_dyn(arena, store, ui, body),
                    )
                }),
                modal: layers.modal.as_ref().map(|modal| {
                    below_layer(
                        arena,
                        size,
                        Pt::ZERO,
                        Pt::ZERO,
                        modal.as_ref().layout_dyn(arena, store, ui, full),
                    )
                }),
            }
        })
    }
}
