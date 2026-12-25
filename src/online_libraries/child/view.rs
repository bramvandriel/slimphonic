//! The child's GTK side: the window (a plug in the wrapper, or a plain window), a stack with
//! one tab per recipe made when it is first shown, the stdin commands, and the signals (page
//! loads, the sign-in watcher's messages, crashed web processes, downloads). What follows from
//! each is `online_libraries/tabs.rs`'s to decide; `perform` does it. Everything here runs on
//! GTK's main thread; the stdin reader thread only hands commands over through `g_idle_add`.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_ulong, CString};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Instant;

use super::ffi::{
    borrowed_str, GCallback, GError, GPointer, Web, GTK_WINDOW_TOPLEVEL, G_SOURCE_REMOVE,
    HTTP_NO_CONTENT, WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE, WEBKIT_LOAD_FINISHED,
    WEBKIT_LOAD_STARTED, WEBKIT_POLICY_DECISION_TYPE_RESPONSE,
    WEBKIT_USER_CONTENT_INJECT_TOP_FRAME, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
    WEBKIT_USER_STYLE_LEVEL_USER,
};
use super::{emit, guarded, ChildArgs, Session};
use crate::online_libraries::downloads::Downloads;
use crate::online_libraries::protocol::{
    cut, parse_command, read_line_bounded, Command, Event, Line,
};
use crate::online_libraries::recipe;
use crate::online_libraries::sign_in::{self, Report};
use crate::online_libraries::tabs::{Action, PageFacts, Tabs, TimerKind};

/// The standalone window's first size, the online window's default (plan section 9).
const DEFAULT_SIZE: (c_int, c_int) = (1600, 1250);

/// One recipe's tab: its view (null until first shown) and its content manager.
struct Tab {
    view: GPointer,
    content: GPointer,
}

