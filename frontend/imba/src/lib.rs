// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use layout::{Layout, LayoutValue};
use store::Store;
use ui::UiCtx;

pub mod anim;
pub mod arena;
mod r#box;
pub mod checkbox;
pub mod clipboard;
pub mod command;
pub mod constraints;
pub mod container;
pub mod dyn_view;
pub mod effect;
pub mod event;
pub mod focus;
pub mod image;
pub mod ime;
pub mod layout;
pub mod lazy;
pub mod leaf;
pub mod list;
pub mod overlay;
pub mod perf;
pub mod scroll;
pub mod shape;
pub mod slot;
pub mod split;
pub mod stack;
pub mod store;
pub mod svg;
pub mod theme;
pub mod thunk_ext;
pub mod tooltip;
pub mod ui;
pub mod with_overlay;

use arena::Arena;
use event::{Event, EventResult};
use gfx::{Rect, Size};

pub struct PresentableCommand<Command> {
    pub id: &'static str,

    pub name: String,

    pub command: Command,
}

impl<Command> PresentableCommand<Command> {
    pub fn new(id: &'static str, name: impl Into<String>, command: Command) -> Self {
        Self {
            id,
            name: name.into(),
            command,
        }
    }

    pub fn map<Parent>(self, wrap: impl FnOnce(Command) -> Parent) -> PresentableCommand<Parent> {
        PresentableCommand {
            id: self.id,
            name: self.name,
            command: wrap(self.command),
        }
    }
}

/// What a command IS, wherever one routes — a view's, an entity's:
/// printable (`Display` is the trace label), cloneable, and
/// thread-mobile for the effect road. Blanket-implemented — the
/// bound is the whole definition; a command type joins by
/// implementing `Display` and deriving `Clone`. A view with no
/// commands says so with `std::convert::Infallible`.
pub trait Command: std::fmt::Display + Clone + Send + Sync + 'static {}

impl<T: std::fmt::Display + Clone + Send + Sync + 'static> Command for T {}

pub trait View {
    type Command: Command;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut effect::Effects<'_, Self::Command>,
    );

    /// Read the state, name the structure (docs/ui/UI.md, revision 3) —
    /// the ONLY stage with the store in scope; borrows from it and
    /// from the view ride the returned layout for the frame.
    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a;

    /// The composed pipeline — display, then size. Containers and
    /// the frame root call this; layout combinators address the
    /// stages separately.
    fn destroy(&mut self, store: &mut Store, fx: &mut effect::Effects<'_, Self::Command>) {
        let _ = (store, fx);
    }

    /// The SEMANTIC focus walk. Focus is state, and the view is the
    /// state carrier: a composite delegates to the child its own
    /// state says is focused (the same hand-routing idiom as
    /// `perform`), appending its own palette commands on the way.
    /// No layout, no arena, no viewport — geometry questions (the
    /// IME caret rect) go to `Widget::layout_data` instead.
    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> focus::FocusData<'w, Self::Command> {
        let _ = (store, ui);
        focus::FocusData::default()
    }
}

/// What measuring a layout answers (docs/ui/UI.md): the size the
/// layout takes under the constraints it was measured at, and the way
/// to the widget. `L` is the layout it was measured from; `realize`
/// takes that layout by value, so closures, handlers and children move
/// into the widget there. A thunk that needs no layout (a leaf, a
/// container of placed thunks, a `ThunkBox`) has `L = ()`.
pub trait Thunk<'a, Command, L = ()> {
    fn size(&self) -> Size;

    /// Compose's `FirstBaseline` alignment line: distance from this
    /// thunk's top to its first text baseline, when it has one.
    /// Wrappers forward it; containers propagate the topmost placed
    /// line; `Row` children can align by it.
    fn first_baseline(&self) -> Option<f32> {
        None
    }

    /// Once, with the layout this thunk was measured from.
    fn realize(self, layout: L, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command>
    where
        Self: Sized;

    /// This thunk with its layout bound, as one erased thunk.
    /// `layout` is asked for the layout at `realize`, at most once.
    fn bind(self, layout: impl FnOnce() -> L + 'a, arena: &'a Arena) -> ThunkBox<'a, Command>
    where
        Self: Sized + 'a,
        Command: 'a,
        L: 'a,
    {
        ThunkBox::new(
            arena,
            Bound {
                layout,
                thunk: self,
                _layout: std::marker::PhantomData,
            },
        )
    }
}

/// `thunk` with `layout` bound to it: a thunk that needs nothing more.
pub(crate) fn bound<'a, Command: 'a, L: layout::Layout<'a, Command> + 'a>(
    layout: L,
    thunk: L::Thunk,
) -> impl Thunk<'a, Command> + 'a {
    Bound {
        layout: move || layout,
        thunk,
        _layout: std::marker::PhantomData,
    }
}

/// A thunk and the way to its layout: a thunk that needs nothing more.
struct Bound<F, T, L> {
    layout: F,
    thunk: T,
    _layout: std::marker::PhantomData<fn() -> L>,
}

impl<'a, Command, L, F, T> Thunk<'a, Command> for Bound<F, T, L>
where
    F: FnOnce() -> L,
    T: Thunk<'a, Command, L>,
{
    fn size(&self) -> Size {
        self.thunk.size()
    }

    fn first_baseline(&self) -> Option<f32> {
        self.thunk.first_baseline()
    }

    fn realize(self, _: (), arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.thunk.realize((self.layout)(), arena, viewport)
    }
}

pub struct ThunkBox<'a, Command>(arena::ArenaBox<'a, dyn DynThunk<'a, Command> + 'a>);

