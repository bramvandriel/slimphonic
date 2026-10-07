//! Phase-0 spike (plan 14.0, 19.15): renders the blind A/B phrases for
//! the three candidate engines, maps the bow's playable region, and
//! measures cost.
//!
//! `cargo run --release --example spike -- <out-dir> [all|phrases|playability|cost]`
//!
//! Engines: A = FDTD string + physical exciters (elasto-plastic bow,
//! Hunt-Crossley hammer, plectrum); B = waveguide + PASP table bow +
//! commuted hammer + raised-cosine pluck; C = waveguide + the same
//! physical exciters as A (the friction model on a waveguide junction).
//! All three sit on the same bridge network (modal main node, second
//! polarisation, optional sympathetic string) and are heard the same way
//! (bridge velocity), so only the string/exciter model differs.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use physmod_core::analysis;
use physmod_core::bridge::{ModalNode, PortSums, StringScale, Template, WOOD_WAVE_SPEED};
use physmod_core::cost;
use physmod_core::defaults;
use physmod_core::engine::{
    Engine, EngineConfig, EngineStats, ExciterSpec, NoteSpec, StringModel, SympatheticSpec,
};
use physmod_core::exciters::bow::FrictionParams;
use physmod_core::exciters::Collision;
use physmod_core::fdtd_string::{FdtdString, StringParams};
use physmod_core::instrument::Instrument;
use physmod_core::playability::{self, BowModel};
use physmod_core::units::{self, midi_to_hz};
use physmod_core::waveguide_string::WaveguideString;

const FS: f64 = 48_000.0;
/// Control block: events and bow-force changes land on these edges.
const BLOCK: usize = 32;
/// Default bow speed (m/s), inside the playable map at every force.
const BOW_SPEED: f64 = 0.12;
/// The Schelleng-relative knob's default (centre of the window).
const BOW_KNOB: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EngineKind {
    A,
    B,
    C,
}

const ENGINES: [EngineKind; 3] = [EngineKind::A, EngineKind::B, EngineKind::C];

impl EngineKind {
    fn model(self) -> StringModel {
        match self {
            EngineKind::A => StringModel::Fdtd,
            _ => StringModel::Waveguide,
        }
    }

    fn bow_model(self) -> BowModel {
        match self {
            EngineKind::B => BowModel::Table,
            _ => BowModel::ElastoPlastic,
        }
    }

    fn describe(self) -> &'static str {
        match self {
            EngineKind::A => {
                "A = FDTD stiff string + physical exciters (elasto-plastic bow, Hunt-Crossley hammer, plectrum)"
            }
            EngineKind::B => {
                "B = waveguide string + PASP table bow / commuted hammer / raised-cosine pluck"
            }
            EngineKind::C => {
                "C = waveguide string + A's physical exciters (elasto-plastic bow on a waveguide junction)"
            }
        }
    }
}

/// The exciter family a phrase asks for; each engine picks its own
/// exciter for it.
#[derive(Clone, Copy, Debug)]
enum Excite {
    Bow { force: f64, speed: f64 },
    Hammer { velocity: u8 },
    Pick { protrusion: f64, velocity: u8 },
}

fn exciter_for(kind: EngineKind, e: Excite, f0: f64) -> ExciterSpec {
    let friction = FrictionParams::default();
    match (kind, e) {
        (EngineKind::B, Excite::Bow { force, speed }) => ExciterSpec::TableBow {
            force,
            speed,
            friction,
            attack: physmod_core::exciters::bow::BOW_ATTACK_S,
        },
        (_, Excite::Bow { force, speed }) => ExciterSpec::Bow {
            force,
            speed,
            friction,
            attack: physmod_core::exciters::bow::BOW_ATTACK_S,
        },
        (EngineKind::B, Excite::Hammer { velocity }) => {
            ExciterSpec::CommutedHammer(defaults::hammer(f0, velocity))
        }
        (_, Excite::Hammer { velocity }) => ExciterSpec::Hammer(defaults::hammer(f0, velocity)),
        (
            kind,
            Excite::Pick {
                protrusion,
                velocity,
            },
        ) => {
            let mut p = defaults::plectrum(f0, velocity);
            p.protrusion = protrusion;
            if kind == EngineKind::B {
                ExciterSpec::RaisedCosinePluck(p)
            } else {
                ExciterSpec::Plectrum(p)
            }
        }
    }
}

fn note(
    kind: EngineKind,
    string: StringParams,
    e: Excite,
    position: f64,
    strings: usize,
) -> NoteSpec {
    let (detune_cents, strength) = defaults::unison(strings);
    NoteSpec {
        model: kind.model(),
        string,
        strings,
        detune_cents,
        strength,
        overrides: [None; 3],
        exciter: exciter_for(kind, e, string.f0),
        position,
        secondary_share: match e {
            Excite::Bow { .. } => 0.0,
            Excite::Hammer { .. } => 0.1,
            Excite::Pick { .. } => 0.2,
        },
        secondary: true,
        damper: None,
        termination: None,
        buzz: None,
        secondary_stiffness: 1.0,
        heard: 1.0,
    }
}

/// The default bow at `beta`: Schelleng-relative knob at `knob`.
fn bow(kind: EngineKind, string: &StringParams, beta: f64, knob: f64) -> Excite {
    Excite::Bow {
        force: playability::schelleng_force(
            kind.bow_model(),
            Template::Rounded,
            knob,
            beta,
            string.wave_impedance(),
            BOW_SPEED,
        ),
        speed: BOW_SPEED,
    }
}

/// The string used for hammer phrases: the Init string with a piano-like
/// sustain (a hammered string with the Init 4 s damping sounds like a
/// dulcimer, which hides the double decay the phrases are about).
fn hammer_string(f0: f64) -> StringParams {
    StringParams {
        t60: 12.0,
        brightness: 0.5,
        ..defaults::init_string(f0)
    }
}

// A phrase holds a handful of these: the size difference is irrelevant.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug)]
enum Event {
    /// Start a note at t (s); it becomes voice number `index` in the
    /// phrase's own numbering (the order of `On` events).
    On(f64, NoteSpec),
    /// Release the n-th started note at t.
    Off(f64, usize),
    /// Set the n-th note's bow (force N, speed m/s) from t on.
    Bow(f64, usize, f64, f64),
}

