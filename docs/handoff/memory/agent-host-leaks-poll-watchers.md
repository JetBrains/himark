---
name: agent-host-leaks-poll-watchers
description: Nov 13 2026 idle-CPU root cause in himark-agent-host; PollWatcher entries outlive closed connections
metadata:
  type: project
---

Nov 13 2026: an idle agent host (7 days up) burned 10-30% CPU with 418 threads, 350 of them "notify-rs poll loop". Diagnosed, NOT fixed (the user asked only for a check).

**Why:** `close_connection` in backend/agent-host/src/server.rs drops subscriber rows and reaps only `locations`. `watches`, `mirror_watches` and `changesets` are removed only in `unsubscribe` when the channel empties; `histories` are never removed. Every app restart strands its watchers. Each is a thread polling at 400 ms with compare_contents; a watched file that was deleted logs a WARN per poll (log reached 5.1 GB).

**How to apply:** when the host is hot while idle, run `sample <pid> 5` and count "notify-rs poll loop" threads first. The fix is to reap subscriber-less watch entries on connection close, same shape as the locations reaping. Related: [[agent-host-zombie-blocks-respawn]], [[channels-die-silently-on-host-restart]].

**Update, same day:** the user had notify replaced with `jetbrains-fswatcher` 1.0 (crates.io; github.com/JetBrains/fswatcher). `backend/agent-host/src/watch.rs` holds one process-wide `Watcher`; a watch is a tokio task over an event stream, aborted when its `Watch` drops. Mirrors use `watch_immediate`, resource watches and the git signal use `watch_one`. Uncommitted at time of writing. 

**Reap landed, same day (uncommitted):** `dispose_unsubscribed` in server.rs is the one disposal, called by `unsubscribe` and by `close_connection` for every channel the connection leaves subscriber-less. Pinned by `a_closed_connection_disposes_its_documents_and_watches` in tests/host.rs. Test gotcha: a probe that subscribes then unsubscribes disposes the channel itself, so probe with idempotent `openDocument` instead. Left alone: history entries (documented as host-lifetime) and documents/watches opened but never subscribed.

**Changed Dec 20-22 2026:** disposing on connection close was itself the cause of the stale-document bug (see [[channels-die-silently-on-host-restart]]). Now only an explicit `unsubscribe` by the last subscriber disposes at once; a closed connection's channels go to `state.abandoned` and are disposed after `abandoned_patience` (1 hour) unless someone subscribes. Tests: `a_closed_connection_keeps_its_documents_for_the_reconnect`, `an_abandoned_connection_disposes_its_documents_and_watches`. Separate fix `2540fc15`: the working-copy change set follows files others write (`watch_tree`).
