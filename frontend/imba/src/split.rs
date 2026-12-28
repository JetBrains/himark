// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::ui::UiCtx;
use crate::{
    arena::Arena,
    constraints::Constraints,
    container::{container, Container},
    event::{Event, EventResult},
    store::Store,
    View, Widget,
};
use gfx::{Pt, Rect, Size};

#[derive(Clone)]
pub struct SplitView<First, Second> {
    arrangement: Arrangement,

    sizing: Sizing,
    focused: Pane,
    first: First,
    second: Second,
}

/// How the split's STATE remembers the first pane's share. Most
/// splits want `Ratio` -- the proportion survives window resizes. A
/// dock-like split pins the first pane in pixels instead.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sizing {
    /// The first pane takes this fraction of the axis.
    Ratio(f32),

    /// The first pane takes this many pixels of the axis.
    FirstAbsolute(Pt),
}

impl Sizing {
    pub(crate) fn first_extent(self, axis: Pt) -> Pt {
        match self {
            Sizing::Ratio(ratio) => (axis * ratio).floor(),
            Sizing::FirstAbsolute(px) => px.clamp(Pt(0.0), axis).floor(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrangement {
    Row,

    Column,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    First,
    Second,
}

#[derive(Clone)]
pub enum SplitCommand<FirstCommand, SecondCommand> {
    First(FirstCommand),
    Second(SecondCommand),

    Focus(Pane, Option<Box<SplitCommand<FirstCommand, SecondCommand>>>),
}

impl<A: std::fmt::Display, B: std::fmt::Display> std::fmt::Display for SplitCommand<A, B> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SplitCommand::First(command) => command.fmt(out),
            SplitCommand::Second(command) => command.fmt(out),
            SplitCommand::Focus(..) => out.write_str("split focus"),
        }
    }
}

impl<First, Second> SplitView<First, Second> {
    pub fn new(arrangement: Arrangement, first: First, second: Second) -> Self {
        Self {
            arrangement,
            sizing: Sizing::Ratio(0.5),
            focused: Pane::First,
            first,
            second,
        }
    }

    pub fn row(first: First, second: Second) -> Self {
        Self::new(Arrangement::Row, first, second)
    }

    pub fn column(first: First, second: Second) -> Self {
        Self::new(Arrangement::Column, first, second)
    }

    pub fn with_ratio(mut self, ratio: f32) -> Self {
        self.sizing = Sizing::Ratio(ratio.clamp(0.0, 1.0));
        self
    }

    pub fn sizing(&self) -> Sizing {
        self.sizing
    }

    pub fn ratio(&self) -> f32 {
        match self.sizing {
            Sizing::Ratio(ratio) => ratio,
            Sizing::FirstAbsolute(_) => 0.5,
        }
    }

    pub fn arrangement(&self) -> Arrangement {
        self.arrangement
    }

    pub fn focused(&self) -> Pane {
        self.focused
    }

    pub fn focus(&mut self, pane: Pane) {
        self.focused = pane;
    }

    pub fn first(&self) -> &First {
        &self.first
    }

    pub fn first_mut(&mut self) -> &mut First {
        &mut self.first
    }

    pub fn second(&self) -> &Second {
        &self.second
    }

    pub fn second_mut(&mut self) -> &mut Second {
        &mut self.second
    }

    pub fn into_panes(self) -> (First, Second) {
        (self.first, self.second)
    }

    pub fn divider_rect(&self, size: Size) -> Rect {
        match self.arrangement {
            Arrangement::Row => {
                let first_width = self.sizing.first_extent(size.width);
                Rect::from_xywh(first_width, Pt(0.0), Pt(0.5), size.height)
            }
            Arrangement::Column => {
                let first_height = self.sizing.first_extent(size.height);
                Rect::from_xywh(Pt(0.0), first_height, size.width, Pt(0.5))
            }
        }
    }
}

impl<First, Second> View for SplitView<First, Second>
where
    First: View,
    Second: View,
    First::Command: Send + 'static,
    Second::Command: Send + 'static,
{
    type Command = SplitCommand<First::Command, Second::Command>;

    fn destroy(&mut self, store: &mut Store, fx: &mut crate::effect::Effects<'_, Self::Command>) {
        fx.scope(SplitCommand::First, |fx| self.first.destroy(store, fx));
        fx.scope(SplitCommand::Second, |fx| self.second.destroy(store, fx));
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            SplitCommand::First(command) => fx.scope(SplitCommand::First, |fx| {
                self.first.perform(store, ui, command, fx)
            }),
            SplitCommand::Second(command) => fx.scope(SplitCommand::Second, |fx| {
                self.second.perform(store, ui, command, fx)
            }),
            SplitCommand::Focus(pane, then) => {
                self.focused = pane;
                if let Some(command) = then {
                    self.perform(store, ui, *command, fx);
                }
            }
        }
    }

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> crate::focus::FocusData<'w, Self::Command> {
        match self.focused {
            Pane::First => self.first.focus_data(store, ui).map(SplitCommand::First),
            Pane::Second => self.second.focus_data(store, ui).map(SplitCommand::Second),
        }
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        use crate::layout::LayoutExt as _;
        SplitLayout {
            split: self,
            first: crate::layout::LayoutBox::new(
                arena,
                self.first
                    .display(arena, store, ui)
                    .map_layout(SplitCommand::First)
                    .focus_scope(self.focused == Pane::First),
            ),
            second: crate::layout::LayoutBox::new(
                arena,
                self.second
                    .display(arena, store, ui)
                    .map_layout(SplitCommand::Second)
                    .focus_scope(self.focused == Pane::Second),
            ),
        }
    }
}