impl Event {
    fn time(&self) -> f64 {
        match *self {
            Event::On(t, _) | Event::Off(t, _) | Event::Bow(t, _, _, _) => t,
        }
    }
}

thread_local! {
    /// Solver/guard counters summed over every render since the last
    /// `take_stats`, for the per-take diagnostics.
    static STATS: std::cell::Cell<EngineStats> = std::cell::Cell::new(EngineStats::default());
}

fn take_stats() -> EngineStats {
    STATS.with(|s| s.replace(EngineStats::default()))
}

/// Renders an event list (sorted by time) at block resolution.
fn render(config: EngineConfig, events: &[Event], seconds: f64) -> (Vec<f32>, Engine) {
    let mut engine = Engine::new(config);
    let total = (seconds * FS) as usize;
    let mut out = vec![0.0f32; total];
    let mut voices: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut pos = 0;
    while pos < total {
        let block_end = (pos + BLOCK) as f64 / FS;
        while next < events.len() && events[next].time() < block_end {
            match events[next] {
                Event::On(_, n) => {
                    let v = engine.note_on(&n).expect("phrase uses too many voices");
                    voices.push(v);
                }
                Event::Off(_, i) => engine.note_off(voices[i]),
                Event::Bow(_, i, force, speed) => engine.set_bow(voices[i], force, speed),
            }
            next += 1;
        }
        let end = (pos + BLOCK).min(total);
        engine.process(&mut out[pos..end]);
        pos = end;
    }
    let st = engine.stats();
    STATS.with(|s| {
        let mut acc = s.get();
        acc.bow.solves += st.bow.solves;
        acc.bow.non_converged += st.bow.non_converged;
        acc.bow.iterations += st.bow.iterations;
        acc.runaway_voices += st.runaway_voices;
        s.set(acc);
    });
    (out, engine)
}

fn config(template: Template) -> EngineConfig {
    EngineConfig::new(FS, template)
}

// ---------------------------------------------------------------------
// WAV output: 44-byte header, 32-bit float mono.

fn write_wav(path: &Path, samples: &[f32]) {
    let data_len = (samples.len() * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 4);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&(FS as u32).to_le_bytes());
    bytes.extend_from_slice(&(FS as u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    fs::File::create(path)
        .and_then(|mut f| f.write_all(&bytes))
        .expect("write wav");
}

/// -6 dBFS peak, and a 5 ms fade at the end so no file ends on a click.
fn normalise(mut x: Vec<f32>) -> Vec<f32> {
    let peak = analysis::peak(&x);
    let gain = if peak > 0.0 { 0.501_187 / peak } else { 0.0 };
    let fade = (0.005 * FS) as usize;
    let n = x.len();
    for (i, v) in x.iter_mut().enumerate() {
        let tail = if i + fade > n {
            (n - i) as f64 / fade as f64
        } else {
            1.0
        };
        *v = (*v as f64 * gain * tail) as f32;
    }
    x
}

// ---------------------------------------------------------------------
// Playability map (plan 19.6)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    /// One stick-slip cycle per period, periodic.
    Helmholtz,
    /// More than one slip per period (too little force).
    MultiSlip,
    /// Aperiodic (too much force: raucous / crunch).
    Raucous,
    /// Never slips.
    NoSlip,
}

impl Motion {
    fn symbol(self) -> char {
        match self {
            Motion::Helmholtz => 'H',
            Motion::MultiSlip => 'm',
            Motion::Raucous => 'R',
            Motion::NoSlip => '.',
        }
    }
}

/// Bows `f0` at `beta` for 100 ms on `kind` (A or C) and classifies the
/// motion over 60..100 ms:
/// - a slip starts when the string at the bow point moves backwards
///   faster than the bow moves forwards (v_rel < -v_b) and ends when the
///   string is caught again (|v_rel| < v_b / 4); the hysteresis keeps the
///   bristles' small stick-phase creep from counting as slips;
/// - Helmholtz iff 0.85..1.15 slips per nominal period and the bridge
///   force's normalised autocorrelation at the best lag within +-10 % of
///   the nominal period is >= 0.9 (periodic at the right pitch);
/// - more slips -> MultiSlip; fewer (or aperiodic) -> Raucous; the string
///   never caught at all -> NoSlip... reported as '.'.
///
/// Returns the class and the slip fraction (how much of the period the
/// string slides; ideal Helmholtz slides for beta of it).
fn classify(kind: EngineKind, f0: f64, beta: f64, force: f64, speed: f64) -> (Motion, f64) {
    classify_on(Template::Rounded, kind, f0, beta, force, speed)
}

fn classify_on(
    template: Template,
    kind: EngineKind,
    f0: f64,
    beta: f64,
    force: f64,
    speed: f64,
) -> (Motion, f64) {
    let string = defaults::init_string(f0);
    let n = note(kind, string, Excite::Bow { force, speed }, beta, 1);
    let mut engine = Engine::new(config(template));
    engine.note_on(&n).expect("one voice");
    let total = (0.1 * FS) as usize;
    let start = (0.06 * FS) as usize;
    let mut v_rel = Vec::with_capacity(total);
    let mut bridge = Vec::with_capacity(total);
    let mut one = [0.0f32; 1];
    for _ in 0..total {
        engine.process(&mut one);
        v_rel.push(engine.bow_relative_velocity(0).unwrap_or(0.0));
        bridge.push(engine.bridge_force());
    }
    let mut slipping = false;
    let mut slips = 0;
    let mut slip_samples = 0;
    for v in &v_rel[start..] {
        if slipping {
            slip_samples += 1;
            if v.abs() < 0.25 * speed {
                slipping = false;
            }
        } else if *v < -speed {
            slipping = true;
            slips += 1;
        }
    }
    let window = (total - start) as f64;
    let per_period = slips as f64 / (window / FS * f0);
    let slip_fraction = slip_samples as f64 / window;
    let nominal = FS / f0;
    let periodic = ((nominal * 0.9) as usize..=(nominal * 1.1) as usize)
        .map(|lag| analysis::autocorrelation(&bridge[start..], lag))
        .fold(0.0f64, f64::max);
    let motion = if slips == 0 {
        Motion::NoSlip
    } else if (0.85..=1.15).contains(&per_period) && periodic >= 0.9 {
        Motion::Helmholtz
    } else if per_period > 1.15 {
        Motion::MultiSlip
    } else {
        Motion::Raucous
    };
    (motion, slip_fraction)
}

