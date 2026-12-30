// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::documents::{Follower, Outbox, SubscriberId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ahp_types::actions::{
    ChangesetContentChangedAction, ChangesetStatusChangedAction, ChatPendingMessageRemovedAction,
    ChatPendingMessageSetAction, ChatTurnCancelledAction, ChatTurnStartedAction,
    RootTerminalsChangedAction, StateAction, TerminalDataAction, TerminalExitedAction,
};
use ahp_types::commands::{
    CreateTerminalParams, DisposeTerminalParams, Implementation, InitializeParams,
    InitializeResult, ListSessionsParams, ListSessionsResult, SubscribeParams, SubscribeResult,
    UnsubscribeParams,
};
use ahp_types::common::Uri;
use ahp_types::messages::{JsonRpcMessage, JsonRpcRequest};
use ahp_types::notifications::PartialSessionSummary;
use ahp_types::state::{
    AgentInfo, Annotation, AnnotationsState, AnnotationsSummary, ChangesetState, ChangesetStatus,
    ChatOrigin, ChatState, ChatSummary, ErrorInfo, MessageAttachment, PendingMessageKind,
    RootState, SessionLifecycle, SessionState, SessionStatus, SessionSummary, Snapshot,
    SnapshotState, TerminalContentPart, TerminalInfo, TerminalState,
};
use ahp_types::state::{TerminalLifecycleState, TerminalRunningLifecycleState};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::rpc;
use crate::store::{Manifest, Store};

pub(crate) const ROOT: &str = "ahp-root://";

const ANNOTATIONS_SUFFIX: &str = "/annotations";

fn annotations_session(channel: &Uri) -> Option<Uri> {
    channel.strip_suffix(ANNOTATIONS_SUFFIX).map(str::to_owned)
}

fn annotations_channel(session: &Uri) -> Uri {
    format!("{session}{ANNOTATIONS_SUFFIX}")
}

fn annotations_summary(session: &Uri, annotations: &[Annotation]) -> AnnotationsSummary {
    AnnotationsSummary {
        resource: annotations_channel(session),
        annotation_count: annotations.len() as i64,
        entry_count: annotations
            .iter()
            .map(|annotation| annotation.entries.len() as i64)
            .sum(),
    }
}

const TURN_TAIL: usize = 10;
const TURN_PAGE: usize = 10;

const REPLAY_DEPTH: usize = 512;

const NO_SUCH_CHANNEL: i32 = -32001;
const VERSION_MISMATCH: i32 = -32005;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL: i32 = -32603;

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone)]
#[doc(hidden)]
pub struct HostConfig {
    pub agents: Vec<AgentInfo>,

    pub data_dir: PathBuf,

    pub claude_binary: String,

    pub codex_binary: String,

    pub claude_home: PathBuf,

    pub codex_home: PathBuf,

    pub shell: String,

    pub language_servers: Vec<LanguageServer>,

    /// The FSP search server binary; `None` = no indexed engine, the
    /// naive walk serves every search (docs/file-search.md).
    pub fsp_binary: Option<String>,

    /// The FSP server's persistent data root (`FSP_DATA_DIR`).
    pub fsp_data_dir: PathBuf,

    /// The Code Engine Host; `None` = the built-in `language_servers`
    /// table serves every path (docs/code-engine.md §3).
    pub ceh: Option<crate::ceh::CehConfig>,

    /// How long the channels of a closed connection are kept without
    /// a subscriber, for the client that reconnects.
    pub abandoned_patience: std::time::Duration,

    /// Whether this host serves the Documents extension. A host
    /// without it does not list it, and answers its methods and
    /// channels as a host that never heard of them.
    pub documents: bool,
}

impl HostConfig {
    pub const ABANDONED_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60 * 60);
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct LanguageServer {
    pub extensions: Vec<String>,

    pub command: String,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            agents: vec![claude_card(), codex_card()],
            data_dir: host_discovery::default_dir()
                .unwrap_or_else(|| PathBuf::from(".himark-agent-host")),
            claude_binary: crate::claude::discover_binary(),
            codex_binary: crate::codex::discover_binary(),
            claude_home: std::env::var("HIMARK_CLAUDE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    let home = std::env::var("HOME").unwrap_or_default();
                    PathBuf::from(home).join(".claude")
                }),
            codex_home: std::env::var("HIMARK_CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    let home = std::env::var("HOME").unwrap_or_default();
                    PathBuf::from(home).join(".codex")
                }),
            shell: std::env::var("HIMARK_SHELL")
                .or_else(|_| std::env::var("SHELL"))
                .unwrap_or_else(|_| "/bin/sh".to_owned()),
            language_servers: vec![LanguageServer {
                extensions: vec!["rs".to_owned()],
                command: crate::lsp::discover_rust_analyzer(),
            }],
            fsp_binary: crate::fsp::discover_binary(),
            fsp_data_dir: host_discovery::default_dir()
                .unwrap_or_else(|| PathBuf::from(".himark-agent-host"))
                .join("fsp"),
            ceh: crate::ceh::CehConfig::discover(),
            abandoned_patience: Self::ABANDONED_PATIENCE,
            documents: true,
        }
    }
}

fn claude_card() -> AgentInfo {
    AgentInfo {
        provider: "claude".to_owned(),
        display_name: "Claude".to_owned(),
        description: "Claude Code on your own login, driven natively by the himark agent host"
            .to_owned(),
        models: claude_models(),
        protected_resources: None,
        customizations: None,
        capabilities: None,
    }
}

fn claude_models() -> Vec<ahp_types::state::SessionModelInfo> {
    [
        ("claude-fable-5-2", "Fable"),
        ("claude-opus-5-5", "Opus"),
        ("claude-sonnet-5-5", "Sonnet"),
        ("claude-haiku-5-5", "Haiku"),
    ]
    .into_iter()
    .map(|(id, name)| ahp_types::state::SessionModelInfo {
        id: id.to_owned(),
        provider: "claude".to_owned(),
        name: name.to_owned(),
        max_context_window: None,
        max_output_tokens: None,
        max_prompt_tokens: None,
        supports_vision: Some(true),
        policy_state: None,
        config_schema: Some(thinking_schema(
            &["low", "medium", "high", "xhigh", "max"],
            &["Low", "Medium", "High", "Extra high", "Max"],
            "high",
        )),
        meta: None,
    })
    .collect()
}

fn codex_card() -> AgentInfo {
    AgentInfo {
        provider: "codex".to_owned(),
        display_name: "Codex".to_owned(),
        description: "Codex on your own login, driven natively by the himark agent host".to_owned(),
        models: codex_models(),
        protected_resources: None,
        customizations: None,
        capabilities: None,
    }
}

fn codex_models() -> Vec<ahp_types::state::SessionModelInfo> {
    [
        ("gpt-6-astra", "GPT-6 Astra", true),
        ("gpt-5.6-sol", "GPT-5.6 Sol", true),
        ("gpt-5.6-terra", "GPT-5.6 Terra", true),
        ("gpt-5.6-luna", "GPT-5.6 Luna", false),
    ]
    .into_iter()
    .map(|(id, name, ultra)| {
        let levels: &[&str] = if ultra {
            &["low", "medium", "high", "xhigh", "max", "ultra"]
        } else {
            &["low", "medium", "high", "xhigh", "max"]
        };
        let labels: Vec<String> = levels
            .iter()
            .map(|level| match *level {
                "xhigh" => "Extra high".to_owned(),
                other => {
                    let mut chars = other.chars();
                    chars
                        .next()
                        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                        .unwrap_or_default()
                }
            })
            .collect();
        ahp_types::state::SessionModelInfo {
            id: id.to_owned(),
            provider: "codex".to_owned(),
            name: name.to_owned(),
            max_context_window: None,
            max_output_tokens: None,
            max_prompt_tokens: None,
            supports_vision: Some(true),
            policy_state: None,
            config_schema: Some(thinking_schema_owned(levels, &labels, "medium")),
            meta: None,
        }
    })
    .collect()
}

fn thinking_schema(
    levels: &[&str],
    labels: &[&str],
    default: &str,
) -> ahp_types::state::ConfigSchema {
    let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    thinking_schema_owned(levels, &labels, default)
}

fn thinking_schema_owned(
    levels: &[&str],
    labels: &[String],
    default: &str,
) -> ahp_types::state::ConfigSchema {
    use ahp_types::state::ConfigPropertySchema;
    let mut properties = std::collections::HashMap::new();
    properties.insert(
        "thinkingLevel".to_owned(),
        ConfigPropertySchema {
            r#type: "string".to_owned(),
            title: "Effort".to_owned(),
            description: Some("How hard the model thinks before answering.".to_owned()),
            default: Some(serde_json::json!(default)),
            r#enum: Some(
                levels
                    .iter()
                    .map(|level| serde_json::json!(level))
                    .collect(),
            ),
            enum_labels: Some(labels.to_vec()),
            enum_descriptions: None,
            read_only: None,
            items: None,
            properties: None,
            required: None,
            additional_properties: None,
        },
    );
    ahp_types::state::ConfigSchema {
        r#type: "object".to_owned(),
        properties,
        required: None,
    }
}

fn session_config_schema() -> ahp_types::state::SessionConfigSchema {
    use ahp_types::state::SessionConfigPropertySchema;
    fn property(
        kind: &str,
        title: &str,
        default: serde_json::Value,
        options: Option<(&[&str], &[&str])>,
    ) -> SessionConfigPropertySchema {
        SessionConfigPropertySchema {
            r#type: kind.to_owned(),
            title: title.to_owned(),
            description: None,
            default: Some(default),
            r#enum: options.map(|(values, _)| {
                values
                    .iter()
                    .map(|value| serde_json::json!(value))
                    .collect()
            }),
            enum_labels: options
                .map(|(_, labels)| labels.iter().map(|label| (*label).to_owned()).collect()),
            enum_descriptions: None,
            read_only: None,
            items: None,
            properties: None,
            required: None,
            additional_properties: None,
            enum_dynamic: None,
            session_mutable: None,
        }
    }
    let mut properties = std::collections::HashMap::new();
    properties.insert(
        "mode".to_owned(),
        property(
            "string",
            "Mode",
            serde_json::json!("agent"),
            Some((&["agent"], &["Agent"])),
        ),
    );
    properties.insert(
        "permissionMode".to_owned(),
        SessionConfigPropertySchema {
            session_mutable: Some(true),
            ..property(
                "string",
                "Edits",
                serde_json::json!("default"),
                Some((
                    &["default", "acceptEdits", "bypassPermissions", "plan"],
                    &["Ask first", "Accept edits", "Auto", "Plan"],
                )),
            )
        },
    );
    properties.insert(
        "worktree".to_owned(),
        property("boolean", "New worktree", serde_json::json!(false), None),
    );
    ahp_types::state::SessionConfigSchema {
        r#type: "object".to_owned(),
        properties,
        required: None,
    }
}

fn session_config_values(
    overlay: Option<&serde_json::Map<String, serde_json::Value>>,
) -> serde_json::Map<String, serde_json::Value> {
    let schema = session_config_schema();
    let mut values = serde_json::Map::new();
    for (key, property) in &schema.properties {
        let mut value = property.default.clone().unwrap_or(serde_json::Value::Null);
        if let Some(candidate) = overlay.and_then(|overlay| overlay.get(key)) {
            let allowed = property
                .r#enum
                .as_ref()
                .map(|options| options.contains(candidate))
                .unwrap_or(candidate.is_boolean());
            if allowed {
                value = candidate.clone();
            }
        }
        values.insert(key.clone(), value);
    }
    values
}


/// ONE subscription per channel per connection — the protocol's model:
/// a subscription is addressed by its channel URI alone (`unsubscribe`
/// takes the channel, `reconnect` lists channels), so a second
/// `subscribe` from the same connection cannot be told apart from the
/// first and is the same subscription: it answers a fresh snapshot and
/// keeps the one row. A client that taps a channel for several reasons
/// counts its taps itself (hiahp/wire.rs). Two rows per connection
/// meant two copies of every action to that client (2026-10-02).
fn subscribe_outbox(state: &mut State, channel: &Uri, connection: u64, outbox: &Outbox) {
    let mut rows = state
        .subscribers
        .get(channel)
        .cloned()
        .unwrap_or_else(rpds::VectorSync::new_sync);
    let subscriber = SubscriberId::Connection(connection);
    if rows.iter().any(|(held, _)| *held == subscriber) {
        return;
    }
    rows.push_back_mut((subscriber, outbox.clone()));
    state.subscribers.insert_mut(channel.clone(), rows);
    state.abandoned.remove_mut(channel);
}

/// A channel's last subscriber left — by `unsubscribe` or by its
/// connection closing: dispose what lived for the audience. The
/// resource watch, the changeset, the locations stream, and the
/// document with its mirror association and file watch
/// (docs/ahp/ahp-documents.md §4.4).
fn dispose_unsubscribed(state: &mut State, channel: &Uri) {
    state.watches.remove_mut(channel);
    state.changesets.remove_mut(channel);

    // A locations channel dies with its audience: the entry's
    // REMOVAL is the cancel — producers leash on its presence
    // (docs/ahp/ahp-locations.md §2.3).
    if state.locations.contains_key(channel) {
        state.locations.remove_mut(channel);
        state.subscribers.remove_mut(channel);
    }

    state.mirror_watches.remove_mut(channel);
    if let Some(entry) = state.documents.get(channel).cloned() {
        state.documents.remove_mut(channel);
        if let Some(resource) = entry.uri {
            state.mirrors.remove_mut(&resource);
        }
        // What is left are the followers: their document ends here.
        tell_followers(state, channel, crate::documents::closed_line(channel));
        state.subscribers.remove_mut(channel);
        announce_documents(state);
    }
}

/// The value of the documents channel: every document that the host
/// holds, in the order of their opening
/// (docs/ahp/ahp-documents.md §8).
fn documents_value(state: &State) -> himark_ahp_ext_types::documents::DocumentsState {
    let mut rows: Vec<(u64, himark_ahp_ext_types::documents::DocumentRow)> = state
        .documents
        .iter()
        .map(|(channel, entry)| {
            let seq = channel[crate::documents::CHANNEL_PREFIX.len()..]
                .parse()
                .unwrap_or(u64::MAX);
            (
                seq,
                himark_ahp_ext_types::documents::DocumentRow {
                    document: channel.clone(),
                    uri: entry.uri.clone(),
                },
            )
        })
        .collect();
    rows.sort_by_key(|(seq, _)| *seq);
    himark_ahp_ext_types::documents::DocumentsState {
        host: state.life.to_string(),
        documents: rows.into_iter().map(|(_, row)| row).collect(),
    }
}

/// Tell the subscribers of the documents channel its value: a
/// document was opened or disposed, or a client came back and must
/// compare what it holds with what there is.
fn announce_documents(state: &mut State) {
    let channel = himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL.to_owned();
    let mut value = serde_json::to_value(documents_value(state)).expect("a wire value");
    value["type"] =
        Value::String(himark_ahp_ext_types::documents::DOCUMENTS_CHANGED.to_owned());
    state.server_seq += 1;
    let envelope = ahp_types::actions::ActionEnvelope {
        channel: channel.clone(),
        action: StateAction::Unknown(value),
        server_seq: state.server_seq as u64,
        origin: None,
        rejection_reason: None,
    };
    let line = rpc::line(&rpc::notification("action", &envelope));
    if let Some(subscribers) = state.subscribers.get(&channel) {
        for (_, outbox) in subscribers.iter() {
            let _ = outbox.send(line.clone());
        }
    }
    state.replay.enqueue_mut(envelope);
    if state.replay.len() > REPLAY_DEPTH {
        state.replay.dequeue_mut();
    }
}

/// The working directories of every session, without repeats: where
/// the language services of a file are looked for
/// (docs/ahp/host-and-session.md).
/// The diagnostics channel of the host, minted when nobody asked
/// for it yet (docs/ahp/ahp-lsp.md §6.1).
fn diagnostics_channel(state: &mut State) -> Uri {
    if let Some((channel, _)) = state.lsp_diagnostics.iter().next() {
        return channel.clone();
    }
    let channel = format!("{}{}", LSP_DIAGNOSTICS_PREFIX, crate::uuid_v4());
    state.lsp_diagnostics.insert_mut(
        channel.clone(),
        LspDiagnostics {
            items: rpds::HashTrieMapSync::new_sync(),
        },
    );
    channel
}

fn working_directories(state: &State) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for session in state.sessions.values() {
        for dir in session.state.working_directories.iter().flatten() {
            if !dirs.contains(dir) {
                dirs.push(dir.clone());
            }
        }
    }
    dirs
}

/// One document of the host (docs/ahp/ahp-documents.md).
#[derive(Clone)]
struct DocumentEntry {
    document: crate::documents::Document,

    /// The file that the document mirrors. A document opened from a
    /// text has none.
    uri: Option<Uri>,

    /// The disk text that the mirror last reconciled with: the
    /// three-way base when the file changes under unflushed client
    /// edits (documents/reload.rs).
    disk_text: Option<String>,
}

/// Nobody holds the channel open: a follower does not.
fn unheld(subscribers: &rpds::VectorSync<(SubscriberId, Outbox)>) -> bool {
    subscribers
        .iter()
        .all(|(subscriber, _)| matches!(subscriber, SubscriberId::Follower(_)))
}

/// Tell the followers among the subscribers of a channel.
fn tell_followers(state: &State, channel: &Uri, line: Vec<u8>) {
    for (subscriber, inbox) in state.subscribers.get(channel).into_iter().flatten() {
        if matches!(subscriber, SubscriberId::Follower(_)) {
            let _ = inbox.send(line.clone());
        }
    }
}

fn drop_subscriber(
    subscribers: &rpds::VectorSync<(SubscriberId, Outbox)>,
    subscriber: SubscriberId,
) -> rpds::VectorSync<(SubscriberId, Outbox)> {
    let mut kept = rpds::VectorSync::new_sync();
    for row in subscribers.iter() {
        if row.0 != subscriber {
            kept.push_back_mut(row.clone());
        }
    }
    kept
}

#[derive(Clone)]
struct SessionEntry {
    state: SessionState,
    manifest: Manifest,

    annotations: AnnotationsState,
}

#[derive(Clone)]
struct ChatEntry {
    state: ChatState,
    session: Uri,

    native_id: String,

    provider_session_id: Option<String>,
    agent: Option<LiveAgent>,

    spoken: bool,

    retire_after_turn: bool,

    /// Prompts expanded the moment their turn was queued, keyed by the
    /// queued message id. Annotations are read at expansion time; the
    /// client deletes its comments once the dispatch succeeds, so a
    /// queued review expanded only at drain time would find nothing.
    queued_prompts: std::collections::HashMap<String, String>,
}

#[derive(Clone)]
enum LiveAgent {
    Claude(Arc<crate::claude::ClaudeAgent>),
    Codex(Arc<crate::codex::CodexAgent>),
}

impl LiveAgent {
    fn is_dead(&self) -> bool {
        match self {
            Self::Claude(agent) => agent.is_dead(),
            Self::Codex(agent) => agent.is_dead(),
        }
    }

    async fn prompt(&self, turn_id: String, text: String) -> Result<(), String> {
        match self {
            Self::Claude(agent) => agent.prompt(turn_id, text).await,
            Self::Codex(agent) => agent.prompt(turn_id, text).await,
        }
    }

    async fn answer(
        &self,
        tool_call_id: &str,
        approved: bool,
        option: Option<&str>,
    ) -> Result<(), String> {
        match self {
            Self::Claude(agent) => agent.answer(tool_call_id, approved, option).await,
            Self::Codex(agent) => agent.answer(tool_call_id, approved).await,
        }
    }

    /// Whether the agent still waits for the answer to a question.
    fn asking(&self, tool_call_id: &str) -> bool {
        match self {
            Self::Claude(agent) => agent.asking(tool_call_id),
            Self::Codex(_) => false,
        }
    }

    async fn question_expired(&self, tool_call_id: &str) -> Result<(), String> {
        match self {
            Self::Claude(agent) => agent.question_expired(tool_call_id).await,
            Self::Codex(_) => Ok(()),
        }
    }

    async fn interrupt(&self, turn_id: &str) -> Result<(), String> {
        match self {
            Self::Claude(agent) => agent.interrupt(turn_id).await,
            Self::Codex(agent) => agent.interrupt(turn_id).await,
        }
    }

    /// A turn is live: prompted and neither finished nor cancelled.
    fn busy(&self) -> bool {
        match self {
            Self::Claude(agent) => agent.busy(),
            Self::Codex(agent) => agent.busy(),
        }
    }

    fn idle(&self) -> bool {
        match self {
            Self::Claude(agent) => agent.idle(),
            Self::Codex(agent) => agent.idle(),
        }
    }

    fn shutdown(&self) {
        match self {
            Self::Claude(agent) => agent.shutdown(),
            Self::Codex(agent) => agent.shutdown(),
        }
    }
}

#[derive(Clone)]
struct TerminalEntry {
    state: TerminalState,
    pty: Option<PtyHalves>,
}

#[derive(Clone)]
struct PtyHalves {
    writer: Arc<std::fs::File>,
    controller: Arc<std::os::fd::OwnedFd>,
    child: Arc<Mutex<std::process::Child>>,
}

#[derive(Clone)]
struct LspDiagnostics {
    items: rpds::HashTrieMapSync<String, (Option<String>, Value)>,
}

#[derive(Clone)]
struct ChangesetEntry {
    state: ChangesetState,
    folder: PathBuf,

    /// The number of computations that run for the channel.
    computations: u32,

    /// What tells a working copy to compute again: the move of HEAD
    /// and a change of a file under the folder.
    _watches: Vec<Arc<crate::watch::Watch>>,
}

#[derive(Clone)]
struct HistoryEntry {
    state: himark_ahp_ext_types::history::HistoryState,
    folder: PathBuf,
    run: HistoryRun,
    _watch: Option<Arc<crate::watch::Watch>>,
}

/// The computation of a history channel.
#[derive(Clone, Copy, PartialEq)]
enum HistoryRun {
    Idle,
    Running,
    /// A request arrived after the running computation started.
    RunningAgain,
}

/// One `ahp-locations:/…` channel: a per-request result stream
/// (docs/ahp/ahp-locations.md). A PURE VALUE, like everything in
/// `State`: persistent collections and scalars, no live objects —
/// the entry clones with every copy-on-write swap. The entry's
/// PRESENCE is the channel's liveness: disposal is removal, and
/// producers derive their leash from presence (`locations_live`)
/// out of their own tasks, beside the state.
#[derive(Clone)]
struct LocationsEntry {
    /// The connection that minted the channel — a never-subscribed
    /// channel is reaped when it closes.
    connection: u64,
    locations: rpds::VectorSync<himark_ahp_ext_types::locations::Location>,
    done: bool,
    truncated: bool,
}

#[derive(Clone)]
struct State {
    server_seq: i64,
    root: RootState,
    sessions: rpds::HashTrieMapSync<Uri, SessionEntry>,
    chats: rpds::HashTrieMapSync<Uri, ChatEntry>,
    subscribers: rpds::HashTrieMapSync<Uri, rpds::VectorSync<(SubscriberId, Outbox)>>,
    terminals: rpds::HashTrieMapSync<Uri, TerminalEntry>,
    changesets: rpds::HashTrieMapSync<Uri, ChangesetEntry>,

    histories: rpds::HashTrieMapSync<Uri, HistoryEntry>,

    document_seq: u64,

    /// The documents of the host, by channel. A document belongs to
    /// no session: it lives while a client is subscribed to it.
    documents: rpds::HashTrieMapSync<Uri, DocumentEntry>,

    /// A mirrored file → the channel of its document. A file has one
    /// mirror, whoever opened it.
    mirrors: rpds::HashTrieMapSync<Uri, Uri>,

    lsp_diagnostics: rpds::HashTrieMapSync<Uri, LspDiagnostics>,

    locations: rpds::HashTrieMapSync<Uri, LocationsEntry>,

    watches: rpds::HashTrieMapSync<Uri, WatchEntry>,

    /// One file watcher per mirrored document channel: the host owns
    /// disk reloads for mirrors (documents/reload.rs) and broadcasts
    /// them as its own edits.
    mirror_watches: rpds::HashTrieMapSync<Uri, WatchEntry>,

    /// Names this life of the host process on the documents channel.
    life: Arc<str>,

    /// The channels that lost their last subscriber to a closed
    /// connection, and when. A subscriber takes a channel out.
    abandoned: rpds::HashTrieMapSync<Uri, std::time::Instant>,

    contents: rpds::HashTrieMapSync<Uri, String>,

    replay: rpds::QueueSync<ahp_types::actions::ActionEnvelope>,
    next_connection: u64,

    /// Per-connection search lease: (request id, leash). Ordered by
    /// the id — requests run on their own tasks, and an OLDER request
    /// scheduled late must not install over (and thereby cancel) a
    /// newer search (fast typing used to kill the newest quick-open
    /// query, 2026-09-30).
    searches: rpds::HashTrieMapSync<u64, (u64, Arc<std::sync::atomic::AtomicBool>)>,
}

#[derive(Clone)]
struct WatchEntry {
    _watcher: Arc<crate::watch::Watch>,
    root: Uri,
}

/// `follower` subscribes to the open document of `uri` as a client
/// does: the snapshot and the subscriber row go in under one lock, so
/// it hears every later edit and none twice. A follower that
/// subscribed already, or a resource that is open as no document,
/// changes nothing.
fn subscribe_follower(state: &mut State, follower: &Follower, uri: &str, language: &str) {
    let Some(channel) = state.mirrors.get(uri).cloned() else {
        return;
    };
    let Some(entry) = state.documents.get(&channel) else {
        return;
    };
    let mut rows = state.subscribers.get(&channel).cloned().unwrap_or_default();
    let subscriber = SubscriberId::Follower(follower.id);
    if rows.iter().any(|(held, _)| *held == subscriber) {
        return;
    }
    let _ = follower.inbox.send(crate::documents::opened_line(
        &channel,
        uri,
        language,
        &entry.document,
    ));
    rows.push_back_mut((subscriber, follower.inbox.clone()));
    state.subscribers.insert_mut(channel, rows);
}

/// Where the language services of a resource come from.
enum LspRoute {
    Server {
        key: crate::lsp::ServerKey,
        /// The launch entry of the Code Engine Host; `None` = the
        /// command of the built-in table.
        entry: Option<Arc<crate::ceh::LaunchEntry>>,
        command: String,
        language: String,
    },
    /// No server serves the resource; the text says why.
    None(String),
    /// The Code Engine Host has not answered for the path yet.
    Pending(PathBuf),
}

