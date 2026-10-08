//! Placed sympathetic strings (plan 6.1, phase 3): passivity with four
//! of them on their own nodes (test 5), the runaway guards on a stress
//! patch (test 6), Tuned to / Pure-Tempered / Root (test 16), and the
//! pane's count, ratio overrides and Resonance (Bram #11).

mod common;

use common::{hammer_note, FS};
use physmod_core::analysis::peak_frequency;
use physmod_core::bridge::Template;
use physmod_core::defaults;
use physmod_core::engine::{
    Engine, EngineConfig, NoteSpec, StringModel, SympatheticSpec, MAX_SYMPATHETIC,
};
use physmod_core::instrument::Instrument;
use physmod_core::params::{self, sym};
use physmod_core::units::midi_to_hz;

const V100: f64 = 100.0 / 127.0;

fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

/// Four sympathetic strings (the most) at `f0`, `n / 12` m from the main node (an
/// exact `n`-sample segment at 48 kHz, where a segment's energy is exact).
fn all_at(e: &mut Engine, f0: f64) {
    for i in 0..MAX_SYMPATHETIC {
        e.set_sympathetic(
            i,
            Some(SympatheticSpec {
                string: defaults::init_string(f0),
                distance_m: (i + 1) as f64 / 12.0,
                coupling: 1.0,
            }),
        );
    }
}

/// Test 5 (plan 5, 11): with the exciters off and constant parameters, a
/// 3-string unison hammered on the main node with four sympathetic strings
/// at unison on their own nodes, second polarisations on, never gains
/// energy from block to block over 10 s, on every template.
#[test]
fn test_05_four_sympathetic_strings_are_passive() {
    for template in Template::ALL {
        let f0 = 220.0;
        let string = defaults::init_string(f0);
        let mut e = Engine::new(EngineConfig::new(FS, template));
        all_at(&mut e, f0);
        let (detune_cents, strength) = defaults::unison(3);
        let note = NoteSpec {
            strings: 3,
            detune_cents,
            strength,
            secondary_share: 0.1,
            ..hammer_note(StringModel::Waveguide, string, 100)
        };
        e.note_on(&note).unwrap();
        let mut block = [0.0f32; 64];
        for _ in 0..(0.1 * FS) as usize / 64 {
            e.process(&mut block);
        }
        assert!(!e.exciters_active());
        let mut last = e.total_energy();
        let start = last;
        for i in 0..(10.0 * FS) as usize / 64 {
            e.process(&mut block);
            let now = e.total_energy();
            assert!(
                now <= last * (1.0 + 1e-6) + 1e-18,
                "{template:?} block {i}: {now:e} > {last:e}"
            );
            last = now;
        }
        println!("{template:?}: energy {start:e} -> {last:e} J over 10 s");
        assert!(last < start);
    }
}

/// Test 6 (plan 5): the stress patch — 16 voices at velocity 127 struck
/// and re-struck for 30 s, each a 3-string unison, with six sympathetic
/// strings at unison — trips neither guard, on every template.
/// One test per template, so the 30 s soaks run side by side.
macro_rules! stress_test {
    ($name:ident, $template:expr) => {
        #[test]
        fn $name() {
            stress_patch_trips_no_guard($template);
        }
    };
}
stress_test!(
    test_06_stress_patch_trips_no_guard_upright,
    Template::Upright
);
stress_test!(
    test_06_stress_patch_trips_no_guard_rounded,
    Template::Rounded
);
stress_test!(test_06_stress_patch_trips_no_guard_violin, Template::Violin);
stress_test!(test_06_stress_patch_trips_no_guard_grand, Template::Grand);
stress_test!(test_06_stress_patch_trips_no_guard_harp, Template::Harp);

