// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::{
    arena::Arena,
    constraints::Constraints,
    container::container,
    event::{Event, EventResult, MouseButton},
    lazy::lazy,
    list::{ListCommand, ListView},
    scroll::{ScrollCommand, ScrollView},
    split::{Pane, SplitCommand, SplitView},
    store::Store,
    thunk_ext::ThunkExt,
    Thunk, View, Widget,
};
use gfx::{Point, Pt, Rect, Size};
use std::cell::{Cell, RefCell};

/// The grid of a paint that checks no pixels: one pixel per point, at the origin.
fn unit_grid() -> gfx::Grid {
    gfx::Grid {
        density: gfx::Density(1.0),
        origin: Point::new(Pt::ZERO, Pt::ZERO),
    }
}

fn perform_into<V: View>(
    view: &mut V,
    store: &mut Store,
    ui: &crate::ui::UiCtx,
    command: V::Command,
) where
    V::Command: Send + 'static,
{
    let mut batch = crate::effect::Batch::new();
    view.perform(store, ui, command, &mut batch.effects());
}

#[derive(Debug, PartialEq)]
enum Command {
    Hit(&'static str, Point),

    Probe(&'static str, bool),
    Fallback,
    Viewport { top: Pt, bottom: Pt },
}

struct HitBox {
    name: &'static str,
    size: Size,
}

impl HitBox {
    fn new(name: &'static str, width: Pt, height: Pt) -> Self {
        Self {
            name,
            size: Size::new(width, height),
        }
    }
}

impl Widget<'_, Command> for HitBox {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::MouseDown {
                mods: _,
                point,
                button: MouseButton::Left,
                ..
            } => EventResult::command(Command::Hit(self.name, *point)),
            Event::HitTest { point, miss, .. } => {
                let inside = !miss && Rect::from_size(self.size).contains(*point);
                EventResult::command(Command::Probe(self.name, inside))
            }
            _ => EventResult::Ignored,
        }
    }
}

#[test]
fn container_routes_mouse_to_topmost_child_in_local_coordinates() {
    let arena = Arena::default();
    let mut widget = container(&arena, Size::new(Pt(100.0), Pt(100.0)));
    widget.place(
        Pt(0.0),
        Pt(0.0),
        crate::eager(HitBox::new("bottom", Pt(80.0), Pt(80.0))),
    );
    widget.place(
        Pt(10.0),
        Pt(12.0),
        crate::eager(HitBox::new("top", Pt(40.0), Pt(40.0))),
    );
    let widget = widget
        .event(|_, _, _| EventResult::command(Command::Fallback))
        .realize(&arena, root_viewport());

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(18.0), Pt(22.0)),
        button: MouseButton::Left,
        count: 1,
    };

    let result = widget.handle_event(&arena, &event, root_viewport());

    assert_eq!(
        result_command(result),
        Command::Hit("top", Point::new(Pt(8.0), Pt(10.0)))
    );
    assert_event_point(event, Point::new(Pt(18.0), Pt(22.0)));
}

#[test]
fn container_falls_back_when_no_child_handles_event() {
    let arena = Arena::default();
    let mut widget = container(&arena, Size::new(Pt(100.0), Pt(100.0)));
    widget.place(
        Pt(10.0),
        Pt(10.0),
        crate::eager(HitBox::new("child", Pt(20.0), Pt(20.0))),
    );
    let widget = widget
        .event(|_, _, _| EventResult::command(Command::Fallback))
        .realize(&arena, root_viewport());

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(90.0), Pt(90.0)),
        button: MouseButton::Left,
        count: 1,
    };

    assert_eq!(
        result_command(widget.handle_event(&arena, &event, root_viewport())),
        Command::Fallback
    );
    assert_event_point(event, Point::new(Pt(90.0), Pt(90.0)));
}

#[test]
fn hit_test_hits_the_topmost_child_and_misses_the_covered_one() {
    let arena = Arena::default();
    let mut widget = container(&arena, Size::new(Pt(100.0), Pt(100.0)));
    widget.place(
        Pt(0.0),
        Pt(0.0),
        crate::eager(HitBox::new("bottom", Pt(80.0), Pt(80.0))),
    );
    widget.place(
        Pt(10.0),
        Pt(12.0),
        crate::eager(HitBox::new("top", Pt(40.0), Pt(40.0))),
    );
    let widget = widget.realize(&arena, root_viewport());

    // Topmost first — the DISPATCH is the probe: the top child's
    // answer claims the pointer, so the covered one hears the miss.
    let result = widget.handle_event(
        &arena,
        &Event::HitTest {
            point: Point::new(Pt(18.0), Pt(22.0)),
            miss: false,
            mods: Default::default(),
        },
        root_viewport(),
    );
    assert_eq!(
        result_commands(result),
        vec![Command::Probe("top", true), Command::Probe("bottom", false)]
    );

    let result = widget.handle_event(
        &arena,
        &Event::HitTest {
            point: Point::new(Pt(18.0), Pt(22.0)),
            miss: true,
            mods: Default::default(),
        },
        root_viewport(),
    );
    assert_eq!(
        result_commands(result),
        vec![
            Command::Probe("top", false),
            Command::Probe("bottom", false)
        ]
    );

    let result = widget.handle_event(
        &arena,
        &Event::HitTest {
            point: Point::new(Pt(95.0), Pt(95.0)),
            miss: false,
            mods: Default::default(),
        },
        root_viewport(),
    );
    assert_eq!(
        result_commands(result),
        vec![
            Command::Probe("top", false),
            Command::Probe("bottom", false)
        ]
    );
}

fn result_commands(result: EventResult<Command>) -> Vec<Command> {
    let commands = result.into_commands();
    assert!(!commands.is_empty(), "expected commands");
    commands
}

#[derive(Clone, Debug, PartialEq)]
enum ContentCommand {
    Click(Point),
}

impl std::fmt::Display for ContentCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{self:?}")
    }
}

struct FixedContent {
    size: Size,
}

struct FixedWidget {
    size: Size,
}

impl View for FixedContent {
    type Command = ContentCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &crate::ui::UiCtx,
        _command: Self::Command,
        _fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        _store: &'a Store,
        _ui: &'a crate::ui::UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        crate::layout::fixed(crate::eager(FixedWidget { size: self.size }))
    }
}

impl Widget<'_, ContentCommand> for FixedWidget {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<ContentCommand> {
        match event {
            Event::MouseDown {
                mods: _,
                point,
                button: MouseButton::Left,
                ..
            } => EventResult::command(ContentCommand::Click(*point)),
            _ => EventResult::Ignored,
        }
    }
}

#[test]
fn scroll_view_clamps_wheel_commands_to_content_bounds() {
    let view = ScrollView::new(FixedContent {
        size: Size::new(Pt(100.0), Pt(500.0)),
    });
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(120.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(120.0)));

    let gesture = crate::event::ScrollGesture::default();

    let event = Event::Scroll {
        delta_x: Pt(0.0),
        point: Point::new(Pt(50.0), Pt(60.0)),
        delta_y: Pt(1000.0),
        gesture: &gesture,
    };

    match widget
        .handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(120.0)))
        .into_command()
    {
        Some(ScrollCommand::SetScrollY(scroll_y)) => {
            assert_eq!(scroll_y, Pt(380.0));
        }
        _ => panic!("scroll should produce a clamped SetScrollY command"),
    }
}

#[test]
fn a_partially_scrolled_painter_keeps_its_true_box() {
    use std::cell::Cell;
    let seen: std::rc::Rc<Cell<Option<Rect>>> = std::rc::Rc::default();
    let arena = Arena::default();
    let thunk = crate::leaf::leaf::<u32>(Pt(100.0), Pt(40.0)).paint_instead({
        let seen = std::rc::Rc::clone(&seen);
        move |_arena, _canvas, _grid, rect| seen.set(Some(rect))
    });
    let widget =
        crate::ThunkBox::new(&arena, thunk).realize(&arena, Rect::from_wh(Pt(100.0), Pt(40.0)));
    let mut surface = gfx_raster::raster_tuple((100, 40)).expect("surface");

    let band = Rect::from_ltrb(Pt(0.0), Pt(25.0), Pt(100.0), Pt(40.0));
    let _ = widget.handle_event(
        &arena,
        &Event::Paint {
            grid: unit_grid(),
            canvas: &surface.canvas(),
            focused: true,
        },
        band,
    );
    assert_eq!(
        seen.get(),
        Some(Rect::from_wh(Pt(100.0), Pt(40.0))),
        "the painter's rect is the widget box, whatever the band"
    );
}

struct PanContent {
    surface: crate::event::ScrollSurfaceId,
}
struct PanWidget {
    surface: crate::event::ScrollSurfaceId,
    height: Pt,
}
impl View for PanContent {
    type Command = Pt;
    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &crate::ui::UiCtx,
        _command: Pt,
        _fx: &mut crate::effect::Effects<'_, Pt>,
    ) {
    }
    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        _store: &'a Store,
        _ui: &'a crate::ui::UiCtx,
    ) -> impl crate::layout::Layout<'a, Pt> + crate::layout::LayoutValue + 'a {
        crate::layout::fixed({
            crate::eager(PanWidget {
                surface: self.surface,
                height: Pt(500.0),
            })
        })
    }
}
impl Widget<'_, Pt> for PanWidget {
    fn size(&self) -> Size {
        Size::new(Pt(100.0), self.height)
    }
    fn handle_event(&self, _arena: &Arena, event: &Event<'_>, _viewport: Rect) -> EventResult<Pt> {
        match event {
            Event::Scroll {
                delta_x,
                delta_y,
                gesture,
                ..
            } => {
                if gesture.owned_by(self.surface) {
                    return EventResult::command(*delta_x);
                }
                if gesture.owned_by_other(self.surface) || delta_x.abs() <= delta_y.abs() {
                    return EventResult::Ignored;
                }
                let _ = gesture.claims(self.surface);
                EventResult::command(*delta_x)
            }
            _ => EventResult::Ignored,
        }
    }
}

fn scrolled(
    view: &ScrollView<PanContent>,
    gesture: &crate::event::ScrollGesture,
    delta_x: Pt,
    delta_y: Pt,
) -> EventResult<ScrollCommand<Pt>> {
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(120.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(120.0)));
    let event = Event::Scroll {
        point: Point::new(Pt(50.0), Pt(60.0)),
        delta_x,
        delta_y,
        gesture,
    };
    widget.handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(120.0)))
}