tokio::task_local! {
    /// The `origin` that the dispatch being handled still owes an
    /// answer to, with its channel (`Host::dispatch_answered`). It is
    /// scoped to the handling of that one dispatch: an action that the
    /// host applies for a reason of its own, on any task, sees none.
    static ANSWERING: std::cell::RefCell<Option<(Uri, ahp_types::actions::ActionOrigin)>>;
}

/// The `origin` for an envelope on `channel`, when the dispatch being
/// handled is on that channel and has not been answered yet. Taken
/// once: the first envelope is the answer.
fn answer_for(channel: &Uri) -> Option<ahp_types::actions::ActionOrigin> {
    ANSWERING
        .try_with(|slot| {
            let mut slot = slot.borrow_mut();
            match &*slot {
                Some((owed, _)) if owed == channel => slot.take().map(|(_, origin)| origin),
                _ => None,
            }
        })
        .ok()
        .flatten()
}

pub struct Host {
    state: Mutex<Arc<State>>,
    store: Store,
    config: HostConfig,

    lsp: crate::lsp::Pool,

    /// The launch sets of the Code Engine Host; `None` without one,
    /// or without a tokio runtime to talk to it.
    ceh: Option<Arc<crate::ceh::Sets>>,

    runtime: Option<tokio::runtime::Handle>,

    /// How long a question to the user waits for its answer, in
    /// milliseconds: 15 minutes.
    question_patience: std::sync::atomic::AtomicU64,

    /// The indexed search engine — present iff an FSP server binary
    /// was discovered at boot (docs/file-search.md §2). `fsp_engine`
    /// filters a demoted engine to `None`.
    fsp: Option<Arc<crate::fsp::Engine>>,

    lsp_inflight: Mutex<HashMap<(u64, u64), (Arc<crate::lsp::Server>, i64)>>,

    lsp_cancelled: Mutex<std::collections::HashSet<(u64, u64)>>,

    /// The client behind each connection, as `initialize` or
    /// `reconnect` named it: the `clientId` of the `origin` in the
    /// answer to its dispatches.
    clients: Mutex<HashMap<u64, String>>,

    /// Held by a connection while it applies a dispatch. A reconnect
    /// of the same client waits for it, so that the replay it answers
    /// with has every dispatch that the earlier connection applied.
    dispatching: Mutex<HashMap<u64, Arc<tokio::sync::Mutex<()>>>>,

    /// The connections that a reconnect of their client replaced: a
    /// dispatch that is still read from one is not applied. The client
    /// sends again what the replay did not answer.
    retired: Mutex<std::collections::HashSet<u64>>,

    pub(crate) trace: Arc<crate::trace::HostTrace>,

    pub(crate) http: crate::http::HttpServer,

    #[cfg(unix)]
    pub(crate) tailnet: crate::tailnet_face::TailnetServer,

    pub(crate) web_root: std::sync::Mutex<Option<std::path::PathBuf>>,

}

/// The `initialize` extension slot naming this machine: `hostName`
/// (the kernel's hostname, `.local` shed) and `os` (a display word).
/// Clients that do not know the keys ignore them, as the protocol
/// asks.
fn host_identity_meta() -> serde_json::Map<String, Value> {
    let mut meta = serde_json::Map::new();
    if let Some(id) = host_identity() {
        meta.insert("hostId".to_owned(), Value::String(id));
    }
    if let Some(name) = machine_name() {
        meta.insert("hostName".to_owned(), Value::String(name));
    }
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        "ios" => "iOS",
        "android" => "Android",
        other => other,
    };
    meta.insert("os".to_owned(), Value::String(os.to_owned()));
    meta
}

/// The host's IDENTITY: a random id minted the first time it is
/// asked for and kept in the host's data dir (`host-id`) from then
/// on — stable across restarts, network moves and hostname changes.
/// Clients that reach the same host by two roads (the local socket,
/// its tailnet name) see one id and keep one row. `None` only when
/// there is no data dir to keep it in.
pub fn host_identity() -> Option<String> {
    let path = host_discovery::default_dir()?.join("host-id");
    if let Ok(held) = std::fs::read_to_string(&path) {
        let held = held.trim();
        if !held.is_empty() {
            return Some(held.to_owned());
        }
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written once, atomically; a race between two first askers
    // leaves one id standing, and both read it back next time.
    let scratch = path.with_extension("new");
    if std::fs::write(&scratch, &id).is_ok() && std::fs::rename(&scratch, &path).is_ok() {
        return std::fs::read_to_string(&path)
            .ok()
            .map(|held| held.trim().to_owned())
            .filter(|held| !held.is_empty());
    }
    None
}

/// The kernel's hostname as a display name — "Studio" from
/// "Studio.local"; `None` when the system has none to give.
pub fn machine_name() -> Option<String> {
    let mut buf = [0u8; 256];
    let raw = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if raw != 0 {
        return None;
    }
    let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).into_owned();
    let name = name.strip_suffix(".local").unwrap_or(&name).trim();
    (!name.is_empty()).then(|| name.to_owned())
}