struct State {
    web: &'static Web,
    /// What each tab is doing, and what happens next.
    logic: Tabs,
    context: GPointer,
    /// The plug or the window; null until `Embed` arrives in embed mode.
    container: GPointer,
    stack: GPointer,
    tabs: Vec<Tab>,
    /// The running downloads: WebKit's object and our id.
    running: Vec<(GPointer, u64)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Reads `STATE`. GTK calls are made outside the borrow (a call may emit a signal whose
/// handler reads `STATE` again), so `f` only copies out what it needs.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Tells the logic what happened, then performs what follows from it.
fn act(input: impl FnOnce(&mut Tabs) -> Vec<Action>) {
    perform(with_state(|s| input(&mut s.logic)).unwrap_or_default());
}

/// Performs `actions` in order, every GTK call outside the borrow of `STATE`.
fn perform(actions: Vec<Action>) {
    let Some((web, stack)) = with_state(|s| (s.web, s.stack)) else {
        return;
    };
    for action in actions {
        match action {
            // LINUX-CHECK: switch between two loaded service tabs twice: each shows its own page at once, where you left it, without a reload.
            Action::Make { tab, url } => {
                let view = make_tab(tab);
                let name = tab_name(tab);
                // SAFETY: the stack owns the view from here on.
                unsafe {
                    (web.gtk_stack_add_named)(stack, view, name.as_ptr());
                    (web.gtk_widget_show)(view);
                    (web.webkit_web_view_load_uri)(view, c(&url).as_ptr());
                }
            }
            Action::Raise(tab) => {
                let name = tab_name(tab);
                // SAFETY: the child was added under this name by its `Make`.
                unsafe { (web.gtk_stack_set_visible_child_name)(stack, name.as_ptr()) };
            }
            Action::Load { tab, url } => {
                let view = with_state(|s| s.tabs[tab].view).expect("state is set");
                // SAFETY: a live web view.
                unsafe { (web.webkit_web_view_load_uri)(view, c(&url).as_ptr()) }
            }
            Action::Compact { tab, on } => apply_compact(tab, on),
            Action::Timer { kind, gen, ms } => {
                let handler = match kind {
                    TimerKind::Used => on_used_timer,
                    TimerKind::PreloadCap => on_preload_cap,
                };
                // SAFETY: a plain timer on the main loop; the logic ignores a stale `gen`.
                unsafe { (web.g_timeout_add)(ms, handler, gen as GPointer) };
            }
            Action::Report(tab) => {
                let event =
                    page_facts(tab).and_then(|facts| with_state(|s| s.logic.page(tab, facts)));
                if let Some(event) = event {
                    emit(&event);
                }
            }
            Action::Emit(event) => emit(&event),
        }
    }
}

/// The name a tab's view has in the stack.
fn tab_name(tab: usize) -> CString {
    with_state(|s| c(&s.logic.recipe(tab).id)).expect("state is set")
}

pub(super) fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("NULs removed")
}

fn path_c(path: &Path) -> CString {
    c(&path.to_string_lossy())
}

/// Connects `handler` to `signal` on `instance`, with `data` handed back to it.
///
/// # Safety
/// `handler` is an `extern "C" fn` whose real signature is the one GTK documents for
/// `signal`, transmuted to `GCallback`.
unsafe fn connect(web: &Web, instance: GPointer, signal: &str, handler: GCallback, data: usize) {
    let name = c(signal);
    // SAFETY: `instance` is a live GObject; the caller vouches for the handler's type.
    unsafe {
        (web.g_signal_connect_data)(
            instance,
            name.as_ptr(),
            handler,
            data as GPointer,
            null_mut(),
            0,
        );
    }
}

/// `GCallback` from a handler of any signature.
macro_rules! callback {
    ($f:expr, $ty:ty) => {
        std::mem::transmute::<$ty, GCallback>($f)
    };
}

pub(super) fn run(web: &'static Web, args: ChildArgs) -> Result<(), String> {
    let (session, standalone_site) = match args {
        ChildArgs::Embed(session) => (session, None),
        ChildArgs::Standalone { site, session } => (session, Some(site)),
        ChildArgs::CheckLibs | ChildArgs::OnlineCheck { .. } | ChildArgs::Bench { .. } => {
            unreachable!("handled before the window starts")
        }
    };
    // SAFETY: called once, on this thread, before any other GTK call.
    if unsafe { (web.gtk_init_check)(null_mut(), null_mut()) } == 0 {
        return Err("GTK could not open the display".into());
    }
    let recipes = recipe::active(&session.libraries);
    let context = make_context(web, &session)?;
    // SAFETY: GTK is initialised; the stack is owned by GTK from here on.
    let stack = unsafe { (web.gtk_stack_new)() };
    let tabs = recipes
        .iter()
        .map(|_| Tab {
            view: null_mut(),
            // SAFETY: a fresh content manager, kept for the child's life.
            content: unsafe { (web.webkit_user_content_manager_new)() },
        })
        .collect();
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            web,
            logic: Tabs::new(recipes, Downloads::new(session.downloads())),
            context,
            container: null_mut(),
            stack,
            tabs,
            running: Vec::new(),
        })
    });
    // SAFETY: `on_download_started` has the "download-started" signature.
    unsafe {
        connect(
            web,
            context,
            "download-started",
            callback!(
                on_download_started,
                unsafe extern "C" fn(GPointer, GPointer, GPointer)
            ),
            0,
        );
    }
    if let Some(site) = standalone_site {
        // SAFETY: plain GTK calls on objects created here.
        unsafe {
            let window = (web.gtk_window_new)(GTK_WINDOW_TOPLEVEL);
            let title = c("Slimphonic online libraries");
            (web.gtk_window_set_title)(window, title.as_ptr());
            (web.gtk_window_set_default_size)(window, DEFAULT_SIZE.0, DEFAULT_SIZE.1);
            attach(web, window, stack);
        }
        let first = site
            .unwrap_or_else(|| with_state(|s| s.logic.recipe(0).id.clone()).expect("state is set"));
        act(|logic| logic.show(&first, now_secs()));
    }
    start_stdin_reader(web);
    emit(&Event::Ready {
        engine: format!("WebKitGTK {}", web.webkit_version()),
    });
    // SAFETY: the main loop, until `gtk_main_quit`.
    unsafe { (web.gtk_main)() };
    Ok(())
}

