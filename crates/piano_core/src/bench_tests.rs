//! `#[ignore]`d benchmark of the engine on the real sets, for the plan's R1 (`worst`), R2
//! (`chord10`) and R4 (`electric_fx`), with the voice counts each scenario claims asserted and a
//! per-feature cost table. The plugin's own bench (`bench_piano_voices` in the app) plays the
//! same scenarios through the `.clap`; the counts can only be read here, so the two scripts are
//! kept alike by hand: same keys, same velocities, same cycle.
//!
//! `SLIMPHONIC_PIANO_SETS=<folder holding grand/ and electric/>` (default
//! `~/.cache/slimphonic/live/piano-sets`):
//! `cargo test --release bench_piano_engine -- --ignored --nocapture`
//! Note `powerprofilesctl get` with the numbers.

use crate::test_support::render;
use crate::{Caps, Engine, SoundSet};
use note_expression::Kind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const BLOCK: usize = 256;
const RATE: f64 = 48_000.0;
/// The cycle of `worst` and of the restruck chord, in blocks: shorter than the blend's 0.3 s
/// (56 blocks) and than the shortest release noise (58 blocks), so both are always sounding.
const CYCLE: usize = 48;

/// The 64 keys of `worst`: from A1 (the lowest with a unison) up.
const WORST_KEYS: std::ops::Range<u8> = 33..97;
/// A note's four expressions, all off neutral, given at its note-on by the `expressive` cases.
const EXPRESSIONS: [(Kind, f64); 4] = [
    (Kind::Pan, 0.3),
    (Kind::Tuning, 0.5),
    (Kind::Pressure, 0.5),
    (Kind::Brightness, 0.8),
];
/// The ten-note chord of `chord10`.
const CHORD: [u8; 10] = [48, 52, 55, 60, 64, 67, 72, 76, 79, 84];

fn sets_dir() -> PathBuf {
    std::env::var_os("SLIMPHONIC_PIANO_SETS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").expect("HOME"))
                .join(".cache/slimphonic/live/piano-sets")
        })
}

fn load(name: &str) -> Arc<SoundSet> {
    Arc::new(SoundSet::load(&sets_dir().join(name)).expect("the real set loads"))
}

/// An engine with the plugin's default parameters (`params.rs`) at Polyphony 64.
fn engine(set: &Arc<SoundSet>) -> Engine {
    let mut e = Engine::new(set.clone(), Caps::default(), RATE);
    e.set_tone(0.0);
    e.set_touch(0.5);
    e.set_mechanics(0.3);
    e.set_width(1.0);
    e.set_resonance(0.5);
    e
}

