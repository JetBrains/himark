// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Pt, Size};
use imba::{
    arena::Arena,
    constraints::Constraints,
    effect::Effects,
    event::{Event, EventResult},
    layout::LayoutExt as _,
    store::Store,
    ui::UiCtx,
    Thunk, View, Widget,
};

/// What the label NAMES — resolved to a theme color at display time
/// (rows live long in ropes; a baked color would survive a theme
/// switch).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum TreeTint {
    #[default]
    Label,
    Directory,
    File,
}

#[derive(Clone)]
pub struct TreeLabel {
    label: String,
    dim: bool,

    tint: TreeTint,

    /// A short status mark leading the label, in its own color (the
    /// drawer's session activity dots).
    badge: Option<(String, gfx::Color)>,

    trail: Vec<(String, gfx::Color)>,

    /// A right-aligned ghost chip on the row (the changes view's
    /// per-repository REFRESH); a press mints `Action`.
    action: Option<String>,

    /// The names of a compact path row ("src/main/java"). Each part
    /// answers its own secondary press. Empty for a row of one name.
    parts: Vec<String>,
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub enum TreeLabelCommand {
    /// The row's right-aligned action chip was pressed.
    Action,

    /// A secondary press on the row body (right button, or
    /// control-click on platforms that fold it into Left).
    Context,

    /// A secondary press on one part of a compact path row.
    ContextPart(u16),
}

impl std::fmt::Display for TreeLabelCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeLabelCommand::Action => out.write_str("row action"),
            TreeLabelCommand::Context => out.write_str("row context"),
            TreeLabelCommand::ContextPart(_) => out.write_str("row part context"),
        }
    }
}

/// The one definition of "secondary press" — shells that cannot send
/// `MouseButton::Right` still deliver control as a modifier.
pub fn secondary_press(button: imba::event::MouseButton, mods: &imba::event::Modifiers) -> bool {
    matches!(button, imba::event::MouseButton::Right)
        || (matches!(button, imba::event::MouseButton::Left) && mods.control)
}

impl TreeLabel {
    /// `pick` is presentation-free now: activation is the LIST's
    /// signal (docs/ui/list-keyboard.md §2), and what a pick means is
    /// the surface's per-key decision.
    pub fn new(label: String, _pick: bool, dim: bool) -> Self {
        Self {
            label,
            dim,
            tint: TreeTint::Label,
            badge: None,
            trail: Vec::new(),
            action: None,
            parts: Vec::new(),
        }
    }

    /// A compact path row: the label shows the parts with a "/"
    /// between them.
    pub fn with_parts(mut self, parts: Vec<String>) -> Self {
        self.parts = parts;
        self
    }

    pub fn with_badge(mut self, badge: Option<(String, gfx::Color)>) -> Self {
        self.badge = badge;
        self
    }

    pub fn tinted(mut self, tint: TreeTint) -> Self {
        self.tint = tint;
        self
    }

    pub fn with_trail(mut self, trail: Vec<(String, gfx::Color)>) -> Self {
        self.trail = trail;
        self
    }

    pub(crate) fn with_action(mut self, action: Option<String>) -> Self {
        self.action = action;
        self
    }

    pub fn text(&self) -> &str {
        &self.label
    }

    pub fn badge(&self) -> Option<&str> {
        self.badge.as_ref().map(|(glyph, _)| glyph.as_str())
    }
}

