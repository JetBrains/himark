// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

#[allow(unused_imports)]
#[allow(unused_imports)]
#[allow(unused_imports)]
use workbench_shell::capi::WindowEngine;

mod common;
use std::sync::Arc;
use workbench_shell::app::WorkbenchShell as _;
#[allow(unused_imports)]
use workbench_shell::app_ext::AppExt as _;
#[allow(unused_imports)]
use workbench_shell::test_support::TestSupport as _;

use gfx::Painter as _;
use gfx::Pt;
#[allow(unused_imports)]
use himark_plugins::EngineAgents as _;
#[allow(unused_imports)]
use himark_plugins::HimarkEngineExt as _;
use himark_plugins::*;
use std::ffi::c_char;

/// The demo opens, as the host's doors run them.
fn open_demo(engine: &mut HimarkEngine, window: himark::bridge::ViewBridgeId) {
    engine.open_async(
        ::himark_plugins::wid(window),
        "torture sample".to_owned(),
        true,
        Some(demo::demo_location("torture sample")),
        demo::monster_document,
    );
}

fn open_demo_wall(engine: &mut HimarkEngine, window: himark::bridge::ViewBridgeId) {
    engine.open_async(
        ::himark_plugins::wid(window),
        "wall of text".to_owned(),
        true,
        Some(demo::demo_location("wall of text")),
        demo::wall_of_text_document,
    );
}
use std::ptr::{null, null_mut};

#[allow(unused_imports)]
use ahp_wire::client::AnnotationsClient as _;
use ahp_wire::client::ChatClient as _;
use ahp_wire::client::DocumentsClient as _;
use ahp_wire::client::ResourceClient as _;
use ahp_wire::client::SessionClient as _;

mod fake_host {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    /// One PICKER SEAT per engine, hung off the callbacks' `ctx` —
    /// no process-global statics, so parallel (or merely successive)
    /// tests cannot bleed request ids into each other. Reads CONSUME
    /// (`take_*`), so a second pick in the same test must wait for
    /// its own request instead of replaying the first.
    pub struct Seat {
        pub picks: AtomicU64,
        pub save_picks: Mutex<(himark_plugins::host::HimarkRequest, String)>,
        pub fetches: Mutex<Vec<(himark_plugins::host::HimarkRequest, String)>>,
        pub stores: Mutex<Vec<(himark_plugins::host::HimarkRequest, String, String)>>,
        pub lists: Mutex<Vec<(himark_plugins::host::HimarkRequest, String)>>,
    }

    impl Seat {
        pub fn new() -> Arc<Seat> {
            Arc::new(Seat {
                picks: AtomicU64::new(0),
                save_picks: Mutex::new(Default::default()),
                fetches: Mutex::new(Vec::new()),
                stores: Mutex::new(Vec::new()),
                lists: Mutex::new(Vec::new()),
            })
        }

        /// The raw ctx for `HimarkHostCallbacks` — the test keeps the
        /// `Arc` alive for the engine's whole life.
        pub fn ctx(self: &Arc<Self>) -> *mut std::ffi::c_void {
            Arc::as_ptr(self) as *mut std::ffi::c_void
        }

        pub(crate) fn take_pick(&self) -> himark_plugins::host::HimarkRequest {
            himark_plugins::host::HimarkRequest {
                raw: self.picks.swap(0, Ordering::SeqCst),
            }
        }

        pub(crate) fn take_save_pick(&self) -> (himark_plugins::host::HimarkRequest, String) {
            std::mem::take(&mut *self.save_picks.lock().expect("save picks"))
        }

        unsafe fn of<'a>(ctx: *mut std::ffi::c_void) -> &'a Seat {
            &*(ctx as *const Seat)
        }
    }

    unsafe fn joined_path(location: *const himark_plugins::host::HimarkLocation) -> String {
        let location =
            himark_plugins::host::location_from_abi(&*location).expect("a valid location");
        location.path().join("/")
    }

    pub unsafe extern "C" fn pick_files(
        ctx: *mut std::ffi::c_void,
        request: himark_plugins::host::HimarkRequest,
        _origin: himark_plugins::bridges::HimarkBridge,
    ) {
        Seat::of(ctx).picks.store(request.raw, Ordering::SeqCst);
    }

    pub unsafe extern "C" fn pick_save(
        ctx: *mut std::ffi::c_void,
        request: himark_plugins::host::HimarkRequest,
        suggested: *const std::ffi::c_char,
        suggested_len: usize,
    ) {
        let name = match suggested.is_null() {
            true => String::new(),
            false => {
                let bytes = std::slice::from_raw_parts(suggested as *const u8, suggested_len);
                String::from_utf8_lossy(bytes).into_owned()
            }
        };
        *Seat::of(ctx).save_picks.lock().expect("save picks") = (request, name);
    }

    pub unsafe extern "C" fn fetch_document(
        ctx: *mut std::ffi::c_void,
        request: himark_plugins::host::HimarkRequest,
        location: *const himark_plugins::host::HimarkLocation,
    ) {
        Seat::of(ctx)
            .fetches
            .lock()
            .expect("fetches")
            .push((request, joined_path(location)));
    }

    pub unsafe extern "C" fn store_document(
        ctx: *mut std::ffi::c_void,
        request: himark_plugins::host::HimarkRequest,
        location: *const himark_plugins::host::HimarkLocation,
        text: *const std::ffi::c_char,
        text_len: usize,
    ) {
        let text = std::str::from_utf8(std::slice::from_raw_parts(text.cast(), text_len))
            .expect("utf8 text")
            .to_owned();
        Seat::of(ctx)
            .stores
            .lock()
            .expect("stores")
            .push((request, joined_path(location), text));
    }

    pub unsafe extern "C" fn list_directory(
        ctx: *mut std::ffi::c_void,
        request: himark_plugins::host::HimarkRequest,
        location: *const himark_plugins::host::HimarkLocation,
    ) {
        Seat::of(ctx)
            .lists
            .lock()
            .expect("lists")
            .push((request, joined_path(location)));
    }
}

static HOSTED: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct HostedFs {
    root: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl HostedFs {
    fn doc(&self, rel: &[&str]) -> editor::location::ResourceLocation {
        self.location(editor::location::ResourceType::document(), rel)
    }

    fn dir(&self, rel: &[&str]) -> editor::location::ResourceLocation {
        self.location(editor::location::ResourceType::directory(), rel)
    }

    fn location(
        &self,
        kind: editor::location::ResourceType,
        rel: &[&str],
    ) -> editor::location::ResourceLocation {
        let mut path: Vec<String> = self
            .root
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(segment) => {
                    Some(segment.to_string_lossy().into_owned())
                }
                _ => None,
            })
            .collect();
        path.extend(rel.iter().map(|segment| segment.to_string()));
        editor::location::ResourceLocation::new(
            kind,
            editor::location::Authority::new("local"),
            path,
        )
    }

    fn path(&self, rel: &[&str]) -> std::path::PathBuf {
        rel.iter()
            .fold(self.root.clone(), |path, seg| path.join(seg))
    }

    fn write(&self, rel: &[&str], text: &str) {
        self.write_bytes(rel, text.as_bytes());
    }

    /// ATOMIC write (temp + rename), like a real editor's save. A bare
    /// `fs::write` truncates then fills, and the host's mirror watcher
    /// (server.rs `reload_mirror`) can read the file in that empty
    /// window and clobber the synced channel to empty — the intermittent
    /// "document opened empty" flake. Rename replaces in one step, so
    /// the watcher only ever sees whole content.
    fn write_bytes(&self, rel: &[&str], bytes: &[u8]) {
        let path = self.path(rel);
        let parent = path.parent().expect("a parent");
        std::fs::create_dir_all(parent).expect("mkdir");
        let tmp = parent.join(format!(
            ".{}.tmp{}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("f"),
            std::process::id()
        ));
        std::fs::write(&tmp, bytes).expect("write temp");
        std::fs::rename(&tmp, &path).expect("atomic rename");
    }

    fn read(&self, rel: &[&str]) -> Option<String> {
        std::fs::read_to_string(self.path(rel)).ok()
    }
}

/// The hosted guard plus THIS engine's picker seat.
struct Hosted {
    _guard: std::sync::MutexGuard<'static, ()>,
    seat: std::sync::Arc<fake_host::Seat>,
}

/// The picker request for THIS seat — pumping settles until the
/// async picker effect actually fires, then CONSUMING the id. This
/// is what the old one-settle-then-read-a-static could not promise.
fn pick_request(
    engine: &mut HimarkEngine,
    seat: &fake_host::Seat,
) -> himark_plugins::host::HimarkRequest {
    for _ in 0..400 {
        let request = seat.take_pick();
        if request.raw != 0 {
            return request;
        }
        settle(engine);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the picker request never reached the host");
}

fn save_pick_request(
    engine: &mut HimarkEngine,
    seat: &fake_host::Seat,
) -> (himark_plugins::host::HimarkRequest, String) {
    for _ in 0..400 {
        let (request, name) = seat.take_save_pick();
        if request.raw != 0 {
            return (request, name);
        }
        settle(engine);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the save panel request never reached the host");
}

fn hosted_engine() -> (Hosted, HimarkEngine, himark::bridge::ViewBridgeId, HostedFs) {
    hosted_engine_with_language_servers(Vec::new())
}

fn hosted_engine_with_language_servers(
    language_servers: Vec<agent_host::server::LanguageServer>,
) -> (Hosted, HimarkEngine, himark::bridge::ViewBridgeId, HostedFs) {
    hosted_engine_probed(language_servers, None)
}

/// The host RESTARTS under a probed engine: a new backend over the
/// same state dir, the standing connection cut — what a crash or an
/// update does to a live workbench. The engine's wire reconnects to
/// the reborn host on its next ask.
/// Whether the open document stands on a document channel now.
fn on_channel(engine: &HimarkEngine, document: documents::DocumentId) -> bool {
    documents::OpenDocuments::location(engine.store(), engine.sole_documents(), document)
        .is_some_and(|location| ahp_docsync::SyncClients::live(engine.store(), &location))
}

fn restart_backend(
    fs: &HostedFs,
    probe: &common::probe::Probe,
    incarnation: usize,
    language_servers: Vec<agent_host::server::LanguageServer>,
) {
    let url = common::bind_backend_at(
        fs._dir.path().join(format!("backend-{incarnation}.sock")),
        fs._dir.path(),
        "false".to_owned(),
        language_servers,
    );
    probe.redirect(url);
    probe
        .last_link()
        .cut
        .store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(150));
}

fn hosted_engine_probed(
    language_servers: Vec<agent_host::server::LanguageServer>,
    probe: Option<Arc<common::probe::Probe>>,
) -> (Hosted, HimarkEngine, himark::bridge::ViewBridgeId, HostedFs) {
    hosted_engine_configured(language_servers, probe, |_| {})
}

/// `configure` changes the configuration that the host is built from.
fn hosted_engine_configured(
    language_servers: Vec<agent_host::server::LanguageServer>,
    probe: Option<Arc<common::probe::Probe>>,
    configure: impl FnOnce(&mut agent_host::server::HostConfig),
) -> (Hosted, HimarkEngine, himark::bridge::ViewBridgeId, HostedFs) {
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let picker = fake_host::Seat::new();
    let dir = tempfile::tempdir().expect("hosted fs");

    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));

    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let mut config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers,
    };
    configure(&mut config);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let connector: Arc<dyn ahp_wire::transport::Connector> = match probe {
        Some(probe) => Arc::new(common::probe::ProbeConnector(probe)),
        None => himark_plugins::test_connector(),
    };
    let seat = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        connector,
        format!("unix:{}", socket.display()),
    ));
    let local = engine.register_agent_server("Local Backend", ahp_wire::client::Client::of(seat));
    engine.set_local_backend(local);
    himark_plugins::install_host_callbacks(
        &mut engine,
        HimarkHostCallbacks {
            ctx: picker.ctx(),
            pick_files: Some(fake_host::pick_files),
            pick_save: Some(fake_host::pick_save),
            fetch_document: Some(fake_host::fetch_document),
            store_document: Some(fake_host::store_document),
            list_directory: Some(fake_host::list_directory),
            subscribe: None,
            unsubscribe: None,
            set_clipboard: None,
            open_url: None,
        },
    );

    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    let root = dir.path().join("files");
    std::fs::create_dir_all(&root).expect("files root");
    let fs = HostedFs { root, _dir: dir };
    (
        Hosted {
            _guard: host,
            seat: picker,
        },
        engine,
        window,
        fs,
    )
}

fn settle_until(
    engine: &mut HimarkEngine,
    what: &str,
    mut done: impl FnMut(&mut HimarkEngine) -> bool,
) {
    // Wall-clock bounded, generous: CI runs one nextest process per
    // test in parallel across the suite, and a starved executor slice
    // can stretch an effect chain far past what a quiet machine needs.
    let deadline = std::time::Duration::from_secs(30);
    let started = std::time::Instant::now();
    while started.elapsed() < deadline {
        settle(engine);
        if done(engine) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!(
        "never settled: {what} (waited {:?} — a full deadline means a          parked effect, not a slow one)",
        started.elapsed()
    );
}

fn settle_into_session(engine: &mut HimarkEngine) {
    settle_until(engine, "the folder session opened", |engine| {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window()).is_some_and(
            |entity| workbench_shell::workspace::entity_session(&entity).names_session(),
        )
    });
}

fn open_picked(
    engine: &mut HimarkEngine,
    seat: &fake_host::Seat,
    window: himark::bridge::ViewBridgeId,
    fs: &HostedFs,
    rel: &[&str],
    body: &str,
) {
    fs.write(rel, body);
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(engine);
    let request = pick_request(engine, seat);
    assert!(engine.host_picked(request, vec![fs.doc(rel)]));
    let probe: String = body.chars().take(24).collect();
    settle_until(engine, "the picked file opened", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains(&probe))
    });
}

fn settle(engine: &mut HimarkEngine) {
    for _ in 0..4 {
        engine.worker().run_pending();
        engine.drain();
    }
}

#[test]
fn plain_chars_over_the_peeker_stay_unconsumed() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");

    assert!(
        engine.key_down(window, u32::from('p'), HIMARK_MOD_COMMAND),
        "cmd-p opens the peeker"
    );
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    assert!(
        !engine.key_down(window, u32::from('x'), 0),
        "a plain char over the peeker must stay unconsumed — the shell's text path follows"
    );
    assert!(
        engine.text_input(window, "x"),
        "the text lands in the query input"
    );
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    assert!(
        engine.key_down(window, HIMARK_KEY_BACKSPACE, 0),
        "backspace reaches the query input via the keymap"
    );
    assert!(
        engine.key_down(window, HIMARK_KEY_LEFT, 0),
        "a caret motion reaches the query input via the keymap"
    );
}

#[test]
fn probe_scratch_after_wall_close() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    assert!(engine.text_input(window, "hello scratch line one"));
    assert!(engine.key_down(window, HIMARK_KEY_ENTER, 0));
    assert!(engine.text_input(window, "second line"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    open_demo_wall(&mut engine, window);
    for _ in 0..60 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        if engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: 64,
                },
            )
            .is_some_and(|text| !text.contains("hello scratch"))
        {
            break;
        }
    }
    assert!(
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: 64
                }
            )
            .is_some_and(|text| text.contains("line 0000")),
        "the wall is showing"
    );

    for _ in 0..5 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
    assert!(engine.perform_command_at(Some(window), "workbench.close"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    let text = engine
        .substring(
            window,
            HimarkRange {
                start: 0,
                length: u32::MAX,
            },
        )
        .expect("the scratch is back");
    assert!(text.contains("hello scratch"), "scratch content: {text:?}");
    let (document_id, editor_id) = engine.focused_editor_id();
    let document = documents::OpenDocuments::document_ref(
        engine.store(),
        engine.sole_documents(),
        document_id,
    )
    .expect("document");
    let heights = document.element_heights(editor_id);
    let tallest = heights
        .iter()
        .map(|(_, height)| *height)
        .fold(Pt::ZERO, Pt::max);
    assert!(
        tallest < Pt(60.0),
        "no scratch element balloons: {heights:?}"
    );
    surface.canvas().clear(gfx::Color::WHITE);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    let image = surface.snapshot();
    let pixels = &image;
    let mut inked = 0usize;
    for y in 60..300 {
        for x in 150..900 {
            let color: gfx::Color = pixels.get_color((x, y));
            if color.r() < 200 || color.g() < 200 || color.b() < 200 {
                inked += 1;
            }
        }
    }
    assert!(
        inked > 300,
        "the scratch paints its text: {inked} inked pixels"
    );
}

#[test]
fn probe_history_reopen_layout() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let body_a: String = (0..300)
        .map(|i| format!("// a longer comment line number {i} with enough words to be real\nfn item_{i}() {{}}\n\n"))
        .collect();
    open_picked(&mut engine, &_host.seat, window, &fs, &["a.rs"], &body_a);
    let _ = engine.draw(
        window,
        surface_stub(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    let _ = workbench_shell::test_driver::scroll(&mut engine, Pt(3000.0));
    let _ = engine.draw(
        window,
        surface_stub(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    let _ = workbench_shell::test_driver::click(
        &mut engine,
        Pt(200.0),
        Pt(200.0),
        Pt(550.0),
        Pt(400.0),
    );
    let _ = engine.draw(
        window,
        surface_stub(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    open_demo_wall(&mut engine, window);
    for _ in 0..40 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            surface_stub(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        if engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: 64,
                },
            )
            .is_some_and(|text| !text.contains("fn item_0"))
        {
            break;
        }
    }
    assert!(engine.perform_command_at(Some(window), "workbench.close"));

    settle_until(&mut engine, "the walk re-opened a.rs", |engine| {
        let _ = engine.draw(
            window,
            surface_stub(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("fn item_0"))
    });
    let _ = engine.draw(
        window,
        surface_stub(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let text = engine
        .substring(
            window,
            HimarkRange {
                start: 0,
                length: u32::MAX,
            },
        )
        .expect("a.rs shows");
    assert!(text.contains("fn item_0"), "a.rs is back: {text:?}");
    let (document_id, editor_id) = engine.focused_editor_id();
    {
        let document = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            document_id,
        )
        .expect("document");
        let heights = document.element_heights(editor_id);
        let tallest = heights
            .iter()
            .map(|(_, height)| *height)
            .fold(Pt::ZERO, Pt::max);
        assert!(
            tallest < Pt(60.0),
            "no element balloons (a short source line is 1-2 rows): {heights:?}"
        );
    }

    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    surface.canvas().clear(gfx::Color::WHITE);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    let image = surface.snapshot();
    let pixels = &image;
    let mut inked = 0usize;
    for y in 60..400 {
        for x in 200..900 {
            let color: gfx::Color = pixels.get_color((x, y));
            if color.r() < 200 || color.g() < 200 || color.b() < 200 {
                inked += 1;
            }
        }
    }
    assert!(
        inked > 500,
        "the re-mounted document paints its text: {inked} inked pixels"
    );
}

fn surface_stub() -> &'static gfx_raster::RasterCanvas<'static> {
    let surface = Box::leak(Box::new(
        gfx_raster::raster_tuple((1100, 800)).expect("surface"),
    ));
    Box::leak(Box::new(surface.canvas()))
}

#[test]
fn the_file_picker_round_trip_opens_the_picked_files() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["docs", "picked.md"], "# picked\n\nhello");
    fs.write(&["docs", "second.md"], "second");
    assert!(engine.perform_command_at(Some(window), "file.open"));

    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);

    assert!(engine.host_picked(
        request,
        vec![
            fs.doc(&["docs", "picked.md"]),
            fs.doc(&["docs", "second.md"]),
        ],
    ));
    settle_until(&mut engine, "the primary pick shows", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("hello"))
    });

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.doc(&["docs", "picked.md"])]));
    settle(&mut engine);
    assert_eq!(
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .iter()
            .filter(|(_, entity)| entity.name() == "picked.md")
            .count(),
        1,
        "no twin"
    );
}

fn dock_x(x: Pt) -> Pt {
    dock_x_in(Pt(450.0), x)
}

/// `x` into the dock of a `width`-wide window.
fn dock_x_in(width: Pt, x: Pt) -> Pt {
    width - workbench::dock::DOCK_WIDTH + x
}

/// A SPLIT window — dock up, canvas beside it — at the chrome's
/// terms: the pane keeps the main area's minimum width beside the
/// dock's column, so a file band lays its words unsqueezed.
const SPLIT_WIDTH: Pt = Pt(960.0);
const SPLIT_HEIGHT: Pt = Pt(540.0);
/// The split window's surface: its points on a 2x screen.
const SPLIT_SURFACE: (i32, i32) = (1920, 1080);

/// The grid of a paint the tests issue themselves: a 2x screen, the
/// handler at the window's origin.
const SCREEN_2X: gfx::Grid = gfx::Grid {
    density: gfx::Density(2.0),
    origin: gfx::Point {
        x: Pt::ZERO,
        y: Pt::ZERO,
    },
};

/// The center of the canvas file band's "Open pane" WORD — the band
/// lays its words right to left from the band's right pad: "Open
/// source", a gap, "Open pane" (mirrors `canvas::diff_header::FileBand`
/// and `working_band_word` in the shell suite). The pane ends where
/// the dock begins, in a `width`-wide window.
fn canvas_pane_button_x(engine: &HimarkEngine, width: Pt) -> Pt {
    let theme = editor::env::Themes::of(engine.store());
    let brief = hikit::ui::brief(engine.store(), &engine.ui_ctx());
    let word = |label: &str| brief.shaper.advance(&brief.font, label);
    let gap = theme.part(::hikit::chrome::DiffChrome::KEY).band_gap;
    width
        - workbench::dock::DOCK_WIDTH
        - theme.part(::hikit::chrome::DiffChrome::KEY).band_pad_right
        - word("Open source")
        - gap
        - word("Open pane") * 0.5
}

/// The center of the band's LAST word, "Open source" — the live
/// file in an ordinary pane — at the band's right pad.
fn canvas_source_button_x(engine: &HimarkEngine, width: Pt) -> Pt {
    let theme = editor::env::Themes::of(engine.store());
    let brief = hikit::ui::brief(engine.store(), &engine.ui_ctx());
    let word = brief.shaper.advance(&brief.font, "Open source");
    width
        - workbench::dock::DOCK_WIDTH
        - theme.part(::hikit::chrome::DiffChrome::KEY).band_pad_right
        - word * 0.5
}

/// The center of the root row's REFRESH chip in the dock's changes
/// tab: the quiet word in its chip, right-aligned under the column's
/// trailing inset (mirrors `TreeItemView`'s action chip and the
/// changes rows' hang).
fn changes_refresh_x(engine: &HimarkEngine, width: Pt) -> Pt {
    let store = engine.store();
    let ui = engine.ui_ctx();
    let theme = editor::env::Themes::of(store);
    let style = hikit::ui::RowStyle::drawer(store, &ui);
    let word = style.trail.shaper.advance(&style.trail.font, "refresh");
    let hang = (theme.part(::editor::theme::WindowChrome::KEY).side_trailing - style.trail_inset)
        .max(Pt::ZERO);
    width - hang - hikit::ui::space::M - hikit::ui::space::S - word * 0.5
}

/// The summary line's strip above the working-copy canvas's first
/// row — the list starts below it.
fn canvas_pill_strip(engine: &HimarkEngine) -> Pt {
    ::canvas::diff_summary::strip_height(engine.store(), &engine.ui_ctx())
}

/// The window's one entity.
fn sole_entity(engine: &HimarkEngine) -> &workbench::window::Window {
    workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity")
}

/// The center of row `index` in the dock's FILES tab: the dock's
/// tabs band, then where the tree stands the row (its head, the
/// rows above) — read off the view, not re-derived.
fn tree_row_y(engine: &HimarkEngine, index: usize) -> Pt {
    let store = engine.store();
    let band = editor::env::Themes::of(store)
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    let (top, height) = sole_entity(engine)
        .dock_panel()
        .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
        .expect("the files tab is up")
        .row_span(store, &engine.ui_ctx(), workbench::dock::DOCK_WIDTH, index);
    band + top + height * 0.5
}

/// The center of row `index` in the dock's CHANGES or HISTORY tab —
/// the same view wearing either set — under the dock's tabs band.
fn changes_row_y(engine: &HimarkEngine, index: usize) -> Pt {
    let store = engine.store();
    let band = editor::env::Themes::of(store)
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    let pane = sole_entity(engine)
        .dock_panel()
        .and_then(|side| {
            side.as_any()
                .downcast_ref::<changesview::changes_view::ChangesPane>()
        })
        .expect("the changes tab is up");
    let view = changesview::hichanges::Changes::view_ref(store, pane.changes(), pane.view())
        .expect("the changes view");
    let (top, height) = view.row_span(store, index);
    band + top + height * 0.5
}

fn history_row_y(engine: &HimarkEngine, index: usize) -> Pt {
    changes_row_y(engine, index)
}

/// The height of the canvas's first row on a working-copy canvas —
/// the commit composer over an empty message box, as the canvas
/// lays it.
fn canvas_composer_band(engine: &HimarkEngine) -> Pt {
    ::canvas::changes_face::composer_band_height(engine.store(), &engine.ui_ctx())
}

/// The vertical center of a working-copy canvas's FIRST file band:
/// the window chrome, the summary strip, the commit composer, then
/// half the band.
fn canvas_band_y(engine: &HimarkEngine) -> Pt {
    let store = engine.store();
    editor::env::Themes::of(store)
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height
        + canvas_pill_strip(engine)
        + canvas_composer_band(engine)
        + ::canvas::diff_header::file_band_height(store) * 0.5
}

fn directory_location(path: &[&str]) -> editor::location::ResourceLocation {
    editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("test"),
        path.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

#[test]
fn keymap_backspace_edits_the_dock_speed_search() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![directory_location(&["project"])]));
    settle_into_session(&mut engine);
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    settle(&mut engine);

    let query = |engine: &HimarkEngine| -> Option<String> {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())?;
        let tree = entity
            .dock_panel()?
            .as_any()
            .downcast_ref::<filetree::SessionTreeView>()?;
        Some(tree.search_query())
    };

    for ch in ['p', 'r'] {
        assert!(
            !engine.key_down(window, u32::from(ch), 0),
            "a plain char stays unconsumed over the dock"
        );
        assert!(engine.text_input(window, &ch.to_string()));
    }
    assert_eq!(query(&engine).as_deref(), Some("pr"), "the query stands");

    assert!(
        engine.key_down(window, HIMARK_KEY_BACKSPACE, 0),
        "backspace resolves through the keymap"
    );
    assert_eq!(query(&engine).as_deref(), Some("p"), "the QUERY shrank");
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity");
    assert!(entity.dock_panel().is_some(), "the dock never closed");

    let _ = workbench_shell::test_driver::click(
        &mut engine,
        Pt(100.0),
        Pt(200.0),
        Pt(450.0),
        Pt(350.0),
    );
    settle(&mut engine);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(
            entity.dock_panel().is_some(),
            "a click outside keeps the split panel"
        );
    }
    assert_eq!(
        query(&engine).as_deref(),
        Some("p"),
        "the query still stands"
    );
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(4_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(5_000.0),
    );
    settle(&mut engine);
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity");
    assert!(entity.dock_panel().is_none(), "the toggle closed the dock");
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    assert_eq!(
        query(&engine).as_deref(),
        Some(""),
        "the discarded panel's search died with it"
    );
}

/// A chain of one-child directories shows as one row, and a
/// secondary press on a name of the row opens the menu of that
/// directory. The listings and the presses go the real roads.
#[test]
fn the_tree_pans_to_a_name_wider_than_the_dock() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let long = format!("{}.md", "a_long_name_".repeat(12));
    fs.write(
        &["project", "src", "main", "java", "App.java"],
        "class App {}",
    );
    fs.write(&["project", "src", "main", "java", &long], "# long");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let pass_time = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface, from: f64| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        for millis in [0.0, 1_000.0] {
            let _ = workbench_shell::test_driver::animate(
                engine,
                imba::anim::AnimationClock::from_millis(from + millis),
            );
        }
        settle(engine);
    };
    pass_time(&mut engine, &mut surface, 0.0);
    fn tree(engine: &HimarkEngine) -> &filetree::SessionTreeView {
        sole_entity(engine)
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .expect("the files tab is up")
    }
    for (row, count, x) in [(0, 2, Pt(20.0)), (1, 4, Pt(30.0))] {
        let row_y = tree_row_y(&engine, row);
        assert!(workbench_shell::test_driver::click(
            &mut engine,
            dock_x(x),
            row_y,
            Pt(450.0),
            Pt(350.0)
        ));
        settle_until(&mut engine, "the listing landed", |engine| {
            tree(engine).row_count() == count
        });
        pass_time(&mut engine, &mut surface, 2_000.0 * (row + 1) as f64);
    }
    assert_eq!(tree(&engine).row_label(1).as_deref(), Some("src/main/java"));

    // The x of the dock where a secondary press first names `main`:
    // a mark that moves with the rows.
    let row_y = tree_row_y(&engine, 1);
    let mut main_x = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        (0..150).map(|step| Pt(1.0 + step as f32)).find(|x| {
            let pressed = engine.secondary_down(window, dock_x(*x), row_y, 0);
            settle(engine);
            let named = pressed
                && tree(engine)
                    .menu_target()
                    .is_some_and(|target| target.name() == "main");
            let _ = engine.key_down(window, HIMARK_KEY_ESCAPE, 0);
            settle(engine);
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(350.0),
                gfx::Density(2.0),
            );
            named
        })
    };
    let before = main_x(&mut engine, &mut surface).expect("`main` is on the screen");

    assert!(
        workbench_shell::test_driver::pan_at(&mut engine, dock_x(Pt(50.0)), row_y, Pt(15.0)),
        "the tree takes a horizontal scroll"
    );
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    if let Some(path) = std::env::var_os("HIMARK_TEST_PNG") {
        std::fs::write(path, surface.encode_png()).expect("png");
    }
    let after = main_x(&mut engine, &mut surface).expect("`main` is on the screen");
    assert_eq!(after, before - Pt(15.0), "the rows moved left by the pan");

    // The pan stops at the end of the widest row.
    assert!(workbench_shell::test_driver::pan_at(
        &mut engine,
        dock_x(Pt(50.0)),
        row_y,
        Pt(100_000.0)
    ));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    assert!(
        !workbench_shell::test_driver::pan_at(&mut engine, dock_x(Pt(50.0)), row_y, Pt(25.0))
            || main_x(&mut engine, &mut surface).is_none(),
        "the pan passed the end of the content"
    );
}

#[test]
fn the_tree_shows_one_child_directories_in_one_row() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["project", "README.md"], "# readme");
    fs.write(
        &["project", "src", "main", "java", "App.java"],
        "class App {}",
    );
    fs.write(
        &["project", "src", "main", "java", "Util.java"],
        "class Util {}",
    );

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let pass_time = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface, from: f64| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        for millis in [0.0, 1_000.0] {
            let _ = workbench_shell::test_driver::animate(
                engine,
                imba::anim::AnimationClock::from_millis(from + millis),
            );
        }
        settle(engine);
    };
    pass_time(&mut engine, &mut surface, 0.0);
    fn tree(engine: &HimarkEngine) -> &filetree::SessionTreeView {
        sole_entity(engine)
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .expect("the files tab is up")
    }

    let row_y = tree_row_y(&engine, 0);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    settle_until(&mut engine, "the root listing landed", |engine| {
        tree(engine).row_count() == 3
    });
    pass_time(&mut engine, &mut surface, 2_000.0);

    // `src` holds only `main`, and `main` holds only `java`.
    let row_y = tree_row_y(&engine, 1);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(30.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    settle_until(&mut engine, "the chain reached its tail", |engine| {
        tree(engine).row_count() == 5
    });
    assert_eq!(tree(&engine).row_label(1).as_deref(), Some("src/main/java"));
    pass_time(&mut engine, &mut surface, 4_000.0);
    if let Some(path) = std::env::var_os("HIMARK_TEST_PNG") {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        std::fs::write(path, surface.encode_png()).expect("png");
    }

    // Walk the row with secondary presses: the menu target goes
    // through the members of the chain, left to right.
    let row_y = tree_row_y(&engine, 1);
    let mut targets: Vec<String> = Vec::new();
    for step in 0..100 {
        let x = dock_x(Pt(2.0 + step as f32 * 2.0));
        if engine.secondary_down(window, x, row_y, 0) {
            settle(&mut engine);
            let name = tree(&engine)
                .menu_target()
                .map(|target| target.name().to_owned())
                .unwrap_or_default();
            if targets.last() != Some(&name) {
                targets.push(name);
            }
            let _ = engine.key_down(window, HIMARK_KEY_ESCAPE, 0);
            settle(&mut engine);
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(350.0),
                gfx::Density(2.0),
            );
        }
    }
    assert_eq!(
        targets,
        vec!["java", "src", "java", "main", "java"],
        "the indent, a \"/\" and the row body are for the tail"
    );
    assert_eq!(
        tree(&engine).row_count(),
        5,
        "a secondary press folds no row, also in the indent"
    );
}

