// The object a himark script receives (docs/scripting-api.md).
//
// A script is a module whose default export takes it:
//
//     export default async (himark) => { ... };
//
// Written by hand next to src/prelude.js, which builds the object.
//
// What a script reads is the client's own state, in place. A snapshot
// is immutable and read-only; nothing of it is copied to the script
// until the script touches it:
//
// - A record reads a field when the field is read.
// - A list (`readonly T[]`) is an array to every reader: `length`,
//   indexes, `for…of`, `at`, `find`, `slice`, `map`. An item is read
//   when it is touched, so `turns.at(-1)` on a long chat reads one
//   turn. `map`, `filter` and `JSON.stringify` read every item.
// - A text is a `TextModel`: read by line and by range.
//   `getValue()`, `String(text)` and template literals read all of it.
//
// Types marked "AHP" pass through from the protocol unchanged.

/** Everything readable has this shape. */
interface Handle<T> {
  /** The current snapshot. */
  read(): Promise<T>;
  /** The first snapshot that differs from the last one this handle answered. */
  next(): Promise<T>;
}

interface Himark {
  hosts(): Promise<readonly Host[]>;
  /** By id, registered name or machine name. An unknown host rejects at its first use. */
  host(key: string): HostHandle;
  /** The session of the window the script was run in. */
  here(): Promise<SessionHandle>;
  /** Null in a client without windows. */
  workbench: Workbench | null;
  /** Null in a client without documents. */
  docs: Docs | null;
  /** Views the script builds and shows (docs/scripting-ui.md). Null in a client without windows. */
  ui: Ui | null;
  /** A line in the run record. Strings and texts as they are, other values as JSON. */
  log(...values: unknown[]): void;
}

/** The agent's words of a turn, joined. Reads those texts whole. */
declare function text(turn: Turn): string;

// Texts

/** Lines and columns count from 1; offsets and columns count UTF-16 code units. As in Monaco. */
interface Position {
  lineNumber: number;
  column: number;
}

interface Range {
  startLineNumber: number;
  startColumn: number;
  endLineNumber: number;
  endColumn: number;
}

/** The read half of Monaco's `ITextModel`. */
interface TextModel {
  getLineCount(): number;
  getValueLength(): number;
  /** Throws a RangeError when there is no such line. */
  getLineContent(lineNumber: number): string;
  getLineLength(lineNumber: number): number;
  getLineMaxColumn(lineNumber: number): number;
  getValueInRange(range: Range): string;
  getOffsetAt(position: Position): number;
  getPositionAt(offset: number): Position;
  getFullModelRange(): Range;
  /** Occurrences of a plain string: at most `limit` (1000), from `from` on. Scans the text. */
  findMatches(searchString: string, options?: { from?: Position; limit?: number }): { range: Range }[];
  /** The whole text. The one read that costs its length. */
  getValue(): string;
  toString(): string;
}

// Hosts and sessions

interface Host {
  id: string;
  /** The word the host was registered under; may be a URL. */
  name: string;
  status: "idle" | "connecting" | "connected" | "reconnecting" | "failed";
  error?: string;
  machine?: string;
  os?: string;
  home?: string;
  /** Providers and their models. AHP. */
  agents: readonly object[];
}

interface HostHandle extends Handle<Host> {
  /** The sessions list. AHP `SessionSummary` rows. */
  sessions(): Promise<readonly object[]>;
  session(uri: string): SessionHandle;
  createSession(options?: { provider?: string; folders?: string[] }): Promise<SessionHandle>;
}

interface Session {
  uri: string;
  /** Title, status, activity, project, changes, timestamps. AHP. */
  summary?: object;
  /** False: only `summary` is known. Call `enter()` for the rest. */
  entered: boolean;
  provider?: string;
  /** AHP `ChatSummary` rows. */
  chats?: readonly object[];
  defaultChat?: string;
  workingDirectories?: readonly string[];
  /** model, thinkingLevel, permissionMode, ... */
  config?: { schema: object; values: object };
}

