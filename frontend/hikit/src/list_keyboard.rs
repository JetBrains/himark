// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! THE keyboard layer for list and tree surfaces
//! (docs/ui/list-keyboard.md): the arrow/Enter/Escape/fold table
//! declared once, speed-search folded in as an OPTION (`Searcher`
//! supplied). Every selection edit it initiates descends as
//! `ListCommand::Select(index)`; activation as
//! `ListCommand::Activate(index, trigger)` — the surface reacts by
//! inspecting the command stream it already routes.

use std::any::Any;
use std::hash::Hash;

use gfx::{Paint, Pt, Rect, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    effect::{AnyEffect, CancellationToken, Effect, EffectHandler, Effects},
    event::{Event, EventResult, Key as InputKey},
    list::{Edge, ListOps},
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    View,
};

use editor::editor_view::EditorView;

use imba::list::ActivateTrigger;

pub type ItemSource<K> = Box<dyn FnOnce() -> Vec<(String, K)> + Send + Sync>;

pub trait Searcher: Clone + Send + Sync + 'static {
    type View: View;
    type Key: Clone + Eq + Hash + Send + Sync + 'static;

    fn capture(&self, view: &Self::View) -> ItemSource<Self::Key>;

    fn generation(&self, view: &Self::View) -> u64;
}

/// A searcher over a SCROLLED list: the inner searcher reads the
/// scroll view's content. The desktop drawers own their scroll
/// (`modal::Scrolled`'s law), so their lists sit in a `ScrollView`
/// under the controller.
#[derive(Clone)]
pub struct ScrolledSearcher<S>(pub S);

impl<S> Searcher for ScrolledSearcher<S>
where
    S: Searcher,
    <S::View as View>::Command: Send + 'static,
{
    type View = imba::scroll::ScrollView<S::View>;
    type Key = S::Key;

    fn capture(&self, view: &Self::View) -> ItemSource<S::Key> {
        self.0.capture(view.content())
    }

    fn generation(&self, view: &Self::View) -> u64 {
        self.0.generation(view.content())
    }
}

/// The keys-only default: a controller without a search lane never
/// captures or launches anything; this type exists so `S` has a
/// well-formed stand-in (`fn() -> T` keeps it Send+Sync regardless
/// of the view).
pub struct NoSearcher<T>(std::marker::PhantomData<fn() -> T>);

impl<T> Clone for NoSearcher<T> {
    fn clone(&self) -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<T> Searcher for NoSearcher<T>
where
    T: ListOps + 'static,
{
    type View = T;
    type Key = T::Key;

    fn capture(&self, _view: &T) -> ItemSource<T::Key> {
        Box::new(Vec::new)
    }

    fn generation(&self, _view: &T) -> u64 {
        0
    }
}

pub use imba::list::subsequence_match;

pub struct SpeedSearchEffect {
    run: Box<dyn FnOnce() -> Box<dyn Any + Send + Sync> + Send + Sync>,
    stamp: (String, u64),
}

/// `matched` rides an `Arc`: the landing is read-only (the fold only
/// borrows the keys), and the command must clone (`imba::Command`).
#[derive(Clone)]
pub struct SpeedSearchMatches {
    pub(crate) matched: std::sync::Arc<dyn Any + Send + Sync>,
    pub(crate) stamp: (String, u64),
}

impl std::fmt::Display for SpeedSearchEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "speed search {}", self.stamp.0)
    }
}

impl Effect for SpeedSearchEffect {
    type Result = SpeedSearchMatches;
}

pub struct SpeedSearchHandler;

impl EffectHandler<SpeedSearchEffect> for SpeedSearchHandler {
    async fn handle(&self, effect: SpeedSearchEffect) -> SpeedSearchMatches {
        SpeedSearchMatches {
            matched: std::sync::Arc::from((effect.run)()),
            stamp: effect.stamp,
        }
    }
}

/// The landing's selection ride: a `perform` cannot hand a command
/// back up the tree, so the first-match `Select` (and nothing else)
/// round-trips through this always-ready effect and descends from
/// the root — the surface sees it like every other selection edit.
pub struct AnnounceSelect;

