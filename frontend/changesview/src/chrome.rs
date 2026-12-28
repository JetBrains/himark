// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba, TypeRole};
use serde::Deserialize;

/// The History tab under the side column's tabs (docs/Design.md, the
/// Main artboard's right column): a branch line, then the RAIL — a
/// hairline in the gutter every commit hangs a node on — and the
/// commits' titles at the column's text edge. Colors are the ink's
/// (rail = `rule_strong`, nodes ring in `ink_3`, the newest in
/// `ink_2`, the here-node fills `live`); only the open title's
/// register is its own.
impl HistoryChrome {
    pub const KEY: Key<HistoryChrome> = Key::new("history");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct HistoryChrome {
    /// The rail hairline's left edge, from the column's left.
    pub rail_x: Pt,
    pub rail_width: Pt,

    /// A commit node: a ring this wide, centered on the rail.
    pub node_size: Pt,
    pub node_stroke: Pt,
    /// The node's top, from its commit row's top.
    pub node_top: Pt,

    /// A commit row's air above and below its title block.
    pub commit_air: Pt,
    /// A title line's box (the mock's 20px line).
    pub commit_line: Pt,
    /// The collapsed commit: one line, ellipsized, in `ink_2`.
    pub commit: TypeRole,
    /// The open commit (the newest, or one whose files landed): the
    /// title wraps, a size up and strong.
    pub open_commit: TypeRole,
    pub open_title: Rgba,

    /// "4 files · +144 −0" under an open title.
    pub meta: TypeRole,
    pub meta_gap: Pt,
    /// The open commit's air before the file tree hanging under it.
    pub tree_gap: Pt,

    /// The branch line over the rail: the branch strong, then the
    /// folder and the order, brief.
    pub branch: TypeRole,
    pub folder: TypeRole,
    pub header_top: Pt,
    pub header_bottom: Pt,
    pub header_gap: Pt,

    /// The column's text edge for the branch line and the commits,
    /// when the rail needs more room than the window's side edge
    /// leaves it (the phone: a 24pt rail inside a 48pt edge, where
    /// the Files tab reads at 20pt). Absent, the window's.
    pub text_edge: Option<Pt>,
}

impl HistoryChrome {
    /// Where the history's words start: its own edge, else the
    /// window's side edge.
    pub fn text_edge(&self, window: &editor::theme::WindowChrome) -> Pt {
        self.text_edge.unwrap_or(window.side_text_edge)
    }
}

impl Default for HistoryChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            rail_x: Pt(28.0),
            rail_width: Pt(1.0),
            node_size: Pt(9.0),
            node_stroke: Pt(1.5),
            node_top: Pt(12.0),
            commit_air: Pt(7.0),
            commit_line: Pt(20.0),
            commit: TypeRole {
                size: Pt(15.0),
                weight: 400.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            open_commit: TypeRole {
                size: Pt(15.0),
                weight: 560.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            open_title: Rgba(Color::new(0xffd9d6d0)),
            meta: TypeRole {
                size: Pt(13.0),
                weight: 400.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            meta_gap: Pt(2.0),
            tree_gap: Pt(8.0),
            branch: TypeRole {
                size: Pt(15.0),
                weight: 640.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            folder: TypeRole {
                size: Pt(13.0),
                weight: 400.0,
                width: 100.0,
                tracking: Pt(0.0),
                line_height: 1.0,
            },
            header_top: Pt(16.0),
            header_bottom: Pt(10.0),
            header_gap: Pt(8.0),
            text_edge: None,
        }
    }
}
