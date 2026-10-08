//! The instrument's cost table (`cost.rs`), measured: run with
//! `cargo test --release --test bench -- --ignored --nocapture
//! --test-threads=1`, nothing else building, and note
//! `powerprofilesctl get` beside the numbers.

use std::time::Instant;

use physmod_core::instrument::Instrument;
use physmod_core::params;

const FS: f64 = 48_000.0;

/// ns of `process` per host sample over 2 s after `setup` and the notes
/// `keys` (held, sounding).
fn ns_per_sample(setup: &[(u32, f64)], keys: &[u8]) -> f64 {
    let mut inst = Instrument::new();
    inst.set_budget_ns_at_48k(1e9);
    for &(id, v) in setup {
        inst.set_param_now(id, v);
    }
    inst.activate(FS, 256);
    for &k in keys {
        inst.note_on(k, 0.8, 0);
    }
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    // Warm up (attacks, first sub-blocks), then time.
    for _ in 0..40 {
        inst.process(&mut l, &mut r);
    }
    let blocks = (2.0 * FS / 256.0) as usize;
    let start = Instant::now();
    for _ in 0..blocks {
        inst.process(&mut l, &mut r);
    }
    start.elapsed().as_nanos() as f64 / (blocks * 256) as f64
}

#[test]
#[ignore]
fn bench_instrument_costs() {
    let sustain = [(params::DAMPING, 30.0)];
    let chord: Vec<u8> = (0..16).map(|i| 40 + 3 * i).collect();
    // An instance with nothing sounding sleeps (plan 26 item 2), so the
    // network's own cost is read off one held voice: one A3 minus the
    // 16-voice chord's per-voice slope.
    let one = ns_per_sample(&sustain, &[57]);
    let pluck16 = ns_per_sample(&sustain, &chord);
    let idle = one - (pluck16 - one) / 15.0;
    println!("asleep {:.0} ns/sample", ns_per_sample(&sustain, &[]));
    // What the measured-time governor makes of the table right now.
    let mut inst = Instrument::new();
    inst.set_param_now(params::DAMPING, 30.0);
    inst.set_param_now(params::QUALITY, 1.0);
    inst.activate(FS, 256);
    inst.set_governor(true);
    for &k in &chord {
        inst.note_on(k, 0.8, 0);
    }
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..(2.0 * FS / 256.0) as usize {
        inst.process(&mut l, &mut r);
    }
    println!(
        "governor on 16 High plucks: measured / priced {:.2}",
        inst.load_factor()
    );
    let low8 = ns_per_sample(&sustain, &[28, 29, 30, 31, 32, 33, 34, 35]);
    let high8 = ns_per_sample(&sustain, &[84, 85, 86, 87, 88, 89, 90, 91]);
    // Eco is the default tier (Bram #2); High adds the second
    // polarisation and the elasto-plastic bow.
    let high16 = ns_per_sample(&[(params::DAMPING, 30.0), (params::QUALITY, 1.0)], &chord);
    // The split bow: below E4 the elasto-plastic bow on either tier (Eco's
    // too), from E4 up the table bow (`Instrument::bow_model`), so
    // `TABLE_BOW_NS` is read off keys above the split, `BOW_NS` off keys
    // below it.
    let ep_keys = [48, 52, 55, 60];
    let table_keys = [67, 71, 74, 79];
    let bow_ep = ns_per_sample(&[(params::EXCITER, 3.0)], &ep_keys);
    let bow_ep_high = ns_per_sample(&[(params::EXCITER, 3.0), (params::QUALITY, 1.0)], &ep_keys);
    let bow_table = ns_per_sample(&[(params::EXCITER, 3.0)], &table_keys);
    let bow_table_high = ns_per_sample(
        &[(params::EXCITER, 3.0), (params::QUALITY, 1.0)],
        &table_keys,
    );
    let strings3 = ns_per_sample(
        &[(params::DAMPING, 30.0), (params::STRINGS, 2.0)],
        &chord[..8],
    );
    let strings1 = ns_per_sample(&sustain, &chord[..8]);
    let vib = [
        (params::DAMPING, 30.0),
        (params::VIB_DEPTH, 50.0),
        (params::VIB_DELAY, 0.0),
    ];
    let vib8 = ns_per_sample(&vib, &chord[..8]);
    // Sympathetic strings and the background bank beside one held A3.
    let with = |extra: (u32, f64)| ns_per_sample(&[(params::DAMPING, 30.0), extra], &[57]);
    let sym4 = with((params::SYMPATHETIC_COUNT, 4.0)) - one + idle;
    // The background on Eco: 3 resonators per string (25 / 97 strings).
    let near = with((params::BG_RANGE, 1.0)) - one + idle;
    let wide = with((params::BG_RANGE, 2.0)) - one + idle;
    let fretted = ns_per_sample(
        &[(params::DAMPING, 30.0), (params::TERMINATION, 2.0)],
        &chord[..8],
    );
    println!(
        "network (awake, derived) {idle:.0} ns/sample, {:.0} without the residual FIR;          one A3 {one:.0}",
        idle - physmod_core::cost::RESIDUAL_NS
            - physmod_core::residual::TAPS_AT_48K as f64 * physmod_core::cost::RESIDUAL_TAP_NS
    );
    println!(
        "16 plucks {pluck16:.0} -> {:.0} ns per voice",
        (pluck16 - idle) / 16.0
    );
    println!(
        "8 low (E1..B1) {low8:.0}, 8 high (C6..G6) {high8:.0}: {:.0} vs {:.0} ns per voice",
        (low8 - idle) / 8.0,
        (high8 - idle) / 8.0
    );
    println!(
        "16 High plucks {high16:.0} -> {:.0} ns per voice, {:.0} per second polarisation",
        (high16 - idle) / 16.0,
        (high16 - pluck16) / 16.0
    );
    println!(
        "4 elasto-plastic bows (E2..C4) Eco {bow_ep:.0} -> {:.0} ns per voice, High \
         {bow_ep_high:.0} -> {:.0}; 4 table bows (G4..G5) Eco {bow_table:.0} -> {:.0}, High \
         {bow_table_high:.0} -> {:.0}",
        (bow_ep - idle) / 4.0,
        (bow_ep_high - idle) / 4.0,
        (bow_table - idle) / 4.0,
        (bow_table_high - idle) / 4.0
    );
    // What cost.rs prices the same voices at.
    use physmod_core::cost::{voice_ns, Bowing, VoiceShape};
    let priced = |key: f64, bowing: Bowing, secondary: bool| {
        voice_ns(&VoiceShape {
            strings: 1,
            fdtd_points: 0,
            loop_samples: FS / (440.0 * 2f64.powf((key - 69.0) / 12.0)),
            bowing,
            secondary,
            terminated: false,
        })
    };
    println!(
        "priced / measured per voice: Eco pluck {:.0} / {:.0}, High pluck {:.0} / {:.0}, \
         EP bow Eco {:.0} / {:.0}, High {:.0} / {:.0}, table bow Eco {:.0} / {:.0}, High {:.0} / {:.0}",
        priced(57.0, Bowing::None, false),
        (pluck16 - idle) / 16.0,
        priced(57.0, Bowing::None, true),
        (high16 - idle) / 16.0,
        priced(54.0, Bowing::ElastoPlastic, false),
        (bow_ep - idle) / 4.0,
        priced(54.0, Bowing::ElastoPlastic, true),
        (bow_ep_high - idle) / 4.0,
        priced(75.0, Bowing::Table, false),
        (bow_table - idle) / 4.0,
        priced(75.0, Bowing::Table, true),
        (bow_table_high - idle) / 4.0
    );
    println!(
        "8 voices x 3 strings {strings3:.0} vs x 1 {strings1:.0}: {:.0} ns per extra string",
        (strings3 - strings1) / 16.0
    );
    println!(
        "8 voices with vibrato {vib8:.0} vs without {strings1:.0}: {:+.0} %",
        100.0 * (vib8 / strings1 - 1.0)
    );
    println!(
        "4 sympathetic {sym4:.0} -> {:.0} ns each",
        (sym4 - idle) / 4.0
    );
    println!(
        "background Near {near:.0} ({:.2} ns per of 75 modes), Wide {wide:.0} ({:.2} ns per of 291)",
        (near - idle) / 75.0,
        (wide - idle) / 291.0
    );
    println!(
        "8 fretted {fretted:.0} vs open {strings1:.0}: {:+.0} ns per voice",
        (fretted - strings1) / 8.0
    );
}

