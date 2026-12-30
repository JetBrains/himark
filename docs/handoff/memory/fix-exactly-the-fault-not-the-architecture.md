---
name: fix-exactly-the-fault-not-the-architecture
description: "The user wants the one-line fix at the fault, not a redesign — never touch imba or the engine core beyond the exact cause; ask before widening scope"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 9bdce9b1-bfdc-4b6f-aa4b-37880ec2f29d
  modified: 2026-10-18T22:19:06.913Z
---

When a trace points at one function (Oct 2026: `OverlayMount::layout` realizing the popover's parent at the full content rect), fix exactly that. I instead rewrote imba's overlay stacking and the Frame; the user's reaction: "why are you touching the core", "what business do you have with imba/overlays", "why not fix exactly that?".

**Why:** imba and `frontend/himark` are the user's architecture; a redesign there is a decision they make, not a side effect of a bug fix. A bigger change also costs them review time they did not ask for.

**How to apply:** name the fault in one sentence, change that line (and whatever that line strictly needs), build, verify. If the clean design needs more, say so in two lines and keep going on the minimal path unless told otherwise. Shell-side (Swift) changes are fine when the user asked for shell behavior; engine-side changes are not. See [[no-commits-without-asking]].
