// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use gfx::Pt;

#[test]
fn headers_align_right_center_left_by_level() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let theme = test_theme();
    let source = "# One\n\n## Two\n\n### Three\n";
    let (document, _) = markdown_document(source, store, ui, &theme);
    let resolved = |line: &str| {
        let start = source.find(line).expect("line") as u32;
        let range = start..start + line.len() as u32;
        document.markup().block_marks_in(range).resolved(&theme)
    };

    let h1 = resolved("# One");
    assert_eq!(h1.alignment, Some(editor::theme::TextAlignment::Right));
    let h2 = resolved("## Two");
    assert_eq!(h2.alignment, Some(editor::theme::TextAlignment::Center));
    let h3 = resolved("### Three");
    assert_eq!(h3.alignment, None, "deeper levels read left");
    assert!(
        h1.font_size.unwrap_or(Pt(0.0)) > 1.5 * h3.font_size.unwrap_or(Pt::MAX),
        "the H1 face is VERY large: h1={:?} h3={:?}",
        h1.font_size,
        h3.font_size
    );
}

fn test_theme() -> editor::theme::Theme {
    editor::theme::embedded()
}

fn test_languages() -> std::sync::Arc<editor::reparse::SyntaxLanguages> {
    std::sync::Arc::new(markdown_languages(editor::reparse::SyntaxLanguages::new()))
}

use documents::entity_view::EditorIdView;
use editor::editor::EditorId;
use editor::editor_view::EditorCommand;
use editor::reparse::ReparseOutcome;
use editor::reparse::ReparseWork;
use imba::{store::Store, View};

fn test_docs() -> imba::store::Id<documents::OpenDocuments> {
    static DOCS: std::sync::OnceLock<imba::store::Id<documents::OpenDocuments>> =
        std::sync::OnceLock::new();
    *DOCS.get_or_init(imba::store::Id::mint)
}

fn test_cx() -> std::sync::Arc<editor::env::BackgroundLayout> {
    std::sync::Arc::new(editor::env::BackgroundLayout::new(
        editor::parley_line::world(),
        test_theme(),
    ))
}

fn seed_complete(
    store: &mut Store,
    ui: &imba::ui::UiCtx,
    mut document: Document,
    width: Pt,
) -> (documents::DocumentId, EditorIdView, EditorId) {
    store.put(::editor::env::Enrichers(std::sync::Arc::new(
        markdown_enrichers(editor::enrich::Enrichers::new()),
    )));
    let editor = document.add_editor(
        width,
        None,
        editor::document::EditorBuild::Complete,
        &[],
        store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    let document_id = documents::OpenDocuments::register(
        store,
        test_docs(),
        document.clone(),
        None,
        "test".to_owned(),
        0,
    );
    (
        document_id,
        EditorIdView::new(test_docs(), document_id, editor),
        editor,
    )
}

fn resize_entity(
    store: &mut Store,
    ui: &imba::ui::UiCtx,
    entity: EditorIdView,
    width: Pt,
    anchor: u32,
) -> imba::effect::Batch<EditorCommand> {
    let mut document =
        documents::OpenDocuments::document(store, entity.documents(), entity.document())
            .expect("document");
    let mut batch = imba::effect::Batch::new();
    document.resize(
        entity.editor(),
        width,
        anchor,
        store,
        ui,
        &test_theme(),
        &mut batch.effects(),
    );
    documents::OpenDocuments::put_document(store, entity.documents(), entity.document(), document);
    batch
}

fn perform_pumped(store: &mut Store, view: EditorIdView, command: EditorCommand) {
    let cx = test_cx();
    let ui = ::editor::test_document::test_ui();
    let mut node = view;
    let mut batch = imba::effect::Batch::new();
    let _ = node.perform(store, &ui, command, &mut batch.effects());
    let mut pending: Vec<EditorCommand> = workbench_shell::test_support::surviving_launches(batch)
        .into_iter()
        .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx))
        .collect();
    while let Some(command) = pending.pop() {
        let mut more = imba::effect::Batch::new();
        node.perform(store, &ui, command, &mut more.effects());
        pending.extend(
            workbench_shell::test_support::surviving_launches(more)
                .into_iter()
                .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx)),
        );
    }
}

fn apply_outcome(store: &mut Store, document_id: documents::DocumentId, outcome: ReparseOutcome) {
    let ui = ::editor::test_document::test_ui();
    let mut document =
        documents::OpenDocuments::document(store, test_docs(), document_id).expect("document");
    let mut batch = imba::effect::Batch::new();
    document.apply_reparse_outcome(outcome, store, ui, &test_theme(), &mut batch.effects());
    documents::OpenDocuments::put_document(store, test_docs(), document_id, document);

    let Some(editor) = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .and_then(|document| document.editor_ids().next())
    else {
        return;
    };
    let mut node = EditorIdView::new(test_docs(), document_id, editor);
    let cx = test_cx();
    let ui = ::editor::test_document::test_ui();
    let mut pending: Vec<EditorCommand> = workbench_shell::test_support::surviving_launches(batch)
        .into_iter()
        .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx))
        .collect();
    while let Some(command) = pending.pop() {
        let mut more = imba::effect::Batch::new();
        node.perform(store, &ui, command, &mut more.effects());
        pending.extend(
            workbench_shell::test_support::surviving_launches(more)
                .into_iter()
                .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx)),
        );
    }
}

#[test]
fn worker_repairs_are_quantized_and_heal_the_viewport_first() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let sample = include_str!("../../demo/sample.md");
    let source = sample.repeat(120);
    let document = document_from_markdown(&source, store, ui, &test_theme());

    let mut store = Store::new();
    let (document_id, entity_id, editor) = seed_complete(&mut store, &ui, document, Pt(450.0));

    let effects = resize_entity(&mut store, &ui, entity_id, Pt(310.0), 0);
    assert_eq!(effects.len(), 1, "the tail rides one repair effect");

    let height = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .content_height(editor);
    let top = height * 0.7;
    let bottom = top + Pt(400.0);
    let mut node = entity_id;
    let ui = ::editor::test_document::test_ui();
    let anchor = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .first_visible_byte(editor, top);
    let mut batch = imba::effect::Batch::new();
    node.perform(
        &mut store,
        &ui,
        EditorCommand::Viewport {
            width: Pt(310.0),
            top,
            bottom,
            anchor,
        },
        &mut batch.effects(),
    );

    let cx = test_cx();
    let effect = workbench_shell::test_support::surviving_launches(batch)
        .pop()
        .expect("the viewport report queues the repair chain");
    let command = workbench_shell::test_support::handle_effect(effect, &cx);
    node.perform(
        &mut store,
        &ui,
        command,
        &mut imba::effect::Batch::new().effects(),
    );
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert!(
        !document.visible_damage(editor, top, bottom),
        "the landing healed the viewport band first"
    );
    assert!(
        document.probe_state(editor).0.is_some(),
        "one run must NOT repair the whole document — quantization is the fix"
    );
}

#[test]
fn a_scroll_into_a_resize_tail_heals_synchronously() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let sample = include_str!("../../demo/sample.md");
    let source = sample.repeat(120);
    let document = document_from_markdown(&source, store, ui, &test_theme());

    let mut store = Store::new();
    let (document_id, entity_id, editor) = seed_complete(&mut store, &ui, document, Pt(450.0));
    let _ = resize_entity(&mut store, &ui, entity_id, Pt(310.0), 0);

    let height = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .content_height(editor);
    let top = height * 0.6;
    let bottom = top + Pt(400.0);
    assert!(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document")
            .visible_damage(editor, top, bottom),
        "the deep band is a resize tail (still stale)"
    );

    let mut node = entity_id;
    let ui = ::editor::test_document::test_ui();
    let anchor = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .first_visible_byte(editor, top);

    node.perform(
        &mut store,
        &ui,
        EditorCommand::Viewport {
            width: Pt(310.0),
            top,
            bottom,
            anchor,
        },
        &mut imba::effect::Batch::new().effects(),
    );
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert!(
        !document.visible_damage(editor, top, bottom),
        "the band the user scrolled into re-shaped synchronously"
    );
}

