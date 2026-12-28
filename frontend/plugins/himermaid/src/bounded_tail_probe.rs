// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::tests::helpers::*;

#[test]
fn bounded_open_converges_over_a_mermaid_fence() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let mut source = String::from("# Head\n\n");
    for block in 0..30 {
        for _ in 0..100 {
            source.push_str("filler paragraph with enough words to occupy a line or two.\n\n");
        }
        source.push_str(&format!(
            "```mermaid\nflowchart TD\n    A{block} --> B{block}\n```\n\n"
        ));
    }
    let registry = languages();
    let mut document = editor::document::Document::from_language(
        text::text::Text::from_string_exact(&source),
        "markdown",
        &registry,
        store,
        ui,
        &theme(),
    );

    let background_layout = workbench_shell::test_support::test_workshop(theme());
    let mut batch = imba::effect::Batch::new();
    let editor = document.add_editor(
        gfx::Pt(450.0),
        None,
        editor::document::EditorBuild::Bounded,
        &[],
        store,
        ui,
        &theme(),
        &mut batch.effects(),
    );
    let mut view = editor::editor_view::EditorView {
        document,
        editor,
        reports_geometry: false,
        location: None,
        gutter_width: gfx::Pt::ZERO,
        base: None,
    };
    let mut store = imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();

    let outcome =
        editor::reparse::ReparseHandler(workbench_shell::test_support::test_workshop(theme()))
            .reparse(
                editor::reparse::ReparseWork::capture(&view.document, registry.clone())
                    .expect("parse"),
            );
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        editor::editor_view::EditorCommand::ApplyReparse(outcome),
        &mut batch.effects(),
    );

    let mut rounds = 0;
    let mut pending = workbench_shell::test_support::surviving_launches(std::mem::replace(
        &mut batch,
        imba::effect::Batch::new(),
    ));
    while let Some(effect) = pending.pop() {
        rounds += 1;
        assert!(rounds < 10_000, "the bounded tail must converge");
        let command = workbench_shell::test_support::handle_effect(effect, &background_layout);
        imba::View::perform(&mut view, &mut store, &ui, command, &mut batch.effects());
        pending.extend(workbench_shell::test_support::surviving_launches(
            std::mem::replace(&mut batch, imba::effect::Batch::new()),
        ));
    }
    let live = view.document.element_heights(editor);
    let laid: gfx::Pt = live.iter().map(|(_, height)| *height).sum();
    let fresh = editor::editor_view::EditorView::complete(
        view.document.clone(),
        gfx::Pt(450.0),
        &imba::store::Store::new(),
        ::editor::test_document::test_ui(),
        &theme(),
    )
    .element_heights();
    let complete: gfx::Pt = fresh.iter().map(|(_, height)| *height).sum();
    eprintln!("[probe] converged in {rounds} rounds: laid={laid:.0} complete={complete:.0}");
    assert!(
        (laid - complete).abs() < gfx::Pt(1.0),
        "the tail covered the whole document: laid={laid:.0} complete={complete:.0}"
    );
}
