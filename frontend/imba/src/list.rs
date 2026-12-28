// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::hash::Hash;
use std::sync::Arc;

use crate::anim::{Animation, AnimationClock, Easing, Motion};
use crate::ui::UiCtx;
use gfx::{Color, Paint, Pt, Rect, Size};
use intervals::{Interval, IntervalQuery, Intervals, Order};
use rope::{
    cursor::Cursor, cursor::SeekMode, metrics::Measure, metrics::MetricId, metrics::Metrics,
    rope::Rope,
};

use crate::{
    arena::Arena,
    constraints::Constraints,
    event::{Event, EventResult},
    store::Store,
    thunk_ext::ThunkExt,
    Thunk, View, Widget,
};

const ROW_PX: MetricId = MetricId(0);

/// The dedicated overlay host for a list's sticky lines — the pane
/// that owns the scrolling list declares it (`.overlay_host`), the
/// list plants into it.
pub const STICKY_HOST: crate::overlay::OverlayHost =
    crate::overlay::OverlayHost("imba.list-sticky");

const MAX_STICKY: usize = 4;

/// How the planted band paints around the rows it re-realizes: the
/// band must be OPAQUE (it floats over the scrolled content) and
/// close with a divider. Colors are the caller's — imba stays
/// theme-free.
#[derive(Clone, Copy)]
pub struct StickyStyle {
    pub background: Color,
    pub divider: Color,
    pub divider_width: Pt,
}

/// Resolved at display time, so the band re-themes live.
pub type StickySource = std::sync::Arc<dyn Fn(&Store) -> StickyStyle + Send + Sync>;

/// One rope element: the row view behind an `Arc`, so a rope
/// mutation (a `Child` or `SetHeight` splice clones the leaf it
/// touches — up to BRANCHING_FACTOR elements) copies refcounts, never
/// the views. A row that holds editors (documents, syntax trees) would
/// otherwise be deep-copied 32 times per command.
pub struct ListElement<T> {
    view: Arc<T>,
    height: Pt,

    /// The intrinsic width: the width of the row when nothing
    /// constrains it. Zero when the row was not measured.
    width: Pt,
}

impl<T: Clone> Clone for ListElement<T> {
    fn clone(&self) -> Self {
        Self {
            view: self.view.clone(),
            height: self.height,
            width: self.width,
        }
    }
}

/// The intrinsic width of one row, mirrored beside the rope. The rope
/// metrics subtract, so they cannot hold a maximum. The sumtree
/// summary can (docs/editor/sumtree.md).
#[derive(Clone, Copy)]
struct RowWidth(Pt);

#[derive(Clone, Copy)]
struct WidestRow(Pt);

impl sumtree::summary::Summary for WidestRow {
    fn empty() -> Self {
        Self(Pt(0.0))
    }

    fn add(&mut self, other: &Self) {
        self.0 = self.0.max(other.0);
    }
}

impl sumtree::summary::Item for RowWidth {
    type Summary = WidestRow;

    fn summary(&self) -> WidestRow {
        WidestRow(self.0)
    }
}

type RowWidths = sumtree::tree::SumTree<RowWidth>;

fn row_widths<T: Clone>(items: &Rope<ListElement<T>, ListMeasure>) -> RowWidths {
    RowWidths::from_iter(items.iter().map(|element| RowWidth(element.width)))
}

/// A row that fills the width it gets answers no intrinsic width.
fn intrinsic_width(laid: Pt) -> Pt {
    match laid.is_finite() && laid < MAX_ROW {
        true => laid.max(Pt(0.0)),
        false => Pt(0.0),
    }
}

pub struct ListMeasure;

impl<T: Clone> Measure<ListElement<T>> for ListMeasure {
    type Metrics = Metrics<1>;

    fn zero() -> Self::Metrics {
        Metrics::zero()
    }

    fn metric_at(metrics: &Self::Metrics, id: MetricId) -> u32 {
        metrics.metric_at(id)
    }

    fn add_assign(metrics: &mut Self::Metrics, other: Self::Metrics) {
        metrics.add_assign(other);
    }

    fn sub_assign(metrics: &mut Self::Metrics, other: Self::Metrics) {
        metrics.sub_assign(other);
    }

    fn measure(element: &ListElement<T>) -> Self::Metrics {
        // A row's height is a pixel count. An unbounded layout that
        // leaks Pt::MAX through here would saturate to u32::MAX and
        // WRAP the sumtree's cumulative offsets (debug: add-overflow
        // panic; release: every later row painted on top of the
        // others). Clamp at the sink — the row is still absurd, but
        // the list stays a list.
        Metrics([row_metric(element.height)])
    }
}

/// The tallest a single measured row may claim. Generous for real
/// content (half a million points), small enough that thousands of
/// clamped rows still sum far below `u32::MAX`.
const MAX_ROW: Pt = Pt(500_000.0);

/// The height tree counts in half points, so a row of 16.5pt keeps
/// its height and no gap opens under it.
const ROW_UNITS_PER_POINT: f32 = 2.0;

fn row_metric(height: Pt) -> u32 {
    (height.clamp(Pt::ZERO, MAX_ROW).0 * ROW_UNITS_PER_POINT).ceil() as u32
}

/// Where `y` falls in the height tree.
fn row_offset(y: Pt) -> u32 {
    (y.max(Pt::ZERO).0 * ROW_UNITS_PER_POINT) as u32
}

fn row_extent(metric: u32) -> Pt {
    Pt(metric as f32 / ROW_UNITS_PER_POINT)
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SeparatorStyle {
    pub color: Color,

    pub inset: Pt,
    pub thickness: Pt,
}

const SPLICE_MS: f64 = 160.0;

const UNROLL_CAP_PX: Pt = Pt(1024.0);

struct SpliceAnimation {
    start: usize,
    kind: AnimationKind,
}

enum AnimationKind {
    Scale {
        targets: Vec<Pt>,
        scale: Animation<f32>,
    },

    Unroll {
        targets: Vec<Pt>,
        edge: Animation<Pt>,
        written: usize,
    },
}

impl SpliceAnimation {
    fn len(&self) -> usize {
        match &self.kind {
            AnimationKind::Scale { targets, .. } => targets.len(),
            AnimationKind::Unroll { targets, .. } => targets.len(),
        }
    }

    fn targets(&self) -> &[Pt] {
        match &self.kind {
            AnimationKind::Scale { targets, .. } => targets,
            AnimationKind::Unroll { targets, .. } => targets,
        }
    }
}

impl Clone for SpliceAnimation {
    fn clone(&self) -> Self {
        Self {
            start: self.start,
            kind: match &self.kind {
                AnimationKind::Scale { targets, scale } => AnimationKind::Scale {
                    targets: targets.clone(),
                    scale: *scale,
                },
                AnimationKind::Unroll {
                    targets,
                    edge,
                    written,
                } => AnimationKind::Unroll {
                    targets: targets.clone(),
                    edge: *edge,
                    written: *written,
                },
            },
        }
    }
}

fn measured_slice<T: Clone, K: Clone + Eq + Hash>(
    rows: impl IntoIterator<Item = (T, Pt)>,
) -> ListSlice<T, K> {
    let mut slice = ListSlice::new();
    slice.pending = rows
        .into_iter()
        .map(|(view, height)| ListElement {
            view: Arc::new(view),
            height,
            width: Pt(0.0),
        })
        .collect();
    slice
}

#[derive(Clone, Copy, Default)]
pub struct SelectionStyle {
    pub fill: Color,

    pub accent: Color,
    pub accent_width: Pt,

    pub accent_inset: Pt,
    pub radius: Pt,

    /// A 1px hairline around the well; TRANSPARENT draws none.
    pub border: Color,
    /// The well pulls in from the row's horizontal edges by this
    /// much — an island row's selection floats, it does not touch
    /// the panel walls.
    pub inset_x: Pt,
}

struct SelectionState<K> {
    intervals: Intervals<K, ()>,

    cursor: Option<K>,

    reveal: bool,
    style: SelectionStyle,
}

impl<K: Clone + Eq + std::hash::Hash> Clone for SelectionState<K> {
    fn clone(&self) -> Self {
        Self {
            intervals: self.intervals.clone(),
            cursor: self.cursor.clone(),
            reveal: self.reveal,
            style: self.style,
        }
    }
}

pub struct ListSlice<T: Clone, K = ()> {
    pending: Vec<ListElement<T>>,
    items: Rope<ListElement<T>, ListMeasure>,

    spans: Vec<Interval<K, ()>>,
}

impl<T: Clone, K: Clone + Eq + Hash> Default for ListSlice<T, K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone, K: Clone + Eq + Hash> ListSlice<T, K> {
    pub fn new() -> Self {
        Self {
            pending: Vec::new(),
            items: Rope::from_iter([]),
            spans: Vec::new(),
        }
    }

    /// The view is the one that knows how to lay itself out, so it is
    /// laid RIGHT HERE and enters the slice already measured — the
    /// rope's invariant (every element carries its real height) holds
    /// at the door. Only for rows whose height ignores the width.
    pub fn push(&mut self, view: T, store: &Store, ui: &UiCtx)
    where
        T: View,
    {
        let size = laid_row_size(&view, store, ui);
        self.push_measured(view, size);
    }

    pub fn push_keyed(&mut self, key: K, view: T, store: &Store, ui: &UiCtx)
    where
        T: View,
    {
        let size = laid_row_size(&view, store, ui);
        let index = self.len();
        self.push_measured(view, size);
        self.cover(key, index..index + 1);
    }

    /// A row with its unconstrained size: the height, and the
    /// intrinsic width that a list in a panning scroll answers.
    fn push_measured(&mut self, view: T, size: Size) {
        self.pending.push(ListElement {
            view: Arc::new(view),
            height: size.height,
            width: intrinsic_width(size.width),
        });
    }

    /// A row whose height the caller already knows — measured at a
    /// real width (width-dependent rows) or carried over from an
    /// existing rope element.
    pub fn push_sized(&mut self, view: T, height: Pt) {
        self.pending.push(ListElement {
            view: Arc::new(view),
            height,
            width: Pt(0.0),
        });
    }

    pub fn push_keyed_sized(&mut self, key: K, view: T, height: Pt) {
        let index = self.len() as u32;
        self.push_sized(view, height);
        self.spans.push(Interval {
            range: index..index + 1,
            // NEVER greedy on the left: a keyed splice landing exactly
            // at this row's start must PUSH it down, not be absorbed —
            // a greedy start made the standing key swallow the
            // newcomer's rows (overlapping covers, every key-addressed
            // splice after that corrupting neighbors).
            greedy_left: false,
            greedy_right: false,
            key,
            value: (),
        });
    }

    /// A keyed row whose height and intrinsic width the caller
    /// carries over from a standing row (`ListView::laid_size_at`).
    pub fn push_keyed_laid(&mut self, key: K, view: T, size: Size) {
        let index = self.len();
        self.push_measured(view, size);
        self.cover(key, index..index + 1);
    }

    pub fn cover(&mut self, key: K, range: std::ops::Range<usize>) {
        self.spans.push(Interval {
            range: range.start as u32..range.end as u32,
            greedy_left: false,
            greedy_right: false,
            key,
            value: (),
        });
    }

    pub fn sealed(mut self) -> Self {
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.items = Rope::from_iter(self.items.iter().chain(pending));
        }
        self
    }

    pub fn len(&self) -> usize {
        self.items.len() + self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.pending.is_empty()
    }

    pub fn total_height(&self) -> Pt {
        row_extent(self.items.metrics().metric_at(ROW_PX))
            + self
                .pending
                .iter()
                .map(|element| element.height)
                .sum::<Pt>()
    }
}

