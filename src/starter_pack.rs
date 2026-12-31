//! The starter pack of samples: one download into `~/Samples`, then an ordinary sample library.
//! The Samples tab's row draws `starter_pack_view` and calls `press_starter_pack`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::one_shot::{JobPoll, OneShot};
use crate::online_libraries::{samples_home, INCOMING_DIR};
use crate::web_catalog::download::{download, verify_sha256, Download};
use crate::web_catalog::install::{InstallError, LockFile};
use crate::web_catalog::manifest::GITHUB_ASSET_HOSTS;
use crate::web_catalog::tools::ToolCtx;
use crate::{soundfont_item, texts, ui, SlimphonicApp};

/// The published zip.
#[derive(Clone, Copy)]
pub(crate) struct Pack {
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// The published pack. Its file is never replaced: a change is a new release and a new line
/// here. `None` takes the button away.
pub(crate) const PACK: Option<Pack> = Some(Pack {
    url: "https://github.com/bramvandriel/slimphonic/releases/download/starter-pack-01/slimphonic-starter-pack-v01.zip",
    size: 93_493_428,
    sha256: "b2819d9a6e6d553c84a86edf0b0a582f3109bc9d50b9583cd10cd66da8785b26",
});

/// The pack's folder under `~/Samples`, and its library's name.
pub(crate) const NAME: &str = "Slimphonic Starter Pack";

/// Bytes as the whole megabytes the pack's texts show.
pub(crate) fn megabytes(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

/// How long quitting waits for a cancelled download to end `curl`.
const QUIT_WAIT: Duration = Duration::from_secs(2);

/// What the button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StarterPackView {
    Idle {
        size: u64,
    },
    /// The pack is among the sample libraries.
    Listed,
    Downloading {
        done: u64,
        size: u64,
    },
    Unpacking,
}

pub(crate) struct StarterPack {
    pub(crate) pack: Option<Pack>,
    /// `~/Samples`.
    pub(crate) samples: PathBuf,
    /// A `$PATH` for a test's stand-in `curl`.
    pub(crate) tool_path: Option<OsString>,
    running: Option<Running>,
    pub(crate) ended: Option<Ended>,
}

/// How the last download ended short of the pack; the next one forgets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ended {
    /// Cancelled after this many bytes.
    Stopped(u64),
    Failed(String),
}

