//! The web view on Windows: Microsoft's WebView2 inside our own process, the shell of `tabs.rs`
//! there as `child/view.rs` is on Linux. Its end of the link lives here, on the GUI thread; the
//! root pass drains the commands (`drain`), and WebView2 calls back between frames.
//!
//! Two rules hold for everything below. No borrow of `ENDPOINT` is held across a WebView2 call,
//! which may run a callback at once. Nothing here takes the app's `online()` lock: a callback
//! may come while it is held.

mod loader;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use eframe::egui::{Key, Modifiers};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2AcceleratorKeyPressedEventArgs, ICoreWebView2Controller,
    ICoreWebView2Controller4, ICoreWebView2DownloadOperation,
    ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Environment,
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2_4, COREWEBVIEW2_DOWNLOAD_STATE,
    COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
};
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, BytesReceivedChangedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, SourceChangedEventHandler, StateChangedEventHandler,
};
use windows::core::{Interface as _, Result as ComResult, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SPACE;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::child::Session;
use super::downloads::Downloads;
use super::protocol::{Command, Event};
use super::recipe;
use super::tabs::{Action, PageFacts, Tabs, TimerKind};
use crate::app_online_libraries::{Link, LinkCommands, LinkEvents};
use crate::embedded_gui::{self, GrabbedKey};

/// What a missing runtime reads as, and the link after it.
const RUNTIME_MISSING: &str = "Online libraries need Microsoft's WebView2 runtime.";
pub(crate) const GET_RUNTIME: &str = "Get it";
/// Microsoft's installer of the runtime.
pub(crate) const RUNTIME_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";

/// The installed runtime's version, or what is missing.
pub(crate) fn check_runtime() -> Result<String, String> {
    loader::find_runtime()
        .map(|runtime| runtime.version)
        .ok_or_else(|| RUNTIME_MISSING.into())
}

#[derive(Clone)]
struct View {
    controller: ICoreWebView2Controller,
    page: ICoreWebView2,
}

#[derive(Default)]
struct Tab {
    /// Whether its view was asked for; it arrives later.
    asked: bool,
    view: Option<View>,
    /// The address to load once the view is there.
    url: Option<String>,
}

struct Endpoint {
    /// Tells this web view's callbacks from those of an earlier one.
    serial: u64,
    commands: LinkCommands,
    events: LinkEvents,
    /// What each tab is doing, and what happens next.
    logic: Tabs,
    /// One per recipe.
    tabs: Vec<Tab>,
    /// Logins, site data and cache.
    profile: PathBuf,
    /// The companion window the pages are docked in, 0 until `Embed`.
    parent: isize,
    environment: Option<ICoreWebView2Environment>,
    /// The page area in physical pixels.
    size: [i32; 2],
    visible: bool,
    /// The user clicked beside the page, and not on it since: it may not take the keyboard.
    keyboard_is_ours: bool,
    /// The running timers, by the id Windows gave them.
    timers: Vec<(usize, TimerKind, usize)>,
    /// The running downloads by the logic's id, kept alive for their events.
    downloads: Vec<(u64, ICoreWebView2DownloadOperation)>,
    started: Instant,
    /// The link is closed; the next drain closes the views.
    failed: bool,
}

thread_local! {
    static ENDPOINT: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
}

/// Reads the endpoint `serial`; `None` once it quit or failed.
fn with<R>(serial: u64, f: impl FnOnce(&mut Endpoint) -> R) -> Option<R> {
    ENDPOINT.with_borrow_mut(|e| {
        e.as_mut()
            .filter(|e| e.serial == serial && !e.failed)
            .map(f)
    })
}

/// A new web view's link. The view itself is made when `Embed` is drained.
pub(crate) fn start(session: &Session, wake: impl Fn() + Send + Sync + 'static) -> Link {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    // One the app gave up on without a `Quit` it could read.
    stop();
    let (link, commands, events) = Link::pair(wake);
    let recipes = recipe::active(&session.libraries);
    let endpoint = Endpoint {
        serial: SERIAL.fetch_add(1, Ordering::Relaxed),
        commands,
        events,
        tabs: recipes.iter().map(|_| Tab::default()).collect(),
        logic: Tabs::new(recipes, Downloads::new(session.downloads())),
        profile: session.data_dir().join("webview2"),
        parent: 0,
        environment: None,
        size: [1, 1],
        visible: false,
        keyboard_is_ours: false,
        timers: Vec::new(),
        downloads: Vec::new(),
        started: Instant::now(),
        failed: false,
    };
    ENDPOINT.set(Some(endpoint));
    link
}

/// Closes every view, then the link: on `Quit`, after a failure and at the app's exit.
pub(crate) fn stop() {
    let Some(endpoint) = ENDPOINT.take() else {
        return;
    };
    // The next web view empties `.incoming` and counts from 0 again: none may still write there.
    for (_, download) in &endpoint.downloads {
        // SAFETY: a live download, on its own thread.
        if let Err(e) = unsafe { download.Cancel() } {
            eprintln!("[web] cancelling a download: {e}");
        }
    }
    for view in endpoint.tabs.iter().filter_map(|tab| tab.view.as_ref()) {
        close(&view.controller);
    }
    endpoint.events.close();
}

fn close(controller: &ICoreWebView2Controller) {
    // SAFETY: a live controller, on its own thread.
    if let Err(e) = unsafe { controller.Close() } {
        eprintln!("[web] closing a page: {e}");
    }
}

/// Carries out the queued commands. Once per root pass, before the app looks at the link: a
/// closed one drops the companion window, and the views must be closed by then.
pub(crate) fn drain() {
    let next = || {
        ENDPOINT.with_borrow(|e| {
            let e = e.as_ref().filter(|e| !e.failed)?;
            Some((e.serial, e.commands.try_next()?))
        })
    };
    while let Some((serial, command)) = next() {
        apply(serial, command);
    }
    if ENDPOINT.with_borrow(|e| e.as_ref().is_some_and(|e| e.failed)) {
        stop();
    }
}

fn apply(serial: u64, command: Command) {
    match command {
        Command::Embed { parent } => embed(serial, parent as isize),
        Command::Show(site) => act(serial, |logic, now| logic.show(&site, now)),
        Command::Size([w, h]) => {
            with(serial, |e| e.size = [w.max(1) as i32, h.max(1) as i32]);
            place(serial);
        }
        Command::Visible(visible) => {
            with(serial, |e| {
                e.visible = visible;
                // The companion may have moved into a new window since.
                if visible {
                    e.size = client_size(e.parent);
                }
            });
            place(serial);
        }
        Command::DownloadInto(folder) => {
            with(serial, |e| e.logic.download_into(folder));
        }
        Command::Back | Command::Forward | Command::Reload | Command::Home => {
            if let Some((tab, call)) = with(serial, |e| bar_call(&e.logic, &command)).flatten() {
                call_page(serial, tab, call);
            }
        }
        Command::Quit => stop(),
    }
}

/// What a bar button does to a page.
#[derive(Debug, PartialEq)]
enum PageCall {
    Back,
    Forward,
    Reload,
    Load(String),
}

/// What a bar's `command` does, and to which tab: only ever the one on show.
fn bar_call(logic: &Tabs, command: &Command) -> Option<(usize, PageCall)> {
    let tab = logic.visible()?;
    let call = match command {
        Command::Back => PageCall::Back,
        Command::Forward => PageCall::Forward,
        Command::Reload => PageCall::Reload,
        Command::Home => PageCall::Load(logic.recipe(tab).home.clone()),
        _ => return None,
    };
    Some((tab, call))
}

fn call_page(serial: u64, tab: usize, call: PageCall) {
    let page = with(serial, |e| Some(e.tabs[tab].view.as_ref()?.page.clone()));
    let Some(page) = page.flatten() else {
        return;
    };
    // SAFETY: a live page, on its own thread.
    let called = unsafe {
        match call {
            PageCall::Back => page.GoBack(),
            PageCall::Forward => page.GoForward(),
            PageCall::Reload => page.Reload(),
            PageCall::Load(url) => return load(serial, tab, url),
        }
    };
    note(serial, "a button of the bar", called);
}

/// The user clicked beside the page: the keyboard is our window's until a click on the page.
pub(crate) fn take_keyboard() {
    let parent = ENDPOINT.with_borrow_mut(|e| {
        let e = e.as_mut()?;
        e.keyboard_is_ours = true;
        Some(e.parent)
    });
    if let Some(parent) = parent {
        embedded_gui::focus_wrapper_of(parent);
    }
}

/// A page got the keyboard. A click on it gives it that; a page also takes it by itself, up to
/// a second after a click on the bar, and then hands it back.
fn page_got_keyboard(serial: u64) {
    let Some(parent) = with(serial, |e| e.parent) else {
        return;
    };
    // The mouse's place, not its button: a tap is over before this is called.
    let clicked = embedded_gui::mouse_is_over(parent);
    let ours = with(serial, |e| {
        e.keyboard_is_ours &= !clicked;
        e.keyboard_is_ours
    });
    if ours == Some(true) {
        embedded_gui::focus_wrapper_of(parent);
    }
}

/// Whether a key pressed in a page is the DAW's (Ctrl+Space, the transport), and what it queues:
/// its first press, never a repeat.
fn page_key(
    kind: COREWEBVIEW2_KEY_EVENT_KIND,
    key: u32,
    repeat: bool,
    modifiers: Modifiers,
) -> (bool, Option<GrabbedKey>) {
    let ours = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
        && key == u32::from(VK_SPACE)
        && modifiers.ctrl
        && !modifiers.alt
        && !modifiers.shift;
    let press = GrabbedKey {
        key: Key::Space,
        pressed: true,
        modifiers,
    };
    (ours, (ours && !repeat).then_some(press))
}

fn on_page_key(serial: u64, args: &ICoreWebView2AcceleratorKeyPressedEventArgs) -> ComResult<()> {
    let (mut kind, mut key) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0);
    let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
    // SAFETY: the event's arguments, live for its callback.
    unsafe {
        args.KeyEventKind(&mut kind)?;
        args.VirtualKey(&mut key)?;
        args.PhysicalKeyStatus(&mut status)?;
    }
    let modifiers = embedded_gui::modifiers_down();
    let (ours, press) = page_key(kind, key, status.WasKeyDown.as_bool(), modifiers);
    if let (Some(press), Some(parent)) = (press, with(serial, |e| e.parent)) {
        embedded_gui::queue_key(parent, press);
    }
    if ours {
        // SAFETY: as above.
        unsafe { args.SetHandled(true)? };
    }
    Ok(())
}

