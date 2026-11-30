//! A clip's `.mid` in the project folder is a pure function of the clip's own content: the
//! song's tempo, its meter and where the clip sits never reach its bytes.

use super::*;
use crate::midi_clip::{MidiNote, NoteExpressionKind as K};
use crate::InstrumentKind;
use eframe::egui;

/// A temp folder, removed on drop.
struct Rig(PathBuf);

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("slim_clipfile_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Rig(dir)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every `.mid` of a saved project, by file name.
fn mid_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(dir.join("midi"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "mid"))
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

fn note(id: u64, pitch: u8, start: f32, length: f32) -> MidiNote {
    MidiNote {
        id,
        note: pitch,
        start_beat: start,
        length_beats: length,
        velocity: 90,
        release_velocity: 64,
        expressions: Vec::new(),
    }
}

/// An app with one clip (fixed id, so two apps write the same file name) placed at `start`.
fn app_with_clip(start: f32) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    app.create_midi_clip(Some(synth));
    app.midi_library[0].id = 4242;
    app.create_midi_instance(synth, 4242, start);
    let mut tuned = note(2, 67, 2.25, 0.75);
    tuned.set_expression(K::Tuning, 1.5);
    tuned.set_expression(K::Pressure, 0.4);
    tuned.release_velocity = 100;
    *app.midi_library[0].notes = vec![note(1, 60, 0.0, 1.5), tuned];
    app
}

#[test]
fn a_clips_file_bytes_ignore_the_song_tempo_the_meter_and_where_the_clip_sits() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_clip(0.0);
        app.tempo_bpm = 120.0;
        let before = Rig::new("before");
        app.save_project_as(before.0.clone()).expect("save");

        app.tempo_bpm = 93.0;
        app.time_sig_num = 7;
        app.time_sig_den = 8;
        let track = app.tracks.len() - 1;
        app.tracks[track].midi_instances[0].start_beat = 13.0;
        let after = Rig::new("after");
        app.save_project_as(after.0.clone()).expect("save");

        assert_eq!(mid_files(&before.0), mid_files(&after.0));
    });
}

#[test]
fn two_songs_at_different_tempi_write_the_same_bytes_for_the_same_clip() {
    crate::settings::with_temp_config_home(|| {
        let (mut slow, mut fast) = (app_with_clip(0.0), app_with_clip(5.0));
        slow.tempo_bpm = 70.0;
        fast.tempo_bpm = 170.0;
        fast.time_sig_num = 3;
        fast.time_sig_den = 4;
        let (a, b) = (Rig::new("slow"), Rig::new("fast"));
        slow.save_project_as(a.0.clone()).expect("save");
        fast.save_project_as(b.0.clone()).expect("save");
        let (a, b) = (mid_files(&a.0), mid_files(&b.0));
        assert_eq!(a.len(), 1);
        assert_eq!(a, b);
    });
}

#[test]
fn a_clips_file_is_a_standard_midi_file_without_tempo_or_meter_events() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_clip(0.0);
        app.tempo_bpm = 150.0;
        let rig = Rig::new("valid");
        app.save_project_as(rig.0.clone()).expect("save");
        let (name, bytes) = mid_files(&rig.0).remove(0);
        assert_eq!(&bytes[..4], b"MThd");
        assert_eq!(&bytes[14..18], b"MTrk");
        let (contents, warnings) = midi_file::read_smf(&rig.0.join("midi").join(name)).unwrap();
        assert!(warnings.into_status_message("test").is_none());
        assert_eq!(contents.notes.len(), 2);
        assert_eq!(contents.tempo_bpm, None);
        assert_eq!(contents.time_signature, None);
    });
}

#[test]
fn a_clips_notes_survive_save_and_reopen_at_an_odd_tempo_and_meter() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_clip(3.0);
        app.midi_library[0].set_loop_markers(0.5, 3.5);
        app.tempo_bpm = 87.0;
        app.time_sig_num = 5;
        app.time_sig_den = 8;
        let rig = Rig::new("round_trip");
        app.save_project_as(rig.0.clone()).expect("save");
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(rig.0.clone()).expect("open");
        let clip = &reopened.midi_library[0];
        assert_eq!((clip.loop_start, clip.loop_end), (0.5, 3.5), "the loop");
        let notes = &clip.notes;
        assert_eq!(notes.len(), 2);
        assert_eq!(
            (notes[0].note, notes[0].start_beat, notes[0].length_beats),
            (60, 0.0, 1.5)
        );
        assert_eq!(notes[0].velocity, 90);
        assert_eq!(
            (notes[1].note, notes[1].start_beat, notes[1].length_beats),
            (67, 2.25, 0.75)
        );
        assert_eq!(notes[1].release_velocity, 100);
        assert_eq!(notes[1].expression(K::Tuning), 1.5);
        assert!((notes[1].expression(K::Pressure) - 0.4).abs() < 0.01);
    });
}

#[test]
fn a_generator_clips_file_is_the_same_whatever_the_meter() {
    use crate::midi_generator::GeneratorKind;
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
        let four = Rig::new("gen4");
        app.save_project_as(four.0.clone()).expect("save");
        app.time_sig_num = 7;
        app.time_sig_den = 8;
        app.rerender_generators();
        let seven = Rig::new("gen7");
        app.save_project_as(seven.0.clone()).expect("save");
        let notes_of = |app: &SlimphonicApp| -> Vec<(u8, f32, f32)> {
            let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
            clip.notes
                .iter()
                .map(|n| (n.note, n.start_beat, n.length_beats))
                .collect()
        };
        let before = notes_of(&app);
        assert!(!before.is_empty(), "the generator rendered notes");
        assert_eq!(mid_files(&four.0), mid_files(&seven.0));
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(seven.0.clone()).expect("open");
        assert!(reopened
            .midi_library
            .iter()
            .any(|c| c.id == id && c.generator.is_some()));
        assert_eq!(
            notes_of(&reopened),
            before,
            "its notes after reopening in 7/8"
        );
    });
}
