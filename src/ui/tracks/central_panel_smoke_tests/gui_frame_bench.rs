//! Offline CPU benchmark of one populated GUI frame, run by hand:
//! `cargo test --release bench_gui_frame -- --ignored --nocapture --test-threads=1`.
//!
//! Draws the Mixer and the Tracks pane of `populated_app` headless, tessellation included, and
//! prints the mean and the minimum per frame. Compare builds by the minimum, old and new binary
//! alternated (this laptop's clocks swing 3x between runs); name the power profile with
//! `SLIMPHONIC_BENCH_PROFILE=$(powerprofilesctl get)`.

use super::*;
use std::time::Instant;

const WARMUP_FRAMES: usize = 100;
const FRAMES: usize = 1000;

#[test]
#[ignore = "benchmark: run by hand in release"]
fn bench_gui_frame() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let one_frame = |app: &mut SlimphonicApp| {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(&ctx, input, |ui| {
            app.draw_mixer(ui);
            app.draw_central_panel(ui);
        });
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        std::hint::black_box(meshes.len());
    };
    let profile = std::env::var("SLIMPHONIC_BENCH_PROFILE").unwrap_or_default();
    // Second pass: the same song with a clip 2,000 bars in, so the grid and ruler have a long
    // song to skip past.
    for (label, long_song) in [("short song", false), ("2000-bar song", true)] {
        if long_song {
            let track = 0;
            let clip = app.create_kept_midi_clip(Some(track));
            app.create_midi_instance(track, clip, 8000.0);
        }
        for _ in 0..WARMUP_FRAMES {
            one_frame(&mut app);
        }
        let mut times = Vec::with_capacity(FRAMES);
        for _ in 0..FRAMES {
            let start = Instant::now();
            one_frame(&mut app);
            times.push(start.elapsed().as_secs_f64() * 1e6);
        }
        let mean = times.iter().sum::<f64>() / FRAMES as f64;
        let min = times.iter().cloned().fold(f64::INFINITY, f64::min);
        println!("bench_gui_frame ({label}): mean {mean:.1} us, min {min:.1} us per frame ({FRAMES} frames, profile {profile})");
    }
    let _ = std::fs::remove_file(path);
}

/// `publish_midi_notes` over 64 tracks of 4,000 notes each: a frame where nothing changed (the
/// key matches) against a frame after an edit (everything rebuilt, as every frame did before
/// the key), interleaved. Same command as above.
#[test]
#[ignore = "benchmark: run by hand in release"]
fn bench_publish_midi_notes() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for t in 0..64u64 {
        let track = app.add_empty_instrument_track();
        let mut clip = crate::midi_clip::MidiClip::new(100 + t, format!("Clip {t}"));
        clip.notes = (0..4000u64)
            .map(|i| crate::midi_clip::MidiNote {
                id: i + 1,
                note: 36 + (i % 48) as u8,
                start_beat: i as f32 * 0.25,
                length_beats: 0.2,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            })
            .collect::<Vec<_>>()
            .into();
        app.midi_library.push(clip);
        app.create_midi_instance(track, 100 + t, 0.0);
    }
    app.publish_midi_notes(4.0);
    let (mut unchanged, mut edited) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..30 {
        let start = Instant::now();
        app.publish_midi_notes(4.0);
        unchanged = unchanged.min(start.elapsed().as_secs_f64() * 1e6);
        app.midi_library[0].notes.iter_mut().next();
        let start = Instant::now();
        app.publish_midi_notes(4.0);
        edited = edited.min(start.elapsed().as_secs_f64() * 1e6);
    }
    let profile = std::env::var("SLIMPHONIC_BENCH_PROFILE").unwrap_or_default();
    println!("bench_publish_midi_notes: unchanged {unchanged:.1} us, after an edit {edited:.1} us (min of 30, 64 tracks x 4000 notes, profile {profile})");
}
