---
name: shells-embed-via-rust-api-not-ffi
description: "Nov 6 2026 user correction; Rust shells must not ride himark_api/ffi — engine serves bridge-views, no u64 handles, no window knowledge in the engine"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 82358239-1907-4e81-8fd8-a6b608afffff
  modified: 2026-11-06T13:00:12.117Z
---

Nov 6 2026, reviewing himark-gpui: the user called the gpui bridge "a pile of hacks" — correctly. `himark_api` is an alias of the himark crate's `ffi` module; himark-gpui twinned HimarkEngine.swift and so binds the C-door god object (`HimarkEngine` at `frontend/himark/src/ffi/mod.rs:72`): raw `u64` handles (`Bridge(pub(crate) u64)`, `Window(u64)`, the `window_bridge` pun `Bridge(window.0)`), `HIMARK_SCROLL_PHASE_*` constants re-derived from gpui's already-typed `TouchPhase`, and `scroll_states`/`stage_wheels` — per-window gesture reconstruction keyed by bare u64 in two different id spaces.

**Why:** the FFI layer exists to serve a stateless C ABI for Swift. In-process Rust shells re-entering it flatten real types to u64 and back (`WindowId::from_raw(self.bridge.0)`), and smear shell-protocol state (gesture streams, clicks, cut-text) onto the engine. The engine must operate at bridge-view level ([[agent-host-one-live-turn]]-era `bridges::Stages` is the normalized surface); windows belong to the workbench ([[newtyped-ids-not-raw-strings]]).

**How to apply:** never build a new shell (himark-rune included) on `himark_api`. The agreed direction: (1) extract a typed Rust embedding API at bridge-view altitude (imba Events in, frames/overlays out, no u64, no windows); (2) re-layer `ffi/mod.rs` as a thin C adapter over it, handles and gesture reconstruction living in the adapter; (3) himark-gpui moves onto the Rust API, gesture state per BridgeView. Do not touch until the user says go.

**Broader directive (same day):** the himark crate itself must not know workbench or windows — measured Nov 6 2026 at 211 `workbench::` refs across 24 files despite shell.rs claiming to be "the only party that knows what a window is". The crate already holds the split: `Himark::bare` (keeper) vs `Himark::new` ("everything window-shaped" — moves out to a shell-composition crate that depends on himark + workbench). Mechanism the code itself plans: window-carrying ShellCommand arms become entity commands addressed over `At`; `bound_window` becomes a bound origin entity. Enforcement = deleting `workbench` from himark's Cargo.toml. Sequence: At-migration → move window-shaped boot/shell.rs/workspace.rs out → cut the dep → ffi as adapter crate → gpui (and rune) shells onto the Rust API. Hard residents: `Windows` is a store resource inside himark's store; registry hooks take window params — those need entity-reshaping first.
