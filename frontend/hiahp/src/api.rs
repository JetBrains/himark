// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The client's state and operations as DATA (docs/scripting-api.md):
//! a [`Target`] names something to read, an [`Operation`] something
//! to do. Reads capture the persistent values the UI paints from as
//! nodes a script reads by reference, one member at a time; operations
//! run the same commands the views run. Nothing here speaks AHP on its own.

use std::sync::Arc;

use ahp_chat::chat::{ChatPanel, ChatPanelCommand, Link};
use ahp_chat::chats::{BootChat, Chats, ChatsCommand};
use ahp_chat::nodes::JsonList;
use ahp_session::session::agents::Agents;
use ahp_session::session::state::{Host, HostStatus, Hosts};
use ahp_types::actions::StateAction;
use ahp_types::state::SessionSummary;
use ahp_wire::client::{ChatUri, HostId, SessionChannel, SessionUri, TurnId};
use ahp_wire::SessionId;
use editor::location::ResourceLocation;
use imba::command::{DynamicCommand as _, Fx, OneShot, Verb};
use imba::store::{Id, Store};
use imba::ui::UiCtx;
use serde_json::{json, Value};

/// The callback of an operation: called once, when the client has
/// accepted the operation or failed to.
pub type OnDone = Box<dyn FnOnce(Result<serde_json::Value, String>) + Send + Sync>;

/// The host a script names — by its stable identity, else by the
/// name it was registered under, else by its machine name.
pub fn resolve_host(store: &Store, host: &str) -> Option<HostId> {
    let hosts = ahp_session::session::state::Hosts::list(store);
    hosts
        .iter()
        .find(|(_, record)| record.identity.as_deref() == Some(host))
        .or_else(|| hosts.iter().find(|(_, record)| record.name == host))
        .or_else(|| {
            hosts
                .iter()
                .find(|(_, record)| record.machine.as_deref() == Some(host))
        })
        .map(|(id, _)| *id)
}

/// The name a script knows a host by: its stable identity once a
/// connect answered one, else the registered name.
pub fn host_key(store: &Store, host: HostId) -> Option<String> {
    Hosts::host_ref(store, host).map(key_of)
}

fn key_of(record: &Host) -> String {
    record
        .identity
        .clone()
        .unwrap_or_else(|| record.name.clone())
}

// ---------------------------------------------------------------
// Reads.

/// Something of the client's state a script reads.
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Target {
    Hosts,
    Host {
        host: String,
    },
    Sessions {
        host: String,
    },
    Session {
        host: String,
        session: String,
    },
    /// `chat: None` is the session's default chat.
    Chat {
        host: String,
        session: String,
        chat: Option<String>,
    },
    Turn {
        host: String,
        session: String,
        chat: Option<String>,
        turn: String,
    },
    Changes {
        host: String,
        session: String,
    },
    Comments {
        host: String,
        session: String,
    },
}

/// The state a [`Target`] refers to, as it was in the store at
/// capture: clones of persistent values and small strings, O(1) to
/// make. A script reads it by reference ([`Snapshot::value`]);
/// nothing is iterated or copied until it is read.
pub struct Snapshot(Captured);

enum Captured {
    Hosts(Hosts),
    Host(HostId, Host),
    /// The host's row: its sessions list is read from it.
    Sessions(HostId, Host),
    Session {
        host: HostId,
        uri: SessionUri,
        summary: Option<SessionSummary>,
        channel: Option<SessionChannel>,
    },
    /// A chat the client holds.
    Chat(ahp_chat::chat::ChatNode),
    /// A chat the client has not opened: the uri and, when the
    /// session is entered, the channel its title is read from.
    Unopened {
        host: HostId,
        uri: ChatUri,
        channel: Option<SessionChannel>,
    },
    Turn(ahp_chat::chat::model::TurnNode),
    /// The collection's id with its node: a revision is the
    /// collection's own count, so it is compared beside the id.
    Changes(
        Option<(
            Id<changesview::hichanges::Changes>,
            changesview::nodes::SetsNode,
        )>,
    ),
    Comments(Option<(Id<comments::Comments>, comments::nodes::CommentsNode)>),
}