#[test]
fn an_exhausted_owner_eats_the_gesture() {
    let mut view = ScrollView::new(PanContent {
        surface: crate::event::ScrollSurfaceId::mint(),
    });
    let gesture = crate::event::ScrollGesture::default();
    match scrolled(&view, &gesture, Pt(0.0), Pt(1000.0)).into_command() {
        Some(ScrollCommand::SetScrollY(y)) => assert_eq!(y, Pt(380.0)),
        _ => panic!("the view claims and scrolls"),
    }
    view.set_scroll_y(Pt(380.0));

    match scrolled(&view, &gesture, Pt(0.0), Pt(100.0)).into_handled() {
        Some(handled_) if handled_.commands.is_empty() => {}
        _ => panic!("an exhausted owner eats, never hands off"),
    }

    let fresh = crate::event::ScrollGesture::default();
    match scrolled(&view, &fresh, Pt(0.0), Pt(100.0)).into_handled() {
        Some(handled_) if handled_.commands.is_empty() => {}
        _ => panic!("re-captured and eaten"),
    }
}

#[test]
fn a_claiming_content_owns_the_whole_gesture() {
    let view = ScrollView::new(PanContent {
        surface: crate::event::ScrollSurfaceId::mint(),
    });
    let gesture = crate::event::ScrollGesture::default();
    match scrolled(&view, &gesture, Pt(24.0), Pt(4.0)).into_command() {
        Some(ScrollCommand::Content(delta)) => assert_eq!(delta, Pt(24.0)),
        _ => panic!("the x-dominant start belongs to the pan content"),
    }

    match scrolled(&view, &gesture, Pt(2.0), Pt(60.0)).into_command() {
        Some(ScrollCommand::Content(_)) => {}
        _ => panic!("the owner keeps the gesture"),
    }

    let fresh = crate::event::ScrollGesture::default();
    match scrolled(&view, &fresh, Pt(0.0), Pt(40.0)).into_command() {
        Some(ScrollCommand::SetScrollY(y)) => assert_eq!(y, Pt(40.0)),
        _ => panic!("a declined gesture is the view's"),
    }
}

#[test]
fn a_fitted_view_never_claims() {
    struct Short;
    impl View for Short {
        type Command = Pt;
        fn perform(
            &mut self,
            _store: &mut Store,
            _ui: &crate::ui::UiCtx,
            _command: Pt,
            _fx: &mut crate::effect::Effects<'_, Pt>,
        ) {
        }
        fn display<'a>(
            &'a self,
            _arena: &'a Arena,
            _store: &'a Store,
            _ui: &'a crate::ui::UiCtx,
        ) -> impl crate::layout::Layout<'a, Pt> + crate::layout::LayoutValue + 'a {
            crate::layout::fixed(crate::leaf::leaf(Pt(100.0), Pt(50.0)))
        }
    }
    let view = ScrollView::new(Short);
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(120.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(120.0)));
    let gesture = crate::event::ScrollGesture::default();
    let event = Event::Scroll {
        point: Point::new(Pt(50.0), Pt(60.0)),
        delta_x: Pt(0.0),
        delta_y: Pt(40.0),
        gesture: &gesture,
    };
    match widget.handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(120.0))) {
        EventResult::Ignored => {}
        _ => panic!("nothing to scroll, nothing claimed"),
    }
    assert!(
        !gesture.owned_by_other(crate::event::ScrollSurfaceId::mint()),
        "the gesture stays unowned for an ancestor to claim"
    );
}

#[test]
fn scroll_view_translates_mouse_coordinates_into_scrolled_content_space() {
    let mut view = ScrollView::new(FixedContent {
        size: Size::new(Pt(100.0), Pt(500.0)),
    });
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    perform_into(
        &mut view,
        &mut store,
        &ui,
        ScrollCommand::SetScrollY(Pt(75.0)),
    );
    let arena = Arena::default();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(120.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(120.0)));

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(20.0), Pt(10.0)),
        button: MouseButton::Left,
        count: 1,
    };

    match widget
        .handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(120.0)))
        .into_command()
    {
        Some(ScrollCommand::Content(ContentCommand::Click(point))) => {
            assert_eq!(point, Point::new(Pt(20.0), Pt(85.0)));
        }
        _ => panic!("mouse down should be delivered to content"),
    }
    assert_event_point(event, Point::new(Pt(20.0), Pt(10.0)));
}

#[test]
fn paint_modifiers_control_paint_order() {
    let arena = Arena::default();
    let log = RefCell::new(Vec::new());
    let mut surface = gfx_raster::raster_tuple((8, 8)).expect("raster surface");
    let event = Event::Paint {
        grid: unit_grid(),
        focused: true,
        canvas: &surface.canvas(),
    };
    let widget = crate::eager(PaintTrace { log: &log })
        .paint_below(|_, _, _, _| log.borrow_mut().push("below"))
        .paint_above(|_, _, _, _| log.borrow_mut().push("above"))
        .realize(&arena, Rect::from_wh(Pt(8.0), Pt(8.0)));

    widget.handle_event(&arena, &event, Rect::from_wh(Pt(8.0), Pt(8.0)));

    assert_eq!(log.borrow().as_slice(), ["below", "inner", "above"]);
}

#[test]
fn paint_instead_replaces_inner_paint() {
    let arena = Arena::default();
    let log = RefCell::new(Vec::new());
    let mut surface = gfx_raster::raster_tuple((8, 8)).expect("raster surface");
    let event = Event::Paint {
        grid: unit_grid(),
        focused: true,
        canvas: &surface.canvas(),
    };
    let widget = crate::eager(PaintTrace { log: &log })
        .paint_instead(|_, _, _, _| {
            log.borrow_mut().push("instead");
        })
        .realize(&arena, Rect::from_wh(Pt(8.0), Pt(8.0)));

    widget.handle_event(&arena, &event, Rect::from_wh(Pt(8.0), Pt(8.0)));

    assert_eq!(log.borrow().as_slice(), ["instead"]);
}

#[test]
fn lazy_defers_layout_until_event_viewport_is_known() {
    let arena = Arena::default();
    let layout_calls = Cell::new(0);
    let widget = lazy(Size::new(Pt(40.0), Pt(80.0)), |viewport| {
        layout_calls.set(layout_calls.get() + 1);
        crate::eager(ViewportTrace { viewport })
    });

    assert_eq!(widget.size(), Size::new(Pt(40.0), Pt(80.0)));
    assert_eq!(layout_calls.get(), 0);

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(3.0), Pt(4.0)),
        button: MouseButton::Left,
        count: 1,
    };

    let widget = widget.realize(
        &arena,
        Rect::from_xywh(Pt(0.0), Pt(17.0), Pt(40.0), Pt(25.0)),
    );
    assert_eq!(layout_calls.get(), 1);
    let result = widget.handle_event(
        &arena,
        &event,
        Rect::from_xywh(Pt(0.0), Pt(17.0), Pt(40.0), Pt(25.0)),
    );

    assert_eq!(layout_calls.get(), 1);
    assert_eq!(
        result_command(result),
        Command::Viewport {
            top: Pt(17.0),
            bottom: Pt(42.0),
        }
    );
}

struct PaintTrace<'a> {
    log: &'a RefCell<Vec<&'static str>>,
}

impl Widget<'_, ()> for PaintTrace<'_> {
    fn size(&self) -> Size {
        Size::new(Pt(8.0), Pt(8.0))
    }

    fn handle_event(&self, _arena: &Arena, event: &Event<'_>, _viewport: Rect) -> EventResult<()> {
        match event {
            Event::Paint { .. } => {
                self.log.borrow_mut().push("inner");
                EventResult::handled()
            }
            _ => EventResult::Ignored,
        }
    }
}

struct ViewportTrace {
    viewport: Rect,
}

impl Widget<'_, Command> for ViewportTrace {
    fn size(&self) -> Size {
        self.viewport.size()
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::MouseDown { .. } => EventResult::command(Command::Viewport {
                top: self.viewport.top,
                bottom: self.viewport.bottom,
            }),
            _ => EventResult::Ignored,
        }
    }
}

fn result_command(result: EventResult<Command>) -> Command {
    let mut commands = result.into_commands();
    assert_eq!(commands.len(), 1, "expected exactly one command");
    commands.remove(0)
}

fn assert_event_point(event: Event<'_>, expected: Point) {
    match event {
        Event::MouseDown { point, .. } => assert_eq!(point, expected),
        _ => panic!("expected mouse event"),
    }
}

fn root_viewport() -> Rect {
    Rect::from_wh(Pt(100.0), Pt(100.0))
}

#[test]
fn boxed_dyn_view_routes_commands_back_to_the_typed_view() {
    use crate::{dyn_view::DynView, leaf::leaf};
    use std::rc::Rc;

    #[derive(Clone)]
    struct Counter {
        count: Rc<Cell<u32>>,
    }

    #[derive(Clone, Debug)]
    enum CounterCommand {
        Add(u32),
    }

    impl std::fmt::Display for CounterCommand {
        fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(out, "{self:?}")
        }
    }

    impl View for Counter {
        type Command = CounterCommand;

        fn perform(
            &mut self,
            _store: &mut Store,
            _ui: &crate::ui::UiCtx,
            command: Self::Command,
            _fx: &mut crate::effect::Effects<'_, Self::Command>,
        ) {
            match command {
                CounterCommand::Add(amount) => self.count.set(self.count.get() + amount),
            }
        }

        fn display<'a>(
            &'a self,
            _arena: &'a Arena,
            _store: &'a Store,
            _ui: &'a crate::ui::UiCtx,
        ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a
        {
            crate::layout::fixed({
                leaf(Pt(10.0), Pt(10.0)).event(|_, event, _| match event {
                    Event::MouseDown { .. } => EventResult::command(CounterCommand::Add(2)),
                    _ => EventResult::Ignored,
                })
            })
        }
    }

    let count = Rc::new(Cell::new(0));
    let mut view: Box<dyn DynView> = Box::new(Counter {
        count: Rc::clone(&count),
    });

    let arena = Arena::default();
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let command = {
        let widget = crate::layout::Layout::layout(
            view.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(10.0), Pt(10.0))),
        )
        .realize(&arena, Rect::from_wh(Pt(10.0), Pt(10.0)));
        let event = Event::MouseDown {
            mods: Default::default(),
            point: Point::new(Pt(5.0), Pt(5.0)),
            button: MouseButton::Left,
            count: 1,
        };
        match widget
            .handle_event(&arena, &event, Rect::from_wh(Pt(10.0), Pt(10.0)))
            .into_command()
        {
            Some(command) => command,
            _ => panic!("expected a command"),
        }
    };

    perform_into(&mut view, &mut store, &ui, command);

    assert_eq!(count.get(), 2);
}

