//! The whole shaper: crossover, undelayed detectors, delayed bands, gain ramps, Link,
//! Drive, Mix, Output and Clip. Detection runs per hop (every `HOP` samples), the audio
//! path per sample; all state lives in the struct, so blocks and event segments of any
//! length, even under `HOP`, give the same output as one long block.

use crate::blocks::{
    bend_exponent, bend_with, detail_curve, BandGain, LevelHop, TransientDetector,
};
use crate::{ATTACK_CAP_DB, HOP, LOOKAHEAD_MS, SUSTAIN_CAP_DB};
use crossover::StereoLr4;
use warmth::{Warmth, OVERSAMPLED_LATENCY};
use waveshaping::{Adaa, LatencyDelay, OfflineAdaaOversampler2x, SoftClipCubic};

/// Samples processed between the per-sample pass and the Drive/Mix/Output pass; the dry
/// copy for Mix lives on the stack at this size.
const CHUNK: usize = 256;
/// Link's average of the applied gain, in ms.
const LINK_MS: f32 = 300.0;
/// Level-follower time constants (ms): the RMS integrator, high / low, and the high band's
/// fast attack.
const RMS_MS: (f32, f32) = (2.0, 10.0);
const FAST_ATTACK_MS: f32 = 1.0;
/// How long the Mix and Output gains take over a change of 1 in linear gain, so Output takes
/// with the size of the change: 19 ms from +12 to -12 dB.
const GAIN_SLEW_MS: f32 = 5.0;

/// The 14 plugin parameters in their raw units (the order of the plan's table).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShaperParams {
    /// -100..100 %
    pub attack_pct: f32,
    /// -100..100 %
    pub sustain_pct: f32,
    /// 0..100 %
    pub detail_pct: f32,
    /// 2..30 ms: the slow follower's attack, how long a rise still counts as a hit.
    pub transient_ms: f32,
    /// 50..1500 ms
    pub release_ms: f32,
    /// -100..100
    pub attack_curve: f32,
    /// -100..100
    pub release_curve: f32,
    /// 60..1000 Hz
    pub split_hz: f32,
    /// 0..100 %
    pub low_pct: f32,
    /// 0..100 %
    pub drive_pct: f32,
    /// 0..100 %
    pub mix_pct: f32,
    /// -12..12 dB
    pub output_db: f32,
    /// Subtracts a 300 ms average of the applied gain, so loudness stays near unity. Only the
    /// Drum Kit's Transients knob (`drum_punch`) turns it on; the Transient Shaper plugin has
    /// no such control and runs with it off.
    pub link: bool,
    pub clip: bool,
}

impl Default for ShaperParams {
    /// Drum-ready out of the box (Bram, 2026-10-11): the same fixed settings as the Drum
    /// Kit's one-knob `drum_punch` base, with every shaping stage at zero.
    fn default() -> Self {
        Self {
            attack_pct: 0.0,
            sustain_pct: 0.0,
            detail_pct: 0.0,
            transient_ms: 3.0,
            release_ms: 150.0,
            attack_curve: 0.0,
            release_curve: 0.0,
            split_hz: 150.0,
            low_pct: 60.0,
            drive_pct: 0.0,
            mix_pct: 100.0,
            output_db: 0.0,
            link: true,
            clip: false,
        }
    }
}

/// One value clamped into range; a NaN takes the default.
fn sane(x: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if x.is_nan() {
        default
    } else {
        x.clamp(lo, hi)
    }
}

/// The set of knob values as the audio path uses them.
#[derive(Clone, Copy)]
struct Derived {
    attack: f32,
    sustain: f32,
    detail: f32,
    attack_curve: f32,
    release_curve: f32,
    /// `bend`'s exponents for the two curves (unused while a curve is 0).
    attack_exp: f32,
    release_exp: f32,
    low: f32,
    drive: f32,
    dry_gain: f32,
    wet_gain: f32,
    out_gain: f32,
}

impl Derived {
    fn from(p: &ShaperParams) -> Self {
        let mut d = Self {
            attack: 0.0,
            sustain: 0.0,
            detail: 0.0,
            attack_curve: 0.0,
            release_curve: 0.0,
            attack_exp: 1.0,
            release_exp: 1.0,
            low: 0.0,
            drive: 0.0,
            dry_gain: 0.0,
            wet_gain: 0.0,
            out_gain: 0.0,
        };
        d.update(&ShaperParams::default(), p, true);
        d
    }

