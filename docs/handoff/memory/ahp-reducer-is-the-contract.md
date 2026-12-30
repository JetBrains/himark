---
name: ahp-reducer-is-the-contract
description: himark's chat state must mirror the AHP reference reducer; sending is write-ahead and there is no startTurn command
metadata:
  type: reference
---

The contract for himark's chat model is the AHP spec's own reducer:
`~/.cargo/registry/src/*/ahp-0.7.0/src/reducers.rs` (`apply_action_to_chat`),
with the state types in `ahp-types-0.7.0/src/{state,actions}.rs` and the spec at
https://microsoft.github.io/agent-host-protocol/. Read it before changing the
fold; himark's `frontend/himark/src/higent/chat/model.rs` mirrors it deliberately.

Load-bearing facts that are easy to get wrong:
- **There is no `startTurn` command.** Sending is WRITE-AHEAD: the client mints
  the turn id, folds its own `chat/turnStarted`, and dispatches that action;
  the host echoes it back and the fold absorbs it as a no-op.
- A turn start REPLACES the live turn (parts reset), which is what makes a
  replayed stream fold to one copy.
- Parts, deltas, tool calls and usage apply ONLY to `active_turn`; for any other
  turn they are a NoOp, so a settled turn is immutable.
- `chat/turnsLoaded` prepends filtered by id; `chat/truncated` drops history.

**Why:** the pre-rewrite fold hand-rolled these rules and got replay, ordering
and the send road wrong, which lost the user's messages. Related:
[[persistent-vectors-only]], [[no-linear-work-on-the-ui-thread]].

**How to apply:** when a chat symptom appears, check the reducer's semantics
first; add the rule to `model.rs` as a pure fold, with a test in
`chat/model_tests.rs`.