#[test]
fn the_workspace_tree_lists_lazily_and_opens_documents() {
    let (_host, mut engine, window, fs) = hosted_engine();

    fs.write(&["project", "README.md"], "# readme");
    fs.write(&["project", "src", "lib.rs"], "fn main() {}");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);

    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));

    settle_until(&mut engine, "the folder session opened", |engine| {
        let entity_id = engine.sole_window();
        let workspace = workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), entity_id)
                .expect("the window entity"),
        );
        !ahp_session::session::folders::session_folders(engine.store(), &workspace).is_empty()
    });
    let entity_id = engine.sole_window();
    let entity = workbench::window::Windows::window_ref(engine.store(), entity_id)
        .expect("the window entity");
    let workspace = workbench_shell::workspace::entity_session(&entity);
    assert!(
        workspace.names_session(),
        "the pick entered a session workspace"
    );
    let folders = ahp_session::session::folders::session_folders(engine.store(), &workspace);
    assert_eq!(
        folders
            .iter()
            .map(|folder| folder.path().to_vec())
            .collect::<Vec<_>>(),
        vec![fs.dir(&["project"]).path().to_vec()],
        "the session's working directory is the picked folder"
    );
    assert!(
        entity.plugin_modal().is_none(),
        "no overlay — the pick is silent"
    );

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);

    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    settle(&mut engine);

    let row_y = tree_row_y(&engine, 0);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0),
    );
    assert!(clicked, "the root row took the click");

    settle_until(&mut engine, "the root listing landed", |engine| {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        entity
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .is_some_and(|view| view.row_count() == 3)
    });

    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(2_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(3_000.0),
    );
    settle(&mut engine);

    let row_y = tree_row_y(&engine, 2);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0),
    );
    assert!(clicked, "the document row took the click");
    settle(&mut engine);
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity");
    assert!(
        entity.dock_panel().is_some(),
        "picking a document keeps the split panel"
    );

    let _ =
        workbench_shell::test_driver::click(&mut engine, Pt(75.0), Pt(150.0), Pt(450.0), Pt(350.0));
    settle(&mut engine);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(
            entity.dock_panel().is_some(),
            "a click outside keeps the split panel"
        );
    }
    settle_until(&mut engine, "the clicked document shows", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("readme"))
    });
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(4_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(5_000.0),
    );
    settle(&mut engine);
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity");
    assert!(entity.dock_panel().is_none(), "the toggle closed the dock");

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        let view = entity
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .expect("the tree is up");
        assert_eq!(view.row_count(), 3, "expansion survived the close");
        assert_eq!(view.selected_name().as_deref(), Some("README.md"));
        assert!(!view.reveal_pending());
    }

    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(6_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(6_500.0),
    );
    settle(&mut engine);
    let row_y = tree_row_y(&engine, 0);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0),
    );
    assert!(clicked, "the root row collapses");
    settle(&mut engine);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        let rows = entity
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .map(|view| view.row_count());
        assert_eq!(rows, Some(1), "the root folded shut");
    }
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(7_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(8_000.0),
    );
    settle(&mut engine);

    assert!(engine.perform_command_at(Some(window), "files.tree"));

    settle_until(&mut engine, "the reveal walked to the row", |engine| {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        entity
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .is_some_and(|view| {
                view.selected_name().as_deref() == Some("README.md") && !view.reveal_pending()
            })
    });
}

#[test]
fn the_docked_tree_follows_the_focused_document() {
    struct OpenAt(editor::location::ResourceLocation);
    impl himark::commands::HimarkCommand for OpenAt {
        fn id(&self) -> &'static str {
            "test.open-at"
        }
        fn name(&self) -> String {
            "Open".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let ui = ui;
            workbench_shell::workspace::open_locations(store, ui, window, &[self.0.clone()], fx);
        }
    }

    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["project", "README.md"], "# readme");
    fs.write(&["project", "src", "lib.rs"], "fn main() {}");
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);

    let entity_id = engine.sole_window();
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        entity_id,
        std::sync::Arc::new(OpenAt(fs.doc(&["project", "README.md"]))),
    )]));
    settle_until(&mut engine, "README opened", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("# readme"))
    });
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);

    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    settle(&mut engine);
    let tree_selection = |engine: &mut HimarkEngine| {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        entity
            .dock_panel()
            .and_then(|side| side.as_any().downcast_ref::<filetree::SessionTreeView>())
            .and_then(|view| view.selected_name())
    };
    settle_until(&mut engine, "the open-time reveal landed", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        tree_selection(engine).as_deref() == Some("README.md")
    });

    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        entity_id,
        std::sync::Arc::new(OpenAt(fs.doc(&["project", "src", "lib.rs"]))),
    )]));
    settle_until(&mut engine, "the tree followed the open", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        tree_selection(engine).as_deref() == Some("lib.rs")
    });

    assert!(engine.perform_command_at(Some(window), "navigation.back"));
    settle_until(&mut engine, "the tree followed the back-walk", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        tree_selection(engine).as_deref() == Some("README.md")
    });
}

#[test]
fn the_changes_view_lists_changes_and_opens_a_diff() {
    let (_host, mut engine, window, _fs) = hosted_engine();

    let dir = tempfile::tempdir().expect("tempdir");

    let root = dir.path().canonicalize().expect("canonical root");

    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "# readme\n\nold body\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first commit"]);
    std::fs::write(root.join("README.md"), "# readme\n\nnew body\n").unwrap();
    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments.clone(),
    );

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "changes.view"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );
    for ms in [0.0, 1_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
    }
    let rows = |engine: &HimarkEngine| {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window()).and_then(
            |entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            },
        )
    };
    settle_until(&mut engine, "the changed file landed", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        rows(engine).is_some_and(|rows| {
            rows.iter()
                .any(|(depth, label, pick)| *depth == 1 && label.starts_with("README.md") && *pick)
        })
    });
    let listed = rows(&engine).expect("the dock is up");
    assert_eq!(
        listed.len(),
        2,
        "the folder root and its one change: {listed:?}"
    );
    assert_eq!(listed[0].0, 0, "the workspace folder is the root row");
    assert!(
        listed[1].1.contains("+1 −1"),
        "the change dims carry the counts: {listed:?}"
    );

    let row_y = changes_row_y(&engine, 1);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(SPLIT_WIDTH, Pt(45.0)),
        row_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
    );
    assert!(clicked, "the file row took the click");
    settle(&mut engine);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(
            entity.dock_panel().is_some(),
            "picking a file keeps the split panel"
        );
    }

    // The file row reveals into the DIFF CANVAS now
    // (docs/editor/diff-canvas.md §6): rows populate from the adopted
    // changeset, the visible placeholder arms its off-thread build,
    // and the landing swaps in atomically.
    let canvas_probe = |engine: &HimarkEngine| {
        let mut shot = None;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                shot = Some(canvas.probe_rows(engine.store()));
            }
        });
        shot
    };
    settle_until(&mut engine, "the canvas row built its diff", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        canvas_probe(engine).is_some_and(|rows| {
            rows.iter().any(|(title, phase, _)| {
                title == "README.md" && *phase == canvas::canvas::RowPhase::Built
            })
        })
    });

    // The header's side-by-side button opens the standalone pane —
    // the old road, still reachable per file (the header BODY opens
    // the live file now). The working-copy canvas heads with the
    // commit composer, so the file header sits one band down.
    let pane_word_x = canvas_pane_button_x(&engine, SPLIT_WIDTH);
    let band_y = canvas_band_y(&engine);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        pane_word_x,
        band_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
    ));
    settle(&mut engine);

    let mut halves = None;
    settle_until(&mut engine, "the diff pane mounted", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(panel) = panel
                .as_any()
                .downcast_ref::<canvas::diff_pane::DiffPanelView>()
            {
                halves = Some(panel.halves(engine.store()));
            }
        });
        halves.is_some()
    });
    let (left, right) = halves.expect("the diff pane mounted");
    let left_doc = left.document();
    let right_doc = right.document();

    let pinned =
        documents::OpenDocuments::entity(engine.store(), engine.sole_documents(), left_doc)
            .expect("the before side registers");
    let pinned_location = pinned
        .location()
        .cloned()
        .expect("under its before-ref location");
    assert_eq!(pinned_location.name(), "README.md");
    assert!(
        changesview::hichanges::scoped(&pinned_location),
        "the location is the changeset before ref: {pinned_location:?}"
    );
    assert_eq!(
        pinned.saved_revision(),
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), left_doc)
            .expect("old document")
            .revision(),
        "born clean — never dirty at open"
    );

    let session_folder =
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .map(|entity| workbench_shell::workspace::entity_session(&entity))
            .and_then(|workspace| {
                ahp_session::session::folders::session_folders(engine.store(), &workspace)
                    .first()
                    .cloned()
            })
            .expect("the session folder");
    let new_side = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        session_folder.authority().clone(),
        {
            let mut segments = root_segments.clone();
            segments.push("README.md".to_owned());
            segments
        },
    );
    let registered =
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &new_side)
            .expect("the working-copy side registered as a real open");
    assert_eq!(registered, right_doc);

    let old_text = {
        let document = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            left_doc,
        )
        .expect("old document");
        let count = document.text().byte_count();
        document.text().view().byte_string(0, count)
    };
    assert!(
        old_text.contains("old body"),
        "the old side is HEAD's content: {old_text:?}"
    );

    let _ = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );

    for _ in 0..4 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
    }
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(10_000.0),
    );
    for _ in 0..2 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
    }
    for ms in [20_000.0, 20_008.3, 20_016.7, 20_025.0] {
        assert!(
            !workbench_shell::test_driver::animate(
                &mut engine,
                imba::anim::AnimationClock::from_millis(ms),
            ),
            "a settled diff pane must not answer the clock at {ms}ms"
        );
    }
    let quiet = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );
    assert!(
        !quiet,
        "a settled diff pane's paint reports no change — the display link can rest"
    );

    std::fs::write(
        root.join("README.md"),
        "# readme

new body
and another
",
    )
    .unwrap();
    // The per-repository REFRESH chip rides the root row, right
    // aligned — the press refetches THIS folder's changeset.
    let row_y = changes_row_y(&engine, 0);
    let refresh_x = changes_refresh_x(&engine, SPLIT_WIDTH);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        refresh_x,
        row_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT
    ));
    // The refetch is the ONLY road to the new counts: the host's
    // changeset watcher rides `.git/logs/HEAD`, which a working-tree
    // edit never touches. So a timeout here names the rows it saw —
    // a missed chip and a lost landing look the same from outside.
    let started = std::time::Instant::now();
    loop {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        let seen = rows(&engine);
        if seen.as_ref().is_some_and(|rows| {
            rows.iter()
                .any(|(_, label, _)| label.starts_with("README.md") && label.contains("+2"))
        }) {
            break;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "never settled: the refetch recomputed the counts; rows: {seen:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn stripes_take_the_changesets_old_text_as_base() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "# readme\n\nold body\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first commit"]);
    std::fs::write(root.join("README.md"), "# readme\n\nnew body\n").unwrap();
    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments.clone(),
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        {
            let mut segments = root_segments.clone();
            segments.push("README.md".to_owned());
            segments
        },
    );
    assert!(engine.host_picked(request, vec![file.clone()]));
    settle_until(&mut engine, "the working copy opened", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("new body"))
    });

    settle_until(&mut engine, "the stripes diff tracked", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, entity)| {
                entity
                    .location()
                    .is_some_and(|location| location.path() == file.path())
            })
            .and_then(|(document, _)| {
                documents::OpenDocuments::stripe_diff(
                    engine.store(),
                    engine.sole_documents(),
                    document,
                )
            })
            .is_some()
    });

    let base_text = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(_, entity)| {
            entity
                .location()
                .is_some_and(changesview::hichanges::scoped)
        })
        .map(|(document, _)| {
            let document = documents::OpenDocuments::document_ref(
                engine.store(),
                engine.sole_documents(),
                document,
            )
            .expect("the base document");
            let count = document.text().byte_count();
            document.text().view().byte_string(0, count)
        })
        .expect("a before-ref base registered");
    assert!(
        base_text.contains("old body"),
        "the stripes base is HEAD's content: {base_text:?}"
    );
}

#[test]
fn saving_stores_the_focused_document_to_its_location() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["notes.md"],
        "# notes",
    );

    assert!(engine.text_input(window, "x"));
    settle(&mut engine);
    assert!(engine.perform_command_at(Some(window), "file.save"));
    settle_until(&mut engine, "the save landed on disk", |engine| {
        let stored = fs
            .read(&["notes.md"])
            .is_some_and(|text| text.contains('x'));
        let clean = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, entity)| entity.name() == "notes.md")
            .is_some_and(|(id, entity)| {
                documents::OpenDocuments::document(engine.store(), engine.sole_documents(), id)
                    .is_some_and(|document| entity.saved_revision() == document.revision())
            });
        stored && clean
    });
}

#[test]
fn a_cancelled_pick_lands_and_opens_nothing() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    let before = engine.substring(
        window,
        HimarkRange {
            start: 0,
            length: u32::MAX,
        },
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);

    assert!(engine.host_picked(request, Vec::new()));
    settle(&mut engine);
    assert_eq!(
        engine.substring(
            window,
            HimarkRange {
                start: 0,
                length: u32::MAX
            }
        ),
        before
    );
}

#[test]
fn the_terminal_round_trip_shows_the_panel_over_a_live_session() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    assert!(engine.perform_command_at(Some(window), "terminal.open"));

    settle_until(&mut engine, "the terminal panel took the pane", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_none()
    });

    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let mut ink = |engine: &mut HimarkEngine| -> usize {
        let mut inked = 0usize;
        for _ in 0..200 {
            settle(engine);
            surface.canvas().clear(gfx::Color::WHITE);
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(350.0),
                gfx::Density(2.0),
            );
            let image = surface.snapshot();
            let pixels = &image;
            inked = 0;
            for y in 60..300 {
                for x in 20..880 {
                    let color: gfx::Color = pixels.get_color((x, y));
                    if color.r() < 200 || color.g() < 200 || color.b() < 200 {
                        inked += 1;
                    }
                }
            }
            if inked > 50 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        inked
    };
    let inked = ink(&mut engine);
    assert!(inked > 50, "the prompt painted: {inked} inked pixels");

    // A chat pane routes to the workbench's chat slot now — displace
    // the terminal with an ordinary document instead.
    assert!(engine.perform_command_at(Some(window), "workbench.new-document"));
    settle(&mut engine);
    let mut mounted = false;
    engine.for_each_plugin_panel(&mut |panel| {
        mounted |= panel.as_any().is::<::terminals::pane::TerminalView>();
    });
    assert!(!mounted, "the terminal handle dropped with the pane");
    assert_eq!(
        ahp_session::session::state::Hosts::state(engine.store(), &engine_session(&engine))
            .map(|state| terminals::Terminals::list(engine.store(), state.terminals()))
            .unwrap_or_default()
            .len(),
        1,
        "the PTY session survives in the state"
    );

    let state = workbench_shell::workspace::session_state(engine.store(), engine.sole_window())
        .expect("the window's state");
    let terminal = workbench_shell::pane_rows::mint_unfronted(engine.store(), &state, &[])
        .into_iter()
        .find(|widget| widget.as_any().is::<::terminals::pane::TerminalView>())
        .expect("the state lists the surviving terminal");
    assert!(engine.open_panel(engine.sole_window(), terminal));
    let inked = ink(&mut engine);
    assert!(
        inked > 50,
        "the remounted terminal painted: {inked} inked pixels"
    );

    assert!(engine.perform_command_at(Some(window), "workbench.close"));
    settle(&mut engine);
    let mut mounted = false;
    engine.for_each_plugin_panel(&mut |panel| {
        mounted |= panel.as_any().is::<::terminals::pane::TerminalView>();
    });
    assert!(!mounted, "the terminal panel closed");
}

#[test]
fn a_failed_spawn_lands_and_shows_no_panel() {
    let _guard = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var("HIMARK_HOST_HOME", dir.path());
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    let before = engine.substring(
        window,
        HimarkRange {
            start: 0,
            length: u32::MAX,
        },
    );

    assert!(engine.perform_command_at(Some(window), "terminal.open"));
    for _ in 0..40 {
        settle(&mut engine);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        engine.substring(
            window,
            HimarkRange {
                start: 0,
                length: u32::MAX
            }
        ),
        before,
        "the scratch stays — no panel over a dead backend"
    );
}

#[test]
fn hostless_engines_do_not_register_the_host_commands() {
    let _guard = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    std::env::set_var("HIMARK_HOST_HOME", dir.path());
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    assert!(!engine.perform_command_at(Some(window), "file.open"));
    assert!(engine.perform_command_at(Some(window), "terminal.open"));
}

#[test]
fn key_codes_map_only_known_keys() {
    assert!(map_key(HIMARK_KEY_BACKSPACE).is_some());
    assert!(map_key(HIMARK_KEY_ENTER).is_some());
    assert!(map_key(HIMARK_KEY_LEFT).is_some());
    assert!(map_key(HIMARK_KEY_RIGHT).is_some());
    assert!(map_key(HIMARK_KEY_UP).is_some());
    assert!(map_key(HIMARK_KEY_DOWN).is_some());
    assert!(map_key(HIMARK_KEY_ESCAPE).is_some());
    assert!(map_key(u32::MAX).is_none());
}

#[test]
fn scroll_gestures_break_on_touch_not_on_momentum() {
    // A fresh touch always starts a new gesture, so the scroller under
    // the pointer gets to re-claim the routing — even mid-flurry.
    assert!(scroll_gesture_boundary(
        HIMARK_SCROLL_PHASE_MAY_BEGIN,
        false
    ));
    assert!(scroll_gesture_boundary(HIMARK_SCROLL_PHASE_BEGAN, false));

    // Momentum belongs to the flick that spawned it: it must keep
    // scrolling the surface the flick claimed, wherever the pointer is.
    assert!(!scroll_gesture_boundary(
        HIMARK_SCROLL_PHASE_MOMENTUM_BEGAN,
        true
    ));
    assert!(!scroll_gesture_boundary(
        HIMARK_SCROLL_PHASE_MOMENTUM_CHANGED,
        true
    ));
    assert!(!scroll_gesture_boundary(
        HIMARK_SCROLL_PHASE_MOMENTUM_ENDED,
        true
    ));
    assert!(!scroll_gesture_boundary(HIMARK_SCROLL_PHASE_ENDED, true));

    // Phaseless wheels and bare `changed` streams (hosts that never send
    // a began) fall back to the pause heuristic, so an owner can never
    // wedge the routing forever.
    assert!(scroll_gesture_boundary(HIMARK_SCROLL_PHASE_NONE, true));
    assert!(!scroll_gesture_boundary(HIMARK_SCROLL_PHASE_NONE, false));
    assert!(scroll_gesture_boundary(HIMARK_SCROLL_PHASE_CHANGED, true));
    assert!(!scroll_gesture_boundary(HIMARK_SCROLL_PHASE_CHANGED, false));
}

#[test]
fn phased_scrolls_route_to_the_gesture_owner_per_window() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let a = WindowEngine::open_window(&mut engine);
    let b = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        a,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    let _ = engine.draw(
        b,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    open_demo_wall(&mut engine, a);
    open_demo_wall(&mut engine, b);
    for _ in 0..10 {
        settle(&mut engine);
        let _ = engine.draw(
            a,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        let _ = engine.draw(
            b,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
    }
    assert!(engine.perform_command_at(Some(a), "workbench.split-pane"));
    for _ in 0..10 {
        settle(&mut engine);
        let _ = engine.draw(
            a,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
    }
    let scroll = |engine: &mut HimarkEngine,
                  window: himark::bridge::ViewBridgeId,
                  x: Pt,
                  dy: Pt,
                  phase: u32| {
        engine.scroll_phased_at_time(
            window,
            x,
            Pt(200.0),
            Pt(0.0),
            dy,
            himark_plugins::scroll_phase(phase),
            0.0,
        )
    };
    let (left, right) = (Pt(137.5), Pt(412.5));

    // A zero-delta began is bookkeeping only: nothing may claim a fresh
    // gesture before its direction is known.
    assert!(!scroll(
        &mut engine,
        a,
        left,
        Pt(0.0),
        HIMARK_SCROLL_PHASE_BEGAN
    ));
    // The first real delta claims the left pane and scrolls it —
    // deltas coalesce now, so the claim lands at the flush.
    assert!(scroll(
        &mut engine,
        a,
        left,
        Pt(60.0),
        HIMARK_SCROLL_PHASE_CHANGED
    ));
    assert!(
        engine.flush_scroll(a),
        "the flushed delta claims the left pane and scrolls it"
    );
    assert!(!scroll(
        &mut engine,
        a,
        left,
        Pt(0.0),
        HIMARK_SCROLL_PHASE_ENDED
    ));
    assert!(scroll(
        &mut engine,
        a,
        left,
        Pt(20.0),
        HIMARK_SCROLL_PHASE_MOMENTUM_BEGAN
    ));

    // A touch beginning in ANOTHER window must not break this gesture.
    assert!(!scroll(
        &mut engine,
        b,
        left,
        Pt(0.0),
        HIMARK_SCROLL_PHASE_BEGAN
    ));

    // Momentum drifting over the right pane stays the left pane's: the
    // right pane must not claim it — the flush dispatches the drifted
    // deltas against the standing claim and they fall.
    assert!(scroll(
        &mut engine,
        a,
        right,
        Pt(20.0),
        HIMARK_SCROLL_PHASE_MOMENTUM_CHANGED
    ));
    assert!(
        !engine.flush_scroll(a),
        "the right pane refuses the owned gesture's drift"
    );
    assert!(!scroll(
        &mut engine,
        a,
        right,
        Pt(0.0),
        HIMARK_SCROLL_PHASE_MOMENTUM_ENDED
    ));

    // A fresh touch re-resolves from scratch: now the right pane scrolls.
    assert!(scroll(
        &mut engine,
        a,
        right,
        Pt(20.0),
        HIMARK_SCROLL_PHASE_BEGAN
    ));
}

#[test]
fn ffi_null_engine_calls_are_noops() {
    let bridge = himark_plugins::bridges::HimarkBridge { raw: 0 };
    unsafe {
        assert_eq!(himark_add_window(null_mut()).raw, 0);
        assert!(!himark_drain(null_mut()));
        let key = himark_plugins::bridges::himark_event_key_down(HIMARK_KEY_BACKSPACE, 0);
        assert!(!himark_plugins::bridges::himark_bridge_event(null_mut(), bridge, key).changed);
        himark_plugins::bridges::himark_event_release(key);
        assert!(!himark_animation_tick(null_mut(), 0.0));
        assert!(!himark_perform_command(
            null_mut(),
            bridge,
            c"workbench.split-pane".as_ptr(),
        ));
        assert!(!himark_has_text_focus(null_mut(), bridge));
        assert!(!himark_has_marked_text(null_mut(), bridge));
        assert!(!himark_unmark_text(null_mut(), bridge));
        assert!(!himark_marked_range(null_mut(), bridge, null_mut()));
        assert!(!himark_selected_range(null_mut(), bridge, null_mut()));
        assert!(!himark_first_rect(
            null_mut(),
            bridge,
            HimarkRange::default(),
            null_mut()
        ));
        assert_eq!(himark_char_index_at(null_mut(), bridge, 0.0, 0.0), -1);
        assert_eq!(
            himark_substring(null_mut(), bridge, HimarkRange::default(), null_mut(), 0),
            0
        );
        assert!(!himark_set_selected_range(
            null_mut(),
            bridge,
            HimarkRange::default()
        ));
        assert!(!himark_document_length(null_mut(), bridge, null_mut()));
        assert!(!himark_reveal_selection(null_mut(), bridge));
        assert_eq!(
            himark_selection_rects(null_mut(), bridge, HimarkRange::default(), null_mut(), 0),
            0
        );
    }
}

#[test]
fn registered_commands_dispatch_by_id() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);

    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    assert!(!engine.perform_command_at(Some(window), "no.such.command"));
    // search.view is capability-gated (it needs a seat serving
    // searchLocations); hicode's references e2e covers its dock.

    assert!(engine.perform_command_at(Some(window), "palette.toggle"));
    assert!(
        engine.plugin_modal().is_some(),
        "palette.toggle opened the palette modal"
    );
    assert!(engine.perform_command_at(Some(window), "palette.toggle"));
    assert!(engine.plugin_modal().is_none(), "and toggles it away");
}

#[test]
fn table_cell_typing_keeps_the_diff_aligned_through_the_engine() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1280, 860)).expect("surface");
    let draw = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(640.0),
            Pt(430.0),
            gfx::Density(2.0),
        );
    };

    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface, rounds: usize| {
        for _ in 0..rounds {
            engine.worker().run_pending();
            let _ = engine.drain();
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(640.0),
                Pt(430.0),
                gfx::Density(2.0),
            );
        }
    };

    let body = "| Feature | Status | Notes |\n| --- | --- | --- |\n| Persistent store | done | HAMT snapshots |\n| Effects | done | commands come home |\n\nA paragraph under the table long enough to wrap at the half width once or twice.\n\nAnother paragraph so the pair has body below the table as well.\n";
    assert!(engine.open_document(window, "left.md", body, false));
    assert!(engine.open_document(window, "right.md", body, false));
    pump(&mut engine, &mut surface, 8);
    assert!(engine.perform_command_at(Some(window), "diff.open"));
    pump(&mut engine, &mut surface, 20);

    let cell_focused = |engine: &HimarkEngine| {
        let info = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, info)| info.name() == "right.md")
            .expect("right open")
            .0;
        {
            let document = documents::OpenDocuments::document_ref(
                engine.store(),
                engine.sole_documents(),
                info,
            )
            .expect("document");
            document.editor_ids().any(|editor| {
                matches!(
                    document.focus(editor),
                    editor::editor_view::EditorFocus::Inlay(_)
                )
            })
        }
    };
    let mut focused = false;
    'probe: for y in [45, 60, 75, 90, 35] {
        for x in [360, 390, 425, 465, 510, 550] {
            let _ = engine.mouse_down(window, Pt(x as f32), Pt(y as f32), 0, 1);
            draw(&mut engine, &mut surface);
            if cell_focused(&engine) {
                focused = true;
                break 'probe;
            }
        }
    }
    assert!(focused, "a table cell took focus");

    let assert_aligned = |engine: &HimarkEngine, when: &str| {
        let mut checked = false;
        engine.for_each_plugin_panel(&mut |panel| {
            let Some(panel) = panel
                .as_any()
                .downcast_ref::<canvas::diff_pane::DiffPanelView>()
            else {
                return;
            };
            let diff_state = panel.diff_state(engine.store()).expect("settled");
            let diff = diff_state.diff();
            let (left, right) = panel.halves(engine.store());
            let sides = [left, right].map(|entity| {
                let document = documents::OpenDocuments::document_ref(
                    engine.store(),
                    engine.sole_documents(),
                    entity.document(),
                )
                .expect("document");
                let ranges = document.element_byte_ranges(entity.editor());
                let spacers = document.element_spacers(entity.editor());
                let heights: Vec<Pt> = document
                    .element_heights(entity.editor())
                    .into_iter()
                    .map(|(_, height)| height)
                    .collect();
                // The layout's vertical metric counts half points.
                const HALF_POINT: Pt = Pt(0.5);
                let mut tops = std::collections::HashMap::new();
                let mut y = 0f64;
                for ((range, spacer), height) in ranges.iter().zip(&spacers).zip(&heights) {
                    tops.insert(range.start, y + (*spacer / HALF_POINT) as f64);
                    y += (((*height + *spacer) / HALF_POINT) as f64).ceil();
                }
                (ranges, tops)
            });
            let (left_ranges, left_tops) = &sides[0];
            let (_, right_tops) = &sides[1];
            let mut aligned = 0;
            for range in left_ranges {
                let boundary = range.start;
                let mapped = diff.transform_offset(boundary, operation::operation::Bias::Right);
                if diff.transform_offset_back(mapped, operation::operation::Bias::Right) != boundary
                {
                    continue;
                }
                let (Some(left_top), Some(right_top)) =
                    (left_tops.get(&boundary), right_tops.get(&mapped))
                else {
                    continue;
                };
                aligned += 1;
                assert_eq!(
                    *left_top as i64, *right_top as i64,
                    "{when}: boundary {boundary}<->{mapped}"
                );
            }
            assert!(aligned > 0, "{when}: some boundaries must pair");
            checked = true;
        });
        assert!(checked, "{when}: the diff panel was inspected");
    };
    assert_aligned(&engine, "before typing");

    for (step, text) in ["grow the row plenty ", "grow it further still "]
        .iter()
        .enumerate()
    {
        assert!(engine.text_input(window, text));
        draw(&mut engine, &mut surface);
        assert_aligned(&engine, &format!("text step {step}, undrained"));
        pump(&mut engine, &mut surface, 6);
        assert_aligned(&engine, &format!("text step {step}, drained"));
    }
    for step in 0..3 {
        let _ = engine.key_down(window, HIMARK_KEY_ENTER, 0);
        draw(&mut engine, &mut surface);
        assert_aligned(&engine, &format!("enter step {step}, undrained"));
        pump(&mut engine, &mut surface, 6);
        assert_aligned(&engine, &format!("enter step {step}, drained"));
    }
}

#[test]
fn raw_string_conversion_validates_utf8_and_null_lengths() {
    unsafe {
        assert_eq!(str_from(null(), 0), Some(""));
        assert_eq!(str_from(null(), 1), None);

        let text = "hello";
        assert_eq!(
            str_from(text.as_ptr() as *const c_char, text.len()),
            Some(text)
        );

        let invalid = [0xff];
        assert_eq!(
            str_from(invalid.as_ptr() as *const c_char, invalid.len()),
            None
        );
    }
}

#[test]
fn external_edits_reach_documents_through_the_channel() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["watched.md"],
        "alpha\n",
    );

    settle_until(&mut engine, "the document channel went live", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|entity| {
                entity
                    .1
                    .location()
                    .is_some_and(|location| !documents::is_synthetic(location))
            })
            .is_some_and(|(id, entity)| {
                on_channel(engine, id)
            })
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["watched.md"], "alpha\nEXTERNAL\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("EXTERNAL"));
        if showing {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the external write never drove a re-fetch"
        );
    }
}

#[test]
fn an_external_edit_merges_into_unsaved_typing() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["merged.md"],
        "alpha\nbeta\n",
    );
    settle_until(&mut engine, "the document channel went live", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|entity| {
                entity
                    .1
                    .location()
                    .is_some_and(|location| !documents::is_synthetic(location))
            })
            .is_some_and(|(id, entity)| {
                on_channel(engine, id)
            })
    });

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "MINE "
    ));

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["merged.md"], "alpha\nEXTERNAL\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("MINE") && text.contains("EXTERNAL"));
        if showing {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the external change never merged into the dirty document"
        );
    }

    let (_, entity) = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|entity| entity.1.name() == "merged.md")
        .expect("the merged document");
    assert_ne!(
        entity.document().revision(),
        entity.saved_revision(),
        "the merge keeps the unsaved typing unsaved"
    );
}

#[test]
fn a_script_runs_reads_and_writes_over_the_real_host() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["plan.md"], "alpha");
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["walk.js"],
        "export default async function (himark) {\n\
         const plan = await himark.docs.model(\"plan.md\");\n\
         const end = plan.getFullModelRange();\n\
         await plan.applyEdits([{ range: { ...end, startLineNumber: end.endLineNumber, startColumn: end.endColumn }, text: \"-MORE\" }]);\n\
         await himark.docs.write(\"out.md\", \"made by script\");\n\
         await himark.docs.show(\"out.md\");\n\
         himark.log(\"ran\", plan.getLineContent(1));\n}\n",
    );
    assert!(
        engine.perform_command_at(Some(window), "script.run"),
        "the command reaches the focused script"
    );
    settle_until(&mut engine, "both writes reached the disk", |engine| {
        settle(engine);
        std::fs::read_to_string(fs.root.join("plan.md")).is_ok_and(|text| text == "alpha-MORE")
            && std::fs::read_to_string(fs.root.join("out.md"))
                .is_ok_and(|text| text == "made by script")
    });
    // `script.run` names a run by its document's whole path.
    let name = fs.doc(&["walk.js"]).path().join("/");
    let record = hiscript::plugin::ScriptRuns::of(engine.store(), &name).expect("the run's record");
    assert_eq!(record.error, None, "log: {:?}", record.log);
    assert_eq!(
        record.log.iter().map(|line| &**line).collect::<Vec<_>>(),
        ["ran alpha"],
        "the model is the text as it stood when it was read"
    );

    settle_until(&mut engine, "the generated file opened", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text == "made by script")
    });
}

#[test]
fn an_opened_mermaid_fence_renders_through_the_pipeline() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["diagram.md"],
        "# Doc\n\n```mermaid\nflowchart TD\n    Start --> Finish\n```\n\ntail\n",
    );
    assert!(
        editor::env::Enrichers::of(engine.store()).is_some_and(|passes| !passes.is_empty()),
        "the enrichment registry reached the store"
    );
    settle_until(&mut engine, "the diagram landed", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document
                    .all_inlays_in(0..len)
                    .iter()
                    .any(|interval| interval.inlay.view_as::<himermaid::MermaidView>().is_some())
            })
    });
}

#[test]
fn a_caret_move_lights_the_bracket_pair_in_an_opened_rust_file() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let source = "fn main() { let value = 1; }\n";
    open_picked(&mut engine, &_host.seat, window, &fs, &["code.rs"], source);
    let open = source.find('(').expect("opener") as u32;
    let close = source.find(')').expect("closer") as u32;

    for _ in 0..open {
        engine.key_down(window, HIMARK_KEY_RIGHT, 0);
    }
    settle_until(&mut engine, "the bracket pair lit", |engine| {
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                document.editor_ids().any(|editor| {
                    document
                        .enrichment_markup(
                            editor::enrich::EnricherId("ts-brace-match"),
                            Some(editor),
                        )
                        .is_some_and(|markup| {
                            document.markup_styled_ranges(markup)
                                == vec![open..open + 1, close..close + 1]
                        })
                })
            })
    });

    settle_until(&mut engine, "the identifier lit", |engine| {
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                document.editor_ids().any(|editor| {
                    document
                        .enrichment_markup(
                            editor::enrich::EnricherId("ts-occurrences"),
                            Some(editor),
                        )
                        .is_some_and(|markup| !document.markup_styled_ranges(markup).is_empty())
                })
            })
    });
}

