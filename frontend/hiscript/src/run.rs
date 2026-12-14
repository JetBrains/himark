// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use rquickjs::{Context, Ctx, Function, Module, Object, Persistent, Promise, Runtime, Value};

pub(crate) type CallFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// Opaque data returned together with a value. When the script
/// passes that value to a later call (`next()`, `applyEdits`), the
/// call receives this data back.
pub type Attachment = Arc<dyn std::any::Any + Send + Sync>;

/// The successful result of a call.
pub enum Reply {
    /// A bounded value, copied to the script.
    Json(serde_json::Value),
    /// A Rust value that stays in Rust (hisnapshot). The script reads
    /// its members on demand; nothing is copied up front.
    Reference {
        value: hisnapshot::Value,
        attachment: Option<Attachment>,
    },
}

impl From<serde_json::Value> for Reply {
    fn from(value: serde_json::Value) -> Self {
        Reply::Json(value)
    }
}

/// The result of a synchronous view function.
pub type UiResult = Result<hisnapshot::Value, String>;

/// An event for one of the script's callbacks: the handler's id, the
/// event's data, and the view as it is shown, with its revision.
pub struct ScriptEvent {
    pub handler: u32,
    pub payload: serde_json::Value,
    pub view: hisnapshot::Value,
    pub revision: u64,
}

/// A reply, or an error message.
pub type CallResult = Result<Reply, String>;

/// The callbacks a run is given. The script's `himark` object is
/// JavaScript (prelude.js) built on ONE asynchronous function,
/// `call`: a name, a JSON argument and, optionally, the attachment of
/// a value an earlier call returned. A `Reply::Reference` is read
/// through synchronous accessor functions on the worker thread.
pub struct ScriptCallbacks {
    pub call: Box<dyn FnMut(String, serde_json::Value, Vec<Attachment>) -> CallFuture<CallResult>>,

    /// The synchronous view functions (`himark.ui`): build a view,
    /// read or change one of its members. `None` when the client
    /// shows no script views.
    pub ui: Option<Box<dyn Fn(&str, serde_json::Value, Vec<Attachment>) -> UiResult>>,

    /// Waits for the next event for one of the script's callbacks;
    /// resolves to `None` when no more will come. A run that called
    /// `ui.show` stays alive for these after its default export
    /// returned.
    pub next_event: Option<Box<dyn FnMut() -> CallFuture<Option<ScriptEvent>>>>,

    /// Called with each log line as the script logs it. The outcome
    /// also carries the last lines.
    pub on_log: Box<dyn FnMut(&str)>,

    /// Set from outside to stop the run at its next instruction.
    pub cancelled: Arc<AtomicBool>,

    /// The client has windows (`himark.workbench`).
    pub workbench: bool,

    /// The client has documents (`himark.docs`).
    pub docs: bool,
}

impl ScriptCallbacks {
    pub fn disconnected() -> Self {
        Self {
            call: Box::new(|name, _, _| {
                Box::pin(std::future::ready(Err(format!(
                    "{name}: nothing answers calls in this run"
                ))))
            }),
            ui: None,
            next_event: None,
            on_log: Box::new(|_| {}),
            cancelled: Arc::default(),
            workbench: false,
            docs: false,
        }
    }
}

pub struct Limits {
    pub memory: usize,

    pub compute: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 64 << 20,
            compute: Duration::from_secs(2),
        }
    }
}

/// How many log lines the outcome carries: the last ones. Every
/// line is also passed to `ScriptCallbacks::on_log` when logged.
pub const MAX_LOG_LINES: usize = 256;

/// How many calls one run may await at once.
pub const MAX_CONCURRENT_CALLS: usize = 256;

/// How many `Reply::Reference` values one run may keep alive at once.
const MAX_LIVE_VALUES: usize = 1 << 20;

#[derive(Debug, Default)]
pub struct ScriptOutcome {
    /// The last `MAX_LOG_LINES` lines.
    pub log: Vec<String>,

    /// How many lines the script logged in total.
    pub logged: usize,

    /// The default export's return value, when it is JSON.
    pub result: Option<serde_json::Value>,

    pub error: Option<String>,
}

/// A call the script made that has not been started yet.
struct QueuedCall {
    name: String,
    argument: String,
    /// The ids of the values passed with the call.
    value_ids: Vec<u32>,
    resolve: Persistent<Function<'static>>,
    reject: Persistent<Function<'static>>,
}

/// A started call and the promise it resolves.
struct RunningCall {
    resolve: Persistent<Function<'static>>,
    reject: Persistent<Function<'static>>,
    future: CallFuture<CallResult>,
}

enum Step {
    Done(Result<Option<serde_json::Value>, String>),
    Calls(Vec<QueuedCall>),
}

const PRELUDE: &str = include_str!("prelude.js");

