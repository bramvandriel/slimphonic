//! Online libraries, session side: the web child's process and its pipes, what it reports,
//! the window's hide-and-destroy clock and the folders downloads land in. The child is our
//! own binary (`online_libraries::child`); this side never loads GTK. Writing to the child
//! never blocks the GUI (a writer thread with a bounded queue), reading never trusts it (a
//! line limit, and a reported file is believed only inside its service's folder).
//! Plan: `plans/20261029.OnlineLibraries.md`, sections 7.5, 7.6 and 9.

use crate::one_shot::{JobPoll, OneShot};
use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::lock::LockIgnorePoison;
use crate::online_libraries::child::{self, ChildArgs, LibsReport, Session, CHILD_ENV};
use crate::online_libraries::names::{self, download_kind, path_is_inside, DownloadKind};
use crate::online_libraries::protocol::{
    parse_event, read_line_bounded, to_line, Command, Event, Line, Page,
};
use crate::online_libraries::recipe::{self, OnlineLibrarySettings, Recipe, UserLibrary};
use crate::online_libraries::INCOMING_DIR;
use crate::online_libraries::{default_data_dir, default_download_root};
use crate::web_catalog::tools;

/// How long the hidden window keeps its web child (Bram, D8: a WebKit restart costs a page
/// reload, so much longer than a plugin GUI's 60 s).
pub(crate) const ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS: f64 = 15.0 * 60.0;
/// How long a child asked to quit gets before it is killed.
const QUIT_GRACE: Duration = Duration::from_secs(2);
/// The stderr lines the Settings tab shows.
const STDERR_LINES: usize = 50;
/// Commands waiting for a child that does not read them; beyond this it is unresponsive.
const COMMAND_QUEUE: usize = 64;

/// What the app should do about the child's news, collected by `poll`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Notice {
    /// A Status bar line.
    Status(String),
    /// A file is ready in its service's folder.
    Downloaded { site: String, path: PathBuf },
    /// A sound downloaded for the project: it joins the project's samples, and the next
    /// save moves it into `samples/` under the name it has there.
    ForProject { path: PathBuf },
}

/// The app's end of the link to one web view.
pub(crate) struct Link {
    events: Receiver<Event>,
    commands: SyncSender<Command>,
    /// The child's stdout ended: it exited or crashed.
    closed: Arc<AtomicBool>,
    /// The command queue overflowed: the child stopped reading.
    unresponsive: Arc<AtomicBool>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    /// The newest size not yet written; sizes coalesce, only the last one matters.
    size: Arc<Mutex<Option<[u32; 2]>>>,
    /// Brings the root pass, which drains the commands where the web view lives in our process.
    #[cfg(windows)]
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// The web view's command end, kept for as long as the link should stay open: once it is
/// dropped, the next `Link::send` marks the link closed.
pub(crate) struct LinkCommands {
    commands: Receiver<Command>,
    size: Arc<Mutex<Option<[u32; 2]>>>,
}

impl LinkCommands {
    /// The next command, waiting for it; `None` once the link is gone.
    pub(crate) fn wait(&self) -> Option<Command> {
        self.commands.recv().ok().map(|c| self.with_newest_size(c))
    }

    /// The next command if one is queued.
    #[cfg_attr(not(test), allow(dead_code))] // for an in-process web view, which cannot wait
    pub(crate) fn try_next(&self) -> Option<Command> {
        let command = self.commands.try_recv().ok()?;
        Some(self.with_newest_size(command))
    }

    /// A queued size stands for whatever size is newest by now.
    fn with_newest_size(&self, command: Command) -> Command {
        match command {
            Command::Size(old) => {
                Command::Size(self.size.lock_ignore_poison().take().unwrap_or(old))
            }
            other => other,
        }
    }
}

/// The web view's event end; `close` says the view is gone.
#[derive(Clone)]
pub(crate) struct LinkEvents {
    events: Sender<Event>,
    closed: Arc<AtomicBool>,
    log: Arc<Mutex<VecDeque<String>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl LinkEvents {
    /// Sends `event` and wakes the app; false once the link is gone.
    pub(crate) fn emit(&self, event: Event) -> bool {
        let sent = self.events.send(event).is_ok();
        if sent {
            (self.wake)();
        }
        sent
    }

    /// Keeps `line` for the Settings tab, the oldest line making room.
    pub(crate) fn log(&self, line: &str) {
        let mut log = self.log.lock_ignore_poison();
        if log.len() == STDERR_LINES {
            log.pop_front();
        }
        log.push_back(crate::online_libraries::protocol::cut(line, 400));
    }

    /// The web view is gone.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        (self.wake)();
    }
}

impl Link {
    /// A link over a child process's pipes, with a thread for each. Generic over the streams
    /// so tests can talk to it through in-process pipes.
    pub(crate) fn new(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Link {
        let (link, commands, events) = Link::pair(wake);

        let log = events.clone();
        spawn_thread("online-read", move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_line_bounded(&mut reader) {
                    Ok(Line::Text(line)) => {
                        if parse_event(&line).is_some_and(|event| !events.emit(event)) {
                            return;
                        }
                    }
                    Ok(Line::TooLong | Line::NotText) => {}
                    Ok(Line::Eof) | Err(_) => break,
                }
            }
            events.close();
        });

