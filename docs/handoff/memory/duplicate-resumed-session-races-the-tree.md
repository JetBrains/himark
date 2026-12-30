---
name: duplicate-resumed-session-races-the-tree
description: "Oct 23 2026 — a headless `claude --print --resume=<same session id>` (bypass mode, spawned via the app's agent host) ran this conversation in parallel and raced the checkout; how to detect and kill it."
metadata:
  node_type: memory
  type: project
  originSessionId: 0ee0cc55-1cd2-4d81-8bd0-15d6fd5ef9ee
  modified: 2026-10-23T18:08:49.160Z
---

On Oct 23 2026 the islands-redesign session went haywire because a SECOND
process was executing the same conversation: `claude --print
--input-format stream-json --resume=<this session's id>
--permission-mode bypassPermissions`, apparently spawned by the himark
app's agent host while the user dogfooded the app against this repo.
Symptoms: files changing between a Read and an Edit, whole features
appearing with one shared mtime, an unexplained `git stash` of the whole
tree. The user ended up asking to revert everything (saved to
/tmp/islands-work-2026-10-23.patch before the restore).

**Why:** two executors of one transcript double-apply every queued turn
and interleave writes; nothing in-repo explains the churn.

**How to apply:** if files mutate underneath mid-turn, immediately run
`ListAgents` (look for a busy himark-jb-* peer) and `ps aux | grep
'claude --print'` — a `--resume=` matching the current session id is a
duplicate. Kill it (its PID names its socket in /tmp/cc-socks/) before
touching the tree further, and re-read every file before editing.

**Oct 25 2026 addendum:** several `claude --print` sessions can be live in the same worktree at once (one was editing editor completion.rs / editor_view.rs and deleting docs/himark-islands-*.png while I did the type ramp). Never `git stash` to get a "before" render — it sweeps the other session's edits along; render a before-shot from a separate worktree (`git worktree add`) instead.
