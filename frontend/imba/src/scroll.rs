// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::ui::UiCtx;
use std::marker::PhantomData;

use gfx::{Canvas, Color, Paint, Pt, Rect, Size};

use crate::{
    arena::Arena,
    constraints::Constraints,
    event::{Event, EventResult},
    store::Store,
    Thunk, View, Widget,
};

#[derive(Clone, Copy, Default)]
pub struct ScrollbarStyle {
    pub color: Color,
    pub width: Pt,

    pub margin: Pt,
    pub radius: Pt,
    pub min_knob: Pt,

    pub track_inset: Pt,
}

#[derive(Clone)]
pub struct ScrollView<Content> {
    content: Content,
    scroll_y: Pt,

    /// The horizontal offset. It stays zero unless `pans` is set.
    scroll_x: Pt,

    /// The scroll pans: it puts no limit on the width of the content,
    /// and a horizontal scroll moves the content sideways.
    pans: bool,

    glide: Option<Glide>,

    /// A live knob drag: the pointer's offset within the knob at the
    /// grab. While set, drags steer the scroll instead of the content.
    drag: Option<Pt>,

    surface: crate::event::ScrollSurfaceId,
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub struct Glide {
    target: Pt,
    last: Option<crate::anim::AnimationClock>,
}

#[derive(Clone)]
pub enum ScrollCommand<ContentCommand> {
    Content(ContentCommand),
    SetScrollY(Pt),

    SetScrollX(Pt),

    GlideTo(Pt),

    JumpTo(Pt),

    GlideStep(Pt, crate::anim::AnimationClock),

    /// A press on the knob (or the track: the knob jumps under the
    /// pointer first) arms dragging with the given grab offset.
    BeginKnobDrag {
        scroll_y: Pt,
        grab: Pt,
    },
    EndKnobDrag,
}

impl<C: std::fmt::Display> std::fmt::Display for ScrollCommand<C> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScrollCommand::Content(command) => command.fmt(out),
            ScrollCommand::SetScrollY(_) => out.write_str("scroll set"),
            ScrollCommand::SetScrollX(_) => out.write_str("scroll pan"),
            ScrollCommand::GlideTo(_) => out.write_str("scroll glide"),
            ScrollCommand::JumpTo(_) => out.write_str("scroll jump"),
            ScrollCommand::GlideStep(..) => out.write_str("scroll glide step"),
            ScrollCommand::BeginKnobDrag { .. } => out.write_str("scroll knob drag"),
            ScrollCommand::EndKnobDrag => out.write_str("scroll knob release"),
        }
    }
}

pub(crate) struct ScrollWidget<ContentThunk, ContentCommand> {
    content: ContentThunk,
    viewport: Size,
    scroll_y: Pt,
    scroll_x: Pt,

    /// The extent of the horizontal axis. Zero when the scroll does
    /// not pan.
    max_pan: Pt,
    glide: Option<Glide>,
    drag: Option<Pt>,
    scrollbar: ScrollbarStyle,
    surface: crate::event::ScrollSurfaceId,
    _command: PhantomData<fn() -> ContentCommand>,
}

impl<'a, ContentThunk, ContentCommand: 'a> Thunk<'a, ScrollCommand<ContentCommand>>
    for ScrollWidget<ContentThunk, ContentCommand>
where
    ContentThunk: Thunk<'a, ContentCommand> + 'a,
{
    fn size(&self) -> Size {
        self.viewport
    }

    fn realize(
        self,
        arena: &'a Arena,
        _viewport: Rect,
    ) -> crate::WidgetBox<'a, ScrollCommand<ContentCommand>> {
        let ScrollWidget {
            content,
            viewport,
            scroll_y,
            scroll_x,
            max_pan,
            glide,
            drag,
            scrollbar,
            surface,
            ..
        } = self;

        let content = content.realize(
            arena,
            Rect::from_xywh(scroll_x, scroll_y, viewport.width, viewport.height),
        );
        crate::WidgetBox::new(
            arena,
            RealizedScroll {
                content,
                viewport,
                scroll_y,
                scroll_x,
                max_pan,
                glide,
                drag,
                scrollbar,
                surface,
            },
        )
    }
}

