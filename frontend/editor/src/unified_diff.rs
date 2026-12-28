// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::{Pt, Size};
use imba::constraints::Constraints;
use imba::store::Store;
use imba::thunk_ext::ThunkExt;
use imba::{ui::UiCtx, View as _};

use crate::document::EditorBuild;
use crate::editor::EditorId;
use crate::editor_view::{EditorCommand, EditorView};
use crate::markup::Inlay;
use crate::split_diff::{fold, SplitDiffCommand, SplitDiffView};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiffLayout {
    Split,
    Inline,
}

impl DiffLayout {
    pub fn other(self) -> DiffLayout {
        match self {
            DiffLayout::Split => DiffLayout::Inline,
            DiffLayout::Inline => DiffLayout::Split,
        }
    }
}

#[derive(Clone)]
pub enum UnifiedDiffCommand {
    Split(SplitDiffCommand),

    Inline(EditorCommand),
    SetLayout(DiffLayout),

    /// Code navigation landing INSIDE the diff, on whichever face is
    /// worn: the inline editor, or the split's right half. A fold
    /// strip hiding the byte lifts first; the face takes the caret
    /// and reveals it.
    GoTo {
        byte: u32,
    },

    /// The background_layout finished the inline face's before-cards
    /// (`BuildBeforeCardsEffect`): push them if the dressing and the
    /// host text still stand where the launch saw them — a moved pair
    /// drops the set, and the next dressing's refresh re-expands.
    BeforeCards {
        cards: Vec<(Range<u32>, Inlay)>,
        seq: u64,
        right_revision: u64,
    },
}

impl std::fmt::Display for UnifiedDiffCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnifiedDiffCommand::Split(command) => command.fmt(out),
            UnifiedDiffCommand::Inline(command) => command.fmt(out),
            UnifiedDiffCommand::SetLayout(_) => out.write_str("set layout"),
            UnifiedDiffCommand::GoTo { .. } => out.write_str("go to"),
            UnifiedDiffCommand::BeforeCards { .. } => out.write_str("before cards"),
        }
    }
}

pub(crate) type UnifiedDiffEffects<'a> = imba::effect::Effects<'a, UnifiedDiffCommand>;

#[derive(Clone)]
pub struct UnifiedDiffView {
    pub split: SplitDiffView,
    pub layout: DiffLayout,
    pub inline_editor: Option<EditorId>,
}

impl UnifiedDiffView {
    /// FULLY DRESSED — presentable: an honest generation adopted,
    /// marks landed, the inline face (when worn) rebuilt from them. A
    /// freshly-mounted pair answers false until the whole dressing
    /// chain has run; hosts that stage a placeholder (the canvas row)
    /// hold it up until this flips, so loader → diff is ONE swap.
    pub fn dressed(&self) -> bool {
        self.split.state.dressed()
    }

    /// Dressed now, or ever before. The canvas row's placeholder
    /// stands only until the FIRST dressing — a later edit undresses
    /// the face for a beat, and the once-shown diff must keep
    /// showing through it (stub -> diff happens once).
    pub fn ever_dressed(&self) -> bool {
        self.split.state.ever_dressed()
    }

    pub fn new(split: SplitDiffView) -> Self {
        let layout = split.state.unified_layout();
        let inline_editor = split.state.inline_editor();
        Self {
            split,
            layout,
            inline_editor,
        }
    }

    fn inline_face(&self, store: &Store) -> Option<EditorView> {
        let editor = self.inline_editor?;
        Some(EditorView {
            document: self.split.right.document.clone(),
            editor,
            reports_geometry: true,
            location: self.split.right.location.clone(),

            gutter_width: crate::env::Themes::of(store)
                .part(crate::theme::EditorGutterChrome::KEY)
                .width,
            base: Some((self.split.left.document.clone(), self.split.state.diff_id())),
        })
    }