#[test]
fn an_addressed_fence_embeds_a_sibling_file() {
    let ui = ::editor::test_document::test_ui();
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((1400, 800)).expect("surface");

    fs.write(
        &["sidecar.rs"],
        "fn sidecar() -> u32 {\n    let a_very_long_binding_name_to_force_wrapping_at_the_install_width_but_not_the_pane = \"0123456789012345678901234567890123456789012345678901234567890123456789\";\n    42\n}\n",
    );
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["page.md"],
        "# Page\n\n``` rust sidecar.rs\nplaceholder\n```\n",
    );
    settle_until(&mut engine, "the fence embedded the sibling", |engine| {
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document.all_inlays_in(0..len).iter().any(|interval| {
                    interval
                        .inlay
                        .view_as::<himarkdown::fence_embed::EmbedView>()
                        .is_some_and(|view| {
                            view.height() > Pt(5.0)
                                && documents::OpenDocuments::document_ref(
                                    store,
                                    view.documents(),
                                    view.document(),
                                )
                                .is_some_and(|target| {
                                    let text = target.text();
                                    text.byte_string(0, text.byte_count())
                                        .contains("fn sidecar")
                                })
                        })
                })
            })
    });

    for _ in 0..4 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(700.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }

    {
        let (host_id, inlay_key) =
            documents::OpenDocuments::list(engine.store(), engine.sole_documents())
                .into_iter()
                .find_map(|entity| {
                    let document = entity.1.document();
                    let len = document.text().byte_count() as u32;
                    let key = document.all_inlays_in(0..len).iter().find_map(|interval| {
                        interval
                            .inlay
                            .view_as::<himarkdown::fence_embed::EmbedView>()
                            .map(|_| interval.key)
                    })?;
                    Some((entity.0, key))
                })
                .expect("the embed inlay");
        let editor = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            host_id,
        )
        .and_then(|document| document.editor_ids().next())
        .expect("the host pane editor");
        let mut view =
            documents::entity_view::EditorIdView::new(engine.sole_documents(), host_id, editor);
        let mut batch = imba::effect::Batch::new();
        let _ = imba::View::perform(
            &mut view,
            &mut *engine.store_mut(),
            ::editor::test_document::test_ui(),
            editor::editor_view::EditorCommand::Inlay {
                key: inlay_key,
                command: imba::dyn_view::DynCommand::new(
                    editor::editor_view::EditorCommand::Viewport {
                        width: Pt(650.0),
                        top: Pt(0.0),
                        bottom: Pt(200.0),
                        anchor: 0,
                    },
                ),
            },
            &mut batch.effects(),
        );
    }
    let store = engine.store();
    let (reserved, live) = documents::OpenDocuments::list(store, engine.sole_documents())
        .into_iter()
        .find_map(|entity| {
            let document = entity.1.document();
            let len = document.text().byte_count() as u32;
            document.all_inlays_in(0..len).iter().find_map(|interval| {
                let view = interval
                    .inlay
                    .view_as::<himarkdown::fence_embed::EmbedView>()?;
                let target = documents::OpenDocuments::document_ref(
                    store,
                    view.documents(),
                    view.document(),
                )?;
                Some((view.height(), target.content_height(view.editor())))
            })
        })
        .expect("the embed after the resize");
    let at_install_width = editor::editor_view::EditorView::complete(
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .find(|entity| {
                entity
                    .1
                    .location()
                    .is_some_and(|location| location.name() == "sidecar.rs")
            })
            .expect("target")
            .1
            .document()
            .clone(),
        Pt(360.0),
        store,
        &ui,
        &editor::env::Themes::of(store),
    )
    .content_height();
    assert!(
        (reserved - live).abs() < Pt(0.5),
        "the reserved height follows the live layout: reserved={reserved} live={live}"
    );
    assert!(
        live < at_install_width - Pt(0.5),
        "the resize actually re-wrapped shorter (the oracle bites): live={live} at720={at_install_width}"
    );
}

#[test]
fn opening_the_embedded_file_in_a_pane_dedups_and_survives() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["sidecar.rs"], "fn sidecar() -> u32 {\n    42\n}\n");
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["page.md"],
        "# Page\n\n``` rust sidecar.rs\nplaceholder\n```\n",
    );
    settle_until(&mut engine, "the fence embedded the sibling", |engine| {
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document.all_inlays_in(0..len).iter().any(|interval| {
                    interval
                        .inlay
                        .view_as::<himarkdown::fence_embed::EmbedView>()
                        .is_some()
                })
            })
    });

    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["sidecar.rs"],
        "fn sidecar() -> u32 {\n    42\n}\n",
    );

    assert!(engine.text_input(window, "X"));
    settle(&mut engine);
    let store = engine.store();
    let shared: Vec<_> = documents::OpenDocuments::list(store, engine.sole_documents())
        .into_iter()
        .filter(|entity| {
            entity
                .1
                .location()
                .is_some_and(|location| location.name() == "sidecar.rs")
        })
        .collect();
    assert_eq!(
        shared.len(),
        1,
        "ONE registered document serves the pane and the embed"
    );
}

#[test]
fn splitting_and_opening_the_embedded_file_survives() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    fs.write(&["sidecar.rs"], "fn sidecar() -> u32 {\n    42\n}\n");
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["page.md"],
        "# Page\n\n``` rust sidecar.rs\nplaceholder\n```\n",
    );
    settle_until(&mut engine, "the fence embedded the sibling", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document.all_inlays_in(0..len).iter().any(|interval| {
                    interval
                        .inlay
                        .view_as::<himarkdown::fence_embed::EmbedView>()
                        .is_some()
                })
            })
    });
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    assert!(engine.perform_command_at(Some(window), "workbench.split-pane"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["sidecar.rs"],
        "fn sidecar() -> u32 {\n    42\n}\n",
    );

    for _ in 0..3 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }

    assert!(engine.text_input(window, "X"));
    for _ in 0..3 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
}

#[test]
fn a_line_window_embed_is_bounded_and_survives_the_split_gauntlet() {
    let ui = ::editor::test_document::test_ui();
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let body = "fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\nfn five() {}\n";
    fs.write(&["sidecar.rs"], body);
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["page.md"],
        "# Page\n\n``` rust sidecar.rs#L2-3\nplaceholder\n```\n",
    );
    let mut probe: Option<(Pt, Option<std::ops::Range<u32>>, String)> = None;
    settle_until(&mut engine, "the windowed embed landed", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let store = engine.store();
        probe = documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .find_map(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document.all_inlays_in(0..len).iter().find_map(|interval| {
                    let view = interval
                        .inlay
                        .view_as::<himarkdown::fence_embed::EmbedView>()?;
                    let target = documents::OpenDocuments::document_ref(
                        store,
                        view.documents(),
                        view.document(),
                    )?;
                    let window_range = Some(target.window(view.editor()));
                    let text = target.text();
                    Some((
                        view.height(),
                        window_range,
                        text.byte_string(0, text.byte_count()),
                    ))
                })
            });
        probe.is_some()
    });
    let (height, window_range, target_text) = probe.expect("the embed probe");

    let start = target_text.find("fn two").expect("line 2") as u32;
    let end = (target_text.find("fn three").expect("line 3") + "fn three() {}".len()) as u32;
    assert_eq!(
        window_range,
        Some(start..end),
        "the mounted editor is BOUNDED to the #L2-3 byte window"
    );

    let whole = {
        let store = engine.store();
        let target = documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .find(|entity| {
                entity
                    .1
                    .location()
                    .is_some_and(|location| location.name() == "sidecar.rs")
            })
            .expect("the target document");
        editor::editor_view::EditorView::complete(
            target.1.document().clone(),
            Pt(360.0),
            store,
            &ui,
            &editor::env::Themes::of(store),
        )
        .content_height()
    };
    assert!(
        height > Pt(5.0) && height < whole * 0.7,
        "a two-line window measures two lines, not the file: window={height} whole={whole}"
    );

    assert!(engine.perform_command_at(Some(window), "workbench.split-pane"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    open_picked(&mut engine, &_host.seat, window, &fs, &["sidecar.rs"], body);
    for _ in 0..3 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
    assert!(engine.text_input(window, "X"));
    for _ in 0..3 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
    let store = engine.store();
    let sidecars = documents::OpenDocuments::list(store, engine.sole_documents())
        .into_iter()
        .filter(|entity| {
            entity
                .1
                .location()
                .is_some_and(|location| location.name() == "sidecar.rs")
        })
        .count();
    assert_eq!(sidecars, 1, "one shared document, pane and embed alike");
}

#[test]
fn saving_a_scratch_runs_save_as_and_re_points() {
    let (_host, mut engine, window, fs) = hosted_engine();

    assert!(engine.text_input(window, "hello scratch"));

    assert!(engine.perform_command_at(Some(window), "file.save"));
    settle(&mut engine);
    let (request, suggested) = save_pick_request(&mut engine, &_host.seat);
    assert_eq!(suggested, "scratch.md", "the scratch suggests its name");

    let picked = fs.doc(&["notes", "kept.md"]);
    assert!(engine.host_picked_folder(request, Some(picked.clone())));
    settle_until(&mut engine, "the save-as stored and re-pointed", |engine| {
        fs.read(&["notes", "kept.md"]).as_deref() == Some("hello scratch")
            && documents::OpenDocuments::list(engine.store(), engine.sole_documents())
                .into_iter()
                .find(|(_, entity)| entity.name() == "kept.md")
                .is_some_and(|(_, entity)| {
                    entity.location() == Some(&picked)
                        && entity.saved_revision() == entity.document().revision()
                })
    });
    assert!(
        ahp_session::session::state::Hosts::state(engine.store(), &engine_session(&engine))
            .map(|state| recents::RecentLocations::list(engine.store(), state.recents()))
            .unwrap_or_default()
            .contains(&picked),
        "the recents follow the re-point"
    );
}

/// A scratch saved over a file that exists: the scratch's text wins
/// (nothing of the old file is loaded into it), and from the store on
/// the document is the document of that file — it stands on a channel
/// and follows what others write.
#[test]
fn a_scratch_saved_over_a_file_becomes_the_document_of_that_file() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["notes", "kept.md"], "the old file\nwith two lines\n");

    assert!(engine.text_input(window, "hello scratch"));
    assert!(engine.perform_command_at(Some(window), "file.save"));
    settle(&mut engine);
    let (request, _) = save_pick_request(&mut engine, &_host.seat);
    let picked = fs.doc(&["notes", "kept.md"]);
    assert!(engine.host_picked_folder(request, Some(picked.clone())));

    let kept = |engine: &HimarkEngine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, entity)| entity.location() == Some(&picked))
            .map(|(id, _)| id)
    };
    let text_of = |engine: &HimarkEngine, id| {
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), id).map(
            |document| {
                let mut view = document.text().view();
                let end = view.byte_count().min(u32::MAX as usize) as u32;
                view.substring(0..end)
            },
        )
    };
    settle_until(&mut engine, "the stored scratch took a channel", |engine| {
        fs.read(&["notes", "kept.md"]).as_deref() == Some("hello scratch")
            && kept(engine).is_some_and(|id| on_channel(engine, id))
    });
    let id = kept(&engine).expect("the re-pointed document");
    assert_eq!(
        text_of(&engine, id).as_deref(),
        Some("hello scratch"),
        "nothing of the file that was there came into the document"
    );
    let entity = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(entry, _)| *entry == id)
        .map(|(_, entity)| entity)
        .expect("listed");
    assert_eq!(
        entity.saved_revision(),
        entity.document().revision(),
        "taking the channel left the document saved"
    );

    fs.write(&["notes", "kept.md"], "hello scratch\nand an agent\n");
    settle_until(&mut engine, "the file's change arrived", |engine| {
        text_of(engine, id).as_deref() == Some("hello scratch\nand an agent\n")
    });
}

#[test]
fn typing_multibyte_text_survives_the_worker() {
    let (_lock, mut engine, window, _fs) = hosted_engine();
    settle(&mut engine);
    for chunk in ["привет", " мир", "\n", "ещё строка", "й", "ё"] {
        assert!(engine.text_input(window, chunk));
        settle(&mut engine);
    }
    let text = engine
        .substring(
            window,
            HimarkRange {
                start: 0,
                length: u32::MAX,
            },
        )
        .expect("the scratch");
    assert!(text.contains("привет мир"), "typed: {text:?}");
}

#[test]
fn taps_below_the_content_never_abort() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    settle(&mut engine);
    for x in [1.5_f32, 6.0, 12.0, 20.0, 30.0, 45.0, 150.0] {
        for y in [200.0_f32, 275.0, 345.0] {
            let _ = engine.mouse_down(window, Pt(x), Pt(y), 0, 1);
            let _ = engine.mouse_up(window, Pt(x), Pt(y));
        }
    }
    settle(&mut engine);
}

#[test]
fn a_one_sided_diff_goes_quiet() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "# readme\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first commit"]);

    std::fs::write(root.join("fresh.json"), "brand new\n").unwrap();
    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments.clone(),
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        {
            let mut segments = root_segments.clone();
            segments.push("fresh.json".to_owned());
            segments
        },
    );
    assert!(engine.host_picked(request, vec![file]));
    settle_until(&mut engine, "the working copy opened", |engine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("brand new"))
    });

    assert!(engine.perform_command_at(Some(window), "changes.view"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );
    for ms in [0.0, 1_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
    }
    settle_until(&mut engine, "the untracked row landed", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            })
            .is_some_and(|rows| {
                rows.iter().any(|(depth, label, pick)| {
                    *depth == 1 && label.starts_with("fresh.json") && *pick
                })
            })
    });

    let row_y = changes_row_y(&engine, 1);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(SPLIT_WIDTH, Pt(45.0)),
        row_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT
    ));
    // The file row reveals into the canvas; the one-sided build
    // (empty old side) must land like any other.
    settle_until(&mut engine, "the one-sided canvas row built", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        let mut built = false;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                built = canvas
                    .probe_rows(engine.store())
                    .iter()
                    .any(|(title, phase, _)| {
                        title == "fresh.json" && *phase == canvas::canvas::RowPhase::Built
                    });
            }
        });
        built
    });

    // The band's "Open source" word opens the live file in an
    // ordinary pane (the NAME folds the file now). The composer
    // banner heads the canvas; the band sits below it.
    let header_y = canvas_band_y(&engine);
    let source_x = canvas_source_button_x(&engine, SPLIT_WIDTH);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        source_x,
        header_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
    ));
    settle_until(&mut engine, "the header click opened the file", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("brand new"))
    });

    // Clicking the changes row again REUSES the store-held canvas —
    // the fresh view references it, so the diff stands ALREADY BUILT
    // with no placeholder frame and no rebuild.
    let row_y = changes_row_y(&engine, 1);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(SPLIT_WIDTH, Pt(45.0)),
        row_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT
    ));
    {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        let mut built = false;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                built |= canvas
                    .probe_rows(engine.store())
                    .iter()
                    .any(|(title, phase, _)| {
                        title == "fresh.json" && *phase == canvas::canvas::RowPhase::Built
                    });
            }
        });
        assert!(built, "the reused canvas is built on its FIRST frame");
    }
    settle(&mut engine);

    // The header's side-by-side BUTTON opens the standalone pane; the
    // QUIET guarantee below is the pane's.
    let pane_word_x = canvas_pane_button_x(&engine, SPLIT_WIDTH);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        pane_word_x,
        header_y,
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
    ));
    settle_until(&mut engine, "the one-sided diff pane mounted", |engine| {
        let mut paint = gfx_raster::raster_tuple(SPLIT_SURFACE).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
        let mut mounted = false;
        engine.for_each_plugin_panel(&mut |panel| {
            mounted |= panel.as_any().is::<canvas::diff_pane::DiffPanelView>();
        });
        mounted
    });

    for _ in 0..4 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
    }
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(10_000.0),
    );
    for _ in 0..2 {
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            SPLIT_WIDTH,
            SPLIT_HEIGHT,
            gfx::Density(2.0),
        );
    }
    for ms in [20_000.0, 20_008.3, 20_016.7, 20_025.0] {
        assert!(
            !workbench_shell::test_driver::animate(
                &mut engine,
                imba::anim::AnimationClock::from_millis(ms),
            ),
            "a settled one-sided diff must not answer the clock at {ms}ms"
        );
    }
    let quiet = engine.draw(
        window,
        &surface.canvas(),
        SPLIT_WIDTH,
        SPLIT_HEIGHT,
        gfx::Density(2.0),
    );
    assert!(!quiet, "a settled one-sided diff paints quiet");
}

#[test]
fn a_rolled_away_drawer_leaves_and_goes_silent() {
    let (_host, mut engine, window, _fs) = hosted_engine();
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    let mut now = 0.0_f64;
    let tick = |engine: &mut HimarkEngine, now: &mut f64| -> bool {
        *now += 8.3;
        workbench_shell::test_driver::animate(engine, imba::anim::AnimationClock::from_millis(*now))
    };
    for _ in 0..60 {
        let _ = tick(&mut engine, &mut now);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
    }
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(entity.dock_panel().is_some(), "the dock is up");
    }

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    for _ in 0..120 {
        let _ = tick(&mut engine, &mut now);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(
            entity.dock_panel().is_none(),
            "a closed dock actually leaves — it must not stay mounted invisibly"
        );
    }
    let mut answered = 0;
    for _ in 0..8 {
        if tick(&mut engine, &mut now) {
            answered += 1;
        }
    }
    assert_eq!(answered, 0, "the clock is silent after the dock left");
}

struct StubNewSession {
    server: ahp_wire::client::HostId,
    directory: String,
}

impl himark::commands::HimarkCommand for StubNewSession {
    fn id(&self) -> &'static str {
        "test.stub-new-session"
    }
    fn name(&self) -> String {
        "Stub New Session".to_owned()
    }
    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
            return;
        };
        let Some(seat) = ahp_wire::client::Servers::client(store, self.server) else {
            return;
        };
        let server = self.server;
        let _ = fx.push(
            imba::effect::AnyEffect::new(ahp_wire::effects::CreateSessionEffect {
                options: ahp_wire::client::SessionOptions::default(),
                client: seat.session.clone(),
                working_directories: vec![self.directory.clone()],
            })
            .map(move |result| {
                workbench_shell::shell::windowed(
                    window,
                    std::sync::Arc::new(
                        workbench_shell::higent::open_session::OpenCreatedSession {
                            server,
                            open_chat: true,
                            initial_prompt: None,
                            result,
                        },
                    ),
                )
            }),
        );
    }
}

struct LaunchProbe {
    launch: Box<dyn Fn(workbench::window::WindowId, &mut himark::app::AppFx<'_>) + Send + Sync>,
}

impl himark::commands::HimarkCommand for LaunchProbe {
    fn id(&self) -> &'static str {
        "test.launch-probe"
    }
    fn name(&self) -> String {
        "Launch Probe".to_owned()
    }
    fn perform(
        &self,
        _store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        bound: &imba::focus::Bindings,
        fx: &mut himark::app::AppFx<'_>,
    ) {
        let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
            return;
        };
        (self.launch)(window, fx);
    }
}

struct FillProbe<T: Send + Sync + 'static> {
    slot: std::sync::Arc<std::sync::Mutex<Option<T>>>,
    value: std::sync::Mutex<Option<T>>,
}

impl<T: Send + Sync + 'static> himark::commands::HimarkCommand for FillProbe<T> {
    fn id(&self) -> &'static str {
        "test.fill-probe"
    }
    fn name(&self) -> String {
        "Fill Probe".to_owned()
    }
    fn perform(
        &self,
        _store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        _bound: &imba::focus::Bindings,
        _fx: &mut himark::app::AppFx<'_>,
    ) {
        *self.slot.lock().expect("probe slot") = self.value.lock().expect("probe value").take();
    }
}

macro_rules! fs_probe {
    ($name:ident, $effect:ty, $result:ty, $build:expr) => {
        fn $name(
            engine: &mut HimarkEngine,
            surface: &mut gfx_raster::Surface,
            window: himark::bridge::ViewBridgeId,
            location: editor::location::ResourceLocation,
        ) -> Option<$result> {
            let slot: std::sync::Arc<std::sync::Mutex<Option<$result>>> =
                std::sync::Arc::new(std::sync::Mutex::new(None));
            let filled = std::sync::Arc::clone(&slot);
            let id = engine.sole_window();
            engine.perform_batch(vec![workbench_shell::shell::windowed(
                id,
                std::sync::Arc::new(LaunchProbe {
                    launch: Box::new(move |window, fx| {
                        let filled = std::sync::Arc::clone(&filled);
                        #[allow(clippy::redundant_closure_call)]
                        let effect: $effect = ($build)(&location);
                        let _ = fx.push(imba::effect::AnyEffect::new(effect).map(move |result| {
                            workbench_shell::shell::windowed(
                                window,
                                std::sync::Arc::new(FillProbe {
                                    slot: std::sync::Arc::clone(&filled),
                                    value: std::sync::Mutex::new(Some(result)),
                                }),
                            )
                        }));
                    }),
                }),
            )]);

            for _ in 0..40 {
                let _ = engine.draw(
                    window,
                    &surface.canvas(),
                    Pt(550.0),
                    Pt(400.0),
                    gfx::Density(2.0),
                );
                settle(engine);
                if slot.lock().expect("probe slot").is_some() {
                    break;
                }
            }
            let answer = slot.lock().expect("probe slot").take();
            answer
        }
    };
}

fs_probe!(
    probe_fetch,
    documents::FetchDocumentEffect,
    Option<String>,
    |location: &editor::location::ResourceLocation| documents::FetchDocumentEffect {
        location: location.clone(),
    }
);

fn drawer_panel(engine: &HimarkEngine) -> Option<&ahp_session::session::drawer::AgentsPanel> {
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())?;
    entity
        .side_panel()?
        .as_any()
        .downcast_ref::<ahp_session::session::drawer::AgentsPanel>()
}

fn drawer_rows(engine: &HimarkEngine) -> Option<Vec<(String, usize)>> {
    Some(drawer_panel(engine)?.rows())
}

/// The heading of the first CONNECTED host — the line whose trailing
/// word is "New session" and whose activation starts one. (A
/// connected host wears the machine's name the handshake answered,
/// not the label it registered under.)
fn host_plus_row(engine: &HimarkEngine) -> Option<usize> {
    drawer_panel(engine)?
        .lines()
        .iter()
        .position(|(_, _, trail)| trail == "New session")
}

/// How many hosts stand connected in the drawer.
fn connected_hosts(engine: &HimarkEngine) -> usize {
    drawer_panel(engine)
        .map(|panel| {
            panel
                .lines()
                .iter()
                .filter(|(_, _, trail)| trail == "New session")
                .count()
        })
        .unwrap_or(0)
}

/// The session the engine's sole window is working in — the owner a
/// test names when it reaches session-addressed state.
fn engine_session(engine: &HimarkEngine) -> ahp_wire::SessionId {
    workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    )
}

fn shown_chat(engine: &HimarkEngine) -> Option<ahp_chat::chat::ChatPanel> {
    let mut address = None;
    engine.for_each_plugin_panel(&mut |panel| {
        if let Some(pane) = panel.as_any().downcast_ref::<ahp_chat::chats::ChatPane>() {
            address = Some((pane.chats(), pane.chat().clone()));
        }
    });
    let (chats, uri) = address?;
    ahp_chat::chats::Chats::chat(engine.store(), chats, &uri)
}

fn chat_transcript(engine: &HimarkEngine) -> Option<Vec<(String, Vec<(String, String)>)>> {
    shown_chat(engine).map(|chat| chat.transcript())
}

fn pick_drawer_row(engine: &mut HimarkEngine, index: usize) {
    // Home first: a fresh drawer has NO cursor (nothing seeds it),
    // and a walk counted from nowhere lands one row short — Home
    // pins row 0, the Downs count from there.
    let _ = workbench_shell::test_driver::key(
        engine,
        imba::event::Key::Home,
        imba::event::Modifiers::default(),
    );
    for _ in 0..index {
        let _ = workbench_shell::test_driver::key(
            engine,
            imba::event::Key::Down,
            imba::event::Modifiers::default(),
        );
    }
    let _ = workbench_shell::test_driver::key(
        engine,
        imba::event::Key::Enter,
        imba::event::Modifiers::default(),
    );
}

fn block_on_seat<T>(mut future: ahp_wire::client::ClientFuture<T>) -> T {
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    fn noop_raw() -> RawWaker {
        fn clone(_: *const ()) -> RawWaker {
            noop_raw()
        }
        fn noop(_: *const ()) {}
        RawWaker::new(
            std::ptr::null(),
            &RawWakerVTable::new(clone, noop, noop, noop),
        )
    }
    let waker = unsafe { Waker::from_raw(noop_raw()) };
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,

            Poll::Pending => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
}

#[test]
#[ignore = "needs a running agent host and a claude.ai login; spends a real prompt"]
fn real_claude_answers_through_the_agent_host() {
    std::env::remove_var("HIMARK_AHP_URL");
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface, seconds: u64| {
        for _ in 0..seconds * 4 {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    };

    let servers = ahp_wire::client::Servers::list(engine.store());
    let vscode = servers[0];
    let repo = std::env::current_dir().expect("cwd");
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", repo.to_string_lossy()),
            })
        }),
    );

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut waited = 0;
    loop {
        pump(&mut engine, &mut surface, 1);
        let rows = drawer_rows(&engine).expect("the drawer is up");
        if host_plus_row(&engine).is_some()
            && !rows.iter().any(|(label, _)| label.contains("connecting…"))
        {
            println!("drawer: {rows:?}");
            break;
        }
        waited += 1;
        assert!(waited < 30, "the live host never connected: {rows:?}");
    }

    // The LAST connected heading is the live host's (the inert seats
    // registered before it never connect).
    let plus = drawer_panel(&engine)
        .expect("the drawer is up")
        .lines()
        .iter()
        .rposition(|(_, _, trail)| trail == "New session")
        .expect("the host heading");
    pick_drawer_row(&mut engine, plus);

    let chat_ready =
        |engine: &HimarkEngine| -> bool { shown_chat(engine).is_some_and(|chat| chat.ready()) };
    let mut waited = 0;
    while !chat_ready(&engine) && waited < 30 {
        pump(&mut engine, &mut surface, 1);
        waited += 1;
    }
    assert!(chat_ready(&engine), "the real chat subscribed");
    let rows = chat_transcript(&engine).expect("the real chat panel mounted");
    println!("mounted; rows: {}", rows.len());
    let store = engine.store();
    let entity =
        workbench::window::Windows::window_ref(store, engine.sole_window()).expect("window");
    let key = ahp_session::session::agents::Agents::live_session(
        store,
        &workbench_shell::workspace::entity_session(&entity),
    )
    .expect("the session bound its workspace");
    assert_eq!(key.host, vscode);
    println!("session: {}", key.session);

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "Reply with the single word OK and nothing else."
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );

    let mut answered = false;
    for _ in 0..120 {
        pump(&mut engine, &mut surface, 1);
        if let Some(rows) = chat_transcript(&engine) {
            if let Some((_, cells)) = rows.last() {
                let done = cells
                    .iter()
                    .any(|(kind, text)| kind == "Agent" && text.contains("OK"));
                if done {
                    answered = true;
                    break;
                }
            }
        }
    }
    let rows = chat_transcript(&engine).expect("still mounted");
    println!("final turn: {:?}", rows.last());
    assert!(answered, "real Claude's OK streamed into the transcript");
}

#[test]
#[ignore = "needs a running agent host"]
fn the_wire_serves_a_session_filesystem() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    std::env::remove_var("HIMARK_AHP_URL");
    let root = "/tmp/ahp-fs-live";
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).expect("probe dir");
    std::fs::write(format!("{root}/seeded.txt"), "seeded on disk\n").expect("seed");

    let wire = std::sync::Arc::new(ahp_wire::wire::WireHost::new(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
    ));
    let session = block_on_seat(wire.create_session(
        vec![format!("file://{root}")],
        ahp_wire::client::SessionOptions::default(),
    ))
    .expect("createSession");
    println!("session: {session}");

    let listed = block_on_seat(
        wire.resource_list(ahp_wire::client::ResourceUri::new(format!("file://{root}"))),
    )
    .expect("resourceList answers");
    println!("listed: {listed:?}");
    assert!(listed
        .iter()
        .any(|(name, dir)| name == "seeded.txt" && !dir));

    let read = block_on_seat(
        wire.resource_read(ahp_wire::client::ResourceUri::new(format!(
            "file://{root}/seeded.txt"
        ))),
    )
    .expect("resourceRead answers");
    assert_eq!(read, "seeded on disk\n");

    assert!(block_on_seat(wire.resource_write(
        ahp_wire::client::ResourceUri::new(format!("file://{root}/written.txt")),
        "written over the wire\n".to_owned(),
    )));
    assert_eq!(
        std::fs::read_to_string(format!("{root}/written.txt")).expect("on disk"),
        "written over the wire\n",
        "the write reached the server's filesystem"
    );

    let fired = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&fired);
    let handle = block_on_seat(wire.resource_watch(
        ahp_wire::client::ResourceUri::new(format!("file://{root}")),
        std::sync::Arc::new(move |_event| {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
    ))
    .expect("createResourceWatch answers");
    std::fs::write(format!("{root}/touched.txt"), "poke\n").expect("touch");
    let mut waited = 0;
    while fired.load(Ordering::Relaxed) == 0 && waited < 100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        waited += 1;
    }
    assert!(
        fired.load(Ordering::Relaxed) > 0,
        "the watch delivered within 10s"
    );

    block_on_seat(wire.resource_unwatch(handle));
    block_on_seat(wire.dispose_session(session)).expect("dispose");
    let _ = std::fs::remove_dir_all(root);
}

struct SpawnedHost {
    child: std::process::Child,
    socket: std::path::PathBuf,
}

impl Drop for SpawnedHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Re-exec entry point for `spawn_host_inner`: it launches THIS
/// freshly-built test binary with `--ignored --exact
/// tests::agent_host_subprocess` and `HIMARK_TEST_AGENT_HOST=1`, so
/// the agent host under test is always current host code — there is
/// no separate `himark-agent-host` binary to rebuild and forget. A
/// plain `--ignored` run without the env is a no-op.
#[test]
#[ignore = "internal re-exec entry point (spawn_host_inner)"]
fn agent_host_subprocess() {
    if std::env::var_os("HIMARK_TEST_AGENT_HOST").is_none() {
        return;
    }
    let socket = std::env::var_os("HIMARK_TEST_AGENT_HOST_SOCKET").map(std::path::PathBuf::from);
    let http = std::env::var("HIMARK_TEST_AGENT_HOST_HTTP").ok();
    let web_root =
        std::env::var_os("HIMARK_TEST_AGENT_HOST_WEB_ROOT").map(std::path::PathBuf::from);
    let code = agent_host::run_with(socket.as_deref(), http.as_deref(), web_root.as_deref());
    std::process::exit(code);
}

fn spawn_host(dir: &std::path::Path, claude_binary: &str) -> SpawnedHost {
    spawn_host_with_args(dir, claude_binary, &[])
}

fn spawn_host_with_args(dir: &std::path::Path, claude_binary: &str, args: &[&str]) -> SpawnedHost {
    let spawned = spawn_host_inner(dir, claude_binary, true, args);
    spawned
}

fn spawn_host_with_env(dir: &std::path::Path, claude_binary: &str, clean: bool) -> SpawnedHost {
    spawn_host_inner(dir, claude_binary, clean, &[])
}

fn spawn_host_inner(
    dir: &std::path::Path,
    claude_binary: &str,
    clean: bool,
    args: &[&str],
) -> SpawnedHost {
    // Re-exec THIS freshly-built test binary as the host (the hidden
    // `agent_host_subprocess` entry point calls `agent_host::run_with`),
    // so the subprocess is always current host code. libtest owns argv,
    // so the host's own flags travel as env instead.
    let bin = std::env::current_exe().expect("test exe");
    let home = dir.join("host-home");
    std::fs::create_dir_all(&home).expect("host home");
    let socket = home.join("host.sock");
    let log = std::fs::File::create(home.join("host.log")).expect("host log");
    let flag = |name: &str| {
        args.iter()
            .position(|arg| *arg == name)
            .and_then(|at| args.get(at + 1))
            .copied()
    };
    let mut command = std::process::Command::new(&bin);
    command.args([
        "agent_host_subprocess",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]);
    // env_clear FIRST — it would otherwise wipe the vars set below.
    if clean {
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", std::env::var("HOME").unwrap_or_default());
    }
    if let Some(http) = flag("--http") {
        command.env("HIMARK_TEST_AGENT_HOST_HTTP", http);
    }
    if let Some(web_root) = flag("--web-root") {
        command.env("HIMARK_TEST_AGENT_HOST_WEB_ROOT", web_root);
    }
    let child = command
        .env("HIMARK_TEST_AGENT_HOST", "1")
        .env("HIMARK_TEST_AGENT_HOST_SOCKET", &socket)
        .env("HIMARK_HOST_HOME", &home)
        .env("HIMARK_LOG_DIR", &home)
        .env("HIMARK_CLAUDE_BIN", claude_binary)
        .env("HIMARK_CLAUDE_HOME", dir.join("dot-claude"))
        // Codex too: the host falls back to ~/.codex when unset (and
        // `clean` keeps HOME), so a test host without this line LISTS
        // THE USER'S REAL CODEX SESSIONS into its catalog.
        .env("HIMARK_CODEX_HOME", dir.join("dot-codex"))
        .env("HIHOST_TRACE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .spawn()
        .expect("the test binary re-execs as the host");
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
        waited += 1;
        assert!(waited < 500, "the host never bound {socket:?}");
    }
    SpawnedHost { child, socket }
}

fn drive<T>(mut future: ahp_wire::client::ClientFuture<T>) -> T {
    use std::task::{Context, Poll};
    let waker = std::task::Waker::noop();
    let mut ctx = Context::from_waker(waker);
    for _ in 0..6_000 {
        match future.as_mut().poll(&mut ctx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    panic!("the seat future never resolved");
}

#[test]
fn a_host_added_by_url_connects_over_the_http_face() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let spawned = spawn_host_with_args(dir.path(), &stub, &["--http", "127.0.0.1:0"]);
    let home = dir.path().join("host-home");
    let mut url = None;
    for _ in 0..250 {
        if let Some(live) = host_discovery::read_live(&home) {
            if let Some(http) = live.http {
                url = Some(http);
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let ws = url
        .expect("the daemon published its http url")
        .replacen("http://", "ws://", 1);

    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("client-home"));
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let entity = engine.sole_window();
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        entity,
        std::sync::Arc::new(hiahp::higent::flows::AddHost { url: ws.clone() }),
    )]));

    let mut rows = Vec::new();
    let clock = std::cell::Cell::new(0.0f64);
    for _ in 0..400 {
        clock.set(clock.get() + 8.33);
        let _ = engine.animation_tick(clock.get());
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
        rows = drawer_rows(&engine).expect("the AddHost reopen leaves the drawer up");
        // The URL-added host's heading: once connected it wears the
        // "New session" word (and the machine's name, not the URL).
        let _ = ws.trim();
        let connected = connected_hosts(&engine) >= 1;
        if connected {
            drop(spawned);
            drop(host);
            return;
        }

        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the URL-added host row never connected: {rows:?}");
}