pub(crate) struct RealizedScroll<'a, ContentCommand> {
    content: crate::WidgetBox<'a, ContentCommand>,
    viewport: Size,
    scroll_y: Pt,
    scroll_x: Pt,

    /// The extent of the horizontal axis. Zero when the scroll does
    /// not pan.
    max_pan: Pt,
    glide: Option<Glide>,
    drag: Option<Pt>,
    scrollbar: ScrollbarStyle,
    surface: crate::event::ScrollSurfaceId,
}

/// The knob's geometry this frame — present only when there is
/// something to scroll.
struct KnobBand {
    top: Pt,
    height: Pt,
    knob_height: Pt,
    knob_y: Pt,
    max_scroll: Pt,
}

impl KnobBand {
    /// The scroll position that puts the knob's top at `knob_y`.
    fn scroll_at(&self, knob_y: Pt) -> Pt {
        let travel = self.height - self.knob_height;
        if travel <= Pt(0.0) {
            return Pt(0.0);
        }
        ((knob_y - self.top) / travel * self.max_scroll).clamp(Pt(0.0), self.max_scroll)
    }
}

/// Extra reach LEFT of the knob so the 4px lane is grabbable; the
/// stripe lane sits well further in (its own inset), untouched.
const KNOB_GRAB_SLOP: Pt = Pt(2.0);

const GLIDE_TAU_MS: f32 = 25.0;

const GLIDE_EPSILON: Pt = Pt(0.25);

impl<Content> ScrollView<Content> {
    pub fn new(content: Content) -> Self {
        Self {
            content,
            scroll_y: Pt(0.0),
            scroll_x: Pt(0.0),
            pans: false,
            glide: None,
            drag: None,
            surface: crate::event::ScrollSurfaceId::mint(),
        }
    }

    /// A scroll that also pans. The content gets no width limit and
    /// answers its own width, at least the width of the viewport.
    pub fn panning(content: Content) -> Self {
        Self {
            pans: true,
            ..Self::new(content)
        }
    }

    pub fn scroll_x(&self) -> Pt {
        self.scroll_x
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    pub fn content_mut(&mut self) -> &mut Content {
        &mut self.content
    }

    pub fn scroll_y(&self) -> Pt {
        self.scroll_y
    }

    /// Programmatic placement (constructor restores, tail pins,
    /// navigation). Content that anchors its viewport re-observes
    /// the top on its next traversal — Paint, or the settle pulse a
    /// mutating command raises (docs/editor/viewport-preservation.md §3.1).
    pub fn set_scroll_y(&mut self, scroll_y: Pt) {
        self.scroll_y = scroll_y.max(Pt(0.0));
        self.glide = None;
    }
}

impl<Content> View for ScrollView<Content>
where
    Content: View,
    Content::Command: Send + 'static,
{
    type Command = ScrollCommand<Content::Command>;

    fn destroy(&mut self, store: &mut Store, fx: &mut crate::effect::Effects<'_, Self::Command>) {
        fx.scope(ScrollCommand::Content, |fx| self.content.destroy(store, fx))
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            ScrollCommand::Content(command) => fx.scope(ScrollCommand::Content, |fx| {
                self.content.perform(store, ui, command, fx)
            }),
            ScrollCommand::SetScrollY(scroll_y) => {
                self.scroll_y = scroll_y.max(Pt(0.0));
                // The content is not told: it RE-OBSERVES on the
                // settle pulse this raise triggers — the pulse runs
                // before any later batch, so a door never anchors on
                // a top older than this move (docs §3.1).
                fx.settle();

                self.glide = None;
            }
            // The display clamps the offset to the extent of the frame.
            ScrollCommand::SetScrollX(scroll_x) => {
                self.scroll_x = scroll_x.max(Pt(0.0));
            }
            ScrollCommand::JumpTo(target) => {
                if std::env::var_os("IMBA_TRACE_ROUTE").is_some() {
                    eprintln!("[scrolled] JumpTo({target}) PERFORMED");
                }
                self.scroll_y = target.max(Pt(0.0));
                fx.settle();

                self.glide = None;
            }
            ScrollCommand::GlideTo(target) => {
                let last = self.glide.and_then(|glide| glide.last);
                self.glide = Some(Glide {
                    target: target.max(Pt(0.0)),
                    last,
                });
            }
            ScrollCommand::GlideStep(next, now) => {
                self.scroll_y = next.max(Pt(0.0));
                fx.settle();
                if let Some(glide) = &mut self.glide {
                    glide.last = Some(now);
                    if (glide.target - self.scroll_y).abs() <= GLIDE_EPSILON {
                        self.scroll_y = glide.target.max(Pt(0.0));
                        self.glide = None;
                    }
                }
            }
            ScrollCommand::BeginKnobDrag { scroll_y, grab } => {
                self.scroll_y = scroll_y.max(Pt(0.0));
                fx.settle();
                self.drag = Some(grab);
                self.glide = None;
            }
            ScrollCommand::EndKnobDrag => {
                self.drag = None;
            }
        }
    }

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> crate::focus::FocusData<'w, Self::Command> {
        self.content
            .focus_data(store, ui)
            .map(ScrollCommand::Content)
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        ScrollLayout {
            content: crate::layout::LayoutBox::new(arena, self.content.display(arena, store, ui)),
            pans: self.pans,
            scroll_y: self.scroll_y,
            scroll_x: self.scroll_x,
            glide: self.glide,
            drag: self.drag,
            scrollbar: ui.get::<ScrollbarStyle>().copied().unwrap_or_default(),
            surface: self.surface,
        }
    }
}

