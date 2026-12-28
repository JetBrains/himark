// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use gfx::Painter as _;

#[test]
fn the_diagram_paints_styled_nodes_and_labels() {
    let view = MermaidView::render("flowchart TD\n    A[alpha] --> B[beta]\n");
    assert!(view.is_diagram());
    let size = view.scaled(Pt(200.0));
    let grid = gfx::Grid {
        density: gfx::Density(2.0),
        origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
    };
    let pixels = grid.rect(gfx::Rect::from_wh(size.width, size.height));
    let (w, h) = (pixels.right.0 as i32, pixels.bottom.0 as i32);
    let mut surface = gfx_raster::raster_tuple((w, h)).expect("surface");
    let canvas = &surface.canvas();
    canvas.clear(gfx::Color::WHITE);
    let store = imba::store::Store::new();
    let ui = imba::ui::UiCtx::dont_use_too_slow();
    let arena = imba::arena::Arena::default();
    let widget = imba::layout::Layout::layout(
        imba::View::display(&view, &arena, &store, &ui),
        &arena,
        imba::constraints::Constraints {
            min: Size::default(),
            max: Size::new(Pt(200.0), Pt::MAX),
        },
    );
    let widget = imba::Thunk::realize(widget, &arena, gfx::Rect::from_wh(size.width, size.height));
    imba::Widget::handle_event(
        &widget,
        &arena,
        &imba::event::Event::Paint {
            focused: false,
            canvas,
            grid,
        },
        gfx::Rect::from_wh(size.width, size.height),
    );
    let image = surface.snapshot();
    let pixels = &image;
    let mut colors = std::collections::HashSet::new();
    let mut tinted = 0usize;
    let mut black = 0usize;
    for y in 0..h {
        for x in 0..w {
            let color = pixels.get_color((x, y));
            colors.insert((color.r() / 16, color.g() / 16, color.b() / 16));
            if color.b() > color.r().saturating_add(8) {
                tinted += 1;
            }
            if color.r() < 30 && color.g() < 30 && color.b() < 30 {
                black += 1;
            }
        }
    }
    let total = (w * h) as usize;
    assert!(
        colors.len() > 6,
        "a styled diagram has more than boxes: {} colors",
        colors.len()
    );
    assert!(
        tinted > total / 100,
        "node fills carry their themed tint: {tinted}/{total}"
    );
    assert!(
        black < total / 3,
        "not a wall of unstyled black: {black}/{total}"
    );
}