#[test]
fn the_seat_speaks_ahp_over_the_http_face() {
    use ahp_wire::client::SessionClient as _;
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let spawned = spawn_host_with_args(dir.path(), "false", &["--http", "127.0.0.1:0"]);
    let home = dir.path().join("host-home");
    let mut url = None;
    for _ in 0..250 {
        if let Some(live) = host_discovery::read_live(&home) {
            if let Some(http) = live.http {
                url = Some(http);
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let url = url.expect("the daemon published its http url");
    let ws = url.replacen("http://", "ws://", 1);

    std::env::set_var("HIMARK_LOG_DIR", dir.path().join("logs"));
    let seat = ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        ws,
    );
    drive(seat.connect()).expect("the ws seat connects");
    let session = drive(seat.create_session(
        vec![format!("file://{}", dir.path().display())],
        ahp_wire::client::SessionOptions::default(),
    ))
    .expect("a session over the http face");
    let subscribed = drive(seat.subscribe_session(session)).expect("the session subscribes");
    assert!(
        subscribed.default_chat.is_some(),
        "the session carries its default chat over ws like over unix"
    );
    drop(spawned);
    drop(host);
}

fn reconnect_seat(dir: &std::path::Path, socket: &std::path::Path) -> ahp_wire::wire::WireHost {
    std::env::set_var("HIMARK_LOG_DIR", dir.join("logs"));
    ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    )
}

#[test]
fn the_seat_reconnects_after_a_host_restart() {
    use ahp_wire::client::SessionClient as _;
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let spawned = spawn_host(dir.path(), "false");
    let socket = spawned.socket.clone();
    let seat = reconnect_seat(dir.path(), &socket);

    drive(seat.connect()).expect("the first connect");
    let session = drive(seat.create_session(
        vec![format!("file://{}", dir.path().display())],
        ahp_wire::client::SessionOptions::default(),
    ))
    .expect("a session");

    let chat = ahp_wire::client::ChatUri::new(
        drive(seat.subscribe_session(session.clone()))
            .expect("the session subscribes")
            .default_chat
            .expect("the session carries its default chat"),
    );
    drive(seat.subscribe_chat(chat.clone())).expect("the chat subscribes");

    drive(seat.start_turn(chat.clone(), "before the crash".to_owned(), None, None))
        .expect("the pre-crash turn");
    let seeded = drive(seat.poll_chat(chat.clone()));
    assert!(!seeded.is_empty(), "the pre-crash send echoes");

    drop(spawned);
    let mut failed = false;
    for _ in 0..50 {
        if drive(seat.list_sessions(None)).is_err() {
            failed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(failed, "a call against the dead host must fail");

    let respawned = spawn_host(dir.path(), "false");
    let mut recovered = false;
    for _ in 0..100 {
        if drive(seat.list_sessions(None)).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(recovered, "the seat must reconnect to the respawned host");

    drive(seat.start_turn(chat.clone(), "hello again".to_owned(), None, None))
        .expect("the turn starts against the respawned host");
    let mut poll = seat.poll_chat(chat.clone());
    let actions = {
        use std::task::{Context, Poll};
        let waker = std::task::Waker::noop();
        let mut ctx = Context::from_waker(waker);
        let mut answered = None;
        for _ in 0..2_000 {
            if let Poll::Ready(value) = poll.as_mut().poll(&mut ctx) {
                answered = Some(value);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match answered {
            Some(actions) => actions,
            None => {
                let host_log = dir.path().join("host-home").join("host.log");
                eprintln!(
                    "==== host trace ====\n{}",
                    std::fs::read_to_string(&host_log).unwrap_or_default()
                );
                if let Ok(entries) = std::fs::read_dir(dir.path().join("logs")) {
                    for entry in entries.flatten() {
                        eprintln!(
                            "==== {:?} ====\n{}",
                            entry.file_name(),
                            std::fs::read_to_string(entry.path()).unwrap_or_default()
                        );
                    }
                }
                panic!("the resumed chat feed answered nothing");
            }
        }
    };
    assert!(
        !actions.is_empty(),
        "the resumed chat feed must carry the send's actions"
    );
    drop(respawned);
    drop(host);
}

#[test]
fn the_seat_replays_the_gap_after_a_connection_drop() {
    use ahp_wire::client::SessionClient as _;
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let spawned = spawn_host(dir.path(), "false");
    let socket = spawned.socket.clone();

    let proxy_path = dir.path().join("proxy.sock");
    let proxy = SeverableProxy::start(&proxy_path, &socket);
    let seat = reconnect_seat(dir.path(), &proxy_path);

    drive(seat.connect()).expect("the first connect");
    let session = drive(seat.create_session(
        vec![format!("file://{}", dir.path().display())],
        ahp_wire::client::SessionOptions::default(),
    ))
    .expect("a session");
    let chat = drive(seat.create_chat(session.clone())).expect("a chat");
    drive(seat.subscribe_chat(chat.clone())).expect("the chat subscribes");

    proxy.sever();

    let second = reconnect_seat(dir.path(), &socket);
    drive(second.connect()).expect("the second seat connects");
    drive(second.start_turn(chat.clone(), "missed you".to_owned(), None, None))
        .expect("the gap turn starts");

    let _proxy = SeverableProxy::start(&proxy_path, &socket);
    let mut recovered = false;
    for _ in 0..100 {
        if drive(seat.list_sessions(None)).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        recovered,
        "the seat must reconnect through the restored proxy"
    );
    let actions = drive(seat.poll_chat(chat.clone()));
    assert!(
        !actions.is_empty(),
        "the gap's actions must REPLAY into the standing chat feed"
    );
    drop(spawned);
    drop(host);
}

/// A document channel must survive reconnects: the host's reconnect
/// handler used to omit document channels from its known-channel
/// test, so a reconnect dumped them into `missing` and NEVER
/// re-subscribed the outbox — after which broadcasts reached nobody
/// and the buffer silently desynced. This drives one client (alice)
/// through a proxy we can sever while a second client (bob) edits
/// the shared document live, across several sever/restore cycles,
/// plus one edit made WHILE alice is disconnected (the gap replay).
#[test]
fn a_document_channel_survives_reconnects() {
    use documents::sync::{SyncEdit, SyncState};

    use ahp_wire::client::DocumentsClient as _;
    use ahp_wire::client::SessionClient as _;
    use rebase::RebaseLog;

    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let spawned = spawn_host(dir.path(), "false");
    let socket = spawned.socket.clone();

    // Bob talks straight to the host; alice rides a severable proxy.
    let proxy_path = dir.path().join("proxy.sock");
    let mut proxy = SeverableProxy::start(&proxy_path, &socket);
    let alice_seat = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", proxy_path.display()),
    ));
    let bob_seat = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    drive(alice_seat.connect()).expect("alice connects");
    drive(bob_seat.connect()).expect("bob connects");

    let file = dir.path().join("shared.md");
    std::fs::write(&file, "shared\n").unwrap();
    let uri = ahp_wire::client::ResourceUri::new(format!(
        "file://{}",
        file.canonicalize().expect("canonical").display()
    ));
    let session = ahp_wire::client::SessionUri::new("hihost-fs:/local");
    let opened_a = drive(alice_seat.open_document(Some(uri.clone()), None)).expect("alice opens");
    let opened_b = drive(bob_seat.open_document(Some(uri.clone()), None)).expect("bob opens");
    assert_eq!(opened_a.document, opened_b.document, "idempotent open");
    let channel = ahp_wire::client::ChannelUri::new(opened_a.document);
    let snapshot_a =
        drive(alice_seat.subscribe_document(channel.clone())).expect("alice subscribes");
    let snapshot_b = drive(bob_seat.subscribe_document(channel.clone())).expect("bob subscribes");

    let replica = |snapshot: &himark_ahp_ext_types::documents::DocumentState| {
        RebaseLog::new(
            SyncState::new(
                text::text::Text::from_string_exact(&snapshot.text),
                editor::edit_log::EditLog::new(),
            ),
            snapshot.version,
        )
    };
    let mut alice = replica(&snapshot_a);
    let mut bob = replica(&snapshot_b);

    fn typed(
        log: &mut RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>,
        id: himark_ahp_ext_types::documents::Uid,
        at: usize,
        insert: &str,
    ) -> himark_ahp_ext_types::documents::DocumentApplied {
        let state = log.display();
        let mut builder = operation::builder::OperationBuilder::new();
        if at > 0 {
            builder.push_retain(at as u32);
        }
        builder.push_insert(insert.to_owned());
        let tail = state.text.byte_count() - at;
        if tail > 0 {
            builder.push_retain(tail as u32);
        }
        let edit = SyncEdit::captured(
            state.log.clone(),
            builder.finish(),
            editor::edit_log::EditIdentity::mint(),
        );
        let dispatch = log.local(id, edit).expect("a settled edit dispatches");
        himark_ahp_ext_types::documents::DocumentApplied {
            base: dispatch.base,
            operation: ahp_docsync::codec::wire_operation(
                &dispatch.before.text,
                dispatch.action.operation().expect("it landed"),
            ),
            id: dispatch.id,
            origin: None,
        }
    }

    fn absorb(
        log: &mut RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>,
        action: &himark_ahp_ext_types::documents::DocumentApplied,
    ) {
        if log.ack(&action.id) {
            return;
        }
        log.remote(
            action.id,
            SyncEdit::Theirs {
                resolve: ahp_docsync::codec::resolve_wire(action.operation.clone()),
            },
        );
    }

    let shown = |log: &RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>| {
        let text = &log.display().text;
        text.view().substring(0..text.byte_count() as u32)
    };

    // `poll_document` runs in the caller's context and parks on a
    // tokio timer while it waits for a feed, so it must be driven
    // INSIDE the runtime (unlike the other seat calls, which do their
    // work on the runtime and hand `drive` a plain result slot). The
    // active is always live here — the reconnect is forced via
    // `list_sessions` on the bare thread first.
    // A bounded drain that never hangs on an empty feed — the
    // straggler-duplicate probe.
    let blk_try = |future: ahp_wire::client::ClientFuture<
        Vec<himark_ahp_ext_types::documents::DocumentApplied>,
    >,
                   millis: u64| {
        ahp_wire::wire::test_runtime()
            .block_on(async move {
                tokio::time::timeout(std::time::Duration::from_millis(millis), future).await
            })
            .unwrap_or_default()
    };

    // One bob edit reaches alice EXACTLY ONCE and converges. The
    // second, bounded poll is the duplicate detector: a leaked or
    // doubled subscription would enqueue a straggler here.
    let mut nonce = 0u128;
    let mut bob_types_and_alice_hears = |alice_seat: &Arc<ahp_wire::wire::WireHost>,
                                         alice: &mut RebaseLog<_, _>,
                                         bob: &mut RebaseLog<_, _>,
                                         at: usize,
                                         insert: &str| {
        nonce += 1;
        let action = typed(
            bob,
            himark_ahp_ext_types::documents::Uid(0xb000 + nonce),
            at,
            insert,
        );
        block_on_seat(bob_seat.dispatch_document(&channel, action));
        // Bob drains his own echo so his log settles.
        let echo = blk_try(bob_seat.poll_document(channel.clone()), 800);
        for a in &echo {
            absorb(bob, a);
        }
        // Alice hears it once.
        let heard = blk_try(alice_seat.poll_document(channel.clone()), 800);

        assert_eq!(
            heard.len(),
            1,
            "alice hears bob's edit exactly once: {heard:?}"
        );
        for a in &heard {
            absorb(alice, a);
        }
        let straggler = blk_try(alice_seat.poll_document(channel.clone()), 300);

        assert!(straggler.is_empty(), "no duplicate delivery: {straggler:?}");
        assert_eq!(shown(alice), shown(bob), "alice and bob converge");
    };

    // Baseline, connection healthy.
    bob_types_and_alice_hears(&alice_seat, &mut alice, &mut bob, 0, "A");
    assert_eq!(shown(&alice), "Ashared\n");

    // Several sever/restore cycles, a live bob edit across each.
    for cycle in 0..3 {
        proxy.sever();
        drop(proxy);
        proxy = SeverableProxy::start(&proxy_path, &socket);
        // Force alice's reconnect from the TEST thread (the runtime
        // refuses a reconnect requested from within itself).
        let mut recovered = false;
        for _ in 0..100 {
            if drive(alice_seat.list_sessions(None)).is_ok() {
                recovered = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(recovered, "alice reconnects on cycle {cycle}");
        bob_types_and_alice_hears(&alice_seat, &mut alice, &mut bob, 0, "B");
    }

    // The gap: bob edits WHILE alice is severed; the reconnect replay
    // must deliver the missed edit.
    proxy.sever();
    nonce += 1;
    let missed = typed(
        &mut bob,
        himark_ahp_ext_types::documents::Uid(0xb000 + nonce),
        0,
        "C",
    );
    block_on_seat(bob_seat.dispatch_document(&channel, missed));
    for a in &blk_try(bob_seat.poll_document(channel.clone()), 800) {
        absorb(&mut bob, a);
    }
    drop(proxy);
    let _proxy = SeverableProxy::start(&proxy_path, &socket);
    let mut recovered = false;
    for _ in 0..100 {
        if drive(alice_seat.list_sessions(None)).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(recovered, "alice reconnects after the gap");
    // The missed edit replays into alice's standing feed.
    let mut converged = false;
    for _ in 0..200 {
        for a in &blk_try(alice_seat.poll_document(channel.clone()), 200) {
            absorb(&mut alice, a);
        }
        if shown(&alice) == shown(&bob) {
            converged = true;
            break;
        }
    }
    assert!(
        converged,
        "the gap edit replays on reconnect: alice={:?} bob={:?}",
        shown(&alice),
        shown(&bob)
    );

    // Alice's OWN edits still flow to bob after all the churn.
    nonce += 1;
    let from_alice = typed(
        &mut alice,
        himark_ahp_ext_types::documents::Uid(0xa000 + nonce),
        0,
        "Z",
    );
    block_on_seat(alice_seat.dispatch_document(&channel, from_alice));
    for a in &blk_try(alice_seat.poll_document(channel.clone()), 800) {
        absorb(&mut alice, a);
    }
    let mut bob_saw = false;
    for _ in 0..200 {
        for a in &blk_try(bob_seat.poll_document(channel.clone()), 200) {
            absorb(&mut bob, a);
        }
        if shown(&bob) == shown(&alice) {
            bob_saw = true;
            break;
        }
    }
    assert!(
        bob_saw,
        "alice's post-reconnect edit reaches bob: alice={:?} bob={:?}",
        shown(&alice),
        shown(&bob)
    );

    drop(spawned);
    drop(host);
}

#[test]
fn the_keepalive_detects_a_deaf_host_and_recovers() {
    use ahp_wire::client::SessionClient as _;
    let host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::env::set_var("HIHOST_PING_SECS", "1");
    std::env::set_var("HIHOST_CONNECT_SECS", "2");
    let dir = tempfile::tempdir().expect("tempdir");
    let spawned = spawn_host(dir.path(), "false");
    let socket = spawned.socket.clone();
    let seat = reconnect_seat(dir.path(), &socket);
    drive(seat.connect()).expect("the first connect");

    let pid = spawned.child.id().to_string();
    assert!(std::process::Command::new("kill")
        .args(["-STOP", &pid])
        .status()
        .expect("kill -STOP")
        .success());

    let mut failed = false;
    for _ in 0..20 {
        if drive(seat.list_sessions(None)).is_err() {
            failed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(
        failed,
        "the deaf host must surface as failing calls, never hangs"
    );

    assert!(std::process::Command::new("kill")
        .args(["-CONT", &pid])
        .status()
        .expect("kill -CONT")
        .success());
    let mut recovered = false;
    for _ in 0..100 {
        if drive(seat.list_sessions(None)).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(recovered, "the woken host must serve the reconnected seat");
    std::env::remove_var("HIHOST_PING_SECS");
    std::env::remove_var("HIHOST_CONNECT_SECS");
    drop(spawned);
    drop(host);
}

struct SeverableProxy {
    cut: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SeverableProxy {
    fn start(at: &std::path::Path, to: &std::path::Path) -> SeverableProxy {
        let _ = std::fs::remove_file(at);
        let listener = std::os::unix::net::UnixListener::bind(at).expect("proxy binds");
        let cut = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cut);
        let to = to.to_path_buf();
        let at = at.to_path_buf();
        std::thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            loop {
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::fs::remove_file(&at);
                    return;
                }
                match listener.accept() {
                    Ok((client, _)) => {
                        let upstream = match std::os::unix::net::UnixStream::connect(&to) {
                            Ok(upstream) => upstream,
                            Err(_) => return,
                        };
                        let pump = |from: std::os::unix::net::UnixStream,
                                    to: std::os::unix::net::UnixStream,
                                    flag: std::sync::Arc<std::sync::atomic::AtomicBool>| {
                            std::thread::spawn(move || {
                                use std::io::{Read, Write};
                                let mut from = from;
                                let mut to = to;
                                from.set_read_timeout(Some(std::time::Duration::from_millis(50)))
                                    .ok();
                                let mut buffer = [0u8; 4096];
                                loop {
                                    if flag.load(std::sync::atomic::Ordering::Relaxed) {
                                        let _ = to.shutdown(std::net::Shutdown::Both);
                                        let _ = from.shutdown(std::net::Shutdown::Both);
                                        return;
                                    }
                                    match from.read(&mut buffer) {
                                        Ok(0) => {
                                            let _ = to.shutdown(std::net::Shutdown::Both);
                                            return;
                                        }
                                        Ok(count) => {
                                            if to.write_all(&buffer[..count]).is_err() {
                                                return;
                                            }
                                        }
                                        Err(error)
                                            if error.kind()
                                                == std::io::ErrorKind::WouldBlock => {}
                                        Err(_) => {
                                            let _ = to.shutdown(std::net::Shutdown::Both);
                                            return;
                                        }
                                    }
                                }
                            });
                        };
                        let back = client.try_clone().expect("proxy clone");
                        let forward = upstream.try_clone().expect("proxy clone");
                        pump(client, forward, std::sync::Arc::clone(&flag));
                        pump(upstream, back, std::sync::Arc::clone(&flag));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        });
        SeverableProxy { cut }
    }

    fn sever(&self) {
        self.cut.store(true, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn the_drawer_connects_to_the_himark_host() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("host.sock");
    let serving = socket.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("host runtime");
        let host = agent_host::server::Host::new(agent_host::server::HostConfig::default());
        let _ = runtime.block_on(host.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
        waited += 1;
        assert!(waited < 250, "the host never bound its socket");
    }

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: "file:///tmp/hihost-e2e".to_owned(),
            })
        }),
    );

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut rows = Vec::new();
    let clock = std::cell::Cell::new(0.0f64);
    for _ in 0..30 {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(&mut engine);
        }
        rows = drawer_rows(&engine).expect("the agents drawer is up");
        let connected = host_plus_row(&engine).is_some();
        if connected {
            return;
        }
    }
    panic!("the himark host row never connected: {rows:?}");
}

#[test]
#[ignore = "writes /tmp/chat_pane_*.png for visual inspection of chat rendering"]
fn dump_chat_pane_snapshot() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let host = spawn_host(dir.path(), &stub);
    let socket = host.socket.clone();

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = dir.path().to_owned();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );

    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };
    let wait_for = |engine: &mut HimarkEngine,
                    surface: &mut gfx_raster::Surface,
                    what: &str,
                    done: &mut dyn FnMut(&HimarkEngine) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done(engine) {
            assert!(
                std::time::Instant::now() < deadline,
                "never settled within 20s: {what}; transcript: {:?}",
                chat_transcript(engine),
            );
            pump(engine, surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let plus_row = |engine: &HimarkEngine| -> Option<usize> {
        let rows = drawer_rows(engine)?;
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        host_plus_row(engine).filter(|_| settled)
    };
    wait_for(&mut engine, &mut surface, "host row", &mut |engine| {
        plus_row(engine).is_some()
    });
    let plus = plus_row(&engine).expect("the himark host row connected");
    pick_drawer_row(&mut engine, plus);
    wait_for(&mut engine, &mut surface, "chat ready", &mut |engine| {
        shown_chat(engine).is_some_and(|chat| chat.ready())
    });
    // Ready is the CHAT's state; typing needs the COMPOSER's focus,
    // which lands a settle later — wait for a standing text focus
    // (the scratch editor blurred when the chat pane took over).
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while engine.with_ime_client(window, |_| ()).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the composer never took text focus"
            );
            pump(&mut engine, &mut surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    let send = |engine: &mut HimarkEngine, text: &str| {
        assert!(workbench_shell::test_driver::type_text(engine, text));
        let _ = workbench_shell::test_driver::key(
            engine,
            imba::event::Key::Enter,
            imba::event::Modifiers {
                command: true,
                ..Default::default()
            },
        );
    };
    let replies = |engine: &HimarkEngine| -> usize {
        chat_transcript(engine)
            .map(|rows| {
                rows.iter()
                    .flat_map(|(_, cells)| cells.clone())
                    .filter(|(kind, text)| kind == "Agent" && text.contains("OK"))
                    .count()
            })
            .unwrap_or(0)
    };
    for round in 0..3usize {
        send(&mut engine, "hello");
        wait_for(&mut engine, &mut surface, "reply", &mut |engine| {
            replies(engine) > round
        });
    }

    send(&mut engine, "ask permission first");
    wait_for(&mut engine, &mut surface, "ask card", &mut |engine| {
        shown_chat(engine).is_some_and(|chat| chat.permission_oracle().is_some())
    });
    assert!(workbench_shell::test_driver::type_text(&mut engine, "1"));
    wait_for(&mut engine, &mut surface, "tool ran", &mut |engine| {
        chat_transcript(engine).is_some_and(|rows| {
            rows.iter().any(|(_, cells)| {
                cells
                    .iter()
                    .any(|(kind, text)| kind == "Agent" && text.contains("ran it"))
            })
        })
    });
    pump(&mut engine, &mut surface);

    for (scale, path) in [
        (1.0f32, "/tmp/chat_pane_1x.png"),
        (2.0, "/tmp/chat_pane_2x.png"),
    ] {
        let px = (550.0 * scale) as i32;
        let py = (400.0 * scale) as i32;
        let mut shot = gfx_raster::raster_tuple((px, py)).expect("surface");
        shot.canvas().clear(gfx::Color::BLACK);
        let _ = engine.draw(
            window,
            &shot.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(scale),
        );
        let image = shot.snapshot();
        let data = image.encode_png().expect("png");
        std::fs::write(path, &data[..]).expect("snapshot");
    }
}

/// The chat is MODEL truth (docs/model-view.md step 5): closing the
/// pane kills only the VIEW, and a reopened pane rebuilds the WHOLE
/// transcript from the spec records — including a reply that
/// streamed while NO pane showed the chat (the feed and poll are
/// chat-scoped, they must not die with a pane).
#[test]
fn a_reopened_chat_pane_keeps_the_whole_transcript() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let host = spawn_host(dir.path(), &stub);
    let socket = host.socket.clone();

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    struct NoFind;
    impl imba::effect::EffectHandler<ahp_locations::FindEffect> for NoFind {
        async fn handle(
            &self,
            _effect: ahp_locations::FindEffect,
        ) -> Vec<editor::location::ResourceLocation> {
            Vec::new()
        }
    }
    engine.register_handler::<ahp_locations::FindEffect>(NoFind);

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = dir.path().to_owned();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );

    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };
    let wait_for = |engine: &mut HimarkEngine,
                    surface: &mut gfx_raster::Surface,
                    what: &str,
                    done: &mut dyn FnMut(&HimarkEngine) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done(engine) {
            assert!(
                std::time::Instant::now() < deadline,
                "never settled within 20s: {what}; transcript: {:?}; host log:\n{}",
                chat_transcript(engine),
                std::fs::read_to_string(dir.path().join("host-home/host.log")).unwrap_or_default()
            );
            pump(engine, surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let plus_row = |engine: &HimarkEngine| -> Option<usize> {
        let rows = drawer_rows(engine)?;
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        host_plus_row(engine).filter(|_| settled)
    };
    wait_for(
        &mut engine,
        &mut surface,
        "the himark host row connected",
        &mut |engine| plus_row(engine).is_some(),
    );
    let plus = plus_row(&engine).expect("the himark host row connected");
    pick_drawer_row(&mut engine, plus);
    wait_for(
        &mut engine,
        &mut surface,
        "the chat over our host subscribed",
        &mut |engine| shown_chat(engine).is_some_and(|chat| chat.ready()),
    );
    // Ready is the CHAT's state; typing needs the COMPOSER's focus.
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while engine.with_ime_client(window, |_| ()).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the composer never took text focus"
            );
            pump(&mut engine, &mut surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    // Replies carrying "OK" — one per prompt the fake CLI answered.
    let replies = |engine: &HimarkEngine| -> usize {
        chat_transcript(engine)
            .map(|rows| {
                rows.iter()
                    .filter(|(_, cells)| {
                        cells
                            .iter()
                            .any(|(kind, text)| kind == "Agent" && text.contains("OK"))
                    })
                    .count()
            })
            .unwrap_or(0)
    };

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "hello"
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    wait_for(
        &mut engine,
        &mut surface,
        "the first reply streamed home",
        &mut |engine| replies(engine) >= 1,
    );

    // Phase 1: the chat NEVER closes — \u{2318}W on it is refused and
    // the conversation stays on screen.
    assert!(engine.perform_command_at(Some(window), "workbench.close"));
    pump(&mut engine, &mut surface);
    assert!(shown_chat(&engine).is_some(), "the chat never closes");
    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    wait_for(
        &mut engine,
        &mut surface,
        "the standing pane keeps the transcript",
        &mut |engine| replies(engine) >= 1,
    );

    // Phase 1b: the USER's exact road — the chat leaf is DISPLACED
    // by a document (not closed), and cmd-I walks back to the chat.
    assert!(engine.perform_command_at(Some(window), "workbench.new-document"));
    pump(&mut engine, &mut surface);
    assert!(
        shown_chat(&engine).is_some(),
        "the document opens beside the chat — the slot stays"
    );
    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    wait_for(
        &mut engine,
        &mut surface,
        "the fronted chat keeps the transcript",
        &mut |engine| replies(engine) >= 1,
    );

    // Phase 1b: the USER's exact road — the chat leaf is DISPLACED
    // by a document (not closed), and cmd-I fronts the chat again.
    assert!(engine.perform_command_at(Some(window), "workbench.new-document"));
    pump(&mut engine, &mut surface);
    assert!(
        shown_chat(&engine).is_some(),
        "the document opens beside the chat — the slot stays"
    );
    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    wait_for(
        &mut engine,
        &mut surface,
        "the fronted chat keeps the transcript",
        &mut |engine| replies(engine) >= 1,
    );

    // Phase 2: the turn STARTS, then the pane dies before anything
    // streams — the reply lands chat-scoped and must be waiting in
    // the transcript when the pane reopens.
    // (Front the standing pane again: the mint road opens without
    // focusing the leaf; the front-existing road focuses it.)
    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    pump(&mut engine, &mut surface);
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while engine.with_ime_client(window, |_| ()).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the composer never took text focus"
            );
            pump(&mut engine, &mut surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "hello"
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    assert!(engine.perform_command_at(Some(window), "workbench.close"));
    pump(&mut engine, &mut surface);
    assert!(engine.perform_command_at(Some(window), "chat.composer"));
    wait_for(
        &mut engine,
        &mut surface,
        "the reply reached the standing transcript",
        &mut |engine| replies(engine) >= 2,
    );
}

#[test]
fn the_chat_runs_through_the_himark_host() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");

    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let dir = tempfile::tempdir().expect("tempdir");
    eprintln!("[e2e] dir: {:?}", dir.path());
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let host = spawn_host(dir.path(), &stub);
    let socket = host.socket.clone();

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());

    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    struct NoFind;
    impl imba::effect::EffectHandler<ahp_locations::FindEffect> for NoFind {
        async fn handle(
            &self,
            _effect: ahp_locations::FindEffect,
        ) -> Vec<editor::location::ResourceLocation> {
            Vec::new()
        }
    }
    engine.register_handler::<ahp_locations::FindEffect>(NoFind);

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = dir.path().to_owned();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );

    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };

    let wait_for = |engine: &mut HimarkEngine,
                    surface: &mut gfx_raster::Surface,
                    what: &str,
                    done: &mut dyn FnMut(&HimarkEngine) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done(engine) {
            assert!(
                std::time::Instant::now() < deadline,
                "never settled within 20s: {what}; transcript: {:?}; drawer: {:?}; host log:\n{}",
                chat_transcript(engine),
                drawer_rows(engine),
                std::fs::read_to_string(dir.path().join("host-home/host.log")).unwrap_or_default()
            );
            pump(engine, surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let plus_row = |engine: &HimarkEngine| -> Option<usize> {
        let rows = drawer_rows(engine)?;
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        host_plus_row(engine).filter(|_| settled)
    };
    wait_for(
        &mut engine,
        &mut surface,
        "the himark host row connected",
        &mut |engine| plus_row(engine).is_some(),
    );
    let plus = plus_row(&engine).expect("the himark host row connected");
    pick_drawer_row(&mut engine, plus);
    let chat_ready =
        |engine: &HimarkEngine| -> bool { shown_chat(engine).is_some_and(|chat| chat.ready()) };
    wait_for(
        &mut engine,
        &mut surface,
        "the chat over our host subscribed",
        &mut |engine| chat_ready(engine),
    );
    // Ready is the CHAT's state; typing needs the COMPOSER's focus.
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while engine.with_ime_client(window, |_| ()).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the composer never took text focus"
            );
            pump(&mut engine, &mut surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "hello"
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    let replied = |engine: &HimarkEngine| -> bool {
        chat_transcript(engine).is_some_and(|rows| {
            rows.iter().any(|(_, cells)| {
                cells
                    .iter()
                    .any(|(kind, text)| kind == "Agent" && text.contains("OK"))
            })
        })
    };
    wait_for(
        &mut engine,
        &mut surface,
        "the reply streamed home",
        &mut |engine| replied(engine),
    );

    let ask_up = |engine: &HimarkEngine| -> bool {
        shown_chat(engine).is_some_and(|chat| chat.permission_oracle().is_some())
    };
    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "ask permission first"
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    wait_for(
        &mut engine,
        &mut surface,
        "the ask card raised",
        &mut |engine| ask_up(engine),
    );

    assert!(workbench_shell::test_driver::type_text(&mut engine, "1"));
    let ran = |engine: &HimarkEngine| -> bool {
        chat_transcript(engine).is_some_and(|rows| {
            rows.iter().any(|(_, cells)| {
                cells
                    .iter()
                    .any(|(kind, text)| kind == "Agent" && text.contains("ran it"))
            })
        })
    };
    wait_for(
        &mut engine,
        &mut surface,
        "the approved tool completed and the reply landed",
        &mut |engine| ran(engine),
    );
    assert!(!ask_up(&engine), "the ask cleared");

    let tool_rows: Vec<String> = chat_transcript(&engine)
        .expect("the transcript")
        .into_iter()
        .flat_map(|(_, cells)| cells)
        .filter(|(kind, _)| kind == "Tool")
        .map(|(_, text)| text)
        .collect();
    assert!(
        tool_rows.iter().any(|text| text.starts_with("> Bash")),
        "the tool call reads as one collapsed line: {tool_rows:?}"
    );
    assert!(
        tool_rows.iter().all(|text| !text.contains("```")),
        "no fenced body while the run is closed: {tool_rows:?}"
    );

    struct SendLikeComments(&'static str);
    impl himark::commands::HimarkCommand for SendLikeComments {
        fn id(&self) -> &'static str {
            "test.send-like-comments"
        }
        fn name(&self) -> String {
            "Send".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            _ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let workspace = workbench_shell::workspace::entity_session(
                workbench::window::Windows::window_ref(store, window).expect("the window entity"),
            );
            let key = ahp_session::session::agents::Agents::live_session(store, &workspace)
                .expect("the open flow bound the session");
            let chat = ahp_session::session::agents::Agents::channel(store, &key)
                .and_then(|channel| channel.default_chat)
                .expect("the session names its default chat");
            let seat = ahp_wire::client::Servers::client(store, key.host).expect("the seat");
            struct DropLanding;
            impl himark::commands::HimarkCommand for DropLanding {
                fn id(&self) -> &'static str {
                    "test.send-landed"
                }
                fn name(&self) -> String {
                    "Sent".to_owned()
                }
                fn perform(
                    &self,
                    _store: &mut imba::store::Store,
                    _ui: &imba::ui::UiCtx,
                    _bound: &imba::focus::Bindings,
                    _fx: &mut himark::app::AppFx<'_>,
                ) {
                }
            }
            fx.push(
                imba::effect::AnyEffect::new(ahp_wire::effects::StartTurnEffect {
                    client: seat.chat.clone(),
                    chat,
                    text: self.0.to_owned(),
                    attachments: None,
                    model: None,
                })
                .map(move |_result| {
                    workbench_shell::shell::windowed(window, std::sync::Arc::new(DropLanding))
                }),
            );
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        engine.sole_window(),
        std::sync::Arc::new(SendLikeComments("attached review comment")),
    )]));
    let shows = |engine: &HimarkEngine, needle: &str| -> bool {
        chat_transcript(engine).is_some_and(|rows| {
            rows.iter()
                .any(|(_, cells)| cells.iter().any(|(_, text)| text.contains(needle)))
        })
    };
    wait_for(
        &mut engine,
        &mut surface,
        "the dock-sent turn shows in the LIVE transcript",
        &mut |engine| shows(engine, "attached review comment"),
    );

    assert!(engine.perform_command_at(Some(window), "workbench.new-document"));
    pump(&mut engine, &mut surface);
    assert!(
        chat_transcript(&engine).is_some(),
        "the scratch opens beside the chat — the slot stays"
    );
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        engine.sole_window(),
        std::sync::Arc::new(SendLikeComments("sent while hidden")),
    )]));
    pump(&mut engine, &mut surface);
    let folded = {
        let key = ahp_session::session::agents::Agents::live_session(
            engine.store(),
            &workbench_shell::workspace::entity_session(
                workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                    .expect("the window entity"),
            ),
        )
        .expect("the bound session");
        let chat = ahp_session::session::agents::Agents::channel(engine.store(), &key)
            .and_then(|channel| channel.default_chat)
            .expect("the default chat");
        let seat = ahp_wire::client::Servers::client(engine.store(), key.host).expect("the seat");
        fn block_on<T>(future: ahp_wire::client::ClientFuture<T>) -> T {
            use std::task::{Context, Poll, Wake, Waker};
            struct Unpark(std::thread::Thread);
            impl Wake for Unpark {
                fn wake(self: std::sync::Arc<Self>) {
                    self.0.unpark();
                }
            }
            let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
            let mut context = Context::from_waker(&waker);
            let mut future = future;
            loop {
                match future.as_mut().poll(&mut context) {
                    Poll::Ready(value) => return value,
                    Poll::Pending => {
                        std::thread::park_timeout(std::time::Duration::from_millis(100))
                    }
                }
            }
        }
        let mut waited = 0;
        loop {
            let snapshot = block_on(seat.chat.subscribe_chat(chat.clone()));
            if let Ok(state) = &snapshot {
                if state
                    .turns
                    .iter()
                    .any(|turn| turn.message.text.contains("sent while hidden"))
                {
                    break true;
                }
            }
            waited += 1;
            if waited > 400 {
                break false;
            }
            pump(&mut engine, &mut surface);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert!(folded, "the hidden-send turn folded host-side");

    let title = {
        let store = engine.store();
        let chats = workbench_shell::workspace::entity_state(
            workbench::window::Windows::window_ref(store, engine.sole_window())
                .expect("the window entity"),
        )
        .chats();
        let listed = ahp_chat::chats::Chats::list(store, chats);
        assert_eq!(listed.len(), 1, "the displaced chat's row survives");
        let pane = ahp_chat::chats::ChatPane::new(chats, listed[0].clone());
        hikit::panel::PanelView::title(&pane, store)
    };
    assert!(engine.perform_command_at(Some(window), "peeker.toggle"));
    pump(&mut engine, &mut surface);
    assert!(workbench_shell::test_driver::type_text(&mut engine, &title));
    pump(&mut engine, &mut surface);
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers::default(),
    );
    wait_for(
        &mut engine,
        &mut surface,
        "the hidden panel's feed kept folding — the missed turn is present",
        &mut |engine| shows(engine, "sent while hidden"),
    );
    let occurrences = chat_transcript(&engine)
        .map(|rows| {
            rows.iter()
                .flat_map(|(_, cells)| cells.iter())
                .filter(|(_, text)| text.contains("attached review comment"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        occurrences,
        1,
        "one subscription, every message exactly once: {:?}",
        chat_transcript(&engine)
    );
}

#[test]
#[ignore]
fn real_claude_answers_through_the_himark_host() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    let dir = tempfile::tempdir().expect("tempdir");
    let host = spawn_host_with_env(dir.path(), "claude", false);
    let socket = host.socket.clone();

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = dir.path().to_owned();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );

    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };
    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut plus = None;
    for _ in 0..30 {
        pump(&mut engine, &mut surface);
        let rows = drawer_rows(&engine).expect("the agents drawer is up");
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        plus = host_plus_row(&engine).filter(|_| settled);
        if plus.is_some() {
            break;
        }
    }
    pick_drawer_row(&mut engine, plus.expect("connected"));
    let chat_ready =
        |engine: &HimarkEngine| -> bool { shown_chat(engine).is_some_and(|chat| chat.ready()) };
    let mut waited = 0;
    while !chat_ready(&engine) && waited < 50 {
        pump(&mut engine, &mut surface);
        waited += 1;
    }
    assert!(chat_ready(&engine), "the chat subscribed");

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "Reply with the single word OK and nothing else."
    ));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    let replied = |engine: &HimarkEngine| -> bool {
        chat_transcript(engine).is_some_and(|rows| {
            rows.iter().any(|(_, cells)| {
                cells
                    .iter()
                    .any(|(kind, text)| kind == "Agent" && text.contains("OK"))
            })
        })
    };

    let started = std::time::Instant::now();
    while !replied(&engine) && started.elapsed() < std::time::Duration::from_secs(120) {
        pump(&mut engine, &mut surface);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("elapsed: {:?}", started.elapsed());
    assert!(
        replied(&engine),
        "real Claude answered through OUR host: {:?}",
        chat_transcript(&engine)
    );
}

