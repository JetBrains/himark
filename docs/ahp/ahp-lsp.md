# AHP Extension: Language Services

This document specifies the Language Services extension to the Agent
Host Protocol (AHP). It gives clients access to Language Server
Protocol (LSP) features — definition, references, hover, completion,
and the rest — for a session's resources, with the server owning the
language servers and every stateful half of LSP.

The design principle: **LSP requests and responses pass through
unchanged; LSP state does not pass through at all.** The server is
the single LSP client of each language server it runs. It owns
lifecycle (`initialize`, capability negotiation, shutdown) and text
synchronization (`didOpen`/`didChange`, watched files) — none of
which ever appear on this wire. What crosses the wire is LSP's
stateless request/response surface, verbatim, multiplexed across any
number of protocol clients. Because the calls that cross are
stateless, multiplexing them requires nothing beyond routing.

This document does not restate LSP. Method names, parameter and
result shapes, and error semantics of forwarded calls are those of
the LSP specification, unmodified except where §4 says otherwise.

The reference server is `backend/agent-host` (`src/lsp.rs` and the
`lsp/` surface of `src/server.rs`); the reference client route is
`frontend/hiahp/src/lsproute.rs`.

The key words MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY are to be
interpreted as described in RFC 2119.

## 1. Availability

A host lists the extensions that it serves in the answer to
`initialize`, under `_meta.extensions`: an array of names —
`"documents"`, `"search"`, `"lsp"`, `"history"`, `"locations"`. A
host whose answer has no such key serves none of them. A client
decides by the list, once for each connection, before it asks for
anything; it does not find out from a failed call.

This extension is `"lsp"`. A host that does not serve it answers the
`lsp/` method space with the standard JSON-RPC *Method not found*
error.

## 2. The forwarding surface

### 2.1 Method space

Every forwardable LSP request or notification is exposed as a
protocol method named:

```
lsp/{LSP method name}
```

e.g. `lsp/textDocument/definition`, `lsp/textDocument/completion`,
`lsp/textDocument/hover`, `lsp/textDocument/references`. The names
`lsp/capabilities`, `lsp/reload` and `lsp/diagnostics` are reserved
by this extension (§5, §5.1, §6) and are not LSP methods; `lsp/locations` is
reserved by the Location Lists extension
(docs/ahp/ahp-locations.md §3.3).

### 2.2 Envelope

Forwarded calls wrap their LSP params in a routing envelope:

