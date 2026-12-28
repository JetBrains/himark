// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use gfx::Painter as _;

fn policy_store() -> Store {
    let mut store = Store::new();
    // Production stores carry the edge-installed diff policy; a bare
    // store degrades to ReplaceAll and every diff becomes one hunk.
    store.put(::editor::env::Differ(std::sync::Arc::new(myersdiff::Myers)));
    store
}

fn resolved(before: &str, after: &str) -> Cell {
    let mut store = policy_store();
    let ui = UiCtx::dont_use_too_slow();
    let (mut cell, _) = Cell::pending_diff(
        &store,
        DiffHeader {
            title: "sample.md".to_owned(),
            added: Some(1),
            removed: Some(1),
            uri: None,
        },
        Pt(640.0),
    );
    // The pair is BUILT off the UI thread in production (the handler
    // behind `BuildFileEditEffect`); here the test plays that part.
    let built = crate::file_edit::build_file_edit(
        "sample.md",
        &ahp_wire::client::FileEditContents {
            before: Some(before.to_owned()),
            after: Some(after.to_owned()),
        },
        &std::sync::Arc::new(editor::reparse::SyntaxLanguages::new()),
        &(std::sync::Arc::new(myersdiff::Myers) as std::sync::Arc<dyn ::editor::diff::DiffPolicy>),
        &store,
        &ui,
        &env::Themes::of(&store),
    );
    let mut batch = imba::effect::Batch::new();
    cell.perform(
        &mut store,
        &ui,
        CellCommand::ResolveDiff(Ok(built)),
        &mut batch.effects(),
    );
    // The resolve launches the before-cards build into the BACKGROUND_LAYOUT
    // (`BuildBeforeCardsEffect`); the app's worker runs it and lands
    // the command. Here the test plays the worker, synchronously.
    for command in pump_workshop(batch, &store) {
        let mut tail = imba::effect::Batch::new();
        cell.perform(&mut store, &ui, command, &mut tail.effects());
    }
    cell
}

/// Play the app's effect worker for the ONE effect these cells
/// launch: run each surviving `BuildBeforeCardsEffect` through its
/// real handler and answer the landed commands, lifted into the
/// cell's command type exactly as the engine would.
fn pump_workshop<R: 'static>(batch: imba::effect::Batch<R>, store: &Store) -> Vec<R> {
    use editor::before_inlay::{BuildBeforeCardsEffect, BuildBeforeCardsHandler};
    use imba::effect::EffectHandler as _;
    let background_layout = std::sync::Arc::new(editor::env::BackgroundLayout::new(
        imba::shape::FontWorld::new(),
        env::Themes::of(store),
    ));
    batch
        .surviving_launches()
        .into_iter()
        .filter_map(|effect| {
            let (payload, lift) = effect.into_payload().split();
            let effect = payload.downcast::<BuildBeforeCardsEffect>().ok()?;
            let background_layout = background_layout.clone();
            let command = imba::effect::block_on(Box::pin(async move {
                BuildBeforeCardsHandler(background_layout)
                    .handle(*effect)
                    .await
            }));
            lift(Box::new(command))
        })
        .collect()
}

/// The raster surfaces are in pixels: a 2x screen under a layout in
/// points.
fn raster_grid() -> gfx::Grid {
    gfx::Grid {
        density: gfx::Density(2.0),
        origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
    }
}

fn paint_cell(
    cell: &Cell,
    store: &Store,
    ui: &UiCtx,
    width: Pt,
    path: &str,
) -> (Pt, Vec<CellCommand>) {
    let arena = Arena::default();
    let thunk = imba::layout::Layout::layout(
        imba::View::display(cell, &arena, store, ui),
        &arena,
        Constraints {
            min: Size::default(),
            max: Size::new(width, Pt::MAX),
        },
    );
    let height = thunk.size().height;
    let viewport = Rect::from_wh(width, height);
    let widget = imba::Thunk::realize(thunk, &arena, viewport);
    let grid = raster_grid();
    let pixels = grid.rect(viewport);
    let mut surface =
        gfx_raster::raster_tuple((pixels.right.0 as i32, pixels.bottom.0.ceil() as i32 + 4))
            .expect("raster surface");
    let canvas = &surface.canvas();
    canvas.clear(gfx::Color::from_argb(0xff, 0x10, 0x12, 0x18));
    let result = imba::Widget::handle_event(
        &widget,
        &arena,
        &Event::Paint {
            canvas,
            grid,
            focused: false,
        },
        viewport,
    );
    let commands = result.into_commands();
    if let Ok(dir) = std::env::var("HIMARK_SHOT") {
        let image = surface.snapshot();
        let data = image.encode_png().expect("png");
        std::fs::write(format!("{dir}/{path}"), &data[..]).expect("write png");
    }
    (height, commands)
}