/// Capture what `target` names. Runs on the UI thread and walks
/// nothing: an unknown host, an unknown turn, or a default chat the
/// client cannot name yet answer `Err`.
pub fn capture(store: &Store, target: &Target) -> Result<Snapshot, String> {
    let captured = match target {
        Target::Hosts => Captured::Hosts(store.get::<Hosts>().cloned().unwrap_or_default()),
        Target::Host { host } => {
            let (id, record) = host_record(store, host)?;
            Captured::Host(id, record.clone())
        }
        Target::Sessions { host } => {
            let (id, record) = host_record(store, host)?;
            Captured::Sessions(id, record.clone())
        }
        Target::Session { host, session } => {
            let (id, record) = host_record(store, host)?;
            let uri = SessionUri::new(session.clone());
            Captured::Session {
                host: id,
                summary: record.summary(&uri).cloned(),
                channel: record.states.get(&uri).cloned(),
                uri,
            }
        }
        Target::Chat {
            host,
            session,
            chat,
        } => {
            let key = session_key(store, host, session)?;
            let channel = Agents::channel(store, &key);
            let uri = chat_uri(chat.as_deref(), channel.as_ref())?;
            match open_chat(store, &key, &uri) {
                Some(panel) => Captured::Chat(panel.node()),
                None => Captured::Unopened {
                    host: key.host,
                    uri,
                    channel,
                },
            }
        }
        Target::Turn {
            host,
            session,
            chat,
            turn,
        } => {
            let key = session_key(store, host, session)?;
            let uri = chat_uri(chat.as_deref(), Agents::channel(store, &key).as_ref())?;
            let held = open_chat(store, &key, &uri)
                .and_then(|panel| panel.turn_node(&TurnId::new(turn.clone())));
            Captured::Turn(held.ok_or_else(|| format!("the chat {uri} holds no turn {turn}"))?)
        }
        Target::Changes { host, session } => {
            let key = session_key(store, host, session)?;
            Captured::Changes(Hosts::state(store, &key).and_then(|state| {
                let id = state.changes();
                Some((id, store.entity(id)?.node()))
            }))
        }
        Target::Comments { host, session } => {
            let key = session_key(store, host, session)?;
            Captured::Comments(Hosts::state(store, &key).and_then(|state| {
                let id = state.comments();
                Some((id, store.entity(id)?.node()))
            }))
        }
    };
    Ok(Snapshot(captured))
}

fn host_record<'a>(store: &'a Store, host: &str) -> Result<(HostId, &'a Host), String> {
    resolve_host(store, host)
        .and_then(|id| Some((id, Hosts::host_ref(store, id)?)))
        .ok_or_else(|| format!("unknown host: {host}"))
}

fn session_key(store: &Store, host: &str, session: &str) -> Result<SessionId, String> {
    Ok(SessionId {
        host: host_record(store, host)?.0,
        session: SessionUri::new(session.to_owned()),
    })
}

/// The chat a script names, or the default chat of an entered
/// session.
fn chat_uri(chat: Option<&str>, channel: Option<&SessionChannel>) -> Result<ChatUri, String> {
    match (chat, channel) {
        (Some(chat), _) => Ok(ChatUri::new(chat.to_owned())),
        (None, Some(channel)) => channel
            .default_chat
            .clone()
            .ok_or_else(|| "the session has no default chat".to_owned()),
        (None, None) => Err("the session is not entered: its default chat is not known".to_owned()),
    }
}

fn open_chat<'a>(store: &'a Store, key: &SessionId, chat: &ChatUri) -> Option<&'a ChatPanel> {
    Chats::chat_ref(store, Hosts::state(store, key)?.chats(), chat)
}

impl Snapshot {
    /// The root the script reads (docs/scripting-api.md, "Data
    /// model"): a record or a list, every member read on demand.
    /// O(1) — the nodes are clones of the captured values.
    pub fn value(&self) -> hisnapshot::Value {
        use hisnapshot::Value;
        match &self.0 {
            Captured::Hosts(hosts) => Value::node(HostsNode(hosts.clone())),
            Captured::Host(_, host) => Value::node(HostNode(host.clone())),
            Captured::Sessions(_, host) => Value::node(SessionsNode(host.clone())),
            Captured::Session {
                uri,
                summary,
                channel,
                ..
            } => Value::node(SessionNode {
                uri: uri.clone(),
                summary: summary.clone(),
                channel: channel.clone(),
            }),
            Captured::Chat(chat) => Value::node(chat.clone()),
            Captured::Unopened { uri, channel, .. } => Value::node(UnopenedChat {
                uri: uri.clone(),
                channel: channel.clone(),
            }),
            Captured::Turn(turn) => Value::node(turn.clone()),
            Captured::Changes(Some((_, sets))) => Value::node(sets.clone()),
            Captured::Comments(Some((_, comments))) => Value::node(comments.clone()),
            Captured::Changes(None) | Captured::Comments(None) => Value::node(empty_list()),
        }
    }

