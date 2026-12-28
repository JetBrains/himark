// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Point, Pt, Rect, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    container::{container, Container},
    effect::Effects,
    event::{Event, EventResult, MouseButton},
    lazy::lazy,
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    View, Widget,
};

use crate::{
    document::Document,
    editor::EditorId,
    markup::{inlay_anchor_byte, inlay_anchors_line, InlayCommand, InlayMode},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditorFocus {
    Text,

    Inlay(crate::markup::InlayKey),
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,

    WordLeft,
    WordRight,

    Up,
    Down,

    LineStart,
    LineEnd,
    DocumentStart,
    DocumentEnd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClickKind {
    Set,

    Extend,

    Add,

    Word,

    Line,

    /// A cmd-click: a caret set that ALSO follows the link under the
    /// point (`crate::link`).
    Link,
}

#[derive(Clone)]
pub enum EditorCommand {
    InsertText {
        text: String,
    },

    Enter {
        soft: bool,
    },

    Indent,
    Outdent,
    Backspace,

    DeleteForward,

    DeleteWordBack,
    DeleteWordForward,

    DeleteSelections,

    Paste {
        text: String,
    },

    Undo,
    Redo,

    Move {
        motion: Motion,
        select: bool,
    },

    SelectAll,

    CollapseCarets,

    AddCaretAbove,
    AddCaretBelow,

    SelectNextOccurrence,

    SelectAllOccurrences,
    Click {
        point: gfx::Point,
        kind: ClickKind,
    },

    Drag {
        point: gfx::Point,
    },

    DragEnd,

    RevealSettled,

    RevealAt {
        byte: u32,
    },

    Dynamic {
        id: &'static str,
        payload: Option<crate::dynamic::DynPayload>,
    },

    ToggleFold {
        range: std::ops::Range<u32>,
    },

    ToggleBeforeInlay {
        at: u32,
    },
    Inlay {
        key: crate::markup::InlayKey,
        command: InlayCommand,
    },

    Viewport {
        width: Pt,
        top: Pt,
        bottom: Pt,
        anchor: u32,
    },

    /// The widget re-observed its viewport top on a traversal — the
    /// settle pulse, or paint (docs/editor/viewport-preservation.md §3.1).
    /// Refreshes the retained viewport and supersedes any pending
    /// correction; the full `Viewport` report stays throttled.
    ViewportTop(Pt),

    ToggleSoftwrap,

    HorizontalScroll(Pt),

    Hover(Option<Point>),

    /// The hovered-link TRANSITION: the hit test resolved a different
    /// link span under the command-held pointer than the editor holds
    /// (`None` leaves). Records the span as view state and drives the
    /// shell's pointer shape; never emitted while the answer stands.
    HoverLink(Option<std::ops::Range<u32>>),

    /// A pending link resolution landed (`crate::link::follow_at`):
    /// the target goes to the door; `None` found nothing.
    FollowLink(Option<crate::link::LinkTarget>),

    /// The animation clock while the hover rests toward its ask.
    Tick(imba::anim::AnimationClock),

    /// A command of the view of a postline (docs/editor/postline.md).
    /// The key addresses the postline in its markup.
    Postline {
        key: crate::markup::InlayKey,
        command: InlayCommand,
    },

    Find(crate::find::FindCommand),
    Completion(crate::completion::CompletionCommand),
    HoverFound(crate::hover::HoverFound),

    /// A file picked from an `@` completion — the OWNER's signal
    /// (a chat composer records the mention); the editor itself has
    /// already written the text.
    MentionPicked(crate::completion::PickedFile),

    Retheme {
        top: Pt,
        bottom: Pt,
        anchor: u32,
    },

    ApplyRepair(Vec<crate::repair::RepairedLayout>),

    ApplyReparse(crate::reparse::ReparseOutcome),

    ApplyEnrichment(crate::enrich::EnrichOutcome),

    ApplyScrollStripes(crate::scroll_stripe::StripeOutcome),

    InsertTextReplacing {
        text: String,
        replacement: (u32, u32),
    },

    SetMarkedText {
        text: String,
        selected: (u32, u32),
        replacement: Option<(u32, u32)>,
    },
    UnmarkText,

    SetSelectionUtf16 {
        start: u32,
        end: u32,
    },
}

impl std::fmt::Display for EditorCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // "repair" / "reparse" / "enrich" are grepped in traces.
            EditorCommand::ApplyRepair(_) => out.write_str("repair"),
            EditorCommand::ApplyReparse(_) => out.write_str("reparse"),
            EditorCommand::ApplyEnrichment(_) => out.write_str("enrich"),
            EditorCommand::ApplyScrollStripes(_) => out.write_str("scroll stripes"),
            EditorCommand::Inlay { command, .. } => command.fmt(out),
            EditorCommand::Postline { command, .. } => command.fmt(out),
            EditorCommand::Dynamic { id, .. } => out.write_str(id),
            EditorCommand::InsertText { .. } => out.write_str("insert text"),
            EditorCommand::Enter { .. } => out.write_str("enter"),
            EditorCommand::Indent => out.write_str("indent"),
            EditorCommand::Outdent => out.write_str("outdent"),
            EditorCommand::Backspace => out.write_str("backspace"),
            EditorCommand::DeleteForward => out.write_str("delete forward"),
            EditorCommand::DeleteWordBack => out.write_str("delete word back"),
            EditorCommand::DeleteWordForward => out.write_str("delete word forward"),
            EditorCommand::DeleteSelections => out.write_str("delete selections"),
            EditorCommand::Paste { .. } => out.write_str("paste"),
            EditorCommand::Undo => out.write_str("undo"),
            EditorCommand::Redo => out.write_str("redo"),
            EditorCommand::Move { .. } => out.write_str("move"),
            EditorCommand::SelectAll => out.write_str("select all"),
            EditorCommand::CollapseCarets => out.write_str("collapse carets"),
            EditorCommand::AddCaretAbove => out.write_str("add caret above"),
            EditorCommand::AddCaretBelow => out.write_str("add caret below"),
            EditorCommand::SelectNextOccurrence => out.write_str("select next occurrence"),
            EditorCommand::SelectAllOccurrences => out.write_str("select all occurrences"),
            EditorCommand::Click { .. } => out.write_str("click"),
            EditorCommand::Drag { .. } => out.write_str("drag"),
            EditorCommand::DragEnd => out.write_str("drag end"),
            EditorCommand::RevealSettled => out.write_str("reveal settled"),
            EditorCommand::RevealAt { .. } => out.write_str("reveal at"),
            EditorCommand::ToggleFold { .. } => out.write_str("toggle fold"),
            EditorCommand::ToggleBeforeInlay { .. } => out.write_str("toggle before inlay"),
            EditorCommand::Viewport { .. } => out.write_str("viewport"),
            EditorCommand::ViewportTop(_) => out.write_str("viewport top"),
            EditorCommand::ToggleSoftwrap => out.write_str("toggle softwrap"),
            EditorCommand::HorizontalScroll(_) => out.write_str("horizontal scroll"),
            EditorCommand::Hover(_) => out.write_str("hover"),
            EditorCommand::HoverLink(_) => out.write_str("hover link"),
            EditorCommand::FollowLink(_) => out.write_str("follow link"),
            EditorCommand::Tick(_) => out.write_str("tick"),
            EditorCommand::Find(command) => command.fmt(out),
            EditorCommand::Completion(command) => command.fmt(out),
            EditorCommand::HoverFound(_) => out.write_str("hover found"),
            EditorCommand::MentionPicked(_) => out.write_str("mention picked"),
            EditorCommand::Retheme { .. } => out.write_str("retheme"),
            EditorCommand::InsertTextReplacing { .. } => out.write_str("insert text replacing"),
            EditorCommand::SetMarkedText { .. } => out.write_str("set marked text"),
            EditorCommand::UnmarkText => out.write_str("unmark text"),
            EditorCommand::SetSelectionUtf16 { .. } => out.write_str("set selection utf16"),
        }
    }
}

pub(crate) struct SharedViewport<'a> {
    document: &'a crate::document::Document,
    editor: crate::editor::EditorId,
    theme: crate::theme::Theme,
    store: &'a Store,
    ui: &'a UiCtx,

    number_lines: bool,

    stripes: Option<crate::diff::DiffId>,

    /// Selections-visible, decided FROM STATE at display time (the
    /// frame's focused seat vs this editor's) — so the one build is
    /// final and paint never re-derives it.
    focused: bool,
    cell: std::cell::RefCell<Option<crate::viewport::EditorViewport>>,
}

