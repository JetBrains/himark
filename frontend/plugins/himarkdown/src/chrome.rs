// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba};
use serde::Deserialize;

impl TableChrome {
    pub const KEY: Key<TableChrome> = Key::new("table");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct TableChrome {
    pub grid: Rgba,
    pub grid_strong: Rgba,

    pub thickness: Pt,
    pub cell_pad_x: Pt,
    pub cell_pad_y: Pt,

    pub column_floor: Pt,

    pub column_cap: f32,

    pub quantum: Pt,

    pub fallback_width: Pt,

    pub row_floor: Pt,
    pub control_size: Pt,
    pub control_fill: Rgba,
    pub control_glyph: Rgba,
    pub control_remove: Rgba,
}

impl Default for TableChrome {
    fn default() -> Self {
        Self {
            grid: Rgba(Color::new(0x12667a9c)),
            grid_strong: Rgba(Color::new(0x42565f89)),
            thickness: Pt(0.5),
            cell_pad_x: Pt(5.0),
            cell_pad_y: Pt(3.0),
            column_floor: Pt(18.0),
            column_cap: 0.6,
            quantum: Pt(4.0),
            fallback_width: Pt(450.0),
            row_floor: Pt(20.0),
            control_size: Pt(12.0),
            control_fill: Rgba(Color::new(0xff0a0a10)),
            control_glyph: Rgba(Color::new(0xff5ca9ff)),
            control_remove: Rgba(Color::new(0xe0876b75)),
        }
    }
}

impl CheckboxChrome {
    pub const KEY: Key<CheckboxChrome> = Key::new("checkbox");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct CheckboxChrome {
    pub size: Pt,
    pub radius: Pt,
    pub stroke: Pt,
    pub border: Rgba,
    pub fill: Rgba,
    pub check: Rgba,
}

impl Default for CheckboxChrome {
    fn default() -> Self {
        Self {
            size: Pt(13.0),
            radius: Pt(3.5),
            stroke: Pt(1.0),
            border: Rgba(Color::new(0xff8a8781)),
            fill: Rgba(Color::new(0xfff2b544)),
            check: Rgba(Color::new(0xff0d0d0f)),
        }
    }
}
