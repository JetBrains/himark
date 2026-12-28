// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::ops::Range;

use gfx::{Pt, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    container::container,
    effect::{Effect, Effects},
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    Thunk, View,
};
use operation::{op::Op, operation::Bias, operation::Operation};
use text::text::Text;

use crate::diff::FragmentKind;
use crate::editor_view::{EditorCommand, EditorView};
use crate::theme::StyleId;

const CENTER_GAP: Pt = Pt(1.0);

const MARK_FRAGMENT_CAP: usize = 512;

const MARK_SLACK_PX: Pt = Pt(1_000.0);

/// The diff VIEW's persistent state — one per face, stored in the
/// registry's `DiffView` record. `SplitDiffView`/`UnifiedDiffView` are
/// stateless per-ask facades minted from (store documents + this);
/// everything a face remembers between asks lives here. Pair-level
/// truth does NOT: the operation, its markup and the fold bans ride
/// the `Diff` entry on the target document, maintained by the edit
/// door, `apply_base_edits` and the normalize lane.
#[derive(Clone)]
pub struct DiffViewState {
    id: crate::diff::DiffId,

    /// The BASIS of the current dressing — the operation this face's
    /// painted spacers, marks and alignment were computed against.
    /// NOT the truth (that is `Diff::operation`, always exact): the
    /// basis lags until `settle` rolls it and `adopt_normalized`
    /// adopts, so mid-frame offset mapping agrees with what is
    /// painted, and adoption can compute `disagreement(basis, truth)`
    /// — the minimal region owed a re-dress.
    diff: Operation,

    seen_generation: u64,
    left_revision: u64,
    right_revision: u64,

    left_marks: crate::markup::MarkupId,
    right_marks: crate::markup::MarkupId,

    /// THE diff markup (`Diff.markup`) — read-only from the pane's
    /// side; the diff machinery maintains it.
    hunks: crate::markup::MarkupId,

    unified_layout: crate::unified_diff::DiffLayout,
    inline_editor: Option<crate::editor::EditorId>,

    /// The diff generation the inline face was last built for. The
    /// inline editor is a bounded build off the CURRENT dressing (folds
    /// + before-cards); when the normalize lane lands a new generation
    /// the split face heals in place, but the inline face — which has no
    /// alignment partner to re-fold its off-screen extent — must be
    /// rebuilt from the fresh markup (docs/no-diff-on-ui-thread). A
    /// bounded rebuild stays O(viewport); an in-place full re-layout
    /// would not.
    inline_generation: u64,

    align_pending: Option<Range<u32>>,

    /// Latched the first time the face is fully dressed. An edit
    /// makes the face momentarily UNDRESSED again (marks re-land),
    /// but a host that staged a placeholder must not bring it back —
    /// stub -> diff happens once; re-dressings heal on screen.
    ever_dressed: bool,

    #[cfg(any(test, feature = "test-support"))]
    pub ui_synced_boundaries: u64,

    pair_repair_token: Option<imba::effect::CancellationToken>,

    /// The in-flight background_layout build of the inline face's before-cards
    /// (`BuildBeforeCardsEffect`) — a relaunch cancels the stale set.
    cards_token: Option<imba::effect::CancellationToken>,

    /// The inline face's before-cards have LANDED at least once —
    /// the last leg of the dressing chain: the stub stays up until
    /// the face shows its cards, so loader → diff is one swap.
    cards_landed: bool,

    pair_seq: u64,

    marks_dirty: bool,

    marks_window: Option<Range<u32>>,
}

impl DiffViewState {
    pub(crate) fn pair_seq(&self) -> u64 {
        self.pair_seq
    }

    pub(crate) fn cards_token_mut(&mut self) -> &mut Option<imba::effect::CancellationToken> {
        &mut self.cards_token
    }

    pub fn attach(
        id: crate::diff::DiffId,
        left: &crate::document::Document,
        right: &crate::document::Document,
        left_marks: crate::markup::MarkupId,
        right_marks: crate::markup::MarkupId,
        seeded: Option<Range<u32>>,
    ) -> Option<Self> {
        let mut entry = right.diff(id)?.clone();
        // The entry's operation is kept exact against the current pair
        // by the edit door and the normalize lane; the pane adopts it
        // as-is. `apply_base_edits` rolls the base side forward when it
        // can (a real ancestor); if it cannot, the last-maintained
        // operation still stands — the pane NEVER recomputes a diff on
        // the UI thread (docs/no-diff-on-ui-thread).
        entry.apply_base_edits(left.log());
        let operation = entry.operation().clone();
        Some(Self {
            id,
            diff: operation,
            seen_generation: entry.generation(),
            left_revision: left.revision(),
            right_revision: right.revision(),
            left_marks,
            right_marks,
            hunks: entry.markup(),

            align_pending: Some(0..left.text().byte_count() as u32),
            unified_layout: crate::unified_diff::DiffLayout::Split,
            inline_editor: None,
            ever_dressed: false,
            inline_generation: entry.generation(),
            #[cfg(any(test, feature = "test-support"))]
            ui_synced_boundaries: 0,
            pair_repair_token: None,
            cards_token: None,
            pair_seq: 0,
            cards_landed: false,
            marks_dirty: seeded.is_none(),
            marks_window: seeded,
        })
    }

    pub fn unified_layout(&self) -> crate::unified_diff::DiffLayout {
        self.unified_layout
    }

    pub fn inline_editor(&self) -> Option<crate::editor::EditorId> {
        self.inline_editor
    }

    pub(crate) fn set_unified(
        &mut self,
        layout: crate::unified_diff::DiffLayout,
        inline_editor: Option<crate::editor::EditorId>,
    ) {
        self.unified_layout = layout;
        self.inline_editor = inline_editor;
    }

    /// The pane's settled view lags the store: a document moved since
    /// the last settle, or a normalize landed that the pane has not
    /// adopted. The pane's PAINT probe answers a stale frame with
    /// `Resync` — paint is the one signal every visible face receives
    /// each frame (a pushed event dies at focus-routed and virtualized
    /// containers, and misses faces realized after it fired). One
    /// Resync clears it: settle rolls the revisions forward and adopts
    /// the pending generation.
    pub fn stale(
        &self,
        left: &crate::document::Document,
        right: &crate::document::Document,
    ) -> bool {
        self.left_revision != left.revision()
            || self.right_revision != right.revision()
            || right
                .diff(self.id)
                .is_some_and(|entry| entry.generation() != self.seen_generation)
    }

