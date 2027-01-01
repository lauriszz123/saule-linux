//! `webengine` — web pages in a Saule app, drawn by WPE WebKit.
//!
//! The engine runs in the app's own process, on its thread. Its C half
//! (engine.c, the WebKit side) is in the engine's own system package, with
//! WPE WebKit (scripts/mkwebkit.sh), and is opened when the engine is
//! started: this package loads without it, and `Web.problem` says it is
//! missing. A Saule program:
//!
//! ```text
//! import webengine
//!
//! Web.start(dataDir, cacheDir, downloadsDir, renderNode)  -- once
//! AppLoop.wakeOn(Web.fds, Web.within)                    -- woken by it
//! local page = WebPage(width, height, scale)
//! page.load("https://example.com")
//! -- each frame: Web.pump(), then show page.frame's pixels
//! --   (page.memory() or page.buffers()) and call page.presented()
//! ```
//!
//! Frames come as shared memory (`page.memory()`: the descriptor, size and
//! what changed, for `Graphics.newImageFromMemory` and `Image.reload`) or,
//! where the engine draws on the graphics chip, as GPU buffers
//! (`page.buffers()`, for `Graphics.newImageFromBuffers`, and
//! `page.bufferIndex` for `Image.showBuffer`).
//!
//! What a page says the app must act on is `page.nextEvent()`: lines of
//! tab-separated text, the kind first (engine.c lists them).

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};

use saule_sdk::prelude::*;

mod filters;
mod popups;
mod scriptlets;

saule_sdk::saule_package! {
    name = "webengine",
    version = "0.1.0",
    doc = "Web pages, drawn by WPE WebKit in the app's own process.",
    classes {
        Web = "The engine: started once, and given a turn on each of the app's."
    }
}

#[repr(C)]
struct SwPage {
    _private: [u8; 0],
}

const LOADING: c_int = 1 << 0;
const CAN_GO_BACK: c_int = 1 << 1;
const CAN_GO_FORWARD: c_int = 1 << 2;
const SECURE: c_int = 1 << 3;
const FULLSCREEN: c_int = 1 << 4;
const PLAYING_AUDIO: c_int = 1 << 5;

/// The engine's C half (engine.c), in the engine package with WPE
/// WebKit: opened when the engine is started, so that this package loads
/// whether or not the engine is installed, and an app can say it is not.
const ENGINE: &str = "/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so";

/// A value a call into the engine gives when there is no engine or no
/// page to ask.
trait Nothing {
    fn nothing() -> Self;
}

impl Nothing for () {
    fn nothing() -> Self {}
}

impl Nothing for c_int {
    fn nothing() -> Self {
        0
    }
}

impl Nothing for c_uint {
    fn nothing() -> Self {
        0
    }
}

impl Nothing for f64 {
    fn nothing() -> Self {
        0.0
    }
}

impl<T> Nothing for *mut T {
    fn nothing() -> Self {
        std::ptr::null_mut()
    }
}

/// Whether a first argument is a page that is not there.
trait Absent {
    fn absent(&self) -> bool {
        false
    }
}

impl Absent for *mut SwPage {
    fn absent(&self) -> bool {
        self.is_null()
    }
}

impl Absent for *const c_char {}
impl Absent for *mut c_int {}
impl Absent for *mut c_void {}
impl Absent for c_int {}
impl Absent for f64 {}

macro_rules! engine_api {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($ty),*) -> $ret,)*
        }

        impl Api {
            /// Every function, looked up in the library `handle`.
            unsafe fn from(handle: *mut c_void) -> Result<Api, String> {
                Ok(Api {
                    $($name: {
                        let symbol = unsafe { libc::dlsym(handle, concat!(stringify!($name), "\0").as_ptr().cast()) };
                        if symbol.is_null() {
                            return Err(format!("the engine has no {}", stringify!($name)));
                        }
                        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($ty),*) -> $ret>(symbol) }
                    },)*
                })
            }
        }

        $(
            /// The engine's function of the name; nothing where there
            /// is no engine, or no page (a first argument that is null).
            #[allow(unused_variables)]
            unsafe fn $name($($arg: $ty),*) -> $ret {
                engine_api!(@guard $($arg),*);
                match api() {
                    Some(api) => unsafe { (api.$name)($($arg),*) },
                    None => Nothing::nothing(),
                }
            }
        )*
    };
    (@guard $first:ident $(, $rest:ident)*) => {
        if Absent::absent(&$first) {
            return Nothing::nothing();
        }
    };
    (@guard) => {};
}

