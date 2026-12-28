// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use ::editor::theme::ThemeStyles as _;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use editor::document::Document;
use editor::editor_view::EditorCommand;
use editor::editor_view::EditorView;
use editor::markup::Markup;
use gfx::{Canvas, Paint, Pt, Rect, Size};
use imba::{
    arena::Arena, constraints::Constraints, store::Store, thunk_ext::ThunkExt, ui::UiCtx, View,
    Widget,
};
use operation::{op::Op, operation::Operation};

use crate::inline_decorations;

type TableChrome = crate::chrome::TableChrome;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CellAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone)]
pub(crate) struct CellSource {
    pub content: String,

    pub source: String,

    pub span: std::ops::Range<u32>,
}

#[derive(Clone)]
pub(crate) struct TableSource {
    pub rows: Vec<Vec<CellSource>>,
    pub alignments: Vec<CellAlign>,

    pub lines: Vec<TableLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableLine {
    pub text: String,
    pub span: std::ops::Range<u32>,
}

pub(crate) fn parse_table(raw: &str) -> Option<TableSource> {
    let mut offsets = line_offsets(raw);
    let (header, header_at) = offsets.next()?;
    let (delimiter, delimiter_at) = offsets.next()?;
    if !header.contains('|') {
        return None;
    }

    let mut lines: Vec<TableLine> = Vec::new();

    let alignments: Vec<CellAlign> = split_row(delimiter, 0)?
        .into_iter()
        .map(|cell| alignment_of(&cell.source))
        .collect::<Option<Vec<_>>>()?;
    if alignments.is_empty() {
        return None;
    }

    let columns = alignments.len();
    let mut rows = Vec::new();
    let body = offsets.map(|(line, at)| (line, at, false));
    for (line, at, is_delimiter) in std::iter::once((header, header_at, false))
        .chain(std::iter::once(("", 0, true)))
        .chain(body)
    {
        if is_delimiter || line.trim().is_empty() {
            continue;
        }
        let mut cells = split_row(line, at)?;
        let line_end = at + line.len() as u32;
        cells.resize(
            columns,
            CellSource {
                content: String::new(),
                source: String::new(),
                span: line_end..line_end,
            },
        );
        cells.truncate(columns);
        rows.push(cells);
        lines.push(TableLine {
            text: line.to_owned(),
            span: at..at + line.len() as u32,
        });
    }
    lines.insert(
        1,
        TableLine {
            text: delimiter.to_owned(),
            span: delimiter_at..delimiter_at + delimiter.len() as u32,
        },
    );

    Some(TableSource {
        rows,
        alignments,
        lines,
    })
}

fn line_offsets(raw: &str) -> impl Iterator<Item = (&str, u32)> {
    let mut at = 0u32;
    raw.split('\n').map(move |line| {
        let start = at;
        at += line.len() as u32 + 1;
        (line, start)
    })
}

fn split_row(line: &str, line_at: u32) -> Option<Vec<CellSource>> {
    if !line.contains('|') {
        return None;
    }

    let mut cells: Vec<(usize, usize)> = Vec::new();
    let mut segment_start = 0usize;
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'|' => {
                cells.push((segment_start, i));
                i += 1;
                segment_start = i;
            }
            _ => i += 1,
        }
    }
    cells.push((segment_start, line.len()));

    let mut cells: Vec<CellSource> = cells
        .into_iter()
        .map(|(start, end)| {
            let segment = &line[start..end.min(line.len())];

            let trimmed_start = start + (segment.len() - segment.trim_start().len());
            let trimmed = segment.trim();
            CellSource {
                content: unescape(trimmed),
                source: trimmed.to_owned(),
                span: (line_at + trimmed_start as u32)
                    ..(line_at + (trimmed_start + trimmed.len()) as u32),
            }
        })
        .collect();

    if cells.first().is_some_and(|cell| cell.source.is_empty()) {
        cells.remove(0);
    }
    if cells.last().is_some_and(|cell| cell.source.is_empty()) {
        cells.pop();
    }
    match cells.is_empty() {
        true => None,
        false => Some(cells),
    }
}

fn alignment_of(cell: &str) -> Option<CellAlign> {
    let left = cell.starts_with(':');
    let right = cell.ends_with(':');
    let dashes = cell.trim_matches(':');
    if dashes.is_empty() || !dashes.chars().all(|c| c == '-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => CellAlign::Center,
        (false, true) => CellAlign::Right,
        _ => CellAlign::Left,
    })
}

fn unescape(cell: &str) -> String {
    cell.replace("<br/>", "\n")
        .replace("<br>", "\n")
        .replace("\\|", "|")
}

fn escape(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', "<br>")
}