fn stress_patch_trips_no_guard(template: Template) {
    {
        let mut e = Engine::new(EngineConfig::new(FS, template));
        all_at(&mut e, midi_to_hz(45.0));
        let (detune_cents, strength) = defaults::unison(3);
        let mut held = std::collections::VecDeque::new();
        let mut block = [0.0f32; 256];
        let blocks = (30.0 * FS) as usize / 256;
        for b in 0..blocks {
            // A new note every ~43 ms, over two octaves, 16 held.
            if b % 8 == 0 {
                if held.len() >= 16 {
                    e.fade_voice(held.pop_front().unwrap());
                }
                let key = 33.0 + ((b / 8) * 7 % 24) as f64;
                let note = NoteSpec {
                    strings: 3,
                    detune_cents,
                    strength,
                    secondary_share: 0.1,
                    ..hammer_note(
                        StringModel::Waveguide,
                        defaults::init_string(midi_to_hz(key)),
                        127,
                    )
                };
                if let Ok(v) = e.note_on(&note) {
                    held.push_back(v);
                }
            }
            e.process(&mut block);
            assert!(block.iter().all(|x| x.is_finite()));
        }
        let st = e.stats();
        println!(
            "{template:?}: 30 s stress, runaway voices {}, network resets {}",
            st.runaway_voices, st.network_resets
        );
        assert_eq!((st.runaway_voices, st.network_resets), (0, 0));
    }
}

/// An instrument with `n` sympathetic strings tuned to the lowest played
/// note (slot 0 at 3/2, the rest at their defaults).
fn following(n: usize) -> Instrument {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, n as f64);
    inst.set_param_now(params::TUNED_TO, 1.0);
    inst.set_param_now(params::sym_param(0, sym::RATIO), 7.0);
    inst.set_param_now(params::sym_param(0, sym::OCTAVE), 1.0);
    inst.activate(FS, 256);
    inst
}

fn render(inst: &mut Instrument, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        inst.process(cl, cr);
    }
    l
}

/// Test 16 (plan 6.1): *Tuned to = Played* with a 4-note chord spread over
/// 8 ms retunes once (to the lowest note, after the 10 ms settle), not
/// once per note; the string then glides there within ~30 ms. Nothing
/// held keeps the last target.
#[test]
fn test_16_follow_retunes_once_per_chord() {
    let mut inst = following(2);
    render(&mut inst, 4_800);
    let before = inst.follow_retunes();
    // Staggered note-ons: the lowest arrives last.
    for (i, key) in [64u8, 60, 67, 52].iter().enumerate() {
        inst.note_on(*key, V100, (i as u32) * 128);
    }
    render(&mut inst, (0.1 * FS) as usize);
    assert_eq!(inst.follow_retunes() - before, 1, "one retune per chord");
    let expected = midi_to_hz(52.0) * 1.5;
    let now = inst.sympathetic_pitch(0).unwrap();
    println!("Follow: sympathetic 1 at {now:.3} Hz, expected {expected:.3}");
    assert!(cents(now, expected).abs() < 0.5);
    for key in [64u8, 60, 67, 52] {
        inst.note_off(key, 0);
    }
    render(&mut inst, (0.5 * FS) as usize);
    let after = inst.sympathetic_pitch(0).unwrap();
    assert!(cents(after, expected).abs() < 0.5, "keeps the last target");
}

/// Test 16: the blend's endpoints on the real string — a sympathetic
/// string placed at 200 Hz and retuned by the ratio plays within 0.5 cents
/// of it (measured after the note that excited it has gone): blend 0's
/// tempered pitch and blend 1's ratio are both just ratios of the placed
/// pitch, so this is what both endpoints rest on.
#[test]
fn test_16_a_retuned_sympathetic_string_plays_its_pitch() {
    for ratio in [1.5, 2f64.powf(7.0 / 12.0), 0.75, 1.25] {
        let mut e = Engine::new(EngineConfig::new(FS, Template::Rounded));
        e.set_sympathetic(
            0,
            Some(SympatheticSpec {
                string: defaults::init_string(200.0),
                distance_m: 0.2,
                coupling: 1.0,
            }),
        );
        e.set_sympathetic_pitch(0, ratio);
        let f = 200.0 * ratio;
        let v = e
            .note_on(&hammer_note(
                StringModel::Waveguide,
                defaults::init_string(f),
                110,
            ))
            .unwrap();
        let mut out = vec![0.0f32; (0.3 * FS) as usize];
        e.process(&mut out);
        e.kill_voice(v);
        let mut ring = vec![0.0f32; (1.5 * FS) as usize];
        e.process(&mut ring);
        let measured = peak_frequency(&ring[4_800..], FS, f, 0.02);
        let off = cents(measured, f);
        println!("ratio {ratio:.4}: sympathetic rings at {measured:.3} Hz, {off:+.2} cents");
        assert!(off.abs() < 0.5, "{ratio}: {off}");
    }
}

