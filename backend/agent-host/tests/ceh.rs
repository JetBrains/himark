// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The host as a client of the Code Engine Host (docs/code-engine.md
//! §11): against a stub that speaks the control protocol, and, opt-in,
//! against a REAL host. For the real one, `HIMARK_CEH_E2E_ROOT` names
//! a checkout whose `.idecli` enables the IntelliJ server,
//! `HIMARK_CEH_E2E_FILE` a Java or Kotlin file of it, and
//! `HIMARK_CEH_E2E_SYMBOL` a name that the file declares. Without the
//! variables that test passes without a check.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

struct Client {
    write: tokio::net::unix::OwnedWriteHalf,
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    next_id: u64,
    /// The messages that arrived while a request waited for its answer.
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

    async fn send(&mut self, value: Value) {
        self.write
            .write_all(format!("{value}\n").as_bytes())
            .await
            .expect("send");
    }

    /// The whole response, error included.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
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

    /// The next action of a channel, from the kept messages first.
    async fn next_action(&mut self, channel: &str) -> Value {
        let of_channel = |message: &Value| {
            message["method"] == "action" && message["params"]["channel"] == channel
        };
        let kept = self.pending.iter().position(of_channel);
        match kept.and_then(|at| self.pending.remove(at)) {
            Some(message) => message["params"]["action"].clone(),
            None => loop {
                let line = self.lines.next_line().await.expect("read").expect("open");
                let message: Value = serde_json::from_str(&line).expect("json");
                if of_channel(&message) {
                    break message["params"]["action"].clone();
                }
            },
        }
    }

