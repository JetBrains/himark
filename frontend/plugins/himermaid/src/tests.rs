// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use helpers::*;

pub(crate) mod helpers {
    use super::super::*;

    pub(crate) fn theme() -> editor::theme::Theme {
        editor::theme::embedded()
    }

    pub(crate) fn languages() -> Arc<SyntaxLanguages> {
        let mut registry = SyntaxLanguages::new();
        register(&mut registry);
        Arc::new(himarkdown::markdown_languages(registry))
    }

    pub(crate) fn enrichers() -> Arc<editor::enrich::Enrichers> {
        let mut registry = editor::enrich::Enrichers::new();
        register_enricher(&mut registry);
        Arc::new(registry)
    }

    pub(crate) fn settle(
        document: &mut editor::document::Document,
        registry: &Arc<SyntaxLanguages>,
    ) {
        let store = &imba::store::Store::new();
        let ui = ::editor::test_document::test_ui();
        let outcome = editor::reparse::ReparseWork::capture(document, registry.clone())
            .expect("parse")
            .run_reparse();
        let invalidated = document.apply_reparse_outcome(
            outcome,
            store,
            ui,
            &theme(),
            &mut imba::effect::Batch::new().effects(),
        );
        if let Some(invalidated) = invalidated {
            document.enrich_sync(&enrichers(), &invalidated, store, ui, &theme());
        }
    }

    trait RunReparse {
        fn run_reparse(self) -> editor::reparse::ReparseOutcome;
    }

    impl RunReparse for editor::reparse::ReparseWork {
        fn run_reparse(self) -> editor::reparse::ReparseOutcome {
            editor::reparse::ReparseHandler(workbench_shell::test_support::test_workshop(theme()))
                .reparse(self)
        }
    }
}

use super::*;
use gfx::Painter as _;

fn diagram_inlay(
    document: &editor::document::Document,
) -> Option<(Range<u32>, InlayMode, bool, Option<String>)> {
    let len = document.text().byte_count() as u32;
    document
        .all_inlays_in(0..len)
        .into_iter()
        .find_map(|interval| {
            let view = interval.inlay.view_as::<MermaidView>()?;
            Some((
                interval.range.clone(),
                interval.inlay.mode(),
                view.is_diagram(),
                view.svg().map(str::to_owned),
            ))
        })
}

#[test]
fn a_mermaid_fence_carries_the_diagram_under_it() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "# Title\n\n```mermaid\nflowchart TD\n    Start --> Finish\n```\n\ntail\n";
    let registry = languages();
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(source),
        "markdown",
        &registry,
        store,
        ui,
        &theme(),
    );
    settle(&mut document, &registry);
    let (range, mode, is_diagram, svg) =
        diagram_inlay(&document).expect("the fence renders a diagram inlay");
    assert_eq!(mode, InlayMode::Under, "the diagram sits BELOW the source");
    assert!(
        is_diagram,
        "the source parses: a diagram, not an error strip"
    );
    assert!(svg.expect("svg").contains("<svg"));
    assert!(range.end > range.start);
    let size = document
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .find_map(|interval| {
            interval
                .inlay
                .view_as::<MermaidView>()
                .map(|view| view.scaled(Pt(300.0)))
        })
        .expect("inlay size");
    assert!(
        size.height > Pt(10.0),
        "the diagram takes real height: {size:?}"
    );
}

#[test]
fn typing_in_the_fence_rerenders_the_diagram() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "```mermaid\nflowchart TD\n    Start --> Middle\n```\n";
    let registry = languages();
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(source),
        "markdown",
        &registry,
        store,
        ui,
        &theme(),
    );
    settle(&mut document, &registry);
    let (_, _, _, before) = diagram_inlay(&document).expect("initial diagram");

    let at = source.find("\n```").expect("closing fence") as u32;
    let len = document.text().byte_count() as u32;
    document.edit(
        &operation::operation::Operation::insert_in(len, at, "\n    Middle --> Finish"),
        store,
        ui,
        &theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    settle(&mut document, &registry);

    let (_, _, is_diagram, after) = diagram_inlay(&document).expect("diagram survives");
    assert!(is_diagram);
    let after = after.expect("svg");
    assert_ne!(
        Some(after.clone()),
        before,
        "the landing brings a FRESH render, not the carried live view"
    );
    assert!(
        after.contains("Finish"),
        "the new node is in the rendered diagram"
    );
}