/// Test 16: a Root change glides the sympathetic strings over 30 ms with
/// no sample-to-sample step more than 6 dB above the local envelope.
#[test]
fn test_16_a_root_change_glides() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 3.0);
    inst.set_param_now(params::ROOT, 57.0);
    inst.activate(FS, 256);
    inst.note_on(57, V100, 0);
    let mut out = render(&mut inst, (0.5 * FS) as usize);
    let at = out.len();
    let from = inst.sympathetic_pitch(0).unwrap();
    inst.set_param(params::ROOT, 62.0);
    out.extend(render(&mut inst, (0.5 * FS) as usize));
    let to = inst.sympathetic_pitch(0).unwrap();
    println!("Root 57 -> 62: sympathetic 1 {from:.2} -> {to:.2} Hz");
    assert!(cents(to, from * 2f64.powf(5.0 / 12.0)).abs() < 1.0);
    let d: Vec<f64> = out.windows(2).map(|w| (w[1] - w[0]).abs() as f64).collect();
    let win = (0.01 * FS) as usize;
    let mut worst = f64::MIN;
    for n in at - 256..at + 4_800 {
        let around = d[n - win..n - 1]
            .iter()
            .chain(d[n + 2..n + win].iter())
            .fold(0.0f64, |m, v| m.max(*v));
        if around > 1e-7 {
            worst = worst.max(20.0 * (d[n] / around).log10());
        }
    }
    println!("Root glide: worst step {worst:+.1} dB re local envelope");
    assert!(worst <= 6.0);
}

/// A placed sympathetic string rings with the note it is tuned to, and
/// adds a tail after the note is damped (its own node keeps it going).
#[test]
fn sympathetic_strings_ring_on_after_the_note() {
    let tail = |count: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::SYMPATHETIC_COUNT, count);
        inst.set_param_now(params::ROOT, 57.0);
        inst.activate(FS, 256);
        inst.note_on(57, V100, 0);
        render(&mut inst, (1.0 * FS) as usize);
        inst.note_off(57, 0);
        render(&mut inst, (0.5 * FS) as usize);
        let late = render(&mut inst, (0.5 * FS) as usize);
        20.0 * (late.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
    };
    let (none, four) = (tail(0.0), tail(4.0));
    println!("0.5-1 s after note-off: no sympathetic {none:.1} dBFS, four {four:.1} dBFS");
    // Of the count's intervals only the octave is a partial of the root
    // note, so one string carries the tail (+15 dB measured).
    assert!(four > none + 12.0);
}

/// Bram #11: the count pills add the intervals cumulatively — an octave,
/// a fifth, a fourth, a major third over the Root, pure by default; *Pure
/// - Tempered* at 1 moves each to its tempered neighbour.
#[test]
fn the_count_stacks_pure_intervals_over_the_root() {
    let pitches = |tempered: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::SYMPATHETIC_COUNT, 4.0);
        inst.set_param_now(params::ROOT, 48.0);
        inst.set_param_now(params::TEMPERED, tempered);
        inst.activate(FS, 256);
        render(&mut inst, 4_800);
        (0..4)
            .map(|i| inst.sympathetic_pitch(i).unwrap())
            .collect::<Vec<_>>()
    };
    let root = midi_to_hz(48.0);
    for (i, (f, ratio, steps)) in pitches(0.0)
        .into_iter()
        .zip([(2.0, 12.0), (1.5, 7.0), (4.0 / 3.0, 5.0), (1.25, 4.0)])
        .map(|(f, (r, s))| (f, r, s))
        .enumerate()
    {
        println!(
            "slot {i}: {f:.3} Hz, {:+.2} cents off {ratio}",
            cents(f, root * ratio)
        );
        assert!(cents(f, root * ratio).abs() < 0.01, "slot {i} pure");
        let tempered = pitches(1.0)[i];
        assert!(cents(tempered, root * 2f64.powf(steps / 12.0)).abs() < 0.01);
    }
}

