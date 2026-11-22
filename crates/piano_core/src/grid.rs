//! The one 32-frame grid the engine's gradual things sit on: Width's smoothing cells, the blend
//! fade's weights, the ageing low-pass, the pedal coalescing window and the resonance bank's
//! feed. Absolute frames, so a block cut anywhere renders the same samples.

/// Frames of one grid cell.
pub const GRID: u64 = 32;
/// `GRID` as a length.
pub const GRID_LEN: usize = GRID as usize;

/// The first grid line after frame `now`.
pub(crate) fn next_line(now: u64) -> u64 {
    (now / GRID + 1) * GRID
}
