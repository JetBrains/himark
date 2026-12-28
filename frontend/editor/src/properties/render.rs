// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Painting is compared PIXEL FOR PIXEL between two live paints —
//! never against a stored image. The shaper and the CPU raster are
//! deterministic within one process, so two paints of the same thing
//! are the same bytes, and any difference is incremental state (the
//! layout, the shape cache, the viewport memo) that drifted from
//! what a fresh editor paints.

use std::ops::Range;

use gfx::{Color, Painter as _, Pt, Px, Rect};
use proptest::prelude::*;

use super::{
    gen::{self, Block, EditSpec, Inline, Spec},
    layout::settle,
};
use crate::{
    document::{Document, EditorBuild},
    editor::EditorId,
    test_document::test_ui,
};

fn theme() -> crate::theme::Theme {
    crate::theme::embedded()
}

const CLEAR: Color = Color::from_argb(255, 9, 8, 7);

struct Raster {
    width: i32,
    bytes: Vec<u8>,
    png: Option<Vec<u8>>,
}

/// The surfaces are pixels on a monitor of this density; the editor
/// lays out in points.
fn grid() -> gfx::Grid {
    gfx::Grid {
        density: gfx::Density(2.0),
        origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
    }
}

/// The pixel rows that the band `band` of the document covers in a
/// paint of the whole document.
fn pixel_rows(band: Range<Pt>) -> Range<usize> {
    let grid = grid();
    grid.y(band.start).0 as usize..grid.y(band.end).0 as usize
}

/// Paint the band `top..bottom` of the editor into a surface exactly
/// that tall, the canvas translated so the band's top is the
/// surface's first row — the way a scrolled pane paints. `width` and
/// the band are in points.
fn paint(
    document: &Document,
    editor: EditorId,
    width: i32,
    band: Range<Pt>,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
) -> Raster {
    let grid = grid();
    let layout_width = Pt(width as f32);
    let top = grid.y(band.start);
    let height = ((grid.y(band.end) - top).0 as i32).max(1);
    let width = grid.x(layout_width).0 as i32;
    let mut surface = gfx_raster::raster_tuple((width, height)).expect("a raster surface");
    surface.canvas().clear(CLEAR);
    surface.canvas().translate(Px::ZERO, -top);
    document.paint(
        editor,
        &surface.canvas(),
        grid,
        Rect::from_xywh(Pt::ZERO, band.start, layout_width, band.end - band.start),
        false,
        store,
        ui,
        &theme(),
    );
    let image = surface.snapshot();
    let bytes = image.bytes().to_vec();
    let png = std::env::var_os("HIMARK_PROPERTY_DUMP").and_then(|_| image.encode_png());
    Raster { width, bytes, png }
}

/// On a mismatch, `HIMARK_PROPERTY_DUMP=<dir>` writes both paints as
/// PNGs there for eyes.
fn dump(name: &str, raster: &Raster) {
    let Some(dir) = std::env::var_os("HIMARK_PROPERTY_DUMP") else {
        return;
    };
    if let Some(png) = &raster.png {
        let path = std::path::PathBuf::from(dir).join(format!("{name}.png"));
        let _ = std::fs::write(&path, png);
        eprintln!("wrote {}", path.display());
    }
}