#[test]
fn the_session_workspace_lists_and_opens_files_through_the_himark_host() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let dir = tempfile::tempdir().expect("tempdir");

    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).expect("workdir");
    std::fs::write(work.join("hello.txt"), "from the host\n").expect("seed");
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let host = spawn_host(dir.path(), &stub);
    let socket = host.socket.clone();

    let (_host, mut engine, window, _fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = work.clone();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );

    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(350.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };
    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut plus = None;
    for _ in 0..30 {
        pump(&mut engine, &mut surface);
        let rows = drawer_rows(&engine).expect("the agents drawer is up");
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        plus = host_plus_row(&engine).filter(|_| settled);
        if plus.is_some() {
            break;
        }
    }
    let plus = plus.expect("connected");
    pick_drawer_row(&mut engine, plus);

    let current_folders = |engine: &HimarkEngine| -> Vec<editor::location::ResourceLocation> {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        ahp_session::session::folders::session_folders(
            engine.store(),
            &workbench_shell::workspace::entity_session(&entity),
        )
    };
    let mut waited = 0;
    while current_folders(&engine).is_empty() && waited < 50 {
        pump(&mut engine, &mut surface);
        waited += 1;
    }
    let folders = current_folders(&engine);
    assert_eq!(folders.len(), 1, "the session bound its workspace");

    {
        let server = ahp_wire::client::route(engine.store(), folders[0].authority().as_str())
            .expect("the folder's host");
        let seat = ahp_wire::client::Servers::client(engine.store(), server).expect("the seat");
        let listed = block_on_seat(seat.resources.resource_list(
            ahp_wire::client::ResourceUri::new(format!("file://{}", work.display())),
        ))
        .expect("the seat lists");
        assert!(
            listed.iter().any(|(name, _)| name == "hello.txt"),
            "the seat sees the seeded file: {listed:?}"
        );
    }

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    pump(&mut engine, &mut surface);
    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut waited = 0;
    loop {
        pump(&mut engine, &mut surface);
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(500.0 * (waited + 1) as f64),
        );
        pump(&mut engine, &mut surface);
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        if entity.side_panel().is_none() {
            break;
        }
        waited += 1;
        assert!(waited < 30, "the drawer never rolled away");
    }
    assert!(engine.perform_command_at(Some(window), "files.tree"));
    pump(&mut engine, &mut surface);
    {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        assert!(entity.dock_panel().is_some(), "the tree panel is up");
    }
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    pump(&mut engine, &mut surface);
    let row_y = tree_row_y(&engine, 0);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0),
    );
    assert!(clicked, "the root row took the click");
    pump(&mut engine, &mut surface);
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(2_000.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(3_000.0),
    );
    pump(&mut engine, &mut surface);

    if let Ok(path) = std::env::var("HIHOST_FS_SNAPSHOT") {
        surface.canvas().clear(gfx::Color::BLACK);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let image = surface.snapshot();
        let data = image.encode_png().expect("png");
        std::fs::write(path, &data[..]).expect("snapshot");
    }

    let tree_rows = |engine: &HimarkEngine| -> usize {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                Some(
                    entity
                        .dock_panel()?
                        .as_any()
                        .downcast_ref::<filetree::SessionTreeView>()?
                        .row_count(),
                )
            })
            .unwrap_or(0)
    };
    let mut waited = 0;
    while tree_rows(&engine) < 2 {
        pump(&mut engine, &mut surface);
        waited += 1;
        assert!(waited < 50, "the expansion listing never landed");
    }

    let row_y = tree_row_y(&engine, 1);
    let clicked = workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(20.0)),
        row_y,
        Pt(450.0),
        Pt(350.0),
    );
    assert!(clicked, "the file row took the click");
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folders[0].authority().clone(),
        {
            let mut segments = folders[0].path().to_vec();
            segments.push("hello.txt".to_owned());
            segments
        },
    );

    let fetched = probe_fetch(&mut engine, &mut surface, window, file.clone());
    assert_eq!(
        fetched.flatten().as_deref(),
        Some("from the host\n"),
        "the fetch route reads through the seat"
    );
    let mut opened = None;
    for _ in 0..50 {
        pump(&mut engine, &mut surface);
        opened =
            documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file);
        if opened.is_some() {
            break;
        }
    }
    let opened = opened.unwrap_or_else(|| {
        let all: Vec<String> = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .iter()
            .filter_map(|(_, doc)| doc.location().map(|l| format!("{:?}", l)))
            .collect();
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("entity");
        panic!(
            "hello.txt opened through the seat; wanted {file:?}; open: {all:?}; host lists: {:?}; host fetches: {:?}; modal up: {}",
            _host.seat.lists.lock().expect("lists"),
            _host.seat.fetches.lock().expect("fetches"),
            entity.plugin_modal().is_some(),
        )
    });
    let text = {
        let document =
            documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), opened)
                .expect("the opened document");
        let count = document.text().byte_count();
        document.text().view().byte_string(0, count)
    };
    assert!(
        text.contains("from the host"),
        "the content came through the seat: {text:?}"
    );

    settle_until(
        &mut engine,
        "the served open seated its sync loop",
        |engine| ahp_docsync::SyncClients::count(engine.store()) == 1,
    );
    assert!(engine.perform_command_at(Some(window), "workbench.close"));
    // The drain is a cross-process round trip: the stopped life
    // unsubscribes over the socket before `Drained` retires the seat.
    settle_until(
        &mut engine,
        "the closed document took its loop with it",
        |engine| ahp_docsync::SyncClients::count(engine.store()) == 0,
    );
}

#[test]
fn two_wire_clients_converge_on_one_document() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    fn block_on<T>(future: ahp_wire::client::ClientFuture<T>) -> T {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = future;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "a seat future never answered"
                    );
                    std::thread::park_timeout(std::time::Duration::from_millis(250));
                }
            }
        }
    }

    let file = dir.path().join("shared.md");
    std::fs::write(&file, "shared text\n").unwrap();
    let uri = ahp_wire::client::ResourceUri::new(format!(
        "file://{}",
        file.canonicalize().expect("canonical").display()
    ));

    let alice_seat = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let bob_seat = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));

    let opened_a =
        block_on(alice_seat.open_document(Some(uri.clone()), None)).expect("alice opens");
    let opened_b = block_on(bob_seat.open_document(Some(uri.clone()), None)).expect("bob opens");
    assert_eq!(opened_a.document, opened_b.document, "idempotent open");
    let channel = ahp_wire::client::ChannelUri::new(opened_a.document);

    let snapshot_a =
        block_on(alice_seat.subscribe_document(channel.clone())).expect("alice subscribes");
    let snapshot_b =
        block_on(bob_seat.subscribe_document(channel.clone())).expect("bob subscribes");
    assert_eq!(snapshot_a.text, "shared text\n");
    assert_eq!(snapshot_a.uri.as_deref(), Some(uri.as_str()));

    use documents::sync::{SyncEdit, SyncState};
    use rebase::RebaseLog;
    let replica = |snapshot: &himark_ahp_ext_types::documents::DocumentState| {
        RebaseLog::new(
            SyncState::new(
                text::text::Text::from_string_exact(&snapshot.text),
                editor::edit_log::EditLog::new(),
            ),
            snapshot.version,
        )
    };
    let mut alice = replica(&snapshot_a);
    let mut bob = replica(&snapshot_b);

    fn typed(
        log: &mut RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>,
        id: himark_ahp_ext_types::documents::Uid,
        at: usize,
        insert: &str,
    ) -> himark_ahp_ext_types::documents::DocumentApplied {
        let state = log.display();
        let mut builder = operation::builder::OperationBuilder::new();
        if at > 0 {
            builder.push_retain(at as u32);
        }
        builder.push_insert(insert.to_owned());
        let tail = state.text.byte_count() - at;
        if tail > 0 {
            builder.push_retain(tail as u32);
        }
        let edit = SyncEdit::captured(
            state.log.clone(),
            builder.finish(),
            editor::edit_log::EditIdentity::mint(),
        );
        let dispatch = log.local(id, edit).expect("a settled edit dispatches");
        himark_ahp_ext_types::documents::DocumentApplied {
            base: dispatch.base,
            operation: ahp_docsync::codec::wire_operation(
                &dispatch.before.text,
                dispatch.action.operation().expect("it landed"),
            ),
            id: dispatch.id,
            origin: None,
        }
    }

    fn heard(
        log: &mut RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>,
        action: &himark_ahp_ext_types::documents::DocumentApplied,
    ) -> Vec<himark_ahp_ext_types::documents::DocumentApplied> {
        if log.ack(&action.id) {
            return Vec::new();
        }
        log.remote(
            action.id,
            SyncEdit::Theirs {
                resolve: ahp_docsync::codec::resolve_wire(action.operation.clone()),
            },
        );
        let mut again = Vec::new();
        while let Some(dispatch) = log.step() {
            again.push(himark_ahp_ext_types::documents::DocumentApplied {
                base: dispatch.base,
                operation: ahp_docsync::codec::wire_operation(
                    &dispatch.before.text,
                    dispatch.action.operation().expect("it landed"),
                ),
                id: dispatch.id,
                origin: None,
            });
        }
        again
    }

    let shown = |log: &RebaseLog<himark_ahp_ext_types::documents::Uid, SyncEdit>| {
        let text = &log.display().text;
        let end = text.byte_count() as u32;
        text.view().substring(0..end)
    };

    let from_alice = typed(
        &mut alice,
        himark_ahp_ext_types::documents::Uid(0xa1),
        0,
        "Alice: ",
    );
    block_on(alice_seat.dispatch_document(&channel, from_alice));
    let echoes = block_on(alice_seat.poll_document(channel.clone()));
    assert_eq!(echoes.len(), 1, "{echoes:?}");
    assert!(
        heard(&mut alice, &echoes[0]).is_empty(),
        "her own echo confirms, nothing to re-send"
    );

    let from_bob = typed(
        &mut bob,
        himark_ahp_ext_types::documents::Uid(0xb1),
        6,
        " (edited)",
    );
    block_on(bob_seat.dispatch_document(&channel, from_bob));
    let seen = block_on(bob_seat.poll_document(channel.clone()));
    let mut redispatched = Vec::new();
    for action in &seen {
        redispatched.extend(heard(&mut bob, action));
    }
    assert!(
        !redispatched.is_empty(),
        "bob's stale chain died and rebases: {seen:?}"
    );
    for action in redispatched {
        block_on(bob_seat.dispatch_document(&channel, action));
    }

    loop {
        let actions = block_on(bob_seat.poll_document(channel.clone()));
        for action in &actions {
            let _ = heard(&mut bob, action);
        }
        if *bob.version() == himark_ahp_ext_types::documents::Uid(0xb1) {
            break;
        }
    }
    loop {
        let actions = block_on(alice_seat.poll_document(channel.clone()));
        for action in &actions {
            let _ = heard(&mut alice, action);
        }
        if *alice.version() == himark_ahp_ext_types::documents::Uid(0xb1) {
            break;
        }
    }
    assert_eq!(shown(&alice), "Alice: shared (edited) text\n");
    assert_eq!(shown(&bob), shown(&alice), "CONVERGED");
    assert!(alice.is_settled() && bob.is_settled());
}

#[test]
fn two_wire_clients_share_annotations() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    fn block_on<T>(future: ahp_wire::client::ClientFuture<T>) -> T {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = future;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "a seat future never answered"
                    );
                    std::thread::park_timeout(std::time::Duration::from_millis(250));
                }
            }
        }
    }

    let session = ahp_wire::client::SessionUri::new("hihost-fs:/local");
    let alice = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let bob = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));

    let snapshot =
        block_on(alice.subscribe_annotations(session.clone())).expect("alice subscribes");
    assert!(snapshot.annotations.is_empty());
    block_on(bob.subscribe_annotations(session.clone())).expect("bob subscribes");

    use ahp_types::actions as wire;
    use ahp_types::state;
    let annotation = state::Annotation {
        id: "e2e-1".to_owned(),
        origin: state::AnnotationOrigin {
            session: session.to_string(),
            chat: None,
            turn_id: None,
        },
        resource: "file:///tmp/shared.md".to_owned(),
        range: Some(state::TextRange {
            start: state::TextPosition {
                line: 2,
                character: 0,
            },
            end: state::TextPosition {
                line: 2,
                character: 5,
            },
        }),
        resolved: false,
        entries: vec![state::AnnotationEntry {
            id: "e2e-1-e1".to_owned(),
            text: ahp_types::common::StringOrMarkdown::Markdown {
                markdown: "shared thought".to_owned(),
            },
            meta: None,
        }],
        meta: None,
    };
    alice.dispatch_annotations(
        &session,
        wire::StateAction::AnnotationsSet(wire::AnnotationsSetAction {
            annotation: annotation.clone(),
        }),
    );

    let seen = block_on(bob.poll_annotations(session.clone()));
    assert!(
        seen.iter().any(|action| matches!(
            action,
            wire::StateAction::AnnotationsSet(set) if set.annotation.id == "e2e-1"
        )),
        "{seen:?}"
    );
    let echoes = block_on(alice.poll_annotations(session.clone()));
    assert!(echoes
        .iter()
        .any(|action| matches!(action, wire::StateAction::AnnotationsSet(_))));

    let carol = Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let folded = block_on(carol.subscribe_annotations(session.clone())).expect("carol subscribes");
    assert_eq!(folded.annotations.len(), 1);
    assert_eq!(folded.annotations[0].entries.len(), 1);

    bob.dispatch_annotations(
        &session,
        wire::StateAction::AnnotationsRemoved(wire::AnnotationsRemovedAction {
            annotation_id: "e2e-1".to_owned(),
        }),
    );
    let seen = block_on(alice.poll_annotations(session.clone()));
    assert!(
        seen.iter().any(|action| matches!(
            action,
            wire::StateAction::AnnotationsRemoved(removed) if removed.annotation_id == "e2e-1"
        )),
        "{seen:?}"
    );
}

#[test]
fn two_engines_sync_a_live_document() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    let engine_at = |name: &str| -> (
        HimarkEngine,
        himark::bridge::ViewBridgeId,
        std::sync::Arc<fake_host::Seat>,
    ) {
        let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
        let window = WindowEngine::open_window(&mut engine);
        let seat = Arc::new(ahp_wire::wire::WireHost::at(
            ahp_wire::wire::test_runtime(),
            himark_plugins::test_connector(),
            format!("unix:{}", socket.display()),
        ));
        let local = engine.register_agent_server(name, ahp_wire::client::Client::of(seat));
        engine.set_local_backend(local);
        let host_seat = fake_host::Seat::new();
        himark_plugins::install_host_callbacks(
            &mut engine,
            HimarkHostCallbacks {
                ctx: host_seat.ctx(),
                pick_files: Some(fake_host::pick_files),
                pick_save: Some(fake_host::pick_save),
                fetch_document: Some(fake_host::fetch_document),
                store_document: Some(fake_host::store_document),
                list_directory: Some(fake_host::list_directory),
                subscribe: None,
                unsubscribe: None,
                set_clipboard: None,
                open_url: None,
            },
        );
        let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        (engine, window, host_seat)
    };
    let (mut alice, alice_window, alice_seat) = engine_at("Backend for Alice");
    let (mut bob, bob_window, bob_seat) = engine_at("Backend for Bob");

    let file_path = dir.path().join("files/shared.md");
    std::fs::create_dir_all(file_path.parent().unwrap()).expect("mkdir");
    std::fs::write(&file_path, "shared story\n").expect("seed");
    let location = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        file_path
            .canonicalize()
            .expect("canonical")
            .to_str()
            .unwrap()
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect::<Vec<String>>(),
    );

    for (engine, window, seat) in [
        (&mut alice, alice_window, &alice_seat),
        (&mut bob, bob_window, &bob_seat),
    ] {
        let window = window;
        assert!(engine.perform_command_at(Some(window), "file.open"));
        settle(engine);
        let request = pick_request(engine, seat);
        assert!(engine.host_picked(request, vec![location.clone()]));
        settle_until(engine, "the shared file opened", |engine| {
            engine
                .substring(
                    window,
                    HimarkRange {
                        start: 0,
                        length: u32::MAX,
                    },
                )
                .is_some_and(|text| text.contains("shared story"))
        });
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut alice,
        "Alice was here. "
    ));
    let mut waited = 0;
    loop {
        settle(&mut alice);
        settle(&mut bob);
        let shown = bob
            .substring(
                bob_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        if shown.contains("Alice was here.") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "bob never saw alice's edit: {shown:?}");
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut bob,
        "Bob too. "
    ));
    let mut waited = 0;
    loop {
        settle(&mut alice);
        settle(&mut bob);
        let alice_shown = alice
            .substring(
                alice_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        let bob_shown = bob
            .substring(
                bob_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        if alice_shown.contains("Bob too.") && alice_shown == bob_shown {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(
            waited < 500,
            "the buffers never converged: alice {alice_shown:?} bob {bob_shown:?}"
        );
    }
}

#[test]
fn a_late_joiner_adopts_a_document_edited_before_it_opened() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        agents: Vec::new(),
        data_dir: dir.path().join("data"),
        claude_binary: "false".to_owned(),
        codex_binary: "false".to_owned(),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    let engine_at = |name: &str| -> (
        HimarkEngine,
        himark::bridge::ViewBridgeId,
        std::sync::Arc<fake_host::Seat>,
    ) {
        let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
        let window = WindowEngine::open_window(&mut engine);
        let seat = Arc::new(ahp_wire::wire::WireHost::at(
            ahp_wire::wire::test_runtime(),
            himark_plugins::test_connector(),
            format!("unix:{}", socket.display()),
        ));
        let local = engine.register_agent_server(name, ahp_wire::client::Client::of(seat));
        engine.set_local_backend(local);
        let host_seat = fake_host::Seat::new();
        himark_plugins::install_host_callbacks(
            &mut engine,
            HimarkHostCallbacks {
                ctx: host_seat.ctx(),
                pick_files: Some(fake_host::pick_files),
                pick_save: Some(fake_host::pick_save),
                fetch_document: Some(fake_host::fetch_document),
                store_document: Some(fake_host::store_document),
                list_directory: Some(fake_host::list_directory),
                subscribe: None,
                unsubscribe: None,
                set_clipboard: None,
                open_url: None,
            },
        );
        let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        (engine, window, host_seat)
    };
    let (mut alice, alice_window, alice_seat) = engine_at("Backend for Alice");
    let (mut bob, bob_window, bob_seat) = engine_at("Backend for Bob");

    let file_path = dir.path().join("files/shared.md");
    std::fs::create_dir_all(file_path.parent().unwrap()).expect("mkdir");
    std::fs::write(&file_path, "shared story\n").expect("seed");
    let location = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("local"),
        file_path
            .canonicalize()
            .expect("canonical")
            .to_str()
            .unwrap()
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect::<Vec<String>>(),
    );

    for (engine, window, seat) in [(&mut alice, alice_window, &alice_seat)] {
        let window = window;
        assert!(engine.perform_command_at(Some(window), "file.open"));
        settle(engine);
        let request = pick_request(engine, seat);
        assert!(engine.host_picked(request, vec![location.clone()]));
        settle_until(engine, "the shared file opened", |engine| {
            engine
                .substring(
                    window,
                    HimarkRange {
                        start: 0,
                        length: u32::MAX,
                    },
                )
                .is_some_and(|text| text.contains("shared story"))
        });
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut alice,
        "Alice was here. "
    ));
    for _ in 0..20 {
        settle(&mut alice);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    for (engine, window, seat) in [(&mut bob, bob_window, &bob_seat)] {
        let window = window;
        assert!(engine.perform_command_at(Some(window), "file.open"));
        settle(engine);
        let request = pick_request(engine, seat);
        assert!(engine.host_picked(request, vec![location.clone()]));
        settle_until(engine, "the shared file opened", |engine| {
            engine
                .substring(
                    window,
                    HimarkRange {
                        start: 0,
                        length: u32::MAX,
                    },
                )
                .is_some_and(|text| text.contains("shared story"))
        });
    }

    let mut waited = 0;
    loop {
        settle(&mut alice);
        settle(&mut bob);
        let shown = bob
            .substring(
                bob_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        if shown.contains("Alice was here.") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(
            waited < 500,
            "a late joiner never adopted the live edit: {shown:?}"
        );
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut bob,
        "Bob too. "
    ));
    let mut waited = 0;
    loop {
        settle(&mut alice);
        settle(&mut bob);
        let alice_shown = alice
            .substring(
                alice_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        let bob_shown = bob
            .substring(
                bob_window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default();
        if alice_shown.contains("Bob too.") && alice_shown == bob_shown {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(
            waited < 500,
            "the buffers never converged: alice {alice_shown:?} bob {bob_shown:?}"
        );
    }
}

#[test]
fn a_new_session_is_a_live_chat_from_the_first_frame() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();

    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        data_dir: dir.path().join("data"),
        claude_binary: agent_host::testing::fake_cli_command(dir.path()),
        codex_binary: agent_host::testing::fake_codex_command(dir.path()),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
        ..agent_host::server::HostConfig::default()
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());

    engine.with_store(|store| store.put(workbench_shell::capi::ComposeNewWindows(true)));
    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let local = engine.register_agent_server("Local Backend", ahp_wire::client::Client::of(seat));
    engine.set_local_backend(local);
    let host_seat = fake_host::Seat::new();
    himark_plugins::install_host_callbacks(
        &mut engine,
        HimarkHostCallbacks {
            ctx: host_seat.ctx(),
            pick_files: Some(fake_host::pick_files),
            pick_save: Some(fake_host::pick_save),
            fetch_document: Some(fake_host::fetch_document),
            store_document: Some(fake_host::store_document),
            list_directory: Some(fake_host::list_directory),
            subscribe: None,
            unsubscribe: None,
            set_clipboard: None,
            open_url: None,
        },
    );
    // Production registers the local backend in the ENTRY, before the
    // shell can add a window — the window comes after here too, so
    // its `session.new` has a host to create on.
    let window = WindowEngine::open_window(&mut engine);
    let root = dir.path().join("files");
    std::fs::create_dir_all(&root).expect("files root");
    let fs = HostedFs { root, _dir: dir };

    // The composer form is gone (new_session.rs, burned 2026-10-10):
    // a fresh window CREATES its session immediately and fronts the
    // REGULAR chat; the first message is an ordinary send, and the
    // per-session knobs live in the session toolbar.
    let mut surface = gfx_raster::raster_tuple((1200, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(600.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle_until(
        engine_mut(&mut engine),
        "the fresh window's session stood",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                .map(|entity| workbench_shell::workspace::entity_session(&entity))
                .filter(|session| session.names_session())
                .is_some_and(|session| {
                    ahp_session::session::agents::Agents::channel(engine.store(), &session)
                        .is_some()
                })
        },
    );
    let first = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("window"),
    );

    settle_until(
        engine_mut(&mut engine),
        "the chat panel fronted, ready and seeded",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            shown_chat(engine)
                .is_some_and(|chat| chat.ready() && chat.toolbar_probe().model.picked.is_some())
        },
    );

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "Build me a parser"
    ));
    assert!(workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        }
    ));
    settle_until(
        engine_mut(&mut engine),
        "the prompt landed in the transcript",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            chat_transcript(engine).is_some_and(|rows| {
                rows.iter().any(|(_, cells)| {
                    cells
                        .iter()
                        .any(|(_, text)| text.contains("Build me a parser"))
                })
            })
        },
    );

    // `session.new` over a live session: a FRESH session takes the
    // window and its chat fronts, seeded from the one it replaces.
    let app_window = engine.sole_window();
    assert!(engine.perform_registered(app_window, "session.new"));
    settle_until(
        engine_mut(&mut engine),
        "the next session took the window",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                .map(|entity| workbench_shell::workspace::entity_session(&entity))
                .filter(|session| session.names_session() && *session != first)
                .is_some_and(|session| {
                    ahp_session::session::agents::Agents::channel(engine.store(), &session)
                        .is_some()
                })
        },
    );
    settle_until(
        engine_mut(&mut engine),
        "the fresh session's chat fronted",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            shown_chat(engine).is_some_and(|chat| chat.toolbar_probe().model.picked.is_some())
        },
    );
    let _ = &fs;
    let _ = &host_seat;
}

fn engine_mut(engine: &mut HimarkEngine) -> &mut HimarkEngine {
    engine
}

#[test]
fn a_dirless_session_gains_a_folder_and_switches_edits() {
    let _host = HOSTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().expect("hosted fs");
    std::env::set_var("HIMARK_HOST_HOME", dir.path().join("home"));
    let socket = dir.path().join("backend.sock");
    let serving = socket.clone();
    let data_dir = dir.path().join("data");
    let config = agent_host::server::HostConfig {
        abandoned_patience: agent_host::server::HostConfig::ABANDONED_PATIENCE,
        documents: true,
        data_dir: data_dir.clone(),
        claude_binary: agent_host::testing::fake_cli_command(dir.path()),
        claude_home: dir.path().join("dot-claude"),
        codex_home: dir.path().join("dot-codex"),
        shell: "/bin/sh".to_owned(),
        fsp_binary: None,
        fsp_data_dir: dir.path().join("fsp"),
        ceh: None,
        language_servers: Vec::new(),
        ..agent_host::server::HostConfig::default()
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("backend runtime");
        let backend = agent_host::server::Host::new(config);
        let _ = runtime.block_on(backend.bind(&serving));
    });
    let mut waited = 0;
    while !socket.exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
        waited += 1;
        assert!(waited < 500, "the backend never bound its socket");
    }

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());

    engine.with_store(|store| store.put(workbench_shell::capi::ComposeNewWindows(true)));
    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let local = engine.register_agent_server("Local Backend", ahp_wire::client::Client::of(seat));
    engine.set_local_backend(local);
    let host_seat = fake_host::Seat::new();
    himark_plugins::install_host_callbacks(
        &mut engine,
        HimarkHostCallbacks {
            ctx: host_seat.ctx(),
            pick_files: Some(fake_host::pick_files),
            pick_save: Some(fake_host::pick_save),
            fetch_document: Some(fake_host::fetch_document),
            store_document: Some(fake_host::store_document),
            list_directory: Some(fake_host::list_directory),
            subscribe: None,
            unsubscribe: None,
            set_clipboard: None,
            open_url: None,
        },
    );
    // Production registers the local backend in the ENTRY, before the
    // shell can add a window — the window comes after here too, so
    // its `session.new` has a host to create on.
    let window = WindowEngine::open_window(&mut engine);
    let root = dir.path().join("files");
    std::fs::create_dir_all(&root).expect("files root");
    let fs = HostedFs { root, _dir: dir };

    // The window's session auto-creates (compose_new_windows fires
    // `session.new`); no prompt is needed for this test's subject.
    let mut surface = gfx_raster::raster_tuple((1200, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(600.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    settle_until(engine_mut(&mut engine), "the session opened", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(600.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .map(|entity| workbench_shell::workspace::entity_session(&entity))
            .filter(|session| session.names_session())
            .is_some_and(|session| {
                ahp_session::session::agents::Agents::channel(engine.store(), &session).is_some()
            })
    });
    let session = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("window"),
    );
    assert!(
        ahp_session::session::agents::Agents::channel(engine.store(), &session)
            .expect("the session channel mirror")
            .working_directories
            .is_empty(),
        "born without a directory"
    );

    let toolbar = |engine: &HimarkEngine| -> ahp_chat::session_toolbar::ToolbarProbe {
        shown_chat(engine).expect("the chat panel").toolbar_probe()
    };
    settle_until(engine_mut(&mut engine), "the toolbar seeded", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(600.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
        shown_chat(engine).is_some_and(|chat| {
            let toolbar = chat.toolbar_probe();
            toolbar.model.picked.is_some() && toolbar.edits.picked.is_some()
        })
    });

    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(600.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);
    let seeded = toolbar(&engine);
    assert_eq!(seeded.model.picked.as_deref(), Some("Fable"));
    assert_eq!(seeded.edits.picked.as_deref(), Some("Ask first"));

    let edits_cell = seeded.cells[2];

    let window_chrome = editor::env::Themes::of(engine.store())
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    let (strip_x, strip_y) = (seeded.origin.0, seeded.origin.1 + window_chrome);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        strip_x + edits_cell.0 + edits_cell.1 * 0.5,
        strip_y + Pt(10.0),
        Pt(600.0),
        Pt(400.0),
    ));
    assert!(toolbar(&engine).edits.open, "the EDITS menu stands");

    let row_h = editor::env::Themes::of(engine.store())
        .part(::hikit::chrome::ComboChrome::KEY)
        .menu_row_height;
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        strip_x + edits_cell.0 + Pt(10.0),
        strip_y - row_h * 2.5 - Pt(0.5),
        Pt(600.0),
        Pt(400.0),
    ));
    assert!(!toolbar(&engine).edits.open, "the pick dismissed the menu");
    assert_eq!(
        toolbar(&engine).edits.picked.as_deref(),
        Some("Accept edits")
    );

    // More than one session dir can exist (the host's local-fs
    // session persists a manifest too): scan them ALL — polling
    // whichever `read_dir` yields first is a coin flip.
    let manifests = || -> Vec<String> {
        std::fs::read_dir(data_dir.join("sessions"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("session.json")).ok())
            .collect()
    };
    settle_until(
        engine_mut(&mut engine),
        "the permission persisted",
        |engine| {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            manifests()
                .iter()
                .any(|manifest| manifest.contains("\"permissionMode\": \"acceptEdits\""))
        },
    );

    // The composer button is gone — adding a folder is a palette
    // command now.
    let window_id = engine.sole_window();
    assert!(engine.perform_registered(window_id, "session.add-folder"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &host_seat);
    assert!(engine.host_picked(request, vec![fs.dir(&[])]));
    // The settle that flakes on CI (linux-leaning) and has never been
    // caught with its breadcrumbs in hand: on deadline, dump BOTH ends
    // of the chain — the client's channel mirror and the host's log —
    // so the failing run names the dead link itself.
    {
        // The window's session is NOT fixed for the run: the composer
        // mints an UNLISTED PLACEHOLDER first, and Start reuses it only
        // when it is already created — otherwise it creates the real
        // session beside it and `PlaceholderCreated`/`switch_session`
        // rekeys the window (new_session.rs). The grant follows the
        // WINDOW, so the wait must re-read its session every pass; the
        // id captured back at "the session opened" can be the dead
        // placeholder, and waiting on that mirror never lands.
        let current = |engine: &HimarkEngine| {
            workbench_shell::workspace::entity_session(
                workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                    .expect("window"),
            )
        };
        let landed = |engine: &HimarkEngine| {
            ahp_session::session::agents::Agents::channel(engine.store(), &current(engine))
                .is_some_and(|channel| {
                    channel
                        .working_directories
                        .iter()
                        .any(|held| held.contains("files"))
                })
        };
        let started = std::time::Instant::now();
        loop {
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(600.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(&mut engine);
            if landed(&engine) {
                break;
            }
            if started.elapsed() > std::time::Duration::from_secs(30) {
                let now = current(&engine);
                let mirror = ahp_session::session::agents::Agents::channel(engine.store(), &now)
                    .map(|channel| {
                        (
                            channel
                                .working_directories
                                .iter()
                                .cloned()
                                .collect::<Vec<_>>(),
                            channel.chats.len(),
                        )
                    });
                let live = ahp_session::session::agents::Agents::live_session(engine.store(), &now);
                // The host's persisted manifest is the chain's far
                // end: folder IN the manifest but not the mirror means
                // the host applied it and the client drain lost it;
                // folder MISSING means the dispatch never landed (a
                // refusal prints "[hihost] ... REFUSED" above).
                panic!(
                    "never settled: the granted folder landed (waited {:?})\n\
                     window session: {now:?} (opened as {session:?}) live: {live:?}\n\
                     channel mirror (folders, chats): {mirror:?}\n\
                     host manifests: {:?}",
                    started.elapsed(),
                    manifests()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    // The folder is in the mirror as soon as it is applied; the host
    // saves it when the dispatch reaches it.
    let started = std::time::Instant::now();
    while !manifests()
        .iter()
        .any(|manifest| manifest.contains("files"))
    {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "the grant persisted: {:?}",
            manifests()
        );
        settle(&mut engine);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn an_existing_session_row_pick_switches_and_remounts_the_chat() {
    std::env::set_var("HIMARK_AGENT_LATENCY_MS", "0");
    std::env::set_var("HIMARK_AHP_URL", "ws://127.0.0.1:9/unreachable");
    let dir = tempfile::tempdir().expect("tempdir");
    let stub = agent_host::testing::fake_cli_command(dir.path());
    let host = spawn_host(dir.path(), &stub);
    let socket = host.socket.clone();

    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    let seat = std::sync::Arc::new(ahp_wire::wire::WireHost::at(
        ahp_wire::wire::test_runtime(),
        himark_plugins::test_connector(),
        format!("unix:{}", socket.display()),
    ));
    let _ours = engine.register_agent_server("himark Host", ahp_wire::client::Client::of(seat));
    let workdir = dir.path().to_owned();
    hiahp::higent::flows::AgentFlows::install_new_session(
        &mut engine.store_mut(),
        std::sync::Arc::new(move |server| {
            std::sync::Arc::new(StubNewSession {
                server,
                directory: format!("file://{}", workdir.display()),
            })
        }),
    );
    // A draw is a FRAME: the shells tick the animation clock once
    // per display frame, and the drawer's content slides in on those
    // ticks — an untipped clock leaves it parked off-screen, unpainted,
    // and its paint-side Boot never builds the rows.
    let clock = std::cell::Cell::new(0.0f64);
    let pump = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| {
        for _ in 0..6 {
            clock.set(clock.get() + 8.33);
            let _ = engine.animation_tick(clock.get());
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(550.0),
                Pt(400.0),
                gfx::Density(2.0),
            );
            settle(engine);
        }
    };
    let mounted =
        |engine: &HimarkEngine| -> Option<ahp_chat::chat::ChatPanel> { shown_chat(engine) };
    let current = |engine: &HimarkEngine| -> ahp_wire::SessionId {
        workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                .expect("window"),
        )
    };

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut plus = None;
    for _ in 0..30 {
        pump(&mut engine, &mut surface);
        let rows = drawer_rows(&engine).expect("the agents drawer is up");
        let settled = !rows.iter().any(|(label, _)| label.contains("connecting"));
        plus = host_plus_row(&engine).filter(|_| settled);
        if plus.is_some() {
            break;
        }
    }
    pick_drawer_row(&mut engine, plus.expect("the himark host row connected"));
    let mut waited = 0;
    while mounted(&engine).is_none_or(|chat| !chat.ready()) && waited < 50 {
        pump(&mut engine, &mut surface);
        waited += 1;
    }
    assert!(
        mounted(&engine).is_some_and(|chat| chat.ready()),
        "the created session's chat mounted as a workbench panel"
    );
    let created = current(&engine);

    // A session nobody prompted is a PLACEHOLDER the drawer hides;
    // an EXISTING session has had its first word — the host retitles
    // it on that prompt, and the catalog hears.
    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "an existing session"
    ));
    assert!(workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        }
    ));
    let titled = |engine: &HimarkEngine| {
        ahp_session::session::state::Hosts::host(engine.store(), created.host)
            .and_then(|host| host.summary(&created.session).cloned())
            .is_some_and(|summary| !ahp_session::session::summary::is_placeholder(&summary))
    };
    let mut waited = 0;
    while !titled(&engine) && waited < 200 {
        pump(&mut engine, &mut surface);
        std::thread::sleep(std::time::Duration::from_millis(5));
        waited += 1;
    }
    assert!(titled(&engine), "the first prompt retitled the session");

    struct SwitchScratch;
    impl himark::commands::HimarkCommand for SwitchScratch {
        fn id(&self) -> &'static str {
            "test.switch-scratch"
        }
        fn name(&self) -> String {
            "Switch Scratch".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            _ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let target = ahp_wire::SessionId::mint_scratch(store);
            workbench_shell::app::switch_session(store, window, target, fx);
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        engine.sole_window(),
        std::sync::Arc::new(SwitchScratch),
    )]));
    pump(&mut engine, &mut surface);
    assert_ne!(current(&engine), created, "the scratch took the window");

    assert!(engine.perform_command_at(Some(window), "agent.toggle-agents"));
    let mut session_row = None;
    for _ in 0..30 {
        pump(&mut engine, &mut surface);
        // The catalog is ONE recency list across hosts; the session
        // this test created is found by its key, not its place.
        session_row = drawer_panel(&engine).and_then(|panel| panel.session_row(&created));
        if session_row.is_some() {
            break;
        }
    }
    pick_drawer_row(
        &mut engine,
        session_row.expect("the existing session lists in the drawer"),
    );
    let mut waited = 0;
    while (current(&engine) != created || mounted(&engine).is_none()) && waited < 50 {
        pump(&mut engine, &mut surface);
        waited += 1;
    }
    assert_eq!(current(&engine), created, "the pick switched the window");
    assert!(
        mounted(&engine).is_some(),
        "the existing session's chat panel rode its workbench home"
    );
}