#[test]
fn resize_repair_timing_probe() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let sample = include_str!("../../demo/sample.md");
    let source = sample.repeat(1409);

    let started = std::time::Instant::now();
    let document = document_from_markdown(&source, store, ui, &test_theme());
    eprintln!("document_from_markdown: {:?}", started.elapsed());

    let mut store = Store::new();
    let started = std::time::Instant::now();
    let (_, editor_id, _) = seed_complete(&mut store, &ui, document, Pt(450.0));
    eprintln!("seed_complete(900): {:?}", started.elapsed());

    let started = std::time::Instant::now();
    let effects = resize_entity(&mut store, &ui, editor_id, Pt(304.5), 2_000_000);
    eprintln!("Editor::resize sync part: {:?}", started.elapsed());
    imba::perf::record(
        "monster-resize",
        "sync_ms",
        started.elapsed().as_secs_f64() * 1000.0,
    );
    assert_eq!(effects.len(), 1);

    let mut node = editor_id;
    let cx = test_cx();
    for effect in workbench_shell::test_support::surviving_launches(effects) {
        let started = std::time::Instant::now();
        let command = workbench_shell::test_support::handle_effect(effect, &cx);
        eprintln!("repair effect run: {:?}", started.elapsed());
        imba::perf::record(
            "monster-resize",
            "repair_effect_ms",
            started.elapsed().as_secs_f64() * 1000.0,
        );
        node.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    }

    let started = std::time::Instant::now();
    let effects = resize_entity(&mut store, &ui, editor_id, Pt(250.0), 0);
    eprintln!(
        "Editor::resize(anchor 0) sync part: {:?}",
        started.elapsed()
    );
    assert_eq!(
        workbench_shell::test_support::surviving_launches(effects).len(),
        1,
        "a top-anchored resize must leave the tail as an effect"
    );
}

#[test]
fn content_only_edits_rebuild_inline_markup() {
    let ui = ::editor::test_document::test_ui();
    let mut store = Store::new();
    let document = document_from_markdown("some **bold** words\n", &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(200.0));

    let strong_spans = |store: &Store| {
        let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document");
        let mut inline = Vec::new();
        let mut hidden = Vec::new();
        document
            .markup()
            .marks_inline_hidden_in(0..19, &mut inline, &mut hidden);
        inline
            .iter()
            .filter(|decoration| decoration.id == StyleId::Strong)
            .count()
    };
    assert!(strong_spans(&store) > 0, "the strong span is decorated");

    let mut store = store;
    for _ in 0..6 {
        let mut view = editor;
        let _ = view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            EditorCommand::Move {
                motion: editor::editor_view::Motion::Right,
                select: false,
            },
            &mut imba::effect::Batch::new().effects(),
        );
    }
    let mut view = editor;
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::Backspace,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(
        {
            let mut text_view =
                documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
                    .expect("document")
                    .text()
                    .view();
            let byte_count = text_view.byte_count();
            text_view.byte_string(0, byte_count)
        },
        "some *bold** words\n",
        "one `*` was deleted"
    );

    let outcome = ReparseWork::capture(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document"),
        test_languages(),
    )
    .expect("document has a parse")
    .run_reparse();
    assert!(
        !outcome.invalidated().is_empty(),
        "a content-only edit must invalidate the edited block"
    );
    let mut store = store;
    apply_outcome(&mut store, document_id, outcome);

    assert_eq!(
        strong_spans(&store),
        0,
        "the strong decoration is gone after removing one `*`"
    );
}

#[test]
fn intraword_underscores_are_not_emphasis() {
    assert!(
        inline_decorations("HELLO_FOO_BAR").is_empty(),
        "underscores inside a word stay literal"
    );
    assert!(
        inline_decorations("HELLO__FOO__BAR").is_empty(),
        "double underscores inside a word stay literal"
    );

    let starred: Vec<_> = inline_decorations("HELLO*FOO*BAR")
        .iter()
        .map(|token| token.decoration.id)
        .collect();
    assert_eq!(
        starred,
        [StyleId::Emphasis],
        "asterisks emphasize intraword"
    );

    let flanked = inline_decorations("say _hello_ there");
    assert_eq!(flanked.len(), 1, "flanked underscores still emphasize");
    assert_eq!(flanked[0].decoration.id, StyleId::Emphasis);
    assert_eq!(flanked[0].decoration.range, 5..10);

    let trailing = inline_decorations("_foo_bar baz_");
    assert_eq!(
        trailing.len(),
        1,
        "an intraword underscore cannot close, the word-final one can"
    );
    assert_eq!(trailing[0].decoration.range, 1..12);

    let wrapped = inline_decorations("_HELLO_FOO_BAR_");
    assert_eq!(
        wrapped.len(),
        1,
        "flanking underscores emphasize the whole word, inner ones stay"
    );
    assert_eq!(wrapped[0].decoration.id, StyleId::Emphasis);
    assert_eq!(wrapped[0].decoration.range, 1..14, "HELLO_FOO_BAR");

    assert!(
        inline_decorations("_HELLO_FOO_BAR_BUZZ").is_empty(),
        "no underscore can close, every one but the first joins a word"
    );
    assert!(
        inline_decorations("HELLO_FOO_BAR_").is_empty(),
        "no underscore can open, every one joins a word on the left"
    );
}

#[test]
fn a_focused_table_cell_presents_structural_commands() {
    let ui = ::editor::test_document::test_ui();
    use imba::View;
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, entity, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let view = entity;
    let ui = ::editor::test_document::test_ui();
    assert!(
        imba::focus::frame_commands(&view, &store, &ui)
            .iter()
            .all(|presentable| presentable.id.starts_with("editor.")),
        "before the click only the editor's caret commands are on offer"
    );

    let mut view = entity;
    let _ = view.perform(
        &mut store,
        &ui,
        EditorCommand::Inlay {
            key,
            command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                row: 1,
                col: 0,
                command: EditorCommand::Click {
                    kind: editor::editor_view::ClickKind::Set,
                    point: gfx::Point::new(Pt(1.0), Pt(1.0)),
                },
            }),
        },
        &mut imba::effect::Batch::new().effects(),
    );

    let commands = imba::focus::frame_commands(&view, &store, &ui);
    let ids: Vec<&str> = commands.iter().map(|command| command.id).collect();
    assert!(ids.contains(&"table.insert-row-below"), "ids: {ids:?}");
    assert!(ids.contains(&"table.insert-row-above"), "ids: {ids:?}");
    assert!(ids.contains(&"table.remove-column"), "ids: {ids:?}");
    assert!(
        !ids.contains(&"table.remove-row"),
        "the only body row must not offer removal: {ids:?}"
    );

    let insert = commands
        .into_iter()
        .find(|command| command.id == "table.insert-row-below")
        .expect("the insert");
    let _ = view.perform(
        &mut store,
        &ui,
        insert.command,
        &mut imba::effect::Batch::new().effects(),
    );
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let text = document.text().byte_string(0, document.text().byte_count());
    assert_eq!(text, "| a | b |\n|---|---|\n| 1 | 2 |\n|   |   |\n");
}

#[test]
fn nested_task_items_each_get_their_checkbox() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "* [ ] Licensing #P0\n\t* [ ] product code\n\t* [x] license delivery\n* [ ] Performance\n\t* [ ] diagnostics latency\n\t    * [x] deep nesting\n";
    let document = document_from_markdown(source, store, ui, &test_theme());
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    assert_eq!(
        inlays.len(),
        6,
        "one checkbox inlay per task item, nested included"
    );

    let (_, blocks) = markdown_document(source, store, ui, &test_theme());
    let items: Vec<_> = blocks
        .iter()
        .filter(|block| block.marks.list_item)
        .collect();
    assert_eq!(items.len(), 6, "six list-item blocks");
    for block in items {
        assert!(
            block.checkbox.is_some(),
            "every item carries its marker: {:?}",
            block.range
        );
    }
}