struct Running {
    job: OneShot<Result<(), InstallError>>,
    pack: Pack,
    done: Arc<AtomicU64>,
    unpacking: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

impl Default for StarterPack {
    fn default() -> Self {
        StarterPack {
            pack: PACK,
            samples: samples_home(),
            tool_path: None,
            running: None,
            ended: None,
        }
    }
}

/// Quitting ends `curl`, which would else write on beside the next run's; the part stays.
impl Drop for StarterPack {
    fn drop(&mut self) {
        let Some(running) = &self.running else {
            return;
        };
        running.cancel.store(true, Ordering::Relaxed);
        // Unpacking has no `curl` to end and does not look at the flag.
        if running.unpacking.load(Ordering::Relaxed) {
            return;
        }
        let until = Instant::now() + QUIT_WAIT;
        while matches!(running.job.poll(), JobPoll::Pending) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Downloads, checks and unpacks `pack` into `samples/NAME`, which appears only when whole.
fn install(
    pack: Pack,
    samples: &Path,
    ctx: &ToolCtx,
    done: &AtomicU64,
    unpacking: &AtomicBool,
) -> Result<(), InstallError> {
    let incoming = samples.join(INCOMING_DIR);
    std::fs::create_dir_all(&incoming).map_err(|e| format!("{}: {e}", incoming.display()))?;
    // Two windows would write the same part, zip and staging folder.
    // MACOS-CHECK: `is_alive` always answers true there, so a lock left by a quit stays.
    let _lock = LockFile::acquire(&incoming, NAME)?;
    let zip = incoming.join(format!("{NAME}.zip"));
    let request = Download {
        url: pack.url,
        dest: &zip,
        size_bytes: pack.size,
        hosts: Some(&GITHUB_ASSET_HOSTS),
    };
    download(ctx, &request, &|bytes| {
        done.store(bytes, Ordering::Relaxed);
        crate::gui_wake::wake();
    })?;
    verify_sha256(&zip, pack.sha256, false)?;
    unpacking.store(true, Ordering::Relaxed);
    crate::gui_wake::wake();
    let staging = incoming.join(NAME);
    let placed = place(&zip, &staging, &samples.join(NAME));
    let _ = std::fs::remove_file(&zip);
    let _ = std::fs::remove_dir_all(&staging);
    placed?;
    // Without it a song has no address for an instrument of the pack; nothing else is lost.
    let folder = samples.join(NAME);
    let today = crate::online_libraries::downloads::today();
    if let Err(e) =
        soundfont_item::write_source(&folder, pack.url, NAME, pack.sha256, pack.size, &today)
    {
        eprintln!("[starter pack] no source.json: {e}");
    }
    Ok(())
}

/// Unpacks `zip` into `staging` and renames it, less its one top folder, to `folder`.
fn place(zip: &Path, staging: &Path, folder: &Path) -> Result<(), String> {
    // A run that quit while unpacking left it.
    let _ = std::fs::remove_dir_all(staging);
    let report = project_package::unpack(zip, staging).map_err(|e| e.to_string())?;
    if let Some((name, why)) = report.skipped.first() {
        return Err(format!("{name}: {why:?}"));
    }
    let top: Vec<PathBuf> = std::fs::read_dir(staging)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .collect();
    let from = match top.as_slice() {
        [one] if one.is_dir() => one.as_path(),
        _ => staging,
    };
    crate::platform::fs::rename_when_free(from, folder)
        .map_err(|e| format!("{}: {e}", folder.display()))
}

impl SlimphonicApp {
    /// `None` while there is no published pack.
    pub(crate) fn starter_pack_view(&self) -> Option<StarterPackView> {
        let state = &self.starter_pack;
        if let Some(run) = &state.running {
            return Some(if run.unpacking.load(Ordering::Relaxed) {
                StarterPackView::Unpacking
            } else {
                StarterPackView::Downloading {
                    done: run.done.load(Ordering::Relaxed),
                    size: run.pack.size,
                }
            });
        }
        let size = state.pack?.size;
        let folder = state.samples.join(NAME);
        Some(if self.sample_libraries.iter().any(|l| l.root == folder) {
            StarterPackView::Listed
        } else {
            StarterPackView::Idle { size }
        })
    }

    /// The button: Cancel while downloading; else the pack in the Samples tab, downloading it
    /// first when its folder is not there.
    pub(crate) fn press_starter_pack(&mut self) {
        if let Some(run) = &self.starter_pack.running {
            run.cancel.store(true, Ordering::Relaxed);
        } else if self.starter_pack.samples.join(NAME).is_dir() {
            self.left_tab = ui::LeftTab::Samples;
            self.list_starter_pack();
        } else {
            self.start_starter_pack();
        }
    }

    fn start_starter_pack(&mut self) {
        let Some(pack) = self.starter_pack.pack else {
            return;
        };
        self.starter_pack.ended = None;
        let done = Arc::new(AtomicU64::new(0));
        let unpacking = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let ctx = ToolCtx {
            path: self.starter_pack.tool_path.clone(),
            cancel: cancel.clone(),
        };
        let samples = self.starter_pack.samples.clone();
        let (bytes, stage) = (done.clone(), unpacking.clone());
        let job = OneShot::spawn("starter-pack", move || {
            install(pack, &samples, &ctx, &bytes, &stage)
        });
        match job {
            Ok(job) => {
                self.starter_pack.running = Some(Running {
                    job,
                    pack,
                    done,
                    unpacking,
                    cancel,
                })
            }
            Err(why) => self.starter_pack_failed(&why),
        }
    }

    pub(crate) fn poll_starter_pack(&mut self) {
        let Some(run) = &self.starter_pack.running else {
            return;
        };
        let result = match run.job.poll() {
            JobPoll::Pending => return,
            JobPoll::Done(result) => result,
            JobPoll::Lost => Err("the download thread panicked".to_string().into()),
        };
        let done = run.done.load(Ordering::Relaxed);
        self.starter_pack.running = None;
        match result {
            Ok(()) => {
                self.list_starter_pack();
                if let Some(welcome) = &mut self.dialogs.welcome {
                    welcome.pack_arrived = true;
                }
            }
            Err(InstallError::Cancelled) => self.starter_pack.ended = Some(Ended::Stopped(done)),
            Err(InstallError::Failed(why)) => self.starter_pack_failed(&why),
        }
    }

    fn starter_pack_failed(&mut self, why: &str) {
        self.status
            .error(texts::fill("starter_pack.failed", &[("reason", &why)]));
        self.starter_pack.ended = Some(Ended::Failed(why.to_string()));
    }

    /// Adds the pack's folder to the sample libraries, unless there, and selects it.
    fn list_starter_pack(&mut self) {
        let root = self.starter_pack.samples.join(NAME);
        self.status.info(texts::text("starter_pack.done"));
        if !self.sample_libraries.iter().any(|l| l.root == root) {
            let library = ui::SampleLibrary::new(NAME.to_string(), root.clone());
            self.sample_libraries.push(library);
            self.persist_sample_libraries();
        }
        self.sample_dir_cache.rescan(&root);
        self.sample_dir_cache.search.index(&root);
        self.browser_selection.sample = Some(root);
        self.browser_selection.scroll_to_selection = true;
    }
}

// Linux only: the stand-in `curl` is a shell script.
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;
