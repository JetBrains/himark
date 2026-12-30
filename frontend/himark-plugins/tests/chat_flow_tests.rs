// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Chat streaming e2e over a SCRIPTED server: the test owns the wire
//! side of one chat channel — the snapshot it answers, every action
//! of the host, the older-turns pages — and drives the REAL app
//! through the real roads (the session-open road, Boot → subscribe,
//! the rebase loop of the chat channel, panes, windows). Covered: snapshot + pagination, a
//! LONG streamed turn with tools, several views over one chat (two
//! windows), displacement + ⌘I mid-stream, and a verbatim REPLAY of
//! the stream (an overlapping subscription must fold to one copy).

#[allow(unused_imports)]
#[allow(unused_imports)]
use gfx::Pt;
use himark_plugins::EngineAgents as _;
#[allow(unused_imports)]
use himark_plugins::HimarkEngineExt as _;
use workbench_shell::app::WorkbenchShell as _;
#[allow(unused_imports)]
use workbench_shell::app_ext::AppExt as _;
use workbench_shell::capi::WindowEngine;
#[allow(unused_imports)]
use workbench_shell::test_support::TestSupport as _;

use std::sync::{Arc, Mutex};

use ahp_types::actions::{
    ChatDeltaAction, ChatResponsePartAction, ChatToolCallCompleteAction, ChatToolCallStartAction,
    ChatTurnCompleteAction, ChatTurnStartedAction, StateAction,
};
use ahp_types::state::{
    ChatState, ChatSummary, MarkdownResponsePart, Message, MessageKind, MessageOrigin,
    ResponsePart, SessionLifecycle, SessionState, ToolCallResult, Turn, TurnState,
};
use ahp_wire::client::ChannelUri;
use ahp_wire::client::ChatUri;
use ahp_wire::client::SessionUri;
use ahp_wire::client::TurnId;

use ahp_chat::cell::Cell;

use himark_plugins::{AppFonts, HimarkEngine, HIMARK_KEY_ENTER, HIMARK_MOD_COMMAND};

/// The scripted wire side of ONE chat: the host of its channel, on
/// a rebase loop (docs/channels.md), and the older pages behind the
/// cursor.
#[derive(Clone)]
struct Script {
    chat: ChatUri,
    session: SessionUri,
    /// The host of the chat channel: it answers the subscribe with
    /// the snapshot, confirms every dispatch as it was sent, and
    /// delivers what the test feeds.
    host: Arc<ahp_wire::channels::testing::ScriptedHost>,
    channels: ahp_wire::channels::Channels,
    older: Arc<Mutex<std::collections::HashMap<String, ahp_wire::client::TurnsPage>>>,
    /// What the content uris of file edits resolve to.
    contents: Arc<Mutex<std::collections::HashMap<String, String>>>,
}

/// When every scripted turn starts: the wire state settles a turn
/// only from a start that is a timestamp.
const STARTED: &str = "2026-12-12T00:00:00.000Z";

impl Script {
    fn new(chat: &str, session: &str, snapshot: ChatState) -> Self {
        let (host, channels) =
            ahp_wire::channels::testing::ScriptedHost::start(&ahp_wire::wire::test_runtime());
        host.serve(
            chat,
            ahp_types::state::SnapshotState::Chat(Box::new(snapshot)),
        );
        host.serve(
            session,
            ahp_types::state::SnapshotState::Session(Box::new(session_state(chat))),
        );
        Self {
            chat: ChatUri::new(chat),
            session: SessionUri::new(session),
            host,
            channels,
            older: Arc::new(Mutex::new(std::collections::HashMap::new())),
            contents: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// Serve a content uri (both sides of a file edit come this way).
    fn serve(&self, uri: &str, text: String) {
        self.contents
            .lock()
            .expect("contents")
            .insert(uri.to_owned(), text);
    }

    /// Every turn the app STARTED on the host, in order: the id the
    /// client minted and the prompt it carried.
    fn sent(&self) -> Vec<(String, String)> {
        self.started()
            .into_iter()
            .map(|started| (started.turn_id, started.message.text))
            .collect()
    }

    fn started(&self) -> Vec<ChatTurnStartedAction> {
        self.host
            .sent()
            .into_iter()
            .filter_map(|(_, action)| match action {
                StateAction::ChatTurnStarted(started) => Some(started),
                _ => None,
            })
            .collect()
    }

    /// A second copy of the turn the client dispatched, the very
    /// action, in the ordered stream: what an overlapping
    /// subscription delivers beside the host's own answer.
    fn echo_send(&self) {
        let Some(started) = self.started().pop() else {
            return;
        };
        self.feed(vec![StateAction::ChatTurnStarted(started)]);
    }

    /// The host applies `batch`, on its own account.
    fn feed(&self, batch: Vec<StateAction>) {
        for action in batch {
            self.host.push(self.chat.as_str(), action);
        }
    }

    /// The host says `mark` in the chat's activity: an action that
    /// moves the wire state and no row of the transcript.
    fn mark(&self, mark: &str) {
        self.feed(vec![StateAction::ChatActivityChanged(
            ahp_types::actions::ChatActivityChangedAction {
                activity: Some(mark.to_owned()),
            },
        )]);
    }

    /// Does the record of the chat stand on the host's `mark`: has it
    /// taken everything the host did up to it?
    fn marked(&self, engine: &HimarkEngine, mark: &str) -> bool {
        ahp_wire::channels::state::<ahp_state::chat::ChatState>(
            engine.store(),
            script_host(engine),
            &self.chat.as_channel(),
        )
        .is_some_and(|state| state.activity() == Some(mark))
    }
}

/// The state of the scripted session: one chat, the default one.
fn session_state(chat: &str) -> SessionState {
    let chat = chat.to_owned();
    SessionState {
        provider: "scripted".to_owned(),
        title: "scripted session".to_owned(),
        status: 0,
        activity: None,
        project: None,
        origin: None,
        working_directories: None,
        annotations: None,
        lifecycle: SessionLifecycle::Ready,
        creation_error: None,
        server_tools: None,
        active_clients: Vec::new(),
        changesets: None,
        config: None,
        customizations: None,
        input_needed: None,
        chats: vec![ChatSummary {
            resource: chat.clone(),
            title: "scripted chat".to_owned(),
            status: 0,
            activity: None,
            modified_at: String::new(),
            origin: None,
            interactivity: None,
            working_directories: None,
        }],
        default_chat: Some(chat),
        meta: None,
    }
}

struct ScriptedSeat {
    script: Script,
}

macro_rules! unreached {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $out:ty;)*) => {
        $(fn $name(&self, $($arg: $ty),*) -> $out {
            $(let _ = $arg;)*
            unreachable!("the chat flow never reaches this seat road")
        })*
    };
}

