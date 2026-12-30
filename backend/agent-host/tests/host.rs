// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const ROOT: &str = "ahp-root://";

struct Client {
    write: tokio::net::unix::OwnedWriteHalf,
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    next_id: u64,

    pending: std::collections::VecDeque<Value>,
}

impl Client {
    async fn connect(host: Arc<agent_host::server::Host>) -> Client {
        let (ours, theirs) = UnixStream::pair().expect("socketpair");
        tokio::spawn(host.serve_stream(theirs));
        let (read, write) = ours.into_split();
        Client {
            write,
            lines: BufReader::new(read).lines(),
            next_id: 0,
            pending: std::collections::VecDeque::new(),
        }
    }

    async fn send_raw(&mut self, value: Value) {
        self.write
            .write_all(format!("{value}\n").as_bytes())
            .await
            .expect("send");
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send_raw(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let line = self.lines.next_line().await.expect("read").expect("open");
            let message: Value = serde_json::from_str(&line).expect("json");
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                assert!(
                    message.get("error").is_none(),
                    "request {method} failed: {message}"
                );
                return message["result"].clone();
            }
            self.pending.push_back(message);
        }
    }

    async fn request_any(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send_raw(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let line = self.lines.next_line().await.expect("read").expect("open");
            let message: Value = serde_json::from_str(&line).expect("json");
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return message;
            }
            self.pending.push_back(message);
        }
    }

    async fn response_for(&mut self, id: u64) -> Value {
        loop {
            let line = self.lines.next_line().await.expect("read").expect("open");
            let message: Value = serde_json::from_str(&line).expect("json");
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return message;
            }
            self.pending.push_back(message);
        }
    }

    async fn dispatch(&mut self, channel: &str, action: Value) {
        self.send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "clientSeq": 1, "action": action},
        }))
        .await;
    }

    /// The next action of the channel, as a client folds them: an
    /// envelope with a `rejectionReason` is applied by nobody.
    async fn next_action(&mut self, channel: &str) -> Value {
        loop {
            let envelope = self.next_envelope(channel).await;
            if envelope.get("rejectionReason").is_none() {
                return envelope["action"].clone();
            }
        }
    }

    /// The next envelope of the channel, whole: the action with its
    /// `origin` and `rejectionReason`.
    async fn next_envelope(&mut self, channel: &str) -> Value {
        while let Some(message) = self.pending.pop_front() {
            if message["method"] == "action" && message["params"]["channel"] == channel {
                return message["params"].clone();
            }
        }
        loop {
            let line = self.lines.next_line().await.expect("read").expect("open");
            let message: Value = serde_json::from_str(&line).expect("json");
            if std::env::var("HIHOST_TEST_TRACE").is_ok() {
                eprintln!("<< {message}");
            }
            if message["method"] == "action" && message["params"]["channel"] == channel {
                return message["params"].clone();
            }
        }
    }

    async fn dispatch_as(&mut self, channel: &str, client_seq: u64, action: Value) {
        self.send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "clientSeq": client_seq, "action": action},
        }))
        .await;
    }

    async fn next_notification(&mut self, method: &str) -> Value {
        while let Some(message) = self.pending.pop_front() {
            if message["method"] == method {
                return message["params"].clone();
            }
        }
        loop {
            let line = self.lines.next_line().await.expect("read").expect("open");
            let message: Value = serde_json::from_str(&line).expect("json");
            if message["method"] == method {
                return message["params"].clone();
            }
        }
    }

    async fn actions_until(&mut self, channel: &str, terminal: &str) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let action = self.next_action(channel).await;
            let kind = action["type"].as_str().unwrap_or_default().to_owned();
            seen.push(action);
            if kind == terminal {
                return seen;
            }
        }
    }
}

fn host_at(dir: &Path) -> Arc<agent_host::server::Host> {
    agent_host::server::Host::new(config_at(dir))
}

fn config_at(dir: &Path) -> agent_host::server::HostConfig {
    agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir),
        codex_binary: "false".to_owned(),
        claude_home: dir.join("dot-claude"),
        codex_home: dir.join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: None,
        fsp_data_dir: dir.join("fsp"),
        ceh: None,
    }
}

async fn open_session(client: &mut Client, dir: &Path) -> (String, String) {
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/test-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [format!("file://{}", dir.display())],
                "config": {"isolation": "folder"},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    client.request("subscribe", json!({"channel": chat})).await;
    (session, chat)
}

fn codex_host_at(dir: &Path) -> Arc<agent_host::server::Host> {
    agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        data_dir: dir.join("codex-data"),
        claude_binary: "false".to_owned(),
        codex_binary: agent_host::testing::fake_codex_command(dir),
        claude_home: dir.join("dot-claude"),
        codex_home: dir.join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: None,
        ..agent_host::server::HostConfig::default()
    })
}

async fn open_codex_session(client: &mut Client, dir: &Path) -> (String, String) {
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/codex-test-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "codex",
                "workingDirectories": [format!("file://{}", dir.display())],
                "config": {"permissionMode": "default"},
                "model": {"id": "gpt-5.6-terra", "config": {"thinkingLevel": "high"}},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    client.request("subscribe", json!({"channel": chat})).await;
    (session, chat)
}

#[tokio::test]
async fn an_annotations_attachment_expands_into_the_prompt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;
    let channel = format!("{session}/annotations");
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let file = format!("file://{}/src/main.rs", dir.path().display());
    client
        .dispatch(
            &channel,
            annotation_set(&session, "a-1", &file, "why unwrap?"),
        )
        .await;
    client.next_action(&channel).await;
    client
        .dispatch(
            &channel,
            annotation_set(&session, "a-2", &file, "rename this"),
        )
        .await;
    client.next_action(&channel).await;

    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnStarted",
                "turnId": "t-review",
                "startedAt": "2026-08-19T12:00:00.000Z",
                "message": {
                    "text": "echo-prompt: address the attached review comment.",
                    "origin": {"kind": "user"},
                    "attachments": [{
                        "type": "annotations",
                        "label": "1 review comment",
                        "resource": channel,
                        "annotationIds": ["a-1"],
                    }],
                },
            }),
        )
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;

    assert_eq!(
        actions[0]["message"]["text"], "echo-prompt: address the attached review comment.",
        "{:?}",
        actions[0]
    );
    let prompt: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert!(prompt.contains("<review-comments>"), "{prompt}");
    assert!(prompt.contains("why unwrap?"), "{prompt}");
    assert!(prompt.contains("src/main.rs"), "{prompt}");
    assert!(prompt.contains("line 2"), "{prompt}");
    assert!(prompt.contains("[user]"), "{prompt}");
    assert!(
        !prompt.contains("rename this"),
        "unreferenced annotations stay out: {prompt}"
    );
}

fn turn_started(turn: &str, text: &str) -> Value {
    json!({
        "type": "chat/turnStarted",
        "turnId": turn,
        "startedAt": "2026-08-13T12:00:00.000Z",
        "message": {"text": text, "origin": {"kind": "user"}},
    })
}

#[tokio::test]
async fn a_turn_streams_through_the_fake_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let kinds: Vec<&str> = actions
        .iter()
        .map(|action| action["type"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(kinds[0], "chat/turnStarted", "{kinds:?}");
    assert!(kinds.contains(&"chat/responsePart"), "{kinds:?}");
    assert!(kinds.contains(&"chat/delta"), "{kinds:?}");
    assert!(kinds.contains(&"chat/usage"), "{kinds:?}");
    let text: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert_eq!(text, "OK");

    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let turns = snapshot["snapshot"]["state"]["turns"]
        .as_array()
        .expect("turns");
    assert_eq!(turns.len(), 1, "one folded turn");
}

#[tokio::test]
async fn the_session_summary_tracks_turn_activity_and_reads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;
    client.request("subscribe", json!({"channel": ROOT})).await;

    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    let changed = client.next_notification("root/sessionSummaryChanged").await;
    assert_eq!(changed["session"], session, "{changed}");
    let status = changed["changes"]["status"].as_u64().expect("status");
    assert_eq!(status & 8, 8, "the turn runs: {changed}");
    assert_eq!(status & 32, 0, "new content is unread: {changed}");
    assert!(changed["changes"]["modifiedAt"].is_string(), "{changed}");
    let retitled = client.next_notification("root/sessionSummaryChanged").await;
    assert_eq!(retitled["changes"]["title"], "hello", "{retitled}");

    client.actions_until(&chat, "chat/turnComplete").await;
    let changed = client.next_notification("root/sessionSummaryChanged").await;
    let status = changed["changes"]["status"].as_u64().expect("status");
    assert_eq!(status & 8, 0, "the turn ended: {changed}");
    assert_eq!(status & 1, 1, "idle again: {changed}");
    assert_eq!(status & 32, 0, "still unread: {changed}");

    let list = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let held = list["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["resource"] == session))
        .expect("the session is listed");
    assert_eq!(held["status"].as_u64(), Some(status), "{held}");

    client
        .dispatch(
            &session,
            json!({"type": "session/isReadChanged", "isRead": true}),
        )
        .await;
    let changed = client.next_notification("root/sessionSummaryChanged").await;
    let status = changed["changes"]["status"].as_u64().expect("status");
    assert_eq!(status & 32, 32, "viewing marks it read: {changed}");
    assert_eq!(status & 1, 1, "{changed}");
}

#[tokio::test]
async fn codex_streams_natively_and_resumes_its_thread() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = codex_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, chat) = open_codex_session(&mut client, dir.path()).await;

    let root = client.request("subscribe", json!({"channel": ROOT})).await;
    let codex = root["snapshot"]["state"]["agents"]
        .as_array()
        .and_then(|agents| agents.iter().find(|agent| agent["provider"] == "codex"))
        .expect("Codex card");
    assert_eq!(codex["displayName"], "Codex");
    let astra = codex["models"]
        .as_array()
        .and_then(|models| models.iter().find(|model| model["id"] == "gpt-6-astra"))
        .expect("GPT-6 Astra model");
    assert_eq!(astra["name"], "GPT-6 Astra");
    assert_eq!(
        astra["configSchema"]["properties"]["thinkingLevel"]["enum"],
        json!(["low", "medium", "high", "xhigh", "max", "ultra"])
    );

    client
        .dispatch(&chat, turn_started("codex-1", "hello"))
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let kinds: Vec<&str> = actions
        .iter()
        .map(|action| action["type"].as_str().unwrap_or_default())
        .collect();
    assert!(kinds.contains(&"chat/responsePart"), "{kinds:?}");
    assert!(kinds.contains(&"chat/delta"), "{kinds:?}");
    assert!(kinds.contains(&"chat/usage"), "{kinds:?}");
    let text: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert_eq!(text, "OK");

    let reborn = codex_host_at(dir.path());
    let mut client = Client::connect(reborn).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test-2"}),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    assert_eq!(listed["items"][0]["resource"], session, "{listed}");
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let resumed_chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("resumed chat");
    client
        .request("subscribe", json!({"channel": resumed_chat}))
        .await;
    client
        .dispatch(resumed_chat, turn_started("codex-2", "hello again"))
        .await;
    client
        .actions_until(resumed_chat, "chat/turnComplete")
        .await;

    let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("codex-log.jsonl"))
        .expect("codex request log")
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    assert!(
        requests
            .iter()
            .any(|request| request["method"] == "thread/start"),
        "{requests:?}"
    );
    let resume = requests
        .iter()
        .find(|request| request["method"] == "thread/resume")
        .expect("thread/resume after host restart");
    assert_eq!(resume["params"]["threadId"], "codex-thread-1");
    let turn = requests
        .iter()
        .find(|request| request["method"] == "turn/start")
        .expect("turn/start");
    assert_eq!(turn["params"]["model"], "gpt-5.6-terra");
    assert_eq!(turn["params"]["effort"], "high");
    assert_eq!(turn["params"]["sandboxPolicy"]["type"], "workspaceWrite");
}

/// The model combo is a TREE, harness → model: a pick from the other
/// provider's branch rides the message and re-homes the session — the
/// transcript stays, the provider-side conversation starts over.
#[tokio::test]
async fn a_model_pick_from_the_other_harness_switches_provider() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Both harnesses live, and the DEFAULT agent cards name their
    // models — the flip resolves the picked id to its provider there.
    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        data_dir: dir.path().join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir.path()),
        codex_binary: agent_host::testing::fake_codex_command(dir.path()),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: None,
        ..agent_host::server::HostConfig::default()
    });
    let mut client = Client::connect(host).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;

    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    client.actions_until(&chat, "chat/turnComplete").await;

    let spawns = || -> Vec<Value> {
        std::fs::read_to_string(dir.path().join("spawn-log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("spawn log json"))
            .collect()
    };
    let argv = |spawn: &Value| -> Vec<String> {
        spawn["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .map(|arg| arg.as_str().unwrap_or_default().to_owned())
            .collect()
    };
    let log = spawns();
    assert_eq!(log.len(), 1, "claude spoke first");
    let first = argv(&log[0]);
    let born_id = first
        .windows(2)
        .find(|pair| pair[0] == "--session-id")
        .map(|pair| pair[1].clone())
        .expect("the first spawn mints a session id");

    // A codex model crosses the tree: the session re-homes on codex.
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnStarted",
                "turnId": "t-2",
                "startedAt": "2026-11-05T12:00:00.000Z",
                "message": {
                    "text": "hello",
                    "origin": {"kind": "user"},
                    "model": {"id": "gpt-5.6-terra", "config": {"thinkingLevel": "high"}},
                },
            }),
        )
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("codex-log.jsonl"))
        .expect("codex request log")
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    assert!(
        requests
            .iter()
            .any(|request| request["method"] == "thread/start"),
        "codex starts a FRESH thread: {requests:?}"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request["method"] == "thread/resume"),
        "nothing of claude's to resume: {requests:?}"
    );
    let turn = requests
        .iter()
        .find(|request| request["method"] == "turn/start")
        .expect("turn/start");
    assert_eq!(turn["params"]["model"], "gpt-5.6-terra");
    assert_eq!(turn["params"]["effort"], "high");
    assert_eq!(spawns().len(), 1, "claude was not consulted");

    let manifest_of = || -> Value {
        let sessions_dir = dir.path().join("data").join("sessions");
        let path = std::fs::read_dir(&sessions_dir)
            .expect("sessions dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("session.json"))
            .find(|path| path.exists())
            .expect("a persisted manifest");
        serde_json::from_str(&std::fs::read_to_string(path).expect("manifest read"))
            .expect("manifest json")
    };
    let manifest = manifest_of();
    assert_eq!(manifest["provider"], "codex");
    assert_eq!(manifest["model"], "gpt-5.6-terra");

    // And back: a claude model returns the session home — on a fresh
    // claude conversation, never a resume of the pre-flip one.
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnStarted",
                "turnId": "t-3",
                "startedAt": "2026-11-05T12:01:00.000Z",
                "message": {
                    "text": "hello again",
                    "origin": {"kind": "user"},
                    "model": {"id": "claude-fable-5-2", "config": {"thinkingLevel": "low"}},
                },
            }),
        )
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns();
    assert_eq!(log.len(), 2, "claude speaks again");
    let back = argv(&log[1]);
    assert!(
        back.windows(2)
            .any(|pair| pair == ["--model", "claude-fable-5-2"]),
        "{back:?}"
    );
    assert!(
        !back.iter().any(|arg| arg.starts_with("--resume")),
        "a fresh conversation, not a resume: {back:?}"
    );
    let reborn_id = back
        .windows(2)
        .find(|pair| pair[0] == "--session-id")
        .map(|pair| pair[1].clone())
        .expect("the return spawn minted its own id");
    assert_ne!(
        reborn_id, born_id,
        "the pre-flip claude id is spent — the return mints a new one"
    );
    let manifest = manifest_of();
    assert_eq!(manifest["provider"], "claude");
    assert_eq!(manifest["model"], "claude-fable-5-2");
    let _ = session;
}

#[tokio::test]
async fn codex_approval_round_trips() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = codex_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_codex_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("codex-perm", "ask permission"))
        .await;
    let actions = client.actions_until(&chat, "chat/toolCallReady").await;
    let ready = actions.last().expect("permission card");
    assert_eq!(ready["toolCallId"], "cmd-1");
    assert!(ready["confirmed"].is_null(), "{ready}");
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/toolCallConfirmed",
                "turnId": "codex-perm",
                "toolCallId": "cmd-1",
                "approved": true,
                "confirmed": "user-action",
                "selectedOptionId": "allow",
            }),
        )
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert!(
        actions
            .iter()
            .any(|action| action["type"] == "chat/toolCallComplete"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn codex_cancel_interrupts_and_releases_the_next_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = codex_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_codex_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("codex-park", "park here"))
        .await;
    loop {
        let action = client.next_action(&chat).await;
        if action["type"] == "chat/delta" {
            break;
        }
    }
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnCancelled",
                "turnId": "codex-park",
                "duration": 0,
            }),
        )
        .await;
    let action = client.next_action(&chat).await;
    assert_eq!(action["type"], "chat/turnCancelled", "{action}");

    client
        .dispatch(&chat, turn_started("codex-after", "hello"))
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(actions[0]["type"], "chat/turnStarted", "{actions:?}");
    assert!(
        actions
            .iter()
            .all(|action| action["type"] != "chat/turnCancelled"),
        "no stray cancel: {actions:?}"
    );
}

#[tokio::test]
async fn terminal_codex_threads_list_backfill_and_resume() {
    let dir = tempfile::tempdir().expect("tempdir");
    let native = "019f0eb0-8444-7383-ba6e-628509b1c33e";
    let sessions = dir.path().join("dot-codex/sessions/2026/08/31");
    std::fs::create_dir_all(&sessions).expect("codex sessions");
    std::fs::write(
        sessions.join(format!("rollout-2026-08-31T10-00-00-{native}.jsonl")),
        format!(
            concat!(
                r#"{{"timestamp":"2026-08-31T10:00:00Z","type":"session_meta","payload":{{"id":"{}","cwd":"{}","source":"cli"}}}}"#,
                "\n",
                r#"{{"timestamp":"2026-08-31T10:00:01Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"<environment_context>injected</environment_context>"}}]}}}}"#,
                "\n",
                r#"{{"timestamp":"2026-08-31T10:00:02Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"repair the parser"}}]}}}}"#,
                "\n",
                r#"{{"timestamp":"2026-08-31T10:00:03Z","type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Parser repaired."}}]}}}}"#,
                "\n",
            ),
            native,
            dir.path().display(),
        ),
    )
    .expect("codex transcript");

    let host = codex_host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let row = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["provider"] == "codex")
        .expect("terminal Codex thread");
    assert_eq!(row["title"], "repair the parser");
    let session = format!("ahp-session:/codex-{native}");
    assert_eq!(row["resource"], session);

    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let turns = snapshot["snapshot"]["state"]["turns"]
        .as_array()
        .expect("turns");
    assert_eq!(turns.len(), 1, "backfilled turn: {turns:?}");
    assert_eq!(turns[0]["message"]["text"], "repair the parser");

    client
        .dispatch(&chat, turn_started("codex-resumed", "continue"))
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("codex-log.jsonl"))
        .expect("codex request log")
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let resume = requests
        .iter()
        .find(|request| request["method"] == "thread/resume")
        .expect("the terminal thread resumed");
    assert_eq!(resume["params"]["threadId"], native);
}

