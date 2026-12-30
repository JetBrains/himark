// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! A markdown fence whose info string reads `js himark:<name>` is a
//! runnable script (docs/scripting-api.md): a header with a run
//! button above it, the run record under it.

use super::*;
use editor::enrich::Enricher as _;
use gfx::Pt;
use hiscript::fence::{
    HeaderCommand, RecordCommand, ScriptFenceEnricher, ScriptHeader, ScriptRecordView,
};
use hiscript::plugin::{RunScriptEffect, ScriptRuns};
use imba::command::Verb;
use imba::constraints::Constraints;
use imba::event::{Event, Modifiers, MouseButton};
use imba::Widget as _;
use std::sync::Arc;

const WIDTH: Pt = Pt(300.0);

const SOURCE: &str = "export default async (himark) => {\n  himark.log(\"one\");\n};\n";

fn script_markdown(info: &str) -> String {
    format!("```{info}\n{SOURCE}```\n\nafter\n")
}

fn languages() -> Arc<editor::reparse::SyntaxLanguages> {
    Arc::new(himarkdown::markdown_languages(
        editor::reparse::SyntaxLanguages::new(),
    ))
}

fn enrichers() -> editor::enrich::Enrichers {
    let mut enrichers = editor::enrich::Enrichers::new();
    enrichers.register(Arc::new(himarkdown::fence_embed::FenceEmbedEnricher));
    enrichers.register(Arc::new(ScriptFenceEnricher));
    enrichers
}

/// A markdown document enriched the way a chat cell's is
/// (`ahp_chat::open::document_for`), in a pane.
fn script_pane(markdown: &str) -> TestPane {
    let ui = ::editor::test_document::test_ui();
    let theme = ::editor::theme::embedded();
    let mut store = Store::new();
    store.put(::editor::env::Parsers(languages()));
    let mut document = himarkdown::document_from_markdown(markdown, &store, ui, &theme);
    document.enrich_now(&enrichers(), &store, ui, &theme);
    TestPane::new(document, WIDTH)
}

/// Every inlay the pane's editor shows, as (key, mode, inlay).
fn inlays(pane: &TestPane) -> Vec<(editor::markup::InlayKey, InlayMode, Inlay)> {
    let document = pane.document();
    let extras = document.extras_keyed(pane.view.editor());
    let byte_count = document.text().byte_count() as u32;
    editor::markup::OverlaidMarkup::new(document.markup(), &extras)
        .all_inlays_in(0..byte_count)
        .into_iter()
        .map(|interval| (interval.key, interval.inlay.mode(), interval.inlay.clone()))
        .collect()
}

fn record(pane: &TestPane) -> Option<ScriptRecordView> {
    inlays(pane)
        .iter()
        .find_map(|(_, _, inlay)| inlay.view_as::<ScriptRecordView>().cloned())
}

