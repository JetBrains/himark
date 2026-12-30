---
name: gpui-shell-first-backend
description: "Oct 31 2026 himark-gpui shell — first non-skia gfx::Painter backend; gotchas (dyn-alias 'static, GlyphId transmute, runtime_shaders) and open items"
metadata:
  node_type: memory
  type: project
  originSessionId: 8f28bfb8-6c76-4e81-81e0-41b6c5afffff
  modified: 2026-10-31T14:41:05.223Z
---

Oct 31 2026 (uncommitted): the gpui shell meant to replace himark-winit on Linux/Windows, settled as THREE layers after user steering:
- `frontend/imba-gpui` — pure bridge, knows ONLY imba+gpui: GpuiPainter (gfx::Painter over gpui), `events` (keystroke→imba Key, modifiers, cursor style, device points), font instancing.
- `frontend/himark-gpui` — adapts the BRIDGES from Himark's public api to gpui, mirroring himark-macOS 1:1: `Engine` = HimarkEngine.swift twin (production boot, effect Worker thread, drain pump notifying every mounted view), `BridgeView` = HimarkBridgeView (one bridge = one gpui view; events as native imba Events via app.dispatch_timed/dispatch_pointed with WindowId — NO u32 masks; clipboard via app.with_clipboard_client; scroll + draw stay on the ENGINE road because the coalescer is machinery, not marshaling), `window_bridge()` = the degenerate root case (bridge raw == window raw today).
- `apps/himark-gpui-app` — ~50-line bin: autostart, Engine::boot, one window, mount BridgeView.
Verified: builds, launches, first frame 2400x1600@2x, agent-host sessions mint. Swift-side template files: apps/himark-apple/Sources/macOS/{HimarkBridgeView,HimarkView,OverlayHostView,main}.swift.

Enablers added to gfx that day: own `gfx::TextBlob` (glyph runs + FaceId registry + skia twin built at shape time — atlas stability kept; build_blobs in imba/shape.rs emits both), and `draw_blurred_round_rect` trait method (sheets ported off MaskFilter).

Hard-won gotchas:
- `type Canvas = dyn Painter` makes `&Canvas` elaborate as `&(dyn Painter + 'static)` — object-lifetime default passes through a bare alias as 'static. A borrowing painter can't coerce; GpuiPainter holds *mut Window/*mut App (sound: lives inside one paint callback; SAFETY note in painter.rs).
- gpui::GlyphId has no public constructor — painter.rs transmutes (repr(C) u32); gpui pinned `=0.2.2` for this. Upstream PR-worthy.
- gpui build script needs Xcode's Metal Toolchain (missing on this Mac) — the `runtime_shaders` feature avoids it.
- cargo check artifacts ≠ run: first `cargo run` cost 27 min of dep codegen.
- A second himark instance steals `~/.himark/agent-host` from the running app ("taking over … adopting it") — kill test instances promptly.

Font saga (two wrong fixes before the right one): the chrome face (Bricolage Grotesque variable, wght/wdth/opsz) rendered ultra-bold because gpui's mac text system (font-kit over CGFont-from-data) renders a variable font's DEFAULT MASTER outlines — fvar defaults and weight traits are ignored, so metadata patching (fvar defaults + name suffixes) changed nothing. The real fix: hb-subset pins each instance's axes into STATIC outlines (instance.rs; `hb_subset_input_pin_axis_location` declared by hand — the crate's sys misses it), names suffixed per face for uniqueness; unit test chrome_instances_are_static_and_distinct proves no-fvar + distinct glyf. Also fixed that day: set_window_cursor_style is paint-phase-only (panicked+aborted from a mouse-move listener — record shape, apply in canvas paint), and the boot kick (one WorkerMessage::Run after wiring wakes, or the agent-host dial never runs — winit does worker.request_run()).

Open items: user's visual verdict on weights; overlays road (OverlayHostView → bridge_overlays as positioned gpui siblings); stage road (bridge_layout/frame_paint slices); menu commands; IME (EntityInputHandler); window-leave event; faux-italic skew upright; terminal draw_str metrics drift; apps/linux & apps/windows still point at himark_winit::run — switch after parity on those platforms (gpui needs Vulkan on Linux).

Related: [[skia-surface-is-tiny]]

**Perf verdict (Oct 31 2026, release, HIMARK_TRACE_DRAW in HimarkEngine::draw):** skia-Graphite and gpui are equivalent at the median (~1ms engine draw, budget 8.3). Only difference: gpui's cold tail (p99 ~9ms, max 24ms during first scroll — glyph atlas warm-up + full scene rebuild per frame); settles to p99 ~2.2 vs skia ~1.8. User's verdict: "same shit" — backend choice is NOT a perf question.

**Nov 1 2026 — shell lineup settled (7c15f4e6):** himark-winit, apps/linux, apps/windows DELETED (gpui is the one Rust window); the SwiftUI himark-desktop target deleted. Remaining shells: AppKit himark-macOS (Swift, skia Metal, frontend-host staticlib), himark-iOS (UIKit), **apps/macos** (the gpui shell — package and binary renamed from himark-gpui-app; `cargo run -p macos`), web (emscripten). CI: linux/windows jobs gone; mac job still builds the AppKit bundle via build.sh mac.

**Nov 18 2026 — bumped to gpui-pre =0.3.13 (uncommitted that day):** the official `gpui` crate stopped at 0.2.2; `gpui-pre` (huacnlee's weekly crates.io snapshot of zed main, no semver between snapshots) is the dep now, renamed `gpui = { package = "gpui-pre" }`. Platform is a separate crate: `gpui_platform` (gpui-pre-platform, features runtime_shaders + font-kit) lives in himark-gpui, shells start via `himark_gpui::application()` (`Application::new()` is gone). `GlyphId(pub u32)` is public — the transmute is deleted. Needs Rust ≥ ~1.99 (local stable updated to 1.100). In 0.3.x `Scene`/primitives/`PlatformAtlas` are pub and `gpui_wgpu::WgpuRenderer::draw(&Scene)` works without App/Window (checked for ios + wasm32-unknown-unknown; emscripten fails on 2 `SurfaceTarget::Canvas` sites); a `gpui_ios` platform crate exists too. Plan agreed with the user: drop the AppKit shell, move iOS and web off skia onto the gpui renderer; skia stays for pixel-test oracles until ported.

**Nov 19 2026 — iOS draws through gpui's renderer (spike, uncommitted that day, branch gpui-0.3):** `gpui_ios` is whole-app only (owns UIApplicationMain/UIWindow) — unusable for selected views; the usable piece is `gpui_apple` (`MetalRenderer::from_layer(&CAMetalLayer)`, `AppleTextSystem`). gfx-gpui gained `ScenePainter`/`SceneText` (gfx::Painter straight into `gpui::Scene`, device px end to end; shared `transform.rs`/`faces.rs` with the window painter), himark-ffi gained feature `metal-shell` + `surface.rs` (`himark_surface_create/destroy/bridge_draw/frame_paint`), iOS `BridgeView` uses `MetalSurface`. Verified in the iPad simulator (chat renders, 60 fps) and by `gfx-gpui/tests/scene_metal.rs` (offscreen Metal; needs gpui_apple `test-support`). Gotchas: draw_str faces must register by BYTES via `gfx::register_face` (name lookup misses system fallbacks on iOS); `MetalRenderer::draw` cannot report a starved drawable; one glyph atlas per surface. Skia is still LINKED on iOS (build scripts pass `skia-shell,metal-shell`); macOS AppKit shell still on skia. Web next: `gpui_wgpu`, two emscripten `SurfaceTarget::Canvas` sites to patch.