impl std::fmt::Display for AnnounceSelect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("announce select")
    }
}

impl Effect for AnnounceSelect {
    type Result = ();
}

pub struct AnnounceSelectHandler;

impl EffectHandler<AnnounceSelect> for AnnounceSelectHandler {
    async fn handle(&self, _effect: AnnounceSelect) {}
}

#[derive(Clone)]
pub enum ListKeyCommand<C> {
    Inner(C),

    /// Left/Right on the cursor row. Fold stays a SURFACE-handled
    /// command, uniformly — the controller carries no fold policy
    /// (the eager trees answer with `Forest::fold_cursor`, the lazy
    /// ones with their own states).
    Fold {
        index: usize,
        expand: bool,
    },

    // — the search lane, only reachable with a Searcher: —
    Input(::editor::editor_view::EditorCommand),

    Landed(SpeedSearchMatches),

    Clear,

    Refresh,
}

impl<C: std::fmt::Display> std::fmt::Display for ListKeyCommand<C> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ListKeyCommand::Inner(command) => command.fmt(out),
            ListKeyCommand::Input(command) => command.fmt(out),
            ListKeyCommand::Fold { .. } => out.write_str("fold"),
            ListKeyCommand::Landed(_) => out.write_str("speed search landed"),
            ListKeyCommand::Clear => out.write_str("speed search clear"),
            ListKeyCommand::Refresh => out.write_str("speed search refresh"),
        }
    }
}

struct SearchLane<S> {
    searcher: S,
    /// The SHADOW input: a real one-line input editor (value host,
    /// own document) — real because typing must be REAL typing: IME
    /// composition, dead keys, backspace, clipboard all come free.
    /// Renders as a compact query pill only while non-empty.
    input: EditorView,
    /// THE filter lane: one in-flight run, a newer query supersedes
    /// (fx.relaunch — ask-answer never conflates).
    lane: Option<CancellationToken>,
    /// The launch guard stamp: (query, items generation).
    launched: Option<(String, u64)>,
}

impl<S: Clone> Clone for SearchLane<S> {
    fn clone(&self) -> Self {
        Self {
            searcher: self.searcher.clone(),
            input: self.input.clone(),
            lane: self.lane,
            launched: self.launched.clone(),
        }
    }
}

pub struct ListKeyboardController<T, S = NoSearcher<T>>
where
    T: ListOps,
    S: Searcher<View = T, Key = T::Key>,
{
    inner: T,
    /// Left/Right emit `Fold` only for surfaces that opted in — on a
    /// flat list the keys stay unconsumed (a combo's input keeps its
    /// caret motion).
    folds: bool,
    search: Option<SearchLane<S>>,
    /// Whether the query shows as the controller's own pill over the
    /// rows. A surface that HOSTS the query field itself (the Files
    /// tab's filter) turns the pill off and lays `query_input` where
    /// its design puts it.
    pill: bool,
}

impl<T, S> Clone for ListKeyboardController<T, S>
where
    T: ListOps + Clone,
    S: Searcher<View = T, Key = T::Key>,
{
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            folds: self.folds,
            search: self.search.clone(),
            pill: self.pill,
        }
    }
}

impl<T> ListKeyboardController<T, NoSearcher<T>>
where
    T: ListOps + 'static,
{
    /// Keys only: the table without a pill, a lane or a stamp.
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            folds: false,
            search: None,
            pill: true,
        }
    }
}