impl<'a> SharedViewport<'a> {
    /// The viewport is derived ONCE per frame and serves everyone —
    /// the gutter, the core paint, the inlay placement, the projected
    /// overlays. Focus is baked in from STATE at construction, so
    /// there is no focused "upgrade": the realize-time build is the
    /// build paint reads.
    fn viewport(
        &self,
        band: std::ops::Range<Pt>,
    ) -> std::cell::Ref<'_, crate::viewport::EditorViewport> {
        if self.cell.borrow().is_none() {
            *self.cell.borrow_mut() = Some(crate::viewport::EditorViewport::build(
                self.document,
                self.editor,
                band,
                self.focused,
                self.number_lines,
                self.stripes,
                self.store,
                self.ui,
                &self.theme,
            ));
        }
        std::cell::Ref::map(self.cell.borrow(), |cell| {
            cell.as_ref().expect("just built")
        })
    }
}

struct EditorCoreView<'a> {
    shared: std::rc::Rc<SharedViewport<'a>>,
    size: Size,

    surface: imba::event::ScrollSurfaceId,

    target_width: Pt,

    reports_geometry: bool,

    location: Option<&'a crate::location::ResourceLocation>,
}

struct EditorGutterView<'a> {
    shared: std::rc::Rc<SharedViewport<'a>>,
    size: Size,
}

pub(crate) fn gutter_font(size: Pt) -> gfx::Font {
    static TYPEFACE: std::sync::OnceLock<gfx::Typeface> = std::sync::OnceLock::new();
    let typeface = TYPEFACE.get_or_init(|| {
        gfx::font::default_typeface(gfx::FontStyle::normal()).expect("a system typeface")
    });
    let mut font = gfx::Font::from_typeface(typeface.clone(), size);
    font.set_edging(gfx::font::Edging::AntiAlias);
    font
}

impl<'a> Widget<'a, EditorCommand> for EditorGutterView<'a> {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<EditorCommand> {
        match event {
            Event::Paint {
                canvas,
                grid,
                focused: _,
            } => {
                let grid = *grid;
                let chrome = self
                    .shared
                    .theme
                    .part(crate::theme::EditorGutterChrome::KEY)
                    .as_ref()
                    .clone();
                let data = self.shared.viewport(viewport.top..viewport.bottom);
                let font = gutter_font(chrome.number_size);
                let (_, metrics) = font.metrics();
                let mut paint = gfx::Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(chrome.number_color.0);

                let fold_right = self.size.width - chrome.pad;
                let right = fold_right - chrome.fold_size;
                let mut digits = String::with_capacity(8);

                for line in &data.lines {
                    if let Some(kind) = line.diff {
                        use crate::viewport::DiffLineKind;
                        let mut stripe = gfx::Paint::default();
                        stripe.set_anti_alias(true);
                        match kind {
                            DiffLineKind::Added | DiffLineKind::Modified => {
                                stripe.set_color(match kind {
                                    DiffLineKind::Added => chrome.stripe_added.0,
                                    _ => chrome.stripe_modified.0,
                                });
                                canvas.draw_rect(
                                    grid.rect(gfx::Rect::from_xywh(
                                        chrome.stripe_inset,
                                        line.top,
                                        chrome.stripe_width,
                                        line.height,
                                    )),
                                    &stripe,
                                );
                            }
                            DiffLineKind::DeletedAbove => {
                                stripe.set_color(chrome.stripe_deleted.0);
                                match line.before_extent() {
                                    Some(card) => canvas.draw_rect(
                                        grid.rect(gfx::Rect::from_xywh(
                                            chrome.stripe_inset,
                                            card.start,
                                            chrome.stripe_width,
                                            card.end - card.start,
                                        )),
                                        &stripe,
                                    ),
                                    None => {
                                        let size = chrome.stripe_width * 2.0;
                                        let mut path = gfx::PathBuilder::new();
                                        path.move_to(grid.point(Point::new(
                                            chrome.stripe_inset,
                                            line.top - size * 0.5,
                                        )));
                                        path.line_to(grid.point(Point::new(
                                            chrome.stripe_inset,
                                            line.top + size * 0.5,
                                        )));
                                        path.line_to(grid.point(Point::new(
                                            chrome.stripe_inset + size,
                                            line.top,
                                        )));
                                        path.close();
                                        canvas.draw_path(&path.detach(), &stripe);
                                    }
                                }
                            }
                        }
                    }

                    let baseline = line.baseline.unwrap_or_else(|| {
                        line.text_top + (line.height - (metrics.descent - metrics.ascent)) * 0.5
                            - metrics.ascent
                    });
                    if let Some(number) = line.hard_line {
                        digits.clear();
                        use std::fmt::Write;
                        let _ = write!(digits, "{number}");
                        let width = font.measure_str(&digits);
                        canvas.draw_str(
                            &digits,
                            grid.point(Point::new(right - width, baseline)),
                            &font.px(grid.density),
                            &paint,
                        );
                    }

                    if let Some(foldable) = &line.foldable {
                        let mut stroke = gfx::Paint::default();
                        stroke.set_anti_alias(true);
                        stroke.set_color(chrome.number_color.0);
                        stroke.set_style(gfx::paint::Style::Stroke);
                        stroke.set_stroke_width(grid.length(Pt(1.0)));
                        // The chevron keeps its shape: its centre lands
                        // on the pixel grid and its arm is one length.
                        let centre = grid.point(Point::new(
                            fold_right - chrome.fold_size * 0.5,
                            baseline + metrics.ascent * 0.35,
                        ));
                        let (cx, cy) = (centre.x, centre.y);
                        let arm = grid.length(chrome.fold_size * 0.22);
                        let mut path = gfx::PathBuilder::new();
                        path.move_to((cx - arm, cy - arm * 0.6));
                        path.line_to((cx, cy + arm * 0.8));
                        path.line_to((cx + arm, cy - arm * 0.6));
                        canvas.save();
                        canvas.rotate(-90.0 * foldable.spin, Some(centre));
                        canvas.draw_path(&path.detach(), &stroke);
                        canvas.restore();
                    }
                }
                EventResult::handled()
            }

            Event::MouseDown {
                button: MouseButton::Left,
                point,
                ..
            } => {
                let chrome = self
                    .shared
                    .theme
                    .part(crate::theme::EditorGutterChrome::KEY)
                    .as_ref()
                    .clone();
                let band = viewport.top..viewport.bottom;
                if self.shared.stripes.is_some()
                    && point.x <= chrome.stripe_inset + chrome.stripe_width * 2.0
                {
                    if let Some(at) = self.row_start_at(band.clone(), point.y) {
                        return EventResult::command(EditorCommand::ToggleBeforeInlay { at });
                    }
                }
                match self.foldable_at(band, point.y) {
                    Some(range) => EventResult::command(EditorCommand::ToggleFold { range }),
                    None => EventResult::Ignored,
                }
            }
            _ => EventResult::Ignored,
        }
    }
}

impl EditorGutterView<'_> {
    /// The line under a gutter click — a query on the frame's
    /// viewport (a line's extent covers its spacer above, like the
    /// layout cursor's).
    fn line_hit<R>(
        &self,
        band: std::ops::Range<Pt>,
        y: Pt,
        pick: impl FnOnce(&crate::viewport::ViewportLine) -> R,
    ) -> Option<R> {
        let data = self.shared.viewport(band);
        data.lines
            .iter()
            .find(|line| y < line.top + line.height)
            .map(pick)
    }

    fn row_start_at(&self, band: std::ops::Range<Pt>, y: Pt) -> Option<u32> {
        self.line_hit(band, y, |line| line.byte_start)
    }

    fn foldable_at(&self, band: std::ops::Range<Pt>, y: Pt) -> Option<std::ops::Range<u32>> {
        self.line_hit(band, y, |line| {
            line.foldable
                .as_ref()
                .map(|foldable| foldable.range.clone())
        })
        .flatten()
    }
}

#[derive(Clone)]
pub struct EditorView {
    pub document: Document,
    pub editor: EditorId,

    pub reports_geometry: bool,

    pub location: Option<crate::location::ResourceLocation>,

    pub gutter_width: Pt,

    pub base: Option<(Document, crate::diff::DiffId)>,
}

