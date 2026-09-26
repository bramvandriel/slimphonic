//! The background strings (plan 6.2): a one-way modal bank standing for
//! the rest of a piano's strings. *Resonance* Off / Near / Wide places
//! 2r + 1 strings (r = 0 / 12 / 48 semitones) around the Root, each M
//! coupled-form resonators (M = 6 High, 3 Eco) at the string's stiff
//! partials, culled to [20 Hz, 0.45 fs]. The main node's force drives them;
//! they cannot drive it back (a tail, not sustain: the placed strings are
//! the two-way ones). The pedal (plan 19.12): down, every string rings its
//! full T60; up, strings are damped to 0.1 s except those of held keys and
//! those above F6 (no dampers up there).
//!
//! Each resonator's input gain is its *undamped* bandwidth, so an
//! undamped string answers a partial at its frequency with unit gain and a
//! damped one barely at all, and a change of damping or pitch never jumps
//! its state (coupled-form resonators are modulation-safe). f64 state.

use std::f64::consts::PI;

use crate::units::{self, LossRates};

/// Most background strings (Wide: 2 x 48 + 1).
pub const MAX_STRINGS: usize = 97;
/// Most resonators per string (the High tier's).
pub const MAX_MODES: usize = 6;
/// A damped background string (pedal up) rings this long.
pub const DAMPED_T60_S: f64 = 0.1;
/// Strings above this key have no damper (F6, plan 19.12).
pub const UNDAMPED_ABOVE: f64 = 89.0;
/// The bank sleeps once a block's output and drive are both this far
/// under their peaks since it woke (-60 dB, Bram's #6 amendment), and
/// wakes when the drive rises 20 dB over what it was when it fell asleep.
const SLEEP_RATIO: f64 = 1e-3;
const WAKE_RATIO: f64 = 10.0;
/// A drive below this never wakes the bank (N).
const WAKE_FLOOR: f64 = 1e-9;

/// The bank's shared knobs: the Background sub-row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BankParams {
    pub t60: f64,
    pub brightness: f64,
    /// Inharmonicity B of every background string.
    pub stiffness: f64,
    /// Resonators per string, 1..=MAX_MODES.
    pub modes: usize,
}

pub struct BackgroundBank {
    fs: f64,
    strings: usize,
    modes: usize,
    x: Vec<f64>,
    y: Vec<f64>,
    c: Vec<f64>,
    s: Vec<f64>,
    r: Vec<f64>,
    r_full: Vec<f64>,
    r_damped: Vec<f64>,
    /// Input gain (the undamped bandwidth) times the partial's weight;
    /// 0 for a culled resonator.
    input: Vec<f64>,
    damped: [bool; MAX_STRINGS],
    /// Output gain: *Resonance* amount / sqrt(strings).
    gain: f64,
    /// The resonators not culled, in order: the only ones `tick` runs.
    active: Vec<u16>,
    active_count: usize,
    /// Sleeping (plan 26): `tick` returns 0 until the drive wakes it.
    asleep: bool,
    wake_force: f64,
    /// This block's and the waking stretch's output and drive peaks.
    block_out: f64,
    block_force: f64,
    peak_out: f64,
    peak_force: f64,
}

impl BackgroundBank {
    /// Allocates for the maxima; nothing after this allocates.
    pub fn new(fs: f64) -> Self {
        let n = MAX_STRINGS * MAX_MODES;
        Self {
            fs,
            strings: 0,
            modes: MAX_MODES,
            x: vec![0.0; n],
            y: vec![0.0; n],
            c: vec![1.0; n],
            s: vec![0.0; n],
            r: vec![0.0; n],
            r_full: vec![0.0; n],
            r_damped: vec![0.0; n],
            input: vec![0.0; n],
            damped: [false; MAX_STRINGS],
            gain: 0.0,
            active: vec![0; n],
            active_count: 0,
            asleep: true,
            wake_force: WAKE_FLOOR,
            block_out: 0.0,
            block_force: 0.0,
            peak_out: 0.0,
            peak_force: 0.0,
        }
    }