fn edited_sources() -> (String, String) {
    let mut before = String::new();
    let mut after = String::new();
    for line in 0..30 {
        let text = format!("line {line:02} of the quiet unchanged context\n");
        before.push_str(&text);
        if line == 2 {
            after.push_str("line 02 was rewritten in place\n");
        } else {
            after.push_str(&text);
        }
    }
    before.push_str("old tail one\nold tail two\nold tail three\n");
    after.push_str("new tail\n");
    (before, after)
}

#[test]
fn a_diff_cell_lays_out_sane_heights_and_settles_its_rewrap() {
    let mut store = policy_store();
    let ui = UiCtx::dont_use_too_slow();
    let (before, after) = edited_sources();
    let mut cell = resolved(&before, &after);

    let sane = |height: Pt| height.is_finite() && (Pt(40.0)..Pt(100_000.0)).contains(&height);
    let (h1, _) = paint_cell(&cell, &store, &ui, Pt(640.0), "cell_at_build_width.png");
    assert!(sane(h1), "the built cell's laid height is sane: {h1}");
    // The app path: the panel is wider than the build width, so the
    // first paint asks for a rewrap; apply it and paint again — the
    // rewrap must SETTLE (no rewrap storm frame over frame).
    let (_, commands) = paint_cell(&cell, &store, &ui, Pt(900.0), "cell_before_rewrap.png");
    let mut batch = imba::effect::Batch::new();
    for command in commands {
        cell.perform(&mut store, &ui, command, &mut batch.effects());
    }
    let (h2, again) = paint_cell(&cell, &store, &ui, Pt(900.0), "cell_after_rewrap.png");
    assert!(sane(h2), "the rewrapped cell's laid height is sane: {h2}");
    assert!(
        !again
            .iter()
            .any(|command| matches!(command, CellCommand::Rewrap(_))),
        "the rewrap settled after one round"
    );
}

#[test]
fn expanded_before_cards_are_born_full_size() {
    // The deleted-code cards are born 1px tall and GROW on animation
    // ticks — the ticks must reach them through the overlay host they
    // render on.
    use imba::anim::AnimationClock;

    let mut store = policy_store();
    let ui = UiCtx::dont_use_too_slow();
    let (before, after) = edited_sources();
    let mut cell = resolved(&before, &after);

    let height_of = |cell: &Cell, store: &Store, ui: &UiCtx| {
        let arena = Arena::default();
        let thunk = imba::layout::Layout::layout(
            imba::View::display(cell, &arena, store, ui),
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(640.0), Pt::MAX),
            },
        );
        let height = thunk.size().height;
        drop(thunk);
        height
    };
    let born = height_of(&cell, &store, &ui);

    // The app's frame loop: lay, realize, tick the clock, perform
    // whatever the widgets ask.
    for tick in 0..40u32 {
        let commands = {
            let arena = Arena::default();
            let thunk = imba::layout::Layout::layout(
                imba::View::display(&cell, &arena, &store, &ui),
                &arena,
                Constraints {
                    min: Size::default(),
                    max: Size::new(Pt(640.0), Pt::MAX),
                },
            );
            let height = thunk.size().height;
            let viewport = Rect::from_wh(Pt(640.0), height);
            let widget = imba::Thunk::realize(thunk, &arena, viewport);
            imba::Widget::handle_event(
                &widget,
                &arena,
                &Event::AnimationClock {
                    now: AnimationClock::from_millis(tick as f64 * 16.0),
                },
                viewport,
            )
            .into_commands()
        };
        let mut batch = imba::effect::Batch::new();
        for command in commands {
            cell.perform(&mut store, &ui, command, &mut batch.effects());
        }
    }

    let after_ticks = height_of(&cell, &store, &ui);
    assert!(
        (after_ticks - born).abs() < Pt(0.5),
        "programmatic cards are born FULL SIZE — no growth to run: \
         born {born}, after the clock {after_ticks}"
    );
    paint_cell(&cell, &store, &ui, Pt(640.0), "cell_with_cards.png");
    let CellBody::Diff { view, .. } = &cell.body else {
        panic!("the resolve lands the diff face");
    };
    let inline = view.inline_editor.expect("the inline face is minted");
    let cards = view.split.right.document.before_inlay_views(inline);
    assert!(!cards.is_empty(), "the deleted lines ride before-cards");
    assert!(
        cards.iter().all(|(_, card)| !card.is_appearing()),
        "programmatic mounts never animate"
    );
}