fn record_lines(pane: &TestPane) -> Vec<String> {
    record(pane)
        .expect("the record inlay")
        .lines()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Lay the pane out, realize it and hand one event to the frame.
fn dispatch(pane: &TestPane, event: &Event<'_>) -> Vec<EditorCommand> {
    let arena = imba::arena::Arena::default();
    let ui = ::editor::test_document::test_ui();
    let view = pane.gathered();
    let viewport = gfx::Rect::from_wh(WIDTH, Pt(450.0));
    let thunk = imba::layout::Layout::layout(
        View::display(&view, &arena, &pane.store, &ui),
        &arena,
        Constraints {
            min: gfx::Size::default(),
            max: gfx::Size::new(WIDTH, Pt::MAX),
        },
    );
    let widget = imba::Thunk::realize(thunk, &arena, viewport);
    let commands = widget.handle_event(&arena, event, viewport).into_commands();
    commands
}

fn paint(pane: &TestPane) -> Vec<EditorCommand> {
    let mut surface = gfx_raster::raster_tuple((600, 900)).expect("a surface");
    dispatch(
        pane,
        &Event::Paint {
            canvas: &surface.canvas(),
            grid: gfx::Grid {
                density: gfx::Density(2.0),
                origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
            },
            focused: true,
        },
    )
}

/// Paint, and perform what the paint answered — one frame of the app.
fn draw(pane: &mut TestPane) -> Vec<EditorCommand> {
    let commands = paint(pane);
    for command in commands.clone() {
        pane.perform(command);
    }
    commands
}

fn refreshes(commands: &[EditorCommand]) -> usize {
    commands
        .iter()
        .filter(|command| {
            matches!(command, EditorCommand::Inlay { command, .. }
                if command.downcast_ref::<RecordCommand>().is_some())
        })
        .count()
}

/// Press the header's button: the press that an inlay answers, found
/// scanning the header's row from the right edge.
fn press_button(pane: &mut TestPane) -> HeaderCommand {
    let pressed = (1..(WIDTH / Pt(4.0)) as u32)
        .map(|step| gfx::Point::new(WIDTH - Pt(4.0) * step as f32, Pt(12.0)))
        .find_map(|point| {
            dispatch(
                pane,
                &Event::MouseDown {
                    point,
                    button: MouseButton::Left,
                    mods: Modifiers::default(),
                    count: 1,
                },
            )
            .into_iter()
            .find(|command| matches!(command, EditorCommand::Inlay { .. }))
        })
        .expect("a press on the header's button");
    let EditorCommand::Inlay { command, .. } = &pressed else {
        unreachable!("filtered above");
    };
    let header = command
        .downcast_ref::<HeaderCommand>()
        .expect("the header's command")
        .clone();
    pane.perform(pressed);
    header
}

type Run = imba::effect::AnyEffect<himark::app::AppCommand>;

/// Perform what the header pushed, as the shell does at the end of a
/// window's command: the `AppRequests` (a launch) with the window's
/// bindings, the `Requests` (a stop) as plain verbs. Hands back the
/// names of the performed commands and the run effects they launched.
fn drain_requests(pane: &mut TestPane) -> (Vec<String>, Vec<Run>) {
    let ui = ::editor::test_document::test_ui();
    let launches = himark::commands::AppRequests::drain(&mut pane.store);
    let stops = imba::command::Requests::drain(&mut pane.store);
    let names = launches
        .iter()
        .map(|request| request.name())
        .chain(stops.iter().map(|request| request.name()))
        .collect();
    let mut batch = imba::effect::Batch::<himark::app::AppCommand>::new();
    for request in launches {
        request.perform(
            &mut pane.store,
            ui,
            &imba::focus::Bindings::new(),
            &mut batch.effects(),
        );
    }
    for request in stops {
        batch.effects().scope(himark::app::AppCommand::Verb, |fx| {
            request.perform(&mut pane.store, ui, fx)
        });
    }
    (names, batch.surviving_launches())
}

/// Land a run with a given outcome: the test plays the worker.
fn land(pane: &mut TestPane, effect: Run, outcome: hiscript::run::ScriptOutcome) {
    let ui = ::editor::test_document::test_ui();
    let (_, lift) = effect.into_payload().split();
    let landing = hiscript::plugin::RunResult::from(outcome);
    let Some(himark::app::AppCommand::Verb(landed)) = lift(Box::new(landing)) else {
        panic!("a run lands as a verb");
    };
    let mut batch = imba::effect::Batch::<Verb>::new();
    landed.run(&mut pane.store, ui, &mut batch.effects());
}

fn height(pane: &TestPane) -> Pt {
    pane.gathered().content_height()
}

#[test]
fn a_script_fence_gets_the_header_and_the_record_and_a_plain_fence_neither() {
    let pane = script_pane(&script_markdown("js himark:demo"));
    let found = inlays(&pane);
    assert_eq!(
        found.len(),
        2,
        "the header and the record, and no file embed"
    );
    let above = found
        .iter()
        .find(|(_, mode, _)| *mode == InlayMode::Above)
        .and_then(|(_, _, inlay)| inlay.view_as::<ScriptHeader>())
        .expect("the header stands above the fence");
    assert_eq!(above.name(), "demo");
    let under = found
        .iter()
        .find(|(_, mode, _)| *mode == InlayMode::Under)
        .and_then(|(_, _, inlay)| inlay.view_as::<ScriptRecordView>())
        .expect("the record stands under the fence");
    assert_eq!(under.name(), "demo");
    assert!(under.lines().is_empty(), "no run, no record");

    let plain = script_pane(&script_markdown("js"));
    assert!(inlays(&plain).is_empty(), "a plain fence is a code block");

    let open = script_pane(&format!("```js himark:demo\n{SOURCE}"));
    assert!(
        inlays(&open).is_empty(),
        "a fence that is not closed is not a script yet"
    );
}

#[test]
fn a_script_fence_keeps_the_language_of_its_first_word() {
    let pane = script_pane(&script_markdown("js himark:demo"));
    let document = pane.document();
    let byte_count = document.text().byte_count() as u32;
    let languages: Vec<String> = document
        .markup()
        .syntax_in(0..byte_count)
        .into_iter()
        .filter_map(|(key, _)| document.markup().syntax(key))
        .map(|syntax| syntax.language.clone())
        .collect();
    assert_eq!(languages, ["js"], "the body parses as the first word names");
}

#[test]
fn the_header_launches_the_fences_source_under_its_name() {
    let mut pane = script_pane(&script_markdown("js himark:demo"));
    draw(&mut pane);

    assert!(matches!(press_button(&mut pane), HeaderCommand::Run));
    assert!(
        pane.store
            .get::<himark::commands::AppRequests>()
            .is_some_and(|requests| !requests.is_empty()),
        "the launch waits in AppRequests, for the window's bindings"
    );
    assert!(
        imba::command::Requests::drain(&mut pane.store).is_empty(),
        "and not in the windowless Requests"
    );
    let (names, mut launched) = drain_requests(&mut pane);
    assert_eq!(names, ["Run demo"]);
    assert_eq!(launched.len(), 1, "one run");
    let (payload, _) = launched.pop().expect("the run").into_payload().split();
    let run = payload
        .downcast::<RunScriptEffect>()
        .expect("the run effect");
    assert_eq!(run.script.name, "demo");
    assert_eq!(run.script.source, SOURCE);
    assert_eq!(
        run.script.base, None,
        "a document without a location gives no base, and no window was bound to give one"
    );

    // The button follows `ScriptRuns`: a live run turns it to Stop.
    assert!(ScriptRuns::of(&pane.store, "demo").is_some_and(|record| record.running));
    assert!(matches!(press_button(&mut pane), HeaderCommand::Stop));
    let (names, launched) = drain_requests(&mut pane);
    assert_eq!(names, ["Stop demo"]);
    assert!(launched.is_empty());
    assert!(ScriptRuns::of(&pane.store, "demo").is_some_and(|record| !record.running));
    assert!(matches!(press_button(&mut pane), HeaderCommand::Run));
}

/// The answer of a derive that awaits nothing.
fn poll<T>(mut future: std::pin::Pin<Box<dyn std::future::Future<Output = T> + '_>>) -> T {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    fn raw() -> RawWaker {
        const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| raw(), |_| {}, |_| {}, |_| {});
        RawWaker::new(std::ptr::null(), &VTABLE)
    }
    let waker = unsafe { Waker::from_raw(raw()) };
    match future.as_mut().poll(&mut Context::from_waker(&waker)) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the derive awaits nothing"),
    }
}

