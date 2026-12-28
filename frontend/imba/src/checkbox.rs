// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Paint, PaintCap, PathBuilder, Pt, Rect};

use crate::{event::Event, event::EventResult, leaf::leaf, thunk_ext::ThunkExt, Thunk};

#[derive(Clone, Copy, Default)]
pub struct CheckboxStyle {
    pub size: Pt,
    pub radius: Pt,
    pub stroke: Pt,
    pub border: gfx::Color,
    pub fill: gfx::Color,
    pub check: gfx::Color,
}

#[derive(Clone)]
pub enum CheckboxCommand {
    Toggle,
}

impl std::fmt::Display for CheckboxCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckboxCommand::Toggle => out.write_str("checkbox toggle"),
        }
    }
}

pub fn checkbox<'a>(checked: bool, style: CheckboxStyle) -> impl Thunk<'a, CheckboxCommand> + 'a {
    let size = style.size;
    leaf::<CheckboxCommand>(size, size)
        .paint_instead(move |_arena, canvas, grid, rect| {
            let radius = grid.length(style.radius);
            let stroke = grid.length(style.stroke);
            let rect = grid.rect(Rect::from_xywh(rect.left, rect.top, size, size));
            let size = rect.width();
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            if checked {
                paint.set_color(style.fill);
                canvas.draw_round_rect(rect, radius, radius, &paint);
                paint.set_color(style.check);
                paint.set_style(gfx::PaintStyle::Stroke);
                paint.set_stroke_width(stroke);
                paint.set_stroke_cap(PaintCap::Round);
                let mut tick = PathBuilder::new();
                tick.move_to((rect.left + size * 0.26, rect.top + size * 0.55));
                tick.line_to((rect.left + size * 0.44, rect.top + size * 0.72));
                tick.line_to((rect.left + size * 0.76, rect.top + size * 0.30));
                canvas.draw_path(&tick.detach(), &paint);
            } else {
                paint.set_color(style.border);
                paint.set_style(gfx::PaintStyle::Stroke);
                paint.set_stroke_width(stroke);
                canvas.draw_round_rect(
                    Rect::from_xywh(
                        rect.left + stroke * 0.5,
                        rect.top + stroke * 0.5,
                        size - stroke,
                        size - stroke,
                    ),
                    radius,
                    radius,
                    &paint,
                );
            }
        })
        .event(|_arena, event, _size| match event {
            Event::MouseDown { .. } => EventResult::command(CheckboxCommand::Toggle),
            _ => EventResult::Ignored,
        })
}