fn log_space(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| lo * (hi / lo).powf(i as f64 / (n - 1) as f64))
        .collect()
}

/// The longest run of Helmholtz steps, tolerating isolated one-step
/// holes (a single raucous step between two playing ones reads as noise
/// in the metric, not as a closed window). Returns (first, last, holes).
fn helmholtz_run(row: &[Motion]) -> Option<(usize, usize, usize)> {
    let mut best: Option<(usize, usize, usize)> = None;
    let mut i = 0;
    while i < row.len() {
        if row[i] != Motion::Helmholtz {
            i += 1;
            continue;
        }
        let (start, mut end, mut holes) = (i, i, 0);
        let mut j = i + 1;
        while j < row.len() {
            if row[j] == Motion::Helmholtz {
                end = j;
            } else if j + 1 < row.len() && row[j + 1] == Motion::Helmholtz {
                holes += 1;
            } else {
                break;
            }
            j += 1;
        }
        if best.is_none_or(|(s, e, _)| end - start > e - s) {
            best = Some((start, end, holes));
        }
        i = j;
    }
    best
}

fn playability(out: &Path) {
    let f0 = 220.0;
    let string = defaults::init_string(f0);
    let r_s = string.wave_impedance();
    let mut txt = String::new();
    let _ = writeln!(
        txt,
        "Playability map, engine A (FDTD + elasto-plastic bow, Willemsen et al. 2019 constants),\n\
         A3 = {f0} Hz, Init string (T = {} N, L = {:.3} m, R_s = {r_s:.3} kg/s), Rounded node.\n\
         Criterion (examples/spike.rs `classify`), over 60..100 ms after note-on: a slip starts\n\
         when v_rel < -v_b and ends when |v_rel| < v_b/4; Helmholtz (H) = 0.85..1.15 slips per\n\
         period and bridge force periodic at the nominal period (autocorrelation >= 0.9).\n\
         m = more slips per period, R = fewer slips or aperiodic (too little force to capture\n\
         the string at the low end, crunch at the high end), . = never caught.\n",
        string.tension,
        string.length(),
    );
    let forces = log_space(0.5, 100.0, 12);
    let speeds = log_space(0.05, 0.6, 12);
    txt += "beta = 0.12\nforce N \\ speed m/s";
    for s in &speeds {
        let _ = write!(txt, "{s:>6.3}");
    }
    txt += "\n";
    for f in forces.iter().rev() {
        let _ = write!(txt, "{f:>19.2}");
        for s in &speeds {
            let (m, _) = classify(EngineKind::A, f0, 0.12, *f, *s);
            let _ = write!(txt, "{:>6}", m.symbol());
        }
        txt += "\n";
    }

    for kind in [EngineKind::A, EngineKind::B] {
        let model = kind.bow_model();
        let _ = writeln!(
            txt,
            "\nForce window, engine {kind:?} ({model:?} bow), default bow speed {BOW_SPEED} m/s \
             (48 log steps, 0.2..200 N):"
        );
        let fine = log_space(0.2, 200.0, 48);
        let mut c_min = Vec::new();
        let mut c_max = Vec::new();
        for beta in [0.06, 0.12, 0.25] {
            let rows: Vec<(Motion, f64)> = fine
                .iter()
                .map(|f| classify(kind, f0, beta, *f, BOW_SPEED))
                .collect();
            let row: Vec<Motion> = rows.iter().map(|r| r.0).collect();
            let line: String = row.iter().map(|m| m.symbol()).collect();
            let _ = writeln!(txt, "beta {beta:.2}: {line}");
            match helmholtz_run(&row) {
                Some((lo, hi, holes)) => {
                    let (fmin, fmax) = (fine[lo], fine[hi]);
                    let cmin = fmin * beta * beta / (r_s * BOW_SPEED);
                    let cmax = fmax * beta / (r_s * BOW_SPEED);
                    c_min.push(cmin);
                    c_max.push(cmax);
                    let _ = writeln!(
                        txt,
                        "           F_min {fmin:.2} N, F_max {fmax:.2} N ({holes} one-step holes); \
                         C_min = F_min b^2/(R_s v_b) = {cmin:.4}, C_max = F_max b/(R_s v_b) = {cmax:.3}; \
                         slip fraction at the centre {:.2} (ideal = beta)",
                        rows[(lo + hi) / 2].1
                    );
                }
                None => txt += "           no Helmholtz window at this speed\n",
            }
        }
        if !c_min.is_empty() {
            let cmin = c_min.iter().cloned().fold(f64::MIN, f64::max);
            let cmax = c_max.iter().cloned().fold(f64::MAX, f64::min);
            let w = model.window(Template::Rounded, 0.12);
            let _ = writeln!(
                txt,
                "Conservative constants over the betas with a window (whole knob travel inside \
                 each): c_min = max = {cmin:.4}, c_max = min = {cmax:.3}. Compiled: c_min = {}, \
                 c_max = {}",
                w.c_min, w.c_max
            );
        }
    }
    txt += "\nKnob check with the compiled constants (knob 0..1 in 9 steps, default speed):\n";
    for (kind, f, beta) in [
        (EngineKind::A, f0, 0.06),
        (EngineKind::A, f0, 0.12),
        (EngineKind::A, f0, 0.25),
        (EngineKind::A, 110.0, 0.12),
        (EngineKind::A, 440.0, 0.12),
        (EngineKind::B, f0, 0.12),
        (EngineKind::B, f0, 0.25),
        (EngineKind::C, f0, 0.12),
        (EngineKind::C, f0, 0.25),
    ] {
        let rs = defaults::init_string(f).wave_impedance();
        let model = kind.bow_model();
        let line: String = (0..9)
            .map(|i| {
                let force = playability::schelleng_force(
                    model,
                    Template::Rounded,
                    i as f64 / 8.0,
                    beta,
                    rs,
                    BOW_SPEED,
                );
                classify(kind, f, beta, force, BOW_SPEED).0.symbol()
            })
            .collect();
        let (lo, hi) = playability::force_window(model, Template::Rounded, beta, rs, BOW_SPEED);
        let _ = writeln!(
            txt,
            "engine {kind:?} {f:>5} Hz, beta {beta:.2}: {line}   ({lo:.2}..{hi:.2} N)"
        );
    }
    fs::write(out.join("playability.txt"), &txt).expect("write playability.txt");
    print!("{txt}");
}

