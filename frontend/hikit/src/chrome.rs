// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Color, Pt};
use imba::theme::{Key, Rgba, TypeRole};
use serde::Deserialize;

impl ToolbarChrome {
    pub const KEY: Key<ToolbarChrome> = Key::new("toolbar");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct ToolbarChrome {
    pub height: Pt,
    pub background: Rgba,

    pub rule: Rgba,

    /// The active button's backdrop.
    pub pressed_fill: Rgba,

    pub title_size: Pt,
    pub title_color: Rgba,

    pub button_size: Pt,
    pub button_gap: Pt,
    pub button_inset: Pt,
    pub button_radius: Pt,
    pub glyph_color: Rgba,

    /// Every column header puts its title's baseline at this y from
    /// the band's top — one line across the window, whatever each
    /// header's largest word (docs/Design.md: the headers share ONE
    /// baseline).
    pub title_baseline: Pt,
    /// The header's subtitle ("in himark-jb", the file's directory):
    /// the subtitle role, this far after the title.
    pub subtitle_gap: Pt,
    /// The gap between the trailing text buttons of a header.
    pub button_text_gap: Pt,
    /// The trailing inset the rightmost text button keeps off the
    /// column's edge.
    pub trailing_inset: Pt,
    /// The tabs' gap in the side column's header (History · Files …).
    pub tab_gap: Pt,
    /// A title standing AFTER tabs keeps this much off the last one —
    /// the tabs read as a group, the title as the column's name.
    pub tabs_title_gap: Pt,
    /// A header text button's color — secondary ink; the display
    /// role's button (Sessions) draws in primary ink.
    pub button_text_color: Rgba,
    /// The dimmed tab / quiet button color.
    pub dim_text_color: Rgba,
    /// The LEFTMOST header's title inset — past the platform
    /// semaphore (the traffic lights), short of the column's text
    /// edge so the title leads the prose by half a gutter.
    pub lead_inset: Pt,
    /// The mark of the link to the agent host at the band's right
    /// end: its diameter, and the stroke of its ring.
    pub link_mark: Pt,
    pub link_mark_stroke: Pt,
}

impl Default for ToolbarChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            height: Pt(52.0),
            background: Rgba(Color::new(0xff0d0d0f)),
            rule: Rgba(Color::new(0xff222226)),
            pressed_fill: Rgba(Color::new(0xff17171b)),
            title_size: Pt(17.0),
            title_color: Rgba(Color::new(0xffeceae4)),
            button_size: Pt(22.0),
            button_gap: Pt(5.0),
            button_inset: Pt::ZERO,
            button_radius: Pt::ZERO,
            glyph_color: Rgba(Color::new(0xff8a8781)),
            title_baseline: Pt(33.0),
            subtitle_gap: Pt(8.0),
            button_text_gap: Pt(16.0),
            trailing_inset: Pt(24.0),
            tab_gap: Pt(12.0),
            tabs_title_gap: Pt(24.0),
            button_text_color: Rgba(Color::new(0xffb5b2ab)),
            dim_text_color: Rgba(Color::new(0xff8a8781)),
            lead_inset: Pt(72.0),
            link_mark: Pt(8.0),
            link_mark_stroke: Pt(1.5),
        }
    }
}

/// The host chrome inset the toolbar clears (the macOS traffic
/// lights) — written by the shell at boot and on fullscreen moves.
/// A UiCtx env value, not a theme part: the host's geometry, not a
/// style.
#[derive(Clone, Copy, Default)]
pub struct ChromeClearance(pub Pt);

/// The host stands nothing at the toolbar's leading edge (no traffic
/// lights — the Linux shell's window buttons sit trailing): the band
/// leads at its trailing inset, symmetric with the right edge,
/// instead of the theme's `lead_inset`. Written once at boot.
#[derive(Clone, Copy, Default)]
pub struct BareLeadingEdge;

/// The host chrome inset the toolbar's TRAILING edge clears (the
/// window buttons a client-decorated Linux window draws itself) —
/// the trailing twin of [`ChromeClearance`]. A cell, because a UiCtx
/// slot is set once and the shell learns the buttons only after the
/// compositor configures the window.
#[derive(Default)]
pub struct ChromeTrailingClearance(std::cell::Cell<Pt>);