pub struct ListView<T: Clone, K: Clone + Eq + Hash = ()> {
    items: Rope<ListElement<T>, ListMeasure>,

    /// The intrinsic width of each row of `items`, in the same order.
    /// Its summary is the widest row: the width that the list answers
    /// when nothing constrains it.
    widths: RowWidths,

    structure: Intervals<K, ()>,

    selection: Option<SelectionState<K>>,

    matches: Intervals<K, ()>,

    focused: Option<usize>,
    separators: Option<SeparatorStyle>,

    laid_width: std::sync::atomic::AtomicU32,

    /// The last layout had no width limit. A row command then
    /// measures the intrinsic width of its row again.
    panned: std::sync::atomic::AtomicBool,

    /// The viewport's top edge — the enclosing scroll's own
    /// `scroll_y`, pushed in via `View::scrolled` from the scroll's
    /// perform (docs/editor/viewport-preservation.md §3.1). Height mutations
    /// read it to anchor what the user was looking at.
    viewport_top: Pt,

    /// The viewport's band height, from the same traversal report —
    /// what `page_index` steps by.
    viewport_height: Pt,

    /// Where the anchored content sits AFTER a height mutation above
    /// the viewport — set by the mutation door, read by the settle
    /// pulse, cleared when the next Viewport report lands. Absolute,
    /// so repeated pulses converge instead of compounding.
    settle_to: Option<Pt>,

    /// An armed keyed reveal, independent of selection: `reveal_row`
    /// scrolls a row into view without touching what is selected.
    /// Resolved against the LIVE rope on every clock, so splices
    /// between arming and landing re-aim it for free; cleared by the
    /// `Revealed` round trip, or when the key leaves the list.
    row_reveal: Option<(K, crate::event::Placement)>,

    /// The armed TAIL ask — FOLLOW MODE: keep the list's bottom edge
    /// visible. A STANDING mode, not a one-shot: satisfaction only
    /// quiets the clock (growth re-asks — a landing storm that
    /// re-heights history must not strand the follow mid-list); the
    /// ask dies only SUPERSEDED, when the viewport moves up — the
    /// user's hand outranks the follow.
    tail_reveal: bool,

    /// Stall bookkeeping for the pending reveal / tail ask:
    /// (viewport top, target top, consecutive clocks there). Reset
    /// by movement of either, by arming, and by `Revealed`.
    reveal_stall: Option<(Pt, Pt, u32)>,

    animations: Vec<SpliceAnimation>,

    generation: u64,

    /// Sticky parent lines (see `with_sticky`).
    sticky: Option<StickySource>,
}

#[derive(Clone)]
pub enum ListCommand<C> {
    Child(usize, C),

    Focus(usize, Option<Box<ListCommand<C>>>),

    /// THE selection edit and THE selection signal — one variant.
    /// Absolute row index, resolved by the initiator at the edge
    /// (the keyboard controller's table, the mouse arm, a
    /// speed-search landing). The perform arm is the one mutation
    /// door (`key_at → select_only`); a surface reacts to selection
    /// by matching this in the command stream it already routes
    /// (docs/ui/list-keyboard.md §2).
    Select(usize),

    /// THE activation signal. The list itself does nothing with it —
    /// it exists so the surface receives activation uniformly,
    /// parameterized by what triggered it.
    Activate(usize, ActivateTrigger),

    /// The widget re-observed its viewport on a traversal
    /// (docs/editor/viewport-preservation.md §3.1): top and band
    /// height; the retained copies refresh, and any pending
    /// correction is superseded — the scroll that moved the top
    /// knows better than the door did.
    ViewportTop(Pt, Pt),

    SetHeight(usize, Pt),

    Animate(AnimationClock),

    Revealed,

    /// The clock found the pending reveal (or tail ask) unsatisfied
    /// with the viewport at `top` aiming at `target` — stall
    /// bookkeeping. A run of identical reports means the scroller
    /// RESTED short of the target (a native scroller's grid may
    /// never meet a fractional row top); past the grace the clock
    /// road goes quiet instead of ticking forever.
    RevealStalled {
        top: Pt,
        target: Pt,
    },
}

impl<C: std::fmt::Display> std::fmt::Display for ListCommand<C> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ListCommand::Child(_, command) => command.fmt(out),
            ListCommand::Focus(..) => out.write_str("list focus"),
            ListCommand::Select(_) => out.write_str("list select"),
            ListCommand::Activate(..) => out.write_str("list activate"),
            ListCommand::ViewportTop(..) => out.write_str("list viewport"),
            ListCommand::SetHeight(..) => out.write_str("list set height"),
            ListCommand::Animate(_) => out.write_str("list animate"),
            ListCommand::Revealed => out.write_str("list revealed"),
            ListCommand::RevealStalled { .. } => out.write_str("list reveal stalled"),
        }
    }
}

/// EXHAUSTIVE on purpose: a surface must match every trigger and
/// decide what each means for it (click browses vs Enter jumps).
/// There is no default to hide behind, and a future trigger breaks
/// every match — forcing exactly the per-surface decision it should.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActivateTrigger {
    Enter,
    Click,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    First,
    Last,
}

/// The list's row rope — the PREBUILT form a `ListView` mounts O(1).
/// `measured` is the one linear builder: workers build bulk ropes
/// and hand them over; a UI-thread call site composing
/// `from_rope(measured(..))` states the linear cost exactly where it
/// is paid, instead of hiding it inside a constructor.
pub type ListRope<T> = Rope<ListElement<T>, ListMeasure>;

pub fn measured<T: Clone>(items: impl IntoIterator<Item = (T, Pt)>) -> ListRope<T> {
    Rope::from_iter(items.into_iter().map(|(view, height)| ListElement {
        view: Arc::new(view),
        height,
        width: Pt(0.0),
    }))
}

impl<T: Clone, K: Clone + Eq + Hash> ListView<T, K> {
    /// The mount state — rows arrive later (splices, landings).
    pub fn empty() -> Self {
        Self::from_rope(Rope::from_iter([]))
    }

    pub fn empty_at(width: Pt) -> Self {
        Self::from_rope_at(width, Rope::from_iter([]))
    }

    pub fn from_rope(items: ListRope<T>) -> Self {
        Self::from_rope_at(Pt::NAN, items)
    }

    pub(crate) fn from_rope_at(width: Pt, items: ListRope<T>) -> Self {
        Self {
            widths: row_widths(&items),
            items,
            structure: Intervals::new(),
            selection: None,
            matches: Intervals::new(),
            focused: None,
            separators: None,
            laid_width: std::sync::atomic::AtomicU32::new(width.0.to_bits()),
            panned: std::sync::atomic::AtomicBool::new(false),
            viewport_top: Pt(0.0),
            viewport_height: Pt(0.0),
            settle_to: None,
            row_reveal: None,
            tail_reveal: false,
            reveal_stall: None,
            animations: Vec::new(),
            generation: 0,
            sticky: None,
        }
    }

    pub fn from_slice_at(width: Pt, slice: ListSlice<T, K>) -> Self {
        let mut list = Self::from_slice(slice);
        list.laid_width = std::sync::atomic::AtomicU32::new(width.0.to_bits());
        list
    }

    pub fn from_slice(slice: ListSlice<T, K>) -> Self {
        let slice = slice.sealed();
        let mut list = Self::empty();
        list.widths = row_widths(&slice.items);
        list.items = slice.items;

        list.structure.insert(slice.spans);
        list
    }

    /// Sticky parent lines: while a node's subtree fills the top of
    /// the viewport, the node's OWN row is planted at the top of the
    /// list (into `STICKY_HOST`). Parenthood is the list's own
    /// structure — any node whose span covers more rows than its own
    /// qualifies; chains nest up to a small depth. The planted line
    /// is the live row view RE-REALIZED, so everything the row offers
    /// (buttons, chevrons, presses) keeps working in the plant.
    pub fn with_sticky(mut self, style: StickySource) -> Self {
        self.sticky = Some(style);
        self
    }

    pub fn with_selection(mut self, style: SelectionStyle) -> Self {
        self.selection = Some(SelectionState {
            intervals: Intervals::new(),
            cursor: None,
            reveal: false,
            style,
        });
        self
    }

    pub fn set_selection_style(&mut self, style: SelectionStyle) {
        if let Some(selection) = &mut self.selection {
            selection.style = style;
        }
    }

    #[doc(hidden)]
    pub fn selection_style(&self) -> Option<SelectionStyle> {
        self.selection.as_ref().map(|selection| selection.style)
    }

    pub fn structure_keys(&self) -> Intervals<K, ()> {
        self.structure.clone()
    }

    pub fn row_range(&self, key: &K) -> Option<std::ops::Range<usize>> {
        self.structure
            .find_by_id(key)
            .map(|interval| interval.range.start as usize..interval.range.end as usize)
    }

    pub fn spans_within(&self, range: std::ops::Range<usize>) -> Vec<(K, std::ops::Range<usize>)> {
        let (start, end) = (range.start as u32, range.end as u32);
        self.structure
            .query(start..end.max(start.saturating_add(1)), Order::Ascending)
            .filter(|interval| {
                interval.range.start >= start
                    && interval.range.end <= end
                    && interval.range.end - interval.range.start > 1
            })
            .map(|interval| {
                (
                    interval.key.clone(),
                    interval.range.start as usize..interval.range.end as usize,
                )
            })
            .collect()
    }

    /// The row's measured height, straight from the rope — carriers
    /// re-splicing existing rows bring these along instead of
    /// re-measuring.
    pub fn height_at(&self, index: usize) -> Option<Pt> {
        let mut cursor = self.items.cursor();
        cursor
            .seek_to_index(index as u32)
            .then(|| cursor.element().height)
    }

    /// A row view CLONE — the test oracle's read; ropes only hand
    /// out borrows through live cursors.
    #[doc(hidden)]
    pub fn view_at(&self, index: usize) -> Option<T> {
        if self.items.is_empty() {
            return None;
        }
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(index as u32) {
            return None;
        }
        Some((*cursor.element().view).clone())
    }

    /// A row view SHARED — the refcount hop for a read that only
    /// measures or inspects (the chat's height accounting), never a
    /// copy of the row's content.
    pub fn shared_at(&self, index: usize) -> Option<Arc<T>> {
        if self.items.is_empty() {
            return None;
        }
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(index as u32) {
            return None;
        }
        Some(Arc::clone(&cursor.element().view))
    }

    pub fn key_at(&self, index: usize) -> Option<&K> {
        let index = index as u32;
        self.structure
            .query(index..index.saturating_add(1), Order::Ascending)
            .filter(|interval| interval.range.contains(&index))
            .min_by_key(|interval| interval.range.end - interval.range.start)
            .map(|interval| interval.key)
    }

    pub fn depth_at(&self, index: usize) -> usize {
        let index = index as u32;
        self.structure
            .query(index..index.saturating_add(1), Order::Ascending)
            .filter(|interval| interval.range.contains(&index))
            .count()
            .saturating_sub(1)
    }

    pub fn cursor(&self) -> Option<&K> {
        self.selection.as_ref()?.cursor.as_ref()
    }

    pub fn selected(&self) -> Vec<K> {
        let Some(selection) = &self.selection else {
            return Vec::new();
        };
        selection
            .intervals
            .query(0..u32::MAX, Order::Ascending)
            .map(|interval| interval.key.clone())
            .collect()
    }