/// One web context for every tab: one data folder and one cookie file, so a login holds in
/// every tab and across restarts.
pub(super) fn make_context(web: &Web, session: &Session) -> Result<GPointer, String> {
    let data = session.data_dir();
    std::fs::create_dir_all(data.join("cache"))
        .map_err(|e| format!("cannot create {}: {e}", data.display()))?;
    let (data_c, cache_c, cookies_c) = (
        path_c(&data.join("data")),
        path_c(&data.join("cache")),
        path_c(&data.join("cookies.sqlite")),
    );
    let (base_data, base_cache) = (c("base-data-directory"), c("base-cache-directory"));
    // SAFETY: g_object_new with string properties of WebKitWebsiteDataManager, NULL-ended;
    // the context and its cookie manager are kept for the child's life.
    unsafe {
        let manager = (web.g_object_new)(
            (web.webkit_website_data_manager_get_type)(),
            base_data.as_ptr(),
            data_c.as_ptr(),
            base_cache.as_ptr(),
            cache_c.as_ptr(),
            null::<c_char>(),
        );
        let context = (web.webkit_web_context_new_with_website_data_manager)(manager);
        (web.webkit_web_context_set_sandbox_enabled)(context, c_int::from(session.sandbox));
        let cookies = (web.webkit_web_context_get_cookie_manager)(context);
        (web.webkit_cookie_manager_set_persistent_storage)(
            cookies,
            cookies_c.as_ptr(),
            WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE,
        );
        Ok(context)
    }
}

/// Puts the stack into `container`, shows it, and quits when the container is destroyed.
///
/// # Safety
/// `container` is a fresh GtkWindow or GtkPlug.
unsafe fn attach(web: &Web, container: GPointer, stack: GPointer) {
    with_state(|s| s.container = container);
    // SAFETY: the caller's contract; `on_destroy` has the "destroy" signature.
    unsafe {
        (web.gtk_container_add)(container, stack);
        connect(
            web,
            container,
            "destroy",
            callback!(on_destroy, unsafe extern "C" fn(GPointer, GPointer)),
            0,
        );
        (web.gtk_widget_show_all)(container);
    }
}

unsafe extern "C" fn on_destroy(_widget: GPointer, _data: GPointer) {
    guarded("destroy", || {
        if let Some(web) = with_state(|s| s.web) {
            // SAFETY: inside the running main loop.
            unsafe { (web.gtk_main_quit)() };
        }
    });
}

/// The stdin reader: one thread reading command lines, each handed to the main thread.
fn start_stdin_reader(web: &'static Web) {
    // no settings on this thread: the child process's stdin reader
    std::thread::Builder::new()
        .name("web-stdin".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                let command = match read_line_bounded(&mut stdin) {
                    Ok(Line::Text(line)) => match parse_command(&line) {
                        Some(command) => command,
                        None => {
                            eprintln!("[web] unreadable command: {}", cut(&line, 200));
                            continue;
                        }
                    },
                    Ok(Line::TooLong | Line::NotText) => continue,
                    // The app closed the pipe or is gone: quit like a `Quit`.
                    Ok(Line::Eof) | Err(_) => Command::Quit,
                };
                let quit = command == Command::Quit;
                let boxed = Box::into_raw(Box::new(command)) as GPointer;
                // SAFETY: g_idle_add is thread-safe; `on_command` takes the box back.
                unsafe { (web.g_idle_add)(on_command, boxed) };
                if quit {
                    return;
                }
            }
        })
        .expect("spawning the stdin reader");
}

unsafe extern "C" fn on_command(data: GPointer) -> c_int {
    // SAFETY: `data` is the `Box<Command>` `start_stdin_reader` leaked for this call.
    let command = unsafe { Box::from_raw(data as *mut Command) };
    guarded("command", || apply(*command));
    G_SOURCE_REMOVE
}

