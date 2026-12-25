# Scripting API

Design, 2026-12-12, built the same day. The engine, the sandbox and
how a run works are in docs/scripting.md.

## Goals

A script is a small program an agent or a user writes, and a client
runs. It sees what the client sees and does what the client does.

- **The client's state is readable.** Hosts, the sessions list, and
  every structure the client holds of a session (chats, turns, parts,
  tool calls, permission asks, changes, comments) is read in place,
  lazily, as records, arrays and text models.
- **The client's operations are callable.** Everything the client can
  do over AHP (create a session, send a turn, answer a permission
  ask, stop, change folders and config) a script can do, through the
  same code.
- **The workbench is exposed.** A script can read the windows, panes
  and open documents, and run any command the user can run.
- **Agents author, clients run.** An agent writes a script as part of
  its answer. It never runs one.
- **Normalized, minimal, powerful.** One shape for every object, one
  name per concept, and no operation the client does not have.

Non-goals:

- AHP itself. A script never sees a request, an action or a channel
  (see "The API is the client").
- UI authoring, for now. Scripts drive the workbench; they do not yet
  paint panels or add widgets (see Later).
- A scripting tool for agents. There is no request, action or command
  line that lets an agent start a run.
- Automatic hooks. A script runs only when someone asks for it by
  name.

## Scripts are data

**An agent returns a script the way it returns any text. A client
runs it later, when its user asks.**

An agent is a process on one host. It does not know which clients
exist or which other hosts a client is connected to, and a client may
not be there at all. The client is the only place that sees
everything: all its hosts, all their sessions, and its own workbench.
So the script runs there, and the agent's part ends at writing it.

| | Who | How |
| --- | --- | --- |
| Authors a script | An agent, or a user | As a fenced block in a chat answer or a markdown document, or as a `.himark.js` file in the session. |
| Carries it | The host | As what it already is: response text, or a file. The host does not know it is a script. |
| Runs it | A client, on its user's request | `script.run` on the fence or the file. |
| Sees the result | The user | In the run record, shown at the script. |

Consequences, all accepted:

- **No immediate result for the agent.** The agent cannot call a
  script and read what it returned. A script is for acting with and
  for the user, not a tool in the agent's loop.
- **A script answers through the API.** When a script should tell the
  agent something, it sends a message to the chat like any other
  send. Nothing special carries results back, and that is all the
  interactivity needs.
- **Hosts stay ignorant of each other.** Only a client connects
  hosts. Nothing in this design makes one host dial, list or trust
  another.
- **The host learns nothing new.** No new request, channel or action
  on the wire. Everything below is client work.
- **The consent rule holds.** A run starts from a user's command on a
  script they can read. No road from a host starts one, and none may
  be added: the actions a host can send a client
  (`higent.apply-channel-actions`) never reach `script.run`.

### How a script is written

Markdown already has one extension here: a second word in a fence's
info string addresses a file (docs/ahp/artifacts.md). A script uses
the same slot with the `himark:` scheme and a name:


```js himark:walkthrough
export default async (himark) => {
  ...
};
```


- A foreign renderer shows a JavaScript block. himark shows the same
  block and offers `script.run` on it.
- The name identifies the script: it is the lane a run supersedes
  (`RunningScripts`) and the title of its run record.
- It works wherever markdown is shown with enrichment: a chat answer,
  a plan, a walkthrough. Chat cells already run the enrichers
  (`ahp-chat/src/open.rs:32`).