pub async fn run_script(
    name: &str,
    source: &str,
    callbacks: ScriptCallbacks,
    limits: Limits,
) -> ScriptOutcome {
    let ScriptCallbacks {
        mut call,
        ui,
        mut next_event,
        on_log,
        cancelled,
        workbench,
        docs,
    } = callbacks;
    let log: Rc<RefCell<LogBuffer>> = Rc::default();
    let queue: Rc<RefCell<Vec<QueuedCall>>> = Rc::default();
    let values: Rc<RefCell<ValueTable>> = Rc::default();
    let alive: Rc<std::cell::Cell<bool>> = Rc::default();

    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return error_outcome(&log, format!("engine: {error}")),
    };
    runtime.set_memory_limit(limits.memory);

    let deadline = Arc::new(Mutex::new(Instant::now() + limits.compute));
    {
        let deadline = Arc::clone(&deadline);
        let cancelled = Arc::clone(&cancelled);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            cancelled.load(Ordering::Relaxed)
                || Instant::now() > *deadline.lock().expect("deadline")
        })));
    }
    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(error) => return error_outcome(&log, format!("engine: {error}")),
    };

    let env =
        serde_json::json!({ "workbench": workbench, "docs": docs, "ui": ui.is_some() }).to_string();
    let staged: Result<
        (
            Persistent<Object<'static>>,
            Persistent<Promise<'static>>,
            Persistent<Object<'static>>,
            Persistent<Function<'static>>,
        ),
        String,
    > = context.with(|ctx| {
        let (himark, dispatch) =
            himark_object(&ctx, &log, on_log, &queue, &values, ui, &alive, env)
                .map_err(|e| error_text(&ctx, e))?;
        let (module, evaluated) = Module::declare(ctx.clone(), name, source)
            .and_then(|module| module.eval())
            .map_err(|e| error_text(&ctx, e))?;
        let namespace = module.namespace().map_err(|e| error_text(&ctx, e))?;
        Ok((
            Persistent::save(&ctx, himark),
            Persistent::save(&ctx, evaluated),
            Persistent::save(&ctx, namespace),
            Persistent::save(&ctx, dispatch),
        ))
    });
    let (himark, evaluated, namespace, dispatch) = match staged {
        Ok(staged) => staged,
        Err(error) => return error_outcome(&log, error),
    };
    run_pending_jobs(&runtime);
    let root: Result<Persistent<Promise<'static>>, String> = context.with(|ctx| {
        let evaluated = evaluated.restore(&ctx).map_err(|e| e.to_string())?;
        if let rquickjs::promise::PromiseState::Rejected = evaluated.state() {
            return Err(rejection_text(&ctx, &evaluated));
        }
        let namespace = namespace.restore(&ctx).map_err(|e| e.to_string())?;
        let default: Function = namespace
            .get("default")
            .map_err(|_| "the module exports no default function".to_owned())?;
        let himark = himark.restore(&ctx).map_err(|e| e.to_string())?;
        let value: Value = default.call((himark,)).map_err(|e| error_text(&ctx, e))?;
        let promise = Promise::from_value(value)
            .map_err(|_| "the default export must be async (answer a promise)".to_owned())?;
        Ok(Persistent::save(&ctx, promise))
    });
    let root = match root {
        Ok(root) => root,
        Err(error) => return error_outcome(&log, error),
    };

    let mut running: Vec<RunningCall> = Vec::new();
    // The default export's result, once it returned. The run goes on
    // after that only while it waits for events.
    let mut finished: Option<Option<serde_json::Value>> = None;
    let mut event: Option<CallFuture<Option<ScriptEvent>>> = None;
    let outcome = |log: &Rc<RefCell<LogBuffer>>, result| {
        let log = log.take();
        ScriptOutcome {
            logged: log.logged,
            log: log.lines.into(),
            result,
            error: None,
        }
    };
    loop {
        run_pending_jobs(&runtime);
        let step = match finished {
            Some(_) => Step::Calls(queue.borrow_mut().drain(..).collect()),
            None => context.with(|ctx| {
                let root = match root.clone().restore(&ctx) {
                    Ok(root) => root,
                    Err(error) => return Step::Done(Err(error.to_string())),
                };
                match root.state() {
                    rquickjs::promise::PromiseState::Resolved => Step::Done(result_of(&ctx, &root)),
                    rquickjs::promise::PromiseState::Rejected => {
                        Step::Done(Err(rejection_text(&ctx, &root)))
                    }
                    rquickjs::promise::PromiseState::Pending => {
                        Step::Calls(queue.borrow_mut().drain(..).collect())
                    }
                }
            }),
        };
        let calls = match step {
            Step::Done(Ok(result)) => {
                finished = Some(result);
                queue.borrow_mut().drain(..).collect()
            }
            Step::Done(Err(error)) => return error_outcome(&log, error),
            Step::Calls(calls) => calls,
        };
        for pending in calls {
            let argument =
                serde_json::from_str(&pending.argument).unwrap_or(serde_json::Value::Null);
            let attachments = attachments_of(&values, &pending.value_ids);
            let future: CallFuture<CallResult> = match running.len() < MAX_CONCURRENT_CALLS {
                true => call(pending.name, argument, attachments),
                false => Box::pin(std::future::ready(Err(format!(
                    "more than {MAX_CONCURRENT_CALLS} calls in flight"
                )))),
            };
            running.push(RunningCall {
                resolve: pending.resolve,
                reject: pending.reject,
                future,
            });
        }
        // A run that showed a view waits for its callbacks' events.
        if event.is_none() && alive.get() {
            event = next_event.as_mut().map(|next| next());
        }
        // The run ends when its default export returned and no event
        // can come; calls still running then are dropped.
        if event.is_none() {
            if let Some(result) = finished.take() {
                return outcome(&log, result);
            }
            if running.is_empty() {
                return error_outcome(
                    &log,
                    "the script awaits something no call will answer".to_owned(),
                );
            }
        }
        // All running calls and the next event are polled together;
        // the first to finish resumes the script.
        enum Woke {
            Call(usize, CallResult),
            Event(Option<ScriptEvent>),
        }
        let woke = std::future::poll_fn(|cx| {
            for (index, each) in running.iter_mut().enumerate() {
                if let Poll::Ready(answer) = each.future.as_mut().poll(cx) {
                    return Poll::Ready(Woke::Call(index, answer));
                }
            }
            if let Some(next) = event.as_mut() {
                if let Poll::Ready(next) = next.as_mut().poll(cx) {
                    return Poll::Ready(Woke::Event(next));
                }
            }
            Poll::Pending
        })
        .await;
        if cancelled.load(Ordering::Relaxed) {
            return error_outcome(&log, "cancelled".to_owned());
        }
        *deadline.lock().expect("deadline") = Instant::now() + limits.compute;
        let landed: Result<(), String> = match woke {
            Woke::Call(index, answer) => {
                let RunningCall {
                    resolve, reject, ..
                } = running.swap_remove(index);
                context.with(|ctx| {
                    match answer {
                        Ok(reply) => {
                            let encoded = match reply {
                                Reply::Json(value) => {
                                    to_js(&ctx, &values, hisnapshot::Value::Json(value), None)
                                }
                                Reply::Reference { value, attachment } => {
                                    to_js(&ctx, &values, value, attachment)
                                }
                            };
                            let encoded = encoded.map_err(|e| error_text(&ctx, e))?;
                            resolve
                                .restore(&ctx)
                                .map_err(|e| e.to_string())?
                                .call::<_, ()>((encoded,))
                        }
                        Err(refusal) => reject
                            .restore(&ctx)
                            .map_err(|e| e.to_string())?
                            .call::<_, ()>((refusal,)),
                    }
                    .map_err(|e| error_text(&ctx, e))
                })
            }
            Woke::Event(None) => {
                // No more events will come: the run ends when its
                // running calls do.
                event = None;
                next_event = None;
                Ok(())
            }
            Woke::Event(Some(next)) => {
                event = None;
                context.with(|ctx| {
                    let view =
                        to_js(&ctx, &values, next.view, None).map_err(|e| error_text(&ctx, e))?;
                    dispatch
                        .clone()
                        .restore(&ctx)
                        .map_err(|e| e.to_string())?
                        .call::<_, ()>((
                            next.handler,
                            next.payload.to_string(),
                            view,
                            next.revision as f64,
                        ))
                        .map_err(|e| error_text(&ctx, e))
                })
            }
        };
        if let Err(error) = landed {
            return error_outcome(&log, error);
        }
    }
}

