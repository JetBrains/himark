// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The script runner end to end (docs/scripting-api.md): a JavaScript
//! source goes through `StartScript` at a window, runs on the app's own
//! effect worker, and every call it makes crosses the posted-command
//! inbox. The host is a SCRIPTED wire (the seat of
//! hiahp/tests/api_tests.rs): the test owns what it answers and
//! records what the client dispatched. Pinned: the run record, the
//! documents verbs, the session and chat reads and sends, the
//! workbench verbs, stop and supersession, `script.run` on a `.himark.js`
//! document, how a refusal reads in JavaScript, the lazy reads (a
//! long chat, a snapshot that does not move, `next()` answered by
//! its own target only), `docs.model` and its edits, and the bounds
//! of a run (the record's log and result, the calls in flight).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ahp_types::actions::{
    ChatDeltaAction, ChatResponsePartAction, ChatTurnCompleteAction, ChatTurnStartedAction,
    StateAction,
};
use ahp_types::state::{
    ChatState, MarkdownResponsePart, Message, MessageKind, MessageOrigin, ResponsePart,
    SessionState, SessionSummary, Turn, TurnState,
};
use ahp_wire::client::{
    ChannelUri, ChatUri, ClientFuture, HostId, SessionOptions, SessionUri, TurnId, TurnsPage,
};
use editor::location::ResourceLocation;
use himark::app::{AppCommand, AppFonts, Himark};
use himark::opening::OpenedDocument;
use hiscript::plugin::{Script, ScriptRecord, ScriptRuns, StartScript, StopScript};
use imba::anim::AnimationClock;
use imba::command::Verb;
use imba::event::{Event, Key, Modifiers};
use serde_json::{json, Value};
use workbench::window::{WindowId, Windows};
use workbench_shell::app::WorkbenchShell as _;
use workbench_shell::app_ext::AppExt as _;
use workbench_shell::test_driver;

use super::plain_document;

const SESSION: &str = "ahp-session:/scripted";
const CHAT: &str = "ahp-chat:/scripted";
/// A second chat of the scripted session: empty until the test feeds it.
const OTHER: &str = "ahp-chat:/other";
/// The chat the scripted host answers a `createChat` with.
const CREATED: &str = "ahp-chat:/created";

// ----------------------------------------------------------------------
// The scripted wire.

#[derive(Default)]
struct Wire {
    /// The snapshot a subscribe to `CHAT` answers; every other chat
    /// starts empty.
    snapshot: Mutex<Option<ChatState>>,
    /// What each chat's poll answers next, by chat.
    batches: Mutex<std::collections::HashMap<String, std::collections::VecDeque<Vec<StateAction>>>>,
    parked: Mutex<Vec<std::task::Waker>>,
    /// Every action the client dispatched, with its channel.
    dispatched: Mutex<Vec<(String, StateAction)>>,
}

impl Wire {
    fn feed(&self, batch: Vec<StateAction>) {
        self.feed_to(CHAT, batch)
    }

    /// One batch of actions from the host on a chat's channel.
    fn feed_to(&self, chat: &str, batch: Vec<StateAction>) {
        self.batches
            .lock()
            .expect("batches")
            .entry(chat.to_owned())
            .or_default()
            .push_back(batch);
        for waker in self.parked.lock().expect("parked").drain(..) {
            waker.wake();
        }
    }

    /// The turns the client started, in order: the id it minted, the
    /// prompt and the channel.
    fn sent(&self) -> Vec<(String, String, String)> {
        self.dispatched
            .lock()
            .expect("dispatched")
            .iter()
            .filter_map(|(channel, action)| match action {
                StateAction::ChatTurnStarted(started) => Some((
                    started.turn_id.clone(),
                    started.message.text.clone(),
                    channel.clone(),
                )),
                _ => None,
            })
            .collect()
    }
}

struct Seat(Arc<Wire>);

macro_rules! unreached {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $out:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> $out {
            $(let _ = $arg;)*
            unreachable!("the script tests never reach this seat road")
        })*
    };
}

fn ready<T: Send + 'static>(value: T) -> ClientFuture<T> {
    Box::pin(std::future::ready(value))
}

impl ahp_wire::client::SessionClient for Seat {
    fn connect(&self) -> ClientFuture<Result<ahp_wire::client::RootInfo, String>> {
        ready(Ok(ahp_wire::client::RootInfo {
            agents: Vec::new(),
            default_directory: Some("file:///home/me".to_owned()),
            machine: Some("build-box".to_owned()),
            os: Some("linux".to_owned()),
            identity: Some("host-1".to_owned()),
        }))
    }

    fn list_sessions(
        &self,
        _cursor: Option<String>,
    ) -> ClientFuture<Result<ahp_wire::client::SessionsPage, String>> {
        ready(Ok(ahp_wire::client::SessionsPage {
            sessions: vec![summary()],
            next_cursor: None,
        }))
    }

    fn poll_root(&self) -> ClientFuture<Vec<ahp_wire::client::ServerEvent>> {
        Box::pin(std::future::pending())
    }

    fn subscribe_session(&self, session: SessionUri) -> ClientFuture<Result<SessionState, String>> {
        ready(match session.as_str() {
            SESSION => Ok(session_state()),
            _ => Err("no such session".to_owned()),
        })
    }

    fn poll_session(&self, _session: SessionUri) -> ClientFuture<Vec<StateAction>> {
        Box::pin(std::future::pending())
    }

    fn dispatch_action(
        &self,
        channel: ChannelUri,
        action: StateAction,
    ) -> ClientFuture<Result<(), String>> {
        self.0
            .dispatched
            .lock()
            .expect("dispatched")
            .push((channel.to_string(), action));
        ready(Ok(()))
    }

    fn create_session(
        &self,
        _dirs: Vec<String>,
        _options: SessionOptions,
    ) -> ClientFuture<Result<SessionUri, String>> {
        ready(Ok(SessionUri::new(SESSION)))
    }

    unreached! {
        resolve_session_config(working_directory: Option<String>, config: Option<serde_json::Map<String, Value>>) -> ClientFuture<Result<ahp_types::commands::ResolveSessionConfigResult, String>>;
        dispose_session(session: SessionUri) -> ClientFuture<Result<(), String>>;
    }
}

impl ahp_wire::client::ChatClient for Seat {
    fn subscribe_chat(&self, chat: ChatUri) -> ClientFuture<Result<ChatState, String>> {
        let snapshot = match chat.as_str() {
            CHAT => self.0.snapshot.lock().expect("snapshot").clone(),
            _ => None,
        };
        ready(Ok(
            snapshot.unwrap_or_else(|| chat_state(chat.as_str(), Vec::new()))
        ))
    }

    fn poll_chat(&self, chat: ChatUri) -> ClientFuture<Vec<StateAction>> {
        let wire = Arc::clone(&self.0);
        Box::pin(std::future::poll_fn(move |cx| {
            wire.parked.lock().expect("parked").push(cx.waker().clone());
            let batch = wire
                .batches
                .lock()
                .expect("batches")
                .get_mut(chat.as_str())
                .and_then(std::collections::VecDeque::pop_front);
            match batch {
                Some(batch) => std::task::Poll::Ready(batch),
                None => std::task::Poll::Pending,
            }
        }))
    }

    fn start_turn(
        &self,
        _chat: ChatUri,
        _text: String,
        _attachments: Option<Vec<ahp_types::state::MessageAttachment>>,
        _model: Option<ahp_types::state::ModelSelection>,
    ) -> ClientFuture<Result<(), String>> {
        unreachable!("sending is write-ahead: the client dispatches chat/turnStarted")
    }

    fn create_chat(&self, _session: SessionUri) -> ClientFuture<Result<ChatUri, String>> {
        ready(Ok(ChatUri::new(CREATED)))
    }

    unreached! {
        fetch_turns(chat: ChatUri, cursor: Option<String>) -> ClientFuture<Result<TurnsPage, String>>;
        cancel_turn(chat: ChatUri, turn: TurnId) -> ClientFuture<()>;
        read_file_edit(before: Option<String>, after: Option<String>) -> ClientFuture<Result<ahp_wire::client::FileEditContents, String>>;
    }
}

fn summary() -> SessionSummary {
    serde_json::from_value(json!({
        "provider": "scripted",
        "title": "a session",
        "status": 1,
        "resource": SESSION,
        "createdAt": "2026-12-12T00:00:00Z",
        "modifiedAt": "2026-12-12T00:00:00Z",
    }))
    .expect("a summary")
}

fn session_state() -> SessionState {
    serde_json::from_value(json!({
        "provider": "scripted",
        "title": "a session",
        "status": 1,
        "lifecycle": "ready",
        "activeClients": [],
        "chats": [{ "resource": CHAT, "title": "scripted chat", "status": 0, "modifiedAt": "" }],
        "defaultChat": CHAT,
    }))
    .expect("a session state")
}

fn message(text: &str) -> Message {
    Message {
        text: text.to_owned(),
        origin: MessageOrigin {
            kind: MessageKind::User,
        },
        attachments: None,
        model: None,
        agent: None,
        meta: None,
    }
}

fn completed_turn(id: &str, prompt: &str, reply: &str) -> Turn {
    Turn {
        id: id.to_owned(),
        started_at: None,
        duration: None,
        message: message(prompt),
        response_parts: vec![ResponsePart::Markdown(MarkdownResponsePart {
            id: format!("{id}-p1"),
            content: reply.to_owned(),
        })],
        usage: None,
        state: TurnState::Complete,
    }
}

