// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::cell::RefCell;

use gfx::{Point, Pt, Rect, Size};

use crate::{
    arena::Arena,
    container::Container,
    event::{Event, EventResult, MouseButton},
    leaf::leaf,
    thunk_ext::ThunkExt,
    Thunk, ThunkBox, Widget,
};

use super::OverlayHost;

const HOST: OverlayHost = OverlayHost("test-host");
const OUTER: OverlayHost = OverlayHost("outer-host");

#[derive(Clone, Debug, PartialEq)]
enum Cmd {
    Hit(&'static str, Point),
    Text(&'static str),
}

impl std::fmt::Display for Cmd {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{self:?}")
    }
}

struct HitBox {
    name: &'static str,
    size: Size,
    takes_text: bool,
}

impl HitBox {
    fn new(name: &'static str, width: Pt, height: Pt) -> Self {
        Self {
            name,
            size: Size::new(width, height),
            takes_text: false,
        }
    }

    fn texty(mut self) -> Self {
        self.takes_text = true;
        self
    }
}

impl Widget<'_, Cmd> for HitBox {
    fn size(&self) -> Size {
        self.size
    }

    fn handle_event(&self, _arena: &Arena, event: &Event<'_>, _viewport: Rect) -> EventResult<Cmd> {
        match event {
            Event::MouseDown {
                point,
                button: MouseButton::Left,
                ..
            } => EventResult::command(Cmd::Hit(self.name, *point)),
            Event::TextInput { .. } if self.takes_text => {
                EventResult::command(Cmd::Text(self.name))
            }
            _ => EventResult::Ignored,
        }
    }
}

fn press(x: Pt, y: Pt) -> Event<'static> {
    Event::MouseDown {
        mods: Default::default(),
        point: Point::new(x, y),
        button: MouseButton::Left,
        count: 1,
    }
}

fn command<C>(result: EventResult<C>) -> C {
    result.into_command().expect("expected a command")
}

fn viewport() -> Rect {
    Rect::from_wh(Pt(200.0), Pt(200.0))
}

fn one<'a, C: 'a>(
    arena: &'a Arena,
    x: Pt,
    y: Pt,
    thunk: impl Thunk<'a, C> + 'a,
) -> Vec<(Point, ThunkBox<'a, C>)> {
    vec![(Point::new(x, y), ThunkBox::new(arena, thunk))]
}

#[test]
fn a_plain_widget_answers_no_overlays_and_allocates_nothing() {
    let arena = Arena::default();
    let mut widget = leaf::<Cmd>(Pt(10.0), Pt(10.0)).realize(&arena, viewport());
    let overlays = widget.overlays();
    assert!(overlays.is_empty());
    assert_eq!(overlays.capacity(), 0);
}

#[test]
fn a_request_is_minted_at_realization_self_relative_and_drained_once() {
    let arena = Arena::default();
    let recorded = RefCell::new(Vec::new());
    let mut widget = leaf::<Cmd>(Pt(7.0), Pt(9.0))
        .overlay(HOST, |host_size, anchor: Rect| {
            recorded.borrow_mut().push((host_size, anchor));
            Vec::new()
        })
        .realize(&arena, viewport());

    let mut overlays = widget.overlays();
    assert_eq!(overlays.len(), 1);
    let overlay = overlays.pop().unwrap();
    assert_eq!(overlay.host, HOST);
    assert_eq!(
        overlay.anchor,
        Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(7.0), Pt(9.0))
    );

    assert!(widget.overlays().is_empty());

    overlay
        .content
        .layout(&arena, Size::new(Pt(100.0), Pt(50.0)), overlay.anchor);
    assert_eq!(
        *recorded.borrow(),
        vec![(
            Size::new(Pt(100.0), Pt(50.0)),
            Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(7.0), Pt(9.0))
        )]
    );
}

#[test]
fn placements_offset_anchors_through_nested_containers() {
    let arena = Arena::default();
    let mut inner: Container<'_, Cmd> = Container::new(&arena, Size::new(Pt(50.0), Pt(50.0)));
    inner.place(
        Pt(5.0),
        Pt(6.0),
        leaf::<Cmd>(Pt(7.0), Pt(9.0)).overlay(HOST, |_, _: Rect| Vec::new()),
    );

    let mut root: Container<'_, Cmd> = Container::new(&arena, Size::new(Pt(100.0), Pt(100.0)));
    root.place(Pt(10.0), Pt(20.0), inner);

    let overlays = root.realize(&arena, viewport()).overlays();
    assert_eq!(overlays.len(), 1);

    assert_eq!(
        overlays[0].anchor,
        Rect::from_xywh(Pt(15.0), Pt(26.0), Pt(7.0), Pt(9.0))
    );
}

