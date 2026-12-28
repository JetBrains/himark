// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The LAYOUT stage (docs/ui/UI.md, revision 3): the structure of a
//! subtree with the state already read — every store-derived fact
//! captured, no geometry yet. `View::display` answers one; sizing it
//! (`layout(constraints)`) answers the thunk. Placement arithmetic
//! lives HERE, as reusable values (`Column`, `Row`, … — stage 2),
//! instead of being hand-rolled inside every composite view.

use crate::arena::Arena;
use crate::constraints::Constraints;
use crate::{Thunk, ThunkBox, WidgetBox};
use gfx::{Pt, Rect};

/// A structured, unsized subtree: state read, geometry pending.
///
/// A layout stands in the frame arena and is shared: `measure` borrows
/// it for the frame, so a parent may ask a child several times, under
/// different constraints, and keeps one of the thunks. It writes
/// nothing; what it computes travels in the thunk, which may hold a
/// reference to the layout. A thunk that is never realized was only
/// measured.
pub trait Layout<'a, Command: 'a>: Sized {
    type Thunk: Thunk<'a, Command> + 'a;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk;

    /// Park the layout in the arena and measure it there, erased: the
    /// road for a layout built where it is measured.
    fn layout(self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command>
    where
        Self: 'a,
    {
        arena.alloc(self).measure(arena, constraints).boxed(arena)
    }
}

/// Type erasure: a reference to a layout parked in the frame arena.
/// Measuring it answers a boxed thunk.
pub struct LayoutBox<'a, Command>(&'a (dyn DynLayout<'a, Command> + 'a));

impl<'a, Command> Clone for LayoutBox<'a, Command> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, Command> Copy for LayoutBox<'a, Command> {}

impl<'a, Command: 'a> LayoutBox<'a, Command> {
    pub fn new<L: Layout<'a, Command> + 'a>(arena: &'a Arena, layout: L) -> Self {
        Self(arena.alloc(layout))
    }

    /// The box is a reference already: measuring through a copy of it
    /// borrows the parked layout, not the copy.
    pub fn measure(self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        self.0.measure_dyn(arena, constraints)
    }
}

impl<'a, Command: 'a> Layout<'a, Command> for LayoutBox<'a, Command> {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        self.0.measure_dyn(arena, constraints)
    }
}

trait DynLayout<'a, Command> {
    fn measure_dyn(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command>;
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> DynLayout<'a, Command> for L {
    fn measure_dyn(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        self.measure(arena, constraints).boxed(arena)
    }
}

/// The thunk of a layout with one child: a reference to the layout,
/// the layout's own size and baseline, the child's thunk, and what
/// `realize` needs from measuring.
pub struct Measured<'a, L, T, D = ()> {
    layout: &'a L,
    size: Size,
    baseline: Option<Pt>,
    inner: T,
    data: D,
}

impl<'a, L, T> Measured<'a, L, T> {
    /// The child's size and baseline, unchanged.
    fn through<Command>(layout: &'a L, inner: T) -> Self
    where
        T: Thunk<'a, Command>,
    {
        Self {
            layout,
            size: inner.size(),
            baseline: inner.first_baseline(),
            inner,
            data: (),
        }
    }
}

// ---- primitives (docs/ui/UI.md stage 2) --------------------------------
//
// Jetpack-Compose-shaped, deliberately: `Column`/`Row` with
// `Arrangement`-style gaps, cross-axis `CrossAlign`, per-child
// `weight`; `Pad`/`Align`/`SizedBox` as modifier structs behind
// `LayoutExt`. Every layout is a REIFIED struct — no closures to
// squint at — so a view's `display` reads as the structure it names.

use crate::container::container;
use crate::thunk_ext::ThunkExt;
use gfx::Size;

/// Treat imba's conventional Pt::MAX-ish bounds as "unbounded".
fn bounded(extent: Pt) -> Option<Pt> {
    (extent < Pt::MAX / 2.0).then_some(extent)
}

/// Cross-axis placement of a stack's children (Compose's
/// `horizontalAlignment` / `verticalAlignment`).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum CrossAlign {
    #[default]
    Start,
    Center,
    End,
    /// As tall as the tallest child of a row, as wide as the widest
    /// of a column: a child that came out smaller is measured again
    /// at exactly that extent.
    Stretch,
}

impl CrossAlign {
    fn offset(self, room: Pt, child: Pt) -> Pt {
        match self {
            CrossAlign::Start | CrossAlign::Stretch => Pt(0.0),
            CrossAlign::Center => ((room - child) * 0.5).max(Pt(0.0)),
            CrossAlign::End => (room - child).max(Pt(0.0)),
        }
    }
}

/// Per-child cross-axis behavior — Compose's `RowScope`/`ColumnScope`
/// modifiers: inherit the stack's `align_items`, override it
/// (`Modifier.align`), or ride the baseline group
/// (`Modifier.alignByBaseline`, rows only).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ChildCross {
    #[default]
    Inherit,
    Align(CrossAlign),
    Baseline,
}

struct FlexChild<'a, Command> {
    layout: LayoutBox<'a, Command>,
    weight: Option<f32>,
    /// Laid after the other unweighted children, against what they
    /// leave.
    shrinks: bool,
    cross: ChildCross,
}

/// The one FLEX algorithm, parameterized by axis (Column =
/// vertical). (Not to be confused with `imba::stack::Stack`, the
/// base+modal VIEW compositor.)
/// Unweighted children measure first, in order, against the space
/// still free on the main axis (a `shrinking` child after the
/// others, so it is the one that gives way); weighted children then split the
/// leftover proportionally with TIGHT main-axis constraints —
/// weights need a bounded main axis to mean anything (an unbounded
/// stack gives them zero, like Compose forbids). The cross extent is
/// the widest child, clamped into the incoming constraints.
struct Flex<'a, Command> {
    arena: &'a Arena,
    children: Vec<FlexChild<'a, Command>>,
    gap: Pt,
    cross: CrossAlign,
    horizontal: bool,
}

impl<'a, Command: 'a> Flex<'a, Command> {
    fn lay(&self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        let (main_max, cross_max) = match self.horizontal {
            true => (constraints.max.width, constraints.max.height),
            false => (constraints.max.height, constraints.max.width),
        };
        let (main_min, cross_min) = match self.horizontal {
            true => (constraints.min.width, constraints.min.height),
            false => (constraints.min.height, constraints.min.width),
        };
        let gaps = self.gap * self.children.len().saturating_sub(1) as f32;
        let total_weight: f32 = self.children.iter().filter_map(|child| child.weight).sum();

        let horizontal = self.horizontal;
        let child_constraints = |main: Option<Pt>, tight: bool| -> Constraints {
            let main = main.unwrap_or(Pt::MAX);
            let (width, height) = match horizontal {
                true => (main, cross_max),
                false => (cross_max, main),
            };
            let min = match tight {
                true => match horizontal {
                    true => Size::new(main, Pt(0.0)),
                    false => Size::new(Pt::ZERO, main),
                },
                false => Size::default(),
            };
            Constraints {
                min,
                max: Size::new(width, height),
            }
        };

        let mut thunks: Vec<Option<ThunkBox<'a, Command>>> =
            self.children.iter().map(|_| None).collect();
        let children = &self.children;
        // The main-axis constraints each child was measured at, for
        // the stretch pass.
        let mut asked: Vec<(Option<Pt>, bool)> = vec![(None, false); children.len()];
        let mut order: Vec<(usize, Option<f32>)> = children
            .iter()
            .enumerate()
            .map(|(index, child)| (index, child.weight))
            .collect();
        // unweighted first (in order), then the shrinking ones, then
        // weighted (in order)
        let shrinks: Vec<bool> = children.iter().map(|child| child.shrinks).collect();
        order.sort_by_key(|(index, weight)| (weight.is_some(), shrinks[*index], *index));
        let mut used = Pt::ZERO;
        let mut main_sizes = vec![Pt::ZERO; children.len()];
        let mut cross_sizes = vec![Pt::ZERO; children.len()];
        let mut baselines: Vec<Option<Pt>> = vec![None; children.len()];
        let leftover_at = |used: Pt| bounded(main_max).map(|max| (max - gaps - used).max(Pt(0.0)));
        let mut leftover_for_weights = Pt::ZERO;
        let mut weighted_started = false;
        for (index, weight) in order {
            let slot = children[index].layout;
            let thunk = match weight {
                None => {
                    asked[index] = (leftover_at(used), false);
                    slot.measure(arena, child_constraints(leftover_at(used), false))
                }
                Some(weight) => {
                    if !weighted_started {
                        leftover_for_weights = leftover_at(used).unwrap_or(Pt(0.0));
                        weighted_started = true;
                    }
                    let share = match total_weight > 0.0 {
                        true => leftover_for_weights * (weight / total_weight),
                        false => Pt(0.0),
                    };
                    asked[index] = (Some(share), true);
                    slot.measure(arena, child_constraints(Some(share), true))
                }
            };
            let size = thunk.size();
            let (main, cross) = match self.horizontal {
                true => (size.width, size.height),
                false => (size.height, size.width),
            };
            if weight.is_none() {
                used += main;
            }
            main_sizes[index] = main;
            cross_sizes[index] = cross;
            baselines[index] = thunk.first_baseline();
            thunks[index] = Some(thunk);
        }

        // The baseline group (rows only): children aligned by their
        // first baseline share one line — the deepest baseline among
        // them — and the group's extent is that line plus the
        // deepest descent below it (Compose's alignByBaseline).
        let by_baseline = |index: usize| {
            self.horizontal
                && children[index].cross == ChildCross::Baseline
                && baselines[index].is_some()
        };
        let mut line = Pt::ZERO;
        let mut below = Pt::ZERO;
        for index in 0..children.len() {
            if by_baseline(index) {
                let baseline = baselines[index].expect("guarded");
                line = line.max(baseline);
                below = below.max(cross_sizes[index] - baseline);
            }
        }

        let content_main: Pt = main_sizes.iter().copied().sum::<Pt>() + gaps;
        let main_extent = match total_weight > 0.0 {
            true => bounded(main_max).unwrap_or(content_main).max(main_min),
            false => content_main.max(main_min).min(main_max),
        };
        let cross_extent = cross_sizes
            .iter()
            .enumerate()
            .map(|(index, cross)| match by_baseline(index) {
                true => line + below,
                false => *cross,
            })
            .fold(Pt::ZERO, |widest, cross| widest.max(cross))
            .max(cross_min)
            .min(cross_max);

        // The stretch pass: a stretching child that came out smaller
        // than the cross extent is measured again, at exactly that
        // extent. The first thunk is dropped.
        for index in 0..children.len() {
            let stretches = match children[index].cross {
                ChildCross::Inherit => self.cross == CrossAlign::Stretch,
                ChildCross::Align(cross) => cross == CrossAlign::Stretch,
                ChildCross::Baseline => false,
            };
            if !stretches || cross_sizes[index] >= cross_extent {
                continue;
            }
            let (main, tight) = asked[index];
            let mut again = child_constraints(main, tight);
            match self.horizontal {
                true => {
                    again.min.height = cross_extent;
                    again.max.height = cross_extent;
                }
                false => {
                    again.min.width = cross_extent;
                    again.max.width = cross_extent;
                }
            }
            let thunk = children[index].layout.measure(arena, again);
            let size = thunk.size();
            (main_sizes[index], cross_sizes[index]) = match self.horizontal {
                true => (size.width, size.height),
                false => (size.height, size.width),
            };
            thunks[index] = Some(thunk);
        }

        let size = match self.horizontal {
            true => Size::new(main_extent, cross_extent),
            false => Size::new(cross_extent, main_extent),
        };
        let mut frame = container(self.arena, size);
        let mut at = Pt::ZERO;
        for (index, thunk) in thunks.into_iter().enumerate() {
            let Some(thunk) = thunk else { continue };
            let along = match children[index].cross {
                ChildCross::Baseline if by_baseline(index) => {
                    line - baselines[index].expect("guarded")
                }
                ChildCross::Align(cross) => cross.offset(cross_extent, cross_sizes[index]),
                _ => self.cross.offset(cross_extent, cross_sizes[index]),
            };
            let (x, y) = match self.horizontal {
                true => (at, along),
                false => (along, at),
            };
            at += main_sizes[index] + self.gap;
            frame.place_boxed(x, y, thunk);
        }
        ThunkBox::new(arena, frame)
    }
}

