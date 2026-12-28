// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The diff FILE BAND, two dresses. `FileBand` is the canvas's (the
//! typographic redesign): one row of words on ONE baseline over the
//! ground, a hairline above — the dimmed directory leading into the
//! file name, the `+N −M` trail, a flexible gap, the ordinal and the
//! word buttons. No card, no glyphs: rank is size and weight.
//! `DiffHeaderFace` is the chat edit cell's compact painted band —
//! the fold chevron, the hairline glyph buttons — kept for the cells
//! until they adopt the band. Call sites map the presses onto their
//! own command type.

use gfx::{Paint, Pt, Rect, Size};
use imba::{
    arena::Arena,
    event::{Event, EventResult},
    store::Store,
    ui::UiCtx,
    Widget,
};

use editor::env;

/// What a press on the band means — the canvas header's affordances.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiffHeaderPress {
    /// The band's body (and the open-file button): the live file.
    OpenFile,
    /// The framed pair: the standalone side-by-side pane.
    OpenPane,
    /// The two columns: inline ⇄ split.
    ToggleFace,
    /// The chevron: fold the diff away / bring it back.
    ToggleCollapse,
}

/// What a call site asks the band to show.
pub struct DiffHeaderSpec {
    pub title: String,
    pub added: Option<i64>,
    pub removed: Option<i64>,
    /// Some(collapsed): the fold chevron stands at the left edge.
    pub chevron: Option<bool>,
    /// The right-edge buttons, RIGHTMOST FIRST (the canvas order).
    pub buttons: Vec<DiffHeaderPress>,
    /// What the band's body presses. None: the body is inert.
    pub primary: Option<DiffHeaderPress>,
    /// Title typography — the canvas passes its H1, the chat its cell
    /// title. The trail and the glyphs size from the chat chrome in
    /// both, so the affordances match across the app.
    pub title_size: Pt,
    pub bold: bool,
    pub title_color: Option<gfx::Color>,
    /// The text baseline, from the band's top.
    pub baseline: Pt,
}

pub struct DiffHeaderFace {
    /// The directory half of the title, trailing slash kept — dimmed.
    prefix: String,
    /// The leaf: the file name (plus any call-site suffix).
    title: String,
    added: Option<i64>,
    removed: Option<i64>,

    band: Pt,
    width: Pt,
    inset: Pt,
    baseline: Pt,

    title_font: gfx::Font,
    title_color: gfx::Color,
    trail_font: gfx::Font,
    shaper: std::rc::Rc<imba::layout::TextShaper>,
    added_color: gfx::Color,
    removed_color: gfx::Color,
    affordance_color: gfx::Color,

    chevron: Option<(Rect, bool)>,
    buttons: Vec<(DiffHeaderPress, Rect)>,
    primary: Option<DiffHeaderPress>,
}

impl DiffHeaderFace {
    pub fn new(store: &Store, ui: &UiCtx, spec: DiffHeaderSpec, band: Pt, width: Pt) -> Self {
        let theme = env::Themes::of(store);
        let chrome = theme.part(::hikit::chrome::ChatChrome::KEY);
        let mut title_font = hikit::fonts::ui_text_font(ui, spec.title_size);
        if spec.bold {
            title_font.set_embolden(true);
        }
        let inset = chrome.pad;
        let glyph = chrome.title_size * 1.2;
        let zone = glyph + chrome.title_size;

        // Button zones, right edge inward — first in the spec sits
        // rightmost, the canvas's own walk.
        let mut buttons = Vec::new();
        let mut right = width - inset;
        for press in spec.buttons {
            buttons.push((press, Rect::from_xywh(right - zone, Pt(0.0), zone, band)));
            right -= zone;
        }

        // The path splits at its last slash: the directories dim, the
        // file name carries the title weight.
        let split = spec.title.rfind('/').map(|at| at + 1).unwrap_or(0);
        let (prefix, title) = spec.title.split_at(split);

        Self {
            prefix: prefix.to_owned(),
            title: title.to_owned(),
            added: spec.added.filter(|n| *n > 0),
            removed: spec.removed.filter(|n| *n > 0),
            band,
            width,
            inset,
            baseline: spec.baseline,
            title_font,
            title_color: spec.title_color.unwrap_or(chrome.text_color.0),
            trail_font: hikit::fonts::ui_text_font(ui, chrome.title_size),
            shaper: imba::layout::TextShaper::of(ui),
            added_color: chrome.added_color.0,
            removed_color: chrome.removed_color.0,
            affordance_color: chrome.loader_color.0,
            chevron: spec.chevron.map(|collapsed| {
                (
                    Rect::from_xywh(Pt(0.0), Pt(0.0), inset + chrome.title_size, band),
                    collapsed,
                )
            }),
            buttons,
            primary: spec.primary,
        }
    }