/// A link that wants a window of its own opens in the page it is on.
fn on_new_window(
    serial: u64,
    tab: usize,
    args: &ICoreWebView2NewWindowRequestedEventArgs,
) -> ComResult<()> {
    let mut url = PWSTR::null();
    // SAFETY: the event's arguments, live for its callback; `take_pwstr` frees the string.
    let url = unsafe {
        args.SetHandled(true)?;
        args.Uri(&mut url)?;
        take_pwstr(url)
    };
    // A script's empty window (`about:blank`) would only blank the page.
    if recipe::host_of(&url).is_some() {
        load(serial, tab, url);
    }
    Ok(())
}

/// Windows may call a timer up to a tick early, and `Tabs` counts by its own clock.
const TIMER_MARGIN_MS: u32 = 20;

/// Has `Tabs::timer` called once, in `ms`.
fn start_timer(serial: u64, kind: TimerKind, gen: usize, ms: u32) {
    // SAFETY: a timer of this thread, without a window; `on_timer` is of the type asked for.
    let id = unsafe {
        SetTimer(
            std::ptr::null_mut(),
            0,
            ms + TIMER_MARGIN_MS,
            Some(on_timer),
        )
    };
    if id == 0 {
        return note(
            serial,
            "starting a timer",
            Err(windows::core::Error::from_thread()),
        );
    }
    with(serial, |e| e.timers.push((id, kind, gen)));
}

