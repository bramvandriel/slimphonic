//! CPU per voice and pitch survey: `cargo run --release --example cpu`.
//! Prints, per generator, ns per stereo sample at 110/440/1760 Hz and
//! freedom 0/0.5/1, and the measured pitch at freedom 0.

use chaos_osc::analysis::{cents, measure_period};
use chaos_osc::{AnyChaos, ChaosOsc, Kind};
use std::hint::black_box;
use std::time::Instant;

const FS: f64 = 48_000.0;

fn main() {
    chaos_osc::prepare();
    println!("ns per stereo sample (one voice), and pitch at freedom 0");
    for kind in Kind::ALL {
        let mut line = format!("{:<16}", kind.name());
        for f0 in [110.0, 440.0, 1760.0] {
            for m in [0.0, 0.5, 1.0] {
                let mut osc = AnyChaos::new(kind, FS, 3);
                osc.set_note(f0);
                osc.set_freedom(m);
                let n = 480_000;
                let start = Instant::now();
                let mut acc = 0.0f32;
                for _ in 0..n {
                    let (l, r) = osc.next();
                    acc += l + r;
                }
                black_box(acc);
                let ns = start.elapsed().as_nanos() as f64 / n as f64;
                line += &format!(" {f0:>4}/{m:.1}:{ns:>6.1}");
            }
        }
        for f0 in [110.0, 440.0] {
            let mut osc = AnyChaos::new(kind, FS, 9);
            osc.set_note(f0);
            let mono: Vec<f32> = (0..(4.0 * FS) as usize)
                .map(|_| {
                    let (l, r) = osc.next();
                    0.5 * (l + r)
                })
                .collect();
            let (period, r) = measure_period(&mono[24_000..], FS / f0, 8);
            line += &format!("  {f0}Hz {:+.2}c r{r:.2}", cents(FS / period, f0));
        }
        println!("{line}");
    }
}