    pub fn is_selected(&self, key: &K) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| selection.intervals.find_by_id(key).is_some())
    }

    pub fn select_only(&mut self, key: K) {
        let Some(range) = self.own_row(&key) else {
            return;
        };
        let Some(selection) = &mut self.selection else {
            return;
        };
        selection.intervals = Intervals::new();
        selection.intervals.insert([Interval {
            range,
            greedy_left: false,
            greedy_right: false,
            key: key.clone(),
            value: (),
        }]);
        selection.cursor = Some(key);
        selection.reveal = true;
    }

    /// `select_only` WITHOUT arming the reveal: a content rebuild
    /// re-asserting the selection it preserved by key is bookkeeping,
    /// not a user move — only the user's own step may scroll. Find's
    /// streaming batches re-selected the cursor per landing and
    /// teleported the dock to the cursor's row every time.
    pub fn reselect_quiet(&mut self, key: K) {
        let reveal = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.reveal);
        self.select_only(key);
        if let Some(selection) = &mut self.selection {
            selection.reveal = reveal;
        }
    }

    /// Forget the retained viewport and any pending door correction:
    /// the owner replaced the content WHOLESALE (a fresh result set)
    /// and reset its scroller to the top. Resolving the old door
    /// against the new rows would re-aim the scroll at whatever row
    /// happens to share the old anchor's key.
    pub fn reset_viewport(&mut self) {
        self.viewport_top = Pt(0.0);
        self.settle_to = None;
    }

    pub fn toggle_selected(&mut self, key: K) {
        let Some(range) = self.own_row(&key) else {
            return;
        };
        let Some(selection) = &mut self.selection else {
            return;
        };
        if selection.intervals.find_by_id(&key).is_some() {
            selection.intervals.remove([&key]);
        } else {
            selection.intervals.insert([Interval {
                range,
                greedy_left: false,
                greedy_right: false,
                key: key.clone(),
                value: (),
            }]);
        }
        selection.cursor = Some(key);
        selection.reveal = true;
    }

    /// TEST/PROBE: the retained viewport top (the last observation
    /// the scroller reported) — perf suites assert scroll landings.
    pub fn probe_viewport_top(&self) -> Pt {
        self.viewport_top
    }

    /// The retained viewport band height, from the same report — 0
    /// until the first traversal observes one.
    pub fn probe_viewport_height(&self) -> Pt {
        self.viewport_height
    }

    pub fn cancel_reveal(&mut self) {
        if let Some(selection) = &mut self.selection {
            selection.reveal = false;
        }
        self.row_reveal = None;
        self.tail_reveal = false;
        self.reveal_stall = None;
    }

    /// Arm a keyed reveal WITHOUT selecting: `TopLeftAt` pins the
    /// row's top edge to the viewport's (clamped at the end of the
    /// list), `EnsureVisible` is the golden-section scroll-into-view.
    /// Works on keys whose content has not landed yet — the reveal
    /// aims at the row's reserved extent and survives its swap.
    pub fn reveal_row(&mut self, key: K, placement: crate::event::Placement) {
        self.row_reveal = Some((key, placement));
        self.reveal_stall = None;
    }

    /// Arm the TAIL ask: scroll so the list's bottom edge is visible
    /// and keep aiming there as the content grows — the transcript's
    /// follow mode. A viewport that moves UP supersedes it; reaching
    /// the tail disarms it; the next arm is the caller's call.
    pub fn reveal_tail(&mut self) {
        self.tail_reveal = true;
        self.reveal_stall = None;
    }

    pub fn clear_selection(&mut self) {
        if let Some(selection) = &mut self.selection {
            selection.intervals = Intervals::new();
            selection.cursor = None;
            selection.reveal = false;
        }
    }

    /// The cursor's own row — the anchor every relative query
    /// resolves from.
    pub fn cursor_index(&self) -> Option<usize> {
        self.cursor()
            .and_then(|key| self.own_row_index(key))
            .filter(|_| !self.items.is_empty())
    }

    /// `cursor_step`'s walk minus the mutation: the row a ±delta
    /// step over KEYED rows lands on (clamped at the ends; the
    /// cursor's own row when it cannot move). The initiator turns
    /// the answer into `ListCommand::Select(index)` so the edit
    /// descends the command stream (docs/ui/list-keyboard.md §2).
    pub fn step_index(&self, delta: isize) -> Option<usize> {
        if self.selection.is_none() || self.items.is_empty() {
            return None;
        }
        let at = self.cursor_index().unwrap_or(0);
        let len = self.items.len();
        let step = if delta >= 0 { 1isize } else { -1 };
        let mut index = at as isize;
        let mut remaining = delta.abs();
        let mut landed: Option<usize> = self.key_at(at).map(|_| at);
        while remaining > 0 {
            index += step;
            if index < 0 || index >= len as isize {
                break;
            }
            if self.key_at(index as usize).is_some() {
                landed = Some(index as usize);
                remaining -= 1;
            }
        }
        landed
    }

    /// The first/last KEYED row.
    pub fn edge_index(&self, edge: Edge) -> Option<usize> {
        if self.selection.is_none() || self.items.is_empty() {
            return None;
        }
        let len = self.items.len();
        match edge {
            Edge::First => (0..len).find(|&index| self.key_at(index).is_some()),
            Edge::Last => (0..len).rev().find(|&index| self.key_at(index).is_some()),
        }
    }

    /// One viewport extent from the cursor's row, snapped to a keyed
    /// row (walking on in `direction`, falling back toward the
    /// cursor). The extent arrives with the scroll's traversal
    /// report; before the first report there is no page to step.
    pub fn page_index(&self, direction: isize) -> Option<usize> {
        if self.selection.is_none() || self.items.is_empty() {
            return None;
        }
        let extent = self.viewport_height;
        if extent <= Pt(0.0) {
            return None;
        }
        let at = self.cursor_index().unwrap_or(0);
        let (top, _) = self.row_span(at)?;
        let len = self.items.len();
        let target = if direction >= 0 {
            top + extent
        } else {
            (top - extent).max(Pt(0.0))
        };
        let landed = self.index_at_y(target).unwrap_or(len - 1);
        if self.key_at(landed).is_some() {
            return Some(landed);
        }
        let keyed = |index: &usize| self.key_at(*index).is_some();
        if direction >= 0 {
            (landed..len)
                .find(keyed)
                .or_else(|| (0..landed).rev().find(keyed))
        } else {
            (0..=landed)
                .rev()
                .find(keyed)
                .or_else(|| (landed..len).find(keyed))
        }
    }

    pub fn cursor_step(&mut self, delta: isize) {
        if let Some(index) = self.step_index(delta) {
            if let Some(key) = self.key_at(index).cloned() {
                self.select_only(key);
            }
        }
    }

    fn own_row(&self, key: &K) -> Option<std::ops::Range<u32>> {
        let start = self.structure.find_by_id(key)?.range.start;
        Some(start..start + 1)
    }

    fn own_row_index(&self, key: &K) -> Option<usize> {
        self.own_row(key).map(|range| range.start as usize)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn focused(&self) -> Option<usize> {
        self.focused
    }

    pub fn rows(&self) -> impl Iterator<Item = T> + '_ {
        self.items.iter().map(|element| (*element.view).clone())
    }

    pub fn rows_from(&self, index: usize) -> impl Iterator<Item = T> + '_ {
        let mut cursor = self.items.cursor();
        let seeked = cursor.seek_to_index(index as u32);
        seeked
            .then(|| cursor.iter().map(|element| (*element.view).clone()))
            .into_iter()
            .flatten()
    }

    pub fn total_height(&self) -> Pt {
        row_extent(self.items.metrics().metric_at(ROW_PX))
    }

    /// The intrinsic width of the widest row: one read of the root
    /// summary.
    pub fn widest_row(&self) -> Pt {
        self.widths.summary().0
    }

    /// The height and the intrinsic width of a standing row, for a
    /// slice that carries the row over (`ListSlice::push_keyed_laid`).
    pub fn laid_size_at(&self, index: usize) -> Option<Size> {
        let height = self.height_at(index)?;
        let width = self.widths.get(index)?.0;
        Some(Size::new(width, height))
    }

    pub fn laid_width(&self) -> Pt {
        Pt(f32::from_bits(
            self.laid_width.load(std::sync::atomic::Ordering::Relaxed),
        ))
    }

    pub fn row_span(&self, index: usize) -> Option<(Pt, Pt)> {
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(index as u32) {
            return None;
        }
        let top = row_extent(cursor.position().metric_at(ROW_PX));
        let height = row_extent(cursor.element_metrics().metric_at(ROW_PX));
        Some((top, height))
    }

    pub fn index_at_y(&self, y: Pt) -> Option<usize> {
        if self.items.is_empty() || y < Pt(0.0) {
            return None;
        }
        let mut cursor = self.items.cursor();
        if !cursor.seek(ROW_PX, row_offset(y), SeekMode::After) {
            return None;
        }
        Some(cursor.index() as usize)
    }

    pub fn splice(
        &mut self,
        range: std::ops::Range<usize>,
        rows: impl IntoIterator<Item = (T, Pt)>,
    ) {
        self.splice_slice(range, measured_slice(rows));
    }

    pub fn splice_slice(&mut self, range: std::ops::Range<usize>, slice: ListSlice<T, K>) {
        self.splice_impl(range, slice.sealed());
    }

    pub fn splice_animated(
        &mut self,
        range: std::ops::Range<usize>,
        rows: impl IntoIterator<Item = (T, Pt)>,
    ) {
        self.splice_slice_animated(range, measured_slice(rows));
    }

    pub fn splice_slice_animated(&mut self, range: std::ops::Range<usize>, slice: ListSlice<T, K>) {
        let slice = slice.sealed();
        let len = self.items.len();
        let start = range.start.min(len);
        let old_extent = self.extent_of(start..range.end.clamp(start, len));
        let new_extent = slice.total_height();
        if new_extent <= Pt(f32::EPSILON) {
            return self.splice_impl(range, slice);
        }
        if new_extent <= old_extent {
            let targets: Vec<Pt> = slice.items.iter().map(|element| element.height).collect();
            let from_scale = (old_extent / new_extent).max(0.0);
            let mut scale = Animation::done(
                from_scale,
                Motion::Ease {
                    duration_ms: SPLICE_MS,
                    easing: Easing::EaseOut,
                },
            );
            scale.set(1.0);
            let mut scaled = slice;
            scaled.items = Rope::from_iter(scaled.items.iter().map(|element| ListElement {
                height: element.height * from_scale,
                ..element.clone()
            }));
            self.splice_impl(range, scaled);
            self.animations.push(SpliceAnimation {
                start,
                kind: AnimationKind::Scale { targets, scale },
            });
            return;
        }

        let mut unrolled: Vec<Pt> = Vec::new();
        let mut extent = Pt::ZERO;
        for element in slice.items.iter() {
            if extent >= UNROLL_CAP_PX {
                break;
            }
            unrolled.push(element.height);
            extent += element.height;
        }
        let prefix = unrolled.len();
        let mut rezeroed = slice;
        rezeroed.items =
            Rope::from_iter(rezeroed.items.iter().enumerate().map(|(index, element)| {
                ListElement {
                    height: if index < prefix {
                        Pt(0.0)
                    } else {
                        element.height
                    },
                    ..element.clone()
                }
            }));
        self.splice_impl(range, rezeroed);

        let from = old_extent.min(extent);
        let mut edge = Animation::done(
            from,
            Motion::Ease {
                duration_ms: SPLICE_MS,
                easing: Easing::EaseOut,
            },
        );
        edge.set(extent);
        let written = self.apply_unroll_frame(start, &unrolled, from, 0, false);
        self.animations.push(SpliceAnimation {
            start,
            kind: AnimationKind::Unroll {
                targets: unrolled,
                edge,
                written,
            },
        });
    }

    fn apply_unroll_frame(
        &mut self,
        start: usize,
        targets: &[Pt],
        value: Pt,
        written: usize,
        settle: bool,
    ) -> usize {
        let mut cum = Pt::ZERO;
        let mut crossed = 0usize;
        for target in targets {
            if cum + *target <= value {
                cum += *target;
                crossed += 1;
            } else {
                break;
            }
        }
        let from = written.min(crossed);
        let mut frame: Vec<Pt> = targets[from..crossed].to_vec();
        if !settle && crossed < targets.len() {
            frame.push((value - cum).max(Pt(0.0)));
        }
        if !frame.is_empty() {
            self.set_heights(start + from, frame.into_iter());
        }
        if settle {
            let tail: Vec<Pt> = targets[crossed..].to_vec();
            if !tail.is_empty() {
                self.set_heights(start + crossed, tail.into_iter());
            }
        }
        crossed
    }

    fn extent_of(&self, range: std::ops::Range<usize>) -> Pt {
        if range.is_empty() || self.items.is_empty() {
            return Pt(0.0);
        }
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(range.start as u32) {
            return Pt(0.0);
        }
        let top = row_extent(cursor.position().metric_at(ROW_PX));

        let bottom = match range.end < self.items.len() {
            true if cursor.seek_to_index(range.end as u32) => {
                row_extent(cursor.position().metric_at(ROW_PX))
            }
            _ => self.total_height(),
        };
        bottom - top
    }

    fn set_heights(&mut self, start: usize, heights: impl ExactSizeIterator<Item = Pt>) {
        if heights.len() == 0 || self.items.is_empty() {
            return;
        }
        let door = self.door_anchor();
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(start as u32) {
            return;
        }
        let mut rebuilt = Vec::with_capacity(heights.len());
        for height in heights {
            let mut element = cursor.element().clone();
            element.height = height;
            rebuilt.push(element);
            if !cursor.advance() {
                break;
            }
        }
        let count = rebuilt.len() as u32;
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(start as u32) {
            return;
        }
        cursor.delete(count);
        cursor.insert(Rope::from_iter(rebuilt));
        self.items = cursor.rope();
        self.door_resolve(door);
    }

    fn reconcile_animations(&mut self, range: std::ops::Range<usize>, inserted: usize) {
        let animations = std::mem::take(&mut self.animations);
        let mut settled: Vec<SpliceAnimation> = Vec::new();
        let mut kept = Vec::new();
        for mut animation in animations {
            let end = animation.start + animation.len();
            if end <= range.start {
                kept.push(animation);
            } else if animation.start >= range.end {
                animation.start = animation.start - (range.end - range.start) + inserted;
                kept.push(animation);
            } else {
                settled.push(animation);
            }
        }
        self.animations = kept;
        for animation in settled {
            let targets: Vec<Pt> = animation.targets().to_vec();
            self.set_heights(animation.start, targets.into_iter());
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The viewport anchor, captured BEFORE a height mutation: the
    /// keyed row under the reported viewport top, the offset into it
    /// and the top itself (docs/editor/viewport-preservation.md §3).
    fn door_anchor(&self) -> Option<(K, Pt, Pt)> {
        let top = self.viewport_top;
        if top <= Pt(0.25) || self.items.is_empty() {
            return None;
        }
        let mut cursor = self.items.cursor();
        if !cursor.seek(ROW_PX, row_offset(top), SeekMode::After) {
            return None;
        }
        let key = self.key_at(cursor.index() as usize)?.clone();
        let row_top = row_extent(cursor.position().metric_at(ROW_PX));
        Some((key, top - row_top, top))
    }

    /// Resolve the captured anchor against the mutated rope; if the
    /// anchored row moved, note where the viewport must re-aim. A
    /// deleted anchor row keeps plain pixels — the fallback.
    fn door_resolve(&mut self, anchor: Option<(K, Pt, Pt)>) {
        let Some((key, dy, was)) = anchor else {
            return;
        };
        let Some(interval) = self.structure.find_by_id(&key) else {
            return;
        };
        let mut cursor = self.items.cursor();
        if !cursor.seek_to_index(interval.range.start) {
            return;
        }
        let fresh = row_extent(cursor.position().metric_at(ROW_PX)) + dy;
        if (fresh - was).abs() > Pt(0.25) {
            self.settle_to = Some(fresh);
        }
    }

    fn splice_impl(&mut self, range: std::ops::Range<usize>, slice: ListSlice<T, K>) {
        let door = self.door_anchor();
        self.generation += 1;
        let len = self.items.len();
        let start = range.start.min(len);
        let end = range.end.clamp(start, len);
        let inserted = slice.items;
        let inserted_len = inserted.len();
        self.reconcile_animations(start..end, inserted_len);
        self.widths = self.widths.splice([sumtree::tree::Splice {
            range: start..end,
            insert: inserted
                .iter()
                .map(|element| RowWidth(element.width))
                .collect(),
        }]);

        if start == len {
            if inserted_len > 0 {
                if len == 0 {
                    self.items = inserted;
                } else {
                    let mut cursor = self.items.cursor();
                    if !cursor.seek_to_index(len as u32 - 1) {
                        return;
                    }
                    let last = cursor.element().clone();
                    cursor.delete(1u32);
                    cursor.insert(Rope::from_iter(
                        std::iter::once(last).chain(inserted.iter()),
                    ));
                    self.items = cursor.rope();
                }
            }
        } else {
            let mut cursor = self.items.cursor();
            if !cursor.seek_to_index(start as u32) {
                return;
            }
            cursor.delete((end - start) as u32);
            cursor.insert(inserted);
            self.items = cursor.rope();
        }

        let (start_u, end_u) = (start as u32, end as u32);
        let covered = |intervals: &Intervals<K, ()>| -> Vec<K> {
            intervals
                .query(
                    start_u..end_u.max(start_u.saturating_add(1)),
                    Order::Ascending,
                )
                .filter(|interval| start_u <= interval.range.start && interval.range.end <= end_u)
                .map(|interval| interval.key.clone())
                .collect()
        };

        let mut steps = Vec::with_capacity(3);
        if start > 0 {
            steps.push(intervals::EditStep::Retain(start_u));
        }
        if inserted_len > 0 {
            steps.push(intervals::EditStep::Insert(inserted_len as u32));
        }
        if end > start {
            steps.push(intervals::EditStep::Delete((end - start) as u32));
        }
        let stale = covered(&self.structure);
        self.structure.remove(stale.iter());
        self.structure.edit(steps.iter().copied());

        let shifted = slice.spans.into_iter().map(|mut interval| {
            interval.range.start = interval.range.start.saturating_add(start_u);
            interval.range.end = interval.range.end.saturating_add(start_u);
            interval
        });
        self.structure.insert(shifted.collect::<Vec<_>>());

        let displaced_selection: Vec<K> = match &mut self.selection {
            Some(selection) => {
                let stale = covered(&selection.intervals);
                selection.intervals.remove(stale.iter());
                selection.intervals.edit(steps.iter().copied());
                stale
            }
            None => Vec::new(),
        };
        let displaced_matches: Vec<K> = if self.matches.is_empty() {
            Vec::new()
        } else {
            let stale = covered(&self.matches);
            self.matches.remove(stale.iter());
            self.matches.edit(steps.iter().copied());
            stale
        };

        for key in displaced_selection {
            if let (Some(range), Some(selection)) = (self.own_row(&key), &mut self.selection) {
                selection.intervals.insert([Interval {
                    range,
                    greedy_left: false,
                    greedy_right: false,
                    key,
                    value: (),
                }]);
            }
        }
        for key in displaced_matches {
            if let Some(range) = self.own_row(&key) {
                self.matches.insert([Interval {
                    range,
                    greedy_left: false,
                    greedy_right: false,
                    key,
                    value: (),
                }]);
            }
        }
        self.door_resolve(door);

        self.focused = self.focused.and_then(|focused| {
            if focused < start {
                Some(focused)
            } else if focused < end {
                None
            } else {
                Some(focused - (end - start) + inserted_len)
            }
        });

        let repoint = self
            .selection
            .as_ref()
            .and_then(|selection| selection.cursor.clone())
            .is_some_and(|cursor| self.structure.find_by_id(&cursor).is_none());
        if repoint {
            let landing = self
                .key_at(start.min(self.items.len().saturating_sub(1)))
                .cloned();
            if let Some(selection) = &mut self.selection {
                selection.intervals = Intervals::new();
                selection.cursor = None;
                selection.reveal = false;
            }
            if let Some(key) = landing {
                if let (Some(range), Some(selection)) = (self.own_row(&key), &mut self.selection) {
                    selection.intervals.insert([Interval {
                        range,
                        greedy_left: false,
                        greedy_right: false,
                        key: key.clone(),
                        value: (),
                    }]);
                    selection.cursor = Some(key);
                }
            }
        }
    }
}

/// The OPERATIONS reach-through: the keyboard controller and the
/// speed-search lane address a `ListView` buried under a scroll (or
/// deeper) without knowing the nesting — one line of forwarding per
/// wrapper (docs/ui/list-keyboard.md §3). Operations, never
/// structure: the row type never appears.
/// `term`'s characters appear in `haystack` in order (case folded
/// for ASCII) — the speed-search and completion filter.
pub fn subsequence_match(haystack: &str, term: &str) -> bool {
    let mut chars = term.chars();
    let mut wanted = chars.next();
    for present in haystack.chars() {
        match wanted {
            Some(next) if next.eq_ignore_ascii_case(&present) => wanted = chars.next(),
            Some(_) => {}
            None => break,
        }
    }
    wanted.is_none()
}

pub trait ListOps: crate::View {
    type Key: Clone + Eq + Hash + Send + Sync + 'static;

    fn set_matches(&mut self, keys: &[Self::Key]);
    fn clear_matches(&mut self);
    fn match_count(&self) -> usize;

    // The read queries the key table resolves ABSOLUTE indices with.
    fn cursor_index(&self) -> Option<usize>;
    fn step_index(&self, delta: isize) -> Option<usize>;
    fn matched_step_index(&self, delta: isize) -> Option<usize>;
    fn edge_index(&self, edge: Edge) -> Option<usize>;
    fn matched_edge_index(&self, edge: Edge) -> Option<usize>;
    fn page_index(&self, direction: isize) -> Option<usize>;

    /// The COMPOSITIONAL addressing: each wrapper wraps its inner's
    /// answer, so an initiator emits list commands blind to nesting.
    fn select_command(&self, index: usize) -> Self::Command;
    fn activate_command(&self, index: usize, trigger: ActivateTrigger) -> Self::Command;

    /// The inspection inverses, for surfaces reacting to the stream:
    /// peel their own layer and ask inward. `Some` iff the command
    /// is (or carries) the matching `ListCommand` variant.
    fn selected_index(command: &Self::Command) -> Option<usize>;
    fn activated(command: &Self::Command) -> Option<(usize, ActivateTrigger)>;
}

impl<T, K> ListView<T, K>
where
    T: View + Clone,
    T::Command: Send + 'static,
    K: Clone + Eq + Hash + Send + Sync + 'static,
{
    /// `step_matched`'s walk minus the mutation: the matched row a
    /// ±delta step lands on (wrapping; delta 0 = the first match
    /// at/after the cursor).
    pub fn matched_step_index(&self, delta: isize) -> Option<usize> {
        if self.matches.is_empty() {
            return None;
        }
        let at = self.cursor_index().unwrap_or(0) as u32;
        let first = |order: Order, range: std::ops::Range<u32>| -> Option<usize> {
            self.matches
                .query(range.clone(), order)
                .find(|interval| {
                    interval.range.end > range.start && interval.range.start < range.end
                })
                .map(|interval| interval.range.start as usize)
        };
        let len = self.items.len() as u32;
        if delta == 0 {
            first(Order::Ascending, at..len).or_else(|| first(Order::Ascending, 0..len))
        } else if delta > 0 {
            first(Order::Ascending, at.saturating_add(1)..len)
                .or_else(|| first(Order::Ascending, 0..len))
        } else {
            first(Order::Descending, 0..at).or_else(|| first(Order::Descending, 0..len))
        }
    }

    /// The first/last MATCHED row.
    pub fn matched_edge_index(&self, edge: Edge) -> Option<usize> {
        if self.matches.is_empty() {
            return None;
        }
        let len = self.items.len() as u32;
        let order = match edge {
            Edge::First => Order::Ascending,
            Edge::Last => Order::Descending,
        };
        self.matches
            .query(0..len, order)
            .next()
            .map(|interval| interval.range.start as usize)
    }

    pub fn step_matched(&mut self, delta: isize) {
        if let Some(index) = self.matched_step_index(delta) {
            if let Some(key) = self.key_at(index).cloned() {
                self.select_only(key);
            }
        }
    }
}

impl<T, K> ListOps for ListView<T, K>
where
    T: View + Clone,
    T::Command: Send + 'static,
    K: Clone + Eq + Hash + Send + Sync + 'static,
{
    type Key = K;

    fn set_matches(&mut self, keys: &[K]) {
        let mut matches = Intervals::new();
        matches.insert(
            keys.iter()
                .filter_map(|key| {
                    let range = self.own_row(key)?;
                    Some(Interval {
                        range,
                        greedy_left: false,
                        greedy_right: false,
                        key: key.clone(),
                        value: (),
                    })
                })
                .collect::<Vec<_>>(),
        );
        self.matches = matches;
    }

    fn clear_matches(&mut self) {
        self.matches = Intervals::new();
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn cursor_index(&self) -> Option<usize> {
        ListView::cursor_index(self)
    }

    fn step_index(&self, delta: isize) -> Option<usize> {
        ListView::step_index(self, delta)
    }

    fn matched_step_index(&self, delta: isize) -> Option<usize> {
        ListView::matched_step_index(self, delta)
    }

    fn edge_index(&self, edge: Edge) -> Option<usize> {
        ListView::edge_index(self, edge)
    }

    fn matched_edge_index(&self, edge: Edge) -> Option<usize> {
        ListView::matched_edge_index(self, edge)
    }

    fn page_index(&self, direction: isize) -> Option<usize> {
        ListView::page_index(self, direction)
    }

    fn select_command(&self, index: usize) -> Self::Command {
        ListCommand::Select(index)
    }

    fn activate_command(&self, index: usize, trigger: ActivateTrigger) -> Self::Command {
        ListCommand::Activate(index, trigger)
    }

    fn selected_index(command: &Self::Command) -> Option<usize> {
        match command {
            ListCommand::Select(index) => Some(*index),
            ListCommand::Focus(_, Some(then)) => Self::selected_index(then),
            _ => None,
        }
    }

    fn activated(command: &Self::Command) -> Option<(usize, ActivateTrigger)> {
        match command {
            ListCommand::Activate(index, trigger) => Some((*index, *trigger)),
            ListCommand::Focus(_, Some(then)) => Self::activated(then),
            _ => None,
        }
    }
}

impl<V> ListOps for crate::scroll::ScrollView<V>
where
    V: ListOps + crate::View,
    Self: crate::View<Command = crate::scroll::ScrollCommand<V::Command>>,
{
    type Key = V::Key;

    fn set_matches(&mut self, keys: &[Self::Key]) {
        self.content_mut().set_matches(keys);
    }
    fn clear_matches(&mut self) {
        self.content_mut().clear_matches();
    }
    fn match_count(&self) -> usize {
        self.content().match_count()
    }
    fn cursor_index(&self) -> Option<usize> {
        self.content().cursor_index()
    }
    fn step_index(&self, delta: isize) -> Option<usize> {
        self.content().step_index(delta)
    }
    fn matched_step_index(&self, delta: isize) -> Option<usize> {
        self.content().matched_step_index(delta)
    }
    fn edge_index(&self, edge: Edge) -> Option<usize> {
        self.content().edge_index(edge)
    }
    fn matched_edge_index(&self, edge: Edge) -> Option<usize> {
        self.content().matched_edge_index(edge)
    }
    fn page_index(&self, direction: isize) -> Option<usize> {
        self.content().page_index(direction)
    }
    fn select_command(&self, index: usize) -> Self::Command {
        crate::scroll::ScrollCommand::Content(self.content().select_command(index))
    }
    fn activate_command(&self, index: usize, trigger: ActivateTrigger) -> Self::Command {
        crate::scroll::ScrollCommand::Content(self.content().activate_command(index, trigger))
    }
    fn selected_index(command: &Self::Command) -> Option<usize> {
        match command {
            crate::scroll::ScrollCommand::Content(inner) => V::selected_index(inner),
            _ => None,
        }
    }
    fn activated(command: &Self::Command) -> Option<(usize, ActivateTrigger)> {
        match command {
            crate::scroll::ScrollCommand::Content(inner) => V::activated(inner),
            _ => None,
        }
    }
}

impl<T: Clone, K: Clone + Eq + Hash> Clone for ListView<T, K> {
    fn clone(&self) -> Self {
        Self {
            items: self.items.clone(),
            widths: self.widths.clone(),
            structure: self.structure.clone(),
            selection: self.selection.clone(),
            matches: self.matches.clone(),
            focused: self.focused,
            separators: self.separators,
            laid_width: std::sync::atomic::AtomicU32::new(
                self.laid_width.load(std::sync::atomic::Ordering::Relaxed),
            ),
            panned: std::sync::atomic::AtomicBool::new(
                self.panned.load(std::sync::atomic::Ordering::Relaxed),
            ),
            viewport_top: self.viewport_top,
            viewport_height: self.viewport_height,
            settle_to: self.settle_to,
            row_reveal: self.row_reveal.clone(),
            tail_reveal: self.tail_reveal,
            reveal_stall: self.reveal_stall,
            animations: self.animations.clone(),
            generation: self.generation,
            sticky: self.sticky.clone(),
        }
    }
}

/// Lays a row view once to learn its height — the store carries the
/// theme; fonts resolve identically under a fresh `UiCtx`.
/// Lays a row view once to learn its height — with the CALLER's
/// `UiCtx`, so font caches are the app's own, warm ones: a
/// measurement costs a text measure, never a font-manager build.
fn laid_row_size<T: View>(view: &T, store: &Store, ui: &UiCtx) -> Size {
    let arena = Arena::default();
    let thunk = crate::layout::Layout::layout(
        view.display(&arena, store, ui),
        &arena,
        Constraints {
            min: Size::default(),
            max: Size::new(Pt::MAX, Pt::MAX),
        },
    );
    let size = thunk.size();
    drop(thunk);
    size
}

impl<T, K> View for ListView<T, K>
where
    T: View + Clone,
    T::Command: Send + 'static,
    K: Clone + Eq + Hash + Send + Sync + 'static,
{
    type Command = ListCommand<T::Command>;

    fn destroy(&mut self, store: &mut Store, fx: &mut crate::effect::Effects<'_, Self::Command>) {
        for (index, element) in self.items.iter().enumerate() {
            let mut view = element.view.clone();
            fx.scope(
                move |command| ListCommand::Child(index, command),
                |fx| Arc::make_mut(&mut view).destroy(store, fx),
            );
        }
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            ListCommand::Child(index, command) => {
                if self.items.is_empty() {
                    return;
                }
                let mut cursor = self.items.cursor();
                if !cursor.seek_to_index(index as u32) {
                    return;
                }
                // The element leaves the rope BEFORE it performs: with
                // the rope's reference gone, `make_mut` on a uniquely
                // held view writes in place; a view some snapshot still
                // shares copies once — never the leaf's neighbours.
                let mut element = cursor.element().clone();
                cursor.delete(1u32);
                // The list's own rope goes too: the cursor's zipper is
                // the one holder now, and `cursor.rope()` below hands
                // the list its items back.
                self.items = Rope::new();
                fx.scope(
                    move |command| ListCommand::Child(index, command),
                    |fx| Arc::make_mut(&mut element.view).perform(store, ui, command, fx),
                );

                let laid_width = Pt(f32::from_bits(
                    self.laid_width.load(std::sync::atomic::Ordering::Relaxed),
                ));
                if laid_width.is_finite() {
                    let frame = Arena::default();
                    let live = crate::layout::Layout::layout(
                        element.view.display(&frame, store, ui),
                        &frame,
                        Constraints {
                            min: Size::default(),
                            max: Size::new(laid_width, Pt::MAX),
                        },
                    )
                    .size()
                    .height;
                    if (live - element.height).abs() > Pt(0.25) {
                        element.height = live;
                    }
                }
                if self.panned.load(std::sync::atomic::Ordering::Relaxed) {
                    element.width =
                        intrinsic_width(laid_row_size(element.view.as_ref(), store, ui).width);
                    self.widths = self.widths.set(index, RowWidth(element.width));
                }
                cursor.insert(Rope::from_iter([element]));
                self.items = cursor.rope();
            }
            ListCommand::Focus(index, then) => {
                // A press into the rows is the HAND too: expanding a
                // tool call at the tail must keep the pressed row in
                // place, not get yanked to the grown bottom. The
                // next arm (a stream batch near the tail) resumes
                // the follow.
                self.tail_reveal = false;
                self.focused = Some(index.min(self.items.len().saturating_sub(1)));
                if let Some(command) = then {
                    self.perform(store, ui, *command, fx);
                }
            }
            ListCommand::Select(index) => {
                if let Some(key) = self.key_at(index).cloned() {
                    self.select_only(key);
                }
            }
            // Activation is the SURFACE's signal — the list has no
            // opinion on what Enter or a click means.
            ListCommand::Activate(..) => {}
            ListCommand::Animate(now) => {
                let mut animations = std::mem::take(&mut self.animations);
                let mut index = 0;
                while index < animations.len() {
                    let animation = &mut animations[index];
                    let start = animation.start;
                    let done = match &mut animation.kind {
                        AnimationKind::Scale { targets, scale } => {
                            scale.advance(now);
                            let value = scale.value();
                            if scale.running() {
                                let frame: Vec<Pt> =
                                    targets.iter().map(|target| *target * value).collect();
                                self.set_heights(start, frame.into_iter());
                                false
                            } else {
                                let targets = targets.clone();
                                self.set_heights(start, targets.into_iter());
                                true
                            }
                        }
                        AnimationKind::Unroll {
                            targets,
                            edge,
                            written,
                        } => {
                            edge.advance(now);
                            let value = edge.value();
                            let running = edge.running();
                            let targets = targets.clone();
                            let was = *written;
                            let crossed =
                                self.apply_unroll_frame(start, &targets, value, was, !running);
                            match &mut animations[index].kind {
                                AnimationKind::Unroll { written, .. } => *written = crossed,
                                _ => unreachable!(),
                            }
                            !running
                        }
                    };
                    if done {
                        animations.swap_remove(index);
                    } else {
                        index += 1;
                    }
                }
                self.animations = animations;
            }
            ListCommand::ViewportTop(top, height) => {
                // A viewport that moved UP supersedes the tail ask —
                // the user scrolled away from the follow; re-emitting
                // would fight their hand. Two upward reports are NOT
                // the hand: the list's OWN anchor correction (a
                // sleeping row above shrank to its real height —
                // the report matches the pending `settle_to`), and a
                // RESIZE (the scroller's band changed height in the
                // same report; a hand moves the viewport, it never
                // reshapes it).
                let own_correction = self
                    .settle_to
                    .is_some_and(|target| (target - top).abs() < Pt(0.5));
                let resized = (height - self.viewport_height).abs() > Pt(0.25)
                    || self.viewport_height == Pt(0.0);
                // A report still AT the bottom edge is no escape
                // either — a shrinking row clamps the scroller down
                // a few pixels; the hand leaving the follow leaves
                // the tail.
                let at_tail =
                    top + height >= row_extent(self.items.metrics().metric_at(ROW_PX)) - Pt(1.0);
                if top + Pt(0.25) < self.viewport_top && !own_correction && !resized && !at_tail {
                    if self.tail_reveal && std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
                        eprintln!(
                            "[reveal] tail superseded: top {top} was {} height {height} settle {:?}",
                            self.viewport_top, self.settle_to
                        );
                    }
                    self.tail_reveal = false;
                }
                self.viewport_top = top;
                self.viewport_height = height;
                self.settle_to = None;
                // Retained-viewport bookkeeping only — nothing a
                // frame paints moved. The quiet commit keeps the
                // standing tree alive through the observation.
                fx.quiet();
            }
            ListCommand::Revealed => {
                self.row_reveal = None;
                if let Some(selection) = &mut self.selection {
                    selection.reveal = false;
                }
                self.reveal_stall = None;
            }
            ListCommand::RevealStalled { top, target } => {
                self.reveal_stall = Some(match self.reveal_stall {
                    Some((at, aim, clocks))
                        if (at - top).abs() < Pt(0.25) && (aim - target).abs() < Pt(0.25) =>
                    {
                        (at, aim, clocks.saturating_add(1))
                    }
                    _ => (top, target, 1),
                });
                // Bookkeeping: nothing a frame paints moved.
                fx.quiet();
            }
            ListCommand::SetHeight(index, height) => {
                if self.items.is_empty() {
                    return;
                }
                let door = self.door_anchor();
                let mut cursor = self.items.cursor();
                if !cursor.seek_to_index(index as u32) {
                    return;
                }
                let mut element = cursor.element().clone();
                element.height = height;
                cursor.delete(1u32);
                cursor.insert(Rope::from_iter([element]));
                self.items = cursor.rope();
                self.door_resolve(door);
                if self.settle_to.is_some() {
                    fx.settle();
                }
            }
        }
    }

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> crate::focus::FocusData<'w, Self::Command> {
        use crate::event::EventResult;
        use crate::focus::FocusData;
        let Some(index) = self.focused else {
            return FocusData::default();
        };
        if self.items.is_empty() {
            return FocusData::default();
        }
        // Ropes only hand out borrows through live cursors, so the
        // owned answers (commands, location) are drained through one
        // cursor here and every handler re-seeks on the call — a
        // state walk per ask, nothing laid.
        let (commands, location, seat, bindings) = {
            let mut cursor = self.items.cursor();
            match cursor.seek_to_index(index as u32) {
                true => {
                    let mut data = cursor.element().view.focus_data(store, ui);
                    (
                        std::mem::take(&mut data.commands),
                        data.location.take(),
                        data.seat.take(),
                        std::mem::take(&mut data.bindings),
                    )
                }
                false => return FocusData::default(),
            }
        };
        let with_row =
            move |f: &mut dyn FnMut(FocusData<'_, T::Command>) -> EventResult<T::Command>| {
                let mut cursor = self.items.cursor();
                match cursor.seek_to_index(index as u32) {
                    true => f(cursor.element().view.focus_data(store, ui))
                        .map(|command| ListCommand::Child(index, command)),
                    false => EventResult::Ignored,
                }
            };
        FocusData {
            commands: commands
                .into_iter()
                .map(|presentable| presentable.map(|command| ListCommand::Child(index, command)))
                .collect(),
            on_key: Some(Box::new(move |key, mods| {
                with_row(&mut |mut data| data.key(key, mods))
            })),
            on_text: Some(Box::new(move |text| {
                with_row(&mut |mut data| data.text(text))
            })),
            clipboard: Some(Box::new(move |visit| {
                with_row(&mut |mut data| match data.clipboard.as_mut() {
                    Some(seat) => seat(visit),
                    None => EventResult::Ignored,
                })
            })),
            location,
            seat,
            bindings,
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        ListLayout {
            list: self,
            store,
            ui,
        }
    }
}

