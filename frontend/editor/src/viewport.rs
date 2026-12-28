// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use crate::theme::ThemeStyles as _;
use std::ops::Range;

use gfx::{Canvas, Color, Grid, Paint, Pt, Rect};

use crate::markup::{BlockStyle, InlayMetrics, TextDecorationInterval};
use crate::shaped_line::{line_text_x, ShapedLine};

#[derive(Clone)]
pub(crate) struct ViewportLine {
    pub(crate) byte_start: u32,
    pub(crate) byte_end: u32,

    pub(crate) top: Pt,

    pub(crate) spacer: Pt,
    pub(crate) height: Pt,

    pub(crate) text_top: Pt,

    pub(crate) x: Pt,
    pub(crate) marks: BlockStyle,

    /// For a content-hugging box: the styled interval the box is,
    /// and how far its content reaches. A box is ITS interval's: two
    /// boxes standing next to each other stay two boxes, each as
    /// wide as its own lines (the 2026-10-26 property finding: a band
    /// painted a code block as wide as its rows, the whole paint as
    /// wide as the block after it).
    pub(crate) box_extent: Option<(Range<u32>, Pt)>,
    pub(crate) inlays: InlayMetrics,

    #[allow(dead_code)]
    pub(crate) inline: Range<usize>,
    #[allow(dead_code)]
    pub(crate) hidden: Range<usize>,

    pub(crate) shaped: Option<std::rc::Rc<ShapedLine>>,

    pub(crate) hard_line: Option<u32>,

    pub(crate) foldable: Option<LineFoldable>,

    pub(crate) baseline: Option<Pt>,

    pub(crate) diff: Option<DiffLineKind>,

    /// For the band's first and last line only: the neighbouring
    /// hard line outside the band carries the same rectangular
    /// background, so the box is cut by the band's edge, not ended.
    pub(crate) box_continues_above: bool,
    pub(crate) box_continues_below: bool,
}

impl ViewportLine {
    /// The vertical extent of the before-cards that stand above the row.
    pub(crate) fn before_extent(&self) -> Option<Range<Pt>> {
        (self.inlays.before_height > Pt::ZERO)
            .then(|| self.text_top - self.inlays.before_height..self.text_top)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DiffLineKind {
    Added,

    Modified,

    DeletedAbove,
}

/// Classifies visible rows against THE diff markup — the hunk entry
/// every tracked diff maintains (docs/editor/scroll-stripe.md §7): one
/// `Diff*`-styled interval per hunk, target coordinates, shifted at
/// the edit door. The pane's washes and the scroll track read the
/// same entry; the three faces can never disagree.
struct StripeWalk<'a> {
    iter: crate::markup::RecursiveQuery<'a>,

    peeked: Option<(Range<u32>, crate::theme::StyleId)>,

    active: Vec<(Range<u32>, crate::theme::StyleId)>,
}

impl<'a> StripeWalk<'a> {
    fn new(markup: &'a crate::markup::Markup, from: u32) -> Self {
        let mut iter = markup.query(from..u32::MAX, intervals::Order::Ascending);
        let peeked = Self::pull(&mut iter);
        Self {
            iter,
            peeked,
            active: Vec::new(),
        }
    }

    fn pull(
        iter: &mut crate::markup::RecursiveQuery<'a>,
    ) -> Option<(Range<u32>, crate::theme::StyleId)> {
        iter.find_map(|hit| match hit.value {
            crate::markup::Decoration::Styled { id, .. } => Some((hit.range.clone(), *id)),
            _ => None,
        })
    }