    /// Whether the two captures of ONE target read the same. O(1)
    /// evidence, never a walk: the stamps the folds leave on what
    /// they write. `false` whenever the two could read differently;
    /// `true` only when no fold touched what the target names.
    pub fn same(&self, other: &Snapshot) -> bool {
        match (&self.0, &other.0) {
            (Captured::Hosts(a), Captured::Hosts(b)) => a.revision() == b.revision(),
            (Captured::Host(host, a), Captured::Host(other, b)) => {
                host == other && a.revision() == b.revision()
            }
            (Captured::Sessions(host, a), Captured::Sessions(other, b)) => {
                host == other && a.sessions_revision() == b.sessions_revision()
            }
            (
                Captured::Session {
                    host,
                    uri,
                    summary,
                    channel,
                },
                Captured::Session {
                    host: other_host,
                    uri: other_uri,
                    summary: other_summary,
                    channel: other_channel,
                },
            ) => {
                // One summary is bounded: compared by value. The
                // channel is compared by the catalog's stamp.
                host == other_host
                    && uri == other_uri
                    && summary == other_summary
                    && channel_revision(channel) == channel_revision(other_channel)
            }
            (Captured::Chat(a), Captured::Chat(b)) => a.same(b),
            (
                Captured::Unopened { host, uri, channel },
                Captured::Unopened {
                    host: other_host,
                    uri: other_uri,
                    channel: other_channel,
                },
            ) => {
                host == other_host
                    && uri == other_uri
                    && channel_revision(channel) == channel_revision(other_channel)
            }
            (Captured::Turn(a), Captured::Turn(b)) => a.same(b),
            (Captured::Changes(a), Captured::Changes(b)) => {
                let evidence = |held: &Option<(Id<_>, changesview::nodes::SetsNode)>| {
                    held.as_ref().map(|(id, sets)| (*id, sets.revision()))
                };
                evidence(a) == evidence(b)
            }
            (Captured::Comments(a), Captured::Comments(b)) => {
                let evidence = |held: &Option<(Id<_>, comments::nodes::CommentsNode)>| {
                    held.as_ref().map(|(id, records)| (*id, records.revision()))
                };
                evidence(a) == evidence(b)
            }
            _ => false,
        }
    }

    /// The whole snapshot as plain JSON: the walk a script does when
    /// it asks for everything, and the tests' oracle. Linear; never
    /// on the UI thread.
    pub fn json(&self) -> Value {
        hisnapshot::materialize(&self.value())
    }
}

fn channel_revision(channel: &Option<SessionChannel>) -> Option<u64> {
    channel.as_ref().map(|channel| channel.revision)
}

/// The list nothing is in.
fn empty_list() -> JsonList<Value> {
    JsonList(rpds::VectorSync::new_sync())
}

/// The hosts, in catalog order.
struct HostsNode(Hosts);

impl hisnapshot::Node for HostsNode {
    fn len(&self) -> Option<usize> {
        Some(self.0.len())
    }

    fn at(&self, index: usize) -> Option<hisnapshot::Value> {
        Some(hisnapshot::Value::node(HostNode(
            self.0.host_at(index)?.clone(),
        )))
    }
}

/// One host: `id, name, status, error?, machine?, os?, home?,
/// agents`.
struct HostNode(Host);

impl HostNode {
    fn status(&self) -> (&'static str, Option<&str>) {
        match &self.0.status {
            HostStatus::Idle => ("idle", None),
            HostStatus::Connecting => ("connecting", None),
            HostStatus::Connected => ("connected", None),
            HostStatus::Reconnecting => ("reconnecting", None),
            HostStatus::Failed(error) => ("failed", Some(error)),
        }
    }
}

impl hisnapshot::Node for HostNode {
    fn keys(&self) -> Vec<&'static str> {
        let host = &self.0;
        ["id", "name", "status"]
            .into_iter()
            .chain(self.status().1.map(|_| "error"))
            .chain(host.machine.as_ref().map(|_| "machine"))
            .chain(host.os.as_ref().map(|_| "os"))
            .chain(host.home.as_ref().map(|_| "home"))
            .chain(["agents"])
            .collect()
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        use hisnapshot::Value;
        let host = &self.0;
        match key {
            "id" => Some(Value::json(key_of(host))),
            "name" => Some(Value::json(host.name.as_str())),
            "status" => Some(Value::json(self.status().0)),
            "error" => self.status().1.map(Value::json),
            "machine" => host.machine.as_deref().map(Value::json),
            "os" => host.os.as_deref().map(Value::json),
            "home" => host.home.as_deref().map(Value::json),
            "agents" => Some(Value::node(JsonList(host.agents.clone()))),
            _ => None,
        }
    }
}

/// A host's sessions, most recent first: AHP's summaries, passed
/// through one at a time.
struct SessionsNode(Host);

impl hisnapshot::Node for SessionsNode {
    fn len(&self) -> Option<usize> {
        Some(self.0.session_count())
    }

    fn at(&self, index: usize) -> Option<hisnapshot::Value> {
        serde_json::to_value(self.0.session_at(index)?)
            .ok()
            .map(hisnapshot::Value::Json)
    }
}

/// One session: `uri, summary?, entered, provider?, chats?,
/// defaultChat?, workingDirectories?, config?`.
struct SessionNode {
    uri: SessionUri,
    summary: Option<SessionSummary>,
    channel: Option<SessionChannel>,
}

impl SessionNode {
    fn provider(&self) -> Option<&str> {
        self.channel
            .as_ref()
            .map(|channel| channel.provider.as_str())
            .filter(|provider| !provider.is_empty())
    }

    fn default_chat(&self) -> Option<&ChatUri> {
        self.channel.as_ref()?.default_chat.as_ref()
    }

    fn config(&self) -> Option<&ahp_types::state::SessionConfigState> {
        self.channel.as_ref()?.config.as_deref()
    }
}