#[test]
fn inlay_commands_route_by_layer() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let mut document = document_from_markdown(source, store, ui, &test_theme());
    let byte_count = document.text().byte_count() as u32;
    let test_markup = editor::markup::MarkupId::mint();
    document.ensure_document_markup(test_markup);
    let user_key = document.push_inlay(
        test_markup,
        0..1,
        editor::markup::Inlay::new(
            editor::markup::InlayMode::Above,
            editor::editor_view::EditorView::input(Pt(50.0), store, ui),
        ),
        store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );

    let keys: Vec<_> = document
        .all_inlays_in(0..byte_count)
        .into_iter()
        .map(|interval| interval.key)
        .collect();
    assert_eq!(keys.len(), 2, "the table and the host inlay");
    assert!(keys.contains(&user_key));
    let unique: std::collections::HashSet<_> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len(), "scoped keys are distinct");
}

#[test]
fn adding_a_table_row_keeps_the_inlay_covering_the_block() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\nafter\n";
    let block_len = source.find("\n\n").expect("blank line") as u32 + 1;
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));

    let inlay_range = |store: &Store| {
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document")
            .all_inlays_in(0..u32::MAX / 2)
            .into_iter()
            .next()
            .expect("the table inlay")
            .range
    };
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;
    assert_eq!(inlay_range(&store), 0..block_len, "covers the block");

    let send = |store: &mut Store, command: table::TableCommand| {
        let mut view = editor;
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(command),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };

    send(&mut store, table::TableCommand::InsertRow(2));
    let text = |store: &Store| {
        let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document");
        document.text().byte_string(0, document.text().byte_count())
    };
    assert_eq!(
        text(&store),
        "| a | b |\n|---|---|\n| 1 | 2 |\n|   |   |\n| 3 | 4 |\n\nafter\n"
    );
    let grown = inlay_range(&store);
    assert_eq!(grown.start, 0);
    assert_eq!(
        grown.end,
        block_len + "|   |   |\n".len() as u32,
        "the interval grew with the middle insert"
    );

    send(&mut store, table::TableCommand::InsertRow(4));
    assert_eq!(
        text(&store),
        "| a | b |\n|---|---|\n| 1 | 2 |\n|   |   |\n| 3 | 4 |\n|   |   |\n\nafter\n"
    );
    let appended = inlay_range(&store);
    assert_eq!(
        appended.end - appended.start,
        block_len + 2 * "|   |   |\n".len() as u32,
        "the interval grew with the appended row"
    );

    let parsers = std::sync::Arc::new(markdown_languages(editor::reparse::SyntaxLanguages::new()));
    let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    let outcome = editor::reparse::ReparseWork::capture(&document, parsers)
        .expect("reparse")
        .run_reparse();
    let mut document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    document.apply_reparse_outcome(
        outcome,
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    let landed = inlay_range(&store);
    assert_eq!(
        landed.end - landed.start,
        block_len + 2 * "|   |   |\n".len() as u32,
        "the landed interval still covers the whole block"
    );
}

#[test]
fn adding_a_table_row_keeps_the_blocks_below_it() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n## Tail Heading\n\n| x | y |\n|---|---|\n| 3 | 4 |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the first table inlay")
        .key;

    let mut view = editor;
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::Inlay {
            key,
            command: imba::dyn_view::DynCommand::new(table::TableCommand::InsertRow(2)),
        },
        &mut imba::effect::Batch::new().effects(),
    );

    let parsers = std::sync::Arc::new(markdown_languages(editor::reparse::SyntaxLanguages::new()));
    let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    let outcome = editor::reparse::ReparseWork::capture(&document, parsers)
        .expect("reparse")
        .run_reparse();
    let mut document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    document.apply_reparse_outcome(
        outcome,
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );

    let text = document.text().byte_string(0, document.text().byte_count());
    let byte_count = document.text().byte_count() as u32;
    let tables = document
        .all_inlays_in(0..byte_count)
        .into_iter()
        .filter(|interval| matches!(interval.inlay.mode(), editor::markup::InlayMode::Instead(_)))
        .count();
    assert_eq!(tables, 2, "both tables survive the landing: {text}");

    let heading = text.find("## Tail Heading").expect("heading") as u32;
    let marks = document.markup().block_marks_in(heading..heading + 15);
    assert!(
        marks
            .ids()
            .any(|id| matches!(id, editor::theme::StyleId::Header(_))),
        "the heading below the table keeps its block style"
    );
    let rule = text.find("\n---\n").expect("rule") as u32 + 1;
    let marks = document.markup().block_marks_in(rule..rule + 3);
    assert!(
        marks
            .ids()
            .any(|id| matches!(id, editor::theme::StyleId::HorizontalLine)),
        "the rule below the table keeps its block style"
    );
}

#[test]
fn multibyte_typing_in_a_cell_stays_utf8() {
    let ui = ::editor::test_document::test_ui();
    let source = "| Unicode | emoji and combining marks |\n|---|---|\n| a | b |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));

    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let send = |store: &mut Store, command: EditorCommand| {
        let mut view = editor;
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 0,
                    col: 1,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };

    send(
        &mut store,
        EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(0.5), Pt(0.5)),
        },
    );
    for _ in 0..15 {
        send(
            &mut store,
            EditorCommand::Move {
                motion: editor::editor_view::Motion::Right,
                select: false,
            },
        );
    }

    let burst = ["ф", "ж", "д", " ", "ы", "в", " ", "а", "ф", "ы"];
    for (i, typed) in burst.iter().enumerate() {
        send(
            &mut store,
            EditorCommand::InsertText {
                text: (*typed).to_owned(),
            },
        );

        if i == 4 {
            let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
                .expect("document");
            if let Some(work) = ReparseWork::capture(&document, test_languages()) {
                let outcome = work.run_reparse();
                let mut view = editor;
                let _ = view.perform(
                    &mut store,
                    ::editor::test_document::test_ui(),
                    EditorCommand::ApplyReparse(outcome),
                    &mut imba::effect::Batch::new().effects(),
                );
            }
        }

        let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document");
        let bytes = document.text().byte_string(0, document.text().byte_count());
        assert!(
            std::str::from_utf8(bytes.as_bytes()).is_ok(),
            "document corrupted after keystroke {i} ({typed:?}): {:?}",
            bytes.as_bytes()
        );
    }

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let text = document.text().byte_string(0, document.text().byte_count());
    assert!(
        text.contains("emoji and combiфжд ыв афыning marks"),
        "typed burst lands contiguously: {text}"
    );
}

#[test]
fn a_stale_reparse_landing_mid_burst_must_not_revert_cell_state() {
    let ui = ::editor::test_document::test_ui();
    let source = "| head | combining |\n|---|---|\n| a | b |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));

    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let send = |store: &mut Store, command: EditorCommand| {
        let mut view = editor;
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 0,
                    col: 1,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };

    send(
        &mut store,
        EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(0.5), Pt(0.5)),
        },
    );
    for _ in 0..5 {
        send(
            &mut store,
            EditorCommand::Move {
                motion: editor::editor_view::Motion::Right,
                select: false,
            },
        );
    }

    send(&mut store, EditorCommand::InsertText { text: "ф".into() });
    let in_flight = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();

    send(&mut store, EditorCommand::InsertText { text: "ы".into() });
    send(&mut store, EditorCommand::InsertText { text: "в".into() });

    let mut view = editor;
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::ApplyReparse(in_flight),
        &mut imba::effect::Batch::new().effects(),
    );

    send(&mut store, EditorCommand::InsertText { text: "а".into() });

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let text = document.text().byte_string(0, document.text().byte_count());
    assert!(
        std::str::from_utf8(text.as_bytes()).is_ok(),
        "document corrupted: {:?}",
        text.as_bytes()
    );
    assert!(
        text.contains("combiфыва"),
        "all four keystrokes land contiguously: {text}"
    );
}