#[tokio::test]
async fn restart_replays_the_transcript() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;
    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    client.actions_until(&chat, "chat/turnComplete").await;

    let reborn = host_at(dir.path());
    let mut client = Client::connect(reborn).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    assert_eq!(listed["items"][0]["resource"], session, "{listed}");
    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let turns = snapshot["snapshot"]["state"]["turns"]
        .as_array()
        .expect("turns");
    assert_eq!(turns.len(), 1, "the transcript survived the restart");
}

#[tokio::test]
async fn a_permission_ask_round_trips() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-perm", "ask permission first"))
        .await;

    let actions = client.actions_until(&chat, "chat/toolCallReady").await;
    let ready = actions.last().expect("ready");
    assert_eq!(ready["toolCallId"], "t1");
    assert!(ready["confirmed"].is_null(), "pending, not auto");
    let options = ready["options"].as_array().expect("options");
    assert!(options.len() >= 2, "approve + deny at least");

    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/toolCallConfirmed",
                "turnId": "t-perm",
                "toolCallId": "t1",
                "approved": true,
                "confirmed": "user-action",
                "selectedOptionId": "allow",
            }),
        )
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let kinds: Vec<&str> = actions
        .iter()
        .map(|action| action["type"].as_str().unwrap_or_default())
        .collect();
    assert!(kinds.contains(&"chat/toolCallConfirmed"), "{kinds:?}");
    assert!(kinds.contains(&"chat/toolCallComplete"), "{kinds:?}");
}

/// AskUserQuestion is not a permission gate: the card shows the
/// question and its choices, and the chosen label travels back as
/// `updatedInput.answers` — an allow without it counts as a refusal.
#[tokio::test]
async fn a_question_offers_its_options_and_returns_the_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-question", "question time"))
        .await;
    let actions = client.actions_until(&chat, "chat/toolCallReady").await;
    let ready = actions.last().expect("question card");
    assert_eq!(ready["toolCallId"], "q1");
    assert!(
        ready["toolInput"].is_null(),
        "the question, not raw JSON: {ready}"
    );
    let rendered = ready.to_string();
    assert!(rendered.contains("Which color?"), "{ready}");
    assert!(rendered.contains("Color"), "{ready}");
    let options = ready["options"].as_array().expect("options");
    let labels: Vec<&str> = options
        .iter()
        .filter_map(|option| option["label"].as_str())
        .collect();
    assert_eq!(&labels[..2], &["Red", "Blue"], "{options:?}");

    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/toolCallConfirmed",
                "turnId": "t-question",
                "toolCallId": "q1",
                "approved": true,
                "confirmed": "user-action",
                "selectedOptionId": "answer:1",
            }),
        )
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let text: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert_eq!(text, "answered: Blue", "the chosen label reached the CLI");
}

/// A question waits for a person, and a person may be away: after
/// the host's patience the question is declined as the user would
/// decline it, and the turn goes on.
#[tokio::test]
async fn an_unanswered_question_is_declined_and_the_turn_goes_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    host.set_question_patience(std::time::Duration::from_millis(200));
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-question", "question time"))
        .await;
    client.actions_until(&chat, "chat/toolCallReady").await;

    // Nobody answers.
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let confirmed = actions
        .iter()
        .find(|action| action["type"] == "chat/toolCallConfirmed")
        .expect("the host declined the question");
    assert_eq!(confirmed["toolCallId"], "q1");
    assert_eq!(confirmed["approved"], false, "{confirmed}");
    let text: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert_eq!(text, "refused", "the CLI heard the refusal and went on");
}

#[tokio::test]
async fn cancel_interrupts_a_parked_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-park", "park here"))
        .await;

    loop {
        let action = client.next_action(&chat).await;
        if action["type"] == "chat/delta" {
            break;
        }
    }

    client
        .dispatch(
            &chat,
            json!({"type": "chat/turnCancelled", "turnId": "t-park", "duration": 0}),
        )
        .await;
    let action = client.next_action(&chat).await;
    assert_eq!(action["type"], "chat/turnCancelled", "{action}");

    client
        .dispatch(&chat, turn_started("t-after", "hello"))
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(actions[0]["type"], "chat/turnStarted", "{actions:?}");
    assert!(
        actions.iter().all(|a| a["type"] != "chat/turnCancelled"),
        "no stray cancel: {actions:?}"
    );
}

#[tokio::test]
async fn the_queue_drains_on_natural_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-slow", "slow reply please"))
        .await;
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/pendingMessageSet",
                "kind": "queued",
                "id": "q-1",
                "message": {"text": "hello", "origin": {"kind": "user"}},
            }),
        )
        .await;

    let mut actions = client.actions_until(&chat, "chat/turnComplete").await;
    let second = client.actions_until(&chat, "chat/turnComplete").await;
    actions.extend(second);
    let kinds: Vec<String> = actions
        .iter()
        .map(|action| action["type"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(
        kinds.contains(&"chat/pendingMessageRemoved".to_owned()),
        "{kinds:?}"
    );
    let drained = actions
        .iter()
        .find(|action| action["type"] == "chat/turnStarted" && action["queuedMessageId"] == "q-1")
        .expect("the queued prompt became a turn");
    assert_eq!(drained["message"]["text"], "hello");
}

/// Park a turn in the fake CLI (it streams one delta, then waits for an
/// interrupt) and return once that delta has been seen.
async fn park_a_turn(client: &mut Client, chat: &str, turn: &str) {
    client.dispatch(chat, turn_started(turn, "park here")).await;
    loop {
        if client.next_action(chat).await["type"] == "chat/delta" {
            break;
        }
    }
}

async fn stop_the_turn(client: &mut Client, chat: &str, turn: &str) {
    client
        .dispatch(
            chat,
            json!({"type": "chat/turnCancelled", "turnId": turn, "duration": 0}),
        )
        .await;
    let action = client.next_action(chat).await;
    assert_eq!(action["type"], "chat/turnCancelled", "{action}");
    assert_eq!(action["turnId"], turn, "{action}");
}

/// The screenshot bug: a review-comment send dispatched `chat/turnStarted`
/// while a turn was live. The host wrote a second prompt into the CLI, which
/// folded it into the running turn and answered both with ONE `result` —
/// from then on every reply landed on the previous turn's id, a turn the
/// client had already cancelled, and the chat went silent while Claude kept
/// working. One live turn per chat: the second prompt is the spec's queued
/// message, and the next prompt is answered as ITSELF.
#[tokio::test]
async fn a_turn_started_while_one_is_live_is_queued_not_prompted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    park_a_turn(&mut client, &chat, "t-park").await;

    client
        .dispatch(&chat, turn_started("t-second", "hello"))
        .await;
    let queued = client.next_action(&chat).await;
    assert_eq!(queued["type"], "chat/pendingMessageSet", "{queued}");
    assert_eq!(queued["kind"], "queued", "{queued}");
    assert_eq!(queued["id"], "t-second", "{queued}");
    assert_eq!(queued["message"]["text"], "hello", "{queued}");

    // Stop leaves the queue paused; the next prompt is its own turn.
    stop_the_turn(&mut client, &chat, "t-park").await;
    client.dispatch(&chat, turn_started("t-after", "hi")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(actions[0]["type"], "chat/turnStarted", "{actions:?}");
    assert!(
        actions.iter().all(|action| action["turnId"] == "t-after"),
        "every reply lands on the turn it answers: {actions:?}"
    );
    let text: String = actions
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert_eq!(text, "OK");

    // Natural completion drains the held prompt, as a turn of its own.
    let drained = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(
        drained[0]["type"], "chat/pendingMessageRemoved",
        "{drained:?}"
    );
    assert_eq!(drained[0]["id"], "t-second", "{drained:?}");
    assert_eq!(drained[1]["type"], "chat/turnStarted", "{drained:?}");
    assert_eq!(drained[1]["queuedMessageId"], "t-second", "{drained:?}");
    assert_eq!(drained[1]["message"]["text"], "hello", "{drained:?}");
    let turn = drained[1]["turnId"].clone();
    assert!(
        drained[2..].iter().all(|action| action["turnId"] == turn),
        "{drained:?}"
    );
}

/// A review sent mid-flight keeps its comments: the queue drains it with
/// the annotations expanded into the prompt, exactly as a direct start.
#[tokio::test]
async fn a_queued_review_drains_with_its_comments_expanded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;
    let channel = format!("{session}/annotations");
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let file = format!("file://{}/src/main.rs", dir.path().display());
    client
        .dispatch(
            &channel,
            annotation_set(&session, "a-1", &file, "why unwrap?"),
        )
        .await;
    client.next_action(&channel).await;

    park_a_turn(&mut client, &chat, "t-park").await;
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnStarted",
                "turnId": "t-review",
                "startedAt": "2026-08-19T12:00:00.000Z",
                "message": {
                    "text": "echo-prompt: address the attached review comment.",
                    "origin": {"kind": "user"},
                    "attachments": [{
                        "type": "annotations",
                        "label": "1 review comment",
                        "resource": channel,
                        "annotationIds": ["a-1"],
                    }],
                },
            }),
        )
        .await;
    let queued = client.next_action(&chat).await;
    assert_eq!(queued["type"], "chat/pendingMessageSet", "{queued}");
    assert_eq!(queued["id"], "t-review", "{queued}");

    stop_the_turn(&mut client, &chat, "t-park").await;
    client
        .dispatch(&chat, turn_started("t-plain", "hello"))
        .await;
    let plain = client.actions_until(&chat, "chat/turnComplete").await;
    assert!(
        plain.iter().all(|action| action["turnId"] == "t-plain"),
        "{plain:?}"
    );

    let drained = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(drained[1]["type"], "chat/turnStarted", "{drained:?}");
    assert_eq!(drained[1]["queuedMessageId"], "t-review", "{drained:?}");
    let prompt: String = drained
        .iter()
        .filter(|action| action["type"] == "chat/delta")
        .filter_map(|action| action["content"].as_str())
        .collect();
    assert!(prompt.contains("<review-comments>"), "{prompt}");
    assert!(prompt.contains("why unwrap?"), "{prompt}");
}

/// A cancel NAMING a queued message removes that entry — the agent never
/// saw the id, there is nothing to interrupt, and the prompt must not
/// fire at the next natural completion.
#[tokio::test]
async fn cancelling_a_queued_id_removes_it_from_the_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    park_a_turn(&mut client, &chat, "t-park").await;
    client
        .dispatch(&chat, turn_started("t-queued", "hello"))
        .await;
    let queued = client.next_action(&chat).await;
    assert_eq!(queued["type"], "chat/pendingMessageSet", "{queued}");

    client
        .dispatch(
            &chat,
            json!({"type": "chat/turnCancelled", "turnId": "t-queued", "duration": 0}),
        )
        .await;
    let removed = client.next_action(&chat).await;
    assert_eq!(removed["type"], "chat/pendingMessageRemoved", "{removed}");
    assert_eq!(removed["id"], "t-queued", "{removed}");

    // The parked turn was untouched; end it and complete another turn —
    // nothing drains behind it.
    stop_the_turn(&mut client, &chat, "t-park").await;
    client.dispatch(&chat, turn_started("t-after", "hi")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert!(
        actions.iter().all(|action| action["turnId"] == "t-after"),
        "{actions:?}"
    );
    client.dispatch(&chat, turn_started("t-probe", "hi")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(
        actions[0]["type"], "chat/turnStarted",
        "the probe starts itself — no stale drain first: {actions:?}"
    );
    assert!(
        actions.iter().all(|action| action["turnId"] == "t-probe"),
        "{actions:?}"
    );
}

/// An ERRORED turn strands the queue — the held prompts would fire at a
/// broken agent one per later completion — so the error purges it.
#[tokio::test]
async fn an_error_purges_the_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-die", "die-now"))
        .await;
    client
        .dispatch(&chat, turn_started("t-queued", "hello"))
        .await;
    let mut saw_removed = false;
    loop {
        let action = client.next_action(&chat).await;
        if action["type"] == "chat/pendingMessageRemoved" {
            assert_eq!(action["id"], "t-queued", "{action}");
            saw_removed = true;
        }
        if action["type"] == "chat/error" || action["type"] == "chat/turnCancelled" {
            break;
        }
    }
    if !saw_removed {
        let action = client.next_action(&chat).await;
        assert_eq!(action["type"], "chat/pendingMessageRemoved", "{action}");
        assert_eq!(action["id"], "t-queued", "{action}");
    }
}

/// Queued messages replayed from the log never drain — their expanded
/// prompts died with the previous process — so a restart drops them.
#[tokio::test]
async fn restart_drops_the_replayed_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;
    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/pendingMessageSet",
                "kind": "queued",
                "id": "q-stale",
                "message": {"text": "hello", "origin": {"kind": "user"}},
            }),
        )
        .await;
    client.next_action(&chat).await;

    let reborn = host_at(dir.path());
    let mut client = Client::connect(reborn).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let queue = &snapshot["snapshot"]["state"]["queuedMessages"];
    assert!(
        queue.is_null() || queue.as_array().is_some_and(Vec::is_empty),
        "the stale queue did not survive the restart: {queue}"
    );
}

/// `chat/turnCancelled` cancels the turn it NAMES. A stale id (a turn the
/// agent never ran) must not interrupt the live turn — the proof is that a
/// prompt sent right after still finds the turn live and gets queued.
#[tokio::test]
async fn cancelling_a_turn_that_is_not_live_leaves_the_live_one_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    park_a_turn(&mut client, &chat, "t-park").await;
    stop_the_turn(&mut client, &chat, "t-ghost").await;

    client
        .dispatch(&chat, turn_started("t-probe", "hello"))
        .await;
    let probe = client.next_action(&chat).await;
    assert_eq!(
        probe["type"], "chat/pendingMessageSet",
        "the parked turn is still live, so the probe queues: {probe}"
    );

    stop_the_turn(&mut client, &chat, "t-park").await;
    client.dispatch(&chat, turn_started("t-after", "hi")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert!(
        actions.iter().all(|action| action["turnId"] == "t-after"),
        "{actions:?}"
    );
    let drained = client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(drained[1]["queuedMessageId"], "t-probe", "{drained:?}");
}

#[tokio::test]
async fn a_watch_reports_external_writes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let watched = dir.path().join("watched");
    std::fs::create_dir_all(&watched).expect("watched dir");
    let created = client
        .request(
            "createResourceWatch",
            json!({
                "channel": session,
                "uri": format!("file://{}", watched.display()),
            }),
        )
        .await;
    let channel = created["channel"]
        .as_str()
        .expect("watch channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    std::fs::write(watched.join("a.txt"), "hello").expect("external write");
    let action = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        client.next_action(&channel),
    )
    .await
    .expect("the watch fired");
    assert_eq!(action["type"], "resourceWatch/changed", "{action}");
}

#[tokio::test]
async fn host_emitted_uris_round_trip_literal_escape_query_and_fragment_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let watched = dir.path().join("watched");
    std::fs::create_dir_all(&watched).expect("watched dir");
    let created = client
        .request(
            "createResourceWatch",
            json!({"channel": session, "uri": format!("file://{}", watched.display())}),
        )
        .await;
    let channel = created["channel"]
        .as_str()
        .expect("watch channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    // A decoy whose name is what a naive decode of the first file yields.
    std::fs::write(watched.join("report final.txt"), "decoy").expect("decoy");
    let literal = [
        ("report%20final.txt", "report%2520final.txt", "percent"),
        ("q?.txt", "q%3F.txt", "question"),
        ("h#1.txt", "h%231.txt", "hash"),
    ];
    for (name, _, content) in literal {
        std::fs::write(watched.join(name), content).expect(name);
    }

    // Collect the uris the host emits until every literal name has shown up.
    let mut emitted: Vec<String> = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while literal
        .iter()
        .any(|(_, encoded, _)| !emitted.iter().any(|uri| uri.ends_with(encoded)))
    {
        let action = tokio::time::timeout_at(deadline, client.next_action(&channel))
            .await
            .unwrap_or_else(|_| panic!("the watch reported every file; saw {emitted:?}"));
        for item in action["changes"]["items"].as_array().into_iter().flatten() {
            if let Some(uri) = item["uri"].as_str() {
                emitted.push(uri.to_owned());
            }
        }
    }

    // Each emitted uri, handed straight back, opens the literal file.
    for (name, encoded, content) in literal {
        let uri = emitted
            .iter()
            .find(|uri| uri.ends_with(encoded))
            .unwrap_or_else(|| panic!("{name} emitted as …/{encoded}"));
        let read = client
            .request("resourceRead", json!({"channel": session, "uri": uri}))
            .await;
        assert_eq!(read["data"], content, "{name} via {uri}");
    }
}

#[tokio::test]
async fn create_only_writes_refuse_an_existing_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let target = dir.path().join("fresh.txt");
    client
        .request(
            "resourceWrite",
            json!({
                "channel": session,
                "uri": format!("file://{}", target.display()),
                "data": "first\n", "encoding": "utf-8", "createOnly": true,
            }),
        )
        .await;
    assert_eq!(
        std::fs::read_to_string(&target).expect("created"),
        "first\n"
    );

    let refused = client
        .request_any(
            "resourceWrite",
            json!({
                "channel": session,
                "uri": format!("file://{}", target.display()),
                "data": "second\n", "encoding": "utf-8", "createOnly": true,
            }),
        )
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    assert_eq!(std::fs::read_to_string(&target).expect("kept"), "first\n");
}

#[tokio::test]
async fn resource_methods_decode_percent_encoded_uris() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let folder = dir.path().join("my docs");
    std::fs::create_dir(&folder).expect("folder");
    let encoded = |path: &Path| format!("file://{}", path.display()).replace(' ', "%20");

    let spaced = folder.join("a b.txt");
    client
        .request(
            "resourceWrite",
            json!({
                "channel": session, "uri": encoded(&spaced),
                "data": "spaced\n", "encoding": "utf-8",
            }),
        )
        .await;
    assert_eq!(
        std::fs::read_to_string(&spaced).expect("written at the decoded path"),
        "spaced\n"
    );

    let read = client
        .request(
            "resourceRead",
            json!({"channel": session, "uri": encoded(&spaced)}),
        )
        .await;
    assert_eq!(read["data"], "spaced\n");

    let listed = client
        .request(
            "resourceList",
            json!({"channel": session, "uri": encoded(&folder)}),
        )
        .await;
    assert_eq!(listed["entries"][0]["name"], "a b.txt", "{listed}");

    let moved = folder.join("c d.txt");
    client
        .request(
            "resourceMove",
            json!({
                "channel": session,
                "source": encoded(&spaced), "destination": encoded(&moved),
            }),
        )
        .await;
    assert!(!spaced.exists() && moved.exists());

    client
        .request(
            "resourceDelete",
            json!({"channel": session, "uri": encoded(&moved)}),
        )
        .await;
    assert!(!moved.exists());

    // A raw, unencoded space keeps working: the host emits such URIs itself.
    let raw = folder.join("raw name.txt");
    std::fs::write(&raw, "raw\n").expect("raw");
    let read = client
        .request(
            "resourceRead",
            json!({"channel": session, "uri": format!("file://{}", raw.display())}),
        )
        .await;
    assert_eq!(read["data"], "raw\n");
}