/// A background string's retune (plan 26 item 6: priced per retuned
/// resonator), timed on the bank alone: Wide on High, 97 strings x 6.
#[test]
#[ignore]
fn bench_background_retune() {
    use physmod_core::background::{BackgroundBank, BankParams};
    let mut bank = BackgroundBank::new(FS);
    let p = BankParams {
        t60: 4.0,
        brightness: 0.5,
        stiffness: 0.0005,
        modes: 6,
    };
    let pitches: Vec<f64> = (0..97)
        .map(|k| 440.0 * 2f64.powf((k as f64 - 48.0) / 12.0))
        .collect();
    bank.configure(&pitches, &p, 1.0);
    let rounds = 2_000;
    let start = Instant::now();
    for r in 0..rounds {
        let detune = 1.0 + 1e-6 * r as f64;
        for (j, f) in pitches.iter().enumerate() {
            bank.retune(j, f * detune, p.stiffness);
        }
        bank.finish_retune();
    }
    let ns = start.elapsed().as_nanos() as f64 / (rounds * 97 * 6) as f64;
    println!("background retune {ns:.1} ns per resonator");
}

/// The body (plan 7): one retune of its 32 modes (a Size glide, priced
/// per sub-block while it moves) and one bank per sample (a Shape switch
/// runs two while it crossfades), timed on `Body` alone.
#[test]
#[ignore]
fn bench_body() {
    use physmod_core::body::{Body, Shape};
    use physmod_core::bridge::Template;
    let mut body = Body::new(FS, Template::Rounded, Shape::default());
    let rounds = 20_000;
    let start = Instant::now();
    for r in 0..rounds {
        let size = if r % 2 == 0 { 1.0 } else { 1.001 };
        body.set_shape(Shape {
            size_m: size,
            ..Shape::default()
        });
        body.sub_block(1.0);
    }
    let retune = start.elapsed().as_nanos() as f64 / rounds as f64;
    let samples = 2_000_000;
    let start = Instant::now();
    let mut acc = 0.0;
    for n in 0..samples {
        acc += body.tick(if n % 100 == 0 { 1.0 } else { 0.0 });
    }
    let tick = start.elapsed().as_nanos() as f64 / samples as f64;
    println!("body retune {retune:.0} ns, tick {tick:.1} ns/sample ({acc:e})");
}