    /// FULLY DRESSED: an honest (non-seed) generation adopted, its
    /// marks landed, and — on the inline face — the inline editor
    /// rebuilt from that honest markup (folds and cards included). A
    /// freshly-mounted pair is a SEED and answers false until the
    /// whole dressing chain has run; the canvas keeps a row's
    /// placeholder face up until this flips, so loader → diff is one
    /// swap.
    pub(crate) fn dressed(&self) -> bool {
        if self.seen_generation == 0 || self.marks_dirty {
            return false;
        }
        match self.unified_layout {
            crate::unified_diff::DiffLayout::Inline => {
                self.inline_generation != 0 && self.cards_landed
            }
            crate::unified_diff::DiffLayout::Split => true,
        }
    }

    /// The inline face was built for an older dressing than the pane has
    /// now adopted — it owes a refresh off the fresh markup.
    pub(crate) fn inline_stale(&self) -> bool {
        self.inline_editor.is_some() && self.inline_generation != self.seen_generation
    }

    /// The inline face still wears the whole-replace SEED — it was
    /// built before the first honest normalize landed. That first
    /// landing is the ONE transition allowed to rebuild the editor
    /// wholesale (nobody meaningfully holds a caret in a face frames
    /// old); every later adoption heals in place instead.
    pub(crate) fn inline_wears_the_seed(&self) -> bool {
        self.inline_generation == 0
    }

    /// The pane itself still carries the whole-replace SEED — no
    /// honest normalize has been adopted yet.
    pub(crate) fn wears_the_seed(&self) -> bool {
        self.seen_generation == 0
    }

    /// Record that the inline face is now built for the adopted
    /// generation (called after a build or a rebuild).
    pub(crate) fn note_inline_built(&mut self) {
        self.inline_generation = self.seen_generation;
        if self.dressed() {
            self.ever_dressed = true;
        }
    }

    /// A `BeforeCards` landing applied (an empty set counts — a
    /// pure-addition diff has no cards to wait for).
    pub(crate) fn note_cards_landed(&mut self) {
        self.cards_landed = true;
        if self.dressed() {
            self.ever_dressed = true;
        }
    }

    /// A wholesale inline rebuild awaits a fresh card set.
    pub(crate) fn reset_cards_landed(&mut self) {
        self.cards_landed = false;
    }

    /// Presentable now or at least once before — the placeholder
    /// gate for hosts: it may stand only until this flips.
    pub(crate) fn ever_dressed(&self) -> bool {
        self.ever_dressed
    }

    pub(crate) fn right_marks(&self) -> crate::markup::MarkupId {
        self.right_marks
    }

    /// THE diff markup on the target document (docs/editor/scroll-stripe.md
    /// §7) — the hunk washes the halves show; maintained by the diff
    /// machinery, never by this pane.
    pub(crate) fn hunk_markup(&self) -> crate::markup::MarkupId {
        self.hunks
    }

    #[doc(hidden)]
    pub fn right_marks_oracle(&self) -> crate::markup::MarkupId {
        self.right_marks
    }

    #[doc(hidden)]
    pub fn hunk_markup_oracle(&self) -> crate::markup::MarkupId {
        self.hunks
    }

    pub fn diff_id(&self) -> crate::diff::DiffId {
        self.id
    }

    pub fn diff(&self) -> &Operation {
        &self.diff
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn mark_markups(&self) -> (crate::markup::MarkupId, crate::markup::MarkupId) {
        (self.left_marks, self.right_marks)
    }
}

#[derive(Clone)]
pub struct SplitDiffView {
    pub left: EditorView,
    pub right: EditorView,
    pub state: DiffViewState,
}

#[derive(Clone)]
pub enum SplitDiffCommand {
    Left(EditorCommand),
    Right(EditorCommand),

    PairRepaired {
        left: crate::repair::RepairedLayout,
        right: crate::repair::RepairedLayout,

        /// The INLINE face's layout, when one is worn — a third
        /// editor on the right document. Without it the face kept
        /// STALE wrap splits past the sync budget forever (a resized
        /// canvas painted old-width rows clipped at the pane).
        inline: Option<crate::repair::RepairedLayout>,

        align: Option<Range<u32>>,

        marks: Option<MarksLanding>,

        seq: u64,
    },

    Resync,

    /// Code navigation landing INSIDE the diff: the right half takes
    /// the caret at `byte` and reveals it; a fold strip hiding that
    /// byte lifts first (a ban on the tracked diff, the chip's own
    /// Remove), so the target is on screen, never under a strip.
    GoTo {
        byte: u32,
    },
}

impl std::fmt::Display for SplitDiffCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SplitDiffCommand::Left(command) => command.fmt(out),
            SplitDiffCommand::Right(command) => command.fmt(out),
            SplitDiffCommand::PairRepaired { .. } => out.write_str("pair repaired"),
            SplitDiffCommand::Resync => out.write_str("resync"),
            SplitDiffCommand::GoTo { .. } => out.write_str("go to"),
        }
    }
}

pub(crate) type SplitDiffEffects<'a> = Effects<'a, SplitDiffCommand>;

pub(crate) mod align;
pub(crate) mod fold;

/// TEST SUPPORT: the fold strips a marks markup carries.
#[doc(hidden)]
pub fn fold_strip_ranges(
    markup: &crate::markup::Markup,
    marks: crate::markup::MarkupId,
) -> Vec<std::ops::Range<u32>> {
    fold::strip_ranges(markup, marks)
}

fn trace_diff(message: impl FnOnce() -> String) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("HIMARK_TRACE_DIFF").is_some()) {
        eprintln!("[diffsync] {}", message());
    }
}

impl SplitDiffView {
    pub fn new(left: EditorView, right: EditorView, state: DiffViewState) -> Self {
        Self { left, right, state }
    }