/// The scroll takes the whole offered size as its viewport and lays
/// the content with the scrolled axes open: the floor is the
/// viewport, so short content still fills the pane.
struct ScrollLayout<ContentLayout> {
    content: ContentLayout,
    pans: bool,
    scroll_y: Pt,
    scroll_x: Pt,
    glide: Option<Glide>,
    drag: Option<Pt>,
    scrollbar: ScrollbarStyle,
    surface: crate::event::ScrollSurfaceId,
}

impl<ContentLayout> crate::layout::LayoutValue for ScrollLayout<ContentLayout> {}

impl<'a, ContentCommand: 'a, ContentLayout> crate::layout::Layout<'a, ScrollCommand<ContentCommand>>
    for ScrollLayout<ContentLayout>
where
    ContentLayout: crate::layout::Layout<'a, ContentCommand> + 'a,
{
    type Thunk = crate::ThunkBox<'a, ScrollCommand<ContentCommand>>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> crate::ThunkBox<'a, ScrollCommand<ContentCommand>> {
        let viewport = constraints.max;
        let content = self.content.measure(
            arena,
            match self.pans {
                true => Constraints {
                    min: Size::new(viewport.width, viewport.height),
                    max: Size::new(Pt::MAX, Pt::MAX),
                },
                false => Constraints {
                    min: Size::new(Pt(0.0), viewport.height),
                    max: Size::new(viewport.width, Pt::MAX),
                },
            },
        );
        let max_scroll = (content.size().height - viewport.height).max(Pt(0.0));
        let max_pan = match self.pans {
            true => (content.size().width - viewport.width).max(Pt(0.0)),
            false => Pt(0.0),
        };

        crate::ThunkBox::new(
            arena,
            ScrollWidget {
                content,
                viewport,
                scroll_y: self.scroll_y.clamp(Pt(0.0), max_scroll),
                scroll_x: self.scroll_x.clamp(Pt(0.0), max_pan),
                max_pan,
                glide: self.glide.map(|glide| Glide {
                    target: glide.target.clamp(Pt(0.0), max_scroll),
                    last: glide.last,
                }),
                drag: self.drag,
                scrollbar: self.scrollbar,
                surface: self.surface,
                _command: PhantomData,
            },
        )
    }
}