fn error_outcome(log: &Rc<RefCell<LogBuffer>>, error: String) -> ScriptOutcome {
    let log = log.take();
    ScriptOutcome {
        logged: log.logged,
        log: log.lines.into(),
        result: None,
        error: Some(error),
    }
}

/// The last lines a run logged, and how many it logged in total.
#[derive(Default)]
struct LogBuffer {
    lines: std::collections::VecDeque<String>,
    logged: usize,
}

impl LogBuffer {
    fn push(&mut self, line: String) {
        if self.lines.len() == MAX_LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.logged += 1;
    }
}

/// The Rust values the script has references to, keyed by the id
/// JavaScript knows them under. An entry is removed when the
/// JavaScript object for it is garbage-collected (`__release`).
#[derive(Default)]
struct ValueTable {
    entries: std::collections::HashMap<u32, (hisnapshot::Value, Option<Attachment>)>,
    last_id: u32,
}

/// Convert a value for JavaScript: `[0, json text]` for a copy,
/// `[1, id]` for a node kept in the table, `[2, id]` for a text.
fn to_js<'js>(
    ctx: &Ctx<'js>,
    values: &Rc<RefCell<ValueTable>>,
    value: hisnapshot::Value,
    attachment: Option<Attachment>,
) -> rquickjs::Result<Value<'js>> {
    let encoded = rquickjs::Array::new(ctx.clone())?;
    match value {
        hisnapshot::Value::Json(value) => {
            encoded.set(0, 0)?;
            encoded.set(1, value.to_string())?;
        }
        in_place => {
            let mut values = values.borrow_mut();
            if values.entries.len() >= MAX_LIVE_VALUES {
                return Err(rquickjs::Exception::throw_message(
                    ctx,
                    "the script holds too many values at once",
                ));
            }
            values.last_id += 1;
            let id = values.last_id;
            encoded.set(
                0,
                match in_place {
                    hisnapshot::Value::Text(_) => 2,
                    hisnapshot::Value::Opaque(_) => 3,
                    _ => 1,
                },
            )?;
            encoded.set(1, id)?;
            values.entries.insert(id, (in_place, attachment));
        }
    }
    Ok(encoded.into_value())
}

/// What a call receives for each value passed to it: the value's
/// attachment, or the value itself when it is opaque.
fn attachments_of(values: &Rc<RefCell<ValueTable>>, ids: &[u32]) -> Vec<Attachment> {
    let values = values.borrow();
    ids.iter()
        .filter_map(|id| match values.entries.get(id)? {
            (_, Some(attachment)) => Some(Arc::clone(attachment)),
            (hisnapshot::Value::Opaque(value), None) => Some(Arc::clone(value)),
            _ => None,
        })
        .collect()
}

