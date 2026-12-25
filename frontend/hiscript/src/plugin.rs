// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The script runner as a plugin (docs/scripting-api.md): a run is an
//! effect on the worker, and every call the script makes crosses to
//! the UI thread as one command — a read captures the client's state,
//! an operation runs the client's own command. The script holds
//! references to the client's state, not copies.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use imba::command::{DynamicCommand, DynamicOnceCommand, Fx, Verb};
use imba::effect::{AnyEffect, CancellationToken, Effect, EffectCaller};
use imba::store::Store;
use imba::ui::UiCtx;

use documents::DocumentId;
use documents::OpenDocuments;
use editor::location::ResourceLocation;
use himark::app::AppCommand;
use himark::effects::Poster;
use workbench::window::WindowId;

use crate::run::{Attachment, CallResult, Reply};

/// A script to run: its name (the key of its record; a rerun of
/// the same name cancels the previous run), its source, and the location relative paths
/// resolve against. A script in a document without a location (a
/// chat cell) has no base of its own: its paths resolve in the first
/// folder of the session of the window it is run in.
#[derive(Clone)]
pub struct Script {
    pub name: String,
    pub source: String,
    pub base: Option<ResourceLocation>,
}

// ---------------------------------------------------------------------
// The record of runs — what a script's fence shows under itself.

/// The record of one run. Bounded whatever the script does: the log
/// keeps its last lines, a line and the result are cut at a size, and
/// a clone copies no text.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptRecord {
    pub name: Arc<str>,
    /// Which run of this name the record is — a rerun supersedes.
    pub serial: u64,
    pub running: bool,
    /// The last lines the script logged: at least `MAX_LOG_LINES` of
    /// them when it logged that many, never more than twice that.
    pub log: rpds::VectorSync<Arc<str>>,
    /// How many lines the script logged in total.
    pub logged: usize,
    /// The default export's return value as JSON text, truncated at
    /// `MAX_RESULT_BYTES` bytes.
    pub result: Option<Arc<str>>,
    pub error: Option<Arc<str>>,
}

/// The bytes of a result or an error a record keeps.
pub const MAX_RESULT_BYTES: usize = 64 << 10;

/// The bytes of one log line a record keeps.
pub const MAX_LINE_BYTES: usize = 4 << 10;

/// A text cut at `limit` bytes, on a character, saying what it left
/// out.
fn truncate(text: &str, limit: usize) -> Arc<str> {
    if text.len() <= limit {
        return text.into();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… ({} more bytes)", &text[..end], text.len() - end).into()
}

impl ScriptRecord {
    fn push_line(&mut self, line: Arc<str>) {
        self.log.push_back_mut(line);
        self.logged += 1;
        if self.log.len() >= 2 * crate::run::MAX_LOG_LINES {
            self.log = self
                .log
                .iter()
                .skip(self.log.len() - crate::run::MAX_LOG_LINES)
                .cloned()
                .collect();
        }
    }
}

#[derive(Clone, Default)]
pub struct ScriptRuns {
    records: rpds::HashTrieMapSync<String, ScriptRecord>,
    serial: u64,
}

impl ScriptRuns {
    pub fn of(store: &Store, name: &str) -> Option<ScriptRecord> {
        store.get::<ScriptRuns>()?.records.get(name).cloned()
    }

    fn begin(store: &mut Store, name: &str) -> u64 {
        let mut runs = store.get::<ScriptRuns>().cloned().unwrap_or_default();
        runs.serial += 1;
        let serial = runs.serial;
        runs.records.insert_mut(
            name.to_owned(),
            ScriptRecord {
                name: name.into(),
                serial,
                running: true,
                log: rpds::VectorSync::default(),
                logged: 0,
                result: None,
                error: None,
            },
        );
        store.put(runs);
        serial
    }

    /// Change the record of one run while it runs. A run that was
    /// replaced by a rerun changes nothing, and a record that ended
    /// (finished or stopped) is final: a stop after the finish, or a
    /// log line or a finish that arrives after the stop, is ignored.
    fn update(store: &mut Store, name: &str, serial: u64, change: impl FnOnce(&mut ScriptRecord)) {
        let Some(mut runs) = store.get::<ScriptRuns>().cloned() else {
            return;
        };
        let Some(mut record) = runs.records.get(name).cloned() else {
            return;
        };
        if record.serial != serial || !record.running {
            return;
        }
        change(&mut record);
        runs.records.insert_mut(name.to_owned(), record);
        store.put(runs);
    }
}

/// One live run per name: its effect and the flag its engine polls.
#[derive(Clone, Default)]
pub(crate) struct RunningScripts(rpds::HashTrieMapSync<String, RunningScript>);

/// One live run: the token of its effect, the flag its engine polls,
/// and the sender of the events for its callbacks.
#[derive(Clone)]
pub(crate) struct RunningScript {
    token: CancellationToken,
    cancelled: Arc<AtomicBool>,
    serial: u64,
    events: tokio::sync::mpsc::UnboundedSender<crate::run::ScriptEvent>,
}

impl RunningScripts {
    /// Send an event to run `serial` of `name`, if it is live.
    pub(crate) fn send(store: &Store, name: &str, serial: u64, event: crate::run::ScriptEvent) {
        let running = store
            .get::<RunningScripts>()
            .and_then(|running| running.0.get(name));
        if let Some(running) = running.filter(|running| running.serial == serial) {
            let _ = running.events.send(event);
        }
    }
}

fn cancel_running(store: &mut Store, name: &str, fx: &mut Fx<'_>) {
    let Some(mut running) = store.get::<RunningScripts>().cloned() else {
        return;
    };
    if let Some(live) = running.0.get(name).cloned() {
        live.cancelled.store(true, Ordering::Relaxed);
        fx.cancel(live.token);
        running.0.remove_mut(name);
        store.put(running);
    }
}

// ---------------------------------------------------------------------
// Start, stop, finish.

/// Start a script. Both entry points use it: the editor command on
/// a `.himark.js` document and the run button of a script's header. Pushed through
/// `AppRequests`, so it is performed with the window the user acted in bound;
/// the run uses that window as the default for workbench calls.
pub struct StartScript(pub Script);

impl himark::commands::HimarkCommand for StartScript {
    fn id(&self) -> &'static str {
        "script.launch"
    }

    fn name(&self) -> String {
        format!("Run {}", self.0.name)
    }

    fn perform(
        &self,
        store: &mut Store,
        _ui: &UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let window = bound.bound::<WindowId>().copied();
        fx.scope(AppCommand::Verb, |fx| {
            start_script(store, self.0.clone(), window, fx)
        });
    }
}