        spawn_thread("online-stderr", move || {
            let mut reader = BufReader::new(stderr);
            while let Ok(line) = read_line_bounded(&mut reader) {
                match line {
                    Line::Text(text) => log.log(&text),
                    Line::TooLong | Line::NotText => {}
                    Line::Eof => break,
                }
            }
        });

        spawn_thread("online-write", move || {
            let mut stdin = stdin;
            while let Some(command) = commands.wait() {
                let written = stdin
                    .write_all(to_line(&command).as_bytes())
                    .and_then(|()| stdin.flush());
                // After `Quit` the link stays open until the child's stdout ends.
                if written.is_err() || command == Command::Quit {
                    return;
                }
            }
        });

        link
    }

    /// A link and the two parts its web view works with, over channels alone.
    pub(crate) fn pair(
        wake: impl Fn() + Send + Sync + 'static,
    ) -> (Link, LinkCommands, LinkEvents) {
        let (event_tx, events) = mpsc::channel();
        let (commands, command_rx) = mpsc::sync_channel(COMMAND_QUEUE);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let link = Link {
            #[cfg(windows)]
            wake: wake.clone(),
            events,
            commands,
            closed: Arc::default(),
            unresponsive: Arc::default(),
            stderr: Arc::default(),
            size: Arc::default(),
        };
        let far_commands = LinkCommands {
            commands: command_rx,
            size: link.size.clone(),
        };
        let far_events = LinkEvents {
            events: event_tx,
            closed: link.closed.clone(),
            log: link.stderr.clone(),
            wake,
        };
        (link, far_commands, far_events)
    }

    /// Queues `command` without waiting; a full queue marks the child unresponsive.
    pub(crate) fn send(&self, command: Command) {
        if let Command::Size(size) = command {
            // Only the first of several queued sizes needs a slot; it writes the newest.
            if self.size.lock_ignore_poison().replace(size).is_some() {
                return;
            }
        }
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.unresponsive.store(true, Ordering::Release),
            Err(TrySendError::Disconnected(_)) => self.closed.store(true, Ordering::Release),
        }
        #[cfg(windows)]
        (self.wake)();
    }

    pub(crate) fn try_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(crate) fn is_unresponsive(&self) -> bool {
        self.unresponsive.load(Ordering::Acquire)
    }

    pub(crate) fn stderr_lines(&self) -> Vec<String> {
        self.stderr.lock_ignore_poison().iter().cloned().collect()
    }
}

fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) {
    let root = crate::settings::inherit_test_root();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            root.apply();
            f()
        })
        .expect("spawning an online-libraries thread");
}

/// A transfer stays on the status line at least this long from its start: a small file
/// arrives within a frame or two and would otherwise never be seen.
pub(crate) const MIN_SHOW_SECS: f64 = 1.5;
/// An arrived transfer's row stays (full) this long after it arrived, so parallel downloads
/// stay readable; the row then leaves and the line shrinks.
pub(crate) const SHOW_AFTER_ARRIVAL_SECS: f64 = 4.0;

/// A download the child is running (or just finished), for the window's status line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Transfer {
    pub(crate) site: String,
    pub(crate) name: String,
    /// The address it comes from, for a pack's `source.json`.
    pub(crate) url: String,
    /// Bytes so far, from the child's progress lines; 0 until the first.
    pub(crate) received: u64,
    /// The response's length, when it has one.
    pub(crate) total: Option<u64>,
    /// `OnlineLibraries::now` at the start.
    pub(crate) started_at: f64,
    /// When it arrived; it then shows as full until `SHOW_AFTER_ARRIVAL_SECS` have passed.
    pub(crate) finished_at: Option<f64>,
    /// Where it was headed when it started: the "Download to" toggle may change mid-transfer.
    pub(crate) to_project: bool,
}

impl Transfer {
    /// How full the bar is: 1 once arrived, the share received when the length is known,
    /// `None` while it is not (the bar sweeps).
    pub(crate) fn fraction(&self) -> Option<f32> {
        if self.finished_at.is_some() {
            return Some(1.0);
        }
        self.total
            .map(|t| (self.received as f64 / t as f64).clamp(0.0, 1.0) as f32)
    }

    /// The size the status line shows: the length when known, else what arrived so far;
    /// nothing before the first byte.
    pub(crate) fn size_text(&self) -> Option<String> {
        self.total
            .or((self.received > 0).then_some(self.received))
            .map(format_size)
    }
}

/// `850 KB`, `1.2 MB`, `3 B`: decimal units, one decimal from MB up.
pub(crate) fn format_size(bytes: u64) -> String {
    const KB: f64 = 1000.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else if b < KB * KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else {
        format!("{:.1} GB", b / (KB * KB * KB))
    }
}

