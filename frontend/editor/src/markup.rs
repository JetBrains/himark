// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::theme::ThemeStyles as _;
use crate::theme::{StyleId, TextAttributes};

use std::{ops::Range, sync::Arc};

use gfx::{Pt, Size};
use imba::{
    arena::Arena, constraints::Constraints, dyn_view::DynCommand, store::Store, ui::UiCtx, Thunk,
    View,
};
use intervals::{Interval, IntervalQuery, Intervals, Order};
use operation::{op::Op, operation::Operation};

pub(crate) fn interval_steps(
    operation: &Operation,
) -> impl Iterator<Item = intervals::EditStep> + '_ {
    operation.iter().map(|op| match op {
        Op::Retain(len) => intervals::EditStep::Retain(len),
        Op::Insert(text) => intervals::EditStep::Insert(text.len() as u32),
        Op::Delete(text) => intervals::EditStep::Delete(text.len() as u32),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct MarkupId(pub(crate) u64);

impl MarkupId {
    pub fn mint() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct IntervalId(pub(crate) u32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkupScope {
    View,
    Document,
}

#[derive(Clone)]
pub struct Markup {
    /// The BULK lane: plain styled spans — a syntax highlighter puts
    /// tens of thousands here. Nothing structural lives in it, and
    /// nothing looks one up by key: it is written whole and deleted by
    /// RANGE. So it carries NO key index — neither the key map nor the
    /// parent map, which together were 186 of the 224 bytes a span
    /// used to cost (`intervals::tests::cost`).
    styles: Intervals<IntervalId, Decoration, intervals::Keyless<IntervalId>>,

    /// The STRUCTURE lane: inlays, hidden/unhide, alignment and the
    /// nested-syntax mounts — low cardinality, and the only tree the
    /// line-shaping and inlay queries ever touch.
    shape: Intervals<IntervalId, Decoration>,
    next_key: u32,

    scope: MarkupScope,

    syntaxes: rpds::HashTrieMapSync<SyntaxId, Syntax>,

    has_inlays: bool,

    /// Whether the structure lane holds a postline. The per-line
    /// postline query of a frame skips a markup without one.
    has_postlines: bool,
}

impl Markup {
    /// A recursive walk over this markup and its nested syntax
    /// layers. Yields `QueryHit`s — not the raw `IntervalRef`s the
    /// `IntervalQuery` trait promises — because each hit carries the
    /// weight shift of the layer it surfaced from.
    pub(crate) fn query(&self, range: Range<u32>, order: Order) -> RecursiveQuery<'_> {
        RecursiveQuery::new(self, range, order)
    }
}

pub(crate) struct RecursiveQuery<'a> {
    levels: Vec<RecursiveLevel<'a>>,
    range: Range<u32>,
    order: Order,
}

struct RecursiveLevel<'a> {
    base: u32,
    markup: &'a Markup,

    layer: MarkupLayer,
    iter: intervals::MergedQuery<
        intervals::Query<'a, IntervalId, Decoration>,
        intervals::Query<'a, IntervalId, Decoration>,
    >,

    /// Nested layers add `StyleWeight::LAYER` per descent — the
    /// weight mirror of `base`'s range rebasing.
    weight_shift: i32,

    peeked: Option<intervals::IntervalRef<'a, IntervalId, Decoration>>,
}

/// One hit of a recursive markup query: the interval rebased into
/// document coordinates, plus the weight shift of the layer it came
/// from (`StyleWeight::shifted` applies it to a styled hit).
pub(crate) struct QueryHit<'a> {
    pub(crate) range: Range<u32>,
    pub(crate) key: IntervalId,
    pub(crate) value: &'a Decoration,
    pub(crate) weight_shift: i32,
}

impl<'a> QueryHit<'a> {
    /// The hit's styled payload with the layer shift applied.
    pub(crate) fn styled(&self) -> Option<(StyleId, StyleWeight)> {
        match self.value {
            Decoration::Styled { id, weight } => Some((*id, weight.shifted(self.weight_shift))),
            _ => None,
        }
    }
}

impl<'a> RecursiveLevel<'a> {
    fn new(
        markup: &'a Markup,
        base: u32,
        weight_shift: i32,
        range: &Range<u32>,
        order: Order,
        layer: MarkupLayer,
    ) -> Option<Self> {
        if range.end <= base {
            return None;
        }
        let local = range.start.saturating_sub(base)..range.end - base;
        let mut level = Self {
            base,
            weight_shift,
            markup,
            layer,
            iter: intervals::MergedQuery::new(
                markup.shape.query(local.clone(), order),
                markup.styles.query(local, order),
                order,
            ),
            peeked: None,
        };
        level.refill();
        Some(level)
    }

    fn refill(&mut self) {
        self.peeked = self.iter.next().map(|mut interval| {
            interval.range = interval.range.start.saturating_add(self.base)
                ..interval.range.end.saturating_add(self.base);
            interval
        });
    }
}

impl<'a> RecursiveQuery<'a> {
    fn new(markup: &'a Markup, range: Range<u32>, order: Order) -> Self {
        Self::over(std::iter::once((MarkupLayer::Syntax, markup)), range, order)
    }

    fn over(
        markups: impl IntoIterator<Item = (MarkupLayer, &'a Markup)>,
        range: Range<u32>,
        order: Order,
    ) -> Self {
        let levels = markups
            .into_iter()
            .filter_map(|(layer, markup)| RecursiveLevel::new(markup, 0, 0, &range, order, layer))
            .collect();
        Self {
            levels,
            range,
            order,
        }
    }

    fn next_keyed(&mut self) -> Option<(MarkupLayer, QueryHit<'a>)> {
        let mut best: Option<usize> = None;
        for (index, level) in self.levels.iter().enumerate() {
            let Some(peeked) = &level.peeked else {
                continue;
            };
            best = match best {
                Some(current) => {
                    let start = self.levels[current]
                        .peeked
                        .as_ref()
                        .map(|item| item.range.start);
                    let wins = match self.order {
                        Order::Ascending => Some(peeked.range.start) < start,
                        Order::Descending => Some(peeked.range.start) > start,
                    };
                    match wins {
                        true => Some(index),
                        false => Some(current),
                    }
                }
                None => Some(index),
            };
        }
        let index = best?;
        let item = self.levels[index].peeked.take().expect("peeked");
        let owner = self.levels[index].markup;
        let layer = self.levels[index].layer;
        let weight_shift = self.levels[index].weight_shift;
        self.levels[index].refill();
        if self.levels[index].peeked.is_none() {
            self.levels.remove(index);
        }
        if let Decoration::Syntax(id) = item.value {
            if let Some(syntax) = owner.syntaxes.get(id) {
                if let Some(level) = RecursiveLevel::new(
                    &syntax.markup,
                    item.range.start,
                    weight_shift.saturating_add(StyleWeight::LAYER),
                    &self.range,
                    self.order,
                    MarkupLayer::Syntax,
                ) {
                    self.levels.push(level);
                }
            }
        }
        Some((
            layer,
            QueryHit {
                range: item.range,
                key: *item.key,
                value: item.value,
                weight_shift,
            },
        ))
    }
}

impl<'a> Iterator for RecursiveQuery<'a> {
    type Item = QueryHit<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_keyed().map(|(_, item)| item)
    }
}

/// How strongly a styled interval speaks where intervals overlap.
/// The flat interval set keeps none of the hierarchy its producers
/// knew — the AST's nesting, a surface's register — so the producer
/// writes it down as a weight: an emitter walking a tree hands in
/// the NODE DEPTH over `DEFAULT`, as is. Overlapping styled
/// intervals resolve lightest first and the heaviest has the last
/// word on each attribute; equal weights keep document order, with
/// a line's block styles speaking before its inline spans.
///
/// The space is BANDED: `UNDERLAY` sits below any document depth,
/// `OVERLAY` above — and a nested syntax layer's weights are shifted
/// a stride per nesting level at query time (the weight mirror of
/// the range rebasing), so an embedded language outweighs the block
/// that hosts it without either side knowing the other's depths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StyleWeight(pub i32);

impl StyleWeight {
    /// A document's own markup — the AST-derived block and inline
    /// styles a parser or highlighter emits, plus the node depth.
    pub const DEFAULT: Self = Self(0);

    /// The face a whole surface wears beneath its document's own
    /// markup — chat's prose register, an input's field face, the
    /// source-code base: any covering that the document's styles
    /// must win over.
    pub const UNDERLAY: Self = Self(-(1 << 20));

    /// UI state over any document nesting — the hovered link, a
    /// match tint, brace and occurrence washes, diff inks.
    pub const OVERLAY: Self = Self(1 << 20);

    /// One nested syntax layer's band: a layer's own depths stay
    /// under this, and each descent into an embedded syntax shifts
    /// the child's weights up by it.
    pub(crate) const LAYER: i32 = 1 << 8;

    pub(crate) fn shifted(self, shift: i32) -> Self {
        Self(self.0.saturating_add(shift))
    }
}

/// Weights for a FLAT span set harvested from one tree (a highlight
/// query's captures): tree nodes never partially overlap, so the
/// nesting survives in the spans themselves — each span weighs its
/// containment depth within the set, and an inner capture outranks
/// the outer one it sits in without the producer ever walking
/// parents (`Node::parent` re-descends from the root; this is one
/// sort and a stack sweep). Equal ranges keep the set's order — the
/// later span comes out one deeper and wins, as a later stamp did.
pub fn weigh_by_containment(
    mut spans: Vec<(Range<u32>, StyleId)>,
) -> Vec<(Range<u32>, StyleId, StyleWeight)> {
    // Outer first: by start, the widest first where starts tie; the
    // sort is stable, so identical ranges keep emission order.
    spans.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let mut ends: Vec<u32> = Vec::new();
    spans
        .into_iter()
        .map(|(range, id)| {
            while ends.last().is_some_and(|end| *end <= range.start) {
                ends.pop();
            }
            let weight = StyleWeight(ends.len() as i32);
            ends.push(range.end);
            (range, id, weight)
        })
        .collect()
}

#[derive(Clone)]
pub(crate) enum Decoration {
    Styled {
        id: StyleId,
        weight: StyleWeight,
    },

    Hidden,

    Unhide,
    /// BOXED: a span stores its decoration INLINE in the tree leaf, and
    /// an enum is as wide as its widest variant. Inlays are rare and
    /// structural; styled spans are the bulk lane a highlighter fills
    /// by the tens of thousands. Unboxed, every one of those spans
    /// paid this variant's 48 bytes to carry a 2-byte `StyleId`.
    Inlay(Box<Inlay>),