fn assert_same_pixels(
    a: &Raster,
    b: &Raster,
    rows: Range<usize>,
    context: &str,
) -> Result<(), TestCaseError> {
    let row = (a.width * 4) as usize;
    let a_bytes = &a.bytes[rows.start * row..rows.end * row];
    let b_bytes = &b.bytes;
    // Skia's analytic anti-aliasing of a rounded corner comes out a
    // unit or two different at a different device offset (a band
    // paints through a translated canvas). That is numerical noise,
    // not a different picture; a glyph or a fill out of place is
    // tens of units.
    const NOISE: u8 = 2;
    // And where the band's edge cuts THROUGH a corner's arc, Skia
    // chops the curve at the clip before flattening it, so the arc's
    // partially covered pixels land a fraction of a pixel away: the
    // paints are exact when the edge misses every arc, and off by a
    // few units on the arc's own pixels when it does not (measured
    // 2026-10-26 at every band top across a corner: three at most,
    // and the bound stays under this theme's box-to-page contrast,
    // or a corner painted straight would pass). Within a radius of
    // the band's edges, a pixel that sits on an edge in BOTH paints
    // — on a gradient between its neighbours across or along the
    // row — may differ by that much; a pixel that is fully inside
    // or outside a shape in either paint may not. "Between" allows
    // the noise too: the chopped arc's coverage can undershoot the
    // page colour by a level, which is still the edge, not a plateau
    // (the 2026-10-27 finding at a code box's bottom-right corner).
    const CHOP: u8 = NOISE + 2;
    let radius = grid()
        .length(theme().part(crate::theme::CodePanelChrome::KEY).radius)
        .0
        .ceil() as usize;
    let height = a_bytes.len() / row.max(1);
    let same = |x: &[u8], y: &[u8]| x.iter().zip(y).all(|(x, y)| x.abs_diff(*y) <= NOISE);
    let level = |pixel: &[u8]| pixel[..3].iter().map(|&v| u32::from(v)).sum::<u32>();
    let columns = row / 4;
    let on_edge = |bytes: &[u8], index: usize| {
        let (line, column) = (index / columns, index % columns);
        let at = |index: usize| level(&bytes[index * 4..index * 4 + 4]);
        let own = at(index);
        let slack = u32::from(NOISE) * 3;
        let between = |a: u32, b: u32| {
            a != b && a.min(b).saturating_sub(slack) <= own && own <= a.max(b) + slack
        };
        let across = column > 0 && column + 1 < columns && between(at(index - 1), at(index + 1));
        let along =
            line > 0 && line + 1 < height && between(at(index - columns), at(index + columns));
        across || along
    };
    let forgiven = |index: usize, x: &[u8], y: &[u8]| {
        let line = (index * 4) / row;
        (line < radius || line + radius >= height)
            && x.iter().zip(y).all(|(x, y)| x.abs_diff(*y) <= CHOP)
            && on_edge(a_bytes, index)
            && on_edge(b_bytes, index)
    };
    let same = |index: usize, x: &[u8], y: &[u8]| same(x, y) || forgiven(index, x, y);
    if a_bytes.len() == b_bytes.len()
        && a_bytes
            .chunks(4)
            .zip(b_bytes.chunks(4))
            .enumerate()
            .all(|(index, (x, y))| same(index, x, y))
    {
        return Ok(());
    }
    dump(&format!("{}-a", context.replace(' ', "_")), a);
    dump(&format!("{}-b", context.replace(' ', "_")), b);
    let first = a_bytes
        .iter()
        .zip(b_bytes)
        .position(|(x, y)| x != y)
        .unwrap_or(a_bytes.len().min(b_bytes.len()));
    let differing: Vec<_> = a_bytes
        .chunks(4)
        .zip(b_bytes.chunks(4))
        .enumerate()
        .filter(|(index, (x, y))| !same(*index, x, y))
        .collect();
    let sample: Vec<String> = differing
        .iter()
        .take(12)
        .map(|(index, (x, y))| {
            format!(
                "(row {} col {}: {:?} vs {:?})",
                rows.start + (index * 4) / row,
                (index * 4 % row) / 4,
                x,
                y
            )
        })
        .collect();
    prop_assert!(
        false,
        "{context}: {} pixels differ (lengths {} vs {}), first at row {} column {}: {}",
        differing.len(),
        a_bytes.len(),
        b_bytes.len(),
        rows.start + first / row,
        (first % row) / 4,
        sample.join(" "),
    );
    Ok(())
}

fn complete_editor(
    document: &mut Document,
    width: Pt,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
) -> EditorId {
    let editor = document.add_editor(
        width,
        None,
        EditorBuild::Complete,
        &[],
        store,
        ui,
        &theme(),
        fx!(),
    );
    settle(document);
    editor
}

fn surface_width() -> impl Strategy<Value = i32> {
    200i32..=800
}

/// After edits land and the repair worker settles, the editor paints
/// exactly what a fresh editor over the same document paints.
fn live_matches_fresh(spec: &Spec, width: i32, edits: &[EditSpec]) -> Result<(), TestCaseError> {
    let store = imba::store::Store::new();
    let ui = test_ui();
    let mut document = gen::build(spec);
    let editor = complete_editor(&mut document, Pt(width as f32), &store, ui);
    for edit in edits {
        if let Some(operation) = gen::resolve(document.text(), edit) {
            document.edit(&operation, &store, ui, &theme(), fx!());
        }
    }
    settle(&mut document);
    let height = document
        .content_height(editor)
        .ceil()
        .clamp(Pt(1.0), Pt(800.0));
    let live = paint(&document, editor, width, Pt::ZERO..height, &store, ui);

    let mut fresh_document = document.substance();
    let fresh_editor = complete_editor(&mut fresh_document, Pt(width as f32), &store, ui);
    let fresh = paint(
        &fresh_document,
        fresh_editor,
        width,
        Pt::ZERO..height,
        &store,
        ui,
    );
    assert_same_pixels(&live, &fresh, pixel_rows(Pt::ZERO..height), "live vs fresh")
}

