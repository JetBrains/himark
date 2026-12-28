// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::Pt;
use imba::store::Store;
use operation::{op::Op, operation::Operation};
use text::text::Text;

use crate::edit_log::EditLog;
use crate::editor::{Editor, EditorEffects, EditorId, EditorPlaceholder};
use crate::editor_view::{EditorCommand, EditorFocus, Motion};
use crate::repair::{RepairEffect, RepairedLayout};
use crate::reparse::ReparseEffect;
use crate::reparse::{ReparseOutcome, ReparseWork, SyntaxLanguages, SyntaxSite};

use crate::markup::{
    Inlay, InlayCommand, InlayKey, InlayMode, Markup, MarkupId, MarkupLayer, Syntax, SyntaxId,
};

use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FragmentSetId(u64);

impl FragmentSetId {
    fn mint() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FragmentKey {
    pub(crate) set: FragmentSetId,
    pub(crate) key: crate::markup::IntervalId,
}

pub enum EditorBuild {
    Complete,
    Bounded,
    Prebuilt(crate::document_layout::DocumentLayout),
}

pub(crate) const NOWRAP_LAYOUT_WIDTH: Pt = Pt(1_000_000.0);

#[derive(Clone)]
pub struct Document {
    pub(crate) text: Text,

    parsed_revision: u64,

    pub(crate) syntax: Option<Syntax>,

    log: EditLog,

    undo: crate::undo::UndoHistory,

    markup_generation: u64,
    markup_changes: rpds::QueueSync<MarkupChange>,

    /// Bumped by every FLAGGED-entry lifecycle event (the flag set, a
    /// flagged entry's replace/remove, a pick joining) — the stripe
    /// sweep's whole input from the markup side (docs/editor/scroll-stripe.md).
    scroll_stripe_generation: u64,

    /// One entry per feature layer on this document (diagnostics, a
    /// diff wash, an editor's own overlay) — few, so a plain map
    /// behind an `Arc`, like `fragments`.
    markups: std::sync::Arc<std::collections::HashMap<MarkupId, Markup>>,

    /// One entry per windowed editor onto this document (a fence
    /// embed, a before-card, a completion's cover) — a handful, so a
    /// plain map behind an `Arc`: a document clone shares it, a write
    /// copies the few entries.
    fragments: std::sync::Arc<
        std::collections::HashMap<
            FragmentSetId,
            intervals::Intervals<crate::markup::IntervalId, ()>,
        >,
    >,
    /// The next key a fragment mints from: one counter for every set,
    /// so adding a fragment never scans the set for a free key.
    next_fragment_key: u32,

    diffs: rpds::HashTrieMapSync<crate::diff::DiffId, crate::diff::Diff>,

    pub(crate) editors: rpds::HashTrieMapSync<EditorId, Editor>,

    repair_token: Option<imba::effect::CancellationToken>,

    reparse_token: Option<imba::effect::CancellationToken>,

    enrich_base: Option<crate::location::ResourceLocation>,

    enrich: rpds::HashTrieMapSync<EnrichKey, EnrichSlot>,

    token: DocumentToken,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct EnrichKey {
    enricher: crate::enrich::EnricherId,
    editor: Option<EditorId>,
}

#[derive(Clone)]
struct EnrichSlot {
    markup: MarkupId,
    token: Option<imba::effect::CancellationToken>,

    launched: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct DocumentToken(u64);

#[derive(Debug)]
struct MarkupChange {
    generation: u64,
    ranges: Option<Vec<Range<u32>>>,
}

const MARKUP_CHANGE_LOG: usize = 64;
const MARKUP_CHANGE_RANGES: usize = 256;

impl DocumentToken {
    fn fresh() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static BORN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Document {
    pub fn new(text: Text, markup: Markup) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        BORN.with(|born| born.set(born.get() + 1));
        let mut markups = std::collections::HashMap::new();
        if !markup.is_empty() {
            let mut markup = markup;
            markup.set_scope(crate::markup::MarkupScope::Document);
            markups.insert(MarkupId::mint(), markup);
        }
        let markups = std::sync::Arc::new(markups);
        Self {
            text,
            parsed_revision: 0,
            syntax: None,
            log: EditLog::new(),
            undo: crate::undo::UndoHistory::default(),
            markup_generation: 0,
            markup_changes: rpds::QueueSync::new_sync(),
            scroll_stripe_generation: 0,
            markups,
            fragments: Default::default(),
            next_fragment_key: 0,
            diffs: rpds::HashTrieMapSync::new_sync(),
            editors: rpds::HashTrieMapSync::new_sync(),
            repair_token: None,
            reparse_token: None,
            enrich_base: None,
            enrich: rpds::HashTrieMapSync::new_sync(),
            token: DocumentToken::fresh(),
        }
    }

    pub(crate) fn token(&self) -> DocumentToken {
        self.token
    }

    pub fn with_syntax(mut self, mut root: Syntax, sites: &[SyntaxSite]) -> Self {
        if !sites.is_empty() {
            let _ = root
                .markup
                .reconcile_syntaxes(&Markup::new(), &sites, &self.text);
        }
        self.syntax = Some(root);
        self
    }

    /// PLAIN TEXT: no syntax, the whole text in the source-code style
    /// — what a file of no known language opens as (a `.txt`, a log,
    /// a `LICENSE`). Code-set, never prose: an unknown file is not
    /// markdown.
    pub fn plain_text(text: Text) -> Self {
        let byte_count = text.byte_count().min(u32::MAX as usize) as u32;
        let mut markup = Markup::new();
        markup.push_styled_covering(
            0..byte_count,
            crate::theme::StyleId::SourceCode,
            crate::markup::StyleWeight::UNDERLAY,
        );
        Self::new(text, markup)
    }