/// The list at the offered width (or, under a panning scroll, at its
/// widest row) and the total height of its rows.
struct ListLayout<'a, T: Clone, K: Clone + Eq + Hash> {
    list: &'a ListView<T, K>,
    store: &'a Store,
    ui: &'a UiCtx,
}

impl<T: Clone, K: Clone + Eq + Hash> crate::layout::LayoutValue for ListLayout<'_, T, K> {}

impl<'a, T, K> crate::layout::Layout<'a, ListCommand<T::Command>> for ListLayout<'a, T, K>
where
    T: View + Clone,
    T::Command: Send + 'static,
    K: Clone + Eq + Hash + Send + Sync + 'static,
{
    type Thunk = crate::ThunkBox<'a, ListCommand<T::Command>>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> crate::ThunkBox<'a, ListCommand<T::Command>> {
        let ListLayout { list, store, ui } = *self;
        // A panning scroll does not constrain the width: the list
        // is then as wide as its widest row, and never narrower
        // than the viewport.
        let panned = constraints.open_width();
        let width = match panned {
            true => list.widest_row().max(constraints.min.width),
            false => constraints.max.width,
        };
        let rect_of = |key: &K| -> Option<Rect> {
            let index = list.own_row_index(key)?;
            let mut cursor = list.items.cursor();
            if !cursor.seek_to_index(index as u32) {
                return None;
            }
            let top = row_extent(cursor.position().metric_at(ROW_PX));
            let height = row_extent(cursor.element_metrics().metric_at(ROW_PX));
            Some(Rect::from_xywh(Pt(0.0), top, width.max(Pt(0.5)), height))
        };
        // The armed keyed reveal outranks the selection's: it is
        // explicit navigation. A key that left the list resolves
        // to a `Revealed` round trip that disarms it. The TAIL
        // ask fills remaining silence: the bottom edge, resolved
        // against the LIVE total, riding Jump so the follow (and
        // a fresh view's first landing) never glides.
        let total = row_extent(list.items.metrics().metric_at(ROW_PX));
        let (reveal, reveal_lost) = match &list.row_reveal {
            Some((key, placement)) => match rect_of(key) {
                Some(rect) => {
                    if std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
                        eprintln!("[reveal] list realize: armed row resolves to {rect:?}");
                    }
                    (Some((rect, *placement, crate::event::Motion::Auto)), false)
                }
                None => {
                    if std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
                        eprintln!("[reveal] list realize: armed row NOT IN LIST (lost)");
                    }
                    (None, true)
                }
            },
            None => (
                list.selection
                    .as_ref()
                    .filter(|selection| selection.reveal)
                    .and_then(|selection| rect_of(selection.cursor.as_ref()?))
                    .map(|rect| {
                        (
                            rect,
                            crate::event::Placement::EnsureVisible,
                            crate::event::Motion::Auto,
                        )
                    }),
                false,
            ),
        };
        // The follow mode's standing ask: a 2px strip above the
        // very edge (the satisfaction check tolerates fractional
        // scroller landings), resolved against the LIVE total on
        // every realize.
        let tail_ask = list.tail_reveal.then(|| {
            Rect::from_xywh(
                Pt(0.0),
                (total - Pt(1.0)).max(Pt(0.0)),
                width.max(Pt(0.5)),
                Pt(0.5),
            )
        });
        crate::ThunkBox::new(
            arena,
            crate::thunk_ext::recording(
                ListWidget {
                    items: &list.items,
                    structure: &list.structure,
                    selectable: list.selection.is_some(),
                    selection: list.selection.as_ref(),
                    matches: &list.matches,
                    settle_to: list.settle_to,
                    viewport_top: list.viewport_top,
                    reveal,
                    reveal_lost,
                    tail_ask,
                    reveal_stall: list.reveal_stall,
                    animations: &list.animations,
                    separators: list.separators,
                    sticky: list.sticky.as_ref().map(|source| source(store)),
                    store,
                    ui,
                    child_constraints: Constraints {
                        min: Size::default(),
                        max: Size::new(width, Pt::MAX),
                    },
                    size: Size::new(width, row_extent(list.items.metrics().metric_at(ROW_PX))),
                    focused: list.focused,
                },
                move || {
                    list.laid_width
                        .store(width.0.to_bits(), std::sync::atomic::Ordering::Relaxed);
                    list.panned
                        .store(panned, std::sync::atomic::Ordering::Relaxed);
                },
            ),
        )
    }
}