#[tokio::test]
async fn resource_delete_removes_files_and_recursive_trees() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let file = dir.path().join("doomed.txt");
    std::fs::write(&file, "bye").expect("file");
    client
        .request(
            "resourceDelete",
            json!({"channel": session, "uri": format!("file://{}", file.display())}),
        )
        .await;
    assert!(!file.exists());

    let tree = dir.path().join("nest");
    std::fs::create_dir_all(tree.join("deep")).expect("tree");
    std::fs::write(tree.join("deep").join("leaf.txt"), "leaf").expect("leaf");
    let refused = client
        .request_any(
            "resourceDelete",
            json!({"channel": session, "uri": format!("file://{}", tree.display())}),
        )
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    assert!(tree.exists());

    client
        .request(
            "resourceDelete",
            json!({
                "channel": session,
                "uri": format!("file://{}", tree.display()),
                "recursive": true,
            }),
        )
        .await;
    assert!(!tree.exists());
}

#[tokio::test]
async fn resource_mkdir_creates_parents_and_refuses_a_standing_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let made = dir.path().join("a").join("b");
    for _ in 0..2 {
        // The second ask finds the directory standing: a no-op success.
        client
            .request(
                "resourceMkdir",
                json!({"channel": session, "uri": format!("file://{}", made.display())}),
            )
            .await;
        assert!(made.is_dir(), "parents and all");
    }

    let file = dir.path().join("taken");
    std::fs::write(&file, "body").expect("a file");
    let refused = client
        .request_any(
            "resourceMkdir",
            json!({"channel": session, "uri": format!("file://{}", file.display())}),
        )
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    assert_eq!(std::fs::read_to_string(&file).expect("kept"), "body");
}

#[tokio::test]
async fn resource_move_renames_and_refuses_an_occupied_destination() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;

    let from = dir.path().join("a.txt");
    let to = dir.path().join("b.txt");
    std::fs::write(&from, "body").expect("source");
    client
        .request(
            "resourceMove",
            json!({
                "channel": session,
                "source": format!("file://{}", from.display()),
                "destination": format!("file://{}", to.display()),
                "failIfExists": true,
            }),
        )
        .await;
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(&to).expect("moved"), "body");

    std::fs::write(&from, "again").expect("source");
    let refused = client
        .request_any(
            "resourceMove",
            json!({
                "channel": session,
                "source": format!("file://{}", from.display()),
                "destination": format!("file://{}", to.display()),
                "failIfExists": true,
            }),
        )
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    assert_eq!(std::fs::read_to_string(&to).expect("kept"), "body");
}

#[tokio::test]
async fn a_file_edit_grows_diff_refs_served_by_resource_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch(&chat, turn_started("t-edit", "edit the file"))
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;

    let ready = actions
        .iter()
        .find(|action| action["type"] == "chat/toolCallReady")
        .expect("the auto-approved ready");
    let path = ready["invocationMessage"].as_str().expect("invocation");
    assert!(path.ends_with("edited.txt"), "{ready}");
    assert_eq!(ready["toolInput"], json!(path), "{ready}");
    let complete = actions
        .iter()
        .find(|action| action["type"] == "chat/toolCallComplete")
        .expect("the tool completed");
    let content = complete["result"]["content"]
        .as_array()
        .expect("result content");
    let edit = content
        .iter()
        .find(|entry| entry["type"] == "fileEdit")
        .unwrap_or_else(|| panic!("a fileEdit entry: {content:?}"));
    assert!(edit["before"].is_null(), "a fresh file has no before side");
    let stored = edit["after"]["content"]["uri"]
        .as_str()
        .unwrap_or_else(|| panic!("the after ref: {edit}"));
    assert!(stored.starts_with("ahp-content:/"), "{stored}");
    assert_eq!(edit["diff"]["added"], 2, "{edit}");

    let read = client
        .request("resourceRead", json!({"channel": chat, "uri": stored}))
        .await;
    assert_eq!(read["data"], "hello\nworld\n");
}

#[tokio::test]
async fn terminal_sessions_list_and_open_with_backfilled_turns() {
    let dir = tempfile::tempdir().expect("tempdir");

    let project = dir.path().join("dot-claude/projects/-tmp-demo");
    std::fs::create_dir_all(&project).expect("project dir");
    let native = "11111111-2222-4333-8444-555555555555";
    std::fs::write(
        project.join(format!("{native}.jsonl")),
        concat!(
            r#"{"type":"user","cwd":"/tmp/demo","message":{"role":"user","content":"fix the bug"},"uuid":"u1","timestamp":"2026-08-13T10:00:00Z"}"#, "
",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Found and fixed it."}]},"uuid":"a1"}"#, "
",
        ),
    )
    .expect("jsonl");

    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let row = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["title"] == "fix the bug")
        .expect("the terminal session listed");
    let session = row["resource"].as_str().expect("resource").to_owned();
    assert_eq!(session, format!("ahp-session:/{native}"));

    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let turns = snapshot["snapshot"]["state"]["turns"]
        .as_array()
        .expect("turns");
    assert_eq!(turns.len(), 1, "the backfilled turn");
    assert_eq!(turns[0]["message"]["text"], "fix the bug");
}

fn long_jsonl(dir: &Path, native: &str) {
    let project = dir.join("dot-claude/projects/-tmp-long");
    std::fs::create_dir_all(&project).expect("project dir");
    let mut lines = String::new();
    for index in 0..25 {
        lines.push_str(&format!(
            "{{\"type\":\"user\",\"cwd\":\"/tmp/long\",\"message\":{{\"role\":\"user\",\"content\":\"prompt {index}\"}},\"uuid\":\"u{index}\",\"timestamp\":\"2026-08-13T10:00:00Z\"}}\n"
        ));
        lines.push_str(&format!(
            "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"reply {index}\"}}]}},\"uuid\":\"a{index}\"}}\n"
        ));
    }
    std::fs::write(project.join(format!("{native}.jsonl")), lines).expect("jsonl");
}

#[tokio::test]
async fn fetch_turns_pages_the_history_to_exhaustion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let native = "22222222-3333-4444-8555-666666666666";
    long_jsonl(dir.path(), native);
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/{native}");
    client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = format!("ahp-chat:/{native}");
    let snapshot = client.request("subscribe", json!({"channel": chat})).await;
    let state = &snapshot["snapshot"]["state"];
    let turns = state["turns"].as_array().expect("turns");
    assert_eq!(turns.len(), 10, "the tail window");
    assert_eq!(
        turns[0]["message"]["text"], "prompt 15",
        "tail starts at 15"
    );
    let mut cursor = state["turnsNextCursor"]
        .as_str()
        .expect("older turns stand")
        .to_owned();

    let mut oldest;
    let mut pages = 0;
    loop {
        client
            .request("fetchTurns", json!({"channel": chat, "cursor": cursor}))
            .await;

        let action = client.next_action(&chat).await;
        assert_eq!(action["type"], "chat/turnsLoaded", "{action}");
        let turns = action["turns"].as_array().expect("page turns");
        assert!(!turns.is_empty());
        oldest = turns[0]["message"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        pages += 1;
        match action["turnsNextCursor"].as_str() {
            Some(next) => cursor = next.to_owned(),
            None => break,
        }
    }
    assert_eq!(pages, 2, "15 tail + 10 + 5");
    assert_eq!(oldest, "prompt 0", "the beginning arrived last");
}

#[tokio::test]
async fn a_second_subscribe_on_one_connection_is_the_same_subscription() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;
    // A second tap on the chat answers a snapshot again…
    let again = client.request("subscribe", json!({"channel": chat})).await;
    assert!(again["snapshot"]["state"].is_object(), "{again}");
    // …and another connection subscribes for itself.
    let mut other = Client::connect(Arc::clone(&host)).await;
    other
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "other"}),
        )
        .await;
    other.request("subscribe", json!({"channel": chat})).await;

    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    let count = |kind: &str| {
        actions
            .iter()
            .filter(|action| action["type"] == kind)
            .count()
    };
    assert_eq!(
        count("chat/turnStarted"),
        1,
        "the turn started twice: {actions:?}"
    );
    assert_eq!(count("chat/turnComplete"), 1);
    let theirs = other.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(
        theirs.len(),
        actions.len(),
        "the other connection saw a different turn"
    );
}

#[tokio::test]
async fn reconnect_replays_the_missed_tail_or_answers_snapshots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;
    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;

    let last_seen = actions.len() as i64 - 2;

    let mut reborn = Client::connect(Arc::clone(&host)).await;
    reborn
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let result = reborn
        .request(
            "reconnect",
            json!({
                "channel": ROOT,
                "clientId": "test",
                "lastSeenServerSeq": last_seen,
                "subscriptions": [chat.clone()],
            }),
        )
        .await;
    assert_eq!(result["type"], "replay", "{result}");
    let replayed = result["actions"].as_array().expect("actions");
    assert!(replayed.len() >= 2, "the missed tail replays: {replayed:?}");
    assert!(replayed
        .iter()
        .all(|envelope| envelope["serverSeq"].as_i64().unwrap_or(0) > last_seen));

    let result = reborn
        .request(
            "reconnect",
            json!({
                "channel": ROOT,
                "clientId": "test",
                "lastSeenServerSeq": last_seen,
                "subscriptions": [chat.clone(), "ahp-chat:/nope"],
            }),
        )
        .await;
    assert_eq!(result["type"], "replay");
    assert_eq!(result["missing"][0], "ahp-chat:/nope", "{result}");

    // The connection that the reconnect replaced applies no dispatch
    // any more; the new one does.
    reborn.dispatch(&chat, turn_started("t-2", "again")).await;
    let action = reborn.next_action(&chat).await;
    assert_eq!(action["type"], "chat/turnStarted", "{action}");
}

#[tokio::test]
async fn search_serves_the_session_directories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("work");
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    std::fs::create_dir_all(root.join("target")).expect("mkdir");
    std::fs::create_dir_all(root.join("docs")).expect("mkdir");
    std::fs::write(root.join("README.md"), "# readme\nconflation is delivery\n").expect("write");
    std::fs::write(root.join("docs/notes.md"), "plain notes\n").expect("write");
    std::fs::write(
        root.join("src/lib.rs"),
        "fn main() { let workspace = 1; }\n",
    )
    .expect("write");
    std::fs::write(root.join("target/ignored.md"), "conflation here too\n").expect("write");
    std::fs::write(root.join(".gitignore"), "target/\n").expect("write");

    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let result = client
        .request("search", json!({"channel": session, "query": "CONFLATION"}))
        .await;
    let hits: Vec<&str> = result["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "the .gitignored copy never answers: {hits:?}"
    );
    assert!(
        hits[0].starts_with("file://") && hits[0].ends_with("README.md"),
        "{hits:?}"
    );
    assert_eq!(result["truncated"], json!(false));

    let result = client
        .request(
            "search",
            json!({"channel": session, "query": "slib", "target": "path", "kind": "fuzzy"}),
        )
        .await;
    let hits = result["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].as_str().expect("uri").ends_with("src/lib.rs"));

    let result = client
        .request(
            "search",
            json!({"channel": session, "query": "md", "target": "path", "limit": 1}),
        )
        .await;
    assert_eq!(result["hits"].as_array().expect("hits").len(), 1);
    assert_eq!(result["truncated"], json!(true));

    let refused = client
        .request_any(
            "search",
            json!({"channel": session, "query": "x", "folders": ["file:///etc"]}),
        )
        .await;
    assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");

    // A search belongs to the host: a channel that names no session
    // means the root, and the ask is served.
    let rooted = client
        .request_any("search", json!({"channel": ROOT, "query": "x"}))
        .await;
    assert!(rooted["result"]["hits"].is_array(), "{rooted}");

    let refused = client
        .request_any(
            "search",
            json!({"channel": session, "query": "(", "kind": "regex"}),
        )
        .await;
    assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");
}

#[tokio::test]
async fn pipelined_searches_answer_independently() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("work");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("one.md"), "needle\n").expect("write");
    std::fs::write(root.join("two.md"), "needle\n").expect("write");

    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    client
        .send_raw(json!({"jsonrpc": "2.0", "id": 901, "method": "search",
            "params": {"channel": session, "query": "needle"}}))
        .await;
    client
        .send_raw(json!({"jsonrpc": "2.0", "id": 902, "method": "search",
            "params": {"channel": session, "query": "md", "target": "path"}}))
        .await;
    let mut answers = std::collections::HashMap::new();
    while answers.len() < 2 {
        let line = client.lines.next_line().await.expect("read").expect("open");
        let message: Value = serde_json::from_str(&line).expect("json");
        match message.get("id").and_then(Value::as_u64) {
            Some(id @ (901 | 902)) => {
                answers.insert(id, message);
            }
            _ => {}
        }
    }
    for (id, answer) in &answers {
        assert!(
            answer.get("error").is_none(),
            "search {id} failed: {answer}"
        );

        let complete = answer["result"]["hits"].as_array().expect("hits").len() == 2;
        let truncated = answer["result"]["truncated"] == json!(true);
        assert!(complete || truncated, "{answer}");
    }
    // The lease is ordered by request id: the NEWEST search always
    // completes, whatever order the tasks got scheduled in — an older
    // request must never cancel it (fast typing in quick-open used to
    // land on empty, 2026-09-30).
    assert_eq!(
        answers[&902]["result"]["hits"]
            .as_array()
            .expect("hits")
            .len(),
        2,
        "{}",
        answers[&902]
    );
    assert_eq!(answers[&902]["result"]["truncated"], json!(false));
}

#[tokio::test]
async fn a_terminal_echoes_resizes_and_exits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    client.request("subscribe", json!({"channel": ROOT})).await;

    let terminal = "ahp-terminal:/t1";
    client
        .request(
            "createTerminal",
            json!({
                "channel": terminal,
                "claim": {"kind": "client", "clientId": "test"},
                "cwd": format!("file://{}", dir.path().display()),
                "cols": 80, "rows": 24,
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": terminal}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["isPty"], json!(true));

    let action = client.next_action(ROOT).await;
    assert_eq!(action["type"], "root/terminalsChanged", "{action}");
    assert_eq!(action["terminals"][0]["resource"], terminal);

    client
        .dispatch(
            terminal,
            json!({"type": "terminal/input", "data": "echo marker-$((40+2))\n"}),
        )
        .await;
    let mut seen = String::new();
    while !seen.contains("marker-42") {
        let action = client.next_action(terminal).await;
        if action["type"] == "terminal/data" {
            seen.push_str(action["data"].as_str().unwrap_or_default());
        }
    }

    client
        .dispatch(
            terminal,
            json!({"type": "terminal/resized", "cols": 100, "rows": 40}),
        )
        .await;
    loop {
        let action = client.next_action(terminal).await;
        if action["type"] == "terminal/resized" {
            assert_eq!(action["cols"], 100);
            break;
        }
    }
    client
        .dispatch(
            terminal,
            json!({"type": "terminal/input", "data": "stty size\n"}),
        )
        .await;
    let mut seen = String::new();
    while !seen.contains("40 100") {
        let action = client.next_action(terminal).await;
        if action["type"] == "terminal/data" {
            seen.push_str(action["data"].as_str().unwrap_or_default());
        }
    }

    let mut late = Client::connect(host.clone()).await;
    late.request(
        "initialize",
        json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "late"}),
    )
    .await;
    let snapshot = late
        .request("subscribe", json!({"channel": terminal}))
        .await;
    let retained = snapshot["snapshot"]["state"]["content"]
        .as_array()
        .expect("content parts")
        .iter()
        .filter_map(|part| part["value"].as_str())
        .collect::<String>();
    assert!(retained.contains("marker-42"), "retained: {retained:?}");

    client
        .dispatch(
            terminal,
            json!({"type": "terminal/input", "data": "exit 3\n"}),
        )
        .await;
    loop {
        let action = client.next_action(terminal).await;
        if action["type"] == "terminal/exited" {
            assert_eq!(action["exitCode"], json!(3), "{action}");
            break;
        }
    }
    loop {
        let action = client.next_action(ROOT).await;
        if action["type"] == "root/terminalsChanged" {
            if action["terminals"][0]["lifecycle"]["exitCode"] == json!(3) {
                break;
            }
        }
    }

    client
        .dispatch(
            terminal,
            json!({"type": "terminal/input", "data": "echo never\n"}),
        )
        .await;

    client
        .request("disposeTerminal", json!({"channel": terminal}))
        .await;
    loop {
        let action = client.next_action(ROOT).await;
        if action["type"] == "root/terminalsChanged" {
            assert_eq!(action["terminals"].as_array().map(Vec::len), Some(0));
            break;
        }
    }
    let refused = late
        .request_any("subscribe", json!({"channel": terminal}))
        .await;
    assert_eq!(refused["error"]["code"], json!(-32001), "{refused}");
}

#[tokio::test]
async fn an_unknown_locations_channel_answers_no_such_channel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let refused = client
        .request_any("subscribe", json!({"channel": "ahp-locations:/nope"}))
        .await;
    assert_eq!(refused["error"]["code"], json!(-32001), "{refused}");
}

fn locations_tree(dir: &Path) -> std::path::PathBuf {
    let root = dir.join("work");
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    std::fs::create_dir_all(root.join("target")).expect("mkdir");
    std::fs::write(root.join("README.md"), "# readme\nconflation is delivery\n").expect("write");
    std::fs::write(
        root.join("src/lib.rs"),
        "let conflation = conflation;\nplain\n",
    )
    .expect("write");
    std::fs::write(root.join("target/ignored.md"), "conflation here too\n").expect("write");
    std::fs::write(root.join(".gitignore"), "target/\n").expect("write");
    root
}

/// Fold `locations/extend` actions over a subscribe snapshot until
/// the channel's story resolves — the reducer of
/// docs/ahp/ahp-locations.md §2.2, exercised over the wire. The
/// snapshot may already carry any prefix of the stream (the producer
/// starts at the request, not at subscribe).
async fn drain_locations(client: &mut Client, channel: &str, mut state: Value) -> Value {
    while !state["done"].as_bool().unwrap_or(false) {
        let action = client.next_action(channel).await;
        assert_eq!(action["type"], "locations/extend", "{action}");
        if let Some(batch) = action["locations"].as_array() {
            state["locations"]
                .as_array_mut()
                .expect("locations")
                .extend(batch.iter().cloned());
        }
        for flag in ["done", "truncated"] {
            if action[flag].as_bool().unwrap_or(false) {
                state[flag] = json!(true);
            }
        }
    }
    state
}

#[tokio::test]
async fn search_locations_streams_positioned_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = locations_tree(dir.path());
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "CONFLATION"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    assert!(channel.starts_with("ahp-locations:/"), "{channel}");

    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;

    assert_eq!(state["truncated"], json!(false), "{state}");
    let mut locations: Vec<(String, u64, u64, u64)> = state["locations"]
        .as_array()
        .expect("locations")
        .iter()
        .map(|location| {
            (
                location["uri"].as_str().expect("uri").to_owned(),
                location["line"].as_u64().expect("line"),
                location["column"].as_u64().expect("column"),
                location["length"].as_u64().expect("length"),
            )
        })
        .collect();
    locations.sort();
    assert_eq!(locations.len(), 3, "{locations:?}");
    assert!(locations[0].0.ends_with("README.md"), "{locations:?}");
    assert_eq!((locations[0].1, locations[0].2, locations[0].3), (1, 0, 10));
    assert!(locations[1].0.ends_with("src/lib.rs"));
    assert_eq!((locations[1].1, locations[1].2), (0, 4));
    assert_eq!((locations[2].1, locations[2].2), (0, 17));
    assert!(
        !locations.iter().any(|entry| entry.0.contains("target")),
        "ignore rules hold: {locations:?}"
    );

    let context = state["locations"][0]["context"].as_str().expect("context");
    assert!(
        !context.is_empty() && state["locations"][0]["contextColumnStart"] == json!(0),
        "{state}"
    );
}

