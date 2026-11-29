use super::*;
use clap_test_host::{TestPlugin, TimedEvent};
use pitch_detect::PitchTracker;
use std::f64::consts::TAU;

pub(crate) const SR: u32 = 48_000;
pub(crate) const SRF: f64 = SR as f64;
pub(crate) const A3: f64 = 220.0;
/// The pitch classes of A alone.
pub(crate) const ONLY_A: f64 = (1 << 9) as f64;

pub(crate) fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

pub(crate) fn set(p: &TestPlugin, values: &[(u32, f64)]) {
    p.flush_values(values);
}

/// The host's restart: what it does after `request_restart`.
pub(crate) fn restart(p: &TestPlugin, sample_rate: f64) {
    unsafe {
        let raw = p.ptr();
        ((*raw).stop_processing)(raw);
        ((*raw).deactivate)(raw);
        assert!(((*raw).activate)(raw, sample_rate, 1, 8192));
        assert!(((*raw).start_processing)(raw));
    }
}

/// A synthetic vowel: an impulse train at `f0_at(t)` through three resonators (the formants
/// of an "ah"), peak 0.5.
pub(crate) fn vowel_at(rate: f64, frames: usize, f0_at: impl Fn(f64) -> f64) -> Vec<f32> {
    let mut res: Vec<(f64, f64, f64, f64)> = [(700.0, 130.0), (1200.0, 70.0), (2600.0, 160.0)]
        .iter()
        .map(|&(f, bw)| {
            let r = (-std::f64::consts::PI * bw / rate).exp();
            (2.0 * r * (TAU * f / rate).cos(), -r * r, 0.0, 0.0)
        })
        .collect();
    let mut phase = 0.0f64;
    let mut out: Vec<f32> = (0..frames)
        .map(|n| {
            phase += f0_at(n as f64 / rate) / rate;
            let pulse = if phase >= 1.0 {
                phase -= 1.0;
                1.0
            } else {
                0.0
            };
            res.iter_mut()
                .map(|(a1, a2, y1, y2)| {
                    let y = pulse + *a1 * *y1 + *a2 * *y2;
                    *y2 = *y1;
                    *y1 = y;
                    y
                })
                .sum::<f64>() as f32
        })
        .collect();
    let top = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    out.iter_mut().for_each(|s| *s *= 0.5 / top);
    out
}

pub(crate) fn vowel(f0: f64, seconds: f64) -> Vec<f32> {
    vowel_at(SRF, (SRF * seconds) as usize, |_| f0)
}

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..frames)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1 << 24) as f32 * 0.6 - 0.3
        })
        .collect()
}

/// `left`/`right` through `p` in host blocks of `block` frames; the output of both channels.
fn render(p: &TestPlugin, left: &[f32], right: &[f32], block: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut out_l, mut out_r) = (vec![0.0; left.len()], vec![0.0; left.len()]);
    let mut from = 0;
    while from < left.len() {
        let to = (from + block).min(left.len());
        p.process(
            Some((&left[from..to], &right[from..to])),
            &mut out_l[from..to],
            &mut out_r[from..to],
            &[],
        );
        from = to;
    }
    (out_l, out_r)
}

fn mono(x: &[f32], p: &TestPlugin) -> Vec<f32> {
    render(p, x, x, 512).0
}

pub(crate) fn cents(hz: f64, reference: f64) -> f64 {
    1200.0 * (hz / reference).log2()
}

/// The median pitch error in cents of `x`'s voiced estimates after `from` frames.
pub(crate) fn median_cents_from(x: &[f32], from: usize, reference_hz: f64) -> f64 {
    let mut tracker = PitchTracker::new(SR, 100.0, 1000.0);
    let mut errors = Vec::new();
    for chunk in x.chunks(512) {
        tracker.process(chunk, |e| {
            if e.voiced && e.frame as usize > from {
                errors.push(cents(e.f0_hz as f64, reference_hz));
            }
        });
    }
    assert!(errors.len() > 20, "only {} voiced estimates", errors.len());
    errors.sort_by(f64::total_cmp);
    errors[errors.len() / 2]
}

/// [`median_cents_from`] at any rate.
fn median_cents_at(rate: u32, x: &[f32], from: usize, reference_hz: f64) -> f64 {
    let mut tracker = PitchTracker::new(rate, 100.0, 1000.0);
    let mut errors = Vec::new();
    for chunk in x.chunks(256) {
        tracker.process(chunk, |e| {
            if e.voiced && e.frame as usize > from {
                errors.push(cents(e.f0_hz as f64, reference_hz));
            }
        });
    }
    assert!(errors.len() > 20, "only {} voiced estimates", errors.len());
    errors.sort_by(f64::total_cmp);
    errors[errors.len() / 2]
}

pub(crate) fn fast_latency() -> usize {
    engine::Engine::new(SR, Mode::Fast).latency_in(Mode::Fast) as usize
}

pub(crate) fn precise_latency() -> usize {
    stretch::pitch::latency_frames(SR) as usize
}

/// The frame of the largest output sample.
fn peak_at(x: &[f32]) -> usize {
    x.iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map_or(0, |(i, _)| i)
}

// parameters and state

