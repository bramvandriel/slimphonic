//! One-way modal banks (plan 7, 12): coupled-form resonators driven by a
//! force, read out as a weighted velocity sum. Designed in f64, run in
//! f32 four lanes at a time (plan 26 item 9): the bank is one-way and
//! heard, not part of the passive network, and f32 keeps a 20 Hz mode
//! at 192 kHz within a fraction of a cent and its decay within 1 %. Phase 1 uses it for
//! the fixed body — the Rounded template's modes, driven by the main
//! node's force; the background strings reuse it in phase 3.
//!
//! Each mode is a phasor rotated and scaled once per sample (not
//! `crates/biquad`, whose f32 DF2T loses precision at 20 Hz / 192 kHz and
//! zippers under modulation): changing a mode's frequency or decay
//! between samples never changes its stored energy abruptly. One way:
//! the body listens to the bridge but does not load it back.

use std::f64::consts::PI;

/// State magnitudes below this are flushed to zero at block end (plan 3:
/// portable denormal protection).
pub const DENORMAL_FLOOR: f64 = 1e-30;
/// Most modes a bank holds (plan 7: 32 on the High tier).
pub const MAX_MODES: usize = 32;
/// Modes are muted above this fraction of the rate, not wrapped.
const MAX_MODE_FRACTION: f64 = 0.45;

/// One mode as authored: frequency, Q, and how strongly the drive point
/// excites it and the listening point hears it (mode shape values, with
/// the modal mass folded in).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeSpec {
    pub freq_hz: f64,
    pub q: f64,
    /// phi(drive point) / modal mass (1/kg).
    pub drive: f64,
    /// Radiation weight of the mode's velocity at the listener.
    pub listen: f64,
}

/// Coupled-form resonators in structure-of-arrays form, so the per-sample
/// loop vectorises.
pub struct ModalBank {
    count: usize,
    re: [f32; MAX_MODES],
    im: [f32; MAX_MODES],
    cos: [f32; MAX_MODES],
    sin: [f32; MAX_MODES],
    radius: [f32; MAX_MODES],
    drive: [f32; MAX_MODES],
    listen: [f32; MAX_MODES],
    k: f64,
}

impl ModalBank {
    pub fn new(modes: &[ModeSpec], sample_rate: f64) -> Self {
        let mut bank = Self {
            count: 0,
            re: [0.0; MAX_MODES],
            im: [0.0; MAX_MODES],
            cos: [1.0; MAX_MODES],
            sin: [0.0; MAX_MODES],
            radius: [0.0; MAX_MODES],
            drive: [0.0; MAX_MODES],
            listen: [0.0; MAX_MODES],
            k: 1.0 / sample_rate,
        };
        for m in modes.iter().take(MAX_MODES) {
            if m.freq_hz <= 0.0 || m.freq_hz >= MAX_MODE_FRACTION * sample_rate {
                continue;
            }
            let i = bank.count;
            let w = 2.0 * PI * m.freq_hz / sample_rate;
            bank.cos[i] = w.cos() as f32;
            bank.sin[i] = w.sin() as f32;
            // Amplitude decay rate w0 / (2 Q) per second.
            bank.radius[i] = (-PI * m.freq_hz / m.q.max(0.5) / sample_rate).exp() as f32;
            bank.drive[i] = m.drive as f32;
            bank.listen[i] = m.listen as f32;
            bank.count += 1;
        }
        bank
    }

    /// Modes actually running (those below 0.45 f_s).
    pub fn modes(&self) -> usize {
        self.count
    }

    /// One sample: `force` (N) in, weighted modal velocity (m/s) out. A
    /// force impulse F k adds F k drive to each mode's velocity phasor.
    /// Whole lanes of four (the unused modes have zero radius, drive and
    /// weight), four partial sums.
    #[inline]
    pub fn tick(&mut self, force: f64) -> f64 {
        let impulse = (force * self.k) as f32;
        let lanes = self.count.div_ceil(4);
        let mut acc = [0.0f32; 4];
        for g in 0..lanes {
            for (l, a) in acc.iter_mut().enumerate() {
                let i = 4 * g + l;
                let re = self.re[i] + impulse * self.drive[i];
                let im = self.im[i];
                *a += self.listen[i] * re;
                self.re[i] = self.radius[i] * (self.cos[i] * re - self.sin[i] * im);
                self.im[i] = self.radius[i] * (self.sin[i] * re + self.cos[i] * im);
            }
        }
        ((acc[0] + acc[1]) + (acc[2] + acc[3])) as f64
    }

    pub fn reset(&mut self) {
        self.re = [0.0; MAX_MODES];
        self.im = [0.0; MAX_MODES];
    }

    pub fn flush_denormals(&mut self) {
        for x in self.re.iter_mut().chain(self.im.iter_mut()) {
            if (x.abs() as f64) < DENORMAL_FLOOR {
                *x = 0.0;
            }
        }
    }
}

/// The Rounded body's air and top (1,1) mode Q (see [`rounded_body`]).
const AIR_Q: f64 = 12.0;
const TOP_Q: f64 = 15.0;

/// Spruce density (kg/m^3) for the quarter-plate modal mass.
const SPRUCE_DENSITY: f64 = 450.0;