struct ListWidget<'a, T: Clone, K: Clone + Eq + Hash> {
    items: &'a Rope<ListElement<T>, ListMeasure>,
    structure: &'a Intervals<K, ()>,
    selectable: bool,
    selection: Option<&'a SelectionState<K>>,
    matches: &'a Intervals<K, ()>,
    settle_to: Option<Pt>,
    viewport_top: Pt,

    reveal: Option<(Rect, crate::event::Placement, crate::event::Motion)>,
    reveal_lost: bool,
    /// The follow mode's live bottom-edge strip, when armed.
    tail_ask: Option<Rect>,
    reveal_stall: Option<(Pt, Pt, u32)>,
    animations: &'a [SpliceAnimation],
    separators: Option<SeparatorStyle>,
    sticky: Option<StickyStyle>,
    store: &'a Store,
    ui: &'a UiCtx,
    child_constraints: Constraints,
    size: Size,
    focused: Option<usize>,
}

impl<T, K> ListWidget<'_, T, K>
where
    T: View + Clone,
    K: Clone + Eq + Hash,
{
    fn row_rect(&self, cursor: &Cursor<ListElement<T>, ListMeasure>) -> Rect {
        let top = row_extent(cursor.position().metric_at(ROW_PX));
        let height = row_extent(cursor.element_metrics().metric_at(ROW_PX));
        Rect::from_xywh(Pt(0.0), top, self.size.width, height)
    }

    /// The row's selection chrome, if any (none without a selection
    /// state, none for an untouched row).
    fn backdrop(&self, index: u32) -> Option<Backdrop> {
        let selection = self.selection?;
        let covers = |intervals: &Intervals<K, ()>| {
            intervals
                .query(index..index.saturating_add(1), Order::Ascending)
                .any(|interval| interval.range.contains(&index))
        };
        let matched = !self.matches.is_empty() && covers(self.matches);
        let covered = covers(&selection.intervals);
        (matched || covered).then_some(Backdrop {
            style: selection.style,
            matched,
            covered,
        })
    }

    fn cursor_at_y(&self, y: Pt) -> Option<Cursor<ListElement<T>, ListMeasure>> {
        if self.items.is_empty() {
            return None;
        }
        let mut cursor = self.items.cursor();
        cursor
            .seek(ROW_PX, row_offset(y), SeekMode::After)
            .then_some(cursor)
    }

    fn for_visible(
        &self,
        viewport: Rect,
        mut visit: impl FnMut(&Cursor<ListElement<T>, ListMeasure>, Rect),
    ) {
        let Some(mut cursor) = self.cursor_at_y(viewport.top) else {
            return;
        };
        loop {
            let rect = self.row_rect(&cursor);
            if rect.top >= viewport.bottom {
                break;
            }
            visit(&cursor, rect);
            if !cursor.advance() {
                break;
            }
        }
    }

    /// The parent chain to PLANT for this viewport: for the row under
    /// the (stack-consumed) top edge, the enclosing nodes — outermost
    /// first — whose own rows have scrolled behind the stack. A node
    /// encloses when its structure span covers more rows than its
    /// own; at a boundary the incoming node's real row IS at the top,
    /// so nothing plants and the handoff is seamless.
    fn sticky_chain(&self, viewport: Rect) -> Vec<StickyLine<T>> {
        let mut lines: Vec<StickyLine<T>> = Vec::new();
        let mut consumed = Pt::ZERO;
        while lines.len() < MAX_STICKY {
            let probe_y = viewport.top + consumed;
            if probe_y >= viewport.bottom {
                break;
            }
            let Some(cursor) = self.cursor_at_y(probe_y) else {
                break;
            };
            let probe = cursor.index();
            let mut parents: Vec<std::ops::Range<u32>> = self
                .structure
                .query(probe..probe.saturating_add(1), Order::Ascending)
                .filter(|interval| {
                    interval.range.start <= probe
                        && probe < interval.range.end
                        && interval.range.end - interval.range.start > 1
                })
                .map(|interval| interval.range.clone())
                .collect();
            parents.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
            parents.dedup_by(|a, b| a.start == b.start);
            if parents.len() <= lines.len() {
                break;
            }
            if !lines
                .iter()
                .zip(parents.iter())
                .all(|(line, span)| line.index == span.start as usize)
            {
                break;
            }
            let span = parents[lines.len()].clone();
            let mut row = self.items.cursor();
            if !row.seek_to_index(span.start) {
                break;
            }
            let top = row_extent(row.position().metric_at(ROW_PX));
            let height = row_extent(row.element_metrics().metric_at(ROW_PX));
            if top >= probe_y || height <= Pt(0.0) {
                break;
            }
            lines.push(StickyLine {
                index: span.start as usize,
                view: row.element().view.clone(),
                height,
            });
            consumed += height;
        }
        lines
    }
}