fn source_offset(source: &str, content_offset: u32) -> u32 {
    let mut content_at = 0u32;
    let mut source_at = 0u32;
    let bytes = source.as_bytes();
    while (source_at as usize) < bytes.len() && content_at < content_offset {
        let rest = &source[source_at as usize..];
        let (source_step, content_step) = if rest.starts_with("<br/>") {
            (5u32, 1u32)
        } else if rest.starts_with("<br>") {
            (4, 1)
        } else if rest.starts_with("\\|") {
            (2, 1)
        } else {
            let len = rest.chars().next().map(char::len_utf8).unwrap_or(1) as u32;
            (len, len)
        };
        source_at += source_step;
        content_at += content_step;
    }
    source_at
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnIntrinsics {
    pub min: Pt,

    pub max: Pt,
}

pub(crate) fn column_widths(
    columns: &[ColumnIntrinsics],
    available: Pt,
    chrome: &TableChrome,
) -> Vec<Pt> {
    let cap = (available * chrome.column_cap).max(chrome.column_floor);
    let clamp = |width: Pt| width.clamp(chrome.column_floor, cap);
    let mins: Vec<Pt> = columns.iter().map(|c| clamp(c.min)).collect();
    let maxes: Vec<Pt> = columns
        .iter()
        .zip(&mins)
        .map(|(c, min)| clamp(c.max).max(*min))
        .collect();

    let total_min: Pt = mins.iter().copied().sum();
    let total_max: Pt = maxes.iter().copied().sum();

    if total_max <= available {
        let slack = available - total_max;
        return maxes
            .iter()
            .map(|&max| max + slack * (max / total_max.max(Pt(0.5))))
            .collect();
    }

    let widths: Vec<Pt> = if total_min >= available {
        mins
    } else {
        let squeeze = available - total_min;
        let compressibility: Pt = maxes
            .iter()
            .zip(&mins)
            .map(|(&max, &min)| max - min)
            .sum::<Pt>()
            .max(Pt(0.5));
        mins.iter()
            .zip(&maxes)
            .map(|(&min, &max)| min + squeeze * ((max - min) / compressibility))
            .collect()
    };

    widths
        .into_iter()
        .map(|w| (w / chrome.quantum).round().max(1.0) * chrome.quantum)
        .collect()
}

fn cell_view(
    text: &str,
    width: Pt,
    store: &imba::store::Store,
    ui: &imba::ui::UiCtx,
    theme: &editor::theme::Theme,
) -> EditorView {
    let mut markup = Markup::builder();
    for token in inline_decorations(text) {
        markup.push_inline(
            token.decoration.range.start..token.decoration.range.end,
            token.decoration.id,
            editor::markup::StyleWeight::DEFAULT,
        );
        for span in token.syntax {
            markup.push_hidden(span.start as u32..span.end as u32);
        }
    }
    let document = Document::new(text::text::Text::from_string_exact(text), markup.finish());
    let mut view = EditorView::of_document(document, width.max(Pt(0.5)), store, ui, theme);
    view.blur();
    view
}

fn cell_intrinsics(text: &str, ui: &UiCtx, theme: &editor::theme::Theme) -> ColumnIntrinsics {
    if text.is_empty() {
        return ColumnIntrinsics {
            min: Pt::ZERO,
            max: Pt::ZERO,
        };
    }

    let shaper = ::editor::parley_line::shaper(ui);
    let styles = theme.styles();
    let base = styles.base();
    let families: Vec<&str> = base
        .font_families
        .as_ref()
        .map(|families| families.iter().map(|family| family.as_str()).collect())
        .unwrap_or_default();
    let size = base.font_size.unwrap_or(Pt(7.0));
    let span = [imba::shape::SpanStyle::plain(gfx::Color::BLACK)];
    // Unwrapped advance = max intrinsic; wrapped at nothing = the
    // widest unbreakable word = min intrinsic.
    let mut widest = imba::shape::ShapeSpec::new(text, &families, size);
    widest.spans = &span;
    let max = shaper.shape_spec(&widest).width();
    let mut narrow = imba::shape::ShapeSpec::new(text, &families, size);
    narrow.spans = &span;
    narrow.max_width = Some(Pt(0.5));
    let min = shaper.shape_spec(&narrow).width();
    ColumnIntrinsics {
        min: min.ceil(),
        max: max.ceil(),
    }
}

#[derive(Clone)]
pub enum TableCommand {
    Cell {
        row: usize,
        col: usize,
        command: EditorCommand,
    },

    InsertRow(usize),
    RemoveRow(usize),
    InsertColumn(usize),
    RemoveColumn(usize),

    Relayout {
        width: Pt,
    },

    Relaid(Box<TableEditor>),
}

impl std::fmt::Display for TableCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TableCommand::Cell { command, .. } => command.fmt(out),
            TableCommand::InsertRow(_) => out.write_str("table insert row"),
            TableCommand::RemoveRow(_) => out.write_str("table remove row"),
            TableCommand::InsertColumn(_) => out.write_str("table insert column"),
            TableCommand::RemoveColumn(_) => out.write_str("table remove column"),
            TableCommand::Relayout { .. } => out.write_str("table relayout"),
            TableCommand::Relaid(_) => out.write_str("table relaid"),
        }
    }
}

#[derive(Clone)]
struct Cell {
    view: EditorView,

    content: String,

    source: String,

    span: std::ops::Range<u32>,
}

pub struct TableEditor {
    rows: Vec<Vec<Cell>>,

    lines: Vec<TableLine>,
    alignments_source: Vec<CellAlign>,
    widths: Vec<Pt>,
    row_heights: Vec<Pt>,

    intrinsics: Vec<ColumnIntrinsics>,

    available: AtomicU32,
    #[allow(dead_code)]
    alignments: Vec<CellAlign>,
    focused: Option<(usize, usize)>,

    range: std::ops::Range<u32>,

    pending_edit: Option<Operation>,

    painted_focused: AtomicBool,

    version: u64,

    relayout_token: Option<imba::effect::CancellationToken>,
    relayout_inflight: Option<Pt>,
    chrome: std::sync::Arc<TableChrome>,
}

fn fresh_version() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Clone for TableEditor {
    fn clone(&self) -> Self {
        Self {
            lines: self.lines.clone(),
            alignments_source: self.alignments_source.clone(),
            rows: self.rows.clone(),
            widths: self.widths.clone(),
            row_heights: self.row_heights.clone(),
            intrinsics: self.intrinsics.clone(),
            available: AtomicU32::new(self.available.load(Ordering::Relaxed)),
            alignments: self.alignments.clone(),
            focused: self.focused,
            range: self.range.clone(),
            pending_edit: self.pending_edit.clone(),
            painted_focused: AtomicBool::new(self.painted_focused.load(Ordering::Relaxed)),
            version: self.version,
            relayout_token: self.relayout_token,
            relayout_inflight: self.relayout_inflight,
            chrome: self.chrome.clone(),
        }
    }
}

