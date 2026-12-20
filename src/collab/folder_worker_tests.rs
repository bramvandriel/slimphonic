//! The folder worker: one rule of completeness for a piece on disk, a sweep that reads only what
//! moved, and an answer older than my last write dropped whole.

use super::folder_worker::{Ask, FolderNews, FolderWatch, Sweep};
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, PieceOnDisk};
use crate::{InstrumentKind, SlimphonicApp};
use std::path::Path;
use test_tmp::TestDir;

/// A saved song with a MIDI clip and a sample clip: their ids.
fn song(rig: &TestDir) -> (u64, u64) {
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
    (midi, app.sample_library[0].id)
}

fn read(dir: &Path, name: PieceName) -> PieceOnDisk {
    pieces::read_one(dir, name, &mut LoadWarnings::default())
}

fn ask(id: u64, dir: &Path, fresh: bool) -> Ask {
    Ask {
        id,
        dir: dir.to_path_buf(),
        nonce: 1,
        fresh,
    }
}

#[test]
fn a_piece_is_complete_when_every_file_its_manifest_names_is_there() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_complete");
        let (midi, sample) = song(&rig);
        let notes = rig.join(pieces::clip_notes_file(midi));
        let kept = std::fs::read(&notes).unwrap();
        let clip = PieceName::Clip(midi);
        assert!(matches!(read(&rig, clip), PieceOnDisk::Complete { .. }));
        std::fs::write(&notes, [kept.as_slice(), b"x"].concat()).unwrap();
        assert!(matches!(
            read(&rig, clip),
            PieceOnDisk::Arriving { have: 0, of: 1, .. }
        ));
        std::fs::remove_file(&notes).unwrap();
        assert!(matches!(
            read(&rig, clip),
            PieceOnDisk::Arriving { have: 0, of: 1, .. }
        ));
        std::fs::write(rig.join(pieces::clip_file(midi)), b"{").unwrap();
        let PieceOnDisk::Failed(reason) = read(&rig, clip) else {
            panic!("a truncated piece fails");
        };
        assert!(!reason.is_empty());
        // A sample is no manifest's business.
        std::fs::remove_dir_all(rig.join("samples")).unwrap();
        let read = read(&rig, PieceName::Clip(sample));
        assert!(matches!(read, PieceOnDisk::Complete { .. }));
    });
}

#[test]
fn a_sweep_reports_a_piece_once_complete_and_reads_nothing_that_did_not_move() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_sweep");
        let (midi, _) = song(&rig);
        let notes = rig.join(pieces::clip_notes_file(midi));
        let kept = std::fs::read(&notes).unwrap();
        std::fs::remove_file(&notes).unwrap();
        let mut sweep = Sweep::default();
        let found = |news: &FolderNews| {
            let clip = news
                .pieces
                .iter()
                .find(|(n, _)| *n == PieceName::Clip(midi));
            clip.map(|(_, read)| matches!(read, PieceOnDisk::Complete { .. }))
        };
        assert_eq!(found(&sweep.answer(&ask(1, &rig, false))), Some(false));
        std::fs::write(&notes, kept).unwrap();
        assert_eq!(found(&sweep.answer(&ask(2, &rig, false))), Some(true));
        assert!(sweep.answer(&ask(3, &rig, false)).pieces.is_empty());
        // Other bytes of the same size and time are not read: the stamp did not move.
        let song = rig.join(pieces::SONG_FILE);
        let (bytes, time) = (std::fs::read(&song).unwrap(), song.metadata().unwrap());
        std::fs::write(&song, vec![b'x'; bytes.len()]).unwrap();
        let file = std::fs::File::options().write(true).open(&song).unwrap();
        file.set_modified(time.modified().unwrap()).unwrap();
        assert!(sweep.answer(&ask(4, &rig, false)).pieces.is_empty());
        assert!(
            !sweep.answer(&ask(5, &rig, true)).pieces.is_empty(),
            "fresh reads all"
        );
    });
}

#[test]
fn an_answer_that_began_before_my_last_write_is_dropped_whole() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("slim_folder_worker_fence");
        song(&rig);
        let mut watch = FolderWatch::default();
        let answer = |watch: &mut FolderWatch| {
            for _ in 0..10_000 {
                let news = watch.take();
                if !watch.waiting {
                    return news;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("the worker never answered");
        };
        watch.ask(&rig, 1);
        watch.fence();
        assert!(answer(&mut watch).is_none());
        // The dropped answer had consumed the stamps: the next one reports every piece again.
        watch.ask(&rig, 1);
        let news = answer(&mut watch).expect("a later request is kept");
        assert!(!news.pieces.is_empty());
    });
}
