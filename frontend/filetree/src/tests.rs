// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::Mutex;

use editor::location::ResourceType;

use super::*;

/// The session stand-in: the folder set the injected mirror answers,
/// and the trees id the reopen tests share.
#[derive(Clone)]
struct Workspace {
    trees: imba::store::Id<SessionTree>,
    folders: Arc<Mutex<Vec<ResourceLocation>>>,
}

fn open_view(
    store: &mut Store,
    workspace: Workspace,
    reveal: Option<ResourceLocation>,
    fx: &mut imba::effect::Effects<'_, TreeCommand>,
) -> SessionTreeView {
    let folders = workspace.folders.lock().unwrap().clone();
    let mirror = workspace.folders.clone();
    SessionTreeView::open(
        store,
        ::editor::test_document::test_ui(),
        workspace.trees,
        &folders,
        Arc::new(move |_store: &Store| mirror.lock().unwrap().clone()),
        Arc::new(|_store: &mut Store, _target| {}),
        reveal,
        Rows::Compact,
        fx,
    )
}

fn location(kind: ResourceType, path: &[&str]) -> ResourceLocation {
    ResourceLocation::new(
        kind,
        editor::location::Authority::new("test"),
        path.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

fn directory(path: &[&str]) -> ResourceLocation {
    location(ResourceType::directory(), path)
}

fn document(path: &[&str]) -> ResourceLocation {
    location(ResourceType::document(), path)
}

fn workspace_with(_store: &mut Store, folders: &[ResourceLocation]) -> Workspace {
    Workspace {
        trees: imba::store::Id::mint(),
        folders: Arc::new(Mutex::new(folders.to_vec())),
    }
}

#[test]
fn listings_grow_and_fold_the_tree() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.row_count(), 1, "the folder itself is the root row");

    let mut batch = imba::effect::Batch::new();
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut batch.effects(),
    );
    assert_eq!(batch.len(), 1, "expansion fetches");
    let mut again = imba::effect::Batch::new();
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut again.effects(),
    );
    assert!(again.is_empty(), "a mashed triangle asks once");
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 3);

    let mut batch = imba::effect::Batch::new();
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut batch.effects(),
    );
    assert_eq!(batch.len(), 1, "src expansion fetches");
    view.tree.splice_listing(
        directory(&["project", "src"]),
        Some(vec![
            document(&["project", "src", "lib.rs"]),
            document(&["project", "src", "main.rs"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 5, "children spliced under src");

    let mut collapse = imba::effect::Batch::new();
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut collapse.effects(),
    );
    assert!(collapse.is_empty(), "collapse is local surgery");
    assert_eq!(view.row_count(), 3, "folded back; nothing cached");

    let mut reexpand = imba::effect::Batch::new();
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut reexpand.effects(),
    );
    assert_eq!(reexpand.len(), 1, "re-expansion re-fetches");
}

#[test]
fn a_document_click_requests_the_open() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![document(&["project", "README.md"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    let mut click = imba::effect::Batch::new();
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut click.effects(),
    );
    assert!(click.is_empty());
    let Some(ModalRequest::OpenLocations(locations)) = view.take_request() else {
        panic!("the click filed an open request");
    };
    assert_eq!(locations, vec![document(&["project", "README.md"])]);
    assert!(view.take_request().is_none(), "drained once");
}

#[test]
fn expansion_survives_reopen_and_new_folders_join() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.perform(
        &mut store,
        &ui,
        TreeCommand::Listed {
            parent: directory(&["project"]),
            entries: Some(vec![
                directory(&["project", "src"]),
                document(&["project", "README.md"]),
            ]),
        },
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.row_count(), 3);
    drop(view);

    workspace
        .folders
        .lock()
        .unwrap()
        .push(directory(&["other"]));
    let reopened = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(
        reopened.row_count(),
        4,
        "project stayed expanded; other joined as a root"
    );

    let second = workspace_with(&mut store, &[directory(&["elsewhere"])]);
    let other_tree = open_view(
        &mut store,
        second,
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(other_tree.row_count(), 1, "only elsewhere; nothing leaked");
    let first_again = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(
        first_again.row_count(),
        4,
        "the first workspace's tree intact"
    );
}

#[test]
fn folders_added_mid_session_join_on_paint() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.row_count(), 1);

    let paint = |view: &SessionTreeView, store: &Store| -> Vec<TreeCommand> {
        let arena = imba::arena::Arena::default();
        let ui = ::editor::test_document::test_ui();
        let size = gfx::Size::new(Pt(200.0), Pt(300.0));
        let widget = imba::layout::Layout::layout(
            imba::View::display(view, &arena, store, &ui),
            &arena,
            imba::constraints::Constraints::tight(size),
        );
        let widget = imba::Thunk::realize(widget, &arena, gfx::Rect::from_wh(Pt(200.0), Pt(300.0)));
        let mut surface = gfx_raster::raster_tuple((400, 600)).expect("a surface");
        imba::Widget::handle_event(
            &widget,
            &arena,
            &imba::event::Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: true,
            },
            gfx::Rect::from_wh(Pt(200.0), Pt(300.0)),
        )
        .into_commands()
    };

    assert!(
        paint(&view, &store).is_empty(),
        "nothing to sync while the roots match"
    );

    workspace
        .folders
        .lock()
        .unwrap()
        .push(directory(&["other"]));
    let commands = paint(&view, &store);
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, TreeCommand::SyncRoots { .. })),
        "the paint gate minted the sync"
    );
    for command in commands {
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    }
    assert_eq!(view.row_count(), 2, "the added folder joined as a root");

    assert!(
        paint(&view, &store).is_empty(),
        "the gate closed once the root stands"
    );
}

