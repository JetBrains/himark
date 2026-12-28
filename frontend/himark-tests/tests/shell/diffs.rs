// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The diff panel and the diff canvas, driven through the real app:
//! opening, editing, alignment, washes, folds, faces, navigation,
//! completion, and the paint-cost regressions.

#![allow(unused_imports)]

/// The session these canvas tests work in.
/// The change-set collection a test canvas reads from: the one in the
/// window's session, so the rows it mounts land in the window's own
/// documents collection.
fn canvas_changes(store: &imba::store::Store) -> imba::store::Id<changesview::hichanges::Changes> {
    let window = workbench::window::Windows::list(store)
        .into_iter()
        .next()
        .expect("a window");
    workbench_shell::workspace::session_state(store, window)
        .expect("the window's state")
        .changes()
}

#[allow(unused_imports)]
use workbench_shell::app::WorkbenchShell as _;
#[allow(unused_imports)]
use workbench_shell::app_ext::AppExt as _;
#[allow(unused_imports)]
use workbench_shell::test_support::TestSupport as _;

use ::canvas::canvas::{self as canvas, DiffCanvasView};
use ::canvas::changes_face::ChangesFace;
use ::canvas::commit_face::CommitFace;
use ::canvas::diff_pane::*;
use changesview::hichanges::CanvasSource;
use gfx::Pt;
use himark::app::AppFonts;
use himark::app::Himark;
use std::sync::{mpsc, Arc};
use workbench_shell::diff_pane::*;

/// The panel a test opens over a seeded canvas: its source's face,
/// under the workbench's scroller — the navigator's answer.
fn face_panel(app: &mut Himark, canvas: DiffCanvasView) -> Box<dyn hikit::panel::DynPanelView> {
    let ui = app.ui_ctx();
    let mut store = app.store_mut();
    match canvas.source() {
        CanvasSource::WorkingCopy { .. } => Box::new(hikit::modal::Scrolled::new(
            ChangesFace::over(&mut store, &ui, canvas),
        )),
        CanvasSource::Commit { .. } => Box::new(hikit::modal::Scrolled::new(CommitFace::over(
            &store, canvas,
        ))),
    }
}

/// A commit face over a seeded canvas, its block as a test says it.
fn commit_panel(
    app: &mut Himark,
    canvas: DiffCanvasView,
    message: &str,
    author: &str,
) -> Box<dyn hikit::panel::DynPanelView> {
    let ui = app.ui_ctx();
    let store = app.store_mut();
    Box::new(hikit::modal::Scrolled::new(
        CommitFace::over(&store, canvas).with_block_for_tests(&store, &ui, message, author),
    ))
}

fn test_docs() -> imba::store::Id<documents::OpenDocuments> {
    static DOCS: std::sync::OnceLock<imba::store::Id<documents::OpenDocuments>> =
        std::sync::OnceLock::new();
    *DOCS.get_or_init(imba::store::Id::mint)
}

/// TEST SUPPORT: build an `OpenedDiffPair` over two freshly-built,
/// not-yet-registered sides (`DiffSide::Built`) — what the off-thread
/// open step produces for a canvas row when both sides are closed. The
/// landing registers them (register-at-display) and the normalize lane
/// computes the diff.
fn prepared_pair(
    old_location: editor::location::ResourceLocation,
    old: editor::document::Document,
    new_location: editor::location::ResourceLocation,
    new: editor::document::Document,
    width: Pt,
) -> documents::diff_views::OpenedDiffPair {
    documents::diff_views::OpenedDiffPair {
        old: documents::diff_views::DiffSide::Built {
            location: old_location,
            document: documents::BuiltDocument { document: old },
            channel: None,
        },
        new: documents::diff_views::DiffSide::Built {
            location: new_location,
            document: documents::BuiltDocument { document: new },
            channel: None,
        },
        width,
        failed: false,
    }
}

#[test]
fn the_diff_panel_opens_edits_and_dismantles() {
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(
            "# Shared\n\nleft body line\n\ntail\n",
            app.store(),
            ui,
            &theme
        ),
        "left.md".to_owned(),
        false,
    ));
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(
            "# Shared\n\nright body line — changed\n\ntail\nappended\n",
            app.store(),
            ui,
            &theme
        ),
        "right.md".to_owned(),
        false,
    ));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..4 {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);

    assert!(
        app.perform_registered(app.sole_window(), "diff.open"),
        "the diff panel opens"
    );
    settle(&mut app, &mut surface);
    let mut panel_open = false;
    app.for_each_plugin_panel(&mut |panel| {
        panel_open |= panel.as_any().is::<DiffPanelView>();
    });
    assert!(panel_open, "the diff panel took the focused pane");

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    let right_before = document_text(&app, "right.md");
    for _ in 0..3 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "é");
        settle(&mut app, &mut surface);
    }
    let right_after = document_text(&app, "right.md");
    assert_ne!(
        right_after, right_before,
        "typing into the right half writes through"
    );
    assert!(
        right_after.contains("ééé"),
        "the typed run landed intact: {right_after:?}"
    );

    workbench_shell::test_driver::click(&mut app, Pt(75.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    let left_before = document_text(&app, "left.md");
    let right_frozen = document_text(&app, "right.md");
    for _ in 0..2 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "ø");
        settle(&mut app, &mut surface);
    }
    assert_ne!(
        document_text(&app, "left.md"),
        left_before,
        "typing lands in the left half after clicking it"
    );
    assert_eq!(
        document_text(&app, "right.md"),
        right_frozen,
        "and the right half stops receiving keys"
    );

    assert!(
        app.perform_registered(app.sole_window(), "workbench.close-pane") || app.pane_count() == 1
    );
    settle(&mut app, &mut surface);
}

#[test]
fn the_optimizer_landing_cancels_matching_edits() {
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    for name in ["left.md", "right.md"] {
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(
                "# Shared\n\nbody line\n\ntail\n",
                app.store(),
                ui,
                &theme
            ),
            name.to_owned(),
            false,
        ));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);
    assert!(
        app.perform_registered(app.sole_window(), "diff.open"),
        "the diff panel opens"
    );
    settle(&mut app, &mut surface);

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    for _ in 0..4 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "x");
        settle(&mut app, &mut surface);
    }
    workbench_shell::test_driver::click(&mut app, Pt(75.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    for _ in 0..4 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "x");
        settle(&mut app, &mut surface);
    }

    for _ in 0..6 {
        settle(&mut app, &mut surface);
    }

    let mut checked = false;
    let left_text = document_text(&app, "left.md");
    let right_text = document_text(&app, "right.md");
    assert_eq!(left_text, right_text, "both halves typed the same run");
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        let state = panel.diff_state(app.store()).expect("the pair has settled");
        let fragments: Vec<_> = {
            let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
                .into_iter()
                .find(|(_, info)| info.name() == "left.md")
                .expect("left open");
            let document =
                documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), info.0)
                    .expect("document");
            ::editor::diff::fragments_from(state.diff(), document.text(), 0).collect()
        };
        assert!(
            fragments.is_empty(),
            "identical documents keep no washed fragments after the landing: {fragments:?}"
        );
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[test]
fn identical_documents_settle_spacer_free() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let body = "# Torture Sample \u{1F680}\n\nThis file is intentionally more varied than the design notes. It mixes ordinary\nprose, emoji, inline `code`, **strong text**, _emphasis_, ~~deleted text~~, [links](https://example.com), and long lines that\nshould soft-wrap cleanly.\n\n## Inline Texture\n\n1. First ordered item\n2. Second ordered item with `inline_code()` and **bold** content.\n3. Third ordered item with a link: [tree-sitter markdown](https://example.com).\n\n- [x] Parse a tree-sitter tree\n- [ ] Build document elements\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\nA closing paragraph long enough to wrap a few times at narrow widths, deliberately plain but not short at all.\n";
    for name in ["one.md", "two.md"] {
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(body, &store, ui, &theme),
            name.to_owned(),
            false,
        ));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 6);
    assert!(
        app.perform_registered(app.sole_window(), "diff.open"),
        "the diff panel opens"
    );
    settle(&mut app, &mut surface, 30);

    let mut checked = false;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        let (left, right) = panel.halves(app.store());
        for (label, entity) in [("left", left), ("right", right)] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let spacers = document.element_spacers(entity.editor());
            let ranges = document.element_byte_ranges(entity.editor());
            let nonzero: Vec<_> = ranges
                .iter()
                .zip(&spacers)
                .filter(|(_, s)| **s > Pt(0.25))
                .collect();
            assert!(
                nonzero.is_empty(),
                "{label}: identical documents must carry no spacers: {nonzero:?}"
            );
        }
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[test]
fn every_keystroke_and_landing_keeps_the_pair_aligned() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let body = "# Speculative Sample\n\nThe first paragraph wraps a couple of times at the pane width so its heights are not trivial at all.\n\n- [x] first task\n- [ ] second task\n\n```rust\nfn tick(x: f32) -> f32 {\n    x + 1.0\n}\n```\n\nA closing paragraph, again long enough to wrap once or twice at the half width.\n";
    for name in ["left.md", "right.md"] {
        let (mut document, blocks) = himarkdown::markdown_document(body, &store, ui, &theme);
        demo::inlay::add_badges(&mut document, &blocks, &store, ui, &theme);
        assert!(app.add_document(app.sole_window(), document, name.to_owned(), false,));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 8);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    assert_pair_aligned(&app);

    for (step, text) in ["a", "\n", "b", "\n", "typed line\n", "c"]
        .iter()
        .enumerate()
    {
        let _ = workbench_shell::test_driver::type_text(&mut app, text);
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        assert_pair_aligned(&app);

        let mut landed = 0;
        loop {
            runner.run();
            let Ok(command) = arriving.try_recv() else {
                break;
            };
            landed += 1;
            app.perform_batch(vec![command]);
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            assert_pair_aligned(&app);
            if landed > 200 {
                panic!("step {step}: landings never quiesce");
            }
        }
    }
    settle(&mut app, &mut surface, 10);
    assert_pair_aligned(&app);
}

/// The pair's documents are REGISTERED documents — another editor (a
/// plain pane in a split) edits the same right document without a
/// single command flowing through the diff pane. The pane must still
/// re-dress on its own: normalize lands off-thread, the pane's PAINT
/// probe answers the stale frame with a Resync, and spacers AND folds
/// follow the fresh diff — a strip must never keep covering a line the
/// edit just changed (the diff would be lying).
#[test]
fn an_edit_from_another_editor_realigns_the_pair() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    // A LONG identical middle: the first dressing folds it, and the
    // out-of-pane edit lands inside the folded run — a stale carry
    // would keep the (grown) strip covering the edit.
    let mut body = String::from("# Speculative Sample\n\nThe first paragraph wraps a couple of times at the pane width so its heights are not trivial at all.\n\n");
    for n in 0..120 {
        body.push_str(&format!("same line {n}\n"));
    }
    body.push_str("\nA closing paragraph, long enough to wrap once at the half width.\n");
    for (name, tail) in [("left.md", "old tail\n"), ("right.md", "new tail\n")] {
        let body = format!("{body}{tail}");
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(&body, &store, ui, &theme),
            name.to_owned(),
            false,
        ));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 8);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 40);
    assert_pair_aligned(&app);

    let right_id = {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() {
                shot = Some(panel.halves(app.store()).1.document());
            }
        });
        shot.expect("the diff pane is open")
    };
    let right_height = |app: &Himark| {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() {
                let right = panel.halves(app.store()).1;
                shot = documents::OpenDocuments::document_ref(
                    app.store(),
                    app.sole_documents(),
                    right.document(),
                )
                .map(|document| document.content_height(right.editor()));
            }
        });
        shot.expect("the diff pane is open")
    };
    let folded = right_height(&app);

    // The out-of-pane edit: a line lands in the MIDDLE of the folded
    // identical run of the RIGHT document, through the document road
    // (what any other editor's keystroke amounts to) — not one command
    // touches the diff pane.
    let inserted = "an inserted line from the OTHER editor\n";
    {
        let theme = editor::env::Themes::of(&app.store());
        let app_docs = app.sole_documents();
        let mut store = app.store_mut();
        let mut document =
            documents::OpenDocuments::document(&store, app_docs, right_id).expect("right document");
        let mut batch = imba::effect::Batch::new();
        let text = document.text().to_string();
        let at = text.find("same line 60").expect("the identical run") as u32;
        let len = document.text().byte_count().min(u32::MAX as usize) as u32;
        document.edit(
            &operation::operation::Operation::insert_in(len, at, inserted),
            &store,
            ui,
            &theme,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, app_docs, right_id, document);
    }
    // The keystroke's own batch (any batch) runs the diff lanes and
    // the dressing sweep; the pane hears nothing through its panel.
    let window = app.sole_window();
    app.perform_batch(vec![workbench_shell::shell::viewport_resized(window, size)]);

    settle(&mut app, &mut surface, 40);
    assert_pair_aligned(&app);

    // The folds re-derived with the fresh diff: the edited line split
    // the folded run, so no strip swallows it — the face grew by at
    // least the revealed line. A carried strip would keep covering the
    // edit and the height flat.
    let refreshed = right_height(&app);
    assert!(
        refreshed > folded + Pt(7.0),
        "the fold re-derives around the out-of-pane edit: {folded} -> {refreshed}"
    );
}

#[test]
fn typed_insertions_paint_washes() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let body = "# Wash Probe\n\nA plain paragraph that wraps at the half width without any code in it.\n\nAnother plain paragraph to give the pane some body to align against.\n";
    for name in ["left.md", "right.md"] {
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(body, &store, ui, &theme),
            name.to_owned(),
            false,
        ));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };

    let wash_pixels = |surface: &mut gfx_raster::Surface| -> (usize, usize) {
        let (_, _, pixels) = surface.rgba();
        let (mut added, mut deleted) = (0usize, 0usize);
        for pixel in pixels.chunks_exact(4) {
            let (r, g, b) = (pixel[0] as i32, pixel[1] as i32, pixel[2] as i32);
            // The added wash is #3ecf6e at 9% alpha: over the dark row
            // it lands only ~12 green over red and ~3 green over blue,
            // so the gates sit just under that — the (0, 0) baseline
            // assert below is what keeps them honest against static
            // chrome.
            if g > r + 8 && g > b + 1 && g < 120 {
                added += 1;
            }
            if r > g + 12 && r > b + 6 && r < 130 {
                deleted += 1;
            }
        }
        (added, deleted)
    };

    settle(&mut app, &mut surface, 8);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_eq!(
        wash_pixels(&mut surface),
        (0, 0),
        "identical documents paint no wash"
    );

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );

    let _ = workbench_shell::test_driver::type_text(&mut app, "a freshly added right-side line\n");
    settle(&mut app, &mut surface, 3);
    let (added_now, _) = wash_pixels(&mut surface);
    assert!(
        added_now > 50,
        "the added wash paints with the derivation landing ({added_now} pixels)"
    );
    settle(&mut app, &mut surface, 30);
    let (added, _) = wash_pixels(&mut surface);
    assert!(
        added > 50,
        "the added wash survives the landings ({added} pixels)"
    );

    workbench_shell::test_driver::click(&mut app, Pt(75.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    let _ = workbench_shell::test_driver::type_text(&mut app, "a left-only line typed here\n");
    settle(&mut app, &mut surface, 3);
    let (_, deleted_now) = wash_pixels(&mut surface);
    assert!(
        deleted_now > 50,
        "the deleted wash paints with the derivation landing ({deleted_now} pixels)"
    );
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);
}

#[test]
fn theme_toggle_keeps_the_diff_pane_aligned_and_converges() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let left_body = "# Torture \u{1F680}\n\nThis paragraph wraps a couple of times at the half width so heights are not trivial.\n\n- [x] Parse a tree-sitter tree\n- [ ] Paint real inline spans\n\n> A quote long enough to wrap once at the pane width, with **bold** and `code`.\n\n### Code Fence: Rust\n\n```rust\nfn tick(x: f32) -> f32 {\n    x + 1.0\n}\n```\n\nA closing paragraph, long enough to wrap at the half width as well.\n";
    let right_body = left_body
        .replace(
            "This paragraph wraps a couple of times",
            "This paragraph now wraps a few more times than it used to",
        )
        .replace("- [ ] Paint real inline spans\n", "");
    for (name, body) in [("left.md", left_body), ("right.md", right_body.as_str())] {
        let (mut document, blocks) = himarkdown::markdown_document(body, &store, ui, &theme);
        demo::inlay::add_badges(&mut document, &blocks, &store, ui, &theme);
        assert!(app.add_document(app.sole_window(), document, name.to_string(), false,));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 10);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    assert!(app.perform_registered(app.sole_window(), "theme.toggle"));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    assert_pair_aligned(&app);
    let mut landed = 0;
    loop {
        runner.run();
        let Ok(command) = arriving.try_recv() else {
            runner.run();
            match arriving.try_recv() {
                Ok(command) => {
                    landed += 1;
                    app.perform_batch(vec![command]);
                    continue;
                }
                Err(_) => break,
            }
        };
        landed += 1;
        assert!(
            landed < 600,
            "the post-toggle storm never quiesces (mark churn discarding repairs?)"
        );
        app.perform_batch(vec![command]);
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        assert_pair_aligned(&app);
    }
    settle(&mut app, &mut surface, 10);
    assert_pair_aligned(&app);

    let light = editor::theme::light();
    let mut checked = false;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        for entity in [panel.halves(app.store()).0, panel.halves(app.store()).1] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let live: Vec<(u32, i64)> = document
                .element_heights(entity.editor())
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            let fresh_heights: Vec<(u32, i64)> = document
                .fresh_layout_heights(entity.editor(), &store, ui, &light)
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            assert_eq!(
                live, fresh_heights,
                "the settled half must BE the fresh light layout"
            );
        }
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[test]
fn a_diff_opened_into_a_wide_window_reshapes_and_settles() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let sample = include_str!("../../../plugins/demo/sample.md");
    let left_body = sample.repeat(3);
    let right_body = left_body.replace("skia paragraph", "skia PARAGRAPH");
    for (name, body) in [
        ("left.md", left_body.as_str()),
        ("right.md", right_body.as_str()),
    ] {
        let (mut document, blocks) = himarkdown::markdown_document(body, &store, ui, &theme);
        demo::inlay::add_badges(&mut document, &blocks, &store, ui, &theme);
        assert!(app.add_document(app.sole_window(), document, name.to_string(), false));
    }

    let size = gfx::Size::new(Pt(1000.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((2000, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };

    let small = gfx::Size::new(Pt(550.0), Pt(400.0));
    for _ in 0..10 {
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            small,
            gfx::Density(2.0),
        );
    }
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    for _ in 0..60 {
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            small,
            gfx::Density(2.0),
        );
    }

    settle(&mut app, &mut surface, 120);

    let mut unsettled = 0;
    for _ in 0..30 {
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        if app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        ) {
            unsettled += 1;
        }
    }
    assert_eq!(
        unsettled, 0,
        "the pane never settles after the window grows"
    );

    for _ in 0..40 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(200.0));
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    for step in 0..24 {
        let width = Pt(1000.0) - Pt(17.5) * (step as f32 + 1.0);
        let frame = gfx::Size::new(width, Pt(400.0));
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            frame,
            gfx::Density(2.0),
        );
    }
    settle(&mut app, &mut surface, 120);
    let mut unsettled = 0;
    for _ in 0..30 {
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        if app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        ) {
            unsettled += 1;
        }
    }
    assert_eq!(unsettled, 0, "the pane never settles after a live resize");

    for frame in 0..90u32 {
        let clock = imba::anim::AnimationClock::from_millis(f64::from(frame) * 16.6);
        let _ = workbench_shell::test_driver::animate(&mut app, clock);
        let width = Pt(580.0) + Pt(5.0) * (frame as f32);
        let frame_size = gfx::Size::new(width.min(Pt(1000.0)), Pt(400.0));

        if frame % 15 == 14 {
            runner.run();
        }
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            frame_size,
            gfx::Density(2.0),
        );
    }
    settle(&mut app, &mut surface, 120);
    let mut unsettled = 0;
    for _ in 0..30 {
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        if app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        ) {
            unsettled += 1;
        }
    }
    assert_eq!(
        unsettled, 0,
        "the pane never settles after the animated storm"
    );

    for _ in 0..30 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(250.0));
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    let mut checked_bands = 0;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        for entity in [panel.halves(app.store()).0, panel.halves(app.store()).1] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let (_, viewport, _, _) = document.probe_state(entity.editor());
            let viewport = viewport.expect("the half reported its viewport");
            assert!(
                !document.visible_damage(entity.editor(), viewport.start, viewport.end),
                "the scrolled-into band re-shaped synchronously (no worker needed)"
            );
            checked_bands += 1;
        }
    });
    assert_eq!(checked_bands, 2, "both halves inspected");

    assert_pair_aligned(&app);

    let mut checked = false;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        for entity in [panel.halves(app.store()).0, panel.halves(app.store()).1] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let width = document.layout_width(entity.editor());
            assert!(
                width > documents::diff_views::OPEN_HALF_WIDTH * 1.5,
                "the half re-laid at the pane width (got {width})"
            );
            let live: Vec<(u32, i64)> = document
                .element_heights(entity.editor())
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            let fresh_heights: Vec<(u32, i64)> = document
                .fresh_layout_heights(entity.editor(), &store, ui, &theme)
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            assert_eq!(
                live, fresh_heights,
                "the settled half must BE the fresh layout at its width"
            );
        }
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[allow(dead_code)]
fn dump_pair(app: &Himark) {
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        let state = panel.diff_state(app.store()).expect("settled");
        let ops: Vec<_> = state.diff().iter().collect();
        eprintln!("[dump] diff: {ops:?}");
        let (left, right) = panel.halves(app.store());
        for (label, entity) in [("left", left), ("right", right)] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let heights = document.element_heights(entity.editor());
            let spacers = document.element_spacers(entity.editor());
            let (pending, viewport, _, _) = document.probe_state(entity.editor());
            eprintln!("[dump] {label} pending={pending:?} viewport={viewport:?}");
            let mut y = Pt::ZERO;
            for ((byte, height), spacer) in heights.iter().zip(&spacers) {
                eprintln!("[dump]   {label} byte {byte} top {y} h {height} spacer {spacer}");
                y += (*height + *spacer).ceil();
            }
        }
    });
}