impl TableEditor {
    pub(crate) fn new(
        source: TableSource,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) -> Self {
        let columns = source.alignments.len();
        let chrome = theme.part(crate::chrome::TableChrome::KEY);
        let intrinsics = Self::intrinsics_from(
            source
                .rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.content.as_str())),
            columns,
            ui,
            theme,
            &chrome,
        );
        let widths = Self::natural_widths(&intrinsics, &chrome);

        let mut rows = Vec::with_capacity(source.rows.len());
        for source_row in source.rows {
            let row: Vec<Cell> = source_row
                .into_iter()
                .enumerate()
                .map(|(col, cell)| Cell {
                    view: cell_view(
                        &cell.content,
                        widths[col] - chrome.cell_pad_x * 2.0,
                        store,
                        ui,
                        theme,
                    ),
                    content: cell.content,
                    source: cell.source,
                    span: cell.span,
                })
                .collect();
            rows.push(row);
        }
        let row_heights = Self::heights_for(&rows, &chrome);

        Self {
            lines: source.lines.clone(),
            alignments_source: source.alignments.clone(),
            rows,
            widths,
            row_heights,
            intrinsics,
            available: AtomicU32::new(chrome.fallback_width.0.to_bits()),
            alignments: source.alignments,
            focused: None,
            range: 0..0,
            pending_edit: None,
            painted_focused: AtomicBool::new(false),
            version: fresh_version(),
            relayout_token: None,
            relayout_inflight: None,
            chrome,
        }
    }

    fn intrinsics_from<'c>(
        rows: impl Iterator<Item = impl Iterator<Item = &'c str>>,
        columns: usize,
        ui: &UiCtx,
        theme: &editor::theme::Theme,
        chrome: &TableChrome,
    ) -> Vec<ColumnIntrinsics> {
        let mut intrinsics = vec![
            ColumnIntrinsics {
                min: Pt::ZERO,
                max: Pt::ZERO,
            };
            columns
        ];
        for row in rows {
            for (col, content) in row.enumerate().take(columns) {
                let cell = cell_intrinsics(content, ui, theme);
                intrinsics[col].min = intrinsics[col].min.max(cell.min);
                intrinsics[col].max = intrinsics[col].max.max(cell.max);
            }
        }
        for column in &mut intrinsics {
            column.min += chrome.cell_pad_x * 2.0;
            column.max += chrome.cell_pad_x * 2.0;
        }
        intrinsics
    }

    fn natural_widths(intrinsics: &[ColumnIntrinsics], chrome: &TableChrome) -> Vec<Pt> {
        intrinsics
            .iter()
            .map(|c| c.max.max(chrome.column_floor))
            .collect()
    }

    fn available(&self) -> Pt {
        Pt(f32::from_bits(self.available.load(Ordering::Relaxed)))
    }

    fn relay_all(
        &mut self,
        available: Pt,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        self.available
            .store(available.0.to_bits(), Ordering::Relaxed);
        let lay = self.lay_widths(available);
        for col in 0..self.widths.len().min(lay.len()) {
            if (lay[col] - self.widths[col]).abs() < Pt(0.25) {
                continue;
            }
            for (row_index, row) in self.rows.iter_mut().enumerate() {
                let Some(cell) = row.get_mut(col) else {
                    continue;
                };
                let caret = cell.view.caret_byte();
                let focused = self.focused == Some((row_index, col));
                cell.view = cell_view(
                    &cell.content,
                    (lay[col] - self.chrome.cell_pad_x * 2.0).max(Pt(0.5)),
                    store,
                    ui,
                    theme,
                );
                if focused {
                    cell.view.focus_text();
                    cell.view.set_caret(caret);
                }
            }
        }
        self.widths = lay;
        self.row_heights = Self::heights_for(&self.rows, &self.chrome);
    }

    fn lay_widths(&self, available: Pt) -> Vec<Pt> {
        Self::widths_at(&self.intrinsics, available, &self.chrome)
            .into_iter()
            .zip(&self.intrinsics)
            .map(|(width, column)| width.min(column.max.max(self.chrome.column_floor)))
            .collect()
    }

    fn needs_relay(&self, available: Pt) -> bool {
        let lay = self.lay_widths(available);
        lay.len() != self.widths.len()
            || lay
                .iter()
                .zip(&self.widths)
                .any(|(&fresh, &laid)| (fresh - laid).abs() >= Pt(0.25))
    }

    fn widths_at(intrinsics: &[ColumnIntrinsics], available: Pt, chrome: &TableChrome) -> Vec<Pt> {
        let rules = chrome.thickness * (intrinsics.len() as f32 + 1.0);
        column_widths(intrinsics, available - rules, chrome)
    }

    fn heights_for(rows: &[Vec<Cell>], chrome: &TableChrome) -> Vec<Pt> {
        rows.iter()
            .map(|row| {
                (row.iter()
                    .map(|cell| cell.view.content_height())
                    .fold(Pt::ZERO, Pt::max)
                    + chrome.cell_pad_y * 2.0)
                    .max(chrome.row_floor)
            })
            .collect()
    }

    fn write_through_insert(&mut self, row: usize, col: usize, text: &str) {
        let cell = &self.rows[row][col];
        let caret = cell.view.caret_byte().min(cell.content.len() as u32);
        let in_source = source_offset(&cell.source, caret);
        let escaped = escape(text);
        let at = self.range.start + cell.span.start + in_source;
        self.queue_edit(Operation::insert_at(at, escaped.clone()));

        self.version = fresh_version();
        let cell = &mut self.rows[row][col];
        cell.content.insert_str(caret as usize, text);
        cell.source.insert_str(in_source as usize, &escaped);
        let grew = escaped.len() as u32;
        let edited_at = cell.span.start + in_source;
        cell.span.end += grew;
        self.patch_lines(edited_at, 0, &escaped);
        self.shift_spans_after(edited_at, grew as i64, (row, col));
    }

    fn write_through_backspace(&mut self, row: usize, col: usize) {
        let cell = &self.rows[row][col];
        let caret = cell.view.caret_byte().min(cell.content.len() as u32);
        let Some(previous) = cell.content[..caret as usize].chars().next_back() else {
            return;
        };
        let content_start = caret - previous.len_utf8() as u32;
        let source_start = source_offset(&cell.source, content_start);
        let source_end = source_offset(&cell.source, caret);
        let deleted = cell.source[source_start as usize..source_end as usize].to_owned();
        let at = self.range.start + cell.span.start + source_start;
        self.queue_edit(Operation::delete_at(at, deleted));

        self.version = fresh_version();
        let cell = &mut self.rows[row][col];
        cell.content
            .replace_range(content_start as usize..caret as usize, "");
        cell.source
            .replace_range(source_start as usize..source_end as usize, "");
        let shrank = (source_end - source_start) as i64;
        let edited_at = cell.span.start + source_start;
        cell.span.end -= shrank as u32;
        self.patch_lines(edited_at, shrank as usize, "");
        self.shift_spans_after(edited_at, -shrank, (row, col));
    }

    fn queue_edit(&mut self, operation: Operation) {
        self.pending_edit = Some(match self.pending_edit.take() {
            Some(pending) => pending.compose(&operation),
            None => operation,
        });
    }

    fn place_controls<'a>(
        &'a self,
        container: &mut imba::container::Container<'a, TableCommand>,
        strip: Pt,
        widths: &[Pt],
    ) {
        let size = self.chrome.control_size;
        let rule = self.chrome.thickness;
        let glyph = self.chrome.control_glyph.0;
        let remove = self.chrome.control_remove.0;
        let fill = self.chrome.control_fill.0;

        let button = |plus: bool, color: gfx::Color, command: TableCommand| {
            imba::eager(ControlButton {
                size,
                plus,
                color,
                fill,
                command: std::cell::Cell::new(Some(command)),
                armed: &self.painted_focused,
            })
        };

        let mut x = strip + rule;
        for (index, &width) in widths.iter().enumerate() {
            container.place(
                x - rule * 0.5 - size * 0.5,
                Pt::ZERO,
                button(true, glyph, TableCommand::InsertColumn(index)),
            );
            if widths.len() > 1 {
                container.place(
                    x + width * 0.5 - size * 0.5,
                    Pt::ZERO,
                    button(false, remove, TableCommand::RemoveColumn(index)),
                );
            }
            x += width + rule;
        }
        container.place(
            x - rule * 0.5 - size * 0.5,
            Pt::ZERO,
            button(true, glyph, TableCommand::InsertColumn(widths.len())),
        );

        let mut y = strip + rule + self.row_heights.first().copied().unwrap_or(Pt::ZERO) + rule;
        for row in 1..self.rows.len() {
            container.place(
                Pt::ZERO,
                y - rule * 0.5 - size * 0.5,
                button(true, glyph, TableCommand::InsertRow(row)),
            );
            let height = self.row_heights[row];
            if self.rows.len() > 2 {
                container.place(
                    Pt::ZERO,
                    y + height * 0.5 - size * 0.5,
                    button(false, remove, TableCommand::RemoveRow(row)),
                );
            }
            y += height + rule;
        }
        container.place(
            Pt::ZERO,
            y - rule * 0.5 - size * 0.5,
            button(true, glyph, TableCommand::InsertRow(self.rows.len())),
        );
    }

    fn rebuild_from_lines(
        &mut self,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        self.version = fresh_version();
        let source: String = self
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let Some(parsed) = parse_table(&source) else {
            return;
        };
        let mut fresh = Self::new(parsed, store, ui, theme);
        fresh.range = self.range.clone();
        fresh.pending_edit = self.pending_edit.take();

        fresh.relayout_token = self.relayout_token;
        fresh.painted_focused.store(
            self.painted_focused.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        let available = self.available();
        fresh.relay_all(available, store, ui, theme);
        *self = fresh;
    }

    fn delimiter_line(alignments: &[CellAlign]) -> String {
        let parts: Vec<&str> = alignments
            .iter()
            .map(|alignment| match alignment {
                CellAlign::Left => "---",
                CellAlign::Center => ":-:",
                CellAlign::Right => "--:",
            })
            .collect();
        format!("| {} |", parts.join(" | "))
    }

    fn insert_row(
        &mut self,
        at: usize,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        let at = at.clamp(1, self.rows.len());
        let cols = self.alignments_source.len().max(1);
        let new_line = format!("|{}", "   |".repeat(cols));
        let line_index = at + 1;
        if line_index < self.lines.len() {
            let pos = self.lines[line_index].span.start;
            self.queue_edit(Operation::insert_at(
                self.range.start + pos,
                format!("{new_line}\n"),
            ));
            self.lines.insert(
                line_index,
                TableLine {
                    text: new_line,
                    span: pos..pos,
                },
            );
        } else {
            let pos = self.lines.last().map(|line| line.span.end).unwrap_or(0);
            self.queue_edit(Operation::insert_at(
                self.range.start + pos,
                format!("\n{new_line}"),
            ));
            self.lines.push(TableLine {
                text: new_line,
                span: pos..pos,
            });
        }
        self.rebuild_from_lines(store, ui, theme);
    }

    fn remove_row(
        &mut self,
        at: usize,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        if at == 0 || at >= self.rows.len() || self.rows.len() < 2 {
            return;
        }
        let line_index = at + 1;
        let line = self.lines[line_index].clone();
        if line_index + 1 < self.lines.len() {
            self.queue_edit(Operation::delete_at(
                self.range.start + line.span.start,
                format!("{}\n", line.text),
            ));
        } else {
            self.queue_edit(Operation::delete_at(
                self.range.start + line.span.start - 1,
                format!("\n{}", line.text),
            ));
        }
        self.lines.remove(line_index);
        self.rebuild_from_lines(store, ui, theme);
    }

    fn insert_column(
        &mut self,
        at: usize,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        let cols = self.alignments_source.len();
        let at = at.min(cols);
        let mut alignments = self.alignments_source.clone();
        alignments.insert(at, CellAlign::Left);
        let mut edits: Vec<(u32, String, String)> = Vec::new();
        for (row_index, row) in self.rows.iter().enumerate() {
            let (pos, text) = if at < cols {
                (row[at].span.start, " | ".to_owned())
            } else {
                (row[cols - 1].span.end, " |".to_owned())
            };
            let _ = row_index;
            edits.push((pos, String::new(), text));
        }
        let delimiter = self.lines[1].clone();
        edits.push((
            delimiter.span.start,
            delimiter.text.clone(),
            Self::delimiter_line(&alignments),
        ));
        self.apply_structural(edits, store, ui, theme);
    }

    fn remove_column(
        &mut self,
        at: usize,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        let cols = self.alignments_source.len();
        if at >= cols || cols < 2 {
            return;
        }
        let mut alignments = self.alignments_source.clone();
        alignments.remove(at);
        let mut edits: Vec<(u32, String, String)> = Vec::new();
        for row in &self.rows {
            let span = match at {
                0 => row[0].span.start..row[1].span.start,
                _ => row[at - 1].span.end..row[at].span.end,
            };
            let line = self
                .lines
                .iter()
                .find(|line| line.span.start <= span.start && span.end <= line.span.end)
                .expect("a cell's line is retained");
            let local =
                (span.start - line.span.start) as usize..(span.end - line.span.start) as usize;
            edits.push((span.start, line.text[local].to_owned(), String::new()));
        }
        let delimiter = self.lines[1].clone();
        edits.push((
            delimiter.span.start,
            delimiter.text.clone(),
            Self::delimiter_line(&alignments),
        ));
        self.apply_structural(edits, store, ui, theme);
    }

    fn apply_structural(
        &mut self,
        mut edits: Vec<(u32, String, String)>,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        edits.sort_by_key(|(pos, _, _)| *pos);
        let mut ops = Vec::new();
        let mut retained = 0u32;
        for (pos, delete, insert) in &edits {
            let absolute = self.range.start + pos;
            if absolute > retained {
                ops.push(Op::Retain(absolute - retained));
                retained = absolute;
            }
            if !delete.is_empty() {
                ops.push(Op::Delete(delete.clone()));
                retained += delete.len() as u32;
            }
            if !insert.is_empty() {
                ops.push(Op::Insert(insert.clone()));
            }
        }
        self.queue_edit(Operation::from_ops(ops));

        for (pos, delete, insert) in edits.iter().rev() {
            for line in &mut self.lines {
                if line.span.start <= *pos && *pos <= line.span.end {
                    let local = (*pos - line.span.start) as usize;
                    line.text.replace_range(local..local + delete.len(), insert);
                    break;
                }
            }
        }
        self.rebuild_from_lines(store, ui, theme);
    }

    fn patch_lines(&mut self, at: u32, delete: usize, insert: &str) {
        let delta = insert.len() as i64 - delete as i64;
        for line in &mut self.lines {
            if line.span.start <= at && at <= line.span.end {
                let local = (at - line.span.start) as usize;
                line.text.replace_range(local..local + delete, insert);
                line.span.end = (line.span.end as i64 + delta) as u32;
            } else if line.span.start > at {
                line.span.start = (line.span.start as i64 + delta) as u32;
                line.span.end = (line.span.end as i64 + delta) as u32;
            }
        }
    }

    fn shift_spans_after(&mut self, edited_at: u32, delta: i64, edited: (usize, usize)) {
        for (row_index, row) in self.rows.iter_mut().enumerate() {
            for (col_index, cell) in row.iter_mut().enumerate() {
                if (row_index, col_index) == edited || cell.span.start < edited_at {
                    continue;
                }
                cell.span.start = (cell.span.start as i64 + delta) as u32;
                cell.span.end = (cell.span.end as i64 + delta) as u32;
            }
        }
    }

    fn relayout_after_edit(
        &mut self,
        _row: usize,
        _col: usize,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) {
        let columns = self.widths.len();
        self.intrinsics = Self::intrinsics_from(
            self.rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.content.as_str())),
            columns,
            ui,
            theme,
            &self.chrome,
        );
        self.relay_all(self.available(), store, ui, theme);
    }

    fn launch_relayout(&mut self, width: Pt, fx: &mut imba::effect::Effects<'_, TableCommand>) {
        let already_inflight = self
            .relayout_inflight
            .is_some_and(|inflight| (inflight - width).abs() < Pt(0.25));
        if !already_inflight {
            self.relayout_inflight = Some(width);
            let effect = TableRelayoutEffect {
                table: self.clone(),
                width,
            };
            fx.relaunch(&mut self.relayout_token, effect);
        }
    }

    fn land_relaid(&mut self, relaid: TableEditor) {
        self.relayout_inflight = None;
        if relaid.version == self.version {
            let mut fresh = relaid;
            fresh.range = self.range.clone();
            fresh.pending_edit = self.pending_edit.take();
            fresh.relayout_token = self.relayout_token;
            fresh.relayout_inflight = None;
            fresh.painted_focused.store(
                self.painted_focused.load(Ordering::Relaxed),
                Ordering::Relaxed,
            );

            if fresh.focused != self.focused {
                if let Some((row, col)) = fresh.focused {
                    if let Some(cell) = fresh.rows.get_mut(row).and_then(|cells| cells.get_mut(col))
                    {
                        cell.view.blur();
                    }
                }
                fresh.focused = self.focused;
            }
            if let Some((row, col)) = self.focused {
                if let (Some(cell), Some(live)) = (
                    fresh.rows.get_mut(row).and_then(|cells| cells.get_mut(col)),
                    self.rows.get(row).and_then(|cells| cells.get(col)),
                ) {
                    cell.view.focus_text();
                    cell.view.set_caret(live.view.caret_byte());
                }
            }
            *self = fresh;
        }
    }

    fn perform_cell(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        row: usize,
        col: usize,
        command: EditorCommand,
    ) {
        if row >= self.rows.len() || col >= self.rows[row].len() {
            return;
        }

        if self.focused != Some((row, col)) {
            if let Some((prev_row, prev_col)) = self.focused {
                if let Some(prev) = self
                    .rows
                    .get_mut(prev_row)
                    .and_then(|cells| cells.get_mut(prev_col))
                {
                    prev.view.blur();
                }
            }
            self.rows[row][col].view.focus_text();
            self.focused = Some((row, col));
        }

        let command = match command {
            EditorCommand::Enter { .. } => EditorCommand::InsertText {
                text: "\n".to_owned(),
            },
            command => command,
        };

        let applies = match &command {
            EditorCommand::InsertText { text } | EditorCommand::Paste { text } => {
                self.write_through_insert(row, col, text);
                true
            }
            EditorCommand::Backspace => {
                self.write_through_backspace(row, col);
                true
            }
            EditorCommand::DeleteForward
            | EditorCommand::DeleteWordBack
            | EditorCommand::DeleteWordForward
            | EditorCommand::DeleteSelections
            | EditorCommand::Indent
            | EditorCommand::Outdent
            | EditorCommand::Undo
            | EditorCommand::Redo => false,

            _ => true,
        };
        if applies {
            let cell = &mut self.rows[row][col];
            let mut discarded = imba::effect::Batch::new();
            imba::View::perform(&mut cell.view, store, ui, command, &mut discarded.effects());
            let theme = ::editor::env::Themes::of(store);
            self.relayout_after_edit(row, col, store, ui, &theme);
        }
    }

    fn table_size(&self, widths: &[Pt]) -> Size {
        let rule = self.chrome.thickness;
        let width: Pt = widths.iter().copied().sum::<Pt>() + rule * (widths.len() as f32 + 1.0);
        let height: Pt = self.row_heights.iter().copied().sum::<Pt>()
            + rule * (self.row_heights.len() as f32 + 1.0);
        Size::new(width, height)
    }

    fn paint_grid(&self, canvas: &Canvas<'_>, grid: gfx::Grid, rect: Rect, widths: &[Pt]) {
        let rule = self.chrome.thickness;
        let mut paint = Paint::default();
        paint.set_anti_alias(true);

        paint.set_color(self.chrome.grid.0);
        canvas.draw_rect(
            grid.rect(Rect::from_xywh(
                Pt::ZERO,
                Pt::ZERO,
                rect.width(),
                self.row_heights[0] + rule * 2.0,
            )),
            &paint,
        );

        paint.set_color(self.chrome.grid_strong.0);
        let mut y = Pt::ZERO;
        for &height in std::iter::once(&Pt::ZERO).chain(&self.row_heights) {
            y += height
                + if y == Pt::ZERO && height == Pt::ZERO {
                    Pt::ZERO
                } else {
                    rule
                };
            canvas.draw_rect(
                grid.rect(Rect::from_xywh(Pt::ZERO, y - rule, rect.width(), rule)),
                &paint,
            );
        }
        let mut x = Pt::ZERO;
        for &width in std::iter::once(&Pt::ZERO).chain(widths) {
            x += width
                + if x == Pt::ZERO && width == Pt::ZERO {
                    Pt::ZERO
                } else {
                    rule
                };
            canvas.draw_rect(
                grid.rect(Rect::from_xywh(x - rule, Pt::ZERO, rule, rect.height())),
                &paint,
            );
        }
    }
}