impl ChromeTrailingClearance {
    pub fn get(&self) -> Pt {
        self.0.get()
    }

    pub fn set(&self, width: Pt) {
        self.0.set(width);
    }
}

impl ChatChrome {
    pub const KEY: Key<ChatChrome> = Key::new("chat");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct ChatChrome {
    pub pad: Pt,

    pub gap: Pt,
    pub radius: Pt,

    pub min_cell_height: Pt,

    pub text_color: Rgba,
    pub title_size: Pt,

    pub loader_color: Rgba,
    pub loader_height: Pt,

    pub added_color: Rgba,
    pub removed_color: Rgba,

    pub input_height: Pt,
    pub input_fill: Rgba,

    pub input_max_height: Pt,

    pub accent: Rgba,
    pub on_accent: Rgba,

    pub stop_color: Rgba,

    // ── the typographic transcript (docs/Design.md: "size carries
    // rank"). The transcript is a two-column grid — the VOICE gutter
    // (`window.chat_text_edge` wide) and the text column.
    /// The gutter's air between its right-aligned label and the text
    /// column.
    pub gutter_pad: Pt,
    /// The gutter label's line box — "YOU" sits centered in it, the
    /// row's top.
    pub gutter_line: Pt,
    /// The text column's right inset.
    pub text_trailing: Pt,
    /// The air between two transcript rows.
    pub row_gap: Pt,

    /// A tool call's own row.
    pub tool_row_height: Pt,
    /// The tool's name ("Bash"), bold in ink 2.
    pub tool_name: TypeRole,
    /// The invocation after the name, in the mono face.
    pub tool_detail_size: Pt,
    /// The air between the name and the invocation.
    pub tool_gap: Pt,
    /// The disclosure chevron: its glyph box, how far it hangs into
    /// the gutter, its stroke and ink.
    pub chevron_size: Pt,
    pub chevron_hang: Pt,
    pub chevron_stroke: Pt,
    pub chevron_color: Rgba,
    /// A FAILED call's error line under its row: mono, its own line
    /// box, this far below the row.
    pub tool_error_size: Pt,
    pub tool_error_line: Pt,
    pub tool_error_gap: Pt,

    /// "Turn cancelled." — the turn's quiet end.
    pub notice_size: Pt,
    /// "8 in · 2,757 out" — what the turn spent, in its line box.
    pub usage_size: Pt,
    pub usage_line: Pt,

    /// The composer FOOTER: the air above the input (under the
    /// hairline) and below the options row.
    pub footer_top: Pt,
    pub footer_bottom: Pt,
    /// The input's lines at rest — the box stands this many prompt
    /// lines tall before it grows.
    pub input_lines: f32,
    /// The air between the text and the rule under it.
    pub input_rule_gap: Pt,
    pub placeholder_color: Rgba,
    /// The options row under the input (model · effort · mode): the
    /// air above it, its line box and the gap between its words.
    pub options_top: Pt,
    pub options_line: Pt,
    pub options_gap: Pt,
    /// SEND: the word, and the key hint a gap after it.
    pub send: TypeRole,
    pub send_key_size: Pt,
    pub send_key_gap: Pt,
    /// Whether the VOICE stands in the gutter at all — "YOU" over
    /// your message and the input. A phone has no gutter to speak
    /// in: there the speakers are told apart by size alone.
    pub voice_gutter: bool,
}

impl Default for ChatChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            pad: Pt(28.0),
            gap: Pt(18.0),
            radius: Pt::ZERO,
            min_cell_height: Pt(24.0),
            text_color: Rgba(Color::new(0xffd9d6d0)),
            title_size: Pt(15.0),
            loader_color: Rgba(Color::new(0xff8a8781)),
            loader_height: Pt(24.0),
            added_color: Rgba(Color::new(0xff7fd08a)),
            removed_color: Rgba(Color::new(0xfff07a6b)),
            input_height: Pt(42.0),
            input_fill: Rgba(Color::new(0x00000000)),
            input_max_height: Pt(180.0),
            accent: Rgba(Color::new(0xfff2b544)),
            on_accent: Rgba(Color::new(0xff0d0d0f)),
            stop_color: Rgba(Color::new(0xfff07a6b)),
            gutter_pad: Pt(16.0),
            gutter_line: Pt(24.0),
            text_trailing: Pt(28.0),
            row_gap: Pt(18.0),
            tool_row_height: Pt(24.0),
            tool_name: TypeRole {
                size: Pt(13.0),
                weight: 600.0,
                width: 100.0,
                tracking: Pt::ZERO,
                line_height: 1.0,
            },
            tool_detail_size: Pt(13.0),
            tool_gap: Pt(8.0),
            chevron_size: Pt(12.0),
            chevron_hang: Pt(22.0),
            chevron_stroke: Pt(1.25),
            chevron_color: Rgba(Color::new(0xff6e6b66)),
            tool_error_size: Pt(11.0),
            tool_error_line: Pt(18.0),
            tool_error_gap: Pt(2.0),
            notice_size: Pt(15.0),
            usage_size: Pt(13.0),
            usage_line: Pt(24.0),
            footer_top: Pt(18.0),
            footer_bottom: Pt(14.0),
            input_lines: 3.0,
            input_rule_gap: Pt(6.0),
            placeholder_color: Rgba(Color::new(0xff6e6b66)),
            options_top: Pt(10.0),
            options_line: Pt(16.0),
            options_gap: Pt(8.0),
            send: TypeRole {
                size: Pt(15.0),
                weight: 680.0,
                width: 100.0,
                tracking: Pt::ZERO,
                line_height: 1.0,
            },
            send_key_size: Pt(11.0),
            send_key_gap: Pt(4.0),
            voice_gutter: true,
        }
    }
}