#[test]
fn split_view_routes_clicks_to_the_pane_under_the_point() {
    let view = SplitView::row(
        FixedContent {
            size: Size::new(Pt(100.0), Pt(100.0)),
        },
        FixedContent {
            size: Size::new(Pt(100.0), Pt(100.0)),
        },
    );
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(200.0), Pt(100.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(200.0), Pt(100.0)));

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(30.0), Pt(40.0)),
        button: MouseButton::Left,
        count: 1,
    };
    match widget
        .handle_event(&arena, &event, Rect::from_wh(Pt(200.0), Pt(100.0)))
        .into_command()
    {
        Some(SplitCommand::Focus(Pane::First, Some(command))) => match *command {
            SplitCommand::First(ContentCommand::Click(point)) => {
                assert_eq!(point, Point::new(Pt(30.0), Pt(40.0)));
            }
            _ => panic!("the click's command should target the first pane"),
        },
        _ => panic!("a click left of the divider should reach the first pane"),
    }

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(130.0), Pt(40.0)),
        button: MouseButton::Left,
        count: 1,
    };
    match widget
        .handle_event(&arena, &event, Rect::from_wh(Pt(200.0), Pt(100.0)))
        .into_command()
    {
        Some(SplitCommand::Focus(Pane::Second, Some(command))) => match *command {
            SplitCommand::Second(ContentCommand::Click(point)) => {
                assert_eq!(
                    point,
                    Point::new(Pt(30.0), Pt(40.0)),
                    "the second pane sees local coordinates"
                );
            }
            _ => panic!("the click's command should target the second pane"),
        },
        _ => panic!("a click right of the divider should reach the second pane"),
    }
}

#[test]
fn split_view_divides_the_main_axis_by_ratio() {
    let view = SplitView::column(
        FixedContent {
            size: Size::new(Pt(100.0), Pt(100.0)),
        },
        FixedContent {
            size: Size::new(Pt(100.0), Pt(100.0)),
        },
    )
    .with_ratio(0.25);
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(200.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(200.0)));

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(10.0), Pt(49.0)),
        button: MouseButton::Left,
        count: 1,
    };
    assert!(matches!(
        widget
            .handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(200.0)))
            .into_command(),
        Some(SplitCommand::Focus(Pane::First, Some(_)))
    ));

    let event = Event::MouseDown {
        mods: Default::default(),
        point: Point::new(Pt(10.0), Pt(51.0)),
        button: MouseButton::Left,
        count: 1,
    };
    match widget
        .handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(200.0)))
        .into_command()
    {
        Some(SplitCommand::Focus(Pane::Second, Some(command))) => match *command {
            SplitCommand::Second(ContentCommand::Click(point)) => {
                assert_eq!(point, Point::new(Pt(10.0), Pt(1.0)));
            }
            _ => panic!("the click's command should target the second pane"),
        },
        _ => panic!("a click below the divider should reach the second pane"),
    }
}

#[test]
fn split_view_perform_routes_to_the_addressed_pane() {
    let mut view = SplitView::row(
        ScrollView::new(FixedContent {
            size: Size::new(Pt(100.0), Pt(500.0)),
        }),
        ScrollView::new(FixedContent {
            size: Size::new(Pt(100.0), Pt(500.0)),
        }),
    );
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();

    perform_into(
        &mut view,
        &mut store,
        &ui,
        SplitCommand::Second(ScrollCommand::SetScrollY(Pt(75.0))),
    );

    assert_eq!(view.first().scroll_y(), Pt(0.0));
    assert_eq!(view.second().scroll_y(), Pt(75.0));
}

#[test]
fn split_view_scrolls_the_pane_under_the_pointer_and_keys_follow_focus() {
    let mut view = SplitView::row(
        ScrollView::new(FixedContent {
            size: Size::new(Pt(100.0), Pt(500.0)),
        }),
        ScrollView::new(FixedContent {
            size: Size::new(Pt(100.0), Pt(500.0)),
        }),
    );
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let arena = Arena::default();

    {
        let widget = crate::layout::Layout::layout(
            view.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(200.0), Pt(120.0))),
        )
        .realize(&arena, Rect::from_wh(Pt(200.0), Pt(120.0)));
        let gesture = crate::event::ScrollGesture::default();
        let event = Event::Scroll {
            delta_x: Pt(0.0),
            point: Point::new(Pt(150.0), Pt(60.0)),
            delta_y: Pt(50.0),
            gesture: &gesture,
        };
        assert!(matches!(
            widget
                .handle_event(&arena, &event, Rect::from_wh(Pt(200.0), Pt(120.0)))
                .into_command(),
            Some(SplitCommand::Second(ScrollCommand::SetScrollY(_)))
        ));
    }

    assert_eq!(view.focused(), Pane::First);

    let command = {
        let widget = crate::layout::Layout::layout(
            view.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(200.0), Pt(120.0))),
        )
        .realize(&arena, Rect::from_wh(Pt(200.0), Pt(120.0)));
        let event = Event::MouseDown {
            mods: Default::default(),
            point: Point::new(Pt(150.0), Pt(60.0)),
            button: MouseButton::Left,
            count: 1,
        };
        match widget
            .handle_event(&arena, &event, Rect::from_wh(Pt(200.0), Pt(120.0)))
            .into_command()
        {
            Some(command) => command,
            _ => panic!("the click should produce a command"),
        }
    };
    assert!(matches!(
        command,
        SplitCommand::Focus(Pane::Second, Some(_))
    ));
    perform_into(&mut view, &mut store, &ui, command);
    assert_eq!(view.focused(), Pane::Second);

    {
        let widget = crate::layout::Layout::layout(
            view.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(200.0), Pt(120.0))),
        )
        .realize(&arena, Rect::from_wh(Pt(200.0), Pt(120.0)));
        let event = Event::TextInput { text: "x" };
        assert!(matches!(
            widget.handle_event(&arena, &event, Rect::from_wh(Pt(200.0), Pt(120.0))),
            EventResult::Ignored
        ));
    }
}

#[derive(Clone, Debug, PartialEq)]
enum RowCommand {
    Click(Point),
    Text(&'static str),
}

impl std::fmt::Display for RowCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{self:?}")
    }
}

#[derive(Clone)]
struct Row {
    height: Pt,
}

struct RowWidget {
    height: Pt,
}

impl View for Row {
    type Command = RowCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &crate::ui::UiCtx,
        _command: Self::Command,
        _fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        _store: &'a Store,
        _ui: &'a crate::ui::UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        crate::layout::fixed(crate::eager(RowWidget {
            height: self.height,
        }))
    }

    fn focus_data<'w>(
        &'w self,
        _store: &'w Store,
        _ui: &'w crate::ui::UiCtx,
    ) -> crate::focus::FocusData<'w, Self::Command> {
        crate::focus::FocusData::of_commands(vec![crate::PresentableCommand::new(
            "row.poke",
            "Poke Row",
            RowCommand::Text("poked"),
        )])
    }
}

impl Widget<'_, RowCommand> for RowWidget {
    fn size(&self) -> Size {
        Size::new(Pt(100.0), self.height)
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<RowCommand> {
        match event {
            Event::MouseDown {
                mods: _,
                point,
                button: MouseButton::Left,
                ..
            } => EventResult::command(RowCommand::Click(*point)),
            Event::TextInput { .. } => EventResult::command(RowCommand::Text("typed")),
            _ => EventResult::Ignored,
        }
    }
}

fn row_list() -> ListView<Row> {
    ListView::from_rope(crate::list::measured([
        (Row { height: Pt(10.0) }, Pt(10.0)),
        (Row { height: Pt(20.0) }, Pt(20.0)),
        (Row { height: Pt(30.0) }, Pt(30.0)),
    ]))
}

#[test]
fn an_absurd_row_height_cannot_wrap_the_lists_offsets() {
    // The Fill-under-unbounded class: a row measuring Pt::MAX
    // saturates the u32 row metric, and summing two such rows WRAPS
    // the cumulative offsets in release (debug: add-overflow panic)
    // — every later row painting on top of the others. The list's
    // measure clamps instead.
    let list: ListView<Row> = ListView::from_rope(crate::list::measured([
        (Row { height: Pt(10.0) }, Pt(10.0)),
        (Row { height: Pt(20.0) }, Pt::MAX),
        (Row { height: Pt(30.0) }, Pt(30.0)),
        (Row { height: Pt(40.0) }, Pt::INFINITY),
    ]));
    let total = list.total_height();
    assert!(
        total.is_finite() && (Pt(1_000_040.0)..=Pt(1_000_100.0)).contains(&total),
        "both absurd rows clamp, the real rows still count: {total}"
    );
}

#[test]
fn list_stacks_rows_and_a_click_focuses_the_hit_row() {
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let arena = Arena::default();
    let mut list = row_list();

    let command = {
        let widget = crate::layout::Layout::layout(
            list.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
        )
        .realize(&arena, root_viewport());
        assert_eq!(
            widget.size(),
            Size::new(Pt(100.0), Pt(60.0)),
            "heights stack"
        );

        let event = Event::MouseDown {
            mods: Default::default(),
            point: Point::new(Pt(50.0), Pt(15.0)),
            button: MouseButton::Left,
            count: 1,
        };
        match widget
            .handle_event(&arena, &event, root_viewport())
            .into_command()
        {
            Some(command) => command,
            _ => panic!("the click should produce a command"),
        }
    };

    let ListCommand::Focus(1, Some(inner)) = command else {
        panic!("expected Focus(1, Some(click))");
    };
    let ListCommand::Child(1, RowCommand::Click(point)) = *inner else {
        panic!("expected the click routed to row 1");
    };
    assert_eq!(point, Point::new(Pt(50.0), Pt(5.0)));

    perform_into(&mut list, &mut store, &ui, ListCommand::Focus(1, None));
    assert_eq!(list.focused(), Some(1));

    assert_eq!(list.index_at_y(Pt(5.0)), Some(0));
    assert_eq!(list.index_at_y(Pt(15.0)), Some(1));
    assert_eq!(list.index_at_y(Pt(45.0)), Some(2));
    assert_eq!(list.total_height(), Pt(60.0));
}

