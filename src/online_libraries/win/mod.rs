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
    ICoreWebView2ExecuteScriptCompletedHandler, ICoreWebView2NewWindowRequestedEventArgs,
    ICoreWebView2ProcessFailedEventArgs, ICoreWebView2ProcessFailedEventArgs2,
    ICoreWebView2WebMessageReceivedEventArgs, ICoreWebView2_4, COREWEBVIEW2_DOWNLOAD_STATE,
    COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS, COREWEBVIEW2_KEY_EVENT_KIND,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_REASON,
    COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
};
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler,
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, BytesReceivedChangedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler,
    StateChangedEventHandler, WebMessageReceivedEventHandler,
};
use windows::core::{Interface as _, Result as ComResult, BOOL, HSTRING, PWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SPACE;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::child::Session;
use super::downloads::Downloads;
use super::protocol::{Command, Event};
use super::recipe::{self, Recipe};
use super::sign_in::{self, Report};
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
    /// Whether its page may load: our scripts are in place.
    scripted: bool,
    /// The address to load once it may.
    url: Option<String>,
    compact: Compact,
}

/// A tab's compact stylesheet.
#[derive(Default)]
struct Compact {
    wanted: bool,
    script: CompactScript,
}

/// The script that puts the stylesheet into every new document.
#[derive(Default)]
enum CompactScript {
    #[default]
    None,
    /// Asked for; WebView2 says its id later, and it can only be taken out by that.
    Asked,
    Added(String),
}

#[derive(Debug, PartialEq)]
enum CompactStep {
    Add,
    Remove(String),
}

impl Compact {
    /// What makes the script follow `wanted`. Nothing while its id is on the way: to be asked
    /// again once that is there.
    fn next(&mut self) -> Option<CompactStep> {
        match (self.wanted, std::mem::take(&mut self.script)) {
            (true, CompactScript::None) => {
                self.script = CompactScript::Asked;
                Some(CompactStep::Add)
            }
            (false, CompactScript::Added(id)) => Some(CompactStep::Remove(id)),
            (_, script) => {
                self.script = script;
                None
            }
        }
    }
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
            press_bar(serial, &command)
        }
        Command::Quit => stop(),
    }
}

/// Carries out a bar button's `command` on the page on show.
fn press_bar(serial: u64, command: &Command) {
    let shown = with(serial, |e| {
        let tab = e.logic.visible()?;
        let page = e.tabs[tab].view.as_ref()?.page.clone();
        Some((page, e.logic.recipe(tab).home.clone()))
    });
    let Some((page, home)) = shown.flatten() else {
        return;
    };
    // SAFETY: a live page, on its own thread.
    let called = unsafe {
        match command {
            Command::Back => page.GoBack(),
            Command::Forward => page.GoForward(),
            Command::Reload => page.Reload(),
            _ => page.Navigate(&HSTRING::from(home)),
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
    let (mut url, mut clicked) = (PWSTR::null(), BOOL(0));
    // SAFETY: the event's arguments, live for its callback; `take_pwstr` frees the string.
    let url = unsafe {
        args.SetHandled(true)?;
        args.IsUserInitiated(&mut clicked)?;
        args.Uri(&mut url)?;
        take_pwstr(url)
    };
    // A script's own pop-up opens nothing; an empty window (`about:blank`) would only blank
    // the page.
    if clicked.as_bool() && recipe::host_of(&url).is_some() {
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
            Action::Compact { tab, on } => {
                with(serial, |e| e.tabs[tab].compact.wanted = on);
                apply_compact(serial, tab);
            }
        }
    }
}

/// Puts the compact stylesheet in the tab's page and all that follow, or takes it out, as wanted.
fn apply_compact(serial: u64, tab: usize) {
    let next = with(serial, |e| {
        let page = e.tabs[tab].view.as_ref()?.page.clone();
        let step = e.tabs[tab].compact.next()?;
        Some((page, step, e.logic.recipe(tab).compact_sheet()))
    });
    let Some((page, step, css)) = next.flatten() else {
        return;
    };
    let done = match step {
        CompactStep::Add => {
            let script = compact_script(&css);
            add_script(serial, &page, &script, move |id| {
                let Some(id) = id else { return };
                with(serial, |e| {
                    e.tabs[tab].compact.script = CompactScript::Added(id)
                });
                // It may have been switched off since.
                apply_compact(serial, tab);
            })
            .and_then(|()| run_script(&page, &script))
        }
        CompactStep::Remove(id) => {
            // SAFETY: a live page, on its own thread.
            unsafe { page.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id)) }
                .and_then(|()| run_script(&page, &format!("{COMPACT_ELEMENT}?.remove()")))
        }
    };
    note(serial, "the compact view", done);
}