impl ComboChrome {
    pub const KEY: Key<ComboChrome> = Key::new("combo");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct ComboChrome {
    pub pad: Pt,

    pub gap: Pt,
    pub label_size: Pt,
    pub label_color: Rgba,
    pub value_size: Pt,
    pub value_color: Rgba,

    pub chevron: Pt,
    pub chevron_color: Rgba,
    /// The capsule behind a toolbar pill (the composer's combos).
    pub pill_fill: Rgba,
    pub menu_fill: Rgba,
    pub menu_border: Rgba,
    pub menu_row_height: Pt,
    pub menu_row_size: Pt,
    pub menu_text: Rgba,

    pub menu_trail: Rgba,

    pub menu_pad: Pt,
    pub menu_min_width: Pt,
}

impl Default for ComboChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            pad: Pt::ZERO,
            gap: Pt(4.0),
            label_size: Pt(11.0),
            label_color: Rgba(Color::new(0xff8a8781)),
            value_size: Pt(13.0),
            value_color: Rgba(Color::new(0xffb5b2ab)),
            chevron: Pt::ZERO,
            chevron_color: Rgba(Color::new(0xff8a8781)),
            pill_fill: Rgba(Color::new(0x00000000)),
            menu_fill: Rgba(Color::new(0xff151518)),
            menu_border: Rgba(Color::new(0xff2a2a2f)),
            menu_row_height: Pt(34.0),
            menu_row_size: Pt(15.0),
            menu_text: Rgba(Color::new(0xffeceae4)),
            menu_trail: Rgba(Color::new(0xff8a8781)),
            menu_pad: Pt(12.0),
            menu_min_width: Pt(160.0),
        }
    }
}

impl TreeChrome {
    pub const KEY: Key<TreeChrome> = Key::new("tree");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct TreeChrome {
    pub font_size: Pt,

    pub indent: Pt,

    pub text_x: Pt,

    pub highlight: Rgba,

    /// Directory labels — LIGHT, the declaration-name register, not
    /// the darker keyword blue.
    pub directory: Rgba,
    /// File labels.
    pub file: Rgba,

    /// The air above and below a row's text — a row is its text plus
    /// twice this. A phone's rows are tap targets: the air grows
    /// until a row stands 44pt.
    pub row_air: Pt,
}

impl Default for TreeChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            font_size: Pt(15.0),
            indent: Pt(18.0),
            text_x: Pt(18.0),
            highlight: Rgba(Color::new(0xff1a1a1f)),
            directory: Rgba(Color::new(0xffd9d6d0)),
            file: Rgba(Color::new(0xffb5b2ab)),
            row_air: Pt(4.0),
        }
    }
}

