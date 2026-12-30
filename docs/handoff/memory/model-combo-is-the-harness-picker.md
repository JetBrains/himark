---
name: model-combo-is-the-harness-picker
description: "Nov 5 2026 lost-codex root cause; the MODEL combo is a harness→model tree, honor_message_model flips the provider."
metadata:
  node_type: memory
  type: project
  originSessionId: 07f5377d-7ab2-4e81-8fd0-e1d638df7dff
  modified: 2026-11-05T14:40:16.491Z
---

Codex became unreachable when commit 835048fe (Oct 10 2026) deleted new_session.rs — the only provider picker — and the session toolbar's MODEL combo filtered models by the session's fixed provider. Fix (Nov 5 2026): the MODEL combo shows a tree, harness → model (`model_tree` in ahp-chat/src/session_toolbar.rs; `ComboOption::heading`/`indented` in hikit — headings are unselectable, unkeyed, skipped by keyboard). Picking across branches rides the message's ModelSelection; agent-host's `honor_message_model` resolves the model id to its agent card's provider and `switch_provider` re-homes the session: manifest.provider flips, chat entries get a fresh provider_session_id (minted uuid for claude — `--session-id` refuses a used one; None for codex), spoken=false, agents retire. The provider-side conversation starts over on a flip; the transcript stays himark's.

**Why:** model ids are globally unique across harnesses (claude-* vs gpt-*), so no wire change was needed — the backend infers the harness from the id.

**How to apply:** never re-add a provider filter to `agent_models`; a session's provider is mutable now, treat manifest.provider + provider_session_id + spoken as one unit when touching it. Test: `a_model_pick_from_the_other_harness_switches_provider` in backend/agent-host/tests/host.rs. See [[agent-host-one-live-turn]], [[fix-exactly-the-fault-not-the-architecture]].