/// `(name, min, max, default, stepped, automatable)` in id order, written out once more
/// here as the plan's table.
#[allow(clippy::type_complexity)]
const TABLE: [(&str, f64, f64, f64, bool, bool); 10] = [
    ("Notes", 0.0, 4095.0, 1717.0, true, false),
    ("Glide", 0.0, 400.0, 25.0, false, true),
    ("Amount", 0.0, 100.0, 100.0, false, true),
    ("Humanize", 0.0, 100.0, 0.0, false, true),
    ("Vibrato", 0.0, 100.0, 0.0, false, true),
    ("Hold", 0.0, 100.0, 30.0, false, true),
    ("Voice", -6.0, 6.0, 0.0, false, true),
    ("MIDI", 0.0, 1.0, 0.0, true, true),
    ("Linger", 0.0, 2000.0, 250.0, false, true),
    ("Mode", 0.0, 1.0, 0.0, true, false),
];

#[test]
fn flags_match_table() {
    assert_eq!(PARAM_COUNT as usize, TABLE.len());
    for (id, &(name, min, max, default, stepped, automatable)) in TABLE.iter().enumerate() {
        let spec = Shared::spec(id as u32).expect("a spec per id");
        let what = format!("{name} (id {id})");
        assert_eq!(spec.name, name, "{what}");
        assert_eq!(
            (spec.min, spec.max, spec.default),
            (min, max, default),
            "{what}"
        );
        assert_eq!(spec.is_stepped(), stepped, "{what}: stepped");
        assert_eq!(
            spec.flags & CLAP_PARAM_IS_AUTOMATABLE != 0,
            automatable,
            "{what}: automatable"
        );
        assert_eq!(
            spec.flags & !(CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE),
            0
        );
    }
    // Through the ABI, as a host reads them.
    let p = plugin();
    let reported = p.params();
    assert_eq!(reported.len(), TABLE.len());
    for (&(id, min, max), row) in reported.iter().zip(&TABLE) {
        assert_eq!(
            (id as usize, min, max),
            (reported[id as usize].0 as usize, row.1, row.2)
        );
    }
    assert_eq!(
        p.stepped_params(),
        vec![PARAM_NOTES, PARAM_MIDI, PARAM_MODE]
    );
    for (id, row) in TABLE.iter().enumerate() {
        assert_eq!(p.get_value(id as u32), Some(row.3), "{} at start", row.0);
    }
    // The default set is D minor.
    let notes = TABLE[0].3 as u32;
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let set: Vec<&str> = (0..12)
        .filter(|&n| notes >> n & 1 == 1)
        .map(|n| names[n])
        .collect();
    assert_eq!(set, ["C", "D", "E", "F", "G", "A", "A#"]);
}

#[test]
fn every_parameter_text_round_trips() {
    clap_plugin_support::assert_param_text_round_trips::<Shared>();
    let text = |id, v| Shared::value_to_text(id, v).unwrap();
    assert_eq!(text(PARAM_LINGER, 2000.0), "Latch");
    assert_eq!(text(PARAM_LINGER, 1990.0), "Latch");
    assert_eq!(text(PARAM_LINGER, 1989.0), "1989 ms");
    assert_eq!(Shared::text_to_value(PARAM_LINGER, "latch"), Some(2000.0));
    assert_eq!(text(PARAM_LINGER, 250.0), "250 ms");
    assert_eq!(Shared::text_to_value(PARAM_LINGER, "250 ms"), Some(250.0));
    assert_eq!(text(PARAM_GLIDE, 25.0), "25 ms");
    assert_eq!(text(PARAM_MODE, 1.0), "Precise");
}

#[test]
fn state_round_trips_every_parameter() {
    let p = plugin();
    let values: Vec<(u32, f64)> = (0..PARAM_COUNT)
        .map(|id| {
            let spec = Shared::spec(id).unwrap();
            let v = spec.min + 0.37 * (spec.max - spec.min);
            (id, if spec.is_stepped() { v.round() } else { v })
        })
        .collect();
    set(&p, &values);
    let bytes = p.save().expect("state");
    let fresh = plugin();
    assert!(fresh.load(&bytes));
    for (id, v) in values {
        assert_eq!(fresh.get_value(id), Some(v as f32 as f64), "param {id}");
    }
    assert_eq!(fresh.save().unwrap(), bytes, "saved twice, the same bytes");
}

#[test]
fn a_hostile_state_is_refused_and_changes_nothing() {
    let p = plugin();
    set(
        &p,
        &[(PARAM_NOTES, 77.0), (PARAM_GLIDE, 123.0), (PARAM_MODE, 1.0)],
    );
    let before: Vec<Option<f64>> = (0..PARAM_COUNT).map(|id| p.get_value(id)).collect();
    let good = p.save().unwrap();

    let mut wrong_magic = good.clone();
    wrong_magic[0] ^= 0xFF;
    let mut wrong_version = good.clone();
    wrong_version[4] = 9;
    // What the build before milliseconds saved: its Linger meant sixteenths.
    let mut sixteenths_state = good.clone();
    sixteenths_state[4] = 1;
    let mut wrong_count = good.clone();
    wrong_count[8] = PARAM_COUNT as u8 + 1;
    let mut long = good.clone();
    long.push(0);
    let mut hostile_values = good.clone();
    // Every value a NaN: refused or defaulted, never stored as NaN.
    for chunk in hostile_values[12..].chunks_mut(8) {
        chunk.copy_from_slice(&f64::NAN.to_le_bytes());
    }
    let refused = [
        wrong_magic,
        wrong_version,
        sixteenths_state,
        wrong_count,
        long,
        good[..good.len() - 3].to_vec(),
        good[..11].to_vec(),
        Vec::new(),
        b"GATE\x01\x00\x00\x00".to_vec(),
    ];
    for (i, blob) in refused.iter().enumerate() {
        assert!(!p.load(blob), "blob {i} was accepted");
        let after: Vec<Option<f64>> = (0..PARAM_COUNT).map(|id| p.get_value(id)).collect();
        assert_eq!(after, before, "blob {i} changed a parameter");
    }
    // A valid blob of non-finite values becomes defaults: nothing holds a NaN.
    p.load(&hostile_values);
    for id in 0..PARAM_COUNT {
        assert!(p.get_value(id).unwrap().is_finite(), "param {id}");
    }
}

