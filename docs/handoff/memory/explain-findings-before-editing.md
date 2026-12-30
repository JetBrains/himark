---
name: explain-findings-before-editing
description: "Dec 30 2026 correction — after an investigation, report findings and the proposed design and wait; do not start editing code first"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 05cb91b9-c640-4f81-8596-c0e6d57fdbff
  modified: 2026-12-30T11:40:26.908Z
---

When asked to investigate a fault ("go investigate"), report the root causes and the proposed fix to the user BEFORE touching any code, and wait for their ruling.

**Why:** Dec 30 2026, iOS tailnet reconnect / message send investigation. I found three causes and went straight into editing wire, chat, session, changes, ext-types and the agent host, including a protocol extension of my own design (dispatch acknowledgement), without saying a word first. The user interrupted: "do you care explaining before you even fucking touch the code?"

**How to apply:** an investigation ends with a report: what is wrong, the evidence, the fix I propose, the design choices that are theirs. Edits start after they answer. This holds most of all when the fix adds protocol or changes a contract (see [[ahp-reducer-is-the-contract]], [[fix-exactly-the-fault-not-the-architecture]]). My interpretation: small, obvious one-line fixes of a named fault are probably still fine to make directly; anything with a design choice is not.
