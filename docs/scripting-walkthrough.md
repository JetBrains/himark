# Scripting: a code walkthrough

This follows one script through the code, from the fence in a chat answer to
the record under it. Every snippet is quoted from the working tree; paths are
relative to `frontend/`. Line numbers are as of this tree and will drift.

The script we follow:

````markdown
```js himark:summary
export default async function (himark) {
  const session = await himark.here();
  const chat = session.chat();
  await chat.enter();
  const turn = await chat.ask("Summarize the open changes");
  himark.log(text(turn));
  return turn.parts.length;
}
```
````

It does the three things a script can do: read client state (`here`, `read`),
run a client operation (`enter`, `send`), and wait for state to change
(`next`, inside `ask`). Documents are a fourth, covered in §9.

## 1. The shape

Two threads. The UI thread owns the `Store` and runs the batch loop. The
effect worker runs the QuickJS VM inside one effect future. They talk in two
ways only:

- worker → UI: a command posted through `Poster` (`OnUi`, `ScriptLogged`), answered
  over a oneshot channel;
- UI → worker: nothing is pushed. The worker holds `Arc`s of persistent values
  it captured on the UI thread and reads them in place.

```mermaid
flowchart LR
  subgraph UI["UI thread: Store + batch loop"]
    fence["fence.rs<br/>ScriptHeader / ScriptRecordView"]
    launch["plugin.rs<br/>StartScript → launch()"]
    onui["plugin.rs<br/>OnUi commands"]
    sess["hiahp/api.rs<br/>capture / perform / lane"]
    wb["workbench-shell/api.rs<br/>capture / perform"]
    runs["ScriptRuns<br/>(store component)"]
  end
  subgraph W["effect worker"]
    handler["plugin.rs<br/>RunScriptHandler, Client"]
    engine["run.rs<br/>run_script: door, ValueTable, peeks"]
    js["prelude.js + the script<br/>(QuickJS)"]
  end
  fence -- "AppRequests: StartScript" --> launch
  launch -- "RunScriptEffect" --> handler
  handler --> engine --> js
  js -- "__call(name, json, id?)" --> engine
  engine -- "ScriptCallbacks.call" --> handler
  handler -- "Poster.post(OnUi)" --> onui
  onui --> sess
  onui --> wb
  onui -- "oneshot: Snapshot / done" --> handler
  js -- "__get/__at/__read (sync)" --> engine
  handler -- "ScriptLogged, ScriptFinished" --> runs
  runs -- "paint sees a newer stamp" --> fence
```

Crates, and which way they depend:

| crate | role | new or changed |
|---|---|---|
| `hisnapshot` | `Node`, `TextModel`, `Value`: how a Rust value is read lazily | new |
| `hiscript` | the engine (`run.rs`, `prelude.js`), the client glue (`plugin.rs`), the fence (`fence.rs`) | rewritten |
| `hiahp` (`api.rs`) | sessions side: `capture`, `perform` | new file |
| `workbench-shell` (`api.rs`) | workbench side: `capture`, `perform` | new file |
| `ahp-chat`, `ahp-session`, `changesview`, `comments`, `workbench` | implement `Node` for their own state; stamp revisions in their folds | changed |

`hisnapshot` depends on nothing of himark. The state crates depend on
`hisnapshot` only. `hiscript` reaches chat state through the two facades.

## 2. Start: the fence becomes two inlays

`hiscript/src/fence.rs`. An enricher walks the markdown tree over the changed
ranges. A fence is a script when its info string's second word carries the
scheme (`fence.rs:92`):

```rust
fn script_name(info: &str) -> Option<&str> {
    info.split_whitespace()
        .nth(1)
        .and_then(|word| word.strip_prefix(SCHEME))
        .filter(|name| !name.is_empty())
}
```

Only a closed fence counts: an answer still streaming its block has no closing
delimiter, so there is no Run button on half a script.

For each script fence `derive` (`fence.rs:169`) attaches two inlays to the
block's range, a header above and a record below:

```rust
replacement.push_inlay(
    fence.block.clone(),
    Inlay::new(
        InlayMode::Above,
        ScriptHeader {
            name: fence.name.clone(),
            text: input.text.clone(),
            content: fence.content,
            base: input.base.clone(),
        },
    ),
);
```

