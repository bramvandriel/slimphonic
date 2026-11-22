//! The electric piano's three effects, run on the engine's output when the set is an electric
//! one (`SetKind::Electric`): voices -> Drive -> Chorus -> Tremolo -> (the plugin's Level).
//!
//! Each is a bit-exact bypass at 0 and costs nothing there but the chorus's line write (its
//! line must hear every sample, so a raised Chorus replays nothing older than its delay).
//! The chain is per-sample state throughout, so a block cut anywhere renders the same bits.

use chorus::{Chorus, ChorusSettings};
use delay_line::Lfo;
use std::f32::consts::{FRAC_PI_4, SQRT_2};
use warmth::Warmth;

/// The Chorus knob's top is the classic chorus (the crate's mix 0.5: dry and wet in equal
/// parts), never the vibrato at mix 1.
const CHORUS_TOP_MIX: f32 = 0.5;
/// Tremolo's rate range in Hz and its default (the Suitcase's vibrato).
pub const TREMOLO_RATE_RANGE: (f32, f32) = (0.1, 20.0);
pub const DEFAULT_TREMOLO_RATE: f32 = 4.5;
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

/// Drive, Chorus and Tremolo in the order of the signal path.
pub(crate) struct EpFx {
    warmth: Warmth,
    chorus: Chorus,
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
        Self {
            warmth: Warmth::new(sample_rate),
            chorus,
            tremolo: Tremolo::new(sample_rate),
            drive: 0.0,
            chorus_mix: 0.0,
            depth: 0.0,
        }
    }

    /// Drive (0..1): `warmth`'s amount, level-matched.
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
        self.warmth.process_stereo(left, right, self.drive);
        self.chorus.process_stereo(left, right, self.chorus_mix);
        self.tremolo.process(left, right, self.depth);
    }

    /// The state `frames` of silence would have left, for a host that let the plugin sleep: the
    /// chorus's and the tremolo's LFOs catch up (`Chorus::advance`, `Lfo::advance`).
    pub(crate) fn advance(&mut self, frames: u64) {
        self.chorus.advance(frames);
        self.tremolo.advance(frames);
    }

    /// Back to the start-up state; the knobs stay.
    pub(crate) fn reset(&mut self) {
        self.warmth.reset();
        self.chorus.reset();
        self.tremolo.reset();
    }
}