/// Compose's `Column`: children stack top-to-bottom; `gap` is
/// `Arrangement.spacedBy`; `weight` children split the leftover
/// height; `align_items` is `horizontalAlignment`.
pub struct Column<'a, Command> {
    flex: Flex<'a, Command>,
}

impl<'a, Command: 'a> Column<'a, Command> {
    pub fn new(arena: &'a Arena) -> Self {
        Self {
            flex: Flex {
                arena,
                children: Vec::new(),
                gap: Pt(0.0),
                cross: CrossAlign::Start,
                horizontal: false,
            },
        }
    }

    pub fn gap(mut self, gap: Pt) -> Self {
        self.flex.gap = gap;
        self
    }

    pub fn align_items(mut self, cross: CrossAlign) -> Self {
        self.flex.cross = cross;
        self
    }

    pub fn child(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: false,
            cross: ChildCross::Inherit,
        });
        self
    }

    pub fn weighted(mut self, weight: f32, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: Some(weight.max(0.0)),
            shrinks: false,
            cross: ChildCross::Inherit,
        });
        self
    }

    /// A child at its own size that gives way first: it is laid
    /// after the other unweighted children, against what they leave.
    pub fn shrinking(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: true,
            cross: ChildCross::Inherit,
        });
        self
    }
}

impl<'a, Command: 'a> Layout<'a, Command> for Column<'a, Command> {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        self.flex.lay(arena, constraints)
    }
}

/// Compose's `Row`: left-to-right; `align_items` is
/// `verticalAlignment`.
pub struct Row<'a, Command> {
    flex: Flex<'a, Command>,
}

impl<'a, Command: 'a> Row<'a, Command> {
    pub fn new(arena: &'a Arena) -> Self {
        Self {
            flex: Flex {
                arena,
                children: Vec::new(),
                gap: Pt(0.0),
                cross: CrossAlign::Start,
                horizontal: true,
            },
        }
    }

    pub fn gap(mut self, gap: Pt) -> Self {
        self.flex.gap = gap;
        self
    }

    pub fn align_items(mut self, cross: CrossAlign) -> Self {
        self.flex.cross = cross;
        self
    }

    pub fn child(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: false,
            cross: ChildCross::Inherit,
        });
        self
    }

    pub fn weighted(mut self, weight: f32, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: Some(weight.max(0.0)),
            shrinks: false,
            cross: ChildCross::Inherit,
        });
        self
    }

    /// A child at its own size that gives way first: it is laid
    /// after the other unweighted children, against what they leave.
    pub fn shrinking(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: true,
            cross: ChildCross::Inherit,
        });
        self
    }
}

impl<'a, Command: 'a> Row<'a, Command> {
    /// Compose's `Modifier.align` on one child: overrides
    /// `align_items` for it.
    pub fn child_aligned(
        mut self,
        cross: CrossAlign,
        child: impl Layout<'a, Command> + 'a,
    ) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: false,
            cross: ChildCross::Align(cross),
        });
        self
    }

    /// Compose's `Modifier.alignByBaseline`: the child joins the
    /// row's baseline group (falls back to `align_items` when its
    /// thunk answers no line).
    pub fn child_by_baseline(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.flex.children.push(FlexChild {
            layout: LayoutBox::new(self.flex.arena, child),
            weight: None,
            shrinks: false,
            cross: ChildCross::Baseline,
        });
        self
    }
}

impl<'a, Command: 'a> Layout<'a, Command> for Row<'a, Command> {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        self.flex.lay(arena, constraints)
    }
}

/// Compose's `Spacer`/`fillMaxSize`: an empty box taking the whole
/// incoming bound — the blank panel, the flexible gap.
pub struct Fill<Command>(std::marker::PhantomData<fn() -> Command>);

impl<Command> Fill<Command> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<'a, Command: 'a> Layout<'a, Command> for Fill<Command> {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        // Compose's `fillMaxSize`: an UNBOUNDED axis is not filled —
        // it falls back to the minimum. Filling to Pt::MAX would
        // poison any measured parent (a list row's height metric
        // saturates and overflows the sumtree sums).
        let width = bounded(constraints.max.width).unwrap_or(constraints.min.width);
        let height = bounded(constraints.max.height).unwrap_or(constraints.min.height);
        ThunkBox::new(arena, crate::leaf::leaf::<Command>(width, height))
    }
}

/// Lifts a THUNK into a layout that ignores the incoming constraints
/// — the adapter for content whose size is its own fact (a `leaf`, a
/// measured widget). The thunk is used once: it leaves at `realize`.
pub struct Fixed<T> {
    size: Size,
    baseline: Option<Pt>,
    thunk: std::cell::Cell<Option<T>>,
}

pub fn fixed<'a, Command, T: Thunk<'a, Command>>(thunk: T) -> Fixed<T> {
    Fixed {
        size: thunk.size(),
        baseline: thunk.first_baseline(),
        thunk: std::cell::Cell::new(Some(thunk)),
    }
}

impl<'a, Command: 'a, T: Thunk<'a, Command> + 'a> Layout<'a, Command> for Fixed<T> {
    type Thunk = Measured<'a, Self, ()>;

    fn measure(&'a self, _arena: &'a Arena, _constraints: Constraints) -> Self::Thunk {
        Measured {
            layout: self,
            size: self.size,
            baseline: self.baseline,
            inner: (),
            data: (),
        }
    }
}

impl<'a, Command: 'a, T: Thunk<'a, Command> + 'a> Thunk<'a, Command>
    for Measured<'a, Fixed<T>, ()>
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.layout
            .thunk
            .take()
            .expect("a fixed thunk is realized once")
            .realize(arena, viewport)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Insets {
    pub left: Pt,
    pub top: Pt,
    pub right: Pt,
    pub bottom: Pt,
}

impl Insets {
    pub fn all(value: Pt) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    pub fn xy(x: Pt, y: Pt) -> Self {
        Self {
            left: x,
            top: y,
            right: x,
            bottom: y,
        }
    }
}

/// Compose's `Modifier.padding`: deflates the constraints, offsets
/// the child.
pub struct Pad<L> {
    inner: L,
    insets: Insets,
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Layout<'a, Command> for Pad<L> {
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        let x = self.insets.left + self.insets.right;
        let y = self.insets.top + self.insets.bottom;
        let deflated = Constraints {
            min: Size::new(
                (constraints.min.width - x).max(Pt(0.0)),
                (constraints.min.height - y).max(Pt(0.0)),
            ),
            max: Size::new(
                (constraints.max.width - x).max(Pt(0.0)),
                (constraints.max.height - y).max(Pt(0.0)),
            ),
        };
        let inner = self.inner.measure(arena, deflated);
        let size = inner.size();
        Measured {
            layout: self,
            size: Size::new(size.width + x, size.height + y),
            baseline: inner.first_baseline().map(|line| line + self.insets.top),
            inner,
            data: (),
        }
    }
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Thunk<'a, Command>
    for Measured<'a, Pad<L>, L::Thunk>
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        let mut frame = container(arena, self.size);
        frame.place(self.layout.insets.left, self.layout.insets.top, self.inner);
        frame.realize(arena, viewport)
    }
}

/// Compose's 9-point `Alignment` for a child inside the incoming max
/// bounds (a one-child `Box(contentAlignment = …)`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    TopStart,
    TopCenter,
    TopEnd,
    CenterStart,
    Center,
    CenterEnd,
    BottomStart,
    BottomCenter,
    BottomEnd,
}

impl Alignment {
    fn place(self, room: Size, child: Size) -> (Pt, Pt) {
        let x = match self {
            Alignment::TopStart | Alignment::CenterStart | Alignment::BottomStart => Pt::ZERO,
            Alignment::TopCenter | Alignment::Center | Alignment::BottomCenter => {
                ((room.width - child.width) * 0.5).max(Pt(0.0))
            }
            Alignment::TopEnd | Alignment::CenterEnd | Alignment::BottomEnd => {
                (room.width - child.width).max(Pt(0.0))
            }
        };
        let y = match self {
            Alignment::TopStart | Alignment::TopCenter | Alignment::TopEnd => Pt::ZERO,
            Alignment::CenterStart | Alignment::Center | Alignment::CenterEnd => {
                ((room.height - child.height) * 0.5).max(Pt(0.0))
            }
            Alignment::BottomStart | Alignment::BottomCenter | Alignment::BottomEnd => {
                (room.height - child.height).max(Pt(0.0))
            }
        };
        (x, y)
    }
}

pub struct Align<L> {
    inner: L,
    alignment: Alignment,
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Layout<'a, Command> for Align<L> {
    type Thunk = Measured<'a, Self, L::Thunk, (Pt, Pt)>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        let inner = self.inner.measure(arena, constraints.loosen());
        let size = inner.size();
        let room = Size::new(
            match bounded(constraints.max.width) {
                Some(width) => width,
                None => size.width.max(constraints.min.width),
            },
            match bounded(constraints.max.height) {
                Some(height) => height,
                None => size.height.max(constraints.min.height),
            },
        );
        let (x, y) = self.alignment.place(room, size);
        Measured {
            layout: self,
            size: room,
            baseline: inner.first_baseline().map(|line| line + y),
            inner,
            data: (x, y),
        }
    }
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Thunk<'a, Command>
    for Measured<'a, Align<L>, L::Thunk, (Pt, Pt)>
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        let (x, y) = self.data;
        let mut frame = container(arena, self.size);
        frame.place(x, y, self.inner);
        frame.realize(arena, viewport)
    }
}

