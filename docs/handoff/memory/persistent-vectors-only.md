---
name: persistent-vectors-only
description: himark-jb uses rpds persistent vectors/maps for model state — never std Vec on a path the UI fold touches
metadata:
  type: feedback
---

In himark-jb, model state that the UI fold mutates is held in rpds persistent
collections (`rpds::VectorSync`, `rpds::HashTrieMapSync`), never `std::Vec` or
`HashMap`. The user restated this by renaming a `Vec<CellSpec>` field in
`frontend/himark/src/higent/chat.rs` to
`WeUsePersistentVectorsInThisCOdebaseWriteThisFuckingDownInYourLittleBrains<CellSpec>`.

**Why:** records live behind `Arc` inside persistent vectors and are cloned via
`Arc::make_mut` on every mutation — a `Vec` field deep-copies the whole record
per stream chunk, which is O(conversation) work on the UI thread. Related:
[[no-linear-work-on-the-ui-thread]], [[newtyped-ids-not-raw-strings]].

**How to apply:** when adding or touching model state, reach for the rpds type
and mutate with `set_mut`/`push_back_mut`/`insert_mut`; keep `Vec` only for
short-lived locals that never enter the model.
