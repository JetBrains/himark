// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use himark_ahp_ext_types::documents::{TextOperation, Uid};
use serde_json::{json, Value};

use crate::lsp_positions::{self, Direction, Texts};

const INIT_ID: i64 = 0;
/// A server that failed this often within `FAILURE_WINDOW` is not
/// started again until the window passes.
const FAILURE_LIMIT: usize = 3;
const FAILURE_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
/// Files read only to convert the positions of an answer stay bounded.
const TEXT_READ_CAP: u64 = 8 * 1024 * 1024;

pub(crate) enum LsEvent {
    Diagnostics {
        uri: String,

        version: Option<i64>,
        diagnostics: Value,
    },
    Progress,
    /// The readiness gate of the server passed (docs/code-engine.md
    /// §7.3).
    Ready,
    /// The process ended and was reaped.
    Exited(Exit),
}

pub(crate) struct Exit {
    pub(crate) code: Option<i32>,
    pub(crate) signal: Option<i32>,
    /// The host chose the stop.
    pub(crate) chosen: bool,
    pub(crate) ready: bool,
    /// A judgment made during the run, such as a refused `initialize`.
    pub(crate) judgment: Option<String>,
}

/// One server per root and server id: several servers can serve one
/// root (docs/code-engine.md §7.1).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ServerKey {
    pub(crate) root: PathBuf,
    pub(crate) server_id: String,
}

/// What a server starts from: a launch entry of the Code Engine Host,
/// or a row of the built-in table.
pub(crate) struct Launch {
    pub(crate) executable: String,
    pub(crate) args: Vec<String>,
    /// The complete environment of the child. `None` = the host's own
    /// with the extended `PATH`, for the built-in table.
    pub(crate) env: Option<HashMap<String, String>>,
    pub(crate) cwd: PathBuf,
    /// `rootUri`, `rootPath`, `workspaceFolders` and
    /// `initializationOptions` as the entry names them. `None` = the
    /// host composes them from the root.
    pub(crate) initialize: Option<Value>,
    /// The revision of the entry; empty for the built-in table.
    pub(crate) revision: String,
    pub(crate) report: Option<crate::ceh::ReportTarget>,
    pub(crate) license_codes: Vec<i32>,
    /// Where the standard error of the child goes.
    pub(crate) log: Option<PathBuf>,
}

impl Launch {
    /// A row of the built-in table: a command line, split on spaces.
    pub(crate) fn builtin(command: &str, root: &Path) -> Launch {
        let mut parts = command.split_whitespace().map(str::to_owned);
        Launch {
            executable: parts.next().unwrap_or_default(),
            args: parts.collect(),
            env: None,
            cwd: root.to_path_buf(),
            initialize: None,
            revision: String::new(),
            report: None,
            license_codes: Vec::new(),
            log: None,
        }
    }
}

