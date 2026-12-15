# Measure

Status: agreed 2026-12-15, not built.

## Problem

`Layout::layout(self, ..)` consumes the layout, so a parent gets one
answer per child. It cannot ask a child for its size under one set of
constraints and then lay it under another. Stretch-to-tallest,
equal-width siblings and table columns all need that.

## Design

Measuring borrows. The thunk is what measuring answers. Realizing
takes the layout by value.

```rust
pub trait Layout<'a, Command>: Sized {
    type Thunk: Thunk<'a, Command, Self>;

    /// Pure. May be asked several times.
    fn measure(&self, arena: &'a Arena, constraints: Constraints) -> Self::Thunk;
}

pub trait Thunk<'a, Command, L> {
    fn size(&self) -> Size;
    fn first_baseline(&self) -> Option<f32> { None }

    /// Once, with the layout this thunk was measured from.
    fn realize(self, layout: L, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command>;
}
```

The pipeline stays `display → measure → realize`.

## Rules

- A parent may measure a child several times and keeps one thunk. The
  others are dropped.
- `measure` writes nothing. What it computes travels in the thunk
  (child thunks, offsets, a shaped paragraph), so `realize` repeats no
  work.
- `realize` moves the layout: closures, handlers and children go into
  the widget there.
- A thunk that is never realized (a culled child) was only measured.
- A container's thunk keeps each child's layout beside the child's
  thunk until the child is realized.

## Erasure

`LayoutBox` holds a slot in the arena. Its thunk holds a reference to
that slot and takes the layout out at `realize`. One arena allocation
per measurement of a boxed child. No `unsafe`.

## What moves

- **Recorded widths** (`ListView::laid_width` and `panned`, the chat's
  `panel_width` and `rows_height`, the table's `available`) are stored
  in `realize`. They are information: a list that is measured but
  culled keeps adding rows at the width it last recorded.
- **Paint asks** (`ResizeOnPaint`, `RewrapOnPaint`, `AskOnPaint`):
  the comparison with the offered width is pure and stays in
  `measure`; the thunk carries the answer to the widget.
- **Combinators.** `ThunkExt::{map, event, paint_below, overlay_host,
  ..}` and their `LayoutExt` twins become one set: the thunk of
  `MapLayout` is the map thunk.
- **`fixed(thunk)`** and the functions that take a width and return a
  thunk skip `measure`. They become layouts.

## Cost

- Each layout names a thunk type. For a modifier it is a small struct
  around the child's thunk.
- A hand-written body cannot store an `impl Layout` child in a struct
  field. It boxes the child (`LayoutBox`), measures it and places the
  thunk in a `container`, as it does today.
- Asking twice multiplies when nested: a stretching row inside a
  stretching row measures the inner children four times.

## No memo, for now

Measurements are not cached. Re-measuring a container is arithmetic
and a few arena allocations; the expensive leaf work is text shaping,
and `TextShaper` already remembers shaped paragraphs by text, style
and width.

If a profile shows container re-measurement costing something, the
cache goes in the `LayoutBox` slot, behind a `Cell`: the last
constraints and a spare thunk. Not `measure(&mut self)`: a boxed
child's thunk holds a shared reference to its slot until `realize`,
so the slot cannot be borrowed mutably for a second measurement.

## Order of work

1. The two traits and `LayoutBox`. This breaks every `Layout`
   implementation at once.
2. The stock layouts, with a stretch test on `Row` as the proof that
   asking twice works.
3. The leaves.
4. The view layouts, one crate at a time.
