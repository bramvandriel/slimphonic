use crate::ep_fx::{Drive, EpFx, Tremolo};
use crate::manifest::SetKind;
use crate::test_support::{noise, partials, render, ToneSet};
use crate::{Caps, Engine};
use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use chorus::{Chorus, ChorusSettings};

const RATE: u32 = 48_000;
const SR: f32 = RATE as f32;

/// A stereo test signal: three tones with a little noise, the right channel a different mix.
fn signal(frames: usize) -> (Vec<f32>, Vec<f32>) {
    let tones = partials(
        frames,
        RATE,
        &[(196.0, 0.2, 0.0), (523.0, 0.15, 1.0), (1900.0, 0.08, 2.0)],
    );
    let (nl, nr) = (noise(frames, 3, 0.03), noise(frames, 7, 0.03));
    let left = tones.iter().zip(&nl).map(|(t, n)| t + n).collect();
    let right = tones.iter().zip(&nr).map(|(t, n)| 0.7 * t - n).collect();
    (left, right)
}

/// `fx` over `l`/`r` in blocks of `block`.
fn run(fx: &mut EpFx, l: &mut [f32], r: &mut [f32], block: usize) {
    for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
        fx.process(l, r);
    }
}

fn fx_with(drive: f64, chorus: f64, tremolo: f64) -> EpFx {
    let mut fx = EpFx::new(f64::from(RATE));
    fx.set_drive(drive);
    fx.set_chorus(chorus);
    fx.set_tremolo(tremolo);
    fx
}

/// The chorus's wet low cut, as the chain is documented to have it.
const CUT_HZ: f32 = 150.0;

fn high_pass(freq_hz: f32) -> BiquadCoeffs {
    let params = FilterParams {
        kind: FilterKind::HighPass,
        freq_hz,
        gain_db: 0.0,
        q: BUTTERWORTH_Q,
    };
    BiquadCoeffs::from_params(&params, SR)
}

/// The reference chain built from the crates, stage by stage in the order given
/// (`'d'` Drive, `'c'` Chorus at the knob's mix 0.5 x `chorus`, `'t'` Tremolo).
fn reference(order: &str, drive: f32, chorus: f32, tremolo: f32, frames: usize) -> Vec<f32> {
    let (mut l, mut r) = signal(frames);
    let mut drive_stage = Drive::new(SR);
    let mut ch = Chorus::new(SR);
    ch.set(&ChorusSettings::electric_piano());
    let mut trem = Tremolo::new(SR);
    let mut low_cut = [Biquad::new(high_pass(CUT_HZ)); 2];
    for block in 0..frames.div_ceil(256) {
        let range = block * 256..((block + 1) * 256).min(frames);
        let (bl, br) = (&mut l[range.clone()], &mut r[range]);
        for stage in order.chars() {
            match stage {
                'd' => drive_stage.process(bl, br, drive),
                'c' => {
                    let (mut wl, mut wr) = (vec![0.0; bl.len()], vec![0.0; bl.len()]);
                    if ch.begin(0.5 * chorus) {
                        ch.skip_wet(bl, br);
                    } else {
                        ch.render_wet(bl, br, &mut wl, &mut wr);
                        wl.iter_mut().for_each(|s| *s = low_cut[0].process(*s));
                        wr.iter_mut().for_each(|s| *s = low_cut[1].process(*s));
                        ch.mix(bl, br, &wl, &wr);
                    }
                }
                't' => trem.process(bl, br, tremolo),
                _ => unreachable!(),
            }
        }
    }
    l.into_iter().chain(r).collect()
}

fn chain(drive: f64, chorus: f64, tremolo: f64, frames: usize) -> Vec<f32> {
    let mut fx = fx_with(drive, chorus, tremolo);
    let (mut l, mut r) = signal(frames);
    run(&mut fx, &mut l, &mut r, 256);
    l.into_iter().chain(r).collect()
}