    fn roll_forward(&mut self) -> Option<(Option<Range<u32>>, bool)> {
        let mut rolled_any = false;
        let mut region: Option<Range<u32>> = None;
        let mut widen = |range: Range<u32>| {
            region = Some(match region.take() {
                Some(current) => current.start.min(range.start)..current.end.max(range.end),
                None => range,
            });
        };

        if self.left.document.revision() != self.state.left_revision {
            let a = self
                .left
                .document
                .log()
                .compose_since(self.state.left_revision)?;
            if let Some(span) = affected_span(&a) {
                widen(span);
            }
            self.state.diff = a.invert().splice_compose_into(&self.state.diff);
            self.state.left_revision = self.left.document.revision();
            rolled_any = true;
        }
        if self.right.document.revision() != self.state.right_revision {
            let b = self
                .right
                .document
                .log()
                .compose_since(self.state.right_revision)?;
            if let Some(span) = affected_span(&b) {
                let start = self
                    .state
                    .diff
                    .transform_offset_back(span.start, Bias::Left);
                let end = self.state.diff.transform_offset_back(span.end, Bias::Right);
                widen(start..end.max(start));
            }
            self.state.diff = self.state.diff.splice_compose(&b);
            self.state.right_revision = self.right.document.revision();
            rolled_any = true;
        }
        Some((region, rolled_any))
    }

    fn settle(&mut self, left_hint: Option<Range<u32>>, right_hint: Option<Range<u32>>) {
        let (mut region, text_moved) = match self.roll_forward() {
            Some((rolled, moved)) => (rolled, moved),
            None => {
                // roll_forward only fails in a should-never-happen
                // revision inversion; recomputing a diff here is banned
                // (docs/no-diff-on-ui-thread). Adopt the LIVE diff
                // entry instead — the edit door keeps its operation
                // exact against the current text, so it needs no
                // computation. If the entry is gone, the standing
                // `diff` is the best we have and stays.
                if let Some(entry) = self.right.document.diff(self.state.id) {
                    self.state.diff = entry.operation().clone();
                }
                self.state.left_revision = self.left.document.revision();
                self.state.right_revision = self.right.document.revision();
                self.state.marks_dirty = true;
                self.state.marks_window = None;
                self.state.align_pending = Some(0..self.left.document.text().byte_count() as u32);
                (None, false)
            }
        };
        let mut widen = |range: Range<u32>| {
            region = Some(match region.take() {
                Some(current) => current.start.min(range.start)..current.end.max(range.end),
                None => range,
            });
        };

        if let Some(hint) = left_hint {
            widen(hint);
        }
        if let Some(hint) = right_hint {
            let start = self
                .state
                .diff
                .transform_offset_back(hint.start, Bias::Left);
            let end = self.state.diff.transform_offset_back(hint.end, Bias::Right);
            widen(start..end.max(start));
        }

        if let Some(region) = region {
            const UI_BAND_CAP: u32 = 256 * 1024;
            if region.end.saturating_sub(region.start) > UI_BAND_CAP {
                trace_diff(|| format!("settle defers oversized {region:?}"));
                self.sync_visible_owe_rest(region);
            } else {
                trace_diff(|| format!("settle syncs {region:?}"));
                self.sync_region(region);
            }
        }

        if text_moved {
            self.state.marks_dirty = true;
        }

        self.adopt_normalized();
    }

    fn adopt_normalized(&mut self) {
        let id = self.state.id;
        if !self
            .right
            .document
            .apply_diff_base_edits(id, self.left.document.log())
        {
            return;
        }
        let Some(entry) = self.right.document.diff(id) else {
            return;
        };
        if entry.generation() == self.state.seen_generation {
            return;
        }
        let generation = entry.generation();
        let fresh = entry.operation().clone();
        let owed = align::disagreement(&self.state.diff, &fresh);
        trace_diff(|| format!("adopt generation {generation} disagreement={owed:?}"));
        self.state.diff = fresh;
        self.state.left_revision = self.left.document.revision();
        self.state.right_revision = self.right.document.revision();
        self.state.seen_generation = generation;
        self.state.marks_dirty = true;
        if let Some(owed) = owed {
            self.sync_visible_owe_rest(owed);
        }
    }

    fn viewport_bytes_left(&self) -> Option<Range<u32>> {
        let viewport = self.left.document.viewport(self.left.editor)?;
        let layout = &self.left.document.editors.get(&self.left.editor)?.layout;
        let start = layout.byte_at_y((viewport.start - MARK_SLACK_PX).max(Pt::ZERO));
        let end = layout.byte_at_y(viewport.end + MARK_SLACK_PX);

        Some(start..end.saturating_add(4 * 1024))
    }

    fn viewport_bytes_right(&self) -> Option<Range<u32>> {
        let viewport = self.right.document.viewport(self.right.editor)?;
        let layout = &self.right.document.editors.get(&self.right.editor)?.layout;
        let start = layout.byte_at_y((viewport.start - MARK_SLACK_PX).max(Pt::ZERO));
        let end = layout
            .byte_at_y(viewport.end + MARK_SLACK_PX)
            .saturating_add(4 * 1024);
        let start = self.state.diff.transform_offset_back(start, Bias::Left);
        let end = self.state.diff.transform_offset_back(end, Bias::Right);
        Some(start..end.max(start))
    }

    fn widen_align_pending(&mut self, range: Range<u32>) {
        if range.start >= range.end {
            return;
        }
        self.state.align_pending = Some(match self.state.align_pending.take() {
            Some(current) => current.start.min(range.start)..current.end.max(range.end),
            None => range,
        });
    }

    fn capture_pair_repair(&mut self) -> RepairDiffEffect {
        let capture = |document: &crate::document::Document, editor: crate::editor::EditorId| {
            let state = &document.editors[&editor];
            match crate::repair::RepairEffect::collect(document, std::iter::once((&editor, state)))
            {
                Some(effect) => PairSide::Repair(effect),
                None => PairSide::Layout(crate::repair::RepairedLayout {
                    editor,
                    revision: document.revision(),
                    markup_generation: document.markup_generation(),
                    width: state.layout.layout_width(),
                    layout: state.layout.clone(),
                }),
            }
        };
        let side = |view: &EditorView| capture(&view.document, view.editor);
        // The INLINE face is a THIRD editor on the right document —
        // the one the canvas actually shows. It repairs on the pair
        // lane with its halves, or its wrap splits go stale.
        let inline = self
            .state
            .inline_editor()
            .filter(|editor| *editor != self.right.editor)
            .map(|editor| capture(&self.right.document, editor));

        let widths_match = self.widths_match();
        let align = match widths_match {
            true => self.state.align_pending.take(),
            false => None,
        };
        let window = self.marks_window_now();
        trace_diff(|| {
            let width = |view: &EditorView| {
                view.document
                    .document_layout(view.editor)
                    .map_or(Pt::ZERO, |layout| layout.layout_width())
            };
            format!(
                "capture widths={:.1}/{:.1} marks_dirty={} window={window:?} standing={:?}",
                width(&self.left),
                width(&self.right),
                self.state.marks_dirty,
                self.state.marks_window
            )
        });
        let marks = (widths_match
            && (self.state.marks_dirty || self.state.marks_window.as_ref() != Some(&window)))
        .then(|| MarksJob {
            left_text: self.left.document.text().clone(),
            left_current: self
                .left
                .document
                .feature_markup(self.state.left_marks)
                .cloned(),
            right_current: self
                .right
                .document
                .feature_markup(self.state.right_marks)
                .cloned(),
            fold_bans: self
                .right
                .document
                .diff(self.state.id)
                .map(|entry| entry.fold_bans().clone())
                .unwrap_or_else(crate::diff::FoldBans::new),
            window,
        });
        RepairDiffEffect {
            left: side(&self.left),
            right: side(&self.right),
            inline,
            diff: self.state.diff.clone(),
            align,
            marks,
            seq: self.state.pair_seq,
        }
    }

