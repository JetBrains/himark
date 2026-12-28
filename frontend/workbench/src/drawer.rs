// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::Pt;
use imba::{
    anim::{Animation, AnimationClock, Easing, Motion},
    arena::Arena,
    container::container,
    event::{Event, EventResult},
    leaf::leaf,
    store::Store,
    thunk_ext::ThunkExt,
    ui::UiCtx,
    View,
};

use hikit::modal::ModalRequest;
use hikit::modal::ModalView;

use crate::columns::DrawerSide;

const SLIDE_MS: f64 = 160.0;

#[derive(Clone)]
pub enum DrawerCommand {
    Tick(AnimationClock),

    Content(imba::dyn_view::DynCommand),
}

impl std::fmt::Display for DrawerCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DrawerCommand::Content(command) => command.fmt(out),
            DrawerCommand::Tick(_) => out.write_str("drawer tick"),
        }
    }
}

pub(crate) struct Drawer {
    content: Box<dyn ModalView>,

    /// The panel's width — how far it rolls.
    width: Pt,

    /// The edge it rolls in from.
    side: DrawerSide,

    offset: Animation<Pt>,

    closing: bool,

    request: Option<ModalRequest>,
}

impl Clone for Drawer {
    fn clone(&self) -> Self {
        Self {
            content: self.content.clone(),
            width: self.width,
            side: self.side,
            offset: self.offset,
            closing: self.closing,

            request: None,
        }
    }
}

impl Drawer {
    pub fn new(content: Box<dyn ModalView>, width: Pt, side: DrawerSide) -> Self {
        let mut offset = Animation::done(
            Self::away(width, side),
            Motion::Ease {
                duration_ms: SLIDE_MS,
                easing: Easing::EaseOut,
            },
        );
        offset.set(Pt::ZERO);
        Self {
            content,
            width,
            side,
            offset,
            closing: false,
            request: None,
        }
    }

    /// Where the panel stands rolled AWAY: its width past its edge.
    fn away(width: Pt, side: DrawerSide) -> Pt {
        match side {
            DrawerSide::Left => -width,
            DrawerSide::Right => width,
        }
    }

    pub(crate) fn side(&self) -> DrawerSide {
        self.side
    }

    pub(crate) fn content(&self) -> &dyn ModalView {
        self.content.as_ref()
    }

    pub(crate) fn content_mut(&mut self) -> &mut Box<dyn ModalView> {
        &mut self.content
    }

    fn roll_away(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.offset.set(Self::away(self.width, self.side));
    }
}

impl View for Drawer {
    type Command = DrawerCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w imba::ui::UiCtx,
    ) -> imba::focus::FocusData<'w, DrawerCommand> {
        self.content
            .as_ref()
            .focus_data_dyn(store, ui)
            .map(DrawerCommand::Content)
    }

    fn destroy(&mut self, store: &mut Store, fx: &mut imba::effect::Effects<'_, Self::Command>) {
        fx.scope(DrawerCommand::Content, |fx| {
            imba::dyn_view::DynView::destroy_dyn(self.content_mut().as_mut(), store, fx)
        })
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: DrawerCommand,
        fx: &mut imba::effect::Effects<'_, DrawerCommand>,
    ) {
        match command {
            DrawerCommand::Tick(now) => {
                self.offset.advance(now);
                if self.closing && !self.offset.running() {
                    self.request = Some(ModalRequest::Close);
                }
            }
            DrawerCommand::Content(command) => fx.scope(DrawerCommand::Content, |fx| {
                self.content.as_mut().perform_dyn(store, ui, command, fx)
            }),
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        DrawerLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// What [`Drawer`] displays: its layout at the offered constraints.
struct DrawerLayout<'a> {
    this: &'a Drawer,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for DrawerLayout<'a> {}

impl<'a> DrawerLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <Drawer as imba::View>::Command> + 'a {
        let DrawerLayout { this, store, ui } = *self;
        let size = constraints.max;
        let mut surface = container(arena, size);
        let content = this
            .content
            .as_ref()
            .layout_dyn(arena, store, ui, constraints)
            .map(DrawerCommand::Content);
        surface.place(this.offset.value(), Pt(0.0), content);

        let animating = this.offset.running();
        let clock =
            leaf::<DrawerCommand>(size.width, size.height).event(move |_arena, event, _size| {
                match event {
                    Event::AnimationClock { now } if animating => {
                        EventResult::command(DrawerCommand::Tick(*now))
                    }
                    _ => EventResult::Ignored,
                }
            });
        surface.place(Pt(0.0), Pt(0.0), clock);
        surface
    }
}

impl<'a> imba::layout::Layout<'a, <Drawer as imba::View>::Command> for DrawerLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <Drawer as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <Drawer as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

impl ModalView for Drawer {
    fn clone_modal(&self) -> Box<dyn ModalView> {
        Box::new(self.clone())
    }

    fn take_request(&mut self) -> Option<ModalRequest> {
        if let Some(request) = self.request.take() {
            return Some(request);
        }
        match self.content.take_request() {
            Some(ModalRequest::Close) => {
                self.roll_away();
                None
            }

            other => other,
        }
    }

    fn release_widgets(
        &mut self,
    ) -> Vec<(
        hikit::panel::WidgetOrigin,
        Box<dyn hikit::panel::DynPanelView>,
    )> {
        self.content.release_widgets()
    }

    fn focus_lost(&mut self) {
        self.roll_away();
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
