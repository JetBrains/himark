---
name: canvas-landing-cards-off-thread
description: "Oct 29 2026 canvas diff-landing freeze root cause; before-cards build in the workshop, the landing only pushes inlays"
metadata:
  node_type: memory
  type: project
  originSessionId: 03a146c2-47f6-4e81-81e0-2ef69c6bafff
  modified: 2026-10-29T21:06:15.301Z
---

Oct 29 2026: the canvas diff-landing freeze was the inline face's BEFORE-CARDS — `expand_before_inlays` built one card per deleted block (document clone + wash markup + fragment + Complete editor + shaping) on the UI thread inside the dressing sweep (`sync_diff_dressing` → Resync → "deferred inline build"): ~0.4ms/card, 44ms for a 2k-line file, 520ms for 30k lines/1200 hunks. Fix: `BuildBeforeCardsEffect` (editor/src/before_inlay.rs) builds the card set in the Workshop off persistent snapshots (`card_blocks` + `built_card` free fns); the landing (`UnifiedDiffCommand::BeforeCards`) pushes them in one coalesced repair, guarded by `pair_seq` + right-document revision (stale sets drop; the next dressing re-expands). Drain max 571→79ms, p95 47→25ms.

Diagnostics that found it: perf test `canvas_landing_of_large_diffs_spares_the_ui_thread` (frontend-host/src/tests.rs, perf.csv `canvas-landing` rows, draw/drain split, per-frame `born_on_this_thread` law with the composer's 2-box allowance); env probes `HIMARK_TRACE_BATCH` (now prints per-command SLOW >20ms), `HIMARK_TRACE_DIFF` ([resync]/[lanes]/[cards]). Note: in tests `run_pending` executes workshop builds inline on the test thread, so end-to-end born counts include runner work — only the draw+drain window is the law.

Open follow-ups: `refresh_before_inlays` (in-place re-expansion on a later dressing) still builds cards synchronously — a monster re-dress after an edit pays the old cost; the ~22ms/row editor mounts (`add_editor` ×2 in `build_diff_view`) could ride `EditorBuild::Prebuilt` from the open effect; one ~70ms drain remains right after the monster's cards land (the push/repair batch). Related: [[no-linear-work-on-the-ui-thread]], [[chat-scroll-perf-campaign]], [[headless-tests-tick-the-clock]].

**Nov 1 2026 follow-up (1ae2ce3c):** the off-thread move had a buried defect — PairRepaired bumps pair_seq, dropping the in-flight cards landing, and NOTHING re-asked: inline faces lived card-less (mac CI red since Oct 30: before-cards test + two click tests aiming at card geometry). Fixes: a stale BeforeCards landing relaunches off the settled pair (unified_diff::relaunch_cards); dressed() now requires cards_landed (stub holds until the full face — "one swap" was passing hollow); ahp-chat tests pump the workshop inline (pump_workshop in cell/tests.rs runs BuildBeforeCardsEffect through its real handler). Debug trick that cracked it: HIMARK_SHOT=1 writes the test's painted frame to /tmp/test-focus.png — read the image.