/// A velocity that starts a blend pair on a middle key, and one that does not, found by trying
/// (never from the layer table), as MIDI integers the plugin bench plays too.
fn velocities(set: &Arc<SoundSet>) -> (u8, u8) {
    let pairs = |v: u8| {
        let mut e = engine(set);
        e.note_on(60, f64::from(v), 0);
        e.blend_pairs()
    };
    let blends: Vec<u8> = (1..=127).filter(|&v| pairs(v) == 1).collect();
    let plain = (90..=127)
        .find(|&v| pairs(v) == 0)
        .expect("a plain velocity");
    (blends[blends.len() / 2], plain)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scene {
    Worst,
    Chord10,
    Chord10Held,
    Idle,
}

/// What a case switches off, for the per-feature table.
#[derive(Clone, Copy, Default)]
struct Without {
    unison: bool,
    bank: bool,
    noises: bool,
    blend: bool,
}

struct Case {
    name: String,
    engine: Engine,
    scene: Scene,
    blend: f64,
    plain: f64,
    /// Every note struck also gets `EXPRESSIONS`.
    expressive: bool,
    times: Vec<f64>,
}

impl Case {
    fn new(name: &str, set: &Arc<SoundSet>, scene: Scene, without: Without) -> Self {
        let (blend, plain) = velocities(set);
        let mut engine = engine(set);
        if without.unison {
            engine.set_width(0.5);
        }
        if without.bank {
            engine.set_resonance(0.0);
        }
        if without.noises {
            engine.set_mechanics(0.0);
        }
        let blend = if without.blend { plain } else { blend };
        Self {
            name: name.into(),
            engine,
            scene,
            blend: f64::from(blend),
            plain: f64::from(plain),
            expressive: false,
            times: Vec::new(),
        }
    }

    /// The events of block `block`, all at its frame 0 (the engine takes them there).
    fn play(&mut self, block: usize) {
        let e = &mut self.engine;
        let at = block % CYCLE;
        match self.scene {
            Scene::Worst => {
                if at == 0 {
                    e.set_pedal(0.0, 0);
                    for (i, key) in WORST_KEYS.enumerate() {
                        e.note_on(key, if i % 2 == 0 { self.blend } else { self.plain }, 0);
                        if self.expressive {
                            express_all(e, key);
                        }
                    }
                }
                // 16 of the plain keys let go with the pedal up: 16 release noises.
                if at == 1 {
                    for key in WORST_KEYS.skip(1).step_by(4) {
                        e.note_off(key, 64.0, 0);
                    }
                }
                if at == 3 {
                    e.set_pedal(1.0, 0);
                }
            }
            Scene::Chord10 | Scene::Chord10Held => {
                let held = self.scene == Scene::Chord10Held;
                // The pedal is up for the strike (a note struck over a ringing one with the
                // pedal down would keep both), down again a few frames later.
                if block == 0 || (!held && at == 0) {
                    e.set_pedal(0.0, 0);
                    for key in CHORD {
                        e.note_on(key, self.blend, 0);
                        if self.expressive {
                            express_all(e, key);
                        }
                    }
                    e.set_pedal(1.0, 16);
                }
            }
            Scene::Idle => {}
        }
    }

    fn block(&mut self, block: usize, timed: bool) {
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let start = Instant::now();
        self.play(block);
        self.engine.render(&mut l, &mut r);
        std::hint::black_box((&l, &r));
        if timed {
            self.times.push(start.elapsed().as_secs_f64() * 1e6);
        }
    }
}

fn express_all(engine: &mut Engine, key: u8) {
    for (kind, value) in EXPRESSIONS {
        engine.express(key, kind, value, 0);
    }
}

/// Runs the cases round robin (the same clock for all), 300 warm-up blocks then 4000.
fn run(cases: &mut [Case]) {
    for block in 0..4300 {
        for case in cases.iter_mut() {
            case.block(block, block >= 300);
        }
    }
}

fn stats(times: &mut [f64]) -> (f64, f64, f64) {
    times.sort_by(f64::total_cmp);
    (
        times[times.len() / 2],
        times[times.len() * 9 / 10],
        times[times.len() - 1],
    )
}

fn print_row(case: &mut Case, budget: &str) {
    let (median, p90, worst) = stats(&mut case.times);
    let period = BLOCK as f64 / RATE * 1e6;
    println!(
        "[bench] {:<28} median {:>7.1} us  p90 {:>7.1}  worst {:>7.1}  {:>5.2} % of the period  {budget}",
        case.name,
        median,
        p90,
        worst,
        median / period * 100.0
    );
}

/// The counts `worst` claims, read at block 5 of a cycle (the second cycle, so every strike has
/// replaced an older note).
#[test]
#[ignore = "benchmark on the real sets: run by hand, see the module docs"]
fn bench_piano_engine_counts() {
    let grand = load("grand");
    // The plugin bench plays these two (`PIANO_BLEND`, `PIANO_PLAIN` in the app's bench.rs).
    assert_eq!(velocities(&grand), (70, 90));
    let mut worst = Case::new("worst", &grand, Scene::Worst, Without::default());
    for block in 0..CYCLE + 6 {
        worst.block(block, false);
    }
    let e = &worst.engine;
    println!(
        "[counts] worst: notes {} pairs {} unison {} noises {} bank asleep {}",
        e.active_voices(),
        e.blend_pairs(),
        e.unison_voices(),
        e.noise_voices(),
        e.resonance_asleep()
    );
    assert_eq!(e.active_voices(), 64);
    assert_eq!(e.blend_pairs(), 32);
    assert_eq!(e.unison_voices(), 16);
    assert_eq!(e.noise_voices(), 16);
    assert!(!e.resonance_asleep());
    let mut chord = Case::new("chord10", &grand, Scene::Chord10, Without::default());
    for block in 0..CYCLE + 6 {
        chord.block(block, false);
    }
    let e = &chord.engine;
    println!(
        "[counts] chord10: notes {} pairs {} unison {} bank asleep {}",
        e.active_voices(),
        e.blend_pairs(),
        e.unison_voices(),
        e.resonance_asleep()
    );
    assert_eq!(e.active_voices(), 10);
    assert_eq!(e.blend_pairs(), 10);
    assert_eq!(e.unison_voices(), 10);
    assert!(!e.resonance_asleep());
}

/// R1, R2, R4 and what each feature costs: `cargo test --release bench_piano_engine_costs
/// -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark on the real sets: run by hand, see the module docs"]
fn bench_piano_engine_costs() {
    let grand = load("grand");
    let electric = load("electric");
    let none = Without::default();
    let mut cases = vec![
        Case::new("worst", &grand, Scene::Worst, none),
        Case::new("chord10", &grand, Scene::Chord10, none),
        Case::new("chord10 held", &grand, Scene::Chord10Held, none),
        Case::new("idle", &grand, Scene::Idle, none),
    ];
    let off = |u, b, n, bl| Without {
        unison: u,
        bank: b,
        noises: n,
        blend: bl,
    };
    for scene in [Scene::Worst, Scene::Chord10] {
        let tag = format!("{scene:?}").to_lowercase();
        cases.extend([
            Case::new(
                &format!("{tag} - unison"),
                &grand,
                scene,
                off(true, false, false, false),
            ),
            Case::new(
                &format!("{tag} - bank"),
                &grand,
                scene,
                off(false, true, false, false),
            ),
            Case::new(
                &format!("{tag} - noises"),
                &grand,
                scene,
                off(false, false, true, false),
            ),
            Case::new(
                &format!("{tag} - blend"),
                &grand,
                scene,
                off(false, false, false, true),
            ),
            Case::new(
                &format!("{tag} notes only"),
                &grand,
                scene,
                off(true, true, true, true),
            ),
        ]);
    }
    // R4's scenario: the electric engine, ten notes, the three effects at 1.
    let mut fx = Case::new("electric_fx", &electric, Scene::Chord10, none);
    fx.engine.set_drive(1.0);
    fx.engine.set_chorus(1.0);
    fx.engine.set_tremolo(1.0);
    cases.push(fx);
    cases.push(Case::new(
        "electric chord10 fx 0",
        &electric,
        Scene::Chord10,
        none,
    ));
    // N5: the same two scenes with all four expressions on every note.
    for (name, scene) in [
        ("worst expressive", Scene::Worst),
        ("chord10 expressive", Scene::Chord10),
    ] {
        let mut case = Case::new(name, &grand, scene, none);
        case.expressive = true;
        cases.push(case);
    }
    run(&mut cases);
    for case in &mut cases {
        let budget = match case.name.as_str() {
            "worst" => "R1 <= 640 us",
            "chord10" => "R2 <= 213 us",
            _ => "",
        };
        print_row(case, budget);
    }
    // The renders above are real: a silent engine would pass any budget.
    let (l, r) = render(&mut cases[0].engine, BLOCK);
    assert!(l.iter().chain(&r).any(|s| s.abs() > 1e-4));
}