fn apply(command: Command) {
    let Some(web) = with_state(|s| s.web) else {
        return;
    };
    match command {
        Command::Embed { parent: window_id } => {
            if with_state(|s| s.container.is_null()) == Some(true) {
                // SAFETY: a plug on the X11 window the app made for it.
                unsafe {
                    let plug = (web.gtk_plug_new)(window_id as c_ulong);
                    let stack = with_state(|s| s.stack).expect("state is set");
                    attach(web, plug, stack);
                    // A plug waits for its embedder to map it (XEmbed); the wrapper's
                    // companion is a plain X11 window that never does, so the plug maps
                    // itself (Bram's docking spike run, 2026-10-30: the page stayed empty).
                    let window = (web.gtk_widget_get_window)(plug);
                    if !window.is_null() {
                        (web.gdk_window_show)(window);
                    }
                }
            }
        }
        Command::Show(site) => act(|logic| logic.show(&site, now_secs())),
        Command::Size([w, h]) => {
            if let Some(container) = with_state(|s| s.container).filter(|c| !c.is_null()) {
                let (w, h) = (w.max(1) as c_int, h.max(1) as c_int);
                // SAFETY: the container is a live GtkWindow (a plug is one). A plug's own X11
                // window is sized directly too: no embedder configures it.
                unsafe {
                    (web.gtk_window_resize)(container, w, h);
                    let window = (web.gtk_widget_get_window)(container);
                    if !window.is_null() {
                        (web.gdk_window_move_resize)(window, 0, 0, w, h);
                    }
                }
            }
        }
        // The plug is hidden and shown with the companion it is docked in.
        Command::Visible(_) => {}
        Command::Back | Command::Forward | Command::Reload | Command::Home => {
            if let Some((view, home)) = visible_view() {
                // SAFETY: a live web view.
                unsafe {
                    match command {
                        Command::Back => (web.webkit_web_view_go_back)(view),
                        Command::Forward => (web.webkit_web_view_go_forward)(view),
                        Command::Reload => (web.webkit_web_view_reload)(view),
                        _ => (web.webkit_web_view_load_uri)(view, c(&home).as_ptr()),
                    }
                }
            }
        }
        Command::DownloadInto(folder) => {
            with_state(|s| s.logic.download_into(folder));
        }
        // SAFETY: inside the running main loop.
        Command::Quit => unsafe { (web.gtk_main_quit)() },
    }
}

/// The view on show, and its site's home.
fn visible_view() -> Option<(GPointer, String)> {
    with_state(|s| {
        let index = s.logic.visible()?;
        let view = s.tabs[index].view;
        (!view.is_null()).then(|| (view, s.logic.recipe(index).home.clone()))
    })
    .flatten()
}

fn now_secs() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

unsafe extern "C" fn on_used_timer(data: GPointer) -> c_int {
    guarded("used timer", || {
        act(|logic| logic.timer(TimerKind::Used, data as usize, now_secs()));
    });
    G_SOURCE_REMOVE
}

// LINUX-CHECK: open the window and stay on the first tab for a minute: `[web] preloading <site>` is listed under "Web view messages" in the Settings tab for two other tabs, the second when the first has loaded or after 20 s, and a click on either shows its page at once.
unsafe extern "C" fn on_preload_cap(data: GPointer) -> c_int {
    guarded("preload cap", || {
        act(|logic| logic.timer(TimerKind::PreloadCap, data as usize, now_secs()));
    });
    G_SOURCE_REMOVE
}