engine_api! {
    sw_start(data: *const c_char, cache: *const c_char, downloads: *const c_char, render_node: *const c_char) -> c_int;
    sw_gpu() -> c_int;
    sw_pump() -> ();
    sw_wait(fds: *mut c_int, cap: c_int, timeout_ms: *mut c_int) -> c_int;
    sw_page_new(width: c_int, height: c_int, scale: f64) -> *mut SwPage;
    sw_page_free(page: *mut SwPage) -> ();
    sw_page_resize(page: *mut SwPage, width: c_int, height: c_int, scale: f64) -> ();
    sw_page_show(page: *mut SwPage, visible: c_int) -> ();
    sw_page_load(page: *mut SwPage, uri: *const c_char) -> ();
    sw_page_back(page: *mut SwPage) -> ();
    sw_page_forward(page: *mut SwPage) -> ();
    sw_page_reload(page: *mut SwPage) -> ();
    sw_page_stop(page: *mut SwPage) -> ();
    sw_page_leave_fullscreen(page: *mut SwPage) -> ();
    sw_page_version(page: *mut SwPage) -> c_uint;
    sw_page_uri(page: *mut SwPage) -> *mut c_char;
    sw_page_title(page: *mut SwPage) -> *mut c_char;
    sw_page_progress(page: *mut SwPage) -> f64;
    sw_page_flags(page: *mut SwPage) -> c_int;
    sw_page_frame(page: *mut SwPage) -> c_uint;
    sw_page_memory(page: *mut SwPage, fd: *mut c_int, w: *mut c_int, h: *mut c_int, stride: *mut c_int, damage: *mut c_int) -> c_int;
    sw_page_buffers(page: *mut SwPage, out: *mut i64, cap: c_int, w: *mut c_int, h: *mut c_int, set: *mut c_uint) -> c_int;
    sw_page_buffer_index(page: *mut SwPage) -> c_int;
    sw_page_presented(page: *mut SwPage) -> ();
    sw_page_pointer(page: *mut SwPage, kind: c_int, x: f64, y: f64, button: c_int, modifiers: c_int) -> ();
    sw_page_scroll(page: *mut SwPage, dx: f64, dy: f64, x: f64, y: f64, precise: c_int) -> ();
    sw_page_touch(page: *mut SwPage, kind: c_int, id: c_int, x: f64, y: f64) -> ();
    sw_page_key(page: *mut SwPage, keyval: c_uint, down: c_int, modifiers: c_int) -> ();
    sw_page_text(page: *mut SwPage, text: *const c_char) -> ();
    sw_page_focus(page: *mut SwPage, on: c_int) -> ();
    sw_page_next_event(page: *mut SwPage) -> *mut c_char;
    sw_page_answer_dialog(page: *mut SwPage, ok: c_int, text: *const c_char) -> ();
    sw_page_choose_option(page: *mut SwPage, index: c_int) -> ();
    sw_page_choose_files(page: *mut SwPage, paths: *const c_char) -> ();
    sw_page_drop_files(page: *mut SwPage, x: f64, y: f64, paths: *const c_char) -> ();
    sw_page_find(page: *mut SwPage, text: *const c_char, backwards: c_int) -> ();
    sw_page_run(page: *mut SwPage, script: *const c_char) -> ();
    sw_page_ask(page: *mut SwPage, tag: *const c_char, script: *const c_char) -> ();
    sw_page_zoom(page: *mut SwPage, level: f64) -> ();
    sw_page_zoom_level(page: *mut SwPage) -> f64;
    sw_download_pause(id: c_int) -> ();
    sw_download_resume(id: c_int) -> ();
    sw_download_cancel(id: c_int) -> ();
    sw_free(pointer: *mut c_void) -> ();
}

static API: std::sync::OnceLock<Result<Api, String>> = std::sync::OnceLock::new();

/// The engine, opened the first time it is asked for: the library named
/// by `SAULE_WEB_ENGINE`, or the installed one.
fn load() -> &'static Result<Api, String> {
    API.get_or_init(|| {
        let path = std::env::var("SAULE_WEB_ENGINE").unwrap_or_else(|_| ENGINE.to_string());
        let name = c_text(&path);
        // SAFETY: a library path, NUL-terminated.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            // SAFETY: dlerror's text is the loader's, valid until the next call.
            let why = unsafe { libc::dlerror() };
            let why = if why.is_null() { String::new() } else { unsafe { CStr::from_ptr(why) }.to_string_lossy().into_owned() };
            return Err(format!("the engine is not installed ({why})"));
        }
        // SAFETY: the library stays open for the life of the process.
        unsafe { Api::from(handle) }
    })
}

fn api() -> Option<&'static Api> {
    load().as_ref().ok()
}

/// Text for C: what it cannot carry (a NUL) cut off there.
fn c_text(text: &str) -> CString {
    let end = text.find('\0').unwrap_or(text.len());
    CString::new(&text[..end]).unwrap_or_default()
}

