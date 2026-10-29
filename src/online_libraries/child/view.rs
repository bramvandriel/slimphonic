//! The child's GTK side: the window (a plug in the wrapper, or a plain window), a stack with
//! one web view per recipe made when its tab is first shown, the stdin commands and the page
//! events. Everything here runs on GTK's main thread; the stdin reader thread only hands
//! commands over through `g_idle_add`.

use std::cell::RefCell;
use std::ffi::{c_int, c_ulong, CString};
use std::ptr::null_mut;

use super::ffi::{
    borrowed_str, GCallback, GPointer, Web, GTK_WINDOW_TOPLEVEL, G_SOURCE_REMOVE,
    WEBKIT_LOAD_FINISHED,
};
use super::{emit, guarded, ChildArgs};
use crate::online_libraries::protocol::{
    cut, parse_command, read_line_bounded, Command, Event, Line, Page, MAX_PAGE_TEXT_BYTES,
};
use crate::online_libraries::recipe::{self, Recipe};

/// The standalone window's first size, the online window's default (plan section 9).
const DEFAULT_SIZE: (c_int, c_int) = (1800, 1000);

struct State {
    web: &'static Web,
    recipes: Vec<Recipe>,
    /// The plug or the window; null until `Embed` arrives in embed mode.
    container: GPointer,
    stack: GPointer,
    /// One per recipe, null until its tab is first shown.
    views: Vec<GPointer>,
    /// The index of the recipe whose tab is on show.
    visible: Option<usize>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Reads `STATE`. GTK calls are made outside the borrow (a call may emit a signal whose
/// handler reads `STATE` again), so `f` only copies out what it needs.
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("NULs removed")
}

/// Connects `handler` (any `extern "C" fn` matching the signal) to `signal` on `instance`.
///
/// # Safety
/// `handler`'s real signature is the one GTK documents for `signal`.
unsafe fn connect(web: &Web, instance: GPointer, signal: &str, handler: GCallback) {
    let name = c(signal);
    // SAFETY: `instance` is a live GObject; the caller vouches for the handler's type.
    unsafe {
        (web.g_signal_connect_data)(instance, name.as_ptr(), handler, null_mut(), null_mut(), 0);
    }
}

pub(super) fn run(web: &'static Web, args: ChildArgs) -> Result<(), String> {
    // SAFETY: called once, on this thread, before any other GTK call.
    if unsafe { (web.gtk_init_check)(null_mut(), null_mut()) } == 0 {
        return Err("GTK could not open the display".into());
    }
    let recipes = recipe::all();
    // SAFETY: GTK is initialised; the stack is owned by GTK from here on.
    let stack = unsafe { (web.gtk_stack_new)() };
    let views = vec![null_mut(); recipes.len()];
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            web,
            recipes,
            container: null_mut(),
            stack,
            views,
            visible: None,
        })
    });
    if let ChildArgs::Standalone { site } = &args {
        // SAFETY: plain GTK calls on objects created here.
        unsafe {
            let window = (web.gtk_window_new)(GTK_WINDOW_TOPLEVEL);
            let title = c("Slimphonic online libraries");
            (web.gtk_window_set_title)(window, title.as_ptr());
            (web.gtk_window_set_default_size)(window, DEFAULT_SIZE.0, DEFAULT_SIZE.1);
            attach(web, window, stack);
        }
        let first = site
            .clone()
            .unwrap_or_else(|| with_state(|s| s.recipes[0].id.clone()).expect("state is set"));
        show(&first);
    }
    start_stdin_reader(web);
    emit(&Event::Ready {
        webkit: web.webkit_version(),
    });
    // SAFETY: the main loop, until `gtk_main_quit`.
    unsafe { (web.gtk_main)() };
    Ok(())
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
            std::mem::transmute::<unsafe extern "C" fn(GPointer, GPointer), GCallback>(on_destroy),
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
        Command::Embed(window_id) => {
            if with_state(|s| s.container.is_null()) == Some(true) {
                // SAFETY: a plug on the X11 window the app made for it.
                unsafe {
                    let plug = (web.gtk_plug_new)(window_id as c_ulong);
                    let stack = with_state(|s| s.stack).expect("state is set");
                    attach(web, plug, stack);
                }
            }
        }
        Command::Show(site) => show(&site),
        Command::Size([w, h]) => {
            if let Some(container) = with_state(|s| s.container).filter(|c| !c.is_null()) {
                // SAFETY: the container is a live GtkWindow (a plug is one).
                unsafe { (web.gtk_window_resize)(container, w.max(1) as c_int, h.max(1) as c_int) };
            }
        }
        Command::Back | Command::Forward | Command::Reload | Command::Home => {
            if let Some((view, home)) = current_view() {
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
        // Compact view and sign-out arrive with the recipes' styles (unit O2a3).
        Command::Compact { .. } | Command::SignOut(_) => {}
        // SAFETY: inside the running main loop.
        Command::Quit => unsafe { (web.gtk_main_quit)() },
    }
}

/// The view on show, and its site's home.
fn current_view() -> Option<(GPointer, String)> {
    with_state(|s| {
        let index = s.visible?;
        Some((s.views[index], s.recipes[index].home.clone()))
    })
    .flatten()
}

/// Shows `site`'s tab, making its view and loading its home page the first time.
fn show(site: &str) {
    let Some((web, stack, index, view, home)) = with_state(|s| {
        let index = s.recipes.iter().position(|r| r.id == site)?;
        Some((
            s.web,
            s.stack,
            index,
            s.views[index],
            s.recipes[index].home.clone(),
        ))
    })
    .flatten() else {
        eprintln!("[web] no such site: {}", cut(site, 100));
        return;
    };
    let name = c(site);
    if view.is_null() {
        // SAFETY: a fresh web view, owned by the stack once added.
        let view = unsafe {
            let view = (web.g_object_new)((web.webkit_web_view_get_type)(), std::ptr::null());
            connect(
                web,
                view,
                "load-changed",
                std::mem::transmute::<unsafe extern "C" fn(GPointer, c_int, GPointer), GCallback>(
                    on_load_changed,
                ),
            );
            (web.gtk_stack_add_named)(stack, view, name.as_ptr());
            (web.gtk_widget_show)(view);
            view
        };
        with_state(|s| s.views[index] = view);
        // SAFETY: a live web view.
        unsafe { (web.webkit_web_view_load_uri)(view, c(&home).as_ptr()) };
    }
    with_state(|s| s.visible = Some(index));
    // SAFETY: the child was added under this name above or before.
    unsafe { (web.gtk_stack_set_visible_child_name)(stack, name.as_ptr()) };
}

unsafe extern "C" fn on_load_changed(view: GPointer, event: c_int, _data: GPointer) {
    if event != WEBKIT_LOAD_FINISHED {
        return;
    }
    guarded("load-changed", || {
        let Some((web, site)) = with_state(|s| {
            let index = s.views.iter().position(|v| *v == view)?;
            Some((s.web, s.recipes[index].id.clone()))
        })
        .flatten() else {
            return;
        };
        // SAFETY: a live web view; the strings are read before the next GTK call.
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
                signed_in: None,
                compact: false,
                can_back: (web.webkit_web_view_can_go_back)(view) != 0,
                can_forward: (web.webkit_web_view_can_go_forward)(view) != 0,
            }
        };
        emit(&Event::Page(page));
    });
}