    pub(crate) fn pair_lane(&mut self, fx: &mut SplitDiffEffects<'_>) {
        let pending = |view: &EditorView| {
            view.document
                .document_layout(view.editor)
                .is_some_and(|layout| layout.repair_pending().is_some())
        };
        let inline_pending = self.state.inline_editor().is_some_and(|editor| {
            self.right
                .document
                .document_layout(editor)
                .is_some_and(|layout| layout.repair_pending().is_some())
        });
        let window = self.marks_window_now();
        let marks_owed =
            self.state.marks_dirty || self.state.marks_window.as_ref() != Some(&window);

        let widths_match = self.widths_match();
        if pending(&self.left)
            || pending(&self.right)
            || inline_pending
            || (widths_match && (self.state.align_pending.is_some() || marks_owed))
        {
            let capture = self.capture_pair_repair();
            fx.relaunch(&mut self.state.pair_repair_token, capture);
        }
    }

    fn widths_match(&self) -> bool {
        let width = |view: &EditorView| {
            view.document
                .document_layout(view.editor)
                .map_or(Pt::ZERO, |layout| layout.layout_width())
        };
        (width(&self.left) - width(&self.right)).abs() <= Pt(0.5)
    }

    fn sync_visible_owe_rest(&mut self, owed: Range<u32>) {
        const UI_OWE_SYNC_CAP: u32 = 256 * 1024;
        if owed.start >= owed.end {
            return;
        }
        let window = match (self.viewport_bytes_left(), self.viewport_bytes_right()) {
            (Some(left), Some(right)) => Some(left.start.min(right.start)..left.end.max(right.end)),
            (window, None) | (None, window) => window,
        };
        trace_diff(|| format!("owe_rest owed={owed:?} window={window:?}"));
        let visible = match window {
            Some(window) => owed.start.max(window.start)..owed.end.min(window.end),

            None => owed.clone(),
        };
        let visible = visible.start
            ..visible
                .end
                .min(visible.start.saturating_add(UI_OWE_SYNC_CAP));
        if visible.start < visible.end {
            self.sync_region(visible);
        }
        self.widen_align_pending(owed);
    }

    pub(crate) fn right_len(&self) -> u32 {
        self.right
            .document
            .text()
            .view()
            .byte_count()
            .min(u32::MAX as usize) as u32
    }

    /// The fold strip hiding `byte` on the right, if any: the right
    /// marks carry the pair's strips (the left side's are silent
    /// spacers), so any strip there covering the byte is a fold.
    pub(crate) fn fold_strip_at(&self, byte: u32) -> Option<crate::markup::InlayKey> {
        self.right
            .document
            .feature_markup(self.state.right_marks)
            .and_then(|markup| {
                markup
                    .inlays_in(
                        byte..byte.saturating_add(1),
                        crate::markup::MarkupLayer::Markup(self.state.right_marks),
                    )
                    .find(|inlay| {
                        inlay.range.start <= byte
                            && byte < inlay.range.end
                            && inlay.inlay.view_as::<fold::FoldStrip>().is_some()
                    })
                    .map(|inlay| inlay.key)
            })
    }