#[tokio::test]
async fn search_locations_limit_truncates_the_stream() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = locations_tree(dir.path());
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "conflation", "limit": 1}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(true), "{state}");
    assert_eq!(state["locations"].as_array().expect("locations").len(), 1);
}

#[tokio::test]
async fn search_locations_refuses_bad_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = locations_tree(dir.path());
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let refused = client
        .request_any(
            "searchLocations",
            json!({"channel": session, "query": "x", "kind": "fuzzy"}),
        )
        .await;
    assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");

    let refused = client
        .request_any(
            "searchLocations",
            json!({"channel": session, "query": "(", "kind": "regex"}),
        )
        .await;
    assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");

    let rooted = client
        .request_any("searchLocations", json!({"channel": ROOT, "query": "x"}))
        .await;
    assert!(rooted["result"]["channel"].is_string(), "{rooted}");
}

#[tokio::test]
async fn unsubscribing_disposes_a_locations_channel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = locations_tree(dir.path());
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "conflation"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    client
        .request("unsubscribe", json!({"channel": channel}))
        .await;

    let refused = client
        .request_any("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(
        refused["error"]["code"],
        json!(-32001),
        "the last unsubscribe disposed the channel: {refused}"
    );
}

#[tokio::test]
async fn lsp_locations_stream_contextualized_targets() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let minted = client
        .request(
            "lsp/locations",
            json!({"channel": session, "method": "textDocument/implementation", "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4},
            }}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;

    assert_eq!(state["truncated"], json!(false), "{state}");
    let locations = state["locations"].as_array().expect("locations");
    assert_eq!(locations.len(), 2, "{state}");
    for location in locations {
        assert_eq!(location["uri"], uri.as_str());
        assert_eq!(location["line"], 0);
        assert_eq!(location["context"], "fn answer() -> u32 { 42 }");
        assert_eq!(location["contextColumnStart"], 0);
    }
    assert_eq!(
        (
            locations[0]["column"].clone(),
            locations[0]["length"].clone()
        ),
        (json!(3), json!(6))
    );
    assert_eq!(
        (
            locations[1]["column"].clone(),
            locations[1]["length"].clone()
        ),
        (json!(21), json!(2))
    );
}

#[tokio::test]
async fn lsp_locations_context_prefers_the_mirror() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("channel").to_owned();
    let v0 = opened["version"].as_str().expect("uid").to_owned();
    client
        .request("subscribe", json!({"channel": document}))
        .await;
    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0x10c5),
        insert_at(0, 0, "// hot\n"),
    )
    .await;
    let echo = client.next_action(&document).await;
    assert_eq!(echo["id"], uid(0x10c5).as_str());

    let minted = client
        .request(
            "lsp/locations",
            json!({"channel": session, "method": "textDocument/implementation", "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 1, "character": 4},
            }}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;

    // The fake still answers line 0 — which the UNFLUSHED edit made
    // "// hot"; a disk read would answer "fn answer() -> u32 { 42 }".
    let first = &state["locations"][0];
    assert_eq!(first["context"], "// hot", "{state}");
    assert_eq!(first["length"], 3, "the range clamps to the live line");
}

#[tokio::test]
async fn lsp_locations_refuses_foreign_methods() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    for method in [
        "textDocument/definition",
        "textDocument/didOpen",
        "shutdown",
    ] {
        let refused = client
            .request_any(
                "lsp/locations",
                json!({"channel": session, "method": method, "params": {
                    "textDocument": {"uri": uri},
                }}),
            )
            .await;
        assert_eq!(
            refused["error"]["code"],
            json!(-32602),
            "{method}: {refused}"
        );
    }
}

#[tokio::test]
async fn unsubscribing_a_lsp_locations_channel_cancels_the_ask() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let diagnostics = client
        .request("lsp/diagnostics", json!({"channel": session}))
        .await;
    let diagnostics_channel = diagnostics["channel"].as_str().expect("channel").to_owned();
    client
        .request("subscribe", json!({"channel": diagnostics_channel}))
        .await;

    // The fake parks references until cancelled, then publishes a
    // "cancelled" marker diagnostic — the observable proof the
    // channel's disposal reached the language server.
    let minted = client
        .request(
            "lsp/locations",
            json!({"channel": session, "method": "textDocument/references", "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 99, "character": 4},
                "context": {"includeDeclaration": true},
            }}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    client
        .request("unsubscribe", json!({"channel": channel}))
        .await;

    loop {
        let action = client.next_action(&diagnostics_channel).await;
        let message = action["diagnostics"][0]["message"].as_str().unwrap_or("");
        if message.starts_with("cancelled") {
            break;
        }
    }
}

#[tokio::test]
async fn a_dying_connection_reaps_its_unsubscribed_locations_channels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = locations_tree(dir.path());
    let host = host_at(dir.path());

    let channel = {
        let mut minter = Client::connect(host.clone()).await;
        let (session, _chat) = open_session(&mut minter, &root).await;
        let minted = minter
            .request(
                "searchLocations",
                json!({"channel": session, "query": "conflation"}),
            )
            .await;
        minted["channel"].as_str().expect("channel").to_owned()
        // the minter drops here without ever subscribing
    };

    let mut witness = Client::connect(host).await;
    let mut refused = Value::Null;
    for _ in 0..50 {
        refused = witness
            .request_any("subscribe", json!({"channel": channel}))
            .await;
        if refused.get("error").is_some() {
            break;
        }
        // the close is asynchronous; re-subscribe keeps the row alive,
        // so drop it again before the next probe
        witness
            .request("unsubscribe", json!({"channel": channel}))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(refused["error"]["code"], json!(-32001), "{refused}");
}

#[tokio::test]
async fn a_changeset_channel_serves_the_folders_changes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "# readme\n\nold body\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "fn main() {}\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first"]);
    std::fs::write(root.join("README.md"), "# readme\n\nnew body\n").unwrap();
    std::fs::write(root.join("src/notes.md"), "note\n").unwrap();

    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;

    let session = "hihost-fs:/local";
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["changesets"], json!([]));
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{}", root.display()),
            }},
        }))
        .await;
    let channel = loop {
        let action = client.next_action(session).await;
        if action["type"] == "session/changesetsChanged" {
            let list = action["changesets"].as_array().expect("the catalog");

            assert_eq!(list.len(), 2, "{action}");
            assert_eq!(list[0]["changeKind"], "uncommitted");
            assert_eq!(list[0]["label"], "Uncommitted Changes");
            assert_eq!(list[1]["changeKind"], "history");
            break list[0]["uriTemplate"]
                .as_str()
                .expect("a static uri")
                .to_owned();
        }
    };
    assert_eq!(channel, format!("hihost-changes:/{}", root.display()));
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["status"], "computing");

    let mut files = Value::Null;
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "changeset/contentChanged" {
            files = action["files"].clone();
        }
        if action["type"] == "changeset/statusChanged" && action["status"] == "ready" {
            break;
        }
    }
    let listed = files.as_array().expect("files");
    assert_eq!(listed.len(), 2, "{files}");
    let readme = &listed[0];
    assert!(readme["id"].as_str().unwrap().ends_with("README.md"));
    assert_eq!(readme["edit"]["diff"], json!({"added": 1, "removed": 1}));
    let before_ref = readme["edit"]["before"]["content"]["uri"]
        .as_str()
        .expect("a before ref")
        .to_owned();
    let notes = &listed[1];
    assert!(notes["id"].as_str().unwrap().ends_with("src/notes.md"));
    assert!(
        notes["edit"]["before"].is_null(),
        "untracked has no before: {notes}"
    );

    let read = client
        .request(
            "resourceRead",
            json!({"channel": channel, "uri": before_ref}),
        )
        .await;
    assert_eq!(read["data"], "# readme\n\nold body\n");

    client
        .request(
            "resourceWrite",
            json!({
                "channel": channel,
                "uri": format!("file://{}", root.join("src/extra.md").display()),
                "data": "extra\n", "encoding": "utf-8",
            }),
        )
        .await;
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "changeset/contentChanged"
            && action["files"]
                .as_array()
                .is_some_and(|files| files.len() == 3)
        {
            break;
        }
    }

    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "second"]);
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "changeset/contentChanged"
            && action["files"].as_array().is_some_and(Vec::is_empty)
        {
            break;
        }
    }

    client
        .request("unsubscribe", json!({"channel": channel}))
        .await;

    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).expect("mkdir");
    let plain_abs = plain.canonicalize().expect("canonical");
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{}", plain_abs.display()),
            }},
        }))
        .await;
    let plain_channel = loop {
        let action = client.next_action(session).await;
        if action["type"] == "session/changesetsChanged" {
            let list = action["changesets"].as_array().expect("the catalog");
            let uncommitted: Vec<&Value> = list
                .iter()
                .filter(|entry| entry["changeKind"] == "uncommitted")
                .collect();
            assert_eq!(uncommitted.len(), 2, "{action}");
            break uncommitted[1]["uriTemplate"]
                .as_str()
                .expect("a static uri")
                .to_owned();
        }
    };
    client
        .request("subscribe", json!({"channel": plain_channel}))
        .await;
    loop {
        let action = client.next_action(&plain_channel).await;
        if action["type"] == "changeset/statusChanged" {
            assert_eq!(action["status"], "error", "{action}");
            break;
        }
    }

    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectoryRemoved",
                "directory": format!("file://{}", root.display()),
            }},
        }))
        .await;
    loop {
        let action = client.next_action(session).await;
        if action["type"] == "session/changesetsChanged" {
            let list = action["changesets"].as_array().expect("the catalog");
            let uncommitted: Vec<&Value> = list
                .iter()
                .filter(|entry| entry["changeKind"] == "uncommitted")
                .collect();
            assert_eq!(uncommitted.len(), 1, "{action}");
            assert!(
                uncommitted[0]["uriTemplate"]
                    .as_str()
                    .unwrap()
                    .ends_with("plain"),
                "{action}"
            );
            break;
        }
    }
}

#[tokio::test]
async fn a_non_repo_changeset_answers_an_error_status() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).expect("mkdir");
    let session = "hihost-fs:/local";
    client
        .request("subscribe", json!({"channel": session}))
        .await;
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!(
                    "file://{}",
                    plain.canonicalize().expect("canonical").display()
                ),
            }},
        }))
        .await;
    let channel = loop {
        let action = client.next_action(session).await;
        if action["type"] == "session/changesetsChanged" {
            break action["changesets"][0]["uriTemplate"]
                .as_str()
                .expect("a static uri")
                .to_owned();
        }
    };
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "changeset/statusChanged" {
            assert_eq!(action["status"], "error", "{action}");
            break;
        }
    }
}

fn annotation_set(session: &str, id: &str, resource: &str, text: &str) -> Value {
    json!({
        "type": "annotations/set",
        "annotation": {
            "id": id,
            "origin": {"session": session},
            "resource": resource,
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 4}},
            "resolved": false,
            "entries": [{"id": format!("{id}-e1"), "text": {"markdown": text},
                         "_meta": {"himark": {"author": "user"}}}],
        },
    })
}

#[tokio::test]
async fn annotations_fold_echo_and_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;
    let channel = format!("{session}/annotations");
    client.request("subscribe", json!({"channel": ROOT})).await;
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(
        snapshot["snapshot"]["state"]["annotations"],
        json!([]),
        "{snapshot}"
    );

    let file = format!("file://{}/src/main.rs", dir.path().display());
    client
        .dispatch(
            &channel,
            annotation_set(&session, "a-1", &file, "why unwrap?"),
        )
        .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(echo["type"], "annotations/set");
    assert_eq!(echo["annotation"]["id"], "a-1");
    let changed = client.next_notification("root/sessionSummaryChanged").await;
    assert_eq!(changed["session"], session, "{changed}");
    assert_eq!(changed["changes"]["annotations"]["annotationCount"], 1);
    assert_eq!(changed["changes"]["annotations"]["entryCount"], 1);
    assert_eq!(changed["changes"]["annotations"]["resource"], channel);

    client
        .dispatch(
            &channel,
            json!({"type": "annotations/entrySet", "annotationId": "a-1",
                   "entry": {"id": "a-1-e2", "text": "agreed",
                             "_meta": {"himark": {"author": "agent"}}}}),
        )
        .await;
    client.next_action(&channel).await;
    client
        .dispatch(
            &channel,
            json!({"type": "annotations/updated", "annotationId": "a-1", "resolved": true}),
        )
        .await;
    client.next_action(&channel).await;

    let mut other = Client::connect(Arc::clone(&host)).await;
    other
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "other"}),
        )
        .await;
    let snapshot = other
        .request("subscribe", json!({"channel": channel}))
        .await;
    let annotations = snapshot["snapshot"]["state"]["annotations"]
        .as_array()
        .expect("annotations");
    assert_eq!(annotations.len(), 1);
    assert_eq!(annotations[0]["resolved"], true);
    assert_eq!(
        annotations[0]["entries"].as_array().expect("entries").len(),
        2
    );

    other
        .dispatch(
            &channel,
            json!({"type": "annotations/entryRemoved", "annotationId": "a-1",
                   "entryId": "a-1-e2"}),
        )
        .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(echo["type"], "annotations/entryRemoved", "{echo}");
    client
        .dispatch(
            &channel,
            json!({"type": "annotations/removed", "annotationId": "a-1"}),
        )
        .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(echo["type"], "annotations/removed");
    let changed = client.next_notification("root/sessionSummaryChanged").await;
    let changed = if changed["changes"]["annotations"]["annotationCount"] == 1 {
        client.next_notification("root/sessionSummaryChanged").await
    } else {
        changed
    };
    assert_eq!(
        changed["changes"]["annotations"]["annotationCount"], 0,
        "{changed}"
    );
}

#[tokio::test]
async fn empty_annotations_are_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;
    let channel = format!("{session}/annotations");
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let file = format!("file://{}/src/main.rs", dir.path().display());

    client
        .dispatch(
            &channel,
            json!({"type": "annotations/set",
                   "annotation": {"id": "a-empty", "origin": {"session": session}, "resource": file,
                                   "resolved": false, "entries": []}}),
        )
        .await;

    client
        .dispatch(&channel, annotation_set(&session, "a-1", &file, "note"))
        .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(
        echo["annotation"]["id"], "a-1",
        "the empty set never echoed: {echo}"
    );
    client
        .dispatch(
            &channel,
            json!({"type": "annotations/entryRemoved", "annotationId": "a-1",
                   "entryId": "a-1-e1"}),
        )
        .await;
    client
        .dispatch(
            &channel,
            json!({"type": "annotations/updated", "annotationId": "a-1", "resolved": true}),
        )
        .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(
        echo["type"], "annotations/updated",
        "the last-entry removal never echoed: {echo}"
    );
}

#[tokio::test]
async fn annotations_survive_restart_and_reconnect() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;
    let channel = format!("{session}/annotations");
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let file = format!("file://{}/src/main.rs", dir.path().display());
    client
        .dispatch(&channel, annotation_set(&session, "a-1", &file, "first"))
        .await;
    client.next_action(&channel).await;
    client
        .dispatch(&channel, annotation_set(&session, "a-2", &file, "second"))
        .await;
    client.next_action(&channel).await;

    let mut reborn = Client::connect(Arc::clone(&host)).await;
    reborn
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let result = reborn
        .request(
            "reconnect",
            json!({"channel": ROOT, "clientId": "test", "lastSeenServerSeq": 0,
                   "subscriptions": [channel.clone()]}),
        )
        .await;
    if result["type"] == "replay" {
        assert!(
            result["actions"]
                .as_array()
                .expect("actions")
                .iter()
                .any(|envelope| envelope["action"]["type"] == "annotations/set"),
            "{result}"
        );
        assert_eq!(result["missing"], json!([]), "{result}");
    } else {
        assert!(result["snapshots"]
            .as_array()
            .expect("snapshots")
            .iter()
            .any(|snapshot| snapshot["resource"] == channel));
    }

    let reborn_host = host_at(dir.path());
    let mut client = Client::connect(reborn_host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let annotations = snapshot["snapshot"]["state"]["annotations"]
        .as_array()
        .expect("annotations");
    assert_eq!(annotations.len(), 2, "annotations survived the restart");
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let row = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|item| item["resource"] == session)
        .expect("the session lists");
    assert_eq!(row["annotations"]["annotationCount"], 2, "{row}");
}

#[tokio::test]
async fn local_fs_annotations_survive_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let channel = "hihost-fs:/local/annotations";
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let file = format!("file://{}/notes.md", dir.path().display());
    client
        .dispatch(
            channel,
            annotation_set("hihost-fs:/local", "a-local", &file, "local comment"),
        )
        .await;
    client.next_action(channel).await;

    let reborn = host_at(dir.path());
    let mut client = Client::connect(reborn).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let annotations = snapshot["snapshot"]["state"]["annotations"]
        .as_array()
        .expect("annotations");
    assert_eq!(annotations.len(), 1, "local comments survived the restart");

    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    assert!(
        listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|item| item["resource"] != "hihost-fs:/local"),
        "{listed}"
    );
}

fn uid(n: u128) -> String {
    format!("{n:032x}")
}

async fn open_standalone(client: &mut Client, text: &str) -> (String, String) {
    let opened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "text": text}),
        )
        .await;
    (
        opened["document"].as_str().expect("a channel").to_owned(),
        opened["version"]
            .as_str()
            .expect("a version uid")
            .to_owned(),
    )
}

fn insert_at(line: u64, character: u64, text: &str) -> Value {
    json!({"replacements": [{
        "range": {"start": {"line": line, "character": character},
                   "end": {"line": line, "character": character}},
        "text": text,
    }]})
}

async fn dispatch_applied(
    client: &mut Client,
    channel: &str,
    base: impl AsRef<str>,
    id: impl AsRef<str>,
    operation: Value,
) {
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "action": {
                "type": "document/applied",
                "base": base.as_ref(), "id": id.as_ref(), "operation": operation,
            }},
        }))
        .await;
}

#[tokio::test]
async fn a_document_channel_applies_chained_operations() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let (channel, v0) = open_standalone(&mut client, "hello\nworld\n").await;
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["text"], "hello\nworld\n");
    assert_eq!(snapshot["snapshot"]["state"]["version"], v0.as_str());

    dispatch_applied(&mut client, &channel, &v0, uid(0xc1), insert_at(0, 5, "!")).await;
    dispatch_applied(
        &mut client,
        &channel,
        uid(0xc1),
        uid(0xc2),
        insert_at(1, 0, ">"),
    )
    .await;

    let first = client.next_action(&channel).await;
    assert_eq!(first["id"], uid(0xc1).as_str());
    assert_eq!(first["base"], v0.as_str());
    let second = client.next_action(&channel).await;
    assert_eq!(second["id"], uid(0xc2).as_str());
    assert_eq!(second["base"], uid(0xc1).as_str());

    let mut other = Client::connect(host.clone()).await;
    other
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "other"}),
        )
        .await;
    let snapshot = other
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["text"], "hello!\n>world\n");
    assert_eq!(snapshot["snapshot"]["state"]["version"], uid(0xc2).as_str());
}