pub(crate) fn discover_rust_analyzer() -> String {
    if let Ok(command) = std::env::var("HIMARK_RUST_ANALYZER") {
        return command;
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("rust-analyzer");
            if crate::claude::is_executable(&candidate) {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for known in [
        format!("{home}/.cargo/bin/rust-analyzer"),
        "/opt/homebrew/bin/rust-analyzer".to_owned(),
        "/usr/local/bin/rust-analyzer".to_owned(),
    ] {
        if crate::claude::is_executable(std::path::Path::new(&known)) {
            return known;
        }
    }
    if let Ok(toolchains) = std::fs::read_dir(format!("{home}/.rustup/toolchains")) {
        for toolchain in toolchains.flatten() {
            let candidate = toolchain.path().join("bin").join("rust-analyzer");
            if crate::claude::is_executable(&candidate) {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }

    "rust-analyzer".to_owned()
}

fn extended_path() -> std::ffi::OsString {
    let home = std::env::var("HOME").unwrap_or_default();
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(&current).collect();
    for known in [
        format!("{home}/.cargo/bin"),
        "/opt/homebrew/bin".to_owned(),
        "/usr/local/bin".to_owned(),
    ] {
        let known = std::path::PathBuf::from(known);
        if !dirs.contains(&known) {
            dirs.push(known);
        }
    }
    std::env::join_paths(dirs).unwrap_or(current)
}

pub(crate) struct Pool {
    servers: Mutex<HashMap<ServerKey, Arc<Server>>>,
    failures: Mutex<HashMap<ServerKey, Vec<std::time::Instant>>>,
    /// The executions of each launch id, from 1.
    executions: Mutex<HashMap<String, u32>>,
    events: Arc<dyn Fn(&Arc<Server>, LsEvent) + Send + Sync>,
}

impl Pool {
    pub(crate) fn new(events: Arc<dyn Fn(&Arc<Server>, LsEvent) + Send + Sync>) -> Pool {
        Pool {
            servers: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
            executions: Mutex::new(HashMap::new()),
            events,
        }
    }

    /// The server of the key, started from `launch` when none runs.
    /// The flag says that this call started it: its documents are
    /// owed a replay.
    pub(crate) fn ensure(
        &self,
        key: &ServerKey,
        launch: impl FnOnce() -> Launch,
    ) -> Option<(Arc<Server>, bool)> {
        let mut servers = self.servers.lock().expect("lsp pool");
        match servers.get(key) {
            Some(server) => Some((Arc::clone(server), false)),
            None if self.blocked(key) => None,
            None => {
                let mut launch = launch();
                let execution = launch.report.as_ref().map_or(1, |report| {
                    let mut executions = self.executions.lock().expect("lsp executions");
                    let execution = executions.entry(report.launch_id.clone()).or_insert(0);
                    *execution += 1;
                    *execution
                });
                // `log` names the directory of the server; one file
                // holds one execution, ten files per server.
                launch.log = launch.log.map(|directory| {
                    prune_logs(&directory);
                    let launch_id = launch
                        .report
                        .as_ref()
                        .map_or("local", |report| report.launch_id.as_str());
                    directory.join(format!("{launch_id}.{execution}.log"))
                });
                let command = launch.executable.clone();
                match Server::spawn(key.clone(), launch, execution, Arc::clone(&self.events)) {
                    Some(server) => {
                        servers.insert(key.clone(), Arc::clone(&server));
                        Some((server, true))
                    }
                    None => {
                        eprintln!("[lsp] {command} failed to spawn for {}", key.root.display());
                        self.failed(key, 1);
                        None
                    }
                }
            }
        }
    }

    fn blocked(&self, key: &ServerKey) -> bool {
        let mut failures = self.failures.lock().expect("lsp failures");
        failures.get_mut(key).is_some_and(|times| {
            times.retain(|at| at.elapsed() < FAILURE_WINDOW);
            times.len() >= FAILURE_LIMIT
        })
    }

    fn failed(&self, key: &ServerKey, times: usize) {
        self.failures
            .lock()
            .expect("lsp failures")
            .entry(key.clone())
            .or_default()
            .extend(std::iter::repeat_n(std::time::Instant::now(), times));
    }

    /// The already-running server of a key — a close must never
    /// spawn one.
    pub(crate) fn live(&self, key: &ServerKey) -> Option<Arc<Server>> {
        self.servers.lock().expect("lsp pool").get(key).cloned()
    }

    /// The process of `server` ended: its slot is free for the next
    /// execution. A failure counts toward the relaunch limit; a
    /// license exit blocks the server for the whole window.
    pub(crate) fn exited(&self, server: &Arc<Server>, failures: usize) {
        let mut servers = self.servers.lock().expect("lsp pool");
        if servers
            .get(&server.key)
            .is_some_and(|held| Arc::ptr_eq(held, server))
        {
            servers.remove(&server.key);
        }
        drop(servers);
        if failures > 0 {
            self.failed(&server.key, failures);
        }
    }

    /// Stop every server that `keep` refuses, and forget the failures
    /// of its key: a new configuration earns a fresh start.
    pub(crate) fn retire(&self, keep: impl Fn(&Server) -> bool) {
        let retired: Vec<Arc<Server>> = {
            let mut servers = self.servers.lock().expect("lsp pool");
            let keys: Vec<ServerKey> = servers
                .iter()
                .filter(|(_, server)| !keep(server))
                .map(|(key, _)| key.clone())
                .collect();
            keys.iter().filter_map(|key| servers.remove(key)).collect()
        };
        let mut failures = self.failures.lock().expect("lsp failures");
        for server in retired {
            failures.remove(&server.key);
            server.stop();
        }
    }

    /// Stop every server whose key `chosen` accepts and forget the
    /// failures of every such key, also of one with no server now.
    /// Answers the keys of the servers that stopped.
    pub(crate) fn restart(&self, chosen: impl Fn(&ServerKey) -> bool) -> Vec<ServerKey> {
        let stopped: Vec<Arc<Server>> = {
            let mut servers = self.servers.lock().expect("lsp pool");
            let keys: Vec<ServerKey> = servers.keys().filter(|key| chosen(key)).cloned().collect();
            keys.iter().filter_map(|key| servers.remove(key)).collect()
        };
        self.failures
            .lock()
            .expect("lsp failures")
            .retain(|key, _| !chosen(key));
        stopped
            .into_iter()
            .map(|server| {
                server.stop();
                server.key.clone()
            })
            .collect()
    }
}

pub(crate) struct Server {
    outbox: Mutex<Outbox>,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, PendingSlot>>,
    ready: Mutex<ReadyState>,

    synced: Mutex<HashMap<String, SyncedDocument>>,

    capabilities: Mutex<Option<Value>>,
    child: Mutex<std::process::Child>,
    pid: u32,

    pub(crate) key: ServerKey,
    pub(crate) revision: String,
    pub(crate) report: Option<crate::ceh::ReportTarget>,
    pub(crate) execution: u32,
    pub(crate) license_codes: Vec<i32>,
    pub(crate) log: Option<PathBuf>,
    /// The server counts utf-16 code units: it answered no `utf-8`
    /// position encoding. Known once `ready()` resolves.
    utf16: AtomicBool,
    readiness: Mutex<Readiness>,
    stopping: AtomicBool,
    judgment: Mutex<Option<String>>,
}

/// The readiness rule of a server (docs/code-engine.md §7.3). A
/// readiness notification can arrive before the `initialize` answer.
#[derive(Default)]
struct Readiness {
    initialized: bool,
    /// The `initialize` result asks for a readiness notification.
    announced: bool,
    notified: bool,
    fired: bool,
}

#[derive(Clone)]
pub(crate) struct SyncedDocument {
    pub(crate) version: i64,
    pub(crate) uid: Uid,
    language: String,
    /// The text as the server holds it: the source of the position
    /// conversion, and of the `didOpen` that a late handshake sends.
    text: String,
}

struct Outbox {
    stdin: std::process::ChildStdin,
    ready: bool,
    buffered: Vec<Vec<u8>>,
}

enum ReadyState {
    Waiting(Vec<Waker>),
    Ready,
    Failed,
}

#[derive(Default)]
struct PendingSlot {
    waker: Option<Waker>,
    answer: Option<Value>,
}

impl Server {
    fn spawn(
        key: ServerKey,
        launch: Launch,
        execution: u32,
        events: Arc<dyn Fn(&Arc<Server>, LsEvent) + Send + Sync>,
    ) -> Option<Arc<Self>> {
        use std::os::unix::process::CommandExt;
        let root = key.root.clone();
        let stderr = launch
            .log
            .as_ref()
            .and_then(|log| {
                std::fs::create_dir_all(log.parent()?).ok()?;
                std::fs::File::create(log).ok()
            })
            .map_or_else(std::process::Stdio::null, std::process::Stdio::from);
        let mut command = std::process::Command::new(&launch.executable);
        command.args(&launch.args);
        match &launch.env {
            Some(env) => command.env_clear().envs(env),
            None => command.env("PATH", extended_path()),
        };
        // A process group of its own: a stop ends the server with
        // every helper it started.
        let mut child = command
            .current_dir(&launch.cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(stderr)
            .process_group(0)
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let pid = child.id();
        tracing::info!(
            target: "ahp_host",
            server = %key.server_id, root = %root.display(), pid, execution,
            launch = launch.report.as_ref().map(|report| report.launch_id.as_str()).unwrap_or(""),
            "language server started"
        );
        let server = Arc::new(Server {
            outbox: Mutex::new(Outbox {
                stdin,
                ready: false,
                buffered: Vec::new(),
            }),
            next_id: AtomicI64::new(INIT_ID + 1),
            pending: Mutex::new(HashMap::new()),
            ready: Mutex::new(ReadyState::Waiting(Vec::new())),
            synced: Mutex::new(HashMap::new()),
            capabilities: Mutex::new(None),
            child: Mutex::new(child),
            pid,
            key,
            revision: launch.revision,
            report: launch.report,
            execution,
            license_codes: launch.license_codes,
            log: launch.log,
            utf16: AtomicBool::new(false),
            readiness: Mutex::new(Readiness::default()),
            stopping: AtomicBool::new(false),
            judgment: Mutex::new(None),
        });
        let root_uri = crate::uris::file_uri(&root);
        let mut params = launch
            .initialize
            .filter(Value::is_object)
            .unwrap_or_else(|| {
                json!({
                    "rootUri": root_uri.clone(),
                    "workspaceFolders": [ { "uri": root_uri, "name": root.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "root".to_owned()) } ],
                })
            });
        // The host owns these members; the options are the entry's.
        params["processId"] = json!(std::process::id());
        params["clientInfo"] = json!({ "name": "himark", "version": crate::SERVER_VERSION });
        params["capabilities"] = json!({
            "general": { "positionEncodings": ["utf-8"] },
            "experimental": { "workspaceReady": true },
            "textDocument": {
                "definition": {},
                "references": {},
                "hover": {},
                "publishDiagnostics": {},
                // `didSave` is what triggers rust-analyzer's
                // cargo-check pass (checkOnSave): without it only
                // the server's thin native diagnostics ever arrive.
                "synchronization": { "didSave": true },

                "completion": { "completionItem": {} },
                "semanticTokens": {
                    "requests": { "full": true },
                    "tokenTypes": [],
                    "tokenModifiers": [],
                    "formats": ["relative"]
                },
                "inlayHint": {}
            },
        });
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": INIT_ID,
            "method": "initialize",
            "params": params,
        });
        {
            let mut outbox = server.outbox.lock().expect("lsp outbox");
            let bytes = frame(&initialize);
            let _ = outbox.stdin.write_all(&bytes);
            let _ = outbox.stdin.flush();
        }
        let reader_server = Arc::clone(&server);
        std::thread::Builder::new()
            .name("lsp-reader".to_owned())
            .spawn(move || reader_loop(reader_server, stdout, events))
            .ok()?;
        Some(server)
    }

    pub(crate) fn capabilities(&self) -> Option<Value> {
        self.capabilities.lock().expect("lsp capabilities").clone()
    }

    pub(crate) fn uid_of(&self, uri: &str, version: Option<i64>) -> Option<Uid> {
        let synced = self.synced.lock().expect("lsp synced");
        let document = synced.get(uri)?;
        match version {
            Some(version) if version == document.version => Some(document.uid),
            None => Some(document.uid),
            _ => None,
        }
    }

    /// `language` is the LSP language id of the routing; empty = the
    /// built-in guess from the file name.
    pub(crate) fn document_opened(&self, uri: &str, language: &str, text: &str, uid: Uid) {
        let mut synced = self.synced.lock().expect("lsp synced");
        if synced.contains_key(uri) {
            return;
        }
        let document = SyncedDocument {
            version: 1,
            uid,
            language: match language {
                "" => language_of(uri).to_owned(),
                language => language.to_owned(),
            },
            text: text.to_owned(),
        };
        // Before the handshake nothing is sent: `finish_handshake`
        // opens every synced document with the text it has by then.
        if self.handshaken() {
            self.notify("textDocument/didOpen", did_open(uri, &document));
        }
        synced.insert(uri.to_owned(), document);
    }

    pub(crate) fn document_changed(&self, uri: &str, operation: &TextOperation, uid: Uid) {
        let mut synced = self.synced.lock().expect("lsp synced");
        let Some(document) = synced.get_mut(uri) else {
            return;
        };
        document.version += 1;
        document.uid = uid;
        // Every range addresses the text before the operation.
        let starts = lsp_positions::line_starts(&document.text);
        let utf16 = self.utf16.load(Ordering::Relaxed);
        let column = |line: u64, character: u64| {
            lsp_positions::line_of(&document.text, &starts, line as usize)
                .filter(|_| utf16)
                .map_or(character, |content| {
                    lsp_positions::utf8_to_utf16(content, character as usize) as u64
                })
        };
        let changes: Vec<Value> = operation
            .replacements
            .iter()
            .rev()
            .map(|replacement| {
                let (start, end) = (replacement.range.start, replacement.range.end);
                json!({
                    "range": {
                        "start": { "line": start.line,
                                    "character": column(start.line, start.character) },
                        "end": { "line": end.line,
                                  "character": column(end.line, end.character) },
                    },
                    "text": replacement.text,
                })
            })
            .collect();
        let offset = |line: u64, character: u64| {
            let start = starts
                .get(line as usize)
                .copied()
                .unwrap_or(document.text.len());
            let mut at = (start + character as usize).min(document.text.len());
            while !document.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let mut splices: Vec<(usize, usize, &str)> = operation
            .replacements
            .iter()
            .map(|replacement| {
                let (start, end) = (replacement.range.start, replacement.range.end);
                let from = offset(start.line, start.character);
                (
                    from,
                    offset(end.line, end.character).max(from),
                    replacement.text.as_str(),
                )
            })
            .collect();
        splices.sort_by_key(|(from, _, _)| std::cmp::Reverse(*from));
        let mut text = document.text.clone();
        for (from, to, replacement) in splices {
            text.replace_range(from..to.min(text.len()), replacement);
        }
        document.text = text;
        if self.handshaken() {
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": document.version },
                    "contentChanges": changes,
                }),
            );
        }
    }

    fn handshaken(&self) -> bool {
        self.outbox.lock().expect("lsp outbox").ready
    }

    /// The text of a document as the server holds it, else the stored
    /// file: the source of the position conversion.
    fn text_of(&self, uri: &str) -> Option<Arc<str>> {
        let synced = self
            .synced
            .lock()
            .expect("lsp synced")
            .get(uri)
            .map(|document| Arc::from(document.text.as_str()));
        synced.or_else(|| {
            let path = crate::uris::file_path(uri)?;
            (std::fs::metadata(&path).ok()?.len() <= TEXT_READ_CAP)
                .then(|| std::fs::read_to_string(&path).ok())
                .flatten()
                .map(Arc::from)
        })
    }

    /// The params of a forwarded call, in the position encoding of the
    /// server. Valid once `ready()` resolved.
    pub(crate) fn outgoing(&self, mut params: Value) -> Value {
        if self.utf16.load(Ordering::Relaxed) {
            let source = |uri: &str| self.text_of(uri);
            lsp_positions::convert(
                &mut params,
                None,
                Direction::ToServer,
                &mut Texts::new(&source),
            );
        }
        params
    }

    /// The result of a forwarded call, in the utf-8 positions of the
    /// wire. `uri` is the document of the request.
    pub(crate) fn incoming(&self, method: &str, uri: Option<&str>, mut result: Value) -> Value {
        if self.utf16.load(Ordering::Relaxed) {
            let tokens = method.starts_with("textDocument/semanticTokens");
            match (
                tokens,
                uri,
                result.get_mut("data").and_then(Value::as_array_mut),
            ) {
                (true, Some(uri), Some(data)) => {
                    if let Some(text) = self.text_of(uri).filter(|text| !text.is_ascii()) {
                        lsp_positions::convert_semantic_tokens(data, &text);
                    }
                }
                _ => {
                    let source = |uri: &str| self.text_of(uri);
                    lsp_positions::convert(
                        &mut result,
                        uri,
                        Direction::ToClient,
                        &mut Texts::new(&source),
                    );
                }
            }
        }
        result
    }

    /// End the server: `shutdown` and `exit`, then the signals to its
    /// process group. The reader thread reaps it and reports the exit.
    pub(crate) fn stop(self: &Arc<Self>) {
        if !self.stopping.swap(true, Ordering::SeqCst) {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            {
                let mut outbox = self.outbox.lock().expect("lsp outbox");
                let _ = outbox.stdin.write_all(&frame(
                    &json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown", "params": null }),
                ));
                let _ = outbox
                    .stdin
                    .write_all(&frame(&json!({ "jsonrpc": "2.0", "method": "exit" })));
                let _ = outbox.stdin.flush();
            }
            let server = Arc::clone(self);
            let _ = std::thread::Builder::new()
                .name("lsp-stop".to_owned())
                .spawn(move || {
                    for signal in [libc::SIGTERM, libc::SIGKILL] {
                        std::thread::sleep(STOP_GRACE);
                        server.signal(signal);
                    }
                });
        }
    }

    /// Signal the process group while the child is not reaped: after
    /// the reap its id can name another process.
    fn signal(&self, signal: i32) {
        let mut child = self.child.lock().expect("lsp child");
        if matches!(child.try_wait(), Ok(None)) {
            // SAFETY: the child is alive and unreaped under this lock,
            // so the id names its own process group.
            unsafe {
                libc::kill(-(self.pid as i32), signal);
            }
        }
    }

    /// Wait for the end of the process after its output closed.
    fn reap(&self) -> (Option<i32>, Option<i32>) {
        use std::os::unix::process::ExitStatusExt;
        let deadline = std::time::Instant::now() + STOP_GRACE;
        let mut status = None;
        while status.is_none() {
            status = self
                .child
                .lock()
                .expect("lsp child")
                .try_wait()
                .ok()
                .flatten();
            if status.is_none() {
                if std::time::Instant::now() > deadline {
                    self.signal(libc::SIGKILL);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        // The helpers of a server that left on its own leave with it.
        // SAFETY: the group id is the id of the child this host
        // started; a signal to a group that is gone fails with ESRCH.
        unsafe {
            libc::kill(-(self.pid as i32), libc::SIGTERM);
        }
        status.map_or((None, None), |status| (status.code(), status.signal()))
    }

    fn fire_ready(self: &Arc<Self>, events: &Arc<dyn Fn(&Arc<Server>, LsEvent) + Send + Sync>) {
        let fire = {
            let mut readiness = self.readiness.lock().expect("lsp readiness");
            let ready = readiness.initialized && (!readiness.announced || readiness.notified);
            let fire = ready && !readiness.fired;
            readiness.fired |= fire;
            fire
        };
        if fire {
            events(self, LsEvent::Ready);
        }
    }

    /// The host dumped the mirror to disk: tell the server, so a
    /// save-triggered pass (rust-analyzer's cargo check) runs and
    /// publishes the workspace's real diagnostics.
    pub(crate) fn document_saved(&self, uri: &str) {
        let synced = self.synced.lock().expect("lsp synced");
        if !synced.contains_key(uri) {
            return;
        }
        if !self.handshaken() {
            return;
        }
        self.notify(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": uri } }),
        );
    }

    /// The mirror is gone: `didClose` hands the document back to the
    /// server's own file watching — an open document's text shadows
    /// the disk until then, so a kept entry would serve stale
    /// positions forever.
    pub(crate) fn document_closed(&self, uri: &str) {
        let mut synced = self.synced.lock().expect("lsp synced");
        if synced.remove(uri).is_none() || !self.handshaken() {
            return;
        }
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        );
    }

    fn notify(&self, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let bytes = frame(&message);
        let mut outbox = self.outbox.lock().expect("lsp outbox");
        if outbox.ready {
            let _ = outbox.stdin.write_all(&bytes);
            let _ = outbox.stdin.flush();
        } else {
            outbox.buffered.push(bytes);
        }
    }

    pub(crate) fn forward_notification(&self, method: &str, params: Value) {
        self.notify(method, params);
    }

    pub(crate) fn request(self: &Arc<Self>, method: &str, params: Value) -> (i64, RequestFuture) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.pending
            .lock()
            .expect("lsp pending")
            .insert(id, PendingSlot::default());
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let bytes = frame(&message);
        {
            let mut outbox = self.outbox.lock().expect("lsp outbox");
            if outbox.ready {
                let _ = outbox.stdin.write_all(&bytes);
                let _ = outbox.stdin.flush();
            } else {
                outbox.buffered.push(bytes);
            }
        }
        (
            id,
            RequestFuture {
                server: Arc::clone(self),
                id,
            },
        )
    }

    pub(crate) fn ready(self: &Arc<Self>) -> ReadyFuture {
        ReadyFuture {
            server: Arc::clone(self),
        }
    }

    fn finish_handshake(self: &Arc<Self>, response: &Value) {
        let capabilities = response.pointer("/result/capabilities").cloned();
        // LSP: a server that names no encoding counts utf-16 units.
        let utf8 = capabilities
            .as_ref()
            .and_then(|capabilities| capabilities["positionEncoding"].as_str())
            == Some("utf-8");
        self.utf16.store(!utf8, Ordering::Relaxed);
        let experimental = capabilities
            .as_ref()
            .map(|capabilities| capabilities["experimental"].clone())
            .unwrap_or(Value::Null);
        {
            let mut readiness = self.readiness.lock().expect("lsp readiness");
            readiness.initialized = true;
            readiness.announced = experimental["workspaceReady"].is_object()
                || experimental["readyForTest"] == true
                || response
                    .pointer("/result/serverInfo/name")
                    .and_then(Value::as_str)
                    == Some("IntelliJ Language Server by JetBrains");
        }
        *self.capabilities.lock().expect("lsp capabilities") = capabilities;
        let initialized =
            frame(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
        {
            // The lock order of the document feed: synced, then outbox.
            let synced = self.synced.lock().expect("lsp synced");
            let mut outbox = self.outbox.lock().expect("lsp outbox");
            let _ = outbox.stdin.write_all(&initialized);
            for (uri, document) in synced.iter() {
                let _ = outbox.stdin.write_all(&frame(&json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": did_open(uri, document),
                })));
            }
            for buffered in outbox.buffered.drain(..).collect::<Vec<_>>() {
                let _ = outbox.stdin.write_all(&buffered);
            }
            let _ = outbox.stdin.flush();
            outbox.ready = true;
        }
        let waiting = {
            let mut ready = self.ready.lock().expect("lsp ready");
            std::mem::replace(&mut *ready, ReadyState::Ready)
        };
        if let ReadyState::Waiting(wakers) = waiting {
            for waker in wakers {
                waker.wake();
            }
        }
    }

    fn fail(self: &Arc<Self>) {
        eprintln!("[lsp] a language server connection closed");
        let waiting = {
            let mut ready = self.ready.lock().expect("lsp ready");
            std::mem::replace(&mut *ready, ReadyState::Failed)
        };
        if let ReadyState::Waiting(wakers) = waiting {
            for waker in wakers {
                waker.wake();
            }
        }
        let mut pending = self.pending.lock().expect("lsp pending");
        for (_, slot) in pending.iter_mut() {
            slot.answer = Some(Value::Null);
            if let Some(waker) = slot.waker.take() {
                waker.wake();
            }
        }
    }
}

