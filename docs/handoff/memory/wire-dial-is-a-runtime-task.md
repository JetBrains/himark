---
name: wire-dial-is-a-runtime-task
description: "Nov 12 2026 \"everything takes 10s after session switch\" root cause — WireHost dialed synchronously on the effect worker; dead tailnet hosts' 15s connect timeouts parked all effects"
metadata:
  node_type: memory
  type: project
  originSessionId: 924ef19c-8700-4d4d-a171-c656228fa2d1
  modified: 2026-11-12T02:37:20.672Z
---

Nov 12 2026: session switches and even file-tree expansion took 10–15 s. Root cause was NOT the drawer or the host (host answered in <1 ms): `WireHost::ensure_active` dialed synchronously (`runtime.block_on`, 15 s deadline) on the caller's thread — the app's one serial effect worker. Any dead host (three unreachable tailnet rows in `~/.himark/hosts.json`, one a stale hostname) parked every other host's effects for its whole timeout; the drawer's `RetryHosts` on open and the re-arming polls of a dead wire re-triggered it constantly.

Fix: connection acquisition is async (`WireHost::acquire`, a task of the runtime's; `reconnecting` is a tokio mutex; `twin()` gives the task a handle; polls `kick_dial()` and park on the unconnected road). No thread waits on a dial. Test: `an_ask_on_a_dead_wire_never_blocks_its_caller`.

**Why:** the user's point — "we even have tokio, why do requests block threads".
**How to apply:** never add a sync wait on the wire; when "the app is slow", read `~/Library/Logs/Himark/app-<pid>.log` (ahp_wire `->`/`<-` lines, "connect TIMED OUT") and the host log's `took_ms` before theorizing. Note: the agent-host log grows unbounded (4 GB seen, flooded by notify-rs poll-watcher walkdir errors) — an open issue. Related: [[sessions-drawer-redesign-nov-2026]], [[channels-die-silently-on-host-restart]].
