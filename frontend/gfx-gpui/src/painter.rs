// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! `gfx::Painter` over gpui — the first non-skia backend. Quads,
//! glyphs, paths and images map onto gpui's scene primitives; the
//! save/restore stream the widget tree speaks becomes an affine
//! matrix and one intersected clip rect per draw call (the app only
//! ever clips to rects, so a `ContentMask` carries the whole stack).
//!
//! Known v1 degradations, all cosmetic: faux-italic skew leaves
//! glyphs upright (positions still shear), stroked shapes draw as
//! inside borders rather than skia's centered strokes, and
//! `draw_str` shapes through gpui's text system, whose advances may
//! drift a pixel from the skia metrics the caller measured with.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    fill, point, px, quad, App, BorderStyle, Bounds, BoxShadow, ContentMask, Corners, Edges,
    FontId, Hsla, Pixels, Point, SharedString, TextRun, Window,
};

use crate::faces::{self, color};
use gfx::Transform;

/// Backend state that outlives a frame: resolved faces, keyed by
/// gfx's ids, owned by the root view.
#[derive(Default)]
pub struct PainterCaches {
    fonts: HashMap<gfx::FaceId, FontId>,
}

/// Borrows its window for the frame — `Canvas<'a>` carries the
/// lifetime, so the coercion is safe Rust. The `Painter` trait
/// paints through `&self`, so the `&mut` sides sit in `RefCell`s:
/// validity is the borrow checker's, exclusivity is the cell's —
/// a nested reborrow is a panic, never aliasing UB.
pub struct GpuiPainter<'a> {
    window: RefCell<&'a mut Window>,
    cx: RefCell<&'a mut App>,
    /// The canvas element's origin — local (0,0) in window space.
    origin: Point<Pixels>,
    /// Device pixels per logical pixel: the engine speaks device,
    /// gpui speaks logical.
    scale: f32,
    caches: Rc<RefCell<PainterCaches>>,
    transform: Transform,
}

impl<'a> GpuiPainter<'a> {
    pub fn new(
        window: &'a mut Window,
        cx: &'a mut App,
        origin: Point<Pixels>,
        scale: f32,
        caches: Rc<RefCell<PainterCaches>>,
    ) -> Self {
        Self {
            window: RefCell::new(window),
            cx: RefCell::new(cx),
            origin,
            scale,
            caches,
            transform: Transform::new(),
        }
    }

    /// One checked reborrow per method scope; a nested one panics.
    fn window(&self) -> std::cell::RefMut<'_, &'a mut Window> {
        self.window.borrow_mut()
    }

    fn app(&self) -> std::cell::RefMut<'_, &'a mut App> {
        self.cx.borrow_mut()
    }

    /// A local device-pixel point to window-logical.
    fn to_window(&self, at: gfx::Point<gfx::Px>) -> Point<Pixels> {
        let (dx, dy) = self.transform.point(at.x.0, at.y.0);
        point(
            self.origin.x + px(dx / self.scale),
            self.origin.y + px(dy / self.scale),
        )
    }

    /// A local rect to window-logical bounds — the matrix must be
    /// axis-aligned; under rotation or skew callers go through
    /// paths instead.
    fn to_bounds(&self, rect: gfx::Rect<gfx::Px>) -> Bounds<Pixels> {
        let top_left = self.to_window(gfx::Point::new(rect.left, rect.top));
        let bottom_right = self.to_window(gfx::Point::new(rect.right, rect.bottom));
        Bounds {
            origin: top_left,
            size: gpui::Size {
                width: bottom_right.x - top_left.x,
                height: bottom_right.y - top_left.y,
            },
        }
    }

    /// Widths, radii, font sizes: device-local scalar to logical.
    fn to_len(&self, length: gfx::Px) -> Pixels {
        px(length.0 * self.transform.magnitude() / self.scale)
    }