// ---------------------------------------------------------------------
// Phrases

struct Phrase {
    number: usize,
    title: &'static str,
    listen: &'static str,
    /// Per engine: the rendered audio.
    takes: Vec<(EngineKind, Vec<f32>)>,
    diagnostics: String,
}

fn concat(parts: Vec<Vec<f32>>) -> Vec<f32> {
    parts.into_iter().flatten().collect()
}

/// A bowed note held for `hold` s, then lifted, `tail` s of ring.
fn bowed(
    kind: EngineKind,
    template: Template,
    f0: f64,
    beta: f64,
    hold: f64,
    tail: f64,
) -> Vec<f32> {
    let s = defaults::init_string(f0);
    let events = [
        Event::On(0.0, note(kind, s, bow(kind, &s, beta, BOW_KNOB), beta, 1)),
        Event::Off(hold, 0),
    ];
    render(config(template), &events, hold + tail).0
}

fn phrase_1(kind: EngineKind) -> Vec<f32> {
    bowed(kind, Template::Rounded, 220.0, 0.12, 2.0, 0.8)
}

/// Force swept log-wise over 3 s from a quarter of F_min to twice F_max:
/// below, through and above the playable window.
fn phrase_2(kind: EngineKind) -> Vec<f32> {
    let s = defaults::init_string(220.0);
    let (lo, hi) = playability::force_window(
        kind.bow_model(),
        Template::Rounded,
        0.12,
        s.wave_impedance(),
        BOW_SPEED,
    );
    let (start, end) = (lo / 4.0, hi * 2.0);
    let mut events = vec![Event::On(
        0.0,
        note(
            kind,
            s,
            Excite::Bow {
                force: start,
                speed: BOW_SPEED,
            },
            0.12,
            1,
        ),
    )];
    let steps = (3.0 * FS / BLOCK as f64) as usize;
    for i in 1..=steps {
        let t = i as f64 * BLOCK as f64 / FS;
        let force = start * (end / start).powf(t / 3.0);
        events.push(Event::Bow(t, 0, force, BOW_SPEED));
    }
    events.push(Event::Off(3.0, 0));
    render(config(Template::Rounded), &events, 3.8).0
}

fn phrase_3(kind: EngineKind) -> Vec<f32> {
    concat(
        [0.06, 0.12, 0.25]
            .iter()
            .map(|b| bowed(kind, Template::Rounded, 220.0, *b, 1.5, 0.5))
            .collect(),
    )
}

/// A hammered note on the Upright body.
fn struck(
    kind: EngineKind,
    f0: f64,
    velocity: u8,
    strings: usize,
    seconds: f64,
    coupling: f64,
    share: Option<f64>,
) -> Vec<f32> {
    let s = hammer_string(f0);
    let mut n = note(
        kind,
        s,
        Excite::Hammer { velocity },
        defaults::HAMMER_POSITION,
        strings,
    );
    if let Some(sh) = share {
        n.secondary_share = sh;
    }
    let mut c = config(Template::Upright);
    c.polarisation_coupling = coupling;
    render(c, &[Event::On(0.0, n)], seconds).0
}

fn phrase_4(kind: EngineKind) -> Vec<f32> {
    let c3 = midi_to_hz(48.0);
    concat(
        [30u8, 80, 120]
            .iter()
            .map(|v| struck(kind, c3, *v, 1, 2.5, 0.1, None))
            .collect(),
    )
}

fn plucked(
    kind: EngineKind,
    template: Template,
    f0: f64,
    protrusion: f64,
    seconds: f64,
    sympathetic: Option<SympatheticSpec>,
) -> Vec<f32> {
    let s = defaults::init_string(f0);
    let n = note(
        kind,
        s,
        Excite::Pick {
            protrusion,
            velocity: 100,
        },
        defaults::PICK_POSITION,
        1,
    );
    let mut c = config(template);
    c.sympathetic = sympathetic;
    render(c, &[Event::On(0.0, n)], seconds).0
}

fn phrase_5(kind: EngineKind) -> Vec<f32> {
    let e2 = midi_to_hz(40.0);
    concat(vec![
        plucked(kind, Template::Rounded, e2, 0.001, 3.0, None),
        plucked(kind, Template::Rounded, e2, 0.004, 3.0, None),
    ])
}

fn phrase_6(kind: EngineKind) -> Vec<f32> {
    let a3 = 220.0;
    let sym = SympatheticSpec {
        string: defaults::init_string(a3 * 1.5),
        distance_m: 0.3,
        coupling: 1.0,
    };
    let p = defaults::plectrum(a3, 100).protrusion;
    concat(vec![
        plucked(kind, Template::Rounded, a3, p, 3.5, None),
        plucked(kind, Template::Rounded, a3, p, 3.5, Some(sym)),
    ])
}

fn phrase_7(kind: EngineKind) -> Vec<f32> {
    struck(kind, 220.0, 80, 3, 9.0, 0.1, None)
}

fn phrase_8(kind: EngineKind) -> Vec<f32> {
    concat(vec![
        struck(kind, 220.0, 80, 1, 6.0, 0.1, None),
        // Second polarisation disconnected: no node coupling, no share.
        struck(kind, 220.0, 80, 1, 6.0, 0.0, Some(0.0)),
    ])
}

