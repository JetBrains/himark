---
name: dispatch-is-the-hit-test
description: Never add a parallel probe method (blocks_pointer-style) — dispatch the event and read the outcome; Ignored falls through.
metadata:
  node_type: memory
  type: feedback
  originSessionId: 0e443ca1-3e9c-4e81-8bd8-58b6278f5efe
  modified: 2026-10-25T20:02:41.520Z
---

Oct 25 2026, removing `Widget::blocks_pointer`: the user rejected a
pre-ask probe beside the event road — "you don't ask beforehand, you
dispatch a hit test and see the outcome." The pointer-claiming
question is answered by dispatching the real event (HitTest, with
`miss` riding it) top-down and treating a non-`Ignored` result from a
contained ask as the claim; everything beneath hears the miss. The
click road already worked this way (`Ignored` falls through layers),
and the hover road must agree with it — one routing, no second copy.

**Why:** a parallel probe is a second hit-testing implementation that
drifts from the real one; "painted means solid" defaults lie about
widgets that never answer events.

**How to apply:** when routing needs to know "would this widget take
the pointer/event here," dispatch and branch on the outcome, never
add a boolean probe to the Widget/View traits. Geometry the parent
owns (child rect containment) is fine; asking the widget is not. A
visually solid but event-silent widget that must claim should answer
`EventResult::handled()` to a contained ask. Related: [[derive-dont-store-ui-facts]],
[[fix-exactly-the-fault-not-the-architecture]].
