// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

#[allow(unused_imports)]
use workbench_shell::app::WorkbenchShell as _;
#[allow(unused_imports)]
use workbench_shell::app_ext::AppExt as _;
#[cfg(any(test, feature = "test-support"))]
#[allow(unused_imports)]
use workbench_shell::test_support::TestSupport as _;

use gfx::{Paint, PathBuilder, Pt, Rect, Size};
use hikit::panel::PanelView;
use imba::{
    arena::Arena,
    event::{Event, EventResult, MouseButton},
    list::{ListCommand, ListSlice, ListView},
    scroll::{ScrollCommand, ScrollView},
    store::Store,
    ui::UiCtx,
    View, Widget,
};

const ROW_HEIGHT: Pt = Pt(13.0);
const INDENT: Pt = Pt(9.0);
const BRANCHING: u64 = 10;
const MAX_DEPTH: u16 = 7;
const ROOTS: u64 = 100_000;

fn root_id(index: u64) -> u64 {
    (index + 1) << 32
}

fn child_id(parent: u64, pick: u64) -> u64 {
    (parent & !0xFFFF_FFFF) | ((parent & 0xFFFF_FFFF) * 16 + pick)
}

fn depth_of(id: u64) -> u16 {
    let mut path = id & 0xFFFF_FFFF;
    let mut depth = 0;
    while path > 0 {
        path /= 16;
        depth += 1;
    }
    depth
}

fn label_of(id: u64) -> String {
    let root = id >> 32;
    let mut picks = Vec::new();
    let mut path = id & 0xFFFF_FFFF;
    while path > 0 {
        picks.push(path % 16);
        path /= 16;
    }
    picks.reverse();
    let mut label = format!("node {root}");
    for pick in picks {
        label.push_str(&format!(".{pick}"));
    }
    label
}

#[derive(Clone)]
struct TreeDemoRow {
    id: u64,
    expanded: bool,
}

#[derive(Clone)]
pub enum RowCommand {
    Toggle,
}

impl std::fmt::Display for RowCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowCommand::Toggle => out.write_str("row toggle"),
        }
    }
}

impl TreeDemoRow {
    fn expandable(&self) -> bool {
        depth_of(self.id) < MAX_DEPTH
    }

    fn inset(&self) -> Pt {
        f32::from(depth_of(self.id)) * INDENT
    }

    fn keyed(id: u64, expanded: bool, slice: &mut ListSlice<TreeDemoRow, u64>) {
        slice.push_keyed_sized(id, TreeDemoRow { id, expanded }, ROW_HEIGHT);
    }
}

impl View for TreeDemoRow {
    type Command = RowCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        _command: Self::Command,
        _fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        TreeDemoRowLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`TreeDemoRow`] displays: its layout at the offered constraints.
struct TreeDemoRowLayout<'a> {
    this: &'a TreeDemoRow,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for TreeDemoRowLayout<'a> {}

impl<'a> TreeDemoRowLayout<'a> {
    fn lay(
        &self,
        _arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <TreeDemoRow as imba::View>::Command> + 'a {
        let TreeDemoRowLayout { this, store, ui } = *self;
        let theme = ::editor::env::Themes::of(store);
        imba::eager(TreeDemoRowWidget {
            row: this,
            color: ::editor::theme::ThemeStyles::styles(&theme)
                .base()
                .color
                .unwrap_or(gfx::Color::from_argb(0xFF, 0x80, 0x80, 0x80)),
            font: hikit::fonts::ui_text_font(ui, Pt(6.5)),
            size: Size::new(constraints.max.width, ROW_HEIGHT),
        })
    }
}

impl<'a> imba::layout::Layout<'a, <TreeDemoRow as imba::View>::Command> for TreeDemoRowLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <TreeDemoRow as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <TreeDemoRow as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

struct TreeDemoRowWidget<'a> {
    row: &'a TreeDemoRow,
    color: gfx::Color,
    font: gfx::Font,
    size: Size,
}

