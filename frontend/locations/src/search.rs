// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The Search dock tab (docs/ui/location-list.md §6): a query input
//! over the locations tree. The tab is a FACE over a store-level
//! feed (`locations::LocationLists`, addressed by id): the feed and
//! its pump outlive the face, results keep landing while the dock is
//! closed, and a peek promotes its feed here without asking again.

use std::sync::Arc;

use gfx::{Pt, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    event::{Event, EventResult, Key as InputKey},
    layout::Layout as _,
    layout::LayoutExt as _,
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    View,
};

use crate::results::{ResultsCommand, ResultsOutcome, ResultsView};
use crate::{open_feed, FeedId, LocationKey, LocationLists, LocationsAsk};
use editor::{editor_view::EditorCommand, editor_view::EditorView};
use hikit::modal::ModalRequest;
use hikit::modal::RequestSlot;
use imba::list::ActivateTrigger;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchArea {
    Input,
    Results,
}

#[derive(Clone)]
pub enum SearchCommand {
    Input(EditorCommand),
    List(ResultsCommand),
    /// A click landed: move the keyboard to the clicked area, then
    /// forward the click itself.
    Focus(SearchArea, Option<Box<SearchCommand>>),
    /// The stop affordance: cancel the running stream, keep what
    /// landed.
    Cancel,
    Dismiss,
    /// The face noticed the feed moved (paint-driven).
    Refresh,
}

impl std::fmt::Display for SearchCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchCommand::Input(command) => command.fmt(out),
            SearchCommand::List(command) => command.fmt(out),
            SearchCommand::Focus(_, Some(command)) => command.fmt(out),
            SearchCommand::Focus(_, None) => out.write_str("search focus"),
            SearchCommand::Cancel => out.write_str("search cancel"),
            SearchCommand::Dismiss => out.write_str("search dismiss"),
            SearchCommand::Refresh => out.write_str("search refresh"),
        }
    }
}

pub struct SearchView {
    /// The session's lists collection — stamped at open from the
    /// window's session (docs/entities.md law 3): the face reads the
    /// model and NOTES asks; the wire lane does the rest.
    lists: imba::store::Id<LocationLists>,
    input: EditorView,
    /// The results tree — the shared Find component (`results.rs`);
    /// this face's policy is selection-IS-navigation.
    search: ResultsView,
    focus: SearchArea,
    last_query: String,

    /// The last key SELECTION navigated to — moving the keyboard
    /// cursor over results opens them (the click door), and this is
    /// the dedup: feed rebuilds re-assert the cursor without
    /// re-opening, and standing still never re-navigates.
    navigated: Option<LocationKey>,

    request: RequestSlot<ModalRequest>,
}

impl Clone for SearchView {
    fn clone(&self) -> Self {
        Self {
            lists: self.lists,
            input: self.input.clone(),
            search: self.search.clone(),
            focus: self.focus,
            last_query: self.last_query.clone(),
            navigated: self.navigated.clone(),
            request: RequestSlot::default(),
        }
    }
}

impl SearchView {
    /// The face over the session's fronting feed: reopening seeds
    /// the input with the feed's query and shows what stands.
    pub fn open(store: &Store, ui: &UiCtx, lists: imba::store::Id<LocationLists>) -> Self {
        let row = LocationLists::search(store, lists)
            .and_then(|feed| LocationLists::row(store, lists, feed))
            .unwrap_or_default();
        let mut view = Self {
            lists,
            input: seeded_input(store, ui, &row.query),
            search: ResultsView::new(store, ui, lists),
            focus: SearchArea::Input,
            last_query: row.query.clone(),
            navigated: None,
            request: RequestSlot::default(),
        };
        view.rebuild(store, ui);
        view
    }

    pub fn query(&self) -> String {
        let end = self
            .input
            .document
            .text()
            .byte_count()
            .min(u32::MAX as usize) as u32;
        self.input.document.text().view().substring(0..end)
    }

    fn feed(&self, store: &Store) -> Option<FeedId> {
        LocationLists::search(store, self.lists)
    }

    #[cfg(test)]
    fn row(&self, store: &Store) -> crate::LocationsFeedRow {
        self.feed(store)
            .and_then(|feed| LocationLists::row(store, self.lists, feed))
            .unwrap_or_default()
    }

    /// Rebuild the tree and the pick table from the feed — the
    /// component keeps cursor and fold state by key.
    fn rebuild(&mut self, store: &Store, ui: &UiCtx) {
        let feed = self.feed(store);
        self.search.rebuild(store, ui, feed);
    }

