//! One-way modal banks (plan 7, 12): coupled-form resonators driven by a
//! force, read out as a weighted velocity sum. Designed in f64, run in
//! f32 four lanes at a time (plan 26 item 9): the bank is one-way and
//! heard, not part of the passive network, and f32 keeps a 20 Hz mode
//! at 192 kHz within a fraction of a cent and its decay within 1 %. The
//! body (`body.rs`) is one: its template's modes, driven by the main
//! node's force.
//!
//! Each mode is a phasor rotated and scaled once per sample (not
//! `crates/biquad`, whose f32 DF2T loses precision at 20 Hz / 192 kHz and
//! zippers under modulation): changing a mode's frequency or decay
//! between samples never changes its stored energy abruptly. One way:
//! the body listens to the bridge but does not load it back.
//!
//! Units: a mode's state is its modal velocity (m/s) in the real part and
//! omega times its modal displacement in the imaginary part, so with the
//! drive in 1/kg (mode shape over modal mass) a force in newtons gives
//! velocities in m/s and displacements in metres (plan 7: rattle gaps in
//! mm mean something).

use std::f64::consts::PI;

/// State magnitudes below this are flushed to zero at block end (plan 3:
/// portable denormal protection).
pub const DENORMAL_FLOOR: f64 = 1e-30;
/// Most modes a bank holds (plan 7: 32 on the High tier).
pub const MAX_MODES: usize = 32;
/// Modes are muted above this fraction of the rate, not wrapped.
pub const MAX_MODE_FRACTION: f64 = 0.45;
/// Lowest a mode may ring (plan 7): below it the running frequency is
/// clamped and the mode fades out.
pub const MIN_MODE_HZ: f64 = 20.0;
/// A mode whose nominal frequency passes a clamp fades to silence over
/// this much further travel (down to 0.8 x 20 Hz below; 0.45 -> 0.5 f_s
/// above), so a Size sweep across a limit mutes it smoothly instead of in
/// a step.
const MUTE_SPAN_LOW: f64 = 0.8;
const MUTE_FRACTION_END: f64 = 0.5;

/// How many listeners (mics) a bank feeds at once (plan 9: two).
pub const LISTENERS: usize = 2;

/// One mode as the bank runs it: frequency, Q, and how strongly the drive
/// point excites it and the listening point hears it (mode shape values,
/// with the modal mass folded into the drive).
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
/// loop vectorises. Every mode keeps its slot: [`ModalBank::set_mode`]
/// retunes one in place and keeps its state, which is what lets the body
/// follow Size, Thickness, Material and Holes under a ringing note (a
/// phasor's magnitude is untouched by a new rotation or decay).
#[derive(Clone)]
pub struct ModalBank {
    count: usize,
    re: [f32; MAX_MODES],
    im: [f32; MAX_MODES],
    cos: [f32; MAX_MODES],
    sin: [f32; MAX_MODES],
    radius: [f32; MAX_MODES],
    drive: [f32; MAX_MODES],
    listen: [f32; MAX_MODES],
    /// Each listener's weight per mode (plan 9: how near a mic is to the
    /// mode's antinode, signed by the shape there; 1 until set), and the
    /// product `listen * weight` the listeners' sums run on.
    weights: [[f32; MAX_MODES]; LISTENERS],
    heard: [[f32; MAX_MODES]; LISTENERS],
    /// 1 / omega (s) at the running frequency: `im / omega` is the modal
    /// displacement.
    inv_omega: [f32; MAX_MODES],
    /// The running frequency (Hz) and the clamp's mute gain (tests).
    running_hz: [f64; MAX_MODES],
    gain: [f64; MAX_MODES],
    k: f64,
    sample_rate: f64,
}

