---
name: ios-theme-pair-and-form
description: "Oct 25 2026 — the iPhone shell: theme-ios(.light).json pair at 3x physical px generated from the desktop pair + phone artboards; engine picks it via himark_set_form(HIMARK_FORM_PHONE); SwiftUI words read the same JSON's `shell` section"
metadata:
  node_type: memory
  type: project
  originSessionId: f3313308-271b-46b2-b26f-71facadf17f8
  modified: 2026-10-25T18:19:25.498Z
---

On Oct 25 2026 the user had me restyle the iOS SwiftUI shell after the iPhone artboards of the typographic redesign (claude.ai artifact bd5077ac: iOS-Chat/Changes/History/Files/File) and asked for "a separate pair of theme-jsons for iOS specifying custom sizes, paddings etc." so every content view stays a Rust view.

What landed (uncommitted at the time):
- `frontend/editor/assets/theme-ios.json` / `theme-ios-light.json` — FULL copies of the desktop pair (inks identical), every metric ×1.5 (2x → 3x iPhone physical px; a 44pt row is 132.0, a 17pt title 51.0) plus the artboards' phone deltas (no voice gutter, 20pt text edge, 36pt line-number margin, 44pt tree/tool/fold rows, history rail at 24pt with its own `history.text_edge` 48pt). Generated once by a scratchpad script; hand-maintained since. himark-tests/tests/theme_parts.rs asserts the pair parses AND mirrors every desktop key.
- `editor::theme::{ios, ios_light}`; `himark::commands::Form {Desktop, Phone}` store resource + `theme_is_dark`; `theme.toggle/dark/light` pick the form's pair; FFI `himark_set_form(engine, HIMARK_FORM_PHONE)` (ffi/mod.rs) stores the form and re-performs the standing appearance so propagation runs.
- New theme fields: `chat.voice_gutter: bool`, `tree.row_air` (RowStyle::drawer's air — rows are text + 2×air), `history.text_edge: Option<f32>`.
- Swift: `Sources/iOS/ShellTheme.swift` reads the bundled theme-ios JSON (`ink` + a Swift-only `ui.shell` section with scale 3.0, bar/nav heights, insets, ramp roles) and instances the bundled variable Bricolage Grotesque via CoreText axes; `RootView.swift` = word bar + four-word nav (Chat · Changes · History · Files), ZStack of NavigationStacks mounted on first visit, pushes accept DOCUMENT/DIFF/CANVAS; `AppHost.follow(appearance:)` pushes theme.dark/light; iPad keeps the desktop form.

**Why:** theme metrics are physical pixels and the engine ignores the draw scale, so a 3x phone needs its own numbers; keeping the phone's chrome in the same JSON keeps the "never hard-code" law on the Swift side too.

**How to apply:** a metric added to theme.json must be added to both iOS files (the mirror test fails otherwise). Phone-only layout knobs go into the theme, not into Swift. Known gaps vs the artboards: bar subtitles (model · effort · repo, "clean at <hash>", branch), the Changes count, "Find" actions, and a 17pt composer input (shares `chat_prompt` with the 22pt user turn) need FFI/style work that doesn't exist yet. See [[theme-metrics-physical-pixels]], [[theme-is-open-keyed-parts]], [[typographic-redesign-oct-2026]].
