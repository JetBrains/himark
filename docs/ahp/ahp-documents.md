# AHP Extension: Documents

This document specifies the Documents extension to the Agent Host
Protocol (AHP). It defines shared, versioned text buffers —
**documents** — synchronized between the server and any number of
clients through the protocol's standard channel mechanism.

A document is a buffer of text. It may mirror a resource, or exist on
its own. Every change to a document — a client's edit, the server
reconciling mirrored content, an edit produced by a tool — is
expressed uniformly as an **operation** applied to a specific version
of the buffer.

Types are defined in `protocol/ahp-ext-types` (crate
`himark-ahp-ext-types`); the reference server is
`backend/agent-host`; the reference client synchronizer is
`frontend/hiahp/src/docsync.rs`.

The key words MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY are to be
interpreted as described in RFC 2119.

## 1. Availability

A host lists the extensions that it serves in the answer to
`initialize`, under `_meta.extensions`: an array of names —
`"documents"`, `"search"`, `"lsp"`, `"history"`, `"locations"`. A
host whose answer has no such key serves none of them. A client
decides by the list, once for each connection, before it asks for
anything; it does not find out from a failed call.

This extension is `"documents"`. A host that does not serve it
answers `openDocument` and `storeDocument` with the standard JSON-RPC
*Method not found* error. Over such a host the reference client
serves the same channels itself, on top of reading, watching and
writing the resource (§9).

## 2. Concepts

### 2.1 Document

A document is identified by a server-minted channel URI:

```
ahp-document:/<seq>
```

where `<seq>` is a server-assigned sequence number. The scheme is
server-defined and opaque; clients never mint document URIs. A
document's state is a text and a version. A document belongs to
the host, not to a session (docs/ahp/host-and-session.md): a file
has one mirror, whoever opened it. How long a document lives is the
host's policy (§4.4); a client never assumes that it still exists.

### 2.2 Version

A document's version is an opaque **identifier** — a `Uid` — unique
within the document, not a counter. On the wire a `Uid` is a string
of 32 lowercase hex digits (a 128-bit value); parsers accept and
strip `-`, so a dashed UUID spelling is a valid input. The version at
creation is minted by the server; every applied operation carries the
identifier of the version it PRODUCES (its action `id`, §4.2), so
"the version" at any moment is the `id` of the last applied action
(or the creation version when none has). Versions are per-document
and totally ordered by the channel's action stream; equality of
identifiers is the only comparison.

Identifiers are what make a claimed base **unforgeable** — this is
the design rationale for not using integers. An integer version
cannot ground a discard: a client that dispatches two operations back
to back — B built on its own not-yet-confirmed A, claiming base
version `v+1` — would have B's claim *numerically* satisfied even if
a foreign operation, not A, produced `v+1`, and B would silently
apply against text its positions never addressed. With identifiers,
the version produced by the foreign action is a different id than A's
mint, B's claimed base names A's, and the server can tell.

### 2.3 Text and lines

Document text is Unicode. On the wire it travels as JSON strings,
stored and delivered **verbatim** — the extension never normalizes
line terminators or any other content.

For the purpose of positions, the text divides into **lines**:

- A line terminator is `"\n"`, optionally preceded by `"\r"` — a
  `"\r"` immediately before a `"\n"` belongs to the terminator, not
  to the line's content. A `"\r"` not followed by `"\n"` is ordinary
  line content.
- A line's **content** is its text excluding its terminator.
- A terminator ends a line and begins the next; text ending in a
  terminator therefore has a final empty line. A document always has
  at least one line (the empty text has one empty line).

### 2.4 Positions and ranges

Positions address the text as **line/character coordinates** — never
as absolute offsets into the whole text — using the shared types:

```typescript
interface TextPosition {
  line: number;      // zero-based line index
  character: number; // zero-based offset within the line's content
}

interface TextRange {
  start: TextPosition;
  end: TextPosition;  // end >= start, (line, character) lexicographic
}
```

