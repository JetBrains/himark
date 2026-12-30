---
name: web-input-is-the-text-seat-and-synthesized-scroll
description: "Nov 5 2026 web shell input architecture — hidden-input text seat (clipboard/IME/keyboard), touch pan→Event::Scroll with shell fling; serving-root gotcha."
metadata:
  node_type: memory
  type: project
  originSessionId: 07f5377d-7ab2-4e81-8fd0-e1d638df7dff
  modified: 2026-11-05T21:26:21.619Z
---

The web shell's input (Nov 5 2026, commits 424a766f/5b6ed4bb): one hidden always-focused `#input` textarea in index.html is the TEXT SEAT — copy/cut/paste DOM events, IME composition and the soft keyboard all address the focused editable; handlers call synchronously into `#[no_mangle]` doors (`himark_clipboard_take/paste`, `himark_text_input`, `himark_ime_set/commit` — listed in both build scripts' EXPORTED_FUNCTIONS, MAIN_MODULE=2 strips unlisted). A one-space sentinel stays selected so copy/cut always fire; keydown yields ⌘C/X/V and keyCode-229 to the browser. The soft keyboard follows `with_ime_client(..).is_some()` (iOS's has_text_focus probe) after each input event, flipping only `inputmode` so clipboard focus never moves. Touch: taps stay the browser's synthetic mouse events; a pan past 8-CSS-px slop becomes `Event::Scroll` anchored at the FIRST touch point (dispatch is the hit test — the anchor keeps the gesture-owner lock on the surface the finger landed on), with a shell-side fling (velocity window at lift, ×0.998/ms decay, caught taps never click). `&trace` in the URL arms IMBA_TRACE_SCROLL.

**Why:** mobile browsers synthesize mouse events for taps only; clipboard/IME/keyboard exist only for a focused editable; navigator.clipboard.readText is permission-gated where the paste event is not.

**How to apply:** new JS→wasm calls need the EXPORTED_FUNCTIONS listing in BOTH apps/web/tools/{build,debug}-web.sh. Gotcha that cost an hour: "share over http" serves the agent-host's exe-adjacent web root — for the app-spawned host that's the APP BUNDLE's `Contents/Resources/web`, baked at app build; `build-web.sh` only refreshes `target/web`. Rsync into the bundle (files are read per request, no restart) or set HIMARK_WEB_ROOT in the app's environment. Postponed: imba-aware tap-at-caret keyboard dismissal on touch forms, pinch. See [[tail-follow-reads-the-hand-at-the-clock]], [[apple-overlays-are-in-window-layers]].