fn chat_state(chat: &str, turns: Vec<Turn>) -> ChatState {
    ChatState {
        resource: chat.to_owned(),
        title: "scripted chat".to_owned(),
        status: 0,
        activity: None,
        modified_at: String::new(),
        origin: None,
        interactivity: None,
        working_directories: None,
        turns,
        turns_next_cursor: None,
        active_turn: None,
        steering_message: None,
        queued_messages: None,
        draft: None,
        meta: None,
    }
}

fn started(turn: &str, text: &str) -> StateAction {
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: turn.to_owned(),
        started_at: String::new(),
        message: message(text),
        queued_message_id: None,
        meta: None,
    })
}

fn markdown(turn: &str, part: &str, content: &str) -> StateAction {
    StateAction::ChatResponsePart(ChatResponsePartAction {
        turn_id: turn.to_owned(),
        part: ResponsePart::Markdown(MarkdownResponsePart {
            id: part.to_owned(),
            content: content.to_owned(),
        }),
        meta: None,
    })
}

fn delta(turn: &str, part: &str, content: &str) -> StateAction {
    StateAction::ChatDelta(ChatDeltaAction {
        turn_id: turn.to_owned(),
        part_id: part.to_owned(),
        content: content.to_owned(),
        meta: None,
    })
}

fn complete(turn: &str) -> StateAction {
    StateAction::ChatTurnComplete(ChatTurnCompleteAction {
        turn_id: turn.to_owned(),
        duration: 1,
        meta: None,
    })
}

// ----------------------------------------------------------------------
// The host's document effects: what a script reaches for a document
// the client has not opened.

#[derive(Default)]
struct HostFiles {
    stored: Mutex<Vec<(Vec<String>, String)>>,
    fetched: Mutex<Vec<Vec<String>>>,
    /// What the host holds under a file name, when the test said;
    /// any other name but `missing.md` reads `the host's <path>`.
    held: Mutex<std::collections::HashMap<String, String>>,
}

struct Fetch(Arc<HostFiles>);

impl imba::effect::EffectHandler<documents::FetchDocumentEffect> for Fetch {
    async fn handle(&self, effect: documents::FetchDocumentEffect) -> Option<String> {
        let path = effect.location.path().to_vec();
        self.0.fetched.lock().expect("fetched").push(path.clone());
        let name = path.last().cloned().unwrap_or_default();
        let held = self.0.held.lock().expect("held").get(&name).cloned();
        held.or_else(|| (name != "missing.md").then(|| format!("the host's {}", path.join("/"))))
    }
}

/// The open road's fetch, stubbed: an unopened target lands built.
struct Open;

impl imba::effect::EffectHandler<himark::opening::OpenByLocationEffect> for Open {
    async fn handle(&self, effect: himark::opening::OpenByLocationEffect) -> AppCommand {
        himark::opening::opened(
            effect.origin,
            himark::opening::OpenedDocument {
                documents: effect.documents,
                name: effect.location.name().to_owned(),
                document: plain_document("the host's file"),
                location: Some(effect.location),
                primary: effect.primary,
                target: effect.target,
                focus: effect.focus,
            },
        )
    }
}

struct StoreFile(Arc<HostFiles>);

impl imba::effect::EffectHandler<documents::StoreDocumentEffect> for StoreFile {
    async fn handle(&self, effect: documents::StoreDocumentEffect) -> bool {
        let path = effect.location.path().to_vec();
        let taken = path.last().map(String::as_str) != Some("refused.md");
        if taken {
            self.0
                .stored
                .lock()
                .expect("stored")
                .push((path, effect.text));
        }
        taken
    }
}

// ----------------------------------------------------------------------
// The harness.

fn located(name: &str) -> ResourceLocation {
    ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        vec!["project".to_owned(), name.to_owned()],
    )
}

/// Batches the app ran, by whether every command in them was quiet.
#[derive(Default)]
struct Batches {
    quiet: AtomicUsize,
    loud: AtomicUsize,
}

struct Bench {
    app: Himark,
    window: WindowId,
    surface: gfx_raster::Surface,
    wire: Arc<Wire>,
    host: HostId,
    files: Arc<HostFiles>,
    batches: Arc<Batches>,
    clock: f64,
}

struct EnterSession(ahp_wire::SessionId);

impl himark::commands::HimarkCommand for EnterSession {
    fn id(&self) -> &'static str {
        "test.enter-session"
    }

    fn name(&self) -> String {
        String::new()
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let window = workbench_shell::app::bound_window(self.id(), bound).expect("a window");
        workbench_shell::app::switch_session(store, window, self.0.clone(), fx)
    }
}

impl Bench {
    /// The workbench app with the AHP and script plugins, the host
    /// loop (the effect worker and the posted-command inbox), one
    /// scripted host connected and listed, and one window.
    fn boot() -> Self {
        let mut app = workbench_shell::app::workbench_app(AppFonts::embedded());
        app.install_host_loop();
        let plugins: Vec<Box<dyn himark::plugin::Plugin>> = vec![
            Box::new(hiahp::AhpPlugin),
            Box::new(hiscript::plugin::ScriptPlugin::default()),
        ];
        himark::plugin::install_all(&mut app, &plugins);
        let files = Arc::new(HostFiles::default());
        app.register_handler::<documents::FetchDocumentEffect>(Fetch(Arc::clone(&files)));
        app.register_handler::<documents::StoreDocumentEffect>(StoreFile(Arc::clone(&files)));
        app.register_handler::<himark::opening::OpenByLocationEffect>(Open);
        let batches = Arc::new(Batches::default());
        app.register_batch_lane(Arc::new({
            let batches = Arc::clone(&batches);
            move |_store, _ui, all_quiet, _fx| {
                let count = match all_quiet {
                    true => &batches.quiet,
                    false => &batches.loud,
                };
                count.fetch_add(1, Ordering::Relaxed);
            }
        }));

        let wire = Arc::new(Wire::default());
        let seat = Arc::new(Seat(Arc::clone(&wire)));
        let host = hiahp::engine::register_client(
            &mut app,
            ahp_wire::client::Client {
                session: seat.clone(),
                chat: seat,
                ..ahp_wire::client::inert()
            },
        );
        app.with_store(|store| {
            ahp_session::session::agents::Agents::seed(store, host, "scripted");
            ahp_session::session::state::Hosts::install_uris(
                store,
                host,
                Arc::new(ahp_wire::uris::FileUris),
            );
        });
        let window = app.add_window();
        let surface = gfx_raster::raster_tuple((800, 600)).expect("surface");
        let mut bench = Self {
            app,
            window,
            surface,
            wire,
            host,
            files,
            batches,
            clock: 0.0,
        };
        bench.pump_until("the host connected and listed", |bench| {
            bench.read(json!({ "kind": "host", "host": "scripted" }))["status"] == "connected"
                && bench.read(json!({ "kind": "sessions", "host": "scripted" })) != json!([])
        });
        bench
    }

    /// One turn of the app's loops: the effect worker polls what is
    /// owed, the UI thread drains the inbox, every window paints and
    /// its animation clock ticks.
    fn pump(&mut self) {
        self.app.worker().run_pending();
        self.app.drain();
        self.clock += 16.0;
        for window in self.app.window_ids() {
            self.app
                .draw_window(window, &self.surface.canvas(), gfx::Density(2.0));
            let size = self.app.window_viewport(window).expect("a drawn window");
            self.app.dispatch(
                window,
                Event::AnimationClock {
                    now: AnimationClock::from_millis(self.clock),
                },
                size,
            );
        }
    }

    fn pump_until(&mut self, what: &str, mut done: impl FnMut(&Bench) -> bool) {
        let started = std::time::Instant::now();
        self.pump();
        while !done(self) {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "never happened: {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.pump();
        }
    }

