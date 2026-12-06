//! The rig for several machines: each a whole app on a thread of its own (so thread-locals such
//! as the edit revision, the test ids and the settings root stay its own), with its own settings
//! root and its own copy of one song folder. Files travel between the copies only through
//! `Rig::deliver`, in the order the test picks; `Rig::frame` advances one simulated clock.

use crate::app_busy_tests::frame_on;
use crate::SlimphonicApp;
use eframe::egui;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use test_tmp::TestDir;

type Job = Box<dyn FnOnce(&mut SlimphonicApp, &egui::Context) + Send>;

/// One app on its own thread. Calls run in lockstep: `run` returns when the app has answered.
pub(super) struct Machine {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// This machine's copy of the song folder.
    pub(super) folder: TestDir,
}

impl Machine {
    fn start(name: &str) -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (ready, started) = mpsc::channel();
        // One process, one real host name: each machine is a computer of its own.
        let host = format!("machine {name}");
        let thread = std::thread::spawn(move || {
            crate::settings::with_temp_config_home(|| {
                crate::app_state::use_random_ids_on_this_thread();
                let mut app = SlimphonicApp::for_test();
                app.save.marker.nonce = crate::app_state::random_id();
                app.save.presence.host = host;
                let ctx = egui::Context::default();
                ready.send(()).ok();
                for job in inbox {
                    job(&mut app, &ctx);
                }
                app.remove_session_marker();
            });
        });
        started.recv().expect("the machine starts");
        Self {
            jobs: Some(jobs),
            thread: Some(thread),
            folder: TestDir::new(&format!("slimphonic_rig_{name}")),
        }
    }

    /// Runs `job` on the machine's thread and returns its answer.
    pub(super) fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut SlimphonicApp, &egui::Context) -> R + Send + 'static,
    ) -> R {
        let (reply, answer) = mpsc::channel();
        let job: Job = Box::new(move |app, ctx| {
            reply.send(job(app, ctx)).ok();
        });
        self.jobs
            .as_ref()
            .unwrap()
            .send(job)
            .expect("the machine runs");
        answer.recv().expect("the job panicked on the machine")
    }

    /// Runs frames until the app's busy queue (saves, opens, the jobs behind the busy cursor) is
    /// empty; nothing is slept on.
    pub(super) fn settle(&self, time: f64) {
        for _ in 0..20 {
            let again = self.run(move |app, ctx| {
                let out = frame_on(
                    app,
                    ctx,
                    egui::ViewportId::ROOT,
                    Some(time),
                    Vec::new(),
                    |_| {},
                );
                out.platform_output.cursor_icon == egui::CursorIcon::Wait
            });
            if !again {
                return;
            }
        }
        panic!("the machine never settled");
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// The order `deliver` sends the changed files in.
#[derive(Clone, Copy)]
pub(super) enum Order {
    /// Oldest write first; a delete after the writes.
    Written,
    Reversed,
    /// Files under `locks/` or ending `.lock` before the rest, each group as written.
    LocksFirst,
    LocksLast,
    /// `.json` pieces before every other file, each group as written.
    PiecesBeforeStates,
    /// A fixed pseudo-random order from the seed.
    Seeded(u64),
    /// As written, except this file, which stays pending for a later delivery.
    Withhold(&'static str),
}

/// One file's change: its new bytes, or `None` when it was deleted.
struct Change {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    written: std::time::SystemTime,
}

fn is_lock(path: &Path) -> bool {
    path.starts_with("locks") || path.extension().is_some_and(|e| e == "lock")
}

fn is_piece(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
}

fn ordered(mut changes: Vec<Change>, order: Order) -> Vec<Change> {
    changes.sort_by(|a, b| (a.written, &a.path).cmp(&(b.written, &b.path)));
    match order {
        Order::Written => {}
        Order::Reversed => changes.reverse(),
        Order::LocksFirst => changes.sort_by_key(|c| !is_lock(&c.path)),
        Order::LocksLast => changes.sort_by_key(|c| is_lock(&c.path)),
        Order::PiecesBeforeStates => changes.sort_by_key(|c| !is_piece(&c.path)),
        Order::Seeded(seed) => {
            // A tiny LCG (Knuth's constants), a Fisher-Yates shuffle.
            let mut state = seed;
            for i in (1..changes.len()).rev() {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                changes.swap(i, (state >> 33) as usize % (i + 1));
            }
        }
        Order::Withhold(path) => changes.retain(|c| c.path != Path::new(path)),
    }
    changes
}

/// Every file under `dir` with its bytes, by path relative to `dir`.
fn scan(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    fn walk(
        root: &Path,
        at: &Path,
        found: &mut BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)>,
    ) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, found);
            } else if let Ok(bytes) = std::fs::read(&path) {
                let written = entry.metadata().and_then(|m| m.modified()).unwrap();
                found.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    (bytes, written),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, dir, &mut found);
    found
}