fn start_script(store: &mut Store, mut script: Script, window: Option<WindowId>, fx: &mut Fx<'_>) {
    if script.base.is_none() {
        script.base = window
            .and_then(|window| workbench::window::Windows::window_ref(store, window))
            .map(workbench_shell::workspace::entity_session)
            .and_then(|session| {
                // A name in the folder: `resolve` reads paths beside it.
                workbench_shell::place_codecs::location_of(
                    store,
                    &session,
                    editor::location::ResourceType::document(),
                    "script.js",
                )
                .ok()
            });
    }
    let name = script.name.clone();
    cancel_running(store, &name, fx);
    let serial = ScriptRuns::begin(store, &name);
    crate::ui::ScriptPlaces::clear(store, &name);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
    let token = fx.push(
        AnyEffect::new(RunScriptEffect {
            script,
            window,
            serial,
            cancelled: Arc::clone(&cancelled),
            events: std::sync::Mutex::new(Some(receiver)),
        })
        .map({
            let name = name.clone();
            move |run_result| {
                Verb::once(ScriptFinished {
                    name: name.clone(),
                    serial,
                    run_result,
                })
            }
        }),
    );
    let mut running = store.get::<RunningScripts>().cloned().unwrap_or_default();
    running.0.insert_mut(
        name,
        RunningScript {
            token,
            cancelled,
            serial,
            events,
        },
    );
    store.put(running);
}

/// StopScript the live run of a name.
pub struct StopScript(pub String);

impl DynamicCommand for StopScript {
    fn id(&self) -> &'static str {
        "script.stop"
    }

    fn name(&self) -> String {
        format!("Stop {}", self.0)
    }

    fn perform(&self, store: &mut Store, _ui: &UiCtx, fx: &mut Fx<'_>) {
        cancel_running(store, &self.0, fx);
        let Some(record) = ScriptRuns::of(store, &self.0) else {
            return;
        };
        ScriptRuns::update(store, &self.0, record.serial, |record| {
            record.running = false;
            record.error = Some("stopped".into());
        });
    }
}

/// How a run ended, as its record keeps it. Made on the worker: the
/// run_result copies no text.
pub struct RunResult {
    /// The last lines, for the ones that did not arrive on their own.
    log: Vec<Arc<str>>,
    logged: usize,
    result: Option<Arc<str>>,
    error: Option<Arc<str>>,
}

impl From<crate::run::ScriptOutcome> for RunResult {
    fn from(outcome: crate::run::ScriptOutcome) -> Self {
        Self {
            log: outcome
                .log
                .iter()
                .map(|line| truncate(line, MAX_LINE_BYTES))
                .collect(),
            logged: outcome.logged,
            result: outcome.result.map(|value| {
                truncate(
                    &serde_json::to_string_pretty(&value).unwrap_or_default(),
                    MAX_RESULT_BYTES,
                )
            }),
            error: outcome
                .error
                .map(|error| truncate(&error, MAX_RESULT_BYTES)),
        }
    }
}

struct ScriptFinished {
    name: String,
    serial: u64,
    run_result: RunResult,
}

impl DynamicOnceCommand for ScriptFinished {
    fn perform(self: Box<Self>, store: &mut Store, _ui: &UiCtx, _fx: &mut Fx<'_>) {
        if let Some(error) = &self.run_result.error {
            eprintln!("[script] {} failed: {error}", self.name);
        }
        let run_result = self.run_result;
        ScriptRuns::update(store, &self.name, self.serial, |record| {
            record.running = false;
            // Lines whose `ScriptLogged` has not arrived yet: at most
            // the lines the outcome carries.
            let missing = run_result
                .logged
                .saturating_sub(record.logged)
                .min(run_result.log.len());
            for line in &run_result.log[run_result.log.len() - missing..] {
                record.push_line(Arc::clone(line));
            }
            record.logged = run_result.logged;
            record.result = run_result.result;
            record.error = run_result.error;
        });
        // Remove the entry only if no rerun replaced it.
        let finished = ScriptRuns::of(store, &self.name).is_some_and(|r| r.serial == self.serial);
        if finished {
            if let Some(mut running) = store.get::<RunningScripts>().cloned() {
                running.0.remove_mut(&self.name);
                store.put(running);
            }
        }
    }
}