/// A scrolled pane paints a band of the document; the band must be
/// the matching rows of a paint of the whole document, so nothing
/// appears or vanishes as the band moves. `top` is a fraction of the
/// document's height, `band` the band's height in rows.
fn band_matches_whole(spec: &Spec, width: i32, top: f32, band: i32) -> Result<(), TestCaseError> {
    let store = imba::store::Store::new();
    let ui = test_ui();
    let mut document = gen::build(spec);
    let editor = complete_editor(&mut document, Pt(width as f32), &store, ui);
    let total = document
        .content_height(editor)
        .ceil()
        .clamp(Pt(1.0), Pt(1200.0))
        .0 as i32;
    let whole = paint(
        &document,
        editor,
        width,
        Pt::ZERO..Pt(total as f32),
        &store,
        ui,
    );
    let top = (((total - 1) as f32) * top).floor() as i32;
    let bottom = (top + band).min(total);
    prop_assume!(bottom > top);
    let slice = paint(
        &document,
        editor,
        width,
        Pt(top as f32)..Pt(bottom as f32),
        &store,
        ui,
    );
    assert_same_pixels(
        &whole,
        &slice,
        pixel_rows(Pt(top as f32)..Pt(bottom as f32)),
        &format!("rows {top}..{bottom} of {total}"),
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, .. ProptestConfig::default() })]

    #[test]
    fn a_settled_editor_paints_the_pixels_of_a_fresh_editor(
        spec in gen::document_spec(),
        width in surface_width(),
        edits in proptest::collection::vec(gen::edit_spec(), 1..6),
    ) {
        live_matches_fresh(&spec, width, &edits)?;
    }

    /// Painting the same unchanged editor twice gives the same bytes:
    /// the second paint runs on the viewport memo and the shape cache,
    /// the first filled them.
    #[test]
    fn painting_twice_gives_the_same_pixels(
        spec in gen::document_spec(),
        width in surface_width(),
    ) {
        let store = imba::store::Store::new();
        let ui = test_ui();
        let mut document = gen::build(&spec);
        let editor = complete_editor(&mut document, Pt(width as f32), &store, ui);
        let height = document
        .content_height(editor)
        .ceil()
        .clamp(Pt(1.0), Pt(800.0));
        let first = paint(&document, editor, width, Pt::ZERO..height, &store, ui);
        let second = paint(&document, editor, width, Pt::ZERO..height, &store, ui);
        assert_same_pixels(&first, &second, pixel_rows(Pt::ZERO..height), "first vs second paint")?;
    }

    #[test]
    fn a_band_paints_the_matching_rows_of_the_whole_paint(
        spec in gen::document_spec(),
        width in surface_width(),
        top in 0.0f32..1.0,
        band in 16i32..=240,
    ) {
        band_matches_whole(&spec, width, top, band)?;
    }
}

/// The properties' shrunk findings, kept as plain tests: each input
/// below failed before its fix on 2026-10-26.
mod shrunk {
    use super::*;

    fn spec(source: &str, blocks: Vec<Block>, spans: Vec<(usize, f32, f32, Inline)>) -> Spec {
        Spec {
            source: source.to_owned(),
            blocks,
            spans,
        }
    }

    fn edits(list: &[(f32, f32, &str)]) -> Vec<EditSpec> {
        list.iter()
            .map(|(at, delete, insert)| EditSpec {
                at: *at,
                delete: *delete,
                insert: (*insert).to_owned(),
            })
            .collect()
    }

