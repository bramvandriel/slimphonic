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