/// Has `script` run at the start of every new document of `page`, its iframes included. `then`
/// gets the script's id, or `None` when it was refused.
fn add_script(
    serial: u64,
    page: &ICoreWebView2,
    script: &str,
    then: impl FnOnce(Option<String>) + 'static,
) -> ComResult<()> {
    let added =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |result, id| {
            guarded(serial, "script", || {
                let id = result.is_ok().then_some(id);
                note(serial, "adding a script", result);
                then(id);
            })
        }));
    // SAFETY: a live page and a handler of the type asked for.
    unsafe { page.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &added) }
}

/// Runs `script` in the document `page` shows now.
fn run_script(page: &ICoreWebView2, script: &str) -> ComResult<()> {
    let unheard = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
    // SAFETY: a live page; WebView2 takes no handler for an answer nobody reads.
    unsafe { page.ExecuteScript(&HSTRING::from(script), unheard) }
}

/// The compact stylesheet's element in a page.
const COMPACT_ELEMENT: &str = "document.getElementById('slimphonic-compact')";

/// Puts `css` into the document it runs in, once. A new document has no element to hold it yet;
/// when it is complete, ours goes last, to win from the page's own rules.
fn compact_script(css: &str) -> String {
    let css = serde_json::Value::from(css);
    format!(
        r#"(() => {{
  if (window !== window.top || {COMPACT_ELEMENT}) return;
  const style = document.createElement('style');
  style.id = 'slimphonic-compact';
  style.textContent = {css};
  const put = () => document.documentElement?.append(style);
  put();
  if (!style.isConnected)
    new MutationObserver((_, waiting) => {{ put(); if (style.isConnected) waiting.disconnect(); }})
      .observe(document, {{ childList: true }});
  document.addEventListener('DOMContentLoaded', () => {{ if (style.isConnected) put(); }});
}})();"#
    )
}

/// The sign-in watcher and the recipe's fix-up script, run once a page's document is there and
/// never in an iframe; `None` for a library with neither.
fn page_script(recipe: &Recipe) -> Option<String> {
    let watch = recipe
        .watches_sign_in()
        .then(|| sign_in::watch_script(recipe, "window.chrome.webview.postMessage"));
    if watch.is_none() && recipe.fixups_js.is_none() {
        return None;
    }
    let (watch, fixups) = (watch.unwrap_or_default(), recipe.fixups_js.unwrap_or(""));
    Some(format!(
        "if (window === window.top) document.addEventListener('DOMContentLoaded', () => {{\n\
         {watch}\n{fixups}\n}});"
    ))
}

/// The longest watcher message read: a page's address and four yes-or-nos.
const MAX_REPORT_BYTES: usize = 4096;

/// The watcher's report in a `message` from the document at `source`. Our script shares the
/// page's JavaScript world, so the site itself could forge one: that gains it our compact
/// stylesheet and its own login and home page loaded, once each. Another site may only speak of
/// itself, which switches the compact view off.
fn accept_report(recipe: &Recipe, source: &str, message: &str) -> Option<Report> {
    if message.len() > MAX_REPORT_BYTES {
        return None;
    }
    let report: Report = serde_json::from_str(message).ok()?;
    (recipe.owns(source) || !recipe.owns(&report.url)).then_some(report)
}

