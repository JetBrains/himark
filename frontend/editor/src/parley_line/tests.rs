// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use crate::theme::ThemeStyles as _;
use gfx::Painter as _;
use gfx::Pt;

/// The spike's parity meter: both roads shape the SAME bytes
/// (the embedded face), paint through skia, and the diff metric
/// prints — the number that prices the migration.

/// The shaper of the test thread's kept ctx — the same road the
/// app walks, with the editor's embedded faces in its world.
fn shaper() -> std::rc::Rc<crate::parley_line::Shaper> {
    crate::parley_line::shaper(crate::test_document::test_ui())
}

#[test]
fn parley_shapes_paints_and_answers_geometry() {
    let text = "fn main() { простой текст } -> done";
    let theme = crate::theme::embedded();
    let styles = theme.styles();
    let base = styles.base();
    let size = base.font_size.expect("theme carries a base size");
    let color = base.color.expect("theme carries a base ink");

    let line = shaper().shape(
        text,
        crate::embedded_fonts::FAMILY,
        size,
        &[SpanStyle::plain(color)],
    );
    assert!(line.width() > Pt(0.0), "the line has advance");
    assert!(line.first_baseline().is_some(), "the line has a baseline");

    // Caret x is monotonic over char boundaries.
    let mut last = Pt(-1.0);
    for (byte, _) in text.char_indices() {
        let x = line.caret_x(byte);
        assert!(
            x >= last - Pt(0.01),
            "caret x goes backwards at byte {byte}: {x} < {last}"
        );
        last = x;
    }

    // Selection rects cover a middle word.
    let from = text.find("простой").unwrap();
    let rects = line.rects(from..from + "простой".len());
    assert!(!rects.is_empty(), "selection has geometry");

    // Paint both roads side by side; the diff metric is the
    // spike's deliverable, printed for the record.
    let paint_to = |painter: &dyn Fn(&gfx::Canvas<'_>)| -> Vec<u8> {
        let mut surface = gfx_raster::raster_tuple((900, 60)).expect("surface");
        let canvas = &surface.canvas();
        canvas.clear(gfx::Color::WHITE);
        painter(canvas);
        let image = surface.snapshot();
        let pixmap = &image;
        pixmap.bytes().to_vec()
    };

    let parley_pixels = paint_to(&|canvas| {
        line.paint(
            canvas,
            crate::test_document::test_grid(),
            (Pt(0.0), Pt(2.0)),
        )
    });
    assert!(
        parley_pixels.iter().any(|byte| *byte != 0xff),
        "parley painted something"
    );

    let shaped = crate::shaped_line::ShapedLine::placeholder(
        text,
        None,
        color,
        crate::test_document::test_ui(),
        &theme,
        Pt(450.0),
        Pt(0.0),
    );
    let skparagraph_pixels =
        paint_to(&|canvas| shaped.paint(canvas, crate::test_document::test_grid(), Pt(2.0)));

    let mut diff_sum: u64 = 0;
    let mut diff_pixels = 0usize;
    for (a, b) in parley_pixels.chunks(4).zip(skparagraph_pixels.chunks(4)) {
        let delta: u64 = a
            .iter()
            .zip(b)
            .map(|(x, y)| (*x as i64 - *y as i64).unsigned_abs())
            .sum();
        diff_sum += delta;
        if delta > 32 {
            diff_pixels += 1;
        }
    }
    let total = parley_pixels.len() / 4;
    eprintln!(
        "[parley-parity] width parley {:.1} vs sk {:.1}; mean channel diff {:.2}; {}/{} pixels differ",
        line.width(),
        {
            let (left, right) = shaped.extent_for_test();
            right - left
        },
        diff_sum as f64 / (total as f64 * 4.0),
        diff_pixels,
        total
    );
    // Catastrophe floor only — tofu or a blank road fails; honest
    // shaper differences do not.
    assert!(
        (diff_pixels as f64) < total as f64 * 0.25,
        "the two roads disagree on more than a quarter of the canvas"
    );
}