#[tokio::test]
async fn conflicting_document_edits_converge_by_rebase() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut alice = Client::connect(host.clone()).await;
    alice
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "alice"}),
        )
        .await;
    let mut bob = Client::connect(host.clone()).await;
    bob.request(
        "initialize",
        json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "bob"}),
    )
    .await;

    let (channel, v0) = open_standalone(&mut alice, "shared\n").await;
    alice
        .request("subscribe", json!({"channel": channel}))
        .await;
    bob.request("subscribe", json!({"channel": channel})).await;

    dispatch_applied(&mut alice, &channel, &v0, uid(0xa1), insert_at(0, 0, "A")).await;
    let echo = alice.next_action(&channel).await;
    assert_eq!(echo["id"], uid(0xa1).as_str());
    dispatch_applied(&mut bob, &channel, &v0, uid(0xb1), insert_at(0, 0, "B")).await;

    let foreign = bob.next_action(&channel).await;
    assert_eq!(
        foreign["id"],
        uid(0xa1).as_str(),
        "the winner Bob must rebase over"
    );
    assert_eq!(foreign["base"], v0.as_str());
    dispatch_applied(
        &mut bob,
        &channel,
        uid(0xa1),
        uid(0xb1),
        insert_at(0, 1, "B"),
    )
    .await;

    let applied = bob.next_action(&channel).await;
    assert_eq!(applied["id"], uid(0xb1).as_str());
    assert_eq!(applied["base"], uid(0xa1).as_str());
    let seen_by_alice = alice.next_action(&channel).await;
    assert_eq!(seen_by_alice["id"], uid(0xb1).as_str());

    let mut carol = Client::connect(host.clone()).await;
    carol
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "carol"}),
        )
        .await;
    let snapshot = carol
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["text"], "ABshared\n");
    assert_eq!(snapshot["snapshot"]["state"]["version"], uid(0xb1).as_str());
}

#[tokio::test]
async fn stale_and_malformed_document_dispatches_discard() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let (channel, v0) = open_standalone(&mut client, "abc\n").await;
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    dispatch_applied(
        &mut client,
        &channel,
        uid(0x999),
        uid(0x51a1e),
        insert_at(0, 0, "X"),
    )
    .await;

    dispatch_applied(
        &mut client,
        &channel,
        &v0,
        uid(0x51a2e),
        json!({"replacements": [
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}}, "text": "y"},
            {"range": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 3}}, "text": "z"},
        ]}),
    )
    .await;

    dispatch_applied(
        &mut client,
        &channel,
        &v0,
        uid(0x600d),
        insert_at(0, 3, "!"),
    )
    .await;
    let action = client.next_action(&channel).await;
    assert_eq!(action["id"], uid(0x600d).as_str());
    assert_eq!(action["base"], v0.as_str());
}

/// A document answers an edit that it applied with the client's
/// `origin`, like any channel. An edit made on a version that the
/// document has left gets no answer: the edit that moved the document
/// is what tells the client.
#[tokio::test]
async fn a_document_edit_is_answered_with_its_origin_and_a_stale_one_not_at_all() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let (channel, v0) = open_standalone(&mut client, "abc\n").await;
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let edit = |client_seq: u64, base: &str, id: &str| {
        json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "clientSeq": client_seq, "action": {
                "type": "document/applied",
                "base": base, "id": id, "operation": insert_at(0, 0, "X"),
            }},
        })
    };

    client
        .send_raw(edit(3, uid(0x999).as_str(), uid(0x51a1e).as_str()))
        .await;
    client
        .send_raw(edit(4, v0.as_str(), uid(0x600d).as_str()))
        .await;

    let answer = client.next_envelope(&channel).await;
    assert_eq!(answer["action"]["id"], uid(0x600d).as_str(), "{answer}");
    assert_eq!(answer["origin"]["clientId"], "test", "{answer}");
    assert_eq!(answer["origin"]["clientSeq"], 4, "{answer}");
    assert!(answer.get("rejectionReason").is_none(), "{answer}");
}

/// A reconnect that the host cannot answer with the actions missed
/// answers the state of each channel, a document's among them, and
/// the connection hears the document's edits from there on.
#[tokio::test]
async fn a_snapshot_reconnect_answers_the_state_of_a_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let initialize = json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"});
    let mut client = Client::connect(host.clone()).await;
    client.request("initialize", initialize.clone()).await;
    let (channel, v0) = open_standalone(&mut client, "abc\n").await;
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    dispatch_applied(&mut client, &channel, &v0, uid(0xa1), insert_at(0, 0, "X")).await;
    client.next_action(&channel).await;

    let mut back = Client::connect(host.clone()).await;
    back.request("initialize", initialize).await;
    // A cursor from before anything the host can replay.
    let result = back
        .request(
            "reconnect",
            json!({"channel": ROOT, "clientId": "test", "lastSeenServerSeq": -10,
                   "subscriptions": [channel.clone()]}),
        )
        .await;
    assert_eq!(result["type"], "snapshot", "{result}");
    let snapshot = result["snapshots"]
        .as_array()
        .expect("snapshots")
        .iter()
        .find(|snapshot| snapshot["resource"] == channel.as_str())
        .unwrap_or_else(|| panic!("no state of the document: {result}"));
    assert_eq!(snapshot["state"]["text"], "Xabc\n", "{result}");
    assert_eq!(snapshot["state"]["version"], uid(0xa1).as_str(), "{result}");

    dispatch_applied(&mut back, &channel, uid(0xa1), uid(0xa2), insert_at(0, 0, "Y")).await;
    let heard = back.next_action(&channel).await;
    assert_eq!(heard["id"], uid(0xa2).as_str());
}

#[tokio::test]
async fn a_mirrored_document_opens_idempotently_and_disposes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "# notes\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let opened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    let channel = opened["document"].as_str().expect("a channel").to_owned();
    let v0 = opened["version"].as_str().expect("a version").to_owned();
    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["text"], "# notes\n");
    assert_eq!(snapshot["snapshot"]["state"]["uri"], uri.as_str());

    dispatch_applied(&mut client, &channel, &v0, uid(0xe1), insert_at(0, 7, "!")).await;
    let echo = client.next_action(&channel).await;
    assert_eq!(echo["id"], uid(0xe1).as_str());
    let reopened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    assert_eq!(reopened["document"], channel.as_str());
    assert_eq!(reopened["version"], uid(0xe1).as_str());

    client
        .request("unsubscribe", json!({"channel": channel}))
        .await;
    let refused = client
        .request_any("subscribe", json!({"channel": channel}))
        .await;
    assert!(refused["error"]["code"].is_i64(), "disposed: {refused}");
    let fresh = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    assert_ne!(fresh["document"], channel.as_str(), "a fresh document");
}

/// A document belongs to the host, not to a session: whatever
/// channel an open names, a file has one mirror
/// (docs/ahp/host-and-session.md).
#[tokio::test]
async fn a_file_has_one_mirror_whoever_opens_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "# notes\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let mut channels = Vec::new();
    for channel in [ROOT, "hihost-fs:/local", "ahp-session:/unknown"] {
        let opened = client
            .request("openDocument", json!({"channel": channel, "uri": uri}))
            .await;
        channels.push(opened["document"].as_str().expect("a channel").to_owned());
    }
    assert_eq!(channels[0], channels[1], "the root and a session");
    assert_eq!(
        channels[0], channels[2],
        "a session that the host does not know"
    );

    // One diagnostics channel for the host, too.
    let mut diagnostics = Vec::new();
    for channel in [ROOT, "hihost-fs:/local"] {
        let answer = client
            .request("lsp/diagnostics", json!({"channel": channel}))
            .await;
        diagnostics.push(answer["channel"].as_str().expect("a channel").to_owned());
    }
    assert_eq!(diagnostics[0], diagnostics[1]);
}

/// `initialize` lists the extensions that the host serves, and a
/// host without one answers its methods as unknown.
#[tokio::test]
async fn a_host_lists_the_extensions_that_it_serves() {
    let dir = tempfile::tempdir().expect("tempdir");
    let initialize = json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"});

    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    let answer = client.request("initialize", initialize.clone()).await;
    assert_eq!(
        answer["_meta"]["extensions"],
        json!(["documents", "search", "lsp", "history", "locations"])
    );

    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        documents: false,
        data_dir: dir.path().join("data-without-documents"),
        ..config_at(dir.path())
    });
    let mut client = Client::connect(host.clone()).await;
    let answer = client.request("initialize", initialize).await;
    assert_eq!(
        answer["_meta"]["extensions"],
        json!(["search", "lsp", "history", "locations"])
    );
    let refused = client
        .request_any("openDocument", json!({"channel": ROOT, "text": "x"}))
        .await;
    assert_eq!(refused["error"]["code"], json!(-32601), "{refused}");
}

/// The documents channel lists what the host holds: a subscriber
/// gets the value, and a new one on every open and every dispose.
#[tokio::test]
async fn the_documents_channel_lists_the_documents_of_the_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("listed.md");
    std::fs::write(&file, "# listed\n").unwrap();
    let host = host_at(dir.path());
    let uri = format!("file://{}", file.display());
    let initialize = json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"});
    let documents = "ahp-documents://";

    let mut watcher = Client::connect(host.clone()).await;
    watcher.request("initialize", initialize.clone()).await;
    let snapshot = watcher
        .request("subscribe", json!({"channel": documents}))
        .await;
    let life = snapshot["snapshot"]["state"]["host"]
        .as_str()
        .expect("the life of the host")
        .to_owned();
    assert!(!life.is_empty());
    assert_eq!(
        snapshot["snapshot"]["state"]["documents"],
        json!([]),
        "nothing is open yet"
    );

    let mut opener = Client::connect(host.clone()).await;
    opener.request("initialize", initialize).await;
    let opened = opener
        .request("openDocument", json!({"channel": ROOT, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("a channel").to_owned();
    opener
        .request("subscribe", json!({"channel": document}))
        .await;

    let changed = watcher.next_action(documents).await;
    assert_eq!(changed["type"], "documents/changed");
    assert_eq!(changed["host"], life.as_str());
    assert_eq!(
        changed["documents"],
        json!([{"document": document, "uri": uri}])
    );

    // The opener says that it is done: the document is disposed.
    opener
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "unsubscribe",
            "params": {"channel": document},
        }))
        .await;
    let changed = watcher.next_action(documents).await;
    assert_eq!(changed["documents"], json!([]), "{changed}");
}

/// A connection that closes did not say that it is done: its
/// documents are kept for the reconnect, and the host goes on
/// reloading them from disk meanwhile.
#[tokio::test]
async fn a_closed_connection_keeps_its_documents_for_the_reconnect() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "# notes\n").unwrap();
    let host = host_at(dir.path());
    let uri = format!("file://{}", file.display());
    let initialize = json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"});

    let mut dying = Client::connect(host.clone()).await;
    dying.request("initialize", initialize.clone()).await;
    let opened = dying
        .request("openDocument", json!({"channel": ROOT, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("a channel").to_owned();
    dying
        .request("subscribe", json!({"channel": document}))
        .await;
    drop(dying);

    // The link is down, and an agent writes the file.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    std::fs::write(&file, "# notes\nwritten while away\n").unwrap();

    let mut back = Client::connect(host.clone()).await;
    back.request("initialize", initialize).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let snapshot = back
            .request_any("subscribe", json!({"channel": document}))
            .await;
        let text = snapshot["result"]["snapshot"]["state"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("the document is gone: {snapshot}"))
            .to_owned();
        if text.contains("written while away") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the kept document missed the write: {text:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Nobody came back: after the patience of the host, what the closed
/// connection left without a subscriber is disposed.
#[tokio::test]
async fn an_abandoned_connection_disposes_its_documents_and_watches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.md");
    std::fs::write(&file, "# notes\n").unwrap();
    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: std::time::Duration::from_millis(50),
        ..config_at(dir.path())
    });
    let uri = format!("file://{}", file.display());
    let initialize = json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"});

    let mut dying = Client::connect(host.clone()).await;
    dying.request("initialize", initialize.clone()).await;
    let opened = dying
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    let document = opened["document"].as_str().expect("a channel").to_owned();
    dying
        .request("subscribe", json!({"channel": document}))
        .await;
    let created = dying
        .request(
            "createResourceWatch",
            json!({"channel": "hihost-fs:/local", "uri": format!("file://{}", dir.path().display())}),
        )
        .await;
    let watch = created["channel"].as_str().expect("a watch").to_owned();
    dying.request("subscribe", json!({"channel": watch})).await;
    drop(dying);

    // Probe without subscribing: a subscriber would keep the channel.
    // A live document reopens at its own channel; a disposed one
    // reopens fresh.
    let mut client = Client::connect(host.clone()).await;
    client.request("initialize", initialize).await;
    let mut reopened = String::new();
    for _ in 0..200 {
        let answer = client
            .request(
                "openDocument",
                json!({"channel": "hihost-fs:/local", "uri": uri}),
            )
            .await;
        reopened = answer["document"].as_str().expect("a channel").to_owned();
        if reopened != document {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_ne!(reopened, document, "the document outlived the patience");
    // The watch is disposed in the same step.
    let refused = client
        .request_any("subscribe", json!({"channel": watch}))
        .await;
    assert!(
        refused["error"]["code"].is_i64(),
        "the watch outlived the patience: {refused}"
    );
}

async fn lsp_fixture(dir: &Path) -> (Arc<agent_host::server::Host>, Client, String, String) {
    let root = dir.join("code");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    std::fs::write(root.join("lib.rs"), "fn answer() -> u32 { 42 }\n").unwrap();
    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.join("dot-claude"),
        codex_home: dir.join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: vec![agent_host::server::LanguageServer {
            extensions: vec!["rs".to_owned()],
            command: agent_host::testing::fake_ls_command(dir),
        }],
        fsp_binary: None,
        fsp_data_dir: dir.join("fsp"),
        ceh: None,
    });
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = "hihost-fs:/local".to_owned();
    client
        .request("subscribe", json!({"channel": session}))
        .await;
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{}", root.display()),
            }},
        }))
        .await;
    let uri = format!("file://{}", root.join("lib.rs").display());
    (host, client, session, uri)
}

#[tokio::test]
async fn lsp_requests_route_and_answer_verbatim() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let result = client
        .request(
            "lsp/textDocument/definition",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 3},
            }}),
        )
        .await;
    assert_eq!(result["uri"], uri.as_str(), "{result}");
    assert_eq!(result["range"]["start"]["line"], 1);
    assert_eq!(result["range"]["start"]["character"], 2);

    let refused = client
        .request_any(
            "lsp/textDocument/didOpen",
            json!({"channel": session, "params": {}}),
        )
        .await;
    assert_eq!(refused["error"]["code"], -33001, "{refused}");

    let unserved = client
        .request_any(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri.replace("lib.rs", "notes.md")},
                "position": {"line": 0, "character": 0},
            }}),
        )
        .await;
    assert_eq!(unserved["error"]["code"], -33002, "{unserved}");

    let capabilities = client
        .request("lsp/capabilities", json!({"channel": session, "uri": uri}))
        .await;
    assert_eq!(
        capabilities["capabilities"]["definitionProvider"], true,
        "{capabilities}"
    );
}

#[tokio::test]
async fn channel_documents_feed_the_language_server_and_diagnostics_flow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let diagnostics = client
        .request("lsp/diagnostics", json!({"channel": session}))
        .await;
    let diagnostics_channel = diagnostics["channel"]
        .as_str()
        .expect("a channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": diagnostics_channel}))
        .await;

    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("channel").to_owned();
    let v0 = opened["version"].as_str().expect("uid").to_owned();
    client
        .request("subscribe", json!({"channel": document}))
        .await;
    let action = client.next_action(&diagnostics_channel).await;
    assert_eq!(action["type"], "lspDiagnostics/published");
    assert_eq!(action["uri"], uri.as_str());
    assert_eq!(action["version"], v0.as_str(), "the DOCUMENT uid tags it");
    assert!(
        action["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("fn answer"),
        "the didOpen carried the file text: {action}"
    );

    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0xed17),
        insert_at(0, 0, "// hot\n"),
    )
    .await;
    let echo = client.next_action(&document).await;
    assert_eq!(echo["id"], uid(0xed17).as_str());
    let action = client.next_action(&diagnostics_channel).await;
    assert_eq!(action["version"], uid(0xed17).as_str(), "{action}");
    assert!(
        action["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("// hot"),
        "the didChange carried the operation's text: {action}"
    );

    let snapshot = client
        .request("subscribe", json!({"channel": diagnostics_channel}))
        .await;
    let held = &snapshot["snapshot"]["state"]["items"][uri.as_str()];
    assert_eq!(held["version"], uid(0xed17).as_str(), "{snapshot}");
}

/// A pull is a pull: it forwards to the language server and opens
/// NOTHING — a server gets text from the document channels alone. The old
/// from-disk shadow open here raced the lane, kept whatever the disk
/// held at pull time as the server's baseline, and every later
/// didChange shifted the server's copy off the mirror (the
/// 2026-10-23 and 2026-11-11 shifted-highlight screenshots).
#[tokio::test]
async fn an_lsp_pull_never_opens_the_document_for_the_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    let diagnostics = client
        .request("lsp/diagnostics", json!({"channel": session}))
        .await;
    let diagnostics_channel = diagnostics["channel"]
        .as_str()
        .expect("a channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": diagnostics_channel}))
        .await;

    // A pull for a document nobody opened: forwarded verbatim.
    client
        .request(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 3},
            }}),
        )
        .await;

    // The agent rewrites the file; only then does a client open it.
    let path = uri.strip_prefix("file://").expect("a file uri").to_owned();
    std::fs::write(&path, "fn answer() -> u32 { 43 }\n").expect("rewritten");
    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let v0 = opened["version"].as_str().expect("uid").to_owned();

    // The FIRST text the server hears for this uri is the mirror's,
    // under the mirror's uid. A shadow open at pull time would land
    // an earlier publish carrying the stale disk text and no uid.
    let action = client.next_action(&diagnostics_channel).await;
    assert_eq!(action["version"], v0.as_str(), "{action}");
    assert!(
        action["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("43"),
        "the didOpen carried the mirror text: {action}"
    );
}

#[tokio::test]
async fn lsp_cancellation_reaches_the_language_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;

    client
        .request(
            "lsp/textDocument/definition",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 0},
            }}),
        )
        .await;

    let parked_id = client.next_id + 1;
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "id": parked_id, "method": "lsp/textDocument/references",
            "params": {"channel": session, "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 99, "character": 3},
                "context": {"includeDeclaration": true},
            }},
        }))
        .await;
    client.next_id = parked_id;
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "lsp/$/cancelRequest",
            "params": {"id": parked_id},
        }))
        .await;
    let cancelled = client.response_for(parked_id).await;
    assert_eq!(cancelled["error"]["code"], -32800, "{cancelled}");
}

async fn folder_action(client: &mut Client, session: &str, kind: &str, folder: &Path) {
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": kind,
                "directory": format!("file://{}", folder.display()),
            }},
        }))
        .await;
}

/// The text of `uri` as the language server holds it; null when the
/// server does not hold the document. The fake server answers a
/// hover with it.
async fn language_server_text(client: &mut Client, session: &str, uri: &str) -> Value {
    let hover = client
        .request(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 0},
            }}),
        )
        .await;
    hover["contents"].clone()
}

async fn open_subscribed(client: &mut Client, session: &str, uri: &str) -> (String, String) {
    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("channel").to_owned();
    let version = opened["version"].as_str().expect("uid").to_owned();
    client
        .request("subscribe", json!({"channel": document}))
        .await;
    (document, version)
}