/// Makes tab `index`'s view: the shared context, the tab's content manager with the sign-in
/// watcher and the recipe's fix-up script in our own world, and the signals.
fn make_tab(index: usize) -> GPointer {
    let (web, context, content, recipe) = with_state(|s| {
        (
            s.web,
            s.context,
            s.tabs[index].content,
            s.logic.recipe(index).clone(),
        )
    })
    .expect("state is set");
    let world = c(sign_in::WORLD);
    let handler = c(sign_in::HANDLER);
    // A library the user added has no selectors: nothing to watch.
    let mut scripts: Vec<String> = recipe
        .watches_sign_in()
        .then(|| sign_in::watch_script(&recipe))
        .into_iter()
        .collect();
    scripts.extend(recipe.fixups_js.map(str::to_string));
    let (prop_context, prop_content) = (c("web-context"), c("user-content-manager"));
    // SAFETY: GObject calls on objects made here; each script is copied by WebKit.
    unsafe {
        for script in scripts {
            let source = c(&script);
            let user_script = (web.webkit_user_script_new_for_world)(
                source.as_ptr(),
                WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
                WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END,
                world.as_ptr(),
                null(),
                null(),
            );
            (web.webkit_user_content_manager_add_script)(content, user_script);
            (web.webkit_user_script_unref)(user_script);
        }
        (web.webkit_user_content_manager_register_script_message_handler_in_world)(
            content,
            handler.as_ptr(),
            world.as_ptr(),
        );
        connect(
            web,
            content,
            &format!("script-message-received::{}", sign_in::HANDLER),
            callback!(
                on_watcher_message,
                unsafe extern "C" fn(GPointer, GPointer, GPointer)
            ),
            index,
        );
        let view = (web.g_object_new)(
            (web.webkit_web_view_get_type)(),
            prop_context.as_ptr(),
            context,
            prop_content.as_ptr(),
            content,
            null::<c_char>(),
        );
        connect(
            web,
            view,
            "load-changed",
            callback!(
                on_load_changed,
                unsafe extern "C" fn(GPointer, c_int, GPointer)
            ),
            index,
        );
        connect(
            web,
            view,
            "decide-policy",
            callback!(
                on_decide_policy,
                unsafe extern "C" fn(GPointer, GPointer, c_int, GPointer) -> c_int
            ),
            index,
        );
        connect(
            web,
            view,
            "web-process-terminated",
            callback!(
                on_web_process_terminated,
                unsafe extern "C" fn(GPointer, c_int, GPointer)
            ),
            index,
        );
        with_state(|s| s.tabs[index].view = view);
        view
    }
}

/// Installs the recipe's compact stylesheet, or removes it.
fn apply_compact(index: usize, on: bool) {
    let Some((web, content, css)) = with_state(|s| {
        let css = s.logic.recipe(index).compact_css;
        (s.web, s.tabs[index].content, css)
    }) else {
        return;
    };
    // SAFETY: the tab's content manager; the stylesheet is copied by WebKit.
    unsafe {
        (web.webkit_user_content_manager_remove_all_style_sheets)(content);
        if on {
            let source = c(&format!("{}{}", CALM_CSS, css.unwrap_or("")));
            let sheet = (web.webkit_user_style_sheet_new)(
                source.as_ptr(),
                WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
                WEBKIT_USER_STYLE_LEVEL_USER,
                null(),
                null(),
            );
            (web.webkit_user_content_manager_add_style_sheet)(content, sheet);
            (web.webkit_user_style_sheet_unref)(sheet);
        }
    }
}

/// Part of every compact view: animations and transitions finish at once (0.01 ms rather
/// than none, so a page waiting for `animationend` or `transitionend` still gets it). Bram
/// found the sites sluggish with them (prototype, 2026-10-29).
const CALM_CSS: &str = "*, *::before, *::after { animation-duration: 0.01ms !important; \
animation-delay: 0s !important; animation-iteration-count: 1 !important; \
transition-duration: 0.01ms !important; transition-delay: 0s !important; \
scroll-behavior: auto !important; }\n";

/// What tab `index`'s view says about its page; `None` before it has a view.
fn page_facts(index: usize) -> Option<PageFacts> {
    let (web, view) = with_state(|s| (s.web, s.tabs[index].view))?;
    if view.is_null() {
        return None;
    }
    // SAFETY: a live web view; its strings are copied before the next GTK call.
    Some(unsafe {
        PageFacts {
            url: borrowed_str((web.webkit_web_view_get_uri)(view)).unwrap_or_default(),
            title: borrowed_str((web.webkit_web_view_get_title)(view)).unwrap_or_default(),
            can_back: (web.webkit_web_view_can_go_back)(view) != 0,
            can_forward: (web.webkit_web_view_can_go_forward)(view) != 0,
        }
    })
}

unsafe extern "C" fn on_load_changed(_view: GPointer, event: c_int, data: GPointer) {
    let index = data as usize;
    if event == WEBKIT_LOAD_STARTED {
        guarded("load-changed", || {
            with_state(|s| s.logic.load_started(index));
        });
    } else if event == WEBKIT_LOAD_FINISHED {
        guarded("load-changed", || {
            if let Some(facts) = page_facts(index) {
                act(|logic| logic.load_finished(index, facts, now_secs()));
            }
        });
    }
}