fn context_press(index: usize) -> TreeCommand {
    TreeCommand::Rows(hikit::list_keyboard::ListKeyCommand::Inner(
        imba::list::ListCommand::Focus(
            index,
            Some(Box::new(imba::list::ListCommand::Child(
                index,
                imba::with_overlay::WithOverlayCommand::Host(
                    hikit::tree_item::TreeItemCommand::Inner(
                        hikit::tree_item::TreeLabelCommand::Context,
                    ),
                ),
            ))),
        ),
    ))
}

/// Enter on the `item`th entry of the menu standing on row `row`.
fn menu_activate(row: usize, item: usize) -> TreeCommand {
    TreeCommand::Rows(hikit::list_keyboard::ListKeyCommand::Inner(
        imba::list::ListCommand::Child(
            row,
            imba::with_overlay::WithOverlayCommand::Overlay(hikit::menu::MenuCommand::Rows(
                Box::new(hikit::list_keyboard::ListKeyCommand::Inner(
                    imba::scroll::ScrollCommand::Content(imba::list::ListCommand::Activate(
                        item,
                        imba::list::ActivateTrigger::Enter,
                    )),
                )),
            )),
        ),
    ))
}

/// Whether row `row` has its menu standing.
fn menu_open(view: &SessionTreeView, row: usize) -> bool {
    view.tree
        .list
        .inner()
        .view_at(row)
        .is_some_and(|row| row.overlay().is_some())
}