/// Install the synchronous accessor functions. Each reads one member
/// of a value in the table, on this thread, and returns immediately.
fn install_accessors<'js>(
    ctx: &Ctx<'js>,
    values: &Rc<RefCell<ValueTable>>,
) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let node = |values: &Rc<RefCell<ValueTable>>, id: u32| match values.borrow().entries.get(&id) {
        Some((hisnapshot::Value::Node(node), _)) => Some(Arc::clone(node)),
        _ => None,
    };
    let text_of = |values: &Rc<RefCell<ValueTable>>, id: u32| match values.borrow().entries.get(&id)
    {
        Some((hisnapshot::Value::Text(text), _)) => Some(Arc::clone(text)),
        _ => None,
    };
    globals.set("__keys", {
        let values = Rc::clone(values);
        Function::new(ctx.clone(), move |id: u32| -> Vec<String> {
            node(&values, id)
                .map(|node| node.keys().into_iter().map(str::to_owned).collect())
                .unwrap_or_default()
        })?
    })?;
    globals.set("__get", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, key: String| -> rquickjs::Result<Value<'js>> {
                match node(&values, id).and_then(|node| node.get(&key)) {
                    Some(value) => to_js(&ctx, &values, value, None),
                    None => Ok(Value::new_undefined(ctx)),
                }
            },
        )?
    })?;
    globals.set("__len", {
        let values = Rc::clone(values);
        Function::new(ctx.clone(), move |id: u32| -> f64 {
            node(&values, id)
                .and_then(|node| node.len())
                .map_or(-1.0, |len| len as f64)
        })?
    })?;
    globals.set("__at", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, index: f64| -> rquickjs::Result<Value<'js>> {
                match node(&values, id).and_then(|node| node.at(index as usize)) {
                    Some(value) => to_js(&ctx, &values, value, None),
                    None => Ok(Value::new_undefined(ctx)),
                }
            },
        )?
    })?;
    // Numbers of a text: its length, its line count, an offset, a
    // position (returned as a [line, column] pair).
    globals.set("__measure", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |id: u32, what: String, a: f64, b: f64| -> Vec<f64> {
                let Some(text) = text_of(&values, id) else {
                    return Vec::new();
                };
                match what.as_str() {
                    "length" => vec![text.length() as f64],
                    "lines" => vec![text.line_count() as f64],
                    "offset" => vec![text.offset_at(a as usize, b as usize) as f64],
                    "position" => {
                        let (line, column) = text.position_at(a as usize);
                        vec![line as f64, column as f64]
                    }
                    _ => Vec::new(),
                }
            },
        )?
    })?;
    // Strings of a text: a line, a range, all of it.
    globals.set("__read", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |id: u32, what: String, a: f64, b: f64| -> Option<String> {
                let text = text_of(&values, id)?;
                match what.as_str() {
                    "line" => text.line(a as usize),
                    "slice" => Some(text.slice(a as usize..b as usize)),
                    "value" => Some(text.value()),
                    _ => None,
                }
            },
        )?
    })?;
    globals.set("__find", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |id: u32, needle: String, from: f64, limit: f64| -> Vec<f64> {
                text_of(&values, id)
                    .map(|text| text.find(&needle, from as usize, limit as usize))
                    .unwrap_or_default()
                    .into_iter()
                    .flat_map(|found| [found.start as f64, found.end as f64])
                    .collect()
            },
        )?
    })?;
    globals.set("__release", {
        let values = Rc::clone(values);
        Function::new(ctx.clone(), move |id: u32| {
            values.borrow_mut().entries.remove(&id);
        })?
    })?;
    Ok(())
}

fn run_pending_jobs(runtime: &Runtime) {
    while runtime.is_job_pending() {
        if runtime.execute_pending_job().is_err() {}
    }
}

/// The default export's return value as JSON. `undefined` and values
/// JSON cannot represent (a function, a cycle) give no result.
fn result_of<'js>(
    ctx: &Ctx<'js>,
    root: &Promise<'js>,
) -> Result<Option<serde_json::Value>, String> {
    let Some(Ok(value)) = root.result::<Value>() else {
        return Ok(None);
    };
    let json: Object = ctx.globals().get("JSON").map_err(|e| e.to_string())?;
    let stringify: Function = json.get("stringify").map_err(|e| e.to_string())?;
    let encoded: Option<String> = stringify.call((value,)).unwrap_or(None);
    Ok(encoded.and_then(|encoded| serde_json::from_str(&encoded).ok()))
}

/// Install `__call`, `__log` and the accessors, evaluate the prelude,
/// and return the `himark` object it built.
fn himark_object<'js>(
    ctx: &Ctx<'js>,
    log: &Rc<RefCell<LogBuffer>>,
    on_log: Box<dyn FnMut(&str)>,
    queue: &Rc<RefCell<Vec<QueuedCall>>>,
    values: &Rc<RefCell<ValueTable>>,
    ui: Option<Box<dyn Fn(&str, serde_json::Value, Vec<Attachment>) -> UiResult>>,
    alive: &Rc<std::cell::Cell<bool>>,
    env: String,
) -> rquickjs::Result<(Object<'js>, Function<'js>)> {
    let globals = ctx.globals();
    globals.set("__log", {
        let log = Rc::clone(log);
        let on_log = RefCell::new(on_log);
        Function::new(ctx.clone(), move |line: String| {
            (on_log.borrow_mut())(&line);
            log.borrow_mut().push(line);
        })?
    })?;
    globals.set("__call", {
        let queue = Rc::clone(queue);
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  name: String,
                  argument: String,
                  value_ids: rquickjs::function::Opt<Vec<u32>>|
                  -> rquickjs::Result<Promise<'js>> {
                let (promise, resolve, reject) = Promise::new(&ctx)?;
                queue.borrow_mut().push(QueuedCall {
                    name,
                    argument,
                    value_ids: value_ids.0.unwrap_or_default(),
                    resolve: Persistent::save(&ctx, resolve),
                    reject: Persistent::save(&ctx, reject),
                });
                Ok(promise)
            },
        )?
    })?;
    // A synchronous view function: the result is converted like a
    // call's, an error is thrown.
    globals.set("__ui", {
        let values = Rc::clone(values);
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  name: String,
                  argument: String,
                  value_ids: rquickjs::function::Opt<Vec<u32>>|
                  -> rquickjs::Result<Value<'js>> {
                let Some(ui) = &ui else {
                    return Err(rquickjs::Exception::throw_message(
                        &ctx,
                        "this client shows no script views",
                    ));
                };
                let argument = serde_json::from_str(&argument).unwrap_or(serde_json::Value::Null);
                let attachments = attachments_of(&values, &value_ids.0.unwrap_or_default());
                match ui(&name, argument, attachments) {
                    Ok(value) => to_js(&ctx, &values, value, None),
                    Err(error) => Err(rquickjs::Exception::throw_message(&ctx, &error)),
                }
            },
        )?
    })?;
    globals.set("__keep_alive", {
        let alive = Rc::clone(alive);
        Function::new(ctx.clone(), move || alive.set(true))?
    })?;
    globals.set("__env", env)?;
    install_accessors(ctx, values)?;
    ctx.eval::<(), _>(PRELUDE)?;
    let himark: Object = globals.get("__himark")?;
    globals.remove("__himark")?;
    let dispatch: Function = globals.get("__dispatch")?;
    globals.remove("__dispatch")?;
    Ok((himark, dispatch))
}

