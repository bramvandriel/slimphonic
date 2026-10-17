//! Loudness measurements (the 2026-10-17 re-balance, Bram: the waveforms'
//! and the filters' loudness differed a lot), run by hand:
//! `cargo test --release diag_loudness -- --ignored --nocapture --test-threads=1`.
//! Each prints a table of K-weighted loudness (ITU-R BS.1770, both channels
//! summed, in LUFS: `chaos_osc::loudness::KWeighting`): every waveform on
//! Osc 1 at its default Level, held at C3 and C4 and played as the factory
//! presets' phrase; every filter type at typical settings, relative to
//! Filter Off on the same source. `loudness_tests.rs` holds the relations
//! these numbers settled as assertions.

use super::test_support::{Ev, EventList, TestSynth};
use super::*;
use chaos_osc::basic::BasicWave;
use chaos_osc::loudness::KWeighting;
use chaos_osc::waveform::{names, OscWave, WAVEFORMS};
use chaos_osc::Kind;

pub(super) const SR: f64 = 48_000.0;
const BLOCK: usize = 256;
pub(super) const C3: i16 = 48;
pub(super) const C4: i16 = 60;
/// The factory presets' phrase velocity (100 of 127).
pub(super) const PHRASE_VELOCITY: f64 = 100.0 / 127.0;

fn frame(secs: f64) -> usize {
    (secs * SR).round() as usize
}