pub(crate) struct ReadyFuture {
    server: Arc<Server>,
}

impl std::future::Future for ReadyFuture {
    type Output = bool;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<bool> {
        let mut ready = self.server.ready.lock().expect("lsp ready");
        match &mut *ready {
            ReadyState::Ready => Poll::Ready(true),
            ReadyState::Failed => Poll::Ready(false),
            ReadyState::Waiting(wakers) => {
                wakers.push(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

pub(crate) struct RequestFuture {
    server: Arc<Server>,
    id: i64,
}

impl std::future::Future for RequestFuture {
    type Output = Value;

    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Value> {
        let mut pending = self.server.pending.lock().expect("lsp pending");
        let Some(slot) = pending.get_mut(&self.id) else {
            return Poll::Ready(Value::Null);
        };
        match slot.answer.take() {
            Some(response) => {
                pending.remove(&self.id);
                Poll::Ready(response)
            }
            None => {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

impl Drop for RequestFuture {
    fn drop(&mut self) {
        self.server
            .pending
            .lock()
            .expect("lsp pending")
            .remove(&self.id);
    }
}

fn reader_loop(
    server: Arc<Server>,
    stdout: std::process::ChildStdout,
    events: Arc<dyn Fn(&Arc<Server>, LsEvent) + Send + Sync>,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        let Some(message) = read_message(&mut reader) else {
            server.fail();
            let (code, signal) = server.reap();
            let exit = Exit {
                code,
                signal,
                chosen: server.stopping.load(Ordering::SeqCst),
                ready: server.readiness.lock().expect("lsp readiness").fired,
                judgment: server.judgment.lock().expect("lsp judgment").clone(),
            };
            events(&server, LsEvent::Exited(exit));
            return;
        };
        match (message.get("id"), message.get("method")) {
            (Some(id), Some(_)) => {
                let response = json!({ "jsonrpc": "2.0", "id": id.clone(), "result": Value::Null });
                let bytes = frame(&response);
                let mut outbox = server.outbox.lock().expect("lsp outbox");
                let _ = outbox.stdin.write_all(&bytes);
                let _ = outbox.stdin.flush();
            }
            (Some(id), None) => match id.as_i64() {
                Some(INIT_ID) if message.get("result").is_some_and(Value::is_object) => {
                    server.finish_handshake(&message);
                    server.fire_ready(&events);
                }
                Some(INIT_ID) => {
                    // A refused `initialize` is a judgment on the
                    // build; the end of the process reports it.
                    *server.judgment.lock().expect("lsp judgment") = Some(format!(
                        "initialize: {}",
                        message.get("error").unwrap_or(&message)
                    ));
                    server.signal(libc::SIGTERM);
                }
                Some(id) => {
                    let mut pending = server.pending.lock().expect("lsp pending");
                    if let Some(slot) = pending.get_mut(&id) {
                        slot.answer = Some(message.clone());
                        if let Some(waker) = slot.waker.take() {
                            waker.wake();
                        }
                    }
                }
                None => {}
            },
            (None, Some(method)) => match method.as_str() {
                Some("textDocument/publishDiagnostics") => {
                    let params = &message["params"];
                    let uri = params["uri"].as_str().unwrap_or_default().to_owned();
                    let diagnostics = server.incoming(
                        method.as_str().unwrap_or_default(),
                        Some(&uri),
                        params["diagnostics"].clone(),
                    );
                    events(
                        &server,
                        LsEvent::Diagnostics {
                            uri,
                            version: params["version"].as_i64(),
                            diagnostics,
                        },
                    );
                }
                Some("$/progress") => {
                    events(&server, LsEvent::Progress);
                }
                Some("intellij/ready-for-test" | "jetbrains/workspaceReady") => {
                    server.readiness.lock().expect("lsp readiness").notified = true;
                    server.fire_ready(&events);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length:") {
            length = value.trim().parse().ok();
        }
    }
    let mut body = vec![0u8; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn frame(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Keep the nine newest logs of a server; the next launch adds one.
fn prune_logs(directory: &Path) {
    let mut logs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    logs.sort();
    let excess = logs.len().saturating_sub(9);
    for (_, log) in logs.into_iter().take(excess) {
        let _ = std::fs::remove_file(log);
    }
}

fn did_open(uri: &str, document: &SyncedDocument) -> Value {
    json!({ "textDocument": {
        "uri": uri,
        "languageId": document.language,
        "version": document.version,
        "text": document.text,
    }})
}

fn language_of(uri: &str) -> &'static str {
    match uri.rsplit('.').next() {
        Some("rs") => "rust",
        Some("md") => "markdown",
        Some("py") => "python",
        Some("ts") => "typescript",
        Some("js") => "javascript",
        _ => "plaintext",
    }
}

#[cfg(test)]
mod discovery_tests {
    #[test]
    fn discovery_honors_the_override_then_finds_a_binary() {
        std::env::set_var("HIMARK_RUST_ANALYZER", "python3 /tmp/ra-stub.py");
        assert_eq!(super::discover_rust_analyzer(), "python3 /tmp/ra-stub.py");
        std::env::remove_var("HIMARK_RUST_ANALYZER");
        assert!(!super::discover_rust_analyzer().is_empty());
    }
}