unsafe extern "C" fn on_web_process_terminated(_view: GPointer, reason: c_int, data: GPointer) {
    guarded("web-process-terminated", || {
        let reason = match reason {
            0 => "it crashed",
            1 => "it ran out of memory",
            _ => "it was ended",
        };
        act(|logic| logic.crashed(data as usize, reason));
    });
}

// LINUX-CHECK: open Splice signed out: its login page comes up by itself, once; sign in: once Splice shows a sounds page, it is in the compact view.
unsafe extern "C" fn on_watcher_message(_content: GPointer, result: GPointer, data: GPointer) {
    // SAFETY: `result` is the WebKitJavascriptResult the signal hands over, valid for this
    // call; the JSON text is copied and freed at once.
    let text = unsafe {
        let web = match super::ffi::web() {
            Ok(web) => web,
            Err(_) => return,
        };
        let value = (web.webkit_javascript_result_get_js_value)(result);
        let raw = (web.jsc_value_to_string)(value);
        let text = borrowed_str(raw);
        (web.g_free)(raw as GPointer);
        text
    };
    guarded("watcher message", || {
        let Some(report) = text.and_then(|t| serde_json::from_str::<Report>(&t).ok()) else {
            return;
        };
        act(|logic| logic.report(data as usize, &report));
    });
}

// ---- downloads ---------------------------------------------------------------------------

/// Whether a response is a file to download: the page itself (never an iframe's) came back as a
/// type the view cannot show. WebKit's own default downloads only a `Content-Disposition:
/// attachment` and *ignores* the rest, so a plain link to a `.7z` (FreePats' packs) did nothing.
pub(crate) fn is_file_to_download(main_frame: bool, shows: bool, status: u32) -> bool {
    main_frame && !shows && status != HTTP_NO_CONTENT
}

/// "decide-policy": a page response the view cannot show becomes a download (which
/// "download-started" then places); everything else is left to WebKit's default.
unsafe extern "C" fn on_decide_policy(
    _view: GPointer,
    decision: GPointer,
    kind: c_int,
    _data: GPointer,
) -> c_int {
    guarded("decide-policy", || {
        if kind != WEBKIT_POLICY_DECISION_TYPE_RESPONSE {
            return 0;
        }
        let Some(web) = with_state(|s| s.web) else {
            return 0;
        };
        // SAFETY: `decision` is the live response decision of this signal.
        unsafe {
            let response = (web.webkit_response_policy_decision_get_response)(decision);
            let status = if response.is_null() {
                0
            } else {
                (web.webkit_uri_response_get_status_code)(response)
            };
            let main_frame =
                (web.webkit_response_policy_decision_is_main_frame_main_resource)(decision) != 0;
            let shows = (web.webkit_response_policy_decision_is_mime_type_supported)(decision) != 0;
            if is_file_to_download(main_frame, shows, status) {
                (web.webkit_policy_decision_download)(decision);
                return 1;
            }
        }
        0
    })
}

unsafe extern "C" fn on_download_started(_context: GPointer, download: GPointer, _data: GPointer) {
    guarded("download-started", || {
        let Some(web) = with_state(|s| s.web) else {
            return;
        };
        // SAFETY: `download` is live for the signal; the handlers below get it back.
        unsafe {
            connect(
                web,
                download,
                "decide-destination",
                callback!(
                    on_decide_destination,
                    unsafe extern "C" fn(GPointer, *const c_char, GPointer) -> c_int
                ),
                0,
            );
            connect(
                web,
                download,
                "received-data",
                callback!(
                    on_received_data,
                    unsafe extern "C" fn(GPointer, u64, GPointer)
                ),
                0,
            );
            connect(
                web,
                download,
                "failed",
                callback!(
                    on_download_failed,
                    unsafe extern "C" fn(GPointer, *const GError, GPointer)
                ),
                0,
            );
            connect(
                web,
                download,
                "finished",
                callback!(
                    on_download_finished,
                    unsafe extern "C" fn(GPointer, GPointer)
                ),
                0,
            );
        }
    });
}