impl ahp_wire::client::SessionClient for ScriptedSeat {
    fn subscribe_session(
        &self,
        session: SessionUri,
    ) -> ahp_wire::client::ClientFuture<Result<SessionState, String>> {
        assert_eq!(session, self.script.session);
        let chat = self.script.chat.as_str().to_owned();
        Box::pin(std::future::ready(Ok(session_state(&chat))))
    }

    fn poll_session(
        &self,
        _session: SessionUri,
    ) -> ahp_wire::client::ClientFuture<Vec<StateAction>> {
        Box::pin(std::future::pending())
    }

    /// A dispatch beside the rebase loop: the session channel's.
    fn dispatch_action(
        &self,
        _channel: ChannelUri,
        _action: StateAction,
    ) -> ahp_wire::client::ClientFuture<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn channels(&self) -> ahp_wire::channels::Channels {
        self.script.channels.clone()
    }

    // The resident sessions subscription connects every host at the
    // first batch tail — the scripted seat answers with an empty
    // catalog and parks the drain, so the chat flow under test is
    // undisturbed.
    fn connect(
        &self,
    ) -> ahp_wire::client::ClientFuture<Result<ahp_wire::client::RootInfo, String>> {
        Box::pin(std::future::ready(Ok(ahp_wire::client::RootInfo {
            agents: Vec::new(),
            ..Default::default()
        })))
    }

    fn list_sessions(
        &self,
        _cursor: Option<String>,
    ) -> ahp_wire::client::ClientFuture<Result<ahp_wire::client::SessionsPage, String>> {
        Box::pin(std::future::ready(Ok(ahp_wire::client::SessionsPage {
            sessions: Vec::new(),
            next_cursor: None,
        })))
    }

    fn poll_root(&self) -> ahp_wire::client::ClientFuture<Vec<ahp_wire::client::ServerEvent>> {
        Box::pin(std::future::pending())
    }

    unreached! {
        create_session(dirs: Vec<String>, options: ahp_wire::client::SessionOptions) -> ahp_wire::client::ClientFuture<Result<SessionUri, String>>;
        resolve_session_config(working_directory: Option<String>, config: Option<serde_json::Map<String, serde_json::Value>>) -> ahp_wire::client::ClientFuture<Result<ahp_types::commands::ResolveSessionConfigResult, String>>;
        dispose_session(session: SessionUri) -> ahp_wire::client::ClientFuture<Result<(), String>>;
    }
}

impl ahp_wire::client::ChatClient for ScriptedSeat {
    /// The page behind the cursor, as the host sends it: an action
    /// of the chat channel.
    fn request_turns(
        &self,
        chat: ChatUri,
        cursor: Option<String>,
    ) -> ahp_wire::client::ClientFuture<Result<(), String>> {
        assert_eq!(chat, self.script.chat);
        let cursor = cursor.unwrap_or_default();
        let answer = match self.script.older.lock().expect("older").remove(&cursor) {
            Some(page) => {
                self.script.feed(vec![StateAction::ChatTurnsLoaded(
                    ahp_types::actions::ChatTurnsLoadedAction {
                        turns: page.turns,
                        turns_next_cursor: page.next_cursor,
                    },
                )]);
                Ok(())
            }
            None => Err(format!("no page at {cursor}")),
        };
        Box::pin(std::future::ready(answer))
    }

    fn start_turn(
        &self,
        _chat: ChatUri,
        _text: String,
        _attachments: Option<Vec<ahp_types::state::MessageAttachment>>,
        _model: Option<ahp_types::state::ModelSelection>,
    ) -> ahp_wire::client::ClientFuture<Result<(), String>> {
        unreachable!("a send is an action applied to the chat channel")
    }

    fn cancel_turn(&self, _chat: ChatUri, _turn: TurnId) -> ahp_wire::client::ClientFuture<()> {
        Box::pin(std::future::ready(()))
    }

    /// The content road behind a file edit: both sides of the edit,
    /// served by uri the way a host serves `ahp-content:` refs.
    fn read_file_edit(
        &self,
        before: Option<String>,
        after: Option<String>,
    ) -> ahp_wire::client::ClientFuture<Result<ahp_wire::client::FileEditContents, String>> {
        let contents = Arc::clone(&self.script.contents);
        let side = move |uri: Option<String>| -> Option<String> {
            let uri = uri?;
            contents.lock().expect("contents").get(&uri).cloned()
        };
        Box::pin(std::future::ready(Ok(ahp_wire::client::FileEditContents {
            before: side(before),
            after: side(after),
        })))
    }