impl<T, S> ListKeyboardController<T, S>
where
    T: ListOps,
    S: Searcher<View = T, Key = T::Key>,
{
    /// Keys only, in a searchable-typed slot: the table without a
    /// lane — for a face whose OWN input owns typing (the peeker),
    /// where a seated speed-search input would steal the keys.
    pub fn keys_only(inner: T) -> Self {
        Self {
            inner,
            folds: false,
            search: None,
            pill: true,
        }
    }

    /// Keys plus the speed-search lane.
    pub fn searchable(
        inner: T,
        searcher: S,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
    ) -> Self {
        let mut input = EditorView::input(PILL_INPUT_WIDTH, store, ui);
        input.focus_text();
        Self {
            inner,
            folds: false,
            search: Some(SearchLane {
                searcher,
                input,
                lane: None,
                launched: None,
            }),
            pill: true,
        }
    }

    /// Trees opt into Left/Right emitting `Fold`.
    pub fn with_folds(mut self) -> Self {
        self.folds = true;
        self
    }

    /// The surface hosts the query field itself: no pill over the
    /// rows. Lay `query_input` and route its commands back through
    /// `ListKeyCommand::Input`.
    pub fn without_pill(mut self) -> Self {
        self.pill = false;
        self
    }

    /// The speed-search input editor, for a surface that shows it in
    /// its own field (see `without_pill`).
    pub fn query_input(&self) -> Option<&EditorView> {
        self.search.as_ref().map(|lane| &lane.input)
    }

    /// Replaces the searcher, for a surface whose row names change
    /// without a change of the keys.
    pub fn set_searcher(&mut self, searcher: S) {
        if let Some(lane) = self.search.as_mut() {
            lane.searcher = searcher;
        }
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    pub fn searching(&self) -> bool {
        !self.query().is_empty()
    }

    pub fn query(&self) -> String {
        let Some(lane) = &self.search else {
            return String::new();
        };
        let mut view = lane.input.document.text().view();
        let byte_count = view.byte_count();
        view.byte_string(0, byte_count)
    }

    pub fn clear(
        &mut self,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        fx: &mut Effects<'_, ListKeyCommand<T::Command>>,
    ) where
        T::Command: Send + 'static,
    {
        let Some(lane) = &mut self.search else {
            return;
        };
        lane.input = EditorView::input(PILL_INPUT_WIDTH, store, ui);
        lane.input.focus_text();
        lane.launched = None;
        if let Some(token) = lane.lane.take() {
            fx.cancel(token);
        }
        self.inner.clear_matches();
    }

    fn relaunch(&mut self, fx: &mut Effects<'_, ListKeyCommand<T::Command>>)
    where
        T::Command: Send + 'static,
    {
        let query = self.query();
        let Some(lane) = &mut self.search else {
            return;
        };
        if query.is_empty() {
            lane.launched = None;
            if let Some(token) = lane.lane.take() {
                fx.cancel(token);
            }
            self.inner.clear_matches();
            return;
        }
        let generation = lane.searcher.generation(&self.inner);
        let stamp = (query.clone(), generation);
        if lane.launched.as_ref() == Some(&stamp) {
            return;
        }
        lane.launched = Some(stamp.clone());
        let source = lane.searcher.capture(&self.inner);
        let effect = SpeedSearchEffect {
            run: Box::new(move || {
                let term = query.to_lowercase();
                let matched: Vec<T::Key> = source()
                    .into_iter()
                    .filter(|(label, _)| subsequence_match(label, &term))
                    .map(|(_, key)| key)
                    .collect();
                Box::new(matched)
            }),
            stamp,
        };
        fx.relaunch_erased(
            &mut lane.lane,
            AnyEffect::new(effect).map(ListKeyCommand::Landed),
        );
    }

    /// THE key table — one declaration, served to both `focus_data`
    /// and the keymap leaf the controller's `display` plants.
    fn table_key(&self, key: InputKey) -> EventResult<ListKeyCommand<T::Command>> {
        let searching = self.searching();
        let select = |index: Option<usize>| match index {
            Some(index) => {
                EventResult::command(ListKeyCommand::Inner(self.inner.select_command(index)))
            }
            // The panel owns its movement keys even with nothing to
            // move to — they never leak to what sits behind it.
            None => EventResult::handled(),
        };
        match key {
            InputKey::Up if searching => select(self.inner.matched_step_index(-1)),
            InputKey::Down if searching => select(self.inner.matched_step_index(1)),
            InputKey::Up => select(self.inner.step_index(-1)),
            InputKey::Down => select(self.inner.step_index(1)),
            InputKey::Home if searching => select(self.inner.matched_edge_index(Edge::First)),
            InputKey::End if searching => select(self.inner.matched_edge_index(Edge::Last)),
            InputKey::Home => select(self.inner.edge_index(Edge::First)),
            InputKey::End => select(self.inner.edge_index(Edge::Last)),
            InputKey::PageUp => select(self.inner.page_index(-1)),
            InputKey::PageDown => select(self.inner.page_index(1)),
            InputKey::Enter => match self.inner.cursor_index() {
                Some(index) => EventResult::command(ListKeyCommand::Inner(
                    self.inner.activate_command(index, ActivateTrigger::Enter),
                )),
                None => EventResult::handled(),
            },
            InputKey::Escape if searching => EventResult::command(ListKeyCommand::Clear),
            InputKey::Left | InputKey::Right if self.folds => match self.inner.cursor_index() {
                Some(index) => EventResult::command(ListKeyCommand::Fold {
                    index,
                    expand: key == InputKey::Right,
                }),
                None => EventResult::handled(),
            },
            _ => EventResult::Ignored,
        }
    }
}

const PILL_INPUT_WIDTH: Pt = Pt(110.0);

/// One more wrapper layer, one more line each: the controller
/// forwards the ops and peels its own `Inner` on inspection, so a
/// surface asks the CONTROLLER type about the commands it routes.
impl<T, S> ListOps for ListKeyboardController<T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
    type Key = T::Key;

    fn set_matches(&mut self, keys: &[Self::Key]) {
        self.inner.set_matches(keys);
    }
    fn clear_matches(&mut self) {
        self.inner.clear_matches();
    }
    fn match_count(&self) -> usize {
        self.inner.match_count()
    }
    fn cursor_index(&self) -> Option<usize> {
        self.inner.cursor_index()
    }
    fn step_index(&self, delta: isize) -> Option<usize> {
        self.inner.step_index(delta)
    }
    fn matched_step_index(&self, delta: isize) -> Option<usize> {
        self.inner.matched_step_index(delta)
    }
    fn edge_index(&self, edge: Edge) -> Option<usize> {
        self.inner.edge_index(edge)
    }
    fn matched_edge_index(&self, edge: Edge) -> Option<usize> {
        self.inner.matched_edge_index(edge)
    }
    fn page_index(&self, direction: isize) -> Option<usize> {
        self.inner.page_index(direction)
    }
    fn select_command(&self, index: usize) -> Self::Command {
        ListKeyCommand::Inner(self.inner.select_command(index))
    }
    fn activate_command(&self, index: usize, trigger: ActivateTrigger) -> Self::Command {
        ListKeyCommand::Inner(self.inner.activate_command(index, trigger))
    }
    fn selected_index(command: &Self::Command) -> Option<usize> {
        match command {
            ListKeyCommand::Inner(inner) => T::selected_index(inner),
            _ => None,
        }
    }
    fn activated(command: &Self::Command) -> Option<(usize, ActivateTrigger)> {
        match command {
            ListKeyCommand::Inner(inner) => T::activated(inner),
            _ => None,
        }
    }
}

impl<T, S> View for ListKeyboardController<T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
    type Command = ListKeyCommand<T::Command>;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        use imba::focus::FocusData;
        let inner = self.inner.focus_data(store, ui).map(ListKeyCommand::Inner);
        let own = FocusData {
            on_key: Some(Box::new(move |key, _mods| self.table_key(key))),
            ..FocusData::default()
        };
        let Some(lane) = &self.search else {
            return own.merge_under(inner);
        };
        // The INPUT is always seated — typing is what STARTS a
        // search; only a live query keeps its commands in the
        // palette.
        let searching = self.searching();
        let mut input = lane.input.focus_data(store, ui).map(ListKeyCommand::Input);
        if !searching {
            input.commands = Vec::new();
        }
        own.merge_under(input).merge_under(inner)
    }

    fn destroy(&mut self, store: &mut Store, fx: &mut Effects<'_, Self::Command>) {
        // Teardown-only: `View::destroy` carries no UiCtx.
        let ui = &imba::ui::UiCtx::dont_use_too_slow();
        self.clear(store, ui, fx);
        fx.scope(ListKeyCommand::Inner, |fx| self.inner.destroy(store, fx));
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {
            ListKeyCommand::Inner(command) => fx.scope(ListKeyCommand::Inner, |fx| {
                self.inner.perform(store, ui, command, fx)
            }),
            // Fold is the surface's — nothing to do at this level.
            ListKeyCommand::Fold { .. } => {}
            ListKeyCommand::Input(command) => {
                if let Some(lane) = &mut self.search {
                    fx.scope(ListKeyCommand::Input, |fx| {
                        lane.input.perform(store, ui, command, fx)
                    });
                    self.relaunch(fx);
                }
            }
            ListKeyCommand::Landed(landing) => {
                let Some(lane) = &mut self.search else {
                    return;
                };
                if lane.launched.as_ref() != Some(&landing.stamp) {
                    return;
                }
                lane.lane = None;
                let Ok(matched) = landing.matched.downcast::<Vec<T::Key>>() else {
                    return;
                };
                self.inner.set_matches(&matched);
                // The first-match jump descends from the root like
                // every other Select — the surface sees it.
                if let Some(index) = self.inner.matched_step_index(0) {
                    let command = ListKeyCommand::Inner(self.inner.select_command(index));
                    fx.push(AnyEffect::new(AnnounceSelect).map(move |_| command));
                }
            }
            ListKeyCommand::Clear => self.clear(store, ui, fx),
            ListKeyCommand::Refresh => self.relaunch(fx),
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        ListKeyboardLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// The inner list at the offered constraints, the search pill over its top right corner and the key table over the whole of it.
struct ListKeyboardLayout<'a, T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
    this: &'a ListKeyboardController<T, S>,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a, T, S> imba::layout::LayoutValue for ListKeyboardLayout<'a, T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
}

impl<'a, T, S> ListKeyboardLayout<'a, T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <ListKeyboardController<T, S> as imba::View>::Command> + 'a {
        let ListKeyboardLayout { this, store, ui } = *self;
        let inner =
            imba::layout::Layout::layout(this.inner.display(arena, store, ui), arena, constraints)
                .map(ListKeyCommand::Inner);
        // A KEYBOARD controller has no layout opinion: the
        // container mirrors whatever the inner answered — the
        // sizing law (ThunkBox) guarantees that is a real size.
        let size = imba::Thunk::size(&inner);
        let mut root = imba::container::container(arena, size);
        root.place(Pt(0.0), Pt(0.0), inner);

        let searching = this.searching();

        if let Some(lane) = this.search.as_ref().filter(|_| this.pill) {
            let chrome = editor::env::Themes::of(store).part(crate::chrome::PeekerChrome::KEY);
            // The pill wraps the input editor's TRUE line height —
            // the chrome never clips the text it hosts.
            let input_height = lane.input.content_height().max(Pt(0.5));
            let pill_height = (input_height + Pt(3.0)).max(chrome.row_height * 0.75);

            let input = imba::layout::Layout::layout(
                lane.input.display(arena, store, ui),
                arena,
                Constraints::tight(Size::new(PILL_INPUT_WIDTH, input_height)),
            )
            .map(ListKeyCommand::Input)
            .wrap(move |inner| ChainGate {
                inner,
                open: searching,
            });
            let pill_width = PILL_INPUT_WIDTH + Pt(8.0);
            let mut pill = imba::container::container(arena, Size::new(pill_width, pill_height));
            if searching {
                let fill = chrome.background.0;
                let rule = chrome.rule.0;
                let backdrop = imba::leaf::leaf::<
                    <ListKeyboardController<T, S> as imba::View>::Command,
                >(pill_width, pill_height)
                .paint_instead(move |_arena, canvas, grid, rect| {
                    let mut paint = Paint::default();
                    paint.set_anti_alias(true);
                    paint.set_color(fill);
                    let rect = grid.rect(rect);
                    let radius = grid.length(Pt(3.0));
                    canvas.draw_round_rect(rect, radius, radius, &paint);
                    let mut edge = Paint::default();
                    edge.set_anti_alias(true);
                    edge.set_color(rule);
                    edge.set_style(gfx::paint::Style::Stroke);
                    let stroke = grid.length(Pt(0.5));
                    edge.set_stroke_width(stroke);
                    canvas.draw_round_rect(
                        rect.with_inset((stroke * 0.5, stroke * 0.5)),
                        radius,
                        radius,
                        &edge,
                    );
                });
                pill.place(Pt(0.0), Pt(0.0), backdrop);
            }
            pill.place(
                Pt(4.0),
                ((pill_height - input_height) * 0.5).max(Pt(0.0)),
                input,
            );
            root.place(
                (size.width - pill_width - Pt(4.0)).max(Pt(0.0)),
                Pt(2.0),
                pill,
            );
        }

        let stale = searching
            && this.search.as_ref().is_some_and(|lane| {
                lane.launched.as_ref().is_some_and(|(query, generation)| {
                    *generation != lane.searcher.generation(&this.inner) || *query != this.query()
                })
            });
        // The ONE keymap overlay — the same table `focus_data`
        // answers, for surfaces whose keys arrive down the widget
        // tree; the per-surface duplicates are gone.
        let keymap = imba::leaf::leaf::<<ListKeyboardController<T, S> as imba::View>::Command>(
            size.width,
            size.height,
        )
        .event(move |_arena, event, _size| match event {
            Event::Paint { .. } if stale => EventResult::command(ListKeyCommand::Refresh),
            Event::KeyDown { key, .. } => this.table_key(*key),
            _ => EventResult::Ignored,
        });
        root.place(Pt(0.0), Pt(0.0), keymap);
        root
    }
}