    fn set_layout(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        next: DiffLayout,
        fx: &mut UnifiedDiffEffects<'_>,
    ) {
        if next == self.layout {
            return;
        }
        if next == DiffLayout::Inline && self.inline_editor.is_none() {
            // Building the face off the SEED is O(file) thrown-away
            // work: the whole-replace operation expands ONE before-card
            // holding the entire base document, behind the host's
            // skeleton where nobody sees it, and the first honest
            // landing rebuilds the editor wholesale anyway. Defer the
            // build to that landing (`refresh_inline_if_stale`).
            if !self.split.state.wears_the_seed() {
                let editor = self.build_inline_editor(store, ui, fx);
                self.inline_editor = Some(editor);
                self.split.state.note_inline_built();
            }
        }
        self.layout = next;
        self.split
            .state
            .set_unified(self.layout, self.inline_editor);
    }

    /// A bounded build of the inline face off the CURRENT dressing: it
    /// shows the hunk washes and the fold strips (`right_marks`), and
    /// its before-cards are expanded from the pane's live diff
    /// operation. Never diffs (docs/no-diff-on-ui-thread).
    fn build_inline_editor(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut UnifiedDiffEffects<'_>,
    ) -> EditorId {
        let theme = crate::env::Themes::of(store);
        let width = self
            .split
            .right
            .document
            .layout_width(self.split.right.editor)
            .max(Pt(100.0));
        let shown = [
            self.split.state.hunk_markup(),
            self.split.state.right_marks(),
        ];
        let base = self.split.left.document.clone();
        let right = &mut self.split.right.document;
        let editor = fx.scope(UnifiedDiffCommand::Inline, |fx| {
            right.add_editor(
                width,
                None,
                EditorBuild::Bounded,
                &shown,
                store,
                ui,
                &theme,
                fx,
            )
        });
        // The cards build in the BACKGROUND_LAYOUT off snapshots — the set for
        // a monster diff cost half a second constructed here on the
        // frame. The landing (`BeforeCards`) pushes them whole, one
        // coalesced repair, guarded by the dressing's seq and the
        // host's revision.
        let effect = crate::before_inlay::BuildBeforeCardsEffect {
            right_text: right.text().clone(),
            base,
            operation: self.split.state.diff().clone(),
            width,
            seq: self.split.state.pair_seq(),
            right_revision: right.revision(),
        };
        self.split.state.reset_cards_landed();
        fx.relaunch(self.split.state.cards_token_mut(), effect);
        editor
    }

    /// Launch the before-cards build off the CURRENT pair — the
    /// re-ask road for a landing that arrived stale.
    fn relaunch_cards(&mut self, fx: &mut UnifiedDiffEffects<'_>) {
        let width = self
            .split
            .right
            .document
            .layout_width(self.split.right.editor)
            .max(Pt(100.0));
        let effect = crate::before_inlay::BuildBeforeCardsEffect {
            right_text: self.split.right.document.text().clone(),
            base: self.split.left.document.clone(),
            operation: self.split.state.diff().clone(),
            width,
            seq: self.split.state.pair_seq(),
            right_revision: self.split.right.document.revision(),
        };
        fx.relaunch(self.split.state.cards_token_mut(), effect);
    }

    /// The normalize lane landed a fresh generation and the inline face
    /// wears an older dressing. TWO very different cases:
    ///
    /// The face still wears the whole-replace SEED (built at mount,
    /// before the first honest diff): rebuild it wholesale — its one
    /// giant before-card and foldless height are the seed's shape, and
    /// a face frames old holds nobody's caret. This is the ONLY
    /// rebuild.
    ///
    /// An honest generation replaced an honest one (a keystroke's own
    /// landing included): heal IN PLACE, like the split face — folds
    /// and washes already arrived through the shared marks markup the
    /// inline editor shows, and the before-cards re-expand as inlay
    /// surgery. The editor survives, and with it the caret: tearing it
    /// down here is what snapped typing back to offset zero.
    fn refresh_inline_if_stale(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut UnifiedDiffEffects<'_>,
    ) {
        // An inline face DEFERRED past the seed builds now, off the
        // first honest dressing — one build instead of a thrown-away
        // seed face plus a wholesale rebuild.
        if self.layout == DiffLayout::Inline
            && self.inline_editor.is_none()
            && !self.split.state.wears_the_seed()
        {
            let started = std::env::var_os("HIMARK_TRACE_DIFF")
                .is_some()
                .then(std::time::Instant::now);
            let editor = self.build_inline_editor(store, ui, fx);
            if let Some(started) = started {
                eprintln!("[resync] deferred inline build: {:?}", started.elapsed());
            }
            self.inline_editor = Some(editor);
            self.split.state.note_inline_built();
            self.split
                .state
                .set_unified(self.layout, self.inline_editor);
            return;
        }
        if !self.split.state.inline_stale() {
            return;
        }
        if self.split.state.inline_wears_the_seed() {
            let Some(stale) = self.inline_editor.take() else {
                return;
            };
            self.split.right.document.remove_editor(stale);
            let editor = self.build_inline_editor(store, ui, fx);
            self.inline_editor = Some(editor);
        } else {
            let Some(editor) = self.inline_editor else {
                return;
            };
            let theme = crate::env::Themes::of(store);
            let diff = self.split.state.diff_id();
            let base = self.split.left.document.clone();
            let right = &mut self.split.right.document;
            fx.scope(UnifiedDiffCommand::Inline, |fx| {
                right.refresh_before_inlays(editor, &base, diff, store, ui, &theme, fx)
            });
        }
        self.split.state.note_inline_built();
        self.split
            .state
            .set_unified(self.layout, self.inline_editor);
    }