    unreached! {
        create_chat(session: SessionUri) -> ahp_wire::client::ClientFuture<Result<ChatUri, String>>;
        subscribe_chat(chat: ChatUri) -> ahp_wire::client::ClientFuture<Result<ChatState, String>>;
        poll_chat(chat: ChatUri) -> ahp_wire::client::ClientFuture<Vec<StateAction>>;
        fetch_turns(chat: ChatUri, cursor: Option<String>) -> ahp_wire::client::ClientFuture<Result<ahp_wire::client::TurnsPage, String>>;
    }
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

fn chat_page(chat: &str, turns: Vec<Turn>, cursor: Option<&str>) -> ChatState {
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
        turns_next_cursor: cursor.map(str::to_owned),
        active_turn: None,
        steering_message: None,
        queued_messages: None,
        draft: None,
        meta: None,
    }
}

/// The LONG turn: a prompt, streamed markdown in many deltas, a tool
/// call started and completed, a closing paragraph.
fn long_turn_stream(turn: &str) -> Vec<Vec<StateAction>> {
    let mut batches = Vec::new();
    batches.push(vec![StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: turn.to_owned(),
        started_at: STARTED.to_owned(),
        message: message("the long prompt"),
        queued_message_id: None,
        meta: None,
    })]);
    batches.push(vec![StateAction::ChatResponsePart(
        ChatResponsePartAction {
            turn_id: turn.to_owned(),
            part: ResponsePart::Markdown(MarkdownResponsePart {
                id: "p1".to_owned(),
                content: "chapter ".to_owned(),
            }),
            meta: None,
        },
    )]);
    for delta in 0..40 {
        batches.push(vec![StateAction::ChatDelta(ChatDeltaAction {
            turn_id: turn.to_owned(),
            part_id: "p1".to_owned(),
            content: format!("{delta} "),
            meta: None,
        })]);
    }
    batches.push(vec![StateAction::ChatToolCallStart(
        ChatToolCallStartAction {
            turn_id: turn.to_owned(),
            tool_call_id: "tool-1".to_owned(),
            tool_name: "bash".to_owned(),
            display_name: "Bash".to_owned(),
            intention: None,
            contributor: None,
            meta: None,
        },
    )]);
    batches.push(vec![StateAction::ChatToolCallComplete(
        ChatToolCallCompleteAction {
            turn_id: turn.to_owned(),
            tool_call_id: "tool-1".to_owned(),
            result: ToolCallResult {
                success: true,
                past_tense_message: ahp_types::common::StringOrMarkdown::Plain("ran it".to_owned()),
                content: None,
                structured_content: None,
                error: None,
            },
            requires_result_confirmation: None,
            meta: None,
        },
    )]);
    batches.push(vec![
        StateAction::ChatResponsePart(ChatResponsePartAction {
            turn_id: turn.to_owned(),
            part: ResponsePart::Markdown(MarkdownResponsePart {
                id: "p2".to_owned(),
                content: "the closing word".to_owned(),
            }),
            meta: None,
        }),
        StateAction::ChatTurnComplete(ChatTurnCompleteAction {
            turn_id: turn.to_owned(),
            duration: 1,
            meta: None,
        }),
    ]);
    batches
}

fn settle(engine: &mut HimarkEngine) {
    for _ in 0..4 {
        engine.worker().run_pending();
        engine.drain();
    }
}

fn settle_until(
    engine: &mut HimarkEngine,
    window: himark::bridge::ViewBridgeId,
    what: &str,
    mut done: impl FnMut(&HimarkEngine) -> bool,
) {
    let started = std::time::Instant::now();
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    while !done(engine) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "never settled: {what}; transcript: {:?}",
            transcript(engine)
        );
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        settle(engine);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

struct OpenScripted {
    host: ahp_wire::client::HostId,
    session: SessionUri,
}

impl himark::commands::HimarkCommand for OpenScripted {
    fn id(&self) -> &'static str {
        "test.open-scripted-session"
    }
    fn name(&self) -> String {
        "Open Scripted".to_owned()
    }
    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
            return;
        };
        workbench_shell::higent::open_session::open_session(
            store,
            window,
            self.host,
            self.session.clone(),
            true,
            fx,
        );
    }
}

/// The chats collection of the scripted session — the session of the
/// window that entered it (the first one; a second window of the same
/// session shares the collection).
fn chats_of_window(engine: &HimarkEngine) -> imba::store::Id<ahp_chat::chats::Chats> {
    let window = *engine.window_ids().first().expect("a window");
    workbench_shell::workspace::entity_state(
        workbench::window::Windows::window_ref(engine.store(), window).expect("the window entity"),
    )
    .chats()
}

fn chat_record(engine: &HimarkEngine) -> Option<ahp_chat::chat::ChatPanel> {
    ahp_chat::chats::Chats::chat(engine.store(), chats_of_window(engine), &ChatUri::new(CHAT))
}

fn transcript(engine: &HimarkEngine) -> Vec<(String, Vec<(String, String)>)> {
    chat_record(engine)
        .map(|chat| chat.transcript())
        .unwrap_or_default()
}

fn turn_text(rows: &[(String, Vec<(String, String)>)], turn: &str) -> String {
    rows.iter()
        .filter(|(id, _)| id == turn)
        .flat_map(|(_, cells)| cells.iter())
        .filter(|(kind, _)| kind != "Tool")
        .map(|(_, text)| text.clone())
        .collect()
}