    /// Recomputes only the values whose knob differs from `old` (all of them when `all`), so
    /// a move of one knob costs one division, not the `exp`/`powf` of the others.
    fn update(&mut self, old: &ShaperParams, p: &ShaperParams, all: bool) {
        let d = ShaperParams::default();
        let changed = |a: f32, b: f32| all || a.to_bits() != b.to_bits();
        if changed(old.attack_pct, p.attack_pct) {
            self.attack = sane(p.attack_pct, -100.0, 100.0, 0.0) / 100.0;
        }
        if changed(old.sustain_pct, p.sustain_pct) {
            self.sustain = sane(p.sustain_pct, -100.0, 100.0, 0.0) / 100.0;
        }
        if changed(old.detail_pct, p.detail_pct) {
            self.detail = sane(p.detail_pct, 0.0, 100.0, 0.0) / 100.0;
        }
        if changed(old.attack_curve, p.attack_curve) {
            self.attack_curve = sane(p.attack_curve, -100.0, 100.0, 0.0) / 100.0;
            if self.attack_curve != 0.0 {
                self.attack_exp = bend_exponent(self.attack_curve);
            }
        }
        if changed(old.release_curve, p.release_curve) {
            self.release_curve = sane(p.release_curve, -100.0, 100.0, 0.0) / 100.0;
            if self.release_curve != 0.0 {
                self.release_exp = bend_exponent(self.release_curve);
            }
        }
        if changed(old.low_pct, p.low_pct) {
            self.low = sane(p.low_pct, 0.0, 100.0, d.low_pct) / 100.0;
        }
        if changed(old.drive_pct, p.drive_pct) {
            self.drive = sane(p.drive_pct, 0.0, 100.0, 0.0) / 100.0;
        }
        if changed(old.mix_pct, p.mix_pct) {
            // Linear crossfade on purpose: the wet is the dry, gained (not `mix_law`).
            let mix = sane(p.mix_pct, 0.0, 100.0, d.mix_pct) / 100.0;
            (self.dry_gain, self.wet_gain) = (1.0 - mix, mix);
        }
        if changed(old.output_db, p.output_db) {
            self.out_gain = decibel::db_to_gain(sane(p.output_db, -12.0, 12.0, 0.0));
        }
    }

    /// `blocks::bend` with the exponent cached: identity at curve 0.
    #[inline]
    fn bent(&self, gain: f32, cap: f32, curve: f32, exponent: f32) -> f32 {
        if curve == 0.0 {
            gain
        } else {
            bend_with(gain, cap, exponent)
        }
    }

    /// The attack stage's gain in dB for an attack reading: clamped to its cap, then bent
    /// inside it.
    fn attack_gain(&self, attack_db: f32) -> f32 {
        if self.attack == 0.0 {
            return 0.0;
        }
        let a = detail_curve(attack_db, self.detail);
        let ga = (self.attack * a).clamp(-ATTACK_CAP_DB, ATTACK_CAP_DB);
        self.bent(ga, ATTACK_CAP_DB, self.attack_curve, self.attack_exp)
    }

    /// The sustain stage's gain in dB for a sustain reading, the same way.
    fn sustain_gain(&self, sustain_db: f32) -> f32 {
        if self.sustain == 0.0 {
            return 0.0;
        }
        let gs = (self.sustain * sustain_db).clamp(-SUSTAIN_CAP_DB, SUSTAIN_CAP_DB);
        self.bent(gs, SUSTAIN_CAP_DB, self.release_curve, self.release_exp)
    }
}

/// Six lanes per delay slot: low L/R, high L/R, input L/R (the dry path for Mix).
type Slot = [f32; 6];

pub struct TransientShaper {
    sample_rate: f32,
    params: ShaperParams,
    derived: Derived,
    crossover: StereoLr4,
    level_low: LevelHop,
    level_high: LevelHop,
    detector_low: TransientDetector,
    detector_high: TransientDetector,
    gain_low: BandGain,
    gain_high: BandGain,
    link_coeff: f32,
    /// The 300 ms average of the mean applied gain, in dB.
    link_db: f32,
    last_gain_db: f32,
    /// The high band's own shaping gain at the last hop, before Link's term.
    shaping_db: f32,
    /// The largest-magnitude shaping gain since `take_shaping_peak_db`, if any hop ran.
    shaping_peak_db: Option<f32>,
    ring: Vec<Slot>,
    mask: usize,
    write: usize,
    delay: usize,
    warmth: Warmth,
    /// The Mix and Output gains as they stand, moving `gain_step` a frame to their knobs.
    dry_now: f32,
    wet_now: f32,
    out_now: f32,
    gain_step: f32,
    /// No frame played since `new` or `reset`: the first one takes the knobs as they stand.
    gains_unplayed: bool,
    /// Band-limits the Clip switch; one per channel, each with its own history.
    clip_l: Adaa<SoftClipCubic>,
    clip_r: Adaa<SoftClipCubic>,
    /// The offline (2x) path: oversamplers around the Clip, and the delay
    /// that keeps the output on the same latency when Clip is off.
    clip_oversampled: Option<[OfflineAdaaOversampler2x; 2]>,
    clip_delays: [LatencyDelay; 2],
}