impl<'a, ContentCommand: 'a> Widget<'a, ScrollCommand<ContentCommand>>
    for RealizedScroll<'a, ContentCommand>
{
    fn size(&self) -> Size {
        self.viewport
    }

    fn overlays(&mut self) -> Vec<crate::overlay::Overlay<'a, ScrollCommand<ContentCommand>>> {
        let mut overlays = self.content.overlays();
        for overlay in &mut overlays {
            overlay.translate(-self.scroll_x, -self.scroll_y);
        }
        crate::overlay::map_overlays(overlays, &ScrollCommand::Content)
    }

    fn layout_data<'w>(
        &'w mut self,
        target: crate::focus::SeatKey,
    ) -> crate::focus::LayoutData<'w, ScrollCommand<ContentCommand>>
    where
        'a: 'w,
    {
        let (scroll_x, scroll_y) = (self.scroll_x, self.scroll_y);
        let viewport = self.viewport;
        self.content
            .layout_data(target)
            .translated(-scroll_x, -scroll_y)
            .clipped(Rect::from_wh(viewport.width, viewport.height))
            .map(ScrollCommand::Content)
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<ScrollCommand<ContentCommand>> {
        match event {
            Event::Paint { .. } => self.paint(arena, event),
            Event::MouseDown { .. } => self.mouse_down(arena, event),

            // A live knob drag steers the scroll; the content never
            // sees the pointer until the release lands.
            Event::MouseDrag { point, .. } if self.drag.is_some() => {
                let grab = self.drag.expect("guarded above");
                match self.knob() {
                    Some(band) => EventResult::command(ScrollCommand::SetScrollY(
                        band.scroll_at(point.y - grab),
                    )),
                    None => EventResult::handled(),
                }
            }
            Event::MouseUp { .. } if self.drag.is_some() => {
                EventResult::command(ScrollCommand::EndKnobDrag)
            }

            Event::MouseDrag { .. }
            | Event::MouseUp { .. }
            | Event::MouseMove { .. }
            | Event::HitTest { .. } => {
                let event = event.translated(self.scroll_x, self.scroll_y);
                self.content
                    .handle_event(arena, &event, self.content_viewport())
                    .map(ScrollCommand::Content)
            }
            Event::Scroll {
                point,
                delta_x,
                delta_y,
                gesture,
            } => {
                let forwarded = Event::Scroll {
                    point: *point,
                    delta_x: *delta_x,
                    delta_y: *delta_y,
                    gesture,
                }
                .translated(self.scroll_x, self.scroll_y);
                let inner = self
                    .content
                    .handle_event(arena, &forwarded, self.content_viewport())
                    .map(ScrollCommand::Content);
                if !matches!(inner, EventResult::Ignored) {
                    return self.reveal_intercepted(inner);
                }
                // IMBA_TRACE_SCROLL is the PER-EVENT half of the route
                // trace: one line per scroller per scroll — readable,
                // where IMBA_TRACE_ROUTE's clock lines flood per frame.
                if std::env::var_os("IMBA_TRACE_SCROLL").is_some()
                    || std::env::var_os("IMBA_TRACE_ROUTE").is_some()
                {
                    eprintln!(
                        "[scrollview] content h {} viewport h {} y {} glide {:?} owned_by_other {} owned_by {} d({delta_x},{delta_y})",
                        self.content.size().height,
                        self.viewport.height,
                        self.scroll_y,
                        self.glide.map(|glide| glide.target),
                        gesture.owned_by_other(self.surface),
                        gesture.owned_by(self.surface),
                    );
                }
                if gesture.owned_by_other(self.surface) {
                    return EventResult::Ignored;
                }
                let max_scroll = (self.content.size().height - self.viewport.height).max(Pt(0.0));
                // One event moves one axis. A scroll that pans takes
                // the event with the larger horizontal delta for its
                // horizontal axis. Thus a vertical scroll never drifts
                // sideways.
                let across = delta_x.abs() > delta_y.abs();
                let sideways = across && self.max_pan > Pt(0.0);
                let extent = match sideways {
                    true => self.max_pan,
                    false => max_scroll,
                };
                if !gesture.owned_by(self.surface) {
                    if extent <= Pt(0.0) || (across && !sideways) {
                        return EventResult::Ignored;
                    }
                    let _ = gesture.claims(self.surface);
                }
                let (from, command): (Pt, fn(Pt) -> ScrollCommand<ContentCommand>) = match sideways
                {
                    true => (self.scroll_x, ScrollCommand::SetScrollX),
                    false => (self.scroll_y, ScrollCommand::SetScrollY),
                };
                let delta = match sideways {
                    true => *delta_x,
                    false => *delta_y,
                };
                let next = (from + delta).clamp(Pt(0.0), extent);
                match (next - from).abs() > Pt(0.05) {
                    true => EventResult::command(command(next)),

                    false => EventResult::handled(),
                }
            }
            Event::AnimationClock { now } => {
                let raw = self
                    .content
                    .handle_event(arena, event, self.content_viewport())
                    .map(ScrollCommand::Content);
                if std::env::var_os("IMBA_TRACE_ROUTE").is_some() {
                    let reveal = matches!(
                        &raw,
                        EventResult::Handled(handled) if handled.reveal.is_some()
                    );
                    eprintln!("[scrolled] clock ran: inner reveal? {reveal}");
                }
                let inner = self.reveal_intercepted(raw);

                match self.glide {
                    Some(glide) if (glide.target - self.scroll_y).abs() > GLIDE_EPSILON => {
                        let dt = glide
                            .last
                            .map(|last| now.millis_since(last))
                            .unwrap_or(16.0)
                            .clamp(1.0, 200.0) as f32;
                        let factor = 1.0 - (-dt / GLIDE_TAU_MS).exp();
                        let mut next = self.scroll_y + (glide.target - self.scroll_y) * factor;

                        let remaining = glide.target - next;
                        if remaining.abs() > self.viewport.height {
                            next = glide.target - self.viewport.height.copysign(remaining);
                        }
                        inner.merge(EventResult::command(ScrollCommand::GlideStep(next, *now)))
                    }
                    Some(glide) => inner.merge(EventResult::command(ScrollCommand::GlideStep(
                        glide.target,
                        *now,
                    ))),
                    None => inner,
                }
            }
            _ => self.reveal_intercepted(
                self.content
                    .handle_event(arena, event, self.content_viewport())
                    .map(ScrollCommand::Content),
            ),
        }
    }
}

