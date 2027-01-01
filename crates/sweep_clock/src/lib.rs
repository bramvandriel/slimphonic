//! The sweep clock a modulated-delay effect shares: a phase that chases its target instead of
//! stepping, and [`LogSweep`], the unit-free log-triangle sweep read once per cell on it, with the
//! [`Follower`] whose reading of the input's level gives each cell an `offset_oct` (Env).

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

/// How far Env 1 moves the sweep at a full-scale input, in octaves.
pub const ENV_REACH_OCT: f32 = 2.0;
/// The level that reads 0 on [`Follower`]'s scale (0 dBFS reads 1), -48 dBFS.
const FLOOR: f32 = 0.003_981_072;
const FOLLOWER_ATTACK_MS: f32 = 5.0;

/// The level of the input as a sweep reads it: the running peak of both channels, taken once
/// per [`CELL`] (its state kept across calls, so any block cut gives the same bits), rising with
/// a 5 ms time constant and falling with the release.
pub struct Follower {
    attack: f32,
    release: f32,
    level: f32,
    /// The largest `|sample|` since the last cell.
    peak: f32,
}

impl Follower {
    pub fn new(sample_rate: f32, release_ms: f32) -> Self {
        let cells_per_s = sample_rate / CELL as f32;
        Self {
            attack: smoothing::one_pole_coeff(FOLLOWER_ATTACK_MS, cells_per_s),
            release: smoothing::one_pole_coeff(release_ms, cells_per_s),
            level: FLOOR,
            peak: 0.0,
        }
    }

    pub fn set_release_ms(&mut self, release_ms: f32, cells_per_s: f32) {
        self.release = smoothing::one_pole_coeff(release_ms, cells_per_s);
    }

    /// One frame of both channels (a NaN is ignored; callers pass finite samples).
    pub fn push(&mut self, l: f32, r: f32) {
        self.peak = self.peak.max(l.abs()).max(r.abs());
    }

    /// Back to the floor, as after silence.
    pub fn reset(&mut self) {
        (self.level, self.peak) = (FLOOR, 0.0);
    }

    /// The cell's reading: 0 at -48 dBFS, 1 at 0 dBFS, linear in dB between.
    pub fn cell(&mut self) -> f32 {
        let coeff = if self.peak > self.level {
            self.attack
        } else {
            self.release
        };
        self.level = (self.peak + coeff * (self.level - self.peak)).max(FLOOR);
        self.peak = 0.0;
        1.0 + 20.0 * self.level.min(1.0).log10() / 48.0
    }
}

/// A triangle of a phase in cycles, -1 to 1.
fn triangle(cycles: f64) -> f32 {
    4.0 * ((cycles.rem_euclid(1.0) - 0.5).abs() as f32) - 1.0
}

/// The triangle of [`triangle`] with its fall (1 to -1) taking the fraction `skew` of the cycle;
/// 0.5 is exactly [`triangle`].
fn skewed(cycles: f64, skew: f32) -> f32 {
    if skew == 0.5 {
        return triangle(cycles);
    }
    let (p, s) = (cycles.rem_euclid(1.0) as f32, skew);
    if p < s {
        1.0 - 2.0 * p / s
    } else {
        2.0 * (p - s) / (1.0 - s) - 1.0
    }
}