impl EditorView {
    pub fn of_document(
        mut document: Document,
        width: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Self {
        let mut discarded = imba::effect::Batch::new();
        let editor = document.add_editor(
            width,
            None,
            crate::document::EditorBuild::Bounded,
            &[],
            store,
            ui,
            theme,
            &mut discarded.effects(),
        );
        Self {
            document,
            editor,
            reports_geometry: false,
            location: None,
            gutter_width: Pt::ZERO,
            base: None,
        }
    }

    pub fn complete(
        mut document: Document,
        width: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Self {
        let mut discarded = imba::effect::Batch::new();
        let editor = document.add_editor(
            width,
            None,
            crate::document::EditorBuild::Complete,
            &[],
            store,
            ui,
            theme,
            &mut discarded.effects(),
        );
        Self {
            document,
            editor,
            reports_geometry: false,
            location: None,
            gutter_width: Pt::ZERO,
            base: None,
        }
    }

    pub fn input(width: Pt, store: &imba::store::Store, ui: &imba::ui::UiCtx) -> Self {
        Self::input_styled(width, store, ui, crate::theme::StyleId::Input)
    }

    /// An INPUT wearing one of the input styles — `Input` (the
    /// plain one-liner), `Query`/`QuerySmall` (a sheet's or a
    /// column's query), `Field` (a filter, an inline rename). The
    /// style covers the whole text, shapes the placeholder and
    /// marks the caret live.
    pub fn input_styled(
        width: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        style: crate::theme::StyleId,
    ) -> Self {
        let mut markup = crate::markup::Markup::new();
        markup.push_styled_covering(0..0, style, crate::markup::StyleWeight::UNDERLAY);

        let mut view = Self::of_document(
            Document::new(text::text::Text::from_string_exact(""), markup),
            width,
            store,
            ui,
            &crate::theme::embedded(),
        );
        view.document.mark_input(view.editor, style);
        view
    }

    pub fn caret_byte(&self) -> u32 {
        self.document.caret_byte(self.editor)
    }

    pub fn set_caret(&mut self, byte: u32) {
        self.document.set_caret(self.editor, byte);
    }

    pub fn focus(&self) -> EditorFocus {
        self.document.focus(self.editor)
    }

    pub fn blur(&mut self) {
        self.document.set_focus(self.editor, EditorFocus::None);
    }

    pub fn focus_text(&mut self) {
        self.document.set_focus(self.editor, EditorFocus::Text);
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<std::sync::Arc<str>>,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) {
        self.document
            .set_placeholder(self.editor, placeholder, ui, theme);
    }

    pub fn content_height(&self) -> Pt {
        self.document.content_height(self.editor)
    }

    pub fn layout_width(&self) -> Pt {
        self.document.layout_width(self.editor)
    }

    pub fn document_layout(&self) -> &crate::document_layout::DocumentLayout {
        self.document
            .document_layout(self.editor)
            .expect("the bound editor exists")
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn element_heights(&self) -> Vec<(u32, Pt)> {
        self.document.element_heights(self.editor)
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn reveal_caret(
        &mut self,
        byte: u32,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) {
        self.document.set_caret(self.editor, byte);
        self.document.refresh_unhide(self.editor, store, ui, theme);
    }

    pub fn find_misaligned_boundary(&self) -> Option<u32> {
        self.document.find_misaligned_boundary(self.editor)
    }

    /// Places the inline inlay widgets by QUERYING the frame's
    /// `EditorViewport` — the walk over the document layout happened
    /// once, in `EditorViewport::build`.
    fn place_visible_inlays<'a>(
        &'a self,
        editor_id: crate::editor::EditorId,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        editor: &mut Container<'a, EditorCommand>,
        data: &crate::viewport::EditorViewport,
    ) {
        let theme = &crate::env::Themes::of(store);
        let acting = self.document.editor(editor_id);
        let extras = self.document.extras_keyed(editor_id);
        let markups = crate::markup::OverlaidMarkup::new(self.document.markup(), &extras);
        if !markups.has_inlays() {
            return;
        }

        let constraints = Constraints {
            min: Size::default(),
            max: Size::new(data.layout_width.max(Pt(0.5)), Pt::MAX),
        };
        for line in &data.lines {
            let line_range = line.byte_start..line.byte_end;
            let hits = markups.all_inlays_in(line_range.clone());
            if hits.is_empty() {
                continue;
            }
            let line_top = line.top;
            let content_top = line.text_top;
            let content_height = line.inlays.content_height_from_total(line.height);
            let mut above_y = line_top;
            let mut under_y = content_top + content_height;
            let line_start_x = line.x;
            // The frame ALREADY shaped this line for the paint, and
            // byte→x is the same question whoever asks it: the
            // positioner is that line. Only rows the viewport left
            // unshaped (rules, full-line instead-inlays) shape one of
            // their own.
            let mut positioner = line.shaped.clone();

            for interval in &hits {
                if !inlay_anchors_line(interval.inlay.mode, &interval.range, &line_range) {
                    continue;
                }

                let widget = interval.inlay.layout(arena, store, ui, constraints);
                let size = widget.size();
                let y_centered = content_top + (content_height - size.height).max(Pt::ZERO) * 0.5;
                let (x, y) = match interval.inlay.mode {
                    InlayMode::Left
                    | InlayMode::Right
                    | InlayMode::Instead(crate::markup::InsteadKind::Inline) => {
                        let byte = inlay_anchor_byte(interval.inlay.mode, &interval.range);
                        let positioner = positioner.get_or_insert_with(|| {
                            positioner_line(
                                &self.document,
                                editor_id,
                                line_range.clone(),
                                store,
                                ui,
                                theme,
                            )
                        });
                        positioner
                            .placeholder_rect_at_byte(byte)
                            .map(|rect| (rect.left, content_top + rect.top))
                            .unwrap_or_else(|| (positioner.x_at_byte(byte), y_centered))
                    }
                    InlayMode::Above => {
                        let y = above_y;
                        above_y += size.height;
                        (line_start_x, y)
                    }
                    InlayMode::Under => {
                        let y = under_y;
                        under_y += size.height;
                        (line_start_x, y)
                    }
                    InlayMode::Instead(crate::markup::InsteadKind::FullLine) => {
                        let positioner = positioner.get_or_insert_with(|| {
                            positioner_line(
                                &self.document,
                                editor_id,
                                line_range.clone(),
                                store,
                                ui,
                                theme,
                            )
                        });
                        let anchor_x = positioner
                            .x_at_byte(inlay_anchor_byte(interval.inlay.mode, &interval.range));
                        (anchor_x, y_centered)
                    }
                };

                let key = interval.key;
                if interval.inlay.overlay.is_some() {
                    // Host-targeting inlays render through the overlay
                    // pass (`projected_overlays`) — the flow keeps a
                    // hole in their place, slots above/under stay
                    // bookkept.
                    continue;
                }
                let focused = acting.focus == EditorFocus::Inlay(key);
                editor.place(
                    x,
                    y,
                    widget
                        .map(move |command| EditorCommand::Inlay { key, command })
                        .wrap(move |inner| FocusGate { inner, focused }),
                );
            }
        }
    }
}

/// The horizontal frame of the postlines, in the coordinates of the
/// editor box: where the text column starts (it moves with the pan),
/// and the visible box of the text.
#[derive(Clone, Copy)]
struct PostlineBox {
    text_left: Pt,
    left: Pt,
    right: Pt,
}

/// The room between the text of a line and its postline, the least
/// room a postline takes, and its distance from the right edge. Each
/// is a factor of the height of the row.
const POSTLINE_GAP: f32 = 1.0;
const POSTLINE_LEAST: f32 = 3.0;
const POSTLINE_MARGIN: f32 = 0.5;

impl EditorView {
    /// Places the postlines of the visible lines
    /// (docs/editor/postline.md). A postline stands on the last row
    /// of its line, against the right edge, in the room that the text
    /// leaves. Several postlines of one line stand side by side from
    /// the right, in the merge order of their markups. A postline
    /// with too little room is not placed. Nothing here writes to the
    /// layout: the cost is one interval query per visible line.
    fn place_postlines<'a>(
        &'a self,
        editor_id: crate::editor::EditorId,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        root: &mut Container<'a, EditorCommand>,
        data: &crate::viewport::EditorViewport,
        frame: PostlineBox,
    ) {
        let theme = &crate::env::Themes::of(store);
        let document: &'a Document = &self.document;
        let extras = document.extras_keyed(editor_id);
        let markups = crate::markup::OverlaidMarkup::new(document.markup(), &extras);
        let lines = data
            .lines
            .iter()
            .filter(|line| !line.inlays.instead_covered)
            .map(|line| {
                let range = line.byte_start..line.byte_end;
                (line, markups.postlines_of_line(range.clone()), range)
            })
            .filter(|(_, postlines, _)| !postlines.is_empty());
        for (line, postlines, range) in lines {
            let shaped = line.shaped.clone().unwrap_or_else(|| {
                positioner_line(document, editor_id, range.clone(), store, ui, theme)
            });
            let text_end = crate::caret_ops::line_end_before_newline(document.text(), range);
            let (text_right, row_top, row_height) = shaped.caret_geometry(text_end);
            let left = (frame.text_left + text_right + row_height * POSTLINE_GAP).max(frame.left);
            let right = frame.right - row_height * POSTLINE_MARGIN;
            postlines.into_iter().fold(right, |right, interval| {
                let room = right - left;
                match room >= row_height * POSTLINE_LEAST {
                    true => {
                        let key = interval.key;
                        let widget = interval.postline.layout(
                            arena,
                            store,
                            ui,
                            Constraints {
                                min: Size::default(),
                                max: Size::new(room, row_height),
                            },
                        );
                        let size = widget.size();
                        let x = right - size.width;
                        root.place(
                            x,
                            line.text_top
                                + row_top
                                + (row_height - size.height).max(Pt::ZERO) * 0.5,
                            widget.map(move |command| EditorCommand::Postline { key, command }),
                        );
                        x - row_height * POSTLINE_MARGIN
                    }
                    false => right,
                }
            });
        }
    }
}

/// The inlay positioner cache, an env slot on the warm `UiCtx`. The
/// positioner is a line shaped ONLY to answer byte→x questions for
/// anchored inlays, and those answers don't depend on the scroll
/// offset — yet every realize walk (the scroll route, the settle
/// pulse, the animation clock, the paint) re-shaped it from scratch,
/// 3–4 full skia shapings per visible inlay line per frame. One
/// shaping serves them all, and every later frame the line stays
/// visible. Validation rides the SAME signals the repair door trusts
/// (`repair_landable`): any text edit bumps the revision, any markup
/// change bumps the generation, and width/theme pin the layout
/// inputs. `EditorId`s are minted from a global counter, so the key
/// never collides across documents.
#[derive(Default)]
struct PositionerCache {
    entries: std::cell::RefCell<
        std::collections::HashMap<(crate::editor::EditorId, u32), PositionerEntry>,
    >,
}

struct PositionerEntry {
    revision: u64,
    markup_generation: u64,
    line_end: u32,
    width: Pt,
    theme: std::sync::Arc<str>,
    shaped: std::rc::Rc<crate::shaped_line::ShapedLine>,
}

/// Beyond this many standing lines the cache clears outright — a
/// scroll repopulates the visible band within a frame, and the sweep
/// keeps closed documents' lines from accumulating.
const POSITIONER_CACHE_CAP: usize = 512;

fn positioner_line(
    document: &Document,
    editor_id: crate::editor::EditorId,
    line_range: std::ops::Range<u32>,
    store: &Store,
    ui: &UiCtx,
    theme: &crate::theme::Theme,
) -> std::rc::Rc<crate::shaped_line::ShapedLine> {
    let cache = ui.env::<PositionerCache>(PositionerCache::default);
    let revision = document.revision();
    let markup_generation = document.markup_generation();
    let width = document.editor(editor_id).layout.layout_width();
    let key = (editor_id, line_range.start);
    let standing = {
        let entries = cache.entries.borrow();
        entries.get(&key).is_some_and(|entry| {
            entry.revision == revision
                && entry.line_end == line_range.end
                && entry.width == width
                && *entry.theme == *theme.name()
                // Markup lands all over a document — diagnostics on
                // another line, a hover elsewhere — and a bare
                // generation bump retires every standing line. Ask
                // the range the paint cache asks: did markup change
                // HERE?
                && (entry.markup_generation == markup_generation
                    || !document.markup_changed_in(entry.markup_generation, line_range.clone()))
        })
    };
    if standing {
        let mut entries = cache.entries.borrow_mut();
        let entry = entries.get_mut(&key).expect("standing");
        entry.markup_generation = markup_generation;
        return entry.shaped.clone();
    }
    let shaped = std::rc::Rc::new(document.shape_line(
        editor_id,
        line_range.clone(),
        Pt::ZERO,
        true,
        store,
        ui,
        theme,
    ));
    let mut entries = cache.entries.borrow_mut();
    if entries.len() >= POSITIONER_CACHE_CAP {
        entries.clear();
    }
    entries.insert(
        key,
        PositionerEntry {
            revision,
            markup_generation,
            line_end: line_range.end,
            width,
            theme: theme.name_shared(),
            shaped: shaped.clone(),
        },
    );
    shaped
}

impl View for EditorView {
    type Command = EditorCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, EditorCommand> {
        use imba::event::EventResult;
        use imba::focus::FocusData;
        let inner = match self.document.focus(self.editor) {
            EditorFocus::Inlay(key) => {
                let wrap = move |command| EditorCommand::Inlay { key, command };
                let (commands, location, seat, bindings) =
                    match self.document.inlay_focus_data(store, ui, key) {
                        Some(mut data) => (
                            std::mem::take(&mut data.commands)
                                .into_iter()
                                .map(|presentable| presentable.map(wrap))
                                .collect(),
                            data.location.take(),
                            data.seat.take(),
                            std::mem::take(&mut data.bindings),
                        ),
                        None => (Vec::new(), None, None, Default::default()),
                    };
                let with_inlay = move |f: &mut dyn FnMut(
                    imba::focus::FocusData<'_, crate::markup::InlayCommand>,
                ) -> EventResult<
                    crate::markup::InlayCommand,
                >| {
                    self.document
                        .inlay_focus_data(store, ui, key)
                        .map(|data| f(data))
                        .unwrap_or(EventResult::Ignored)
                        .map(wrap)
                };
                FocusData {
                    commands,
                    on_key: Some(Box::new(move |k, mods| {
                        with_inlay(&mut |mut data| data.key(k, mods))
                    })),
                    on_text: Some(Box::new(move |text| {
                        with_inlay(&mut |mut data| data.text(text))
                    })),
                    clipboard: Some(Box::new(move |visit| {
                        with_inlay(&mut |mut data| match data.clipboard.as_mut() {
                            Some(seat) => seat(visit),
                            None => EventResult::Ignored,
                        })
                    })),
                    location,
                    seat,
                    bindings,
                }
            }
            EditorFocus::Text => FocusData {
                commands: self.caret_surface(),

                on_key: None,
                on_text: Some(Box::new(move |text| {
                    EventResult::command(EditorCommand::InsertText {
                        text: text.to_owned(),
                    })
                })),

                clipboard: Some(Box::new(move |visit| {
                    let mut client = EditorClipboardClient {
                        document: &self.document,
                        editor: self.editor,
                        command: None,
                    };
                    visit(&mut client);
                    match client.command {
                        Some(command) => EventResult::command(command),
                        None => EventResult::handled(),
                    }
                })),

                location: self
                    .location
                    .as_ref()
                    .map(|location| Box::new(location.clone()) as Box<dyn std::any::Any>),

                seat: self.document.seat_key(self.editor),
                bindings: Default::default(),
            },
            EditorFocus::None => FocusData::default(),
        };
        let inner = inner.merge_under(FocusData::of_commands(self.dynamic_surface(store)));
        // The editor's own assists answer before the text: a standing
        // completion popup takes the walk keys, a focused find input
        // takes the typing. The walk and pick keys belong to a popup
        // with ROWS; a live session still waiting on its answer paints
        // nothing, and an invisible popup must not eat the caret keys
        // — only Escape stays armed, to close what typing opened.
        let completion = self.document.completion(self.editor);
        let inner = match completion.open() {
            true => {
                let rows = completion.has_rows();
                FocusData {
                    on_key: Some(Box::new(move |key, _mods| {
                        use crate::completion::CompletionCommand as C;
                        use imba::event::Key;
                        match key {
                            Key::Up if rows => {
                                EventResult::command(EditorCommand::Completion(C::Select(-1)))
                            }
                            Key::Down if rows => {
                                EventResult::command(EditorCommand::Completion(C::Select(1)))
                            }
                            Key::Enter | Key::Tab if rows => {
                                EventResult::command(EditorCommand::Completion(C::PickCursor))
                            }
                            Key::Escape => {
                                EventResult::command(EditorCommand::Completion(C::Close))
                            }
                            _ => EventResult::Ignored,
                        }
                    })),
                    ..FocusData::default()
                }
                .merge_under(inner)
            }
            false => inner,
        };
        match self.document.find(self.editor) {
            Some(find) => find
                .focus_data(store, ui)
                .map(EditorCommand::Find)
                .merge_under(inner),
            None => inner,
        }
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        let base_revision = self.document.revision();
        let text_before = self.document.text().clone();
        self.dispatch(store, ui, command, fx);
        self.notify_sinks(store, base_revision, &text_before, fx);
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        EditorViewLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`EditorView`] displays: its layout at the offered constraints.
struct EditorViewLayout<'a> {
    this: &'a EditorView,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for EditorViewLayout<'a> {}

impl<'a> EditorViewLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <EditorView as imba::View>::Command> + 'a {
        let EditorViewLayout { this, store, ui } = *self;
        let document = &this.document;
        let editor_id = this.editor;
        let gutter = this.gutter_width.max(Pt::ZERO);

        let stripes = this.base.as_ref().map(|(_, id)| *id);

        let target_width = constraints.max.width - gutter;
        let softwrap = document.softwrap(editor_id);
        let core_height = document
            .content_height(editor_id)
            .max(constraints.min.height);

        let core_size = match softwrap {
            true => Size::new(
                document
                    .layout_width(editor_id)
                    .max(constraints.min.width - gutter),
                core_height,
            ),
            false => Size::new(document.max_width(editor_id).max(target_width), core_height),
        };
        let size = match softwrap {
            true => Size::new(core_size.width + gutter, core_size.height),
            false => Size::new(gutter + target_width.max(Pt::ZERO), core_size.height),
        };
        let focused = match crate::env::FrameFocus::of(store) {
            Some(seat) => document.seat_key(editor_id) == Some(seat),
            None => document.focus(editor_id) == EditorFocus::Text,
        };
        lazy(size, move |viewport| {
            let shared = std::rc::Rc::new(SharedViewport {
                document,
                editor: editor_id,
                theme: crate::env::Themes::of(store),
                store,
                ui,
                number_lines: gutter > Pt::ZERO,
                stripes,
                focused,
                cell: std::cell::RefCell::new(None),
            });
            let mut root = container(arena, size);
            if gutter > Pt::ZERO {
                root.place(
                    Pt::ZERO,
                    Pt::ZERO,
                    imba::eager(EditorGutterView {
                        shared: shared.clone(),
                        size: Size::new(gutter, size.height),
                    }),
                );
            }

            let mut core = container(arena, core_size);
            core.place(
                Pt::ZERO,
                Pt::ZERO,
                imba::eager(EditorCoreView {
                    shared: shared.clone(),
                    size: core_size,
                    surface: imba::event::ScrollSurfaceId::keyed(editor_id.surface_key()),
                    target_width,
                    reports_geometry: this.reports_geometry,
                    location: this.location.as_ref(),
                }),
            );
            // The frame's viewport, derived once — the gutter and
            // the core paints reuse this same build.
            let data = shared.viewport(viewport.top..viewport.bottom);
            this.place_visible_inlays(editor_id, arena, store, ui, &mut core, &data);
            // The text origin's horizontal pan: softwrap never
            // pans; otherwise the core slides left by the clamped
            // horizontal scroll inside a clipping window. Popups
            // and overlays anchor from the same origin.
            let scroll_x = match softwrap {
                true => Pt::ZERO,
                false => document
                    .scroll_x(editor_id)
                    .min((core_size.width - target_width).max(Pt::ZERO)),
            };
            match softwrap {
                true => root.place(gutter, Pt::ZERO, core),
                false => {
                    let mut window =
                        container(arena, Size::new(target_width.max(Pt::ZERO), size.height));
                    window.place(-scroll_x, Pt::ZERO, core);
                    root.place(gutter, Pt::ZERO, window);
                }
            }

            // The find bar pinned over the top of the VISIBLE
            // viewport — re-placed per realize as the viewport
            // moves, so it never scrolls away.
            if let Some(find) = document.find(editor_id) {
                root.place(
                    Pt::ZERO,
                    viewport.top,
                    find.layout(arena, store, ui, size.width)
                        .map(EditorCommand::Find),
                );
            }

            // The postlines stand in the VISIBLE box of the text,
            // over the core: a horizontal pan moves the text
            // under them and never moves them out of sight. The
            // box of this frame bounds a wrapped core too: its
            // wrap width follows the box one frame late.
            this.place_postlines(
                editor_id,
                arena,
                store,
                ui,
                &mut root,
                &data,
                PostlineBox {
                    text_left: gutter - scroll_x,
                    left: gutter,
                    right: gutter
                        + match softwrap {
                            true => core_size.width.min(target_width),
                            false => target_width,
                        }
                        .max(Pt::ZERO),
                },
            );

            let popup_origin = gfx::Point::new(gutter - scroll_x, Pt::ZERO);
            let mut popups = this.assist_overlays(arena, store, ui, popup_origin);
            popups.extend(crate::popup::projected_overlays(
                &document,
                editor_id,
                arena,
                store,
                ui,
                &data,
                popup_origin,
            ));

            if gutter > Pt::ZERO {
                popups.extend(crate::sticky::sticky_overlays(
                    &document,
                    editor_id,
                    store,
                    ui,
                    &crate::env::Themes::of(store),
                    arena,
                    viewport,
                    popup_origin.x,
                    gutter,
                    size.width,
                ));
            }
            EditorChain {
                inner: root.realize_into(viewport),
                view: this,
                theme: crate::env::Themes::of(store),
                store,
                ui,
                popups,
            }
        })
    }
}

impl<'a> imba::layout::Layout<'a, <EditorView as imba::View>::Command> for EditorViewLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <EditorView as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <EditorView as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

impl EditorView {
    /// Routes a command to its owner. It holds no `return`, so each
    /// command reaches the sink tail of `perform`.
    fn dispatch(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: EditorCommand,
        fx: &mut Effects<'_, EditorCommand>,
    ) {
        let location = self.location.clone();
        match command {
            EditorCommand::Find(command) => {
                self.document
                    .find_perform(self.editor, command, store, ui, fx)
            }
            EditorCommand::Completion(command) => self.document.completion_perform(
                self.editor,
                location.as_ref(),
                command,
                store,
                ui,
                fx,
            ),
            EditorCommand::HoverFound(found) => {
                self.document.hover_land(self.editor, found, store, ui)
            }
            EditorCommand::Tick(now) => self.document.hover_tick(self.editor, now, fx),
            EditorCommand::FollowLink(target) => target
                .into_iter()
                .for_each(|target| crate::link::LinkDoor::open(store, target)),
            // The owner's signal; the text is already written.
            EditorCommand::MentionPicked(_) => {}
            EditorCommand::ToggleBeforeInlay { at } => self.toggle_base_inlay(at, store, ui, fx),
            EditorCommand::Dynamic { id, payload } => {
                self.perform_dynamic(id, payload, store, ui, fx)
            }
            EditorCommand::ApplyReparse(outcome) => {
                let theme = crate::env::Themes::of(store);
                self.document
                    .land_reparse(outcome, location, store, ui, &theme, fx)
            }
            command => self.perform_document(command, location.as_ref(), store, ui, fx),
        }
    }

    fn toggle_base_inlay(
        &mut self,
        at: u32,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Effects<'_, EditorCommand>,
    ) {
        if let Some((base, diff)) = &self.base {
            let theme = crate::env::Themes::of(store);
            self.document.toggle_before_inlay(
                self.editor,
                at,
                base,
                *diff,
                true,
                store,
                ui,
                &theme,
                fx,
            );
        }
    }

    fn perform_dynamic(
        &mut self,
        id: &'static str,
        payload: Option<crate::dynamic::DynPayload>,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Effects<'_, EditorCommand>,
    ) {
        let entry = crate::dynamic::EditorCommands::of(store).find(id).cloned();
        if let (Some(location), Some(entry)) = (self.location.clone(), entry) {
            entry.perform(
                store,
                ui,
                &mut self.document,
                self.editor,
                &location,
                payload.and_then(crate::dynamic::DynPayload::take),
                fx,
            );
        }
    }

    /// A command of the document itself, then the assists that follow it.
    fn perform_document(
        &mut self,
        command: EditorCommand,
        location: Option<&crate::location::ResourceLocation>,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Effects<'_, EditorCommand>,
    ) {
        let typed = match &command {
            EditorCommand::InsertText { text } => Some(text.clone()),
            _ => None,
        };
        let clicked = matches!(command, EditorCommand::Click { .. });
        let link_clicked = matches!(
            command,
            EditorCommand::Click {
                kind: ClickKind::Link,
                ..
            }
        );
        let hovered = match &command {
            EditorCommand::Hover(point) => Some(*point),
            _ => None,
        };
        self.document.perform(store, ui, self.editor, command, fx);

        // A cmd-click is a caret set first (above); the link under
        // the fresh caret is then followed.
        if link_clicked {
            crate::link::follow_at(
                store,
                &self.document,
                self.document.caret_byte(self.editor),
                location,
                fx,
            );
        }

        // The assists follow the command: the hover tracks the
        // pointer, the completion the caret and what was typed, the
        // find tints the text.
        match hovered {
            Some(point) => self
                .document
                .hover_sync(self.editor, point, location, store, ui, fx),
            None => {
                self.document.completion_sync(
                    self.editor,
                    location,
                    typed.as_deref(),
                    false,
                    store,
                    ui,
                    fx,
                );
                self.document.find_sync(self.editor, clicked, store, ui, fx);
            }
        }
    }

    /// Tells the installed change sinks about the edits since
    /// `base_revision`. Each command that can write the text ends here.
    fn notify_sinks(
        &self,
        store: &Store,
        base_revision: u64,
        text_before: &::text::text::Text,
        fx: &mut Effects<'_, EditorCommand>,
    ) {
        let changed = self.document.revision() != base_revision;
        let located = self
            .location
            .as_ref()
            .filter(|l| changed && !l.is_synthetic());
        if let Some(location) = located {
            for sink in crate::change_sink::InstalledChangeSink::of(store) {
                sink.changed(
                    store,
                    &self.document,
                    location,
                    base_revision,
                    text_before,
                    fx,
                );
            }
        }
    }

    pub fn scroll_stripe_overlays<'a>(
        &self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        viewport: Rect,
    ) -> Vec<imba::overlay::Overlay<'a, EditorCommand>> {
        if self.gutter_width <= Pt::ZERO {
            return Vec::new();
        }
        crate::scroll_stripe::scroll_stripe_overlays(
            &self.document,
            self.editor,
            &crate::env::Themes::of(store),
            arena,
            viewport,
        )
    }

