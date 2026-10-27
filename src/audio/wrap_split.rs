//! Splitting a block at the loop wrap, for the players that read song time (the frozen
//! player, the clip player): each passes a closure for one run of consecutive song frames.

/// Calls `run(song_from, offset, frames)` for each non-empty run of consecutive song
/// samples in a block of `frames` frames that starts at song sample `base`. With
/// `wrap_at == Some(w)` the loop wrapped after `w` frames and song time continues from
/// `loop_start`, so the block is two runs; `offset` is where the run starts in the block.
pub(super) fn for_each_run(
    base: u64,
    loop_start: u64,
    wrap_at: Option<u32>,
    frames: usize,
    mut run: impl FnMut(u64, usize, usize),
) {
    let split = wrap_at.map_or(frames, |w| (w as usize).min(frames));
    if split > 0 {
        run(base, 0, split);
    }
    if frames > split {
        run(loop_start, split, frames - split);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(
        base: u64,
        loop_start: u64,
        wrap_at: Option<u32>,
        frames: usize,
    ) -> Vec<(u64, usize, usize)> {
        let mut out = Vec::new();
        for_each_run(base, loop_start, wrap_at, frames, |a, b, c| {
            out.push((a, b, c))
        });
        out
    }

    #[test]
    fn a_block_without_a_wrap_is_one_run() {
        assert_eq!(runs(20, 5, None, 8), [(20, 0, 8)]);
    }

    #[test]
    fn a_wrap_makes_two_runs_the_second_from_the_loop_start() {
        assert_eq!(runs(20, 5, Some(2), 6), [(20, 0, 2), (5, 2, 4)]);
    }

    #[test]
    fn a_wrap_at_the_first_frame_is_the_second_run_alone_and_one_past_the_end_is_the_first() {
        assert_eq!(runs(20, 5, Some(0), 4), [(5, 0, 4)]);
        assert_eq!(runs(20, 5, Some(4), 4), [(20, 0, 4)]);
        assert_eq!(runs(20, 5, Some(40), 4), [(20, 0, 4)]);
    }

    #[test]
    fn an_empty_block_has_no_runs() {
        assert!(runs(20, 5, None, 0).is_empty());
    }
}