#[test]
fn click_placed_carets_in_multibyte_cells_stay_on_boundaries() {
    let ui = ::editor::test_document::test_ui();
    let source = "| head | фывафыва прол джлол |\n|---|---|\n| a | b |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));

    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let send = |store: &mut Store, command: EditorCommand| {
        let mut view = editor;
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 0,
                    col: 1,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };

    for x in [0.0f32, 3.5, 6.5, 13.0, 20.5, 27.5, 45.0, 80.0, 200.0].map(Pt) {
        send(
            &mut store,
            EditorCommand::Click {
                kind: editor::editor_view::ClickKind::Set,
                point: gfx::Point::new(x, Pt(4.0)),
            },
        );
        send(
            &mut store,
            EditorCommand::InsertText {
                text: "ы".to_owned(),
            },
        );
        let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document");
        let bytes = document.text().byte_string(0, document.text().byte_count());
        assert!(
            std::str::from_utf8(bytes.as_bytes()).is_ok(),
            "corrupted after click at x={x}: {:?}",
            bytes.as_bytes()
        );
    }
}

#[test]
fn typing_in_a_cell_writes_through_and_survives_the_reparse() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| left | right |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(350.0));

    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let mut view = editor;
    let cell_command = |store: &mut Store, command: EditorCommand| {
        let mut view = editor;
        view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 0,
                    col: 1,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        )
    };
    let _ = cell_command(
        &mut store,
        EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(0.5), Pt(0.5)),
        },
    );
    let _ = cell_command(
        &mut store,
        EditorCommand::InsertText {
            text: "x|y\nz".to_owned(),
        },
    );

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let text = document.text().byte_string(0, document.text().byte_count());
    assert!(
        text.contains("x\\|y<br>z"),
        "cell edit reaches the source escaped: {text}"
    );

    let outcome = ReparseWork::capture(&document, test_languages())
        .expect("reparse pending")
        .run_reparse();
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::ApplyReparse(outcome),
        &mut imba::effect::Batch::new().effects(),
    );

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    assert_eq!(inlays.len(), 1, "still exactly the table");
    assert_eq!(
        inlays[0].key, key,
        "adoption keeps the key — focus routing survives"
    );

    let _ = {
        let mut view = editor;
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 0,
                    col: 1,
                    command: EditorCommand::InsertText {
                        text: "!".to_owned(),
                    },
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        )
    };
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let text = document.text().byte_string(0, document.text().byte_count());
    assert!(
        text.contains("x\\|y<br>z!"),
        "the caret survived the reparse: {text}"
    );
}

#[test]
fn insert_table_pads_blank_lines_and_becomes_an_inlay() {
    let ui = ::editor::test_document::test_ui();
    use editor::dynamic::DynamicEditorCommand;

    let location = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        vec!["notes.md".to_owned()],
    );

    let mut store = Store::new();
    let document = document_from_markdown("alpha\n\nbeta", &store, ui, &test_theme());
    let (document_id, _, editor) = seed_complete(&mut store, &ui, document, Pt(350.0));
    {
        let mut document =
            documents::OpenDocuments::document(&store, test_docs(), document_id).expect("document");
        document.set_caret(editor, 2);
        let mut batch = imba::effect::Batch::new();
        table::InsertTable.perform(
            &mut store,
            &ui,
            &mut document,
            editor,
            &location,
            None,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    }
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert_eq!(
        document.text().byte_string(0, document.text().byte_count()),
        "al\n\n|   |   |\n| --- | --- |\n|   |   |\n\npha\n\nbeta",
        "the block separates from both neighbors"
    );

    let mut store = Store::new();
    let document = document_from_markdown("gamma\n\n", &store, ui, &test_theme());
    let (document_id, view, editor) = seed_complete(&mut store, &ui, document, Pt(350.0));
    {
        let mut document =
            documents::OpenDocuments::document(&store, test_docs(), document_id).expect("document");
        document.set_caret(editor, 7);
        let mut batch = imba::effect::Batch::new();
        table::InsertTable.perform(
            &mut store,
            &ui,
            &mut document,
            editor,
            &location,
            None,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    }
    let text = {
        let document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document");
        document.text().byte_string(0, document.text().byte_count())
    };
    assert_eq!(text, "gamma\n\n|   |   |\n| --- | --- |\n|   |   |");

    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();
    perform_pumped(&mut store, view, EditorCommand::ApplyReparse(outcome));
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    assert_eq!(inlays.len(), 1, "the template became a table inlay");
    let table = inlays[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("a table view");
    assert_eq!(table.cell_content(0, 0), "", "2 columns, empty header");
    assert_eq!(table.cell_content(1, 1), "", "and an empty body row");

    let mut store = Store::new();
    let plain = Document::new(
        text::text::Text::from_string_exact("plain"),
        editor::markup::Markup::builder().finish(),
    );
    let (document_id, _, editor) = seed_complete(&mut store, &ui, plain, Pt(350.0));
    {
        let mut document =
            documents::OpenDocuments::document(&store, test_docs(), document_id).expect("document");
        let mut batch = imba::effect::Batch::new();
        table::InsertTable.perform(
            &mut store,
            &ui,
            &mut document,
            editor,
            &location,
            None,
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    }
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert_eq!(
        document.text().byte_string(0, document.text().byte_count()),
        "plain",
        "non-markdown documents stay untouched"
    );
}

#[test]
fn enter_in_a_cell_becomes_a_br_and_survives_the_next_letter() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| one | two |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let mut view = view;
    let mut cell = |store: &mut Store, command: EditorCommand| {
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 1,
                    col: 0,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };
    cell(
        &mut store,
        EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(0.5), Pt(0.5)),
        },
    );
    cell(&mut store, EditorCommand::Enter { soft: false });
    let text_of = |store: &Store| {
        let document = documents::OpenDocuments::document_ref(store, test_docs(), document_id)
            .expect("document");
        document.text().byte_string(0, document.text().byte_count())
    };
    assert!(
        text_of(&store).contains("<br>one"),
        "Enter wrote through as <br>: {}",
        text_of(&store)
    );

    cell(
        &mut store,
        EditorCommand::InsertText {
            text: "x".to_owned(),
        },
    );
    assert!(
        text_of(&store).contains("<br>xone"),
        "the letter followed the break: {}",
        text_of(&store)
    );

    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::ApplyReparse(outcome),
        &mut imba::effect::Batch::new().effects(),
    );
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let table = document.all_inlays_in(0..byte_count)[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("the table view");
    assert_eq!(
        table.cell_content(1, 0),
        "\nxone",
        "the break lives in the cell across the reparse"
    );
}

#[test]
fn unmapped_cell_mutations_are_swallowed_not_diverged() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| one | two |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let mut view = view;
    let mut cell = |store: &mut Store, command: EditorCommand| {
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            EditorCommand::Inlay {
                key,
                command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                    row: 1,
                    col: 0,
                    command,
                }),
            },
            &mut imba::effect::Batch::new().effects(),
        );
    };
    cell(
        &mut store,
        EditorCommand::Click {
            kind: editor::editor_view::ClickKind::Set,
            point: gfx::Point::new(Pt(0.5), Pt(0.5)),
        },
    );
    cell(&mut store, EditorCommand::DeleteForward);
    cell(&mut store, EditorCommand::Undo);

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert_eq!(
        document.text().byte_string(0, document.text().byte_count()),
        source,
        "the source never moved"
    );
    let byte_count = document.text().byte_count() as u32;
    let table = document.all_inlays_in(0..byte_count)[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("the table view");
    assert_eq!(
        table.cell_content(1, 0),
        "one",
        "the cell never diverged from it"
    );
}

#[test]
fn breaking_the_delimiter_dissolves_the_widget() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    assert_eq!(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document")
            .all_inlays_in(0..source.len() as u32)
            .len(),
        1,
        "the builder's pass installed the widget"
    );

    {
        let mut document = documents::OpenDocuments::document(&mut store, test_docs(), document_id)
            .expect("document");
        let mut batch = imba::effect::Batch::new();
        let tail = document.text().byte_count() as u32 - 10 - "|---|---|".len() as u32;
        document.edit(
            &operation::operation::Operation::from_ops([
                operation::op::Op::Retain(10),
                operation::op::Op::Delete("|---|---|".to_owned()),
                operation::op::Op::Insert("not a delimiter".to_owned()),
                operation::op::Op::Retain(tail),
            ]),
            &store,
            ui,
            &test_theme(),
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    }
    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();
    perform_pumped(&mut store, view, EditorCommand::ApplyReparse(outcome));

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    assert!(
        document.all_inlays_in(0..byte_count).is_empty(),
        "the dissolved table's widget left with the landing"
    );
}