#[test]
fn each_effect_at_zero_is_a_bit_exact_bypass() {
    let frames = 20_000;
    // With one effect at 0 and the others up, the chain is the other two alone, bit for bit.
    assert_eq!(
        chain(0.0, 0.8, 0.7, frames),
        reference("ct", 0.0, 0.8, 0.7, frames)
    );
    assert_eq!(
        chain(0.6, 0.0, 0.7, frames),
        reference("dt", 0.6, 0.0, 0.7, frames)
    );
    assert_eq!(
        chain(0.6, 0.8, 0.0, frames),
        reference("dc", 0.6, 0.8, 0.0, frames)
    );
    // All three at 0: the input.
    let (l, r) = signal(frames);
    assert_eq!(chain(0.0, 0.0, 0.0, frames), [l, r].concat());
}

#[test]
fn a_chorus_raised_after_a_minute_of_other_audio_replays_none_of_it() {
    // The chorus has been on and then dropped to 0 with audio in its lines.
    let mut fx = fx_with(0.0, 1.0, 0.0);
    let (mut l, mut r) = signal(4800);
    fx.process(&mut l, &mut r);
    fx.set_chorus(0.0);
    let minute = 60 * RATE as usize;
    for _ in 0..minute / 4800 {
        let (mut l, mut r) = signal(4800);
        fx.process(&mut l, &mut r);
    }
    // 50 ms of silence at Chorus 0 clears what the delay can still hold.
    let (mut l, mut r) = (vec![0.0f32; 2400], vec![0.0f32; 2400]);
    fx.process(&mut l, &mut r);
    fx.set_chorus(1.0);
    let (mut l, mut r) = (vec![0.0f32; 24_000], vec![0.0f32; 24_000]);
    fx.process(&mut l, &mut r);
    assert!(
        l.iter().chain(&r).all(|&s| s == 0.0),
        "the raised chorus played back audio from before"
    );
}

#[test]
fn the_autopan_keeps_left_squared_plus_right_squared_constant() {
    for depth in [0.25, 0.7, 1.0] {
        let mut trem = Tremolo::new(SR);
        let (mut l, mut r) = (vec![1.0f32; 48_000], vec![1.0f32; 48_000]);
        trem.process(&mut l, &mut r, depth);
        for (i, (l, r)) in l.iter().zip(&r).enumerate() {
            assert!(
                (l * l + r * r - 2.0).abs() < 1e-5,
                "depth {depth}, frame {i}: {l} {r}"
            );
        }
        // Antiphase: the channels never rise together.
        let rising_together = l
            .windows(2)
            .zip(r.windows(2))
            .filter(|(a, b)| (a[1] - a[0]) * (b[1] - b[0]) > 1e-9)
            .count();
        assert_eq!(rising_together, 0, "depth {depth}");
        // It swings: at depth 1 from the left alone to the right alone.
        if depth == 1.0 {
            assert!(l.iter().any(|&x| x > 1.4) && r.iter().any(|&x| x > 1.4));
        }
    }
}

#[test]
fn the_chain_runs_drive_then_chorus_then_tremolo() {
    let frames = 20_000;
    let got = chain(0.8, 0.8, 0.8, frames);
    assert_eq!(got, reference("dct", 0.8, 0.8, 0.8, frames));
    for other in ["cdt", "dtc", "tdc", "ctd", "tcd"] {
        let swapped = reference(other, 0.8, 0.8, 0.8, frames);
        let worst = got
            .iter()
            .zip(&swapped)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst > 0.01, "{other} is indistinguishable (worst {worst})");
    }
}

#[test]
fn the_chorus_knobs_top_is_the_classic_chorus_never_the_vibrato() {
    let frames = 20_000;
    let top = chain(0.0, 1.0, 0.0, frames);
    assert_eq!(top, reference("c", 0.0, 1.0, 0.0, frames));
    // The dry is still at full level: mix 1 (vibrato, no dry) would sound otherwise.
    let (mut l, mut r) = signal(frames);
    let mut vibrato = Chorus::new(SR);
    vibrato.set(&ChorusSettings::electric_piano());
    vibrato.process_stereo(&mut l, &mut r, 1.0);
    assert_ne!(top[..frames], l[..]);
}