// latency and restart

#[test]
fn mode_change_restarts_once_and_reports_new_latency() {
    let p = plugin();
    let impulse = |at: usize, len: usize| {
        let mut x = vec![0.0f32; len];
        x[at] = 0.5;
        x
    };
    // Fast: the reported figure is the measured delay of an impulse.
    let x = impulse(3000, 16_000);
    let fast = p.latency().unwrap() as usize;
    assert_eq!(fast, fast_latency());
    assert_eq!(peak_at(&mono(&x, &p)) - 3000, fast);
    assert_eq!(p.restart_requests(), 0, "no restart without a change");

    set(&p, &[(PARAM_MODE, 1.0)]);
    for _ in 0..4 {
        mono(&vec![0.0; 2048], &p);
    }
    assert_eq!(p.restart_requests(), 1, "one change, one restart");
    restart(&p, SRF);
    let precise = p.latency().unwrap() as usize;
    assert_eq!(precise, precise_latency());
    assert_ne!(precise, fast);
    assert_eq!(peak_at(&mono(&impulse(3000, 16_000), &p)) - 3000, precise);
    assert_eq!(p.restart_requests(), 1, "the restart itself asks for none");

    set(&p, &[(PARAM_MODE, 0.0)]);
    mono(&vec![0.0; 512], &p);
    assert_eq!(p.restart_requests(), 2, "a change back is a change");
    restart(&p, SRF);
    assert_eq!(p.latency().unwrap() as usize, fast);
}

#[test]
fn the_engine_reports_each_modes_latency_at_every_rate() {
    for rate in [44_100u32, 48_000, 96_000] {
        let e = engine::Engine::new(rate, Mode::Fast);
        assert_eq!(
            e.latency_in(Mode::Precise) as usize,
            stretch::pitch::latency_frames(rate)
        );
        assert!(e.latency_in(Mode::Fast) < e.latency_in(Mode::Precise));
        println!(
            "{rate} Hz: Fast {} frames ({:.1} ms), Precise {} frames ({:.1} ms), ring {} entries",
            e.latency_in(Mode::Fast),
            1000.0 * e.latency_in(Mode::Fast) as f64 / rate as f64,
            e.latency_in(Mode::Precise),
            1000.0 * e.latency_in(Mode::Precise) as f64 / rate as f64,
            e.ring_capacity(),
        );
    }
}

// the correction

#[test]
fn a_flat_sung_tone_is_pulled_to_the_nearest_enabled_note() {
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, 0.0)]);
    let flat = A3 * 2f64.powf(-30.0 / 1200.0);
    let x = vowel(flat, 2.0);
    let out = mono(&x, &p);
    let error = median_cents_from(&out, SR as usize, A3);
    println!("30 cents flat of A3: output median error {error:.2} cents");
    assert!(error.abs() < 5.0, "{error} cents off A3");
    // Without the pull the same input is where it was.
    let untouched = median_cents_from(&x, SR as usize, A3);
    assert!((untouched + 30.0).abs() < 5.0, "{untouched}");
}

#[test]
fn a_note_not_in_the_set_is_pulled_to_its_nearest_neighbour_in_the_set() {
    // C and A: G3 (196 Hz) is 200 cents under A3 and 500 under C4; C#3 (140 Hz) is nearest C3.
    let c3 = 130.8128;
    for (heard, target) in [(196.0, A3), (140.0, c3)] {
        let p = plugin();
        set(&p, &[(PARAM_NOTES, (1 | 1 << 9) as f64), (PARAM_MIDI, 0.0)]);
        let out = mono(&vowel(heard, 2.0), &p);
        let error = median_cents_from(&out, SR as usize, target);
        println!("{heard} Hz towards {target:.1} Hz: {error:.2} cents");
        assert!(
            error.abs() < 5.0,
            "{heard} Hz ended {error} cents off {target}"
        );
    }
}

#[test]
fn all_notes_off_in_the_mask_passes_the_input_untouched() {
    let p = plugin();
    set(&p, &[(PARAM_NOTES, 0.0)]);
    let x = vowel(A3 * 0.97, 1.0);
    let out = mono(&x, &p);
    let d = fast_latency();
    let worst = (d..x.len())
        .map(|t| (out[t] - x[t - d]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "{worst}");
}

#[test]
fn midi_is_off_by_default() {
    let p = plugin();
    let spec = Shared::spec(PARAM_MIDI).expect("a spec");
    assert_eq!(spec.default, 0.0);
    let _ = p;
}

#[test]
fn a_voice_off_pitch_is_corrected_by_default_with_nothing_played() {
    // MIDI Off is the default: the Notes set is the target, so a voice 30 cents off A moves.
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A)]);
    let x = vowel(A3 * 2f64.powf(-30.0 / 1200.0), 1.0);
    let out = mono(&x, &p);
    let d = fast_latency();
    let worst = (d..x.len())
        .map(|t| (out[t] - x[t - d]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst > 1e-2, "{worst}");
}