#[test]
fn a_context_press_menus_and_rename_commits_a_move() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![document(&["project", "README.md"])]),
        &store,
        ::editor::test_document::test_ui(),
    );

    view.perform(
        &mut store,
        &ui,
        context_press(1),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(menu_open(&view, 1), "the press opened the menu on the row");
    assert_eq!(
        view.tree.list.inner().key_at(1),
        Some(&document(&["project", "README.md"]))
    );

    // A file's items: Rename first, then Delete.
    view.perform(
        &mut store,
        &ui,
        menu_activate(1, 0),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(!menu_open(&view, 1), "the pick closed the menu");
    assert!(view.edit.is_some(), "the pick started the rename");

    view.edit.as_mut().expect("editing").input =
        seeded_input(&store, ::editor::test_document::test_ui(), "CHANGED.md");
    let mut batch = imba::effect::Batch::new();
    view.perform(
        &mut store,
        &ui,
        TreeCommand::CommitEdit,
        &mut batch.effects(),
    );
    assert!(view.edit.is_none(), "the commit ended the edit");
    let launches = batch.surviving_launches();
    let moved = launches
        .iter()
        .find_map(|effect| effect.get::<documents::MoveResourceEffect>())
        .expect("the commit launched the move");
    assert_eq!(moved.from, document(&["project", "README.md"]));
    assert_eq!(moved.to, document(&["project", "CHANGED.md"]));
}

#[test]
fn the_reveal_item_shows_the_file_in_the_file_manager() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![document(&["project", "README.md"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    let readme = document(&["project", "README.md"]);
    assert_eq!(
        menu_items(&readme, false, false).len(),
        2,
        "without the door, a file has Rename and Delete only"
    );

    let shown = Arc::new(Mutex::new(Vec::new()));
    store.put(documents::reveal::FileManager::new(
        Arc::new(|_store, location| {
            Some(std::path::PathBuf::from(format!(
                "/{}",
                location.path().join("/")
            )))
        }),
        Arc::new({
            let shown = shown.clone();
            move |path| shown.lock().unwrap().push(path)
        }),
    ));
    view.perform(
        &mut store,
        &ui,
        context_press(1),
        &mut imba::effect::Batch::new().effects(),
    );
    // A file's items with the door: Rename, Delete, then the reveal.
    view.perform(
        &mut store,
        &ui,
        menu_activate(1, 2),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(!menu_open(&view, 1), "the pick closed the menu");
    assert_eq!(
        *shown.lock().unwrap(),
        vec![std::path::PathBuf::from("/project/README.md")]
    );
}

#[test]
fn new_file_rides_a_placeholder_row_and_creates() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );

    view.perform(
        &mut store,
        &ui,
        context_press(0),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(menu_open(&view, 0));
    // A root directory's items: New File first, then Remove.
    view.perform(
        &mut store,
        &ui,
        menu_activate(0, 0),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(view.edit.is_some(), "the pick started the create");
    assert_eq!(view.row_count(), 2, "the placeholder row joined");

    view.edit.as_mut().expect("editing").input =
        seeded_input(&store, ::editor::test_document::test_ui(), "new.txt");
    let mut batch = imba::effect::Batch::new();
    view.perform(
        &mut store,
        &ui,
        TreeCommand::CommitEdit,
        &mut batch.effects(),
    );
    assert_eq!(view.row_count(), 1, "the placeholder left with the commit");
    let launches = batch.surviving_launches();
    let created = launches
        .iter()
        .find_map(|effect| effect.get::<documents::CreateDocumentEffect>())
        .expect("the commit launched the create");
    assert_eq!(created.location, document(&["project", "new.txt"]));
}

#[test]
fn new_folder_rides_a_placeholder_row_and_makes_the_directory() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );

    view.perform(
        &mut store,
        &ui,
        context_press(0),
        &mut imba::effect::Batch::new().effects(),
    );
    // A directory's items: New File, then New Folder.
    view.perform(
        &mut store,
        &ui,
        menu_activate(0, 1),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(view.edit.is_some(), "the pick started the create");
    assert_eq!(view.row_count(), 2, "the placeholder row joined");

    view.edit.as_mut().expect("editing").input =
        seeded_input(&store, ::editor::test_document::test_ui(), "sub");
    let mut batch = imba::effect::Batch::new();
    view.perform(
        &mut store,
        &ui,
        TreeCommand::CommitEdit,
        &mut batch.effects(),
    );
    assert_eq!(view.row_count(), 1, "the placeholder left with the commit");
    let launches = batch.surviving_launches();
    assert!(
        launches
            .iter()
            .all(|effect| effect.get::<documents::CreateDocumentEffect>().is_none()),
        "no file is written for a folder"
    );
    let made = launches
        .iter()
        .find_map(|effect| effect.get::<documents::CreateDirectoryEffect>())
        .expect("the commit launched the mkdir");
    assert_eq!(made.location, directory(&["project", "sub"]));
}

#[test]
fn an_empty_or_slashed_name_keeps_the_editor() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.start_create(
        directory(&["project"]),
        editor::location::ResourceType::document(),
        &store,
        ::editor::test_document::test_ui(),
    );
    for bad in ["", "  ", "a/b", ".."] {
        view.edit.as_mut().expect("editing").input =
            seeded_input(&store, ::editor::test_document::test_ui(), bad);
        let mut batch = imba::effect::Batch::new();
        view.perform(
            &mut store,
            &ui,
            TreeCommand::CommitEdit,
            &mut batch.effects(),
        );
        assert!(view.edit.is_some(), "{bad:?} does not commit");
        assert!(batch.surviving_launches().is_empty());
    }
}

#[test]
fn an_unfocused_paint_cancels_the_edit() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.start_create(
        directory(&["project"]),
        editor::location::ResourceType::document(),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 2);

    let commands = {
        let arena = imba::arena::Arena::default();
        let test_ui = ::editor::test_document::test_ui();
        let widget = imba::layout::Layout::layout(
            imba::View::display(&view, &arena, &store, test_ui),
            &arena,
            imba::constraints::Constraints::tight(gfx::Size::new(Pt(200.0), Pt(300.0))),
        );
        let widget = imba::Thunk::realize(widget, &arena, gfx::Rect::from_wh(Pt(200.0), Pt(300.0)));
        let mut surface = gfx_raster::raster_tuple((400, 600)).expect("a surface");
        imba::Widget::handle_event(
            &widget,
            &arena,
            &imba::event::Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: false,
            },
            gfx::Rect::from_wh(Pt(200.0), Pt(300.0)),
        )
        .into_commands()
    };
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, TreeCommand::CancelEdit)),
        "losing focus cancels"
    );
    for command in commands {
        view.perform(
            &mut store,
            &ui,
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    }
    assert!(view.edit.is_none());
    assert_eq!(view.row_count(), 1, "the placeholder left with the cancel");
}