    /// Pump with nothing awaited: whatever is still in flight lands.
    fn idle(&mut self) {
        for _ in 0..25 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            self.pump();
        }
    }

    /// What the session facade reads for a target a script names.
    fn read(&self, target: Value) -> Value {
        let target = serde_json::from_value(target).expect("a target");
        hiahp::api::capture(self.app.store(), &target)
            .expect("the target reads")
            .json()
    }

    fn scripted(&self, kind: &str) -> Value {
        self.read(json!({ "kind": kind, "host": "scripted", "session": SESSION }))
    }

    fn turn(&self, turn: &str) -> Value {
        self.read(json!({ "kind": "turn", "host": "scripted", "session": SESSION, "turn": turn }))
    }

    fn workbench(&self, focused: WindowId) -> Value {
        workbench_shell::api::capture(self.app.store(), &self.app.ui_ctx())
            .focused(focused)
            .json()
    }

    /// StartScript the way every road does: `StartScript` at a window.
    fn launch_at(&mut self, window: WindowId, name: &str, source: &str) {
        assert!(self
            .app
            .perform_batch(vec![workbench_shell::shell::windowed(
                window,
                Arc::new(StartScript(Script {
                    name: name.to_owned(),
                    source: source.to_owned(),
                    base: Some(located("walk.js")),
                })),
            )]));
    }

    fn launch(&mut self, name: &str, source: &str) {
        self.launch_at(self.window, name, source)
    }

    fn stop(&mut self, name: &str) {
        self.app
            .perform_batch(vec![AppCommand::Verb(Verb::Dynamic(Arc::new(StopScript(
                name.to_owned(),
            ))))]);
    }

    fn record(&self, name: &str) -> ScriptRecord {
        ScriptRuns::of(self.app.store(), name).expect("the run's record")
    }

    fn log(&self, name: &str) -> Vec<String> {
        self.record(name)
            .log
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    /// Pump until the script said `line`; it is still running then
    /// when the line is followed by a call it waits in.
    fn said(&mut self, name: &str, line: &str) {
        self.pump_until(&format!("{name} said {line:?}"), |bench| {
            bench.log(name).iter().any(|said| said == line)
        });
    }

    /// Pump until the run is over, and past it.
    fn finished(&mut self, name: &str) -> ScriptRecord {
        self.pump_until(&format!("{name} finished"), |bench| {
            !bench.record(name).running
        });
        self.idle();
        self.record(name)
    }

    /// A run to its end: the value its default export answered.
    fn run(&mut self, name: &str, source: &str) -> Value {
        self.run_at(self.window, name, source)
    }

    fn run_at(&mut self, window: WindowId, name: &str, source: &str) -> Value {
        self.launch_at(window, name, source);
        let record = self.finished(name);
        assert_eq!(record.error, None, "log: {:?}", record.log);
        serde_json::from_str(&record.result.expect("the script answered a value"))
            .expect("the result is JSON text")
    }

    fn documents(&self, window: WindowId) -> imba::store::Id<documents::OpenDocuments> {
        workbench_shell::workspace::session_state(self.app.store(), window)
            .expect("the window's session")
            .documents()
    }

    /// Open a document in the window's focused pane.
    fn land(&mut self, window: WindowId, name: &str, text: &str) {
        let documents = self.documents(window);
        assert!(self.app.perform_batch(vec![workbench_shell::shell::opened(
            window,
            OpenedDocument {
                documents,
                name: name.to_owned(),
                document: plain_document(text),
                location: Some(located(name)),
                primary: true,
                target: None,
                focus: false,
            },
        )]));
    }

    /// The text of the open document at `name`, wherever it shows.
    fn text_of(&self, name: &str) -> Option<String> {
        let documents = self.documents(self.window);
        let store = self.app.store();
        let id = documents::OpenDocuments::by_location(store, documents, &located(name))?;
        let document = documents::OpenDocuments::document_ref(store, documents, id)?;
        let end = document.text().byte_count() as u32;
        Some(document.text().view().substring(0..end))
    }

    /// The revision of the open document at `name`.
    fn revision_of(&self, name: &str) -> Option<u64> {
        let documents = self.documents(self.window);
        let store = self.app.store();
        let id = documents::OpenDocuments::by_location(store, documents, &located(name))?;
        Some(documents::OpenDocuments::document_ref(store, documents, id)?.revision())
    }

    /// The text of the document the window's focused pane shows.
    fn focused_text(&self, window: WindowId) -> Option<String> {
        let store = self.app.store();
        let id = Windows::window_ref(store, window)?.focused_document_id()?;
        let document = documents::OpenDocuments::document_ref(store, self.documents(window), id)?;
        let end = document.text().byte_count() as u32;
        Some(document.text().view().substring(0..end))
    }

    fn pane_count(&self, window: WindowId) -> usize {
        let mut count = 0;
        Windows::window_ref(self.app.store(), window)
            .expect("the window")
            .workbench()
            .root
            .for_each_pane(&mut |_| count += 1);
        count
    }

    fn split(&mut self, window: WindowId) {
        assert!(self.app.perform_registered(window, "workbench.split-pane"));
    }

    /// The window works in the scripted session from here on.
    fn enter_scripted_session(&mut self, window: WindowId) {
        let target = ahp_wire::SessionId {
            host: self.host,
            session: SessionUri::new(SESSION),
        };
        assert!(self
            .app
            .perform_batch(vec![workbench_shell::shell::windowed(
                window,
                Arc::new(EnterSession(target)),
            )]));
        self.idle();
    }
}

/// A script that says `waiting` and then waits for the workbench to
/// change — a run the test holds open for as long as it likes.
fn waiting(then: &str) -> String {
    format!(
        r#"export default async (himark) => {{
            himark.log("waiting");
            await himark.workbench.next();
            {then}
        }};"#
    )
}

// ----------------------------------------------------------------------
// 1. The run record.

#[test]
fn a_run_lands_in_script_runs_with_its_log_and_its_result() {
    let mut bench = Bench::boot();
    bench.launch(
        "walk",
        r#"export default async (himark) => {
            himark.log("one", { n: 1 });
            await himark.workbench.next();
            himark.log("two");
            return { ok: true, n: 2 };
        };"#,
    );
    let begun = bench.record("walk");
    assert!(begun.running, "the record stands from the launch on");
    assert_eq!(
        (begun.log.len(), &begun.result, &begun.error),
        (0, &None, &None)
    );

    // The first line arrives while the script still runs.
    bench.said("walk", r#"one {"n":1}"#);
    bench.idle();
    let midway = bench.record("walk");
    assert!(midway.running);
    assert_eq!(bench.log("walk"), [r#"one {"n":1}"#]);
    assert_eq!((&midway.result, &midway.error), (&None, &None));
    assert_eq!(midway.serial, begun.serial);

    bench.split(bench.window);
    let done = bench.finished("walk");
    assert!(!done.running);
    assert_eq!(
        bench.log("walk"),
        [r#"one {"n":1}"#, "two"],
        "every line once: the landing neither loses nor doubles the live log"
    );
    assert_eq!(
        done.result.as_deref(),
        Some("{\n  \"n\": 2,\n  \"ok\": true\n}")
    );
    assert_eq!(done.error, None);
    assert_eq!(done.serial, begun.serial);
}

#[test]
fn a_thrown_error_lands_as_the_records_error() {
    let mut bench = Bench::boot();
    bench.launch(
        "boom",
        r#"export default async (himark) => {
            himark.log("before");
            await himark.workbench.read();
            throw new Error("boom");
        };"#,
    );
    let record = bench.finished("boom");
    assert!(!record.running);
    let error = record.error.expect("the error");
    assert_eq!(error.lines().next(), Some("Error: boom"), "{error}");
    assert!(
        error.contains("boom:4"),
        "the stack names the script and the line: {error}"
    );
    assert_eq!(record.result, None);
    assert_eq!(bench.log("boom"), ["before"]);

    // A script that answers nothing has no result and no error.
    bench.launch("silent", "export default async () => {};");
    let record = bench.finished("silent");
    assert_eq!(
        (record.running, record.result, record.error),
        (false, None, None)
    );
}

// ----------------------------------------------------------------------
// 2. Documents.

#[test]
fn a_write_to_an_open_document_lands_at_once_and_undoes() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", "alpha");
    bench.launch(
        "append",
        r#"export default async (himark) => {
            const before = (await himark.docs.model("a.md")).getValue();
            await himark.docs.write("./a.md", before + "\nMORE");
            himark.log("written");
            await himark.workbench.next();
            return before;
        };"#,
    );
    bench.said("append", "written");
    assert!(bench.record("append").running, "the run is not over");
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some("alpha\nMORE"),
        "the write landed when it was called, not when the run ends"
    );
    assert!(
        bench.files.stored.lock().unwrap().is_empty(),
        "an edit, not a store"
    );
    assert!(
        bench.files.fetched.lock().unwrap().is_empty(),
        "read from the open document"
    );

    // The write is an edit like any other: undo takes it back. (The
    // undo changes the workbench's snapshot, which ends the wait.)
    assert!(bench.app.perform_registered(bench.window, "editor.undo"));
    assert_eq!(bench.text_of("a.md").as_deref(), Some("alpha"));
    let record = bench.finished("append");
    assert_eq!(record.error, None);
    assert_eq!(record.result.as_deref(), Some("\"alpha\""));
    assert_eq!(bench.text_of("a.md").as_deref(), Some("alpha"));
}

#[test]
fn an_unopened_document_reads_and_stores_through_its_host() {
    let mut bench = Bench::boot();
    let answered = bench.run(
        "store",
        r#"export default async (himark) => {
            await himark.docs.write("notes/new.md", "fresh");
            await himark.docs.write("../top.md", "above");
            const refusal = await himark.docs.write("refused.md", "no").then(() => null, (e) => e.message);
            const outside = await himark.docs.model("../../../escape.md").then(() => null, (e) => e.message);
            return {
                held: (await himark.docs.model("notes/held.md")).getValue(),
                missing: await himark.docs.model("missing.md"),
                refusal,
                outside,
            };
        };"#,
    );
    // The script stands at /project/walk.js: paths resolve beside it.
    assert_eq!(
        *bench.files.stored.lock().unwrap(),
        [
            (
                vec![
                    "project".to_owned(),
                    "notes".to_owned(),
                    "new.md".to_owned()
                ],
                "fresh".to_owned()
            ),
            (vec!["top.md".to_owned()], "above".to_owned()),
        ]
    );
    assert_eq!(
        answered,
        json!({
            "held": "the host's project/notes/held.md",
            "missing": null,
            "refusal": "the host did not store the document",
            "outside": "unresolvable path \"../../../escape.md\"",
        })
    );
}

#[test]
fn a_write_is_refused_when_the_document_changed_under_it() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", "alpha");
    bench.pump();
    bench.launch(
        "clobber",
        r#"export default async (himark) => {
            return himark.docs.write("a.md", "CLOBBERED").then(() => "written", (e) => e.message);
        };"#,
    );
    // The write in three steps, the user typing between the second
    // and the third: the worker asks for the document, the UI thread
    // answers what it holds …
    bench.app.worker().run_pending();
    bench.app.drain();
    assert!(bench.record("clobber").running);
    // … the user types …
    assert!(test_driver::type_text(&mut bench.app, "!"));
    assert_eq!(bench.text_of("a.md").as_deref(), Some("!alpha"));
    // … and the patch diffed against the old text arrives.
    let record = bench.finished("clobber");
    assert_eq!(record.error, None);
    assert_eq!(
        record.result.as_deref(),
        Some("\"the document changed while the script wrote it\"")
    );
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some("!alpha"),
        "typing wins"
    );
}