/// A string the engine made, taken and freed.
fn taken(pointer: *mut c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the engine's strings are NUL-terminated and ours to free.
    let text = unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned();
    unsafe { sw_free(pointer.cast()) };
    Some(text)
}

thread_local! {
    static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PROBLEM: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

fn started() -> bool {
    STARTED.with(|s| s.get())
}

/// The engine's descriptors and how long it may be waited on, in
/// milliseconds (-1: no limit).
fn waiting() -> (Vec<i64>, i64) {
    if !started() {
        return (Vec::new(), -1);
    }
    let mut fds = [0 as c_int; 64];
    let mut timeout: c_int = -1;
    // SAFETY: the buffer holds `cap` descriptors.
    let n = unsafe { sw_wait(fds.as_mut_ptr(), fds.len() as c_int, &mut timeout) };
    (fds[..n.max(0) as usize].iter().map(|&fd| fd as i64).collect(), timeout as i64)
}

// ─── the engine ────────────────────────────────────────────────────────────

/// Start the engine: where it keeps a person's data (cookies, storage),
/// its cache, where downloads go, and the graphics chip's render node
/// to draw on ("" to draw on the processor). True once it runs.
#[saule_export(class = "Web")]
fn start(data: String, cache: String, downloads: String, render_node: String) -> bool {
    if started() {
        return true;
    }
    if let Err(why) = load() {
        PROBLEM.with(|p| *p.borrow_mut() = why.clone());
        return false;
    }
    let (data, cache, downloads, node) = (c_text(&data), c_text(&cache), c_text(&downloads), c_text(&render_node));
    // SAFETY: the strings live through the call.
    let ok = unsafe { sw_start(data.as_ptr(), cache.as_ptr(), downloads.as_ptr(), node.as_ptr()) } != 0;
    STARTED.with(|s| s.set(ok));
    if !ok {
        PROBLEM.with(|p| *p.borrow_mut() = "the engine could not start".to_string());
    }
    ok
}

/// What starting the engine takes long, begun on a thread of the engine's
/// own, with its cache and render node as `start` is given them: GStreamer
/// looking at every plugin again after an update (6 s on a tablet's Atom).
/// Asked again until true; then `start` goes on at once. True too where
/// there is nothing to begin: no engine (`start` says why), or one from
/// before this.
#[saule_export(class = "Web")]
fn prepare(cache: String, render_node: String) -> bool {
    if started() || load().is_err() {
        return true;
    }
    let Some(at) = optional(c"sw_prepare") else {
        return true;
    };
    let (cache, node) = (c_text(&cache), c_text(&render_node));
    // SAFETY: the engine's `int sw_prepare(const char *, const char *)`;
    // the strings live through the call.
    let prepare = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char, *const c_char) -> c_int>(at) };
    unsafe { prepare(cache.as_ptr(), node.as_ptr()) != 0 }
}

/// A function of the engine's that one from before it does not have:
/// found the first time it is asked for, or none.
fn optional(name: &'static std::ffi::CStr) -> Option<*mut c_void> {
    static FOUND: std::sync::Mutex<Vec<(&'static std::ffi::CStr, usize)>> = std::sync::Mutex::new(Vec::new());
    let mut found = FOUND.lock().ok()?;
    if let Some((_, at)) = found.iter().find(|(n, _)| *n == name) {
        return if *at == 0 { None } else { Some(*at as *mut c_void) };
    }
    let path = std::env::var("SAULE_WEB_ENGINE").unwrap_or_else(|_| ENGINE.to_string());
    let library = c_text(&path);
    // SAFETY: the engine is already open (`load`); this only finds it
    // again, and the symbol if it has it.
    let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL | libc::RTLD_NOLOAD) };
    let at = if handle.is_null() { std::ptr::null_mut() } else { unsafe { libc::dlsym(handle, name.as_ptr()) } };
    found.push((name, at as usize));
    if at.is_null() { None } else { Some(at) }
}

/// Pages told the system's look is dark, or light (CSS's
/// `prefers-color-scheme`). An engine from before this has no such
/// function, and its pages stay light.
#[saule_export(class = "Web")]
fn set_dark(dark: bool) {
    if !started() {
        return;
    }
    if let Some(at) = optional(c"sw_set_dark") {
        // SAFETY: the engine's `void sw_set_dark(int)`, with it running.
        let set = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int)>(at) };
        unsafe { set(dark as c_int) };
    }
}

// ─── extensions ────────────────────────────────────────────────────────────
//
// Safari's kind (extensions.c): content blockers, and scripts and style
// sheets run on the pages they name, on every page. An engine from before
// them has none of these functions, and they do nothing.