#[test]
fn list_routes_position_less_events_to_the_focused_row() {
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let arena = Arena::default();
    let mut list = row_list();

    {
        let widget = crate::layout::Layout::layout(
            list.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
        )
        .realize(&arena, root_viewport());
        let event = Event::TextInput { text: "x" };
        assert!(matches!(
            widget.handle_event(&arena, &event, root_viewport()),
            EventResult::Ignored
        ));
    }

    perform_into(&mut list, &mut store, &ui, ListCommand::Focus(2, None));

    let widget = crate::layout::Layout::layout(
        list.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
    )
    .realize(&arena, root_viewport());
    let event = Event::TextInput { text: "x" };
    let result = widget.handle_event(&arena, &event, root_viewport());
    assert!(
        matches!(
            result.into_command(),
            Some(ListCommand::Child(2, RowCommand::Text("typed")))
        ),
        "text goes to the focused row, wrapped with its index"
    );
}

#[test]
fn list_drops_commands_addressed_to_missing_rows() {
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let mut list = row_list();
    let mut batch = crate::effect::Batch::new();
    list.perform(
        &mut store,
        &ui,
        ListCommand::Child(9, RowCommand::Text("stale")),
        &mut batch.effects(),
    );
    assert!(batch.is_empty(), "a stale index is dropped, not a panic");
}

struct WidthReporter {
    name: &'static str,
    granted: Pt,
    stored: Pt,
}

impl Widget<'_, Command> for WidthReporter {
    fn size(&self) -> Size {
        Size::new(self.stored, Pt(10.0))
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::Paint { .. } if (self.granted - self.stored).abs() > Pt(1.0) => {
                EventResult::command(Command::Hit(self.name, Point::new(self.granted, Pt(0.0))))
            }
            _ => EventResult::Ignored,
        }
    }
}

#[test]
fn paint_broadcasts_and_merges_every_mismatch() {
    let mut surface = gfx_raster::raster_tuple((100, 100)).expect("surface");
    let arena = Arena::default();
    let mut widget = container(&arena, Size::new(Pt(100.0), Pt(100.0)));
    widget.place(
        Pt(0.0),
        Pt(0.0),
        crate::eager(WidthReporter {
            name: "stale",
            granted: Pt(80.0),
            stored: Pt(50.0),
        }),
    );
    widget.place(
        Pt(0.0),
        Pt(20.0),
        crate::eager(WidthReporter {
            name: "settled",
            granted: Pt(80.0),
            stored: Pt(80.0),
        }),
    );
    widget.place(
        Pt(0.0),
        Pt(40.0),
        crate::eager(WidthReporter {
            name: "also stale",
            granted: Pt(80.0),
            stored: Pt(30.0),
        }),
    );

    let canvas = &surface.canvas();
    let result = widget.realize(&arena, root_viewport()).handle_event(
        &arena,
        &Event::Paint {
            grid: unit_grid(),
            canvas,
            focused: true,
        },
        root_viewport(),
    );
    let commands = result.into_commands();
    assert!(!commands.is_empty(), "both mismatches must be reported");
    assert_eq!(commands.len(), 2, "the settled child stays silent");
}

#[test]
fn list_paint_reconciles_stale_row_heights() {
    let mut surface = gfx_raster::raster_tuple((100, 60)).expect("surface");
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let arena = Arena::default();

    let mut list: ListView<Row> = ListView::from_rope(crate::list::measured([
        (Row { height: Pt(30.0) }, Pt(10.0)),
        (Row { height: Pt(20.0) }, Pt(20.0)),
    ]));

    let commands = {
        let widget = crate::layout::Layout::layout(
            list.display(&arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
        )
        .realize(&arena, root_viewport());
        let canvas = &surface.canvas();
        widget
            .handle_event(
                &arena,
                &Event::Paint {
                    grid: unit_grid(),
                    canvas,
                    focused: true,
                },
                root_viewport(),
            )
            .into_commands()
    };
    assert_eq!(commands.len(), 1, "only the stale row reports");
    for command in commands {
        perform_into(&mut list, &mut store, &ui, command);
    }
    assert_eq!(
        list.total_height(),
        Pt(50.0),
        "the fresh height is spliced in"
    );

    let widget = crate::layout::Layout::layout(
        list.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
    )
    .realize(&arena, root_viewport());
    let canvas = &surface.canvas();
    let quiet = widget
        .handle_event(
            &arena,
            &Event::Paint {
                grid: unit_grid(),
                canvas,
                focused: true,
            },
            root_viewport(),
        )
        .into_handled()
        .is_none_or(|handled| {
            handled.commands.is_empty() && handled.reveal.is_none() && handled.pointer.is_none()
        });
    assert!(quiet);
}

#[test]
fn list_scroll_benchmark() {
    use std::time::Duration;
    const ROWS: usize = 100_000;
    const ROW_HEIGHT: Pt = Pt(24.0);
    const VIEWPORT: Size = Size {
        width: Pt(400.0),
        height: Pt(900.0),
    };

    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let built_started = std::time::Instant::now();
    let mut view = ScrollView::new(ListView::from_rope(crate::list::measured(
        (0..ROWS).map(|_| (Row { height: ROW_HEIGHT }, ROW_HEIGHT)),
    )));
    let built = built_started.elapsed();

    let mut surface = gfx_raster::raster_tuple((400, 900)).expect("surface");
    let mut arena = Arena::default();
    let viewport = Rect::from_size(VIEWPORT);

    let mut frame = |view: &mut ScrollView<ListView<Row>>, delta: Pt| -> Duration {
        arena.reset();
        let arena = &arena;
        let started = std::time::Instant::now();

        let command = {
            let widget = crate::layout::Layout::layout(
                view.display(&arena, &store, &ui),
                &arena,
                Constraints::tight(VIEWPORT),
            )
            .realize(&arena, viewport);
            let gesture = crate::event::ScrollGesture::default();
            let event = Event::Scroll {
                delta_x: Pt(0.0),
                point: Point::new(Pt(200.0), Pt(450.0)),
                delta_y: delta,
                gesture: &gesture,
            };
            match widget.handle_event(&arena, &event, viewport).into_command() {
                Some(command) => Some(command),
                _ => None,
            }
        };
        if let Some(command) = command {
            perform_into(view, &mut store, &ui, command);
        }

        {
            let widget = crate::layout::Layout::layout(
                view.display(&arena, &store, &ui),
                &arena,
                Constraints::tight(VIEWPORT),
            )
            .realize(&arena, viewport);
            let canvas = &surface.canvas();
            let _ = widget.handle_event(
                &arena,
                &Event::Paint {
                    grid: unit_grid(),
                    canvas,
                    focused: true,
                },
                viewport,
            );
        }
        started.elapsed()
    };

    for _ in 0..50 {
        frame(&mut view, Pt(512.0));
    }
    let mut samples: Vec<Duration> = Vec::new();
    for _ in 0..2_000 {
        samples.push(frame(&mut view, Pt(512.0)));
    }
    samples.sort();
    let p50 = samples[samples.len() / 2].as_secs_f64() * 1000.0;
    let p95 = samples[samples.len() * 95 / 100].as_secs_f64() * 1000.0;
    let max = samples[samples.len() - 1].as_secs_f64() * 1000.0;
    eprintln!(
        "[bench] list scroll: rows={ROWS} build={:.3}ms frame p50={p50:.4}ms p95={p95:.4}ms max={max:.4}ms",
        built.as_secs_f64() * 1000.0,
    );
    crate::perf::record("list-scroll", "build_ms", built.as_secs_f64() * 1000.0);
    crate::perf::record("list-scroll", "frame_p50_ms", p50);
    crate::perf::record("list-scroll", "frame_p95_ms", p95);
}

fn focus_commands_of<V: View>(
    view: &V,
    store: &Store,
    ui: &crate::ui::UiCtx,
) -> Vec<crate::PresentableCommand<V::Command>> {
    crate::focus::frame_commands(view, store, ui)
}

#[test]
fn commands_follow_focus_and_map_up_the_tree() {
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();

    let mut view = ScrollView::new(row_list());
    assert!(focus_commands_of(&view, &store, &ui).is_empty());

    perform_into(
        &mut view,
        &mut store,
        &ui,
        ScrollCommand::Content(ListCommand::Focus(1, None)),
    );
    let commands = focus_commands_of(&view, &store, &ui);
    assert_eq!(commands.len(), 1);
    let presented = &commands[0];
    assert_eq!(presented.id, "row.poke");
    assert_eq!(presented.name, "Poke Row");
    assert!(matches!(
        presented.command,
        ScrollCommand::Content(ListCommand::Child(1, RowCommand::Text("poked")))
    ));

    perform_into(
        &mut view,
        &mut store,
        &ui,
        ScrollCommand::Content(ListCommand::Focus(2, None)),
    );
    assert!(matches!(
        focus_commands_of(&view, &store, &ui)[0].command,
        ScrollCommand::Content(ListCommand::Child(2, _))
    ));
}

#[test]
fn split_and_dyn_views_carry_commands() {
    let mut store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let mut focused_list = row_list();
    perform_into(
        &mut focused_list,
        &mut store,
        &ui,
        ListCommand::Focus(0, None),
    );
    let mut view = SplitView::row(row_list(), focused_list);

    assert!(focus_commands_of(&view, &store, &ui).is_empty());

    perform_into(
        &mut view,
        &mut store,
        &ui,
        SplitCommand::Focus(Pane::Second, None),
    );
    let commands = focus_commands_of(&view, &store, &ui);
    assert_eq!(commands.len(), 1);
    assert!(matches!(
        commands[0].command,
        SplitCommand::Second(ListCommand::Child(0, RowCommand::Text("poked")))
    ));

    let erased: Box<dyn crate::dyn_view::DynView> = Box::new({
        let mut list = row_list();
        perform_into(&mut list, &mut store, &ui, ListCommand::Focus(1, None));
        list
    });
    let commands = focus_commands_of(&erased, &store, &ui);
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].id, "row.poke");
    assert!(commands[0]
        .command
        .clone()
        .downcast::<ListCommand<RowCommand>>()
        .is_some_and(|command| matches!(
            command,
            ListCommand::Child(1, RowCommand::Text("poked"))
        )));
}

mod list_tree {
    use super::*;
    use crate::list::ListSlice;