    /// Ask until the server answers: the first open can install a
    /// version, and the host answers `NoLanguageServer` meanwhile.
    async fn ask(&mut self, method: &str, params: Value) -> Value {
        let deadline = Instant::now() + Duration::from_secs(900);
        loop {
            let response = self.request(method, params.clone()).await;
            match response.get("error") {
                None => return response["result"].clone(),
                Some(error) => {
                    assert!(
                        Instant::now() < deadline && error["code"] == -33002,
                        "{method} failed: {error}"
                    );
                    eprintln!("waiting: {}", error["message"]);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }
}

/// A stub of the Code Engine Host: cleartext HTTP/2 on a unix
/// socket, one launch set for every path under `root`, 404
/// `not-configured` for every other path. It keeps the reports, and
/// a test can change the set that the next open answers.
struct StubCeh {
    endpoint: std::path::PathBuf,
    set: Arc<std::sync::Mutex<Value>>,
    reports: Arc<std::sync::Mutex<Vec<Value>>>,
    /// The answer of `GET /v1/search/daemon`; `Null` answers as a
    /// host below the level of the route does.
    search: Arc<std::sync::Mutex<Value>>,
}

impl StubCeh {
    fn start(dir: &std::path::Path, root: String, set: Value) -> StubCeh {
        use http_body_util::{BodyExt, Full};
        use hyper::body::Bytes;
        let endpoint = dir.join("ceh.sock");
        let listener = tokio::net::UnixListener::bind(&endpoint).expect("bind");
        let reports = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = Arc::clone(&reports);
        let set = Arc::new(std::sync::Mutex::new(set));
        let answered = Arc::clone(&set);
        let search = Arc::new(std::sync::Mutex::new(Value::Null));
        let searched = Arc::clone(&search);
        tokio::spawn(async move {
            let set = answered;
            while let Ok((stream, _)) = listener.accept().await {
                let (root, set, kept) = (root.clone(), set.clone(), Arc::clone(&kept));
                let searched = Arc::clone(&searched);
                let service = hyper::service::service_fn(
                    move |request: hyper::Request<hyper::body::Incoming>| {
                        let (root, set, kept) = (root.clone(), set.clone(), Arc::clone(&kept));
                        let searched = Arc::clone(&searched);
                        async move {
                            let method = request.method().as_str().to_owned();
                            let path = request.uri().path().to_owned();
                            let bytes = request
                                .into_body()
                                .collect()
                                .await
                                .expect("body")
                                .to_bytes();
                            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                            let (status, answer) = match (method.as_str(), path.as_str()) {
                                ("GET", "/v1/status") => (200, json!({"version": "stub"})),
                                ("POST", "/v1/sessions") => (
                                    201,
                                    json!({
                                "sessionId": "s1", "token": "t", "protocolVersion": 2,
                                "apiLevel": 11, "hostVersion": "stub", "leaseSeconds": 30}),
                                ),
                                ("POST", "/v2/workspaces/open")
                                    if body["path"]
                                        .as_str()
                                        .is_some_and(|path| path.starts_with(&root)) =>
                                {
                                    (200, set.lock().expect("set").clone())
                                }
                                ("POST", "/v2/workspaces/open") => (
                                    404,
                                    json!({
                                "code": "not-found", "message": "no .idecli project configuration governs it",
                                "details": {"reason": "not-configured", "path": body["path"]}}),
                                ),
                                ("GET", "/v1/search/daemon")
                                    if !searched.lock().expect("search").is_null() =>
                                {
                                    (200, searched.lock().expect("search").clone())
                                }
                                ("POST", path) if path.ends_with("/reports") => {
                                    kept.lock().expect("reports").push(body);
                                    (200, Value::Null)
                                }
                                _ => (204, Value::Null),
                            };
                            let payload = match answer {
                                Value::Null => String::new(),
                                answer => answer.to_string(),
                            };
                            Ok::<_, std::convert::Infallible>(
                                hyper::Response::builder()
                                    .status(status)
                                    .body(Full::new(Bytes::from(payload)))
                                    .expect("response"),
                            )
                        }
                    },
                );
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http2::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                    .await;
                });
            }
        });
        StubCeh {
            endpoint,
            set,
            reports,
            search,
        }
    }

    fn config(&self, dir: &std::path::Path) -> agent_host::ceh::CehConfig {
        agent_host::ceh::CehConfig {
            binary: None,
            state_dir: dir.to_path_buf(),
            endpoint: self.endpoint.clone(),
        }
    }
}

/// A language server that counts utf-16 code units, as the IntelliJ
/// server does: its `initialize` result names no position encoding.
/// A hover answers the position it received, the `MARK` of its
/// environment and the option of its `initialize`; an open publishes
/// one diagnostic at utf-16 column 14 with the language id.
const UTF16_LS: &str = r#"
import json, os, sys
def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit(0)
        line = line.strip()
        if not line: break
        if line.lower().startswith(b"content-length:"): length = int(line.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(length))
def send(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
option = None
while True:
    message = read()
    method, ident, params = message.get("method"), message.get("id"), message.get("params") or {}
    if method == "initialize":
        option = (params.get("initializationOptions") or {}).get("option")
        send({"jsonrpc": "2.0", "id": ident, "result": {"capabilities": {"hoverProvider": True}}})
    elif method == "textDocument/didOpen":
        document = params["textDocument"]
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
            "uri": document["uri"], "version": document["version"], "diagnostics": [{
                "range": {"start": {"line": 0, "character": 14}, "end": {"line": 0, "character": 15}},
                "message": document["languageId"]}]}})
    elif method == "textDocument/hover":
        position = params["position"]
        send({"jsonrpc": "2.0", "id": ident, "result": {
            "contents": "%d:%d:%s:%s" % (position["line"], position["character"], os.environ.get("MARK"), option),
            "range": {"start": position, "end": {"line": position["line"], "character": position["character"] + 1}}}})
    elif method == "exit":
        sys.exit(0)
    elif ident is not None:
        send({"jsonrpc": "2.0", "id": ident, "result": None})
"#;

fn python3() -> String {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join("python3"))
        .find(|candidate| candidate.is_file())
        .expect("python3 on the PATH")
        .to_string_lossy()
        .into_owned()
}

fn host_config(
    dir: &std::path::Path,
    ceh: agent_host::ceh::CehConfig,
) -> agent_host::server::HostConfig {
    agent_host::server::HostConfig {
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
        ceh: Some(ceh),
    }
}

async fn open_session(client: &mut Client, root: &std::path::Path) -> &'static str {
    client
        .request(
            "initialize",
            json!({"channel": "ahp-root://", "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = "hihost-fs:/local";
    client
        .request("subscribe", json!({"channel": session}))
        .await;
    client
        .send(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{}", root.display()),
            }},
        }))
        .await;
    session
}