impl hisnapshot::Node for SessionNode {
    fn keys(&self) -> Vec<&'static str> {
        let entered = self.channel.is_some();
        ["uri"]
            .into_iter()
            .chain(self.summary.as_ref().map(|_| "summary"))
            .chain(["entered"])
            .chain(self.provider().map(|_| "provider"))
            .chain(entered.then_some("chats"))
            .chain(self.default_chat().map(|_| "defaultChat"))
            .chain(entered.then_some("workingDirectories"))
            .chain(self.config().map(|_| "config"))
            .collect()
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        use hisnapshot::Value;
        let channel = self.channel.as_ref();
        match key {
            "uri" => Some(Value::json(self.uri.as_str())),
            "summary" => self
                .summary
                .as_ref()
                .map(|summary| Value::Json(json!(summary))),
            "entered" => Some(Value::json(channel.is_some())),
            "provider" => self.provider().map(Value::json),
            "chats" => channel.map(|channel| Value::node(JsonList(channel.chats.clone()))),
            "defaultChat" => self.default_chat().map(|chat| Value::json(chat.as_str())),
            "workingDirectories" => {
                channel.map(|channel| Value::node(JsonList(channel.working_directories.clone())))
            }
            "config" => self.config().map(|config| {
                Value::Json(json!({ "schema": config.schema, "values": config.values }))
            }),
            _ => None,
        }
    }
}

/// A chat the client has not opened: idle, nothing in it. Its title
/// is the session channel's word for it, looked up by key.
struct UnopenedChat {
    uri: ChatUri,
    channel: Option<SessionChannel>,
}