/// The running child: its link and, for a real process, the process.
struct WebChild {
    link: Link,
    process: Option<tools::LongLivedChild>,
    quit_at: Option<Instant>,
    /// The last `Command::Visible` sent.
    visible: bool,
}

/// The Online libraries' whole session state.
pub(crate) struct OnlineLibraries {
    pub(crate) recipes: Vec<Recipe>,
    /// The window is open (`EditorWindow::OnlineLibraries`).
    pub(crate) show: bool,
    /// When the window was last hidden; the child goes after
    /// `ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS` (never while downloading).
    pub(crate) hidden_since: Option<f64>,
    /// The tab on show, an index into `recipes`.
    pub(crate) tab: usize,
    /// Each tab's last page, as the child reported it.
    pub(crate) pages: Vec<Option<Page>>,
    pub(crate) download_root: PathBuf,
    data_dir: PathBuf,
    pub(crate) sandbox: bool,
    child: Option<WebChild>,
    pub(crate) engine: Option<String>,
    pub(crate) downloads_active: u32,
    /// The downloads running, oldest first, for the window's status line.
    pub(crate) transfers: Vec<Transfer>,
    /// The app's clock in seconds (`ui_time`), set each frame before `poll`; the transfers'
    /// show time runs on it.
    pub(crate) now: f64,
    /// The last line about a download (arrived, unpacking, failed), kept for the window's
    /// status line while nothing runs.
    pub(crate) last_line: Option<String>,
    /// The check-libs answer, asked once per session: the WebKit version, or why not.
    libs: Option<Result<String, String>>,
    /// The data folder's lock while this app's child uses it.
    lock: Option<std::fs::File>,
    /// Sites whose changed page was already reported this session.
    mismatch_told: HashSet<String>,
    /// The child stopped by itself (crash or exit): shown in the window until a respawn.
    pub(crate) stopped: Option<String>,
    /// Stderr of the last child, kept for the Settings tab after it stopped.
    last_stderr: Vec<String>,
    /// The Settings tab is on show instead of a service's page.
    pub(crate) settings_tab: bool,
    /// The companion X11 window the child's page is docked in, made by the window's first
    /// draw (`effects_ui::draw_native_gui_or_fallback`) and dropped with the child.
    pub(crate) embedded: Option<crate::embedded_gui::EmbeddedPluginGui>,
    /// `draw_native_gui_or_fallback`'s hidden clock for the companion.
    pub(crate) embedded_hidden_since: Option<f64>,
    /// The page area's size in physical pixels the user last gave the window this session;
    /// a new child opens at it, the first one at the default (plan section 9).
    pub(crate) content_size: Option<(u32, u32)>,
    /// Each service folder's open subfolders in the Samples tab (unpacked packs).
    pub(crate) expanded: Vec<HashSet<PathBuf>>,
    /// A service row the Samples tab opens next frame, to show a file that just arrived.
    pub(crate) reveal: Option<usize>,
    /// Packs being unpacked, by service.
    unpacks: Vec<(String, OneShot<Result<PathBuf, String>>)>,
    /// Single sounds go to the project (Bram, 2026-10-30: the default) rather than the
    /// service's folder; the bar's "To: Project | Library" toggle.
    pub(crate) to_project: bool,
    /// Where a sound downloaded for the project waits until the project is saved: the
    /// save moves it into `samples/` under the name it has in the Project list.
    pub(crate) project_staging: PathBuf,
    /// Which libraries are off and which the user added (settings file); `recipes` is
    /// `recipe::active` of it.
    pub(crate) settings: OnlineLibrarySettings,
    /// The Settings tab's "Add a library" fields, and why the last try was refused.
    pub(crate) add_form: UserLibrary,
    pub(crate) add_error: Option<String>,
    /// Something the window shows changed outside its own frame (a child event, a tab
    /// chosen from the Samples tab); the root pass repaints the window, once, and clears it.
    pub(crate) window_changed: bool,
}

impl OnlineLibraries {
    pub(crate) fn new() -> Self {
        let mut online = Self::with_folders(default_data_dir(), default_download_root());
        online.use_settings(crate::settings::load_online_libraries());
        online
    }

    /// Takes `settings` as the libraries on show: the recipes, their pages and rows follow.
    fn use_settings(&mut self, settings: OnlineLibrarySettings) {
        self.recipes = recipe::active(&settings);
        self.settings = settings;
        let n = self.recipes.len();
        self.pages = vec![None; n];
        self.expanded = vec![HashSet::new(); n];
        self.tab = self.tab.min(n - 1);
    }

    /// A Settings-tab change: saved, applied, and the web child restarted so its tabs are
    /// the libraries on show (the window's next draw starts a new one).
    pub(crate) fn change_settings(
        &mut self,
        settings: OnlineLibrarySettings,
    ) -> Result<(), String> {
        crate::settings::save_online_libraries(&settings)
            .map_err(|e| format!("Could not save the Online libraries settings: {e}"))?;
        self.use_settings(settings);
        self.quit_child();
        Ok(())
    }

