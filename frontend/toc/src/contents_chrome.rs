// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba};
use serde::Deserialize;

/// The Contents drawer: an outline set like a book's table of
/// contents — the KIND word in a right-aligned margin column, the
/// name, a dotted LEADER to the line number. The entry the caret is
/// in stands a size up in the live ink.
impl ContentsChrome {
    pub const KEY: Key<ContentsChrome> = Key::new("contents");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct ContentsChrome {
    /// The column's text edge — the header's title and the rows'
    /// left and right inset.
    pub text_edge: Pt,
    /// The air above the first entry.
    pub top_gap: Pt,
    /// The kind margin's width (its word right-aligned in it) and
    /// the air between that word and the column's end.
    pub kind_column: Pt,
    pub kind_pad: Pt,
    pub kind_size: Pt,
    /// The kind word's oblique slant — the chrome face has no italic
    /// cut, so the word leans by skew.
    pub kind_slant: f32,
    /// The gap between a row's words (kind | name | leader | line).
    pub gap: Pt,
    /// The plain entry's name (mono) and the type's (mono, bold).
    pub name_size: Pt,
    pub name_color: Rgba,
    pub type_size: Pt,
    /// A nested member's name and its indent per level.
    pub member_color: Rgba,
    pub member_indent: Pt,
    pub number_size: Pt,
    pub number_min_width: Pt,
    pub leader_color: Rgba,
    pub leader_min: Pt,
    /// The leader's dot (and the gap between dots) and its rise
    /// above the baseline.
    pub leader_dot: Pt,
    pub leader_rise: Pt,
    /// A row's height (its line plus the air above and below), and
    /// the current entry's.
    pub row_height: Pt,
    pub current_row_height: Pt,
    pub current_name_size: Pt,
    /// The air above a group head (after the first) and below it.
    pub group_gap: Pt,
    pub group_after: Pt,
}

impl Default for ContentsChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            text_edge: Pt(20.0),
            top_gap: Pt(18.0),
            kind_column: Pt(44.0),
            kind_pad: Pt(8.0),
            kind_size: Pt(11.0),
            kind_slant: 0.2,
            gap: Pt(6.0),
            name_size: Pt(13.0),
            name_color: Rgba(Color::new(0xffd9d6d0)),
            type_size: Pt(15.0),
            member_color: Rgba(Color::new(0xffa9a6a0)),
            member_indent: Pt(18.0),
            number_size: Pt(13.0),
            number_min_width: Pt(28.0),
            leader_color: Rgba(Color::new(0xff3a3a40)),
            leader_min: Pt(16.0),
            leader_dot: Pt(1.0),
            leader_rise: Pt(4.0),
            row_height: Pt(24.0),
            current_row_height: Pt(30.0),
            current_name_size: Pt(15.0),
            group_gap: Pt(14.0),
            group_after: Pt(6.0),
        }
    }
}
