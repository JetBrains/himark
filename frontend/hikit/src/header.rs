// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The COLUMN HEADER: every column's top band — a title, its quiet
//! subtitle, a row of tabs, the trailing text buttons — all words on
//! ONE baseline over the ground, a hairline under. There are no
//! icons and no fills: rank is size and weight (docs/Design.md,
//! "the headers share ONE baseline"). A column names its header
//! by its items; the band's height, baseline, gaps and inks come
//! from the toolbar chrome.

use gfx::{Pt, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    layout::{Layout, LayoutExt as _},
    store::Store,
    ui::UiCtx,
};

use crate::ui::{text, Hairline, TextStyle};

/// One word on the band: inert, or a press minting a command. A
/// button keeps a RESERVE after its word — a tab's slot is as wide
/// as the word in the title rank, so standing or dim it takes the
/// same room and its neighbours never shift.
enum Item<'a, Command> {
    Text(imba::layout::Text),
    Button(imba::layout::Text, Pt, Box<dyn Fn() -> Command + 'a>),
}

/// The header's RANKS: the title (the file, the session), its
/// subtitle, the display action (Sessions), the quiet buttons, the
/// dimmed tabs and the STANDING tab — the tabs' own size in the
/// title's weight and ink, so switching tabs moves no word.
#[derive(Clone)]
pub struct HeaderStyles {
    pub title: TextStyle,
    pub subtitle: TextStyle,
    pub display: TextStyle,
    pub button: TextStyle,
    pub dim: TextStyle,
    pub tab_active: TextStyle,
}

impl HeaderStyles {
    /// A tab's SLOT: the word's width in whichever rank is wider —
    /// standing or dim — so a tab's size never follows its selection.
    pub fn tab_width(&self, label: &str) -> Pt {
        let standing = self.tab_active.shaper.advance(&self.tab_active.font, label);
        let dim = self.dim.shaper.advance(&self.dim.font, label);
        standing.max(dim)
    }

    pub fn of(store: &Store, ui: &UiCtx) -> Self {
        let chrome = editor::env::Themes::of(store).part(crate::chrome::ToolbarChrome::KEY);
        Self {
            title: crate::ui::title(store, ui).colored(chrome.title_color.0),
            subtitle: crate::ui::subtitle(store, ui),
            display: crate::ui::display(store, ui),
            button: crate::ui::subtitle(store, ui).colored(chrome.button_text_color.0),
            dim: crate::ui::subtitle(store, ui).colored(chrome.dim_text_color.0),
            tab_active: crate::ui::tab_active(store, ui).colored(chrome.title_color.0),
        }
    }
}

pub struct ColumnHeader<'a, Command> {
    arena: &'a Arena,
    chrome: std::sync::Arc<crate::chrome::ToolbarChrome>,
    ground: gfx::Color,
    styles: HeaderStyles,
    /// The first word's x — the column's text edge.
    lead: Pt,
    /// (gap before, item): the leading group, left to right.
    leading: Vec<imba::layout::LayoutBox<'a, Command>>,
    /// The trailing group, left to right, ending `trailing_inset`
    /// short of the right edge.
    trailing: Vec<imba::layout::LayoutBox<'a, Command>>,
    /// How far short of the right edge the trailing group ends —
    /// the chrome's own inset unless host chrome stands there.
    trailing_inset: Pt,
}

