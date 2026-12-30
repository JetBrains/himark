---
name: skia-removed-gpui-everywhere
description: "Nov 19 2026 — skia is gone from the tree; desktop/iOS/web all draw through gpui's renderers, tests raster on gfx-raster (tiny-skia)"
metadata:
  type: project
---

Nov 18–19 2026, branch `gpui-0.3` (9 commits, 61fba72d..6607f247, unpushed when written). The user decided skia was the backend not needed; state after:

- **Desktop (macOS/Linux):** gpui shell, `apps/desktop` (package `himark-desktop`, NOT `-p desktop` — that is the connector lib; checking the wrong one left the app uncompiled after the bump). `apps/desktop/bundle.sh` builds `target/bundle/himark-macOS.app` (binary + agent host + Resources/web); CI ships it. The Swift AppKit app is deleted.
- **iOS:** Swift shell stays; bridges draw via `gpui_apple::MetalRenderer::from_layer` over the view's CAMetalLayer. `himark-ffi` feature `metal-shell`, `surface.rs`: `himark_render_context_create` (text system + buffer pool, owned by Swift `HimarkEngine.renderContext` — the user rejected a `static`/`thread_local` there) and `himark_surface_*`. `gpui_ios` is whole-app only, unusable for embedded views.
- **Web:** emscripten kept; `gpui_wgpu` over wgpu GLES/EGL (WebGL2). Three vendored crates under `[patch.crates-io]`: `gpui-pre-wgpu` (adds `WgpuContext::new_emscripten`), `glow` and `wgpu-hal` (manifest-only, gate web-sys off emscripten). Two EGL 1.5 link-only stubs in `apps/web/src/main.rs`. Re-vendor on every gpui/wgpu bump.
- **Painters:** `gfx-gpui` has `GpuiPainter` (in a gpui window) and `ScenePainter` (straight into `gpui::Scene`, device px); `gfx::Transform` holds the shared save/restore+clip state.
- **Tests:** `gfx-raster` (tiny-skia + skrifa outline masks; `Surface`/`Snapshot`; state persists across `canvas()` calls; no color glyphs). `gfx-skia` and `vendor/skia-bindings` deleted.

Known gaps: gpui's CoreText text system refuses faces with no 'm' glyph (symbol fonts → missing glyphs on desktop+iOS); web has no CJK/emoji font bundled; `MetalRenderer::draw` cannot report a starved drawable; one glyph atlas per iOS bridge view. Headless web test rig lived in /tmp (serve with COOP/COEP headers, drive Chrome over CDP).

Supersedes the skia parts of [[skia-surface-is-tiny]] and [[gpui-shell-first-backend]].
