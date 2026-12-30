---
name: tail-follow-reads-the-hand-at-the-clock
description: "Nov 5 2026 frozen-chat root cause; the tail follow's supersede must run on the clock's live viewport, not only the paint's report."
metadata:
  node_type: memory
  type: project
  originSessionId: 07f5377d-7ab2-4e81-8fd0-e1d638df7dff
  modified: 2026-11-05T21:26:09.513Z
---

Nov 5 2026 root cause (fix 01af0b87): the chat transcript's follow mode (armed `tail_reveal` in imba's ListView) is superseded by the hand via `ViewportTop` reports — but those ride the PAINT, while the unsatisfied tail ask re-glides to the tail on the CLOCK. In any shell that ticks AnimationClock between the scroll and the paint (the web shell, every frame), each user scroll was applied then snapped back before the report could carry the lower top — the follow was unbeatable and the chat looked frozen while consuming every delta. Fix: the tail-ask clock arm compares the live event viewport against the stored `viewport_top` and emits the same `ListCommand::ViewportTop` the paint would, so the supersede (with its own-correction/resize/at-tail escapes) runs before any re-ask.

**Why:** the mounted road (iOS/macOS native scrollers) never exercises this path, and the scroll-law perf test only scrolls toward the tail — the windowed chat ScrollView's scroll-up had no movement assertion anywhere.

**How to apply:** any standing reveal/follow that re-asks on the clock must read the hand from the clock's own viewport, never only from paint-borne reports. Regression test: `a_panned_gesture_scrolls_the_chat_up` (chat_flow_tests) — one gesture, upward deltas, a clock tick between scroll and paint. Debug with `IMBA_TRACE_SCROLL` (per-event, quiet) — `IMBA_TRACE_ROUTE` floods per frame. See [[headless-tests-tick-the-clock]], [[web-input-is-the-text-seat-and-synthesized-scroll]].