```typescript
interface LspRequestParams {
  /** `ahp-root://` or a session's channel URI. The host reads the
   *  session only for a call about a whole workspace (one whose
   *  `params` name no `textDocument.uri`): that session's
   *  workspace. A client that has a session may always send it. */
  channel: string;
  /** The LSP request's params, verbatim. */
  params: unknown;
}
```

An envelope without `params` answers *Invalid params* (`-32602`).

The result of a forwarded request is the LSP result, **verbatim** —
no envelope. An error from the language server passes through as a
JSON-RPC error with the language server's code and message. Each
forwarded request is served on its own task: a slow language-server
answer never blocks the connection.

### 2.3 Routing

The routing target is `params.textDocument.uri` when the forwarded
params carry one; otherwise the placeholder `<first working
directory>/_` of the session that the channel names. A call that
names no document on a channel that names no session answers
*Invalid params* (`-32602`): the host does not guess a workspace.
The language services belong to the host; a session only says whose
workspace a call is about.
The server chooses the language server by matching the target's file
extension against its language-server configuration, rooted at the
longest working directory, of any session, containing the target (the
reference server's default configuration runs rust-analyzer for
`.rs`). When no configuration row matches, no working directory
contains the target, or the chosen server cannot be started, the
call answers `NoLanguageServer` (`-33002`) — distinct from a
language server answering an empty result.

### 2.4 Excluded methods

The following LSP methods are the server's own and MUST NOT be sent
by clients; the server refuses them with `MethodNotAllowed`
(`-33001`), without forwarding:

- lifecycle: `initialize`, `initialized`, `shutdown`, `exit`,
  `$/setTrace`
- text synchronization: `textDocument/didOpen`,
  `textDocument/didChange`, `textDocument/didClose`,
  `textDocument/didSave`, `textDocument/willSave`,
  `textDocument/willSaveWaitUntil`
- workspace state: `workspace/didChangeWatchedFiles`,
  `workspace/didChangeConfiguration`,
  `workspace/didChangeWorkspaceFolders`

All other LSP requests and client-to-server notifications are
forwardable.

## 3. Text: the server's single truth

Language servers see one text truth, maintained by the server:

- A language server follows an open document as a client does: it
  subscribes to the **document channel**, gets the text and the
  version of that moment as `textDocument/didOpen`, and every
  operation applied after it as `textDocument/didChange`. A language
  server that starts later subscribes then, and gets the text of then.
  The operation's replacements are sent in reverse order (last range
  first), so each LSP change addresses text untouched by the changes
  before it in the same notification. Document versions are opaque
  identifiers while LSP versions are integers, so the server
  maintains its own monotonic integer version per synchronized URI
  and keeps the mapping; anything version-tagged coming back to
  clients (§6) carries the DOCUMENT VERSION IDENTIFIER, directly
  comparable to document channel state.
- Any number of language servers may subscribe to one document. The
  working directories of the sessions decide which language server
  answers a request, not which ones follow the document. The
  subscription of a language server does not keep a document open:
  when its last client leaves, the document is disposed and its
  language servers get `textDocument/didClose`. A stored document
  reaches them as `textDocument/didSave`.
- A running language server follows every open document under its
  root that is its to serve, from its start or from the open of the
  document, whichever is later. The language server of a request
  therefore follows the document that the request names.
- A forwarded request is sent after every operation that the server
  applied before the request came.
- A forwarded request that names a resource that is open as no
  document opens nothing: the language server reads the stored file.

Clients never send text through this extension. A client whose edits
should be visible to language services makes them through the
Documents extension; the server carries them onward.

## 4. Positions and URIs

- **Positions**: the server initializes every language server with
  `general.positionEncodings: ["utf-8"]` and applies no conversion
  layer — positions in forwarded params and results are UTF-8 code
  unit offsets within the line, by negotiation. This is the same
  unit the Documents extension pins for `TextPosition.character`.
- **URIs**: resource URIs inside forwarded params and results are
  the protocol's resource URIs — the same URI space `resourceRead`
  and the session's `workingDirectories` use.

## 5. `lsp/capabilities`

Answers the negotiated capabilities of the language server
responsible for a resource, so clients can gate their features the
way an LSP client would after `initialize`.

```typescript
interface LspCapabilitiesParams {
  /** `ahp-root://`. A session's channel URI is accepted and means
   *  the same (docs/ahp/host-and-session.md). */
  channel: string;
  /** The resource whose language server is being asked about. */
  uri: string;
}

type LspCapabilitiesResult = {
  /** LSP ServerCapabilities, verbatim. */
  capabilities: unknown;
} | null;
```

`null` means no
language server serves the resource (or its handshake has not
completed). The answer MAY change over time; clients
SHOULD treat it as a hint, and treat `NoLanguageServer` on a later
call as the authoritative signal.

### 5.1 `lsp/reload`

Stops the language servers of a session's workspace and makes the
host decide again which servers serve it. A user asks for it after a
change of
the project configuration, or when a server misbehaves.

``` typescript
interface LspReloadParams {
  /** The channel URI of the session whose workspace is reloaded.
   *  The root is refused: the host does not guess a workspace. */
  channel: string;
}

interface LspReloadResult {
  /** The servers that the host stopped. */
  stopped: { root: string; serverId: string }[];
}
```

The host stops every server whose root is a working directory of the
session, or lies above or below one. It drops what it holds about
the configuration of these directories and clears the relaunch limit
of these servers. It answers at once. The new servers start in the
background, and the host sends them the open documents again. A
forwarded request that arrives meanwhile waits for its server, as a
first request does. A channel that names no session answers
`-32602`.

A server that several sessions share stops for all of them.

## 6. Diagnostics

Diagnostics are pushed by language servers, not requested; they are
therefore **state**, and travel as a channel with the protocol's
standard contract: subscribe answers a snapshot; updates arrive as
actions applied by a pure reducer. Diagnostics are the extension's
one server-push surface — everything else a language server
initiates stays server-side (§7.2).

### 6.1 `lsp/diagnostics`

```typescript
interface LspDiagnosticsParams {
  /** `ahp-root://`. A session's channel URI is accepted and means
   *  the same (docs/ahp/host-and-session.md). */
  channel: string;
}