#[test]
fn a_scrolled_turn_of_cells_paints_and_keeps_its_extent() {
    // The app shape: cells in a turn's list, the turn in a scroll,
    // painted mid-scroll — the embedded editors must translate with
    // the viewport.
    use imba::scroll::ScrollView;

    let store = policy_store();
    let ui = UiCtx::dont_use_too_slow();
    let (before, after) = edited_sources();
    let mut cells: Vec<(Cell, Pt)> = Vec::new();
    let mut batch = imba::effect::Batch::new();
    let (text_cell, text_height) = Cell::build(
        &store,
        &ui,
        CellKind::Agent,
        "A short agent message above the edit.",
        Pt(640.0),
        &mut batch.effects(),
    );
    cells.push((text_cell, text_height));
    for _ in 0..2 {
        let cell = resolved(&before, &after);
        let arena = Arena::default();
        let height = imba::layout::Layout::layout(
            imba::View::display(&cell, &arena, &store, &ui),
            &arena,
            Constraints {
                min: Size::default(),
                max: Size::new(Pt(640.0), Pt::MAX),
            },
        )
        .size()
        .height;
        cells.push((cell, height));
    }
    let declared: Pt = cells.iter().map(|(_, height)| *height).sum();
    let mut slice = imba::list::ListSlice::new();
    for (at, (cell, height)) in cells.into_iter().enumerate() {
        slice.push_keyed_sized(
            crate::turn::CellKey::Part(crate::chat::model::PartId::new(format!("p{at}"))),
            cell,
            height,
        );
    }
    let turn = crate::turn::TurnView::new("turn", Pt(640.0), slice);
    let mut scroll = ScrollView::new(turn);
    let width = Pt(640.0);
    let view_h = Pt(700.0);

    for (scroll_y, path) in [
        (Pt(0.0), "turn_scroll_0.png"),
        (Pt(137.5), "turn_scroll_137.png"),
        (Pt(400.0), "turn_scroll_400.png"),
    ] {
        scroll.set_scroll_y(scroll_y);
        let arena = Arena::default();
        let thunk = imba::layout::Layout::layout(
            imba::View::display(&scroll, &arena, &store, &ui),
            &arena,
            Constraints::tight(Size::new(width, view_h)),
        );
        let viewport = Rect::from_wh(width, view_h);
        let widget = imba::Thunk::realize(thunk, &arena, viewport);
        let grid = raster_grid();
        let pixels = grid.rect(viewport);
        let mut surface = gfx_raster::raster_tuple((pixels.right.0 as i32, pixels.bottom.0 as i32))
            .expect("surface");
        let canvas = &surface.canvas();
        canvas.clear(gfx::Color::from_argb(0xff, 0x10, 0x12, 0x18));
        imba::Widget::handle_event(
            &widget,
            &arena,
            &Event::Paint {
                canvas,
                grid,
                focused: false,
            },
            viewport,
        );
        if let Ok(dir) = std::env::var("HIMARK_SHOT") {
            let image = surface.snapshot();
            let data = image.encode_png().expect("png");
            std::fs::write(format!("{dir}/{path}"), &data[..]).expect("write png");
        }
    }
    // The turn's laid extent is exactly the sum of its cells'
    // declared heights — the list contract the scroll rides on.
    let arena = Arena::default();
    let turn_height = imba::layout::Layout::layout(
        imba::View::display(scroll.content(), &arena, &store, &ui),
        &arena,
        Constraints {
            min: Size::default(),
            max: Size::new(width, Pt::MAX),
        },
    )
    .size()
    .height;
    assert!(
        (turn_height - declared).abs() < Pt(1.5),
        "the turn spans its declared cells: laid {turn_height} vs declared {declared}"
    );
}

#[test]
fn a_resolved_edit_lands_as_an_inline_diff_with_folds() {
    let mut before = String::new();
    let mut after = String::new();
    for line in 0..40 {
        let text = format!("line {line:02} of the quiet unchanged context\n");
        before.push_str(&text);
        after.push_str(&text);
    }
    before.push_str("old tail\n");
    after.push_str("new tail\n");
    let cell = resolved(&before, &after);

    let CellBody::Diff { view, .. } = &cell.body else {
        panic!("the resolve lands the diff face");
    };
    assert_eq!(
        view.layout,
        editor::unified_diff::DiffLayout::Inline,
        "inline from birth"
    );
    let inline = view.inline_editor.expect("the inline face is minted");

    // The forty untouched lines hide behind a fold strip...
    let (_, right_marks) = view.split.state.mark_markups();
    let extras = view
        .split
        .right
        .document
        .feature_markup(right_marks)
        .expect("the pane extras ride the document");
    assert!(
        !extras.all_inlays_in(0..u32::MAX).is_empty(),
        "a fold strip stands in the unchanged context"
    );
    // ...and the folded inline face is far shorter than the text.
    let folded = view.split.right.document.content_height(inline);
    let rows = view
        .split
        .right
        .document
        .content_height(view.split.right.editor)
        / 41.0;
    assert!(
        folded < rows * 20.0,
        "the context is collapsed: {folded} vs {rows} per row"
    );

    // THE diff markup washes the rewritten tail.
    let hunks = view
        .split
        .right
        .document
        .feature_markup(view.split.state.hunk_markup_oracle())
        .expect("THE diff markup rides the document");
    assert!(
        !editor::markup::set_diff(None, hunks).is_empty(),
        "the hunk is washed"
    );

    let (_, oracle) = cell.oracle();
    assert!(oracle.contains("new tail"), "the after side shows");
}
