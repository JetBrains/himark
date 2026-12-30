---
name: links-are-core-places-carry-intent
description: "Nov 15 2026 user corrections; link following is an editor-core feature with pluggable resolution and dispatch, and navigation refinements live in the shell's place arms with intent expressed by the place type."
metadata:
  node_type: memory
  type: feedback
  originSessionId: 8909ee68-99e4-4e81-8fc2-eed67bcddfff
  modified: 2026-11-15T21:53:14.327Z
---

Two corrections from the user on Nov 15 2026 while adding cmd-click for markdown links:

1. Link following is a first-class editor feature, not a wrapper-layer one. `EditorView` owns the cmd-click and hover for every editor (chat cells included, which have no location); only resolution (`editor::link::LinkResolver`, registered by himarkdown and hicode) and dispatch (`editor::link::LinkDoor`, seated by workbench-shell `links.rs`) are pluggable. My first attempt hung it on `documents::DocumentCommand`, which left chat uncovered — the user called that "the design is wrong".

2. Behaviour like "stay in the diff when the target lives there" belongs to general navigation (the shell's `DocumentPlace` arm), not to one caller. When a caller breaks under it, the fix is a more precise place, not moving the logic to the caller: "There is a reason ResourceLocation and NavigationPlace are different things." Result: `himark::places::SourcePlace` = the document's own editor; `DocumentPlace` = show the document, the shell may answer from the focused diff.

**Why:** a feature placed above the core silently excludes every editor that doesn't go through that layer; a refinement placed in one caller is lost to all the others.

**How to apply:** when a gesture should work in every editor, put it in `EditorView` and plug the variable parts. When generic navigation does the wrong thing for one caller, ask what that caller's intent is and give it its own place type. Also: when the user asks "why", show the code, not prose. Related: [[fix-exactly-the-fault-not-the-architecture]], [[shells-embed-via-rust-api-not-ffi]].