unsafe extern "system" fn on_timer(
    _: windows_sys::Win32::Foundation::HWND,
    _message: u32,
    id: usize,
    _time: u32,
) {
    // SAFETY: stops this very timer, which would go on repeating.
    unsafe { KillTimer(std::ptr::null_mut(), id) };
    // One of an earlier web view finds no entry.
    let due = ENDPOINT.with_borrow_mut(|e| {
        let e = e.as_mut()?;
        let at = e.timers.iter().position(|timer| timer.0 == id)?;
        Some((e.serial, e.timers.swap_remove(at)))
    });
    if let Some((serial, (_, kind, gen))) = due {
        let _ = guarded(serial, "timer", || {
            act(serial, |logic, now| logic.timer(kind, gen, now));
        });
    }
}

/// The inside of the window `parent` in physical pixels.
fn client_size(parent: isize) -> [i32; 2] {
    let mut rect = windows_sys::Win32::Foundation::RECT::default();
    // SAFETY: writes the rect; a window that is gone is an error that leaves it empty.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(parent as _, &mut rect);
    }
    [rect.right.max(1), rect.bottom.max(1)]
}

/// Takes `parent` as the window to dock into and asks for the environment, which every tab
/// shares: a login holds in all of them.
fn embed(serial: u64, parent: isize) {
    let profile = with(serial, |e| {
        (e.parent == 0).then(|| {
            e.parent = parent;
            e.size = client_size(parent);
            e.profile.clone()
        })
    });
    let Some(profile) = profile.flatten() else {
        return;
    };
    let Some(runtime) = loader::find_runtime() else {
        return fail(serial, RUNTIME_MISSING);
    };
    let engine = format!("WebView2 {}", runtime.version);
    let arrived = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            guarded(serial, "environment", || match environment {
                Some(environment) => {
                    let shown = with(serial, |e| {
                        e.environment = Some(environment);
                        e.logic.visible()
                    });
                    emit(serial, Event::Ready { engine });
                    if let Some(tab) = shown.flatten() {
                        make_view(serial, tab);
                    }
                }
                None => fail(serial, &format!("no web environment: {result:?}")),
            })
        },
    ));
    // SAFETY: the handler is live and of the type asked for; winit runs this thread's messages.
    if let Err(e) = unsafe { loader::create_environment(&runtime, &profile, arrived.as_raw()) } {
        fail(serial, &format!("the WebView2 runtime did not start: {e}"));
    }
}