/// Compose's `Modifier.size`/`width`/`height`: tightens the given
/// axes; `Pt::NAN` leaves an axis as it came.
pub struct SizedBox<L> {
    inner: L,
    width: Pt,
    height: Pt,
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Layout<'a, Command> for SizedBox<L> {
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        let tightened = Constraints {
            min: Size::new(
                if self.width.is_nan() {
                    constraints.min.width
                } else {
                    self.width
                },
                if self.height.is_nan() {
                    constraints.min.height
                } else {
                    self.height
                },
            ),
            max: Size::new(
                if self.width.is_nan() {
                    constraints.max.width
                } else {
                    self.width
                },
                if self.height.is_nan() {
                    constraints.max.height
                } else {
                    self.height
                },
            ),
        };
        Measured::through(self, self.inner.measure(arena, tightened))
    }
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Thunk<'a, Command>
    for Measured<'a, SizedBox<L>, L::Thunk>
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner.realize(arena, viewport)
    }
}

/// The command boundary, one stage above `ThunkExt::map`.
pub struct MapLayout<L, F, Child> {
    inner: L,
    wrap: F,
    _child: std::marker::PhantomData<fn() -> Child>,
}

impl<'a, Child: 'a, Parent: 'a, L, F> Layout<'a, Parent> for MapLayout<L, F, Child>
where
    L: Layout<'a, Child> + 'a,
    F: Fn(Child) -> Parent + Clone + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Child: 'a, Parent: 'a, L, F> Thunk<'a, Parent>
    for Measured<'a, MapLayout<L, F, Child>, L::Thunk>
where
    L: Layout<'a, Child> + 'a,
    F: Fn(Child) -> Parent + Clone + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Parent> {
        self.inner.map(&self.layout.wrap).realize(arena, viewport)
    }
}

/// The modifier surface (Compose's `Modifier`, curried onto the
/// layout value itself). Unconditioned on purpose: the modifiers
/// only WRAP — every bound lives on the wrapper's own `Layout`
/// impl, so `Text` (a layout for every command type) modifies
/// without inference ceremony.
/// The Command-free marker that admits a type to the modifier
/// surface — every layout struct declares it (one line), which keeps
/// `LayoutExt` off unrelated types' method namespaces while leaving
/// the modifiers free of command-type inference.
pub trait LayoutValue {}

impl<'a, Command> LayoutValue for LayoutBox<'a, Command> {}
impl<'a, Command> LayoutValue for Column<'a, Command> {}
impl<'a, Command> LayoutValue for Row<'a, Command> {}
impl<L> LayoutValue for Pad<L> {}
impl<L> LayoutValue for Align<L> {}
impl<L> LayoutValue for SizedBox<L> {}
impl<L, F, Child> LayoutValue for MapLayout<L, F, Child> {}
impl<L, H> LayoutValue for OnEvent<L, H> {}
impl<T> LayoutValue for Fixed<T> {}
impl<Command> LayoutValue for Fill<Command> {}
impl<'a, Command, F> LayoutValue for Button<'a, Command, F> {}
impl LayoutValue for Text {}

pub trait LayoutExt: LayoutValue + Sized {
    fn pad(self, all: Pt) -> Pad<Self> {
        self.pad_insets(Insets::all(all))
    }

    fn pad_xy(self, x: Pt, y: Pt) -> Pad<Self> {
        self.pad_insets(Insets::xy(x, y))
    }

    fn pad_insets(self, insets: Insets) -> Pad<Self> {
        Pad {
            inner: self,
            insets,
        }
    }

    fn align(self, alignment: Alignment) -> Align<Self> {
        Align {
            inner: self,
            alignment,
        }
    }

    fn width(self, width: Pt) -> SizedBox<Self> {
        SizedBox {
            inner: self,
            width,
            height: Pt::NAN,
        }
    }

    fn height(self, height: Pt) -> SizedBox<Self> {
        SizedBox {
            inner: self,
            width: Pt::NAN,
            height,
        }
    }

    fn sized(self, width: Pt, height: Pt) -> SizedBox<Self> {
        SizedBox {
            inner: self,
            width,
            height,
        }
    }

    /// `Modifier.clickable`: any layout becomes a press target; the
    /// lambda mints the command per press, like Compose's `onClick`.
    fn on_click<F>(self, mint: F) -> OnEvent<Self, OnClick<F>> {
        OnEvent {
            inner: self,
            handler: OnClick(mint),
        }
    }

    /// `Modifier.background`, painter-shaped.
    fn backdrop<F>(self, painter: F) -> Backdrop<Self, F> {
        Backdrop {
            inner: self,
            painter,
        }
    }

    /// Presses stop here instead of falling through.
    fn shield(self) -> OnEvent<Self, Shield> {
        OnEvent {
            inner: self,
            handler: Shield,
        }
    }

    fn on_event<H>(self, handler: H) -> OnEvent<Self, H> {
        OnEvent {
            inner: self,
            handler,
        }
    }

    fn map_layout<Child, F>(self, wrap: F) -> MapLayout<Self, F, Child> {
        MapLayout {
            inner: self,
            wrap,
            _child: std::marker::PhantomData,
        }
    }

    /// `ThunkExt::wrap`, one stage earlier: the realized widget goes
    /// through `wrap` — a shell that watches paint, gates a chain.
    fn wrap_widget<'a, Command: 'a, W, F>(self, wrap: F) -> WrapWidget<Self, F>
    where
        F: Fn(crate::WidgetBox<'a, Command>) -> W,
    {
        WrapWidget { inner: self, wrap }
    }

    /// `ThunkExt::overlay_host`: this layout claims the overlays its
    /// subtree plants for `host`.
    fn overlay_host(self, host: crate::overlay::OverlayHost) -> HostOverlays<Self> {
        HostOverlays { inner: self, host }
    }

    /// `ThunkExt::overlay`: plant `content` in the nearest `host`.
    fn overlay<'a, Command: 'a, F>(
        self,
        host: crate::overlay::OverlayHost,
        content: F,
    ) -> PlantOverlay<Self, F>
    where
        F: Fn(Size, Rect) -> Vec<(gfx::Point, ThunkBox<'a, Command>)>,
    {
        PlantOverlay {
            inner: self,
            host,
            content,
        }
    }

    /// `ThunkExt::focus_scope`: an unfocused scope hears no drags
    /// and paints unfocused.
    fn focus_scope(self, focused: bool) -> FocusScope<Self> {
        FocusScope {
            inner: self,
            focused,
        }
    }

    /// A painter running OVER the layout's own pixels.
    fn paint_above<F>(self, painter: F) -> PaintAbove<Self, F>
    where
        F: Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, gfx::Rect),
    {
        PaintAbove {
            inner: self,
            painter,
        }
    }

    /// The child is at least `width` wide (never past the ceiling).
    fn min_width(self, width: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::MinWidth(width))
    }

    /// The child is at most `width` wide.
    fn max_width(self, width: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::MaxWidth(width))
    }

    /// The child is at least `height` tall (never past the ceiling).
    fn min_height(self, height: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::MinHeight(height))
    }

    /// The child is at most `height` tall.
    fn max_height(self, height: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::MaxHeight(height))
    }

    /// The child takes the whole offered width; an unbounded width
    /// stays as it came.
    fn fill_width(self) -> Limit<Self> {
        Limit::of(self, LimitKind::FillWidth)
    }

    /// The child takes the whole offered height; an unbounded height
    /// stays as it came.
    fn fill_height(self) -> Limit<Self> {
        Limit::of(self, LimitKind::FillHeight)
    }

    /// The child's height is its own: no floor, no ceiling — content
    /// a scroller or a list measures.
    fn open_height(self) -> Limit<Self> {
        Limit::of(self, LimitKind::OpenHeight)
    }

    /// Drop the floor: the child may be smaller than the minimum.
    fn loose(self) -> Limit<Self> {
        Limit::of(self, LimitKind::Loose)
    }

    /// Exactly `width` wide, or the incoming maximum when that is
    /// narrower.
    fn prefer_width(self, width: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::PreferWidth(width))
    }

    /// Exactly `height` tall, or the incoming maximum when that is
    /// shorter.
    fn prefer_height(self, height: Pt) -> Limit<Self> {
        Limit::of(self, LimitKind::PreferHeight(height))
    }

    /// Calls `record` with the constraints this layout is laid at,
    /// then lays it. The place for a view to remember the width it
    /// was given.
    fn record_constraints<F: Fn(Constraints)>(self, record: F) -> RecordConstraints<Self, F> {
        RecordConstraints {
            inner: self,
            record,
        }
    }
}

pub struct RecordConstraints<L, F> {
    inner: L,
    record: F,
}

impl<L, F> LayoutValue for RecordConstraints<L, F> {}

impl<'a, Command: 'a, L, F> Layout<'a, Command> for RecordConstraints<L, F>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(Constraints) + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk, Constraints>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        let inner = self.inner.measure(arena, constraints);
        Measured {
            layout: self,
            size: inner.size(),
            baseline: inner.first_baseline(),
            inner,
            data: constraints,
        }
    }
}

impl<'a, Command: 'a, L, F> Thunk<'a, Command>
    for Measured<'a, RecordConstraints<L, F>, L::Thunk, Constraints>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(Constraints) + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        // Recorded here, not in `measure`: only the constraints the
        // parent kept are remembered.
        (self.layout.record)(self.data);
        self.inner.realize(arena, viewport)
    }
}

impl<T: LayoutValue + Sized> LayoutExt for T {}

impl<L, F> LayoutValue for WrapWidget<L, F> {}
impl<L> LayoutValue for HostOverlays<L> {}
impl<L, F> LayoutValue for PlantOverlay<L, F> {}
impl<L> LayoutValue for FocusScope<L> {}
impl<L, F> LayoutValue for PaintAbove<L, F> {}
impl<L> LayoutValue for Limit<L> {}

pub struct WrapWidget<L, F> {
    inner: L,
    wrap: F,
}

impl<'a, Command: 'a, L, W, F> Layout<'a, Command> for WrapWidget<L, F>
where
    L: Layout<'a, Command> + 'a,
    W: crate::Widget<'a, Command> + 'a,
    F: Fn(WidgetBox<'a, Command>) -> W + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L, W, F> Thunk<'a, Command> for Measured<'a, WrapWidget<L, F>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
    W: crate::Widget<'a, Command> + 'a,
    F: Fn(WidgetBox<'a, Command>) -> W + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner.wrap(&self.layout.wrap).realize(arena, viewport)
    }
}

pub struct HostOverlays<L> {
    inner: L,
    host: crate::overlay::OverlayHost,
}

impl<'a, Command: 'a, L> Layout<'a, Command> for HostOverlays<L>
where
    L: Layout<'a, Command> + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L> Thunk<'a, Command> for Measured<'a, HostOverlays<L>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner
            .overlay_host(self.layout.host)
            .realize(arena, viewport)
    }
}

pub struct PlantOverlay<L, F> {
    inner: L,
    host: crate::overlay::OverlayHost,
    content: F,
}