/// A launch set with one Kotlin server for `root`: the script, with
/// `mark` in its environment.
fn kotlin_set(root: &str, script: &std::path::Path, mark: &str) -> Value {
    json!({
        "formatVersion": 1,
        "project": {"root": root, "configuration": format!("{root}/.idecli"), "revision": "p"},
        "roots": [root],
        "servers": [{
            "id": "kotlin-server", "serverId": "kotlin", "serviceId": "svc",
            "root": root, "order": 0, "languages": ["kotlin"],
            "languageGlobs": [{"language": "kotlin", "globs": ["*.kt"]}],
            "revision": "r1",
            "launch": {"type": "stdio", "executable": python3(), "args": [script],
                       "env": {"MARK": mark}, "cwd": root},
            "initialize": {"rootUri": format!("file://{root}"), "rootPath": root,
                           "workspaceFolders": [{"uri": format!("file://{root}"), "name": "ws"}],
                           "initializationOptions": {"option": "from-the-plan"}},
            "exitCodes": [],
            "provenance": {"source": "host", "serviceId": "svc", "version": "1.0.0", "launchId": "l-1"},
        }],
        "unavailable": [],
    })
}

/// The launch entry decides everything about the server: the command,
/// the environment, the `initialize` options and the language id. The
/// positions cross in utf-8 on the wire and in utf-16 at the server.
#[tokio::test]
async fn a_launch_entry_starts_the_server_with_converted_positions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir = dir.path().canonicalize().expect("canonical");
    let root = dir.join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    // `x` sits at utf-8 column 17 and at utf-16 column 14.
    std::fs::write(root.join("a.kt"), "val é = \"😀\"; x\n").expect("file");
    let script = dir.join("utf16-ls.py");
    std::fs::write(&script, UTF16_LS).expect("script");
    let root_text = root.to_string_lossy().into_owned();
    let stub = StubCeh::start(
        &dir,
        root_text.clone(),
        kotlin_set(&root_text, &script, "from-the-entry"),
    );
    let host = agent_host::server::Host::new(host_config(&dir, stub.config(&dir)));
    let mut client = Client::connect(host.clone()).await;
    let session = open_session(&mut client, &root).await;
    let uri = format!("file://{}", root.join("a.kt").display());

    let diagnostics = client
        .ask("lsp/diagnostics", json!({"channel": session}))
        .await["channel"]
        .as_str()
        .expect("a channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": diagnostics}))
        .await;
    client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;

    let hover = client
        .ask(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri}, "position": {"line": 0, "character": 17}}}),
        )
        .await;
    assert_eq!(
        hover["contents"], "0:14:from-the-entry:from-the-plan",
        "{hover}"
    );
    assert_eq!(hover["range"]["start"]["character"], 17, "{hover}");
    assert_eq!(hover["range"]["end"]["character"], 18, "{hover}");

    // The open reached the server after the launch set arrived, under
    // the language of the glob, and its diagnostic came back in utf-8.
    let published = client.next_action(&diagnostics).await;
    assert_eq!(
        published["diagnostics"][0]["message"], "kotlin",
        "{published}"
    );
    assert_eq!(
        published["diagnostics"][0]["range"]["start"]["character"], 17,
        "{published}"
    );

    // The readiness gate reported the execution as served.
    let deadline = Instant::now() + Duration::from_secs(10);
    while stub.reports.lock().expect("reports").is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let reports = stub.reports.lock().expect("reports").clone();
    assert_eq!(
        reports.first(),
        Some(&json!({"launchId": "l-1", "execution": 1, "revision": 1,
                     "outcome": "served", "reason": "ready"})),
        "{reports:?}"
    );
}