    fn toggle_surface(&self) -> Vec<imba::PresentableCommand<UnifiedDiffCommand>> {
        vec![imba::PresentableCommand::new(
            "diff.toggle-layout",
            match self.layout {
                DiffLayout::Split => "Diff: Switch to Inline View",
                DiffLayout::Inline => "Diff: Switch to Split View",
            },
            UnifiedDiffCommand::SetLayout(self.layout.other()),
        )]
    }
}

impl imba::View for UnifiedDiffView {
    type Command = UnifiedDiffCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, UnifiedDiffCommand> {
        use imba::event::EventResult;
        use imba::focus::FocusData;
        let inner = match self.layout {
            DiffLayout::Split => self
                .split
                .focus_data(store, ui)
                .map(UnifiedDiffCommand::Split),
            DiffLayout::Inline => {
                // The face view is MINTED per ask (documents are
                // persistent, the clone is cheap); handlers re-mint
                // per call because the semantic data may not outlive
                // a temporary.
                let (commands, location, seat, bindings) = match self.inline_face(store) {
                    Some(view) => {
                        let mut data = view.focus_data(store, ui);
                        (
                            std::mem::take(&mut data.commands)
                                .into_iter()
                                .map(|presentable| presentable.map(UnifiedDiffCommand::Inline))
                                .collect(),
                            data.location.take(),
                            data.seat.take(),
                            std::mem::take(&mut data.bindings),
                        )
                    }
                    None => (Vec::new(), None, None, Default::default()),
                };
                let with_face = move |f: &mut dyn FnMut(
                    imba::focus::FocusData<'_, EditorCommand>,
                )
                    -> EventResult<EditorCommand>| {
                    match self.inline_face(store) {
                        Some(view) => f(view.focus_data(store, ui)).map(UnifiedDiffCommand::Inline),
                        None => EventResult::Ignored,
                    }
                };
                FocusData {
                    commands,
                    on_key: Some(Box::new(move |k, mods| {
                        with_face(&mut |mut data| data.key(k, mods))
                    })),
                    on_text: Some(Box::new(move |text| {
                        with_face(&mut |mut data| data.text(text))
                    })),
                    clipboard: Some(Box::new(move |visit| {
                        with_face(&mut |mut data| match data.clipboard.as_mut() {
                            Some(seat) => seat(visit),
                            None => EventResult::Ignored,
                        })
                    })),
                    location,
                    seat,
                    bindings,
                }
            }
        };
        inner.merge_under(FocusData::of_commands(self.toggle_surface()))
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: UnifiedDiffCommand,
        fx: &mut UnifiedDiffEffects<'_>,
    ) {
        match command {
            UnifiedDiffCommand::SetLayout(next) => self.set_layout(store, ui, next, fx),
            UnifiedDiffCommand::BeforeCards {
                cards,
                seq,
                right_revision,
            } => {
                let standing = seq == self.split.state.pair_seq()
                    && right_revision == self.split.right.document.revision();
                // A STALE landing is not the end of the road: a pair
                // repair bumped the seq after this build launched, and
                // nobody else will ask again — relaunch off the
                // settled pair, or the face never grows its cards
                // (the Oct 30 bare-diff CI red).
                if !standing && self.inline_editor.is_some() {
                    self.relaunch_cards(fx);
                    return;
                }
                let Some(editor) = self.inline_editor.filter(|_| standing) else {
                    return;
                };
                let Some(markup_id) = self.split.right.document.before_markup_of(editor) else {
                    return;
                };
                self.split.state.note_cards_landed();
                let theme = crate::env::Themes::of(store);
                let right = &mut self.split.right.document;
                fx.scope(UnifiedDiffCommand::Inline, |fx| {
                    right.push_inlays(markup_id, cards, store, ui, &theme, fx)
                });
            }
            UnifiedDiffCommand::Split(command) => {
                fx.scope(UnifiedDiffCommand::Split, |fx| {
                    self.split.perform(store, ui, command, fx)
                });
            }
            UnifiedDiffCommand::GoTo { byte } => match self.layout {
                DiffLayout::Split => {
                    fx.scope(UnifiedDiffCommand::Split, |fx| {
                        self.split
                            .perform(store, ui, SplitDiffCommand::GoTo { byte }, fx)
                    });
                }
                DiffLayout::Inline => {
                    let byte = byte.min(self.split.right_len());
                    if let Some(key) = self.split.fold_strip_at(byte) {
                        fx.scope(UnifiedDiffCommand::Split, |fx| {
                            self.split
                                .adjust_fold(key, fold::FoldCommand::Remove, store, ui, fx)
                        });
                    }
                    let Some(mut view) = self.inline_face(store) else {
                        return;
                    };
                    let theme = crate::env::Themes::of(store);
                    fx.scope(UnifiedDiffCommand::Inline, |fx| {
                        view.set_caret(byte);
                        view.focus_text();
                        view.document
                            .reveal_at_instant(view.editor, byte, store, ui, &theme, fx);
                    });
                    self.split.right.document = view.document;
                    fx.scope(UnifiedDiffCommand::Split, |fx| {
                        self.split.settle_after(None, None);
                        self.split.pair_lane(fx);
                    });
                }
            },
            UnifiedDiffCommand::Inline(command) => {
                let fold = match &command {
                    EditorCommand::Inlay { key, command } => command
                        .downcast_ref::<fold::FoldCommand>()
                        .map(|fold_command| (*key, *fold_command)),
                    _ => None,
                };
                match fold {
                    Some((key, fold_command)) => {
                        fx.scope(UnifiedDiffCommand::Split, |fx| {
                            self.split.adjust_fold(key, fold_command, store, ui, fx)
                        });
                    }
                    None => {
                        let Some(mut view) = self.inline_face(store) else {
                            return;
                        };
                        fx.scope(UnifiedDiffCommand::Inline, |fx| {
                            view.perform(store, ui, command, fx)
                        });

                        self.split.right.document = view.document;

                        fx.scope(UnifiedDiffCommand::Split, |fx| {
                            self.split.settle_after(None, None);
                            self.split.pair_lane(fx);
                        });
                    }
                }
            }
        }
        // A command may have adopted a freshly-normalized generation
        // (the pane's settle runs inside these handlers); the inline
        // face rebuilds off the new dressing if so.
        self.refresh_inline_if_stale(store, ui, fx);
    }