    /// Raw edits put newlines inside the caret's hard line; the
    /// editor's unhide overlay, refreshed only by caret commands,
    /// kept revealing the whole old line, so hidden text on the new
    /// neighbouring lines painted. Fix: an edit refreshes the unhide
    /// range of every editor.
    #[test]
    fn hidden_text_stays_hidden_on_lines_an_edit_split_off_the_carets() {
        let result = live_matches_fresh(
            &spec(
                "I  héllo I",
                vec![Block::Plain],
                vec![(0, 0.0, 0.9078731, Inline::Hidden)],
            ),
            326,
            &edits(&[
                (0.18251264, 0.0013235457, "-"),
                (0.7533604, 0.8934729, "\n\n"),
                (0.17117095, 0.067829534, "\n"),
                (0.11016279, 0.7215984, "\n\n"),
                (0.13075428, 0.0, "\n\n"),
            ]),
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// A code block runs past the band's last row; the band painted
    /// its box with a rounded bottom corner at the band's edge where
    /// the whole paint has a straight edge. Fix: a block cut by the
    /// band's edge bleeds its box past the band.
    #[test]
    fn a_block_cut_by_the_band_edge_paints_a_straight_edge() {
        let result = band_matches_whole(
            &spec(
                " xcraqogttnhamennbzrbxaejabjwfamkdehxzggsvncks 1. tab\tbed mvsbgqtqgibpobpubhdwfwbmtbtbjolhpostfrvccvowrfojmzx lfbjwwgjoxzkqqsfkxfjwimpzvlviqqkyngkqqdsuuanrrvswmbpkxseg pvvnaeyqlvidzlyjeijnmyreqkmxbzmjmmx héllo lorem\na sit  delta héllo blfdquyttswpjwyupwgabduatddhyzlzmoefablg\nnaïve amet ipsum ipsum héllo cucmgjqhctbueehesdnc sit tab\tbed 😀 \nalpha webssfrsqbtfunkykdanlkpdbhbbueejgr a  # gamma x😀y naïve # alpha\nemezpadzxakmnibmgeintbipknrkpxcdtwoqwrpenadszsdytei 1. a gamma",
                vec![
                    Block::CodeBlock,
                    Block::Plain,
                    Block::Plain,
                    Block::Header(2),
                    Block::Plain,
                ],
                vec![
                    (4, 0.10313814, 0.51982445, Inline::Emphasis),
                    (0, 0.22728512, 0.42378184, Inline::Link),
                    (2, 0.83468735, 0.51008755, Inline::Emphasis),
                    (4, 0.23670337, 0.6955425, Inline::Hidden),
                ],
            ),
            644,
            0.0035071315,
            236,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// A code block starting just above the band: the band's corner
    /// is drawn at a different device offset and its anti-aliasing
    /// comes out a unit different. Noise, tolerated as such; with the
    /// bleed the corner is out of the band anyway.
    #[test]
    fn a_block_starting_just_above_the_band_paints_the_same() {
        let result = band_matches_whole(
            &spec(
                "ipsum héllo a amet\n# dolor\nqiapastjfzubloihfvvsdrahxcxqcrlnrtbglzdrxsvfqloaauohfifolhv oihqtisvrytegodhthqsiybhdyhcvobbznvfzbuaxmgedejcnpz vrcqwzqnfthkzlxvwsywgqsjeknnbdobneoriayobj amet naïve I\n\ntab\tbed lorem ubuogahqcumkoreyukflprtowixtwsfdqbrqhovmnd amet tlsjyvcvnharsebribcuewdmjclqkaaxwdgtsrwcybdwf\nx😀y x😀y 1. I lorem tab\tbed",
                vec![
                    Block::Centered,
                    Block::Plain,
                    Block::ListItem,
                    Block::CodeBlock,
                    Block::ListItem,
                    Block::Header(1),
                ],
                vec![],
            ),
            295,
            0.30660635,
            26,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// The next line started a few pixels past the band's end, yet
    /// its code block box paints from above its top, into the band's
    /// last rows. A band takes in a line whose box reaches back into
    /// it.
    #[test]
    fn a_box_starting_just_past_the_band_paints_into_it() {
        let result = band_matches_whole(
            &spec(
                "usnxhgctjmcqsmmolvqcivumiagfollwkxcdkxbmif beta sit  # a 😀 mtsbierpsrubgtciuayakqf\n日本語  lorem مرحبا  🎉x x😀y tab\tbed 🎉x 😀 sit\nbymtydxxarunaeeysigegfhwohxprndkdaykgdfxjawesweauekeu  שלום ztfzoerepkeqnzivjefco I gamma naïve\n\n مرحبا dolor\n\n",
                vec![
                    Block::CodeBlock,
                    Block::Quote,
                    Block::Plain,
                    Block::CodeBlock,
                    Block::CodeBlock,
                    Block::Plain,
                ],
                vec![],
            ),
            563,
            0.4269801,
            117,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// A code box's bottom-right corner two rows below the band's
    /// top: on the arc, the band paint came out a level darker than
    /// the page where the whole paint still had a shade of the box —
    /// chopped-arc coverage undershooting, not a plateau. The edge
    /// test allows the noise.
    #[test]
    fn a_chopped_arc_may_undershoot_the_page_by_a_level() {
        let result = band_matches_whole(
            &spec(
                " # héllo dolor 1. I a\nمرحبا héllo  مرحبا dolor alpha\nipsum - 😀 🎉x héllo delta beta alpha עברית qvvsxgbpkwdysfrrhfslkmdaxpufozwymgbugyvfkvysaqotg עברית\n",
                vec![Block::CodeBlock, Block::ListItem, Block::Quote],
                vec![],
            ),
            659,
            0.17954165,
            75,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// A band whose top cuts through a box's bottom corner arcs:
    /// Skia chops the arc at the clip, so the arc's partial pixels
    /// drift a little, and the comparison forgives exactly that.
    #[test]
    fn a_box_top_two_rows_into_the_band_paints_the_same_corner() {
        let result = band_matches_whole(
            &spec(
                " héllo ipsum lorem  I alpha שלום  gamma עברית\n\n😀 a I  vnclowomrmnkyqhmxhrvihailaqldfkcjunrigqxbovqqbqljqof caerahmvcledjjxvfbbiuqpklktfwiczrvuowlpgvnkgehluuaadi alpha 😀 lorem héllo\nalpha\nnbxymuzsugavojxfqmkugk x😀y - alpha naïve 1. x😀y a-שלום\ngamma naïve kymamjnmqrsbofbwsdlegnljnlakmfewmohmemjbcqetjocza 😀 lorem I #  日本語 😀 1.\n# ipsum עברית  delta sit # 日本語 a-שלום hfbrsdmparlykopbimqfffrfxgoiihyblhdrqmhbixdepwfwqfpre\n beta #\n",
                vec![
                    Block::Plain,
                    Block::CodeBlock,
                    Block::Quote,
                    Block::Plain,
                    Block::Plain,
                    Block::Plain,
                    Block::Header(1),
                    Block::Plain,
                ],
                vec![],
            ),
            321,
            0.17533548,
            149,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// The same drift on the arc's pixel in the first column, where
    /// there is no neighbour to the left: the edge shows along the
    /// column instead.
    #[test]
    fn an_arc_pixel_in_the_first_column_is_an_edge_pixel_too() {
        let result = band_matches_whole(
            &spec(
                "tab\tbed\n\n  tab\tbed # beta\na עברית 🎉x fhidemihjsmzlyleljbcfkrsgilhohuetlu  héllo - 日本語 😀\ntab\tbed x😀y # 日本語\nhéllo delta # amet tab\tbed delta ipsum x😀y I amet 😀\n-  مرحبا - -    alpha - jxodswtbgyjvudbljofleyh",
                vec![
                    Block::Quote,
                    Block::Plain,
                    Block::Quote,
                    Block::Quote,
                    Block::Plain,
                    Block::CodeBlock,
                    Block::Quote,
                ],
                vec![],
            ),
            393,
            0.59325993,
            216,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }

    /// A content-hugging box whose widest line lies outside the
    /// band: the band painted the box as wide as the lines it had,
    /// the whole paint as wide as the run.
    #[test]
    fn a_box_run_is_as_wide_as_its_widest_line_outside_the_band() {
        let result = band_matches_whole(
            &spec(
                "amet tab\tbed 🎉x kgsyhorlqwsglkwntulkmifovxi rswqqrpubhozekbijtqmerpnxnjcsgnnqchjkj\na beta - 🎉x héllo  مرحبا naïve \na-שלום tab\tbed עברית jvspvdsrvwuyjgkwjujluqwmcl\nipsum amet gamma poagdylkqoesjaippesuktyrhqumefdpmudpquiccgmtvwqhejzlcavi 1.\n",
                vec![Block::Quote, Block::CodeBlock, Block::CodeBlock, Block::ListItem],
                vec![],
            ),
            268,
            0.08045857,
            200,
        );
        if let Err(failure) = result {
            panic!("{failure}");
        }
    }
}