`ScriptHeader` holds the document's text (a rope, shared) and the byte range of
the fence body, not a copy of the source. The source is cut out when Run is
pressed. The same enricher serves a markdown document and a chat cell, because
both are editors; nothing here knows about chat.

`himarkdown`'s file-embed enricher used to treat any second word as a path. It
now skips the scheme (`plugins/himarkdown/src/fence_embed.rs:38`,
`SCRIPT_SCHEME`).

## 3. Run: from a button to an effect

The header is an ordinary `View`. Its button answers `HeaderCommand::Run`, and
`perform` (`fence.rs:278`) does one thing:

```rust
match command {
    HeaderCommand::Run => AppRequests::push(store, Arc::new(StartScript(self.script()))),
    HeaderCommand::Stop => Requests::push(store, Arc::new(Stop(self.name.to_string()))),
}
```

Why `AppRequests` and not a direct call: an inlay view does not know which
window it is in. `AppRequests` is the store note the window shell drains while
it performs a command with that window's bindings
(`workbench-shell/src/shell.rs:626`). So `StartScript` is performed as a
`HimarkCommand` with the window bound (`plugin.rs:181`):

```rust
fn perform(&self, store: &mut Store, _ui: &UiCtx, bound: &imba::focus::Bindings,
           fx: &mut himark::app::AppFx<'_>) {
    let window = bound.bound::<WindowId>().copied();
    fx.scope(AppCommand::Verb, |fx| start_script(store, self.0.clone(), window, fx));
}
```

The run keeps that `WindowId` for its whole life. It is what `himark.here()`
and `docs.show` mean by "here".

`start_script` (`plugin.rs:193`), minus the base-path default:

```rust
let name = script.name.clone();
cancel_running(store, &name, fx);
let serial = ScriptRuns::begin(store, &name);
let cancelled = Arc::new(AtomicBool::new(false));
let attachment = fx.push(
    AnyEffect::new(RunScriptEffect { script, window, serial, cancelled: Arc::clone(&cancelled) })
        .map({
            let name = name.clone();
            move |landing| Verb::once(ScriptFinished { name: name.clone(), serial, landing })
        }),
);
let mut lanes = store.get::<RunningScripts>().cloned().unwrap_or_default();
lanes.0.insert_mut(name, (attachment, cancelled));
store.put(lanes);
```

Four facts to hold on to:

- One live run per name. `cancel_running` cancels the previous one: it sets the
  `AtomicBool` the VM's interrupt handler polls and cancels the effect attachment.
- `ScriptRuns::begin` writes a fresh `ScriptRecord { running: true, serial }`
  into the store. The record view under the fence shows it on the next paint.
- `serial` identifies this run. Every later write to the record
  (`ScriptRuns::update`, `plugin.rs:131`) is dropped unless
  `record.serial == serial && record.running`. A rerun or a Stop makes all late
  messages from the old run harmless.
- The effect's result is mapped to a `ScriptFinished` command. That is the only way a
  run ends on the UI side (§10).

The other entry, `script.run` on a `.himark.js` document (`RunScript`,
`plugin.rs:1092`), pushes the same `StartScript`. There is one road.

## 4. The worker: one door

`RunScriptHandler::handle` (`plugin.rs:1011`) builds a `ScriptCallbacks` and awaits
`run_script`. The world is everything the VM can reach (`run.rs:47`):

```rust
pub struct ScriptCallbacks {
    pub call: Box<dyn FnMut(String, serde_json::Value, Option<Attachment>) -> CallFuture<CallResult>>,
    pub said: Box<dyn FnMut(&str)>,
    pub cancelled: Arc<AtomicBool>,
    pub workbench: bool,
    pub docs: bool,
}
```

`call` is the door: a name, a JSON argument, and optionally a value an earlier
call answered. The handler wires it to `Client::call`; `said` posts a `ScriptLogged`
command per log line. The engine (`run.rs`) knows nothing about himark: its
tests run against closures.

Inside the VM the door is one global, `__call` (`run.rs:553`). It runs
nothing. It makes a promise and queues the request:

```rust
let (promise, resolve, reject) = Promise::new(&ctx)?;
queue.borrow_mut().push(QueuedCall {
    name,
    argument,
    held: held.0,
    resolve: Persistent::save(&ctx, resolve),
    reject: Persistent::save(&ctx, reject),
});
Ok(promise)
```

The loop in `run_script` (`run.rs:225`) is the scheduler. Each round:

1. `pump` the VM's job queue until the script is stuck on awaits.
2. If the script's root promise settled, return the outcome.
3. Drain `queue` into `running`, starting each call's future (refused past
   `MAX_CONCURRENT_CALLS = 256`).
4. Await all running futures at once and take the first that answers:

```rust
let (index, answer) = std::future::poll_fn(|cx| {
    for (index, each) in running.iter_mut().enumerate() {
        if let Poll::Ready(answer) = each.answer.as_mut().poll(cx) {
            return Poll::Ready((index, answer));
        }
    }
    Poll::Pending
})
.await;
```

5. Re-arm the compute deadline (2 s between awaits, enforced by the interrupt
   handler at `run.rs:170`), resolve or reject that call's promise, go to 1.

So `Promise.all` over several calls is concurrent, and a script that awaits
something no call will answer fails instead of hanging (`running.is_empty()`).

### What an answer is

```rust
pub enum Reply {
    Json(serde_json::Value),
    Value { value: hisnapshot::Value, attachment: Option<Attachment> },
}
```

`Json` is copied into the VM. `Value` is not: `to_js` (`run.rs:363`) stores it
in the run's `ValueTable` table and hands JS a two-element array.

```rust
struct ValueTable {
    values: std::collections::HashMap<u32, (hisnapshot::Value, Option<Attachment>)>,
    minted: u32,
}
```

`[0, jsonText]` is a copy, `[1, id]` a node held in place, `[2, id]` a text.
The `attachment` rides along in the table. The engine never looks inside it; it is
how a later call says "about that value" (`pending.held` →
`held.values.get(&id)?.1`). `next()` and `applyEdits` both use it.

## 5. Reading in place: `hisnapshot`, peeks, proxies

The contract between a state crate and a script is two traits
(`hisnapshot/src/lib.rs:40`):

```rust
pub trait Node: Send + Sync {
    fn keys(&self) -> Vec<&'static str> { Vec::new() }   // a record's fields
    fn get(&self, _key: &str) -> Option<Value> { None }
    fn len(&self) -> Option<usize> { None }               // Some for a list
    fn at(&self, _index: usize) -> Option<Value> { None }
}

pub enum Value {
    Json(serde_json::Value),
    Text(Arc<dyn TextModel>),
    Node(Arc<dyn Node>),
}
```

A node is either a record (`keys`/`get`) or a list (`len`/`at`). `TextModel`
(`lib.rs:64`) is the read half of Monaco's `ITextModel` over UTF-16 offsets:
`length, line_count, line, slice, offset_at, position_at, find, value`.

The engine seats synchronous functions over the `ValueTable` table (`install_accessors`,
`run.rs:401`): `__keys, __get, __len, __at, __measure, __read, __find,
__release`. For example `__get`:

```rust
move |ctx: Ctx<'js>, id: u32, key: String| -> rquickjs::Result<Value<'js>> {
    match node(&held, id).and_then(|node| node.get(&key)) {
        Some(value) => to_js(&ctx, &held, value, None),
        None => Ok(Value::new_undefined(ctx)),
    }
}
```

A peek never leaves the worker and never awaits. It calls `Node::get` on an
`Arc` the worker already holds, and the child it returns is spelled the same
way: a small value as JSON, a nested node as a new id.

The prelude turns ids into JS objects (`prelude.js:50`):

```js
const decode = (spelled) => {
  if (spelled === undefined) return undefined;
  const [tag, payload] = spelled;
  if (tag === 0) return JSON.parse(payload);
  if (tag === 2) return new TextModel(payload);
  const length = peek.len(payload);
  return length < 0 ? record(payload) : list(payload, length);
};
```

A list is a `Proxy` over a real empty array, so `Array.isArray` is true and
every `Array.prototype` method works through `length` and index reads
(`prelude.js:96`):