#[test]
fn unclaimed_requests_keep_bubbling_out_of_a_host() {
    let arena = Arena::default();
    let base = leaf::<Cmd>(Pt(40.0), Pt(40.0))
        .overlay(OUTER, |_, _: Rect| Vec::new())
        .overlay_host(HOST);

    let mut root: Container<'_, Cmd> = Container::new(&arena, Size::new(Pt(100.0), Pt(100.0)));
    root.place(Pt(30.0), Pt(40.0), base);

    let overlays = root.realize(&arena, viewport()).overlays();
    assert_eq!(overlays.len(), 1);
    assert_eq!(overlays[0].host, OUTER);
    assert_eq!(
        overlays[0].anchor,
        Rect::from_xywh(Pt(30.0), Pt(40.0), Pt(40.0), Pt(40.0))
    );
}

#[test]
fn a_host_with_no_requests_is_transparent() {
    let arena = Arena::default();
    let host = leaf::<Cmd>(Pt(80.0), Pt(60.0))
        .event(|_, _, _| EventResult::command(Cmd::Text("base")))
        .overlay_host(HOST);
    assert_eq!(host.size(), Size::new(Pt(80.0), Pt(60.0)));
    let mut host = host.realize(&arena, viewport());
    assert_eq!(Widget::size(&host), Size::new(Pt(80.0), Pt(60.0)));
    assert!(host.overlays().is_empty());
    assert_eq!(
        command(host.handle_event(&arena, &Event::TextInput { text: "x" }, viewport())),
        Cmd::Text("base")
    );
}

#[test]
fn popups_stack_over_the_base_for_positional_events() {
    let arena = Arena::default();
    let base = {
        let mut root: Container<'_, Cmd> = Container::new(&arena, Size::new(Pt(100.0), Pt(100.0)));
        root.place(
            Pt(0.0),
            Pt(0.0),
            crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0))),
        );
        root.place(
            Pt(10.0),
            Pt(10.0),
            leaf::<Cmd>(Pt(5.0), Pt(5.0)).overlay(HOST, |_, anchor: Rect| {
                one(
                    &arena,
                    anchor.left,
                    anchor.bottom,
                    crate::eager(HitBox::new("popup", Pt(30.0), Pt(30.0))),
                )
            }),
        );
        root
    };
    let host = base.overlay_host(HOST).realize(&arena, viewport());

    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(25.0), Pt(25.0)), viewport())),
        Cmd::Hit("popup", Point::new(Pt(15.0), Pt(10.0)))
    );

    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(80.0), Pt(80.0)), viewport())),
        Cmd::Hit("base", Point::new(Pt(80.0), Pt(80.0)))
    );
}

#[test]
fn focus_routed_events_try_popups_first_and_fall_through_on_ignored() {
    let arena = Arena::default();

    let host = crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0)).texty())
        .overlay(HOST, |_, _: Rect| {
            one(
                &arena,
                Pt(0.0),
                Pt(0.0),
                crate::eager(HitBox::new("popup", Pt(10.0), Pt(10.0)).texty()),
            )
        })
        .overlay_host(HOST)
        .realize(&arena, viewport());
    assert_eq!(
        command(host.handle_event(&arena, &Event::TextInput { text: "x" }, viewport())),
        Cmd::Text("popup")
    );

    let host = crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0)).texty())
        .overlay(HOST, |_, _: Rect| {
            one(
                &arena,
                Pt(0.0),
                Pt(0.0),
                crate::eager(HitBox::new("hover-card", Pt(10.0), Pt(10.0))),
            )
        })
        .overlay_host(HOST)
        .realize(&arena, viewport());
    assert_eq!(
        command(host.handle_event(&arena, &Event::TextInput { text: "x" }, viewport())),
        Cmd::Text("base")
    );
}

#[test]
fn one_request_answers_a_batch_of_thunks() {
    let arena = Arena::default();

    let host = crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0)))
        .overlay(HOST, |_, _: Rect| {
            vec![
                (
                    Point::new(Pt(0.0), Pt(0.0)),
                    ThunkBox::new(&arena, crate::eager(HitBox::new("a", Pt(10.0), Pt(10.0)))),
                ),
                (
                    Point::new(Pt(0.0), Pt(40.0)),
                    ThunkBox::new(&arena, crate::eager(HitBox::new("b", Pt(10.0), Pt(10.0)))),
                ),
                (
                    Point::new(Pt(0.0), Pt(80.0)),
                    ThunkBox::new(&arena, crate::eager(HitBox::new("c", Pt(10.0), Pt(10.0)))),
                ),
            ]
        })
        .overlay_host(HOST)
        .realize(&arena, viewport());

    for (name, y) in [("a", Pt(5.0)), ("b", Pt(45.0)), ("c", Pt(85.0))] {
        assert_eq!(
            command(host.handle_event(&arena, &press(Pt(5.0), y), viewport())),
            Cmd::Hit(name, Point::new(Pt(5.0), Pt(5.0)))
        );
    }

    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(5.0), Pt(25.0)), viewport())),
        Cmd::Hit("base", Point::new(Pt(5.0), Pt(25.0)))
    );
}

