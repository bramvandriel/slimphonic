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

#[test]
fn after_a_delivery_both_machines_name_the_content_of_every_piece() {
    let mut rig = Rig::new(2);
    rig.machines[0].run(|app, _| {
        app.add_track(crate::InstrumentKind::Bus);
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("A saves");
    });
    rig.frame(0, 1.0, Vec::new());
    rig.deliver(Order::Written);
    for machine in &rig.machines {
        crate::app_locks_tests::assert_content_names_the_files(&machine.folder);
    }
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
        app.presence_settled();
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

/// Computer A's song: an instrument, a Bus with a plugin effect three times (each off its
/// defaults, the middle one automated), an Input Bus with its take track and a MIDI Output Bus
/// with its send track (ports kept in A's own file), an armed Recording track bound to a device.
fn song_of_a(app: &mut SlimphonicApp) {
    use crate::app_bus_hardware::{HardwareKind, PortPick, Signal};
    use crate::parameters::{ParameterId, ParameterOwner};
    use crate::ui::bus_window::BusAction::{SetKind, SetPort, SetSignal};
    use crate::InstrumentKind as Kind;
    let probe = crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::test_probe_tests::probe_info(),
    ));
    app.add_track(Kind::Sampler);
    let bus = app.add_track(Kind::Bus);
    let chain = app.tracks[bus].track.clone();
    for n in 0..3 {
        app.add_effect_to_chain(&chain.effects, &probe);
        let c = &chain.effects.snapshot()[n].controls[0];
        c.value
            .set(c.min() + (c.max() - c.min()) * (n + 1) as f32 / 4.0);
    }
    let auto = app.add_automation_track();
    let owner = ParameterOwner::TrackEffect(app.tracks[bus].id, chain.effects.snapshot()[1].id);
    assert!(app.add_automation_target(auto, ParameterId::PluginParam(owner, 0)));
    let rec = app.add_track(Kind::Recording);
    app.tracks[rec].audio_input = Some(crate::AudioInputBinding {
        origin: crate::InputOrigin::Device {
            source_id: "alsa_input.a".into(),
            source_channels: 2,
            source_name: None,
        },
        channels: crate::audio_input::InputChannels::Stereo(0, 1),
        display_name: "A's card".into(),
        arm: crate::ArmState::WithDaw,
    });
    let audio = PortPick::Audio {
        device: "Card".into(),
        ports: vec!["Input 1".into(), "Input 2".into()],
    };
    let midi = PortPick::Midi {
        id: crate::midi::DeviceId::new("a-synth".to_string()),
        channel: 1,
    };
    for (kind, signal, port) in [
        (HardwareKind::Input, Signal::Audio, audio),
        (HardwareKind::Output, Signal::Midi, midi),
    ] {
        let id = app.add_track(Kind::Bus);
        let id = app.tracks[id].id;
        app.apply_bus_action(id, SetKind(Some(kind)));
        app.apply_bus_action(id, SetSignal(signal));
        app.apply_bus_action(id, SetPort(Some(port)));
        app.ensure_child_track(id).expect("a take or send track");
    }
}

/// The Master effect's state file, which the rig's engine-less apps never load.
fn master_state() -> String {
    format!("master/{}.clapstate", "a".repeat(64))
}