#[test]
fn show_fronts_the_document_in_the_runs_window() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", "alpha");
    // The second pane keeps a.md open while b.md takes the focused one.
    bench.split(bench.window);
    bench.land(bench.window, "b.md", "beta");
    assert_eq!(bench.focused_text(bench.window).as_deref(), Some("beta"));

    // Nothing but the script's own calls runs between the show and
    // the read after it: no window command helps the show along.
    let answered = bench.run(
        "show",
        r#"export default async (himark) => {
            await himark.docs.show("a.md");
            const now = await himark.workbench.read();
            const window = now.windows.find((each) => each.id === now.focusedWindow);
            return window.panes.first.place.location;
        };"#,
    );
    assert_eq!(answered, json!("file:///project/a.md"));
    assert_eq!(bench.focused_text(bench.window).as_deref(), Some("alpha"));
}

// ----------------------------------------------------------------------
// 3. Session reads.

#[test]
fn the_session_reads_answer_the_facades_json() {
    let mut bench = Bench::boot();
    *bench.wire.snapshot.lock().unwrap() =
        Some(chat_state(CHAT, vec![completed_turn("t1", "first", "one")]));
    let answered = bench.run(
        "reads",
        r#"export default async (himark) => {
            const hosts = await himark.hosts();
            const host = himark.host("build-box");
            const sessions = await host.sessions();
            const session = host.session(sessions[0].resource);
            const before = await session.read();
            await session.enter();
            const chat = session.chat();
            await chat.loadOlder();
            const now = await chat.read();
            const turn = await chat.turn(now.turns[0].id).read();
            return {
                hosts,
                host: await host.read(),
                sessions,
                before,
                session: await session.read(),
                chat: now,
                turn,
                turns: now.turns,
                said: text(turn),
            };
        };"#,
    );
    let turn = json!({
        "id": "t1",
        "prompt": "first",
        "parts": [{ "kind": "said", "voice": "agent", "text": "one" }],
        "life": "complete",
    });
    assert_eq!(bench.turn("t1"), turn);
    assert_eq!(bench.scripted("chat")["turns"], json!([turn]));
    assert_eq!(bench.scripted("chat")["link"], "ready");
    assert_eq!(bench.scripted("session")["entered"], true);
    let host = bench.read(json!({ "kind": "host", "host": "scripted" }));
    assert_eq!(host["id"], "host-1");
    assert_eq!(
        answered,
        json!({
            "hosts": bench.read(json!({ "kind": "hosts" })),
            "host": host,
            "sessions": [summary()],
            "before": { "uri": SESSION, "summary": summary(), "entered": false },
            "session": bench.scripted("session"),
            "chat": bench.scripted("chat"),
            "turn": turn,
            "turns": [turn],
            "said": "one",
        })
    );
    assert!(
        answered["hosts"]
            .as_array()
            .expect("a list")
            .contains(&answered["host"]),
        "the scripted host is among the hosts"
    );
}

// ----------------------------------------------------------------------
// 4. Sends.

/// What a send leaves behind, with the minted turn id taken out: the
/// chat, the turn, and what went to the host.
fn after_send(bench: &Bench) -> Value {
    let sent = bench.wire.sent();
    assert_eq!(sent.len(), 1, "one turn started: {sent:?}");
    let (id, prompt, channel) = sent[0].clone();
    let chat = bench.scripted("chat");
    assert_eq!(chat["turns"], json!([bench.turn(&id)]));
    assert_eq!(chat["live"], json!(id));
    let anonymous = |value: Value| -> Value {
        serde_json::from_str(&value.to_string().replace(&id, "<turn>")).expect("json")
    };
    json!({
        "chat": anonymous(chat),
        "turn": anonymous(bench.turn(&id)),
        "sent": [prompt, channel],
    })
}

#[test]
fn a_scripts_send_leaves_the_chat_as_the_composers_send_does() {
    let mut scripted = Bench::boot();
    let answered = scripted.run(
        "send",
        r#"export default async (himark) => {
            const chat = himark.host("scripted").session("ahp-session:/scripted").chat();
            return chat.send("hello");
        };"#,
    );
    let sent = scripted.wire.sent();
    assert_eq!(
        answered,
        json!(sent[0].0),
        "send resolves with the turn's id"
    );
    assert_eq!(
        scripted.turn(&sent[0].0),
        json!({ "id": sent[0].0, "prompt": "hello", "parts": [], "life": "live" })
    );

    // The same message typed into the composer of the session's chat.
    let mut typed = Bench::boot();
    typed.enter_scripted_session(typed.window);
    typed.run(
        "ready",
        r#"export default async (himark) => {
            await (await himark.here()).chat().loadOlder();
            return (await (await himark.here()).chat().read()).link;
        };"#,
    );
    assert!(typed.app.perform_registered(typed.window, "chat.composer"));
    typed.idle();
    assert!(test_driver::type_text(&mut typed.app, "hello"));
    test_driver::key(
        &mut typed.app,
        Key::Enter,
        Modifiers {
            command: true,
            ..Modifiers::default()
        },
    );
    typed.pump_until("the composer sent", |bench| !bench.wire.sent().is_empty());
    typed.idle();

    assert_eq!(after_send(&scripted), after_send(&typed));
}

#[test]
fn ask_resolves_with_the_finished_turn_and_waits_without_spinning() {
    let mut bench = Bench::boot();
    bench.launch(
        "ask",
        r#"export default async (himark) => {
            const chat = himark.host("scripted").session("ahp-session:/scripted").chat();
            const turn = await chat.ask("question");
            return { turn, said: text(turn), chat: await chat.read() };
        };"#,
    );
    bench.pump_until("the question was sent", |bench| {
        !bench.wire.sent().is_empty()
    });
    let (id, prompt, _) = bench.wire.sent()[0].clone();
    assert_eq!(prompt, "question");

    // The agent has not answered: the script sleeps in `next()`. Its
    // own reads are quiet batches, so nothing wakes it and nothing
    // runs — not a single batch while the app idles.
    bench.idle();
    let asleep = (
        bench.batches.quiet.load(Ordering::Relaxed),
        bench.batches.loud.load(Ordering::Relaxed),
    );
    bench.idle();
    assert_eq!(
        (
            bench.batches.quiet.load(Ordering::Relaxed),
            bench.batches.loud.load(Ordering::Relaxed),
        ),
        asleep,
        "a waiting script reads nothing until a batch changes something"
    );
    assert!(bench.record("ask").running);

    // A streamed part wakes it, and it goes back to sleep: the turn
    // is still live.
    bench
        .wire
        .feed(vec![started(&id, "question"), markdown(&id, "p1", "hi")]);
    bench.pump_until("the part landed", |bench| {
        bench.turn(&id)["parts"] != json!([])
    });
    bench.idle();
    assert!(
        bench.record("ask").running,
        "the turn is live: ask keeps waiting"
    );

    bench
        .wire
        .feed(vec![markdown(&id, "p2", "there"), complete(&id)]);
    let record = bench.finished("ask");
    assert_eq!(record.error, None);
    let answered: Value = serde_json::from_str(&record.result.expect("a result")).expect("json");
    let turn = json!({
        "id": id,
        "prompt": "question",
        "parts": [
            { "kind": "said", "voice": "agent", "text": "hi" },
            { "kind": "said", "voice": "agent", "text": "there" },
        ],
        "life": "complete",
    });
    assert_eq!(bench.turn(&id), turn);
    assert_eq!(
        answered,
        json!({ "turn": turn, "said": "hi\n\nthere", "chat": bench.scripted("chat") })
    );
    assert_eq!(answered["chat"].get("live"), None);
}

// ----------------------------------------------------------------------
// 5. The workbench.

#[test]
fn the_workbench_verbs_default_to_the_window_the_script_was_run_in() {
    let mut bench = Bench::boot();
    let (first, second) = (bench.window, bench.app.add_window());
    bench.pump();
    bench.land(second, "a.md", "alpha");

    let answered = bench.run_at(
        second,
        "split",
        r#"export default async (himark) => {
            const now = await himark.workbench.read();
            const commands = await himark.workbench.commands();
            return {
                focused: now.focusedWindow,
                windows: now.windows.map((each) => each.id).sort(),
                offered: commands.some((each) => each.id === "workbench.split-pane"),
                ran: await himark.workbench.run("workbench.split-pane"),
                unknown: await himark.workbench.run("no.such-command"),
            };
        };"#,
    );
    let mut windows = [first.raw(), second.raw()];
    windows.sort();
    assert_eq!(
        answered,
        json!({
            "focused": second.raw(),
            "windows": windows,
            "offered": true,
            "ran": true,
            "unknown": false,
        })
    );
    assert_eq!(
        (bench.pane_count(first), bench.pane_count(second)),
        (1, 2),
        "the command split the window of the run, and only it"
    );

    // b.md takes the focused pane; the other pane keeps a.md open.
    bench.land(second, "b.md", "beta");
    assert_eq!(bench.focused_text(second).as_deref(), Some("beta"));
    let answered = bench.run_at(
        second,
        "open",
        r#"export default async (himark) => {
            const opened = await himark.workbench.open({ kind: "document", location: "file:///project/a.md" });
            const elsewhere = await himark.workbench.run("workbench.split-pane", WINDOW);
            return { opened, elsewhere };
        };"#
        .replace("WINDOW", &first.raw().to_string())
        .as_str(),
    );
    assert_eq!(answered, json!({ "opened": true, "elsewhere": true }));
    assert_eq!(bench.focused_text(second).as_deref(), Some("alpha"));
    assert_eq!(
        (bench.pane_count(first), bench.pane_count(second)),
        (2, 2),
        "a window named is the window acted on"
    );
}

