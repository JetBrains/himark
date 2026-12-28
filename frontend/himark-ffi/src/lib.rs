// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The C BRIDGE to himark — sessions, minted bridges, the stage
//! road, IME, overlays: the surface a native shell (the iOS app)
//! consumes. Window-free by construction: the workbench's own C
//! half lives in `workbench-shell::capi`.

#[allow(unused_imports)]
use std::collections::VecDeque;
use std::ffi::{c_char, c_void};
use std::sync::Arc;

pub mod bridges;
pub use crate::bridges::himark_perform_command;
pub mod host;
#[cfg(all(feature = "metal-shell", any(target_os = "macos", target_os = "ios")))]
pub mod surface;
pub use host::{HimarkHostCallbacks, HimarkLocation};

use himark::app::Himark;
use imba::event::Key;
pub use imba::event::PointerShape;

/// A pointer event's answer: whether a frame is owed, and the shape
/// the pointer takes over what the hit test found. Derived from this
/// event alone — the shell drives the platform cursor from it and
/// keeps nothing, so no stale shape can stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointed {
    pub changed: bool,
    pub shape: PointerShape,
}

#[derive(Clone, Copy, Default)]
pub struct AgentHostFilesystemCapabilities {
    pub fetch_document: bool,
    pub store_document: bool,
    pub list_directory: bool,
}

impl AgentHostFilesystemCapabilities {
    pub const fn all() -> Self {
        Self {
            fetch_document: true,
            store_document: true,
            list_directory: true,
        }
    }
}

/// `Himark` IS the engine — the C handle is it; this alias is the
/// opaque name the header has always spoken.
pub type HimarkEngine = Himark;

/// The C surface's own between-call state, as ONE store resident:
/// the host-callback bridge, the click-run counter the shells
/// without native click counts lean on, and the cut text parked
/// between the host's two sized-string calls. The engine knows
/// none of it.
#[derive(Clone)]
pub struct FfiSeat(pub Arc<FfiSeatState>);

#[derive(Default)]
pub struct FfiSeatState {
    host: std::sync::Mutex<Option<Arc<host::HostBridge>>>,
    pub clicks: std::sync::Mutex<ClickCounter>,
    pub pending_cut: std::sync::Mutex<Option<String>>,
}

impl FfiSeatState {
    pub fn set_host_bridge(&self, bridge: Arc<host::HostBridge>) {
        *self.host.lock().expect("the host seat") = Some(bridge);
    }

    pub fn host_bridge(&self) -> Option<Arc<host::HostBridge>> {
        self.host.lock().expect("the host seat").clone()
    }
}

/// Seat the C surface's state — the boot calls it once, before the
/// first extern can land.
pub fn install_seat(app: &mut Himark) {
    if app.store().get::<FfiSeat>().is_some() {
        return;
    }
    app.with_store(|store| store.put(FfiSeat(Arc::new(FfiSeatState::default()))));
}

/// The seat, from any extern — the boot installed it.
pub fn ffi_seat(store: &imba::store::Store) -> Arc<FfiSeatState> {
    Arc::clone(
        &store
            .get::<FfiSeat>()
            .expect("the ffi seat is installed at boot")
            .0,
    )
}

#[derive(Default)]
pub struct ClickCounter {
    last: Option<std::time::Instant>,
    point: (f32, f32),
    count: u8,
}

impl ClickCounter {
    const SLACK: f32 = 3.0;

    pub fn count(&mut self, x: f32, y: f32) -> u8 {
        let now = std::time::Instant::now();
        let run = self
            .last
            .is_some_and(|last| now.duration_since(last).as_millis() < 500)
            && (x - self.point.0).abs() <= Self::SLACK
            && (y - self.point.1).abs() <= Self::SLACK;
        self.count = if run { (self.count + 1).min(3) } else { 1 };
        self.last = Some(now);
        self.point = (x, y);
        self.count
    }
}

pub use himark::host::Worker as HimarkWorker;

#[derive(Clone, Copy)]
struct Wake {
    callback: extern "C" fn(*mut c_void),
    context: *mut c_void,
}

unsafe impl Send for Wake {}

