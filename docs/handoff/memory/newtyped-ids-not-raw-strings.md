---
name: newtyped-ids-not-raw-strings
description: himark-jb ids (TurnId, SessionUri, ChatUri, ChannelUri) are newtypes — raw String ids are not accepted
metadata:
  type: feedback
---

himark-jb retired raw session/chat/channel/turn id strings for hand-rolled
newtypes (`TurnId`, `SessionUri`, `ChatUri`, `ChannelUri`, `Revision`) in commit
02c2cd41. New code must carry the newtype in its fields, keys and signatures;
a raw `String` id gets rejected on sight.

**Why:** the wire's `Uri` is a bare `type Uri = String` alias with no
protection, so the newtypes are the only thing keeping the kinds of id apart.

**How to apply:** convert at the wire boundary (`TurnId::new(action.turn_id)`)
and keep the newtype inward, including map keys. Related:
[[persistent-vectors-only]], [[no-linear-work-on-the-ui-thread]].

Nov 7 2026, user correction extends this to u64 handles: "stop using u64 as
anything other than quantities." The Rust API surface never takes a raw u64
id — `ViewBridgeId`, `StageId` (stage layout/frame handles, one table),
`workbench WindowId`, and even the C structs newtype their u64 (`HimarkBridge`,
`HimarkWindow`, `HimarkRequest`, `HimarkSubscription` — one-field repr(C)
structs, ABI of the u64 itself, so Swift sees distinct types). The ONLY place
a bare u64 appears is inside an extern "C" fn converting `handle.raw` ↔
newtype. A "0 for none" u64 is an `Option<Id>` in Rust. Same day's sibling
correction: a callbacks SETTER (`set_host`) on something that takes callbacks
at construction is wrong — construction parameters go in the constructor
(`himark_create(callbacks, host, plugins)`), never a post-hoc setter.