/// A line the script logged, shown while it still runs.
struct ScriptLogged {
    name: String,
    serial: u64,
    line: Arc<str>,
}

impl DynamicOnceCommand for ScriptLogged {
    fn perform(self: Box<Self>, store: &mut Store, _ui: &UiCtx, _fx: &mut Fx<'_>) {
        let line = self.line;
        ScriptRuns::update(store, &self.name, self.serial, |record| {
            record.push_line(line);
        });
    }
}

// ---------------------------------------------------------------------
// The run effect and its callbacks.

pub struct RunScriptEffect {
    pub script: Script,
    /// The window the run was asked in, when there was one.
    pub window: Option<WindowId>,
    pub serial: u64,
    pub cancelled: Arc<AtomicBool>,
    /// The events for the script's callbacks; the handler takes it.
    pub events:
        std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<crate::run::ScriptEvent>>>,
}

impl std::fmt::Display for RunScriptEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "run script {}", self.script.name)
    }
}

impl Effect for RunScriptEffect {
    type Result = RunResult;
}

/// What the worker uses to reach the client: `poster` posts commands
/// to the UI thread, `caller` calls effect handlers, and `changes`
/// counts the batches that changed something (`next()` waits on it).
#[derive(Clone)]
pub struct Client {
    pub poster: Poster,
    pub caller: EffectCaller,
    pub changes: tokio::sync::watch::Receiver<u64>,
    /// The window the run was started in.
    pub window: Option<WindowId>,
    /// The name and the serial of the run.
    pub run: Option<(String, u64)>,
}