#[test]
fn washes_follow_the_scroll_into_deep_documents() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();

    let block = "## Section\n\nA steady paragraph with enough words to wrap once at the half width, followed by another sentence for body.\n\n- item one\n- item two\n\n";
    let left_body: String = (0..500)
        .map(|index| format!("{block}paragraph number {index}\n\n"))
        .collect();

    let mut right_body = left_body.clone();
    for index in (0..500).step_by(20).rev() {
        let needle = format!("paragraph number {index}\n");
        let at = right_body.find(&needle).unwrap() + needle.len();
        right_body.insert_str(at, &format!("added right line {index}\n\n"));
    }
    let deep_at = right_body.find("added right line 480").unwrap();
    assert!(
        deep_at > 64 * 1024,
        "the deep change must sit past the head window"
    );
    for (name, body) in [("left.md", &left_body), ("right.md", &right_body)] {
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(body, &store, ui, &theme),
            name.to_string(),
            false,
        ));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 10);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    let deep_range = {
        let start = right_body.find("added right line 480").unwrap() as u32;
        start..start + "added right line 480".len() as u32
    };
    // Line washes are THE diff markup's now — whole-document from
    // birth, no window to chase (docs/editor/scroll-stripe.md §7). The deep
    // change is washed before any scroll; the scroll still proves the
    // pair aligns all the way down.
    let right_marks = |app: &Himark| -> Vec<std::ops::Range<u32>> {
        let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
            .into_iter()
            .find(|(_, info)| info.name() == "right.md")
            .expect("right open");
        let mut ranges = Vec::new();
        app.for_each_plugin_panel(&mut |panel| {
            let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
                return;
            };
            let Some(state) = panel.diff_state(app.store()) else {
                return;
            };
            ranges =
                documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), info.0)
                    .expect("document")
                    .markup_styled_ranges(state.hunk_markup_oracle());
        });
        ranges
    };
    assert!(
        right_marks(&app)
            .iter()
            .any(|range| range.start < deep_range.end && deep_range.start < range.end),
        "the deep change is washed from birth: {:?}",
        right_marks(&app)
    );

    for _ in 0..400 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(1000.0));
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
    }
    settle(&mut app, &mut surface, 6);
    assert!(
        right_marks(&app)
            .iter()
            .any(|range| range.start < deep_range.end && deep_range.start < range.end),
        "the wash stands after the deep scroll: {:?}",
        right_marks(&app)
    );
    assert_pair_aligned(&app);
}

#[test]
fn scrolling_after_a_theme_toggle_converges() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let block = "## Section\n\n| Feature | Status | Notes |\n| --- | --- | --- |\n| Persistent store | done | HAMT snapshots |\n| Effects | done | commands come home |\n\nThis file is intentionally more varied than the design notes. It mixes ordinary prose, emoji, inline `code`, **strong text**, and long lines that should soft-wrap cleanly.\n\n- [x] Parse a tree-sitter tree\n- [ ] Paint real inline spans\n\n";
    let left_body: String = (0..24)
        .map(|index| {
            format!(
                "{block}paragraph number {index}

"
            )
        })
        .collect();
    let right_body = left_body.replace(
        "paragraph number 11
",
        "paragraph number 11 changed on the right
",
    );
    for (name, body) in [("left.md", &left_body), ("right.md", &right_body)] {
        let (mut document, blocks) = himarkdown::markdown_document(body, &store, ui, &theme);
        demo::inlay::add_badges(&mut document, &blocks, &store, ui, &theme);
        assert!(app.add_document(app.sole_window(), document, name.to_string(), false,));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 10);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    for _ in 0..3 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "x");
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    workbench_shell::test_driver::click(&mut app, Pt(75.0), Pt(250.0), Pt(550.0), Pt(400.0));
    for _ in 0..2 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "é");
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }

    assert!(app.perform_registered(app.sole_window(), "theme.toggle"));

    for step in 0..40 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(300.0));
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(step as f64 * 16.0),
        );
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
    }
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    let _ = workbench_shell::test_driver::scroll(&mut app, Pt(-1_000_000.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    let cell_focused = |app: &Himark| {
        let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
            .into_iter()
            .find(|(_, info)| info.name() == "right.md")
            .expect("right open")
            .0;
        {
            let document =
                documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), info)
                    .expect("document");
            document.editor_ids().any(|editor| {
                matches!(
                    document.focus(editor),
                    editor::editor_view::EditorFocus::Inlay(_)
                )
            })
        }
    };
    let mut focused = false;
    'probe: for dy in (0..=10).map(|step| step * 15) {
        for x in [310, 340, 370, 400, 430, 460, 500] {
            let y = Pt(30.0 + dy as f32);
            workbench_shell::test_driver::click(&mut app, Pt(x as f32), y, Pt(550.0), Pt(400.0));
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            if cell_focused(&app) {
                focused = true;
                break 'probe;
            }
        }
    }
    assert!(focused, "a table cell took focus post-toggle");
    for _ in 0..6 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "grow the row after the switch ");
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    let light = editor::theme::light();
    let mut checked = false;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        for (side, entity) in [
            ("left", panel.halves(app.store()).0),
            ("right", panel.halves(app.store()).1),
        ] {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let live: Vec<(u32, i64)> = document
                .element_heights(entity.editor())
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            let fresh_heights: Vec<(u32, i64)> = document
                .fresh_layout_heights(entity.editor(), &store, ui, &light)
                .into_iter()
                .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
                .collect();
            assert_eq!(
                live, fresh_heights,
                "{side}: the settled half must BE the fresh light layout"
            );
        }
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[test]
fn a_repair_captured_before_a_caret_move_discards_itself() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let theme = editor::theme::embedded();

    let body: String = (0..80)
        .map(|index| {
            format!(
                "- [x] task {index} with **bold words** and `inline code` long enough to wrap at this width\n"
            )
        })
        .collect();
    let (mut document, _) = himarkdown::markdown_document(&body, &store, &ui, &theme);
    let editor = document.add_editor(
        Pt(180.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        &store,
        &ui,
        &theme,
        &mut imba::effect::Batch::new().effects(),
    );
    let mut store = policy_store();
    let ui = ::editor::test_document::test_ui();
    let mut perform = |document: &mut editor::document::Document, command| {
        let mut batch = imba::effect::Batch::new();
        document.perform(&mut store, &ui, editor, command, &mut batch.effects());
        workbench_shell::test_support::surviving_launches(batch)
    };

    let _ = perform(
        &mut document,
        editor::editor_view::EditorCommand::Viewport {
            width: Pt(180.0),
            top: Pt(0.0),
            bottom: Pt(200.0),
            anchor: 0,
        },
    );
    let _ = perform(
        &mut document,
        editor::editor_view::EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(2.5), Pt(25.0)),
        },
    );

    let filler = "filler words to reshape and push the budget over\n\n".repeat(60);
    let effects = perform(
        &mut document,
        editor::editor_view::EditorCommand::InsertText { text: filler },
    );
    let held: Vec<_> = effects
        .into_iter()
        .filter(|effect| effect.is::<editor::repair::RepairEffect>())
        .collect();
    assert!(
        !held.is_empty(),
        "the budget-cut insert defers a repair tail"
    );

    let _ = perform(
        &mut document,
        editor::editor_view::EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(2.5), Pt(150.0)),
        },
    );

    let mut pending = Vec::new();
    let background_layout = workbench_shell::test_support::test_workshop(theme.clone());
    for effect in held {
        let command = workbench_shell::test_support::handle_effect(effect, &background_layout);
        pending.extend(perform(&mut document, command));
    }
    let mut rounds = 0;
    while let Some(effect) = pending.pop() {
        rounds += 1;
        assert!(rounds < 200, "repairs must quiesce");
        let command = workbench_shell::test_support::handle_effect(effect, &background_layout);
        pending.extend(perform(&mut document, command));
    }

    let live: Vec<(u32, i64)> = document
        .element_heights(editor)
        .into_iter()
        .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
        .collect();
    let fresh: Vec<(u32, i64)> = document
        .fresh_layout_heights(editor, &store, &ui, &theme)
        .into_iter()
        .map(|(byte, height)| (byte, (height * 2.0).0 as i64))
        .collect();
    assert_eq!(
        live, fresh,
        "a stale-overlay landing must not survive: the layout IS the live overlay's"
    );
}

#[test]
fn typing_into_a_table_cell_keeps_the_pair_aligned() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let body = "| Feature | Status | Notes |\n| --- | --- | --- |\n| Persistent store | done | HAMT snapshots |\n| Effects | done | commands come home |\n\nA paragraph under the table long enough to wrap at the half width once or twice.\n\nAnother paragraph so the pair has body below the table as well.\n";
    for name in ["left.md", "right.md"] {
        let (mut document, blocks) = himarkdown::markdown_document(body, &store, ui, &theme);
        demo::inlay::add_badges(&mut document, &blocks, &store, ui, &theme);
        assert!(app.add_document(app.sole_window(), document, name.to_string(), false,));
    }

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 10);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    let mut cell_focused = false;
    // The table's first rows sit under the column header (52).
    'probe: for x in [380.0, 400.0, 420.0, 440.0] {
        for y in [65.0, 72.5, 80.0, 87.5, 95.0] {
            workbench_shell::test_driver::click(&mut app, Pt(x), Pt(y), Pt(550.0), Pt(400.0));
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
                .into_iter()
                .find(|(_, info)| info.name() == "right.md")
                .expect("right open");
            let focused = {
                let document = documents::OpenDocuments::document_ref(
                    app.store(),
                    app.sole_documents(),
                    info.0,
                )
                .expect("document");
                document.editor_ids().any(|editor| {
                    matches!(
                        document.focus(editor),
                        editor::editor_view::EditorFocus::Inlay(_)
                    )
                })
            };
            if focused {
                cell_focused = true;
                break 'probe;
            }
        }
    }
    assert!(cell_focused, "a table cell took focus");

    let table_heights = |app: &Himark, name: &str| -> (Pt, Pt) {
        let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
            .into_iter()
            .find(|(_, info)| info.name() == name)
            .expect("open");
        let document =
            documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), info.0)
                .expect("document");
        let editor = document.editor_ids().next().expect("an editor");

        let heights = document.element_heights(editor);
        let spacers = document.element_spacers(editor);
        (
            heights[0].1,
            spacers.iter().copied().fold(Pt::ZERO, Pt::max),
        )
    };
    let (right_table_before, _) = table_heights(&app, "right.md");

    for _ in 0..6 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "grow the row ");
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    settle(&mut app, &mut surface, 30);
    let (right_table_after, _) = table_heights(&app, "right.md");
    assert!(
        right_table_after > right_table_before + Pt(10.0),
        "the typed cell must grow its row: {right_table_before} -> {right_table_after}"
    );
    let (_, left_spacer) = table_heights(&app, "left.md");
    assert!(
        left_spacer > Pt(10.0),
        "the left half absorbs the growth with a spacer: max {left_spacer}"
    );
    assert_pair_aligned(&app);

    for step in 0..3 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "\n");
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        assert_pair_aligned(&app);
        let mut landed = 0;
        loop {
            runner.run();
            let Ok(command) = arriving.try_recv() else {
                break;
            };
            landed += 1;
            assert!(landed < 300, "enter {step}: landings never quiesce");
            app.perform_batch(vec![command]);
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            assert_pair_aligned(&app);
        }
    }
    settle(&mut app, &mut surface, 10);
    assert_pair_aligned(&app);
}

pub(crate) fn assert_pair_aligned(app: &Himark) {
    assert_pair_consistent(app, true);
}

pub(crate) fn assert_pair_consistent(app: &Himark, expect_pairs: bool) {
    let mut checked = false;
    app.for_each_plugin_panel(&mut |panel| {
        let Some(panel) = panel.as_any().downcast_ref::<DiffPanelView>() else {
            return;
        };
        let state = panel.diff_state(app.store()).expect("the pair has settled");
        let diff = state.diff();
        let (left, right) = panel.halves(app.store());
        let sides = [left, right].map(|entity| {
            let document = documents::OpenDocuments::document_ref(
                app.store(),
                app.sole_documents(),
                entity.document(),
            )
            .expect("document");
            let ranges = document.element_byte_ranges(entity.editor());
            let spacers = document.element_spacers(entity.editor());
            let heights: Vec<Pt> = document
                .element_heights(entity.editor())
                .into_iter()
                .map(|(_, height)| height)
                .collect();

            let mut tops = std::collections::HashMap::new();
            // Counted in HALF POINTS, like the layout's vertical metric.
            let mut y = 0f64;
            for ((range, spacer), height) in ranges.iter().zip(&spacers).zip(&heights) {
                tops.insert(range.start, y + f64::from((*spacer * 2.0).0));
                y += f64::from(((*height + *spacer) * 2.0).ceil().0);
            }
            (ranges, spacers, tops)
        });
        let (left_ranges, left_spacers, left_tops) = &sides[0];
        let (right_ranges, right_spacers, right_tops) = &sides[1];

        let mut aligned = 0;
        for range in left_ranges {
            let boundary = range.start;

            if range.is_empty() {
                continue;
            }
            let mapped = diff.transform_offset(boundary, operation::operation::Bias::Right);
            if diff.transform_offset_back(mapped, operation::operation::Bias::Right) != boundary {
                continue;
            }
            let (Some(left_top), Some(right_top)) =
                (left_tops.get(&boundary), right_tops.get(&mapped))
            else {
                continue;
            };
            aligned += 1;
            if *left_top as i64 != *right_top as i64 {
                for (tag, (ranges, spacers, tops)) in [("left", &sides[0]), ("right", &sides[1])] {
                    eprintln!("[pair-dump] {tag}:");
                    let heights = {
                        let entity = match tag {
                            "left" => left,
                            _ => right,
                        };
                        documents::OpenDocuments::document_ref(
                            app.store(),
                            app.sole_documents(),
                            entity.document(),
                        )
                        .map(|document| document.element_heights(entity.editor()))
                        .unwrap_or_default()
                    };
                    for ((range, spacer), (byte, height)) in
                        ranges.iter().zip(spacers.iter()).zip(heights)
                    {
                        eprintln!(
                            "[pair-dump]   {}..{} height={height} spacer={spacer} top={:?}",
                            range.start,
                            range.end,
                            tops.get(&range.start),
                        );
                        let _ = byte;
                    }
                }
            }
            assert_eq!(
                *left_top as i64, *right_top as i64,
                "boundary {boundary}↔{mapped} left {left_top} right {right_top}"
            );
        }
        assert!(!expect_pairs || aligned > 0, "some boundaries must pair");

        for (ranges, spacers, forward) in [
            (left_ranges, left_spacers, true),
            (right_ranges, right_spacers, false),
        ] {
            for (range, spacer) in ranges.iter().zip(spacers) {
                assert!(
                    *spacer >= Pt(0.0),
                    "negative spacer {spacer} at {} (forward {forward}) — rows would overlap",
                    range.start
                );
                if *spacer <= Pt(0.25) {
                    continue;
                }
                let boundary = range.start;
                let round_trip = match forward {
                    true => diff.transform_offset_back(
                        diff.transform_offset(boundary, operation::operation::Bias::Right),
                        operation::operation::Bias::Right,
                    ),
                    false => diff.transform_offset(
                        diff.transform_offset_back(boundary, operation::operation::Bias::Right),
                        operation::operation::Bias::Right,
                    ),
                };
                assert_eq!(
                    round_trip, boundary,
                    "spacer {spacer} at unpaired boundary {boundary} (forward {forward})"
                );
            }
        }
        checked = true;
    });
    assert!(checked, "the diff panel was inspected");
}