    fn caret_surface(&self) -> Vec<imba::PresentableCommand<EditorCommand>> {
        use imba::PresentableCommand;
        {
            {
                let mut commands = vec![
                    PresentableCommand::new("editor.undo", "Undo", EditorCommand::Undo),
                    PresentableCommand::new("editor.redo", "Redo", EditorCommand::Redo),
                    PresentableCommand::new(
                        "editor.select-all",
                        "Select All",
                        EditorCommand::SelectAll,
                    ),
                    PresentableCommand::new(
                        "editor.toggle-softwrap",
                        "Toggle Soft Wrap",
                        EditorCommand::ToggleSoftwrap,
                    ),
                    PresentableCommand::new(
                        "editor.select-next-occurrence",
                        "Select Next Occurrence",
                        EditorCommand::SelectNextOccurrence,
                    ),
                    PresentableCommand::new(
                        "editor.select-all-occurrences",
                        "Select All Occurrences",
                        EditorCommand::SelectAllOccurrences,
                    ),
                    PresentableCommand::new(
                        "editor.add-caret-above",
                        "Add Caret Above",
                        EditorCommand::AddCaretAbove,
                    ),
                    PresentableCommand::new(
                        "editor.add-caret-below",
                        "Add Caret Below",
                        EditorCommand::AddCaretBelow,
                    ),
                    PresentableCommand::new(
                        "editor.backspace",
                        "Delete Backward",
                        EditorCommand::Backspace,
                    ),
                    PresentableCommand::new(
                        "editor.delete-forward",
                        "Delete Forward",
                        EditorCommand::DeleteForward,
                    ),
                    PresentableCommand::new(
                        "editor.delete-word-back",
                        "Delete Word Backward",
                        EditorCommand::DeleteWordBack,
                    ),
                    PresentableCommand::new(
                        "editor.delete-word-forward",
                        "Delete Word Forward",
                        EditorCommand::DeleteWordForward,
                    ),
                    PresentableCommand::new(
                        "editor.newline",
                        "Insert Newline",
                        EditorCommand::Enter { soft: false },
                    ),
                    PresentableCommand::new(
                        "editor.newline-soft",
                        "Insert Line Break",
                        EditorCommand::Enter { soft: true },
                    ),
                    PresentableCommand::new("editor.indent", "Indent", EditorCommand::Indent),
                    PresentableCommand::new("editor.outdent", "Outdent", EditorCommand::Outdent),
                ];

                for (id, name, motion, select) in [
                    ("editor.move-left", "Move Left", Motion::Left, false),
                    ("editor.select-left", "Select Left", Motion::Left, true),
                    ("editor.move-right", "Move Right", Motion::Right, false),
                    ("editor.select-right", "Select Right", Motion::Right, true),
                    ("editor.move-up", "Move Up", Motion::Up, false),
                    ("editor.select-up", "Select Up", Motion::Up, true),
                    ("editor.move-down", "Move Down", Motion::Down, false),
                    ("editor.select-down", "Select Down", Motion::Down, true),
                    (
                        "editor.move-word-left",
                        "Move Word Left",
                        Motion::WordLeft,
                        false,
                    ),
                    (
                        "editor.select-word-left",
                        "Select Word Left",
                        Motion::WordLeft,
                        true,
                    ),
                    (
                        "editor.move-word-right",
                        "Move Word Right",
                        Motion::WordRight,
                        false,
                    ),
                    (
                        "editor.select-word-right",
                        "Select Word Right",
                        Motion::WordRight,
                        true,
                    ),
                    (
                        "editor.move-line-start",
                        "Move to Line Start",
                        Motion::LineStart,
                        false,
                    ),
                    (
                        "editor.select-line-start",
                        "Select to Line Start",
                        Motion::LineStart,
                        true,
                    ),
                    (
                        "editor.move-line-end",
                        "Move to Line End",
                        Motion::LineEnd,
                        false,
                    ),
                    (
                        "editor.select-line-end",
                        "Select to Line End",
                        Motion::LineEnd,
                        true,
                    ),
                    (
                        "editor.move-doc-start",
                        "Move to Document Start",
                        Motion::DocumentStart,
                        false,
                    ),
                    (
                        "editor.select-doc-start",
                        "Select to Document Start",
                        Motion::DocumentStart,
                        true,
                    ),
                    (
                        "editor.move-doc-end",
                        "Move to Document End",
                        Motion::DocumentEnd,
                        false,
                    ),
                    (
                        "editor.select-doc-end",
                        "Select to Document End",
                        Motion::DocumentEnd,
                        true,
                    ),
                ] {
                    commands.push(PresentableCommand::new(
                        id,
                        name,
                        EditorCommand::Move { motion, select },
                    ));
                }
                let carets = self.document.carets(self.editor);
                if carets.len() > 1 || carets.has_selection() {
                    commands.push(PresentableCommand::new(
                        "editor.collapse-carets",
                        "Collapse to Single Caret",
                        EditorCommand::CollapseCarets,
                    ));
                }
                // The assists, on an editor of a LOCATED document — a
                // bare input (the find bar's own well) has none to
                // offer. The asks themselves only go where someone
                // answers.
                if self.location.is_some() {
                    commands.extend([
                        PresentableCommand::new(
                            "find.open",
                            "Find in Document",
                            EditorCommand::Find(crate::find::FindCommand::Open),
                        ),
                        PresentableCommand::new(
                            "completion.trigger",
                            "Trigger Completion",
                            EditorCommand::Completion(
                                crate::completion::CompletionCommand::Trigger,
                            ),
                        ),
                        PresentableCommand::new(
                            "find.next",
                            "Find Next",
                            EditorCommand::Find(crate::find::FindCommand::Next),
                        ),
                        PresentableCommand::new(
                            "find.previous",
                            "Find Previous",
                            EditorCommand::Find(crate::find::FindCommand::Previous),
                        ),
                    ]);
                }
                commands
            }
        }
    }