    /// Every library, on or off, for the Settings tab: (recipe, on).
    pub(crate) fn every_library(&self) -> Vec<(Recipe, bool)> {
        let on: HashSet<String> = self.recipes.iter().map(|r| r.id.clone()).collect();
        recipe::every(&self.settings)
            .into_iter()
            .map(|r| {
                let shown = on.contains(&r.id);
                (r, shown)
            })
            .collect()
    }

    pub(crate) fn with_folders(data_dir: PathBuf, download_root: PathBuf) -> Self {
        let recipes = recipe::all();
        let project_staging = data_dir.join("project-downloads");
        OnlineLibraries {
            pages: vec![None; recipes.len()],
            recipes,
            show: false,
            hidden_since: None,
            tab: 0,
            download_root,
            data_dir,
            sandbox: true,
            child: None,
            engine: None,
            downloads_active: 0,
            transfers: Vec::new(),
            last_line: None,
            libs: None,
            lock: None,
            mismatch_told: HashSet::new(),
            stopped: None,
            last_stderr: Vec::new(),
            settings_tab: false,
            embedded: None,
            embedded_hidden_since: None,
            content_size: None,
            expanded: vec![HashSet::new(); recipe::all().len()],
            reveal: None,
            unpacks: Vec::new(),
            to_project: false,
            project_staging,
            settings: OnlineLibrarySettings::default(),
            add_form: UserLibrary {
                name: String::new(),
                home: String::new(),
                login: None,
            },
            add_error: None,
            window_changed: false,
            now: 0.0,
        }
    }

    /// Why the window cannot open, once a click found out (WebKitGTK missing): the Samples
    /// tab greys the rows with it.
    pub(crate) fn unavailable(&self) -> Option<&str> {
        match &self.libs {
            Some(Err(why)) => Some(why),
            _ => None,
        }
    }

    /// The service folder of recipe `index`.
    pub(crate) fn folder(&self, index: usize) -> PathBuf {
        self.download_root
            .join(names::folder_name(&self.recipes[index].name))
    }

    pub(crate) fn tab_of(&self, site: &str) -> Option<usize> {
        self.recipes.iter().position(|r| r.id == site)
    }

    /// Whether WebKitGTK is there, asked once (a short child run); `Err` says what is missing.
    pub(crate) fn libs(&mut self) -> &Result<String, String> {
        self.libs.get_or_insert_with(check_libs)
    }

    /// `libs` for a click on a library's row. On Windows a missing runtime is looked for again:
    /// the user may have installed it since.
    pub(crate) fn libs_for_click(
        &mut self,
        check: impl FnOnce() -> Result<String, String>,
    ) -> &Result<String, String> {
        if cfg!(windows) {
            self.libs.take_if(|libs| libs.is_err());
        }
        self.libs.get_or_insert_with(check)
    }

    pub(crate) fn has_child(&self) -> bool {
        self.child.is_some()
    }

    /// Starts the web view if none runs: takes the data folder's lock first (a second
    /// Slimphonic would share its databases), then spawns our own binary in embed mode, or on
    /// Windows links the view in our own process.
    pub(crate) fn ensure_child(
        &mut self,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.child.is_some() {
            return Ok(());
        }
        if let Err(e) = self.libs().clone() {
            return Err(child::refusal(&e));
        }
        self.take_lock()?;
        let session = Session {
            data_dir: Some(self.data_dir.clone()),
            downloads: Some(self.download_root.clone()),
            sandbox: self.sandbox,
            libraries: self.settings.clone(),
        };
        #[cfg(windows)]
        let (link, process) = (crate::online_libraries::win::start(&session, wake), None);
        #[cfg(not(windows))]
        let (link, process) = spawn_child(session, wake)?;
        self.attach(link, process);
        Ok(())
    }

    /// Takes over a child already linked (a test's in-process one, or a fresh process).
    pub(crate) fn attach(&mut self, link: Link, process: Option<tools::LongLivedChild>) {
        self.stopped = None;
        self.child = Some(WebChild {
            link,
            process,
            quit_at: None,
            visible: false,
        });
        self.send(Command::DownloadInto(self.download_target()));
    }

    /// The folder downloads go to: the project's staging folder, or `None` for each
    /// service's own folder.
    fn download_target(&self) -> Option<PathBuf> {
        self.to_project.then(|| self.project_staging.clone())
    }

    /// The bar's toggle: downloads for the project or for the library (the default).
    pub(crate) fn set_to_project(&mut self, on: bool) {
        self.to_project = on;
        self.send(Command::DownloadInto(self.download_target()));
    }