    pub(crate) fn adjust_fold(
        &mut self,
        key: crate::markup::InlayKey,
        command: fold::FoldCommand,
        store: &Store,
        ui: &UiCtx,
        fx: &mut SplitDiffEffects<'_>,
    ) {
        let strip = key.key;
        let left_key = crate::markup::InlayKey {
            layer: crate::markup::MarkupLayer::Markup(self.state.left_marks),
            key: strip,
        };
        let right_key = crate::markup::InlayKey {
            layer: crate::markup::MarkupLayer::Markup(self.state.right_marks),
            key: strip,
        };
        let Some((left_range, _)) = self
            .left
            .document
            .feature_markup(self.state.left_marks)
            .and_then(|markup| markup.inlay_interval(strip))
        else {
            return;
        };
        let theme = crate::env::Themes::of(store);

        if matches!(command, fold::FoldCommand::Remove) {
            // The reveal persists as a BAN on the tracked diff, not as
            // a missing strip: every later derivation subtracts it, so
            // the fold stays open however often the diff re-dresses.
            self.right
                .document
                .ban_fold(self.state.id, left_range.clone(), 0..0);
            let left = &mut self.left;
            Self::half_scope(fx, SplitDiffCommand::Left, |fx| {
                left.document.remove_inlay(left_key, store, ui, &theme, fx)
            });
            let right = &mut self.right;
            Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                right
                    .document
                    .remove_inlay(right_key, store, ui, &theme, fx)
            });
            self.settle_after(Some(left_range), None);
            return self.pair_lane(fx);
        }

        let Some(spec) = fold::derive_folds(
            &self.state.diff,
            self.left.document.text(),
            left_range.clone(),
            fold::FOLD_CONTEXT,
        )
        .into_iter()
        .find(|spec| spec.left.start < left_range.end && left_range.start < spec.left.end) else {
            return;
        };

        let mut scan = fold::LineScan::new(self.left.document.text());
        let len = self
            .left
            .document
            .text()
            .view()
            .byte_count()
            .min(u32::MAX as usize) as u32;
        let mut start = left_range.start;
        let mut end = left_range.end;
        match command {
            fold::FoldCommand::RevealTop => {
                for _ in 0..fold::FOLD_STEP {
                    match scan.next_line_start(start, end) {
                        Some(next) => start = next,
                        None => {
                            start = end;
                            break;
                        }
                    }
                }
            }
            fold::FoldCommand::HideTop => {
                for _ in 0..fold::FOLD_STEP {
                    match scan.previous_line_start(start) {
                        Some(previous) if previous >= spec.left.start => start = previous,
                        _ => break,
                    }
                }
            }
            fold::FoldCommand::RevealBottom => {
                for _ in 0..fold::FOLD_STEP {
                    match scan.previous_line_start(end) {
                        Some(previous) if previous > start => end = previous,
                        _ => {
                            end = start;
                            break;
                        }
                    }
                }
            }
            fold::FoldCommand::HideBottom => {
                for _ in 0..fold::FOLD_STEP {
                    match scan.next_line_start(end, spec.left.end.saturating_add(1)) {
                        Some(next) if next <= spec.left.end => end = next,
                        _ => break,
                    }
                }
                end = end.min(spec.left.end).min(len);
            }
            fold::FoldCommand::Remove => unreachable!("handled above"),
        }

        // Within this fold's maximal extent, the banned set is exactly
        // what the user has revealed — a Reveal grows it, a Hide gives
        // range back to the derivation.
        self.right
            .document
            .ban_fold(self.state.id, spec.left.clone(), start..end);

        if end > start {
            let lines = scan.count_lines(start, end);
            let place = fold::fold_place(self.left.document.text(), start, end, lines);
            let spacer = crate::markup::Inlay::new(
                crate::markup::InlayMode::Instead(crate::markup::InsteadKind::FullLine),
                fold::FoldStrip::spacer(lines),
            );
            let strip = crate::markup::Inlay::new(
                crate::markup::InlayMode::Instead(crate::markup::InsteadKind::FullLine),
                fold::FoldStrip::new(lines, place),
            )
            .over(crate::markup::INLAY_HOST);
            let offset = start - spec.left.start;
            let right_start = spec.right.start + offset;
            let right_range = right_start..right_start + (end - start);
            let left = &mut self.left;
            Self::half_scope(fx, SplitDiffCommand::Left, |fx| {
                left.document
                    .replace_inlay(left_key, start..end, spacer, store, ui, &theme, fx)
            });
            let right = &mut self.right;
            Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                right
                    .document
                    .replace_inlay(right_key, right_range, strip, store, ui, &theme, fx)
            });
        } else {
            let left = &mut self.left;
            Self::half_scope(fx, SplitDiffCommand::Left, |fx| {
                left.document.remove_inlay(left_key, store, ui, &theme, fx)
            });
            let right = &mut self.right;
            Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                right
                    .document
                    .remove_inlay(right_key, store, ui, &theme, fx)
            });
        }

        let touched = left_range.start.min(spec.left.start)..left_range.end.max(spec.left.end);
        self.settle_after(Some(touched), None);
        self.pair_lane(fx)
    }

    fn half_scope<T>(
        fx: &mut SplitDiffEffects<'_>,
        wrap: impl Fn(EditorCommand) -> SplitDiffCommand + Send + Clone + 'static,
        f: impl FnOnce(&mut Effects<'_, EditorCommand>) -> T,
    ) -> T {
        fx.scope_filtered(
            wrap,
            |effect| !effect.is::<crate::repair::RepairEffect>(),
            f,
        )
    }

    pub(crate) fn settle_after(
        &mut self,
        extra_left: Option<Range<u32>>,
        extra_right: Option<Range<u32>>,
    ) {
        let union = |a: Option<Range<u32>>, b: Option<Range<u32>>| match (a, b) {
            (Some(a), Some(b)) => Some(a.start.min(b.start)..a.end.max(b.end)),
            (a, None) | (None, a) => a,
        };
        let left_editor = self.left.editor;
        let right_editor = self.right.editor;
        let left_hint = union(extra_left, self.left.document.take_healed(left_editor));
        let right_hint = union(extra_right, self.right.document.take_healed(right_editor));
        trace_diff(|| format!("settle_after left_hint={left_hint:?} right_hint={right_hint:?}"));
        self.settle(left_hint, right_hint)
    }

    fn sync_region(&mut self, region: Range<u32>) {
        let left_editor = self.left.editor;
        let right_editor = self.right.editor;
        let Some(left_state) = self.left.document.editors.get_mut(&left_editor) else {
            #[cfg(debug_assertions)]
            eprintln!("[diff] sync skipped: left editor missing");
            return;
        };
        let left_layout = &mut left_state.layout;
        let Some(right_state) = self.right.document.editors.get_mut(&right_editor) else {
            #[cfg(debug_assertions)]
            eprintln!("[diff] sync skipped: right editor missing");
            return;
        };
        let right_layout = &mut right_state.layout;
        if (left_layout.layout_width() - right_layout.layout_width()).abs() > Pt(0.5) {
            #[cfg(debug_assertions)]
            eprintln!(
                "[diff] sync skipped: widths differ {} vs {}",
                left_layout.layout_width(),
                right_layout.layout_width()
            );
            return;
        }

        const UI_HUNT_LIMIT: usize = 32;
        let mut visits = 0u64;
        let leftover = align::sync_spacers(
            left_layout,
            right_layout,
            &self.state.diff,
            region.clone(),
            UI_HUNT_LIMIT,
            &mut visits,
        );
        #[cfg(any(test, feature = "test-support"))]
        {
            self.state.ui_synced_boundaries += visits;
        }
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = visits;
        trace_diff(|| format!("sync_region {region:?} leftover={leftover:?}"));
        if let Some(leftover) = leftover {
            self.widen_align_pending(leftover);
        }
    }

    fn marks_window_now(&self) -> Range<u32> {
        let exact = match (self.viewport_bytes_left(), self.viewport_bytes_right()) {
            (Some(a), Some(b)) => a.start.min(b.start)..a.end.max(b.end),
            (Some(a), None) | (None, Some(a)) => a,

            (None, None) => self.state.marks_window.clone().unwrap_or(0..64 * 1024),
        };
        const BLOCK: u32 = 4 * 1024;
        (exact.start / BLOCK * BLOCK)..exact.end.div_ceil(BLOCK).saturating_mul(BLOCK)
    }
}