/// Tells the logic what happened, then performs what follows from it. `input` also gets the
/// clock in seconds.
fn act(serial: u64, input: impl FnOnce(&mut Tabs, f64) -> Vec<Action>) {
    let actions = with(serial, |e| {
        let now = e.started.elapsed().as_secs_f64();
        input(&mut e.logic, now)
    });
    for action in actions.unwrap_or_default() {
        match action {
            Action::Make { tab, url } => {
                load(serial, tab, url);
                make_view(serial, tab);
            }
            Action::Load { tab, url } => load(serial, tab, url),
            // Also makes the view: a tab made before the environment was there has none.
            Action::Raise(tab) => {
                make_view(serial, tab);
                place(serial);
            }
            Action::Report(tab) => {
                if let Some(facts) = page_facts(serial, tab) {
                    if let Some(event) = with(serial, |e| e.logic.page(tab, facts)) {
                        emit(serial, event);
                    }
                }
            }
            Action::Emit(event) => emit(serial, event),
            Action::Timer { kind, gen, ms } => start_timer(serial, kind, gen, ms),
            // W2: the watcher and the compact view.
            Action::Compact { .. } => {}
        }
    }
}

fn emit(serial: u64, event: Event) {
    if let Some(events) = with(serial, |e| e.events.clone()) {
        events.emit(event);
    }
}

/// Loads `url` in the tab, or keeps it for the view that is still to come.
fn load(serial: u64, tab: usize, url: String) {
    let page = with(serial, |e| {
        let tab = &mut e.tabs[tab];
        let page = tab.view.as_ref().map(|view| view.page.clone());
        if page.is_none() {
            tab.url = Some(url.clone());
        }
        page
    });
    if let Some(page) = page.flatten() {
        // SAFETY: a live page.
        let started = unsafe { page.Navigate(&HSTRING::from(url)) };
        note(serial, "loading a page", started);
    }
}