pub struct TableRelayoutEffect {
    table: TableEditor,
    width: Pt,
}

impl std::fmt::Display for TableRelayoutEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "relayout table at width {}", self.width)
    }
}

impl imba::effect::Effect for TableRelayoutEffect {
    type Result = TableCommand;
}

pub(crate) struct TableRelayoutHandler(pub std::sync::Arc<editor::env::BackgroundLayout>);

impl imba::effect::EffectHandler<TableRelayoutEffect> for TableRelayoutHandler {
    async fn handle(&self, effect: TableRelayoutEffect) -> TableCommand {
        let mut table = effect.table;
        let theme = self.0.theme();
        self.0
            .with_ctx(|store, ui| table.relay_all(effect.width, store, ui, &theme));
        TableCommand::Relaid(Box::new(table))
    }
}

impl editor::markup::InlayEditing for TableEditor {
    fn take_edit(&mut self) -> Option<Operation> {
        self.pending_edit.take()
    }

    fn set_range(&mut self, range: std::ops::Range<u32>) {
        self.range = range;
    }

    fn passive(&self, command: &editor::markup::InlayCommand) -> bool {
        matches!(
            command.downcast_ref::<TableCommand>(),
            Some(TableCommand::Relayout { .. } | TableCommand::Relaid(_))
        )
    }