impl<'a, Command: 'a> ColumnHeader<'a, Command> {
    pub fn new(arena: &'a Arena, store: &Store, ui: &UiCtx, lead: Pt) -> Self {
        let theme = editor::env::Themes::of(store);
        let chrome = theme.part(crate::chrome::ToolbarChrome::KEY);
        Self {
            arena,
            trailing_inset: chrome.trailing_inset,
            chrome,
            ground: theme.part(::editor::theme::InkChrome::KEY).ground.0,
            styles: HeaderStyles::of(store, ui),
            lead,
            leading: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// End the trailing group `inset` short of the right edge — the
    /// rightmost header clears the host's window buttons.
    pub fn trailing_inset(mut self, inset: Pt) -> Self {
        self.trailing_inset = inset;
        self
    }

    pub fn styles(&self) -> &HeaderStyles {
        &self.styles
    }

    /// `item` at the end of `items`, `gap` after the item before it.
    fn push(
        arena: &'a Arena,
        items: &mut Vec<imba::layout::LayoutBox<'a, Command>>,
        gap: Pt,
        item: Item<'a, Command>,
    ) {
        let insets = |reserve: Pt| imba::layout::Insets {
            left: match items.is_empty() {
                true => Pt::ZERO,
                false => gap,
            },
            right: reserve,
            ..Default::default()
        };
        let item = match item {
            Item::Text(text) => {
                imba::layout::LayoutBox::new(arena, text.pad_insets(insets(Pt::ZERO)))
            }
            Item::Button(text, reserve, on_press) => imba::layout::LayoutBox::new(
                arena,
                text.on_click(move || on_press())
                    .pad_insets(insets(reserve)),
            ),
        };
        items.push(item);
    }

    /// The title — the column's name. After tabs it stands the tabs'
    /// title gap off them; first, it leads.
    pub fn title(mut self, label: impl Into<String>) -> Self {
        let item = Item::Text(text(&self.styles.title, label));
        Self::push(
            self.arena,
            &mut self.leading,
            self.chrome.tabs_title_gap,
            item,
        );
        self
    }

    /// The subtitle, `subtitle_gap` after the title.
    pub fn subtitle(mut self, label: impl Into<String>) -> Self {
        let item = Item::Text(text(&self.styles.subtitle, label));
        Self::push(
            self.arena,
            &mut self.leading,
            self.chrome.subtitle_gap,
            item,
        );
        self
    }

    /// A tab: the active one stands in the tabs' size with the
    /// title's weight, the rest in the dim rank; a press mints its
    /// command.
    pub fn tab(
        mut self,
        label: impl Into<String>,
        active: bool,
        on_press: impl Fn() -> Command + 'a,
    ) -> Self {
        let label = label.into();
        let style = match active {
            true => &self.styles.tab_active,
            false => &self.styles.dim,
        };
        let slot = self.styles.tab_width(&label);
        let reserve = (slot - style.shaper.advance(&style.font, &label)).max(Pt::ZERO);
        let item = Item::Button(text(style, label), reserve, Box::new(on_press));
        Self::push(self.arena, &mut self.leading, self.chrome.tab_gap, item);
        self
    }

    /// A trailing TAB: the standing rank while it stands, the quiet
    /// rank otherwise, in a slot the standing rank sizes.
    pub fn trailing_tab(
        mut self,
        label: impl Into<String>,
        active: bool,
        on_press: impl Fn() -> Command + 'a,
    ) -> Self {
        let label = label.into();
        let style = match active {
            true => &self.styles.tab_active,
            false => &self.styles.button,
        };
        let slot = self.styles.tab_width(&label);
        let reserve = (slot - style.shaper.advance(&style.font, &label)).max(Pt::ZERO);
        let item = Item::Button(text(style, label), reserve, Box::new(on_press));
        Self::push(
            self.arena,
            &mut self.trailing,
            self.chrome.button_text_gap,
            item,
        );
        self
    }

    /// A trailing text button in the quiet rank.
    pub fn button(mut self, label: impl Into<String>, on_press: impl Fn() -> Command + 'a) -> Self {
        let item = Item::Button(
            text(&self.styles.button, label),
            Pt::ZERO,
            Box::new(on_press),
        );
        Self::push(
            self.arena,
            &mut self.trailing,
            self.chrome.button_text_gap,
            item,
        );
        self
    }

    /// A trailing text button in the dim rank (a closed side column's
    /// tabs, the quiet toggles).
    pub fn dim_button(
        mut self,
        label: impl Into<String>,
        on_press: impl Fn() -> Command + 'a,
    ) -> Self {
        let item = Item::Button(text(&self.styles.dim, label), Pt::ZERO, Box::new(on_press));
        Self::push(self.arena, &mut self.trailing, self.chrome.tab_gap, item);
        self
    }

    /// A trailing text button in the DISPLAY rank — the column's one
    /// big action.
    pub fn display_button(
        mut self,
        label: impl Into<String>,
        on_press: impl Fn() -> Command + 'a,
    ) -> Self {
        let item = Item::Button(
            text(&self.styles.display, label),
            Pt::ZERO,
            Box::new(on_press),
        );
        Self::push(
            self.arena,
            &mut self.trailing,
            self.chrome.button_text_gap,
            item,
        );
        self
    }

    /// A trailing inert text (a count, a status).
    pub fn trailing_text(mut self, label: impl Into<String>) -> Self {
        let item = Item::Text(text(&self.styles.subtitle, label));
        Self::push(
            self.arena,
            &mut self.trailing,
            self.chrome.button_text_gap,
            item,
        );
        self
    }

    /// The band's height — what a column reserves for it.
    pub fn band_height(&self) -> Pt {
        self.chrome.height
    }

    fn group(
        arena: &'a Arena,
        items: &[imba::layout::LayoutBox<'a, Command>],
    ) -> imba::layout::Row<'a, Command> {
        items
            .iter()
            .fold(imba::layout::Row::new(arena), |row, item| {
                row.child_by_baseline(*item)
            })
    }
}

impl<'a, Command> imba::layout::LayoutValue for ColumnHeader<'a, Command> {}

impl<'a, Command: 'a> Layout<'a, Command> for ColumnHeader<'a, Command> {
    type Thunk = imba::ThunkBox<'a, Command>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, Command> {
        let ColumnHeader {
            chrome,
            leading,
            trailing,
            ..
        } = self;
        let (ground, lead, trailing_inset) = (self.ground, self.lead, self.trailing_inset);
        let width = constraints.max.width.max(Pt(0.5));
        let height = chrome.height;
        let room = (width - lead - trailing_inset).max(Pt(0.5));
        // One Row, one baseline group: the leading words, a flexible
        // gap, the trailing words. The gap is MAIN-AXIS only so the
        // group's extent stays the words' (the ListRow rule).
        let words = imba::layout::Row::new(arena)
            .child_by_baseline(Self::group(arena, leading))
            .weighted(1.0, imba::layout::Fill::new().height(Pt(0.0)))
            .child_by_baseline(Self::group(arena, trailing))
            .layout(
                arena,
                Constraints {
                    min: Size::new(room, Pt(0.0)),
                    max: Size::new(room, height),
                },
            );
        // The group's line lands on the chrome's baseline — the same
        // y in every header, whatever each one's largest word.
        let baseline = words.first_baseline().unwrap_or(Pt(0.0));
        let mut band = imba::container::container(arena, Size::new(width, height));
        band.place_boxed(lead, chrome.title_baseline - baseline, words);
        // A press on the band's bare ground is NOBODY's: it falls
        // through to the window (the titlebar drag on macOS).
        // The ground paints FIRST, the rule over it, the words last.
        imba::ThunkBox::new(
            arena,
            imba::thunk_ext::ThunkExt::paint_below(
                Hairline::new(chrome.rule.0).bottom().wrap(band),
                move |_arena, canvas, grid, rect| {
                    let mut paint = gfx::Paint::default();
                    paint.set_color(ground);
                    canvas.draw_rect(grid.rect(rect), &paint);
                },
            ),
        )
    }
}

/// The width a group of dim tab labels takes in a header — what a
/// neighboring header reserves for them before the dock opens.
pub fn tabs_width(store: &Store, ui: &UiCtx, labels: &[&str]) -> Pt {
    if labels.is_empty() {
        return Pt::ZERO;
    }
    let chrome = editor::env::Themes::of(store).part(crate::chrome::ToolbarChrome::KEY);
    let style = HeaderStyles::of(store, ui).dim;
    let words: Pt = labels
        .iter()
        .map(|label| style.shaper.advance(&style.font, label))
        .sum();
    words + chrome.tab_gap * labels.len().saturating_sub(1) as f32 + chrome.trailing_inset
}