```js
get(items, key, receiver) {
  if (key === "length") return length;
  const at = index(key);
  if (at >= 0) return at < length ? decode(peek.at(id, at)) : undefined;
  return Reflect.get(items, key, receiver);
},
```

`chat.turns[chat.turns.length - 1]` is two peeks, whatever the transcript's
size. `chat.turns.map(...)` is linear, because the script asked for all of
them. A record is the same idea with memoized fields (`prelude.js:61`); it
answers `undefined` for `then` without peeking, since `await` asks every value
for one.

Lifetime: `hold(object, id)` registers each proxy with a
`FinalizationRegistry` whose callback is `__release`. When JS collects the
object, the Rust value leaves `ValueTable`. The table is capped at
`MAX_LIVE_VALUES = 1 << 20`.

## 6. A read, end to end

`await himark.here()` is `workbench.read()`; `chat.read()` is the same path on
the session side. In JS a handle is this (`prelude.js:202`):

```js
const handle = (side, target, more) => {
  let seen;
  const answered = (snapshot) => (seen = snapshot);
  return Object.assign(
    {
      read: async () => answered(await call(`${side}.read`, target)),
      next: async () => answered(await call("wait", { side, target }, seen)),
    },
    more,
  );
};
```

`chat.read()` goes through the door as
`("session.read", {kind:"chat", host, session}, none)`. `Client::call`
(`plugin.rs:470`) routes it to `capture`, which must touch the store, which
only the UI thread may. `Client::read_on_ui` is the hop (`plugin.rs:394`):

```rust
async fn read<T: Send + Sync + 'static>(
    &self,
    work: impl FnOnce(&Store, &UiCtx) -> T + Send + Sync + 'static,
) -> Result<T, String> {
    let (answer, answered) = tokio::sync::oneshot::channel();
    self.post(move |store, ui, fx| {
        fx.quiet();
        let _ = answer.send(work(store, ui));
    });
    answered.await.map_err(|_| GONE.to_owned())
}
```

`post` wraps the closure in an `OnUi` once-command and hands it to the app's
`Poster`. `fx.quiet()` matters twice: the batch repaints nothing, and it does
not count as a change (§8), so a script's reads never wake its own `next()`.

On the UI thread the work is `hiahp::api::capture` (`hiahp/src/api.rs:140`).
The chat arm:

```rust
Target::Chat { host, session, chat } => {
    let key = session_key(store, host, session)?;
    let channel = Agents::channel(store, &key);
    let uri = chat_uri(chat.as_deref(), channel.as_ref())?;
    match held_chat(store, &key, &uri) {
        Some(panel) => Captured::Chat(panel.node()),
        None => Captured::Unopened { host: key.host, uri, channel },
    }
}
```

A few map lookups, then `panel.node()` (`ahp-chat/src/chat.rs:524`):

```rust
pub fn node(&self) -> ChatNode {
    ChatNode {
        uri: self.chat.clone(),
        title: self.title.clone(),
        link: self.state.word(),
        revision: self.revision,
        conversation: std::sync::Arc::new(self.conversation.clone()),
        stack: self.stack.clone(),
    }
}
```

`Conversation` is rpds maps and vectors, so its clone is reference counts.
This is the whole UI-thread cost of a read: no turn is looked at. The rule for
every `capture` arm is the same: clone persistent values, walk nothing.

Back on the worker the `Snapshot` becomes the reply (`plugin.rs:679`):

```rust
fn reply(self) -> Reply {
    let value = match &self {
        Snapshot::Session(captured) => captured.value(),
        Snapshot::Workbench(captured) => captured.value(),
    };
    Reply::Reference { value, attachment: Some(Arc::new(self)) }
}
```

`value` is what the script reads; the `attachment` is the capture itself, kept so
`next()` can compare against it later.

What the script reads is `ChatNode`'s `Node` impl (`chat.rs:113`):

```rust
fn get(&self, key: &str) -> Option<hisnapshot::Value> {
    use hisnapshot::Value;
    match key {
        "uri" => Some(Value::json(self.uri.as_str())),
        "title" => Some(Value::json(self.title.as_str())),
        "link" => Some(Value::json(self.link)),
        "live" => self.conversation.live().map(|turn| Value::json(turn.as_str())),
        "older" => Some(Value::json(self.conversation.older().is_some())),
        "ask" => self.stack.ask_node().map(Value::node),
        "turns" => Some(Value::node(self.conversation.turns_node())),
        "queue" => Some(Value::node(self.stack.queue_node())),
        _ => None,
    }
}
```

