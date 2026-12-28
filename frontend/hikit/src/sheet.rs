// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The modal SHEET's typographic pieces, beside the chrome they
//! operate on (`SheetChrome`): the one boxed surface the design
//! keeps, the ramp/mono text styles and the key-hint footer — shared
//! by the jump sheet, the folder picker and the palette (the set the
//! peeker's sheet module kept locally before).

use editor::theme::TypeRole;
use gfx::{Pt, Rect, Size};
use imba::{
    arena::Arena,
    layout::{Insets, LayoutExt as _},
    ui::UiCtx,
};

use crate::chrome::SheetChrome;
use crate::ui::TextStyle;

/// THE one boxed surface the design keeps: a centered sheet — flat
/// fill, hairline border, soft radius, soft drop shadow. The page
/// behind dims nothing.
#[derive(Clone)]
pub struct Sheet(pub SheetChrome);

impl Sheet {
    /// The sheet's width in a window `room` wide: its own width, or
    /// the window less a gutter each side.
    pub fn width_in(&self, room: Size) -> Pt {
        self.0
            .width
            .min(room.width - 2.0 * self.0.gutter)
            .max(Pt(0.5))
    }

    /// The tallest the sheet may grow in `room`.
    pub fn max_height_in(&self, room: Size) -> Pt {
        (room.height - self.0.top - self.0.bottom).max(Pt(0.5))
    }

    /// The sheet's rect for content `size`, centered under the top.
    pub fn rect_in(&self, room: Size, size: Size) -> Rect {
        Rect::from_xywh(
            ((room.width - size.width) * 0.5).max(Pt(0.0)),
            self.0.top,
            size.width,
            size.height,
        )
    }

    /// The fill and border, under the content it decorates.
    pub fn wrap<'a, Command: 'a>(
        &self,
        inner: impl imba::thunk_ext::ThunkExt<'a, Command> + 'a,
    ) -> impl imba::Thunk<'a, Command> + 'a {
        crate::ui::Surface::bordered(self.0.fill.0, self.0.border.0)
            .radius(self.0.radius)
            .wrap(inner)
    }

    /// The soft drop shadow, painted by whatever stands BEHIND the
    /// sheet — the sheet's own box clips what it paints.
    pub fn shadow_painter(
        &self,
        sheet: Rect,
    ) -> impl Fn(&Arena, &gfx::Canvas<'_>, gfx::Grid, Rect) {
        let chrome = self.0.clone();
        move |_arena, canvas, grid, _rect| {
            if chrome.shadow_blur <= Pt::ZERO {
                return;
            }
            // A CSS blur radius is twice the gaussian's sigma.
            canvas.draw_blurred_round_rect(
                grid.rect(sheet.with_offset((Pt::ZERO, chrome.shadow_dy))),
                grid.length(chrome.radius),
                grid.length(chrome.radius),
                grid.length(chrome.shadow_blur * 0.5),
                chrome.shadow.0,
            );
        }
    }
}

impl Sheet {
    /// `content` standing on this sheet in the window: see
    /// [`Standing`]. A press beside the sheet answers `close()`.
    pub fn stand<L, F>(self, content: L, close: F) -> Standing<L, F> {
        Standing {
            sheet: self,
            content,
            close,
            max_width: Pt::MAX,
            full_height: false,
        }
    }
}

/// Content standing on a [`Sheet`] in a window. The layout takes the
/// whole room it is offered. The content is laid at the sheet's
/// width and its own height, up to the tallest the sheet may grow,
/// and placed centered under the window's top on the sheet's
/// surface. A press on the sheet stays on the sheet; a press beside
/// it answers the close command. The shadow is painted behind.
pub struct Standing<L, F> {
    sheet: Sheet,
    content: L,
    close: F,
    max_width: Pt,
    full_height: bool,
}

impl<L, F> Standing<L, F> {
    /// The sheet is at most `width` wide.
    pub fn max_width(mut self, width: Pt) -> Self {
        self.max_width = width;
        self
    }

    /// The sheet is as tall as it may grow, whatever the content's
    /// own height.
    pub fn full_height(mut self) -> Self {
        self.full_height = true;
        self
    }
}

impl<L, F> imba::layout::LayoutValue for Standing<L, F> {}

