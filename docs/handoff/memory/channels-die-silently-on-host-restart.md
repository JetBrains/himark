---
name: channels-die-silently-on-host-restart
description: Nov 7 2026 — four feature channels freeze forever after an agent-host restart; the watch bug one layer up; red tests pin it
metadata:
  node_type: memory
  type: project
  originSessionId: 82358239-1907-4e81-8fd8-a6b608afffff
  modified: 2026-11-07T16:28:27.367Z
---

Nov 7 2026, found by the aggressive reconnect suite (user: "do we have a
similar problem with subscriptions anywhere? like history or lsp streams?"
— yes, exactly those). After a HOST RESTART the wire's resume lists the
old channels; the reborn host answers them in `ReconnectResult::Replay
{ missing }`; the wire logs "channel is GONE on the host — dropping its
feed" (wire.rs ~line 905) and removes the feed — AND NOTHING ELSE. The
lane's re-armed `poll_channel` then loops forever "waiting: not
subscribed yet" (wire.rs ~2615) on a feed nobody will ever fill. No
error reaches the lane, so backoff/redial roads (e.g. ahp-lsp's
`redial_later`) never arm. Frozen features, one cause:

- `ahp-document:/N` — docsync; edits stop syncing (counter-minted uri —
  also an ALIASING hazard: the reborn host re-mints /1 for its first
  document, so a stale uri can resubscribe to a different document).
- `hihost-history://…` — the history lane (ahp-changes/history.rs).
- `hihost-changes://…` — the changeset lane.
- `ahp-lsp-diagnostics:/<uuid>` — diagnostics; uuid uris can NEVER be
  re-minted, resume can't heal them even in principle.

Session-keyed channels (chat/session/annotations) self-heal: the reborn
host re-mints them from their uri at resume. Watches were fixed Oct/Nov
(WatchEvent::Died → tree re-opens) and HOLD under true restart (e2e
`the_tree_follows_filesystem_changes_across_a_host_restart`, green).
Terminals exit honestly (resume re-attach answers the unknown seat).

**Two failure modes, two contracts (user, Nov 7: "host restart is very
different failure mode from connection loss"):** connection loss owes
CONTINUITY — feeds are carried, replay fills the gap, features notice
nothing (reconnect_tests, green; watches are the exception: the host
scopes watch rows to the connection, so Died fires on a mere cut).
Host restart owes HONESTY — nothing to replay, in-memory backing gone;
the resume's `missing` list IS the restart signal (feeds are never
dropped on plain connection loss), and the feature must hear it and
re-create from the top with restart semantics — docsync especially:
the reborn mirror is the disk's text, so a silent re-open can drop
unsaved edits; that is a data-loss decision, not a redial.

**Tests pinning it** (parked behind #[ignore ="RED BY DESIGN…"] per user, Nov 8 — UNIGNORE them with the fix):
- `feature_reconnect_tests::a_document_poll_hears_the_restart_instead_of_freezing`
- `engine_tests::squiggles_follow_the_language_server_across_a_host_restart`

**Fix shape (not yet designed with the user):** the wire must END a
dropped feed — mark the Feed dead so parked/future polls answer, the
channel-layer twin of WatchEvent::Died; it is restart-specific by
construction (only `missing` drops feeds). Each lane then re-creates
through its entry road with restart semantics: ahp-lsp re-asks
lsp/diagnostics (`redial_later`), history/changes re-ask the catalog,
docsync re-opens WITH dirty-mirror handling (unsaved ops must surface,
not vanish). The shared Probe harness lives in himark-plugins
tests/common/probe.rs.

**Documents fixed, Dec 22 2026 (user's design; uncommitted at time of
writing):** the host's document collection is itself a channel,
`ahp-documents://` (docs/ahp/ahp-documents.md §8): value = host life id
+ rows, one action `documents/changed` with the whole value, announced
on open, dispose and every reconnect. docsync subscribes per host
authority (`Reconcile` command); a Live document that was listed and is
listed no more, any document when the life id changed, or all on
`DocumentsNews::Gap` (reconnect too old) is stopped and put in
`Draining { reopen: lost }` → `Drained` connects again at once with
`BaseRevision::LastSave` (since = saved_revision): the host's snapshot is the
confirmed text, the edits since the last save are carried over the
difference in `AdoptSnapshot` and sent as pending. The client never
reads or watches the file for this (user, Dec 22: "why would client
even care about file, if it is interested in a document" — my first
version fell back to the client-side file watch until the text was
clean; rejected). Gotcha: the document ↔ driver model is a bridge
(undo/redo between logs), not OT; a landing must be the driver's
state WITH the client's edits, or they are undone and never offered
back. Same
DocumentId throughout. User rulings behind it: a leaving subscriber is
no proof nobody needs a document; the host may drop a document any time,
so the client must always learn; the intent to hold belongs to
OpenDocuments, not the editor pane and not the change set. Tests:
`an_open_document_follows_its_file_after_the_host_lost_it`,
`unsaved_typing_survives_the_host_losing_the_document`,
`the_documents_channel_lists_the_documents_of_the_host`.
STILL FROZEN after a restart: history, change sets, lsp diagnostics.
When a symptom is "document does not show the file's change", grep the
app log for "channel is GONE on the host" first.