fn derive_wash_markups(
    diff: &Operation,
    left_text: &Text,
    window: &Range<u32>,
) -> (crate::markup::Markup, crate::markup::Markup) {
    let mut left_markup = crate::markup::Markup::new();
    let mut right_markup = crate::markup::Markup::new();

    // The RIGHT half's line washes are THE diff markup's now
    // (docs/editor/scroll-stripe.md §7 — maintained by the diff machinery,
    // whole-document); this pane derives only what stays its own:
    // the base side's washes and the windowed word tints.
    for fragment in crate::diff::fragments_at(diff, left_text, window.start).take(MARK_FRAGMENT_CAP)
    {
        if fragment.left.start > window.end {
            break;
        }
        match fragment.kind {
            FragmentKind::Added => {}
            FragmentKind::Deleted => {
                left_markup.push_styled(
                    fragment.left.clone(),
                    StyleId::DiffDeleted,
                    crate::markup::StyleWeight::OVERLAY,
                );
            }
            FragmentKind::Modified => {
                left_markup.push_styled(
                    fragment.left.clone(),
                    StyleId::DiffDeleted,
                    crate::markup::StyleWeight::OVERLAY,
                );
                for (left, right) in &fragment.words {
                    if left.start < left.end {
                        left_markup.push_styled(
                            left.clone(),
                            StyleId::DiffDeletedWord,
                            crate::markup::StyleWeight::OVERLAY,
                        );
                    }
                    if right.start < right.end {
                        right_markup.push_styled(
                            right.clone(),
                            StyleId::DiffAddedWord,
                            crate::markup::StyleWeight::OVERLAY,
                        );
                    }
                }
            }
        }
    }
    (left_markup, right_markup)
}

fn mint_fold_strips(
    diff: &Operation,
    left_text: &Text,
    left_markup: &mut crate::markup::Markup,
    right_markup: &mut crate::markup::Markup,
    bans: &crate::diff::FoldBans,
) {
    if !fold::FOLDS_ENABLED {
        return;
    }
    let len = left_text.byte_count().min(u32::MAX as usize) as u32;
    let specs = fold::derive_folds(diff, left_text, 0..len, fold::FOLD_CONTEXT);
    let mut scan = fold::LineScan::new(left_text);
    let mut minted = 0u32;
    for spec in &specs {
        // The user's reveals are negative space: the derived fold is
        // clipped by every ban, and each surviving piece must still be
        // line-whole and worth a strip on its own.
        for piece in fold::subtract_bans(&spec.left, bans) {
            let start = match scan.line_start_at_or_after(piece.start, len) {
                Some(byte) if byte < piece.end => byte,
                _ => continue,
            };
            let end = match scan.line_end_at_or_before(piece.end, len) {
                Some(byte) if byte > start => byte,
                _ => continue,
            };
            let lines = scan.count_lines(start, end);
            if lines < fold::FOLD_MIN_LINES {
                continue;
            }
            let key = crate::markup::IntervalId(u32::MAX - minted);
            minted += 1;
            let offset = start - spec.left.start;
            let right_start = spec.right.start + offset;
            // The left pane carries a silent spacer for aligned heights;
            // the right pane's strip is the shared, interactive face,
            // projected onto the pane-wide (split-wide) overlay host.
            let place = fold::fold_place(left_text, start, end, lines);
            let spacer = crate::markup::Inlay::new(
                crate::markup::InlayMode::Instead(crate::markup::InsteadKind::FullLine),
                fold::FoldStrip::spacer(lines),
            );
            let strip = crate::markup::Inlay::new(
                crate::markup::InlayMode::Instead(crate::markup::InsteadKind::FullLine),
                fold::FoldStrip::new(lines, place),
            )
            .over(crate::markup::INLAY_HOST);
            left_markup.replace_inlay(key, start..end, spacer);
            right_markup.replace_inlay(key, right_start..right_start + (end - start), strip);
        }
    }
}

#[derive(Clone)]
pub struct PreparedMarks {
    pub left: crate::markup::Markup,
    pub right: crate::markup::Markup,

    pub window: Range<u32>,
}

pub fn prepare_marks(diff: &Operation, left_text: &Text) -> PreparedMarks {
    let len = left_text.byte_count().min(u32::MAX as usize) as u32;
    const BLOCK: u32 = 4 * 1024;
    let window = 0..len.div_ceil(BLOCK).saturating_mul(BLOCK);
    let (mut left, mut right) = derive_wash_markups(diff, left_text, &window);
    mint_fold_strips(
        diff,
        left_text,
        &mut left,
        &mut right,
        &crate::diff::FoldBans::new(),
    );
    PreparedMarks {
        left,
        right,
        window,
    }
}