#[test]
fn here_answers_the_session_of_the_runs_window() {
    let mut bench = Bench::boot();
    let local = bench.run(
        "here",
        r#"export default async (himark) => {
            const here = await himark.here();
            return { host: here.host, uri: here.uri };
        };"#,
    );
    assert_eq!(
        local,
        bench.workbench(bench.window)["windows"][0]["session"]
    );
    assert_eq!(local["uri"], "hihost-fs:/local");

    bench.enter_scripted_session(bench.window);
    let answered = bench.run(
        "here",
        r#"export default async (himark) => {
            const here = await himark.here();
            return { host: here.host, uri: here.uri, session: await here.read() };
        };"#,
    );
    assert_eq!(
        answered,
        json!({ "host": "host-1", "uri": SESSION, "session": bench.scripted("session") })
    );
}

// ----------------------------------------------------------------------
// 6. Stop and supersession.

#[test]
fn stop_ends_a_run_that_waits_in_next() {
    let mut bench = Bench::boot();
    bench.launch("held", &waiting(r#"himark.log("late"); return "late";"#));
    bench.said("held", "waiting");
    bench.idle();
    assert!(bench.record("held").running);

    bench.stop("held");
    let stopped = bench.record("held");
    assert!(!stopped.running);
    assert_eq!(stopped.error.as_deref(), Some("stopped"));

    // What would have woken the wait wakes nothing: the run is gone.
    bench.split(bench.window);
    bench.idle();
    assert_eq!(bench.record("held"), stopped);
    assert_eq!(bench.log("held"), ["waiting"]);

    // Stopping what is over changes nothing.
    bench.stop("held");
    assert_eq!(bench.record("held"), stopped);
    let done = bench.run("quick", "export default async () => 1;");
    assert_eq!(done, json!(1));
    let record = bench.record("quick");
    bench.stop("quick");
    assert_eq!(
        bench.record("quick"),
        record,
        "a finished run is not stopped"
    );
}

/// Run the worker and drain the inbox ONE command at a time until
/// `reached`: whatever the run posted after that command is still in
/// the inbox.
fn step_until(bench: &mut Bench, what: &str, reached: impl Fn(&Bench) -> bool) {
    bench.app.set_drain_pacing(1, std::time::Duration::ZERO);
    let started = std::time::Instant::now();
    while !reached(bench) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "never happened: {what}"
        );
        bench.app.worker().run_pending();
        bench.app.drain();
    }
    bench
        .app
        .set_drain_pacing(32, std::time::Duration::from_millis(8));
}

const OLD: &str = r#"himark.log("old late 1"); himark.log("old late 2"); return "old";"#;

#[test]
fn a_relaunch_supersedes_the_run_and_its_late_words() {
    let mut bench = Bench::boot();
    bench.launch("walk", &waiting(OLD));
    bench.said("walk", "waiting");
    let old = bench.record("walk");

    // The old run wakes and finishes on the worker; its first late
    // line landed, the second and the landing wait in the inbox.
    bench.split(bench.window);
    step_until(&mut bench, "the old run's first late line", |bench| {
        bench.log("walk").len() == 2
    });
    assert_eq!(bench.log("walk"), ["waiting", "old late 1"]);
    assert!(bench.record("walk").running, "its landing has not arrived");
    assert!(
        bench.app.queued_landings() >= 2,
        "a line and the landing are owed"
    );

    bench.launch("walk", &waiting(r#"himark.log("new late"); return "new";"#));
    let fresh = bench.record("walk");
    assert!(fresh.serial > old.serial);
    assert!(fresh.running && fresh.log.is_empty());

    bench.said("walk", "waiting");
    bench.idle();
    let record = bench.record("walk");
    assert!(record.running, "the old landing did not end the new run");
    assert_eq!(
        bench.log("walk"),
        ["waiting"],
        "the old line is not the new run's"
    );
    assert_eq!((&record.result, &record.error), (&None, &None));

    bench.split(bench.window);
    let record = bench.finished("walk");
    assert_eq!(record.serial, fresh.serial);
    assert_eq!(bench.log("walk"), ["waiting", "new late"]);
    assert_eq!(record.result.as_deref(), Some("\"new\""));
    assert_eq!(record.error, None);
}

#[test]
fn a_relaunch_cancels_a_run_that_still_waits() {
    let mut bench = Bench::boot();
    bench.launch("walk", &waiting(OLD));
    bench.said("walk", "waiting");
    bench.launch("walk", &waiting(r#"return "new";"#));
    bench.said("walk", "waiting");
    bench.split(bench.window);
    let record = bench.finished("walk");
    assert_eq!(bench.log("walk"), ["waiting"], "the old run never woke");
    assert_eq!(record.result.as_deref(), Some("\"new\""));
}

#[test]
fn a_stopped_record_stays_stopped_when_the_run_had_already_finished() {
    let mut bench = Bench::boot();
    bench.launch("walk", &waiting(OLD));
    bench.said("walk", "waiting");
    bench.split(bench.window);
    step_until(&mut bench, "the run's first late line", |bench| {
        bench.log("walk").len() == 2
    });
    assert!(bench.record("walk").running);
    assert!(
        bench.app.queued_landings() >= 2,
        "a line and the landing are owed"
    );

    bench.stop("walk");
    let stopped = bench.record("walk");
    assert_eq!(
        (stopped.running, stopped.error.as_deref()),
        (false, Some("stopped"))
    );
    bench.idle();
    assert_eq!(
        bench.record("walk"),
        stopped,
        "the landing of a stopped run does not rewrite its record"
    );
}

// ----------------------------------------------------------------------
// 7. `script.run` on a `.himark.js` document.

#[test]
fn script_run_launches_the_focused_js_document_under_its_path() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "notes.md", "prose");
    bench.pump();
    assert!(
        !bench.app.perform_registered(bench.window, "script.run"),
        "offered on .himark.js documents only"
    );
    // The second pane keeps notes.md open beside the script.
    bench.split(bench.window);

    bench.land(
        bench.window,
        "walk.himark.js",
        r#"export default async (himark) => {
            himark.log("ran");
            return { window: (await himark.workbench.read()).focusedWindow, beside: (await himark.docs.model("notes.md")).getValue() };
        };"#,
    );
    bench.pump();
    assert!(bench.app.perform_registered(bench.window, "script.run"));
    assert!(bench.record("project/walk.himark.js").running);
    let record = bench.finished("project/walk.himark.js");
    assert_eq!(record.error, None);
    assert_eq!(bench.log("project/walk.himark.js"), ["ran"]);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({ "window": bench.window.raw(), "beside": "prose" }),
        "the run is bound to the window of the command, and reads beside its document"
    );

    bench.land(bench.window, "plain.js", "export default async () => {};");
    bench.pump();
    assert!(
        !bench.app.perform_registered(bench.window, "script.run"),
        "a .js document that is not .himark.js is no script"
    );
}

// ----------------------------------------------------------------------
// 8. Refusals.

#[test]
fn a_refusal_is_a_catchable_error_with_a_readable_message() {
    let mut bench = Bench::boot();
    let answered = bench.run(
        "refusals",
        r#"export default async (himark) => {
            const session = himark.host("scripted").session("ahp-session:/scripted");
            const attempts = [
                () => himark.host("nobody").read(),
                () => himark.host("nobody").sessions(),
                () => himark.host("nobody").session("ahp-session:/scripted").chat().send("hello"),
                () => session.chat().read(),
                () => session.chat("ahp-chat:/scripted").turn("nope").read(),
                () => himark.workbench.open({ kind: "nowhere" }),
                () => himark.workbench.commands(99),
            ];
            const caught = [];
            for (const attempt of attempts) {
                try {
                    await attempt();
                    caught.push("no refusal");
                } catch (refusal) {
                    caught.push(refusal instanceof Error ? refusal.message : "not an Error");
                }
            }
            return { caught, door: typeof globalThis.__call };
        };"#,
    );
    assert_eq!(
        answered,
        json!({
            "caught": [
                "unknown host: nobody",
                "unknown host: nobody",
                "unknown host: nobody",
                "the session is not entered: its default chat is not known",
                "the chat ahp-chat:/scripted holds no turn nope",
                "unknown place kind: nowhere",
                "no window 99",
            ],
            "door": "undefined",
        })
    );

    // Uncaught, the same refusal is the run's error.
    bench.launch(
        "uncaught",
        r#"export default async (himark) => himark.host("nobody").read();"#,
    );
    let record = bench.finished("uncaught");
    assert_eq!(
        record
            .error
            .as_deref()
            .and_then(|error| error.lines().next()),
        Some("Error: unknown host: nobody")
    );
}

// ----------------------------------------------------------------------
// 9. Lazy reads.

/// A turn the host holds with a prompt of two lines.
fn numbered_turn(index: usize) -> Turn {
    completed_turn(
        &format!("t{index}"),
        &format!("prompt {index}\nits second line"),
        &format!("reply {index}"),
    )
}