/// Renders `secs` with `patch` set at frame 0 and `notes` (frame, event)
/// each on its own frame.
pub(super) fn render(patch: &[Ev], notes: &[(usize, Ev)], secs: f64) -> (Vec<f32>, Vec<f32>) {
    let synth = TestSynth::new();
    let blocks = frame(secs).div_ceil(BLOCK);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for b in 0..blocks {
        let first = b * BLOCK;
        let mut events: Vec<(u32, Ev)> = Vec::new();
        if b == 0 {
            events.extend(patch.iter().map(|&ev| (0, ev)));
        }
        events.extend(
            notes
                .iter()
                .filter(|(at, _)| (first..first + BLOCK).contains(at))
                .map(|&(at, ev)| ((at - first) as u32, ev)),
        );
        synth.process(&mut l, &mut r, &EventList::timed(&events));
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

/// `note` held from frame 0 for `secs` at full velocity, Sustain 1 (so the
/// level is steady), `patch` over that.
pub(super) fn hold(patch: &[Ev], note: i16, secs: f64) -> (Vec<f32>, Vec<f32>) {
    let mut full = vec![Ev::Param(PARAM_SUSTAIN, 1.0)];
    full.extend_from_slice(patch);
    render(&full, &[(0, Ev::On(note, 1.0))], secs)
}

/// The steady loudness of a held note: K-weighted, both channels, from
/// 0.2 s (past the attack and decay) to the end. LUFS without gating.
pub(super) fn held_lufs(patch: &[Ev], note: i16) -> f64 {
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

/// The factory presets' phrase (`src/presets/triadic_factory.rs`): C3, E3,
/// G3, C4 one at a time (0.4 s each, 0.5 s apart), then the four as a
/// chord for 1.5 s, 5.5 s in all, at `PHRASE_VELOCITY`.
pub(super) fn phrase(patch: &[Ev]) -> (Vec<f32>, Vec<f32>) {
    const KEYS: [i16; 4] = [48, 52, 55, 60];
    let mut notes = Vec::new();
    for (i, &key) in KEYS.iter().enumerate() {
        let start = i as f64 * 0.5;
        notes.push((frame(start), Ev::On(key, PHRASE_VELOCITY)));
        notes.push((frame(start + 0.4), Ev::Off(key)));
    }
    for &key in &KEYS {
        notes.push((frame(2.0), Ev::On(key, PHRASE_VELOCITY)));
    }
    for &key in &KEYS {
        notes.push((frame(3.5), Ev::Off(key)));
    }
    notes.sort_by_key(|&(at, ev)| (at, matches!(ev, Ev::On(..))));
    render(patch, &notes, 5.5)
}

/// BS.1770-4 integrated loudness: 400 ms blocks, 75 % overlap, the −70
/// LUFS absolute gate, then the −10 LU relative gate.
pub(super) fn integrated_lufs(l: &[f32], r: &[f32]) -> f64 {
    let k = KWeighting::new(SR);
    let (kl, kr) = (k.filter(l), k.filter(r));
    let (len, hop) = (frame(0.4), frame(0.1));
    let mut blocks = Vec::new();
    let mut start = 0;
    while start + len <= kl.len() {
        let ms = |y: &[f64]| y[start..start + len].iter().map(|v| v * v).sum::<f64>() / len as f64;
        blocks.push(ms(&kl) + ms(&kr));
        start += hop;
    }
    let loud = |z: f64| -0.691 + 10.0 * z.max(1e-30).log10();
    let mean = |zs: &[f64]| zs.iter().sum::<f64>() / zs.len().max(1) as f64;
    let gated: Vec<f64> = blocks.into_iter().filter(|&z| loud(z) > -70.0).collect();
    let relative = loud(mean(&gated)) - 10.0;
    let kept: Vec<f64> = gated.into_iter().filter(|&z| loud(z) > relative).collect();
    loud(mean(&kept))
}

/// The sample peak of both channels, in dBFS.
pub(super) fn peak_dbfs(l: &[f32], r: &[f32]) -> f64 {
    let peak = l.iter().chain(r).fold(0.0f32, |m, s| m.max(s.abs()));
    20.0 * (peak as f64).max(1e-12).log10()
}

/// Osc 1 alone on `wave` at `freedom`.
pub(super) fn osc1(wave: OscWave, freedom: f64) -> Vec<Ev> {
    vec![
        Ev::Param(osc_wave(0), wave.index() as f64),
        Ev::Param(osc_freedom(0), freedom),
    ]
}

/// The Freedom values measured per waveform: Noise's slope at 0, 0.5, 1.
pub(super) fn freedoms(wave: OscWave) -> &'static [f64] {
    if wave == OscWave::Basic(BasicWave::Noise) {
        &[0.0, 0.5, 1.0]
    } else {
        &[0.0, 0.5]
    }
}

#[test]
#[ignore = "a measurement; run by hand"]
fn diag_loudness_waveforms() {
    println!("waveform             freedom  C3 held  C4 held   phrase  phrase peak");
    for (i, w) in WAVEFORMS.iter().enumerate() {
        for &freedom in freedoms(w.wave) {
            let patch = osc1(w.wave, freedom);
            let (l, r) = phrase(&patch);
            println!(
                "{:<20} {freedom:>7.1} {:>8.1} {:>8.1} {:>8.1} {:>12.1}",
                names(true)[i],
                held_lufs(&patch, C3),
                held_lufs(&patch, C4),
                integrated_lufs(&l, &r),
                peak_dbfs(&l, &r),
            );
        }
    }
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
    pub(super) fn events(self) -> [Ev; 3] {
        [
            Ev::Param(PARAM_FILTER_TYPE, self.filter_type as f64),
            Ev::Param(PARAM_FILTER_CUTOFF, self.cutoff),
            Ev::Param(PARAM_FILTER_RESONANCE, self.resonance),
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
pub(super) const FILTER_SETTINGS: [FilterSetting; 22] = [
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

/// The sources the filters are measured on: a saw, and chaos generators
/// held to the note and half free.
pub(super) fn filter_sources() -> Vec<(&'static str, Vec<Ev>)> {
    let chaos = |kind, freedom| osc1(OscWave::Chaos(kind), freedom);
    vec![
        ("saw", osc1(OscWave::Basic(BasicWave::Saw), 0.0)),
        ("block", osc1(OscWave::Basic(BasicWave::Block), 0.0)),
        ("Röss 0.5", chaos(Kind::Rossler, 0.5)),
        ("Duff 0.5", chaos(Kind::Duffing, 0.5)),
        ("Lor 0.5", chaos(Kind::Lorenz, 0.5)),
        ("Hén 0.5", chaos(Kind::Henon, 0.5)),
        ("Log 0.5", chaos(Kind::Logistic, 0.5)),
        ("Röss 1", chaos(Kind::Rossler, 1.0)),
        ("Duff 1", chaos(Kind::Duffing, 1.0)),
        ("Lor 1", chaos(Kind::Lorenz, 1.0)),
        ("Hén 1", chaos(Kind::Henon, 1.0)),
        ("Log 1", chaos(Kind::Logistic, 1.0)),
        ("Hén 0", chaos(Kind::Henon, 0.0)),
        ("noise", osc1(OscWave::Basic(BasicWave::Noise), 0.0)),
    ]
}

/// `setting` on `source` held at `note`, in LU against Filter Off.
pub(super) fn filter_relative(source: &[Ev], setting: FilterSetting, note: i16) -> f64 {
    let off = held_lufs(source, note);
    let mut patch = source.to_vec();
    patch.extend(setting.events());
    held_lufs(&patch, note) - off
}

#[test]
#[ignore = "a measurement; run by hand"]
fn diag_loudness_filters() {
    let sources = filter_sources();
    for note in [C3, C4] {
        print!("note {note:<4}");
        for (name, _) in &sources {
            print!(" {name:>8}");
        }
        println!();
        for s in FILTER_SETTINGS {
            print!("{:<9}", s.name);
            for (_, source) in &sources {
                print!(" {:>8.1}", filter_relative(source, s, note));
            }
            println!();
        }
    }
}

/// The default patch's chord (C3 E3 G3 C4 at full velocity): its
/// loudness and peak; and a few three-oscillator patches at 8 voices.
#[test]
#[ignore = "a measurement; run by hand"]
fn diag_loudness_patches() {
    for (name, patch) in typical_patches() {
        let (l, r) = phrase(&patch);
        let chord = render(&patch, &chord_notes(1.0), 2.0);
        println!(
            "{name:<28} phrase {:>6.1} LUFS, peak {:>5.1} dBFS; \
             chord (velocity 1) {:>6.1} LUFS, peak {:>5.1} dBFS",
            integrated_lufs(&l, &r),
            peak_dbfs(&l, &r),
            integrated_lufs(&chord.0, &chord.1),
            peak_dbfs(&chord.0, &chord.1),
        );
    }
}

/// C3, E3, G3 and C4 together from frame 0, held, at `velocity`.
pub(super) fn chord_notes(velocity: f64) -> Vec<(usize, Ev)> {
    [48, 52, 55, 60]
        .iter()
        .map(|&k| (0, Ev::On(k, velocity)))
        .collect()
}

/// The default patch and typical fuller ones.
pub(super) fn typical_patches() -> Vec<(&'static str, Vec<Ev>)> {
    let saw = OscWave::Basic(BasicWave::Saw).index() as f64;
    let triangle = OscWave::Basic(BasicWave::Triangle).index() as f64;
    let block = OscWave::Basic(BasicWave::Block).index() as f64;
    let three_saws = vec![
        Ev::Param(osc_level(1), 1.0),
        Ev::Param(osc_level(2), 1.0),
        Ev::Param(osc_fine(1), 7.0),
        Ev::Param(osc_fine(2), -7.0),
        Ev::Param(osc_wave(1), saw),
        Ev::Param(osc_wave(2), saw),
    ];
    let mut unison = three_saws.clone();
    unison.push(Ev::Param(PARAM_UNISON_VOICES, 7.0));
    let mixed = vec![
        Ev::Param(osc_level(0), 0.8),
        Ev::Param(osc_level(1), 0.6),
        Ev::Param(osc_level(2), 0.6),
        Ev::Param(osc_wave(1), OscWave::Chaos(Kind::Lorenz).index() as f64),
        Ev::Param(osc_wave(2), block),
        Ev::Param(osc_coarse(2), -12.0),
    ];
    let mut lp = three_saws.clone();
    lp.extend([
        Ev::Param(PARAM_FILTER_TYPE, 1.0),
        Ev::Param(PARAM_FILTER_CUTOFF, 1500.0),
        Ev::Param(PARAM_FILTER_RESONANCE, 40.0),
    ]);
    let moderate = vec![
        Ev::Param(osc_level(0), 0.6),
        Ev::Param(osc_level(1), 0.45),
        Ev::Param(osc_level(2), 0.35),
        Ev::Param(osc_wave(1), block),
        Ev::Param(osc_wave(2), triangle),
        Ev::Param(osc_fine(1), 5.0),
        Ev::Param(osc_coarse(2), 12.0),
    ];
    vec![
        ("default (Init)", vec![]),
        ("saw .6, block .45, tri .35", moderate),
        ("3 saws", three_saws),
        ("3 saws, Osc 3 unison 7", unison),
        ("saw + Lorenz + block sub", mixed),
        ("3 saws, LP 1.5 kHz R40", lp),
    ]
}