    fn dynamic_surface(&self, store: &Store) -> Vec<imba::PresentableCommand<EditorCommand>> {
        let mut commands = Vec::new();
        if let Some(location) = &self.location {
            for entry in crate::dynamic::EditorCommands::of(store).iter() {
                if !entry.offers_at(location) {
                    continue;
                }
                commands.push(imba::PresentableCommand::new(
                    entry.id(),
                    entry.name(),
                    EditorCommand::Dynamic {
                        id: entry.id(),
                        payload: None,
                    },
                ));
            }
        }
        commands
    }
}

impl EditorView {
    /// The assists' overlays: the completion popup under its anchor,
    /// the hover card above its word — anchored inside this editor's
    /// box, placed by the window.
    fn assist_overlays<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        origin: gfx::Point,
    ) -> Vec<imba::overlay::Overlay<'a, EditorCommand>> {
        use imba::with_overlay::Placement;
        let theme = crate::env::Themes::of(store);
        let document = &self.document;
        let editor = self.editor;
        let rect_at = |byte: u32| {
            document
                .caret_content_rect(editor, byte, store, ui, &theme)
                .map(|(x, y, w, h)| Rect::from_xywh(origin.x + x, origin.y + y, w.max(Pt(0.5)), h))
        };
        let mut overlays = Vec::new();
        let completion = document.completion(editor);
        // An empty popup is still a popover: it is mounted, placed,
        // promoted and presented for nothing. Wait for rows.
        let anchor = completion
            .has_rows()
            .then(|| completion.anchor_start(document))
            .flatten()
            .and_then(rect_at);
        if let Some(anchor) = anchor {
            let view: &'a crate::completion::CompletionPopupView = arena.alloc(completion.view());
            overlays.push(imba::overlay::Overlay {
                host: imba::overlay::WINDOW,
                attachment: imba::overlay::Attachment::Flank,
                anchor,
                content: Box::new(move |host: Size, anchor: Rect| {
                    let content = imba::ThunkBox::new(
                        arena,
                        imba::layout::Layout::layout(
                            view.display(arena, store, ui),
                            arena,
                            Constraints::tight(host).loosen(),
                        )
                        .map(EditorCommand::Completion),
                    );
                    let at = Placement::Below.origin(host, anchor, content.size());
                    vec![(at, content)]
                }),
            });
        }
        let hover = document.hover(editor);
        if let (Some(card), Some(anchor)) = (
            hover.card(),
            hover.anchor().and_then(|word| rect_at(word.start)),
        ) {
            let card: &'a crate::hover::HoverView = arena.alloc(card.clone());
            overlays.push(imba::overlay::Overlay {
                host: imba::overlay::WINDOW,
                attachment: imba::overlay::Attachment::Flank,
                anchor,
                content: Box::new(move |host: Size, anchor: Rect| {
                    let content = imba::ThunkBox::new(
                        arena,
                        imba::layout::Layout::layout(
                            card.display(arena, store, ui),
                            arena,
                            Constraints::tight(host).loosen(),
                        ),
                    );
                    let at = Placement::Above.origin(host, anchor, content.size());
                    vec![(at, content)]
                }),
            });
        }
        overlays
    }
}