    /// The twin of an inlay that takes no room in the layout
    /// (docs/editor/postline.md). Boxed for the reason above.
    Postline(Box<Postline>),

    Alignment(crate::theme::TextAlignment),

    Syntax(SyntaxId),
}

impl Decoration {
    /// Whether the decoration shapes more than the bytes it covers:
    /// a line's block style, alignment, inlay heights and a nested
    /// syntax's markup are read over the whole line, so a deletion
    /// that takes one restyles bytes it never touched.
    fn reaches_past_its_bytes(&self) -> bool {
        match self {
            Self::Styled { id, .. } => id.is_block(),
            Self::Hidden | Self::Unhide | Self::Postline(_) => false,
            Self::Inlay(_) | Self::Alignment(_) | Self::Syntax(_) => true,
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct BlockStyle {
    styled: Vec<(StyleId, StyleWeight)>,

    continues_past: bool,

    alignment: Option<crate::theme::TextAlignment>,
}

impl BlockStyle {
    /// A block style of one id — the covering style an input wears.
    pub(crate) fn with(id: StyleId) -> Self {
        let mut style = Self::default();
        style.add(id, StyleWeight::DEFAULT);
        style
    }

    fn add(&mut self, id: StyleId, weight: StyleWeight) {
        if !self.styled.iter().any(|(known, _)| *known == id) {
            self.styled.push((id, weight));
        }
    }

    pub(crate) fn continues_past(&self) -> bool {
        self.continues_past
    }

    pub fn is_empty(&self) -> bool {
        self.styled.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = StyleId> + '_ {
        self.styled.iter().map(|(id, _)| *id)
    }

    /// The line's block layers in the order they resolve: lightest
    /// weight first, document order within a weight.
    pub(crate) fn layers(&self) -> Vec<(StyleId, StyleWeight)> {
        let mut layers = self.styled.clone();
        layers.sort_by_key(|(_, weight)| *weight);
        layers
    }

    pub fn resolved(&self, theme: &crate::theme::Theme) -> TextAttributes {
        let styles = theme.styles();
        let mut merged = styles.base().clone();
        for (id, _) in self.layers() {
            match id {
                StyleId::Indent(level) => {
                    let entry = styles.attributes(StyleId::Indent(0));
                    if let Some(inset) = entry.inset {
                        merged.inset =
                            Some(merged.inset.unwrap_or(Pt::ZERO) + inset * f32::from(level));
                    }
                }
                id => merged.merge(styles.attributes(id)),
            }
        }
        if self.alignment.is_some() {
            merged.alignment = self.alignment;
        }
        merged
    }
}

pub struct Syntax {
    pub language: String,

    pub tree: Option<Box<dyn crate::reparse::SyntaxTree>>,

    pub markup: Markup,

    pub folds: Intervals<IntervalId, ()>,

    pub outline: Intervals<IntervalId, OutlineItem>,
    /// The next key `folds` and `outline` mint from: one counter for
    /// both lanes, carried from parse to parse, so a new interval's
    /// key never needs a scan of the standing ones.
    pub(crate) next_key: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct OutlineItem {
    pub title: String,
}

/// Replaces the intervals the invalidated ranges TOUCH with the
/// replacement. Touching, not overlapping: text typed at a node's end
/// grows the new node, while its old interval (not greedy) stays
/// short of the change — an overlap test would keep it beside its
/// successor. The harvests that feed `replacement` re-emit every node
/// touching a changed range, so nothing removed here goes missing.
///
/// Each invalidated range is one ranged query — the standing
/// intervals away from the change are never visited — and the new
/// keys come off `next_key`, the syntax's counter.
pub(crate) fn splice_intervals<V: Clone>(
    tree: &mut Intervals<IntervalId, V>,
    next_key: &mut u32,
    invalidated: &[Range<u32>],
    replacement: impl IntoIterator<Item = (Range<u32>, V)>,
) {
    let mut stale: std::collections::HashSet<IntervalId> = std::collections::HashSet::new();
    for range in invalidated {
        // One byte each way, so the query's overlap reaches what the
        // range only touches; the exact test follows.
        let reach = range.start.saturating_sub(1)..range.end.saturating_add(1);
        for entry in tree.query(reach, Order::Ascending) {
            if entry.range.start <= range.end && range.start <= entry.range.end {
                stale.insert(*entry.key);
            }
        }
    }
    tree.remove(stale.iter());
    tree.insert(replacement.into_iter().filter_map(|(range, value)| {
        (range.start < range.end).then(|| {
            let key = IntervalId(*next_key);
            *next_key = next_key.wrapping_add(1);
            Interval {
                range,
                greedy_left: false,
                greedy_right: false,
                key,
                value,
            }
        })
    }));
}

impl Syntax {
    pub fn push_outline_item(&mut self, range: Range<u32>, item: OutlineItem) -> IntervalId {
        let key = IntervalId(self.next_key);
        self.next_key = self.next_key.wrapping_add(1);
        self.outline.insert([Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value: item,
        }]);
        key
    }

    pub fn enclosing_at(&self, byte: u32, extent: Range<u32>) -> (&Syntax, Range<u32>) {
        let mut syntax = self;
        let mut range = extent;
        loop {
            match syntax.markup.child_syntax_at(byte, range.start) {
                Some((child, child_range)) => {
                    syntax = child;
                    range = child_range;
                }
                None => return (syntax, range),
            }
        }
    }

    pub fn new(
        language: impl Into<String>,
        tree: Option<Box<dyn crate::reparse::SyntaxTree>>,
        markup: Markup,
    ) -> Self {
        Self {
            language: language.into(),
            tree,
            markup,
            folds: Intervals::new(),
            outline: Intervals::new(),
            next_key: 0,
        }
    }
}

impl Clone for Syntax {
    fn clone(&self) -> Self {
        Self {
            language: self.language.clone(),
            tree: self.tree.as_ref().map(|tree| tree.clone_tree()),
            markup: self.markup.clone(),
            folds: self.folds.clone(),
            outline: self.outline.clone(),
            next_key: self.next_key,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SyntaxId(pub(crate) u64);

impl SyntaxId {
    pub const DOCUMENT: SyntaxId = SyntaxId(u64::MAX);
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextDecorationInterval {
    pub range: Range<u32>,
    pub id: StyleId,
    pub weight: StyleWeight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InlayAlignment {
    Top,

    Middle,

    #[allow(dead_code)]
    Bottom,
}

#[derive(Clone, Copy)]
pub(crate) struct InlayPlaceholder {
    pub(crate) byte: u32,
    pub(crate) width: Pt,
    pub(crate) height: Pt,
    pub(crate) align: InlayAlignment,
}

/// The host for `Inlay::over` inlays: a pane declares it between its
/// vertical scroll and the gutter/horizontal-scroll container, so a
/// projected strip spans the pane edge to edge and still scrolls with
/// its line. A split declares it ONCE above both panes — the strip is
/// shared.
pub const INLAY_HOST: imba::overlay::OverlayHost = imba::overlay::OverlayHost("editor.inlays");

/// How a projected inlay sits inside its host.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlayProjection {
    /// Edge to edge of the host (the fold strip — in a split it runs
    /// across both panes regardless of which pane minted it).
    Span,

    /// At the minting editor's left edge, host-wide to the right (the
    /// deleted-code card, whose own gutter lines up with the host's).
    Aligned,
}

#[derive(Clone)]
pub struct Inlay {
    pub(crate) mode: InlayMode,

    view: Arc<dyn InlayView>,

    /// A PROJECTED inlay keeps reserving its space in the text flow,
    /// but renders through the named overlay host instead of inline —
    /// the fold strip that spans the whole pane (and, hosted above a
    /// split, both panes at once) while still scrolling with its line.
    pub(crate) overlay: Option<(imba::overlay::OverlayHost, InlayProjection)>,
}

/// A view at the right of a code line, in the room that the text of
/// the line leaves (docs/editor/postline.md). The twin of an inlay:
/// the same view contract, and no part in the layout. It adds no
/// height and no width, and no line is shaped again for it.
#[derive(Clone)]
pub struct Postline {
    view: Arc<dyn InlayView>,
}

impl Postline {
    pub fn new<V>(view: V) -> Self
    where
        V: View + Clone + Send + Sync + 'static,
        V::Command: Send + Sync + 'static,
    {
        Self {
            view: Arc::new(PlainInlayView(view)),
        }
    }

    pub fn view_as<V: 'static>(&self) -> Option<&V> {
        self.view.as_any().downcast_ref::<V>()
    }

    pub(crate) fn layout<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, InlayCommand> {
        self.view.layout_view(arena, store, ui, constraints)
    }

    fn performed(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        range: &Range<u32>,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> Self {
        let mut view = self.view.clone_view();
        // A postline writes no text: the edit of the contract is not
        // its to make.
        let _ = view.perform_view(store, ui, range, command, fx);
        Self {
            view: Arc::from(view),
        }
    }
}

/// A postline with its key and its interval. The key addresses the
/// view for a command, as the key of an inlay does.
pub struct PostlineInterval<'a> {
    pub key: InlayKey,
    pub range: Range<u32>,
    pub postline: &'a Postline,
}

pub(crate) trait InlayView: Send + Sync {
    fn clone_view(&self) -> Box<dyn InlayView>;

    fn carry_live(&self) -> bool {
        false
    }

    fn passive_view(&self, _command: &InlayCommand) -> bool {
        false
    }

    /// The inlay's SEMANTIC focus answers — a state walk into the
    /// wrapped view, nothing laid. Geometry (the IME rect) comes from
    /// the realized inlay widget's `layout_data` instead.
    fn focus_view<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, InlayCommand>;

    fn perform_view(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        range: &Range<u32>,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> Option<Operation>;
    fn layout_view<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, InlayCommand>;

    fn as_any(&self) -> &dyn std::any::Any;

    fn adopt_from(
        &mut self,
        previous: &dyn std::any::Any,
        store: &Store,
        ui: &UiCtx,
        theme: &crate::theme::Theme,
    );

    fn destroy_view(
        &mut self,
        _store: &mut Store,
        _fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) {
    }
}

pub trait InlayEditing {
    fn take_edit(&mut self) -> Option<Operation>;

    fn set_range(&mut self, range: Range<u32>);

    fn adopt_from(
        &mut self,
        previous: &Self,
        store: &Store,
        ui: &UiCtx,
        theme: &crate::theme::Theme,
    ) -> bool;

    fn passive(&self, _command: &InlayCommand) -> bool {
        false
    }
}

struct PlainInlayView<V>(V);

impl<V> InlayView for PlainInlayView<V>
where
    V: View + Clone + Send + Sync + 'static,
    V::Command: Send + Sync + 'static,
{
    fn clone_view(&self) -> Box<dyn InlayView> {
        Box::new(PlainInlayView(self.0.clone()))
    }

    fn perform_view(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        _range: &Range<u32>,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> Option<Operation> {
        imba::dyn_view::DynView::perform_dyn(&mut self.0, store, ui, command, fx);
        None
    }

    fn layout_view<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, InlayCommand> {
        imba::dyn_view::DynView::layout_dyn(&self.0, arena, store, ui, constraints)
    }

    fn focus_view<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, InlayCommand> {
        imba::dyn_view::DynView::focus_data_dyn(&self.0, store, ui)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        &self.0
    }

    fn adopt_from(
        &mut self,
        _previous: &dyn std::any::Any,
        _store: &Store,
        _ui: &UiCtx,
        _theme: &crate::theme::Theme,
    ) {
    }

    fn destroy_view(
        &mut self,
        store: &mut Store,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) {
        imba::dyn_view::DynView::destroy_dyn(&mut self.0, store, fx);
    }
}

struct EditingInlayView<V> {
    view: V,

    carry_live: bool,
}

impl<V> InlayView for EditingInlayView<V>
where
    V: View + InlayEditing + Clone + Send + Sync + 'static,
    V::Command: Send + Sync + 'static,
{
    fn clone_view(&self) -> Box<dyn InlayView> {
        Box::new(EditingInlayView {
            view: self.view.clone(),
            carry_live: self.carry_live,
        })
    }

    fn carry_live(&self) -> bool {
        self.carry_live
    }

    fn perform_view(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        range: &Range<u32>,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> Option<Operation> {
        self.view.set_range(range.clone());
        imba::dyn_view::DynView::perform_dyn(&mut self.view, store, ui, command, fx);
        self.view.take_edit()
    }

    fn layout_view<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, InlayCommand> {
        imba::dyn_view::DynView::layout_dyn(&self.view, arena, store, ui, constraints)
    }

    fn passive_view(&self, command: &InlayCommand) -> bool {
        self.view.passive(command)
    }

    fn focus_view<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, InlayCommand> {
        imba::dyn_view::DynView::focus_data_dyn(&self.view, store, ui)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        &self.view
    }

    fn adopt_from(
        &mut self,
        previous: &dyn std::any::Any,
        store: &Store,
        ui: &UiCtx,
        theme: &crate::theme::Theme,
    ) {
        if let Some(previous) = previous.downcast_ref::<V>() {
            self.carry_live = InlayEditing::adopt_from(&mut self.view, previous, store, ui, theme);
        }
    }

    fn destroy_view(
        &mut self,
        store: &mut Store,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) {
        imba::dyn_view::DynView::destroy_dyn(&mut self.view, store, fx);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlayMode {
    Left,
    Right,
    Under,
    Above,

    Instead(InsteadKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InsteadKind {
    FullLine,

    Inline,
}

pub type InlayCommand = DynCommand;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MarkupLayer {
    Syntax,

    Markup(MarkupId),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct InlayKey {
    pub(crate) layer: MarkupLayer,
    pub(crate) key: IntervalId,
}

impl InlayKey {
    /// The feature markup that holds the inlay, if it is not in the
    /// document's own markup.
    pub fn markup(&self) -> Option<MarkupId> {
        match self.layer {
            MarkupLayer::Markup(markup) => Some(markup),
            _ => None,
        }
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn in_markup(markup: MarkupId, key: u32) -> Self {
        Self {
            layer: MarkupLayer::Markup(markup),
            key: IntervalId(key),
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct InlayMetrics {
    pub(crate) above_height: Pt,

    /// The part of `above_height` that the before-cards take.
    pub(crate) before_height: Pt,
    pub(crate) under_height: Pt,
    pub(crate) inline_height: Pt,
    pub(crate) instead_height: Pt,

    pub(crate) instead_covered: bool,
}

pub struct MarkupBuilder {
    next_key: u32,
    intervals: Vec<Interval<IntervalId, Decoration>>,

    pub(crate) folds: Vec<Range<u32>>,
    pub(crate) outline: Vec<(Range<u32>, OutlineItem)>,
}

impl Markup {
    fn mint(&mut self) -> IntervalId {
        let key = IntervalId(self.next_key);
        self.next_key = self.next_key.wrapping_add(1);
        key
    }

    fn is_shape(value: &Decoration) -> bool {
        !matches!(value, Decoration::Styled { .. })
    }

    fn insert_split(&mut self, items: impl IntoIterator<Item = Interval<IntervalId, Decoration>>) {
        let (shape, styles): (Vec<_>, Vec<_>) = items
            .into_iter()
            .partition(|interval| Self::is_shape(&interval.value));
        self.shape.insert(shape);
        self.styles.insert(styles);
    }

    /// Both lanes, merged in offset order — for whole-markup reads
    /// (oracles, set diffs, carries). Hot paths use one lane.
    pub(crate) fn merged_query(
        &self,
        range: Range<u32>,
        order: Order,
    ) -> intervals::MergedQuery<
        intervals::Query<'_, IntervalId, Decoration>,
        intervals::Query<'_, IntervalId, Decoration>,
    > {
        intervals::MergedQuery::new(
            self.shape.query(range.clone(), order),
            self.styles.query(range, order),
            order,
        )
    }

    pub fn new() -> Self {
        Self {
            styles: Intervals::keyless(),
            shape: Intervals::new(),
            next_key: 0,
            scope: MarkupScope::View,
            syntaxes: rpds::HashTrieMapSync::new_sync(),
            has_inlays: false,
            has_postlines: false,
        }
    }

    pub(crate) fn scope(&self) -> MarkupScope {
        self.scope
    }

    pub(crate) fn set_scope(&mut self, scope: MarkupScope) {
        self.scope = scope;
    }

    /// Seeds plain styled intervals (zero-length markers kept — the
    /// change map's deletion points ride them).
    pub(crate) fn seed_styled(
        &mut self,
        hits: impl IntoIterator<Item = (Range<u32>, StyleId)>,
        weight: StyleWeight,
    ) {
        let mut next = self.next_key;
        let seeded: Vec<Interval<IntervalId, Decoration>> = hits
            .into_iter()
            .map(|(range, id)| {
                let key = IntervalId(next);
                next = next.wrapping_add(1);
                Interval {
                    range,
                    greedy_left: false,
                    greedy_right: false,
                    key,
                    value: Decoration::Styled { id, weight },
                }
            })
            .collect();
        self.next_key = next;
        self.styles.insert(seeded);
    }

    pub fn builder() -> MarkupBuilder {
        MarkupBuilder::new()
    }

    pub fn is_empty(&self) -> bool {
        self.shape.is_empty() && self.styles.is_empty()
    }

    pub fn interval_count(&self) -> usize {
        self.shape.len() + self.styles.len()
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn query_count(&self) -> usize {
        self.merged_query(0..u32::MAX, Order::Ascending).count()
    }

    /// TEST SUPPORT: the widest coordinate the styles lane stores.
    #[doc(hidden)]
    pub fn probe_styles_extremes(&self) -> (i64, i64) {
        self.styles.probe_extremes()
    }

    /// TEST SUPPORT: the shape of the BULK lane — (spans, styled
    /// spans, runs left if adjacent same-style spans were merged).
    /// A highlighter emitting one span per token pays the full
    /// per-span cost for runs that paint identically.
    #[doc(hidden)]
    pub fn probe_span_stats(&self) -> (usize, usize, usize) {
        let mut total = 0usize;
        let mut styled = 0usize;
        let mut runs = 0usize;
        let mut last: Option<(crate::theme::StyleId, u32)> = None;
        for interval in self.styles.query(0..u32::MAX, Order::Ascending) {
            total += 1;
            match interval.value {
                Decoration::Styled { id, .. } => {
                    styled += 1;
                    let continues_the_run = matches!(
                        last,
                        Some((previous, end)) if previous == *id && end == interval.range.start
                    );
                    if !continues_the_run {
                        runs += 1;
                    }
                    last = Some((*id, interval.range.end));
                }
                _ => last = None,
            }
        }
        (total, styled, runs)
    }

    pub(crate) fn has_inlays(&self) -> bool {
        self.has_inlays
    }
}

impl Decoration {
    pub(crate) fn fingerprint(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        match self {
            Decoration::Styled { id, weight } => {
                0u8.hash(&mut hasher);
                id.hash(&mut hasher);
                weight.hash(&mut hasher);
            }
            Decoration::Hidden => 1u8.hash(&mut hasher),
            Decoration::Unhide => 2u8.hash(&mut hasher),
            Decoration::Alignment(alignment) => {
                3u8.hash(&mut hasher);
                alignment.hash(&mut hasher);
            }
            Decoration::Inlay(_) | Decoration::Postline(_) | Decoration::Syntax(_) => return None,
        }
        Some(hasher.finish())
    }
}

impl Markup {
    pub fn empty() -> &'static Markup {
        static EMPTY: std::sync::OnceLock<Markup> = std::sync::OnceLock::new();
        EMPTY.get_or_init(Markup::new)
    }
}

impl Default for Markup {
    fn default() -> Self {
        Self::new()
    }
}

/// The set difference of two markups as damage ranges — entries
/// present on one side only (position + payload fingerprint; inlays
/// fingerprint by KEY so a carried widget is "unchanged"). The
/// producer-brings-the-change-set primitive: the marks landing and
/// the normalize worker both derive their `changed` through it.
pub fn set_diff(old: Option<&Markup>, new: &Markup) -> Vec<Range<u32>> {
    use intervals::Order;
    let mut counts: std::collections::HashMap<(u32, u32, u64), i32> =
        std::collections::HashMap::new();
    let mut always: Vec<Range<u32>> = Vec::new();
    let empty = Markup::empty();
    for (markup, sign) in [(old.unwrap_or(empty), 1i32), (new, -1i32)] {
        // A postline shapes no text: its change damages no line.
        let shaping = markup
            .query(0..u32::MAX, Order::Ascending)
            .filter(|entry| !matches!(entry.value, Decoration::Postline(_)));
        for entry in shaping {
            let fingerprint = match &entry.value {
                Decoration::Inlay(_) => {
                    use std::hash::{Hash, Hasher};
                    let mut hasher = std::hash::DefaultHasher::new();
                    4u8.hash(&mut hasher);
                    entry.key.hash(&mut hasher);
                    Some(hasher.finish())
                }
                value => value.fingerprint(),
            };
            match fingerprint {
                Some(fingerprint) => {
                    *counts
                        .entry((entry.range.start, entry.range.end, fingerprint))
                        .or_insert(0) += sign;
                }
                None => always.push(entry.range.clone()),
            }
        }
    }
    let mut changed: Vec<Range<u32>> = counts
        .into_iter()
        .filter(|(_, count)| *count != 0)
        .map(|((start, end, _), _)| start..end)
        .collect();
    changed.extend(always);
    changed
}

#[derive(Clone, Copy)]
pub struct OverlaidMarkup<'e, 'a> {
    document: &'a Markup,

    extras: &'e [(MarkupId, &'a Markup)],
}

impl<'e, 'a> OverlaidMarkup<'e, 'a> {
    pub fn new(document: &'a Markup, extras: &'e [(MarkupId, &'a Markup)]) -> Self {
        Self { document, extras }
    }

    pub fn plain(document: &'a Markup) -> Self {
        Self {
            document,
            extras: &[],
        }
    }

    pub fn document(&self) -> &'a Markup {
        self.document
    }

    pub(crate) fn query(&self, range: Range<u32>, order: Order) -> RecursiveQuery<'a> {
        RecursiveQuery::over(
            std::iter::once((MarkupLayer::Syntax, self.document)).chain(
                self.extras
                    .iter()
                    .map(|(id, markup)| (MarkupLayer::Markup(*id), *markup)),
            ),
            range,
            order,
        )
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn block_marks_in(&self, range: Range<u32>) -> BlockStyle {
        let mut marks = BlockStyle::default();
        for decoration in self.query(range.clone(), Order::Ascending) {
            if intersects(&decoration.range, &range) {
                match decoration.styled() {
                    Some((id, weight)) => marks.add(id, weight),
                    None => {
                        if let Decoration::Alignment(alignment) = decoration.value {
                            marks.alignment = Some(*alignment);
                        }
                    }
                }
            }
        }
        marks
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn marks_inline_hidden_in(
        &self,
        range: Range<u32>,
        inline: &mut Vec<TextDecorationInterval>,
        hidden: &mut Vec<Range<u32>>,
    ) -> BlockStyle {
        self.line_marks_in(range, None, inline, hidden).0
    }

    pub(crate) fn line_marks_in(
        &self,
        range: Range<u32>,
        measure: Option<InlayMeasure<'_>>,
        inline: &mut Vec<TextDecorationInterval>,
        hidden: &mut Vec<Range<u32>>,
    ) -> (BlockStyle, InlayMetrics) {
        self.line_marks_foldables_in(range, measure, inline, hidden)
    }

    pub(crate) fn line_marks_foldables_in(
        &self,
        range: Range<u32>,
        measure: Option<InlayMeasure<'_>>,
        inline: &mut Vec<TextDecorationInterval>,
        hidden: &mut Vec<Range<u32>>,
    ) -> (BlockStyle, InlayMetrics) {
        classify_line_marks(
            self.query(range.clone(), Order::Ascending)
                .map(|decoration| (decoration.range, decoration.value, decoration.weight_shift)),
            &range,
            measure,
            inline,
            hidden,
        )
    }

    pub(crate) fn line_marks_sweep(
        &self,
        from: u32,
        measure: Option<InlayMeasure<'a>>,
    ) -> LineMarksSweep<'a> {
        let mut iter = self.query(from..u32::MAX, Order::Ascending);
        let peeked = iter.next();
        LineMarksSweep {
            iter,
            peeked,
            active: Vec::new(),
            measure,
            pulls: 0,
            active_peak: 0,
        }
    }
}

/// The context an inlay MEASURE runs with: the real store and a
/// WARM UiCtx, threaded from whoever is handed them — the view layer
/// on the UI thread, the BackgroundLayout on effect workers. Minting a cold
/// ctx per measure was the classic cold-cache bug: every probe
/// re-resolved typefaces (docs/ui/location-list.md postmortem,
/// 2026-09-20).
#[derive(Clone, Copy)]
pub struct InlayMeasure<'a> {
    pub width: Pt,
    pub store: &'a imba::store::Store,
    pub ui: &'a UiCtx,
}

pub(crate) struct LineMarksSweep<'a> {
    iter: RecursiveQuery<'a>,
    peeked: Option<QueryHit<'a>>,

    active: Vec<QueryHit<'a>>,
    measure: Option<InlayMeasure<'a>>,

    pub(crate) pulls: usize,
    pub(crate) active_peak: usize,
}

impl<'a> LineMarksSweep<'a> {
    pub(crate) fn line(
        &mut self,
        range: Range<u32>,
        inline: &mut Vec<TextDecorationInterval>,
        hidden: &mut Vec<Range<u32>>,
    ) -> (BlockStyle, InlayMetrics) {
        while let Some(peeked) = &self.peeked {
            if peeked.range.start >= range.end {
                break;
            }
            let entered = self.peeked.take().expect("peeked");
            self.active.push(entered);
            self.peeked = self.iter.next();
            self.pulls += 1;
        }
        self.active_peak = self.active_peak.max(self.active.len());

        self.active.retain(|hit| hit.range.end >= range.start);
        classify_line_marks(
            self.active
                .iter()
                .map(|hit| (hit.range.clone(), hit.value, hit.weight_shift)),
            &range,
            self.measure,
            inline,
            hidden,
        )
    }
}

fn classify_line_marks<'a, 'm>(
    hits: impl Iterator<Item = (Range<u32>, &'a Decoration, i32)>,
    range: &Range<u32>,
    measure: Option<InlayMeasure<'m>>,
    inline: &mut Vec<TextDecorationInterval>,
    hidden: &mut Vec<Range<u32>>,
) -> (BlockStyle, InlayMetrics) {
    {
        let mut marks = BlockStyle::default();
        let mut metrics = InlayMetrics::default();
        let constraints = measure.map(|measure| Constraints {
            min: Size::default(),
            max: Size::new(measure.width.max(Pt(0.5)), Pt::MAX),
        });
        inline.clear();
        hidden.clear();
        let mut unhide: Vec<Range<u32>> = Vec::new();
        let mut candidates: Vec<(Range<u32>, Range<u32>)> = Vec::new();
        for (hit_range, value, weight_shift) in hits {
            if !intersects(&hit_range, range) {
                continue;
            }
            let start = hit_range.start.max(range.start) - range.start;
            let end = hit_range.end.min(range.end) - range.start;
            match value {
                Decoration::Styled { id, weight } if !id.is_block() => {
                    if start < end {
                        inline.push(TextDecorationInterval {
                            range: start..end,
                            id: *id,
                            weight: weight.shifted(weight_shift),
                        });
                    }
                }
                Decoration::Styled { id, weight } => {
                    marks.add(*id, weight.shifted(weight_shift));
                    if hit_range.end > range.end {
                        marks.continues_past = true;
                    }
                }
                Decoration::Hidden => {
                    if start < end {
                        candidates.push((hit_range.clone(), start..end));
                    }
                }
                Decoration::Unhide => unhide.push(hit_range.clone()),
                Decoration::Alignment(alignment) => marks.alignment = Some(*alignment),
                Decoration::Inlay(inlay) => {
                    let (Some(constraints), Some(measure)) = (constraints, measure) else {
                        continue;
                    };
                    if !inlay_anchors_line(inlay.mode, &hit_range, range) {
                        if inlay.mode == InlayMode::Instead(InsteadKind::FullLine) {
                            metrics.instead_covered = true;
                        }
                        continue;
                    }
                    let size = inlay.size(
                        measure.store,
                        measure.ui,
                        instead_constraints(inlay.mode, constraints),
                    );
                    match inlay.mode {
                        InlayMode::Left
                        | InlayMode::Right
                        | InlayMode::Instead(InsteadKind::Inline) => {
                            metrics.inline_height =
                                metrics.inline_height.max(size.height.max(Pt::ZERO));
                        }
                        InlayMode::Under => metrics.under_height += size.height.max(Pt::ZERO),
                        InlayMode::Above => metrics.add_above(inlay, size.height.max(Pt::ZERO)),
                        InlayMode::Instead(InsteadKind::FullLine) => {
                            metrics.instead_height =
                                metrics.instead_height.max(size.height.max(Pt::ZERO));
                        }
                    }
                }
                Decoration::Syntax(_) | Decoration::Postline(_) => {}
            }
        }
        hidden.extend(candidates.into_iter().filter_map(|(absolute, rebased)| {
            let revealed = unhide
                .iter()
                .any(|unhide| absolute.start < unhide.end && unhide.start < absolute.end);
            (!revealed).then_some(rebased)
        }));
        inline.sort_by_key(|interval| interval.range.start);
        (marks, metrics)
    }
}

impl<'e, 'a> OverlaidMarkup<'e, 'a> {
    /// The postlines of a line, in the merge order of the markups:
    /// each one whose interval starts inside `line`. One query of
    /// the structure lane per markup that holds a postline.
    pub fn postlines_of_line(&self, line: Range<u32>) -> Vec<PostlineInterval<'a>> {
        std::iter::once((MarkupLayer::Syntax, self.document))
            .chain(
                self.extras
                    .iter()
                    .map(|(id, markup)| (MarkupLayer::Markup(*id), *markup)),
            )
            .flat_map(|(layer, markup)| markup.postlines_of_line(0, line.clone(), layer))
            .collect()
    }

    pub(crate) fn has_inlays(&self) -> bool {
        self.document.has_inlays() || self.extras.iter().any(|(_, markup)| markup.has_inlays())
    }

    pub fn all_inlays_in(&self, range: Range<u32>) -> Vec<InlayInterval<'a>> {
        if !self.has_inlays() || range.start >= range.end {
            return Vec::new();
        }
        let mut inlays = Vec::new();
        self.document
            .collect_inlays(0, &range, MarkupLayer::Syntax, &mut inlays);
        for (id, markup) in self.extras {
            markup.collect_inlays(0, &range, MarkupLayer::Markup(*id), &mut inlays);
        }
        inlays.sort_by_key(|interval| interval.range.start);
        inlays
    }

    pub(crate) fn styled_range_at(
        &self,
        byte: u32,
        matches: impl Fn(StyleId) -> bool,
    ) -> Option<Range<u32>> {
        let mut widest: Option<Range<u32>> = None;
        for decoration in self.query(byte..byte.saturating_add(1), Order::Ascending) {
            if let Decoration::Styled { id, .. } = &decoration.value {
                if matches(*id) && decoration.range.start <= byte && decoration.range.end > byte {
                    widest = Some(match widest.take() {
                        Some(range) => {
                            range.start.min(decoration.range.start)
                                ..range.end.max(decoration.range.end)
                        }
                        None => decoration.range.clone(),
                    });
                }
            }
        }
        widest
    }

    pub(crate) fn inlay_metrics_in(
        &self,
        range: Range<u32>,
        measure: InlayMeasure<'_>,
    ) -> InlayMetrics {
        if !self.has_inlays() || range.start >= range.end {
            return InlayMetrics::default();
        }
        Self::metrics_from(&self.all_inlays_in(range.clone()), &range, measure)
    }

    pub(crate) fn metrics_from(
        hits: &[InlayInterval<'_>],
        range: &Range<u32>,
        measure: InlayMeasure<'_>,
    ) -> InlayMetrics {
        let range = range.clone();
        let constraints = Constraints {
            min: Size::default(),
            max: Size::new(measure.width.max(Pt(0.5)), Pt::MAX),
        };
        let mut metrics = InlayMetrics::default();
        for interval in hits {
            if !intersects(&interval.range, &range) {
                continue;
            }
            if !inlay_anchors_line(interval.inlay.mode, &interval.range, &range) {
                if interval.inlay.mode == InlayMode::Instead(InsteadKind::FullLine) {
                    metrics.instead_covered = true;
                }
                continue;
            }
            let size = interval.inlay.size(
                measure.store,
                measure.ui,
                instead_constraints(interval.inlay.mode, constraints),
            );
            match interval.inlay.mode {
                InlayMode::Left | InlayMode::Right | InlayMode::Instead(InsteadKind::Inline) => {
                    metrics.inline_height = metrics.inline_height.max(size.height.max(Pt::ZERO));
                }
                InlayMode::Under => metrics.under_height += size.height.max(Pt::ZERO),
                InlayMode::Above => metrics.add_above(interval.inlay, size.height.max(Pt::ZERO)),
                InlayMode::Instead(InsteadKind::FullLine) => {
                    metrics.instead_height = metrics.instead_height.max(size.height.max(Pt::ZERO));
                }
            }
        }
        metrics
    }

    pub(crate) fn inline_placeholders_in(
        &self,
        range: Range<u32>,
        measure: InlayMeasure<'_>,
    ) -> Vec<InlayPlaceholder> {
        if !self.has_inlays() || range.start >= range.end {
            return Vec::new();
        }
        let constraints = Constraints {
            min: Size::default(),
            max: Size::new(measure.width.max(Pt(0.5)), Pt::MAX),
        };
        let mut placeholders = Vec::new();
        for interval in self.all_inlays_in(range.clone()) {
            if !matches!(
                interval.inlay.mode,
                InlayMode::Left | InlayMode::Right | InlayMode::Instead(InsteadKind::Inline)
            ) {
                continue;
            }
            let byte = inlay_anchor_byte(interval.inlay.mode, &interval.range);
            if byte < range.start || byte > range.end {
                continue;
            }
            let size = interval.inlay.size(measure.store, measure.ui, constraints);
            placeholders.push(InlayPlaceholder {
                byte,
                width: size.width.max(Pt::ZERO),
                height: size.height.max(Pt::ZERO),
                align: match interval.inlay.mode {
                    InlayMode::Instead(InsteadKind::Inline) => InlayAlignment::Top,
                    _ => InlayAlignment::Middle,
                },
            });
        }
        placeholders.sort_by_key(|placeholder| placeholder.byte);
        placeholders
    }
}

impl Markup {
    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn block_marks_in(&self, range: Range<u32>) -> BlockStyle {
        let mut marks = BlockStyle::default();
        for decoration in self.query(range.clone(), Order::Ascending) {
            if intersects(&decoration.range, &range) {
                match decoration.styled() {
                    Some((id, weight)) => marks.add(id, weight),
                    None => {
                        if let Decoration::Alignment(alignment) = decoration.value {
                            marks.alignment = Some(*alignment);
                        }
                    }
                }
            }
        }
        marks
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn marks_inline_hidden_in(
        &self,
        range: Range<u32>,
        inline: &mut Vec<TextDecorationInterval>,
        hidden: &mut Vec<Range<u32>>,
    ) -> BlockStyle {
        OverlaidMarkup::plain(self).marks_inline_hidden_in(range, inline, hidden)
    }

    pub fn all_inlays_in(&self, range: Range<u32>) -> Vec<InlayInterval<'_>> {
        let mut inlays = Vec::new();
        self.collect_inlays(0, &range, MarkupLayer::Syntax, &mut inlays);
        inlays.sort_by_key(|interval| interval.range.start);
        inlays
    }

    pub(crate) fn collect_inlays<'a>(
        &'a self,
        base: u32,
        range: &Range<u32>,
        layer: MarkupLayer,
        out: &mut Vec<InlayInterval<'a>>,
    ) {
        if range.end <= base || !self.has_inlays() {
            return;
        }
        let local = range.start.saturating_sub(base)..range.end - base;
        {
            for mut interval in self.inlays_in(local.clone(), layer) {
                interval.range = interval.range.start.saturating_add(base)
                    ..interval.range.end.saturating_add(base);
                out.push(interval);
            }
        }
        if self.syntaxes.is_empty() {
            return;
        }
        for marker in self.shape.query(local, Order::Ascending) {
            if let Decoration::Syntax(id) = marker.value {
                if let Some(syntax) = self.syntaxes.get(id) {
                    syntax.markup.collect_inlays(
                        base.saturating_add(marker.range.start),
                        range,
                        MarkupLayer::Syntax,
                        out,
                    );
                }
            }
        }
    }

    pub(crate) fn inlays_in(
        &self,
        range: Range<u32>,
        layer: MarkupLayer,
    ) -> impl Iterator<Item = InlayInterval<'_>> {
        let has_inlays = self.has_inlays;
        self.shape
            .query(range.clone(), Order::Ascending)
            .filter_map(move |interval| {
                if !has_inlays || !intersects(&interval.range, &range) {
                    return None;
                }

                match interval.value {
                    Decoration::Inlay(inlay) => Some(InlayInterval {
                        key: InlayKey {
                            layer,
                            key: *interval.key,
                        },
                        range: interval.range,
                        inlay,
                    }),
                    _ => None,
                }
            })
    }

    /// The postlines whose interval starts inside `line`, of this
    /// markup and of the nested syntaxes that the line touches.
    /// `base` is the document offset of this markup.
    fn postlines_of_line(
        &self,
        base: u32,
        line: Range<u32>,
        layer: MarkupLayer,
    ) -> Vec<PostlineInterval<'_>> {
        match self.has_postlines && line.end > base {
            true => {
                let local = line.start.saturating_sub(base)..line.end - base;
                self.shape
                    .query(local.clone(), Order::Ascending)
                    .flat_map(|interval| match interval.value {
                        Decoration::Postline(postline) if local.contains(&interval.range.start) => {
                            vec![PostlineInterval {
                                key: InlayKey {
                                    layer,
                                    key: *interval.key,
                                },
                                range: interval.range.start.saturating_add(base)
                                    ..interval.range.end.saturating_add(base),
                                postline,
                            }]
                        }
                        Decoration::Syntax(id) => self
                            .syntaxes
                            .get(id)
                            .map(|syntax| {
                                syntax.markup.postlines_of_line(
                                    base.saturating_add(interval.range.start),
                                    line.clone(),
                                    MarkupLayer::Syntax,
                                )
                            })
                            .unwrap_or_default(),
                        _ => Vec::new(),
                    })
                    .collect()
            }
            false => Vec::new(),
        }
    }

    /// The postline of the key takes the command: the markup holds
    /// the view that the command made. A key of no postline changes
    /// nothing.
    pub(crate) fn perform_postline(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        key: IntervalId,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) {
        let held = self
            .shape
            .find_by_id(&key)
            .and_then(|interval| match interval.value {
                Decoration::Postline(postline) => {
                    Some((interval.range.clone(), (**postline).clone()))
                }
                _ => None,
            });
        if let Some((range, postline)) = held {
            let performed = postline.performed(store, ui, &range, command, fx);
            self.shape.insert([Interval {
                range,
                greedy_left: false,
                greedy_right: false,
                key,
                value: Decoration::Postline(Box::new(performed)),
            }]);
        }
    }

    pub(crate) fn push_inlay(&mut self, range: Range<u32>, inlay: Inlay) -> IntervalId {
        let key = self.mint();
        self.replace_inlay(key, range, inlay);
        key
    }

    /// A plain styled span — the BULK lane. Nobody looks it up again.
    pub fn push_styled(&mut self, range: Range<u32>, id: StyleId, weight: StyleWeight) {
        let key = self.mint();
        self.styles.insert([intervals::Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value: Decoration::Styled { id, weight },
        }]);
    }

    pub(crate) fn set_unhide(&mut self, range: Range<u32>) -> Option<Range<u32>> {
        let previous = self.take_unhide();
        let key = self.mint();
        self.shape.insert([intervals::Interval {
            range,
            greedy_left: true,
            greedy_right: true,
            key,
            value: Decoration::Unhide,
        }]);
        previous
    }

    pub(crate) fn take_unhide(&mut self) -> Option<Range<u32>> {
        let mut stale = None;
        for interval in self.shape.query(0..u32::MAX, Order::Ascending) {
            if matches!(interval.value, Decoration::Unhide) {
                stale = Some((*interval.key, interval.range.clone()));
                break;
            }
        }
        stale.map(|(key, range)| {
            self.shape.remove([key].iter());
            range
        })
    }

    pub(crate) fn unhide_range(&self) -> Option<Range<u32>> {
        self.query(0..u32::MAX, Order::Ascending)
            .find(|decoration| matches!(decoration.value, Decoration::Unhide))
            .map(|decoration| decoration.range.clone())
    }

    pub fn push_styled_covering(&mut self, range: Range<u32>, id: StyleId, weight: StyleWeight) {
        let key = self.mint();
        self.styles.insert([intervals::Interval {
            range,
            greedy_left: true,
            greedy_right: true,
            key,
            value: Decoration::Styled { id, weight },
        }]);
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn add_syntax(&mut self, range: Range<u32>, syntax: Syntax) -> SyntaxId {
        let key = self.mint();
        let state = SyntaxId(key.0 as u64);
        self.has_inlays = self.has_inlays || syntax.markup.has_inlays;
        self.has_postlines = self.has_postlines || syntax.markup.has_postlines;
        self.syntaxes.insert_mut(state, syntax);
        self.shape.insert([intervals::Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value: Decoration::Syntax(state),
        }]);
        state
    }

    pub fn syntax(&self, key: SyntaxId) -> Option<&Syntax> {
        self.syntaxes.get(&key)
    }

    pub(crate) fn child_syntax_at(&self, byte: u32, base: u32) -> Option<(&Syntax, Range<u32>)> {
        let local = byte.saturating_sub(base);
        let probe = local.saturating_sub(1)..local.saturating_add(1);
        for marker in self.shape.query(probe, Order::Ascending) {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            if marker.range.start <= local && local <= marker.range.end {
                if let Some(syntax) = self.syntaxes.get(id) {
                    let range = base.saturating_add(marker.range.start)
                        ..base.saturating_add(marker.range.end);
                    return Some((syntax, range));
                }
            }
        }
        None
    }

    pub(crate) fn set_syntax(&mut self, key: SyntaxId, syntax: Syntax) -> bool {
        if !self.syntaxes.contains_key(&key) {
            return false;
        }

        self.has_inlays = self.has_inlays || syntax.markup.has_inlays;
        self.has_postlines = self.has_postlines || syntax.markup.has_postlines;
        self.syntaxes.insert_mut(key, syntax);
        true
    }

    pub(crate) fn reconcile_syntaxes(
        &mut self,
        old: &Markup,
        sites: &[crate::reparse::SyntaxSite],
        text: &text::text::Text,
    ) -> Vec<FreshSyntax> {
        let _ = text;
        self.reconcile_syntaxes_in(old, &[0..u32::MAX], sites)
    }

    pub(crate) fn reconcile_syntaxes_in(
        &mut self,
        old: &Markup,
        invalidated: &[Range<u32>],
        sites: &[crate::reparse::SyntaxSite],
    ) -> Vec<FreshSyntax> {
        let mut dirty = Vec::new();
        let mut inherited: std::collections::HashSet<u64> = std::collections::HashSet::new();

        self.next_key = self.next_key.max(old.next_key);
        let relevant = sites.iter().filter(|site| {
            invalidated
                .iter()
                .any(|range| intersects(&site.range, range))
        });
        let mut markers = Vec::new();
        for site in relevant {
            let inherited_payload = old
                .shape
                .query(site.range.clone(), Order::Ascending)
                .find_map(|interval| match interval.value {
                    Decoration::Syntax(key) if interval.range == site.range => {
                        old.syntaxes.get(key).map(|payload| (*key, payload))
                    }
                    _ => None,
                })
                .filter(|(_, payload)| payload.language == site.language);
            let state = match inherited_payload {
                Some((state, payload)) => {
                    inherited.insert(state.0);
                    self.has_inlays = self.has_inlays || payload.markup.has_inlays;
                    self.has_postlines = self.has_postlines || payload.markup.has_postlines;
                    self.syntaxes.insert_mut(state, payload.clone());
                    state
                }
                None => {
                    let state = SyntaxId(self.mint().0 as u64);
                    self.syntaxes.insert_mut(
                        state,
                        Syntax::new(site.language.clone(), None, Markup::new()),
                    );
                    dirty.push(FreshSyntax {
                        key: state,
                        range: site.range.clone(),
                    });
                    state
                }
            };
            let marker = self.mint();
            markers.push(intervals::Interval {
                range: site.range.clone(),
                greedy_left: false,
                greedy_right: false,
                key: marker,
                value: Decoration::Syntax(state),
            });
        }

        for range in invalidated {
            for interval in old.shape.query(range.clone(), Order::Ascending) {
                if let Decoration::Syntax(key) = interval.value {
                    if intersects(&interval.range, range) && !inherited.contains(&key.0) {
                        self.syntaxes.remove_mut(key);
                    }
                }
            }
        }
        self.shape.insert(markers);
        dirty
    }

    pub fn inlay_at_key(&self, markup: MarkupId, key: InlayKey) -> Option<(Range<u32>, &Inlay)> {
        match key.layer {
            MarkupLayer::Markup(owner) if owner == markup => {}
            _ => return None,
        }
        let interval = self.shape.find_by_id(&key.key)?;
        let Decoration::Inlay(inlay) = interval.value else {
            return None;
        };
        Some((interval.range.clone(), inlay))
    }

    pub(crate) fn inlay_interval(&self, key: IntervalId) -> Option<(Range<u32>, InlayMode)> {
        let interval = self.shape.find_by_id(&key)?;
        let Decoration::Inlay(inlay) = interval.value else {
            return None;
        };
        Some((interval.range.clone(), inlay.mode))
    }

    /// Keyed spans all live in the STRUCTURE lane — the bulk lane has
    /// no index to remove through, and nothing keyed is ever put there.
    pub(crate) fn remove_keys(&mut self, keys: impl IntoIterator<Item = IntervalId>) {
        let keys: Vec<IntervalId> = keys.into_iter().collect();
        self.shape.remove(keys.iter());
    }

    pub(crate) fn replace_inlay(&mut self, key: IntervalId, range: Range<u32>, inlay: Inlay) {
        if range.start >= range.end {
            return;
        }

        self.has_inlays = true;
        self.shape.insert([Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value: Decoration::Inlay(Box::new(inlay)),
        }]);
    }

    pub fn replace_inlay_at(&mut self, key: InlayKey, range: Range<u32>, inlay: Inlay) {
        self.replace_inlay(key.key, range, inlay);
    }

    pub fn destroy_inlays_in(&mut self, changed: &[Range<u32>], store: &mut Store) {
        if !self.has_inlays {
            return;
        }
        let mut seen: std::collections::HashSet<IntervalId> = std::collections::HashSet::new();
        let mut victims: Vec<(IntervalId, Inlay)> = Vec::new();
        for range in changed {
            for interval in self.shape.query(range.clone(), Order::Ascending) {
                if !intersects(&interval.range, range) {
                    continue;
                }
                if let Decoration::Inlay(inlay) = interval.value {
                    if seen.insert(*interval.key) {
                        victims.push((*interval.key, (**inlay).clone()));
                    }
                }
            }
        }
        if victims.is_empty() {
            return;
        }
        let mut batch = imba::effect::Batch::new();
        let mut fx = batch.effects();
        for (_, inlay) in &victims {
            let mut view = inlay.view.clone_view();
            view.destroy_view(store, &mut fx);
        }
    }

    pub(crate) fn inlay_at(&self, key: IntervalId) -> Option<&Inlay> {
        let interval = self.shape.find_by_id(&key)?;
        let Decoration::Inlay(inlay) = interval.value else {
            return None;
        };
        Some(inlay)
    }

    pub(crate) fn inlay_focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
        key: IntervalId,
    ) -> Option<imba::focus::FocusData<'w, InlayCommand>> {
        let interval = self.shape.find_by_id(&key)?;
        let Decoration::Inlay(inlay) = interval.value else {
            return None;
        };
        Some(inlay.view.focus_view(store, ui))
    }

    pub(crate) fn inlay_passive(&self, key: IntervalId, command: &InlayCommand) -> bool {
        let Some(interval) = self.shape.find_by_id(&key) else {
            return false;
        };
        let Decoration::Inlay(inlay) = interval.value else {
            return false;
        };
        inlay.view.passive_view(command)
    }

    pub(crate) fn perform_inlay(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        key: IntervalId,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> (Option<(Range<u32>, InlayMode)>, Option<Operation>) {
        let Some(interval) = self.shape.find_by_id(&key) else {
            return (None, None);
        };
        let Decoration::Inlay(inlay) = interval.value else {
            return (None, None);
        };
        let (range, mode, inlay) = (interval.range.clone(), inlay.mode, inlay.clone());
        let (inlay, edit) = inlay.perform(store, ui, &range, command, fx);
        self.replace_inlay(key, range.clone(), inlay);
        (Some((range, mode)), edit)
    }

    /// Moves the markup with the edit. Returns the offsets, in the
    /// edited text and in ascending order, where a deletion cut a
    /// decoration whose effect reaches past its own bytes — a block
    /// style, an alignment, an inlay, a nested syntax — so the lines
    /// there no longer wear what they were laid under: the line a
    /// taken decoration collapsed into, and for a shortened one the
    /// lines on both sides of the cut, since the end now standing
    /// there decides the line before it (a block's last row carries
    /// its gap only where the block ends — the 2026-10-27 finding).
    /// The owner damages those lines as it would any other markup
    /// change; the bytes a deletion kept are damaged by the edit
    /// itself.
    pub(crate) fn edit(
        &mut self,
        operation: &Operation,
        view: &mut text::text_view::TextView,
        base: u32,
    ) -> Vec<u32> {
        let mut restyled: Vec<u32> = Vec::new();
        if !self.syntaxes.is_empty() {
            if let Some(affected) = affected_span(operation) {
                let mut touched: Vec<(SyntaxId, Option<(Operation, u32)>)> = Vec::new();
                for interval in self.shape.query(affected, Order::Ascending) {
                    if let Decoration::Syntax(key) = interval.value {
                        match rebase_into(
                            operation,
                            &interval.range,
                            interval.greedy_left,
                            interval.greedy_right,
                        ) {
                            Rebase::Outside => {}
                            Rebase::Inside(inner) => {
                                touched.push((*key, Some((inner, interval.range.start))));
                            }
                            Rebase::Boundary => touched.push((*key, None)),
                        }
                    }
                }
                for (key, inner) in touched {
                    match inner {
                        Some((inner, start)) => {
                            if let Some(entry) = self.syntaxes.get(&key) {
                                let mut entry = entry.clone();
                                let entry_base = base + start;
                                let nested = entry.markup.edit(&inner, view, entry_base);
                                restyled
                                    .extend(nested.into_iter().map(|at| at.saturating_add(start)));

                                entry.folds.edit(interval_steps(&inner));
                                entry.outline.edit(interval_steps(&inner));
                                if let Some(tree) = &mut entry.tree {
                                    tree.edit(&inner, view, entry_base);
                                }
                                self.syntaxes.insert_mut(key, entry);
                            }
                        }
                        None => {
                            self.syntaxes.remove_mut(&key);
                        }
                    }
                }
            }
        }
        let cuts = self
            .shape
            .edit(interval_steps(operation))
            .into_iter()
            .chain(self.styles.edit(interval_steps(operation)));
        for cut in cuts.filter(|cut| cut.value.reaches_past_its_bytes()) {
            restyled.push(cut.at);
            if !cut.whole && cut.at > 0 {
                restyled.push(cut.at - 1);
            }
        }
        restyled.sort_unstable();
        restyled.dedup();
        restyled
    }

    pub(crate) fn carry_live_views_in(&mut self, live: &Markup, ranges: &[Range<u32>]) {
        if !self.has_inlays || !live.has_inlays {
            return;
        }
        let carried: Vec<Interval<IntervalId, Decoration>> = ranges
            .iter()
            .flat_map(|range| self.shape.query(range.clone(), Order::Ascending))
            .filter_map(|interval| {
                let Decoration::Inlay(incoming) = interval.value else {
                    return None;
                };

                if !incoming.view.carry_live() {
                    return None;
                }
                let live_interval = live.shape.find_by_id(interval.key)?;
                let Decoration::Inlay(live_inlay) = live_interval.value else {
                    return None;
                };
                if live_inlay.view.as_any().type_id() != incoming.view.as_any().type_id() {
                    return None;
                }
                Some(Interval {
                    range: interval.range.clone(),
                    greedy_left: false,
                    greedy_right: false,
                    key: *interval.key,
                    value: Decoration::Inlay(live_inlay.clone()),
                })
            })
            .collect();
        self.shape.insert(carried);
    }

    pub fn splice(
        &mut self,
        invalidated: &[Range<u32>],
        replacement: MarkupBuilder,
        store: &imba::store::Store,
        ui: &UiCtx,
        theme: &crate::theme::Theme,
    ) {
        // The STRUCTURE lane goes by key: an inlay must be correlated
        // across the reparse so a live view is adopted, not rebuilt.
        // The BULK lane goes by RANGE — "delete what lives here" needs
        // no identity, which is what lets it carry no key index at all
        // (`intervals::IntervalIndex`).
        let mut stale = Vec::new();
        let mut stale_inlays: Vec<(IntervalId, Range<u32>, Inlay)> = Vec::new();
        for range in invalidated {
            for interval in self.shape.query(range.clone(), Order::Ascending) {
                if intersects(&interval.range, range) {
                    stale.push(*interval.key);
                    if let Decoration::Inlay(inlay) = interval.value {
                        stale_inlays.push((
                            *interval.key,
                            interval.range.clone(),
                            (**inlay).clone(),
                        ));
                    }
                }
            }
        }
        self.shape.remove(stale.iter());
        for range in invalidated {
            self.styles.remove_in_range(range.clone());
        }

        let fresh: Vec<Interval<IntervalId, Decoration>> = replacement
            .intervals
            .into_iter()
            .map(|mut interval| {
                self.has_postlines =
                    self.has_postlines || matches!(interval.value, Decoration::Postline(_));
                if let Decoration::Inlay(inlay) = &mut interval.value {
                    self.has_inlays = true;

                    let previous = stale_inlays.iter().find(|(_, range, prior)| {
                        intersects(range, &interval.range)
                            && prior.view.as_any().type_id() == inlay.view.as_any().type_id()
                    });
                    if let Some((key, _, prior)) = previous {
                        let mut view = inlay.view.clone_view();
                        view.adopt_from(prior.view.as_any(), store, ui, theme);
                        inlay.view = Arc::from(view);
                        interval.key = *key;
                        return interval;
                    }
                }
                interval.key = IntervalId(self.next_key);
                self.next_key = self.next_key.wrapping_add(1);
                interval
            })
            .collect();
        self.insert_split(fresh);
    }
}

impl InlayMetrics {
    fn add_above(&mut self, inlay: &Inlay, height: Pt) {
        self.above_height += height;
        self.before_height += inlay
            .view_as::<crate::before_inlay::BeforeInlay>()
            .map_or(Pt::ZERO, |_| height);
    }

    pub(crate) fn has_instead(self) -> bool {
        self.instead_height > Pt::ZERO || self.instead_covered
    }

    pub(crate) fn content_height(self, text_height: Pt) -> Pt {
        let text_height = if self.has_instead() {
            Pt::ZERO
        } else {
            text_height
        };
        text_height.max(self.inline_height).max(self.instead_height)
    }

    pub(crate) fn total_height(self, text_height: Pt) -> Pt {
        self.above_height + self.content_height(text_height) + self.under_height
    }

    pub(crate) fn content_height_from_total(self, total_height: Pt) -> Pt {
        (total_height - self.above_height - self.under_height).max(Pt::ZERO)
    }
}

impl TextDecorationInterval {
    pub fn new(range: Range<usize>, id: StyleId) -> Self {
        Self {
            range: range.start.min(u32::MAX as usize) as u32
                ..range.end.min(u32::MAX as usize) as u32,
            id,
            weight: StyleWeight::DEFAULT,
        }
    }
}

impl MarkupBuilder {
    fn mint(&mut self) -> IntervalId {
        let key = IntervalId(self.next_key);
        self.next_key = self.next_key.wrapping_add(1);
        key
    }

    pub fn push_styled(&mut self, range: Range<u32>, id: StyleId, weight: StyleWeight) {
        self.push(range, Decoration::Styled { id, weight });
    }

    fn new() -> Self {
        Self {
            next_key: 0,
            intervals: Vec::new(),
            folds: Vec::new(),
            outline: Vec::new(),
        }
    }

    pub fn push_block_styles(&mut self, range: Range<u32>, ids: impl IntoIterator<Item = StyleId>) {
        self.push_block_layers(range, ids.into_iter().map(|id| (id, StyleWeight::DEFAULT)));
    }

    /// Block styles with the nesting the producer knows: outer
    /// layers lighter, inner heavier — the AST depth as weight.
    pub fn push_block_layers(
        &mut self,
        range: Range<u32>,
        layers: impl IntoIterator<Item = (StyleId, StyleWeight)>,
    ) {
        for (id, weight) in layers {
            self.push(range.clone(), Decoration::Styled { id, weight });
        }
    }

    pub fn push_inline(&mut self, range: Range<u32>, id: StyleId, weight: StyleWeight) {
        self.push(range, Decoration::Styled { id, weight });
    }

    pub fn push_alignment(&mut self, range: Range<u32>, alignment: crate::theme::TextAlignment) {
        self.push(range, Decoration::Alignment(alignment));
    }

    pub fn push_inlay(&mut self, range: Range<u32>, inlay: Inlay) {
        if range.start >= range.end {
            return;
        }
        let key = self.mint();
        self.intervals.push(Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value: Decoration::Inlay(Box::new(inlay)),
        });
    }

    /// A postline for the line that holds the start of `range`.
    pub fn push_postline(&mut self, range: Range<u32>, postline: Postline) {
        self.push(range, Decoration::Postline(Box::new(postline)));
    }

    pub fn push_hidden(&mut self, range: Range<u32>) {
        self.push(range, Decoration::Hidden);
    }

    pub fn push_foldable(&mut self, range: Range<u32>) {
        if range.start < range.end {
            self.folds.push(range);
        }
    }

    pub fn push_outline(&mut self, range: Range<u32>, item: OutlineItem) {
        if range.start < range.end {
            self.outline.push((range, item));
        }
    }

    pub(crate) fn take_channels(&mut self) -> (Vec<Range<u32>>, Vec<(Range<u32>, OutlineItem)>) {
        (
            std::mem::take(&mut self.folds),
            std::mem::take(&mut self.outline),
        )
    }

    fn push(&mut self, range: Range<u32>, value: Decoration) {
        if range.start >= range.end {
            return;
        }

        let key = self.mint();
        self.intervals.push(Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key,
            value,
        });
    }

    pub fn finish(self) -> Markup {
        let has_inlays = self
            .intervals
            .iter()
            .any(|interval| matches!(interval.value, Decoration::Inlay(_)));
        let has_postlines = self
            .intervals
            .iter()
            .any(|interval| matches!(interval.value, Decoration::Postline(_)));
        let mut markup = Markup {
            styles: Intervals::keyless(),
            shape: Intervals::new(),
            next_key: self.next_key,
            scope: MarkupScope::View,
            has_inlays,
            has_postlines,
            syntaxes: rpds::HashTrieMapSync::new_sync(),
        };
        markup.insert_split(self.intervals);
        markup
    }
}

pub struct InlayInterval<'a> {
    pub key: InlayKey,
    pub range: Range<u32>,
    pub inlay: &'a Inlay,
}

/// TEST SUPPORT: no production caller outside this crate.
#[doc(hidden)]
pub fn inlay_anchors_line(mode: InlayMode, interval: &Range<u32>, line: &Range<u32>) -> bool {
    if !intersects(interval, line) {
        return false;
    }

    match mode {
        InlayMode::Left | InlayMode::Above | InlayMode::Instead(_) => {
            line.start <= interval.start && interval.start < line.end
        }
        InlayMode::Right | InlayMode::Under => {
            line.start < interval.end && interval.end <= line.end
        }
    }
}

pub(crate) fn inlay_anchor_byte(mode: InlayMode, interval: &Range<u32>) -> u32 {
    match mode {
        InlayMode::Left | InlayMode::Above | InlayMode::Instead(_) => interval.start,
        InlayMode::Right | InlayMode::Under => interval.end,
    }
}

pub(crate) fn instead_constraints(mode: InlayMode, constraints: Constraints) -> Constraints {
    match mode {
        InlayMode::Instead(InsteadKind::FullLine) => Constraints {
            min: Size::new(constraints.max.width, Pt::ZERO),
            max: constraints.max,
        },
        _ => constraints,
    }
}

pub fn inlay_repair_span(mode: InlayMode, interval: &Range<u32>) -> Range<u32> {
    match mode {
        InlayMode::Left | InlayMode::Above => interval.start..interval.start.saturating_add(1),

        InlayMode::Instead(_) => interval.clone(),
        InlayMode::Right | InlayMode::Under => {
            let anchor = interval.end.saturating_sub(1);
            anchor..anchor.saturating_add(1)
        }
    }
}

impl Inlay {
    pub fn new<V>(mode: InlayMode, view: V) -> Self
    where
        V: View + Clone + Send + Sync + 'static,
        V::Command: Send + Sync + 'static,
    {
        Self {
            mode,
            view: Arc::new(PlainInlayView(view)),
            overlay: None,
        }
    }

    pub fn editing<V>(mode: InlayMode, view: V) -> Self
    where
        V: View + InlayEditing + Clone + Send + Sync + 'static,
        V::Command: Send + Sync + 'static,
    {
        Self {
            mode,
            view: Arc::new(EditingInlayView {
                view,
                carry_live: true,
            }),
            overlay: None,
        }
    }

    /// Render through the given overlay host instead of inline,
    /// spanning it edge to edge; the inlay still reserves its space
    /// in the text flow.
    pub fn over(mut self, host: imba::overlay::OverlayHost) -> Self {
        self.overlay = Some((host, InlayProjection::Span));
        self
    }

    /// Like `over`, but anchored at the minting editor's left edge —
    /// the projected widget lines up with the editor's own columns.
    pub fn over_aligned(mut self, host: imba::overlay::OverlayHost) -> Self {
        self.overlay = Some((host, InlayProjection::Aligned));
        self
    }

    pub fn view_as<V: 'static>(&self) -> Option<&V> {
        self.view.as_any().downcast_ref::<V>()
    }

    pub fn mode(&self) -> InlayMode {
        self.mode
    }

    pub(crate) fn layout<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, InlayCommand> {
        self.view.layout_view(arena, store, ui, constraints)
    }

    /// Measure with the HANDED context — the caller's warm store
    /// and UiCtx (the view layer's on the UI thread, the BackgroundLayout's
    /// on effect workers). Never mint one here: a per-measure cold
    /// ctx re-resolves typefaces on every probe.
    pub(crate) fn size(
        &self,
        store: &imba::store::Store,
        ui: &UiCtx,
        constraints: Constraints,
    ) -> Size {
        let arena = Arena::default();
        let widget = self.layout(&arena, store, ui, constraints);
        widget.size()
    }

    pub(crate) fn perform(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        range: &Range<u32>,
        command: InlayCommand,
        fx: &mut imba::effect::Effects<'_, InlayCommand>,
    ) -> (Self, Option<Operation>) {
        let mut view = self.view.clone_view();
        let edit = view.perform_view(store, ui, range, command, fx);
        (
            Self {
                mode: self.mode,
                view: Arc::from(view),
                overlay: self.overlay,
            },
            edit,
        )
    }
}

fn intersects(left: &Range<u32>, right: &Range<u32>) -> bool {
    left.start < right.end && right.start < left.end
}

enum Rebase {
    Outside,

    Inside(Operation),

    Boundary,
}

fn rebase_into(
    operation: &Operation,
    block: &Range<u32>,
    greedy_left: bool,
    greedy_right: bool,
) -> Rebase {
    use operation::op::Op;
    let mut position: u32 = 0;
    let mut inner: Vec<Op> = Vec::new();
    let mut written: u32 = 0;
    let mut touched = false;
    for op in operation.iter() {
        match &op {
            Op::Retain(len) => position = position.saturating_add(*len),
            Op::Insert(text) => {
                let after_start = match greedy_left {
                    true => position >= block.start,
                    false => position > block.start,
                };
                let before_end = match greedy_right {
                    true => position <= block.end,
                    false => position < block.end,
                };
                if after_start && before_end {
                    let at = position - block.start;
                    if at > written {
                        inner.push(Op::Retain(at - written));
                        written = at;
                    }
                    inner.push(Op::Insert(text.clone()));
                    touched = true;
                }
            }
            Op::Delete(text) => {
                let len = text.len().min(u32::MAX as usize) as u32;
                let end = position.saturating_add(len);
                if end <= block.start || position >= block.end {
                    position = end;
                    continue;
                }
                if position < block.start || end > block.end {
                    return Rebase::Boundary;
                }
                let at = position - block.start;
                if at > written {
                    inner.push(Op::Retain(at - written));
                    written = at;
                }
                inner.push(Op::Delete(text.clone()));
                written = written.saturating_add(len);
                touched = true;
                position = end;
            }
        }
    }
    match touched {
        false => Rebase::Outside,
        true => Rebase::Inside(Operation::from_ops(inner)),
    }
}

#[derive(Clone)]
pub(crate) struct FreshSyntax {
    pub key: SyntaxId,

    pub range: Range<u32>,
}

impl Markup {
    pub fn foldables_in(&self, span: Range<u32>) -> Vec<Range<u32>> {
        let mut out = Vec::new();
        self.collect_channel_folds(0, &span, &mut out);
        out.sort_by_key(|range| (range.start, range.end));
        out
    }

    pub(crate) fn collect_channel_folds_in(&self, span: &Range<u32>, out: &mut Vec<Range<u32>>) {
        self.collect_channel_folds(0, span, out);
    }

    pub fn has_outline(&self) -> bool {
        for marker in self.shape.query(0..u32::MAX, Order::Ascending) {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            let Some(syntax) = self.syntaxes.get(id) else {
                continue;
            };
            if !syntax.outline.is_empty() || syntax.markup.has_outline() {
                return true;
            }
        }
        false
    }

    pub fn outline_items(&self) -> Vec<(SyntaxId, IntervalId, Range<u32>, OutlineItem)> {
        let mut out = Vec::new();
        self.collect_outline(0, &mut out);
        out.sort_by_key(|(_, _, range, _)| (range.start, std::cmp::Reverse(range.end)));
        out
    }

    pub(crate) fn collect_outline_in(
        &self,
        base: u32,
        out: &mut Vec<(SyntaxId, IntervalId, Range<u32>, OutlineItem)>,
    ) {
        self.collect_outline(base, out);
    }

    fn collect_outline(
        &self,
        base: u32,
        out: &mut Vec<(SyntaxId, IntervalId, Range<u32>, OutlineItem)>,
    ) {
        for marker in self.shape.query(0..u32::MAX, Order::Ascending) {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            let Some(syntax) = self.syntaxes.get(id) else {
                continue;
            };
            let syntax_base = base + marker.range.start;
            for entry in syntax.outline.query(0..u32::MAX, Order::Ascending) {
                out.push((
                    *id,
                    *entry.key,
                    syntax_base + entry.range.start..syntax_base + entry.range.end,
                    entry.value.clone(),
                ));
            }
            syntax.markup.collect_outline(syntax_base, out);
        }
    }

    pub fn resolve_outline(&self, syntax: SyntaxId, key: IntervalId) -> Option<Range<u32>> {
        self.resolve_outline_from(0, syntax, key)
    }

    fn resolve_outline_from(
        &self,
        base: u32,
        syntax: SyntaxId,
        key: IntervalId,
    ) -> Option<Range<u32>> {
        for marker in self.shape.query(0..u32::MAX, Order::Ascending) {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            let Some(entry) = self.syntaxes.get(id) else {
                continue;
            };
            let syntax_base = base + marker.range.start;
            if *id == syntax {
                if let Some(found) = entry.outline.find_by_id(&key) {
                    return Some(syntax_base + found.range.start..syntax_base + found.range.end);
                }
            }
            if let Some(found) = entry.markup.resolve_outline_from(syntax_base, syntax, key) {
                return Some(found);
            }
        }
        None
    }

    pub(crate) fn outline_enclosing_from(&self, base: u32, offset: u32, out: &mut Vec<Range<u32>>) {
        let Some(local) = offset.checked_sub(base) else {
            return;
        };
        for marker in self
            .shape
            .query(local..local.saturating_add(1), Order::Ascending)
        {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            let Some(syntax) = self.syntaxes.get(id) else {
                continue;
            };
            let syntax_base = base + marker.range.start;
            if let Some(rel) = offset.checked_sub(syntax_base) {
                for entry in syntax
                    .outline
                    .query(rel..rel.saturating_add(1), Order::Ascending)
                {
                    out.push(syntax_base + entry.range.start..syntax_base + entry.range.end);
                }
            }
            syntax
                .markup
                .outline_enclosing_from(syntax_base, offset, out);
        }
    }

    fn collect_channel_folds(&self, base: u32, span: &Range<u32>, out: &mut Vec<Range<u32>>) {
        let local = span.start.saturating_sub(base)..span.end.saturating_sub(base).max(1);
        for marker in self.shape.query(local, Order::Ascending) {
            let Decoration::Syntax(id) = marker.value else {
                continue;
            };
            let Some(syntax) = self.syntaxes.get(id) else {
                continue;
            };
            let syntax_base = base + marker.range.start;
            let inner =
                span.start.saturating_sub(syntax_base)..span.end.saturating_sub(syntax_base).max(1);
            for entry in syntax.folds.query(inner, Order::Ascending) {
                let absolute = syntax_base + entry.range.start..syntax_base + entry.range.end;

                if span.start <= absolute.start && absolute.start < span.end {
                    out.push(absolute);
                }
            }
            syntax.markup.collect_channel_folds(syntax_base, span, out);
        }
    }

    pub fn styled_ranges_in(&self, span: Range<u32>) -> Vec<Range<u32>> {
        self.styles
            .query(span, Order::Ascending)
            .filter_map(|interval| match interval.value {
                Decoration::Styled { .. } => Some(interval.range.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn syntax_in(&self, span: Range<u32>) -> Vec<(SyntaxId, Range<u32>)> {
        self.shape
            .query(span, Order::Ascending)
            .filter_map(|interval| match interval.value {
                Decoration::Syntax(key) => Some((*key, interval.range.clone())),
                _ => None,
            })
            .collect()
    }
}

fn affected_span(operation: &Operation) -> Option<Range<u32>> {
    use operation::op::Op;
    let mut position: u32 = 0;
    let mut start: Option<u32> = None;
    let mut end: u32 = 0;
    for op in operation.iter() {
        match &op {
            Op::Retain(len) => position = position.saturating_add(*len),
            Op::Insert(_) => {
                start.get_or_insert(position);
                end = end.max(position);
            }
            Op::Delete(text) => {
                let len = text.len().min(u32::MAX as usize) as u32;
                start.get_or_insert(position);
                position = position.saturating_add(len);
                end = end.max(position);
            }
        }
    }
    start.map(|start| start..end.max(start).saturating_add(1))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod size_probe {
    use super::*;

    /// Every styled span stores a `Decoration` INLINE in its tree leaf,
    /// and an enum is as wide as its widest variant. A syntax
    /// highlighter only ever writes `Styled(StyleId)`.
    #[test]
    fn what_a_span_carries() {
        eprintln!(
            "[size] Decoration {} B (StyleId {} B, Inlay {} B, SyntaxId {} B)",
            std::mem::size_of::<Decoration>(),
            std::mem::size_of::<crate::theme::StyleId>(),
            std::mem::size_of::<Inlay>(),
            std::mem::size_of::<SyntaxId>(),
        );
        eprintln!(
            "[size] Interval<IntervalId, Decoration> {} B",
            std::mem::size_of::<intervals::Interval<IntervalId, Decoration>>(),
        );
    }
}
