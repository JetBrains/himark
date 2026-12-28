// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Pt, Rect, Size};

use crate::{
    arena::{Arena, ArenaVec},
    event::{Event, EventResult},
    overlay::Overlay,
    Thunk, ThunkBox, Widget, WidgetBox,
};

pub struct Container<'a, Command> {
    arena: &'a Arena,
    size: Size,
    children: ArenaVec<'a, (Pt, Pt, ThunkBox<'a, Command>)>,
}

pub fn container<'a, Command: 'a>(arena: &'a Arena, size: Size) -> Container<'a, Command> {
    Container::new(arena, size)
}

impl<'a, Command: 'a> Container<'a, Command> {
    pub fn new(arena: &'a Arena, size: Size) -> Container<'a, Command> {
        Container {
            arena,
            size,
            children: arena.vec(0),
        }
    }

    pub fn place<Child>(&mut self, x: Pt, y: Pt, child: Child)
    where
        Child: Thunk<'a, Command> + 'a,
    {
        self.place_boxed(x, y, child.boxed(self.arena));
    }

    pub fn place_boxed(&mut self, x: Pt, y: Pt, child: ThunkBox<'a, Command>) {
        self.children.push((x, y, child));
    }

    pub fn wrap_realized<W, F>(self, wrap: F) -> impl Thunk<'a, Command> + 'a
    where
        W: Widget<'a, Command> + 'a,
        F: FnOnce(RealizedContainer<'a, Command>) -> W + 'a,
    {
        ContainerWrap {
            container: self,
            wrap,
        }
    }

    pub fn realize_into(self, viewport: Rect) -> RealizedContainer<'a, Command> {
        let arena = self.arena;
        let mut realized = RealizedContainer {
            arena,
            size: self.size,
            children: arena.vec(self.children.len()),
            overlays: Vec::new(),
        };
        for (x, y, thunk) in self.children {
            realized.place_realized(x, y, thunk, viewport);
        }
        realized
    }
}

impl<'a, Command: 'a> Thunk<'a, Command> for Container<'a, Command> {
    fn first_baseline(&self) -> Option<Pt> {
        // Propagate the TOPMOST placed line (Compose merges
        // FirstBaseline with min), offset by the child's placement.
        self.children
            .iter()
            .filter_map(|(_, y, child)| child.first_baseline().map(|line| line + *y))
            .fold(None, |best, line| {
                Some(match best {
                    Some(best) if best <= line => best,
                    _ => line,
                })
            })
    }

    fn size(&self) -> Size {
        self.size
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        WidgetBox::new(arena, self.realize_into(viewport))
    }
}

struct ContainerWrap<'a, Command, F> {
    container: Container<'a, Command>,
    wrap: F,
}

impl<'a, Command: 'a, W, F> Thunk<'a, Command> for ContainerWrap<'a, Command, F>
where
    W: Widget<'a, Command> + 'a,
    F: FnOnce(RealizedContainer<'a, Command>) -> W + 'a,
{
    fn size(&self) -> Size {
        self.container.size
    }

    fn first_baseline(&self) -> Option<Pt> {
        self.container.first_baseline()
    }

    fn realize(self, arena: &'a Arena, viewport: Rect) -> WidgetBox<'a, Command> {
        let ContainerWrap { container, wrap } = self;
        WidgetBox::new(arena, (wrap)(container.realize_into(viewport)))
    }
}

pub struct RealizedContainer<'a, Command> {
    arena: &'a Arena,
    size: Size,

    children: ArenaVec<'a, Child<'a, Command>>,
    overlays: Vec<Overlay<'a, Command>>,
}

struct Child<'a, Command> {
    rect: Rect,
    widget: WidgetBox<'a, Command>,
}

impl<'a, Command: 'a> RealizedContainer<'a, Command> {
    pub(crate) fn place_realized(
        &mut self,
        x: Pt,
        y: Pt,
        thunk: ThunkBox<'a, Command>,
        viewport: Rect,
    ) {
        let size = thunk.size();
        let rect = Rect::from_xywh(x, y, size.width, size.height);

        let child_viewport = viewport_for_child(viewport, rect).unwrap_or_default();
        let mut widget = thunk.realize(self.arena, child_viewport);

        let mut overlays = widget.overlays();
        for overlay in &mut overlays {
            overlay.translate(x, y);
        }
        self.overlays.append(&mut overlays);

        self.children.push(Child { rect, widget });
    }

    pub fn route_to(
        &self,
        index: usize,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        match self.children.get(index) {
            Some(child) => child.handle_event(arena, event, viewport),
            None => EventResult::Ignored,
        }
    }
}