interface SessionHandle extends Handle<Session> {
  host: string;
  uri: string;
  /** Subscribe to the session without showing it. */
  enter(): Promise<void>;
  /** The default chat when `uri` is omitted. */
  chat(uri?: string): ChatHandle;
  newChat(): Promise<ChatHandle>;
  addFolder(path: string): Promise<void>;
  removeFolder(path: string): Promise<void>;
  setConfig(key: string, value: unknown): Promise<void>;
  markRead(): Promise<void>;
  changes(): Promise<readonly ChangeSet[]>;
  comments(): Promise<readonly Comment[]>;
}

/** A working copy, or a commit when `revision` is set. */
interface ChangeSet {
  label: string;
  /** Absolute path on the host. */
  folder: string;
  revision?: string;
  status: "computing" | "ready" | { error: string };
  entries: readonly { status: "M" | "A"; path: string; additions?: number; deletions?: number }[];
}

interface Comment {
  id: string;
  /** Absolute path on the host. */
  location: string;
  range?: { start: { line: number; col: number }; end: { line: number; col: number } };
  turnId?: string;
  resolved: boolean;
  entries: readonly { id: string; text: TextModel; ours: boolean }[];
}

// Chats

interface Chat {
  uri: string;
  title: string;
  link: "idle" | "subscribing" | "ready" | "failed";
  /** The loaded turns, oldest first. */
  turns: readonly Turn[];
  /** The id of the turn in progress. */
  live?: string;
  /** Earlier turns exist on the host and are not loaded. */
  older: boolean;
  /** The tool call waiting for the user. */
  ask?: PermissionAsk;
  /** Messages waiting for the live turn to end. AHP. */
  queue: readonly object[];
}

interface ChatHandle extends Handle<Chat> {
  /** Subscribe to the chat without showing it. Until then it reads as `link: "idle"` with no turns. */
  enter(): Promise<void>;
  /** One turn, to read or to wait on. */
  turn(id: string): Handle<Turn> & { id: string };
  loadOlder(): Promise<void>;
  /** The composer's send. Resolves with the new turn's id once the turn is in the chat. */
  send(text: string | TextModel): Promise<string>;
  stop(): Promise<void>;
  /** Answers the pending `ask` with one of its options' ids. */
  answer(option: string): Promise<void>;
  /** `send`, then wait until the turn is no longer live. */
  ask(text: string | TextModel): Promise<Turn>;
}

interface Turn {
  id: string;
  prompt: TextModel;
  parts: readonly Part[];
  life: "live" | "complete" | "cancelled" | { failed: string };
  usage?: string;
}

type Part =
  | { kind: "said"; voice: "agent" | "reasoning" | "notice" | "error"; text: TextModel }
  | {
      kind: "tool";
      id: string;
      display: string;
      invocation: string;
      input?: TextModel;
      status:
        | "streaming"
        | "waiting"
        | "running"
        | "denied"
        | { done: { ok: boolean; said: TextModel; output?: TextModel } };
    }
  | { kind: "edit"; before?: string; after?: string; counts: { additions: number; deletions: number } };

interface PermissionAsk {
  turn: string;
  tool: string;
  title: string;
  invocation: TextModel;
  input?: TextModel;
  /** AHP `ConfirmationOption`s (`id`, `label`, `kind`); pass an option's id to `answer`. */
  options: readonly { id: string; label: string; kind: "approve" | "deny" | string }[];
}

// Workbench

interface Workbench extends Handle<WorkbenchState> {
  /** What the palette offers at that window's focus. */
  commands(window?: number): Promise<Command[]>;
  /** False when nothing took the command. */
  run(command: string, window?: number): Promise<boolean>;
  open(place: Place, window?: number): Promise<boolean>;
}

interface WorkbenchState {
  /** The window the script was run in. */
  focusedWindow?: number;
  windows: readonly Window[];
  /** Every open document, across windows. */
  documents: readonly Document[];
}

