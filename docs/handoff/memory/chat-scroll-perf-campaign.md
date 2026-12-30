---
name: chat-scroll-perf-campaign
description: "Oct 24 2026 chat-scroll trace findings — what landed (de6de691), what's open (damage painting, C cleanups), what's ruled out"
metadata:
  node_type: memory
  type: project
  originSessionId: 00db91ac-7aa8-4e81-8bd8-3ab6aa6f57fb
  modified: 2026-10-24T19:07:28.015Z
---

Oct 24 2026, from `~/new-design-chat-scroll.trace` (Time Profiler, 27s chat scroll, main thread 8s CPU, p99 tick 10ms vs 8.3ms @120Hz budget). Root structure: every scroll tick re-lays-out, re-realizes and repaints the whole window ([[fix-exactly-the-fault-not-the-architecture]]).

**Landed (de6de691):** Swift env-flag reads cached into statics (ProcessInfo.environment rebuilds the dict per call — was on every wheel event); `StyleKey` in imba layout.rs dropped weight/width — the typeface id stands for its variation position, so the CoreText query left the label-cache hit path.

**Open, agreed direction for the big cost (full-window repaint):** damage rects + one preserved offscreen target (Swing RepaintManager-style), blit to drawable — NOT per-panel textures (user: graphite texture caching weak, memory cost too high) and NOT realized-subtree memoization (arena + store borrows make it unsound — pins rope/model snapshots). Invalidation: NOT read tracking through Store — user: "entity granularity is big by design". Stamps + rpds ptr-eq per pane is the remaining option. Alternative lighter road: merge a quiet panel's labels into a few per-(font,color) SkTextBlobs (ParleyLine blobs are already stable; cost is ~1-2µs coordinator find × 100+ calls/frame).

**Small pending cleanups (C):** `imba/src/container.rs` mouse/scroll route reads `std::env::var_os("IMBA_TRACE_ROUTE")` per child per event — wants LazyLock; per-child `clip_rect` at every container level could be conditional on actual overflow. Also unfixed: `window_focus_data` walks the whole tree twice per tick (~0.37ms); `Hosts::ensure_state` Vec clone per layout; `ChangeSets::canvas_ids` re-collect per tick ([[no-linear-work-on-the-ui-thread]]).