impl Wake {
    fn fire(self) {
        (self.callback)(self.context);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HimarkRange {
    pub start: u32,

    pub length: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HimarkRect {
    pub x: f32,

    pub y: f32,

    pub width: f32,

    pub height: f32,
}

pub const HIMARK_KEY_BACKSPACE: u32 = 1;

pub const HIMARK_KEY_ENTER: u32 = 2;

pub const HIMARK_KEY_LEFT: u32 = 3;

pub const HIMARK_KEY_RIGHT: u32 = 4;

pub const HIMARK_KEY_UP: u32 = 5;

pub const HIMARK_KEY_DOWN: u32 = 6;

pub const HIMARK_KEY_ESCAPE: u32 = 7;

pub const HIMARK_KEY_TAB: u32 = 8;

pub const HIMARK_KEY_HOME: u32 = 9;

pub const HIMARK_KEY_END: u32 = 10;

pub const HIMARK_KEY_PAGE_UP: u32 = 11;

pub const HIMARK_KEY_PAGE_DOWN: u32 = 12;

pub const HIMARK_KEY_DELETE: u32 = 13;

pub const HIMARK_KEY_F1: u32 = 20;

pub const HIMARK_KEY_CHAR_BASE: u32 = 0x20;

pub const HIMARK_MOD_SHIFT: u32 = 1;

pub const HIMARK_MOD_CONTROL: u32 = 2;

pub const HIMARK_MOD_ALT: u32 = 4;

pub const HIMARK_MOD_COMMAND: u32 = 8;

/// No phase information: a legacy wheel tick, or a host that cannot
/// tell gestures apart.
pub const HIMARK_SCROLL_PHASE_NONE: u32 = 0;

pub const HIMARK_SCROLL_PHASE_MAY_BEGIN: u32 = 1;

pub const HIMARK_SCROLL_PHASE_BEGAN: u32 = 2;

pub const HIMARK_SCROLL_PHASE_CHANGED: u32 = 3;

pub const HIMARK_SCROLL_PHASE_ENDED: u32 = 4;

pub const HIMARK_SCROLL_PHASE_MOMENTUM_BEGAN: u32 = 5;

pub const HIMARK_SCROLL_PHASE_MOMENTUM_CHANGED: u32 = 6;

pub const HIMARK_SCROLL_PHASE_MOMENTUM_ENDED: u32 = 7;

pub const HIMARK_SCROLL_PHASE_CANCELLED: u32 = 8;

/// Whether this event starts a new scroll gesture. Explicit finger-down
/// phases always do; momentum never does — it belongs to the flick that
/// spawned it. Phaseless events and bare `changed` streams (hosts that
/// never report a `began`) fall back to the pause heuristic so a stale
/// owner cannot wedge the routing forever.
pub fn scroll_phase(phase: u32) -> himark::host::ScrollPhase {
    use himark::host::ScrollPhase as P;
    match phase {
        HIMARK_SCROLL_PHASE_MAY_BEGIN => P::MayBegin,
        HIMARK_SCROLL_PHASE_BEGAN => P::Began,
        HIMARK_SCROLL_PHASE_CHANGED => P::Changed,
        HIMARK_SCROLL_PHASE_ENDED => P::Ended,
        HIMARK_SCROLL_PHASE_CANCELLED => P::Cancelled,
        HIMARK_SCROLL_PHASE_MOMENTUM_BEGAN => P::MomentumBegan,
        HIMARK_SCROLL_PHASE_MOMENTUM_CHANGED => P::MomentumChanged,
        HIMARK_SCROLL_PHASE_MOMENTUM_ENDED => P::MomentumEnded,
        _ => P::None,
    }
}

pub fn scroll_gesture_boundary(phase: u32, paused: bool) -> bool {
    scroll_phase(phase).boundary(paused)
}

pub fn map_key(code: u32) -> Option<Key> {
    Some(match code {
        HIMARK_KEY_BACKSPACE => Key::Backspace,
        HIMARK_KEY_ENTER => Key::Enter,
        HIMARK_KEY_LEFT => Key::Left,
        HIMARK_KEY_RIGHT => Key::Right,
        HIMARK_KEY_UP => Key::Up,
        HIMARK_KEY_DOWN => Key::Down,
        HIMARK_KEY_ESCAPE => Key::Escape,
        HIMARK_KEY_TAB => Key::Tab,
        HIMARK_KEY_HOME => Key::Home,
        HIMARK_KEY_END => Key::End,
        HIMARK_KEY_PAGE_UP => Key::PageUp,
        HIMARK_KEY_PAGE_DOWN => Key::PageDown,
        HIMARK_KEY_DELETE => Key::Delete,
        code if (HIMARK_KEY_F1..HIMARK_KEY_F1 + 12).contains(&code) => {
            Key::F((code - HIMARK_KEY_F1 + 1) as u8)
        }
        code if code >= HIMARK_KEY_CHAR_BASE => Key::Char(char::from_u32(code)?),
        _ => return None,
    })
}

pub fn map_mods(mods: u32) -> imba::event::Modifiers {
    imba::event::Modifiers {
        shift: mods & HIMARK_MOD_SHIFT != 0,
        control: mods & HIMARK_MOD_CONTROL != 0,
        alt: mods & HIMARK_MOD_ALT != 0,
        command: mods & HIMARK_MOD_COMMAND != 0,
    }
}

/// Everything the engine needs from its host, taken AT CREATION —
/// no half-wired engine ever exists, and the effects a boot batch
/// launches wake the host's executor instead of firing into empty
/// slots. One `ctx` serves every callback; `on_navigate` may be
/// null for a shell that claims no places.
#[repr(C)]
pub struct HimarkEngineCallbacks {
    pub ctx: *mut c_void,
    pub wake: extern "C" fn(*mut c_void),
    pub effect_wake: extern "C" fn(*mut c_void),
    #[allow(clippy::type_complexity)]
    pub on_navigate: Option<
        unsafe extern "C" fn(
            ctx: *mut c_void,
            origin: crate::bridges::HimarkBridge,
            place: crate::bridges::HimarkPlace,
            kind: u32,
            title: *const c_char,
            title_len: usize,
            focus: bool,
        ) -> bool,
    >,
}

/// The C SURFACE's doors over the engine — `Himark` IS the engine;
/// this trait only adds what the C ABI needs (key/phase maps, the
/// sized-string IME family, the host-callback seats). The opaque C
/// handle `HimarkEngine` is a type alias.
pub trait HimarkEngineExt {
    fn set_wake_raw(&self, callback: extern "C" fn(*mut c_void), context: *mut c_void);

    fn set_effect_wake_raw(&self, callback: extern "C" fn(*mut c_void), context: *mut c_void);

    fn record_latency(&mut self, now_secs: f64);

    fn clipboard_copy(&mut self, window: himark::bridge::ViewBridgeId) -> Option<String>;

    fn clipboard_cut(&mut self, window: himark::bridge::ViewBridgeId) -> Option<String>;

    fn clipboard_paste(&mut self, window: himark::bridge::ViewBridgeId, text: &str) -> bool;

    fn text_input_replacing(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        text: &str,
        replacement: HimarkRange,
    ) -> bool;

    /// The standing toolbar height, in points — the shell
    /// sizes its title-bar accessory from it.
    fn toolbar_height(&self) -> f32;

    /// The host chrome inset the toolbar clears (the macOS traffic
    /// lights) — at boot and on fullscreen moves.
    fn set_chrome_clearance(&mut self, width: f32);

    /// The shell's form, set once at boot (`HIMARK_FORM_*`): the
    /// appearance commands pick the form's theme pair from here on,
    /// and the standing appearance re-applies in the new pair — through
    /// the registered command, so the change propagates like any
    /// theme switch. Answers whether the form was known.
    fn set_form(&mut self, form: u32) -> bool;

    fn host_picked(
        &mut self,
        request: host::HimarkRequest,
        locations: Vec<editor::location::ResourceLocation>,
    ) -> bool;

    fn host_picked_folder(
        &mut self,
        request: host::HimarkRequest,
        location: Option<editor::location::ResourceLocation>,
    ) -> bool;

    fn host_fetched(&mut self, request: host::HimarkRequest, text: Option<String>) -> bool;

    #[doc(hidden)]
    fn file_changed(&mut self, subscription: documents::watch::Subscription) -> bool;

    fn has_text_focus(&mut self, window: himark::bridge::ViewBridgeId) -> bool;

    fn has_marked_text(&mut self, window: himark::bridge::ViewBridgeId) -> bool;

    fn marked_range(&mut self, window: himark::bridge::ViewBridgeId) -> Option<HimarkRange>;

    fn selected_range(&mut self, window: himark::bridge::ViewBridgeId) -> Option<HimarkRange>;

    fn set_marked_text(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        text: &str,
        selected: HimarkRange,
        replacement: Option<HimarkRange>,
    ) -> bool;

    fn unmark_text(&mut self, window: himark::bridge::ViewBridgeId) -> bool;

    fn set_selected_range(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> bool;

    fn document_length(&mut self, window: himark::bridge::ViewBridgeId) -> Option<u32>;

    fn reveal_selection(&mut self, window: himark::bridge::ViewBridgeId) -> bool;

    fn selection_rects(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Vec<HimarkRect>;

    fn first_rect(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Option<HimarkRect>;

    fn char_index_at(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        x: f32,
        y: f32,
    ) -> Option<u32>;

    fn substring(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Option<String>;

    unsafe fn substring_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut c_char,
        cap: usize,
    ) -> usize;

    unsafe fn marked_range_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut HimarkRange,
    ) -> bool;

    unsafe fn selected_range_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut HimarkRange,
    ) -> bool;

    unsafe fn first_rect_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut HimarkRect,
    ) -> bool;

    unsafe fn document_length_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut u32,
    ) -> bool;

    unsafe fn selection_rects_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut HimarkRect,
        cap: usize,
    ) -> usize;
    fn host_stored(&mut self, request: host::HimarkRequest, stored: bool) -> bool;
    fn host_listed(
        &mut self,
        request: host::HimarkRequest,
        entries: Option<Vec<editor::location::ResourceLocation>>,
    ) -> bool;
}

impl HimarkEngineExt for Himark {
    fn set_wake_raw(&self, callback: extern "C" fn(*mut c_void), context: *mut c_void) {
        let wake = Wake { callback, context };
        self.set_wake(move || wake.fire());
    }