    fn classify(&mut self, range: Range<u32>) -> Option<DiffLineKind> {
        use crate::theme::StyleId;
        while let Some((peeked, _)) = &self.peeked {
            if peeked.start >= range.end {
                break;
            }
            let entered = self.peeked.take().expect("peeked");
            self.active.push(entered);
            self.peeked = Self::pull(&mut self.iter);
        }
        // A zero-length interval is a deletion MARKER at its point;
        // it belongs to the row whose start it sits at.
        self.active.retain(|(hit, _)| {
            hit.end > range.start || (hit.start == hit.end && hit.start >= range.start)
        });

        let mut added_overlap = 0u32;
        let mut modified = false;
        let mut deleted_at_start = false;
        let mut deleted_inside = false;
        for (hit, style) in &self.active {
            match style {
                StyleId::DiffAdded => {
                    let overlap_start = hit.start.max(range.start);
                    let overlap_end = hit.end.min(range.end);
                    added_overlap += overlap_end.saturating_sub(overlap_start);
                }
                StyleId::DiffModified => {
                    if hit.start < range.end && hit.end > range.start {
                        modified = true;
                    }
                }
                StyleId::DiffDeleted => {
                    if hit.start == range.start {
                        deleted_at_start = true;
                    } else if hit.start > range.start && hit.start < range.end {
                        deleted_inside = true;
                    }
                }
                _ => {}
            }
        }
        let row = range.end.saturating_sub(range.start);
        if row > 0 && added_overlap >= row {
            Some(match deleted_at_start {
                true => DiffLineKind::Modified,
                false => DiffLineKind::Added,
            })
        } else if added_overlap > 0 || modified || deleted_inside {
            Some(DiffLineKind::Modified)
        } else if deleted_at_start {
            Some(DiffLineKind::DeletedAbove)
        } else {
            None
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct LineFoldable {
    pub(crate) range: Range<u32>,
    pub(crate) folded: bool,

    pub(crate) spin: f32,
}

pub(crate) struct EditorViewport {
    pub(crate) lines: Vec<ViewportLine>,
    pub(crate) inline: Vec<TextDecorationInterval>,
    pub(crate) hidden: Vec<Range<u32>>,

    pub(crate) selections: Vec<Range<u32>>,
    pub(crate) layout_width: Pt,

    pub(crate) tail_spacer: Option<(Pt, Pt)>,

    /// The band cache's address: which document/editor these lines
    /// rasterize for.
    token: crate::document::DocumentToken,
    editor: crate::editor::EditorId,
}

impl EditorViewport {
    fn selections_in(&self, start: u32, end: u32) -> &[Range<u32>] {
        let from = self.selections.partition_point(|range| range.end <= start);
        let to = from + self.selections[from..].partition_point(|range| range.start < end);
        &self.selections[from..to]
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        document: &crate::document::Document,
        editor: crate::editor::EditorId,
        band: Range<Pt>,
        focused: bool,
        gutter: bool,
        stripes: Option<crate::diff::DiffId>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &crate::theme::Theme,
    ) -> Self {
        let state = document.editor(editor);
        let layout = &state.layout;
        let extras = document.extras_keyed(editor);
        let overlaid = crate::markup::OverlaidMarkup::new(document.markup(), &extras);
        let layout_width = layout.layout_width();
        let measure = crate::markup::InlayMeasure {
            width: layout_width,
            store,
            ui,
        };

        let text_focused = focused && state.focus == crate::editor_view::EditorFocus::Text;
        let selections: Vec<Range<u32>> = match text_focused {
            true => state
                .carets
                .carets()
                .iter()
                .filter(|caret| caret.has_selection())
                .map(|caret| caret.selection())
                .collect(),
            false => Vec::new(),
        };

        let mut viewport = Self {
            lines: Vec::with_capacity(64),
            inline: Vec::with_capacity(64),
            hidden: Vec::with_capacity(16),
            selections,
            layout_width,
            tail_spacer: None,
            token: document.token(),
            editor,
        };
        if layout.is_empty() {
            return viewport;
        }

        let probing = crate::env_flags::paint_probe();
        let probe = probing.then(std::time::Instant::now);

        crate::shape_cache::begin_build();
        let markup_changed_since =
            |since: u64, range: Range<u32>| document.markup_changed_in(since, range);
        let stamp = crate::shape_cache::ShapeStamp {
            token: document.token(),
            editor,
            revision: document.revision(),
            markup_generation: document.markup_generation(),
            markup_changed_since: &markup_changed_since,
            theme: theme.name_shared(),
            width_bits: layout_width.0.to_bits(),
        };

        let mut view = document.text().view();

        let mut box_cache: Option<(Range<u32>, Pt)> = None;
        let (mut cursor, mut document_y, mut byte_start) = layout.cursor_at_y(band.start);

        // The stripe walk seeds LAZILY at the first derived line, so
        // a memo-hit run costs nothing and the next miss re-seeds
        // from its own byte — the same contract as the marks sweep.
        let stripe_markup = (gutter)
            .then_some(stripes)
            .flatten()
            .and_then(|id| document.diff(id))
            .and_then(|entry| document.feature_markup(entry.markup()));
        let mut stripe_walk: Option<StripeWalk<'_>> = None;

        let memo_stamp = crate::viewport_cache::BuildStamp {
            token: document.token(),
            editor,
            revision: document.revision(),
            markup_generation: document.markup_generation(),
            theme: theme.name_shared(),
            width_bits: layout_width.0.to_bits(),
            focused: text_focused,
            gutter,
            stripes,
            selections: viewport.selections.clone(),
            marked: state.marked.clone(),
            hovered: state.hovered_link.clone(),
        };
        let memo = crate::viewport_cache::take(&memo_stamp);
        let mut memo_hits = 0usize;
        let mut inline_scratch = Vec::new();
        let mut hidden_scratch = Vec::new();

        let mut carried_spacer = Pt::ZERO;
        let mut shaped_lines = 0usize;

        const FOLD_CHUNK: u32 = 4096;
        let mut foldable_chunk: Vec<Range<u32>> = Vec::new();
        let mut foldable_chunk_range = 0u32..0u32;
        let mut foldable_at = 0usize;

        // The band is swept in CONTIGUOUS VISIBLE SEGMENTS: the
        // sweep opens lazily at each segment's first line and is
        // DROPPED at every collapsed run (a fold, or a windowed
        // fragment's prefix — the zero-height items carrying bytes).
        // A fresh query then seeks past the gap in the interval
        // tree, so the gap's markup is never pulled: without the
        // split, one fold squashing a large file made the next
        // line's sweep swallow the whole gap — linear per frame
        // (the DiffCanvas trace, 2026-09-17).
        let mut marks_sweep: Option<crate::markup::LineMarksSweep<'_>> = None;

        let probe_byte_start = byte_start;
        let mut probe_iterations = 0usize;
        let mut probe_flat = 0usize;
        loop {
            probe_iterations += 1;
            let item = cursor.element();
            let byte_end = byte_start.saturating_add(item.byte_size);

            if item.height <= Pt::ZERO {
                probe_flat += 1;
                if item.byte_size > 0 {
                    // A collapsed run ends the segment — the next
                    // visible line re-seeds the sweep past the gap.
                    marks_sweep = None;
                }
                document_y += item.height + item.spacer_above;
                carried_spacer += item.spacer_above;
                if !cursor.advance() {
                    break;
                }
                byte_start = byte_end;
                continue;
            }
            let line_range = byte_start..byte_end;
            let item_top = document_y + item.spacer_above;
            document_y += item.height + item.spacer_above;

            // A line's box paints from `top_offset` above its top, so a
            // line starting just past the band still paints into it:
            // the band takes it in (the 2026-10-26 property finding:
            // a code block's top edge missing from a band's last rows).
            let reach = theme.part(crate::theme::CodePanelChrome::KEY).top_offset;
            if item_top - reach > band.end {
                let spacer = item.spacer_above + carried_spacer;
                if spacer > Pt(0.25) && item_top - spacer < band.end {
                    viewport.tail_spacer = Some((item_top - spacer, spacer));
                }
                break;
            }

            // The memo short-circuit: the previous build already
            // derived this line under the SAME inputs — reuse it and
            // drop the sequential walks, which re-seed at the next
            // derived line exactly like after a collapsed run.
            if let Some(cached) = crate::viewport_cache::hit(
                &memo,
                byte_start,
                byte_end,
                item_top,
                item.height,
                item.spacer_above + carried_spacer,
            ) {
                memo_hits += 1;
                carried_spacer = Pt::ZERO;
                marks_sweep = None;
                stripe_walk = None;
                viewport.lines.push(cached);
                if !cursor.advance() {
                    break;
                }
                byte_start = byte_end;
                continue;
            }

            let (marks, inlays) = marks_sweep
                .get_or_insert_with(|| overlaid.line_marks_sweep(byte_start, Some(measure)))
                .line(line_range.clone(), &mut inline_scratch, &mut hidden_scratch);

            if gutter
                && (line_range.end > foldable_chunk_range.end
                    || line_range.start < foldable_chunk_range.start)
            {
                foldable_chunk.clear();
                let from = line_range.start;
                let to = line_range.end.max(from.saturating_add(FOLD_CHUNK));
                document.foldables_into(from..to, &mut foldable_chunk);
                foldable_chunk_range = from..to;
                foldable_at = 0;
            }

            let inline_start = viewport.inline.len();
            viewport.inline.extend(inline_scratch.iter().cloned());

            // Inline decoration intervals are LINE-LOCAL, like the
            // sweep's (`classify_line_marks` rebases by the line
            // start); an absolute range maps out of the display
            // tables and silently vanishes.
            if let Some(marked) = &state.marked {
                let lo = marked.start.max(byte_start);
                let hi = marked.end.min(byte_end);
                if lo < hi {
                    viewport.inline.push(TextDecorationInterval {
                        range: lo - byte_start..hi - byte_start,
                        id: crate::theme::StyleId::Composing,
                        weight: crate::markup::StyleWeight::OVERLAY,
                    });
                }
            }
            if let Some(hovered) = &state.hovered_link {
                let lo = hovered.start.max(byte_start);
                let hi = hovered.end.min(byte_end);
                if lo < hi {
                    viewport.inline.push(TextDecorationInterval {
                        range: lo - byte_start..hi - byte_start,
                        id: crate::theme::StyleId::Link,
                        weight: crate::markup::StyleWeight::OVERLAY,
                    });
                }
            }
            if viewport.inline.len() > inline_start + 1
                && (state.marked.is_some() || state.hovered_link.is_some())
            {
                // The shaping walk requires start-ordered decorations
                // (`add_text_slice` never looks back); the state
                // intervals appended behind the sweep's sorted spans
                // must fold into that order.
                viewport.inline[inline_start..].sort_by_key(|interval| interval.range.start);
            }
            let inline_end = viewport.inline.len();
            let hidden_start = viewport.hidden.len();
            viewport.hidden.extend(hidden_scratch.iter().cloned());
            let hidden_end = viewport.hidden.len();

            let resolved = marks.resolved(theme);
            let text_top = item_top + inlays.above_height;

            let shaped = if resolved.rule.is_some() || inlays.has_instead() {
                None
            } else {
                let selected = !viewport.selections_in(byte_start, byte_end).is_empty();

                let marked = state.marked.as_ref().and_then(|marked| {
                    let lo = marked.start.max(byte_start);
                    let hi = marked.end.min(byte_end);
                    (lo < hi).then_some(lo..hi)
                });
                let hovered = state.hovered_link.as_ref().and_then(|hovered| {
                    let lo = hovered.start.max(byte_start);
                    let hi = hovered.end.min(byte_end);
                    (lo < hi).then_some(lo..hi)
                });
                Some(crate::shape_cache::shaped(
                    &stamp,
                    line_range.clone(),
                    selected,
                    marked,
                    hovered,
                    || {
                        shaped_lines += 1;
                        ShapedLine::new(
                            &mut view,
                            overlaid,
                            line_range.clone(),
                            &marks,
                            &viewport.inline[inline_start..inline_end],
                            &viewport.hidden[hidden_start..hidden_end],
                            theme,
                            crate::markup::InlayMeasure {
                                width: layout_width,
                                store,
                                ui,
                            },
                            Pt::ZERO,
                            selected,
                        )
                    },
                ))
            };

            let baseline = gutter
                .then(|| {
                    shaped
                        .as_ref()
                        .and_then(|shaped| shaped.first_baseline())
                        .map(|paragraph_baseline| text_top + paragraph_baseline)
                })
                .flatten();

            let hard_line = (gutter && !inlays.has_instead())
                .then(|| starts_hard_line(&mut view, byte_start))
                .flatten()
                .map(|_| view.line_at(byte_start as usize).0 as u32 + 1);

            while foldable_at < foldable_chunk.len()
                && foldable_chunk[foldable_at].start < line_range.start
            {
                foldable_at += 1;
            }
            let first_foldable = foldable_chunk
                .get(foldable_at)
                .filter(|range| gutter && range.start < line_range.end);
            let foldable = first_foldable.map(|range| {
                let standing = document.fold_matching(editor, range);
                let spin = standing
                    .and_then(|key| document.fold_chip_at(key))
                    .map_or(0.0, |chip| {
                        chip.spin(theme.part(crate::theme::FoldChipChrome::KEY).height)
                    });
                LineFoldable {
                    range: range.clone(),
                    folded: standing.is_some(),
                    spin,
                }
            });

            let diff = stripe_markup.and_then(|markup| {
                stripe_walk
                    .get_or_insert_with(|| StripeWalk::new(markup, byte_start))
                    .classify(byte_start..byte_end)
            });

            let box_extent = resolved
                .background
                .filter(|background| background.kind == crate::theme::BackgroundKind::Box)
                .map(|_| match &box_cache {
                    Some((range, extent)) if range.contains(&byte_start) => {
                        (range.clone(), *extent)
                    }
                    _ => {
                        let range =
                            overlaid
                                .styled_range_at(byte_start, |id| {
                                    theme.styles().attributes(id).background.is_some_and(
                                        |background| {
                                            background.kind == crate::theme::BackgroundKind::Box
                                        },
                                    )
                                })
                                .unwrap_or(byte_start..byte_end);
                        let extent = layout.max_width_in(range.clone());
                        box_cache = Some((range.clone(), extent));
                        (range, extent)
                    }
                });
            viewport.lines.push(ViewportLine {
                byte_start,
                byte_end,
                top: item_top,
                spacer: item.spacer_above + std::mem::take(&mut carried_spacer),
                height: item.height,
                text_top,
                x: line_text_x(Pt::ZERO, &resolved),
                marks,
                box_extent,
                inlays,
                inline: inline_start..inline_end,
                hidden: hidden_start..hidden_end,
                shaped,
                hard_line,
                foldable,
                baseline,
                diff,
                box_continues_above: false,
                box_continues_below: false,
            });

            if !cursor.advance() {
                break;
            }
            byte_start = byte_end;
        }

        // The band's edges: does the box of the first or last line go
        // on past the band? A run merges on colour and x, so that is
        // what the neighbouring hard line is asked.
        {
            let rectangular = |resolved: &crate::theme::TextAttributes| {
                resolved
                    .background
                    .filter(|background| {
                        matches!(
                            background.kind,
                            crate::theme::BackgroundKind::Block | crate::theme::BackgroundKind::Box
                        )
                    })
                    .map(|background| (background.color, line_text_x(Pt::ZERO, resolved)))
            };
            let text_count = view.byte_count().min(u32::MAX as usize) as u32;
            // The neighbouring hard line's background and, for a box
            // that hugs its content, which box it is.
            let mut neighbour = |byte: u32| -> Option<(Color, Pt, Option<(Range<u32>, Pt)>)> {
                let line = view.line_at(byte as usize);
                let start = view.line_start_offset(line).min(u32::MAX as usize) as u32;
                let end = view.line_end_offset(line).min(u32::MAX as usize) as u32;
                let mut inline = Vec::new();
                let mut hidden = Vec::new();
                let marks = overlaid.marks_inline_hidden_in(
                    start..end.max(start + 1),
                    &mut inline,
                    &mut hidden,
                );
                let resolved = marks.resolved(theme);
                let (color, x) = rectangular(&resolved)?;
                let extent = resolved
                    .background
                    .filter(|background| background.kind == crate::theme::BackgroundKind::Box)
                    .map(|_| {
                        let range =
                            overlaid
                                .styled_range_at(start, |id| {
                                    theme.styles().attributes(id).background.is_some_and(
                                        |background| {
                                            background.kind == crate::theme::BackgroundKind::Box
                                        },
                                    )
                                })
                                .unwrap_or(start..end);
                        (range.clone(), layout.max_width_in(range))
                    });
                Some((color, x, extent))
            };
            // The same run: colour, x, and the same box or no box.
            let same =
                |line: &ViewportLine, other: &Option<(Color, Pt, Option<(Range<u32>, Pt)>)>| match (
                    rectangular(&line.marks.resolved(theme)),
                    other,
                ) {
                    (Some((color, x)), Some((other_color, other_x, other_box))) => {
                        color == *other_color
                            && (x - *other_x).abs() < Pt(0.05)
                            && line.box_extent.as_ref().map(|(range, _)| range)
                                == other_box.as_ref().map(|(range, _)| range)
                    }
                    _ => false,
                };
            if let Some(first) = viewport.lines.first() {
                let other = (first.byte_start > 0)
                    .then(|| neighbour(first.byte_start - 1))
                    .flatten();
                if same(first, &other) {
                    viewport.lines[0].box_continues_above = true;
                }
            }
            if let Some(last) = viewport.lines.last() {
                let other = (last.byte_end < text_count)
                    .then(|| neighbour(last.byte_end))
                    .flatten();
                if same(last, &other) {
                    let index = viewport.lines.len() - 1;
                    viewport.lines[index].box_continues_below = true;
                }
            }
        }

        crate::viewport_cache::store(memo_stamp, &viewport.lines);

        if let Some(started) = probe {
            eprintln!(
                "[paint-probe] build={:.1}us lines={} shaped={} memo={} iters={} flat={} pulls={} active_peak={} y={} byte={} bounded={}",
                started.elapsed().as_secs_f64() * 1e6,
                viewport.lines.len(),
                shaped_lines,
                memo_hits,
                probe_iterations,
                probe_flat,
                marks_sweep.as_ref().map_or(0, |sweep| sweep.pulls),
                marks_sweep.as_ref().map_or(0, |sweep| sweep.active_peak),
                band.start,
                probe_byte_start,
                state.bounds.is_some(),
            );
        }
        viewport
    }

    pub(crate) fn paint(&self, canvas: &Canvas<'_>, grid: Grid, theme: &crate::theme::Theme) {
        let probing = crate::env_flags::paint_probe();
        let probe = probing.then(std::time::Instant::now);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);

        paint_rectangular_backgrounds(
            canvas,
            grid,
            &mut paint,
            Pt::ZERO,
            self.layout_width,
            &self.lines,
            theme,
        );

        for line in &self.lines {
            if line.spacer > Pt(0.25) {
                paint.set_color(theme.part(crate::theme::DiffFoldChrome::KEY).spacer_fill.0);
                canvas.draw_rect(
                    grid.rect(Rect::from_xywh(
                        line.x,
                        line.top - line.spacer,
                        self.layout_width,
                        line.spacer,
                    )),
                    &paint,
                );
            }
        }

        if let Some((top, height)) = self.tail_spacer {
            paint.set_color(theme.part(crate::theme::DiffFoldChrome::KEY).spacer_fill.0);
            canvas.draw_rect(
                grid.rect(Rect::from_xywh(Pt::ZERO, top, self.layout_width, height)),
                &paint,
            );
        }

        for line in &self.lines {
            let resolved = line.marks.resolved(theme);
            if let Some(gutter) = resolved.gutter {
                paint.set_color(gutter);
                canvas.draw_rect(
                    grid.rect(Rect::from_xywh(
                        line.x - theme.part(crate::theme::GutterChrome::KEY).inset,
                        line.top,
                        theme.part(crate::theme::GutterChrome::KEY).width,
                        line.height,
                    )),
                    &paint,
                );
            }

            if resolved.rule.is_some() && !line.inlays.has_instead() {
                paint.set_color(
                    theme
                        .styles()
                        .attributes(crate::theme::StyleId::HorizontalLine)
                        .rule
                        .unwrap_or(Color::TRANSPARENT),
                );
                canvas.draw_rect(
                    grid.rect(Rect::from_xywh(
                        line.x,
                        line.top + theme.part(crate::theme::RuleChrome::KEY).offset,
                        self.layout_width,
                        theme.part(crate::theme::RuleChrome::KEY).thickness,
                    )),
                    &paint,
                );
            } else if let Some(shaped) = &line.shaped {
                for range in self.selections_in(line.byte_start, line.byte_end) {
                    let clamped = range.start.max(line.byte_start)..range.end.min(line.byte_end);
                    paint.set_color(theme.part(crate::theme::CaretChrome::KEY).selection.0);
                    for rect in shaped.rects_for_range(clamped) {
                        canvas.draw_rect(
                            grid.rect(Rect::from_xywh(
                                rect.left,
                                line.text_top + rect.top,
                                (rect.right - rect.left).max(Pt(1.0)),
                                rect.bottom - rect.top,
                            )),
                            &paint,
                        );
                    }
                }
            }
        }

        // The text layer paints straight out of the glyph atlas —
        // the band raster cache that once baked it burned down with
        // Graphite (a bake was a render pass, a snapshot a copy; it
        // measured slower than the atlas). A rule row draws its
        // rule INSTEAD of text, so it never reaches the pass.
        for line in self.lines.iter().filter(|line| {
            line.shaped.is_some()
                && !(line.marks.resolved(theme).rule.is_some() && !line.inlays.has_instead())
        }) {
            if let Some(shaped) = &line.shaped {
                shaped.paint_in_slot(
                    canvas,
                    grid,
                    line.top,
                    line.text_top,
                    line.top + line.height,
                );
            }
        }

        if let Some(started) = probe {
            eprintln!(
                "[paint-probe] draw={:.1}us lines={}",
                started.elapsed().as_secs_f64() * 1e6,
                self.lines.len(),
            );
        }
    }
}

fn starts_hard_line(view: &mut text::text_view::TextView, byte_start: u32) -> Option<()> {
    if byte_start == 0 {
        return Some(());
    }
    let mut previous: Vec<u8> = Vec::with_capacity(1);
    view.byte_range_into(byte_start as usize - 1, byte_start as usize, &mut previous);
    (previous.first() == Some(&b'\n')).then_some(())
}

struct RectangularBackground {
    x: Pt,
    top: Pt,
    bottom: Pt,
    color: Color,
    inset: Pt,

    extent: Option<(Range<u32>, Pt)>,
}

fn paint_rectangular_backgrounds(
    canvas: &Canvas<'_>,
    grid: Grid,
    paint: &mut Paint,
    document_x: Pt,
    layout_width: Pt,
    lines: &[ViewportLine],
    theme: &crate::theme::Theme,
) {
    let mut background: Option<RectangularBackground> = None;
    // A block cut by the band's edge has no corner there: it goes on
    // above the first line or below the last, so its box reaches past
    // the band by more than a corner radius and the edge paints
    // straight, as the whole-document paint has it (the 2026-10-26
    // property finding: a band showed rounded corners at its edges).
    let bleed = theme.part(crate::theme::CodePanelChrome::KEY).radius * 2.0 + Pt(0.5);

    for (index, line) in lines.iter().enumerate() {
        let resolved = line.marks.resolved(theme);
        let rectangular = resolved.background.filter(|background| {
            matches!(
                background.kind,
                crate::theme::BackgroundKind::Block | crate::theme::BackgroundKind::Box
            )
        });
        if let Some(line_background) = rectangular {
            let mut top = line.top - theme.part(crate::theme::CodePanelChrome::KEY).top_offset;
            let mut bottom =
                line.top + line.height - theme.part(crate::theme::CodePanelChrome::KEY).top_offset;
            if index == 0 && line.box_continues_above {
                top -= bleed;
            }
            if index + 1 == lines.len() && line.box_continues_below {
                bottom += bleed;
            }
            let inset = resolved.inset.unwrap_or(Pt::ZERO);

            match &mut background {
                Some(background)
                    if (background.x - line.x).abs() < Pt(0.05)
                        && background.color == line_background.color
                        && background.extent == line.box_extent =>
                {
                    background.bottom = background.bottom.max(bottom);
                }
                _ => {
                    draw_rectangular_background(
                        canvas,
                        grid,
                        paint,
                        document_x,
                        layout_width,
                        background.take(),
                        theme,
                    );
                    background = Some(RectangularBackground {
                        x: line.x,
                        top,
                        bottom,
                        color: line_background.color,
                        inset,
                        extent: line.box_extent.clone(),
                    });
                }
            }
        } else {
            draw_rectangular_background(
                canvas,
                grid,
                paint,
                document_x,
                layout_width,
                background.take(),
                theme,
            );
        }
    }

    draw_rectangular_background(
        canvas,
        grid,
        paint,
        document_x,
        layout_width,
        background,
        theme,
    );
}

fn draw_rectangular_background(
    canvas: &Canvas<'_>,
    grid: Grid,
    paint: &mut Paint,
    document_x: Pt,
    layout_width: Pt,
    background: Option<RectangularBackground>,
    theme: &crate::theme::Theme,
) {
    let Some(background) = background else {
        return;
    };
    let height = (background.bottom - background.top).max(Pt(0.5));

    let left = (background.x - background.inset).max(document_x);

    let right = match &background.extent {
        Some((_, extent)) => (document_x + *extent).max(left + Pt(0.5)),
        None => (document_x + layout_width).max(left + Pt(0.5)),
    };

    paint.set_color(background.color);
    canvas.draw_round_rect(
        grid.rect(Rect::from_xywh(left, background.top, right - left, height)),
        grid.length(theme.part(crate::theme::CodePanelChrome::KEY).radius),
        grid.length(theme.part(crate::theme::CodePanelChrome::KEY).radius),
        paint,
    );
}