interface LspDiagnosticsResult {
  /** The host's diagnostics channel URI. */
  channel: string; // "ahp-lsp-diagnostics:/<uuid>"
}
```

One diagnostics channel for the host; the request is idempotent — a
repeat call answers the existing channel.

### 6.2 Subscribe and snapshot

Subscribing the diagnostics channel answers:

```json
{ "snapshot": { "resource": "ahp-lsp-diagnostics:/…",
                "state": { "items": { "<uri>": { "version": "…",
                                                  "diagnostics": [] } } },
                "fromSeq": 42 } }
```

```typescript
interface DiagnosticsState {
  /** Keyed by resource URI. Resources without diagnostics are absent. */
  items: { [uri: string]: PublishedDiagnostics };
}

interface PublishedDiagnostics {
  /**
   * The document channel VERSION IDENTIFIER the diagnostics were
   * computed against (§3). Absent when the resource is not
   * synchronized from a document, or when the language server's
   * reported version does not match the synchronized one.
   */
  version?: string;
  /** LSP Diagnostic[], verbatim (positions per §4). */
  diagnostics: unknown[];
}
```

Subscribing an unknown diagnostics channel answers `-32001` (NO SUCH
CHANNEL).

### 6.3 Action: `lspDiagnostics/published`

Extension actions ride `StateAction::Unknown`: the body travels with
a `"type"` field beside it naming the action.

```typescript
interface LspDiagnosticsPublishedAction {
  // "type": "lspDiagnostics/published"
  uri: string;
  /** The document version identifier, as in the snapshot (§6.2). */
  version?: string;
  diagnostics: unknown[];
}
```

Reducer: **replacement** — the entry for `uri` is replaced whole,
and removed when `diagnostics` is empty, mirroring LSP
`textDocument/publishDiagnostics` semantics. There are no diagnostic
deltas.

## 7. Cancellation and server-initiated traffic

### 7.1 Cancellation

The base protocol defines no request cancellation; this extension
supplies one for its own request space, mirroring the LSP
notification it maps to. A client cancels an in-flight forwarded
request with the notification:

```
lsp/$/cancelRequest   params: { id: number }
```

where `id` is the JSON-RPC id of the forwarded request being
cancelled, on the same connection. The server maps it to
`$/cancelRequest` toward the language server through an
overtake-proof in-flight map: a cancellation that arrives before the
request has reached its language server is remembered and delivered
the moment it does. Per LSP, cancellation is best-effort: the
forwarded request still completes, either with its result or with
the LSP `RequestCancelled` error (`-32800`) passed through. Servers
ignore the notification for unknown ids.

### 7.2 Server-initiated LSP traffic

Nothing a language server initiates crosses this wire, and clients
MUST NOT expect otherwise:

- `textDocument/publishDiagnostics` feeds the diagnostics channel
  (§6) — the one server-push surface.
- `$/progress` is dropped. There is no progress forwarding; clients
  do not mint progress tokens.
- Every server-initiated **request** (`workspace/configuration`,
  `client/registerCapability`, `window/workDoneProgress/create`,
  `workspace/applyEdit`, …) is answered `{"result": null}` by the
  server itself.

This is deliberate: the forwarding surface stays stateless, and
state reaches clients only as channels. Diagnostics earned a channel
because they are the one push stream clients render.

## 8. Errors

Extension-defined error codes:

| code | name | meaning |
|---|---|---|
| `-33001` | `MethodNotAllowed` | an excluded LSP method (§2.4) was sent |
| `-33002` | `NoLanguageServer` | no language server serves the call's target |

Other conditions:

| condition | answer |
|---|---|
| envelope without `params` | JSON-RPC error `-32602` |
| language server answered an LSP error | that error, passed through verbatim |
| forwarded request cancelled | LSP `RequestCancelled` (`-32800`), passed through |
| subscribe on an unknown diagnostics channel | JSON-RPC error `-32001` (no such channel) |

## 9. Client notes (non-normative)

The reference client currently forwards `textDocument/completion`,
`textDocument/hover`, `textDocument/definition`,
`textDocument/references`, `textDocument/semanticTokens/full` and
`textDocument/inlayHint`, and renders the diagnostics channel.

Semantic tokens and inlay hints are PULLED per document: the client
asks on open and after every edit (a new ask supersedes the one in
flight), reads the token legend once per language server through
`lsp/capabilities` (§5), and lands each answer as its own
document-scoped markup layer against the current text — the same
landing shape as the diagnostics squiggles. An answer computed
against older text lands slightly off for one cycle; the standing
layer meanwhile shifts correctly at the edit door.