struct EditorChain<'a> {
    inner: imba::container::RealizedContainer<'a, EditorCommand>,
    view: &'a EditorView,
    theme: crate::theme::Theme,
    store: &'a Store,
    ui: &'a UiCtx,

    popups: Vec<imba::overlay::Overlay<'a, EditorCommand>>,
}

impl<'a> imba::Widget<'a, EditorCommand> for EditorChain<'a> {
    fn size(&self) -> Size {
        imba::Widget::size(&self.inner)
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &imba::event::Event<'_>,
        viewport: Rect,
    ) -> imba::event::EventResult<EditorCommand> {
        self.inner.handle_event(arena, event, viewport)
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, EditorCommand>> {
        let mut overlays = self.inner.overlays();
        overlays.append(&mut self.popups);
        overlays
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, EditorCommand>
    where
        'a: 'w,
    {
        use imba::event::EventResult;
        use imba::focus::LayoutData;
        let view = self.view;
        let bounds = imba::Widget::size(&self.inner);

        // RECOGNITION, not routing: this editor answers only when
        // the target names ITS seat; anything else forwards into the
        // fold (nested inlay editors carry their own keys).
        match view.document.seat_key(view.editor) == Some(target) {
            false => self.inner.layout_data(target),
            true => {
                let theme = &self.theme;
                let store = self.store;
                let ui = self.ui;
                LayoutData {
                    ime: Some(imba::focus::ImeSeat {
                        origin: gfx::Point::new(view.gutter_width.max(Pt::ZERO), Pt::ZERO),
                        clip: None,
                        ask: Box::new(move |origin, clip, visit| {
                            let mut client = EditorImeClient {
                                document: &view.document,
                                editor: view.editor,
                                theme,
                                store,
                                ui,
                                origin: gfx::Point::new(-origin.x, -origin.y),
                                clip,

                                bounds: Size::new(
                                    (bounds.width - view.gutter_width.max(Pt::ZERO)).max(Pt::ZERO),
                                    bounds.height,
                                ),
                                command: None,
                            };
                            visit(&mut client);
                            match client.command {
                                Some(command) => EventResult::command(command),
                                None => EventResult::handled(),
                            }
                        }),
                    }),
                }
            }
        }
    }
}

impl EditorCoreView<'_> {
    fn document(&self) -> &crate::document::Document {
        self.shared.document
    }

    fn dragging(&self) -> bool {
        self.document().editor(self.editor()).drag.is_some()
    }

    fn editor(&self) -> crate::editor::EditorId {
        self.shared.editor
    }

    fn theme_stale(&self) -> bool {
        self.document()
            .document_layout(self.editor())
            .is_some_and(|layout| {
                !layout.shaped_theme().is_empty()
                    && layout.shaped_theme() != self.shared.theme.name()
            })
    }

    fn retheme_report(&self, viewport: Rect) -> EditorCommand {
        EditorCommand::Retheme {
            top: viewport.top,
            bottom: viewport.bottom,
            anchor: self
                .document()
                .first_visible_byte(self.editor(), viewport.top.max(Pt::ZERO)),
        }
    }
}

