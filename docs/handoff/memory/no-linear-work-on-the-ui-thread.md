---
name: no-linear-work-on-the-ui-thread
description: nothing in himark-jb's chat fold may be linear in the transcript — per-action work must be O(1)/O(log n)
metadata:
  type: feedback
---

Nothing on himark-jb's chat fold path may scan or copy the transcript: "NOTHING
linear of the chat on UI thread". Every stream action (turn start, response
part, delta, tool face) must reach its turn in O(1) — chat.rs keeps a
`slots: HashTrieMapSync<TurnId, usize>` index for that; only page events (a
snapshot reset, a prepended page, a re-tail) may reslot, at O(page).

**Why:** the fold runs per wire chunk on the UI thread; a linear lookup or a
whole-vector copy per delta makes a long conversation quadratic and janks the
app. Related: [[persistent-vectors-only]].

**How to apply:** before adding a lookup or mutation to the fold, check it is a
hash lookup or a structural update — never `.iter().position(...)`,
`.iter().find(...)`, or a filter-collect rebuild.