    fn requery(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        query: String,
        fx: &mut imba::effect::Effects<'_, SearchCommand>,
    ) {
        if query == self.last_query {
            return;
        }
        self.last_query = query.clone();

        let _ = fx;
        if let Some(previous) = self.feed(store) {
            LocationLists::ask(store, self.lists, LocationsAsk::Dispose(previous));
        }
        let feed = FeedId::mint();
        open_feed(
            store,
            self.lists,
            feed,
            format!("Search: {query}"),
            query.clone(),
        );
        LocationLists::set_search(store, self.lists, feed);
        // The ASK is a note; the wire lane launches it with the
        // model's own folders (an unlaunchable query resolves the
        // row cut-off there).
        LocationLists::ask(store, self.lists, LocationsAsk::Search { feed, query });
        // A NEW result set: the component drops cursor, anchor and
        // scroll — old keys mean nothing against it.
        let feed = self.feed(store);
        self.search.reset(store, ui, feed);
        self.navigated = None;
    }

    fn pick(&mut self, store: &mut Store, key: LocationKey, focus: bool) {
        let feed = self.feed(store);
        let Some(found) = self.search.found(store, feed, &key) else {
            return;
        };
        self.navigated = Some(key);
        let target = found.target();
        // The WASH rides the pick: an open document washes now; a
        // closed one notes, and the registration hook converts when
        // the open lands. The open itself is the shell's — the
        // request carries location, caret and the focus intent.
        if let Some(feed) = self.feed(store) {
            let documents = LocationLists::documents_of(store, self.lists);
            match documents.and_then(|docs| {
                documents::OpenDocuments::by_location(store, docs, &found.location)
            }) {
                Some(document) => imba::command::Requests::push(
                    store,
                    Arc::new(crate::views::WashDocument {
                        lists: self.lists,
                        feed,
                        document,
                    }),
                ),
                None => {
                    LocationLists::note_wash(store, self.lists, found.location.clone(), feed);
                }
            }
        }
        self.request.file(ModalRequest::OpenAt {
            location: found.location,
            target: Some(target),
            focus,
        });
    }

    /// Selection IS navigation: the keyboard cursor landing on a file
    /// or a hit opens it through the same door a click uses — the
    /// keyboard stays in the dock (nothing moves the layer focus).
    /// Directories only fold; standing still is deduped.
    fn navigate_selection(&mut self, store: &mut Store) {
        let Some(key) = self.search.cursor() else {
            return;
        };
        if matches!(&key, LocationKey::Node(location) if location.kind().is_directory()) {
            return;
        }
        if self.navigated.as_ref() == Some(&key) {
            return;
        }
        self.pick(store, key, false);
    }
}

impl View for SearchView {
    type Command = SearchCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, SearchCommand> {
        use imba::focus::FocusData;
        let focus = self.focus;
        let searching = self.focus == SearchArea::Results && self.search.searching();
        let rows = self.search.len();
        // Area moves are the surface's; the movement keys inside the
        // results area are the controller's table.
        let own = FocusData {
            on_key: Some(Box::new(move |key, _mods| match (focus, key) {
                (_, InputKey::Escape) if !searching => EventResult::command(SearchCommand::Dismiss),
                (SearchArea::Input, InputKey::Down) | (SearchArea::Input, InputKey::Tab)
                    if rows > 0 =>
                {
                    EventResult::command(SearchCommand::Focus(SearchArea::Results, None))
                }
                (SearchArea::Input, InputKey::Enter) if rows > 0 => {
                    EventResult::command(SearchCommand::Focus(SearchArea::Results, None))
                }
                (SearchArea::Results, InputKey::Tab) => {
                    EventResult::command(SearchCommand::Focus(SearchArea::Input, None))
                }
                _ => EventResult::Ignored,
            })),
            ..FocusData::default()
        };
        let area = match self.focus {
            SearchArea::Input => self.input.focus_data(store, ui).map(SearchCommand::Input),
            SearchArea::Results => self.search.focus_data(store, ui).map(SearchCommand::List),
        };
        own.merge_under(area)
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            SearchCommand::Input(command) => {
                fx.scope(SearchCommand::Input, |fx| {
                    View::perform(&mut self.input, store, ui, command, fx)
                });
                let query = self.query();
                self.requery(store, ui, query, fx);
            }
            SearchCommand::List(command) => {
                let outcome = fx.scope(SearchCommand::List, |fx| {
                    self.search.perform(store, ui, command, fx)
                });
                match outcome {
                    // Selection IS navigation (docs/ui/location-list.md):
                    // any selection edit — keyboard, click, fold or
                    // search step — shows what the cursor stands on.
                    ResultsOutcome::Selected => self.navigate_selection(store),
                    // Enter is the deliberate jump — the keyboard moves
                    // to the editor; a click browses, the keyboard
                    // stays here.
                    ResultsOutcome::Picked {
                        key,
                        trigger: ActivateTrigger::Enter,
                    } => self.pick(store, key, true),
                    ResultsOutcome::Picked {
                        key,
                        trigger: ActivateTrigger::Click,
                    } => self.pick(store, key, false),
                    ResultsOutcome::Quiet => {}
                }
            }
            SearchCommand::Focus(area, then) => {
                self.focus = area;
                match area {
                    SearchArea::Input => self.input.focus_text(),
                    SearchArea::Results => self.input.blur(),
                }
                match then {
                    Some(command) => self.perform(store, ui, *command, fx),
                    // A pure keyboard entry (Down/Enter from the
                    // input): the cursor's row is now the selection —
                    // open it like any other selection move.
                    None if area == SearchArea::Results => self.navigate_selection(store),
                    None => {}
                }
            }
            SearchCommand::Cancel => {
                if let Some(feed) = self.feed(store) {
                    LocationLists::ask(store, self.lists, LocationsAsk::Stop(feed));
                }
            }
            SearchCommand::Dismiss => self.request.file(ModalRequest::Close),
            SearchCommand::Refresh => self.rebuild(store, ui),
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        SearchViewLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`SearchView`] displays: its layout at the offered constraints.
struct SearchViewLayout<'a> {
    this: &'a SearchView,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for SearchViewLayout<'a> {}

impl<'a> SearchViewLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <SearchView as imba::View>::Command> + 'a {
        let SearchViewLayout { this, store, ui } = *self;
        let theme = editor::env::Themes::of(store);
        let find = theme.part(crate::chrome::FindChrome::KEY);
        let window = theme.part(::editor::theme::WindowChrome::KEY);
        let ink = theme.part(::editor::theme::InkChrome::KEY);