#[test]
fn a_long_chat_reads_as_an_array_of_turns_touched_one_at_a_time() {
    const TURNS: usize = 2000;
    let mut bench = Bench::boot();
    *bench.wire.snapshot.lock().unwrap() =
        Some(chat_state(CHAT, (0..TURNS).map(numbered_turn).collect()));
    let answered = bench.run(
        "long",
        r#"export default async (himark) => {
            const chat = himark.host("scripted").session("ahp-session:/scripted").chat();
            await chat.enter();
            const { turns } = await chat.read();
            let visited = 0;
            const found = turns.find((turn) => {
                visited += 1;
                return turn.id === "t3";
            });
            const last = turns.at(-1);
            let refused = "written";
            try {
                turns[0] = null;
            } catch (refusal) {
                refused = refusal.message;
            }
            return {
                array: Array.isArray(turns),
                length: turns.length,
                last: last.id,
                lastLine: last.prompt.getLineContent(1),
                lastLines: last.prompt.getLineCount(),
                prompt: typeof last.prompt,
                worded: `${last.prompt}`,
                found: found.id,
                visited,
                beyond: turns[turns.length] === undefined,
                tail: turns.slice(-2).map((turn) => text(turn)),
                refused,
            };
        };"#,
    );
    assert_eq!(
        answered,
        json!({
            "array": true,
            "length": TURNS,
            "last": "t1999",
            "lastLine": "prompt 1999",
            "lastLines": 2,
            "prompt": "object",
            "worded": "prompt 1999\nits second line",
            "found": "t3",
            "visited": 4,
            "beyond": true,
            "tail": ["reply 1998", "reply 1999"],
            "refused": "a snapshot is read-only",
        })
    );
    // The same chat read whole is the facade's JSON.
    let chat = bench.scripted("chat");
    assert_eq!(chat["turns"].as_array().map(Vec::len), Some(TURNS));
    assert_eq!(chat["turns"][TURNS - 1], bench.turn("t1999"));
}

#[test]
fn a_record_with_optional_fields_reads_as_a_plain_object() {
    let mut bench = Bench::boot();
    *bench.wire.snapshot.lock().unwrap() =
        Some(chat_state(CHAT, vec![completed_turn("t1", "first", "one")]));
    let answered = bench.run(
        "records",
        r#"export default async (himark) => {
            const chat = himark.host("scripted").session("ahp-session:/scripted").chat();
            await chat.enter();
            const now = await chat.read();
            const turn = now.turns[0];
            const part = turn.parts[0];
            const window = (await himark.workbench.read()).windows[0];
            let refused = "written";
            try {
                turn.life = "live";
            } catch (refusal) {
                refused = refusal.message;
            }
            return {
                chatKeys: Object.keys(now),
                turnKeys: Object.keys(turn),
                partKeys: Object.keys(part),
                spread: { ...turn, parts: [...turn.parts].length, prompt: turn.prompt.getValue() },
                entries: Object.entries(part).map(([key, value]) => `${key}=${value}`),
                absent: ["live" in now, "ask" in now, "usage" in turn, now.live === undefined, turn.usage === undefined],
                present: ["turns" in now, "life" in turn],
                whole: JSON.parse(JSON.stringify(now)),
                windowKeys: Object.keys(window),
                session: { ...window.session },
                refused,
            };
        };"#,
    );
    let chat = bench.scripted("chat");
    let window = bench.workbench(bench.window)["windows"][0].clone();
    // The script's keys come in the nodes' reading order; `serde_json`
    // sorts its own.
    let sorted = |keys: &Value| -> Vec<String> {
        let mut keys: Vec<String> = serde_json::from_value(keys.clone()).expect("a list of names");
        keys.sort();
        keys
    };
    let fields = |record: &Value| -> Vec<String> {
        let mut fields: Vec<String> = record
            .as_object()
            .expect("a record")
            .keys()
            .cloned()
            .collect();
        fields.sort();
        fields
    };
    assert_eq!(
        answered["chatKeys"],
        json!(["uri", "title", "link", "older", "turns", "queue"])
    );
    assert_eq!(
        answered["turnKeys"],
        json!(["id", "prompt", "parts", "life"])
    );
    assert_eq!(answered["partKeys"], json!(["kind", "voice", "text"]));
    assert_eq!(sorted(&answered["chatKeys"]), fields(&chat));
    assert_eq!(sorted(&answered["windowKeys"]), fields(&window));
    assert_eq!(
        answered["spread"],
        json!({ "id": "t1", "prompt": "first", "parts": 1, "life": "complete" })
    );
    assert_eq!(
        answered["entries"],
        json!(["kind=said", "voice=agent", "text=one"])
    );
    assert_eq!(answered["absent"], json!([false, false, false, true, true]));
    assert_eq!(answered["present"], json!([true, true]));
    assert_eq!(
        answered["whole"], chat,
        "a snapshot stringified is the facade's JSON"
    );
    assert_eq!(answered["session"], window["session"]);
    assert_eq!(answered["refused"], "a snapshot is read-only");
}

/// A whole turn the host ran on its own: started, answered, ended.
fn foreign_turn(id: &str, prompt: &str, reply: &str) -> Vec<StateAction> {
    vec![
        started(id, prompt),
        markdown(id, &format!("{id}-p1"), reply),
        complete(id),
    ]
}

#[test]
fn a_snapshot_does_not_move_when_the_host_folds_a_turn() {
    let mut bench = Bench::boot();
    *bench.wire.snapshot.lock().unwrap() =
        Some(chat_state(CHAT, vec![completed_turn("t1", "first", "one")]));
    bench.launch(
        "still",
        r#"export default async (himark) => {
            const chat = himark.host("scripted").session("ahp-session:/scripted").chat();
            await chat.enter();
            const before = await chat.read();
            const held = before.turns;
            himark.log("read");
            let now = before;
            while (now.turns.length === 1 || now.live) now = await chat.next();
            const fresh = await chat.read();
            return {
                before: [before.turns.length, held.length, held.at(-1).id, held.map((turn) => turn.id)],
                next: now.turns.map((turn) => turn.id),
                fresh: [fresh.turns.length, fresh.turns.at(-1).id, text(fresh.turns.at(-1))],
            };
        };"#,
    );
    bench.said("still", "read");
    bench.idle();
    assert!(bench.record("still").running);

    bench.wire.feed(foreign_turn("t2", "second", "two"));
    let record = bench.finished("still");
    assert_eq!(record.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({
            "before": [1, 1, "t1", ["t1"]],
            "next": ["t1", "t2"],
            "fresh": [2, "t2", "two"],
        }),
        "the old snapshot reads as it stood; the present is a new read"
    );
}

// ----------------------------------------------------------------------
// 10. `next()` is answered by its own target.

#[test]
fn next_is_answered_by_a_fold_into_its_own_chat_and_turn_only() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", "alpha");
    bench.pump();
    bench.launch(
        "watch",
        r#"export default async (himark) => {
            const session = himark.host("scripted").session("ahp-session:/scripted");
            const chat = session.chat();
            const other = session.chat("ahp-chat:/other");
            await other.enter();
            const id = await chat.send("question");
            let now = await chat.read();
            while (now.turns.at(-1).parts.length === 0) now = await chat.next();
            himark.log("part");
            const streamed = await chat.next();
            himark.log(`chat: ${text(streamed.turns.at(-1))}`);

            const turn = chat.turn(id);
            const held = await turn.read();
            himark.log("turn");
            const moved = await turn.next();
            return { held: text(held), moved: text(moved), life: moved.life, other: (await other.read()).turns.length };
        };"#,
    );
    bench.pump_until("the question was sent", |bench| {
        !bench.wire.sent().is_empty()
    });
    let (id, _, channel) = bench.wire.sent()[0].clone();
    assert_eq!(channel, CHAT);
    bench
        .wire
        .feed(vec![started(&id, "question"), markdown(&id, "p1", "hi")]);
    bench.said("watch", "part");
    bench.idle();

    // Folds elsewhere: a turn in the other chat, and the app's own
    // batches (a pane split, a document typed into).
    let other = json!({ "kind": "chat", "host": "scripted", "session": SESSION, "chat": OTHER });
    let elsewhere = |bench: &mut Bench, turn: &str| {
        let loud = bench.batches.loud.load(Ordering::Relaxed);
        let turns = bench.read(other.clone())["turns"]
            .as_array()
            .map_or(0, Vec::len);
        bench
            .wire
            .feed_to(OTHER, foreign_turn(turn, "elsewhere", "noise"));
        bench.pump_until("the other chat folded its turn", |bench| {
            let now = bench.read(other.clone());
            now["turns"].as_array().map_or(0, Vec::len) == turns + 1 && now.get("live").is_none()
        });
        bench.split(bench.window);
        for _ in 0..10 {
            assert!(test_driver::type_text(&mut bench.app, "!"));
            bench.pump();
        }
        bench.idle();
        assert!(
            bench.batches.loud.load(Ordering::Relaxed) >= loud + 10,
            "batches that changed something ran"
        );
    };
    elsewhere(&mut bench, "o1");
    assert_eq!(
        bench.log("watch"),
        ["part"],
        "nothing elsewhere answers the chat's next()"
    );
    assert!(bench.record("watch").running);

    // A streamed delta into the chat's live turn answers it.
    bench.wire.feed(vec![delta(&id, "p1", " there")]);
    bench.said("watch", "chat: hi there");
    bench.said("watch", "turn");
    bench.idle();

    elsewhere(&mut bench, "o2");
    assert_eq!(
        bench.log("watch"),
        ["part", "chat: hi there", "turn"],
        "nothing elsewhere answers the turn's next()"
    );
    assert!(bench.record("watch").running);

    bench.wire.feed(vec![delta(&id, "p1", ", again")]);
    let record = bench.finished("watch");
    assert_eq!(record.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({ "held": "hi there", "moved": "hi there, again", "life": "live", "other": 2 })
    );
}