/// Bram #11: a Workshop ratio override moves only its slot, reads as not
/// default, and setting its params back to their defaults restores the
/// count's interval.
#[test]
fn a_ratio_override_moves_only_its_slot() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 3.0);
    inst.set_param_now(params::ROOT, 48.0);
    inst.activate(FS, 256);
    render(&mut inst, 4_800);
    let before: Vec<f64> = (0..3).map(|i| inst.sympathetic_pitch(i).unwrap()).collect();
    assert!((0..4).all(|i| params::sym_ratio_is_default(inst.params(), i)));
    inst.set_param(params::sym_param(1, sym::RATIO), 9.0); // 5/3
    render(&mut inst, 9_600);
    assert!(!params::sym_ratio_is_default(inst.params(), 1));
    assert!(params::sym_ratio_is_default(inst.params(), 0));
    let now: Vec<f64> = (0..3).map(|i| inst.sympathetic_pitch(i).unwrap()).collect();
    assert!(cents(now[1], midi_to_hz(48.0) * 5.0 / 3.0).abs() < 0.01);
    assert_eq!((now[0], now[2]), (before[0], before[2]));
    let default = params::spec(params::sym_param(1, sym::RATIO))
        .unwrap()
        .default;
    inst.set_param(params::sym_param(1, sym::RATIO), default);
    render(&mut inst, 9_600);
    assert!(params::sym_ratio_is_default(inst.params(), 1));
    assert!(cents(inst.sympathetic_pitch(1).unwrap(), before[1]).abs() < 0.01);
}

/// Bram #11: the pane's one Resonance knob couples every placed string
/// harder or softer at once: the tail after a damped note grows with it.
#[test]
fn resonance_scales_every_strings_coupling() {
    let tail = |resonance: f64| {
        let mut inst = Instrument::new();
        inst.set_param_now(params::SYMPATHETIC_COUNT, 4.0);
        inst.set_param_now(params::ROOT, 45.0);
        inst.set_param_now(params::SYM_RESONANCE, resonance);
        inst.activate(FS, 256);
        inst.note_on(57, V100, 0);
        render(&mut inst, (1.0 * FS) as usize);
        inst.note_off(57, 0);
        render(&mut inst, (0.5 * FS) as usize);
        let late = render(&mut inst, (0.5 * FS) as usize);
        20.0 * (late.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).log10()
    };
    let (soft, init, hard) = (tail(0.25), tail(1.0), tail(4.0));
    println!("tail at Resonance x0.25 {soft:.1}, x1 {init:.1}, x4 {hard:.1} dBFS");
    assert!(soft < init && init < hard);
}

/// Checkpoint review #2: two re-placements 5 ms apart (Octave x1 -> x4 ->
/// x1/2) used to cut the first one's still-fading twin, a click. The
/// second now waits for that 20 ms fade: one re-placement after 15 ms,
/// two after 40, and the output never steps out of its own motion.
#[test]
fn a_second_jump_waits_for_the_first_fade() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 1.0);
    inst.set_param_now(params::ROOT, 45.0);
    inst.set_param_now(params::sym_param(0, sym::RATIO), 0.0);
    inst.set_param_now(params::sym_param(0, sym::OCTAVE), 1.0);
    inst.set_param_now(params::SYM_RESONANCE, 4.0);
    inst.activate(FS, 256);
    inst.note_on(45, V100, 0);
    let before = render(&mut inst, (0.3 * FS) as usize);
    let octave = params::sym_param(0, sym::OCTAVE);
    inst.set_param_at(octave, 3.0, 0);
    inst.set_param_at(octave, 0.0, (0.005 * FS) as u32);
    let mut after = render(&mut inst, (0.015 * FS) as usize);
    let early = inst.sympathetic_replacements();
    after.extend(render(&mut inst, (0.025 * FS) as usize));
    let late = inst.sympathetic_replacements();
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let (calm, jump) = (step(&before[before.len() - 4_800..]), step(&after));
    println!(
        "re-placed {early} after 15 ms, {late} after 40 ms; largest step {calm:.2e} -> {jump:.2e}"
    );
    assert_eq!((early, late), (1, 2));
    assert!(jump <= 2.0 * calm, "{calm} -> {jump}");
}