#[test]
fn an_external_edit_inside_a_table_reaches_the_cells_after_the_reparse() {
    let ui = ::editor::test_document::test_ui();
    use operation::{op::Op, operation::Operation};

    let source = "| a | b |\n|---|---|\n| left | right |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let at = source.find("left").expect("the cell") as u32;
    {
        let mut document =
            documents::OpenDocuments::document(&store, test_docs(), document_id).expect("document");
        let mut batch = imba::effect::Batch::new();
        let tail = document.text().byte_count() as u32 - at - "left".len() as u32;
        document.edit(
            &Operation::from_ops([
                Op::Retain(at),
                Op::Delete("left".to_owned()),
                Op::Insert("outside".to_owned()),
                Op::Retain(tail),
            ]),
            &store,
            ui,
            &test_theme(),
            &mut batch.effects(),
        );
        documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);
    }

    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();
    perform_pumped(&mut store, view, EditorCommand::ApplyReparse(outcome));

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    assert_eq!(inlays.len(), 1, "still exactly the table");
    assert_eq!(inlays[0].key, key, "adoption keeps the key");
    let table = inlays[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("the table view");
    assert_eq!(
        table.cell_content(1, 0),
        "outside",
        "the rebuild replaced the stale live view"
    );
}

#[test]
fn undoing_a_cell_edit_rebuilds_the_table_at_the_next_reparse() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| one | two |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let mut view = view;
    let mut send = |store: &mut Store, command: EditorCommand| {
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    };

    send(
        &mut store,
        EditorCommand::Inlay {
            key,
            command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                row: 1,
                col: 0,
                command: EditorCommand::Click {
                    kind: editor::editor_view::ClickKind::Set,
                    point: gfx::Point::new(Pt(0.5), Pt(0.5)),
                },
            }),
        },
    );
    send(
        &mut store,
        EditorCommand::Inlay {
            key,
            command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                row: 1,
                col: 0,
                command: EditorCommand::InsertText {
                    text: "X".to_owned(),
                },
            }),
        },
    );
    let text_of = |store: &Store| {
        let document = documents::OpenDocuments::document_ref(store, test_docs(), document_id)
            .expect("document");
        document.text().byte_string(0, document.text().byte_count())
    };
    assert!(
        text_of(&store).contains("Xone"),
        "the keystroke wrote through"
    );

    send(&mut store, EditorCommand::Undo);
    assert!(
        !text_of(&store).contains("Xone"),
        "undo reverted the source: {}",
        text_of(&store)
    );

    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();

    perform_pumped(&mut store, view, EditorCommand::ApplyReparse(outcome));

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    let table = inlays[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("the table view");
    assert_eq!(
        table.cell_content(1, 0),
        "one",
        "the undone source reached the cells"
    );
}

#[test]
fn a_faithful_reparse_still_carries_the_live_table() {
    let ui = ::editor::test_document::test_ui();
    let source = "| a | b |\n|---|---|\n| one | two |\n";
    let mut store = Store::new();
    let document = document_from_markdown(source, &store, ui, &test_theme());
    let (document_id, view, _) = seed_complete(&mut store, &ui, document, Pt(350.0));
    let key = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .all_inlays_in(0..source.len() as u32)
        .into_iter()
        .next()
        .expect("the table inlay")
        .key;

    let mut view = view;
    let mut send = |store: &mut Store, command: EditorCommand| {
        let _ = view.perform(
            store,
            ::editor::test_document::test_ui(),
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    };
    send(
        &mut store,
        EditorCommand::Inlay {
            key,
            command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
                row: 1,
                col: 0,
                command: EditorCommand::Click {
                    kind: editor::editor_view::ClickKind::Set,
                    point: gfx::Point::new(Pt(0.5), Pt(0.5)),
                },
            }),
        },
    );
    let type_in_cell = |text: &str| EditorCommand::Inlay {
        key,
        command: imba::dyn_view::DynCommand::new(table::TableCommand::Cell {
            row: 1,
            col: 0,
            command: EditorCommand::InsertText {
                text: text.to_owned(),
            },
        }),
    };

    send(&mut store, type_in_cell("X"));
    let outcome = ReparseWork::capture(
        &documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document"),
        test_languages(),
    )
    .expect("reparse pending")
    .run_reparse();
    send(&mut store, type_in_cell("Y"));
    send(&mut store, EditorCommand::ApplyReparse(outcome));

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let byte_count = document.text().byte_count() as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    let table = inlays[0]
        .inlay
        .view_as::<table::TableEditor>()
        .expect("the table view");
    assert_eq!(
        table.cell_content(1, 0),
        "XYone",
        "the live view's local novelty survived the landing"
    );
}

#[test]
fn a_table_replaces_all_of_its_source_lines() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let two_rows = "before\n\n| x | q |\n|---|---|\n| z | w |\n\nafter\n";
    let six_rows = "before\n\n| x | q |\n|---|---|\n| z | w |\n| z | w |\n| z | w |\n| z | w |\n| z | w |\n\nafter\n";

    let height = |source: &str| {
        editor::editor_view::EditorView::complete(
            document_from_markdown(source, store, ui, &test_theme()),
            Pt(350.0),
            store,
            ui,
            &test_theme(),
        )
        .content_height()
    };
    let base = height(two_rows);
    let grown = height(six_rows);

    let per_row = (grown - base) / 4.0;
    assert!(
        per_row > Pt(10.0),
        "rows must occupy space (got {per_row}/row)"
    );
    assert!(
        per_row < Pt(50.0),
        "continuation lines leak under the table ({per_row}/row)"
    );
}

#[test]
fn a_markdown_table_becomes_an_instead_inlay() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "before\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nafter\n";
    let document = document_from_markdown(source, store, ui, &test_theme());
    let byte_count = document.text().byte_count() as u32;

    let table_start = source.find('|').expect("table") as u32;
    let inlays = document.all_inlays_in(0..byte_count);
    assert_eq!(inlays.len(), 1, "exactly the table");
    let inlay = &inlays[0];
    assert_eq!(
        inlay.inlay.mode(),
        editor::markup::InlayMode::Instead(editor::markup::InsteadKind::FullLine)
    );
    assert!(inlay.range.start >= table_start.saturating_sub(1));
    assert!(inlay.range.end > inlay.range.start);

    let plain = document_from_markdown("a | b | c\njust prose\n", store, ui, &test_theme());
    let count = plain.all_inlays_in(0..64).len();
    assert_eq!(count, 0);
}

#[test]
fn late_reparse_outcomes_rebase_over_typing() {
    let ui = ::editor::test_document::test_ui();
    let mut store = Store::new();
    let document = document_from_markdown("plain words here\n", &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(200.0));

    let mut view = editor;
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::InsertText {
            text: "# ".to_owned(),
        },
        &mut imba::effect::Batch::new().effects(),
    );
    let in_flight = ReparseWork::capture(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document"),
        test_languages(),
    )
    .expect("document has a parse")
    .run_reparse();

    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::InsertText {
            text: "big ".to_owned(),
        },
        &mut imba::effect::Batch::new().effects(),
    );

    apply_outcome(&mut store, document_id, in_flight);
    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    let line_end = "# big plain words here".len() as u32;
    assert_eq!(
        document
            .markup()
            .block_marks_in(0..line_end)
            .ids()
            .any(|id| id == StyleId::Header(1))
            .then_some(1u8),
        Some(1),
        "the rebased reparse styles the header at its shifted position"
    );
}