/// The engine's `void NAME(const char *, …)` of up to four strings and
/// an int, where it has it.
fn call_texts(name: &'static std::ffi::CStr, texts: &[&str], last: Option<c_int>) {
    if !started() {
        return;
    }
    let Some(at) = optional(name) else {
        return;
    };
    let texts: Vec<CString> = texts.iter().map(|t| c_text(t)).collect();
    let p = |i: usize| texts.get(i).map_or(std::ptr::null(), |t| t.as_ptr());
    // SAFETY: each is the engine's function of that many strings (and
    // an int where `last` is given), as extensions.h declares them; the
    // strings live through the call.
    unsafe {
        match (texts.len(), last) {
            (0, None) => std::mem::transmute::<*mut c_void, unsafe extern "C" fn()>(at)(),
            (1, None) => std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char)>(at)(p(0)),
            (2, None) => std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char, *const c_char)>(at)(p(0), p(1)),
            (3, None) => std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char, *const c_char, *const c_char)>(at)(
                p(0),
                p(1),
                p(2),
            ),
            (3, Some(n)) => std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, c_int)>(
                at,
            )(p(0), p(1), p(2), n),
            _ => {}
        }
    }
}

/// A content blocker made from the filter list at `path` (EasyList's
/// form, or WebKit's own JSON), compiled and kept as `id`, and on every
/// page once compiled (`blockerState`). How many rules it has; 0 where the
/// list could not be read, or had none WebKit can take.
#[saule_export(class = "Web")]
fn add_blocker(id: String, path: String) -> i64 {
    if !started() {
        return 0;
    }
    let Ok(list) = std::fs::read_to_string(&path) else {
        return 0;
    };
    let (json, count) = filters::convert(&list);
    if count > 0 {
        call_texts(c"sw_rules_save", &[&id, &json], None);
    }
    // Its scriptlets, for Web's process extension (scriptlets.rs).
    let (table, scriptlets) = scriptlets::table(&list);
    call_texts(c"sw_scriptlets_save", &[&id, &table], None);
    (count + scriptlets) as i64
}

/// The blocker `id`, compiled before, on every page again (at a start).
/// `blockerState` says "missing" where it is not kept, to be added anew.
#[saule_export(class = "Web")]
fn load_blocker(id: String) {
    call_texts(c"sw_rules_load", &[&id], None);
}

/// The blocker `id` off, kept to be loaded again.
#[saule_export(class = "Web")]
fn blocker_off(id: String) {
    call_texts(c"sw_rules_off", &[&id], None);
}

/// The blocker `id` off, and no longer kept.
#[saule_export(class = "Web")]
fn remove_blocker(id: String) {
    call_texts(c"sw_rules_remove", &[&id], None);
}

/// The pop-up rules (`$popup`) of each blocker on, by its id: the list
/// they are read from, and once a page first opens a window, the rules
/// (`blocksPopup`). Read then rather than as Web starts: a list is some
/// 140,000 lines, a moment's work on a slow computer.
static POPUPS: std::sync::Mutex<Vec<(String, String, Option<Vec<popups::Rule>>)>> = std::sync::Mutex::new(Vec::new());

/// The blocker `id`'s pop-up rules to be read from its filter list at
/// `path`, in place of those it had.
#[saule_export(class = "Web")]
fn popup_rules(id: String, path: String) {
    let mut all = POPUPS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(kept, _, _)| *kept != id);
    all.push((id, path, None));
}

/// The blocker `id`'s pop-up rules no longer checked: it is off.
#[saule_export(class = "Web")]
fn popup_rules_off(id: String) {
    POPUPS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(kept, _, _)| *kept != id);
}

/// Whether the window `address` a page at `opener` opens is one a
/// blocker on blocks.
#[saule_export(class = "Web")]
fn blocks_popup(address: String, opener: String) -> bool {
    let mut all = POPUPS.lock().unwrap_or_else(|e| e.into_inner());
    for (_, path, rules) in all.iter_mut() {
        if rules.is_none() {
            *rules = Some(std::fs::read_to_string(&*path).map(|list| popups::rules(&list)).unwrap_or_default());
        }
    }
    popups::blocks(all.iter().flat_map(|(_, _, rules)| rules.iter().flatten()), &address, &opener)
}

/// Whether two addresses are on one site, as a pop-up to another site is
/// told: "www.example.com" and "accounts.example.com" are.
#[saule_export(class = "Web")]
fn same_site(one: String, other: String) -> bool {
    let host = |a: &str| {
        let rest = a.split_once("://").map_or(a, |(_, r)| r);
        let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
        rest.rsplit_once('@').map_or(rest, |(_, r)| r).split(':').next().unwrap_or("").to_ascii_lowercase()
    };
    let (a, b) = (host(&one), host(&other));
    !a.is_empty() && popups::site(&a) == popups::site(&b)
}

