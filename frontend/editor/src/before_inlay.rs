// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::ops::Range;

use gfx::{Pt, Size};
use imba::anim::{Animation, AnimationClock, Easing, Motion};
use imba::constraints::Constraints;
use imba::View as _;
use operation::operation::Bias;

use crate::document::Document;
use crate::editor::{EditorEffects, EditorId};
use crate::editor_view::EditorView;
use crate::markup::{Inlay, InlayKey, InlayMode, MarkupId, MarkupLayer};
use operation::operation::Operation;
use text::text::Text;

impl Document {
    pub fn toggle_before_inlay(
        &mut self,
        editor: EditorId,
        at: u32,
        base: &Document,
        diff: crate::diff::DiffId,
        // A USER toggle grows the card open; a programmatic mount
        // (the inline face expanding every block at mint) appears
        // settled — animation announces a change the user caused,
        // not one the pane was born with.
        animate: bool,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(entry) = self.diff(diff) else {
            return;
        };
        let operation = entry.operation().clone();

        let mut view = self.text.view();
        if view.byte_count() == 0 {
            return;
        }
        let row = hard_lines(&mut view, at..at);

        const BLOCK_CAP_BYTES: u32 = 64 * 1024;

        let seed = operation
            .transform_offset_back(row.start, Bias::Left)
            .saturating_sub(BLOCK_CAP_BYTES + 1);
        let mut fragments = crate::diff::fragments_at(&operation, base.text(), seed);
        let mut block: Option<(Range<u32>, Range<u32>)> = None;
        let touches_row = |lines: &Range<u32>| lines.start < row.end && lines.end > row.start;
        let hit = loop {
            let Some(fragment) = fragments.next() else {
                break block.take().filter(|(lines, _)| touches_row(lines));
            };
            let lines = hard_lines(&mut view, fragment.right.clone());
            match &mut block {
                Some((standing, base_span))
                    if lines.start <= standing.end
                        && standing.end.saturating_sub(standing.start) <= BLOCK_CAP_BYTES =>
                {
                    standing.end = standing.end.max(lines.end);
                    if !fragment.left.is_empty() {
                        match base_span.start >= base_span.end {
                            true => *base_span = fragment.left.clone(),
                            false => base_span.end = base_span.end.max(fragment.left.end),
                        }
                    }
                }
                _ => {
                    if let Some(done) = block.take() {
                        if touches_row(&done.0) {
                            break Some(done);
                        }
                    }
                    if lines.start >= row.end {
                        break None;
                    }
                    block = Some((lines, fragment.left.clone()));
                }
            }
        };
        let Some((anchor, base_span)) = hit else {
            return;
        };
        if base_span.start >= base_span.end {
            return;
        }

        if let Some(markup_id) = self.editors.get(&editor).and_then(|state| state.before) {
            let standing: Vec<InlayKey> = self
                .feature_markup(markup_id)
                .map(|markup| {
                    markup
                        .all_inlays_in(anchor.clone())
                        .into_iter()
                        .map(|hit| InlayKey {
                            layer: MarkupLayer::Markup(markup_id),
                            key: hit.key.key,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !standing.is_empty() {
                for key in standing {
                    self.remove_inlay(key, store, ui, theme, fx);
                }
                return;
            }
        }

        let Some(markup_id) = self.before_markup_of(editor) else {
            return;
        };
        let Some(inlay) =
            self.built_before_card(editor, base, base_span, animate, store, ui, theme)
        else {
            return;
        };
        self.push_inlay(markup_id, anchor, inlay, store, ui, theme, fx);
    }

    /// Build ONE before-card (the base side's deleted lines, framed as
    /// an Above inlay) — pure construction on a clone of the base; the
    /// caller pushes it, singly (a toggle) or batched
    /// (`expand_before_inlays`, one repair pass for the whole set).
    #[allow(clippy::too_many_arguments)]
    fn built_before_card(
        &self,
        editor: EditorId,
        base: &Document,
        base_span: Range<u32>,
        animate: bool,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Option<Inlay> {
        let width = self
            .editors
            .get(&editor)
            .map(|state| state.layout.layout_width())
            .unwrap_or(Pt(200.0));
        built_card(base, base_span, width, animate, store, ui, theme)
    }
}

/// `built_before_card`, anywhere: pure construction on clones, so the
/// background_layout builds card sets off the UI thread
/// (`BuildBeforeCardsEffect`) and a landing only pushes them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn built_card(
    base: &Document,
    base_span: Range<u32>,
    width: Pt,
    animate: bool,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
    theme: &crate::theme::Theme,
) -> Option<Inlay> {
    {
        if base_span.start >= base_span.end {
            return None;
        }
        let base_lines = hard_lines(&mut base.text().view(), base_span);

        let mut before = base.clone();

        let wash_id = before.add_markup();
        let mut wash = crate::markup::Markup::new();
        wash.push_styled(
            base_lines.clone(),
            crate::theme::StyleId::DiffDeleted,
            crate::markup::StyleWeight::OVERLAY,
        );
        before.replace_markup(
            wash_id,
            wash,
            &[],
            store,
            ui,
            theme,
            &mut imba::effect::Batch::new().effects(),
        );
        let fragment_set = before.add_fragment_set();
        let fragment_key = before.add_fragment(fragment_set, base_lines.clone());
        let before_editor = before.add_editor(
            width,
            Some(fragment_key),
            crate::document::EditorBuild::Complete,
            &[wash_id],
            store,
            ui,
            theme,
            &mut imba::effect::Batch::new().effects(),
        );
        let mut card = EditorView {
            document: before,
            editor: before_editor,
            reports_geometry: false,
            location: None,
            // The fragment renders its own gutter — the BASE
            // document's line numbers, aligned with the host's
            // columns (cards only exist where the host shows one).
            gutter_width: theme.part(crate::theme::EditorGutterChrome::KEY).width,
            base: None,
        };
        card.blur();

        let card = match animate {
            true => BeforeInlay::appearing(card, base_lines),
            false => BeforeInlay::settled(card, base_lines),
        };
        Some(Inlay::new(InlayMode::Above, card).over_aligned(crate::markup::INLAY_HOST))
    }
}

/// The card BLOCKS a diff operation calls for: the host's hard-line
/// anchors, each with the base span its card frames — adjacent
/// fragments coalesce under the block cap. One walk, shared by the
/// sync expansion and the background_layout build.
pub(crate) fn card_blocks(
    right_text: &Text,
    base_text: &Text,
    operation: &Operation,
) -> Vec<(Range<u32>, Range<u32>)> {
    let mut view = right_text.view();
    if view.byte_count() == 0 {
        return Vec::new();
    }
    const BLOCK_CAP_BYTES: u32 = 64 * 1024;
    let mut fragments = crate::diff::fragments_at(operation, base_text, 0);
    let mut blocks: Vec<(Range<u32>, Range<u32>)> = Vec::new();
    let complete = |block: Option<(Range<u32>, Range<u32>)>,
                    blocks: &mut Vec<(Range<u32>, Range<u32>)>| {
        if let Some((lines, span)) = block {
            if span.start < span.end {
                blocks.push((lines, span));
            }
        }
    };
    let mut block: Option<(Range<u32>, Range<u32>)> = None;
    while let Some(fragment) = fragments.next() {
        let lines = hard_lines(&mut view, fragment.right.clone());
        match &mut block {
            Some((standing, base_span))
                if lines.start <= standing.end
                    && standing.end.saturating_sub(standing.start) <= BLOCK_CAP_BYTES =>
            {
                standing.end = standing.end.max(lines.end);
                if !fragment.left.is_empty() {
                    match base_span.start >= base_span.end {
                        true => *base_span = fragment.left.clone(),
                        false => base_span.end = base_span.end.max(fragment.left.end),
                    }
                }
            }
            _ => {
                complete(block.take(), &mut blocks);
                block = Some((lines, fragment.left.clone()));
            }
        }
    }
    complete(block.take(), &mut blocks);
    blocks
}

impl Document {
    pub fn expand_before_inlays(
        &mut self,
        editor: EditorId,
        base: &Document,
        diff: crate::diff::DiffId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(entry) = self.diff(diff) else {
            return;
        };
        let operation = entry.operation().clone();
        let blocks = card_blocks(&self.text, base.text(), &operation);
        if blocks.is_empty() {
            return;
        }
        let Some(markup_id) = self.before_markup_of(editor) else {
            return;
        };
        let probing = std::env::var_os("HIMARK_TRACE_DIFF").is_some();
        let started = probing.then(std::time::Instant::now);
        // Build every card off the blocks the ONE walk found, then
        // push them as a BATCH: one invalidation, one coalesced repair
        // pass — the per-card toggle road re-walked the fragments and
        // repaired the host once per card, O(cards × file).
        let cards: Vec<(Range<u32>, Inlay)> = blocks
            .into_iter()
            .filter(|(anchor, _)| {
                self.feature_markup(markup_id)
                    .map(|markup| markup.all_inlays_in(anchor.clone()).is_empty())
                    .unwrap_or(true)
            })
            .filter_map(|(anchor, base_span)| {
                let inlay =
                    self.built_before_card(editor, base, base_span, false, store, ui, theme)?;
                Some((anchor, inlay))
            })
            .collect();
        let count = cards.len();
        self.push_inlays(markup_id, cards, store, ui, theme, fx);
        if let Some(started) = started {
            eprintln!(
                "[cards] expand {count} before-cards: {:?}",
                started.elapsed()
            );
        }
    }

    /// Re-expand the editor's before-cards from the diff's CURRENT
    /// operation, IN PLACE: the standing cards are removed and the
    /// fresh set pushed — inlay surgery only, no editor teardown, so a
    /// caret in the host text survives (inlays never move text
    /// offsets). O(cards) per call; a set-reconcile that leaves
    /// untouched blocks alone is the refinement if the churn ever
    /// shows.
    pub(crate) fn refresh_before_inlays(
        &mut self,
        editor: EditorId,
        base: &Document,
        diff: crate::diff::DiffId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if let Some(markup_id) = self.editors.get(&editor).and_then(|state| state.before) {
            let standing: Vec<InlayKey> = self
                .feature_markup(markup_id)
                .map(|markup| {
                    markup
                        .all_inlays_in(0..u32::MAX)
                        .into_iter()
                        .map(|hit| InlayKey {
                            layer: MarkupLayer::Markup(markup_id),
                            key: hit.key.key,
                        })
                        .collect()
                })
                .unwrap_or_default();
            for key in standing {
                self.remove_inlay(key, store, ui, theme, fx);
            }
        }
        self.expand_before_inlays(editor, base, diff, store, ui, theme, fx);
    }

    pub(crate) fn before_markup_of(&mut self, editor: EditorId) -> Option<MarkupId> {
        if let Some(id) = self.editors.get(&editor)?.before {
            return Some(id);
        }
        let id = self.add_markup();
        let state = self.editors.get_mut(&editor)?;
        state.before = Some(id);
        state.markups.push(id);
        state.owned_markups.push(id);
        Some(id)
    }

    #[doc(hidden)]
    pub fn before_inlay_views(&self, editor: EditorId) -> Vec<(InlayKey, BeforeInlay)> {
        let Some(id) = self.editors.get(&editor).and_then(|state| state.before) else {
            return Vec::new();
        };
        self.feature_markup(id)
            .map(|markup| {
                markup
                    .all_inlays_in(0..u32::MAX)
                    .into_iter()
                    .filter_map(|hit| {
                        let card = hit.inlay.view_as::<BeforeInlay>()?;
                        Some((
                            InlayKey {
                                layer: MarkupLayer::Markup(id),
                                key: hit.key.key,
                            },
                            card.clone(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn before_inlays(&self, editor: EditorId) -> Vec<(Range<u32>, Range<u32>, String)> {
        let Some(id) = self.editors.get(&editor).and_then(|state| state.before) else {
            return Vec::new();
        };
        self.feature_markup(id)
            .map(|markup| {
                markup
                    .all_inlays_in(0..u32::MAX)
                    .into_iter()
                    .filter_map(|hit| {
                        let card = hit.inlay.view_as::<BeforeInlay>()?;
                        Some((
                            hit.range.clone(),
                            card.base_range.clone(),
                            card.shown_text(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn hard_lines(view: &mut text::text_view::TextView, range: Range<u32>) -> Range<u32> {
    let count = view.byte_count();
    if count == 0 {
        return 0..0;
    }
    let start_line = view.line_at((range.start as usize).min(count));
    let start = view.line_start_offset(start_line) as u32;
    let last = (range.end.max(range.start.saturating_add(1)) as usize - 1).min(count - 1);
    let last_line = view.line_at(last);
    let end = view.line_end_offset(last_line) as u32;
    start..end.max(start)
}

#[derive(Clone)]
pub enum BeforeCommand {
    Editor(crate::editor_view::EditorCommand),

    Rewrap(Pt),

    Tick(AnimationClock),
}

impl std::fmt::Display for BeforeCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BeforeCommand::Editor(command) => command.fmt(out),
            BeforeCommand::Rewrap(_) => out.write_str("before rewrap"),
            BeforeCommand::Tick(_) => out.write_str("before tick"),
        }
    }
}

impl BeforeCommand {
    /// Traffic the pane's machinery sends on its own — geometry
    /// upkeep, animation ticks, async pipeline results. It must never
    /// move focus (neither the host's nor the card's): only user
    /// interaction is allowed to.
    pub(crate) fn passive(&self) -> bool {
        match self {
            BeforeCommand::Rewrap(_) | BeforeCommand::Tick(_) => true,
            BeforeCommand::Editor(command) => Self::passive_editor(command),
        }
    }

    /// Whether an editor's command is its own upkeep (a repair, a
    /// reparse, a new theme) and not the user's doing.
    pub fn passive_editor(command: &crate::editor_view::EditorCommand) -> bool {
        use crate::editor_view::EditorCommand;
        matches!(
            command,
            EditorCommand::ApplyRepair(_)
                | EditorCommand::ApplyReparse(_)
                | EditorCommand::ApplyEnrichment(_)
                | EditorCommand::Retheme { .. }
                | EditorCommand::Viewport { .. }
                | EditorCommand::ViewportTop(_)
                // Focus rides CLICKS; a drag continuation or release
                // reaching a card must never move it.
                | EditorCommand::Drag { .. }
                | EditorCommand::DragEnd
        )
    }
}

#[derive(Clone)]
pub struct BeforeInlay {
    view: EditorView,

    pub base_range: Range<u32>,

    grow: Animation<f32>,
}

impl BeforeInlay {
    fn appearing(view: EditorView, base_range: Range<u32>) -> Self {
        let mut grow = Animation::done(0.0, Self::MOTION);
        grow.set(1.0);
        Self {
            view,
            base_range,
            grow,
        }
    }

    /// Born fully open — the programmatic mount. No growth: the card
    /// was never closed as far as the user is concerned.
    fn settled(view: EditorView, base_range: Range<u32>) -> Self {
        Self {
            view,
            base_range,
            grow: Animation::done(1.0, Self::MOTION),
        }
    }

    const MOTION: Motion = Motion::Ease {
        duration_ms: 160.0,
        easing: Easing::EaseOut,
    };

    #[doc(hidden)]
    pub fn shown_text(&self) -> String {
        self.view
            .document
            .text()
            .view()
            .substring(self.base_range.clone())
    }

    #[doc(hidden)]
    pub fn is_appearing(&self) -> bool {
        self.grow.running()
    }

    #[doc(hidden)]
    pub fn card_width(&self) -> Pt {
        self.view.layout_width()
    }

    #[doc(hidden)]
    pub fn card_focus(&self) -> crate::editor_view::EditorFocus {
        self.view.focus()
    }

    fn card_size(&self, constraints: Constraints) -> Size {
        let width = constraints.max.width.max(Pt(60.0));
        let natural = self.view.content_height();
        Size::new(
            width,
            (natural * self.grow.value().clamp(0.0, 1.0)).max(Pt(0.5)),
        )
    }
}

impl imba::View for BeforeInlay {
    type Command = BeforeCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w imba::store::Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, BeforeCommand> {
        self.view.focus_data(store, ui).map(BeforeCommand::Editor)
    }

    fn perform(
        &mut self,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        command: BeforeCommand,
        fx: &mut imba::effect::Effects<'_, BeforeCommand>,
    ) {
        match command {
            BeforeCommand::Editor(command) => {
                if !BeforeCommand::passive_editor(&command) {
                    self.view.focus_text();
                }
                fx.scope(BeforeCommand::Editor, |fx| {
                    imba::View::perform(&mut self.view, store, ui, command, fx)
                });
            }
            BeforeCommand::Rewrap(width) => {
                let theme = crate::env::Themes::of(store);
                fx.scope(BeforeCommand::Editor, |fx| {
                    self.view
                        .document
                        .resize(self.view.editor, width, 0, store, ui, &theme, fx)
                });
            }
            BeforeCommand::Tick(now) => self.grow.advance(now),
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a imba::arena::Arena,
        store: &'a imba::store::Store,
        ui: &'a imba::ui::UiCtx,
    ) -> impl imba::layout::Layout<'a, BeforeCommand> + imba::layout::LayoutValue + 'a {
        BeforeInlayLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`BeforeInlay`] displays: its layout at the offered constraints.
struct BeforeInlayLayout<'a> {
    this: &'a BeforeInlay,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for BeforeInlayLayout<'a> {}

impl<'a> BeforeInlayLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <BeforeInlay as imba::View>::Command> + 'a {
        let BeforeInlayLayout { this, store, ui } = *self;
        use imba::thunk_ext::ThunkExt;
        let size = this.card_size(constraints);
        let appearing = this.grow.running();
        // The fragment sits FLUSH — no frame, no pads: its
        // own gutter carries the base document's numbers and
        // its columns line up with the host editor's. The
        // animated height clips the reveal.
        let want = (size.width - this.view.gutter_width).max(Pt(60.0));
        let mut container = imba::container::container(arena, size);
        let editor = imba::layout::Layout::layout(
            this.view.display(arena, store, ui),
            arena,
            Constraints {
                min: Size::new(size.width, Pt::ZERO),
                max: Size::new(size.width, Pt::MAX),
            },
        )
        .map(BeforeCommand::Editor);
        container.place(Pt::ZERO, Pt::ZERO, editor);

        let stale = !appearing && (this.view.layout_width() - want).abs() > Pt(0.5);
        container.wrap(move |inner| CardWidget {
            stale,
            want,
            animating: appearing,
            inner,
        })
    }
}

impl<'a> imba::layout::Layout<'a, <BeforeInlay as imba::View>::Command> for BeforeInlayLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <BeforeInlay as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <BeforeInlay as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

struct CardWidget<Inner> {
    stale: bool,
    want: Pt,
    animating: bool,
    inner: Inner,
}

impl<'a, Inner: imba::Widget<'a, BeforeCommand>> imba::Widget<'a, BeforeCommand>
    for CardWidget<Inner>
{
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, BeforeCommand>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &imba::arena::Arena,
        event: &imba::event::Event<'_>,
        viewport: gfx::Rect,
    ) -> imba::event::EventResult<BeforeCommand> {
        use imba::event::{Event, EventResult};
        let result = self.inner.handle_event(arena, event, viewport);
        // Pass through when something SUBSTANTIVE answered — an
        // empty answer still yields to the inlay's own clock.
        let substantive = match &result {
            EventResult::Ignored => false,
            EventResult::Handled(handled) => {
                !handled.commands.is_empty()
                    || handled.reveal.is_some()
                    || handled.pointer.is_some()
            }
        };
        if substantive {
            return result;
        }
        if self.animating {
            if let Event::AnimationClock { now } = event {
                return EventResult::command(BeforeCommand::Tick(*now));
            }
        }
        if self.stale && matches!(event, Event::Paint { .. }) {
            return EventResult::command(BeforeCommand::Rewrap(self.want));
        }
        result
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, BeforeCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}

/// The inline face's before-cards, built in the BACKGROUND_LAYOUT: the block
/// walk and every card's document, fragment and complete layout are
/// pure construction over snapshots (persistent clones), so the UI
/// thread pays only the landing's `push_inlays` — one splice, one
/// coalesced repair. This was the diff canvas's landing freeze: a
/// monster file's card set cost half a second built on the frame.
pub struct BuildBeforeCardsEffect {
    pub(crate) right_text: Text,
    pub(crate) base: Document,
    pub(crate) operation: Operation,
    pub(crate) width: Pt,
    pub(crate) seq: u64,
    pub(crate) right_revision: u64,
}

impl std::fmt::Display for BuildBeforeCardsEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("build before cards")
    }
}

impl imba::effect::Effect for BuildBeforeCardsEffect {
    type Result = crate::unified_diff::UnifiedDiffCommand;
}

pub struct BuildBeforeCardsHandler(pub std::sync::Arc<crate::env::BackgroundLayout>);

impl imba::effect::EffectHandler<BuildBeforeCardsEffect> for BuildBeforeCardsHandler {
    async fn handle(
        &self,
        effect: BuildBeforeCardsEffect,
    ) -> crate::unified_diff::UnifiedDiffCommand {
        let theme = self.0.theme();
        let cards = self.0.with_ctx(|store, ui| {
            card_blocks(&effect.right_text, effect.base.text(), &effect.operation)
                .into_iter()
                .filter_map(|(anchor, base_span)| {
                    let inlay = built_card(
                        &effect.base,
                        base_span,
                        effect.width,
                        false,
                        store,
                        ui,
                        &theme,
                    )?;
                    Some((anchor, inlay))
                })
                .collect()
        });
        crate::unified_diff::UnifiedDiffCommand::BeforeCards {
            cards,
            seq: effect.seq,
            right_revision: effect.right_revision,
        }
    }
}
