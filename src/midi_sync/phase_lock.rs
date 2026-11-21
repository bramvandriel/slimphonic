//! The phase lock of "Follow MIDI clock": a controller that turns the phase error between the
//! clock's song position and the one we play (both at the same tick's time) into a small tempo
//! trim, so a follower stays on the sender's beat over minutes instead of drifting by the
//! tempo estimate's dead band. Pure arithmetic: the session feeds it the error once per tick
//! (`SlimphonicApp::steer_phase`) and applies the trim to the follow tempo map.
//!
//! The error is smoothed (the MIDI arrival jitter of a tick is about a millisecond, the lock
//! works in tenths of one), then a proportional-integral law with a gain that grows with the
//! error: small errors get a gentle push (so the trim barely wobbles in steady state), a
//! few milliseconds get a firm one (so they close in seconds). The trim is clamped to
//! [`MAX_TRIM`] and the integral stops while it is clamped. An error past [`REANCHOR_SECS`]
//! is not chased: the caller shifts the transport by it once and the lock waits out
//! [`HOLDOFF_SECS`] before it can ask again.
//!
//! The lock compares phase within a beat ([`wrap_beat_phase`]), not song position: our loop
//! wrapping, a local seek by whole beats or a sender at another bar are invisible to it.
//! Absolute position is only ever set by Start, Continue and Song Position.

/// How long the error average is, in seconds.
const SMOOTH_SECS: f64 = 0.5;
/// Proportional gain (trim per second of error) for a vanishing error.
const KP: f64 = 0.05;
/// Integral gain (trim per second of error and per second).
const KI: f64 = 0.01;
/// The proportional gain doubles at this much error: 0.4 ms, so a 5 ms error is pushed 13
/// times harder than a 0.1 ms one.
const GAIN_KNEE_SECS: f64 = 0.0004;
/// The most the trim may change the tempo, either way: 0.5 %.
pub(crate) const MAX_TRIM: f64 = 0.005;
/// A smoothed error past this is a jump (a sender that moved, a missed start), not drift.
pub(crate) const REANCHOR_SECS: f64 = 0.05;

/// [`REANCHOR_SECS`], capped at a quarter of a beat (`beat_secs` long) so it stays well inside
/// the half beat the phase wraps at; only a tempo past 300 BPM is capped.
pub(crate) fn reanchor_limit_secs(beat_secs: f64) -> f64 {
    REANCHOR_SECS.min(beat_secs / 4.0)
}

/// `error_beats` brought into (-0.5, +0.5]: the phase difference within one quarter note.
pub(crate) fn wrap_beat_phase(error_beats: f64) -> f64 {
    wrap_phase(error_beats, 1.0)
}

/// `error_beats` brought into (-period / 2, +period / 2]: the phase difference within `period`
/// beats (a quantum, for Link's first comparison with peers).
pub(crate) fn wrap_phase(error_beats: f64, period: f64) -> f64 {
    let wrapped = error_beats - period * (error_beats / period).round();
    if wrapped <= -period / 2.0 {
        wrapped + period
    } else {
        wrapped
    }
}
/// After a re-anchor the lock sits still this long, whatever the error says.
const HOLDOFF_SECS: f64 = 1.0;

#[derive(Debug, Default)]
pub(crate) struct PhaseLock {
    smoothed: Option<f64>,
    integral: f64,
    trim: f64,
    holdoff_secs: f64,
}

impl PhaseLock {
    /// The tempo trim to apply: the follow tempo times `1 + trim`.
    pub(crate) fn trim(&self) -> f64 {
        self.trim
    }

    /// Forgets everything: a new reference (Start, Continue, Song Position), a Stop, a lost
    /// clock. The trim is 0 again.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Starts the average over: the raw error jumped, so the old average says nothing.
    pub(crate) fn forget_smoothing(&mut self) {
        self.smoothed = None;
    }

    /// One tick's phase error in seconds (clock position minus our heard position: positive
    /// when we are behind), `dt_secs` after the previous one. Returns whether the smoothed
    /// error passed `reanchor_secs` (`reanchor_limit_secs`): a jump the caller must shift the
    /// transport by; the lock has reset itself then.
    pub(crate) fn update(&mut self, error_secs: f64, dt_secs: f64, reanchor_secs: f64) -> bool {
        if self.holdoff_secs > 0.0 {
            self.holdoff_secs -= dt_secs;
            return false;
        }
        let smoothed = match self.smoothed {
            None => error_secs,
            Some(s) => s + (1.0 - (-dt_secs / SMOOTH_SECS).exp()) * (error_secs - s),
        };
        if smoothed.abs() > reanchor_secs {
            self.reset();
            self.holdoff_secs = HOLDOFF_SECS;
            return true;
        }
        self.smoothed = Some(smoothed);
        let step = KI * smoothed * dt_secs;
        let gain = KP * (1.0 + smoothed.abs() / GAIN_KNEE_SECS);
        let wanted = gain * smoothed + self.integral + step;
        self.trim = wanted.clamp(-MAX_TRIM, MAX_TRIM);
        // Anti-windup: the integral only learns while the trim is not clamped.
        if self.trim == wanted {
            self.integral = (self.integral + step).clamp(-MAX_TRIM, MAX_TRIM);
        }
        false
    }
}

/// The session's bookkeeping around one [`PhaseLock`] while a clock is followed.
#[derive(Debug, Default)]
pub(crate) struct FollowPhase {
    pub(crate) lock: PhaseLock,
    /// The clock's song position, in beats, at its first tick after the latest reference
    /// (Start 0, Song Position its own, Continue where the playhead resumed).
    pub(crate) reference_beats: f64,
    /// How many references the session applied; the MIDI thread's stamp must agree
    /// (`FollowShared::tick_stamp`).
    pub(crate) references_applied: u64,
    /// The position (beats) of a Song Position no Start, Continue or Stop has used yet: the
    /// next Continue resumes from it. While it waits, the lock has no reference to compare.
    pub(crate) pending_position: Option<f32>,
    /// The tick the lock last looked at, so each tick steers once.
    pub(crate) last_tick_ns: u64,
    /// When (`ui_time`) the trim last reached the tempo map.
    pub(crate) trim_applied_at: f64,
    /// The previous tick's wrapped error in beats, to tell a jump of the raw error.
    pub(crate) last_error_beats: Option<f64>,
    /// How many times the transport was shifted by a jump.
    #[cfg(test)]
    pub(crate) reanchors: u32,
}

#[cfg(test)]
mod tests;