    pub fn widget<Command, Map>(self, map: Map) -> DiffHeaderWidget<Map>
    where
        Map: Fn(DiffHeaderPress) -> Option<Command>,
    {
        DiffHeaderWidget { face: self, map }
    }

    fn press_at(&self, x: Pt) -> Option<DiffHeaderPress> {
        if let Some((zone, _)) = &self.chevron {
            if zone.right > x {
                return Some(DiffHeaderPress::ToggleCollapse);
            }
        }
        for (press, zone) in &self.buttons {
            if x >= zone.left && x < zone.right {
                return Some(*press);
            }
        }
        self.primary
    }

    /// Where the trail (and the title's left clamp) starts: after the
    /// chevron when one stands, at the inset otherwise.
    fn lead(&self) -> Pt {
        match &self.chevron {
            Some((zone, _)) => zone.right,
            None => self.inset,
        }
    }

    fn paint(&self, canvas: &gfx::Canvas<'_>, grid: gfx::Grid, rect: Rect) {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        let baseline = rect.top + self.baseline;
        let at = |x: Pt, y: Pt| grid.point(gfx::Point::new(x, y));

        // The chevron: right-pointing when collapsed, down when open.
        if let Some((zone, collapsed)) = &self.chevron {
            let glyph = self.trail_font.size() * 0.5;
            let center = (
                rect.left + zone.left + self.inset * 0.5 + glyph * 0.5,
                baseline - glyph * 0.6,
            );
            paint.set_style(gfx::paint::Style::Stroke);
            paint.set_stroke_width(grid.length((glyph * 0.22).max(Pt(0.5))));
            paint.set_stroke_cap(gfx::paint::Cap::Round);
            paint.set_color(self.affordance_color);
            let mut path = gfx::PathBuilder::new();
            if *collapsed {
                path.move_to(at(center.0 - glyph * 0.25, center.1 - glyph * 0.5));
                path.line_to(at(center.0 + glyph * 0.35, center.1));
                path.line_to(at(center.0 - glyph * 0.25, center.1 + glyph * 0.5));
            } else {
                path.move_to(at(center.0 - glyph * 0.5, center.1 - glyph * 0.25));
                path.line_to(at(center.0, center.1 + glyph * 0.35));
                path.line_to(at(center.0 + glyph * 0.5, center.1 - glyph * 0.25));
            }
            canvas.draw_path(&path.detach(), &paint);
            paint.set_style(gfx::paint::Style::Fill);
        }

        // The text run clips at the buttons — a narrow pane crops the
        // path and counts rather than drawing through the glyphs.
        let buttons_left = self
            .buttons
            .last()
            .map(|(_, zone)| zone.left - self.inset * 0.5)
            .unwrap_or(self.width - self.inset);
        canvas.save();
        canvas.clip_rect(
            grid.rect(Rect::new(
                rect.left,
                rect.top,
                rect.left + buttons_left,
                rect.bottom,
            )),
            false,
        );

        // The directory prefix, dimmed, leading into the file name.
        let mut x = rect.left + self.lead();
        if !self.prefix.is_empty() {
            x += self.shaper.draw(
                canvas,
                grid,
                &self.trail_font,
                &self.prefix,
                self.affordance_color,
                Pt::ZERO,
                x,
                baseline,
            );
        }
        x += self.shaper.draw(
            canvas,
            grid,
            &self.title_font,
            &self.title,
            self.title_color,
            Pt::ZERO,
            x,
            baseline,
        ) + self.trail_font.size();

        // The +N −M trail after the name.
        if let Some(added) = self.added {
            let label = format!("+{added}");
            x += self.shaper.draw(
                canvas,
                grid,
                &self.trail_font,
                &label,
                self.added_color,
                Pt::ZERO,
                x,
                baseline,
            ) + Pt(4.0);
        }
        if let Some(removed) = self.removed {
            self.shaper.draw(
                canvas,
                grid,
                &self.trail_font,
                &format!("−{removed}"),
                self.removed_color,
                Pt::ZERO,
                x,
                baseline,
            );
        }
        canvas.restore();

        // The buttons, hairline glyphs on the affordance color. Each
        // glyph's frame lands on the pixel grid; its inner strokes are
        // then laid out inside that frame, in pixels.
        paint.set_style(gfx::paint::Style::Stroke);
        paint.set_color(self.affordance_color);
        let side = self.trail_font.size() * 1.05;
        paint.set_stroke_width(grid.length((side * 0.11).max(Pt(0.5))));
        let corner = grid.length(Pt(1.0));
        for (press, zone) in &self.buttons {
            let center = (
                rect.left + zone.left + zone.width() * 0.5,
                baseline - side * 0.42,
            );
            let half = side * 0.5;
            let frame = grid.rect(Rect::from_xywh(
                center.0 - half,
                center.1 - half,
                side,
                side,
            ));
            let (wide, tall) = (frame.width(), frame.height());
            let middle = gfx::Point::new(frame.left + wide * 0.5, frame.top + tall * 0.5);
            match press {
                DiffHeaderPress::ToggleFace => {
                    // Two columns — switch the diff's face.
                    canvas.draw_round_rect(frame, corner, corner, &paint);
                    canvas.draw_line(
                        gfx::Point::new(middle.x, frame.top),
                        gfx::Point::new(middle.x, frame.bottom),
                        &paint,
                    );
                }
                DiffHeaderPress::OpenFile => {
                    // A corner arrow leaving the box.
                    let (inset_x, inset_y) = (wide * 0.22, tall * 0.22);
                    let mut path = gfx::PathBuilder::new();
                    path.move_to(gfx::Point::new(middle.x, frame.top + inset_y));
                    path.line_to(gfx::Point::new(frame.left + inset_x, frame.top + inset_y));
                    path.line_to(gfx::Point::new(
                        frame.left + inset_x,
                        frame.bottom - inset_y,
                    ));
                    path.line_to(gfx::Point::new(
                        frame.right - inset_x,
                        frame.bottom - inset_y,
                    ));
                    path.line_to(gfx::Point::new(frame.right - inset_x, middle.y));
                    canvas.draw_path(&path.detach(), &paint);
                    let mut arrow = gfx::PathBuilder::new();
                    arrow.move_to(gfx::Point::new(
                        middle.x + wide * 0.05,
                        middle.y - tall * 0.05,
                    ));
                    arrow.line_to(gfx::Point::new(frame.right, frame.top));
                    arrow.move_to(gfx::Point::new(frame.right - wide * 0.32, frame.top));
                    arrow.line_to(gfx::Point::new(frame.right, frame.top));
                    arrow.line_to(gfx::Point::new(frame.right, frame.top + tall * 0.32));
                    canvas.draw_path(&arrow.detach(), &paint);
                }
                DiffHeaderPress::OpenPane => {
                    // A framed pair of panes — the standalone
                    // side-by-side diff.
                    canvas.draw_round_rect(frame, corner, corner, &paint);
                    canvas.draw_line(
                        gfx::Point::new(middle.x, frame.top),
                        gfx::Point::new(middle.x, frame.bottom),
                        &paint,
                    );
                    canvas.draw_line(
                        gfx::Point::new(frame.left, middle.y),
                        gfx::Point::new(middle.x, middle.y),
                        &paint,
                    );
                }
                _ => {}
            }
        }
        paint.set_style(gfx::paint::Style::Fill);
    }
}