#[test]
fn a_pure_mermaid_file_renders_source_plus_diagram() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "flowchart LR\n    A --> B\n    B --> C\n";
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(source),
        "mmd",
        &languages(),
        store,
        ui,
        &theme(),
    );

    document.enrich_now(&enrichers(), store, ui, &theme());
    let (_, mode, is_diagram, _) =
        diagram_inlay(&document).expect("the whole file renders a diagram");
    assert_eq!(mode, InlayMode::Under);
    assert!(is_diagram);

    let extras: Vec<_> = document.document_scoped_markups().collect();
    assert!(
        editor::markup::OverlaidMarkup::new(document.markup(), &extras)
            .block_marks_in(0..source.len() as u32)
            .ids()
            .any(|id| id == editor::theme::StyleId::SourceCode)
    );
}

#[test]
fn broken_source_shows_the_error_strip_until_it_parses() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "```mermaid\nnot a diagram at all\n```\n";
    let registry = languages();
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(source),
        "markdown",
        &registry,
        store,
        ui,
        &theme(),
    );
    settle(&mut document, &registry);
    let (_, _, is_diagram, _) = diagram_inlay(&document).expect("an inlay still shows");
    assert!(!is_diagram, "unparseable source is the error strip");

    let at = source.find("not a diagram").expect("start") as u32;
    let tail = document.text().byte_count() as u32 - at - "not a diagram at all".len() as u32;
    document.edit(
        &operation::operation::Operation::from_ops([
            operation::op::Op::Retain(at),
            operation::op::Op::Delete("not a diagram at all".into()),
            operation::op::Op::Insert("flowchart TD\n    A --> B".into()),
            operation::op::Op::Retain(tail),
        ]),
        store,
        ui,
        &theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    settle(&mut document, &registry);
    let (_, _, is_diagram, _) = diagram_inlay(&document).expect("inlay");
    assert!(is_diagram, "fixed source renders again");
}

#[test]
fn the_diagram_paints_real_pixels() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "```mermaid\nflowchart TD\n    Start --> Finish\n```\n";
    let registry = languages();
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(source),
        "markdown",
        &registry,
        store,
        ui,
        &theme(),
    );
    settle(&mut document, &registry);
    let mut quiet = imba::effect::Batch::new();
    let editor = document.add_editor(
        Pt(300.0),
        None,
        editor::document::EditorBuild::Bounded,
        &[],
        store,
        ui,
        &theme(),
        &mut quiet.effects(),
    );
    let height = document.content_height(editor);
    eprintln!("[mermaid-pixels] content height {height}");
    let mut surface = gfx_raster::raster_tuple((600, 800)).expect("surface");
    let canvas = &surface.canvas();
    canvas.clear(gfx::Color::WHITE);
    document.paint(
        editor,
        canvas,
        gfx::Grid {
            density: gfx::Density(2.0),
            origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
        },
        gfx::Rect::from_xywh(Pt::ZERO, Pt::ZERO, Pt(300.0), Pt(400.0)),
        false,
        store,
        ui,
        &theme(),
    );
    let image = surface.snapshot();
    let pixmap = &image;
    let bytes = pixmap.bytes();
    let inked = bytes
        .chunks(4)
        .filter(|px| px[0] != 0xff || px[1] != 0xff || px[2] != 0xff)
        .count();
    eprintln!("[mermaid-pixels] inked {inked} of {}", bytes.len() / 4);
    assert!(
        height > Pt(40.0),
        "the fence plus diagram take real height: {height}"
    );
    assert!(
        inked > 2000,
        "the diagram inks a real area, got {inked} pixels"
    );
}
