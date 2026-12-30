---
name: theme-metrics-physical-pixels
description: "Skia chrome sizes are PHYSICAL pixels (2x the design's CSS px); never hard-code sizes or colors in views, everything goes through the theme JSON / UiTheme"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 924b49a5-3f72-44b6-9780-676defe6121f
  modified: 2026-10-23T20:00:21.663Z
---

Chrome metrics in this codebase are physical pixels tuned for 2x displays (a 52px CSS header in a mock is 104.0 in `theme.json`; a 17px font is 34.0). Every size, color, inset and font size a view uses must come from `::editor::theme::UiTheme` (`frontend/editor/assets/theme.json` + `theme-light.json`), never from a literal in the view.

**Why:** Oct 23 2026, while implementing the typographic redesign the user said: "in skia sizes are in physical pixels. later we will redesign that in code, but for now, count your pixels. and never hard code anything. use the themes."

**How to apply:** When translating a mock, double every CSS px before writing it into the theme; add a theme field (with a `Default`) rather than a constant in `hikit`/`workbench`/feature crates; a bare f32 or Color in a view is a smell. See [[fix-exactly-the-fault-not-the-architecture]].