#[test]
fn from_midi_with_nothing_played_passes_the_voice_untouched() {
    // The Notes set is no fallback with MIDI On: a voice 30 cents off A comes out as the
    // delayed input, exactly.
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, 1.0)]);
    let x = vowel(A3 * 2f64.powf(-30.0 / 1200.0), 1.0);
    let out = mono(&x, &p);
    let d = fast_latency();
    let worst = (d..x.len())
        .map(|t| (out[t] - x[t - d]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "{worst}");
}

#[test]
fn unvoiced_input_is_the_delayed_input() {
    let p = plugin();
    let x = noise(SR as usize, 7);
    let out = mono(&x, &p);
    let d = fast_latency();
    let worst = (d..x.len())
        .map(|t| (out[t] - x[t - d]).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "{worst}");
}

// chunking and sizes

#[test]
fn whole_and_split_blocks_are_identical() {
    let left = vowel_at(SRF, SR as usize * 2, |t| {
        200.0 * 2f64.powf(0.2 * (TAU * 5.0 * t).sin() / 12.0)
    });
    let right: Vec<f32> = left.iter().map(|s| s * 0.6).collect();
    let mut reference: Option<(Vec<f32>, Vec<f32>)> = None;
    for block in [64, 1024, 4096, 8192] {
        let p = plugin();
        set(
            &p,
            &[
                (PARAM_NOTES, (1 << 9 | 1 << 11) as f64),
                (PARAM_VOICE, 2.0),
                (PARAM_MIDI, 0.0),
            ],
        );
        let out = render(&p, &left, &right, block);
        match &reference {
            None => reference = Some(out),
            Some(first) => assert!(*first == out, "block {block} differs from block 64"),
        }
    }
}

#[test]
fn a_notes_change_lands_on_its_own_frame() {
    let x = vowel(190.0, 0.5);
    let n = 6000;
    let at = 2500;
    let run = |split: bool| {
        let p = plugin();
        set(&p, &[(PARAM_MIDI, 0.0)]);
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let event = |time| TimedEvent::Param(time, PARAM_NOTES, ONLY_A);
        if split {
            p.process_timed(Some((&x[..at], &x[..at])), &mut l[..at], &mut r[..at], &[]);
            p.process_timed(
                Some((&x[at..n], &x[at..n])),
                &mut l[at..],
                &mut r[at..],
                &[event(0)],
            );
        } else {
            p.process_timed(
                Some((&x[..n], &x[..n])),
                &mut l,
                &mut r,
                &[event(at as u32)],
            );
        }
        l
    };
    assert!(run(false) == run(true));
}

#[test]
fn a_block_of_8192_frames_at_96_khz_is_safe() {
    for mode in [0.0, 1.0] {
        let p = plugin();
        set(&p, &[(PARAM_MODE, mode)]);
        restart(&p, 96_000.0);
        let x = vowel_at(96_000.0, 8192 * 3, |_| 210.0);
        let mut out = vec![0.0f32; x.len()];
        let mut other = vec![0.0f32; x.len()];
        for (i, chunk) in x.chunks(8192).enumerate() {
            let span = i * 8192..i * 8192 + chunk.len();
            p.process(
                Some((chunk, chunk)),
                &mut out[span.clone()],
                &mut other[span],
                &[],
            );
        }
        assert!(
            out.iter().all(|s| s.is_finite() && s.abs() < 4.0),
            "mode {mode}"
        );
        assert!(
            out.iter().any(|s| s.abs() > 0.01),
            "mode {mode}: sound comes out"
        );
    }
}

#[test]
fn the_output_stays_finite_and_sane_on_hostile_input() {
    let square: Vec<f32> = (0..SR as usize)
        .map(|n| if (n / 120) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let mut nan = vowel(200.0, 0.3);
    for i in (0..nan.len()).step_by(7) {
        nan[i] = if i % 14 == 0 { f32::NAN } else { f32::INFINITY };
    }
    let inputs = [
        ("nan", nan),
        ("full-scale square", square),
        ("silence", vec![0.0; 20_000]),
        (
            "noise then a vowel",
            [noise(9000, 3), vowel(300.0, 0.5)].concat(),
        ),
    ];
    for mode in [0.0, 1.0] {
        for extreme in [false, true] {
            for (name, x) in &inputs {
                let p = plugin();
                set(&p, &[(PARAM_MODE, mode)]);
                restart(&p, SRF);
                let values: Vec<(u32, f64)> = (0..PARAM_COUNT)
                    .filter(|&id| id != PARAM_MODE)
                    .map(|id| {
                        let s = Shared::spec(id).unwrap();
                        (id, if extreme { s.max } else { s.min })
                    })
                    .collect();
                set(&p, &values);
                let (l, r) = render(&p, x, x, 700);
                let bad = l
                    .iter()
                    .chain(&r)
                    .find(|s| !s.is_finite() || s.abs() >= 4.0);
                assert!(
                    bad.is_none(),
                    "{name}, mode {mode}, extremes {extreme}: {bad:?}"
                );
            }
        }
    }
}

#[test]
fn reset_clears_everything() {
    let a = vowel(230.0, 0.6);
    let b = vowel(170.0, 0.6);
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, 0.0)]);
    mono(&a, &p);
    p.reset();
    let first = mono(&b, &p);
    p.reset();
    let second = mono(&b, &p);
    assert!(first == second, "two runs after a reset differ");
    // And a reset instance is a new one.
    let fresh = plugin();
    set(&fresh, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, 0.0)]);
    assert!(mono(&b, &fresh) == first);
}

