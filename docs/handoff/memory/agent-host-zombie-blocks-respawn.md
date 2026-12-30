---
name: agent-host-zombie-blocks-respawn
description: "Oct 31 2026 'agent-host crash' root cause — a dev shell's build-mismatch takeover SIGTERMs the host, the Release app never reaps the child, the zombie passes kill(pid,0) so nobody respawns"
metadata:
  type: project
---

On 2026-10-31 the agent host "crashed" twice (01:03Z pid 74333, 12:55Z pid 81363). Neither was a crash: each coincided to the second with a `himark-gpui` dev launch. `host_discovery::autostart` saw the standing host's lock stamp (Release app's sibling binary) differ from its own sibling `target/debug/himark-agent-host`, logged "a live host from another build stands — taking over", and SIGTERMed it. The host has no SIGTERM handler, so it died at once and left `host.lock` behind. The Release app spawned the host with `Command::spawn` and dropped the `Child`, so the dead host sat as a zombie `<defunct>` under the app; `alive()` is `kill(pid, 0)`, which succeeds on a zombie. So `read_live` kept returning the dead host: the gpui shell logged "ignored the takeover — adopting it", and the app's resolver (which would autostart when `read_live` is None) looped on "Connection refused" forever. No host log line marks the death; the proof is `ps -o stat` showing `Z` on the lock's pid.

**Why:** the user runs Claude through this chat all day; a dead host looks like a silent chat, and the obvious culprits (host panic, the one-live-turn bug) are not it.

**How to apply:** fixed on 2026-10-31 in `protocol/host-discovery/src/lib.rs` (uncommitted at the time of writing): `autostart` never takes over — a live host is adopted even from another build (warning only), the daemon spawns only when none stands; `alive()` does `waitpid(pid, WNOHANG)` before `kill(pid, 0)` so our own zombie reads as dead and the resolver respawns. Tests `a_dead_unreaped_child_is_not_alive`, `a_running_process_is_alive`. All three shells (apple app via frontend-host, winit, gpui) share that one function. Rule going forward: no shell kills the host; updating the host is the user quitting it. When the chat goes dead, still check `cat ~/.himark/agent-host/host.lock` and `ps -p <pid> -o stat` first. See [[agent-host-one-live-turn]], [[duplicate-resumed-session-races-the-tree]].
