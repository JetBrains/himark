// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Font, Paint, PathBuilder, Point, Pt, Rect, Size};
use imba::{
    constraints::Constraints,
    effect::Effects,
    event::{Event, EventResult, Key, MouseButton},
    leaf::leaf,
    list::{ListCommand, ListSlice, ListView},
    scroll::{ScrollCommand, ScrollView},
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    Thunk, View,
};

use crate::chrome::ComboChrome;
use crate::list_keyboard::{ItemSource, ListKeyCommand, ListKeyboardController, Searcher};
use imba::list::{ActivateTrigger, ListOps};

const MENU_MAX_ROWS: usize = 9;

pub trait ComboItem: View + Clone + Send + Sync + 'static {
    fn id(&self) -> &str;

    fn cell_label(&self) -> String;

    fn search_label(&self) -> String {
        self.cell_label()
    }

    fn selectable(&self) -> bool {
        true
    }
}

pub fn measured<T: ComboItem>(item: &T, store: &Store, ui: &UiCtx) -> Size
where
    T::Command: Send + 'static,
{
    let arena = imba::arena::Arena::default();
    let size = imba::layout::Layout::layout(
        item.display(&arena, store, ui),
        &arena,
        Constraints {
            min: Size::default(),
            max: Size::new(Pt::INFINITY, Pt::INFINITY),
        },
    )
    .size();
    size
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComboOption {
    pub id: String,
    pub label: String,

    pub trail: Option<String>,

    /// A GROUP HEADING: never pickable, drawn dim — the tree's
    /// branch row (a harness over its models).
    pub heading: bool,
    /// The row indents under its group heading.
    pub indent: bool,
}

impl ComboOption {
    pub fn plain(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            trail: None,
            heading: false,
            indent: false,
        }
    }

    /// A group heading row — unpickable, skipped by the keyboard.
    pub fn heading(label: impl Into<String>) -> Self {
        let label = label.into();
        Self {
            id: format!("\u{0}heading-{label}"),
            label,
            trail: None,
            heading: true,
            indent: false,
        }
    }

    /// The row indents under its group heading.
    pub fn indented(mut self) -> Self {
        self.indent = true;
        self
    }
}

impl View for ComboOption {
    type Command = std::convert::Infallible;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        command: Self::Command,
        _fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {}
    }

    fn display<'a>(
        &'a self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        let mut style = crate::ui::RowStyle::standard(store, ui);
        if self.heading {
            // The branch row wears the trail's dress: dim, small.
            style.label = style.trail.clone();
        } else if self.indent {
            style.inset += crate::ui::space::L;
        }
        let mut row = crate::ui::ListRow::new(arena, style).label(self.label.clone());
        if let Some(trail) = &self.trail {
            row = row.trail(trail.clone());
        }
        row
    }
}

impl ComboItem for ComboOption {
    fn id(&self) -> &str {
        &self.id
    }

    fn cell_label(&self) -> String {
        self.label.clone()
    }

    fn selectable(&self) -> bool {
        !self.heading
    }
}

type OptionList<T> = ScrollView<ListView<T, String>>;

pub(crate) struct OptionSearcher<T>(std::marker::PhantomData<fn() -> T>);

impl<T> Clone for OptionSearcher<T> {
    fn clone(&self) -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T> Default for OptionSearcher<T> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T> Searcher for OptionSearcher<T>
where
    T: ComboItem,
    T::Command: Send + 'static,
{
    type View = OptionList<T>;
    type Key = String;

    fn capture(&self, view: &Self::View) -> ItemSource<String> {
        let list = view.content().clone();
        Box::new(move || {
            let mut items = Vec::new();
            for (index, row) in list.rows().enumerate() {
                if let Some(key) = list.key_at(index) {
                    items.push((row.search_label(), key.clone()));
                }
            }
            items
        })
    }

    fn generation(&self, view: &Self::View) -> u64 {
        view.content().generation()
    }
}

#[derive(Clone)]
pub struct Combo<T: ComboItem = ComboOption>
where
    T::Command: Send + 'static,
{
    pub label: &'static str,

    /// A compact cell drops the legend label once a value is picked —
    /// the label only serves as the placeholder.
    pub compact: bool,

    pub picked: usize,
    pub open: bool,
    menu: ListKeyboardController<OptionList<T>, OptionSearcher<T>>,
}

#[derive(Clone)]
pub enum ComboCommand<C = std::convert::Infallible> {
    Open,
    Close,

