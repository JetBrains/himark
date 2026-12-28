// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The contents drawer's SHELL half: the toggle, the toolbar button
//! and the windowed jump — the views are the `toc` crate's (the UI
//! lives with its machinery, docs/entities.md).

use ::toc::{OutlineView, TocView};

use gfx::Paint;
use imba::store::Store;

pub(crate) struct NavigateToPlace {
    pub place: hikit::navigation::EditorPlace,
}

impl himark::commands::HimarkCommand for NavigateToPlace {
    fn id(&self) -> &'static str {
        "toc.jump"
    }
    fn name(&self) -> String {
        "Jump to Symbol".to_owned()
    }
    fn perform(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        let ui = ui;
        let Some(mut entity) = ::workbench::window::Windows::window(store, window) else {
            return;
        };
        fx.scope(crate::app::AppCommand::Verb, |fx| {
            let _ = entity.navigate(
                store,
                ui,
                window,
                &hikit::navigation::NavigationLocation::new(self.place.clone()),
                fx,
            );
        });
        ::workbench::window::Windows::put(store, window, entity);
    }
}

pub fn toolbar_button() -> ::workbench::toolbar::ToolbarButton {
    ::workbench::toolbar::ToolbarButton {
        command: "toc.toggle",
        label: "Contents",
        order: 2.0,
        side: ::workbench::toolbar::ToolbarSide::Left,
        glyph: std::sync::Arc::new(|canvas, grid, rect, color| {
            let rect = grid.rect(rect);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(color);
            paint.set_style(gfx::paint::Style::Stroke);
            paint.set_stroke_width((rect.width() * 0.09).max(gfx::Px(1.0)));
            paint.set_stroke_cap(gfx::paint::Cap::Round);
            let (l, t, w, h) = (rect.left, rect.top, rect.width(), rect.height());
            let rows = [t + h * 0.14, t + h * 0.38, t + h * 0.62, t + h * 0.86];
            let mut path = gfx::PathBuilder::new();
            path.move_to((l, rows[0]));
            path.line_to((l + w, rows[0]));
            path.move_to((l + w * 0.28, rows[1]));
            path.line_to((l + w, rows[1]));
            path.move_to((l + w * 0.28, rows[2]));
            path.line_to((l + w, rows[2]));
            path.move_to((l, rows[3]));
            path.line_to((l + w, rows[3]));
            canvas.draw_path(&path.detach(), &paint);
        }),
    }
}

pub(crate) struct ToggleToc;

impl himark::commands::HimarkCommand for ToggleToc {
    fn id(&self) -> &'static str {
        "toc.toggle"
    }
    fn name(&self) -> String {
        "Table of Contents".to_owned()
    }
    fn perform(
        &self,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut crate::app::AppFx<'_>,
    ) {
        let Some(window) = crate::app::bound_window(self.id(), bound) else {
            return;
        };
        let Some(mut entity) = ::workbench::window::Windows::window(store, window) else {
            return;
        };
        if entity.side_panel().is_some_and(|panel| {
            panel.as_any().is::<TocView>() || panel.as_any().is::<OutlineView>()
        }) {
            entity.roll_away_side_panel();
            ::workbench::window::Windows::put(store, window, entity);
            return;
        }
        let Some(panel) = entity
            .workbench()
            .root
            .focused_pane()
            .drawer_view(store, ui, window)
        else {
            ::workbench::window::Windows::put(store, window, entity);
            return;
        };
        fx.scope(
            move |command| crate::shell::content(window, command),
            |fx| entity.dismiss_modal(store, fx),
        );
        fx.scope(
            move |command| crate::shell::content(window, command),
            |fx| entity.show_side_panel(store, panel, ::workbench::columns::DrawerSide::Right, fx),
        );
        ::workbench::window::Windows::put(store, window, entity);
    }
}