/// `lsp/reload` stops the server and asks for the launch set again,
/// also when the revision of the entry did not change. The open
/// document reaches the new server.
#[tokio::test]
async fn a_reload_restarts_the_server_from_a_new_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir = dir.path().canonicalize().expect("canonical");
    let root = dir.join("ws");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("a.kt"), "val a = 1\n").expect("file");
    let script = dir.join("utf16-ls.py");
    std::fs::write(&script, UTF16_LS).expect("script");
    let root_text = root.to_string_lossy().into_owned();
    let stub = StubCeh::start(
        &dir,
        root_text.clone(),
        kotlin_set(&root_text, &script, "first"),
    );
    let host = agent_host::server::Host::new(host_config(&dir, stub.config(&dir)));
    let mut client = Client::connect(host.clone()).await;
    let session = open_session(&mut client, &root).await;
    let uri = format!("file://{}", root.join("a.kt").display());
    let diagnostics = client
        .ask("lsp/diagnostics", json!({"channel": session}))
        .await["channel"]
        .as_str()
        .expect("a channel")
        .to_owned();
    client
        .request("subscribe", json!({"channel": diagnostics}))
        .await;
    client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    let hover = json!({"channel": session, "params": {
        "textDocument": {"uri": uri}, "position": {"line": 0, "character": 4}}});
    let first = client.ask("lsp/textDocument/hover", hover.clone()).await;
    assert_eq!(first["contents"], "0:4:first:from-the-plan", "{first}");
    let published = client.next_action(&diagnostics).await;
    assert_eq!(
        published["diagnostics"][0]["message"], "kotlin",
        "{published}"
    );

    // The same revision: no check of the configuration restarts it.
    *stub.set.lock().expect("set") = kotlin_set(&root_text, &script, "second");
    let reloaded = client
        .request("lsp/reload", json!({"channel": session}))
        .await;
    assert_eq!(
        reloaded["result"]["stopped"],
        json!([{"root": root_text, "serverId": "kotlin"}]),
        "{reloaded}"
    );

    let second = client.ask("lsp/textDocument/hover", hover).await;
    assert_eq!(second["contents"], "0:4:second:from-the-plan", "{second}");
    let replayed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let action = client.next_action(&diagnostics).await;
            if action["diagnostics"][0]["message"] == "kotlin" {
                break action;
            }
        }
    })
    .await
    .expect("the open document reached the new server");
    assert_eq!(replayed["uri"], uri.as_str(), "{replayed}");

    // The language servers belong to the host and serve every
    // session: a reload names the session whose workspace it is
    // for, and the host does not guess one.
    let unnamed = client
        .request("lsp/reload", json!({"channel": "ahp-root://"}))
        .await;
    assert_eq!(unnamed["error"]["code"], -32602, "{unnamed}");
}

/// A path that no `.idecli` governs keeps the built-in table.
#[tokio::test]
async fn an_unconfigured_path_takes_the_builtin_table() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir = dir.path().canonicalize().expect("canonical");
    let root = dir.join("plain");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("lib.rs"), "fn answer() -> u32 { 42 }\n").expect("file");
    let stub = StubCeh::start(&dir, "/nowhere".to_owned(), Value::Null);
    let host = agent_host::server::Host::new(host_config(&dir, stub.config(&dir)));
    let mut client = Client::connect(host.clone()).await;
    let session = open_session(&mut client, &root).await;
    let uri = format!("file://{}", root.join("lib.rs").display());

    let definition = client
        .ask(
            "lsp/textDocument/definition",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri}, "position": {"line": 0, "character": 3}}}),
        )
        .await;
    assert_eq!(definition["uri"], uri.as_str(), "{definition}");
    assert!(stub.reports.lock().expect("reports").is_empty());

    // A file that neither source serves answers at once.
    let refused = client
        .request(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": format!("file://{}/a.py", root.display())},
                "position": {"line": 0, "character": 0}}}),
        )
        .await;
    assert_eq!(refused["error"]["code"], -33002, "{refused}");
}

