//! The folder worker: one rule of completeness for a piece on disk, a sweep that reads only what
//! moved, an answer older than my last write dropped, and an answer dated from its asking.

use super::folder_worker::{Ask, FolderNews, FolderWatch, Sweep};
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, PieceOnDisk};
use crate::{InstrumentKind, SlimphonicApp};
use std::path::Path;
use std::time::{Duration, SystemTime};
use test_tmp::TestDir;

/// A saved song with a MIDI clip and a sample clip: the app and their ids.
fn song(rig: &TestDir) -> (SlimphonicApp, u64, u64) {
    let source = TestDir::new("slim_folder_worker_source");
    let wav = source.join("scratch.wav");
    wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.1; 480]).unwrap();
    let mut app = SlimphonicApp::for_test();
    app.save.samples = crate::project::SamplesChoice::Collect;
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let midi = app.create_midi_clip(Some(synth));
    app.create_midi_instance(synth, midi, 0.0);
    let sampler = app.add_track(InstrumentKind::Sample);
    app.create_sample_instance(sampler, &wav, 0.0);
    app.save_project_as(rig.to_path_buf()).expect("save");
    let sample = app.sample_library[0].id;
    (app, midi, sample)
}

/// How many companions a piece has of how many its manifest names; `None` for a refused piece.
fn counts(dir: &Path, name: PieceName) -> Option<(usize, usize)> {
    match pieces::read_one(dir, name, &mut LoadWarnings::default()) {
        PieceOnDisk::Read { have, of, .. } => Some((have, of)),
        PieceOnDisk::Failed(reason) => {
            assert!(!reason.is_empty());
            None
        }
    }
}

/// Every piece file as old as a settled one.
fn backdate(dir: &Path) {
    let old = SystemTime::now() - Duration::from_secs(60);
    for name in pieces::piece_names(dir, &mut LoadWarnings::default()) {
        let file = std::fs::File::options()
            .write(true)
            .open(dir.join(name.file()));
        file.unwrap().set_modified(old).unwrap();
    }
}

fn ask(dir: &Path) -> Ask {
    Ask {
        dir: dir.to_path_buf(),
        nonce: 1,
    }
}

#[test]
fn a_piece_is_complete_when_every_file_its_manifest_names_is_there() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_complete");
        let (_app, midi, sample) = song(&rig);
        let notes = rig.join(pieces::clip_notes_file(midi));
        let kept = std::fs::read(&notes).unwrap();
        let clip = PieceName::Clip(midi);
        let file = rig.join(pieces::clip_file(midi));
        let piece = std::fs::read(&file).unwrap();
        assert_eq!(counts(&rig, clip), Some((1, 1)));
        std::fs::write(&notes, [kept.as_slice(), b"x"].concat()).unwrap();
        assert_eq!(counts(&rig, clip), Some((0, 1)), "other bytes");
        std::fs::remove_file(&notes).unwrap();
        assert_eq!(counts(&rig, clip), Some((0, 1)), "missing");
        // A link is no companion.
        let target = rig.join("elsewhere.mid");
        std::fs::write(&target, &kept).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &notes).unwrap();
            assert_eq!(counts(&rig, clip), Some((0, 1)), "a link");
            std::fs::remove_file(&notes).unwrap();
        }
        // A tombstone expects none of the files it still names.
        std::fs::write(&file, pieces::tombstone(&piece).unwrap()).unwrap();
        assert_eq!(counts(&rig, clip), Some((0, 0)), "deleted");
        std::fs::write(&file, b"{").unwrap();
        assert_eq!(counts(&rig, clip), None, "does not parse");
        // A sample is no manifest's business.
        std::fs::remove_dir_all(rig.join("samples")).unwrap();
        assert_eq!(counts(&rig, PieceName::Clip(sample)), Some((0, 0)));
    });
}

#[test]
fn a_sweep_reads_what_moved_and_what_is_unsettled_and_nothing_else() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_sweep");
        let (_app, midi, _) = song(&rig);
        let notes = rig.join(pieces::clip_notes_file(midi));
        let file = rig.join(pieces::clip_file(midi));
        let kept = std::fs::read(&notes).unwrap();
        std::fs::remove_file(&notes).unwrap();
        let mut sweep = Sweep::default();
        let clip = |sweep: &mut Sweep| {
            let news: FolderNews = sweep.answer(&ask(&rig));
            let mut found = news.pieces.into_iter();
            let found = found.find(|(n, _)| *n == PieceName::Clip(midi));
            found.map(|(_, read)| match read {
                PieceOnDisk::Read { have, of, .. } => have == of,
                PieceOnDisk::Failed(_) => false,
            })
        };
        assert_eq!(clip(&mut sweep), Some(false), "arriving");
        assert_eq!(clip(&mut sweep), Some(false), "a young file is read again");
        backdate(&rig);
        assert_eq!(clip(&mut sweep), Some(false), "its stamp moved");
        assert_eq!(clip(&mut sweep), Some(false), "arriving is read again");
        std::fs::write(&notes, kept).unwrap();
        assert_eq!(clip(&mut sweep), Some(true), "complete once it is there");
        assert!(sweep.answer(&ask(&rig)).pieces.is_empty());
        // Other bytes of the same size and time are not read: the stamp did not move.
        let song = rig.join(pieces::SONG_FILE);
        let (bytes, time) = (std::fs::read(&song).unwrap(), song.metadata().unwrap());
        std::fs::write(&song, vec![b'x'; bytes.len()]).unwrap();
        let open = std::fs::File::options().write(true).open(&song).unwrap();
        open.set_modified(time.modified().unwrap()).unwrap();
        assert!(sweep.answer(&ask(&rig)).pieces.is_empty());
        std::fs::write(&file, b"{").unwrap();
        backdate(&rig);
        assert_eq!(clip(&mut sweep), Some(false), "a refused piece");
        assert_eq!(clip(&mut sweep), Some(false), "is read again");
    });
}

fn answer(watch: &mut FolderWatch) -> Option<FolderNews> {
    for _ in 0..10_000 {
        let news = watch.take();
        if !watch.waiting {
            return news;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the worker never answered");
}

#[test]
fn a_request_in_flight_when_i_write_is_let_go_and_the_next_reports_everything() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_fence");
        song(&rig);
        let mut watch = FolderWatch::default();
        watch.ask(&rig, 1, 0.0);
        watch.fence();
        assert!(answer(&mut watch).is_none());
        watch.ask(&rig, 1, 1.0);
        assert!(!answer(&mut watch)
            .expect("a later request")
            .pieces
            .is_empty());
    });
}

#[test]
fn an_answer_is_as_old_as_its_asking_and_a_hung_folder_is_waited_for_at_the_poll_pace() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_age");
        let (mut app, _, _) = song(&rig);
        app.ui_time = 7.0;
        app.presence_frame();
        app.save.presence.last_poll = f64::NEG_INFINITY;
        // The answer is taken long after it was asked: the table counts from the asking.
        app.ui_time = 100.0;
        for _ in 0..10_000 {
            app.presence_frame();
            if app.save.presence.last_poll == 7.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(app.save.presence.last_poll, 7.0);
        // A request that never answers does not make the window ask for frames at full rate.
        app.save.folder = Default::default();
        app.save.folder.waiting = true;
        app.ui_time = 50.0;
        let due = app.presence_frame().unwrap();
        assert_eq!(due, crate::project::presence::POLL_SECS);
    });
}