#[test]
fn a_located_documents_script_runs_against_its_location() {
    let ui = ::editor::test_document::test_ui();
    let theme = ::editor::theme::embedded();
    let mut store = Store::new();
    store.put(::editor::env::Parsers(languages()));
    let markdown = script_markdown("js himark:demo");
    let document = himarkdown::document_from_markdown(&markdown, &store, ui, &theme);
    let base = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        vec!["repo".to_owned(), "notes".to_owned(), "page.md".to_owned()],
    );
    let input = editor::enrich::EnrichInput {
        text: document.text().clone(),
        syntax: document.syntax().expect("markdown parses").clone(),
        revision: 0,
        changed: vec![0..markdown.len() as u32],
        previous: editor::markup::Markup::new(),
        base: Some(base.clone()),
        caret: None,
    };
    let cx = editor::enrich::EnrichCx {
        theme: &theme,
        caller: imba::effect::EffectCaller::disconnected(),
        languages: None,
        measure: editor::enrich::MeasureCtx::Handed { store: &store, ui },
    };
    let enrichment = poll(ScriptFenceEnricher.derive(&input, &cx));
    let markup = enrichment.replacement.finish();
    let script = markup
        .all_inlays_in(0..markdown.len() as u32)
        .iter()
        .find_map(|interval| interval.inlay.view_as::<ScriptHeader>())
        .expect("the header")
        .script();
    let script_base = script.base.expect("the document's location");
    assert_eq!(script_base, base);
    assert_eq!(
        hiscript::plugin::resolve(&script_base, "plan.md")
            .expect("resolves")
            .path(),
        ["repo", "notes", "plan.md"],
        "a relative path resolves beside the document"
    );
}