pub struct DiffHeaderWidget<Map> {
    face: DiffHeaderFace,
    map: Map,
}

impl<'a, Command, Map> Widget<'a, Command> for DiffHeaderWidget<Map>
where
    Map: Fn(DiffHeaderPress) -> Option<Command>,
{
    fn size(&self) -> Size {
        Size::new(self.face.width, self.face.band)
    }

    fn handle_event(
        &self,
        _arena: &Arena,
        event: &Event<'_>,
        _viewport: Rect,
    ) -> EventResult<Command> {
        match event {
            Event::Paint { canvas, grid, .. } => {
                self.face
                    .paint(*canvas, *grid, Rect::from_size(self.size()));
                EventResult::handled()
            }
            Event::MouseDown {
                button: imba::event::MouseButton::Left,
                point,
                ..
            } => match self
                .face
                .press_at(point.x)
                .and_then(|press| (self.map)(press))
            {
                Some(command) => EventResult::command(command),
                None => EventResult::Ignored,
            },
            _ => EventResult::Ignored,
        }
    }
}

// ------------------------------------------------------------ file band

/// The canvas's FILE BAND (Main.dc.html, the file band): the words of
/// one file on one baseline, a hairline above, the FOLD ground under —
/// the same tint the diff's fold bands wear, so the band reads as
/// chrome against the code and the page ground around it. The title
/// group (directory, name, counts) presses `on_title`; the word
/// buttons trail at the right edge, the ordinal before them.
pub struct FileBand<'a, Command> {
    title: String,
    added: Option<i64>,
    removed: Option<i64>,
    collapsed: bool,
    ordinal: Option<(usize, usize)>,
    on_title: Option<std::rc::Rc<dyn Fn() -> Command + 'a>>,
    /// The trailing word buttons, left to right.
    words: Vec<(&'static str, std::rc::Rc<dyn Fn() -> Command + 'a>)>,
    styles: FileBandStyles,
    chrome: std::sync::Arc<::hikit::chrome::DiffChrome>,
    lead: Pt,
    rule: gfx::Color,
    ground: gfx::Color,
}