/// What the blocker `id` is doing: "compiling", "on", "missing", "failed
/// WHY", or "" (nothing asked of it, or an engine from before them).
#[saule_export(class = "Web")]
fn blocker_state(id: String) -> String {
    if !started() {
        return String::new();
    }
    let Some(at) = optional(c"sw_rules_state") else {
        return String::new();
    };
    let id = c_text(&id);
    // SAFETY: the engine's `char *sw_rules_state(const char *)`, whose
    // string is ours to free.
    let state = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char) -> *mut c_char>(at)(id.as_ptr()) };
    taken(state).unwrap_or_default()
}

/// Every script and style sheet added (`addUserScript`, `addUserStyle`)
/// taken off the pages, to be added again as they are now.
#[saule_export(class = "Web")]
fn reset_user_content() {
    call_texts(c"sw_user_content_reset", &[], None);
}

/// A user script, run on the pages `pages` names (patterns a line, as
/// WebKit takes them: "https://*.example.com/*"; "" for every page) but
/// not those of `except`: as the page starts, or once it is loaded
/// (`atEnd`, a userscript's `@run-at document-end`).
#[saule_export(class = "Web")]
fn add_user_script(source: String, pages: String, except: String, at_end: bool) {
    call_texts(c"sw_user_script", &[&source, &pages, &except], Some(at_end as c_int));
}

/// A user style sheet, on the pages `pages` names ("" for every page)
/// but not those of `except`.
#[saule_export(class = "Web")]
fn add_user_style(css: String, pages: String, except: String) {
    call_texts(c"sw_user_style", &[&css, &pages, &except], None);
}

/// What a page copied since this was last asked, to put on the system's
/// clipboard; "" for nothing new (or an engine from before this).
#[saule_export(class = "Web")]
fn clipboard_take() -> String {
    if !started() {
        return String::new();
    }
    let Some(at) = optional(c"sw_clipboard_take") else {
        return String::new();
    };
    // SAFETY: the engine's `char *sw_clipboard_take(void)`, with it running;
    // the string is ours, freed by `taken`.
    let take = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_char>(at) };
    taken(unsafe { take() }).unwrap_or_default()
}

/// The system clipboard's text, for a page to paste: given before a
/// paste is asked for.
#[saule_export(class = "Web")]
fn clipboard_give(text: String) {
    if !started() {
        return;
    }
    if let Some(at) = optional(c"sw_clipboard_give") {
        let text = c_text(&text);
        // SAFETY: the engine's `void sw_clipboard_give(const char *)`, with
        // it running; the string lives through the call.
        let give = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*const c_char)>(at) };
        unsafe { give(text.as_ptr()) };
    }
}

/// The app's window could not show the GPU buffers pages were drawn in:
/// pages are drawn in linear buffers from now on, which any chip shares,
/// and make new ones. False where they were already, or the engine is
/// from before this and has no such function.
#[saule_export(class = "Web")]
fn linear_buffers() -> bool {
    if !started() {
        return false;
    }
    match optional(c"sw_buffers_linear") {
        Some(at) => {
            // SAFETY: the engine's `int sw_buffers_linear(void)`, with it running.
            let linear = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> c_int>(at) };
            unsafe { linear() != 0 }
        }
        None => false,
    }
}

/// Why `start` failed: the engine is not installed, or did not start;
/// "" when it did not fail.
#[saule_export(class = "Web")]
fn problem() -> String {
    PROBLEM.with(|p| p.borrow().clone())
}

/// Whether the engine draws on the graphics chip.
#[saule_export(class = "Web")]
fn gpu() -> bool {
    started() && unsafe { sw_gpu() } != 0
}

/// Do what the engine has to do now: answers from its pages' processes,
/// timers that came due.
#[saule_export(class = "Web")]
fn pump() {
    if started() {
        unsafe { sw_pump() };
    }
}

/// The file descriptors whose news is the engine's work, for the app's
/// loop to wait on with its own (`AppLoop.watch`).
#[saule_export(class = "Web")]
fn fds() -> Vec<i64> {
    waiting().0
}

/// How long the app may wait before the engine has work it timed, in
/// seconds; negative for no limit.
#[saule_export(class = "Web")]
fn within() -> f64 {
    let (_, ms) = waiting();
    if ms < 0 { -1.0 } else { ms as f64 / 1000.0 }
}

