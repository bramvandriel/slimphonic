//! The electric piano's three effects, run on the engine's output when the set is an electric
//! one (`SetKind::Electric`): voices -> Drive -> Chorus -> Tremolo -> (the plugin's Level).
//!
//! Each is a bit-exact bypass at 0 and costs nothing there but the chorus's line write (its
//! line must hear every sample, so a raised Chorus replays nothing older than its delay).
//! The chain is per-sample state throughout, so a block cut anywhere renders the same bits.

use biquad::{Biquad, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use chorus::{Chorus, ChorusSettings, MIX_RAMP_MS};
use delay_line::Lfo;
use std::f32::consts::{FRAC_PI_4, SQRT_2};
use waveshaping::{Adaa, SoftClipCubic};

/// The Chorus knob's top is the classic chorus (the crate's mix 0.5: dry and wet in equal
/// parts), never the vibrato at mix 1.
const CHORUS_TOP_MIX: f32 = 0.5;
/// The chorused signal's low cut (12 dB/oct): the bass stays unmodulated and mud-free.
const CHORUS_LOW_CUT_HZ: f32 = 150.0;
/// Frames per stack chunk of the chorus's wet.
const CHORUS_CHUNK: usize = 256;
/// Tremolo's rate range in Hz and its default (the Suitcase's vibrato).
pub const TREMOLO_RATE_RANGE: (f32, f32) = (0.1, 20.0);
pub const DEFAULT_TREMOLO_RATE: f32 = 4.5;
/// Drive's input gain at the top of the knob, in dB (the knob is linear in dB, so each tenth
/// of it is the same extra push into the curve).
const DRIVE_MAX_DB: f32 = 12.0;
/// The Drive knob's smoothing time constant: a moving knob never steps the gain.
const DRIVE_SMOOTH_SECS: f32 = 0.020;
/// The Drive blends from the plain signal over the first part of the knob (smoothstep), so the
/// last audible amount meets the bit-exact bypass without a step, even on a loud note.
const DRIVE_BLEND_AMOUNT: f32 = 0.05;
/// The tremolo depth moves to a new value in a straight line over this long.
const DEPTH_RAMP_SECS: f32 = 0.010;

/// The stereo autopan: the left and right gains are `sqrt 2` times the cosine and sine of an
/// angle that the LFO swings about the centre, so left and right move in antiphase at equal
/// power (`L^2 + R^2` is constant) and the centre is (1, 1). Depth 1 swings from hard left to
/// hard right.
pub(crate) struct Tremolo {
    lfo: Lfo,
    rate_hz: f32,
    sample_rate: f32,
    /// The depth ramps `from` -> `to` over `len` frames; `pos` counts them (an integer, so a
    /// block cut anywhere and `advance` stay bit-exact).
    from: f32,
    to: f32,
    pos: u32,
    len: u32,
    /// Frames the LFO has not been ticked through (bypassed or asleep), applied in one step
    /// when the tremolo is next heard, so the phase does not depend on how blocks were cut.
    owed: u64,
}

impl Tremolo {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let len = ((DEPTH_RAMP_SECS * sample_rate).round() as u32).max(1);
        Self {
            lfo: Lfo::new(0.0),
            rate_hz: DEFAULT_TREMOLO_RATE,
            sample_rate,
            from: 0.0,
            to: 0.0,
            pos: len,
            len,
            owed: 0,
        }
    }

    pub(crate) fn set_rate(&mut self, hz: f32) {
        if hz.is_finite() {
            self.rate_hz = hz.clamp(TREMOLO_RATE_RANGE.0, TREMOLO_RATE_RANGE.1);
        }
    }

    fn reset(&mut self) {
        self.lfo = Lfo::new(0.0);
        self.from = 0.0;
        self.to = 0.0;
        self.pos = self.len;
        self.owed = 0;
    }

    fn advance(&mut self, frames: u64) {
        self.owed += frames;
        self.pos = (u64::from(self.pos) + frames).min(u64::from(self.len)) as u32;
    }

    fn depth_now(&self) -> f32 {
        if self.pos >= self.len {
            self.to
        } else {
            self.from + (self.to - self.from) * (self.pos as f32 / self.len as f32)
        }
    }

    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32], depth: f32) {
        if depth != self.to {
            self.from = self.depth_now();
            self.to = depth;
            self.pos = 0;
        }
        if self.to == 0.0 && self.pos >= self.len {
            self.owed += left.len() as u64;
            return;
        }
        if self.owed > 0 {
            self.lfo.advance(self.owed, self.rate_hz, self.sample_rate);
            self.owed = 0;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let d = self.depth_now();
            self.pos = (self.pos + 1).min(self.len);
            let swing = self.lfo.tick(self.rate_hz, self.sample_rate);
            let angle = FRAC_PI_4 * (1.0 + d * swing);
            *l *= SQRT_2 * angle.cos();
            *r *= SQRT_2 * angle.sin();
        }
    }
}

