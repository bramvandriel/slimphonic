//! The automatic ducker the Reverb and the Delay put on their wet signal:
//! a peak detector on the dry input sets how far the wet is pulled down, by
//! Amount, moving at Attack and Release. Pure DSP, no CLAP dependency; the
//! parameter ranges both plugins publish live here so they cannot drift.

/// Duck Amount's range in dB (0 is off).
pub const AMOUNT_MAX_DB: f64 = 40.0;
pub const ATTACK_MIN_MS: f64 = 0.5;
pub const ATTACK_MAX_MS: f64 = 200.0;
pub const RELEASE_MIN_MS: f64 = 20.0;
pub const RELEASE_MAX_MS: f64 = 3000.0;

/// How long the ducking detector holds a peak before it starts to fall:
/// longer than half a 30 Hz period, so a bass waveform's own peaks don't
/// ripple the level between them.
const DUCK_DETECTOR_HOLD_MS: f32 = 15.0;
/// The detector's fall time constant once the hold runs out (~870 dB/s):
/// fast, so the user's Release alone sets how the reverb comes back.
const DUCK_DETECTOR_RELEASE_MS: f32 = 10.0;
/// The input level (peak dBFS) below which the wet is not ducked at all:
/// a room-noise / reverb-tail floor, "near silence".
const DUCK_FLOOR_DB: f32 = -50.0;
/// The input level from which the full Amount applies: around where a
/// normally gain-staged vocal or hi-hat peaks (-20..-6 dBFS), the
/// threshold the usual sidechain-compressor recipe sets for the same job.
const DUCK_FULL_DB: f32 = -20.0;
/// The gain is computed every this many samples (0.33 ms at 48 kHz) and
/// interpolated linearly between, so the log/exp run at control rate.
const DUCK_CONTROL_INTERVAL: u32 = 16;

/// How much of the Amount a detector level (dBFS) asks for: 0 at
/// `DUCK_FLOOR_DB`, 1 from `DUCK_FULL_DB`, a smoothstep in between, so the
/// duck deepens with the input level instead of switching at a threshold.
pub fn duck_depth_fraction(level_db: f32) -> f32 {
    let x = ((level_db - DUCK_FLOOR_DB) / (DUCK_FULL_DB - DUCK_FLOOR_DB)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The automatic ducker on the wet signal: a stereo-linked peak detector
/// on the dry input (instant attack, `DUCK_DETECTOR_HOLD_MS` hold, fast
/// fall) maps the input level to a target depth (`duck_depth_fraction`
/// of Amount), and the wet gain moves toward it linearly in dB: down at
/// Amount per Attack, back up at Amount per Release. So with a sudden
/// loud input the wet is fully down after Attack, and after the input
/// stops it is back at 100 % after Release (plus the detector's ~50 ms
/// fall). Peak, not RMS: an RMS window lags a hi-hat's 1 ms transient.
pub struct Ducker {
    hold_samples: u32,
    detector_fall: f32,
    level: f32,
    hold_left: u32,
    /// The current gain in dB, `<= 0`; exactly `0` when not ducking.
    gain_db: f32,
    /// The deepest `-gain_db` since the gain last stood at 0 dB.
    depth_reached: f32,
    /// Linear gain this sample, stepping by `step` toward `gain_end`.
    gain: f32,
    gain_end: f32,
    step: f32,
    countdown: u32,
}

/// One block's ducking settings, from the params.
#[derive(Clone, Copy)]
pub struct DuckSettings {
    /// How deep a loud input ducks the wet, in dB (`>= 0`; 0 is off).
    pub amount_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Ducker {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            hold_samples: (DUCK_DETECTOR_HOLD_MS * 0.001 * sample_rate) as u32,
            detector_fall: (-1.0 / (DUCK_DETECTOR_RELEASE_MS * 0.001 * sample_rate)).exp(),
            level: 0.0,
            hold_left: 0,
            gain_db: 0.0,
            depth_reached: 0.0,
            gain: 1.0,
            gain_end: 1.0,
            step: 0.0,
            countdown: 0,
        }
    }

    pub fn reset(&mut self) {
        self.level = 0.0;
        self.hold_left = 0;
        self.gain_db = 0.0;
        self.depth_reached = 0.0;
        self.gain = 1.0;
        self.gain_end = 1.0;
        self.step = 0.0;
        self.countdown = 0;
    }

    /// Feeds one dry input frame and returns this frame's wet gain:
    /// exactly `1.0` while nothing is ducked, so Amount 0 leaves the
    /// output bit-identical. `ms_to_ticks` converts a time in ms into
    /// control ticks at the running sample rate.
    pub fn next_gain(&mut self, in_l: f32, in_r: f32, s: DuckSettings, ms_to_ticks: f32) -> f32 {
        let peak = in_l.abs().max(in_r.abs());
        if peak >= self.level {
            self.level = peak;
            self.hold_left = self.hold_samples;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.level *= self.detector_fall;
        }

        if self.countdown == 0 {
            self.countdown = DUCK_CONTROL_INTERVAL;
            self.control_tick(s, ms_to_ticks);
        }
        self.countdown -= 1;
        self.gain += self.step;
        self.gain
    }

    fn control_tick(&mut self, s: DuckSettings, ms_to_ticks: f32) {
        // Start this stretch exactly where the last one aimed, so the
        // per-sample steps never accumulate drift.
        self.gain = self.gain_end;
        let amount = s.amount_db.max(0.0);
        let target = if amount > 0.0 {
            let level_db = 20.0 * self.level.max(1e-9).log10();
            -amount * duck_depth_fraction(level_db)
        } else {
            0.0
        };
        // Amount per Attack/Release, or the depth this duck reached if
        // Amount has been lowered since: back to 100 % within Release.
        let span = amount.max(self.depth_reached).max(1.0);
        if target < self.gain_db {
            let per_tick = span / (s.attack_ms * ms_to_ticks).max(1.0);
            self.gain_db = (self.gain_db - per_tick).max(target);
        } else if target > self.gain_db {
            let per_tick = span / (s.release_ms * ms_to_ticks).max(1.0);
            self.gain_db = (self.gain_db + per_tick).min(target);
        }
        self.depth_reached = if self.gain_db == 0.0 {
            0.0
        } else {
            self.depth_reached.max(-self.gain_db)
        };
        self.gain_end = if self.gain_db == 0.0 {
            1.0
        } else {
            10f32.powf(self.gain_db / 20.0)
        };
        self.step = (self.gain_end - self.gain) / DUCK_CONTROL_INTERVAL as f32;
    }

    /// Converts ms to control ticks at `sample_rate`.
    pub fn ms_to_ticks(sample_rate: f32) -> f32 {
        0.001 * sample_rate / DUCK_CONTROL_INTERVAL as f32
    }
}

#[cfg(test)]
mod tests;