    fn destroy(&mut self, store: &mut Store, fx: &mut imba::effect::Effects<'_, Self::Command>) {
        fx.scope(UnifiedDiffCommand::Split, |fx| {
            self.split.destroy(store, fx)
        });
    }

    fn display<'a>(
        &'a self,
        _arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        UnifiedDiffViewLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`UnifiedDiffView`] displays: its layout at the offered constraints.
struct UnifiedDiffViewLayout<'a> {
    this: &'a UnifiedDiffView,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for UnifiedDiffViewLayout<'a> {}

impl<'a> UnifiedDiffViewLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <UnifiedDiffView as imba::View>::Command> + 'a {
        let UnifiedDiffViewLayout { this, store, ui } = *self;
        let face: imba::ThunkBox<'a, UnifiedDiffCommand> = match this.inline_face(store) {
            Some(view) if this.layout == DiffLayout::Inline => {
                // A real THUNK: the projected inlays and the
                // face's own realization both happen at
                // realize time, BOUNDED by the viewport the
                // route delivers — never a full-extent build
                // at display (the DiffCanvas.trace lesson).
                // The pane hosts the projections itself.
                imba::ThunkBox::new(
                    arena,
                    InlineThunk {
                        ui,
                        store,
                        arena,
                        view,
                        constraints,
                    }
                    .map(UnifiedDiffCommand::Inline)
                    .overlay_host(crate::markup::INLAY_HOST),
                )
            }