impl<'a, Command: 'a, L, F> imba::layout::Layout<'a, Command> for Standing<L, F>
where
    L: imba::layout::Layout<'a, Command> + 'a,
    F: Fn() -> Command + 'a,
{
    type Thunk = Stood<'a, L, F, L::Thunk>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: imba::constraints::Constraints,
    ) -> Stood<'a, L, F, L::Thunk> {
        let room = constraints.max;
        let width = self.sheet.width_in(room).min(self.max_width).max(Pt(0.5));
        let tallest = self.sheet.max_height_in(room);
        let content = self.content.measure(
            arena,
            imba::constraints::Constraints {
                min: Size::new(
                    width,
                    match self.full_height {
                        true => tallest,
                        false => Pt::ZERO,
                    },
                ),
                max: Size::new(width, tallest),
            },
        );
        Stood {
            layout: self,
            room,
            rect: self.sheet.rect_in(room, imba::Thunk::size(&content)),
            content,
        }
    }
}

/// A measured [`Standing`]: the layout, the window's room, the
/// sheet's rectangle in it and the content's thunk.
pub struct Stood<'a, L, F, T> {
    layout: &'a Standing<L, F>,
    room: Size,
    rect: gfx::Rect,
    content: T,
}

impl<'a, Command: 'a, L, F> imba::Thunk<'a, Command> for Stood<'a, L, F, L::Thunk>
where
    L: imba::layout::Layout<'a, Command> + 'a,
    F: Fn() -> Command + 'a,
{
    fn size(&self) -> Size {
        self.room
    }

    fn realize(self, arena: &'a Arena, viewport: gfx::Rect) -> imba::WidgetBox<'a, Command> {
        use imba::event::{Event, EventResult};
        use imba::thunk_ext::ThunkExt as _;
        let Stood {
            layout: Standing { sheet, close, .. },
            room,
            rect,
            content,
        } = self;
        let mut window = imba::container::container(arena, room);
        window.place(
            Pt(0.0),
            Pt(0.0),
            imba::leaf::leaf::<Command>(room.width, room.height)
                .event(move |_arena, event, _size| match event {
                    Event::MouseDown { .. } => EventResult::command(close()),
                    _ => EventResult::Ignored,
                })
                .paint_below(sheet.shadow_painter(rect)),
        );
        window.place(
            rect.left,
            rect.top,
            sheet
                .wrap(content)
                .event(|_arena, event, _size| match event {
                    Event::MouseDown { .. } => EventResult::handled(),
                    _ => EventResult::Ignored,
                }),
        );
        imba::Thunk::realize(window, arena, viewport)
    }
}

/// A chrome style at a ramp rung, in `color`.
pub fn styled(ui: &UiCtx, role: &TypeRole, color: gfx::Color) -> TextStyle {
    TextStyle {
        font: crate::fonts::role_font(ui, role),
        color,
        tracking: role.tracking,
        shaper: imba::layout::TextShaper::of(ui),
    }
}

/// The mono face at `size`, in `color` — keys and shortcuts.
pub fn mono(ui: &UiCtx, size: Pt, color: gfx::Color) -> TextStyle {
    TextStyle {
        font: crate::fonts::mono_font(ui, size),
        color,
        tracking: Pt::ZERO,
        shaper: imba::layout::TextShaper::of(ui),
    }
}

/// The footer's key hints — "↑↓ move   ⏎ run   esc close": each key
/// in the mono face, its word in the label's, the hints a fixed gap
/// apart on one baseline.
pub fn key_hints<'a, Command: 'a>(
    arena: &'a Arena,
    hints: &[(&str, &str)],
    key: &TextStyle,
    word: &TextStyle,
    gap: Pt,
) -> imba::layout::Row<'a, Command> {
    let mut row = imba::layout::Row::new(arena);
    for (index, (keys, verb)) in hints.iter().enumerate() {
        let lead = match index {
            0 => Pt::ZERO,
            _ => gap,
        };
        row = row
            .child_by_baseline(crate::ui::text(key, *keys).pad_insets(Insets {
                left: lead,
                ..Default::default()
            }))
            .child_by_baseline(crate::ui::text(word, format!(" {verb}")));
    }
    row
}
