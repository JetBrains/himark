// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The script API's session half (docs/scripting-api.md) over a BARE
//! engine — no workbench, no windows — and a SCRIPTED wire: the test
//! owns what the host answers (the catalog, the session and chat
//! snapshots, every action of the chat, the older pages) and records
//! what the client dispatched. The chat channels are on a rebase loop
//! (docs/channels.md) whose host is the script. Pinned: the JSON each `Target` reads as when it
//! is read whole, that a snapshot is read one member at a time, that
//! two captures tell in O(1) whether a fold came between them, that an
//! operation runs the client's own roads and answers when the client
//! has taken it, and that an operation on a session not entered or a
//! chat not subscribed brings the client there and then completes.

use std::sync::{Arc, Mutex};

use ahp_types::actions::{
    ChatDeltaAction, ChatPendingMessageSetAction, ChatResponsePartAction, ChatToolCallReadyAction,
    ChatToolCallStartAction, ChatTurnCancelledAction, ChatTurnCompleteAction,
    ChatTurnStartedAction, StateAction,
};
use ahp_types::state::{
    ChatState, MarkdownResponsePart, Message, MessageKind, MessageOrigin, ResponsePart,
    SessionState, SessionSummary, Turn, TurnState,
};
use ahp_wire::client::{
    ChannelUri, ChatUri, ClientFuture, HostId, SessionOptions, SessionUri, TurnId, TurnsPage,
};
use hiahp::api::{capture, perform, Operation, Snapshot, Target};
use himark::app::{AppCommand, AppFonts, Himark, NoShell};
use serde_json::{json, Value};

const SESSION: &str = "ahp-session:/scripted";
const CHAT: &str = "ahp-chat:/scripted";
const CREATED: &str = "ahp-chat:/created";
const REFUSED: &str = "ahp-session:/refused";

// ----------------------------------------------------------------------
// The scripted wire.

struct Wire {
    /// The host of the session and chat channels, and the rebase loop
    /// on it.
    scripted_host: Arc<ahp_wire::channels::testing::ScriptedHost>,
    channels: ahp_wire::channels::Channels,
    /// The root channel's events, one poll's worth each.
    root: Mutex<std::collections::VecDeque<Vec<ahp_wire::client::ServerEvent>>>,
    older: Mutex<std::collections::HashMap<String, TurnsPage>>,
    parked: Mutex<Vec<std::task::Waker>>,
    /// Every action the client dispatched beside the rebase loop, with
    /// its channel.
    dispatched: Mutex<Vec<(String, StateAction)>>,
    cancelled: Mutex<Vec<String>>,
    created: Mutex<Vec<(Option<String>, Vec<String>)>>,
}

impl Wire {
    /// A host that serves the chats the tests open, each empty.
    fn new() -> Self {
        let (scripted_host, channels) =
            ahp_wire::channels::testing::ScriptedHost::start(&ahp_wire::wire::test_runtime());
        let wire = Self {
            scripted_host,
            channels,
            root: Mutex::default(),
            older: Mutex::default(),
            parked: Mutex::default(),
            dispatched: Mutex::default(),
            cancelled: Mutex::default(),
            created: Mutex::default(),
        };
        wire.scripted_host.serve(
            SESSION,
            ahp_types::state::SnapshotState::Session(Box::new(session_state())),
        );
        for chat in [CHAT, CREATED] {
            wire.serve(chat_state(chat, Vec::new(), None));
        }
        wire
    }

    /// The state a subscribe of the chat is answered with.
    fn serve(&self, state: ChatState) {
        self.scripted_host.serve(
            &state.resource.clone(),
            ahp_types::state::SnapshotState::Chat(Box::new(state)),
        );
    }

    /// The host applies `batch` to the scripted chat, on its own
    /// account.
    fn feed(&self, batch: Vec<StateAction>) {
        for action in batch {
            self.scripted_host.push(CHAT, action);
        }
    }

    /// The chats the client subscribed, in order.
    fn chat_subscribes(&self) -> usize {
        let subscribed = self.scripted_host.subscribed();
        subscribed.iter().filter(|channel| !channel.starts_with("ahp-session:")).count()
    }

    /// How many times the client subscribed a session.
    fn session_subscribes(&self) -> usize {
        let subscribed = self.scripted_host.subscribed();
        subscribed.iter().filter(|channel| channel.starts_with("ahp-session:")).count()
    }

    fn feed_root(&self, events: Vec<ahp_wire::client::ServerEvent>) {
        self.root.lock().expect("root").push_back(events);
        self.wake();
    }

    fn wake(&self) {
        for waker in self.parked.lock().expect("parked").drain(..) {
            waker.wake();
        }
    }

    /// Every action that reached the host: the ones dispatched beside
    /// the rebase loop, then the ones the loop sent.
    fn dispatched(&self) -> Vec<(String, StateAction)> {
        let mut dispatched = self.dispatched.lock().expect("dispatched").clone();
        dispatched.extend(self.scripted_host.sent());
        dispatched
    }