/// The machines, one clock and the sync service between the song folders. What travels is
/// every file under the song folder (pieces, companions, samples, and later locks and people);
/// the machine's side file and folder live under its settings root, outside the song folder,
/// and stay put as they do on a real synced folder.
pub(super) struct Rig {
    pub(super) machines: Vec<Machine>,
    /// The simulated clock, in seconds, every machine's frames read.
    pub(super) now: f64,
    /// Per machine: the folder as of the last delivery.
    known: Vec<BTreeMap<PathBuf, Vec<u8>>>,
}

impl Rig {
    /// `count` machines holding the same saved, empty song.
    pub(super) fn new(count: usize) -> Self {
        let machines: Vec<Machine> = (0..count).map(|n| Machine::start(&n.to_string())).collect();
        let first = machines[0].folder.to_path_buf();
        machines[0].run(move |app, _| app.save_project_as(first).map(drop).expect("first save"));
        let mut rig = Self {
            machines,
            now: 0.0,
            known: vec![BTreeMap::new(); count],
        };
        for (n, machine) in rig.machines.iter().enumerate().skip(1) {
            for (path, (bytes, _)) in scan(&rig.machines[0].folder) {
                write_file(&machine.folder, &path, &bytes);
            }
            // The copy as it is before the open: the open's own people file is a change.
            rig.known[n] = Self::contents(machine);
            let folder = machine.folder.to_path_buf();
            machine.run(move |app, _| app.open_project(folder).expect("open the copy"));
        }
        rig.known[0] = Self::contents(&rig.machines[0]);
        rig
    }

    fn contents(machine: &Machine) -> BTreeMap<PathBuf, Vec<u8>> {
        scan(&machine.folder)
            .into_iter()
            .map(|(p, (b, _))| (p, b))
            .collect()
    }

    /// Advances the clock by `secs` and runs one frame of machine `n` with `events`.
    pub(super) fn frame(&mut self, n: usize, secs: f64, events: Vec<egui::Event>) {
        self.now += secs;
        let time = self.now;
        self.machines[n].run(move |app, ctx| {
            frame_on(app, ctx, egui::ViewportId::ROOT, Some(time), events, |_| {});
        });
    }

    /// Copies what changed in each folder since the last delivery to the others, in `order`
    /// (writes and deletes). Where two machines changed one file, the later in the order wins
    /// in every folder, except that an edit always beats a delete of the same file, as a real
    /// sync service keeps the edited file. Returns the paths in the order they went.
    pub(super) fn deliver(&mut self, order: Order) -> Vec<PathBuf> {
        let mut changes = Vec::new();
        for (machine, known) in self.machines.iter().zip(&self.known) {
            let now = scan(&machine.folder);
            for (path, (bytes, written)) in &now {
                if known.get(path) != Some(bytes) {
                    let bytes = Some(bytes.clone());
                    changes.push(Change {
                        path: path.clone(),
                        bytes,
                        written: *written,
                    });
                }
            }
            for path in known.keys().filter(|p| !now.contains_key(*p)) {
                let written = std::time::SystemTime::now();
                changes.push(Change {
                    path: path.clone(),
                    bytes: None,
                    written,
                });
            }
        }
        let changes = ordered(changes, order);
        let mut winners: BTreeMap<&Path, &Change> = BTreeMap::new();
        for change in &changes {
            let edited = winners
                .get(change.path.as_path())
                .is_some_and(|w| w.bytes.is_some());
            if change.bytes.is_some() || !edited {
                winners.insert(&change.path, change);
            }
        }
        for (machine, known) in self.machines.iter().zip(&mut self.known) {
            for change in winners.values() {
                match &change.bytes {
                    Some(bytes) => {
                        write_file(&machine.folder, &change.path, bytes);
                        known.insert(change.path.clone(), bytes.clone());
                    }
                    None => {
                        std::fs::remove_file(machine.folder.join(&change.path)).ok();
                        known.remove(&change.path);
                    }
                }
            }
        }
        changes.into_iter().map(|c| c.path).collect()
    }