/// Chromatic bowed run G4..C5 across the violin node's B1- mode (462 Hz).
fn phrase_9(kind: EngineKind) -> Vec<f32> {
    let mut events = Vec::new();
    let dur = 0.7;
    for (i, m) in (67..=72).enumerate() {
        let s = defaults::init_string(midi_to_hz(m as f64));
        let t = i as f64 * dur;
        events.push(Event::On(
            t,
            note(kind, s, bow(kind, &s, 0.12, BOW_KNOB), 0.12, 1),
        ));
        events.push(Event::Off(t + dur - 0.03, i));
    }
    events.sort_by(|a, b| a.time().total_cmp(&b.time()));
    // Voices are reused: at most two overlap (a lifting bow and the next).
    render(config(Template::Violin), &events, 6.0 * dur + 1.0).0
}

fn phrases() -> Vec<Phrase> {
    take_stats();
    type Render = fn(EngineKind) -> Vec<f32>;
    let defs: [(usize, &str, &str, Render); 9] = [
        (1, "Bowed A3, 2 s, default force and speed, beta = 0.12 (Rounded body)",
         "Attack: does the note start with a short pre-Helmholtz scratch and settle, or switch on? Steadiness and grain of the sustain.",
         phrase_1),
        (2, "Bowed A3, bow force swept over 3 s (log) from 1/4 of the playable minimum to 2x its maximum",
         "Low force: surface/whistly multiple-slip sound; middle: clean Helmholtz; high force: crunch and force-dependent pitch flattening (the pitch should sag at the end).",
         phrase_2),
        (3, "Bowed A3 at beta = 0.06, 0.12, 0.25 (1.5 s each, knob at centre)",
         "Bowing-position timbre: sul ponticello (bright, nasal) -> normal -> sul tasto (soft, flutey).",
         phrase_3),
        (4, "Hammer C3 at pp, mf, ff (Upright node, piano-like string)",
         "Hammer contact: pp should be dark and round, ff bright with a harder, shorter contact - not just louder.",
         phrase_4),
        (5, "Plectrum E2, protrusion 1 mm then 4 mm",
         "Thin/small vs fat/big pluck; the release transient.",
         phrase_5),
        (6, "Plucked A3: first alone, then with one sympathetic string at 3/2 (E4) 0.3 m away on its own node",
         "Sympathetic bloom: the second half should grow a ringing halo (the E4 string picks up A3's third partial) and a slightly longer tail.",
         phrase_6),
        (7, "Three-string unison hammer A3, default 0.7-cent spread, 9 s",
         "Piano double decay: a fast initial decay followed by a long, quieter aftersound.",
         phrase_7),
        (8, "Single-string hammer A3: polarisation coupling 0.1, then the second polarisation disconnected",
         "Two-stage decay of a single string in the first half (the stiffer horizontal polarisation carries the late tail); the second half decays on one slope.",
         phrase_8),
        (9, "Bowed chromatic run G4..C5 on the Violin node, across its B1- mode (462 Hz)",
         "Wolf note around A#4 (466 Hz): the bow should struggle, stutter or beat there while the neighbours speak cleanly.",
         phrase_9),
    ];
    defs.iter()
        .map(|(number, title, listen, f)| {
            let mut diagnostics = String::new();
            let takes = ENGINES
                .iter()
                .map(|k| {
                    let t = Instant::now();
                    let audio = f(*k);
                    let elapsed = t.elapsed();
                    let st = take_stats();
                    let finite = audio.iter().all(|v| v.is_finite());
                    let _ = writeln!(
                        diagnostics,
                        "p{number} {k:?}: {:.1} s rendered in {:.0} ms; raw peak {:.3e}, rms {:.3e}, finite {finite}; \
                         runaway trips {}; bow solves {}, non-converged {}, mean iterations {:.2}",
                        audio.len() as f64 / FS,
                        elapsed.as_secs_f64() * 1e3,
                        analysis::peak(&audio),
                        analysis::rms(&audio),
                        st.runaway_voices,
                        st.bow.solves,
                        st.bow.non_converged,
                        st.bow.iterations as f64 / st.bow.solves.max(1) as f64,
                    );
                    (*k, audio)
                })
                .collect();
            eprint!("{diagnostics}");
            Phrase {
                number: *number,
                title,
                listen,
                takes,
                diagnostics,
            }
        })
        .collect()
}

/// Deterministic-per-run shuffle of the three letters: seeded from the
/// clock so the mapping isn't guessable from the code, and recorded in
/// key.txt.
fn shuffled(seed: &mut u64) -> [usize; 3] {
    // SplitMix64: well mixed even from nearby clock seeds.
    let mut next = || {
        *seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut idx = [0usize, 1, 2];
    for i in (1..3).rev() {
        let j = ((next() >> 32) % (i as u64 + 1)) as usize;
        idx.swap(i, j);
    }
    idx
}

fn write_phrases(out: &Path) {
    let phrases = phrases();
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5EED)
        | 1;
    let letters = ['x', 'y', 'z'];
    let mut key = String::from("Blind key: which letter is which engine, per phrase.\n\n");
    for e in ENGINES {
        let _ = writeln!(key, "{}", e.describe());
    }
    key += "\n";
    let mut readme = String::from(README_HEAD);
    let mut diagnostics = String::from(
        "Per-take diagnostics (not blinded - read after listening). Raw levels are bridge velocity, m/s.\n\n",
    );
    for p in &phrases {
        diagnostics += &p.diagnostics;
        let order = shuffled(&mut seed);
        let _ = writeln!(
            readme,
            "p{} - {}\n    Listen for: {}\n",
            p.number, p.title, p.listen
        );
        let mut line = format!("p{}:", p.number);
        for (slot, &take) in order.iter().enumerate() {
            let (kind, audio) = &p.takes[take];
            let name = format!("p{}_{}.wav", p.number, letters[slot]);
            write_wav(&out.join(&name), &normalise(audio.clone()));
            let _ = write!(line, "  {} = {:?}", letters[slot], kind);
        }
        key += &line;
        key += "\n";
    }
    fs::write(out.join("key.txt"), key).expect("write key.txt");
    fs::write(out.join("diagnostics.txt"), diagnostics).expect("write diagnostics.txt");
    fs::write(out.join("README.txt"), readme).expect("write README.txt");
}

const README_HEAD: &str = "\
Luthier phase-0 spike: blind A/B/C listening set
================================================

