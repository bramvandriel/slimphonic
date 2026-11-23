//! Width (0..1.3): the grand's stereo image and the electric's key-position spread, and the
//! smoothing that moves it without a zipper.
//!
//! Grand (a stereo set): Width is the M/S side gain (0 mono, 1 the recording as it is, 1.3 a
//! little beyond) and, from 0.5 up, the amount of the unison voices (`unison.rs`), 0 at 0.5 and
//! 1 at 1.3. Electric (a mono set): each voice is panned by its key's position and Width scales
//! the spread, 0 centred (the mono set as recorded). The bank's own spread follows up to 1.
//!
//! A change of Width is a one-pole glide whose steps sit on the absolute grid
//! (`GRID`), the voices and the side gain ramp linearly across each cell, so a block cut
//! anywhere renders the same samples.

use crate::grid::GRID;

/// Width's range.
pub const MAX: f64 = 1.3;
/// Where the unison is off and where it is at full amount.
const UNISON_OFF_AT: f32 = 0.5;
const UNISON_FULL_AT: f32 = MAX as f32;
/// The glide's time constant.
pub const SMOOTH_SECS: f64 = 0.02;
/// How far of the stereo field a mono set's lowest and highest key sit from the centre at
/// Width 1 (1 would be hard left and right).
const SPREAD: f32 = 0.8;
/// The keys of an 88-key piano, for the pan position.
const LOWEST_KEY: f32 = 21.0;
const KEY_SPAN: f32 = 87.0;

/// The unison's share of its full level at `width`.
pub(crate) fn unison_amount(width: f32) -> f32 {
    ((width - UNISON_OFF_AT) / (UNISON_FULL_AT - UNISON_OFF_AT)).clamp(0.0, 1.0)
}

/// The position of `key` across the field, -0.5 (lowest) ..= 0.5 (highest) of an 88-key piano.
pub(crate) fn key_position(key: u8) -> f32 {
    ((f32::from(key) - LOWEST_KEY) / KEY_SPAN).clamp(0.0, 1.0) - 0.5
}

/// The left and right factors of a voice at `x` (`key_position`) with the spread scaled by
/// `width`: constant power, 1 and 1 at the centre. Exactly (1, 1) where nothing is panned.
pub(crate) fn pan_gains(x: f32, width: f32) -> (f32, f32) {
    if x == 0.0 || width <= 0.0 {
        return (1.0, 1.0);
    }
    let p = (0.5 + x * SPREAD * width).clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    (
        std::f32::consts::SQRT_2 * p.cos(),
        std::f32::consts::SQRT_2 * p.sin(),
    )
}

/// Width across one smoothing cell, as the cell's own two ends and how far into the cell a
/// stretch of frames starts: consumers ramp linearly in the cell's position, so the value at a
/// frame is the same bits whichever way a block is cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    pub from: f32,
    pub to: f32,
    /// Frames of the cell before the stretch's first frame.
    pub start: u32,
}

impl Ramp {
    pub(crate) fn flat(&self) -> bool {
        self.from == self.to
    }

    /// The position in the cell, 0..1, of frame `i` of the stretch.
    pub(crate) fn t(&self, i: usize) -> f32 {
        (self.start as usize + i) as f32 / GRID as f32
    }

    /// The side gain at frame `i` of the stretch.
    pub(crate) fn side_gain(&self, i: usize) -> f32 {
        self.from + (self.to - self.from) * self.t(i)
    }
}

/// Width's glide.
pub struct Smoother {
    target: f32,
    /// The value at the start of the current cell and at its end.
    from: f32,
    to: f32,
    coeff: f32,
}

impl Smoother {
    pub(crate) fn new(width: f64, sample_rate: f64) -> Self {
        let w = width.clamp(0.0, MAX) as f32;
        Self {
            target: w,
            from: w,
            to: w,
            coeff: (1.0 - (-(GRID as f64) / (SMOOTH_SECS * sample_rate)).exp()) as f32,
        }
    }

    pub(crate) fn set_target(&mut self, width: f64) {
        self.target = width.clamp(0.0, MAX) as f32;
    }

    pub(crate) fn target(&self) -> f32 {
        self.target
    }

    /// Jumps to the target (a reset).
    pub(crate) fn snap(&mut self) {
        self.from = self.target;
        self.to = self.target;
    }

    /// The value the current cell starts at.
    pub(crate) fn current(&self) -> f32 {
        self.from
    }

    /// Whether the glide has more to do, so a block is cut at every cell boundary.
    pub(crate) fn moving(&self) -> bool {
        self.from != self.to || self.to != self.target
    }

    /// At the frame `now`: on a cell boundary, takes the next step. Returns whether the
    /// cell's starting value changed.
    pub(crate) fn begin(&mut self, now: u64) -> bool {
        if !now.is_multiple_of(GRID) {
            return false;
        }
        let before = self.from;
        self.from = self.to;
        let left = self.target - self.from;
        self.to = if left.abs() < 1e-4 {
            self.target
        } else {
            self.from + self.coeff * left
        };
        before != self.from
    }

    /// Width across the cell that holds the frame `now`.
    pub(crate) fn ramp(&self, now: u64) -> Ramp {
        Ramp {
            from: self.from,
            to: self.to,
            start: (now % GRID) as u32,
        }
    }
}

/// Scales the side of `left`/`right` by the ramped width (the M/S side gain); a width of 1 all
/// along leaves the buffers untouched.
pub(crate) fn apply_side(left: &mut [f32], right: &mut [f32], widths: Ramp) {
    if widths.flat() && widths.from == 1.0 {
        return;
    }
    for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
        (*l, *r) = side_step(*l, *r, widths.side_gain(i));
    }
}

/// One frame through the M/S side gain `g`: shared by the summed bus and by a voice that
/// narrows its own sample before its pan.
pub(crate) fn side_step(l: f32, r: f32, g: f32) -> (f32, f32) {
    let (mid, side) = (0.5 * (l + r), 0.5 * (l - r));
    (mid + g * side, mid - g * side)
}
