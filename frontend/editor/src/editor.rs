// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::{
    ops::Range,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use gfx::Pt;
use imba::effect::Effects;

use crate::{
    caret::MultiCaret,
    document::{Document, FragmentKey},
    document_layout::DocumentLayout,
    editor_view::{EditorCommand, EditorFocus},
    markup::MarkupId,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EditorId(u64);

impl EditorId {
    pub(crate) fn surface_key(self) -> u64 {
        self.0
    }
}

impl EditorId {
    pub(crate) fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone)]
pub(crate) struct EditorPlaceholder {
    pub(crate) text: Arc<str>,

    pub(crate) height: Pt,
}

#[derive(Clone)]
pub struct Editor {
    pub(crate) layout: DocumentLayout,

    pub(crate) carets: MultiCaret,

    pub(crate) reveal: bool,
    /// The pending reveal positions INSTANTLY (Motion::Jump): set for
    /// a freshly mounted editor's first reveal — a pane that was not
    /// on screen must appear at its target, not glide there.
    pub(crate) reveal_jump: bool,

    pub(crate) markups: Vec<MarkupId>,

    pub(crate) owned_markups: Vec<MarkupId>,

    pub(crate) folds: Option<MarkupId>,

    pub(crate) before: Option<MarkupId>,

    pub(crate) bounds: Option<FragmentKey>,
    pub(crate) focus: EditorFocus,

    /// The seat's IDENTITY — the flat key the semantic walk hands to
    /// the layout fold; the widget born from this editor answers the
    /// IME ask by RECOGNIZING it (imba::focus::SeatKey). Clones share
    /// it: a persistent copy is the same logical editor.
    pub(crate) seat: imba::focus::SeatKey,

    pub(crate) softwrap: bool,

    pub(crate) scroll_x: Pt,

    pub(crate) target_width: Pt,

    pub(crate) viewport: Option<Range<Pt>>,

    pub(crate) marked: Option<Range<u32>>,

    /// The link span under a command-held pointer — first-class VIEW
    /// state, like `marked`: the viewport build styles it as a link
    /// and the shape cache keys on it; no markup is ever written for
    /// a hover. Set/cleared by `EditorCommand::HoverLink` on hit-test
    /// transitions only.
    pub(crate) hovered_link: Option<Range<u32>>,

    pub(crate) drag: Option<crate::caret::DragOrigin>,

    pub(crate) pair_managed: bool,

    pub(crate) placeholder: Option<EditorPlaceholder>,

    /// An INPUT editor's covering style (a query, a field): the
    /// placeholder shapes with it and the caret draws in the input's
    /// live ink. None for a document.
    pub(crate) input_style: Option<crate::theme::StyleId>,

    pub(crate) scroll_stripes: crate::scroll_stripe::StripeSlot,

    /// Where the viewport's anchored content sits AFTER a height
    /// mutation above it (docs/editor/viewport-preservation.md §3): set by
    /// the mutation doors from the RETAINED `viewport` report, read
    /// by the settle pulse, cleared when the next Viewport report
    /// lands. Absolute, so repeated pulses converge.
    pub(crate) settle_to: Option<Pt>,

    /// The editor's own assists: the completion popup, the hover
    /// card, the find bar — view state like the carets, so a clone
    /// of the editor carries them.
    pub(crate) completion: crate::completion::Completer,
    pub(crate) hover: crate::hover::Hover,
    pub(crate) find: Option<crate::find::FindBar>,

    /// What `@` completes against when the owner says so (a chat
    /// composer); otherwise the host's `Mentions` answers by
    /// location.
    pub(crate) mentions: Option<std::sync::Arc<crate::completion::MentionContext>>,
}

impl Editor {
    pub(crate) fn overlay(&self) -> MarkupId {
        self.owned_markups[0]
    }

    pub(crate) fn sync_budget(&self) -> Pt {
        self.viewport
            .as_ref()
            .map(|viewport| ((viewport.end - viewport.start) * 1.5).max(Pt(250.0)))
            .unwrap_or(crate::document_layout::SYNC_LAYOUT_HEIGHT)
    }

    pub(crate) fn new(
        content: &Document,
        markups: Vec<MarkupId>,
        owned_markups: Vec<MarkupId>,
        width: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
        bounds: Option<FragmentKey>,
        build: crate::document::EditorBuild,
    ) -> Self {
        debug_assert!(
            owned_markups.iter().all(|id| markups.contains(id)),
            "owned markups display on their own editor"
        );

        let globals: Vec<(crate::markup::MarkupId, &crate::markup::Markup)> = markups
            .iter()
            .filter_map(|id| content.feature_markup(*id).map(|markup| (*id, markup)))
            .chain(
                content
                    .document_scoped_markups()
                    .filter(|(id, _)| !markups.contains(id)),
            )
            .collect();

        let window = bounds.and_then(|key| content.fragment_range(key));
        let measure = crate::markup::InlayMeasure { width, store, ui };
        let layout = match build {
            crate::document::EditorBuild::Complete => DocumentLayout::build_complete(
                content.text(),
                crate::markup::OverlaidMarkup::new(content.markup(), &globals),
                measure,
                theme,
                window,
            ),
            crate::document::EditorBuild::Bounded => DocumentLayout::build(
                content.text(),
                crate::markup::OverlaidMarkup::new(content.markup(), &globals),
                measure,
                theme,
                window,
            ),

            crate::document::EditorBuild::Prebuilt(prebuilt) => {
                let mut layout = prebuilt;
                let _ = layout.set_window(window);
                layout
            }
        };
        Self {
            layout,
            markups,
            owned_markups,
            carets: MultiCaret::single(
                bounds
                    .and_then(|key| content.fragment_range(key))
                    .map_or(0, |range| range.start),
            ),
            reveal: false,
            reveal_jump: false,
            folds: None,
            before: None,
            bounds,
            focus: EditorFocus::Text,
            seat: imba::focus::SeatKey::mint(),
            softwrap: true,
            scroll_x: Pt::ZERO,
            target_width: width,
            viewport: None,
            marked: None,
            hovered_link: None,
            drag: None,
            pair_managed: false,
            placeholder: None,
            input_style: None,
            scroll_stripes: crate::scroll_stripe::StripeSlot::default(),
            settle_to: None,
            completion: Default::default(),
            hover: Default::default(),
            find: None,
            mentions: None,
        }
    }
}

pub type EditorEffects<'a> = Effects<'a, EditorCommand>;