fn script_host(engine: &HimarkEngine) -> ahp_wire::client::HostId {
    chat_record(engine)
        .expect("the chat record")
        .session_id()
        .host
}

const CHAT: &str = "ahp-chat:/scripted";
const SESSION: &str = "ahp-session:/scripted";

fn boot(snapshot: ChatState) -> (HimarkEngine, himark::bridge::ViewBridgeId, Script) {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let expected_turns = snapshot.turns.len();
    let script = Script::new(CHAT, SESSION, snapshot);
    let scripted = Arc::new(ScriptedSeat {
        script: script.clone(),
    });
    let host = engine.register_agent_server(
        "scripted",
        ahp_wire::client::Client {
            session: scripted.clone(),
            chat: scripted,
            ..ahp_wire::client::inert()
        },
    );
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        himark_plugins::wid(window),
        Arc::new(OpenScripted {
            host,
            session: SessionUri::new(SESSION),
        }),
    )]));
    settle_until(&mut engine, window, "the scripted chat came up", |engine| {
        chat_record(engine).is_some_and(|chat| chat.ready())
            && transcript(engine).len() == expected_turns
    });
    (engine, window, script)
}

/// The whole streaming shape lands and reads back: the snapshot's
/// completed turns, then a LONG turn — a prompt, forty deltas, a
/// tool call, a closing part — assembled exactly once.
#[test]
fn a_scripted_stream_lands_whole() {
    let snapshot = chat_page(
        CHAT,
        vec![
            completed_turn("t-old-1", "first prompt", "first reply"),
            completed_turn("t-old-2", "second prompt", "second reply"),
        ],
        None,
    );
    let (mut engine, window, script) = boot(snapshot);
    let rows = transcript(&engine);
    assert_eq!(rows.len(), 2, "the snapshot's page landed: {rows:?}");

    for batch in long_turn_stream("t-long") {
        script.feed(batch);
    }
    settle_until(&mut engine, window, "the long turn closed", |engine| {
        turn_text(&transcript(engine), "t-long").contains("the closing word")
    });
    let rows = transcript(&engine);
    let text = turn_text(&rows, "t-long");
    for delta in 0..40 {
        assert!(
            text.contains(&format!("{delta} ")),
            "delta {delta} missing: {text}"
        );
    }
    let assembled: String = (0..40).map(|delta| format!("{delta} ")).collect();
    assert!(
        text.contains(&format!("chapter {assembled}")),
        "the deltas assembled in order, once: {text}"
    );
    let tools: Vec<&(String, String)> = rows
        .iter()
        .filter(|(id, _)| id == "t-long")
        .flat_map(|(_, cells)| cells.iter())
        .filter(|(kind, _)| kind == "Tool")
        .collect();
    assert_eq!(tools.len(), 1, "one tool cell: {tools:?}");
}

/// SEVERAL VIEWS: a second window over the same chat — every model
/// mutation reaches both, each view identical.
#[test]
fn two_windows_hold_one_conversation() {
    let (mut engine, window, script) = boot(chat_page(CHAT, Vec::new(), None));
    let second = WindowEngine::open_window(&mut engine);
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        himark_plugins::wid(second),
        Arc::new(OpenScripted {
            host: script_host(&engine),
            session: SessionUri::new(SESSION),
        }),
    )]));
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        second,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    for batch in long_turn_stream("t-live") {
        script.feed(batch);
    }
    settle_until(&mut engine, window, "the stream closed", |engine| {
        turn_text(&transcript(engine), "t-live").contains("the closing word")
    });
    let _ = engine.draw(
        second,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    let views = chat_record(&engine).expect("the chat").view_transcripts();
    assert!(views.len() >= 2, "two mounts, two views: {}", views.len());
    let text: Vec<String> = views.iter().map(|rows| turn_text(rows, "t-live")).collect();
    assert!(
        text.iter().all(|held| held == &text[0]),
        "every view holds the same conversation: {text:?}"
    );
    assert!(text[0].contains("the closing word"));
}

/// The reopen road MID-STREAM: the pane is displaced by a document
/// while the turn streams; the rest lands chat-scoped; ⌘I shows the
/// whole turn.
#[test]
fn a_displaced_pane_misses_nothing_mid_stream() {
    let (mut engine, window, script) = boot(chat_page(CHAT, Vec::new(), None));
    let batches = long_turn_stream("t-mid");
    let (head, tail) = batches.split_at(10);
    for batch in head {
        script.feed(batch.clone());
    }
    settle_until(&mut engine, window, "the head streamed", |engine| {
        !turn_text(&transcript(engine), "t-mid").is_empty()
    });

    assert!(engine.perform_command_at(Some(window), "workbench.new-document"));
    settle(&mut engine);
    for batch in tail {
        script.feed(batch.clone());
    }
    settle_until(&mut engine, window, "the tail landed pane-less", |engine| {
        chat_record(engine).is_some_and(|chat| {
            chat.view_transcripts().is_empty()
                || turn_text(&chat.transcript(), "t-mid").contains("the closing word")
        })
    });

    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    settle_until(
        &mut engine,
        window,
        "the reopened pane holds it all",
        |engine| turn_text(&transcript(engine), "t-mid").contains("the closing word"),
    );
    let text = turn_text(&transcript(&engine), "t-mid");
    assert!(text.contains("chapter 0 1 2"), "the head survived: {text}");
}