    /// What a sync service does on a clash: machine `to` gets machine `from`'s `piece` as
    /// `<name> (conflicted copy).json` beside it, and it travels with the next delivery.
    pub(super) fn conflicted_copy(&self, from: usize, to: usize, piece: &Path) {
        let bytes = std::fs::read(self.machines[from].folder.join(piece)).expect("the piece");
        let name = format!(
            "{} (conflicted copy).json",
            piece.file_stem().unwrap().to_string_lossy()
        );
        write_file(
            &self.machines[to].folder,
            &piece.with_file_name(name),
            &bytes,
        );
    }
}

fn write_file(folder: &Path, path: &Path, bytes: &[u8]) {
    let to = folder.join(path);
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::write(to, bytes).unwrap();
}

#[test]
fn two_machines_see_each_others_files_only_after_a_delivery() {
    let mut rig = Rig::new(2);
    rig.machines[0].run(|app, _| {
        app.add_track(crate::InstrumentKind::Bus);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
    });
    rig.machines[0].settle(rig.now);
    let files = |rig: &Rig, n: usize| Rig::contents(&rig.machines[n]);
    assert_ne!(files(&rig, 0), files(&rig, 1), "B has not heard yet");
    rig.deliver(Order::Written);
    assert_eq!(files(&rig, 0), files(&rig, 1));
}

#[test]
fn a_clock_advance_of_130_seconds_reaches_the_machines_ui_time() {
    let mut rig = Rig::new(2);
    rig.frame(1, 1.0, Vec::new());
    rig.frame(1, 130.0, Vec::new());
    assert_eq!(rig.machines[1].run(|app, _| app.ui_time), 131.0);
    assert_eq!(
        rig.machines[0].run(|app, _| app.ui_time),
        0.0,
        "a machine's own frames"
    );
}

#[test]
fn machines_keep_their_own_ids_and_edit_revisions() {
    let rig = Rig::new(2);
    let add = |n: usize| {
        rig.machines[n].run(|app, _| {
            let before = crate::edit_history::edit_revision();
            let idx = app.add_track(crate::InstrumentKind::Bus);
            (
                app.tracks[idx].id,
                before,
                crate::edit_history::edit_revision(),
            )
        })
    };
    let (a_id, a_before, a_after) = add(0);
    let (b_id, b_before, b_after) = add(1);
    assert_ne!(a_id, b_id);
    assert_ne!(a_before, a_after, "an edit moves its machine's revision");
    assert_eq!(
        b_before, a_before,
        "B started where A did, not after A's edit"
    );
    assert_eq!(b_after, a_after);
    let a_now = rig.machines[0].run(|_, _| crate::edit_history::edit_revision());
    assert_eq!(a_now, a_after, "B's edit did not move A's revision");
}

#[test]
fn every_order_sends_the_changed_files_in_its_sequence() {
    const FILES: [&str; 4] = ["s.state", "a.json", "locks/x.lock", "b.json"];
    let table: [(Order, Vec<&str>); 7] = [
        (
            Order::Written,
            vec!["s.state", "a.json", "locks/x.lock", "b.json"],
        ),
        (
            Order::Reversed,
            vec!["b.json", "locks/x.lock", "a.json", "s.state"],
        ),
        (
            Order::LocksFirst,
            vec!["locks/x.lock", "s.state", "a.json", "b.json"],
        ),
        (
            Order::LocksLast,
            vec!["s.state", "a.json", "b.json", "locks/x.lock"],
        ),
        (
            Order::PiecesBeforeStates,
            vec!["a.json", "b.json", "s.state", "locks/x.lock"],
        ),
        (
            Order::Seeded(2),
            vec!["a.json", "locks/x.lock", "b.json", "s.state"],
        ),
        (
            Order::Withhold("a.json"),
            vec!["s.state", "locks/x.lock", "b.json"],
        ),
    ];
    for (order, expected) in table {
        let changes = FILES
            .iter()
            .enumerate()
            .map(|(n, name)| Change {
                path: PathBuf::from(name),
                bytes: Some(Vec::new()),
                written: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1 + n as u64),
            })
            .collect();
        let sent: Vec<_> = ordered(changes, order)
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert_eq!(sent, expected.iter().map(PathBuf::from).collect::<Vec<_>>());
    }
}