impl<'a, Command: 'a, L, F> Layout<'a, Command> for PlantOverlay<L, F>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(Size, Rect) -> Vec<(gfx::Point, ThunkBox<'a, Command>)> + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L, F> Thunk<'a, Command> for Measured<'a, PlantOverlay<L, F>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(Size, Rect) -> Vec<(gfx::Point, ThunkBox<'a, Command>)> + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner
            .overlay(self.layout.host, &self.layout.content)
            .realize(arena, viewport)
    }
}

pub struct FocusScope<L> {
    inner: L,
    focused: bool,
}

impl<'a, Command: 'a, L> Layout<'a, Command> for FocusScope<L>
where
    L: Layout<'a, Command> + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L> Thunk<'a, Command> for Measured<'a, FocusScope<L>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner
            .focus_scope(self.layout.focused)
            .realize(arena, viewport)
    }
}

pub struct PaintAbove<L, F> {
    inner: L,
    painter: F,
}

impl<'a, Command: 'a, L, F> Layout<'a, Command> for PaintAbove<L, F>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, gfx::Rect) + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L, F> Thunk<'a, Command> for Measured<'a, PaintAbove<L, F>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, gfx::Rect) + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner
            .paint_above(&self.layout.painter)
            .realize(arena, viewport)
    }
}

#[derive(Clone, Copy)]
enum LimitKind {
    MinWidth(Pt),
    MaxWidth(Pt),
    MinHeight(Pt),
    MaxHeight(Pt),
    FillWidth,
    FillHeight,
    OpenHeight,
    Loose,
    PreferWidth(Pt),
    PreferHeight(Pt),
}

/// One change to the constraints a child is laid with — the
/// `min_width` … `loose` modifiers.
pub struct Limit<L> {
    inner: L,
    kind: LimitKind,
}

impl<L> Limit<L> {
    fn of(inner: L, kind: LimitKind) -> Self {
        Self { inner, kind }
    }

    fn apply(kind: LimitKind, mut constraints: Constraints) -> Constraints {
        let Constraints { min, max } = &mut constraints;
        match kind {
            LimitKind::MinWidth(width) => min.width = min.width.max(width).min(max.width),
            LimitKind::MaxWidth(width) => {
                max.width = max.width.min(width);
                min.width = min.width.min(max.width);
            }
            LimitKind::MinHeight(height) => min.height = min.height.max(height).min(max.height),
            LimitKind::MaxHeight(height) => {
                max.height = max.height.min(height);
                min.height = min.height.min(max.height);
            }
            LimitKind::FillWidth => {
                if let Some(width) = bounded(max.width) {
                    min.width = width;
                }
            }
            LimitKind::FillHeight => {
                if let Some(height) = bounded(max.height) {
                    min.height = height;
                }
            }
            LimitKind::OpenHeight => {
                min.height = Pt(0.0);
                max.height = Pt::MAX;
            }
            LimitKind::Loose => *min = Size::default(),
            LimitKind::PreferWidth(width) => {
                max.width = max.width.min(width);
                min.width = max.width;
            }
            LimitKind::PreferHeight(height) => {
                max.height = max.height.min(height);
                min.height = max.height;
            }
        }
        constraints
    }
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Layout<'a, Command> for Limit<L> {
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(
            self,
            self.inner
                .measure(arena, Self::apply(self.kind, constraints)),
        )
    }
}

impl<'a, Command: 'a, L: Layout<'a, Command> + 'a> Thunk<'a, Command>
    for Measured<'a, Limit<L>, L::Thunk>
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner.realize(arena, viewport)
    }
}

/// A thunk carrying its `FirstBaseline` line — the provider side of
/// baseline alignment. `Text` wraps itself in one; any custom thunk
/// with a known baseline can too.
pub struct WithBaseline<T> {
    pub thunk: T,
    pub baseline: Pt,
}

impl<'a, Command: 'a, T: Thunk<'a, Command> + 'a> Thunk<'a, Command> for WithBaseline<T> {
    fn size(&self) -> Size {
        self.thunk.size()
    }

    fn first_baseline(&self) -> Option<Pt> {
        Some(self.baseline)
    }

    fn realize(self, arena: &'a Arena, viewport: gfx::Rect) -> crate::WidgetBox<'a, Command> {
        self.thunk.realize(arena, viewport)
    }
}

/// Compose's `Text`: measures itself from the font's metrics and
/// paints its own glyphs — labels stop being hand-rolled `draw_str`
/// closures inside leaves. Wider text than the incoming bound
/// ellipsizes on one line, or breaks into lines with `.wrap()`;
/// position it with `.align()` / `Pad` like any layout.
pub struct Text {
    text: String,
    font: gfx::Font,
    color: gfx::Color,
    tracking: Pt,
    wrap: bool,
    overflow_wrap: crate::shape::OverflowWrap,
    line_height: Option<Pt>,
    shaper: std::rc::Rc<TextShaper>,
}

pub fn text(
    ui: &crate::ui::UiCtx,
    content: impl Into<String>,
    font: gfx::Font,
    color: gfx::Color,
) -> Text {
    Text::with_shaper(content, font, color, TextShaper::of(ui))
}

impl Text {
    /// `text` for callers holding the ctx's `TextShaper` handle
    /// already — layout structs built where `UiCtx` was in scope.
    pub fn with_shaper(
        content: impl Into<String>,
        font: gfx::Font,
        color: gfx::Color,
        shaper: std::rc::Rc<TextShaper>,
    ) -> Text {
        Text {
            text: content.into(),
            font,
            color,
            tracking: Pt(0.0),
            wrap: false,
            overflow_wrap: crate::shape::OverflowWrap::Normal,
            line_height: None,
            shaper,
        }
    }

    /// Break into lines at the incoming max width instead of
    /// ellipsizing: the text keeps the width it is offered and
    /// answers the height of its lines (Compose's `softWrap`). Hard
    /// newlines break too. An unbounded width leaves one line per
    /// hard newline.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// What a word wider than the offered width does in a wrapped
    /// text (CSS `overflow-wrap`). `Normal`, the default, keeps the
    /// word whole and lets it run past the box; `Anywhere` and
    /// `BreakWord` break inside it.
    pub fn overflow_wrap(mut self, overflow_wrap: crate::shape::OverflowWrap) -> Self {
        self.overflow_wrap = overflow_wrap;
        self
    }

    /// The height of every line box, in pixels; the glyphs sit
    /// centered in it. Without it a line is as tall as the font's
    /// ascent plus descent.
    pub fn line_height(mut self, line_height: Pt) -> Self {
        self.line_height = Some(line_height);
        self
    }

    /// Extra per-glyph advance — the caps-label look several chrome
    /// labels hand-roll today.
    pub fn tracking(mut self, tracking: Pt) -> Self {
        self.tracking = tracking;
        self
    }
}

/// A label shaped and measured, ready to paint: chrome labels ride
/// Skia's paragraph engine — the editor's pipeline — so system font
/// fallback, grapheme clusters and bidi come from the shaper.
/// `draw_str` alone paints notdef boxes for key symbols like ⌘ that
/// UI faces rarely cover (the chrome typeface resolves to Helvetica
/// on macOS, which maps almost none of ⌘ ⌃ ⌥ ⇧ ⌫ ⎋).
struct ShapedLabel {
    line: crate::shape::ParleyLine,
    /// The unwrapped single-line advance — what `measure_str` answered
    /// when `Text` drew its glyphs itself.
    width: Pt,
    /// First-line alphabetic baseline, from the layout's top.
    baseline: Pt,
}

/// Chrome labels are few, short and repeat every frame, so shaped
/// paragraphs memoize per (style, text). An env slot in `UiCtx` — per
/// UI thread and warm for the app's lifetime, like every other font
/// cache (the editor's own memo is `shape_cache`, keyed by document
/// lines instead). Two map levels so the steady-state hit probes by
/// `&str` — a flat (style, String) key would clone the label text on
/// every lookup.
pub struct TextShaper {
    /// The ctx's shaper — held, not looked up per label: a widget
    /// lays out without a ctx in hand.
    shaper: std::rc::Rc<crate::shape::Shaper>,
    labels: std::cell::RefCell<
        std::collections::HashMap<StyleKey, std::collections::HashMap<String, LabelEntry>>,
    >,
    clock: std::cell::Cell<u64>,
}

/// Everything that shapes a label besides its text.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct StyleKey {
    typeface: u64,
    size: u32,
    tracking: u32,
    argb: u32,
    embolden: bool,
    /// Ellipsized labels: the clip width in whole pixels — 0 for the
    /// unwrapped shape. Rounding bounds the memo's churn while a
    /// column resizes.
    clip: u32,
    /// Paragraph labels: the line box height. `clip` is then the
    /// wrap width. `None` for the single-line labels.
    line: Option<u32>,
    /// Paragraph labels: the `OverflowWrap`, as its discriminant.
    overflow_wrap: u8,
}

/// The (weight, width) a typeface is INSTANCED at, read off its
/// variation position: the chrome face is one variable family, and
/// `hikit::fonts` hands out clones standing at a ramp rung. A static
/// face answers nothing and shapes by its style's weight.
fn typeface_axes(typeface: &gfx::Typeface) -> (Option<f32>, Option<f32>) {
    let mut weight = None;
    let mut width = None;
    for (tag, value) in typeface.coords() {
        if *tag == gfx::font::WGHT {
            weight = Some(*value);
        } else if *tag == gfx::font::WDTH {
            width = Some(*value);
        }
    }
    (weight, width)
}

struct LabelEntry {
    label: std::rc::Rc<ShapedLabel>,
    last_use: u64,
}

/// Past this many entries the least-recently-looked-up labels drop;
/// a steady frame's chrome relooks its labels every pass, so live
/// ones stay young.
const LABEL_CAPACITY: usize = 1024;

impl TextShaper {
    pub fn of(ui: &crate::ui::UiCtx) -> std::rc::Rc<Self> {
        ui.env(|| {
            std::rc::Rc::new(TextShaper {
                shaper: crate::shape::Shaper::of(ui),
                labels: Default::default(),
                clock: Default::default(),
            })
        })
        .clone()
    }

    #[cfg(test)]
    fn shape(
        &self,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
    ) -> crate::shape::ParleyLine {
        self.shape_clipped(font, text, color, tracking, None)
    }

    /// Shape with an optional clip width: the label ellipsizes
    /// ("…") at the width instead of painting past its box. The
    /// base face's FAMILY leads the chain, system-ui backs it for
    /// fallback (the chrome face maps almost none of ⌘ ⌃ ⌥ ⇧ ⌫ ⎋).
    fn shape_clipped(
        &self,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
        clip: Option<Pt>,
    ) -> crate::shape::ParleyLine {
        let typeface = font.typeface();
        let family = typeface.family_name();
        let (weight, width) = typeface_axes(typeface);
        let bold = font.is_embolden() || (weight.is_none() && typeface.weight() >= 600.0);
        self.shaper.ellipsized(
            text,
            &[family.as_str(), "system-ui"],
            font.size(),
            tracking,
            color,
            bold,
            weight,
            width,
            clip,
        )
    }

    fn label(
        &self,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
    ) -> std::rc::Rc<ShapedLabel> {
        self.label_clipped(font, text, color, tracking, None)
    }