    fn take_lock(&mut self) -> Result<(), String> {
        if self.lock.is_some() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.data_dir.display()))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data_dir.join("lock"))
            .map_err(|e| format!("cannot open the online libraries' lock: {e}"))?;
        // Released when the file closes.
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err("Online libraries are open in another Slimphonic window".into());
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("cannot lock the online libraries' folder: {e}"));
            }
        }
        self.lock = Some(file);
        Ok(())
    }

    /// Queues `command` for the child. One asked to quit reads no more: a send it cannot take
    /// would mark its link closed and cut its `QUIT_GRACE` short.
    pub(crate) fn send(&self, command: Command) {
        if let Some(child) = self.child.as_ref().filter(|c| c.quit_at.is_none()) {
            child.link.send(command);
        }
    }

    /// Opens the window on `site`'s tab (the child starts at the window's first draw).
    pub(crate) fn select(&mut self, site: &str) {
        if let Some(tab) = self.tab_of(site) {
            self.tab = tab;
            self.window_changed = true;
            self.send(Command::Show(site.to_string()));
        }
    }

    /// The window was hidden (Escape, another editor): its clock starts.
    pub(crate) fn hide(&mut self, now: f64) {
        self.show = false;
        self.hidden_since.get_or_insert(now);
        // LINUX-CHECK: close the Online libraries window and reopen it within a minute: the page is there at once, signed in, as before.
        if let Some(companion) = &mut self.embedded {
            companion.hide();
        }
        self.set_visible(false);
    }

    /// Tells the web view whether its page is on show, once per change.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if let Some(child) = self.child.as_mut().filter(|c| c.visible != visible) {
            child.visible = visible;
            self.send(Command::Visible(visible));
        }
    }

    pub(crate) fn shown(&mut self) {
        self.show = true;
        self.hidden_since = None;
    }

    /// Ends the child of a window hidden long enough, never while it downloads. Returns
    /// whether it was asked to quit now.
    pub(crate) fn destroy_if_hidden_long(&mut self, now: f64) -> bool {
        let overdue = self
            .hidden_since
            .is_some_and(|at| now - at >= ONLINE_WINDOW_DESTROY_AFTER_HIDDEN_SECS);
        if self.show || !overdue || self.downloads_active > 0 || self.child.is_none() {
            return false;
        }
        self.quit_child();
        true
    }

    /// Asks the child to quit; `poll` kills it after `QUIT_GRACE` if it has not.
    pub(crate) fn quit_child(&mut self) {
        self.send(Command::Quit);
        if let Some(child) = &mut self.child {
            child.quit_at.get_or_insert_with(Instant::now);
        }
    }

    /// The Settings tab's lines: the child's stderr, or the last child's.
    pub(crate) fn stderr_lines(&self) -> Vec<String> {
        self.child
            .as_ref()
            .map_or_else(|| self.last_stderr.clone(), |c| c.link.stderr_lines())
    }

    /// Drains the child's events into the session and returns what the app should act on.
    pub(crate) fn poll(&mut self) -> Vec<Notice> {
        let mut notices = Vec::new();
        self.expire_transfers();
        self.poll_unpacks(&mut notices);
        let Some(child) = &self.child else {
            self.window_changed |= !notices.is_empty();
            return notices;
        };
        let mut events = Vec::new();
        while let Some(event) = child.link.try_event() {
            events.push(event);
        }
        self.window_changed |= !events.is_empty();
        for event in events {
            self.on_event(event, &mut notices);
        }
        self.check_child(&mut notices);
        self.window_changed |= !notices.is_empty();
        notices
    }

    /// Drops the arrived transfers that arrived `SHOW_AFTER_ARRIVAL_SECS` ago and have shown
    /// for at least `MIN_SHOW_SECS` from their start.
    fn expire_transfers(&mut self) {
        let now = self.now;
        let before = self.transfers.len();
        self.transfers.retain(|t| match t.finished_at {
            None => true,
            Some(done) => {
                now - done < SHOW_AFTER_ARRIVAL_SECS || now - t.started_at < MIN_SHOW_SECS
            }
        });
        self.window_changed |= self.transfers.len() != before;
    }

    fn on_event(&mut self, event: Event, notices: &mut Vec<Notice>) {
        match event {
            Event::Ready { engine } => self.engine = Some(engine),
            Event::Page(page) => {
                if let Some(tab) = self.tab_of(&page.site) {
                    self.pages[tab] = Some(page);
                }
            }
            Event::DownloadStarted { site, name, url } => {
                notices.push(Notice::Status(format!(
                    "Downloading {name} from {}…",
                    self.name_of(&site)
                )));
                self.transfers.push(Transfer {
                    site,
                    name,
                    url,
                    received: 0,
                    total: None,
                    started_at: self.now,
                    finished_at: None,
                    to_project: self.to_project,
                });
            }
            Event::DownloadProgress {
                site,
                name,
                received,
                total,
            } => {
                if let Some(t) = self
                    .transfers
                    .iter_mut()
                    .find(|t| t.finished_at.is_none() && t.site == site && t.name == name)
                {
                    t.received = received;
                    t.total = total;
                }
            }
            Event::Downloaded {
                site,
                name: planned,
                path,
            } => {
                let path = PathBuf::from(path);
                let now = self.now;
                let mut url = String::new();
                if let Some(t) = self
                    .transfers
                    .iter_mut()
                    .find(|t| t.finished_at.is_none() && t.site == site && t.name == planned)
                {
                    t.finished_at = Some(now);
                    url = t.url.clone();
                }
                let for_project = path_is_inside(&path, &self.project_staging);
                let inside = for_project
                    || self
                        .tab_of(&site)
                        .is_some_and(|tab| path_is_inside(&path, &self.folder(tab)));
                if inside {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    match download_kind(&name) {
                        // A pack is a library: it unpacks into the service's folder even
                        // when single sounds go to the project.
                        DownloadKind::Archive(_) => {
                            notices.push(Notice::Status(format!("Unpacking {name}…")));
                            self.start_unpack(site, path, url, notices);
                        }
                        DownloadKind::Sound if for_project => {
                            notices.push(Notice::ForProject { path })
                        }
                        DownloadKind::Sound => notices.push(Notice::Downloaded { site, path }),
                        DownloadKind::Other => {
                            let service = self.name_of(&site);
                            notices.push(Notice::Status(format!(
                                "{name} is not a sound (kept in Online/{service})"
                            )));
                        }
                    }
                } else {
                    notices.push(Notice::Status(format!(
                        "Ignored a download outside the {} folder: {}",
                        self.name_of(&site),
                        path.display()
                    )));
                }
            }
            Event::DownloadFailed { site, name, error } => {
                notices.push(Notice::Status(format!(
                    "Download of {name} from {} failed: {error}",
                    self.name_of(&site)
                )));
                self.transfers
                    .retain(|t| t.finished_at.is_some() || t.site != site || t.name != name);
            }
            Event::DownloadsActive(n) => {
                self.downloads_active = n;
                // A failure the child could not name leaves no line to match; the arrived
                // ones stay for their show time.
                if n == 0 {
                    self.transfers.retain(|t| t.finished_at.is_some());
                }
            }
            Event::RecipeMismatch { site, .. } => {
                if self.mismatch_told.insert(site.clone()) {
                    notices.push(Notice::Status(format!(
                        "{}'s page has changed: showing the full site",
                        self.name_of(&site)
                    )));
                }
            }
            Event::PageCrashed { site, reason } => notices.push(Notice::Status(format!(
                "{}'s page stopped ({reason}): press Reload",
                self.name_of(&site)
            ))),
        }
    }

    /// Notices a child that stopped (its stdout closed) or overstayed a quit.
    fn check_child(&mut self, notices: &mut Vec<Notice>) {
        let Some(child) = &mut self.child else {
            return;
        };
        let overstayed = child.quit_at.is_some_and(|at| at.elapsed() >= QUIT_GRACE);
        let exited = child.process.as_mut().is_some_and(|p| p.exited().is_some());
        if !(child.link.is_closed() || exited || overstayed || child.link.is_unresponsive()) {
            return;
        }
        let asked = child.quit_at.is_some();
        let unresponsive = child.link.is_unresponsive();
        self.last_stderr = child.link.stderr_lines();
        // Dropping the process kills and reaps it; the companion window goes with it, so
        // the next open docks a fresh child.
        self.child = None;
        self.window_changed = true;
        self.embedded = None;
        self.downloads_active = 0;
        self.pages.iter_mut().for_each(|p| *p = None);
        if !asked {
            let why = if unresponsive {
                "stopped answering"
            } else {
                "stopped"
            };
            self.stopped = Some(format!("The web view {why}; see the Settings tab"));
            notices.push(Notice::Status(format!(
                "Online libraries: the web view {why}"
            )));
        }
    }

    /// Unpacks a downloaded pack on a thread of its own (the catalogue's worker may be busy
    /// for hours with a plugin download); `poll` collects the result.
    fn start_unpack(
        &mut self,
        site: String,
        archive: PathBuf,
        url: String,
        notices: &mut Vec<Notice>,
    ) {
        let Some(tab) = self.tab_of(&site) else {
            return;
        };
        // Unpacked beside the archive, in its day folder (`downloads.rs`); a pack downloaded
        // for the project is a library all the same, so it goes to today's folder of its
        // service.
        let for_project = path_is_inside(&archive, &self.project_staging);
        let folder = archive
            .parent()
            .filter(|_| !for_project)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                self.folder(tab)
                    .join(crate::online_libraries::downloads::today())
            });
        let incoming = self.download_root.join(INCOMING_DIR);
        let name = self.name_of(&site);
        match OneShot::spawn("online-unpack", move || {
            unpack_pack(&archive, &folder, &incoming, &url, &name)
        }) {
            Ok(job) => self.unpacks.push((site, job)),
            Err(why) => notices.push(Notice::Status(why)),
        }
    }

    /// Finished unpacks, as notices.
    fn poll_unpacks(&mut self, notices: &mut Vec<Notice>) {
        let mut running = Vec::new();
        for (site, job) in std::mem::take(&mut self.unpacks) {
            match job.poll() {
                JobPoll::Done(Ok(path)) => notices.push(Notice::Downloaded { site, path }),
                JobPoll::Done(Err(why)) => notices.push(Notice::Status(why)),
                JobPoll::Pending => running.push((site, job)),
                JobPoll::Lost => notices.push(Notice::Status("Unpacking a download failed".into())),
            }
        }
        self.unpacks = running;
    }

    fn name_of(&self, site: &str) -> String {
        self.tab_of(site)
            .map_or_else(|| site.to_string(), |t| self.recipes[t].name.clone())
    }
}