impl<'a, T, S> imba::layout::Layout<'a, <ListKeyboardController<T, S> as imba::View>::Command>
    for ListKeyboardLayout<'a, T, S>
where
    T: ListOps + Clone,
    T::Command: Send + 'static,
    S: Searcher<View = T, Key = T::Key>,
{
    type Thunk = imba::ThunkBox<'a, <ListKeyboardController<T, S> as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <ListKeyboardController<T, S> as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

struct ChainGate<Inner> {
    inner: Inner,
    open: bool,
}

impl<'a, Inner, Command: 'a> imba::Widget<'a, Command> for ChainGate<Inner>
where
    Inner: imba::Widget<'a, Command>,
{
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, Command>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::Paint {
                canvas,
                grid,
                focused,
            } => self.inner.handle_event(
                arena,
                &Event::Paint {
                    canvas: *canvas,
                    grid: *grid,
                    focused: *focused && self.open,
                },
                viewport,
            ),
            _ => self.inner.handle_event(arena, event, viewport),
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, Command>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct PaintFocusProbe<'a>(&'a Cell<Option<bool>>);

    impl<'a> imba::Widget<'a, ()> for PaintFocusProbe<'_> {
        fn size(&self) -> Size {
            Size::default()
        }

        fn handle_event(
            &self,
            _arena: &Arena,
            event: &Event<'_>,
            _viewport: Rect,
        ) -> EventResult<()> {
            if let Event::Paint { focused, .. } = event {
                self.0.set(Some(*focused));
            }
            EventResult::handled()
        }
    }

    #[test]
    fn speed_search_input_paints_focused_only_while_a_query_stands() {
        let arena = Arena::default();
        let mut surface = gfx_raster::raster_tuple((1, 1)).expect("surface");
        let observed = Cell::new(None);
        let idle = ChainGate {
            inner: PaintFocusProbe(&observed),
            open: false,
        };

        let _ = imba::Widget::handle_event(
            &idle,
            &arena,
            &Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: true,
            },
            Rect::from_wh(Pt(1.0), Pt(1.0)),
        );

        assert_eq!(observed.get(), Some(false));

        observed.set(None);
        let searching = ChainGate {
            inner: PaintFocusProbe(&observed),
            open: true,
        };
        let _ = imba::Widget::handle_event(
            &searching,
            &arena,
            &Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: true,
            },
            Rect::from_wh(Pt(1.0), Pt(1.0)),
        );

        assert_eq!(observed.get(), Some(true));
    }
}
