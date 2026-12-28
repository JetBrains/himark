// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The postline of the diagnostics of one line
//! (docs/editor/postline.md): a pill at the right of the line with
//! the message of the gravest diagnostic. A press opens a card under
//! the pill with the full text of every diagnostic of the line. A
//! press outside the card closes it.

use std::sync::Arc;

use editor::hover::HoverView;
use editor::theme::StyleId;
use editor::theme::ThemeStyles as _;
use imba::layout::LayoutExt as _;
use imba::store::Store;
use imba::with_overlay::{Placement, WithOverlay, WithOverlayCommand};

/// The size of the pill text against the code beside it. The sizes
/// of the theme are points, so the pill is a ratio of the
/// source-code size.
const PILL_SCALE: f32 = 0.8;

/// The opacity of the pill ground, of 255: a wash of the severity
/// color that leaves the text readable.
const PILL_WASH: u8 = 44;

#[derive(Clone)]
pub struct DiagnosticPostline {
    pill: WithOverlay<Pill, HoverView>,

    /// The text of the card: every diagnostic of the line, whole.
    full: Arc<str>,
}

impl DiagnosticPostline {
    /// `brief` is the one line that the pill shows, `more` the count
    /// of the other diagnostics of the line, `full` the text of the
    /// card.
    pub fn new(severity: StyleId, brief: &str, more: usize, full: &str) -> Self {
        Self {
            pill: WithOverlay::new(
                Pill {
                    severity,
                    brief: brief.into(),
                    more,
                },
                Placement::Below,
            )
            .dismissing_on_outside_press(),
            full: full.into(),
        }
    }

    pub fn brief(&self) -> &str {
        &self.pill.view.brief
    }

    pub fn more(&self) -> usize {
        self.pill.view.more
    }

    pub fn full(&self) -> &str {
        &self.full
    }

    pub fn open(&self) -> bool {
        self.pill.overlay().is_some()
    }
}

impl imba::View for DiagnosticPostline {
    type Command = WithOverlayCommand<PillCommand, editor::editor_view::EditorCommand, HoverView>;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        // The card is built at the press, not with the markup: a file
        // can hold hundreds of diagnostics, and a card is a document.
        let command = match command {
            WithOverlayCommand::Host(PillCommand::Open) => WithOverlayCommand::Show(
                HoverView::plain(store, &self.full, ui, &editor::env::Themes::of(store)),
            ),
            other => other,
        };
        self.pill.perform(store, ui, command, fx)
    }

    fn display<'a>(
        &'a self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a imba::ui::UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        self.pill.display(arena, store, ui)
    }
}

#[derive(Clone)]
pub enum PillCommand {
    Open,
}

impl std::fmt::Display for PillCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("open diagnostic")
    }
}

/// The pill: a disc in the severity color, then the message. The
/// message ends with an ellipsis where the room of the line ends.
#[derive(Clone)]
struct Pill {
    severity: StyleId,
    brief: Arc<str>,
    more: usize,
}

impl imba::View for Pill {
    type Command = PillCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _command: Self::Command,
        _fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
    }

    fn display<'a>(
        &'a self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a imba::ui::UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        let theme = editor::env::Themes::of(store);
        let code = theme.resolve([StyleId::SourceCode]);
        let size = code
            .font_size
            .or(theme.styles().base().font_size)
            .unwrap_or(gfx::Pt(16.0))
            * PILL_SCALE;
        let style = hikit::ui::label(store, ui).sized(size);
        let color = theme
            .resolve([self.severity])
            .squiggle
            .unwrap_or(style.color);
        let label = match self.more {
            0 => self.brief.to_string(),
            more => format!("{}  +{more}", self.brief),
        };
        imba::layout::Row::new(arena)
            .gap(size * 0.4)
            .align_items(imba::layout::CrossAlign::Center)
            .child(hikit::ui::Disc::filled(color, size * 0.45))
            .child(hikit::ui::text(&style, label))
            .pad_xy(size * 0.5, size * 0.1)
            .backdrop(
                hikit::ui::Surface::fill(color.with_a(PILL_WASH))
                    .radius(size * 0.35)
                    .painter(),
            )
            .on_click(|| PillCommand::Open)
    }
}
