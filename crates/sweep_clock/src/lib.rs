//! The sweep clock a modulated-delay effect shares: a phase that chases its target instead of stepping.

/// Frames per cell: the LFOs are read once per cell and the delay moves in a straight line between.
pub const CELL: u32 = 16;

/// The range a sweep's rate is clamped to, in Hz, whether it free-runs or follows a [`Clock`]. A
/// synced plugin that is stopped free-runs at its division's rate, which can pass 10 Hz.
pub const CLOCK_RATE_RANGE: (f32, f32) = (0.01, 40.0);

/// The sweep's phase as an external tempo clock gives it, for any modulated-delay effect: at the
/// first frame of the frames rendered next, and its rate. The effect's `set_clock` takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// Cycles of the LFO at that frame (any value; its fraction counts).
    pub cycles: f64,
    pub cycles_per_frame: f64,
}

/// How far a cell's phase step may stray from the clock's own while a difference is chased:
/// 25 % either way, so half a cycle takes two cycles of the LFO.
const CHASE_SLACK: f64 = 0.25;

/// A [`Clock`] as the sweep follows it, from the cell it applies to.
#[derive(Clone, Copy)]
pub struct ClockLine {
    /// The clock's phase for the cell the sweep's `phase` stands for, in 0..1.
    pub next: f64,
    per_cell: f64,
    pub rate_hz: f32,
}

impl ClockLine {
    /// `lead` frames after the clock's first frame; a clock that is not a finite, forward line
    /// is none.
    pub fn new(c: Clock, sample_rate: f32, lead: f64) -> Option<Self> {
        let rate = c.cycles_per_frame * sample_rate as f64;
        if !(c.cycles.is_finite() && rate.is_finite() && rate > 0.0) {
            return None;
        }
        let rate = rate.clamp(CLOCK_RATE_RANGE.0 as f64, CLOCK_RATE_RANGE.1 as f64);
        let per_frame = rate / sample_rate as f64;
        Some(Self {
            next: (c.cycles + per_frame * lead).rem_euclid(1.0),
            per_cell: per_frame * CELL as f64,
            rate_hz: rate as f32,
        })
    }

    /// The clock's difference from `phase`, the shortest way round: -0.5 to 0.5.
    fn error(&self, phase: f64) -> f64 {
        (self.next - phase + 0.5).rem_euclid(1.0) - 0.5
    }

    /// The phase of the cell after the one at `phase`: the clock's when it can reach it, else
    /// the most the chase allows towards it. The first reading after a jump is the only one that
    /// can be far off, and it is never stepped to.
    pub fn chase(&mut self, phase: f64) -> f64 {
        self.next = (self.next + self.per_cell).rem_euclid(1.0);
        let err = self.error(phase + self.per_cell);
        let slack = CHASE_SLACK * self.per_cell;
        if err.abs() <= slack {
            self.next
        } else {
            (phase + self.per_cell + err.clamp(-slack, slack)).rem_euclid(1.0)
        }
    }

    pub fn advance(&mut self, frames: u64) {
        self.next = (self.next + self.per_cell / CELL as f64 * frames as f64).rem_euclid(1.0);
    }
}