/// The soft-clip Drive: `SoftClipCubic` through the crate's own first-order ADAA, fed `x · g`
/// and divided by `g`, so a quiet signal (the curve is `u - u³/3` there, slope 1) passes at
/// unity whatever the Drive and a loud one is compressed, as an amp's input stage does. No
/// make-up gain: any gain that raised the loud notes would raise the quiet ones by the same
/// factor. Odd harmonics only: a bias for even ones would put a large offset through ADAA's f32
/// antiderivative difference, whose rounding noise then no longer scales with a quiet tail.
pub(crate) struct Drive {
    adaa: [Adaa<SoftClipCubic>; 2],
    /// The smoothed knob and what is derived from it (recomputed only while it moves).
    amount: f32,
    gain: f32,
    inv_gain: f32,
    blend: f32,
    smooth: f32,
}

impl Drive {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self {
            adaa: [Adaa::new(SoftClipCubic), Adaa::new(SoftClipCubic)],
            amount: 0.0,
            gain: 1.0,
            inv_gain: 1.0,
            blend: 0.0,
            smooth: 1.0 - (-1.0 / (DRIVE_SMOOTH_SECS * sample_rate)).exp(),
        }
    }

    fn reset(&mut self) {
        self.adaa.iter_mut().for_each(Adaa::reset);
        self.amount = 0.0;
        self.set_derived();
    }

    fn set_derived(&mut self) {
        self.gain = decibel::db_to_gain(DRIVE_MAX_DB * self.amount);
        self.inv_gain = 1.0 / self.gain;
        let x = (self.amount / DRIVE_BLEND_AMOUNT).min(1.0);
        self.blend = x * x * (3.0 - 2.0 * x);
    }

    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32], target: f32) {
        if target == 0.0 && self.amount == 0.0 {
            // Bit-exact bypass; the ADAA history must not span the gap.
            self.adaa.iter_mut().for_each(Adaa::reset);
            return;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if self.amount != target {
                self.amount += self.smooth * (target - self.amount);
                if (target - self.amount).abs() < 1e-5 {
                    self.amount = target;
                }
                self.set_derived();
            }
            let [adaa_l, adaa_r] = &mut self.adaa;
            let wet_l = adaa_l.process(*l * self.gain) * self.inv_gain;
            let wet_r = adaa_r.process(*r * self.gain) * self.inv_gain;
            *l += self.blend * (wet_l - *l);
            *r += self.blend * (wet_r - *r);
        }
    }
}

/// Drive, Chorus and Tremolo in the order of the signal path.
pub(crate) struct EpFx {
    drive_stage: Drive,
    chorus: Chorus,
    /// The low cut on the chorus's wet, one section per side.
    low_cut: [Biquad; 2],
    /// Frames the chorus's mix still takes to reach 0 after the knob went there; past them the
    /// wet chain rests, on its own frame wherever the blocks are cut.
    fade_left: u32,
    resting: bool,
    ramp_frames: u32,
    tremolo: Tremolo,
    /// The knobs, 0..1 (`chorus` already as the crate's mix).
    drive: f32,
    chorus_mix: f32,
    depth: f32,
}

impl EpFx {
    pub(crate) fn new(sample_rate: f64) -> Self {
        let sample_rate = sample_rate as f32;
        let mut chorus = Chorus::new(sample_rate);
        chorus.set(&ChorusSettings::electric_piano());
        let low_cut = BiquadCoeffs::from_params(
            &FilterParams {
                kind: FilterKind::HighPass,
                freq_hz: CHORUS_LOW_CUT_HZ,
                gain_db: 0.0,
                q: BUTTERWORTH_Q,
            },
            sample_rate,
        );
        Self {
            drive_stage: Drive::new(sample_rate),
            chorus,
            low_cut: [Biquad::new(low_cut); 2],
            fade_left: 0,
            resting: true,
            ramp_frames: ((MIX_RAMP_MS * 0.001 * sample_rate).round() as u32).max(1),
            tremolo: Tremolo::new(sample_rate),
            drive: 0.0,
            chorus_mix: 0.0,
            depth: 0.0,
        }
    }

