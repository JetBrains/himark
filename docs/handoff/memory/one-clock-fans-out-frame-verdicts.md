---
name: one-clock-fans-out-frame-verdicts
description: "Oct 20 2026 stuck-highlight root causes — EngineFrameClock, starved passes retry, standing frames are revision-keyed"
metadata:
  node_type: memory
  type: project
  originSessionId: 0ee0cc55-1cd2-4d81-8bd0-15d6fd5ef9ee
  modified: 2026-10-20T21:13:12.888Z
---

Frame scheduling laws learned from the stuck brace-highlight hunt (commit 872bcd87, Oct 20 2026):

- `himark_animation_tick` is engine-wide; its verdict is global. On macOS every `HimarkBridgeView` ticks through the shared `EngineFrameClock` (HimarkEngine.swift): one engine tick per display frame, verdict fanned out to every adopted view. Never let a single view consume a global verdict.
- A render pass that gets no drawable is `RenderPass.starved`, not "quiet" — it must `request()` a retry on every road (window, overlay, band). Conflating starved with painted leaves stale pixels until the next event.
- A standing mounted frame (`mounted_frame_standing`) may be size-stale but never revision-stale: stage-hosted bridges never refresh `slot.frame`, so a revision-blind reuse ticks a boot-era tree (the empty transcript list whose tail-ask could never satisfy → eternal "animating" → ~50% idle CPU).
- Host stage-frame handles are released unconditionally; a `ToView` in a paint's own batch quiesces the bridge's stages, so a dead handle at release is normal, not a refusal.
- Probes that cracked it: HIMARK_TRACE_SYNC (why-rendered counters), HIMARK_TRACE_BATCH (no spam → not commands), HIMARK_TRACE_REVEAL (re-parked reveal with zero viewport). Idle CPU is the regression canary: 0.1% healthy.
- Scroll laws (commit 12de7ce0, Oct 20 2026): responsive scrolling is OPTED OUT on HimarkBridgeView (`isCompatibleWithResponsiveScrolling=false`) — off-main layer translation vs the main-thread band caused black washes and shake; the band machinery is the one scrolling authority. The band LEADS the travel direction (4× current step, cap 1200pt), the repaint guard scales with velocity, a clip escaping the band paints synchronously in the scroll's transaction, and content measures are grow-only while a gesture is live (shrinks jump the clip). Harness: HIMARK_DEBUG_SCROLLRUN="dy,frames,delay" reports the worst uncovered strip; 0.0pt up to 400pt/frame is the bar.

Related: [[no-linear-work-on-the-ui-thread]], [[apple-overlays-are-in-window-layers]], [[fix-exactly-the-fault-not-the-architecture]]
