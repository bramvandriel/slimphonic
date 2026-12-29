//! What the web view does and when: which tab is on show, which load in the background, the
//! sign-in steps, the compact view and the downloads. Plain state without a toolkit: each
//! input returns the actions the engine's shell performs, in order, once its borrow of this
//! state is over (a toolkit call may raise a signal that comes back in here).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use super::downloads::Downloads;
use super::preload::{preload_targets, Seen, UsedTabs, MAX_PRELOADS, USED_AFTER_SECS};
use super::protocol::{cut, Event, Page, MAX_PAGE_TEXT_BYTES};
use super::recipe::Recipe;
use super::sign_in::{Report, Step, TabSignIn};

/// The longest a background load holds up the next one, in milliseconds.
pub(crate) const PRELOAD_CAP_MS: u32 = 20_000;
/// How much more data an unknown-size download receives between two progress lines.
pub(crate) const PROGRESS_STEP_BYTES: u64 = 64 * 1024;
/// The site and the folder of a download with no tab (none expected).
const OTHER_SITE: &str = "other";
const OTHER_FOLDER: &str = "Other";

/// What the shell does with its engine. A tab is its index in the recipes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    /// Make the tab's view, behind the one on show, and load `url` in it.
    Make {
        tab: usize,
        url: String,
    },
    /// Put the tab on show.
    Raise(usize),
    Load {
        tab: usize,
        url: String,
    },
    /// Install or remove the recipe's compact stylesheet.
    Compact {
        tab: usize,
        on: bool,
    },
    /// Call `timer(kind, gen)` once, in `ms`.
    Timer {
        kind: TimerKind,
        gen: usize,
        ms: u32,
    },
    /// Read the tab's page now and send what `page` makes of it.
    Report(usize),
    Emit(Event),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimerKind {
    /// The tab on show has been there long enough to count as used.
    Used,
    /// A background load has taken long enough: the next one starts.
    PreloadCap,
}

/// What the engine says about a tab's page.
#[derive(Debug, Clone, Default)]
pub(crate) struct PageFacts {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

#[derive(Default)]
struct Tab {
    /// Whether its view was asked for (`Make`).
    made: bool,
    sign_in: TabSignIn,
    /// Whether the compact stylesheet is installed now.
    compact_on: bool,
    /// Whether the page has finished loading and not started again since.
    loaded: bool,
    /// Loaded in the background and not shown since: these count against `MAX_PRELOADS`.
    preloaded_unshown: bool,
}

/// A running download: what its progress lines name and what the last one said.
struct Running {
    site: String,
    name: String,
    percent: u8,
    received: u64,
}

pub(crate) struct Tabs {
    recipes: Vec<Recipe>,
    /// One per recipe.
    tabs: Vec<Tab>,
    visible: Option<usize>,
    /// The tabs used this session, most recent first; memory only.
    used: UsedTabs,
    /// The tab on show once it is loaded, and when that began.
    seen: Option<Seen>,
    /// Bumped whenever `seen` changes, so an older `Used` timer finds itself stale.
    seen_gen: usize,
    /// The tabs still to load in the background, in order.
    preload_queue: VecDeque<usize>,
    /// The background tab loading now.
    preload_current: Option<usize>,
    /// Bumped whenever `preload_current` changes, so an older `PreloadCap` finds itself stale.
    preload_gen: usize,
    downloads: Downloads,
    /// The running downloads, by the id `downloads` gave them.
    running: HashMap<u64, Running>,
}

impl Tabs {
    pub(crate) fn new(recipes: Vec<Recipe>, downloads: Downloads) -> Self {
        Tabs {
            tabs: recipes.iter().map(|_| Tab::default()).collect(),
            recipes,
            visible: None,
            used: UsedTabs::default(),
            seen: None,
            seen_gen: 0,
            preload_queue: VecDeque::new(),
            preload_current: None,
            preload_gen: 0,
            downloads,
            running: HashMap::new(),
        }
    }

    pub(crate) fn recipe(&self, tab: usize) -> &Recipe {
        &self.recipes[tab]
    }

    /// The tab on show.
    pub(crate) fn visible(&self) -> Option<usize> {
        self.visible
    }

    /// Shows `site`'s tab, making it and loading its home page the first time. `now` is the
    /// shell's clock in seconds, here and below.
    pub(crate) fn show(&mut self, site: &str, now: f64) -> Vec<Action> {
        let Some(tab) = self.recipes.iter().position(|r| r.id == site) else {
            eprintln!("[web] no such site: {}", cut(site, 100));
            return Vec::new();
        };
        let mut actions = Vec::new();
        if !self.tabs[tab].made {
            actions.push(self.make(tab));
        }
        self.visible = Some(tab);
        self.tabs[tab].preloaded_unshown = false;
        actions.push(Action::Raise(tab));
        self.clear_seen();
        // A tab loaded in the background is on show and loaded at once.
        if self.tabs[tab].loaded {
            self.start_seen(tab, now, &mut actions);
        }
        actions
    }

