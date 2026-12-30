---
name: derive-dont-store-ui-facts
description: "Per-event UI facts like the pointer shape ride the event result, never a stored resource that must be kept in sync."
metadata:
  node_type: memory
  type: feedback
  originSessionId: 636a5cfd-6753-487c-9231-94372cff2408
  modified: 2026-10-08T12:12:59.456Z
---

Facts that are a function of one event (the cursor shape under the pointer) must be returned from that event's handler as part of its `EventResult`, not written to the store and polled later.

**Why:** On Oct 8 2026 the user called the stuck hand cursor "a classic bug" and named the cause: cursor shape had been modeled as state (`PointerShape::set` in the store, shells polling it), so it needed syncing and stuck whenever the view that set it stopped being hit. Their rule: cursor state is derived; don't store it, then there is nothing to sync.

**How to apply:** For anything the shell applies per event (cursor, hover looks that need no persistence), add it to the event's answer (`EventResult::Pointer { shape, commands }`) and have the shell apply the returned value immediately. Reach for a stored resource only for facts that outlive the event. Related: [[ahp-reducer-is-the-contract]].