/// The band's RANKS: the directory and the trail in the brief rung,
/// the name in its own heavier one, the ordinal a step smaller.
#[derive(Clone)]
struct FileBandStyles {
    dir: hikit::ui::TextStyle,
    name: hikit::ui::TextStyle,
    added: hikit::ui::TextStyle,
    removed: hikit::ui::TextStyle,
    ordinal: hikit::ui::TextStyle,
    word: hikit::ui::TextStyle,
}

/// The band's height from the chrome alone — what the canvas reserves
/// for a header row before it lays out: the insets around the name's
/// line box.
pub fn file_band_height(store: &Store) -> Pt {
    let chrome = env::Themes::of(store).part(::hikit::chrome::DiffChrome::KEY);
    file_band_height_of(&chrome)
}

pub fn file_band_height_of(chrome: &::hikit::chrome::DiffChrome) -> Pt {
    chrome.band_pad_top
        + (chrome.file_name.size * chrome.file_name.line_height).ceil()
        + chrome.band_pad_bottom
}

impl<'a, Command: 'a> FileBand<'a, Command> {
    pub fn new(store: &Store, ui: &UiCtx, title: &str) -> Self {
        let theme = env::Themes::of(store);
        let ink = theme.part(::editor::theme::InkChrome::KEY);
        let chrome = theme.part(::hikit::chrome::DiffChrome::KEY);
        let brief = hikit::ui::brief(store, ui);
        let name = hikit::ui::TextStyle {
            font: hikit::fonts::role_font(ui, &chrome.file_name),
            color: ink.ink.0,
            tracking: chrome.file_name.tracking,
            shaper: brief.shaper.clone(),
        };
        Self {
            title: title.to_owned(),
            added: None,
            removed: None,
            collapsed: false,
            ordinal: None,
            on_title: None,
            words: Vec::new(),
            styles: FileBandStyles {
                dir: brief.clone(),
                name,
                added: brief.clone().colored(ink.added.0),
                removed: brief.clone().colored(ink.removed.0),
                ordinal: brief.clone().sized(chrome.ordinal_size),
                word: brief,
            },
            lead: theme
                .part(::editor::theme::WindowChrome::KEY)
                .code_text_edge,
            rule: ink.rule.0,
            ground: chrome.fold_background.0,
            chrome,
        }
    }

    pub fn counts(mut self, added: Option<i64>, removed: Option<i64>) -> Self {
        self.added = added.filter(|n| *n > 0);
        self.removed = removed.filter(|n| *n > 0);
        self
    }

    /// A collapsed file's name steps down an ink — the fold state is
    /// typographic, no chevron.
    pub fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }

    /// "file N of M", before the word buttons.
    pub fn ordinal(mut self, at: usize, of: usize) -> Self {
        self.ordinal = Some((at, of));
        self
    }

    pub fn on_title(mut self, press: impl Fn() -> Command + 'a) -> Self {
        self.on_title = Some(std::rc::Rc::new(press));
        self
    }

    /// A trailing word button, after the ones already added.
    pub fn word(mut self, label: &'static str, press: impl Fn() -> Command + 'a) -> Self {
        self.words.push((label, std::rc::Rc::new(press)));
        self
    }
}