    /// The clip, device pixels to window-logical.
    fn clip(&self) -> Option<Bounds<Pixels>> {
        let clip = self.transform.clip()?;
        let logical = |x: gfx::Px, y: gfx::Px| {
            point(
                self.origin.x + px(x.0 / self.scale),
                self.origin.y + px(y.0 / self.scale),
            )
        };
        Some(Bounds::from_corners(
            logical(clip.left, clip.top),
            logical(clip.right, clip.bottom),
        ))
    }

    fn with_mask(&self, paint: impl FnOnce(&mut Window)) {
        let clip = self.clip();
        let mut window = self.window();
        let window: &mut Window = &mut window;
        match clip {
            Some(bounds) => {
                window.with_content_mask(Some(ContentMask { bounds }), |window| paint(window))
            }
            None => paint(window),
        }
    }

    /// Fill vs stroke, straight off the paint. A stroke becomes a
    /// border on the quad, outset by half the width to approximate
    /// skia's centered stroke.
    fn paint_quad_styled(
        &self,
        rect: gfx::Rect<gfx::Px>,
        rx: gfx::Px,
        ry: gfx::Px,
        paint: &gfx::Paint,
    ) {
        if !self.transform.axis_aligned() {
            self.draw_round_rect_as_path(rect, rx.max(ry), paint);
            return;
        }
        let fill_color = color(paint.color());
        let radius = self.to_len(rx.max(ry));
        let quad = match paint.style() {
            gfx::PaintStyle::Fill | gfx::PaintStyle::StrokeAndFill => quad(
                self.to_bounds(rect),
                Corners::all(radius),
                fill_color,
                Edges::all(px(0.0)),
                Hsla::transparent_black(),
                BorderStyle::Solid,
            ),
            gfx::PaintStyle::Stroke => {
                let width = self.to_len(paint.stroke_width().max(gfx::Px(1.0)));
                let mut bounds = self.to_bounds(rect);
                let half = width * 0.5;
                bounds.origin.x -= half;
                bounds.origin.y -= half;
                bounds.size.width += width;
                bounds.size.height += width;
                quad(
                    bounds,
                    Corners::all(radius + half),
                    Hsla::transparent_black(),
                    Edges::all(width),
                    fill_color,
                    BorderStyle::Solid,
                )
            }
        };
        self.with_mask(move |window| window.paint_quad(quad));
    }

    fn draw_round_rect_as_path(
        &self,
        rect: gfx::Rect<gfx::Px>,
        radius: gfx::Px,
        paint: &gfx::Paint,
    ) {
        // The rotated-rect road: good enough for the one spinning
        // chevron and any future rotated chrome — corners square
        // off when a radius meets a rotation.
        let _ = radius;
        let mut builder = self.path_builder(paint);
        builder.move_to(self.to_window(gfx::Point::new(rect.left, rect.top)));
        builder.line_to(self.to_window(gfx::Point::new(rect.right, rect.top)));
        builder.line_to(self.to_window(gfx::Point::new(rect.right, rect.bottom)));
        builder.line_to(self.to_window(gfx::Point::new(rect.left, rect.bottom)));
        builder.close();
        self.paint_built(builder, paint);
    }

    fn path_builder(&self, paint: &gfx::Paint) -> gpui::PathBuilder {
        match paint.style() {
            gfx::PaintStyle::Stroke => {
                gpui::PathBuilder::stroke(self.to_len(paint.stroke_width().max(gfx::Px(1.0))))
            }
            _ => gpui::PathBuilder::fill(),
        }
    }

    fn paint_built(&self, builder: gpui::PathBuilder, paint: &gfx::Paint) {
        if let Ok(path) = builder.build() {
            let fill_color = color(paint.color());
            self.with_mask(move |window| window.paint_path(path, fill_color));
        }
    }

    fn font_id(&self, face: gfx::FaceId) -> FontId {
        if let Some(hit) = self.caches.borrow().fonts.get(&face) {
            return *hit;
        }
        let (bytes, font) = faces::font(face);
        let app = self.app();
        let text_system = app.text_system();
        if let Err(error) = text_system.add_fonts(vec![std::borrow::Cow::Owned(bytes)]) {
            eprintln!("[himark-gpui] add_fonts({}): {error}", font.family);
        }
        let id = text_system.resolve_font(&font);
        self.caches.borrow_mut().fonts.insert(face, id);
        id
    }
}