impl hisnapshot::Node for UnopenedChat {
    fn keys(&self) -> Vec<&'static str> {
        vec!["uri", "title", "link", "older", "turns", "queue"]
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        use hisnapshot::Value;
        match key {
            "uri" => Some(Value::json(self.uri.as_str())),
            "title" => Some(Value::json(
                self.channel
                    .as_ref()
                    .and_then(|channel| channel.chat(&self.uri))
                    .map_or("", |summary| summary.title.as_str()),
            )),
            "link" => Some(Value::json("idle")),
            "older" => Some(Value::json(false)),
            "turns" | "queue" => Some(Value::node(empty_list())),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------
// Operations.

/// Something the client does for a script.
#[derive(serde::Deserialize, Clone, Debug)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Operation {
    CreateSession {
        host: String,
        provider: Option<String>,
        #[serde(default)]
        folders: Vec<String>,
    },
    Enter {
        host: String,
        session: String,
    },
    NewChat {
        host: String,
        session: String,
    },
    AddFolder {
        host: String,
        session: String,
        path: String,
    },
    RemoveFolder {
        host: String,
        session: String,
        path: String,
    },
    SetConfig {
        host: String,
        session: String,
        key: String,
        value: serde_json::Value,
    },
    MarkRead {
        host: String,
        session: String,
    },
    /// Subscribe to a chat, without showing it.
    EnterChat {
        host: String,
        session: String,
        chat: Option<String>,
    },
    LoadOlder {
        host: String,
        session: String,
        chat: Option<String>,
    },
    Send {
        host: String,
        session: String,
        chat: Option<String>,
        text: String,
    },
    Stop {
        host: String,
        session: String,
        chat: Option<String>,
    },
    /// `option` is a `ConfirmationOption` id of the pending request.
    Answer {
        host: String,
        session: String,
        chat: Option<String>,
        option: String,
    },
}

/// An operation on a session, with its ids parsed.
#[derive(Clone)]
enum Request {
    Session(SessionRequest),
    /// `None` is the session's default chat.
    Chat(Option<ChatUri>, ChatRequest),
    /// A send the chat deferred until its running turn ends: complete
    /// when the chat has created the turn. `before` is the turn id
    /// the chat had last created when the send was issued.
    AwaitSent {
        chats: Id<Chats>,
        chat: ChatUri,
        before: Option<TurnId>,
    },
    /// A page of older turns being fetched: complete when it is
    /// loaded. `cursor` is the cursor the page was requested with.
    AwaitOlder {
        chats: Id<Chats>,
        chat: ChatUri,
        cursor: String,
    },
}

#[derive(Clone)]
enum SessionRequest {
    NewChat,
    AddFolder(String),
    RemoveFolder(String),
    SetConfig { key: String, value: Value },
    MarkRead,
}

#[derive(Clone)]
enum ChatRequest {
    Enter,
    LoadOlder,
    Send(String),
    Stop,
    Answer(String),
}

/// An operation waiting for a client state: the session entered,
/// the chat subscribed, a deferred send's turn created, a page
/// loaded.
#[derive(Clone)]
struct PendingOperation {
    session: SessionId,
    request: Request,
    done: OneShot<OnDone>,
}

/// The waiting operations, re-checked after every batch
/// ([`pending_operations_lane`]); each check reads a few map entries.
#[derive(Clone, Default)]
struct PendingOperations {
    operations: rpds::HashTrieMapSync<u64, PendingOperation>,
    last_ticket: u64,
    /// The sessions being entered for an operation, until the enter
    /// finishes: one subscribe however many operations wait on it.
    entering: rpds::HashTrieSetSync<SessionId>,
    /// The enters that failed since the last re-check, with the
    /// host's error message.
    enter_errors: rpds::HashTrieMapSync<SessionId, String>,
}

/// The result of polling an operation once.
enum Progress {
    Wait,
    /// One step is done; it now waits for the given request.
    Continue(Request),
    Done(Result<Value, String>),
    /// An effect's result command owns `done` now and will call it.
    Delegated,
}

/// An operation by how it is performed: creating and entering a
/// session have their own functions, the rest act on a session.
enum Routed {
    Create {
        host: String,
        provider: Option<String>,
        folders: Vec<String>,
    },
    Enter {
        host: String,
        session: String,
    },
    Request {
        host: String,
        session: String,
        request: Request,
    },
}

fn route(operation: Operation) -> Routed {
    let on = |host, session, request| Routed::Request {
        host,
        session,
        request,
    };
    let chat = |chat: Option<String>| chat.map(ChatUri::new);
    match operation {
        Operation::CreateSession {
            host,
            provider,
            folders,
        } => Routed::Create {
            host,
            provider,
            folders,
        },
        Operation::Enter { host, session } => Routed::Enter { host, session },
        Operation::NewChat { host, session } => {
            on(host, session, Request::Session(SessionRequest::NewChat))
        }
        Operation::AddFolder {
            host,
            session,
            path,
        } => on(
            host,
            session,
            Request::Session(SessionRequest::AddFolder(path)),
        ),
        Operation::RemoveFolder {
            host,
            session,
            path,
        } => on(
            host,
            session,
            Request::Session(SessionRequest::RemoveFolder(path)),
        ),
        Operation::SetConfig {
            host,
            session,
            key,
            value,
        } => on(
            host,
            session,
            Request::Session(SessionRequest::SetConfig { key, value }),
        ),
        Operation::MarkRead { host, session } => {
            on(host, session, Request::Session(SessionRequest::MarkRead))
        }
        Operation::EnterChat {
            host,
            session,
            chat: named,
        } => on(
            host,
            session,
            Request::Chat(chat(named), ChatRequest::Enter),
        ),
        Operation::LoadOlder {
            host,
            session,
            chat: named,
        } => on(
            host,
            session,
            Request::Chat(chat(named), ChatRequest::LoadOlder),
        ),
        Operation::Send {
            host,
            session,
            chat: named,
            text,
        } => on(
            host,
            session,
            Request::Chat(chat(named), ChatRequest::Send(text)),
        ),
        Operation::Stop {
            host,
            session,
            chat: named,
        } => on(host, session, Request::Chat(chat(named), ChatRequest::Stop)),
        Operation::Answer {
            host,
            session,
            chat: named,
            option,
        } => on(
            host,
            session,
            Request::Chat(chat(named), ChatRequest::Answer(option)),
        ),
    }
}

/// Do `operation` the way the client's views do it. Runs on the UI
/// thread. `done` is called exactly once, when the client has TAKEN
/// the operation (not when an agent finishes), with `Err` when it
/// cannot be done. An operation on a session not entered or a chat
/// not subscribed first enters or subscribes, and waits in
/// `PendingOperations` meanwhile.
pub fn perform(store: &mut Store, ui: &UiCtx, operation: Operation, done: OnDone, fx: &mut Fx<'_>) {
    match route(operation) {
        Routed::Create {
            host,
            provider,
            folders,
        } => create_session(store, &host, provider, folders, done, fx),
        Routed::Enter { host, session } => enter_session(store, &host, session, done, fx),
        Routed::Request {
            host,
            session,
            request,
        } => match session_key(store, &host, &session) {
            Ok(session) => {
                let pending = PendingOperation {
                    session,
                    request,
                    done: OneShot::new(done),
                };
                match poll_operation(store, ui, &pending, fx) {
                    Progress::Wait => enqueue(store, pending),
                    Progress::Continue(request) => {
                        enqueue(store, PendingOperation { request, ..pending })
                    }
                    Progress::Done(result) => complete(&pending, result),
                    Progress::Delegated => {}
                }
            }
            Err(error) => done(Err(error)),
        },
    }
}

fn complete(pending: &PendingOperation, result: Result<Value, String>) {
    if let Some(done) = pending.done.take() {
        done(result);
    }
}

fn enqueue(store: &mut Store, pending: PendingOperation) {
    store.update::<PendingOperations>(|table| {
        table.last_ticket += 1;
        table.operations.insert_mut(table.last_ticket, pending);
    });
}

fn create_session(
    store: &mut Store,
    host: &str,
    provider: Option<String>,
    folders: Vec<String>,
    done: OnDone,
    fx: &mut Fx<'_>,
) {
    match host_record(store, host).map(|(id, _)| id) {
        Ok(id) => {
            let folders = folders
                .iter()
                .map(|folder| directory_uri(store, id, folder))
                .collect();
            crate::higent::open_session::create(
                store,
                Some(id),
                provider,
                folders,
                Some(Box::new(move |_store, entered| {
                    done(entered.map(|key| json!({ "uri": key.session.as_str() })))
                })),
                fx,
            );
        }
        Err(error) => done(Err(error)),
    }
}

fn enter_session(store: &mut Store, host: &str, session: String, done: OnDone, fx: &mut Fx<'_>) {
    match session_key(store, host, &session) {
        Ok(key) if Agents::live_session(store, &key).is_some() => done(Ok(Value::Null)),
        Ok(key) => crate::higent::open_session::enter(
            store,
            key.host,
            key.session,
            Some(Box::new(move |_store, entered| {
                done(entered.map(|_| Value::Null))
            })),
            fx,
        ),
        Err(error) => done(Err(error)),
    }
}

/// The directory uri the host knows a folder by: a uri as given, a
/// path through the host's uri map.
fn directory_uri(store: &Store, host: HostId, folder: &str) -> String {
    match folder.contains("://") {
        true => folder.to_owned(),
        false => {
            let location = ResourceLocation::new(
                editor::location::ResourceType::directory(),
                editor::location::Authority::new("local"),
                folder
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            );
            let uris =
                Hosts::uris(store, host).unwrap_or_else(|| Arc::new(ahp_wire::uris::FileUris));
            uris.uri_of(&location).as_str().to_owned()
        }
    }
}

/// Look at one operation: do what can be done now, say what it
/// still waits for. Reads a few map entries — never a transcript.
fn poll_operation(
    store: &mut Store,
    ui: &UiCtx,
    pending: &PendingOperation,
    fx: &mut Fx<'_>,
) -> Progress {
    match &pending.request {
        Request::AwaitSent {
            chats,
            chat,
            before,
        } => sent_turn(store, *chats, chat, before.as_ref()),
        Request::AwaitOlder {
            chats,
            chat,
            cursor,
        } => older_loaded(store, *chats, chat, cursor),
        Request::Session(request) => match Agents::channel(store, &pending.session) {
            Some(channel) => run_session_request(store, ui, pending, request, &channel, fx),
            None => ensure_entering(store, &pending.session, fx),
        },
        Request::Chat(chat, request) => match Agents::channel(store, &pending.session) {
            Some(channel) => match chat.clone().or(channel.default_chat) {
                Some(chat) => poll_chat_request(store, ui, &pending.session, chat, request, fx),
                None => Progress::Done(Err("the session has no default chat".to_owned())),
            },
            None => ensure_entering(store, &pending.session, fx),
        },
    }
}

/// The session is not entered: start entering it (once, however
/// many operations wait on it) and wait. A failed enter fails the
/// operation with the host's error message.
fn ensure_entering(store: &mut Store, session: &SessionId, fx: &mut Fx<'_>) -> Progress {
    let table = store
        .get::<PendingOperations>()
        .cloned()
        .unwrap_or_default();
    match table.enter_errors.get(session) {
        Some(error) => Progress::Done(Err(error.clone())),
        None => {
            if !table.entering.contains(session) {
                store.update::<PendingOperations>(|table| {
                    table.entering.insert_mut(session.clone())
                });
                let key = session.clone();
                crate::higent::open_session::enter(
                    store,
                    session.host,
                    session.session.clone(),
                    Some(Box::new(move |store, entered| {
                        store.update::<PendingOperations>(|table| {
                            table.entering.remove_mut(&key);
                            if let Err(error) = entered {
                                table.enter_errors.insert_mut(key, error);
                            }
                        });
                    })),
                    fx,
                );
            }
            Progress::Wait
        }
    }
}

fn run_session_request(
    store: &mut Store,
    ui: &UiCtx,
    pending: &PendingOperation,
    request: &SessionRequest,
    channel: &SessionChannel,
    fx: &mut Fx<'_>,
) -> Progress {
    use ahp_types::actions as wire;
    let session = &pending.session;
    match request {
        SessionRequest::NewChat => new_chat(store, pending, fx),
        SessionRequest::AddFolder(path) => {
            let directory = directory_uri(store, session.host, path);
            dispatch(
                store,
                session,
                StateAction::SessionWorkingDirectorySet(wire::SessionWorkingDirectorySetAction {
                    directory,
                }),
                fx,
            )
        }
        SessionRequest::RemoveFolder(path) => {
            let directory = directory_uri(store, session.host, path);
            dispatch(
                store,
                session,
                StateAction::SessionWorkingDirectoryRemoved(
                    wire::SessionWorkingDirectoryRemovedAction { directory },
                ),
                fx,
            )
        }
        SessionRequest::SetConfig { key, value } => {
            // Write-ahead: the client's own reducer folds the change
            // into the channel mirror, then the same action goes to
            // the host, whose echo folds to the same values.
            let action = StateAction::SessionConfigChanged(wire::SessionConfigChangedAction {
                config: std::iter::once((key.clone(), value.clone())).collect(),
                replace: None,
            });
            ahp_session::session::channel::apply_channel_actions(
                store,
                session,
                std::slice::from_ref(&action),
                fx,
            );
            dispatch(store, session, action, fx)
        }
        SessionRequest::MarkRead => match channel.default_chat.clone() {
            Some(chat) => {
                let chats = ensure_chat(store, ui, session, &chat);
                run(store, ui, chats, &chat, ChatPanelCommand::MarkRead, fx);
                Progress::Done(Ok(Value::Null))
            }
            None => Progress::Done(Err("the session has no default chat".to_owned())),
        },
    }
}

/// Dispatch a session action on the session's channel, the way the
/// folder roads do.
fn dispatch(store: &Store, session: &SessionId, action: StateAction, fx: &mut Fx<'_>) -> Progress {
    match ahp_wire::client::Servers::client(store, session.host) {
        Some(client) => {
            fx.push(
                imba::effect::AnyEffect::new(ahp_wire::effects::DispatchChatActionEffect {
                    client: client.session.clone(),
                    channel: session.session.as_channel(),
                    action,
                })
                .map(|result| Verb::once(Dispatched { result })),
            );
            Progress::Done(Ok(Value::Null))
        }
        None => Progress::Done(Err("the host is not registered".to_owned())),
    }
}

struct Dispatched {
    result: Result<(), String>,
}

impl imba::command::DynamicOnceCommand for Dispatched {
    fn perform(self: Box<Self>, _store: &mut Store, _ui: &UiCtx, _fx: &mut Fx<'_>) {
        if let Err(error) = &self.result {
            eprintln!("[api] a session dispatch failed: {error}");
        }
    }
}

/// `agent.new-chat` without a window: ask the host to create a chat,
/// and insert its record into the session's collection when the
/// host replies.
fn new_chat(store: &Store, pending: &PendingOperation, fx: &mut Fx<'_>) -> Progress {
    match ahp_wire::client::Servers::client(store, pending.session.host) {
        Some(client) => {
            let session = pending.session.clone();
            let done = pending.done.clone();
            fx.push(
                imba::effect::AnyEffect::new(ahp_wire::effects::CreateChatEffect {
                    client: client.chat.clone(),
                    session: session.session.clone(),
                })
                .map(move |created| {
                    Verb::once(ChatCreated {
                        session,
                        created,
                        done,
                    })
                }),
            );
            Progress::Delegated
        }
        None => Progress::Done(Err("the host is not registered".to_owned())),
    }
}

struct ChatCreated {
    session: SessionId,
    created: Result<ChatUri, String>,
    done: OneShot<OnDone>,
}

impl imba::command::DynamicOnceCommand for ChatCreated {
    fn perform(self: Box<Self>, store: &mut Store, ui: &UiCtx, _fx: &mut Fx<'_>) {
        let result = self.created.map(|chat| {
            ensure_chat(store, ui, &self.session, &chat);
            json!({ "uri": chat.as_str() })
        });
        if let Err(error) = &result {
            eprintln!("[api] createChat failed: {error}");
        }
        if let Some(done) = self.done.take() {
            done(result);
        }
    }
}

/// The chat's record in its session's collection, last_ticket when the
/// collection does not hold it yet.
fn ensure_chat(store: &mut Store, ui: &UiCtx, session: &SessionId, chat: &ChatUri) -> Id<Chats> {
    let chats = Hosts::ensure_state(store, session).chats();
    Chats::ensure_chat(
        store,
        ui,
        chats,
        session.host,
        session.session.clone(),
        chat.clone(),
        None,
    );
    chats
}

/// Run a chat panel command the way an effect result would: as a
/// `ChatsCommand::Panel` on the collection.
fn run(
    store: &mut Store,
    ui: &UiCtx,
    chats: Id<Chats>,
    chat: &ChatUri,
    command: ChatPanelCommand,
    fx: &mut Fx<'_>,
) {
    Verb::at(chats, ChatsCommand::Panel(chat.clone(), command)).run(store, ui, fx);
}

/// An operation on a chat of an entered session: make sure the chat
/// has a panel, subscribe it if nobody did, and run the request
/// once the chat is `Link::Ready`.
fn poll_chat_request(
    store: &mut Store,
    ui: &UiCtx,
    session: &SessionId,
    chat: ChatUri,
    request: &ChatRequest,
    fx: &mut Fx<'_>,
) -> Progress {
    let chats = ensure_chat(store, ui, session, &chat);
    let link = Chats::chat_ref(store, chats, &chat).map(|panel| panel.link().clone());
    match link {
        Some(Link::Ready) => run_chat_request(store, ui, chats, chat, request, fx),
        Some(Link::Idle) => {
            BootChat {
                chats,
                chat: chat.clone(),
            }
            .perform(store, ui, fx);
            Progress::Wait
        }
        Some(Link::Subscribing) => Progress::Wait,
        Some(Link::Failed(error)) => Progress::Done(Err(error)),
        None => Progress::Done(Err(format!("the chat {chat} is gone"))),
    }
}

fn run_chat_request(
    store: &mut Store,
    ui: &UiCtx,
    chats: Id<Chats>,
    chat: ChatUri,
    request: &ChatRequest,
    fx: &mut Fx<'_>,
) -> Progress {
    match request {
        ChatRequest::Send(text) if text.is_empty() => {
            Progress::Done(Err("there is nothing to send".to_owned()))
        }
        ChatRequest::Send(text) => {
            let before =
                Chats::chat_ref(store, chats, &chat).and_then(|panel| panel.sent().cloned());
            run(
                store,
                ui,
                chats,
                &chat,
                ChatPanelCommand::SendText(text.clone()),
                fx,
            );
            match sent_turn(store, chats, &chat, before.as_ref()) {
                Progress::Wait => Progress::Continue(Request::AwaitSent {
                    chats,
                    chat,
                    before,
                }),
                // No turn was created and the send was not deferred.
                Progress::Done(Err(_)) => {
                    Progress::Done(Err("the chat did not take the message".to_owned()))
                }
                other => other,
            }
        }
        // The chat is `Link::Ready` by the time a request gets here.
        ChatRequest::Enter => Progress::Done(Ok(Value::Null)),
        ChatRequest::Stop => {
            run(
                store,
                ui,
                chats,
                &chat,
                ChatPanelCommand::Composer(ahp_chat::composer::ComposerCommand::Stop),
                fx,
            );
            Progress::Done(Ok(Value::Null))
        }
        ChatRequest::Answer(option) => {
            let index =
                Chats::chat_ref(store, chats, &chat).and_then(|panel| panel.ask_index(option));
            match index {
                Some(index) => {
                    run(store, ui, chats, &chat, ChatPanelCommand::Answer(index), fx);
                    Progress::Done(Ok(Value::Null))
                }
                None => Progress::Done(Err(format!(
                    "no pending ask offers the option {option}"
                ))),
            }
        }
        ChatRequest::LoadOlder => {
            let cursor = Chats::chat_ref(store, chats, &chat)
                .and_then(|panel| panel.conversation().older().cloned());
            match cursor {
                Some(cursor) => {
                    run(store, ui, chats, &chat, ChatPanelCommand::LoadOlder, fx);
                    Progress::Continue(Request::AwaitOlder {
                        chats,
                        chat,
                        cursor,
                    })
                }
                None => Progress::Done(Ok(Value::Null)),
            }
        }
    }
}

/// A send completes with the id of the turn the chat created for it.
/// A send issued while a turn runs is deferred (`ChatPanel::steers`)
/// until that turn ends; a stop discards the deferred send.
fn sent_turn(store: &Store, chats: Id<Chats>, chat: &ChatUri, before: Option<&TurnId>) -> Progress {
    match Chats::chat_ref(store, chats, chat) {
        Some(panel) => match panel.sent().filter(|turn| Some(*turn) != before) {
            Some(turn) => Progress::Done(Ok(json!({ "turn": turn.as_str() }))),
            None if panel.steers() => Progress::Wait,
            None => Progress::Done(Err(
                "the chat was stopped before the message was sent".to_owned()
            )),
        },
        None => Progress::Done(Err(format!("the chat {chat} is gone"))),
    }
}

/// The page requested with `cursor` is loaded when the fetch is over
/// and the cursor changed; a fetch that ends on the same cursor failed.
fn older_loaded(store: &Store, chats: Id<Chats>, chat: &ChatUri, cursor: &str) -> Progress {
    match Chats::chat_ref(store, chats, chat) {
        Some(panel) if panel.loading_older() => Progress::Wait,
        Some(panel) if panel.conversation().older().map(String::as_str) == Some(cursor) => {
            Progress::Done(Err("the older turns did not load".to_owned()))
        }
        Some(_) => Progress::Done(Ok(Value::Null)),
        None => Progress::Done(Err(format!("the chat {chat} is gone"))),
    }
}

/// The batch lane that polls the pending operations after every
/// batch: one [`poll_operation`] each, one map read when none wait.
pub fn pending_operations_lane() -> himark::himark::BatchLane {
    Arc::new(|store, ui, _all_quiet, fx| {
        let table = store
            .get::<PendingOperations>()
            .filter(|table| !table.operations.is_empty() || !table.enter_errors.is_empty())
            .cloned();
        if let Some(table) = table {
            fx.scope(himark::app::AppCommand::Verb, |fx| {
                for (ticket, pending) in table.operations.iter() {
                    match poll_operation(store, ui, pending, fx) {
                        Progress::Wait => {}
                        Progress::Continue(request) => store.update::<PendingOperations>(|table| {
                            table.operations.insert_mut(
                                *ticket,
                                PendingOperation {
                                    request,
                                    ..pending.clone()
                                },
                            );
                        }),
                        Progress::Done(result) => {
                            store.update::<PendingOperations>(|table| {
                                table.operations.remove_mut(ticket);
                            });
                            complete(pending, result);
                        }
                        Progress::Delegated => store.update::<PendingOperations>(|table| {
                            table.operations.remove_mut(ticket);
                        }),
                    }
                }
            });
            // Every operation that waited on a enter_errors entry has
            // heard of it.
            store.update::<PendingOperations>(|table| table.enter_errors = Default::default());
        }
    })
}
