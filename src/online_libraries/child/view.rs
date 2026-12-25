//! The child's GTK side: the window (a plug in the wrapper, or a plain window), a stack with
//! one tab per recipe made when it is first shown, the stdin commands, and the signals that
//! become events: page loads, the sign-in watcher's messages, crashed web processes and
//! downloads. Everything here runs on GTK's main thread; the stdin reader thread only hands
//! commands over through `g_idle_add`.

use std::cell::RefCell;
use std::collections::VecDeque;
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
use crate::online_libraries::preload::{
    preload_targets, Seen, UsedTabs, MAX_PRELOADS, USED_AFTER_SECS,
};
use crate::online_libraries::protocol::{
    cut, parse_command, read_line_bounded, Command, Event, Line, Page, MAX_PAGE_TEXT_BYTES,
};
use crate::online_libraries::recipe::{self, Recipe};
use crate::online_libraries::sign_in::{self, Report, Step, TabSignIn};

/// The standalone window's first size, the online window's default (plan section 9).
const DEFAULT_SIZE: (c_int, c_int) = (1600, 1250);
/// Where a download with no tab (none expected) goes.
const OTHER_FOLDER: &str = "Other";

/// One recipe's tab: its view (null until first shown) and its content manager.
struct Tab {
    view: GPointer,
    content: GPointer,
    sign_in: TabSignIn,
    /// Whether the compact stylesheet is installed now.
    compact_on: bool,
    /// Whether the page has finished loading and not started again since.
    loaded: bool,
    /// Loaded in the background and not shown since: these count against `MAX_PRELOADS`.
    preloaded_unshown: bool,
}

struct State {
    web: &'static Web,
    recipes: Vec<Recipe>,
    context: GPointer,
    /// The plug or the window; null until `Embed` arrives in embed mode.
    container: GPointer,
    stack: GPointer,
    tabs: Vec<Tab>,
    /// The index of the tab on show.
    visible: Option<usize>,
    downloads: Downloads,
    /// The running downloads, by WebKit's download object.
    running: Vec<Running>,
    /// The tabs used this session, most recent first; memory only.
    used: UsedTabs,
    /// The tab on show once it is loaded, and when that began.
    seen: Option<Seen>,
    /// Bumped whenever `seen` changes, so an older 5 s timer finds itself stale.
    seen_gen: usize,
    /// The tabs still to load in the background, in order.
    preload_queue: VecDeque<usize>,
    /// The background tab loading now.
    preload_current: Option<usize>,
    /// Bumped whenever `preload_current` changes, so an older 20 s cap finds itself stale.
    preload_gen: usize,
}

/// The longest a background load holds up the next one, in milliseconds.
const PRELOAD_CAP_MS: u32 = 20_000;

/// A running download: WebKit's object, our id, and what its progress lines name.
struct Running {
    download: GPointer,
    id: u64,
    site: String,
    name: String,
    /// The last percent reported.
    percent: u8,
    /// The received byte count of the last report.
    sent: u64,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Reads `STATE`. GTK calls are made outside the borrow (a call may emit a signal whose
/// handler reads `STATE` again), so `f` only copies out what it needs.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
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
            sign_in: TabSignIn::default(),
            compact_on: false,
            loaded: false,
            preloaded_unshown: false,
        })
        .collect();
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            web,
            recipes,
            context,
            container: null_mut(),
            stack,
            tabs,
            visible: None,
            downloads: Downloads::new(session.downloads()),
            running: Vec::new(),
            used: UsedTabs::default(),
            seen: None,
            seen_gen: 0,
            preload_queue: VecDeque::new(),
            preload_current: None,
            preload_gen: 0,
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
        let first =
            site.unwrap_or_else(|| with_state(|s| s.recipes[0].id.clone()).expect("state is set"));
        show(&first);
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
        Command::Show(site) => show(&site),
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
            with_state(|s| s.downloads.set_target(folder));
        }
        // SAFETY: inside the running main loop.
        Command::Quit => unsafe { (web.gtk_main_quit)() },
    }
}

fn tab_index(site: &str) -> Option<usize> {
    with_state(|s| s.recipes.iter().position(|r| r.id == site)).flatten()
}

/// The view on show, and its site's home.
fn visible_view() -> Option<(GPointer, String)> {
    with_state(|s| {
        let index = s.visible?;
        let view = s.tabs[index].view;
        (!view.is_null()).then(|| (view, s.recipes[index].home.clone()))
    })
    .flatten()
}