#[test]
fn an_edited_markdown_pair_settles_aligned() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let left_body = "# Himark Render Torture Sample \u{1F680}\n\nThis file is intentionally more varied than the design notes. It mixes ordinary prose, emoji, inline `code`, **strong text**, _emphasis_, ~~deleted text~~, [links](https://example.com), and long lines that should soft-wrap cleanly without making the renderer work harder than necessary.\n\n## Inline Texture\n\nThe quick brown fox edits markdown at 120 Hz while the cursor passes through Unicode: caf\u{e9}, r\u{e9}sum\u{e9}, na\u{ef}ve, and emoji clusters like \u{1F469}\u{200D}\u{1F4BB}.\n\n- [x] Parse a tree-sitter tree\n- [x] Build document elements\n- [ ] Paint real inline spans\n- [ ] Keep scrolling boringly fast\n\n> A quote should look like a quote eventually. It exercises punctuation, wrapping, and multiple inline styles with **bold claims** and `tiny identifiers`.\n\n### Code Fence: Rust\n\n```rust\nfn render_frame(viewport_y: f32) -> f32 {\n    viewport_y + 1.0\n}\n```\n\nA closing paragraph long enough to wrap a few times at narrow widths, deliberately plain but not short at all, so soft wrapping differences show up.\n";

    let right_body = left_body
        .replace(
            "This file is intentionally more varied than the design notes.",
            "This file is now deliberately far more varied than any of the design notes ever were.",
        )
        .replace(
            "- [ ] Keep scrolling boringly fast\n",
            "- [ ] Keep scrolling boringly fast\n- [ ] A brand new task added on the right\n",
        )
        .replace(
            "> A quote should look like a quote eventually. It exercises punctuation, wrapping, and multiple inline styles with **bold claims** and `tiny identifiers`.\n\n",
            "",
        )
        + "\n## Appended Section\n\nA whole section that only exists on the right side of the pair.\n";
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(&left_body, &store, ui, &theme),
        "left.md".to_owned(),
        false,
    ));
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(&right_body, &store, ui, &theme),
        "right.md".to_owned(),
        false,
    ));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface, 6);
    assert!(
        app.perform_registered(app.sole_window(), "diff.open"),
        "the diff panel opens"
    );
    settle(&mut app, &mut surface, 30);
    assert_pair_aligned(&app);

    workbench_shell::test_driver::click(&mut app, Pt(400.0), Pt(150.0), Pt(550.0), Pt(400.0));
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    for _ in 0..3 {
        let _ = workbench_shell::test_driver::type_text(&mut app, "x");
        settle(&mut app, &mut surface, 4);
    }
    settle(&mut app, &mut surface, 20);
    assert_pair_aligned(&app);
}

fn document_text(app: &Himark, name: &str) -> String {
    let info = documents::OpenDocuments::list(app.store(), app.sole_documents())
        .into_iter()
        .find(|(_, info)| info.name() == name)
        .expect("the document is open");
    let document =
        documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), info.0)
            .expect("document");
    let count = document.text().byte_count();
    document.text().view().byte_string(0, count)
}

#[test]
fn dismantle_retracts_editors_and_removes_the_editorless_side() {
    let ui = ::editor::test_document::test_ui();
    let mut store = policy_store();
    let theme = editor::theme::embedded();
    let mut open = |body: &str, extra_editor: bool| {
        let mut document = himarkdown::document_from_markdown(body, &store, ui, &theme);
        let pane = extra_editor.then(|| {
            document.add_editor(
                Pt(300.0),
                None,
                editor::document::EditorBuild::Bounded,
                &[],
                &store,
                ui,
                &theme,
                &mut imba::effect::Batch::new().effects(),
            )
        });
        let editor = document.add_editor(
            Pt(210.0),
            None,
            editor::document::EditorBuild::Bounded,
            &[],
            &store,
            ui,
            &theme,
            &mut imba::effect::Batch::new().effects(),
        );
        let id = documents::OpenDocuments::register(
            &mut store,
            test_docs(),
            document,
            None,
            "side".to_owned(),
            0,
        );
        (
            id,
            pane,
            documents::entity_view::EditorIdView::new(test_docs(), id, editor),
        )
    };

    let (old_doc, _, old_entity) = open("old side\n", false);
    let (new_doc, new_pane, new_entity) = open("new side\n", true);

    let diff =
        documents::OpenDocuments::track_diff(&mut store, test_docs(), old_doc, new_doc, false)
            .expect("both sides registered");
    let handle = documents::OpenDocuments::diff_handle(&store, test_docs(), diff).expect("tracked");
    let right_extras = {
        let mut document = documents::OpenDocuments::document(&mut store, test_docs(), new_doc)
            .expect("registered");
        let id = document.add_owned_markup(new_entity.editor());
        documents::OpenDocuments::put_document(&mut store, test_docs(), new_doc, document);
        id
    };
    let mut panel = DiffPanelView::new(
        &mut store,
        old_entity,
        new_entity,
        handle,
        right_extras,
        None,
    );
    hikit::panel::PanelView::dismantle(&mut panel, &mut store);

    assert!(
        documents::OpenDocuments::document_ref(&store, test_docs(), old_doc).is_none(),
        "editorless after retraction — the pinned side leaves whole"
    );
    let new = documents::OpenDocuments::document(&store, test_docs(), new_doc)
        .expect("the working copy stays");
    assert!(
        new.has_editor(new_pane.expect("the extra editor")),
        "its pane editor keeps it alive"
    );
    let _ = (old_entity, new_entity);
}

#[test]
fn located_diff_halves_offer_and_dispatch_editor_commands() {
    struct Probe(Arc<std::sync::Mutex<Vec<(String, String)>>>);
    impl editor::dynamic::DynamicEditorCommand for Probe {
        fn id(&self) -> &'static str {
            "test.probe"
        }
        fn name(&self) -> String {
            "Probe".to_owned()
        }
        fn perform(
            &self,
            _store: &mut imba::store::Store,
            _ui: &imba::ui::UiCtx,
            document: &mut editor::document::Document,
            _editor: editor::editor::EditorId,
            location: &editor::location::ResourceLocation,
            _payload: Option<Box<dyn std::any::Any + Send + Sync>>,
            _fx: &mut imba::effect::Effects<'_, editor::editor_view::EditorCommand>,
        ) {
            let end = document.text().byte_count().min(u32::MAX as usize) as u32;
            let text = document.text().view().substring(0..end);
            self.0
                .lock()
                .expect("probe log")
                .push((location.name().to_owned(), text));
        }
    }

    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let window = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let hits: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::default();
    app.register_editor_command(Arc::new(Probe(Arc::clone(&hits))));
    let located = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("local"),
            vec!["project".to_owned(), name.to_owned()],
        )
    };
    for (name, body) in [("left.md", "left body\n"), ("right.md", "right body\n")] {
        assert!(app.perform_batch(vec![workbench_shell::shell::opened(
            window,
            himark::opening::OpenedDocument {
                documents: app.sole_documents(),
                name: name.to_owned(),
                document: ::editor::test_document::plain_document(body),
                location: Some(located(name)),
                primary: false,
                target: None,
                focus: false,
            },
        )]));
    }
    assert!(app.perform_registered(window, "diff.open"));

    let command = workbench_shell::app::palette_commands(app.store(), &app.ui_ctx(), window)
        .into_iter()
        .find(|presentable| presentable.id == "test.probe")
        .expect("the diff half offers the registered command")
        .command;
    assert!(app.perform_batch(vec![command]));

    let hits = hits.lock().expect("probe log");
    assert_eq!(hits.len(), 1, "one dispatch, at one half");
    assert_eq!(hits[0].0, "left.md", "the focused half's location");
    assert_eq!(hits[0].1, "left body\n", "the focused half's document");
}

fn policy_store() -> imba::store::Store {
    let mut store = imba::store::Store::new();
    // Production stores carry the edge-installed diff policy; a bare
    // store degrades to ReplaceAll and every diff becomes one hunk.
    store.put(editor::env::Differ(std::sync::Arc::new(myersdiff::Myers)));
    store
}

/// A LOCAL diff open (`diff.open`) carries no off-thread prep, so it
/// must NOT diff on the UI thread to dress itself
/// (docs/no-diff-on-ui-thread). It opens on the whole-replace seed —
/// undressed, its entry not yet normalized — and OWES exactly one
/// normalization to the batch-tail sweep, which lands the minimal diff
/// and its dressing from a worker. (The vcs and canvas roads DO prep
/// off-thread and open dressed; only this dev-command road defers.)
#[test]
fn a_prepless_panel_opens_on_the_seed_and_owes_its_dressing() {
    let ui = ::editor::test_document::test_ui();
    let mut store = policy_store();
    let theme = editor::theme::embedded();
    let mut middle = String::new();
    for line in 0..300u32 {
        middle.push_str(&format!("line {line}: the quiet unchanged middle\n"));
    }
    let mut register = |body: &str, name: &str| {
        let document = himarkdown::document_from_markdown(body, &store, ui, &theme);
        documents::OpenDocuments::register(
            &mut store,
            test_docs(),
            document,
            None,
            name.to_owned(),
            0,
        )
    };
    let old = register(&format!("{middle}old tail\n"), "old");
    let new = register(&format!("{middle}new tail\n"), "new");

    let panel = diff_panel(&mut store, test_docs(), &ui, old, new).expect("both registered");
    let state = panel.diff_state(&store).expect("attached at construction");

    // The entry is the whole-replace seed: exact over the live text,
    // and NOT normalized at birth — its dressing (washes, folds) is
    // owed to the normalize lane, never computed on this thread. (The
    // "one normalization owed" round-trip is pinned in the documents
    // crate's diff tests.)
    let generation = documents::OpenDocuments::document_ref(&store, test_docs(), new)
        .and_then(|document| document.diff(state.diff_id()).map(|e| e.generation()))
        .expect("the entry rides the target");
    assert_eq!(generation, 0, "not dressed at birth — the lane owes it");

    let live_len = documents::OpenDocuments::document_ref(&store, test_docs(), new)
        .expect("registered")
        .text()
        .view()
        .byte_count();
    let covers = documents::OpenDocuments::document_ref(&store, test_docs(), new)
        .and_then(|document| {
            document
                .diff(state.diff_id())
                .map(|e| e.operation().new_len())
        })
        .expect("the entry rides the target");
    assert_eq!(
        covers as usize, live_len,
        "the seed covers the live text exactly"
    );
}

#[test]
fn a_shared_pair_reuses_the_standing_entry() {
    let ui = ::editor::test_document::test_ui();
    let mut store = policy_store();
    let theme = editor::theme::embedded();
    let mut register = |body: &str, name: &str| {
        let document = himarkdown::document_from_markdown(body, &store, ui, &theme);
        documents::OpenDocuments::register(
            &mut store,
            test_docs(),
            document,
            None,
            name.to_owned(),
            0,
        )
    };
    let old = register("one\ntwo\n", "old");
    let new = register("one\nTWO\n", "new");

    documents::OpenDocuments::track_diff(&mut store, test_docs(), old, new, true).expect("tracked");

    // The pair is already tracked; opening a pane over it reuses the
    // standing entry rather than tracking a second one.
    let panel =
        diff_panel(&mut store, test_docs(), &ui, old, new).expect("the shared pair still opens");

    let state = panel.diff_state(&store).expect("attached");
    let entry_len = documents::OpenDocuments::document_ref(&store, test_docs(), new)
        .and_then(|document| {
            document
                .diff(state.diff_id())
                .map(|entry| entry.operation().new_len())
        })
        .expect("the entry stands");
    let live_len = documents::OpenDocuments::document_ref(&store, test_docs(), new)
        .expect("registered")
        .text()
        .view()
        .byte_count();
    assert_eq!(
        entry_len as usize, live_len,
        "the standing entry is the truth"
    );
}

#[test]
fn a_settled_diff_pane_goes_quiet() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = himark::app::AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(
        std::sync::Arc::new(OpenDiff),
    )]);
    let (posted, arriving) = std::sync::mpsc::channel();
    let runner = app.attach_host(
        std::sync::Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        std::sync::Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    for (name, body) in [
        ("left.md", "# Shared\n\nleft body line\n\ntail\n"),
        (
            "right.md",
            "# Shared\n\nright body line — changed\n\ntail\nappended\n",
        ),
    ] {
        assert!(app.add_document(
            app.sole_window(),
            himarkdown::document_from_markdown(body, &store, ui, &theme),
            name.to_owned(),
            false,
        ));
    }
    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut himark::app::Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..8 {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface);
    settle(&mut app, &mut surface);

    for ms in [0.0, 8.3, 16.7, 25.0, 33.4] {
        assert!(
            !workbench_shell::test_driver::animate(
                &mut app,
                imba::anim::AnimationClock::from_millis(ms)
            ),
            "a settled diff pane must not answer the clock at {ms}ms"
        );
    }

    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    runner.run();
    let mut landed = 0;
    while arriving.try_recv().is_ok() {
        landed += 1;
    }
    assert_eq!(landed, 0, "a settled pane launches no further effects");
}

#[test]
fn the_unified_view_switches_between_split_and_inline() {
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();

    let unchanged: String = (0..30).map(|n| format!("same line {n}\n")).collect();
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(
            &format!("old head\n\n{unchanged}\nold tail\n"),
            app.store(),
            ui,
            &theme
        ),
        "left.md".to_owned(),
        false,
    ));
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(
            &format!("new head\n\n{unchanged}\nnew tail\n"),
            app.store(),
            ui,
            &theme
        ),
        "right.md".to_owned(),
        false,
    ));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..4 {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);
    assert!(
        app.perform_registered(app.sole_window(), "diff.open"),
        "the diff panel opens"
    );
    settle(&mut app, &mut surface);

    let pair_id = {
        let mut id = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(::canvas::PairRow(_, pair)) = panel
                .pane_row()
                .as_ref()
                .and_then(|row| row.row::<::canvas::PairRow>())
            {
                id = Some(*pair);
            }
        });
        id.expect("the diff pane stands")
    };
    let pair_state = |app: &Himark| {
        documents::OpenDocuments::diff_view_ref(app.store(), app.sole_documents(), pair_id)
            .and_then(|pair| pair.state.clone())
            .expect("the pair's state row")
    };
    assert_eq!(
        pair_state(&app).unified_layout(),
        editor::unified_diff::DiffLayout::Split
    );

    let toggle = |app: &mut Himark| {
        let command =
            workbench_shell::app::palette_commands(app.store(), &app.ui_ctx(), app.sole_window())
                .into_iter()
                .find(|presentable| presentable.id == "diff.toggle-layout")
                .expect("the pane offers the layout toggle")
                .command;
        assert!(app.perform_batch(vec![command]));
    };
    toggle(&mut app);
    settle(&mut app, &mut surface);

    let state = pair_state(&app);
    assert_eq!(
        state.unified_layout(),
        editor::unified_diff::DiffLayout::Inline
    );
    let inline_editor = state.inline_editor().expect("the inline editor minted");
    let pair = documents::OpenDocuments::diff_view_ref(app.store(), app.sole_documents(), pair_id)
        .expect("the pair");
    let (left_id, right_id) = (pair.left.document(), pair.right.document());
    let right_editor = pair.right.editor();
    {
        let right =
            documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), right_id)
                .expect("right");

        let cards = right.before_inlays(inline_editor);
        assert_eq!(cards.len(), 2, "both changed blocks carry cards: {cards:?}");
        assert!(
            cards.iter().any(|(_, _, text)| text.contains("old head")),
            "the head card shows the base text"
        );

        assert!(right.before_inlays(right_editor).is_empty());

        let strips = right
            .feature_markup(state.right_marks_oracle())
            .map(|markup| markup.all_inlays_in(0..u32::MAX).len())
            .unwrap_or(0);
        assert!(strips > 0, "the shared fold strips stand");
        let inline_height = right.content_height(inline_editor);
        let split_height = right.content_height(right_editor);

        assert!(
            inline_height < split_height * 1.5,
            "the inline face must fold the unchanged run: inline {inline_height}, split {split_height}"
        );
    }

    // The head card is born FULL SIZE now (settled programmatic
    // mounts): line 0 grew by the card's hole, so the old aim (60,
    // inside line 0's text) shifts down by exactly the hole — the
    // inline line-0 height minus the card-less split face's.
    let hole = {
        let right =
            documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), right_id)
                .expect("right");
        right.height_before(inline_editor, 9) - right.height_before(right_editor, 9)
    };
    // Aim at line 0's TEXT: the settled before-card fills its full
    // hole from birth, so the text sits `hole` below the line's top
    // (the column header above; 14 past it lands mid-glyph).
    let header = editor::env::Themes::of(app.store())
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    workbench_shell::test_driver::click(
        &mut app,
        Pt(275.0),
        header + Pt(7.0) + hole,
        Pt(550.0),
        Pt(400.0),
    );
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    {
        let right =
            documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), right_id)
                .expect("right");
        assert_eq!(
            right.focus(inline_editor),
            editor::editor_view::EditorFocus::Text,
            "the click should land on host text, not a card"
        );
    }
    let before = document_text(&app, "right.md");
    let _ = workbench_shell::test_driver::type_text(&mut app, "Z");
    settle(&mut app, &mut surface);
    assert_ne!(
        document_text(&app, "right.md"),
        before,
        "typing in the inline face writes through"
    );
    let _ = left_id;

    toggle(&mut app);
    settle(&mut app, &mut surface);
    assert_eq!(
        pair_state(&app).unified_layout(),
        editor::unified_diff::DiffLayout::Split
    );
}

/// PERF REGRESSION (the DiffCanvas trace, 2026-09-17): painting the
/// END of a large multi-hunk inline diff must cost the same as
/// painting its BEGINNING — every recomputation is O(viewport). A
/// linear-in-offset term shows up here as a top/bottom ratio in the
/// tens; the assert allows generous noise, never linearity.
#[test]
fn inline_diff_paint_cost_is_flat_across_the_document() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    app.perform_batch(vec![himark::app::AppCommand::Register(Arc::new(OpenDiff))]);
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();

    // 6000 lines, a one-line change every 150 — forty hunks.
    let mut old_body = String::new();
    let mut new_body = String::new();
    for n in 0..6000 {
        if n % 150 == 0 {
            old_body.push_str(&format!("old change {n}\n"));
            new_body.push_str(&format!("new change {n}\n"));
        } else {
            old_body.push_str(&format!("same line {n}\n"));
            new_body.push_str(&format!("same line {n}\n"));
        }
    }
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(&old_body, &store, ui, &theme),
        "left.md".to_owned(),
        false,
    ));
    assert!(app.add_document(
        app.sole_window(),
        himarkdown::document_from_markdown(&new_body, &store, ui, &theme),
        "right.md".to_owned(),
        false,
    ));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);
    assert!(app.perform_registered(app.sole_window(), "diff.open"));
    settle(&mut app, &mut surface);

    let toggle =
        workbench_shell::app::palette_commands(app.store(), &app.ui_ctx(), app.sole_window())
            .into_iter()
            .find(|presentable| presentable.id == "diff.toggle-layout")
            .expect("the pane offers the layout toggle")
            .command;
    assert!(app.perform_batch(vec![toggle]));
    settle(&mut app, &mut surface);

    let paint_floor_ms = |app: &mut Himark, surface: &mut gfx_raster::Surface| -> f64 {
        let mut times = Vec::new();
        for _ in 0..12 {
            let started = std::time::Instant::now();
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        // The FLOOR, not the median: suite-load contention only ever
        // INFLATES a sample (it can never make a paint cheaper), so
        // the minimum is the true cost — and a genuinely linear paint
        // raises its floor just the same. Medians flaked under
        // parallel load (top 1.5ms, bottom "4.8ms" of descheduling).
        times
            .into_iter()
            .min_by(|a, b| a.partial_cmp(b).unwrap())
            .expect("samples")
    };

    let top = paint_floor_ms(&mut app, &mut surface);

    // One decisive fling to the very bottom, then let it settle.
    for _ in 0..4 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(10_000_000.0));
        settle(&mut app, &mut surface);
    }
    let bottom = paint_floor_ms(&mut app, &mut surface);

    eprintln!("[perf] paint floor: top {top:.2}ms bottom {bottom:.2}ms");
    assert!(
        bottom < (top * 3.0).max(2.0),
        "painting the diff's end must not cost more than its start: \
         top {top:.2}ms bottom {bottom:.2}ms"
    );
}