/// A request follows the edits that came before it: the server
/// answers about the text that the client asked about.
#[tokio::test]
async fn an_lsp_request_follows_the_edits_that_came_before_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;
    let (document, mut version) = open_subscribed(&mut client, &session, &uri).await;

    let mut expected = "fn answer() -> u32 { 42 }\n".to_owned();
    for round in 0..40u128 {
        let line = format!("// {round}\n");
        let next = uid(0xa000 + round);
        dispatch_applied(
            &mut client,
            &document,
            &version,
            &next,
            insert_at(0, 0, &line),
        )
        .await;
        expected.insert_str(0, &line);
        version = next;
        assert_eq!(
            language_server_text(&mut client, &session, &uri).await,
            expected.as_str(),
            "round {round}"
        );
    }
}

/// The folders of the sessions change while a document is open. The
/// server that holds the document keeps getting its changes: a
/// change sent after the folder left must not be lost, or the server
/// is off the mirror for as long as the document stays open.
#[tokio::test]
async fn a_change_reaches_every_language_server_that_listens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;
    let root = dir.path().join("code").canonicalize().expect("canonical");
    let (document, v0) = open_subscribed(&mut client, &session, &uri).await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "fn answer() -> u32 { 42 }\n"
    );

    folder_action(
        &mut client,
        &session,
        "session/workingDirectoryRemoved",
        &root,
    )
    .await;
    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0xb001),
        insert_at(0, 0, "// hot\n"),
    )
    .await;
    let echo = client.next_action(&document).await;
    assert_eq!(echo["id"], uid(0xb001).as_str());
    folder_action(&mut client, &session, "session/workingDirectorySet", &root).await;

    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "// hot\nfn answer() -> u32 { 42 }\n"
    );
}

/// A document closed after its folder left the sessions leaves the
/// language server all the same. A server that kept it would answer
/// the next open of the file with the text of the old one.
#[tokio::test]
async fn a_closed_document_leaves_every_language_server_that_listens() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, uri) = lsp_fixture(dir.path()).await;
    let root = dir.path().join("code").canonicalize().expect("canonical");
    let (document, _v0) = open_subscribed(&mut client, &session, &uri).await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "fn answer() -> u32 { 42 }\n"
    );

    folder_action(
        &mut client,
        &session,
        "session/workingDirectoryRemoved",
        &root,
    )
    .await;
    client
        .request("unsubscribe", json!({"channel": document}))
        .await;
    folder_action(&mut client, &session, "session/workingDirectorySet", &root).await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        Value::Null,
        "the server gave the document back"
    );

    std::fs::write(root.join("lib.rs"), "fn answer() -> u32 { 43 }\n").expect("rewritten");
    open_subscribed(&mut client, &session, &uri).await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "fn answer() -> u32 { 43 }\n"
    );
}

/// The folders of the sessions say which server answers a request,
/// and they change. A running server follows the open documents
/// under its root whatever the folders are, so the server that a
/// request reaches after a change of folders has the document.
#[tokio::test]
async fn a_running_language_server_follows_the_documents_under_its_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_host, mut client, session, _uri) = lsp_fixture(dir.path()).await;
    let root = dir.path().join("code").canonicalize().expect("canonical");
    let nested = root.join("nested");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(nested.join("other.rs"), "fn other() {}\n").unwrap();
    std::fs::write(nested.join("lib.rs"), "fn nested() {}\n").unwrap();
    let other = format!("file://{}", nested.join("other.rs").display());
    let uri = format!("file://{}", nested.join("lib.rs").display());

    // The server of the nested folder starts for another file.
    folder_action(
        &mut client,
        &session,
        "session/workingDirectorySet",
        &nested,
    )
    .await;
    assert_eq!(
        language_server_text(&mut client, &session, &other).await,
        Value::Null
    );
    // The document opens while only the outer folder is a session's.
    folder_action(
        &mut client,
        &session,
        "session/workingDirectoryRemoved",
        &nested,
    )
    .await;
    let (document, v0) = open_subscribed(&mut client, &session, &uri).await;
    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0xc001),
        insert_at(0, 0, "// hot\n"),
    )
    .await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "// hot\nfn nested() {}\n",
        "the server of the outer folder holds it"
    );

    folder_action(
        &mut client,
        &session,
        "session/workingDirectorySet",
        &nested,
    )
    .await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "// hot\nfn nested() {}\n",
        "the server of the nested folder follows it too"
    );
    dispatch_applied(
        &mut client,
        &document,
        uid(0xc001),
        uid(0xc002),
        insert_at(0, 0, "// two\n"),
    )
    .await;
    assert_eq!(
        language_server_text(&mut client, &session, &uri).await,
        "// two\n// hot\nfn nested() {}\n"
    );
}

#[tokio::test]
async fn session_config_resolves_and_creation_honors_it() {
    let dir = tempfile::tempdir().expect("tempdir");

    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        data_dir: dir.path().join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir.path()),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: None,
        ..agent_host::server::HostConfig::default()
    });
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;

    let resolved = client
        .request(
            "resolveSessionConfig",
            json!({
                "channel": "ahp-session:/resolve-probe",
                "provider": "claude",
                "config": {"permissionMode": "plan", "worktree": "not-a-bool"},
            }),
        )
        .await;
    let schema = &resolved["schema"]["properties"];
    assert_eq!(schema["permissionMode"]["type"], "string");
    assert_eq!(
        schema["permissionMode"]["enumLabels"][0], "Ask first",
        "EDITS renders the labels"
    );
    assert_eq!(schema["worktree"]["type"], "boolean");
    let values = &resolved["values"];
    assert_eq!(values["permissionMode"], "plan", "a valid choice survives");
    assert_eq!(values["mode"], "agent", "unset answers the default");
    assert_eq!(
        values["worktree"], false,
        "an invalid value answers the default"
    );

    let completions = client
        .request(
            "sessionConfigCompletions",
            json!({
                "channel": "ahp-session:/resolve-probe",
                "provider": "claude",
                "property": "mode",
            }),
        )
        .await;
    assert_eq!(completions["items"], json!([]));

    let subscribed = client.request("subscribe", json!({"channel": ROOT})).await;
    let models = &subscribed["snapshot"]["state"]["agents"][0]["models"];
    assert!(
        models.as_array().is_some_and(|models| !models.is_empty()),
        "the claude card advertises models: {models}"
    );
    assert!(
        models[0]["configSchema"]["properties"]["thinkingLevel"]["enum"]
            .as_array()
            .is_some_and(|levels| levels.len() == 5),
        "each model carries the EFFORT schema"
    );

    // `worktree: true` is honored for real now, so the session needs a
    // repository to fork — a bare directory would fall back to
    // `worktree: false` (its own test below).
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&repo)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(repo.join("README.md"), "# readme\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "seed"]);

    let session = format!("ahp-session:/options-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [format!("file://{}", repo.display())],
                "config": {"isolation": "folder", "permissionMode": "acceptEdits", "worktree": true},
                "model": {"id": "claude-fable-5-2", "config": {"thinkingLevel": "max"}},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let config = &snapshot["snapshot"]["state"]["config"]["values"];
    assert_eq!(config["permissionMode"], "acceptEdits");
    assert_eq!(config["worktree"], true);
}

#[tokio::test]
async fn a_dirless_session_mutates_mid_flight() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/dirless-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "config": {"permissionMode": "default"},
                "model": {"id": "stub-one", "config": {"thinkingLevel": "low"}},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    assert_eq!(
        snapshot["snapshot"]["state"]["workingDirectories"],
        json!([]),
        "born without a directory"
    );
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    client.request("subscribe", json!({"channel": chat})).await;

    let spawns = |dir: &Path| -> Vec<Value> {
        std::fs::read_to_string(dir.join("spawn-log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("spawn log json"))
            .collect()
    };
    let argv = |spawn: &Value| -> Vec<String> {
        spawn["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .map(|arg| arg.as_str().unwrap_or_default().to_owned())
            .collect()
    };

    client.dispatch(&chat, turn_started("t-1", "hello")).await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns(dir.path());
    assert_eq!(log.len(), 1, "one spawn");
    let first = argv(&log[0]);
    assert!(
        first.windows(2).any(|w| w == ["--model", "stub-one"]),
        "{first:?}"
    );
    assert!(
        first
            .windows(2)
            .any(|w| w == ["--permission-mode", "default"]),
        "{first:?}"
    );
    assert!(!first.iter().any(|arg| arg == "--add-dir"), "{first:?}");
    assert_eq!(log[0]["max_thinking_tokens"], "4096");
    let temp_cwd = log[0]["cwd"].as_str().expect("cwd").to_owned();

    let granted = dir.path().join("work");
    std::fs::create_dir_all(&granted).expect("workdir");
    let granted_uri = format!("file://{}", granted.display());
    client
        .dispatch(
            &session,
            json!({"type": "session/workingDirectorySet", "directory": granted_uri}),
        )
        .await;
    client.next_action(&session).await;
    client.dispatch(&chat, turn_started("t-2", "hello")).await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns(dir.path());
    assert_eq!(log.len(), 2, "the grant retired the agent");
    let second = argv(&log[1]);
    assert!(
        second
            .windows(2)
            .any(|w| w[0] == "--add-dir" && w[1] == granted.display().to_string()),
        "{second:?}"
    );
    assert!(
        second.iter().any(|arg| arg.starts_with("--resume=")),
        "the conversation continues: {second:?}"
    );
    assert_eq!(log[1]["cwd"], temp_cwd, "the cwd is frozen");

    client
        .dispatch(
            &session,
            json!({"type": "session/configChanged", "config": {"permissionMode": "acceptEdits"}}),
        )
        .await;
    client.next_action(&session).await;
    client.dispatch(&chat, turn_started("t-3", "hello")).await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns(dir.path());
    assert_eq!(log.len(), 3);
    let third = argv(&log[2]);
    assert!(
        third
            .windows(2)
            .any(|w| w == ["--permission-mode", "acceptEdits"]),
        "{third:?}"
    );

    client
        .dispatch(
            &chat,
            json!({
                "type": "chat/turnStarted",
                "turnId": "t-4",
                "startedAt": "2026-08-22T12:00:00.000Z",
                "message": {
                    "text": "hello",
                    "origin": {"kind": "user"},
                    "model": {"id": "stub-two", "config": {"thinkingLevel": "high"}},
                },
            }),
        )
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns(dir.path());
    assert_eq!(log.len(), 4);
    let fourth = argv(&log[3]);
    assert!(
        fourth.windows(2).any(|w| w == ["--model", "stub-two"]),
        "{fourth:?}"
    );
    assert_eq!(log[3]["max_thinking_tokens"], "24576");

    let sessions_dir = dir.path().join("data").join("sessions");
    let manifest_path = std::fs::read_dir(&sessions_dir)
        .expect("sessions dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("session.json"))
        .find(|path| path.exists())
        .expect("a persisted manifest");
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(manifest_path).expect("manifest read"))
            .expect("manifest json");
    assert_eq!(manifest["workingDirectories"], json!([granted_uri]));
    assert_eq!(manifest["permissionMode"], "acceptEdits");
    assert_eq!(manifest["model"], "stub-two");
    assert_eq!(manifest["thinkingLevel"], "high");
    assert_eq!(manifest["primary"], "", "dirless birth pins the temp cwd");
}

#[tokio::test]
async fn a_history_channel_serves_the_commit_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "one\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first"]);
    std::fs::write(root.join("README.md"), "one\ntwo\n").unwrap();
    sh(&["commit", "-q", "-am", "second"]);

    for extra in 0..101 {
        sh(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            &format!("filler {extra}"),
        ]);
    }

    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = "hihost-fs:/local";
    let _ = client
        .request("subscribe", json!({"channel": session}))
        .await;
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{}", root.display()),
            }},
        }))
        .await;
    let channel = loop {
        let action = client.next_action(session).await;
        if action["type"] == "session/changesetsChanged" {
            let list = action["changesets"].as_array().expect("the catalog");
            let history = list
                .iter()
                .find(|entry| entry["changeKind"] == "history")
                .expect("a history entry");
            assert_eq!(history["label"], "History");
            break history["uriTemplate"].as_str().expect("static").to_owned();
        }
    };
    assert_eq!(channel, format!("hihost-history:/{}", root.display()));

    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["status"], "computing");
    let state = loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "history/reset" {
            break action["state"].clone();
        }
    };
    assert_eq!(state["status"], "ready");
    let commits = state["commits"].as_array().expect("the window");
    assert_eq!(commits.len(), 100, "the window caps at one page");
    assert_eq!(state["more"], "100");
    assert_eq!(commits[0]["summary"], "filler 100", "newest first");
    assert!(state["head"]["branch"].is_string());
    let newest_refs = commits[0]["refs"].as_array().expect("decorations");
    assert!(
        newest_refs.iter().any(|r| r["kind"] == "branch"),
        "{newest_refs:?}"
    );

    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "action": {
                "type": "history/grow", "before": "100",
            }},
        }))
        .await;
    let appended = loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "history/appended" {
            break action;
        }
    };
    let older = appended["commits"].as_array().expect("the slice");
    assert_eq!(older.len(), 3, "{appended}");
    assert_eq!(older[2]["summary"], "first");
    assert!(appended["more"].is_null(), "the root ended the walk");

    let second = &older[1];
    assert_eq!(second["summary"], "second");
    let changeset = second["changeset"].as_str().expect("the reference");
    assert_eq!(
        changeset,
        &format!(
            "hihost-changes:/{}?commit={}",
            root.display(),
            second["id"].as_str().unwrap()
        )
    );
    let snapshot = client
        .request("subscribe", json!({"channel": changeset}))
        .await;
    assert_eq!(snapshot["snapshot"]["state"]["status"], "computing");
    let files = loop {
        let action = client.next_action(changeset).await;
        if action["type"] == "changeset/contentChanged" {
            break action["files"].clone();
        }
    };
    let listed = files.as_array().expect("files");
    assert_eq!(listed.len(), 1, "{files}");
    let readme = &listed[0];
    let before_ref = readme["edit"]["before"]["content"]["uri"]
        .as_str()
        .expect("the parent side")
        .to_owned();
    let after_ref = readme["edit"]["after"]["content"]["uri"]
        .as_str()
        .expect("the commit side")
        .to_owned();
    let read = client
        .request(
            "resourceRead",
            json!({"channel": changeset, "uri": before_ref}),
        )
        .await;
    assert_eq!(read["data"], "one\n");
    let read = client
        .request(
            "resourceRead",
            json!({"channel": changeset, "uri": after_ref}),
        )
        .await;
    assert_eq!(read["data"], "one\ntwo\n");

    std::fs::write(root.join("README.md"), "one\ntwo\nthree\n").unwrap();
    client
        .send_raw(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": channel, "action": {
                "type": "history/commit", "message": "from the wire",
            }},
        }))
        .await;
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "history/reset"
            && action["state"]["commits"][0]["summary"] == "from the wire"
        {
            break;
        }
    }
}

#[tokio::test]
async fn a_history_channel_follows_commits_made_outside_the_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    sh(&["commit", "-q", "--allow-empty", "-m", "first"]);

    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let channel = format!("hihost-history:/{}", root.display());
    let _ = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    loop {
        let action = client.next_action(&channel).await;
        if action["type"] == "history/reset" {
            break;
        }
    }

    // The newest commit is the top of the last state that the channel
    // publishes, for one commit and for a burst of commits.
    for round in 0..4 {
        let burst = [1, 2, 5, 1][round];
        let mut newest = String::new();
        for commit in 0..burst {
            newest = format!("outside {round}.{commit}");
            sh(&["commit", "-q", "--allow-empty", "-m", &newest]);
        }
        assert_eq!(last_top(&mut client, &channel).await, newest);
    }
}

/// The top commit of the last state that `channel` publishes before it
/// goes quiet.
async fn last_top(client: &mut Client, channel: &str) -> String {
    let mut top = String::new();
    let quiet = std::time::Duration::from_millis(1500);
    while let Ok(action) = tokio::time::timeout(quiet, client.next_action(channel)).await {
        if action["type"] == "history/reset" {
            top = action["state"]["commits"][0]["summary"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
    }
    top
}

/// Whoever writes a file under a working copy — an agent, a shell,
/// another editor — its change set follows; a file that git ignores
/// changes nothing.
#[tokio::test]
async fn a_working_copy_follows_the_files_that_others_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("target")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
    std::fs::write(root.join("tracked.md"), "one\n").expect("a file");
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first"]);

    let host = host_at(dir.path());
    let changes = format!("hihost-changes:/{}", root.display());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "changes"}),
        )
        .await;
    let _ = client
        .request("subscribe", json!({"channel": changes}))
        .await;
    loop {
        let action = client.next_action(&changes).await;
        if action["type"] == "changeset/statusChanged" && action["status"] == "ready" {
            break;
        }
    }

    async fn files(client: &mut Client, changes: &str) -> Vec<String> {
        loop {
            let action = client.next_action(changes).await;
            if action["type"] == "changeset/contentChanged" {
                let files = action["files"]
                    .as_array()
                    .expect("files")
                    .iter()
                    .map(|file| {
                        let id = file["id"].as_str().expect("an id");
                        id.rsplit('/').next().unwrap_or_default().to_owned()
                    })
                    .collect();
                let settled = client.next_action(changes).await;
                assert_eq!(settled["status"], "ready", "the refresh ends: {settled}");
                return files;
            }
        }
    }

    // A tracked file is rewritten behind the host's back.
    std::fs::write(root.join("tracked.md"), "one\ntwo\n").expect("an edit");
    assert_eq!(files(&mut client, &changes).await, ["tracked.md"]);

    // A build writes what git ignores: nothing is computed.
    std::fs::write(root.join("target").join("out.bin"), "built").expect("a build");
    let silent = tokio::time::timeout(
        std::time::Duration::from_millis(1500),
        client.next_action(&changes),
    )
    .await;
    assert!(silent.is_err(), "an ignored file refreshed: {silent:?}");

    // A new file appears, replaced into place as most writers do.
    std::fs::write(root.join(".new.tmp"), "new\n").expect("staged");
    std::fs::rename(root.join(".new.tmp"), root.join("new.md")).expect("renamed");
    let mut seen = files(&mut client, &changes).await;
    seen.sort();
    assert_eq!(seen, ["new.md", "tracked.md"]);
}