/// The fixed phase-1 body: the Rounded template at its defaults (Size
/// 1.0 m, Thickness 3 mm, Spruce, one hole facing the mic). The research
/// file's guitar signature modes are authored as they are — air 110 Hz,
/// the top (1,1) at 190 Hz, the cross dipole (2,1) at 300 Hz, the long
/// dipole (1,2) at 400 Hz (a braced top is not a plain rectangular plate,
/// whose law would put those two at 400 and 550 Hz) — and the dense set
/// above them follows the plate law f_pq ~ p^2 / a^2 + q^2 / b^2, scaled
/// so that set starts above the dipoles. Mode shapes sin(p pi x)
/// sin(q pi y) set the drive at the bridge (x 0.45, y 0.3: just off the
/// centre line, so the dipoles are excited, weakly) and the radiation
/// weight: odd-odd modes breathe (a net volume change) and radiate far
/// better than the others. Modal mass is the usual quarter plate mass
/// rho A t / 4, A = 0.45 Size^2. No user parameters yet (plan 7's knobs
/// arrive in phase 4).
///
/// The air and (1,1) modes ring at Q 12 and 15, not the 20-25 of the
/// dense set: every onset's net impulse rings them, the same two pitches
/// under every note, and at the higher Q that wooden "tok" rang ~50 ms
/// and out-shouted an A4's own fundamental by 4-12 dB in its first
/// 150 ms, so every exciter sounded like a hammer on a box (Bram #3,
/// `tests/exciter_character.rs`).
pub fn rounded_body() -> [ModeSpec; MAX_MODES] {
    const SIZE_M: f64 = 1.0;
    const THICKNESS_M: f64 = 0.003;
    const TOP_A: f64 = 0.5;
    const TOP_B: f64 = 0.38;
    const BRIDGE: (f64, f64) = (0.45, 0.3);
    const SIGNATURE: [(f64, u32, u32); 3] = [(190.0, 1, 1), (300.0, 2, 1), (400.0, 1, 2)];
    let mass = SPRUCE_DENSITY * 0.45 * SIZE_M * SIZE_M * THICKNESS_M / 4.0;
    // Plate law for everything past the signature modes, scaled so its
    // (2,2) mode lands at 600 Hz.
    let law = |p: u32, q: u32| {
        let (pf, qf) = (p as f64, q as f64);
        pf * pf / (TOP_A * TOP_A) + qf * qf / (TOP_B * TOP_B)
    };
    let c = 600.0 / law(2, 2);
    let mut plate: Vec<(f64, u32, u32)> = (1..=8)
        .flat_map(|p| (1..=8).map(move |q| (p, q)))
        .filter(|&(p, q)| p + q > 3)
        .map(|(p, q)| (c * law(p, q), p, q))
        .filter(|&(f, _, _)| f > 450.0)
        .collect();
    plate.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut modes = [ModeSpec {
        freq_hz: 0.0,
        q: 1.0,
        drive: 0.0,
        listen: 0.0,
    }; MAX_MODES];
    // Air (Helmholtz) mode: driven through the top, heard through the
    // hole the mic faces.
    modes[0] = ModeSpec {
        freq_hz: 110.0,
        q: AIR_Q,
        drive: 0.6 / mass,
        listen: 1.0,
    };
    let shape = |x: f64, n: u32| (PI * n as f64 * x).sin();
    let all = SIGNATURE.iter().chain(plate.iter()).take(MAX_MODES - 1);
    for (i, &(f, p, q)) in all.enumerate() {
        let drive = shape(BRIDGE.0, p) * shape(BRIDGE.1, q) / mass;
        let breathes = p % 2 == 1 && q % 2 == 1;
        let listen = if breathes { 1.0 } else { 0.3 } / (p * q) as f64;
        // Q falls from ~25 at the bottom to ~15 in the dense set.
        let q_factor = if i == 0 {
            TOP_Q
        } else {
            25.0 - 10.0 * (i as f64 / (MAX_MODES - 2) as f64)
        };
        modes[i + 1] = ModeSpec {
            freq_hz: f,
            q: q_factor,
            drive,
            listen,
        };
    }
    modes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_rings_at_its_frequency_and_decays_by_its_q() {
        let fs = 192_000.0;
        let spec = ModeSpec {
            freq_hz: 20.0,
            q: 20.0,
            drive: 1.0,
            listen: 1.0,
        };
        let mut bank = ModalBank::new(&[spec], fs);
        let mut out = vec![0.0f32; fs as usize];
        out[0] = bank.tick(fs) as f32; // a unit impulse of force x time
        for o in out.iter_mut().skip(1) {
            *o = bank.tick(0.0) as f32;
        }
        let f = crate::analysis::peak_frequency(&out, fs, 20.0, 0.05);
        assert!((f - 20.0).abs() < 0.05, "{f}");
        // Amplitude after 1 s: exp(-pi f / Q) = exp(-pi).
        let late = out[out.len() - 20_000..]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs())) as f64;
        let expect = (-PI * 20.0 / 20.0 * (1.0 - 20_000.0 / fs)).exp();
        assert!((late / expect - 1.0).abs() < 0.05, "{late} vs {expect}");
    }

    #[test]
    fn the_body_has_its_signature_modes_and_mutes_what_it_cannot_play() {
        let modes = rounded_body();
        assert_eq!(modes[0].freq_hz, 110.0);
        assert!((modes[1].freq_hz - 190.0).abs() < 1e-9);
        assert!(modes.iter().all(|m| m.freq_hz > 0.0));
        let bank = ModalBank::new(&modes, 6_000.0);
        assert!(bank.modes() < MAX_MODES, "modes above 0.45 fs are muted");
        assert_eq!(ModalBank::new(&modes, 48_000.0).modes(), MAX_MODES);
    }
}