and below it the turns (`ahp-chat/src/chat/model.rs:396`):

```rust
pub struct TurnsNode(Arc<Conversation>);

impl Node for TurnsNode {
    fn len(&self) -> Option<usize> {
        Some(self.0.said.len())
    }

    fn at(&self, index: usize) -> Option<Value> {
        let turn = self.0.turn_at(index)?;
        Some(Value::node(TurnNode {
            conversation: Arc::clone(&self.0),
            id: turn.id.clone(),
        }))
    }
}
```

A `TurnNode` is the conversation plus an id; `get("prompt")` answers
`Value::text(StringText::new(self.clone(), TurnNode::prompt))`. `StringText`
is an owner and a `fn(&Owner) -> &str`: the text model borrows the string that
already lives inside the conversation. Nothing is copied until the script
calls `getValue()` or `getLineContent(n)`.

The workbench side follows the same rule with a blunter capture
(`workbench-shell/src/api.rs:45`): the snapshot is `store.clone()`, one
reference count on the store's root. `Root`, `WindowList`, `WindowRecord` and
`DocumentList` each hold that clone and read the `Windows` component or an
`OpenDocuments` row when asked.

## 7. An operation, end to end

`chat.enter()` and `chat.send(text)` both go through the door as
`("session.do", {op, host, session, ...})`. `Client::perform_on_ui` posts an `OnUi`
like `read` does, but not quiet, and with a `done` callback that completes the
oneshot. On the UI thread it is `hiahp::api::perform` (`api.rs:767`):

```rust
Addressed::Ask { host, session, ask } => match session_key(store, &host, &session) {
    Ok(session) => {
        let parked = PendingOperation {
            session,
            ask,
            done: OneShot::new(done),
        };
        match poll_operation(store, ui, &parked, fx) {
            Progress::Wait => park(store, parked),
            Progress::Continue(ask) => park(store, PendingOperation { ask, ..parked }),
            Progress::Done(result) => answer(&parked, result),
            Progress::Delegated => {}
        }
    }
    Err(error) => done(Err(error)),
},
```

An operation may not be doable yet: the session may not be entered, the chat
not subscribed. So an operation is a small state machine. `poll_operation`
(`api.rs:876`) looks at it once and says what it still waits for:

```rust
Request::Chat(chat, ask) => match Agents::channel(store, &parked.session) {
    Some(channel) => match chat.clone().or(channel.default_chat) {
        Some(chat) => poll_chat_request(store, ui, &parked.session, chat, ask, fx),
        None => Progress::Done(Err("the session has no default chat".to_owned())),
    },
    None => entering(store, &parked.session, fx),
},
```

No channel: `entering` starts the headless entry
(`higent::open_session::enter`) and answers `Progress::Wait`. With a channel,
`poll_chat_request` (`api.rs:1104`) switches on the chat's link:

```rust
match link {
    Some(Link::Ready) => run_chat_request(store, ui, chats, chat, ask, fx),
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
```

`Progress::Wait` parks the operation in the `PendingOperations` store component. What wakes
it is a batch lane registered at `hiahp/src/lib.rs:556`. The engine runs lanes
after every batch (`himark/src/himark.rs:498`), and this one re-runs `poll_operation`
on each parked operation (`api.rs:1239`):

```rust
for (ticket, parked) in held.operations.iter() {
    match poll_operation(store, ui, parked, fx) {
        Progress::Wait => {}
        Progress::Continue(ask) => store.update::<PendingOperations>(|held| {
            held.operations.insert_mut(*ticket, PendingOperation { ask, ..parked.clone() });
        }),
        Progress::Done(result) => {
            store.update::<PendingOperations>(|held| {
                held.operations.remove_mut(ticket);
            });
            answer(parked, result);
        }
        Progress::Delegated => store.update::<PendingOperations>(|held| {
            held.operations.remove_mut(ticket);
        }),
    }
}
```

No callbacks threaded through the subscription code, no timers. State moved,
a batch ran, the lane looked again. With nothing parked it is one map read.

