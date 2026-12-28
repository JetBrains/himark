// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The palette's typographic pieces: the SHEET it stands on, the
//! row label whose typed letters are marked, and the key-hint
//! footer. Each is a named modifier or layout value — the views
//! compose them, nothing places pixels by hand.

use editor::theme::TypeRole;
use gfx::{Paint, Pt, Rect};
use hikit::modal::{ModalRequest, ModalView};
use hikit::ui::TextStyle;
use imba::{
    arena::Arena,
    dyn_view::DynCommand,
    layout::{Insets, LayoutExt as _},
    store::Store,
    ui::UiCtx,
    View,
};

pub(crate) use hikit::sheet::Sheet;

/// A modal STANDING ON a sheet: the view inside lays its content at
/// the sheet's width and its own height; the dressing centers it
/// under the window's top, paints the sheet beneath and catches the
/// press that lands beside it (click-away closes). A host that
/// draws its own island mounts the view bare instead.
#[derive(Clone)]
pub(crate) struct Sheeted<V: View> {
    inner: V,
    sheet: Sheet,
    close: fn() -> V::Command,
}

impl<V: View> Sheeted<V> {
    pub(crate) fn new(inner: V, sheet: Sheet, close: fn() -> V::Command) -> Self {
        Self {
            inner,
            sheet,
            close,
        }
    }
}

impl<V: View> View for Sheeted<V>
where
    V::Command: Clone,
{
    type Command = V::Command;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        self.inner.perform(store, ui, command, fx)
    }

    fn destroy(&mut self, store: &mut Store, fx: &mut imba::effect::Effects<'_, Self::Command>) {
        self.inner.destroy(store, fx)
    }

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        self.inner.focus_data(store, ui)
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        self.sheet
            .clone()
            .stand(self.inner.display(arena, store, ui), self.close)
    }
}

impl<V> ModalView for Sheeted<V>
where
    V: ModalView + View + Clone + Send + Sync + 'static,
    V::Command: Clone,
{
    fn take_request(&mut self) -> Option<ModalRequest> {
        self.inner.take_request()
    }

    fn set_query(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        query: &str,
        fx: &mut imba::effect::Effects<'_, DynCommand>,
    ) {
        self.inner.set_query(store, ui, query, fx)
    }

    fn focus_lost(&mut self) {
        self.inner.focus_lost()
    }

    /// The sheet is chrome, not identity: a downcast asks for the
    /// view inside.
    fn as_any(&self) -> &dyn std::any::Any {
        self.inner.as_any()
    }

    fn clone_modal(&self) -> Box<dyn ModalView> {
        Box::new(self.clone())
    }
}

/// A chrome style at a ramp rung, in `color`.
pub(crate) fn styled(ui: &UiCtx, role: &TypeRole, color: gfx::Color) -> TextStyle {
    TextStyle {
        font: hikit::fonts::role_font(ui, role),
        color,
        tracking: role.tracking,
        shaper: imba::layout::TextShaper::of(ui),
    }
}

/// The mono face at `size`, in `color` — keys and shortcuts.
pub(crate) fn mono(ui: &UiCtx, size: Pt, color: gfx::Color) -> TextStyle {
    TextStyle {
        font: hikit::fonts::mono_font(ui, size),
        color,
        tracking: Pt::ZERO,
        shaper: imba::layout::TextShaper::of(ui),
    }
}

/// The typed letters' mark: a heavier cut of the label's face and a
/// LIVE underline under the run.
#[derive(Clone)]
pub(crate) struct MatchMark {
    pub(crate) style: TextStyle,
    pub(crate) underline: gfx::Color,
    pub(crate) thickness: Pt,
    /// The underline's drop below the baseline.
    pub(crate) offset: Pt,
}

impl MatchMark {
    /// `plain`'s role, re-cut at `weight` in `color`.
    pub(crate) fn of(
        ui: &UiCtx,
        role: &TypeRole,
        weight: f32,
        color: gfx::Color,
        underline: gfx::Color,
        thickness: Pt,
        offset: Pt,
    ) -> Self {
        Self {
            style: styled(ui, &TypeRole { weight, ..*role }, color),
            underline,
            thickness,
            offset,
        }
    }