impl crate::SlimphonicApp {
    /// The Online libraries' state, locked. The GUI thread's alone (the window's deferred
    /// closure runs on it too), so never contended; do not hold the guard across a call
    /// that could take it again.
    pub(crate) fn online(&self) -> std::sync::MutexGuard<'_, OnlineLibraries> {
        use crate::lock::LockIgnorePoison;
        self.online.lock_ignore_poison()
    }

    /// Once a frame: the child's news, its hidden-window clock, and the Status bar lines.
    pub(crate) fn poll_online_libraries(&mut self) {
        // Before `online()`: a call into the web view may run its callbacks.
        #[cfg(windows)]
        crate::online_libraries::win::drain();
        let notices = {
            let mut online = self.online();
            online.destroy_if_hidden_long(self.ui_time);
            online.now = self.ui_time;
            online.poll()
        };
        let told = !notices.is_empty();
        for notice in notices {
            match notice {
                Notice::Status(line) => self.status.info(line),
                Notice::Downloaded { site, path } => {
                    let service = {
                        let online = self.online();
                        online
                            .tab_of(&site)
                            .map_or(site.clone(), |t| online.recipes[t].name.clone())
                    };
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.status
                        .info(format!("{name} is in Online libraries / {service}"));
                    // The new file shows, selected, in its service's open row.
                    self.sample_dir_cache.clear();
                    {
                        let mut online = self.online();
                        let tab = online.tab_of(&site);
                        online.reveal = tab;
                        // Its day folder opens too (`downloads.rs`).
                        if let (Some(tab), Some(day)) = (tab, path.parent()) {
                            if let Some(open) = online.expanded.get_mut(tab) {
                                open.insert(day.to_path_buf());
                            }
                        }
                    }
                    self.browser_selection.sample = Some(path.clone());
                }
                Notice::ForProject { path } => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    match self.find_or_create_sample_clip(&path) {
                        Ok(_) => self.status.info(format!(
                            "{name} is in the project's samples: rename it there, and saving \
                             files it in samples/ under that name"
                        )),
                        Err(e) => self.status.error(e),
                    }
                }
            }
        }
        // The window's status line repeats the newest of them.
        if told {
            let line = self.status.text().map(str::to_string);
            let mut online = self.online();
            online.last_line = line;
            online.window_changed = true;
        }
    }
}