#[test]
fn demo_open_pipeline_applies_markup_and_layout() {
    let ui = ::editor::test_document::test_ui();
    let source = format!("# heading\n\n{}\n", "words ".repeat(40_000));
    let text = text::text::Text::from_string_exact(&source);
    let mut document = editor::document::Document::new(text.clone(), editor::markup::Markup::new());

    let mut store = Store::new();
    let document_id = documents::OpenDocuments::register(
        &mut store,
        test_docs(),
        document.clone(),
        None,
        "test".to_owned(),
        0,
    );
    let mut batch = imba::effect::Batch::new();
    let editor_id = documents::lifecycle::mount_editor(
        &store,
        &ui,
        &mut document,
        Pt(300.0),
        None,
        &[],
        &mut batch.effects(),
    );
    let entity_id = EditorIdView::new(test_docs(), document_id, editor_id);
    documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document.clone());

    let mut effects = workbench_shell::test_support::surviving_launches(std::mem::replace(
        &mut batch,
        imba::effect::Batch::new(),
    ));
    assert_eq!(effects.len(), 1, "the open must defer its tail");
    let capped = entity_id.gathered(&store).expect("entity").content_height();
    let reference = editor::editor_view::EditorView::complete(
        document.clone(),
        Pt(300.0),
        &store,
        ui,
        &test_theme(),
    );
    assert!(
        capped < reference.content_height(),
        "the open is bounded: {capped} < {}",
        reference.content_height()
    );

    let command = workbench_shell::test_support::handle_effect(
        effects.pop().expect("repair effect"),
        &test_cx(),
    );
    assert!(
        matches!(command, EditorCommand::ApplyRepair(ref items) if !items.is_empty()),
        "the repair effect must yield a non-empty ApplyRepair"
    );

    let mut view = entity_id;
    view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        command,
        &mut batch.effects(),
    );
    let mut pending = workbench_shell::test_support::surviving_launches(std::mem::replace(
        &mut batch,
        imba::effect::Batch::new(),
    ));
    while let Some(effect) = pending.pop() {
        let command = workbench_shell::test_support::handle_effect(effect, &test_cx());
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            command,
            &mut batch.effects(),
        );
        pending.extend(workbench_shell::test_support::surviving_launches(
            std::mem::replace(&mut batch, imba::effect::Batch::new()),
        ));
    }
    let gathered = view.gathered(&store).expect("entity");
    assert!(
        gathered.find_misaligned_boundary().is_none(),
        "the repaired layout tiles the text"
    );
    assert_eq!(
        gathered.content_height(),
        reference.content_height(),
        "the applied repair completes the plain layout"
    );

    let tree = parse_markdown(&text);
    let markup = markup_builder_from_tree(&text, &tree, &test_theme()).finish();
    let sites = MarkdownLanguage.sites_impl(&text, &tree);
    let mut document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    let mut parse_batch = imba::effect::Batch::new();
    document.apply_syntax(
        editor::markup::Syntax::new("markdown", Some(Box::new(TsTree(tree))), markup),
        &sites,
        &store,
        ui,
        &test_theme(),
        &mut parse_batch.effects(),
    );
    documents::OpenDocuments::put_document(&mut store, test_docs(), document_id, document);

    let styled =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert_eq!(
        styled
            .markup()
            .block_marks_in(0..9)
            .ids()
            .any(|id| id == StyleId::Header(1))
            .then_some(1u8),
        Some(1),
        "install_parse must apply the syntax markup"
    );

    let styled_reference = editor::editor_view::EditorView::complete(
        styled.clone(),
        Pt(300.0),
        &store,
        ui,
        &test_theme(),
    );
    let cx = test_cx();
    let mut pending: Vec<EditorCommand> =
        workbench_shell::test_support::surviving_launches(parse_batch)
            .into_iter()
            .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx))
            .collect();
    while let Some(command) = pending.pop() {
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            command,
            &mut batch.effects(),
        );
        pending.extend(
            workbench_shell::test_support::surviving_launches(std::mem::replace(
                &mut batch,
                imba::effect::Batch::new(),
            ))
            .into_iter()
            .map(|effect| workbench_shell::test_support::handle_effect(effect, &cx)),
        );
    }
    let gathered = view.gathered(&store).expect("entity");
    assert_eq!(
        gathered.content_height(),
        styled_reference.content_height(),
        "the styled layout converges after the parse's repair"
    );
}

#[test]
fn late_results_do_not_disturb_typing_at_a_soft_line_end() {
    let ui = ::editor::test_document::test_ui();
    let source = format!("# heading\n\n{}\n", "words ".repeat(40_000));
    let mut store = Store::new();
    let document = document_from_markdown(&source, &store, ui, &test_theme());
    let (_, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(100.0));

    let mut view = editor;
    let boundary = {
        let gathered = view.gathered(&store).expect("editor");
        let ranges = gathered.document_layout().element_byte_ranges();
        ranges[ranges.len() / 2].start
    };
    {
        let entity = editor;
        let mut document =
            documents::OpenDocuments::document(&store, entity.documents(), entity.document())
                .expect("document");
        document.set_caret(entity.editor(), boundary);

        document.refresh_unhide(entity.editor(), &store, ui, &test_theme());
        documents::OpenDocuments::put_document(
            &mut store,
            entity.documents(),
            entity.document(),
            document,
        );
    }

    let caret_line_y = |store: &Store| {
        let gathered = editor.gathered(store).expect("editor");
        let caret = gathered.caret_byte();
        (gathered.document_layout().height_before(caret), caret)
    };

    let mut late: Vec<EditorCommand> = Vec::new();
    let mut saw_late_result = false;
    let (mut last_y, _) = caret_line_y(&store);
    for step in 0..12 {
        let mut batch = imba::effect::Batch::new();
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            EditorCommand::InsertText {
                text: "x".to_owned(),
            },
            &mut batch.effects(),
        );
        let effects = workbench_shell::test_support::surviving_launches(batch);

        for command in late.drain(..) {
            let mut followup_batch = imba::effect::Batch::new();
            view.perform(
                &mut store,
                ::editor::test_document::test_ui(),
                command,
                &mut followup_batch.effects(),
            );

            for effect in workbench_shell::test_support::surviving_launches(followup_batch) {
                let command = workbench_shell::test_support::handle_effect(effect, &test_cx());
                view.perform(
                    &mut store,
                    ::editor::test_document::test_ui(),
                    command,
                    &mut imba::effect::Batch::new().effects(),
                );
            }
        }
        saw_late_result |= !effects.is_empty();
        late = effects
            .into_iter()
            .map(|effect| workbench_shell::test_support::handle_effect(effect, &test_cx()))
            .collect();

        let gathered = view.gathered(&store).expect("editor");
        assert_eq!(
            gathered.find_misaligned_boundary(),
            None,
            "step {step}: layout must stay byte-aligned with the text"
        );
        let (y, caret) = caret_line_y(&store);
        assert!(
            y >= last_y,
            "step {step}: the caret's line jumped backward: y {y} < {last_y} (caret {caret})"
        );
        last_y = y;
    }
    assert!(
        saw_late_result,
        "the scenario must actually produce late background results"
    );
}