    Pick(usize),

    Menu(Box<ListKeyCommand<ScrollCommand<ListCommand<C>>>>),
}

impl<C: std::fmt::Display> std::fmt::Display for ComboCommand<C> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComboCommand::Menu(command) => command.fmt(out),
            ComboCommand::Open => out.write_str("combo open"),
            ComboCommand::Close => out.write_str("combo close"),
            ComboCommand::Pick(_) => out.write_str("combo pick"),
        }
    }
}

impl<C> ComboCommand<C> {
    pub fn picks(&self) -> bool {
        match self {
            ComboCommand::Pick(_) => true,
            ComboCommand::Menu(command) => matches!(
                command.as_ref(),
                ListKeyCommand::Inner(ScrollCommand::Content(ListCommand::Activate(..)))
            ),
            _ => false,
        }
    }
}

impl<T: ComboItem> Combo<T>
where
    T::Command: Send + 'static,
{
    pub fn new(store: &imba::store::Store, ui: &imba::ui::UiCtx, label: &'static str) -> Self {
        Self {
            label,
            compact: false,
            picked: 0,
            open: false,
            menu: ListKeyboardController::searchable(
                ScrollView::new(
                    ListView::empty().with_selection(imba::list::SelectionStyle::default()),
                ),
                OptionSearcher::default(),
                store,
                ui,
            ),
        }
    }

    fn list(&self) -> &ListView<T, String> {
        self.menu.inner().content()
    }

    fn list_mut(&mut self) -> &mut ListView<T, String> {
        self.menu.inner_mut().content_mut()
    }

    pub fn set_options(&mut self, store: &Store, ui: &UiCtx, options: Vec<T>) {
        let kept = self.value().map(|old| old.id().to_owned());
        let mut slice = ListSlice::new();
        for option in options {
            let height = measured(&option, store, ui).height;
            let id = option.id().to_owned();
            if option.selectable() {
                slice.push_keyed_sized(id, option, height);
            } else {
                slice.push_sized(option, height);
            }
        }
        let len = self.list().len();
        self.list_mut().splice_slice(0..len, slice);
        self.list_mut()
            .set_selection_style(crate::rows::selection_style(store));
        let position = kept
            .and_then(|id| self.position_of(&id))
            .or_else(|| self.list().rows().position(|option| option.selectable()));
        self.picked = position
            .unwrap_or(0)
            .min(self.list().len().saturating_sub(1));
    }

    fn position_of(&self, id: &str) -> Option<usize> {
        self.list()
            .rows()
            .position(|option| option.selectable() && option.id() == id)
    }

    pub fn pick_id(&mut self, id: &str) {
        if let Some(index) = self.position_of(id) {
            self.picked = index;
        }
    }

    pub fn value(&self) -> Option<T> {
        self.list()
            .rows_from(self.picked)
            .next()
            .filter(|option| option.selectable())
    }

    pub fn options(&self) -> Vec<T> {
        self.list().rows().collect()
    }

    pub fn len(&self) -> usize {
        self.list().len()
    }

    pub fn is_empty(&self) -> bool {
        self.list().is_empty()
    }

    pub fn cell_width(&self, ui: &UiCtx, chrome: &ComboChrome) -> Pt {
        let label_font = crate::fonts::ui_font(ui, chrome.label_size);
        let value_font = crate::fonts::ui_text_font(ui, chrome.value_size);
        let value = self
            .value()
            .map(|option| imba::layout::text_advance(ui, &value_font, &option.cell_label()));
        let label = match self.compact && value.is_some() {
            true => None,
            false => Some(tracked_width(ui, &label_font, self.label)),
        };
        let mut width = chrome.pad;
        if let Some(label) = label {
            width += label + chrome.gap;
        }
        if let Some(value) = value {
            width += value;
        }
        width + chrome.gap + chrome.chevron + chrome.pad
    }

    pub fn cell<'a>(
        &'a self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        height: Pt,
    ) -> impl Thunk<'a, ComboCommand<T::Command>> + 'a {
        let themes = editor::env::Themes::of(store);
        let chrome = themes.part(ComboChrome::KEY);

        let rule = chrome.menu_border.0;
        let width = self.cell_width(ui, &chrome);
        let label_font = crate::fonts::ui_font(ui, chrome.label_size);
        let value_font = crate::fonts::ui_text_font(ui, chrome.value_size);
        let value = self.value().map(|option| option.cell_label());
        let label = match self.compact && value.is_some() {
            true => None,
            false => Some(self.label),
        };
        let open = self.open;

        let cell = leaf::<ComboCommand<T::Command>>(width, height)
            .paint_below({
                let chrome = chrome.clone();
                let label_font = label_font.clone();
                let value_font = value_font.clone();
                let value = value.clone();
                let shaper = imba::layout::TextShaper::of(ui);
                move |_arena, canvas, grid, rect| {
                    let _ = rule;
                    // The PILL: a capsule behind the cell, not a
                    // ruled strip (docs/himark-islands-default.png).
                    let mut paint = Paint::default();
                    paint.set_anti_alias(true);
                    paint.set_color(chrome.pill_fill.0);
                    let inset = ((rect.height() - chrome.value_size - Pt(7.0)) * 0.5).max(Pt(1.5));
                    let pill = grid.rect(Rect::from_ltrb(
                        rect.left + Pt(0.5),
                        rect.top + inset,
                        rect.right - Pt(2.5),
                        rect.bottom - inset,
                    ));
                    let radius = pill.height() * 0.5;
                    canvas.draw_round_rect(pill, radius, radius, &paint);

                    let mut x = rect.left + chrome.pad;
                    let mid = rect.top + rect.height() * 0.5;
                    if let Some(label) = label {
                        x = draw_tracked(
                            &shaper,
                            canvas,
                            grid,
                            &label_font,
                            chrome.label_color.0,
                            label,
                            x,
                            mid + chrome.label_size * 0.35,
                        );
                        x += chrome.gap;
                    }
                    if let Some(value) = &value {
                        x += shaper.draw(
                            canvas,
                            grid,
                            &value_font,
                            value,
                            chrome.value_color.0,
                            Pt::ZERO,
                            x,
                            mid + chrome.value_size * 0.35,
                        );
                    }
                    x += chrome.gap;
                    let mut chevron = Paint::default();
                    chevron.set_anti_alias(true);
                    chevron.set_stroke(true);
                    chevron.set_stroke_width(grid.length(Pt(1.0)));
                    chevron.set_color(chrome.chevron_color.0);
                    let half = chrome.chevron * 0.5;
                    let mut path = PathBuilder::new();
                    path.move_to(grid.point(Point::new(x, mid - half * 0.35)));
                    path.line_to(grid.point(Point::new(x + half, mid + half * 0.4)));
                    path.line_to(grid.point(Point::new(x + chrome.chevron, mid - half * 0.35)));
                    canvas.draw_path(&path.detach(), &chevron);
                }
            })
            .event(|_arena, event, _size| match event {
                Event::MouseDown {
                    button: MouseButton::Left,
                    ..
                } => EventResult::command(ComboCommand::Open),
                _ => EventResult::Ignored,
            });

        let thunk: imba::ThunkBox<'a, ComboCommand<T::Command>> = if open {
            let widest = self
                .list()
                .rows()
                .map(|option| measured(&option, store, ui).width)
                .fold(Pt::ZERO, Pt::max);
            let seed = MenuSeed {
                menu: &self.menu,
                store,
                ui,
                chrome,
                widest,
                rows: self.list().len(),
                searching: self.menu.searching(),
            };
            imba::ThunkBox::new(
                arena,
                cell.overlay(
                    imba::overlay::WINDOW,
                    move |host_size: Size, anchor: Rect| seed.layout(arena, host_size, anchor),
                ),
            )
        } else {
            imba::ThunkBox::new(arena, cell)
        };
        thunk
    }
}