/// A 60 Hz or 1 kHz sine at `amp` through the chain at Chorus 1; the chorus's contribution is
/// the output minus the input, as an rms over the settled second half.
fn chorus_contribution(freq: f32) -> f64 {
    let x = tone(freq, 0.3, 2 * RATE as usize);
    let mut fx = fx_with(0.0, 1.0, 0.0);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut fx, &mut l, &mut r, 256);
    let diff: Vec<f32> = l.iter().zip(&x).map(|(y, x)| y - x).collect();
    rms(&diff[diff.len() / 2..])
}

#[test]
fn the_electric_chorus_leaves_the_bass_unmodulated() {
    let bass = chorus_contribution(60.0);
    let mid = chorus_contribution(1000.0);
    let gap = db(mid / bass);
    println!("bass vs 1 kHz chorus contribution: {gap:.1} dB");
    assert!(
        gap >= 12.0,
        "the 60 Hz wet is only {gap} dB under the 1 kHz wet"
    );
}

/// The knob at 1, then 0 for 3000 frames, then 1 again, each stretch run in blocks of `cut`.
fn knob_trip(cut: usize) -> Vec<f32> {
    let (mut l, mut r) = signal(8000);
    let mut fx = EpFx::new(f64::from(RATE));
    for (from, to, knob) in [(0, 2000, 1.0), (2000, 5000, 0.0), (5000, 8000, 1.0)] {
        fx.set_chorus(knob);
        run(&mut fx, &mut l[from..to], &mut r[from..to], cut);
    }
    l.into_iter().chain(r).collect()
}

#[test]
fn the_electric_chorus_renders_the_same_bits_under_block_cuts() {
    let whole = knob_trip(8000);
    for cut in [1, 15, 16, 17, 64, 700] {
        assert!(knob_trip(cut) == whole, "cut {cut}");
    }
}

#[test]
fn the_electric_chorus_allocates_nothing() {
    let mut fx = fx_with(0.0, 1.0, 0.0);
    let (mut l, mut r) = signal(1000);
    fx.process(&mut l, &mut r);
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    for knob in [1.0, 0.0, 0.5, 0.0] {
        fx.set_chorus(knob);
        for _ in 0..20 {
            fx.process(&mut l, &mut r);
        }
    }
    fx.advance(5000);
    fx.process(&mut l, &mut r);
    assert_eq!(events(), before);
}

fn electric_set(kind: SetKind) -> std::sync::Arc<crate::SoundSet> {
    ToneSet::new(RATE, 1, 2, 2).load(|m| m.kind = kind)
}

fn engine(kind: SetKind) -> Engine {
    Engine::new(
        electric_set(kind),
        Caps {
            polyphony: 8,
            ..Caps::default()
        },
        f64::from(RATE),
    )
}

fn play(engine: &mut Engine, blocks: &[usize]) -> Vec<f32> {
    engine.note_on(40, 100.0, 0);
    engine.note_on(52, 70.0, 300);
    let mut out = Vec::new();
    for (i, &n) in blocks.iter().enumerate() {
        if i == 2 {
            engine.note_off(40, 0.0, 10);
        }
        let (l, r) = render(engine, n);
        out.extend(l);
        out.extend(r);
    }
    out
}

#[test]
fn a_grand_never_runs_the_chain() {
    let mut plain = engine(SetKind::Grand);
    let mut raised = engine(SetKind::Grand);
    raised.set_drive(1.0);
    raised.set_chorus(1.0);
    raised.set_tremolo(1.0);
    assert_eq!(play(&mut plain, &[700; 4]), play(&mut raised, &[700; 4]));
    // And the electric with the same knobs is a different sound.
    let mut electric = engine(SetKind::Electric);
    electric.set_drive(1.0);
    electric.set_chorus(1.0);
    electric.set_tremolo(1.0);
    assert_ne!(play(&mut plain, &[700; 4]), play(&mut electric, &[700; 4]));
}

#[test]
fn an_electric_engine_with_every_knob_at_zero_is_the_set_without_the_chain() {
    let (mut grand_kind, mut electric) = (engine(SetKind::Grand), engine(SetKind::Electric));
    assert_eq!(
        play(&mut grand_kind, &[700; 4]),
        play(&mut electric, &[700; 4])
    );
}