    fn slice(keys: &[u64]) -> ListSlice<Row, u64> {
        let mut slice = ListSlice::new();
        for key in keys {
            slice.push_keyed_sized(*key, Row { height: Pt(10.0) }, Pt(10.0));
        }
        slice
    }

    fn tree(roots: &[u64]) -> ListView<Row, u64> {
        ListView::from_slice(slice(roots))
    }

    fn expand(list: &mut ListView<Row, u64>, key: u64, children: &[u64]) {
        let range = list.row_range(&key).expect("node exists");
        let mut block = slice(&[key]);
        for child in children {
            block.push_keyed_sized(*child, Row { height: Pt(10.0) }, Pt(10.0));
        }
        block.cover(key, 0..children.len() + 1);
        list.splice_slice(range, block);
    }

    fn collapse(list: &mut ListView<Row, u64>, key: u64) {
        let range = list.row_range(&key).expect("node exists");
        list.splice_slice(range, slice(&[key]));
    }

    fn ranges(list: &ListView<Row, u64>, keys: &[u64]) -> Vec<Option<std::ops::Range<usize>>> {
        keys.iter().map(|key| list.row_range(key)).collect()
    }

    #[test]
    fn expand_and_collapse_keep_every_span_honest() {
        let mut list = tree(&[1, 2, 3]);
        assert_eq!(list.len(), 3);
        assert_eq!(
            ranges(&list, &[1, 2, 3]),
            vec![Some(0..1), Some(1..2), Some(2..3)]
        );

        expand(&mut list, 2, &[21, 22, 23]);
        assert_eq!(list.len(), 6);
        assert_eq!(
            ranges(&list, &[1, 2, 21, 22, 23, 3]),
            vec![
                Some(0..1),
                Some(1..5),
                Some(2..3),
                Some(3..4),
                Some(4..5),
                Some(5..6)
            ]
        );

        expand(&mut list, 22, &[221, 222]);
        assert_eq!(list.len(), 8);
        assert_eq!(
            ranges(&list, &[2, 22, 221, 222, 23, 3]),
            vec![
                Some(1..7),
                Some(3..6),
                Some(4..5),
                Some(5..6),
                Some(6..7),
                Some(7..8)
            ]
        );

        collapse(&mut list, 2);
        assert_eq!(list.len(), 3);
        assert_eq!(
            ranges(&list, &[1, 2, 3, 21, 22, 221]),
            vec![Some(0..1), Some(1..2), Some(2..3), None, None, None]
        );
    }

    #[test]
    fn a_nested_slice_lands_atomically() {
        let mut list = tree(&[1, 2]);

        let mut block = slice(&[1, 11, 111, 112, 12]);
        block.cover(11, 1..4);
        block.cover(1, 0..5);
        let range = list.row_range(&1).unwrap();
        list.splice_slice(range, block);
        assert_eq!(list.len(), 6);
        assert_eq!(list.row_range(&1), Some(0..5));
        assert_eq!(list.row_range(&11), Some(1..4));
        assert_eq!(list.row_range(&112), Some(3..4));

        collapse(&mut list, 11);
        assert_eq!(list.len(), 4);
        assert_eq!(list.row_range(&1), Some(0..3));
        assert_eq!(list.row_range(&111), None);
    }

    #[test]
    fn key_at_resolves_the_innermost_owner() {
        let mut list = tree(&[1, 2]);
        expand(&mut list, 1, &[11, 12]);
        assert_eq!(list.key_at(0), Some(&1), "the header row is the node's own");
        assert_eq!(list.key_at(1), Some(&11));
        assert_eq!(list.key_at(2), Some(&12));
        assert_eq!(list.key_at(3), Some(&2));
        assert_eq!(list.key_at(4), None);
        assert_eq!(list.depth_at(0), 0);
        assert_eq!(list.depth_at(1), 1);
        assert_eq!(list.depth_at(3), 0);
    }

    #[test]
    fn selection_shifts_with_splices_and_repoints_on_folds() {
        let mut list = tree(&[1, 2, 3]).with_selection(Default::default());

        list.select_only(2);
        expand(&mut list, 2, &[21, 22]);
        assert_eq!(list.cursor(), Some(&2));
        assert!(list.is_selected(&2), "the expanded node stays selected");
        let index = list.row_range(&2).unwrap().start;
        assert_eq!(list.key_at(index), Some(&2));

        list.select_only(22);
        assert_eq!(list.cursor(), Some(&22));
        assert!(list.is_selected(&22));

        expand(&mut list, 1, &[11]);
        assert_eq!(list.cursor(), Some(&22));
        let index = list.row_range(&22).unwrap().start;
        assert_eq!(list.key_at(index), Some(&22), "the selection followed");

        collapse(&mut list, 2);
        assert_eq!(list.cursor(), Some(&2), "re-pointed to the fold");
        assert!(list.is_selected(&2));
        assert!(!list.is_selected(&22));
    }

    #[test]
    fn cursor_steps_over_keyed_rows_only() {
        let mut block: ListSlice<Row, u64> = ListSlice::new();
        block.push_keyed_sized(1, Row { height: Pt(10.0) }, Pt(10.0));
        block.push_sized(Row { height: Pt(10.0) }, Pt(10.0));
        block.push_keyed_sized(2, Row { height: Pt(10.0) }, Pt(10.0));
        let mut list = ListView::from_slice(block).with_selection(Default::default());
        list.select_only(1);
        list.cursor_step(1);
        assert_eq!(list.cursor(), Some(&2), "the separator was skipped");
        list.cursor_step(1);
        assert_eq!(list.cursor(), Some(&2), "clamped at the end");
        list.cursor_step(-1);
        assert_eq!(list.cursor(), Some(&1));
    }

    #[test]
    fn a_huge_tree_expands_and_collapses_in_log_time() {
        let count = 200_000u64;
        let built = std::time::Instant::now();
        let mut list = tree(&(1..=count).collect::<Vec<_>>());
        let build_ms = built.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(list.len(), count as usize);

        let mid = count / 2;
        let started = std::time::Instant::now();
        let mut ops = 0u32;
        for round in 0..50 {
            let key = mid + round;
            expand(
                &mut list,
                key,
                &[(key + 1) * 1_000_000, (key + 1) * 1_000_000 + 1],
            );
            collapse(&mut list, key);
            ops += 2;
        }
        let per_op_ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(ops);
        eprintln!("[probe] tree ops over {count} rows: build={build_ms:.1}ms op={per_op_ms:.3}ms");
        crate::perf::record("tree-ops", "toggle_ms", per_op_ms);
        crate::perf::record("tree-ops", "build_ms", build_ms);
        assert_eq!(list.len(), count as usize, "every toggle round-tripped");
        assert!(
            per_op_ms < 5.0,
            "expand/collapse over a 200k-row tree costs {per_op_ms:.2}ms — not log-time"
        );
    }
}

mod list_sticky {
    use super::*;
    use crate::list::{ListSlice, StickyStyle, STICKY_HOST};

    fn style() -> crate::list::StickySource {
        std::sync::Arc::new(|_store: &Store| StickyStyle {
            background: gfx::Color::WHITE,
            divider: gfx::Color::BLACK,
            divider_width: Pt(1.0),
        })
    }

    /// Two families, every row 10px:
    /// 0:P1 1..=3:kids · 4:P2 5..=7:kids — parenthood is the cover
    /// span, nothing else.
    fn family() -> ListView<Row, u64> {
        let mut slice: ListSlice<Row, u64> = ListSlice::new();
        for (parent, kids) in [(1u64, 10u64), (2, 20)] {
            let start = slice.len();
            slice.push_keyed_sized(parent, Row { height: Pt(10.0) }, Pt(10.0));
            for k in 0..3u64 {
                slice.push_keyed_sized(kids + k, Row { height: Pt(10.0) }, Pt(10.0));
            }
            slice.cover(parent, start..start + 4);
        }
        ListView::from_slice(slice).with_sticky(style())
    }

