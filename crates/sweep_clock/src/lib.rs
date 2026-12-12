//! The sweep clock a modulated-delay effect shares: a phase that chases its target instead of stepping.

use smoothing::OnePoleSmoother;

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

/// A triangle of a phase in cycles, -1 to 1.
fn triangle(cycles: f64) -> f32 {
    4.0 * ((cycles.rem_euclid(1.0) - 0.5).abs() as f32) - 1.0
}

/// One cell of a [`LogSweep`]: the glided Depth, the swing's scale and the two channels' triangles.
pub struct Cell {
    pub depth: f32,
    /// `min(1, 2 Hz / rate)`: the swing shrinks above 2 Hz.
    pub scale: f32,
    pub tri: [f32; 2],
}

/// The unit-free part of a swept delay: a phase (free-running or chasing a [`Clock`]) read once
/// per [`CELL`] as two triangles, with Depth, Width and the 2 Hz scale glided in cells, so a
/// block cut anywhere gives the same bits. The caller maps a [`Cell`] to its own units.
pub struct LogSweep {
    sample_rate: f32,
    rate_hz: f32,
    depth: OnePoleSmoother,
    width: OnePoleSmoother,
    scale: OnePoleSmoother,
    /// The phase in cycles the next cell reads.
    phase: f64,
    clock: Option<ClockLine>,
    /// A cell has been read: a `set` glides instead of snapping.
    started: bool,
    /// Two cells are read ahead of the frames rendered.
    primed: bool,
    pos: u32,
}

impl LogSweep {
    pub fn new(sample_rate: f32, glide_ms: f32, depth: f32, width: f32, rate_hz: f32) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, glide_ms, sample_rate / CELL as f32);
        Self {
            sample_rate,
            rate_hz,
            depth: glide(depth),
            width: glide(width),
            scale: glide((2.0 / rate_hz).min(1.0)),
            phase: 0.0,
            clock: None,
            started: false,
            primed: false,
            pos: 0,
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn primed(&self) -> bool {
        self.primed
    }

    /// Before the first cell is read a change just sets the value; later it glides.
    pub fn set(&mut self, depth: f32, width: f32, rate_hz: f32) {
        self.rate_hz = rate_hz;
        for (sm, v) in [(&mut self.depth, depth), (&mut self.width, width)] {
            if self.started {
                sm.set_target(v)
            } else {
                sm.snap(v)
            }
        }
    }

    /// Follows `clock` from the first frame rendered next (the caller sets it at a cell start:
    /// [`Self::frames_to_next_cell`] is [`CELL`]), or free-runs again from the phase reached.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        // The phase stands `2 * CELL - pos` frames ahead of the delay once primed.
        let lead = if self.primed {
            (2 * CELL - self.pos) as f64
        } else {
            0.0
        };
        self.clock = clock.and_then(|c| ClockLine::new(c, self.sample_rate, lead));
        if let (Some(line), false) = (&self.clock, self.started) {
            self.phase = line.next;
        }
    }

    pub fn frames_to_next_cell(&self) -> u32 {
        CELL - self.pos
    }

    /// Frames since the cell the delay stands in began.
    pub fn pos(&self) -> u32 {
        self.pos
    }

    /// The first two cells, read ahead, when this call primed the sweep.
    pub fn ensure_primed(&mut self) -> Option<[Cell; 2]> {
        if self.primed {
            return None;
        }
        let cells = [self.read_cell(), self.read_cell()];
        self.primed = true;
        self.started = true;
        Some(cells)
    }

    /// Moves one frame on; the next cell when one starts.
    pub fn tick(&mut self) -> Option<Cell> {
        self.pos += 1;
        (self.pos >= CELL).then(|| self.read_cell())
    }

    /// Moves `frames` on in one step: the phase jumps and every glide in flight stands on its
    /// target. The next `ensure_primed` reads cells again.
    pub fn jump(&mut self, frames: u64) {
        // The phase stands ahead of the delay by the cells read in advance.
        let lead = if self.primed {
            2 * CELL as u64 - self.pos as u64
        } else {
            0
        };
        let moved = frames.saturating_sub(lead);
        let rate = self.clock.map_or(self.rate_hz, |l| l.rate_hz);
        if let Some(line) = self.clock.as_mut() {
            line.advance(moved);
        }
        self.phase =
            (self.phase + rate as f64 * moved as f64 / self.sample_rate as f64).rem_euclid(1.0);
        for sm in [&mut self.depth, &mut self.width, &mut self.scale] {
            sm.snap(sm.target());
        }
        self.primed = false;
        self.pos = 0;
    }

    fn read_cell(&mut self) -> Cell {
        let sr = self.sample_rate;
        let rate = self.clock.map_or(self.rate_hz, |l| l.rate_hz);
        self.scale.set_target((2.0 / rate).min(1.0));
        let (depth, width, scale) = (self.depth.tick(), self.width.tick(), self.scale.tick());
        let tri = [self.phase, self.phase + 0.5 * width as f64].map(triangle);
        self.phase = match self.clock.as_mut() {
            Some(line) => line.chase(self.phase),
            None => (self.phase + rate as f64 * CELL as f64 / sr as f64).rem_euclid(1.0),
        };
        self.pos = 0;
        Cell { depth, scale, tri }
    }
}