impl<'a, ContentCommand: 'a> RealizedScroll<'a, ContentCommand> {
    fn paint(
        &self,
        arena: &Arena,
        event: &Event<'_>,
    ) -> EventResult<ScrollCommand<ContentCommand>> {
        let (canvas, grid, focused) = match event {
            Event::Paint {
                canvas,
                grid,
                focused,
            } => (*canvas, *grid, *focused),
            _ => unreachable!(),
        };

        // The offset may stand between two pixels; the content's
        // grid carries it exactly and the canvas moves by whole ones.
        let content_grid = grid.translated(-self.scroll_x, -self.scroll_y);
        canvas.save();
        canvas.clip_rect(grid.rect(Rect::from_size(self.viewport)), true);
        canvas.translate(grid.x(-self.scroll_x), grid.y(-self.scroll_y));
        let result = self
            .content
            .handle_event(
                arena,
                &Event::Paint {
                    canvas,
                    grid: content_grid,
                    focused,
                },
                self.content_viewport(),
            )
            .map(ScrollCommand::Content);
        canvas.restore();

        self.paint_scrollbar(canvas, grid);

        match result {
            EventResult::Ignored => EventResult::handled(),
            result => result,
        }
    }

    fn mouse_down(
        &self,
        arena: &Arena,
        event: &Event<'_>,
    ) -> EventResult<ScrollCommand<ContentCommand>> {
        let Event::MouseDown { point, .. } = event else {
            unreachable!()
        };
        if !Rect::from_size(self.viewport).contains(*point) {
            return EventResult::Ignored;
        }
        if let Some(command) = self.knob_grab(*point) {
            return EventResult::command(command);
        }
        let event = event.translated(self.scroll_x, self.scroll_y);
        self.content
            .handle_event(arena, &event, self.content_viewport())
            .map(ScrollCommand::Content)
    }

    fn knob(&self) -> Option<KnobBand> {
        let content_height = self.content.size().height;
        let max_scroll = (content_height - self.viewport.height).max(Pt(0.0));
        if max_scroll <= Pt(0.0) {
            return None;
        }
        let style = self.scrollbar;
        let top = style.track_inset;
        let height = (self.viewport.height - top * 2.0).max(Pt(0.5));
        let knob_height = (self.viewport.height / content_height * height)
            .clamp(style.min_knob.min(height), height);
        let knob_y = top + self.scroll_y / max_scroll * (height - knob_height);
        Some(KnobBand {
            top,
            height,
            knob_height,
            knob_y,
            max_scroll,
        })
    }

    fn knob_grab(&self, point: gfx::Point) -> Option<ScrollCommand<ContentCommand>> {
        let band = self.knob()?;
        if point.x < self.viewport.width - self.scrollbar.margin - KNOB_GRAB_SLOP {
            return None;
        }
        let on_knob = point.y >= band.knob_y && point.y < band.knob_y + band.knob_height;
        let (grab, scroll_y) = match on_knob {
            true => (point.y - band.knob_y, self.scroll_y),
            // A track press: the knob jumps under the pointer and the
            // drag is armed in the same grip.
            false => {
                let grab = band.knob_height * 0.5;
                (grab, band.scroll_at(point.y - grab))
            }
        };
        Some(ScrollCommand::BeginKnobDrag { scroll_y, grab })
    }

    /// The knob of the horizontal axis: a bar at the bottom edge. It
    /// shows the position. It takes no press.
    fn paint_pan_knob(&self, canvas: &Canvas<'_>, grid: gfx::Grid) {
        let content_width = self.content.size().width;
        let max_pan = self.max_pan;
        if max_pan > Pt(0.0) {
            let style = self.scrollbar;
            let left = style.track_inset;
            let width = (self.viewport.width - left * 2.0).max(Pt(0.5));
            let knob_width = (self.viewport.width / content_width * width)
                .clamp(style.min_knob.min(width), width);
            let knob_x = left + self.scroll_x / max_pan * (width - knob_width);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(style.color);
            canvas.draw_round_rect(
                grid.rect(Rect::from_xywh(
                    knob_x,
                    self.viewport.height - style.margin,
                    knob_width,
                    style.width,
                )),
                grid.length(style.radius),
                grid.length(style.radius),
                &paint,
            );
        }
    }

    fn paint_scrollbar(&self, canvas: &Canvas<'_>, grid: gfx::Grid) {
        self.paint_pan_knob(canvas, grid);
        let Some(band) = self.knob() else {
            return;
        };
        let style = self.scrollbar;
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(style.color);
        canvas.draw_round_rect(
            grid.rect(Rect::from_xywh(
                self.viewport.width - style.margin,
                band.knob_y,
                style.width,
                band.knob_height,
            )),
            grid.length(style.radius),
            grid.length(style.radius),
            &paint,
        );
    }

    fn reveal_intercepted(
        &self,
        result: EventResult<ScrollCommand<ContentCommand>>,
    ) -> EventResult<ScrollCommand<ContentCommand>> {
        let (reveal, carried) = match result {
            EventResult::Handled(crate::event::Handled {
                reveal: Some(reveal),
                commands,
                ..
            }) => (reveal, commands),
            result => return result,
        };
        let carry =
            move |outcome: EventResult<ScrollCommand<ContentCommand>>| match carried.is_empty() {
                true => outcome,
                false => EventResult::commands(carried).merge(outcome),
            };
        let rect = reveal.rect;
        let max_scroll = (self.content.size().height - self.viewport.height).max(Pt(0.0));

        let effective = self
            .glide
            .map(|glide| glide.target)
            .unwrap_or(self.scroll_y);
        let target = match reveal.placement {
            crate::event::Placement::EnsureVisible => crate::event::reveal_scroll_target(
                effective,
                self.viewport.height,
                rect.top,
                rect.bottom,
            )
            .clamp(Pt(0.0), max_scroll),

            // The rect's origin becomes the viewport's corner, exactly.
            crate::event::Placement::TopLeftAt => rect.top.clamp(Pt(0.0), max_scroll),
        };
        let distance = target - effective;
        if distance.abs() > GLIDE_EPSILON {
            let jump = match reveal.motion {
                crate::event::Motion::Jump => true,
                crate::event::Motion::Auto => distance.abs() <= self.viewport.height * 0.6,
            };
            if std::env::var_os("IMBA_TRACE_ROUTE").is_some() {
                eprintln!("[scrolled] intercepted reveal -> target {target} (jump {jump})");
            }
            return carry(match jump {
                true => EventResult::command(ScrollCommand::JumpTo(target)),
                false => EventResult::command(ScrollCommand::GlideTo(target)),
            });
        }
        if matches!(reveal.placement, crate::event::Placement::TopLeftAt) {
            // An exact placement is per-scroll business: satisfied
            // here, it must not leak into an outer scroll's anchor.
            return carry(EventResult::handled());
        }

        let lifted = Rect::from_ltrb(
            rect.left.clamp(Pt(0.0), self.viewport.width),
            (rect.top - target).clamp(Pt(0.0), self.viewport.height),
            rect.right.clamp(Pt(0.0), self.viewport.width),
            (rect.bottom - target).clamp(Pt(0.0), self.viewport.height),
        );
        carry(EventResult::reveal(crate::event::Reveal {
            rect: lifted,
            ..reveal
        }))
    }

    fn content_viewport(&self) -> Rect {
        Rect::from_xywh(
            self.scroll_x,
            self.scroll_y,
            self.viewport.width,
            self.viewport.height,
        )
    }
}