impl gfx::Painter for GpuiPainter<'_> {
    fn save(&self) {
        self.transform.save();
    }

    fn restore(&self) {
        self.transform.restore();
    }

    fn translate(&self, dx: gfx::Px, dy: gfx::Px) {
        self.transform.translate(dx, dy);
    }

    fn scale(&self, sx: f32, sy: f32) {
        self.transform.scale(sx, sy);
    }

    fn skew(&self, sx: f32, sy: f32) {
        self.transform.skew(sx, sy);
    }

    fn rotate(&self, degrees: f32, pivot: Option<gfx::Point<gfx::Px>>) {
        self.transform.rotate(degrees, pivot);
    }

    fn clip_rect(&self, rect: gfx::Rect<gfx::Px>, _anti_alias: bool) {
        self.transform.clip_rect(rect);
    }

    fn local_clip_bounds(&self) -> Option<gfx::Rect<gfx::Px>> {
        self.transform.local_clip_bounds()
    }

    fn base_layer_size(&self) -> gfx::Size<gfx::Px> {
        let window = self.window();
        let size = window.viewport_size();
        gfx::Size::new(
            gfx::Px(f32::from(size.width) * self.scale),
            gfx::Px(f32::from(size.height) * self.scale),
        )
    }

    fn device_scale(&self) -> f32 {
        self.transform.magnitude() // local → device px
    }

    fn clear(&self, color_value: gfx::Color) {
        let window_bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: self.window().viewport_size(),
        };
        let quad = fill(window_bounds, color(color_value));
        self.with_mask(move |window| window.paint_quad(quad));
    }

    fn draw_rect(&self, rect: gfx::Rect<gfx::Px>, paint: &gfx::Paint) {
        self.paint_quad_styled(rect, gfx::Px::ZERO, gfx::Px::ZERO, paint);
    }

    fn draw_round_rect(
        &self,
        rect: gfx::Rect<gfx::Px>,
        rx: gfx::Px,
        ry: gfx::Px,
        paint: &gfx::Paint,
    ) {
        self.paint_quad_styled(rect, rx, ry, paint);
    }

    fn draw_circle(&self, center: gfx::Point<gfx::Px>, radius: gfx::Px, paint: &gfx::Paint) {
        let rect = gfx::Rect::new(
            center.x - radius,
            center.y - radius,
            center.x + radius,
            center.y + radius,
        );
        self.paint_quad_styled(rect, radius, radius, paint);
    }

    fn draw_line(&self, from: gfx::Point<gfx::Px>, to: gfx::Point<gfx::Px>, paint: &gfx::Paint) {
        let mut builder =
            gpui::PathBuilder::stroke(self.to_len(paint.stroke_width().max(gfx::Px(1.0))));
        builder.move_to(self.to_window(from));
        builder.line_to(self.to_window(to));
        self.paint_built(builder, paint);
    }

    fn draw_path(&self, path: &gfx::Path, paint: &gfx::Paint) {
        let mut builder = self.path_builder(paint);
        for verb in path.verbs() {
            match *verb {
                gfx::path::Verb::Move(to) => {
                    builder.move_to(self.to_window(to));
                }
                gfx::path::Verb::Line(to) => {
                    builder.line_to(self.to_window(to));
                }
                gfx::path::Verb::Quad(control, to) => {
                    builder.curve_to(self.to_window(to), self.to_window(control));
                }
                gfx::path::Verb::Cubic(first, second, to) => {
                    builder.cubic_bezier_to(
                        self.to_window(to),
                        self.to_window(first),
                        self.to_window(second),
                    );
                }
                gfx::path::Verb::Close => builder.close(),
            }
        }
        self.paint_built(builder, paint);
    }

    fn draw_text_blob(
        &self,
        blob: &gfx::TextBlob,
        origin: gfx::Point<gfx::Px>,
        paint: &gfx::Paint,
    ) {
        let glyph_color = color(paint.color());
        for run in blob.runs() {
            let font_id = self.font_id(run.face);
            let font_size = self.to_len(gfx::Px(run.size));
            for (glyph, position) in &run.glyphs {
                let at = self.to_window(origin + *position);
                let clip = self.clip();
                let mut window = self.window();
                let window: &mut Window = &mut window;
                let paint_one = |window: &mut Window| {
                    let glyph = gpui::GlyphId(*glyph as u32);
                    if window
                        .paint_glyph(at, font_id, glyph, font_size, glyph_color)
                        .is_err()
                    {
                        let _ = window.paint_emoji(at, font_id, glyph, font_size);
                    }
                };
                match clip {
                    Some(bounds) => {
                        window.with_content_mask(Some(ContentMask { bounds }), paint_one)
                    }
                    None => paint_one(window),
                }
            }
        }
    }

    fn draw_str(
        &self,
        text: &str,
        origin: gfx::Point<gfx::Px>,
        font: &gfx::Font<gfx::Px>,
        paint: &gfx::Paint,
    ) {
        if text.is_empty() {
            return;
        }
        let typeface = font.typeface();
        let gpui_font = gpui::Font {
            family: SharedString::from(typeface.family_name()),
            features: Default::default(),
            fallbacks: None,
            weight: gpui::FontWeight(typeface.weight()),
            style: Default::default(),
        };
        let font_size = self.to_len(font.size());
        let run = TextRun {
            len: text.len(),
            font: gpui_font,
            color: color(paint.color()),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shared: SharedString = SharedString::from(text.to_string());
        let shaped = self
            .window()
            .text_system()
            .shape_line(shared, font_size, &[run], None);

        // `origin` is the BASELINE; gpui's line paint wants the top
        // of a line box. With the box exactly ascent+descent tall,
        // the baseline lands ascent below the top.
        let ascent = shaped.ascent;
        let descent = shaped.descent;
        let at = self.to_window(origin);
        let top = point(at.x, at.y - ascent);
        let clip = self.clip();
        let mut window = self.window();
        let window: &mut Window = &mut window;
        let mut cx = self.app();
        let cx: &mut App = &mut cx;
        match clip {
            Some(bounds) => {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let _ = shaped.paint(
                        top,
                        ascent + descent,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                });
            }
            None => {
                let _ = shaped.paint(
                    top,
                    ascent + descent,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }

    fn draw_image(
        &self,
        image: &gfx::Image,
        origin: gfx::Point<gfx::Px>,
        sampling: gfx::Sampling,
        paint: &gfx::Paint,
    ) {
        let rect = gfx::Rect::from_xywh(
            origin.x,
            origin.y,
            gfx::Px(image.width() as f32),
            gfx::Px(image.height() as f32),
        );
        self.draw_image_rect(image, rect, sampling, paint);
    }

    fn draw_image_rect(
        &self,
        image: &gfx::Image,
        dst: gfx::Rect<gfx::Px>,
        _sampling: gfx::Sampling,
        _paint: &gfx::Paint,
    ) {
        let Some(rendered) = faces::render_image(image) else {
            return;
        };
        let bounds = self.to_bounds(dst);
        self.with_mask(move |window| {
            let _ = window.paint_image(bounds, bounds, Corners::default(), rendered, 0, false);
        });
    }

    fn draw_blurred_round_rect(
        &self,
        rect: gfx::Rect<gfx::Px>,
        rx: gfx::Px,
        _ry: gfx::Px,
        sigma: gfx::Px,
        c: gfx::Color,
    ) {
        let bounds = self.to_bounds(rect);
        let radius = self.to_len(rx);
        // A CSS blur radius is twice the gaussian's sigma.
        let shadow = BoxShadow {
            color: color(c),
            offset: point(px(0.0), px(0.0)),
            blur_radius: self.to_len(sigma * 2.0),
            spread_radius: px(0.0),
            inset: false,
        };
        self.with_mask(move |window| {
            window.paint_drop_shadows(bounds, Corners::all(radius), &[shadow]);
        });
    }
}