When the link is `Ready`, a send runs a chat panel command (`run_chat_request`,
`api.rs:1130`):

```rust
ChatRequest::Send(text) => {
    let before =
        Chats::chat_ref(store, chats, &chat).and_then(|panel| panel.sent().cloned());
    run(store, ui, chats, &chat, ChatPanelCommand::SendText(text.clone()), fx);
    match sent_turn(store, chats, &chat, before.as_ref()) {
        Progress::Wait => Progress::Continue(Request::AwaitSent { chats, chat, before }),
```

`ChatPanelCommand::SendText` lands in `ChatPanel::send_text`
(`ahp-chat/src/chat.rs:1333`), the panel's one send function. This is where
"the API is the client" is literal:

```rust
self.minted += 1;
let turn = ahp_wire::client::TurnId::new(format!("himark-{}-{}", /* millis */, self.minted));
self.sent = Some(turn.clone());
let action = StateAction::ChatTurnStarted(model::Conversation::opening(
    &turn, &text, attachments, model,
));
let (next, change) = self.conversation.fold(&action);
self.conversation = next;
// ...roll the view ops...
fx.push(
    AnyEffect::new(DispatchChatActionEffect {
        client: client.session.clone(),
        channel: chat.as_channel(),
        action,
    })
```

The client mints the turn id, folds its own `chat/turnStarted` into the model,
then dispatches that same action on the wire. A script's message is on screen
and in the model before the host hears of it. There is no second path that
could diverge from what the UI holds.

`sent_turn` (`api.rs:1211`) reads the id back: when `panel.sent()` differs from
`before` it answers `Progress::Done(Ok({"turn": id}))`. If an agent was running,
`send_text` took its steering branch (stop the turn, send when it ends) and
`sent` answers `Wait` until the lane sees the new id. `done` fires when the
client has taken the operation, not when the agent finishes. Finishing is a
state change, and scripts observe state.

## 8. Waiting: `next()`

`chat.ask` in the prelude (`prelude.js:228`):

```js
async ask(text) {
  const id = await me.send(text);
  let now = await me.read();
  while (now.live === id) now = await me.next();
  return turn(at, id).read();
},
```

`next()` calls `("wait", {side, target}, seen)`. `seen` is the snapshot object
the handle last answered; the prelude maps it to its held id, the engine maps
the id to the attachment, and the attachment is that capture's `Snapshot`. `Client::wait_for_change`
(`plugin.rs:452`):

```rust
let mut seen = seen.and_then(|attachment| attachment.downcast::<Snapshot>().ok());
let mut changes = self.changes.clone();
loop {
    changes.borrow_and_update();
    let now = self.capture(&wait.side, &wait.target).await?;
    match &seen {
        Some(seen) if !seen.same(&now) => return Ok(now.reply()),
        Some(_) => {}
        // A handle that answered nothing yet waits for the
        // first change from now.
        None => seen = Some(Arc::new(now)),
    }
    changes.changed().await.map_err(|_| GONE.to_owned())?;
}
```

Two questions: when does it wake, and how does it know something changed.

**Waking.** `changes` is a `watch::Receiver<u64>`. The sender is bumped by a
batch lane the plugin registers (`plugin.rs:1082`):

```rust
app.register_batch_lane(Arc::new(move |_store, _ui, all_quiet, _fx| {
    if !all_quiet {
        changed.send_modify(|count| *count += 1);
    }
}));
```

`all_quiet` is the engine's own fact (`himark.rs:461`): every command in the
batch called `fx.quiet()`. A waiter therefore wakes once per batch that
changed something, captures again (one quiet command), and compares.

**Comparing.** `Snapshot::same` never reads content. It compares revisions the
folds leave behind. For a chat (`chat.rs:90`):

```rust
pub fn same(&self, other: &ChatNode) -> bool {
    let evidence = |node: &ChatNode| {
        (
            node.revision,
            node.conversation.revision(),
            node.stack.revision(),
        )
    };
    self.uri == other.uri && evidence(self) == evidence(other)
}
```

Those revisions are what this work added to the model's write path. They come
from a process-wide counter (`model.rs:139`):

```rust
pub(crate) fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
```