impl View for SplitDiffView {
    type Command = SplitDiffCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w imba::store::Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, SplitDiffCommand> {
        if self.left.focus() != crate::editor_view::EditorFocus::None {
            self.left.focus_data(store, ui).map(SplitDiffCommand::Left)
        } else if self.right.focus() != crate::editor_view::EditorFocus::None {
            self.right
                .focus_data(store, ui)
                .map(SplitDiffCommand::Right)
        } else {
            imba::focus::FocusData::default()
        }
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: SplitDiffCommand,
        fx: &mut SplitDiffEffects<'_>,
    ) {
        let theme = crate::env::Themes::of(store);
        match command {
            SplitDiffCommand::Left(command) => {
                if let EditorCommand::Inlay { key, command } = &command {
                    if let Some(fold_command) = command.downcast_ref::<fold::FoldCommand>() {
                        return self.adjust_fold(*key, *fold_command, store, ui, fx);
                    }
                }

                if matches!(command, EditorCommand::Click { .. }) {
                    self.right.blur();
                }
                let left = &mut self.left;
                Self::half_scope(fx, SplitDiffCommand::Left, |fx| {
                    left.perform(store, ui, command, fx)
                });

                self.settle_after(None, None);
                self.pair_lane(fx)
            }
            SplitDiffCommand::GoTo { byte } => {
                let byte = byte.min(self.right_len());
                if let Some(key) = self.fold_strip_at(byte) {
                    self.adjust_fold(key, fold::FoldCommand::Remove, store, ui, fx);
                }
                self.left.blur();
                let right = &mut self.right;
                Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                    right.set_caret(byte);
                    right.focus_text();
                    right
                        .document
                        .reveal_at_instant(right.editor, byte, store, ui, &theme, fx);
                });
                self.settle_after(None, None);
                self.pair_lane(fx)
            }
            SplitDiffCommand::Right(command) => {
                if let EditorCommand::Inlay { key, command } = &command {
                    if let Some(fold_command) = command.downcast_ref::<fold::FoldCommand>() {
                        return self.adjust_fold(*key, *fold_command, store, ui, fx);
                    }
                }
                if matches!(command, EditorCommand::Click { .. }) {
                    self.left.blur();
                }
                let right = &mut self.right;
                Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                    right.perform(store, ui, command, fx)
                });
                self.settle_after(None, None);
                self.pair_lane(fx)
            }
            SplitDiffCommand::PairRepaired {
                left,
                right,
                inline,
                align,
                marks,
                seq,
            } => {
                let landable = seq == self.state.pair_seq
                    && self.left.document.repair_landable(&left, &theme)
                    && self.right.document.repair_landable(&right, &theme);
                trace_diff(|| {
                    format!(
                        "pair landing seq={seq}/{} landable={landable} marks={}",
                        self.state.pair_seq,
                        marks.is_some()
                    )
                });
                match landable {
                    true => {
                        self.state.pair_seq += 1;
                        let mut moved = self.left.document.apply_repair_anchored(left, &theme)
                            | self.right.document.apply_repair_anchored(right, &theme);
                        // The inline face lands on its own check: a
                        // stale capture re-pends and the pair_lane
                        // below re-asks.
                        if let Some(inline) = inline {
                            if self.right.document.repair_landable(&inline, &theme) {
                                moved |= self.right.document.apply_repair_anchored(inline, &theme);
                            }
                        }
                        if moved {
                            fx.settle();
                        }

                        if let Some(fold) = self.left.document.take_swap_fold(self.left.editor) {
                            self.widen_align_pending(fold);
                        }
                        if let Some(fold) = self.right.document.take_swap_fold(self.right.editor) {
                            let start = self
                                .state
                                .diff
                                .transform_offset_back(fold.start, Bias::Left);
                            let end = self.state.diff.transform_offset_back(fold.end, Bias::Right);
                            self.widen_align_pending(start..end.max(start));
                        }

                        if let Some(marks) = marks {
                            let left_marks = self.state.left_marks;
                            let left = &mut self.left;
                            Self::half_scope(fx, SplitDiffCommand::Left, |fx| {
                                left.document.replace_markup(
                                    left_marks,
                                    marks.left_markup,
                                    &marks.left_changed,
                                    store,
                                    ui,
                                    &theme,
                                    fx,
                                )
                            });
                            let right_marks = self.state.right_marks;
                            let right = &mut self.right;
                            Self::half_scope(fx, SplitDiffCommand::Right, |fx| {
                                right.document.replace_markup(
                                    right_marks,
                                    marks.right_markup,
                                    &marks.right_changed,
                                    store,
                                    ui,
                                    &theme,
                                    fx,
                                )
                            });
                            self.state.marks_window = Some(marks.window);
                            self.state.marks_dirty = false;
                            if self.state.dressed() {
                                self.state.ever_dressed = true;
                            }
                        }

                        let left_editor = self.left.editor;
                        let right_editor = self.right.editor;
                        if let Some(healed) = self.left.document.take_healed(left_editor) {
                            self.sync_visible_owe_rest(healed);
                        }
                        if let Some(healed) = self.right.document.take_healed(right_editor) {
                            let start = self
                                .state
                                .diff
                                .transform_offset_back(healed.start, Bias::Left);
                            let end = self
                                .state
                                .diff
                                .transform_offset_back(healed.end, Bias::Right);
                            self.sync_visible_owe_rest(start..end.max(start));
                        }
                    }
                    false => {
                        if let Some(owed) = align {
                            self.widen_align_pending(owed);
                        }
                        if marks.is_some() {
                            self.state.marks_dirty = true;
                        }
                    }
                }
                self.settle_after(None, None);
                self.pair_lane(fx)
            }
            SplitDiffCommand::Resync => {
                let probing = std::env::var_os("HIMARK_TRACE_DIFF").is_some();
                let started = probing.then(std::time::Instant::now);
                self.settle_after(None, None);
                if let Some(started) = started.filter(|started| started.elapsed().as_millis() >= 1)
                {
                    eprintln!("[resync] settle_after: {:?}", started.elapsed());
                }
                let started = probing.then(std::time::Instant::now);
                self.pair_lane(fx);
                if let Some(started) = started.filter(|started| started.elapsed().as_millis() >= 1)
                {
                    eprintln!("[resync] pair_lane: {:?}", started.elapsed());
                }
            }
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        SplitDiffViewLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`SplitDiffView`] displays: its layout at the offered constraints.
struct SplitDiffViewLayout<'a> {
    this: &'a SplitDiffView,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for SplitDiffViewLayout<'a> {}

impl<'a> SplitDiffViewLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <SplitDiffView as imba::View>::Command> + 'a {
        let SplitDiffViewLayout { this, store, ui } = *self;
        let width = constraints.max.width;
        let half = ((width - CENTER_GAP) * 0.5).max(Pt(0.5));
        let half_constraints = Constraints {
            min: Size::new(half, Pt::ZERO),
            max: Size::new(half, Pt::MAX),
        };
        let left = imba::layout::Layout::layout(
            this.left.display(arena, store, ui),
            arena,
            half_constraints,
        )
        .map(SplitDiffCommand::Left);
        let right = imba::layout::Layout::layout(
            this.right.display(arena, store, ui),
            arena,
            half_constraints,
        )
        .map(SplitDiffCommand::Right);
        let height = left.size().height.max(right.size().height);
        let divider = crate::env::Themes::of(store)
            .part(crate::theme::WindowChrome::KEY)
            .divider
            .0;
        let mut pair = container(arena, Size::new(width, height));
        pair.place(Pt::ZERO, Pt::ZERO, left);
        pair.place(half + CENTER_GAP, Pt::ZERO, right);

        let pair = pair.wrap_realized(move |pair| PairChain { pair });

        pair.paint_above(move |_arena, canvas, grid, rect| {
            let mut paint = gfx::Paint::default();
            paint.set_color(divider);
            canvas.draw_rect(
                grid.rect(gfx::Rect::from_xywh(
                    rect.left + half + CENTER_GAP * 0.5 - Pt(0.25),
                    rect.top,
                    Pt(0.5),
                    rect.height(),
                )),
                &paint,
            );
        })
        // The pair hosts the projected inlays ONCE, above both
        // panes: the right pane's fold strip lands here and spans
        // the whole split, gutters included.
        .overlay_host(crate::markup::INLAY_HOST)
    }
}

