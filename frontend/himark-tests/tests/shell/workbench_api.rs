//! The workbench as data (docs/scripting-api.md, "Workbench
//! surface"): the snapshot's nodes and their JSON, the evidence two
//! snapshots compare by, the three operations and the place codecs.

use super::plain_document;
use gfx::Pt;
use workbench_shell::app::WorkbenchShell as _;
use workbench_shell::test_support::TestSupport as _;

use std::sync::{Arc, Mutex};

use himark::app::{AppCommand, AppFonts, Himark};
use himark::opening::OpenedDocument;
use serde_json::{json, Value};
use workbench::window::WindowId;
use workbench_shell::api::Operation;

fn located(name: &str) -> editor::location::ResourceLocation {
    editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        vec!["project".to_owned(), name.to_owned()],
    )
}

fn app() -> (Himark, WindowId) {
    let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
    let window = app.add_window();
    let mut surface = gfx_raster::raster_tuple((800, 600)).expect("surface");
    app.draw_window(window, &surface.canvas(), gfx::Density(2.0));
    (app, window)
}

fn land(app: &mut Himark, window: WindowId, name: &str, text: &str) {
    assert!(app.perform_batch(vec![workbench_shell::shell::opened(
        window,
        OpenedDocument {
            documents: app.sole_documents(),
            name: name.to_owned(),
            document: plain_document(text),
            location: Some(located(name)),
            primary: true,
            target: None,
            focus: false,
        },
    )]));
}

type Answer = Arc<Mutex<Option<Result<Value, String>>>>;

/// The operation the way a script's call reaches it: inside a once
/// command on the verb lane.
struct Perform {
    operation: Operation,
    answer: Answer,
}

impl imba::command::DynamicOnceCommand for Perform {
    fn perform(
        self: Box<Self>,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let answer = self.answer;
        workbench_shell::api::perform(
            store,
            ui,
            self.operation,
            Box::new(move |result| {
                let previous = answer.lock().unwrap().replace(result);
                assert!(previous.is_none(), "done is called once");
            }),
            fx,
        );
    }
}

fn ask(app: &mut Himark, operation: Value) -> Answer {
    let answer = Answer::default();
    app.perform_batch(vec![AppCommand::Verb(imba::command::Verb::once(Perform {
        operation: serde_json::from_value(operation).expect("an operation"),
        answer: answer.clone(),
    }))]);
    answer
}

fn answered(app: &mut Himark, operation: Value) -> Result<Value, String> {
    let answer = ask(app, operation).lock().unwrap().take();
    answer.expect("an operation on a named window answers in its batch")
}

fn read(app: &Himark, focused: Option<WindowId>) -> Value {
    let snapshot = capture(app);
    match focused {
        Some(window) => snapshot.focused(window),
        None => snapshot,
    }
    .json()
}

fn capture(app: &Himark) -> workbench_shell::api::Snapshot {
    workbench_shell::api::capture(app.store(), &app.ui_ctx())
}

/// One frame: the clock, then the paint.
fn frame(app: &mut Himark, window: WindowId, tick: u32) {
    let _ = app.animation_tick(f64::from(tick) * 16.0);
    let mut surface = gfx_raster::raster_tuple((800, 600)).expect("surface");
    app.draw_window(window, &surface.canvas(), gfx::Density(2.0));
}

/// Frames until nothing a reader can tell moves any more: what a
/// landing leaves in flight (viewport, layout) has settled.
fn settled(app: &mut Himark, window: WindowId) -> workbench_shell::api::Snapshot {
    (0..8).for_each(|tick| frame(app, window, tick));
    capture(app)
}

fn pane_count(app: &Himark) -> usize {
    let mut count = 0;
    app.workbench().root.for_each_pane(&mut |_| count += 1);
    count
}