        let feed = this.feed(store);
        let row = feed.and_then(|feed| LocationLists::row_ref(store, this.lists, feed));
        let (hits, done, truncated) = row
            .map(|row| (row.locations.len(), row.done, row.truncated))
            .unwrap_or((0, true, false));
        let running = feed.is_some() && !done;

        // The head, top to bottom (the Find artboard): the caps
        // "FIND IN …", the query over its hairline, the counts.
        let scope = LocationLists::folders(store, this.lists)
            .first()
            .map(|folder| format!("FIND IN {}", folder.name().to_uppercase()))
            .unwrap_or_else(|| "FIND".to_owned());
        let label = hikit::ui::text(&hikit::ui::caps(store, ui), scope);

        // The query: the input editor on its band, a hairline
        // under it — no box, no button; Enter takes the keyboard
        // to the results.
        let editor_h = this
            .input
            .content_height()
            .max(Pt(0.5))
            .min(find.query_band);
        let focused_input = this.focus == SearchArea::Input;
        let input = this
            .input
            .display(arena, store, ui)
            .map_layout(SearchCommand::Input)
            .focus_scope(focused_input)
            .height(editor_h)
            .fill_width()
            .align(imba::layout::Alignment::CenterStart)
            .height(find.query_band)
            .pad_insets(imba::layout::Insets {
                bottom: find.query_pad_bottom,
                ..Default::default()
            });
        let rule = find.query_rule.0;
        let query = input.paint_above(hikit::ui::Hairline::new(rule).bottom().painter());

        // The counts line: the numbers lead in primary ink, the
        // words follow in the secondary; while the stream runs a
        // press on it stops the stream.
        let words = crate::views::role_style(ui, &find.options, ink.ink_2.0);
        let counts = {
            let mut role = find.options;
            role.weight = find.count_weight;
            crate::views::role_style(ui, &role, ink.ink.0)
        };
        let spans: Vec<(bool, String)> = match (feed.is_some(), done, truncated) {
            (false, _, _) => vec![(false, "type to search the session".to_owned())],
            (true, false, _) => vec![
                (true, hits.to_string()),
                (false, " results — searching…".to_owned()),
            ],
            (true, true, _) if hits == 0 => vec![(false, "no results".to_owned())],
            (true, true, cut) => {
                let mut spans = vec![
                    (true, hits.to_string()),
                    (false, " in ".to_owned()),
                    (true, this.search.files().to_string()),
                    (false, " files".to_owned()),
                ];
                if cut {
                    spans.push((false, " (cut off)".to_owned()));
                }
                spans
            }
        };
        let mut line = imba::layout::Row::new(arena);
        for (count, span) in spans {
            let style = match count {
                true => &counts,
                false => &words,
            };
            line = line.child_by_baseline(hikit::ui::text(style, span));
        }
        let line = line
            .weighted(1.0, imba::layout::Fill::new().height(Pt(0.0)))
            .on_event(
                move |_arena: &Arena, event: &Event<'_>, _size| match event {
                    Event::MouseDown { .. } if running => {
                        EventResult::command(SearchCommand::Cancel)
                    }
                    _ => EventResult::Ignored,
                },
            );