impl<'a, Command> imba::layout::LayoutValue for FileBand<'a, Command> {}

impl<'a, Command: 'a> imba::layout::Layout<'a, Command> for FileBand<'a, Command> {
    type Thunk = imba::ThunkBox<'a, Command>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, Command> {
        use hikit::ui::text;
        use imba::layout::{Insets, LayoutExt as _, Row};
        let FileBand {
            title,
            added,
            removed,
            collapsed,
            ordinal,
            on_title,
            words,
            styles,
            chrome,
            lead,
            rule,
            ground,
        } = self;
        let (collapsed, lead, rule, ground) = (*collapsed, *lead, *rule, *ground);
        let gap = |left: Pt| Insets {
            left,
            ..Default::default()
        };

        // The path splits at its last slash: the directories dim, the
        // file name carries the band's weight.
        let split = title.rfind('/').map(|at| at + 1).unwrap_or(0);
        let (dir, name) = title.split_at(split);
        let mut name_style = styles.name.clone();
        if collapsed {
            name_style = name_style.colored(styles.word.color);
        }
        let mut heading = Row::new(arena);
        if !dir.is_empty() {
            heading = heading.child_by_baseline(text(&styles.dir, dir));
        }
        let step = match dir.is_empty() {
            true => Pt::ZERO,
            false => chrome.band_name_gap,
        };
        heading = heading.child_by_baseline(text(&name_style, name).pad_insets(gap(step)));
        // The trail: `+N −M`, one word space apart.
        let space = styles.added.shaper.advance(&styles.added.font, " ");
        let mut lead_gap = chrome.band_gap;
        if let Some(added) = added {
            heading = heading.child_by_baseline(
                text(&styles.added, format!("+{added}")).pad_insets(gap(lead_gap)),
            );
            lead_gap = space;
        }
        if let Some(removed) = removed {
            heading = heading.child_by_baseline(
                text(&styles.removed, format!("−{removed}")).pad_insets(gap(lead_gap)),
            );
        }
        let heading: imba::layout::LayoutBox<'a, Command> = match on_title {
            Some(press) => {
                let press = press.clone();
                imba::layout::LayoutBox::new(arena, heading.on_click(move || press()))
            }
            None => imba::layout::LayoutBox::new(arena, heading),
        };

        let mut trailing = Row::new(arena);
        if let Some((at, of)) = ordinal {
            trailing =
                trailing.child_by_baseline(text(&styles.ordinal, format!("file {at} of {of}")));
        }
        for (label, press) in words {
            let press = press.clone();
            trailing = trailing.child_by_baseline(
                text(&styles.word, *label)
                    .on_click(move || press())
                    .pad_insets(gap(chrome.band_gap)),
            );
        }

        // One Row, one baseline group — the column header's shape:
        // the heading, a main-axis-only flexible gap, the trailing
        // words.
        let width = constraints.max.width.max(Pt(0.5));
        let height = file_band_height_of(&chrome);
        let room = (width - lead - chrome.band_pad_right).max(Pt(0.5));
        let laid = Row::new(arena)
            .child_by_baseline(heading)
            .weighted(1.0, imba::layout::Fill::new().height(Pt(0.0)))
            .child_by_baseline(trailing)
            .layout(
                arena,
                imba::constraints::Constraints {
                    min: Size::new(room, Pt(0.0)),
                    max: Size::new(room, height),
                },
            );
        // The baseline sits where CSS puts it in the name's line box:
        // half the leading above the ascent.
        let (_, metrics) = styles.name.font.metrics();
        let (ascent, descent) = (-metrics.ascent, metrics.descent);
        let line = chrome.file_name.size * chrome.file_name.line_height;
        let baseline = chrome.band_pad_top + (line - ascent - descent) * 0.5 + ascent;
        let at = laid.first_baseline().unwrap_or(Pt(0.0));
        let mut band = imba::container::container(arena, Size::new(width, height));
        band.place_boxed(lead, baseline - at, laid);
        // Layers, bottom up: the ground, the hairline over it, the
        // words on top — the rule inside the ground, never under it.
        imba::ThunkBox::new(
            arena,
            imba::thunk_ext::ThunkExt::paint_below(
                hikit::ui::Hairline::new(rule).top().wrap(band),
                hikit::ui::ground(ground),
            ),
        )
    }
}