/// A closure run once on the UI thread.
struct OnUi(Box<dyn FnOnce(&mut Store, &UiCtx, &mut Fx<'_>) + Send + Sync>);

impl DynamicOnceCommand for OnUi {
    fn perform(self: Box<Self>, store: &mut Store, ui: &UiCtx, fx: &mut Fx<'_>) {
        (self.0)(store, ui, fx)
    }
}

const CLIENT_CLOSED: &str = "the client went away";

impl Client {
    fn run_on_ui(
        &self,
        work: impl FnOnce(&mut Store, &UiCtx, &mut Fx<'_>) + Send + Sync + 'static,
    ) {
        self.poster
            .post(AppCommand::Verb(Verb::once(OnUi(Box::new(work)))));
    }

    /// Read on the UI thread. `work` must be O(1): it clones
    /// persistent values and iterates nothing. The command is marked
    /// quiet, so a read never wakes a `next()`.
    async fn read_on_ui<T: Send + Sync + 'static>(
        &self,
        work: impl FnOnce(&Store, &UiCtx) -> T + Send + Sync + 'static,
    ) -> Result<T, String> {
        let (answer, answered) = tokio::sync::oneshot::channel();
        self.run_on_ui(move |store, ui, fx| {
            fx.quiet();
            let _ = answer.send(work(store, ui));
        });
        answered.await.map_err(|_| CLIENT_CLOSED.to_owned())
    }

    /// Run one of the client's operations and await its `done`.
    async fn perform_on_ui(
        &self,
        work: impl FnOnce(&mut Store, &UiCtx, hiahp::api::OnDone, &mut Fx<'_>) + Send + Sync + 'static,
    ) -> Result<serde_json::Value, String> {
        let (answer, answered) = tokio::sync::oneshot::channel();
        self.run_on_ui(move |store, ui, fx| {
            let done: hiahp::api::OnDone = Box::new(move |outcome| {
                let _ = answer.send(outcome);
            });
            work(store, ui, done, fx);
        });
        answered.await.map_err(|_| CLIENT_CLOSED.to_owned())?
    }

    /// The snapshot of a `read` call's target. The capture runs on the
    /// UI thread and iterates nothing; the script reads the snapshot
    /// by reference on the worker.
    async fn capture(&self, side: &str, target: &serde_json::Value) -> Result<Snapshot, String> {
        match side {
            "session" => {
                let target: hiahp::api::Target = parse_argument(target.clone())?;
                let captured = self
                    .read_on_ui(move |store, _| hiahp::api::capture(store, &target))
                    .await??;
                Ok(Snapshot::Session(captured))
            }
            "workbench" => {
                let captured = self.read_on_ui(workbench_shell::api::capture).await?;
                Ok(Snapshot::Workbench(match self.window {
                    Some(window) => captured.focused(window),
                    None => captured,
                }))
            }
            other => Err(format!("nothing to read on {other:?}")),
        }
    }

    async fn read_snapshot(&self, side: &str, target: serde_json::Value) -> CallResult {
        Ok(self.capture(side, &target).await?.into_reply())
    }

    /// `next()`: the first snapshot that differs from the one the
    /// handle last returned. Waits between batches; after each that
    /// changed something it captures again and compares the two
    /// captures' revisions, which reads nothing of their content.
    async fn wait_for_change(
        &self,
        argument: serde_json::Value,
        seen: Option<Attachment>,
    ) -> CallResult {
        let wait: WaitArgument = parse_argument(argument)?;
        let mut seen = seen.and_then(|attachment| attachment.downcast::<Snapshot>().ok());
        let mut changes = self.changes.clone();
        loop {
            changes.borrow_and_update();
            let now = self.capture(&wait.side, &wait.target).await?;
            match &seen {
                Some(seen) if !seen.same(&now) => return Ok(now.into_reply()),
                Some(_) => {}
                // A handle that returned nothing yet waits for the
                // first change from now.
                None => seen = Some(Arc::new(now)),
            }
            changes
                .changed()
                .await
                .map_err(|_| CLIENT_CLOSED.to_owned())?;
        }
    }

    async fn call(
        &self,
        base: Option<&ResourceLocation>,
        name: String,
        argument: serde_json::Value,
        passed: Vec<Attachment>,
    ) -> CallResult {
        let attachment = passed.first().cloned();
        match name.as_str() {
            "session.read" => self.read_snapshot("session", argument).await,
            "workbench.read" => self.read_snapshot("workbench", argument).await,
            "wait" => self.wait_for_change(argument, attachment).await,
            "session.do" => {
                let operation: hiahp::api::Operation = parse_argument(argument)?;
                self.perform_on_ui(move |store, ui, done, fx| {
                    hiahp::api::perform(store, ui, operation, done, fx)
                })
                .await
                .map(Reply::Json)
            }
            "workbench.do" => {
                let operation: workbench_shell::api::Operation =
                    parse_argument(self.with_default_window(argument))?;
                self.perform_on_ui(move |store, ui, done, fx| {
                    workbench_shell::api::perform(store, ui, operation, done, fx)
                })
                .await
                .map(Reply::Json)
            }
            "docs.model" => {
                let ask: DocArgument = parse_argument(argument)?;
                let location = resolve_path(base, &ask.path)?;
                Ok(match self.doc_model(location).await? {
                    Some(handle) => handle.into_reply(),
                    None => Reply::Json(serde_json::Value::Null),
                })
            }
            "docs.edit" => {
                let edits: EditsArgument = parse_argument(argument)?;
                let handle = attachment
                    .and_then(|attachment| attachment.downcast::<DocumentHandle>().ok())
                    .ok_or("an edit names the model it edits")?;
                self.doc_edit(&handle, edits.edits).await?;
                Ok(Reply::Json(serde_json::Value::Null))
            }
            "docs.write" => {
                let ask: DocArgument = parse_argument(argument)?;
                let location = resolve_path(base, &ask.path)?;
                self.doc_write(location, ask.text.unwrap_or_default())
                    .await?;
                Ok(Reply::Json(serde_json::Value::Null))
            }
            "docs.show" => {
                let ask: DocArgument = parse_argument(argument)?;
                let location = resolve_path(base, &ask.path)?;
                // At the run's window, as a command of its own: an
                // app request pushed from a posted verb would wait
                // for whichever window performs a command next.
                let window = self
                    .window
                    .ok_or_else(|| "the script was run in no window".to_owned())?;
                self.poster.post(workbench_shell::shell::windowed(
                    window,
                    Arc::new(ShowDocuments {
                        locations: vec![location],
                    }),
                ));
                Ok(Reply::Json(serde_json::Value::Null))
            }
            "ui.show" => {
                let (name, serial) = self.run.clone().ok_or("the run shows no views")?;
                let view = shown_view(attachment)?;
                self.perform_on_ui(move |store, _ui, done, _fx| {
                    let revision = crate::ui::ScriptPlaces::show(store, &name, serial, view);
                    done(Ok(revision.into()));
                })
                .await
                .map(Reply::Json)
            }
            "ui.commit" => {
                let (name, serial) = self.run.clone().ok_or("the run shows no views")?;
                let commit: Commit = parse_argument(argument)?;
                let view = attachment.map(|view| shown_view(Some(view))).transpose()?;
                let (answer, answered) = tokio::sync::oneshot::channel();
                self.run_on_ui(move |store, _ui, fx| {
                    // A check that swaps nothing changes nothing.
                    if view.is_none() {
                        fx.quiet();
                    }
                    let _ = answer.send(crate::ui::ScriptPlaces::commit(
                        store,
                        &name,
                        serial,
                        commit.revision,
                        view,
                    ));
                });
                match answered.await.map_err(|_| CLIENT_CLOSED.to_owned())? {
                    Ok(()) => Ok(Reply::Json(serde_json::json!({ "accepted": true }))),
                    Err(Some(place)) => Ok(Reply::Reference {
                        value: hisnapshot::Value::node(hisnapshot::Fields(vec![
                            ("accepted", hisnapshot::Value::json(false)),
                            ("view", crate::ui::view_value(place.view)),
                            ("revision", hisnapshot::Value::json(place.revision)),
                        ])),
                        attachment: None,
                    }),
                    Err(None) => Err("the run shows no view".to_owned()),
                }
            }
            other => Err(format!("no such call: {other}")),
        }
    }

    /// A workbench operation that names no window gets the run's.
    fn with_default_window(&self, mut argument: serde_json::Value) -> serde_json::Value {
        if let (Some(window), Some(fields)) = (self.window, argument.as_object_mut()) {
            if fields.get("window").is_none_or(serde_json::Value::is_null) {
                fields.insert("window".to_owned(), window.raw().into());
            }
        }
        argument
    }

    /// The open document at a location, as it stands now.
    async fn open_document(&self, location: ResourceLocation) -> Result<Option<OpenText>, String> {
        self.read_on_ui(move |store, _| {
            let home = ahp_session::session::state::Hosts::home_of_location(store, &location);
            let documents = ahp_session::session::state::Hosts::state(store, &home)?.documents();
            let id = OpenDocuments::by_location(store, documents, &location)?;
            let document = OpenDocuments::document_ref(store, documents, id)?;
            Some(OpenText {
                documents,
                id,
                revision: document.revision(),
                text: document.text().clone(),
            })
        })
        .await
    }

    /// A document for a script to read by reference: the open
    /// document's rope when it is open, otherwise the text fetched
    /// from its host. `None` when there is no such document.
    async fn doc_model(
        &self,
        location: ResourceLocation,
    ) -> Result<Option<DocumentHandle>, String> {
        let uri = {
            let location = location.clone();
            self.read_on_ui(move |store, _| {
                workbench_shell::place_codecs::location_string(store, &location)
            })
            .await?
        };
        if let Some(open) = self.open_document(location.clone()).await? {
            return Ok(Some(DocumentHandle {
                uri,
                location,
                text: DocumentText::Open(open),
            }));
        }
        let fetched = self
            .caller
            .call(documents::FetchDocumentEffect {
                location: location.clone(),
            })
            .await
            .flatten();
        Ok(fetched.map(|text| DocumentHandle {
            uri,
            location,
            text: DocumentText::Stored(Arc::new(hisnapshot::StringText::from(text))),
        }))
    }

    /// Apply a model's edits. On an open document they are one
    /// `Document::edit`, rejected unless the document is still at the
    /// revision the model was read at; an unopened document is stored whole.
    async fn doc_edit(&self, handle: &DocumentHandle, edits: Vec<Edit>) -> Result<(), String> {
        let mut edits = edits;
        edits.sort_by_key(|edit| edit.start);
        if edits.windows(2).any(|pair| pair[0].end > pair[1].start)
            || edits.iter().any(|edit| edit.end < edit.start)
        {
            return Err("the edits overlap".to_owned());
        }
        match &handle.text {
            DocumentText::Open(open) => {
                let operation = edits_to_operation(&open.text, &edits);
                let open = open.clone();
                let (answer, answered) = tokio::sync::oneshot::channel();
                self.run_on_ui(move |store, ui, fx| {
                    let _ = answer.send(apply_edit(store, ui, &open, &operation, fx));
                });
                answered.await.map_err(|_| CLIENT_CLOSED.to_owned())?
            }
            DocumentText::Stored(text) => {
                use hisnapshot::TextModel as _;
                let mut fresh = String::new();
                let mut at = 0;
                for edit in &edits {
                    fresh.push_str(&text.slice(at..edit.start));
                    fresh.push_str(&edit.text);
                    at = edit.end;
                }
                fresh.push_str(&text.slice(at..text.length()));
                self.store(handle.location.clone(), fresh).await
            }
        }
    }

    async fn store(&self, location: ResourceLocation, text: String) -> Result<(), String> {
        match self
            .caller
            .call(documents::StoreDocumentEffect { location, text })
            .await
        {
            Some(true) => Ok(()),
            _ => Err("the host did not store the document".to_owned()),
        }
    }

    /// Replace a document's text. An open document takes the change
    /// as an edit (`Document::edit`: undo, change sinks, reparse);
    /// an unopened one stores through its host.
    async fn doc_write(&self, location: ResourceLocation, text: String) -> Result<(), String> {
        let Some(open) = self.open_document(location.clone()).await? else {
            return self.store(location, text).await;
        };
        // A patch, not a picture (docs/editor/diff.md §9, decision 1) —
        // diffed here, off the UI thread.
        let fresh = text::text::Text::from_string_exact(&text);
        let operation = myersdiff::diff(&open.text, &fresh);
        let (answer, answered) = tokio::sync::oneshot::channel();
        self.run_on_ui(move |store, ui, fx| {
            let _ = answer.send(apply_edit(store, ui, &open, &operation, fx));
        });
        answered.await.map_err(|_| CLIENT_CLOSED.to_owned())?
    }
}

/// A captured snapshot: the value the script reads, and what the
/// handle's `next()` compares a later capture against.
enum Snapshot {
    Session(hiahp::api::Snapshot),
    Workbench(workbench_shell::api::Snapshot),
}

impl Snapshot {
    fn same(&self, other: &Snapshot) -> bool {
        match (self, other) {
            (Snapshot::Session(one), Snapshot::Session(other)) => one.same(other),
            (Snapshot::Workbench(one), Snapshot::Workbench(other)) => one.same(other),
            _ => false,
        }
    }

    fn into_reply(self) -> Reply {
        let value = match &self {
            Snapshot::Session(captured) => captured.value(),
            Snapshot::Workbench(captured) => captured.value(),
        };
        Reply::Reference {
            value,
            attachment: Some(Arc::new(self)),
        }
    }
}

/// A document returned to a script as a model.
struct DocumentHandle {
    uri: String,
    location: ResourceLocation,
    text: DocumentText,
}

enum DocumentText {
    Open(OpenText),
    /// The text fetched from the host when the model was read.
    Stored(Arc<hisnapshot::StringText<String>>),
}

impl DocumentHandle {
    fn into_reply(self) -> Reply {
        let handle = Arc::new(self);
        Reply::Reference {
            value: hisnapshot::Value::Node(Arc::new(DocumentNode(Arc::clone(&handle)))),
            attachment: Some(handle),
        }
    }
}

/// A `DocumentHandle` as the prelude's `DocumentModel` reads it.
struct DocumentNode(Arc<DocumentHandle>);

impl hisnapshot::Node for DocumentNode {
    fn keys(&self) -> Vec<&'static str> {
        vec!["uri", "versionId", "text"]
    }

    fn get(&self, key: &str) -> Option<hisnapshot::Value> {
        match key {
            "uri" => Some(hisnapshot::Value::json(self.0.uri.as_str())),
            "versionId" => Some(hisnapshot::Value::json(match &self.0.text {
                DocumentText::Open(open) => open.revision,
                DocumentText::Stored(_) => 0,
            })),
            "text" => Some(match &self.0.text {
                DocumentText::Open(open) => hisnapshot::Value::text(RopeText(open.text.clone())),
                DocumentText::Stored(text) => {
                    hisnapshot::Value::Text(Arc::clone(text) as Arc<dyn hisnapshot::TextModel>)
                }
            }),
            _ => None,
        }
    }
}

/// A document's rope as a script reads it: by line and by range,
/// O(log n) to get anywhere.
struct RopeText(text::text::Text);

impl RopeText {
    fn bytes(&self, view: &mut text::text_view::TextView, offset: usize) -> usize {
        view.utf16_to_byte(offset.min(u32::MAX as usize) as u32) as usize
    }

    /// A line's bytes, without its terminator.
    fn line_bytes(
        &self,
        view: &mut text::text_view::TextView,
        line: usize,
    ) -> Option<std::ops::Range<usize>> {
        if line >= view.line_count().0 {
            return None;
        }
        let line = text::line_number::LineNumber(line);
        let start = view.line_start_offset(line);
        let mut end = view.line_end_offset(line);
        for terminator in ["\n", "\r"] {
            if end > start && view.byte_string(end - 1, end) == terminator {
                end -= 1;
            }
        }
        Some(start..end)
    }
}

impl hisnapshot::TextModel for RopeText {
    fn length(&self) -> usize {
        let mut view = self.0.view();
        let end = view.byte_count().min(u32::MAX as usize) as u32;
        view.byte_to_utf16(end) as usize
    }

    fn line_count(&self) -> usize {
        self.0.line_count().0
    }

    fn line(&self, line: usize) -> Option<String> {
        let mut view = self.0.view();
        let bytes = self.line_bytes(&mut view, line)?;
        Some(view.byte_string(bytes.start, bytes.end))
    }

    fn slice(&self, range: std::ops::Range<usize>) -> String {
        let mut view = self.0.view();
        let start = self.bytes(&mut view, range.start);
        let end = self.bytes(&mut view, range.end).max(start);
        view.byte_string(start, end)
    }

    fn offset_at(&self, line: usize, column: usize) -> usize {
        let mut view = self.0.view();
        match self.line_bytes(&mut view, line) {
            Some(bytes) => {
                let start = view.byte_to_utf16(bytes.start as u32) as usize;
                let end = view.byte_to_utf16(bytes.end as u32) as usize;
                (start + column).min(end)
            }
            None => self.length(),
        }
    }

    fn position_at(&self, offset: usize) -> (usize, usize) {
        let mut view = self.0.view();
        let at = self.bytes(&mut view, offset);
        let line = match view.byte_count() {
            0 => 0,
            _ => view.line_at(at).0,
        };
        let line = line.min(view.line_count().0.saturating_sub(1));
        let bytes = self.line_bytes(&mut view, line).unwrap_or(0..0);
        let at = at.clamp(bytes.start, bytes.end);
        let column = view.byte_to_utf16(at as u32) - view.byte_to_utf16(bytes.start as u32);
        (line, column as usize)
    }

    fn find(&self, needle: &str, from: usize, limit: usize) -> Vec<std::ops::Range<usize>> {
        // The scan reads the text from `from`; it is linear by nature
        // and the script asked for it.
        let mut view = self.0.view();
        let start = self.bytes(&mut view, from);
        let rest = view.byte_string(start, view.byte_count());
        let base = view.byte_to_utf16(start as u32) as usize;
        hisnapshot::StringText::from(rest)
            .find(needle, 0, limit)
            .into_iter()
            .map(|found| base + found.start..base + found.end)
            .collect()
    }

    fn value(&self) -> String {
        let mut view = self.0.view();
        let end = view.byte_count();
        view.byte_string(0, end)
    }
}

/// A model's edits as one operation over the rope they were read
/// from: sorted, apart, offsets in UTF-16 units.
fn edits_to_operation(text: &text::text::Text, edits: &[Edit]) -> operation::operation::Operation {
    use operation::op::Op;
    let mut view = text.view();
    let mut ops = Vec::new();
    let mut at = 0usize;
    for edit in edits {
        let start = (view.utf16_to_byte(edit.start.min(u32::MAX as usize) as u32) as usize).max(at);
        let end = (view.utf16_to_byte(edit.end.min(u32::MAX as usize) as u32) as usize).max(start);
        if start > at {
            ops.push(Op::Retain((start - at) as u32));
        }
        if end > start {
            ops.push(Op::Delete(view.byte_string(start, end)));
        }
        if !edit.text.is_empty() {
            ops.push(Op::Insert(edit.text.clone()));
        }
        at = end;
    }
    if view.byte_count() > at {
        ops.push(Op::Retain((view.byte_count() - at) as u32));
    }
    operation::operation::Operation::from_ops(ops)
}

#[derive(serde::Deserialize)]
struct EditsArgument {
    edits: Vec<Edit>,
}

/// One replacement: offsets in UTF-16 units of the model's text.
#[derive(serde::Deserialize)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

#[derive(serde::Deserialize)]
struct WaitArgument {
    side: String,
    target: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct Commit {
    revision: u64,
}

fn shown_view(passed: Option<Attachment>) -> Result<Arc<dyn crate::ui::ScriptView>, String> {
    passed
        .as_ref()
        .and_then(|value| value.downcast_ref::<crate::ui::ViewHandle>())
        .map(|handle| Arc::clone(&handle.0))
        .ok_or_else(|| "a view is shown".to_owned())
}

#[derive(serde::Deserialize)]
struct DocArgument {
    path: String,
    text: Option<String>,
}

fn parse_argument<T: serde::de::DeserializeOwned>(
    argument: serde_json::Value,
) -> Result<T, String> {
    serde_json::from_value(argument).map_err(|error| format!("malformed call: {error}"))
}

fn resolve_path(base: Option<&ResourceLocation>, path: &str) -> Result<ResourceLocation, String> {
    let base = base.ok_or("the script has no location to resolve paths against")?;
    resolve(base, path).ok_or_else(|| format!("unresolvable path {path:?}"))
}

/// An open document captured for a write: its id, revision and
/// text.
#[derive(Clone)]
struct OpenText {
    documents: imba::store::Id<OpenDocuments>,
    id: DocumentId,
    revision: u64,
    text: text::text::Text,
}

/// Apply a script's edit to an open document. Fails when the
/// document changed since the script read it: the user's typing wins.
fn apply_edit(
    store: &mut Store,
    ui: &UiCtx,
    open: &OpenText,
    operation: &operation::operation::Operation,
    fx: &mut Fx<'_>,
) -> Result<(), String> {
    let (documents, id) = (open.documents, open.id);
    let Some(mut document) = OpenDocuments::document(store, documents, id) else {
        return Err("the document closed while the script wrote it".to_owned());
    };
    if document.revision() != open.revision {
        return Err("the document changed while the script wrote it".to_owned());
    }
    if operation
        .iter()
        .all(|op| matches!(op, operation::op::Op::Retain(_)))
    {
        return Ok(());
    }
    let text_before = document.text().clone();
    let theme = ::editor::env::Themes::of(store);
    fx.scope(
        move |command| Verb::at(documents, documents::DocumentsCommand::Editor(id, command)),
        |fx| {
            document.edit(operation, store, ui, &theme, fx);
            if let Some(parsers) = ::editor::env::Parsers::of(store) {
                document.launch_reparse(parsers, fx);
            }
            if let Some(location) = OpenDocuments::location(store, documents, id) {
                for sink in editor::change_sink::InstalledChangeSink::of(store) {
                    sink.changed(store, &document, &location, open.revision, &text_before, fx);
                }
            }
        },
    );
    OpenDocuments::put_document(store, documents, id, document);
    Ok(())
}

pub(crate) struct ShowDocuments {
    pub locations: Vec<ResourceLocation>,
}

impl himark::commands::HimarkCommand for ShowDocuments {
    fn id(&self) -> &'static str {
        "script.show"
    }

    fn name(&self) -> String {
        "Show Script Output".to_owned()
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
            return;
        };
        workbench_shell::workspace::open_locations(store, ui, window, &self.locations, fx);
    }
}

pub fn resolve(base: &ResourceLocation, path: &str) -> Option<ResourceLocation> {
    let mut segments: Vec<String> = base
        .path()
        .get(..base.path().len().saturating_sub(1))
        .unwrap_or_default()
        .to_vec();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            name => segments.push(name.to_owned()),
        }
    }
    (!segments.is_empty()).then(|| {
        ResourceLocation::new(
            editor::location::ResourceType::document(),
            base.authority().clone(),
            segments,
        )
    })
}