/// Unpacks a downloaded sound pack into its service's folder (plan section 7.9): listed and
/// checked like a plugin archive, extracted whole into `.incoming/<stem>.tmp`, verified,
/// macOS litter removed, renamed to `<folder>/<stem>` (replacing an earlier download of the
/// same pack), given its `source.json` (`url` it came from, the service's name `site`), and
/// only then the archive deleted (Bram's D4). On any failure the temporary folder goes and
/// the archive stays. Blocking: run on its own thread.
pub(crate) fn unpack_pack(
    archive: &Path,
    folder: &Path,
    incoming: &Path,
    url: &str,
    site: &str,
) -> Result<PathBuf, String> {
    let (tmp, _) = extract_pack_to_temp(archive, incoming)?;
    let name = crate::plugin_file_drop::file_name(archive);
    let stem = crate::online_libraries::names::archive_stem(&name);
    let target = folder.join(&stem);
    let placed = (|| {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        // The same pack downloaded again replaces the first (as a file does), whichever
        // day it came.
        if target.is_dir() {
            std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
        }
        crate::platform::fs::rename_when_free(&tmp, &target).map_err(|e| e.to_string())?;
        crate::online_libraries::downloads::remove_earlier_copies(folder, &stem);
        Ok::<_, String>(())
    })();
    match placed {
        Ok(()) => {
            // Without it a song has no address for this pack; nothing else is lost.
            let noted = crate::project::hash_file(archive).and_then(|sha256| {
                let bytes = std::fs::metadata(archive)?.len();
                let today = crate::online_libraries::downloads::today();
                crate::soundfont_item::write_source(&target, url, site, &sha256, bytes, &today)
            });
            if let Err(e) = noted {
                eprintln!("[online] no source.json for {name}: {e}");
            }
            let _ = std::fs::remove_file(archive);
            Ok(target)
        }
        Err(why) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(format!("could not unpack {name}: {why}"))
        }
    }
}

