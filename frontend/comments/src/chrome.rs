// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba};
use serde::Deserialize;

impl CommentChrome {
    pub const KEY: Key<CommentChrome> = Key::new("comment");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct CommentChrome {
    pub surface: Rgba,
    pub border: Rgba,
    pub cross: Rgba,

    pub pad: Pt,

    pub close_size: Pt,

    pub min_editor_height: Pt,
    pub radius: Pt,
}

impl Default for CommentChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            surface: Rgba(Color::new(0xff0d0d0f)),
            border: Rgba(Color::new(0xff222226)),
            cross: Rgba(Color::new(0xd8a5b3dd)),
            pad: Pt(8.0),
            close_size: Pt(12.0),
            min_editor_height: Pt(20.0),
            radius: Pt(5.0),
        }
    }
}