#[test]
fn the_snapshot_reads_a_window_a_split_and_a_document() {
    let (mut app, window) = app();
    land(&mut app, window, "a.md", "alpha");
    assert!(workbench_shell::app_ext::AppExt::perform_registered(
        &mut app,
        window,
        "workbench.split-pane"
    ));
    let state = read(&app, Some(window));

    // Ids are minted by process-wide counters: read them back, pin
    // everything else.
    let panes = &state["windows"][0]["panes"];
    let (first, second) = (&panes["first"]["id"], &panes["second"]["id"]);
    assert!(first.is_u64() && second.is_u64() && first != second);
    let document = app.focused_editor_id().0.raw();
    let scratch = &state["documents"][0]["id"];
    assert!(scratch.is_u64());
    let place = json!({
        "kind": "document",
        "location": "file:///project/a.md",
        "line": 1,
        "column": 1,
    });
    assert_eq!(
        state,
        json!({
            "focusedWindow": window.raw(),
            "windows": [{
                "id": window.raw(),
                "size": [400.0, 300.0],
                "session": { "host": "Local", "uri": "hihost-fs:/local" },
                "focus": "content",
                "focusedPane": first,
                "panes": {
                    "split": "row",
                    "ratio": 0.5,
                    "first": {
                        "id": first, "title": "a.md", "place": place, "back": 0, "forward": 0,
                    },
                    "second": {
                        "id": second, "title": "a.md", "place": place, "back": 0, "forward": 0,
                    },
                },
            }],
            "documents": [
                { "id": scratch, "location": "scratch:/scratch", "revision": 0, "dirty": false },
                { "id": document, "location": "file:///project/a.md", "revision": 0, "dirty": false },
            ],
        })
    );
    assert_eq!(read(&app, None).get("focusedWindow"), None);
}

#[test]
fn two_snapshots_are_the_same_until_a_reader_could_tell() {
    let (mut app, window) = app();
    land(&mut app, window, "a.md", &"line\n".repeat(400));
    let split = |app: &mut Himark| {
        assert!(workbench_shell::app_ext::AppExt::perform_registered(
            app,
            window,
            "workbench.split-pane"
        ));
    };
    split(&mut app);

    // Frames, a scroll and a pointer move change nothing a reader sees.
    let before = settled(&mut app, window);
    (8..16).for_each(|tick| frame(&mut app, window, tick));
    assert!(before.same(&capture(&app)), "paints and clock ticks");
    let _ = workbench_shell::test_driver::scroll_at(&mut app, Pt(100.0), Pt(150.0), Pt(100.0));
    let _ = workbench_shell::test_driver::mouse_move(&mut app, Pt(105.0), Pt(155.0));
    (16..24).for_each(|tick| frame(&mut app, window, tick));
    assert!(app.focused_pane_scroll_y() > Pt(0.0), "the pane did scroll");
    let after = capture(&app);
    assert!(before.same(&after), "a scroll and a pointer move");
    assert_eq!(before.json(), after.json());
    assert!(
        !capture(&app).focused(window).same(&after),
        "the window the reader acts in is read too"
    );

    // Every step below is one a reader can tell: the two snapshots
    // around it differ by evidence and by content.
    let step = |app: &mut Himark, name: &str, act: &mut dyn FnMut(&mut Himark)| {
        let before = settled(app, window);
        act(app);
        let after = capture(app);
        assert!(!before.same(&after), "{name}");
        assert_ne!(before.json(), after.json(), "{name}");
    };
    step(&mut app, "a split", &mut |app| split(app));
    step(&mut app, "a document opens", &mut |app| {
        land(app, window, "b.md", "gamma\n")
    });
    step(&mut app, "an edit to an open document", &mut |app| {
        assert!(workbench_shell::test_driver::type_text(app, "x"));
    });
    step(&mut app, "focus moves to another pane", &mut |app| {
        let focused = |app: &Himark| capture(app).json()["windows"][0]["focusedPane"].clone();
        let was = focused(app);
        let _ =
            workbench_shell::test_driver::click(app, Pt(350.0), Pt(150.0), Pt(400.0), Pt(300.0));
        assert_ne!(focused(app), was, "the click landed in another pane");
    });

    let before = settled(&mut app, window);
    let second = app.add_window();
    let after = capture(&app);
    assert!(!before.same(&after), "a window is added");
    assert_eq!(after.json()["windows"][1]["id"], json!(second.raw()));
}