    pub fn from_language(
        text: Text,
        language: &str,
        languages: &SyntaxLanguages,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Self {
        let byte_count = text.byte_count().min(u32::MAX as usize) as u32;
        let Some((root, _, sites)) =
            languages.parse_syntax(language, &text, 0..byte_count, None, &[], store, ui, theme)
        else {
            return Self::new(text, Markup::new());
        };
        let mut markup = Markup::new();
        // root.language is canonical — "md" has already resolved to
        // "markdown" in parse_syntax.
        if root.language != "markdown" {
            markup.push_styled_covering(
                0..byte_count,
                crate::theme::StyleId::SourceCode,
                crate::markup::StyleWeight::UNDERLAY,
            );
        }
        Self::new(text, markup).with_syntax(root, &sites)
    }

    /// How many documents THIS THREAD has minted. A document is a text,
    /// a parse and a layout; the tests that guard the UI thread read it
    /// across a frame and expect it not to move.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn born_on_this_thread() -> u64 {
        BORN.with(std::cell::Cell::get)
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn element_heights(&self, editor: EditorId) -> Vec<(u32, Pt)> {
        self.editor(editor).layout.element_heights()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn element_spacers(&self, editor: EditorId) -> Vec<Pt> {
        self.editor(editor).layout.element_spacers()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn element_byte_ranges(&self, editor: EditorId) -> Vec<std::ops::Range<u32>> {
        self.editor(editor).layout.element_byte_ranges()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn fresh_layout_heights(
        &self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Vec<(u32, Pt)> {
        let state = self.editor(editor);
        let extras = Self::view_extras(&self.markups, state);
        let measure = crate::markup::InlayMeasure {
            width: state.layout.layout_width(),
            store,
            ui,
        };
        let layout = {
            crate::document_layout::DocumentLayout::build_complete(
                &self.text,
                crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                measure,
                theme,
                state.bounds.and_then(|key| {
                    Some(
                        self.fragments
                            .get(&key.set)?
                            .find_by_id(&key.key)?
                            .range
                            .clone(),
                    )
                }),
            )
        };
        layout.element_heights()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn markup_styled_ranges(&self, id: MarkupId) -> Vec<std::ops::Range<u32>> {
        use intervals::Order;
        let Some(markup) = self.markups.get(&id) else {
            return Vec::new();
        };
        markup
            .query(0..u32::MAX, Order::Ascending)
            .filter(|entry| matches!(entry.value, crate::markup::Decoration::Styled { .. }))
            .map(|entry| entry.range.clone())
            .collect()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn enrichment_markup(
        &self,
        enricher: crate::enrich::EnricherId,
        editor: Option<EditorId>,
    ) -> Option<MarkupId> {
        self.enrich
            .get(&EnrichKey { enricher, editor })
            .map(|slot| slot.markup)
    }

    #[cfg(test)]
    pub(crate) fn editor_shows_markup(&self, editor: EditorId, markup: MarkupId) -> bool {
        self.editors
            .get(&editor)
            .is_some_and(|state| state.markups.contains(&markup))
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn probe_state(
        &self,
        editor: EditorId,
    ) -> (
        Option<u32>,
        Option<std::ops::Range<Pt>>,
        u32,
        Option<std::ops::Range<u32>>,
    ) {
        let state = self.editor(editor);
        (
            state.layout.repair_pending(),
            state.viewport.clone(),
            state.carets.primary().offset(),
            self.markups
                .get(&state.overlay())
                .and_then(|overlay| overlay.unhide_range()),
        )
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn refresh_unhide(
        &mut self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> bool {
        let Some(state) = self.editors.get(&editor) else {
            return false;
        };
        let overlay_id = state.overlay();
        let line = crate::text_cursor::hard_line_range(&self.text, state.carets.primary().offset());
        if self
            .markups
            .get(&overlay_id)
            .and_then(|overlay| overlay.unhide_range())
            == Some(line.clone())
        {
            return false;
        }
        let Some(mut overlay) = self.markups.get(&overlay_id).cloned() else {
            return false;
        };
        let previous = overlay.set_unhide(line.clone());
        std::sync::Arc::make_mut(&mut self.markups).insert(overlay_id, overlay);
        let changed: Vec<Range<u32>> = std::iter::once(line.clone())
            .chain(previous.clone())
            .collect();
        self.note_markup_change(Some(&changed));
        let Some(state) = self.editors.get_mut(&editor) else {
            return false;
        };

        let mut from = line.start;
        state.layout.mark_modified_in(line);
        if let Some(previous) = previous {
            from = from.min(previous.start);
            state.layout.mark_modified_in(previous);
        }
        let extras = Self::view_extras(&self.markups, state);
        let width = state.layout.layout_width();
        {
            let measure = crate::markup::InlayMeasure { width, store, ui };
            state.layout.repair_layout_bounded(
                &self.text,
                crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                measure,
                theme,
                from,
                state.sync_budget(),
            );
        }
        true
    }

    pub fn syntax(&self) -> Option<&Syntax> {
        self.syntax.as_ref()
    }

    pub fn revision(&self) -> u64 {
        self.log.revision()
    }

    pub fn log(&self) -> &EditLog {
        &self.log
    }

    pub fn markup_generation(&self) -> u64 {
        self.markup_generation
    }

    pub(crate) fn markup_changed_in(&self, since: u64, range: Range<u32>) -> bool {
        if since == self.markup_generation {
            return false;
        }
        let changes = &self.markup_changes;
        let Some(oldest) = changes.peek() else {
            return true;
        };
        if since + 1 < oldest.generation {
            return true;
        }
        changes
            .iter()
            .filter(|change| change.generation > since)
            .any(|change| match &change.ranges {
                None => true,
                Some(ranges) => ranges
                    .iter()
                    .any(|changed| changed.start < range.end && range.start < changed.end),
            })
    }

    fn note_markup_change(&mut self, ranges: Option<&[Range<u32>]>) {
        self.markup_generation += 1;
        let ranges = ranges
            .filter(|ranges| ranges.len() <= MARKUP_CHANGE_RANGES)
            .map(<[_]>::to_vec);
        while self.markup_changes.len() >= MARKUP_CHANGE_LOG {
            self.markup_changes.dequeue_mut();
        }
        self.markup_changes.enqueue_mut(MarkupChange {
            generation: self.markup_generation,
            ranges,
        });
    }

    pub fn text(&self) -> &Text {
        &self.text
    }

    pub fn markup(&self) -> &Markup {
        self.syntax
            .as_ref()
            .map(|syntax| &syntax.markup)
            .unwrap_or_else(|| Markup::empty())
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn add_syntax(&mut self, range: std::ops::Range<u32>, syntax: Syntax) -> SyntaxId {
        if self.syntax.is_none() {
            self.syntax = Some(Syntax::new(String::new(), None, Markup::new()));
        }
        let key = self.with_markup_mut(MarkupLayer::Syntax, |markup| {
            markup.add_syntax(range, syntax)
        });
        self.note_markup_change(None);
        key
    }

    /// Applies the operation to the text, the markup and the log.
    /// Returns the hard lines a deletion restyled by taking a
    /// decoration with its bytes (`Markup::edit`), for the editors'
    /// layouts to damage once they have taken the edit themselves.
    fn edit_substance(
        &mut self,
        operation: &Operation,
        identity: crate::edit_log::EditIdentity,
        provenance: Provenance,
    ) -> Vec<Range<u32>> {
        let old_len = self.text.view().byte_count().min(u32::MAX as usize) as u32;
        // The door (`edit_with`) is the reject point; this is the
        // belt at the mutation itself — `Text::edit` clamps, so a
        // mismatch surviving to here is corruption in debug terms.
        debug_assert_eq!(
            operation.old_len(),
            old_len,
            "an edit must cover the text exactly",
        );
        self.text = self.text.edit(operation);

        let mut restyled: Vec<u32> = Vec::new();
        self.syntax = self.syntax.take().map(|mut syntax| {
            let mut view = self.text.view();
            restyled.extend(syntax.markup.edit(operation, &mut view, 0));
            syntax.folds.edit(crate::markup::interval_steps(operation));
            syntax
                .outline
                .edit(crate::markup::interval_steps(operation));
            if let Some(tree) = &mut syntax.tree {
                tree.edit(operation, &mut view, 0);
            }
            syntax
        });

        let mut view = self.text.view();
        if !self.markups.is_empty() {
            for markup in std::sync::Arc::make_mut(&mut self.markups).values_mut() {
                restyled.extend(markup.edit(operation, &mut view, 0));
            }
        }
        drop(view);
        let restyled = lines_holding(&self.text, restyled);

        if !self.fragments.is_empty() {
            for tree in std::sync::Arc::make_mut(&mut self.fragments).values_mut() {
                tree.edit(crate::markup::interval_steps(operation));
            }
        }

        self.diffs = self
            .diffs
            .iter()
            .map(|(id, diff)| {
                let mut diff = diff.clone();
                // The door (`edit_with`) admits only operations that
                // cover the text exactly — no padding here, ever. A
                // diff that still disagrees was installed poisoned; it
                // must not take the EDIT down with it — skip, leave it
                // for the normalize lane to rebuild.
                if diff.operation.new_len() != operation.old_len() {
                    debug_assert!(false, "a live diff must cover the text its edit rewrites");
                } else {
                    // The operation rebases through this target-side
                    // edit; the fold bans do NOT — they live in BASE
                    // coordinates and only `apply_base_edits` moves them.
                    diff.operation = diff.operation.splice_compose(operation);
                }
                (*id, diff)
            })
            .collect();
        self.log.record_as(identity, operation, old_len);
        match provenance {
            Provenance::Ours => {
                let composing = self.editors.values().any(|editor| editor.marked.is_some());
                self.undo.note_edit(operation, old_len, composing);
            }

            Provenance::Shared => self.undo.carry_across(operation, old_len),
        }
        restyled
    }

    pub fn edited_since_parse(&self) -> Vec<Range<u32>> {
        if self.syntax.is_none() {
            return Vec::new();
        }
        self.log.ranges_since(self.parsed_revision)
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn install_syntax(&mut self, mut root: Syntax, sites: &[SyntaxSite]) {
        self.parsed_revision = self.revision();
        let _ = root
            .markup
            .reconcile_syntaxes(self.markup(), sites, &self.text);
        self.syntax = Some(root);
        self.note_markup_change(None);
    }

    pub(crate) fn capture_reparse(
        &self,
        parsers: std::sync::Arc<SyntaxLanguages>,
    ) -> Option<ReparseEffect> {
        ReparseWork::capture(self, parsers).map(ReparseEffect::new)
    }

    pub fn launch_reparse(
        &mut self,
        parsers: std::sync::Arc<SyntaxLanguages>,
        fx: &mut EditorEffects<'_>,
    ) {
        if let Some(reparse) = self.capture_reparse(parsers) {
            fx.relaunch(&mut self.reparse_token, reparse);
        }
    }

    pub fn all_inlays_in(&self, range: Range<u32>) -> Vec<crate::markup::InlayInterval<'_>> {
        let extras: Vec<(MarkupId, &Markup)> = self.document_scoped_markups().collect();
        crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras)
            .all_inlays_in(range)
    }

    /// The link span under a byte — a [`crate::theme::StyleId::Reference`]
    /// span the tree-sitter pass emitted for an identifier, or a
    /// [`crate::theme::StyleId::Link`] span (a markdown link's text).
    /// One stabbing query over the parse markup; `None` on plain
    /// text, keywords, literals.
    pub fn link_range_at(&self, byte: u32) -> Option<Range<u32>> {
        self.link_at(byte).map(|link| link.range)
    }

    /// The link under a byte with its kind — a written link's text
    /// wins over a reference inside it.
    pub fn link_at(&self, byte: u32) -> Option<crate::link::Link> {
        use crate::link::{Link, LinkKind};
        use crate::theme::StyleId;
        let markup = crate::markup::OverlaidMarkup::plain(syntax_markup(&self.syntax));
        [
            (StyleId::Link, LinkKind::Written),
            (StyleId::Reference, LinkKind::Reference),
        ]
        .into_iter()
        .find_map(|(style, kind)| {
            let range = markup.styled_range_at(byte, |id| id == style)?;
            Some(Link { range, kind })
        })
    }

    fn ensure_enrich_slot(&mut self, key: EnrichKey) -> EnrichSlot {
        if let Some(slot) = self.enrich.get(&key) {
            return slot.clone();
        }
        let markup = MarkupId::mint();
        let mut entry = Markup::new();
        if key.editor.is_none() {
            entry.set_scope(crate::markup::MarkupScope::Document);
        }
        std::sync::Arc::make_mut(&mut self.markups).insert(markup, entry);
        if let Some(editor) = key.editor {
            self.show_markup(editor, markup);
        }
        let slot = EnrichSlot {
            markup,
            token: None,
            launched: 0,
        };
        self.enrich.insert_mut(key, slot.clone());
        slot
    }

    pub(crate) fn launch_enrichment(
        &mut self,
        enrichers: &crate::enrich::Enrichers,
        languages: Option<std::sync::Arc<SyntaxLanguages>>,
        base: Option<crate::location::ResourceLocation>,
        changed: &[Range<u32>],
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(syntax) = self.syntax.clone() else {
            return;
        };
        let byte_count = self.text.byte_count().min(u32::MAX as usize) as u32;
        let anchor = self.editors.keys().next().copied();
        for enricher in enrichers.entries() {
            if !enricher.interest().syntax {
                continue;
            }
            let key = EnrichKey {
                enricher: enricher.id(),
                editor: None,
            };
            let mut slot = self.ensure_enrich_slot(key);
            let changed = match slot.launched {
                0 => vec![0..byte_count],
                _ if changed.is_empty() => continue,
                _ => changed.to_vec(),
            };
            let serial = slot.launched + 1;
            let previous = self.markups.get(&slot.markup).cloned().unwrap_or_default();
            let work = crate::enrich::EnrichWork {
                token: self.token,
                serial,
                markup: slot.markup,
                enricher: enricher.clone(),
                input: crate::enrich::EnrichInput {
                    text: self.text.clone(),
                    syntax: syntax.clone(),
                    revision: self.revision(),
                    changed,
                    previous,
                    base: base.clone(),
                    caret: None,
                },
                anchor,
                editor: None,
                languages: languages.clone(),
            };
            fx.relaunch(&mut slot.token, crate::enrich::EnrichEffect { work });
            slot.launched = serial;
            self.enrich.insert_mut(key, slot);
        }

        if enrichers.entries().iter().any(|e| e.interest().carets) {
            let editors: Vec<EditorId> = self.editors.keys().copied().collect();
            for editor in editors {
                self.launch_caret_enrichment(enrichers, languages.clone(), editor, fx);
            }
        }
    }

    pub fn launch_caret_enrichment(
        &mut self,
        enrichers: &crate::enrich::Enrichers,
        languages: Option<std::sync::Arc<SyntaxLanguages>>,
        editor: EditorId,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(syntax) = self.syntax.clone() else {
            return;
        };
        if !self.editors.contains_key(&editor) {
            return;
        }
        let caret = self.carets(editor).primary();
        for enricher in enrichers.entries() {
            if !enricher.interest().carets {
                continue;
            }
            let key = EnrichKey {
                enricher: enricher.id(),
                editor: Some(editor),
            };
            let mut slot = self.ensure_enrich_slot(key);
            let serial = slot.launched + 1;
            let previous = self.markups.get(&slot.markup).cloned().unwrap_or_default();
            let work = crate::enrich::EnrichWork {
                token: self.token,
                serial,
                markup: slot.markup,
                enricher: enricher.clone(),
                input: crate::enrich::EnrichInput {
                    text: self.text.clone(),
                    syntax: syntax.clone(),
                    revision: self.revision(),
                    changed: Vec::new(),
                    previous,
                    base: None,
                    caret: Some(crate::enrich::CaretContext {
                        selection: caret.selection(),
                        offset: caret.offset(),
                    }),
                },
                anchor: Some(editor),
                editor: Some(editor),
                languages: languages.clone(),
            };
            fx.relaunch(&mut slot.token, crate::enrich::EnrichEffect { work });
            slot.launched = serial;
            self.enrich.insert_mut(key, slot);
        }
    }

    pub fn land_reparse(
        &mut self,
        outcome: ReparseOutcome,
        base: Option<crate::location::ResourceLocation>,
        store: &Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let invalidated = self.apply_reparse_outcome(outcome, store, ui, theme, fx);

        let fresh_base = base.is_some() && self.enrich_base != base;
        let ranges = match (invalidated, fresh_base) {
            (_, true) => vec![0..crate::text_cursor::byte_count(&self.text)],
            (Some(invalidated), false) => invalidated,
            (None, false) => return,
        };
        self.enrich_base = base.clone();
        if let Some(enrichers) = crate::env::Enrichers::of(store) {
            let languages = crate::env::Parsers::of(store);
            self.launch_enrichment(&enrichers, languages, base, &ranges, fx);
        }
    }

    pub fn apply_enrichment(
        &mut self,
        outcome: crate::enrich::EnrichOutcome,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if outcome.token != self.token {
            return;
        }
        let key = EnrichKey {
            enricher: outcome.enricher.id(),
            editor: outcome.editor,
        };
        let Some(slot) = self.enrich.get(&key).cloned() else {
            return;
        };
        if outcome.markup != slot.markup
            || outcome.serial != slot.launched
            || outcome.revision > self.revision()
        {
            return;
        }
        let mut replacement = outcome.replacement;
        let mut changed = outcome.changed;
        if let Some(since) = self.log.compose_since(outcome.revision) {
            for range in &mut changed {
                *range = EditLog::transform_range(range.clone(), &since);
            }
            let mut view = self.text.view();
            replacement.edit(&since, &mut view, 0);
            EditLog::coalesce(&mut changed);
        }

        if let Some(old) = self.markups.get(&slot.markup) {
            old.clone().destroy_inlays_in(&changed, store);
        }
        let Some(live) = self.markups.get(&slot.markup) else {
            return;
        };
        outcome
            .enricher
            .reconcile(&mut replacement, &changed, live, theme);

        outcome
            .enricher
            .install(store, ui, &mut replacement, &changed, theme);
        self.replace_markup(slot.markup, replacement, &changed, store, ui, theme, fx);
    }

    pub fn release_enrichment(&mut self, store: &mut Store) {
        let entries: Vec<MarkupId> = self.enrich.values().map(|slot| slot.markup).collect();
        for id in entries {
            if let Some(entry) = self.markups.get(&id) {
                entry.clone().destroy_inlays_in(&[0..u32::MAX], store);
            }
        }
    }

    pub fn enrich_now(
        &mut self,
        enrichers: &crate::enrich::Enrichers,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) {
        let byte_count = self.text.byte_count().min(u32::MAX as usize) as u32;
        self.enrich_sync(enrichers, &[0..byte_count], store, ui, theme);
    }

    pub fn enrich_sync(
        &mut self,
        enrichers: &crate::enrich::Enrichers,
        changed: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) {
        if self.syntax.is_none() || changed.is_empty() {
            return;
        }

        let mut landing = Store::new();
        for enricher in enrichers.entries() {
            if !enricher.interest().syntax {
                continue;
            }
            let key = EnrichKey {
                enricher: enricher.id(),
                editor: None,
            };
            let mut slot = self.ensure_enrich_slot(key);
            let serial = slot.launched + 1;
            slot.launched = serial;
            self.enrich.insert_mut(key, slot.clone());
            let work = crate::enrich::EnrichWork {
                token: self.token,
                serial,
                markup: slot.markup,
                enricher: enricher.clone(),
                input: crate::enrich::EnrichInput {
                    text: self.text.clone(),
                    syntax: self.syntax.clone().expect("guarded above"),
                    revision: self.revision(),
                    changed: changed.to_vec(),
                    previous: self.markups.get(&slot.markup).cloned().unwrap_or_default(),

                    base: None,
                    caret: None,
                },
                anchor: None,
                editor: None,

                languages: None,
            };

            let outcome = crate::enrich::now_or_never(Box::pin(crate::enrich::run_work(
                work,
                theme,
                crate::enrich::MeasureCtx::Handed { store, ui },
                imba::effect::EffectCaller::disconnected(),
            )));
            if let Some(outcome) = outcome {
                let mut batch = imba::effect::Batch::new();
                self.apply_enrichment(outcome, &mut landing, ui, theme, &mut batch.effects());
            }
        }
    }

    fn markup_of(&self, layer: MarkupLayer) -> Option<&Markup> {
        match layer {
            MarkupLayer::Markup(id) => self.markups.get(&id),
            MarkupLayer::Syntax => self.syntax.as_ref().map(|entry| &entry.markup),
        }
    }

    pub(crate) fn inlay_focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w imba::ui::UiCtx,
        key: InlayKey,
    ) -> Option<imba::focus::FocusData<'w, crate::markup::InlayCommand>> {
        self.markup_of(key.layer)
            .and_then(|markup| markup.inlay_focus_data(store, ui, key.key))
    }

    fn with_markup_mut<R>(&mut self, layer: MarkupLayer, f: impl FnOnce(&mut Markup) -> R) -> R {
        match layer {
            MarkupLayer::Markup(id) => {
                let mut markup = self
                    .markups
                    .get(&id)
                    .cloned()
                    .expect("a feature-layer key names a registered markup");
                let result = f(&mut markup);
                std::sync::Arc::make_mut(&mut self.markups).insert(id, markup);
                result
            }
            MarkupLayer::Syntax => {
                let mut entry = self
                    .syntax
                    .clone()
                    .expect("syntax-layer access needs a parse");
                let result = f(&mut entry.markup);
                self.syntax = Some(entry);
                result
            }
        }
    }

    fn splice_reparse(&mut self, outcome: ReparseOutcome) -> Option<Vec<Range<u32>>> {
        let (token, revision, mut invalidated, mut root, descended) = outcome.into_parts();

        if token != self.token {
            return None;
        }
        if revision < self.parsed_revision
            || revision > self.revision()
            || (invalidated.is_empty() && !descended)
        {
            return None;
        }

        if let Some(since) = self.log.compose_since(revision) {
            for range in &mut invalidated {
                *range = EditLog::transform_range(range.clone(), &since);
            }
            let mut view = self.text.view();
            let restyled = root.markup.edit(&since, &mut view, 0);
            invalidated.extend(lines_holding(&self.text, restyled));
            root.folds.edit(crate::markup::interval_steps(&since));
            root.outline.edit(crate::markup::interval_steps(&since));
            if let Some(tree) = &mut root.tree {
                tree.edit(&since, &mut view, 0);
            }
            EditLog::coalesce(&mut invalidated);
        }

        root.markup.carry_live_views_in(self.markup(), &invalidated);
        self.syntax = Some(root);
        self.parsed_revision = revision;
        // A reparse lands with the ranges it invalidated — the same
        // ranges the repair walks. Noting it unbounded made every
        // keystroke's parse retire every shaped line in the frame.
        self.note_markup_change(Some(&invalidated));
        Some(invalidated)
    }

    pub fn foldables_in(&self, span: std::ops::Range<u32>) -> Vec<Range<u32>> {
        let mut out = Vec::new();
        self.foldables_into(span, &mut out);
        out
    }

    pub fn foldables_into(&self, span: std::ops::Range<u32>, out: &mut Vec<Range<u32>>) {
        use intervals::{IntervalQuery, Order};
        let Some(syntax) = &self.syntax else {
            return;
        };
        for entry in syntax.folds.query(span.clone(), Order::Ascending) {
            if span.start <= entry.range.start && entry.range.start < span.end {
                out.push(entry.range.clone());
            }
        }
        syntax.markup.collect_channel_folds_in(&span, out);
        out.sort_by_key(|range| (range.start, range.end));
    }

    pub fn has_outline(&self) -> bool {
        self.syntax
            .as_ref()
            .is_some_and(|syntax| !syntax.outline.is_empty() || syntax.markup.has_outline())
    }

    pub fn outline_items(
        &self,
    ) -> Vec<(
        SyntaxId,
        crate::markup::IntervalId,
        Range<u32>,
        crate::markup::OutlineItem,
    )> {
        use intervals::{IntervalQuery, Order};
        let Some(syntax) = &self.syntax else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in syntax.outline.query(0..u32::MAX, Order::Ascending) {
            out.push((
                SyntaxId::DOCUMENT,
                *entry.key,
                entry.range.clone(),
                entry.value.clone(),
            ));
        }
        syntax.markup.collect_outline_in(0, &mut out);
        out.sort_by_key(|(_, _, range, _)| (range.start, std::cmp::Reverse(range.end)));
        out
    }

    pub fn resolve_outline(
        &self,
        syntax: SyntaxId,
        key: crate::markup::IntervalId,
    ) -> Option<Range<u32>> {
        let root = self.syntax.as_ref()?;
        if syntax == SyntaxId::DOCUMENT {
            let found = root.outline.find_by_id(&key)?;
            return Some(found.range.clone());
        }
        root.markup.resolve_outline(syntax, key)
    }

    pub(crate) fn outline_enclosing(&self, offset: u32) -> Vec<Range<u32>> {
        use intervals::{IntervalQuery, Order};
        let Some(syntax) = &self.syntax else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in syntax
            .outline
            .query(offset..offset.saturating_add(1), Order::Ascending)
        {
            out.push(entry.range.clone());
        }
        syntax.markup.outline_enclosing_from(0, offset, &mut out);
        out.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
        out
    }

    pub fn add_fragment_set(&mut self) -> FragmentSetId {
        let id = FragmentSetId::mint();
        std::sync::Arc::make_mut(&mut self.fragments).insert(id, intervals::Intervals::new());
        id
    }

    pub fn remove_fragment_set(&mut self, set: FragmentSetId) {
        if self.fragments.contains_key(&set) {
            std::sync::Arc::make_mut(&mut self.fragments).remove(&set);
        }
    }

    /// A fragment that follows the text: an insert at either edge
    /// falls outside it, so a positional marker (a completion's
    /// cover) keeps pointing at the byte it was put on.
    pub fn add_fragment(&mut self, set: FragmentSetId, range: Range<u32>) -> FragmentKey {
        self.insert_fragment(set, range, false)
    }

    /// A fragment that is an EDITING WINDOW — a bounded editor's
    /// bounds: typing at its first byte or at its end grows it, so
    /// what the window's own editor types never lands outside what
    /// it shows (the 2026-10-26 property finding: a character typed
    /// at a fence embed's first line pushed the window right).
    pub fn add_editing_window(&mut self, set: FragmentSetId, range: Range<u32>) -> FragmentKey {
        self.insert_fragment(set, range, true)
    }

    fn insert_fragment(
        &mut self,
        set: FragmentSetId,
        range: Range<u32>,
        greedy: bool,
    ) -> FragmentKey {
        if !self.fragments.contains_key(&set) {
            debug_assert!(false, "add_fragment into a set that was never allocated");
            return FragmentKey {
                set,
                key: crate::markup::IntervalId(0),
            };
        }
        let tree = std::sync::Arc::make_mut(&mut self.fragments)
            .get_mut(&set)
            .expect("the set stands: checked above");
        let key = crate::markup::IntervalId(self.next_fragment_key);
        self.next_fragment_key = self.next_fragment_key.wrapping_add(1);
        tree.insert([intervals::Interval {
            range,
            greedy_left: greedy,
            greedy_right: greedy,
            key,
            value: (),
        }]);
        FragmentKey { set, key }
    }

    pub(crate) fn fragment_range(&self, key: FragmentKey) -> Option<Range<u32>> {
        self.fragments
            .get(&key.set)?
            .find_by_id(&key.key)
            .map(|entry| entry.range.clone())
    }

    fn reshape_markup_change(
        &mut self,
        id: MarkupId,
        changed: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let byte_count = crate::text_cursor::byte_count(&self.text);

        // A set diff answers one range PER SPAN, in hash order — a
        // semantic-tokens delivery hands tens of thousands. Each
        // mark is a damage-tree insert and a rope seek, so marking
        // them raw froze the ui on every delivery. Sorted and
        // coalesced they collapse to a handful: the gap between two
        // tokens shapes with its line regardless, so bridging
        // sub-line gaps marks nothing that was not already going to
        // reshape.
        const BRIDGE: u32 = 256;
        let mut coalesced: Vec<Range<u32>> = Vec::new();
        {
            let mut sorted: Vec<Range<u32>> = changed
                .iter()
                .map(|range| range.start.min(byte_count)..range.end.min(byte_count))
                .filter(|range| range.start < range.end)
                .collect();
            sorted.sort_by_key(|range| range.start);
            for range in sorted {
                match coalesced.last_mut() {
                    Some(last) if range.start <= last.end.saturating_add(BRIDGE) => {
                        last.end = last.end.max(range.end);
                    }
                    _ => coalesced.push(range),
                }
            }
        }

        let everywhere = self
            .markups
            .get(&id)
            .is_some_and(|markup| markup.scope() == crate::markup::MarkupScope::Document);
        for editor in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(state) = self.editors.get_mut(&editor) else {
                continue;
            };
            if !everywhere && !state.markups.contains(&id) {
                continue;
            }
            for range in &coalesced {
                state.layout.mark_modified_in(range.clone());
            }
        }
        self.note_markup_change(Some(&coalesced));
        self.repair_damaged_viewports(store, ui, theme, fx)
    }

    /// A markup that only the editors it is shown on see
    /// (`show_markup`, or the `shown` list of `add_editor`): what one
    /// reader of the document adds to it, such as the comment cards of
    /// one session. An editor may list the markup before it exists.
    pub fn ensure_view_markup(&mut self, id: MarkupId) {
        if !self.markups.contains_key(&id) {
            std::sync::Arc::make_mut(&mut self.markups).insert(id, Markup::new());
        }
    }

    /// The markups that `editor` shows beside the document's own.
    pub fn editor_markups(&self, editor: EditorId) -> Vec<MarkupId> {
        self.editors
            .get(&editor)
            .map(|state| state.markups.clone())
            .unwrap_or_default()
    }

    pub fn ensure_document_markup(&mut self, id: MarkupId) {
        let mut markup = self.markups.get(&id).cloned().unwrap_or_else(Markup::new);
        markup.set_scope(crate::markup::MarkupScope::Document);
        std::sync::Arc::make_mut(&mut self.markups).insert(id, markup);
    }

    pub fn push_inlay(
        &mut self,
        markup_id: MarkupId,
        range: Range<u32>,
        inlay: Inlay,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> InlayKey {
        self.push_inlays(markup_id, vec![(range, inlay)], store, ui, theme, fx)
            .pop()
            .expect("one inlay in, one key out")
    }

    /// Push a BATCH of inlays with one invalidation and one coalesced
    /// repair pass. The per-inlay road paid `note_markup_change(None)`
    /// plus a `repair_editors` sweep PER PUSH — expanding a diff's
    /// before-cards that way froze the UI for ~1.2ms × cards.
    pub(crate) fn push_inlays(
        &mut self,
        markup_id: MarkupId,
        inlays: Vec<(Range<u32>, Inlay)>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Vec<InlayKey> {
        if inlays.is_empty() {
            return Vec::new();
        }
        let mut keys = Vec::with_capacity(inlays.len());
        let mut spans = Vec::with_capacity(inlays.len());
        for (range, inlay) in inlays {
            spans.push(crate::markup::inlay_repair_span(inlay.mode(), &range));
            keys.push(
                self.with_markup_mut(MarkupLayer::Markup(markup_id), |markup| InlayKey {
                    layer: MarkupLayer::Markup(markup_id),
                    key: markup.push_inlay(range, inlay),
                }),
            );
        }
        EditLog::coalesce(&mut spans);
        // The spans the repair walks are the spans the shaped lines
        // were damaged in: noting the change as UNBOUNDED retires
        // every standing line in the frame, and a plugin's inlay on
        // one row re-shapes the whole viewport.
        self.note_markup_change(Some(&spans));
        self.repair_editors_many(&spans, store, ui, theme, fx);
        keys
    }

    pub fn remove_inlay(
        &mut self,
        key: InlayKey,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let MarkupLayer::Markup(markup_id) = key.layer else {
            return;
        };
        let Some((range, mode)) = self
            .markups
            .get(&markup_id)
            .and_then(|markup| markup.inlay_interval(key.key))
        else {
            return;
        };
        self.with_markup_mut(key.layer, |markup| markup.remove_keys([key.key]));
        self.note_markup_change(Some(&[crate::markup::inlay_repair_span(mode, &range)]));
        for editor in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(state) = self.editors.get_mut(&editor) else {
                continue;
            };
            if state.focus == EditorFocus::Inlay(key) {
                state.focus = EditorFocus::Text;
            }
        }
        self.repair_editors(
            crate::markup::inlay_repair_span(mode, &range),
            store,
            ui,
            theme,
            fx,
        );
    }

    fn perform_inlay_raw(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        key: InlayKey,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> (Option<(Range<u32>, InlayMode)>, Option<Operation>) {
        if let MarkupLayer::Markup(id) = key.layer {
            if !self.markups.contains_key(&id) {
                return (None, None);
            }
        }

        let (performed, edit) = self.with_markup_mut(key.layer, |markup| {
            markup.perform_inlay(store, ui, key.key, command, fx)
        });
        if let Some((range, mode)) = &performed {
            self.note_markup_change(Some(&[crate::markup::inlay_repair_span(*mode, range)]));
        }
        (performed, edit)
    }

    fn view_extras<'a>(
        markups: &'a std::collections::HashMap<MarkupId, Markup>,
        editor: &Editor,
    ) -> Vec<(MarkupId, &'a Markup)> {
        editor
            .markups
            .iter()
            .filter_map(|id| markups.get(id).map(|markup| (*id, markup)))
            .chain(markups.iter().filter_map(|(id, markup)| {
                (markup.scope() == crate::markup::MarkupScope::Document
                    && !editor.markups.contains(id))
                .then_some((*id, markup))
            }))
            .collect()
    }

    pub fn add_editor(
        &mut self,
        width: Pt,
        bounds: Option<FragmentKey>,
        build: EditorBuild,
        shown: &[MarkupId],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> EditorId {
        let complete = matches!(build, EditorBuild::Complete);
        let id = EditorId::fresh();

        let overlay = self.add_markup();
        let markups = std::iter::once(overlay)
            .chain(shown.iter().copied())
            .collect();
        let editor = Editor::new(
            self,
            markups,
            vec![overlay],
            width,
            store,
            ui,
            theme,
            bounds,
            build,
        );
        self.editors.insert_mut(id, editor);
        self.refresh_unhide(id, store, ui, theme);

        if !complete {
            self.pending_repairs(fx);
        }
        id
    }

    pub fn seat_key(&self, editor: EditorId) -> Option<imba::focus::SeatKey> {
        self.editors.get(&editor).map(|state| state.seat)
    }

    pub fn manage_repairs_in_pair(&mut self, editor: EditorId) {
        if let Some(state) = self.editors.get_mut(&editor) {
            state.pair_managed = true;
        }
    }

    pub fn remove_editor(&mut self, editor: EditorId) {
        if let Some(owned) = self
            .editors
            .get(&editor)
            .map(|state| state.owned_markups.clone())
        {
            self.editors.remove_mut(&editor);
            for id in owned {
                std::sync::Arc::make_mut(&mut self.markups).remove(&id);
            }

            let stale: Vec<EnrichKey> = self
                .enrich
                .keys()
                .filter(|key| key.editor == Some(editor))
                .copied()
                .collect();
            for key in stale {
                if let Some(slot) = self.enrich.get(&key) {
                    let markup = slot.markup;
                    std::sync::Arc::make_mut(&mut self.markups).remove(&markup);
                }
                self.enrich.remove_mut(&key);
            }
        }
    }

    pub fn has_editor(&self, editor: EditorId) -> bool {
        self.editors.contains_key(&editor)
    }

    pub fn editor_ids(&self) -> impl Iterator<Item = EditorId> + '_ {
        self.editors.keys().copied()
    }

    pub(crate) fn editor_mut(&mut self, editor: EditorId) -> &mut Editor {
        self.editors.get_mut(&editor).expect("a registered editor")
    }

    pub(crate) fn editor(&self, editor: EditorId) -> &Editor {
        self.editors
            .get(&editor)
            .expect("rendering binds an existing editor")
    }

    pub fn perform(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        editor: EditorId,
        command: EditorCommand,
        fx: &mut EditorEffects<'_>,
    ) {
        let base_revision = self.revision();

        let history = matches!(command, EditorCommand::Undo | EditorCommand::Redo);
        let carets_before = self.carets(editor);
        self.perform_command(store, ui, editor, command, fx);
        let carets_after = self.carets(editor);
        if !history && self.revision() != base_revision {
            self.undo.stamp(editor, &carets_before, &carets_after);
        }

        if carets_after != carets_before {
            if let Some(enrichers) = crate::env::Enrichers::of(store) {
                let languages = crate::env::Parsers::of(store);
                self.launch_caret_enrichment(&enrichers, languages, editor, fx);
            }
        }
    }

    fn perform_command(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        editor: EditorId,
        command: EditorCommand,
        fx: &mut EditorEffects<'_>,
    ) {
        let theme = &crate::env::Themes::of(store);
        let revision_before = self.revision();

        let arms_reveal = matches!(
            command,
            EditorCommand::InsertText { .. }
                | EditorCommand::Enter { .. }
                | EditorCommand::Indent
                | EditorCommand::Outdent
                | EditorCommand::Backspace
                | EditorCommand::DeleteForward
                | EditorCommand::DeleteWordBack
                | EditorCommand::DeleteWordForward
                | EditorCommand::DeleteSelections
                | EditorCommand::Paste { .. }
                | EditorCommand::Undo
                | EditorCommand::Redo
                | EditorCommand::Move { .. }
                | EditorCommand::AddCaretAbove
                | EditorCommand::AddCaretBelow
                | EditorCommand::SelectNextOccurrence
                | EditorCommand::SelectAllOccurrences
        );
        match command {
            EditorCommand::InsertText { text } => {
                let typed = crate::assist::single_typed_char(&text)
                    .filter(|_| self.marked_of(editor).is_none());
                match typed {
                    Some(ch)
                        if self.assist_at_carets(
                            store,
                            editor,
                            crate::reparse::AssistKind::Typed(ch),
                            ui,
                            theme,
                            fx,
                        ) => {}
                    _ => self.insert(editor, &text, store, ui, theme, fx),
                }
            }
            EditorCommand::Enter { soft } => {
                let kind = crate::reparse::AssistKind::Enter { soft };
                if self.marked_of(editor).is_some()
                    || !self.assist_at_carets(store, editor, kind, ui, theme, fx)
                {
                    self.insert(editor, "\n", store, ui, theme, fx);
                }
            }
            EditorCommand::Indent => {
                let kind = crate::reparse::AssistKind::Indent;
                if self.marked_of(editor).is_none()
                    && !self.assist_at_carets(store, editor, kind, ui, theme, fx)
                {
                    self.insert(editor, crate::assist::INDENT_UNIT, store, ui, theme, fx);
                }
            }
            EditorCommand::Outdent => {
                let kind = crate::reparse::AssistKind::Outdent;
                if self.marked_of(editor).is_none() {
                    let _ = self.assist_at_carets(store, editor, kind, ui, theme, fx);
                }
            }
            EditorCommand::Backspace => {
                self.delete_at_carets(editor, Motion::Left, store, ui, theme, fx)
            }
            EditorCommand::DeleteForward => {
                self.delete_at_carets(editor, Motion::Right, store, ui, theme, fx)
            }
            EditorCommand::DeleteWordBack => {
                self.delete_at_carets(editor, Motion::WordLeft, store, ui, theme, fx)
            }
            EditorCommand::DeleteWordForward => {
                self.delete_at_carets(editor, Motion::WordRight, store, ui, theme, fx)
            }
            EditorCommand::DeleteSelections => self.delete_selections(editor, store, ui, theme, fx),
            EditorCommand::Undo => self.undo(editor, store, ui, theme, fx),
            EditorCommand::Redo => self.redo(editor, store, ui, theme, fx),
            EditorCommand::Paste { text } => self.insert(editor, &text, store, ui, theme, fx),
            EditorCommand::Move { motion, select } => {
                self.move_carets(editor, motion, select, store, ui, theme);
            }
            EditorCommand::SelectAll => self.select_all(editor),
            EditorCommand::CollapseCarets => self.collapse_carets(editor),
            EditorCommand::AddCaretAbove => {
                self.add_caret_vertically(editor, true, store, ui, theme)
            }
            EditorCommand::AddCaretBelow => {
                self.add_caret_vertically(editor, false, store, ui, theme)
            }
            EditorCommand::SelectNextOccurrence => self.select_next_occurrence(editor),
            EditorCommand::SelectAllOccurrences => self.select_all_occurrences(editor),
            EditorCommand::RevealSettled => {
                if let Some(state) = self.editors.get_mut(&editor) {
                    state.reveal = false;
                    state.reveal_jump = false;
                }
            }

            EditorCommand::RevealAt { byte } => self.reveal_at(editor, byte, store, ui, theme, fx),
            EditorCommand::Click { point, kind } => {
                self.click_carets(editor, point, kind, store, ui, theme);

                self.set_focus(editor, EditorFocus::Text);
            }
            EditorCommand::Drag { point } => self.drag_carets(editor, point, store, ui, theme),
            EditorCommand::DragEnd => {
                if let Some(state) = self.editors.get_mut(&editor) {
                    state.drag = None;
                }
            }
            EditorCommand::ToggleFold { range } => {
                self.toggle_fold(editor, range, store, ui, theme, fx)
            }
            EditorCommand::ToggleBeforeInlay { .. } => {}
            EditorCommand::Inlay { key, command } => {
                if matches!(
                    command.downcast_ref::<crate::fold::FoldCommand>(),
                    Some(crate::fold::FoldCommand::Unfold)
                ) {
                    self.set_fold_departure(key, true, store, ui, theme, fx);
                } else {
                    let fold_tick = matches!(
                        command.downcast_ref::<crate::fold::FoldCommand>(),
                        Some(crate::fold::FoldCommand::Tick(_))
                    );
                    let passive = fold_tick
                        || command
                            .downcast_ref::<crate::before_inlay::BeforeCommand>()
                            .is_some_and(crate::before_inlay::BeforeCommand::passive)
                        || self
                            .markup_of(key.layer)
                            .is_some_and(|markup| markup.inlay_passive(key.key, &command));
                    self.perform_inlay(store, ui, editor, key, command, !passive, fx);
                    if fold_tick
                        && self
                            .fold_chip_at(key)
                            .is_some_and(crate::fold::FoldChip::departed)
                    {
                        self.remove_inlay(key, store, ui, theme, fx);
                    }
                }
            }

            EditorCommand::Postline { key, command } => {
                self.perform_postline(store, ui, key, command, fx)
            }

            EditorCommand::ApplyRepair(repaired) => {
                let mut moved = false;
                for item in repaired {
                    moved |= self.apply_repair_anchored(item, theme);
                }
                if moved {
                    fx.settle();
                }

                self.pending_repairs(fx)
            }
            EditorCommand::ViewportTop(top) => {
                self.note_viewport_top(editor, top);
                // Retained-viewport bookkeeping only — the quiet
                // commit keeps the standing tree alive.
                fx.quiet();
            }
            EditorCommand::Viewport {
                width,
                top,
                bottom,
                anchor,
            } => {
                if let Some(state) = self.editors.get_mut(&editor) {
                    state.viewport = Some(top..bottom);
                    // A fresh report means a frame painted at the
                    // settled position — the correction has landed.
                    state.settle_to = None;
                }
                if self.resize(editor, width, anchor, store, ui, theme, fx) {
                    return;
                }

                self.repair_visible_damage(editor, store, ui, theme, fx)
            }
            EditorCommand::ToggleSoftwrap => {
                let Some(state) = self.editors.get_mut(&editor) else {
                    return;
                };
                state.softwrap = !state.softwrap;
                state.scroll_x = Pt::ZERO;
                let anchor = state
                    .viewport
                    .clone()
                    .map_or(0, |viewport| state.layout.byte_at_y(viewport.start));
                let target = state.target_width;
                if target > Pt::ZERO {
                    self.resize(editor, target, anchor, store, ui, theme, fx);
                }
            }
            EditorCommand::HorizontalScroll(delta) => {
                let Some(state) = self.editors.get_mut(&editor) else {
                    return;
                };
                let extent = (state.layout.max_width() - state.target_width).max(Pt::ZERO);
                state.scroll_x = (state.scroll_x + delta).clamp(Pt::ZERO, extent);
            }
            EditorCommand::Retheme {
                top,
                bottom,
                anchor,
            } => {
                if let Some(state) = self.editors.get_mut(&editor) {
                    state.viewport = Some(top..bottom);
                }
                self.retheme_editor(editor, anchor, store, ui, theme, fx)
            }
            EditorCommand::ApplyReparse(outcome) => {
                self.land_reparse(outcome, None, store, ui, theme, fx);
            }
            EditorCommand::ApplyEnrichment(outcome) => {
                self.apply_enrichment(outcome, store, ui, theme, fx)
            }
            EditorCommand::ApplyScrollStripes(outcome) => self.apply_scroll_stripes(outcome),
            EditorCommand::InsertTextReplacing { text, replacement } => {
                let mut view = self.text.view();
                let repl = view.utf16_to_byte(replacement.0)
                    ..view.utf16_to_byte(replacement.0.saturating_add(replacement.1));
                let end = text.len().min(u32::MAX as usize) as u32;
                self.set_marked_text(editor, &text, end..end, Some(repl), store, ui, theme, fx);
                self.unmark_text(editor);
            }
            EditorCommand::SetMarkedText {
                text,
                selected,
                replacement,
            } => {
                let sel = utf16_to_byte_in(&text, selected.0)
                    ..utf16_to_byte_in(&text, selected.0.saturating_add(selected.1));
                let repl = replacement.map(|(start, len)| {
                    let mut view = self.text.view();
                    view.utf16_to_byte(start)..view.utf16_to_byte(start.saturating_add(len))
                });
                self.set_marked_text(editor, &text, sel, repl, store, ui, theme, fx)
            }
            EditorCommand::UnmarkText => {
                self.unmark_text(editor);
            }

            EditorCommand::SetSelectionUtf16 { start, end } => {
                let range = {
                    let mut view = self.text.view();
                    view.utf16_to_byte(start)..view.utf16_to_byte(end)
                };
                self.set_carets(
                    editor,
                    crate::caret::MultiCaret::one(crate::caret::Caret::selecting(
                        range.start,
                        range.end,
                    )),
                );
                if self.refresh_unhide(editor, store, ui, theme) {
                    self.pending_repairs(fx);
                }
            }

            EditorCommand::Dynamic { .. } => {}

            EditorCommand::Hover(_) => {}
            EditorCommand::HoverLink(range) => self.set_hovered_link(editor, range),
            // The view hands a resolved target to the door.
            EditorCommand::FollowLink(_) => {}
            // The editor's own assists perform at the view
            // (`EditorView::perform`); nothing reaches the text.
            EditorCommand::Find(_)
            | EditorCommand::Completion(_)
            | EditorCommand::HoverFound(_)
            | EditorCommand::Tick(_)
            | EditorCommand::MentionPicked(_) => {}
        };
        if arms_reveal {
            if let Some(state) = self.editors.get_mut(&editor) {
                state.reveal = true;
            }
        }

        if self.refresh_unhide(editor, store, ui, theme) {
            self.pending_repairs(fx);
        }

        if self.revision() != revision_before {
            if let Some(parsers) = crate::env::Parsers::of(store) {
                if let Some(work) = ReparseWork::capture(self, parsers) {
                    fx.relaunch(&mut self.reparse_token, ReparseEffect::new(work));
                }
            }
        }
    }

    pub fn insert(
        &mut self,
        editor: EditorId,
        text: &str,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if text.is_empty() {
            return;
        }

        if let Some(range) = self.marked_of(editor) {
            return self.replace_marked(editor, store, ui, theme, range, text, None, fx);
        }

        self.insert_at_carets(editor, text, store, ui, theme, fx)
    }

    pub fn set_marked_text(
        &mut self,
        editor: EditorId,
        text: &str,
        selected: Range<u32>,
        replacement: Option<Range<u32>>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let range = replacement
            .or_else(|| self.marked_of(editor))
            .or_else(|| self.clamped_caret(editor).map(|c| c..c));
        let Some(range) = range else {
            return;
        };
        self.replace_marked(editor, store, ui, theme, range, text, Some(selected), fx)
    }

    pub fn unmark_text(&mut self, editor: EditorId) {
        if let Some(editor) = self.editors.get_mut(&editor) {
            editor.marked = None;
        }
    }

    pub fn marked_range(&self, editor: EditorId) -> Option<Range<u32>> {
        self.marked_of(editor)
    }

    pub fn hovered_link(&self, editor: EditorId) -> Option<Range<u32>> {
        self.editors.get(&editor)?.hovered_link.clone()
    }

    pub(crate) fn set_hovered_link(&mut self, editor: EditorId, range: Option<Range<u32>>) {
        if let Some(state) = self.editors.get_mut(&editor) {
            state.hovered_link = range;
        }
    }

    fn marked_of(&self, editor: EditorId) -> Option<Range<u32>> {
        self.editors.get(&editor)?.marked.clone()
    }

    fn replace_marked(
        &mut self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        range: Range<u32>,
        text: &str,
        selected: Option<Range<u32>>,
        fx: &mut EditorEffects<'_>,
    ) {
        let byte_count = crate::text_cursor::byte_count(&self.text);
        let start = range.start.min(byte_count);
        let end = range.end.min(byte_count).max(start);
        let deleted = self.text.view().byte_string(start as usize, end as usize);

        let mut ops = Vec::with_capacity(4);
        if start > 0 {
            ops.push(Op::Retain(start));
        }
        if !deleted.is_empty() {
            ops.push(Op::Delete(deleted));
        }
        if !text.is_empty() {
            ops.push(Op::Insert(text.to_owned()));
        }
        if byte_count > end {
            ops.push(Op::Retain(byte_count - end));
        }
        let text_len = text.len().min(u32::MAX as usize) as u32;
        let caret_after = match &selected {
            Some(selected) => start.saturating_add(selected.start.min(text_len)),
            None => start.saturating_add(text_len),
        };

        self.edit(&Operation::from_ops(ops), store, ui, theme, fx);

        self.set_caret(editor, caret_after);

        if let Some(editor) = self.editors.get_mut(&editor) {
            editor.marked = selected.map(|_| start..start.saturating_add(text_len));
        }
    }

    pub fn undo(
        &mut self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if self.marked_of(editor).is_some() {
            return;
        }
        let Some(entry) = self.undo.take_undo() else {
            return;
        };
        let inverse = entry.operation.invert();
        self.undo.replaying = true;
        self.edit(&inverse, store, ui, theme, fx);
        self.undo.replaying = false;
        self.restore_snapshot(editor, &entry.snapshot, true);
        self.undo.park_redo(entry);
    }

    pub fn redo(
        &mut self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if self.marked_of(editor).is_some() {
            return;
        }
        let Some(entry) = self.undo.take_redo() else {
            return;
        };
        self.undo.replaying = true;
        self.edit(&entry.operation.clone(), store, ui, theme, fx);
        self.undo.replaying = false;
        self.restore_snapshot(editor, &entry.snapshot, false);
        self.undo.restore_undo(entry);
    }

    fn restore_snapshot(
        &mut self,
        invoking: EditorId,
        snapshot: &Option<crate::undo::CaretSnapshot>,
        undoing: bool,
    ) {
        let Some(snapshot) = snapshot else {
            return;
        };
        let carets = match undoing {
            true => snapshot.before.clone(),
            false => snapshot.after.clone(),
        };
        let target = match self.editors.contains_key(&snapshot.editor) {
            true => snapshot.editor,
            false => invoking,
        };
        self.set_carets(target, carets);
    }

    pub fn clear_undo_history(&mut self) {
        self.undo.reset();
    }

    /// Applies the operation. Returns the hard lines whose style the
    /// edit's deletions changed by cutting a decoration (see
    /// `Markup::edit`): the document's own editors have them damaged
    /// already; a caller keeping a layout of its own damages them
    /// itself.
    pub fn edit(
        &mut self,
        operation: &Operation,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Vec<Range<u32>> {
        self.edit_as(
            crate::edit_log::EditIdentity::mint(),
            operation,
            store,
            ui,
            theme,
            fx,
        )
    }

    pub(crate) fn edit_as(
        &mut self,
        identity: crate::edit_log::EditIdentity,
        operation: &Operation,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Vec<Range<u32>> {
        self.edit_with(identity, Provenance::Ours, operation, store, ui, theme, fx)
    }

    pub fn edit_shared(
        &mut self,
        identity: crate::edit_log::EditIdentity,
        operation: &Operation,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Vec<Range<u32>> {
        self.edit_with(
            identity,
            Provenance::Shared,
            operation,
            store,
            ui,
            theme,
            fx,
        )
    }

    fn edit_with(
        &mut self,
        identity: crate::edit_log::EditIdentity,
        provenance: Provenance,
        operation: &Operation,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Vec<Range<u32>> {
        // THE applicability contract: an operation covers this text
        // EXACTLY or it does not apply. `Text::edit` clamps, so a
        // mismatched operation would not crash here — it would
        // silently corrupt the text and desync every reader (markup,
        // diffs, sync). Producers own their trailing retain; there is
        // no padding at this door. An EMPTY operation is the explicit
        // no-op and applies nowhere.
        if operation.is_empty() {
            return Vec::new();
        }
        let byte_count = crate::text_cursor::byte_count(&self.text);
        if operation.old_len() != byte_count {
            debug_assert!(
                false,
                "an inapplicable edit reached the door: operation over {} bytes, text is {}",
                operation.old_len(),
                byte_count,
            );
            eprintln!(
                "[editor] DROPPED an inapplicable edit: operation over {} bytes, text is {}",
                operation.old_len(),
                byte_count,
            );
            return Vec::new();
        }
        let restyled = self.edit_substance(operation, identity, provenance);
        let byte_count = crate::text_cursor::byte_count(&self.text);

        for id in self.editors.keys().copied().collect::<Vec<_>>() {
            // A bounded editor's carets stay inside its window — the
            // fragment moves with the edit, a caret transformed with
            // a left bias at the window's start does not (the
            // 2026-10-26 property finding).
            let window = match self.editors.get(&id) {
                Some(state) => self.editor_window(state),
                None => continue,
            };
            let Some(editor) = self.editors.get_mut(&id) else {
                continue;
            };
            // The viewport anchor, from RETAINED state (the widget's
            // Viewport report): captured against the pre-edit layout,
            // resolved after the bounded repair below.
            let door = editor
                .viewport
                .as_ref()
                .map(|viewport| viewport.start)
                .and_then(|top| {
                    (top > Pt(0.25)).then(|| {
                        let byte = editor.layout.byte_at_y(top);
                        (byte, top - editor.layout.height_before(byte), top)
                    })
                });
            let mut repair_start = editor.layout.edit(&operation);
            for line in &restyled {
                repair_start = repair_start.min(editor.layout.mark_modified_in(line.clone()));
            }
            editor.carets = editor.carets.transformed(&operation).clamped(&window);

            editor.marked = editor
                .marked
                .take()
                .map(|range| EditLog::transform_range(range, &operation));

            // The hovered link is pointer-derived; an edit may retire
            // the span entirely, so drop it and let the next hit test
            // re-resolve against the fresh parse.
            editor.hovered_link = None;

            if let Some(key) = editor.bounds {
                let window = self
                    .fragments
                    .get(&key.set)
                    .and_then(|tree| tree.find_by_id(&key.key))
                    .map(|entry| entry.range.clone())
                    .unwrap_or(0..0);
                if let Some(from) = editor.layout.set_window(Some(window)) {
                    repair_start = repair_start.min(from);
                }
            }
            let extras = Self::view_extras(&self.markups, editor);
            let width = editor.layout.layout_width();
            {
                let measure = crate::markup::InlayMeasure { width, store, ui };
                editor.layout.repair_layout_bounded(
                    &self.text,
                    crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                    measure,
                    theme,
                    repair_start,
                    editor.sync_budget(),
                );
            }
            if let Some((byte, dy, was)) = door {
                let byte = EditLog::transform_range(byte..byte, &operation)
                    .start
                    .min(byte_count);
                let fresh = editor.layout.height_before(byte) + dy;
                if (fresh - was).abs() > Pt(0.25) {
                    editor.settle_to = Some(fresh);
                    fx.settle();
                }
            }
        }

        // The unhide overlay follows the caret's hard line, and the
        // edit moved both. Caret commands refresh it themselves; a
        // raw edit (docsync, undo, a sibling editor) must too — the
        // 2026-10-26 property finding: newlines landing inside the
        // caret's line left the neighbours' syntax revealed.
        for id in self.editors.keys().copied().collect::<Vec<_>>() {
            self.refresh_unhide(id, store, ui, theme);
        }

        self.pending_repairs(fx);
        restyled
    }

    fn clamped_carets(&self, editor: EditorId) -> Option<crate::caret::MultiCaret> {
        let state = self.editors.get(&editor)?;
        let window = self.editor_window(state);
        Some(state.carets.clamped(&window))
    }

    fn clamped_caret(&self, editor: EditorId) -> Option<u32> {
        Some(self.clamped_carets(editor)?.primary().offset())
    }

    fn editor_window(&self, state: &Editor) -> Range<u32> {
        let byte_count = crate::text_cursor::byte_count(&self.text);
        match state.bounds {
            Some(key) => self
                .fragment_range(key)
                .map(|range| range.start.min(byte_count)..range.end.min(byte_count))
                .unwrap_or(0..0),
            None => 0..byte_count,
        }
    }

    pub fn caret_byte(&self, editor: EditorId) -> u32 {
        self.editors
            .get(&editor)
            .map_or(0, |editor| editor.carets.primary().offset())
    }

    pub fn reveal_pending(&self, editor: EditorId) -> bool {
        self.editors.get(&editor).is_some_and(|state| state.reveal)
    }

    pub fn reveal_at(
        &mut self,
        editor: EditorId,
        byte: u32,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        self.set_caret(editor, byte);
        if let Some(state) = self.editors.get_mut(&editor) {
            state.reveal = true;
        }
        if self.refresh_unhide(editor, store, ui, theme) {
            self.pending_repairs(fx);
        }
    }

    pub fn reveal_selecting(
        &mut self,
        editor: EditorId,
        range: Range<u32>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        self.set_carets(
            editor,
            crate::caret::MultiCaret::one(crate::caret::Caret::selecting(range.start, range.end)),
        );
        if let Some(state) = self.editors.get_mut(&editor) {
            state.reveal = true;
        }
        if self.refresh_unhide(editor, store, ui, theme) {
            self.pending_repairs(fx);
        }
    }

    /// `reveal_at`, but the scroll positions INSTANTLY instead of
    /// gliding — for an editor whose pane was not on screen when the
    /// navigation happened (a fresh mount).
    pub fn reveal_at_instant(
        &mut self,
        editor: EditorId,
        byte: u32,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        self.reveal_at(editor, byte, store, ui, theme, fx);
        if let Some(state) = self.editors.get_mut(&editor) {
            state.reveal_jump = true;
        }
    }

    pub(crate) fn reveal_jump(&self, editor: EditorId) -> bool {
        self.editors
            .get(&editor)
            .is_some_and(|state| state.reveal_jump)
    }

    pub fn cancel_reveal(&mut self, editor: EditorId) {
        if let Some(state) = self.editors.get_mut(&editor) {
            state.reveal = false;
            state.reveal_jump = false;
        }
    }

    pub fn viewport(&self, editor: EditorId) -> Option<std::ops::Range<Pt>> {
        self.editor(editor).viewport.clone()
    }

    #[cfg(test)]
    pub(crate) fn extras_vec(&self, editor: EditorId) -> Vec<&Markup> {
        Self::view_extras(&self.markups, self.editor(editor))
            .into_iter()
            .map(|(_, markup)| markup)
            .collect()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn extras_keyed(&self, editor: EditorId) -> Vec<(MarkupId, &Markup)> {
        Self::view_extras(&self.markups, self.editor(editor))
    }

    pub(crate) fn markup_refs(&self, ids: &[MarkupId]) -> Vec<(MarkupId, &Markup)> {
        ids.iter()
            .filter_map(|id| self.markups.get(id).map(|markup| (*id, markup)))
            .collect()
    }

    pub fn set_caret(&mut self, editor: EditorId, byte: u32) {
        self.set_carets(editor, crate::caret::MultiCaret::single(byte));
    }

    pub fn focus(&self, editor: EditorId) -> EditorFocus {
        self.editors
            .get(&editor)
            .map_or(EditorFocus::None, |editor| editor.focus)
    }

    pub fn set_focus(&mut self, editor: EditorId, focus: EditorFocus) {
        if let Some(editor) = self.editors.get_mut(&editor) {
            editor.focus = focus;
        }
    }

    pub fn set_placeholder(
        &mut self,
        editor: EditorId,
        placeholder: impl Into<Arc<str>>,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) {
        let text = placeholder.into();
        let Some(width) = self
            .editors
            .get(&editor)
            .map(|editor| editor.layout.layout_width())
        else {
            return;
        };
        let style = self
            .editors
            .get(&editor)
            .and_then(|editor| editor.input_style);
        let height = crate::shaped_line::ShapedLine::placeholder(
            &text,
            style,
            theme.part(crate::theme::InkChrome::KEY).placeholder.0,
            ui,
            theme,
            width,
            Pt::ZERO,
        )
        .layout_height(theme);
        if let Some(editor) = self.editors.get_mut(&editor) {
            editor.placeholder = Some(EditorPlaceholder { text, height });
        }
    }

    /// Mark an editor as an INPUT wearing `style` (the covering style
    /// its markup carries): its placeholder shapes with it and its
    /// caret draws live.
    pub fn mark_input(&mut self, editor: EditorId, style: crate::theme::StyleId) {
        if let Some(editor) = self.editors.get_mut(&editor) {
            editor.input_style = Some(style);
        }
    }

    pub fn layout_width(&self, editor: EditorId) -> Pt {
        self.editors
            .get(&editor)
            .map_or(Pt::ZERO, |editor| editor.layout.layout_width())
    }

    pub fn softwrap(&self, editor: EditorId) -> bool {
        self.editors.get(&editor).is_none_or(|state| state.softwrap)
    }

    pub(crate) fn reported_width(&self, editor: EditorId) -> Pt {
        self.editors
            .get(&editor)
            .map_or(Pt::ZERO, |state| state.target_width)
    }

    pub fn max_width(&self, editor: EditorId) -> Pt {
        self.editors
            .get(&editor)
            .map_or(Pt::ZERO, |state| state.layout.max_width())
    }

    pub fn scroll_x(&self, editor: EditorId) -> Pt {
        self.editors
            .get(&editor)
            .map_or(Pt::ZERO, |state| state.scroll_x)
    }

    pub fn content_height(&self, editor: EditorId) -> Pt {
        self.editors.get(&editor).map_or(Pt::ZERO, |editor| {
            let laid = editor.layout.height();
            if self.text.byte_count() == 0 {
                laid.max(
                    editor
                        .placeholder
                        .as_ref()
                        .map_or(Pt::ZERO, |placeholder| placeholder.height),
                )
            } else {
                laid
            }
        })
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn visible_damage(&self, editor: EditorId, top: Pt, bottom: Pt) -> bool {
        self.editors.get(&editor).is_some_and(|editor| {
            let visible =
                editor.layout.byte_at_y(top)..editor.layout.byte_at_y(bottom).saturating_add(1);
            editor.layout.damage_intersects(visible)
        })
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn first_visible_byte(&self, editor: EditorId, y: Pt) -> u32 {
        self.editors
            .get(&editor)
            .map_or(0, |editor| editor.layout.byte_at_y(y))
    }

    pub fn height_before(&self, editor: EditorId, byte: u32) -> Pt {
        self.editors
            .get(&editor)
            .map_or(Pt::ZERO, |editor| editor.layout.height_before(byte))
    }

    /// Where the settle pulse should re-aim this editor's viewport,
    /// if a height mutation above it left a correction pending
    /// (docs/editor/viewport-preservation.md §3).
    pub(crate) fn settle_target(&self, editor: EditorId) -> Option<Pt> {
        self.editors.get(&editor)?.settle_to
    }

    /// A traversal re-observed the viewport top: keep the retained
    /// viewport honest (the full paint report stays throttled) and
    /// drop any pending correction — the observed move supersedes it
    /// (docs/editor/viewport-preservation.md §3.1).
    pub(crate) fn note_viewport_top(&mut self, editor: EditorId, top: Pt) {
        let Some(state) = self.editors.get_mut(&editor) else {
            return;
        };
        let height = state
            .viewport
            .as_ref()
            .map(|viewport| viewport.end - viewport.start)
            .unwrap_or(Pt::ZERO);
        state.viewport = Some(top..top + height);
        state.settle_to = None;
    }

    pub fn document_layout(
        &self,
        editor: EditorId,
    ) -> Option<&crate::document_layout::DocumentLayout> {
        self.editors.get(&editor).map(|editor| &editor.layout)
    }

    pub fn find_misaligned_boundary(&self, editor: EditorId) -> Option<u32> {
        self.editors
            .get(&editor)?
            .layout
            .find_misaligned_boundary(self.text())
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn apply_syntax(
        &mut self,
        root: Syntax,
        sites: &[SyntaxSite],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        self.install_syntax(root, sites);
        let byte_count = crate::text_cursor::byte_count(&self.text);
        for id in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(editor) = self.editors.get_mut(&id) else {
                continue;
            };
            editor.layout.mark_modified_in(0..byte_count);
        }
        self.repair_damaged_viewports(store, ui, theme, fx)
    }

    pub fn apply_reparse_outcome(
        &mut self,
        outcome: ReparseOutcome,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> Option<Vec<Range<u32>>> {
        let probe = crate::env_flags::landing_probe();
        let started = std::time::Instant::now();
        let invalidated = self.splice_reparse(outcome)?;
        {
            let spliced = started.elapsed();
            for id in self.editors.keys().copied().collect::<Vec<_>>() {
                let Some(editor) = self.editors.get_mut(&id) else {
                    continue;
                };
                for range in &invalidated {
                    editor.layout.mark_modified_in(range.clone());
                }
            }
            let marked = started.elapsed();
            self.repair_damaged_viewports(store, ui, theme, fx);
            if probe {
                eprintln!(
                    "[landing] splice={:.2}ms mark={:.2}ms repair={:.2}ms ranges={}",
                    spliced.as_secs_f64() * 1000.0,
                    (marked - spliced).as_secs_f64() * 1000.0,
                    started.elapsed().saturating_sub(marked).as_secs_f64() * 1000.0,
                    invalidated.len(),
                );
            }
        }
        Some(invalidated)
    }

    pub(crate) fn repair_landable(
        &self,
        repaired: &RepairedLayout,
        theme: &crate::theme::Theme,
    ) -> bool {
        let Some(editor) = self.editors.get(&repaired.editor) else {
            return false;
        };
        editor.layout.layout_width() == repaired.width
            && repaired.revision == self.revision()
            && repaired.markup_generation == self.markup_generation()
            && Self::repair_theme_lands(&editor.layout, repaired, theme)
    }

    /// A repaired layout wears the theme the BackgroundLayout shaped it under.
    /// It lands when that is the standing layout's theme (a repair, or
    /// a half riding a pair landing unchanged) — or the theme the app
    /// wears NOW: for an editor that never paints (the halves behind a
    /// deferred inline face) that landing IS its retheme. Refusing it
    /// against the standing layout's stale name — the old rule — left
    /// `repair_pending` set, so the lane relaunched off every refused
    /// landing, forever (the Oct 30 2026 repair storm: two chat diff
    /// cells, ~2k batches/s). A layout shaped under a theme that is
    /// neither — captured before a switch, landing after — is stale
    /// and waits: the lane recaptures under the current theme.
    fn repair_theme_lands(
        standing: &crate::document_layout::DocumentLayout,
        repaired: &RepairedLayout,
        theme: &crate::theme::Theme,
    ) -> bool {
        let shaped = repaired.layout.shaped_theme();
        shaped.is_empty()
            || standing.shaped_theme().is_empty()
            || shaped == standing.shaped_theme()
            || shaped == theme.name()
    }

    /// `apply_repair` with the viewport door around it: capture the
    /// anchored byte against the OLD layout, land the repair, note
    /// where the anchor went. Returns whether a correction is now
    /// pending (docs/editor/viewport-preservation.md §5).
    pub fn apply_repair_anchored(
        &mut self,
        repaired: RepairedLayout,
        theme: &crate::theme::Theme,
    ) -> bool {
        let id = repaired.editor;
        let door = self.editors.get(&id).and_then(|editor| {
            let top = editor.viewport.as_ref()?.start;
            (top > Pt(0.25)).then(|| {
                let byte = editor.layout.byte_at_y(top);
                (byte, top - editor.layout.height_before(byte), top)
            })
        });
        self.apply_repair(repaired, theme);
        let (Some((byte, dy, was)), Some(editor)) = (door, self.editors.get_mut(&id)) else {
            return false;
        };
        let fresh = editor.layout.height_before(byte) + dy;
        if (fresh - was).abs() > Pt(0.25) {
            editor.settle_to = Some(fresh);
            return true;
        }
        false
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn apply_repair(&mut self, repaired: RepairedLayout, theme: &crate::theme::Theme) {
        let revision = self.revision();
        let markup_generation = self.markup_generation();
        let Some(editor) = self.editors.get_mut(&repaired.editor) else {
            return;
        };
        if editor.layout.layout_width() != repaired.width
            || repaired.revision != revision
            || repaired.markup_generation != markup_generation
        {
            if crate::env_flags::trace_repair() {
                eprintln!(
                    "[repair] DISCARD width {} vs {}, rev {} vs {revision}, gen {} vs {markup_generation}",
                    repaired.width,
                    editor.layout.layout_width(),
                    repaired.revision,
                    repaired.markup_generation,
                );
            }
            return;
        }

        if !Self::repair_theme_lands(&editor.layout, &repaired, theme) {
            if crate::env_flags::trace_repair() {
                eprintln!(
                    "[repair] DISCARD stale theme {:?}: standing {:?}, current {:?}",
                    repaired.layout.shaped_theme(),
                    editor.layout.shaped_theme(),
                    theme.name()
                );
            }
            return;
        }
        if crate::env_flags::trace_repair() {
            eprintln!(
                "[repair] APPLY editor={:?} height={}",
                repaired.editor,
                repaired.layout.height(),
            );
        }

        let mut incoming = repaired.layout;
        if let Some(stale) = editor.layout.take_stale_for_swap() {
            incoming.note_swap_fold(stale);
        }
        editor.layout = incoming;
    }

    pub(crate) fn take_healed(&mut self, editor: EditorId) -> Option<Range<u32>> {
        self.editors.get_mut(&editor)?.layout.take_healed()
    }

    pub(crate) fn take_swap_fold(&mut self, editor: EditorId) -> Option<Range<u32>> {
        self.editors.get_mut(&editor)?.layout.take_swap_fold()
    }

    pub fn resize(
        &mut self,
        editor: EditorId,
        width: Pt,
        anchor_byte: u32,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) -> bool {
        let byte_count = crate::text_cursor::byte_count(&self.text);
        let Some(state) = self.editors.get_mut(&editor) else {
            return false;
        };
        state.target_width = width;

        let width = match state.softwrap {
            true => width,
            false => NOWRAP_LAYOUT_WIDTH,
        };
        if state.layout.layout_width() == width {
            return false;
        }

        if crate::env_flags::trace_resize() {
            eprintln!(
                "[resize] editor={editor:?} {} -> {width} anchor={anchor_byte}",
                state.layout.layout_width()
            );
        }
        // A rewrap moves EVERY height: capture the viewport anchor
        // against the old wrap, resolve against the new one
        // (docs/editor/viewport-preservation.md §5).
        let door = state
            .viewport
            .as_ref()
            .map(|viewport| viewport.start)
            .and_then(|top| {
                (top > Pt(0.25)).then(|| {
                    let byte = state.layout.byte_at_y(top);
                    (byte, top - state.layout.height_before(byte), top)
                })
            });
        state.layout.mark_modified_in(0..byte_count);
        let extras = Self::view_extras(&self.markups, state);
        {
            let measure = crate::markup::InlayMeasure { width, store, ui };
            state.layout.repair_layout_bounded(
                &self.text,
                crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                measure,
                theme,
                anchor_byte.min(byte_count),
                state.sync_budget(),
            );
        }
        if let Some((byte, dy, was)) = door {
            let fresh = state.layout.height_before(byte) + dy;
            if (fresh - was).abs() > Pt(0.25) {
                state.settle_to = Some(fresh);
                fx.settle();
            }
        }
        self.pending_repairs(fx);
        true
    }

    pub fn retheme_editor(
        &mut self,
        editor: EditorId,
        anchor: u32,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let byte_count = crate::text_cursor::byte_count(&self.text);
        self.note_markup_change(None);
        if let Some(state) = self.editors.get_mut(&editor) {
            let door = state
                .viewport
                .as_ref()
                .map(|viewport| viewport.start)
                .and_then(|top| {
                    (top > Pt(0.25)).then(|| {
                        let byte = state.layout.byte_at_y(top);
                        (byte, top - state.layout.height_before(byte), top)
                    })
                });
            state.layout.mark_modified_in(0..byte_count);
            let extras = Self::view_extras(&self.markups, state);
            let width = state.layout.layout_width();
            {
                let measure = crate::markup::InlayMeasure { width, store, ui };
                state.layout.repair_layout_bounded(
                    &self.text,
                    crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                    measure,
                    theme,
                    anchor.min(byte_count),
                    state.sync_budget(),
                );
            }
            if let Some((byte, dy, was)) = door {
                let fresh = state.layout.height_before(byte) + dy;
                if (fresh - was).abs() > Pt(0.25) {
                    state.settle_to = Some(fresh);
                    fx.settle();
                }
            }
        }
        self.pending_repairs(fx)
    }

    pub fn perform_inlay(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        editor: EditorId,
        key: InlayKey,
        command: InlayCommand,
        take_focus: bool,
        fx: &mut EditorEffects<'_>,
    ) {
        let theme = &crate::env::Themes::of(store);
        if take_focus {
            if crate::env_flags::focus_trace() && self.focus(editor) != EditorFocus::Inlay(key) {
                let label = if let Some(before) =
                    command.downcast_ref::<crate::before_inlay::BeforeCommand>()
                {
                    match before {
                        crate::before_inlay::BeforeCommand::Editor(inner) => {
                            format!("Before(Editor::{})", editor_command_label(inner))
                        }
                        crate::before_inlay::BeforeCommand::Rewrap(_) => "Before(Rewrap)".into(),
                        crate::before_inlay::BeforeCommand::Tick(_) => "Before(Tick)".into(),
                    }
                } else {
                    command.to_string()
                };
                eprintln!("[focus-trace] host {editor:?} -> Inlay({key:?}) via {label}",);
            }
            self.set_focus(editor, EditorFocus::Inlay(key));
        }
        let (performed, edit) = fx.scope(
            move |command| EditorCommand::Inlay { key, command },
            |fx| self.perform_inlay_raw(store, ui, key, command, fx),
        );

        if let Some(operation) = edit {
            // An inlay's write-through speaks document-absolute
            // offsets but cannot see the document's length — its tail
            // retain completes HERE, in the same synchronous hop, over
            // the exact text it edited. An operation past the end is a
            // bug, never clamped.
            let byte_count = crate::text_cursor::byte_count(&self.text);
            if operation.old_len() > byte_count {
                debug_assert!(false, "an inlay edit ran past its document");
                eprintln!(
                    "[editor] DROPPED an inlay edit past its document: operation over {} bytes, text is {}",
                    operation.old_len(),
                    byte_count,
                );
            } else {
                let completed = Operation::from_ops(
                    operation.iter().chain(
                        (operation.old_len() < byte_count)
                            .then(|| Op::Retain(byte_count - operation.old_len())),
                    ),
                );
                self.edit(&completed, store, ui, theme, fx);
                if take_focus {
                    self.set_focus(editor, EditorFocus::Inlay(key));
                }
            }
        }
        if let Some((range, mode)) = performed {
            self.repair_editors(
                crate::markup::inlay_repair_span(mode, &range),
                store,
                ui,
                theme,
                fx,
            );
        }
    }

    /// The view of a postline takes a command
    /// (docs/editor/postline.md). The markup holds the new view. No
    /// focus moves and no line is laid again: a postline takes no
    /// part in the layout.
    fn perform_postline(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        key: InlayKey,
        command: InlayCommand,
        fx: &mut EditorEffects<'_>,
    ) {
        if self.markup_of(key.layer).is_some() {
            fx.scope(
                move |command| EditorCommand::Postline { key, command },
                |fx| {
                    self.with_markup_mut(key.layer, |markup| {
                        markup.perform_postline(store, ui, key.key, command, fx)
                    })
                },
            );
        }
    }

    pub fn swap_inlay(&mut self, key: InlayKey, range: Range<u32>, inlay: Inlay) {
        let mut span = crate::markup::inlay_repair_span(inlay.mode(), &range);
        if let MarkupLayer::Markup(markup_id) = key.layer {
            if let Some((old, mode)) = self
                .markups
                .get(&markup_id)
                .and_then(|markup| markup.inlay_interval(key.key))
            {
                let old = crate::markup::inlay_repair_span(mode, &old);
                span = span.start.min(old.start)..span.end.max(old.end);
            }
        }
        self.note_markup_change(Some(&[span]));
        self.with_markup_mut(key.layer, |markup| {
            markup.replace_inlay(key.key, range, inlay);
        });
    }

    #[doc(hidden)]
    pub fn replace_inlay(
        &mut self,
        key: InlayKey,
        range: Range<u32>,
        inlay: Inlay,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let mut span = crate::markup::inlay_repair_span(inlay.mode(), &range);
        if let MarkupLayer::Markup(markup_id) = key.layer {
            if let Some((old, mode)) = self
                .markups
                .get(&markup_id)
                .and_then(|markup| markup.inlay_interval(key.key))
            {
                let old = crate::markup::inlay_repair_span(mode, &old);
                span = span.start.min(old.start)..span.end.max(old.end);
            }
        }
        self.swap_inlay(key, range, inlay);
        self.repair_editors(span, store, ui, theme, fx)
    }

    pub(crate) fn repair_visible_damage(
        &mut self,
        editor: EditorId,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(state) = self.editors.get_mut(&editor) else {
            return;
        };
        let Some(viewport) = state.viewport.clone() else {
            return;
        };
        let visible = state.layout.byte_at_y(viewport.start)
            ..state.layout.byte_at_y(viewport.end).saturating_add(1);
        if !state.layout.damage_intersects(visible.clone()) {
            return;
        }
        let Some(start) = state.layout.repair_pending_at_or_after(visible.start) else {
            return;
        };
        let extras = Self::view_extras(&self.markups, state);
        let width = state.layout.layout_width();
        {
            let measure = crate::markup::InlayMeasure { width, store, ui };
            state.layout.repair_layout_bounded(
                &self.text,
                crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                measure,
                theme,
                start,
                state.sync_budget(),
            );
        }
        self.pending_repairs(fx)
    }

    fn repair_damaged_viewports(
        &mut self,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        for id in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(editor) = self.editors.get_mut(&id) else {
                continue;
            };

            // UI-thread shaping is bound to the VISIBLE band. An
            // editor that never painted has no viewport and nothing a
            // user can see go stale — its damage rides the background
            // lanes (`pending_repairs` for plain editors, the pair
            // lane for pair-managed halves). Damage outside the band
            // defers the same way: a landing that dresses a whole
            // document must not shape the whole document under the
            // frame. (It used to: the no-viewport fallback shaped
            // 4000px from byte 0 per editor — a diff landing on a
            // canvas dropped frames exactly there.)
            let Some(viewport) = editor.viewport.clone() else {
                continue;
            };
            let anchor = editor.layout.byte_at_y(viewport.start);
            let band_end = editor.layout.byte_at_y(viewport.end);
            let Some(pending) = editor.layout.repair_pending_at_or_after(anchor) else {
                continue;
            };
            if pending > band_end {
                continue;
            }
            let extras = Self::view_extras(&self.markups, editor);
            let width = editor.layout.layout_width();
            {
                let measure = crate::markup::InlayMeasure { width, store, ui };
                editor.layout.repair_layout_bounded(
                    &self.text,
                    crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                    measure,
                    theme,
                    pending,
                    editor.sync_budget(),
                );
            }
        }
        self.pending_repairs(fx)
    }

    fn repair_editors(
        &mut self,
        span: Range<u32>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        self.repair_editors_many(&[span], store, ui, theme, fx)
    }

    /// Repair after a BATCH of modified spans: every span is marked on
    /// every editor, but each editor runs ONE bounded synchronous pass
    /// (from the earliest span, its sync budget) — the rest of the
    /// damage rides the standing background road (`pending_repairs` →
    /// RepairEffect on the worker, and the paint-band repair). A pass
    /// per span shaped a sync budget PER CARD when a diff face expanded
    /// its before-cards — O(cards × band) on the UI thread, the freeze.
    fn repair_editors_many(
        &mut self,
        spans: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        for id in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(editor) = self.editors.get_mut(&id) else {
                continue;
            };
            let mut repair_start: Option<u32> = None;
            for span in spans {
                let start = editor.layout.mark_modified_in(span.clone());
                repair_start = Some(match repair_start {
                    Some(standing) => standing.min(start),
                    None => start,
                });
            }
            let Some(repair_start) = repair_start else {
                continue;
            };
            let extras = Self::view_extras(&self.markups, editor);
            let width = editor.layout.layout_width();
            {
                let measure = crate::markup::InlayMeasure { width, store, ui };
                editor.layout.repair_layout_bounded(
                    &self.text,
                    crate::markup::OverlaidMarkup::new(syntax_markup(&self.syntax), &extras),
                    measure,
                    theme,
                    repair_start,
                    editor.sync_budget(),
                );
            }
        }
        self.pending_repairs(fx)
    }

    fn pending_repairs(&mut self, fx: &mut EditorEffects<'_>) {
        let plain = self
            .editors
            .iter()
            .filter(|(_, editor)| !editor.pair_managed);
        let effect = RepairEffect::collect(self, plain);
        if let Some(effect) = effect {
            if crate::env_flags::trace_repair() {
                eprintln!("[repair] LAUNCH {} editors", effect.editor_count());
            }

            fx.relaunch(&mut self.repair_token, effect);
        }
    }

    pub fn substance(&self) -> Document {
        let mut document = self.clone();
        document.editors = rpds::HashTrieMapSync::new_sync();
        document
    }

    pub fn carets(&self, editor: EditorId) -> crate::caret::MultiCaret {
        self.editors
            .get(&editor)
            .map_or_else(|| crate::caret::MultiCaret::single(0), |e| e.carets.clone())
    }

    pub fn set_carets(&mut self, editor: EditorId, carets: crate::caret::MultiCaret) {
        let Some(state) = self.editors.get(&editor) else {
            return;
        };
        let window = self.editor_window(state);
        if let Some(state) = self.editors.get_mut(&editor) {
            state.carets = carets.clamped(&window);
        }
    }

    pub fn add_diff(&mut self, operation: Operation, base_revision: u64) -> crate::diff::DiffId {
        debug_assert_eq!(
            operation.new_len(),
            crate::text_cursor::byte_count(&self.text),
            "a live diff's new side must cover this document's text"
        );
        let id = crate::diff::DiffId::mint();
        // THE diff markup, derived FROM the operation
        // (`diff::hunk_markup` — the presentation stage, where
        // whitespace/word preferences will parameterize): View-scoped
        // (pane halves pick it — an ordinary editor's text stays
        // untinted) and projected onto the scroll track; the
        // normalize lane refreshes it from then on.
        let markup = MarkupId::mint();
        std::sync::Arc::make_mut(&mut self.markups)
            .insert(markup, crate::diff::hunk_markup(&operation, &self.text));
        self.scroll_stripe_generation += 1;
        self.diffs.insert_mut(
            id,
            crate::diff::Diff {
                operation,
                base_revision,
                markup,
                generation: 0,
                fold_bans: crate::diff::FoldBans::new(),
            },
        );
        id
    }

    /// Record a user fold reveal on the tracked diff: within `extent`
    /// (base coordinates) the banned set becomes `extent \ keep`, and
    /// every later fold derivation subtracts it. Pair-level state —
    /// it rides the `Diff` entry, not any view.
    pub(crate) fn ban_fold(
        &mut self,
        id: crate::diff::DiffId,
        extent: Range<u32>,
        keep: Range<u32>,
    ) {
        let Some(diff) = self.diffs.get(&id) else {
            return;
        };
        let mut diff = diff.clone();
        diff.ban_fold(extent, keep);
        self.diffs.insert_mut(id, diff);
    }

    /// Lands a normalize run's freshly derived diff markup
    /// (docs/editor/scroll-stripe.md §7): the worker derived it against
    /// `derived_at`; edits since then shift it home, and the swap
    /// damages exactly old ∪ new — the pane halves showing it repair,
    /// nobody else notices, and the flagged-entry bump wakes the
    /// scroll track.
    pub fn install_diff_markup(
        &mut self,
        id: crate::diff::DiffId,
        fresh: Markup,
        changed: Vec<Range<u32>>,
        derived_at: u64,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(diff) = self.diffs.get(&id) else {
            return;
        };
        let markup = diff.markup;
        let mut fresh = fresh;
        let mut changed = changed;
        if let Some(since) = self.log.compose_since(derived_at) {
            let mut view = self.text.view();
            fresh.edit(&since, &mut view, 0);
            for range in &mut changed {
                *range = EditLog::transform_range(range.clone(), &since);
            }
        }
        changed.retain(|range| range.start < range.end);
        EditLog::coalesce(&mut changed);
        self.replace_markup(markup, fresh, &changed, store, ui, theme, fx);
    }

    pub fn remove_diff(
        &mut self,
        id: crate::diff::DiffId,
        changed: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(diff) = self.diffs.get(&id) else {
            return;
        };
        let markup = diff.markup;
        // The markup leaves FIRST: `remove_markup`'s stripe-membership
        // check still sees the diff, so the generation bumps and the
        // track owes a clearing relaunch.
        self.remove_markup(markup, changed, store, ui, theme, fx);
        self.diffs.remove_mut(&id);
    }

    pub fn diff(&self, id: crate::diff::DiffId) -> Option<&crate::diff::Diff> {
        self.diffs.get(&id)
    }

    pub fn apply_diff_base_edits(&mut self, id: crate::diff::DiffId, base_log: &EditLog) -> bool {
        let Some(diff) = self.diffs.get(&id) else {
            return true;
        };
        if diff.base_revision == base_log.revision() {
            return true;
        }
        let mut diff = diff.clone();
        let current = diff.apply_base_edits(base_log);
        if current {
            self.diffs.insert_mut(id, diff);
        }
        current
    }

    pub fn install_normalized_diff(
        &mut self,
        id: crate::diff::DiffId,
        operation: Operation,
        base_revision: u64,
    ) -> bool {
        if operation.new_len() != crate::text_cursor::byte_count(&self.text) {
            debug_assert!(
                false,
                "a normalized diff must land rebased to the current text"
            );
            return false;
        }
        let Some(diff) = self.diffs.get(&id) else {
            return false;
        };
        let mut diff = diff.clone();
        diff.operation = operation;
        diff.base_revision = base_revision;
        diff.generation += 1;
        self.diffs.insert_mut(id, diff);
        true
    }

    pub fn add_markup(&mut self) -> MarkupId {
        let id = MarkupId::mint();
        std::sync::Arc::make_mut(&mut self.markups).insert(id, Markup::new());
        id
    }

    /// Allocates a View-scoped entry OWNED by the editor: shown on it,
    /// removed with it (the fold-markup recipe) — no dismantle
    /// bookkeeping owed anywhere else.
    pub fn add_owned_markup(&mut self, editor: EditorId) -> MarkupId {
        let id = self.add_markup();
        self.show_markup(editor, id);
        if let Some(state) = self.editors.get_mut(&editor) {
            state.owned_markups.push(id);
        }
        id
    }

    pub fn replace_markup(
        &mut self,
        id: MarkupId,
        replacement: Markup,
        changed: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        let Some(standing) = self.markups.get(&id) else {
            return;
        };

        let mut replacement = replacement;
        replacement.set_scope(standing.scope());
        if self.stripes_markup(id) {
            self.scroll_stripe_generation += 1;
        }
        std::sync::Arc::make_mut(&mut self.markups).insert(id, replacement);

        if changed.is_empty() {
            return;
        }
        self.reshape_markup_change(id, changed, store, ui, theme, fx)
    }

    pub fn remove_markup(
        &mut self,
        id: MarkupId,
        changed: &[Range<u32>],
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        fx: &mut EditorEffects<'_>,
    ) {
        if !self.markups.contains_key(&id) {
            return;
        }
        if !changed.is_empty() {
            self.reshape_markup_change(id, changed, store, ui, theme, fx);
        }
        if self.stripes_markup(id) {
            self.scroll_stripe_generation += 1;
        }
        std::sync::Arc::make_mut(&mut self.markups).remove(&id);
        for editor in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(state) = self.editors.get_mut(&editor) else {
                continue;
            };
            state.markups.retain(|markup| *markup != id);
            state.scroll_stripes.markups.retain(|markup| *markup != id);
        }

        self.note_markup_change(None);
    }

    pub fn show_markup(&mut self, editor: EditorId, id: MarkupId) {
        let shown = match self.editors.get_mut(&editor) {
            Some(state) if !state.markups.contains(&id) => {
                state.markups.push(id);
                true
            }
            _ => false,
        };
        if shown {
            self.note_markup_change(None);
        }
    }

    pub fn scroll_stripe_generation(&self) -> u64 {
        self.scroll_stripe_generation
    }

    /// Registers an entry as a scroll-stripe contributor for ONE
    /// editor's track (docs/editor/scroll-stripe.md) — the find-bar shape:
    /// beside the feature's own `show_markup` pick. THE stripes
    /// diff's markup registers the same way (the documents layer does
    /// it at track/enable time); a diff some other view holds — a
    /// split-diff panel's — never leaks onto a pane's track.
    pub fn mark_scroll_stripes(&mut self, editor: EditorId, id: MarkupId) {
        if !self.markups.contains_key(&id) {
            return;
        }
        let Some(state) = self.editors.get_mut(&editor) else {
            return;
        };
        if !state.scroll_stripes.markups.contains(&id) {
            state.scroll_stripes.markups.push(id);
            self.scroll_stripe_generation += 1;
        }
    }

    /// Registers an entry on EVERY stripe-enabled editor's track —
    /// the documents layer's door for THE stripes diff arriving while
    /// panes already show tracks.
    pub fn mark_scroll_stripes_on_enabled(&mut self, id: MarkupId) {
        let enabled: Vec<EditorId> = self
            .editors
            .iter()
            .filter(|(_, state)| state.scroll_stripes.enabled)
            .map(|(editor, _)| *editor)
            .collect();
        for editor in enabled {
            self.mark_scroll_stripes(editor, id);
        }
    }

    /// Unregisters an entry from every track — the stripes diff
    /// stepping down (untracked, or its record losing the stripes
    /// role while a panel still holds the diff itself).
    pub fn unmark_scroll_stripes(&mut self, id: MarkupId) {
        let mut left = false;
        for editor in self.editors.keys().copied().collect::<Vec<_>>() {
            let Some(state) = self.editors.get_mut(&editor) else {
                continue;
            };
            let before = state.scroll_stripes.markups.len();
            state.scroll_stripes.markups.retain(|markup| *markup != id);
            left |= state.scroll_stripes.markups.len() != before;
        }
        if left {
            self.scroll_stripe_generation += 1;
        }
    }

    /// Whether an entry projects onto any scroll track — registered
    /// on some editor's slot. Bounded by the handful of editors,
    /// never by the document.
    fn stripes_markup(&self, id: MarkupId) -> bool {
        self.editors
            .values()
            .any(|state| state.scroll_stripes.markups.contains(&id))
    }

    /// Opts an editor into the stripe track — pane editors only; value
    /// inputs, rows and fragments never derive and never mint.
    pub fn enable_scroll_stripes(&mut self, editor: EditorId) {
        if let Some(state) = self.editors.get_mut(&editor) {
            state.scroll_stripes.enabled = true;
        }
    }

    /// The sweep's early-out: something to project — or something
    /// STALE still painted (the last contributor left; the track owes
    /// one clearing relaunch) — and someone showing a track.
    pub fn wants_scroll_stripes(&self) -> bool {
        let contributors = self
            .editors
            .values()
            .any(|state| !state.scroll_stripes.markups.is_empty());
        let painted = self.editors.values().any(|state| {
            state
                .scroll_stripes
                .landed
                .as_ref()
                .is_some_and(|stripes| !stripes.segments.is_empty())
        });
        (contributors || painted)
            && self
                .editors
                .values()
                .any(|state| state.scroll_stripes.enabled)
    }

    pub fn scroll_stripes(
        &self,
        editor: EditorId,
    ) -> Option<std::sync::Arc<crate::scroll_stripe::ScrollStripes>> {
        self.editors
            .get(&editor)
            .and_then(|state| state.scroll_stripes.landed.clone())
    }

    /// The batch-tail sweep's per-document half: compare each enabled
    /// editor's fingerprint against its last launch and answer the
    /// owed relaunches. The caller pushes them through `fx.relaunch`
    /// and hands the fresh tokens back (`note_scroll_stripe_token`).
    pub fn scroll_stripe_launches(
        &mut self,
        theme: &crate::theme::Theme,
    ) -> Vec<crate::scroll_stripe::StripeLaunch> {
        let editors: Vec<EditorId> = self
            .editors
            .iter()
            .filter(|(_, state)| state.scroll_stripes.enabled)
            .map(|(id, _)| *id)
            .collect();
        let mut launches = Vec::new();
        for editor in editors {
            let Some(state) = self.editors.get(&editor) else {
                continue;
            };
            let stamp = crate::scroll_stripe::StripeStamp {
                revision: self.log.revision(),
                generation: self.scroll_stripe_generation,
                height_bits: state.layout.height().0.to_bits(),
                theme: theme.name_shared(),
            };
            if state.scroll_stripes.stamp.as_ref() == Some(&stamp) {
                continue;
            }
            // Only REGISTERED entries project: the editor's slot set,
            // holding its feature entries and THE stripes diff.
            let markups: Vec<Markup> = state
                .scroll_stripes
                .markups
                .iter()
                .filter_map(|id| self.markups.get(id).cloned())
                .collect();
            let layout = state.layout.clone();
            let Some(state) = self.editors.get_mut(&editor) else {
                continue;
            };
            state.scroll_stripes.serial += 1;
            state.scroll_stripes.stamp = Some(stamp);
            let work = crate::scroll_stripe::StripeWork {
                token: self.token,
                editor,
                serial: state.scroll_stripes.serial,
                markups,
                layout,
            };
            launches.push(crate::scroll_stripe::StripeLaunch {
                editor,
                effect: crate::scroll_stripe::ScrollStripeEffect { work },
                supersedes: state.scroll_stripes.token.take(),
            });
        }
        launches
    }

    pub fn note_scroll_stripe_token(
        &mut self,
        editor: EditorId,
        token: Option<imba::effect::CancellationToken>,
    ) {
        if let Some(state) = self.editors.get_mut(&editor) {
            state.scroll_stripes.token = token;
        }
    }

    pub(crate) fn apply_scroll_stripes(&mut self, outcome: crate::scroll_stripe::StripeOutcome) {
        if outcome.token != self.token {
            return;
        }
        let Some(state) = self.editors.get_mut(&outcome.editor) else {
            return;
        };
        if outcome.serial != state.scroll_stripes.serial {
            return;
        }
        state.scroll_stripes.landed = Some(outcome.stripes);
    }

    pub fn feature_markup(&self, id: MarkupId) -> Option<&Markup> {
        self.markups.get(&id)
    }

    pub fn document_scoped_markups(&self) -> impl Iterator<Item = (MarkupId, &Markup)> + '_ {
        self.markups
            .iter()
            .filter(|(_, markup)| markup.scope() == crate::markup::MarkupScope::Document)
            .map(|(id, markup)| (*id, markup))
    }

    pub fn window(&self, editor: EditorId) -> Range<u32> {
        match self.editors.get(&editor) {
            Some(state) => self.editor_window(state),
            None => 0..0,
        }
    }

    pub fn byte_at_point(
        &self,
        editor: EditorId,
        x: Pt,
        y: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Option<u32> {
        if !self.editors.contains_key(&editor) {
            return None;
        }
        self.caret_at_point_in(editor, x, y, Pt::ZERO, Pt::ZERO, Pt::ZERO, store, ui, theme)
    }
}

/// The hard lines holding `offsets` (ascending), each with its
/// newline, as damage ranges; the lines are distinct.
fn lines_holding(text: &Text, offsets: Vec<u32>) -> Vec<Range<u32>> {
    let mut view = text.view();
    let byte_count = view.byte_count();
    let mut lines: Vec<Range<u32>> = Vec::new();
    for at in offsets {
        let at = (at as usize).min(byte_count);
        if lines.last().is_some_and(|line| at < line.end as usize) {
            continue;
        }
        let line = view.line_at(at);
        let start = view.line_start_offset(line).min(u32::MAX as usize) as u32;
        let end = view.line_end_offset(line).min(u32::MAX as usize) as u32;
        // The trailing empty line is a range of no bytes; damaged
        // empty, it is reached from the byte before it.
        lines.push(start..end);
    }
    lines
}

fn syntax_markup(syntax: &Option<Syntax>) -> &Markup {
    syntax
        .as_ref()
        .map(|entry| &entry.markup)
        .unwrap_or_else(|| Markup::empty())
}

fn utf16_to_byte_in(s: &str, utf16: u32) -> u32 {
    let mut units = 0u32;
    for (byte, ch) in s.char_indices() {
        if units >= utf16 {
            return byte as u32;
        }
        units += ch.len_utf16() as u32;
    }
    s.len().min(u32::MAX as usize) as u32
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provenance {
    Ours,
    Shared,
}

fn editor_command_label(command: &crate::editor_view::EditorCommand) -> &'static str {
    use crate::editor_view::EditorCommand as E;
    match command {
        E::InsertText { .. } => "InsertText",
        E::Enter { .. } => "Enter",
        E::Click { .. } => "Click",
        E::Drag { .. } => "Drag",
        E::DragEnd => "DragEnd",
        E::Hover(_) => "Hover",
        E::HoverLink(_) => "HoverLink",
        E::FollowLink(_) => "FollowLink",
        E::Move { .. } => "Move",
        E::Viewport { .. } => "Viewport",
        E::ViewportTop(_) => "ViewportTop",
        E::ApplyRepair(_) => "ApplyRepair",
        E::ApplyReparse(_) => "ApplyReparse",
        E::ApplyEnrichment(_) => "ApplyEnrichment",
        E::ApplyScrollStripes(_) => "ApplyScrollStripes",
        E::Retheme { .. } => "Retheme",
        E::Inlay { .. } => "Inlay",
        E::SetMarkedText { .. } => "SetMarkedText",
        E::HorizontalScroll(_) => "HorizontalScroll",
        _ => "other",
    }
}