            // The inline face is deferred past the seed. Showing
            // the split halves meanwhile had them REPORT their
            // half widths, fighting the inline rewrap for the
            // pair's one width — on an empty base (a wholly
            // added file) the two never agreed, the marks job
            // never launched, and the row stood under its
            // skeleton for good. A silent band of the asked
            // size holds the place; the host's skeleton covers
            // it.
            None if this.layout == DiffLayout::Inline => imba::ThunkBox::new(
                arena,
                imba::leaf::leaf::<UnifiedDiffCommand>(
                    constraints.max.width,
                    constraints.min.height.max(Pt(0.5)),
                ),
            ),

            _ => imba::ThunkBox::new(
                arena,
                imba::layout::Layout::layout(
                    this.split.display(arena, store, ui),
                    arena,
                    constraints,
                )
                .map(UnifiedDiffCommand::Split),
            ),
        };
        face
    }
}

impl<'a> imba::layout::Layout<'a, <UnifiedDiffView as imba::View>::Command>
    for UnifiedDiffViewLayout<'a>
{
    type Thunk = imba::ThunkBox<'a, <UnifiedDiffView as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <UnifiedDiffView as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

struct InlineThunk<'a> {
    ui: &'a UiCtx,
    store: &'a Store,
    arena: &'a imba::arena::Arena,
    view: EditorView,
    constraints: Constraints,
}

impl<'a> imba::Thunk<'a, EditorCommand> for InlineThunk<'a> {
    fn size(&self) -> Size {
        Size::new(
            (self.view.gutter_width + self.view.layout_width()).max(self.constraints.min.width),
            self.view.content_height().max(self.constraints.min.height),
        )
    }

    fn realize(
        self,
        arena: &'a imba::arena::Arena,
        viewport: gfx::Rect,
    ) -> imba::WidgetBox<'a, EditorCommand> {
        let InlineThunk {
            ui,
            store,
            arena: frame,
            view,
            constraints,
        } = self;
        let view: &'a EditorView = frame.alloc(view);
        // ONE build per frame: the editor's own realize derives the
        // shared viewport and mints the projected inlays from it —
        // this pane only FILTERS the emissions to the projections
        // (the strips and before-cards riding INLAY_HOST), exactly
        // what the old duplicate build re-minted by hand.
        let inner =
            imba::layout::Layout::layout(view.display(frame, store, ui), frame, constraints)
                .realize(arena, viewport);
        imba::WidgetBox::new(arena, InlinePane { inner })
    }
}

/// The realized inline face: the editor widget, closed over its
/// bounded viewport. Every ask — events, focus, keys, IME,
/// clipboard — is a read.
struct InlinePane<'a> {
    inner: imba::WidgetBox<'a, EditorCommand>,
}

impl<'a> imba::Widget<'a, EditorCommand> for InlinePane<'a> {
    fn size(&self) -> Size {
        imba::Widget::size(&self.inner)
    }

    fn handle_event(
        &self,
        arena: &imba::arena::Arena,
        event: &imba::event::Event<'_>,
        viewport: gfx::Rect,
    ) -> imba::event::EventResult<EditorCommand> {
        self.inner.handle_event(arena, event, viewport)
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, EditorCommand>> {
        // The projections (fold strips) for the pane that hosts
        // them, and the window-hosted popups (completion, hover) —
        // the face is an editor and its popups must reach the window
        // from a canvas row as from a pane. The editor's sticky and
        // stripe emissions stay dropped: the face has no host for
        // them, and a hosting pane would paint them over the pair's
        // own.
        let mut overlays = self.inner.overlays();
        overlays.retain(|overlay| {
            overlay.host == crate::markup::INLAY_HOST || overlay.host == imba::overlay::WINDOW
        });
        overlays
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, EditorCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}