#[test]
fn the_tremolo_rate_changes_without_a_click_and_keeps_its_phase() {
    let mut trem = Tremolo::new(SR);
    let (mut l, mut r) = (vec![1.0f32; 30_000], vec![1.0f32; 30_000]);
    trem.process(&mut l[..10_000], &mut r[..10_000], 1.0);
    trem.set_rate(9.0);
    trem.process(&mut l[10_000..], &mut r[10_000..], 1.0);
    // The same swing from an LFO ticked by hand at the two rates.
    let mut lfo = delay_line::Lfo::new(0.0);
    let swing = |lfo: &mut delay_line::Lfo, hz| lfo.tick(hz, SR);
    let mut expected_l = Vec::new();
    for i in 0..30_000 {
        let hz = if i < 10_000 { 4.5 } else { 9.0 };
        let depth = (i as f32 / 480.0).min(1.0);
        let angle = std::f32::consts::FRAC_PI_4 * (1.0 + depth * swing(&mut lfo, hz));
        expected_l.push(std::f32::consts::SQRT_2 * angle.cos());
    }
    assert_eq!(l, expected_l, "the phase carried over the rate change");
    // No step at the change larger than the steepest step of the faster swing.
    let step = |a: usize, b: usize| {
        l[a..b]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let at_change = l[9_999..10_002]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(at_change <= step(20_000, 30_000) * 1.01);
}

#[test]
fn the_lfos_catch_up_after_sleep_as_if_they_had_run() {
    // Tremolo: the phase after a sleep is the exact one for the time slept.
    let slept = 100_000u64;
    let mut fx = fx_with(0.0, 0.0, 1.0);
    let (mut l, mut r) = (vec![0.0f32; 480], vec![0.0f32; 480]);
    fx.process(&mut l, &mut r); // the depth has arrived; 480 ticks
    fx.advance(slept);
    let (mut l, mut r) = (vec![1.0f32; 1], vec![1.0f32; 1]);
    fx.process(&mut l, &mut r);
    let phase = std::f64::consts::TAU * 4.5 * (480 + slept) as f64 / f64::from(RATE);
    let angle = std::f64::consts::FRAC_PI_4 * (1.0 + phase.sin());
    let want = std::f64::consts::SQRT_2 * angle.cos();
    assert!(
        (f64::from(l[0]) - want).abs() < 2e-4,
        "{} against {want}",
        l[0]
    );

    // Chorus: the sound after a sleep is the sound after that much silence.
    let tone = |n: usize| partials(n, RATE, &[(200.0, 0.5, 0.0)]);
    let after = |sleep: &dyn Fn(&mut EpFx)| {
        let mut fx = fx_with(0.0, 1.0, 0.0);
        let mut warm = tone(5000);
        let mut warm_r = warm.clone();
        fx.process(&mut warm, &mut warm_r);
        sleep(&mut fx);
        let (mut l, mut r) = (tone(2000), tone(2000));
        fx.process(&mut l, &mut r);
        l
    };
    let ticked = after(&|fx| {
        let (mut l, mut r) = (vec![0.0f32; 30_000], vec![0.0f32; 30_000]);
        fx.process(&mut l, &mut r);
    });
    let advanced = after(&|fx| fx.advance(30_000));
    let worst = ticked
        .iter()
        .zip(&advanced)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(worst < 0.01, "worst difference {worst}");
}

#[test]
fn the_electric_has_no_unison_at_any_width() {
    for width in [0.0, 0.5, 1.0, 1.3] {
        let mut electric = engine(SetKind::Electric);
        electric.set_width(width);
        electric.note_on(40, 100.0, 0);
        electric.note_on(52, 100.0, 0);
        let _ = render(&mut electric, 256);
        assert_eq!(electric.unison_voices(), 0, "Width {width}");
        assert_eq!(electric.active_voices(), 2, "Width {width}");
    }
}

#[test]
fn a_block_cut_anywhere_renders_the_same_bits_with_the_chain_on() {
    let setup = |engine: &mut Engine| {
        engine.set_drive(0.7);
        engine.set_chorus(0.9);
        engine.set_tremolo(0.8);
        engine.set_tremolo_rate(6.0);
        engine.set_width(1.0);
    };
    let mut whole = engine(SetKind::Electric);
    setup(&mut whole);
    let reference = play(&mut whole, &[2800]);
    let (wl, wr) = reference.split_at(2800);
    for split in [1usize, 255, 300, 1400, 2799] {
        let mut cut = engine(SetKind::Electric);
        setup(&mut cut);
        cut.note_on(40, 100.0, 0);
        cut.note_on(52, 70.0, 300);
        let (mut l, mut r) = render(&mut cut, split);
        let (l2, r2) = render(&mut cut, 2800 - split);
        l.extend(l2);
        r.extend(r2);
        assert_eq!((l.as_slice(), r.as_slice()), (wl, wr), "split at {split}");
    }
}

#[test]
fn a_reset_empties_the_chain() {
    let mut electric = engine(SetKind::Electric);
    electric.set_chorus(1.0);
    electric.set_tremolo(1.0);
    electric.set_drive(1.0);
    play(&mut electric, &[700; 3]);
    electric.reset();
    let (l, r) = render(&mut electric, 2000);
    assert!(l.iter().chain(&r).all(|&s| s == 0.0));
}

#[test]
fn the_chain_allocates_and_frees_nothing_while_rendering() {
    let mut electric = engine(SetKind::Electric);
    electric.set_drive(1.0);
    electric.set_chorus(1.0);
    electric.set_tremolo(1.0);
    electric.note_on(40, 100.0, 0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    electric.render(&mut l, &mut r);
    let (allocs, frees) = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..40 {
        electric.render(&mut l, &mut r);
    }
    electric.set_tremolo_rate(7.0);
    electric.advance(5000);
    electric.render(&mut l, &mut r);
    assert_eq!(alloc_counter::thread_alloc_count(), allocs);
    assert_eq!(alloc_counter::thread_free_count(), frees);
}

// Drive, the soft clip

/// A mono sine of `freq` Hz and peak `amp`.
fn tone(freq: f32, amp: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / SR).sin())
        .collect()
}

