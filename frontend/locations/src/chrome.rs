// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba, TypeRole};
use serde::Deserialize;

/// The Find tab under the side column's tabs (the Find artboard): a
/// caps "FIND IN …" label, the query over a hairline, the counts
/// line, then the results tree — files strong, hits in mono with the
/// match bold and underlined LIVE, the line number dim at the right.
impl FindChrome {
    pub const KEY: Key<FindChrome> = Key::new("find");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct FindChrome {
    pub head_top: Pt,
    /// The query's distance below its caps label.
    pub query_gap: Pt,
    /// The query line's height — the QUERY-SMALL role's line.
    pub query_band: Pt,
    /// The air between the query's line and its rule.
    pub query_pad_bottom: Pt,
    pub query_rule: Rgba,
    /// The counts line's distance below the rule.
    pub options_top: Pt,
    /// The counts line's words ("in", "files").
    pub options: TypeRole,
    /// The counts' own weight — the numbers lead the words.
    pub count_weight: f32,
    /// The air above the results; each group adds `group_gap`.
    pub results_top: Pt,
    /// The air between top-level result groups.
    pub group_gap: Pt,
    /// A file's name in the results.
    pub file: TypeRole,
    /// The hit line's mono size and ink.
    pub hit_size: Pt,
    pub hit: Rgba,
    /// The match inside a hit line: this weight, the bright ink, a
    /// LIVE underline this thick, this far under the baseline.
    pub match_weight: f32,
    pub underline: Pt,
    pub underline_offset: Pt,
    /// The hit's line number, mono, at the row's right.
    pub line_size: Pt,
}

impl Default for FindChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            head_top: Pt(16.0),
            query_gap: Pt(2.0),
            query_band: Pt(52.0),
            query_pad_bottom: Pt(10.0),
            query_rule: Rgba(Color::new(0xff2e2e33)),
            options_top: Pt(10.0),
            options: TypeRole {
                size: Pt(13.0),
                weight: 400.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            count_weight: 600.0,
            results_top: Pt(8.0),
            group_gap: Pt(6.0),
            file: TypeRole {
                size: Pt(15.0),
                weight: 600.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            hit_size: Pt(13.0),
            hit: Rgba(Color::new(0xffa9a6a0)),
            match_weight: 700.0,
            underline: Pt(1.5),
            underline_offset: Pt(3.0),
            line_size: Pt(11.0),
        }
    }
}