#[test]
fn a_reader_asks_for_one_document_of_many() {
    use hisnapshot::Value as Read;
    let (mut app, _window) = app();
    let names: Vec<String> = (0..120).map(|index| format!("d{index}.md")).collect();
    // Registered, not shown: a pane keeps one document open, and
    // the collection lets go of a clean one no editor shows.
    let collection = app.sole_documents();
    app.with_store(|store| {
        names.iter().for_each(|name| {
            documents::OpenDocuments::register(
                store,
                collection,
                plain_document(name),
                Some(located(name)),
                name.clone(),
                0,
            );
        })
    });

    let snapshot = capture(&app);
    let Read::Node(root) = snapshot.value() else {
        panic!("the root is a record");
    };
    assert_eq!(root.keys(), vec!["windows", "documents"]);
    let Some(Read::Node(documents)) = root.get("documents") else {
        panic!("documents is a list");
    };
    // The scratch document the window opened with, then the landed.
    assert_eq!(documents.len(), Some(names.len() + 1));
    let Some(Read::Json(one)) = documents.at(58) else {
        panic!("a document is a small record");
    };
    assert_eq!(one["location"], json!("file:///project/d57.md"));
    assert_eq!(one["revision"], json!(0));
    assert_eq!(one["dirty"], json!(false));
    assert!(documents.at(names.len() + 1).is_none());

    // The walk a reader does when it asks for everything agrees.
    let whole = snapshot.json();
    assert_eq!(whole["documents"][58], one);
    assert_eq!(
        whole["documents"].as_array().map(Vec::len),
        Some(names.len() + 1)
    );

    // A window is read a field at a time.
    let Some(Read::Node(windows)) = root.get("windows") else {
        panic!("windows is a list");
    };
    assert_eq!(windows.len(), Some(1));
    let Some(Read::Node(first)) = windows.at(0) else {
        panic!("a window is a record");
    };
    assert_eq!(
        first.keys(),
        vec!["id", "size", "session", "focus", "focusedPane", "panes"]
    );
    assert!(matches!(first.get("focus"), Some(Read::Json(focus)) if focus == json!("content")));
    assert!(first.get("chat").is_none() && first.get("nothing").is_none());
}

#[test]
fn commands_lists_the_palette_and_run_performs_one() {
    let (mut app, window) = app();
    let commands = answered(
        &mut app,
        json!({ "op": "commands", "window": window.raw() }),
    )
    .expect("the palette's commands");
    assert!(
        commands
            .as_array()
            .expect("a list")
            .contains(&json!({ "id": "workbench.split-pane", "name": "Split Pane" })),
        "{commands}"
    );

    assert_eq!(pane_count(&app), 1);
    let run = json!({ "op": "run", "command": "workbench.split-pane", "window": window.raw() });
    assert_eq!(answered(&mut app, run), Ok(json!(true)));
    assert_eq!(pane_count(&app), 2, "the command split the pane");
    assert!(read(&app, None)["windows"][0]["panes"]["split"].is_string());

    let unknown = json!({ "op": "run", "command": "no.such-command", "window": window.raw() });
    assert_eq!(answered(&mut app, unknown), Ok(json!(false)));
    assert_eq!(pane_count(&app), 2);

    let nowhere = json!({ "op": "commands", "window": 99 });
    assert_eq!(answered(&mut app, nowhere), Err("no window 99".to_owned()));
}

#[test]
fn an_operation_without_a_window_takes_the_one_a_command_binds() {
    let (mut app, window) = app();
    let answer = ask(
        &mut app,
        json!({ "op": "run", "command": "workbench.split-pane" }),
    );
    assert!(
        answer.lock().unwrap().is_none(),
        "it waits for a command with a window bound"
    );
    // Any window command drains the app requests with its bindings.
    assert!(workbench_shell::app_ext::AppExt::perform_registered(
        &mut app,
        window,
        "theme.toggle"
    ));
    assert_eq!(answer.lock().unwrap().take(), Some(Ok(json!(true))));
    assert_eq!(pane_count(&app), 2);
}