// ----------------------------------------------------------------------
// 11. Document models.

/// An emoji stands before everything edited: two UTF-16 units and
/// four bytes, so a column is neither a byte nor a character.
const VERSE: &str = "😀 alpha\nbeta\ngamma";

/// The reads of a model of `VERSE`, as a script's expression.
const VERSE_READS: &str = r#"{
    version: model.getVersionId(),
    lines: model.getLineCount(),
    length: model.getValueLength(),
    first: model.getLineContent(1),
    last: model.getLineContent(3),
    lengths: [model.getLineLength(1), model.getLineMaxColumn(3)],
    range: model.getValueInRange({ startLineNumber: 1, startColumn: 4, endLineNumber: 1, endColumn: 9 }),
    across: model.getValueInRange({ startLineNumber: 1, startColumn: 9, endLineNumber: 3, endColumn: 2 }),
    full: model.getFullModelRange(),
    offsets: [
        model.getOffsetAt({ lineNumber: 1, column: 4 }),
        model.getOffsetAt({ lineNumber: 2, column: 1 }),
        model.getOffsetAt({ lineNumber: 3, column: 6 }),
        model.getOffsetAt({ lineNumber: 3, column: 99 }),
        model.getOffsetAt({ lineNumber: 9, column: 1 }),
    ],
    positions: [model.getPositionAt(3), model.getPositionAt(9), model.getPositionAt(19), model.getPositionAt(99)],
    found: model.findMatches("a", { limit: 3 }).map((match) => [match.range.startLineNumber, match.range.startColumn]),
    noLine: (() => { try { return model.getLineContent(4); } catch (refusal) { return refusal.name; } })(),
    whole: model.getValue() === String(model) && model.getValue(),
}"#;

fn verse_reads(version: u64) -> Value {
    let position = |line: u32, column: u32| json!({ "lineNumber": line, "column": column });
    json!({
        "version": version,
        "lines": 3,
        "length": 19,
        "first": "😀 alpha",
        "last": "gamma",
        "lengths": [8, 6],
        "range": "alpha",
        "across": "\nbeta\ng",
        "full": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 3, "endColumn": 6 },
        "offsets": [3, 9, 19, 19, 19],
        "positions": [position(1, 4), position(2, 1), position(3, 6), position(3, 6)],
        "found": [[1, 4], [1, 8], [2, 4]],
        "noLine": "RangeError",
        "whole": VERSE,
    })
}

/// Two edits apart, given out of order: an insert at the very end,
/// and `alpha` replaced.
const VERSE_EDITS: &str = r#"[
    { range: { startLineNumber: 3, startColumn: 6, endLineNumber: 3, endColumn: 6 }, text: "!" },
    { range: { startLineNumber: 1, startColumn: 4, endLineNumber: 1, endColumn: 9 }, text: "ALPHA" },
]"#;

const VERSE_EDITED: &str = "😀 ALPHA\nbeta\ngamma!";

#[test]
fn an_open_documents_model_reads_by_line_and_lands_its_edits_as_one() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", VERSE);
    bench.pump();
    let revision = bench.revision_of("a.md").expect("the open document");
    bench.launch(
        "model",
        &r#"export default async (himark) => {
            const model = await himark.docs.model("a.md");
            const reads = READS;
            const overlap = await model
                .applyEdits([
                    { range: { startLineNumber: 1, startColumn: 4, endLineNumber: 1, endColumn: 9 }, text: "one" },
                    { range: { startLineNumber: 1, startColumn: 8, endLineNumber: 2, endColumn: 2 }, text: "two" },
                ])
                .then(() => "applied", (refusal) => refusal.message);
            await model.applyEdits(EDITS);
            himark.log("edited");
            await himark.workbench.next();
            const fresh = await himark.docs.model("a.md");
            return { uri: model.uri, reads, overlap, stale: model.getValue(), newer: fresh.getVersionId() > model.getVersionId() };
        };"#
        .replace("READS", VERSE_READS)
        .replace("EDITS", VERSE_EDITS),
    );
    bench.said("model", "edited");
    assert!(bench.record("model").running, "the run is not over");
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some(VERSE_EDITED),
        "both edits landed when they were applied, and the refused pair changed nothing"
    );
    assert!(
        bench.files.stored.lock().unwrap().is_empty(),
        "an edit, not a store"
    );
    assert!(
        bench.files.fetched.lock().unwrap().is_empty(),
        "read from the open document"
    );

    // Two edits, one undo. (The undo changes the workbench's
    // snapshot, which ends the wait.)
    assert!(bench.app.perform_registered(bench.window, "editor.undo"));
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some(VERSE),
        "one undo restores the original"
    );
    let record = bench.finished("model");
    assert_eq!(record.error, None, "log: {:?}", record.log);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({
            "uri": "file:///project/a.md",
            "reads": verse_reads(revision),
            "overlap": "the edits overlap",
            "stale": VERSE,
            "newer": true,
        })
    );
}

#[test]
fn a_models_edit_is_refused_when_the_user_typed_after_the_read() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "a.md", "alpha");
    bench.pump();
    bench.launch(
        "late",
        r#"export default async (himark) => {
            const model = await himark.docs.model("a.md");
            himark.log("read");
            await himark.workbench.next();
            const refusal = await model
                .applyEdits([{ range: model.getFullModelRange(), text: "CLOBBERED" }])
                .then(() => "applied", (e) => e.message);
            himark.log("refused");
            await himark.workbench.next();
            const again = await himark.docs.model("a.md");
            await again.applyEdits([{ range: again.getFullModelRange(), text: null }]);
            return { refusal, held: model.getValue(), read: again.getValue() };
        };"#,
    );
    bench.said("late", "read");
    bench.idle();
    // The user types; the change also ends the script's wait.
    assert!(test_driver::type_text(&mut bench.app, "!"));
    assert_eq!(bench.text_of("a.md").as_deref(), Some("!alpha"));
    bench.said("late", "refused");
    bench.idle();
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some("!alpha"),
        "typing wins"
    );

    bench.split(bench.window);
    let record = bench.finished("late");
    assert_eq!(record.error, None, "log: {:?}", record.log);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({
            "refusal": "the document changed while the script wrote it",
            "held": "alpha",
            "read": "!alpha",
        }),
        "the model read before the typing is refused; one read after it edits"
    );
    assert_eq!(
        bench.text_of("a.md").as_deref(),
        Some(""),
        "a null text deletes its range"
    );
}

#[test]
fn an_empty_document_and_a_last_empty_line_read_as_monaco_reads_them() {
    let mut bench = Bench::boot();
    bench.land(bench.window, "empty.md", "");
    // The second pane keeps empty.md open beside ended.md.
    bench.split(bench.window);
    bench.land(bench.window, "ended.md", "one\n");
    bench.pump();
    let answered = bench.run(
        "empty",
        r#"export default async (himark) => {
            const facts = (model) => ({
                lines: model.getLineCount(),
                length: model.getValueLength(),
                last: model.getLineContent(model.getLineCount()),
                full: model.getFullModelRange(),
                end: model.getPositionAt(model.getValueLength()),
                beyond: model.getOffsetAt({ lineNumber: 5, column: 5 }),
            });
            const empty = await himark.docs.model("empty.md");
            const ended = await himark.docs.model("ended.md");
            const read = { empty: facts(empty), ended: facts(ended) };
            await empty.applyEdits([{ range: empty.getFullModelRange(), text: "filled" }]);
            const end = ended.getPositionAt(ended.getValueLength());
            await ended.applyEdits([
                { range: { startLineNumber: end.lineNumber, startColumn: end.column, endLineNumber: end.lineNumber, endColumn: end.column }, text: "two" },
            ]);
            return read;
        };"#,
    );
    let range = |line: u32| json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": line, "endColumn": 1 });
    assert_eq!(
        answered,
        json!({
            "empty": {
                "lines": 1, "length": 0, "last": "", "full": range(1),
                "end": { "lineNumber": 1, "column": 1 }, "beyond": 0,
            },
            "ended": {
                "lines": 2, "length": 4, "last": "", "full": range(2),
                "end": { "lineNumber": 2, "column": 1 }, "beyond": 4,
            },
        })
    );
    assert!(
        bench.files.fetched.lock().unwrap().is_empty(),
        "both are open documents"
    );
    assert_eq!(bench.text_of("empty.md").as_deref(), Some("filled"));
    assert_eq!(bench.text_of("ended.md").as_deref(), Some("one\ntwo"));
}

#[test]
fn an_unopened_documents_model_reads_the_hosts_text_and_stores_its_edits() {
    let mut bench = Bench::boot();
    bench
        .files
        .held
        .lock()
        .unwrap()
        .insert("verse.md".to_owned(), VERSE.to_owned());
    let answered = bench.run(
        "stored",
        &r#"export default async (himark) => {
            const model = await himark.docs.model("notes/verse.md");
            const reads = READS;
            await model.applyEdits(EDITS);
            const refusal = await (await himark.docs.model("refused.md"))
                .applyEdits([{ range: { startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 1 }, text: "no" }])
                .then(() => "stored", (e) => e.message);
            return { uri: model.uri, reads, stale: model.getValue(), missing: await himark.docs.model("missing.md"), refusal };
        };"#
        .replace("READS", VERSE_READS)
        .replace("EDITS", VERSE_EDITS),
    );
    assert_eq!(
        answered,
        json!({
            "uri": "file:///project/notes/verse.md",
            "reads": verse_reads(0),
            "stale": VERSE,
            "missing": null,
            "refusal": "the host did not store the document",
        })
    );
    let verse = vec![
        "project".to_owned(),
        "notes".to_owned(),
        "verse.md".to_owned(),
    ];
    assert_eq!(
        *bench.files.stored.lock().unwrap(),
        [(verse.clone(), VERSE_EDITED.to_owned())],
        "the spliced text went to the host, whole"
    );
    let fetched = bench.files.fetched.lock().unwrap().clone();
    assert_eq!(
        fetched.len(),
        3,
        "one fetch per model, none per read: {fetched:?}"
    );
    assert_eq!(fetched[0], verse);
}