    fn make(&mut self, tab: usize) -> Action {
        self.tabs[tab].made = true;
        Action::Make {
            tab,
            url: self.recipes[tab].home.clone(),
        }
    }

    fn clear_seen(&mut self) {
        self.seen = None;
        self.seen_gen += 1;
    }

    /// The tab on show has loaded: start the clock for "used" and look for tabs to preload.
    fn start_seen(&mut self, tab: usize, now: f64, actions: &mut Vec<Action>) {
        self.clear_seen();
        self.seen = Some(Seen {
            index: tab,
            since: now,
        });
        actions.push(Action::Timer {
            kind: TimerKind::Used,
            gen: self.seen_gen,
            ms: (USED_AFTER_SECS * 1000.0) as u32,
        });
        self.queue_preloads(tab, actions);
    }

    /// Fills the preload queue from the tab on show, unless a preload is still running.
    fn queue_preloads(&mut self, visible: usize, actions: &mut Vec<Action>) {
        if self.preload_current.is_some() || !self.preload_queue.is_empty() {
            return;
        }
        // At most `MAX_PRELOADS` background pages the user has not looked at yet, however
        // many triggers there were: each costs a web process of 0.6 to 1 GB.
        let waiting = self.tabs.iter().filter(|t| t.preloaded_unshown).count();
        self.preload_queue = preload_targets(visible, self.tabs.len(), &self.used)
            .into_iter()
            .filter(|&i| !self.tabs[i].made)
            .take(MAX_PRELOADS.saturating_sub(waiting))
            .collect();
        self.next_preload(actions);
    }

    /// Starts the next queued background tab: its view is made and loads, but is not shown.
    fn next_preload(&mut self, actions: &mut Vec<Action>) {
        self.preload_current = None;
        self.preload_gen += 1;
        while let Some(tab) = self.preload_queue.pop_front() {
            // A tab the user showed meanwhile already has its view.
            if self.tabs[tab].made {
                continue;
            }
            self.preload_current = Some(tab);
            self.tabs[tab].preloaded_unshown = true;
            eprintln!("[web] preloading {}", self.recipes[tab].id);
            actions.push(self.make(tab));
            actions.push(Action::Timer {
                kind: TimerKind::PreloadCap,
                gen: self.preload_gen,
                ms: PRELOAD_CAP_MS,
            });
            return;
        }
    }

    pub(crate) fn load_started(&mut self, tab: usize) {
        self.tabs[tab].loaded = false;
        if self.visible == Some(tab) {
            self.clear_seen();
        }
    }

    pub(crate) fn load_finished(&mut self, tab: usize, facts: PageFacts, now: f64) -> Vec<Action> {
        let mut actions = vec![Action::Emit(self.page(tab, facts))];
        self.tabs[tab].loaded = true;
        if self.preload_current == Some(tab) {
            self.next_preload(&mut actions);
        }
        if self.visible == Some(tab) {
            self.start_seen(tab, now, &mut actions);
        }
        actions
    }

    /// The tab's page as an event.
    pub(crate) fn page(&self, tab: usize, facts: PageFacts) -> Event {
        Event::Page(Page {
            site: self.recipes[tab].id.clone(),
            url: cut(&facts.url, MAX_PAGE_TEXT_BYTES),
            title: cut(&facts.title, MAX_PAGE_TEXT_BYTES),
            signed_in: self.tabs[tab].sign_in.state,
            compact: self.tabs[tab].compact_on,
            can_back: facts.can_back,
            can_forward: facts.can_forward,
        })
    }

    /// A `Timer` action's time is up; one whose `gen` has passed does nothing.
    pub(crate) fn timer(&mut self, kind: TimerKind, gen: usize, now: f64) -> Vec<Action> {
        let mut actions = Vec::new();
        match kind {
            TimerKind::Used => {
                if let Some(seen) = self.seen.filter(|_| self.seen_gen == gen) {
                    if seen.is_used(seen.index, now) && self.visible == Some(seen.index) {
                        self.used.mark_used(seen.index);
                    }
                }
            }
            TimerKind::PreloadCap => {
                if self.preload_gen == gen && self.preload_current.is_some() {
                    self.next_preload(&mut actions);
                }
            }
        }
        actions
    }