#[test]
fn same_key_recursion_chains_submenus_with_anchors_at_each_placement() {
    let arena = Arena::default();
    let arena = &arena;
    let recorded = RefCell::new(Vec::new());
    let rec = &recorded;

    let host = crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0)))
        .overlay(HOST, move |_, anchor: Rect| {
            rec.borrow_mut().push(("menu", anchor));
            one(
                &arena,
                Pt(20.0),
                Pt(0.0),
                crate::eager(HitBox::new("menu", Pt(10.0), Pt(10.0))).overlay(
                    HOST,
                    move |_, anchor: Rect| {
                        rec.borrow_mut().push(("submenu", anchor));
                        one(
                            &arena,
                            anchor.right,
                            anchor.top,
                            crate::eager(HitBox::new("submenu", Pt(10.0), Pt(10.0))).overlay(
                                HOST,
                                move |_, anchor: Rect| {
                                    rec.borrow_mut().push(("subsubmenu", anchor));
                                    one(
                                        &arena,
                                        anchor.right,
                                        anchor.top,
                                        crate::eager(HitBox::new("subsubmenu", Pt(10.0), Pt(10.0))),
                                    )
                                },
                            ),
                        )
                    },
                ),
            )
        })
        .overlay_host(HOST)
        .realize(&arena, viewport());

    assert_eq!(
        *recorded.borrow(),
        vec![
            (
                "menu",
                Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
            ),
            (
                "submenu",
                Rect::from_xywh(Pt(20.0), Pt(0.0), Pt(10.0), Pt(10.0))
            ),
            (
                "subsubmenu",
                Rect::from_xywh(Pt(30.0), Pt(0.0), Pt(10.0), Pt(10.0))
            ),
        ]
    );

    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(45.0), Pt(5.0)), viewport())),
        Cmd::Hit("subsubmenu", Point::new(Pt(5.0), Pt(5.0)))
    );
}

#[test]
fn a_popup_can_ask_an_outer_host_for_more_room() {
    let arena = Arena::default();
    let arena = &arena;
    let recorded = RefCell::new(Vec::new());
    let rec = &recorded;

    let inner = crate::eager(HitBox::new("inner-base", Pt(40.0), Pt(40.0)))
        .overlay(HOST, move |_, _: Rect| {
            one(
                &arena,
                Pt(8.0),
                Pt(4.0),
                leaf::<Cmd>(Pt(10.0), Pt(10.0)).overlay(OUTER, move |host_size, anchor: Rect| {
                    rec.borrow_mut().push((host_size, anchor));
                    Vec::new()
                }),
            )
        })
        .overlay_host(HOST);

    let mut root: Container<'_, Cmd> = Container::new(&arena, Size::new(Pt(200.0), Pt(200.0)));
    root.place(Pt(100.0), Pt(50.0), inner);
    let _outer = root.overlay_host(OUTER).realize(&arena, viewport());

    assert_eq!(
        *recorded.borrow(),
        vec![(
            Size::new(Pt(200.0), Pt(200.0)),
            Rect::from_xywh(Pt(108.0), Pt(54.0), Pt(10.0), Pt(10.0))
        )]
    );
}

#[test]
fn recursion_crosses_map_boundaries_with_the_origin_scope() {
    #[derive(Debug, PartialEq)]
    enum Outer {
        Wrapped(Cmd),
    }

    let arena = Arena::default();

    let host = crate::eager(HitBox::new("base", Pt(100.0), Pt(100.0)))
        .overlay(HOST, |_, _: Rect| {
            one(
                &arena,
                Pt(10.0),
                Pt(10.0),
                crate::eager(HitBox::new("popup", Pt(20.0), Pt(20.0))).overlay(
                    HOST,
                    |_, anchor: Rect| {
                        one(
                            &arena,
                            anchor.right,
                            anchor.top,
                            crate::eager(HitBox::new("nested", Pt(20.0), Pt(20.0))),
                        )
                    },
                ),
            )
        })
        .map(Outer::Wrapped)
        .overlay_host(HOST)
        .realize(&arena, viewport());

    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(15.0), Pt(15.0)), viewport())),
        Outer::Wrapped(Cmd::Hit("popup", Point::new(Pt(5.0), Pt(5.0))))
    );
    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(35.0), Pt(15.0)), viewport())),
        Outer::Wrapped(Cmd::Hit("nested", Point::new(Pt(5.0), Pt(5.0))))
    );
    assert_eq!(
        command(host.handle_event(&arena, &press(Pt(80.0), Pt(80.0)), viewport())),
        Outer::Wrapped(Cmd::Hit("base", Point::new(Pt(80.0), Pt(80.0))))
    );
}

