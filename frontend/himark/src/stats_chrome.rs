// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba};
use serde::Deserialize;

impl StatsChrome {
    pub const KEY: Key<StatsChrome> = Key::new("stats");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct StatsChrome {
    pub background: Rgba,
    pub text: Rgba,
    pub width: Pt,
    pub height: Pt,
    pub radius: Pt,
    pub top: Pt,
    pub right_margin: Pt,
    pub pad_x: Pt,
    pub first_baseline: Pt,
    pub line_height: Pt,
    pub font_size: Pt,
}

impl Default for StatsChrome {
    fn default() -> Self {
        Self {
            background: Rgba(Color::new(0xff151518)),
            text: Rgba(Color::new(0xff8a8781)),
            width: Pt(59.0),
            height: Pt(33.0),
            radius: Pt(4.0),
            top: Pt(7.0),
            right_margin: Pt(7.0),
            pad_x: Pt(5.0),
            first_baseline: Pt(9.5),
            line_height: Pt(9.5),
            font_size: Pt(7.5),
        }
    }
}