impl TransientShaper {
    pub fn new(sample_rate: f32) -> Self {
        let params = ShaperParams::default();
        let derived = Derived::from(&params);
        let sr = sample_rate.max(8000.0);
        let hop_rate = sr / HOP as f32;
        let delay = ((LOOKAHEAD_MS * 0.001 * sr).round() as usize).max(1);
        let capacity = (delay + OVERSAMPLED_LATENCY as usize + 1).next_power_of_two();
        Self {
            sample_rate: sr,
            params,
            derived,
            crossover: StereoLr4::new(params.split_hz, sr),
            level_low: LevelHop::new(RMS_MS.1, sr),
            level_high: LevelHop::new(RMS_MS.0, sr),
            detector_low: TransientDetector::new(
                FAST_ATTACK_MS,
                params.transient_ms,
                params.release_ms,
                hop_rate,
            )
            .without_attack(),
            detector_high: TransientDetector::new(
                FAST_ATTACK_MS,
                params.transient_ms,
                params.release_ms,
                hop_rate,
            ),
            gain_low: BandGain::new(),
            gain_high: BandGain::new(),
            link_coeff: (-1000.0 / (LINK_MS * hop_rate)).exp(),
            link_db: 0.0,
            last_gain_db: 0.0,
            shaping_db: 0.0,
            shaping_peak_db: None,
            ring: vec![[0.0; 6]; capacity],
            mask: capacity - 1,
            write: 0,
            delay,
            warmth: Warmth::new(sr),
            dry_now: 0.0,
            wet_now: 0.0,
            out_now: 0.0,
            gain_step: 1000.0 / (GAIN_SLEW_MS * sr),
            gains_unplayed: true,
            clip_l: Adaa::new(SoftClipCubic),
            clip_r: Adaa::new(SoftClipCubic),
            clip_oversampled: None,
            clip_delays: [LatencyDelay::default(); 2],
        }
    }