#[test]
fn a_departed_folder_leaves_the_tree_on_paint() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(
        &mut store,
        &[directory(&["project"]), directory(&["other"])],
    );
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["other"]),
        Some(vec![document(&["other", "a.md"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 3);

    // The session drops `other` (the removal echo landed in the
    // mirror the injected closure reads).
    workspace
        .folders
        .lock()
        .unwrap()
        .retain(|held| !held.path().contains(&"other".to_owned()));

    let commands = {
        let arena = imba::arena::Arena::default();
        let test_ui = ::editor::test_document::test_ui();
        let widget = imba::layout::Layout::layout(
            imba::View::display(&view, &arena, &store, test_ui),
            &arena,
            imba::constraints::Constraints::tight(gfx::Size::new(Pt(200.0), Pt(300.0))),
        );
        let widget = imba::Thunk::realize(widget, &arena, gfx::Rect::from_wh(Pt(200.0), Pt(300.0)));
        let mut surface = gfx_raster::raster_tuple((400, 600)).expect("a surface");
        imba::Widget::handle_event(
            &widget,
            &arena,
            &imba::event::Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: true,
            },
            gfx::Rect::from_wh(Pt(200.0), Pt(300.0)),
        )
        .into_commands()
    };
    assert!(
        commands.iter().any(
            |command| matches!(command, TreeCommand::SyncRoots { stale, .. } if !stale.is_empty())
        ),
        "the gate flagged the departed root"
    );
    for command in commands {
        view.perform(
            &mut store,
            &ui,
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    }
    assert_eq!(view.row_count(), 1, "the root and its subtree left");
    assert!(view.tree.is_visible(&directory(&["project"])));
}

#[test]
fn dismissal_files_the_close() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(view.take_request().is_none());
    view.perform(
        &mut store,
        &ui,
        TreeCommand::Dismiss,
        &mut imba::effect::Batch::new().effects(),
    );
    let Some(ModalRequest::Close) = view.take_request() else {
        panic!("escape asks the app to close");
    };
}

#[test]
fn a_stale_listing_drops() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![directory(&["project", "src"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project", "src"]),
        Some(vec![
            directory(&["project", "src", "deep"]),
            document(&["project", "src", "lib.rs"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 4);

    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project", "src", "deep"]),
        Some(vec![document(&["project", "src", "deep", "a.md"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 1, "the stale landing changed nothing");
}

#[test]
fn expanded_folders_watch_and_events_relist() {
    let mut store = Store::new();
    documents::watch::Watching::install(&mut store);
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    let ui = ::editor::test_document::test_ui();

    // WATCH FIRST, THEN LIST: the watch landing is what lists, so
    // the first listing is born covered — no blind window between
    // a listing and its watch.
    let mut landing = imba::effect::Batch::new();
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Watched {
            parent: directory(&["project"]),
            subscription: Some(documents::watch::Subscription(9)),
        },
        &mut landing.effects(),
    );
    assert!(
        landing
            .surviving_launches()
            .iter()
            .any(|effect| effect.get::<documents::ListDirectoryEffect>().is_some()),
        "the watch landing lists the folder"
    );
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Listed {
            parent: directory(&["project"]),
            entries: Some(vec![
                directory(&["project", "src"]),
                document(&["project", "README.md"]),
            ]),
        },
        &mut imba::effect::Batch::new().effects(),
    );

    let mut batch = imba::effect::Batch::new();
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Changed(vec![documents::watch::Subscription(9)]),
        &mut batch.effects(),
    );
    let launches = batch.surviving_launches();
    assert!(
        launches
            .iter()
            .any(|effect| effect.get::<documents::ListDirectoryEffect>().is_some()),
        "a change re-lists the watched folder"
    );

    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Listed {
            parent: directory(&["project"]),
            entries: Some(vec![document(&["project", "README.md"])]),
        },
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.row_count(), 2, "the re-list replaced the children");

    let mut batch = imba::effect::Batch::new();
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut batch.effects(),
    );
    let launches = batch.surviving_launches();
    assert!(
        launches.iter().any(|effect| effect
            .get::<documents::watch::UnsubscribeEffect>()
            .is_some()),
        "the fold unsubscribes"
    );
    assert!(view.tree.watches.is_empty());
}

#[test]
fn cursor_walks_and_enter_opens() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.activate(
        0,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    // The commands the controller's key table emits, verbatim
    // (docs/ui/list-keyboard.md §3).
    use imba::list::{ActivateTrigger, ListOps};
    let mut drive = |view: &mut SessionTreeView, command| {
        view.perform(
            &mut store,
            &ui,
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    };
    let step = |view: &SessionTreeView, delta| {
        let index = view.tree.list.step_index(delta).expect("a stepped row");
        TreeCommand::Rows(view.tree.list.select_command(index))
    };
    let enter = |view: &SessionTreeView| {
        let index = view.tree.list.cursor_index().expect("a cursor row");
        TreeCommand::Rows(
            view.tree
                .list
                .activate_command(index, ActivateTrigger::Enter),
        )
    };
    let fold = |view: &SessionTreeView, expand| {
        let index = view.tree.list.cursor_index().expect("a cursor row");
        TreeCommand::Rows(hikit::list_keyboard::ListKeyCommand::Fold { index, expand })
    };

    let command = step(&view, 1);
    drive(&mut view, command);
    let command = step(&view, 1);
    drive(&mut view, command);
    assert_eq!(view.selected_name().as_deref(), Some("README.md"));
    let command = enter(&view);
    drive(&mut view, command);
    let Some(ModalRequest::OpenLocations(locations)) = view.take_request() else {
        panic!("Enter opens the selected document");
    };
    assert_eq!(locations, vec![document(&["project", "README.md"])]);

    let command = fold(&view, false);
    drive(&mut view, command);
    assert_eq!(view.selected_name().as_deref(), Some("project"));
    let command = fold(&view, false);
    drive(&mut view, command);
    assert_eq!(view.row_count(), 1, "the fold took the subtree");
}

#[test]
fn a_relist_keeps_expanded_subtrees() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace,
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    view.tree.splice_listing(
        directory(&["project", "src"]),
        Some(vec![document(&["project", "src", "lib.rs"])]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(view.row_count(), 4, "root, src/, lib.rs, README");
    view.tree
        .list
        .inner_mut()
        .select_only(document(&["project", "src", "lib.rs"]));

    let removed = view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
            document(&["project", "fresh.txt"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert!(removed.removed.is_empty(), "nothing left");
    assert_eq!(view.row_count(), 5, "the fresh file joined");
    assert!(
        view.tree.is_listed(&directory(&["project", "src"])),
        "src stayed expanded"
    );
    assert!(
        view.tree
            .is_visible(&document(&["project", "src", "lib.rs"])),
        "the subtree rows stand"
    );
    assert_eq!(
        view.tree.list.inner().cursor(),
        Some(&document(&["project", "src", "lib.rs"])),
        "selection rode the merge"
    );

    let generation = view.tree.list.inner().generation();
    let removed = view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
            document(&["project", "fresh.txt"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert!(removed.removed.is_empty());
    assert_eq!(
        view.tree.list.inner().generation(),
        generation,
        "an echo touches nothing"
    );

    let removed = view.tree.splice_listing(
        directory(&["project"]),
        Some(vec![
            document(&["project", "README.md"]),
            document(&["project", "fresh.txt"]),
        ]),
        &store,
        ::editor::test_document::test_ui(),
    );
    assert_eq!(removed.removed, vec![directory(&["project", "src"])]);
    assert_eq!(view.row_count(), 3, "root, README, fresh");
    assert!(!view
        .tree
        .is_visible(&document(&["project", "src", "lib.rs"])));
}

#[test]
fn a_theme_switch_re_resolves_the_selection_style() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace,
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    let dark = editor::env::Themes::of(&store)
        .part(::hikit::chrome::TreeChrome::KEY)
        .highlight
        .0;
    assert_eq!(
        view.tree
            .list
            .inner()
            .selection_style()
            .map(|style| style.fill),
        Some(dark),
        "born with the current theme's wash"
    );

    editor::env::Themes::set(&mut store, ::editor::theme::light());
    let light = editor::env::Themes::of(&store)
        .part(::hikit::chrome::TreeChrome::KEY)
        .highlight
        .0;
    assert_ne!(dark, light, "the themes disagree, or this test is vacuous");

    let commands = {
        let arena = imba::arena::Arena::default();
        let ui = ::editor::test_document::test_ui();
        let size = gfx::Size::new(Pt(400.0), Pt(600.0));
        let widget = imba::layout::Layout::layout(
            imba::View::display(&view, &arena, &store, &ui),
            &arena,
            imba::constraints::Constraints::tight(size),
        );
        let widget = imba::Thunk::realize(widget, &arena, gfx::Rect::from_wh(Pt(400.0), Pt(600.0)));
        imba::Widget::handle_event(
            &widget,
            &arena,
            &imba::event::Event::ThemeChanged,
            gfx::Rect::from_wh(Pt(400.0), Pt(600.0)),
        )
        .into_commands()
    };
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, TreeCommand::Retheme)),
        "the panel minted the retheme command"
    );
    for command in commands {
        view.perform(
            &mut store,
            ::editor::test_document::test_ui(),
            command,
            &mut imba::effect::Batch::new().effects(),
        );
    }
    assert_eq!(
        view.tree
            .list
            .inner()
            .selection_style()
            .map(|style| style.fill),
        Some(light),
        "the wash follows the switched theme"
    );
}

#[test]
fn a_standing_row_menu_owns_the_keys_and_escape_dismisses_it() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    view.perform(
        &mut store,
        &ui,
        context_press(0),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(menu_open(&view, 0));

    let escape = {
        let mut data = imba::View::focus_data(&view, &store, &ui);
        data.key(imba::event::Key::Escape, imba::event::Modifiers::default())
    };
    let Some(command) = escape.into_command() else {
        panic!("Escape reaches the standing menu");
    };
    view.perform(
        &mut store,
        &ui,
        command,
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(!menu_open(&view, 0), "Escape dismissed the row's menu");
}

#[test]
fn a_dead_watch_reopens_the_folder() {
    let mut store = Store::new();
    documents::watch::Watching::install(&mut store);
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace.clone(),
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    let ui = ::editor::test_document::test_ui();

    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Watched {
            parent: directory(&["project"]),
            subscription: Some(documents::watch::Subscription(9)),
        },
        &mut imba::effect::Batch::new().effects(),
    );
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::Listed {
            parent: directory(&["project"]),
            entries: Some(vec![document(&["project", "README.md"])]),
        },
        &mut imba::effect::Batch::new().effects(),
    );

    // The connection died under the watch: the tree forgets it and
    // RE-OPENS the folder through the same watch-first road — a
    // reconnect's refresh is an ordinary expand.
    let mut reopened = imba::effect::Batch::new();
    imba::View::perform(
        &mut view,
        &mut store,
        &ui,
        TreeCommand::WatchesDied(vec![documents::watch::Subscription(9)]),
        &mut reopened.effects(),
    );
    assert!(view.tree.watches.is_empty(), "the dead watch is forgotten");
    assert!(
        reopened
            .surviving_launches()
            .iter()
            .any(|effect| effect.get::<documents::watch::SubscribeEffect>().is_some()),
        "the refresh re-subscribes first"
    );
}

/// Lands a listing the way the view does: the rows, then the next
/// member of a chain. Answers the directory that the tree lists next.
fn land(
    view: &mut SessionTreeView,
    store: &mut Store,
    parent: ResourceLocation,
    entries: Vec<ResourceLocation>,
) -> Option<ResourceLocation> {
    let mut batch = imba::effect::Batch::new();
    view.perform(
        store,
        &UiCtx::dont_use_too_slow(),
        TreeCommand::Listed {
            parent,
            entries: Some(entries),
        },
        &mut batch.effects(),
    );
    batch
        .surviving_launches()
        .iter()
        .find_map(|effect| effect.get::<documents::ListDirectoryEffect>())
        .map(|effect| effect.location.clone())
}

fn label_at(view: &SessionTreeView, index: usize) -> String {
    view.tree
        .list
        .inner()
        .view_at(index)
        .expect("the row")
        .view
        .inner()
        .0
        .text()
        .to_owned()
}

/// A tree with the root listed: `project` holds `src` and a file.
fn compact_view(store: &mut Store) -> SessionTreeView {
    let workspace = workspace_with(store, &[directory(&["project"])]);
    let mut view = open_view(
        store,
        workspace,
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    land(
        &mut view,
        store,
        directory(&["project"]),
        vec![
            directory(&["project", "src"]),
            document(&["project", "README.md"]),
        ],
    );
    view
}

#[test]
fn a_directory_with_one_directory_shares_its_row() {
    let mut store = Store::new();
    let mut view = compact_view(&mut store);
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    let java = directory(&["project", "src", "main", "java"]);

    assert_eq!(
        land(&mut view, &mut store, src.clone(), vec![main.clone()]),
        Some(main.clone()),
        "the one directory of src is listed at once"
    );
    assert_eq!(label_at(&view, 1), "src/main");
    assert_eq!(view.row_count(), 3, "main has no row of its own");
    assert_eq!(
        land(&mut view, &mut store, main.clone(), vec![java.clone()]),
        Some(java.clone())
    );
    assert_eq!(label_at(&view, 1), "src/main/java");

    let app = document(&["project", "src", "main", "java", "App.java"]);
    let util = document(&["project", "src", "main", "java", "Util.java"]);
    assert_eq!(
        land(
            &mut view,
            &mut store,
            java.clone(),
            vec![app.clone(), util.clone()]
        ),
        None
    );
    assert_eq!(
        view.row_count(),
        5,
        "root, src/main/java, two files, README"
    );
    assert_eq!(view.tree.list.inner().key_at(1), Some(&src));
    assert_eq!(view.tree.list.inner().key_at(2), Some(&app));
    assert_eq!(
        view.tree.list.inner().depth_at(2),
        2,
        "one level under the row"
    );
    assert!(
        view.tree.is_visible(&main),
        "a member is visible in its row"
    );
    assert!(view.tree.is_visible(&java));
}

#[test]
fn a_session_folder_keeps_its_own_row() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let mut view = open_view(
        &mut store,
        workspace,
        None,
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(
        land(
            &mut view,
            &mut store,
            directory(&["project"]),
            vec![directory(&["project", "src"])]
        ),
        None
    );
    assert_eq!(label_at(&view, 0), "project");
    assert_eq!(view.row_count(), 2);
}

#[test]
fn plain_rows_give_each_directory_a_row() {
    let mut store = Store::new();
    let workspace = workspace_with(&mut store, &[directory(&["project"])]);
    let folders = workspace.folders.lock().unwrap().clone();
    let mut view = SessionTreeView::open(
        &mut store,
        ::editor::test_document::test_ui(),
        workspace.trees,
        &folders,
        Arc::new({
            let folders = folders.clone();
            move |_store: &Store| folders.clone()
        }),
        Arc::new(|_store: &mut Store, _target| {}),
        None,
        Rows::Plain,
        &mut imba::effect::Batch::new().effects(),
    );
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    land(
        &mut view,
        &mut store,
        directory(&["project"]),
        vec![src.clone()],
    );
    assert_eq!(
        land(&mut view, &mut store, src.clone(), vec![main.clone()]),
        None
    );
    assert_eq!(label_at(&view, 1), "src");
    assert_eq!(view.tree.list.inner().key_at(2), Some(&main));
}

#[test]
fn a_second_entry_ends_the_chain() {
    let mut store = Store::new();
    let mut view = compact_view(&mut store);
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    let java = directory(&["project", "src", "main", "java"]);
    land(&mut view, &mut store, src.clone(), vec![main.clone()]);
    land(&mut view, &mut store, main.clone(), vec![java.clone()]);
    land(
        &mut view,
        &mut store,
        java.clone(),
        vec![document(&["project", "src", "main", "java", "App.java"])],
    );
    assert_eq!(label_at(&view, 1), "src/main/java");

    // A file joins `src`: the row is `src` again, and `main` is a
    // plain row under it.
    let notes = document(&["project", "src", "notes.md"]);
    assert_eq!(
        land(
            &mut view,
            &mut store,
            src.clone(),
            vec![main.clone(), notes.clone()]
        ),
        None
    );
    assert_eq!(label_at(&view, 1), "src");
    assert_eq!(view.tree.list.inner().key_at(2), Some(&main));
    assert_eq!(label_at(&view, 2), "main");
    assert_eq!(view.tree.list.inner().key_at(3), Some(&notes));
    assert_eq!(view.row_count(), 5, "root, src, main, notes, README");
    assert!(
        !view.tree.is_visible(&java),
        "the old tail left with its rows"
    );
}

#[test]
fn a_collapsed_compact_row_opens_from_its_head() {
    let mut store = Store::new();
    let mut view = compact_view(&mut store);
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    let app = document(&["project", "src", "main", "App.java"]);
    let util = document(&["project", "src", "main", "Util.java"]);
    land(&mut view, &mut store, src.clone(), vec![main.clone()]);
    land(
        &mut view,
        &mut store,
        main.clone(),
        vec![app.clone(), util.clone()],
    );
    assert_eq!(view.row_count(), 5);

    // Collapse: the row keeps its label.
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.row_count(), 3);
    assert_eq!(label_at(&view, 1), "src/main");

    // Expand: the head is listed first, then the walk reaches the tail.
    let mut batch = imba::effect::Batch::new();
    view.activate(
        1,
        &store,
        ::editor::test_document::test_ui(),
        &mut batch.effects(),
    );
    let asked = batch.surviving_launches();
    assert_eq!(
        asked
            .iter()
            .find_map(|effect| effect.get::<documents::ListDirectoryEffect>())
            .map(|effect| effect.location.clone()),
        Some(src.clone())
    );
    assert_eq!(
        land(&mut view, &mut store, src.clone(), vec![main.clone()]),
        Some(main.clone()),
        "the chain stands, so the walk lists the next member"
    );
    land(
        &mut view,
        &mut store,
        main.clone(),
        vec![app.clone(), util.clone()],
    );
    assert_eq!(view.row_count(), 5);
}

#[test]
fn a_context_press_on_a_part_menus_that_directory() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let mut view = compact_view(&mut store);
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    land(&mut view, &mut store, src.clone(), vec![main.clone()]);
    land(
        &mut view,
        &mut store,
        main.clone(),
        vec![
            document(&["project", "src", "main", "App.java"]),
            document(&["project", "src", "main", "Util.java"]),
        ],
    );

    let part_press = |part: u16| {
        TreeCommand::Rows(hikit::list_keyboard::ListKeyCommand::Inner(
            imba::list::ListCommand::Focus(
                1,
                Some(Box::new(imba::list::ListCommand::Child(
                    1,
                    imba::with_overlay::WithOverlayCommand::Host(
                        hikit::tree_item::TreeItemCommand::Inner(
                            hikit::tree_item::TreeLabelCommand::ContextPart(part),
                        ),
                    ),
                ))),
            ),
        ))
    };
    view.perform(
        &mut store,
        &ui,
        part_press(0),
        &mut imba::effect::Batch::new().effects(),
    );
    assert!(menu_open(&view, 1));
    assert_eq!(
        view.menu_target,
        Some(src.clone()),
        "the press was on `src`"
    );

    // A directory's items: New File, New Folder, Rename, Delete.
    let mut batch = imba::effect::Batch::new();
    view.perform(&mut store, &ui, menu_activate(1, 3), &mut batch.effects());
    let launches = batch.surviving_launches();
    let deleted = launches
        .iter()
        .find_map(|effect| effect.get::<documents::DeleteResourceEffect>())
        .expect("the pick launched the delete");
    assert_eq!(deleted.location, src);

    // A press off the parts is for the tail.
    view.perform(
        &mut store,
        &ui,
        context_press(1),
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(view.menu_target, Some(main));
}

#[test]
fn a_rename_of_a_member_moves_that_directory_and_the_chain_follows() {
    let mut store = Store::new();
    let ui = UiCtx::dont_use_too_slow();
    let mut view = compact_view(&mut store);
    let src = directory(&["project", "src"]);
    let main = directory(&["project", "src", "main"]);
    let java = directory(&["project", "src", "main", "java"]);
    land(&mut view, &mut store, src.clone(), vec![main.clone()]);
    land(&mut view, &mut store, main.clone(), vec![java.clone()]);
    land(
        &mut view,
        &mut store,
        java.clone(),
        vec![
            document(&["project", "src", "main", "java", "App.java"]),
            document(&["project", "src", "main", "java", "Util.java"]),
        ],
    );

    view.start_rename(&main, &store, ::editor::test_document::test_ui());
    view.edit.as_mut().expect("editing").input =
        seeded_input(&store, ::editor::test_document::test_ui(), "core");
    let mut batch = imba::effect::Batch::new();
    view.perform(
        &mut store,
        &ui,
        TreeCommand::CommitEdit,
        &mut batch.effects(),
    );
    let core = directory(&["project", "src", "core"]);
    let launches = batch.surviving_launches();
    let moved = launches
        .iter()
        .find_map(|effect| effect.get::<documents::MoveResourceEffect>())
        .expect("the commit launched the move");
    assert_eq!((&moved.from, &moved.to), (&main, &core));

    // The move landed: `src` is listed again and holds `core`.
    view.perform(
        &mut store,
        &ui,
        TreeCommand::Mutated {
            parent: src.clone(),
            select: Some(core.clone()),
            ok: true,
        },
        &mut imba::effect::Batch::new().effects(),
    );
    assert_eq!(
        land(&mut view, &mut store, src.clone(), vec![core.clone()]),
        Some(core.clone()),
        "the row takes the new directory into its chain and lists it"
    );
    assert_eq!(label_at(&view, 1), "src/core");
    assert!(!view.tree.is_visible(&main));
    assert_eq!(
        view.tree.list.inner().cursor(),
        Some(&src),
        "the cursor stands on the row of the new directory"
    );
}