/// The download's tab, by the view that started it (never by the file's host: BandLab's
/// files come from a CDN).
fn download_tab(web: &Web, download: GPointer) -> Option<usize> {
    // SAFETY: a live download; the view may be null.
    let view = unsafe { (web.webkit_download_get_web_view)(download) };
    with_state(|s| {
        s.tabs
            .iter()
            .position(|t| !view.is_null() && t.view == view)
    })
    .flatten()
}

// LINUX-CHECK: with "Download to: Library", download a sample and a large pack: each gets its own row under the page that fills or sweeps, stays full about 4 s, then goes; in the service's folder for today are the sample under its own name and the pack unpacked in a folder of its name.
unsafe extern "C" fn on_decide_destination(
    download: GPointer,
    suggested: *const c_char,
    _data: GPointer,
) -> c_int {
    guarded("decide-destination", || {
        let Some(web) = with_state(|s| s.web) else {
            return 0;
        };
        // SAFETY: the signal's string, valid for this call.
        let suggested = unsafe { borrowed_str(suggested) }.unwrap_or_default();
        let tab = download_tab(web, download);
        let planned = with_state(|s| s.logic.download_starting(tab, &suggested));
        // Never left to WebKit's own default folder: a download we cannot place is cancelled.
        let cancel = |actions: Vec<Action>| {
            perform(actions);
            // SAFETY: a live download; cancelling it emits `failed`, which finds no id.
            unsafe { (web.webkit_download_cancel)(download) };
            1
        };
        let (id, incoming, started) = match planned.unwrap_or(Err(Vec::new())) {
            Ok(planned) => planned,
            Err(actions) => return cancel(actions),
        };
        let path = path_c(&incoming);
        // SAFETY: g_filename_to_uri on a plain path; the URI is freed after WebKit copied it.
        unsafe {
            let uri = (web.g_filename_to_uri)(path.as_ptr(), null(), null_mut());
            if uri.is_null() {
                let failed = with_state(|s| s.logic.failed(id, "cannot name the download's file"));
                return cancel(failed.unwrap_or_default());
            }
            (web.webkit_download_set_destination)(download, uri);
            (web.g_free)(uri as GPointer);
        }
        with_state(|s| s.running.push((download, id)));
        perform(started);
        1
    })
}

/// The id of `download`, removed from the running list.
fn take_download_id(download: GPointer) -> Option<u64> {
    with_state(|s| {
        let at = s.running.iter().position(|r| r.0 == download)?;
        Some(s.running.remove(at).1)
    })
    .flatten()
}

unsafe extern "C" fn on_received_data(download: GPointer, _length: u64, _data: GPointer) {
    guarded("received-data", || {
        let Some(web) = with_state(|s| s.web) else {
            return;
        };
        // SAFETY: a live download, during its own signal.
        let (received, total) = unsafe {
            let received = (web.webkit_download_get_received_data_length)(download);
            // The response exists once the headers arrived, before any data; 0 is unknown.
            let response = (web.webkit_download_get_response)(download);
            let length = if response.is_null() {
                0
            } else {
                (web.webkit_uri_response_get_content_length)(response)
            };
            (received, (length > 0).then_some(length))
        };
        let id = with_state(|s| s.running.iter().find(|r| r.0 == download).map(|r| r.1)).flatten();
        if let Some(id) = id {
            act(|logic| logic.progress(id, received, total));
        }
    });
}

unsafe extern "C" fn on_download_failed(download: GPointer, error: *const GError, _data: GPointer) {
    // SAFETY: the signal's GError, valid for this call.
    let message = unsafe { error.as_ref().and_then(|e| borrowed_str(e.message)) }
        .unwrap_or_else(|| "unknown error".into());
    guarded("download failed", || {
        if let Some(id) = take_download_id(download) {
            act(|logic| logic.failed(id, &message));
        }
    });
}

unsafe extern "C" fn on_download_finished(download: GPointer, _data: GPointer) {
    guarded("download finished", || {
        // A failed download is finished too, after `failed` took its id.
        if let Some(id) = take_download_id(download) {
            act(|logic| logic.finished(id));
        }
    });
}