impl<'a> Widget<'a, RowCommand> for TreeDemoRowWidget<'a> {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<RowCommand> {
        match event {
            Event::Paint { canvas, grid, .. } => {
                let at = |x: Pt, y: Pt| grid.point(gfx::Point::new(x, y));
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(self.color);
                let inset = self.row.inset();
                if self.row.expandable() {
                    let mut triangle = PathBuilder::new();
                    let center_y = ROW_HEIGHT * 0.5;
                    if self.row.expanded {
                        triangle.move_to(at(inset + Pt(2.0), center_y - Pt(0.5)));
                        triangle.line_to(at(inset + Pt(6.0), center_y - Pt(0.5)));
                        triangle.line_to(at(inset + Pt(4.0), center_y + Pt(2.0)));
                    } else {
                        triangle.move_to(at(inset + Pt(2.5), center_y - Pt(2.25)));
                        triangle.line_to(at(inset + Pt(5.5), center_y));
                        triangle.line_to(at(inset + Pt(2.5), center_y + Pt(2.25)));
                    }
                    triangle.close();
                    canvas.draw_path(&triangle.detach(), &paint);
                }
                canvas.draw_str(
                    &label_of(self.row.id),
                    at(inset + Pt(9.0), ROW_HEIGHT * 0.5 + Pt(2.25)),
                    &self.font.px(grid.density),
                    &paint,
                );
                EventResult::handled()
            }
            Event::MouseDown {
                mods: _,
                button: MouseButton::Left,
                ..
            } if self.row.expandable() => EventResult::command(RowCommand::Toggle),
            _ => EventResult::Ignored,
        }
    }
}

type Rows = ScrollView<ListView<TreeDemoRow, u64>>;

#[derive(Clone)]
pub enum Command {
    Rows(ScrollCommand<ListCommand<RowCommand>>),
}

impl std::fmt::Display for Command {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Command::Rows(command) => command.fmt(out),
        }
    }
}

#[derive(Clone)]
pub(crate) struct TreeDemoView {
    rows: Rows,
}

impl TreeDemoView {
    pub fn new() -> Self {
        let mut slice: ListSlice<TreeDemoRow, u64> = ListSlice::new();
        for index in 0..ROOTS {
            TreeDemoRow::keyed(root_id(index), false, &mut slice);
        }
        Self {
            rows: ScrollView::new(ListView::from_slice(slice)),
        }
    }

    #[cfg(test)]
    pub fn row_count(&self) -> usize {
        self.rows.content().len()
    }

    #[cfg(test)]
    pub fn content_height(&self) -> Pt {
        self.rows.content().total_height()
    }

    fn toggle(&mut self, index: usize) {
        let tree = self.rows.content_mut();
        let Some(id) = tree.key_at(index).copied() else {
            return;
        };
        let Some(range) = tree.row_range(&id) else {
            return;
        };
        if range.len() > 1 {
            let mut slice: ListSlice<TreeDemoRow, u64> = ListSlice::new();
            TreeDemoRow::keyed(id, false, &mut slice);
            tree.splice_slice_animated(range, slice);
        } else if depth_of(id) < MAX_DEPTH {
            let mut slice: ListSlice<TreeDemoRow, u64> = ListSlice::new();
            TreeDemoRow::keyed(id, true, &mut slice);
            for pick in 1..=BRANCHING {
                TreeDemoRow::keyed(child_id(id, pick), false, &mut slice);
            }
            slice.cover(id, 0..(BRANCHING as usize + 1));
            tree.splice_slice_animated(range, slice);
        }
    }
}

impl Default for TreeDemoView {
    fn default() -> Self {
        Self::new()
    }
}

impl View for TreeDemoView {
    type Command = Command;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            Command::Rows(ScrollCommand::Content(ListCommand::Child(
                index,
                RowCommand::Toggle,
            ))) => {
                self.toggle(index);
            }

            Command::Rows(ScrollCommand::Content(ListCommand::Focus(index, then))) => {
                fx.scope(Command::Rows, |fx| {
                    self.rows.perform(
                        store,
                        ui,
                        ScrollCommand::Content(ListCommand::Focus(index, None)),
                        fx,
                    )
                });
                if let Some(inner) = then {
                    if let ListCommand::Child(index, RowCommand::Toggle) = *inner {
                        self.toggle(index);
                    }
                }
            }
            Command::Rows(command) => fx.scope(Command::Rows, |fx| {
                self.rows.perform(store, ui, command, fx)
            }),
        }
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        {
            use imba::layout::LayoutExt as _;
            self.rows
                .display(arena, store, ui)
                .map_layout(Command::Rows)
        }
    }
}

impl PanelView for TreeDemoView {
    type Place = hikit::navigation::NoPlace;

    fn title(&self, _store: &Store) -> String {
        "Tree Demo".to_owned()
    }

    fn dismantle(&mut self, _store: &mut Store) {}

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub struct OpenTreeDemo;

impl himark::commands::HimarkCommand for OpenTreeDemo {
    fn id(&self) -> &'static str {
        "demo.tree"
    }
    fn name(&self) -> String {
        "Open Tree Demo".to_owned()
    }
    fn perform(
        &self,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
            return;
        };
        let ui = ui;
        let mut entity =
            workbench::window::Windows::window(store, window).expect("the window entity");
        let _ = entity.open_panel(store, ui, Box::new(TreeDemoView::new()), fx);
        workbench::window::Windows::put(store, window, entity);
    }
}