    fn label_clipped(
        &self,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
        clip: Option<Pt>,
    ) -> std::rc::Rc<ShapedLabel> {
        let clock = self.clock.get() + 1;
        self.clock.set(clock);
        // The typeface's id STANDS FOR its variation position: an
        // instanced chrome face is its own typeface object, so the
        // (wght, wdth) it shapes at never needs reading here — the
        // CoreText query behind `typeface_axes` stays off the hit
        // path and runs once per shape, in `shape_clipped`.
        let style = StyleKey {
            typeface: font.typeface().unique_id(),
            size: font.size().0.to_bits(),
            tracking: tracking.0.to_bits(),
            argb: u32::from_be_bytes([color.a(), color.r(), color.g(), color.b()]),
            embolden: font.is_embolden(),
            clip: clip.map_or(0, |width| width.round().max(Pt(1.0)).0 as u32),
            line: None,
            overflow_wrap: 0,
        };
        if let Some(entry) = self
            .labels
            .borrow_mut()
            .get_mut(&style)
            .and_then(|texts| texts.get_mut(text))
        {
            entry.last_use = clock;
            return std::rc::Rc::clone(&entry.label);
        }
        let clip = clip.map(|width| width.round().max(Pt(1.0)));
        let line = self.shape_clipped(font, text, color, tracking, clip);
        let label = std::rc::Rc::new(ShapedLabel {
            width: match clip {
                // The ellipsized line's true extent, not the ask.
                Some(_) => line.width().ceil(),
                None => line.width(),
            },
            baseline: line.first_baseline().unwrap_or(Pt(0.0)),
            line,
        });
        self.remember(style, text, &label, clock);
        label
    }

    /// A label shaped as a paragraph: line boxes `line_height`
    /// tall, lines broken at `max_width` (`None`: at hard newlines
    /// only). Memoized like the single-line labels.
    fn paragraph(
        &self,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
        line_height: Pt,
        max_width: Option<Pt>,
        overflow_wrap: crate::shape::OverflowWrap,
    ) -> std::rc::Rc<ShapedLabel> {
        let clock = self.clock.get() + 1;
        self.clock.set(clock);
        let max_width = max_width.map(|width| width.floor().max(Pt(1.0)));
        let style = StyleKey {
            typeface: font.typeface().unique_id(),
            size: font.size().0.to_bits(),
            tracking: tracking.0.to_bits(),
            argb: u32::from_be_bytes([color.a(), color.r(), color.g(), color.b()]),
            embolden: font.is_embolden(),
            clip: max_width.map_or(0, |width| width.0 as u32),
            line: Some(line_height.0.to_bits()),
            overflow_wrap: overflow_wrap as u8,
        };
        if let Some(entry) = self
            .labels
            .borrow_mut()
            .get_mut(&style)
            .and_then(|texts| texts.get_mut(text))
        {
            entry.last_use = clock;
            return std::rc::Rc::clone(&entry.label);
        }
        let typeface = font.typeface();
        let family = typeface.family_name();
        let (weight, width) = typeface_axes(typeface);
        let bold = font.is_embolden() || (weight.is_none() && typeface.weight() >= 600.0);
        let line = self.shaper.paragraph(
            text,
            &[family.as_str(), "system-ui"],
            font.size(),
            tracking,
            color,
            bold,
            weight,
            width,
            line_height,
            max_width,
            overflow_wrap,
        );
        let label = std::rc::Rc::new(ShapedLabel {
            width: line.width(),
            baseline: line.first_baseline().unwrap_or(Pt(0.0)),
            line,
        });
        self.remember(style, text, &label, clock);
        label
    }

    fn remember(&self, style: StyleKey, text: &str, label: &std::rc::Rc<ShapedLabel>, clock: u64) {
        let mut labels = self.labels.borrow_mut();
        if labels.values().map(|texts| texts.len()).sum::<usize>() >= LABEL_CAPACITY {
            for texts in labels.values_mut() {
                texts.retain(|_, entry| entry.last_use + LABEL_CAPACITY as u64 >= clock);
            }
            labels.retain(|_, texts| !texts.is_empty());
        }
        labels.entry(style).or_default().insert(
            text.to_owned(),
            LabelEntry {
                label: std::rc::Rc::clone(label),
                last_use: clock,
            },
        );
    }

    /// Advance of `text` shaped the way `Text` paints it —
    /// `Font::measure_str` alone counts notdef boxes.
    pub fn advance(&self, font: &gfx::Font, text: &str) -> Pt {
        self.label(font, text, gfx::Color::BLACK, Pt(0.0)).width
    }

    /// `advance` with the per-glyph tracking chrome caps labels use.
    pub fn tracked_advance(&self, font: &gfx::Font, text: &str, tracking: Pt) -> Pt {
        self.label(font, text, gfx::Color::BLACK, tracking).width
    }

    /// Paint `text` at `x` with the first line's alphabetic baseline
    /// on `baseline` — for hand-rolled paint closures whose labels
    /// would otherwise ride `draw_str` and paint notdef boxes.
    /// Returns the advance.
    pub fn draw(
        &self,
        canvas: &gfx::Canvas<'_>,
        grid: gfx::Grid,
        font: &gfx::Font,
        text: &str,
        color: gfx::Color,
        tracking: Pt,
        x: Pt,
        baseline: Pt,
    ) -> Pt {
        let label = self.label(font, text, color, tracking);
        label
            .line
            .paint(canvas, grid, (x, baseline - label.baseline));
        label.width
    }
}

/// Advance of `text` shaped the way `Text` paints it, for callsites
/// that pre-measure symbol strings against a raw `Font`.
pub fn text_advance(ui: &crate::ui::UiCtx, font: &gfx::Font, text: &str) -> Pt {
    TextShaper::of(ui).advance(font, text)
}