/// One cell of a [`LogSweep`]: the glided Depth, the swing's scale and the two channels' triangles.
pub struct Cell {
    pub depth: f32,
    /// `min(1, 2 Hz / rate)`: the swing shrinks above 2 Hz.
    pub scale: f32,
    pub tri: [f32; 2],
    /// Env x the follower's reading x [`ENV_REACH_OCT`]: how far the level pushes the sweep up,
    /// in octaves (negative: down). Exactly 0 while Env is 0.
    pub offset_oct: f32,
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
    /// How much of the cycle the fall takes ([`skewed`]); 0.5 until [`Self::set_skew`].
    skew: OnePoleSmoother,
    /// Env in -1..1, glided like Depth, and the input's level.
    env: OnePoleSmoother,
    follower: Follower,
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
    pub fn new(
        sample_rate: f32,
        glide_ms: f32,
        (depth, width, rate_hz): (f32, f32, f32),
        (env, release_ms): (f32, f32),
    ) -> Self {
        let glide = |v: f32| OnePoleSmoother::new(v, glide_ms, sample_rate / CELL as f32);
        Self {
            sample_rate,
            rate_hz,
            depth: glide(depth),
            width: glide(width),
            scale: glide((2.0 / rate_hz).min(1.0)),
            skew: glide(0.5),
            env: glide(env),
            follower: Follower::new(sample_rate, release_ms),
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
    pub fn set(&mut self, (depth, width, rate_hz): (f32, f32, f32), (env, release_ms): (f32, f32)) {
        self.rate_hz = rate_hz;
        self.follower
            .set_release_ms(release_ms, self.sample_rate / CELL as f32);
        if !self.started {
            self.scale.snap((2.0 / rate_hz).min(1.0));
        }
        for (sm, v) in [
            (&mut self.depth, depth),
            (&mut self.width, width),
            (&mut self.env, env),
        ] {
            if self.started {
                sm.set_target(v)
            } else {
                sm.snap(v)
            }
        }
    }

    /// The fraction of the cycle the fall takes, 0.5 is the plain triangle; glides.
    pub fn set_skew(&mut self, skew: f32) {
        if self.started {
            self.skew.set_target(skew)
        } else {
            self.skew.snap(skew)
        }
    }

    /// Follows `clock` from the first frame rendered next (the caller sets it at a cell start:
    /// [`Self::frames_to_next_cell`] is [`CELL`]), or free-runs again from the phase reached.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        let lead = self.lead() as f64;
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

    /// One frame of the input, for Env's follower.
    pub fn push(&mut self, l: f32, r: f32) {
        self.follower.push(l, r);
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
        let moved = frames.saturating_sub(self.lead() as u64);
        let rate = self.clock.map_or(self.rate_hz, |l| l.rate_hz);
        if let Some(line) = self.clock.as_mut() {
            line.advance(moved);
        }
        self.phase =
            (self.phase + rate as f64 * moved as f64 / self.sample_rate as f64).rem_euclid(1.0);
        for sm in [
            &mut self.depth,
            &mut self.width,
            &mut self.scale,
            &mut self.skew,
            &mut self.env,
        ] {
            sm.snap(sm.target());
        }
        self.follower.reset();
        self.primed = false;
        self.pos = 0;
    }

    /// Frames the phase stands ahead of the delay: `2 * CELL - pos` once primed, as two cells are
    /// read in advance.
    fn lead(&self) -> u32 {
        if self.primed {
            2 * CELL - self.pos
        } else {
            0
        }
    }

    fn read_cell(&mut self) -> Cell {
        let sr = self.sample_rate;
        let rate = self.clock.map_or(self.rate_hz, |l| l.rate_hz);
        self.scale.set_target((2.0 / rate).min(1.0));
        let (depth, width, scale) = (self.depth.tick(), self.width.tick(), self.scale.tick());
        let skew = self.skew.tick_arriving();
        let tri = [self.phase, self.phase + 0.5 * width as f64].map(|c| skewed(c, skew));
        self.phase = match self.clock.as_mut() {
            Some(line) => line.chase(self.phase),
            None => (self.phase + rate as f64 * CELL as f64 / sr as f64).rem_euclid(1.0),
        };
        self.pos = 0;
        let offset_oct = self.env.tick_arriving() * self.follower.cell() * ENV_REACH_OCT;
        Cell {
            depth,
            scale,
            tri,
            offset_oct,
        }
    }
}

/// A feedback loop's clip for a modulated-delay effect: the cubic `x - 4/27 x^3` (unity gain at
/// 0, flat at its ceiling 1 from 1.5 on), morphed by `b` into the same clip after `drive` (and
/// divided by it again). A raw cubic, no ADAA (the exception to `plugins/CLAUDE.md`): ADAA's
/// half-sample memory would detune the comb or the notches, and the loop is solved in closed form.
pub fn loop_clip(y: f32, b: f32, drive: f32) -> f32 {
    let sat = |x: f32| {
        let x = x.clamp(-1.5, 1.5);
        x - x * x * x * (4.0 / 27.0)
    };
    let clip = sat(y);
    if b == 0.0 {
        return clip;
    }
    clip + b * (sat(drive * y) / drive - clip)
}

#[cfg(test)]
mod tests;