// allocation

#[test]
fn assert_process_never_allocates() {
    clap_test_host::assert_process_never_allocates(&clap_entry, PLUGIN_ID, false);
}

#[test]
fn notes_and_parameter_changes_in_the_block_allocate_nothing() {
    let p = plugin();
    let x = vowel(200.0, 0.4);
    let (mut l, mut r) = (vec![0.0f32; 1500], vec![0.0f32; 1500]);
    let events = [
        TimedEvent::Param(5, PARAM_NOTES, 100.0),
        TimedEvent::On(10, 60, 1.0),
        TimedEvent::Param(300, PARAM_VOICE, 3.0),
        TimedEvent::Off(700, 60),
        TimedEvent::Midi(800, 0x90, 64, 90),
        TimedEvent::Param(900, PARAM_MODE, 1.0),
        TimedEvent::Param(1200, PARAM_MODE, 0.0),
    ];
    for round in 0..6 {
        let before = alloc_counter::thread_alloc_count();
        p.process_timed(Some((&x[..1500], &x[..1500])), &mut l, &mut r, &events);
        let allocations = alloc_counter::thread_alloc_count() - before;
        if round > 0 {
            assert_eq!(allocations, 0, "round {round}");
        }
    }
}

// the readouts

#[test]
fn the_readouts_report_the_heard_and_output_pitch() {
    let p = plugin();
    set(
        &p,
        &[(PARAM_NOTES, ONLY_A), (PARAM_GLIDE, 0.0), (PARAM_MIDI, 0.0)],
    );
    mono(&vowel(A3 * 2f64.powf(-30.0 / 1200.0), 1.0), &p);
    let ext = unsafe { p.extension::<ClapPluginZuiverReadouts>(CLAP_EXT_ZUIVER_READOUTS) }
        .expect("the readouts extension");
    let mut out = ClapZuiverReadouts::for_get();
    assert!(unsafe { (ext.get)(p.ptr(), &mut out) });
    assert_eq!(out.voiced, 1);
    assert!(cents(out.heard_hz as f64, A3 * 2f64.powf(-30.0 / 1200.0)).abs() < 5.0);
    assert!(
        cents(out.output_hz as f64, A3).abs() < 6.0,
        "{}",
        out.output_hz
    );
    let mut small = ClapZuiverReadouts::for_get();
    small.size -= 4;
    assert!(
        !unsafe { (ext.get)(p.ptr(), &mut small) },
        "a smaller struct is refused"
    );
}

/// The readout after `seconds` of an A3 voice 40 cents flat through a plugin set by `values`.
fn readout_after(seconds: f64, values: &[(u32, f64)]) -> ClapZuiverReadouts {
    let p = plugin();
    set(
        &p,
        &[(PARAM_NOTES, ONLY_A), (PARAM_HOLD, 0.0), (PARAM_MIDI, 0.0)],
    );
    set(&p, values);
    mono(&vowel(A3 * 2f64.powf(-40.0 / 1200.0), seconds), &p);
    let ext = unsafe { p.extension::<ClapPluginZuiverReadouts>(CLAP_EXT_ZUIVER_READOUTS) }
        .expect("the readouts extension");
    let mut out = ClapZuiverReadouts::for_get();
    assert!(unsafe { (ext.get)(p.ptr(), &mut out) });
    out
}

#[test]
fn the_readout_reports_the_output_pitch() {
    let output = |out: ClapZuiverReadouts| cents(out.output_hz as f64, A3);
    let late = 1.5;
    // Glide 0 snaps: the output is the note. Amount 50 stops halfway.
    let full = output(readout_after(late, &[(PARAM_GLIDE, 0.0)]));
    assert!(full.abs() < 5.0, "{full} cents off A3");
    let half = output(readout_after(
        late,
        &[(PARAM_GLIDE, 0.0), (PARAM_AMOUNT, 50.0)],
    ));
    assert!((half + 20.0).abs() < 5.0, "{half} cents off A3");
    // A slow Glide glides: the output is still short of the note early and has arrived late.
    let slow = [(PARAM_GLIDE, 400.0)];
    let early = output(readout_after(0.15, &slow));
    let later = output(readout_after(late + 1.0, &slow));
    assert!(early < -15.0, "early {early}");
    assert!(later.abs() < 5.0, "late {later}");
    // The voice itself is reported where it is, however far it is moved.
    let heard = readout_after(late, &slow).heard_hz as f64;
    assert!((cents(heard, A3) + 40.0).abs() < 5.0, "{heard}");
}

