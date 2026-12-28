// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::Pt;

pub trait ImeClient {
    fn has_marked_text(&self) -> bool;

    fn marked_range(&self) -> Option<(u32, u32)>;

    fn selected_range(&self) -> Option<(u32, u32)>;

    fn set_selected_range(&mut self, start: u32, len: u32);

    fn substring_utf16(&self, start: u32, len: u32) -> Option<String>;

    fn document_length(&self) -> u32;

    fn first_rect(&self, start: u32, len: u32) -> Option<(Pt, Pt, Pt, Pt)>;

    fn selection_rects(&self, start: u32, len: u32) -> Vec<(Pt, Pt, Pt, Pt)>;

    fn reveal_selection(&mut self);

    fn char_index_at(&self, x: Pt, y: Pt) -> Option<u32>;

    fn insert_text(&mut self, text: &str, replacement: Option<(u32, u32)>);

    fn set_marked_text(
        &mut self,
        text: &str,
        selected: (u32, u32),
        replacement: Option<(u32, u32)>,
    );

    fn unmark_text(&mut self);
}
