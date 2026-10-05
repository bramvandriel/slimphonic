//! The background strings (plan 6.2): a one-way modal bank standing for
//! the rest of a piano's strings. *Resonance* Off / Near / Wide places
//! 2r + 1 strings (r = 0 / 12 / 48 semitones) around the Root, each M
//! coupled-form resonators (M = 3, both tiers) at the string's stiff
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
/// The Root's slot: string slot j always stands for the key j - CENTRE
/// semitones from the Root, whatever the range (review R3: Near and Wide
/// used to number their strings from their lowest, so switching handed
/// every ringing resonator to another key, a chirp).
pub const CENTRE: usize = MAX_STRINGS / 2;
/// A string the range drops fades out over this long, not in a step.
const DROP_FADE_S: f64 = 0.02;
/// The output gain follows the amount (and the range's 1/sqrt(strings))
/// over about this long.
const GAIN_SMOOTHING_S: f64 = 0.02;
/// Resonators per string, on both tiers. The High tier ran 6: on Wide
/// that cost ~0.27 us a sample more for a difference measured at -41 to
/// -43 dBA on a pedalled phrase (`tests/phrase.rs`; worst 43 ms frame
/// -23 to -32), the review's trade-off Bram took (2026-10-05).
pub const MAX_MODES: usize = 3;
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
/// The drive's peak, and asleep the wake threshold, forget 60 dB over this
/// long (checkpoint review #3): a pp passage after ff, more than 60 dB
/// apart, otherwise read as silence, put the bank to sleep under it and
/// never woke it. Only the drive's side:
/// the output's stays, so a tail with no drive left still sleeps 60 dB
/// under its own peak, however long its T60.
const DRIVE_PEAK_FORGET_S: f64 = 10.0;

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

/// Coupled-form resonators packed for `tick`: f32 structure-of-arrays,
/// padded to a multiple of four so the loop runs whole lanes.
struct Run {
    x: Vec<f32>,
    y: Vec<f32>,
    c: Vec<f32>,
    s: Vec<f32>,
    r: Vec<f32>,
    input: Vec<f32>,
}

impl Run {
    fn new(n: usize) -> Self {
        let n = n.next_multiple_of(4);
        Self {
            x: vec![0.0; n],
            y: vec![0.0; n],
            c: vec![1.0; n],
            s: vec![0.0; n],
            r: vec![0.0; n],
            input: vec![0.0; n],
        }
    }

    /// One sample of the first `count` resonators (rounded up to whole
    /// lanes: the padding has r = input = 0) driven by `force`; four
    /// partial sums, so the loop vectorises.
    #[inline]
    fn tick(&mut self, count: usize, force: f32) -> f32 {
        let n = count.next_multiple_of(4).min(self.x.len());
        let mut acc = [0.0f32; 4];
        let lanes = self
            .x
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.y.as_chunks_mut::<4>().0)
            .zip(self.c.as_chunks::<4>().0)
            .zip(self.s.as_chunks::<4>().0)
            .zip(self.r.as_chunks::<4>().0)
            .zip(self.input.as_chunks::<4>().0)
            .take(n / 4);
        for (((((x, y), c), s), r), input) in lanes {
            for l in 0..4 {
                let u = x[l] + input[l] * force;
                let xn = r[l] * (c[l] * u - s[l] * y[l]);
                let yn = r[l] * (s[l] * u + c[l] * y[l]);
                x[l] = xn;
                y[l] = yn;
                acc[l] += yn;
            }
        }
        (acc[0] + acc[1]) + (acc[2] + acc[3])
    }
}