#[test]
fn a_delivery_carries_deletes_and_conflicted_copies_and_an_edit_beats_a_delete() {
    let mut rig = Rig::new(2);
    write_file(&rig.machines[0].folder, Path::new("a.json"), b"{}");
    write_file(&rig.machines[0].folder, Path::new("e.json"), b"{}");
    rig.deliver(Order::Written);
    std::fs::remove_file(rig.machines[0].folder.join("a.json")).unwrap();
    rig.conflicted_copy(1, 0, Path::new("a.json"));
    let sent = rig.deliver(Order::Written);
    assert_eq!(
        sent,
        [
            PathBuf::from("a (conflicted copy).json"),
            PathBuf::from("a.json")
        ]
    );
    assert!(
        !rig.machines[1].folder.join("a.json").exists(),
        "the delete arrived"
    );
    assert!(rig.machines[1]
        .folder
        .join("a (conflicted copy).json")
        .exists());
    std::fs::remove_file(rig.machines[0].folder.join("e.json")).unwrap();
    write_file(&rig.machines[1].folder, Path::new("e.json"), b"edited");
    rig.deliver(Order::Written);
    assert_eq!(
        std::fs::read(rig.machines[0].folder.join("e.json")).unwrap(),
        b"edited"
    );
}

/// A has the song open (its people file delivered), then B opens its copy.
fn rig_where_b_opened_the_song_a_has_open() -> Rig {
    let mut rig = Rig::new(2);
    rig.frame(0, 1.0, Vec::new());
    rig.deliver(Order::Written);
    let folder = rig.machines[1].folder.to_path_buf();
    rig.machines[1].run(move |app, _| {
        // B's first open (in `Rig::new`) was before A's file arrived; this one is the test's.
        app.reset_to_blank_project();
        app.presence_frame();
        app.open_project(folder).expect("open");
    });
    rig
}

fn is_read_only(rig: &Rig, n: usize) -> bool {
    rig.machines[n].run(|app, _| app.save.read_only.is_some())
}

#[test]
fn another_computers_song_stays_read_only_while_its_heartbeat_arrives_and_opens_when_it_closes() {
    let mut rig = rig_where_b_opened_the_song_a_has_open();
    assert!(is_read_only(&rig, 1), "B opened A's song read-only");
    let before = Rig::contents(&rig.machines[1]);
    rig.machines[1].run(|app, _| {
        app.add_track(crate::InstrumentKind::Bus);
    });
    rig.frame(1, 120.0, Vec::new());
    assert_eq!(
        Rig::contents(&rig.machines[1]),
        before,
        "nothing of B's in the folder"
    );
    // A's heartbeat reaches B.
    rig.frame(0, 0.0, Vec::new());
    rig.deliver(Order::Written);
    rig.frame(1, 5.0, Vec::new());
    assert!(is_read_only(&rig, 1), "a moving counter is a live session");
    // A closes; the sync service carries the vanished file.
    rig.machines[0].run(|app, ctx| app.quit_now(ctx));
    rig.deliver(Order::Written);
    rig.frame(1, 5.0, Vec::new());
    assert!(!is_read_only(&rig, 1), "writable by itself");
    assert!(Rig::contents(&rig.machines[1])
        .keys()
        .any(|p| p.starts_with("people")));
}

#[test]
fn a_session_that_never_heartbeats_again_is_gone_after_150_seconds() {
    let mut rig = rig_where_b_opened_the_song_a_has_open();
    rig.frame(1, 148.0, Vec::new());
    assert!(is_read_only(&rig, 1), "149 s after B first saw the file");
    rig.frame(1, 5.0, Vec::new());
    assert!(!is_read_only(&rig, 1), "past 150 s");
}
