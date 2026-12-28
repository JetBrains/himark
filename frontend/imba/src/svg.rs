// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, Mutex, OnceLock};

use gfx::{Canvas, Pt, Rect, Size};

use crate::{
    arena::Arena, constraints::Constraints, store::Store, thunk_ext::ThunkExt, ui::UiCtx, View,
};

fn fontdb() -> &'static Arc<resvg::usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTDB.get_or_init(|| {
        let mut database = resvg::usvg::fontdb::Database::new();
        database.load_system_fonts();
        Arc::new(database)
    })
}

pub struct SvgView {
    svg: Arc<str>,
    intrinsic: Size,

    scale_limit: f32,

    raster: Mutex<Option<(f32, gfx::Image)>>,
}

impl Clone for SvgView {
    fn clone(&self) -> Self {
        Self {
            svg: self.svg.clone(),
            intrinsic: self.intrinsic,
            scale_limit: self.scale_limit,
            raster: Mutex::new(None),
        }
    }
}

#[derive(Clone)]
pub enum SvgCommand {}

impl std::fmt::Display for SvgCommand {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

impl SvgView {
    pub fn new(svg: impl Into<Arc<str>>, intrinsic: Size) -> Self {
        Self {
            svg: svg.into(),
            intrinsic,
            scale_limit: 1.0,
            raster: Mutex::new(None),
        }
    }

    pub fn with_scale_limit(mut self, limit: f32) -> Self {
        self.scale_limit = limit.max(0.1);
        self
    }

    pub fn svg(&self) -> &str {
        &self.svg
    }

    pub fn intrinsic(&self) -> Size {
        self.intrinsic
    }

    pub fn scaled(&self, width: Pt) -> Size {
        let scale = self.scale(width);
        Size::new(self.intrinsic.width * scale, self.intrinsic.height * scale)
    }

    fn scale(&self, width: Pt) -> f32 {
        (width.max(Pt(0.5)) / self.intrinsic.width.max(Pt(0.5))).min(self.scale_limit)
    }

    pub fn paint(&self, canvas: &Canvas<'_>, grid: gfx::Grid, rect: Rect) {
        let device_scale = canvas.device_scale().max(0.5);
        let target = grid.rect(rect);

        // Pixels of raster per point of the drawing.
        let raster_scale = self.scale(rect.width()) * grid.density.0 * device_scale;

        let mut cell = self.raster.lock().expect("svg raster cell");
        let stale = match cell.as_ref() {
            Some((cached, _)) => (cached - raster_scale).abs() > 0.01,
            None => true,
        };
        if stale {
            *cell = self
                .rasterize(raster_scale)
                .map(|image| (raster_scale, image));
        }
        let Some((_, image)) = cell.as_ref() else {
            return;
        };

        let paint = gfx::Paint::default();
        canvas.draw_image_rect(image, target, gfx::Sampling::Linear, &paint);
    }

    fn rasterize(&self, scale: f32) -> Option<gfx::Image> {
        let options = resvg::usvg::Options {
            fontdb: Arc::clone(fontdb()),
            ..Default::default()
        };
        let tree = resvg::usvg::Tree::from_str(&self.svg, &options).ok()?;
        let width = (self.intrinsic.width.0 * scale).ceil().max(1.0) as u32;
        let height = (self.intrinsic.height.0 * scale).ceil().max(1.0) as u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;

        let size = tree.size();
        let transform = resvg::tiny_skia::Transform::from_scale(
            width as f32 / size.width().max(1.0),
            height as f32 / size.height().max(1.0),
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());

        gfx::Image::from_rgba8(width, height, true, pixmap.take())
    }

    pub fn intrinsic_size(svg: &str) -> Option<Size> {
        let root_end = svg.find('>')?;
        let root = &svg[..root_end];
        let attr = |name: &str| -> Option<String> {
            let at = root.find(&format!("{name}=\""))?;
            let rest = &root[at + name.len() + 2..];
            let end = rest.find('"')?;
            Some(rest[..end].to_owned())
        };
        let absolute =
            |name: &str| -> Option<f32> { attr(name)?.trim_end_matches("px").parse().ok() };
        if let (Some(width), Some(height)) = (absolute("width"), absolute("height")) {
            return Some(Size::new(Pt(width), Pt(height)));
        }
        let view_box = attr("viewBox")?;
        let mut parts = view_box.split_whitespace().skip(2);
        let width: f32 = parts.next()?.parse().ok()?;
        let height: f32 = parts.next()?.parse().ok()?;
        Some(Size::new(Pt(width), Pt(height)))
    }
}

impl View for SvgView {
    type Command = SvgCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        command: Self::Command,
        _fx: &mut crate::effect::Effects<'_, Self::Command>,
    ) {
        match command {}
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        _store: &'a Store,
        _ui: &'a UiCtx,
    ) -> impl crate::layout::Layout<'a, Self::Command> + crate::layout::LayoutValue + 'a {
        Scaled(self)
    }
}