/// Shows `site`'s tab, making it and loading its home page the first time.
fn show(site: &str) {
    let Some(index) = tab_index(site) else {
        eprintln!("[web] no such site: {}", cut(site, 100));
        return;
    };
    let (web, stack, view, home) = with_state(|s| {
        (
            s.web,
            s.stack,
            s.tabs[index].view,
            s.recipes[index].home.clone(),
        )
    })
    .expect("state is set");
    let name = c(site);
    if view.is_null() {
        let view = make_tab(index);
        // SAFETY: the stack owns the view from here on.
        unsafe {
            (web.gtk_stack_add_named)(stack, view, name.as_ptr());
            (web.gtk_widget_show)(view);
            (web.webkit_web_view_load_uri)(view, c(&home).as_ptr());
        }
    }
    with_state(|s| {
        s.visible = Some(index);
        s.tabs[index].preloaded_unshown = false;
    });
    // SAFETY: the child was added under this name above or before.
    unsafe { (web.gtk_stack_set_visible_child_name)(stack, name.as_ptr()) };
    clear_seen();
    // A tab loaded in the background is on show and loaded at once.
    if with_state(|s| s.tabs[index].loaded) == Some(true) {
        start_seen(index);
    }
}

fn now_secs() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn clear_seen() {
    with_state(|s| {
        s.seen = None;
        s.seen_gen += 1;
    });
}

/// The tab on show has loaded: start the clock for "used" and look for tabs to preload.
fn start_seen(index: usize) {
    let Some((web, gen)) = with_state(|s| {
        s.seen = Some(Seen {
            index,
            since: now_secs(),
        });
        s.seen_gen += 1;
        (s.web, s.seen_gen)
    }) else {
        return;
    };
    // SAFETY: a plain timer on the main loop; the callback ignores a stale `gen`.
    unsafe {
        (web.g_timeout_add)(
            (USED_AFTER_SECS * 1000.0) as u32,
            on_used_timer,
            gen as GPointer,
        )
    };
    queue_preloads();
}

unsafe extern "C" fn on_used_timer(data: GPointer) -> c_int {
    guarded("used timer", || {
        with_state(|s| {
            if let Some(seen) = s.seen.filter(|_| s.seen_gen == data as usize) {
                if seen.is_used(seen.index, now_secs()) && s.visible == Some(seen.index) {
                    s.used.mark_used(seen.index);
                }
            }
        });
    });
    G_SOURCE_REMOVE
}

/// Fills the preload queue from the tab on show, unless a preload is still running.
fn queue_preloads() {
    let queued = with_state(|s| {
        if s.preload_current.is_some() || !s.preload_queue.is_empty() {
            return false;
        }
        let Some(visible) = s.visible else {
            return false;
        };
        // At most `MAX_PRELOADS` background pages the user has not looked at yet, whatever
        // how many triggers there were: each costs a web process of 0.6 to 1 GB.
        let waiting = s.tabs.iter().filter(|t| t.preloaded_unshown).count();
        let room = MAX_PRELOADS.saturating_sub(waiting);
        let targets = preload_targets(visible, s.tabs.len(), &s.used);
        s.preload_queue = targets
            .into_iter()
            .filter(|&i| s.tabs[i].view.is_null())
            .take(room)
            .collect();
        true
    });
    if queued == Some(true) {
        next_preload();
    }
}

/// Starts the next queued background tab: its view is made and loads, but is not shown.
fn next_preload() {
    let Some(next) = with_state(|s| {
        s.preload_current = None;
        s.preload_gen += 1;
        while let Some(i) = s.preload_queue.pop_front() {
            // A tab the user showed meanwhile already has its view.
            if s.tabs[i].view.is_null() && s.visible != Some(i) {
                return Some(i);
            }
        }
        None
    })
    .flatten() else {
        return;
    };
    let view = make_tab(next);
    let (web, stack, name, home, gen) = with_state(|s| {
        s.preload_current = Some(next);
        s.tabs[next].preloaded_unshown = true;
        (
            s.web,
            s.stack,
            c(&s.recipes[next].id),
            s.recipes[next].home.clone(),
            s.preload_gen,
        )
    })
    .expect("state is set");
    eprintln!("[web] preloading {}", name.to_string_lossy());
    // SAFETY: the stack owns the view from here on; it is not made the visible child.
    unsafe {
        (web.gtk_stack_add_named)(stack, view, name.as_ptr());
        (web.gtk_widget_show)(view);
        (web.webkit_web_view_load_uri)(view, c(&home).as_ptr());
        (web.g_timeout_add)(PRELOAD_CAP_MS, on_preload_cap, gen as GPointer);
    }
}