impl View for TreeLabel {
    type Command = TreeLabelCommand;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        _command: Self::Command,
        _fx: &mut Effects<'_, Self::Command>,
    ) {
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        let mut style = crate::ui::RowStyle::drawer(store, ui);
        style.air = crate::ui::space::S;
        let tree = editor::env::Themes::of(store).part(crate::chrome::TreeChrome::KEY);
        // State is TYPOGRAPHIC (docs/Design.md): a directory is its
        // name in the strong row rank with a dim "/" glued on; a
        // file is the plain row rank; a note is dim.
        let label_style = match (self.dim, self.tint) {
            (true, _) => style.trail.clone(),
            (false, TreeTint::Directory) => {
                crate::ui::row_strong(store, ui).colored(tree.directory.0)
            }
            (false, TreeTint::File) => style.label.clone().colored(tree.file.0),
            (false, TreeTint::Label) => style.label.clone(),
        };
        let mut row = crate::ui::ListRow::new(arena, style.clone());
        if let Some((glyph, color)) = &self.badge {
            row = row.badge_styled(&label_style.clone().colored(*color), glyph.clone());
        }
        row = row.label_styled(&label_style, self.label.clone());
        if !self.dim && self.tint == TreeTint::Directory {
            row = row.suffix_styled(&style.label.clone().colored(style.trail.color), "/");
        }
        for (text, color) in &self.trail {
            row = row.trail_styled(&style.trail.clone().colored(*color), text.clone());
        }
        let action = self.action.clone();
        let slash = style.label.clone().colored(style.trail.color);
        let parts = PathParts {
            names: &self.parts,
            name: label_style,
            slash,
            style: style.clone(),
        };
        if !parts.names.is_empty() {
            return imba::layout::LayoutBox::new(arena, parts);
        }
        // The row body consumes nothing: an unclaimed click is the
        // LIST's to answer — `Select` then `Activate(Click)`
        // (docs/ui/list-keyboard.md §2).
        let row = row.on_event(
            move |_arena: &Arena, event: &Event<'_>, _size| match event {
                Event::MouseDown { button, mods, .. } if secondary_press(*button, mods) => {
                    EventResult::command(TreeLabelCommand::Context)
                }
                Event::MouseDown { .. } => EventResult::handled(),
                _ => EventResult::Ignored,
            },
        );
        // Chip-less rows stay the BARE row — a ZBox's containment
        // would cull the indent-gutter presses the row answers.
        let Some(action) = action else {
            return imba::layout::LayoutBox::new(arena, row);
        };
        // The chip rides ON TOP (Z order = press priority): its
        // click never falls through to the row's Activate. It
        // dresses QUIET — dim small text, no caps-pill stroke:
        // the mock rows carry no chrome on their trailing edge
        // (docs/himark-islands-default.png).
        let quiet = style.trail.clone();
        imba::layout::LayoutBox::new(
            arena,
            imba::layout::ZBox::new(arena).child(row).child_aligned(
                imba::layout::Alignment::CenterEnd,
                imba::layout::Button::new(arena, crate::ui::text(&quiet, action), || {
                    TreeLabelCommand::Action
                })
                .radius(crate::ui::RADIUS_S)
                .pad_content(imba::layout::Insets::xy(
                    crate::ui::space::S,
                    crate::ui::space::XS,
                ))
                .pad_insets(imba::layout::Insets {
                    left: Pt(0.0),
                    top: Pt(0.0),
                    right: crate::ui::space::M,
                    bottom: Pt(0.0),
                }),
            ),
        )
    }
}

/// The label of a compact path row: the names in the row rank, a dim
/// "/" after each. A secondary press on a name tells its index; a
/// press elsewhere on the row is the row's own.
#[derive(Clone)]
struct PathParts<'a> {
    names: &'a [String],
    name: crate::ui::TextStyle,
    slash: crate::ui::TextStyle,
    style: crate::ui::RowStyle,
}

impl imba::layout::LayoutValue for PathParts<'_> {}

impl<'a> imba::layout::Layout<'a, TreeLabelCommand> for PathParts<'a> {
    type Thunk = imba::ThunkBox<'a, TreeLabelCommand>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, TreeLabelCommand> {
        let last = self.names.len().saturating_sub(1);
        let row = self.names.iter().enumerate().fold(
            imba::layout::Row::new(arena),
            |row, (index, name)| {
                let part = index as u16;
                row.child_by_baseline(
                    crate::ui::text(&self.name, name.clone())
                        .on_event(
                            move |_arena: &Arena, event: &Event<'_>, _size| match event {
                                Event::MouseDown { button, mods, .. }
                                    if secondary_press(*button, mods) =>
                                {
                                    EventResult::command(TreeLabelCommand::ContextPart(part))
                                }
                                _ => EventResult::Ignored,
                            },
                        )
                        .pad_insets(imba::layout::Insets {
                            left: match index {
                                0 => self.style.inset,
                                _ => Pt::ZERO,
                            },
                            ..Default::default()
                        }),
                )
                .child_by_baseline(crate::ui::text(&self.slash, "/").pad_insets(
                    imba::layout::Insets {
                        right: match index == last {
                            true => self.style.trail_inset,
                            false => Pt::ZERO,
                        },
                        ..Default::default()
                    },
                ))
            },
        );
        // The height recipe of `ListRow`: the text block of the label
        // plus the air of the style on both sides.
        let metrics = self.style.label.font.metrics().1;
        let height = (-metrics.ascent + metrics.descent).ceil() + 2.0 * self.style.air;
        row.weighted(1.0, imba::layout::Fill::new().height(Pt(0.0)))
            .align(imba::layout::Alignment::CenterStart)
            .height(height)
            .on_event(
                move |_arena: &Arena, event: &Event<'_>, _size| match event {
                    Event::MouseDown { button, mods, .. } if secondary_press(*button, mods) => {
                        EventResult::command(TreeLabelCommand::Context)
                    }
                    Event::MouseDown { .. } => EventResult::handled(),
                    _ => EventResult::Ignored,
                },
            )
            .layout(arena, constraints)
    }
}