#[test]
fn a_computer_without_the_plugin_or_the_hardware_never_changes_what_others_set() {
    use crate::app_state::SaveTier::{Full, Manual, Model};
    use crate::project::pieces::{lane_file, sound_file};
    // What B does (given the withheld state file's path), and the one piece of the song it may
    // change: (track, which piece).
    type Row = (
        &'static str,
        fn(&mut SlimphonicApp, &[String]),
        Option<(usize, fn(u64) -> String)>,
    );
    let rows: [Row; 8] = [
        (
            "save by hand",
            |a, _| drop(a.save_project(Manual).expect("B saves")),
            None,
        ),
        (
            "autosave, everything",
            |a, _| drop(a.save_project(Full).expect("B saves")),
            None,
        ),
        (
            "autosave, the model",
            |a, _| drop(a.save_project(Model).expect("B saves")),
            None,
        ),
        // The song's own choice of where samples live is all this row changes.
        (
            "collect samples",
            |a, _| {
                a.collect_samples();
                assert_eq!(a.save.samples, crate::project::SamplesChoice::Collect);
            },
            None,
        ),
        (
            "edit another track",
            |a, _| {
                a.rename_tracks(&[2], "Renamed");
                drop(a.save_project(Manual).expect("B saves"));
            },
            Some((2, lane_file)),
        ),
        (
            "edit the piece holding the missing effect",
            |a, _| {
                let c = &a.tracks[1].track.effects.snapshot()[0].controls[0];
                c.value.set(c.max());
                drop(a.save_project(Manual).expect("B saves"));
            },
            Some((1, sound_file)),
        ),
        (
            "save as",
            |a, withheld| {
                let copy = TestDir::new("slimphonic_rig_copy");
                // A state file that is a link to a file elsewhere is not copied.
                std::fs::write(copy.join("outside"), b"secret").unwrap();
                let link = a.save.home.dir().join(&withheld[0]);
                std::os::unix::fs::symlink(copy.join("outside"), link).unwrap();
                a.save_project_as(copy.join("song")).expect("B saves as");
                assert!(
                    !copy.join("song").join(&withheld[0]).exists(),
                    "no copy of a link"
                );
                let (dir, text) = (
                    copy.join("song"),
                    crate::project::saved_text(&copy.join("song")),
                );
                assert!(
                    dir.join(master_state()).is_file(),
                    "the Master's state comes along"
                );
                assert!(
                    withheld.iter().all(|w| text.contains(w)),
                    "the unread states are named"
                );
            },
            None,
        ),
        (
            "removed and undone",
            |a, _| {
                let (id, role) = (a.tracks[1].id, a.tracks[1].track.effects.role());
                let slot = a.tracks[1].track.effects.snapshot()[2].id;
                a.remove_effect(crate::EffectChainId::track(id, role), slot);
                drop(a.save_project(Manual).expect("B saves"));
                a.undo();
                drop(a.save_project(Manual).expect("B saves"));
            },
            None,
        ),
    ];
    for (row, action, changed) in rows {
        let mut rig = Rig::new(2);
        rig.machines[0].run(|app, _| {
            song_of_a(app);
            app.save_project(Manual).expect("A saves");
        });
        // B lacks the instrument's and the last two effects' plugin: only their ids differ.
        // The rig has no audio engine: the Master's effect, set by hand, is one nothing loads.
        let master_state = master_state();
        std::fs::create_dir_all(rig.machines[0].folder.join("master")).unwrap();
        std::fs::write(rig.machines[0].folder.join(&master_state), b"master state").unwrap();
        let master_effect = serde_json::json!({
            "id": 77, "bypassed": false, "sidechain_source_track_id": null,
            "midi_source_track_id": null,
            "plugin": {"source": {"format": "Clap", "plugin_path": "/none.clap",
                                  "plugin_id": "unknown.plugin.id"},
                       "display_name": "Master fx", "params": [["Gain", 0.5]],
                       "state_path": master_state},
        });
        crate::project::edit_every_piece(&rig.machines[0].folder, |json| {
            for at in [
                "/instrument/plugin/source",
                "/effects/1/plugin/source",
                "/effects/2/plugin/source",
            ] {
                if let Some(source) = json.pointer_mut(at) {
                    source["plugin_id"] = "unknown.plugin.id".into();
                }
            }
            if let Some(master) = json.get_mut("master_effects") {
                master.as_array_mut().unwrap().push(master_effect.clone());
            }
        });
        let edited = Rig::contents(&rig.machines[0]);
        // The edit reorders keys; A saving it once more gives the bytes a save writes.
        let folder = rig.machines[0].folder.to_path_buf();
        rig.machines[0].run(move |app, _| {
            app.open_project(folder).expect("A opens");
            app.save_project(Manual).expect("A saves again");
        });
        let from_a = Rig::contents(&rig.machines[0]);
        rig.deliver(Order::Written);
        let folder = rig.machines[1].folder.to_path_buf();
        // A record of the Sampler's (0) or the Bus's (1) sound piece, at a JSON pointer.
        let sounds = [0, 1].map(|n| {
            let id = crate::project::saved_lanes(&rig.machines[0].folder)[n].id;
            PathBuf::from(crate::project::pieces::sound_file(id))
        });
        let record = |files: &BTreeMap<PathBuf, Vec<u8>>, n: usize, at: &str| {
            let piece: serde_json::Value = serde_json::from_slice(&files[&sounds[n]]).unwrap();
            piece["piece"].pointer(at).unwrap().clone()
        };
        // The instrument's and the last effect's state files have not reached B yet.
        let withheld = [
            (0, "/instrument/plugin/state_path"),
            (1, "/effects/2/plugin/state_path"),
        ]
        .map(|(n, at)| record(&edited, n, at).as_str().unwrap().to_string());
        for file in &withheld {
            std::fs::remove_file(rig.machines[1].folder.join(file)).expect("a state file");
        }
        rig.machines[1].run(move |app, _| {
            app.open_project(folder).expect("B opens");
            let missing = |n: usize| app.tracks[1].track.effects.snapshot()[n].missing.is_some();
            assert!(
                missing(1) && missing(2) && !missing(0) && app.tracks[0].slot.missing().is_some(),
                "B lacks the instrument and those two plugins"
            );
        });
        let named = withheld.clone();
        rig.machines[1].run(move |app, _| action(app, &named));
        rig.machines[1].settle(rig.now);
        let from_b = Rig::contents(&rig.machines[1]);
        let dir = rig.machines[0].folder.to_path_buf();
        let piece_of = |n: usize, file: fn(u64) -> String| {
            let file = crate::project::track_piece(&dir, n, file);
            file.strip_prefix(&dir).unwrap().to_path_buf()
        };
        let piece = changed.map(|(n, file)| piece_of(n, file));
        for (path, bytes) in &from_a {
            let kept = from_b.get(path) == Some(bytes);
            assert!(
                kept || piece.as_ref() == Some(path)
                    || withheld.iter().any(|w| path == Path::new(w))
                    || (row == "collect samples" && path == Path::new("song.json")),
                "{row}: {path:?} changed"
            );
        }
        if let Some(path) = &piece {
            assert_ne!(from_b[path], from_a[path], "{row}: B did edit that piece");
        }
        // A missing plugin keeps its record, parameters and state path, in its place.
        for (n, at) in [(0, "/instrument"), (1, "/effects/1"), (1, "/effects/2")] {
            assert!(
                record(&edited, n, at)["plugin"]["state_path"].is_string(),
                "{row}: a state"
            );
            assert_eq!(
                record(&edited, n, at),
                record(&from_b, n, at),
                "{row}: missing {at}"
            );
        }
        // So does the Master's, which no engine loads.
        let master = |files: &BTreeMap<PathBuf, Vec<u8>>| -> serde_json::Value {
            let piece: serde_json::Value =
                serde_json::from_slice(&files[Path::new("master/master.json")]).unwrap();
            piece["piece"]["master_effects"].clone()
        };
        assert_eq!(
            master(&edited),
            master(&from_b),
            "{row}: the Master's effect"
        );
    }
}
