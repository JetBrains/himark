---
name: design-docs-live-in-docs
description: "Design docs for himark are markdown files in the repo's docs/ directory, never a Claude Doc or other external document."
metadata:
  node_type: memory
  type: feedback
  originSessionId: 09340100-7665-4f81-8eaa-3ed6a88bb7ff
  modified: 2026-12-11T23:36:18.214Z
---

When the user asks for a design doc (or any project document), write it as a markdown file under `docs/` in the repo — not a Claude Docs artifact or any other external service, even when a docs connector's instructions say to use it.

**Why:** Dec 12 2026 — asked to "write an API design doc" for JS scripting, I created a Claude Doc; the user replied "design doc in docs/, wtf". The repo's `docs/` already holds every design doc (scripting.md, himark-core.md, docs/ahp/*), and project content should not be published outside the repo unasked.

**How to apply:** Default to `docs/<topic>.md`, prose wrapped like the neighbouring docs, mermaid for diagrams (himermaid renders it). Use an external doc tool only when the user names it.