/// A `.himark.js` document is one script: the same header and record
/// as a fence's, over the whole text, under the name `script.run`
/// starts it with.
#[test]
fn a_himark_js_document_is_a_script_with_a_header_and_a_record() {
    let ui = ::editor::test_document::test_ui();
    let theme = ::editor::theme::embedded();
    let mut store = Store::new();
    store.put(::editor::env::Parsers(languages()));
    // The enricher reads the location, not the syntax: any parse does.
    let document = himarkdown::document_from_markdown(SOURCE, &store, ui, &theme);
    let located = |name: &str| {
        editor::location::ResourceLocation::new(
            editor::location::ResourceType::document(),
            editor::location::Authority::new("local"),
            vec!["repo".to_owned(), "scripts".to_owned(), name.to_owned()],
        )
    };
    let end = SOURCE.len() as u32;
    let derive = |name: &str, changed: Vec<std::ops::Range<u32>>| {
        let input = editor::enrich::EnrichInput {
            text: document.text().clone(),
            syntax: document.syntax().expect("parses").clone(),
            revision: 0,
            changed,
            previous: editor::markup::Markup::new(),
            base: Some(located(name)),
            caret: None,
        };
        let cx = editor::enrich::EnrichCx {
            theme: &theme,
            caller: imba::effect::EffectCaller::disconnected(),
            languages: None,
            measure: editor::enrich::MeasureCtx::Handed { store: &store, ui },
        };
        let enrichment = poll(ScriptFenceEnricher.derive(&input, &cx));
        (enrichment.changed, enrichment.replacement.finish())
    };

    // An edit anywhere replaces the inlays of the whole document.
    let (changed, markup) = derive("walk.himark.js", vec![4..9]);
    assert_eq!(changed, [0..end]);
    let found = markup.all_inlays_in(0..end);
    let header = found
        .iter()
        .find_map(|interval| interval.inlay.view_as::<ScriptHeader>())
        .expect("the header");
    let record = found
        .iter()
        .find_map(|interval| interval.inlay.view_as::<ScriptRecordView>())
        .expect("the record");
    let location = located("walk.himark.js");
    let name = hiscript::plugin::document_script_name(&location).expect("a script document");
    assert_eq!(name, "repo/scripts/walk.himark.js");
    assert_eq!(header.name(), name);
    assert_eq!(record.name(), name, "the record of the run `script.run` starts");
    let script = header.script();
    assert_eq!(script.source, SOURCE, "the whole document is the source");
    assert_eq!(script.base, Some(location));

    let (changed, markup) = derive("walk.js", vec![0..end]);
    assert!(changed.is_empty(), "a plain .js document is no script");
    assert!(markup.all_inlays_in(0..end).is_empty());
}

#[test]
fn the_record_follows_script_runs_and_its_height_follows_the_log() {
    let mut pane = script_pane(&script_markdown("js himark:demo"));
    assert_eq!(refreshes(&draw(&mut pane)), 0, "no record, nothing to read");
    let idle = height(&pane);

    press_button(&mut pane);
    let (_, mut launched) = drain_requests(&mut pane);
    assert_eq!(
        refreshes(&draw(&mut pane)),
        1,
        "the paint sees the new record"
    );
    assert_eq!(record_lines(&pane), ["RUNNING"]);
    let running = height(&pane);
    assert!(running > idle, "the record takes room: {running} vs {idle}");
    assert_eq!(
        pane.document().focus(pane.view.editor()),
        EditorFocus::Inlay(inlays(&pane)[0].0),
        "the refresh leaves the focus where the press put it"
    );
    assert_eq!(refreshes(&draw(&mut pane)), 0, "a shown record is quiet");

    land(
        &mut pane,
        launched.pop().expect("the run"),
        hiscript::run::ScriptOutcome {
            log: vec!["one".to_owned()],
            logged: 1,
            result: Some(serde_json::json!({ "ok": true })),
            error: None,
        },
    );
    assert_eq!(refreshes(&draw(&mut pane)), 1);
    assert_eq!(
        record_lines(&pane),
        ["DONE", "one", "{", "  \"ok\": true", "}"]
    );
    let one = height(&pane);
    assert!(one > running);

    press_button(&mut pane);
    let (_, mut launched) = drain_requests(&mut pane);
    draw(&mut pane);
    assert_eq!(record_lines(&pane), ["RUNNING"], "a rerun supersedes");
    land(
        &mut pane,
        launched.pop().expect("the rerun"),
        hiscript::run::ScriptOutcome {
            log: vec!["one".to_owned(), "two".to_owned(), "three".to_owned()],
            logged: 3,
            result: Some(serde_json::json!({ "ok": true })),
            error: None,
        },
    );
    draw(&mut pane);
    let three = height(&pane);
    assert!(
        three > one,
        "two more log lines, a taller record: {three} vs {one}"
    );
    assert_eq!(refreshes(&draw(&mut pane)), 0);

    // The height is the one a fresh layout of the same document gives.
    let fresh = EditorView::complete(
        pane.document(),
        WIDTH,
        &pane.store,
        ::editor::test_document::test_ui(),
        &::editor::theme::embedded(),
    );
    assert!((fresh.content_height() - three).abs() < Pt(0.25));
}

