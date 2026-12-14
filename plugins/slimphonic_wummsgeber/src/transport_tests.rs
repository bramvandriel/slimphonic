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

/// A constant -40 dB duck (`lows_only_tests::full_duck`).
fn flat_duck() -> clap_test_host::TestPlugin {
    let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&super::lows_only_tests::full_duck());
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
fn a_stopped_song_holds_the_readout_at_the_end_of_the_cycle() {
    let plugin = flat_duck();
    let phase = |plugin: &clap_test_host::TestPlugin| {
        let mut out = ClapEnvelopePhase::default();
        assert!(unsafe { envelope_phase_get(plugin.ptr(), &mut out) });
        out.phase
    };
    dc_run(&plugin, 2, |b| Some(b as f64 * 0.1));
    assert!(phase(&plugin) < 1.0, "playing");
    dc_run(&plugin, 2, |_| None);
    assert_eq!(phase(&plugin), 1.0, "stopped");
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
    let step = out[BLOCK..]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(step < 0.05, "step {step}");
}