/// `x` (on both channels) through a fresh `Drive` at `knob`, in blocks of `block`.
fn through_drive(x: &[f32], knob: f32, block: usize) -> Vec<f32> {
    let mut drive = Drive::new(SR);
    let (mut l, mut r) = (x.to_vec(), x.to_vec());
    for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
        drive.process(l, r, knob);
    }
    l
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// The part of `y` that is not `x` scaled by its best fit, as a ratio of `y`'s rms: the
/// distortion share (harmonics) of a sine put through a static curve.
fn distortion(x: &[f32], y: &[f32]) -> f64 {
    let g = x
        .iter()
        .zip(y)
        .map(|(&a, &b)| f64::from(a) * f64::from(b))
        .sum::<f64>()
        / x.iter().map(|&a| f64::from(a).powi(2)).sum::<f64>();
    let resid: Vec<f32> = x.iter().zip(y).map(|(&a, &b)| b - (g as f32) * a).collect();
    rms(&resid) / rms(y)
}

/// The settled half of a one-second run (the knob's smoothing is over).
fn settled(x: &[f32]) -> &[f32] {
    &x[x.len() / 2..]
}

#[test]
fn a_quiet_tone_passes_drive_at_unity_whatever_the_knob() {
    let x = tone(440.0, 0.01, 48_000); // -40 dBFS
    for step in 0..=10 {
        let knob = step as f32 / 10.0;
        let y = through_drive(&x, knob, 256);
        let change = db(rms(settled(&y)) / rms(settled(&x)));
        assert!(change.abs() < 0.05, "Drive {knob}: {change:+.4} dB");
    }
}

#[test]
fn drive_at_zero_is_the_input_bit_for_bit_and_a_released_knob_returns_to_it() {
    let (l, r) = signal(9000);
    let mut drive = Drive::new(SR);
    let (mut ol, mut or) = (l.clone(), r.clone());
    drive.process(&mut ol, &mut or, 0.0);
    assert_eq!((ol, or), (l.clone(), r.clone()));
    // Up, then released: once the smoothing arrives at 0 the output is the input again.
    drive.process(&mut l.clone(), &mut r.clone(), 1.0);
    for _ in 0..20 {
        drive.process(&mut l.clone(), &mut r.clone(), 0.0);
    }
    let (mut ol, mut or) = (l.clone(), r.clone());
    drive.process(&mut ol, &mut or, 0.0);
    assert_eq!((ol, or), (l, r));
}

