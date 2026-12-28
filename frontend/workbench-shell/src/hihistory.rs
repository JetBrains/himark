// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0
//! The shell half of the history feature: the dock toggle and its
//! toolbar button. The collection and the commit graph live in the
//! `changesview` crate.

use std::sync::Arc;

use imba::store::Store;

/// The history feature as a plugin: the dock toggle and its
/// toolbar button.
pub struct ChromePlugin;

impl himark::plugin::Plugin for ChromePlugin {
    fn install(&self, app: &mut crate::app::Himark, _cx: &himark::plugin::PluginContext) {
        use crate::app::WorkbenchShell as _;

        app.perform_batch(vec![himark::app::AppCommand::Register(
            std::sync::Arc::new(ToggleHistoryView),
        )]);
        app.register_toolbar_button(toolbar_button());
    }
}

pub struct ToggleHistoryView;

impl himark::commands::HimarkCommand for ToggleHistoryView {
    fn id(&self) -> &'static str {
        "history.view"
    }
    fn name(&self) -> String {
        "History".to_owned()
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
        let mut entity =
            ::workbench::window::Windows::window(store, window).expect("the window entity");
        if entity.dock_owner() == Some(self.id()) {
            entity.roll_away_dock();
            ::workbench::window::Windows::put(store, window, entity);
            return;
        }
        let workspace = crate::workspace::entity_session(&entity);
        let changes = crate::workspace::entity_state(&entity).changes();
        let wire = crate::workspace::entity_state(&entity).changes_wire();
        let list = crate::workspace::entity_state(&entity).folder_list();
        let folders = ahp_session::session::folders::session_folders(store, &workspace);
        fx.scope(crate::app::AppCommand::Verb, |fx| {
            ahp_changes::changes::sync_folders(store, wire, &workspace.session, list, folders, fx)
        });
        // The canvas-open verb the tree emits — the window rides in
        // the closure; the view never holds one.
        let open_canvas: changesview::changes_view::CanvasOpener =
            Arc::new(move |source, reveal| {
                crate::app::shell_verb(crate::shell::windowed(
                    window,
                    Arc::new(himark::diff_canvas::OpenDiffCanvas {
                        changes,
                        source,
                        reveal,
                    }),
                ))
            });
        fx.scope(
            move |command| crate::shell::content(window, command),
            |fx| entity.dismiss_modal(store, fx),
        );
        let view = changesview::hichanges::Changes::mint_view(
            store,
            changes,
            changesview::changes_view::ChangesView::open(
                store,
                ui,
                changes,
                list,
                changesview::changes_view::ViewSets::History,
                open_canvas,
            ),
        );
        let owner = self.id();
        fx.scope(
            move |command| crate::shell::content(window, command),
            |fx| {
                entity.show_dock(
                    store,
                    Box::new(hikit::modal::Scrolled::panning(
                        changesview::changes_view::ChangesPane::new(changes, view),
                    )),
                    owner,
                    fx,
                )
            },
        );
        ::workbench::window::Windows::put(store, window, entity);
    }
}

pub fn toolbar_button() -> ::workbench::toolbar::ToolbarButton {
    ::workbench::toolbar::ToolbarButton {
        command: "history.view",
        label: "History",
        order: 1.1,
        side: ::workbench::toolbar::ToolbarSide::Right,
        glyph: Arc::new(|canvas, grid, rect, color| {
            let rect = grid.rect(rect);
            let mut paint = gfx::Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(color);
            paint.set_style(gfx::paint::Style::Stroke);
            paint.set_stroke_width((rect.width() * 0.09).max(gfx::Px(1.0)));
            let (l, t, w, h) = (rect.left, rect.top, rect.width(), rect.height());

            let x = l + w * 0.35;
            let radius = w * 0.10;
            let dots = [t + h * 0.22, t + h * 0.5, t + h * 0.78];
            let mut path = gfx::PathBuilder::new();
            path.move_to((x, dots[0] + radius));
            path.line_to((x, dots[2] - radius));
            canvas.draw_path(&path.detach(), &paint);
            for (index, y) in dots.iter().enumerate() {
                canvas.draw_circle((x, *y).into(), radius, &paint);
                if index == 1 {
                    let mut branch = gfx::PathBuilder::new();
                    branch.move_to((x + radius, *y - radius * 0.4));
                    branch.line_to((l + w * 0.72, t + h * 0.32));
                    canvas.draw_path(&branch.detach(), &paint);
                }
            }
        }),
    }
}

#[cfg(test)]
mod tests;
