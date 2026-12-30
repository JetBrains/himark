---
name: lsp-feed-is-an-ordered-lane
description: "Dec 24 2026 user ruling — language servers and the search engine follow document channels as subscribers (Follower); the DocumentFeed lane of Oct 23 is gone; edits are sent awaited, in order"
metadata:
  node_type: memory
  type: project
  originSessionId: 0b86c2f5-2ce3-4f81-8eaa-26d6acd3fefe
  modified: 2026-12-24T12:34:25.777Z
---

Dec 24 2026 (user's design, replaces the Oct 23 `DocumentFeed` lane and its `doc-feeder` thread, both removed): on the agent host, a language server and the search engine (FSP) each follow the open documents **as a normal consumer of the document channel**. `crate::documents::Follower` (id + inbox) is a row among the channel's subscribers; the snapshot and the row go in under one state lock (`follow` in server.rs), so a consumer that appears later gets a consistent state without the producer knowing about it. Each consumer has a listener thread that turns the snapshot into `didOpen` and each `document/applied` into `didChange`.

User rulings from that session, in their words or close to it:
- "many language servers may subscribe to the same document. serving a document and just listening are two separate things" — session folders decide which server answers a request, never who hears a change. Do not model "one holder per document".
- A follower's subscription does not keep a document open; a disposed document tells its followers (→ `didClose`). A store is told to followers directly (→ `didSave`), it is not a channel action. (User said "yes" to both.)
- No defensive resync for states that cannot happen (I added a base-version check + reopen; user: "what is this shit"). Removed.
- "the code grows with fixes, that is a sign of piling up hacks" — a fix should shrink or reshape, not add a parallel mechanism.

Request ordering: a request waits for a mark in the server's own inbox (`Server::caught_up`), so it follows the edits before it.

Client side, same day: `DocumentsClient::dispatch_document` returns a future and the docsync loop awaits it. Before, `WireHost::run` spawned a task per edit and tokio's run-next slot let the last of a burst jump ahead; the host refuses an edit whose base it does not know, silently. The user's reaction: a document's edits must go through one awaited path.

**Why:** the lane was a second delivery mechanism beside channel subscriptions, with its own replay and per-item choice of server; every fault found (dropped change, dropped close, request overtaking an edit) came from that duplication.

**How to apply:** a new in-host consumer of documents becomes a `Follower`; never add a side feed from the mutation sites. Still open: `lsp.rs` positions for a utf-16 server; a client token ask can leave before the edit it was computed for (its own spawned task).

Related: [[agent-host-one-live-turn]], [[ahp-reducer-is-the-contract]], [[fix-exactly-the-fault-not-the-architecture]], [[plain-names-no-coined-jargon]]