/// Pause download `id` (the number its events carry): what came so far
/// is kept, and `resumeDownload` goes on from there.
#[saule_export(class = "Web")]
fn pause_download(id: i64) {
    if started() {
        unsafe { sw_download_pause(id as c_int) };
    }
}

/// Go on with a download paused.
#[saule_export(class = "Web")]
fn resume_download(id: i64) {
    if started() {
        unsafe { sw_download_resume(id as c_int) };
    }
}

/// Cancel a download, going or paused: what came of it is deleted.
#[saule_export(class = "Web")]
fn cancel_download(id: i64) {
    if started() {
        unsafe { sw_download_cancel(id as c_int) };
    }
}

// ─── a page ────────────────────────────────────────────────────────────────

/// A web page: `WebPage(width, height, scale)`, its size in points and
/// how many pixels a point is.
#[saule_class]
pub struct WebPage {
    page: *mut SwPage,
}

impl Drop for WebPage {
    fn drop(&mut self) {
        if !self.page.is_null() {
            // SAFETY: the page is this object's alone.
            unsafe { sw_page_free(self.page) };
        }
    }
}

fn pointer_kind(kind: &str) -> c_int {
    match kind {
        "down" => 0,
        "up" => 1,
        "cancel" => 3,
        _ => 2,
    }
}

fn modifiers(ctrl: bool, shift: bool, alt: bool, meta: bool) -> c_int {
    (ctrl as c_int) | (shift as c_int) << 1 | (alt as c_int) << 2 | (meta as c_int) << 3
}

/// The X keysym WebKit knows a key by, from Shine's name for it.
fn keyval(name: &str) -> Option<c_uint> {
    let named = match name {
        "backspace" => 0xff08,
        "tab" => 0xff09,
        "return" | "kpenter" => 0xff0d,
        "escape" => 0xff1b,
        "delete" => 0xffff,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "insert" => 0xff63,
        "space" => 0x20,
        "lshift" => 0xffe1,
        "rshift" => 0xffe2,
        "lctrl" => 0xffe3,
        "rctrl" => 0xffe4,
        "lalt" => 0xffe9,
        "ralt" => 0xffea,
        "lgui" => 0xffeb,
        "rgui" => 0xffec,
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                return (1..=12).contains(&n).then(|| 0xffbe + n - 1);
            }
            let mut chars = name.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            let code = c as u32;
            // Latin-1 keysyms are the characters; the rest are 0x01000000 + it.
            return Some(if (0x20..0x7f).contains(&code) || (0xa0..0x100).contains(&code) { code } else { 0x0100_0000 | code });
        }
    };
    Some(named)
}

#[saule_methods]
impl WebPage {
    /// A blank page `width` × `height` points, `scale` pixels a point.
    pub fn new(width: i64, height: i64, scale: f64) -> Result<Self, String> {
        if !started() {
            return Err("WebPage: the engine is not running (Web.start)".into());
        }
        // SAFETY: the engine is started; a null page is its refusal.
        let page = unsafe { sw_page_new(width.max(1) as c_int, height.max(1) as c_int, scale) };
        if page.is_null() {
            return Err("WebPage: the engine made no page".into());
        }
        Ok(WebPage { page })
    }

    /// Load `uri`.
    pub fn load(&self, uri: &str) {
        let uri = c_text(uri);
        unsafe { sw_page_load(self.page, uri.as_ptr()) };
    }

    pub fn back(&self) {
        unsafe { sw_page_back(self.page) };
    }

    pub fn forward(&self) {
        unsafe { sw_page_forward(self.page) };
    }

    pub fn reload(&self) {
        unsafe { sw_page_reload(self.page) };
    }

    pub fn stop(&self) {
        unsafe { sw_page_stop(self.page) };
    }

    /// Out of full screen, as the system's own way out takes a page.
    pub fn leave_fullscreen(&self) {
        unsafe { sw_page_leave_fullscreen(self.page) };
    }

    /// A new size, in points, and how many pixels a point is.
    pub fn resize(&self, width: i64, height: i64, scale: f64) {
        unsafe { sw_page_resize(self.page, width.max(1) as c_int, height.max(1) as c_int, scale) };
    }

    /// Whether the page is on the screen: one that is not (a tab behind
    /// another) stops drawing and slows its timers.
    pub fn show(&self, visible: bool) {
        unsafe { sw_page_show(self.page, visible as c_int) };
    }

    /// A number that changes whenever the address, title, progress or
    /// any of the flags below does.
    #[saule(getter)]
    pub fn version(&self) -> i64 {
        unsafe { sw_page_version(self.page) as i64 }
    }

    #[saule(getter)]
    pub fn uri(&self) -> String {
        taken(unsafe { sw_page_uri(self.page) }).unwrap_or_default()
    }