#[test]
fn more_drive_is_more_distortion_on_the_same_tone() {
    let x = tone(196.0, 0.5, 48_000);
    let mut last = 0.0;
    for step in 1..=10 {
        let knob = step as f32 / 10.0;
        let share = distortion(settled(&x), settled(&through_drive(&x, knob, 256)));
        assert!(share > last, "Drive {knob}: {share:.4} after {last:.4}");
        last = share;
    }
    println!("distortion of a 0.5 sine at Drive 1: {:.1} %", 100.0 * last);
}

#[test]
fn loud_playing_is_compressed_and_no_level_at_any_drive_gets_louder() {
    let mut worst_gain = f64::MIN;
    for level_db in (-60..=0).step_by(6) {
        let x = tone(330.0, 10f32.powf(level_db as f32 / 20.0), 48_000);
        for step in 0..=10 {
            let y = through_drive(&x, step as f32 / 10.0, 256);
            worst_gain = worst_gain.max(db(rms(settled(&y)) / rms(settled(&x))));
        }
    }
    assert!(
        worst_gain < 0.5,
        "a level came out {worst_gain:+.2} dB louder"
    );
    let x = tone(330.0, 1.0, 48_000);
    let loud = db(rms(settled(&through_drive(&x, 1.0, 256))) / rms(settled(&x)));
    println!("a full-scale tone at Drive 1: {loud:+.2} dB");
    assert!(loud < -6.0, "a full-scale tone lost only {loud:.2} dB");
}

/// The worst folded line below 20 kHz, in dB re the fundamental, of a 5 kHz tone `y` rendered
/// over `x`'s last 4800 frames (500 cycles, so every multiple of 1 kHz sits on a bin).
fn worst_alias_db(y: &[f32]) -> f64 {
    let window = &y[y.len() - 4800..];
    let bin = |hz: usize| {
        let k = hz / 10;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (n, &v) in window.iter().enumerate() {
            let a = std::f64::consts::TAU * (k * n) as f64 / window.len() as f64;
            re += f64::from(v) * a.cos();
            im += f64::from(v) * a.sin();
        }
        re.hypot(im)
    };
    let fundamental = bin(5000);
    // The 3rd harmonic (15 kHz) is real; every other line below 20 kHz is a folded one.
    (1..=20)
        .filter(|k| *k != 5 && *k != 15)
        .map(|k| db(bin(k * 1000) / fundamental))
        .fold(f64::MIN, f64::max)
}

#[test]
fn a_five_khz_full_scale_tone_at_drive_one_aliases_far_less_than_the_bare_curve() {
    use waveshaping::Waveshaper;
    let x = tone(5000.0, 1.0, 48_000 + 4800);
    let adaa = worst_alias_db(&through_drive(&x, 1.0, 256));
    // The same curve and gain evaluated per sample, with no antialiasing.
    let gain = decibel::db_to_gain(12.0);
    let bare: Vec<f32> = x
        .iter()
        .map(|&v| waveshaping::SoftClipCubic.eval(v * gain) / gain)
        .collect();
    let bare = worst_alias_db(&bare);
    println!("worst alias below 20 kHz: {adaa:.1} dB with ADAA, {bare:.1} dB bare");
    // First-order ADAA at a +12 dB push into the ceiling: about -30 dB, 10 dB under the bare curve.
    assert!(
        adaa < -28.0 && adaa < bare - 8.0,
        "{adaa:.1} dB against {bare:.1}"
    );
}

#[test]
fn a_knob_sweep_makes_no_step_the_signal_does_not() {
    let x = tone(440.0, 0.8, 24_000);
    let own = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    let mut drive = Drive::new(SR);
    let mut out = Vec::new();
    // Up, down, and released to zero: the last is where a leftover curve would step.
    for (i, target) in [1.0, 0.2, 0.0].into_iter().cycle().take(9).enumerate() {
        let (mut l, mut r) = (x[i * 2000..(i + 1) * 2000].to_vec(), vec![0.0; 2000]);
        drive.process(&mut l, &mut r, target);
        out.extend(l);
    }
    let biggest = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(
        biggest <= own * 1.05,
        "step {biggest} against the signal's own {own}"
    );
}