impl<'a, Command> Widget<'a, Command> for RealizedContainer<'a, Command> {
    fn size(&self) -> Size {
        self.size
    }

    fn overlays(&mut self) -> Vec<Overlay<'a, Command>> {
        std::mem::take(&mut self.overlays)
    }

    fn layout_data<'w>(
        &'w mut self,
        target: crate::focus::SeatKey,
    ) -> crate::focus::LayoutData<'w, Command>
    where
        'a: 'w,
    {
        let mut folded = crate::focus::LayoutData::default();
        for child in self.children.iter_mut().rev() {
            let rect = child.rect;
            folded = folded.merge_over(
                child
                    .widget
                    .layout_data(target)
                    .translated(rect.left, rect.top),
            );
        }
        folded
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::Paint { .. }
            | Event::AnimationClock { .. }
            | Event::Settle
            | Event::ThemeChanged => {
                let mut merged = EventResult::Ignored;
                for child in self.children.iter() {
                    merged = merged.merge(child.handle_event(arena, event, viewport));
                }
                merged
            }

            Event::HitTest { point, miss, mods } => {
                // Top-down, and the OUTCOME is the hit test: the
                // first child whose dispatch answers a contained ask
                // owns the pointer; everything after it (and every
                // child the point lies outside) hears the miss. No
                // parallel probe — the hover road falls through
                // exactly where the click road does.
                let mut claimed = *miss;
                let mut merged = EventResult::Ignored;
                for child in self.children.iter().rev() {
                    let asked = !claimed && child.rect.contains(*point);
                    let event = Event::HitTest {
                        point: *point,
                        miss: !asked,
                        mods: *mods,
                    };
                    let result = child.handle_event(arena, &event, viewport);
                    claimed = claimed || (asked && !matches!(result, EventResult::Ignored));
                    merged = merged.merge(result);
                }
                merged
            }
            _ => {
                for child in self.children.iter().rev() {
                    let result = child.handle_event(arena, event, viewport);
                    if !matches!(result, EventResult::Ignored) {
                        return result;
                    }
                }

                EventResult::Ignored
            }
        }
    }
}

impl<Command> Child<'_, Command> {
    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::Paint { .. } => {
                let Some(child_viewport) = viewport_for_child(viewport, self.rect) else {
                    return EventResult::handled();
                };
                let (canvas, grid, focused) = match event {
                    Event::Paint {
                        canvas,
                        grid,
                        focused,
                    } => (*canvas, *grid, *focused),
                    _ => unreachable!(),
                };
                // The child paints from its own origin: the canvas
                // moves by whole pixels, and the child's grid keeps
                // the exact place in the window.
                let child_grid = grid.translated(self.rect.left, self.rect.top);
                canvas.save();
                canvas.translate(grid.x(self.rect.left), grid.y(self.rect.top));
                canvas.clip_rect(child_grid.rect(Rect::from_size(self.rect.size())), true);
                let result = self.widget.handle_event(
                    arena,
                    &Event::Paint {
                        canvas,
                        grid: child_grid,
                        focused,
                    },
                    child_viewport,
                );
                canvas.restore();
                result.reveal_translated(self.rect.left, self.rect.top)
            }
            Event::MouseDown { point, .. } | Event::Scroll { point, .. } => {
                if std::env::var_os("IMBA_TRACE_ROUTE").is_some() {
                    eprintln!(
                        "[route] {} at {:?} vs child rect {:?} -> {}",
                        if matches!(event, Event::Scroll { .. }) {
                            "scroll"
                        } else {
                            "down"
                        },
                        point,
                        self.rect,
                        if self.rect.contains(*point) {
                            "IN"
                        } else {
                            "out"
                        },
                    );
                }
                if !self.rect.contains(*point) {
                    return EventResult::Ignored;
                }
                let event = event.translated(-self.rect.left, -self.rect.top);
                self.widget
                    .handle_event(arena, &event, self.child_viewport(viewport))
                    .reveal_translated(self.rect.left, self.rect.top)
            }

            Event::MouseDrag { .. }
            | Event::MouseUp { .. }
            | Event::MouseMove { .. }
            | Event::HitTest { .. } => {
                let event = event.translated(-self.rect.left, -self.rect.top);
                self.widget
                    .handle_event(arena, &event, self.child_viewport(viewport))
                    .reveal_translated(self.rect.left, self.rect.top)
            }

            _ => self
                .widget
                .handle_event(arena, event, self.child_viewport(viewport))
                .reveal_translated(self.rect.left, self.rect.top),
        }
    }

    fn child_viewport(&self, viewport: Rect) -> Rect {
        viewport_for_child(viewport, self.rect).unwrap_or_default()
    }
}

pub fn viewport_for_child(viewport: Rect, child: Rect) -> Option<Rect> {
    let left = viewport.left.max(child.left);
    let top = viewport.top.max(child.top);
    let right = viewport.right.min(child.right);
    let bottom = viewport.bottom.min(child.bottom);
    if left >= right || top >= bottom {
        return None;
    }

    Some(Rect::from_xywh(
        left - child.left,
        top - child.top,
        right - left,
        bottom - top,
    ))
}
