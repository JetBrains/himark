---
name: command-performed-you-render
description: "Nov 6 2026 user correction — the render gate is the dispatch answers (\"command performed → you render\"), never engine internals like the frame revision."
metadata:
  node_type: memory
  type: feedback
  originSessionId: 07f5377d-7ab2-4e81-8fd0-e1d638df7dff
  modified: 2026-11-06T12:05:59.657Z
---

"Command performed — you render." (Nov 6 2026, strong correction.) Every dispatch and `perform_batch` already answers `changed`; a shell's render gate is the OR of those answers since the last paint, cleared by the paint, re-armed by the paint's own answer (belts perform during paint). The apple shell's `if pointed.changed { request() }` is the canonical form; the web shell's `needs_redraw` now mirrors it.

**Why:** I gated the web rAF loop on a new `window_frame_fresh(revision × size)` probe into the engine's frame-memo internals — the user rejected it outright: the revision is cache bookkeeping, not a shell contract, and probing it invents a second truth beside the one every call site already returns.

**How to apply:** when a shell needs "should I paint/tick", collect the booleans the existing entry points return (`dispatch_timed`, `perform_batch`, `draw_window_sized`'s reconciling, `with_*_client` outcomes) — never add engine probes for it. See [[one-clock-fans-out-frame-verdicts]], [[event-factories-apart-from-dispatch]].