    /// Drive (0..1): the soft clip's push, 0 to [`DRIVE_MAX_DB`].
    pub(crate) fn set_drive(&mut self, drive: f64) {
        self.drive = drive.clamp(0.0, 1.0) as f32;
    }

    /// Chorus (0..1): mapped onto the crate's mix 0..0.5.
    pub(crate) fn set_chorus(&mut self, chorus: f64) {
        self.chorus_mix = chorus.clamp(0.0, 1.0) as f32 * CHORUS_TOP_MIX;
    }

    /// Tremolo (0..1): the autopan's depth.
    pub(crate) fn set_tremolo(&mut self, depth: f64) {
        self.depth = depth.clamp(0.0, 1.0) as f32;
    }

    pub(crate) fn set_tremolo_rate(&mut self, hz: f64) {
        self.tremolo.set_rate(hz as f32);
    }

    pub(crate) fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.drive_stage.process(left, right, self.drive);
        self.process_chorus(left, right);
        self.tremolo.process(left, right, self.depth);
    }

    /// The chorus with its low cut on the wet. A knob at 0 fades the mix out over the chorus's
    /// ramp, then the wet chain rests (the dry untouched, the filters cleared for the next
    /// raise): the rest begins on its own frame, so a block cut never changes the bits.
    fn process_chorus(&mut self, left: &mut [f32], right: &mut [f32]) {
        let live = if self.chorus_mix > 0.0 {
            self.fade_left = self.ramp_frames;
            left.len()
        } else {
            let n = (self.fade_left as usize).min(left.len());
            self.fade_left -= n as u32;
            n
        };
        let (live_l, rest_l) = left.split_at_mut(live);
        let (live_r, rest_r) = right.split_at_mut(live);
        self.run_chorus(live_l, live_r);
        self.run_chorus(rest_l, rest_r);
    }

    fn run_chorus(&mut self, left: &mut [f32], right: &mut [f32]) {
        if left.is_empty() {
            return;
        }
        let idle = self.chorus.begin(self.chorus_mix);
        if self.resting && !idle {
            self.low_cut.iter_mut().for_each(Biquad::reset);
        }
        self.resting = idle;
        let (mut wet_l, mut wet_r) = ([0.0; CHORUS_CHUNK], [0.0; CHORUS_CHUNK]);
        for (l, r) in left
            .chunks_mut(CHORUS_CHUNK)
            .zip(right.chunks_mut(CHORUS_CHUNK))
        {
            if idle {
                self.chorus.skip_wet(l, r);
                continue;
            }
            let n = l.len();
            let (wet_l, wet_r) = (&mut wet_l[..n], &mut wet_r[..n]);
            self.chorus.render_wet(l, r, wet_l, wet_r);
            for (side, wet) in [&mut *wet_l, &mut *wet_r].into_iter().enumerate() {
                wet.iter_mut()
                    .for_each(|s| *s = self.low_cut[side].process(*s));
            }
            self.chorus.mix(l, r, wet_l, wet_r);
        }
    }

    /// The state `frames` of silence would have left, for a host that let the plugin sleep: the
    /// chorus's and the tremolo's LFOs catch up (`Chorus::advance`, `Lfo::advance`).
    pub(crate) fn advance(&mut self, frames: u64) {
        self.chorus.advance(frames);
        self.low_cut.iter_mut().for_each(Biquad::reset);
        self.fade_left = self
            .fade_left
            .saturating_sub(u32::try_from(frames).unwrap_or(u32::MAX));
        self.tremolo.advance(frames);
    }

    /// Back to the start-up state; the knobs stay.
    pub(crate) fn reset(&mut self) {
        self.drive_stage.reset();
        self.chorus.reset();
        self.low_cut.iter_mut().for_each(Biquad::reset);
        self.fade_left = 0;
        self.resting = true;
        self.tremolo.reset();
    }
}