#[test]
fn the_readout_has_no_output_pitch_without_a_note_to_pull_to() {
    let out = readout_after(1.0, &[(PARAM_NOTES, 0.0)]);
    assert_eq!(out.voiced, 1);
    assert!(out.heard_hz > 0.0);
    assert_eq!(out.output_hz, 0.0, "an empty set corrects nothing");
    let silent = readout_after(0.0, &[]);
    assert_eq!(
        (silent.voiced, silent.heard_hz, silent.output_hz),
        (0, 0.0, 0.0)
    );
}

/// The readout describes the audio heard now: a voice that starts at `onset` shows up one
/// latency after it, not when its first estimate is made.
#[test]
fn the_readout_follows_the_sound_by_the_latency() {
    for mode in [Mode::Fast, Mode::Precise] {
        let mut engine = engine::Engine::new(SR, mode);
        let latency = engine.latency_in(mode) as usize;
        let onset = 20_000usize;
        let mut x = vec![0.0f32; onset];
        x.extend(vowel(A3, 1.0));
        let params = CorrectionParams::new(ONLY_A as u32, 25.0, 100.0, 0.0, 100.0, 0.0);
        let (mut l, mut r) = (vec![0.0; 64], vec![0.0; 64]);
        let mut first = None;
        for (i, chunk) in x.chunks(64).filter(|c| c.len() == 64).enumerate() {
            engine.stage_input(Some((chunk, chunk)), 64);
            let heard = engine.process_staged(&mut l, &mut r, &params, 0.0);
            if heard.voiced {
                first.get_or_insert(i * 64);
            }
        }
        let first = first.expect("a voice is shown");
        assert!(
            (onset + latency..onset + latency + 4_800).contains(&first),
            "{mode:?}: shown from frame {first}, onset {onset}, latency {latency}"
        );
    }
}

#[test]
fn the_plugin_has_one_note_input_and_no_note_output() {
    let p = plugin();
    let ports = unsafe { p.extension::<ClapPluginNotePorts>(CLAP_EXT_NOTE_PORTS) }.unwrap();
    unsafe {
        assert_eq!((ports.count)(p.ptr(), true), 1);
        assert_eq!((ports.count)(p.ptr(), false), 0);
    }
}

// the cost of the worst block: `cargo test --release bench_ -- --ignored --nocapture`

#[test]
#[ignore = "a measurement"]
fn bench_worst_64_frame_block_in_fast() {
    let p = plugin();
    set(&p, &[(PARAM_NOTES, ONLY_A), (PARAM_MIDI, 0.0)]);
    let x = vowel_at(SRF, SR as usize * 3, |t| 110.0 * 2f64.powf(t * 0.7));
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let mut micros = Vec::new();
    for chunk in x.chunks(64).filter(|c| c.len() == 64) {
        let started = std::time::Instant::now();
        p.process(Some((chunk, chunk)), &mut l, &mut r, &[]);
        micros.push(started.elapsed().as_secs_f64() * 1e6);
    }
    let settled = &mut micros[SR as usize / 64..];
    settled.sort_by(f64::total_cmp);
    let (median, p99, worst) = (
        settled[settled.len() / 2],
        settled[settled.len() * 99 / 100],
        settled[settled.len() - 1],
    );
    println!(
        "64 frames at 48 kHz (budget 1333 us): median {median:.1} us, p99 {p99:.1} us, worst {worst:.1} us = {:.1} % of the budget",
        100.0 * worst / 1333.0
    );
}

// the correction end to end, both Modes

/// The four notes of the sung-style line: (MIDI note sung, cents off it).
const LINE: [(f64, f64); 4] = [(57.0, -30.0), (60.0, 25.0), (64.0, -20.0), (62.0, 35.0)];
const LINE_NOTE_SECONDS: f64 = 0.8;
/// A C D E.
const LINE_NOTES: f64 = (1 << 9 | 1 << 0 | 1 << 2 | 1 << 4) as f64;

fn midi_hz(m: f64) -> f64 {
    440.0 * 2f64.powf((m - 69.0) / 12.0)
}

/// The line's sung pitch in MIDI note units at `t`: each note's own offset, a 5.5 Hz +-25
/// cent vibrato, a 15 ms move between notes and a 120 ms portamento from the second note
/// to the third.
fn sung_line(t: f64) -> f64 {
    let mut pitch = LINE[0].0 + LINE[0].1 / 100.0;
    for (k, &(note, off)) in LINE.iter().enumerate().skip(1) {
        let (over, to) = (if k == 2 { 0.12 } else { 0.015 }, note + off / 100.0);
        let x = ((t - k as f64 * LINE_NOTE_SECONDS) / over).clamp(0.0, 1.0);
        pitch += (to - pitch) * x * x * (3.0 - 2.0 * x);
    }
    pitch + 0.25 * (TAU * 5.5 * t).sin()
}

/// The pitch estimates (input time in seconds, pitch in MIDI note units) of `out`, with the Mode's latency taken off the time.
fn output_pitches(out: &[f32], latency: usize) -> Vec<(f64, f64)> {
    let mut tracker = PitchTracker::new(SR, 100.0, 1000.0);
    let mut found = Vec::new();
    for chunk in out.chunks(512) {
        tracker.process(chunk, |e| {
            if e.voiced {
                found.push((
                    (e.frame as f64 - latency as f64) / SRF,
                    69.0 + 12.0 * (e.f0_hz as f64 / 440.0).log2(),
                ));
            }
        });
    }
    found
}