    /// The list realized at a scrolled viewport — `top` is the scroll
    /// offset in content coordinates, exactly what a ScrollView hands
    /// down.
    fn sticky_overlays<'a>(
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a crate::ui::UiCtx,
        list: &'a ListView<Row, u64>,
        top: Pt,
    ) -> Vec<crate::overlay::Overlay<'a, ListCommand<RowCommand>>> {
        crate::layout::Layout::layout(
            list.display(arena, store, ui),
            arena,
            Constraints::tight(Size::new(Pt(100.0), Pt(80.0))),
        )
        .realize(arena, Rect::from_xywh(Pt(0.0), top, Pt(100.0), Pt(40.0)))
        .overlays()
    }

    #[test]
    fn a_scrolled_family_plants_its_parent_and_the_boundary_hands_off() {
        let mut store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let _ = &mut store;
        let arena = Arena::default();
        let list = family();

        // At rest nothing plants.
        assert!(sticky_overlays(&arena, &store, &ui, &list, Pt(0.0)).is_empty());

        // Inside P1's kids the parent row has scrolled behind the
        // top edge — it plants, anchored at the viewport top.
        let overlays = sticky_overlays(&arena, &store, &ui, &list, Pt(15.0));
        assert_eq!(overlays.len(), 1);
        assert_eq!(overlays[0].host, STICKY_HOST);
        assert_eq!(
            overlays[0].anchor,
            Rect::from_xywh(Pt(0.0), Pt(15.0), Pt(100.0), Pt(10.0))
        );

        // The boundary: P2's REAL row sits exactly at the top edge —
        // nothing plants, the handoff is seamless.
        assert!(sticky_overlays(&arena, &store, &ui, &list, Pt(40.0)).is_empty());

        // A hair past it, P2 plants.
        let overlays = sticky_overlays(&arena, &store, &ui, &list, Pt(45.0));
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            overlays[0].anchor,
            Rect::from_xywh(Pt(0.0), Pt(45.0), Pt(100.0), Pt(10.0))
        );
    }

    #[test]
    fn without_the_option_nothing_plants() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let arena = Arena::default();
        let mut slice: ListSlice<Row, u64> = ListSlice::new();
        slice.push_keyed_sized(1, Row { height: Pt(10.0) }, Pt(10.0));
        slice.push_keyed_sized(11, Row { height: Pt(10.0) }, Pt(10.0));
        slice.push_keyed_sized(12, Row { height: Pt(10.0) }, Pt(10.0));
        slice.cover(1, 0..3);
        let list = ListView::from_slice(slice);
        assert!(sticky_overlays(&arena, &store, &ui, &list, Pt(15.0)).is_empty());
    }

    #[test]
    fn nested_parents_stack_and_stop_at_the_chain_break() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let arena = Arena::default();
        // 0:P1 [ 1:A [ 2:a1 3:a2 ] 4:b ] 5:P2 6:c
        let mut slice: ListSlice<Row, u64> = ListSlice::new();
        for key in [1u64, 11, 111, 112, 12, 2, 21] {
            slice.push_keyed_sized(key, Row { height: Pt(10.0) }, Pt(10.0));
        }
        slice.cover(11, 1..4);
        slice.cover(1, 0..5);
        slice.cover(2, 5..7);
        let list = ListView::from_slice(slice).with_sticky(style());

        // Probing inside A's kids: P1 plants, then (below the P1
        // plant) A plants; b breaks the chain at depth two.
        let overlays = sticky_overlays(&arena, &store, &ui, &list, Pt(25.0));
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            overlays[0].anchor,
            Rect::from_xywh(Pt(0.0), Pt(25.0), Pt(100.0), Pt(20.0)),
            "two planted lines stack into one band"
        );

        // Under row b only P1 encloses — a single plant again.
        let overlays = sticky_overlays(&arena, &store, &ui, &list, Pt(42.0));
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            overlays[0].anchor,
            Rect::from_xywh(Pt(0.0), Pt(42.0), Pt(100.0), Pt(10.0))
        );
    }

    #[test]
    fn a_planted_line_routes_presses_as_the_real_row() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let arena = Arena::default();
        let list = family();

        let mut overlays = sticky_overlays(&arena, &store, &ui, &list, Pt(55.0));
        assert_eq!(overlays.len(), 1, "P2 is planted over its kids");
        let overlay = overlays.pop().unwrap();
        let anchor = overlay.anchor;
        let mut minted = overlay
            .content
            .layout(&arena, Size::new(Pt(100.0), Pt(40.0)), anchor);
        assert_eq!(minted.len(), 1);
        let (at, thunk) = minted.pop().unwrap();
        assert_eq!(at, Point::new(Pt(0.0), anchor.top));

        let band = Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(10.0));
        let widget = thunk.realize(&arena, band);
        let result = widget.handle_event(
            &arena,
            &Event::MouseDown {
                mods: Default::default(),
                point: Point::new(Pt(50.0), Pt(5.0)),
                button: MouseButton::Left,
                count: 1,
            },
            band,
        );
        let Some(ListCommand::Focus(4, Some(inner))) = result.into_command() else {
            panic!("a planted press should focus the planted row, like the real one");
        };
        let ListCommand::Child(4, RowCommand::Click(point)) = *inner else {
            panic!("the press should route as the PLANTED row's own Child(4, Click)");
        };
        assert_eq!(point, Point::new(Pt(50.0), Pt(5.0)));
    }
}

mod animated_splice {
    use super::*;
    use crate::anim::AnimationClock;

    fn heights(list: &ListView<Row>) -> Vec<Pt> {
        list.rows().map(|row| row.height).collect()
    }

    fn cached_total(list: &ListView<Row>) -> Pt {
        list.total_height()
    }

    fn tick(list: &mut ListView<Row>, store: &mut Store, at_ms: f64) {
        perform_into(
            list,
            store,
            &crate::ui::UiCtx::dont_use_too_slow(),
            ListCommand::Animate(AnimationClock::from_millis(at_ms)),
        );
    }

    #[test]
    fn spliced_rows_grow_into_place() {
        let mut store = Store::new();
        let mut list = ListView::from_rope(crate::list::measured([(
            Row { height: Pt(20.0) },
            Pt(20.0),
        )]));

        list.splice_animated(0..1, (0..4).map(|_| (Row { height: Pt(20.0) }, Pt(20.0))));
        assert_eq!(list.len(), 4);
        let entering = cached_total(&list);
        assert!(
            (entering - Pt(20.0)).abs() < Pt(2.0),
            "the block enters at the old extent: {entering}"
        );

        tick(&mut list, &mut store, 0.0);
        tick(&mut list, &mut store, 80.0);
        let mid = cached_total(&list);
        assert!(
            mid > Pt(24.0) && mid < Pt(79.0),
            "mid-flight the block is between the extents: {mid}"
        );

        tick(&mut list, &mut store, 400.0);
        assert_eq!(heights(&list), vec![Pt(20.0); 4]);
        assert!((cached_total(&list) - Pt(80.0)).abs() < Pt(1.0));
    }

    #[test]
    fn a_fold_shrinks_into_place() {
        let mut store = Store::new();
        let mut list = ListView::from_rope(crate::list::measured(
            (0..5).map(|_| (Row { height: Pt(20.0) }, Pt(20.0))),
        ));
        list.splice_animated(1..4, [(Row { height: Pt(20.0) }, Pt(20.0))]);
        assert_eq!(list.len(), 3);
        let entering = cached_total(&list);
        assert!(
            (entering - Pt(100.0)).abs() < Pt(2.0),
            "the fold enters at the unfolded extent: {entering}"
        );
        tick(&mut list, &mut store, 0.0);
        tick(&mut list, &mut store, 400.0);
        assert_eq!(heights(&list), vec![Pt(20.0); 3]);
    }

    #[test]
    fn paint_does_not_snap_animating_rows() {
        let mut store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = ListView::from_rope(crate::list::measured([(
            Row { height: Pt(20.0) },
            Pt(20.0),
        )]));
        list.splice_animated(0..1, (0..4).map(|_| (Row { height: Pt(20.0) }, Pt(20.0))));
        let entering = cached_total(&list);

        let arena = Arena::default();
        let mut surface = gfx_raster::raster_tuple((100, 200)).expect("raster surface");
        let result = {
            let widget = crate::layout::Layout::layout(
                list.display(&arena, &store, &ui),
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(100.0), Pt::MAX),
                },
            )
            .realize(&arena, Rect::from_wh(Pt(100.0), Pt(200.0)));
            widget.handle_event(
                &arena,
                &Event::Paint {
                    grid: unit_grid(),
                    focused: false,
                    canvas: &surface.canvas(),
                },
                Rect::from_wh(Pt(100.0), Pt(200.0)),
            )
        };

        if let Some(command) = result.into_command() {
            perform_into(&mut list, &mut store, &ui, command);
        }
        assert!(
            (cached_total(&list) - entering).abs() < Pt(1.0),
            "paint left the animated heights alone: entered {entering}, now {}",
            cached_total(&list)
        );

        tick(&mut list, &mut store, 0.0);
        tick(&mut list, &mut store, 400.0);
        assert_eq!(heights(&list), vec![Pt(20.0); 4]);
    }

    #[test]
    fn a_new_splice_settles_the_animation_it_lands_on() {
        let mut store = Store::new();
        let mut list = ListView::from_rope(crate::list::measured([(
            Row { height: Pt(20.0) },
            Pt(20.0),
        )]));
        list.splice_animated(0..1, (0..4).map(|_| (Row { height: Pt(20.0) }, Pt(20.0))));
        tick(&mut list, &mut store, 0.0);
        tick(&mut list, &mut store, 40.0);

        list.splice(3..4, [(Row { height: Pt(30.0) }, Pt(30.0))]);
        assert_eq!(heights(&list), vec![Pt(20.0), Pt(20.0), Pt(20.0), Pt(30.0)]);

        let mut list = ListView::from_rope(crate::list::measured([(
            Row { height: Pt(20.0) },
            Pt(20.0),
        )]));
        list.splice_animated(0..0, (0..2).map(|_| (Row { height: Pt(20.0) }, Pt(20.0))));
        tick(&mut list, &mut store, 0.0);
        list.splice(2..2, [(Row { height: Pt(40.0) }, Pt(40.0))]);
        tick(&mut list, &mut store, 400.0);
        assert_eq!(heights(&list), vec![Pt(20.0), Pt(20.0), Pt(40.0), Pt(20.0)]);
    }
}

mod reveal {
    use crate::event::{reveal_satisfied, reveal_scroll_target, EventResult, Reveal};
    use gfx::{Pt, Rect};

    #[test]
    fn merge_carries_commands_and_reveal_together() {
        // The NORMALIZED law: a sibling's command must not eat a
        // reveal (it did — a canvas revealing its row lost the ask
        // to its own animation tick, every tick).
        let reveal: EventResult<u32> = EventResult::reveal(Reveal::visible(Rect::from_xywh(
            Pt(0.0),
            Pt(0.0),
            Pt(1.0),
            Pt(1.0),
        )));
        let merged = reveal
            .merge(EventResult::command(7))
            .into_handled()
            .unwrap();
        assert_eq!(merged.commands, vec![7]);
        assert!(
            merged.reveal.is_some(),
            "the reveal rides beside the commands"
        );

        let reveal: EventResult<u32> = EventResult::reveal(Reveal::visible(Rect::from_xywh(
            Pt(1.0),
            Pt(2.0),
            Pt(3.0),
            Pt(4.0),
        )));
        let merged = reveal.merge(EventResult::Ignored).into_handled().unwrap();
        assert_eq!(
            merged
                .reveal
                .expect("a lone reveal survives the merge")
                .rect,
            Rect::from_xywh(Pt(1.0), Pt(2.0), Pt(3.0), Pt(4.0))
        );

        let first: EventResult<u32> = EventResult::reveal(Reveal::visible(Rect::from_xywh(
            Pt(1.0),
            Pt(0.0),
            Pt(1.0),
            Pt(1.0),
        )));
        let second: EventResult<u32> = EventResult::reveal(Reveal::visible(Rect::from_xywh(
            Pt(2.0),
            Pt(0.0),
            Pt(1.0),
            Pt(1.0),
        )));
        let merged = first.merge(second).into_handled().unwrap();
        assert_eq!(
            merged.reveal.expect("one reveal survives").rect.left,
            Pt(1.0),
            "the first reveal wins"
        );
    }

