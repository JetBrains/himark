---
name: theme-is-open-keyed-parts
description: "Oct 2026 refactor — Theme lives in imba::theme as an open bag of named parts; UiTheme is gone, each subsystem owns its chrome struct"
metadata:
  node_type: memory
  type: project
  originSessionId: 0642e735-5fc8-4e81-8bdc-46b627875eff
  modified: 2026-10-24T23:01:22.449Z
---

Since Oct 24 2026 the theme is OPEN: `imba::theme::Theme` holds raw JSON
sections and `theme.part(XChrome::KEY)` lazily deserializes + caches,
returning `Arc<X>` (cache is a shared RwLock map keyed by
(section name, TypeId) — so two crates can read one section through
different typed views; a theme switch mints a fresh Theme so the cache
self-invalidates). `Key<T>` = a `&'static str` section name closed over
the part type (same PhantomData pattern as `store::Id<T>`). `imba::theme` also owns `Rgba`, `TypeRole`, `parse_color`,
and the `Themes` store resource (absent store → `Theme::empty("dark")`,
whose defaults ARE the dark values). The monolithic `UiTheme` and
`theme.ui()` are gone.

**Why:** `UiTheme` statically coupled every subsystem's styling into the
editor crate.

**How to apply:**
- Text styles are editor's `Styles` part: `use editor::theme::ThemeStyles as _;`
  then `theme.styles().attributes(id)` — hoist `let styles = …` out of loops
  and never bind `theme.styles().attributes(..)` directly (E0716).
- `editor::theme::embedded()` / `light()` are free fns (not `Theme::` assoc).
- Parts moved to their owner crates: toolbar, chat, combo, tree, diff,
  peeker (+Sheet/PaletteSheet/JumpSheet)→`hikit::chrome`;
  history→`changesview::chrome`, files→`filetree::chrome`,
  find→`locations::chrome`, comment→`comments::chrome`,
  terminal→`terminals::chrome`, sessions→`ahp_session::chrome`,
  stats→`himark::stats_chrome`, contents→`toc::contents_chrome`,
  table+checkbox→`himarkdown::chrome`. The user wants NO chrome structs
  of other subsystems in editor. editor (which can't dep hikit) reads
  its needed fields of shared sections through its own typed SLICES in
  `editor::theme`: `PopupChrome`(key "peeker"), `TreeWell`("tree"),
  `DiffFoldChrome`("diff"), `HoverSheet`("combo"). Foundation parts
  (ink, type_ramp, window, panel) + editor-only parts stay in
  `editor::theme`.
- A new section = struct + `pub const KEY` in its OWN crate + entry in both
  theme JSONs; parts need `Default` (dark values) and `#[serde(default)]`.
  Eager parse coverage lives in himark-tests/tests/theme_parts.rs — add new
  parts there.
- Theme metrics still physical pixels ([[theme-metrics-physical-pixels]]).
