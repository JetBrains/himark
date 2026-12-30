---
name: libghostty-vt-terminal-candidate
description: Oct 30 2026 — terminals crate rebuilt on libghostty-vt (herdr-app pattern); where the pieces live, what's deferred
metadata:
  node_type: memory
  type: project
  originSessionId: 88d538b2-0d12-4e81-81e4-b7d6cbbfdffb
  modified: 2026-10-30T17:22:51.905Z
---

The terminal was rebuilt on **libghostty-vt** (landed as working tree Oct 30 2026, herdr-app's pattern; `~/Projects/herdr-app` is the reference): `vendor/ghostty` submodule pinned to herdr's commit 291fd050, `vendor/ghostty-sys` (bindgen + `zig build -Demit-lib-vt`, **Zig 0.16.0 pinned in `vendor/ghostty-sys/zig_toolchain.rs`: build.rs takes `ZIG`, else a matching PATH zig, else downloads the official release into the user cache (`~/Library/Caches/himark/zig` on mac) and verifies its sha256; Homebrew `zig` is 0.17 and ghostty rejects it, added Oct 30 2026**, zig_target map covers mac/linux/windows/iOS/wasm32-emscripten→freestanding), `frontend/terminals/src/vt.rs` safe wrapper (Arc rows for cross-thread frames, `unsafe impl Send` justified by Session's mutex), Session pumps replies/title after every vt touch. Full libghostty (the renderer) stays out — it owns its GPU surface; the pane still paints Skia.

Gained over alacritty: mouse reporting (encoder `setopt_from_terminal`), ghostty-native selection gestures + copy, kitty keyboard protocol, bracketed paste, modifier CSI keys, bold/italic/underline/strike/faint, DECSCUSR cursor shapes, damage-cached rows, synchronized output (mode 2026), in-band resize reports (2048). Theme part gained `selection` (all four theme JSONs updated). CI: tests.yml/build.yml install Zig via mlugg/setup-zig and check out submodules.

Painter gotcha: ghostty blank cells have EMPTY text (alacritty had ' '), and wide heads cover their tails — runs must pad a space per blank cell and skip tails or text collapses ("cargotest—pterminal" bug, caught by the `HIMARK_SHOT` screenshot test in himark's terminal_tests).

Deferred follow-ups: kitty graphics images (placeholder cells already blanked), OSC 8/URL link hover+open, OSC 52 clipboard-write surfacing. Related: [[fix-exactly-the-fault-not-the-architecture]], [[theme-is-open-keyed-parts]].