/// PERF REGRESSION, canvas edition (the DiffCanvas trace,
/// 2026-09-17: frontend-host/src/tests.rs — a large file with dozens
/// of hunks — painted far slower at its END than at its start).
/// Canvas rendering must be O(viewport) wherever the band sits.
#[test]
fn canvas_diff_paint_cost_is_flat_across_the_document() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    let theme = editor::theme::embedded();

    // 8000 lines, a one-line change every 100 — eighty hunks.
    let mut old_body = String::new();
    let mut new_body = String::new();
    for n in 0..20000 {
        if n % 100 == 0 {
            old_body.push_str(&format!("old change {n}\n"));
            new_body.push_str(&format!("new change {n}\n"));
        } else {
            old_body.push_str(&format!("same line {n}\n"));
            new_body.push_str(&format!("same line {n}\n"));
        }
    }
    // Dense inline markup — the volume a syntax highlighter puts on
    // a real source file (several styled spans per line).
    let dense = |body: &str| {
        let mut markup = editor::markup::Markup::new();
        let mut at = 0u32;
        for line in body.split_inclusive('\n') {
            let len = line.len() as u32;
            for word in 0..5u32 {
                let start = at + word * 4;
                let end = (start + 3).min(at + len.saturating_sub(1));
                if start < end {
                    markup.push_styled(
                        start..end,
                        editor::theme::StyleId::DiffAdded,
                        editor::markup::StyleWeight::OVERLAY,
                    );
                }
            }
            at += len;
        }
        markup
    };
    let old = editor::document::Document::new(
        text::text::Text::from_string_exact(old_body.clone()),
        dense(&old_body),
    );
    let new = editor::document::Document::new(
        text::text::Text::from_string_exact(new_body.clone()),
        dense(&new_body),
    );
    let _ = &theme;

    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "big.md".to_owned(),
        old: location("big.md.old", editor::location::ResourceType::document()),
        new: location("big.md", editor::location::ResourceType::document()),
        added: Some(80),
        removed: Some(80),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            let _ = workbench_shell::test_driver::animate(
                &mut *app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);

    let paint_floor_ms = |app: &mut Himark, surface: &mut gfx_raster::Surface| -> f64 {
        let mut times = Vec::new();
        for _ in 0..12 {
            let started = std::time::Instant::now();
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        // The FLOOR, not the median: suite-load contention only ever
        // INFLATES a sample (it can never make a paint cheaper), so
        // the minimum is the true cost — and a genuinely linear paint
        // raises its floor just the same. Medians flaked under
        // parallel load (top 1.5ms, bottom "4.8ms" of descheduling).
        times
            .into_iter()
            .min_by(|a, b| a.partial_cmp(b).unwrap())
            .expect("samples")
    };

    let top = paint_floor_ms(&mut app, &mut surface);
    for _ in 0..4 {
        let _ = workbench_shell::test_driver::scroll(&mut app, Pt(10_000_000.0));
        settle(&mut app, &mut surface);
    }
    let bottom = paint_floor_ms(&mut app, &mut surface);

    eprintln!("[perf] canvas paint median: top {top:.2}ms bottom {bottom:.2}ms");
    // A linear-in-offset regression measures WAY past this (5.4x at
    // 20k lines before the lazy sweep seed; grows with file size) —
    // the bound is ratio-based so machine speed cancels out.
    assert!(
        bottom < (top * 3.0).max(2.0),
        "painting the canvas diff's end must not cost more than its start: \
         top {top:.2}ms bottom {bottom:.2}ms"
    );
}

/// PERF REGRESSION: a huge file squashed into ONE viewport by folds
/// (two hunks, everything between folded) must paint at the same
/// cost as a small one — the fold gap's markup is never traversed
/// (dedicated shape/style interval lanes + per-segment sweeps).
#[test]
fn folded_squash_paint_cost_is_size_independent() {
    let floor_for = |line_count: usize| -> f64 {
        let fonts = AppFonts::embedded();
        let mut app = workbench_shell::app::workbench_app(fonts);
        let _ = app.add_window();

        let mut old_body = String::new();
        let mut new_body = String::new();
        for n in 0..line_count {
            if n == 0 || n == line_count - 1 {
                old_body.push_str(&format!("old change {n}\n"));
                new_body.push_str(&format!("new change {n}\n"));
            } else {
                old_body.push_str(&format!("same line {n}\n"));
                new_body.push_str(&format!("same line {n}\n"));
            }
        }
        let dense = |body: &str| {
            let mut markup = editor::markup::Markup::new();
            let mut at = 0u32;
            for line in body.split_inclusive('\n') {
                let len = line.len() as u32;
                for word in 0..5u32 {
                    let start = at + word * 4;
                    let end = (start + 3).min(at + len.saturating_sub(1));
                    if start < end {
                        markup.push_styled(
                            start..end,
                            editor::theme::StyleId::DiffAdded,
                            editor::markup::StyleWeight::OVERLAY,
                        );
                    }
                }
                at += len;
            }
            markup
        };
        let old = editor::document::Document::new(
            text::text::Text::from_string_exact(old_body.clone()),
            dense(&old_body),
        );
        let new = editor::document::Document::new(
            text::text::Text::from_string_exact(new_body.clone()),
            dense(&new_body),
        );
        let location = |name: &str, kind| {
            editor::location::ResourceLocation::new(
                kind,
                editor::location::Authority::new("test"),
                vec!["proj".to_owned(), name.to_owned()],
            )
        };
        let file = ::canvas::diff_canvas::CanvasFile {
            title: "big.md".to_owned(),
            old: location("big.md.old", editor::location::ResourceType::document()),
            new: location("big.md", editor::location::ResourceType::document()),
            added: Some(2),
            removed: Some(2),
            updated: 0,
        };
        let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
        let canvas = {
            let ui = app.ui_ctx();
            let mut store = app.store_mut();
            let changes = canvas_changes(&store);
            DiffCanvasView::seeded_for_tests(
                &mut store,
                &ui,
                changes,
                changesview::hichanges::CanvasSource::WorkingCopy {
                    folder: location("proj", editor::location::ResourceType::directory()),
                },
                file,
                built,
            )
        };
        let panel = face_panel(&mut app, canvas);
        assert!(app.open_panel(app.sole_window(), panel));

        let size = gfx::Size::new(Pt(550.0), Pt(400.0));
        let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
        for _ in 0..6 {
            let _ = workbench_shell::test_driver::animate(
                &mut app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
        let mut times = Vec::new();
        for _ in 0..10 {
            let started = std::time::Instant::now();
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        // The FLOOR, not the median: suite-load contention only ever
        // INFLATES a sample (it can never make a paint cheaper), so
        // the minimum is the true cost — and a genuinely linear paint
        // raises its floor just the same. Medians flaked under
        // parallel load (top 1.5ms, bottom "4.8ms" of descheduling).
        times
            .into_iter()
            .min_by(|a, b| a.partial_cmp(b).unwrap())
            .expect("samples")
    };

    let small = floor_for(5_000);
    let large = floor_for(200_000);
    eprintln!("[perf] squashed paint floor: 5k lines {small:.2}ms, 200k lines {large:.2}ms");
    assert!(
        large < (small * 3.0).max(2.0),
        "a fold-squashed viewport must paint independent of file size: \
         5k {small:.2}ms vs 200k {large:.2}ms"
    );
}

#[test]
fn a_full_click_on_host_text_keeps_host_focus() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    // Small diff: a changed head, unchanged middle, changed tail —
    // two before-cards on the inline face.
    let mut old_body = String::from("old head\n");
    let mut new_body = String::from("new head\n");
    for n in 0..30 {
        old_body.push_str(&format!("same line {n}\n"));
        new_body.push_str(&format!("same line {n}\n"));
    }
    old_body.push_str("old tail\n");
    new_body.push_str("new tail\n");

    himarkdown::register_handlers(&mut app);
    let theme = editor::theme::embedded();
    let old = himarkdown::document_from_markdown(&old_body, &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&new_body, &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "small.md".to_owned(),
        old: location("small.md.old", editor::location::ResourceType::document()),
        new: location("small.md", editor::location::ResourceType::document()),
        added: Some(2),
        removed: Some(2),
        updated: 0,
    };
    // A MISMATCHED build width — the real canvas arms at one width
    // and lands after a resize; the rewrap ride reconciles.
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(350.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    // The diff is dressed by the normalize lane, not at birth
    // (docs/no-diff-on-ui-thread) — the before-cards and host text land
    // at their real rows once it settles.
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let size = gfx::Size::new(Pt(550.0), Pt(750.0));
    let mut surface = gfx_raster::raster_tuple((1100, 1500)).expect("surface");
    for _ in 0..40 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }

    if std::env::var_os("HIMARK_SHOT").is_some() {
        let image = surface.snapshot();
        if let Some(data) = image.encode_png() {
            std::fs::write("/tmp/test-focus.png", &data[..]).unwrap();
        }
    }
    let host_focus = |app: &Himark| -> String {
        let store = app.store();
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = canvas
                    .probe_focus(store)
                    .into_iter()
                    .next()
                    .map(|(_, host, _)| host);
            }
        });
        shot.expect("the built row")
    };
    let full_click = |app: &mut Himark, y: Pt| {
        let _ = workbench_shell::test_driver::click(app, Pt(275.0), y, Pt(550.0), Pt(750.0));
        let _ = workbench_shell::test_driver::mouse_up(app, Pt(275.0), y);
    };

    // REGRESSION (the focus-trace hunt, 2026-09-18): MouseUp is
    // BROADCAST by containers, and a once-clicked before-card kept
    // its inner editor text-focused — so it claimed every later
    // release and its DragEnd yanked host focus back into the card
    // on every host click. Releases belong to the DRAG OWNER only.
    // Re-aimed 2026-10-13 against the painted frame (the canvas
    // rides the shared Scrolled now): the card's red band and the
    // first host line below it.
    // Re-aimed 2026-10-23 off the band geometry (the typographic
    // redesign: the summary strip and the file band above the body).
    let body_top = working_band_word(&app, Pt(550.0), "Side by side").1
        + ::canvas::diff_header::file_band_height(app.store()) * 0.5;
    let (card_y, text_y) = (body_top + Pt(15.0), body_top + Pt(75.0));
    full_click(&mut app, card_y);
    assert!(
        host_focus(&app).starts_with("Inlay"),
        "the card click focuses the card: {}",
        host_focus(&app)
    );

    full_click(&mut app, text_y);
    assert_eq!(
        host_focus(&app),
        "Text",
        "a full host click keeps host focus"
    );
    full_click(&mut app, text_y);
    assert_eq!(host_focus(&app), "Text", "…and stays on EVERY later click");

    let _ = workbench_shell::test_driver::mouse_move(&mut app, Pt(275.0), card_y);
    assert_eq!(host_focus(&app), "Text", "hovering the card moves nothing");

    // REGRESSION (2026-09-25): typing in the inline face composes an
    // exact operation; the landing that normalizes it must HEAL the
    // face in place — the old per-generation rebuild tore the inline
    // editor down mid-typing, snapping the caret (and focus) to the
    // top of the document.
    let inline_of = |app: &Himark| {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                let _app_docs = app.sole_documents();
                let app_docs = app.sole_documents();
                let store = app.store();
                shot = canvas
                    .probe_pair(
                        store,
                        &location("small.md", editor::location::ResourceType::document()),
                    )
                    .and_then(|id| documents::OpenDocuments::diff_view_ref(store, app_docs, id))
                    .and_then(|pair| pair.state.as_ref())
                    .and_then(|state| state.inline_editor());
            }
        });
        shot.expect("the built row's inline face")
    };
    let standing = inline_of(&app);
    assert!(workbench_shell::test_driver::type_text(&mut app, "x"));
    for _ in 0..20 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    assert_eq!(
        inline_of(&app),
        standing,
        "the landing heals the typed-in face in place — no rebuild"
    );
    assert_eq!(
        host_focus(&app),
        "Text",
        "the caret's focus survives the landing"
    );
}

#[test]
fn the_header_folds_toggles_and_answers_from_the_sticky_band() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );

    // Every line differs: dressed, nothing folds away — the sticky
    // band needs the row to overflow the viewport.
    let mut old_body = String::from("old head\n");
    let mut new_body = String::from("new head\n");
    for n in 0..60 {
        old_body.push_str(&format!("old line {n}\n"));
        new_body.push_str(&format!("new line {n}\n"));
    }
    old_body.push_str("old tail\n");
    new_body.push_str("new tail\n");

    himarkdown::register_handlers(&mut app);
    let theme = editor::theme::embedded();
    let old = himarkdown::document_from_markdown(&old_body, &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&new_body, &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "long.md".to_owned(),
        old: location("long.md.old", editor::location::ResourceType::document()),
        new: location("long.md", editor::location::ResourceType::document()),
        added: Some(2),
        removed: Some(2),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(750.0));
    let mut surface = gfx_raster::raster_tuple((1100, 1500)).expect("surface");
    let mut settle = |app: &mut Himark| {
        for _ in 0..12 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app);

    let probe = |app: &Himark| -> (
        Vec<(String, canvas::RowPhase, Pt)>,
        Vec<(String, editor::unified_diff::DiffLayout)>,
        Pt,
    ) {
        let store = app.store();
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = Some((
                    canvas.probe_rows(store),
                    canvas.probe_layouts(store),
                    canvas.probe_scroll_top(store),
                ));
            }
        });
        shot.expect("the canvas panel")
    };
    let click = |app: &mut Himark, x: Pt, y: Pt| {
        let _ = workbench_shell::test_driver::click(app, x, y, Pt(550.0), Pt(750.0));
        let _ = workbench_shell::test_driver::mouse_up(app, x, y);
    };

    let (rows, layouts, _) = probe(&app);
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].2 > Pt(0.0),
        "the diff row stands expanded: {rows:?}"
    );
    assert_eq!(
        layouts[0].1,
        editor::unified_diff::DiffLayout::Inline,
        "mounted inline"
    );

    // The band geometry, mirrored from FileBand: a press on the title
    // (at the code text edge) folds the file; the words trail at the
    // right inset — Side by side · Open pane · Open source, the face
    // word naming the OTHER face. The working-copy canvas heads with
    // its summary strip.
    let chrome_top = editor::env::Themes::of(app.store())
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    let (lead, right, gap, band, strip) = {
        let theme = editor::env::Themes::of(app.store());
        let window = theme.part(::editor::theme::WindowChrome::KEY);
        let diff = theme.part(::hikit::chrome::DiffChrome::KEY);
        (
            window.code_text_edge,
            Pt(550.0) - diff.band_pad_right,
            diff.band_gap,
            ::canvas::diff_header::file_band_height(app.store()),
            ::canvas::diff_summary::strip_height(app.store(), &app.ui_ctx())
                + ::canvas::changes_face::composer_band_height(app.store(), &app.ui_ctx()),
        )
    };
    let word = {
        let brief = hikit::ui::brief(app.store(), &app.ui_ctx());
        move |label: &str| brief.shaper.advance(&brief.font, label)
    };
    let face_x = |label: &str| {
        right - word("Open source") - gap - word("Open pane") - gap - word(label) * 0.5
    };
    let header_y = chrome_top + strip + band * 0.5;
    let chevron_x = lead + Pt(2.0);
    let face_x_inline = face_x("Side by side");
    let face_x_split = face_x("Inline");
    let face_x = face_x_inline;

    // The layout button flips the face…
    click(&mut app, face_x, header_y);
    settle(&mut app);
    assert_eq!(
        probe(&app).1[0].1,
        editor::unified_diff::DiffLayout::Split,
        "the face button flips inline → split"
    );

    // …the chevron folds the diff away (the row leaves the list, the
    // built view parks)…
    click(&mut app, chevron_x, header_y);
    settle(&mut app);
    let (rows, layouts, _) = probe(&app);
    assert_eq!(
        rows[0].2,
        Pt(0.0),
        "collapsed: no diff row stands: {rows:?}"
    );
    assert_eq!(rows[0].1, canvas::RowPhase::Built, "…but the build is kept");
    assert_eq!(layouts.len(), 1, "the parked row still answers probes");

    // …and the face word ("Inline" now) still routes INTO the parked
    // row.
    click(&mut app, face_x_split, header_y);
    settle(&mut app);
    assert_eq!(
        probe(&app).1[0].1,
        editor::unified_diff::DiffLayout::Inline,
        "toggling a collapsed file reaches the parked view"
    );

    // The chevron brings the diff back at its parked height.
    click(&mut app, chevron_x, header_y);
    settle(&mut app);
    let (rows, _, _) = probe(&app);
    assert!(rows[0].2 > Pt(0.0), "expanded again: {rows:?}");

    // Scroll the header behind the top edge: the list PLANTS it, and
    // the planted chevron folds the file exactly like the real one.
    // Past the commit control above the list, then 200 more.
    let past_head = ::canvas::changes_face::composer_band_height(app.store(), &app.ui_ctx());
    let _ = workbench_shell::test_driver::scroll(&mut app, Pt(200.0) + past_head);
    settle(&mut app);
    let (_, _, scrolled) = probe(&app);
    assert!(scrolled > Pt(0.0), "the canvas scrolled: {scrolled}");
    click(&mut app, chevron_x, chrome_top + band * 0.5);
    settle(&mut app);
    let (rows, _, _) = probe(&app);
    assert_eq!(
        rows[0].2,
        Pt(0.0),
        "the planted header's chevron collapsed the file: {rows:?}"
    );

    // The focused row offers the open roads on the focus chain —
    // cmd-enter ("workbench.open-in-full") needs nothing more.
    let offered =
        workbench_shell::app::palette_commands(app.store(), &app.ui_ctx(), app.sole_window());
    for id in ["workbench.open-in-full", "diff.open-pane"] {
        assert!(
            offered.iter().any(|presentable| presentable.id == id),
            "the focused canvas row offers {id}"
        );
    }
}