    #[test]
    fn scroll_targets_land_at_the_golden_section() {
        let golden = |target: Pt, expected: Pt| {
            assert!(
                (target - expected).abs() < Pt(0.001),
                "target {target} vs golden {expected}"
            );
        };

        assert_eq!(
            reveal_scroll_target(Pt(100.0), Pt(50.0), Pt(110.0), Pt(140.0)),
            Pt(100.0)
        );

        golden(
            reveal_scroll_target(Pt(0.0), Pt(50.0), Pt(80.0), Pt(100.0)),
            Pt(80.0 - 50.0 * 0.381_966),
        );

        golden(
            reveal_scroll_target(Pt(100.0), Pt(50.0), Pt(20.0), Pt(40.0)),
            Pt(20.0 - 50.0 * 0.381_966),
        );

        golden(
            reveal_scroll_target(Pt(0.0), Pt(50.0), Pt(200.0), Pt(400.0)),
            Pt(200.0 - 50.0 * 0.381_966),
        );

        assert_eq!(
            reveal_scroll_target(Pt(190.0), Pt(50.0), Pt(200.0), Pt(400.0)),
            Pt(190.0)
        );
    }

    #[test]
    fn satisfied_matches_the_target_rule() {
        let viewport = Rect::from_xywh(Pt(0.0), Pt(100.0), Pt(200.0), Pt(50.0));
        assert!(reveal_satisfied(
            viewport,
            Rect::from_xywh(Pt(10.0), Pt(110.0), Pt(20.0), Pt(30.0))
        ));
        assert!(!reveal_satisfied(
            viewport,
            Rect::from_xywh(Pt(10.0), Pt(90.0), Pt(20.0), Pt(30.0))
        ));
        assert!(!reveal_satisfied(
            viewport,
            Rect::from_xywh(Pt(10.0), Pt(140.0), Pt(20.0), Pt(30.0))
        ));

        assert!(reveal_satisfied(
            viewport,
            Rect::from_xywh(Pt(10.0), Pt(100.0), Pt(20.0), Pt(300.0))
        ));
        assert!(!reveal_satisfied(
            viewport,
            Rect::from_xywh(Pt(10.0), Pt(200.0), Pt(20.0), Pt(300.0))
        ));
    }
}

fn scrollbar_style() -> crate::scroll::ScrollbarStyle {
    crate::scroll::ScrollbarStyle {
        color: gfx::Color::WHITE,
        width: Pt(4.0),
        margin: Pt(7.0),
        radius: Pt(2.0),
        min_knob: Pt(28.0),
        track_inset: Pt(12.0),
    }
}

// Content 500 tall in a 120 viewport with the style above: max scroll
// 380, track 12..108 (height 96), knob 28 tall, knob travel 68.
fn knob_event(
    view: &ScrollView<FixedContent>,
    event: Event<'_>,
) -> EventResult<ScrollCommand<ContentCommand>> {
    let arena = Arena::default();
    let store = Store::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    ui.set(scrollbar_style());
    let widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints::tight(Size::new(Pt(100.0), Pt(120.0))),
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(120.0)));
    widget.handle_event(&arena, &event, Rect::from_wh(Pt(100.0), Pt(120.0)))
}

fn knob_perform(view: &mut ScrollView<FixedContent>, command: ScrollCommand<ContentCommand>) {
    let mut batch = crate::effect::Batch::new();
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    view.perform(&mut Store::new(), &ui, command, &mut batch.effects());
}

#[test]
fn the_knob_drags_the_scroll_and_releases_back_to_the_content() {
    let mut view = ScrollView::new(FixedContent {
        size: Size::new(Pt(100.0), Pt(500.0)),
    });

    // A press ON the knob (band x 93..97, knob y 12..40) arms the
    // drag without moving the scroll.
    let press = knob_event(
        &view,
        Event::MouseDown {
            point: Point::new(Pt(96.0), Pt(20.0)),
            button: MouseButton::Left,
            mods: Default::default(),
            count: 1,
        },
    );
    let (scroll_y, grab) = match press.into_command() {
        Some(ScrollCommand::BeginKnobDrag { scroll_y, grab }) => (scroll_y, grab),
        _ => panic!("the knob press arms the drag"),
    };
    assert_eq!((scroll_y, grab), (Pt(0.0), Pt(8.0)));
    knob_perform(&mut view, ScrollCommand::BeginKnobDrag { scroll_y, grab });

    // Dragging tracks the pointer proportionally — X free to wander.
    let drag = knob_event(
        &view,
        Event::MouseDrag {
            point: Point::new(Pt(30.0), Pt(54.0)),
            mods: Default::default(),
        },
    );
    match drag.into_command() {
        Some(ScrollCommand::SetScrollY(next)) => {
            assert!(
                (next - Pt(190.0)).abs() < Pt(0.01),
                "half the travel: {next}"
            );
            knob_perform(&mut view, ScrollCommand::SetScrollY(next));
        }
        _ => panic!("a drag steers the scroll, not the content"),
    }

    // Past the track's end the drag clamps to the bottom.
    let drag = knob_event(
        &view,
        Event::MouseDrag {
            point: Point::new(Pt(96.0), Pt(400.0)),
            mods: Default::default(),
        },
    );
    match drag.into_command() {
        Some(ScrollCommand::SetScrollY(next)) => assert_eq!(next, Pt(380.0)),
        _ => panic!("the clamped drag still lands"),
    }

    // The release disarms; the next drag is the content's again.
    let up = knob_event(
        &view,
        Event::MouseUp {
            point: Point::new(Pt(96.0), Pt(400.0)),
        },
    );
    match up.into_command() {
        Some(ScrollCommand::EndKnobDrag) => knob_perform(&mut view, ScrollCommand::EndKnobDrag),
        _ => panic!("the release ends the drag"),
    }
    let after = knob_event(
        &view,
        Event::MouseDrag {
            point: Point::new(Pt(30.0), Pt(54.0)),
            mods: Default::default(),
        },
    );
    assert!(
        matches!(after, EventResult::Ignored),
        "with the drag over, pointer traffic forwards to the content"
    );
}

#[test]
fn a_track_press_jumps_the_knob_under_the_pointer() {
    let view = ScrollView::new(FixedContent {
        size: Size::new(Pt(100.0), Pt(500.0)),
    });
    // y = 80 is track below the knob: the knob centers there
    // (top 80 - 14 = 66) and the drag arms in the same grip.
    let press = knob_event(
        &view,
        Event::MouseDown {
            point: Point::new(Pt(96.0), Pt(80.0)),
            button: MouseButton::Left,
            mods: Default::default(),
            count: 1,
        },
    );
    match press.into_command() {
        Some(ScrollCommand::BeginKnobDrag { scroll_y, grab }) => {
            assert_eq!(grab, Pt(14.0));
            let expected = Pt((66.0 - 12.0) / 68.0 * 380.0);
            assert!(
                (scroll_y - expected).abs() < Pt(0.01),
                "{scroll_y} vs {expected}"
            );
        }
        _ => panic!("a track press arms the drag"),
    }

    // A press LEFT of the bar is the content's.
    let press = knob_event(
        &view,
        Event::MouseDown {
            point: Point::new(Pt(50.0), Pt(80.0)),
            button: MouseButton::Left,
            mods: Default::default(),
            count: 1,
        },
    );
    assert!(
        matches!(
            press.into_command(),
            Some(ScrollCommand::Content(ContentCommand::Click(_)))
        ),
        "content presses still route to the content"
    );
}

mod viewport_preservation {
    use super::*;
    use crate::event::Placement;
    use crate::list::{ListSlice, ListView};
    use crate::scroll::{ScrollCommand, ScrollView};

    fn keyed_rows(rows: &[(u64, Pt)]) -> ListView<Row, u64> {
        let mut slice: ListSlice<Row, u64> = ListSlice::new();
        for (key, height) in rows {
            slice.push_keyed_sized(*key, Row { height: *height }, *height);
        }
        ListView::from_slice_at(Pt(100.0), slice)
    }

    fn observe_top(list: &mut ListView<Row, u64>, store: &mut Store, top: Pt) {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut batch: crate::effect::Batch<ListCommand<RowCommand>> = crate::effect::Batch::new();
        list.perform(
            store,
            &ui,
            ListCommand::ViewportTop(top, Pt(300.0)),
            &mut batch.effects(),
        );
    }

    fn pulse_list(
        list: &ListView<Row, u64>,
        store: &Store,
        ui: &crate::ui::UiCtx,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<ListCommand<RowCommand>> {
        let arena = Arena::default();
        let widget = crate::layout::Layout::layout(
            list.display(&arena, store, ui),
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(100.0), Pt::MAX),
            },
        )
        .realize(&arena, viewport);
        widget.handle_event(&arena, event, viewport)
    }

    #[test]
    fn a_splice_above_the_viewport_re_aims_the_anchor_exactly() {
        let mut store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        // Ten rows of 20px; the viewport's top edge cuts 5px into the
        // third row (key 3, offset 40). The enclosing scroll pushes
        // the top in through the `scrolled` hook — retained state,
        // mutated where every scroll mutation happens.
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        observe_top(&mut list, &mut store, Pt(45.0));
        let viewport = Rect::from_xywh(Pt(0.0), Pt(45.0), Pt(100.0), Pt(60.0));

        // Three 30px rows land ABOVE the viewport.
        list.splice(0..0, (0..3).map(|_| (Row { height: Pt(30.0) }, Pt(30.0))));

        let reveal = pulse_list(&list, &store, &ui, &Event::Settle, viewport)
            .into_handled()
            .and_then(|handled| handled.reveal)
            .expect("the settle pulse re-aims the moved anchor");
        assert_eq!(reveal.placement, Placement::TopLeftAt);
        assert_eq!(
            reveal.rect.top,
            Pt(135.0),
            "the anchored row's dy is preserved to the pixel"
        );

        // The correction lands as a scroll — which supersedes it.
        observe_top(&mut list, &mut store, Pt(135.0));
        let result = pulse_list(
            &list,
            &store,
            &ui,
            &Event::Settle,
            Rect::from_xywh(Pt(0.0), Pt(135.0), Pt(100.0), Pt(60.0)),
        );
        assert!(
            result
                .into_handled()
                .is_some_and(|handled| handled.reveal.is_none()),
            "a landed correction stays landed"
        );
    }

    #[test]
    fn a_splice_below_the_viewport_disturbs_nothing() {
        let mut store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        observe_top(&mut list, &mut store, Pt(45.0));
        let viewport = Rect::from_xywh(Pt(0.0), Pt(45.0), Pt(100.0), Pt(60.0));

        list.splice(10..10, (0..3).map(|_| (Row { height: Pt(30.0) }, Pt(30.0))));

        assert!(
            pulse_list(&list, &store, &ui, &Event::Settle, viewport)
                .into_handled()
                .is_some_and(|handled| handled.reveal.is_none()),
            "content below the viewport does not move the anchor"
        );
    }

    #[test]
    fn the_scroll_view_jumps_to_the_settled_anchor() {
        let mut store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut scroll = ScrollView::new(keyed_rows(
            &(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>(),
        ));
        scroll.set_scroll_y(Pt(45.0));

        let pulse = |scroll: &ScrollView<ListView<Row, u64>>, store: &Store| {
            let arena = Arena::default();
            let result = crate::layout::Layout::layout(
                scroll.display(&arena, store, &ui),
                &arena,
                Constraints::tight(Size::new(Pt(100.0), Pt(60.0))),
            )
            .realize(&arena, Rect::from_wh(Pt(100.0), Pt(60.0)))
            .handle_event(&arena, &Event::Settle, Rect::from_wh(Pt(100.0), Pt(60.0)));
            result
        };

        // Round one: the widget RE-OBSERVES the moved top — the
        // report is the answer, and its perform refreshes the
        // retained copy before any door can read it.
        let mut batch: crate::effect::Batch<ScrollCommand<ListCommand<RowCommand>>> =
            crate::effect::Batch::new();
        let commands = pulse(&scroll, &store).into_commands();
        assert!(!commands.is_empty(), "round one reports the top");
        assert!(commands.iter().any(|command| matches!(
            command,
            ScrollCommand::Content(ListCommand::ViewportTop(top, _)) if *top == Pt(45.0)
        )));
        for command in commands {
            scroll.perform(&mut store, &ui, command, &mut batch.effects());
        }

        scroll
            .content_mut()
            .splice(0..0, (0..3).map(|_| (Row { height: Pt(30.0) }, Pt(30.0))));

        // Round two: the door's correction, exact.
        match pulse(&scroll, &store).into_command() {
            Some(ScrollCommand::JumpTo(target)) => {
                assert_eq!(
                    target,
                    Pt(135.0),
                    "the corner lands back on the anchored row"
                );
            }
            _ => panic!("the settle pulse becomes an exact jump"),
        }
    }
}