/// Test 16 / review R1: a placed string used to stick near x1.8 of the
/// pitch it was placed at (its nut-side read can only shorten so far).
/// Past its reach it is now re-placed at the target, the old one fading
/// out: after a 2-octave Tuned-to-Played jump, and after an Octave move
/// x1 -> x4, the string rings at its new pitch (measured on the tail once
/// the exciting note is damped), and nothing clamped.
#[test]
fn test_16_a_sympathetic_string_reaches_far_targets() {
    let tail_pitch = |inst: &mut Instrument, key: u8| {
        inst.note_on(key, V100, 0);
        render(inst, (0.5 * FS) as usize);
        inst.note_off(key, 0);
        render(inst, (0.2 * FS) as usize);
        let tail = render(inst, FS as usize);
        peak_frequency(&tail, FS, midi_to_hz(key as f64), 0.05)
    };
    // Tuned to Played, unison: the string follows the lowest held note.
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 1.0);
    inst.set_param_now(params::TUNED_TO, 1.0);
    inst.set_param_now(params::sym_param(0, sym::RATIO), 0.0);
    inst.set_param_now(params::sym_param(0, sym::OCTAVE), 1.0);
    inst.set_param_now(params::SYM_RESONANCE, 4.0);
    inst.activate(FS, 256);
    let low = tail_pitch(&mut inst, 45);
    let high = tail_pitch(&mut inst, 69);
    println!(
        "Played A2 -> A4: rings {low:.2} -> {high:.2} Hz ({:+.2} cents off 440), {} re-placed",
        cents(high, 440.0),
        inst.sympathetic_replacements()
    );
    assert!(cents(low, 110.0).abs() < 3.0, "{low}");
    assert!(cents(high, 440.0).abs() < 3.0, "{high}");
    assert!(inst.sympathetic_replacements() >= 1);
    assert_eq!(inst.readouts().engine.parameter_clamps, 0);

    // Root A2, 1/1: Octave x1 -> x4.
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 1.0);
    inst.set_param_now(params::ROOT, 45.0);
    inst.set_param_now(params::sym_param(0, sym::RATIO), 0.0);
    inst.set_param_now(params::sym_param(0, sym::OCTAVE), 1.0);
    inst.set_param_now(params::SYM_RESONANCE, 4.0);
    inst.activate(FS, 256);
    render(&mut inst, 4_800);
    inst.set_param(params::sym_param(0, sym::OCTAVE), 3.0);
    render(&mut inst, 4_800);
    let placed = inst.sympathetic_pitch(0).unwrap();
    let rings = tail_pitch(&mut inst, 69);
    println!(
        "Octave x1 -> x4: placed {placed:.2} Hz, rings {rings:.2} Hz ({:+.2} cents off 440)",
        cents(rings, 440.0)
    );
    assert!(cents(placed, 440.0).abs() < 0.5);
    assert!(cents(rings, 440.0).abs() < 3.0, "{rings}");
    assert_eq!(inst.readouts().engine.parameter_clamps, 0);
}

/// Checkpoint review: an instance that sleeps re-places its sympathetic
/// strings, which put them back at the pitch they were placed at while
/// their glides believed them at the target. After a Root glide C3 ->
/// Eb3, a pause long enough to sleep, and a new Eb3, the string's tail
/// rings at Eb3.
#[test]
fn a_sympathetic_string_keeps_its_pitch_through_a_sleep() {
    let mut inst = Instrument::new();
    inst.set_param_now(params::SYMPATHETIC_COUNT, 1.0);
    inst.set_param_now(params::ROOT, 48.0);
    inst.set_param_now(params::sym_param(0, sym::RATIO), 0.0);
    inst.set_param_now(params::sym_param(0, sym::OCTAVE), 1.0);
    inst.set_param_now(params::SYM_RESONANCE, 4.0);
    inst.activate(FS, 256);
    inst.note_on(48, V100, 0);
    render(&mut inst, 12_000);
    inst.set_param(params::ROOT, 51.0);
    render(&mut inst, 12_000);
    inst.note_off(48, 0);
    let mut blocks = 0;
    while !inst.is_asleep() {
        render(&mut inst, 256);
        blocks += 1;
        assert!(blocks < 4_000, "never slept");
    }
    inst.note_on(51, V100, 0);
    render(&mut inst, (0.5 * FS) as usize);
    inst.note_off(51, 0);
    render(&mut inst, (0.2 * FS) as usize);
    let tail = render(&mut inst, FS as usize);
    let target = midi_to_hz(51.0);
    let rings = peak_frequency(&tail, FS, target, 0.05);
    println!(
        "after a sleep: rings {rings:.2} Hz, target {target:.2} ({:+.2} cents)",
        cents(rings, target)
    );
    assert!(cents(rings, target).abs() < 3.0, "{rings}");
}