/// The two panes, each laid tight to its side of the divider.
struct SplitLayout<'a, First, Second, FirstLayout, SecondLayout> {
    split: &'a SplitView<First, Second>,
    first: FirstLayout,
    second: SecondLayout,
}

impl<First, Second, FirstLayout, SecondLayout> crate::layout::LayoutValue
    for SplitLayout<'_, First, Second, FirstLayout, SecondLayout>
{
}

impl<'a, First, Second, FirstCommand: 'a, SecondCommand: 'a, FirstLayout, SecondLayout>
    crate::layout::Layout<'a, SplitCommand<FirstCommand, SecondCommand>>
    for SplitLayout<'a, First, Second, FirstLayout, SecondLayout>
where
    FirstLayout: crate::layout::Layout<'a, SplitCommand<FirstCommand, SecondCommand>> + 'a,
    SecondLayout: crate::layout::Layout<'a, SplitCommand<FirstCommand, SecondCommand>> + 'a,
{
    type Thunk = crate::ThunkBox<'a, SplitCommand<FirstCommand, SecondCommand>>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> crate::ThunkBox<'a, SplitCommand<FirstCommand, SecondCommand>> {
        let split = self.split;
        let size = constraints.max;
        let divider = split.divider_rect(size);
        let (first_size, second_origin) = match split.arrangement {
            Arrangement::Row => (
                Size::new(divider.left, size.height),
                (divider.left, Pt::ZERO),
            ),
            Arrangement::Column => (Size::new(size.width, divider.top), (Pt::ZERO, divider.top)),
        };
        let second_size = Size::new(size.width - second_origin.0, size.height - second_origin.1);
        let first_rect = Rect::from_xywh(Pt(0.0), Pt(0.0), first_size.width, first_size.height);
        let second_rect = Rect::from_xywh(
            second_origin.0,
            second_origin.1,
            second_size.width,
            second_size.height,
        );

        let mut panes = container(arena, size);
        panes.place(
            first_rect.left,
            first_rect.top,
            self.first.measure(arena, Constraints::tight(first_size)),
        );
        panes.place(
            second_rect.left,
            second_rect.top,
            self.second.measure(arena, Constraints::tight(second_size)),
        );

        crate::ThunkBox::new(
            arena,
            SplitWidget {
                panes,
                first_rect,
                second_rect,
                focused: split.focused,
            },
        )
    }
}

struct SplitWidget<'a, FirstCommand, SecondCommand> {
    panes: Container<'a, SplitCommand<FirstCommand, SecondCommand>>,
    first_rect: Rect,
    second_rect: Rect,
    focused: Pane,
}

impl<'a, FirstCommand: 'a, SecondCommand: 'a>
    crate::Thunk<'a, SplitCommand<FirstCommand, SecondCommand>>
    for SplitWidget<'a, FirstCommand, SecondCommand>
{
    fn size(&self) -> Size {
        self.panes.size()
    }

    fn realize(
        self,
        arena: &'a Arena,
        viewport: Rect,
    ) -> crate::WidgetBox<'a, SplitCommand<FirstCommand, SecondCommand>> {
        let SplitWidget {
            panes,
            first_rect,
            second_rect,
            focused,
        } = self;
        crate::WidgetBox::new(
            arena,
            RealizedSplit {
                panes: panes.realize_into(viewport),
                first_rect,
                second_rect,
                focused,
            },
        )
    }
}

struct RealizedSplit<'a, FirstCommand, SecondCommand> {
    panes: crate::container::RealizedContainer<'a, SplitCommand<FirstCommand, SecondCommand>>,
    first_rect: Rect,
    second_rect: Rect,
    focused: Pane,
}

impl<'a, FirstCommand: 'a, SecondCommand: 'a> Widget<'a, SplitCommand<FirstCommand, SecondCommand>>
    for RealizedSplit<'a, FirstCommand, SecondCommand>
{
    fn size(&self) -> Size {
        Widget::size(&self.panes)
    }

    fn overlays(
        &mut self,
    ) -> Vec<crate::overlay::Overlay<'a, SplitCommand<FirstCommand, SecondCommand>>> {
        self.panes.overlays()
    }

    fn layout_data<'w>(
        &'w mut self,
        target: crate::focus::SeatKey,
    ) -> crate::focus::LayoutData<'w, SplitCommand<FirstCommand, SecondCommand>>
    where
        'a: 'w,
    {
        self.panes.layout_data(target)
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<SplitCommand<FirstCommand, SecondCommand>> {
        match event {
            Event::Paint { .. }
            | Event::Scroll { .. }
            | Event::AnimationClock { .. }
            | Event::ThemeChanged => self.panes.handle_event(arena, event, viewport),
            Event::MouseDown { point, .. } => {
                let target = if self.first_rect.contains(*point) {
                    Some(Pane::First)
                } else if self.second_rect.contains(*point) {
                    Some(Pane::Second)
                } else {
                    None
                };

                let result = self.panes.handle_event(arena, event, viewport);
                match (result, target) {
                    (result, None) => result,

                    (EventResult::Handled(mut handled), Some(pane))
                        if !handled.commands.is_empty() =>
                    {
                        EventResult::command(SplitCommand::Focus(
                            pane,
                            Some(Box::new(handled.commands.remove(0))),
                        ))
                    }
                    (_, Some(pane)) => EventResult::command(SplitCommand::Focus(pane, None)),
                }
            }
            _ => {
                let index = match self.focused {
                    Pane::First => 0,
                    Pane::Second => 1,
                };
                self.panes.route_to(index, arena, event, viewport)
            }
        }
    }
}
