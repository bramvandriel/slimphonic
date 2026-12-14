//! What a save costs on a big project: 8 synths, 100 clips of 64 notes, one 50 MB sample.
//! `cargo test --release bench_save_project_cost -- --ignored --nocapture`.

use super::*;
use crate::midi_clip::MidiNote;
use crate::InstrumentKind;

#[test]
#[ignore]
fn bench_save_project_cost() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::for_test();
        let synths: Vec<usize> = (0..8)
            .map(|_| app.add_track(InstrumentKind::TriadicSynth))
            .collect();
        for n in 0..100 {
            let track = synths[n % synths.len()];
            let clip = app.create_midi_clip(Some(track));
            app.create_midi_instance(track, clip, (n / 8) as f32 * 4.0);
            let library = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
            *library.notes = (0..64)
                .map(|i| MidiNote {
                    id: i + 1,
                    note: 36 + (i % 48) as u8,
                    start_beat: i as f32 * 0.25,
                    length_beats: 0.25,
                    velocity: 90,
                    release_velocity: 64,
                    expressions: Vec::new(),
                })
                .collect();
        }
        let samples = app.add_track(InstrumentKind::Sample);
        // 25 million mono 16-bit frames: 50 MB.
        let wav = crate::app_samples::sample_clip_instance_tests::temp_wav(
            "save_cost",
            44100,
            25_000_000,
        );
        app.create_sample_instance(samples, &wav, 0.0);

        let dir = std::env::temp_dir().join(format!("slim_save_cost_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let timed = |label: &str, f: &mut dyn FnMut()| {
            let start = std::time::Instant::now();
            f();
            println!("[save cost] {label}: {:?}", start.elapsed());
        };
        timed("first save as (with the sample copy)", &mut || {
            app.save_project_as(dir.clone()).expect("save as");
        });
        timed("second save (nothing changed)", &mut || {
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save");
        });
        app.midi_library[0].notes.pop();
        timed("third save (one clip changed)", &mut || {
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save");
        });
        // The first look encodes every clip; the poll pays what the second does.
        app.watch_pieces(true);
        timed("a look", &mut || app.watch_pieces(true));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&wav).ok();
    });
}