/// THE UNSAVEABLE FILE (2026-11-12): a commit canvas compares two
/// blobs of that revision, and the header's open used to hand the
/// after-blob to an ordinary pane — a document that takes typing and
/// that no host can store. The open lands on the file as it stands
/// now.
#[test]
fn a_commit_canvas_header_opens_the_current_file_not_the_blob() {
    type Asked = Arc<std::sync::Mutex<Vec<editor::location::ResourceLocation>>>;
    struct RecordingOpen(Asked);
    impl imba::effect::EffectHandler<himark::opening::OpenByLocationEffect> for RecordingOpen {
        async fn handle(
            &self,
            effect: himark::opening::OpenByLocationEffect,
        ) -> himark::app::AppCommand {
            self.0.lock().expect("asked").push(effect.location.clone());
            himark::opening::opened(
                effect.origin,
                himark::opening::OpenedDocument {
                    documents: effect.documents,
                    name: effect.location.name().to_owned(),
                    document: ::editor::test_document::plain_document("the file today"),
                    location: Some(effect.location),
                    primary: effect.primary,
                    target: effect.target,
                    focus: effect.focus,
                },
            )
        }
    }

    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let asked = Asked::default();
    app.register_handler::<himark::opening::OpenByLocationEffect>(RecordingOpen(Arc::clone(
        &asked,
    )));
    let _ = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );

    let path = || vec!["proj".to_owned(), "a.md".to_owned()];
    let working = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("test"),
        path(),
    );
    let blob = |revision: &str| {
        changesview::hichanges::before_ref_location("test", &format!("git:/{revision}"), path())
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: blob("parent"),
        new: blob("abc123"),
        added: Some(1),
        removed: Some(1),
        updated: 1,
    };
    let side = |body: &str| {
        editor::document::Document::new(
            text::text::Text::from_string_exact(body),
            editor::markup::Markup::new(),
        )
    };
    let built = prepared_pair(
        file.old.clone(),
        side("one\n"),
        file.new.clone(),
        side("One\n"),
        Pt(550.0),
    );
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            CanvasSource::Commit {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
                id: changesview::hichanges::Revision::new("abc123"),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(750.0));
    let mut surface = gfx_raster::raster_tuple((1100, 1500)).expect("surface");
    let mut settle = |app: &mut Himark| {
        for _ in 0..12 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app);

    // The band's "Open source" word, trailing at the right inset.
    // No commit block was read here, so the head above the band is
    // its insets alone.
    let (x, y) = {
        let theme = editor::env::Themes::of(app.store());
        let diff = theme.part(::hikit::chrome::DiffChrome::KEY);
        let brief = hikit::ui::brief(app.store(), &app.ui_ctx());
        let word = brief.shaper.advance(&brief.font, "Open source");
        (
            Pt(550.0) - diff.band_pad_right - word * 0.5,
            theme.part(::hikit::chrome::ToolbarChrome::KEY).height
                + diff.commit_pad_top
                + diff.commit_pad_bottom
                + ::canvas::diff_header::file_band_height(app.store()) * 0.5,
        )
    };
    let _ = workbench_shell::test_driver::click(&mut app, x, y, Pt(550.0), Pt(750.0));
    let _ = workbench_shell::test_driver::mouse_up(&mut app, x, y);
    settle(&mut app);

    assert_eq!(
        *asked.lock().expect("asked"),
        [working],
        "the open asked for the current file, never a revision's blob"
    );
}

/// THE FLICKER REGRESSION: a landed pair is a SEED, and its dressing
/// (honest markup, folds, the inline face) arrives in later batches.
/// The row must NOT show the undressed body in between — it wears the
/// skeleton at the RESERVED height until the view answers dressed,
/// then swaps ONCE. The stored row height is the observable: across
/// the whole settle it takes exactly two values — reserved, and the
/// final dressed height — never the tall undressed body.
#[test]
fn a_landing_row_wears_the_stub_until_the_diff_is_dressed() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();

    // A changed head over a long identical middle: undressed, the body
    // is ~90 lines tall; dressed, the middle folds away. Reserved,
    // dressed and undressed heights are three DISTINCT bands — if the
    // undressed body ever showed, the height trace would catch it.
    let mut body = String::from("head\n");
    for n in 0..80 {
        body.push_str(&format!("same line {n}\n"));
    }
    body.push_str("tail\n");
    let old = himarkdown::document_from_markdown(&format!("old head\n{body}"), &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&format!("new head\n{body}"), &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: location("a.md.old", editor::location::ResourceType::document()),
        new: location("a.md", editor::location::ResourceType::document()),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let row_height = |app: &Himark| -> Pt {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = canvas.probe_rows(app.store()).first().map(|row| row.2);
            }
        });
        shot.expect("the built row")
    };
    let reserved = row_height(&app);
    assert!(
        reserved > Pt(0.0) && reserved < Pt(300.0),
        "the landed SEED row stands at the reserved band, \
         not the undressed body: {reserved}"
    );

    let size = gfx::Size::new(Pt(550.0), Pt(750.0));
    let mut surface = gfx_raster::raster_tuple((1100, 1500)).expect("surface");
    let mut trace: Vec<Pt> = vec![reserved];
    for _ in 0..40 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        let height = row_height(&app);
        if (height - trace.last().copied().unwrap_or(Pt::ZERO)).abs() > Pt(0.25) {
            trace.push(height);
        }
    }

    assert!(
        trace.len() == 2 && trace[1] > reserved,
        "one swap: reserved → dressed, no striptease in between: {trace:?}"
    );
}

/// The DEPENDENCY the push road must honor: a diff changing height must
/// resize its canvas row — and it must land through the SYNC lane, not
/// paint. An edit to the target document regrows the diff; after the
/// normalize/repair land, a bare perform batch (NO draw between the
/// edit and the assert) must have moved the stored row height. The
/// list's paint SetHeight can't have fired without a paint, so a moved
/// height proves the canvas sync re-measured it.
#[test]
fn a_diff_height_change_resizes_its_canvas_row_through_sync() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();

    // A long identical middle so the first dressing folds it small.
    let mut body = String::from("head\n");
    for n in 0..80 {
        body.push_str(&format!("same line {n}\n"));
    }
    body.push_str("tail\n");
    // Sides differ at the head: a real diff stands, and its long
    // identical middle folds — so the row opens SHORT (folded).
    let old = himarkdown::document_from_markdown(&format!("old head\n{body}"), &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&format!("new head\n{body}"), &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let key = location("a.md", editor::location::ResourceType::document());
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: location("a.md.old", editor::location::ResourceType::document()),
        new: key.clone(),
        added: Some(0),
        removed: Some(0),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let draw_settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            let mut drained = false;
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
                drained = true;
            }
            if !drained {
                // A quiet round still runs a batch: the batch-tail
                // lanes (diff, dressing, canvas) are what converge the
                // state now — paint no longer carries probes.
                app.perform_batch(vec![workbench_shell::shell::viewport_resized(
                    app.sole_window(),
                    size,
                )]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    draw_settle(&mut app, &mut surface, 40);

    let row_height = |app: &Himark| -> Pt {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = canvas.probe_rows(app.store()).first().map(|row| row.2);
            }
        });
        shot.expect("the built row")
    };
    let folded = row_height(&app);
    assert!(
        folded > Pt(0.0),
        "the row stands at a folded height: {folded}"
    );

    // Edit the TARGET document in the identical run: the diff regrows a
    // changed region, so the fold there shrinks and the body grows.
    let target = documents::OpenDocuments::by_location(&app.store(), app.sole_documents(), &key)
        .expect("the row's registered target");
    {
        let theme = editor::env::Themes::of(&app.store());
        let app_docs = app.sole_documents();
        let mut store = app.store_mut();
        let mut document =
            documents::OpenDocuments::document(&store, app_docs, target).expect("target document");
        let text = document.text().to_string();
        let at = text.find("same line 40").expect("the identical run") as u32;
        let len = document.text().byte_count().min(u32::MAX as usize) as u32;
        let mut batch = imba::effect::Batch::new();
        document.edit(
            &operation::operation::Operation::insert_in(len, at, "CHANGED an inserted line\n"),
            &store,
            ui,
            &theme,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, app_docs, target, document);
    }

    // Settle: the diff rebased at the edit door, its resync re-dresses
    // and re-lays-out the row's body, and the command that reaches the
    // row resizes it (resize_row) — no O(rows) scan.
    draw_settle(&mut app, &mut surface, 40);

    let regrown = row_height(&app);
    assert!(
        regrown > folded + Pt(5.0),
        "the diff grew but its canvas row did not resize: {folded} -> {regrown}"
    );
}

// REGRESSION (2026-09-18): the canvas halves shipped with
// `reports_geometry: false`, so on the split face the BOUNDED
// editors never got the Viewport road — beyond the initial layout
// budget every line stayed a ~6px estimate, folds never collapsed,
// and the face opened onto thousands of pixels of blank wash. The
// halves now report geometry like the standalone pane's, resize to
// the half-pane width, and heal through the pair lane.
#[test]
fn the_split_face_folds_and_wraps_to_its_halves() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    let mut old_body = String::from("old head\n");
    let mut new_body = String::from("new head\n");
    for n in 0..600 {
        old_body.push_str(&format!("same line {n}\n"));
        new_body.push_str(&format!("same line {n}\n"));
    }
    old_body.push_str("old tail\n");
    new_body.push_str("new tail\n");

    himarkdown::register_handlers(&mut app);
    let theme = editor::theme::embedded();
    let old = himarkdown::document_from_markdown(&old_body, &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&new_body, &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "long.md".to_owned(),
        old: location("long.md.old", editor::location::ResourceType::document()),
        new: location("long.md", editor::location::ResourceType::document()),
        added: Some(2),
        removed: Some(2),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    // The diff is dressed by the normalize lane, not at birth
    // (docs/no-diff-on-ui-thread) — the folds appear once it lands.
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let mut settle = |app: &mut Himark| {
        for _ in 0..40 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app);

    let probe = |app: &Himark| {
        let store = app.store();
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = Some((canvas.probe_rows(store), canvas.probe_layouts(store)));
            }
        });
        shot.expect("the canvas panel")
    };
    let halves = |app: &Himark| {
        let store = app.store();
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = Some(canvas.probe_half_heights(store));
            }
        });
        shot.expect("the canvas panel")
    };
    let (rows, layouts) = probe(&app);
    assert_eq!(layouts[0].1, editor::unified_diff::DiffLayout::Inline);
    let inline_height = rows[0].2;
    assert!(
        inline_height < Pt(600.0),
        "the inline face folds the 600-line run: {inline_height}"
    );

    let chrome_top = editor::env::Themes::of(app.store())
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    let (face_x, band_y) = working_band_word(&app, Pt(550.0), "Side by side");
    let _ = workbench_shell::test_driver::click(&mut app, face_x, band_y, Pt(550.0), Pt(400.0));
    let _ = workbench_shell::test_driver::mouse_up(&mut app, face_x, band_y);
    settle(&mut app);
    settle(&mut app);

    let (rows, layouts) = probe(&app);
    assert_eq!(layouts[0].1, editor::unified_diff::DiffLayout::Split);
    assert!(
        rows[0].2 < inline_height + Pt(200.0),
        "the split face folds too — no blank wash of estimated lines \
         (was ~4350px when the halves never healed): {}",
        rows[0].2
    );
    let (left_height, right_height, _, left_width, right_width) = halves(&app)[0];
    assert!(
        (left_height - right_height).abs() <= Pt(0.5),
        "the halves stand aligned: {left_height} vs {right_height}"
    );
    assert!(
        left_width < Pt(350.0) && (left_width - right_width).abs() <= Pt(0.5),
        "each half wraps to the HALF-pane width: {left_width}/{right_width}"
    );

    // Back to inline: the row-level rewrap returns all editors to the
    // full row width, so the pair sync engages again.
    let (face_x, band_y) = working_band_word(&app, Pt(550.0), "Inline");
    let _ = workbench_shell::test_driver::click(&mut app, face_x, band_y, Pt(550.0), Pt(400.0));
    let _ = workbench_shell::test_driver::mouse_up(&mut app, face_x, band_y);
    settle(&mut app);
    settle(&mut app);
    settle(&mut app);
    let (rows, layouts) = probe(&app);
    assert_eq!(layouts[0].1, editor::unified_diff::DiffLayout::Inline);
    assert!(
        (rows[0].2 - inline_height).abs() < Pt(100.0),
        "the inline face comes back at its folded height: {} vs {inline_height}",
        rows[0].2
    );
    let (_, _, _, left_width, right_width) = halves(&app)[0];
    assert!(
        (left_width - right_width).abs() <= Pt(0.5) && left_width > Pt(350.0),
        "the halves rewrap to the full row width for the pair sync: \
         {left_width}/{right_width}"
    );
}

/// The unified-gate reconcile (docs/editor/diff-canvas.md §7): a populated
/// canvas follows the change set — stale rows rebuild IN PLACE (the
/// old build keeps showing until the fresh one lands), additions
/// splice in as lazy placeholders, removals retire, untouched rows
/// are not rebuilt.
#[test]
fn reconcile_follows_the_change_set_without_flashing() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let canvas_file = |name: &str, updated: u64| ::canvas::diff_canvas::CanvasFile {
        title: name.to_owned(),
        old: location(
            &format!("{name}.old"),
            editor::location::ResourceType::document(),
        ),
        new: location(name, editor::location::ResourceType::document()),
        added: Some(1),
        removed: Some(1),
        updated,
    };
    let built_diff = |file: &::canvas::diff_canvas::CanvasFile, old_body: &str, new_body: &str| {
        let old = editor::document::Document::new(
            text::text::Text::from_string_exact(old_body),
            editor::markup::Markup::new(),
        );
        let new = editor::document::Document::new(
            text::text::Text::from_string_exact(new_body),
            editor::markup::Markup::new(),
        );
        prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0))
    };

    let file_a = canvas_file("a.md", 1);
    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file_a.clone(),
            built_diff(&file_a, "one\ntwo\n", "one\nTWO\n"),
        )
    };

    let rows = view.probe_rows(&app.store());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, canvas::RowPhase::Built);

    // The same listing again: nothing moves, nothing rebuilds.
    let launched = view.reconcile_for_tests(&mut app.store_mut(), vec![file_a.clone()]);
    assert_eq!(launched, 0, "an unchanged entry must not rebuild");
    assert_eq!(view.probe_rows(&app.store())[0].1, canvas::RowPhase::Built);

    // The host touches a.md (stamp moves) and adds c.md.
    let mut file_a_touched = file_a.clone();
    file_a_touched.updated = 2;
    file_a_touched.added = Some(3);
    let file_c = canvas_file("c.md", 2);
    let launched = view.reconcile_for_tests(
        &mut app.store_mut(),
        vec![file_a_touched.clone(), file_c.clone()],
    );
    assert_eq!(launched, 1, "exactly the stale row relaunches its build");
    let rows = view.probe_rows(&app.store());
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        (rows[0].0.as_str(), rows[0].1),
        ("a.md", canvas::RowPhase::Built),
        "the stale row keeps showing its old build — no placeholder flash"
    );
    assert_eq!(
        (rows[1].0.as_str(), rows[1].1),
        ("c.md", canvas::RowPhase::Placeholder),
        "the addition arrives as a lazy placeholder"
    );

    // The relaunched build lands: still Built, swapped in place.
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(
            &mut store,
            &ui,
            file_a.new.clone(),
            built_diff(&file_a, "one\ntwo\n", "one\nTWO\nthree\n"),
        );
    }
    assert_eq!(view.probe_rows(&app.store())[0].1, canvas::RowPhase::Built);

    // A touch that does NOT move the stamp (host silence) rebuilds
    // nothing even though the reconcile ran.
    let launched = view.reconcile_for_tests(
        &mut app.store_mut(),
        vec![file_a_touched.clone(), file_c.clone()],
    );
    assert_eq!(launched, 0);

    // a.md leaves the change set (e.g. reverted): its rows retire.
    let launched = view.reconcile_for_tests(&mut app.store_mut(), vec![file_c.clone()]);
    assert_eq!(launched, 0);
    let rows = view.probe_rows(&app.store());
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "c.md");

    // Cleared entirely (the commit case): the canvas empties.
    let launched = view.reconcile_for_tests(&mut app.store_mut(), Vec::new());
    assert_eq!(launched, 0);
    assert!(view.probe_rows(&app.store()).is_empty());
}

/// The registered-document fix (docs/editor/diff-canvas.md §7):
/// a canvas row's target is the registered `OpenDocuments` document
/// for its location, and TYPING into it updates the row's tracked
/// diff — the bug that motivated moving rows off throwaway snapshots.
#[test]
fn typing_in_a_canvas_row_updates_its_diff() {
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    // The seed is the whole-replace; the diff is dressed by the normalize
    // lane, never at birth (docs/no-diff-on-ui-thread). Drive that lane so
    // identical sides settle to the identity before we assert on it.
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let settle = |app: &mut Himark| {
        for _ in 0..8 {
            let window = app.sole_window();
            app.perform_batch(vec![workbench_shell::shell::viewport_resized(window, size)]);
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
        }
    };

    let doc_loc = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };

    // Identical sides: the initial diff is the identity.
    let body = "hello\nworld\n";
    let old = editor::document::Document::new(
        text::text::Text::from_string_exact(body),
        editor::markup::Markup::new(),
    );
    let new = editor::document::Document::new(
        text::text::Text::from_string_exact(body),
        editor::markup::Markup::new(),
    );
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: doc_loc("a.md.old"),
        new: doc_loc("a.md"),
        added: Some(0),
        removed: Some(0),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));

    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
            },
            file,
            built,
        )
    };

    // The row's target IS the registered document for its location —
    // not a throwaway snapshot.
    let target_id =
        documents::OpenDocuments::by_location(&app.store(), app.sole_documents(), &doc_loc("a.md"))
            .expect("the canvas row registered its target document");

    // The diff the Diffs subsystem tracks for this row.
    let pair = view
        .probe_pair(&app.store(), &doc_loc("a.md"))
        .expect("a built pair");
    let diff_id = documents::OpenDocuments::diff_view_ref(&app.store(), app.sole_documents(), pair)
        .expect("the tracked diff view")
        .diff;

    let op_of = |app: &Himark| {
        documents::OpenDocuments::document_ref(app.store(), app.sole_documents(), target_id)
            .and_then(|document| {
                document
                    .diff(diff_id)
                    .map(|entry| entry.operation().clone())
            })
            .expect("the row's diff is tracked on the registered document")
    };
    let has_edit = |op: &operation::operation::Operation| {
        op.iter()
            .any(|o| !matches!(o, operation::op::Op::Retain(_)))
    };

    settle(&mut app);
    let before = op_of(&app);
    assert!(
        !has_edit(&before),
        "identical sides settle to the identity diff: {before:?}"
    );

    // Type an "X" after "hello" into the registered target document.
    {
        let theme = editor::env::Themes::of(&app.store());
        let app_docs = app.sole_documents();
        let mut store = app.store_mut();
        let mut document = documents::OpenDocuments::document(&store, app_docs, target_id)
            .expect("target document");
        let mut batch = imba::effect::Batch::new();
        let len = document.text().byte_count().min(u32::MAX as usize) as u32;
        document.edit(
            &operation::operation::Operation::insert_in(len, 5, "X"),
            &store,
            ui,
            &theme,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, app_docs, target_id, document);
    }

    let after = op_of(&app);
    assert_ne!(
        before, after,
        "typing into the row must update its tracked diff"
    );
    assert!(
        after
            .iter()
            .any(|o| matches!(o, operation::op::Op::Insert(text) if text == "X")),
        "the diff reflects the typed insert: {after:?}"
    );
}