#[test]
fn a_failed_run_shows_its_error_and_a_long_log_shows_its_tail() {
    let mut pane = script_pane(&script_markdown("js himark:demo"));
    draw(&mut pane);
    press_button(&mut pane);
    let (_, mut launched) = drain_requests(&mut pane);
    land(
        &mut pane,
        launched.pop().expect("the run"),
        hiscript::run::ScriptOutcome {
            log: (0..100).map(|line| format!("line {line}")).collect(),
            logged: 100,
            result: None,
            error: Some("boom".to_owned()),
        },
    );
    draw(&mut pane);
    let lines = record_lines(&pane);
    assert_eq!(
        &lines[..3],
        ["FAILED", "boom", "100 log entries, the last 12 lines shown"]
    );
    assert_eq!(lines.len(), 3 + 12, "the log is cut to the theme's cap");
    assert_eq!(lines.last().map(String::as_str), Some("line 99"));
}

#[test]
fn a_run_that_said_more_than_it_keeps_shows_its_tail_under_the_true_count() {
    use hiscript::run::MAX_LOG_LINES;
    const SAID: usize = 10_000;
    let mut pane = script_pane(&script_markdown("js himark:demo"));
    draw(&mut pane);
    press_button(&mut pane);
    let (_, mut launched) = drain_requests(&mut pane);
    // The outcome as the engine hands it over: the last lines and
    // the count of all. None arrived on its own here.
    land(
        &mut pane,
        launched.pop().expect("the run"),
        hiscript::run::ScriptOutcome {
            log: (SAID - MAX_LOG_LINES..SAID)
                .map(|line| format!("line {line}"))
                .collect(),
            logged: SAID,
            result: Some(serde_json::json!(
                "x".repeat(2 * hiscript::plugin::MAX_RESULT_BYTES)
            )),
            error: None,
        },
    );
    let kept = ScriptRuns::of(&pane.store, "demo").expect("the record");
    assert_eq!((kept.logged, kept.log.len()), (SAID, MAX_LOG_LINES));
    assert_eq!(
        kept.log.last().map(|line| &**line),
        Some("line 9999"),
        "the last line kept is the last said"
    );
    assert!(kept.result.as_deref().is_some_and(|result| result.len()
        < hiscript::plugin::MAX_RESULT_BYTES + 64
        && result.ends_with("more bytes)")));

    draw(&mut pane);
    let lines = record_lines(&pane);
    assert_eq!(
        &lines[..2],
        ["DONE", "10000 log entries, the last 12 lines shown"]
    );
    assert_eq!(
        &lines[2..14],
        (SAID - 12..SAID)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
    );
    assert!(
        lines[14].starts_with("\"xxxx") && lines[14].ends_with('…'),
        "the cut result shows clipped to the fence: {}",
        &lines[14][..16]
    );
    assert_eq!(lines.len(), 15);
}

// ---------------------------------------------------------------------
// The same fence in a chat answer, in a window.

mod in_chat {
    use super::super::dock::settle;
    use super::*;
    use himark::app::{AppCommand, AppFonts, Himark};
    use workbench_shell::app::WorkbenchShell as _;
    use workbench_shell::app_ext::AppExt as _;
    use workbench_shell::test_driver;
    use workbench_shell::test_support::TestSupport as _;

    const ANSWER: &str = "Run this:\n\n```js himark:demo\nexport default async (himark) => {\n  himark.log(\"one\");\n  himark.log(\"two\");\n  return (await himark.workbench.read()).focusedWindow;\n};\n```\n\nThat is all.";

    struct EnterSession;

