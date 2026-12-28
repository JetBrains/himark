// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba, TypeRole};
use serde::Deserialize;

/// The Sessions drawer (the Sessions mock): each HOST is a heading
/// with its own "New session" word; under it the sessions that are
/// live right now or open in this client, each a mark in the gutter,
/// a title with its age, and the folders it works in; then the
/// "Older · N" fold over the rest. Hairlines separate hosts;
/// whitespace groups everything else.
impl SessionsChrome {
    pub const KEY: Key<SessionsChrome> = Key::new("sessions");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct SessionsChrome {
    /// The content's side inset inside the drawer column.
    pub inset: Pt,

    /// A host heading: its air above and below, the air above the
    /// hairline that parts it from the host before.
    pub host_top: Pt,
    pub host_bottom: Pt,
    pub host_rule_gap: Pt,
    /// The host's name rung, its kind word's size (the OS, or its
    /// state), and the gap between the heading's words.
    pub host_name: TypeRole,
    pub host_kind_size: Pt,
    pub host_word_gap: Pt,
    /// The heading's trailing action ("New session", "Reconnect")
    /// and the mono key after it.
    pub host_action_size: Pt,
    pub host_key_size: Pt,
    pub host_key_gap: Pt,
    /// The host error's mono size, its extra left inset, its air
    /// below.
    pub error_size: Pt,
    pub error_inset: Pt,
    pub error_gap: Pt,

    /// A session row: the mark gutter and the gap after it, the
    /// mark's diameter and the running ring's stroke.
    pub gutter: Pt,
    pub column_gap: Pt,
    pub mark: Pt,
    pub mark_stroke: Pt,
    /// The title's size and line box, its ink (a shade under
    /// primary), the weight an unread title takes, and the row's
    /// symmetric air.
    pub title_size: Pt,
    pub row_line: Pt,
    pub row_pad: Pt,
    pub title_color: Rgba,
    pub attention_weight: f32,
    /// The folders line under the title, and the age column.
    pub roots_size: Pt,
    pub roots_line: Pt,
    pub meta_size: Pt,
    /// An OLDER row: a size down, a quieter ink, no folders line.
    pub old_title_size: Pt,
    pub old_color: Rgba,

    /// The "Older · N — show all" fold: its size, air, word gap, and
    /// how many older rows preview under it while folded.
    pub fold_size: Pt,
    pub fold_top: Pt,
    pub fold_bottom: Pt,
    pub fold_gap: Pt,
    pub fold_preview: usize,
    /// Under the fold the rows GROUP by the folders they work in: one
    /// indent step per level (the group's heading one in from the
    /// fold, its rows one more), and the heading's air.
    pub old_indent: Pt,
    pub group_top: Pt,
    pub group_bottom: Pt,

    /// The tailnet status line under the header while the node is on
    /// its way, and the add-host menu's row size.
    pub status_size: Pt,
    pub status_line: Pt,

    /// The synthetic oblique's skew — the chrome face has no italic
    /// cut ("untitled", slash commands, a host's "offline").
    pub oblique_skew: f32,
}

impl Default for SessionsChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            inset: Pt(20.0),
            host_top: Pt(18.0),
            host_bottom: Pt(6.0),
            host_rule_gap: Pt(14.0),
            host_name: TypeRole {
                size: Pt(16.0),
                weight: 640.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            host_kind_size: Pt(12.0),
            host_word_gap: Pt(8.0),
            host_action_size: Pt(13.0),
            host_key_size: Pt(11.0),
            host_key_gap: Pt(4.0),
            error_size: Pt(11.5),
            error_inset: Pt(22.0),
            error_gap: Pt(4.0),
            gutter: Pt(14.0),
            column_gap: Pt(8.0),
            mark: Pt(8.0),
            mark_stroke: Pt(1.5),
            title_size: Pt(15.0),
            row_line: Pt(20.0),
            row_pad: Pt(6.0),
            title_color: Rgba(Color::new(0xffd9d6d0)),
            attention_weight: 640.0,
            roots_size: Pt(12.0),
            roots_line: Pt(16.0),
            meta_size: Pt(12.0),
            old_title_size: Pt(14.0),
            old_color: Rgba(Color::new(0xffa9a6a0)),
            fold_size: Pt(12.0),
            fold_top: Pt(12.0),
            fold_bottom: Pt(4.0),
            fold_gap: Pt(8.0),
            fold_preview: 5,
            old_indent: Pt(12.0),
            group_top: Pt(8.0),
            group_bottom: Pt(2.0),
            status_size: Pt(13.0),
            status_line: Pt(28.0),
            oblique_skew: -0.2,
        }
    }
}