/// Rattles and the creak (plan 7): the body driven hard enough that its
/// rattles (all `MAX_RATTLES`) strike, timed with and without them (the difference per
/// rattle is `RATTLE_NS`), and the creak's tick on a strained board
/// (`CREAK_NS`), interleaved in one process.
#[test]
#[ignore]
fn bench_cabinet() {
    use physmod_core::body::{Body, Shape};
    use physmod_core::bridge::Template;
    use physmod_core::creak::{self, Creak};
    use physmod_core::params;
    use physmod_core::rattle::Rattle;
    let values = params::ParamValues::default();
    let samples = 1_000_000;
    let force = |n: usize| 3.0 * (2.0 * std::f64::consts::PI * 190.0 * n as f64 / FS).sin();
    let time = |rattles: usize, gap_m: f64| {
        let mut body = Body::new(FS, Template::Rounded, Shape::default());
        let mut rs: Vec<Rattle> = (0..rattles)
            .map(|s| {
                let mut p = params::rattle_params(&values, s);
                p.gap_m = gap_m;
                let mut r = Rattle::new(p, FS);
                r.coupling = body.coupling_at(p.x, p.y);
                r
            })
            .collect();
        let start = Instant::now();
        let mut acc = 0.0;
        for n in 0..samples {
            acc += body.tick_with(force(n), &mut rs).0;
        }
        let ns = start.elapsed().as_nanos() as f64 / samples as f64;
        let strikes: u32 = rs.iter().map(|r| r.impacts()).sum();
        (ns, strikes, acc)
    };
    let (bare, _, _) = time(0, 0.0);
    let n = params::MAX_RATTLES;
    let (all, strikes, _) = time(n, 5e-6);
    let (resting, untouched, _) = time(n, 1e-3);
    let (bare2, _, _) = time(0, 0.0);
    let mut c = Creak::new(FS);
    c.set(creak::threshold(1.0, 0.0), 275.0);
    let start = Instant::now();
    let mut acc = 0.0;
    for n in 0..samples {
        acc += c.tick(3e-5 * (1.0 + (n as f64 * 1e-4).sin()) * force(n));
    }
    let creak_ns = start.elapsed().as_nanos() as f64 / samples as f64;
    println!(
        "body {bare:.1}/{bare2:.1} ns, with {n} rattles {all:.1} ns ({strikes} strikes): \
         {:.1} ns per rattle; {n} out of reach {resting:.1} ns ({untouched} strikes): {:.1} ns \
         per rattle; creak {creak_ns:.1} ns ({} slips, {acc:e})",
        (all - 0.5 * (bare + bare2)) / n as f64,
        (resting - 0.5 * (bare + bare2)) / n as f64,
        c.slips()
    );
}