#[test]
fn drive_renders_the_same_bits_however_the_blocks_are_cut() {
    let x = tone(220.0, 0.7, 20_000);
    let whole = through_drive(&x, 0.8, 20_000);
    for block in [1, 7, 256, 1000] {
        assert_eq!(through_drive(&x, 0.8, block), whole, "block {block}");
    }
}

/// R4: the three effects at 1 and at 0 on 256-frame blocks of a running signal, interleaved in
/// one process (a quiet clock state and a slow one differ by up to 2.5x on this laptop: note
/// `powerprofilesctl get` with the numbers).
/// `cargo test --release bench_ep_effects -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_ep_effects() {
    use std::time::Instant;
    const BLOCK: usize = 256;
    let (src_l, src_r) = signal(BLOCK);
    let mut cases: Vec<(&str, EpFx, Vec<f64>)> = [
        ("all three at 1", fx_with(1.0, 1.0, 1.0)),
        ("all three at 0", fx_with(0.0, 0.0, 0.0)),
        ("drive only", fx_with(1.0, 0.0, 0.0)),
        ("chorus only", fx_with(0.0, 1.0, 0.0)),
        ("tremolo only", fx_with(0.0, 0.0, 1.0)),
    ]
    .into_iter()
    .map(|(name, fx)| (name, fx, Vec::new()))
    .collect();
    for round in 0..4000 {
        for (_, fx, times) in cases.iter_mut() {
            let (mut l, mut r) = (src_l.clone(), src_r.clone());
            let start = Instant::now();
            fx.process(&mut l, &mut r);
            std::hint::black_box((&l, &r));
            if round >= 200 {
                times.push(start.elapsed().as_secs_f64() * 1e6);
            }
        }
    }
    for (name, _, times) in &mut cases {
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: median {:.1} us, p10 {:.1}, p90 {:.1} per {BLOCK}-frame block",
            times[times.len() / 2],
            times[times.len() / 10],
            times[times.len() * 9 / 10]
        );
    }
}

/// Listening files, no playback: a test chord through the electric chorus at the knob's top,
/// as it was (a sine sweep, no low cut) and as it is (triangle, 150 Hz low cut), under
/// `~/.cache/slimphonic/live/piano-listen/chorus/`. The "before" is the sine voicing on the
/// shared phase, the same sound as the removed `Lfo` path to within its rounding.
/// `cargo test --release listen_ -- --ignored`
#[test]
#[ignore]
fn listen_the_electric_chorus_before_and_after() {
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
        .join(".cache/slimphonic/live/piano-listen/chorus");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, l: &[f32], r: &[f32]| {
        let pcm: Vec<i32> = l
            .iter()
            .zip(r)
            .flat_map(|(a, b)| [a, b])
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i32)
            .collect();
        wav_writer::write_wav_pcm(&dir.join(name), 2, RATE, 16, &pcm, &Default::default()).unwrap();
    };
    let chord = |frames: usize| {
        let tones = partials(
            frames,
            RATE,
            &[
                (82.0, 0.25, 0.0),
                (165.0, 0.2, 1.0),
                (330.0, 0.15, 2.0),
                (659.0, 0.1, 3.0),
            ],
        );
        tones
            .iter()
            .enumerate()
            .map(|(i, t)| t * (-(i as f32) / SR / 1.5).exp())
            .collect::<Vec<f32>>()
    };
    let x = chord(4 * RATE as usize);
    let (mut l, mut r) = (x.clone(), x.clone());
    let mut before = Chorus::new(SR);
    let mut sine = ChorusSettings::electric_piano();
    sine.voicing.shape = chorus::Shape::Sine;
    before.set(&sine);
    for (l, r) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        before.process_stereo(l, r, 0.5);
    }
    write("before_sine_no_low_cut.wav", &l, &r);
    let (mut l, mut r) = (x.clone(), x);
    let mut fx = fx_with(0.0, 1.0, 0.0);
    run(&mut fx, &mut l, &mut r, 256);
    write("after_triangle_low_cut.wav", &l, &r);
}