interface Window {
  id: number;
  size: [number, number];
  session: { host?: string; uri: string };
  focus: "toolbar" | "content" | "dock" | "drawer" | "modal";
  focusedPane?: number;
  panes: PaneNode;
  chat?: Pane & { fronted: boolean; minimized: boolean };
  dock?: { owner: string };
  drawer?: { side: "left" | "right" };
  modal?: {};
}

type PaneNode = Pane | { split: "row" | "column"; ratio: number; first: PaneNode; second: PaneNode };

interface Pane {
  id: number;
  title: string;
  subtitle?: string;
  place?: Place;
  back: number;
  forward: number;
}

interface Document {
  id: number;
  location?: string;
  revision: number;
  dirty: boolean;
}

interface Command {
  id: string;
  name: string;
}

/**
 * Kinds: document {location, line?, column?} (line and column from 1),
 * diff {old, new}, locations {locations}, chat {session?, chat?}, sessions,
 * changes | history | comments | files | search {session?},
 * changes-canvas {session?, folder?, commit?}, terminal {terminal?}.
 * A session is {host, uri}; omitted, it is the window's. A location is
 * a uri (file:///a/b) or a path relative to the session's first folder.
 * `open` reaches panes: document, diff, locations, chat with a chat,
 * changes-canvas with a folder, terminal. For the docks use `run`
 * ("changes.view", "files.tree", ...).
 */
type Place = { kind: string; [field: string]: unknown };

// Documents

/** A document as it stood when the model was read. */
interface DocumentModel extends TextModel {
  uri: string;
  /** The document's revision; 0 for a document that is not open. */
  getVersionId(): number;
  /**
   * Monaco's edits, in this model's ranges; they may not overlap.
   * Lands as one undoable edit on an open document. Rejects when the
   * document changed since the model was read: read a new model and
   * try again.
   */
  applyEdits(edits: { range: Range; text: string | null }[]): Promise<void>;
}

interface Docs {
  /** The document's model, or null when there is no such document. Relative paths resolve against the script's. */
  model(path: string): Promise<DocumentModel | null>;
  /** Creates a document, or replaces its whole text. */
  write(path: string, text: string | TextModel): Promise<void>;
  /** Opens the document in a pane. */
  show(path: string): Promise<void>;
}

// Views

/**
 * A view of the client: a value that never changes. A script builds
 * views, passes them to other views as children, and shows one.
 */
interface View {
  /** The name the view was built under: "text", "column", "editor", ... */
  readonly kind: string;
  /** A member of the view, or null: a value, a view, or a list of views. */
  get(key: string): unknown;
  /** A copy of the view with one member replaced. */
  with(key: string, value: unknown): View;
}

/**
 * Called on the worker for an event of a view, with the whole view
 * as it is shown now. Returns the view to show next, or nothing.
 * It may be called again for the same event when the shown view
 * changed meanwhile, so it changes nothing itself: writes and changes
 * of the script's own state go in `effect`.
 */
type Callback<E> = (event: E, shown: View) => View | void;

/**
 * Inside a callback: run `work` once the callback's result is
 * accepted. Effects of one callback run in order.
 */
declare function effect(work: () => void | Promise<void>): void;

type Space = "none" | "xs" | "s" | "m" | "l" | "xl";
type TextStyle = "reading" | "label" | "caption" | "caps" | "heading" | "title" | "code";

interface Ui {
  /** Any registered view by name; the functions below are shorthands. */
  view(kind: string, members?: Record<string, unknown>): View;
  text(text: string, style?: TextStyle): View;
  column(children: View[], options?: { gap?: Space }): View;
  row(children: View[], options?: { gap?: Space }): View;
  pad(child: View, space?: Space): View;
  button(label: string, onClick?: Callback<{ label: string }>, options?: { primary?: boolean }): View;
  /** A text editor over a document of its own. Members: `text`, `focused` (read only). */
  editor(options?: { text?: string }): View;
  /**
   * Shows the view under the script (its fence, or its `.himark.js`
   * document), in place of the one shown before. The run then stays
   * alive for its callbacks until it is stopped.
   */
  show(view: View): Promise<void>;
}
