---
name: semantic-tokens-reshape-storm
description: "Oct 31 2026 gpui diff-canvas freeze root cause — set_diff's per-token ranges each cost a damage-tree insert + rope seek, per editor; coalesce + workshop build"
metadata:
  node_type: memory
  type: project
  originSessionId: 8f28bfb8-6c76-4e81-81e0-41b6c5afffff
  modified: 2026-10-31T15:25:23.600Z
---

Oct 31 2026, user's Instruments trace (new-design-chat-scroll.trace Run 4): massive UI hangs on semantic-tokens delivery in the gpui diff canvas. Root cause chain (all on the UI thread, per delivery, per document):
- `editor::markup::set_diff` answers one range PER DIFFERING SPAN in HashMap-random order — first delivery = every token, re-delivery after an edit ≈ 2× tokens.
- `Document::reshape_markup_change` called `layout.mark_modified_in(range)` per range per editor; each is a KEYED insert into the damage `Intervals` tree (document_layout.rs `Damage`) plus a rope-cursor `restart_before` seek. Tens of thousands of scattered tree inserts × the canvas's many editors.

Fixes (frontend/editor/src/document.rs + frontend/ahp-lsp/src/enrich.rs):
1. reshape_markup_change now sorts + coalesces changed ranges, bridging gaps ≤256 bytes (sound: a sub-line gap reshapes with its line anyway) — n ranges collapse to a handful. Benefits every markup producer.
2. Semantic markup build + set_diff moved to the WORKSHOP: the ask snapshots text (rope clone) + standing layer (persistent clone); the LSP effect's `.map` (runs on the worker) builds the Markup and diff; `TokensLanded` carries prebuilt `(Markup, changed)` and the new `land()` only swaps + reshapes. Sound because one ask per document (relaunch cancels) and landings drop on revision drift — ask-time standing == landing-time standing whenever the landing applies.

Still unexploited if it ever matters again: `Intervals::insert` takes a batch and sorts, but `tree::insert` descent behavior for sorted batches unexamined; hints_markup still builds on the UI thread (small n).
