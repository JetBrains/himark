---
name: documents-are-channels-only
description: Dec 22 2026 rulings — an open document always stands on a document channel; hosts list extensions in initialize _meta; over a host without documents the client serves the channels itself; no client-side file mode
metadata:
  type: project
---

Dec 22 2026, user rulings while fixing the stale-document bug ([[channels-die-silently-on-host-restart]]):

- "why would client even care about file, if it is interested in a document" — `OpenDocuments` reads and watches no file. The old second mode (`host_synced`, client watch, refetch + three-way merge in `documents/src/watch.rs`, "Reload from Disk", `workbench-shell/tests/watch.rs`) is REMOVED.
- "we should emulate the works of a channel on top of read and watch resource … when host does not support documents": `frontend/ahp-wire/src/resource_documents.rs` serves `openDocument`/document channel/`storeDocument`/documents channel on the client (channels `client-document:/<n>`), running the host's own document core, which moved to `himark_ahp_ext_types::mirror` (Document + reload merge). User: the client "subscribes first, and then reads the resource".
- The choice is made from an advertisement, never from a failed call: `initialize` `_meta.extensions` lists `documents`, `search`, `lsp`, `history`, `locations` (user picked this over "absence is the gate"; specs' §1 rewritten). Only documents reads the list so far.
- A failed `openDocument` is a failed open ("no file - openDocument fails with an error. I don't get what else is the option"); docsync retries with backoff, it never changes mode.

**Why:** two modes made "host has no documents" and "host unreachable" the same path, and a client that merges files itself diverges from the host.

**How to apply:** never add a client-side read/watch/merge of a document's file; anything a document needs from its file goes through the channel (host or `resource_documents.rs`). Test knob: `HostConfig { documents: false }`; test query: `ahp_docsync::SyncClients::live`. 

Dec 23 2026 ruling, built: "Fetch is just fetch, OpenDocumentEffect is via host. they really operate on different levels. Fetch is fetching bytes of a resource. client may create a document from these bytes, but it does not map the document to a file. Openning does." — every site is classified by intent and keeps it:
- OPEN (`documents::OpenDocumentEffect`, document registered at the file's location, born from the channel's snapshot): main open, fence embed, working-copy diff side.
- FETCH (`FetchDocumentEffect`, never registered at a file's location): peeker preview (registered at no location; a pick opens through the main open), revision-pinned/empty diff sides, stripe base, go-to peek card, script `docs.model`.
- One rule for a site handed a bare location: `ahp_wire::fs::opens_as_document`. Never register a fetched text at a file location; `register` alone attaches no channel (the docsync hook only claims a channel that an open prepared, or attaches after a Save As store lands).