// ----------------------------------------------------------------------
// 12. The bounds of a run.

#[test]
fn a_record_keeps_the_tail_of_a_long_log_and_the_head_of_a_huge_result() {
    use hiscript::plugin::{MAX_LINE_BYTES, MAX_RESULT_BYTES};
    use hiscript::run::MAX_LOG_LINES;
    const SAID: usize = 10_000;
    const HUGE: usize = 200_000;
    let mut bench = Bench::boot();
    bench.launch(
        "loud",
        &r#"export default async (himark) => {
            for (let line = 0; line < SAID; line += 1) himark.log(`line ${line}`);
            await himark.workbench.read();
            return "x".repeat(HUGE);
        };"#
        .replace("SAID", &SAID.to_string())
        .replace("HUGE", &HUGE.to_string()),
    );
    let record = bench.finished("loud");
    assert_eq!(record.error, None);
    assert_eq!(record.logged, SAID, "every line is counted");
    assert!(
        (MAX_LOG_LINES..2 * MAX_LOG_LINES).contains(&record.log.len()),
        "the record keeps the last lines only: {}",
        record.log.len()
    );
    let first = SAID - record.log.len();
    assert_eq!(
        bench.log("loud"),
        (first..SAID)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>(),
        "the tail, each line once and in order"
    );

    // The result is JSON text: the string in its quotes.
    let result = record.result.expect("a result");
    assert_eq!(
        result.as_ref(),
        format!(
            "\"{}… ({} more bytes)",
            "x".repeat(MAX_RESULT_BYTES - 1),
            HUGE + 2 - MAX_RESULT_BYTES
        )
    );

    // One line is cut too, on a character: the limit falls inside
    // an `é`. An error is cut like a result.
    bench.launch(
        "wide",
        r#"export default async (himark) => {
            himark.log("x" + "é".repeat(5000));
            throw new Error("y".repeat(200000));
        };"#,
    );
    let record = bench.finished("wide");
    assert_eq!(
        bench.log("wide"),
        [format!(
            "x{}… ({} more bytes)",
            "é".repeat((MAX_LINE_BYTES - 1) / 2),
            10_001 - (MAX_LINE_BYTES - 1)
        )]
    );
    assert_eq!(record.logged, 1);
    let error = record.error.expect("the error");
    assert!(error.starts_with("Error: yyyy"), "{}", &error[..32]);
    assert!(error.len() < MAX_RESULT_BYTES + 64, "{}", error.len());
    assert!(
        error.ends_with("more bytes)"),
        "the error says what it left out"
    );
}

#[test]
fn the_calls_beyond_the_ones_in_flight_reject_and_the_run_goes_on() {
    use hiscript::run::MAX_CONCURRENT_CALLS;
    const EXCESS: usize = 44;
    let mut bench = Bench::boot();
    bench.launch(
        "flood",
        &r#"export default async (himark) => {
            const waits = Array.from({ length: CALLS }, () =>
                himark.workbench.next().then(() => "woke", (refusal) => (refusal instanceof Error ? refusal.message : "not an Error")),
            );
            const refused = await Promise.all(waits.slice(FLYING));
            himark.log(`refused ${refused.length}`);
            const woke = await Promise.all(waits.slice(0, FLYING));
            const after = (await himark.workbench.read()).windows.length;
            return { refused: [...new Set(refused)], woke: [...new Set(woke)], count: woke.length, after };
        };"#
        .replace("CALLS", &(MAX_CONCURRENT_CALLS + EXCESS).to_string())
        .replace("FLYING", &MAX_CONCURRENT_CALLS.to_string()),
    );
    bench.said("flood", &format!("refused {EXCESS}"));
    bench.idle();
    assert!(
        bench.record("flood").running,
        "the calls in flight still wait"
    );

    bench.split(bench.window);
    let record = bench.finished("flood");
    assert_eq!(record.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&record.result.expect("a result")).expect("json"),
        json!({
            "refused": [format!("more than {MAX_CONCURRENT_CALLS} calls in flight")],
            "woke": ["woke"],
            "count": MAX_CONCURRENT_CALLS,
            "after": 1,
        })
    );
}

// ----------------------------------------------------------------------
// 13. The examples.

/// The scripts in `hiscript/examples` run against the real surface,
/// in a window whose chat holds one finished turn: none fails on its
/// own, the ones that need no agent's answer run to their end, and
/// `transcript` and `second-opinion` leave what they say they do.
#[test]
fn the_example_scripts_run() {
    const EXAMPLES: [(&str, &str, bool); 11] = [
        (
            "cluster-status",
            include_str!("../../../hiscript/examples/cluster-status.himark.js"),
            true,
        ),
        (
            "review-desk",
            include_str!("../../../hiscript/examples/review-desk.himark.js"),
            true,
        ),
        (
            "transcript",
            include_str!("../../../hiscript/examples/transcript.himark.js"),
            true,
        ),
        (
            "watch-asks",
            include_str!("../../../hiscript/examples/watch-asks.himark.js"),
            true,
        ),
        (
            "walkthrough",
            include_str!("../../../hiscript/examples/walkthrough.himark.js"),
            true,
        ),
        (
            "second-opinion",
            include_str!("../../../hiscript/examples/second-opinion.himark.js"),
            false,
        ),
        (
            "ask-everywhere",
            include_str!("../../../hiscript/examples/ask-everywhere.himark.js"),
            false,
        ),
        // The ones that show a view stay for its callbacks.
        (
            "counter",
            include_str!("../../../hiscript/examples/counter.himark.js"),
            false,
        ),
        (
            "sessions-board",
            include_str!("../../../hiscript/examples/sessions-board.himark.js"),
            false,
        ),
        (
            "quick-ask",
            include_str!("../../../hiscript/examples/quick-ask.himark.js"),
            false,
        ),
        (
            "review-panel",
            include_str!("../../../hiscript/examples/review-panel.himark.js"),
            false,
        ),
    ];
    for (name, source, ends) in EXAMPLES {
        let mut bench = Bench::boot();
        *bench.wire.snapshot.lock().unwrap() = Some(chat_state(
            CHAT,
            vec![completed_turn("t1", "first\nwith detail", "one")],
        ));
        bench.enter_scripted_session(bench.window);
        bench.launch(name, source);
        bench.idle();
        bench.idle();
        let record = bench.record(name);
        assert_eq!(record.error, None, "{name} failed; log: {:?}", record.log);
        assert_eq!(!record.running, ends, "{name}; log: {:?}", record.log);
        match name {
            "transcript" => transcript_wrote_the_chat(&bench),
            "second-opinion" => second_opinion_asks_and_reports(&mut bench),
            _ => {}
        }
        bench.stop(name);
    }
}

/// `transcript.js` ended: the chat stands in `transcript.md` beside
/// the script, stored through the host.
fn transcript_wrote_the_chat(bench: &Bench) {
    assert_eq!(
        *bench.files.stored.lock().unwrap(),
        [(
            vec!["project".to_owned(), "transcript.md".to_owned()],
            "# scripted chat\n\n## first\n\nfirst\nwith detail\n\none\n\n".to_owned()
        )]
    );
    assert_eq!(
        bench.record("transcript").result.as_deref(),
        Some("\"9 lines\"")
    );
}

/// `second-opinion.js` waits on the reviewer chat it made, with the
/// last turn in its question; the reviewer's answer goes back to the
/// window's chat as an ordinary send.
fn second_opinion_asks_and_reports(bench: &mut Bench) {
    const QUESTION: &str =
        "Another agent was asked:\n\nfirst\nwith detail\n\nIt answered:\n\none\n\n\
        Review the answer. List what is wrong, unverified or missing. Be specific and brief.";
    let sent = bench.wire.sent();
    assert_eq!(
        sent.len(),
        1,
        "the review was asked for, and nothing else sent: {sent:?}"
    );
    let (id, question, channel) = sent[0].clone();
    assert_eq!((question.as_str(), channel.as_str()), (QUESTION, CREATED));
    assert_eq!(
        bench.log("second-opinion"),
        ["asking for a second opinion on: first"]
    );

    bench.wire.feed_to(
        CREATED,
        vec![
            started(&id, QUESTION),
            markdown(&id, "p1", "It is unverified."),
            complete(&id),
        ],
    );
    let record = bench.finished("second-opinion");
    assert_eq!(record.error, None, "log: {:?}", record.log);
    assert_eq!(record.result.as_deref(), Some("\"It is unverified.\""));
    let sent = bench.wire.sent();
    assert_eq!(
        sent[1..]
            .iter()
            .map(|(_, text, channel)| (text.as_str(), channel.as_str()))
            .collect::<Vec<_>>(),
        [(
            "A second opinion on your last answer:\n\nIt is unverified.\n\nAddress each point.",
            CHAT
        )]
    );
}