- A `.himark.js` file is the same thing without the markdown around
  it: the whole file is the script and its path is the name. It gets
  the same header and run record as a fence, and `script.run` on it
  starts the run the header's button starts. A `.js` file without
  `.himark` is not a script. A fence that embeds a file by path
  (` ```js scripts/walkthrough.himark.js `) is that file.

A script carries no record of where it was written. It reads its
surroundings when it runs: the window it was run in, that window's
session and chat, all through the API.

### What the user sees

- A header above the fence shows the script's name and a Run button,
  which reads Stop while the script runs. The palette offers "Run
  <name>" while the header has focus.
- A run in progress, its log, its returned value and its error show
  directly under the fence, from `ScriptRuns`.
- Running a script again supersedes the previous run of that name.

## The API is the client

**A script reads the client's state and calls the client's
operations. It never speaks AHP.**

Exposing the protocol to scripts fails either way it is done:

- **On the client's connection**, a script's action reaches the host
  without the client's own handling. The client's sends are
  write-ahead: it folds a change into its state and then dispatches
  it, as one operation (`ChatPanel::send_text`). A raw dispatch skips
  the fold, and the UI diverges from the host. A raw `unsubscribe` or
  `fetchTurns` changes what the client's panels receive.
- **On a connection of its own**, a script is consistent with the
  host and useless to the user. It holds a second copy of the state
  that the client's model never sees, so what the script reads is not
  what is on screen, and what it does shows up only as a foreign
  client's actions, where the client folds them at all.

So the API has one source of truth, the client's state, and one way
to change the world, the client's operations:

- **Reads are the client's state.** A script gets a snapshot of the
  same values the UI paints from. What a script reads is what the
  user sees.
- **Writes are the client's operations.** `chat.send(text)` is the
  operation behind the composer: the write-ahead fold, the queueing
  when a turn is live, the failure handling, and the dispatch on the
  client's connection. The script acts on behalf of the client.
- **The surface is chosen, not derived.** An operation exists in the
  API when it exists in the client. A field exists when the client's
  state holds it. To give scripts more, the client grows first, and
  the UI gets it too.

## Where it lives

| Part | Code |
| --- | --- |
| Session side: targets, snapshots, operations | `hiahp::api` (`Target`, `capture`, `Operation`, `perform`) |
| Chat, turn and ask nodes; `SendText`, `LoadOlder`, `MarkRead` | `ahp-chat` (`ChatPanel::node`, `ChatPanel::turn_node`, `ChatPanelCommand`) |
| Workbench side: snapshot, `commands`, `run`, `open` | `workbench_shell::api` |
| Places as JSON | `workbench_shell::place_codecs` (`PlaceCodecs`, one codec per kind) |
| Values read in place | `hisnapshot` (`Node`, `TextModel`, `Value`); each owner of state implements them |
| The `himark` object | `hiscript/src/prelude.js`, typed in `hiscript/himark.d.ts` |
| The engine: the native call and the accessors | `hiscript/src/run.rs` (`ScriptCallbacks::call`, `Reply`) |
| StartScript, stop, the run record, documents | `hiscript/src/plugin.rs` (`StartScript`, `Stop`, `ScriptRuns`) |
| The fence header, Run button and record | `hiscript/src/fence.rs` |

How a run works is in docs/scripting.md.

## Design principles

1. **One source of truth.** A script reads the store the UI paints
   from. There is no second copy of any state.
2. **One way to act.** A script calls the operation the UI calls.
   There is no second road to the wire.
3. **One object shape.** A host, a session, a chat and the workbench
   are all a handle with `read()` for a snapshot and `next()` to wait
   for a change.
4. **Snapshots are read in place.** The client's state is immutable
   Rust data. A snapshot is that data, captured in O(1), and the
   script reads it directly: a field, an item or a line at a time.
   Nothing is copied to the script that it did not touch.
5. **Names come from the code.** A snapshot uses the client model's
   names (`turns`, `parts`, `life`, `ask`, `queue`). Where the client
   holds an AHP type as is (`SessionSummary`, `ChatSummary`,
   `AgentInfo`, the session config), it passes through unchanged.
6. **Operations in Rust, compositions in JavaScript.** "Send and wait
   for the answer" is a few lines over `send` and `next`. Such
   helpers ship as a JS prelude the script author can read.
7. **No ambient authority.** The capability object is the whole
   reachable world: no filesystem, network or process of its own.

## Data model

```ts
interface Himark {
  hosts(): Promise<readonly Host[]>;
  host(idOrName: string): HostHandle;        // an unknown host rejects at its first use
  here(): Promise<SessionHandle>;            // the session of the window the script was run in
  workbench: Workbench | null;               // null in a client without windows
  docs: Docs | null;                         // model, write, show
  log(...values: unknown[]): void;
}

interface Handle<T> {
  read(): Promise<T>;        // the current snapshot
  next(): Promise<T>;        // resolves with a new snapshot when it differs from the last one read
}

interface Host {
  id: string;                // the host's persisted hostId
  name: string;              // the word it was registered under; may be a URL
  status: "idle" | "connecting" | "connected" | "reconnecting" | "failed";
  error?: string;
  machine?: string; os?: string; home?: string;
  agents: AgentInfo[];       // providers and their models, AHP's type
}

interface Session {
  uri: string;
  summary?: SessionSummary;  // title, status, activity, project, changes, timestamps: AHP's type
  entered: boolean;          // false: only `summary` is known
  provider?: string;
  chats?: ChatSummary[];     // AHP's type
  defaultChat?: string;
  workingDirectories?: string[];
  config?: { schema: object; values: object };   // model, thinkingLevel, permissionMode, ...
}

interface Chat {
  uri: string;
  title: string;
  link: "idle" | "subscribing" | "ready" | "failed";
  turns: Turn[];             // the turns themselves, oldest first; each read when touched
  live?: string;             // the turn in progress
  older: boolean;            // earlier turns exist on the host and are not loaded
  ask?: PermissionAsk;       // the tool call waiting for the user
  queue: PendingMessage[];   // messages waiting for the live turn to end, AHP's type
}

interface Turn {
  id: string;
  prompt: string;
  parts: Part[];
  life: "live" | "complete" | "cancelled" | { failed: string };
  usage?: string;
}

type Part =
  | { kind: "said"; voice: "agent" | "reasoning" | "notice" | "error"; text: string }
  | { kind: "tool"; id: string; display: string; invocation: string; input?: string;
      status: "streaming" | "waiting" | "running" | "denied" | { done: { ok: boolean; said: string; output?: string } } }
  | { kind: "edit"; before?: string; after?: string; counts: { additions: number; deletions: number } };

interface PermissionAsk {
  turn: string; tool: string; title: string; invocation: string; input?: string;
  options: ConfirmationOption[];   // AHP's type
}
```

Each type is a projection of one client type:

| JSON | Client type |
| --- | --- |
| `Host` | `ahp_session::session::state::Host` |
| `Session` | the host's `SessionSummary` row and, when entered, `SessionChannel` |
| `Chat` | `ChatPanel`, with `Conversation` and `WidgetStack` |
| `Turn`, `Part` | `chat::model::Turn`, `Part`, `ToolCall`, `ToolStatus`, `Life` |
| `PermissionAsk` | `stack::PermissionAsk` |

The types above are what a script sees. Three of them are not plain
JavaScript values (see "Reading and waiting"):

- **A record** reads a field from the Rust value when the field is
  read. It is read-only, and `Object.keys`, spread and
  `JSON.stringify` work on it.
- **A list** (`turns`, `parts`, `sessions`, `entries`, `documents`)
  is an array to every reader: `Array.isArray`, `length`, indexes,
  `for…of`, and the read-only `Array.prototype` methods. An item is
  read when it is touched: `turns.at(-1)` on a chat of any length
  reads one turn. `map`, `filter` and `JSON.stringify` read every
  item, because the script asked for every item.
- **A text** (`prompt`, a part's `text`, tool `input` and `output`,
  a comment's `text`) is a `TextModel`, below.

`himark.d.ts` marks which fields are which.

### Texts

A text is read through the read half of Monaco's `ITextModel`, so a
script reads a line or a range of a large text without copying the
rest.

```ts
interface TextModel {
  getLineCount(): number;
  getValueLength(): number;
  getLineContent(lineNumber: number): string;
  getLineLength(lineNumber: number): number;
  getLineMaxColumn(lineNumber: number): number;
  getValueInRange(range: Range): string;
  getOffsetAt(position: Position): number;
  getPositionAt(offset: number): Position;
  getFullModelRange(): Range;
  findMatches(searchString: string, options?: { from?: Position; limit?: number }): { range: Range }[];
  getValue(): string;        // the whole text: the one read that costs its length
}

interface DocumentModel extends TextModel {
  uri: string;
  getVersionId(): number;
  applyEdits(edits: { range: Range; text: string | null }[]): Promise<void>;
}

interface Docs {
  model(path: string): Promise<DocumentModel | null>;   // null: no such document
  write(path: string, text: string): Promise<void>;     // create, or replace whole
  show(path: string): Promise<void>;
}
```

- **Positions are Monaco's.** `lineNumber` and `column` count from 1;
  columns and offsets count UTF-16 code units, as a script's strings
  do. The client's own columns are bytes; the conversion is at this
  boundary.
- **`String(text)`, a template literal and `JSON.stringify` read the
  whole text.** `typeof text` is `"object"`: compare with
  `text.getValue() === "…"`.
- **A document is its rope.** `docs.model(path)` captures an open
  document's rope in O(1); every method above is O(log n) to reach
  its place. An unopened document is fetched from its host once.
- **`applyEdits` applies to the version the model was read at.** On an
  open document the edits are one undoable edit through
  `Document::edit`. If the document changed since the model was
  read, the edit rejects: read a new model and try again. Only the
  edited ranges travel, so changing a line of a large file sends a
  line.
- **Not Monaco's:** events, decorations, tokens, markers, regex
  search, and the editor half (selections, reveal). `findMatches`
  takes a plain string and a limit.

What the client does not hold today, and a script therefore cannot
read: message attachments, numeric usage, input requests, structured
tool results, subagent transcripts, and a session's lifecycle and
server tools. Each is a decision about the client's model (see Open
questions), not about this API.

## Operations

```ts
interface HostHandle extends Handle<Host> {
  sessions(): Promise<SessionSummary[]>;
  session(uri: string): SessionHandle;
  createSession(options?: { provider?: string; folders?: string[] }): Promise<SessionHandle>;
}

interface SessionHandle extends Handle<Session> {
  enter(): Promise<void>;                 // subscribe, without showing it
  chat(uri?: string): ChatHandle;         // default chat when omitted
  newChat(): Promise<ChatHandle>;
  addFolder(path: string): Promise<void>;
  removeFolder(path: string): Promise<void>;
  setConfig(key: string, value: unknown): Promise<void>;   // "permissionMode", "model", "thinkingLevel"
  markRead(): Promise<void>;
  changes(): Promise<ChangeSet[]>;
  comments(): Promise<Comment[]>;
}

interface ChatHandle extends Handle<Chat> {
  enter(): Promise<void>;                 // subscribe, without showing it
  turn(id: string): Handle<Turn>;         // one turn, to read or to wait on
  loadOlder(): Promise<void>;
  send(text: string): Promise<string>;    // the new turn's id
  stop(): Promise<void>;
  answer(optionId: string): Promise<void>; // the pending PermissionAsk
}
```

| Operation | The client's road |
| --- | --- |
| `host.read`, `host.sessions` | `Hosts` in the store |
| `host.createSession` | `open_session::create`, the road of `CreateHeadless` |
| `session.enter` | `open_session::enter`, the road of `EnterHeadless` |
| `session.newChat` | `Chats::ensure_chat` and the chat's boot |
| `session.addFolder`, `removeFolder` | `SessionWorkingDirectorySet` / `Removed` dispatch |
| `session.setConfig` | fold through `apply_channel_actions`, then `SessionConfigChanged` dispatch |
| `session.markRead` | `ChatPanelCommand::MarkRead` |
| `chat.enter` | `Chats::ensure_chat` and the chat's boot |
| `chat.send` | `ChatPanelCommand::SendText`: the composer's write-ahead fold, steering when a turn is live |
| `chat.stop` | `ChatPanelCommand` stop, `CancelTurnEffect` |
| `chat.answer` | `ChatPanelCommand` answer, `ChatToolCallConfirmed` |
| `chat.loadOlder` | `ChatPanelCommand::LoadOlder` |
| `session.changes`, `comments` | `ChangeSets`, `Comments` collections |
| dispose, rename, archive a session | none: **not in the client, so not in the API** |

An operation on a session that is not entered, or a chat that is not
subscribed, brings the client there first and then runs.

Rules:

- **An operation resolves when the client has taken it**, not when
  the agent is done. `send` resolves with the turn id once the turn
  is in the chat; the script then waits with `next()`.
- **An operation fails the way the UI's does.** A refused send
  rejects with the text the chat would show.
- **Effects are immediate.** That includes `applyEdits`,
  `docs.write` and `docs.show`. A failed run does not unsend a turn
  or undo an edit.
- **A script's send is the user's send.** The host and other clients
  cannot tell it from typing. The run record says what was sent.

### Prelude

| Helper | What it does |
| --- | --- |
| `chat.ask(text)` | `send`, then `next()` until the turn's `life` is not `"live"`. Returns the `Turn`. |
| `text(turn)` | Joins the agent's `said` parts, reading those texts whole. |

A chat's transcript needs no helper: it is `(await chat.read()).turns`.

`himark.agent` and `himark.vcs` are gone. `agent.ask(prompt)` is
`(await (await himark.here()).newChat()).ask(prompt)`, and
`vcs.changes()` is `(await himark.here()).changes()`.

## Views

`himark.ui` builds views and shows one under the script's fence;
`effect()` is the only place a callback may write from. The design and
what is built are in docs/scripting-ui.md, the types in
`hiscript/himark.d.ts`.

## Reading and waiting

- **A read captures; the script walks.** The store is persistent, so
  `read()` clones the value it names on the UI thread in O(1) and
  hands it to the worker. The script then reads it there, through
  synchronous calls that never go back to the UI thread. Each costs
  at most O(log n) in the size of what is read from
  (`hisnapshot::Node`, `hisnapshot::TextModel`).
- **A snapshot does not move.** It is the state as it stood at the
  read. Indexes stay valid while a script iterates, whatever the
  client does meanwhile. A script that wants the present reads again.
- **A snapshot lives while the script holds it.** When the script
  drops its last reference, the capture is released.
- **`next()` compares revisions, not content.** A handle keeps the
  snapshot it last answered. `next()` waits on the worker: after each
  batch that changed the store it captures again and asks whether the
  two captures can differ, which is O(1) evidence kept by the model's
  folds. A change elsewhere in the app wakes the waiter and costs it
  that one comparison; a change in the handle's target answers it.
- **A run is bounded where a script is not.** A run may have 256
  calls in flight; the record keeps the last 256 log lines, 4 KiB of
  a line and 64 KiB of the result.
- **Reading does not load.** `read()` on a session that is not
  entered returns its summary with `entered: false`, and a chat that
  is not subscribed reads `link: "idle"` with no turns. A script calls
  `enter()` when it wants more, and the session then stays entered
  like any other the user opened.

## Workbench surface

The workbench is one handle to read and three verbs to act: list the
commands, run a command, open a place.

```ts
interface Workbench extends Handle<WorkbenchState> {
  commands(window?: number): Promise<Command[]>;        // what the palette offers at that window's focus
  run(command: string, window?: number): Promise<boolean>; // false when nothing took it
  open(place: Place, window?: number): Promise<boolean>;
}

interface WorkbenchState {
  focusedWindow?: number;         // the window a script was run in
  windows: Window[];
  documents: Document[];          // every open document, across windows
}
interface Window {
  id: number;
  size: [number, number];
  session: { host: string; uri: string };
  focus: "toolbar" | "content" | "dock" | "drawer" | "modal";
  focusedPane?: number;
  panes: PaneNode;                // the split tree
  chat?: Pane & { fronted: boolean; minimized: boolean };
  dock?: { owner: string };       // the command that opened it: "changes.view", "files.tree", ...
  drawer?: { side: "left" | "right" };
  modal?: { place: Place };
}
type PaneNode = Pane | { split: "row" | "column"; ratio: number; first: PaneNode; second: PaneNode };
interface Pane { id: number; title: string; subtitle?: string; place: Place; back: number; forward: number }
interface Document { id: number; location: string; revision: number; dirty: boolean }
interface Command { id: string; name: string }
type Place = { kind: string; [field: string]: unknown };
```

- **`commands` and `run` are the palette.** They go through the same
  focus walk as a key press (`palette_commands`,
  `perform_command_at`), so a script can run exactly what the user
  can, and nothing internal. Commands take no arguments, as today.
- **`open` is where arguments live.** A place is the one workbench
  value that carries data: which document, which session, which diff.
  `open` hands it to `Shell::navigate`, which already decides pane,
  dock or split.
- **Places get a JSON form.** Each place type registers a `kind` name
  and a codec, next to its navigator. The same codec writes
  `Pane.place` and reads the argument of `open`.
- **A window defaults to the one the script was run in.**

Place kinds in the first cut, with the Rust type each maps to:

| `kind` | Fields | Rust place |
| --- | --- | --- |
| `document` | `location`, `line?`, `column?` | `DocumentPlace` |
| `diff` | `old`, `new` | `DiffPlace` |
| `locations` | `locations[]` | `LocationsPlace` |
| `chat` | `session`, `chat?` | `ChatPlace` |
| `sessions` | | `SessionsPlace` |
| `changes`, `changes-canvas`, `history`, `comments`, `files`, `search` | `session` | `ChangesPlace`, `ChangesCanvasPlace`, `HistoryPlace`, `CommentsPlace`, `FilesPlace`, `SearchPlace` |
| `terminal` | `terminal?` | `TerminalPlace` |

`open` reaches panes today: `document`, `diff`, `locations`, `chat`
with a chat, `changes-canvas` with a folder, and `terminal`. The
session docks (`changes`, `history`, `comments`, `files`, `search`,
`sessions`) decode but the shell declines them and `open` answers
`false`; a script shows them with `run("changes.view")` and the like.

Not in the surface: synthetic mouse and key events, pixel geometry,
and window creation.

## Examples

Each is what an agent would put in an answer. Tested scripts are in
`frontend/hiscript/examples`.

"Here is where everything stands" — every session on every host:

```js himark:cluster-status
export default async (himark) => {
  const out = [];
  for (const h of await himark.hosts()) {
    if (h.status !== "connected") { out.push({ host: h.name, status: h.status, error: h.error }); continue; }
    const sessions = await himark.host(h.id).sessions();
    out.push({ host: h.name, sessions: sessions.map(s => ({ uri: s.resource, title: s.title, status: s.status })) });
  }
  return out;
};
```

"Run this to review my work" — lay the workbench out for a review:

```js himark:review
export default async (himark) => {
  const session = (await himark.here()).uri;
  await himark.workbench.open({ kind: "changes-canvas", session });
  await himark.workbench.open({ kind: "document", location: "docs/scripting-api.md" });
  await himark.workbench.run("comments.view");
};
```

"Run this to try it on the build machine" — start work on another
host, and tell the agent how it went:

```js himark:try-on-build-box
export default async (himark) => {
  const here = await himark.here();

  const remote = await himark.host("build-box").createSession({ provider: "claude", folders: ["/srv/repo"] });
  const turn = await remote.chat().ask("Run the test suite and summarize the failures.");

  await here.chat().send(`Result from build-box:\n\n${text(turn)}`);
};
```

The remote session appears in the drawer as it is created, and the
last `send` appears in the chat as if typed: both went through the
client.

## Later

**Generative UI.** The same scripting will drive generated
interfaces: an agent's answer carries a script, and the script's
surface grows from driving the workbench to presenting something of
its own. This design adds no UI verbs, but it fixes what that work
builds on: scripts as data in an answer, the `himark` object over
the client's state, and replies to the agent as ordinary sends.

**A client without windows.** A coordinating client that runs scripts
on its own is a later step, not part of this design. Two constraints
keep it possible:

- The API binds to the client's state and operations (`hiahp`,
  `ahp-session`, `ahp-chat`), not to the workbench crates.
- `workbench` and `docs` are nullable in the API from the start, and
  scripts that need them say so by failing on `null`.

It will need its own answer to consent, since no user is there to
press run.

## Open questions

- **Which model gaps to close.** Numeric usage, attachments, input
  requests, structured tool results and subagent transcripts are not
  in the client's state. Which of them should the client hold, for
  the UI's sake as much as for scripts?
- **Operations the UI does not have.** Dispose, rename and archive
  are missing from the client. Do they get client operations (and a
  place in the UI) now, or wait?
- **How an agent learns the API.** An agent can only author scripts
  if it knows the surface. Does the host put `himark.d.ts` in the
  session's instructions, or does the agent read it from a known file
  when it needs it?
- **What a user checks before running.** A script can answer
  permission asks and start sessions on any host the client knows.
  Reading the source is the only check. Should a run pause for
  confirmation on `chat.answer` and `host.createSession`?
- **Marking a script's sends.** A script's send is indistinguishable
  from typing. Should the turn carry a mark the transcript can show?
- **Files, search and terminals.** The client has resource reads and
  writes, search and terminals. They are left out of the first cut to
  keep it small; `docs` covers documents. Which comes next?