/// The user's split: a plain editor pane edits a document whose diff
/// sits in an UNFOCUSED canvas row next to it. No command ever reaches
/// the row (a pushed event dies at the focus-routed virtualized list),
/// so the row's PAINT probe must notice the stale pair on its own and
/// resync — spacers, marks, folds, the adopted generation.
#[test]
fn an_unfocused_canvas_row_resyncs_from_the_dressing_sweep() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    himarkdown::register_handlers(&mut app);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let theme = editor::theme::embedded();
    let mut old_body = String::from("old head\n");
    let mut new_body = String::from("new head\n");
    for n in 0..30 {
        old_body.push_str(&format!("same line {n}\n"));
        new_body.push_str(&format!("same line {n}\n"));
    }
    old_body.push_str("old tail\n");
    new_body.push_str("new tail\n");
    let old = himarkdown::document_from_markdown(&old_body, &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&new_body, &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let key = location("a.md", editor::location::ResourceType::document());
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: location("a.md.old", editor::location::ResourceType::document()),
        new: key.clone(),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    let stale_now = |app: &Himark| -> bool {
        let mut shot = None;
        app.for_each_plugin_panel(&mut |panel| {
            let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) else {
                return;
            };
            let app_docs = app.sole_documents();
            let store = app.store();
            let Some(id) = canvas.probe_pair(store, &key) else {
                return;
            };
            let Some(pair) = documents::OpenDocuments::diff_view_ref(store, app_docs, id) else {
                return;
            };
            let (Some(state), Some(left), Some(right)) = (
                pair.state.as_ref(),
                documents::OpenDocuments::document_ref(store, app_docs, pair.left.document()),
                documents::OpenDocuments::document_ref(store, app_docs, pair.right.document()),
            ) else {
                return;
            };
            shot = Some(state.stale(left, right));
        });
        shot.expect("the built row's tracked pair")
    };

    settle(&mut app, &mut surface, 30);
    assert!(!stale_now(&app), "the seeded row settles fresh");

    // The out-of-pane edit through the document road — the row is not
    // focused, no command ever reaches it.
    let right_id = documents::OpenDocuments::by_location(&app.store(), app.sole_documents(), &key)
        .expect("the registered target");
    {
        let theme = editor::env::Themes::of(&app.store());
        let app_docs = app.sole_documents();
        let mut store = app.store_mut();
        let mut document =
            documents::OpenDocuments::document(&store, app_docs, right_id).expect("right document");
        let mut batch = imba::effect::Batch::new();
        let text = document.text().to_string();
        let at = text.find("same line 15").expect("the identical run") as u32;
        let len = document.text().byte_count().min(u32::MAX as usize) as u32;
        document.edit(
            &operation::operation::Operation::insert_in(len, at, "typed from the split editor\n"),
            &store,
            ui,
            &theme,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, app_docs, right_id, document);
    }
    assert!(stale_now(&app), "the edit leaves the row's pair stale");

    // NO paint from here. The batch-tail DRESSING sweep answers the
    // staleness itself: it resyncs the store-held view, the marks land
    // id-routed (AppCommand::DiffViewCommand), and the basis converges
    // with the row never painting once.
    let window = app.sole_window();
    for _ in 0..30 {
        runner.run();
        let mut drained = false;
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
            drained = true;
        }
        if !drained {
            app.perform_batch(vec![workbench_shell::shell::viewport_resized(window, size)]);
        }
    }
    assert!(
        !stale_now(&app),
        "the unfocused row resynced from the dressing sweep, paint-free"
    );
}

/// `Canvases::sync` is the tick driver that keeps canvas state current
/// off-paint (the reveal-after-change fix). It must reconcile stale
/// canvases and leave up-to-date ones untouched, without corrupting
/// the store-held state. (The change-set→row reconcile it delegates to
/// is covered by `reconcile_follows_the_change_set_without_flashing`;
/// full Changes population lives behind himark's session machinery.)
#[test]
fn canvases_sync_is_a_safe_no_op_when_current() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let doc_loc = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: doc_loc("a.md.old"),
        new: doc_loc("a.md"),
        added: Some(0),
        removed: Some(0),
        updated: 0,
    };
    let make = |body: &str| {
        editor::document::Document::new(
            text::text::Text::from_string_exact(body),
            editor::markup::Markup::new(),
        )
    };
    let old = make("hello\n");
    let new = make("hello\n");
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0));

    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
            },
            file,
            built,
        )
    };

    let before = view.probe_rows(&app.store());
    assert_eq!(before.len(), 1, "seeded one row");

    // The tick driver runs against every set-owned canvas — the real
    // batch tail (the sweep is a direct lane now).
    let window = app.sole_window();
    app.perform_batch(vec![workbench_shell::shell::viewport_resized(
        window,
        gfx::Size::new(Pt(400.0), Pt(300.0)),
    )]);

    // With no live Changes source the sync is a no-op: the row and its
    // registered pair survive intact (state not corrupted).
    let after = view.probe_rows(&app.store());
    assert_eq!(after, before, "sync must not disturb an up-to-date canvas");
    assert!(
        view.probe_pair(&app.store(), &doc_loc("a.md")).is_some(),
        "the row's registered pair survives a sync tick"
    );
}

/// Sticky headers ride the File key's COVER span (header + diff
/// child). The working-copy canvas reconciles on every host touch,
/// and its header resplice must re-assert the full cover — the bug
/// where it covered only itself killed sticky headers in the changes
/// view while the (never-reconciling) commit view kept them.
#[test]
fn reconcile_keeps_the_sticky_cover() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let (view, key, built2) = seeded_working_canvas(&mut app);
    assert_eq!(
        view.probe_cover(&app.store(), &key),
        Some(2),
        "a built expanded row: the File cover spans header + diff"
    );

    // A host touch: the stamp moves, reconcile resplices the header
    // (fresh stats) and relaunches the build.
    let launched = view.reconcile_for_tests(&mut app.store_mut(), vec![canvas_file(&key, 2)]);
    assert_eq!(launched, 1, "the stale row relaunches");
    assert_eq!(
        view.probe_cover(&app.store(), &key),
        Some(2),
        "the header resplice must keep the full sticky cover"
    );

    // The rebuild lands: still covered.
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(&mut store, &ui, key.clone(), built2);
    }
    assert_eq!(
        view.probe_cover(&app.store(), &key),
        Some(2),
        "a landed rebuild keeps the cover too"
    );
}

/// The after-commit state reaches the canvas as `CanvasListing::Empty`
/// (Ready status, zero files) — a populated canvas must retire its
/// rows and show the note, not hold the committed change set. The bug:
/// empty-as-`Pending` made a populated canvas ignore it entirely.
#[test]
fn a_committed_change_set_empties_the_canvas() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let (view, key, _built2) = seeded_working_canvas(&mut app);
    assert_eq!(view.probe_rows(&app.store()).len(), 1);

    // The commit: the host clears the set — READY and empty.
    view.adopt_for_tests(
        &mut app.store_mut(),
        7,
        ::canvas::diff_canvas::CanvasListing::Empty("no changes".to_owned()),
    );
    assert!(
        view.probe_rows(&app.store()).is_empty(),
        "the committed rows retire"
    );
    // Non-vacuous: the LIST rows are actually gone, not just `files`.
    assert!(
        view.probe_row_keys(&app.store()).is_empty(),
        "no list row survives the commit: {:?}",
        view.probe_row_keys(&app.store())
    );
    assert_eq!(
        view.probe_note(&app.store()).as_deref(),
        Some("no changes"),
        "…and the canvas says why it is empty"
    );

    // A transient computing state must NOT clear anything…
    view.adopt_for_tests(
        &mut app.store_mut(),
        8,
        ::canvas::diff_canvas::CanvasListing::Ready(vec![canvas_file(&key, 3)]),
    );
    assert_eq!(
        view.probe_rows(&app.store()).len(),
        1,
        "fresh change arrives"
    );
    view.adopt_for_tests(
        &mut app.store_mut(),
        9,
        ::canvas::diff_canvas::CanvasListing::Pending("computing…".to_owned()),
    );
    assert_eq!(
        view.probe_rows(&app.store()).len(),
        1,
        "a refetch's computing flicker holds the rows"
    );
}

/// Releasing a canvas's LAST view tears its rows down. The rows'
/// substance — both side documents, editors, tracked diffs — lives in
/// the session's shared OpenDocuments, and used to stay there for the
/// session's life after the canvas value was dropped. The working-copy
/// canvas is the deliberate exception: it keeps serving the next open.
#[test]
fn releasing_the_last_view_frees_the_rows_documents() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let location = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("test"),
        vec!["proj".to_owned()],
    );
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: location("a.md.old"),
        new: location("a.md"),
        added: Some(1),
        removed: Some(1),
        updated: 1,
    };
    let built = |file: &::canvas::diff_canvas::CanvasFile| {
        let old = editor::document::Document::new(
            text::text::Text::from_string_exact("one\n"),
            editor::markup::Markup::new(),
        );
        let new = editor::document::Document::new(
            text::text::Text::from_string_exact("One\n"),
            editor::markup::Markup::new(),
        );
        prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0))
    };
    let commit = changesview::hichanges::CanvasSource::Commit {
        folder: folder.clone(),
        id: changesview::hichanges::Revision::new("abc123"),
    };

    let (changes, documents) = {
        let store = app.store();
        let changes = canvas_changes(&store);
        let documents = changesview::hichanges::Changes::of(&store, changes)
            .expect("the window's change sets")
            .documents();
        (changes, documents)
    };
    let mut first = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            commit.clone(),
            file.clone(),
            built(&file),
        )
    };
    let registered = |app: &Himark| {
        let store = app.store();
        documents::OpenDocuments::by_location(&store, documents, &file.old).is_some()
            && documents::OpenDocuments::by_location(&store, documents, &file.new).is_some()
    };
    assert!(registered(&app), "the built row registered both sides");

    // A second view on the same source shares the canvas: releasing it
    // releases ONE ref, the rows stay.
    let mut second = DiffCanvasView::over(&mut app.store_mut(), changes, commit.clone());
    second.release(&mut app.store_mut());
    assert!(registered(&app), "one view still stands — nothing retires");

    // The LAST view goes (a navigation away, not a close): every row
    // tears down and both side documents leave the collection.
    first.release(&mut app.store_mut());
    assert!(
        !registered(&app),
        "the last release frees the rows' documents"
    );

    // The working-copy canvas is kept whole on release, by design.
    let wc_file = ::canvas::diff_canvas::CanvasFile {
        title: "b.md".to_owned(),
        old: location("b.md.old"),
        new: location("b.md"),
        ..file.clone()
    };
    let mut working = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy { folder },
            wc_file.clone(),
            built(&wc_file),
        )
    };
    working.release(&mut app.store_mut());
    assert!(
        documents::OpenDocuments::by_location(&app.store(), documents, &wc_file.new).is_some(),
        "the working-copy canvas keeps its rows for the next open"
    );
}

/// The prefetch horizon: arming one placeholder (its first paint) also
/// launches the builds just past it — capped by row count AND by
/// cumulative change mass, stopping at the first row that would
/// overflow — and nothing ever launches twice.
#[test]
fn an_armed_row_prefetches_a_bounded_horizon() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let location = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file =
        |name: &str, added: Option<i64>, removed: Option<i64>| ::canvas::diff_canvas::CanvasFile {
            title: name.to_owned(),
            old: location(&format!("{name}.old")),
            new: location(name),
            added,
            removed,
            updated: 1,
        };

    let built = |file: &::canvas::diff_canvas::CanvasFile| {
        let old = editor::document::Document::new(
            text::text::Text::from_string_exact("one\n"),
            editor::markup::Markup::new(),
        );
        let new = editor::document::Document::new(
            text::text::Text::from_string_exact("One\n"),
            editor::markup::Markup::new(),
        );
        prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(550.0))
    };

    let seed = file("seed.md", Some(1), Some(0));
    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        let prep = built(&seed);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
            },
            seed.clone(),
            prep,
        )
    };

    // Twelve light placeholders (weight 200 each) splice in lazily.
    let mut listing = vec![seed.clone()];
    for index in 0..12 {
        listing.push(file(&format!("f{index:02}.md"), Some(100), Some(100)));
    }
    let launched = view.reconcile_for_tests(&mut app.store_mut(), listing.clone());
    assert_eq!(launched, 0, "additions splice in as lazy placeholders");

    // Arming f00 launches ONLY itself and AIMS the queue at the
    // row-capped horizon — speculation is a trickle, never a flood.
    let launched = view.arm_for_tests(&mut app.store_mut(), &location("f00.md"), Pt(400.0));
    assert_eq!(launched, 1, "the arm launches itself alone");
    let queue = view.probe_prefetch_queue(&app.store());
    assert_eq!(queue.len(), 8, "the queue holds the row-capped horizon");
    assert_eq!(queue[0], location("f01.md"));

    // The batch-tail pump drains ONE open and stays quiet while it is
    // in flight; the landing admits the next.
    assert_eq!(view.pump_for_tests(&mut app.store_mut()), 1);
    assert_eq!(
        view.pump_for_tests(&mut app.store_mut()),
        0,
        "one in flight"
    );
    let f01 = file("f01.md", Some(100), Some(100));
    let prep = built(&f01);
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(&mut store, &ui, location("f01.md"), prep);
    }
    assert_eq!(
        view.pump_for_tests(&mut app.store_mut()),
        1,
        "the landing admits the next speculative open"
    );

    // Heavy rows hit the MASS cap: the horizon takes one 3000-line
    // entry, then stops at the next one that would overflow — the
    // small file behind the wall waits for its own arm.
    listing.push(file("g00.md", Some(1500), Some(1500)));
    listing.push(file("g01.md", Some(1500), Some(1500)));
    listing.push(file("h00.md", None, None));
    let launched = view.reconcile_for_tests(&mut app.store_mut(), listing);
    assert_eq!(launched, 0);
    let launched = view.arm_for_tests(&mut app.store_mut(), &location("f09.md"), Pt(400.0));
    assert_eq!(launched, 1);
    let queue = view.probe_prefetch_queue(&app.store());
    assert_eq!(
        queue,
        vec![location("f10.md"), location("f11.md"), location("g00.md")],
        "one heavy row fits the mass budget, then the wall stops the walk"
    );
}

fn canvas_file(
    key: &editor::location::ResourceLocation,
    updated: u64,
) -> ::canvas::diff_canvas::CanvasFile {
    ::canvas::diff_canvas::CanvasFile {
        title: "a.md".to_owned(),
        old: editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), "a.md.old".to_owned()],
        ),
        new: key.clone(),
        added: Some(1),
        removed: Some(1),
        updated,
    }
}

fn seeded_working_canvas(
    app: &mut Himark,
) -> (
    DiffCanvasView,
    editor::location::ResourceLocation,
    documents::diff_views::OpenedDiffPair,
) {
    let key = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("test"),
        vec!["proj".to_owned(), "a.md".to_owned()],
    );
    let file = canvas_file(&key, 1);
    let make = |body: &str| {
        editor::document::Document::new(
            text::text::Text::from_string_exact(body),
            editor::markup::Markup::new(),
        )
    };
    let built = |old_body: &str, new_body: &str| {
        prepared_pair(
            file.old.clone(),
            make(old_body),
            file.new.clone(),
            make(new_body),
            Pt(550.0),
        )
    };
    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
            },
            file.clone(),
            built("one\n", "ONE\n"),
        )
    };
    (view, key, built("one\n", "ONE!\n"))
}

/// Retiring a file that was RESTAMPED (so its header was respliced by
/// `refresh_header`) must remove BOTH its rows — the header and the
/// diff child. The cover-shrinking bug orphaned the diff row: `retire`
/// spliced only the header the corrupted cover pointed at, `files`
/// dropped the key, and the diff row lingered forever — "stale files
/// not removed."
#[test]
fn a_retired_file_leaves_no_orphan_row() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let loc = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = |name: &str, updated: u64| ::canvas::diff_canvas::CanvasFile {
        title: name.to_owned(),
        old: loc(&format!("{name}.old")),
        new: loc(name),
        added: Some(1),
        removed: Some(1),
        updated,
    };
    let make = |b: &str| {
        editor::document::Document::new(
            text::text::Text::from_string_exact(b),
            editor::markup::Markup::new(),
        )
    };
    let built = |name: &str, o: &str, n: &str| {
        prepared_pair(
            loc(&format!("{name}.old")),
            make(o),
            loc(name),
            make(n),
            Pt(550.0),
        )
    };

    // Seed a.md built, then reconcile in b.md and build it too.
    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["proj".to_owned()],
                ),
            },
            file("a.md", 1),
            built("a.md", "a\n", "A\n"),
        )
    };
    view.reconcile_for_tests(&mut app.store_mut(), vec![file("a.md", 1), file("b.md", 1)]);
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(&mut store, &ui, loc("b.md"), built("b.md", "b\n", "B\n"));
    }

    // RESTAMP a.md — this runs `refresh_header(a.md)` (the cover
    // resplice), then relaunches; the relaunch lands.
    view.reconcile_for_tests(&mut app.store_mut(), vec![file("a.md", 2), file("b.md", 1)]);
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(&mut store, &ui, loc("a.md"), built("a.md", "a\n", "AA\n"));
    }
    assert_eq!(
        view.probe_cover(&app.store(), &loc("a.md")),
        Some(2),
        "the restamped file keeps its two-row cover"
    );

    // Now RETIRE a.md (it left the change set). Both its rows must go.
    view.reconcile_for_tests(&mut app.store_mut(), vec![file("b.md", 1)]);
    let keys = view.probe_row_keys(&app.store());
    assert!(
        !keys.iter().any(|k| k.contains("a.md")),
        "no a.md row of any kind survives: {keys:?}"
    );
    assert_eq!(
        keys,
        vec!["File:b.md".to_owned(), "Diff:b.md".to_owned()],
        "exactly b.md's header + diff remain: {keys:?}"
    );
}

/// The membership invariant behind the staleness gate: whenever the
/// canvas's stamp equals the feed's generation, its File rows must be
/// exactly the last adopted READY listing. A deterministic random walk
/// over adopt (Ready/Pending/Empty) following the probe discipline —
/// adopt only when stale — with the model checked after every step.
#[test]
fn membership_follows_every_adopted_listing() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();

    let pool: Vec<editor::location::ResourceLocation> = (0..8)
        .map(|index| {
            editor::location::ResourceLocation::new(
                editor::location::ResourceType::document(),
                editor::location::Authority::new("test"),
                vec!["proj".to_owned(), format!("f{index}.md")],
            )
        })
        .collect();
    let source = changesview::hichanges::CanvasSource::WorkingCopy {
        folder: editor::location::ResourceLocation::new(
            editor::location::ResourceType::directory(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned()],
        ),
    };
    let view = {
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::over(&mut store, changes, source)
    };

    let mut lcg: u64 = 0x5eed_cafe;
    let mut rand = move || {
        lcg = lcg
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        lcg >> 33
    };

    let mut generation: u64 = 1;
    let mut seen: Option<u64> = None;
    let mut expected: Option<Vec<String>> = None; // None = never populated

    for step in 0..400 {
        let roll = rand() % 10;
        let listing = match roll {
            0 => ::canvas::diff_canvas::CanvasListing::Pending("computing…".to_owned()),
            1 => ::canvas::diff_canvas::CanvasListing::Empty("no changes".to_owned()),
            _ => {
                let mut files: Vec<::canvas::diff_canvas::CanvasFile> = pool
                    .iter()
                    .filter(|_| rand() % 2 == 0)
                    .map(|key| canvas_file(key, generation))
                    .collect();
                if files.is_empty() {
                    files.push(canvas_file(&pool[0], generation));
                }
                files.sort_by(|a, b| a.new.name().cmp(b.new.name()));
                ::canvas::diff_canvas::CanvasListing::Ready(files)
            }
        };

        // The probe discipline: refresh only when stale.
        if seen == Some(generation) {
            generation += 1; // the feed always bumps before the next look
            continue;
        }
        // Mirror adopt's stamping rules (stamp only on a consumed listing).
        match &listing {
            ::canvas::diff_canvas::CanvasListing::Pending(_) => {}
            ::canvas::diff_canvas::CanvasListing::Empty(_) => {
                seen = Some(generation);
                if expected.is_some() {
                    expected = Some(Vec::new());
                }
            }
            ::canvas::diff_canvas::CanvasListing::Ready(files) => {
                seen = Some(generation);
                expected = Some(
                    files
                        .iter()
                        .map(|file| format!("File:{}", file.new.name()))
                        .collect(),
                );
            }
        }
        view.adopt_for_tests(&mut app.store_mut(), generation, listing);

        let rows: Vec<String> = view
            .probe_row_keys(&app.store())
            .into_iter()
            .filter(|key| key.starts_with("File:"))
            .collect();
        if let Some(expected) = &expected {
            assert_eq!(
                &rows, expected,
                "step {step}: rows diverged from the adopted listing (gen {generation})"
            );
        }
        generation += 1;
    }
}