    #[saule(getter)]
    pub fn title(&self) -> String {
        taken(unsafe { sw_page_title(self.page) }).unwrap_or_default()
    }

    /// How much of the page has loaded, 0 to 1.
    #[saule(getter)]
    pub fn progress(&self) -> f64 {
        unsafe { sw_page_progress(self.page) }
    }

    #[saule(getter)]
    pub fn loading(&self) -> bool {
        unsafe { sw_page_flags(self.page) & LOADING != 0 }
    }

    #[saule(getter)]
    pub fn can_go_back(&self) -> bool {
        unsafe { sw_page_flags(self.page) & CAN_GO_BACK != 0 }
    }

    #[saule(getter)]
    pub fn can_go_forward(&self) -> bool {
        unsafe { sw_page_flags(self.page) & CAN_GO_FORWARD != 0 }
    }

    /// Loaded over HTTPS with a certificate that checked out.
    #[saule(getter)]
    pub fn secure(&self) -> bool {
        unsafe { sw_page_flags(self.page) & SECURE != 0 }
    }

    /// The page asked to cover the screen (a video's full-screen button).
    #[saule(getter)]
    pub fn fullscreen(&self) -> bool {
        unsafe { sw_page_flags(self.page) & FULLSCREEN != 0 }
    }

    #[saule(getter)]
    pub fn playing_audio(&self) -> bool {
        unsafe { sw_page_flags(self.page) & PLAYING_AUDIO != 0 }
    }

    /// The number of the newest frame: one more for each the page drew.
    #[saule(getter)]
    pub fn frame(&self) -> i64 {
        unsafe { sw_page_frame(self.page) as i64 }
    }

    /// The frames' shared memory: `{version, fd, width, height, stride,
    /// x0, y0, x1, y1}`, the last four what changed since this was last
    /// asked (empty where nothing did); `{}` before the first frame or
    /// when frames come as GPU buffers. A new `version` is new memory.
    pub fn memory(&self) -> Vec<i64> {
        let (mut fd, mut w, mut h, mut stride) = (0, 0, 0, 0);
        let mut damage = [0 as c_int; 4];
        let version = unsafe { sw_page_memory(self.page, &mut fd, &mut w, &mut h, &mut stride, damage.as_mut_ptr()) };
        if version == 0 {
            return Vec::new();
        }
        let mut out = vec![version as i64, fd as i64, w as i64, h as i64, stride as i64];
        out.extend(damage.iter().map(|&d| d as i64));
        out
    }

    /// The GPU buffers frames are drawn in: first `{set, width, height}`
    /// (a new `set` is new buffers), then each `{fd, fourcc, stride,
    /// offset, modifier}`. Only `{set, 0, 0}` when there are none.
    pub fn buffers(&self) -> Vec<Vec<i64>> {
        let mut raw = [0i64; 5 * 8];
        let (mut w, mut h, mut set) = (0, 0, 0);
        let n = unsafe { sw_page_buffers(self.page, raw.as_mut_ptr(), 8, &mut w, &mut h, &mut set) };
        let mut out = vec![vec![set as i64, w as i64, h as i64]];
        for i in 0..n.max(0) as usize {
            out.push(raw[i * 5..i * 5 + 5].to_vec());
        }
        out
    }

    /// Which of the buffers holds the frame to show, from 1; 0 for none.
    #[saule(getter)]
    pub fn buffer_index(&self) -> i64 {
        unsafe { sw_page_buffer_index(self.page) as i64 + 1 }
    }

    /// The newest frame is on the screen: the page may draw the next.
    pub fn presented(&self) {
        unsafe { sw_page_presented(self.page) };
    }

    /// A mouse's `kind` ("down", "up", "move") at `x, y` in points,
    /// `button` 1 (primary), 2 (secondary) or 3 (middle).
    pub fn pointer(&self, kind: &str, x: f64, y: f64, button: i64) {
        unsafe { sw_page_pointer(self.page, pointer_kind(kind), x, y, button as c_int, 0) };
    }

    /// A finger's `kind` ("down", "move", "up", "cancel"), `id` telling
    /// fingers apart.
    pub fn touch(&self, kind: &str, id: i64, x: f64, y: f64) {
        unsafe { sw_page_touch(self.page, pointer_kind(kind), id as c_int, x, y) };
    }

    /// A wheel or a touchpad (`precise`, in points) scrolled at `x, y`.
    pub fn scroll(&self, dx: f64, dy: f64, x: f64, y: f64, precise: bool) {
        unsafe { sw_page_scroll(self.page, dx, dy, x, y, precise as c_int) };
    }