struct StickyLine<T> {
    index: usize,
    view: Arc<T>,
    height: Pt,
}

/// The planted band: an overlay over the scrolled list re-realizing
/// the parent rows LIVE — commands route as the rows' own
/// (`Child(index, …)`), so a planted row's buttons work exactly like
/// the real one's. Opaque background, closing divider; presses stop
/// here (the band shadows what it covers).
struct StickyLines<'a, T: Clone> {
    rows: Vec<StickyLine<T>>,
    style: StickyStyle,
    store: &'a Store,
    ui: &'a UiCtx,
    child_constraints: Constraints,

    /// Where the list's content starts inside the pane-wide band.
    content_left: Pt,
    size: Size,
}

impl<'a, T: Clone> StickyLines<'a, T> {
    fn line_at(&self, y: Pt) -> Option<(&StickyLine<T>, Pt)> {
        let mut top = Pt::ZERO;
        for line in &self.rows {
            if y < top + line.height {
                return Some((line, top));
            }
            top += line.height;
        }
        None
    }
}

impl<'a, T> Widget<'a, ListCommand<T::Command>> for StickyLines<'a, T>
where
    T: View + Clone,
    T::Command: 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<ListCommand<T::Command>> {
        let route =
            |line: &StickyLine<T>, event: &Event<'_>| -> EventResult<ListCommand<T::Command>> {
                let index = line.index;
                let child_viewport = Rect::from_xywh(
                    Pt(0.0),
                    Pt(0.0),
                    self.child_constraints.max.width.max(Pt(0.5)),
                    line.height,
                );
                crate::layout::Layout::layout(
                    line.view.display(arena, self.store, self.ui),
                    arena,
                    self.child_constraints,
                )
                .focus_scope(false)
                .realize(arena, child_viewport)
                .handle_event(arena, event, child_viewport)
                .map(move |command| ListCommand::Child(index, command))
            };
        match event {
            Event::Paint {
                canvas,
                grid,
                focused,
            } => {
                let bounds = Rect::from_size(self.size);
                let mut paint = Paint::default();
                paint.set_anti_alias(false);
                paint.set_color(self.style.background);
                canvas.draw_rect(grid.rect(bounds), &paint);

                let mut merged: EventResult<ListCommand<T::Command>> = EventResult::Ignored;
                let mut top = Pt::ZERO;
                for line in &self.rows {
                    let line_grid = grid.translated(self.content_left, top);
                    canvas.save();
                    canvas.translate(grid.x(self.content_left), grid.y(top));
                    canvas.clip_rect(
                        line_grid.rect(Rect::from_xywh(
                            Pt(0.0),
                            Pt(0.0),
                            (bounds.width() - self.content_left).max(Pt(0.0)),
                            line.height,
                        )),
                        false,
                    );
                    let result = route(
                        line,
                        &Event::Paint {
                            canvas: *canvas,
                            grid: line_grid,
                            focused: *focused,
                        },
                    );
                    merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(result);
                    canvas.restore();
                    top += line.height;
                }

                paint.set_color(self.style.divider);
                canvas.draw_rect(
                    grid.rect(Rect::from_xywh(
                        Pt(0.0),
                        bounds.bottom - self.style.divider_width,
                        bounds.width(),
                        self.style.divider_width,
                    )),
                    &paint,
                );
                merged
            }
            // Presses mirror the list's own: the planted row FOCUSES,
            // exactly as its real twin would.
            Event::MouseDown { point, .. } => match self.line_at(point.y) {
                Some((line, top)) => {
                    let index = line.index;
                    match route(line, &event.translated(-self.content_left, -top)) {
                        EventResult::Handled(mut handled) if !handled.commands.is_empty() => {
                            EventResult::command(ListCommand::Focus(
                                index,
                                Some(Box::new(handled.commands.remove(0))),
                            ))
                        }
                        _ => EventResult::command(ListCommand::Focus(index, None)),
                    }
                }
                None => EventResult::handled(),
            },
            _ => EventResult::Ignored,
        }
    }
}

