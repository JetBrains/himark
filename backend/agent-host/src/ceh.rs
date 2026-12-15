// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The client of the Code Engine Host (docs/code-engine.md): the
//! control protocol over HTTP/2 on the host's unix socket, the held
//! launch sets, and the routing of a path over them. CEH resolves and
//! installs the servers; this host launches them (`crate::lsp`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::{json, Value};

const CLIENT_NAME: &str = "himark";
/// The level of `roots` and `languageGlobs` of the open.
const REQUIRED_API_LEVEL: u64 = 7;
const START_BUDGET: Duration = Duration::from_secs(60);
const OPEN_BUDGET: Duration = Duration::from_secs(600);
const NEGATIVE_HOLD: Duration = Duration::from_secs(30);
const REVALIDATE_EVERY: Duration = Duration::from_secs(30);
/// An entry lives 24 hours; a set this old is opened again.
const SET_LIFE: Duration = Duration::from_secs(20 * 3600);
const CONFIG_FILE_LANGUAGES: &[(&str, &str)] = &[
    ("json", "json"),
    ("properties", "properties"),
    ("xml", "xml"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
];

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct CehConfig {
    /// The `ceh` to start when no host answers on `endpoint`.
    pub binary: Option<String>,
    pub state_dir: PathBuf,
    pub endpoint: PathBuf,
}

impl CehConfig {
    /// `None` = no Code Engine Host on this machine (or `HIMARK_CEH=0`):
    /// the built-in table serves every path.
    pub fn discover() -> Option<CehConfig> {
        let enabled = !std::env::var("HIMARK_CEH").is_ok_and(|flag| flag == "0");
        enabled
            .then(state_dir)
            .flatten()
            .map(|state_dir| CehConfig {
                binary: discover_binary(&state_dir),
                endpoint: endpoint_of(&state_dir),
                state_dir,
            })
            .filter(|config| config.binary.is_some() || config.endpoint.exists())
    }
}

fn non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn state_dir() -> Option<PathBuf> {
    let home = non_empty("HOME").map(PathBuf::from);
    non_empty("CEH_STATE_DIR").map(PathBuf::from).or_else(|| {
        if cfg!(target_os = "macos") {
            home.map(|home| home.join("Library/Application Support/JetBrains/CodeEngine"))
        } else {
            non_empty("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| home.map(|home| home.join(".local/state")))
                .map(|state| state.join("JetBrains/CodeEngine"))
        }
    })
}

/// The endpoint is a pure function of the state directory
/// (`code-engine/ceh/docs/paths.md`).
fn endpoint_of(state_dir: &Path) -> PathBuf {
    let explicit =
        non_empty("CEH_ENDPOINT").and_then(|value| value.strip_prefix("unix:").map(PathBuf::from));
    explicit.unwrap_or_else(|| {
        let direct = state_dir.join("ceh.sock");
        if direct.as_os_str().len() <= 100 {
            direct
        } else {
            use sha2::Digest;
            let digest = sha2::Sha256::digest(state_dir.as_os_str().as_encoded_bytes());
            let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
            // SAFETY: getuid has no failure mode and touches no memory.
            let uid = unsafe { libc::getuid() };
            std::env::temp_dir()
                .join(format!("ceh-{uid}"))
                .join(format!("ceh-{hash}.sock"))
        }
    })
}

fn discover_binary(state_dir: &Path) -> Option<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("ceh")));
    let on_path = std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("ceh"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    non_empty("HIMARK_CEH_BIN").or_else(|| {
        std::iter::once(state_dir.join("bin/ceh"))
            .chain(sibling)
            .chain(on_path)
            .chain([
                PathBuf::from(format!("{home}/.jetbrains/idecli/ceh")),
                PathBuf::from(format!("{home}/.local/bin/ceh")),
            ])
            .find(|candidate| crate::claude::is_executable(candidate))
            .map(|found| found.to_string_lossy().into_owned())
    })
}