/// Asks for the tab's view, once, as soon as there is an environment to make it in.
fn make_view(serial: u64, tab: usize) {
    let ready = with(serial, |e| {
        let environment = e.environment.clone()?;
        let asked = std::mem::replace(&mut e.tabs[tab].asked, true);
        (!asked).then_some((environment, e.parent))
    });
    let Some((environment, parent)) = ready.flatten() else {
        return;
    };
    let arrived = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            guarded(serial, "controller", || match controller {
                Some(controller) => on_arrival(
                    serial,
                    controller,
                    |controller| {
                        if let Err(e) = keep_view(serial, tab, controller) {
                            fail(serial, &format!("setting up a page: {e}"));
                        }
                    },
                    |controller| close(&controller),
                ),
                None => fail(serial, &format!("no web page: {result:?}")),
            })
        },
    ));
    // SAFETY: the parent is the companion window, which outlives the link.
    let asked = unsafe { environment.CreateCoreWebView2Controller(HWND(parent as _), &arrived) };
    if let Err(e) = asked {
        fail(serial, &format!("no web page: {e}"));
    }
}

/// Hands a controller that arrived to `keep`, or to `close` when its web view quit meanwhile.
fn on_arrival<C>(serial: u64, controller: C, keep: impl FnOnce(C), close: impl FnOnce(C)) {
    match with(serial, |_| ()) {
        Some(()) => keep(controller),
        None => close(controller),
    }
}

/// Puts a new view in its tab, where the page area is now, and loads the tab's address.
fn keep_view(serial: u64, tab: usize, controller: ICoreWebView2Controller) -> ComResult<()> {
    // SAFETY: a live controller, on its own thread.
    let page = unsafe { controller.CoreWebView2()? };
    // A file dropped on the page would replace it. An old runtime has no such switch.
    let drops = controller
        .cast::<ICoreWebView2Controller4>()
        // SAFETY: as above.
        .and_then(|controller| unsafe { controller.SetAllowExternalDrop(false) });
    note(serial, "refusing dropped files", drops);
    let view = View {
        controller: controller.clone(),
        page: page.clone(),
    };
    let url = with(serial, |e| {
        e.tabs[tab].view = Some(view);
        e.tabs[tab].url.take()
    });
    listen(serial, tab, &controller, &page)?;
    place(serial);
    if let Some(url) = url.flatten() {
        load(serial, tab, url);
    }
    Ok(())
}

/// A page starts a download: it goes where `Tabs` plans it, without WebView2's own dialog. One
/// that cannot be placed is cancelled, never left to WebView2's own folder.
fn on_download(serial: u64, tab: usize, args: &ICoreWebView2DownloadStartingEventArgs) {
    let mut path = PWSTR::null();
    // SAFETY: the event's arguments, live for its callback; `take_pwstr` frees the string, and
    // takes a null one.
    let suggested = unsafe {
        let read = args
            .SetHandled(true)
            .and_then(|()| args.ResultFilePath(&mut path));
        note(serial, "reading a download", read);
        PathBuf::from(take_pwstr(path))
    };
    let suggested = suggested.file_name().unwrap_or_default().to_string_lossy();
    let cancel = |actions: Vec<Action>| {
        act(serial, |_, _| actions);
        // SAFETY: as above.
        note(serial, "cancelling a download", unsafe {
            args.SetCancel(true)
        });
    };
    let planned = with(serial, |e| e.logic.download_starting(Some(tab), &suggested));
    let (id, incoming, started) = match planned.unwrap_or(Err(Vec::new())) {
        Ok(planned) => planned,
        Err(actions) => return cancel(actions),
    };
    match follow_download(serial, id, args, &incoming) {
        Ok(download) => {
            with(serial, |e| e.downloads.push((id, download)));
            act(serial, |_, _| started);
        }
        Err(e) => {
            note(serial, "placing a download", Err(e));
            let failed = with(serial, |e| {
                e.logic.failed(id, "cannot name the download's file")
            });
            cancel(failed.unwrap_or_default());
        }
    }
}