impl<'a, Command: 'a> Layout<'a, Command> for Text {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        // The box keeps the BASE font's metrics — chrome baselines are
        // hand-computed from them everywhere; taller fallback faces
        // may overdraw the box rather than move a single baseline.
        let (_, metrics) = self.font.metrics();
        let ascent = -metrics.ascent;
        let glyphs = (ascent + metrics.descent).ceil().max(Pt(0.5));
        // A line box taller (or shorter) than the glyphs centers
        // them: half the difference goes above, on a whole pixel.
        let line = self.line_height.unwrap_or(glyphs).max(Pt(0.5));
        let baseline = ((line - glyphs) * 0.5).floor() + ascent;
        let max_width = bounded(constraints.max.width);
        let (shaped, rows) = match self.wrap {
            true => {
                // The unbroken shape first: its key holds no width,
                // so a paragraph that fits stays one memo entry
                // while its column resizes.
                let whole = self.shaper.paragraph(
                    &self.font,
                    &self.text,
                    self.color,
                    self.tracking,
                    line,
                    None,
                    self.overflow_wrap,
                );
                let shaped = match max_width {
                    Some(max) if whole.width > max + Pt(0.25) => self.shaper.paragraph(
                        &self.font,
                        &self.text,
                        self.color,
                        self.tracking,
                        line,
                        Some(max),
                        self.overflow_wrap,
                    ),
                    _ => whole,
                };
                let rows = shaped.line.rows().len().max(1);
                (shaped, rows)
            }
            false => {
                let shaped = self
                    .shaper
                    .label(&self.font, &self.text, self.color, self.tracking);
                // Wider than the bound: reshape ELLIPSIZED at it — a
                // label never paints past its box.
                let shaped = match max_width {
                    Some(max) if shaped.width > max + Pt(0.25) => self.shaper.label_clipped(
                        &self.font,
                        &self.text,
                        self.color,
                        self.tracking,
                        Some(max),
                    ),
                    _ => shaped,
                };
                (shaped, 1)
            }
        };
        let width = shaped
            .width
            .min(constraints.max.width)
            .max(constraints.min.width);
        let height = line * rows as f32;
        let label = crate::leaf::leaf::<Command>(width, height).paint_instead(
            move |_arena, canvas, grid, rect| {
                // The paragraph's own first baseline lands on the
                // first line box's base-font baseline — pixel parity
                // with the draw_str chrome; later lines follow at the
                // line height.
                shaped.line.paint(
                    canvas,
                    grid,
                    (rect.left, rect.top + baseline - shaped.baseline),
                );
            },
        );
        ThunkBox::new(
            arena,
            WithBaseline {
                thunk: label,
                baseline,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leaf::leaf;

    fn chrome_font() -> gfx::Font {
        let face = gfx::font::default_typeface(gfx::FontStyle::normal()).expect("default typeface");
        gfx::Font::from_typeface(face, Pt(13.0))
    }

    /// The platform UI face misses most keycap symbols (Helvetica has
    /// no ⌘) — the shaping pipeline must resolve every one through
    /// system fallback, or labels paint notdef boxes.
    #[test]
    #[cfg(target_os = "macos")]
    fn key_symbols_resolve_to_real_glyphs() {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let shaper = TextShaper::of(&ui);
        let font = chrome_font();
        let symbols = "⌘⌃⌥⇧⏎⌫⎋";
        let line = shaper.shape(&font, symbols, gfx::Color::BLACK, Pt(0.0));
        let (_, notdefs, total) = crate::shape::Shaper::of(&ui).coverage_for_test(&line);
        assert_eq!(notdefs, 0, "notdef in {symbols} ({total} glyphs)");
        assert!(shaper.advance(&font, symbols) > Pt(0.0), "symbols measure");
    }

    /// Chrome labels also lean on fallback for stray non-Latin
    /// glyphs — the session toolbar's FULLWIDTH PLUS (U+FF0B) lives
    /// in CJK faces only.
    #[test]
    #[cfg(target_os = "macos")]
    fn fullwidth_plus_resolves_through_fallback() {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let shaper = TextShaper::of(&ui);
        let line = shaper.shape(&chrome_font(), "＋", gfx::Color::BLACK, Pt(0.0));
        let (_, notdefs, _) = crate::shape::Shaper::of(&ui).coverage_for_test(&line);
        assert_eq!(notdefs, 0, "notdef in ＋");
    }

    /// `Font::set_embolden` shapes as BOLD weight — fontique either
    /// resolves a real bold cut or marks synthesis; either way the
    /// label cache keeps bold and regular apart.
    #[test]
    #[cfg(target_os = "macos")]
    fn embolden_resolves_the_bold_face() {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let shaper = TextShaper::of(&ui);
        let mut bold = chrome_font();
        bold.set_embolden(true);
        let line = shaper.shape(&bold, "bold label", gfx::Color::BLACK, Pt(0.0));
        let report = crate::shape::Shaper::of(&ui).face_report_for_test(&line);
        assert!(!report.is_empty(), "the label resolves at least one run");
        let wght_of = |label: &str| -> f32 {
            label
                .split("wght=")
                .nth(1)
                .and_then(|tail| tail.split_whitespace().next())
                .and_then(|word| word.parse().ok())
                .unwrap_or(0.0)
        };
        assert!(
            report.iter().all(|(name, embolden, label)| {
                *embolden
                    || name.as_deref().is_some_and(|name| name.contains("Bold"))
                    || wght_of(label) >= 600.0
            }),
            "runs must resolve bold (a cut, a synthesis mark, or a wght instance): {report:?}"
        );
    }

    /// Registered font bytes serve labels by family name — the web
    /// road, where no system enumeration exists.
    #[test]
    fn registered_fonts_serve_labels() {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let world = crate::shape::FontWorld::new();
        world.register(include_bytes!("../../editor/assets/NotoSans-Regular.ttf"));
        ui.set(world);
        let shaper = crate::shape::Shaper::of(&ui);
        let line = shaper.shape(
            "seeded fonts",
            "Noto Sans",
            Pt(13.0),
            &[crate::shape::SpanStyle::plain(gfx::Color::BLACK)],
        );
        let (families, notdefs, total) = shaper.coverage_for_test(&line);
        assert_eq!(notdefs, 0, "registered face covers latin");
        assert!(total > 0);
        assert!(
            families.iter().any(|family| family.contains("Noto")),
            "label served by the registered family, got {families:?}"
        );
    }

    fn sized(width: Pt, height: Pt) -> impl for<'a> Layout<'a, ()> + LayoutValue {
        SizedProbe { width, height }
    }

    struct SizedProbe {
        width: Pt,
        height: Pt,
    }

    impl LayoutValue for SizedProbe {}

    impl<'a> Layout<'a, ()> for SizedProbe {
        type Thunk = ThunkBox<'a, ()>;

        fn measure(&'a self, arena: &'a Arena, _constraints: Constraints) -> ThunkBox<'a, ()> {
            ThunkBox::new(arena, leaf::<()>(self.width, self.height))
        }
    }

    fn arena() -> Arena {
        Arena::default()
    }

    #[test]
    fn a_column_stacks_gaps_and_reports_the_widest_child() {
        let arena = arena();
        let thunk = Column::new(&arena)
            .gap(Pt(4.0))
            .child(sized(Pt(30.0), Pt(10.0)))
            .child(sized(Pt(50.0), Pt(20.0)))
            .child(sized(Pt(20.0), Pt(5.0)))
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(400.0), Pt(400.0)),
                },
            );
        let size = thunk.size();
        assert_eq!(
            (size.width, size.height),
            (Pt(50.0), Pt(10.0) + Pt(4.0) + Pt(20.0) + Pt(4.0) + Pt(5.0))
        );
    }

    #[test]
    fn fill_leaves_an_unbounded_axis_at_the_minimum() {
        let arena = arena();
        let thunk = Fill::<()>::new().layout(
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(100.0), Pt::MAX),
            },
        );
        let size = thunk.size();
        assert_eq!((size.width, size.height), (Pt(100.0), Pt(0.0)));
    }

    #[test]
    fn a_weighted_fill_row_stays_finite_under_a_list_measure() {
        // A list measures rows under unbounded height; a header Row
        // with a weighted Fill must not balloon the row's extent.
        let arena = arena();
        let thunk = Row::new(&arena)
            .child(sized(Pt(30.0), Pt(20.0)))
            .weighted(1.0, Fill::new())
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(200.0), Pt::MAX),
                },
            );
        let size = thunk.size();
        assert_eq!((size.width, size.height), (Pt(200.0), Pt(20.0)));
    }

    #[test]
    fn weighted_children_split_the_leftover_and_fill_the_axis() {
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Probe {
            heights: Rc<RefCell<Vec<Pt>>>,
        }
        impl<'a> Layout<'a, ()> for Probe {
            type Thunk = ThunkBox<'a, ()>;

            fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, ()> {
                self.heights.borrow_mut().push(constraints.min.height);
                ThunkBox::new(arena, leaf::<()>(Pt(10.0), constraints.min.height))
            }
        }

        let arena = arena();
        let heights = Rc::new(RefCell::new(Vec::new()));
        let thunk = Column::new(&arena)
            .child(sized(Pt(10.0), Pt(40.0)))
            .weighted(
                1.0,
                Probe {
                    heights: Rc::clone(&heights),
                },
            )
            .weighted(
                3.0,
                Probe {
                    heights: Rc::clone(&heights),
                },
            )
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(100.0), Pt(240.0)),
                },
            );
        // 200 leftover after the 40px child: weights 1:3 → 50 and 150.
        assert_eq!(*heights.borrow(), vec![Pt(50.0), Pt(150.0)]);
        assert_eq!(
            thunk.size().height,
            Pt(240.0),
            "a weighted column fills its axis"
        );
    }

    #[test]
    fn a_shrinking_child_gives_way_to_the_children_after_it() {
        let arena = arena();
        let column = |max: Pt| {
            Column::new(&arena)
                .shrinking(Fill::<()>::new().prefer_height(Pt(100.0)))
                .child(sized(Pt(10.0), Pt(40.0)))
                .layout(
                    &arena,
                    Constraints {
                        min: Size::default(),
                        max: Size::new(Pt(100.0), max),
                    },
                )
                .size()
                .height
        };
        assert_eq!(
            column(Pt(300.0)),
            Pt(140.0),
            "room for both: each at its own size"
        );
        assert_eq!(
            column(Pt(120.0)),
            Pt(120.0),
            "the shrinking child takes what is left"
        );
    }

    #[test]
    fn a_stretching_row_measures_a_short_child_again_at_the_tallest() {
        use std::cell::RefCell;
        use std::rc::Rc;

        /// As wide as asked, 20 tall unless the height is given.
        struct Probe {
            asked: Rc<RefCell<Vec<Constraints>>>,
        }
        impl<'a> Layout<'a, ()> for Probe {
            type Thunk = ThunkBox<'a, ()>;

            fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, ()> {
                self.asked.borrow_mut().push(constraints);
                ThunkBox::new(
                    arena,
                    leaf::<()>(Pt(30.0), constraints.min.height.max(Pt(20.0))),
                )
            }
        }

        let arena = arena();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let thunk = Row::new(&arena)
            .align_items(CrossAlign::Stretch)
            .child(Probe {
                asked: Rc::clone(&asked),
            })
            .child(sized(Pt(10.0), Pt(50.0)))
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(200.0), Pt(300.0)),
                },
            );
        assert_eq!(thunk.size(), Size::new(Pt(40.0), Pt(50.0)));
        let asked = asked.borrow();
        assert_eq!(asked.len(), 2, "the short child is asked once more");
        assert_eq!(asked[0].min.height, Pt(0.0));
        assert_eq!(
            (asked[1].min.height, asked[1].max.height),
            (Pt(50.0), Pt(50.0)),
            "the second ask is exactly the tallest child's height"
        );

        // The kept thunk is the second one: the child is 50 tall.
        let widget = thunk.realize(&arena, Rect::from_wh(Pt(200.0), Pt(300.0)));
        assert_eq!(crate::Widget::size(&widget), Size::new(Pt(40.0), Pt(50.0)));
    }

    /// A layout that counts its drops.
    struct Counted(std::rc::Rc<std::cell::Cell<u32>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    impl<'a> Layout<'a, ()> for Counted {
        type Thunk = ThunkBox<'a, ()>;

        fn measure(&'a self, arena: &'a Arena, _constraints: Constraints) -> ThunkBox<'a, ()> {
            ThunkBox::new(arena, leaf::<()>(Pt(10.0), Pt(10.0)))
        }
    }

    impl LayoutValue for Counted {}

    fn any() -> Constraints {
        Constraints {
            min: Size::default(),
            max: Size::new(Pt(100.0), Pt(100.0)),
        }
    }

    #[test]
    fn a_parked_layout_that_is_only_measured_drops_once_at_reset() {
        let drops = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut arena = Arena::default();
        {
            let parked = LayoutBox::new(&arena, Counted(std::rc::Rc::clone(&drops)));
            // Measured twice, never realized: both thunks are dropped
            // here, the layout stays in the arena.
            let _ = parked.measure(&arena, any());
            let _ = parked.measure(&arena, any());
            // The same through a container and a modifier.
            let column =
                Column::new(&arena).child(Counted(std::rc::Rc::clone(&drops)).pad(Pt(2.0)));
            let _ = column.measure(&arena, any());
        }
        assert_eq!(drops.get(), 0, "the layouts stand until the arena resets");
        arena.reset();
        assert_eq!(drops.get(), 2, "each parked layout drops exactly once");
    }

    #[test]
    fn a_parked_layout_that_is_realized_drops_once_at_reset() {
        let drops = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut arena = Arena::default();
        {
            // Behind a modifier: the modifier's thunk holds a reference
            // to the layout, and realizing it takes nothing out.
            let parked = LayoutBox::new(&arena, Counted(std::rc::Rc::clone(&drops)).pad(Pt(2.0)));
            let abandoned = parked.measure(&arena, any());
            let kept = parked.measure(&arena, any());
            drop(abandoned);
            let widget = kept.realize(&arena, Rect::from_wh(Pt(100.0), Pt(100.0)));
            drop(widget);
            assert_eq!(drops.get(), 0, "the layout is shared, not consumed");
        }
        arena.reset();
        assert_eq!(drops.get(), 1, "dropped once, at reset");
    }

    #[test]
    fn a_fixed_thunk_is_measured_freely_and_realized_once() {
        let arena = arena();
        let parked = LayoutBox::new(&arena, fixed(leaf::<()>(Pt(30.0), Pt(12.0))));
        // Its size is its own fact, whatever it is offered.
        let narrow = parked.measure(&arena, Constraints::tight(Size::new(Pt(5.0), Pt(5.0))));
        let wide = parked.measure(&arena, any());
        assert_eq!(narrow.size(), Size::new(Pt(30.0), Pt(12.0)));
        assert_eq!(wide.size(), Size::new(Pt(30.0), Pt(12.0)));
        drop(narrow);
        let widget = wide.realize(&arena, Rect::from_wh(Pt(100.0), Pt(100.0)));
        assert_eq!(crate::Widget::size(&widget), Size::new(Pt(30.0), Pt(12.0)));
    }

    #[test]
    #[should_panic(expected = "a fixed thunk is realized once")]
    fn a_fixed_thunk_realized_twice_panics() {
        let arena = arena();
        let parked = LayoutBox::new(&arena, fixed(leaf::<()>(Pt(30.0), Pt(12.0))));
        let first = parked.measure(&arena, any());
        let second = parked.measure(&arena, any());
        let _ = first.realize(&arena, Rect::from_wh(Pt(100.0), Pt(100.0)));
        let _ = second.realize(&arena, Rect::from_wh(Pt(100.0), Pt(100.0)));
    }

    #[test]
    fn a_row_mirrors_the_axes() {
        let arena = arena();
        let thunk = Row::new(&arena)
            .gap(Pt(2.0))
            .child(sized(Pt(10.0), Pt(30.0)))
            .child(sized(Pt(20.0), Pt(10.0)))
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(400.0), Pt(400.0)),
                },
            );
        let size = thunk.size();
        assert_eq!((size.width, size.height), (Pt(32.0), Pt(30.0)));
    }

    #[test]
    fn pad_inflates_the_child_and_align_centers_it() {
        let arena = arena();
        let padded = sized(Pt(10.0), Pt(10.0)).pad_xy(Pt(6.0), Pt(2.0)).layout(
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(100.0), Pt(100.0)),
            },
        );
        assert_eq!(
            (padded.size().width, padded.size().height),
            (Pt(22.0), Pt(14.0))
        );

        let aligned = sized(Pt(10.0), Pt(10.0)).align(Alignment::Center).layout(
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(100.0), Pt(50.0)),
            },
        );
        assert_eq!(
            (aligned.size().width, aligned.size().height),
            (Pt(100.0), Pt(50.0))
        );
    }

    #[test]
    fn sized_box_tightens_one_axis() {
        let arena = arena();
        let thunk = Column::new(&arena)
            .weighted(1.0, sized(Pt(10.0), Pt(0.0)))
            .height(Pt(80.0))
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(100.0), Pt::MAX),
                },
            );
        assert_eq!(thunk.size().height, Pt(80.0));
    }
}