impl<'a> Widget<'a, EditorCommand> for EditorCoreView<'a> {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<EditorCommand> {
        match event {
            Event::Settle => {
                // The pulse delivers the honest viewport: a drifted
                // retained top means the scroll moved since the last
                // observation — refresh it first; its perform also
                // supersedes any pending correction (docs §3.1).
                let retained = self.document().viewport(self.editor());
                let drifted = match &retained {
                    Some(held) => (held.start - viewport.top).abs() > Pt(0.25),
                    None => true,
                };
                if drifted {
                    return EventResult::command(EditorCommand::ViewportTop(viewport.top));
                }
                // The settle pulse (docs/editor/viewport-preservation.md
                // §3.2): if this editor holds the viewport's corner
                // (its top is clipped from above) and a door left a
                // pending correction, re-aim the owning scroll —
                // exactly. The target is absolute; re-emitting until
                // the next Viewport report clears it converges at
                // the scroll.
                if viewport.top <= Pt(0.25) {
                    return EventResult::Ignored;
                }
                match self.document().settle_target(self.editor()) {
                    Some(fresh) => {
                        EventResult::reveal(imba::event::Reveal::top_left_at(Rect::from_xywh(
                            Pt::ZERO,
                            fresh,
                            imba::Widget::size(self).width,
                            viewport.height(),
                        )))
                    }
                    None => EventResult::Ignored,
                }
            }
            Event::Paint {
                canvas,
                grid,
                focused,
            } => {
                {
                    let data = self.shared.viewport(viewport.top..viewport.bottom);
                    self.document().paint_with(
                        self.editor(),
                        &data,
                        *canvas,
                        *grid,
                        *focused,
                        self.shared.store,
                        self.shared.ui,
                        &self.shared.theme,
                    );
                }
                if !self.reports_geometry {
                    return EventResult::handled();
                }

                let width = self.target_width;

                let current = match self.document().reported_width(self.editor()) {
                    width if width > Pt::ZERO => width,
                    _ => self.document().layout_width(self.editor()),
                };
                let resized =
                    width.is_finite() && width > Pt::ZERO && (width - current).abs() > Pt(0.5);
                let painted = viewport.top..viewport.bottom;

                let bounded = self
                    .document()
                    .document_layout(self.editor())
                    .is_some_and(|layout| layout.bounded());
                let known = self.document().viewport(self.editor());
                let grown = !bounded
                    && known.clone().is_none_or(|known| {
                        ((known.end - known.start) - (painted.end - painted.start)).abs() > Pt(0.25)
                    });

                let moved = !bounded
                    && known.is_some_and(|known| {
                        (known.start - painted.start).abs()
                            > ((painted.end - painted.start) * 0.5).max(Pt(0.5))
                    });

                if self.theme_stale() {
                    return EventResult::command(self.retheme_report(viewport));
                }

                let damaged = !bounded
                    && self
                        .document()
                        .visible_damage(self.editor(), painted.start, painted.end);
                if resized || grown || moved || damaged {
                    return EventResult::command(EditorCommand::Viewport {
                        width,
                        top: painted.start,
                        bottom: painted.end,
                        anchor: self
                            .document()
                            .first_visible_byte(self.editor(), viewport.top.max(Pt::ZERO)),
                    });
                }
                EventResult::handled()
            }

            Event::ThemeChanged => match self.theme_stale() {
                true => EventResult::command(self.retheme_report(viewport)),
                false => EventResult::Ignored,
            },

            Event::Scroll {
                delta_x,
                delta_y,
                gesture,
                ..
            } => {
                let pans = !self.document().softwrap(self.editor());
                if gesture.owned_by(self.surface) {
                    return match pans && delta_x.abs() > Pt(0.005) {
                        true => EventResult::command(EditorCommand::HorizontalScroll(*delta_x)),
                        false => EventResult::handled(),
                    };
                }
                if gesture.owned_by_other(self.surface)
                    || !pans
                    || delta_x.abs() <= delta_y.abs()
                    || delta_x.abs() <= Pt(0.005)
                {
                    return EventResult::Ignored;
                }
                let _ = gesture.claims(self.surface);
                EventResult::command(EditorCommand::HorizontalScroll(*delta_x))
            }

            Event::AnimationClock { now } => {
                if !self.document().reveal_pending(self.editor()) {
                    return match self.document().hover(self.editor()).armed() {
                        true => EventResult::command(EditorCommand::Tick(*now)),
                        false => EventResult::Ignored,
                    };
                }
                let caret = self.document().caret_byte(self.editor());
                let (x, y, w, h) = match self.document().caret_content_rect(
                    self.editor(),
                    caret,
                    self.shared.store,
                    self.shared.ui,
                    &self.shared.theme,
                ) {
                    Some(rect) => rect,

                    None => (
                        Pt::ZERO,
                        self.document().height_before(self.editor(), caret),
                        Pt(1.0),
                        Pt(12.0),
                    ),
                };
                let content_bottom = self.document().content_height(self.editor());
                let rect = Rect::from_ltrb(
                    x,
                    (y - h).max(Pt::ZERO),
                    x + w,
                    (y + h * 2.0).min(content_bottom.max(y + h)),
                );
                if imba::event::reveal_satisfied(viewport, rect) {
                    return EventResult::command(EditorCommand::RevealSettled);
                }
                let mut reveal = imba::event::Reveal::visible(rect);
                if self.document().reveal_jump(self.editor()) {
                    reveal.motion = imba::event::Motion::Jump;
                }
                EventResult::reveal(reveal)
            }
            Event::MouseDown {
                button: MouseButton::Left,
                point,
                mods,
                count,
            } => EventResult::command(EditorCommand::Click {
                point: *point,

                kind: match (mods.command, mods.alt, mods.shift, count) {
                    (true, false, false, 1) => ClickKind::Link,
                    (_, true, _, _) => ClickKind::Add,
                    (_, false, true, _) => ClickKind::Extend,
                    (_, false, false, 2) => ClickKind::Word,
                    (_, false, false, count) if *count >= 3 => ClickKind::Line,
                    (_, false, false, _) => ClickKind::Set,
                },
            }),

            // Drags and releases are BROADCAST by containers (no
            // rect cull), so they may only be claimed by the editor
            // that OWNS the drag — the one whose click armed it. A
            // text-focused gate here let a once-clicked before-card
            // claim every later release and steal the host's focus.
            Event::MouseDrag { point, .. } if self.dragging() => {
                EventResult::command(EditorCommand::Drag { point: *point })
            }
            Event::MouseUp { .. } if self.dragging() => {
                EventResult::command(EditorCommand::DragEnd)
            }

            Event::HitTest { point, miss, mods } => {
                let inside = !miss && Rect::from_size(self.size).contains(*point);

                // The hovered link, resolved against the view the hit
                // test already sees: a link span some resolver claims
                // under a command-held pointer. Only the TRANSITION
                // commands — the standing answer re-tests to itself
                // and stays silent.
                let desired = match inside && mods.command {
                    true => self
                        .document()
                        .byte_at_point(
                            self.editor(),
                            point.x,
                            point.y,
                            self.shared.store,
                            self.shared.ui,
                            &self.shared.theme,
                        )
                        .and_then(|byte| {
                            crate::link::claimed_at(
                                self.shared.store,
                                self.document(),
                                byte,
                                self.location,
                            )
                        })
                        .map(|link| link.range),
                    false => None,
                };
                let moved = desired != self.document().hovered_link(self.editor());
                // An editor with no location has no hover assist: it
                // answers only for a link, and otherwise stays out of
                // the hit test as it always did.
                if self.location.is_none() && desired.is_none() && !moved {
                    return EventResult::Ignored;
                }
                // The pointer shape rides the answer: a link under the
                // pointer is a hand, anything else the arrow — derived
                // from THIS hit test, never stored.
                let shape = match desired.is_some() {
                    true => imba::event::PointerShape::Pointer,
                    false => imba::event::PointerShape::Default,
                };
                let mut commands = Vec::new();
                if self.location.is_some() {
                    commands.push(EditorCommand::Hover(inside.then_some(*point)));
                }
                if moved {
                    commands.push(EditorCommand::HoverLink(desired));
                }
                EventResult::pointer(shape, commands)
            }
            _ => EventResult::Ignored,
        }
    }
}