`character` counts UTF-8 code units of the line's content, MUST fall
on a Unicode scalar-value boundary, and MUST NOT exceed the line
content's length. `line` MUST be a valid line index of the addressed
text (§2.3's line model, final empty line included).

- Positions address **line content only**; the inside of a line
  terminator is not addressable. A range covers a terminator by
  spanning lines: the range from the end of line *L*'s content to
  `{ line: L + 1, character: 0 }` covers line *L*'s terminator,
  whole. Deleting or replacing a line break is expressed exactly
  that way.

Line/character addressing is deliberate: a disagreement about line
terminator representation (`"\r\n"` versus `"\n"`) perturbs only the
terminators themselves — line indices and character offsets within
lines are identical either way, where absolute offsets into the
whole text would drift by one per preceding terminator.

### 2.5 Operation

An operation is an atomic set of replacements against one specific
version of the text:

```typescript
interface TextOperation {
  replacements: Replacement[];
}

interface Replacement {
  /** The replaced range, addressing the operation's base version. */
  range: TextRange;
  /**
   * The replacement text, verbatim (it may contain terminators).
   * Empty string deletes; an empty range inserts.
   */
  text: string;
}
```

Constraints — an operation violating any of them is malformed; a
malformed operation is never applied and never counted as a version
(§3.3):

- `replacements` MUST be sorted by `range.start`, ascending in
  (line, character) lexicographic order.
- Ranges MUST NOT overlap. Touching is permitted
  (`replacements[i].range.end == replacements[i+1].range.start`),
  except that two empty ranges at the same position MUST NOT appear
  in one operation.
- All positions address the text **at the operation's base version**
  and MUST be valid in it (§2.4). Applying an operation replaces all
  ranges simultaneously; earlier replacements do not shift the
  positions of later ones.
- An operation MAY be empty (`replacements: []`); it still installs
  its `id` as the version when applied.

## 3. Requests and editing

The extension defines exactly two requests: `openDocument` and
`storeDocument`. There is no fetch, close, or apply request — reads
travel as channel snapshots and edits as dispatched actions.

### 3.1 `openDocument`

Opens a document on the host.

```typescript
interface OpenDocumentParams {
  /** `ahp-root://`. A session's channel URI is accepted and means
   *  the same. */
  channel: string;
  /** Resource to mirror. Mutually exclusive with `text`. */
  uri?: string;
  /** Initial content for a standalone document. Default "". */
  text?: string;
}

interface OpenDocumentResult {
  /** The document's channel URI (`ahp-document:/<seq>`). */
  document: string;
  /** The document's current version identifier (§2.2). */
  version: string;
}
```

- Supplying both `uri` and `text` answers `-32602`.
- With `uri`: the server resolves the URI through its URI codec — an
  unservable URI answers `-32602` (`"unservable uri …"`) — and seeds
  the document from the resource's current content; a resource that
  cannot be read answers `-32602`. Opening the same `uri` again
  while the document lives is **idempotent**, from any session and
  any connection: the server
  answers the existing document's channel URI and its current
  version, not a second document.
- Without `uri`: the server creates a new standalone document seeded
  with `text` (empty by default). Every such call creates a distinct
  document.

Opening a mirrored document also makes the server the mirror's reload
authority (§6): it arms a file watch on the mirrored file — one that
also sees writes made while the writer keeps the file open — and
announces the document to the
host's language services (`textDocument/didOpen`, see the LSP
extension).

Opening does not subscribe. To receive state and updates, the client
subscribes to the returned channel (§4).

### 3.2 `storeDocument`

Writes a document's current text to a resource. This is the client's
ONLY save path for a mirrored document: the client flushes its edit
queue (dispatches every pending operation, §3.3), then requests the
store; saving through the server keeps the write ordered behind the
document's committed edits.

```typescript
interface StoreDocumentParams {
  /** The DOCUMENT's channel URI (`ahp-document:/<seq>`). */
  channel: string;
  /** The resource to write. */
  uri: string;
}