#[tokio::test]
async fn the_intellij_server_of_a_configured_root_answers() {
    let (Ok(root), Ok(file), Ok(symbol)) = (
        std::env::var("HIMARK_CEH_E2E_ROOT"),
        std::env::var("HIMARK_CEH_E2E_FILE"),
        std::env::var("HIMARK_CEH_E2E_SYMBOL"),
    ) else {
        eprintln!("HIMARK_CEH_E2E_ROOT, _FILE and _SYMBOL are not set: nothing checked");
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let host = agent_host::server::Host::new(agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        language_servers: Vec::new(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: Some(agent_host::ceh::CehConfig::discover().expect("a Code Engine Host")),
    });
    let mut client = Client::connect(host.clone()).await;
    client
        .request(
            "initialize",
            json!({"channel": "ahp-root://", "protocolVersions": ["0.9.0"], "clientId": "test"}),
        )
        .await;
    let session = "hihost-fs:/local";
    client
        .request("subscribe", json!({"channel": session}))
        .await;
    client
        .send(json!({
            "jsonrpc": "2.0", "method": "dispatchAction",
            "params": {"channel": session, "action": {
                "type": "session/workingDirectorySet",
                "directory": format!("file://{root}"),
            }},
        }))
        .await;
    let uri = format!("file://{file}");
    let text = std::fs::read_to_string(&file).expect("the file");
    let (line, column) = text
        .lines()
        .enumerate()
        .find_map(|(line, content)| content.find(&symbol).map(|column| (line, column)))
        .expect("the symbol is in the file");

    // The open reaches the server through the feed lane, whenever the
    // launch set arrives.
    let opened = client
        .request("openDocument", json!({"channel": session, "uri": uri}))
        .await;
    assert!(opened.get("error").is_none(), "{opened}");

    let position = json!({"line": line, "character": column + 1});
    let hover = client
        .ask(
            "lsp/textDocument/hover",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri}, "position": position}}),
        )
        .await;
    eprintln!(
        "hover: {}",
        hover.to_string().chars().take(300).collect::<String>()
    );
    assert!(hover.to_string().contains(&symbol), "{hover}");

    let references = client
        .ask(
            "lsp/textDocument/references",
            json!({"channel": session, "params": {
                "textDocument": {"uri": uri}, "position": position,
                "context": {"includeDeclaration": true}}}),
        )
        .await;
    let count = references.as_array().map_or(0, Vec::len);
    eprintln!("references: {count}");
    assert!(count > 0, "{references}");

    let tokens = client
        .ask(
            "lsp/textDocument/semanticTokens/full",
            json!({"channel": session, "params": {"textDocument": {"uri": uri}}}),
        )
        .await;
    let data = tokens["data"].as_array().map_or(0, Vec::len);
    eprintln!("semantic tokens: {} integers", data);
    assert!(data > 0, "{tokens}");

    let capabilities = client
        .ask("lsp/capabilities", json!({"channel": session, "uri": uri}))
        .await;
    assert!(
        capabilities["capabilities"]["hoverProvider"].is_boolean()
            || capabilities["capabilities"]["hoverProvider"].is_object(),
        "{capabilities}"
    );
}

/// A search daemon on a Unix socket: every connection gets a fake FSP
/// server of its own on the socket. Answers the count of connections.
fn fake_search_daemon(
    dir: &std::path::Path,
    socket: &std::path::Path,
) -> Arc<std::sync::atomic::AtomicUsize> {
    let listener = std::os::unix::net::UnixListener::bind(socket).expect("bind");
    let command = agent_host::testing::fake_fsp_command(dir);
    let dialed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&dialed);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let read = std::os::fd::OwnedFd::from(stream.try_clone().expect("clone"));
            let write = std::os::fd::OwnedFd::from(stream);
            let mut parts = command.split_whitespace();
            let mut child = std::process::Command::new(parts.next().expect("command"))
                .args(parts)
                .stdin(std::process::Stdio::from(read))
                .stdout(std::process::Stdio::from(write))
                .spawn()
                .expect("fake fsp");
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    });
    dialed
}

/// The host has no `fsp-server` of its own. CEH names the socket of
/// the shared daemon, and the engine dials it: the daemon gets the
/// `initialize` with the folder of the session, and no private server
/// starts.
#[tokio::test]
async fn the_search_engine_dials_the_daemon_that_ceh_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join(".git")).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    let socket = dir.path().join("daemon.sock");
    let dialed = fake_search_daemon(dir.path(), &socket);

    let stub = StubCeh::start(dir.path(), root.display().to_string(), Value::Null);
    *stub.search.lock().expect("search") = json!({
        "transport": "unix", "address": socket, "dataDir": dir.path().join("shared")});
    let host = agent_host::server::Host::new(host_config(
        dir.path(),
        agent_host::ceh::CehConfig {
            binary: None,
            state_dir: dir.path().to_path_buf(),
            endpoint: stub.endpoint.clone(),
        },
    ));
    let mut client = Client::connect(host).await;
    open_session(&mut client, &root).await;

    let folder = format!("file://{}", root.display());
    let mut initialized = false;
    for _ in 0..200 {
        initialized = agent_host::testing::fsp_log(dir.path())
            .iter()
            .any(|message| {
                message["method"] == "initialize"
                    && message["params"]["searchFolders"]
                        .as_array()
                        .is_some_and(|folders| folders.iter().any(|entry| entry["uri"] == folder))
            });
        if initialized {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        initialized,
        "the daemon got no initialize with the folder: {:?}",
        agent_host::testing::fsp_log(dir.path())
    );
    assert_eq!(
        dialed.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one dial of the daemon"
    );
    assert!(
        !dir.path().join("fsp").exists(),
        "no private server made its data directory"
    );
}
