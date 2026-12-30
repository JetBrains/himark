---
name: agent-host-one-live-turn
description: "Why the agent host \"lost\" Claude's replies (Oct 1 2026) and where the fix lives — one live turn per chat, mid-flight turnStarted becomes a queued message"
metadata:
  node_type: memory
  type: project
  originSessionId: 1e23f0e2-409a-47cc-83a1-eddc15c6880c
  modified: 2026-10-01T19:04:53.529Z
---

On 2026-10-01 the chat went silent twice while Claude kept working. Root cause (proved from `~/.himark/agent-host/sessions/*/*.ndjson`, `~/Library/Logs/Himark/app-*.log` and the CLI transcripts): the comments "send to agent" path dispatched a `chat/turnStarted` while a turn was live. The host pushed a second PendingTurn and wrote the prompt into Claude's stdin; Claude folded it into the running turn (or dropped it on interrupt) and emitted ONE `result`, so the host's FIFO was one turn behind for the rest of the process: every reply landed on the previous turn's id, which the client had already cancelled, so nothing rendered. The AHP reducer also only attaches parts to `active_turn`, so a second turnStarted orphans the live turn's parts on both sides.

Fix (uncommitted, worktree `.claude/worktrees/agent-host-one-turn-in-flight`, branch `worktree-agent-host-one-turn-in-flight`, based on `entities`): host files a mid-flight turnStarted as the spec's queued message (id = turn id) and drains it on natural completion with attachments expanded; adapters refuse a second live prompt; `turnCancelled` only interrupts the turn it names. Tests: `backend/agent-host/tests/host.rs` (`a_turn_started_while_one_is_live_is_queued_not_prompted`, `a_queued_review_drains_with_its_comments_expanded`, `cancelling_a_turn_that_is_not_live_leaves_the_live_one_running`).

**Why:** the user runs Claude through this chat all day; a silent chat was blamed on the host and the host half is now closed.

**How to apply:** the client half is still open — `frontend/hiahp/src/wire.rs` `start_turn` mints `himark-{counter}` ids that collide across app restarts; `hicomments/sync.rs` `send_to_agent` must queue (`pendingMessageSet`) when the chat is busy instead of starting a turn; STOP must cancel the host's live turn. See [[ahp-reducer-is-the-contract]].