#[test]
fn fast_is_untouched_by_the_slew_limit() {
    // Fast's output bits for the sung line, hashed (FNV-1a): only Precise's slew limit is
    // new to it, so any change here is the shifter's.
    let seconds = LINE_NOTE_SECONDS * LINE.len() as f64 + 0.3;
    let x = vowel_at(SRF, (SRF * seconds) as usize, |t| midi_hz(sung_line(t)));
    let p = plugin();
    set(&p, &[(PARAM_MODE, 0.0)]);
    restart(&p, SRF);
    set(
        &p,
        &[
            (PARAM_NOTES, LINE_NOTES),
            (PARAM_MIDI, 0.0),
            (PARAM_VIBRATO, 0.0),
            (PARAM_GLIDE, 25.0),
        ],
    );
    let hash = mono(&x, &p).iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ u64::from(v.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    });
    assert_eq!(hash, 0x4edb_2849_1013_d326, "{hash:#x}");
}

#[test]
fn a_sung_style_line_is_corrected_in_fast_and_in_precise() {
    let seconds = LINE_NOTE_SECONDS * LINE.len() as f64 + 0.3;
    let x = vowel_at(SRF, (SRF * seconds) as usize, |t| midi_hz(sung_line(t)));
    for (mode, latency) in [(0.0, fast_latency()), (1.0, precise_latency())] {
        let p = plugin();
        set(&p, &[(PARAM_MODE, mode)]);
        restart(&p, SRF);
        set(
            &p,
            &[
                (PARAM_NOTES, LINE_NOTES),
                (PARAM_MIDI, 0.0),
                (PARAM_VIBRATO, 0.0),
                (PARAM_GLIDE, 25.0),
            ],
        );
        let out = mono(&x, &p);
        let pitches = output_pitches(&out, latency);
        let mut report = String::new();
        for (k, (note, _)) in LINE.iter().enumerate() {
            let start = k as f64 * LINE_NOTE_SECONDS;
            let mut settled: Vec<f64> = pitches
                .iter()
                .filter(|(t, _)| *t >= start + 0.45 && *t < start + LINE_NOTE_SECONDS - 0.03)
                .map(|(_, m)| (m - note) * 100.0)
                .collect();
            assert!(
                settled.len() > 20,
                "mode {mode}, note {k}: {} estimates",
                settled.len()
            );
            settled.sort_by(f64::total_cmp);
            let median = settled[settled.len() / 2];
            report += &format!(" note {k}: {median:+.1} c;");
            assert!(
                median.abs() < 5.0,
                "mode {mode}, note {k}: {median} cents off"
            );
        }
        println!("mode {mode}:{report}");
        // Each move between notes goes one way: no estimate falls back by more than the
        // tracker's own scatter, and none goes past the new note.
        for k in 1..LINE.len() {
            let (from, to) = (LINE[k - 1].0, LINE[k].0);
            let start = k as f64 * LINE_NOTE_SECONDS;
            let up = to > from;
            let sign = if up { 1.0 } else { -1.0 };
            let mut furthest = f64::MIN;
            let mut backslide = 0.0f64;
            let mut overshoot = f64::MIN;
            for (_, m) in pitches
                .iter()
                .filter(|(t, _)| *t >= start - 0.01 && *t < start + 0.4)
            {
                let progress = (m - from) * sign * 100.0;
                if furthest == f64::MIN && progress < 30.0 {
                    // Still the old note's own scatter.
                    continue;
                }
                backslide = backslide.max(furthest - progress);
                furthest = furthest.max(progress);
                overshoot = overshoot.max((m - to) * sign * 100.0);
            }
            println!(
                "mode {mode}, move {k}: backslide {backslide:.1} c, overshoot {overshoot:.1} c"
            );
            // Precise smears a change over its 21 ms interval (the plan says so): a wider band.
            // A jump between notes seeds the centre from its first estimate, vibrato phase
            // included (measured: Fast 16.4 / 12.6 c, Precise 34.0 / 22.1 c at worst, against 7.7 / 4.1 and
            // 26.9 / 13.8 before; the figures move with every tracker-phase change).
            let (back_limit, over_limit) = if mode == 0.0 {
                (18.0, 14.0)
            } else {
                (38.0, 25.0)
            };
            assert!(
                backslide < back_limit,
                "mode {mode}, move {k}: fell back {backslide} cents"
            );
            assert!(
                overshoot < over_limit,
                "mode {mode}, move {k}: passed by {overshoot} cents"
            );
        }
    }
}

#[test]
fn the_fast_clamp_reaches_the_output_and_precise_pulls_all_the_way() {
    // 550 cents above A3, Glide 0, A the only note: Fast stops 400 cents down, Precise lands.
    let x = vowel(A3 * 2f64.powf(550.0 / 1200.0), 2.0);
    for (mode, expected) in [(0.0, 150.0), (1.0, 0.0)] {
        let p = plugin();
        set(&p, &[(PARAM_MODE, mode)]);
        restart(&p, SRF);
        set(
            &p,
            &[(PARAM_NOTES, ONLY_A), (PARAM_GLIDE, 0.0), (PARAM_MIDI, 0.0)],
        );
        let error = median_cents_from(&mono(&x, &p), SR as usize, A3);
        println!("mode {mode}: output {error:.1} cents above A3 (expected {expected})");
        assert!((error - expected).abs() < 6.0, "mode {mode}: {error}");
    }
}

