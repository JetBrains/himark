---
name: few-layout-types-reuse-stock
description: "Dec 15 2026 user correction during the `laid` retirement; don't reify closures mechanically, reuse stock layouts, keep the number of Layout types small; pipeline stages over duplicate methods."
metadata:
  node_type: memory
  type: feedback
  originSessionId: 0b86c2f5-2ce3-4f81-8eaa-26d6acd3fefe
  modified: 2026-12-15T01:31:28.737Z
---

When retiring `imba::layout::laid` (Dec 15 2026) I moved 50 closure bodies verbatim into per-view `<View>Layout` structs. The user objected ("have you just mechanically reified closures? there was nothing to reuse?") and asked for as few distinct `Layout` types as stays reasonably performant.

**Why:** every `Layout` type must implement whatever the trait grows (the agreed `measure` design, `docs/ui/measure.md`), and hand arithmetic per view is what the stock set exists to remove.

**How to apply:**
- Before giving a view its own layout struct, read the body and express it with stock layouts and `LayoutExt` modifiers; add a stock piece only when it replaces the same code in several places (e.g. `hikit::sheet::Sheet::stand`, `Column::shrinking`, `prefer_width`).
- Keep a custom type where it buys speed (the chat row's enum avoids a per-row allocation) or the size comes from the view's own state (editor, terminal).
- Report honestly when a change is a mechanical move.
- Design taste the user stated the same day: no second trait method doing the same work cheaper, extend the pipeline instead; no returned lambdas where a named stage (`Thunk`) already exists. See [[no-canvas-painting-use-layout-modifiers]], [[fix-exactly-the-fault-not-the-architecture]].