#[derive(Clone)]
pub struct TreeItemView<V: Clone> {
    inner: V,
    depth: u16,
    expanded: Option<bool>,
    toggle_on_body: bool,

    /// The inner carries an action chip: presses in the toggle zone
    /// route to the inner FIRST, and a minted command (the chip's)
    /// wins over the body toggle.
    action_first: bool,
}

#[derive(Clone)]
pub enum TreeItemCommand<C> {
    Toggle,
    Inner(C),
}

impl<C: std::fmt::Display> std::fmt::Display for TreeItemCommand<C> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TreeItemCommand::Toggle => out.write_str("toggle"),
            TreeItemCommand::Inner(command) => command.fmt(out),
        }
    }
}

impl<V: Clone> TreeItemView<V> {
    pub fn leaf(inner: V, depth: u16) -> Self {
        Self {
            inner,
            depth,
            expanded: None,
            toggle_on_body: false,
            action_first: false,
        }
    }

    pub fn branch(inner: V, depth: u16, expanded: bool) -> Self {
        Self {
            inner,
            depth,
            expanded: Some(expanded),
            toggle_on_body: false,
            action_first: false,
        }
    }

    pub fn toggling_on_body(mut self) -> Self {
        self.toggle_on_body = true;
        self
    }

    pub(crate) fn with_action_priority(mut self) -> Self {
        self.action_first = true;
        self
    }

    pub fn inner(&self) -> &V {
        &self.inner
    }

    /// A branch's state — `Some(true)` while it stands expanded;
    /// `None` for a leaf.
    pub fn expanded(&self) -> Option<bool> {
        self.expanded
    }

    pub fn depth(&self) -> u16 {
        self.depth
    }
}

impl<V> View for TreeItemView<V>
where
    V: View + Clone,
    V::Command: Send + 'static,
{
    type Command = TreeItemCommand<V::Command>;

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {
            TreeItemCommand::Toggle => {}
            TreeItemCommand::Inner(command) => fx.scope(TreeItemCommand::Inner, |fx| {
                self.inner.perform(store, ui, command, fx)
            }),
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        TreeItemChrome {
            view: self,
            store,
            ui,
        }
    }
}

/// The tree item's indent-and-disclosure frame, REIFIED (docs/ui/UI.md
/// stage 2, the `WindowFrame` shape): a layout STRUCT because the
/// indent offset, the toggle zone and the inner's width are all cut
/// from the incoming constraints. The compositor WIDGET underneath
/// stays bespoke — its toggle zone is PRIORITY-ordered over the inner
/// content (`toggle_on_body` claims presses the inner would otherwise
/// answer first) and it forwards drags/scrolls to the inner with no
/// containment test, neither of which the fallback-ordered
/// `.on_event` primitives can express.
struct TreeItemChrome<'a, V: Clone> {
    view: &'a TreeItemView<V>,
    store: &'a Store,
    ui: &'a UiCtx,
}

impl<V: Clone> imba::layout::LayoutValue for TreeItemChrome<'_, V> {}

impl<'a, V> imba::layout::Layout<'a, TreeItemCommand<V::Command>> for TreeItemChrome<'a, V>
where
    V: View + Clone,
    V::Command: Send + 'static,
{
    type Thunk = imba::ThunkBox<'a, TreeItemCommand<V::Command>>;

    fn measure(
        &'a self,
        arena: &'a Arena,
        constraints: Constraints,
    ) -> imba::ThunkBox<'a, TreeItemCommand<V::Command>> {
        let TreeItemChrome { view, store, ui } = self;
        let tree = editor::env::Themes::of(store).part(crate::chrome::TreeChrome::KEY);
        let colors = editor::env::Themes::of(store).part(crate::chrome::PeekerChrome::KEY);
        let inset = f32::from(view.depth) * tree.indent;
        let offset = inset + tree.text_x;
        let inner = imba::layout::Layout::layout(
            view.inner.display(arena, store, ui),
            arena,
            Constraints {
                min: Size::default(),
                max: Size::new(
                    (constraints.max.width - offset).max(Pt(0.5)),
                    constraints.max.height,
                ),
            },
        );
        // Without a width limit the row is as wide as its content:
        // the intrinsic width that a panning list measures.
        let width = match constraints.open_width() {
            true => (offset + inner.size().width).max(constraints.min.width),
            false => constraints.max.width.max(Pt(0.5)),
        };
        let height = inner.size().height;
        imba::ThunkBox::new(
            arena,
            TreeItemWidget {
                inner,
                offset,
                triangle_x: inset + tree.text_x * 0.28,
                triangle_half: (tree.font_size * 0.28).max(Pt(2.0)),
                expanded: view.expanded,

                zone: match (view.expanded.is_some(), view.toggle_on_body) {
                    (true, true) => width,
                    (true, false) => offset,
                    (false, _) => Pt::ZERO,
                },
                action_first: view.action_first,
                color: colors.dim_text.0,
                size: Size::new(width, height),
                _command: std::marker::PhantomData,
            },
        )
    }
}