impl<'a, T, K> Thunk<'a, ListCommand<T::Command>> for ListWidget<'a, T, K>
where
    T: View + Clone,
    T::Command: 'a,
    K: Clone + Eq + Hash,
{
    fn size(&self) -> Size {
        self.size
    }

    /// The VISIBLE rows lay out and realize here, ONCE, as a
    /// container's children: their overlays drain on the spot, and
    /// paint, events and the IME fold run against the same widgets.
    /// Rows past the viewport are never built; a row mid-unroll (a
    /// splice animation) is clipped to its growing rect like any
    /// child. Selection and match tints ride below each row,
    /// separators are leaves of their own.
    fn realize(
        self,
        arena: &'a Arena,
        viewport: Rect,
    ) -> crate::WidgetBox<'a, ListCommand<T::Command>> {
        let mut rows = crate::container::Container::new(arena, self.size);
        let mut placed = Vec::new();
        self.for_visible(viewport, |cursor, rect| {
            placed.push((cursor.index() as usize, cursor.element().height, rect));
        });
        let mut visible = Vec::with_capacity(placed.len());
        for (index, height, rect) in placed {
            // The row view is borrowed from the ROPE, which the
            // widget already holds at `'a` (the store-held list
            // lends it through `display`): nothing owning outlives
            // this loop. The leaked arena cursor that used to stand
            // here pinned a full rope snapshot per realize — the
            // canvas memory leak.
            let Some(element) = self.items.get(index as u32) else {
                continue;
            };
            let thunk = crate::layout::Layout::layout(
                element.view.display(arena, self.store, self.ui),
                arena,
                self.child_constraints,
            );
            let live = thunk.size().height;
            let thunk = thunk
                .focus_scope(self.focused == Some(index))
                .map(move |command| ListCommand::Child(index, command));
            match self.backdrop(index as u32) {
                Some(backdrop) => rows.place(
                    rect.left,
                    rect.top,
                    thunk.paint_below(move |_, canvas, grid, rect| {
                        backdrop.paint(canvas, grid, rect)
                    }),
                ),
                None => rows.place(rect.left, rect.top, thunk),
            }
            visible.push(VisibleRow {
                index,
                rect,
                height,
                live,
            });
        }
        if let Some(style) = self.separators {
            for row in visible.iter().filter(|row| row.index > 0) {
                let rect = row.rect;
                rows.place(
                    rect.left + style.inset,
                    rect.top - style.thickness * 0.5,
                    crate::leaf::leaf::<ListCommand<T::Command>>(
                        (rect.width() - style.inset * 2.0).max(Pt(0.0)),
                        style.thickness,
                    )
                    .paint_instead(move |_, canvas, grid, rect| {
                        let mut paint = Paint::default();
                        paint.set_anti_alias(true);
                        paint.set_color(style.color);
                        canvas.draw_rect(grid.rect(rect), &paint);
                    }),
                );
            }
        }
        crate::WidgetBox::new(
            arena,
            RealizedList {
                rows: rows.realize_into(viewport),
                visible,
                list: self,
                viewport,
                arena,
            },
        )
    }
}

/// What paints UNDER a row: the match tint, the selection fill with
/// its accent — the list's selection state, read once at realize.
#[derive(Clone, Copy)]
struct Backdrop {
    style: SelectionStyle,
    matched: bool,
    covered: bool,
}

impl Backdrop {
    fn paint(&self, canvas: &gfx::Canvas<'_>, grid: gfx::Grid, rect: Rect) {
        let style = self.style;
        let radius = grid.length(style.radius);
        if self.matched {
            let fill = style.fill;
            let mut paint = Paint::default();
            paint.set_color(Color::from_argb(fill.a() / 3, fill.r(), fill.g(), fill.b()));
            canvas.draw_rect(grid.rect(rect), &paint);
        }
        if self.covered {
            let well = Rect::new(
                rect.left + style.inset_x,
                rect.top,
                rect.right - style.inset_x,
                rect.bottom,
            );
            let rect = grid.rect(well);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(style.fill);
            canvas.draw_round_rect(rect, radius, radius, &paint);
            if style.border != Color::TRANSPARENT {
                let mut stroke = Paint::default();
                stroke.set_anti_alias(true);
                stroke.set_style(gfx::PaintStyle::Stroke);
                let hairline = grid.length(Pt(0.5));
                let half = hairline * 0.5;
                stroke.set_stroke_width(hairline);
                stroke.set_color(style.border);
                canvas.draw_round_rect(rect.with_inset((half, half)), radius, radius, &stroke);
            }
            if style.accent_width > Pt(0.0) {
                let mut accent = Paint::default();
                accent.set_color(style.accent);
                canvas.draw_rect(
                    grid.rect(Rect::from_xywh(
                        well.left,
                        well.top + style.accent_inset,
                        style.accent_width,
                        (well.height() - style.accent_inset * 2.0).max(Pt(0.0)),
                    )),
                    &accent,
                );
            }
        }
    }
}

/// A placed row: its index and rect in the list, the height the
/// rope holds and the height its layout measured.
struct VisibleRow {
    index: usize,
    rect: Rect,
    height: Pt,
    live: Pt,
}

struct RealizedList<'a, T: View + Clone, K: Clone + Eq + Hash> {
    list: ListWidget<'a, T, K>,

    /// The visible rows, realized once (see `ListWidget::realize`).
    rows: crate::container::RealizedContainer<'a, ListCommand<T::Command>>,
    visible: Vec<VisibleRow>,

    viewport: Rect,

    arena: &'a Arena,
}