#[test]
fn the_graph_section_expands_commits_and_commits_from_the_box() {
    let (_host, mut engine, window, _fs) = hosted_engine();

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "one\n").unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first commit"]);
    std::fs::write(root.join("README.md"), "one\ntwo\n").unwrap();
    sh(&["commit", "-q", "-am", "second commit"]);
    std::fs::write(root.join("README.md"), "one\ntwo\nworking\n").unwrap();
    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments,
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "history.view"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    for ms in [0.0, 1_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
    }
    let rows = |engine: &HimarkEngine| {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window()).and_then(
            |entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            },
        )
    };
    let painted_rows = |engine: &mut HimarkEngine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        rows(engine)
    };

    settle_until(&mut engine, "the graph landed", |engine| {
        painted_rows(engine).is_some_and(|rows| {
            rows.iter()
                .any(|(_, label, _)| label.starts_with("second commit"))
        })
    });
    let listed = rows(&engine).expect("the dock is up");

    assert_eq!(listed[0].0, 0, "the root sits at depth 0: {listed:?}");
    assert!(
        listed[0].1.contains("main"),
        "the root carries the branch: {listed:?}"
    );
    let second_at = listed
        .iter()
        .position(|(_, label, _)| label.starts_with("second commit"))
        .expect("the newest commit row");
    assert_eq!(second_at, 1, "newest first: {listed:?}");

    let row_y = history_row_y(&engine, second_at);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(45.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    settle_until(&mut engine, "the commit's files landed", |engine| {
        painted_rows(engine).is_some_and(|rows| {
            rows.iter()
                .any(|(depth, label, pick)| *depth == 2 && label.starts_with("README.md") && *pick)
        })
    });
    let listed = rows(&engine).expect("the dock is up");
    let file_at = listed
        .iter()
        .position(|(depth, label, _)| *depth == 2 && label.starts_with("README.md"))
        .expect("the commit's file row");

    let row_y = history_row_y(&engine, file_at);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(45.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    settle_until(&mut engine, "the commit diff mounted", |engine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let mut built = false;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                built = matches!(
                    canvas.source(),
                    changesview::hichanges::CanvasSource::Commit { .. }
                ) && canvas
                    .probe_rows(engine.store())
                    .iter()
                    .any(|(title, phase, _)| {
                        title == "README.md" && *phase == canvas::canvas::RowPhase::Built
                    });
            }
        });
        built
    });

    // The commit canvas heads with the commit's message and author.
    {
        let mut banner = None;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = panel
                .as_any()
                .downcast_ref::<::canvas::commit_face::CommitFace>()
            {
                banner = canvas.probe_block();
            }
        });
        let (message, author) = banner.expect("the commit banner heads the canvas");
        assert!(
            message.starts_with("second commit"),
            "the banner carries the message: {message:?}"
        );
        assert!(
            author.contains("Test") && author.contains("test@example.com"),
            "…and the author: {author:?}"
        );
    }

    // The banner's message box is a REAL editor: a click focuses it
    // and the keyboard lands in the document.
    {
        let commit_banner = |engine: &HimarkEngine| {
            let mut shot = None;
            engine.for_each_plugin_panel(&mut |panel| {
                if let Some(canvas) = panel
                    .as_any()
                    .downcast_ref::<::canvas::commit_face::CommitFace>()
                {
                    shot = canvas.probe_block();
                }
            });
            shot
        };
        let chrome_top = editor::env::Themes::of(engine.store())
            .part(::hikit::chrome::ToolbarChrome::KEY)
            .height;
        assert!(workbench_shell::test_driver::click(
            &mut engine,
            Pt(30.0),
            chrome_top + Pt(7.0),
            Pt(450.0),
            Pt(350.0)
        ));
        assert!(workbench_shell::test_driver::type_text(
            &mut engine,
            "amended "
        ));
        let (message, _) = commit_banner(&engine).expect("the commit banner");
        assert!(
            message.contains("amended"),
            "typing lands in the banner box: {message:?}"
        );
    }

    let history_cursor = |engine: &HimarkEngine| {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window()).and_then(
            |entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .and_then(|view| view.cursor_name())
            },
        )
    };
    let listed = rows(&engine).expect("the dock is up");
    let second_at = listed
        .iter()
        .position(|(_, label, _)| label.starts_with("second commit"))
        .expect("the commit row stands");
    let row_y = history_row_y(&engine, second_at);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(45.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    let before_step = history_cursor(&engine);
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Down,
        imba::event::Modifiers::default(),
    );
    let after_step = history_cursor(&engine);
    assert!(after_step.is_some(), "the graph tree holds a cursor");
    assert_ne!(
        before_step, after_step,
        "Down stepped the graph's cursor — the section held the keys"
    );

    assert!(engine.perform_command_at(Some(window), "changes.view"));
    for ms in [3_000.0, 4_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
    }
    // The commit composer lives in the working-copy CANVAS's first
    // row now: pick the changed file, the canvas opens, the box heads
    // the list.
    settle_until(&mut engine, "the changed row listed", |engine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            })
            .is_some_and(|rows| {
                rows.iter().any(|(depth, label, pick)| {
                    *depth == 1 && label.starts_with("README.md") && *pick
                })
            })
    });
    let row_y = changes_row_y(&engine, 1);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x(Pt(45.0)),
        row_y,
        Pt(450.0),
        Pt(350.0)
    ));
    let composer = |engine: &HimarkEngine| {
        let mut shot = None;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = panel
                .as_any()
                .downcast_ref::<::canvas::changes_face::ChangesFace>()
            {
                shot = Some(canvas.probe_composer());
            }
        });
        shot
    };
    settle_until(&mut engine, "the composer banner stands", |engine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        composer(engine).is_some()
    });

    let chrome_top = editor::env::Themes::of(engine.store())
        .part(::hikit::chrome::ToolbarChrome::KEY)
        .height;
    // The SUMMARY strip heads the face and the composer stands under
    // it — click under the strip, in the box's own zone.
    let strip = ::canvas::diff_summary::strip_height(engine.store(), &engine.ui_ctx());
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        Pt(30.0),
        chrome_top + strip + Pt(7.0),
        Pt(450.0),
        Pt(350.0)
    ));
    assert!(
        composer(&engine).expect("the composer").0,
        "the well click focused the box"
    );
    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "wired commit"
    ));
    assert_eq!(
        composer(&engine).expect("the composer").1,
        "wired commit",
        "typing lands in the box"
    );

    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Backspace,
        imba::event::Modifiers::default(),
    );
    assert_eq!(
        composer(&engine).expect("the composer").1,
        "wired commi",
        "keymap commands route to the box editor"
    );
    assert!(workbench_shell::test_driver::type_text(&mut engine, "t"));
    let _ = workbench_shell::test_driver::key(
        &mut engine,
        imba::event::Key::Enter,
        imba::event::Modifiers {
            command: true,
            ..Default::default()
        },
    );
    settle_until(&mut engine, "the working tree emptied", |engine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            })
            .is_some_and(|rows| {
                rows.iter()
                    .any(|(depth, label, _)| *depth == 1 && label == "no changes")
            })
    });

    assert!(engine.perform_command_at(Some(window), "history.view"));
    settle_until(&mut engine, "the box's commit topped the graph", |engine| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        rows(engine).is_some_and(|rows| {
            rows.iter()
                .any(|(_, label, _)| label.starts_with("wired commit"))
        })
    });
}

#[test]
#[ignore = "profiling probe; run with --ignored --nocapture"]
fn diff_resize_probe_over_real_code() {
    let (_host, mut engine, window, _fs) = hosted_engine();

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);

    let unit = std::fs::read_to_string("frontend/plugins/hidiff/src/lib.rs")
        .unwrap_or_else(|_| "fn main() { println!(\"x\"); }\n".repeat(2_000));
    let body: String = std::iter::repeat(unit.as_str()).take(40).collect();
    std::fs::write(root.join("big.rs"), &body).unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "first"]);

    let edited = format!("{body}\n// the one edited line at the end\n");
    std::fs::write(root.join("big.rs"), &edited).unwrap();
    eprintln!("[probe] big.rs: {} bytes", edited.len());

    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments,
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "changes.view"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1400, 900)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(700.0),
        Pt(450.0),
        gfx::Density(2.0),
    );
    for ms in [0.0, 1_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
    }
    settle_until(&mut engine, "the changed file landed", |engine| {
        let mut paint = gfx_raster::raster_tuple((1400, 900)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(700.0),
            Pt(450.0),
            gfx::Density(2.0),
        );
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()
                    .and_then(|side| {
                        side.as_any()
                            .downcast_ref::<changesview::changes_view::ChangesPane>()
                    })
                    .and_then(|pane| {
                        changesview::hichanges::Changes::view_ref(
                            engine.store(),
                            pane.changes(),
                            pane.view(),
                        )
                    })
                    .map(|view| view.rows())
            })
            .is_some_and(|rows| {
                rows.iter()
                    .any(|(depth, label, pick)| *depth == 1 && label.starts_with("big.rs") && *pick)
            })
    });

    let row_y = changes_row_y(&engine, 1);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(Pt(700.0), Pt(45.0)),
        row_y,
        Pt(700.0),
        Pt(450.0)
    ));
    settle_until(&mut engine, "the diff pane mounted", |engine| {
        let mut mounted = false;
        engine.for_each_plugin_panel(&mut |panel| {
            mounted |= panel.as_any().is::<canvas::diff_pane::DiffPanelView>();
        });
        mounted
    });
    let started = std::time::Instant::now();
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(700.0),
        Pt(450.0),
        gfx::Density(2.0),
    );
    eprintln!("[probe] settled frame: {:?}", started.elapsed());

    for _ in 0..40 {
        settle(&mut engine);
    }
    let started = std::time::Instant::now();
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(700.0),
        Pt(450.0),
        gfx::Density(2.0),
    );
    eprintln!("[probe] post-repair frame: {:?}", started.elapsed());

    let resize_leg =
        |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface, label: &str, scale: f32| {
            let mut frames = Vec::new();
            for step in 0..16 {
                let width = Pt(700.0 - (step as f32 + 1.0) * 6.0);
                let started = std::time::Instant::now();
                let _ = engine.draw(
                    window,
                    &surface.canvas(),
                    width,
                    Pt(450.0),
                    gfx::Density(scale),
                );
                frames.push(started.elapsed());
                settle(engine);
            }
            frames.sort();
            eprintln!(
                "[probe] {label}: resize p50={:?} worst={:?}",
                frames[frames.len() / 2],
                frames.last().unwrap()
            );
        };
    resize_leg(&mut engine, &mut surface, "sole pane @1x", 1.0);
    resize_leg(&mut engine, &mut surface, "sole pane @2x", 2.0);

    assert!(engine.perform_command_at(Some(window), "workbench.split-pane"));
    settle(&mut engine);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(700.0),
        Pt(450.0),
        gfx::Density(2.0),
    );
    resize_leg(&mut engine, &mut surface, "split @1x", 1.0);
    resize_leg(&mut engine, &mut surface, "split @2x", 2.0);
}

#[test]
fn a_drain_hands_the_ui_thread_back_mid_burst() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    engine.set_drain_pacing(8, std::time::Duration::ZERO);
    for subscription in 1..=64u64 {
        assert!(
            engine.file_changed(documents::watch::Subscription(subscription)),
            "the landing queued"
        );
    }
    assert_eq!(engine.queued_landings(), 64);

    assert!(engine.drain(), "the pass performed work");
    assert_eq!(
        engine.queued_landings(),
        56,
        "ONE chunk performed, then the thread went back — the burst is \
         not drained to empty inside a single call"
    );

    let mut passes = 1;
    while engine.queued_landings() > 0 {
        engine.drain();
        passes += 1;
        assert!(passes < 32, "the lane never emptied");
    }
    assert_eq!(passes, 8, "64 landings, 8 per pass");

    engine.set_drain_pacing(8, std::time::Duration::from_secs(1));
    for subscription in 1..=64u64 {
        assert!(engine.file_changed(documents::watch::Subscription(subscription)));
    }
    assert!(engine.drain());
    assert_eq!(
        engine.queued_landings(),
        0,
        "the burst finished in one pass"
    );
}

#[test]
fn a_markdown_image_shows_under_its_line() {
    let (_host, mut engine, window, fs) = hosted_engine();

    let png = {
        let mut surface = gfx_raster::raster_tuple((6, 3)).expect("surface");
        surface.canvas().clear(gfx::Color::GREEN);
        surface.snapshot().encode_png().expect("encoded")
    };
    fs.write_bytes(&["shot.png"], &png);
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["page.md"],
        "# Page\n\n![a screenshot](shot.png)\n",
    );
    settle_until(&mut engine, "the picture loaded under its line", |engine| {
        let store = engine.store();
        documents::OpenDocuments::list(store, engine.sole_documents())
            .into_iter()
            .any(|entity| {
                let document = entity.1.document();
                let len = document.text().byte_count() as u32;
                document.all_inlays_in(0..len).iter().any(|interval| {
                    interval
                        .inlay
                        .view_as::<himarkdown::image::ImageInlay>()
                        .is_some_and(|picture| {
                            interval.inlay.mode() == editor::markup::InlayMode::Under
                                && picture.reference() == "shot.png"
                                && picture.intrinsic().width == Pt(6.0)
                                && picture.intrinsic().height == Pt(3.0)
                        })
                })
            })
    });
}

#[test]
fn hover_rest_mounts_a_markdown_popup_over_the_word() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["hover.rs"],
        "let value = other;\n",
    );
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    struct FakeHover;
    impl imba::effect::EffectHandler<::editor::hover::HoverEffect> for FakeHover {
        async fn handle(
            &self,
            _effect: ::editor::hover::HoverEffect,
        ) -> Option<::editor::hover::HoverInfo> {
            Some(::editor::hover::HoverInfo {
                markdown: "```rust\nfn value()\n```\n\ndocs for value".to_owned(),
            })
        }
    }
    engine.register_handler::<::editor::hover::HoverEffect>(FakeHover);

    let sole = engine.sole_window();
    let (x, y, w, h) = engine
        .with_ime_client(
            himark::bridge::ViewBridgeId::from_raw(sole.raw()),
            |client| client.first_rect(4, 5),
        )
        .expect("focused editor")
        .expect("the word is on screen");
    assert!(
        engine
            .mouse_move(window, x + w * 0.5, y + h * 0.5, 0)
            .changed,
        "the move over text must be consumed"
    );
    fn popup_standing(engine: &mut HimarkEngine) -> bool {
        let (document_id, editor_id) = engine.focused_editor_id();
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), document_id)
            .is_some_and(|document| document.hover(editor_id).open())
    }

    settle(&mut engine);
    assert!(
        !popup_standing(&mut engine),
        "no card before the rest matures"
    );

    let rest = |engine: &mut HimarkEngine| {
        for at in [0.0, 500.0, 1_000.0, 1_500.0] {
            let _ = workbench_shell::test_driver::animate(
                engine,
                imba::anim::AnimationClock::from_millis(at),
            );
        }
    };
    rest(&mut engine);
    settle_until(&mut engine, "the hover popup mounted", popup_standing);

    for _ in 0..3 {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        settle(&mut engine);
    }
    assert!(
        popup_standing(&mut engine),
        "painting frames must not dismiss the card"
    );

    let _ = engine.mouse_move(window, x + w * 0.5, Pt(345.0), 0).changed;
    settle(&mut engine);
    assert!(
        !popup_standing(&mut engine),
        "leaving the text must dismiss the card"
    );

    assert!(engine.perform_command_at(Some(window), "workbench.split-pane"));
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);
    for side in [0.25f32, 0.75] {
        let _ = engine.mouse_down(window, Pt(450.0) * side, y + h * 0.5, 0, 1);
        let _ = engine.mouse_up(window, Pt(450.0) * side, y + h * 0.5);
        settle(&mut engine);
        let (x, y, w, h) = engine
            .with_ime_client(
                himark::bridge::ViewBridgeId::from_raw(sole.raw()),
                |client| client.first_rect(4, 5),
            )
            .expect("focused editor")
            .expect("the word is on screen after the split");
        assert!(
            engine
                .mouse_move(window, x + w * 0.5, y + h * 0.5, 0)
                .changed
        );
        rest(&mut engine);
        settle_until(
            &mut engine,
            "the hover popup mounted beside a sibling pane",
            popup_standing,
        );

        let _ = engine.mouse_move(window, x + w * 0.5, Pt(345.0), 0).changed;
        settle(&mut engine);
    }

    let (x, y, w, h) = engine
        .with_ime_client(
            himark::bridge::ViewBridgeId::from_raw(sole.raw()),
            |client| client.first_rect(4, 5),
        )
        .expect("focused editor")
        .expect("the word is on screen");
    assert!(
        engine
            .mouse_move(window, x + w * 0.5, y + h * 0.5, 0)
            .changed
    );
    rest(&mut engine);
    settle_until(
        &mut engine,
        "the card stood before the cover",
        popup_standing,
    );
    assert!(engine.perform_command_at(Some(window), "peeker.toggle"));
    settle(&mut engine);
    let _ = engine
        .mouse_move(window, x + w * 0.5 + Pt(0.5), y + h * 0.5, 0)
        .changed;
    settle(&mut engine);
    assert!(
        !popup_standing(&mut engine),
        "a covered pane's card dismisses on the first missed tick"
    );
    let _ = engine
        .mouse_move(window, x + w * 0.5, y + h * 0.5, 0)
        .changed;
    rest(&mut engine);
    settle(&mut engine);
    assert!(
        !popup_standing(&mut engine),
        "no card mounts beneath a covering modal"
    );
}

#[test]
fn the_two_call_cut_protocol_cuts_once_and_fills_the_pasteboard() {
    // The apple host asks twice — a sizing probe, then the fill
    // (`sizedString`). Cut deletes the selection, so a naive second
    // run finds nothing and the pasteboard stays empty; the probe
    // must cut once and the fill must drain the stash.
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    // The fresh scratch pane holds text focus: type, then cmd-a.
    let body = "the text about to be cut";
    assert!(engine.text_input(window, body));
    assert!(
        engine.key_down(window, u32::from('a'), himark_plugins::HIMARK_MOD_COMMAND),
        "cmd-a selects all"
    );

    let two_call_cut = |engine: &mut HimarkEngine| -> Option<String> {
        let engine: *mut HimarkEngine = engine;
        let needed = unsafe {
            himark_plugins::himark_cut(
                engine,
                himark_plugins::bridges::HimarkBridge { raw: window.raw() },
                std::ptr::null_mut(),
                0,
            )
        };
        if needed == 0 {
            return None;
        }
        let mut buffer = vec![0 as std::ffi::c_char; needed];
        let written = unsafe {
            himark_plugins::himark_cut(
                engine,
                himark_plugins::bridges::HimarkBridge { raw: window.raw() },
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        assert_eq!(written, needed, "the fill answers what the probe sized");
        let bytes: Vec<u8> = buffer.iter().map(|byte| *byte as u8).collect();
        Some(String::from_utf8(bytes).expect("utf8"))
    };

    assert_eq!(
        two_call_cut(&mut engine).as_deref(),
        Some(body),
        "the pasteboard gets the selection"
    );
    assert_eq!(
        engine.clipboard_copy(window),
        None,
        "the selection was consumed by the cut"
    );
    assert_eq!(
        two_call_cut(&mut engine),
        None,
        "a second cut with nothing selected sizes to zero"
    );
}

/// Mode one, end to end: with a documents-extension host the CLIENT
/// stops watching the file — the host reloads the mirror on disk
/// changes and broadcasts its own edit, which reaches the buffer
/// through the document channel alone.
#[test]
fn a_hosted_documents_disk_change_arrives_through_the_channel() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["agent.md"],
        "alpha\nbeta\n",
    );

    // The document channel goes live: the host owns the file now.
    settle_until(&mut engine, "the channel went live", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .any(|(id, entity)| {
                entity.name() == "agent.md"
                    && on_channel(engine, id)
            })
    });
    let document_id = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(_, entity)| entity.name() == "agent.md")
        .map(|(id, _)| id)
        .expect("the open");
    // The agent writes the file behind everyone's back.
    fs.write(&["agent.md"], "alpha\nAGENT\nbeta\n");

    settle_until(&mut engine, "the host's edit landed", |engine| {
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), document_id)
            .is_some_and(|document| {
                let mut view = document.text().view();
                let end = view.byte_count().min(u32::MAX as usize) as u32;
                view.substring(0..end) == "alpha\nAGENT\nbeta\n"
            })
    });
}

/// The regression that shipped 2026-09-15: every external change
/// applied TWICE. Emacs-style saves (write a temp file, rename it
/// over the target), repeated edits, local typing interleaved, and
/// FULL-EQUALITY assertions — `contains` hid the duplication.
#[test]
fn repeated_external_saves_land_exactly_once_each() {
    let (_host, mut engine, window, fs) = hosted_engine();
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["emacs.md"],
        "alpha\nbeta\n",
    );
    settle_until(&mut engine, "the channel went live", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .any(|(id, entity)| {
                entity.name() == "emacs.md"
                    && on_channel(engine, id)
            })
    });
    let document_id = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(_, entity)| entity.name() == "emacs.md")
        .map(|(id, _)| id)
        .expect("the open");

    let emacs_save = |fs: &HostedFs, text: &str| {
        let target = fs.path(&["emacs.md"]);
        let temp = fs.path(&["#emacs.md.tmp#"]);
        std::fs::write(&temp, text).expect("temp write");
        std::fs::rename(&temp, &target).expect("rename over");
    };
    let text_of = |engine: &HimarkEngine| -> String {
        let document = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            document_id,
        )
        .expect("open");
        let mut view = document.text().view();
        let end = view.byte_count().min(u32::MAX as usize) as u32;
        view.substring(0..end)
    };
    // The ladder is the duplicate detector: byte-EQUALITY is each
    // step's settle condition, so a straggling second application
    // from step N corrupts step N+1's wait and fails it loudly. No
    // sleeps — a wrong text never settles.
    let landed = |engine: &mut HimarkEngine, expected: &str| {
        settle_until(engine, "the save landed byte-exact", |engine| {
            text_of(engine) == expected
        });
    };

    // Ladder one: a clean buffer follows repeated saves, once each.
    for expected in [
        "alpha\nONE\nbeta\n",
        "alpha\nONE\nTWO\nbeta\n",
        "alpha\nONE\nTWO\nbeta\nTHREE\n",
    ] {
        emacs_save(&fs, expected);
        landed(&mut engine, expected);
    }

    // Local typing joins the history and flows to the host's mirror.
    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "typed "
    ));
    settle(&mut engine);
    let merged = text_of(&engine);
    assert!(
        merged.starts_with("typed "),
        "the caret sat at 0: {merged:?}"
    );

    // Its echo (the buffer saved to disk) must change nothing — the
    // next ladder step's equality catches it if it does.
    emacs_save(&fs, &merged);

    // Ladder two: external saves over a document WITH history.
    for tail in ["FOUR\n", "FOUR\nFIVE\n"] {
        let expected = format!("{merged}{tail}");
        emacs_save(&fs, &expected);
        landed(&mut engine, &expected);
    }
}

/// The character-doubling regression: closing a document must
/// UNSUBSCRIBE its channel. A close used to abort the sync loop
/// mid-flight and leak the host-side subscription; reopening the
/// file subscribed AGAIN, every `document/applied` arrived once per
/// leaked row, and the rebase log applied the duplicates as foreign
/// edits — each typed character landed once per leak on top of
/// itself, and the shared applies kept the dirty flag stuck. Two
/// close/reopen cycles, then byte-exact typing: a duplicate never
/// settles.
#[test]
fn a_reopened_document_types_exactly_once() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let live = |engine: &HimarkEngine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(id, entity)| {
                entity.name() == "cycle.md"
                    && on_channel(engine, *id)
            })
            .map(|(id, _)| id)
    };

    for _ in 0..2 {
        open_picked(
            &mut engine,
            &_host.seat,
            window,
            &fs,
            &["cycle.md"],
            "alpha\n",
        );
        settle_until(&mut engine, "the channel went live", |engine| {
            live(engine).is_some()
        });
        assert_eq!(
            ahp_docsync::SyncClients::count(engine.store()),
            1,
            "one open, one sync loop"
        );
        assert!(engine.perform_command_at(Some(window), "workbench.close"));
        settle_until(&mut engine, "the close took the sync loop", |engine| {
            ahp_docsync::SyncClients::count(engine.store()) == 0
        });
    }

    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["cycle.md"],
        "alpha\n",
    );
    settle_until(&mut engine, "the channel went live again", |engine| {
        live(engine).is_some()
    });
    let document_id = live(&engine).expect("the reopened document");
    let text_of = |engine: &HimarkEngine| -> String {
        let document = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            document_id,
        )
        .expect("open");
        let mut view = document.text().view();
        let end = view.byte_count().min(u32::MAX as usize) as u32;
        view.substring(0..end)
    };

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "typed "
    ));
    settle_until(&mut engine, "the typed text landed byte-exact", |engine| {
        text_of(engine) == "typed alpha\n"
    });
    // The echo round trip is the duplicator's moment, and external
    // appends are the deterministic wait for it: the channel is
    // ordered, so by the time an external edit shows, the typed
    // echo — and every duplicate a leaked subscription would add —
    // has already applied. Byte-EQUALITY makes any duplicate fail
    // the ladder loudly. The external writes touch only the TAIL
    // (never the typed prefix), so the three-way merge has no shared
    // insert to race on, whichever of the echo and the reload lands
    // first.
    for (disk, expected) in [
        ("alpha\nONE\n", "typed alpha\nONE\n"),
        ("alpha\nONE\nTWO\n", "typed alpha\nONE\nTWO\n"),
    ] {
        fs.write(&["cycle.md"], disk);
        settle_until(&mut engine, "the append landed byte-exact", |engine| {
            text_of(engine) == expected
        });
    }
    assert_eq!(
        ahp_docsync::SyncClients::count(engine.store()),
        1,
        "one document, one sync loop"
    );
}

/// The user's exact repro (2026-09-15): open a WORKING-COPY DIFF of a
/// file first, then the file in a normal editor, then edit it
/// externally — the diff's fetch used to orphan a document channel
/// whose leaked subscription made every later broadcast apply twice.
#[test]
fn a_diff_opened_before_the_editor_does_not_double_reloads() {
    struct OpenWorkingDiff {
        old: editor::location::ResourceLocation,
        new: editor::location::ResourceLocation,
    }
    impl himark::commands::HimarkCommand for OpenWorkingDiff {
        fn id(&self) -> &'static str {
            "test.open-working-diff"
        }
        fn name(&self) -> String {
            "Open Working Diff".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            _ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let documents = workbench_shell::workspace::session_state(store, window)
                .expect("the test diff opens from a window with a session")
                .documents();
            let old =
                documents::diff_views::DiffSideInput::resolve(store, documents, self.old.clone());
            let new =
                documents::diff_views::DiffSideInput::resolve(store, documents, self.new.clone());
            fx.push(imba::effect::AnyEffect::new(
                workbench_shell::workspace::OpenDiffByLocationsEffect {
                    origin: himark::bridge::ViewBridgeId::from_raw(window.raw()),
                    documents,
                    old,
                    new,
                },
            ));
        }
    }

    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["old.md"], "alpha\n");
    fs.write(&["live.md"], "alpha\nbeta\n");

    // The diff FIRST — its sides fetch and register.
    let _ = engine.perform_batch(vec![workbench_shell::shell::windowed(
        himark_plugins::wid(window),
        std::sync::Arc::new(OpenWorkingDiff {
            old: fs.doc(&["old.md"]),
            new: fs.doc(&["live.md"]),
        }),
    )]);
    settle_until(&mut engine, "the diff registered its sides", |engine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .any(|(id, entity)| {
                entity.name() == "live.md"
                    && on_channel(engine, id)
            })
    });

    // THEN the normal editor.
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["live.md"],
        "alpha\nbeta\n",
    );
    let document_id = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(_, entity)| entity.name() == "live.md")
        .map(|(id, _)| id)
        .expect("the open");
    let text_of = |engine: &HimarkEngine| -> String {
        let document = documents::OpenDocuments::document_ref(
            engine.store(),
            engine.sole_documents(),
            document_id,
        )
        .expect("open");
        let mut view = document.text().view();
        let end = view.byte_count().min(u32::MAX as usize) as u32;
        view.substring(0..end)
    };

    // External edits, byte-exact, several in a row. Equality is the
    // settle condition: a duplicate from any step corrupts the next
    // step's wait — the ladder is the detector, no sleeps.
    for expected in [
        "alpha\nEXTERNAL\nbeta\n",
        "alpha\nEXTERNAL\nbeta\nMORE\n",
        "alpha\nEXTERNAL\nbeta\nMORE\nSTILL\n",
    ] {
        let target = fs.path(&["live.md"]);
        let temp = fs.path(&["#live.md.tmp#"]);
        std::fs::write(&temp, expected).expect("temp write");
        std::fs::rename(&temp, &target).expect("rename over");
        settle_until(&mut engine, "the external change landed once", |engine| {
            text_of(engine) == expected
        });
    }
}

