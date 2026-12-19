//! Loudness measuring helpers for `loudness_tests.rs` (K-weighted, ITU-R BS.1770, both channels
//! summed, in LUFS: `chaos_osc::loudness::KWeighting`): render a patch, hold or play notes,
//! read the level.

use super::plugin_tests::{env_all, new_synth, param};
use super::*;
use chaos_osc::loudness::KWeighting;
use chaos_osc::waveform::OscWave;
use clap_test_host::{EventList, TimedEvent};

pub(super) const SR: f64 = 48_000.0;
const BLOCK: usize = 256;
pub(super) const C3: i16 = 48;
pub(super) const C4: i16 = 60;

fn frame(secs: f64) -> usize {
    (secs * SR).round() as usize
}

/// Renders `secs` with `patch` set at frame 0 and `notes` (frame, event)
/// each on its own frame.
pub(super) fn render(
    patch: &[TimedEvent],
    notes: &[(usize, TimedEvent)],
    secs: f64,
) -> (Vec<f32>, Vec<f32>) {
    let synth = new_synth();
    let blocks = frame(secs).div_ceil(BLOCK);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let first = b * BLOCK;
        let mut events: Vec<TimedEvent> = Vec::new();
        if b == 0 {
            events.extend_from_slice(patch);
        }
        events.extend(
            notes
                .iter()
                .filter(|(at, _)| (first..first + BLOCK).contains(at))
                .map(|&(at, ev)| ev.at((at - first) as u32)),
        );
        synth.process_events(None, &mut l, &mut r, &EventList::new(&events));
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

/// `note` held from frame 0 for `secs` at full velocity, Sustain 1 (so the
/// level is steady), `patch` over that.
pub(super) fn hold(patch: &[TimedEvent], note: i16, secs: f64) -> (Vec<f32>, Vec<f32>) {
    let mut full = env_all(ENV_SUSTAIN, 1.0).to_vec();
    full.extend_from_slice(patch);
    render(&full, &[(0, TimedEvent::On(0, note, 1.0))], secs)
}

/// The steady loudness of a held note: K-weighted, both channels, from
/// 0.2 s (past the attack and decay) to the end. LUFS without gating.
pub(super) fn held_lufs(patch: &[TimedEvent], note: i16) -> f64 {
    let (l, r) = hold(patch, note, 1.2);
    lufs(&l[frame(0.2)..], &r[frame(0.2)..])
}

/// K-weighted loudness of a stereo stretch, ungated (−0.691 + 10·log10 of
/// the summed channel mean squares).
pub(super) fn lufs(l: &[f32], r: &[f32]) -> f64 {
    let k = KWeighting::new(SR);
    let ms = |x: &[f32]| {
        let y = k.filter(x);
        y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64
    };
    -0.691 + 10.0 * (ms(l) + ms(r)).max(1e-30).log10()
}

/// The sample peak of both channels, in dBFS.
pub(super) fn peak_dbfs(l: &[f32], r: &[f32]) -> f64 {
    let peak = l.iter().chain(r).fold(0.0f32, |m, s| m.max(s.abs()));
    20.0 * (peak as f64).max(1e-12).log10()
}

/// Osc 1 alone on `wave` at `freedom`.
pub(super) fn osc1(wave: OscWave, freedom: f64) -> Vec<TimedEvent> {
    vec![
        param(osc_wave(0), wave.index() as f64),
        param(osc_freedom(0), freedom),
    ]
}

/// A filter setting as params: Filter Type, Cutoff, Resonance (Mix 100).
#[derive(Clone, Copy)]
pub(super) struct FilterSetting {
    pub(super) name: &'static str,
    pub(super) filter_type: i32,
    pub(super) cutoff: f64,
    pub(super) resonance: f64,
}

impl FilterSetting {
    pub(super) fn events(self) -> [TimedEvent; 3] {
        [
            param(PARAM_FILTER_TYPE, self.filter_type as f64),
            param(PARAM_FILTER_CUTOFF, self.cutoff),
            param(PARAM_FILTER_RESONANCE, self.resonance),
        ]
    }
}

const fn setting(
    name: &'static str,
    filter_type: i32,
    cutoff: f64,
    resonance: f64,
) -> FilterSetting {
    FilterSetting {
        name,
        filter_type,
        cutoff,
        resonance,
    }
}

/// The typical settings: the SVF types at a 1 kHz cutoff, the combs with
/// the cutoff open (their low-pass then does nothing).
pub(super) const FILTER_SETTINGS: [FilterSetting; 25] = [
    setting("LPx2 R50", 8, 1000.0, 50.0),
    setting("HPx2 R50", 9, 500.0, 50.0),
    setting("BPx2 R50", 10, 1000.0, 50.0),
    setting("LP  R0", 1, 1000.0, 0.0),
    setting("LP  R50", 1, 1000.0, 50.0),
    setting("LP  R90", 1, 1000.0, 90.0),
    setting("HP  R0", 2, 1000.0, 0.0),
    setting("HP  R50", 2, 1000.0, 50.0),
    setting("HP  R90", 2, 1000.0, 90.0),
    setting("HP500 R0", 2, 500.0, 0.0),
    setting("HP500 R50", 2, 500.0, 50.0),
    setting("HP250 R0", 2, 250.0, 0.0),
    setting("HP250 R50", 2, 250.0, 50.0),
    setting("HP250 R90", 2, 250.0, 90.0),
    setting("BP  R0", 3, 1000.0, 0.0),
    setting("BP  R50", 3, 1000.0, 50.0),
    setting("BP  R90", 3, 1000.0, 90.0),
    setting("C1  R50", FILTER_C1, 20_000.0, 50.0),
    setting("C1  R75", FILTER_C1, 20_000.0, 75.0),
    setting("C1x2 R50", FILTER_C1_TWICE, 20_000.0, 50.0),
    setting("C1x2 R75", FILTER_C1_TWICE, 20_000.0, 75.0),
    setting("C2  R50", FILTER_C2, 20_000.0, 50.0),
    setting("C2  R75", FILTER_C2, 20_000.0, 75.0),
    setting("C2x2 R50", FILTER_C2_TWICE, 20_000.0, 50.0),
    setting("C2x2 R75", FILTER_C2_TWICE, 20_000.0, 75.0),
];

/// `setting` on `source` held at `note`, in LU against Filter Off.
pub(super) fn filter_relative(source: &[TimedEvent], setting: FilterSetting, note: i16) -> f64 {
    let off = held_lufs(source, note);
    let mut patch = source.to_vec();
    patch.extend(setting.events());
    held_lufs(&patch, note) - off
}

/// C3, E3, G3 and C4 together from frame 0, held, at `velocity`.
pub(super) fn chord_notes(velocity: f64) -> Vec<(usize, TimedEvent)> {
    [48, 52, 55, 60]
        .iter()
        .map(|&k| (0, TimedEvent::On(0, k, velocity)))
        .collect()
}