interface StoreDocumentResult {
  /** The document version whose text was written. */
  version: string;
}
```

- An unservable `uri` answers `-32602`; an unknown document channel
  answers `-32001` (NO SUCH CHANNEL); a failed write answers an
  internal error.
- The server writes the document's current text to the resource
  (creating parent directories as needed), records the written text
  as the mirror's last reconciled disk content — so its own file
  watch does not read the write back as a foreign change (§6) — and
  recomputes any changeset channels the written path falls under.
- The answer carries the version whose text was written.

### 3.3 Submitting edits

Submitting an edit is not a request. A client submits an operation by
dispatching the channel's `document/applied` action (§4.2) on the
document's channel through the protocol's standard `dispatchAction`
**notification**. Extension actions ride `StateAction::Unknown`: the
action body travels with a `"type"` field beside it naming the
action.

A dispatched `document/applied` action carries `base`, `operation`,
and `id` (§4.2); the client MUST NOT set `origin`. `id` is minted by
the dispatcher and names the version the edit PRODUCES; `base` names
the version the edit was built on — the `id` of the action that
produced it (or the creation version, §2.2). When re-dispatching the
same logical edit transformed onto a newer base (§5), the client
SHOULD keep the same `id`, so echo recognition is stable.

Server behavior — the concurrency contract:

- The server processes dispatched operations for a given document in
  a total order.
- If the action's `base` equals the document's current version
  identifier and the operation applies cleanly (§2.5) to the current
  text, the server applies it — the text becomes the operation's
  result, the version becomes the action's `id` — and broadcasts the
  action to every subscriber of the channel, including the
  dispatching client, in the channel's ordered stream. The applied
  action also feeds the session's language services
  (`textDocument/didChange`, see the LSP extension).
- If `base` does not match, the server **silently discards** the
  dispatch. It MUST NOT transform, queue, or partially apply it. No
  response exists — `dispatchAction` is a notification, and there is
  no rejected-dispatch answer of any kind — and none is needed: the
  discard is observable on the stream, because the version the
  dispatch targeted is (or will be) superseded by an action whose
  `id` differs from the discarded dispatch's `base` lineage.
- A malformed operation (§2.5), or a dispatch against an unknown or
  disposed document channel, is likewise silently discarded. Every
  §2.5 constraint is checkable by the client against the base text it
  addressed; dispatching a malformed operation is a client defect.

The lineage check (`base` against the current version) is the entire
gate — there is no replay-dedup by `id`.

**Pipelining.** Because validation is by lineage, a client need not
wait for echoes: it MAY dispatch its entire pending queue at once,
each operation's `base` naming the previous one's `id`, the head
naming the last version it has folded. If every link holds, the
operations apply in order, each installing its `id` as the version.
If a foreign action wins the head's slot, the whole in-flight chain
is dead — every link names a version that never came to be, so the
server discards them all, and nothing misapplies.

**Outcome detection.** Exactly one action occupies each version, and
delivery is gapless and ordered (§4.2), so a client learns each
dispatch's outcome from the action that arrives with the `base` its
dispatch claimed: its own `id` means applied (and its chained
successors remain live); a foreign `id` means its chain from that
link on was discarded — the client folds the foreign action in,
transforms its pending operations across it, and re-dispatches the
chain from the new tip (§5). The loop needs no timeouts and no
negative acknowledgements.

## 4. The document channel

The document channel follows the protocol's standard contract:
subscribing answers a snapshot; subsequent updates arrive as actions
in order, applied by a pure reducer.

### 4.1 Subscribe and snapshot

Subscribing a document channel answers:

```json
{ "snapshot": { "resource": "ahp-document:/7",
                "state": { "text": "…", "version": "…", "uri": "…" },
                "fromSeq": 42 } }