#[test]
fn the_changes_hold_exactly_the_folders_of_the_session() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["project", "a.md"], "a\n");
    fs.write(&["other", "b.md"], "b\n");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    let session_of = |engine: &HimarkEngine| {
        workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                .expect("the window entity"),
        )
    };
    let names = |folders: Vec<editor::location::ResourceLocation>| -> Vec<String> {
        folders
            .iter()
            .map(|folder| folder.name().to_owned())
            .collect()
    };
    let session_names = |engine: &HimarkEngine| {
        names(ahp_session::session::folders::session_folders(
            engine.store(),
            &session_of(engine),
        ))
    };
    let changes_names = |engine: &HimarkEngine| {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        let state = workbench_shell::workspace::entity_state(&entity);
        names(changesview::hichanges::Changes::folders(
            engine.store(),
            state.changes(),
            state.folder_list(),
        ))
    };
    settle_until(&mut engine, "the folder session opened", |engine| {
        session_names(engine) == ["project"]
    });
    settle_until(&mut engine, "the changes took the folder", |engine| {
        changes_names(engine) == ["project"]
    });

    // The composer replaces the folder of the session.
    let session = session_of(&engine);
    assert!(engine.perform_batch(vec![himark::app::AppCommand::Verb(
        imba::command::Verb::Dynamic(Arc::new(hiahp::higent::folder_grant::ChatFoldersPicked {
            server: session.host,
            session: session.session.clone(),
            locations: vec![fs.dir(&["other"])],
        }))
    )]));
    settle_until(
        &mut engine,
        "the session holds the new folder only",
        |engine| session_names(engine) == ["other"],
    );
    settle(&mut engine);
    assert_eq!(
        changes_names(&engine),
        session_names(&engine),
        "the Changes dock shows a folder that the session does not hold"
    );
}

/// Two sessions on one folder read the same history channel over one
/// connection. Each keeps its own history, and each must hear a commit.
#[test]
fn two_sessions_on_one_folder_both_follow_a_commit() {
    let (_host, mut engine, window, _fs) = hosted_engine();

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);
    sh(&["commit", "-q", "--allow-empty", "-m", "first commit"]);
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root.to_str()
            .unwrap()
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect::<Vec<String>>(),
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder.clone()]));
    settle_into_session(&mut engine);

    let shown = |engine: &HimarkEngine| {
        let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity");
        (
            workbench_shell::workspace::entity_session(entity),
            workbench_shell::workspace::entity_state(entity),
        )
    };
    // The History dock asks for the log; a paint lets it.
    assert!(engine.perform_command_at(Some(window), "history.view"));
    settle(&mut engine);
    // The newest commit that `session` holds for its first folder. A
    // session names a folder with its own authority.
    let top = |engine: &mut HimarkEngine,
               session: &ahp_wire::SessionId,
               state: &ahp_session::session::state::SessionState| {
        let mut paint = gfx_raster::raster_tuple((900, 700)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let folder = ahp_session::session::folders::session_folders(engine.store(), session)
            .into_iter()
            .next()?;
        changesview::hihistory::History::folder(engine.store(), state.history(), &folder).and_then(
            |entry| {
                entry
                    .commits
                    .first()
                    .map(|commit| commit.info.summary.clone())
            },
        )
    };
    settle_until(&mut engine, "the first session read the log", |engine| {
        let (session, state) = shown(engine);
        top(engine, &session, &state).as_deref() == Some("first commit")
    });
    let (first_session, first) = shown(&engine);

    // A second session takes the window, on the same folder.
    let app_window = engine.sole_window();
    assert!(engine.perform_registered(app_window, "session.new"));
    settle_until(
        &mut engine,
        "the second session took the window",
        |engine| {
            let (session, _) = shown(engine);
            session.names_session() && session != first_session
        },
    );
    let (second_session, second) = shown(&engine);
    if ahp_session::session::folders::session_folders(engine.store(), &second_session).is_empty() {
        assert!(engine.perform_batch(vec![himark::app::AppCommand::Verb(
            imba::command::Verb::Dynamic(Arc::new(
                hiahp::higent::folder_grant::ChatFoldersPicked {
                    server: second_session.host,
                    session: second_session.session.clone(),
                    locations: vec![folder.clone()],
                }
            ))
        )]));
    }
    settle_until(&mut engine, "the second session read the log", |engine| {
        top(engine, &second_session, &second).as_deref() == Some("first commit")
    });

    // Each commit reaches both sessions: an action that one session
    // takes is not taken from the other.
    for round in 0..6 {
        let summary = format!("commit {round}");
        sh(&["commit", "-q", "--allow-empty", "-m", &summary]);
        settle_until(
            &mut engine,
            "the second session heard the commit",
            |engine| top(engine, &second_session, &second).as_deref() == Some(summary.as_str()),
        );
        settle_until(
            &mut engine,
            "the first session heard the commit",
            |engine| top(engine, &first_session, &first).as_deref() == Some(summary.as_str()),
        );
    }
}

#[test]
fn implementations_stream_into_the_search_dock_over_the_wire() {
    let ls_dir = tempfile::tempdir().expect("ls dir");
    let (_host, mut engine, window, fs) =
        hosted_engine_with_language_servers(vec![agent_host::server::LanguageServer {
            extensions: vec!["rs".to_owned()],
            command: agent_host::testing::fake_ls_command(ls_dir.path()),
        }]);
    fs.write(&["project", "lib.rs"], "fn answer() -> u32 { 42 }\n");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_until(&mut engine, "the folder session opened", |engine| {
        let entity_id = engine.sole_window();
        let workspace = workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), entity_id)
                .expect("the window entity"),
        );
        !ahp_session::session::folders::session_folders(engine.store(), &workspace).is_empty()
    });
    let session = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    );
    let folders = ahp_session::session::folders::session_folders(engine.store(), &session);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folders[0].authority().clone(),
        {
            let mut segments = folders[0].path().to_vec();
            segments.push("lib.rs".to_owned());
            segments
        },
    );

    struct Open(editor::location::ResourceLocation);
    impl himark::commands::HimarkCommand for Open {
        fn id(&self) -> &'static str {
            "test.open-lib"
        }
        fn name(&self) -> String {
            "Open".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let ui = ui;
            workbench_shell::workspace::open_locations(store, ui, window, &[self.0.clone()], fx);
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        wid(window),
        Arc::new(Open(file.clone()))
    )]));
    settle_until(&mut engine, "lib.rs opened", |engine| {
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)
            .is_some()
    });

    let command =
        workbench_shell::app::palette_commands(engine.store(), &engine.ui_ctx(), wid(window))
            .into_iter()
            .find(|presentable| presentable.id == "code.implementations")
            .expect("the located editor offers implementations")
            .command;
    assert!(engine.perform_batch(vec![command]));

    let lists = workbench_shell::workspace::entity_state(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    )
    .lists();
    settle_until(&mut engine, "the stream resolved into the feed", |engine| {
        locations::LocationLists::search(engine.store(), lists)
            .and_then(|feed| locations::LocationLists::row(engine.store(), lists, feed))
            .is_some_and(|row| row.done)
    });
    let feed = locations::LocationLists::search(engine.store(), lists)
        .expect("the session fronts the feed");
    let row = locations::LocationLists::row(engine.store(), lists, feed).expect("the feed row");
    assert!(!row.truncated, "the ask answered whole");
    assert_eq!(
        row.locations.len(),
        2,
        "the fake server's two implementation targets landed resolved"
    );
    assert!(row
        .locations
        .iter()
        .all(|found| found.location.path().join("/").ends_with("lib.rs")
            && found.context == "fn answer() -> u32 { 42 }"));
    let entity = workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
        .expect("the window entity");
    assert_eq!(
        entity.dock_owner(),
        Some(workbench_shell::hisearch::OWNER),
        "the Search tab activated"
    );

    // The references leg: same wire, the fake answers two plain
    // Locations; the fresh feed DISPLACES the implementations one
    // (the supersession rule), and the old feed disposes.
    let command =
        workbench_shell::app::palette_commands(engine.store(), &engine.ui_ctx(), wid(window))
            .into_iter()
            .find(|presentable| presentable.id == "code.references")
            .expect("the located editor offers references")
            .command;
    assert!(engine.perform_batch(vec![command]));
    settle_until(&mut engine, "the references resolved", |engine| {
        locations::LocationLists::search(engine.store(), lists)
            .and_then(|next| locations::LocationLists::row(engine.store(), lists, next))
            .is_some_and(|row| row.done && row.title.starts_with("References"))
    });
    let referenced = locations::LocationLists::search(engine.store(), lists)
        .expect("the session fronts the references feed");
    assert_ne!(referenced, feed, "a fresh feed displaced the old one");
    let row = locations::LocationLists::row(engine.store(), lists, referenced)
        .expect("the references feed row");
    assert!(!row.truncated, "the references ask answered whole");
    assert_eq!(row.locations.len(), 2, "the fake's two references landed");
    settle_until(&mut engine, "the displaced feed disposed", |engine| {
        locations::LocationLists::row(engine.store(), lists, feed).is_none()
    });
}

/// cmd-shift-f through the REAL key road: the chord falls through the
/// focus chain to the keymap, lands on `search.focus`, opens the
/// search dock — and re-invoked on an open one it FOCUSES (never
/// toggles away); the toolbar's `search.view` keeps the toggle.
#[test]
fn cmd_shift_f_opens_then_focuses_the_search_dock() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    // The capability gate normally registers these when the seat
    // serves searchLocations; the KEY ROAD under test is the same.
    engine.perform_batch(vec![himark::app::AppCommand::Register(
        std::sync::Arc::new(workbench_shell::hisearch::ToggleSearchView),
    )]);
    engine.perform_batch(vec![himark::app::AppCommand::Register(
        std::sync::Arc::new(workbench_shell::hisearch::FocusSearchView),
    )]);

    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    assert!(
        engine.key_down(
            window,
            u32::from('f'),
            HIMARK_MOD_COMMAND | HIMARK_MOD_SHIFT
        ),
        "the chord reached the keymap fallback"
    );
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    assert_eq!(
        engine.dock_owner_for_tests(wid(window)),
        Some("search.view"),
        "cmd-shift-f opened the search dock"
    );

    // Again on an open dock: still open (focused, not toggled away).
    assert!(engine.key_down(
        window,
        u32::from('f'),
        HIMARK_MOD_COMMAND | HIMARK_MOD_SHIFT
    ));
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    assert_eq!(
        engine.dock_owner_for_tests(wid(window)),
        Some("search.view"),
        "re-invoke keeps the dock, focusing the input"
    );

    // The toolbar's command still TOGGLES like every dock button.
    assert!(engine.perform_command_at(Some(window), "search.view"));
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    assert_eq!(
        engine.dock_owner_for_tests(wid(window)),
        None,
        "search.view rolls the fronting dock away"
    );
}

#[test]
fn input_reaches_a_second_window() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let a = WindowEngine::open_window(&mut engine);
    let b = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let _ = engine.draw(
        a,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );
    let _ = engine.draw(
        b,
        &surface.canvas(),
        Pt(550.0),
        Pt(400.0),
        gfx::Density(2.0),
    );

    // The committed store is gathered for the primary window, so the
    // sibling's viewport must be answered from the live window state —
    // otherwise every event in the second window hit-tests a 1x1 layout.
    assert!(
        engine.mouse_down(a, Pt(275.0), Pt(200.0), 0, 1),
        "a click lands in the first window"
    );
    assert!(
        engine.mouse_down(b, Pt(275.0), Pt(200.0), 0, 1),
        "a click lands in the second window"
    );
}

/// A test engine reaches NOTHING outward: the production entry alone
/// registers the VS Code and discovered agent hosts. The resident
/// sessions subscription dials every registered host at boot — a
/// with_fonts engine that carried them would connect to the
/// developer's REAL agent host and pull their session catalog into
/// test drawers (it did, once).
#[test]
fn a_test_engine_registers_no_outward_hosts() {
    let engine = himark_plugins::with_fonts(AppFonts::embedded());
    assert_eq!(
        ahp_session::session::agents::Agents::list(engine.store()).len(),
        0,
        "no host rows before a test registers its own"
    );
}

/// A markdown link rides the SAME cmd-click road as a code reference:
/// the caret set, then the registered link follower — which hands an
/// external destination to the host's browser door.
#[test]
fn cmd_click_on_a_markdown_link_opens_the_browser() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let body = "see [site](https://example.com) here\n";
    open_picked(&mut engine, &_host.seat, window, &fs, &["page.md"], body);
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    let start = body.find("site").unwrap() as u32;
    settle_until(&mut engine, "the parse landed the link span", |engine| {
        let (document_id, _) = engine.focused_editor_id();
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), document_id)
            .is_some_and(|entry| entry.link_range_at(start + 1) == Some(start..start + 4))
    });
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    let opened = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let door = Arc::clone(&opened);
    engine
        .store_mut()
        .put(himark::host::OpenUrl(Arc::new(move |url| {
            door.lock().unwrap().push(url.to_owned());
        })));

    let sole = engine.sole_window();
    let (x, y, w, h) = engine
        .with_ime_client(
            himark::bridge::ViewBridgeId::from_raw(sole.raw()),
            |client| client.first_rect(start, start + 4),
        )
        .expect("focused editor")
        .expect("the link text is on screen");

    let pointed = engine.mouse_move(window, x + w * 0.5, y + h * 0.5, HIMARK_MOD_COMMAND);
    assert_eq!(pointed.shape, PointerShape::Pointer, "a link is a hand");

    assert!(engine.mouse_down(window, x + w * 0.5, y + h * 0.5, 0, 1));
    settle(&mut engine);
    assert!(
        opened.lock().unwrap().is_empty(),
        "a plain click only sets the caret"
    );

    assert!(engine.mouse_down(window, x + w * 0.5, y + h * 0.5, HIMARK_MOD_COMMAND, 1));
    settle(&mut engine);
    assert_eq!(
        *opened.lock().unwrap(),
        vec!["https://example.com".to_owned()],
        "the cmd-click hands the destination to the browser door"
    );
}

#[test]
fn cmd_hover_marks_the_link_under_the_pointer() {
    let (_host, mut engine, window, fs) = hosted_engine();
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["link.rs"],
        "let value = other;\n",
    );
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );

    let document = |engine: &mut HimarkEngine| {
        let (document_id, editor_id) = engine.focused_editor_id();
        (document_id, editor_id)
    };

    // The parse must land Reference spans before a link can resolve.
    settle_until(&mut engine, "the parse landed reference spans", |engine| {
        let (document_id, _) = document(engine);
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), document_id)
            .is_some_and(|entry| entry.link_range_at(12).is_some())
    });

    let sole = engine.sole_window();
    let (x, y, w, h) = engine
        .with_ime_client(
            himark::bridge::ViewBridgeId::from_raw(sole.raw()),
            |client| client.first_rect(12, 17),
        )
        .expect("focused editor")
        .expect("the word is on screen");

    let hovered = |engine: &mut HimarkEngine| {
        let (document_id, editor_id) = document(engine);
        documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), document_id)
            .and_then(|entry| entry.hovered_link(editor_id))
    };

    let snapshot = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| -> Vec<u8> {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        let image = surface.snapshot();
        let data = image.encode_png().expect("encoded");
        data
    };
    let plain = snapshot(&mut engine, &mut surface);

    // cmd-hover: the link span under the pointer becomes editor view
    // state and the shell cursor points.
    let pointed = engine.mouse_move(window, x + w * 0.5, y + h * 0.5, HIMARK_MOD_COMMAND);
    assert!(pointed.changed);
    settle(&mut engine);
    assert_eq!(
        hovered(&mut engine),
        Some(12..17),
        "the identifier under the command-held pointer is the hovered link"
    );
    assert_eq!(pointed.shape, PointerShape::Pointer);

    // The look reaches the PIXELS: the hovered frame differs from the
    // plain one (link color + underline on the word).
    let linked = snapshot(&mut engine, &mut surface);
    assert_ne!(plain, linked, "the hovered link repaints the word");

    // The key lifts (a plain move at the same point): the look retires.
    let pointed = engine.mouse_move(window, x + w * 0.5, y + h * 0.5, 0);
    assert!(pointed.changed);
    settle(&mut engine);
    assert_eq!(hovered(&mut engine), None, "a plain move clears the link");
    assert_eq!(pointed.shape, PointerShape::Default);

    // The classic stuck hand: the key is still held, the pointer leaves
    // the word for the window chrome. No view answers a hand there, so
    // the event's answer is the arrow — nothing stored, nothing to sync.
    let pointed = engine.mouse_move(window, x + w * 0.5, y + h * 0.5, HIMARK_MOD_COMMAND);
    assert_eq!(pointed.shape, PointerShape::Pointer);
    let pointed = engine.mouse_move(window, Pt(1.0), Pt(1.0), HIMARK_MOD_COMMAND);
    assert_eq!(
        pointed.shape,
        PointerShape::Default,
        "off the link, the very next event answers the arrow"
    );
}

/// The palette command reaches the host: the server of the open
/// document stops, and a new one starts for it.
#[test]
fn the_restart_command_starts_a_new_language_server() {
    use std::os::unix::fs::PermissionsExt as _;
    let ls_dir = tempfile::tempdir().expect("ls dir");
    let starts = ls_dir.path().join("starts");
    let launcher = ls_dir.path().join("ls.sh");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\necho start >> {}\nexec {}\n",
            starts.display(),
            agent_host::testing::fake_ls_command(ls_dir.path())
        ),
    )
    .expect("launcher");
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let started = move || {
        std::fs::read_to_string(&starts)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    };
    let (_host, mut engine, window, fs) =
        hosted_engine_with_language_servers(vec![agent_host::server::LanguageServer {
            extensions: vec!["rs".to_owned()],
            command: launcher.display().to_string(),
        }]);
    fs.write(&["project", "lib.rs"], "fn answer() -> u32 { 42 }\n");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_until(&mut engine, "the folder session opened", |engine| {
        let workspace = workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
                .expect("the window entity"),
        );
        !ahp_session::session::folders::session_folders(engine.store(), &workspace).is_empty()
    });
    let session = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    );
    let folders = ahp_session::session::folders::session_folders(engine.store(), &session);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folders[0].authority().clone(),
        {
            let mut segments = folders[0].path().to_vec();
            segments.push("lib.rs".to_owned());
            segments
        },
    );

    struct Open(editor::location::ResourceLocation);
    impl himark::commands::HimarkCommand for Open {
        fn id(&self) -> &'static str {
            "test.open-restarted"
        }
        fn name(&self) -> String {
            "Open".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            if let Some(window) = workbench_shell::app::bound_window(self.id(), bound) {
                workbench_shell::workspace::open_locations(
                    store,
                    ui,
                    window,
                    &[self.0.clone()],
                    fx,
                );
            }
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        wid(window),
        Arc::new(Open(file.clone()))
    )]));
    settle_until(&mut engine, "the first server started", |_| started() == 1);

    assert!(engine.perform_command_at(Some(window), "lsp.reload"));
    settle_until(&mut engine, "the second server started", |_| started() == 2);
}

#[test]
fn published_diagnostics_squiggle_the_open_document() {
    let ls_dir = tempfile::tempdir().expect("ls dir");
    let (_host, mut engine, window, fs) =
        hosted_engine_with_language_servers(vec![agent_host::server::LanguageServer {
            extensions: vec!["rs".to_owned()],
            command: agent_host::testing::fake_ls_command(ls_dir.path()),
        }]);
    fs.write(&["project", "lib.rs"], "fn answer() -> u32 { 42 }\n");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_until(&mut engine, "the folder session opened", |engine| {
        let entity_id = engine.sole_window();
        let workspace = workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), entity_id)
                .expect("the window entity"),
        );
        !ahp_session::session::folders::session_folders(engine.store(), &workspace).is_empty()
    });
    let session = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    );
    let folders = ahp_session::session::folders::session_folders(engine.store(), &session);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folders[0].authority().clone(),
        {
            let mut segments = folders[0].path().to_vec();
            segments.push("lib.rs".to_owned());
            segments
        },
    );

    struct Open(editor::location::ResourceLocation);
    impl himark::commands::HimarkCommand for Open {
        fn id(&self) -> &'static str {
            "test.open-diagnosed"
        }
        fn name(&self) -> String {
            "Open".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            let ui = ui;
            workbench_shell::workspace::open_locations(store, ui, window, &[self.0.clone()], fx);
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        wid(window),
        Arc::new(Open(file.clone()))
    )]));
    settle_until(&mut engine, "lib.rs opened", |engine| {
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)
            .is_some()
    });

    // An edit, so the fake server publishes strictly AFTER the
    // diagnostics channel stood (a publish racing the dial is dropped
    // host-side and the next change republishes).
    settle_until(&mut engine, "the document synced to the host", |engine| {
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)
            .is_some_and(|id| {
                on_channel(engine, id)
            })
    });
    assert!(engine.text_input(window, "x"));

    settle_until(&mut engine, "the squiggle markup landed", |engine| {
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)
            .and_then(|id| {
                documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), id)
            })
            .and_then(|document| {
                document.feature_markup(ahp_lsp::diagnostics::diagnostics_markup())
            })
            .is_some_and(|markup| {
                let mut inline = Vec::new();
                let mut hidden = Vec::new();
                markup.marks_inline_hidden_in(0..u32::MAX, &mut inline, &mut hidden);
                inline
                    .iter()
                    .any(|interval| interval.id == editor::theme::StyleId::DiagnosticError)
            })
    });

    // The squiggle reaches the PIXELS: the frame with the markup and
    // the frame after a wholesale clear must differ — the data road
    // above proves the markup landed, this proves it PAINTS (the
    // cmd-hover underline once landed invisibly: line-local offsets).
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let snapshot = |engine: &mut HimarkEngine, surface: &mut gfx_raster::Surface| -> Vec<u8> {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(450.0),
            Pt(350.0),
            gfx::Density(2.0),
        );
        // Mask the stats HUD before comparing: its text shows live
        // maxima (fps, slowest draw in the window), so it is chrome
        // outside the tree's determinism — and a draw-time blip must
        // not fake the clear-vs-squiggled difference either.
        let theme = editor::env::Themes::of(engine.store());
        let chrome = &theme.part(::himark::stats_chrome::StatsChrome::KEY);
        let mut mask = gfx::Paint::default();
        mask.set_color(gfx::Color::BLACK);
        &surface.canvas().draw_rect(
            SCREEN_2X.rect(gfx::Rect::from_xywh(
                Pt(450.0) - chrome.right_margin - chrome.width - Pt(1.0),
                chrome.top - Pt(1.0),
                chrome.width + Pt(2.0),
                chrome.height + Pt(2.0),
            )),
            &mask,
        );
        let image = surface.snapshot();
        let data = image.encode_png().expect("encoded");
        data
    };
    let squiggled = snapshot(&mut engine, &mut surface);
    let again = snapshot(&mut engine, &mut surface);
    if let Some(path) = std::env::var_os("HIMARK_TEST_POSTLINE_PNG") {
        std::fs::write(path, &squiggled).expect("the frame written");
    }
    assert_eq!(squiggled, again, "back-to-back frames are deterministic");

    // The diagnostic also stands beside its line as a postline
    // (docs/editor/postline.md). A press on the pill opens the card
    // with the full message, and a press elsewhere closes it.
    let postline = |engine: &HimarkEngine| -> Option<(String, bool)> {
        let id =
            documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)?;
        let document =
            documents::OpenDocuments::document_ref(engine.store(), engine.sole_documents(), id)?;
        let markup = document.feature_markup(ahp_lsp::diagnostics::diagnostics_markup())?;
        editor::markup::OverlaidMarkup::plain(markup)
            .postlines_of_line(0..u32::MAX)
            .first()
            .and_then(|interval| {
                interval
                    .postline
                    .view_as::<ahp_lsp::diagnostic_postline::DiagnosticPostline>()
            })
            .map(|view| (view.brief().to_owned(), view.open()))
    };
    let (brief, open) = postline(&engine).expect("the postline of the diagnosed line");
    assert!(
        brief.starts_with('v'),
        "the message of the fake server: {brief}"
    );
    assert!(!open);
    let (_, y, _, h) = engine
        .with_ime_client(
            himark::bridge::ViewBridgeId::from_raw(engine.sole_window().raw()),
            |client| client.first_rect(0, 1),
        )
        .expect("focused editor")
        .expect("the first line is on screen");
    // The pill stands against the right edge of the pane; its exact
    // left edge depends on the fonts, so the press walks in from the
    // right until the card opens.
    let pressed_at = (0..40).map(|step| Pt(445.0 - step as f32 * 5.0)).find(|x| {
        let _ = engine.mouse_down(window, *x, y + h * 0.5, 0, 1);
        let _ = engine.mouse_up(window, *x, y + h * 0.5);
        settle(&mut engine);
        postline(&engine).is_some_and(|(_, open)| open)
    });
    assert!(pressed_at.is_some(), "a press on the pill opens the card");
    if let Some(path) = std::env::var_os("HIMARK_TEST_POSTLINE_CARD_PNG") {
        let frame = snapshot(&mut engine, &mut surface);
        std::fs::write(path, &frame).expect("the frame written");
    }
    let _ = engine.mouse_down(window, Pt(225.0), Pt(325.0), 0, 1);
    let _ = engine.mouse_up(window, Pt(225.0), Pt(325.0));
    settle(&mut engine);
    assert_eq!(
        postline(&engine).map(|(_, open)| open),
        Some(false),
        "a press outside the card closes it"
    );

    struct Clear(
        imba::store::Id<documents::OpenDocuments>,
        editor::location::ResourceLocation,
    );
    impl himark::commands::HimarkCommand for Clear {
        fn id(&self) -> &'static str {
            "test.clear-diagnostics"
        }
        fn name(&self) -> String {
            "Clear".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            _bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let documents_id = self.0;
            let Some(document_id) =
                documents::OpenDocuments::by_location(store, documents_id, &self.1)
            else {
                return;
            };
            let Some(mut document) =
                documents::OpenDocuments::document(store, documents_id, document_id)
            else {
                return;
            };
            let markup = ahp_lsp::diagnostics::diagnostics_markup();
            let replacement = editor::markup::Markup::new();
            let changed = editor::markup::set_diff(document.feature_markup(markup), &replacement);
            let theme = editor::env::Themes::of(store);
            fx.scope(
                move |command| {
                    himark::app::AppCommand::Verb(imba::command::Verb::at(
                        documents_id,
                        documents::DocumentsCommand::Editor(document_id, command),
                    ))
                },
                |fx| {
                    document.replace_markup(markup, replacement, &changed, store, ui, &theme, fx);
                },
            );
            documents::OpenDocuments::put_document(store, documents_id, document_id, document);
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        wid(window),
        Arc::new(Clear(engine.sole_documents(), file.clone()))
    )]));
    settle(&mut engine);
    let cleared = snapshot(&mut engine, &mut surface);
    assert_ne!(
        squiggled, cleared,
        "clearing the diagnostics markup repaints the squiggled word"
    );
}

/// THE MOUNTED SIZING CONTRACT, swept over every place a native shell
/// can mint (docs/mounted-parity.md). A laid view owes its parent a
/// size INSIDE the band it was handed, and the two mounted hosts hand
/// down different bands:
///
/// - OPEN: a native scroller measures its content — width pinned,
///   height infinite (`MintedScrollBridge` → `himark_bridge_layout(w,
///   ∞)`). A view that takes `constraints.max` for its own size
///   answers infinity here. That is a CRASH in the user's app, and it
///   is how the comments rail tab died.
/// - FRAMED: the host hands a fixed frame instead (`PlainMintedBridge`
///   — the go-to sheet, the whole-chat face). These fill what they are
///   given; they are never asked to measure themselves.
#[test]
fn every_mounted_place_answers_inside_the_band_it_was_handed() {
    enum Measured {
        Open,
        Framed,
    }
    let (_host, mut engine, window, _fs) = hosted_engine();
    // A session exists only once a folder is picked — the places are
    // all session-scoped.
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![directory_location(&["project"])]));
    settle_into_session(&mut engine);
    let session = engine_session(&engine);

    let open = |place| (place, Measured::Open);
    let framed = |place| (place, Measured::Framed);
    let places: Vec<(&str, (hikit::navigation::NavigationLocation, Measured))> = vec![
        (
            "transcript",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::ChatTranscriptPlace(session.clone()),
            )),
        ),
        (
            "composer",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::ChatComposerPlace(session.clone()),
            )),
        ),
        (
            "changes",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::ChangesPlace(session.clone()),
            )),
        ),
        (
            "changes-canvas",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::ChangesCanvasPlace(session.clone()),
            )),
        ),
        (
            "history",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::HistoryPlace(session.clone()),
            )),
        ),
        (
            "search",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::SearchPlace(session.clone()),
            )),
        ),
        (
            "comments",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::CommentsPlace(session.clone()),
            )),
        ),
        (
            "files",
            open(hikit::navigation::NavigationLocation::new(
                hiahp::places::FilesPlace(session.clone()),
            )),
        ),
        (
            "chat",
            framed(hikit::navigation::NavigationLocation::new(
                hiahp::places::ChatPlace(session.clone()),
            )),
        ),
        (
            "peeker",
            framed(hikit::navigation::NavigationLocation::new(
                hiahp::places::PeekerPlace(session.clone()),
            )),
        ),
    ];

    const WIDTH: Pt = Pt(280.0);
    const FRAME: Pt = Pt(400.0);
    let mut measured = Vec::new();
    for (name, (place, how)) in places {
        let Some(bridge) = hiahp::arms::mount_place(&mut engine, &place, Some(session.clone()))
        else {
            panic!("{name}: the place refused to mount");
        };
        let ask = match how {
            Measured::Open => gfx::Size::new(WIDTH, Pt::INFINITY),
            Measured::Framed => gfx::Size::new(WIDTH, FRAME),
        };
        assert!(
            engine.layout(bridge, ask),
            "{name}: the mounted stage refused to lay"
        );
        let size = engine
            .layout_size(bridge)
            .unwrap_or_else(|| panic!("{name}: the laid stage has no size"));
        assert!(
            size.width.is_finite() && size.height.is_finite(),
            "{name}: answered the CEILING ({size:?}) — a measured view owes \
             its CONTENT height, never the band it was handed"
        );
        if let Measured::Framed = how {
            assert!(
                (size.height - FRAME).abs() < Pt(0.25),
                "{name}: a framed sheet fills its frame, answered {size:?}"
            );
        }
        engine.discard_layout(bridge);
        measured.push((name, size.height));
    }
    eprintln!("[mounted-sizing] {measured:?}");
}

/// The STANDING follow: a navigation landed while no files tree was
/// mounted (rail closed, another tab showing) must not be lost —
/// the tree that mounts later stands on the followed file and parks
/// the reveal the shell scrolls to. Fire-and-forget dropped these.
#[test]
fn a_late_files_tree_stands_on_the_followed_file() {
    let (_host, mut engine, window, fs) = hosted_engine();
    fs.write(&["project", "README.md"], "# readme");
    fs.write(&["project", "src", "lib.rs"], "fn main() {}");
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);
    let session = engine_session(&engine);

    // The followed location is built the way the ENGINE builds it:
    // from the session's own folder, so the path shape matches the
    // tree's roots (fs.doc's raw path differs by canonicalization).
    let folder = ahp_session::session::folders::session_folders(engine.store(), &session)
        .into_iter()
        .next()
        .expect("the picked folder");
    let mut path = folder.path().to_vec();
    path.extend(["src".to_owned(), "lib.rs".to_owned()]);
    let followed = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folder.authority().clone(),
        path,
    );

    // The follow arrives FIRST, with no tree anywhere.
    assert!(
        hiahp::sessions::follow_session_tree(&mut engine, &session, followed),
        "a follow with no live tree parks as standing — not dropped"
    );
    settle(&mut engine);

    // The tree mounts LATE and must replay the standing follow.
    let place =
        hikit::navigation::NavigationLocation::new(hiahp::places::FilesPlace(session.clone()));
    let tree = hiahp::arms::mount_place(&mut engine, &place, Some(session))
        .expect("the files tree mounts");
    // Reveals park on the mounted PAINT road — drive it the way
    // the shell does.
    // A viewport SHORTER than the row's position: a reveal that is
    // already visible is rightly quiet — the ask must have reason.
    let mut surface = gfx_raster::raster_tuple((320, 40)).expect("surface");
    let mut now = 0.0;
    settle_until(
        &mut engine,
        "the standing follow parks the reveal",
        |engine| {
            let _ = engine.dispatch_bridge(
                tree,
                imba::event::Event::Paint {
                    canvas: &surface.canvas(),
                    grid: SCREEN_2X,
                    focused: true,
                },
                Some(gfx::Size::new(Pt(160.0), Pt(20.0))),
                0.0,
            );
            // The reveal rides the CLOCK road, and the MOUNTED clock is
            // the engine tick — the shell's display link, not the
            // workbench animate (which walks windows only).
            now += 16.0;
            let _ = engine.animation_tick(now);
            match engine.take_reveal() {
                Some((id, _reveal)) => {
                    assert_eq!(id, tree, "the reveal belongs to the late tree");
                    true
                }
                None => false,
            }
        },
    );
}

#[test]
fn a_mermaid_document_diagrams_through_the_engine() {
    mermaid_probe(
        "diagram.md",
        "```mermaid\nflowchart TD\n    Start --> Finish\n```\n",
        200..700,
    );
}

/// The HOSTED road: the sample opened from disk through the host
/// pick — fetch, off-thread build in the background_layout store, location
/// registration — the exact lane the shells ride.
#[test]
fn a_hosted_sample_file_diagrams() {
    let (host, mut engine, window, fs) = hosted_engine();
    let source = include_str!("../../plugins/demo/sample.md");
    open_picked(&mut engine, &host.seat, window, &fs, &["sample.md"], source);
    let mermaid_state = |engine: &mut HimarkEngine| -> Option<(bool, usize)> {
        let documents = engine.sole_documents();
        for (id, _open) in documents::OpenDocuments::list(engine.store(), documents) {
            let Some(document) =
                documents::OpenDocuments::document_ref(engine.store(), documents, id)
            else {
                continue;
            };
            let len = document.text().byte_count() as u32;
            for interval in document.all_inlays_in(0..len) {
                if let Some(view) = interval.inlay.view_as::<himermaid::MermaidView>() {
                    return Some((view.svg().is_some(), view.svg().map(str::len).unwrap_or(0)));
                }
            }
        }
        None
    };
    let mut surface = gfx_raster::raster_tuple((900, 900)).expect("surface");
    settle_until(
        &mut engine,
        "the hosted fence births a RENDERED diagram",
        |engine| {
            surface.canvas().clear(gfx::Color::WHITE);
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(450.0),
                gfx::Density(2.0),
            );
            matches!(mermaid_state(engine), Some((true, _)))
        },
    );
    eprintln!(
        "[mermaid-hosted] inlay state {:?}",
        mermaid_state(&mut engine)
    );
}

/// The REAL sample: the fence sits mid-document behind headers and
/// prose — the shape that went blank in the app while the minimal
/// probe stayed green.
#[test]
fn the_demo_sample_diagrams_through_the_engine() {
    let source = include_str!("../../plugins/demo/sample.md");
    let at = source
        .find("```mermaid")
        .expect("the sample carries a fence");
    assert!(at > 0);
    mermaid_probe("sample.md", source, 60..860);
}