and every write of a turn takes one (`model.rs:703`):

```rust
fn with_turn(&self, mut turn: Turn) -> Self {
    let mut next = self.clone();
    next.revision = next_revision();
    turn.revision = next.revision;
    if !next.turns.contains_key(&turn.id) {
        next.said.push_back_mut(turn.id.clone());
    }
    next.turns.insert_mut(turn.id.clone(), turn);
    next
}
```

A stamp is globally unique, so equal revisions mean the same fold produced
both values, whichever panel or conversation holds them. That is why a single
turn can be watched on its own: `TurnNode::same` compares the turn's stamp, and
a delta into a different turn does not wake it.

The same pattern elsewhere: `Hosts`, `Host` (`revision`,
`sessions_revision`), `SessionChannel`, `ChangeSets`, `ChatPanel`,
`WidgetStack` carry revisions; `Comments` its generation; documents
`OpenDocuments::read_revision`. All compared in `hiahp::api::Snapshot::same`
(`api.rs:274`).

The workbench has no such counters, and keeping them would put work in every
window command on the UI thread. Instead (`workbench-shell/src/api.rs`):

```rust
pub fn same(&self, other: &Snapshot) -> bool {
    self.focused == other.focused
        && OpenDocuments::read_revision(&self.store) == OpenDocuments::read_revision(&other.store)
        && self.windows() == other.windows()
}

fn windows(&self) -> &[workbench::summary::Summary] {
    self.windows.get_or_init(|| Windows::summaries(&self.store))
}
```

`Summary` (`workbench/src/summary.rs:22`) is what a reader can tell of one
window: size, workspaces, focus, drawer, dock, chat, pane tree. It is computed
lazily from the snapshot's own store clone, on the worker, once per capture.
The walk is bounded by what is on screen and costs the UI thread nothing.

## 9. Documents

`himark.docs.model(path)` answers a `DocumentModel` (`prelude.js:274`): a
`TextModel` plus `uri`, `getVersionId()`, `applyEdits()`. On the Rust side
`doc_model` (`plugin.rs:570`) captures the open document's rope and revision
in one quiet read, or fetches the stored text from the host when it is not
open:

```rust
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
```

The rope is persistent, so the script holds the text as it was at the read
while the user keeps typing. `RopeText` (`plugin.rs:742`) implements
`TextModel` over it through the rope's `TextView`.

`applyEdits` converts Monaco ranges to offsets in JS and calls
`("docs.edit", {edits}, document)`. The attachment is the `DocumentHandle`. `doc_edit`
turns the edits into one `Operation` on the worker (`edits_to_operation`, `plugin.rs:843`:
`Retain`/`Delete`/`Insert` over byte offsets), then posts it to the UI thread,
where `apply_edit` (`plugin.rs:915`) guards it:

```rust
if document.revision() != open.revision {
    return Err("the document changed while the script wrote it".to_owned());
}
```

and applies it through the document's normal edit door (`document.edit`, then
reparse and change sinks). A script's edit goes where a typed one goes, and it
is refused if the document moved since the script read it. The script reads
again and retries.

## 10. The end: the record under the fence

While the script runs, each `himark.log` calls `__log`, which pushes onto the
engine's ring (last `MAX_LOG_LINES = 256` lines) and calls `world.said`. The
handler posts (`plugin.rs:1035`):

```rust
poster.post(AppCommand::Verb(Verb::once(ScriptLogged {
    name: name.clone(),
    serial,
    line: truncate(line, MAX_LINE_BYTES),
})))
```

`ScriptLogged::perform` appends to the record through `ScriptRuns::update`.
`ScriptRecord::push_line` (`plugin.rs:81`) keeps the persistent log under
`2 × MAX_LOG_LINES` lines, so a script that logs forever costs a bounded store
value.

When `run_script` returns, the outcome becomes a `RunResult` on the worker
(`plugin.rs:270`): lines cut at `MAX_LINE_BYTES` (4 KB), the result pretty-printed
and cut at `MAX_RESULT_BYTES` (64 KB). The effect's mapped command then runs on the
UI thread (`plugin.rs:302`):