/// The residual body FIR (plan 19.17): ns per sample of the running
/// convolution at 48/96/192 kHz on a busy input (`RESIDUAL_TAP_NS` is the
/// 48 kHz figure per tap), and the main thread's design time per table.
#[test]
#[ignore]
fn bench_residual() {
    use physmod_core::body::Shape;
    use physmod_core::bridge::Template;
    use physmod_core::residual::{self, design, ResidualFir, ResidualKey};
    for fs in [48_000.0, 96_000.0, 192_000.0] {
        let key = ResidualKey::new(Template::Upright, &Shape::default());
        let start = Instant::now();
        let table = design(key, fs);
        let design_ms = start.elapsed().as_secs_f64() * 1e3;
        let taps = table.taps.len();
        let mut fir = ResidualFir::new(fs, table);
        let samples = 1_000_000;
        let start = Instant::now();
        let mut acc = 0.0;
        for n in 0..samples {
            acc += fir.tick(((n * 7919) % 1000) as f64 * 1e-3 - 0.5);
        }
        let ns = start.elapsed().as_nanos() as f64 / samples as f64;
        println!(
            "residual at {fs} Hz: {taps} taps, {ns:.1} ns/sample ({:.3} ns/tap), \
             Upright design {design_ms:.1} ms ({acc:e})",
            ns / taps as f64
        );
    }
    // Shorter tables at 48 kHz (the cheaper variants' FIR part).
    for taps in [512, 256, 128, 64] {
        let key = ResidualKey::new(Template::Upright, &Shape::default());
        let table = residual::design_with(key, 48_000.0, taps, 0.007, residual::TOP_HZ);
        let mut fir = ResidualFir::new(48_000.0, table);
        let samples = 1_000_000;
        let start = Instant::now();
        let mut acc = 0.0;
        for n in 0..samples {
            acc += fir.tick(((n * 7919) % 1000) as f64 * 1e-3 - 0.5);
        }
        let ns = start.elapsed().as_nanos() as f64 / samples as f64;
        println!("residual at 48 kHz, {taps} taps: {ns:.1} ns/sample ({acc:e})");
    }
}