impl<'a> imba::layout::Layout<'a, <SplitDiffView as imba::View>::Command>
    for SplitDiffViewLayout<'a>
{
    type Thunk = imba::ThunkBox<'a, <SplitDiffView as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <SplitDiffView as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

struct PairChain<'a> {
    pair: imba::container::RealizedContainer<'a, SplitDiffCommand>,
}

impl<'a> imba::Widget<'a, SplitDiffCommand> for PairChain<'a> {
    fn size(&self) -> Size {
        imba::Widget::size(&self.pair)
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &imba::event::Event<'_>,
        viewport: gfx::Rect,
    ) -> imba::event::EventResult<SplitDiffCommand> {
        self.pair.handle_event(arena, event, viewport)
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, SplitDiffCommand>> {
        self.pair.overlays()
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, SplitDiffCommand>
    where
        'a: 'w,
    {
        self.pair.layout_data(target)
    }
}

struct MarksJob {
    window: Range<u32>,
    left_text: Text,

    left_current: Option<crate::markup::Markup>,
    right_current: Option<crate::markup::Markup>,

    fold_bans: crate::diff::FoldBans,
}

#[derive(Clone)]
pub struct MarksLanding {
    window: Range<u32>,
    left_markup: crate::markup::Markup,
    right_markup: crate::markup::Markup,
    left_changed: Vec<Range<u32>>,
    right_changed: Vec<Range<u32>>,
}

enum PairSide {
    Repair(crate::repair::RepairEffect),
    Layout(crate::repair::RepairedLayout),
}

pub struct RepairDiffEffect {
    left: PairSide,
    right: PairSide,
    /// The inline face's capture (a third editor on the right
    /// document), when the pair wears one.
    inline: Option<PairSide>,
    diff: Operation,

    align: Option<Range<u32>>,

    marks: Option<MarksJob>,

    seq: u64,
}

pub struct RepairDiffHandler(pub std::sync::Arc<crate::env::BackgroundLayout>);

impl imba::effect::EffectHandler<RepairDiffEffect> for RepairDiffHandler {
    async fn handle(&self, effect: RepairDiffEffect) -> SplitDiffCommand {
        let repairs = crate::repair::RepairHandler(std::sync::Arc::clone(&self.0));
        let resolve = |side: PairSide| match side {
            PairSide::Repair(inner) => repairs
                .repairs(inner)
                .pop()
                .expect("the capture holds exactly one editor"),
            PairSide::Layout(layout) => layout,
        };
        let mut left = resolve(effect.left);
        let mut right = resolve(effect.right);
        let inline = effect.inline.map(|side| {
            let mut repaired = resolve(side);
            // The face carries no spacers — alignment is the halves'
            // concern; only the wrap heals here.
            let _ = repaired.layout.take_stale_for_swap();
            repaired
        });

        let mut region: Option<Range<u32>> = None;
        let mut widen = |range: Range<u32>| {
            if range.start >= range.end {
                return;
            }
            region = Some(match region.take() {
                Some(current) => current.start.min(range.start)..current.end.max(range.end),
                None => range,
            });
        };
        if let Some(owed) = effect.align.clone() {
            widen(owed);
        }
        if let Some(rebuilt) = left.layout.take_healed() {
            widen(rebuilt);
        }
        if let Some(rebuilt) = right.layout.take_healed() {
            let start = effect.diff.transform_offset_back(rebuilt.start, Bias::Left);
            let end = effect.diff.transform_offset_back(rebuilt.end, Bias::Right);
            widen(start..end.max(start));
        }
        if let Some(region) = region {
            let _ = align::sync_spacers(
                &mut left.layout,
                &mut right.layout,
                &effect.diff,
                region,
                usize::MAX,
                &mut 0,
            );
        }

        let _ = left.layout.take_stale_for_swap();
        let _ = right.layout.take_stale_for_swap();
        let marks = effect.marks.map(|job| {
            let (mut left_markup, mut right_markup) =
                derive_wash_markups(&effect.diff, &job.left_text, &job.window);
            // Every landing re-derives the folds with the washes — the
            // dressing follows the diff, so a strip can never keep
            // covering a run an edit (a keystroke, an agent's reload)
            // just changed. The user's reveals persist as BANS the
            // derivation subtracts, not as pinned strips.
            mint_fold_strips(
                &effect.diff,
                &job.left_text,
                &mut left_markup,
                &mut right_markup,
                &job.fold_bans,
            );
            trace_diff(|| {
                format!(
                    "marks derived window={:?} bans={} left={} right={} changed=({},{})",
                    job.window,
                    job.fold_bans.len(),
                    left_markup
                        .query(0..u32::MAX, intervals::Order::Ascending)
                        .count(),
                    right_markup
                        .query(0..u32::MAX, intervals::Order::Ascending)
                        .count(),
                    crate::markup::set_diff(job.left_current.as_ref(), &left_markup).len(),
                    crate::markup::set_diff(job.right_current.as_ref(), &right_markup).len(),
                )
            });
            MarksLanding {
                left_changed: crate::markup::set_diff(job.left_current.as_ref(), &left_markup),
                right_changed: crate::markup::set_diff(job.right_current.as_ref(), &right_markup),
                window: job.window,
                left_markup,
                right_markup,
            }
        });
        SplitDiffCommand::PairRepaired {
            left,
            right,
            inline,
            align: effect.align,
            marks,
            seq: effect.seq,
        }
    }
}

impl std::fmt::Display for RepairDiffEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "repair diff pair seq {}", self.seq)
    }
}

impl Effect for RepairDiffEffect {
    type Result = SplitDiffCommand;
}

fn affected_span(operation: &Operation) -> Option<Range<u32>> {
    let mut at = 0u32;
    let mut start = None;
    let mut end = 0u32;
    for op in operation.iter() {
        match op {
            Op::Retain(len) => at += len,
            other => {
                let len = other.old_len();
                start.get_or_insert(at);
                end = at + len;
                at += len;
            }
        }
    }
    start.map(|start| start..end.max(start))
}

#[cfg(test)]
mod tests;