    fn adopt_from(
        &mut self,
        previous: &Self,
        store: &imba::store::Store,
        ui: &imba::ui::UiCtx,
        theme: &editor::theme::Theme,
    ) -> bool {
        if let Some((row, col)) = previous.focused {
            if let Some(cell) = self.rows.get_mut(row).and_then(|cells| cells.get_mut(col)) {
                cell.view
                    .set_caret(previous.rows[row][col].view.caret_byte());
                self.focused = Some((row, col));
            }
        }
        self.painted_focused.store(
            previous.painted_focused.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );

        self.relay_all(previous.available(), store, ui, theme);
        self.lines == previous.lines
    }
}

impl View for TableEditor {
    type Command = TableCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, TableCommand> {
        let Some((row, col)) = self.focused else {
            return imba::focus::FocusData::default();
        };
        let rows = self.rows.len();
        let cols = self.rows.first().map_or(0, Vec::len);
        let mut commands = vec![
            imba::PresentableCommand::new(
                "table.insert-row-below",
                "Table: Insert Row Below",
                TableCommand::InsertRow((row + 1).max(1)),
            ),
            imba::PresentableCommand::new(
                "table.insert-column-left",
                "Table: Insert Column Left",
                TableCommand::InsertColumn(col),
            ),
            imba::PresentableCommand::new(
                "table.insert-column-right",
                "Table: Insert Column Right",
                TableCommand::InsertColumn(col + 1),
            ),
        ];
        if row >= 1 {
            commands.push(imba::PresentableCommand::new(
                "table.insert-row-above",
                "Table: Insert Row Above",
                TableCommand::InsertRow(row),
            ));
            if rows > 2 {
                commands.push(imba::PresentableCommand::new(
                    "table.remove-row",
                    "Table: Remove Row",
                    TableCommand::RemoveRow(row),
                ));
            }
        }
        if cols > 1 {
            commands.push(imba::PresentableCommand::new(
                "table.remove-column",
                "Table: Remove Column",
                TableCommand::RemoveColumn(col),
            ));
        }
        let own = imba::focus::FocusData::of_commands(commands);
        match self.rows.get(row).and_then(|cells| cells.get(col)) {
            Some(cell) => cell
                .view
                .focus_data(store, ui)
                .map(move |command| TableCommand::Cell { row, col, command })
                .merge_under(own),
            None => own,
        }
    }
    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            TableCommand::Cell { row, col, command } => {
                self.perform_cell(store, ui, row, col, command)
            }
            TableCommand::Relayout { width } => self.launch_relayout(width, fx),
            TableCommand::Relaid(relaid) => self.land_relaid(*relaid),
            structural => {
                let theme = ::editor::env::Themes::of(store);
                match structural {
                    TableCommand::InsertRow(at) => self.insert_row(at, store, ui, &theme),
                    TableCommand::RemoveRow(at) => self.remove_row(at, store, ui, &theme),
                    TableCommand::InsertColumn(at) => self.insert_column(at, store, ui, &theme),
                    TableCommand::RemoveColumn(at) => self.remove_column(at, store, ui, &theme),
                    TableCommand::Cell { .. }
                    | TableCommand::Relayout { .. }
                    | TableCommand::Relaid(_) => unreachable!(),
                }
            }
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        TableEditorLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`TableEditor`] displays: its layout at the offered constraints.
struct TableEditorLayout<'a> {
    this: &'a TableEditor,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for TableEditorLayout<'a> {}

