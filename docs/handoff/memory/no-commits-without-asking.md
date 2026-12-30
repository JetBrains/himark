---
name: no-commits-without-asking
description: "Never commit or amend in himark-jb on my own; the user commits, and amending is off the table once history is pushed"
metadata: 
  node_type: memory
  type: feedback
  originSessionId: cd1b7a0b-adca-41b6-80fa-cfaaf11e2b0e
  modified: 2026-09-11T12:30:49.735Z
---

Do not create or amend commits in this repo unless the user explicitly asks in that message.

**Why:** During the open-sourcing prep (2026-09-10/11) I amended fixes into the initial commit as I went. Once the user had pushed, further amends would have forced more history rewrites, and they asked me to stop amending and then to not commit on my own at all.

**How to apply:** Make the file changes, report them, and leave the working tree for the user to review and commit. If a task seems to need a commit (e.g. to test CI), say so and wait.