/// Has the download written to `incoming` and its news handed to the logic as download `id`.
fn follow_download(
    serial: u64,
    id: u64,
    args: &ICoreWebView2DownloadStartingEventArgs,
    incoming: &Path,
) -> ComResult<ICoreWebView2DownloadOperation> {
    let received = BytesReceivedChangedEventHandler::create(Box::new(move |download, _| {
        guarded(serial, "download data", || {
            let told = download.map_or(Ok(()), |d| on_download_data(serial, id, &d));
            note(serial, "following a download", told);
        })
    }));
    let state = StateChangedEventHandler::create(Box::new(move |download, _| {
        guarded(serial, "download state", || {
            let told = download.map_or(Ok(()), |d| on_download_state(serial, id, &d));
            note(serial, "ending a download", told);
        })
    }));
    // Never removed: the handlers go with the download.
    let mut token = 0;
    // SAFETY: the event's live arguments and download, and handlers of the types asked for.
    unsafe {
        let download = args.DownloadOperation()?;
        download.add_BytesReceivedChanged(&received, &mut token)?;
        download.add_StateChanged(&state, &mut token)?;
        args.SetResultFilePath(&HSTRING::from(incoming))?;
        Ok(download)
    }
}

fn on_download_data(
    serial: u64,
    id: u64,
    download: &ICoreWebView2DownloadOperation,
) -> ComResult<()> {
    let (mut received, mut total) = (0, 0);
    // SAFETY: a live download, during its own event.
    unsafe {
        download.BytesReceived(&mut received)?;
        download.TotalBytesToReceive(&mut total)?;
    }
    act(serial, |logic, _| {
        logic.progress(id, received.max(0) as u64, known_size(total))
    });
    Ok(())
}

/// WebView2's total size of a download, which is 0 or less while it is unknown.
fn known_size(total: i64) -> Option<u64> {
    u64::try_from(total).ok().filter(|total| *total > 0)
}

fn on_download_state(
    serial: u64,
    id: u64,
    download: &ICoreWebView2DownloadOperation,
) -> ComResult<()> {
    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
    // SAFETY: a live download, during its own event.
    unsafe { download.State(&mut state)? };
    act(serial, |logic, _| download_state(logic, id, state));
    if state != COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        // Handed out of the borrow, so it is let go after it.
        with(serial, |e| {
            let at = e.downloads.iter().position(|d| d.0 == id)?;
            Some(e.downloads.swap_remove(at))
        });
    }
    Ok(())
}

/// What a download's new state means to the logic.
fn download_state(logic: &mut Tabs, id: u64, state: COREWEBVIEW2_DOWNLOAD_STATE) -> Vec<Action> {
    match state {
        COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => logic.finished(id),
        COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => logic.failed(id, "interrupted"),
        _ => Vec::new(),
    }
}

/// The page's events, handed to the logic, and its keys and focus.
fn listen(
    serial: u64,
    tab: usize,
    controller: &ICoreWebView2Controller,
    page: &ICoreWebView2,
) -> ComResult<()> {
    let changed = move || {
        act(serial, |_, _| vec![Action::Report(tab)]);
    };
    let started = NavigationStartingEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "load start", || {
            with(serial, |e| e.logic.load_started(tab));
        })
    }));
    let finished = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "load end", || {
            if let Some(facts) = page_facts(serial, tab) {
                act(serial, |logic, now| logic.load_finished(tab, facts, now));
            }
        })
    }));
    let title = DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "title change", changed)
    }));
    let source = SourceChangedEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "address change", changed)
    }));
    let history = HistoryChangedEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "history change", changed)
    }));
    let new_window = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        guarded(serial, "new window", || {
            let opened = args.map_or(Ok(()), |args| on_new_window(serial, tab, &args));
            note(serial, "opening a link", opened);
        })
    }));
    let key = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        guarded(serial, "key", || {
            let taken = args.map_or(Ok(()), |args| on_page_key(serial, &args));
            note(serial, "reading a key", taken);
        })
    }));
    let focus = FocusChangedEventHandler::create(Box::new(move |_, _| {
        guarded(serial, "focus", || page_got_keyboard(serial))
    }));
    let download = DownloadStartingEventHandler::create(Box::new(move |_, args| {
        guarded(serial, "download start", || {
            if let Some(args) = args {
                on_download(serial, tab, &args);
            }
        })
    }));
    // Never removed: the handlers go with the page.
    let mut token = 0;
    // SAFETY: a live page and handlers of the types asked for.
    unsafe {
        page.add_NavigationStarting(&started, &mut token)?;
        page.add_NavigationCompleted(&finished, &mut token)?;
        page.add_DocumentTitleChanged(&title, &mut token)?;
        page.add_SourceChanged(&source, &mut token)?;
        page.add_HistoryChanged(&history, &mut token)?;
        page.add_NewWindowRequested(&new_window, &mut token)?;
        page.cast::<ICoreWebView2_4>()?
            .add_DownloadStarting(&download, &mut token)?;
        controller.add_AcceleratorKeyPressed(&key, &mut token)?;
        controller.add_GotFocus(&focus, &mut token)
    }
}