impl<T: ComboItem> View for Combo<T>
where
    T::Command: Send + 'static,
{
    type Command = ComboCommand<T::Command>;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        use imba::focus::FocusData;
        // The key table is the controller's; the surface keeps only
        // its own close.
        let searching = self.menu.searching();
        let own = FocusData {
            on_key: Some(Box::new(move |key, _mods| match key {
                Key::Escape if !searching => EventResult::command(ComboCommand::Close),
                _ => EventResult::Ignored,
            })),
            ..FocusData::default()
        };
        own.merge_under(
            self.menu
                .focus_data(store, ui)
                .map(|command| ComboCommand::Menu(Box::new(command))),
        )
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {
            ComboCommand::Open => {
                self.list_mut()
                    .set_selection_style(crate::rows::selection_style(store));
                self.open = !self.is_empty();
                if !self.open {
                    return;
                }

                fx.scope(
                    |command| ComboCommand::Menu(Box::new(command)),
                    |fx| self.menu.clear(store, ui, fx),
                );
                if let Some(key) = self.list().key_at(self.picked).cloned() {
                    // select_only arms the reveal — the opened menu
                    // scrolls the standing pick into view.
                    self.list_mut().select_only(key);
                }
            }
            ComboCommand::Close => {
                self.open = false;
            }
            ComboCommand::Pick(index) => {
                let selectable = index < self.len()
                    && self
                        .list()
                        .rows_from(index)
                        .next()
                        .is_some_and(|option| option.selectable());
                if selectable {
                    self.open = false;
                    self.picked = index;
                }
            }
            ComboCommand::Menu(command) => {
                type Menu<T> = ListKeyboardController<OptionList<T>, OptionSearcher<T>>;
                if let Some((index, trigger)) = Menu::<T>::activated(command.as_ref()) {
                    let searching = self.menu.searching();
                    self.perform(store, ui, ComboCommand::Pick(index), fx);
                    if let (ActivateTrigger::Enter, true) = (trigger, searching) {
                        return self.perform(
                            store,
                            ui,
                            ComboCommand::Menu(Box::new(ListKeyCommand::Clear)),
                            fx,
                        );
                    }
                    return;
                }
                fx.scope(
                    |command| ComboCommand::Menu(Box::new(command)),
                    |fx| self.menu.perform(store, ui, *command, fx),
                );
            }
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        ComboLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// The combo's cell at the offered height.
struct ComboLayout<'a, T: ComboItem> {
    this: &'a Combo<T>,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a, T: ComboItem> imba::layout::LayoutValue for ComboLayout<'a, T> {}

impl<'a, T: ComboItem> ComboLayout<'a, T>
where
    T::Command: Send + 'static,
{
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <Combo<T> as imba::View>::Command> + 'a {
        let ComboLayout { this, store, ui } = *self;
        this.cell(arena, store, ui, constraints.max.height)
    }
}

impl<'a, T: ComboItem> imba::layout::Layout<'a, <Combo<T> as imba::View>::Command>
    for ComboLayout<'a, T>
where
    T::Command: Send + 'static,
{
    type Thunk = imba::ThunkBox<'a, <Combo<T> as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <Combo<T> as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

/// The per-glyph tracking of chrome caps labels — `Text::tracking`
/// takes the same value where labels ride the layout path.
pub(crate) const LABEL_TRACKING: Pt = Pt(0.75);

pub fn tracked_width(ui: &UiCtx, font: &Font, text: &str) -> Pt {
    imba::layout::TextShaper::of(ui).tracked_advance(font, text, LABEL_TRACKING)
}

pub(crate) fn draw_tracked(
    shaper: &imba::layout::TextShaper,
    canvas: &gfx::Canvas<'_>,
    grid: gfx::Grid,
    font: &Font,
    color: gfx::Color,
    text: &str,
    x: Pt,
    baseline: Pt,
) -> Pt {
    x + shaper.draw(canvas, grid, font, text, color, LABEL_TRACKING, x, baseline)
}

struct MenuSeed<'a, T: ComboItem>
where
    T::Command: Send + 'static,
{
    menu: &'a ListKeyboardController<OptionList<T>, OptionSearcher<T>>,
    store: &'a Store,
    ui: &'a UiCtx,
    chrome: std::sync::Arc<ComboChrome>,
    widest: Pt,
    rows: usize,
    searching: bool,
}

impl<'a, T: ComboItem> MenuSeed<'a, T>
where
    T::Command: Send + 'static,
{
    fn layout(
        self,
        arena: &'a imba::arena::Arena,
        host_size: Size,
        anchor: Rect,
    ) -> Vec<(Point, imba::ThunkBox<'a, ComboCommand<T::Command>>)> {
        let chrome = self.chrome;

        let width = self
            .widest
            .max(anchor.width())
            .max(chrome.menu_min_width)
            .min(host_size.width);
        let visible = self.rows.min(MENU_MAX_ROWS);
        let desired = visible as f32 * chrome.menu_row_height + Pt(1.0);
        let x = anchor.left.min(host_size.width - width).max(Pt(0.0));

        let above = anchor.top.max(Pt(0.0));
        let below = (host_size.height - anchor.bottom).max(Pt(0.0));
        let (height, y) = if above >= desired {
            (desired, anchor.top - desired)
        } else if below >= desired {
            (desired, anchor.bottom)
        } else if above >= below {
            let height = desired.min(above).max(chrome.menu_row_height + Pt(1.0));
            (height, (anchor.top - height).max(Pt(0.0)))
        } else {
            let height = desired.min(below).max(chrome.menu_row_height + Pt(1.0));
            (
                height,
                anchor.bottom.min(host_size.height - height).max(Pt(0.0)),
            )
        };
        let viewport_height = height - Pt(1.0);

        let mut menu = imba::container::Container::new(arena, Size::new(width, height));

        let fill = chrome.menu_fill.0;
        let border = chrome.menu_border.0;
        menu.place(
            Pt(0.0),
            Pt(0.0),
            leaf::<ComboCommand<T::Command>>(width, height).paint_instead(
                move |_arena, canvas, grid, rect| {
                    let mut paint = Paint::default();
                    paint.set_color(fill);
                    let rect = grid.rect(rect);
                    canvas.draw_rect(rect, &paint);
                    let stroke = grid.length(Pt(0.5));
                    paint.set_stroke(true);
                    paint.set_stroke_width(stroke);
                    paint.set_color(border);
                    canvas.draw_rect(rect.with_inset((stroke * 0.5, stroke * 0.5)), &paint);
                },
            ),
        );

        let rows = imba::layout::Layout::layout(
            self.menu.display(arena, self.store, self.ui),
            arena,
            Constraints::tight(Size::new(width - Pt(1.0), viewport_height)),
        )
        .map(|command| ComboCommand::Menu(Box::new(command)));
        menu.place(Pt(0.5), Pt(0.5), rows);

        // The key table lives in the controller's own overlay; the
        // menu keeps only its close.
        let searching = self.searching;
        menu.place(
            Pt(0.0),
            Pt(0.0),
            leaf::<ComboCommand<T::Command>>(width, height).event(move |_arena, event, _size| {
                match event {
                    Event::KeyDown {
                        key: Key::Escape, ..
                    } if !searching => EventResult::command(ComboCommand::Close),
                    _ => EventResult::Ignored,
                }
            }),
        );

        let backdrop = leaf::<ComboCommand<T::Command>>(host_size.width, host_size.height).event(
            |_arena, event, _size| match event {
                Event::MouseDown { .. } => EventResult::command(ComboCommand::Close),
                _ => EventResult::Ignored,
            },
        );
        vec![
            (
                Point::new(Pt(0.0), Pt(0.0)),
                imba::ThunkBox::new(arena, backdrop),
            ),
            (Point::new(x, y), imba::ThunkBox::new(arena, menu)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ui() -> UiCtx {
        let ui = UiCtx::dont_use_too_slow();
        ui
    }

    fn stacked(store: &Store, ui: &UiCtx, count: usize) -> Combo {
        let mut combo = Combo::new(store, ui, "DIR");
        combo.set_options(
            store,
            ui,
            (0..count)
                .map(|index| ComboOption::plain(format!("id-{index}"), format!("Folder {index}")))
                .collect(),
        );
        combo
    }

    fn drive(combo: &mut Combo, store: &mut Store, ui: &UiCtx, command: ComboCommand) {
        let mut batch = imba::effect::Batch::new();
        combo.perform(store, ui, command, &mut batch.effects());
    }

    #[test]
    fn picks_ride_ids_and_the_cursor() {
        let mut store = Store::new();
        let ui = test_ui();
        let mut combo = stacked(&store, &ui, 30);
        combo.pick_id("id-7");
        assert_eq!(combo.picked, 7);

        combo.set_options(
            &store,
            &ui,
            (5..30)
                .map(|index| ComboOption::plain(format!("id-{index}"), format!("Folder {index}")))
                .collect(),
        );
        assert_eq!(combo.value().expect("picked").id, "id-7");

        drive(&mut combo, &mut store, &ui, ComboCommand::Open);
        assert!(combo.open);
        // Two steps down and Enter, through the same commands the
        // controller's key table emits.
        let step = combo.menu.step_index(2).expect("a stepped row");
        let select = ComboCommand::Menu(Box::new(combo.menu.select_command(step)));
        drive(&mut combo, &mut store, &ui, select);
        let at = combo.menu.cursor_index().expect("a cursor row");
        let pick = ComboCommand::Menu(Box::new(
            combo.menu.activate_command(at, ActivateTrigger::Enter),
        ));
        drive(&mut combo, &mut store, &ui, pick);
        assert!(!combo.open);
        assert_eq!(combo.value().expect("picked").id, "id-9");
    }

    #[test]
    fn opening_recolors_the_selected_row_for_the_current_theme() {
        let mut store = Store::new();
        let ui = test_ui();
        editor::env::Themes::set(&mut store, editor::theme::embedded());
        let mut combo = stacked(&store, &ui, 3);
        let dark = crate::rows::selection_style(&store);
        assert_eq!(combo.list().selection_style().unwrap().fill, dark.fill);

        editor::env::Themes::set(&mut store, editor::theme::light());
        let light = crate::rows::selection_style(&store);
        assert_ne!(dark.fill, light.fill);
        drive(&mut combo, &mut store, &ui, ComboCommand::Open);

        assert_eq!(
            combo.list().selection_style().unwrap().fill,
            light.fill,
            "opening under light mode replaces the cached dark selection"
        );
    }

    #[test]
    fn the_searcher_projects_the_options() {
        let store = Store::new();
        let ui = test_ui();
        let combo = stacked(&store, &ui, 3);
        let source = OptionSearcher::default().capture(combo.menu.inner());
        let items = source();
        assert_eq!(
            items,
            vec![
                ("Folder 0".to_owned(), "id-0".to_owned()),
                ("Folder 1".to_owned(), "id-1".to_owned()),
                ("Folder 2".to_owned(), "id-2".to_owned()),
            ]
        );
    }
}

/// A combo's test-visible shape — shared by every surface probe.
#[doc(hidden)]
pub struct ComboProbe {
    pub labels: Vec<String>,
    pub picked: Option<String>,
    pub open: bool,
}