impl ModalBank {
    /// A bank at rest holding `modes` (at most [`MAX_MODES`]).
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
            weights: [[1.0; MAX_MODES]; LISTENERS],
            heard: [[0.0; MAX_MODES]; LISTENERS],
            inv_omega: [0.0; MAX_MODES],
            running_hz: [0.0; MAX_MODES],
            gain: [0.0; MAX_MODES],
            k: 1.0 / sample_rate,
            sample_rate,
        };
        bank.set_count(modes.len());
        for (i, m) in modes.iter().take(MAX_MODES).enumerate() {
            bank.set_mode(i, m);
        }
        bank
    }

    /// How many slots run. Slots past the count are silent and hold no
    /// state.
    pub fn set_count(&mut self, count: usize) {
        let count = count.min(MAX_MODES);
        for i in count..MAX_MODES {
            self.re[i] = 0.0;
            self.im[i] = 0.0;
            self.radius[i] = 0.0;
            self.drive[i] = 0.0;
            self.listen[i] = 0.0;
            self.gain[i] = 0.0;
            for h in self.heard.iter_mut() {
                h[i] = 0.0;
            }
        }
        self.count = count;
    }

    /// Retunes slot `i` to `m`, keeping its state (plan 7: modes clamped
    /// to [20 Hz, 0.45 f_s], muted, never wrapped). A mode outside that
    /// range rings at the clamp while its drive and listening weights fade
    /// over the mute span.
    pub fn set_mode(&mut self, i: usize, m: &ModeSpec) {
        if i >= self.count {
            return;
        }
        let fs = self.sample_rate;
        let top = MAX_MODE_FRACTION * fs;
        let f = m.freq_hz;
        let gain = if !(f.is_finite() && f > 0.0) {
            0.0
        } else if f > top {
            (1.0 - (f - top) / ((MUTE_FRACTION_END - MAX_MODE_FRACTION) * fs)).max(0.0)
        } else if f < MIN_MODE_HZ {
            ((f / MIN_MODE_HZ - MUTE_SPAN_LOW) / (1.0 - MUTE_SPAN_LOW)).max(0.0)
        } else {
            1.0
        };
        let running = if f.is_finite() {
            f.clamp(MIN_MODE_HZ, top)
        } else {
            MIN_MODE_HZ
        };
        let w = 2.0 * PI * running / fs;
        self.cos[i] = w.cos() as f32;
        self.sin[i] = w.sin() as f32;
        // Amplitude decay rate w0 / (2 Q) per second.
        self.radius[i] = (-PI * running / m.q.max(0.5) / fs).exp() as f32;
        self.drive[i] = (gain * m.drive) as f32;
        self.listen[i] = (gain * m.listen) as f32;
        for (h, w) in self.heard.iter_mut().zip(&self.weights) {
            h[i] = self.listen[i] * w[i];
        }
        self.inv_omega[i] = (1.0 / (2.0 * PI * running)) as f32;
        self.running_hz[i] = running;
        self.gain[i] = gain;
    }

    /// Slots running (muted ones included).
    pub fn modes(&self) -> usize {
        self.count
    }

    /// Slots running and not muted by the clamp.
    pub fn sounding_modes(&self) -> usize {
        self.gain[..self.count].iter().filter(|g| **g > 0.0).count()
    }

    /// Slot `i`'s running frequency (Hz) and mute gain (0..1).
    pub fn running(&self, i: usize) -> (f64, f64) {
        (self.running_hz[i], self.gain[i])
    }

    /// One sample: `force` (N) at the drive point in, weighted modal
    /// velocity (m/s) out. A force impulse F k adds F k drive to each
    /// mode's velocity phasor. Whole lanes of four (the unused modes have
    /// zero radius, drive and weight), four partial sums.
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

    /// Sets each listener's per-mode weights (the modes keep their state).
    pub fn set_weights(&mut self, weights: &[[f32; MAX_MODES]; LISTENERS]) {
        self.weights = *weights;
        for (h, w) in self.heard.iter_mut().zip(&self.weights) {
            for i in 0..self.count {
                h[i] = self.listen[i] * w[i];
            }
        }
    }

    /// [`ModalBank::tick`] heard by both listeners: each sums the modal
    /// velocities with its own weights. Same state update, so the bank
    /// rings exactly as with `tick`.
    #[inline]
    pub fn tick2(&mut self, force: f64) -> [f64; LISTENERS] {
        let impulse = (force * self.k) as f32;
        let lanes = self.count.div_ceil(4);
        let mut a = [0.0f32; 4];
        let mut b = [0.0f32; 4];
        for g in 0..lanes {
            for l in 0..4 {
                let i = 4 * g + l;
                let re = self.re[i] + impulse * self.drive[i];
                let im = self.im[i];
                a[l] += self.heard[0][i] * re;
                b[l] += self.heard[1][i] * re;
                self.re[i] = self.radius[i] * (self.cos[i] * re - self.sin[i] * im);
                self.im[i] = self.radius[i] * (self.sin[i] * re + self.cos[i] * im);
            }
        }
        [
            ((a[0] + a[1]) + (a[2] + a[3])) as f64,
            ((b[0] + b[1]) + (b[2] + b[3])) as f64,
        ]
    }

    /// [`ModalBank::add_impulse_after_tick`] heard by both listeners.
    #[inline]
    pub fn add_impulse_after_tick2(
        &mut self,
        dv: &[f32; MAX_MODES],
        scale: f32,
    ) -> [f64; LISTENERS] {
        let (mut a, mut b) = (0.0f32, 0.0f32);
        for (i, dv) in dv.iter().enumerate().take(self.count) {
            let d = scale * dv;
            self.re[i] += self.radius[i] * self.cos[i] * d;
            self.im[i] += self.radius[i] * self.sin[i] * d;
            a += self.heard[0][i] * d;
            b += self.heard[1][i] * d;
        }
        [a as f64, b as f64]
    }

    /// Adds `dv` (m/s) to each mode's velocity: a force F acting for one
    /// sample at a point of mode shape phi_i, on modes of mass m_i, is
    /// `dv_i = F k phi_i / m_i` (plan 7: rattles react into the body
    /// through their own point's mode shapes).
    #[inline]
    pub fn add_velocity(&mut self, dv: &[f32; MAX_MODES]) {
        for (re, dv) in self.re.iter_mut().zip(dv).take(self.count) {
            *re += dv;
        }
    }

    /// After [`ModalBank::tick`] (the state already at n+1): adds velocity
    /// impulses `scale * dv` (m/s) that act at sample n, as if they had
    /// been added before that tick's rotation (the rotation is linear, so
    /// rotating them alone and adding is exact). Returns what they add to
    /// that tick's output, `sum listen_i dv_i`, so the sample's radiated
    /// value includes them too. This is how a contact force, solved
    /// against the bank's free next state, lands in the same sample.
    #[inline]
    pub fn add_impulse_after_tick(&mut self, dv: &[f32; MAX_MODES], scale: f32) -> f64 {
        let mut out = 0.0f32;
        for (i, dv) in dv.iter().enumerate().take(self.count) {
            let d = scale * dv;
            self.re[i] += self.radius[i] * self.cos[i] * d;
            self.im[i] += self.radius[i] * self.sin[i] * d;
            out += self.listen[i] * d;
        }
        out as f64
    }

    /// How far the displacement at a point of shape `shape` moves at the
    /// next state per unit of the impulses `dv` added by
    /// [`ModalBank::add_impulse_after_tick`] (m per unit scale): the
    /// compliance a contact at that point solves against.
    pub fn point_response(&self, shape: &[f32; MAX_MODES], dv: &[f32; MAX_MODES]) -> f64 {
        (0..self.count)
            .map(|i| {
                shape[i] as f64 * (self.radius[i] * self.sin[i] * dv[i] * self.inv_omega[i]) as f64
            })
            .sum()
    }

    /// Displacement (m) at a point whose mode-shape values are `shape`:
    /// the sum of phi_i q_i, with the modal displacement q_i = im_i /
    /// omega_i (the phasor's quadrature is its velocity's integral for a
    /// lightly damped mode).
    #[inline]
    pub fn displacement(&self, shape: &[f32; MAX_MODES]) -> f64 {
        let mut acc = [0.0f32; 4];
        for g in 0..self.count.div_ceil(4) {
            for (l, a) in acc.iter_mut().enumerate() {
                let i = 4 * g + l;
                *a += shape[i] * self.im[i] * self.inv_omega[i];
            }
        }
        ((acc[0] + acc[1]) + (acc[2] + acc[3])) as f64
    }

    /// Static compliance (m/N) from the drive point to a point of shape
    /// `shape`: the displacement a steady unit force settles to, the sum
    /// of phi_i drive_i / omega_i^2 (each mode a spring of stiffness
    /// m_i omega_i^2). Below the lowest mode this is the whole response.
    pub fn static_compliance(&self, shape: &[f32; MAX_MODES]) -> f64 {
        (0..self.count)
            .map(|i| shape[i] as f64 * self.drive[i] as f64 * (self.inv_omega[i] as f64).powi(2))
            .sum()
    }

    /// Stored energy per unit modal mass (J/kg): each mode's kinetic plus
    /// potential, 1/2 (v^2 + (omega q)^2) = 1/2 |z|^2.
    pub fn energy_per_mass(&self) -> f64 {
        (0..self.count)
            .map(|i| 0.5 * ((self.re[i] as f64).powi(2) + (self.im[i] as f64).powi(2)))
            .sum()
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

    /// The displacement readout is the velocity's integral: a unit
    /// velocity kick on a 100 Hz mode swings to 1 / omega metres.
    #[test]
    fn displacement_is_the_integral_of_velocity() {
        let fs = 48_000.0;
        let spec = ModeSpec {
            freq_hz: 100.0,
            q: 1e6,
            drive: 1.0,
            listen: 1.0,
        };
        let mut bank = ModalBank::new(&[spec], fs);
        let mut shape = [0.0f32; MAX_MODES];
        shape[0] = 1.0;
        bank.tick(fs); // velocity 1 m/s
        let mut peak = 0.0f64;
        let mut integral = 0.0f64;
        let mut worst = 0.0f64;
        for _ in 0..480 {
            let v = bank.tick(0.0);
            integral += v / fs;
            let x = bank.displacement(&shape);
            worst = worst.max((x - integral).abs());
            peak = peak.max(x.abs());
        }
        let expect = 1.0 / (2.0 * PI * 100.0);
        assert!((peak / expect - 1.0).abs() < 0.01, "{peak} vs {expect}");
        assert!(worst < 0.02 * expect, "{worst}");
    }

    /// Each listener hears the bank through its own weights, and the bank
    /// rings exactly as with one listener.
    #[test]
    fn two_listeners_weight_the_same_modes() {
        let fs = 48_000.0;
        let modes = [
            ModeSpec {
                freq_hz: 200.0,
                q: 20.0,
                drive: 1.0,
                listen: 1.0,
            },
            ModeSpec {
                freq_hz: 450.0,
                q: 20.0,
                drive: 1.0,
                listen: 0.5,
            },
        ];
        let mut one = ModalBank::new(&modes, fs);
        let mut two = one.clone();
        let mut w = [[1.0f32; MAX_MODES]; LISTENERS];
        w[1][1] = -2.0;
        two.set_weights(&w);
        let mut only_second = ModalBank::new(&modes[1..], fs);
        for n in 0..2_000 {
            let f = if n == 0 { fs } else { 0.0 };
            let y = one.tick(f);
            let [a, b] = two.tick2(f);
            let second = only_second.tick(f);
            assert!((a - y).abs() < 1e-6, "{n}");
            assert!((b - (y - 3.0 * second)).abs() < 1e-5, "{n}");
        }
    }

    /// Retuning keeps the state: the output continues without a step.
    #[test]
    fn retuning_keeps_the_state_and_the_clamp_mutes() {
        let fs = 48_000.0;
        let mut spec = ModeSpec {
            freq_hz: 300.0,
            q: 50.0,
            drive: 1.0,
            listen: 1.0,
        };
        let mut bank = ModalBank::new(&[spec], fs);
        bank.tick(fs);
        let mut last = 0.0;
        for _ in 0..100 {
            last = bank.tick(0.0);
        }
        spec.freq_hz = 310.0;
        bank.set_mode(0, &spec);
        let next = bank.tick(0.0);
        let step = 2.0 * PI * 310.0 / fs; // one sample of phase at 1 m/s
        assert!((next - last).abs() < 1.5 * step, "{last} -> {next}");
        spec.freq_hz = 0.47 * fs;
        bank.set_mode(0, &spec);
        let (running, gain) = bank.running(0);
        assert_eq!(running, MAX_MODE_FRACTION * fs);
        assert!((gain - 0.6).abs() < 1e-9, "{gain}");
        spec.freq_hz = 0.6 * fs;
        bank.set_mode(0, &spec);
        assert_eq!(bank.sounding_modes(), 0);
        spec.freq_hz = 15.0;
        bank.set_mode(0, &spec);
        assert_eq!(bank.running(0), (MIN_MODE_HZ, 0.0));
    }
}