    fn set_effect_wake_raw(&self, callback: extern "C" fn(*mut c_void), context: *mut c_void) {
        let wake = Wake { callback, context };
        self.set_effect_wake(move || wake.fire());
    }

    fn record_latency(&mut self, now_secs: f64) {
        let latency_ns = self.stats().latency_ns();
        if let Some(event_started_at) = self.stats().latency_event_start() {
            let latency = (now_secs - event_started_at).max(0.0);
            latency_ns.store(
                (latency * 1_000_000_000.0) as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
            self.stats_mut().clear_latency_event_start();
        }
    }

    fn clipboard_copy(&mut self, window: himark::bridge::ViewBridgeId) -> Option<String> {
        self.with_clipboard_client(window, |client| client.copy().map(|content| content.text))
            .flatten()
    }

    fn clipboard_cut(&mut self, window: himark::bridge::ViewBridgeId) -> Option<String> {
        self.with_clipboard_client(window, |client| client.cut().map(|content| content.text))
            .flatten()
    }

    fn clipboard_paste(&mut self, window: himark::bridge::ViewBridgeId, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.with_clipboard_client(window, |client| {
            client.paste(&imba::clipboard::ClipboardContent {
                text: text.to_owned(),
            })
        })
        .unwrap_or(false)
    }

    // Pub like its C export `himark_text_input_replacing`: the Rust
    // shell walks the same IME road the Swift one does.
    fn text_input_replacing(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        text: &str,
        replacement: HimarkRange,
    ) -> bool {
        self.with_ime_client(window, |client| {
            client.insert_text(text, Some((replacement.start, replacement.length)))
        })
        .is_some()
    }

    /// The standing toolbar height, in points — the shell
    /// sizes its title-bar accessory from it.
    fn toolbar_height(&self) -> f32 {
        ::editor::env::Themes::of(self.store())
            .part(::hikit::chrome::ToolbarChrome::KEY)
            .height
            .0
    }

    /// The host chrome inset the toolbar clears (the macOS traffic
    /// lights) — at boot and on fullscreen moves.
    fn set_chrome_clearance(&mut self, width: f32) {
        self.ui_ctx()
            .set(::hikit::chrome::ChromeClearance(gfx::Pt(width)));
    }

    /// The shell's form, set once at boot (`HIMARK_FORM_*`): the
    /// appearance commands pick the form's theme pair from here on,
    /// and the standing appearance re-applies in the new pair — through
    /// the registered command, so the change propagates like any
    /// theme switch. Answers whether the form was known.
    fn set_form(&mut self, form: u32) -> bool {
        let form = match form {
            HIMARK_FORM_DESKTOP => himark::form::Form::Desktop,
            HIMARK_FORM_PHONE => himark::form::Form::Phone,
            other => {
                eprintln!("[ffi] form {other} is not one this engine knows — refused");
                return false;
            }
        };
        if himark::form::Form::of(self.store()) == form {
            return true;
        }
        self.with_store(|store| himark::form::Form::set(store, form));
        let dark = himark::form::theme_is_dark(self.store());
        self.perform_command_at(None, if dark { "theme.dark" } else { "theme.light" })
    }

    fn host_picked(
        &mut self,
        request: host::HimarkRequest,
        locations: Vec<editor::location::ResourceLocation>,
    ) -> bool {
        ffi_seat(self.store())
            .host_bridge()
            .is_some_and(|host| host.requests.fulfill(request, Box::new(locations)))
    }

    fn host_picked_folder(
        &mut self,
        request: host::HimarkRequest,
        location: Option<editor::location::ResourceLocation>,
    ) -> bool {
        ffi_seat(self.store())
            .host_bridge()
            .is_some_and(|host| host.requests.fulfill(request, Box::new(location)))
    }

    fn host_fetched(&mut self, request: host::HimarkRequest, text: Option<String>) -> bool {
        ffi_seat(self.store())
            .host_bridge()
            .is_some_and(|host| host.requests.fulfill(request, Box::new(text)))
    }

    #[doc(hidden)]
    fn file_changed(&mut self, subscription: documents::watch::Subscription) -> bool {
        if subscription.0 == 0 {
            return false;
        }
        self.poster()
            .post(himark::app::AppCommand::FileChanged(subscription));
        true
    }

    fn host_stored(&mut self, request: host::HimarkRequest, stored: bool) -> bool {
        ffi_seat(self.store())
            .host_bridge()
            .is_some_and(|host| host.requests.fulfill(request, Box::new(stored)))
    }

    fn host_listed(
        &mut self,
        request: host::HimarkRequest,
        entries: Option<Vec<editor::location::ResourceLocation>>,
    ) -> bool {
        ffi_seat(self.store())
            .host_bridge()
            .is_some_and(|host| host.requests.fulfill(request, Box::new(entries)))
    }

    fn has_text_focus(&mut self, window: himark::bridge::ViewBridgeId) -> bool {
        self.with_ime_client(window, |_| ()).is_some()
    }

    fn has_marked_text(&mut self, window: himark::bridge::ViewBridgeId) -> bool {
        self.with_ime_client(window, |client| client.has_marked_text())
            .unwrap_or(false)
    }

    fn marked_range(&mut self, window: himark::bridge::ViewBridgeId) -> Option<HimarkRange> {
        self.with_ime_client(window, |client| client.marked_range())?
            .map(|(start, end)| HimarkRange {
                start,
                length: end.saturating_sub(start),
            })
    }

    fn selected_range(&mut self, window: himark::bridge::ViewBridgeId) -> Option<HimarkRange> {
        self.with_ime_client(window, |client| client.selected_range())?
            .map(|(start, end)| HimarkRange {
                start,
                length: end.saturating_sub(start),
            })
    }

    fn set_marked_text(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        text: &str,
        selected: HimarkRange,
        replacement: Option<HimarkRange>,
    ) -> bool {
        let replacement = replacement.map(|range| (range.start, range.length));
        self.with_ime_client(window, |client| {
            client.set_marked_text(text, (selected.start, selected.length), replacement)
        })
        .is_some()
    }

    fn unmark_text(&mut self, window: himark::bridge::ViewBridgeId) -> bool {
        self.with_ime_client(window, |client| client.unmark_text())
            .is_some()
    }

    fn set_selected_range(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> bool {
        self.with_ime_client(window, |client| {
            client.set_selected_range(range.start, range.length)
        })
        .is_some()
    }

    fn document_length(&mut self, window: himark::bridge::ViewBridgeId) -> Option<u32> {
        self.with_ime_client(window, |client| client.document_length())
    }

    fn reveal_selection(&mut self, window: himark::bridge::ViewBridgeId) -> bool {
        self.with_ime_client(window, |client| client.reveal_selection())
            .is_some()
    }

    fn selection_rects(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Vec<HimarkRect> {
        self.with_ime_client(window, |client| {
            client
                .selection_rects(range.start, range.length)
                .into_iter()
                .map(|(x, y, width, height)| HimarkRect {
                    x: x.0,
                    y: y.0,
                    width: width.0,
                    height: height.0,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    fn first_rect(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Option<HimarkRect> {
        self.with_ime_client(window, |client| {
            client.first_rect(range.start, range.length)
        })?
        .map(|(x, y, width, height)| HimarkRect {
            x: x.0,
            y: y.0,
            width: width.0,
            height: height.0,
        })
    }

    fn char_index_at(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        x: f32,
        y: f32,
    ) -> Option<u32> {
        self.with_ime_client(window, |client| {
            client.char_index_at(gfx::Pt(x), gfx::Pt(y))
        })?
    }

    fn substring(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
    ) -> Option<String> {
        self.with_ime_client(window, |client| {
            client.substring_utf16(range.start, range.length)
        })?
    }

    unsafe fn substring_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut c_char,
        cap: usize,
    ) -> usize {
        copy_optional_utf8(self.substring(window, range), out, cap)
    }

    unsafe fn marked_range_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut HimarkRange,
    ) -> bool {
        write_optional_out(self.marked_range(window), out)
    }

    unsafe fn selected_range_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut HimarkRange,
    ) -> bool {
        write_optional_out(self.selected_range(window), out)
    }

    unsafe fn first_rect_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut HimarkRect,
    ) -> bool {
        write_optional_out(self.first_rect(window, range), out)
    }

    unsafe fn document_length_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        out: *mut u32,
    ) -> bool {
        write_optional_out(self.document_length(window), out)
    }

    unsafe fn selection_rects_raw(
        &mut self,
        window: himark::bridge::ViewBridgeId,
        range: HimarkRange,
        out: *mut HimarkRect,
        cap: usize,
    ) -> usize {
        let rects = self.selection_rects(window, range);
        if out.is_null() || rects.len() > cap {
            return rects.len();
        }
        std::ptr::copy_nonoverlapping(rects.as_ptr(), out, rects.len());
        rects.len()
    }
}

/// Seat the host's capability callbacks — a CONSTRUCTION step:
/// `himark_create` runs it right after composition, and a Rust
/// composition root calls it before handing the engine out. The
/// capability-gated chrome (pickers, share, agent-fs routes) rides
/// whichever callbacks are present.
pub fn install_host_callbacks(app: &mut Himark, callbacks: HimarkHostCallbacks) {
    let bridge = host::HostBridge::new(callbacks);
    let chrome = app.store().get::<host::HostChrome>().cloned();
    if callbacks.pick_files.is_some() {
        app.register_handler::<host::FilePickerEffect>(host::FilePickerHandler(Arc::clone(
            &bridge,
        )));
        if let Some(chrome) = &chrome {
            if let Some(on_pick_files) = &chrome.on_pick_files {
                on_pick_files(app);
            }
            // The AHP folder-grant picker — seated by the AHP
            // capi; this crate only marshals.
            if let Some(on_pick_folders) = &chrome.on_pick_folders {
                on_pick_folders(app, Arc::clone(&bridge));
            }
        }
    }
    if callbacks.set_clipboard.is_some() {
        if let Some(chrome) = &chrome {
            if let Some(on_clipboard) = &chrome.on_clipboard {
                on_clipboard(app);
            }
            // The share roads (host url, tailnet) — seated.
            if let Some(on_share) = &chrome.on_share {
                on_share(app, Arc::clone(&bridge));
            }
        }
    }

    // The agent-host FILESYSTEM routes ride a seat too: the
    // capabilities are this crate's C facts, the routes the AHP
    // capi's.
    if let Some(chrome) = &chrome {
        if let Some(on_agent_filesystem) = &chrome.on_agent_filesystem {
            on_agent_filesystem(
                app,
                AgentHostFilesystemCapabilities {
                    fetch_document: callbacks.fetch_document.is_some(),
                    store_document: callbacks.store_document.is_some(),
                    list_directory: callbacks.list_directory.is_some(),
                },
            );
        }
    }
    if callbacks.pick_save.is_some() {
        app.register_handler::<documents::PickSaveEffect>(host::PickSaveHandler(Arc::clone(
            &bridge,
        )));
    }
    if callbacks.open_url.is_some() {
        let door = Arc::clone(&bridge);
        app.with_store(|store| {
            store.put(himark::host::OpenUrl(Arc::new(move |url| {
                door.open_url(url);
            })));
        });
    }
    ffi_seat(app.store()).set_host_bridge(bridge);
}

/// Seat the C surface over a BOOTED app — the composition root
/// builds the app (plugins, host loop, connector) and hands it in
/// whole; `Himark` IS the engine, this only installs the C-side
/// between-call state.
pub fn assemble(mut app: Himark) -> Himark {
    install_seat(&mut app);
    app
}

/// A composed PLUGIN SET, opaque to C: everything a shell wants in
/// its engine — the plugin list, the wire doors, the chrome seats —
/// baked into one deferred boot. The assembly crate mints the
/// production set (`himark_production_plugins`); `himark_create`
/// consumes exactly one.
pub struct HimarkPlugins(pub Box<dyn FnOnce() -> Himark>);

/// Boot the engine over a minted plugin set. The callbacks seat
/// right after composition, before the host can drive a batch —
/// `on_navigate` may be null for a shell that claims no places.
/// Consumes `plugins`; null answers null.
#[no_mangle]
pub unsafe extern "C" fn himark_create(
    callbacks: HimarkEngineCallbacks,
    host: HimarkHostCallbacks,
    plugins: *mut HimarkPlugins,
) -> *mut HimarkEngine {
    if plugins.is_null() {
        return std::ptr::null_mut();
    }
    let compose = Box::from_raw(plugins);
    let mut engine = assemble((compose.0)());
    engine.set_wake_raw(callbacks.wake, callbacks.ctx);
    engine.set_effect_wake_raw(callbacks.effect_wake, callbacks.ctx);
    if let Some(on_navigate) = callbacks.on_navigate {
        crate::bridges::seat_callback_shell(&mut engine, callbacks.ctx, on_navigate);
    }
    install_host_callbacks(&mut engine, host);
    Box::into_raw(Box::new(engine))
}

#[no_mangle]
pub unsafe extern "C" fn himark_destroy(engine: *mut HimarkEngine) {
    if !engine.is_null() {
        drop(Box::from_raw(engine));
    }
}

#[no_mangle]
pub unsafe extern "C" fn himark_run_pending(engine: *mut HimarkEngine) {
    if let Some(engine) = engine.as_ref() {
        engine.worker().run_pending();
    }
}

#[no_mangle]
pub unsafe extern "C" fn himark_drain(engine: *mut HimarkEngine) -> bool {
    engine.as_mut().map_or(false, HimarkEngine::drain)
}

#[no_mangle]
pub unsafe extern "C" fn himark_copy(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    out: *mut c_char,
    cap: usize,
) -> usize {
    engine.as_mut().map_or(0, |engine| {
        copy_optional_utf8(
            engine.clipboard_copy(himark::bridge::ViewBridgeId::from_raw(bridge.raw)),
            out,
            cap,
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_cut(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    out: *mut c_char,
    cap: usize,
) -> usize {
    engine.as_mut().map_or(0, |engine| {
        // The sized-string protocol calls twice. Cut is
        // side-effecting — the first run deletes the selection — so
        // it runs ONLY on the sizing probe; the fill call copies the
        // stashed text instead of cutting again (which would find no
        // selection and hand the pasteboard nothing).
        if out.is_null() {
            let cut = engine.clipboard_cut(himark::bridge::ViewBridgeId::from_raw(bridge.raw));
            let seat = ffi_seat(engine.store());
            let mut stash = seat.pending_cut.lock().expect("the cut stash");
            let len = cut.as_ref().map_or(0, String::len);
            *stash = cut;
            return len;
        }
        let seat = ffi_seat(engine.store());
        let taken = seat.pending_cut.lock().expect("the cut stash").take();
        copy_optional_utf8(taken, out, cap)
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_paste(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    utf8: *const c_char,
    len: usize,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let Some(text) = str_from(utf8, len) else {
        return false;
    };
    engine.clipboard_paste(himark::bridge::ViewBridgeId::from_raw(bridge.raw), text)
}

#[no_mangle]
pub unsafe extern "C" fn himark_text_input_replacing(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    utf8: *const c_char,
    len: usize,
    replacement: HimarkRange,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let Some(text) = str_from(utf8, len) else {
        return false;
    };
    engine.text_input_replacing(
        himark::bridge::ViewBridgeId::from_raw(bridge.raw),
        text,
        replacement,
    )
}

/// The pointer event's answer across the FFI: `changed` owes a frame;
/// `shape` is 0 for the platform default arrow, 1 for the pointing
/// hand. The shell applies the shape right away and stores nothing.
#[repr(C)]
pub struct HimarkPointed {
    pub changed: bool,
    pub shape: u32,
}

pub(crate) fn pointed(pointed: Option<Pointed>) -> HimarkPointed {
    let pointed = pointed.unwrap_or(Pointed {
        changed: false,
        shape: PointerShape::Default,
    });
    HimarkPointed {
        changed: pointed.changed,
        shape: match pointed.shape {
            PointerShape::Default => 0,
            PointerShape::Pointer => 1,
        },
    }
}

#[no_mangle]
pub unsafe extern "C" fn himark_animation_tick(engine: *mut HimarkEngine, now_ms: f64) -> bool {
    engine
        .as_mut()
        .map_or(false, |engine| engine.animation_tick(now_ms))
}

/// The desktop form: the workbench's theme pair (theme.json,
/// theme-light.json) — the engine's own default.
pub const HIMARK_FORM_DESKTOP: u32 = 0;
/// The phone form: the iOS pair (theme-ios.json, theme-ios-light.json)
/// — 3x metrics, rows that are tap targets, the phone's insets.
pub const HIMARK_FORM_PHONE: u32 = 1;

/// Tell the engine what it runs in — once, at boot, before the first
/// paint. The appearance commands (`theme.dark`, `theme.light`,
/// `theme.toggle`) pick the form's pair from then on; the standing
/// appearance re-applies in the new pair at once. Answers false for
/// an unknown form.
#[no_mangle]
pub unsafe extern "C" fn himark_set_form(engine: *mut HimarkEngine, form: u32) -> bool {
    engine
        .as_mut()
        .map_or(false, |engine| engine.set_form(form))
}

#[no_mangle]
pub unsafe extern "C" fn himark_toolbar_height(engine: *mut HimarkEngine) -> f32 {
    engine
        .as_mut()
        .map_or(0.0, |engine| engine.toolbar_height())
}

#[no_mangle]
pub unsafe extern "C" fn himark_set_chrome_clearance(engine: *mut HimarkEngine, width: f32) {
    if let Some(engine) = engine.as_mut() {
        engine.set_chrome_clearance(width);
    }
}

#[no_mangle]
pub unsafe extern "C" fn himark_host_picked(
    engine: *mut HimarkEngine,
    request: host::HimarkRequest,
    locations: *const HimarkLocation,
    count: usize,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let mut picked = Vec::with_capacity(count);
    if count > 0 {
        if locations.is_null() {
            return false;
        }
        for location in std::slice::from_raw_parts(locations, count) {
            let Some(location) = host::location_from_abi(location) else {
                return false;
            };
            picked.push(location);
        }
    }
    engine.host_picked(request, picked)
}

#[no_mangle]
pub unsafe extern "C" fn himark_host_picked_folder(
    engine: *mut HimarkEngine,
    request: host::HimarkRequest,
    location: *const HimarkLocation,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let location = match location.is_null() {
        true => None,
        false => match host::location_from_abi(&*location) {
            Some(location) => Some(location),
            None => return false,
        },
    };
    engine.host_picked_folder(request, location)
}

#[no_mangle]
pub unsafe extern "C" fn himark_host_fetched(
    engine: *mut HimarkEngine,
    request: host::HimarkRequest,
    text: *const c_char,
    text_len: usize,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let text = match text.is_null() {
        true => None,
        false => match str_from(text, text_len) {
            Some(text) => Some(text.to_owned()),
            None => return false,
        },
    };
    engine.host_fetched(request, text)
}

#[no_mangle]
pub unsafe extern "C" fn himark_host_stored(
    engine: *mut HimarkEngine,
    request: host::HimarkRequest,
    stored: bool,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    engine.host_stored(request, stored)
}

#[no_mangle]
pub unsafe extern "C" fn himark_host_listed(
    engine: *mut HimarkEngine,
    request: host::HimarkRequest,
    entries: *const HimarkLocation,
    count: usize,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let entries = match entries.is_null() {
        true => None,
        false => {
            let mut listed = Vec::with_capacity(count);
            for entry in std::slice::from_raw_parts(entries, count) {
                let Some(location) = host::location_from_abi(entry) else {
                    return false;
                };
                listed.push(location);
            }
            Some(listed)
        }
    };
    engine.host_listed(request, entries)
}

/// DEMO documents, registered by name — the demo plugin owns the
/// builders (the crate sits above this one); the door only looks
pub use himark::demo_docs::DemoDocs;

#[no_mangle]
pub unsafe extern "C" fn himark_has_text_focus(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
) -> bool {
    engine.as_mut().map_or(false, |engine| {
        engine.has_text_focus(himark::bridge::ViewBridgeId::from_raw(bridge.raw))
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_has_marked_text(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
) -> bool {
    engine.as_mut().map_or(false, |engine| {
        engine.has_marked_text(himark::bridge::ViewBridgeId::from_raw(bridge.raw))
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_set_marked_text(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    utf8: *const c_char,
    len: usize,
    selected: HimarkRange,
    has_replacement: bool,
    replacement: HimarkRange,
) -> bool {
    let Some(engine) = engine.as_mut() else {
        return false;
    };
    let Some(text) = str_from(utf8, len) else {
        return false;
    };
    let replacement = has_replacement.then_some(replacement);
    engine.set_marked_text(
        himark::bridge::ViewBridgeId::from_raw(bridge.raw),
        text,
        selected,
        replacement,
    )
}

#[no_mangle]
pub unsafe extern "C" fn himark_unmark_text(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
) -> bool {
    engine.as_mut().map_or(false, |engine| {
        engine.unmark_text(himark::bridge::ViewBridgeId::from_raw(bridge.raw))
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_marked_range(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    out: *mut HimarkRange,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.marked_range_raw(himark::bridge::ViewBridgeId::from_raw(bridge.raw), out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_selected_range(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    out: *mut HimarkRange,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.selected_range_raw(himark::bridge::ViewBridgeId::from_raw(bridge.raw), out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_set_selected_range(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    range: HimarkRange,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.set_selected_range(himark::bridge::ViewBridgeId::from_raw(bridge.raw), range)
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_document_length(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    out: *mut u32,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.document_length_raw(himark::bridge::ViewBridgeId::from_raw(bridge.raw), out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_reveal_selection(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.reveal_selection(himark::bridge::ViewBridgeId::from_raw(bridge.raw))
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_selection_rects(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    range: HimarkRange,
    out: *mut HimarkRect,
    cap: usize,
) -> usize {
    engine.as_mut().map_or(0, |engine| {
        engine.selection_rects_raw(
            himark::bridge::ViewBridgeId::from_raw(bridge.raw),
            range,
            out,
            cap,
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_first_rect(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    range: HimarkRange,
    out: *mut HimarkRect,
) -> bool {
    engine.as_mut().is_some_and(|engine| {
        engine.first_rect_raw(
            himark::bridge::ViewBridgeId::from_raw(bridge.raw),
            range,
            out,
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn himark_char_index_at(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    x: f32,
    y: f32,
) -> i64 {
    let Some(engine) = engine.as_mut() else {
        return -1;
    };
    engine
        .char_index_at(himark::bridge::ViewBridgeId::from_raw(bridge.raw), x, y)
        .map_or(-1, |index| index as i64)
}

#[no_mangle]
pub unsafe extern "C" fn himark_substring(
    engine: *mut HimarkEngine,
    bridge: crate::bridges::HimarkBridge,
    range: HimarkRange,
    out: *mut c_char,
    cap: usize,
) -> usize {
    engine.as_mut().map_or(0, |engine| {
        engine.substring_raw(
            himark::bridge::ViewBridgeId::from_raw(bridge.raw),
            range,
            out,
            cap,
        )
    })
}

pub unsafe fn str_from<'a>(utf8: *const c_char, len: usize) -> Option<&'a str> {
    if utf8.is_null() {
        return (len == 0).then_some("");
    }
    let bytes = std::slice::from_raw_parts(utf8 as *const u8, len);
    std::str::from_utf8(bytes).ok()
}

pub unsafe fn copy_optional_utf8(text: Option<String>, out: *mut c_char, cap: usize) -> usize {
    let Some(text) = text else {
        return 0;
    };
    let bytes = text.as_bytes();
    if out.is_null() || bytes.len() > cap {
        return bytes.len();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, out, bytes.len());
    bytes.len()
}

unsafe fn write_optional_out<T: Copy>(value: Option<T>, out: *mut T) -> bool {
    let Some(value) = value else {
        return false;
    };
    if out.is_null() {
        return false;
    }
    *out = value;
    true
}