/// The view's one layout, reified: width-scaled box, self-painting.
struct Scaled<'a>(&'a SvgView);

impl crate::layout::LayoutValue for Scaled<'_> {}

impl<'a> crate::layout::Layout<'a, SvgCommand> for Scaled<'a> {
    type Thunk = crate::ThunkBox<'a, SvgCommand>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> crate::ThunkBox<'a, SvgCommand> {
        let view = self.0;
        let size = view.scaled(constraints.max.width);
        crate::ThunkBox::new(
            arena,
            crate::leaf::leaf(size.width, size.height)
                .paint_instead(move |_, canvas, grid, rect| view.paint(canvas, grid, rect)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gfx::Painter as _;

    #[test]
    fn css_styled_svg_paints_its_colors() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
            <style>.box { fill: #ff0000; }</style>
            <rect class="box" x="0" y="0" width="40" height="20"/>
        </svg>"##;
        let view = SvgView::new(svg, Size::new(Pt(40.0), Pt(20.0)));
        let mut surface = gfx_raster::raster_tuple((40, 20)).expect("surface");
        let canvas = &surface.canvas();
        canvas.clear(gfx::Color::WHITE);
        // The 40x20 pixel surface at density 2 is 20x10 points.
        let grid = gfx::Grid {
            density: gfx::Density(2.0),
            origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
        };
        view.paint(canvas, grid, Rect::from_wh(Pt(20.0), Pt(10.0)));
        let (width, _, pixels) = surface.rgba();
        let at = ((10 * width + 20) * 4) as usize;
        let (r, g, b) = (pixels[at], pixels[at + 1], pixels[at + 2]);
        assert!(
            r > 200 && g < 60 && b < 60,
            "the class-styled rect paints red: ({r},{g},{b})"
        );
    }

    #[test]
    fn intrinsic_size_reads_absolute_and_viewbox_roots() {
        assert_eq!(
            SvgView::intrinsic_size(r#"<svg width="120" height="60">"#),
            Some(Size::new(Pt(120.0), Pt(60.0)))
        );

        assert_eq!(
            SvgView::intrinsic_size(r#"<svg width="100%" viewBox="0 0 115.19 190">"#),
            Some(Size::new(Pt(115.19), Pt(190.0)))
        );
        assert_eq!(SvgView::intrinsic_size(r#"<svg width="100%">"#), None);
    }
}

#[cfg(test)]
mod raster_tests {
    use super::*;

    /// The SVG road paints INK, not just a background. A silently
    /// empty raster is this road's failure mode — resvg renders
    /// nothing for a tree it cannot resolve, and the diagram turns
    /// into a blank card without a single error.
    #[test]
    fn an_svg_rasterizes_its_ink() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">
            <rect x="0" y="0" width="40" height="20" fill="#ffffff"/>
            <circle cx="10" cy="10" r="6" fill="#9370db"/>
            <path d="M20 10 L36 10" stroke="#333333" stroke-width="2"/>
        </svg>"##;
        let intrinsic = SvgView::intrinsic_size(svg).expect("the viewBox gives the size");
        assert_eq!(intrinsic, Size::new(Pt(40.0), Pt(20.0)));

        let view = SvgView::new(svg, intrinsic);
        let image = view.rasterize(2.0).expect("the svg rasterizes");
        assert_eq!((image.width(), image.height()), (80, 40));

        let bytes = image.pixels();
        let mut purple = 0usize;
        let mut stroke = 0usize;
        for px in bytes.chunks(4) {
            if px[0] > 0x80 && px[0] < 0xb0 && px[1] > 0x60 && px[1] < 0x90 && px[2] > 0xc0 {
                purple += 1;
            }
            if px[0] < 0x50 && px[1] < 0x50 && px[2] < 0x50 && px[3] > 0x80 {
                stroke += 1;
            }
        }
        assert!(purple > 100, "the filled circle inks: {purple} px");
        assert!(stroke > 20, "the stroked path inks: {stroke} px");
    }
}
