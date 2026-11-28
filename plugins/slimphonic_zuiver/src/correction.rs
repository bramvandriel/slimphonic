//! What the shifter is asked for at each estimate: the ratio that moves the heard pitch
//! toward its target note (plan 2.5, steps 3-7). The note choice itself, with Hold's
//! hysteresis, is `pitch_detect::Follow`; this is the glide, the kept vibrato, Amount, the
//! clamp and the ratio, as one small state per voice stepped once per estimate.
//!
//! Every time constant runs in seconds from the estimates' own frame stamps (they are not
//! evenly spaced), so the result is the same at every sample rate and, the stamps being
//! independent of the host's block cuts, at every block size.

use pitch_detect::Followed;

/// The correction the ratio is limited to in Fast, in cents each way (plan D-L).
pub const FAST_MAX_CENTS: f32 = 400.0;
/// Precise has no clamp of its own; its shifter holds the ratio to its range.
pub const PRECISE_MAX_CENTS: f32 = 2400.0;

/// Pitch classes, bit 0 = C.
pub const ALL_NOTES: u16 = 0xFFF;

/// The vibrato / slow split: the pitch's centre is the deviation low-passed at this rate.
const SLOW_HZ: f32 = 3.0;
/// The kept wobble (the sung vibrato) is limited to this around the centre, in cents.
const WOBBLE_LIMIT: f32 = 100.0;
/// Hold's dead zone at 100 %, in cents.
const MAX_DEAD_ZONE_CENTS: f32 = 25.0;
/// Below this Speed the glide crossfades to an exact snap (all of it at 0).
const SNAP_BELOW_MS: f32 = 10.0;
/// Humanize: past this long on one note the glide slows, over the next `HUMANIZE_RAMP_S`,
/// by up to `1 + HUMANIZE_EXTRA` (x4) at 100 %.
const HUMANIZE_AFTER_S: f32 = 0.15;
const HUMANIZE_RAMP_S: f32 = 0.15;
const HUMANIZE_EXTRA: f32 = 3.0;
/// At a note change the voice has moved, rather than the target under it, when its
/// deviation from the old note's centre is more than a vibrato's: the new centre is then
/// the new note itself (a singer arrives on it) instead of the old centre carried over.
const MOVED_CENTS: f32 = 60.0;
/// The longest step of time one estimate may advance the smoothing (a stalled stamp
/// must not leap the state).
const MAX_STEP_S: f32 = 0.05;

/// What a correction reads from the parameters, taken once per chunk.
#[derive(Clone, Copy, Debug)]
pub struct CorrectionParams {
    /// The set of notes to pull to (bit 0 = C), already masked to 12 bits.
    pub notes: u16,
    pub speed_ms: f32,
    /// Amount, Humanize, Vibrato and Hold as 0..=1.
    pub amount: f32,
    pub humanize: f32,
    pub vibrato: f32,
    pub hold: f32,
}

impl CorrectionParams {
    /// From the parameters' own units (ms and percent); a non-finite value is the knob at 0
    /// (Speed, Amount, Humanize, Hold) or at its default (Vibrato 100).
    pub fn new(
        notes: u32,
        speed_ms: f32,
        amount_pct: f32,
        humanize_pct: f32,
        vibrato_pct: f32,
        hold_pct: f32,
    ) -> Self {
        let share = |pct: f32, default: f32| {
            if pct.is_finite() {
                (pct / 100.0).clamp(0.0, 1.0)
            } else {
                default
            }
        };
        Self {
            notes: (notes & u32::from(ALL_NOTES)) as u16,
            speed_ms: if speed_ms.is_finite() {
                speed_ms.clamp(0.0, 400.0)
            } else {
                0.0
            },
            amount: share(amount_pct, 0.0),
            humanize: share(humanize_pct, 0.0),
            vibrato: share(vibrato_pct, 1.0),
            hold: share(hold_pct, 0.0),
        }
    }

    /// The dead zone in cents: a centre this near its note is left alone.
    pub fn dead_zone_cents(&self) -> f32 {
        self.hold * MAX_DEAD_ZONE_CENTS
    }
}

/// One voice's smoothing state; back to `Default` when voicing ends.
#[derive(Clone, Copy, Debug, Default)]
pub struct Correction {
    active: bool,
    last_frame: u64,
    last_note: i32,
    /// The deviation from the note, low-passed: the sung centre.
    slow: f32,
    /// The glide: how far the output has moved the pitch, toward `-slow`.
    glide: f32,
    held_s: f32,
}

/// The shifter's ratio for `cents` of correction.
pub fn ratio_of(cents: f32) -> f32 {
    2f32.powf(cents / 1200.0)
}

impl Correction {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The correction in cents (to add to the heard pitch) for the estimate stamped `frame`
    /// that [`pitch_detect::Follow`] gave `followed`, limited to `max_cents` each way (the
    /// Mode's clamp). 0 without a note.
    pub fn step(
        &mut self,
        frame: u64,
        sample_rate: f32,
        followed: &Followed,
        params: &CorrectionParams,
        max_cents: f32,
    ) -> f32 {
        let Some(note) = followed.current_note else {
            self.reset();
            return 0.0;
        };
        let d = followed.cents_from_note.clamp(-1200.0, 1200.0);
        if !d.is_finite() {
            self.reset();
            return 0.0;
        }
        let dt =
            (frame.saturating_sub(self.last_frame) as f32 / sample_rate).clamp(0.0, MAX_STEP_S);
        self.last_frame = frame;

        if !self.active {
            *self = Self {
                active: true,
                last_frame: frame,
                last_note: note,
                slow: d,
                glide: 0.0,
                held_s: 0.0,
            };
        } else {
            if followed.note_changed && note != self.last_note {
                // d in the old note's frame is d + step; the centre follows the target's
                // step (a MIDI note changing under a steady voice) unless the voice itself
                // moved, when it is taken to arrive centred on the new note.
                let step = (note - self.last_note) as f32 * 100.0;
                let moved = (d + step - self.slow).abs() > MOVED_CENTS;
                self.slow = if moved { 0.0 } else { self.slow - step };
                self.held_s = 0.0;
                self.last_note = note;
            }
            self.held_s += dt;
            self.slow += (d - self.slow) * (1.0 - (-std::f32::consts::TAU * SLOW_HZ * dt).exp());
        }

        let wobble = (d - self.slow).clamp(-WOBBLE_LIMIT, WOBBLE_LIMIT);
        let error = if self.slow.abs() <= params.dead_zone_cents() {
            0.0
        } else {
            -self.slow
        };
        // 95 % of the way in Speed is a time constant of a third of it.
        let ramp = ((self.held_s - HUMANIZE_AFTER_S) / HUMANIZE_RAMP_S).clamp(0.0, 1.0);
        let tau = params.speed_ms / 3000.0 * (1.0 + HUMANIZE_EXTRA * params.humanize * ramp);
        self.glide = if tau > 1e-6 {
            self.glide + (error - self.glide) * (1.0 - (-dt / tau).exp())
        } else {
            error
        };

        let smooth = self.glide + (params.vibrato - 1.0) * wobble;
        let snap = (params.speed_ms / SNAP_BELOW_MS).clamp(0.0, 1.0);
        let applied = params.amount * (snap * smooth - (1.0 - snap) * d);
        if applied.is_finite() {
            applied.clamp(-max_cents, max_cents)
        } else {
            0.0
        }
    }
}
