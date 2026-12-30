# Channels redesign: handoff (Dec 30 2026)

Design: `docs/channels.md`. Agent memory notes: `docs/handoff/memory/` (copy into
`~/.claude/projects/<project>/memory/` on the new machine).
Rules: the user commits (this commit was asked for); design docs in `docs/`; persistent
collections on fold paths; plain names; refactors shrink files; explain before editing.
`docs/issues.md` and `perf.csv` carry the user's own changes (tests append to `perf.csv`).

## State of the tree
Workspace compiles (`cargo check --workspace --all-targets`). `cargo test -p ahp-wire` 8 pass,
`-p rebase` 28 pass. The full sweep was NOT re-run after this session's loop changes.
Known failing before any of this: `engine_tests::a_script_runs_reads_and_writes_over_the_real_host`.
`himark-plugins` tests need `--features capi`.

## Done
- Chat, session, change sets on the loop. `Speculation` is a trait (pure state -> action).
- State lists are `ahp-state/src/sequence.rs` (`Sequence` over `rope::Rope`).
- Host: document edit echo carries `origin`; a stale edit gets no answer; a snapshot
  reconnect includes document states (`document_snapshot`).
- `ahp-docsync/src/speculation.rs`: `DocumentState`, `DocumentAction`, `DocumentEdit` + tests.
- Loop (`ahp-wire/src/channels.rs`), this session:
  - `ChannelState::{Protocol, Extension(json)}`; subscribe and reconnect answers read as JSON (`wire.rs`).
  - `UiMessage::Dispatch{channel, dispatch: Erased}` (protocol: private `ProtocolDispatch<S>`).
  - `UiMessage::Settled{channel, done}`: answered when `unanswered() == 0`.
  - `UiMessage::Unsubscribe{channel, done}`; `Connection::unsubscribe` returns a future; a
    subscribe of a channel is written after its unsubscribe (`unsubscribing` map).
  - `ErasedChannel::{unanswered, outlives_host}`; on a restarted host a channel with
    `outlives_host() == false` is closed and unsubscribed (host numbers documents from 1 each life).
  - Public: `ErasedChannel`, `ErasedRecord` (`take/closed` get `host, channel`), `MakeChannel`,
    `Erased`, `Channels::send`, `loop_of`, `subscribe_record`, `unsubscribe_record` (direct sends).
- `rebase::channel::Channel::dispatch_speculation`.
- Client-served documents (`resource_documents.rs`): `follow_document`, `send_document`,
  `wire_action`, `document_action`; `WireHost`'s `Connection` routes `client-document:/`
  channels to them and leaves them out of the reconnect. ONE shared loop, not a second one
  (deviation from the wording of ruling 4; report it).
- `ahp-docsync/src/channel.rs` WRITTEN, NOT WIRED (no `mod channel;`, crate needs
  `ahp-types = "0.9"`): `DocumentChannel` (`Unadopted` -> `Live(Channel<DocumentEdit>)`),
  `DocumentDispatch::{Adopted{state, version}, Edit(DocumentEdit)}`,
  `DocumentUpdate::{Opened{text, version}, Moved(Update<DocumentEdit>)}`, `make`.

## Next: rewrite `ahp-docsync/src/lib.rs` (UI side)
Every document -> loop message is a direct `Channels::send` (order matters: Took before Edit).
- `SyncClients` per location:
  `Connecting{documents, base: Base{log, text}, stop, subscribed: Option<Subscribed>}` |
  `Live(Client{documents, subscribed, wire: DocumentState, attached_at, taken, applied})`,
  `Subscribed{host, channel, to_loop: Channels, server: Arc<dyn DocumentsClient>}`.
- `DocumentRecord{channels: Arc<DocumentChannels>, location}` implements `ErasedRecord`:
  - `Opened` with a waiter (kept in `DocumentChannels` state by host+channel, an
    `mpsc::UnboundedSender<Result<..>>`): answer it (`open()` and the connect task wait so).
  - `Opened` with no waiter = a reconnect lost edits: Live -> base = `client.wire.sync`
    (the wire state of the last update taken); Connecting -> same base; diff off-thread,
    then `AdoptSnapshot`.
  - `Moved(update)`: today's `ApplyOffer`: gate `update.count() == rules::sent(..)`, send `Took`,
    `client.wire = update.wire()`, land `update.new_state().sync.slice_from(log)` by `edit_shared`.
  - `closed`: waiter -> Err; else the host lost the document -> `connect(.., LastSave, None)`.
- `connect()` (UI): `route_client(store, authority)`, capture `Base` now (Current: log+text;
  LastSave: `log.as_of(saved)`, text with the edits since inverted), spawn the task: ask
  (`open_document`, post a subscribe command, await the waiter; backoff 1s..60s), then
  `myersdiff::diff(base.text, snapshot)`, post `AdoptSnapshot{snapshot, adopt, version}`.
  `CaptureBaseText` goes away.
- `AdoptSnapshot`: `committed = SyncState(snapshot, base.log + record(adopt))`; own =
  ONE edit `SyncEdit::captured(base.log, bridge(base.log, document.log()), log.head())`,
  carried over `adopt` into `shown`; send `Adopted{committed, version}` then `Edit{carried, id: mint()}`;
  `attached_at = revision - (carried is some)`, `taken = 0`, `wire = committed`; land
  `shown.slice_from(document.log())` if adopted. Ignore if the entry's version/life differs.
- `SyncSink`: `Dispatch(Edit(DocumentEdit{edit: seam_edit(..), id: mint()}))` when Live.
- `StoreHandle::store`: send `Settled`, await, then `server.store_document`.
- Release (close/relocate): `unsubscribe_record`, keep `draining` until its receiver answers
  (an `openDocument` must not find the document that the unsubscribe disposes).
- `rules::offer_landing` takes `(count, &SyncState)` instead of `driver::Offer`; fix `rules/tests.rs`.
- Delete: `HostDocuments`, `listen`, `ReconcileHostDocuments`, `Draining`/`Drained`/`Reopen`,
  `channel_life`, use of `rebase::driver`; then from `DocumentsClient`:
  `subscribe_document, poll_document, dispatch_document, unsubscribe_document,
  subscribe_documents, poll_documents` (+ `Parked`/`Inert` fakes, `ResourceDocumentsClient`,
  the `applied`/`wake` poll in `resource_documents.rs`, `DOCUMENTS_GAP`).
- Keep the API: `DocumentChannels::{new, open, store_handle}`, `StoreHandle::store`,
  `DocsyncHook`, `SyncSink`, `SyncClients::{live, count}`, `codec`.
- Tests to adapt: engine_tests (SyncClients), reconnect tests, `diagnostics_flow_tests` `Parked`.
  Add a test that `channel_snapshot` reads a document state as `Extension`.

## After documents
Update `docs/channels.md` (ChannelState, Sequence, documents, restart rule); annotations onto
the loop; delete the old road (feeds, polls, `dispatch_action`); tailnet node recovery (the
original complaint: iOS loses the tailnet connection and does not recover); chat gaps (record
of a closed chat panel, permission request on reconcile, rejected message back to composer,
resent turn shows running).

## Open questions to the user
- Drop `part_ids`/`tool_call_ids`/`blocking_tool_calls` in the active turn (`ahp-state/chat.rs`)?
- A deterministic `EditIdentity` in `editor::edit_log` (purity of a carried document edit)?