    impl himark::commands::HimarkCommand for EnterSession {
        fn id(&self) -> &'static str {
            "test.enter-session"
        }
        fn name(&self) -> String {
            String::new()
        }
        fn perform(
            &self,
            store: &mut Store,
            _ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            workbench_shell::app::switch_session(store, window, home(), fx)
        }
    }

    fn home() -> ahp_wire::SessionId {
        ahp_wire::SessionId {
            host: ahp_wire::client::HostId::LOCAL,
            session: ahp_wire::client::SessionUri::new("ahp-session:/volatile"),
        }
    }

    /// One frame of the app with the effect worker's landings.
    fn pump(
        app: &mut Himark,
        surface: &mut gfx_raster::Surface,
        runner: &himark::effects::BackgroundRunner,
        arriving: &std::sync::mpsc::Receiver<AppCommand>,
    ) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        runner.run();
        while let Ok(command) = arriving.try_recv() {
            app.perform_batch(vec![command]);
        }
        settle(app, surface);
    }

    type Arriving = std::sync::mpsc::Receiver<AppCommand>;

    const SIZE: (i32, i32) = (1600, 1600);
    const WINDOW: (Pt, Pt) = (Pt(800.0), Pt(800.0));

    /// The app with a chat open whose only answer is `answer`, drawn.
    fn chat_answering(
        answer: &str,
    ) -> (
        Himark,
        workbench::window::WindowId,
        gfx_raster::Surface,
        himark::effects::BackgroundRunner,
        Arriving,
    ) {
        let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
        let _ = app.add_window();
        let window = app.sole_window();
        let mut languages = ::editor::reparse::SyntaxLanguages::new();
        himark::plugin::Plugin::languages(&himarkdown::MarkdownPlugin, &mut languages);
        let mut enrichers = ::editor::enrich::Enrichers::new();
        himark::plugin::Plugin::enrichers(
            &hiscript::plugin::ScriptPlugin::default(),
            &mut enrichers,
        );
        app.perform_batch(vec![
            AppCommand::RegisterLanguages(languages.clone()),
            AppCommand::RegisterEnrichers(enrichers),
        ]);
        let languages = Arc::new(languages);
        let diff_policy: Arc<dyn ::editor::diff::DiffPolicy> = Arc::new(::editor::diff::ReplaceAll);
        hiahp::install_build_handler(&mut app, Arc::clone(&languages), Arc::clone(&diff_policy));
        himark::plugin::Plugin::install(
            &hiscript::plugin::ScriptPlugin::default(),
            &mut app,
            &himark::plugin::PluginContext {
                languages,
                diff_policy,
            },
        );
        let (posted, arriving) = std::sync::mpsc::channel();
        let runner = app.attach_host(
            Arc::new(move |command| {
                let _ = posted.send(command);
            }),
            Arc::new(|| {}),
        );
        let (width, height) = SIZE;
        let mut surface = gfx_raster::raster_tuple((width, height)).expect("surface");
        app.draw_window(window, &surface.canvas(), gfx::Density(2.0));
        assert!(app.perform_batch(vec![workbench_shell::shell::windowed(
            window,
            Arc::new(EnterSession)
        )]));

        let uri = ahp_wire::client::ChatUri::new("ahp-chat:/volatile");
        let chats =
            ahp_session::session::state::Hosts::ensure_state(&mut app.store_mut(), &home()).chats();
        let panel = ahp_chat::chat::ChatPanel::new(
            app.store(),
            &app.ui_ctx(),
            ahp_wire::client::HostId::LOCAL,
            "ahp-session:/volatile",
            chats,
            uri.clone(),
            ahp_chat::chats::Chats::catalog(app.store(), chats)
                .unwrap_or_else(ahp_chat::chats::Catalog::noop),
        );
        ahp_chat::chats::Chats::put(&mut app.store_mut(), chats, uri.clone(), panel);
        settle(&mut app, &mut surface);
        assert!(app.perform_registered(window, "chat.composer"));
        settle(&mut app, &mut surface);

        let state: ahp_types::state::ChatState = serde_json::from_value(serde_json::json!({
            "resource": "ahp-chat:/volatile",
            "title": "hello",
            "status": 0,
            "modifiedAt": "",
            "turns": [{
                "id": "t1",
                "message": { "text": "give me a script", "origin": { "kind": "user" } },
                "responseParts": [{ "kind": "markdown", "id": "p1", "content": answer }],
                "state": "complete",
            }],
        }))
        .expect("the seeded chat state");
        app.perform_batch(vec![AppCommand::Verb(Verb::at(
            chats,
            ahp_chat::chats::ChatsCommand::Panel(
                uri.clone(),
                ahp_chat::chat::ChatPanelCommand::Reconcile(std::sync::Arc::new(
                    ahp_wire::channels::testing::first_reconcile(
                        <ahp_state::chat::ChatState as ahp_state::WireState>::of_wire(state),
                    ),
                )),
            ),
        ))]);
        for _ in 0..20 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        (app, window, surface, runner, arriving)
    }

    fn shot(surface: &mut gfx_raster::Surface, name: &str) {
        if let Ok(dir) = std::env::var("HIMARK_SHOT") {
            let data = surface.snapshot().encode_png().expect("png");
            std::fs::write(format!("{dir}/{name}.png"), &data[..]).expect("write");
        }
    }

    /// Press down the transcript from `top` until `done`: between
    /// the toolbar and the composer a press that misses only sets a
    /// caret. Hands back where the press that did it landed.
    fn press_until(
        app: &mut Himark,
        top: Pt,
        mut done: impl FnMut(&Himark) -> bool,
    ) -> Option<(Pt, Pt)> {
        let (width, height) = SIZE;
        (15..height / 8 - 40)
            .flat_map(|row| {
                (10..width / 16).map(move |column| (Pt(column as f32 * 8.0), Pt(row as f32 * 4.0)))
            })
            .filter(|(_, y)| *y >= top)
            .find(|(x, y)| {
                test_driver::click(app, *x, *y, WINDOW.0, WINDOW.1);
                test_driver::mouse_up(app, *x, *y);
                done(app)
            })
    }

    #[test]
    fn a_script_in_a_chat_answer_runs_from_its_header_and_shows_its_record() {
        let (mut app, window, mut surface, runner, arriving) = chat_answering(ANSWER);
        shot(&mut surface, "script-fence-idle");
        assert!(ScriptRuns::of(app.store(), "demo").is_none());

        // No other press in the transcript starts a run.
        let pressed = press_until(&mut app, Pt::ZERO, |app| {
            ScriptRuns::of(app.store(), "demo").is_some()
        });
        assert!(pressed.is_some(), "a press on the header starts the run");

        for _ in 0..200 {
            pump(&mut app, &mut surface, &runner, &arriving);
            if ScriptRuns::of(app.store(), "demo").is_some_and(|record| !record.running) {
                break;
            }
        }
        for _ in 0..5 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        shot(&mut surface, "script-fence-done");
        let record = ScriptRuns::of(app.store(), "demo").expect("the record");
        assert_eq!(record.error, None);
        assert_eq!(
            record.log.iter().map(|line| &**line).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(
            record.result.as_deref(),
            Some(window.raw().to_string().as_str()),
            "the run kept the window its header was pressed in"
        );
    }

    /// The counter example, as a fence in a chat answer.
    fn counter_answer() -> String {
        format!(
            "```js himark:counter\n{}```",
            include_str!("../../../hiscript/examples/counter.himark.js")
        )
    }

    fn shown_text(app: &Himark) -> Option<(u64, String)> {
        let place = hiscript::ui::ScriptPlaces::of(app.store(), "counter")?;
        let Some(hiscript::ui::Member::Views(children)) = place.view.get("children") else {
            panic!("the script shows a column");
        };
        let Some(hiscript::ui::Member::Json(text)) = children.first()?.get("text") else {
            panic!("the column starts with a text");
        };
        Some((place.revision, text.as_str()?.to_owned()))
    }

    #[test]
    fn a_script_shows_a_view_whose_button_calls_it_back() {
        let (mut app, _, mut surface, runner, arriving) = chat_answering(&counter_answer());
        shot(&mut surface, "script-view-idle");
        let header = press_until(&mut app, Pt::ZERO, |app| {
            ScriptRuns::of(app.store(), "counter").is_some()
        })
        .expect("a press on the header starts the run");
        for _ in 0..200 {
            pump(&mut app, &mut surface, &runner, &arriving);
            if shown_text(&app).is_some() {
                break;
            }
        }
        for _ in 0..5 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        shot(&mut surface, "script-view-shown");
        let (shown, text) = shown_text(&app).expect("the script showed its view");
        assert_eq!(text, "count 0");
        let record = ScriptRuns::of(app.store(), "counter").expect("the record");
        assert!(
            record.running,
            "a run that shows a view stays for its callbacks"
        );

        // The view's button is under the fence, so under the header.
        let mut at = None;
        for presses in 1..=2 {
            let (before, _) = shown_text(&app).expect("the view");
            let (x, y) = match at {
                Some(at) => at,
                None => press_until(&mut app, header.1 + Pt(8.0), |app| {
                    shown_text(app).is_some_and(|(revision, _)| revision != before)
                })
                .expect("a press on the view's button"),
            };
            if at.is_some() {
                test_driver::click(&mut app, x, y, WINDOW.0, WINDOW.1);
                test_driver::mouse_up(&mut app, x, y);
            }
            at = Some((x, y));
            let expected = format!("count {presses}");
            for _ in 0..200 {
                pump(&mut app, &mut surface, &runner, &arriving);
                let logged = ScriptRuns::of(app.store(), "counter")
                    .is_some_and(|record| record.log.len() == presses);
                if logged && shown_text(&app).is_some_and(|(_, text)| text == expected) {
                    break;
                }
            }
            assert_eq!(shown_text(&app).map(|(_, text)| text), Some(expected));
        }
        shot(&mut surface, "script-view-pressed");
        assert!(shown_text(&app).is_some_and(|(revision, _)| revision != shown));
        let record = ScriptRuns::of(app.store(), "counter").expect("the record");
        assert_eq!(record.error, None);
        assert_eq!(
            record.log.iter().map(|line| &**line).collect::<Vec<_>>(),
            ["add one: 1", "add one: 2"]
        );
    }

    const NOTE: &str = r#"```js himark:note
export default async (himark) => {
  const { ui } = himark;
  const read = (event, shown) => {
    const text = shown.get("children")[0].get("text");
    effect(() => himark.log(text));
  };
  await ui.show(ui.column([ui.editor({ text: "ab" }), ui.button("read", read)]));
};
```"#;

    fn place_revision(app: &Himark, name: &str) -> Option<u64> {
        hiscript::ui::ScriptPlaces::revision(app.store(), name)
    }

    #[test]
    fn a_callback_reads_what_the_user_typed_into_a_shown_editor() {
        let (mut app, _, mut surface, runner, arriving) = chat_answering(NOTE);
        let header = press_until(&mut app, Pt::ZERO, |app| {
            ScriptRuns::of(app.store(), "note").is_some()
        })
        .expect("a press on the header starts the run");
        for _ in 0..200 {
            pump(&mut app, &mut surface, &runner, &arriving);
            if place_revision(&app, "note").is_some() {
                break;
            }
        }
        // The first paints give the editor its width.
        for _ in 0..10 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        shot(&mut surface, "script-editor-shown");

        // The editor is the first of the view under the fence: a
        // press in it is a command of the view.
        let settled = place_revision(&app, "note").expect("the script showed its view");
        for _ in 0..10 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        assert_eq!(
            place_revision(&app, "note"),
            Some(settled),
            "a view nobody touches does not change"
        );
        let focused = |app: &Himark| {
            let place = hiscript::ui::ScriptPlaces::of(app.store(), "note").expect("the view");
            let Some(hiscript::ui::Member::Views(children)) = place.view.get("children") else {
                panic!("the script shows a column");
            };
            let editor = children.first().expect("the editor");
            matches!(
                editor.get("focused"),
                Some(hiscript::ui::Member::Json(serde_json::Value::Bool(true)))
            )
        };
        assert!(!focused(&app));
        let editor =
            press_until(&mut app, header.1 + Pt(8.0), focused).expect("a press in the editor");
        test_driver::type_text(&mut app, "xyz");
        for _ in 0..5 {
            pump(&mut app, &mut surface, &runner, &arriving);
        }
        shot(&mut surface, "script-editor-typed");

        // The button is under the editor.
        let logged = |app: &Himark| {
            ScriptRuns::of(app.store(), "note")
                .map(|record| record.log.iter().map(|line| line.to_string()).collect())
                .unwrap_or_else(Vec::new)
        };
        for step in 3..20 {
            let (x, y) = (editor.0 + Pt(24.0), editor.1 + Pt(4.0) * step as f32);
            test_driver::click(&mut app, x, y, WINDOW.0, WINDOW.1);
            test_driver::mouse_up(&mut app, x, y);
            for _ in 0..10 {
                pump(&mut app, &mut surface, &runner, &arriving);
            }
            if !logged(&app).is_empty() {
                break;
            }
        }
        shot(&mut surface, "script-editor-read");
        let log = logged(&app);
        assert_eq!(log.len(), 1, "the button called back once: {log:?}");
        assert!(
            log[0].contains("xyz") && log[0].len() == 5 && log[0].replace("xyz", "") == "ab",
            "the callback read the typed text: {log:?}"
        );
    }
}