        // The head's bands size to their own text: the column's
        // width, any height.
        let head = Constraints {
            min: Size::new(constraints.min.width, Pt(0.0)),
            max: Size::new(constraints.max.width, Pt::INFINITY),
        };
        let edges = imba::layout::Insets {
            left: window.side_text_edge,
            top: Pt(0.0),
            right: window.side_trailing,
            bottom: Pt(0.0),
        };
        let field = imba::layout::Column::new(arena)
            .child(label)
            .child(query.pad_insets(imba::layout::Insets {
                top: find.query_gap,
                ..Default::default()
            }))
            .pad_insets(imba::layout::Insets {
                top: find.head_top,
                ..edges
            })
            .layout(arena, head);
        // Presses above the field's rule are the input's area.
        let input_bottom = field.size().height;
        let band = line
            .pad_insets(imba::layout::Insets {
                top: find.options_top,
                ..edges
            })
            .layout(arena, head);
        let tree_top = input_bottom + band.size().height + find.results_top;
        // The head is STATIC; only the tree scrolls, in its own
        // band under the counts. The dock lays the panel TIGHT
        // (dock.rs), so the band is the remainder; an unbounded
        // probe gets the tree's own extent and the scroll idles.
        let open = constraints.reserve(Size::new(Pt(0.0), tree_top)).max;
        let band_size = Size::new(
            match open.width.is_finite() {
                true => open.width,
                false => this.search.laid_width().max(Pt(0.5)),
            },
            match open.height.is_finite() {
                true => open.height,
                false => this.search.total_height(),
            },
        );
        let tree = imba::layout::Layout::layout(
            this.search.display(arena, store, ui),
            arena,
            Constraints::tight(band_size),
        )
        .map(SearchCommand::List)
        // The sticky bands plant on the tree's own scroll (the
        // parity law the dock's wrapper kept before).
        .overlay_host(imba::list::STICKY_HOST)
        .focus_scope(this.focus == SearchArea::Results);
        let laid = imba::Thunk::size(&tree);
        let size = constraints.constrain(Size::new(laid.width, tree_top + laid.height));
        let mut panel = imba::container::container(arena, size);

        // Bottom-most: a press anywhere on the head focuses the
        // input (the editor sits on top).
        panel.place(
            Pt(0.0),
            Pt(0.0),
            imba::leaf::leaf::<SearchCommand>(size.width, input_bottom).event(
                |_arena, event, _size| match event {
                    Event::MouseDown {
                        button: imba::event::MouseButton::Left,
                        ..
                    } => EventResult::command(SearchCommand::Focus(SearchArea::Input, None)),
                    _ => EventResult::Ignored,
                },
            ),
        );
        panel.place_boxed(Pt(0.0), Pt(0.0), field);
        panel.place_boxed(Pt(0.0), input_bottom, band);
        panel.place(Pt(0.0), tree_top, tree);
        // The refresh probe: a 1px leaf whose own paint files
        // Refresh when the feed moved — the PANEL keeps painting;
        // hijacking its Paint blanked a frame per landed batch
        // (the input caret blinked on every one).
        let stale = this.search.stale(store, feed);
        if stale {
            panel.place(
                Pt(0.0),
                Pt(0.0),
                imba::leaf::leaf::<SearchCommand>(Pt(0.5), Pt(0.5)).event(
                    move |_arena, event, _size| match event {
                        Event::Paint { .. } => EventResult::command(SearchCommand::Refresh),
                        _ => EventResult::Ignored,
                    },
                ),
            );
        }
        panel.wrap_realized(move |panel| SearchPanelWidget {
            panel,
            size,
            input_bottom,
        })
    }
}

impl<'a> imba::layout::Layout<'a, <SearchView as imba::View>::Command> for SearchViewLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <SearchView as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <SearchView as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

/// The face's widget shell: clicks move the keyboard to the clicked
/// area before landing (the input is focusable by click again), and
/// a paint over a moved feed refreshes the tree.
struct SearchPanelWidget<'a> {
    panel: imba::container::RealizedContainer<'a, SearchCommand>,
    size: Size,
    input_bottom: Pt,
}