#[tokio::test]
async fn a_refresh_announces_itself_and_keeps_the_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    sh(&["commit", "-q", "--allow-empty", "-m", "first"]);
    std::fs::write(root.join("notes.md"), "note\n").expect("a change");

    let host = host_at(dir.path());
    let changes = format!("hihost-changes:/{}", root.display());
    let history = format!("hihost-history:/{}", root.display());
    // One client for each channel: a client drops the actions of the
    // channels that it does not wait for.
    let mut client = Client::connect(host.clone()).await;
    let mut log = Client::connect(host.clone()).await;
    for (client, id) in [(&mut client, "changes"), (&mut log, "history")] {
        client
            .request(
                "initialize",
                json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": id}),
            )
            .await;
    }
    let _ = client
        .request("subscribe", json!({"channel": changes}))
        .await;
    client
        .actions_until(&changes, "changeset/statusChanged")
        .await;
    let _ = log.request("subscribe", json!({"channel": history})).await;
    log.actions_until(&history, "history/reset").await;

    // A commit from outside starts a refresh of the two channels.
    sh(&["commit", "-q", "--allow-empty", "-m", "second"]);

    let refresh = client
        .actions_until(&changes, "changeset/contentChanged")
        .await;
    assert_eq!(
        refresh[0]["status"], "computing",
        "the refresh of the changes starts silently: {refresh:?}"
    );
    let snapshot = client
        .request("subscribe", json!({"channel": changes}))
        .await;
    if snapshot["snapshot"]["state"]["status"] == "computing" {
        assert_eq!(
            snapshot["snapshot"]["state"]["files"]
                .as_array()
                .map(Vec::len),
            Some(1),
            "a refresh drops the files: {snapshot}"
        );
    }
    loop {
        let action = client.next_action(&changes).await;
        if action["type"] == "changeset/statusChanged" && action["status"] == "ready" {
            break;
        }
    }

    let refresh = log.actions_until(&history, "history/reset").await;
    assert!(
        refresh.iter().any(|action| {
            action["type"] == "history/status" && action["status"] == "computing"
        }),
        "the refresh of the history starts silently: {refresh:?}"
    );
    let landed = refresh.last().expect("the reset");
    assert_eq!(landed["state"]["status"], "ready", "{landed}");
    assert_eq!(landed["state"]["commits"][0]["summary"], "second");
}

#[cfg(unix)]
#[tokio::test]
async fn a_slow_history_computation_does_not_overwrite_a_newer_one() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let dir_path = dir.path().canonicalize().expect("canonical");
    let root = dir_path.join("repo");
    std::fs::create_dir_all(&root).expect("mkdir");

    // A `git` in front of the real one. While `hold` exists, the first
    // `git log` of this repository reads the log, then keeps its
    // output until `release` exists.
    let real = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("sh runs")
            .stdout,
    )
    .expect("utf-8")
    .trim()
    .to_owned();
    let bin = dir_path.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let (hold, held, release, kept) = (
        dir_path.join("hold"),
        dir_path.join("held"),
        dir_path.join("release"),
        dir_path.join("kept"),
    );
    let script = format!(
        r#"#!/bin/sh
case "$*" in
  *"-C {root} log "*)
    if rm "{hold}" 2>/dev/null; then
      "{real}" "$@" > "{kept}"
      status=$?
      touch "{held}"
      while [ ! -f "{release}" ]; do sleep 0.05; done
      cat "{kept}"
      exit $status
    fi
    ;;
esac
exec "{real}" "$@"
"#,
        root = root.display(),
        hold = hold.display(),
        held = held.display(),
        release = release.display(),
        kept = kept.display(),
    );
    let wrapper = bin.join("git");
    std::fs::write(&wrapper, script).expect("the wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));

    let sh = |args: &[&str]| {
        let output = std::process::Command::new(&real)
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    sh(&["commit", "-q", "--allow-empty", "-m", "first"]);

    let host = host_at(&dir_path);
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let channel = format!("hihost-history:/{}", root.display());
    let _ = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(last_top(&mut client, &channel).await, "first");

    // The computation for "second" reads the log and is held.
    std::fs::write(&hold, "").expect("hold");
    sh(&["commit", "-q", "--allow-empty", "-m", "second"]);
    while !held.exists() {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // "third" lands while that computation still runs.
    sh(&["commit", "-q", "--allow-empty", "-m", "third"]);
    let _ = last_top(&mut client, &channel).await;
    std::fs::write(&release, "").expect("release");
    let _ = last_top(&mut client, &channel).await;

    let snapshot = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(
        snapshot["snapshot"]["state"]["commits"][0]["summary"], "third",
        "the history stays on an old commit"
    );
}

#[tokio::test]
async fn a_model_fallback_shows_in_the_chat_and_becomes_the_session_model() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    let (session, chat) = open_session(&mut client, dir.path()).await;
    // A second client that hears the session channel only.
    let mut watcher = Client::connect(host).await;
    watcher
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "watcher"}),
        )
        .await;
    watcher
        .request("subscribe", json!({"channel": session}))
        .await;
    let turn = |id: &str, text: &str, model: &str| {
        json!({
            "type": "chat/turnStarted",
            "turnId": id,
            "startedAt": "2026-12-07T12:00:00.000Z",
            "message": {"text": text, "origin": {"kind": "user"}, "model": {"id": model}},
        })
    };
    let spawns = || -> Vec<Value> {
        std::fs::read_to_string(dir.path().join("spawn-log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("spawn log json"))
            .collect()
    };

    client
        .dispatch(&chat, turn("t-1", "hello", "stub-one"))
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(spawns().len(), 1);

    // The CLI falls back to the other model during the turn.
    client
        .dispatch(&chat, turn("t-2", "model-fallback", "stub-one"))
        .await;
    let actions = client.actions_until(&chat, "chat/turnComplete").await;
    assert!(
        actions.iter().any(|action| {
            action["type"] == "chat/responsePart"
                && action["part"]["kind"] == "systemNotification"
                && action["part"]["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("The session continues on stub-two"))
        }),
        "the chat shows no notice: {actions:?}"
    );
    loop {
        let action = watcher.next_action(&session).await;
        if action["type"] == "session/configChanged" {
            assert_eq!(action["config"]["model"], "stub-two", "{action}");
            break;
        }
    }
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    assert_eq!(
        snapshot["snapshot"]["state"]["config"]["values"]["model"],
        "stub-two"
    );

    // The live CLI already runs the fallback model.
    client
        .dispatch(&chat, turn("t-3", "hello", "stub-two"))
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    assert_eq!(spawns().len(), 1, "no new CLI for the fallback model");

    // A pick of the original model starts the CLI on it again.
    client
        .dispatch(&chat, turn("t-4", "hello", "stub-one"))
        .await;
    client.actions_until(&chat, "chat/turnComplete").await;
    let log = spawns();
    assert_eq!(log.len(), 2);
    let argv: Vec<&str> = log[1]["argv"]
        .as_array()
        .expect("argv")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        argv.windows(2).any(|pair| pair == ["--model", "stub-one"]),
        "{argv:?}"
    );
}

#[tokio::test]
async fn an_unlisted_session_surfaces_on_its_first_turn_or_dies_at_boot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    client
        .request(
            "initialize",
            json!({
                "channel": ROOT,
                "protocolVersions": ["0.9.0"],
                "clientId": "test",
                "initialSubscriptions": [ROOT],
            }),
        )
        .await;

    let session = format!("ahp-session:/unlisted-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [],
                "config": {"isolation": "folder", "unlisted": true},
            }),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let rows = listed["items"].as_array().expect("items");
    assert!(
        !rows
            .iter()
            .any(|row| row["resource"] == json!(session.clone())),
        "an unlisted birth must not list: {rows:?}"
    );

    let doomed = format!("ahp-session:/doomed-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": doomed,
                "provider": "claude",
                "workingDirectories": [],
                "config": {"unlisted": true},
            }),
        )
        .await;

    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;
    let chat = snapshot["snapshot"]["state"]["defaultChat"]
        .as_str()
        .expect("default chat")
        .to_owned();
    client.request("subscribe", json!({"channel": chat})).await;
    client
        .dispatch(&chat, turn_started("t1", "hello placeholder"))
        .await;
    let added = client.next_notification("root/sessionAdded").await;
    assert_eq!(
        added["summary"]["resource"],
        json!(session.clone()),
        "the first turn broadcasts the withheld sessionAdded"
    );
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let rows = listed["items"].as_array().expect("items");
    assert!(
        rows.iter()
            .any(|row| row["resource"] == json!(session.clone())),
        "a spoken session lists: {rows:?}"
    );

    drop(client);
    let reborn = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&reborn)).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let listed = client
        .request("listSessions", json!({"channel": ROOT}))
        .await;
    let rows = listed["items"].as_array().expect("items");
    assert!(
        rows.iter().any(|row| row["resource"] == json!(session)),
        "the spoken session survives the reboot listed: {rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row["resource"] == json!(doomed.clone())),
        "the turn-less placeholder was garbage-collected: {rows:?}"
    );
    let refused = client
        .request_any("subscribe", json!({"channel": doomed}))
        .await;
    assert!(
        refused.get("error").is_some(),
        "the collected session's channel is gone: {refused}"
    );
}

#[tokio::test]
async fn a_binary_resource_reads_as_base64() {
    use base64::Engine;
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, channel) = open_session(&mut client, dir.path()).await;

    let bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0xfe];
    let picture = dir.path().join("pic.png");
    std::fs::write(&picture, &bytes).expect("write");

    let read = client
        .request(
            "resourceRead",
            json!({"channel": channel, "uri": format!("file://{}", picture.display())}),
        )
        .await;
    assert_eq!(read["encoding"], "base64", "binary answers base64: {read}");
    assert_eq!(read["contentType"], "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(read["data"].as_str().expect("data"))
        .expect("valid base64");
    assert_eq!(decoded, bytes, "the bytes came back verbatim");

    let note = dir.path().join("note.md");
    std::fs::write(&note, "hello\n").expect("write");
    let read = client
        .request(
            "resourceRead",
            json!({"channel": channel, "uri": format!("file://{}", note.display())}),
        )
        .await;
    assert_eq!(read["encoding"], "utf-8");
    assert_eq!(read["data"], "hello\n");

    let read = client
        .request(
            "resourceRead",
            json!({
                "channel": channel,
                "uri": format!("file://{}", note.display()),
                "encoding": "base64",
            }),
        )
        .await;
    assert_eq!(read["encoding"], "base64");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(read["data"].as_str().expect("data"))
        .expect("valid base64");
    assert_eq!(String::from_utf8(decoded).expect("utf-8"), "hello\n");
}

/// Mode one, the host's half: agents edit FILES; the host owns the
/// mirror's disk reload and broadcasts the result as its own edit.
#[tokio::test]
async fn a_mirrored_files_change_broadcasts_as_the_hosts_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("agent.md");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let opened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    let channel = opened["document"].as_str().expect("a channel").to_owned();
    let v0 = opened["version"].as_str().expect("a version").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    // The agent writes the file behind the host's back. The write is
    // NOT atomic (truncate, then bytes) — a slow watcher poll can
    // catch the empty in-between and broadcast that state first; the
    // host converges over however many states it observed. Follow
    // the chain until the agent's text lands.
    std::fs::write(&file, "alpha\nAGENT\nbeta\n").unwrap();

    let mut head = v0.clone();
    let mut hops = 0;
    let action = loop {
        let action = client.next_action(&channel).await;
        assert_eq!(action["type"], "document/applied");
        assert_eq!(
            action["base"],
            head.as_str(),
            "every broadcast chains off the mirror's head"
        );
        head = action["id"].as_str().expect("an id").to_owned();
        let replacements = action["operation"]["replacements"]
            .as_array()
            .expect("replacements");
        if replacements
            .iter()
            .any(|span| span["text"].as_str().unwrap_or_default().contains("AGENT"))
        {
            break action;
        }
        hops += 1;
        assert!(hops < 4, "the agent's change never arrived: last {action}");
    };

    // The mirror moved with it: reopening reports the host edit's id.
    let reopened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    assert_eq!(reopened["document"], channel.as_str());
    assert_eq!(
        reopened["version"], action["id"],
        "the host's edit is the mirror's head"
    );
}

/// A file is replaced, not rewritten, by most writers (temp file,
/// then rename): the mirror follows the path through every
/// replacement, and through plain writes after them.
#[tokio::test]
async fn a_mirror_follows_its_file_through_replacements() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("replaced.md");
    std::fs::write(&file, "alpha\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let opened = client
        .request("openDocument", json!({"channel": ROOT, "uri": uri}))
        .await;
    let channel = opened["document"].as_str().expect("a channel").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    let replace = |text: &str| {
        let staged = dir.path().join(".replaced.md.tmp");
        std::fs::write(&staged, text).unwrap();
        std::fs::rename(&staged, &file).unwrap();
    };
    for (round, word) in ["FIRST", "SECOND", "THIRD", "WRITTEN"].into_iter().enumerate() {
        let text = format!("alpha\n{word}\n");
        match word {
            "WRITTEN" => std::fs::write(&file, &text).unwrap(),
            _ => replace(&text),
        }
        let arrived = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let action = client.next_action(&channel).await;
                let replacements = action["operation"]["replacements"]
                    .as_array()
                    .expect("replacements");
                if replacements
                    .iter()
                    .any(|span| span["text"].as_str().unwrap_or_default().contains(word))
                {
                    break;
                }
            }
        })
        .await;
        assert!(
            arrived.is_ok(),
            "change {round} ({word}) of the file never reached the mirror"
        );
    }
}

/// An agent edits a file several times in a row, each edit a
/// replacement: the mirror ends at the text of the last one.
#[tokio::test]
async fn a_mirror_ends_at_the_last_of_quick_replacements() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("quick.md");
    std::fs::write(&file, "alpha\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let opened = client
        .request("openDocument", json!({"channel": ROOT, "uri": uri}))
        .await;
    let channel = opened["document"].as_str().expect("a channel").to_owned();

    let replace = |text: &str| {
        let staged = dir.path().join(".quick.md.tmp");
        std::fs::write(&staged, text).unwrap();
        std::fs::rename(&staged, &file).unwrap();
    };
    for round in 0..40 {
        let last = format!("alpha\nround {round} c\n");
        replace(&format!("alpha\nround {round} a\n"));
        replace(&format!("alpha\nround {round} b\n"));
        tokio::time::sleep(std::time::Duration::from_millis(round % 5 * 20)).await;
        replace(&last);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snapshot = client
                .request("subscribe", json!({"channel": channel}))
                .await;
            let text = snapshot["snapshot"]["state"]["text"]
                .as_str()
                .expect("the text")
                .to_owned();
            if text == last {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: the mirror stayed at {text:?}, the file is {last:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

/// Mode one with unflushed client edits: the host three-way merges
/// the disk change over them — nobody's bytes lost, one broadcast.
#[tokio::test]
async fn unflushed_client_edits_survive_the_hosts_file_reload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("shared.md");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();
    let host = host_at(dir.path());
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let uri = format!("file://{}", file.display());
    let opened = client
        .request(
            "openDocument",
            json!({"channel": "hihost-fs:/local", "uri": uri}),
        )
        .await;
    let channel = opened["document"].as_str().expect("a channel").to_owned();
    let v0 = opened["version"].as_str().expect("a version").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    // A client edit the disk has not seen (unflushed typing).
    dispatch_applied(
        &mut client,
        &channel,
        &v0,
        uid(0xa1),
        insert_at(0, 0, "OURS "),
    )
    .await;
    let echo = client.next_action(&channel).await;
    assert_eq!(echo["id"], uid(0xa1).as_str());

    // The agent appends a line on disk — atomically (temp + rename),
    // so the watcher observes exactly one new state and the test
    // stays about the MERGE. Truncate-write races are the mirrored
    // broadcast test's business, not this one's.
    let staged = dir.path().join(".shared.md.tmp");
    std::fs::write(&staged, "alpha\nbeta\nAGENT\n").unwrap();
    std::fs::rename(&staged, &file).unwrap();

    let action = client.next_action(&channel).await;
    assert_eq!(action["type"], "document/applied");
    assert_eq!(
        action["base"],
        uid(0xa1).as_str(),
        "the reload chains off the client's edit, not the stale disk"
    );

    // A second subscriber sees the MERGE: typing kept, agent's line in.
    let mut witness = Client::connect(host.clone()).await;
    witness
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "witness"}),
        )
        .await;
    let snapshot = witness
        .request("subscribe", json!({"channel": channel}))
        .await;
    assert_eq!(
        snapshot["snapshot"]["state"]["text"], "OURS alpha\nbeta\nAGENT\n",
        "three-way: unflushed typing survives the agent's reload"
    );
}

// ------------------------------------------------------- the FSP engine

fn fsp_host_at(dir: &Path) -> Arc<agent_host::server::Host> {
    agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir),
        codex_binary: "false".to_owned(),
        claude_home: dir.join("dot-claude"),
        codex_home: dir.join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: Some(agent_host::testing::fake_fsp_command(dir)),
        fsp_data_dir: dir.join("fsp"),
        ceh: None,
    })
}

async fn await_fsp_log(dir: &Path, seen: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    for _ in 0..100 {
        let log = agent_host::testing::fsp_log(dir);
        if seen(&log) {
            return log;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!(
        "fsp log never showed the expected traffic: {:?}",
        agent_host::testing::fsp_log(dir)
    );
}

#[tokio::test]
async fn fsp_engine_serves_locations_and_both_search_lanes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join(".git")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    // The streaming producer rides the fake's $/progress batch.
    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "needle"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(false), "{state}");
    let locations = state["locations"].as_array().expect("locations");
    assert_eq!(locations.len(), 1, "{state}");
    let first = &locations[0];
    assert!(first["uri"].as_str().expect("uri").ends_with("hit.md"));
    assert_eq!(
        (
            first["line"].clone(),
            first["column"].clone(),
            first["length"].clone()
        ),
        (json!(0), json!(4), json!(6)),
        "{state}"
    );
    assert_eq!(first["context"], "the needle here");
    assert_eq!(first["contextColumnStart"], json!(0));

    // Quick-open path lane: ranking lives in the FSP server, and its
    // score order IS the wire order (the fake scores zeta above
    // alpha) — nothing re-sorts a fuzzy answer (ahp-search.md §2.5).
    let found = client
        .request(
            "search",
            json!({"channel": session, "query": "a", "kind": "fuzzy", "target": "path"}),
        )
        .await;
    let hits: Vec<&str> = found["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|hit| hit.as_str().expect("uri"))
        .collect();
    assert_eq!(hits.len(), 2, "{found}");
    assert!(
        hits[0].ends_with("zeta.rs") && hits[1].ends_with("alpha.rs"),
        "{hits:?}"
    );

    // Content lane: textSearch capped at one match per file, deduped
    // to URIs.
    let found = client
        .request(
            "search",
            json!({"channel": session, "query": "kit", "target": "content"}),
        )
        .await;
    let hits = found["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "{found}");
    assert!(hits[0].as_str().expect("uri").ends_with("hit.md"));
    assert_eq!(found["truncated"], json!(false));

    // Unregistered scopes ride FSP too — the local-fs world names a
    // concrete folder and the server scan-serves it (docs/file-search.md
    // §6; PROTOCOL §6 dirs).
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).expect("mkdir");
    let outside = outside.canonicalize().expect("canonical");
    let minted = client
        .request(
            "searchLocations",
            json!({
                "channel": "hihost-fs:/local",
                "folders": [format!("file://{}", outside.display())],
                "query": "needle",
            }),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    let locations = state["locations"].as_array().expect("locations");
    assert_eq!(locations.len(), 1, "{state}");
    assert!(
        locations[0]["uri"]
            .as_str()
            .expect("uri")
            .contains("outside"),
        "the unregistered scope was asked of FSP: {state}"
    );

    // The engine registered the session's working directory — either in
    // initialize or through a folder change before the first search.
    let log = agent_host::testing::fsp_log(dir.path());
    let registered = log.iter().any(|msg| {
        let folders = if msg["method"] == "initialize" {
            msg["params"]["searchFolders"].clone()
        } else if msg["method"] == "workspace/didChangeSearchFolders" {
            msg["params"]["event"]["added"].clone()
        } else {
            return false;
        };
        folders.as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|folder| folder["uri"].as_str().is_some_and(|uri| uri.contains("ws")))
        })
    });
    assert!(registered, "{log:?}");
}