pub struct BackgroundBank {
    fs: f64,
    /// The range's slots: `lo .. lo + strings`.
    lo: usize,
    strings: usize,
    modes: usize,
    x: Vec<f64>,
    y: Vec<f64>,
    c: Vec<f64>,
    s: Vec<f64>,
    r: Vec<f64>,
    /// Input gain (the undamped bandwidth) times the partial's weight;
    /// 0 for a culled resonator.
    input: Vec<f64>,
    culled: Vec<bool>,
    /// Per partial number (the decay depends on it alone): the pole
    /// radius ringing and damped, and the input gain.
    mode_full: [f64; MAX_MODES],
    mode_damped: [f64; MAX_MODES],
    mode_input: [f64; MAX_MODES],
    damped: [bool; MAX_STRINGS],
    /// Samples left of a dropped string's fade (0: not fading).
    fade_left: [u32; MAX_STRINGS],
    fade_r: f64,
    /// Output gain: *Resonance* amount / sqrt(strings), smoothed per
    /// sample toward its target.
    gain: f64,
    gain_target: f64,
    gain_coef: f64,
    /// The resonators not culled, in order: the only ones `tick` runs.
    active: Vec<u16>,
    active_count: usize,
    active_dirty: bool,
    /// What `tick` runs (plan 26 item 9): the active resonators packed
    /// contiguously in f32 structure-of-arrays, four lanes at a time;
    /// the f64 arrays above hold the design. `params_dirty`: re-gather.
    run: Run,
    params_dirty: bool,
    /// Sleeping (plan 26): `tick` returns 0 until the drive wakes it.
    asleep: bool,
    wake_force: f64,
    /// This block's and the waking stretch's output and drive peaks.
    block_out: f64,
    block_force: f64,
    /// Samples ticked awake since the last block end, and the drive peak's
    /// per-sample forgetting factor.
    block_samples: u32,
    forget: f64,
    peak_out: f64,
    peak_force: f64,
}