struct TreeItemWidget<Inner, C> {
    inner: Inner,
    offset: Pt,
    triangle_x: Pt,
    triangle_half: Pt,
    expanded: Option<bool>,
    zone: Pt,
    action_first: bool,
    color: gfx::Color,
    size: Size,
    _command: std::marker::PhantomData<C>,
}

impl<'a, Inner, C: 'a> Thunk<'a, TreeItemCommand<C>> for TreeItemWidget<Inner, C>
where
    Inner: Thunk<'a, C> + 'a,
{
    fn size(&self) -> Size {
        self.size
    }

    fn realize(
        self,
        arena: &'a imba::arena::Arena,
        viewport: gfx::Rect,
    ) -> imba::WidgetBox<'a, TreeItemCommand<C>> {
        let TreeItemWidget {
            inner,
            offset,
            triangle_x,
            triangle_half,
            expanded,
            zone,
            action_first,
            color,
            size,
            ..
        } = self;
        imba::WidgetBox::new(
            arena,
            TreeItemWidget {
                inner: inner.realize(arena, viewport),
                offset,
                triangle_x,
                triangle_half,
                expanded,
                zone,
                action_first,
                color,
                size,
                _command: std::marker::PhantomData,
            },
        )
    }
}

impl<'a, Inner, C: 'a> Widget<'a, TreeItemCommand<C>> for TreeItemWidget<Inner, C>
where
    Inner: Widget<'a, C>,
{
    fn size(&self) -> Size {
        self.size
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, TreeItemCommand<C>>> {
        imba::overlay::map_overlays(self.inner.overlays(), &TreeItemCommand::Inner)
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<TreeItemCommand<C>> {
        let rect = gfx::Rect::from_xywh(
            self.offset,
            Pt(0.0),
            (self.size.width - self.offset).max(Pt(0.0)),
            self.size.height,
        );
        let child_viewport =
            imba::container::viewport_for_child(viewport, rect).unwrap_or_default();
        match event {
            // No disclosure glyph: expansion reads from the rows that
            // hang under a name (docs/Design.md, "state is
            // typographic"); the toggle zone stays where it was.
            Event::Paint {
                canvas,
                grid,
                focused,
            } => {
                canvas.save();
                canvas.translate(grid.x(self.offset), grid.y(Pt::ZERO));
                let result = self
                    .inner
                    .handle_event(
                        arena,
                        &Event::Paint {
                            canvas: *canvas,
                            grid: grid.translated(self.offset, Pt::ZERO),
                            focused: *focused,
                        },
                        child_viewport,
                    )
                    .map(TreeItemCommand::Inner);
                canvas.restore();
                result
            }
            // The secondary press is the INNER's before any toggle
            // claim — a context ask must not fold the row. A press in
            // the indent counts as a press on the start of the inner.
            // A press that the inner does not take stops here, so the
            // list does not read it as a pick of the row.
            Event::MouseDown {
                button,
                mods,
                point,
                ..
            } if secondary_press(*button, mods) => {
                let local = event.translated(-self.offset.min(point.x), Pt(0.0));
                match self.inner.handle_event(arena, &local, child_viewport) {
                    EventResult::Ignored => EventResult::handled(),
                    taken => taken
                        .map(TreeItemCommand::Inner)
                        .reveal_translated(self.offset, Pt(0.0)),
                }
            }
            Event::MouseDown { point, .. } if self.expanded.is_some() && point.x < self.zone => {
                // The toggle claim, with ONE exception: on rows whose
                // inner carries an ACTION CHIP, a press the inner
                // answers with a COMMAND wins over the body toggle —
                // a `Handled` body press still toggles.
                if self.action_first {
                    let local = event.translated(-self.offset, Pt(0.0));
                    if let imba::event::EventResult::Handled(mut handled) =
                        self.inner.handle_event(arena, &local, child_viewport)
                    {
                        if !handled.commands.is_empty() {
                            return EventResult::command(TreeItemCommand::Inner(
                                handled.commands.remove(0),
                            ))
                            .reveal_translated(self.offset, Pt(0.0));
                        }
                    }
                }
                EventResult::command(TreeItemCommand::Toggle)
            }
            Event::MouseDown { .. }
            | Event::MouseDrag { .. }
            | Event::MouseUp { .. }
            | Event::Scroll { .. } => {
                let local = event.translated(-self.offset, Pt(0.0));
                self.inner
                    .handle_event(arena, &local, child_viewport)
                    .map(TreeItemCommand::Inner)
                    .reveal_translated(self.offset, Pt(0.0))
            }
            _ => self
                .inner
                .handle_event(arena, event, child_viewport)
                .map(TreeItemCommand::Inner)
                .reveal_translated(self.offset, Pt(0.0)),
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, TreeItemCommand<C>>
    where
        'a: 'w,
    {
        let offset = self.offset;
        self.inner
            .layout_data(target)
            .translated(offset, Pt(0.0))
            .map(TreeItemCommand::Inner)
    }
}

pub type TreeListCommand<C = TreeItemCommand<TreeLabelCommand>> = imba::list::ListCommand<C>;

/// A row command that is, or carries, the tree item's own: rows a
/// surface wraps (a tooltip, an overlay) peel their layer so the
/// press decoders below read through them.
pub trait TreeRowCommand {
    fn tree_item(&self) -> Option<&TreeItemCommand<TreeLabelCommand>>;
}

impl TreeRowCommand for TreeItemCommand<TreeLabelCommand> {
    fn tree_item(&self) -> Option<&TreeItemCommand<TreeLabelCommand>> {
        Some(self)
    }
}

impl<C: TreeRowCommand, D, O> TreeRowCommand for imba::with_overlay::WithOverlayCommand<C, D, O> {
    fn tree_item(&self) -> Option<&TreeItemCommand<TreeLabelCommand>> {
        match self {
            imba::with_overlay::WithOverlayCommand::Host(command) => command.tree_item(),
            _ => None,
        }
    }
}

impl<C: TreeRowCommand> TreeRowCommand for imba::tooltip::TooltipCommand<C> {
    fn tree_item(&self) -> Option<&TreeItemCommand<TreeLabelCommand>> {
        match self {
            imba::tooltip::TooltipCommand::Host(command) => command.tree_item(),
            _ => None,
        }
    }
}

/// The row a press landed on and what it pressed — straight from the
/// list, or through the focus shift a press rides.
fn row_press<C: TreeRowCommand>(
    command: &TreeListCommand<C>,
) -> Option<(usize, &TreeItemCommand<TreeLabelCommand>)> {
    use imba::list::ListCommand;
    let (index, command) = match command {
        ListCommand::Child(index, command) => (*index, command),
        ListCommand::Focus(index, Some(then)) => match then.as_ref() {
            ListCommand::Child(_, command) => (*index, command),
            _ => return None,
        },
        _ => return None,
    };
    Some((index, command.tree_item()?))
}

/// A press on a row's chevron (or a toggling body): the fold
/// protocol's click half. Body picks are NOT here — those arrive as
/// `ListCommand::Select`/`Activate` from the list itself
/// (docs/ui/list-keyboard.md §2).
pub fn tree_toggle<C: TreeRowCommand>(command: &TreeListCommand<C>) -> Option<usize> {
    match row_press(command)? {
        (index, TreeItemCommand::Toggle) => Some(index),
        _ => None,
    }
}

/// A press on a row's right-aligned action chip.
pub fn tree_action<C: TreeRowCommand>(command: &TreeListCommand<C>) -> Option<usize> {
    match row_press(command)? {
        (index, TreeItemCommand::Inner(TreeLabelCommand::Action)) => Some(index),
        _ => None,
    }
}

/// A secondary press on a row body.
pub fn tree_context<C: TreeRowCommand>(command: &TreeListCommand<C>) -> Option<usize> {
    tree_context_part(command).map(|(index, _)| index)
}

/// A secondary press on a row: the row, and the part of a compact
/// path row that took the press. A press off the parts gives no part.
pub fn tree_context_part<C: TreeRowCommand>(
    command: &TreeListCommand<C>,
) -> Option<(usize, Option<usize>)> {
    match row_press(command)? {
        (index, TreeItemCommand::Inner(TreeLabelCommand::Context)) => Some((index, None)),
        (index, TreeItemCommand::Inner(TreeLabelCommand::ContextPart(part))) => {
            Some((index, Some(usize::from(*part))))
        }
        _ => None,
    }
}