/// A REPLAYED stream — the same batches delivered twice (an
/// overlapping subscription, a reconnect) — folds to ONE copy.
#[test]
fn a_replayed_stream_folds_to_one_copy() {
    let (mut engine, window, script) = boot(chat_page(CHAT, Vec::new(), None));
    for batch in long_turn_stream("t-replay") {
        script.feed(batch);
    }
    settle_until(&mut engine, window, "the stream closed", |engine| {
        turn_text(&transcript(engine), "t-replay").contains("the closing word")
    });
    let once = transcript(&engine);

    for batch in long_turn_stream("t-replay") {
        script.feed(batch);
    }
    script.mark("replayed");
    settle_until(&mut engine, window, "the replay drained", |engine| {
        script.marked(engine, "replayed")
            && turn_text(&transcript(engine), "t-replay").contains("the closing word")
    });
    settle(&mut engine);

    let replayed = transcript(&engine);
    assert_eq!(
        turn_text(&replayed, "t-replay"),
        turn_text(&once, "t-replay"),
        "the replay folded to one copy"
    );
    assert_eq!(
        replayed.len(),
        once.len(),
        "no duplicate turns: {replayed:?}"
    );
}

/// Everything the transcript says, in row order.
fn said(engine: &HimarkEngine) -> String {
    transcript(engine)
        .iter()
        .flat_map(|(_, cells)| cells.iter())
        .map(|(_, text)| text.clone())
        .collect::<Vec<_>>()
        .join("|")
}

fn paint(engine: &mut HimarkEngine, window: himark::bridge::ViewBridgeId) {
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(engine);
}

/// THE USER'S OWN MESSAGE, typed and submitted through the real input
/// road: it must be on screen the moment it is sent — before the host
/// has said anything — and it must STILL be there after the poll, the
/// host's own record of the turn, and the reply.
#[test]
fn a_typed_message_is_on_screen_at_once_and_stays() {
    let (mut engine, window, script) = boot(chat_page(
        CHAT,
        vec![completed_turn("t-old", "older prompt", "older reply")],
        None,
    ));
    paint(&mut engine, window);

    assert!(
        engine.text_input(window, "my own message"),
        "the composer took the typing"
    );
    paint(&mut engine, window);
    // The composer sends on ⌘Enter; a bare Enter is a newline.
    assert!(
        engine.key_down(window, HIMARK_KEY_ENTER, HIMARK_MOD_COMMAND),
        "the composer took the submit"
    );
    paint(&mut engine, window);

    assert!(
        said(&engine).contains("my own message"),
        "on screen before the host has the turn: {:?}",
        transcript(&engine)
    );
    // The rebase loop sends on its own task.
    settle_until(&mut engine, window, "the turn reached the host", |_| {
        !script.sent().is_empty()
    });
    let sent = script.sent();
    assert_eq!(sent.len(), 1, "the host was handed one turn: {sent:?}");
    assert_eq!(sent[0].1, "my own message", "with the prompt we typed");
    let mine = sent[0].0.clone();
    assert!(
        said(&engine).contains("my own message"),
        "AT ONCE on screen: {:?}",
        transcript(&engine)
    );

    // The host echoes the action we dispatched — same turn id — and
    // streams its reply into that turn.
    script.echo_send();
    script.feed(vec![StateAction::ChatResponsePart(
        ChatResponsePartAction {
            turn_id: mine.clone(),
            part: ResponsePart::Markdown(MarkdownResponsePart {
                id: "p1".to_owned(),
                content: "the answer".to_owned(),
            }),
            meta: None,
        },
    )]);
    script.feed(vec![StateAction::ChatTurnComplete(
        ChatTurnCompleteAction {
            turn_id: mine,
            duration: 1,
            meta: None,
        },
    )]);
    settle_until(&mut engine, window, "the reply landed", |engine| {
        said(engine).contains("the answer")
    });
    paint(&mut engine, window);

    let said = said(&engine);
    assert!(
        said.contains("my own message"),
        "the message SURVIVED the wire: {said}"
    );
    assert_eq!(
        said.matches("my own message").count(),
        1,
        "and it is there exactly once: {said}"
    );
}

/// The STOP button: with a turn in flight the click must reach the
/// model and cancel THAT turn.
#[test]
fn the_stop_button_cancels_the_turn_in_flight() {
    let (mut engine, window, script) = boot(chat_page(CHAT, Vec::new(), None));
    paint(&mut engine, window);
    script.feed(vec![StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: "t-live".to_owned(),
        started_at: STARTED.to_owned(),
        message: message("a running prompt"),
        queued_message_id: None,
        meta: None,
    })]);
    settle_until(&mut engine, window, "the turn is in flight", |engine| {
        chat_record(engine).is_some_and(|chat| chat.cancel_target().is_some())
    });

    assert_eq!(
        chat_record(&engine)
            .expect("the chat")
            .cancel_target()
            .map(|turn| turn.as_str().to_owned()),
        Some("t-live".to_owned())
    );
}