```rust
ScriptRuns::update(store, &self.name, self.serial, |record| {
    record.running = false;
    // The lines still on their way when the run ended: at
    // most the tail the outcome kept.
    let missing = landing.logged.saturating_sub(record.logged).min(landing.log.len());
    for line in &landing.log[landing.log.len() - missing..] {
        record.push_line(Arc::clone(line));
    }
    record.logged = landing.logged;
    record.result = landing.result;
    record.error = landing.error;
});
```

After this the record is final: `update` refuses anything once
`!record.running`.

The view under the fence, `ScriptRecordView` (`fence.rs`), subscribes to
nothing. It keeps a `Stamp { serial, running, logged, answered, error }` of
what it shows. On each paint, `RefreshOnPaint` compares that to the store's
record and, if stale, answers a command:

```rust
match (event, self.stale) {
    (Event::Paint { .. }, true) => {
        result.merge(EventResult::command(RecordCommand::Refresh))
    }
    _ => result,
}
```

`Refresh` re-reads the record into `self.shown`; the inlay's height changes and
the editor lays out again. The header reads `ScriptRuns` the same way to show
`RUN` or `STOP`. This is the end of the path: store component → paint → view.

## 11. Where the change starts and where it stops

New, all of it on the path above:

- `hisnapshot/` — the traits.
- `hiscript/src/{run.rs, prelude.js, plugin.rs, fence.rs}`, `himark.d.ts`,
  `examples/`.
- `hiahp/src/api.rs`, `workbench-shell/src/{api.rs, place_codecs.rs}`,
  `workbench/src/summary.rs`.
- `nodes.rs` in `ahp-chat`, `changesview`, `comments`; `documents/src/read.rs`.

Changes to code that existed, and why each was needed:

| where | what | why |
|---|---|---|
| `ahp-chat` `model.rs`, `chat.rs`, `stack.rs` | `revision` fields and `next_revision()` in the folds; `Node` impls; `ChatPanelCommand::SendText` | `same()` without a walk; reads in place; a send through the panel's own function |
| `ahp-session` `state.rs`, `channel.rs`, `agents.rs`, `folders.rs`, `drawer.rs` | revisions on `Hosts`/`Host`/`SessionChannel`; `Host.sessions` became `listed` + keyed `summaries` | session lookup by uri without a scan; change evidence |
| `changesview`, `comments`, `documents` | revision/generation counters, `read_revision` | change evidence |
| `workbench` `window.rs` | `Windows::{count, nth, summaries}` | indexed reads of windows |
| `hiahp` `lib.rs`, `open_session.rs` | lane registration; `enter` takes a completion callback | parked operations |
| `himarkdown` `fence_embed.rs` | skip `himark:` fences | they are scripts, not file embeds |
| `editor/assets/theme*.json` | a `script` section | `ScriptChrome` metrics |

Not touched: the wire protocol, the agent host, imba, the editor core, the
batch loop. The engine's existing hooks (`register_batch_lane`, `fx.quiet()`,
`AppRequests`, `Poster`, `AppCommand::AtOrigin`) were enough.

## 12. Invariants worth keeping

- **UI-thread work per script call is O(1).** `capture` clones persistent
  values; `perform` and `poll_operation` read a few map entries. Anything linear
  happens on the worker, and only because the script asked (`.map`,
  `getValue()`).
- **A read is quiet.** If a read ever stops calling `fx.quiet()`, every
  `next()` wakes itself forever.
- **`same` may say "different" wrongly, never "same" wrongly.** Two known
  spurious wakes: the host's echo of our own `turnStarted`, and any session
  batch re-putting the channel.
- **Every write to a run record goes through `ScriptRuns::update`**, which
  checks serial and `running`.
- **Scripts act through client commands.** A new operation is a new arm in
  `Operation` that reaches an existing command, never a wire call.

## 13. Known gaps

- The Run button sits beside the name, not at the right edge. Right-aligning
  needs the editor to give Above/Under inlays the line's width, an editor-core
  change.
- A hairline shows under a fence that never ran.
- The palette offers "Run <name>" only while the header has focus.
- `workbench.open` reaches panes only; docks answer `false`.
- Dispose, rename and archive of sessions are not operations: the client has
  no command for them.
- Laziness is pinned by read counters in the engine tests and in `ahp-chat`,
  not by one end-to-end test.
