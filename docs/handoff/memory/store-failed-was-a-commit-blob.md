---
name: store-failed-was-a-commit-blob
description: "Nov 12 2026 '[himark] store failed for an open document' root cause — the commit canvas header opened the revision's blob in an ordinary pane; not a docsync/rebase death. How the app log tells the two apart."
metadata:
  type: project
---

On Nov 12 2026 the user edited a file and Cmd+S printed `[himark] store failed for an open document`. An earlier session spent hours on "the rebase loop died" and wrote docsync tests for it; that was wrong. The edited document was a commit's after-blob (`ahpref…` authority): the commit canvas header's "Open source" (`HeaderAction::OpenFile` in `frontend/canvas/src/canvas.rs`) handed `file.new` to an ordinary pane. `RouteStore` has no client for an `ahpref` authority and answers bare `false`.

Fix (uncommitted as of Nov 13 2026, user commits): the header open maps the side through `changesview::hichanges::working_copy`. Test: `a_commit_canvas_header_opens_the_current_file_not_the_blob` in `himark-tests/tests/shell/diffs.rs`.

**Why:** the user rejected theories and a logging band-aid; the answer came from the app log, not from the docsync code.

**How to apply:** before theorising about a dead document channel, read `~/Library/Logs/Himark/app-<pid>.log`. Every keystroke in a served document emits `dispatchAction` on its channel plus `lsp/capabilities` + `inlayHint` in the same millisecond. None from typing means the edited document was not a served file. Host edits still landing (LSP refresh after them) prove the rebase driver is alive. See [[channels-die-silently-on-host-restart]] for the real channel-death cases.

Left open, not asked for: production registers `save_document(true)` (`frontend/hiahp/src/save.rs`), which makes `offers_at` skip the scoped-location exclusion, so save is still offered on a blob opened some other way; tests register `false`. Blob editors also accept typing (no read-only mode).