impl<'a> TableEditorLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <TableEditor as imba::View>::Command> + 'a {
        let TableEditorLayout { this, store, ui } = *self;
        let strip = this.chrome.control_size + Pt(3.0);

        let trailing = this.chrome.control_size * 0.5 + Pt(1.0);

        let available = (constraints.max.width - strip - trailing).max(Pt(30.0));
        let widths = TableEditor::widths_at(&this.intrinsics, available, &this.chrome);
        let table = this.table_size(&widths);
        let size = Size::new(
            table.width + strip + trailing,
            table.height + strip + trailing,
        );
        let mut container = imba::container::container(arena, size);
        this.place_controls(&mut container, strip, &widths);

        let mut y = strip + this.chrome.thickness;
        for (row_index, (row, &height)) in this.rows.iter().zip(&this.row_heights).enumerate() {
            let mut x = strip + this.chrome.thickness;
            for (col_index, (cell, &width)) in row.iter().zip(&widths).enumerate() {
                let cell_width = cell.view.layout_width().max(Pt(0.5));
                let inner_width = (width - this.chrome.cell_pad_x * 2.0).max(Pt(0.5));
                let inner_height = (height - this.chrome.cell_pad_y * 2.0).max(Pt(0.5));
                let widget = imba::layout::Layout::layout(
                    cell.view.display(arena, store, ui),
                    arena,
                    Constraints {
                        min: Size::new(inner_width.max(cell_width), inner_height),
                        max: Size::new(cell_width, Pt::MAX),
                    },
                )
                .map(move |command| TableCommand::Cell {
                    row: row_index,
                    col: col_index,
                    command,
                });
                container.place(
                    x + this.chrome.cell_pad_x,
                    y + this.chrome.cell_pad_y,
                    widget,
                );
                x += width + this.chrome.thickness;
            }
            y += height + this.chrome.thickness;
        }