#[cfg(test)]
mod baseline_tests {
    use super::*;
    use crate::leaf::leaf;

    struct Lined {
        width: Pt,
        height: Pt,
        baseline: Pt,
    }

    impl LayoutValue for Lined {}

    impl<'a> Layout<'a, ()> for Lined {
        type Thunk = ThunkBox<'a, ()>;

        fn measure(&'a self, arena: &'a Arena, _constraints: Constraints) -> ThunkBox<'a, ()> {
            ThunkBox::new(
                arena,
                WithBaseline {
                    thunk: leaf::<()>(self.width, self.height),
                    baseline: self.baseline,
                },
            )
        }
    }

    fn bounds() -> Constraints {
        Constraints {
            min: Size::default(),
            max: Size::new(Pt(400.0), Pt(400.0)),
        }
    }

    #[test]
    fn a_baseline_group_shares_the_deepest_line() {
        let arena = Arena::default();
        // Lines at 15 and 10; descents 5 and 20. The shared line sits
        // at 15, the group extends 15 + 20 = 35.
        let thunk = Row::new(&arena)
            .child_by_baseline(Lined {
                width: Pt(10.0),
                height: Pt(20.0),
                baseline: Pt(15.0),
            })
            .child_by_baseline(Lined {
                width: Pt(10.0),
                height: Pt(30.0),
                baseline: Pt(10.0),
            })
            .layout(&arena, bounds());
        assert_eq!(thunk.size().height, Pt(35.0));
        // The row's OWN first baseline is the group's shared line —
        // containers propagate the topmost placed line.
        assert_eq!(thunk.first_baseline(), Some(Pt(15.0)));
    }

    #[test]
    fn a_taller_plain_neighbor_still_wins_the_extent() {
        let arena = Arena::default();
        let thunk = Row::new(&arena)
            .child_by_baseline(Lined {
                width: Pt(10.0),
                height: Pt(20.0),
                baseline: Pt(15.0),
            })
            .child(Lined {
                width: Pt(10.0),
                height: Pt(60.0),
                baseline: Pt(5.0),
            })
            .layout(&arena, bounds());
        assert_eq!(thunk.size().height, Pt(60.0));
    }

    #[test]
    fn pad_offsets_the_propagated_line() {
        let arena = Arena::default();
        let thunk = Lined {
            width: Pt(10.0),
            height: Pt(20.0),
            baseline: Pt(12.0),
        }
        .pad_insets(Insets {
            left: Pt(0.0),
            top: Pt(7.0),
            right: Pt(0.0),
            bottom: Pt(0.0),
        })
        .layout(&arena, bounds());
        assert_eq!(thunk.first_baseline(), Some(Pt(19.0)));
    }

    fn test_font(size: Pt) -> gfx::Font {
        let typeface =
            gfx::font::default_typeface(gfx::FontStyle::normal()).expect("a system typeface");
        gfx::Font::new(typeface, size)
    }

    fn at_width(width: Pt) -> Constraints {
        Constraints {
            min: Size::default(),
            max: Size::new(width, Pt(400.0)),
        }
    }

    #[test]
    fn wrapped_text_breaks_at_the_width_and_answers_its_lines() {
        let arena = Arena::default();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let font = test_font(Pt(16.0));
        let words = "one two three four five six seven eight nine ten";
        let label = |width: Pt| -> ThunkBox<'_, ()> {
            text(&ui, words, font.clone(), gfx::Color::WHITE)
                .wrap()
                .layout(&arena, at_width(width))
        };
        let wide = label(Pt(4000.0));
        let narrow = label(wide.size().width / 3.0);
        let lines = narrow.size().height / wide.size().height;
        assert!(lines >= 3.0, "a third of the width takes three lines");
        assert_eq!(lines.fract(), 0.0, "whole line boxes");
        assert!(narrow.size().width <= wide.size().width / 3.0);
        assert_eq!(narrow.first_baseline(), wide.first_baseline());

        // Without `wrap` the same bound keeps one line.
        let clipped: ThunkBox<'_, ()> = text(&ui, words, font.clone(), gfx::Color::WHITE)
            .layout(&arena, at_width(wide.size().width / 3.0));
        assert_eq!(clipped.size().height, wide.size().height);
    }

    #[test]
    fn wrapped_text_breaks_at_hard_newlines_under_an_open_width() {
        let arena = Arena::default();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let font = test_font(Pt(16.0));
        let open = Constraints {
            min: Size::default(),
            max: Size::new(Pt::MAX, Pt::MAX),
        };
        let one: ThunkBox<'_, ()> = text(&ui, "first", font.clone(), gfx::Color::WHITE)
            .wrap()
            .layout(&arena, open);
        let two: ThunkBox<'_, ()> = text(&ui, "first\nsecond", font, gfx::Color::WHITE)
            .wrap()
            .layout(&arena, open);
        assert_eq!(two.size().height, one.size().height * 2.0);
    }

    #[test]
    fn an_over_long_word_overflows_unless_told_to_break() {
        let arena = Arena::default();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let font = test_font(Pt(16.0));
        let word = "incomprehensibilities";
        let whole: ThunkBox<'_, ()> = text(&ui, word, font.clone(), gfx::Color::WHITE)
            .wrap()
            .layout(&arena, at_width(Pt(4000.0)));
        let narrow = at_width(whole.size().width / 3.0);
        let kept: ThunkBox<'_, ()> = text(&ui, word, font.clone(), gfx::Color::WHITE)
            .wrap()
            .layout(&arena, narrow);
        assert_eq!(kept.size().height, whole.size().height, "one line");
        let broken: ThunkBox<'_, ()> = text(&ui, word, font, gfx::Color::WHITE)
            .wrap()
            .overflow_wrap(crate::shape::OverflowWrap::Anywhere)
            .layout(&arena, narrow);
        assert!(broken.size().height >= whole.size().height * 3.0);
    }

    #[test]
    fn a_line_height_sets_the_box_and_centers_the_glyphs() {
        let arena = Arena::default();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let font = test_font(Pt(16.0));
        let plain: ThunkBox<'_, ()> =
            text(&ui, "hello", font.clone(), gfx::Color::WHITE).layout(&arena, bounds());
        let glyphs = plain.size().height;
        let tall: ThunkBox<'_, ()> = text(&ui, "hello", font, gfx::Color::WHITE)
            .line_height(glyphs + Pt(10.0))
            .layout(&arena, bounds());
        assert_eq!(tall.size().height, glyphs + Pt(10.0));
        assert_eq!(
            tall.first_baseline(),
            plain.first_baseline().map(|line| line + Pt(5.0))
        );
        assert_eq!(tall.size().width, plain.size().width);
    }

    #[test]
    fn text_answers_its_font_ascent_as_the_line() {
        let arena = Arena::default();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let typeface =
            gfx::font::default_typeface(gfx::FontStyle::normal()).expect("a system typeface");
        let font = gfx::Font::new(typeface, Pt(24.0));
        let thunk: ThunkBox<'_, ()> =
            text(&ui, "hello", font.clone(), gfx::Color::WHITE).layout(&arena, bounds());
        let (_, metrics) = font.metrics();
        assert_eq!(thunk.first_baseline(), Some(-metrics.ascent));
        assert!(thunk.size().width > Pt(0.0), "a real face measures");
    }
}

/// Compose's `Modifier.clickable` / the event escape hatch: attaches
/// a raw event handler to whatever the layout produces. The handler
/// is an EVENT closure, not layout logic — the structure stays
/// reified.
pub struct OnEvent<L, H> {
    inner: L,
    handler: H,
}

/// What `OnEvent` runs — closures via the blanket impl, plus the
/// reified handlers (`OnClick`).
pub trait EventHandler<Command> {
    fn handle(
        &self,
        arena: &Arena,
        event: &crate::event::Event<'_>,
        size: Size,
    ) -> crate::event::EventResult<Command>;
}

impl<Command, F> EventHandler<Command> for F
where
    F: for<'event> Fn(
        &Arena,
        &crate::event::Event<'event>,
        Size,
    ) -> crate::event::EventResult<Command>,
{
    fn handle(
        &self,
        arena: &Arena,
        event: &crate::event::Event<'_>,
        size: Size,
    ) -> crate::event::EventResult<Command> {
        self(arena, event, size)
    }
}

/// The reified press handler behind `LayoutExt::on_click`: a
/// `MouseDown` mints the command (a lambda, like Compose's
/// `onClick`), everything else passes.
#[derive(Clone)]
pub struct OnClick<F>(pub F);

impl<Command, F: Fn() -> Command> EventHandler<Command> for OnClick<F> {
    fn handle(
        &self,
        _arena: &Arena,
        event: &crate::event::Event<'_>,
        _size: Size,
    ) -> crate::event::EventResult<Command> {
        match event {
            crate::event::Event::MouseDown { .. } => crate::event::EventResult::command((self.0)()),
            _ => crate::event::EventResult::Ignored,
        }
    }
}

impl<'a, Command: 'a, L, H> Layout<'a, Command> for OnEvent<L, H>
where
    L: Layout<'a, Command> + 'a,
    H: EventHandler<Command> + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L, H> Thunk<'a, Command> for Measured<'a, OnEvent<L, H>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
    H: EventHandler<Command> + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        let handler = &self.layout.handler;
        self.inner
            .event(move |arena, event, size| handler.handle(arena, event, size))
            .realize(arena, viewport)
    }
}

/// Compose's `Button(onClick) { content }`: a click surface with a
/// CONTENT SLOT — fill, stroke, radius and padding are the button's
/// chrome; the content is any layout (a `Text`, a `Row` of texts),
/// centered in the padded surface. Replaces the ad-hoc
/// paint-a-round-rect-then-draw_str-then-event chips.
pub struct Button<'a, Command, F> {
    content: LayoutBox<'a, Command>,
    on_click: F,
    insets: Insets,
    fill: Option<gfx::Color>,
    stroke: Option<gfx::Color>,
    radius: Pt,
    min_width: Pt,
    enabled: bool,
}