Every file is 48 kHz mono 32-bit float, normalised to -6 dBFS peak (so
levels between files say nothing; judge timbre, attack and behaviour).
Each phrase exists three times as p<N>_x.wav, p<N>_y.wav, p<N>_z.wav:
the same notes played by three different string engines, assigned to
x/y/z at random per phrase. key.txt says which is which - listen first,
write down your preferences, then open it.

The three engines share everything except the string and its exciter:
the same bridge (a 2-4 mode two-way node per body template plus a
broadband loss, with a second string polarisation on a stiffer port),
the same sympathetic string where one is used, and the same pickup
(bridge velocity - there is no body or microphone yet, so everything
sounds raw and close, like a bridge pickup). Judge the strings, not the
room. The engines (which letter is which is in key.txt):
  - FDTD stiff string + physical exciters (elasto-plastic bow,
    Hunt-Crossley hammer, plectrum with emergent release);
  - waveguide string + the Eco exciters (PASP table bow, commuted
    half-sine hammer pulse, raised-cosine push-and-release pluck);
  - waveguide string + the same physical exciters as the FDTD engine.

Settings: Init string (600 N, 0.35 m at A4, stiffness 0.0005 at A4,
Damping 4 s, Brightness 0.6). Bowed phrases: bow speed 0.12 m/s, the
Schelleng-relative force knob at its centre (each bow model has its own
measured window). Hammer phrases: Upright body, the Init string with a
piano-like 12 s damping. Plucked phrases: Rounded body.

The plan's gate (section 14): the FDTD engine stays if it wins on at
least *attack* and *force behaviour* (phrases 1-2, also 4).

diagnostics.txt has per-take solver counters and raw levels by engine
letter A/B/C - it gives the key away only if you cross-reference it, so
read it after listening.

Phrases
-------
";

// ---------------------------------------------------------------------
// Cost

fn time_it<F: FnMut()>(mut f: F, reps: usize) -> f64 {
    f();
    let t = Instant::now();
    for _ in 0..reps {
        f();
    }
    t.elapsed().as_secs_f64() / reps as f64
}