/// THE WATCH: fallback quality over the glyphs our users actually
/// type. Pixel parity is not the goal — tofu is the failure.
/// Hard classes (CJK, emoji) fail the test; known-risk classes
/// (U+276F prompt arrows, Nerd Font private-use glyphs — fontique
/// falls back per SCRIPT, not per character) report loudly and
/// keep watching.
#[cfg(target_os = "macos")]
#[test]
fn fallback_corpus_keeps_its_eyes_open() {
    let corpus: &[(&str, &str, bool)] = &[
        ("ascii", "fn main() -> done", true),
        ("cyrillic", "простой текст", true),
        ("cjk-zh", "中文排版测试", true),
        ("cjk-ja", "日本語の組版", true),
        ("korean", "한국어 조판", true),
        ("arabic", "نص عربي", true),
        ("emoji", "👍 🚀 😀", true),
        ("emoji-zwj", "👨‍👩‍👧‍👦", true),
        ("emoji-tone", "👍🏽", true),
        ("prompt-arrow", "❯ ❮", false),
        ("powerline", "\u{e0b0}\u{e0b2}", false),
        ("math", "∑ ∀x ∈ ℝ", false),
        ("box-drawing", "┌─┬─┐│└┘", false),
    ];

    let mut failures = Vec::new();
    for (name, text, must) in corpus {
        let line = shaper().shape(
            text,
            "Menlo",
            Pt(24.0),
            &[SpanStyle::plain(gfx::Color::BLACK)],
        );
        let (families, notdefs, total) = shaper().coverage_for_test(&line);
        let verdict = if notdefs == 0 { "ok" } else { "TOFU" };
        eprintln!(
            "[fallback] {name:<13} {verdict:<4} {notdefs}/{total} notdef; fonts: {}",
            families.join(", ")
        );
        if notdefs > 0 && *must {
            failures.push(format!("{name}: {notdefs}/{total} notdef in {text:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "hard fallback classes carry tofu:\n{}",
        failures.join("\n")
    );
}

/// Styled spans carry their colors and weights into the blobs.
#[test]
fn styled_spans_reach_the_blobs() {
    let text = "plain BOLD colored";
    let bold_from = text.find("BOLD").unwrap();
    let color_from = text.find("colored").unwrap();
    let line = shaper().shape(
        text,
        crate::embedded_fonts::FAMILY,
        Pt(24.0),
        &[
            SpanStyle::plain(gfx::Color::BLACK),
            SpanStyle {
                bold: true,
                ..SpanStyle::plain(gfx::Color::BLACK)
            }
            .at(bold_from),
            SpanStyle::plain(gfx::Color::RED).at(color_from),
        ],
    );
    let blobs = line.blobs();
    assert!(
        blobs.len() >= 2,
        "styled runs split into blobs: {}",
        blobs.len()
    );
    assert!(
        blobs.iter().any(|(_, color)| *color == gfx::Color::RED),
        "the colored span kept its ink"
    );
}

/// The editor chain must land on a MONOSPACE face even when its
/// first names are unenumerable (the A/B's catch: "SF Mono" is
/// hidden on some systems; falling to a proportional default
/// dragged caret and band rects with it).
#[cfg(target_os = "macos")]
#[test]
fn the_editor_family_chain_lands_monospace() {
    let families = [
        "SF Mono",
        "Menlo",
        "JetBrains Mono",
        "Consolas",
        "monospace",
    ];
    let narrow = shaper().shape_with_families(
        "iiiiiiiiii",
        &families,
        Pt(24.0),
        None,
        &[SpanStyle::plain(gfx::Color::BLACK)],
    );
    let wide = shaper().shape_with_families(
        "mmmmmmmmmm",
        &families,
        Pt(24.0),
        None,
        &[SpanStyle::plain(gfx::Color::BLACK)],
    );
    eprintln!(
        "[parley-family] i-run {:.1} vs m-run {:.1}",
        narrow.width(),
        wide.width()
    );
    assert!(
        (narrow.width() - wide.width()).abs() < Pt(0.5),
        "the chain resolved to a proportional face: i {} vs m {}",
        narrow.width(),
        wide.width()
    );
}

/// Which face actually serves BOLD through the editor chain — the
/// "not bold enough" diagnosis.
#[cfg(target_os = "macos")]
#[test]
fn bold_runs_resolve_a_bold_cut() {
    let text = "normal BOLDBOLD normal";
    let from = text.find("BOLD").unwrap();
    let to = from + "BOLDBOLD".len();
    let line = shaper().shape_with_families(
        text,
        &["SF Mono", "Menlo", "monospace"],
        Pt(24.0),
        None,
        &[
            SpanStyle::plain(gfx::Color::BLACK),
            SpanStyle {
                bold: true,
                ..SpanStyle::plain(gfx::Color::BLACK)
            }
            .at(from),
            SpanStyle::plain(gfx::Color::BLACK).at(to),
        ],
    );
    let report = shaper().face_report_for_test(&line);
    for (postscript, embolden, weight) in &report {
        eprintln!("[parley-bold] run face {postscript:?} embolden {embolden} weight {weight:?}");
    }
    assert!(
        report.iter().any(|(name, embolden, _)| {
            name.as_deref().map_or(false, |n| n.contains("Bold")) || *embolden
        }),
        "no run resolved a bold cut nor synthesized one: {report:?}"
    );
}

/// The variable-font law: skia must rasterize the INSTANCE fontique
/// shaped. We measure every run's glyphs with the bridged skia
/// typeface and demand the advances agree with parley's — on a
/// variable font (JetBrains Mono), handing skia the bare default
/// instance fails this by a growing margin along the line.
#[cfg(target_os = "macos")]
#[test]
fn variable_fonts_rasterize_the_shaped_instance() {
    let text = "weights wander when instances differ 0123456789";
    // The bundled code font must answer its own name — regular AND
    // a real Bold cut, not an emboldened fake.
    for bold in [false, true] {
        let line = shaper().shape_with_families(
            text,
            &["JetBrains Mono"],
            Pt(16.0),
            None,
            &[SpanStyle {
                bold,
                ..SpanStyle::plain(gfx::Color::BLACK)
            }],
        );
        let report = shaper().face_report_for_test(&line);
        let want = if bold {
            "JetBrainsMono-Bold"
        } else {
            "JetBrainsMono-Regular"
        };
        assert!(
            report
                .iter()
                .all(|(name, _, _)| name.as_deref() == Some(want)),
            "bundled code font did not serve bold={bold}: {report:?}"
        );
    }
    // system-ui is NOT asserted on purpose: SF's advances cannot
    // agree across engines (CoreText applies the trak table per
    // point size, harfrust does not) — which is why carets and
    // clicks route through the SAME layout that painted, instead
    // of demanding parity.
    for (families, bold) in [
        (vec!["JetBrains Mono", "Menlo", "monospace"], false),
        (vec!["JetBrains Mono", "Menlo", "monospace"], true),
        (vec!["SF Mono", "Menlo", "monospace"], true),
    ] {
        let line = shaper().shape_with_families(
            text,
            &families,
            Pt(16.0),
            None,
            &[SpanStyle {
                bold,
                ..SpanStyle::plain(gfx::Color::BLACK)
            }],
        );
        for (face, vars, ours, theirs) in shaper().bridge_advances_for_test(&line) {
            eprintln!(
                "[parley-vf] {families:?} bold={bold} face {face:?} vars {vars:?} parley {ours:.2} skia {theirs:.2}"
            );
            assert!(
                (ours - theirs).abs() < 0.5,
                "advance drift {families:?} bold={bold}: parley {ours} vs skia {theirs} (face {face:?}, vars {vars:?})"
            );
        }
    }
}

/// The goal-column law: the x a caret reports must map back to the
/// same byte — vertical motion round-trips through (caret_x,
/// byte_at_point).
#[test]
fn caret_x_round_trips_through_hit_testing() {
    let text = "a long first line";
    let line = shaper().shape_with_families(
        text,
        &["JetBrains Mono"],
        Pt(14.0),
        None,
        &[SpanStyle::plain(gfx::Color::BLACK)],
    );
    for byte in 0..=text.len() {
        let x = line.caret_x(byte);
        let hit = line.byte_at_point(x, line.height() / 2.0);
        assert_eq!(
            hit, byte,
            "byte {byte} reported x {x} but that x hits byte {hit}"
        );
    }
}

/// The bridge caches must be STABLE: fontique blob ids and
/// variation coords repeat across shapes, so re-shaping the same
/// styles can never miss into the expensive roads again (the
/// per-miss SkFontMgr_NewSystem flame: every new combo re-sorted
/// the machine's font list and instantiated whole families).
#[cfg(target_os = "macos")]
#[test]
fn typeface_bridge_caches_hold_across_shapes() {
    let shape = |text: &str| {
        for (families, bold) in [
            (vec!["JetBrains Mono", "monospace"], false),
            (vec!["JetBrains Mono", "monospace"], true),
            (vec!["system-ui"], false),
            (vec!["system-ui"], true),
        ] {
            let line = shaper().shape_with_families(
                text,
                &families,
                Pt(15.0),
                None,
                &[SpanStyle {
                    bold,
                    ..SpanStyle::plain(gfx::Color::BLACK)
                }],
            );
            assert!(!line.blobs().is_empty());
        }
    };
    shape("the first pass fills every cache");
    let first = shaper().bridge_sizes_for_test();
    for round in 0..20 {
        shape(&format!("round {round} re-shapes the same styles"));
    }
    let second = shaper().bridge_sizes_for_test();
    // Only the context-local cache is isolated enough to pin: the
    // process-wide face registry is shared with every concurrently
    // running test.
    assert_eq!(
        first.0, second.0,
        "the same styles missed the bridge caches on re-shape"
    );
    // The second count is the PROCESS-WIDE registry — concurrent
    // tests feed it too, so only the context-local bound holds.
    assert!(
        first.0 <= 8,
        "first pass already minted too many faces: bases {}, instanced {}",
        first.0,
        first.1
    );
}