fn mermaid_probe(name: &str, source: &str, band: std::ops::Range<usize>) {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 900)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(450.0),
        gfx::Density(2.0),
    );

    assert!(
        engine.open_document(window, name, source, true),
        "the engine opens the markdown document"
    );
    let _ = band;

    let mermaid_state = |engine: &mut HimarkEngine| -> Option<(bool, usize)> {
        let documents = engine.sole_documents();
        for (id, _open) in documents::OpenDocuments::list(engine.store(), documents) {
            let Some(document) =
                documents::OpenDocuments::document_ref(engine.store(), documents, id)
            else {
                continue;
            };
            let len = document.text().byte_count() as u32;
            for interval in document.all_inlays_in(0..len) {
                if let Some(view) = interval.inlay.view_as::<himermaid::MermaidView>() {
                    return Some((view.svg().is_some(), view.svg().map(str::len).unwrap_or(0)));
                }
            }
        }
        None
    };

    let mut surface = surface;
    settle_until(
        &mut engine,
        "the fence births a RENDERED diagram inlay",
        |engine| {
            surface.canvas().clear(gfx::Color::WHITE);
            let _ = engine.draw(
                window,
                &surface.canvas(),
                Pt(450.0),
                Pt(450.0),
                gfx::Density(2.0),
            );
            matches!(mermaid_state(engine), Some((true, _)))
        },
    );
    let state = mermaid_state(&mut engine);
    eprintln!("[mermaid-engine] {name}: inlay state {state:?}");
}

/// THE RESIZE METER, through the engine: how much text does one
/// width step lay out when a real window changes size? The answer
/// is the difference between a smooth drag and a second-long hang.
#[test]
fn engine_resize_shape_meter() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let window = WindowEngine::open_window(&mut engine);
    let body: String = (0..400)
        .map(|n| format!("line {n} of a document that is long enough to matter here\n"))
        .collect();
    assert!(engine.open_document(window, "wide.md", &body, true));
    let mut surface = gfx_raster::raster_tuple((1200, 900)).expect("surface");
    settle_until(&mut engine, "the document shows", |engine| {
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(600.0),
            Pt(450.0),
            gfx::Density(2.0),
        );
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: 64,
                },
            )
            .is_some_and(|text| text.contains("line 0"))
    });

    for step in 0..8 {
        let width = Pt(600.0 - step as f32 * 11.5);
        let before = editor::parley_line::shaper(&engine.ui_ctx()).shapes_so_far();
        let started = std::time::Instant::now();
        let _ = engine.draw(
            window,
            &surface.canvas(),
            width,
            Pt(450.0),
            gfx::Density(2.0),
        );
        let spent = started.elapsed();
        eprintln!(
            "[engine-resize] width {width:.0}: {spent:?} and {} shapes",
            editor::parley_line::shaper(&engine.ui_ctx()).shapes_so_far() - before
        );
    }
}

/// The CANVAS LANDING budget: a working copy with many touched files
/// and one monster lands its diff rows while the UI thread keeps
/// frame-sized slices — the preparation (fetches, documents, Myers,
/// marks) belongs to the background, the landing only mounts editors
/// (docs/editor/diff-canvas.md §4). Timings ride perf.csv
/// (`canvas-landing`); the born-on-the-runner law is the assert.
#[test]
fn canvas_landing_of_large_diffs_spares_the_ui_thread() {
    const FILES: usize = 10;
    const FILE_LINES: usize = 2_000;
    const MONSTER_LINES: usize = 30_000;

    let (_host, mut engine, window, _fs) = hosted_engine();
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().canonicalize().expect("canonical root");
    let sh = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    sh(&["init", "-q", "-b", "main"]);
    sh(&["config", "user.email", "test@example.com"]);
    sh(&["config", "user.name", "Test"]);

    let body = |lines: usize, edited: bool| -> String {
        let mut text = String::with_capacity(lines * 48);
        for line in 0..lines {
            if edited && line % 25 == 0 {
                text.push_str(&format!(
                    "pub fn item_{line}() -> u64 {{ {line} + 1 /* edited */ }}\n"
                ));
            } else {
                text.push_str(&format!("pub fn item_{line}() -> u64 {{ {line} }}\n"));
            }
        }
        text
    };
    for file in 0..FILES {
        std::fs::write(
            root.join(format!("file_{file}.rs")),
            body(FILE_LINES, false),
        )
        .unwrap();
    }
    std::fs::write(root.join("monster.rs"), body(MONSTER_LINES, false)).unwrap();
    sh(&["add", "."]);
    sh(&["commit", "-q", "-m", "base"]);
    for file in 0..FILES {
        std::fs::write(root.join(format!("file_{file}.rs")), body(FILE_LINES, true)).unwrap();
    }
    std::fs::write(root.join("monster.rs"), body(MONSTER_LINES, true)).unwrap();

    let root_segments: Vec<String> = root
        .to_str()
        .unwrap()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    let folder = editor::location::ResourceLocation::new(
        editor::location::ResourceType::directory(),
        editor::location::Authority::new("local"),
        root_segments,
    );
    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![folder]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "changes.view"));
    let mut surface = gfx_raster::raster_tuple((1400, 900)).expect("surface");
    for ms in [0.0, 1_000.0, 2_000.0] {
        let _ = workbench_shell::test_driver::animate(
            &mut engine,
            imba::anim::AnimationClock::from_millis(ms),
        );
        settle(&mut engine);
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(700.0),
            Pt(450.0),
            gfx::Density(2.0),
        );
    }
    settle_until(&mut engine, "the changed rows listed", |engine| {
        let mut paint = gfx_raster::raster_tuple((1400, 900)).expect("surface");
        let _ = engine.draw(
            window,
            &paint.canvas(),
            Pt(700.0),
            Pt(450.0),
            gfx::Density(2.0),
        );
        sole_entity(engine)
            .dock_panel()
            .and_then(|side| {
                side.as_any()
                    .downcast_ref::<changesview::changes_view::ChangesPane>()
            })
            .and_then(|pane| {
                changesview::hichanges::Changes::view_ref(
                    engine.store(),
                    pane.changes(),
                    pane.view(),
                )
            })
            .map(|view| view.rows())
            .is_some_and(|rows| {
                rows.iter().any(|(depth, label, pick)| {
                    *depth == 1 && label.starts_with("monster") && *pick
                })
            })
    });

    let listed = sole_entity(&engine)
        .dock_panel()
        .and_then(|side| {
            side.as_any()
                .downcast_ref::<changesview::changes_view::ChangesPane>()
        })
        .and_then(|pane| {
            changesview::hichanges::Changes::view_ref(engine.store(), pane.changes(), pane.view())
        })
        .map(|view| view.rows())
        .expect("the dock is up");
    let monster_at = listed
        .iter()
        .position(|(depth, label, _)| *depth == 1 && label.starts_with("monster"))
        .expect("the monster row stands");

    // The PICK arms the canvas: from here every run_pending slice is
    // background preparation and every draw+drain slice is a frame
    // the user would feel. The first pick arms file_0 and the
    // prefetch horizon streams the rows after it; the second pick
    // arms the monster. `draw` and `drain` time separately — the
    // drain is where a landing batch hits the UI thread.
    let built_rows = |engine: &HimarkEngine| -> usize {
        let mut count = 0;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                count = count.max(
                    canvas
                        .probe_rows(engine.store())
                        .iter()
                        .filter(|(_, phase, _)| *phase == ::canvas::canvas::RowPhase::Built)
                        .count(),
                );
            }
        });
        count
    };
    let built = |engine: &HimarkEngine, title: &str| -> bool {
        let mut done = false;
        engine.for_each_plugin_panel(&mut |panel| {
            if let Some(canvas) = ::canvas::faces::canvas_of(panel.as_any()) {
                done = done
                    || canvas
                        .probe_rows(engine.store())
                        .iter()
                        .any(|(name, phase, _)| {
                            name.starts_with(title) && *phase == ::canvas::canvas::RowPhase::Built
                        });
            }
        });
        done
    };

    let frame_births = std::cell::Cell::new(0u64);
    let mut draws: Vec<std::time::Duration> = Vec::new();
    let mut drains: Vec<std::time::Duration> = Vec::new();
    let mut background: Vec<std::time::Duration> = Vec::new();
    let mut clock = 2_000.0f64;
    let mut pump_timed = |engine: &mut HimarkEngine,
                          draws: &mut Vec<std::time::Duration>,
                          drains: &mut Vec<std::time::Duration>,
                          background: &mut Vec<std::time::Duration>| {
        let work = std::time::Instant::now();
        engine.worker().run_pending();
        background.push(work.elapsed());

        clock += 8.33;
        let _ = workbench_shell::test_driver::animate(
            engine,
            imba::anim::AnimationClock::from_millis(clock),
        );
        // The FRAME's law: the draw and the drain mint no documents —
        // sides and their parses arrive ready-made from the runner.
        // (The face's own input boxes, minted once when the composer
        // first stands, are the allowed exception, counted below.)
        let frame_born = editor::document::Document::born_on_this_thread();
        let frame = std::time::Instant::now();
        let _ = engine.draw(
            window,
            &surface.canvas(),
            Pt(700.0),
            Pt(450.0),
            gfx::Density(2.0),
        );
        let drew = frame.elapsed();
        draws.push(drew);
        let drain = std::time::Instant::now();
        engine.drain();
        let drained = drain.elapsed();
        if drained > std::time::Duration::from_millis(50) {
            eprintln!(
                "[canvas-landing] LONG DRAIN {:?} at frame {}",
                drained,
                draws.len()
            );
        }
        drains.push(drained);
        frame_births.set(
            frame_births.get() + (editor::document::Document::born_on_this_thread() - frame_born),
        );
    };

    // Phase A: the horizon. file_0 heads the listing; the prefetch
    // streams the rows after it, one landing at a time.
    let file0_at = listed
        .iter()
        .position(|(depth, label, _)| *depth == 1 && label.starts_with("file_0"))
        .expect("the first file row stands");
    let row_y = changes_row_y(&engine, file0_at);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(Pt(700.0), Pt(45.0)),
        row_y,
        Pt(700.0),
        Pt(450.0)
    ));
    let started = std::time::Instant::now();
    let horizon;
    loop {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(45),
            "the horizon never streamed: built={}",
            built_rows(&engine)
        );
        pump_timed(&mut engine, &mut draws, &mut drains, &mut background);
        if built_rows(&engine) >= 4 {
            horizon = started.elapsed();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    // Phase B: the monster.
    let row_y = changes_row_y(&engine, monster_at);
    assert!(workbench_shell::test_driver::click(
        &mut engine,
        dock_x_in(Pt(700.0), Pt(45.0)),
        row_y,
        Pt(700.0),
        Pt(450.0)
    ));
    let picked = std::time::Instant::now();
    let monster_landed;
    loop {
        assert!(
            picked.elapsed() < std::time::Duration::from_secs(60),
            "the monster row never landed"
        );
        pump_timed(&mut engine, &mut draws, &mut drains, &mut background);
        if built(&engine, "monster") {
            monster_landed = picked.elapsed();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // A few more frames: the dressing that follows the mount is a
    // frame cost too.
    for _ in 0..120 {
        pump_timed(&mut engine, &mut draws, &mut drains, &mut background);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let landed = built_rows(&engine);

    let ms = |samples: &mut Vec<std::time::Duration>| -> (f64, f64, f64) {
        samples.sort();
        (
            samples[samples.len() / 2].as_secs_f64() * 1000.0,
            samples[samples.len() * 95 / 100].as_secs_f64() * 1000.0,
            samples[samples.len() - 1].as_secs_f64() * 1000.0,
        )
    };
    let frames = draws.len();
    let (draw_p50, draw_p95, draw_max) = ms(&mut draws);
    let (drain_p50, drain_p95, drain_max) = ms(&mut drains);
    let background_total = background.iter().sum::<std::time::Duration>().as_secs_f64() * 1000.0;
    eprintln!(
        "canvas-landing: rows={landed}, frames={frames}, horizon {:.0}ms, monster {:.0}ms, draw p50={draw_p50:.3} p95={draw_p95:.3} max={draw_max:.3}ms, drain p50={drain_p50:.3} p95={drain_p95:.3} max={drain_max:.3}ms, background {background_total:.1}ms",
        horizon.as_secs_f64() * 1000.0,
        monster_landed.as_secs_f64() * 1000.0,
    );
    imba::perf::record("canvas-landing", "draw_p95_ms", draw_p95);
    imba::perf::record("canvas-landing", "draw_max_ms", draw_max);
    imba::perf::record("canvas-landing", "drain_p95_ms", drain_p95);
    imba::perf::record("canvas-landing", "drain_max_ms", drain_max);
    imba::perf::record("canvas-landing", "background_total_ms", background_total);
    imba::perf::record(
        "canvas-landing",
        "monster_landed_ms",
        monster_landed.as_secs_f64() * 1000.0,
    );

    assert!(landed >= 4, "the horizon landed its stream: {landed}");
    assert!(
        frame_births.get() <= 2,
        "frames minted documents on the UI thread: {}",
        frame_births.get()
    );
}

/// The LIBRARY acid test: a BARE engine — no workbench boot, no
/// windows, no agent host — registers a document and mounts one
/// scrolled editor bridge, and the bridge takes focus, typing and
/// paint through the engine's typed roads alone. This is the gpui
/// example (`himark-gpui/examples/editor.rs`), headless.
#[test]
fn a_bare_engine_mounts_a_scrolled_editor() {
    let mut app = himark::app::Himark::new(
        AppFonts::embedded(),
        Arc::new(himark::app::NoShell),
        Vec::new(),
    );
    app.install_host_loop();
    let wired = himark::plugin::install_all(&mut app, &himark_plugins::engine_plugins());
    let languages = wired.languages;

    let documents = imba::store::Id::<::documents::OpenDocuments>::mint();
    let ui = app.ui_ctx();
    let mut registered = None;
    app.with_store(|store| {
        let theme = ::editor::env::Themes::of(store).clone();
        let body = text::text::Text::from_string_exact("fn main() {\n    let answer = 42;\n}\n");
        let document =
            ::editor::document::Document::from_language(body, "rs", &languages, store, &ui, &theme);
        registered = Some(::documents::OpenDocuments::register(
            store,
            documents,
            document,
            None,
            "example.rs".to_owned(),
            0,
        ));
    });
    let document = registered.expect("the registered document");

    let bridge = himark::mounts::mount_scrolling_editor(&mut app, documents, document)
        .expect("the editor bridge");
    let size = gfx::Size::new(Pt(400.0), Pt(300.0));

    // A click lands focus on the editor; typing then rides the
    // text-input road like any shell delivers it.
    app.dispatch_bridge(
        bridge,
        imba::event::Event::MouseDown {
            point: gfx::Point::new(Pt(100.0), Pt(15.0)),
            button: imba::event::MouseButton::Left,
            mods: imba::event::Modifiers::default(),
            count: 1,
        },
        Some(size),
        0.0,
    );
    app.dispatch_bridge(
        bridge,
        imba::event::Event::MouseUp {
            point: gfx::Point::new(Pt(100.0), Pt(15.0)),
        },
        Some(size),
        0.0,
    );
    let typed = app
        .dispatch_bridge(
            bridge,
            imba::event::Event::TextInput { text: "x" },
            Some(size),
            0.0,
        )
        .needs_redraw;
    assert!(typed, "the mounted editor takes typing");

    // The IME seat answers through the same focus walk.
    let text = app
        .with_ime_client(bridge, |client| client.substring_utf16(0, 1000))
        .expect("the mounted editor holds the IME seat")
        .expect("the document answers its text");
    assert!(
        text.contains('x'),
        "the typed character landed in the document: {text:?}"
    );

    // And the bridge paints: real ink on a raster surface.
    let mut surface = gfx_raster::raster_tuple((800, 600)).expect("surface");
    surface.canvas().clear(gfx::Color::WHITE);
    app.flush_scroll(bridge);
    let _ = app.dispatch_bridge(
        bridge,
        imba::event::Event::Paint {
            canvas: &surface.canvas(),
            grid: SCREEN_2X,
            focused: true,
        },
        Some(size),
        0.0,
    );
    let image = surface.snapshot();
    let pixels = &image;
    let mut inked = 0usize;
    for y in 0..200 {
        for x in 0..700 {
            let color: gfx::Color = pixels.get_color((x, y));
            if color.r() < 200 || color.g() < 200 || color.b() < 200 {
                inked += 1;
            }
        }
    }
    assert!(
        inked > 200,
        "the bare-mounted editor paints its text: {inked} inked pixels"
    );
}

/// THE WATCH ROAD, end to end: an expanded folder's listing must
/// follow the filesystem — a file created on disk appears in the
/// files tab without any user gesture (the host's poll watcher →
/// the wire channel → the client directory's deliver → the
/// FileChanged batch → the files-changed fan → the tree's relist).
#[test]
fn the_tree_follows_filesystem_changes() {
    let (_host, mut engine, window, fs) = hosted_engine();

    fs.write(&["project", "README.md"], "# readme");
    fs.write(&["project", "src", "lib.rs"], "fn main() {}");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    settle(&mut engine);

    let rows = |engine: &HimarkEngine| -> usize {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()?
                    .as_any()
                    .downcast_ref::<filetree::SessionTreeView>()
                    .map(filetree::SessionTreeView::row_count)
            })
            .unwrap_or(0)
    };

    let row_y = tree_row_y(&engine, 0);
    assert!(
        workbench_shell::test_driver::click(
            &mut engine,
            dock_x(Pt(20.0)),
            row_y,
            Pt(450.0),
            Pt(350.0)
        ),
        "the root row took the click"
    );
    settle_until(&mut engine, "the root listing landed", |engine| {
        rows(engine) == 3
    });

    assert!(
        documents::watch::Watching::installed(engine.store()),
        "watching is installed at boot"
    );
    // The filesystem moves on its own — no gesture follows. The
    // write lands IMMEDIATELY after the listing, inside the blind
    // window before the folder's watch stands: the watch-landing
    // relist must cover it (the host's watcher baselines the folder
    // at creation and never reports what changed before).
    fs.write(&["project", "GREETING.md"], "hello");
    settle_until(
        &mut engine,
        "the created file appears in the tree",
        |engine| rows(engine) == 4,
    );

    // And a deletion folds back out.
    std::fs::remove_file(fs.root.join("project").join("GREETING.md")).expect("remove");
    settle_until(&mut engine, "the deleted file leaves the tree", |engine| {
        rows(engine) == 3
    });
}

/// The DIAGNOSTICS channel across a HOST RESTART: the reborn host
/// has no language server and no `lsp-diagnostics` channel — the
/// lane must hear that its channel died and re-dial (the tree's
/// watch law, one feature over), so squiggles keep tracking the
/// document instead of freezing at the last pre-restart publish.
#[test]
#[ignore = "RED BY DESIGN: docsync/diagnostics channels freeze after a host restart — unignore with the frozen-channel fix"]
fn squiggles_follow_the_language_server_across_a_host_restart() {
    let ls_dir = tempfile::tempdir().expect("ls dir");
    let language_server = || agent_host::server::LanguageServer {
        extensions: vec!["rs".to_owned()],
        command: agent_host::testing::fake_ls_command(ls_dir.path()),
    };
    let probe = Arc::new(common::probe::Probe::default());
    let (_host, mut engine, window, fs) =
        hosted_engine_probed(vec![language_server()], Some(Arc::clone(&probe)));
    fs.write(&["project", "lib.rs"], "fn answer() -> u32 { 42 }\n");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_until(&mut engine, "the folder session opened", |engine| {
        let entity_id = engine.sole_window();
        let workspace = workbench_shell::workspace::entity_session(
            workbench::window::Windows::window_ref(engine.store(), entity_id)
                .expect("the window entity"),
        );
        !ahp_session::session::folders::session_folders(engine.store(), &workspace).is_empty()
    });
    let session = workbench_shell::workspace::entity_session(
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .expect("the window entity"),
    );
    let folders = ahp_session::session::folders::session_folders(engine.store(), &session);
    let file = editor::location::ResourceLocation::new(
        editor::location::ResourceType::document(),
        folders[0].authority().clone(),
        {
            let mut segments = folders[0].path().to_vec();
            segments.push("lib.rs".to_owned());
            segments
        },
    );

    struct Open(editor::location::ResourceLocation);
    impl himark::commands::HimarkCommand for Open {
        fn id(&self) -> &'static str {
            "test.open-lib-diag"
        }
        fn name(&self) -> String {
            "Open".to_owned()
        }
        fn perform(
            &self,
            store: &mut imba::store::Store,
            ui: &imba::ui::UiCtx,
            bound: &imba::focus::Bindings,
            fx: &mut himark::app::AppFx<'_>,
        ) {
            let Some(window) = workbench_shell::app::bound_window(self.id(), bound) else {
                return;
            };
            workbench_shell::workspace::open_locations(store, ui, window, &[self.0.clone()], fx);
        }
    }
    assert!(engine.perform_batch(vec![workbench_shell::shell::windowed(
        wid(window),
        Arc::new(Open(file.clone()))
    )]));
    settle_until(&mut engine, "lib.rs opened", |engine| {
        documents::OpenDocuments::by_location(engine.store(), engine.sole_documents(), &file)
            .is_some()
    });

    let squiggles = |engine: &HimarkEngine| -> usize {
        let store = engine.store();
        let Some(state) =
            workbench_shell::workspace::session_state(store, himark_plugins::wid(window))
        else {
            return 0;
        };
        let Some(id) = documents::OpenDocuments::by_location(store, state.documents(), &file)
        else {
            return 0;
        };
        let Some(document) = documents::OpenDocuments::document_ref(store, state.documents(), id)
        else {
            return 0;
        };
        let Some(markup) = document.feature_markup(ahp_lsp::diagnostics::diagnostics_markup())
        else {
            return 0;
        };
        let mut inline = Vec::new();
        let mut hidden = Vec::new();
        markup.marks_inline_hidden_in(0..u32::MAX, &mut inline, &mut hidden);
        inline.len()
    };
    settle_until(&mut engine, "the opened document squiggles", |engine| {
        squiggles(engine) > 0
    });

    // The live road, pre-restart: emptying the document clears the
    // squiggle (the fake server publishes EMPTY diagnostics for an
    // empty document), retyping brings it back.
    let select_all = |engine: &mut HimarkEngine| {
        let _ = workbench_shell::test_driver::key(
            engine,
            imba::event::Key::Char('a'),
            imba::event::Modifiers {
                command: true,
                ..Default::default()
            },
        );
        let _ = workbench_shell::test_driver::key(
            engine,
            imba::event::Key::Backspace,
            imba::event::Modifiers::default(),
        );
    };
    select_all(&mut engine);
    settle_until(
        &mut engine,
        "the emptied document clears squiggles",
        |engine| squiggles(engine) == 0,
    );
    assert!(workbench_shell::test_driver::type_text(&mut engine, "x"));
    settle_until(
        &mut engine,
        "the retyped document squiggles again",
        |engine| squiggles(engine) > 0,
    );
    // Back to empty, verified clear — the post-restart probe runs in
    // the CREATING direction, which no client-side sweep can fake:
    // only a live language server mints a squiggle.
    select_all(&mut engine);
    settle_until(&mut engine, "cleared again before the restart", |engine| {
        squiggles(engine) == 0
    });

    // The RESTART: the reborn host shares the disk and the language
    // server CONFIG — but every channel and LSP process is gone.
    restart_backend(&fs, &probe, 1, vec![language_server()]);

    // The same gesture after the restart: the edit must reach the
    // reborn host's fresh language server and its PUBLISH must reach
    // the squiggles. A lane frozen on its dead channel never hears,
    // and a mark can only be BORN from the channel.
    assert!(workbench_shell::test_driver::type_text(&mut engine, "y"));
    settle_until(
        &mut engine,
        "the post-restart edit grows a squiggle from the reborn server",
        |engine| squiggles(engine) > 0,
    );
}

/// The host lost a document that this client holds (a restart here;
/// a long disconnect does the same). The open document must hear it
/// and follow its file again — a text that no channel feeds stays
/// as it was while the file changes (2026-12-22).
#[test]
fn an_open_document_follows_its_file_after_the_host_lost_it() {
    let probe = Arc::new(common::probe::Probe::default());
    let (_host, mut engine, window, fs) =
        hosted_engine_probed(Vec::new(), Some(Arc::clone(&probe)));
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["watched.md"],
        "alpha\n",
    );
    let synced = |engine: &HimarkEngine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|entity| {
                entity
                    .1
                    .location()
                    .is_some_and(|location| !documents::is_synthetic(location))
            })
            .is_some_and(|(id, _)| {
                on_channel(engine, id)
            })
    };
    settle_until(&mut engine, "the document channel went live", |engine| {
        synced(engine)
    });

    restart_backend(&fs, &probe, 1, Vec::new());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut round = 0;
    loop {
        round += 1;
        fs.write(&["watched.md"], &format!("alpha\nAFTER {round}\n"));
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("AFTER"));
        if showing {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the document stayed at its old text while the file changed"
        );
    }

    // Restored: the document asked the reborn host for a channel
    // again, and the host feeds it as before.
    settle_until(&mut engine, "the document attached to the reborn host", |engine| {
        synced(engine)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["watched.md"], "alpha\nATTACHED AGAIN\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .is_some_and(|text| text.contains("ATTACHED AGAIN"));
        if showing {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the restored document does not follow its file"
        );
    }
    assert!(synced(&engine), "the host feeds the restored document");
}

/// A host without the Documents extension: the client serves the
/// document itself over reading, watching and writing the resource,
/// and the open document cannot tell. It follows its file, merges
/// the file's change into unsaved typing, and saves.
#[test]
fn a_host_without_documents_is_served_by_the_client() {
    let (_host, mut engine, window, fs) =
        hosted_engine_configured(Vec::new(), None, |config| config.documents = false);
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["plain.md"],
        "alpha\nbeta\n",
    );
    let entity = |engine: &HimarkEngine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, entity)| entity.name() == "plain.md")
    };
    let text = |engine: &mut HimarkEngine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default()
    };
    settle_until(&mut engine, "the document has a channel", |engine| {
        entity(engine).is_some_and(|(id, entity)| {
            on_channel(engine, id)
        })
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["plain.md"], "alpha\nbeta\ngamma\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        if text(&mut engine).contains("gamma") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the document does not follow its file"
        );
    }

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "MINE "
    ));
    settle(&mut engine);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["plain.md"], "alpha\nbeta\nEXTERNAL\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = text(&mut engine);
        if showing.contains("MINE") && showing.contains("EXTERNAL") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the file's change never merged into the unsaved typing: {showing:?}"
        );
    }

    assert!(engine.perform_command_at(Some(window), "file.save"));
    settle_until(&mut engine, "the save landed on disk", |engine| {
        fs.read(&["plain.md"])
            .is_some_and(|stored| stored.contains("MINE") && stored.contains("EXTERNAL"))
            && entity(engine).is_some_and(|(_, entity)| !entity.modified())
    });
}

/// A document with unsaved typing, lost by the host: it asks the
/// reborn host for a document again at once. The host's text — the
/// file as it is now — becomes the confirmed text, and the typing
/// since the last save goes to the host on top of it, still unsaved.
#[test]
fn unsaved_typing_survives_the_host_losing_the_document() {
    let probe = Arc::new(common::probe::Probe::default());
    let (_host, mut engine, window, fs) =
        hosted_engine_probed(Vec::new(), Some(Arc::clone(&probe)));
    open_picked(
        &mut engine,
        &_host.seat,
        window,
        &fs,
        &["typed.md"],
        "alpha\nbeta\n",
    );
    let synced = |engine: &HimarkEngine| {
        documents::OpenDocuments::list(engine.store(), engine.sole_documents())
            .into_iter()
            .find(|(_, entity)| entity.name() == "typed.md")
            .is_some_and(|(id, _)| {
                on_channel(engine, id)
            })
    };
    let text = |engine: &mut HimarkEngine| {
        engine
            .substring(
                window,
                HimarkRange {
                    start: 0,
                    length: u32::MAX,
                },
            )
            .unwrap_or_default()
    };
    settle_until(&mut engine, "the document channel went live", |engine| {
        synced(engine)
    });

    assert!(workbench_shell::test_driver::type_text(
        &mut engine,
        "MINE "
    ));
    settle(&mut engine);

    restart_backend(&fs, &probe, 1, Vec::new());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["typed.md"], "alpha\nEXTERNAL\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        let showing = text(&mut engine);
        if showing.contains("MINE") && showing.contains("EXTERNAL") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the file's change never merged into the unsaved typing: {showing:?}"
        );
    }
    assert!(
        synced(&engine),
        "the document is the host's again, unsaved typing and all"
    );
    assert!(
        fs.read(&["typed.md"])
            .is_some_and(|stored| !stored.contains("MINE")),
        "the typing is still unsaved"
    );
    let (_, entity) = documents::OpenDocuments::list(engine.store(), engine.sole_documents())
        .into_iter()
        .find(|(_, entity)| entity.name() == "typed.md")
        .expect("the document");
    assert!(entity.modified(), "the document still has unsaved edits");

    // The caret stayed where the typing left it.
    assert!(workbench_shell::test_driver::type_text(&mut engine, "TOO "));
    settle(&mut engine);
    assert!(
        text(&mut engine).contains("MINE TOO "),
        "the caret moved: {:?}",
        text(&mut engine)
    );

    // The save goes through the host's new document.
    assert!(engine.perform_command_at(Some(window), "file.save"));
    settle_until(&mut engine, "the save landed on disk", |_| {
        fs.read(&["typed.md"])
            .is_some_and(|stored| stored.contains("MINE TOO ") && stored.contains("EXTERNAL"))
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        fs.write(&["typed.md"], "ATTACHED AGAIN\n");
        std::thread::sleep(std::time::Duration::from_millis(200));
        settle(&mut engine);
        if text(&mut engine).contains("ATTACHED AGAIN") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the restored document does not follow its file"
        );
    }
}

/// The watch law, end to end, across a HOST RESTART: the watch died
/// with its connection, the wire SAID so, the tree re-opened the
/// folder on the reborn host through the one `open_folder` road —
/// so a file born after the restart still appears on its own. The
/// reborn host shares the old one's disk (a real restart keeps it);
/// everything in its memory — the watch registry above all — is gone.
#[test]
fn the_tree_follows_filesystem_changes_across_a_host_restart() {
    let probe = Arc::new(common::probe::Probe::default());
    let (_host, mut engine, window, fs) =
        hosted_engine_probed(Vec::new(), Some(Arc::clone(&probe)));

    fs.write(&["project", "README.md"], "# readme");
    fs.write(&["project", "src", "lib.rs"], "fn main() {}");

    assert!(engine.perform_command_at(Some(window), "file.open"));
    settle(&mut engine);
    let request = pick_request(&mut engine, &_host.seat);
    assert!(engine.host_picked(request, vec![fs.dir(&["project"])]));
    settle_into_session(&mut engine);

    assert!(engine.perform_command_at(Some(window), "files.tree"));
    settle(&mut engine);
    let mut surface = gfx_raster::raster_tuple((900, 700)).expect("surface");
    let _ = engine.draw(
        window,
        &surface.canvas(),
        Pt(450.0),
        Pt(350.0),
        gfx::Density(2.0),
    );
    settle(&mut engine);
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(0.0),
    );
    let _ = workbench_shell::test_driver::animate(
        &mut engine,
        imba::anim::AnimationClock::from_millis(1_000.0),
    );
    settle(&mut engine);
    let rows = |engine: &HimarkEngine| -> usize {
        workbench::window::Windows::window_ref(engine.store(), engine.sole_window())
            .and_then(|entity| {
                entity
                    .dock_panel()?
                    .as_any()
                    .downcast_ref::<filetree::SessionTreeView>()
                    .map(filetree::SessionTreeView::row_count)
            })
            .unwrap_or(0)
    };
    let row_y = tree_row_y(&engine, 0);
    assert!(
        workbench_shell::test_driver::click(
            &mut engine,
            dock_x(Pt(20.0)),
            row_y,
            Pt(450.0),
            Pt(350.0)
        ),
        "the root row took the click"
    );
    settle_until(&mut engine, "the root listing landed", |engine| {
        rows(engine) == 3
    });

    // The RESTART: the engine's standing connection is cut; the
    // reborn host behind the redirect knows no watches.
    restart_backend(&fs, &probe, 1, Vec::new());

    // The filesystem moves while only the reborn host is looking.
    // Nothing but the watch road can carry this into the tree: the
    // died watch must re-open the folder on the new host.
    fs.write(&["project", "GREETING.md"], "hello");
    settle_until(&mut engine, "the restart-born file appears", |engine| {
        rows(engine) == 4
    });

    // And the re-opened watch is LIVE, not a one-shot relist.
    std::fs::remove_file(fs.root.join("project").join("GREETING.md")).expect("remove");
    settle_until(&mut engine, "the deleted file leaves the tree", |engine| {
        rows(engine) == 3
    });
}

/// gpui on Wayland reports every touchpad event as a bare `Changed`
/// (no `Began`, no `Ended`). The first pane scrolled must not own the
/// routing forever: after a pause, the pane under the pointer scrolls.
#[test]
fn a_bare_changed_stream_releases_its_owner_after_a_pause() {
    let mut engine = himark_plugins::with_fonts(AppFonts::embedded());
    let a = WindowEngine::open_window(&mut engine);
    let mut surface = gfx_raster::raster_tuple((1100, 800)).expect("surface");
    let mut draw = |engine: &mut HimarkEngine| {
        let _ = engine.draw(
            a,
            &surface.canvas(),
            Pt(550.0),
            Pt(400.0),
            gfx::Density(2.0),
        );
    };
    draw(&mut engine);
    open_demo_wall(&mut engine, a);
    for _ in 0..10 {
        settle(&mut engine);
        draw(&mut engine);
    }
    assert!(engine.perform_command_at(Some(a), "workbench.split-pane"));
    for _ in 0..10 {
        settle(&mut engine);
        draw(&mut engine);
    }
    let changed = |engine: &mut HimarkEngine, x: Pt, dy: Pt| {
        engine.scroll_phased_at_time(
            a,
            x,
            Pt(200.0),
            Pt(0.0),
            dy,
            himark_plugins::scroll_phase(HIMARK_SCROLL_PHASE_CHANGED),
            0.0,
        )
    };
    let (left, right) = (Pt(137.5), Pt(412.5));

    assert!(changed(&mut engine, left, Pt(60.0)));
    assert!(engine.flush_scroll(a), "the stream claims the left pane");
    // Mid-stream, the claim holds: the right pane refuses.
    assert!(changed(&mut engine, right, Pt(20.0)));
    assert!(
        !engine.flush_scroll(a),
        "an unbroken stream stays the left pane's"
    );

    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(changed(&mut engine, right, Pt(20.0)));
    assert!(
        engine.flush_scroll(a),
        "after a pause the stream is a new gesture: the right pane scrolls"
    );
}