    /// A key, by Shine's name for it, pressed (`down`) or let go, with the
    /// modifiers held. False for a key the engine has no name for.
    pub fn key(&self, name: &str, down: bool, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
        let Some(value) = keyval(name) else {
            return false;
        };
        unsafe { sw_page_key(self.page, value, down as c_int, modifiers(ctrl, shift, alt, meta)) };
        true
    }

    /// Text typed, as the keys that type it.
    pub fn text(&self, text: &str) {
        let text = c_text(text);
        unsafe { sw_page_text(self.page, text.as_ptr()) };
    }

    /// Whether the page has the keyboard.
    pub fn focus(&self, on: bool) {
        unsafe { sw_page_focus(self.page, on as c_int) };
    }

    /// The next thing the page said, or nil.
    pub fn next_event(&self) -> Option<String> {
        taken(unsafe { sw_page_next_event(self.page) })
    }

    /// Answer the page's open dialog: OK or not, and a prompt's text.
    pub fn answer(&self, ok: bool, text: &str) {
        let text = c_text(text);
        unsafe { sw_page_answer_dialog(self.page, ok as c_int, text.as_ptr()) };
    }

    /// Choose item `index` (from 1) of the open list; 0 closes it with
    /// nothing chosen.
    pub fn choose(&self, index: i64) {
        unsafe { sw_page_choose_option(self.page, index as c_int - 1) };
    }

    /// The files chosen for the file field the page asked about (the
    /// event "files"), a path a line; "" cancels.
    pub fn choose_files(&self, paths: &str) {
        let paths = c_text(paths);
        unsafe { sw_page_choose_files(self.page, paths.as_ptr()) };
    }

    /// Files dropped on the page at (`x`, `y`) in its points, a path a
    /// line: what is there has them dropped on it, a file field chosen.
    pub fn drop_files(&self, x: f64, y: f64, paths: &str) {
        let paths = c_text(paths);
        unsafe { sw_page_drop_files(self.page, x, y, paths.as_ptr()) };
    }

    /// A finger is held on the page at (`x`, `y`): what is there (a
    /// picture, a link, chosen text) is made a file, told as the event
    /// "dragged PATH NAME".
    pub fn lift(&self, x: f64, y: f64) {
        if self.page.is_null() {
            return;
        }
        if let Some(at) = optional(c"sw_page_lift") {
            // SAFETY: the engine's `void sw_page_lift(SwPage *, double, double)`,
            // with a page of its own.
            let lift = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut SwPage, f64, f64)>(at) };
            unsafe { lift(self.page, x, y) };
        }
    }

    /// Find `text` in the page, the next match (or the one before); ""
    /// ends finding.
    pub fn find(&self, text: &str, backwards: bool) {
        let text = c_text(text);
        unsafe { sw_page_find(self.page, text.as_ptr(), backwards as c_int) };
    }

    /// Run `script` in the page; what it gives back is not wanted.
    pub fn run(&self, script: &str) {
        let script = c_text(script);
        unsafe { sw_page_run(self.page, script.as_ptr()) };
    }

    /// Run `script` in the page, and say what it gives back, as text, in
    /// the event `answer` with `tag` ("" where it gives no text).
    pub fn ask(&self, tag: &str, script: &str) {
        let tag = c_text(tag);
        let script = c_text(script);
        unsafe { sw_page_ask(self.page, tag.as_ptr(), script.as_ptr()) };
    }

    #[saule(getter)]
    pub fn zoom(&self) -> f64 {
        unsafe { sw_page_zoom_level(self.page) }
    }

    pub fn set_zoom(&self, level: f64) {
        unsafe { sw_page_zoom(self.page, level.clamp(0.3, 5.0)) };
    }

    /// A pinch: the page scaled by `by` about `x`, `y` (the view's
    /// pixels) as a picture is, not laid out again. False where the
    /// engine cannot (one from before this): `set_zoom` instead.
    pub fn magnify(&self, by: f64, x: f64, y: f64) -> bool {
        if self.page.is_null() {
            return false;
        }
        match optional(c"sw_page_magnify") {
            Some(at) => {
                // SAFETY: the engine's `sw_page_magnify`, on a live page.
                let magnify = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut SwPage, f64, f64, f64)>(at) };
                unsafe { magnify(self.page, by, x, y) };
                true
            }
            None => false,
        }
    }

    /// How far the page is pinched in: 1 at its own size.
    #[saule(getter)]
    pub fn magnification(&self) -> f64 {
        if self.page.is_null() {
            return 1.0;
        }
        match optional(c"sw_page_magnification") {
            Some(at) => {
                // SAFETY: the engine's `sw_page_magnification`, on a live page.
                let read = unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut SwPage) -> f64>(at) };
                unsafe { read(self.page) }
            }
            None => 1.0,
        }
    }
}
