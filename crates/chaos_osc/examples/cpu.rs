//! CPU per voice and pitch survey: `cargo run --release --example cpu`.
//! Prints, per generator, ns per stereo sample at 110/440/1760 Hz (substeps
//! included) and freedom 0/0.5/1, and the measured pitch at freedom 0.
//! This laptop's clock swings with its power profile, so every cell is the
//! fastest of several interleaved rounds, next to an analog basic saw
//! (Chaos 0.8, one stereo copy) measured the same way as a yardstick.

use chaos_osc::analog::{AnalogOsc, AnalogSettings};
use chaos_osc::analysis::{cents, measure_period};
use chaos_osc::basic::{waveform_sample, BasicWave, ShapeOsc};
use chaos_osc::{AnyChaos, ChaosOsc, Kind};
use std::hint::black_box;
use std::time::Instant;

const FS: f64 = 48_000.0;
const NOTES: [f64; 3] = [110.0, 440.0, 1760.0];
const FREEDOMS: [f64; 3] = [0.0, 0.5, 1.0];
const ROUNDS: usize = 7;
const SAMPLES: usize = 96_000;

fn time(mut f: impl FnMut() -> f32) -> f64 {
    let start = Instant::now();
    let mut acc = 0.0f32;
    for _ in 0..SAMPLES {
        acc += f();
    }
    black_box(acc);
    start.elapsed().as_nanos() as f64 / SAMPLES as f64
}

fn main() {
    let cal = chaos_osc::prepare();
    let cells = NOTES.len() * FREEDOMS.len();
    let mut best = vec![vec![f64::MAX; cells]; Kind::ALL.len()];
    let mut saw_best = f64::MAX;
    // Noise: as it was (the bare hash), and through its slope at 0 and 0.5.
    let mut noise_best = [f64::MAX; 3];
    for _ in 0..ROUNDS {
        let mut phase = 0.0f64;
        noise_best[0] = noise_best[0].min(time(|| {
            phase += 440.0 / FS;
            waveform_sample(BasicWave::Noise, phase, 440.0 / FS)
        }));
        for (best, m) in noise_best[1..].iter_mut().zip([0.0, 0.5]) {
            let mut osc = ShapeOsc::new(BasicWave::Noise, m, FS);
            *best = best.min(time(|| osc.next(440.0 / FS)));
        }
        let mut phase = 0.0f64;
        let set = AnalogSettings::new(0.8, FS);
        let mut saw = AnalogOsc::start(1);
        saw_best = saw_best.min(time(|| {
            let (l, r) = saw.sample(BasicWave::Saw, phase, 440.0 / FS, &set, 0.0);
            phase += 440.0 / FS * saw.rate();
            l + r
        }));
        for (g, kind) in Kind::ALL.iter().enumerate() {
            for (n, f0) in NOTES.iter().enumerate() {
                for (i, m) in FREEDOMS.iter().enumerate() {
                    let mut osc = AnyChaos::new(*kind, FS, *m, 3, cal);
                    osc.set_note(*f0);
                    let ns = time(|| {
                        let (l, r) = osc.next();
                        l + r
                    });
                    let cell = &mut best[g][n * FREEDOMS.len() + i];
                    *cell = cell.min(ns);
                }
            }
        }
    }
    println!("ns per stereo sample, one voice, fastest of {ROUNDS} rounds");
    println!("yardstick: an analog basic saw at 440 Hz, Chaos 0.8,, {saw_best:.1} ns");
    println!(
        "noise: bare hash {:.1} ns, with its slope at freedom 0 {:.1} ns, 0.5 {:.1} ns",
        noise_best[0], noise_best[1], noise_best[2]
    );
    let mut header = format!("{:<14}", "");
    for f0 in NOTES {
        for m in FREEDOMS {
            header += &format!(" {:>9}", format!("{f0}/{m:.1}"));
        }
    }
    println!("{header}   pitch at freedom 0");
    for (g, kind) in Kind::ALL.iter().enumerate() {
        let mut line = format!("{:<14}", kind.name());
        for ns in &best[g] {
            line += &format!(" {ns:>9.1}");
        }
        for f0 in [110.0, 440.0] {
            let mut osc = AnyChaos::new(*kind, FS, 0.0, 9, cal);
            osc.set_note(f0);
            let mono: Vec<f32> = (0..(4.0 * FS) as usize)
                .map(|_| {
                    let (l, r) = osc.next();
                    0.5 * (l + r)
                })
                .collect();
            let (period, r) = measure_period(&mono[24_000..], FS / f0, 8);
            line += &format!("  {f0}: {:+.2}c r{r:.2}", cents(FS / period, f0));
        }
        println!("{line}");
    }
}
