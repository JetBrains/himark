---
name: no-canvas-painting-use-layout-modifiers
description: "Chrome is built from imba layout values (Column/Row/Text/ZBox) and named thunk/widget modifiers, never from hand-rolled paint_instead closures drawing on the canvas"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 924b49a5-3f72-44b6-9780-676defe6121f
  modified: 2026-10-23T20:08:23.130Z
---

When building or restyling UI chrome, compose it from imba layout values (`Column`, `Row`, `Text`, `ZBox`, `Button`, `Fill`, `pad`/`align`/`backdrop`/`on_click`) and write NEW named modifiers (`Hairline`, `Surface`, a rail painter, a tab strip) when one is missing. Do not reach for `leaf(...).paint_instead(|canvas| ...)` with raw `draw_rect`/`draw_str` arithmetic to brute-force a look.

**Why:** Oct 23 2026, during the typographic redesign the user said: "avoid brute force by painting on a canvas. use widget/thunk modifiers and write ones. code must reflect the semantics." A header is a Row of baseline-aligned Texts with a bottom hairline, not a rectangle with coordinates.

**How to apply:** Name the thing (a `Tabs` layout, a `ColumnHeader` layout, a `Rail` modifier) and put the geometry inside that one reified struct; call sites read as structure. Paint closures are acceptable only for a genuinely bespoke glyph (a chevron, a node dot) wrapped in a named modifier. See [[theme-metrics-physical-pixels]] and docs/ui/UI.md "Layouts".