    /// The turns the client started, in order: the id it minted and
    /// the prompt.
    fn sent(&self) -> Vec<(String, String)> {
        self.dispatched()
            .into_iter()
            .filter_map(|(_, action)| match action {
                StateAction::ChatTurnStarted(started) => {
                    Some((started.turn_id, started.message.text))
                }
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
            unreachable!("the api tests never reach this seat road")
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
        let wire = Arc::clone(&self.0);
        Box::pin(std::future::poll_fn(move |cx| {
            wire.parked.lock().expect("parked").push(cx.waker().clone());
            match wire.root.lock().expect("root").pop_front() {
                Some(events) => std::task::Poll::Ready(events),
                None => std::task::Poll::Pending,
            }
        }))
    }

    fn create_session(
        &self,
        dirs: Vec<String>,
        options: SessionOptions,
    ) -> ClientFuture<Result<SessionUri, String>> {
        self.0
            .created
            .lock()
            .expect("created")
            .push((options.provider, dirs));
        ready(Ok(SessionUri::new(SESSION)))
    }

    fn subscribe_session(&self, session: SessionUri) -> ClientFuture<Result<SessionState, String>> {
        ready(match session.as_str() {
            SESSION => Ok(session_state()),
            _ => Err(format!("no such channel: {REFUSED}")),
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

    fn channels(&self) -> ahp_wire::channels::Channels {
        self.0.channels.clone()
    }

    unreached! {
        resolve_session_config(working_directory: Option<String>, config: Option<serde_json::Map<String, Value>>) -> ClientFuture<Result<ahp_types::commands::ResolveSessionConfigResult, String>>;
        dispose_session(session: SessionUri) -> ClientFuture<Result<(), String>>;
    }
}

impl ahp_wire::client::ChatClient for Seat {
    fn create_chat(&self, _session: SessionUri) -> ClientFuture<Result<ChatUri, String>> {
        ready(Ok(ChatUri::new(CREATED)))
    }

    /// The page behind the cursor, as the host sends it: an action
    /// of the chat channel.
    fn request_turns(
        &self,
        chat: ChatUri,
        cursor: Option<String>,
    ) -> ClientFuture<Result<(), String>> {
        let cursor = cursor.unwrap_or_default();
        let Some(page) = self.0.older.lock().expect("older").remove(&cursor) else {
            return ready(Err(format!("no page at {cursor}")));
        };
        self.0.scripted_host.push(
            chat.as_str(),
            StateAction::ChatTurnsLoaded(ahp_types::actions::ChatTurnsLoadedAction {
                turns: page.turns,
                turns_next_cursor: page.next_cursor,
            }),
        );
        ready(Ok(()))
    }

    fn start_turn(
        &self,
        _chat: ChatUri,
        _text: String,
        _attachments: Option<Vec<ahp_types::state::MessageAttachment>>,
        _model: Option<ahp_types::state::ModelSelection>,
    ) -> ClientFuture<Result<(), String>> {
        unreachable!("a send is an action applied to the chat channel")
    }

    fn cancel_turn(&self, _chat: ChatUri, turn: TurnId) -> ClientFuture<()> {
        self.0
            .cancelled
            .lock()
            .expect("cancelled")
            .push(turn.as_str().to_owned());
        ready(())
    }

    unreached! {
        subscribe_chat(chat: ChatUri) -> ClientFuture<Result<ChatState, String>>;
        poll_chat(chat: ChatUri) -> ClientFuture<Vec<StateAction>>;
        fetch_turns(chat: ChatUri, cursor: Option<String>) -> ClientFuture<Result<TurnsPage, String>>;
        read_file_edit(before: Option<String>, after: Option<String>) -> ClientFuture<Result<ahp_wire::client::FileEditContents, String>>;
    }
}

// ----------------------------------------------------------------------
// Wire values.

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

fn config() -> Value {
    json!({
        "schema": {
            "type": "object",
            "properties": {
                "permissionMode": {
                    "type": "string",
                    "title": "Permission mode",
                    "enum": ["default", "acceptEdits"],
                },
            },
        },
        "values": { "permissionMode": "default" },
    })
}

fn session_state() -> SessionState {
    serde_json::from_value(json!({
        "provider": "scripted",
        "title": "a session",
        "status": 1,
        "lifecycle": "ready",
        "activeClients": [],
        "config": config(),
        "chats": [chat_summary()],
        "defaultChat": CHAT,
    }))
    .expect("a session state")
}

fn chat_summary() -> Value {
    json!({ "resource": CHAT, "title": "scripted chat", "status": 0, "modifiedAt": "" })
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

fn chat_state(chat: &str, turns: Vec<Turn>, cursor: Option<&str>) -> ChatState {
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

fn started(turn: &str, text: &str) -> StateAction {
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: turn.to_owned(),
        started_at: "2026-12-12T00:00:00.000Z".to_owned(),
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

fn queued(id: &str, text: &str) -> StateAction {
    StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
        kind: ahp_types::state::PendingMessageKind::Queued,
        id: id.to_owned(),
        message: message(text),
    })
}

fn complete(turn: &str) -> StateAction {
    StateAction::ChatTurnComplete(ChatTurnCompleteAction {
        turn_id: turn.to_owned(),
        duration: 1,
        meta: None,
    })
}

fn cancelled(turn: &str) -> StateAction {
    StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
        turn_id: turn.to_owned(),
        duration: 1,
        meta: None,
    })
}

fn tool_asks(turn: &str, tool: &str, invocation: &str) -> Vec<StateAction> {
    vec![
        StateAction::ChatToolCallStart(ChatToolCallStartAction {
            turn_id: turn.to_owned(),
            tool_call_id: tool.to_owned(),
            tool_name: "bash".to_owned(),
            display_name: "Bash".to_owned(),
            intention: None,
            contributor: None,
            meta: None,
        }),
        StateAction::ChatToolCallReady(ChatToolCallReadyAction {
            turn_id: turn.to_owned(),
            tool_call_id: tool.to_owned(),
            meta: None,
            contributor: None,
            intention: None,
            invocation_message: ahp_types::common::StringOrMarkdown::Plain(invocation.to_owned()),
            tool_input: None,
            confirmation_title: None,
            risk_assessment: None,
            edits: None,
            editable: None,
            confirmed: None,
            options: None,
        }),
    ]
}

// ----------------------------------------------------------------------
// The harness.

struct Client {
    app: Himark,
    host: HostId,
    wire: Arc<Wire>,
}

/// One operation's answer, when it came.
#[derive(Clone, Default)]
struct Answer(Arc<Mutex<Option<Result<Value, String>>>>);

impl Answer {
    fn get(&self) -> Option<Result<Value, String>> {
        self.0.lock().expect("answer").clone()
    }
}

struct Run {
    operation: Operation,
    answer: Answer,
}

impl imba::command::DynamicOnceCommand for Run {
    fn perform(
        self: Box<Self>,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let answer = self.answer;
        perform(
            store,
            ui,
            self.operation,
            Box::new(move |result| {
                let previous = answer.0.lock().expect("answer").replace(result);
                assert!(previous.is_none(), "done is called exactly once");
            }),
            fx,
        );
    }
}

/// Session-channel actions folded the way the session's poller folds
/// them.
struct FoldSession(Vec<StateAction>);

impl imba::command::DynamicOnceCommand for FoldSession {
    fn perform(
        self: Box<Self>,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        let host = hiahp::api::resolve_host(store, "scripted").expect("the scripted host");
        let key = ahp_wire::SessionId {
            host,
            session: SessionUri::new(SESSION),
        };
        ahp_session::session::channel::apply_channel_actions(store, &key, &self.0, fx);
    }
}

/// A batch that does nothing of its own.
struct Nudge;

impl imba::command::DynamicOnceCommand for Nudge {
    fn perform(
        self: Box<Self>,
        _store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
    ) {
    }
}

impl Client {
    /// A bare engine with the AHP plugin and one scripted host,
    /// connected and listed.
    fn boot() -> Self {
        let mut app = Himark::new(AppFonts::embedded(), Arc::new(NoShell), Vec::new());
        app.install_host_loop();
        let plugins: Vec<Box<dyn himark::plugin::Plugin>> = vec![Box::new(hiahp::AhpPlugin)];
        himark::plugin::install_all(&mut app, &plugins);
        let wire = Arc::new(Wire::new());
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
        let mut client = Self { app, host, wire };
        client.settle_until("the host connected and listed", |client| {
            client.read(Target::Host {
                host: "scripted".to_owned(),
            })["status"]
                == "connected"
                && client.read(Target::Sessions {
                    host: "scripted".to_owned(),
                }) != json!([])
        });
        client
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.app.worker().run_pending();
            self.app.drain();
        }
    }

    fn settle_until(&mut self, what: &str, mut done: impl FnMut(&Client) -> bool) {
        let started = std::time::Instant::now();
        // A batch even when nothing is owed: the lanes run at batch
        // tails, and the first one is what connects the host.
        self.app
            .perform_batch(vec![AppCommand::Verb(imba::command::Verb::once(Nudge))]);
        self.settle();
        while !done(self) {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "never settled: {what}"
            );
            self.settle();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Wait until the rebase loop, which sends on its own task, has
    /// sent `count` turns.
    fn await_sent(&mut self, count: usize) {
        self.settle_until("the turns reached the host", |client| {
            client.wire.sent().len() >= count
        });
    }

    fn try_read(&self, target: Target) -> Result<Value, String> {
        capture(self.app.store(), &target).map(|snapshot| snapshot.json())
    }

    fn snapshot(&self, target: &Target) -> Snapshot {
        capture(self.app.store(), target).expect("the target reads")
    }

    /// A batch that folds nothing.
    fn nudge(&mut self) {
        self.app
            .perform_batch(vec![AppCommand::Verb(imba::command::Verb::once(Nudge))]);
        self.settle();
    }

    fn fold_session(&mut self, actions: Vec<StateAction>) {
        self.app
            .perform_batch(vec![AppCommand::Verb(imba::command::Verb::once(
                FoldSession(actions),
            ))]);
        self.settle();
    }

    /// The ids of the chat's turns, oldest first.
    fn turn_ids(&self) -> Vec<String> {
        turn_ids(&self.chat())
    }

    fn read(&self, target: Target) -> Value {
        self.try_read(target).expect("the target reads")
    }

    /// Hand the client an operation; the answer fills when `done` is
    /// called.
    fn start(&mut self, operation: Operation) -> Answer {
        let answer = Answer::default();
        self.app
            .perform_batch(vec![AppCommand::Verb(imba::command::Verb::once(Run {
                operation,
                answer: answer.clone(),
            }))]);
        answer
    }

    /// An operation and its answer, however many landings it takes.
    fn run(&mut self, operation: Operation) -> Result<Value, String> {
        let answer = self.start(operation);
        self.settle_until("the operation answered", |_| answer.get().is_some());
        let answer = answer.get().expect("an answer");
        // A send answers when the client has applied it, and the
        // rebase loop sends on its own task: what the script has the
        // host do next comes after the host has the turn.
        if let Some(turn) = answer
            .as_ref()
            .ok()
            .and_then(|answer| answer.get("turn"))
            .and_then(Value::as_str)
        {
            self.settle_until("the turn reached the host", |client| {
                client.wire.sent().iter().any(|(sent, _)| sent == turn)
            });
        }
        answer
    }

    fn enter(&mut self) {
        assert_eq!(
            self.run(operation(json!({ "op": "enter" }))),
            Ok(Value::Null)
        );
    }

    fn chat(&self) -> Value {
        self.read(target(json!({ "kind": "chat" })))
    }

    fn turn(&self, turn: &str) -> Value {
        self.read(target(json!({ "kind": "turn", "turn": turn })))
    }

    fn session(&self) -> Value {
        self.read(target(json!({ "kind": "session" })))
    }
}

/// An operation or a target as a script names it, on the scripted
/// host and session unless the JSON says otherwise.
fn addressed(mut named: Value) -> Value {
    let fields = named.as_object_mut().expect("an object");
    fields.entry("host").or_insert(json!("scripted"));
    fields.entry("session").or_insert(json!(SESSION));
    named
}

fn turn_ids(chat: &Value) -> Vec<String> {
    chat["turns"]
        .as_array()
        .expect("the turns")
        .iter()
        .map(|turn| turn["id"].as_str().expect("a turn id").to_owned())
        .collect()
}

fn operation(named: Value) -> Operation {
    serde_json::from_value(addressed(named)).expect("an operation")
}

fn target(named: Value) -> Target {
    serde_json::from_value(addressed(named)).expect("a target")
}

// ----------------------------------------------------------------------
// Reads.

#[test]
fn a_host_and_its_sessions_read_as_json() {
    let client = Client::boot();
    let host = json!({
        "id": "host-1",
        "name": "scripted",
        "status": "connected",
        "machine": "build-box",
        "os": "linux",
        "home": "file:///home/me",
        "agents": [],
    });
    assert_eq!(client.read(Target::Hosts), json!([host]));
    // A host answers to its identity, its registered name and its
    // machine name.
    for name in ["host-1", "scripted", "build-box"] {
        assert_eq!(
            client.read(Target::Host {
                host: name.to_owned()
            }),
            host
        );
    }
    assert_eq!(
        hiahp::api::host_key(client.app.store(), client.host).as_deref(),
        Some("host-1")
    );
    assert_eq!(
        client
            .try_read(Target::Host {
                host: "nobody".to_owned()
            })
            .err()
            .as_deref(),
        Some("unknown host: nobody")
    );

    assert_eq!(
        client.read(Target::Sessions {
            host: "host-1".to_owned()
        }),
        json!([summary()]),
        "the summaries are AHP's, passed through"
    );
}

#[test]
fn a_session_reads_its_summary_and_once_entered_its_channel() {
    let mut client = Client::boot();
    assert_eq!(
        client.session(),
        json!({ "uri": SESSION, "summary": summary(), "entered": false }),
        "reading does not enter"
    );
    assert_eq!(client.wire.session_subscribes(), 0);

    client.enter();
    assert_eq!(
        client.session(),
        json!({
            "uri": SESSION,
            "summary": summary(),
            "entered": true,
            "provider": "scripted",
            "chats": [chat_summary()],
            "defaultChat": CHAT,
            "workingDirectories": [],
            "config": config(),
        })
    );

    // Entered already: answered at once, no second subscribe.
    let again = client.start(operation(json!({ "op": "enter" })));
    assert_eq!(again.get(), Some(Ok(Value::Null)));
    assert_eq!(client.wire.session_subscribes(), 1);
}

#[test]
fn a_chat_not_opened_reads_idle_and_reading_does_not_load() {
    let mut client = Client::boot();
    assert_eq!(
        client
            .try_read(target(json!({ "kind": "chat" })))
            .err()
            .as_deref(),
        Some("the session is not entered: its default chat is not known")
    );
    let idle = |title: &str| {
        json!({
            "uri": CHAT,
            "title": title,
            "link": "idle",
            "turns": [],
            "older": false,
            "queue": [],
        })
    };
    assert_eq!(
        client.read(target(json!({ "kind": "chat", "chat": CHAT }))),
        idle("")
    );

    client.enter();
    assert_eq!(client.chat(), idle("scripted chat"));
    client.settle();
    assert_eq!(client.wire.chat_subscribes(), 0);
    assert_eq!(
        client
            .try_read(target(json!({ "kind": "turn", "turn": "t1" })))
            .err()
            .as_deref(),
        Some("the chat ahp-chat:/scripted holds no turn t1")
    );
}

#[test]
fn changes_and_comments_read_as_the_client_holds_them() {
    let mut client = Client::boot();
    let changes = target(json!({ "kind": "changes" }));
    let comments = target(json!({ "kind": "comments" }));
    assert_eq!(client.read(changes.clone()), json!([]), "not entered");
    assert_eq!(client.read(comments.clone()), json!([]));
    client.enter();
    assert_eq!(client.read(changes.clone()), json!([]));
    assert_eq!(client.read(comments.clone()), json!([]));

    let key = ahp_wire::SessionId {
        host: client.host,
        session: SessionUri::new(SESSION),
    };
    let location = |kind, path: &[&str]| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("local"),
            path.iter()
                .map(|segment| segment.to_string())
                .collect::<Vec<_>>(),
        )
    };
    let folder = location(
        editor::location::ResourceType::directory(),
        &["srv", "repo"],
    );
    let file = |name: &str| {
        location(
            editor::location::ResourceType::document(),
            &["srv", "repo", "src", name],
        )
    };
    client.app.with_store(|store| {
        use changesview::hichanges::{ChangeEntry, Changes, ChangesStatus, DigestedChangeset};
        let state = ahp_session::session::state::Hosts::state(store, &key)
            .expect("the entered session's row")
            .clone();
        Changes::ensure_working_set(store, state.changes(), &folder);
        Changes::adopt_snapshot(
            store,
            state.changes(),
            &folder,
            Ok(DigestedChangeset {
                status: ChangesStatus::Ready,
                entries: vec![
                    ChangeEntry::assembled(
                        "1".to_owned(),
                        vec!["src".to_owned(), "a.rs".to_owned()],
                        file("a.rs"),
                        Some(file("a.rs")),
                        None,
                        Some(3),
                        Some(1),
                    ),
                    ChangeEntry::assembled(
                        "2".to_owned(),
                        vec!["src".to_owned(), "new.rs".to_owned()],
                        file("new.rs"),
                        None,
                        None,
                        None,
                        None,
                    ),
                ],
            }),
        );
        comments::Comments::land_seeds(
            store,
            state.comments(),
            vec![comments::CommentSeed {
                id: "c1".to_owned(),
                location: file("a.rs"),
                range: Some(
                    documents::text_ext::LineCol { line: 2, col: 0 }
                        ..documents::text_ext::LineCol { line: 2, col: 7 },
                ),
                turn_id: "t1".to_owned(),
                resolved: false,
                entries: vec![comments::EntryRecord {
                    id: "e1".to_owned(),
                    text: text::text::Text::from_string_exact("why?"),
                    ours: false,
                }],
            }],
        );
    });

    assert_eq!(
        client.read(changes),
        json!([{
            "label": "repo",
            "folder": "/srv/repo",
            "status": "ready",
            "entries": [
                { "status": "M", "path": "src/a.rs", "additions": 3, "deletions": 1 },
                { "status": "A", "path": "src/new.rs" },
            ],
        }])
    );
    assert_eq!(
        client.read(comments),
        json!([{
            "id": "c1",
            "location": "/srv/repo/src/a.rs",
            "range": { "start": { "line": 2, "col": 0 }, "end": { "line": 2, "col": 7 } },
            "turnId": "t1",
            "resolved": false,
            "entries": [{ "id": "e1", "text": "why?", "ours": false }],
        }])
    );
}

// ----------------------------------------------------------------------
// Reading in place, and telling two captures apart.

fn node(value: Option<hisnapshot::Value>) -> Arc<dyn hisnapshot::Node> {
    match value {
        Some(hisnapshot::Value::Node(node)) => node,
        _ => panic!("a node"),
    }
}

fn text(value: Option<hisnapshot::Value>) -> Arc<dyn hisnapshot::TextModel> {
    match value {
        Some(hisnapshot::Value::Text(text)) => text,
        _ => panic!("a text"),
    }
}

/// A script holds a snapshot and reads it on its worker thread.
#[test]
fn a_snapshot_crosses_threads() {
    fn crosses<T: Send + Sync + 'static>() {}
    crosses::<Snapshot>();
}

#[test]
fn a_long_chat_is_read_one_member_at_a_time() {
    const TURNS: usize = 10_000;
    let mut client = Client::boot();
    client.wire.serve(chat_state(
        CHAT,
        (0..TURNS)
            .map(|at| completed_turn(&format!("t{at}"), "ask", &format!("first of {at}\nsecond")))
            .collect(),
        None,
    ));
    assert_eq!(
        client.run(operation(json!({ "op": "enterChat" }))),
        Ok(Value::Null)
    );

    // The members a script touches, and nothing else: the root, the
    // length of the turns, the last turn, one part, one line of its
    // text. That each of these reaches a bounded number of turns and
    // parts — no member walks the conversation — is counted in
    // ahp-chat's `a_long_chat_is_read_one_member_at_a_time`; here the
    // same reads go through the capture a script holds.
    let chat = target(json!({ "kind": "chat" }));
    let snapshot = client.snapshot(&chat);
    let root = node(Some(snapshot.value()));
    let turns = node(root.get("turns"));
    assert_eq!(turns.len(), Some(TURNS));
    let last = node(turns.at(TURNS - 1));
    assert!(matches!(
        last.get("id"),
        Some(hisnapshot::Value::Json(id)) if id == "t9999"
    ));
    let parts = node(last.get("parts"));
    assert_eq!(parts.len(), Some(1));
    let said = text(node(parts.at(0)).get("text"));
    assert_eq!(said.line(0).as_deref(), Some("first of 9999"));
    assert_eq!(said.line_count(), 2);
    assert!(turns.at(TURNS).is_none());

    // The turn read on its own is the turn the chat lists.
    let turn = client.snapshot(&target(json!({ "kind": "turn", "turn": "t9999" })));
    assert_eq!(
        turn.json(),
        hisnapshot::materialize(&hisnapshot::Value::Node(last))
    );
    // Two captures of the long chat are told apart without a read.
    assert!(snapshot.same(&client.snapshot(&chat)));
}

/// The captures of some targets, and which of them a fold moved.
struct Watch {
    targets: Vec<(&'static str, Target)>,
    held: Vec<Snapshot>,
}

impl Watch {
    fn over(client: &Client, targets: Vec<(&'static str, Target)>) -> Self {
        let held = targets
            .iter()
            .map(|(_, target)| client.snapshot(target))
            .collect();
        Self { targets, held }
    }

    /// The targets that read differently since the last look — by
    /// `same`, which must agree with the JSON whenever the JSON
    /// moved.
    fn moved(&mut self, client: &Client) -> Vec<&'static str> {
        let fresh: Vec<Snapshot> = self
            .targets
            .iter()
            .map(|(_, target)| client.snapshot(target))
            .collect();
        let moved = self
            .targets
            .iter()
            .zip(self.held.iter().zip(&fresh))
            .filter_map(|((name, _), (held, fresh))| {
                let same = held.same(fresh);
                assert!(same || !fresh.same(held), "{name}: same() is symmetric");
                assert!(
                    !same || held.json() == fresh.json(),
                    "{name}: same() said nothing moved, and the JSON did"
                );
                (!same).then_some(*name)
            })
            .collect();
        self.held = fresh;
        moved
    }
}

#[test]
fn two_captures_tell_whether_a_fold_came_between_them() {
    let mut client = Client::boot();
    let key = ahp_wire::SessionId {
        host: client.host,
        session: SessionUri::new(SESSION),
    };
    let named = |kind: &str| target(json!({ "kind": kind }));
    let mut catalog = Watch::over(
        &client,
        vec![
            ("hosts", Target::Hosts),
            ("host", named("host")),
            ("sessions", named("sessions")),
            ("session", named("session")),
        ],
    );
    let none: [&str; 0] = [];

    // Nothing in between, and a batch that folds nothing.
    assert_eq!(catalog.moved(&client), none);
    client.nudge();
    assert_eq!(catalog.moved(&client), none, "an unrelated batch");

    // The session is entered: its channel appears. The host's own
    // record and its sessions list did not change.
    client.enter();
    assert_eq!(catalog.moved(&client), ["session"], "entered");

    // The channel folds: config, folders, chats.
    assert_eq!(
        client.run(operation(
            json!({ "op": "setConfig", "key": "permissionMode", "value": "acceptEdits" })
        )),
        Ok(Value::Null)
    );
    assert_eq!(catalog.moved(&client), ["session"], "config");
    client.fold_session(vec![StateAction::SessionWorkingDirectorySet(
        ahp_types::actions::SessionWorkingDirectorySetAction {
            directory: "file:///srv/repo".to_owned(),
        },
    )]);
    assert_eq!(catalog.moved(&client), ["session"], "folders");
    assert_eq!(
        client.session()["workingDirectories"],
        json!(["file:///srv/repo"])
    );
    client.fold_session(vec![StateAction::SessionChatAdded(
        serde_json::from_value(json!({
            "summary": { "resource": "ahp-chat:/second", "title": "second", "status": 0, "modifiedAt": "" },
        }))
        .expect("a chat added"),
    )]);
    assert_eq!(catalog.moved(&client), ["session"], "chats");
    assert_eq!(
        client.read(target(
            json!({ "kind": "chat", "chat": "ahp-chat:/second" })
        ))["title"],
        "second",
        "an unopened chat's title is the channel's, by key"
    );

    // A summary merges: the sessions list and the session read it.
    client
        .wire
        .feed_root(vec![ahp_wire::client::ServerEvent::SessionChanged {
            session: SessionUri::new(SESSION),
            changes: ahp_types::notifications::PartialSessionSummary {
                title: Some("renamed".to_owned()),
                ..Default::default()
            },
        }]);
    client.settle_until("the summary merged", |client| {
        client.session()["summary"]["title"] == "renamed"
    });
    assert_eq!(catalog.moved(&client), ["sessions", "session"], "summary");

    // The host's status: the host and the hosts list, not its
    // sessions.
    client.app.with_store(|store| {
        ahp_session::session::agents::Agents::set_status(
            store,
            key.host,
            ahp_session::session::state::HostStatus::Reconnecting,
        )
    });
    assert_eq!(catalog.moved(&client), ["hosts", "host"], "status");

    // ------------------------------------------------------------
    // Chats and turns.
    let first = client
        .run(operation(json!({ "op": "send", "text": "one" })))
        .expect("the send")["turn"]
        .as_str()
        .expect("a turn id")
        .to_owned();
    assert_eq!(
        client.run(operation(json!({ "op": "newChat" }))),
        Ok(json!({ "uri": "ahp-chat:/created" }))
    );
    assert_eq!(
        client.run(operation(
            json!({ "op": "enterChat", "chat": "ahp-chat:/created" })
        )),
        Ok(Value::Null)
    );
    let mut chats = Watch::over(
        &client,
        vec![
            ("chat", named("chat")),
            ("turn", target(json!({ "kind": "turn", "turn": first }))),
            (
                "other",
                target(json!({ "kind": "chat", "chat": "ahp-chat:/created" })),
            ),
        ],
    );
    assert_eq!(chats.moved(&client), none);
    client.nudge();
    assert_eq!(chats.moved(&client), none, "an unrelated batch");
    client.wire.feed(vec![markdown(&first, "p1", "so")]);
    client.settle_until("a part landed", |client| {
        client.turn(&first)["parts"][0]["text"] == "so"
    });
    assert_eq!(chats.moved(&client), ["chat", "turn"], "a part");
    client.wire.feed(vec![delta(&first, "p1", " it goes")]);
    client.settle_until("a delta landed", |client| {
        client.turn(&first)["parts"][0]["text"] == "so it goes"
    });
    assert_eq!(
        chats.moved(&client),
        ["chat", "turn"],
        "a delta into a part of the live turn"
    );

    client.wire.feed(tool_asks(&first, "c1", "rm -rf /"));
    client.settle_until("the ask stands", |client| {
        client.chat().get("ask").is_some()
    });
    assert_eq!(chats.moved(&client), ["chat", "turn"], "an ask appears");
    assert_eq!(
        client.run(operation(json!({ "op": "answer", "option": "approve" }))),
        Ok(Value::Null)
    );
    assert_eq!(client.chat().get("ask"), None);
    assert!(
        chats.moved(&client).contains(&"chat"),
        "the ask is answered"
    );

    client.wire.feed(vec![queued("q1", "later")]);
    client.settle_until("a message queued", |client| {
        client.chat()["queue"][0]["id"] == "q1"
    });
    assert_eq!(chats.moved(&client), ["chat"], "the queue, and no turn");

    client.wire.feed(vec![complete(&first)]);
    client.settle_until("the turn completed", |client| {
        client.turn(&first)["life"] == "complete"
    });
    assert_eq!(chats.moved(&client), ["chat", "turn"], "the turn completes");

    // A fold in the other chat is not this chat's.
    client
        .run(operation(
            json!({ "op": "send", "chat": "ahp-chat:/created", "text": "elsewhere" }),
        ))
        .expect("the send to the other chat");
    assert_eq!(chats.moved(&client), ["other"], "only chat B folded");

    // A new turn in this one.
    client
        .run(operation(json!({ "op": "send", "text": "two" })))
        .expect("the second send");
    assert_eq!(chats.moved(&client), ["chat"], "a new turn");
    assert_eq!(
        catalog.moved(&client),
        none,
        "chat folds are not the catalog's"
    );

    // ------------------------------------------------------------
    // Changes and comments.
    let mut session = Watch::over(
        &client,
        vec![
            ("changes", named("changes")),
            ("comments", named("comments")),
        ],
    );
    let state = ahp_session::session::state::Hosts::state(client.app.store(), &key)
        .expect("the entered session's row")
        .clone();
    let location = |kind, path: &[&str]| {
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("local"),
            path.iter()
                .map(|segment| segment.to_string())
                .collect::<Vec<_>>(),
        )
    };
    let folder = |name: &str| location(editor::location::ResourceType::directory(), &["srv", name]);
    let file = location(
        editor::location::ResourceType::document(),
        &["srv", "repo", "a.rs"],
    );
    let land = |client: &mut Client, folder: &editor::location::ResourceLocation, added: i64| {
        client.app.with_store(|store| {
            use changesview::hichanges::{ChangeEntry, Changes, ChangesStatus, DigestedChangeset};
            Changes::ensure_working_set(store, state.changes(), folder);
            Changes::adopt_snapshot(
                store,
                state.changes(),
                folder,
                Ok(DigestedChangeset {
                    status: ChangesStatus::Ready,
                    entries: vec![ChangeEntry::assembled(
                        "1".to_owned(),
                        vec!["a.rs".to_owned()],
                        file.clone(),
                        Some(file.clone()),
                        None,
                        Some(added),
                        None,
                    )],
                }),
            );
        })
    };
    let seed = |id: &str| comments::CommentSeed {
        id: id.to_owned(),
        location: file.clone(),
        range: None,
        turn_id: String::new(),
        resolved: false,
        entries: vec![comments::EntryRecord {
            id: "e1".to_owned(),
            text: text::text::Text::from_string_exact("why?\nreally"),
            ours: false,
        }],
    };

    land(&mut client, &folder("zeta"), 1);
    assert_eq!(session.moved(&client), ["changes"], "a change set landed");
    land(&mut client, &folder("alpha"), 2);
    assert_eq!(session.moved(&client), ["changes"], "a second set");
    land(&mut client, &folder("zeta"), 3);
    assert_eq!(session.moved(&client), ["changes"], "a set's entries moved");
    assert_eq!(
        client.read(named("changes")),
        json!([
            // The set the client minted for the folder the session
            // was granted above; no snapshot has answered for it.
            { "label": "repo", "folder": "/srv/repo", "status": "computing", "entries": [] },
            {
                "label": "zeta",
                "folder": "/srv/zeta",
                "status": "ready",
                "entries": [{ "status": "M", "path": "a.rs", "additions": 3 }],
            },
            {
                "label": "alpha",
                "folder": "/srv/alpha",
                "status": "ready",
                "entries": [{ "status": "M", "path": "a.rs", "additions": 2 }],
            },
        ]),
        "the sets in the order the client minted them"
    );

    client.app.with_store(|store| {
        comments::Comments::land_seeds(store, state.comments(), vec![seed("c2"), seed("c1")])
    });
    assert_eq!(session.moved(&client), ["comments"], "comments landed");
    client.app.with_store(|store| {
        comments::Comments::update_record(store, state.comments(), &"c1".to_owned(), |record| {
            record.resolved = true
        })
    });
    assert_eq!(session.moved(&client), ["comments"], "a comment was edited");
    let read = client.read(named("comments"));
    assert_eq!(
        (&read[0]["id"], &read[1]["id"], &read[1]["resolved"]),
        (&json!("c2"), &json!("c1"), &json!(true)),
        "the records in the order they arrived"
    );
    // An entry's text is its rope, read by line.
    let comments = client.snapshot(&named("comments"));
    let entries = node(node(node(Some(comments.value())).at(0)).get("entries"));
    let said = text(node(entries.at(0)).get("text"));
    assert_eq!(said.line_count(), 2);
    assert_eq!(said.line(1).as_deref(), Some("really"));

    // A removal moves the last record into the freed place.
    client.app.with_store(|store| {
        comments::Comments::land_seeds(store, state.comments(), vec![seed("c3")]);
        comments::Comments::fold_deltas(
            store,
            state.comments(),
            vec![comments::CommentDelta::Removed {
                id: "c2".to_owned(),
            }],
        )
    });
    assert_eq!(session.moved(&client), ["comments"], "a comment left");
    let read = client.read(named("comments"));
    assert_eq!(
        read.as_array()
            .expect("the records")
            .iter()
            .map(|record| record["id"].as_str().expect("an id"))
            .collect::<Vec<_>>(),
        ["c3", "c1"]
    );
    assert_eq!(
        catalog.moved(&client),
        none,
        "nor are a session's collections"
    );
    assert_eq!(chats.moved(&client), none);
}

// ----------------------------------------------------------------------
// Operations.

#[test]
fn a_send_to_a_session_not_entered_enters_subscribes_and_sends() {
    let mut client = Client::boot();
    client.wire.scripted_host.hold(CHAT, true);

    let answer = client.start(operation(json!({ "op": "send", "text": "hello" })));
    client.settle_until("the client entered and asked for the chat", |client| {
        client.wire.chat_subscribes() == 1
    });
    client.settle();
    assert_eq!(
        client.session()["entered"],
        true,
        "the send entered the session"
    );
    assert_eq!(client.chat()["link"], "subscribing");
    assert_eq!(answer.get(), None, "parked until the chat's feed is ready");
    assert_eq!(client.wire.sent(), []);

    client.wire.scripted_host.hold(CHAT, false);
    client.settle_until("the parked send answered", |_| answer.get().is_some());
    let turn = answer
        .get()
        .expect("an answer")
        .expect("the send was taken")["turn"]
        .as_str()
        .expect("a turn id")
        .to_owned();

    // The write-ahead fold: the turn is in the model the views paint
    // from, live, and the very action was dispatched on the chat.
    client.await_sent(1);
    assert_eq!(client.wire.sent(), [(turn.clone(), "hello".to_owned())]);
    assert_eq!(
        client.chat()["turns"],
        json!([client.turn(&turn)]),
        "a chat's turns are the turns themselves"
    );
    assert_eq!(client.chat()["live"], json!(turn));
    assert_eq!(
        client.turn(&turn),
        json!({ "id": turn, "prompt": "hello", "parts": [], "life": "live" })
    );
    assert_eq!(client.wire.session_subscribes(), 1);

    // The host's echo changes nothing; its answer folds into the
    // same turn.
    client.wire.feed(vec![
        started(&turn, "hello"),
        markdown(&turn, "p1", "hi there"),
        complete(&turn),
    ]);
    client.settle_until("the turn completed", |client| {
        client.turn(&turn)["life"] == "complete"
    });
    assert_eq!(
        client.turn(&turn),
        json!({
            "id": turn,
            "prompt": "hello",
            "parts": [{ "kind": "said", "voice": "agent", "text": "hi there" }],
            "life": "complete",
        })
    );
    assert_eq!(client.turn_ids(), [turn.clone()], "one turn, not two");
    assert_eq!(client.chat().get("live"), None);
}

#[test]
fn two_operations_on_a_session_not_entered_enter_it_once() {
    let mut client = Client::boot();
    let first = client.start(operation(json!({ "op": "send", "text": "one" })));
    let stop = client.start(operation(json!({ "op": "stop" })));
    client.settle_until("both answered", |_| {
        first.get().is_some() && stop.get().is_some()
    });
    assert!(first.get().expect("an answer").is_ok());
    assert_eq!(stop.get(), Some(Ok(Value::Null)));
    assert_eq!(client.wire.session_subscribes(), 1);
    assert_eq!(client.wire.chat_subscribes(), 1);
}

#[test]
fn a_send_at_a_running_turn_completes_when_its_turn_is_created() {
    let mut client = Client::boot();
    let first = client
        .run(operation(json!({ "op": "send", "text": "one" })))
        .expect("the first send")["turn"]
        .as_str()
        .expect("a turn id")
        .to_owned();

    // The composer's rule: a prompt at a running turn cancels it and
    // goes out the moment it ends.
    let second = client.start(operation(json!({ "op": "send", "text": "two" })));
    client.settle_until("the running turn was cancelled", |client| {
        *client.wire.cancelled.lock().unwrap() == [first.clone()]
    });
    assert_eq!(second.get(), None, "parked behind the running turn");
    client.await_sent(1);
    assert_eq!(client.wire.sent().len(), 1);

    client.wire.feed(vec![cancelled(&first)]);
    client.settle_until("the parked send answered", |_| second.get().is_some());
    let turn = second
        .get()
        .expect("an answer")
        .expect("the send was taken")["turn"]
        .as_str()
        .expect("a turn id")
        .to_owned();
    assert_ne!(turn, first);
    assert_eq!(client.turn_ids(), [first.clone(), turn.clone()]);
    client.await_sent(2);
    assert_eq!(client.wire.sent()[1], (turn, "two".to_owned()));
}

#[test]
fn a_stop_drops_a_parked_send() {
    let mut client = Client::boot();
    client
        .run(operation(json!({ "op": "send", "text": "one" })))
        .expect("the first send");
    let second = client.start(operation(json!({ "op": "send", "text": "two" })));
    assert_eq!(second.get(), None);

    assert_eq!(
        client.run(operation(json!({ "op": "stop" }))),
        Ok(Value::Null)
    );
    client.settle_until("the parked send heard of the stop", |_| {
        second.get().is_some()
    });
    assert_eq!(
        second.get(),
        Some(Err(
            "the chat was stopped before the message was sent".to_owned()
        ))
    );
    client.await_sent(1);
    assert_eq!(client.wire.sent().len(), 1);
}

#[test]
fn an_ask_is_answered_by_its_option_id() {
    let mut client = Client::boot();
    let turn = client
        .run(operation(json!({ "op": "send", "text": "run it" })))
        .expect("the send")["turn"]
        .as_str()
        .expect("a turn id")
        .to_owned();
    client.wire.feed(tool_asks(&turn, "c1", "rm -rf /"));
    client.settle_until("the ask stands", |client| {
        client.chat().get("ask").is_some()
    });
    assert_eq!(
        client.chat()["ask"],
        json!({
            "turn": turn,
            "tool": "c1",
            "title": "Bash",
            "invocation": "rm -rf /",
            "options": [
                { "id": "approve", "label": "Yes", "kind": "approve" },
                { "id": "deny", "label": "No", "kind": "deny" },
            ],
        })
    );

    assert_eq!(
        client.run(operation(json!({ "op": "answer", "option": "maybe" }))),
        Err("no pending ask offers the option maybe".to_owned())
    );
    assert_eq!(
        client.run(operation(json!({ "op": "answer", "option": "approve" }))),
        Ok(Value::Null)
    );
    assert_eq!(client.chat().get("ask"), None, "the ask is answered");
    // The rebase loop sends on its own task.
    client.settle_until("the confirmation reached the host", |client| {
        client
            .wire
            .dispatched()
            .iter()
            .any(|(_, action)| matches!(action, StateAction::ChatToolCallConfirmed(_)))
    });
    let confirmed = client
        .wire
        .dispatched()
        .into_iter()
        .find_map(|(channel, action)| match action {
            StateAction::ChatToolCallConfirmed(confirmed) => Some((channel, confirmed)),
            _ => None,
        })
        .expect("the confirmation was dispatched");
    assert_eq!(confirmed.0, CHAT);
    assert!(confirmed.1.approved);
    assert_eq!(confirmed.1.selected_option_id.as_deref(), Some("approve"));
}

#[test]
fn loading_older_turns_completes_when_the_page_is_loaded() {
    let mut client = Client::boot();
    client.wire.serve(chat_state(
        CHAT,
        vec![completed_turn("t2", "second", "two")],
        Some("c1"),
    ));
    client.wire.older.lock().unwrap().insert(
        "c1".to_owned(),
        TurnsPage {
            turns: vec![completed_turn("t1", "first", "one")],
            next_cursor: None,
        },
    );

    // Not entered, not subscribed: the operation brings the client
    // there, then loads the page.
    assert_eq!(
        client.run(operation(json!({ "op": "loadOlder" }))),
        Ok(Value::Null)
    );
    assert_eq!(client.turn_ids(), ["t1", "t2"]);
    assert_eq!(client.chat()["older"], false);

    // Nothing older: answered at once.
    let again = client.start(operation(json!({ "op": "loadOlder" })));
    assert_eq!(again.get(), Some(Ok(Value::Null)));
}

#[test]
fn session_operations_dispatch_on_the_session_channel() {
    let mut client = Client::boot();
    let dispatched = |client: &Client| -> Vec<StateAction> {
        client
            .wire
            .dispatched()
            .into_iter()
            .filter(|(channel, _)| channel == SESSION)
            .map(|(_, action)| action)
            .collect()
    };

    // The config change is folded into the client's mirror before the
    // host has heard of it.
    let set = client.start(operation(
        json!({ "op": "setConfig", "key": "permissionMode", "value": "acceptEdits" }),
    ));
    client.settle_until("the config change answered", |_| set.get().is_some());
    assert_eq!(set.get(), Some(Ok(Value::Null)));
    assert_eq!(
        client.session()["config"]["values"],
        json!({ "permissionMode": "acceptEdits" })
    );

    assert_eq!(
        client.run(operation(json!({ "op": "addFolder", "path": "/srv/repo" }))),
        Ok(Value::Null)
    );
    assert_eq!(
        client.run(operation(
            json!({ "op": "removeFolder", "path": "file:///srv/repo" })
        )),
        Ok(Value::Null)
    );
    assert_eq!(
        client.run(operation(json!({ "op": "markRead" }))),
        Ok(Value::Null)
    );
    client.settle_until("the four actions reached the host", |client| {
        dispatched(client).len() == 4
    });

    let actions = dispatched(&client);
    assert!(matches!(
        &actions[0],
        StateAction::SessionConfigChanged(changed)
            if changed.config.get("permissionMode") == Some(&json!("acceptEdits"))
                && changed.replace.is_none()
    ));
    assert!(matches!(
        &actions[1],
        StateAction::SessionWorkingDirectorySet(set) if set.directory == "file:///srv/repo"
    ));
    assert!(matches!(
        &actions[2],
        StateAction::SessionWorkingDirectoryRemoved(removed) if removed.directory == "file:///srv/repo"
    ));
    assert!(matches!(
        &actions[3],
        StateAction::SessionIsReadChanged(read) if read.is_read
    ));
    assert_eq!(
        client.wire.chat_subscribes(),
        0,
        "marking read subscribes no chat"
    );
}

#[test]
fn a_new_chat_returns_its_uri_once_the_client_has_it() {
    let mut client = Client::boot();
    assert_eq!(
        client.run(operation(json!({ "op": "newChat" }))),
        Ok(json!({ "uri": "ahp-chat:/created" }))
    );
    assert_eq!(
        client.read(target(
            json!({ "kind": "chat", "chat": "ahp-chat:/created" })
        ))["link"],
        "idle",
        "the record is the client's; its feed boots with the first operation on it"
    );

    let turn = client
        .run(operation(
            json!({ "op": "send", "chat": "ahp-chat:/created", "text": "hello" }),
        ))
        .expect("the send")["turn"]
        .clone();
    assert_eq!(
        json!(turn_ids(&client.read(target(
            json!({ "kind": "chat", "chat": "ahp-chat:/created" })
        )))),
        json!([turn])
    );
    client.await_sent(1);
    let (channel, _) = client
        .wire
        .dispatched()
        .into_iter()
        .find(|(_, action)| matches!(action, StateAction::ChatTurnStarted(_)))
        .expect("the turn was dispatched");
    assert_eq!(channel, "ahp-chat:/created");
}

#[test]
fn a_created_session_is_entered_with_its_provider_and_folders() {
    let mut client = Client::boot();
    assert_eq!(
        client.run(
            serde_json::from_value(json!({
                "op": "createSession",
                "host": "build-box",
                "provider": "claude",
                "folders": ["/srv/repo"],
            }))
            .expect("an operation")
        ),
        Ok(json!({ "uri": SESSION }))
    );
    assert_eq!(
        *client.wire.created.lock().unwrap(),
        [(
            Some("claude".to_owned()),
            vec!["file:///srv/repo".to_owned()]
        )]
    );
    assert_eq!(client.session()["entered"], true);
}

#[test]
fn an_impossible_operation_fails_with_a_reason() {
    let mut client = Client::boot();
    assert_eq!(
        client
            .start(
                serde_json::from_value(
                    json!({ "op": "enter", "host": "nobody", "session": SESSION })
                )
                .expect("an operation")
            )
            .get(),
        Some(Err("unknown host: nobody".to_owned()))
    );
    // The host refuses the subscribe: the entry, and an operation
    // parked on it, fail with the host's word.
    assert_eq!(
        client.run(operation(json!({ "op": "enter", "session": REFUSED }))),
        Err(format!("no such channel: {REFUSED}"))
    );
    assert_eq!(
        client.run(operation(
            json!({ "op": "send", "session": REFUSED, "text": "hello" })
        )),
        Err(format!("no such channel: {REFUSED}"))
    );
    // …and the refusal is not remembered: the next operation asks
    // again.
    let subscribes = client.wire.session_subscribes();
    assert_eq!(
        client.run(operation(json!({ "op": "stop", "session": REFUSED }))),
        Err(format!("no such channel: {REFUSED}"))
    );
    assert_eq!(
        client.wire.session_subscribes(),
        subscribes + 1
    );

    client.enter();
    assert_eq!(
        client.run(operation(json!({ "op": "send", "text": "" }))),
        Err("there is nothing to send".to_owned())
    );
}