pub struct RunScriptHandler {
    pub client: Client,
    pub kinds: crate::ui::ViewKinds,
    /// The store and `UiCtx` views are built with on the worker.
    pub background_layout: Arc<editor::env::BackgroundLayout>,
}

impl imba::effect::EffectHandler<RunScriptEffect> for RunScriptHandler {
    async fn handle(&self, effect: RunScriptEffect) -> RunResult {
        let RunScriptEffect {
            script,
            window,
            serial,
            cancelled,
            events,
        } = effect;
        let client = Client {
            window,
            run: Some((script.name.clone(), serial)),
            ..self.client.clone()
        };
        let events = events.lock().expect("events").take();
        let kinds = self.kinds.clone();
        let background_layout = Arc::clone(&self.background_layout);
        let world = crate::run::ScriptCallbacks {
            call: Box::new({
                let base = script.base.clone();
                move |name, argument, passed| {
                    let client = client.clone();
                    let base = base.clone();
                    Box::pin(
                        async move { client.call(base.as_ref(), name, argument, passed).await },
                    )
                }
            }),
            ui: Some(Box::new(move |name, argument, passed| {
                let theme = background_layout.theme();
                background_layout.with_ctx(|store, ui| {
                    let cx = crate::ui::BuildContext {
                        store,
                        ui,
                        theme: &theme,
                    };
                    kinds.call(&cx, name, argument, passed)
                })
            })),
            next_event: events.map(|events| {
                let events = Arc::new(tokio::sync::Mutex::new(events));
                Box::new(move || {
                    let events = Arc::clone(&events);
                    Box::pin(async move { events.lock().await.recv().await })
                        as crate::run::CallFuture<Option<crate::run::ScriptEvent>>
                })
                    as Box<dyn FnMut() -> crate::run::CallFuture<Option<crate::run::ScriptEvent>>>
            }),
            on_log: Box::new({
                let poster = self.client.poster.clone();
                let name = script.name.clone();
                move |line| {
                    poster.post(AppCommand::Verb(Verb::once(ScriptLogged {
                        name: name.clone(),
                        serial,
                        line: truncate(line, MAX_LINE_BYTES),
                    })))
                }
            }),
            cancelled,
            workbench: true,
            docs: true,
        };
        crate::run::run_script(
            &script.name,
            &script.source,
            world,
            crate::run::Limits::default(),
        )
        .await
        .into()
    }
}