struct EditorImeClient<'a> {
    document: &'a crate::document::Document,
    editor: crate::editor::EditorId,
    theme: &'a crate::theme::Theme,
    store: &'a Store,
    ui: &'a UiCtx,
    origin: gfx::Point,

    bounds: Size,

    clip: Option<Rect>,
    command: Option<EditorCommand>,
}

impl imba::ime::ImeClient for EditorImeClient<'_> {
    fn has_marked_text(&self) -> bool {
        self.document.marked_range(self.editor).is_some()
    }

    fn marked_range(&self) -> Option<(u32, u32)> {
        let range = self.document.marked_range(self.editor)?;
        let mut view = self.document.text().view();
        Some((
            view.byte_to_utf16(range.start),
            view.byte_to_utf16(range.end),
        ))
    }

    fn selected_range(&self) -> Option<(u32, u32)> {
        let selection = self.document.carets(self.editor).primary().selection();
        let mut view = self.document.text().view();
        Some((
            view.byte_to_utf16(selection.start),
            view.byte_to_utf16(selection.end),
        ))
    }

    fn set_selected_range(&mut self, start: u32, len: u32) {
        self.command = Some(EditorCommand::SetSelectionUtf16 {
            start,
            end: start.saturating_add(len),
        });
    }

    fn substring_utf16(&self, start: u32, len: u32) -> Option<String> {
        let mut view = self.document.text().view();
        let from = view.utf16_to_byte(start);
        let to = view.utf16_to_byte(start.saturating_add(len));
        Some(view.substring(from..to))
    }

    fn document_length(&self) -> u32 {
        self.document.text().view().byte_to_utf16(u32::MAX)
    }

    fn first_rect(&self, start: u32, _len: u32) -> Option<(Pt, Pt, Pt, Pt)> {
        let byte = self.document.text().view().utf16_to_byte(start);
        let (x, y, w, h) =
            self.document
                .caret_content_rect(self.editor, byte, self.store, self.ui, self.theme)?;
        Some((x - self.origin.x, y - self.origin.y, w, h))
    }

    fn selection_rects(&self, start: u32, len: u32) -> Vec<(Pt, Pt, Pt, Pt)> {
        let (from, to) = {
            let mut view = self.document.text().view();
            (
                view.utf16_to_byte(start),
                view.utf16_to_byte(start.saturating_add(len)),
            )
        };
        self.document
            .selection_content_rects(self.editor, from..to, self.store, self.ui, self.theme)
            .into_iter()
            .map(|(x, y, w, h)| (x - self.origin.x, y - self.origin.y, w, h))
            .collect()
    }

    fn reveal_selection(&mut self) {
        let byte = self.document.carets(self.editor).primary().offset();
        self.command = Some(EditorCommand::RevealAt { byte });
    }

    fn char_index_at(&self, x: Pt, y: Pt) -> Option<u32> {
        if self
            .clip
            .is_some_and(|clip| !clip.contains(gfx::Point::new(x, y)))
        {
            return None;
        }

        let (cx, cy) = (x + self.origin.x, y + self.origin.y);

        if cx < Pt::ZERO || cx > self.bounds.width {
            return None;
        }
        if cy < Pt::ZERO || cy > self.bounds.height {
            return None;
        }

        let byte =
            match self
                .document
                .byte_at_point(self.editor, cx, cy, self.store, self.ui, self.theme)
            {
                Some(byte) => byte,
                None => self.document.text().byte_count().min(u32::MAX as usize) as u32,
            };
        Some(self.document.text().view().byte_to_utf16(byte))
    }

    fn insert_text(&mut self, text: &str, replacement: Option<(u32, u32)>) {
        self.command = Some(match replacement {
            Some(replacement) => EditorCommand::InsertTextReplacing {
                text: text.to_owned(),
                replacement,
            },
            None => EditorCommand::InsertText {
                text: text.to_owned(),
            },
        });
    }

    fn set_marked_text(
        &mut self,
        text: &str,
        selected: (u32, u32),
        replacement: Option<(u32, u32)>,
    ) {
        self.command = Some(EditorCommand::SetMarkedText {
            text: text.to_owned(),
            selected,
            replacement,
        });
    }

    fn unmark_text(&mut self) {
        self.command = Some(EditorCommand::UnmarkText);
    }
}

struct EditorClipboardClient<'a> {
    document: &'a crate::document::Document,
    editor: crate::editor::EditorId,
    command: Option<EditorCommand>,
}

impl EditorClipboardClient<'_> {
    fn selections_text(&self) -> Option<String> {
        let carets = self.document.carets(self.editor);
        let mut view = self.document.text().view();
        let parts: Vec<String> = carets
            .carets()
            .iter()
            .map(|caret| caret.selection())
            .filter(|selection| selection.start < selection.end)
            .map(|selection| view.substring(selection.start..selection.end))
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

impl imba::clipboard::ClipboardClient for EditorClipboardClient<'_> {
    fn copy(&mut self) -> Option<imba::clipboard::ClipboardContent> {
        Some(imba::clipboard::ClipboardContent {
            text: self.selections_text()?,
        })
    }

    fn cut(&mut self) -> Option<imba::clipboard::ClipboardContent> {
        let text = self.selections_text()?;
        self.command = Some(EditorCommand::DeleteSelections);
        Some(imba::clipboard::ClipboardContent { text })
    }

    fn paste(&mut self, content: &imba::clipboard::ClipboardContent) -> bool {
        self.command = Some(EditorCommand::Paste {
            text: content.text.clone(),
        });
        true
    }
}

struct FocusGate<Inner> {
    inner: Inner,
    focused: bool,
}

impl<'a, Inner, Command: 'a> Widget<'a, Command> for FocusGate<Inner>
where
    Inner: Widget<'a, Command>,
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
                    focused: *focused && self.focused,
                },
                viewport,
            ),
            // POSITIONAL events route by position, never by focus —
            // a wheel over an unfocused usages card must scroll the
            // card, not the page. Drag and Up are NOT positional:
            // releases belong to the DRAG OWNER (the 2026-09-18
            // regression: a once-clicked card claimed every later
            // release) — and a card engaged by its own MouseDown is
            // focused by the time its drag continues. The gate's
            // remaining job is the KEYS.
            Event::MouseDown { .. }
            | Event::MouseMove { .. }
            | Event::Scroll { .. }
            | Event::HitTest { .. }
            | Event::AnimationClock { .. }
            | Event::ThemeChanged => self.inner.handle_event(arena, event, viewport),
            _ if self.focused => self.inner.handle_event(arena, event, viewport),
            _ => EventResult::Ignored,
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