    /// Rebuilds everything for a new rate (allocates the delay ring: call at activate, not
    /// from the audio callback) and keeps the parameters and the oversampling option.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let params = self.params;
        let oversampled = self.clip_oversampled.is_some();
        *self = Self::new(sample_rate);
        self.set_params(&params);
        self.set_oversampled(oversampled);
    }

    /// Runs the Drive's saturation and the Clip 2x oversampled (an offline render), or the
    /// plain path again; clears the state. Allocates nothing; call it at activation, as the
    /// latency changes with it ([`Self::latency_samples`]).
    pub fn set_oversampled(&mut self, on: bool) {
        self.warmth.set_oversampled(on);
        self.clip_oversampled = on.then(|| {
            [
                OfflineAdaaOversampler2x::new(),
                OfflineAdaaOversampler2x::new(),
            ]
        });
        self.reset();
    }

    /// Cheap when nothing changed; otherwise only what a value feeds is recomputed.
    pub fn set_params(&mut self, p: &ShaperParams) {
        self.apply_params(p, false);
    }

    /// `all` forces every derived value to be recomputed (the reference the partial path
    /// must match bit for bit).
    fn apply_params(&mut self, p: &ShaperParams, all: bool) {
        if !all && *p == self.params {
            return;
        }
        let old = self.params;
        self.params = *p;
        self.derived.update(&old, p, all);
        if all
            || p.transient_ms.to_bits() != old.transient_ms.to_bits()
            || p.release_ms.to_bits() != old.release_ms.to_bits()
        {
            let hop_rate = self.sample_rate / HOP as f32;
            let release = sane(p.release_ms, 50.0, 1500.0, 300.0);
            self.detector_low
                .set_times(FAST_ATTACK_MS, p.transient_ms, release, hop_rate);
            self.detector_high
                .set_times(FAST_ATTACK_MS, p.transient_ms, release, hop_rate);
        }
        if all || p.split_hz.to_bits() != old.split_hz.to_bits() {
            self.crossover
                .set_frequency(sane(p.split_hz, 60.0, 1000.0, 250.0));
        }
    }

    /// The two bands' linear gains as the last hop's ramps stand: (low, high).
    #[cfg(test)]
    pub(crate) fn band_gains(&self) -> (f32, f32) {
        (self.gain_low.value(), self.gain_high.value())
    }

    #[cfg(test)]
    pub(crate) fn set_params_full(&mut self, p: &ShaperParams) {
        self.apply_params(p, true);
    }

    /// Back to the start-up state: silence in the delay, filters, followers, gains.
    pub fn reset(&mut self) {
        self.crossover.reset();
        self.level_low.reset();
        self.level_high.reset();
        self.detector_low.reset();
        self.detector_high.reset();
        self.gain_low.reset();
        self.gain_high.reset();
        self.link_db = 0.0;
        self.last_gain_db = 0.0;
        self.shaping_db = 0.0;
        self.shaping_peak_db = None;
        self.clip_l.reset();
        self.clip_r.reset();
        if let Some(os) = &mut self.clip_oversampled {
            os.iter_mut().for_each(OfflineAdaaOversampler2x::reset);
        }
        self.clip_delays.iter_mut().for_each(LatencyDelay::reset);
        self.ring.fill([0.0; 6]);
        self.write = 0;
        self.warmth.reset();
        self.gains_unplayed = true;
    }

    /// The lookahead in samples at the current rate, plus one oversampler's latency for the
    /// Drive and one for the Clip while oversampled.
    pub fn latency_samples(&self) -> u32 {
        self.delay as u32 + self.warmth.latency_samples() + self.clip_latency()
    }

    fn clip_latency(&self) -> u32 {
        if self.clip_oversampled.is_some() {
            OVERSAMPLED_LATENCY
        } else {
            0
        }
    }

    /// The high band's gain at the last hop in dB, Link's compensation included (a boost is
    /// positive).
    pub fn last_gain_db(&self) -> f32 {
        self.last_gain_db
    }

    /// The high band's shaping gain at the last hop in dB without Link's loudness
    /// compensation: 0 when nothing is being shaped, positive for a boost. This is what a
    /// meter should show; Link's slow term would make it wander off 0 after a run of hits.
    pub fn last_shaping_gain_db(&self) -> f32 {
        self.shaping_db
    }

    /// The shaping gain of largest magnitude over the hops since the last call (the last
    /// hop's value if none ran), so a bump shorter than a block is not missed.
    pub fn take_shaping_peak_db(&mut self) -> f32 {
        self.shaping_peak_db.take().unwrap_or(self.shaping_db)
    }

    /// The high band's detector reads the hits for both bands: the low band takes Low band
    /// share of the high band's attack gain, so a kick's body is shaped with its click, and
    /// reads its own sustain.
    fn hop(&mut self, low_db: f32, high_db: f32) {
        let high = self.detector_high.process_hop(high_db);
        let low = self.detector_low.process_hop(low_db);
        let attack = self.derived.attack_gain(high.attack_db);
        let g_high = attack + self.derived.sustain_gain(high.sustain_db);
        let g_low = self.derived.low * (attack + self.derived.sustain_gain(low.sustain_db));
        self.link_db += (1.0 - self.link_coeff) * (0.5 * (g_low + g_high) - self.link_db);
        let compensation = if self.params.link { self.link_db } else { 0.0 };
        self.gain_low
            .set_target(decibel::db_to_gain(g_low - compensation));
        self.gain_high
            .set_target(decibel::db_to_gain(g_high - compensation));
        self.last_gain_db = g_high - compensation;
        self.shaping_db = g_high;
        if self.shaping_peak_db.is_none_or(|p| g_high.abs() > p.abs()) {
            self.shaping_peak_db = Some(g_high);
        }
    }

    /// Shapes a stereo block in place; `l` and `r` should have equal lengths (the shorter
    /// decides).
    pub fn process_stereo(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let (mut l, mut r) = (&mut l[..n], &mut r[..n]);
        while !l.is_empty() {
            let take = l.len().min(CHUNK);
            let (cl, rest_l) = l.split_at_mut(take);
            let (cr, rest_r) = r.split_at_mut(take);
            self.process_chunk(cl, cr);
            l = rest_l;
            r = rest_r;
        }
    }

    fn process_chunk(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mut dry_l = [0.0f32; CHUNK];
        let mut dry_r = [0.0f32; CHUNK];
        let wet_extra = self.warmth.latency_samples() as usize;
        for i in 0..l.len() {
            let (xl, xr) = (l[i], r[i]);
            let (lo_l, hi_l) = self.crossover.l.split(xl);
            let (lo_r, hi_r) = self.crossover.r.split(xr);
            let low_db = self.level_low.push(0.5 * (lo_l + lo_r));
            let high_db = self.level_high.push(0.5 * (hi_l + hi_r));
            if let (Some(lo), Some(hi)) = (low_db, high_db) {
                self.hop(lo, hi);
            }
            // The dry is the bands' own sum, so it carries the crossover's all-pass phase
            // like the wet; the raw input would comb against it at a Mix between 0 and 100.
            self.ring[self.write & self.mask] = [lo_l, lo_r, hi_l, hi_r, lo_l + hi_l, lo_r + hi_r];
            let d = self.ring[self.write.wrapping_sub(self.delay) & self.mask];
            self.write = self.write.wrapping_add(1);
            let (gl, gh) = (self.gain_low.advance(), self.gain_high.advance());
            l[i] = d[0] * gl + d[2] * gh;
            r[i] = d[1] * gl + d[3] * gh;
            // The wet path gains the Drive's latency when oversampled; the dry waits for it.
            let dry = self.ring[self.write.wrapping_sub(1 + self.delay + wet_extra) & self.mask];
            dry_l[i] = dry[4];
            dry_r[i] = dry[5];
        }
        self.warmth.process_stereo(l, r, self.derived.drive);
        self.finish(l, r, &dry_l, &dry_r);
    }

    /// Mix, Output and Clip; the three gains slew to their knobs, frame by frame.
    fn finish(&mut self, l: &mut [f32], r: &mut [f32], dry_l: &[f32], dry_r: &[f32]) {
        let d = self.derived;
        let step = self.gain_step;
        let clip = self.params.clip;
        if std::mem::take(&mut self.gains_unplayed) {
            (self.dry_now, self.wet_now, self.out_now) = (d.dry_gain, d.wet_gain, d.out_gain);
        }
        for i in 0..l.len() {
            slew(&mut self.dry_now, d.dry_gain, step);
            slew(&mut self.wet_now, d.wet_gain, step);
            slew(&mut self.out_now, d.out_gain, step);
            let (dg, wg, og) = (self.dry_now, self.wet_now, self.out_now);
            let (mut yl, mut yr) = (
                (l[i] * wg + dry_l[i] * dg) * og,
                (r[i] * wg + dry_r[i] * dg) * og,
            );
            if !clip {
                // Switching on must not difference against a stale sample.
                self.clip_l.reset();
                self.clip_r.reset();
            }
            if let Some([os_l, os_r]) = &mut self.clip_oversampled {
                // Always fed, so the filters are warm the moment Clip switches on; with Clip
                // off the output is the exactly delayed signal, not the filtered one.
                let (cl, cr) = (&mut self.clip_l, &mut self.clip_r);
                let wet_l = os_l.process(yl, |s| if clip { soft_clip(cl, s) } else { s });
                let wet_r = os_r.process(yr, |s| if clip { soft_clip(cr, s) } else { s });
                let [dl, dr] = &mut self.clip_delays;
                let (late_l, late_r) = (dl.push(yl), dr.push(yr));
                (yl, yr) = if clip {
                    (wet_l, wet_r)
                } else {
                    (late_l, late_r)
                };
            } else if clip {
                yl = soft_clip(&mut self.clip_l, yl);
                yr = soft_clip(&mut self.clip_r, yr);
            }
            l[i] = yl;
            r[i] = yr;
        }
    }
}

/// Moves `now` at most `step` towards `target`, and rests exactly on it.
#[inline]
fn slew(now: &mut f32, target: f32, step: f32) {
    let left = target - *now;
    *now = if left.abs() <= step {
        target
    } else {
        *now + step.copysign(left)
    };
}

/// The cubic soft clip with its ceiling moved from 2/3 to exactly 1.0, band-limited by ADAA.
#[inline]
fn soft_clip(adaa: &mut Adaa<SoftClipCubic>, x: f32) -> f32 {
    // The clamp absorbs the difference quotient's rounding, which can land a hair past the ceiling.
    (1.5 * adaa.process(x / 1.5)).clamp(-1.0, 1.0)
}