impl<'a, T, K> RealizedList<'a, T, K>
where
    T: View + Clone,
    T::Command: 'a,
    K: Clone + Eq + Hash,
{
    fn sticky_overlay(
        &self,
        viewport: Rect,
    ) -> Option<crate::overlay::Overlay<'a, ListCommand<T::Command>>> {
        let style = self.list.sticky?;
        if viewport.top <= Pt(0.0) || viewport.height() <= Pt(0.0) {
            return None;
        }
        let rows = self.list.sticky_chain(viewport);
        if rows.is_empty() {
            return None;
        }
        let height: Pt = rows.iter().map(|line| line.height).sum();
        let width = self.list.size.width;
        let store = self.list.store;
        let ui = self.list.ui;
        let child_constraints = self.list.child_constraints;
        let arena = self.arena;
        Some(crate::overlay::Overlay {
            host: STICKY_HOST,
            attachment: crate::overlay::Attachment::Cover,
            anchor: Rect::from_xywh(Pt(0.0), viewport.top, width.max(Pt(0.5)), height),
            content: Box::new(move |host_size: Size, anchor: Rect| {
                let widget = StickyLines {
                    rows,
                    style,
                    store,
                    ui,
                    child_constraints,
                    content_left: anchor.left.max(Pt(0.0)),
                    size: Size::new(host_size.width.max(Pt(0.5)), height),
                };
                vec![(
                    gfx::Point::new(Pt(0.0), anchor.top),
                    crate::ThunkBox::new(arena, crate::eager(widget)),
                )]
            }),
        })
    }

    /// Paint is the container's; the list adds what paint REPORTS
    /// (docs/ui/UI.md, "Paint: layout reports back"): a row whose
    /// laid height differs from the rope's, and the viewport top.
    fn paint(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<ListCommand<T::Command>> {
        let list = &self.list;
        let mut merged = self.rows.handle_event(arena, event, viewport);
        for row in &self.visible {
            let animating = list.animations.iter().any(|animation| {
                (animation.start..animation.start + animation.len()).contains(&row.index)
            });
            if !animating && (row.live - row.height).abs() > Pt(0.25) {
                // The BELT, not the mechanism: heights are supposed to
                // land as data through the command road (a build's
                // landing, a placed cell, the editor repair). A report
                // here in the steady state is a store edit per frame —
                // and a scroll that edits the store re-lays the window.
                // HIMARK_TRACE_HEIGHTS names the rows that still drift.
                if std::env::var_os("HIMARK_TRACE_HEIGHTS").is_some() {
                    eprintln!(
                        "[heights] paint belt: row {} stored {:.1} -> live {:.1}",
                        row.index, row.height, row.live
                    );
                }
                merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(
                    EventResult::command(ListCommand::SetHeight(row.index, row.live)),
                );
            }
        }
        // Re-observe the viewport top from paint too — the belt for
        // programmatic `set_scroll_y` placements, which raise no
        // pulse (docs §3.1). THROTTLED like the editor's paint
        // report: a host scroller slides the band under this list
        // every frame, and an exact report per paint made every
        // scrolled frame noisy — the host redrew on each report, so
        // the band never rode its margin. The settle pulse stays the
        // exact road; a pending correction keeps the belt exact too,
        // so the landed correction is what clears it.
        let slack = match list.settle_to {
            Some(_) => Pt(0.25),
            None => (viewport.height() * 0.5).max(Pt(0.5)),
        };
        if (viewport.top - list.viewport_top).abs() > slack {
            merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(
                EventResult::command(ListCommand::ViewportTop(viewport.top, viewport.height())),
            );
        }
        match merged {
            EventResult::Ignored => EventResult::handled(),
            merged => merged,
        }
    }

    fn broadcast(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<ListCommand<T::Command>> {
        let list = &self.list;
        let mut merged = self.rows.handle_event(arena, event, viewport);
        if let Event::Settle = event {
            // The pulse delivers the honest viewport: a drifted
            // retained top means the scroll moved since the last
            // observation — refresh it FIRST. Its perform also drops
            // any pending correction (the move supersedes the door),
            // so no reveal rides this round; the next round, if any,
            // speaks from fresh state.
            if (viewport.top - list.viewport_top).abs() > Pt(0.25) {
                let mine =
                    EventResult::command(ListCommand::ViewportTop(viewport.top, viewport.height()));
                merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(mine);
                return merged;
            }
            // The deepest anchor speaks: a row's inner editor that
            // already answered owns the corner; the list's own note
            // only fills silence. The target is absolute, so
            // re-emitting until the next Viewport report clears it
            // converges at the scroll instead of compounding.
            if !matches!(
                merged,
                EventResult::Handled(crate::event::Handled {
                    reveal: Some(_),
                    ..
                })
            ) {
                if let Some(fresh) = list.settle_to {
                    let mine = EventResult::reveal(crate::event::Reveal::top_left_at(
                        Rect::from_xywh(Pt(0.0), fresh, list.size.width, viewport.height()),
                    ));
                    merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(mine);
                }
            }
            return match merged {
                EventResult::Ignored => EventResult::handled(),
                merged => merged,
            };
        }
        if let Event::AnimationClock { now } = event {
            if !list.animations.is_empty() {
                merged = std::mem::replace(&mut merged, EventResult::Ignored)
                    .merge(EventResult::command(ListCommand::Animate(*now)));
            }

            if list.reveal_lost {
                merged = std::mem::replace(&mut merged, EventResult::Ignored)
                    .merge(EventResult::command(ListCommand::Revealed));
            }
            // Clocks the viewport may REST short of a target before
            // the ask is declared unreachable — covers the scroller's
            // start latency without letting a miss tick forever.
            const REVEAL_GRACE_CLOCKS: u32 = 10;
            // THE STALL GUARD: re-asking every clock is legitimate
            // while the scroller still approaches the target; a
            // viewport RESTING short of it cannot reach it (a native
            // scroller's grid may never meet a fractional row top),
            // and without this gate the pending ask ticks the
            // animation clock forever — the iOS idle-burn bug.
            let stalled_at = |target: Pt| {
                list.reveal_stall.is_some_and(|(at, aim, clocks)| {
                    (at - viewport.top).abs() < Pt(0.25)
                        && (aim - target).abs() < Pt(0.25)
                        && clocks >= REVEAL_GRACE_CLOCKS
                })
            };
            let stall_tally = |target: Pt| {
                EventResult::command(ListCommand::RevealStalled {
                    top: viewport.top,
                    target,
                })
            };
            if let Some((rect, placement, motion)) = list.reveal {
                if std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
                    eprintln!(
                        "[reveal] list clock: pending {rect:?} viewport {viewport:?} placement {placement:?}"
                    );
                }
                let mine = match placement {
                    crate::event::Placement::EnsureVisible => {
                        match crate::event::reveal_satisfied(viewport, rect) {
                            true => EventResult::command(ListCommand::Revealed),
                            // Resting short of the target: as close
                            // as it gets — call it revealed.
                            false if stalled_at(rect.top) => {
                                EventResult::command(ListCommand::Revealed)
                            }
                            false => EventResult::reveal(crate::event::Reveal {
                                rect,
                                placement,
                                motion,
                            })
                            .merge(stall_tally(rect.top)),
                        }
                    }
                    crate::event::Placement::TopLeftAt => {
                        // The scroll clamps at the end of the list;
                        // satisfaction must measure against the
                        // clamped target or a tail row re-emits
                        // forever.
                        let best = rect
                            .top
                            .min((list.size.height - viewport.height()).max(Pt(0.0)));
                        match (viewport.top - best).abs() < Pt(0.25) || stalled_at(best) {
                            true => EventResult::command(ListCommand::Revealed),
                            false => EventResult::reveal(crate::event::Reveal::top_left_at(rect))
                                .merge(stall_tally(best)),
                        }
                    }
                };
                merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(mine);
            } else if let Some(strip) = list.tail_ask {
                // FOLLOW MODE: satisfied is merely QUIET — the mode
                // stands, so the next growth re-asks on its own
                // (growth moves the strip, which resets the stall).
                // It dies only superseded (the hand) or cancelled;
                // a stalled ask goes quiet WITHOUT dying.
                //
                // The HAND is read HERE, at the clock, not only at the
                // paint's viewport report: in a shell that ticks the
                // clock between the scroll and the paint, re-asking
                // first would snap the view back to the tail before
                // the report could ever carry the lower top — the
                // follow becomes unbeatable (the 2026-11-05 frozen web
                // chat). A live viewport above the last report rides
                // the same supersede door the report rides, with the
                // same escapes (own correction, resize, still-at-tail).
                if viewport.top + Pt(0.25) < list.viewport_top {
                    let mine = EventResult::command(ListCommand::ViewportTop(
                        viewport.top,
                        viewport.height(),
                    ));
                    merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(mine);
                } else if !crate::event::reveal_satisfied(viewport, strip) && !stalled_at(strip.top)
                {
                    if std::env::var_os("HIMARK_TRACE_REVEAL").is_some() {
                        eprintln!("[reveal] list clock: tail ask {strip:?} viewport {viewport:?}");
                    }
                    let mine = EventResult::reveal(crate::event::Reveal {
                        rect: strip,
                        placement: crate::event::Placement::EnsureVisible,
                        motion: crate::event::Motion::Jump,
                    })
                    .merge(stall_tally(strip.top));
                    merged = std::mem::replace(&mut merged, EventResult::Ignored).merge(mine);
                }
            }
        }
        merged
    }
}

impl<'a, T, K> Widget<'a, ListCommand<T::Command>> for RealizedList<'a, T, K>
where
    T: View + Clone,
    T::Command: 'a,
    K: Clone + Eq + Hash,
{
    fn size(&self) -> Size {
        self.list.size
    }

    fn overlays(&mut self) -> Vec<crate::overlay::Overlay<'a, ListCommand<T::Command>>> {
        let mut overlays = self.rows.overlays();
        overlays.extend(self.sticky_overlay(self.viewport));
        overlays
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<ListCommand<T::Command>> {
        let list = &self.list;
        match event {
            Event::Paint { .. } => self.paint(arena, event, viewport),

            Event::AnimationClock { .. } | Event::Settle | Event::ThemeChanged => {
                self.broadcast(arena, event, viewport)
            }

            // A press is the container's routing plus the list's own
            // say: focus moves to the row under it, and on a
            // selectable list the row body selects and activates.
            Event::MouseDown { point, .. } => {
                let Some(row) = self.visible.iter().find(|row| row.rect.contains(*point)) else {
                    return EventResult::Ignored;
                };
                let index = row.index;
                match self.rows.handle_event(arena, event, viewport) {
                    // A row affordance consumed the click (a
                    // chevron's Toggle, a button) — that is not
                    // activation.
                    EventResult::Handled(mut handled) if !handled.commands.is_empty() => {
                        EventResult::command(ListCommand::Focus(
                            index,
                            Some(Box::new(handled.commands.remove(0))),
                        ))
                    }
                    // The ROW BODY: routing, selection and
                    // activation, each its own inspectable command
                    // (docs/ui/list-keyboard.md §2).
                    _ if list.selectable => EventResult::commands(vec![
                        ListCommand::Focus(index, Some(Box::new(ListCommand::Select(index)))),
                        ListCommand::Activate(index, ActivateTrigger::Click),
                    ]),
                    _ => EventResult::command(ListCommand::Focus(index, None)),
                }
            }

            // Focus-bound traffic (text, keys, drags) is the FOCUSED
            // row's, while it is on screen.
            Event::TextInput { .. }
            | Event::KeyDown { .. }
            | Event::MouseDrag { .. }
            | Event::MouseUp { .. } => {
                let focused = list.focused;
                match self
                    .visible
                    .iter()
                    .position(|row| Some(row.index) == focused)
                {
                    Some(position) => self.rows.route_to(position, arena, event, viewport),
                    None => EventResult::Ignored,
                }
            }

            // The rest (hit tests, moves, scrolls) route as a
            // container's children do.
            _ => self.rows.handle_event(arena, event, viewport),
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: crate::focus::SeatKey,
    ) -> crate::focus::LayoutData<'w, ListCommand<T::Command>>
    where
        'a: 'w,
    {
        self.rows.layout_data(target)
    }
}

#[cfg(test)]
mod tests;
