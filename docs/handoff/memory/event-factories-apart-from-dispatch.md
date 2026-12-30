---
name: event-factories-apart-from-dispatch
description: Nov 6 2026 user correction — creating events and dispatching them are two separate jobs; factory fns live apart from dispatch.
metadata:
  node_type: memory
  type: feedback
  originSessionId: 07f5377d-7ab2-4e81-8fd0-e1d638df7dff
  modified: 2026-11-05T23:06:20.655Z
---

Creating events and dispatching them are TWO SEPARATE JOBS — a standing agreement with the user (restated Nov 6 2026 when drag-n-drop FFI spread construction into dispatching engine methods). Factory/mapping functions live together, apart from any dispatcher: in the FFI that's the `map_key`/`map_mods` section (now also `map_drag`, `drag_over_event`, `drop_event`); engine-side factories like `Event::window_left()`/`Event::drag_left()` live on `imba::event::Event`. Dispatchers take a ready event and only dispatch (`HimarkEngine::dispatch_drag(window, event)`).

**Why:** the construction is wire-format knowledge (JSON shapes, coordinate conventions) and the dispatch is engine plumbing; mixing them spreads the wire format across every dispatch site.

**How to apply:** when adding an event kind to a shell/FFI, write the wire→payload mapping and the event factory beside the existing `map_*` fns, and extend or reuse a single dispatch method — never build events inline inside engine dispatch methods or extern doors.