#[test]
fn interleaved_edits_reparses_and_repairs_keep_boundaries_char_aligned() {
    let ui = ::editor::test_document::test_ui();
    let mut seed = 0x243f6a8885a308d3u64;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let source = "# Título 🚀 émphasis\n\npáragraph with **böld** and 😀 emoji\n\n```\ncodé blöck 🧬\n```\n\n> quöte with 🎯 target\n\n## Anöther séction 🌍\n\nfinal wörds 🏁\n"
        .repeat(8);
    let mut store = Store::new();
    let mut document = document_from_markdown(&source, &store, ui, &test_theme());
    let narrow_editor = document.add_editor(
        Pt(80.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    let wide_editor = document.add_editor(
        Pt(210.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    let document_id = documents::OpenDocuments::register(
        &mut store,
        test_docs(),
        document.clone(),
        None,
        "test".to_owned(),
        0,
    );
    let narrow = EditorIdView::new(test_docs(), document_id, narrow_editor);
    let wide = EditorIdView::new(test_docs(), document_id, wide_editor);

    let texts = ["#", "# ", "é", "😀", "\n\n", "**x**", "```\n", "> ", "xyz"];
    let mut pending_reparses: Vec<ReparseOutcome> = Vec::new();

    let mut pending_commands: Vec<EditorCommand> = Vec::new();

    for step in 0..2000u32 {
        let editor = if rand() % 2 == 0 { narrow } else { wide };
        let mut batch: imba::effect::Batch<EditorCommand> = imba::effect::Batch::new();
        match rand() % 8 {
            0..=3 => {
                let mut view = editor;
                let command = EditorCommand::InsertText {
                    text: texts[(rand() % texts.len() as u64) as usize].to_owned(),
                };
                view.perform(
                    &mut store,
                    ::editor::test_document::test_ui(),
                    command,
                    &mut batch.effects(),
                );
            }
            4 => {
                let mut view = editor;
                view.perform(
                    &mut store,
                    ::editor::test_document::test_ui(),
                    EditorCommand::Backspace,
                    &mut batch.effects(),
                );
            }
            5 => {
                let mut view = editor;
                let y = Pt((rand() % 4000) as f32 * 0.5);
                view.perform(
                    &mut store,
                    ::editor::test_document::test_ui(),
                    EditorCommand::Click {
                        kind: editor::editor_view::ClickKind::Set,
                        point: gfx::Point::new(Pt((rand() % 300) as f32 * 0.5), y),
                    },
                    &mut batch.effects(),
                );
            }
            6 => {
                if let Some(work) = ReparseWork::capture(
                    documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
                        .expect("document"),
                    test_languages(),
                ) {
                    pending_reparses.push(work.run_reparse());
                }
            }
            _ => {
                if !pending_reparses.is_empty() && rand() % 2 == 0 {
                    let index = (rand() % pending_reparses.len() as u64) as usize;
                    let outcome = pending_reparses.swap_remove(index);
                    let mut document =
                        documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
                            .expect("document")
                            .clone();
                    let mut local = imba::effect::Batch::new();
                    document.apply_reparse_outcome(
                        outcome,
                        &store,
                        ui,
                        &test_theme(),
                        &mut local.effects(),
                    );
                    documents::OpenDocuments::put_document(
                        &mut store,
                        test_docs(),
                        document_id,
                        document,
                    );
                    pending_commands.extend(
                        workbench_shell::test_support::surviving_launches(local)
                            .into_iter()
                            .map(|effect| {
                                workbench_shell::test_support::handle_effect(effect, &test_cx())
                            }),
                    );
                } else if !pending_commands.is_empty() {
                    let index = (rand() % pending_commands.len() as u64) as usize;
                    let command = pending_commands.swap_remove(index);
                    let mut view = editor;
                    view.perform(
                        &mut store,
                        ::editor::test_document::test_ui(),
                        command,
                        &mut batch.effects(),
                    );
                }
            }
        }
        for effect in workbench_shell::test_support::surviving_launches(batch) {
            pending_commands.push(workbench_shell::test_support::handle_effect(
                effect,
                &test_cx(),
            ));
        }

        for (name, id) in [("narrow", narrow), ("wide", wide)] {
            let view = id.gathered(&store).expect("editor");
            if let Some(boundary) = view.find_misaligned_boundary() {
                panic!(
                    "step {step}: {name} layout boundary at byte {boundary}                          splits a UTF-8 character"
                );
            }
        }
    }
}

#[test]
fn typing_a_hash_becomes_a_header_after_the_reparse_lands() {
    let ui = ::editor::test_document::test_ui();
    let mut store = Store::new();
    let document = document_from_markdown("hello\n\nworld", &store, ui, &test_theme());
    let (document_id, editor, _) = seed_complete(&mut store, &ui, document.clone(), Pt(200.0));

    let mut view = editor;
    let _ = view.perform(
        &mut store,
        ::editor::test_document::test_ui(),
        EditorCommand::InsertText {
            text: "# ".to_owned(),
        },
        &mut imba::effect::Batch::new().effects(),
    );
    let plain_height = editor.gathered(&store).expect("editor").content_height();
    assert_eq!(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
            .expect("document")
            .markup()
            .block_marks_in(0..7)
            .ids()
            .any(|id| id == StyleId::Header(1))
            .then_some(1u8),
        None,
        "before the reparse the line is still a paragraph"
    );

    let outcome = ReparseWork::capture(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document"),
        test_languages(),
    )
    .expect("document has a tree")
    .run_reparse();
    assert!(!outcome.invalidated().is_empty());
    let mut store = store;
    apply_outcome(&mut store, document_id, outcome);

    let document =
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document");
    assert_eq!(
        document
            .markup()
            .block_marks_in(0..7)
            .ids()
            .any(|id| id == StyleId::Header(1))
            .then_some(1u8),
        Some(1),
        "the reparsed markup makes the line a header"
    );
    let header_height = editor.gathered(&store).expect("editor").content_height();
    assert!(
        header_height > plain_height,
        "the projection re-laid the header line out (H1 is taller)"
    );

    let idle = ReparseWork::capture(
        documents::OpenDocuments::document_ref(&store, test_docs(), document_id).expect("document"),
        test_languages(),
    )
    .expect("tree advanced")
    .run_reparse();
    let mut document = documents::OpenDocuments::document_ref(&store, test_docs(), document_id)
        .expect("document")
        .clone();
    let mut idle_batch = imba::effect::Batch::new();
    document.apply_reparse_outcome(idle, &store, ui, &test_theme(), &mut idle_batch.effects());
    assert!(
        idle_batch.is_empty(),
        "an idle reparse must not write anything"
    );
}

#[test]
fn enter_and_tab_assist_through_the_command_path() {
    let ui = ::editor::test_document::test_ui();
    let mut store = Store::new();
    store.put(::editor::env::Themes(test_theme()));
    store.put(::editor::env::Parsers(test_languages()));
    let languages = test_languages();
    let mut document = Document::from_language(
        text::text::Text::from_string_exact("- one"),
        "markdown",
        &languages,
        &store,
        ui,
        &test_theme(),
    );
    let editor = document.add_editor(
        Pt(300.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    let ui = ::editor::test_document::test_ui();
    let perform = |document: &mut Document, store: &mut Store, command: EditorCommand| {
        document.perform(
            store,
            &ui,
            editor,
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    };

    let reparse = |document: &mut Document| {
        let outcome = ReparseWork::capture(document, test_languages())
            .expect("document has a parse")
            .run_reparse();
        document.apply_reparse_outcome(
            outcome,
            &imba::store::Store::new(),
            ::editor::test_document::test_ui(),
            &test_theme(),
            &mut imba::effect::Batch::new().effects(),
        );
    };
    let text_now = |document: &Document| {
        let mut view = document.text().view();
        let count = view.byte_count();
        view.byte_string(0, count)
    };

    document.set_caret(editor, 5);
    perform(
        &mut document,
        &mut store,
        EditorCommand::Enter { soft: false },
    );
    assert_eq!(text_now(&document), "- one\n- ");
    assert_eq!(document.caret_byte(editor), 8);

    reparse(&mut document);
    perform(&mut document, &mut store, EditorCommand::Indent);
    assert_eq!(text_now(&document), "- one\n  - ");
    assert_eq!(document.caret_byte(editor), 10);

    reparse(&mut document);
    perform(&mut document, &mut store, EditorCommand::Outdent);
    assert_eq!(text_now(&document), "- one\n- ");
    assert_eq!(document.caret_byte(editor), 8);
}

#[test]
fn multi_caret_enter_continues_every_item() {
    let ui = ::editor::test_document::test_ui();
    let mut store = Store::new();
    store.put(::editor::env::Themes(test_theme()));
    store.put(::editor::env::Parsers(test_languages()));
    let languages = test_languages();
    let mut document = Document::from_language(
        text::text::Text::from_string_exact("- a\n- b"),
        "markdown",
        &languages,
        &store,
        ui,
        &test_theme(),
    );
    let editor = document.add_editor(
        Pt(300.0),
        None,
        editor::document::EditorBuild::Complete,
        &[],
        &store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    document.set_carets(
        editor,
        editor::caret::MultiCaret::normalized(
            vec![editor::caret::Caret::at(3), editor::caret::Caret::at(7)],
            0,
        ),
    );
    let ui = ::editor::test_document::test_ui();
    document.perform(
        &mut store,
        &ui,
        editor,
        EditorCommand::Enter { soft: false },
        &mut imba::effect::Batch::new().effects(),
    );
    let mut view = document.text().view();
    let count = view.byte_count();
    assert_eq!(view.byte_string(0, count), "- a\n- \n- b\n- ");
}

#[test]
fn sections_emit_outline_items_at_parse() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let source = "# One\ntext\n## Two\nmore\n# Three\ntail\n";
    let languages = test_languages();
    let mut document = Document::from_language(
        text::text::Text::from_string_exact(source),
        "markdown",
        &languages,
        store,
        ui,
        &test_theme(),
    );
    let outcome = editor::reparse::ReparseWork::capture(&document, languages)
        .expect("markdown reparses")
        .run_reparse();
    document.apply_reparse_outcome(
        outcome,
        store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );

    let items = document.outline_items();
    let shape: Vec<(u32, String)> = items
        .iter()
        .map(|(_, _, range, item)| (range.start, item.title.clone()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (0, "One".to_owned()),
            (source.find("## Two").unwrap() as u32, "Two".to_owned()),
            (source.find("# Three").unwrap() as u32, "Three".to_owned()),
        ],
        "sections in order, titled by the heading inline"
    );

    let one = &items[0].2;
    let two = &items[1].2;
    let three = &items[2].2;
    assert!(
        one.start <= two.start && two.end <= one.end,
        "Two inside One"
    );
    assert!(three.start >= one.end, "Three is One's sibling");
    assert!(document.has_outline(), "the drawer gate sees the channel");
}

#[test]
fn document_from_markdown_populates_the_full_outline() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let titles = |src: &str| -> Vec<String> {
        let document = document_from_markdown(src, store, ui, &test_theme());
        document
            .outline_items()
            .into_iter()
            .map(|(_, _, _, item)| item.title)
            .collect()
    };
    assert_eq!(
        titles("# One\n\n## Two\n\n### Three\n\ntext\n"),
        vec!["One", "Two", "Three"],
        "every header level, no fences — not just H1"
    );
    assert_eq!(
        titles("# One\n\n## Two\n\n```rust\nfn x() {}\n```\n\n## Three\n"),
        vec!["One", "Two", "Three"],
        "headers with a fence present — not just the fence"
    );

    let languages = test_languages();
    let mut document =
        document_from_markdown("# One\n\n## Two\n\n### Three\n", store, ui, &test_theme());
    let outcome = editor::reparse::ReparseWork::capture(&document, languages)
        .expect("reparse")
        .run_reparse();
    document.apply_reparse_outcome(
        outcome,
        store,
        ui,
        &test_theme(),
        &mut imba::effect::Batch::new().effects(),
    );
    let after: Vec<String> = document
        .outline_items()
        .into_iter()
        .map(|(_, _, _, item)| item.title)
        .collect();
    assert_eq!(after, vec!["One", "Two", "Three"], "the reparse keeps them");
}

/// The outline after an edit and its reparse is the outline a fresh
/// parse of the same text gives: one item per section, never a stale
/// twin left enclosing (or enclosed by) its successor.
#[test]
fn the_outline_after_an_edit_is_the_fresh_outline() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let outline = |document: &::editor::document::Document| -> Vec<(std::ops::Range<u32>, String)> {
        document
            .outline_items()
            .into_iter()
            .map(|(_, _, range, item)| (range, item.title))
            .collect()
    };
    let source = "# One\n\ntext\n\n## Two\n\nmore\n\n# Three\n\nlast";
    let len = source.len() as u32;
    let two = source.find("## Two").expect("two") as u32;
    let three = source.find("# Three").expect("three") as u32;
    let edits: Vec<(&str, operation::operation::Operation)> = vec![
        (
            "typing at the end of the document",
            operation::operation::Operation::insert_in(len, len, "x"),
        ),
        (
            "typing inside a paragraph",
            operation::operation::Operation::insert_in(len, 9, "x"),
        ),
        (
            "typing at a section's start",
            operation::operation::Operation::insert_in(len, two, "x"),
        ),
        (
            "a new line before a heading",
            operation::operation::Operation::insert_in(len, three, "para\n\n"),
        ),
        (
            "deleting at the end of the document",
            operation::operation::Operation::delete_in(len, len - 1, "t"),
        ),
        (
            "deleting a heading's marker",
            operation::operation::Operation::delete_in(len, two, "## "),
        ),
        (
            "typing at the very start",
            operation::operation::Operation::insert_in(len, 0, "x"),
        ),
    ];
    for (what, edit) in edits {
        let mut document = document_from_markdown(source, store, ui, &test_theme());
        // The same keystroke several times over: a leak compounds.
        let mut edit = edit;
        for round in 0..3 {
            document.edit(
                &edit,
                store,
                ui,
                &test_theme(),
                &mut imba::effect::Batch::new().effects(),
            );
            let outcome = editor::reparse::ReparseWork::capture(&document, test_languages())
                .expect("reparse")
                .run_reparse();
            document.apply_reparse_outcome(
                outcome,
                store,
                ui,
                &test_theme(),
                &mut imba::effect::Batch::new().effects(),
            );
            let text = {
                let mut view = document.text().view();
                let count = view.byte_count();
                view.byte_string(0, count)
            };
            let fresh = document_from_markdown(&text, store, ui, &test_theme());
            assert_eq!(
                outline(&document),
                outline(&fresh),
                "{what}, round {round}: {text:?}"
            );
            // Rebase the edit onto the new text: same offset, new length.
            let grown = text.len() as u32;
            edit = match edit.iter().find_map(|op| match op {
                operation::op::Op::Insert(text) => Some((true, text.to_string())),
                operation::op::Op::Delete(text) => Some((false, text.to_string())),
                _ => None,
            }) {
                Some((true, inserted)) => {
                    let at = match what {
                        "typing at the end of the document" => grown,
                        "typing inside a paragraph" => 9,
                        "typing at a section's start" => {
                            text.find("## Two").map_or(0, |at| at as u32)
                        }
                        "a new line before a heading" => {
                            text.find("# Three").map_or(0, |at| at as u32)
                        }
                        _ => 0,
                    };
                    operation::operation::Operation::insert_in(grown, at, inserted)
                }
                _ => break,
            };
        }
    }
}

/// The same law under a run of arbitrary small edits landing on one
/// document: after each reparse the outline is the fresh one.
#[test]
fn the_outline_survives_a_run_of_edits() {
    let store = &imba::store::Store::new();
    let ui = ::editor::test_document::test_ui();
    let outline = |document: &::editor::document::Document| -> Vec<(std::ops::Range<u32>, String)> {
        document
            .outline_items()
            .into_iter()
            .map(|(_, _, range, item)| (range, item.title))
            .collect()
    };
    let source = "# One\n\ntext\n\n## Two\n\n- a\n- b\n\n```rust\nfn x() {}\n```\n\n### Deep\n\nmore\n\n# Three\n\nlast\n";
    let pieces = ["x", "\n", "# ", "\n\n## New\n\n", " ", "#"];
    let mut document = document_from_markdown(source, store, ui, &test_theme());
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut next = move |bound: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % bound.max(1)
    };
    for round in 0..300 {
        let text = {
            let mut view = document.text().view();
            let count = view.byte_count();
            view.byte_string(0, count)
        };
        let len = text.len();
        let edit = if next(3) == 0 && len > 4 {
            let at = next(len - 1);
            let span = (1 + next(3)).min(len - at);
            operation::operation::Operation::delete_in(len as u32, at as u32, &text[at..at + span])
        } else {
            operation::operation::Operation::insert_in(
                len as u32,
                next(len + 1) as u32,
                pieces[next(pieces.len())],
            )
        };
        document.edit(
            &edit,
            store,
            ui,
            &test_theme(),
            &mut imba::effect::Batch::new().effects(),
        );
        let outcome = editor::reparse::ReparseWork::capture(&document, test_languages())
            .expect("reparse")
            .run_reparse();
        document.apply_reparse_outcome(
            outcome,
            store,
            ui,
            &test_theme(),
            &mut imba::effect::Batch::new().effects(),
        );
        let text = {
            let mut view = document.text().view();
            let count = view.byte_count();
            view.byte_string(0, count)
        };
        let fresh = document_from_markdown(&text, store, ui, &test_theme());
        assert_eq!(
            outline(&document),
            outline(&fresh),
            "round {round}: {text:?}"
        );
    }
}
