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
/// How fast Precise's applied correction may change, in cents per second, from Glide 10 ms up.
/// Overlapping blocks (85 ms each) cannot stay coherent across a faster change: they partly
/// cancel. Below Glide 10 ms the limit fades out as `1200 / snap` (see `Correction::step`) and
/// at Glide 0 there is none (Bram 2026-11-28: full robotic, the level dips on high notes with
/// vibrato). A semitone takes 83 ms at the limit.
pub const PRECISE_MAX_CENTS_PER_S: f32 = 1200.0;
/// Fast has no limit on its rate.
pub const FAST_MAX_CENTS_PER_S: f32 = f32::INFINITY;

/// Pitch classes, bit 0 = C.
pub const ALL_NOTES: u16 = 0xFFF;

/// The vibrato / slow split: the pitch's centre is the deviation low-passed at this rate.
const SLOW_HZ: f32 = 3.0;
/// The kept wobble (the sung vibrato) is limited to this around the centre, in cents.
const WOBBLE_LIMIT: f32 = 100.0;
/// Hold's dead zone at 100 %, in cents.
const MAX_DEAD_ZONE_CENTS: f32 = 25.0;
/// Below this Glide the glide crossfades to an exact snap (all of it at 0).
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
/// After a moved note change the centre follows `ARRIVAL_RATE` times as fast for `ARRIVAL_S`,
/// unless the voice arrives inside Hold's dead zone (nothing to correct there). Ending it
/// when the pitch stops moving was measured and loses: a settled arrival then took 80-100 ms
/// instead of 25-30, and a sung vibrato never reads as still, so the sung line's figures did
/// not move.
const ARRIVAL_S: f32 = 0.15;
const ARRIVAL_RATE: f32 = 5.0;
/// The longest step of time one estimate may advance the smoothing (a stalled stamp
/// must not leap the state).
const MAX_STEP_S: f32 = 0.05;

/// The tracker's upper edge is 1060 Hz and a vibrato of a semitone either way swings a voice
/// 6 % around its centre, so a voice that sits in the edge's reach flips voiced and unvoiced
/// there. The correction is therefore faded out from `HIGH_FADE_FROM_HZ` (G#5) to nothing at
/// `HIGH_FADE_TO_HZ` (A#5), well under the edge, and above `HIGH_ZONE_ENTER_HZ` the voice is
/// handed over to the untouched signal until it comes back under `HIGH_ZONE_LEAVE_HZ`: the
/// gap between the two is wider than a vibrato, so the hand-over does not chatter.
pub const HIGH_FADE_FROM_HZ: f32 = 830.0;
pub const HIGH_FADE_TO_HZ: f32 = 940.0;
pub const HIGH_ZONE_ENTER_HZ: f32 = 950.0;
pub const HIGH_ZONE_LEAVE_HZ: f32 = 900.0;

/// What a correction reads from the parameters, taken once per chunk.
#[derive(Clone, Copy, Debug)]
pub struct CorrectionParams {
    /// The set of notes to pull to (bit 0 = C), already masked to 12 bits.
    pub notes: u16,
    pub glide_ms: f32,
    /// Amount, Humanize, Vibrato and Hold as 0..=1.
    pub amount: f32,
    pub humanize: f32,
    pub vibrato: f32,
    pub hold: f32,
}