    /// The sign-in watcher's message from the tab's page.
    pub(crate) fn report(&mut self, tab: usize, report: &Report) -> Vec<Action> {
        let recipe = &self.recipes[tab];
        let state = &mut self.tabs[tab];
        let steps = state.sign_in.on_report(recipe, report);
        let mut actions = Vec::new();
        let on = state.sign_in.compact();
        if on != state.compact_on {
            state.compact_on = on;
            actions.push(Action::Compact { tab, on });
        }
        actions.extend(steps.into_iter().map(|step| match step {
            Step::Load(url) => Action::Load { tab, url },
            Step::Mismatch(missing) => Action::Emit(Event::RecipeMismatch {
                site: recipe.id.clone(),
                url: cut(&report.url, MAX_PAGE_TEXT_BYTES),
                missing,
            }),
        }));
        actions.push(Action::Report(tab));
        actions
    }

    /// The tab's web process is gone.
    pub(crate) fn crashed(&self, tab: usize, reason: &str) -> Vec<Action> {
        vec![Action::Emit(Event::PageCrashed {
            site: self.recipes[tab].id.clone(),
            reason: reason.into(),
        })]
    }

    /// Where the next downloads go: `folder`, or each service's own.
    pub(crate) fn download_into(&mut self, folder: Option<PathBuf>) {
        self.downloads.set_target(folder);
    }

    /// `tab` starts a download: its id, the file the engine writes to, and the actions for
    /// once the engine has that path. An error's actions go with cancelling the download: it
    /// is never left to the engine's own folder.
    pub(crate) fn download_starting(
        &mut self,
        tab: Option<usize>,
        suggested: &str,
        url: &str,
    ) -> Result<(u64, PathBuf, Vec<Action>), Vec<Action>> {
        let (site, folder) = match tab.map(|t| &self.recipes[t]) {
            Some(recipe) => (recipe.id.as_str(), recipe.name.as_str()),
            None => (OTHER_SITE, OTHER_FOLDER),
        };
        let Ok((id, planned)) = self.downloads.start(site, folder, suggested) else {
            return Err(vec![Action::Emit(Event::DownloadFailed {
                site: site.into(),
                name: cut(suggested, 200),
                error: "cannot create the download folder".into(),
            })]);
        };
        self.running.insert(
            id,
            Running {
                site: planned.site.clone(),
                name: planned.name.clone(),
                percent: 0,
                received: 0,
            },
        );
        let started = Action::Emit(Event::DownloadStarted {
            site: planned.site,
            name: planned.name,
            // A cut address is no address.
            url: if url.len() <= 2000 { url } else { "" }.into(),
        });
        Ok((id, planned.incoming, vec![started, self.active()]))
    }

    fn active(&self) -> Action {
        Action::Emit(Event::DownloadsActive(self.downloads.active() as u32))
    }

    /// A line per whole percent, or per 64 KiB while the size is unknown, at most: a
    /// download's data arrives in many small reads. `total` is `None` for unknown, never 0.
    pub(crate) fn progress(&mut self, id: u64, received: u64, total: Option<u64>) -> Vec<Action> {
        let Some(running) = self.running.get_mut(&id) else {
            return Vec::new();
        };
        let percent = total.map_or(0, |t| (received.min(t) * 100 / t) as u8);
        let grown = if total.is_some() {
            percent > running.percent
        } else {
            received >= running.received + PROGRESS_STEP_BYTES
        };
        if !grown {
            return Vec::new();
        }
        running.percent = percent;
        running.received = received;
        vec![Action::Emit(Event::DownloadProgress {
            site: running.site.clone(),
            name: running.name.clone(),
            received,
            total,
        })]
    }

    /// The download failed or was cancelled; one no longer running says nothing.
    pub(crate) fn failed(&mut self, id: u64, error: &str) -> Vec<Action> {
        self.running.remove(&id);
        let Some(planned) = self.downloads.fail(id) else {
            return Vec::new();
        };
        let failed = Action::Emit(Event::DownloadFailed {
            site: planned.site,
            name: planned.name,
            error: cut(error, 500),
        });
        vec![failed, self.active()]
    }

    /// The download's file is complete; one no longer running says nothing.
    pub(crate) fn finished(&mut self, id: u64) -> Vec<Action> {
        if self.running.remove(&id).is_none() {
            return Vec::new();
        }
        let done = match self.downloads.finish(id) {
            Ok((site, name, path)) => Event::Downloaded {
                site,
                name,
                path: path.to_string_lossy().into_owned(),
            },
            Err(error) => Event::DownloadFailed {
                site: OTHER_SITE.into(),
                name: String::new(),
                error,
            },
        };
        vec![Action::Emit(done), self.active()]
    }
}