// ---------------------------------------------------------------------
// The plugin.

/// The script runner as a plugin: the editor command, the
/// `StartScript` command, the run effect, and the change count
/// `next()` waits on.
#[derive(Default)]
pub struct ScriptPlugin {
    /// The kinds of view a script can build. A plugin that has a
    /// view to offer registers it here before the app is built.
    pub kinds: crate::ui::ViewKinds,
}

impl himark::plugin::Plugin for ScriptPlugin {
    fn enrichers(&self, enrichers: &mut ::editor::enrich::Enrichers) {
        enrichers.register(Arc::new(crate::fence::ScriptFenceEnricher));
    }

    fn install(&self, app: &mut himark::app::Himark, _cx: &himark::plugin::PluginContext) {
        app.register_editor_command(Arc::new(RunScript));
        let (changed, changes) = tokio::sync::watch::channel(0u64);
        app.register_handler::<RunScriptEffect>(RunScriptHandler {
            client: Client {
                poster: app.poster(),
                caller: app.effect_caller(),
                changes,
                window: None,
                run: None,
            },
            kinds: self.kinds.clone(),
            background_layout: Arc::clone(app.background_layout()),
        });
        // Every batch that changed something counts; a quiet batch
        // (a script's own read among them) does not.
        app.register_batch_lane(Arc::new(move |_store, _ui, all_quiet, _fx| {
            if !all_quiet {
                changed.send_modify(|count| *count += 1);
            }
        }));
    }
}