    /// Resonators `tick` runs (culled ones left out).
    pub fn active_resonators(&self) -> usize {
        self.active_count
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    pub fn strings(&self) -> usize {
        self.strings
    }

    /// Tunes string j to `pitches[j]` (Hz) for every j, with `p`'s decay
    /// and stiffness, and sets the output gain from `amount`. Keeps every
    /// resonator's state (a Root glide calls this per sub-block); strings
    /// past the new count fall silent at once.
    pub fn configure(&mut self, pitches: &[f64], p: &BankParams, amount: f64) {
        let strings = pitches.len().min(MAX_STRINGS);
        let modes = p.modes.clamp(1, MAX_MODES);
        if modes != self.modes || strings < self.strings {
            // A new layout: what the old one held has nowhere to go.
            self.x.iter_mut().for_each(|v| *v = 0.0);
            self.y.iter_mut().for_each(|v| *v = 0.0);
        }
        self.strings = strings;
        self.modes = modes;
        self.gain = if strings > 0 {
            amount.max(0.0) / (strings as f64).sqrt()
        } else {
            0.0
        };
        let loss = LossRates::from_t60(p.t60, p.brightness);
        let damped = LossRates::from_t60(DAMPED_T60_S, p.brightness);
        let b = p.stiffness.max(0.0);
        for (j, &f0) in pitches.iter().take(strings).enumerate() {
            for m in 0..modes {
                let i = j * modes + m;
                let n = (m + 1) as f64;
                let f = n * f0 * (1.0 + b * n * n).sqrt() / (1.0 + b).sqrt();
                if !(20.0..=0.45 * self.fs).contains(&f) || !f.is_finite() {
                    self.input[i] = 0.0;
                    self.r[i] = 0.0;
                    self.r_full[i] = 0.0;
                    self.r_damped[i] = 0.0;
                    self.x[i] = 0.0;
                    self.y[i] = 0.0;
                    continue;
                }
                let w = 2.0 * PI * f / self.fs;
                (self.s[i], self.c[i]) = w.sin_cos();
                let full = (-loss.rate(n) / self.fs).exp();
                let short = (-damped.rate(n).max(loss.rate(n)) / self.fs).exp();
                self.r_full[i] = full;
                self.r_damped[i] = short;
                self.r[i] = if self.damped[j] { short } else { full };
                // A real sine meets one pole of the pair: 2 (1 - r) for
                // unit gain at resonance.
                self.input[i] = 2.0 * (1.0 - full) / n;
            }
        }
        let mut count = 0;
        for i in 0..strings * modes {
            if self.input[i] != 0.0 {
                self.active[count] = i as u16;
                count += 1;
            }
        }
        self.active_count = count;
        if self.gain == 0.0 || count == 0 {
            // Nothing to hear: the state has nowhere to go.
            self.sleep(WAKE_FLOOR);
        }
    }

    /// Falls asleep, silencing every resonator; a drive above
    /// `wake_force` wakes it.
    fn sleep(&mut self, wake_force: f64) {
        self.asleep = true;
        self.wake_force = wake_force.max(WAKE_FLOOR);
        self.reset();
    }

    /// Damps string j (pedal up, key not held) or lets it ring.
    pub fn set_damped(&mut self, j: usize, damped: bool) {
        if j >= MAX_STRINGS || self.damped[j] == damped {
            return;
        }
        self.damped[j] = damped;
        if j < self.strings {
            for m in 0..self.modes {
                let i = j * self.modes + m;
                self.r[i] = if damped {
                    self.r_damped[i]
                } else {
                    self.r_full[i]
                };
            }
        }
    }

    pub fn is_damped(&self, j: usize) -> bool {
        self.damped.get(j).copied().unwrap_or(true)
    }

    /// Zeroes every resonator.
    pub fn reset(&mut self) {
        self.x.iter_mut().for_each(|v| *v = 0.0);
        self.y.iter_mut().for_each(|v| *v = 0.0);
    }

    /// One sample driven by `force` (N); returns the bank's force-like
    /// output. Asleep, it costs a comparison.
    #[inline]
    pub fn tick(&mut self, force: f64) -> f64 {
        if self.asleep {
            if force.abs() <= self.wake_force || self.gain == 0.0 || self.active_count == 0 {
                return 0.0;
            }
            self.asleep = false;
            self.peak_out = 0.0;
            self.peak_force = 0.0;
        }
        let mut out = 0.0;
        for &i in &self.active[..self.active_count] {
            let i = i as usize;
            let u = self.x[i] + self.input[i] * force;
            let (c, s, r) = (self.c[i], self.s[i], self.r[i]);
            let x = r * (c * u - s * self.y[i]);
            let y = r * (s * u + c * self.y[i]);
            self.x[i] = x;
            self.y[i] = y;
            out += y;
        }
        self.block_out = self.block_out.max(out.abs());
        self.block_force = self.block_force.max(force.abs());
        self.gain * out
    }

    /// Block end: sleeps if the block was 60 dB under the peaks since
    /// waking, and flushes resonators below 1e-30 (plan 3).
    pub fn flush_denormals(&mut self) {
        if !self.asleep {
            self.peak_out = self.peak_out.max(self.block_out);
            self.peak_force = self.peak_force.max(self.block_force);
            if self.block_out <= SLEEP_RATIO * self.peak_out
                && self.block_force <= SLEEP_RATIO * self.peak_force
            {
                self.sleep(WAKE_RATIO * self.block_force);
            }
        }
        self.block_out = 0.0;
        self.block_force = 0.0;
        if self.asleep {
            return;
        }
        let n = self.strings * self.modes;
        for v in self.x[..n].iter_mut().chain(self.y[..n].iter_mut()) {
            if v.abs() < 1e-30 {
                *v = 0.0;
            }
        }
    }
}

/// The Railsback stretch (plan 19.5, 17H) in cents at `key`, from B(f0) =
/// `b_a4` (f0 / 440)^`slope`: each octave is tuned so the lower note's
/// second partial meets the upper's fundamental, spread evenly over its
/// semitones, from A4 (0) outward.
pub fn stretch_cents(key: f64, b_a4: f64, slope: f64) -> f64 {
    let octave_cents = |k: f64| {
        let b = units::stiffness_at(units::midi_to_hz(k), b_a4, slope).max(0.0);
        600.0 * ((1.0 + 4.0 * b) / (1.0 + b)).log2()
    };
    let target = key.round() as i64;
    let mut total = 0.0;
    if target > 69 {
        for k in 69..target {
            total += octave_cents(k as f64) / 12.0;
        }
    } else {
        for k in target..69 {
            total -= octave_cents(k as f64) / 12.0;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decay_t60(bank: &mut BackgroundBank, fs: f64) -> f64 {
        bank.tick(1.0);
        let mut e0 = 0.0f64;
        let mut e1 = 0.0f64;
        let n = (0.05 * fs) as usize;
        for i in 0..(0.4 * fs) as usize {
            let y = bank.tick(0.0).abs();
            if i < n {
                e0 = e0.max(y);
            } else if i >= (0.35 * fs) as usize {
                e1 = e1.max(y);
            }
        }
        let db = 20.0 * (e1 / e0).log10();
        60.0 * 0.35 / -db
    }

    /// Test 31 (plan 19.12): the pedal changes a background string's T60
    /// by at least 10x (up: 0.1 s; down: the Background Damping).
    #[test]
    fn test_31_the_pedal_changes_the_background_t60() {
        let fs = 48_000.0;
        let p = BankParams {
            t60: 4.0,
            brightness: 0.5,
            stiffness: 0.0005,
            modes: 1,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[220.0], &p, 1.0);
        let down = decay_t60(&mut bank, fs);
        bank.reset();
        bank.set_damped(0, true);
        let up = decay_t60(&mut bank, fs);
        println!(
            "background T60: pedal down {down:.2} s, up {up:.3} s ({:.0}x)",
            down / up
        );
        assert!(down >= 10.0 * up);
    }

    /// An undamped string answers a partial at its frequency with about
    /// unit gain (x the output gain) once built up; culled modes are
    /// silent.
    #[test]
    fn a_string_answers_its_frequency_and_culls_the_rest() {
        let fs = 48_000.0;
        let p = BankParams {
            t60: 0.5,
            brightness: 0.5,
            stiffness: 0.0,
            modes: 6,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[5_000.0], &p, 1.0);
        let mut peak = 0.0f64;
        for i in 0..(2.0 * fs) as usize {
            let f = (2.0 * PI * 5_000.0 * i as f64 / fs).sin();
            peak = peak.max(bank.tick(f).abs());
        }
        assert!((0.8..1.2).contains(&peak), "{peak}");
        // Partials 5 and 6 of 5 kHz sit above 0.45 fs: culled.
        assert_eq!(bank.input[4], 0.0);
    }

    /// Plan 26 item 1: the bank runs only its unculled resonators, falls
    /// asleep (silent, costing nothing) once a block sits 60 dB under its
    /// peaks, and wakes on the next real drive; at amount 0 it never runs.
    #[test]
    fn the_bank_sleeps_when_silent_and_wakes_on_a_drive() {
        let fs = 48_000.0;
        let p = BankParams {
            t60: 0.5,
            brightness: 0.5,
            stiffness: 0.0,
            modes: 6,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[5_000.0, 220.0], &p, 1.0);
        // 5 kHz's partials 5 and 6 are culled.
        assert_eq!(bank.active_resonators(), 10);
        let block = |bank: &mut BackgroundBank, drive: f64| {
            let peak = (0..256).fold(0.0f64, |m, i| {
                let f = drive * (2.0 * PI * 220.0 * i as f64 / fs).sin();
                m.max(bank.tick(f).abs())
            });
            bank.flush_denormals();
            peak
        };
        let loud = block(&mut bank, 1.0);
        assert!(loud > 0.0 && !bank.is_asleep());
        let mut blocks = 0;
        while !bank.is_asleep() {
            let level = block(&mut bank, 0.0);
            assert!(level > 0.0, "silenced before it slept");
            blocks += 1;
            assert!(blocks < 2_000, "never slept");
        }
        let t = blocks as f64 * 256.0 / fs;
        println!("asleep {t:.2} s after the drive stopped (T60 0.5 s)");
        assert!((0.4..0.8).contains(&t), "{t}");
        assert_eq!(block(&mut bank, 0.0), 0.0);
        assert!(block(&mut bank, 1.0) > 0.0 && !bank.is_asleep());
        bank.configure(&[220.0], &p, 0.0);
        assert!(bank.is_asleep());
        assert_eq!(block(&mut bank, 1.0), 0.0);
    }

    /// Test 28 (plan 19.5): the Railsback stretch is monotone over C1..C8
    /// for every template's slope (Bram #9: Upright 0.9, Rounded 0.5,
    /// Violin 0.3) and, at B_A4 0.001 with the upright's slope, totals
    /// 20-45 cents; 0 at slope 0 and B 0.
    #[test]
    fn test_28_stretch_is_monotone_and_railsback_sized() {
        use crate::bridge::Template;
        for template in [Template::Upright, Template::Rounded, Template::Violin] {
            let slope = template.stiffness_slope();
            let mut last = f64::NEG_INFINITY;
            for key in 24..=108 {
                let s = stretch_cents(key as f64, 0.001, slope);
                assert!(s >= last, "{template:?} {key}");
                last = s;
            }
            let at = |key: f64| stretch_cents(key, 0.001, slope);
            let total = at(108.0) - at(24.0);
            println!(
                "{template:?} (slope {slope}): stretch C1 {:+.1}, C4 {:+.1}, C8 {:+.1} cents, \
                 total {total:.1}",
                at(24.0),
                at(60.0),
                at(108.0)
            );
            if template == Template::Upright {
                assert!((20.0..=45.0).contains(&total), "{total}");
            }
        }
        assert_eq!(stretch_cents(24.0, 0.0, 0.0), 0.0);
        assert_eq!(stretch_cents(108.0, 0.0, 0.0), 0.0);
    }
}
