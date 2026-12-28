// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use editor::reparse::ReparseWork;
use gfx::Pt;

fn theme() -> editor::theme::Theme {
    let json = include_str!("../../../editor/assets/theme.json").replace(
        "\"function\": {",
        "\"function\": { \"font_size\": 44.0, \"bold\": true,",
    );
    editor::theme::Theme::from_json(&json).expect("the probe theme parses")
}

#[test]
fn a_markdown_rooted_scratch_styles_the_first_typed_heading() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let theme = editor::theme::embedded();
    let mut document =
        editor::document::Document::new(Text::from_string_exact(""), editor::markup::Markup::new())
            .with_syntax(
                editor::markup::Syntax::new(
                    "markdown".to_owned(),
                    None,
                    editor::markup::Markup::new(),
                ),
                &[],
            );
    let editor = document.add_editor(
        Pt(200.0),
        None,
        editor::document::EditorBuild::Bounded,
        &[],
        store,
        ui,
        &theme,
        &mut imba::effect::Batch::new().effects(),
    );
    let _ = editor;
    let len = document.text().byte_count() as u32;
    document.edit(
        &operation::operation::Operation::insert_in(len, 0, "# hi"),
        store,
        ui,
        &theme,
        &mut imba::effect::Batch::new().effects(),
    );

    let parsers = std::sync::Arc::new(markdown_languages(editor::reparse::SyntaxLanguages::new()));
    let outcome = editor::reparse::ReparseWork::capture(&document, parsers)
        .expect("a rooted scratch reparses")
        .run_reparse();
    document.apply_reparse_outcome(
        outcome,
        store,
        ui,
        &theme,
        &mut imba::effect::Batch::new().effects(),
    );

    let mut inline = Vec::new();
    let mut hidden = Vec::new();
    let marks = document
        .markup()
        .marks_inline_hidden_in(0..1, &mut inline, &mut hidden);
    assert!(
        marks
            .ids()
            .any(|id| matches!(id, editor::theme::StyleId::Header(_))),
        "the typed heading styles after the landing (ids: {:?})",
        marks.ids().collect::<Vec<_>>()
    );
}

#[test]
fn rich_tokens_keep_incremental_and_fresh_layouts_equal() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "intro\n\n```rust\nfn main() { let x = 1; }\nfn other() {}\n```\n\noutro\n";
    let mut document = document_from_markdown(source, store, ui, &theme());
    let editor = document.add_editor(
        Pt(350.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        store,
        ui,
        &theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    // SHOWN means painted (8ab73a37): landing-time sync shaping
    // serves the reported visible band and nothing else — a viewport
    // covering the whole probe document keeps the incremental road
    // shaping synchronously, which is what this probe compares.
    {
        let mut store = imba::store::Store::new();
        document.perform(
            &mut store,
            &ui,
            editor,
            editor::editor_view::EditorCommand::Viewport {
                width: Pt(350.0),
                top: Pt(0.0),
                bottom: Pt(2000.0),
                anchor: 0,
            },
            &mut imba::effect::Batch::new().effects(),
        );
    }
    let parsers = std::sync::Arc::new(markdown_languages({
        let mut registry = editor::reparse::SyntaxLanguages::new();
        registry.register(&["rust", "rs"], std::sync::Arc::new(RustLike));
        registry
    }));
    let outcome = ReparseWork::capture(&document, parsers)
        .expect("parse")
        .run_reparse();
    let mut batch = imba::effect::Batch::new();
    document.apply_reparse_outcome(outcome, store, ui, &theme(), &mut batch.effects());

    let cx = test_cx_for_probe();
    for effect in workbench_shell::test_support::surviving_launches(batch) {
        let command = workbench_shell::test_support::handle_effect(effect, &cx);
        if let editor::editor_view::EditorCommand::ApplyRepair(items) = command {
            for item in items {
                document.apply_repair(item, &theme());
            }
        }
    }

    let live = document.element_heights(editor);
    let fresh_view =
        editor::editor_view::EditorView::complete(document.clone(), Pt(350.0), store, ui, &theme());
    let fresh = fresh_view.element_heights();
    assert_eq!(live, fresh, "incremental layout diverged from from-scratch");
}

fn test_cx_for_probe() -> std::sync::Arc<editor::env::BackgroundLayout> {
    std::sync::Arc::new(editor::env::BackgroundLayout::new(
        editor::parley_line::world(),
        editor::theme::embedded(),
    ))
}

struct RustLike;

impl editor::reparse::SyntaxLanguage for RustLike {
    fn parse(
        &self,
        text: &Text,
        range: std::ops::Range<u32>,
        old: Option<&dyn SyntaxTree>,
    ) -> Option<Box<dyn SyntaxTree>> {
        let old = old.and_then(TsTree::of);
        Some(Box::new(TsTree(parse_markdown_incremental(
            text, &range, old,
        ))))
    }

    fn markup_for_changes(
        &self,
        text: &Text,
        range: std::ops::Range<u32>,
        _tree: &dyn SyntaxTree,
        _changed: &[std::ops::Range<u32>],
        replacement: &mut MarkupBuilder,
        invalidated: &mut Vec<std::ops::Range<u32>>,
        _theme: &editor::theme::Theme,
    ) {
        let len = range.end - range.start;
        invalidated.push(0..len);
        let mut view = text.view();
        let raw = view.byte_string(range.start as usize, range.end as usize);
        for (at, _) in raw.match_indices("fn ") {
            replacement.push_styled(
                at as u32..at as u32 + 2,
                StyleId::Function,
                editor::markup::StyleWeight::DEFAULT,
            );
        }
    }
}
