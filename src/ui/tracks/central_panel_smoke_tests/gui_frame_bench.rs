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
        let output = crate::headless_frame::run_frame(&ctx, input, |ctx| {
            app.draw_mixer(ctx);
            app.draw_central_panel(ctx);
        });
        let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        std::hint::black_box(meshes.len());
    };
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
    let profile = std::env::var("SLIMPHONIC_BENCH_PROFILE").unwrap_or_default();
    println!("bench_gui_frame: mean {mean:.1} us, min {min:.1} us per frame ({FRAMES} frames, profile {profile})");
    let _ = std::fs::remove_file(path);
}