```

with the state:

```typescript
interface DocumentState {
  /** The mirrored resource, if the document was opened with `uri`. */
  uri?: string;
  text: string;
  /**
   * The current version identifier (§2.2) — the chain anchor for the
   * subscriber's first dispatch (§3.3).
   */
  version: string;
}
```

Subscribing an unknown document channel answers `-32001` (NO SUCH
CHANNEL).

Document channels are **not** covered by the server's reconnect
replay set: a `reconnect` naming a document channel answers it in the
result's `missing` list. The client re-establishes the document —
`openDocument` (idempotent for a living mirror) and resubscribe —
then treats the fresh snapshot as a new stable and rebases its
pending tail onto it (§5).

### 4.2 Action: `document/applied`

The channel's single state action — both the shape a client
dispatches (§3.3) and the shape the server broadcasts. Reducer:
`text = apply(text, operation); version = id` (the server's
validation guarantees `base == version` for every broadcast action).

```typescript
interface DocumentAppliedAction {
  // "type": "document/applied"
  /**
   * The version the operation applies to (its positions' text) —
   * the lineage claim the server validates (§3.3).
   */
  base: string;
  operation: TextOperation;
  /**
   * The version this action PRODUCES. Minted by the dispatcher: by
   * the client for dispatched operations (§3.3), by the server for
   * server-originated ones. MUST be unique within the document;
   * UUIDs are RECOMMENDED.
   */
  id: string;
  /**
   * Reserved. The server currently emits `null` on every
   * server-originated action; clients MUST NOT set it and MUST
   * tolerate any value.
   */
  origin?: string;
}
```

Delivery rules:

- Actions are delivered to each subscriber in version order, gapless:
  a subscriber that received the snapshot at version *v* next
  receives the action with `base == v`, then the action whose `base`
  is that action's `id`, and so on. Equivalently, each delivered
  action's `base` equals the subscriber's current `version`.
- The dispatching client receives its own applied action like any
  other subscriber; `id` identifies it. Discarded dispatches (§3.3)
  produce no action.

### 4.3 Server-originated operations

The server MAY apply operations of its own at any time, at its
current version, through the same reducer — they broadcast as
`document/applied` with a server-minted `id`. This is the extension's
only mechanism for content change from above: if a mirrored
resource's content changes on disk, the server expresses the
difference as an operation ("a reload is just an operation"). There
is no snapshot-replacement action and no reload event.

### 4.4 Lifecycle

A document is a text that the host was asked to hold. The host MAY
dispose it — the channel state, the mirror association and the
mirror's file watch — when it judges that nobody needs it, and it
loses every document when it restarts. Disposal emits no action; a
subsequent `openDocument` creates a new document at a fresh channel
URI. There is no close action on the channel.

The policy of this host:

- The last subscriber sends `unsubscribe`: the client said that it
  is done, and the document is disposed at once.
- The connection of the last subscriber closes: the client lost the
  link and said nothing. The document is kept, and reloaded from
  disk as before, for one hour. A `reconnect` or a `subscribe` in
  that time finds it; after it, the document is disposed.

**The client's side.** A document can be gone whenever the client
looks: after the hour, after a restart of the host, or because the
host's policy changed. The client learns it from the documents
channel (§8), never from the document's own channel, and the holder
of the document decides what follows (§8.3). It never goes on with a
text that no channel feeds.

## 5. Client synchronization (non-normative)

The contract in §3.3 and §4 is the protocol's write-ahead pattern
applied to text. The reference client
(`frontend/ahp-docsync`):

- keeps **stable** — the last text confirmed by the channel, at its
  version identifier — plus a **pending** tail of its own operations
  not yet confirmed, and displays `stable` with `pending` applied
  (the write-ahead: its own edits show instantly);
- dispatches pending operations as they are made, without waiting —
  each `base` naming its predecessor's `id`, the first naming
  `stable.version` (§3.3's pipelining: the chain, not an ack, is
  what keeps this safe);
- on an echo (an action with an `id` it minted): folds it into
  `stable`, drops it from `pending`;
- on a foreign action: folds it into `stable`, **transforms** each
  pending operation across the foreign one (shifting each range by
  the foreign replacements' line and in-line character deltas;
  resolving genuine overlaps by a deterministic policy of its
  choosing), and re-derives its display text by replaying the
  transformed tail over the new stable. The foreign action also
  means every dispatch still in flight is dead (its chain names an
  ancestor that lost): re-dispatch the transformed tail as a fresh
  chain from the new `stable.version`, same `id`s.

There is no rejection to wait for: a discarded submit is superseded
by the foreign action that caused the discard, and that action's
arrival on the stream is what triggers the rebase and resubmit. The
loop converges: the server's total order admits exactly one winner
per version, so each re-dispatched chain either applies or trails
exactly one more foreign operation. All transformation is the
client's; the server never transforms (§3.3), which keeps server
semantics trivial.

## 6. Relationship to resources

A document opened with `uri` *mirrors* that resource: it is seeded
from the resource's content, and the server reflects later external
changes to the resource into the document as server-originated
operations (§4.3). Writing document content back to the resource is
the client's explicit act, through `storeDocument` (§3.2).

**The reload division of labor.** Agents edit FILES; clients edit
DOCUMENTS; the server is where the two meet. While a document mirrors
a resource, the server is the resource's ONLY reload authority: it
watches the file itself (§3.1), and a client that holds the document
channel MUST NOT independently reload the mirrored resource into the
document — one buffer fed from two reload pipelines applies the same
change twice or rewinds to stale content.

**Reload semantics.** The server keeps, per mirror, the disk content
it last reconciled (updated at open, at `storeDocument`, and at every
reload). On a disk change, when the document carries no unflushed
client operations relative to that content the reload is the plain
difference; when it does, the server three-way merges — base: the
last reconciled disk content; ours: the document; theirs: the fresh
disk — taking shared hunks once and keeping both sides' bytes on
genuine conflict. Either way the result broadcasts as ONE
server-originated `document/applied` chained off the document's
current version, exactly like a client's edit would (§4.3); racing
client dispatches lose by the ordinary §3.3 discard and re-chain. A
reload that changes nothing emits nothing.

Language services observe the document channel's text as the
mirrored resource's current content (see the LSP extension). Search
does not: `search` reads stored content only (see the Search
extension).

## 7. Errors

`openDocument` and `storeDocument` are requests and answer errors;
dispatches are notifications and cannot — their failure modes are
defined as silent discards (§3.3).

| condition | outcome |
|---|---|
| both `uri` and `text` in `openDocument` | JSON-RPC error `-32602` |
| unservable or unreadable `uri` (`openDocument`) | JSON-RPC error `-32602` |
| unservable `uri` (`storeDocument`) | JSON-RPC error `-32602` |
| unknown document channel (`storeDocument`) | JSON-RPC error `-32001` (no such channel) |
| write failure (`storeDocument`) | JSON-RPC internal error |
| subscribe on an unknown document channel | JSON-RPC error `-32001` (no such channel) |
| dispatched `base` not the document's current version (lost the race) | **not a fault** — silently discarded; outcome observed on the stream (§3.3) |
| malformed operation | silently discarded — a client defect; every constraint is client-checkable |
| dispatch against an unknown / disposed document | silently discarded |

## 8. The documents channel

The documents that a host holds are themselves a channel,
`ahp-documents://`. Its value is the collection:

```json
{
  "host": "6f1c…",
  "documents": [
    { "document": "ahp-document:/67", "uri": "file:///repo/src/a.rs" },
    { "document": "ahp-document:/68" }
  ]
}
```

- `host` names one life of the host process. It is minted when the
  process starts and never repeats. Document channels are numbered
  per life, so a channel URI means nothing across lives: when `host`
  differs from the one a client saw last, every document channel
  that the client knows is gone, whatever the list says under the
  same name.
- `documents` has one row for each document, in the order they were
  opened. `uri` is the mirrored resource; a document opened from
  `text` has none.

The value lists every document of the host, not only those that the
subscriber opened: knowing of a document and having opened it are
different things, and only the second is a claim on it.

### 8.1 Subscribe and snapshot

`subscribe` to `ahp-documents://` answers the usual snapshot
(`resource`, `state`, `fromSeq`) with the value as `state`. The
channel always exists; a host without the Documents extension
answers `-32001`.

### 8.2 Action: `documents/changed`

```json
{ "type": "documents/changed", "host": "6f1c…", "documents": [ … ] }
```

The one action of the channel carries the whole new value; the
reducer replaces the state with it. The host emits it:

- when `openDocument` creates a document;
- when a document is disposed (§4.4);
- after every `reconnect` of a subscriber of the channel, whether
  the gap was replayed or not, and whether the value changed or not.
  A client that comes back therefore always receives the value as it
  is now, after any replayed actions.

