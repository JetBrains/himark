// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The workbench WINDOW around its bridge view — the window-only
//! dressing the macOS shell's `HimarkView` adds: a left press on the
//! toolbar band that the engine did not take moves the window, and a
//! double press there toggles maximize. GNOME draws no titlebar for
//! a Wayland client, so without this the window cannot be moved; for
//! the same reason the frame draws the window buttons itself while
//! the window is client-decorated, and the toolbar clears them. On
//! macOS the window has no title bar either: the frame stands the
//! system's traffic lights in the toolbar's lead inset.

use himark_ffi::HimarkEngineExt as _;
use himark_gpui::gpui::{
    div, prelude::*, Context, Decorations, Entity, MouseButton, MouseDownEvent, Window,
};
#[cfg(target_os = "macos")]
use himark_gpui::gpui::{point, px};
use himark_gpui::{BridgeView, Engine};

use crate::window_buttons;

pub struct WindowFrame {
    engine: Engine,
    bridge: Entity<BridgeView>,
    /// The trailing clearance last written to the engine, in
    /// physical pixels.
    clearance: f32,
    /// The line the traffic lights were last centered on, in
    /// logical pixels from the window's top.
    #[cfg(target_os = "macos")]
    lights_line: f32,
}

/// A standard window button's frame height, as macOS 26 lays the
/// traffic lights out.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_HEIGHT: f32 = 14.0;
/// The three buttons' span, close's leading edge to zoom's
/// trailing one, as macOS 26 lays them out (earlier systems are
/// narrower).
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_WIDTH: f32 = 60.0;
/// The air between the last button and the toolbar's first word.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS_GAP: f32 = 14.0;
/// A capital's height as a share of the chrome face's size.
#[cfg(target_os = "macos")]
const CAP_HEIGHT: f32 = 0.7;

impl WindowFrame {
    pub fn new(engine: Engine, bridge: Entity<BridgeView>) -> Self {
        Self {
            engine,
            bridge,
            clearance: 0.0,
            #[cfg(target_os = "macos")]
            lights_line: 0.0,
        }
    }

    /// The app's interface zoom: gpui's logical pixels are this many
    /// to one of the engine's points.
    fn zoom(&self) -> f32 {
        self.engine
            .with_app(|app| himark::zoom::InterfaceZoom::of(app.store()).0)
    }

    /// The toolbar's height in gpui's logical pixels.
    fn toolbar_height(&self) -> f32 {
        self.engine.with_app(|app| app.toolbar_height()) * self.zoom()
    }

    /// Tell the toolbar how much of its trailing edge the buttons
    /// take, and repaint the bridge when that changed. `clearance` is
    /// in gpui's logical pixels; the toolbar hears points.
    fn clear(&mut self, clearance: f32, cx: &mut Context<Self>) {
        let clearance = clearance / self.zoom();
        if self.clearance == clearance {
            return;
        }
        self.clearance = clearance;
        self.engine.with_app(|app| {
            app.ui_ctx()
                .env(hikit::chrome::ChromeTrailingClearance::default)
                .set(gfx::Pt(clearance))
        });
        self.bridge.update(cx, |_, cx| cx.notify());
    }

    /// The middle of the toolbar words' capitals, in gpui's logical
    /// pixels from the band's top — the line the eye reads the band on,
    /// which sits below the band's own middle.
    #[cfg(target_os = "macos")]
    fn words_line(&self) -> f32 {
        self.engine.with_app(|app| {
            let chrome =
                editor::env::Themes::of(app.store()).part(hikit::chrome::ToolbarChrome::KEY);
            (chrome.title_baseline - chrome.title_size * (CAP_HEIGHT / 2.0)).0
        }) * self.zoom()
    }

    /// Stand the traffic lights on the words' line, as far from the
    /// window's left edge as from its top, and have the toolbar
    /// clear them — again whenever that line moves (a theme, a
    /// display's scale).
    #[cfg(target_os = "macos")]
    fn place_traffic_lights(&mut self, line: f32, window: &Window) {
        if self.lights_line == line || line <= 0.0 {
            return;
        }
        self.lights_line = line;
        let inset = line - TRAFFIC_LIGHT_HEIGHT / 2.0;
        window.set_traffic_light_position(point(px(inset), px(inset)));
        // The toolbar leads past the buttons: the host's geometry,
        // in points, as the engine's.
        let clearance = (inset + TRAFFIC_LIGHTS_WIDTH + TRAFFIC_LIGHTS_GAP) / self.zoom();
        self.engine
            .with_app(|app| app.set_chrome_clearance(clearance));
    }

    /// The press reached here, so the engine missed it (the bridge
    /// view stops the ones it takes).
    fn missed_press(&mut self, event: &MouseDownEvent, window: &mut Window) {
        let y = f32::from(event.position.y);
        if y > self.toolbar_height() {
            return;
        }
        if event.click_count == 2 {
            window.zoom_window();
        } else {
            window.start_window_move();
        }
    }
}

impl Render for WindowFrame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let controls = window.window_controls();
        let clearance = match client_decorated {
            true => window_buttons::clearance(controls),
            false => 0.0,
        };
        self.clear(clearance, cx);
        #[cfg(target_os = "macos")]
        self.place_traffic_lights(self.words_line(), window);

        div()
            .size_full()
            .relative()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, _cx| {
                    this.missed_press(event, window);
                }),
            )
            .child(self.bridge.clone())
            .when(client_decorated, |frame| {
                frame.child(window_buttons::row(controls, self.toolbar_height()))
            })
    }
}