    /// One marked run: the text, underlined at its baseline.
    fn run<'a, Command: 'a>(
        &self,
        content: &str,
    ) -> impl imba::layout::Layout<'a, Command> + imba::layout::LayoutValue + 'a {
        let metrics = self.style.font.metrics().1;
        let ascent = -metrics.ascent;
        let (color, thickness, offset) = (self.underline, self.thickness, self.offset);
        // The underline may hang below the text's own box, which
        // clips what it paints: the run grows a foot to hold it.
        let foot = (offset + thickness - metrics.descent).max(Pt::ZERO).ceil();
        hikit::ui::text(&self.style, content)
            .pad_insets(Insets {
                bottom: foot,
                ..Default::default()
            })
            .backdrop(
                move |_arena: &Arena, canvas: &gfx::Canvas<'_>, grid: gfx::Grid, rect: Rect| {
                    let mut paint = Paint::default();
                    paint.set_color(color);
                    canvas.draw_rect(
                        grid.rect(Rect::from_xywh(
                            rect.left,
                            rect.top + ascent + offset,
                            rect.width(),
                            thickness,
                        )),
                        &paint,
                    );
                },
            )
    }
}

/// The byte ranges of `name` that a subsequence match of `query`
/// lands on, adjacent letters merged into one run — what the row
/// marks. Empty when the query does not match the name (it matched
/// something else, an id).
pub(crate) fn match_runs(name: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    for (at, ch) in name.char_indices() {
        let Some(&next) = wanted.peek() else { break };
        if ch.to_lowercase().eq(std::iter::once(next)) {
            wanted.next();
            let end = at + ch.len_utf8();
            match runs.last_mut() {
                Some(run) if run.end == at => run.end = end,
                _ => runs.push(at..end),
            }
        }
    }
    match wanted.peek() {
        Some(_) => Vec::new(),
        None => runs,
    }
}

/// A label as runs on one baseline: the plain stretches in `plain`,
/// the matched ones marked.
pub(crate) fn marked_label<'a, Command: 'a>(
    arena: &'a Arena,
    name: &str,
    runs: &[std::ops::Range<usize>],
    plain: &TextStyle,
    mark: &MatchMark,
) -> imba::layout::Row<'a, Command> {
    let mut row = imba::layout::Row::new(arena);
    let mut at = 0;
    for run in runs {
        if run.start > at {
            row = row.child_by_baseline(hikit::ui::text(plain, &name[at..run.start]));
        }
        row = row.child_by_baseline(mark.run(&name[run.clone()]));
        at = run.end;
    }
    if at < name.len() || name.is_empty() {
        row = row.child_by_baseline(hikit::ui::text(plain, &name[at..]));
    }
    row
}

/// The footer's key hints — "↑↓ move   ⏎ run   esc close": each key
/// in the mono face, its word in the label's, the hints a fixed gap
/// apart on one baseline.
pub(crate) fn key_hints<'a, Command: 'a>(
    arena: &'a Arena,
    hints: &[(&str, &str)],
    key: &TextStyle,
    word: &TextStyle,
    gap: Pt,
) -> imba::layout::Row<'a, Command> {
    let mut row = imba::layout::Row::new(arena);
    for (index, (keys, verb)) in hints.iter().enumerate() {
        let lead = match index {
            0 => Pt::ZERO,
            _ => gap,
        };
        row = row
            .child_by_baseline(hikit::ui::text(key, *keys).pad_insets(Insets {
                left: lead,
                ..Default::default()
            }))
            .child_by_baseline(hikit::ui::text(word, format!(" {verb}")));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::match_runs;

    #[test]
    fn runs_merge_adjacent_letters_and_fold_case() {
        assert_eq!(match_runs("Select All", "sel"), vec![0..3]);
        assert_eq!(match_runs("Select All", "sa"), vec![0..1, 7..8]);
        assert_eq!(
            match_runs("Select All", "xyz"),
            Vec::<std::ops::Range<usize>>::new()
        );
        assert_eq!(
            match_runs("Select All", ""),
            Vec::<std::ops::Range<usize>>::new()
        );
    }
}