fn cost(out: &Path) {
    let mut txt = String::new();
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|c| {
            c.lines()
                .find(|l| l.starts_with("model name"))
                .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string())
        })
        .unwrap_or_default();
    let _ = writeln!(
        txt,
        "Cost, single core, release build, default target (x86-64 baseline: SSE2, 2 x f64\n\
         per vector - no -C target-cpu flags, as a shipped binary would be). CPU: {cpu}\n"
    );

    // FDTD interior update throughput.
    let _ = writeln!(
        txt,
        "FDTD string (f64): compute_free + advance, rigid bridge, no exciter"
    );
    let mut best_rate = 0.0f64;
    for f0 in [55.0, 110.0, 220.0, 440.0] {
        let mut s = FdtdString::new(FS);
        s.configure(&defaults::init_string(f0))
            .expect("these notes stay on FDTD");
        let n = s.points();
        let samples = 48_000;
        let dt = time_it(
            || {
                for _ in 0..samples {
                    s.compute_free();
                    s.set_bridge(0.0);
                    s.advance();
                }
            },
            5,
        );
        let rate = (n * samples) as f64 / dt;
        best_rate = best_rate.max(rate);
        let _ = writeln!(
            txt,
            "  f0 {f0:>5} Hz  N = {n:>4}: {:.0} M point-updates/s ({:.2} % of a core per string at 48 kHz)",
            rate / 1e6,
            100.0 * dt * FS / samples as f64
        );
    }
    let budget = 5000.0 * FS;
    let _ = writeln!(
        txt,
        "  Plan's default budget: 5000 point-updates/host-sample at 48 kHz = {:.0} M/s\n\
         \x20 -> {:.1} % of this core at the best measured rate (plan: 'a few percent with SIMD, ~10 % scalar')\n",
        budget / 1e6,
        100.0 * budget / best_rate
    );

    // Per-voice exciter / network costs via whole-engine differences.
    let secs = 2.0;
    let samples = (secs * FS) as usize;
    let per_sample_ns = |events: Vec<Event>, cfg: EngineConfig| {
        let dt = time_it(
            || {
                let _ = render(cfg, &events, secs);
            },
            3,
        );
        dt / samples as f64 * 1e9
    };
    let a3 = defaults::init_string(220.0);
    let silent = |kind: EngineKind| {
        let mut n = note(kind, a3, Excite::Hammer { velocity: 1 }, 0.12, 1);
        n.exciter = ExciterSpec::None;
        n
    };
    let base_a = per_sample_ns(
        vec![Event::On(0.0, silent(EngineKind::A))],
        config(Template::Rounded),
    );
    let base_c = per_sample_ns(
        vec![Event::On(0.0, silent(EngineKind::C))],
        config(Template::Rounded),
    );
    let bowed_a = per_sample_ns(
        vec![Event::On(
            0.0,
            note(
                EngineKind::A,
                a3,
                bow(EngineKind::A, &a3, 0.12, BOW_KNOB),
                0.12,
                1,
            ),
        )],
        config(Template::Rounded),
    );
    let bowed_c = per_sample_ns(
        vec![Event::On(
            0.0,
            note(
                EngineKind::C,
                a3,
                bow(EngineKind::C, &a3, 0.12, BOW_KNOB),
                0.12,
                1,
            ),
        )],
        config(Template::Rounded),
    );
    let bowed_b = per_sample_ns(
        vec![Event::On(
            0.0,
            note(
                EngineKind::B,
                a3,
                bow(EngineKind::B, &a3, 0.12, BOW_KNOB),
                0.12,
                1,
            ),
        )],
        config(Template::Rounded),
    );
    let empty = per_sample_ns(vec![], config(Template::Rounded));
    let _ = writeln!(
        txt,
        "Whole engine, A3 (N = {}), per host sample at 48 kHz (1 core = 20833 ns/sample):\n\
         \x20 network only, no voices:                          {empty:>7.1} ns\n\
         \x20 A: FDTD string + 2nd polarisation, exciter off:   {base_a:>7.1} ns\n\
         \x20 A: + elasto-plastic bow:                          {bowed_a:>7.1} ns  (bow solve {:.1} ns = {:.2} % core)\n\
         \x20 C: waveguide + 2nd polarisation, exciter off:     {base_c:>7.1} ns\n\
         \x20 C: + elasto-plastic bow:                          {bowed_c:>7.1} ns  (bow solve {:.1} ns)\n\
         \x20 B: waveguide + table bow:                         {bowed_b:>7.1} ns  (table bow {:.1} ns)\n",
        FdtdString::new(FS).points().max({
            let mut s = FdtdString::new(FS);
            s.configure(&a3).expect("A3 stays on FDTD");
            s.points()
        }),
        bowed_a - base_a,
        100.0 * (bowed_a - base_a) / 20_833.0,
        bowed_c - base_c,
        bowed_b - base_c,
    );

    // Hammer / plectrum contact solve in isolation (in contact).
    let mut c = Collision::new(1e10, 2.75, 0.3);
    c.start(1e-4, 0.9e-4);
    let reps = 1_000_000;
    let dt = time_it(
        || {
            let mut acc = 0.0;
            for i in 0..reps {
                acc += c.step(1e-4 + 1e-9 * (i & 7) as f64, 1e-8, 1.0, 1.0 / FS, true);
            }
            std::hint::black_box(acc);
        },
        3,
    );
    let _ = writeln!(
        txt,
        "Hammer/pick collision solve (quadratised, one division; in contact): {:.1} ns/sample",
        dt / reps as f64 * 1e9
    );

    // Second polarisation: one waveguide string, per sample.
    let mut wg = WaveguideString::new(FS);
    wg.configure(&a3, 0.12);
    let dt = time_it(
        || {
            for _ in 0..48_000 {
                wg.begin();
                let v = wg.bridge_incoming();
                wg.finish(0.1 * v);
            }
        },
        5,
    );
    let _ = writeln!(
        txt,
        "Second polarisation (one f32 waveguide string incl. 6 allpass/loss filters): {:.1} ns/sample",
        dt / 48_000.0 * 1e9
    );

    // Main-node 2x2 solve with 2 modal nodes and 3 ports.
    let scale = StringScale {
        tension: 600.0,
        length_a4: 0.35,
    };
    let spec = Template::Rounded.node_spec();
    let mut v = ModalNode::from_spec(&spec, &scale, 1.0, 1.0, FS);
    let mut h = ModalNode::from_spec(&spec, &scale, 1.0, 3.0, FS);
    let dt = time_it(
        || {
            for i in 0..48_000 {
                let (av, bv) = v.predict();
                let (ah, bh) = h.predict();
                let mut p = PortSums::default();
                p.add_fdtd(1e-9 * (i & 3) as f64, 1e-7, [0.99, 0.08]);
                p.add_wave(
                    1e-4,
                    2.0,
                    [-0.08, 0.99],
                    [v.displacement().1, h.displacement().1],
                    1.0 / FS,
                );
                p.add_wave(
                    0.0,
                    200.0,
                    [1.0, 0.0],
                    [v.displacement().1, h.displacement().1],
                    1.0 / FS,
                );
                let (_, f) = p.solve([av, ah], [bv, bh]);
                v.commit(f[0]);
                h.commit(f[1]);
            }
        },
        5,
    );
    let _ = writeln!(
        txt,
        "Main-node solve (vertical 4 modes + horizontal 4 modes, 3 ports, 2x2 closed form): {:.1} ns/sample",
        dt / 48_000.0 * 1e9
    );
    // The instrument as the plugin runs it: the numbers behind cost.rs.
    let mut per_voice = Vec::new();
    let _ = writeln!(
        txt,
        "\nInstrument (phase 1: waveguide pluck + both polarisations, Rounded node, body, mic):"
    );
    for voices in [0usize, 4, 8, 16] {
        let mut inst = Instrument::new();
        inst.set_budget_ns_at_48k(1e9);
        inst.activate(FS, 256);
        for v in 0..voices {
            inst.note_on(40 + 2 * v as u8, 0.8, 0);
        }
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        for _ in 0..100 {
            inst.process(&mut l, &mut r); // past the plucks' contact
        }
        let blocks = (2.0 * FS / 256.0) as usize;
        let dt = time_it(
            || {
                for _ in 0..blocks {
                    inst.process(&mut l, &mut r);
                }
            },
            1,
        );
        let ns = dt * 1e9 / (blocks * 256) as f64;
        per_voice.push((voices, ns));
        let _ = writeln!(txt, "  {voices:>2} sustained voices: {ns:.1} ns per sample");
    }
    let idle = per_voice[0].1;
    let (n, full) = per_voice[per_voice.len() - 1];
    let _ = writeln!(
        txt,
        "  -> network {idle:.0} ns, {:.0} ns per voice; cost.rs has network {} ns, voice {} ns",
        (full - idle) / n as f64,
        cost::NETWORK_NS,
        cost::voice_ns(&cost::VoiceShape {
            strings: 1,
            fdtd_points: 0,
            loop_samples: 48_000.0 / 220.0,
            bowing: cost::Bowing::None,
            secondary: true,
            terminated: false,
        }),
    );
    let _ = writeln!(
        txt,
        "\nSegment wave speed {WOOD_WAVE_SPEED} m/s; all figures single-threaded, same machine, release."
    );
    fs::write(out.join("cost.txt"), &txt).expect("write cost.txt");
    print!("{txt}");
    let _ = units::cents(1.0);
}

// ---------------------------------------------------------------------
// Schelleng windows per template (plan 19.6, re-measured in phase 2 on
// the instrument's engine C).