#[test]
fn a_lazy_subtree_mints_requests_only_for_what_realizes() {
    struct LazyProducer;
    impl<'a> Thunk<'a, Cmd> for LazyProducer {
        fn size(&self) -> Size {
            Size::new(Pt(100.0), Pt(1000.0))
        }

        fn realize(self, arena: &'a Arena, viewport: Rect) -> crate::WidgetBox<'a, Cmd> {
            let mut content: Container<'_, Cmd> =
                Container::new(arena, Size::new(Pt(100.0), Pt(1000.0)));
            let first = (viewport.top / Pt(100.0)).floor() as i32;
            let last = (viewport.bottom / Pt(100.0)).ceil() as i32;
            for row in first.max(0)..last.min(10) {
                content.place(
                    Pt(0.0),
                    Pt(row as f32 * 100.0),
                    leaf::<Cmd>(Pt(10.0), Pt(10.0)).overlay(HOST, |_, _: Rect| Vec::new()),
                );
            }
            content.realize(arena, viewport)
        }
    }

    let arena = Arena::default();

    let mut widget = LazyProducer.realize(
        &arena,
        Rect::from_xywh(Pt(0.0), Pt(200.0), Pt(100.0), Pt(200.0)),
    );
    let overlays = widget.overlays();
    assert_eq!(overlays.len(), 2);
    assert_eq!(
        overlays[0].anchor,
        Rect::from_xywh(Pt(0.0), Pt(200.0), Pt(10.0), Pt(10.0))
    );
    assert_eq!(
        overlays[1].anchor,
        Rect::from_xywh(Pt(0.0), Pt(300.0), Pt(10.0), Pt(10.0))
    );

    let mut widget = LazyProducer.realize(&arena, Rect::default());
    assert!(widget.overlays().is_empty());
}

#[test]
fn scroll_carries_anchors_by_the_scroll_offset() {
    use crate::{
        constraints::Constraints, scroll::ScrollCommand, scroll::ScrollView, store::Store,
        ui::UiCtx, View,
    };

    struct Tall;
    impl View for Tall {
        type Command = Cmd;
        fn perform(
            &mut self,
            _store: &mut Store,
            _ui: &UiCtx,
            _command: Cmd,
            _fx: &mut crate::effect::Effects<'_, Cmd>,
        ) {
        }
        fn display<'a>(
            &'a self,
            arena: &'a Arena,
            _store: &'a Store,
            _ui: &'a UiCtx,
        ) -> impl crate::layout::Layout<'a, Cmd> + crate::layout::LayoutValue + 'a {
            use crate::layout::LayoutExt as _;
            // A 500px column whose only child sits at 300.
            crate::layout::Column::new(arena)
                .child(crate::layout::spacer(Pt(0.0), Pt(300.0)))
                .child(crate::layout::fixed(
                    leaf::<Cmd>(Pt(10.0), Pt(10.0)).overlay(HOST, |_, _: Rect| Vec::new()),
                ))
                .height(Pt(500.0))
                .fill_width()
        }
    }

    let arena = Arena::default();
    let store = Store::default();
    let ui = UiCtx::dont_use_too_slow();
    let mut view = ScrollView::new(Tall);
    {
        let mut batch = crate::effect::Batch::new();
        view.perform(
            &mut store.clone(),
            &ui,
            ScrollCommand::SetScrollY(Pt(120.0)),
            &mut batch.effects(),
        );
    }
    let mut widget = crate::layout::Layout::layout(
        view.display(&arena, &store, &ui),
        &arena,
        Constraints {
            min: Size::default(),
            max: Size::new(Pt(100.0), Pt(200.0)),
        },
    )
    .realize(&arena, Rect::from_wh(Pt(100.0), Pt(200.0)));

    let overlays = widget.overlays();
    assert_eq!(overlays.len(), 1);

    assert_eq!(
        overlays[0].anchor,
        Rect::from_xywh(Pt(0.0), Pt(180.0), Pt(10.0), Pt(10.0))
    );
}
