// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::ops::Range;

use text::text::Text;

use crate::theme::StyleId;
use crate::{document::Document, markup::Markup};

/// TEST SUPPORT: the embedded `FontCollection`, kept per test thread —
/// building one loads every typeface from bytes, and per-call builds
/// dominated suite time. The clone is a refcount bump sharing the
/// loaded faces. Not `Sync`, so the `'static` borrow stays on its
/// thread; the `FontSource` above simply builds once per thread that
/// calls it. Tests only.
/// TEST SUPPORT: a KEPT `UiCtx`, one per test thread — its env slots
/// (the `ui_font` typeface cache above all) warm once per thread
/// instead of once per call, which is what a fresh
/// `UiCtx::dont_use_too_slow()` at every measure site costs. The
/// leak is bounded (one ctx per libtest worker); `UiCtx` is not
/// `Sync`, so the `'static` borrow cannot cross threads. Tests only —
/// production code is handed the real ctx and must thread it.
pub fn test_ui() -> &'static imba::ui::UiCtx {
    thread_local! {
        static UI: &'static imba::ui::UiCtx = {
            let ui = Box::leak(Box::new(imba::ui::UiCtx::dont_use_too_slow()));
            // Seeded with the editor's embedded faces, like the edge
            // seeds the app's ctx: a layout measured here shapes with
            // the SAME faces the app lays — the chrome face among
            // them, which no system scan would find.
            ui.set(crate::parley_line::world());
            ui
        };
    }
    UI.with(|ui| *ui)
}

/// TEST SUPPORT: the grid of a test paint. The surfaces are pixels on
/// a monitor of this density; the editor lays out in points, so a
/// test lays out at half its surface's size.
#[cfg(test)]
pub(crate) fn test_grid() -> gfx::Grid {
    gfx::Grid {
        density: gfx::Density(2.0),
        origin: gfx::Point::new(gfx::Pt::ZERO, gfx::Pt::ZERO),
    }
}

pub fn test_workshop(theme: crate::theme::Theme) -> std::sync::Arc<crate::env::BackgroundLayout> {
    // The test thread's world, so a background_layout built here shapes with
    // the same faces the test ctx does.
    let world = crate::parley_line::shaper(test_ui()).world().clone();
    std::sync::Arc::new(crate::env::BackgroundLayout::new(world, theme))
}

/// TEST SUPPORT: no production caller outside this crate.
#[doc(hidden)]
pub fn plain_document(source: &str) -> Document {
    marked_document(source, &[])
}

pub(crate) fn marked_document(source: &str, blocks: &[(Range<u32>, StyleId)]) -> Document {
    let mut markup = Markup::builder();
    for (range, id) in blocks {
        markup.push_block_styles(range.clone(), [*id]);
    }
    Document::new(Text::from_string_exact(source), markup.finish())
}

/// TEST SUPPORT: no production caller outside this crate.
#[doc(hidden)]
pub fn fenced_code_document(source: &str) -> Document {
    let fence = source
        .rfind("```")
        .expect("source must have a closing fence");
    let code_end = source[fence..]
        .find('\n')
        .map(|newline| fence + newline + 1)
        .unwrap_or(source.len());
    let open_end = source
        .find('\n')
        .map(|newline| newline + 1)
        .unwrap_or(source.len());
    let close_start = fence.saturating_sub(1).max(open_end);

    let mut markup = Markup::builder();
    markup.push_block_styles(0..code_end as u32, [code_marks()]);
    markup.push_hidden(0..open_end as u32);
    markup.push_hidden(close_start as u32..code_end as u32);
    Document::new(Text::from_string_exact(source), markup.finish())
}

#[cfg(test)]
pub(crate) fn hidden_document(source: &str, hidden: Range<u32>) -> Document {
    let mut markup = Markup::builder();
    markup.push_hidden(hidden);
    Document::new(Text::from_string_exact(source), markup.finish())
}

/// TEST SUPPORT: no production caller outside this crate.
#[doc(hidden)]
pub fn list_document(source: &str) -> Document {
    let mut blocks = Vec::new();
    let mut offset = 0u32;
    for line in source.split_inclusive('\n') {
        let end = offset + line.len() as u32;
        blocks.push((offset..end, list_item_marks()));
        offset = end;
    }
    marked_document(source, &blocks)
}

#[cfg(test)]
pub(crate) fn header_marks(level: u8) -> StyleId {
    StyleId::Header(level)
}

pub(crate) fn code_marks() -> StyleId {
    StyleId::CodeBlock
}

pub(crate) fn list_item_marks() -> StyleId {
    StyleId::ListItem
}