fn windows(out: &Path) {
    let mut txt = String::new();
    let _ = writeln!(
        txt,
        "Force windows, engine C (waveguide + elasto-plastic bow), v_b = {BOW_SPEED} m/s,\n\
         48 log steps 0.2..200 N, classified as in `playability` (H = Helmholtz).\n"
    );
    let fine = log_space(0.2, 200.0, 48);
    for template in [Template::Upright, Template::Rounded, Template::Violin] {
        let (mut c_min, mut c_max) = (f64::MIN, f64::MAX);
        for f0 in [110.0, 220.0, 440.0] {
            let r_s = defaults::init_string(f0).wave_impedance();
            for beta in [0.06, 0.12, 0.25] {
                let row: Vec<Motion> = fine
                    .iter()
                    .map(|f| classify_on(template, EngineKind::C, f0, beta, *f, BOW_SPEED).0)
                    .collect();
                let line: String = row.iter().map(|m| m.symbol()).collect();
                let _ = write!(txt, "{template:?} {f0:>5} Hz beta {beta:.2}: {line}");
                match helmholtz_run(&row) {
                    Some((lo, hi, _)) => {
                        let lo_c = fine[lo] * beta * beta / (r_s * BOW_SPEED);
                        let hi_c = fine[hi] * beta / (r_s * BOW_SPEED);
                        c_min = c_min.max(lo_c);
                        c_max = c_max.min(hi_c);
                        let _ = writeln!(txt, "  c_min {lo_c:.3} c_max {hi_c:.2}");
                    }
                    None => txt += "  no window\n",
                }
            }
        }
        let _ = writeln!(
            txt,
            "{template:?}: tightest c_min = {c_min:.3}, c_max = {c_max:.2}\n"
        );
        // The compiled tables: the whole knob (9 steps) at each point.
        for f0 in [110.0, 220.0, 440.0] {
            let r_s = defaults::init_string(f0).wave_impedance();
            for beta in [0.06, 0.09, 0.12, 0.18, 0.25] {
                let line: String = (0..9)
                    .map(|i| {
                        let force = playability::schelleng_force(
                            BowModel::ElastoPlastic,
                            template,
                            i as f64 / 8.0,
                            beta,
                            r_s,
                            BOW_SPEED,
                        );
                        classify_on(template, EngineKind::C, f0, beta, force, BOW_SPEED)
                            .0
                            .symbol()
                    })
                    .collect();
                let _ = writeln!(txt, "  knob check {f0:>5} Hz beta {beta:.2}: {line}");
            }
        }
        txt += "\n";
    }
    fs::write(out.join("windows.txt"), &txt).expect("write windows.txt");
    print!("{txt}");
}

// ---------------------------------------------------------------------
// Phrase 8 re-check (plan 23.2): the hammer's onset "tick".

fn read_wav(path: &Path) -> Option<Vec<f32>> {
    let bytes = fs::read(path).ok()?;
    let data = bytes.get(44..)?;
    Some(
        data.as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect(),
    )
}

/// The tick: energy above 4 kHz in the first 5 ms of each strike (the
/// phrase's two takes start at 0 and 6 s), relative to all of the first
/// 200 ms, in dB, averaged over the strikes.
fn tick_db(x: &[f32]) -> f64 {
    let mut sum = 0.0;
    for take in [0usize, (6.0 * FS) as usize] {
        let seg = &x[take..take + (0.2 * FS) as usize];
        let onset = seg.iter().position(|v| v.abs() > 1e-4).unwrap_or(0);
        let n = 256; // 5.3 ms
        let hann = |i: usize| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
        let mut re: Vec<f32> = (0..n)
            .map(|i| (seg[onset + i] as f64 * hann(i)) as f32)
            .collect();
        let mut im = vec![0.0f32; n];
        fft::fft_in_place(&mut re, &mut im);
        let high: f64 = (1..n / 2)
            .filter(|&k| k as f64 * FS / n as f64 >= 4_000.0)
            .map(|k| (re[k] as f64).powi(2) + (im[k] as f64).powi(2))
            .sum();
        let total: f64 = seg.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() * n as f64 / 2.0;
        sum += 10.0 * (high / total.max(1e-30)).log10();
    }
    sum / 2.0
}

/// The largest sample-to-sample step in the first 300 ms of each strike
/// relative to the largest step in the +-5 ms around it (dB), and when
/// (ms after the strike's onset): a click stands out of its own
/// neighbourhood.
fn worst_step(x: &[f32]) -> Vec<(f64, f64)> {
    let mut found = Vec::new();
    for take in [0usize, (6.0 * FS) as usize] {
        let seg = &x[take..take + (0.3 * FS) as usize];
        let onset = seg.iter().position(|v| v.abs() > 1e-4).unwrap_or(0);
        let d: Vec<f64> = seg.windows(2).map(|w| (w[1] - w[0]).abs() as f64).collect();
        let win = (0.005 * FS) as usize;
        let mut worst = (f64::MIN, 0.0);
        for n in onset + 2..d.len() - 2 {
            let (lo, hi) = (n.saturating_sub(win), (n + win).min(d.len()));
            let around = d[lo..n - 1]
                .iter()
                .chain(&d[n + 2..hi])
                .fold(0.0f64, |m, v| m.max(*v));
            if around > 1e-9 {
                let db = 20.0 * (d[n] / around).log10();
                if db > worst.0 {
                    worst = (db, (n - onset) as f64 / FS * 1e3);
                }
            }
        }
        found.push(worst);
    }
    found
}

fn p8_check(out: &Path) {
    let key = [
        (EngineKind::A, "y"),
        (EngineKind::B, "x"),
        (EngineKind::C, "z"),
    ];
    for (kind, old) in key {
        let new = normalise(phrase_8(kind));
        write_wav(&out.join(format!("p8_check_{kind:?}.wav")), &new);
        let before = read_wav(&out.join(format!("p8_{old}.wav")))
            .map_or("no old file".to_string(), |x| {
                format!("{:.1} dB", tick_db(&x))
            });
        println!(
            "p8 engine {kind:?}: tick (>4 kHz in the first 5 ms, re the first 200 ms) \
             before {before}, now {:.1} dB; worst step now {:?}, before {:?}",
            tick_db(&new),
            worst_step(&new),
            read_wav(&out.join(format!("p8_{old}.wav"))).map(|x| worst_step(&x)),
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = PathBuf::from(
        args.get(1)
            .expect("usage: spike <out-dir> [all|phrases|playability|cost|p8check]"),
    );
    let what = args.get(2).map(|s| s.as_str()).unwrap_or("all");
    fs::create_dir_all(&out).expect("create output dir");
    if what == "all" || what == "playability" {
        playability(&out);
    }
    if what == "all" || what == "phrases" {
        write_phrases(&out);
    }
    if what == "all" || what == "cost" {
        cost(&out);
    }
    if what == "windows" {
        windows(&out);
    }
    if what == "p8check" {
        p8_check(&out);
    }
}