impl DiffChrome {
    pub const KEY: Key<DiffChrome> = Key::new("diff");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct DiffChrome {
    pub spacer_fill: Rgba,

    pub fold_height: Pt,
    pub fold_background: Rgba,

    pub fold_rule: Rgba,

    pub fold_text: Rgba,
    pub fold_text_size: Pt,

    pub fold_button: Rgba,
    pub fold_button_size: Pt,

    /// The canvas PLAQUES (docs/himark-islands-canvas-many-files.png):
    /// each file's header + diff rides its own rounded card over the
    /// canvas page. The page fill behind and between the cards, the
    /// body fill, the header band, the inset from the pane edges, and
    /// the corner radius. Dark: cards lighter than the page; light:
    /// white cards on the gray page.
    pub plaque_page: Rgba,
    pub plaque: Rgba,
    pub plaque_header: Rgba,
    pub plaque_margin: Pt,
    pub plaque_radius: Pt,

    /// The COMMIT BLOCK heading a commit canvas (the typographic
    /// redesign, Main.dc.html): the byline, then the message in the
    /// HEADLINE rung, on the ground. Its left inset is the code text
    /// edge (`window.code_text_edge`); these are the other three, the
    /// gap between the byline's words, the air above the headline
    /// (and above a message body), and the headline's measure.
    pub commit_pad_top: Pt,
    pub commit_pad_right: Pt,
    pub commit_pad_bottom: Pt,
    pub byline_gap: Pt,
    pub headline_gap: Pt,
    pub headline_max_width: Pt,

    /// The COMMIT CONTROL heading the working-copy canvas
    /// (Commit.dc.html): the message is typed where the commit's
    /// headline will stand, at its size and width, under the same
    /// byline. The air from the byline to the subject box; the
    /// subject's length stands in the line-number margin, its right
    /// edge this far before the text edge, centered in a line box this
    /// tall at the subject's top; the subject and body boxes keep
    /// room for this many lines before they grow; the air above the
    /// body and its measure; then the ACTION row — the air above its
    /// hairline, from the hairline to its words, the Commit word's
    /// rung, the gap before its key hint — and the air under the whole
    /// control before the first file band.
    pub commit_subject_gap: Pt,
    pub commit_count_inset: Pt,
    pub commit_count_line: Pt,
    pub commit_subject_min_lines: u32,
    pub commit_body_gap: Pt,
    pub commit_body_max_width: Pt,
    pub commit_body_min_lines: u32,
    pub commit_action_gap: Pt,
    pub commit_action_pad: Pt,
    pub commit_action: TypeRole,
    pub commit_key_gap: Pt,
    pub commit_form_pad_bottom: Pt,

    /// The FILE BAND: one hairline-topped row of words per file over
    /// the ground — no card. Its insets (left is the code text edge),
    /// the AIR under every file's diff before the next band's hairline
    /// (the files group by whitespace, Multi-breaks.dc.html — it rides
    /// the DIFF row, never the band: the band is sticky), the gap
    /// between its words, the tighter step from the directory into
    /// the name, the name's own rung, and the ordinal's size.
    pub band_pad_top: Pt,
    pub band_pad_right: Pt,
    pub band_pad_bottom: Pt,
    pub band_air: Pt,
    pub band_gap: Pt,
    pub band_name_gap: Pt,
    pub file_name: TypeRole,
    pub ordinal_size: Pt,

    /// The canvas SUMMARY line (`+A −R · N files`, the toggle-all
    /// press): its inset from the pane's top-right and the gap
    /// between its words.
    pub summary_pad: Pt,
    pub summary_gap: Pt,

    /// The FOLD BAND's two EDGE rows (fold_height is their sum): each
    /// edge's height, the chevron glyph's side, its hit box and
    /// stroke, the gutter's right inset, the gap between an edge's
    /// line number and its chevron, the gap before "Show all", and
    /// the chevron's hover wash.
    pub fold_edge_height: Pt,
    pub fold_chevron_size: Pt,
    pub fold_chevron_hit: Pt,
    pub fold_chevron_stroke: Pt,
    pub fold_gutter_inset: Pt,
    pub fold_number_gap: Pt,
    pub fold_summary_gap: Pt,
    pub fold_hover: Rgba,
}

impl Default for DiffChrome {
    // The dark theme.json values — a part's default IS the dark look.
    fn default() -> Self {
        Self {
            spacer_fill: Rgba(Color::new(0x10000000)),
            fold_height: Pt(44.0),
            fold_background: Rgba(Color::new(0xff111115)),
            fold_rule: Rgba(Color::new(0xff222226)),
            fold_text: Rgba(Color::new(0xff8a8781)),
            fold_text_size: Pt(13.0),
            fold_button: Rgba(Color::new(0xffb5b2ab)),
            fold_button_size: Pt(22.0),
            plaque_page: Rgba(Color::new(0xff0d0d0f)),
            plaque: Rgba(Color::new(0xff0d0d0f)),
            plaque_header: Rgba(Color::new(0xff0d0d0f)),
            plaque_margin: Pt::ZERO,
            plaque_radius: Pt::ZERO,
            commit_pad_top: Pt(26.0),
            commit_pad_right: Pt(32.0),
            commit_pad_bottom: Pt(22.0),
            byline_gap: Pt(8.0),
            headline_gap: Pt(8.0),
            headline_max_width: Pt(576.0),
            commit_subject_gap: Pt(8.0),
            commit_count_inset: Pt(22.0),
            commit_count_line: Pt(24.0),
            commit_subject_min_lines: 2,
            commit_body_gap: Pt(12.0),
            commit_body_max_width: Pt(540.0),
            commit_body_min_lines: 2,
            commit_action_gap: Pt(6.0),
            commit_action_pad: Pt(10.0),
            commit_action: TypeRole {
                size: Pt(15.0),
                weight: 680.0,
                width: 100.0,
                tracking: Pt::ZERO,
                line_height: 1.0,
            },
            commit_key_gap: Pt(4.0),
            commit_form_pad_bottom: Pt(36.0),
            band_pad_top: Pt(12.0),
            band_pad_right: Pt(24.0),
            band_pad_bottom: Pt(10.0),
            band_air: Pt(48.0),
            band_gap: Pt(10.0),
            band_name_gap: Pt(4.0),
            file_name: TypeRole {
                size: Pt(22.0),
                weight: 680.0,
                width: 100.0,
                tracking: Pt(-0.22),
                line_height: 1.0,
            },
            ordinal_size: Pt(13.0),
            summary_pad: Pt(10.0),
            summary_gap: Pt(8.0),
            fold_edge_height: Pt(22.0),
            fold_chevron_size: Pt(14.0),
            fold_chevron_hit: Pt(22.0),
            fold_chevron_stroke: Pt(1.25),
            fold_gutter_inset: Pt(12.0),
            fold_number_gap: Pt(4.0),
            fold_summary_gap: Pt(18.0),
            fold_hover: Rgba(Color::new(0xff1e1e23)),
        }
    }
}

impl PeekerChrome {
    pub const KEY: Key<PeekerChrome> = Key::new("peeker");
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct PeekerChrome {
    pub background: Rgba,
    pub well: Rgba,
    pub well_radius: Pt,
    pub text: Rgba,
    pub dim_text: Rgba,
    pub rule: Rgba,

    pub rule_inset: Pt,
    pub highlight: Rgba,
    pub highlight_radius: Pt,
    pub accent: Rgba,
    pub accent_width: Pt,
    pub accent_inset: Pt,
    pub dir_text: Rgba,
    pub row_height: Pt,
    pub input_height: Pt,
    pub margin: Pt,
    pub title_baseline: Pt,
    pub hint_bottom: Pt,
    pub input_inset_x: Pt,
    pub input_inset_y: Pt,

    pub input_pad: Pt,

    pub input_shrink: Pt,
    pub title_size: Pt,
    pub row_size: Pt,
    pub hint_size: Pt,
    pub no_preview_offset: Pt,

    pub list_ratio: f32,
    pub list_min: Pt,
    pub list_max: Pt,

    pub list_preview_gap: Pt,

    pub preview_margin: Pt,

    pub list_top_gap: Pt,

    pub row_text_x: Pt,
    pub input_min_width: Pt,

    /// The command palette's sheet (docs/Design.md: the one sheet the
    /// design keeps — a query, a count, ranked rows, a key footer).
    #[serde(default)]
    pub palette: PaletteSheetChrome,

    /// The jump-to-file sheet: the matched files at the left, the
    /// selected file's preview at the right.
    #[serde(default)]
    pub jump: JumpSheetChrome,
}

impl Default for PeekerChrome {
    fn default() -> Self {
        Self {
            background: Rgba(Color::new(0xff0d0d0f)),
            well: Rgba(Color::new(0x00000000)),
            well_radius: Pt::ZERO,
            text: Rgba(Color::new(0xffeceae4)),
            dim_text: Rgba(Color::new(0xff8a8781)),
            rule: Rgba(Color::new(0xff222226)),
            rule_inset: Pt::ZERO,
            highlight: Rgba(Color::new(0xff1a1a1f)),
            highlight_radius: Pt::ZERO,
            accent: Rgba(Color::new(0xfff2b544)),
            accent_width: Pt::ZERO,
            accent_inset: Pt::ZERO,
            dir_text: Rgba(Color::new(0xff8a8781)),
            row_height: Pt(34.0),
            input_height: Pt(84.0),
            margin: Pt(28.0),
            title_baseline: Pt(33.0),
            hint_bottom: Pt(12.0),
            input_inset_x: Pt::ZERO,
            input_inset_y: Pt(4.0),
            input_pad: Pt::ZERO,
            input_shrink: Pt::ZERO,
            title_size: Pt(44.0),
            row_size: Pt(15.0),
            hint_size: Pt(13.0),
            no_preview_offset: Pt(24.0),
            list_ratio: 0.344,
            list_min: Pt(440.0),
            list_max: Pt(440.0),
            list_preview_gap: Pt::ZERO,
            preview_margin: Pt::ZERO,
            list_top_gap: Pt(8.0),
            row_text_x: Pt(28.0),
            input_min_width: Pt(120.0),
            palette: PaletteSheetChrome::default(),
            jump: JumpSheetChrome::default(),
        }
    }
}

/// A centered modal SHEET's surface and placement: the only boxed
/// surface the typographic design allows — a flat fill, a hairline
/// border, a soft radius and a soft drop shadow; the page behind
/// dims nothing.
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct SheetChrome {
    pub fill: Rgba,
    pub border: Rgba,
    pub radius: Pt,
    /// The drop shadow's color, its downward offset and its blur
    /// (the CSS blur radius; a zero blur draws no shadow).
    pub shadow: Rgba,
    pub shadow_dy: Pt,
    pub shadow_blur: Pt,
    /// The sheet's widest width; narrower windows keep `gutter` on
    /// each side.
    pub width: Pt,
    pub gutter: Pt,
    /// The sheet's top edge from the window's top.
    pub top: Pt,
    /// The room kept under a sheet that fills the window's height
    /// (or caps one that grows with its content).
    pub bottom: Pt,
}

impl Default for SheetChrome {
    fn default() -> Self {
        Self {
            fill: Rgba(Color::new(0xff151518)),
            border: Rgba(Color::new(0xff2a2a2f)),
            radius: Pt(10.0),
            shadow: Rgba(Color::new(0x8c000000)),
            shadow_dy: Pt(30.0),
            shadow_blur: Pt(80.0),
            width: Pt(760.0),
            gutter: Pt(16.0),
            top: Pt(72.0),
            bottom: Pt(72.0),
        }
    }
}

/// The command palette (Palette.dc.html, CSS px).
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct PaletteSheetChrome {
    pub sheet: SheetChrome,
    /// The hairlines between the query band, the rows and the footer.
    pub rule: Rgba,
    /// The query band's insets: top, sides, bottom.
    pub pad_top: Pt,
    pub pad_x: Pt,
    pub pad_bottom: Pt,
    /// The caps label → query, and query → count line gaps.
    pub label_gap: Pt,
    pub count_gap: Pt,
    /// The rows block's own air above and below.
    pub list_pad_top: Pt,
    pub list_pad_bottom: Pt,
    /// The rows' cap before the list scrolls.
    pub list_max_height: Pt,
    /// Every row's height (the selected row only grows its words).
    pub row_height: Pt,
    /// The gap between a command's name and its shortcut.
    pub shortcut_gap: Pt,
    /// A row's name, and the SELECTED row's larger, heavier name.
    pub row: TypeRole,
    pub selected_row: TypeRole,
    /// The selected row's flat wash.
    pub selected_fill: Rgba,
    /// The shortcut's mono size on a row and on the selected row.
    pub shortcut_size: Pt,
    pub selected_shortcut_size: Pt,
    /// The typed letters: their weight, and the LIVE underline's
    /// thickness and drop below the baseline.
    pub mark_weight: f32,
    pub mark_thickness: Pt,
    pub mark_offset: Pt,
    /// The footer's vertical insets, its gap between key hints and
    /// its text size (the keys ride the mono face at the same size).
    pub footer_pad_y: Pt,
    pub footer_gap: Pt,
    pub footer_size: Pt,
}

impl Default for PaletteSheetChrome {
    fn default() -> Self {
        Self {
            sheet: SheetChrome::default(),
            rule: Rgba(Color::new(0xff26262a)),
            pad_top: Pt(26.0),
            pad_x: Pt(32.0),
            pad_bottom: Pt(18.0),
            label_gap: Pt(6.0),
            count_gap: Pt(6.0),
            list_pad_top: Pt(10.0),
            list_pad_bottom: Pt(6.0),
            list_max_height: Pt(440.0),
            row_height: Pt(44.0),
            shortcut_gap: Pt(16.0),
            row: TypeRole {
                size: Pt(17.0),
                weight: 500.0,
                width: 100.0,
                tracking: Pt::ZERO,
                line_height: 1.41,
            },
            selected_row: TypeRole {
                size: Pt(22.0),
                weight: 600.0,
                width: 100.0,
                tracking: Pt(-0.33),
                line_height: 1.27,
            },
            selected_fill: Rgba(Color::new(0xff1f1f24)),
            shortcut_size: Pt(11.0),
            selected_shortcut_size: Pt(11.0),
            mark_weight: 700.0,
            mark_thickness: Pt(2.0),
            mark_offset: Pt(4.0),
            footer_pad_y: Pt(12.0),
            footer_gap: Pt(22.0),
            footer_size: Pt(13.0),
        }
    }
}

/// The jump-to-file sheet (Jump.dc.html, CSS px).
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct JumpSheetChrome {
    pub sheet: SheetChrome,
    /// The matches column's width; the preview takes the rest.
    pub list_width: Pt,
    /// The query band's insets: top, sides, bottom.
    pub pad_top: Pt,
    pub pad_x: Pt,
    pub pad_bottom: Pt,
    /// The caps label → query, and query → count line gaps.
    pub label_gap: Pt,
    pub count_gap: Pt,
    /// The rows block's air above and below.
    pub list_pad_y: Pt,
    /// A row's height — the selected row's too: a taller one made
    /// the list jump as the selection moved.
    pub row_height: Pt,
    /// The least gap between a file's name and its directory.
    pub dir_gap: Pt,
    /// A row's name, and the selected row's larger, heavier name.
    pub name: TypeRole,
    pub name_color: Rgba,
    pub selected_name: TypeRole,
    /// The selected row's flat wash.
    pub selected_fill: Rgba,
    /// The typed letters: weight, LIVE underline thickness and drop.
    pub mark_weight: f32,
    pub mark_thickness: Pt,
    pub mark_offset: Pt,
    /// The footer's vertical insets, key-hint gap and text size.
    pub footer_pad_y: Pt,
    pub footer_gap: Pt,
    pub footer_size: Pt,
    /// The preview's header: top, right, bottom and left insets (the
    /// left one lines the name up with the code past the gutter).
    pub preview_pad_top: Pt,
    pub preview_pad_right: Pt,
    pub preview_pad_bottom: Pt,
    pub preview_pad_left: Pt,
    /// The previewed file's name, the gap between the header's
    /// words, the full path's mono size and the line-count size.
    pub preview_title: TypeRole,
    pub preview_gap: Pt,
    pub path_size: Pt,
    pub meta_size: Pt,
    /// The air between the header's hairline and the first line.
    pub preview_top_gap: Pt,
}

impl Default for JumpSheetChrome {
    fn default() -> Self {
        Self {
            sheet: SheetChrome {
                fill: Rgba(Color::new(0xff121215)),
                border: Rgba(Color::new(0xff26262b)),
                radius: Pt(10.0),
                shadow: Rgba(Color::new(0x99000000)),
                shadow_dy: Pt(30.0),
                shadow_blur: Pt(80.0),
                width: Pt(1280.0),
                gutter: Pt(24.0),
                top: Pt(40.0),
                bottom: Pt(40.0),
            },
            list_width: Pt(440.0),
            pad_top: Pt(24.0),
            pad_x: Pt(28.0),
            pad_bottom: Pt(14.0),
            label_gap: Pt(4.0),
            count_gap: Pt(4.0),
            list_pad_y: Pt(8.0),
            row_height: Pt(34.0),
            dir_gap: Pt(16.0),
            name: TypeRole {
                size: Pt(15.0),
                weight: 400.0,
                width: 100.0,
                tracking: Pt::ZERO,
                line_height: 1.0,
            },
            name_color: Rgba(Color::new(0xffd9d6d0)),
            selected_name: TypeRole {
                size: Pt(15.0),
                weight: 640.0,
                width: 100.0,
                tracking: Pt(-0.15),
                line_height: 1.0,
            },
            selected_fill: Rgba(Color::new(0xff1c1c21)),
            mark_weight: 700.0,
            mark_thickness: Pt(2.0),
            mark_offset: Pt(4.0),
            footer_pad_y: Pt(12.0),
            footer_gap: Pt(18.0),
            footer_size: Pt(13.0),
            preview_pad_top: Pt(24.0),
            preview_pad_right: Pt(32.0),
            preview_pad_bottom: Pt(14.0),
            preview_pad_left: Pt(80.0),
            preview_title: TypeRole {
                size: Pt(22.0),
                weight: 680.0,
                width: 100.0,
                tracking: Pt(-0.22),
                line_height: 1.0,
            },
            preview_gap: Pt(12.0),
            path_size: Pt(13.0),
            meta_size: Pt(13.0),
            preview_top_gap: Pt(8.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ComboChrome;

    /// The redesign draws a combo as a bare WORD: same geometry in
    /// both themes, inks from the light theme's own ramp.
    #[test]
    fn the_light_combo_matches_dark_geometry_and_wears_light_ink() {
        let light = ::editor::theme::light();
        let dark = ::editor::theme::embedded();
        let light_combo = light.part(ComboChrome::KEY);
        let dark_combo = dark.part(ComboChrome::KEY);
        assert_eq!(light_combo.pad, dark_combo.pad, "combo geometry matches");
        assert_eq!(
            light_combo.menu_row_height, dark_combo.menu_row_height,
            "menu geometry matches"
        );
        let ink = light.part(::editor::theme::InkChrome::KEY);
        assert_eq!(
            light_combo.value_color.0, ink.ink_2.0,
            "closed values use the secondary ink"
        );
        assert_eq!(
            light_combo.menu_fill.0, ink.sheet.0,
            "expanded menus use the sheet surface"
        );
        assert_eq!(
            light_combo.menu_border.0, ink.sheet_border.0,
            "expanded menus have the sheet's edge"
        );
        assert_eq!(
            light_combo.menu_text.0, ink.ink.0,
            "expanded menu labels use primary ink"
        );
    }
}