#[test]
fn open_shows_the_document() {
    let (mut app, window) = app();
    land(&mut app, window, "a.md", "alpha");
    // The second pane keeps a.md open while b.md takes the focused one.
    assert!(workbench_shell::app_ext::AppExt::perform_registered(
        &mut app,
        window,
        "workbench.split-pane"
    ));
    land(&mut app, window, "b.md", "beta");
    assert_eq!(app.focused_document_text().as_deref(), Some("beta"));

    let open = |location: &str| {
        json!({
            "op": "open",
            "place": { "kind": "document", "location": location },
            "window": window.raw(),
        })
    };
    assert_eq!(
        answered(&mut app, open("file:///project/a.md")),
        Ok(json!(true))
    );
    assert_eq!(app.focused_document_text().as_deref(), Some("alpha"));
    assert_eq!(
        read(&app, None)["windows"][0]["panes"]["first"]["place"]["location"],
        json!("file:///project/a.md")
    );

    let unknown = json!({ "op": "open", "place": { "kind": "nowhere" }, "window": window.raw() });
    assert_eq!(
        answered(&mut app, unknown),
        Err("unknown place kind: nowhere".to_owned())
    );
    // A place no arm of the workbench shell takes is declined.
    let declined = json!({ "op": "open", "place": { "kind": "changes" }, "window": window.raw() });
    assert_eq!(answered(&mut app, declined), Ok(json!(false)));
}

struct InertTerminal;

impl terminals::TerminalBackend for InertTerminal {
    fn write(&self, _bytes: &[u8]) {}
    fn resize(&self, _cols: u16, _rows: u16, _px_width: f32, _px_height: f32) {}
    fn hangup(&self) {}
}

#[test]
fn every_place_codec_round_trips() {
    use workbench_shell::place_codecs::PlaceCodecs;
    let (mut app, _window) = app();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("test"),
        vec!["project".to_owned()],
    );
    let (home, terminal) = app.with_store(|store| {
        let home = workbench_shell::test_support::seed_session_folders(store, &[folder]);
        let state = ahp_session::session::state::Hosts::ensure_state(store, &home);
        let terminal = terminals::TerminalId::mint();
        terminals::Terminals::put(
            store,
            state.terminals(),
            terminal,
            terminals::Session::new(Box::new(InertTerminal)),
        );
        (home, terminal)
    });
    let store = app.store();
    let session = json!({
        "host": hiahp::api::host_key(store, home.host).expect("the seeded host"),
        "uri": home.session.as_str(),
    });
    let of_session = |kind: &str| json!({ "kind": kind, "session": session });
    let (a, b) = ("file:///project/a.md", "file:///project/b.md");
    let places = [
        json!({ "kind": "document", "location": a }),
        json!({ "kind": "document", "location": a, "line": 3, "column": 5 }),
        json!({ "kind": "document", "location": "scratch:/scratch" }),
        json!({ "kind": "diff", "old": a, "new": b }),
        json!({ "kind": "locations", "locations": [a, b] }),
        of_session("chat"),
        json!({ "kind": "chat", "session": session, "chat": "ahp-chat:/1" }),
        json!({ "kind": "sessions" }),
        of_session("changes"),
        of_session("changes-canvas"),
        json!({ "kind": "changes-canvas", "session": session, "folder": "file:///project" }),
        json!({
            "kind": "changes-canvas",
            "session": session,
            "folder": "file:///project",
            "commit": "abc123",
        }),
        of_session("history"),
        of_session("comments"),
        of_session("files"),
        of_session("search"),
        json!({ "kind": "terminal", "terminal": terminal.raw() }),
    ];
    for place in places {
        let decoded = PlaceCodecs::decode(store, &home, &place)
            .unwrap_or_else(|error| panic!("{place}: {error}"));
        assert_eq!(PlaceCodecs::encode(store, &home, &decoded), Some(place));
    }

    // What `open` may leave out: the session is the window's, a path
    // stands in the session's first folder, the terminal is the newest.
    let filled = |place: Value| {
        let decoded = PlaceCodecs::decode(store, &home, &place).expect("a place");
        PlaceCodecs::encode(store, &home, &decoded).expect("its json")
    };
    assert_eq!(filled(json!({ "kind": "files" })), of_session("files"));
    assert_eq!(
        filled(json!({ "kind": "document", "location": "src/main.rs", "line": 2 })),
        json!({
            "kind": "document",
            "location": "file:///project/src/main.rs",
            "line": 2,
            "column": 1,
        })
    );
    assert_eq!(
        filled(json!({ "kind": "terminal" })),
        json!({ "kind": "terminal", "terminal": terminal.raw() })
    );
}