        let relayout = this.needs_relay(available).then_some(available);
        let painted = &this.painted_focused;
        let laid = container
            .paint_below(move |_arena, canvas, grid, _rect| {
                canvas.save();
                canvas.translate(grid.x(strip), grid.y(strip));
                this.paint_grid(
                    canvas,
                    grid.translated(strip, strip),
                    Rect::from_size(table),
                    &widths,
                );
                canvas.restore();
            })
            .wrap(move |inner| PaintedFocus {
                painted,
                relayout,
                inner,
            });
        // The width the table stands at is remembered when it is
        // placed, not each time it is measured.
        imba::thunk_ext::recording(laid, move || {
            this.available
                .store(available.0.to_bits(), Ordering::Relaxed);
        })
    }
}

impl<'a> imba::layout::Layout<'a, <TableEditor as imba::View>::Command> for TableEditorLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <TableEditor as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <TableEditor as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

pub struct InsertTable;

const INSERT_TABLE_TEMPLATE: &str = "|   |   |\n| --- | --- |\n|   |   |";

impl editor::dynamic::DynamicEditorCommand for InsertTable {
    fn id(&self) -> &'static str {
        "table.insert"
    }

    fn name(&self) -> String {
        "Table: Insert".to_owned()
    }

    fn offers_at(&self, _location: &editor::location::ResourceLocation) -> bool {
        true
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        document: &mut Document,
        editor: editor::editor::EditorId,
        _location: &editor::location::ResourceLocation,
        _payload: Option<Box<dyn std::any::Any + Send + Sync>>,
        fx: &mut editor::editor::EditorEffects<'_>,
    ) {
        if document
            .syntax()
            .is_none_or(|syntax| syntax.language != "markdown")
        {
            return;
        }
        let selection = document.carets(editor).primary().selection();
        let text = document.text();

        let newlines_before = {
            let mut count = 0usize;
            let mut at = selection.start;
            while count < 2 {
                match ::editor::text_cursor::previous_char_before(text, at) {
                    Some((start, ch)) if ch == "\n" => {
                        count += 1;
                        at = start;
                    }

                    None => count = 2,
                    Some(_) => break,
                }
            }
            count
        };
        let newlines_after = {
            let mut count = 0usize;
            let mut at = selection.end;
            while count < 2 {
                match ::editor::text_cursor::next_char_after(text, at) {
                    Some((end, ch)) if ch == "\n" => {
                        count += 1;
                        at = end;
                    }

                    None => count = 2,
                    Some(_) => break,
                }
            }
            count
        };
        let snippet = format!(
            "{}{}{}",
            "\n".repeat(2 - newlines_before),
            INSERT_TABLE_TEMPLATE,
            "\n".repeat(2 - newlines_after),
        );
        let theme = ::editor::env::Themes::of(store);
        document.insert(editor, &snippet, store, ui, &theme, fx);
    }
}

struct PaintedFocus<'a, Inner> {
    painted: &'a AtomicBool,
    relayout: Option<Pt>,
    inner: Inner,
}

impl<'a, Inner> Widget<'a, TableCommand> for PaintedFocus<'a, Inner>
where
    Inner: Widget<'a, TableCommand>,
{
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, TableCommand>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &imba::event::Event<'_>,
        viewport: Rect,
    ) -> imba::event::EventResult<TableCommand> {
        if let imba::event::Event::Paint { focused, .. } = event {
            self.painted.store(*focused, Ordering::Relaxed);
            let result = self.inner.handle_event(arena, event, viewport);
            return match self.relayout {
                Some(width) => {
                    result.merge(imba::event::EventResult::command(TableCommand::Relayout {
                        width,
                    }))
                }
                None => result,
            };
        }
        self.inner.handle_event(arena, event, viewport)
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, TableCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}

struct ControlButton<'a> {
    size: Pt,
    plus: bool,
    color: gfx::Color,
    fill: gfx::Color,
    command: std::cell::Cell<Option<TableCommand>>,
    armed: &'a AtomicBool,
}

impl<'a> Widget<'a, TableCommand> for ControlButton<'a> {
    fn size(&self) -> Size {
        Size::new(self.size, self.size)
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &imba::event::Event<'_>,
        _viewport: Rect,
    ) -> imba::event::EventResult<TableCommand> {
        match event {
            imba::event::Event::Paint {
                canvas,
                grid,
                focused: true,
            } => {
                let size = self.size;
                let mut paint = gfx::Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(self.fill);
                let center = gfx::Point::new(size * 0.5, size * 0.5);
                canvas.draw_circle(grid.point(center), grid.length(size * 0.5), &paint);
                paint.set_color(self.color);
                paint.set_style(gfx::PaintStyle::Stroke);
                paint.set_stroke_width(grid.length(Pt(1.0)));
                paint.set_stroke_cap(gfx::PaintCap::Round);
                let arm = size * 0.22;
                canvas.draw_line(
                    grid.point(gfx::Point::new(center.x - arm, center.y)),
                    grid.point(gfx::Point::new(center.x + arm, center.y)),
                    &paint,
                );
                if self.plus {
                    canvas.draw_line(
                        grid.point(gfx::Point::new(center.x, center.y - arm)),
                        grid.point(gfx::Point::new(center.x, center.y + arm)),
                        &paint,
                    );
                }
                imba::event::EventResult::handled()
            }
            imba::event::Event::MouseDown { .. } if self.armed.load(Ordering::Relaxed) => {
                match self.command.take() {
                    Some(command) => imba::event::EventResult::command(command),
                    None => imba::event::EventResult::handled(),
                }
            }
            _ => imba::event::EventResult::Ignored,
        }
    }
}