impl CorrectionParams {
    /// From the parameters' own units (ms and percent); a non-finite value is the knob at 0
    /// (Glide, Amount, Humanize, Hold) or at 100 (the vibrato kept).
    pub fn new(
        notes: u32,
        glide_ms: f32,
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
            glide_ms: if glide_ms.is_finite() {
                glide_ms.clamp(0.0, 400.0)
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
    /// Seconds left of the quick centre after a moved note change.
    arriving_s: f32,
    /// The last value returned, the start of the next step's slew.
    out: f32,
}

/// 0 at `lo` and below, 1 at `hi` and above, smooth between; a step at `lo` when `hi <= lo`.
fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    if hi <= lo {
        return f32::from(x > lo);
    }
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The share of the correction that is kept at the heard pitch `f0_hz`: 1 up to
/// `HIGH_FADE_FROM_HZ`, 0 from `HIGH_FADE_TO_HZ`.
pub fn high_fade(f0_hz: f32) -> f32 {
    1.0 - smoothstep(HIGH_FADE_FROM_HZ, HIGH_FADE_TO_HZ, f0_hz)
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
    /// Mode's clamp), and moving at most `max_cents_per_s` (an infinite one is no limit; a
    /// note's first estimate starts from 0). 0 without a note.
    pub fn step(
        &mut self,
        frame: u64,
        sample_rate: f32,
        followed: &Followed,
        params: &CorrectionParams,
        max_cents: f32,
        max_cents_per_s: f32,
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
        // A note's first estimate advances no time: `last_frame` is from before the gap, and a
        // capped dt would glide most of the way at once whatever Glide says.
        let dt = if self.active {
            (frame.saturating_sub(self.last_frame) as f32 / sample_rate).clamp(0.0, MAX_STEP_S)
        } else {
            0.0
        };
        self.last_frame = frame;

        if !self.active {
            *self = Self {
                active: true,
                last_frame: frame,
                last_note: note,
                slow: d,
                glide: 0.0,
                held_s: 0.0,
                arriving_s: 0.0,
                out: 0.0,
            };
        } else {
            if followed.note_changed && note != self.last_note {
                // d in the old note's frame is d + step; the centre follows the target's
                // step (a MIDI note changing under a steady voice) unless the voice itself
                // moved, when the centre is where the singer arrived, `d` on the new note
                // (40 cents flat is corrected over Glide from the start).
                let step = (note - self.last_note) as f32 * 100.0;
                let moved = (d + step - self.slow).abs() > MOVED_CENTS;
                self.slow = if moved { d } else { self.slow - step };
                self.held_s = 0.0;
                let arrived_off_zone = d.abs() > params.dead_zone_cents();
                self.arriving_s = if moved && arrived_off_zone {
                    ARRIVAL_S
                } else {
                    0.0
                };
                self.last_note = note;
            }
            self.held_s += dt;
            // Just after the voice moved, the centre follows quickly: the singer is still
            // arriving, and a 3 Hz centre left at the arrival's first estimate would lag it.
            let rate = if self.arriving_s > 0.0 {
                SLOW_HZ * ARRIVAL_RATE
            } else {
                SLOW_HZ
            };
            self.arriving_s = (self.arriving_s - dt).max(0.0);
            self.slow += (d - self.slow) * (1.0 - (-std::f32::consts::TAU * rate * dt).exp());
        }

        let wobble = (d - self.slow).clamp(-WOBBLE_LIMIT, WOBBLE_LIMIT);
        // Hold's dead zone has a soft knee: nothing inside it, all of it from twice its width,
        // so a centre hovering at the edge does not step the correction.
        let zone = params.dead_zone_cents();
        let error = -self.slow * smoothstep(zone, 2.0 * zone, self.slow.abs());
        // 95 % of the way in Glide is a time constant of a third of it.
        let ramp = ((self.held_s - HUMANIZE_AFTER_S) / HUMANIZE_RAMP_S).clamp(0.0, 1.0);
        let tau = params.glide_ms / 3000.0 * (1.0 + HUMANIZE_EXTRA * params.humanize * ramp);
        // Clamped here too: a glide wound up past what the output can apply would delay the
        // release by the time it takes to unwind.
        self.glide = if tau > 1e-6 {
            self.glide + (error - self.glide) * (1.0 - (-dt / tau).exp())
        } else {
            error
        }
        .clamp(-max_cents, max_cents);

        let smooth = self.glide + (params.vibrato - 1.0) * wobble;
        let snap = (params.glide_ms / SNAP_BELOW_MS).clamp(0.0, 1.0);
        let applied = params.amount * (snap * smooth - (1.0 - snap) * d);
        let applied = if applied.is_finite() {
            applied.clamp(-max_cents, max_cents)
        } else {
            0.0
        };
        // The slew limits the correction itself; the engine's high-zone fade then scales it
        // at the voice's own pace.
        // The limit fades out with the hard-tune blend: `limit / snap` is `limit` at snap 1 and
        // infinite at 0 (an infinite limit is none), so no knob position switches it.
        let limit = max_cents_per_s / snap;
        self.out = if limit.is_finite() {
            let step = limit * dt;
            self.out + (applied - self.out).clamp(-step, step)
        } else {
            applied
        };
        self.out
    }
}