A collection is small and changes rarely, so there are no row
actions.

### 8.3 The client's claim (non-normative)

The reference client opens a file with `openDocument` and nothing
else: the text that it shows first is the snapshot of the channel that
came back, and the document is registered at the file's location
standing on that channel. A file that cannot be opened is an error,
and no document appears. Reading a resource (`resourceRead`) is a
different act — a preview, a pinned revision — and what is built from
it is never registered at a file's location.

For each location that it opened, the client keeps an entry of its
open documents; the entry outlives any channel
(`frontend/ahp-docsync`). A document that came to a file's location
without an open — a scratch saved under a new name — takes a channel
when its store lands, with the stored text as the common ground. It subscribes to the documents channel of
each host that it has documents on, and on every value compares:

- a document whose channel was in an earlier value and is not in
  this one is **lost**;
- when `host` differs from the last value, every document it has on
  that host is lost.

When the wire reports that a reconnect could not replay the gap (the
client-side `Gap`), nothing is lost — the host still has the documents
and every edit that reached it — but a chain of operations with a hole
is worth nothing: the client subscribes to each of its channels again
and takes the snapshot against its text of the moment.

A lost document keeps its identity and its text. Because the client
was asked to open the location — that is its claim on the collection
— it asks the host for a document again at once with `openDocument`,
and the entry attaches to the new channel. It reads no file and
watches none.

What the host lost with the document is every edit since the last
save; the client's text is the only copy of them. So the new life
does not begin from the client's text of the moment but from its
text at the last save: the difference between that and the host's
snapshot is what the file became meanwhile, and lands on the
document as the host's edit; the client's edits since the save are
carried over that difference and dispatched on top of the snapshot,
as pending operations of §5. They stay unsaved. A document without
unsaved edits is the same case with nothing to carry.

Nothing that is linear in the text runs on the UI thread. The task
that subscribed builds the rope of the snapshot, once; an open hands
that rope to whoever builds the document. An attach is two steps: the
UI thread hands over the rope of the document at its base revision
(ropes are persistent, so this costs the edits since that revision),
the channel's task finds the difference to the snapshot, and the UI
thread lands the difference — unless the base moved meanwhile, and
then the attach is declined and the next life makes it.

## 9. Documents served by the client (non-normative)

Over a host that does not list `"documents"` the reference client
serves this extension itself (`frontend/ahp-wire`,
`resource_documents.rs`), on what every host has: `resourceRead`,
`resourceWrite` and a resource watch. Nothing above the wire can
tell: `openDocument`, the document channel, `storeDocument` and the
documents channel answer as §3, §4 and §8 say.

- The client is the party that orders the document's operations. It
  runs the host's own document (`himark_ahp_ext_types::mirror`): a
  dispatch whose `base` is the current version is applied and
  echoed, any other is discarded.
- `openDocument` asks for the watch first and reads the resource
  second, so no change falls between the two. A watch event reads the
  resource again, and the difference — three-way over the last text that the
  resource and the document agreed on (§6) — goes out as one
  `document/applied`. A watch that died with its connection is asked
  for again, and the resource is read once more for what changed
  meanwhile.
- `storeDocument` writes the resource.
- The channels are named `client-document:/<n>` and never reach the
  host. The collection's `host` names the client's own process, so
  these documents outlive a restart of the host.
- There is one subscriber, so `unsubscribe` disposes the document.

