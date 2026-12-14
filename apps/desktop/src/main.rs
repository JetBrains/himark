// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The gpui shell: a normal shell like any other, it just happens
//! to be written in Rust. THE COMPOSITION ROOT — it builds the
//! engine out of the library parts (workbench boot, plugin list,
//! host wiring, agent-host dialing, tailnet) the way the Swift
//! shell's staticlib does in C, then hands the composed engine to
//! the gpui adapter and mounts the workbench window's bridge.

use std::sync::Arc;

use himark::app::{AppFonts, Himark};
use himark::bridge::ViewBridgeId;
use himark_gpui::gpui::{
    px, size, App, AppContext as _, Bounds, WindowBounds, WindowDecorations, WindowOptions,
};
use himark_gpui::{BridgeView, Engine};
use workbench_shell::app::WorkbenchShell as _;
use workbench_shell::app_ext::AppExt as _;

mod host;
mod window_buttons;
mod window_frame;

/// Everything this host installs — the engine set plus the
/// workbench chrome, the same list the C staticlib assembles.
fn plugins() -> Vec<Box<dyn himark::plugin::Plugin>> {
    let mut plugins = himark_plugins::engine_plugins();
    plugins.extend([
        Box::new(palette::PalettePlugin) as Box<dyn himark::plugin::Plugin>,
        Box::new(peeker::PeekerPlugin),
        Box::new(workbench_shell::diff_pane::DiffPanePlugin),
        Box::new(demo::DemoPlugin),
        Box::new(hiscript::plugin::ScriptPlugin::default()),
        Box::new(workbench_shell::higent::AgentsPlugin),
    ]);
    plugins.extend(workbench_shell::plugins());
    plugins
}

/// The production engine: the shared boot plus the outward dialing
/// that belongs to a shipping entry alone.
fn compose() -> (Himark, himark_plugins::Wires, host::HostAsks) {
    let data_root = hitailnet::data_root(None);
    // The tailnet-aware connector: ts.net and CGNAT destinations go
    // through the embedded node (started lazily on the first such
    // dial), every other URL takes the plain desktop paths.
    let tailnet = Arc::new(desktop::tailnet_connector::TailnetConnector::new(
        hitailnet::client_node_dir(&data_root),
    ));
    let connector: Arc<dyn ahp_wire::transport::Connector> = tailnet.clone();

    let mut app = workbench_shell::app::workbench_app(AppFonts::platform());
    // The platform's keymap — this shell runs on macOS and Linux
    // both, and the engine's own fallback is the macOS map.
    himark::keymap::Keymaps::set(&mut app.store_mut(), himark::keymap::Keymap::native());
    // Linux draws its window buttons trailing (`window_buttons`):
    // nothing stands at the toolbar's leading edge.
    #[cfg(target_os = "linux")]
    app.ui_ctx().set(hikit::chrome::BareLeadingEdge);
    let resource_uris: Arc<dyn ahp_wire::client::ResourceUriMap> =
        Arc::new(ahp_wire::uris::FileUris);
    let wires = himark_plugins::install_host(
        &mut app,
        Arc::clone(&connector),
        Arc::clone(&resource_uris),
        &plugins(),
    );

    // The capability-gated chrome, seated before the host callbacks
    // land — the same seats `himark_plugins::capi::with_plugins`
    // takes for the C shells. Without them there is no file/folder
    // picker, no Share command, and their effects have no handler.
    workbench_shell::capi::seat_host_chrome(&mut app);
    hiahp::capi::seat_ahp(
        &mut app,
        Arc::clone(&wires.languages),
        Arc::clone(&wires.clients),
        Arc::clone(&wires.resource_uris),
    );
    let mut app = himark_ffi::assemble(app);
    app.with_store(|store| store.put(workbench_shell::capi::ComposeNewWindows(true)));
    // The host's callbacks: gpui's pickers, clipboard and browser;
    // the agent host serves the filesystem (its routes seat here).
    let (callbacks, asks, door) = host::callbacks();
    himark_ffi::install_host_callbacks(&mut app, callbacks);
    // The file manager door: gpui shows a path of this machine.
    app.with_store(|store| {
        store.put(documents::reveal::FileManager::new(
            Arc::new(ahp_wire::client::local_path),
            Arc::new(move |path| door.reveal(path)),
        ))
    });
    app.register_document_command(Arc::new(documents::reveal::RevealDocument));

    let _ = host_discovery::autostart();
    host_discovery::logging::init("app");

    // The outward hosts — dialed here, never in a test's engine.
    let runtime = app.runtime();
    himark_plugins::register_agent_server(
        &mut app,
        &wires.clients,
        "VS Code Agent Host",
        ahp_wire::client::Client::of(Arc::new(ahp_wire::wire::WireHost::new(
            runtime.clone(),
            Arc::clone(&connector),
        ))),
    );
    let local = himark_plugins::register_agent_server(
        &mut app,
        &wires.clients,
        "himark Agent Host",
        ahp_wire::client::Client::of(Arc::new(ahp_wire::wire::WireHost::discovered(
            runtime,
            Arc::clone(&connector),
            himark_plugins::himark_host_resolver(),
        ))),
    );
    wires.clients.set_local(local);
    app.designate_local_host(local);

    hitailnet::install(&mut app, &wires.clients, tailnet, connector, data_root);

    (app, wires, asks)
}

fn main() {
    let documents: Vec<(String, String)> = std::env::args_os()
        .skip(1)
        .filter_map(|arg| {
            let path = std::path::PathBuf::from(arg);
            let source = std::fs::read_to_string(&path).ok()?;
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            Some((name, source))
        })
        .collect();

    let _ = himark_plugins::agent_host_autostart();

    let (mut app, wires, asks) = compose();
    let window = app.add_window();
    for (index, (name, source)) in documents.into_iter().enumerate() {
        let languages = Arc::clone(&wires.languages);
        let document_name = name.clone();
        app.open_async(window, name, index == 0, None, move |store, ui, theme| {
            ahp_chat::open::document_for(&languages, &document_name, &source, store, ui, theme)
        });
    }
    let bridge = ViewBridgeId::from_raw(window.raw());

    himark_gpui::application().run(move |cx: &mut App| {
        let engine = Engine::adopt(app, cx);
        cx.spawn({
            let engine = engine.clone();
            async move |cx| host::serve(asks, engine, cx).await
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1200.0), px(800.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Wayland only: gpui otherwise reports server-side
                // decorations even where the compositor draws none
                // (GNOME), and the frame would draw no buttons.
                window_decorations: Some(WindowDecorations::Client),
                // macOS: no system title bar — the workbench toolbar
                // is the window's top band, and the frame stands the
                // traffic lights in the lead inset it reserves.
                #[cfg(target_os = "macos")]
                titlebar: Some(himark_gpui::gpui::TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.activate(true);
                let view = cx.new(|cx| BridgeView::new(engine.clone(), bridge, cx));
                cx.new(|_| window_frame::WindowFrame::new(engine, view))
            },
        )
        .expect("the himark window");
    });
}