fn error_text(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    match error {
        rquickjs::Error::Exception => exception_text(ctx),
        other => other.to_string(),
    }
}

fn rejection_text(ctx: &Ctx<'_>, promise: &Promise<'_>) -> String {
    match promise.result::<Value>() {
        Some(Err(rquickjs::Error::Exception)) => exception_text(ctx),
        Some(Err(other)) => other.to_string(),
        _ => "script failed".to_owned(),
    }
}

fn exception_text(ctx: &Ctx<'_>) -> String {
    let caught = ctx.catch();
    caught
        .as_exception()
        .map(|exception| exception.to_string())
        .unwrap_or_else(|| format!("{caught:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive<T>(mut future: Pin<Box<dyn Future<Output = T> + '_>>) -> T {
        use std::task::{Context, RawWaker, RawWakerVTable, Waker};
        fn raw() -> RawWaker {
            const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| raw(), |_| {}, |_| {}, |_| {});
            RawWaker::new(std::ptr::null(), &VTABLE)
        }

        let waker = unsafe { Waker::from_raw(raw()) };
        let mut cx = Context::from_waker(&waker);
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
    }

    fn run(source: &str, callbacks: ScriptCallbacks, limits: Limits) -> ScriptOutcome {
        drive(Box::pin(run_script("test.js", source, callbacks, limits)))
    }

    /// Callbacks that answer every call from a function and record
    /// each call.
    fn callbacks(
        asked: &Rc<RefCell<Vec<(String, serde_json::Value)>>>,
        answer: impl Fn(&str, &serde_json::Value) -> Result<serde_json::Value, String> + 'static,
    ) -> ScriptCallbacks {
        let asked = Rc::clone(asked);
        ScriptCallbacks {
            call: Box::new(move |name, argument, _| {
                let answer = answer(&name, &argument).map(Reply::Json);
                asked.borrow_mut().push((name, argument));
                Box::pin(std::future::ready(answer))
            }),
            workbench: true,
            docs: true,
            ..ScriptCallbacks::disconnected()
        }
    }

    #[test]
    fn a_call_passes_its_name_and_json_and_returns_json() {
        let asked = Rc::default();
        let outcome = run(
            r#"export default async function (himark) {
                const hosts = await himark.hosts();
                himark.log("hosts", hosts);
                return hosts.length;
            }"#,
            callbacks(&asked, |_, _| Ok(serde_json::json!([{ "id": "a" }]))),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(outcome.log, vec![r#"hosts [{"id":"a"}]"#]);
        assert_eq!(outcome.result, Some(serde_json::json!(1)));
        assert_eq!(
            *asked.borrow(),
            vec![(
                "session.read".to_owned(),
                serde_json::json!({ "kind": "hosts" })
            )]
        );
    }

    #[test]
    fn handles_send_their_targets_and_operations() {
        let asked = Rc::default();
        let outcome = run(
            r#"export default async function (himark) {
                const session = himark.host("box").session("ahp-session:/1");
                await session.read();
                await session.chat().send("hello");
                await session.chat("ahp-chat:/2").turn("t1").read();
                await himark.workbench.run("theme.toggle");
                await himark.docs.write("out.md", "made");
            }"#,
            callbacks(&asked, |_, _| Ok(serde_json::json!({ "turn": "t9" }))),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        let at = serde_json::json!({ "host": "box", "session": "ahp-session:/1" });
        let with = |more: serde_json::Value| {
            let mut whole = at.as_object().expect("an object").clone();
            whole.extend(more.as_object().expect("an object").clone());
            serde_json::Value::Object(whole)
        };
        assert_eq!(
            *asked.borrow(),
            vec![
                (
                    "session.read".to_owned(),
                    with(serde_json::json!({ "kind": "session" }))
                ),
                (
                    "session.do".to_owned(),
                    with(serde_json::json!({ "op": "send", "text": "hello" }))
                ),
                (
                    "session.read".to_owned(),
                    with(
                        serde_json::json!({ "kind": "turn", "chat": "ahp-chat:/2", "turn": "t1" })
                    )
                ),
                (
                    "workbench.do".to_owned(),
                    serde_json::json!({ "op": "run", "command": "theme.toggle" })
                ),
                (
                    "docs.write".to_owned(),
                    serde_json::json!({ "path": "out.md", "text": "made" })
                ),
            ]
        );
    }

    /// A chat as the client would hold it: a record with a list of
    /// turns, each with a text. Counts every member read.
    struct Chat {
        turns: usize,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl hisnapshot::Node for Chat {
        fn keys(&self) -> Vec<&'static str> {
            vec!["title", "turns"]
        }

        fn get(&self, key: &str) -> Option<hisnapshot::Value> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            match key {
                "title" => Some(hisnapshot::Value::json("a chat")),
                "turns" => Some(hisnapshot::Value::node(Turns {
                    turns: self.turns,
                    reads: Arc::clone(&self.reads),
                })),
                _ => None,
            }
        }
    }

    struct Turns {
        turns: usize,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl hisnapshot::Node for Turns {
        fn len(&self) -> Option<usize> {
            Some(self.turns)
        }

        fn at(&self, index: usize) -> Option<hisnapshot::Value> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            (index < self.turns).then(|| {
                hisnapshot::Value::text(hisnapshot::StringText::from(format!(
                    "turn {index}\nsecond line 😀 of {index}"
                )))
            })
        }
    }

    /// Callbacks whose every call returns a chat by reference, with
    /// the call's number as its attachment.
    fn chats(
        turns: usize,
        reads: &Arc<std::sync::atomic::AtomicUsize>,
        seen: &Rc<RefCell<Vec<Option<usize>>>>,
    ) -> ScriptCallbacks {
        let reads = Arc::clone(reads);
        let seen = Rc::clone(seen);
        let mut calls = 0usize;
        ScriptCallbacks {
            call: Box::new(move |_, _, attachment| {
                seen.borrow_mut().push(
                    attachment
                        .first()
                        .and_then(|attachment| attachment.downcast_ref::<usize>().copied()),
                );
                calls += 1;
                let reply = Reply::Reference {
                    value: hisnapshot::Value::node(Chat {
                        turns,
                        reads: Arc::clone(&reads),
                    }),
                    attachment: Some(Arc::new(calls)),
                };
                Box::pin(std::future::ready(Ok(reply)))
            }),
            ..ScriptCallbacks::disconnected()
        }
    }

    #[test]
    fn a_referenced_value_is_read_only_where_the_script_reads_it() {
        let reads = Arc::default();
        let outcome = run(
            r#"export default async function (himark) {
                const chat = await himark.host("box").session("s").chat().read();
                const turns = chat.turns;
                const last = turns.at(-1);
                return {
                    title: chat.title,
                    isArray: Array.isArray(turns),
                    length: turns.length,
                    last: last.getLineContent(1),
                    found: turns.findIndex((turn) => turn.getLineContent(1) === "turn 2"),
                    sliced: turns.slice(5, 7).map(String),
                };
            }"#,
            chats(1_000_000, &reads, &Rc::default()),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(
            outcome.result,
            Some(serde_json::json!({
                "title": "a chat",
                "isArray": true,
                "length": 1_000_000,
                "last": "turn 999999",
                "found": 2,
                "sliced": ["turn 5\nsecond line 😀 of 5", "turn 6\nsecond line 😀 of 6"],
            }))
        );
        // title, turns; the last turn; turns 0, 1, 2; turns 5, 6.
        assert_eq!(
            reads.load(Ordering::Relaxed),
            8,
            "a million turns, eight reads"
        );
    }

    #[test]
    fn a_text_reads_as_a_monaco_model() {
        let outcome = run(
            r#"export default async function (himark) {
                const model = (await himark.host("box").session("s").chat().read()).turns[7];
                return {
                    lines: model.getLineCount(),
                    length: model.getValueLength(),
                    line: model.getLineContent(2),
                    maxColumn: model.getLineMaxColumn(1),
                    range: model.getValueInRange({ startLineNumber: 2, startColumn: 8, endLineNumber: 2, endColumn: 15 }),
                    offset: model.getOffsetAt({ lineNumber: 2, column: 1 }),
                    position: model.getPositionAt(9),
                    matches: model.findMatches("7"),
                    whole: `${model}`,
                    json: JSON.stringify({ model }),
                    missing: (() => { try { model.getLineContent(3); } catch (error) { return error.name; } })(),
                };
            }"#,
            chats(8, &Arc::default(), &Rc::default()),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        let range = |line: u32, start: u32, end: u32| {
            serde_json::json!({ "range": {
                "startLineNumber": line, "startColumn": start, "endLineNumber": line, "endColumn": end,
            }})
        };
        assert_eq!(
            outcome.result,
            Some(serde_json::json!({
                "lines": 2,
                "length": 26,
                "line": "second line 😀 of 7",
                "maxColumn": 7,
                "range": "line 😀",
                "offset": 7,
                "position": { "lineNumber": 2, "column": 3 },
                "matches": [range(1, 6, 7), range(2, 19, 20)],
                "whole": "turn 7\nsecond line 😀 of 7",
                "json": r#"{"model":"turn 7\nsecond line 😀 of 7"}"#,
                "missing": "RangeError",
            }))
        );
    }

    #[test]
    fn a_snapshot_is_read_only_and_serializes_as_json() {
        let outcome = run(
            r#"export default async function (himark) {
                const chat = await himark.host("box").session("s").chat().read();
                const refused = [];
                for (const write of [() => { chat.title = "x"; }, () => { chat.turns.push(1); }, () => { delete chat.title; }]) {
                    try { write(); } catch (error) { refused.push(error.name); }
                }
                return { refused, keys: Object.keys(chat), copy: { ...chat }.title, whole: chat };
            }"#,
            chats(2, &Arc::default(), &Rc::default()),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(
            outcome.result,
            Some(serde_json::json!({
                "refused": ["TypeError", "TypeError", "TypeError"],
                "keys": ["title", "turns"],
                "copy": "a chat",
                "whole": {
                    "title": "a chat",
                    "turns": ["turn 0\nsecond line 😀 of 0", "turn 1\nsecond line 😀 of 1"],
                },
            }))
        );
    }

    #[test]
    fn next_passes_the_snapshot_the_handle_last_returned() {
        let seen = Rc::default();
        let outcome = run(
            r#"export default async function (himark) {
                const chat = himark.host("box").session("s").chat();
                await chat.next();
                await chat.read();
                await chat.next();
                await chat.next();
            }"#,
            chats(1, &Arc::default(), &seen),
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(
            *seen.borrow(),
            vec![None, None, Some(2), Some(3)],
            "a handle that answered nothing has seen nothing; a read carries no snapshot"
        );
    }

    #[test]
    fn a_value_is_released_when_the_script_drops_it() {
        let dropped = Arc::new(());
        let most = Rc::new(RefCell::new(0usize));
        let outcome = run(
            r#"export default async function (himark) {
                for (let round = 0; round < 500; round++) await himark.hosts();
            }"#,
            ScriptCallbacks {
                call: Box::new({
                    let dropped = Arc::clone(&dropped);
                    let most = Rc::clone(&most);
                    move |_, _, _| {
                        let values = Arc::strong_count(&dropped);
                        let mut most = most.borrow_mut();
                        *most = values.max(*most);
                        let attachment: Attachment = Arc::new(Arc::clone(&dropped));
                        Box::pin(std::future::ready(Ok(Reply::Reference {
                            value: hisnapshot::Value::node(Chat {
                                turns: 0,
                                reads: Arc::default(),
                            }),
                            attachment: Some(attachment),
                        })))
                    }
                }),
                ..ScriptCallbacks::disconnected()
            },
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert!(
            *most.borrow() < 16,
            "500 snapshots read, {} values at most",
            most.borrow()
        );
        assert_eq!(
            Arc::strong_count(&dropped),
            1,
            "the run is over: nothing holds a attachment"
        );
    }

    #[test]
    fn the_log_keeps_its_tail_and_counts_every_line() {
        let outcome = run(
            r#"export default async function (himark) {
                for (let line = 0; line < 1000; line++) himark.log(line);
            }"#,
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.logged, 1000);
        assert_eq!(outcome.log.len(), MAX_LOG_LINES);
        assert_eq!(outcome.log.last().map(String::as_str), Some("999"));
    }

    #[test]
    fn calls_in_flight_are_bounded() {
        let outcome = run(
            r#"export default async function (himark) {
                const calls = Array.from({ length: 300 }, () => himark.hosts().then(() => "answered", (error) => error.message));
                const first = await Promise.race(calls);
                return first;
            }"#,
            ScriptCallbacks {
                call: Box::new(|_, _, _| Box::pin(std::future::pending())),
                ..ScriptCallbacks::disconnected()
            },
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(
            outcome.result,
            Some(serde_json::json!(format!(
                "more than {MAX_CONCURRENT_CALLS} calls in flight"
            )))
        );
    }

    #[test]
    fn calls_in_flight_are_awaited_together() {
        // The first call never finishes; the second must still resolve.
        let outcome = run(
            r#"export default async function (himark) {
                const never = himark.host("slow").read();
                const soon = await himark.host("fast").read();
                himark.log(soon.id);
                void never;
            }"#,
            ScriptCallbacks {
                call: Box::new(|_, argument, _| match argument["host"].as_str() {
                    Some("slow") => Box::pin(std::future::pending()),
                    _ => Box::pin(std::future::ready(Ok(
                        serde_json::json!({ "id": "fast" }).into()
                    ))),
                }),
                ..ScriptCallbacks::disconnected()
            },
            Limits::default(),
        );
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.log, vec!["fast"]);
    }

    #[test]
    fn a_failed_call_is_catchable_and_fails_the_run_when_uncaught() {
        let refuse = || ScriptCallbacks {
            call: Box::new(|_, _, _| Box::pin(std::future::ready(Err("no such host".to_owned())))),
            ..ScriptCallbacks::disconnected()
        };
        let outcome = run(
            r#"export default async function (himark) {
                try { await himark.hosts(); } catch (error) { himark.log(`caught: ${error.message}`); }
            }"#,
            refuse(),
            Limits::default(),
        );
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.log, vec!["caught: no such host"]);
        let outcome = run(
            "export default async function (himark) { await himark.hosts(); }",
            refuse(),
            Limits::default(),
        );
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("no such host")),
            "error: {:?}",
            outcome.error
        );
    }

    #[test]
    fn a_script_cannot_reach_the_native_functions() {
        let outcome = run(
            r#"export default async function (himark) {
                himark.log(typeof __call, typeof __log, typeof __env, typeof __himark);
            }"#,
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert_eq!(outcome.log, vec!["undefined undefined undefined undefined"]);
    }

    #[test]
    fn a_client_without_windows_or_documents_says_null() {
        let outcome = run(
            "export default async function (himark) { return [himark.workbench, himark.docs]; }",
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert_eq!(outcome.result, Some(serde_json::json!([null, null])));
    }

    #[test]
    fn each_log_line_is_reported_when_logged() {
        let heard: Rc<RefCell<Vec<String>>> = Rc::default();
        let outcome = run(
            r#"export default async function (himark) { himark.log("one"); himark.log("two", 2); }"#,
            ScriptCallbacks {
                on_log: Box::new({
                    let heard = Rc::clone(&heard);
                    move |line| heard.borrow_mut().push(line.to_owned())
                }),
                ..ScriptCallbacks::disconnected()
            },
            Limits::default(),
        );
        assert_eq!(outcome.log, vec!["one", "two 2"]);
        assert_eq!(*heard.borrow(), outcome.log);
    }

    #[test]
    fn a_throw_becomes_the_error() {
        let outcome = run(
            r#"export default async function () { throw new Error("boom"); }"#,
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert!(
            outcome.error.as_deref().is_some_and(|e| e.contains("boom")),
            "error: {:?}",
            outcome.error
        );
        assert_eq!(outcome.result, None);
    }

    #[test]
    fn a_spinning_script_dies_by_the_deadline() {
        let started = Instant::now();
        let outcome = run(
            "export default async function () { for (;;) {} }",
            ScriptCallbacks::disconnected(),
            Limits {
                compute: Duration::from_millis(100),
                ..Limits::default()
            },
        );
        assert!(outcome.error.is_some(), "the loop must die");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "and die promptly"
        );
    }

    #[test]
    fn a_cancelled_script_dies_at_its_next_instruction() {
        let cancelled = Arc::new(AtomicBool::new(true));
        let outcome = run(
            "export default async function () { for (;;) {} }",
            ScriptCallbacks {
                cancelled,
                ..ScriptCallbacks::disconnected()
            },
            Limits {
                compute: Duration::from_secs(600),
                ..Limits::default()
            },
        );
        assert!(outcome.error.is_some(), "a cancelled run must not spin");
    }

    #[test]
    fn an_allocation_bomb_dies_by_the_cap() {
        let outcome = run(
            r#"export default async function () {
                const hog = [];
                for (;;) hog.push("x".repeat(1 << 20));
            }"#,
            ScriptCallbacks::disconnected(),
            Limits {
                memory: 8 << 20,
                ..Limits::default()
            },
        );
        assert!(outcome.error.is_some(), "the bomb must die by the cap");
    }

    #[test]
    fn awaiting_with_no_running_call_is_an_error() {
        let outcome = run(
            "export default async function () { await new Promise(() => {}); }",
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("no call will answer")),
            "error: {:?}",
            outcome.error
        );
    }

    #[test]
    fn a_malformed_module_names_its_problem() {
        let outcome = run(
            "export const x = 1;",
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("default")),
            "error: {:?}",
            outcome.error
        );
    }

    #[test]
    fn runs_share_no_state() {
        let plant = "export default async function (himark) { globalThis.seed = 42; himark.log(String(globalThis.seed)); }";
        let probe =
            "export default async function (himark) { himark.log(typeof globalThis.seed); }";
        assert_eq!(
            run(plant, ScriptCallbacks::disconnected(), Limits::default()).log,
            vec!["42"]
        );
        assert_eq!(
            run(probe, ScriptCallbacks::disconnected(), Limits::default()).log,
            vec!["undefined"],
            "the second run started from zero"
        );
    }

    /// A callback's result computed from a view that is no longer
    /// shown is not committed: the callback is called again with the
    /// current view, and its effects run once, after the commit.
    #[test]
    fn a_callback_is_called_again_until_its_view_is_current() {
        let text = |value: &Attachment| value.downcast_ref::<String>().cloned().unwrap_or_default();
        let commits: Rc<RefCell<Vec<(u64, String)>>> = Rc::default();
        let events = Rc::new(RefCell::new(std::collections::VecDeque::from([
            ScriptEvent {
                handler: 1,
                payload: serde_json::json!({ "n": 1 }),
                view: hisnapshot::Value::opaque("shown".to_owned()),
                revision: 7,
            },
        ])));
        let outcome = run(
            r#"export default async function (himark) {
                let clicks = 0;
                const button = himark.ui.button("go", (event, view) => {
                    himark.log("callback " + event.n);
                    try { himark.hosts(); } catch (error) { himark.log("blocked"); }
                    effect(() => { clicks += 1; himark.log("effect " + clicks); });
                    return view.with("label", "pressed");
                });
                await himark.ui.show(button);
                return "shown";
            }"#,
            ScriptCallbacks {
                call: Box::new({
                    let commits = Rc::clone(&commits);
                    move |name, argument, passed| {
                        let reply = match name.as_str() {
                            "ui.commit" => {
                                let revision = argument["revision"].as_u64().unwrap_or_default();
                                commits
                                    .borrow_mut()
                                    .push((revision, passed.first().map(text).unwrap_or_default()));
                                match revision {
                                    7 => Reply::Reference {
                                        value: hisnapshot::Value::node(hisnapshot::Fields(vec![
                                            ("accepted", hisnapshot::Value::json(false)),
                                            ("view", hisnapshot::Value::opaque("fresh".to_owned())),
                                            ("revision", hisnapshot::Value::json(8)),
                                        ])),
                                        attachment: None,
                                    },
                                    _ => Reply::Json(serde_json::json!({ "accepted": true })),
                                }
                            }
                            _ => Reply::Json(serde_json::Value::Null),
                        };
                        Box::pin(std::future::ready(Ok(reply)))
                    }
                }),
                ui: Some(Box::new(move |name, argument, passed| {
                    Ok(hisnapshot::Value::opaque(match name {
                        "with" => format!(
                            "{} with {}",
                            passed.first().map(text).unwrap_or_default(),
                            argument["value"]
                        ),
                        _ => argument.to_string(),
                    }))
                })),
                next_event: Some(Box::new(move || {
                    let next = events.borrow_mut().pop_front();
                    Box::pin(std::future::ready(next))
                })),
                ..ScriptCallbacks::disconnected()
            },
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "log: {:?}", outcome.log);
        assert_eq!(outcome.result, Some(serde_json::json!("shown")));
        assert_eq!(
            outcome.log,
            ["callback 1", "blocked", "callback 1", "blocked", "effect 1"]
        );
        assert_eq!(
            *commits.borrow(),
            [
                (7, "shown with \"pressed\"".to_owned()),
                (8, "fresh with \"pressed\"".to_owned())
            ]
        );
    }

    #[test]
    fn effect_outside_a_callback_is_an_error() {
        let outcome = run(
            "export default async function () { effect(() => {}); }",
            ScriptCallbacks::disconnected(),
            Limits::default(),
        );
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|error| error.contains("inside a callback")),
            "error: {:?}",
            outcome.error
        );
    }
}