#[cfg(test)]
impl TableEditor {
    pub(crate) fn cell_content(&self, row: usize, col: usize) -> &str {
        &self.rows[row][col].content
    }

    pub(crate) fn laid_widths(&self) -> &[Pt] {
        &self.widths
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hitbox {
    use super::*;
    use imba::event::{Event, MouseButton};

    #[test]
    fn clicking_anywhere_in_an_empty_cell_reaches_it() {
        let store = &imba::store::Store::new();
        let ui = ::editor::test_document::test_ui();
        use editor::markup::InlayEditing;
        let theme = editor::theme::embedded();
        let source = "| alpha | beta gamma |\n| --- | --- |\n| one | two |";
        let mut editor = TableEditor::new(parse_table(source).expect("a table"), store, ui, &theme);
        editor.set_range(0..source.len() as u32);
        editor.relay_all(Pt(300.0), store, ui, &theme);
        editor.insert_row(2, store, ui, &theme);

        let arena = Arena::default();
        let store = Store::new();
        let ui = UiCtx::dont_use_too_slow();
        let constraints = Constraints {
            min: Size::default(),
            max: Size::new(Pt(300.0), Pt::MAX),
        };

        // The table remembers the width it stands at when it is
        // placed, so the frame is realized, not only measured.
        let laid = imba::layout::Layout::layout(
            imba::View::display(&editor, &arena, &store, &ui),
            &arena,
            constraints,
        );
        let viewport = Rect::from_size(laid.size());
        let _ = imba::Thunk::realize(laid, &arena, viewport);
        let widths = solved_widths(&editor);
        let chrome = &editor.chrome;
        let strip = chrome.control_size + Pt(3.0);

        let row_top =
            strip + chrome.thickness * 3.0 + editor.row_heights[0] + editor.row_heights[1];
        let y = row_top + editor.row_heights[2] * 0.5;

        let mut x_left = strip + chrome.thickness;
        for (col, &width) in widths.iter().enumerate() {
            let point = gfx::Point::new(x_left + width - chrome.cell_pad_x - Pt(1.0), y);
            let widget = imba::layout::Layout::layout(
                imba::View::display(&editor, &arena, &store, &ui),
                &arena,
                constraints,
            );
            let viewport = Rect::from_size(widget.size());
            let widget = imba::Thunk::realize(widget, &arena, viewport);
            let result = imba::Widget::handle_event(
                &widget,
                &arena,
                &Event::MouseDown {
                    mods: Default::default(),
                    point,
                    button: MouseButton::Left,
                    count: 1,
                },
                viewport,
            );
            match result.into_command() {
                Some(TableCommand::Cell { row, col: hit, .. }) => {
                    assert_eq!((row, hit), (2, col), "the click lands in the empty cell");
                }
                _ => panic!("the click at {point:?} missed the empty cell in column {col}"),
            }
            x_left += width + chrome.thickness;
        }
    }

    fn solved_widths(editor: &TableEditor) -> Vec<Pt> {
        TableEditor::widths_at(&editor.intrinsics, editor.available(), &editor.chrome)
    }

    #[test]
    fn controls_arm_only_after_a_focused_paint() {
        let store = &imba::store::Store::new();
        let ui = ::editor::test_document::test_ui();
        use editor::markup::InlayEditing;
        use imba::event::{Event, MouseButton};
        let theme = editor::theme::embedded();
        let source = "| a | b |\n| --- | --- |\n| 1 | 2 |";
        let mut editor = TableEditor::new(parse_table(source).expect("a table"), store, ui, &theme);
        editor.set_range(0..source.len() as u32);
        editor.relay_all(Pt(300.0), store, ui, &theme);

        let arena = Arena::default();
        let store = Store::new();
        let ui = UiCtx::dont_use_too_slow();
        let constraints = Constraints {
            min: Size::default(),
            max: Size::new(Pt(300.0), Pt::MAX),
        };
        let unfocused_size = imba::ThunkBox::size(&imba::layout::Layout::layout(
            imba::View::display(&editor, &arena, &store, &ui),
            &arena,
            constraints,
        ));

        let strip = editor.chrome.control_size + Pt(3.0);
        let click = Event::MouseDown {
            mods: Default::default(),
            point: gfx::Point::new(
                strip + editor.chrome.thickness * 0.5,
                editor.chrome.control_size * 0.5,
            ),
            button: MouseButton::Left,
            count: 1,
        };
        let send = |editor: &TableEditor, event: &Event<'_>| {
            let widget = imba::layout::Layout::layout(
                imba::View::display(editor, &arena, &store, &ui),
                &arena,
                constraints,
            );
            let viewport = Rect::from_size(widget.size());
            let widget = imba::Thunk::realize(widget, &arena, viewport);
            imba::Widget::handle_event(&widget, &arena, event, viewport).into_commands()
        };

        assert!(
            send(&editor, &click).is_empty(),
            "unpainted controls are inert"
        );

        let mut surface = gfx_raster::raster_tuple((640, 480)).expect("a surface");
        let _ = send(
            &editor,
            &Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: true,
            },
        );
        assert!(
            send(&editor, &click)
                .iter()
                .any(|command| matches!(command, TableCommand::InsertColumn(0))),
            "a click after a focused paint inserts the column"
        );

        let _ = send(
            &editor,
            &Event::Paint {
                canvas: &surface.canvas(),
                grid: gfx::Grid {
                    density: gfx::Density(2.0),
                    origin: gfx::Point::new(Pt::ZERO, Pt::ZERO),
                },
                focused: false,
            },
        );
        assert!(
            send(&editor, &click).is_empty(),
            "invisible controls are inert"
        );

        editor.focused = Some((1, 0));
        assert_eq!(
            imba::ThunkBox::size(&imba::layout::Layout::layout(
                imba::View::display(&editor, &arena, &store, &ui),
                &arena,
                constraints
            )),
            unfocused_size,
            "focus never changes the table's size"
        );
    }
}