#[test]
fn membership_minimal_repro() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    let key = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let source = changesview::hichanges::CanvasSource::WorkingCopy {
        folder: editor::location::ResourceLocation::new(
            editor::location::ResourceType::directory(),
            editor::location::Authority::new("test"),
            vec!["proj".to_owned()],
        ),
    };
    let view = {
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::over(&mut store, changes, source)
    };
    let ready = |names: &[&str], gen: u64| {
        ::canvas::diff_canvas::CanvasListing::Ready(
            names
                .iter()
                .map(|name| canvas_file(&key(name), gen))
                .collect(),
        )
    };

    view.adopt_for_tests(&mut app.store_mut(), 1, ready(&["f0.md", "f1.md"], 1));
    eprintln!("after populate: {:?}", view.probe_row_keys(&app.store()));

    view.adopt_for_tests(&mut app.store_mut(), 2, ready(&["f6.md"], 2));
    eprintln!("after swap to f6: {:?}", view.probe_row_keys(&app.store()));

    view.adopt_for_tests(&mut app.store_mut(), 3, ready(&["f0.md", "f6.md"], 3));
    let keys = view.probe_row_keys(&app.store());
    eprintln!("after f0+f6: {keys:?}");
    assert_eq!(
        keys,
        vec![
            "File:f0.md".to_owned(),
            "Diff:f0.md".to_owned(),
            "File:f6.md".to_owned(),
            "Diff:f6.md".to_owned(),
        ],
    );
}

/// Canvas rows hold their pairs EMBEDDED: they never surface as
/// session rows (the peeker once drowned in bare "Diff" entries), and
/// a rebuild replaces the standing pair instead of leaking it.
#[test]
fn canvas_pairs_stay_embedded_and_rebuilds_do_not_leak() {
    let fonts = AppFonts::embedded();
    let mut app = workbench_shell::app::workbench_app(fonts);
    let _ = app.add_window();
    let (view, key, built2) = seeded_working_canvas(&mut app);

    assert_eq!(
        documents::OpenDocuments::diff_view_count(&app.store(), app.sole_documents()),
        1,
        "one built row, one pair"
    );
    assert!(
        documents::OpenDocuments::pair_ids(&app.store(), app.sole_documents()).is_empty(),
        "an embedded pair is no state row"
    );

    // A host touch rebuilds the row: the landing replaces the pair.
    let launched = view.reconcile_for_tests(&mut app.store_mut(), vec![canvas_file(&key, 2)]);
    assert_eq!(launched, 1);
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(&mut store, &ui, key.clone(), built2);
    }
    assert_eq!(
        documents::OpenDocuments::diff_view_count(&app.store(), app.sole_documents()),
        1,
        "the rebuild replaced the pair — no leak"
    );
    assert!(documents::OpenDocuments::pair_ids(&app.store(), app.sole_documents()).is_empty());
}

/// Navigation to a document FROM a canvas diff stays in the canvas: a target
/// in the diffed file goes to the byte in the row's face (lifting a
/// fold over it), a target in another file of the canvas reveals
/// that row and goes to the byte there, and only a target outside
/// the canvas opens an editor pane.
#[test]
fn navigation_from_a_canvas_diff_stays_in_the_canvas() {
    use documents::OpenDocuments;
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let window = app.add_window();
    // The open road's fetch, stubbed: an unopened target lands built.
    struct StubOpen;
    impl imba::effect::EffectHandler<himark::opening::OpenByLocationEffect> for StubOpen {
        async fn handle(
            &self,
            effect: himark::opening::OpenByLocationEffect,
        ) -> himark::app::AppCommand {
            himark::opening::opened(
                effect.origin,
                himark::opening::OpenedDocument {
                    documents: effect.documents,
                    name: effect.location.name().to_owned(),
                    document: ::editor::test_document::plain_document("fn c() {}\n"),
                    location: Some(effect.location),
                    primary: effect.primary,
                    target: effect.target,
                    focus: effect.focus,
                },
            )
        }
    }
    app.register_handler::<himark::opening::OpenByLocationEffect>(StubOpen);
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let document = editor::location::ResourceType::document();
    // a.rs: forty changed lines (a row taller than the viewport, so
    // revealing b.rs's row below it has to scroll), then a long
    // identical tail the diff folds; the same-file target sits deep
    // in that tail.
    let body = |head: &str| {
        let mut text = String::new();
        for n in 0..40 {
            text.push_str(&format!("{head} line {n}\n"));
        }
        for n in 0..80 {
            text.push_str(&format!("same line {n}\n"));
        }
        text
    };
    let file_a = ::canvas::diff_canvas::CanvasFile {
        title: "a.rs".to_owned(),
        old: location("a.rs.old", document.clone()),
        new: location("a.rs", document.clone()),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    let file_b = ::canvas::diff_canvas::CanvasFile {
        title: "b.rs".to_owned(),
        old: location("b.rs.old", document.clone()),
        new: location("b.rs", document.clone()),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    let built_a = prepared_pair(
        file_a.old.clone(),
        ::editor::test_document::plain_document(&body("old a")),
        file_a.new.clone(),
        ::editor::test_document::plain_document(&body("new a")),
        Pt(550.0),
    );
    let built_b = prepared_pair(
        file_b.old.clone(),
        ::editor::test_document::plain_document("old b\nfn b() {}\n"),
        file_b.new.clone(),
        ::editor::test_document::plain_document("new b\nfn b() {}\n"),
        Pt(550.0),
    );
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        let view = DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file_a.clone(),
            built_a,
        );
        view.reconcile_for_tests(&mut store, vec![file_a.clone(), file_b.clone()]);
        view.land_for_tests(&mut store, &ui, file_b.new.clone(), built_b);
        view
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let mut settle = |app: &mut Himark| {
        for _ in 0..12 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app);

    let documents = app.sole_documents();
    let canvas_view = |app: &Himark| -> DiffCanvasView {
        let mut found = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(view) = ::canvas::faces::canvas_of(panel.as_any()) {
                found = Some(view.clone());
            }
        });
        found.expect("the canvas panel")
    };
    let pair_a = canvas_view(&app)
        .probe_pair(app.store(), &file_a.new)
        .expect("a.rs built");
    let (right_a, face_a, marks_a) = {
        let held = OpenDocuments::diff_view_ref(app.store(), documents, pair_a).expect("pair a");
        let state = held.state.as_ref().expect("dressed");
        (
            held.right.document(),
            state.inline_editor().expect("the inline face"),
            state.right_marks_oracle(),
        )
    };
    let offset = |app: &Himark, id: documents::DocumentId, line: u32, col: u32| -> u32 {
        let document = OpenDocuments::document_ref(app.store(), documents, id).expect("doc");
        documents::text_ext::offset_at(
            &mut document.text().view(),
            documents::text_ext::LineCol { line, col },
        ) as u32
    };
    let byte_a = offset(&app, right_a, 61, 5);
    let hidden_at = |app: &Himark| -> bool {
        let document = OpenDocuments::document_ref(app.store(), documents, right_a).expect("a");
        document
            .feature_markup(marks_a)
            .map(|markup| editor::split_diff::fold_strip_ranges(markup, marks_a))
            .unwrap_or_default()
            .iter()
            .any(|range| range.start <= byte_a && byte_a < range.end)
    };
    assert!(
        hidden_at(&app),
        "the identical tail is folded over the target"
    );
    let panes_before = app.pane_count();
    let navigate =
        |app: &mut Himark, target: editor::location::ResourceLocation, line: u32| {
            assert!(app.perform_batch(vec![workbench_shell::shell::windowed(
                window,
                workbench_shell::links::open_target(editor::link::LinkTarget::Location {
                    location: target,
                    range: Some(
                        documents::text_ext::LineCol { line, col: 5 }
                            ..documents::text_ext::LineCol { line, col: 9 },
                    ),
                }),
            )]));
        };

    // 1. The diffed file itself: inside the row, fold lifted.
    navigate(&mut app, file_a.new.clone(), 61);
    settle(&mut app);
    assert_eq!(app.pane_count(), panes_before, "no editor pane opened");
    let document = OpenDocuments::document_ref(app.store(), documents, right_a).expect("a");
    assert_eq!(
        document.caret_byte(face_a),
        byte_a,
        "the row's face took the caret"
    );
    assert!(!hidden_at(&app), "the fold over the target lifted");

    // 2. Another file of the canvas: its row reveals, its face goes.
    let pair_b = canvas_view(&app)
        .probe_pair(app.store(), &file_b.new)
        .expect("b.rs built");
    let (right_b, face_b) = {
        let held = OpenDocuments::diff_view_ref(app.store(), documents, pair_b).expect("pair b");
        (
            held.right.document(),
            held.state
                .as_ref()
                .expect("dressed")
                .inline_editor()
                .expect("face"),
        )
    };
    let scroll_before = canvas_view(&app).probe_scroll_top(app.store());
    navigate(&mut app, file_b.new.clone(), 1);
    settle(&mut app);
    assert!(
        canvas_view(&app).probe_scroll_top(app.store()) > scroll_before,
        "the canvas revealed b.rs's row below a.rs's tall one"
    );
    assert_eq!(app.pane_count(), panes_before, "still no editor pane");
    let byte_b = offset(&app, right_b, 1, 5);
    let document = OpenDocuments::document_ref(app.store(), documents, right_b).expect("b");
    assert_eq!(
        document.caret_byte(face_b),
        byte_b,
        "b.rs's face took the caret"
    );

    // 3. An unchanged file: not in the canvas, an editor opens on it.
    let elsewhere = location("c.rs", editor::location::ResourceType::document());
    navigate(&mut app, elsewhere, 0);
    settle(&mut app);
    assert_eq!(
        app.focused_document_text().as_deref(),
        Some("fn c() {}\n"),
        "the unchanged file opened in an editor pane"
    );
}

/// Completion serves a canvas row's face: the pane's services reach
/// the hosted editor through the canvas's own envelope — the explicit
/// trigger asks at the face's caret, the landing opens the popup on
/// it, and a pick writes into the diffed document.
#[test]
fn completion_serves_a_canvas_diff_face() {
    use documents::OpenDocuments;
    use imba::event::{Key, Modifiers};
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let window = app.add_window();
    struct StubLsp(Arc<std::sync::atomic::AtomicUsize>);
    impl imba::effect::EffectHandler<::editor::completion::CompletionEffect> for StubLsp {
        async fn handle(
            &self,
            _effect: ::editor::completion::CompletionEffect,
        ) -> Option<::editor::completion::Completion> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(::editor::completion::Completion {
                items: vec![::editor::completion::CompletionItem {
                    label: "push".to_owned(),
                    detail: None,
                    filter_text: None,
                    sort_text: Some("0".to_owned()),
                    edit: None,
                    insert_text: Some("push".to_owned()),
                }],
                incomplete: false,
            })
        }
    }
    let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    app.register_handler::<::editor::completion::CompletionEffect>(StubLsp(Arc::clone(&asks)));
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "main.rs".to_owned(),
        old: location("main.rs.old", editor::location::ResourceType::document()),
        new: location("main.rs", editor::location::ResourceType::document()),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    let built = prepared_pair(
        file.old.clone(),
        ::editor::test_document::plain_document("old "),
        file.new.clone(),
        ::editor::test_document::plain_document("value "),
        Pt(550.0),
    );
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file.clone(),
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));
    let size = gfx::Size::new(Pt(550.0), Pt(750.0));
    let mut surface = gfx_raster::raster_tuple((1100, 1500)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..12 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);

    let documents = app.sole_documents();
    let pair = {
        let mut found = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(view) = ::canvas::faces::canvas_of(panel.as_any()) {
                found = view.probe_pair(app.store(), &file.new);
            }
        });
        found.expect("the row built")
    };
    let (right, face) = {
        let held = OpenDocuments::diff_view_ref(app.store(), documents, pair).expect("pair");
        (
            held.right.document(),
            held.state
                .as_ref()
                .expect("dressed")
                .inline_editor()
                .expect("face"),
        )
    };
    let text = |app: &Himark| -> String {
        let document = OpenDocuments::document_ref(app.store(), documents, right).expect("right");
        let mut view = document.text().view();
        let end = view.byte_count();
        view.byte_string(0, end)
    };
    // Click the face far right, past "value ": the caret lands at the
    // line end and the face holds the keyboard.
    // (Re-aimed off the band geometry, 2026-10-23.)
    let face_y = working_band_word(&app, Pt(550.0), "Side by side").1
        + ::canvas::diff_header::file_band_height(app.store()) * 0.5
        + Pt(45.0);
    let _ = workbench_shell::test_driver::click(&mut app, Pt(450.0), face_y, Pt(550.0), Pt(750.0));
    let _ = workbench_shell::test_driver::mouse_up(&mut app, Pt(450.0), face_y);
    settle(&mut app, &mut surface);
    let focus = OpenDocuments::document_ref(app.store(), documents, right)
        .expect("right")
        .focus(face);
    assert_ne!(
        focus,
        editor::editor_view::EditorFocus::None,
        "the row's face holds the keyboard"
    );
    let caret = OpenDocuments::document_ref(app.store(), documents, right)
        .expect("right")
        .caret_byte(face);
    assert!(caret > 0, "the click placed the caret in the face: {caret}");

    let completion_open = |app: &Himark| -> bool {
        OpenDocuments::document_ref(app.store(), documents, right)
            .is_some_and(|document| document.completion(face).open())
    };
    let frame = |surface: &mut gfx_raster::Surface| -> Vec<u8> {
        let (_, _, pixels) = surface.rgba();
        pixels
    };
    let quiet = frame(&mut surface);
    let trigger = workbench_shell::app::palette_commands(app.store(), &app.ui_ctx(), window)
        .into_iter()
        .find(|presentable| presentable.id == "completion.trigger")
        .expect("the trigger command registered")
        .command;
    assert!(app.perform_batch(vec![trigger]));
    assert!(completion_open(&app), "the explicit ask opened on the face");
    settle(&mut app, &mut surface);
    // The popup PAINTS: the rows below the clicked line (y 240, one
    // line tall) change against the quiet frame. A canvas row is a
    // list child realized per traversal, and the window never saw
    // the face's popup until the list surfaced it.
    let popped = frame(&mut surface);
    if std::env::var_os("HIMARK_SHOT").is_some() {
        let image = surface.snapshot();
        if let Some(data) = image.encode_png() {
            std::fs::write("/tmp/test-completion.png", &data[..]).unwrap();
        }
    }
    let changed_below = (250..1500)
        .flat_map(|y| (0..1100).map(move |x| (y * 1100 + x) * 4))
        .filter(|&at| quiet[at..at + 3] != popped[at..at + 3])
        .count();
    assert!(
        changed_below > 1000,
        "the popup paints under the caret line ({changed_below} pixels changed)"
    );
    let focus = OpenDocuments::document_ref(app.store(), documents, right)
        .expect("right")
        .focus(face);
    assert!(
        completion_open(&app),
        "the popup survives the settle ticks (face focus {focus:?})"
    );
    let rows = OpenDocuments::document_ref(app.store(), documents, right)
        .map(|document| document.completion(face).row_labels())
        .unwrap_or_default();
    assert_eq!(
        rows,
        vec!["push".to_owned()],
        "the landing filled the popup (asks {})",
        asks.load(std::sync::atomic::Ordering::Relaxed)
    );

    let before = text(&app);
    assert!(workbench_shell::test_driver::key(
        &mut app,
        Key::Enter,
        Modifiers::default()
    ));
    settle(&mut app, &mut surface);
    let after = text(&app);
    assert_ne!(after, before, "the pick wrote into the diffed document");
    assert!(after.contains("push"), "the picked item landed: {after:?}");
    assert!(!completion_open(&app), "the popup closed on the pick");
}

/// A long line in a NARROW canvas softwraps — and every wrapped
/// continuation row starts where the first row's text starts, never
/// under the gutter numbers. (It did: continuations painted from
/// x 0 across the gutter at narrow panes.)
#[test]
fn a_wrapped_canvas_line_stays_off_the_gutter() {
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let _window = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "main.rs".to_owned(),
        old: location("main.rs.old", editor::location::ResourceType::document()),
        new: location("main.rs", editor::location::ResourceType::document()),
        added: Some(1),
        removed: Some(1),
        updated: 0,
    };
    // Enough changed lines ABOVE the long one that the rewrap's
    // bounded sync repair runs out of budget before reaching it —
    // the pair repair lane must heal the INLINE face's tail too
    // (it didn't: the face kept the stale wide wrap forever).
    let mut old_body = String::new();
    let mut new_body = String::new();
    for n in 0..90 {
        old_body.push_str(&format!("    pad_{n:03}_a\n"));
        new_body.push_str(&format!("    pad_{n:03}_b\n"));
    }
    new_body.push_str(
        "            let wrapped = alpha_bravo_charlie + delta_echo_foxtrot + golf_hotel_india + juliett_kilo_lima + mike_november_oscar;\n",
    );
    let built = prepared_pair(
        file.old.clone(),
        ::editor::test_document::plain_document(&old_body),
        file.new.clone(),
        ::editor::test_document::plain_document(&new_body),
        // Prepared WIDER than the pane will be — the mounted road's
        // reality: the pair is built at the width of the moment and
        // the pane narrows later. The row-level rewrap must re-lay
        // the face at the shown width, ALL of it.
        Pt(550.0),
    );
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file.clone(),
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));
    let size = gfx::Size::new(Pt(215.0), Pt(300.0));
    let mut surface = gfx_raster::raster_tuple((430, 600)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..16 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    settle(&mut app, &mut surface);
    // Slam the panel's scroller to the clamp: the long line lives at
    // the very tail, past the rewrap's sync budget.
    for _ in 0..6 {
        let _ = workbench_shell::test_driver::scroll_at(&mut app, Pt(107.5), Pt(150.0), Pt(2000.0));
        settle(&mut app, &mut surface);
    }
    if std::env::var_os("HIMARK_SHOT").is_some() {
        let image = surface.snapshot();
        if let Some(data) = image.encode_png() {
            std::fs::write("/tmp/test-wrap.png", &data[..]).unwrap();
        }
    }
    let (_, _, pixels) = surface.rgba();
    // The leftmost lit column per thin row band at the clamp. The
    // pads are indented 4 spaces; the long line's first row 12; its
    // wrapped CONTINUATIONS sit at column 0 — present ONLY when the
    // tail actually re-wrapped at the pane width (stale wide splits
    // paint the line as one clipped row), and never left of the
    // text column (never under the gutter numbers).
    let leftmost = |y0: usize, y1: usize| -> Option<usize> {
        // From 20: the canvas edge stripe at x~6 is not text. The
        // threshold wants BRIGHT code glyphs — the gutter's dim
        // numbers stay under it, so a number is never mistaken for
        // a stray continuation.
        (20..430).find(|&x| {
            (y0..y1).any(|y| {
                let at = (y * 430 + x) * 4;
                let (r, g, b) = (pixels[at], pixels[at + 1], pixels[at + 2]);
                (r as u16 + g as u16 + b as u16) > 550
            })
        })
    };
    let starts: Vec<(usize, usize)> = (0..590)
        .step_by(10)
        .filter_map(|y| leftmost(y, y + 10).map(|x| (y, x)))
        .collect();
    assert!(!starts.is_empty(), "the clamp shows text");
    // Column 0 sits at the GUTTER's edge (the theme knows it); the
    // pads are indented 4 spaces, the long line's first row 12 —
    // only its wrapped CONTINUATIONS touch column 0, and only when
    // the tail actually re-wrapped at the pane width. A stale wide
    // split paints the line as ONE indented row — no column-0 rows
    // at all. And nothing BRIGHT ever paints left of the gutter
    // edge: the numbers' column holds no code.
    let grid = gfx::Grid {
        density: gfx::Density(2.0),
        origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
    };
    let gutter = grid
        .x(editor::env::Themes::of(app.store())
            .part(::editor::theme::EditorGutterChrome::KEY)
            .width)
        .0 as usize;
    let continuations: Vec<(usize, usize)> = starts
        .iter()
        .copied()
        .filter(|(_, x)| *x <= gutter + 20)
        .collect();
    assert!(
        continuations.len() >= 4,
        "the tail re-wrapped: column-0 continuation rows paint at the clamp \
         (gutter {gutter}, bands {starts:?})"
    );
    let intruder = starts.iter().copied().find(|(_, x)| *x + 8 < gutter);
    assert_eq!(
        intruder, None,
        "no code glyphs under the gutter numbers (gutter {gutter})"
    );
}