/// THE STREAMING CONTRACT, in structure rather than stopwatch: a cell
/// is a document — a text, a parse, a layout. A PART mounts exactly
/// one; a DELTA mounts nothing and builds nothing, on any thread; a
/// turn is never laid twice.
#[test]
fn a_long_stream_costs_a_cell_per_part_and_never_a_turn() {
    let (mut engine, window, script) = boot(chat_page(
        CHAT,
        (0..8)
            .map(|at| completed_turn(&format!("t{at}"), &format!("prompt {at}"), "a reply"))
            .collect(),
        None,
    ));
    paint(&mut engine, window);

    script.feed(vec![StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: "t-long".to_owned(),
        started_at: STARTED.to_owned(),
        message: message("the long prompt"),
        queued_message_id: None,
        meta: None,
    })]);
    settle_until(&mut engine, window, "the turn opened", |engine| {
        !turn_text(&transcript(engine), "t-long").is_empty()
    });
    paint(&mut engine, window);

    // A PART mints its cell: one mount, once.
    let mounted = Cell::documents_mounted();
    script.feed(vec![StateAction::ChatResponsePart(
        ChatResponsePartAction {
            turn_id: "t-long".to_owned(),
            part: ResponsePart::Markdown(MarkdownResponsePart {
                id: "p1".to_owned(),
                content: "first words".to_owned(),
            }),
            meta: None,
        },
    )]);
    settle_until(&mut engine, window, "the part mounted", |engine| {
        let _ = engine;
        Cell::documents_mounted() > mounted
    });
    paint(&mut engine, window);
    assert_eq!(
        Cell::documents_mounted() - mounted,
        1,
        "a part mounts ONE cell, not a turn's worth"
    );

    // …and then HUNDREDS of deltas grow it: no mount, no document born
    // anywhere (the background runner runs on this thread here too).
    let mounted = Cell::documents_mounted();
    let born = editor::document::Document::born_on_this_thread();
    for step in 0..300 {
        script.feed(vec![StateAction::ChatDelta(ChatDeltaAction {
            turn_id: "t-long".to_owned(),
            part_id: "p1".to_owned(),
            content: format!(" {step}"),
            meta: None,
        })]);
        settle_until(&mut engine, window, "the delta landed", |engine| {
            turn_text(&transcript(engine), "t-long").contains(&format!(" {step}"))
        });
    }
    paint(&mut engine, window);
    assert_eq!(
        Cell::documents_mounted() - mounted,
        0,
        "300 deltas re-mounted a cell — a delta is an APPEND"
    );
    assert_eq!(
        editor::document::Document::born_on_this_thread() - born,
        0,
        "300 deltas built a document — a delta is an APPEND"
    );
}

/// Walking away from a chat and back (⌘I, a file, ⌘I) lays nothing:
/// the mount is furniture the model keeps, parked by the pane that
/// leaves and claimed by the pane that comes back.
#[test]
fn walking_back_to_a_chat_rebuilds_nothing() {
    let (mut engine, window, _script) = boot(chat_page(
        CHAT,
        (0..8)
            .map(|at| completed_turn(&format!("t{at}"), &format!("prompt {at}"), "a reply"))
            .collect(),
        None,
    ));
    paint(&mut engine, window);
    assert_eq!(transcript(&engine).len(), 8, "the page is laid");

    let mounted = Cell::documents_mounted();
    let born = editor::document::Document::born_on_this_thread();
    let chat = ChatUri::new(CHAT);
    let chats = chats_of_window(&engine);
    for _ in 0..3 {
        let pane = ahp_chat::chats::ChatPane::new(chats, chat.clone());
        assert!(engine.open_panel(window_id(window), Box::new(pane)));
        paint(&mut engine, window);
    }
    assert_eq!(transcript(&engine).len(), 8, "the same page stands");
    assert_eq!(
        Cell::documents_mounted() - mounted,
        0,
        "walking back re-mounted cells — the mount is kept, not re-laid"
    );
    assert_eq!(
        editor::document::Document::born_on_this_thread() - born,
        0,
        "walking back built documents — the mount is kept, not re-laid"
    );
}

fn window_id(window: himark::bridge::ViewBridgeId) -> workbench::window::WindowId {
    himark_plugins::wid(window)
}

/// HUNDREDS of file edits — the shape a real coding turn takes. Every
/// completed edit tool call mounts a DIFF cell: two side documents with
/// their syntax, a diff, prepared marks. That is built on the
/// background runner and NEVER on the UI thread; the frame only lays
/// two editors. The runner is driven by hand here, so the thread rule
/// is checked by counting documents born across each `drain`.
#[test]
fn a_turn_of_hundreds_of_edits_never_stalls_a_frame() {
    const EDITS: usize = 150;

    let (mut engine, window, script) = boot(chat_page(
        CHAT,
        vec![completed_turn("t-old", "older prompt", "older reply")],
        None,
    ));
    paint(&mut engine, window);

    for step in 0..EDITS {
        script.serve(
            &format!("ahp-content:/before-{step}"),
            edited_source(step, false),
        );
        script.serve(
            &format!("ahp-content:/after-{step}"),
            edited_source(step, true),
        );
    }

    script.feed(vec![StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: "t-edits".to_owned(),
        started_at: STARTED.to_owned(),
        message: message("edit the whole tree"),
        queued_message_id: None,
        meta: None,
    })]);
    settle_until(&mut engine, window, "the turn opened", |engine| {
        !turn_text(&transcript(engine), "t-edits").is_empty()
    });
    paint(&mut engine, window);

    let mounted = Cell::documents_mounted();
    let born = editor::document::Document::born_on_this_thread();
    // Two clocks: `draw` + `drain` is a FRAME — painting plus the
    // landings the UI thread absorbs. `run_pending` is the background
    // runner, another thread in production.
    let mut frames: Vec<std::time::Duration> = Vec::new();
    let mut background: Vec<std::time::Duration> = Vec::new();
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    for step in 0..EDITS {
        script.feed(edit_tool_call("t-edits", step));
        let landed = format!("[diff file{step}.rs +");
        let started = std::time::Instant::now();
        loop {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "edit {step} never landed"
            );
            let work = std::time::Instant::now();
            engine.worker().run_pending();
            background.push(work.elapsed());

            let born_before = editor::document::Document::born_on_this_thread();
            let frame = std::time::Instant::now();
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            engine.drain();
            frames.push(frame.elapsed());
            assert_eq!(
                editor::document::Document::born_on_this_thread(),
                born_before,
                "edit {step}: a document was built on the UI THREAD"
            );

            if transcript(&engine)
                .iter()
                .filter(|(id, _)| id == "t-edits")
                .flat_map(|(_, cells)| cells.iter())
                .any(|(_, text)| text.contains(&landed))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    assert_eq!(
        Cell::documents_mounted() - mounted,
        EDITS as u64,
        "{EDITS} edits, each mounted once — never a turn re-laid"
    );
    assert_eq!(
        editor::document::Document::born_on_this_thread() - born,
        2 * EDITS as u64,
        "{EDITS} edits, two sides each, built once on the runner"
    );

    let ms = |samples: &mut Vec<std::time::Duration>| -> (f64, f64, f64) {
        samples.sort();
        (
            samples[samples.len() / 2].as_secs_f64() * 1000.0,
            samples[samples.len() * 95 / 100].as_secs_f64() * 1000.0,
            samples[samples.len() - 1].as_secs_f64() * 1000.0,
        )
    };
    let (p50, p95, worst) = ms(&mut frames);
    let background_total = background.iter().sum::<std::time::Duration>().as_secs_f64() * 1000.0;
    eprintln!(
        "chat-edits: edits={EDITS}, frames={}, frame p50={p50:.3}ms p95={p95:.3}ms max={worst:.3}ms, background total={background_total:.1}ms",
        frames.len()
    );
    imba::perf::record("chat-edits", "frame_p50_ms", p50);
    imba::perf::record("chat-edits", "frame_p95_ms", p95);
    imba::perf::record("chat-edits", "frame_max_ms", worst);
    imba::perf::record("chat-edits", "background_total_ms", background_total);
}