unsafe extern "C" fn on_preload_cap(data: GPointer) -> c_int {
    guarded("preload cap", || {
        if with_state(|s| s.preload_gen == data as usize && s.preload_current.is_some())
            == Some(true)
        {
            next_preload();
        }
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
            s.recipes[index].clone(),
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

/// Installs or removes the recipe's compact stylesheet so it matches the tab's state.
fn apply_compact(index: usize) {
    let Some((web, content, want, have, css)) = with_state(|s| {
        let tab = &s.tabs[index];
        (
            s.web,
            tab.content,
            tab.sign_in.compact(),
            tab.compact_on,
            s.recipes[index].compact_css,
        )
    }) else {
        return;
    };
    if want == have {
        return;
    }
    // SAFETY: the tab's content manager; the stylesheet is copied by WebKit.
    unsafe {
        (web.webkit_user_content_manager_remove_all_style_sheets)(content);
        if want {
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
    with_state(|s| s.tabs[index].compact_on = want);
}

/// Part of every compact view: animations and transitions finish at once (0.01 ms rather
/// than none, so a page waiting for `animationend` or `transitionend` still gets it). Bram
/// found the sites sluggish with them (prototype, 2026-10-29).
const CALM_CSS: &str = "*, *::before, *::after { animation-duration: 0.01ms !important; \
animation-delay: 0s !important; animation-iteration-count: 1 !important; \
transition-duration: 0.01ms !important; transition-delay: 0s !important; \
scroll-behavior: auto !important; }\n";

/// Sends tab `index`'s page as an event.
fn report_page(index: usize) {
    let Some((web, view, site, signed_in, compact)) = with_state(|s| {
        let tab = &s.tabs[index];
        (
            s.web,
            tab.view,
            s.recipes[index].id.clone(),
            tab.sign_in.state,
            tab.compact_on,
        )
    }) else {
        return;
    };
    if view.is_null() {
        return;
    }
    // SAFETY: a live web view; its strings are copied before the next GTK call.
    let page = unsafe {
        Page {
            site,
            url: cut(
                &borrowed_str((web.webkit_web_view_get_uri)(view)).unwrap_or_default(),
                MAX_PAGE_TEXT_BYTES,
            ),
            title: cut(
                &borrowed_str((web.webkit_web_view_get_title)(view)).unwrap_or_default(),
                MAX_PAGE_TEXT_BYTES,
            ),
            signed_in,
            compact,
            can_back: (web.webkit_web_view_can_go_back)(view) != 0,
            can_forward: (web.webkit_web_view_can_go_forward)(view) != 0,
        }
    };
    emit(&Event::Page(page));
}

unsafe extern "C" fn on_load_changed(_view: GPointer, event: c_int, data: GPointer) {
    let index = data as usize;
    if event == WEBKIT_LOAD_STARTED {
        guarded("load-changed", || {
            with_state(|s| s.tabs[index].loaded = false);
            if with_state(|s| s.visible == Some(index)) == Some(true) {
                clear_seen();
            }
        });
    } else if event == WEBKIT_LOAD_FINISHED {
        guarded("load-changed", || {
            report_page(index);
            let Some((visible, was_current)) = with_state(|s| {
                s.tabs[index].loaded = true;
                (s.visible == Some(index), s.preload_current == Some(index))
            }) else {
                return;
            };
            if was_current {
                next_preload();
            }
            if visible {
                start_seen(index);
            }
        });
    }
}

unsafe extern "C" fn on_web_process_terminated(_view: GPointer, reason: c_int, data: GPointer) {
    guarded("web-process-terminated", || {
        let index = data as usize;
        let Some(site) = with_state(|s| s.recipes[index].id.clone()) else {
            return;
        };
        let reason = match reason {
            0 => "it crashed",
            1 => "it ran out of memory",
            _ => "it was ended",
        };
        emit(&Event::PageCrashed {
            site,
            reason: reason.into(),
        });
    });
}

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
        let index = data as usize;
        let Some(report) = text.and_then(|t| serde_json::from_str::<Report>(&t).ok()) else {
            return;
        };
        let Some((web, view, recipe)) =
            with_state(|s| (s.web, s.tabs[index].view, s.recipes[index].clone()))
        else {
            return;
        };
        let steps =
            with_state(|s| s.tabs[index].sign_in.on_report(&recipe, &report)).unwrap_or_default();
        apply_compact(index);
        for step in steps {
            match step {
                // SAFETY: a live web view.
                Step::Load(url) => unsafe {
                    (web.webkit_web_view_load_uri)(view, c(&url).as_ptr())
                },
                Step::Mismatch(missing) => emit(&Event::RecipeMismatch {
                    site: recipe.id.clone(),
                    url: cut(&report.url, MAX_PAGE_TEXT_BYTES),
                    missing,
                }),
            }
        }
        report_page(index);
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
fn download_site(web: &Web, download: GPointer) -> (String, String) {
    // SAFETY: a live download; the view may be null.
    let view = unsafe { (web.webkit_download_get_web_view)(download) };
    with_state(|s| {
        s.tabs
            .iter()
            .position(|t| !view.is_null() && t.view == view)
            .map(|i| (s.recipes[i].id.clone(), s.recipes[i].name.clone()))
    })
    .flatten()
    .unwrap_or_else(|| ("other".into(), OTHER_FOLDER.into()))
}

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
        let (site, folder) = download_site(web, download);
        let planned = with_state(|s| s.downloads.start(&site, &folder, &suggested));
        // Never left to WebKit's own default folder: a download we cannot place is cancelled.
        let cancel = |error: &str| {
            emit(&Event::DownloadFailed {
                site: site.clone(),
                name: cut(&suggested, 200),
                error: error.into(),
            });
            // SAFETY: a live download; cancelling it emits `failed`, which finds no id.
            unsafe { (web.webkit_download_cancel)(download) };
            1
        };
        let Some(Ok((id, planned))) = planned else {
            return cancel("cannot create the download folder");
        };
        let path = path_c(&planned.incoming);
        // SAFETY: g_filename_to_uri on a plain path; the URI is freed after WebKit copied it.
        unsafe {
            let uri = (web.g_filename_to_uri)(path.as_ptr(), null(), null_mut());
            if uri.is_null() {
                with_state(|s| s.downloads.fail(id));
                return cancel("cannot name the download's file");
            }
            (web.webkit_download_set_destination)(download, uri);
            (web.g_free)(uri as GPointer);
        }
        let active = with_state(|s| {
            s.running.push(Running {
                download,
                id,
                site: planned.site.clone(),
                name: planned.name.clone(),
                percent: 0,
                sent: 0,
            });
            s.downloads.active()
        })
        .unwrap_or(0);
        emit(&Event::DownloadStarted {
            site: planned.site,
            name: planned.name,
        });
        emit(&Event::DownloadsActive(active as u32));
        1
    })
}

/// The id of `download`, removed from the running list.
fn take_download_id(download: GPointer) -> Option<u64> {
    with_state(|s| {
        let at = s.running.iter().position(|r| r.download == download)?;
        Some(s.running.remove(at).id)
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
        let percent = total.map_or(0, |t| (received.min(t) * 100 / t) as u8);
        // A line per whole percent, or per 64 KiB while the size is unknown, at most: a
        // download's data arrives in many small reads.
        let grown = with_state(|s| {
            let running = s.running.iter_mut().find(|r| r.download == download)?;
            let step = if total.is_some() {
                percent > running.percent
            } else {
                received >= running.sent + PROGRESS_STEP_BYTES
            };
            step.then(|| {
                running.percent = percent;
                running.sent = received;
                (running.site.clone(), running.name.clone())
            })
        })
        .flatten();
        if let Some((site, name)) = grown {
            emit(&Event::DownloadProgress {
                site,
                name,
                received,
                total,
            });
        }
    });
}

/// How much more data an unknown-size download receives between two progress lines.
const PROGRESS_STEP_BYTES: u64 = 64 * 1024;

unsafe extern "C" fn on_download_failed(download: GPointer, error: *const GError, _data: GPointer) {
    // SAFETY: the signal's GError, valid for this call.
    let message = unsafe { error.as_ref().and_then(|e| borrowed_str(e.message)) }
        .unwrap_or_else(|| "unknown error".into());
    guarded("download failed", || {
        let Some(id) = take_download_id(download) else {
            return;
        };
        let (planned, active) =
            with_state(|s| (s.downloads.fail(id), s.downloads.active())).unwrap_or((None, 0));
        if let Some(planned) = planned {
            emit(&Event::DownloadFailed {
                site: planned.site,
                name: planned.name,
                error: cut(&message, 500),
            });
        }
        emit(&Event::DownloadsActive(active as u32));
    });
}

unsafe extern "C" fn on_download_finished(download: GPointer, _data: GPointer) {
    guarded("download finished", || {
        // A failed download is finished too, after `failed` took its id.
        let Some(id) = take_download_id(download) else {
            return;
        };
        let (done, active) = with_state(|s| (s.downloads.finish(id), s.downloads.active()))
            .unwrap_or((Err("the child is closing".into()), 0));
        match done {
            Ok((site, name, path)) => emit(&Event::Downloaded {
                site,
                name,
                path: path.to_string_lossy().into_owned(),
            }),
            Err(error) => emit(&Event::DownloadFailed {
                site: "other".into(),
                name: String::new(),
                error,
            }),
        }
        emit(&Event::DownloadsActive(active as u32));
    });
}