impl<'a> imba::Widget<'a, SearchCommand> for SearchPanelWidget<'a> {
    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, SearchCommand>> {
        self.panel.overlays()
    }

    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<SearchCommand> {
        match event {
            Event::MouseDown { point, .. } => {
                let area = match point.y < self.input_bottom {
                    true => SearchArea::Input,
                    false => SearchArea::Results,
                };
                // A row click on a selectable list is a BATCH (Select +
                // Activate) — fold the first into the Focus so it lands
                // after the area switch, and keep the rest.
                match self.panel.handle_event(arena, event, viewport) {
                    EventResult::Handled(handled) if !handled.commands.is_empty() => {
                        let mut commands = handled.commands.into_iter();
                        let first = commands.next().expect("non-empty");
                        EventResult::commands(
                            std::iter::once(SearchCommand::Focus(area, Some(Box::new(first))))
                                .chain(commands)
                                .collect(),
                        )
                    }
                    _ => EventResult::command(SearchCommand::Focus(area, None)),
                }
            }
            _ => self.panel.handle_event(arena, event, viewport),
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, SearchCommand>
    where
        'a: 'w,
    {
        self.panel.layout_data(target)
    }
}

impl hikit::modal::ModalView for SearchView {
    fn take_request(&mut self) -> Option<ModalRequest> {
        self.request.take()
    }

    fn set_query(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        query: &str,
        fx: &mut imba::effect::Effects<'_, imba::dyn_view::DynCommand>,
    ) {
        self.input = seeded_input(store, ui, query);
        self.focus = SearchArea::Input;
        fx.scope(imba::dyn_view::DynCommand::new::<SearchCommand>, |fx| {
            self.requery(store, ui, query.to_owned(), fx)
        });
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn clone_modal(&self) -> Box<dyn hikit::modal::ModalView> {
        Box::new(self.clone())
    }
}

fn seeded_input(store: &imba::store::Store, ui: &imba::ui::UiCtx, text: &str) -> EditorView {
    let mut markup = editor::markup::Markup::new();
    markup.push_styled_covering(
        0..text.len() as u32,
        editor::theme::StyleId::QuerySmall,
        editor::markup::StyleWeight::UNDERLAY,
    );
    let document =
        editor::document::Document::new(text::text::Text::from_string_exact(text), markup);
    let mut input =
        EditorView::of_document(document, Pt(300.0), store, ui, &editor::theme::embedded());
    input
        .document
        .mark_input(input.editor, editor::theme::StyleId::QuerySmall);
    input.set_caret(text.len() as u32);
    input.focus_text();
    input
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FoundLocation;
    use imba::list::ListOps;

    fn found(path: &[&str], line: u32, column: u32, context: &str) -> FoundLocation {
        FoundLocation {
            location: editor::location::ResourceLocation::new(
                editor::location::ResourceType::document(),
                editor::location::Authority::new("local"),
                path.iter()
                    .map(|segment| segment.to_string())
                    .collect::<Vec<String>>(),
            ),
            line,
            column,
            length: 4,
            context: context.to_owned(),
            context_column_start: 0,
        }
    }

    /// One wired collection per store — the tests' stand-in for the
    /// session ceremony.
    fn lists(store: &mut Store) -> imba::store::Id<LocationLists> {
        let documents = imba::store::Id::mint();
        store.put_entity(documents, documents::OpenDocuments::default());
        let lists = imba::store::Id::mint();
        store.put_entity(lists, LocationLists::wired(documents, None));
        lists
    }

    fn feed(
        store: &mut Store,
        lists: imba::store::Id<LocationLists>,
        rows: &[FoundLocation],
        done: bool,
    ) -> FeedId {
        let feed = LocationLists::search(store, lists).unwrap_or_else(|| {
            let minted = FeedId::mint();
            LocationLists::set_search(store, lists, minted);
            minted
        });
        let mut row = LocationLists::row(store, lists, feed).unwrap_or_default();
        row.generation += 1;
        row.locations = rows.iter().cloned().collect();
        row.done = done;
        LocationLists::put(store, lists, feed, row);
        feed
    }

    fn view(store: &mut Store, ui: &UiCtx, lists: imba::store::Id<LocationLists>) -> SearchView {
        SearchView::open(store, ui, lists)
    }

    #[test]
    fn the_feed_renders_and_survives_rebuilds() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        feed(
            &mut store,
            lists,
            &[
                found(&["work", "a.rs"], 0, 0, "alpha"),
                found(&["work", "b.rs"], 2, 1, "beta"),
            ],
            false,
        );
        let mut view = view(&mut store, &ui, lists);
        let rows = view.search.tree().inner().forest.rows();
        assert_eq!(
            rows.iter()
                .map(|(depth, label, _)| (*depth, label.as_str()))
                .collect::<Vec<_>>(),
            [
                (0, "work"),
                (1, "a.rs"),
                (2, "alpha"),
                (1, "b.rs"),
                (2, "beta"),
            ]
        );

        // Fold a file, land more results: the fold and the cursor
        // survive the rebuild by key — the Refresh the paint-driven
        // shell files when the feed's generation moves.
        let a = LocationKey::Node(found(&["work", "a.rs"], 0, 0, "").location);
        view.search.tree_mut().inner_mut().toggle(&a, &store, &ui);
        view.search
            .tree_mut()
            .inner_mut()
            .list_mut()
            .select_only(a.clone());
        let shown = view.search.shown();
        feed(
            &mut store,
            lists,
            &[
                found(&["work", "a.rs"], 0, 0, "alpha"),
                found(&["work", "b.rs"], 2, 1, "beta"),
                found(&["work", "b.rs"], 4, 0, "gamma"),
            ],
            true,
        );
        assert_ne!(
            shown,
            view.feed(&store)
                .map(|feed| (feed, view.row(&store).generation)),
            "the shell would see the staleness"
        );
        view.rebuild(&store, &ui);
        assert!(
            view.search.tree().inner().forest.is_collapsed(&a),
            "fold kept"
        );
        assert_eq!(
            view.search.tree().inner().list().cursor(),
            Some(&a),
            "cursor kept"
        );
        assert_eq!(view.search.files(), 2);

        // Zero fetches anywhere: nothing above registered a document.
        assert!(documents::OpenDocuments::list(&store, imba::store::Id::mint()).is_empty());
    }

    #[test]
    fn picking_routes_through_the_navigation_door() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        feed(
            &mut store,
            lists,
            &[found(&["work", "a.rs"], 3, 2, "alpha")],
            true,
        );
        let mut view = view(&mut store, &ui, lists);

        let hit = LocationKey::Hit(found(&["work", "a.rs"], 3, 2, "").location, 3, 2);
        view.pick(&mut store, hit, true);
        let request = hikit::modal::ModalView::take_request(&mut view);
        assert!(
            matches!(request, Some(ModalRequest::OpenAt { .. })),
            "a hit pick performs the located open"
        );

        // A file pick answers its first occurrence.
        let file = LocationKey::Node(found(&["work", "a.rs"], 0, 0, "").location);
        view.pick(&mut store, file, true);
        assert!(hikit::modal::ModalView::take_request(&mut view).is_some());

        // A directory key has no target: no request.
        let dir = LocationKey::Node(editor::location::ResourceLocation::new(
            editor::location::ResourceType::directory(),
            editor::location::Authority::new("local"),
            vec!["work".to_owned()],
        ));
        view.pick(&mut store, dir, true);
        assert!(hikit::modal::ModalView::take_request(&mut view).is_none());
    }

    /// A MOUSE click on a results row opens it. The widget shell must
    /// pass the list's command BATCH through — a row click is Select +
    /// Activate (`EventResult::Commands`), not the single command a
    /// chevron returns; the shell once kept only single commands and
    /// every row click died in its `_` arm.
    #[test]
    fn a_row_click_opens_through_the_widget_shell() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        feed(
            &mut store,
            lists,
            &[found(&["work", "a.rs"], 3, 2, "alpha")],
            true,
        );
        let mut view = view(&mut store, &ui, lists);
        let mut batch = imba::effect::Batch::new();

        // Settle the cursor first: entering the results already opens
        // the landing row — consume that so only the CLICK can open.
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Focus(SearchArea::Results, None),
            &mut batch.effects(),
        );
        let _ = hikit::modal::ModalView::take_request(&mut view);

        let mut opened = false;
        let mut y = Pt(4.0);
        while y < Pt(396.0) && !opened {
            let commands = {
                let arena = Arena::default();
                let widget = imba::Thunk::realize(
                    imba::layout::Layout::layout(
                        view.display(&arena, &store, &ui),
                        &arena,
                        imba::constraints::Constraints::tight(Size::new(Pt(400.0), Pt(400.0))),
                    ),
                    &arena,
                    gfx::Rect::from_wh(Pt(400.0), Pt(400.0)),
                );
                let event = Event::MouseDown {
                    point: gfx::Point::new(Pt(200.0), y),
                    button: imba::event::MouseButton::Left,
                    mods: imba::event::Modifiers::default(),
                    count: 1,
                };
                imba::Widget::handle_event(
                    &widget,
                    &arena,
                    &event,
                    gfx::Rect::from_wh(Pt(400.0), Pt(400.0)),
                )
                .into_commands()
            };
            for command in commands {
                view.perform(&mut store, &ui, command, &mut batch.effects());
            }
            if matches!(
                hikit::modal::ModalView::take_request(&mut view),
                Some(ModalRequest::OpenAt { .. })
            ) {
                opened = true;
            }
            y += Pt(8.0);
        }
        assert!(opened, "a click on a results row opens its location");
    }

    /// Selection IS navigation: keyboard cursor moves open the row
    /// they land on; standing still (and feed rebuilds re-asserting
    /// the cursor) never re-open; directories only fold.
    #[test]
    fn moving_the_selection_navigates_and_dedups() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        feed(
            &mut store,
            lists,
            &[
                found(&["work", "a.rs"], 0, 0, "alpha"),
                found(&["work", "b.rs"], 2, 1, "beta"),
            ],
            true,
        );
        let mut view = view(&mut store, &ui, lists);
        let mut batch = imba::effect::Batch::new();

        // Entering the results lands the cursor on the first FILE row
        // (the list skips the branch): the landing already navigates.
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Focus(SearchArea::Results, None),
            &mut batch.effects(),
        );
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_some(),
            "entering the results opens the row the cursor lands on"
        );

        // Down onto the hit under a.rs: a fresh key, a fresh open —
        // through the same Select command the key table emits.
        let step = view.search.tree().step_index(1).expect("a next row");
        let select = SearchCommand::List(imba::scroll::ScrollCommand::Content(
            view.search.tree().select_command(step),
        ));
        view.perform(&mut store, &ui, select, &mut batch.effects());
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_some(),
            "the selection move navigated"
        );

        // A rebuild re-asserts the cursor: no re-open.
        view.rebuild(&store, &ui);
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Refresh,
            &mut batch.effects(),
        );
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_none(),
            "standing still never re-navigates"
        );

        // Down again onto b.rs: navigates too.
        let step = view.search.tree().step_index(1).expect("a next row");
        let select = SearchCommand::List(imba::scroll::ScrollCommand::Content(
            view.search.tree().select_command(step),
        ));
        view.perform(&mut store, &ui, select, &mut batch.effects());
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_some(),
            "the next row navigates too"
        );

        // Enter on the same row still opens (the deliberate, focusing
        // jump — dedup never swallows an explicit pick).
        let at = view.search.tree().cursor_index().expect("a cursor row");
        let pick = SearchCommand::List(imba::scroll::ScrollCommand::Content(
            view.search
                .tree()
                .activate_command(at, ActivateTrigger::Enter),
        ));
        view.perform(&mut store, &ui, pick, &mut batch.effects());
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_some(),
            "an explicit pick always opens"
        );
    }

    /// A tall feed: a directory, `count` files, a hit in each — rows
    /// enough that the tree outgrows a 400px band.
    fn tall_feed(
        store: &mut Store,
        lists: imba::store::Id<LocationLists>,
        count: usize,
        done: bool,
    ) {
        let rows: Vec<FoundLocation> = (0..count)
            .map(|index| {
                let name = format!("f{index:02}.rs");
                found(&["work", &name], 1, 0, "line")
            })
            .collect();
        feed(store, lists, &rows, done);
    }

    /// Every command a broadcast event shakes out of the panel.
    fn pump(view: &SearchView, store: &Store, ui: &UiCtx, event: &Event<'_>) -> Vec<SearchCommand> {
        let arena = Arena::default();
        let widget = imba::Thunk::realize(
            imba::layout::Layout::layout(
                view.display(&arena, store, ui),
                &arena,
                Constraints::tight(Size::new(Pt(400.0), Pt(400.0))),
            ),
            &arena,
            gfx::Rect::from_wh(Pt(400.0), Pt(400.0)),
        );
        imba::Widget::handle_event(
            &widget,
            &arena,
            event,
            gfx::Rect::from_wh(Pt(400.0), Pt(400.0)),
        )
        .into_commands()
    }

    fn scroll_move(command: &SearchCommand) -> bool {
        use imba::scroll::ScrollCommand as S;
        matches!(
            command,
            SearchCommand::List(S::JumpTo(_) | S::GlideTo(_) | S::SetScrollY(_))
        )
    }

    /// NEW RESULTS NEVER MOVE THE TREE. While a stream lands, each
    /// batch rebuilds the forest; the rebuild re-asserts the cursor
    /// and splices the rows — and both used to scroll: the re-assert
    /// armed the cursor reveal, the splice resolved the door anchor,
    /// and every landing teleported the viewport to wherever those
    /// keys now sat. A landing keeps the scroll and the cursor
    /// exactly where the user left them.
    #[test]
    fn a_landing_batch_keeps_the_tree_still() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        tall_feed(&mut store, lists, 12, false);
        let mut view = view(&mut store, &ui, lists);
        let mut batch = imba::effect::Batch::new();

        // The user acts: the cursor lands on the first file, then the
        // hand scrolls the tree well past it.
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Focus(SearchArea::Results, None),
            &mut batch.effects(),
        );
        let _ = hikit::modal::ModalView::take_request(&mut view);
        let cursor = view.search.tree().inner().list().cursor().cloned();
        assert!(cursor.is_some(), "entering seeded a cursor");
        view.perform(
            &mut store,
            &ui,
            SearchCommand::List(imba::scroll::ScrollCommand::SetScrollY(Pt(300.0))),
            &mut batch.effects(),
        );
        assert_eq!(view.search.scroll_y(), Pt(300.0));

        // More results land: the face refreshes.
        tall_feed(&mut store, lists, 20, false);
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Refresh,
            &mut batch.effects(),
        );

        assert_eq!(
            view.search.scroll_y(),
            Pt(300.0),
            "the landing kept the scroll"
        );
        assert_eq!(
            view.search.tree().inner().list().cursor().cloned(),
            cursor,
            "the landing kept the cursor"
        );
        // Nothing armed a reveal: the clock shakes no scroll move out.
        let now = imba::anim::AnimationClock::from_millis(16.0);
        let commands = pump(&view, &store, &ui, &Event::AnimationClock { now });
        assert!(
            !commands.iter().any(scroll_move),
            "no reveal rides a landing: {}",
            commands
                .iter()
                .map(|command| command.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(
            hikit::modal::ModalView::take_request(&mut view).is_none(),
            "the landing never re-navigates"
        );
    }

    /// A NEW QUERY IS A NEW TREE. The old cursor and the old scroll
    /// belong to the old result set — carrying them over re-aimed the
    /// tree at whatever row happened to share an old key. Typing
    /// starts the new set at the top with no selection.
    #[test]
    fn a_new_query_starts_the_tree_at_the_top() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        tall_feed(&mut store, lists, 12, true);
        let mut view = view(&mut store, &ui, lists);
        let mut batch = imba::effect::Batch::new();

        view.perform(
            &mut store,
            &ui,
            SearchCommand::Focus(SearchArea::Results, None),
            &mut batch.effects(),
        );
        let _ = hikit::modal::ModalView::take_request(&mut view);
        view.perform(
            &mut store,
            &ui,
            SearchCommand::List(imba::scroll::ScrollCommand::SetScrollY(Pt(300.0))),
            &mut batch.effects(),
        );

        // Typing re-queries: a fresh feed fronts.
        view.perform(
            &mut store,
            &ui,
            SearchCommand::Input(EditorCommand::InsertText {
                text: "x".to_owned(),
            }),
            &mut batch.effects(),
        );

        assert_eq!(
            view.search.scroll_y(),
            Pt(0.0),
            "the new set starts at the top"
        );
        assert_eq!(
            view.search.tree().inner().list().cursor(),
            None,
            "no cursor carries into a result set it never saw"
        );
        assert_eq!(view.navigated, None, "the navigation dedup resets too");
    }

    /// THE HEAD STANDS STILL. The query input and the counts sit
    /// above the tree's own scroller: scrolling the results never
    /// moves them, and a press at the panel's top is the input's.
    #[test]
    fn a_long_context_widens_the_tree() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        let long = "wide ".repeat(60);
        feed(
            &mut store,
            lists,
            &[found(&["work", "a.rs"], 0, 0, &long)],
            true,
        );
        let view = view(&mut store, &ui, lists);
        let widest = view.search.tree().inner().list().widest_row();
        assert!(
            widest > Pt(1000.0),
            "the row holds the whole context, not the width of the dock: {widest}"
        );
    }

    #[test]
    fn the_head_stands_while_the_tree_scrolls() {
        let mut store = Store::new();
        let ui = ::editor::test_document::test_ui();
        let lists = lists(&mut store);
        tall_feed(&mut store, lists, 12, true);
        let mut view = view(&mut store, &ui, lists);
        let mut batch = imba::effect::Batch::new();

        view.perform(
            &mut store,
            &ui,
            SearchCommand::List(imba::scroll::ScrollCommand::SetScrollY(Pt(300.0))),
            &mut batch.effects(),
        );
        assert_eq!(view.search.scroll_y(), Pt(300.0), "the TREE scrolled");

        let commands = pump(
            &view,
            &store,
            &ui,
            &Event::MouseDown {
                point: gfx::Point::new(Pt(200.0), Pt(10.0)),
                button: imba::event::MouseButton::Left,
                mods: imba::event::Modifiers::default(),
                count: 1,
            },
        );
        assert!(
            matches!(
                commands.first(),
                Some(SearchCommand::Focus(SearchArea::Input, _))
            ),
            "the head stayed put: a top press is the input's"
        );
    }
}