fn on_message(
    serial: u64,
    tab: usize,
    args: &ICoreWebView2WebMessageReceivedEventArgs,
) -> ComResult<()> {
    let (mut source, mut message) = (PWSTR::null(), PWSTR::null());
    // SAFETY: the event's arguments, live for its callback; `take_pwstr` frees the strings.
    let (source, message) = unsafe {
        args.Source(&mut source)?;
        let source = take_pwstr(source);
        // Not a text: a message of the page's own.
        if args.TryGetWebMessageAsString(&mut message).is_err() {
            return Ok(());
        }
        (source, take_pwstr(message))
    };
    let report = with(serial, |e| {
        accept_report(e.logic.recipe(tab), &source, &message)
    });
    if let Some(report) = report.flatten() {
        act(serial, |logic, _| logic.report(tab, &report));
    }
    Ok(())
}

/// Why the tab's page is gone, in the words Linux uses; `None` when it is not. WebView2 starts
/// its helper processes again itself, and a page that hangs may go on.
fn gone_because(
    kind: COREWEBVIEW2_PROCESS_FAILED_KIND,
    reason: COREWEBVIEW2_PROCESS_FAILED_REASON,
) -> Option<&'static str> {
    match (kind, reason) {
        (
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
        ) => Some("it ran out of memory"),
        (COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, _) => Some("it crashed"),
        _ => None,
    }
}

fn on_process_failed(
    serial: u64,
    tab: usize,
    args: &ICoreWebView2ProcessFailedEventArgs,
) -> ComResult<()> {
    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
    let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
    // SAFETY: the event's arguments, live for its callback.
    unsafe {
        args.ProcessFailedKind(&mut kind)?;
        // An old runtime gives no reason.
        if let Ok(args) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
            args.Reason(&mut reason)?;
        }
    }
    // Every page went with it, and Reload brings none back.
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
        fail(serial, "the browser process ended");
    } else if let Some(why) = gone_because(kind, reason) {
        act(serial, |logic, _| logic.crashed(tab, why));
    }
    Ok(())
}

fn emit(serial: u64, event: Event) {
    if let Some(events) = with(serial, |e| e.events.clone()) {
        events.emit(event);
    }
}

/// Loads `url` in the tab, or keeps it until the view and our scripts are there.
fn load(serial: u64, tab: usize, url: String) {
    let page = with(serial, |e| {
        let tab = &mut e.tabs[tab];
        let view = tab.view.as_ref().filter(|_| tab.scripted);
        let page = view.map(|view| view.page.clone());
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

/// Puts a new view in its tab, where the page area is now, and loads the tab's address once our
/// scripts are in place: they miss a document that was there before them.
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
    let script = with(serial, |e| {
        e.tabs[tab].view = Some(view);
        page_script(e.logic.recipe(tab))
    });
    listen(serial, tab, &controller, &page)?;
    place(serial);
    let begin = move || {
        let url = with(serial, |e| {
            e.tabs[tab].scripted = true;
            e.tabs[tab].url.take()
        });
        if let Some(url) = url.flatten() {
            load(serial, tab, url);
        }
    };
    match script.flatten() {
        // Without the script the page still shows, in full.
        Some(script) => add_script(serial, &page, &script, move |_| begin()),
        None => {
            begin();
            Ok(())
        }
    }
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
    let mut url = PWSTR::null();
    // SAFETY: as above.
    let url = unsafe {
        let read = args.DownloadOperation().and_then(|d| d.Uri(&mut url));
        note(serial, "reading a download's address", read);
        take_pwstr(url)
    };
    let planned = with(serial, |e| {
        e.logic.download_starting(Some(tab), &suggested, &url)
    });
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
        let ended = with(serial, |e| {
            let at = e.downloads.iter().position(|d| d.0 == id)?;
            Some(e.downloads.swap_remove(at))
        });
        // A failure is final: WebView2 may not resume it with nobody following. The news of
        // this cancel finds no download `id` any more.
        if ended.flatten().is_some() && state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
            // SAFETY: as above.
            unsafe { download.Cancel()? };
        }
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
    let message = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        guarded(serial, "page message", || {
            let read = args.map_or(Ok(()), |args| on_message(serial, tab, &args));
            note(serial, "reading a page's message", read);
        })
    }));
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        guarded(serial, "process failure", || {
            let told = args.map_or(Ok(()), |args| on_process_failed(serial, tab, &args));
            note(serial, "reading a process failure", told);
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
        page.add_WebMessageReceived(&message, &mut token)?;
        page.add_ProcessFailed(&failed, &mut token)?;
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