impl<'a, Command: 'a> ThunkBox<'a, Command> {
    pub fn new<T: Thunk<'a, Command> + 'a>(arena: &'a Arena, thunk: T) -> Self {
        // THE SIZING LAW: a laid widget KNOWS its size — content
        // measures content (a list has its rope, a text its shape);
        // answering the CEILING back is always a bug, and under the
        // native scrollers' infinite ceiling it turns into "nothing
        // scrolls" three layers away. Fail at the offender, by name.
        let size = thunk.size();
        assert!(
            size.width.is_finite() && size.height.is_finite(),
            "a laid widget sized itself to the ceiling: {} answered {:?}",
            std::any::type_name::<T>(),
            size,
        );
        let slot = arena.boxed(Slot(Some(thunk)));
        let raw: *mut Slot<T> = arena::ArenaBox::into_raw(slot);

        Self(unsafe { arena::ArenaBox::from_raw(raw as *mut (dyn DynThunk<'a, Command> + 'a)) })
    }
}

impl<'a, Command: 'a> ThunkBox<'a, Command> {
    pub fn size(&self) -> Size {
        self.0.size()
    }

    pub fn first_baseline(&self) -> Option<f32> {
        self.0.first_baseline()
    }
}

/// A boxed thunk has its layout bound already: it is a thunk for any
/// layout, and the layout it is handed at `realize` is dropped.
impl<'a, Command: 'a, L> Thunk<'a, Command, L> for ThunkBox<'a, Command> {
    fn size(&self) -> Size {
        self.0.size()
    }

    fn first_baseline(&self) -> Option<f32> {
        self.0.first_baseline()
    }

    fn realize(mut self, _layout: L, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.0.realize_dyn(arena, viewport)
    }

    fn bind(self, _layout: impl FnOnce() -> L + 'a, _arena: &'a Arena) -> ThunkBox<'a, Command> {
        self
    }
}

trait DynThunk<'a, Command> {
    fn size(&self) -> Size;
    fn first_baseline(&self) -> Option<f32>;
    fn realize_dyn(&mut self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command>;
}

struct Slot<T>(Option<T>);

impl<'a, Command: 'a, T: Thunk<'a, Command>> DynThunk<'a, Command> for Slot<T> {
    fn size(&self) -> Size {
        self.0.as_ref().expect("realized twice").size()
    }

    fn first_baseline(&self) -> Option<f32> {
        self.0.as_ref().expect("realized twice").first_baseline()
    }

    fn realize_dyn(&mut self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        self.0
            .take()
            .expect("realized twice")
            .realize((), arena, viewport)
    }
}

pub struct WidgetBox<'a, Command>(arena::ArenaBox<'a, dyn Widget<'a, Command> + 'a>);

impl<'a, Command: 'a> WidgetBox<'a, Command> {
    pub fn new<W: Widget<'a, Command> + 'a>(arena: &'a Arena, widget: W) -> Self {
        let boxed = arena.boxed(widget);
        let raw: *mut W = arena::ArenaBox::into_raw(boxed);

        Self(unsafe { arena::ArenaBox::from_raw(raw as *mut (dyn Widget<'a, Command> + 'a)) })
    }
}

impl<'a, Command: 'a> Widget<'a, Command> for WidgetBox<'a, Command> {
    fn size(&self) -> Size {
        self.0.size()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        self.0.handle_event(arena, event, viewport)
    }

    fn overlays(&mut self) -> Vec<overlay::Overlay<'a, Command>> {
        self.0.overlays()
    }

    fn layout_data<'w>(&'w mut self, target: focus::SeatKey) -> focus::LayoutData<'w, Command>
    where
        'a: 'w,
    {
        self.0.layout_data(target)
    }
}

pub struct Eager<W>(pub W);

pub fn eager<W>(widget: W) -> Eager<W> {
    Eager(widget)
}

impl<'a, Command: 'a, W: Widget<'a, Command>> Widget<'a, Command> for Eager<W> {
    fn size(&self) -> Size {
        self.0.size()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        self.0.handle_event(arena, event, viewport)
    }

    fn overlays(&mut self) -> Vec<overlay::Overlay<'a, Command>> {
        self.0.overlays()
    }

    fn layout_data<'w>(&'w mut self, target: focus::SeatKey) -> focus::LayoutData<'w, Command>
    where
        'a: 'w,
    {
        self.0.layout_data(target)
    }
}

impl<'a, Command: 'a, W: Widget<'a, Command> + 'a> Thunk<'a, Command> for Eager<W> {
    fn size(&self) -> Size {
        Widget::size(self)
    }

    fn realize(self, _: (), arena: &'a Arena, _viewport: Rect) -> WidgetBox<'a, Command> {
        WidgetBox::new(arena, self.0)
    }
}

pub trait Widget<'a, Command> {
    fn size(&self) -> Size;

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command>;

    fn overlays(&mut self) -> Vec<overlay::Overlay<'a, Command>> {
        Vec::new()
    }

    /// The LAYOUT-derived focus answers, folded up the realized tree
    /// with translate/clip like paint. The TARGET names the focused
    /// seat (harvested from the semantic walk); a widget answers by
    /// RECOGNIZING its own key — containers stay dumb folds, no
    /// second copy of the focus routing exists on this side.
    fn layout_data<'w>(&'w mut self, target: focus::SeatKey) -> focus::LayoutData<'w, Command>
    where
        'a: 'w,
        Command: 'a,
    {
        let _ = target;
        focus::LayoutData::default()
    }
}

#[cfg(test)]
mod tests;