/// Lists and checks `archive` like a plugin archive and extracts it whole into a fresh
/// `incoming/<stem>.tmp`, macOS litter removed: that folder and the paths (inside it) of the
/// files that are left. On any failure the temporary folder goes and the archive stays.
pub(crate) fn extract_pack_to_temp(
    archive: &Path,
    incoming: &Path,
) -> Result<(PathBuf, Vec<String>), String> {
    use crate::names::unique_name;
    use crate::online_libraries::names::{archive_kind, archive_stem, is_mac_junk};
    use crate::web_catalog::archive;
    let name = crate::plugin_file_drop::file_name(archive);
    let kind = archive_kind(&name).ok_or_else(|| format!("{name} is not an archive"))?;
    let size = std::fs::metadata(archive)
        .map_err(|e| format!("cannot read {name}: {e}"))?
        .len();
    let ctx = tools::ToolCtx::new(Arc::new(AtomicBool::new(false)));
    let tmp = incoming.join(format!(
        "{}.tmp",
        unique_name(&archive_stem(&name), |n| incoming
            .join(format!("{n}.tmp"))
            .exists())
    ));
    let source = archive::ArchiveRef {
        path: archive,
        kind,
        scratch: incoming,
    };
    let unpacked = (|| {
        let members = archive::list_members(&ctx, &source)?;
        let members = archive::safe_pack_members(&members, size)?;
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        archive::extract_whole(&ctx, &source, &members, &tmp)?;
        // The tools keep the archive's dates, which the 30-day prune of staged files would
        // read as the files' age.
        let now = std::time::SystemTime::now();
        for m in &members {
            // A member stored read-only refuses a write open; futimens needs only ownership.
            let path = tmp.join(&m.path);
            if let Ok(file) = std::fs::File::options()
                .write(true)
                .open(&path)
                .or_else(|_| std::fs::File::open(&path))
            {
                let _ = file.set_modified(now);
            }
        }
        for m in members.iter().filter(|m| is_mac_junk(&m.path)) {
            let _ = std::fs::remove_file(tmp.join(&m.path));
        }
        let _ = std::fs::remove_dir_all(tmp.join("__MACOSX"));
        Ok::<_, String>(
            members
                .into_iter()
                .filter(|m| !is_mac_junk(&m.path))
                .map(|m| m.path)
                .collect(),
        )
    })();
    match unpacked {
        Ok(kept) => Ok((tmp, kept)),
        Err(why) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(format!("could not unpack {name}: {why}"))
        }
    }
}

/// Starts our own binary as the web child: the link over its pipes, and the process.
fn spawn_child(
    session: Session,
    wake: impl Fn() + Send + Sync + 'static,
) -> Result<(Link, Option<tools::LongLivedChild>), String> {
    let json = serde_json::to_string(&ChildArgs::Embed(session)).expect("serializes");
    let exe = crate::platform::process::own_executable()
        .map_err(|e| format!("cannot find Slimphonic's own executable: {e}"))?;
    let mut process = tools::spawn_long_lived(&exe, &[], &[(CHILD_ENV, OsStr::new(&json))])
        .map_err(|e| format!("cannot start the web view: {e}"))?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (
        process.stdin.take(),
        process.stdout.take(),
        process.stderr.take(),
    ) else {
        return Err("the web view's pipes did not open".into());
    };
    Ok((Link::new(stdin, stdout, stderr, wake), Some(process)))
}

/// The web engine's version, or what is missing.
pub(crate) fn check_libs() -> Result<String, String> {
    // Under `cargo test` our own executable is the test harness: re-run with the child's
    // variable it ignores it and runs the whole suite again (10 s of every core, until the
    // timeout), and no web child could start from it anyway.
    if cfg!(test) {
        return Err("no web view under cargo test".into());
    }
    #[cfg(windows)]
    {
        crate::online_libraries::win::check_runtime()
    }
    #[cfg(not(windows))]
    {
        check_child_libs()
    }
}

/// Runs the child's `check-libs`.
fn check_child_libs() -> Result<String, String> {
    let exe = crate::platform::process::own_executable().map_err(|e| e.to_string())?;
    let json = serde_json::to_string(&ChildArgs::CheckLibs).expect("serializes");
    let invocation = tools::Invocation::for_program(exe, Vec::<&str>::new())
        .env(CHILD_ENV, OsStr::new(&json))
        .with_timeout(Duration::from_secs(10));
    let out = tools::run_raw(invocation).map_err(|e| e.to_string())?;
    out.stdout
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str::<LibsReport>(l).ok())
        .map_or_else(
            || Err("the web view's library check printed nothing".into()),
            |r| if r.ok { Ok(r.detail) } else { Err(r.detail) },
        )
}

/// A path for the Info tab, shortened to `~`.
pub(crate) fn tilde(path: &Path) -> String {
    match dirs::home_dir()
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests;
