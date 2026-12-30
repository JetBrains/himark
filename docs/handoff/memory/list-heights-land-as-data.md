---
name: list-heights-land-as-data
description: Oct 23 2026 scroll-sucks root cause — list row heights must land as DATA via the command road (SetHeight at the landing); a paint-born height correction is a store edit per frame and re-lays the window
metadata:
  node_type: memory
  type: project
  originSessionId: 0ee0cc55-1cd2-4d81-8bd0-15d6fd5ef9ee
  modified: 2026-10-22T23:03:03.472Z
---

The Oct 23 2026 `~/scroll-sucks.trace` investigation (workbench app): scrolling at terrible FPS because the chat transcript's cell landings (ResolveText/ResolveDiff/deltas/tool folds) changed content heights but never updated the rope elements — paint's `SetHeight` belt corrected them, and **every paint-born correction is a store edit**: revision bump → batch tail (all sessions' lanes) → settle pulse → full window layout+realize, per frame. Nothing is special about scroll; it just runs the engine every frame and exposes any per-frame store edit.

**The law (user-stated):** `SetHeight` from paint should normally never fire. Initial mount / width change / content landings measure in the background (builds already ride `BuildDocumentEffect`/`BuildFileEditEffect`) and splice the rope **as a command result** — the editor-repair shape. Implemented: `Cell::measured_height(store)` (frontend/ahp-chat/src/cell.rs — mirrors each body's display formula; `content_height` is a document fact, no tree built) + `ChatPanel::account_cell_height` (chat.rs — after every routed cell command and `place_cell`: splice the turn's element, then the row total, via the `SetHeight` command, one settle). The paint report stays a BELT; `HIMARK_TRACE_HEIGHTS=1` names any row that still drifts — steady state must be silent, and a named row means `measured_height`'s formula is off for that cell shape.

Also from that trace: the settle loop runs at the END of every bit-raising batch (himark/src/app.rs ~700) and does the full relayout synchronously inside the event call — correct for real edits, ruinous when "edits" happen per frame. And profiling note: Graphite's `addRecording` looked huge only because Xcode injected Metal API Validation + GPU Frame Capture (`MTLDebug*`/`CaptureMTL*` wrappers ~70% of it; real AGX encode ~2%) — profile a bare Release run before trusting GPU-side numbers.

**The quiet commit (one tree per frame, Oct 23 follow-up):** a perform arm that is display-neutral by construction calls `fx.quiet()` (imba effect.rs `Quiet`, mirror of `Settle`); a batch whose EVERY command declared quiet commits without `invalidate_frames`, without the session lanes, and without `batch_tail`. The two marked arms are the `ViewportTop` observations (imba list.rs, editor document.rs) — so the settle pulse's own re-observation no longer outdates the tree the pulse just built: scroll batch → pulse builds ONE tree → observations commit quietly → clock and paint REUSE it. Content-change corrections (`JumpTo`, splices) stay unmarked and rebuild as the preservation law demands. A wrong `fx.quiet()` is a stale-frame bug (the stuck-highlight class) — mark an arm only when its writes are invisible by construction. Background: the settle design assumed "a tree per event is free" (viewport-preservation.md §3.2); per-frame batches broke that assumption; realize is NOT cheaper than layout here (lists lay rows inside realize, thunks are FnOnce, nothing composes/retains), so the fix is fewer trees, not cheaper ones. The remaining asymptote conversation is retained/incremental layout.

Related: [[no-linear-work-on-the-ui-thread]], [[fix-exactly-the-fault-not-the-architecture]], [[apple-overlays-are-in-window-layers]]