#[tokio::test]
async fn fsp_engine_serves_the_symbol_lane() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join(".git")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let minted = client
        .request(
            "symbolLocations",
            json!({"channel": session, "query": "getLayer"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(false), "{state}");
    let locations = state["locations"].as_array().expect("locations");
    assert_eq!(locations.len(), 1, "{state}");
    let hit = &locations[0];
    assert!(hit["uri"].as_str().expect("uri").ends_with("sym.rs"));
    // The declaration NAME's own span is the location, its signature
    // the context (docs/ahp/ahp-locations.md §3.2).
    assert_eq!(
        (
            hit["line"].clone(),
            hit["column"].clone(),
            hit["length"].clone()
        ),
        (json!(7), json!(7), json!(8)),
        "{state}"
    );
    assert_eq!(hit["context"], "pub fn getLayer() {");
    assert_eq!(hit["contextColumnStart"], json!(0));

    // A blank query resolves done without asking the engine.
    let minted = client
        .request(
            "symbolLocations",
            json!({"channel": session, "query": "  "}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(false), "{state}");
    assert_eq!(state["locations"].as_array().expect("locations").len(), 0);
}

#[tokio::test]
async fn symbol_locations_without_an_engine_resolve_cut_off() {
    // No FSP sidecar: the one engine with a symbol vocabulary is
    // absent — the channel still answers, and resolves CUT OFF so a
    // client can tell "no index" from "no such symbol"
    // (docs/ahp/ahp-locations.md §3.2).
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    let minted = client
        .request(
            "symbolLocations",
            json!({"channel": session, "query": "getLayer"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(true), "{state}");
    assert_eq!(state["locations"].as_array().expect("locations").len(), 0);
}

#[tokio::test]
async fn initialize_advertises_the_browse_root() {
    // The protocol's remote-filesystem-browsing slot: the host's
    // suggested default directory — the user's home — which the
    // folder picker opens at (RootInfo.default_directory client-side).
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let answer = client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let home = answer["defaultDirectory"]
        .as_str()
        .expect("the browse root");
    assert!(home.starts_with("file://"), "{home}");
    let path = home.strip_prefix("file://").unwrap();
    assert!(
        std::path::Path::new(path).is_dir(),
        "the advertised root exists: {home}"
    );
}

#[tokio::test]
async fn fsp_overlays_replay_at_spawn_and_stream_after() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    std::fs::write(root.join("doc.md"), "hello\n").expect("write");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    // Open BEFORE the engine ever spawns: the didOpen must arrive by
    // replay when the first search brings the server up.
    let uri = format!("file://{}", root.join("doc.md").display());
    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("channel").to_owned();
    let v0 = opened["version"].as_str().expect("uid").to_owned();
    client
        .request("subscribe", json!({"channel": document}))
        .await;

    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "needle"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;

    let log = await_fsp_log(dir.path(), |log| {
        log.iter()
            .any(|msg| msg["method"] == "textDocument/didOpen")
    })
    .await;
    let did_open = log
        .iter()
        .find(|msg| msg["method"] == "textDocument/didOpen")
        .expect("didOpen");
    assert_eq!(did_open["params"]["textDocument"]["text"], "hello\n");
    assert!(did_open["params"]["textDocument"]["uri"]
        .as_str()
        .expect("uri")
        .ends_with("doc.md"));

    // A live edit streams as didChange (utf-8 columns, reverse order).
    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0xf5b),
        insert_at(0, 0, "hot "),
    )
    .await;
    let log = await_fsp_log(dir.path(), |log| {
        log.iter()
            .any(|msg| msg["method"] == "textDocument/didChange")
    })
    .await;
    let did_change = log
        .iter()
        .find(|msg| msg["method"] == "textDocument/didChange")
        .expect("didChange");
    assert_eq!(
        did_change["params"]["contentChanges"][0]["text"], "hot ",
        "{did_change}"
    );
}

#[tokio::test]
async fn fsp_gone_falls_to_the_walk_and_the_respawn_recovers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    std::fs::write(root.join("walk.md"), "say die-now twice\n").expect("write");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    // "die-now" kills the fake before it answers: nothing streamed, so
    // the request falls to the naive walk — and still answers.
    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "die-now"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(
        &mut client,
        &channel,
        subscribed["snapshot"]["state"].clone(),
    )
    .await;
    assert_eq!(state["truncated"], json!(false), "{state}");
    let locations = state["locations"].as_array().expect("locations");
    assert_eq!(
        locations.len(),
        1,
        "the walk served the crash window: {state}"
    );
    assert!(locations[0]["uri"]
        .as_str()
        .expect("uri")
        .ends_with("walk.md"));

    // Past the respawn backoff the next request lands on a fresh server.
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let found = client
        .request(
            "search",
            json!({"channel": session, "query": "a", "kind": "fuzzy", "target": "path"}),
        )
        .await;
    let hits = found["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 2, "the respawned engine answers: {found}");
    let inits = agent_host::testing::fsp_log(dir.path())
        .iter()
        .filter(|msg| msg["method"] == "initialize")
        .count();
    assert_eq!(inits, 2, "one spawn, one respawn");
}

#[tokio::test]
async fn fsp_unsubscribe_cancels_through_the_wire() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    // "slow" parks server-side until $/cancelRequest arrives.
    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": "slow"}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    client
        .request("subscribe", json!({"channel": channel}))
        .await;
    client
        .request("unsubscribe", json!({"channel": channel}))
        .await;

    await_fsp_log(dir.path(), |log| {
        log.iter().any(|msg| msg["method"] == "$/cancelRequest")
    })
    .await;
}

async fn drain_position_rows(
    client: &mut Client,
    session: &str,
    query: &str,
) -> Vec<(String, u64, u64, u64)> {
    let minted = client
        .request(
            "searchLocations",
            json!({"channel": session, "query": query}),
        )
        .await;
    let channel = minted["channel"].as_str().expect("channel").to_owned();
    let subscribed = client
        .request("subscribe", json!({"channel": channel}))
        .await;
    let state = drain_locations(client, &channel, subscribed["snapshot"]["state"].clone()).await;
    let mut rows: Vec<(String, u64, u64, u64)> = state["locations"]
        .as_array()
        .expect("locations")
        .iter()
        .map(|location| {
            (
                location["uri"].as_str().expect("uri").to_owned(),
                location["line"].as_u64().expect("line"),
                location["column"].as_u64().expect("column"),
                location["length"].as_u64().expect("length"),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// Parity against a REAL fsp-server (docs/file-search.md §9): run with
/// `HIMARK_FSP_E2E=<path to fsp-server> cargo test -p agent-host fsp_real`.
/// CI has no internal binary and skips.
#[tokio::test]
async fn fsp_real_server_parity() {
    let Ok(binary) = std::env::var("HIMARK_FSP_E2E") else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    std::fs::create_dir_all(root.join(".git")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    std::fs::write(
        root.join("src/lib.rs"),
        "fn seek() {}\n// 𐐷 seek beyond ascii\nseek();\n",
    )
    .expect("write");
    std::fs::write(root.join("README.md"), "nothing to seek\nplain\n").expect("write");
    std::fs::write(root.join("skip.png"), b"seek\x00binary").expect("write");

    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir.path()),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: Some(binary),
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
    });
    let mut client = Client::connect(host).await;
    let (session, _chat) = open_session(&mut client, &root).await;

    // Oracle: the naive walk over the same tree, same query.
    let oracle = |query: &str| {
        let query = hifind::SearchQuery {
            term: query.to_owned(),
            kind: himark_ahp_ext_types::search::SearchKind::Text,
            case_sensitive: false,
            target: himark_ahp_ext_types::search::SearchTarget::Content,
        };
        let emitted = std::sync::Mutex::new(Vec::new());
        let leash = std::sync::atomic::AtomicBool::new(false);
        hifind::scan_locations(&[root.clone()], &query, 10_000, &leash, &|batch| {
            let base = batch.relative.clone();
            let mut rows = emitted.lock().unwrap();
            for found in batch.matches {
                rows.push((
                    format!("file://{}", root.join(&base).display()),
                    found.line as u64,
                    found.column as u64,
                    found.length as u64,
                ));
            }
        })
        .expect("oracle scan");
        let mut rows = emitted.into_inner().unwrap();
        rows.sort();
        rows
    };

    // The multibyte line makes byte-column agreement observable.
    let fsp_rows = drain_position_rows(&mut client, &session, "seek").await;
    assert_eq!(fsp_rows, oracle("seek"), "engines disagree on positions");
    assert!(fsp_rows.len() >= 3, "{fsp_rows:?}");

    // Overlay truth: an unflushed edit is searchable at its live position.
    let uri = format!("file://{}", root.join("src/lib.rs").display());
    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let document = opened["document"].as_str().expect("channel").to_owned();
    let v0 = opened["version"].as_str().expect("uid").to_owned();
    client
        .request("subscribe", json!({"channel": document}))
        .await;
    dispatch_applied(
        &mut client,
        &document,
        &v0,
        uid(0xe2e),
        insert_at(1, 3, "OVERLAY_TOKEN "),
    )
    .await;
    let rows = drain_position_rows(&mut client, &session, "OVERLAY_TOKEN").await;
    assert_eq!(rows.len(), 1, "the unflushed edit is searched: {rows:?}");
    assert_eq!(
        (rows[0].1, rows[0].2, rows[0].3),
        (1, 3, "OVERLAY_TOKEN".len() as u64),
        "utf-8 positions hold through the overlay: {rows:?}"
    );

    // Quick-open parity: fuzzy path search finds the file by subsequence.
    let found = client
        .request(
            "search",
            json!({"channel": session, "query": "lbrs", "kind": "fuzzy", "target": "path"}),
        )
        .await;
    let hits = found["hits"].as_array().expect("hits");
    assert!(
        hits.iter()
            .any(|hit| hit.as_str().expect("uri").ends_with("src/lib.rs")),
        "{found}"
    );
}

#[tokio::test]
async fn fsp_registers_only_open_sessions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let opened = dir.path().join("opened");
    let dormant = dir.path().join("dormant");
    let loose = dir.path().join("loose");
    std::fs::create_dir_all(opened.join(".git")).expect("mkdir");
    std::fs::create_dir_all(dormant.join(".git")).expect("mkdir");
    std::fs::create_dir_all(&loose).expect("mkdir");
    let opened = opened.canonicalize().expect("canonical");
    let loose = loose.canonicalize().expect("canonical");
    let host = fsp_host_at(dir.path());
    let mut client = Client::connect(host).await;

    // A listed-but-never-opened session — the catalog shape: a host
    // boots with every manifest it ever stored, and indexing that
    // union would watch a user's whole session history
    // (docs/file-search.md §5).
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    client
        .request(
            "createSession",
            json!({
                "channel": "ahp-session:/dormant",
                "provider": "claude",
                "workingDirectories": [format!("file://{}", dormant.display())],
                "config": {"isolation": "folder"},
            }),
        )
        .await;

    let session = "ahp-session:/opened".to_owned();
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [
                    format!("file://{}", opened.display()),
                    format!("file://{}", loose.display()),
                ],
                "config": {"isolation": "folder"},
            }),
        )
        .await;
    client
        .request("subscribe", json!({"channel": session}))
        .await;

    // The subscription is the indexing ask: the engine spawns with
    // the OPEN session's folder and never hears of the dormant one.
    let log = await_fsp_log(dir.path(), |log| {
        log.iter().any(|msg| msg["method"] == "initialize")
    })
    .await;
    let mentions =
        |log: &[Value], needle: &str| log.iter().any(|msg| msg.to_string().contains(needle));
    assert!(mentions(&log, "opened"), "{log:?}");
    assert!(!mentions(&log, "dormant"), "{log:?}");
    // Only git repositories register: what fits git fits the index;
    // a loose folder is scan-served per request instead.
    assert!(!mentions(&log, "loose"), "{log:?}");

    // The last unsubscribe releases the folder.
    client
        .request("unsubscribe", json!({"channel": session}))
        .await;
    let log = await_fsp_log(dir.path(), |log| {
        log.iter().any(|msg| {
            msg["method"] == "workspace/didChangeSearchFolders"
                && msg["params"]["event"]["removed"]
                    .to_string()
                    .contains("opened")
        })
    })
    .await;
    assert!(!mentions(&log, "dormant"), "{log:?}");
}

// ----------------------------------------------------------------------
// The "New worktree" tick.

#[tokio::test]
async fn a_worktree_session_works_in_the_worktree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("mkdir");
    let repo = repo.canonicalize().expect("canonical");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "core.fsmonitor=false", "-C"])
            .arg(&repo)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(repo.join("README.md"), "# readme\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "seed"]);

    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/wt-{}", std::process::id());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [format!("file://{}", repo.display())],
                "config": {"worktree": true},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;

    // The workspace folder IS the worktree — not the original checkout.
    let shown = snapshot["snapshot"]["state"]["workingDirectories"][0]
        .as_str()
        .expect("a directory")
        .to_owned();
    assert!(
        shown.contains("/.claude/worktrees/agent-"),
        "the session shows the worktree: {shown}"
    );
    let path = shown.strip_prefix("file://").expect("a file uri");
    assert!(
        std::path::Path::new(path).join("README.md").exists(),
        "the worktree is checked out at {path}"
    );
    // And the config tells the truth.
    assert_eq!(
        snapshot["snapshot"]["state"]["config"]["values"]["worktree"],
        json!(true)
    );
}

#[tokio::test]
async fn a_worktree_tick_outside_git_works_in_place() {
    let dir = tempfile::tempdir().expect("tempdir");
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).expect("mkdir");

    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    client
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = format!("ahp-session:/wt-plain-{}", std::process::id());
    let uri = format!("file://{}", plain.display());
    client
        .request(
            "createSession",
            json!({
                "channel": session,
                "provider": "claude",
                "workingDirectories": [uri],
                "config": {"worktree": true},
            }),
        )
        .await;
    let snapshot = client
        .request("subscribe", json!({"channel": session}))
        .await;

    // No repository to fork: the directory stands, and the config
    // says so rather than pretending.
    assert_eq!(
        snapshot["snapshot"]["state"]["workingDirectories"],
        json!([format!("file://{}", plain.display())])
    );
    assert_eq!(
        snapshot["snapshot"]["state"]["config"]["values"]["worktree"],
        json!(false)
    );
}

/// docs/channels.md §7: a client holds a dispatched action as a
/// speculation until the host's envelope comes back with the client's
/// `origin`. The host answers every dispatch with exactly one.
#[tokio::test]
async fn a_dispatch_is_answered_with_its_origin_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;

    client
        .dispatch_as(&chat, 7, turn_started("t-origin", "hello"))
        .await;
    let answer = client.next_envelope(&chat).await;
    assert_eq!(answer["action"]["type"], "chat/turnStarted", "{answer}");
    assert_eq!(
        answer["origin"],
        json!({"clientId": "test", "clientSeq": 7}),
        "{answer}"
    );
    assert!(answer.get("rejectionReason").is_none(), "{answer}");

    // What the host does of its own carries no origin.
    loop {
        let envelope = client.next_envelope(&chat).await;
        assert!(envelope.get("origin").is_none(), "{envelope}");
        if envelope["action"]["type"] == "chat/turnComplete" {
            break;
        }
    }
}

/// docs/channels.md §7: a client that reconnects sends again every
/// dispatch that the replay did not answer. A dispatch that the host
/// still reads from the connection it replaced is not applied, or the
/// action would be applied twice.
#[tokio::test]
async fn a_dispatch_from_a_connection_that_its_client_replaced_is_not_applied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut replaced = Client::connect(Arc::clone(&host)).await;
    let (session, _chat) = open_session(&mut replaced, dir.path()).await;

    let mut reborn = Client::connect(Arc::clone(&host)).await;
    reborn
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    reborn
        .request(
            "reconnect",
            json!({
                "channel": ROOT,
                "clientId": "test",
                "lastSeenServerSeq": 1_000_000,
                "subscriptions": [session.clone()],
            }),
        )
        .await;

    let late = dir.path().join("late");
    let again = dir.path().join("again");
    std::fs::create_dir_all(&late).expect("late");
    std::fs::create_dir_all(&again).expect("again");
    let folder = |path: &Path| {
        json!({
            "type": "session/workingDirectorySet",
            "directory": format!("file://{}", path.display()),
        })
    };
    replaced.dispatch_as(&session, 5, folder(&late)).await;
    // The host has read the dispatch once it answers a request that
    // was written after it.
    replaced.request("listSessions", json!({"channel": ROOT})).await;

    reborn.dispatch_as(&session, 6, folder(&again)).await;
    let heard = reborn.next_envelope(&session).await;
    assert_eq!(heard["origin"]["clientSeq"], 6, "{heard}");
    assert_eq!(heard["action"], folder(&again), "{heard}");
}

/// The host may apply another action than it was sent: a turn started
/// while one is live is queued. The `origin` is on what it applied.
#[tokio::test]
async fn the_answer_to_a_dispatch_is_the_action_the_host_applied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(host).await;
    let (_session, chat) = open_session(&mut client, dir.path()).await;
    park_a_turn(&mut client, &chat, "t-park").await;

    client
        .dispatch_as(&chat, 8, turn_started("t-second", "hello"))
        .await;
    let queued = client.next_envelope(&chat).await;
    assert_eq!(queued["action"]["type"], "chat/pendingMessageSet", "{queued}");
    assert_eq!(queued["origin"]["clientSeq"], 8, "{queued}");

    // Cancelling the queued id removes it from the queue: that is the
    // answer to the cancel.
    client
        .dispatch_as(
            &chat,
            9,
            json!({"type": "chat/turnCancelled", "turnId": "t-second", "duration": 0}),
        )
        .await;
    let removed = client.next_envelope(&chat).await;
    assert_eq!(
        removed["action"]["type"], "chat/pendingMessageRemoved",
        "{removed}"
    );
    assert_eq!(removed["origin"]["clientSeq"], 9, "{removed}");
}

/// A dispatch that the host applies nothing for is rejected: the
/// action as it was sent, with the `origin` and a `rejectionReason`,
/// to the client that sent it and to nobody else.
#[tokio::test]
async fn a_dispatch_the_host_does_not_apply_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host = host_at(dir.path());
    let mut client = Client::connect(Arc::clone(&host)).await;
    let (session, _chat) = open_session(&mut client, dir.path()).await;
    let mut other = Client::connect(host).await;
    other
        .request(
            "initialize",
            json!({"channel": ROOT, "protocolVersions": ["0.9.0"], "clientId": "other"}),
        )
        .await;
    other.request("subscribe", json!({"channel": session})).await;

    let refused = json!({"type": "session/workingDirectorySet", "directory": "not-a-file-uri"});
    client.dispatch_as(&session, 3, refused.clone()).await;
    let answer = client.next_envelope(&session).await;
    assert_eq!(answer["action"], refused, "{answer}");
    assert_eq!(
        answer["origin"],
        json!({"clientId": "test", "clientSeq": 3}),
        "{answer}"
    );
    assert!(answer["rejectionReason"].is_string(), "{answer}");

    // The next thing the other client hears on the channel is an
    // action that was applied.
    let granted = json!({
        "type": "session/workingDirectorySet",
        "directory": format!("file://{}", dir.path().display()),
    });
    client.dispatch_as(&session, 4, granted).await;
    let heard = other.next_envelope(&session).await;
    assert!(heard.get("rejectionReason").is_none(), "{heard}");
    assert_eq!(heard["origin"]["clientSeq"], 4, "{heard}");
}