impl BackgroundBank {
    /// Allocates for the maxima; nothing after this allocates.
    pub fn new(fs: f64) -> Self {
        let n = MAX_STRINGS * MAX_MODES;
        Self {
            fs,
            lo: CENTRE,
            strings: 0,
            modes: MAX_MODES,
            x: vec![0.0; n],
            y: vec![0.0; n],
            c: vec![1.0; n],
            s: vec![0.0; n],
            r: vec![0.0; n],
            input: vec![0.0; n],
            culled: vec![true; n],
            mode_full: [0.0; MAX_MODES],
            mode_damped: [0.0; MAX_MODES],
            mode_input: [0.0; MAX_MODES],
            damped: [false; MAX_STRINGS],
            fade_left: [0; MAX_STRINGS],
            fade_r: (-crate::units::LN_1000 / (DROP_FADE_S * fs)).exp(),
            gain: 0.0,
            gain_target: 0.0,
            gain_coef: 1.0 - (-1.0 / (GAIN_SMOOTHING_S * fs)).exp(),
            active: vec![0; n],
            active_count: 0,
            active_dirty: false,
            run: Run::new(n),
            params_dirty: false,
            asleep: true,
            wake_force: WAKE_FLOOR,
            block_out: 0.0,
            block_force: 0.0,
            block_samples: 0,
            forget: SLEEP_RATIO.powf(1.0 / (DRIVE_PEAK_FORGET_S * fs)),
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

    /// Tunes `pitches` (Hz) into the slots centred on `CENTRE`, with
    /// `p`'s decay and stiffness, and sets the output gain from `amount`:
    /// [`BackgroundBank::set_layout`], `set_decay`, `retune` per string,
    /// `set_amount` and `finish_retune` in one (tests, probes).
    pub fn configure(&mut self, pitches: &[f64], p: &BankParams, amount: f64) {
        let lo = CENTRE.saturating_sub(pitches.len() / 2);
        self.set_layout(lo, pitches.len(), p.modes);
        self.set_decay(p.t60, p.brightness);
        for (n, &f0) in pitches.iter().take(self.strings).enumerate() {
            self.retune(lo + n, f0, p.stiffness);
        }
        self.set_amount(amount);
        self.finish_retune();
    }

    fn in_range(&self, j: usize) -> bool {
        (self.lo..self.lo + self.strings).contains(&j)
    }

    /// The range: `strings` slots from `lo`, `modes` resonators each;
    /// `true` if it changed. A slot joining the range waits for its
    /// `retune` (culled until then); one leaving it fades out over 20 ms
    /// (review R3); slots in both keep ringing, on the same key. A new
    /// resonator count (the tier) starts over.
    pub fn set_layout(&mut self, lo: usize, strings: usize, modes: usize) -> bool {
        let strings = strings.min(MAX_STRINGS);
        let lo = lo.min(MAX_STRINGS - strings);
        let modes = modes.clamp(1, MAX_MODES);
        if lo == self.lo && strings == self.strings && modes == self.modes {
            return false;
        }
        if modes != self.modes {
            self.reset();
            self.culled.iter_mut().for_each(|c| *c = true);
            self.input.iter_mut().for_each(|v| *v = 0.0);
            self.r.iter_mut().for_each(|v| *v = 0.0);
            self.fade_left = [0; MAX_STRINGS];
            self.modes = modes;
        } else {
            let fade = (DROP_FADE_S * self.fs).ceil() as u32;
            for j in 0..MAX_STRINGS {
                let was = self.in_range(j);
                let now = (lo..lo + strings).contains(&j);
                if was && !now {
                    self.fade_left[j] = fade;
                    for m in 0..modes {
                        let i = j * modes + m;
                        self.input[i] = 0.0;
                        self.r[i] = if self.culled[i] { 0.0 } else { self.fade_r };
                    }
                } else if now {
                    self.fade_left[j] = 0;
                }
            }
            self.params_dirty = true;
        }
        self.lo = lo;
        self.strings = strings;
        self.active_dirty = true;
        true
    }

    /// Counts the dropped strings' fades down by `samples`, culling those
    /// that have faded.
    pub fn advance_fades(&mut self, samples: usize) {
        for j in 0..MAX_STRINGS {
            if self.fade_left[j] == 0 {
                continue;
            }
            self.fade_left[j] = self.fade_left[j].saturating_sub(samples as u32);
            if self.fade_left[j] == 0 {
                for m in 0..self.modes {
                    let i = j * self.modes + m;
                    self.culled[i] = true;
                    self.input[i] = 0.0;
                    self.r[i] = 0.0;
                }
                self.active_dirty = true;
            }
        }
    }

    /// The Background Damping and Brightness: every partial's decay,
    /// ringing and damped (pedal up), and its input gain. One exp pair
    /// per partial number, not per resonator.
    pub fn set_decay(&mut self, t60: f64, brightness: f64) {
        let loss = LossRates::from_t60(t60, brightness);
        let damped = LossRates::from_t60(DAMPED_T60_S, brightness);
        for m in 0..MAX_MODES {
            let n = (m + 1) as f64;
            self.mode_full[m] = (-loss.rate(n) / self.fs).exp();
            self.mode_damped[m] = (-damped.rate(n).max(loss.rate(n)) / self.fs).exp();
            // A real sine meets one pole of the pair: 2 (1 - r) for unit
            // gain at resonance.
            self.mode_input[m] = 2.0 * (1.0 - self.mode_full[m]) / n;
        }
        for j in self.lo..self.lo + self.strings {
            for m in 0..self.modes {
                let i = j * self.modes + m;
                if !self.culled[i] {
                    self.input[i] = self.mode_input[m];
                    self.r[i] = self.radius(j, m);
                }
            }
        }
        self.params_dirty = true;
    }

    fn radius(&self, j: usize, m: usize) -> f64 {
        if self.damped[j] {
            self.mode_damped[m]
        } else {
            self.mode_full[m]
        }
    }

    /// The *Resonance* amount: output gain amount / sqrt(strings), which
    /// the output follows per sample (a range switch changes it too).
    pub fn set_amount(&mut self, amount: f64) {
        self.gain_target = if self.strings > 0 {
            amount.max(0.0) / (self.strings as f64).sqrt()
        } else {
            0.0
        };
        if self.asleep {
            self.gain = self.gain_target;
        }
    }

    /// Tunes string j to `f0` (Hz) with inharmonicity `stiffness`,
    /// keeping its resonators' state (a Root glide retunes a few strings
    /// per sub-block, plan 26 item 6); partials outside [20 Hz, 0.45 fs]
    /// are culled.
    pub fn retune(&mut self, j: usize, f0: f64, stiffness: f64) {
        if !self.in_range(j) {
            return;
        }
        let b = stiffness.max(0.0);
        for m in 0..self.modes {
            let i = j * self.modes + m;
            let n = (m + 1) as f64;
            let f = n * f0 * (1.0 + b * n * n).sqrt() / (1.0 + b).sqrt();
            let cull = !(20.0..=0.45 * self.fs).contains(&f) || !f.is_finite();
            if cull != self.culled[i] {
                self.culled[i] = cull;
                self.active_dirty = true;
            }
            if cull {
                self.input[i] = 0.0;
                self.r[i] = 0.0;
                self.x[i] = 0.0;
                self.y[i] = 0.0;
                continue;
            }
            let w = 2.0 * PI * f / self.fs;
            (self.s[i], self.c[i]) = w.sin_cos();
            self.r[i] = self.radius(j, m);
            self.input[i] = self.mode_input[m];
        }
        self.params_dirty = true;
    }

    /// After a batch of `retune`s: rebuilds the list of running
    /// resonators if culling changed, and sleeps a bank with nothing to
    /// hear.
    pub fn finish_retune(&mut self) {
        if self.active_dirty {
            self.active_dirty = false;
            // Park the running state by resonator, repack, reload it.
            for (k, &i) in self.active[..self.active_count].iter().enumerate() {
                self.x[i as usize] = self.run.x[k] as f64;
                self.y[i as usize] = self.run.y[k] as f64;
            }
            let mut count = 0;
            for i in 0..MAX_STRINGS * self.modes {
                if self.culled[i] {
                    self.x[i] = 0.0;
                    self.y[i] = 0.0;
                } else {
                    self.active[count] = i as u16;
                    count += 1;
                }
            }
            self.active_count = count;
            for (k, &i) in self.active[..count].iter().enumerate() {
                self.run.x[k] = self.x[i as usize] as f32;
                self.run.y[k] = self.y[i as usize] as f32;
            }
            self.run.x[count..].iter_mut().for_each(|v| *v = 0.0);
            self.run.y[count..].iter_mut().for_each(|v| *v = 0.0);
            self.params_dirty = true;
        }
        if self.params_dirty {
            self.params_dirty = false;
            self.gather();
        }
        // At amount 0 (or Off) only once the gain has faded: the dropped
        // strings' 20 ms fade and the gain's glide must not be cut.
        let silent = self.gain_target == 0.0 && self.gain.abs() < 1e-6;
        if (silent || self.active_count == 0) && !self.asleep {
            // Nothing to hear: the state has nowhere to go.
            self.sleep(WAKE_FLOOR);
        }
    }

    /// Copies the active resonators' design into the packed f32 run; the
    /// lanes past the count (up to a multiple of four) stay silent.
    fn gather(&mut self) {
        let n = self.active_count;
        for (k, &i) in self.active[..n].iter().enumerate() {
            let i = i as usize;
            self.run.c[k] = self.c[i] as f32;
            self.run.s[k] = self.s[i] as f32;
            self.run.r[k] = self.r[i] as f32;
            self.run.input[k] = self.input[i] as f32;
        }
        let end = n.next_multiple_of(4).min(self.run.c.len());
        for k in n..end {
            self.run.r[k] = 0.0;
            self.run.input[k] = 0.0;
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
        if self.in_range(j) && self.fade_left[j] == 0 {
            for m in 0..self.modes {
                let i = j * self.modes + m;
                if !self.culled[i] {
                    self.r[i] = self.radius(j, m);
                }
            }
            self.params_dirty = true;
        }
    }

    pub fn is_damped(&self, j: usize) -> bool {
        self.damped.get(j).copied().unwrap_or(true)
    }

    /// Zeroes every resonator.
    pub fn reset(&mut self) {
        self.x.iter_mut().for_each(|v| *v = 0.0);
        self.y.iter_mut().for_each(|v| *v = 0.0);
        self.run.x.iter_mut().for_each(|v| *v = 0.0);
        self.run.y.iter_mut().for_each(|v| *v = 0.0);
    }

    /// One sample driven by `force` (N); returns the bank's force-like
    /// output. Asleep, it costs a comparison.
    #[inline]
    pub fn tick(&mut self, force: f64) -> f64 {
        if self.asleep {
            if force.abs() <= self.wake_force || self.gain_target == 0.0 || self.active_count == 0 {
                self.block_samples += 1;
                return 0.0;
            }
            self.asleep = false;
            self.peak_out = 0.0;
            self.peak_force = 0.0;
        }
        if self.params_dirty {
            // A pedal change since the last retune batch.
            self.params_dirty = false;
            self.gather();
        }
        let out = self.run.tick(self.active_count, force as f32) as f64;
        self.block_out = self.block_out.max(out.abs());
        self.block_force = self.block_force.max(force.abs());
        self.block_samples += 1;
        self.gain += (self.gain_target - self.gain) * self.gain_coef;
        self.gain * out
    }

    /// Block end: sleeps if the block was 60 dB under the peaks since
    /// waking, and flushes resonators below 1e-30 (plan 3).
    pub fn flush_denormals(&mut self) {
        if !self.asleep {
            self.peak_out = self.peak_out.max(self.block_out);
            let forgotten = self.forget.powi(self.block_samples as i32);
            self.peak_force = (self.peak_force * forgotten).max(self.block_force);
            let faded = self.gain_target == 0.0 && self.gain.abs() < 1e-6;
            if faded
                || self.block_out <= SLEEP_RATIO * self.peak_out
                    && self.block_force <= SLEEP_RATIO * self.peak_force
            {
                self.sleep(WAKE_RATIO * self.block_force);
            }
        }
        self.block_out = 0.0;
        self.block_force = 0.0;
        if self.asleep {
            // The wake threshold forgets too: a steady pp drive that fell
            // asleep under an ff peak wakes the bank once it is 20 dB over
            // the forgotten threshold (~3.3 s at 60 dB per 10 s).
            let forgotten = self.forget.powi(self.block_samples as i32);
            self.wake_force = (self.wake_force * forgotten).max(WAKE_FLOOR);
            self.block_samples = 0;
            return;
        }
        self.block_samples = 0;
        let n = self.active_count;
        for v in self.run.x[..n].iter_mut().chain(self.run.y[..n].iter_mut()) {
            if v.abs() < 1e-30 {
                *v = 0.0;
            }
        }
    }
}

/// Keys the stretch table covers: every key the bank or a note can
/// place (Root 24..96 +- 48, and the MIDI range).
pub const STRETCH_LOW_KEY: i64 = -24;
pub const STRETCH_KEYS: usize = 169;

/// [`stretch_cents`] for keys `STRETCH_LOW_KEY ..` into `out`, as running
/// sums from A4: one octave law per key instead of up to |key - 69| of
/// them per lookup (plan 26 item 6).
pub fn stretch_table(b_a4: f64, slope: f64, out: &mut [f64; STRETCH_KEYS]) {
    let octave_cents = |k: i64| {
        let b = units::stiffness_at(units::midi_to_hz(k as f64), b_a4, slope).max(0.0);
        600.0 * ((1.0 + 4.0 * b) / (1.0 + b)).log2()
    };
    let a4 = (69 - STRETCH_LOW_KEY) as usize;
    out[a4] = 0.0;
    for i in a4 + 1..STRETCH_KEYS {
        out[i] = out[i - 1] + octave_cents(i as i64 - 1 + STRETCH_LOW_KEY) / 12.0;
    }
    for i in (0..a4).rev() {
        out[i] = out[i + 1] - octave_cents(i as i64 + STRETCH_LOW_KEY) / 12.0;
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
        bank.set_damped(CENTRE, true);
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
            modes: 3,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[8_000.0], &p, 1.0);
        let mut peak = 0.0f64;
        for i in 0..(2.0 * fs) as usize {
            let f = (2.0 * PI * 8_000.0 * i as f64 / fs).sin();
            peak = peak.max(bank.tick(f).abs());
        }
        assert!((0.8..1.2).contains(&peak), "{peak}");
        // Partial 3 of 8 kHz sits above 0.45 fs: culled.
        assert_eq!(bank.input[CENTRE * MAX_MODES + 2], 0.0);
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
            modes: 3,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[8_000.0, 220.0], &p, 1.0);
        // 8 kHz's partial 3 is culled.
        assert_eq!(bank.active_resonators(), 5);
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
        // Amount 0: the gain glides out, then the bank sleeps for good.
        bank.configure(&[220.0], &p, 0.0);
        let mut blocks = 0;
        while !bank.is_asleep() {
            block(&mut bank, 1.0);
            blocks += 1;
            assert!(blocks < 200, "never slept at amount 0");
        }
        assert_eq!(block(&mut bank, 1.0), 0.0);
    }

    /// Checkpoint review #3: a pp drive 80 dB under a ff one that came
    /// before keeps (or regains) its resonance: the bank is awake and
    /// ringing within 4 s of the pp passage's start, and stays so.
    #[test]
    fn pp_after_ff_keeps_its_resonance() {
        let fs = 48_000.0;
        let p = BankParams {
            t60: 4.0,
            brightness: 0.5,
            stiffness: 0.0,
            modes: 3,
        };
        let mut bank = BackgroundBank::new(fs);
        bank.configure(&[220.0], &p, 1.0);
        let mut n = 0usize;
        let mut block = |bank: &mut BackgroundBank, drive: f64| {
            let peak = (0..256).fold(0.0f64, |m, _| {
                n += 1;
                let f = drive * (2.0 * PI * 220.0 * n as f64 / fs).sin();
                m.max(bank.tick(f).abs())
            });
            bank.flush_denormals();
            peak
        };
        for _ in 0..94 {
            block(&mut bank, 1.0);
        }
        let mut awake_at = None;
        let mut slept = false;
        for b in 0..1_500 {
            let out = block(&mut bank, 1e-4);
            slept |= bank.is_asleep();
            if awake_at.is_none() && !bank.is_asleep() && out > 0.0 && slept {
                awake_at = Some(b);
            }
        }
        let t = awake_at.map(|b| b as f64 * 256.0 / fs);
        println!("pp after ff: slept {slept}, awake again after {t:?} s");
        assert!(!bank.is_asleep(), "asleep at the end of the pp passage");
        assert!(t.is_none_or(|t| t < 4.0), "{t:?}");
    }

    /// The table equals the per-key sums (plan 26 item 6).
    #[test]
    fn the_stretch_table_matches_the_sums() {
        let mut t = [0.0; STRETCH_KEYS];
        stretch_table(0.001, 0.9, &mut t);
        for (i, v) in t.iter().enumerate() {
            let key = i as i64 + STRETCH_LOW_KEY;
            let direct = stretch_cents(key as f64, 0.001, 0.9);
            assert!((v - direct).abs() < 1e-9, "{key}: {v} vs {direct}");
        }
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