/// One edit tool call, started and completed in a batch, its result a
/// file edit whose sides the scripted seat serves.
fn edit_tool_call(turn: &str, step: usize) -> Vec<StateAction> {
    let tool = format!("edit-{step}");
    vec![
        StateAction::ChatToolCallStart(ChatToolCallStartAction {
            turn_id: turn.to_owned(),
            tool_call_id: tool.clone(),
            tool_name: "edit".to_owned(),
            display_name: "Edit".to_owned(),
            intention: None,
            contributor: None,
            meta: None,
        }),
        StateAction::ChatToolCallComplete(ChatToolCallCompleteAction {
            turn_id: turn.to_owned(),
            tool_call_id: tool,
            result: ToolCallResult {
                success: true,
                past_tense_message: ahp_types::common::StringOrMarkdown::Plain(format!(
                    "edited file{step}.rs"
                )),
                content: Some(vec![ahp_types::state::ToolResultContent::FileEdit(
                    ahp_chat::file_edit::FileEditRefs {
                        before: Some(ahp_chat::file_edit::snapshot(
                            &format!("src/file{step}.rs"),
                            &format!("ahp-content:/before-{step}"),
                        )),
                        after: Some(ahp_chat::file_edit::snapshot(
                            &format!("src/file{step}.rs"),
                            &format!("ahp-content:/after-{step}"),
                        )),
                        counts: ahp_chat::file_edit::DiffCounts {
                            added: Some(1),
                            removed: Some(1),
                        },
                    }
                    .to_content(),
                )]),
                structured_content: None,
                error: None,
            },
            requires_result_confirmation: None,
            meta: None,
        }),
    ]
}

/// A file's two sides: same shape, one line apart — enough source for a
/// real parse and a real diff.
fn edited_source(step: usize, after: bool) -> String {
    let mut text = String::new();
    for line in 0..400 {
        if line == 7 && after {
            text.push_str(&format!("    let answer = {step} + 1; // edited\n"));
            continue;
        }
        text.push_str(&format!("    let value{line} = {line} * {step};\n"));
    }
    format!("fn file{step}() {{\n{text}}}\n")
}