/// A wholly ADDED file (an empty base) with a feature markup landing
/// on its right document during the first dressing — a diagnostics or
/// semantic-token landing on a freshly opened file — must not strand
/// the row under its skeleton. (It did: the split halves shown while
/// the inline face was deferred reported half widths, and the pair
/// never agreed on one.)
#[test]
fn an_added_file_dresses_despite_a_landing_during_its_first_dressing() {
    use documents::OpenDocuments;
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let window = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "new.rs".to_owned(),
        old: location("new.rs.old", editor::location::ResourceType::document()),
        new: location("new.rs", editor::location::ResourceType::document()),
        added: Some(3),
        removed: Some(0),
        updated: 0,
    };
    let mut body = String::new();
    for n in 0..60 {
        body.push_str(&format!("fn added_{n}() {{}}\n"));
    }
    let built = prepared_pair(
        file.old.clone(),
        ::editor::test_document::plain_document(""),
        file.new.clone(),
        ::editor::test_document::plain_document(&body),
        Pt(550.0),
    );
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file.clone(),
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));
    let documents = app.sole_documents();
    let pair = {
        let mut found = None;
        app.for_each_plugin_panel(&mut |panel| {
            if let Some(view) = ::canvas::faces::canvas_of(panel.as_any()) {
                found = view.probe_pair(app.store(), &file.new);
            }
        });
        found.expect("the row built")
    };
    let right = OpenDocuments::diff_view_ref(app.store(), documents, pair)
        .expect("pair")
        .right
        .document();

    // The landing, the way the diagnostics and enrich lanes land one:
    // the store document, a wholesale markup swap, put back — with
    // the reshape effects addressed to the document.
    struct Land(
        imba::store::Id<documents::OpenDocuments>,
        documents::DocumentId,
    );
    impl himark::commands::HimarkCommand for Land {
        fn id(&self) -> &'static str {
            "test.land-markup"
        }
        fn name(&self) -> String {
            "Land Markup".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            _bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let (documents, id) = (self.0, self.1);
            let Some(mut document) = OpenDocuments::document(store, documents, id) else {
                return;
            };
            let markup = editor::markup::MarkupId::mint();
            document.ensure_document_markup(markup);
            let mut builder = editor::markup::Markup::builder();
            for line in 0..60u32 {
                let start = line * 17 + 3;
                builder.push_styled(
                    start..start + 5,
                    editor::theme::StyleId::Function,
                    editor::markup::StyleWeight::DEFAULT,
                );
            }
            let replacement = builder.finish();
            let changed = editor::markup::set_diff(document.feature_markup(markup), &replacement);
            let theme = editor::env::Themes::of(store);
            fx.scope(
                move |command| {
                    himark::app::AppCommand::Verb(imba::command::Verb::at(
                        documents,
                        documents::DocumentsCommand::Editor(id, command),
                    ))
                },
                |fx| document.replace_markup(markup, replacement, &changed, store, ui, &theme, fx),
            );
            OpenDocuments::put_document(store, documents, id, document);
        }
    }
    // One draw arms the row; the landing arrives before the dressing
    // could complete.
    let size = gfx::Size::new(Pt(550.0), Pt(400.0));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = app.draw_window_sized(
        app.sole_window(),
        &surface.canvas(),
        size,
        gfx::Density(2.0),
    );
    assert!(app.perform_batch(vec![workbench_shell::shell::windowed(
        window,
        Arc::new(Land(documents, right)),
    )]));

    let dressed = |app: &Himark| -> bool {
        OpenDocuments::diff_view_ref(app.store(), documents, pair)
            .and_then(|held| documents::diff_views::gather_diff_view(held, app.store(), documents))
            .is_some_and(|view| view.ever_dressed())
    };
    let started = std::time::Instant::now();
    let mut rounds = 0;
    while !dressed(&app) && started.elapsed() < std::time::Duration::from_secs(10) {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(rounds as f64 * 16.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
        rounds += 1;
    }
    assert!(
        dressed(&app),
        "the row dressed despite the landing ({rounds} rounds)"
    );
}

/// Where a working-copy canvas's FIRST file band answers a press on
/// its face word (`label`: "Side by side" on the inline face,
/// "Inline" on the split one), mirrored from `FileBand`: the words
/// trail at the band's right inset — face · Open pane · Open source —
/// under the summary strip and the window chrome.
fn working_band_word(app: &Himark, width: Pt, label: &str) -> (Pt, Pt) {
    let theme = editor::env::Themes::of(app.store());
    let diff = theme.part(::hikit::chrome::DiffChrome::KEY);
    let brief = hikit::ui::brief(app.store(), &app.ui_ctx());
    let word = |label: &str| brief.shaper.advance(&brief.font, label);
    let gap = diff.band_gap;
    let x = width
        - diff.band_pad_right
        - word("Open source")
        - gap
        - word("Open pane")
        - gap
        - word(label) * 0.5;
    let y = theme.part(::hikit::chrome::ToolbarChrome::KEY).height
        + ::canvas::diff_summary::strip_height(app.store(), &app.ui_ctx())
        + ::canvas::changes_face::composer_band_height(app.store(), &app.ui_ctx())
        + ::canvas::diff_header::file_band_height(app.store()) * 0.5;
    (x, y)
}

/// THE COMMIT FACE, dumped (`HIMARK_SHOT=<dir>`): a commit canvas over
/// one file with one hunk deep in it — the commit block, the file
/// band, the fold bands above and below — at the mock's 2x size.
#[test]
#[ignore]
fn dump_commit_canvas_screenshot() {
    let Ok(dir) = std::env::var("HIMARK_SHOT") else {
        return;
    };
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let _ = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );

    // A long file whose one change sits near line 600: the fold above
    // swallows the head, the fold below the tail.
    let mut head = String::new();
    for n in 1..=598 {
        head.push_str(&format!("    field_{n}: Option<u32>,\n"));
    }
    head.push_str("    root: Uri,\n}\n\n");
    let old_body = format!(
        "{head}enum DocumentFeed {{\n    Open {{ uri: String }},\n    Close {{ uri: String }},\n}}\n"
    );
    let mut new_body = head.clone();
    for line in [
        "/// One item on the ORDERED document-feed lane toward the language",
        "/// and search servers. Mirror mutations happen under the state",
        "/// lock; their didOpen/didChange/didSave/didClose must reach the",
        "/// servers in the SAME order.",
        "enum DocumentFeed {",
        "    Open {",
        "        dirs: Vec<String>,",
        "        uri: String,",
        "        text: String,",
        "    },",
        "    Change {",
        "        dirs: Vec<String>,",
        "        uri: String,",
        "    },",
        "    Close {",
        "        uri: String,",
        "    },",
        "}",
    ] {
        new_body.push_str(line);
        new_body.push('\n');
    }
    let mut tail = String::new();
    for n in 0..40 {
        tail.push_str(&format!("fn helper_{n}() {{}}\n"));
    }
    let old_body = format!("{old_body}\n{tail}");
    let new_body = format!("{new_body}\n{tail}");

    let theme = editor::theme::embedded();
    let _ = (&store, ui, &theme);
    let old = editor::document::Document::new(
        text::text::Text::from_string_exact(&old_body),
        editor::markup::Markup::new(),
    );
    let new = editor::document::Document::new(
        text::text::Text::from_string_exact(&new_body),
        editor::markup::Markup::new(),
    );
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec![
                "backend".to_owned(),
                "agent-host".to_owned(),
                "src".to_owned(),
                name.to_owned(),
            ],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "backend/agent-host/src/server.rs".to_owned(),
        old: location("server.rs.old", editor::location::ResourceType::document()),
        new: location("server.rs", editor::location::ResourceType::document()),
        added: Some(118),
        removed: Some(35),
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(700.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        let view = DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::Commit {
                folder: editor::location::ResourceLocation::new(
                    editor::location::ResourceType::directory(),
                    editor::location::Authority::new("test"),
                    vec!["himark-jb".to_owned()],
                ),
                id: changesview::hichanges::Revision::new("1addff9c0d"),
            },
            file,
            built,
        );
        view
    };
    let panel = commit_panel(
        &mut app,
        canvas,
        "the document feed is an ordered lane — the servers hear edits in mirror order",
        "Andrey Zaytsev",
    );
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(1440.0), Pt(900.0));
    let mut surface = gfx_raster::raster_tuple((2880, 1800)).expect("surface");
    for _ in 0..24 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    let data = surface.snapshot().encode_png().expect("png");
    std::fs::write(format!("{dir}/commit-canvas.png"), &data[..]).expect("write");
}

/// SEVERAL FILES, dumped (`HIMARK_SHOT=<dir>`): a commit canvas over
/// three short files — the commit block, then band · diff · air ·
/// band · diff · air · band · diff (Multi-breaks.dc.html) — at the
/// mock's 2x size.
#[test]
#[ignore]
fn dump_multi_file_commit_canvas_screenshot() {
    let Ok(dir) = std::env::var("HIMARK_SHOT") else {
        return;
    };
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let _ = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );

    let location = |segments: &[&str], kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            segments
                .iter()
                .map(|s| (*s).to_owned())
                .collect::<Vec<String>>(),
        )
    };
    let document = |body: &str| {
        editor::document::Document::new(
            text::text::Text::from_string_exact(body),
            editor::markup::Markup::new(),
        )
    };
    let file =
        |dir: &str, name: &str, added: i64, removed: i64| ::canvas::diff_canvas::CanvasFile {
            title: format!("{dir}/{name}"),
            old: location(
                &[dir, &format!("{name}.old")],
                editor::location::ResourceType::document(),
            ),
            new: location(&[dir, name], editor::location::ResourceType::document()),
            added: Some(added),
            removed: Some(removed),
            updated: 0,
        };
    let server = file("backend/agent-host/src", "server.rs", 118, 35);
    let bridge = file("backend/agent-host/src", "lsp_bridge.rs", 19, 6);
    let order = file("backend/agent-host/tests", "feed_order.rs", 6, 0);

    let server_old =
        "enum DocumentFeed {\n    Open { uri: String },\n    Close { uri: String },\n}\n";
    let server_new = "enum DocumentFeed {\n    Open {\n        dirs: Vec<String>,\n        uri: String,\n    },\n    Close {\n        dirs: Vec<String>,\n        uri: String,\n    },\n}\n";
    let bridge_old = "impl Bridge {\n    pub fn send(&self, msg: Message) {\n        self.conn.send(msg);\n    }\n}\n";
    let bridge_new = "impl Bridge {\n    pub fn send(&self, msg: Message) {\n        // fed by the ordered lane — never called outside it\n        debug_assert!(FEED_THREAD.is_set());\n        self.conn.send(msg);\n    }\n}\n";
    let order_old = "";
    let order_new = "#[test]\nfn edits_reach_servers_in_mirror_order() {\n    let host = TestHost::new();\n    host.change_twice_from_two_connections();\n    assert_eq!(host.server_text(), host.mirror_text());\n}\n";

    let pair = |file: &::canvas::diff_canvas::CanvasFile, old: &str, new: &str| {
        prepared_pair(
            file.old.clone(),
            document(old),
            file.new.clone(),
            document(new),
            Pt(700.0),
        )
    };

    let view = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        let view = DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::Commit {
                folder: location(&["himark-jb"], editor::location::ResourceType::directory()),
                id: changesview::hichanges::Revision::new("1addff9c0d"),
            },
            server.clone(),
            pair(&server, server_old, server_new),
        );
        view
    };
    let _ = view.reconcile_for_tests(
        &mut app.store_mut(),
        vec![server.clone(), bridge.clone(), order.clone()],
    );
    {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        view.land_for_tests(
            &mut store,
            &ui,
            bridge.new.clone(),
            pair(&bridge, bridge_old, bridge_new),
        );
        view.land_for_tests(
            &mut store,
            &ui,
            order.new.clone(),
            pair(&order, order_old, order_new),
        );
    }
    let panel = commit_panel(
        &mut app,
        view.clone(),
        "the document feed is an ordered lane — the servers hear edits in mirror order",
        "Andrey Zaytsev",
    );
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(1440.0), Pt(900.0));
    let mut surface = gfx_raster::raster_tuple((2880, 1800)).expect("surface");
    for _ in 0..24 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    let data = surface.snapshot().encode_png().expect("png");
    std::fs::write(format!("{dir}/multi-file-canvas.png"), &data[..]).expect("write");

    // Scrolled into the first diff: the band pins under the chrome,
    // bare — its air is the diff row's tail, not the band's head.
    let _ = workbench_shell::test_driver::scroll_at(&mut app, Pt(720.0), Pt(450.0), Pt(350.0));
    for _ in 0..12 {
        let _ = workbench_shell::test_driver::animate(
            &mut app,
            imba::anim::AnimationClock::from_millis(0.0),
        );
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        let _ = app.draw_window_sized(
            app.sole_window(),
            &surface.canvas(),
            size,
            gfx::Density(2.0),
        );
    }
    let data = surface.snapshot().encode_png().expect("png");
    std::fs::write(format!("{dir}/multi-file-canvas-scrolled.png"), &data[..]).expect("write");
}

/// The working-copy canvas's COMMIT CONTROL over one changed file,
/// 2880×1800, empty, then with a subject and a body typed, then in the
/// light theme —
/// `HIMARK_SHOT=<dir> cargo test -p himark-tests --test shell dump_commit_control_screenshots -- --ignored`
#[test]
#[ignore]
fn dump_commit_control_screenshots() {
    let Ok(dir) = std::env::var("HIMARK_SHOT") else {
        return;
    };
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let _ = app.add_window();
    let (posted, arriving) = mpsc::channel();
    let runner = app.attach_host(
        Arc::new(move |command| {
            let _ = posted.send(command);
        }),
        Arc::new(|| {}),
    );

    let mut old_body = String::new();
    let mut new_body = String::new();
    for n in 0..3 {
        let line = format!("17929601{n},d9c3d562a,debug,editor-scroll,build_p95_ms,0.129{n}\n");
        old_body.push_str(&line);
        new_body.push_str(&line);
    }
    for (n, probe) in ["diff-open,open_ms,102.6311", "diff-typing,p50_ms,1.5243"]
        .into_iter()
        .enumerate()
    {
        new_body.push_str(&format!("17929607{n},1ebddc2f8,debug,{probe}\n"));
    }

    himarkdown::register_handlers(&mut app);
    let theme = editor::theme::embedded();
    let old = himarkdown::document_from_markdown(&old_body, &store, ui, &theme);
    let new = himarkdown::document_from_markdown(&new_body, &store, ui, &theme);
    let location = |name: &str, kind| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("test"),
            vec!["proj".to_owned(), name.to_owned()],
        )
    };
    let file = ::canvas::diff_canvas::CanvasFile {
        title: "perf.csv".to_owned(),
        old: location("perf.csv.old", editor::location::ResourceType::document()),
        new: location("perf.csv", editor::location::ResourceType::document()),
        added: Some(2),
        removed: None,
        updated: 0,
    };
    let built = prepared_pair(file.old.clone(), old, file.new.clone(), new, Pt(1440.0));
    let canvas = {
        let ui = app.ui_ctx();
        let mut store = app.store_mut();
        let changes = canvas_changes(&store);
        DiffCanvasView::seeded_for_tests(
            &mut store,
            &ui,
            changes,
            changesview::hichanges::CanvasSource::WorkingCopy {
                folder: location("proj", editor::location::ResourceType::directory()),
            },
            file,
            built,
        )
    };
    let panel = face_panel(&mut app, canvas);
    assert!(app.open_panel(app.sole_window(), panel));

    let size = gfx::Size::new(Pt(1440.0), Pt(900.0));
    let mut surface = gfx_raster::raster_tuple((2880, 1800)).expect("surface");
    let settle = |app: &mut Himark, surface: &mut gfx_raster::Surface| {
        for _ in 0..12 {
            let _ = workbench_shell::test_driver::animate(
                app,
                imba::anim::AnimationClock::from_millis(0.0),
            );
            runner.run();
            while let Ok(command) = arriving.try_recv() {
                app.perform_batch(vec![command]);
            }
            let _ = app.draw_window_sized(
                app.sole_window(),
                &surface.canvas(),
                size,
                gfx::Density(2.0),
            );
        }
    };
    let dump = |surface: &mut gfx_raster::Surface, name: &str| {
        let data = surface.snapshot().encode_png().expect("png");
        std::fs::write(format!("{dir}/{name}.png"), &data[..]).expect("write");
    };
    settle(&mut app, &mut surface);
    dump(&mut surface, "commit-control-empty");

    // A press beside the byline (under the header and the summary
    // strip) hands the subject the keyboard.
    assert!(workbench_shell::test_driver::click(
        &mut app,
        Pt(600.0),
        Pt(122.5),
        Pt(1440.0),
        Pt(900.0)
    ));
    assert!(workbench_shell::test_driver::type_text(
        &mut app,
        "perf: record diff-open, typing and resize timings"
    ));
    settle(&mut app, &mut surface);
    dump(&mut surface, "commit-control-subject");

    // Enter leaves the subject for the body.
    let _ = workbench_shell::test_driver::key(
        &mut app,
        imba::event::Key::Enter,
        imba::event::Modifiers::default(),
    );
    assert!(workbench_shell::test_driver::type_text(
        &mut app,
        "The csv gains the three diff probes the perf campaign reads."
    ));
    settle(&mut app, &mut surface);
    dump(&mut surface, "commit-control-body");

    assert!(app.perform_registered(app.sole_window(), "theme.toggle"));
    settle(&mut app, &mut surface);
    dump(&mut surface, "commit-control-light");
}
