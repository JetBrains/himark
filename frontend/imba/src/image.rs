// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, Mutex};

use gfx::{Canvas, Pt, Rect, Size};

use crate::{
    arena::Arena, constraints::Constraints, store::Store, thunk_ext::ThunkExt, ui::UiCtx, View,
};

pub struct ImageView {
    bytes: Arc<[u8]>,
    intrinsic: Size,

    decoded: Mutex<Option<gfx::Image>>,
}

impl Clone for ImageView {
    fn clone(&self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            intrinsic: self.intrinsic,
            decoded: Mutex::new(None),
        }
    }
}

impl std::fmt::Debug for ImageView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageView")
            .field("bytes", &self.bytes.len())
            .field("intrinsic", &self.intrinsic)
            .finish()
    }
}

#[derive(Clone)]
pub enum ImageCommand {}

impl std::fmt::Display for ImageCommand {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

impl ImageView {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Option<Self> {
        let bytes = bytes.into();
        let image = decode(&bytes)?;
        // One pixel of the image is laid out as one point, as on the
        // web.
        let intrinsic = Size::new(Pt(image.width() as f32), Pt(image.height() as f32));
        if image.width() < 1 || image.height() < 1 {
            return None;
        }
        Some(Self {
            bytes,
            intrinsic,
            decoded: Mutex::new(Some(image)),
        })
    }

    pub fn intrinsic(&self) -> Size {
        self.intrinsic
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn scaled(&self, width: Pt) -> Size {
        let scale = (width.max(Pt(0.5)) / self.intrinsic.width.max(Pt(0.5))).min(1.0);
        Size::new(
            (self.intrinsic.width * scale).max(Pt(0.5)),
            (self.intrinsic.height * scale).max(Pt(0.5)),
        )
    }

    pub fn paint(&self, canvas: &Canvas<'_>, grid: gfx::Grid, rect: Rect) {
        let mut cell = self.decoded.lock().expect("image decode cell");
        if cell.is_none() {
            *cell = decode(&self.bytes);
        }
        let Some(image) = cell.as_ref() else {
            return;
        };
        let paint = gfx::Paint::default();
        canvas.draw_image_rect(image, grid.rect(rect), gfx::Sampling::Linear, &paint);
    }
}

fn decode(bytes: &[u8]) -> Option<gfx::Image> {
    let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = decoded.dimensions();
    gfx::Image::from_rgba8(width, height, false, decoded.into_raw())
}

impl View for ImageView {
    type Command = ImageCommand;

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
struct Scaled<'a>(&'a ImageView);

impl crate::layout::LayoutValue for Scaled<'_> {}

impl<'a> crate::layout::Layout<'a, ImageCommand> for Scaled<'a> {
    type Thunk = crate::ThunkBox<'a, ImageCommand>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> crate::ThunkBox<'a, ImageCommand> {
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

    fn png() -> Vec<u8> {
        let pixel = image::Rgba([255u8, 0, 0, 255]);
        let raster = image::RgbaImage::from_pixel(2, 1, pixel);
        let mut bytes = std::io::Cursor::new(Vec::new());
        raster
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encoded");
        bytes.into_inner()
    }

    #[test]
    fn encoded_bytes_decode_to_their_intrinsic_size() {
        let view = ImageView::new(png()).expect("decodes");
        assert_eq!(view.intrinsic(), Size::new(Pt(2.0), Pt(1.0)));
    }

    #[test]
    fn junk_bytes_decode_to_nothing() {
        assert!(ImageView::new(b"not an image".to_vec()).is_none());
    }

    #[test]
    fn a_wide_image_scales_down_and_a_narrow_one_does_not() {
        let view = ImageView::new(png()).expect("decodes");
        assert_eq!(view.scaled(Pt(1.0)), Size::new(Pt(1.0), Pt(0.5)), "halved");
        assert_eq!(
            view.scaled(Pt(100.0)),
            Size::new(Pt(2.0), Pt(1.0)),
            "never upscaled"
        );
    }

    #[test]
    fn the_view_paints_its_pixels() {
        let view = ImageView::new(png()).expect("decodes");
        let mut surface = gfx_raster::raster_tuple((2, 1)).expect("surface");
        let canvas = &surface.canvas();
        canvas.clear(gfx::Color::WHITE);
        // A 2x1 pixel surface at density 2 is 1 x 0.5 points.
        let grid = gfx::Grid {
            density: gfx::Density(2.0),
            origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
        };
        view.paint(
            canvas,
            grid,
            Rect::from_xywh(Pt(0.0), Pt(0.0), Pt(1.0), Pt(0.5)),
        );
        let (_, _, pixels) = surface.rgba();
        assert_eq!(&pixels[..3], &[255, 0, 0], "the red pixel painted");
    }
}