mod row_reveal {
    use super::*;
    use crate::anim::AnimationClock;
    use crate::event::Placement;
    use crate::list::{ListSlice, ListView};

    fn keyed_rows(rows: &[(u64, Pt)]) -> ListView<Row, u64> {
        let mut slice: ListSlice<Row, u64> = ListSlice::new();
        for (key, height) in rows {
            slice.push_keyed_sized(*key, Row { height: *height }, *height);
        }
        ListView::from_slice_at(Pt(100.0), slice)
    }

    fn revealed(result: EventResult<ListCommand<RowCommand>>) -> bool {
        result
            .into_commands()
            .iter()
            .any(|command| matches!(command, ListCommand::Revealed))
    }

    fn clock(
        list: &ListView<Row, u64>,
        store: &Store,
        ui: &crate::ui::UiCtx,
        viewport: Rect,
    ) -> EventResult<ListCommand<RowCommand>> {
        let arena = Arena::default();
        let event = Event::AnimationClock {
            now: AnimationClock::from_millis(16.0),
        };
        let result = crate::layout::Layout::layout(
            list.display(&arena, store, ui),
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(100.0), Pt::MAX),
            },
        )
        .realize(&arena, viewport)
        .handle_event(&arena, &event, viewport);
        result
    }

    #[test]
    fn a_top_left_reveal_aims_the_row_exactly_and_disarms_on_landing() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        list.reveal_row(7, Placement::TopLeftAt);

        let reveal = clock(
            &list,
            &store,
            &ui,
            Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(60.0)),
        )
        .into_handled()
        .and_then(|handled| handled.reveal)
        .expect("an armed reveal emits on the clock");
        assert_eq!(reveal.placement, Placement::TopLeftAt);
        assert_eq!(reveal.rect.top, Pt(120.0), "key 7 starts at 6 rows of 20px");

        // The scroll landed the jump: the next clock answers Revealed,
        // and performing it disarms the slot.
        assert!(
            revealed(clock(
                &list,
                &store,
                &ui,
                Rect::from_xywh(Pt(0.0), Pt(120.0), Pt(100.0), Pt(60.0))
            )),
            "a placed reveal reports Revealed"
        );
        let mut store = Store::new();
        let mut batch: crate::effect::Batch<ListCommand<RowCommand>> = crate::effect::Batch::new();
        list.perform(&mut store, &ui, ListCommand::Revealed, &mut batch.effects());
        assert!(
            matches!(
                clock(
                    &list,
                    &store,
                    &ui,
                    Rect::from_xywh(Pt(0.0), Pt(120.0), Pt(100.0), Pt(60.0))
                ),
                EventResult::Ignored
            ),
            "a disarmed reveal stays quiet"
        );
    }

    #[test]
    fn a_tail_reveal_settles_at_the_clamp() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        // 10 rows x 20px = 200px; a 60px viewport clamps at 140.
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        list.reveal_row(10, Placement::TopLeftAt);

        assert!(
            clock(
                &list,
                &store,
                &ui,
                Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(60.0))
            )
            .into_handled()
            .is_some_and(|handled| handled.reveal.is_some()),
            "the tail row still asks for its jump"
        );
        // The scroll could only reach the clamp — that IS placed.
        assert!(
            revealed(clock(
                &list,
                &store,
                &ui,
                Rect::from_xywh(Pt(0.0), Pt(140.0), Pt(100.0), Pt(60.0))
            )),
            "a clamped tail reveal satisfies at max scroll"
        );
    }

    #[test]
    fn a_reveal_survives_a_splice_between_arming_and_the_clock() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        list.reveal_row(7, Placement::TopLeftAt);

        // Three 30px rows land above before the clock fires: the
        // reveal resolves against the LIVE rope, not a stale rect.
        list.splice(0..0, (0..3).map(|_| (Row { height: Pt(30.0) }, Pt(30.0))));

        let reveal = clock(
            &list,
            &store,
            &ui,
            Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(60.0)),
        )
        .into_handled()
        .and_then(|handled| handled.reveal)
        .expect("the reveal re-aims through the splice");
        assert_eq!(
            reveal.rect.top,
            Pt(210.0),
            "90px of landings shifted the row"
        );
    }

    #[test]
    fn a_lost_key_disarms_instead_of_arming_forever() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        list.reveal_row(7, Placement::TopLeftAt);
        list.splice(6..7, std::iter::empty::<(Row, Pt)>());

        assert!(
            revealed(clock(
                &list,
                &store,
                &ui,
                Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(60.0))
            )),
            "a reveal whose key left the list asks to be disarmed"
        );
    }

    #[test]
    fn an_ensure_visible_reveal_keeps_the_golden_section_road() {
        let store = Store::new();
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        let mut list = keyed_rows(&(1..=10).map(|key| (key, Pt(20.0))).collect::<Vec<_>>());
        list.reveal_row(7, Placement::EnsureVisible);

        let reveal = clock(
            &list,
            &store,
            &ui,
            Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(60.0)),
        )
        .into_handled()
        .and_then(|handled| handled.reveal)
        .expect("an off-screen row asks to be scrolled into view");
        assert_eq!(reveal.placement, Placement::EnsureVisible);
        // Fully visible already → satisfied without moving.
        assert!(
            revealed(clock(
                &list,
                &store,
                &ui,
                Rect::from_xywh(Pt(0.0), Pt(110.0), Pt(100.0), Pt(60.0))
            )),
            "a visible row satisfies in place"
        );
    }
}

/// A hit test's pointer answer survives the merge: the hit child's
/// hand beats its missed siblings' arrows, and every command rides.
#[test]
fn a_pointer_answer_merges_shape_and_commands() {
    use crate::event::PointerShape;
    let hand: EventResult<u32> = EventResult::pointer(PointerShape::Pointer, vec![1]);
    let arrow: EventResult<u32> = EventResult::pointer(PointerShape::Default, vec![2]);
    let merged = arrow
        .merge(hand)
        .merge(EventResult::command(3))
        .into_handled()
        .expect("the pointer answer survives the merge");
    assert_eq!(merged.pointer, Some(PointerShape::Pointer));
    assert_eq!(merged.commands, vec![2, 1, 3]);

    let plain: EventResult<u32> = EventResult::commands(vec![4]);
    let answered = plain
        .merge(EventResult::pointer(PointerShape::Default, Vec::new()))
        .into_handled()
        .expect("a hit test with no hand still answers the arrow");
    assert_eq!(answered.pointer, Some(PointerShape::Default));
    assert_eq!(answered.commands, vec![4]);
}

/// The reported defect (2026-11-02, the native shell): Cyrillic in
/// the composer painted BLANK. The chrome face covers no Cyrillic,
/// parley falls back to a system face — and the skia backend must
/// bridge THAT face from the registry bytes, or the whole run paints
/// nothing, silently.
#[test]
fn fallback_script_text_paints_ink_through_the_skia_backend() {
    use gfx::Painter as _;
    let ui = crate::ui::UiCtx::dont_use_too_slow();
    let world = crate::shape::FontWorld::new();
    // Latin-only chrome: Bricolage carries no Cyrillic.
    world.register(include_bytes!(
        "../../editor/assets/BricolageGrotesque-Variable.ttf"
    ));
    ui.set(world);
    let shaper = crate::shape::Shaper::of(&ui);
    // The surface is pixels at density 2: 12pt type is 24px, as before.
    let line = shaper.shape(
        "привет мир",
        "Bricolage Grotesque",
        Pt(12.0),
        &[crate::shape::SpanStyle::plain(gfx::Color::BLACK)],
    );
    let (families, notdefs, total) = shaper.coverage_for_test(&line);
    assert!(total > 0, "the line shaped");
    assert_eq!(notdefs, 0, "fallback covers cyrillic: {families:?}");

    let mut surface = gfx_raster::raster_tuple((300, 48)).expect("surface");
    let canvas = surface.canvas();
    canvas.clear(gfx::Color::WHITE);
    let grid = gfx::Grid {
        density: gfx::Density(2.0),
        origin: Point::new(Pt::ZERO, Pt::ZERO),
    };
    line.paint(&canvas, grid, (Pt(2.0), Pt(16.0)));
    let (_, _, pixels) = surface.rgba();
    let ink = pixels
        .chunks_exact(4)
        .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
        .count();
    assert!(
        ink > 50,
        "the fallback-script text INKS through skia: {ink} dark pixels"
    );
}
