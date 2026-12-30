---
name: canvas-is-a-bare-list-of-diffs
description: "Oct 25 2026 refactor rule — the diff canvas lists diffs only; the commit block and the commit composer are the faces' (canvas::faces), the scroll is the shell's; refactors must shrink files."
metadata:
  node_type: memory
  type: feedback
  originSessionId: df3b0279-47e9-427d-a274-40e600f538d7
  modified: 2026-10-25T22:34:12.542Z
---

The diff canvas (`frontend/canvas/src/canvas.rs`) must concern itself only with displaying a list of diffs. It must not know its clients: the commit summary block (history) and the commit message composer (changes) are stacked over the bare canvas by the two faces in `canvas::faces` / `changes_face.rs` / `commit_face.rs`, in one Column under the shell's one scroller. The scroll is never the canvas's.

**Why:** I had put the new commit control into the canvas as a banner list row, growing a 3.9k-line file past 4k; the user called that shameful and asked for the canvas to be unfucked — the clients own their heads, "unifying them by a single scroll is trivial".

**How to apply:** Anything source-specific (WorkingCopy vs Commit: bylines, composer, commit ask, title/subtitle, summary strip) goes in the face, never in `canvas.rs`/`rows.rs`. A refactor the user asks for must leave the touched file smaller, not larger — split by responsibility (rows.rs, canvases.rs, faces) and say so. See [[fix-exactly-the-fault-not-the-architecture]] for the opposite case: unasked, don't widen.