impl<'a, Command: 'a, F: Fn() -> Command + 'a> Button<'a, Command, F> {
    pub fn new(arena: &'a Arena, content: impl Layout<'a, Command> + 'a, on_click: F) -> Self {
        Self {
            content: LayoutBox::new(arena, content),
            on_click,
            insets: Insets::xy(Pt(5.0), Pt(2.0)),
            fill: None,
            stroke: None,
            radius: Pt(2.0),
            min_width: Pt(0.0),
            enabled: true,
        }
    }

    pub fn fill(mut self, color: gfx::Color) -> Self {
        self.fill = Some(color);
        self
    }

    pub fn stroke(mut self, color: gfx::Color) -> Self {
        self.stroke = Some(color);
        self
    }

    pub fn radius(mut self, radius: Pt) -> Self {
        self.radius = radius;
        self
    }

    pub fn pad_content(mut self, insets: Insets) -> Self {
        self.insets = insets;
        self
    }

    pub fn min_width(mut self, min_width: Pt) -> Self {
        self.min_width = min_width;
        self
    }

    /// A disabled button swallows its presses (the caller dims its
    /// own colors).
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl<'a, Command: 'a, F: Fn() -> Command + 'a> Layout<'a, Command> for Button<'a, Command, F> {
    type Thunk = Measured<'a, Self, ThunkBox<'a, Command>>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        let x = self.insets.left + self.insets.right;
        let y = self.insets.top + self.insets.bottom;
        let inner = Constraints {
            min: Size::default(),
            max: Size::new(
                (constraints.max.width - x).max(Pt(0.0)),
                (constraints.max.height - y).max(Pt(0.0)),
            ),
        };
        let content = self.content.measure(arena, inner);
        let label = content.size();
        let size = Size::new(
            (label.width + x)
                .max(self.min_width)
                .min(constraints.max.width),
            (label.height + y).min(constraints.max.height),
        );
        Measured {
            layout: self,
            size,
            baseline: None,
            inner: content,
            data: (),
        }
    }
}

impl<'a, Command: 'a, F: Fn() -> Command + 'a> Thunk<'a, Command>
    for Measured<'a, Button<'a, Command, F>, ThunkBox<'a, Command>>
{
    fn size(&self) -> Size {
        self.size
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        let size = self.size;
        let label = self.inner.size();
        let mut surface = container(arena, size);
        surface.place_boxed(
            ((size.width - label.width) * 0.5).max(Pt(0.0)),
            ((size.height - label.height) * 0.5).max(Pt(0.0)),
            self.inner,
        );
        let Button {
            fill,
            stroke,
            radius,
            enabled,
            ..
        } = *self.layout;
        let on_click = &self.layout.on_click;
        let chrome = surface.paint_below(move |_arena, canvas, grid, rect| {
            let rect = grid.rect(rect);
            let radius = grid.length(radius);
            let mut paint = gfx::Paint::default();
            paint.set_anti_alias(true);
            if let Some(fill) = fill {
                paint.set_color(fill);
                canvas.draw_round_rect(rect, radius, radius, &paint);
            }
            if let Some(stroke) = stroke {
                // A hairline: one pixel on a plain monitor and on a
                // retina one.
                let hairline = grid.length(Pt(0.5));
                let half = hairline * 0.5;
                paint.set_stroke(true);
                paint.set_stroke_width(hairline);
                paint.set_color(stroke);
                canvas.draw_round_rect(rect.with_inset((half, half)), radius, radius, &paint);
            }
        });
        let armed = chrome.event(move |_arena, event, _size| match event {
            crate::event::Event::MouseDown { .. } if enabled => {
                crate::event::EventResult::command(on_click())
            }
            crate::event::Event::MouseDown { .. } => crate::event::EventResult::handled(),
            _ => crate::event::EventResult::Ignored,
        });
        armed.realize(arena, viewport)
    }
}

#[cfg(test)]
mod button_tests {
    use super::*;
    use crate::event::{Event, MouseButton};
    use crate::leaf::leaf;
    use crate::Widget as _;

    #[test]
    fn a_button_wraps_its_content_and_a_press_mints_the_command() {
        let arena = Arena::default();
        let thunk = Button::new(&arena, fixed(leaf::<u32>(Pt(40.0), Pt(10.0))), || 7u32)
            .pad_content(Insets::xy(Pt(10.0), Pt(4.0)))
            .min_width(Pt(0.0))
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(400.0), Pt(400.0)),
                },
            );
        let size = thunk.size();
        assert_eq!((size.width, size.height), (Pt(60.0), Pt(18.0)));

        let viewport = gfx::Rect::from_wh(Pt(60.0), Pt(18.0));
        let widget = thunk.realize(&arena, viewport);
        let result = widget.handle_event(
            &arena,
            &Event::MouseDown {
                point: gfx::Point::new(Pt(5.0), Pt(5.0)),
                button: MouseButton::Left,
                mods: Default::default(),
                count: 1,
            },
            viewport,
        );
        assert!(matches!(result.into_command(), Some(7)));
    }

    #[test]
    fn a_disabled_button_swallows_the_press() {
        let arena = Arena::default();
        let thunk = Button::new(&arena, fixed(leaf::<u32>(Pt(40.0), Pt(10.0))), || 7u32)
            .enabled(false)
            .layout(
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(400.0), Pt(400.0)),
                },
            );
        let viewport = gfx::Rect::from_wh(Pt(60.0), Pt(18.0));
        let widget = thunk.realize(&arena, viewport);
        let result = widget.handle_event(
            &arena,
            &Event::MouseDown {
                point: gfx::Point::new(Pt(5.0), Pt(5.0)),
                button: MouseButton::Left,
                mods: Default::default(),
                count: 1,
            },
            viewport,
        );
        assert!(
            matches!(result.into_handled(), Some(ref handled_) if handled_.commands.is_empty())
        );
    }
}

/// Compose's `Box`, named `ZBox` (std owns `Box`): children stack in
/// Z — later = on top — each placed by an alignment; the box takes
/// its largest child, clamped into the incoming constraints. Purely
/// VISUAL stacking; the base+modal VIEW with routing semantics
/// remains `imba::stack::Stack`.
#[derive(Clone, Copy)]
enum ZChild {
    Aligned(Alignment),
    /// Compose's `Modifier.matchParentSize`: measured AFTER the
    /// aligned children decide the box, with the box's size tight —
    /// the backdrop bar, the full-card shield.
    MatchParent,
}

pub struct ZBox<'a, Command> {
    arena: &'a Arena,
    children: Vec<(ZChild, LayoutBox<'a, Command>)>,
    alignment: Alignment,
}

impl<'a, Command: 'a> ZBox<'a, Command> {
    pub fn new(arena: &'a Arena) -> Self {
        Self {
            arena,
            children: Vec::new(),
            alignment: Alignment::TopStart,
        }
    }

    /// The default placement (`contentAlignment`).
    pub fn alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = alignment;
        self
    }

    pub fn child(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        let alignment = self.alignment;
        self.children.push((
            ZChild::Aligned(alignment),
            LayoutBox::new(self.arena, child),
        ));
        self
    }

    /// Compose's per-child `Modifier.align(…)` inside a Box.
    pub fn child_aligned(
        mut self,
        alignment: Alignment,
        child: impl Layout<'a, Command> + 'a,
    ) -> Self {
        self.children.push((
            ZChild::Aligned(alignment),
            LayoutBox::new(self.arena, child),
        ));
        self
    }

    /// Compose's `Modifier.matchParentSize`: laid with the box's
    /// decided size, tight; does not influence the box's extent.
    pub fn child_match_parent(mut self, child: impl Layout<'a, Command> + 'a) -> Self {
        self.children
            .push((ZChild::MatchParent, LayoutBox::new(self.arena, child)));
        self
    }
}

impl<'a, Command> LayoutValue for ZBox<'a, Command> {}

impl<'a, Command: 'a> Layout<'a, Command> for ZBox<'a, Command> {
    type Thunk = ThunkBox<'a, Command>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> ThunkBox<'a, Command> {
        let loose = constraints.loosen();
        let mut slots: Vec<Option<(Alignment, ThunkBox<'a, Command>)>> =
            self.children.iter().map(|_| None).collect();
        let mut matchers: Vec<(usize, LayoutBox<'a, Command>)> = Vec::new();
        let mut extent = Size::new(constraints.min.width, constraints.min.height);
        for (index, (kind, child)) in self.children.iter().copied().enumerate() {
            match kind {
                ZChild::Aligned(alignment) => {
                    let thunk = child.measure(arena, loose);
                    let size = thunk.size();
                    extent.width = extent.width.max(size.width);
                    extent.height = extent.height.max(size.height);
                    slots[index] = Some((alignment, thunk));
                }
                ZChild::MatchParent => matchers.push((index, child)),
            }
        }
        extent.width = extent.width.min(constraints.max.width);
        extent.height = extent.height.min(constraints.max.height);
        for (index, child) in matchers {
            slots[index] = Some((
                Alignment::TopStart,
                child.measure(arena, Constraints::tight(extent)),
            ));
        }
        let mut frame = container(self.arena, extent);
        for slot in slots {
            let Some((alignment, thunk)) = slot else {
                continue;
            };
            let (x, y) = alignment.place(extent, thunk.size());
            frame.place_boxed(x, y, thunk);
        }
        ThunkBox::new(arena, frame)
    }
}

/// A fixed-size empty box — Compose's `Spacer(Modifier.size(…))`.
pub fn spacer<'a, Command: 'a>(
    width: Pt,
    height: Pt,
) -> Fixed<crate::Eager<crate::leaf::Leaf<'a, Command>>> {
    fixed(crate::leaf::leaf(width, height))
}

/// A painter running UNDER the layout's own pixels — Compose's
/// `Modifier.background`, generalized to a paint closure (painting
/// is imperative by nature; the STRUCTURE stays reified).
pub struct Backdrop<L, F> {
    inner: L,
    painter: F,
}

impl<L, F> LayoutValue for Backdrop<L, F> {}

impl<'a, Command: 'a, L, F> Layout<'a, Command> for Backdrop<L, F>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, gfx::Rect) + 'a,
{
    type Thunk = Measured<'a, Self, L::Thunk>;

    fn measure(&'a self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk {
        Measured::through(self, self.inner.measure(arena, constraints))
    }
}

impl<'a, Command: 'a, L, F> Thunk<'a, Command> for Measured<'a, Backdrop<L, F>, L::Thunk>
where
    L: Layout<'a, Command> + 'a,
    F: Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, gfx::Rect) + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.baseline
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.inner
            .paint_below(&self.layout.painter)
            .realize(arena, viewport)
    }
}

/// The reified press shield: consumes presses so they stop falling
/// through to whatever sits underneath (panel chrome over content).
#[derive(Clone)]
pub struct Shield;

impl<Command> EventHandler<Command> for Shield {
    fn handle(
        &self,
        _arena: &Arena,
        event: &crate::event::Event<'_>,
        _size: Size,
    ) -> crate::event::EventResult<Command> {
        match event {
            crate::event::Event::MouseDown { .. } => crate::event::EventResult::handled(),
            _ => crate::event::EventResult::Ignored,
        }
    }
}
