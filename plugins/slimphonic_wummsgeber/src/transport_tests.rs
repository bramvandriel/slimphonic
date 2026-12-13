//! The Wummsgeber reads the song clock through the shared helper
//! (`clap_plugin_support::host_transport`): under a tempo ramp its cycle
//! follows the ramp inside each block, so the output is the same at any
//! buffer size (within the host's per-block rounding).

use super::*;

const FS: f64 = 48_000.0;

/// One second of a 220 Hz sine through the default patch (synced to the
/// song) in blocks of `block`, the song ramping from 90 BPM by `inc` BPM
/// per frame from beat 0.
fn render(block: usize, inc: f64) -> Vec<f32> {
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    let n = FS as usize;
    let input: Vec<f32> = (0..n)
        .map(|i| (std::f64::consts::TAU * 220.0 * i as f64 / FS).sin() as f32 * 0.5)
        .collect();
    let mut out = Vec::with_capacity(n);
    let mut start = 0usize;
    while start < n {
        let len = block.min(n - start);
        let f = start as f64;
        let beats = (90.0 * f + inc * f * (f - 1.0).max(0.0) * 0.5) / (60.0 * FS);
        plugin.set_transport(beats, 90.0 + inc * f, inc);
        let (mut l, mut r) = (vec![0.0f32; len], vec![0.0f32; len]);
        let input = &input[start..start + len];
        plugin.process(Some((input, input)), &mut l, &mut r, &[]);
        out.extend_from_slice(&l);
        start += len;
    }
    out
}

fn difference_db(a: &[f32], b: &[f32]) -> f64 {
    let diff: f64 = a.iter().zip(b).map(|(x, y)| ((x - y) as f64).powi(2)).sum();
    let power: f64 = a.iter().map(|&x| (x as f64).powi(2)).sum();
    10.0 * (diff / power).log10()
}

#[test]
fn the_cycle_follows_a_tempo_ramp_at_any_buffer_size() {
    let inc = 0.002; // 90 to 186 BPM over the second
    let reference = render(256, inc);
    for block in [64, 1024] {
        let db = difference_db(&reference, &render(block, inc));
        assert!(db < -100.0, "block {block}: {db:.1} dB from 256");
    }
    // The ramp is heard: the same audio at a steady 90 BPM ducks elsewhere.
    assert!(difference_db(&reference, &render(256, 0.0)) > -40.0);
}

const BLOCK: usize = 512;

/// `blocks` blocks of constant 0.5 through `plugin`, each with the transport
/// `transport(block)` gives (`None`: stopped); returns the left channel.
fn dc_run(
    plugin: &clap_test_host::TestPlugin,
    blocks: usize,
    transport: impl Fn(usize) -> Option<f64>,
) -> Vec<f32> {
    let input = vec![0.5f32; BLOCK];
    let mut out = Vec::new();
    for b in 0..blocks {
        match transport(b) {
            Some(beats) => plugin.set_transport(beats, 120.0, 0.0),
            None => plugin.set_transport_tempo(None),
        }
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
        out.extend_from_slice(&l);
    }
    out
}

fn max_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// Mix 40 dB over a flat zero-level shape: a constant -40 dB duck.
fn flat_duck() -> clap_test_host::TestPlugin {
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[
        (PARAM_MIX, 40.0),
        (PARAM_SHAPE_POINTS, 2.0),
        (shape_param_id(0, ShapeField::Level), 0.0),
        (shape_param_id(1, ShapeField::Level), 0.0),
    ]);
    plugin
}

#[test]
fn a_stopped_song_passes_the_audio_unducked() {
    let out = dc_run(&flat_duck(), 8, |_| None);
    let bad = out.iter().position(|&s| s != 0.5);
    assert!(
        bad.is_none(),
        "frame {bad:?} ducked: {:?}",
        bad.map(|i| out[i])
    );
}

#[test]
fn stopping_mid_duck_and_playing_again_never_clicks() {
    let plugin = flat_duck();
    // Playing 8 blocks, stopped 8, playing 8 again.
    let out = dc_run(&plugin, 24, |b| (b / 8 != 1).then_some(b as f64));
    assert!(out[8 * BLOCK - 1] < 0.01, "ducked while playing");
    assert!(
        (out[16 * BLOCK - 1] - 0.5).abs() < 1e-4,
        "not back to unity"
    );
    assert!(out[24 * BLOCK - 1] < 0.01, "ducked again on play");
    let step = max_step(&out[BLOCK..]);
    assert!(step < 0.05, "step {step}");
}

#[test]
fn playing_from_mid_cycle_takes_the_gain_of_that_phase_without_a_click() {
    let mut instance = new_instance(std::ptr::null());
    let (shared, audio) = instance.parts_mut();
    audio.apply_derived_state(shared);
    for start in [0.37, 2.81] {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let stopped = dc_run(&plugin, 1, |_| None);
        let playing = dc_run(&plugin, 4, |b| Some(start + (b * BLOCK) as f64 * 2.0 / FS));
        let step = max_step(&[stopped, playing.clone()].concat());
        assert!(step < 0.05, "start {start}: step {step}");
        // Past the 1 ms smoothing the output is half the input times the gain.
        let want = 0.5
            * audio
                .engine
                .gain_linear_at_song_pos(start + 1000.0 * 2.0 / FS);
        let got = playing[1000];
        assert!((got - want).abs() < 0.02, "start {start}: {got} vs {want}");
    }
}