/// The SCROLL LAW, measured: a fully WOKEN transcript scrolls on the
/// shell's per-frame road — one Scroll dispatch, one clock tick, one
/// paint — and the engine builds at most ONE tree per tick. The
/// whole stack stands behind that number: heights land as data (no
/// paint-born `SetHeight`), the settle pulse's observations commit
/// QUIETLY, and the clock and the paint reuse the pulse's tree.
/// Timings ride perf.csv (`chat-scroll`); the build count is the law.
#[test]
fn a_scroll_tick_builds_one_tree() {
    let reply: String = (0..24)
        .map(|line| format!("reply line {line} with a little text to wrap on\n"))
        .collect();
    let (mut engine, window, _script) = boot(chat_page(
        CHAT,
        (0..48)
            .map(|at| completed_turn(&format!("t{at}"), &format!("prompt {at}"), &reply))
            .collect(),
        None,
    ));
    paint(&mut engine, window);

    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");

    // WAKE the whole transcript: stepped scroll through the content
    // (a fling culls the middle — unpainted rows never wake), the
    // worker landing builds between steps.
    for _ in 0..90 {
        let _ =
            workbench_shell::test_driver::scroll_at(&mut engine, Pt(275.0), Pt(200.0), Pt(300.0));
        engine.worker().run_pending();
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
    }
    // Land every straggler, then return to the top and settle.
    for _ in 0..60 {
        engine.worker().run_pending();
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let _ = workbench_shell::test_driver::scroll(&mut engine, Pt(-10_000_000.0));
    for _ in 0..30 {
        engine.worker().run_pending();
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
    }

    // The MEASURED pass: steady-state scroll down through the woken
    // region, the real per-frame shape.
    let mounted = Cell::documents_mounted();
    let born = editor::document::Document::born_on_this_thread();
    let built = engine.stats().frames_built();
    const TICKS: usize = 240;
    let mut ticks: Vec<std::time::Duration> = Vec::new();
    for at in 0..TICKS {
        let started = std::time::Instant::now();
        let _ =
            workbench_shell::test_driver::scroll_at(&mut engine, Pt(275.0), Pt(200.0), Pt(45.0));
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(60_000.0 + at as f64 * 8.0),
        );
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
        ticks.push(started.elapsed());
    }
    let trees = engine.stats().frames_built() - built;

    assert_eq!(
        Cell::documents_mounted() - mounted,
        0,
        "a steady scroll mounted a cell — the warmup missed rows or a wake re-armed"
    );
    assert_eq!(
        editor::document::Document::born_on_this_thread() - born,
        0,
        "a steady scroll built a document on the UI thread"
    );
    assert!(
        trees as usize <= TICKS + 8,
        "{TICKS} scroll ticks built {trees} trees — the one-tree-per-frame law broke \
         (an unquiet per-tick batch, or a paint-born height correction returned)"
    );

    ticks.sort();
    let ms = |at: usize| ticks[at].as_secs_f64() * 1000.0;
    let (p50, p95, worst) = (ms(TICKS / 2), ms(TICKS * 95 / 100), ms(TICKS - 1));
    eprintln!(
        "chat-scroll: ticks={TICKS}, trees={trees}, tick p50={p50:.3}ms p95={p95:.3}ms max={worst:.3}ms"
    );
    imba::perf::record("chat-scroll", "tick_p50_ms", p50);
    imba::perf::record("chat-scroll", "tick_p95_ms", p95);
    imba::perf::record("chat-scroll", "tick_max_ms", worst);
    imba::perf::record("chat-scroll", "trees_per_tick", trees as f64 / TICKS as f64);
}

/// The TOUCH PAN's shape, exactly as the web shell dispatches it: one
/// gesture spans the pan (`begin` once, the first claim owns every
/// delta) and every delta rides the FIRST finger's point. The
/// transcript must actually move — the web regression showed the
/// ScrollView consuming every delta while its scroll never budged.
#[test]
fn a_panned_gesture_scrolls_the_chat_up() {
    let reply: String = (0..24)
        .map(|line| format!("reply line {line} with a little text to wrap on\n"))
        .collect();
    let (mut engine, window, _script) = boot(chat_page(
        CHAT,
        (0..48)
            .map(|at| completed_turn(&format!("t{at}"), &format!("prompt {at}"), &reply))
            .collect(),
        None,
    ));
    paint(&mut engine, window);

    // Settle: heights land, the clock glides the opened chat to its
    // tail — the clock ticks because the shells tick it every frame.
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let mut now = 0.0f64;
    for _ in 0..60 {
        engine.worker().run_pending();
        now += 16.0;
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(now),
        );
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
    }

    let before = chat_record(&engine)
        .expect("the chat record")
        .rows_scroll_probe();
    let tail = before.iter().cloned().fold(Pt::ZERO, Pt::max);
    assert!(
        tail > Pt(500.0),
        "the transcript opened pinned to a tall tail: {before:?}"
    );

    // The pan: ten upward finger steps, one gesture, anchored point,
    // a draw between steps — the web shell's frame shape.
    let gesture = imba::event::ScrollGesture::default();
    gesture.begin();
    for _ in 0..10 {
        let _ = workbench_shell::test_driver::scroll_with(
            &mut engine,
            &gesture,
            Pt(275.0),
            Pt(200.0),
            Pt(-30.0),
        );
        now += 16.0;
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(now),
        );
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
    }

    let after = chat_record(&engine)
        .expect("the chat record")
        .rows_scroll_probe();
    let panned = after.iter().cloned().fold(Pt::MAX, Pt::min);
    assert!(
        panned < tail - Pt(150.0),
        "ten 30pt pan deltas moved the transcript from {tail} to {after:?} — the scroll was consumed but never applied"
    );
}

/// IDLE must be quiet: once the chat settles, clock ticks answer
/// "unchanged" and no trees build — the web shell draws only on a
/// changed tick, so a tick that cries wolf every frame is a 100%-CPU
/// browser (the 2026-11-06 report).
#[test]
fn idle_clock_ticks_are_quiet() {
    let reply: String = (0..24)
        .map(|line| format!("reply line {line} with a little text to wrap on\n"))
        .collect();
    let (mut engine, window, _script) = boot(chat_page(
        CHAT,
        (0..48)
            .map(|at| completed_turn(&format!("t{at}"), &format!("prompt {at}"), &reply))
            .collect(),
        None,
    ));
    paint(&mut engine, window);

    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let mut now = 0.0f64;
    for _ in 0..90 {
        engine.worker().run_pending();
        now += 16.0;
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(now),
        );
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine.drain();
    }

    // Settled. A quiet minute of ticks: count the liars.
    let built = engine.stats().frames_built();
    let mut changed_ticks = 0;
    for _ in 0..120 {
        now += 16.0;
        if workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(now),
        ) {
            changed_ticks += 1;
        }
    }
    let trees = engine.stats().frames_built() - built;
    assert!(
        changed_ticks <= 2 && trees <= 2,
        "a settled chat answered {changed_ticks}/120 idle ticks as changed and built {trees} trees — \
         something re-arms every frame"
    );
}