/// What the tab's page says of itself; `None` while it has no view.
fn page_facts(serial: u64, tab: usize) -> Option<PageFacts> {
    let page = with(serial, |e| Some(e.tabs[tab].view.as_ref()?.page.clone())).flatten()?;
    let (mut url, mut title) = (PWSTR::null(), PWSTR::null());
    let (mut back, mut forward) = (BOOL(0), BOOL(0));
    // SAFETY: a live page; `take_pwstr` frees the strings it filled in, and takes a null one.
    unsafe {
        let read = page
            .Source(&mut url)
            .and_then(|()| page.DocumentTitle(&mut title))
            .and_then(|()| page.CanGoBack(&mut back))
            .and_then(|()| page.CanGoForward(&mut forward));
        note(serial, "reading a page", read);
    }
    Some(PageFacts {
        url: take_pwstr(url),
        title: take_pwstr(title),
        can_back: back.as_bool(),
        can_forward: forward.as_bool(),
    })
}

/// Fits every view to the page area and shows the one on show, if the page area is.
fn place(serial: u64) {
    let placed = with(serial, |e| {
        let shown = e.logic.visible().filter(|_| e.visible);
        let views = e.tabs.iter().enumerate();
        let views = views.filter_map(|(i, t)| Some((t.view.clone()?.controller, shown == Some(i))));
        (views.collect::<Vec<_>>(), e.size)
    });
    let Some((views, [right, bottom])) = placed else {
        return;
    };
    let bounds = RECT {
        left: 0,
        top: 0,
        right,
        bottom,
    };
    for (controller, shown) in views {
        // A new view starts visible and without a size: a preloaded one must be hidden before it
        // gets one, or it flashes over the page on show.
        // SAFETY: a live controller, on its own thread.
        let placed = unsafe {
            controller
                .SetIsVisible(shown)
                .and_then(|()| controller.SetBounds(bounds))
                .and_then(|()| controller.NotifyParentWindowPositionChanged())
        };
        note(serial, "placing a page", placed);
    }
}

/// A failed call the web view can live with: a line for the Settings tab.
fn note(serial: u64, what: &str, result: ComResult<()>) {
    if let Err(e) = result {
        if let Some(events) = with(serial, |e| e.events.clone()) {
            events.log(&format!("[web] {what}: {e}"));
        }
    }
}

/// The web view cannot go on: `why` goes to the Settings tab, the link closes now and the next
/// drain closes the views (a view must not be closed from inside its own callback).
fn fail(serial: u64, why: &str) {
    let events = with(serial, |e| {
        e.failed = true;
        e.events.clone()
    });
    if let Some(events) = events {
        events.log(&format!("[web] {why}"));
        events.close();
    }
}

/// Runs a callback's `f`: a panic must neither unwind into WebView2 nor end the app, so it ends
/// this web view. Always `Ok`, the callback's own answer: WebView2 does nothing with an error.
fn guarded(serial: u64, what: &str, f: impl FnOnce()) -> ComResult<()> {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        fail(serial, &format!("panic in {what}"));
    }
    Ok(())
}