#[test]
fn the_plugin_activates_and_corrects_at_every_common_rate() {
    let mut missed = Vec::new();
    for rate in [
        16_000u32, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000,
    ] {
        for (mode, value) in [(Mode::Fast, 0.0), (Mode::Precise, 1.0)] {
            let p = plugin();
            set(
                &p,
                &[
                    (PARAM_NOTES, ONLY_A),
                    (PARAM_MODE, value),
                    (PARAM_MIDI, 0.0),
                ],
            );
            mono(&vec![0.0; 512], &p);
            restart(&p, f64::from(rate));
            let latency = p.latency().unwrap() as usize;
            let engine = engine::Engine::new(rate, mode);
            assert_eq!(latency, engine.latency_in(mode) as usize);
            // The reported latency is the measured delay of an impulse.
            let at = rate as usize / 2;
            let mut x = vec![0.0f32; rate as usize];
            x[at] = 0.5;
            let (out, _) = render(&p, &x, &x, 480);
            assert_eq!(peak_at(&out) - at, latency, "{rate} Hz {mode:?}");
            // A flat vowel is pulled to the note.
            let flat = A3 * 2f64.powf(-30.0 / 1200.0);
            let x = vowel_at(f64::from(rate), rate as usize * 2, |_| flat);
            let (out, _) = render(&p, &x, &x, 480);
            let error = median_cents_at(rate, &out, rate as usize, A3);
            println!(
                "{rate} Hz {mode:?}: chunk {}, latency {latency}, 30 cents flat -> {error:.2} cents",
                engine.chunk()
            );
            if error.abs() >= 5.0 {
                missed.push(format!("{rate} Hz {mode:?}: {error:.2} cents off A3"));
            }
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn a_port_without_readable_channels_is_never_read() {
    let mut a = [0.0f32; 4];
    let mut b = [0.0f32; 4];
    let mut both = [a.as_mut_ptr(), b.as_mut_ptr()];
    let mut null_second = [a.as_mut_ptr(), std::ptr::null_mut()];
    let port = |data32: *mut *mut f32, channel_count| ClapAudioBuffer {
        data32,
        data64: std::ptr::null_mut(),
        channel_count,
        latency: 0,
        constant_mask: 0,
    };
    unsafe {
        let ok = port(both.as_mut_ptr(), 2);
        assert_eq!(port_channels(&ok, 1, 2), Some((both[0], both[1])));
        assert!(port_channels(&ok, 0, 2).is_none(), "no ports");
        assert!(
            port_channels(std::ptr::null(), 1, 2).is_none(),
            "null ports"
        );
        let zero_channels = port(both.as_mut_ptr(), 0);
        assert!(
            port_channels(&zero_channels, 1, 1).is_none(),
            "zero channels"
        );
        assert!(port_channels(&zero_channels, 1, 2).is_none());
        let null_array = port(std::ptr::null_mut(), 2);
        assert!(
            port_channels(&null_array, 1, 2).is_none(),
            "null channel array"
        );
        let half = port(null_second.as_mut_ptr(), 2);
        assert!(port_channels(&half, 1, 2).is_none(), "null channel pointer");
        let mono = port(both.as_mut_ptr(), 1);
        assert!(
            port_channels(&mono, 1, 2).is_none(),
            "an output needs two channels"
        );
        assert_eq!(
            port_channels(&mono, 1, 1),
            Some((both[0], both[0])),
            "a mono input is both channels"
        );
    }
}

#[test]
fn precise_cut_at_odd_frames_and_by_a_parameter_event_is_bit_identical_to_whole() {
    let rate = SR as usize;
    let x = vowel_at(SRF, rate * 2, |t| {
        200.0 * 2f64.powf(0.2 * (TAU * 5.0 * t).sin() / 12.0)
    });
    // A parameter event inside a block lands on its own frame, whatever the calls around it.
    let (event_at, n) = (30_001usize, x.len());
    let run = |cuts: &[usize]| {
        let p = plugin();
        set(
            &p,
            &[
                (PARAM_MODE, 1.0),
                (PARAM_NOTES, (1 << 9 | 1 << 11) as f64),
                (PARAM_MIDI, 0.0),
            ],
        );
        restart(&p, SRF);
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let (mut at, mut i) = (0, 0);
        while at < n {
            let end = (at + cuts[i % cuts.len()]).min(n);
            // The event is given at its offset in whichever call holds its frame.
            let events: Vec<TimedEvent> = (at..end)
                .contains(&event_at)
                .then(|| TimedEvent::Param((event_at - at) as u32, PARAM_NOTES, ONLY_A))
                .into_iter()
                .collect();
            p.process_timed(
                Some((&x[at..end], &x[at..end])),
                &mut l[at..end],
                &mut r[at..end],
                &events,
            );
            at = end;
            i += 1;
        }
        l.extend(r);
        l
    };
    let whole = run(&[n]);
    assert!(whole.iter().any(|v| v.abs() > 0.05), "the render is silent");
    for cuts in [&[37usize][..], &[1, 7, 1001], &[4093, 3, 511], &[30_001, 1]] {
        assert!(
            run(cuts) == whole,
            "cuts {cuts:?} differ from the whole run"
        );
    }
}