/// The mics (plan 9, 29): the two output chains per sample (`MICS_NS`,
/// two mics apart so one channel delays, two rattles' clinks), the body
/// bank heard by two listeners against one (part of `MICS_NS`), and the
/// work while a mic moves, once per sub-block: the scene worked out again
/// and both listeners' per-mode weights (`MIC_MOVE_NS`).
#[test]
#[ignore]
fn bench_mics() {
    use physmod_core::body::{self, Shape};
    use physmod_core::bridge::Template;
    use physmod_core::canvas::Outline;
    use physmod_core::mics::{self, Mics, Scene};
    use physmod_core::modal_bank::{ModalBank, LISTENERS, MAX_MODES};
    let values = params::ParamValues::default();
    let outline = Outline::new(Template::Rounded);
    let mut v = values;
    v.set(params::mic_param(1, params::mic::DISTANCE), 0.8);
    let scene = Scene::from_params(&v, &outline, 0.0, 0b101);
    let setup = mics::setup(&scene);
    let samples = 1_000_000;
    let input = |n: usize| ((n * 7919) % 1000) as f64 * 1e-3 - 0.5;
    let mut m = Mics::new(FS);
    m.snap(&setup.channels);
    let mut clinks = [0.0; params::MAX_RATTLES];
    let start = Instant::now();
    let mut acc = 0.0;
    for n in 0..samples {
        if n % 32 == 0 {
            m.sub_block(&setup.channels, 32);
        }
        let x = input(n);
        clinks[0] = 0.1 * x;
        clinks[2] = -0.1 * x;
        let [l, r] = m.tick([x, -x], &clinks, 0b101, 0.3 * x, 0.1 * x, 1.0);
        acc += l + r;
    }
    let chains = start.elapsed().as_nanos() as f64 / samples as f64;

    let spec = body::template_spec(Template::Rounded);
    let modes = body::modes_for(&spec, &Shape::default());
    let mut bank = ModalBank::new(&modes[..spec.count], FS);
    bank.set_weights(&[[0.7; MAX_MODES]; LISTENERS]);
    let start = Instant::now();
    for n in 0..samples {
        acc += bank.tick(input(n));
    }
    let one = start.elapsed().as_nanos() as f64 / samples as f64;
    let start = Instant::now();
    for n in 0..samples {
        let [a, b] = bank.tick2(input(n));
        acc += a + b;
    }
    let two = start.elapsed().as_nanos() as f64 / samples as f64;

    let moves = 20_000;
    let start = Instant::now();
    for i in 0..moves {
        let mut v = values;
        v.set(
            params::mic_param(0, params::mic::ANGLE),
            -180.0 + i as f64 * 0.01,
        );
        let scene = Scene::from_params(&v, &outline, 0.0, 0b101);
        let s = mics::setup(&scene);
        for l in &s.listeners {
            acc += body::listener_weights(&spec, Template::Rounded, l, 1)[3] as f64;
        }
        acc += s.channels[0].body;
    }
    let moving = start.elapsed().as_nanos() as f64 / moves as f64;
    println!(
        "mic chains {chains:.1} ns/sample; body bank one listener {one:.1}, two {two:.1} \
         ns/sample; a mic move {moving:.0} ns per sub-block ({acc:e})"
    );
}

/// The passivity guard's `energy()` (review D4): ns per call of one
/// polarisation's loop sum at several pitches, and per sample at the
/// guard's one look per 32 samples. A running sum would add a read, a
/// square and an add per line per sample (6-8 lines): not cheaper than
/// this vectorised sum even at E1, so the guard keeps summing.
#[test]
#[ignore]
fn bench_guard_energy() {
    use physmod_core::fdtd_string::StringParams;
    use physmod_core::waveguide_string::WaveguideString;
    for f0 in [41.2, 82.4, 131.0, 262.0, 1046.0] {
        let p = StringParams {
            f0,
            tension: 600.0,
            length_a4: 0.35,
            stiffness: 1e-4,
            t60: 4.0,
            brightness: 0.6,
            bend_range: 2.0,
        };
        let mut w = WaveguideString::new(FS);
        w.configure(&p, 0.15);
        let n = 200_000;
        let start = Instant::now();
        let mut acc = 0.0;
        for _ in 0..n {
            acc += w.energy();
        }
        let ns = start.elapsed().as_nanos() as f64 / n as f64;
        println!(
            "guard energy at {f0} Hz: {ns:.0} ns per call, {:.1} ns per sample per polarisation ({acc:e})",
            ns / 32.0
        );
    }
}