// ---------------------------------------------------------------- wire

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaunchSet {
    pub project: LaunchProject,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub servers: Vec<LaunchEntry>,
    #[serde(default)]
    pub unavailable: Vec<UnavailableServer>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LaunchProject {
    pub root: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaunchEntry {
    pub id: String,
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub order: u32,
    #[serde(default)]
    pub language_globs: Vec<LanguageGlobs>,
    #[serde(default)]
    pub configuration: Option<String>,
    #[serde(default)]
    pub local_configuration: Option<String>,
    pub revision: String,
    pub launch: LaunchCommand,
    #[serde(default)]
    pub initialize: Value,
    #[serde(default)]
    pub exit_codes: Vec<ExitCode>,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LanguageGlobs {
    pub language: String,
    #[serde(default)]
    pub globs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LaunchCommand {
    #[serde(rename = "type", default)]
    pub kind: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub cwd: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ExitCode {
    pub code: i32,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Provenance {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub service_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub launch_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UnavailableServer {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub order: u32,
    #[serde(default)]
    pub language_globs: Vec<LanguageGlobs>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub message: String,
}

/// What a health report names (`delivery.md`, "Health reports").
#[derive(Clone, Debug)]
pub(crate) struct ReportTarget {
    pub service_id: String,
    pub version: String,
    pub launch_id: String,
}

impl LaunchEntry {
    /// Only an entry that the host resolved from a service takes a
    /// report; a custom server has no issuance.
    pub(crate) fn report_target(&self) -> Option<ReportTarget> {
        (self.provenance.source == "host" && !self.provenance.launch_id.is_empty()).then(|| {
            ReportTarget {
                service_id: self.provenance.service_id.clone(),
                version: self.provenance.version.clone(),
                launch_id: self.provenance.launch_id.clone(),
            }
        })
    }

    pub(crate) fn license_codes(&self) -> Vec<i32> {
        self.exit_codes
            .iter()
            .filter(|exit| exit.kind == "license")
            .map(|exit| exit.code)
            .collect()
    }
}

// -------------------------------------------------------------- search

/// The tools service of idecli in the registry of CEH, and the
/// workspace that every client of it attaches with
/// (`code-engine/ceh/client/tools.go`). Its bundle holds the
/// `fsp-server` that idecli runs as the shared daemon.
const TOOLS_SERVICE: &str = "com.jetbrains.idecli-tools";
const TOOLS_WORKSPACE: &str = "idecli-tools";

/// What the Code Engine Host says of the search server
/// (docs/file-search.md §5).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SearchAnswer {
    /// The socket of the shared daemon of idecli
    /// (`GET /v1/search/daemon`). CEH names it whether a daemon runs
    /// or not: the dial tells.
    pub daemon: Option<PathBuf>,
    /// The `fsp-server` of the installed tools bundle
    /// (`bundleDirectories` of `GET /v1/services`).
    pub binary: Option<String>,
}

/// The `fsp-server` of the tools bundle in a services answer: the
/// version that serves, else the default one.
fn tools_fsp_server(services: &Value) -> Option<String> {
    let tools = services["services"]
        .as_array()?
        .iter()
        .find(|service| service["id"] == TOOLS_SERVICE)?;
    let version = tools["serving"]["version"]
        .as_str()
        .or_else(|| tools["default"].as_str())?;
    let binary = PathBuf::from(tools["bundleDirectories"][version].as_str()?)
        .join("bin")
        .join("fsp-server");
    crate::claude::is_executable(&binary).then(|| binary.to_string_lossy().into_owned())
}

// -------------------------------------------------------------- client

/// One answer of the control protocol: the status and the JSON body
/// (`Null` for an empty one).
struct Answer {
    status: u16,
    body: Value,
}

impl Answer {
    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or_default()
    }

    fn message(&self) -> String {
        let message = self.body["message"].as_str().unwrap_or_default();
        format!("{} {}: {message}", self.status, self.code())
    }
}

pub(crate) struct Client {
    config: CehConfig,
}

struct Session {
    id: String,
    token: String,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl Client {
    fn new(config: CehConfig) -> Client {
        Client { config }
    }

    /// One request on a connection of its own. The control requests
    /// are rare (an open, a job poll, a report), so no pool is worth
    /// its stale-connection handling.
    async fn call(
        endpoint: &Path,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Answer, String> {
        use http_body_util::BodyExt;
        let stream = tokio::net::UnixStream::connect(endpoint)
            .await
            .map_err(|error| format!("connect {}: {error}", endpoint.display()))?;
        let (mut sender, connection) = hyper::client::conn::http2::handshake(
            hyper_util::rt::TokioExecutor::new(),
            hyper_util::rt::TokioIo::new(stream),
        )
        .await
        .map_err(|error| format!("http2 handshake: {error}"))?;
        let driver = tokio::spawn(async move {
            let _ = connection.await;
        });
        let payload = body.map(Value::to_string).unwrap_or_default();
        let builder = hyper::Request::builder()
            .method(method)
            .uri(format!("http://ceh{path}"));
        let builder = match token {
            Some(token) => builder.header("ceh-token", token),
            None => builder,
        };
        let request = builder
            .body(http_body_util::Full::new(hyper::body::Bytes::from(payload)))
            .map_err(|error| error.to_string())?;
        let answer = async {
            let response = sender
                .send_request(request)
                .await
                .map_err(|error| format!("{method} {path}: {error}"))?;
            let status = response.status().as_u16();
            let bytes = response
                .into_body()
                .collect()
                .await
                .map_err(|error| format!("{method} {path}: {error}"))?
                .to_bytes();
            Ok(Answer {
                status,
                body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            })
        }
        .await;
        driver.abort();
        answer
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Answer, String> {
        Self::call(&self.config.endpoint, method, path, token, body).await
    }

    /// A host that answers is used, whatever its version. When none
    /// answers, the configured binary is started detached, in the
    /// state directory, and the status is polled.
    async fn ensure_host(&self) -> Result<(), String> {
        if self.request("GET", "/v1/status", None, None).await.is_ok() {
            Ok(())
        } else {
            let binary = self.config.binary.clone().ok_or_else(|| {
                format!(
                    "no Code Engine Host answers on {} and no ceh binary is installed",
                    self.config.endpoint.display()
                )
            })?;
            self.start(&binary)?;
            let deadline = Instant::now() + START_BUDGET;
            let mut answered = false;
            while !answered && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(200)).await;
                answered = self.request("GET", "/v1/status", None, None).await.is_ok();
            }
            answered
                .then_some(())
                .ok_or_else(|| format!("{binary} run did not answer within {START_BUDGET:?}"))
        }
    }

    fn start(&self, binary: &str) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        std::fs::create_dir_all(&self.config.state_dir).map_err(|error| error.to_string())?;
        tracing::info!(target: "ahp_host", %binary, "starting the Code Engine Host");
        eprintln!("[ceh] starting {binary} run");
        let mut child = std::process::Command::new(binary)
            .arg("run")
            .current_dir(&self.config.state_dir)
            .env("CEH_STATE_DIR", &self.config.state_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|error| format!("{binary} run: {error}"))?;
        // Reap it whenever it leaves: an exit with 81 lost the race
        // against another host, which then answers the poll.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    /// The session is short-lived by design: a session keeps CEH
    /// alive, and this host is a daemon. No launched server depends
    /// on it.
    async fn open_session(self: &Arc<Self>) -> Result<Session, String> {
        self.ensure_host().await?;
        let answer = self
            .request(
                "POST",
                "/v1/sessions",
                None,
                Some(&json!({
                    "clientName": CLIENT_NAME,
                    "clientVersion": crate::SERVER_VERSION,
                    "protocolVersions": [2],
                })),
            )
            .await?;
        let level = answer.body["apiLevel"].as_u64().unwrap_or(1);
        let id = answer.body["sessionId"].as_str().map(str::to_owned);
        let token = answer.body["token"].as_str().map(str::to_owned);
        match (answer.status, id, token) {
            (201, Some(id), Some(token)) if level >= REQUIRED_API_LEVEL => {
                let lease = answer.body["leaseSeconds"].as_u64().unwrap_or(30).max(3);
                let beat = Arc::clone(self);
                let path = format!("/v1/sessions/{id}/heartbeat");
                let held = token.clone();
                let heartbeat = tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(lease / 3)).await;
                        let _ = beat.request("POST", &path, Some(&held), None).await;
                    }
                });
                Ok(Session {
                    id,
                    token,
                    heartbeat,
                })
            }
            (201, Some(id), Some(token)) => {
                let _ = self
                    .request("DELETE", &format!("/v1/sessions/{id}"), Some(&token), None)
                    .await;
                Err(format!(
                    "the Code Engine Host {} speaks API level {level}; himark needs {REQUIRED_API_LEVEL}. Run `ceh update`.",
                    answer.body["hostVersion"].as_str().unwrap_or("?")
                ))
            }
            _ => Err(answer.message()),
        }
    }

    async fn close_session(&self, session: Session) {
        session.heartbeat.abort();
        let _ = self
            .request(
                "DELETE",
                &format!("/v1/sessions/{}", session.id),
                Some(&session.token),
                None,
            )
            .await;
    }

    /// `POST /v2/workspaces/open`, with the wait for the install jobs
    /// of a 202 inside.
    async fn open(self: &Arc<Self>, path: &Path) -> Opened {
        match self.open_session().await {
            Err(message) => Opened::Refused(message),
            Ok(session) => {
                let opened = self.open_in(&session, path).await;
                self.close_session(session).await;
                opened
            }
        }
    }

    async fn open_in(&self, session: &Session, path: &Path) -> Opened {
        let deadline = Instant::now() + OPEN_BUDGET;
        let body = json!({ "path": path });
        let mut outcome = None;
        while outcome.is_none() {
            let answer = self
                .request(
                    "POST",
                    "/v2/workspaces/open",
                    Some(&session.token),
                    Some(&body),
                )
                .await;
            outcome = match answer {
                Err(message) => Some(Opened::Refused(message)),
                Ok(_) if Instant::now() > deadline => Some(Opened::Refused(format!(
                    "the open of {} did not finish within {OPEN_BUDGET:?}",
                    path.display()
                ))),
                Ok(answer) => match answer.status {
                    200 => Some(match serde_json::from_value::<LaunchSet>(answer.body) {
                        Ok(set) => Opened::Set(set),
                        Err(error) => Opened::Refused(format!("the launch set: {error}")),
                    }),
                    202 => self
                        .wait_jobs(session, &answer.body, deadline)
                        .await
                        .err()
                        .map(Opened::Refused),
                    404 if answer.body["details"]["reason"] == "not-configured"
                        || (answer.body["details"]["path"].is_string()
                            && answer.body["details"]["serverId"].is_null()) =>
                    {
                        Some(Opened::NotConfigured)
                    }
                    503 if answer.code() == "host-updating" => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        None
                    }
                    428 => Some(Opened::Refused(format!(
                        "the EULA of {} {} is not accepted. Run `ide login` in the project directory.",
                        answer.body["details"]["serviceId"]
                            .as_str()
                            .unwrap_or("the server"),
                        answer.body["details"]["version"]
                            .as_str()
                            .unwrap_or_default(),
                    ))),
                    _ => Some(Opened::Refused(answer.message())),
                },
            };
        }
        outcome.unwrap_or(Opened::NotConfigured)
    }

    /// Wait for every install job of a 202. `Err` is a failed job.
    async fn wait_jobs(
        &self,
        session: &Session,
        accepted: &Value,
        deadline: Instant,
    ) -> Result<(), String> {
        let jobs: Vec<String> = accepted["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|job| job["id"].as_str().map(str::to_owned))
            .collect();
        for job in jobs {
            let mut tenth = u64::MAX;
            let mut done = false;
            while !done {
                let answer = self
                    .request(
                        "GET",
                        &format!("/v1/jobs/{job}"),
                        Some(&session.token),
                        None,
                    )
                    .await?;
                let state = answer.body["state"].as_str().unwrap_or_default().to_owned();
                let service = answer.body["serviceId"].as_str().unwrap_or("?").to_owned();
                let version = answer.body["version"].as_str().unwrap_or("?").to_owned();
                let total = answer.body["total"].as_u64().unwrap_or(0);
                let bytes = answer.body["bytes"].as_u64().unwrap_or(0);
                let step = if total > 0 { bytes * 10 / total } else { 0 };
                if step != tenth {
                    tenth = step;
                    eprintln!(
                        "[ceh] installing {service} {version}: {state} {}%",
                        step * 10
                    );
                    tracing::info!(target: "ahp_host", %service, %version, %state, percent = step * 10, "ceh install");
                }
                done = match (answer.status, state.as_str()) {
                    (200, "done") => true,
                    (200, "failed") => {
                        return Err(format!(
                            "the install of {service} {version} failed: {} {}",
                            answer.body["error"]["code"].as_str().unwrap_or_default(),
                            answer.body["error"]["message"].as_str().unwrap_or_default()
                        ));
                    }
                    (200, _) if Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        false
                    }
                    (200, _) => {
                        return Err(format!(
                            "the install of {service} {version} did not finish within {OPEN_BUDGET:?}"
                        ));
                    }
                    _ => return Err(answer.message()),
                };
            }
        }
        Ok(())
    }

    /// What CEH knows of the search server. Best effort: a host that
    /// does not answer, or one below the level of the route, names
    /// nothing, and the caller uses its own discovery.
    pub(crate) async fn search(self: &Arc<Self>) -> SearchAnswer {
        match self.open_session().await {
            Err(message) => {
                tracing::warn!(target: "ahp_host", %message, "ceh search discovery");
                SearchAnswer::default()
            }
            Ok(session) => {
                let token = Some(session.token.as_str());
                let daemon = self
                    .request("GET", "/v1/search/daemon", token, None)
                    .await
                    .ok()
                    .filter(|answer| answer.status == 200)
                    .filter(|answer| answer.body["transport"] == "unix")
                    .and_then(|answer| answer.body["address"].as_str().map(PathBuf::from));
                let services = self
                    .request(
                        "GET",
                        &format!("/v1/services?workspace={TOOLS_WORKSPACE}"),
                        token,
                        None,
                    )
                    .await
                    .ok()
                    .filter(|answer| answer.status == 200);
                self.close_session(session).await;
                SearchAnswer {
                    daemon,
                    binary: services.and_then(|answer| tools_fsp_server(&answer.body)),
                }
            }
        }
    }

    /// Best effort: a failed report is logged and changes nothing.
    pub(crate) async fn report(
        self: &Arc<Self>,
        target: &ReportTarget,
        execution: u32,
        revision: u8,
        outcome: &str,
        reason: &str,
    ) {
        let reason: String = reason.chars().take(500).collect();
        let sent = match self.open_session().await {
            Err(message) => Err(message),
            Ok(session) => {
                let answer = self
                    .request(
                        "POST",
                        &format!(
                            "/v1/services/{}/versions/{}/reports",
                            target.service_id, target.version
                        ),
                        Some(&session.token),
                        Some(&json!({
                            "launchId": target.launch_id,
                            "execution": execution,
                            "revision": revision,
                            "outcome": outcome,
                            "reason": reason,
                        })),
                    )
                    .await;
                self.close_session(session).await;
                answer.and_then(|answer| match answer.status {
                    200 => Ok(()),
                    _ => Err(answer.message()),
                })
            }
        };
        match sent {
            Ok(()) => {
                tracing::info!(target: "ahp_host", launch = %target.launch_id, execution, revision, outcome, "ceh health report")
            }
            Err(message) => {
                tracing::warn!(target: "ahp_host", launch = %target.launch_id, %message, "ceh health report failed")
            }
        }
    }
}

enum Opened {
    Set(LaunchSet),
    NotConfigured,
    Refused(String),
}

// ---------------------------------------------------------------- sets

/// What the held sets say about a path.
pub(crate) enum Lookup {
    Server(Routed),
    /// A server of the configuration serves the path and CEH cannot
    /// launch it; the reason and the message are CEH's.
    Unavailable(String),
    /// A configuration governs the path and no server covers the file.
    NotCovered,
    /// No `.idecli` governs the path: the built-in table decides.
    NotConfigured,
    /// CEH refused the open; no fallback.
    Refused(String),
    /// Nothing is held for the path yet.
    Unknown,
}

#[derive(Clone)]
pub(crate) struct Routed {
    pub root: PathBuf,
    pub entry: Arc<LaunchEntry>,
    /// The LSP language id of the file, from the glob that matched.
    pub language: String,
}

struct HeldSet {
    set: LaunchSet,
    loaded: Instant,
    /// The configuration files of the scope as this host saw them at
    /// the load: a change of one opens the set again.
    files: Vec<(PathBuf, Option<(SystemTime, u64)>)>,
}

#[derive(Default)]
struct Held {
    sets: HashMap<PathBuf, Arc<HeldSet>>,
    /// Keyed by the directory of the path that was opened.
    negative: HashMap<PathBuf, Instant>,
    refused: HashMap<PathBuf, (Instant, String)>,
    loading: HashSet<PathBuf>,
    checked: HashMap<PathBuf, Instant>,
}

pub(crate) struct Sets {
    pub(crate) client: Arc<Client>,
    held: Mutex<Held>,
    loaded: tokio::sync::Notify,
}

/// What a finished load changed: the roots of the set it holds now.
pub(crate) struct Loaded {
    pub set: Option<LaunchSetView>,
}

/// The part of a set that the server pool reconciles against.
pub(crate) struct LaunchSetView {
    pub roots: Vec<PathBuf>,
    /// (root, server id, revision) of every entry.
    pub entries: Vec<(PathBuf, String, String)>,
}

fn stat(path: &Path) -> Option<(SystemTime, u64)> {
    std::fs::metadata(path).ok().map(|meta| {
        (
            meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            meta.len(),
        )
    })
}

fn directory_of(path: &Path) -> PathBuf {
    path.parent().unwrap_or(path).to_path_buf()
}

impl Sets {
    pub(crate) fn new(config: CehConfig) -> Sets {
        Sets {
            client: Arc::new(Client::new(config)),
            held: Mutex::new(Held::default()),
            loaded: tokio::sync::Notify::new(),
        }
    }

    /// Route a path over the held sets. Never blocks and never asks
    /// CEH: the document feed calls it.
    pub(crate) fn lookup(&self, path: &Path) -> Lookup {
        let held = self.held.lock().expect("ceh sets");
        let directory = directory_of(path);
        let governing = held
            .sets
            .values()
            .flat_map(|held| held.set.roots.iter().map(move |root| (held, root)))
            .filter(|(_, root)| path.starts_with(root))
            .max_by_key(|(_, root)| root.len());
        match governing {
            Some((set, root)) => route(&set.set, root, path),
            None => {
                let fresh = |at: &Instant| at.elapsed() < NEGATIVE_HOLD;
                match held.refused.get(&directory) {
                    Some((at, message)) if fresh(at) => Lookup::Refused(message.clone()),
                    _ => match held.negative.get(&directory) {
                        Some(at) if fresh(at) => Lookup::NotConfigured,
                        _ => Lookup::Unknown,
                    },
                }
            }
        }
    }

    /// Open the path at CEH and hold the answer. A second caller for
    /// the same directory waits for the first. `None` = this call
    /// loaded nothing itself.
    pub(crate) async fn load(&self, path: &Path) -> Option<Loaded> {
        let directory = directory_of(path);
        let first = self
            .held
            .lock()
            .expect("ceh sets")
            .loading
            .insert(directory.clone());
        if first {
            let opened = self.client.open(path).await;
            let loaded = self.hold(&directory, opened);
            self.loaded.notify_waiters();
            Some(loaded)
        } else {
            let waiting = |sets: &Sets| {
                sets.held
                    .lock()
                    .expect("ceh sets")
                    .loading
                    .contains(&directory)
            };
            while waiting(self) {
                let notified = self.loaded.notified();
                if waiting(self) {
                    let _ = tokio::time::timeout(Duration::from_secs(1), notified).await;
                }
            }
            None
        }
    }

    /// Whether a load of the path's directory runs now.
    pub(crate) fn loading(&self, path: &Path) -> bool {
        self.held
            .lock()
            .expect("ceh sets")
            .loading
            .contains(&directory_of(path))
    }

    fn hold(&self, directory: &Path, opened: Opened) -> Loaded {
        let mut held = self.held.lock().expect("ceh sets");
        held.loading.remove(directory);
        held.negative.remove(directory);
        held.refused.remove(directory);
        match opened {
            Opened::NotConfigured => {
                held.negative
                    .insert(directory.to_path_buf(), Instant::now());
                Loaded { set: None }
            }
            Opened::Refused(message) => {
                tracing::warn!(target: "ahp_host", directory = %directory.display(), %message, "ceh open refused");
                eprintln!("[ceh] open of {} refused: {message}", directory.display());
                held.refused
                    .insert(directory.to_path_buf(), (Instant::now(), message));
                Loaded { set: None }
            }
            Opened::Set(set) => {
                let governing = PathBuf::from(&set.project.root);
                let files = set
                    .roots
                    .iter()
                    .flat_map(|root| {
                        [
                            Path::new(root).join(".idecli"),
                            Path::new(root).join(".idecli.local"),
                        ]
                    })
                    .chain(set.servers.iter().flat_map(|entry| {
                        entry
                            .configuration
                            .iter()
                            .chain(entry.local_configuration.iter())
                            .map(PathBuf::from)
                            .collect::<Vec<_>>()
                    }))
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .map(|file| {
                        let seen = stat(&file);
                        (file, seen)
                    })
                    .collect();
                let view = LaunchSetView {
                    roots: set.roots.iter().map(PathBuf::from).collect(),
                    entries: set
                        .servers
                        .iter()
                        .map(|entry| {
                            (
                                PathBuf::from(&entry.root),
                                entry.server_id.clone(),
                                entry.revision.clone(),
                            )
                        })
                        .collect(),
                };
                let servers: Vec<String> = set
                    .servers
                    .iter()
                    .map(|entry| format!("{}@{}", entry.server_id, entry.provenance.version))
                    .collect();
                let unavailable: Vec<String> = set
                    .unavailable
                    .iter()
                    .map(|record| format!("{} ({})", record.server_id, record.reason))
                    .collect();
                tracing::info!(target: "ahp_host", root = %governing.display(), ?servers, ?unavailable, "ceh launch set");
                eprintln!(
                    "[ceh] launch set of {}: servers {servers:?}, unavailable {unavailable:?}",
                    governing.display()
                );
                held.checked.insert(governing.clone(), Instant::now());
                held.sets.insert(
                    governing,
                    Arc::new(HeldSet {
                        set,
                        loaded: Instant::now(),
                        files,
                    }),
                );
                Loaded { set: Some(view) }
            }
        }
    }

    /// The governing root of the held set that covers the path, when
    /// its configuration is due for a check: at most once per
    /// `REVALIDATE_EVERY`.
    pub(crate) fn due(&self, path: &Path) -> Option<PathBuf> {
        let mut held = self.held.lock().expect("ceh sets");
        let governing = held
            .sets
            .iter()
            .find(|(_, set)| set.set.roots.iter().any(|root| path.starts_with(root)))
            .map(|(governing, _)| governing.clone())?;
        let due = held
            .checked
            .get(&governing)
            .is_none_or(|at| at.elapsed() >= REVALIDATE_EVERY);
        due.then(|| {
            held.checked.insert(governing.clone(), Instant::now());
            governing
        })
    }

    /// Open the set of a governing root again when a configuration
    /// file of its scope changed or its entries near their expiry.
    pub(crate) async fn revalidate(&self, governing: &Path) -> Option<Loaded> {
        let stale = self
            .held
            .lock()
            .expect("ceh sets")
            .sets
            .get(governing)
            .is_some_and(|set| {
                set.loaded.elapsed() > SET_LIFE
                    || set.files.iter().any(|(file, seen)| stat(file) != *seen)
            });
        if stale {
            self.reload(governing).await
        } else {
            None
        }
    }

    /// Open the set of a governing root again, whatever its age: a
    /// server of it failed, and CEH can answer another version.
    pub(crate) async fn reload(&self, governing: &Path) -> Option<Loaded> {
        let loaded = self.load(&governing.join("_")).await;
        if let Some(Loaded { set: None }) = &loaded {
            // The configuration left or CEH refuses it now: the old
            // set no longer stands.
            self.held.lock().expect("ceh sets").sets.remove(governing);
        }
        loaded
    }

    /// Forget every answer about the directories: the held sets whose
    /// scope touches one, and the answers "not configured" and
    /// "refused" below one. The next lookup of such a path is
    /// `Unknown`, so the next load asks CEH again.
    pub(crate) fn forget(&self, directories: &[PathBuf]) {
        let touches = |path: &Path| {
            directories
                .iter()
                .any(|directory| path.starts_with(directory) || directory.starts_with(path))
        };
        let mut held = self.held.lock().expect("ceh sets");
        let governing: Vec<PathBuf> = held
            .sets
            .iter()
            .filter(|(_, set)| set.set.roots.iter().any(|root| touches(Path::new(root))))
            .map(|(governing, _)| governing.clone())
            .collect();
        for governing in governing {
            held.sets.remove(&governing);
            held.checked.remove(&governing);
        }
        held.negative.retain(|directory, _| !touches(directory));
        held.refused.retain(|directory, _| !touches(directory));
    }

    /// The governing root of the held set whose scope holds `root`.
    pub(crate) fn governing_of(&self, root: &Path) -> Option<PathBuf> {
        self.held
            .lock()
            .expect("ceh sets")
            .sets
            .iter()
            .find(|(_, set)| set.set.roots.iter().any(|held| Path::new(held) == root))
            .map(|(governing, _)| governing.clone())
    }
}

/// The rule of idecli (`idecli/docs/backends.md`, "Through the Code
/// Engine Host", phase 2), for a file under `root`.
fn route(set: &LaunchSet, root: &str, path: &Path) -> Lookup {
    enum Candidate<'a> {
        Entry(&'a LaunchEntry),
        Record(&'a UnavailableServer),
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut candidates: Vec<(u32, &[LanguageGlobs], Candidate)> = set
        .servers
        .iter()
        .filter(|entry| entry.root == root)
        .map(|entry| {
            (
                entry.order,
                entry.language_globs.as_slice(),
                Candidate::Entry(entry),
            )
        })
        .chain(
            set.unavailable
                .iter()
                .filter(|record| record.root == root)
                .map(|record| {
                    (
                        record.order,
                        record.language_globs.as_slice(),
                        Candidate::Record(record),
                    )
                }),
        )
        .collect();
    candidates.sort_by_key(|(order, _, _)| *order);
    let routed = |entry: &LaunchEntry, language: String| {
        Lookup::Server(Routed {
            root: PathBuf::from(root),
            entry: Arc::new(entry.clone()),
            language,
        })
    };
    let matched = candidates.iter().find_map(|(_, globs, candidate)| {
        globs
            .iter()
            .find(|language| language.globs.iter().any(|glob| glob_matches(glob, &name)))
            .map(|language| (candidate, language.language.clone()))
    });
    let intellij = || {
        set.servers
            .iter()
            .find(|entry| entry.root == root && entry.id.starts_with("intellij-server"))
    };
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match matched {
        Some((Candidate::Entry(entry), language)) => {
            routed(entry, language_id(&language, &extension))
        }
        Some((Candidate::Record(record), _)) => Lookup::Unavailable(format!(
            "{} is unavailable ({}): {}",
            record.server_id, record.reason, record.message
        )),
        // A path without a file of its own (the workspace placeholder
        // `<dir>/_`) takes the rule of a directory.
        None if name == "_" => match (candidates.as_slice(), intellij()) {
            ([(_, _, Candidate::Entry(entry))], _) => routed(entry, String::new()),
            (_, Some(entry)) => routed(entry, String::new()),
            _ => Lookup::NotCovered,
        },
        None => CONFIG_FILE_LANGUAGES
            .iter()
            .find(|(known, _)| *known == extension)
            .and_then(|(_, language)| intellij().map(|entry| routed(entry, (*language).to_owned())))
            .unwrap_or(Lookup::NotCovered),
    }
}

/// The document opens under the id of VS Code.
fn language_id(language: &str, extension: &str) -> String {
    match (language, extension) {
        ("typescript", "tsx") => "typescriptreact".to_owned(),
        ("javascript", "jsx") => "javascriptreact".to_owned(),
        _ => language.to_owned(),
    }
}

/// A glob matches the file name only: `*` any run, `?` one character,
/// the rest literal. Only a glob of the form `*.ext` ignores the case.
fn glob_matches(glob: &str, name: &str) -> bool {
    fn matches(glob: &[char], name: &[char]) -> bool {
        match glob.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|skip| matches(rest, &name[skip..])),
            Some(('?', rest)) => !name.is_empty() && matches(rest, &name[1..]),
            Some((literal, rest)) => name.first() == Some(literal) && matches(rest, &name[1..]),
        }
    }
    let extension_form = glob
        .strip_prefix("*.")
        .is_some_and(|extension| !extension.contains(['*', '?']));
    let (glob, name) = if extension_form {
        (glob.to_lowercase(), name.to_lowercase())
    } else {
        (glob.to_owned(), name.to_owned())
    };
    matches(
        &glob.chars().collect::<Vec<_>>(),
        &name.chars().collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `fsp-server` of the tools bundle: the serving version
    /// first, else the default one, and only an executable file.
    #[test]
    fn the_tools_bundle_names_the_fsp_server() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = |version: &str| dir.path().join(version).join("bundle");
        for version in ["1.0.0", "2.0.0"] {
            let bin = bundle(version).join("bin");
            std::fs::create_dir_all(&bin).expect("mkdir");
            std::fs::write(bin.join("fsp-server"), "").expect("write");
        }
        let executable = |version: &str| {
            std::fs::set_permissions(
                bundle(version).join("bin/fsp-server"),
                std::fs::Permissions::from_mode(0o755),
            )
            .expect("chmod")
        };
        let services = |serving: Value| {
            json!({"services": [
                {"id": "com.jetbrains.other", "default": "9.0.0", "bundleDirectories": {}},
                {"id": TOOLS_SERVICE, "default": "2.0.0", "serving": serving,
                 "bundleDirectories": {"1.0.0": bundle("1.0.0"), "2.0.0": bundle("2.0.0")}},
            ]})
        };
        let path = |version: &str| {
            Some(
                bundle(version)
                    .join("bin/fsp-server")
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        assert_eq!(
            tools_fsp_server(&services(Value::Null)),
            None,
            "not executable"
        );
        executable("1.0.0");
        executable("2.0.0");
        assert_eq!(tools_fsp_server(&services(Value::Null)), path("2.0.0"));
        assert_eq!(
            tools_fsp_server(&services(json!({"version": "1.0.0", "runId": "r1"}))),
            path("1.0.0")
        );
        assert_eq!(tools_fsp_server(&json!({"services": []})), None);
    }

    fn set() -> LaunchSet {
        serde_json::from_value(json!({
            "formatVersion": 1,
            "project": {"root": "/ws", "configuration": "/ws/.idecli", "revision": "r"},
            "roots": ["/ws", "/ws/tools/go-app"],
            "servers": [
                {"id": "intellij-server", "serverId": "intellij-server", "serviceId": "s",
                 "root": "/ws", "order": 1, "languages": ["kotlin"],
                 "languageGlobs": [{"language": "kotlin", "globs": ["*.kt", "*.kts"]}],
                 "revision": "a",
                 "launch": {"type": "stdio", "executable": "/x", "args": [], "env": {}, "cwd": "/ws"},
                 "initialize": {}, "exitCodes": [{"code": 7, "kind": "license"}],
                 "provenance": {"source": "host", "serviceId": "s", "version": "1", "launchId": "l-1"}},
                {"id": "tsgo", "serverId": "ts", "serviceId": "t",
                 "root": "/ws", "order": 2,
                 "languageGlobs": [{"language": "typescript", "globs": ["*.ts", "*.tsx"]}],
                 "revision": "b",
                 "launch": {"type": "stdio", "executable": "/y", "args": [], "env": {}, "cwd": "/ws"},
                 "initialize": {}, "exitCodes": [],
                 "provenance": {"source": "host", "serviceId": "t", "version": "1", "launchId": "l-2"}}
            ],
            "unavailable": [
                {"id": "clangd", "serverId": "clangd", "root": "/ws", "order": 0,
                 "languages": ["c"], "languageGlobs": [{"language": "c", "globs": ["*.c"]}],
                 "reason": "not-delivered", "message": "no feed"}
            ]
        }))
        .expect("a launch set")
    }

    fn server_of(lookup: Lookup) -> Option<(String, String)> {
        match lookup {
            Lookup::Server(routed) => Some((routed.entry.server_id.clone(), routed.language)),
            _ => None,
        }
    }

    #[test]
    fn globs_match_the_file_name() {
        assert!(glob_matches("*.kt", "Main.kt"));
        assert!(glob_matches("*.kt", "MAIN.KT"));
        assert!(!glob_matches("*.kt", "Main.kts"));
        assert!(glob_matches("README", "README"));
        assert!(!glob_matches("README", "readme"));
        assert!(glob_matches("a?c*", "abcdef"));
        assert!(!glob_matches("a?c", "ac"));
    }

    #[test]
    fn a_file_takes_the_first_candidate_with_a_matching_glob() {
        let set = set();
        assert_eq!(
            server_of(route(&set, "/ws", Path::new("/ws/src/Main.kt"))),
            Some(("intellij-server".to_owned(), "kotlin".to_owned()))
        );
        assert_eq!(
            server_of(route(&set, "/ws", Path::new("/ws/web/App.tsx"))),
            Some(("ts".to_owned(), "typescriptreact".to_owned()))
        );
    }

    #[test]
    fn a_configuration_file_goes_to_the_intellij_entry() {
        assert_eq!(
            server_of(route(&set(), "/ws", Path::new("/ws/pom.xml"))),
            Some(("intellij-server".to_owned(), "xml".to_owned()))
        );
    }

    #[test]
    fn an_unavailable_record_answers_and_no_later_candidate_stands_in() {
        assert!(matches!(
            route(&set(), "/ws", Path::new("/ws/a.c")),
            Lookup::Unavailable(message) if message.contains("not-delivered")
        ));
    }

    #[test]
    fn an_uncovered_file_and_a_root_without_a_server() {
        assert!(matches!(
            route(&set(), "/ws", Path::new("/ws/a.py")),
            Lookup::NotCovered
        ));
        assert!(matches!(
            route(
                &set(),
                "/ws/tools/go-app",
                Path::new("/ws/tools/go-app/Main.kt")
            ),
            Lookup::NotCovered
        ));
    }

    #[test]
    fn a_workspace_call_takes_the_intellij_entry_of_a_root_with_several_servers() {
        assert_eq!(
            server_of(route(&set(), "/ws", Path::new("/ws/_"))),
            Some(("intellij-server".to_owned(), String::new()))
        );
    }
}