impl Host {
    pub fn new(config: HostConfig) -> Arc<Self> {
        let store = Store::new(config.data_dir.clone());
        let mut sessions = rpds::HashTrieMapSync::new_sync();
        let mut chats = rpds::HashTrieMapSync::new_sync();

        let mut local_annotations = Vec::new();
        for manifest in store.manifests() {
            if manifest.session == host_discovery::LOCAL_FS_SESSION {
                local_annotations = manifest.annotations;
                continue;
            }
            let mut chat_state = empty_chat(&manifest.default_chat.clone(), &manifest.title);
            for action in store.replay(&manifest.native_id, &manifest.default_chat) {
                let _ = ahp::reducers::apply_action_to_chat(&mut chat_state, &action);
            }
            // A turn the log never closed died with the previous host
            // process — end it, or the chat replays as busy forever.
            if let Some(active) = chat_state.active_turn.as_ref() {
                let cancelled = StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                    turn_id: active.id.clone(),
                    duration: 0,
                    meta: None,
                });
                let _ = ahp::reducers::apply_action_to_chat(&mut chat_state, &cancelled);
                store.append(&manifest.native_id, &manifest.default_chat, &cancelled);
            }
            // Queued messages replayed from the log belong to that dead
            // turn: their expanded prompts (and any review annotations)
            // died with the previous process, so they can never drain.
            for queued in chat_state.queued_messages.clone().into_iter().flatten() {
                let removed =
                    StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                        kind: PendingMessageKind::Queued,
                        id: queued.id.clone(),
                    });
                let _ = ahp::reducers::apply_action_to_chat(&mut chat_state, &removed);
                store.append(&manifest.native_id, &manifest.default_chat, &removed);
            }
            let spoken = !chat_state.turns.is_empty();
            let mut manifest = manifest;
            if !manifest.listed {
                if spoken {
                    manifest.listed = true;
                    let _ = store.write_manifest(&manifest);
                } else {
                    let _ = store.remove_session(&manifest.native_id);
                    continue;
                }
            }
            chats.insert_mut(
                manifest.default_chat.clone(),
                ChatEntry {
                    state: chat_state,
                    session: manifest.session.clone(),
                    native_id: manifest.native_id.clone(),
                    provider_session_id: manifest.provider_session_id.clone().or_else(|| {
                        (manifest.provider == "claude").then(|| manifest.native_id.clone())
                    }),
                    agent: None,
                    spoken,
                    retire_after_turn: false,
                    queued_prompts: std::collections::HashMap::new(),
                },
            );
            sessions.insert_mut(
                manifest.session.clone(),
                SessionEntry {
                    state: session_state(&manifest),
                    annotations: AnnotationsState {
                        annotations: manifest.annotations.clone(),
                    },
                    manifest,
                },
            );
        }
        let active = sessions.size() as i64;

        let local = Manifest {
            session: host_discovery::LOCAL_FS_SESSION.to_owned(),
            native_id: "local-fs".to_owned(),
            provider_session_id: None,
            provider: "hihost".to_owned(),
            working_directories: Vec::new(),
            primary: None,
            default_chat: String::new(),
            title: "Local Files".to_owned(),
            created_at: String::new(),
            annotations: local_annotations,
            model: None,
            thinking_level: None,
            permission_mode: None,
            worktree: false,
            listed: true,
        };
        sessions.insert_mut(
            local.session.clone(),
            SessionEntry {
                state: SessionState {
                    chats: Vec::new(),
                    default_chat: None,
                    changesets: Some(Vec::new()),
                    ..session_state(&local)
                },
                annotations: AnnotationsState {
                    annotations: local.annotations.clone(),
                },
                manifest: local,
            },
        );
        let host = Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let events_host = weak.clone();
            let lsp = crate::lsp::Pool::new(Arc::new(move |server, event| {
                if let Some(host) = events_host.upgrade() {
                    Host::ls_event(&host, server, event);
                }
            }));
            match &config.fsp_binary {
                Some(binary) => {
                    tracing::info!(target: "ahp_host", %binary, "fsp search engine");
                    eprintln!("[fsp] indexed search engine: {binary}");
                }
                None => {
                    tracing::info!(target: "ahp_host", "no fsp-server found — the walk serves search");
                    eprintln!("[fsp] no fsp-server found — the walk serves search");
                }
            }
            let runtime = tokio::runtime::Handle::try_current().ok();
            let ceh = config
                .ceh
                .clone()
                .filter(|_| runtime.is_some())
                .map(|ceh| {
                    tracing::info!(target: "ahp_host", endpoint = %ceh.endpoint.display(), binary = ?ceh.binary, "code engine host");
                    eprintln!(
                        "[ceh] code engine host: {} (binary {:?})",
                        ceh.endpoint.display(),
                        ceh.binary
                    );
                    Arc::new(crate::ceh::Sets::new(ceh))
                });
            // The engine exists with a binary of the host's own
            // discovery, or with a Code Engine Host to ask
            // (docs/file-search.md §5). The answer of CEH lands on
            // the engine; until then the walk serves search.
            let fsp = (config.fsp_binary.is_some() || ceh.is_some()).then(|| {
                crate::fsp::Engine::new(
                    config.fsp_binary.clone(),
                    config.fsp_data_dir.clone(),
                    Arc::new({
                        let host = weak.clone();
                        move |event| {
                            if let Some(host) = host.upgrade() {
                                match event {
                                    crate::fsp::FollowerEvent::Started => {
                                        host.follow_open_documents()
                                    }
                                    crate::fsp::FollowerEvent::Ended(follower) => {
                                        host.unfollow(&follower)
                                    }
                                }
                            }
                        }
                    }),
                    match ceh {
                        Some(_) => crate::fsp::CehSearch::Pending,
                        None => crate::fsp::CehSearch::absent(),
                    },
                )
            });
            if let (Some(engine), Some(sets), Some(runtime)) = (&fsp, &ceh, &runtime) {
                let engine = Arc::clone(engine);
                let client = Arc::clone(&sets.client);
                let warmed = weak.clone();
                runtime.spawn(async move {
                    engine.learn(client.search().await);
                    // The folders that registered before the answer
                    // warm the server now.
                    if let Some(host) = warmed.upgrade() {
                        host.fsp_sync_folders();
                    }
                });
            }
            if ceh.is_none() {
                eprintln!("[ceh] no code engine host — the built-in table serves lsp");
            }
            Self {
                lsp,
                ceh,
                runtime,
                question_patience: std::sync::atomic::AtomicU64::new(15 * 60 * 1000),
                fsp,
                lsp_inflight: Mutex::new(HashMap::new()),
                lsp_cancelled: Mutex::new(std::collections::HashSet::new()),
                clients: Mutex::new(HashMap::new()),
                dispatching: Mutex::new(HashMap::new()),
                retired: Mutex::new(std::collections::HashSet::new()),
                trace: crate::trace::HostTrace::new(),
                http: crate::http::HttpServer::new(),
                #[cfg(unix)]
                tailnet: crate::tailnet_face::TailnetServer::new(),
                web_root: std::sync::Mutex::new(None),
                state: Mutex::new(Arc::new(State {
                    server_seq: 0,
                    root: RootState {
                        agents: config.agents.clone(),
                        active_sessions: Some(active),
                        terminals: None,
                        config: None,
                        meta: None,
                    },
                    sessions,
                    chats,
                    subscribers: rpds::HashTrieMapSync::new_sync(),
                    terminals: rpds::HashTrieMapSync::new_sync(),
                    changesets: rpds::HashTrieMapSync::new_sync(),
                    histories: rpds::HashTrieMapSync::new_sync(),
                    document_seq: 0,
                    documents: rpds::HashTrieMapSync::new_sync(),
                    mirrors: rpds::HashTrieMapSync::new_sync(),
                    lsp_diagnostics: rpds::HashTrieMapSync::new_sync(),
                    locations: rpds::HashTrieMapSync::new_sync(),
                    watches: rpds::HashTrieMapSync::new_sync(),
                    mirror_watches: rpds::HashTrieMapSync::new_sync(),
                    life: Arc::from(crate::uuid_v4()),
                    abandoned: rpds::HashTrieMapSync::new_sync(),
                    contents: rpds::HashTrieMapSync::new_sync(),
                    replay: rpds::QueueSync::new_sync(),
                    next_connection: 0,
                    searches: rpds::HashTrieMapSync::new_sync(),
                })),
                store,
                config,
            }
        });
        host
    }

    /// The engine, absent when none was discovered or it demoted.
    fn fsp_engine(&self) -> Option<Arc<crate::fsp::Engine>> {
        self.fsp
            .as_ref()
            .filter(|engine| engine.available())
            .cloned()
    }

    /// Reconcile the FSP folder set with the OPEN sessions' GIT
    /// working directories — sessions with a live subscriber on
    /// their session channel, never the whole catalog (a host boots
    /// with every manifest it ever stored; registering that union
    /// would be an ask to index and WATCH a user's entire session
    /// history — the 2026-09-30 `~/Downloads` TCC prompt), and only
    /// git repositories among them (`fsp::indexable`). Registration
    /// is warmth only — an unregistered scope is scan-served per
    /// request — so it follows the folders actually in use.
    /// Idempotent; called from session AND subscription lifecycle.
    fn fsp_sync_folders(&self) {
        let Some(engine) = self.fsp_engine() else {
            return;
        };
        let state = self.snapshot();
        let desired: std::collections::HashSet<PathBuf> = state
            .sessions
            .iter()
            .filter(|(uri, _)| {
                state
                    .subscribers
                    .get(*uri)
                    .is_some_and(|subscribers| !subscribers.is_empty())
            })
            .flat_map(|(_, entry)| entry.manifest.working_directories.iter())
            .filter_map(|dir| crate::uris::file_path(dir))
            .filter(|dir| crate::fsp::indexable(dir))
            .collect();
        let any = !desired.is_empty();
        engine.sync_folders(desired.into_iter().collect());
        if any {
            // The indexing ask: the first open session spawns the
            // server warm.
            engine.ensure();
        }
    }

    /// Every open document overlay, for FSP replay at (re)spawn:
    /// (resource uri, full text), deduplicated by uri.
    /// The subscriptions of a follower that is gone end.
    fn unfollow(&self, follower: &Follower) {
        self.update(|state| {
            let channels: Vec<Uri> = state.subscribers.keys().cloned().collect();
            for channel in channels {
                let subscriber = SubscriberId::Follower(follower.id);
                let kept = drop_subscriber(&state.subscribers[&channel], subscriber);
                state.subscribers.insert_mut(channel, kept);
            }
        });
    }

    fn snapshot(&self) -> Arc<State> {
        Arc::clone(
            &self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn update<R>(&self, mutate: impl FnOnce(&mut State) -> R) -> R {
        let mut held = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = State::clone(&held);
        let result = mutate(&mut next);
        *held = Arc::new(next);
        result
    }

    pub async fn bind(self: Arc<Self>, socket: &std::path::Path) -> std::io::Result<()> {
        let _ = std::fs::remove_file(socket);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(socket)?;
        self.trace.ensure_watchdog();
        tracing::info!(
            target: "ahp_host",
            host = %self.trace.tag,
            socket = %socket.display(),
            "listening"
        );
        loop {
            let accepted = listener.accept().await;
            if let Err(error) = &accepted {
                tracing::error!(target: "ahp_host", host = %self.trace.tag, %error, "accept error");
            }
            let (stream, _addr) = accepted?;
            tracing::info!(target: "ahp_host", host = %self.trace.tag, "accepted a connection");
            let host = Arc::clone(&self);
            tokio::spawn(async move {
                let tag = host.trace.tag.clone();
                let outcome = host.serve_stream(stream).await;
                tracing::info!(target: "ahp_host", host = %tag, ?outcome, "connection task ended");
            });
        }
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub async fn serve_stream(self: Arc<Self>, stream: UnixStream) -> std::io::Result<()> {
        let (read, mut write) = stream.into_split();
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let connection = self.open_connection();

        let writer = tokio::spawn(async move {
            while let Some(line) = inbox.recv().await {
                if write.write_all(&line).await.is_err() {
                    break;
                }
                if write.flush().await.is_err() {
                    break;
                }
            }
        });
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            self.handle_line(connection, &outbox, &line).await;
        }
        self.close_connection(connection);
        writer.abort();
        tracing::info!(target: "ahp_host", host = %self.trace.tag, connection, "connection closed");
        Ok(())
    }

    pub(crate) async fn serve_ws(
        self: Arc<Self>,
        stream: axum::extract::ws::WebSocket,
    ) -> std::io::Result<()> {
        use axum::extract::ws::Message;
        use futures_util::{SinkExt, StreamExt};
        let (mut sink, mut source) = stream.split();
        let (outbox, mut inbox) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let connection = self.open_connection();
        let writer = tokio::spawn(async move {
            while let Some(line) = inbox.recv().await {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Text(text) => {
                    self.handle_line(connection, &outbox, text.as_str()).await;
                }
                Message::Close(_) => break,

                _ => {}
            }
        }
        self.close_connection(connection);
        writer.abort();
        tracing::info!(target: "ahp_host", host = %self.trace.tag, connection, "connection closed");
        Ok(())
    }

    pub(crate) fn open_connection(&self) -> u64 {
        let connection = self.update(|state| {
            state.next_connection += 1;
            state.next_connection
        });
        self.trace.ensure_watchdog();
        tracing::info!(target: "ahp_host", host = %self.trace.tag, connection, "connection open");
        connection
    }

    pub(crate) fn handle_line<'a>(
        self: &'a Arc<Self>,
        connection: u64,
        outbox: &'a Outbox,
        line: &'a str,
    ) -> impl std::future::Future<Output = ()> + Send + 'a {
        async move {
            if line.trim().is_empty() {
                return;
            }
            let Ok(message) = serde_json::from_str::<JsonRpcMessage>(line) else {
                return;
            };
            match message {
                JsonRpcMessage::Request(request) => {
                    tracing::info!(
                        target: "ahp_host",
                        host = %self.trace.tag,
                        connection,
                        method = %request.method,
                        id = request.id,
                        line = %host_discovery::logging::brief(&line),
                        "request"
                    );

                    let host = Arc::clone(&self);
                    let outbox = outbox.clone();

                    let answering: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
                        Box::pin(async move {
                            let seq = host.trace.begin(connection, request.id, &request.method);
                            let method = request.method.clone();
                            let id = request.id;
                            let answer = host.answer(connection, &outbox, request).await;
                            let took = host.trace.end(seq).unwrap_or_default();
                            let delivered = outbox.send(rpc::line(&answer)).is_ok();
                            tracing::info!(
                                target: "ahp_host",
                                host = %host.trace.tag,
                                connection,
                                method = %method,
                                id,
                                took_ms = took.as_secs_f64() * 1000.0,
                                delivered,
                                "answered"
                            );
                        });
                    tokio::spawn(answering);
                }
                JsonRpcMessage::Notification(notification) => {
                    tracing::info!(
                        target: "ahp_host",
                        host = %self.trace.tag,
                        connection,
                        method = %notification.method,
                        line = %host_discovery::logging::brief(&line),
                        "notification"
                    );
                    let params = notification.params.unwrap_or(Value::Null);
                    if notification.method == "dispatchAction" {
                        self.dispatch_answered(connection, outbox, params).await;
                    } else if notification.method == "lsp/$/cancelRequest" {
                        self.lsp_cancel(connection, &params);
                    } else if notification.method == "unsubscribe" {
                        // The SDK's `Client::unsubscribe` is a
                        // NOTIFICATION; serving only the request form
                        // leaves the subscriber row alive, and a
                        // reopened channel then hears every action
                        // once per leaked row.
                        if let Ok(params) = serde_json::from_value::<UnsubscribeParams>(params) {
                            self.unsubscribe(connection, &params.channel);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn dispatching_of(&self, connection: u64) -> Arc<tokio::sync::Mutex<()>> {
        let mut dispatching = self.dispatching.lock().expect("dispatching");
        Arc::clone(dispatching.entry(connection).or_default())
    }

    /// The client of `connection` reconnects: its earlier connections
    /// apply no dispatch from here on, and the one that is being
    /// applied is waited for.
    async fn retire_earlier_connections(&self, connection: u64, params: &Value) {
        let Some(client_id) = params["clientId"].as_str() else {
            return;
        };
        let earlier: Vec<u64> = {
            let mut clients = self.clients.lock().expect("clients");
            let earlier: Vec<u64> = clients
                .iter()
                .filter(|(held, client)| **held < connection && client.as_str() == client_id)
                .map(|(held, _)| *held)
                .collect();
            for held in &earlier {
                clients.remove(held);
            }
            earlier
        };
        self.retired
            .lock()
            .expect("retired")
            .extend(earlier.iter().copied());
        for held in earlier {
            let dispatching = self.dispatching_of(held);
            let _applied = dispatching.lock().await;
        }
    }

    pub(crate) fn close_connection(self: &Arc<Self>, connection: u64) {
        self.clients.lock().expect("clients").remove(&connection);
        self.dispatching
            .lock()
            .expect("dispatching")
            .remove(&connection);
        self.retired.lock().expect("retired").remove(&connection);
        let mut abandoned: Vec<Uri> = Vec::new();
        let search = self.update(|state| {
            let channels: Vec<Uri> = state.subscribers.keys().cloned().collect();
            let mut touched: Vec<Uri> = Vec::new();
            for channel in channels {
                let rows = &state.subscribers[&channel];
                let kept = drop_subscriber(rows, SubscriberId::Connection(connection));
                if kept.len() != rows.len() {
                    touched.push(channel.clone());
                }
                state.subscribers.insert_mut(channel, kept);
            }

            // Locations channels die with their audience: reap every
            // one now subscriber-less whose minting connection or
            // last subscriber this was (docs/ahp/ahp-locations.md
            // §2.3) — `unsubscribe` handles the live-connection case.
            let dead: Vec<Uri> = state
                .locations
                .iter()
                .filter(|(channel, entry)| {
                    let unsubscribed = state
                        .subscribers
                        .get(*channel)
                        .is_none_or(|rows| rows.is_empty());
                    unsubscribed && (entry.connection == connection || touched.contains(channel))
                })
                .map(|(channel, _)| channel.clone())
                .collect();
            for channel in dead {
                state.locations.remove_mut(&channel);
                state.subscribers.remove_mut(&channel);
            }

            // A dying connection is NOT its subscriptions' unsubscribe:
            // the client did not say that it is done, it lost the
            // link, and `reconnect` asks for the same channels again.
            // Every channel that the connection leaves without a
            // subscriber is kept for `abandoned_patience` and is
            // disposed then, unless somebody subscribed meanwhile
            // (2026-12-22: a document dropped at once left the client
            // with a text that nothing fed).
            let now = std::time::Instant::now();
            for channel in &touched {
                let emptied = state.subscribers.get(channel).is_none_or(unheld);
                if emptied {
                    state.abandoned.insert_mut(channel.clone(), now);
                    abandoned.push(channel.clone());
                }
            }

            let search = state
                .searches
                .get(&connection)
                .map(|(_, held)| Arc::clone(held));
            state.searches.remove_mut(&connection);
            search
        });
        if let Some(search) = search {
            search.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.dispose_abandoned_later(abandoned);
        // The dying connection may have been a session's last
        // subscriber: its folders leave the FSP registry.
        self.fsp_sync_folders();
    }

    async fn http_serve(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let enabled = params
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !enabled {
            self.http.stop();
            host_discovery::update_http(None);
            return rpc::success(id, serde_json::json!({}));
        }

        if params.get("bind").is_none() && params.get("webRoot").is_none() {
            if let Some(url) = self.http.url() {
                return rpc::success(id, serde_json::json!({ "url": url }));
            }
        }

        let bind = params
            .get("bind")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0.0:0")
            .to_owned();

        if let Some(root) = params.get("webRoot").and_then(Value::as_str) {
            if let Ok(mut held) = self.web_root.lock() {
                *held = Some(std::path::PathBuf::from(root));
            }
        }
        let web_root = self.web_root.lock().ok().and_then(|held| held.clone());
        match crate::http::start(self, &bind, web_root).await {
            Ok(url) => {
                host_discovery::update_http(Some(url.clone()));
                rpc::success(id, serde_json::json!({ "url": url }))
            }
            Err(error) => rpc::failure(id, INTERNAL, format!("http bind failed: {error}")),
        }
    }

    /// The drawer's "Share Host on Tailnet": enable (idempotent) and
    /// answer where the enrollment stands — needsLogin carries the
    /// AuthURL, running carries the ws URL. Clients re-ask to watch
    /// it move.
    #[cfg(unix)]
    fn tailnet_serve(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let enabled = params
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !enabled {
            return rpc::failure(
                id,
                INTERNAL,
                "disabling the tailnet face is not supported yet",
            );
        }
        let hostname = params
            .get("hostname")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let web_root = self.web_root.lock().ok().and_then(|held| held.clone());
        crate::tailnet_face::TailnetServer::enable(
            self,
            crate::tailnet_face::Options { hostname },
            web_root,
        );
        rpc::success(id, self.tailnet.snapshot().to_json())
    }

    #[cfg(not(unix))]
    fn tailnet_serve(self: &Arc<Self>, id: u64, _params: Value) -> JsonRpcMessage {
        rpc::failure(id, INTERNAL, "tailnet serving is unix-only for now")
    }

    async fn answer(
        self: &Arc<Self>,
        connection: u64,
        outbox: &Outbox,
        request: JsonRpcRequest,
    ) -> JsonRpcMessage {
        let id = request.id;
        let params = request.params.unwrap_or(Value::Null);
        match request.method.as_str() {
            "initialize" => match serde_json::from_value::<InitializeParams>(params) {
                Ok(params) => {
                    self.clients
                        .lock()
                        .expect("clients")
                        .insert(connection, params.client_id.clone());
                    self.initialize(connection, outbox, id, params)
                }
                Err(error) => rpc::failure(id, INVALID_PARAMS, error.to_string()),
            },
            "subscribe" => match serde_json::from_value::<SubscribeParams>(params) {
                Ok(params) => {
                    self.subscribe(connection, outbox, id, &params.channel)
                        .await
                }
                Err(error) => rpc::failure(id, INVALID_PARAMS, error.to_string()),
            },
            "unsubscribe" => match serde_json::from_value::<UnsubscribeParams>(params) {
                Ok(params) => {
                    self.unsubscribe(connection, &params.channel);
                    rpc::success(id, Value::Null)
                }
                Err(error) => rpc::failure(id, INVALID_PARAMS, error.to_string()),
            },
            "ping" => rpc::success(id, Value::Null),
            "listSessions" => match serde_json::from_value::<ListSessionsParams>(params) {
                Ok(_) => {
                    let mut cli = crate::catalog::scan(&self.config.claude_home, 20);
                    cli.extend(crate::catalog::scan_codex(&self.config.codex_home, 20));
                    let state = self.snapshot();
                    let known: std::collections::HashSet<(String, String)> = state
                        .sessions
                        .values()
                        .filter_map(|entry| {
                            let manifest = &entry.manifest;
                            let native = manifest.provider_session_id.clone().or_else(|| {
                                (manifest.provider == "claude").then(|| manifest.native_id.clone())
                            })?;
                            Some((manifest.provider.clone(), native))
                        })
                        .collect();
                    let mut items: Vec<SessionSummary> = state
                        .sessions
                        .values()
                        .filter(|entry| entry.manifest.session != host_discovery::LOCAL_FS_SESSION)
                        .filter(|entry| entry.manifest.listed)
                        .map(|entry| summary(&self.store, entry))
                        .collect();
                    for session in cli {
                        if known.contains(&(session.provider.clone(), session.native_id.clone())) {
                            continue;
                        }
                        items.push(cli_summary(&session));
                    }
                    items.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
                    rpc::success(
                        id,
                        ListSessionsResult {
                            items,
                            next_cursor: None,
                        },
                    )
                }
                Err(error) => rpc::failure(id, INVALID_PARAMS, error.to_string()),
            },
            "reconnect" => {
                self.retire_earlier_connections(connection, &params).await;
                self.reconnect(connection, outbox, id, params)
            }
            method @ ("openDocument" | "storeDocument") if !self.serves_documents() => {
                rpc::failure(id, METHOD_NOT_FOUND, format!("Method not found: {method}"))
            }
            "openDocument" => self.open_document(id, params),
            "storeDocument" => self.store_document(id, params),
            method if method.starts_with("lsp/") => {
                self.handle_lsp(connection, id, method, params).await
            }
            "createSession" => self.create_session(id, params),
            "resolveSessionConfig" => self.resolve_session_config(id, params),
            "sessionConfigCompletions" => self.session_config_completions(id),
            "createChat" => self.create_chat(id, params),
            "disposeSession" => self.dispose_session(id, params),
            "fetchTurns" => self.fetch_turns(id, params),
            "createResourceWatch" => self.create_watch(id, params),
            "resourceRead" => {
                if std::env::var("HIHOST_TRACE").is_ok() {
                    eprintln!("[hihost] resourceRead {}", params["uri"]);
                }
                self.resource_read(id, params)
            }
            "resourceWrite" => self.resource_write(id, params),
            "resourceDelete" => self.resource_delete(id, params),
            "resourceMove" => self.resource_move(id, params),
            "resourceMkdir" => self.resource_mkdir(id, params),
            "resourceList" => {
                if std::env::var("HIHOST_TRACE").is_ok() {
                    eprintln!("[hihost] resourceList {}", params["uri"]);
                }
                self.resource_list(id, params)
            }
            "search" => self.search(connection, id, params).await,
            "searchLocations" => self.search_locations(connection, id, params),
            "symbolLocations" => self.symbol_locations(connection, id, params),
            "httpServe" => self.http_serve(id, params).await,
            "tailnetServe" => self.tailnet_serve(id, params),
            "createTerminal" => self.create_terminal(id, params),
            "disposeTerminal" => self.dispose_terminal(id, params),
            other => rpc::failure(id, METHOD_NOT_FOUND, format!("Method not found: {other}")),
        }
    }

    fn initialize(
        self: &Arc<Self>,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        params: InitializeParams,
    ) -> JsonRpcMessage {
        if !params
            .protocol_versions
            .iter()
            .any(|version| version == crate::PROTOCOL_VERSION)
        {
            return rpc::failure(
                id,
                VERSION_MISMATCH,
                format!(
                    "Client offered protocol versions {:?}, none of which are compatible with \
                     this server's version {} (server accepts ^{}).",
                    params.protocol_versions,
                    crate::PROTOCOL_VERSION,
                    crate::PROTOCOL_VERSION
                ),
            );
        }
        let mut snapshots = Vec::new();
        for channel in params.initial_subscriptions.into_iter().flatten() {
            self.materialize_cli_session(&channel);
            if let Some(snapshot) = self.subscribe_channel(connection, outbox, &channel) {
                snapshots.push(snapshot);
            }
        }
        let state = self.snapshot();
        rpc::success(
            id,
            InitializeResult {
                protocol_version: crate::PROTOCOL_VERSION.to_owned(),
                server_seq: state.server_seq,
                server_info: Some(Implementation {
                    name: crate::SERVER_NAME.to_owned(),
                    version: Some(crate::SERVER_VERSION.to_owned()),
                    title: None,
                }),
                snapshots,
                // The host's suggested browse root (the protocol's
                // "remote filesystem browsing" slot): the user's home
                // — the folder picker opens here.
                default_directory: std::env::var_os("HOME")
                    .map(|home| crate::uris::file_uri(Path::new(&home))),
                completion_trigger_characters: None,
                terminal_command_prefix: None,
                telemetry: None,
                automations: None,
                // Who this host IS, for the client's host list: the
                // machine's name and its OS (the drawer reads
                // "studio · macOS"). Extension keys, as the protocol
                // reserves `_meta` for.
                meta: Some({
                    let mut meta = host_identity_meta();
                    meta.insert(
                        himark_ahp_ext_types::EXTENSIONS_KEY.to_owned(),
                        Value::from(self.extensions()),
                    );
                    meta
                }),
            },
        )
    }

    fn reconnect(
        self: &Arc<Self>,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        params: Value,
    ) -> JsonRpcMessage {
        if let Some(client_id) = params["clientId"].as_str() {
            self.clients
                .lock()
                .expect("clients")
                .insert(connection, client_id.to_owned());
        }
        let last_seen = params["lastSeenServerSeq"].as_i64().unwrap_or(0);
        let channels: Vec<Uri> = params["subscriptions"]
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for channel in &channels {
            self.materialize_cli_session(channel);
        }
        let covered = {
            let state = self.snapshot();
            state
                .replay
                .peek()
                .map(|oldest| oldest.server_seq as i64 <= last_seen + 1)
                .unwrap_or(state.server_seq <= last_seen)
        };
        if covered {
            let mut missing = Vec::new();
            let mut actions = Vec::new();
            self.update(|state| {
                for channel in &channels {
                    let known = channel == ROOT
                        || channel == himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL
                        || state.sessions.contains_key(channel)
                        || state.chats.contains_key(channel)
                        || state.terminals.contains_key(channel)
                        || state.changesets.contains_key(channel)
                        || state.histories.contains_key(channel)
                        || state.lsp_diagnostics.contains_key(channel)
                        || state.locations.contains_key(channel)
                        || state.watches.contains_key(channel)
                        || state.documents.contains_key(channel)
                        || annotations_session(channel)
                            .is_some_and(|session| state.sessions.contains_key(&session));
                    if !known {
                        missing.push(channel.clone());
                        continue;
                    }
                    subscribe_outbox(state, channel, connection, outbox);
                }
                actions.extend(
                    state
                        .replay
                        .iter()
                        .filter(|envelope| {
                            envelope.server_seq as i64 > last_seen
                                && channels.contains(&envelope.channel)
                        })
                        .cloned(),
                );
                // A client that comes back hears what there is now:
                // the documents it holds may be gone, and a host that
                // was restarted has nothing to replay.
                if channels
                    .iter()
                    .any(|channel| channel == himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL)
                {
                    announce_documents(state);
                }
            });
            return rpc::success(
                id,
                ahp_types::commands::ReconnectResult::Replay(
                    ahp_types::commands::ReconnectReplayResult { actions, missing },
                ),
            );
        }

        // The state of each channel, as a subscribe answers it. A
        // document's state is of the Documents extension and no
        // `SnapshotState`, so the snapshots are put together as JSON.
        let mut snapshots: Vec<Value> = Vec::new();
        for channel in &channels {
            // History and diagnostics channels carry their own
            // subscribe routing: their outbox is subscribed again so
            // that live broadcasts resume, and the client keeps its
            // own replica.
            if channel == himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL {
                self.update(|state| {
                    subscribe_outbox(state, channel, connection, outbox);
                    announce_documents(state);
                });
            } else if channel.starts_with(crate::documents::CHANNEL_PREFIX) {
                snapshots.extend(self.document_snapshot(connection, outbox, channel));
            } else if crate::history::channel_folder(channel).is_some() {
                let _ = self.subscribe_history(connection, outbox, id, channel);
            } else if channel.starts_with(LSP_DIAGNOSTICS_PREFIX) {
                let _ = self.subscribe_diagnostics(connection, outbox, id, channel);
            } else if channel.starts_with(LOCATIONS_PREFIX) {
                let _ = self.subscribe_locations(connection, outbox, id, channel);
            } else if let Some(snapshot) = self.subscribe_channel(connection, outbox, channel) {
                snapshots.extend(serde_json::to_value(snapshot).ok());
            }
        }
        let mut result = serde_json::to_value(ahp_types::commands::ReconnectResult::Snapshot(
            ahp_types::commands::ReconnectSnapshotResult {
                snapshots: Vec::new(),
            },
        ))
        .unwrap_or_default();
        result["snapshots"] = Value::Array(snapshots);
        rpc::success(id, result)
    }

    async fn subscribe(
        self: &Arc<Self>,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        channel: &Uri,
    ) -> JsonRpcMessage {
        self.materialize_cli_session(channel);
        self.ensure_changeset(channel);

        if crate::history::channel_folder(channel).is_some() {
            return self.subscribe_history(connection, outbox, id, channel);
        }

        if channel == himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL && self.serves_documents()
        {
            return self.subscribe_documents(connection, outbox, id);
        }
        if channel.starts_with(crate::documents::CHANNEL_PREFIX) {
            return self.subscribe_document(connection, outbox, id, channel);
        }
        if channel.starts_with(LSP_DIAGNOSTICS_PREFIX) {
            return self.subscribe_diagnostics(connection, outbox, id, channel);
        }
        if channel.starts_with(LOCATIONS_PREFIX) {
            return self.subscribe_locations(connection, outbox, id, channel);
        }
        let answered = self.subscribe_channel(connection, outbox, channel);

        if answered.is_some()
            && (crate::changes::channel_folder(channel).is_some()
                || crate::changes::channel_commit(channel).is_some())
        {
            self.recompute_changes(channel);
        }
        if answered.is_some() {
            // An opened session's folders are the FSP indexing ask.
            self.fsp_sync_folders();
        }
        match answered {
            Some(snapshot) => rpc::success(
                id,
                SubscribeResult {
                    snapshot: Some(snapshot),
                },
            ),
            None => rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}")),
        }
    }

    /// Drop one connection's subscription to a channel; when the
    /// LAST subscriber leaves, dispose the channel's dependents
    /// (watches, changesets, document mirrors). Serves both wire
    /// forms — the request and the SDK's notification.
    fn unsubscribe(&self, connection: u64, channel: &Uri) {
        self.update(|state| {
            let empty = match state.subscribers.get(channel) {
                Some(subscribers) => {
                    let kept =
                        drop_subscriber(subscribers, SubscriberId::Connection(connection));
                    let empty = unheld(&kept);
                    state.subscribers.insert_mut(channel.clone(), kept);
                    empty
                }
                None => true,
            };

            if empty {
                dispose_unsubscribed(state, channel);
            }
        });
        // A closed session's folders leave the FSP registry.
        self.fsp_sync_folders();
    }

    fn subscribe_channel(
        &self,
        connection: u64,
        outbox: &Outbox,
        channel: &Uri,
    ) -> Option<Snapshot> {
        self.update(|state| {
            let snapshot_state = if channel == ROOT {
                SnapshotState::Root(Box::new(state.root.clone()))
            } else if let Some(entry) = state.sessions.get(channel) {
                SnapshotState::Session(Box::new(entry.state.clone()))
            } else if let Some(entry) = state.chats.get(channel) {
                SnapshotState::Chat(Box::new(tail_window(&entry.state)))
            } else if let Some(entry) = state.terminals.get(channel) {
                SnapshotState::Terminal(Box::new(entry.state.clone()))
            } else if let Some(entry) = state.changesets.get(channel) {
                SnapshotState::Changeset(Box::new(entry.state.clone()))
            } else if let Some(entry) = state.watches.get(channel) {
                SnapshotState::ResourceWatch(Box::new(ahp_types::state::ResourceWatchState {
                    root: entry.root.clone(),
                    recursive: false,
                    excludes: None,
                    includes: None,
                }))
            } else if let Some(entry) =
                annotations_session(channel).and_then(|session| state.sessions.get(&session))
            {
                SnapshotState::Annotations(Box::new(entry.annotations.clone()))
            } else {
                return None;
            };
            let from_seq = state.server_seq;
            subscribe_outbox(state, channel, connection, outbox);
            Some(Snapshot {
                resource: channel.clone(),
                state: snapshot_state,
                from_seq,
            })
        })
    }

    fn materialize_cli_session(self: &Arc<Self>, channel: &Uri) {
        let session_uri = annotations_session(channel).unwrap_or_else(|| channel.clone());
        let channel = &session_uri;
        let storage_id = match channel.strip_prefix("ahp-session:/") {
            Some(storage_id) => storage_id.to_owned(),
            None => return,
        };
        {
            let state = self.snapshot();
            if state.sessions.contains_key(channel) {
                return;
            }
        }
        let mut cli = crate::catalog::scan(&self.config.claude_home, 100);
        cli.extend(crate::catalog::scan_codex(&self.config.codex_home, 100));
        let Some(session) = cli.into_iter().find(|held| held.storage_id == storage_id) else {
            return;
        };
        let default_chat = format!("ahp-chat:/{storage_id}");
        let manifest = Manifest {
            session: channel.clone(),
            native_id: storage_id.clone(),
            provider_session_id: Some(session.native_id.clone()),
            provider: session.provider.clone(),
            working_directories: session
                .cwd
                .iter()
                .map(|cwd| crate::uris::file_uri(std::path::Path::new(&cwd)))
                .collect(),

            primary: session
                .cwd
                .iter()
                .map(|cwd| crate::uris::file_uri(std::path::Path::new(&cwd)))
                .next(),
            default_chat: default_chat.clone(),
            title: session.title.clone(),
            created_at: now_rfc3339(),
            annotations: Vec::new(),
            model: None,
            thinking_level: None,
            permission_mode: None,
            worktree: false,
            listed: true,
        };
        let mut chat_state = empty_chat(&default_chat, &session.title);
        for action in crate::catalog::session_backfill_actions(&session) {
            let _ = ahp::reducers::apply_action_to_chat(&mut chat_state, &action);
        }
        let _ = self.store.write_manifest(&manifest);
        self.update(|state| {
            state.chats.insert_mut(
                default_chat,
                ChatEntry {
                    state: chat_state,
                    session: channel.clone(),
                    native_id: storage_id,
                    provider_session_id: manifest.provider_session_id.clone(),
                    agent: None,
                    spoken: true,
                    retire_after_turn: false,
                    queued_prompts: std::collections::HashMap::new(),
                },
            );
            state.sessions.insert_mut(
                channel.clone(),
                SessionEntry {
                    state: session_state(&manifest),
                    manifest,
                    annotations: AnnotationsState {
                        annotations: Vec::new(),
                    },
                },
            );
            state.root.active_sessions = Some(state.sessions.size() as i64);
        });
    }

    fn fetch_turns(&self, id: u64, params: Value) -> JsonRpcMessage {
        let channel: Uri = params["channel"].as_str().unwrap_or_default().to_owned();
        let cursor = params["cursor"]
            .as_str()
            .and_then(|cursor| cursor.parse::<usize>().ok());
        let page = {
            let state = self.snapshot();
            let Some(entry) = state.chats.get(&channel) else {
                return rpc::failure(id, NO_SUCH_CHANNEL, format!("no chat {channel}"));
            };
            let turns = &entry.state.turns;

            let end = cursor.unwrap_or(0).min(turns.len());
            let start = end.saturating_sub(TURN_PAGE);
            ahp_types::actions::ChatTurnsLoadedAction {
                turns: turns[start..end].to_vec(),
                turns_next_cursor: (start > 0).then(|| start.to_string()),
            }
        };
        self.broadcast_unfolded(&channel, StateAction::ChatTurnsLoaded(page));
        rpc::success(id, serde_json::json!({}))
    }

    fn apply(&self, channel: &Uri, action: StateAction) {
        let mut summary_changes: Option<(Uri, PartialSessionSummary)> = None;
        self.update(|state| {
            state.server_seq += 1;
            let server_seq = state.server_seq as u64;
            if channel == ROOT {
                let mut root = state.root.clone();
                let _ = ahp::reducers::apply_action_to_root(&mut root, &action);
                state.root = root;
            } else if let Some(entry) = state.sessions.get(channel) {
                let mut entry = entry.clone();
                let before = entry.state.status;
                let _ = ahp::reducers::apply_action_to_session(&mut entry.state, &action);
                let after = entry.state.status;
                state.sessions.insert_mut(channel.clone(), entry);
                if after != before {
                    summary_changes = Some((
                        channel.clone(),
                        PartialSessionSummary {
                            status: Some(after),
                            ..Default::default()
                        },
                    ));
                }
            } else if let Some(entry) = state.chats.get(channel) {
                let mut entry = entry.clone();
                let outcome = ahp::reducers::apply_action_to_chat(&mut entry.state, &action);
                let touched = outcome == ahp::reducers::ReduceOutcome::Applied;
                self.store.append(&entry.native_id, channel, &action);
                let session = entry.session.clone();
                state.chats.insert_mut(channel.clone(), entry);
                summary_changes = sync_session_summary(state, &session, touched);
            } else if let Some(entry) = state.terminals.get(channel) {
                let mut entry = entry.clone();
                let _ = ahp::reducers::apply_action_to_terminal(&mut entry.state, &action);
                trim_scrollback(&mut entry.state);
                state.terminals.insert_mut(channel.clone(), entry);
            } else if let Some(entry) = state.changesets.get(channel) {
                let mut entry = entry.clone();
                let _ = ahp::reducers::apply_action_to_changeset(&mut entry.state, &action);
                state.changesets.insert_mut(channel.clone(), entry);
            } else if let Some((session, entry)) =
                annotations_session(channel).and_then(|session| {
                    state
                        .sessions
                        .get(&session)
                        .cloned()
                        .map(|entry| (session, entry))
                })
            {
                let mut entry = entry;
                let _ = ahp::reducers::apply_action_to_annotations(&mut entry.annotations, &action);

                entry.manifest.annotations = entry.annotations.annotations.clone();
                let _ = self.store.write_manifest(&entry.manifest);
                state.sessions.insert_mut(session, entry);
            }
            let envelope = ahp_types::actions::ActionEnvelope {
                channel: channel.clone(),
                action,
                server_seq,
                origin: answer_for(channel),
                rejection_reason: None,
            };
            let line = rpc::line(&rpc::notification("action", &envelope));
            if let Some(subscribers) = state.subscribers.get(channel) {
                for (_, outbox) in subscribers.iter() {
                    let _ = outbox.send(line.clone());
                }
            }
            state.replay.enqueue_mut(envelope);
            if state.replay.len() > REPLAY_DEPTH {
                state.replay.dequeue_mut();
            }
        });
        if let Some((session, changes)) = summary_changes {
            self.notify_root(
                "root/sessionSummaryChanged",
                serde_json::json!({
                    "channel": ROOT,
                    "session": session,
                    "changes": changes,
                }),
            );
        }
    }

    fn broadcast_unfolded(&self, channel: &Uri, action: StateAction) {
        self.update(|state| {
            state.server_seq += 1;
            let server_seq = state.server_seq as u64;
            let envelope = ahp_types::actions::ActionEnvelope {
                channel: channel.clone(),
                action,
                server_seq,
                origin: None,
                rejection_reason: None,
            };
            let line = rpc::line(&rpc::notification("action", &envelope));
            if let Some(subscribers) = state.subscribers.get(channel) {
                for (_, outbox) in subscribers.iter() {
                    let _ = outbox.send(line.clone());
                }
            }
        });
    }

    fn notify_root(&self, method: &str, params: impl serde::Serialize) {
        let state = self.snapshot();
        let line = rpc::line(&rpc::notification(method, params));
        if let Some(subscribers) = state.subscribers.get(ROOT) {
            for (_, outbox) in subscribers {
                let _ = outbox.send(line.clone());
            }
        }
    }

    fn resolve_session_config(&self, id: u64, params: Value) -> JsonRpcMessage {
        let overlay = params["config"].as_object().cloned();
        let result = ahp_types::commands::ResolveSessionConfigResult {
            schema: session_config_schema(),
            values: session_config_values(overlay.as_ref()),
        };
        match serde_json::to_value(result) {
            Ok(value) => rpc::success(id, value),
            Err(error) => rpc::failure(id, INTERNAL, error.to_string()),
        }
    }

    fn session_config_completions(&self, id: u64) -> JsonRpcMessage {
        let result = ahp_types::commands::SessionConfigCompletionsResult { items: Vec::new() };
        match serde_json::to_value(result) {
            Ok(value) => rpc::success(id, value),
            Err(error) => rpc::failure(id, INTERNAL, error.to_string()),
        }
    }

    fn create_session(&self, id: u64, params: Value) -> JsonRpcMessage {
        let requested = params["channel"].as_str().unwrap_or_default().to_owned();
        if requested.is_empty() {
            return rpc::failure(id, INVALID_PARAMS, "no channel");
        }
        let provider = params["provider"].as_str().unwrap_or("claude").to_owned();
        if !matches!(provider.as_str(), "claude" | "codex") {
            return rpc::failure(
                id,
                INVALID_PARAMS,
                format!("unsupported agent provider: {provider}"),
            );
        }
        let working_directories: Vec<Uri> = params["workingDirectories"]
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let native_id = crate::uuid_v4();
        let default_chat = format!("ahp-chat:/{}", crate::uuid_v4());

        // The "New worktree" tick is HONORED here, at the one moment
        // the session's directories are minted: the primary directory
        // is replaced with a fresh worktree of its repository, so
        // everything that follows the manifest — the file tree, the
        // spawn cwd, FSP, the changesets — lives in the worktree. A
        // failed bootstrap falls back to the directory itself and the
        // manifest says `worktree: false`, so the config tells the truth.
        let (working_directories, worktree) =
            match params["config"]["worktree"].as_bool().unwrap_or(false) {
                true => match bootstrap_worktree(&working_directories, &native_id) {
                    Some(dirs) => (dirs, true),
                    None => (working_directories, false),
                },
                false => (working_directories, false),
            };

        let primary = Some(working_directories.first().cloned().unwrap_or_default());
        let manifest = Manifest {
            session: requested.clone(),
            native_id: native_id.clone(),
            provider_session_id: (provider == "claude").then(|| native_id.clone()),
            provider,
            working_directories,
            primary,
            default_chat: default_chat.clone(),
            title: "New Session".to_owned(),
            created_at: now_rfc3339(),
            annotations: Vec::new(),
            model: params["model"]["id"].as_str().map(str::to_owned),
            thinking_level: params["model"]["config"]["thinkingLevel"]
                .as_str()
                .map(str::to_owned),
            permission_mode: params["config"]["permissionMode"]
                .as_str()
                .map(str::to_owned),
            worktree,

            listed: !params["config"]["unlisted"].as_bool().unwrap_or(false),
        };
        if let Err(error) = self.store.write_manifest(&manifest) {
            return rpc::failure(id, INTERNAL, error.to_string());
        }
        let exists = self.update(|state| {
            if state.sessions.contains_key(&requested) {
                return true;
            }
            state.chats.insert_mut(
                default_chat.clone(),
                ChatEntry {
                    state: empty_chat(&manifest.default_chat.clone(), &manifest.title),
                    session: requested.clone(),
                    native_id: native_id.clone(),
                    provider_session_id: manifest.provider_session_id.clone(),
                    agent: None,
                    spoken: false,
                    retire_after_turn: false,
                    queued_prompts: std::collections::HashMap::new(),
                },
            );
            state.sessions.insert_mut(
                requested.clone(),
                SessionEntry {
                    state: session_state(&manifest),
                    manifest: manifest.clone(),
                    annotations: AnnotationsState {
                        annotations: Vec::new(),
                    },
                },
            );
            state.root.active_sessions = Some(state.sessions.size() as i64);
            false
        });
        if exists {
            return rpc::failure(id, -32003, format!("session exists: {requested}"));
        }

        if manifest.listed {
            self.notify_root(
                "root/sessionAdded",
                serde_json::json!({
                    "channel": ROOT,
                    "summary": summary_of(&manifest),
                }),
            );
        }
        self.fsp_sync_folders();
        rpc::success(id, Value::Null)
    }

    fn create_chat(&self, id: u64, params: Value) -> JsonRpcMessage {
        let session: Uri = params["channel"].as_str().unwrap_or_default().to_owned();
        let chat: Uri = params["chat"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("ahp-chat:/{}", crate::uuid_v4()));
        let summary = self.update(|state| {
            let entry = state.sessions.get(&session)?;
            let native_id = crate::uuid_v4();
            let provider_session_id =
                (entry.manifest.provider == "claude").then(|| native_id.clone());
            let summary = ChatSummary {
                resource: chat.clone(),
                title: entry.manifest.title.clone(),
                status: 1,
                activity: None,
                modified_at: now_rfc3339(),
                origin: Some(ChatOrigin::User),
                interactivity: None,
                working_directories: None,
            };
            state.chats.insert_mut(
                chat.clone(),
                ChatEntry {
                    state: empty_chat(&chat, "New Chat"),
                    session: session.clone(),
                    native_id,
                    provider_session_id,
                    agent: None,
                    spoken: false,
                    retire_after_turn: false,
                    queued_prompts: std::collections::HashMap::new(),
                },
            );
            Some(summary)
        });
        let Some(summary) = summary else {
            return rpc::failure(id, NO_SUCH_CHANNEL, format!("no session {session}"));
        };
        self.apply(
            &session,
            StateAction::SessionChatAdded(ahp_types::actions::SessionChatAddedAction { summary }),
        );
        rpc::success(id, Value::Null)
    }

    fn dispose_session(&self, id: u64, params: Value) -> JsonRpcMessage {
        let session: Uri = params["channel"].as_str().unwrap_or_default().to_owned();
        let removed = self.update(|state| {
            let entry = state.sessions.get(&session).cloned()?;
            state.sessions.remove_mut(&session);
            let chats: Vec<(Uri, ChatEntry)> = state
                .chats
                .iter()
                .filter(|(_, chat)| chat.session == session)
                .map(|(uri, chat)| (uri.clone(), chat.clone()))
                .collect();
            for (uri, chat) in chats {
                state.chats.remove_mut(&uri);
                if let Some(agent) = chat.agent {
                    agent.shutdown();
                }
            }
            state.root.active_sessions = Some(state.sessions.size() as i64);
            Some(entry)
        });
        let Some(removed) = removed else {
            return rpc::failure(id, NO_SUCH_CHANNEL, format!("no session {session}"));
        };
        let _ = self.store.remove_session(&removed.manifest.native_id);
        self.fsp_sync_folders();
        self.notify_root(
            "root/sessionRemoved",
            serde_json::json!({"channel": ROOT, "session": session}),
        );
        rpc::success(id, Value::Null)
    }

    /// A client's dispatch, ANSWERED (docs/channels.md §7). The client
    /// applied the action before it sent it and holds it as a
    /// speculation until the host's envelope comes back with the
    /// client's `origin`. So every dispatch gets exactly one such
    /// envelope: the first action the dispatch applies on its channel
    /// — the one sent, or the one the host made of it — or, when it
    /// applied none, the action with a `rejectionReason`, to the
    /// client alone. A document answers an edit that it applied the
    /// same way, and one that it did not apply not at all: the edit
    /// was made on a version that the document has left, and the edit
    /// that moved it is what tells the client. The channels of history
    /// answer in their own protocol.
    async fn dispatch_answered(self: &Arc<Self>, connection: u64, outbox: &Outbox, params: Value) {
        let dispatching = self.dispatching_of(connection);
        let _dispatching = dispatching.lock().await;
        if self.retired.lock().expect("retired").contains(&connection) {
            return;
        }
        let channel = params["channel"].as_str().unwrap_or_default().to_owned();
        let document = channel.starts_with(crate::documents::CHANNEL_PREFIX);
        let own_protocol = crate::history::channel_folder(&channel).is_some();
        let origin = params["clientSeq"]
            .as_i64()
            .filter(|_| !own_protocol)
            .and_then(|client_seq| {
                let client_id = self
                    .clients
                    .lock()
                    .expect("clients")
                    .get(&connection)
                    .cloned()?;
                Some(ahp_types::actions::ActionOrigin {
                    client_id,
                    client_seq,
                })
            });
        let Some(origin) = origin else {
            return self.dispatch(params).await;
        };
        let sent = params["action"].clone();
        let unanswered = ANSWERING
            .scope(
                std::cell::RefCell::new(Some((channel.clone(), origin))),
                async {
                    self.dispatch(params).await;
                    ANSWERING.with(|slot| slot.borrow_mut().take())
                },
            )
            .await;
        let Some((channel, origin)) = unanswered else {
            return;
        };
        if document {
            return;
        }
        let envelope = ahp_types::actions::ActionEnvelope {
            channel,
            action: serde_json::from_value(sent.clone()).unwrap_or(StateAction::Unknown(sent)),
            server_seq: self.snapshot().server_seq as u64,
            origin: Some(origin),
            rejection_reason: Some("the host did not apply the action".to_owned()),
        };
        let _ = outbox.send(rpc::line(&rpc::notification("action", &envelope)));
    }

    async fn dispatch(self: &Arc<Self>, params: Value) {
        let trace = std::env::var("HIHOST_TRACE").is_ok();
        let envelope = match serde_json::from_value::<DispatchEnvelope>(params) {
            Ok(envelope) => envelope,
            Err(error) => {
                if trace {
                    eprintln!("[hihost] dispatch parse failed: {error}");
                }
                return;
            }
        };
        if trace {
            eprintln!(
                "[hihost] dispatch {:?} on {}",
                std::mem::discriminant(&envelope.action),
                envelope.channel
            );
        }
        let channel = envelope.channel;

        if channel.starts_with(crate::documents::CHANNEL_PREFIX) {
            if let StateAction::Unknown(value) = envelope.action {
                self.document_dispatch(&channel, value);
            }
            return;
        }

        if annotations_session(&channel).is_some() {
            self.annotations_dispatch(&channel, envelope.action);
            return;
        }

        if crate::history::channel_folder(&channel).is_some() {
            if let StateAction::Unknown(value) = envelope.action {
                self.history_dispatch(&channel, value);
            }
            return;
        }
        match &envelope.action {
            StateAction::ChatTurnStarted(started) => {
                // ONE live turn per chat. A turnStarted that arrives while a
                // turn is live is not a second turn — the reducer would make
                // it the active turn and orphan every part of the live one,
                // and the provider would fold or drop its prompt and answer
                // both with one `result`, shifting every later reply onto the
                // wrong id. It is the spec's queued message (§4c): it keeps
                // the turn's id, waits, and drains on natural completion.
                if self.agent_of(&channel).is_some_and(|agent| agent.busy()) {
                    if trace {
                        eprintln!(
                            "[hihost] turn {} arrived mid-flight on {channel}: queued",
                            started.turn_id
                        );
                    }
                    // Expand NOW, not at drain time: the client deletes its
                    // review comments once this dispatch succeeds, so the
                    // annotations exist only at this moment.
                    let text = self.expanded_prompt(started);
                    self.update(|state| {
                        if let Some(entry) = state.chats.get(&channel) {
                            let mut entry = entry.clone();
                            entry.queued_prompts.insert(started.turn_id.clone(), text);
                            state.chats.insert_mut(channel.clone(), entry);
                        }
                    });
                    self.apply(
                        &channel,
                        StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
                            kind: PendingMessageKind::Queued,
                            id: started.turn_id.clone(),
                            message: started.message.clone(),
                        }),
                    );
                    return;
                }
                self.honor_message_model(&channel, &started.message);
                self.apply(&channel, envelope.action.clone());
                self.retitle_on_first_prompt(&channel, started);
                self.list_on_first_turn(&channel);
                let text = self.expanded_prompt(started);
                self.prompt(&channel, started.turn_id.clone(), text).await;
            }
            StateAction::ChatPendingMessageSet(_) | StateAction::ChatPendingMessageRemoved(_) => {
                self.apply(&channel, envelope.action);
            }
            StateAction::ChatToolCallConfirmed(confirmed) => {
                let approved = confirmed.approved;
                let tool = confirmed.tool_call_id.clone();
                let option = confirmed.selected_option_id.clone();
                self.apply(&channel, envelope.action);
                let agent = self.agent_of(&channel);
                if let Some(agent) = agent {
                    let _ = agent.answer(&tool, approved, option.as_deref()).await;
                }
            }
            StateAction::ChatTurnCancelled(cancelled) => {
                let turn_id = cancelled.turn_id.clone();
                // A cancel naming a queued message removes that entry — the
                // agent never saw the id, there is nothing to interrupt.
                if self.unqueue(&channel, &turn_id) {
                    return;
                }
                self.apply(&channel, envelope.action);
                if let Some(agent) = self.agent_of(&channel) {
                    let _ = agent.interrupt(&turn_id).await;
                }
            }

            StateAction::SessionWorkingDirectorySet(set) => {
                if crate::uris::file_path(&set.directory).is_none() {
                    // A dropped grant is a folder the client believes
                    // it gave the session — never refuse it silently.
                    eprintln!(
                        "[hihost] workingDirectorySet REFUSED on {channel}: not a file uri: {}",
                        set.directory
                    );
                    return;
                }
                let directory = set.directory.clone();
                self.apply(&channel, envelope.action);
                self.mutate_session(&channel, |manifest| {
                    if !manifest.working_directories.contains(&directory) {
                        manifest.working_directories.push(directory);
                    }
                });
                self.republish_session_catalog(&channel);
                self.republish_session_summary(&channel);
                self.fsp_sync_folders();
            }
            StateAction::SessionWorkingDirectoryRemoved(removed) => {
                let directory = removed.directory.clone();
                self.apply(&channel, envelope.action);
                self.mutate_session(&channel, |manifest| {
                    manifest
                        .working_directories
                        .retain(|held| *held != directory);
                });
                self.republish_session_catalog(&channel);
                self.republish_session_summary(&channel);
                self.fsp_sync_folders();
            }

            StateAction::SessionConfigChanged(changed) => {
                let mode = string_of(&changed.config, "permissionMode");
                let model = string_of(&changed.config, "model");
                let thinking = string_of(&changed.config, "thinkingLevel");
                self.apply(&channel, envelope.action);
                if mode.is_some() || model.is_some() || thinking.is_some() {
                    self.mutate_session(&channel, |manifest| {
                        if let Some(mode) = mode {
                            manifest.permission_mode = Some(mode);
                        }
                        if let Some(model) = model {
                            manifest.model = Some(model);
                        }
                        if let Some(thinking) = thinking {
                            manifest.thinking_level = Some(thinking);
                        }
                    });
                }
            }

            StateAction::TerminalInput(input) => {
                self.terminal_write(&channel, input.data.clone());
            }
            StateAction::TerminalResized(resized) => {
                let (cols, rows) = (resized.cols, resized.rows);
                self.apply(&channel, envelope.action);
                self.terminal_winsize(&channel, cols as u16, rows as u16);
            }

            _ => self.apply(&channel, envelope.action),
        }
    }

    fn annotations_dispatch(&self, channel: &Uri, action: StateAction) {
        let valid = {
            let state = self.snapshot();
            let Some(entry) =
                annotations_session(channel).and_then(|session| state.sessions.get(&session))
            else {
                return;
            };
            match &action {
                StateAction::AnnotationsSet(set) => !set.annotation.entries.is_empty(),
                StateAction::AnnotationsEntryRemoved(removed) => entry
                    .annotations
                    .annotations
                    .iter()
                    .find(|held| held.id == removed.annotation_id)
                    .map_or(true, |held| {
                        held.entries.len() > 1
                            || !held.entries.iter().any(|held| held.id == removed.entry_id)
                    }),
                StateAction::AnnotationsUpdated(_)
                | StateAction::AnnotationsRemoved(_)
                | StateAction::AnnotationsEntrySet(_) => true,
                _ => false,
            }
        };
        if !valid {
            if std::env::var("HIHOST_TRACE").is_ok() {
                eprintln!("[hihost] annotations dispatch rejected on {channel}");
            }
            return;
        }
        self.apply(channel, action);
        self.publish_annotations_summary(channel);
    }

    fn publish_annotations_summary(&self, channel: &Uri) {
        let Some(session) = annotations_session(channel) else {
            return;
        };
        let summary = self.update(|state| {
            let mut entry = state.sessions.get(&session)?.clone();
            let summary = annotations_summary(&session, &entry.annotations.annotations);
            entry.state.annotations = Some(summary.clone());
            state.sessions.insert_mut(session.clone(), entry);
            Some(summary)
        });
        let Some(summary) = summary else {
            return;
        };
        self.notify_root(
            "root/sessionSummaryChanged",
            serde_json::json!({
                "channel": ROOT,
                "session": session,
                "changes": {"annotations": summary},
            }),
        );
    }

    fn agent_of(&self, chat: &Uri) -> Option<LiveAgent> {
        let state = self.snapshot();
        state.chats.get(chat).and_then(|entry| entry.agent.clone())
    }

    async fn prompt(self: &Arc<Self>, chat: &Uri, turn_id: String, text: String) {
        let trace = std::env::var("HIHOST_TRACE").is_ok();
        if trace {
            eprintln!("[hihost] prompt {turn_id} on {chat}");
        }
        let agent = match self.ensure_agent(chat).await {
            Ok(agent) => agent,
            Err(error) => {
                if trace {
                    eprintln!("[hihost] ensure_agent failed: {error}");
                }
                self.turn_failed(chat, &turn_id, &error);
                return;
            }
        };
        if trace {
            eprintln!("[hihost] agent up, sending prompt");
        }
        if let Err(error) = agent.prompt(turn_id.clone(), text).await {
            self.turn_failed(chat, &turn_id, &error);
        }
    }

    async fn ensure_agent(self: &Arc<Self>, chat: &Uri) -> Result<LiveAgent, String> {
        let (
            provider,
            storage_id,
            provider_session_id,
            spoken,
            cwd,
            add_dirs,
            model,
            permission_mode,
            thinking_level,
        ) = {
            let state = self.snapshot();
            let entry = state
                .chats
                .get(chat)
                .ok_or_else(|| format!("no chat {chat}"))?;
            if let Some(agent) = &entry.agent {
                if !agent.is_dead() {
                    return Ok(agent.clone());
                }
            }
            let session = state
                .sessions
                .get(&entry.session)
                .ok_or_else(|| format!("no session {}", entry.session))?;

            let primary = session
                .manifest
                .primary
                .clone()
                .or_else(|| session.manifest.working_directories.first().cloned())
                .filter(|uri| !uri.is_empty());
            let cwd = primary
                .as_ref()
                .map(|uri| local_path(uri))
                .unwrap_or_else(std::env::temp_dir);
            let add_dirs: Vec<std::path::PathBuf> = session
                .manifest
                .working_directories
                .iter()
                .filter(|uri| Some(uri.as_str()) != primary.as_deref())
                .map(|uri| local_path(uri))
                .collect();
            (
                session.manifest.provider.clone(),
                entry.native_id.clone(),
                entry.provider_session_id.clone(),
                entry.spoken,
                cwd,
                add_dirs,
                session.manifest.model.clone(),
                session.manifest.permission_mode.clone(),
                session.manifest.thinking_level.clone(),
            )
        };
        let sink: crate::claude::Sink = Arc::new(ChatSink {
            host: Arc::clone(self),
            channel: chat.clone(),
        });
        let (agent, actual_provider_id) = match provider.as_str() {
            "claude" => {
                let native_id = provider_session_id.unwrap_or(storage_id);
                let agent = crate::claude::ClaudeAgent::spawn(
                    crate::claude::SpawnConfig {
                        binary: self.config.claude_binary.clone(),
                        cwd,
                        add_dirs,
                        native_id: native_id.clone(),
                        resume: spoken,
                        model,
                        permission_mode,
                        thinking_level,
                    },
                    sink,
                )
                .await?;
                (LiveAgent::Claude(agent), native_id)
            }
            "codex" => {
                let agent = crate::codex::CodexAgent::spawn(
                    crate::codex::SpawnConfig {
                        binary: self.config.codex_binary.clone(),
                        cwd,
                        add_dirs,
                        native_id: provider_session_id,
                        model,
                        permission_mode,
                        thinking_level,
                    },
                    sink,
                )
                .await?;
                let native_id = agent.native_id().to_owned();
                (LiveAgent::Codex(agent), native_id)
            }
            other => return Err(format!("unsupported agent provider: {other}")),
        };
        self.update(|state| {
            let mut entry = state
                .chats
                .get(chat)
                .cloned()
                .ok_or_else(|| format!("no chat {chat}"))?;
            entry.agent = Some(agent.clone());
            entry.provider_session_id = Some(actual_provider_id.clone());
            entry.spoken = true;
            let session_uri = entry.session.clone();
            state.chats.insert_mut(chat.clone(), entry);
            if let Some(session) = state.sessions.get(&session_uri) {
                if session.manifest.default_chat == *chat {
                    let mut session = session.clone();
                    session.manifest.provider_session_id = Some(actual_provider_id);
                    let _ = self.store.write_manifest(&session.manifest);
                    state.sessions.insert_mut(session_uri, session);
                }
            }
            Ok::<(), String>(())
        })?;
        Ok(agent)
    }

    fn mutate_session(&self, session: &Uri, mutate: impl FnOnce(&mut Manifest)) {
        self.update(|state| {
            let Some(entry) = state.sessions.get(session) else {
                return;
            };
            let mut entry = entry.clone();
            mutate(&mut entry.manifest);
            let _ = self.store.write_manifest(&entry.manifest);
            state.sessions.insert_mut(session.clone(), entry);
            let chats: Vec<Uri> = state
                .chats
                .iter()
                .filter(|(_, chat)| chat.session == *session)
                .map(|(uri, _)| uri.clone())
                .collect();
            for chat in chats {
                Self::retire_locked(state, &chat);
            }
        });
    }

    /// The CLI of `chat` moved its session to `model` by itself. The
    /// manifest and the session config follow. The live agent already
    /// runs that model, so it stays.
    fn agent_model_changed(&self, chat: &Uri, model: String) {
        let session = self.update(|state| {
            let session = state.chats.get(chat)?.session.clone();
            let mut entry = state.sessions.get(&session)?.clone();
            entry.manifest.model = Some(model.clone());
            let _ = self.store.write_manifest(&entry.manifest);
            state.sessions.insert_mut(session.clone(), entry);
            Some(session)
        });
        let Some(session) = session else {
            return;
        };
        let mut config = serde_json::Map::new();
        config.insert("model".to_owned(), serde_json::json!(model));
        self.apply(
            &session,
            StateAction::SessionConfigChanged(ahp_types::actions::SessionConfigChangedAction {
                config,
                replace: None,
            }),
        );
    }

    fn honor_message_model(&self, chat: &Uri, message: &ahp_types::state::Message) {
        let Some(selection) = &message.model else {
            return;
        };

        if selection.id.starts_with('@') {
            return;
        }
        let thinking = selection
            .config
            .as_ref()
            .and_then(|config| config.get("thinkingLevel"))
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        // The model names its HARNESS: a pick from another provider's
        // branch of the model tree re-homes the whole session.
        let provider = self
            .config
            .agents
            .iter()
            .find(|agent| agent.models.iter().any(|model| model.id == selection.id))
            .map(|agent| agent.provider.clone());
        let (session, changed, flipped) = {
            let state = self.snapshot();
            let Some(entry) = state.chats.get(chat) else {
                return;
            };
            let Some(held) = state.sessions.get(&entry.session) else {
                return;
            };
            let manifest = &held.manifest;
            let flipped = provider.filter(|provider| *provider != manifest.provider);
            let changed = manifest.model.as_deref() != Some(&selection.id)
                || (thinking.is_some() && manifest.thinking_level != thinking);
            (entry.session.clone(), changed, flipped)
        };
        if let Some(provider) = flipped {
            self.switch_provider(&session, &provider);
        }
        if !changed {
            return;
        }
        let model = selection.id.clone();
        self.mutate_session(&session, |manifest| {
            manifest.model = Some(model);
            if thinking.is_some() {
                manifest.thinking_level = thinking;
            }
        });
    }

    /// The model pick crossed HARNESSES: the session re-homes on the
    /// other provider. The transcript is ours and stays; the
    /// provider-side conversation starts over — a fresh minted id for
    /// claude (`--session-id` refuses a used one), none for codex (it
    /// mints its own). Agents retire so the next prompt spawns the
    /// new CLI.
    fn switch_provider(&self, session: &Uri, provider: &str) {
        self.update(|state| {
            let Some(entry) = state.sessions.get(session) else {
                return;
            };
            let mut entry = entry.clone();
            entry.manifest.provider = provider.to_owned();
            entry.manifest.provider_session_id = None;
            let _ = self.store.write_manifest(&entry.manifest);
            state.sessions.insert_mut(session.clone(), entry);
            let chats: Vec<Uri> = state
                .chats
                .iter()
                .filter(|(_, chat)| chat.session == *session)
                .map(|(uri, _)| uri.clone())
                .collect();
            for chat in chats {
                if let Some(held) = state.chats.get(&chat) {
                    let mut held = held.clone();
                    held.provider_session_id = (provider == "claude").then(crate::uuid_v4);
                    held.spoken = false;
                    state.chats.insert_mut(chat.clone(), held);
                }
                Self::retire_locked(state, &chat);
            }
        });
        self.notify_root(
            "root/sessionSummaryChanged",
            serde_json::json!({
                "channel": ROOT,
                "session": session,
                "changes": PartialSessionSummary {
                    provider: Some(provider.to_owned()),
                    ..Default::default()
                },
            }),
        );
    }

    fn retire_locked(state: &mut State, chat: &Uri) {
        let Some(entry) = state.chats.get(chat) else {
            return;
        };
        let mut entry = entry.clone();
        let Some(agent) = &entry.agent else { return };
        if agent.idle() {
            agent.shutdown();
            entry.agent = None;
            entry.retire_after_turn = false;
        } else {
            entry.retire_after_turn = true;
        }
        state.chats.insert_mut(chat.clone(), entry);
    }

    fn agent_action(self: &Arc<Self>, chat: &Uri, action: StateAction) {
        let terminal = matches!(
            action,
            StateAction::ChatTurnComplete(_)
                | StateAction::ChatTurnCancelled(_)
                | StateAction::ChatError(_)
        );
        let natural = matches!(action, StateAction::ChatTurnComplete(_));
        let errored = matches!(action, StateAction::ChatError(_));
        if let StateAction::ChatToolCallReady(ready) = &action {
            let question = ready
                .meta
                .as_ref()
                .is_some_and(|meta| meta.contains_key(crate::claude::QUESTION_META));
            if question {
                self.expire_question(chat, ready.turn_id.clone(), ready.tool_call_id.clone());
            }
        }
        self.apply(chat, action);
        if terminal {
            self.update(|state| {
                if state
                    .chats
                    .get(chat)
                    .is_some_and(|entry| entry.retire_after_turn)
                {
                    Self::retire_locked(state, chat);
                }
            });
        }
        if terminal && natural {
            self.drain_queue(chat);
        }
        // A cancel leaves the queue paused (it drains at the next natural
        // completion), but an ERROR strands it: the agent is broken, the
        // held prompts would fire at it one per later completion, surprise
        // included — drop them instead.
        if errored {
            self.purge_queue(chat);
        }
    }

    /// The channels that a closed connection left without a
    /// subscriber are disposed after `abandoned_patience`, each one
    /// only when nobody subscribed to it since.
    fn dispose_abandoned_later(self: &Arc<Self>, channels: Vec<Uri>) {
        if channels.is_empty() {
            return;
        }
        let patience = self.config.abandoned_patience;
        let Some(runtime) = &self.runtime else {
            self.dispose_abandoned(&channels, patience);
            return;
        };
        let host = Arc::downgrade(self);
        runtime.spawn(async move {
            tokio::time::sleep(patience).await;
            if let Some(host) = host.upgrade() {
                host.dispose_abandoned(&channels, patience);
            }
        });
    }

    fn dispose_abandoned(self: &Arc<Self>, channels: &[Uri], patience: std::time::Duration) {
        self.update(|state| {
            for channel in channels {
                // A later close of another connection restarts the
                // wait: its own timer disposes the channel.
                let due = state
                    .abandoned
                    .get(channel)
                    .is_some_and(|since| since.elapsed() >= patience);
                if !due {
                    continue;
                }
                state.abandoned.remove_mut(channel);
                dispose_unsubscribed(state, channel);
            }
        });
        // A disposed session's folders leave the FSP registry.
        self.fsp_sync_folders();
    }

    fn serves_documents(&self) -> bool {
        self.config.documents
    }

    /// The extensions that this host serves, as `initialize` lists
    /// them (docs/ahp/ahp-ext.md, decision 2).
    fn extensions(&self) -> Vec<&'static str> {
        use himark_ahp_ext_types::extension;
        [
            extension::DOCUMENTS,
            extension::SEARCH,
            extension::LSP,
            extension::HISTORY,
            extension::LOCATIONS,
        ]
        .into_iter()
        .filter(|name| *name != extension::DOCUMENTS || self.serves_documents())
        .collect()
    }

    /// A question to the user waits `question_patience` and is then
    /// declined, as the user would decline it: the user is away, and
    /// the agent goes on with its own judgment.
    fn expire_question(self: &Arc<Self>, chat: &Uri, turn_id: String, tool_call_id: String) {
        let Some(runtime) = &self.runtime else {
            return;
        };
        let patience = std::time::Duration::from_millis(
            self.question_patience
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        let host = Arc::clone(self);
        let chat = chat.clone();
        runtime.spawn(async move {
            tokio::time::sleep(patience).await;
            let Some(agent) = host.agent_of(&chat) else {
                return;
            };
            if !agent.asking(&tool_call_id) {
                return; // answered, or the turn was cancelled
            }
            host.apply(
                &chat,
                StateAction::ChatToolCallConfirmed(ahp_types::actions::ChatToolCallConfirmedAction {
                    turn_id,
                    tool_call_id: tool_call_id.clone(),
                    meta: None,
                    approved: false,
                    confirmed: None,
                    reason: Some(ahp_types::state::ToolCallCancellationReason::Skipped),
                    edited_tool_input: None,
                    user_suggestion: None,
                    reason_message: Some("Nobody answered in time.".to_owned().into()),
                    selected_option_id: None,
                }),
            );
            let _ = agent.question_expired(&tool_call_id).await;
        });
    }

    /// TEST SUPPORT: how long a question to the user waits for its
    /// answer.
    #[doc(hidden)]
    pub fn set_question_patience(&self, patience: std::time::Duration) {
        self.question_patience.store(
            patience.as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn drain_queue(self: &Arc<Self>, chat: &Uri) {
        let next = {
            let state = self.snapshot();
            state.chats.get(chat).and_then(|entry| {
                entry
                    .state
                    .queued_messages
                    .as_ref()
                    .and_then(|queue| queue.first().cloned())
            })
        };
        let Some(queued) = next else { return };
        let stored = self.update(|state| {
            let entry = state.chats.get(chat)?;
            let mut entry = entry.clone();
            let text = entry.queued_prompts.remove(&queued.id);
            state.chats.insert_mut(chat.clone(), entry);
            text
        });
        self.apply(
            chat,
            StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                kind: PendingMessageKind::Queued,
                id: queued.id.clone(),
            }),
        );
        let turn_id = format!("hihost-{}", crate::uuid_v4());
        let started = ChatTurnStartedAction {
            turn_id: turn_id.clone(),
            started_at: now_rfc3339(),
            message: queued.message.clone(),
            queued_message_id: Some(queued.id),
            meta: None,
        };
        let text = stored.unwrap_or_else(|| self.expanded_prompt(&started));
        self.honor_message_model(chat, &queued.message);
        self.apply(chat, StateAction::ChatTurnStarted(started));
        let host = Arc::clone(&self);
        let channel = chat.clone();
        tokio::spawn(async move {
            host.prompt(&channel, turn_id, text).await;
        });
    }

    /// Remove ONE queued message by id. True when the id named a queued
    /// entry — the caller then has no turn to interrupt.
    fn unqueue(self: &Arc<Self>, chat: &Uri, id: &str) -> bool {
        let queued = {
            let state = self.snapshot();
            state.chats.get(chat).is_some_and(|entry| {
                entry
                    .state
                    .queued_messages
                    .as_ref()
                    .is_some_and(|queue| queue.iter().any(|queued| queued.id == id))
            })
        };
        if !queued {
            return false;
        }
        self.update(|state| {
            if let Some(entry) = state.chats.get(chat) {
                let mut entry = entry.clone();
                entry.queued_prompts.remove(id);
                state.chats.insert_mut(chat.clone(), entry);
            }
        });
        self.apply(
            chat,
            StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                kind: PendingMessageKind::Queued,
                id: id.to_owned(),
            }),
        );
        true
    }

    fn purge_queue(self: &Arc<Self>, chat: &Uri) {
        let ids: Vec<String> = {
            let state = self.snapshot();
            state
                .chats
                .get(chat)
                .and_then(|entry| entry.state.queued_messages.as_ref())
                .map(|queue| queue.iter().map(|queued| queued.id.clone()).collect())
                .unwrap_or_default()
        };
        if ids.is_empty() {
            return;
        }
        self.update(|state| {
            if let Some(entry) = state.chats.get(chat) {
                let mut entry = entry.clone();
                entry.queued_prompts.clear();
                state.chats.insert_mut(chat.clone(), entry);
            }
        });
        for id in ids {
            self.apply(
                chat,
                StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
                    kind: PendingMessageKind::Queued,
                    id,
                }),
            );
        }
    }

    fn retitle_on_first_prompt(&self, chat: &Uri, started: &ChatTurnStartedAction) {
        let retitled = self.update(|state| {
            let entry = state.chats.get(chat)?;
            let session_uri = entry.session.clone();
            let mut session = state.sessions.get(&session_uri)?.clone();
            if session.manifest.title != "New Session" {
                return None;
            }
            let mut title = started.message.text.trim().replace('\n', " ");
            if title.len() > 64 {
                title.truncate(64);
            }
            if title.is_empty() {
                return None;
            }
            session.manifest.title = title.clone();
            session.state.title = title.clone();
            let _ = self.store.write_manifest(&session.manifest);
            state.sessions.insert_mut(session_uri.clone(), session);
            Some((session_uri, title))
        });
        let Some((session, fresh_title)) = retitled else {
            return;
        };
        self.notify_root(
            "root/sessionSummaryChanged",
            serde_json::json!({
                "channel": ROOT,
                "session": session,
                "changes": PartialSessionSummary {
                    title: Some(fresh_title),
                    modified_at: Some(now_rfc3339()),
                    ..Default::default()
                },
            }),
        );
    }

    fn list_on_first_turn(&self, chat: &Uri) {
        let flipped = self.update(|state| {
            let entry = state.chats.get(chat)?;
            let session_uri = entry.session.clone();
            let mut session = state.sessions.get(&session_uri)?.clone();
            if session.manifest.listed {
                return None;
            }
            session.manifest.listed = true;
            let _ = self.store.write_manifest(&session.manifest);
            let summary = summary(&self.store, &session);
            state.sessions.insert_mut(session_uri, session);
            Some(summary)
        });
        if let Some(summary) = flipped {
            self.notify_root(
                "root/sessionAdded",
                serde_json::json!({
                    "channel": ROOT,
                    "summary": summary,
                }),
            );
        }
    }

    fn turn_failed(&self, chat: &Uri, turn_id: &str, error: &str) {
        self.apply(
            chat,
            StateAction::ChatError(ahp_types::actions::ChatErrorAction {
                turn_id: turn_id.to_owned(),
                part: ahp_types::state::ErrorResponsePart {
                    error: ahp_types::state::ErrorInfo {
                        error_type: "sendFailed".to_owned(),
                        message: error.to_owned(),
                        stack: None,
                        meta: None,
                    },
                    resumable: None,
                },
                duration: 0,
                meta: None,
            }),
        );
    }

    fn create_watch(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        let uri = params["uri"].as_str().unwrap_or_default().to_owned();
        let channel = format!("ahp-resource-watch:/{}", crate::uuid_v4());
        let host = std::sync::Arc::downgrade(self);
        let fan_out = channel.clone();
        // The spec's watch is of an existing resource; the watcher
        // itself would happily wait for the path to appear.
        if let Err(error) = std::fs::symlink_metadata(&path) {
            return rpc::failure(id, -32002, format!("{}: {error}", path.display()));
        }
        let watcher = crate::watch::watch(&path, crate::watch::Scope::Entry, move |event| {
            let Some(host) = host.upgrade() else { return };
            let (path, change) = match event {
                crate::watch::Event::Dirty { path, .. } => (path, "updated"),
                crate::watch::Event::Rescan { path } => (path, "updated"),
                crate::watch::Event::Removed { path } => (path, "deleted"),
            };
            let items = [serde_json::json!({
                "uri": crate::uris::file_uri(&path),
                "type": change,
            })];
            host.apply(
                &fan_out,
                StateAction::ResourceWatchChanged(ahp_types::actions::ResourceWatchChangedAction {
                    changes: serde_json::json!({ "items": items }),
                }),
            );
        });
        let watcher = match watcher {
            Ok(watcher) => watcher,
            Err(error) => return rpc::failure(id, INTERNAL, error),
        };
        self.update(|state| {
            state.watches.insert_mut(
                channel.clone(),
                WatchEntry {
                    _watcher: Arc::new(watcher),
                    root: uri,
                },
            );
        });
        rpc::success(id, serde_json::json!({ "channel": channel }))
    }

    /// Resolve the folders of a search (docs/ahp/ahp-search.md §2.2).
    /// A search belongs to the host: the channel of the request is
    /// the root, the ask names its folders, and any folder of the
    /// machine may be named (docs/ahp/host-and-session.md). An ask
    /// without folders means the working directories of the session
    /// that the channel names, or of every session for the root.
    fn search_folders(
        &self,
        id: u64,
        channel: &str,
        folders: Option<&Vec<Uri>>,
    ) -> Result<Vec<PathBuf>, JsonRpcMessage> {
        let state = self.snapshot();
        let (roots, unnamed): (Vec<PathBuf>, Vec<PathBuf>) = match state.sessions.get(channel) {
            Some(entry) if channel != host_discovery::LOCAL_FS_SESSION => {
                let dirs: Vec<PathBuf> = entry
                    .manifest
                    .working_directories
                    .iter()
                    .map(local_path)
                    .collect();
                (dirs.clone(), dirs)
            }
            _ => (
                vec![PathBuf::from("/")],
                working_directories(&state)
                    .iter()
                    .filter_map(|dir| crate::uris::file_path(dir))
                    .collect(),
            ),
        };
        let folders: Vec<PathBuf> = match folders {
            Some(entries) => {
                let mut resolved = Vec::new();
                for entry in entries {
                    let Some(path) = crate::uris::file_path(entry) else {
                        return Err(rpc::failure(
                            id,
                            INVALID_PARAMS,
                            "folders must be file uris",
                        ));
                    };
                    resolved.push(path);
                }
                resolved
            }
            None => unnamed,
        };
        for folder in &folders {
            if !roots.iter().any(|root| folder.starts_with(root)) {
                return Err(rpc::failure(
                    id,
                    INVALID_PARAMS,
                    format!("folder outside the session: {}", folder.display()),
                ));
            }
        }
        Ok(folders)
    }

    async fn search(&self, connection: u64, id: u64, params: Value) -> JsonRpcMessage {
        const DEFAULT_LIMIT: usize = 128;
        const LIMIT_CAP: usize = 1024;
        let params: himark_ahp_ext_types::search::SearchParams =
            match serde_json::from_value(params) {
                Ok(params) => params,
                Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
            };
        let folders = match self.search_folders(id, &params.channel, params.folders.as_ref()) {
            Ok(folders) => folders,
            Err(refusal) => return refusal,
        };
        let query = hifind::SearchQuery {
            term: params.query,
            kind: params.kind,
            case_sensitive: params.case_sensitive,
            target: params.target,
        };
        let limit = params
            .limit
            .map(|limit| limit as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .min(LIMIT_CAP);
        if query.term.is_empty() || limit == 0 {
            return rpc::success(
                id,
                himark_ahp_ext_types::search::SearchResult {
                    hits: Vec::new(),
                    truncated: false,
                },
            );
        }
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lease = self.update(|state| {
            if state
                .searches
                .get(&connection)
                .is_some_and(|(lead, _)| *lead > id)
            {
                // A newer search already leads this connection: this
                // request lost the race to its own task scheduling.
                return None;
            }
            let held = state
                .searches
                .get(&connection)
                .map(|(_, held)| Arc::clone(held));
            state
                .searches
                .insert_mut(connection, (id, Arc::clone(&cancel)));
            Some(held)
        });
        let Some(superseded) = lease else {
            // Superseded before it started: answer as a cancelled
            // search does — cut off, nothing collected (§2.6).
            return rpc::success(
                id,
                himark_ahp_ext_types::search::SearchResult {
                    hits: Vec::new(),
                    truncated: true,
                },
            );
        };
        if let Some(superseded) = superseded {
            superseded.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        // All search rides FSP when it is there (docs/file-search.md §6):
        // fileSearch for the quick-open path lane, textSearch capped at
        // one match per file for the content lane — over ANY scope, the
        // server scans what it does not index. Only the classes FSP has
        // no vocabulary for fall through to the walk. `Gone` is the
        // crash window — this one request falls through while the
        // respawn happens behind it.
        let engine = self.fsp_engine().filter(|_| {
            use himark_ahp_ext_types::search::{SearchKind, SearchTarget};
            matches!(
                (query.target, query.kind),
                (SearchTarget::Path, SearchKind::Fuzzy)
                    | (SearchTarget::Content, SearchKind::Text | SearchKind::Regex)
            )
        });
        if let Some(engine) = engine {
            let outcome = match query.target {
                // Ranking lives in the FSP server; its score order IS
                // the answer order (ahp-search.md §2.5) — nobody above
                // this line re-sorts a fuzzy answer.
                himark_ahp_ext_types::search::SearchTarget::Path => engine
                    .file_search(
                        &folders,
                        &query.term,
                        query.case_sensitive,
                        limit,
                        Arc::clone(&cancel),
                    )
                    .await
                    .map(
                        |(paths, truncated)| himark_ahp_ext_types::search::SearchResult {
                            hits: paths
                                .iter()
                                .map(|path| crate::uris::file_uri(path))
                                .collect(),
                            truncated,
                        },
                    ),
                himark_ahp_ext_types::search::SearchTarget::Content => {
                    let collected = Arc::new(std::sync::Mutex::new(Vec::new()));
                    let sink = {
                        let collected = Arc::clone(&collected);
                        Arc::new(move |batch: Vec<crate::fsp::FileMatches>| {
                            let mut held = collected.lock().expect("content hits");
                            held.extend(batch.into_iter().map(|file| file.path));
                        })
                            as Arc<dyn Fn(Vec<crate::fsp::FileMatches>) + Send + Sync>
                    };
                    engine
                        .text_search(
                            &folders,
                            &query.term,
                            query.kind == himark_ahp_ext_types::search::SearchKind::Regex,
                            query.case_sensitive,
                            limit,
                            Some(1),
                            Arc::clone(&cancel),
                            sink,
                        )
                        .await
                        .map(|truncated| {
                            let paths =
                                std::mem::take(&mut *collected.lock().expect("content hits"));
                            path_ordered(paths, &folders, truncated)
                        })
                }
            };
            let served = match outcome {
                Ok(result) => Some(rpc::success(id, result)),
                Err(crate::fsp::FspFailure::Invalid(message)) => {
                    Some(rpc::failure(id, INVALID_PARAMS, message))
                }
                Err(crate::fsp::FspFailure::Gone) => None,
            };
            if let Some(answer) = served {
                self.update(|state| {
                    if state
                        .searches
                        .get(&connection)
                        .is_some_and(|(lead, _)| *lead == id)
                    {
                        state.searches.remove_mut(&connection);
                    }
                });
                return answer;
            }
        }

        let scanned = tokio::task::spawn_blocking({
            let folders = folders.clone();
            let cancel = Arc::clone(&cancel);
            move || hifind::scan(&folders, &query, limit, &cancel)
        })
        .await;
        {
            self.update(|state| {
                if state
                    .searches
                    .get(&connection)
                    .is_some_and(|(lead, _)| *lead == id)
                {
                    state.searches.remove_mut(&connection);
                }
            });
        }
        match scanned {
            Ok(Ok(scan)) => rpc::success(
                id,
                himark_ahp_ext_types::search::SearchResult {
                    hits: scan
                        .hits
                        .iter()
                        .map(|hit| crate::uris::file_uri(&folders[hit.folder].join(&hit.relative)))
                        .collect(),
                    truncated: scan.truncated,
                },
            ),
            Ok(Err(message)) => rpc::failure(id, INVALID_PARAMS, message),
            Err(error) => rpc::failure(id, INTERNAL, error.to_string()),
        }
    }

    /// `searchLocations` (docs/ahp/ahp-locations.md §3.1): mint a
    /// locations channel, answer it immediately, and stream the
    /// walk's positioned matches into it from the blocking pool —
    /// one `locations/extend` per matched file, a final `done`
    /// action closing the story. The channel's token is the leash;
    /// disposal (the last unsubscribe, a dying connection) flips it.
    fn search_locations(
        self: &Arc<Self>,
        connection: u64,
        id: u64,
        params: Value,
    ) -> JsonRpcMessage {
        const DEFAULT_LIMIT: usize = 1024;
        const LIMIT_CAP: usize = 10_000;
        let params: himark_ahp_ext_types::locations::SearchLocationsParams =
            match serde_json::from_value(params) {
                Ok(params) => params,
                Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
            };
        if params.kind == himark_ahp_ext_types::search::SearchKind::Fuzzy {
            return rpc::failure(id, INVALID_PARAMS, "kind must be text or regex");
        }
        let folders = match self.search_folders(id, &params.channel, params.folders.as_ref()) {
            Ok(folders) => folders,
            Err(refusal) => return refusal,
        };
        let query = hifind::SearchQuery {
            term: params.query,
            kind: params.kind,
            case_sensitive: params.case_sensitive,
            target: himark_ahp_ext_types::search::SearchTarget::Content,
        };
        if let Err(message) = hifind::validate(&query) {
            return rpc::failure(id, INVALID_PARAMS, message);
        }
        let limit = params
            .limit
            .map(|limit| limit as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .min(LIMIT_CAP);

        let channel = self.mint_locations(connection);
        // The leash lives with the producer TASK, beside the state:
        // a watcher flips it when the channel's entry leaves.
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = self.leash_locations(channel.clone(), Arc::clone(&cancel));
        let host = Arc::clone(self);
        let fan_out = channel.clone();
        match self.fsp_engine() {
            Some(engine) => {
                tokio::spawn(async move {
                    let truncated = host
                        .fsp_search_locations(&engine, &folders, &query, limit, &cancel, &fan_out)
                        .await;
                    host.emit_locations(
                        &fan_out,
                        himark_ahp_ext_types::locations::LocationList {
                            locations: Vec::new(),
                            done: true,
                            truncated,
                        },
                    );
                    watcher.abort();
                });
            }
            None => {
                tokio::task::spawn_blocking(move || {
                    let emit = |batch: hifind::FileMatches| {
                        let path = folders[batch.folder].join(&batch.relative);
                        host.emit_locations(&fan_out, locations_of(&path, batch.matches));
                    };
                    let truncated = hifind::scan_locations(&folders, &query, limit, &cancel, &emit)
                        .unwrap_or(true);
                    host.emit_locations(
                        &fan_out,
                        himark_ahp_ext_types::locations::LocationList {
                            locations: Vec::new(),
                            done: true,
                            truncated,
                        },
                    );
                    watcher.abort();
                });
            }
        }
        rpc::success(id, serde_json::json!({ "channel": channel }))
    }

    /// The FSP half of `searchLocations`: stream per-file batches into
    /// the channel, answer whether the story was cut short. `Gone` with
    /// nothing yet emitted falls to the naive walk for this request —
    /// the crash window; with batches already out, honesty wins:
    /// resolve truncated and let the next keystroke re-ask.
    async fn fsp_search_locations(
        self: &Arc<Self>,
        engine: &Arc<crate::fsp::Engine>,
        folders: &[PathBuf],
        query: &hifind::SearchQuery,
        limit: usize,
        cancel: &Arc<std::sync::atomic::AtomicBool>,
        channel: &Uri,
    ) -> bool {
        if query.term.is_empty() || limit == 0 {
            return false;
        }
        let emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink = {
            let host = Arc::clone(self);
            let channel = channel.clone();
            let emitted = Arc::clone(&emitted);
            Arc::new(move |batch: Vec<crate::fsp::FileMatches>| {
                for file in batch {
                    emitted.store(true, std::sync::atomic::Ordering::Relaxed);
                    host.emit_locations(&channel, locations_of(&file.path, file.matches));
                }
            }) as Arc<dyn Fn(Vec<crate::fsp::FileMatches>) + Send + Sync>
        };
        let outcome = engine
            .text_search(
                folders,
                &query.term,
                query.kind == himark_ahp_ext_types::search::SearchKind::Regex,
                query.case_sensitive,
                limit,
                None,
                Arc::clone(cancel),
                sink,
            )
            .await;
        match outcome {
            Ok(truncated) => truncated,
            Err(crate::fsp::FspFailure::Gone)
                if !emitted.load(std::sync::atomic::Ordering::Relaxed) =>
            {
                let host = Arc::clone(self);
                let channel = channel.clone();
                let folders = folders.to_vec();
                let query = query.clone();
                let cancel = Arc::clone(cancel);
                tokio::task::spawn_blocking(move || {
                    let emit = |batch: hifind::FileMatches| {
                        let path = folders[batch.folder].join(&batch.relative);
                        host.emit_locations(&channel, locations_of(&path, batch.matches));
                    };
                    hifind::scan_locations(&folders, &query, limit, &cancel, &emit).unwrap_or(true)
                })
                .await
                .unwrap_or(true)
            }
            Err(_) => true,
        }
    }

    /// `symbolLocations` (docs/ahp/ahp-locations.md §3.2): mint a
    /// locations channel, answer it, and resolve it with the FSP
    /// declaration search's answer — one `locations/extend` carrying
    /// every declaration in score order, then the `done` action. Only
    /// FSP has a symbol vocabulary: no engine, a server without the
    /// capability, or a crash mid-ask resolves `{done, truncated}` —
    /// honesty over a silent empty answer.
    fn symbol_locations(
        self: &Arc<Self>,
        connection: u64,
        id: u64,
        params: Value,
    ) -> JsonRpcMessage {
        const DEFAULT_LIMIT: usize = 128;
        const LIMIT_CAP: usize = 1024;
        let params: himark_ahp_ext_types::locations::SymbolLocationsParams =
            match serde_json::from_value(params) {
                Ok(params) => params,
                Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
            };
        let folders = match self.search_folders(id, &params.channel, params.folders.as_ref()) {
            Ok(folders) => folders,
            Err(refusal) => return refusal,
        };
        let limit = params
            .limit
            .map(|limit| limit as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .min(LIMIT_CAP);
        let query = params.query.trim().to_owned();

        let channel = self.mint_locations(connection);
        let resolved = |truncated: bool| himark_ahp_ext_types::locations::LocationList {
            locations: Vec::new(),
            done: true,
            truncated,
        };
        if query.is_empty() || limit == 0 {
            self.emit_locations(&channel, resolved(false));
            return rpc::success(id, serde_json::json!({ "channel": channel }));
        }
        let Some(engine) = self.fsp_engine() else {
            self.emit_locations(&channel, resolved(true));
            return rpc::success(id, serde_json::json!({ "channel": channel }));
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = self.leash_locations(channel.clone(), Arc::clone(&cancel));
        let host = Arc::clone(self);
        let fan_out = channel.clone();
        tokio::spawn(async move {
            let truncated = match engine.symbol_search(&folders, &query, limit, cancel).await {
                Ok((hits, limit_hit)) => {
                    if !hits.is_empty() {
                        host.emit_locations(&fan_out, symbol_locations_of(hits));
                    }
                    limit_hit
                }
                Err(_) => true,
            };
            host.emit_locations(&fan_out, resolved(truncated));
            watcher.abort();
        });
        rpc::success(id, serde_json::json!({ "channel": channel }))
    }

    fn create_terminal(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let params: CreateTerminalParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
        };
        {
            let state = self.snapshot();
            if state.terminals.contains_key(&params.channel) {
                return rpc::failure(
                    id,
                    INVALID_PARAMS,
                    format!("terminal exists: {}", params.channel),
                );
            }
        }
        let cols = params.cols.unwrap_or(80).clamp(2, 4096) as u16;
        let rows = params.rows.unwrap_or(24).clamp(2, 4096) as u16;
        let cwd = params
            .cwd
            .as_ref()
            .map(local_path)
            .filter(|path| path.is_dir())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        let pty = match crate::pty::spawn(&crate::pty::PtyConfig {
            shell: self.config.shell.clone(),
            cwd,
            cols,
            rows,
        }) {
            Ok(pty) => pty,
            Err(error) => return rpc::failure(id, INTERNAL, format!("pty spawn: {error}")),
        };
        let title = params.name.clone().unwrap_or_else(|| {
            self.config
                .shell
                .rsplit('/')
                .next()
                .unwrap_or("shell")
                .to_owned()
        });
        let seed = TerminalState {
            title,
            cwd: params.cwd.clone(),
            cols: Some(cols as i64),
            rows: Some(rows as i64),
            content: Vec::new(),
            lifecycle: TerminalLifecycleState::Running(TerminalRunningLifecycleState {}),
            claim: params.claim.clone(),
            supports_command_detection: Some(false),
            is_pty: Some(true),
        };
        let channel = params.channel.clone();
        self.update(|state| {
            state.terminals.insert_mut(
                channel.clone(),
                TerminalEntry {
                    state: seed,
                    pty: Some(PtyHalves {
                        writer: Arc::clone(&pty.writer),
                        controller: Arc::clone(&pty.controller),
                        child: Arc::clone(&pty.child),
                    }),
                },
            );
        });

        let host = Arc::downgrade(self);
        let mut reader = pty.reader;
        let child = Arc::clone(&pty.child);
        let pump_channel = channel.clone();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut tail = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                    Ok(read) => {
                        let text = crate::pty::take_valid_utf8(&mut tail, &buf[..read]);
                        let Some(host) = host.upgrade() else { return };
                        if !text.is_empty() {
                            host.apply(
                                &pump_channel,
                                StateAction::TerminalData(TerminalDataAction { data: text }),
                            );
                        }
                    }
                }
            }
            let code = child
                .lock()
                .ok()
                .and_then(|mut child| child.wait().ok())
                .and_then(|status| status.code());
            let Some(host) = host.upgrade() else { return };
            host.terminal_exited(&pump_channel, code.map(|code| code as i64));
        });
        self.terminals_changed();
        rpc::success(id, Value::Null)
    }

    fn terminal_exited(&self, channel: &Uri, code: Option<i64>) {
        {
            let state = self.snapshot();
            if !state.terminals.contains_key(channel) {
                return;
            }
        }
        self.apply(
            channel,
            StateAction::TerminalExited(TerminalExitedAction { exit_code: code }),
        );
        self.update(|state| {
            if let Some(entry) = state.terminals.get(channel) {
                let mut entry = entry.clone();
                entry.pty = None;
                state.terminals.insert_mut(channel.clone(), entry);
            }
        });
        self.terminals_changed();
    }

    fn dispose_terminal(&self, id: u64, params: Value) -> JsonRpcMessage {
        let params: DisposeTerminalParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
        };
        let removed = self.update(|state| {
            state.subscribers.remove_mut(&params.channel);
            let removed = state.terminals.get(&params.channel).cloned();
            state.terminals.remove_mut(&params.channel);
            removed
        });
        let Some(entry) = removed else {
            return rpc::failure(
                id,
                NO_SUCH_CHANNEL,
                format!("no terminal {}", params.channel),
            );
        };
        if let Some(pty) = entry.pty {
            if let Ok(mut child) = pty.child.lock() {
                let _ = child.kill();
            }
        }
        self.terminals_changed();
        rpc::success(id, Value::Null)
    }

    fn terminals_changed(&self) {
        let terminals: Vec<TerminalInfo> = {
            let state = self.snapshot();
            state
                .terminals
                .iter()
                .map(|(uri, entry)| TerminalInfo {
                    resource: uri.clone(),
                    title: entry.state.title.clone(),
                    claim: entry.state.claim.clone(),
                    lifecycle: entry.state.lifecycle.clone(),
                })
                .collect()
        };
        self.apply(
            &ROOT.to_owned(),
            StateAction::RootTerminalsChanged(RootTerminalsChangedAction { terminals }),
        );
    }

    fn terminal_write(&self, channel: &Uri, data: String) {
        let writer = {
            let state = self.snapshot();
            let Some(entry) = state.terminals.get(channel) else {
                return;
            };
            if matches!(entry.state.lifecycle, TerminalLifecycleState::Exited(_)) {
                return;
            }
            entry.pty.as_ref().map(|pty| Arc::clone(&pty.writer))
        };
        let Some(writer) = writer else { return };
        let _ = tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let _ = (&*writer).write_all(data.as_bytes());
        });
    }

    fn terminal_winsize(&self, channel: &Uri, cols: u16, rows: u16) {
        let controller = {
            let state = self.snapshot();
            state
                .terminals
                .get(channel)
                .and_then(|entry| entry.pty.as_ref().map(|pty| Arc::clone(&pty.controller)))
        };
        if let Some(controller) = controller {
            crate::pty::resize(&controller, cols, rows);
        }
    }

    fn ensure_changeset(self: &Arc<Self>, channel: &Uri) {
        if let Some((folder, _)) = crate::changes::channel_commit(channel) {
            let known = {
                let state = self.snapshot();
                state.changesets.contains_key(channel)
            };
            if !known {
                self.update(|state| {
                    state.changesets.insert_mut(
                        channel.clone(),
                        ChangesetEntry {
                            state: ChangesetState {
                                status: ChangesetStatus::Computing,
                                error: None,
                                files: Vec::new(),
                                operations: None,
                            },
                            folder,
                            computations: 0,
                            _watches: Vec::new(),
                        },
                    );
                });
            }
            return;
        }
        let Some(folder) = crate::changes::channel_folder(channel) else {
            return;
        };
        let known = {
            let state = self.snapshot();
            state.changesets.contains_key(channel)
        };
        if !known {
            let watch = higit::toplevel(&folder)
                .and_then(|top| higit::signal(&top))
                .and_then(|signal| {
                    let host = Arc::downgrade(self);
                    let recompute = channel.clone();
                    crate::watch::watch(&signal, crate::watch::Scope::Entry, move |_| {
                        let Some(host) = host.upgrade() else { return };
                        host.recompute_changes(&recompute);
                    })
                    .ok()
                });
            let tree = {
                let host = Arc::downgrade(self);
                let recompute = channel.clone();
                let folder = folder.clone();
                crate::watch::watch_tree(&folder.clone(), move |burst| {
                    let Some(host) = host.upgrade() else { return };
                    host.working_copy_touched(&recompute, &folder, burst);
                })
                .ok()
            };
            let watches: Vec<Arc<crate::watch::Watch>> =
                watch.into_iter().chain(tree).map(Arc::new).collect();
            self.update(|state| {
                state.changesets.insert_mut(
                    channel.clone(),
                    ChangesetEntry {
                        state: ChangesetState {
                            status: ChangesetStatus::Computing,
                            error: None,
                            files: Vec::new(),
                            operations: None,
                        },
                        folder,
                        computations: 0,
                        _watches: watches,
                    },
                );
            });
        }
    }

    /// Files under the folder of a working copy changed on disk,
    /// whoever wrote them: its change set is computed again, here,
    /// so that the next burst waits for this one. Git's own files
    /// and files that git ignores change nothing.
    fn working_copy_touched(
        self: &Arc<Self>,
        channel: &Uri,
        folder: &Path,
        burst: crate::watch::Burst,
    ) {
        if let crate::watch::Burst::Paths(paths) = burst {
            let paths: Vec<PathBuf> = paths
                .into_iter()
                .filter(|path| !path.components().any(|part| part.as_os_str() == ".git"))
                .collect();
            if paths.is_empty() || higit::all_ignored(folder, &paths) {
                return;
            }
        }
        // Computed before anything is announced: a burst that leaves
        // the change set as it is (a build, mostly) stays silent.
        let computed = crate::changes::compute(folder);
        let same = {
            let state = self.snapshot();
            match (state.changesets.get(channel), &computed) {
                (Some(entry), crate::changes::Computed::Files(files)) => {
                    entry.state.status == ChangesetStatus::Ready
                        && serde_json::to_value(&entry.state.files).ok()
                            == serde_json::to_value(files).ok()
                }
                _ => false,
            }
        };
        if !same && self.begin_changes(channel).is_some() {
            self.publish_changes(channel, computed);
        }
    }

    fn open_document(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let params = match serde_json::from_value::<
            himark_ahp_ext_types::documents::OpenDocumentParams,
        >(params)
        {
            Ok(params) => params,
            Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
        };
        if params.uri.is_some() && params.text.is_some() {
            return rpc::failure(id, INVALID_PARAMS, "uri and text are mutually exclusive");
        }

        let text = match &params.uri {
            Some(uri) => {
                let Some(path) = crate::uris::file_path(uri) else {
                    return rpc::failure(id, INVALID_PARAMS, format!("unservable uri {uri}"));
                };
                match std::fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) => {
                        return rpc::failure(id, INVALID_PARAMS, format!("{uri}: {error}"))
                    }
                }
            }
            None => params.text.clone().unwrap_or_default(),
        };
        // The channel of the request is the root. A session channel
        // is accepted and means the same: a document belongs to the
        // host (docs/ahp/host-and-session.md).
        let opened = self.update(|state| {
            if let Some(uri) = &params.uri {
                if let Some(channel) = state.mirrors.get(uri) {
                    let version = state.documents[channel].document.version();
                    return Some((channel.clone(), version, None));
                }
            }
            let seq = state.document_seq + 1;
            let channel = format!("{}{}", crate::documents::CHANNEL_PREFIX, seq);
            let document = crate::documents::Document::open(&text, crate::documents::mint(seq));
            let version = document.version();
            state.documents.insert_mut(
                channel.clone(),
                DocumentEntry {
                    document,
                    uri: params.uri.clone(),
                    disk_text: params.uri.as_ref().map(|_| text.clone()),
                },
            );
            let feed = params.uri.clone();
            if let Some(uri) = &params.uri {
                state.mirrors.insert_mut(uri.clone(), channel.clone());
            }
            state.document_seq = seq;
            announce_documents(state);
            Some((channel, version, feed))
        });
        let Some((channel, version, feed)) = opened else {
            return rpc::failure(id, INTERNAL, "the host state is gone");
        };

        if let Some(uri) = feed {
            self.follow_document(&uri);
            // The host owns disk reloads for this mirror from here on.
            self.watch_mirror(channel.clone(), uri);
        }
        rpc::success(
            id,
            himark_ahp_ext_types::documents::OpenDocumentResult {
                document: channel,
                version,
            },
        )
    }

    /// Arm the file watcher behind a freshly minted mirror: the file
    /// is the agent's; when it changes, the HOST reconciles the
    /// mirror and broadcasts its own edit
    /// (docs: agents edit files; clients edit documents).
    fn watch_mirror(self: &Arc<Self>, channel: Uri, uri: Uri) {
        let Some(path) = crate::uris::file_path(&uri) else {
            return;
        };
        let host = Arc::downgrade(self);
        let target = channel.clone();
        let watcher = crate::watch::watch(&path, crate::watch::Scope::OpenFile, move |_| {
            let Some(host) = host.upgrade() else { return };
            host.reload_mirror(&target);
        });
        let Ok(watcher) = watcher else {
            return;
        };
        self.update(|state| {
            state.mirror_watches.insert_mut(
                channel.clone(),
                WatchEntry {
                    _watcher: Arc::new(watcher),
                    root: uri.clone(),
                },
            );
        });
    }

    /// The file under a mirror changed: reconcile and BROADCAST. The
    /// mirror is the source of truth; the disk text last reconciled
    /// is the three-way base when clients hold unflushed edits; the
    /// result goes out as the host's own edit, exactly like a
    /// client's would.
    fn reload_mirror(self: &Arc<Self>, channel: &Uri) {
        let path = {
            let state = self.snapshot();
            let Some(entry) = state.mirror_watches.get(channel) else {
                return;
            };
            let Some(path) = crate::uris::file_path(&entry.root) else {
                return;
            };
            path
        };
        let Ok(fetched) = std::fs::read_to_string(&path) else {
            return;
        };
        if std::env::var_os("HIHOST_TRACE").is_some() {
            eprintln!(
                "[hihost] reload_mirror {channel}: fetched {} bytes",
                fetched.len()
            );
        }
        let feed = self.update(|state| {
            let mut entry = state.documents.get(channel)?.clone();
            let mut document = entry.document.clone();
            let mut disk = entry.disk_text.clone();
            let mut seq = state.document_seq;
            let action = document.reload(&mut disk, fetched.clone(), || {
                seq += 1;
                crate::documents::mint(seq)
            });
            state.document_seq = seq;
            entry.disk_text = disk;
            let Some(action) = action else {
                state.documents.insert_mut(channel.clone(), entry);
                return None;
            };
            entry.document = document;
            state.documents.insert_mut(channel.clone(), entry);

            state.server_seq += 1;
            let mut value = serde_json::to_value(&action).expect("a wire action");
            value["type"] =
                Value::String(himark_ahp_ext_types::documents::DOCUMENT_APPLIED.to_owned());
            let envelope = ahp_types::actions::ActionEnvelope {
                channel: channel.clone(),
                action: StateAction::Unknown(value),
                server_seq: state.server_seq as u64,
                origin: None,
                rejection_reason: None,
            };
            let line = rpc::line(&rpc::notification("action", &envelope));
            if let Some(subscribers) = state.subscribers.get(channel) {
                for (_, outbox) in subscribers.iter() {
                    let _ = outbox.send(line.clone());
                }
            }
            state.replay.enqueue_mut(envelope);
            if state.replay.len() > REPLAY_DEPTH {
                state.replay.dequeue_mut();
            }
            Some(())
        });
        let _ = feed;
    }

    /// The documents channel: the subscriber gets the value now and
    /// every later one (docs/ahp/ahp-documents.md §8).
    fn subscribe_documents(&self, connection: u64, outbox: &Outbox, id: u64) -> JsonRpcMessage {
        let channel = himark_ahp_ext_types::documents::DOCUMENTS_CHANNEL.to_owned();
        let snapshot = self.update(|state| {
            let snapshot = serde_json::json!({
                "resource": channel,
                "state": documents_value(state),
                "fromSeq": state.server_seq,
            });
            subscribe_outbox(state, &channel, connection, outbox);
            snapshot
        });
        rpc::success(id, serde_json::json!({ "snapshot": snapshot }))
    }

    fn subscribe_document(
        &self,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        channel: &Uri,
    ) -> JsonRpcMessage {
        match self.document_snapshot(connection, outbox, channel) {
            Some(snapshot) => rpc::success(id, serde_json::json!({ "snapshot": snapshot })),
            None => rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}")),
        }
    }

    /// Subscribe the connection to a document and answer its state.
    fn document_snapshot(&self, connection: u64, outbox: &Outbox, channel: &Uri) -> Option<Value> {
        self.update(|state| {
            let entry = state.documents.get(channel)?;
            let snapshot = serde_json::json!({
                "resource": channel,
                "state": entry.document.snapshot(entry.uri.as_deref()),
                "fromSeq": state.server_seq,
            });
            subscribe_outbox(state, channel, connection, outbox);
            Some(snapshot)
        })
    }

    /// documents@1 storeDocument: dump a mirrored document to a
    /// resource. A client saves THROUGH the host so the write lands
    /// ordered behind its committed edits; `disk_texts` moves with
    /// the write so the mirror watcher does not read the host's own
    /// write back as a foreign edit.
    fn store_document(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let params = match serde_json::from_value::<
            himark_ahp_ext_types::documents::StoreDocumentParams,
        >(params)
        {
            Ok(params) => params,
            Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
        };
        let Some(path) = crate::uris::file_path(&params.uri) else {
            return rpc::failure(id, INVALID_PARAMS, format!("unservable uri {}", params.uri));
        };
        let found = {
            let state = self.snapshot();
            state.documents.get(&params.channel).map(|entry| {
                (
                    himark_ahp_ext_types::text::materialize(entry.document.text()),
                    entry.document.version(),
                )
            })
        };
        let Some((text, version)) = found else {
            return rpc::failure(
                id,
                NO_SUCH_CHANNEL,
                format!("no channel {}", params.channel),
            );
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = crate::uris::atomic_write(&path, text.as_bytes()) {
            return rpc::failure(id, INTERNAL, format!("{}: {error}", path.display()));
        }
        let dirs = self.update(|state| {
            if state.mirrors.get(&params.uri) != Some(&params.channel) {
                return None;
            }
            let mut entry = state.documents.get(&params.channel)?.clone();
            entry.disk_text = Some(text.clone());
            state.documents.insert_mut(params.channel.clone(), entry);
            // A store is no action of the channel: the followers of
            // the document are told here.
            tell_followers(
                state,
                &params.channel,
                crate::documents::stored_line(&params.channel),
            );
            Some(())
        });
        let _ = dirs;
        self.changes_touched(&path);
        rpc::success(
            id,
            himark_ahp_ext_types::documents::StoreDocumentResult { version },
        )
    }

    fn document_dispatch(&self, channel: &Uri, value: Value) {
        if value["type"] != himark_ahp_ext_types::documents::DOCUMENT_APPLIED {
            return;
        }
        let Ok(action) = serde_json::from_value::<himark_ahp_ext_types::documents::DocumentApplied>(
            value.clone(),
        ) else {
            return;
        };
        let origin = answer_for(channel);
        let feed = self.update(|state| {
            let mut entry = state.documents.get(channel)?.clone();
            let mut document = entry.document.clone();
            if !document.dispatch(&action) {
                return None;
            }
            entry.document = document;
            state.documents.insert_mut(channel.clone(), entry);

            state.server_seq += 1;
            let envelope = ahp_types::actions::ActionEnvelope {
                channel: channel.clone(),
                action: StateAction::Unknown(value),
                server_seq: state.server_seq as u64,
                origin: origin.clone(),
                rejection_reason: None,
            };
            let line = rpc::line(&rpc::notification("action", &envelope));
            if let Some(subscribers) = state.subscribers.get(channel) {
                for (_, outbox) in subscribers.iter() {
                    let _ = outbox.send(line.clone());
                }
            }
            state.replay.enqueue_mut(envelope);
            if state.replay.len() > REPLAY_DEPTH {
                state.replay.dequeue_mut();
            }
            Some(())
        });
        let _ = feed;
    }

    async fn handle_lsp(
        self: &Arc<Self>,
        connection: u64,
        id: u64,
        method: &str,
        params: Value,
    ) -> JsonRpcMessage {
        let bare = &method["lsp/".len()..];
        if bare == "capabilities" {
            return self.lsp_capabilities(id, params);
        }
        if bare == "diagnostics" {
            return self.lsp_diagnostics_channel(id, params);
        }
        if bare == "reload" {
            return self.lsp_reload(id, params);
        }
        if bare == "locations" {
            return self.lsp_locations_channel(connection, id, params);
        }
        if LSP_EXCLUDED.contains(&bare) {
            return rpc::failure(
                id,
                LSP_METHOD_NOT_ALLOWED,
                format!("{bare} is the server's own"),
            );
        }
        let channel = params["channel"].as_str().unwrap_or_default().to_owned();
        let Some(forwarded) = params.get("params").cloned() else {
            return rpc::failure(id, INVALID_PARAMS, "no params in the envelope");
        };
        let Some(dirs) = self.session_dirs(&channel) else {
            return rpc::failure(id, INVALID_PARAMS, format!("no session {channel}"));
        };

        // The call says which language server it is for: by the
        // document it names, or, for a call about a whole workspace,
        // by the session whose channel the envelope names. The host
        // does not guess a workspace.
        let target = forwarded
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                self.working_directories_of(&channel)?
                    .first()
                    .map(|dir| format!("{dir}/_"))
            });
        let Some(target) = target else {
            return rpc::failure(
                id,
                INVALID_PARAMS,
                "the call names no document and its channel names no session",
            );
        };
        let server = match self.lsp_resolve(&dirs, &target).await {
            Ok(server) => server,
            Err(reason) => return rpc::failure(id, LSP_NO_LANGUAGE_SERVER, reason),
        };

        if !server.ready().await {
            return rpc::failure(
                id,
                LSP_NO_LANGUAGE_SERVER,
                format!("the language server for {} died", server.key.root.display()),
            );
        }
        let document = forwarded
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // The request follows the edits that came before it.
        let _ = server.follower.caught_up().await;
        let (ls_id, answer) = server.request(bare, server.outgoing(forwarded));
        self.lsp_inflight
            .lock()
            .expect("lsp inflight")
            .insert((connection, id), (Arc::clone(&server), ls_id));

        if self
            .lsp_cancelled
            .lock()
            .expect("lsp cancelled")
            .remove(&(connection, id))
        {
            server.forward_notification("$/cancelRequest", serde_json::json!({ "id": ls_id }));
        }
        let response = answer.await;
        self.lsp_inflight
            .lock()
            .expect("lsp inflight")
            .remove(&(connection, id));
        self.lsp_cancelled
            .lock()
            .expect("lsp cancelled")
            .remove(&(connection, id));

        if let Some(error) = response.get("error") {
            return rpc::failure(
                id,
                error["code"].as_i64().unwrap_or(-32603) as i32,
                error["message"].as_str().unwrap_or("language server error"),
            );
        }
        match response.get("result") {
            Some(result) => rpc::success(
                id,
                server.incoming(bare, document.as_deref(), result.clone()),
            ),
            None => rpc::failure(id, LSP_NO_LANGUAGE_SERVER, "the language server died"),
        }
    }

    /// `lsp/locations` (docs/ahp/ahp-locations.md §3.3): the
    /// location-answering LSP asks, streamed over a locations
    /// channel. Routing mirrors `handle_lsp`; everything after the
    /// mint runs detached, leashed by the channel's token — a flip
    /// maps to `$/cancelRequest` toward the language server.
    fn lsp_locations_channel(
        self: &Arc<Self>,
        connection: u64,
        id: u64,
        params: Value,
    ) -> JsonRpcMessage {
        const METHODS: &[&str] = &["textDocument/references", "textDocument/implementation"];
        let params: himark_ahp_ext_types::locations::LspLocationsParams =
            match serde_json::from_value(params) {
                Ok(params) => params,
                Err(error) => return rpc::failure(id, INVALID_PARAMS, error.to_string()),
            };
        if !METHODS.contains(&params.method.as_str()) {
            return rpc::failure(
                id,
                INVALID_PARAMS,
                format!("{} is not a locations method", params.method),
            );
        }
        let Some(dirs) = self.session_dirs(&params.channel) else {
            return rpc::failure(id, INVALID_PARAMS, format!("no session {}", params.channel));
        };
        let forwarded = params.params;
        // Both location methods are about a document: the call names
        // it, and the document says which language server serves it.
        let Some(target) = forwarded
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return rpc::failure(id, INVALID_PARAMS, "the call names no document");
        };
        // A definite refusal answers here; a server that the Code
        // Engine Host still prepares resolves inside the task.
        let server = match self.lsp_route(&dirs, &target) {
            LspRoute::None(reason) => {
                return rpc::failure(id, LSP_NO_LANGUAGE_SERVER, reason);
            }
            LspRoute::Pending(_) => None,
            route @ LspRoute::Server { .. } => match self.lsp_server(&route) {
                Some(server) => Some(server),
                None => {
                    return rpc::failure(
                        id,
                        LSP_NO_LANGUAGE_SERVER,
                        format!("the language server for {target} is dead"),
                    );
                }
            },
        };
        let channel = self.mint_locations(connection);
        let host = Arc::clone(self);
        let fan_out = channel.clone();
        let method = params.method;
        tokio::spawn(async move {
            let resolved = |truncated: bool| himark_ahp_ext_types::locations::LocationList {
                locations: Vec::new(),
                done: true,
                truncated,
            };
            let server = match server {
                Some(server) => Some(server),
                None => host.lsp_resolve(&dirs, &target).await.ok(),
            };
            let Some(server) = server else {
                host.emit_locations(&fan_out, resolved(true));
                return;
            };
            if !server.ready().await {
                host.emit_locations(&fan_out, resolved(true));
                return;
            }
            let document = forwarded
                .pointer("/textDocument/uri")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let _ = server.follower.caught_up().await;
            let (ls_id, answer) = server.request(&method, server.outgoing(forwarded));
            // The leash derives from the channel entry's presence —
            // disposal maps to $/cancelRequest, no cell anywhere.
            let leash = tokio::spawn({
                let server = Arc::clone(&server);
                let host = Arc::clone(&host);
                let channel = fan_out.clone();
                async move {
                    while host.locations_live(&channel) {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                    server.forward_notification(
                        "$/cancelRequest",
                        serde_json::json!({ "id": ls_id }),
                    );
                }
            });
            let response = answer.await;
            leash.abort();
            if response.get("error").is_some() {
                host.emit_locations(&fan_out, resolved(true));
                return;
            }
            // A null result is an empty result: the loop below emits
            // nothing and the story resolves complete.
            let result = server.incoming(
                &method,
                document.as_deref(),
                response.get("result").cloned().unwrap_or(Value::Null),
            );
            for (uri, targets) in lsp_location_groups(&result) {
                let text = host.mirrored_text(&uri).or_else(|| stored_text(&uri));
                let locations = contextualize(&uri, targets, text.as_deref());
                host.emit_locations(
                    &fan_out,
                    himark_ahp_ext_types::locations::LocationList {
                        locations,
                        done: false,
                        truncated: false,
                    },
                );
            }
            host.emit_locations(&fan_out, resolved(false));
        });
        rpc::success(id, serde_json::json!({ "channel": channel }))
    }

    /// The text truth for a resource (docs/ahp/ahp-lsp.md §3): the
    /// synchronized document channel when a session mirrors it —
    /// unflushed edits observed — else nothing, and the caller falls
    /// back to the stored file.
    fn mirrored_text(&self, uri: &str) -> Option<String> {
        let state = self.snapshot();
        let entry = state.documents.get(state.mirrors.get(uri)?)?;
        Some(himark_ahp_ext_types::text::materialize(
            entry.document.text(),
        ))
    }

    fn lsp_capabilities(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let channel = params["channel"].as_str().unwrap_or_default().to_owned();
        let uri = params["uri"].as_str().unwrap_or_default().to_owned();
        let Some(dirs) = self.session_dirs(&channel) else {
            return rpc::failure(id, INVALID_PARAMS, format!("no session {channel}"));
        };
        let route = self.lsp_route(&dirs, &uri);
        if let LspRoute::Pending(path) = &route {
            self.ceh_load(path.clone());
        }
        let answer = self
            .lsp_server(&route)
            .and_then(|server| server.capabilities());
        match answer {
            Some(capabilities) => {
                rpc::success(id, serde_json::json!({ "capabilities": capabilities }))
            }
            None => rpc::success(id, Value::Null),
        }
    }

    /// `lsp/reload` (docs/ahp/ahp-lsp.md §5.1): stop the language
    /// servers of the session and ask for its configuration again.
    /// The answer does not wait for the new servers: the load runs in
    /// the background and ends with a replay of the open documents.
    fn lsp_reload(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        // The channel names the session whose workspace is reloaded.
        // The language servers serve every session, and the host
        // does not guess a workspace: the root is refused.
        let channel = params["channel"].as_str().unwrap_or_default().to_owned();
        let named: Option<Vec<PathBuf>> = self.working_directories_of(&channel).map(|dirs| {
            dirs.iter()
                .filter_map(|dir| crate::uris::file_path(dir))
                .collect()
        });
        match named {
            None => rpc::failure(id, INVALID_PARAMS, format!("no session {channel}")),
            Some(directories) => {
                if let Some(sets) = &self.ceh {
                    sets.forget(&directories);
                }
                let stopped = self.lsp.restart(|key| {
                    directories.iter().any(|directory| {
                        key.root.starts_with(directory) || directory.starts_with(&key.root)
                    })
                });
                eprintln!(
                    "[lsp] reload of {channel}: {} language servers stopped",
                    stopped.len()
                );
                // A session with no open document has nothing to
                // replay: ask for its directories here.
                for directory in &directories {
                    self.ceh_load(directory.join("_"));
                }
                self.follow_open_documents();
                let stopped: Vec<Value> = stopped
                    .iter()
                    .map(|key| {
                        serde_json::json!({
                            "root": key.root.display().to_string(),
                            "serverId": key.server_id,
                        })
                    })
                    .collect();
                rpc::success(id, serde_json::json!({ "stopped": stopped }))
            }
        }
    }

    fn lsp_diagnostics_channel(&self, id: u64, params: Value) -> JsonRpcMessage {
        // The host has one diagnostics channel. The channel of the
        // request is the root; a session channel means the same
        // (docs/ahp/host-and-session.md).
        let _ = params;
        let minted = self.update(|state| Some(diagnostics_channel(state)));
        match minted {
            Some(channel) => rpc::success(id, serde_json::json!({ "channel": channel })),
            None => rpc::failure(id, INTERNAL, "the host state is gone"),
        }
    }

    fn subscribe_diagnostics(
        &self,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        channel: &Uri,
    ) -> JsonRpcMessage {
        let snapshot = self.update(|state| {
            let entry = state.lsp_diagnostics.get(channel)?;
            let mut items = serde_json::Map::new();
            for (uri, (version, diagnostics)) in entry.items.iter() {
                let mut published = serde_json::json!({ "diagnostics": diagnostics });
                if let Some(version) = version {
                    published["version"] = Value::String(version.clone());
                }
                items.insert(uri.clone(), published);
            }
            let snapshot = serde_json::json!({
                "resource": channel,
                "state": { "items": items },
                "fromSeq": state.server_seq,
            });
            subscribe_outbox(state, channel, connection, outbox);
            Some(snapshot)
        });
        match snapshot {
            Some(snapshot) => rpc::success(id, serde_json::json!({ "snapshot": snapshot })),
            None => rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}")),
        }
    }

    /// Mint a fresh per-request locations channel
    /// (docs/ahp/ahp-locations.md §2.3). The caller has already
    /// validated the session. Disposal is the entry's REMOVAL; a
    /// producer leashes itself to the entry's presence.
    fn mint_locations(&self, connection: u64) -> Uri {
        let channel = format!("{LOCATIONS_PREFIX}{}", crate::uuid_v4());
        self.update(|state| {
            state.locations.insert_mut(
                channel.clone(),
                LocationsEntry {
                    connection,
                    locations: rpds::VectorSync::new_sync(),
                    done: false,
                    truncated: false,
                },
            );
        });
        channel
    }

    /// A locations channel lives exactly as long as its entry.
    fn locations_live(&self, channel: &Uri) -> bool {
        self.snapshot().locations.contains_key(channel)
    }

    /// A producer's leash, run beside the state: flip `leash` when
    /// the channel's entry leaves. The producer aborts the watcher
    /// when it finishes first.
    fn leash_locations(
        self: &Arc<Self>,
        channel: Uri,
        leash: Arc<std::sync::atomic::AtomicBool>,
    ) -> tokio::task::JoinHandle<()> {
        let host = Arc::clone(self);
        tokio::spawn(async move {
            while host.locations_live(&channel) {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            leash.store(true, std::sync::atomic::Ordering::Relaxed);
        })
    }

    /// Fold a batch into a locations channel and fan it out as one
    /// `locations/extend` action. A disposed channel (the audience
    /// left; the producer outran its cancellation check) drops the
    /// batch silently.
    fn emit_locations(&self, channel: &Uri, batch: himark_ahp_ext_types::locations::LocationList) {
        self.update(|state| {
            let Some(entry) = state.locations.get(channel) else {
                return;
            };
            // The entry clone is O(1): persistent vector, scalar
            // flags; the batch's locations graft in one by one.
            let mut entry = entry.clone();
            for location in &batch.locations {
                entry.locations.push_back_mut(location.clone());
            }
            entry.done |= batch.done;
            entry.truncated |= batch.truncated;
            state.locations.insert_mut(channel.clone(), entry);

            let action = himark_ahp_ext_types::locations::action_value(
                himark_ahp_ext_types::locations::LOCATIONS_EXTEND,
                &batch,
            );
            state.server_seq += 1;
            let envelope = ahp_types::actions::ActionEnvelope {
                channel: channel.clone(),
                action: StateAction::Unknown(action),
                server_seq: state.server_seq as u64,
                origin: None,
                rejection_reason: None,
            };
            let line = rpc::line(&rpc::notification("action", &envelope));
            if let Some(subscribers) = state.subscribers.get(channel) {
                for (_, outbox) in subscribers.iter() {
                    let _ = outbox.send(line.clone());
                }
            }
            state.replay.enqueue_mut(envelope);
            if state.replay.len() > REPLAY_DEPTH {
                state.replay.dequeue_mut();
            }
        });
    }

    fn subscribe_locations(
        &self,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        channel: &Uri,
    ) -> JsonRpcMessage {
        let snapshot = self.update(|state| {
            let entry = state.locations.get(channel)?;
            let materialized = himark_ahp_ext_types::locations::LocationList {
                locations: entry.locations.iter().cloned().collect(),
                done: entry.done,
                truncated: entry.truncated,
            };
            let snapshot = serde_json::json!({
                "resource": channel,
                "state": materialized,
                "fromSeq": state.server_seq,
            });
            subscribe_outbox(state, channel, connection, outbox);
            Some(snapshot)
        });
        match snapshot {
            Some(snapshot) => rpc::success(id, serde_json::json!({ "snapshot": snapshot })),
            None => rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}")),
        }
    }

    fn lsp_cancel(&self, connection: u64, params: &Value) {
        let Some(id) = params["id"].as_u64() else {
            return;
        };
        let inflight = self.lsp_inflight.lock().expect("lsp inflight");
        match inflight.get(&(connection, id)) {
            Some((server, ls_id)) => {
                server.forward_notification("$/cancelRequest", serde_json::json!({ "id": ls_id }))
            }

            None => {
                self.lsp_cancelled
                    .lock()
                    .expect("lsp cancelled")
                    .insert((connection, id));
            }
        }
    }

    /// The working directories of the session that `channel` names:
    /// the workspace of a call that is about no document.
    fn working_directories_of(&self, channel: &str) -> Option<Vec<String>> {
        let state = self.snapshot();
        let entry = state.sessions.get(channel)?;
        Some(entry.state.working_directories.clone().unwrap_or_default())
    }

    /// The directories that the language services of a request are
    /// looked for in: the working directories of every session. The
    /// channel of the request is the root; a session channel is
    /// accepted and means the same (docs/ahp/host-and-session.md).
    fn session_dirs(&self, _channel: &str) -> Option<Vec<String>> {
        Some(working_directories(&self.snapshot()))
    }

    /// Where the language services of `uri` come from. Never blocks
    /// and never asks the Code Engine Host: the document feed calls
    /// it. The Code Engine Host decides for a path that a `.idecli`
    /// governs; the built-in table decides for every other path
    /// (docs/code-engine.md §3, §6).
    fn lsp_route(&self, dirs: &[String], uri: &str) -> LspRoute {
        let path = crate::uris::file_path(uri);
        let root = path.as_ref().and_then(|path| {
            dirs.iter()
                .filter_map(|dir| crate::uris::file_path(dir))
                .filter(|dir| path.starts_with(dir))
                .max_by_key(|dir| dir.as_os_str().len())
        });
        match (path, root) {
            (Some(path), Some(root)) => {
                let held = self
                    .ceh
                    .as_ref()
                    .map_or(crate::ceh::Lookup::NotConfigured, |sets| sets.lookup(&path));
                match held {
                    crate::ceh::Lookup::Server(routed) if routed.entry.launch.kind != "stdio" => {
                        LspRoute::None(format!(
                            "{} speaks {}; the host launches stdio servers only",
                            routed.entry.server_id, routed.entry.launch.kind
                        ))
                    }
                    crate::ceh::Lookup::Server(routed) => LspRoute::Server {
                        key: crate::lsp::ServerKey {
                            root: routed.root,
                            server_id: routed.entry.server_id.clone(),
                        },
                        entry: Some(routed.entry),
                        command: String::new(),
                        language: routed.language,
                    },
                    crate::ceh::Lookup::Unavailable(reason)
                    | crate::ceh::Lookup::Refused(reason) => LspRoute::None(reason),
                    crate::ceh::Lookup::NotCovered => LspRoute::None(format!(
                        "no language server of the project configuration serves {uri}"
                    )),
                    crate::ceh::Lookup::Unknown => LspRoute::Pending(path),
                    crate::ceh::Lookup::NotConfigured => path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .map(str::to_lowercase)
                        .and_then(|extension| {
                            self.config
                                .language_servers
                                .iter()
                                .find(|row| row.extensions.contains(&extension))
                        })
                        .map_or_else(
                            || LspRoute::None(format!("no language server serves {uri}")),
                            |row| LspRoute::Server {
                                key: crate::lsp::ServerKey {
                                    root,
                                    server_id: "builtin".to_owned(),
                                },
                                entry: None,
                                command: row.command.clone(),
                                language: String::new(),
                            },
                        ),
                }
            }
            _ => LspRoute::None(format!("no language server serves {uri}")),
        }
    }

    /// The running server of a route, started when none runs. A fresh
    /// server subscribes to the open documents that are its to serve.
    fn lsp_server(self: &Arc<Self>, route: &LspRoute) -> Option<Arc<crate::lsp::Server>> {
        let LspRoute::Server {
            key,
            entry,
            command,
            ..
        } = route
        else {
            return None;
        };
        let launch = || match entry {
            None => crate::lsp::Launch::builtin(command, &key.root),
            Some(entry) => crate::lsp::Launch {
                executable: entry.launch.executable.clone(),
                args: entry.launch.args.clone(),
                env: Some(entry.launch.env.clone()),
                cwd: PathBuf::from(&entry.launch.cwd),
                initialize: Some(entry.initialize.clone()),
                revision: entry.revision.clone(),
                report: entry.report_target(),
                license_codes: entry.license_codes(),
                log: Some(self.config.data_dir.join("logs/lsp").join(&entry.server_id)),
            },
        };
        let (server, fresh) = self.lsp.ensure(key, launch)?;
        if fresh {
            self.follow_open_documents();
        }
        Some(server)
    }

    /// The server of a forwarded call. A path that the Code Engine
    /// Host has not answered for waits for the open, briefly: an
    /// install takes minutes, and the caller asks again.
    async fn lsp_resolve(
        self: &Arc<Self>,
        dirs: &[String],
        target: &str,
    ) -> Result<Arc<crate::lsp::Server>, String> {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
        let started = std::time::Instant::now();
        let mut route = self.lsp_route(dirs, target);
        while let LspRoute::Pending(path) = &route {
            if started.elapsed() > PATIENCE {
                return Err(format!(
                    "the Code Engine Host prepares the language servers of {}",
                    path.display()
                ));
            }
            self.ceh_load(path.clone());
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            route = self.lsp_route(dirs, target);
        }
        self.ceh_revalidate(target);
        match route {
            LspRoute::None(reason) => Err(reason),
            route => self.lsp_server(&route).ok_or_else(|| {
                format!("the language server for {target} does not start; see the host log")
            }),
        }
    }

    /// Ask the Code Engine Host about a path in the background, once
    /// per directory at a time. The servers that the answer drops
    /// stop, and the open documents replay onto the ones it names.
    fn ceh_load(self: &Arc<Self>, path: PathBuf) {
        if let (Some(sets), Some(runtime)) = (&self.ceh, &self.runtime) {
            if !sets.loading(&path) {
                let host = Arc::clone(self);
                let sets = Arc::clone(sets);
                runtime.spawn(async move {
                    let loaded = sets.load(&path).await;
                    host.ceh_loaded(loaded);
                });
            }
        }
    }

    /// Check the configuration of the set that governs `uri`, at most
    /// once per interval, in the background.
    fn ceh_revalidate(self: &Arc<Self>, uri: &str) {
        if let (Some(sets), Some(runtime)) = (&self.ceh, &self.runtime) {
            let due = crate::uris::file_path(uri).and_then(|path| sets.due(&path));
            if let Some(governing) = due {
                let host = Arc::clone(self);
                let sets = Arc::clone(sets);
                runtime.spawn(async move {
                    let loaded = sets.revalidate(&governing).await;
                    host.ceh_loaded(loaded);
                });
            }
        }
    }

    /// Open the set that holds `root` again, in the background.
    fn ceh_reload(self: &Arc<Self>, root: &std::path::Path) {
        if let (Some(sets), Some(runtime)) = (&self.ceh, &self.runtime) {
            if let Some(governing) = sets.governing_of(root) {
                let host = Arc::clone(self);
                let sets = Arc::clone(sets);
                runtime.spawn(async move {
                    let loaded = sets.reload(&governing).await;
                    host.ceh_loaded(loaded);
                });
            }
        }
    }

    fn ceh_loaded(self: &Arc<Self>, loaded: Option<crate::ceh::Loaded>) {
        if let Some(loaded) = loaded {
            if let Some(view) = loaded.set {
                // A server of the scope whose entry left, or has
                // another revision now, stops. Its documents replay
                // onto the server of the new entry.
                self.lsp.retire(|server| {
                    server.revision.is_empty()
                        || !view.roots.contains(&server.key.root)
                        || view.entries.iter().any(|(root, server_id, revision)| {
                            *root == server.key.root
                                && *server_id == server.key.server_id
                                && *revision == server.revision
                        })
                });
            }
            self.follow_open_documents();
        }
    }

    /// A consumer started, or the Code Engine Host named other
    /// servers: the open documents find their followers again.
    fn follow_open_documents(self: &Arc<Self>) {
        let uris: Vec<Uri> = self.snapshot().mirrors.keys().cloned().collect();
        for uri in uris {
            self.follow_document(&uri);
        }
    }

    /// A document is open: every running consumer that it concerns
    /// follows it, and the language server that the folders of the
    /// sessions name for it runs. The live connection of the search
    /// engine follows every document; a language server follows the
    /// documents under its root that are its to serve. The folders
    /// say which server answers a request and change at any time;
    /// what a server follows does not depend on them, so the server
    /// of a request follows the document already. A path that the
    /// Code Engine Host has not answered for waits for the load,
    /// which ends here again.
    fn follow_document(self: &Arc<Self>, uri: &str) {
        let route = self.lsp_route(&working_directories(&self.snapshot()), uri);
        match &route {
            LspRoute::Pending(path) => self.ceh_load(path.clone()),
            LspRoute::None(_) => {}
            LspRoute::Server { .. } => {
                self.ceh_revalidate(uri);
                let _ = self.lsp_server(&route);
            }
        }
        let search = self
            .fsp_engine()
            .and_then(|engine| engine.follower())
            .map(|follower| (follower, String::new()));
        let servers = self.lsp.running().into_iter().filter_map(|server| {
            let root = crate::uris::file_uri(&server.key.root);
            match self.lsp_route(&[root], uri) {
                LspRoute::Server { key, language, .. } if key == server.key => {
                    Some((server.follower.clone(), language))
                }
                _ => None,
            }
        });
        for (follower, language) in search.into_iter().chain(servers) {
            self.update(|state| subscribe_follower(state, &follower, uri, &language));
        }
    }

    /// The readiness gate and the end of a server: the log, the slot
    /// of the pool and the health report to the Code Engine Host
    /// (docs/code-engine.md §8).
    fn ls_lifecycle(
        self: &Arc<Self>,
        server: &Arc<crate::lsp::Server>,
        exit: Option<crate::lsp::Exit>,
    ) {
        let (revision, outcome, reason) = match &exit {
            None => (1, "served", "ready".to_owned()),
            Some(exit) => {
                let license = exit
                    .code
                    .is_some_and(|code| server.license_codes.contains(&code));
                let how = match (exit.code, exit.signal) {
                    (Some(code), _) => format!("exit code {code}"),
                    (None, Some(signal)) => format!("signal {signal}"),
                    (None, None) => "ended without an exit".to_owned(),
                };
                let (outcome, reason) = match (&exit.judgment, exit.chosen, exit.ready) {
                    (Some(judgment), _, _) => ("failed", judgment.clone()),
                    (None, true, true) => ("served", "client closed".to_owned()),
                    (None, true, false) => ("unknown", "stopped before readiness".to_owned()),
                    (None, false, _) if license => ("declined", how),
                    (None, false, _) => ("failed", how),
                };
                let failures = match (exit.chosen, license) {
                    (true, _) => 0,
                    (false, true) => 3,
                    (false, false) => 1,
                };
                self.lsp.exited(server, failures);
                self.unfollow(&server.follower);
                let log = server
                    .log
                    .as_ref()
                    .map(|log| log.display().to_string())
                    .unwrap_or_default();
                tracing::info!(
                    target: "ahp_host",
                    server = %server.key.server_id, root = %server.key.root.display(),
                    outcome, %reason, %log, "language server ended"
                );
                if !exit.chosen {
                    let hint = if license {
                        " — the license or the EULA is not accepted; run `ide login`"
                    } else {
                        ""
                    };
                    eprintln!(
                        "[lsp] {} of {} ended: {reason}{hint} (log: {log})",
                        server.key.server_id,
                        server.key.root.display()
                    );
                    // The Code Engine Host can answer another version
                    // for a build that failed: open the set again.
                    self.ceh_reload(&server.key.root);
                }
                (2, outcome, reason)
            }
        };
        if let (Some(target), Some(sets), Some(runtime)) =
            (server.report.clone(), &self.ceh, &self.runtime)
        {
            let client = Arc::clone(&sets.client);
            let execution = server.execution;
            runtime.spawn(async move {
                client
                    .report(&target, execution, revision, outcome, &reason)
                    .await;
            });
        }
    }

    fn ls_event(self: &Arc<Self>, server: &Arc<crate::lsp::Server>, event: crate::lsp::LsEvent) {
        match event {
            crate::lsp::LsEvent::Diagnostics {
                uri,
                version,
                diagnostics,
            } => {
                let uid = server.uid_of(&uri, version).map(|uid| uid.to_string());
                self.update(|state| {
                    let empty = diagnostics.as_array().is_some_and(Vec::is_empty);
                    // The channel RETAINS the publish, subscribed or
                    // not: a client that dials after the first burst
                    // of the language server still gets the standing
                    // diagnostics in its snapshot.
                    {
                        let channel = diagnostics_channel(state);
                        if let Some(entry) = state.lsp_diagnostics.get(&channel) {
                            let mut entry = entry.clone();
                            if empty {
                                entry.items.remove_mut(&uri);
                            } else {
                                entry
                                    .items
                                    .insert_mut(uri.clone(), (uid.clone(), diagnostics.clone()));
                            }
                            state.lsp_diagnostics.insert_mut(channel.clone(), entry);
                        }
                        let mut action = serde_json::json!({
                            "type": "lspDiagnostics/published",
                            "uri": uri,
                            "diagnostics": diagnostics,
                        });
                        if let Some(uid) = &uid {
                            action["version"] = Value::String(uid.clone());
                        }
                        state.server_seq += 1;
                        let envelope = ahp_types::actions::ActionEnvelope {
                            channel: channel.clone(),
                            action: StateAction::Unknown(action),
                            server_seq: state.server_seq as u64,
                            origin: None,
                            rejection_reason: None,
                        };
                        let line = rpc::line(&rpc::notification("action", &envelope));
                        if let Some(subscribers) = state.subscribers.get(&channel) {
                            for (_, outbox) in subscribers.iter() {
                                let _ = outbox.send(line.clone());
                            }
                        }
                        state.replay.enqueue_mut(envelope);
                        if state.replay.len() > REPLAY_DEPTH {
                            state.replay.dequeue_mut();
                        }
                    }
                });
            }

            crate::lsp::LsEvent::Progress => {}
            crate::lsp::LsEvent::Ready => self.ls_lifecycle(server, None),
            crate::lsp::LsEvent::Exited(exit) => self.ls_lifecycle(server, Some(exit)),
        }
    }

    /// The ROOT catalog's view of one session changed shape: push
    /// the working-directories summary delta, so the drawer's
    /// project grouping follows a live grant — not only the next
    /// boot's manifest read.
    fn republish_session_summary(&self, channel: &Uri) {
        let directories = {
            let state = self.snapshot();
            match state.sessions.get(channel) {
                Some(entry) => entry.state.working_directories.clone().unwrap_or_default(),
                None => return,
            }
        };
        self.notify_root(
            "root/sessionSummaryChanged",
            serde_json::json!({
                "channel": ROOT,
                "session": channel,
                "changes": PartialSessionSummary {
                    working_directories: Some(directories),
                    ..Default::default()
                },
            }),
        );
    }

    fn republish_session_catalog(&self, channel: &Uri) {
        let directories = {
            let state = self.snapshot();
            match state.sessions.get(channel) {
                Some(entry) => entry.state.working_directories.clone().unwrap_or_default(),
                None => return,
            }
        };
        self.apply(
            channel,
            StateAction::SessionChangesetsChanged(
                ahp_types::actions::SessionChangesetsChangedAction {
                    changesets: Some(crate::changes::catalog(&directories)),
                },
            ),
        );
    }

    /// Publish the result of one computation of `channel`.
    ///
    /// The channel stays `Computing` while one more computation runs.
    fn publish_changes(&self, channel: &Uri, computed: crate::changes::Computed) {
        let settled = self.update(|state| {
            let mut entry = state.changesets.get(channel)?.clone();
            entry.computations = entry.computations.saturating_sub(1);
            let settled = entry.computations == 0 && entry.state.status != ChangesetStatus::Ready;
            state.changesets.insert_mut(channel.clone(), entry);
            Some(settled)
        });
        match (settled, computed) {
            (None, _) => {}
            (Some(_), crate::changes::Computed::NotRepository) => self.apply(
                channel,
                StateAction::ChangesetStatusChanged(ChangesetStatusChangedAction {
                    status: ChangesetStatus::Error,
                    error: Some(ErrorInfo {
                        error_type: "notRepository".to_owned(),
                        message: "not a git repository".to_owned(),
                        stack: None,
                        meta: None,
                    }),
                }),
            ),
            (Some(settled), crate::changes::Computed::Files(files)) => {
                self.apply(
                    channel,
                    StateAction::ChangesetContentChanged(Box::new(ChangesetContentChangedAction {
                        files,
                        operations: None,
                    })),
                );
                if settled {
                    self.apply(
                        channel,
                        StateAction::ChangesetStatusChanged(ChangesetStatusChangedAction {
                            status: ChangesetStatus::Ready,
                            error: None,
                        }),
                    );
                }
            }
        }
    }

    /// Compute the changes of `channel` again and publish them.
    ///
    /// A `Ready` channel of a working copy becomes `Computing` first,
    /// and keeps its files. Thus a client can show that a refresh runs.
    fn recompute_changes(self: &Arc<Self>, channel: &Uri) {
        if let Some((folder, commit)) = self.begin_changes(channel) {
            let host = Arc::downgrade(self);
            let channel = channel.clone();
            std::thread::spawn(move || {
                let computed = match &commit {
                    Some(commit) => crate::changes::compute_commit(&folder, commit),
                    None => crate::changes::compute(&folder),
                };
                if let Some(host) = host.upgrade() {
                    host.publish_changes(&channel, computed);
                }
            });
        }
    }

    /// Count one more computation of `channel` and announce it.
    /// Answers the folder, and the commit of a commit's change set;
    /// the caller computes and calls `publish_changes`.
    fn begin_changes(self: &Arc<Self>, channel: &Uri) -> Option<(PathBuf, Option<String>)> {
        let started = self.update(|state| {
            let mut entry = state.changesets.get(channel)?.clone();
            entry.computations += 1;
            let started = (
                entry.folder.clone(),
                entry.state.status == ChangesetStatus::Ready
                    && crate::changes::channel_commit(channel).is_none(),
            );
            state.changesets.insert_mut(channel.clone(), entry);
            Some(started)
        });
        let (folder, announce) = started?;
        if announce {
            self.apply(
                channel,
                StateAction::ChangesetStatusChanged(ChangesetStatusChangedAction {
                    status: ChangesetStatus::Computing,
                    error: None,
                }),
            );
        }
        let commit = crate::changes::channel_commit(channel).map(|(_, commit)| commit);
        Some((folder, commit))
    }

    fn subscribe_history(
        self: &Arc<Self>,
        connection: u64,
        outbox: &Outbox,
        id: u64,
        channel: &Uri,
    ) -> JsonRpcMessage {
        let Some(folder) = crate::history::channel_folder(channel) else {
            return rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}"));
        };
        let known = {
            let state = self.snapshot();
            state.histories.contains_key(channel)
        };
        if !known {
            let watch = higit::toplevel(&folder)
                .and_then(|top| higit::signal(&top))
                .and_then(|signal| {
                    let host = Arc::downgrade(self);
                    let recompute = channel.clone();
                    crate::watch::watch(&signal, crate::watch::Scope::Entry, move |_| {
                        let Some(host) = host.upgrade() else { return };
                        host.recompute_history(&recompute);
                    })
                    .ok()
                });
            self.update(|state| {
                state.histories.insert_mut(
                    channel.clone(),
                    HistoryEntry {
                        state: himark_ahp_ext_types::history::HistoryState::default(),
                        folder,
                        run: HistoryRun::Idle,
                        _watch: watch.map(Arc::new),
                    },
                );
            });
        }
        let snapshot = self.update(|state| {
            let entry = state.histories.get(channel)?;
            let snapshot = serde_json::json!({
                "resource": channel,
                "state": entry.state,
                "fromSeq": state.server_seq,
            });
            subscribe_outbox(state, channel, connection, outbox);
            Some(snapshot)
        });

        self.recompute_history(channel);
        match snapshot {
            Some(snapshot) => rpc::success(id, serde_json::json!({ "snapshot": snapshot })),
            None => rpc::failure(id, NO_SUCH_CHANNEL, format!("no channel {channel}")),
        }
    }

    /// Compute the history of `channel` again and publish it.
    ///
    /// One channel has one computation at a time. A request that
    /// arrives during a computation starts one more computation after
    /// it. Thus the last published state is never older than the last
    /// request.
    fn recompute_history(self: &Arc<Self>, channel: &Uri) {
        let start = self.update(|state| {
            let mut entry = state.histories.get(channel)?.clone();
            let idle = entry.run == HistoryRun::Idle;
            entry.run = match idle {
                true => HistoryRun::Running,
                false => HistoryRun::RunningAgain,
            };
            let start = idle.then(|| entry.folder.clone());
            state.histories.insert_mut(channel.clone(), entry);
            start
        });
        let Some(folder) = start else {
            return;
        };
        let weak = Arc::downgrade(self);
        let channel = channel.clone();
        std::thread::spawn(move || loop {
            let depth = {
                let Some(host) = weak.upgrade() else { return };
                host.announce_history(&channel);
                let state = host.snapshot();
                match state.histories.get(&channel) {
                    Some(entry) => entry.state.commits.len().max(crate::history::WINDOW),
                    None => return,
                }
            };
            let computed = crate::history::compute(&folder, depth);
            let Some(host) = weak.upgrade() else { return };
            host.publish_history(&channel, computed);
            let again = host.update(|state| {
                let mut entry = state.histories.get(&channel)?.clone();
                let again = entry.run == HistoryRun::RunningAgain;
                entry.run = match again {
                    true => HistoryRun::Running,
                    false => HistoryRun::Idle,
                };
                state.histories.insert_mut(channel.clone(), entry);
                Some(again)
            });
            if again != Some(true) {
                return;
            }
        });
    }

    /// Publish that a computation of `channel` runs.
    ///
    /// A `Ready` channel becomes `Computing`, and keeps its commits.
    fn announce_history(&self, channel: &Uri) {
        use himark_ahp_ext_types::history as wire;
        let announce = self.update(|state| {
            let mut entry = state.histories.get(channel)?.clone();
            let ready = entry.state.status == wire::HistoryStatus::Ready;
            if ready {
                entry.state.status = wire::HistoryStatus::Computing;
                state.histories.insert_mut(channel.clone(), entry);
            }
            Some(ready)
        });
        if announce == Some(true) {
            self.apply(
                channel,
                StateAction::Unknown(wire::action_value(
                    wire::HISTORY_STATUS,
                    &wire::HistoryStatusChanged {
                        status: wire::HistoryStatus::Computing,
                    },
                )),
            );
        }
    }

    fn publish_history(&self, channel: &Uri, computed: crate::history::Computed) {
        use himark_ahp_ext_types::history as wire;
        let state = match computed {
            crate::history::Computed::NotRepository => wire::HistoryState {
                status: wire::HistoryStatus::Error,
                error: Some("not a git repository".to_owned()),
                ..Default::default()
            },
            crate::history::Computed::Window(state) => state,
        };
        let known = self.update(|host_state| match host_state.histories.get(channel) {
            Some(entry) => {
                let mut entry = entry.clone();
                entry.state = state.clone();
                host_state.histories.insert_mut(channel.clone(), entry);
                true
            }
            None => false,
        });
        if !known {
            return;
        }
        self.apply(
            channel,
            StateAction::Unknown(wire::action_value(
                wire::HISTORY_RESET,
                &wire::HistoryReset { state },
            )),
        );
    }

    fn history_dispatch(self: &Arc<Self>, channel: &Uri, value: Value) {
        use himark_ahp_ext_types::history as wire;
        let folder = {
            let state = self.snapshot();
            match state.histories.get(channel) {
                Some(entry) => entry.folder.clone(),
                None => return,
            }
        };
        if value["type"] == wire::HISTORY_GROW {
            let Ok(grow) = serde_json::from_value::<wire::HistoryGrow>(value) else {
                return;
            };
            let Ok(skip) = grow.before.parse::<usize>() else {
                return;
            };
            let limit = grow.limit.map_or(crate::history::WINDOW, |limit| {
                (limit as usize).clamp(1, 1000)
            });
            let host = Arc::downgrade(self);
            let channel = channel.clone();
            std::thread::spawn(move || {
                let Some((commits, more)) = crate::history::compute_slice(&folder, skip, limit)
                else {
                    return;
                };
                let Some(host) = host.upgrade() else { return };
                let known = host.update(|state| match state.histories.get(&channel) {
                    Some(entry) => {
                        let mut entry = entry.clone();

                        if entry.state.commits.len() != skip {
                            return false;
                        }
                        entry.state.commits.extend(commits.iter().cloned());
                        entry.state.more = more.clone();
                        state.histories.insert_mut(channel.clone(), entry);
                        true
                    }
                    None => false,
                });
                if known {
                    host.apply(
                        &channel,
                        StateAction::Unknown(wire::action_value(
                            wire::HISTORY_APPENDED,
                            &wire::HistoryAppended { commits, more },
                        )),
                    );
                }
            });
            return;
        }
        if value["type"] == wire::HISTORY_COMMIT {
            let Ok(ask) = serde_json::from_value::<wire::HistoryCommit>(value) else {
                return;
            };
            if ask.message.trim().is_empty() {
                return;
            }
            let host = Arc::downgrade(self);
            let channel = channel.clone();
            std::thread::spawn(move || {
                let Some(toplevel) = higit::toplevel(&folder) else {
                    return;
                };
                if let Err(error) = higit::commit_all(&toplevel, &ask.message) {
                    eprintln!("[hihost] history/commit failed: {error}");
                }
                let Some(host) = host.upgrade() else { return };

                host.recompute_history(&channel);
                let uncommitted = format!("{}{}", crate::changes::CHANNEL_PREFIX, folder.display());
                host.recompute_changes(&uncommitted);
            });
        }
    }

    fn changes_touched(self: &Arc<Self>, path: &Path) {
        let channels: Vec<Uri> = {
            let state = self.snapshot();
            state
                .changesets
                .iter()
                .filter(|(_, entry)| path.starts_with(&entry.folder))
                .map(|(channel, _)| channel.clone())
                .collect()
        };
        for channel in channels {
            self.recompute_changes(&channel);
        }
    }

    fn resource_read(&self, id: u64, params: Value) -> JsonRpcMessage {
        if let Some(uri) = params["uri"].as_str() {
            if uri.starts_with("ahp-content:/") {
                let state = self.snapshot();
                return match state.contents.get(uri) {
                    Some(text) => rpc::success(
                        id,
                        serde_json::json!({"data": text, "encoding": "utf-8", "contentType": "text/plain"}),
                    ),
                    None => rpc::failure(id, -32002, format!("no content {uri}")),
                };
            }
        }
        if let Some(uri) = params["uri"].as_str() {
            if let Some((sha, toplevel, rel)) = crate::changes::parse_ref(uri) {
                return match higit::show(&toplevel, &sha, &rel) {
                    Some(data) => rpc::success(
                        id,
                        serde_json::json!({"data": data, "encoding": "utf-8", "contentType": "text/plain"}),
                    ),
                    None => rpc::failure(id, -32002, format!("no such blob: {uri}")),
                };
            }
        }
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };

        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => return rpc::failure(id, -32002, format!("{}: {error}", path.display())),
        };
        if params["encoding"].as_str() == Some("base64") {
            return rpc::success(id, base64_answer(&path, &bytes));
        }
        match String::from_utf8(bytes) {
            Ok(data) => rpc::success(
                id,
                serde_json::json!({"data": data, "encoding": "utf-8", "contentType": "text/plain"}),
            ),

            Err(error) => rpc::success(id, base64_answer(&path, error.as_bytes())),
        }
    }

    fn resource_write(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        let data = params["data"].as_str().unwrap_or_default();

        if params["createOnly"].as_bool() == Some(true) && path.exists() {
            return rpc::failure(id, INTERNAL, format!("exists: {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match crate::uris::atomic_write(&path, data.as_bytes()) {
            Ok(()) => {
                self.changes_touched(&path);
                rpc::success(id, Value::Null)
            }
            Err(error) => rpc::failure(id, INTERNAL, format!("{}: {error}", path.display())),
        }
    }

    fn resource_delete(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => return rpc::failure(id, -32002, format!("{}: {error}", path.display())),
        };
        let removed = match (
            metadata.is_dir(),
            params["recursive"].as_bool() == Some(true),
        ) {
            (true, true) => std::fs::remove_dir_all(&path),
            (true, false) => std::fs::remove_dir(&path),
            (false, _) => std::fs::remove_file(&path),
        };
        match removed {
            Ok(()) => {
                self.changes_touched(&path);
                rpc::success(id, Value::Null)
            }
            Err(error) => rpc::failure(id, INTERNAL, format!("{}: {error}", path.display())),
        }
    }

    fn resource_move(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let Some(source) = file_path(&params["source"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        let Some(destination) = file_path(&params["destination"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        if params["failIfExists"].as_bool() == Some(true) && destination.exists() {
            return rpc::failure(id, INTERNAL, format!("exists: {}", destination.display()));
        }
        match std::fs::rename(&source, &destination) {
            Ok(()) => {
                self.changes_touched(&source);
                self.changes_touched(&destination);
                rpc::success(id, Value::Null)
            }
            Err(error) => rpc::failure(id, INTERNAL, format!("{}: {error}", source.display())),
        }
    }

    /// `resourceMkdir`: `mkdir -p` — missing parents are created, a
    /// standing directory is a no-op success, a standing FILE refuses.
    fn resource_mkdir(self: &Arc<Self>, id: u64, params: Value) -> JsonRpcMessage {
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        if path.exists() && !path.is_dir() {
            return rpc::failure(id, INTERNAL, format!("exists: {}", path.display()));
        }
        match std::fs::create_dir_all(&path) {
            Ok(()) => {
                self.changes_touched(&path);
                rpc::success(id, Value::Null)
            }
            Err(error) => rpc::failure(id, INTERNAL, format!("{}: {error}", path.display())),
        }
    }

    fn resource_list(&self, id: u64, params: Value) -> JsonRpcMessage {
        let Some(path) = file_path(&params["uri"]) else {
            return rpc::failure(id, INVALID_PARAMS, "not a file uri");
        };
        let Ok(entries) = std::fs::read_dir(&path) else {
            return rpc::failure(id, -32002, format!("unreadable: {}", path.display()));
        };

        let mut listed: Vec<(bool, String)> = entries
            .flatten()
            .map(|entry| {
                let directory = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                (directory, entry.file_name().to_string_lossy().into_owned())
            })
            .collect();
        listed.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let listed: Vec<Value> = listed
            .into_iter()
            .map(|(directory, name)| {
                serde_json::json!({
                    "name": name,
                    "type": if directory { "directory" } else { "file" },
                })
            })
            .collect();
        rpc::success(id, serde_json::json!({"entries": listed}))
    }
}

struct ChatSink {
    host: Arc<Host>,
    channel: Uri,
}

impl crate::claude::AgentSink for ChatSink {
    fn action(&self, action: StateAction) {
        self.host.agent_action(&self.channel, action);
    }

    fn model_changed(&self, model: String) {
        self.host.agent_model_changed(&self.channel, model);
    }

    fn stash(&self, text: String) -> String {
        let uri = format!("ahp-content:/{}", crate::uuid_v4());
        self.host.update(|state| {
            state.contents.insert_mut(uri.clone(), text);
        });
        uri
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DispatchEnvelope {
    channel: Uri,
    action: StateAction,
}

fn render_annotation(annotation: &Annotation) -> String {
    let place = crate::uris::file_path_str(&annotation.resource)
        .unwrap_or_else(|| annotation.resource.clone());
    let anchor = match &annotation.range {
        Some(range) if range.start.line == range.end.line => {
            format!("{place}, line {}", range.start.line + 1)
        }
        Some(range) => format!(
            "{place}, lines {}-{}",
            range.start.line + 1,
            range.end.line + 1
        ),
        None => format!("{place}, whole file"),
    };
    let mut block = format!("Comment ({anchor}):");
    for entry in &annotation.entries {
        let author = entry
            .meta
            .as_ref()
            .and_then(|meta| {
                meta.get("himark")?
                    .get("author")?
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "user".to_owned());
        let text = match &entry.text {
            ahp_types::common::StringOrMarkdown::Plain(text) => text.as_str(),
            ahp_types::common::StringOrMarkdown::Markdown { markdown } => markdown.as_str(),
        };
        block.push_str(&format!("\n[{author}] {text}"));
    }
    block
}

fn referenced_annotations<'a>(
    annotations: &'a [Annotation],
    ids: Option<&Vec<String>>,
) -> Vec<&'a Annotation> {
    annotations
        .iter()
        .filter(|annotation| ids.is_none_or(|wanted| wanted.iter().any(|id| id == &annotation.id)))
        .collect()
}

impl Host {
    fn expanded_prompt(&self, started: &ChatTurnStartedAction) -> String {
        let mut blocks: Vec<String> = Vec::new();
        for attachment in started.message.attachments.iter().flatten() {
            let MessageAttachment::Annotations(refs) = attachment else {
                continue;
            };
            let Some(session) = annotations_session(&refs.resource) else {
                continue;
            };
            let state = self.snapshot();
            let Some(entry) = state.sessions.get(&session) else {
                continue;
            };
            for annotation in
                referenced_annotations(&entry.annotations.annotations, refs.annotation_ids.as_ref())
            {
                blocks.push(render_annotation(annotation));
            }
        }
        if blocks.is_empty() {
            return started.message.text.clone();
        }
        format!(
            "{}\n\n<review-comments>\n{}\n</review-comments>",
            started.message.text,
            blocks.join("\n\n")
        )
    }
}

fn empty_chat(chat: &Uri, title: &str) -> ChatState {
    ChatState {
        resource: chat.clone(),
        title: title.to_owned(),
        status: 1,
        activity: None,
        modified_at: now_rfc3339(),
        origin: Some(ChatOrigin::User),
        interactivity: None,
        working_directories: None,
        turns: Vec::new(),
        turns_next_cursor: None,
        active_turn: None,
        steering_message: None,
        queued_messages: None,
        draft: None,
        meta: None,
    }
}

const LSP_METHOD_NOT_ALLOWED: i32 = -33001;
const LSP_NO_LANGUAGE_SERVER: i32 = -33002;
const LSP_DIAGNOSTICS_PREFIX: &str = "ahp-lsp-diagnostics:/";

const LOCATIONS_PREFIX: &str = "ahp-locations:/";

/// Files read only to derive result context stay bounded.
const CONTEXT_READ_CAP: u64 = 8 * 1024 * 1024;

fn stored_text(uri: &str) -> Option<String> {
    let path = crate::uris::file_path(uri)?;
    if std::fs::metadata(&path).ok()?.len() > CONTEXT_READ_CAP {
        return None;
    }
    std::fs::read_to_string(&path).ok()
}

/// (start line, start column, end line, end column) — positions are
/// utf-8 code units by negotiation (docs/ahp/ahp-lsp.md §4).
type LspRange = (u32, u32, u32, u32);

/// Group a verbatim LSP `Location[] | LocationLink[]` answer per
/// result URI, first-seen order; a `LocationLink` contributes its
/// `targetSelectionRange` (docs/ahp/ahp-locations.md §3.3).
fn lsp_location_groups(result: &Value) -> Vec<(String, Vec<LspRange>)> {
    let entries: Vec<&Value> = match result {
        Value::Array(entries) => entries.iter().collect(),
        Value::Object(_) => vec![result],
        _ => Vec::new(),
    };
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<LspRange>> = HashMap::new();
    for entry in entries {
        let uri = entry["uri"]
            .as_str()
            .or_else(|| entry["targetUri"].as_str());
        let range = ["range", "targetSelectionRange", "targetRange"]
            .iter()
            .map(|key| &entry[*key])
            .find(|range| !range.is_null());
        let (Some(uri), Some(range)) = (uri, range) else {
            continue;
        };
        let Some(line) = range.pointer("/start/line").and_then(Value::as_u64) else {
            continue;
        };
        let column = range
            .pointer("/start/character")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let end_line = range
            .pointer("/end/line")
            .and_then(Value::as_u64)
            .unwrap_or(line);
        let end_column = range
            .pointer("/end/character")
            .and_then(Value::as_u64)
            .unwrap_or(column);
        if !groups.contains_key(uri) {
            order.push(uri.to_owned());
        }
        groups.entry(uri.to_owned()).or_default().push((
            line as u32,
            column as u32,
            end_line as u32,
            end_column as u32,
        ));
    }
    order
        .into_iter()
        .map(|uri| {
            let targets = groups.remove(&uri).unwrap_or_default();
            (uri, targets)
        })
        .collect()
}

/// Positioned targets → `Location`s with context sliced from `text`.
/// `None` text (unreadable, oversized) degrades to an empty context;
/// the positions stay navigable.
fn contextualize(
    uri: &str,
    targets: Vec<LspRange>,
    text: Option<&str>,
) -> Vec<himark_ahp_ext_types::locations::Location> {
    let lines: Option<Vec<&str>> = text.map(|text| text.lines().collect());
    targets
        .into_iter()
        .map(|(line, column, end_line, end_column)| {
            let row = lines
                .as_ref()
                .and_then(|lines| lines.get(line as usize).copied());
            let (context, context_column_start, column, length) = match row {
                Some(row) => {
                    let column = (column as usize).min(row.len());
                    // A multi-line range clamps to its start line —
                    // the line is what a result leaf renders.
                    let length = match end_line == line {
                        true => (end_column as usize)
                            .saturating_sub(column)
                            .min(row.len() - column),
                        false => row.len() - column,
                    };
                    let (context, start) = hifind::context_window(row, column);
                    (context, start as u32, column as u32, length as u32)
                }
                None => (String::new(), 0, column, 0),
            };
            himark_ahp_ext_types::locations::Location {
                uri: uri.to_owned(),
                line,
                column,
                length,
                context,
                context_column_start,
            }
        })
        .collect()
}

const LSP_EXCLUDED: &[&str] = &[
    "initialize",
    "initialized",
    "shutdown",
    "exit",
    "$/setTrace",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didClose",
    "textDocument/didSave",
    "textDocument/willSave",
    "textDocument/willSaveWaitUntil",
    "workspace/didChangeWatchedFiles",
    "workspace/didChangeConfiguration",
    "workspace/didChangeWorkspaceFolders",
];

/// Bits 0–4 of a status word: the mutually-exclusive activity bits
/// (`Idle` / `Error` / `InProgress` / `InputNeeded`).
const STATUS_ACTIVITY_MASK: u32 = (1 << 5) - 1;

/// A session at rest: idle, nothing unread.
const STATUS_IDLE_READ: u32 = SessionStatus::Idle.bits() | SessionStatus::IsRead.bits();

/// Re-derives a session's summary-level `status` and `activity` from its
/// chats after a chat action lands, following the `SessionSummary`
/// aggregation rules: activity bits come from the default chat (falling
/// back to the most recently modified one), any chat needing input or in
/// error promotes, and the session-scoped flag bits stay. New chat content
/// (`touched`) clears `IsRead`.
///
/// Answers the `root/sessionSummaryChanged` delta to publish. Content-only
/// changes stay silent so a streaming turn does not flood the root channel;
/// a status or activity transition carries a fresh modified stamp out.
fn sync_session_summary(
    state: &mut State,
    session: &Uri,
    touched: bool,
) -> Option<(Uri, PartialSessionSummary)> {
    let mut entry = state.sessions.get(session)?.clone();
    let mut driving: Option<&ChatState> = None;
    let mut freshest: Option<&ChatState> = None;
    let mut promoted: Option<&ChatState> = None;
    for (uri, chat) in state.chats.iter() {
        if chat.session != *session {
            continue;
        }
        let chat = &chat.state;
        if *uri == entry.manifest.default_chat {
            driving = Some(chat);
        }
        if freshest.is_none_or(|held| chat.modified_at > held.modified_at) {
            freshest = Some(chat);
        }
        let needs_input =
            chat.status & SessionStatus::InputNeeded.bits() == SessionStatus::InputNeeded.bits();
        let errored = chat.status & SessionStatus::Error.bits() != 0;
        if needs_input {
            promoted = Some(chat);
        } else if errored && promoted.is_none() {
            promoted = Some(chat);
        }
    }
    let source = promoted.or(driving).or(freshest);
    let bits = source.map_or(SessionStatus::Idle.bits(), |chat| {
        chat.status & STATUS_ACTIVITY_MASK
    });
    let activity = source.and_then(|chat| chat.activity.clone());
    let mut status = (entry.state.status & !STATUS_ACTIVITY_MASK) | bits;
    if touched {
        status &= !SessionStatus::IsRead.bits();
    }
    if status == entry.state.status && activity == entry.state.activity {
        return None;
    }
    entry.state.status = status;
    entry.state.activity = activity.clone();
    state.sessions.insert_mut(session.clone(), entry);
    let changes = PartialSessionSummary {
        status: Some(status),
        activity,
        modified_at: touched.then(now_rfc3339),
        ..Default::default()
    };
    Some((session.clone(), changes))
}

/// Honor the "New worktree" tick: `git worktree add
/// <repo>/.claude/worktrees/agent-<id> -b agent-<id>` off the primary
/// directory's repository, and the session's primary entry is REPLACED
/// with the worktree — a session opened on `<repo>/sub` shows
/// `<worktree>/sub`. None when the directory maps to no local path, is
/// outside any git repository, or git fails: the caller then works in
/// the directory itself and records `worktree: false`.
fn bootstrap_worktree(dirs: &[Uri], native_id: &str) -> Option<Vec<Uri>> {
    let picked = crate::uris::file_path(dirs.first()?)?;
    let toplevel = std::process::Command::new("git")
        .arg("-C")
        .arg(&picked)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !toplevel.status.success() {
        eprintln!(
            "[worktree] {} is not inside a git repository — the session works in place",
            picked.display()
        );
        return None;
    }
    let root = PathBuf::from(String::from_utf8_lossy(&toplevel.stdout).trim_end());
    let short: String = native_id.chars().take(8).collect();
    let name = format!("agent-{short}");
    let target = root.join(".claude").join("worktrees").join(&name);
    let added = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["worktree", "add"])
        .arg(&target)
        .args(["-b", &name])
        .output()
        .ok()?;
    if !added.status.success() {
        eprintln!(
            "[worktree] git worktree add {} failed — the session works in place: {}",
            target.display(),
            String::from_utf8_lossy(&added.stderr).trim_end()
        );
        return None;
    }
    // The picked directory's place inside the repo carries over. The
    // repo root comes back resolved (symlinks followed), so a picked
    // path that does not literally sit under it keeps the worktree root.
    let carried = match picked.strip_prefix(&root) {
        Ok(rel) if !rel.as_os_str().is_empty() => target.join(rel),
        _ => target.clone(),
    };
    let mut replaced = dirs.to_vec();
    replaced[0] = crate::uris::file_uri(&carried);
    Some(replaced)
}

fn session_state(manifest: &Manifest) -> SessionState {
    SessionState {
        provider: manifest.provider.clone(),
        title: manifest.title.clone(),
        status: STATUS_IDLE_READ,
        activity: None,
        project: None,
        origin: None,
        working_directories: Some(manifest.working_directories.clone()),
        annotations: Some(annotations_summary(
            &manifest.session,
            &manifest.annotations,
        )),
        lifecycle: SessionLifecycle::Ready,
        creation_error: None,
        server_tools: None,
        active_clients: Vec::new(),
        chats: vec![ChatSummary {
            resource: manifest.default_chat.clone(),
            title: manifest.title.clone(),
            status: 1,
            activity: None,
            modified_at: manifest.created_at.clone(),
            origin: Some(ChatOrigin::User),
            interactivity: None,
            working_directories: None,
        }],
        default_chat: Some(manifest.default_chat.clone()),

        config: Some(ahp_types::state::SessionConfigState {
            schema: session_config_schema(),
            values: {
                let mut values = session_config_values(None);
                if let Some(mode) = &manifest.permission_mode {
                    values.insert("permissionMode".to_owned(), serde_json::json!(mode));
                }
                values.insert("worktree".to_owned(), serde_json::json!(manifest.worktree));

                if let Some(model) = &manifest.model {
                    values.insert("model".to_owned(), serde_json::json!(model));
                }
                if let Some(level) = &manifest.thinking_level {
                    values.insert("thinkingLevel".to_owned(), serde_json::json!(level));
                }
                values
            },
        }),
        customizations: None,

        changesets: Some(crate::changes::catalog(&manifest.working_directories)),
        input_needed: None,
        meta: None,
    }
}

fn string_of(config: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    config.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn summary(store: &Store, entry: &SessionEntry) -> SessionSummary {
    // Recency is the default chat's log mtime — every chat action is
    // appended there, so the file tracks content changes for free.
    let modified_at = store
        .log_modified_at(&entry.manifest.native_id, &entry.manifest.default_chat)
        .map(|stamp| humantime::format_rfc3339_millis(stamp).to_string())
        .unwrap_or_else(|| entry.manifest.created_at.clone());
    SessionSummary {
        provider: entry.manifest.provider.clone(),
        title: entry.state.title.clone(),
        status: entry.state.status,
        activity: entry.state.activity.clone(),
        project: None,
        origin: None,
        working_directories: Some(entry.manifest.working_directories.clone()),
        annotations: entry.state.annotations.clone(),
        resource: entry.manifest.session.clone(),
        created_at: entry.manifest.created_at.clone(),
        modified_at,
        changes: None,
        meta: None,
    }
}

fn cli_summary(session: &crate::catalog::CliSession) -> SessionSummary {
    let stamp = humantime::format_rfc3339_millis(session.modified_at).to_string();
    SessionSummary {
        provider: session.provider.clone(),
        title: session.title.clone(),
        status: STATUS_IDLE_READ,
        activity: None,
        project: None,
        origin: None,
        working_directories: session
            .cwd
            .as_ref()
            .map(|cwd| vec![crate::uris::file_uri(std::path::Path::new(&cwd))]),
        annotations: None,
        resource: format!("ahp-session:/{}", session.storage_id),
        created_at: stamp.clone(),
        modified_at: stamp,
        changes: None,
        meta: None,
    }
}

fn summary_of(manifest: &Manifest) -> SessionSummary {
    SessionSummary {
        provider: manifest.provider.clone(),
        title: manifest.title.clone(),
        status: STATUS_IDLE_READ,
        activity: None,
        project: None,
        origin: None,
        working_directories: Some(manifest.working_directories.clone()),
        annotations: Some(annotations_summary(
            &manifest.session,
            &manifest.annotations,
        )),
        resource: manifest.session.clone(),
        created_at: manifest.created_at.clone(),
        modified_at: manifest.created_at.clone(),
        changes: None,
        meta: None,
    }
}

fn tail_window(full: &ChatState) -> ChatState {
    if full.turns.len() <= TURN_TAIL {
        return full.clone();
    }
    let start = full.turns.len() - TURN_TAIL;
    let mut window = full.clone();
    window.turns = full.turns[start..].to_vec();
    window.turns_next_cursor = Some(start.to_string());
    window
}

fn now_rfc3339() -> String {
    humantime::format_rfc3339_millis(std::time::SystemTime::now()).to_string()
}

fn trim_scrollback(state: &mut TerminalState) {
    const CAP: usize = 256 * 1024;
    let mut total: usize = state.content.iter().map(part_len).sum();
    while total > CAP {
        let Some(first) = state.content.first_mut() else {
            break;
        };
        let excess = total - CAP;
        let len = part_len(first);
        if len <= excess {
            state.content.remove(0);
            total -= len;
        } else {
            match first {
                TerminalContentPart::Unclassified(part) => drain_front(&mut part.value, excess),
                TerminalContentPart::Command(part) => drain_front(&mut part.output, excess),
                _ => break,
            }
            total -= excess;
        }
    }
}

fn part_len(part: &TerminalContentPart) -> usize {
    match part {
        TerminalContentPart::Unclassified(part) => part.value.len(),
        TerminalContentPart::Command(part) => part.output.len(),
        _ => 0,
    }
}

fn drain_front(text: &mut String, bytes: usize) {
    let mut cut = bytes.min(text.len());
    while cut < text.len() && !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

fn base64_answer(path: &std::path::Path, bytes: &[u8]) -> Value {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    serde_json::json!({
        "data": data,
        "encoding": "base64",
        "contentType": content_type(path),
    })
}

fn content_type(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn file_path(uri: &Value) -> Option<PathBuf> {
    crate::uris::file_path(uri.as_str()?)
}

fn local_path(uri: &Uri) -> PathBuf {
    crate::uris::file_path(uri).unwrap_or_else(|| PathBuf::from(uri))
}

/// FSP fileSearch answers score-ordered; the wire promises
/// (searched folder, relative path) — path order (ahp-search.md §2.5).
fn path_ordered(
    paths: Vec<PathBuf>,
    folders: &[PathBuf],
    truncated: bool,
) -> himark_ahp_ext_types::search::SearchResult {
    let mut hits: Vec<(usize, PathBuf, PathBuf)> = paths
        .into_iter()
        .filter_map(|path| {
            let index = folders.iter().position(|folder| path.starts_with(folder))?;
            let relative = path.strip_prefix(&folders[index]).ok()?.to_path_buf();
            Some((index, relative, path))
        })
        .collect();
    hits.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    himark_ahp_ext_types::search::SearchResult {
        hits: hits
            .iter()
            .map(|(_, _, path)| crate::uris::file_uri(path))
            .collect(),
        truncated,
    }
}

/// The declaration hits as one `locations/extend` payload — the symbol
/// lane's conversion; the hits arrive in the server's score order and
/// ship in it.
fn symbol_locations_of(
    hits: Vec<crate::fsp::SymbolHit>,
) -> himark_ahp_ext_types::locations::LocationList {
    himark_ahp_ext_types::locations::LocationList {
        locations: hits
            .into_iter()
            .map(|hit| himark_ahp_ext_types::locations::Location {
                uri: crate::uris::file_uri(&hit.path),
                line: hit.line,
                column: hit.column,
                length: hit.length,
                context: hit.context,
                context_column_start: hit.context_column_start,
            })
            .collect(),
        done: false,
        truncated: false,
    }
}

/// One file's positioned matches as a `locations/extend` payload — the
/// shared conversion, whichever engine produced the matches.
fn locations_of(
    path: &Path,
    matches: Vec<hifind::LineMatch>,
) -> himark_ahp_ext_types::locations::LocationList {
    let uri = crate::uris::file_uri(path);
    himark_ahp_ext_types::locations::LocationList {
        locations: matches
            .into_iter()
            .map(|found| himark_ahp_ext_types::locations::Location {
                uri: uri.clone(),
                line: found.line,
                column: found.column,
                length: found.length,
                context: found.context,
                context_column_start: found.context_column_start,
            })
            .collect(),
        done: false,
        truncated: false,
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;

    #[test]
    fn a_panicked_update_never_bricks_the_state() {
        let host = Host::new(HostConfig::default());
        host.update(|state| state.server_seq += 1);
        let before = host.snapshot().server_seq;

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host.update(|_| panic!("a handler died mid-derivation"));
        }));
        assert!(panicked.is_err());

        assert_eq!(
            host.snapshot().server_seq,
            before,
            "the last completed state stands"
        );
        host.update(|state| state.server_seq += 1);
        assert_eq!(
            host.snapshot().server_seq,
            before + 1,
            "the host keeps serving"
        );
    }
}