/// The end of the name of a document that is a script.
pub const SCRIPT_DOCUMENT_SUFFIX: &str = ".himark.js";

/// The name of the script a document is, when its location says it
/// is one: its path. The whole text of such a document is the
/// script's source, as a fence's content is. `RunScript` starts the
/// run under this name, and the document's inlays
/// (`fence::ScriptFenceEnricher`) show the record of this name.
pub fn document_script_name(location: &ResourceLocation) -> Option<String> {
    location
        .name()
        .ends_with(SCRIPT_DOCUMENT_SUFFIX)
        .then(|| location.path().join("/"))
}

/// `script.run` on a `.himark.js` document: the document's text is
/// the script, its path the name. The same run as the button of the
/// document's header starts, from the text as it stands now.
pub struct RunScript;

impl editor::dynamic::DynamicEditorCommand for RunScript {
    fn id(&self) -> &'static str {
        "script.run"
    }

    fn name(&self) -> String {
        "Run Script".to_owned()
    }

    fn offers_at(&self, location: &ResourceLocation) -> bool {
        document_script_name(location).is_some()
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        document: &mut editor::document::Document,
        _editor: editor::editor::EditorId,
        location: &ResourceLocation,
        _payload: Option<Box<dyn std::any::Any + Send + Sync>>,
        _fx: &mut editor::editor::EditorEffects<'_>,
    ) {
        let Some(name) = document_script_name(location) else {
            return;
        };
        let source = {
            let mut view = document.text().view();
            let end = view.byte_count().min(u32::MAX as usize) as u32;
            view.substring(0..end)
        };
        himark::commands::AppRequests::push(
            store,
            Arc::new(StartScript(Script {
                name,
                source,
                base: Some(location.clone()),
            })),
        );
    }
}

#[cfg(test)]
mod tests;
