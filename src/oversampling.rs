//! Oversampled hard clipping for the master bus: upsample by 2/4/8,
//! clip, downsample with an anti-imaging filter, so the clip's harmonics
//! land above the original Nyquist and are removed instead of aliasing.
//! Only the master clip is oversampled (per-plugin oversampling would
//! mean re-activating every plugin at another rate). Each doubling stage
//! is a symmetric halfband FIR, run one sample at a time on a circular
//! delay line — nothing allocates per callback.

/// Taps per halfband stage (odd). 15 gives roughly -50dB stopband with a
/// Blackman window.
const HALFBAND_TAPS: usize = 15;

/// Nonzero taps for `HALFBAND_TAPS = 15`: the center plus 8 odd offsets.
/// `HalfbandFilter::new` asserts the count.
const ACTIVE_HALFBAND_TAPS: usize = 9;

/// Halfband coefficients; `gain` is 2.0 for an upsample stage (zero-
/// stuffing halves the average) or 1.0 for a downsample stage.
fn halfband_coefficients(gain: f32) -> [f32; HALFBAND_TAPS] {
    let mut taps = [0.0_f32; HALFBAND_TAPS];
    let center = (HALFBAND_TAPS / 2) as i32;
    // Blackman window.
    let window = |i: i32| -> f32 {
        let n = i + center;
        let m = (HALFBAND_TAPS - 1) as f32;
        0.42 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / m).cos()
            + 0.08 * (4.0 * std::f32::consts::PI * n as f32 / m).cos()
    };
    for i in 0..HALFBAND_TAPS as i32 {
        let k = i - center;
        let tap = if k == 0 {
            0.5
        } else if k % 2 == 0 {
            // Even offsets of an ideal halfband sinc are zero.
            0.0
        } else {
            // sin(pi*k/2) for odd k alternates +1, -1, -1, +1, +1, -1, ...
            let sign = if (k / 2 + if k > 0 { 0 } else { 1 }) % 2 == 0 {
                1.0
            } else {
                -1.0
            };
            sign / (std::f32::consts::PI * k as f32 / 2.0) * 0.5
        };
        taps[i as usize] = tap * window(k) * gain;
    }
    taps
}

/// One halfband filter's state: a circular delay line plus only the
/// nonzero taps as `(offset, coefficient)`.
struct HalfbandFilter {
    active_taps: [(usize, f32); ACTIVE_HALFBAND_TAPS],
    delay: [f32; HALFBAND_TAPS],
    pos: usize,
}

impl HalfbandFilter {
    fn new(gain: f32) -> Self {
        let taps = halfband_coefficients(gain);
        let mut active_taps = [(0usize, 0.0f32); ACTIVE_HALFBAND_TAPS];
        let mut count = 0;
        for (offset, &coeff) in taps.iter().enumerate() {
            if coeff != 0.0 {
                assert!(count < ACTIVE_HALFBAND_TAPS, "more nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects — update the constant");
                active_taps[count] = (offset, coeff);
                count += 1;
            }
        }
        assert_eq!(
            count, ACTIVE_HALFBAND_TAPS,
            "fewer nonzero halfband taps than ACTIVE_HALFBAND_TAPS expects — update the constant"
        );
        Self {
            active_taps,
            delay: [0.0; HALFBAND_TAPS],
            pos: 0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.delay[self.pos] = x;
        let mut acc = 0.0_f32;
        for &(offset, coeff) in &self.active_taps {
            // `offset` steps back from `pos`, wrapping.
            let idx = (self.pos + HALFBAND_TAPS - offset) % HALFBAND_TAPS;
            acc += coeff * self.delay[idx];
        }
        self.pos = (self.pos + 1) % HALFBAND_TAPS;
        acc
    }
}

/// One doubling stage: an upsample filter and a downsample filter.
struct Stage {
    up: HalfbandFilter,
    down: HalfbandFilter,
}

impl Stage {
    fn new() -> Self {
        Self {
            up: HalfbandFilter::new(2.0),
            down: HalfbandFilter::new(1.0),
        }
    }
}

/// Oversampled clip state for one channel: a de-interleaving buffer and
/// the cascade itself, kept as two fields so both can be borrowed at once
/// (moving the buffer out for the call left it empty after a panic, and
/// every later block panicked too).
pub struct ChannelOversampler {
    /// A de-interleaved copy of this channel's samples.
    mono: Vec<f32>,
    cascade: Cascade,
}

/// The delay, in base-rate frames, every block gets through the master
/// clip at `factor`, clipping or not: the halfband stages' own group delay
/// (7, 3.5, 1.75 base frames for the first, second and third doubling),
/// rounded up to a whole frame by `top_rate_padding`. A factor that is not
/// 2, 4 or 8 is a plain clamp with no delay.
pub fn latency_frames(factor: u32) -> u32 {
    match factor {
        2 => 7,
        4 => 11,
        8 => 13,
        _ => 0,
    }
}

/// Doubling stages the cascade runs at `factor`.
fn stage_count(factor: u32) -> usize {
    match factor {
        2 => 1,
        4 => 2,
        8 => 3,
        _ => 0,
    }
}

/// Extra delay at the top rate that rounds the cascade's fractional group
/// delay up to `latency_frames`: 0.5 base frames at 4x, 0.75 at 8x.
fn top_rate_padding(stages: usize) -> usize {
    match stages {
        2 => 2,
        3 => 6,
        _ => 0,
    }
}

const MAX_PADDING: usize = 6;

/// Recent input history for the bypass delay and for priming the cascade.
/// A power of two, longer than the cascade's memory in base frames (~16).
const HISTORY: usize = 32;

/// Up to three doubling stages plus scratch sized for the largest block
/// and factor.
struct Cascade {
    stages: [Stage; 3],
    /// Scratch for the oversampled signal at each doubling.
    scratch: [Vec<f32>; 3],
    /// The block length the scratch is sized for.
    max_block_frames: usize,
    /// How many stages the cascade state is current for; 0 while bypassed.
    active_stages: usize,
    /// The last `HISTORY` input frames (before the clip), written every
    /// call. The bypass reads its delayed output from it, and a cascade
    /// engaging after a bypass is primed from it.
    history: [f32; HISTORY],
    history_pos: usize,
    /// The top-rate padding delay line.
    padding: [f32; MAX_PADDING],
    padding_pos: usize,
}

impl ChannelOversampler {
    pub fn new(max_block_frames: usize) -> Self {
        Self {
            mono: vec![0.0; max_block_frames],
            cascade: Cascade {
                stages: [Stage::new(), Stage::new(), Stage::new()],
                scratch: [
                    vec![0.0; max_block_frames * 2],
                    vec![0.0; max_block_frames * 4],
                    vec![0.0; max_block_frames * 8],
                ],
                max_block_frames,
                active_stages: 0,
                history: [0.0; HISTORY],
                history_pos: 0,
                padding: [0.0; MAX_PADDING],
                padding_pos: 0,
            },
        }
    }

    /// `process_clip` for one channel of an interleaved buffer. Frames past
    /// the size it was built for are left as they are (never an index out
    /// of bounds).
    pub fn process_clip_interleaved(
        &mut self,
        output: &mut [f32],
        channel: usize,
        channel_count: usize,
        factor: u32,
    ) {
        let frame_count = (output.len() / channel_count.max(1)).min(self.mono.len());
        let mono = &mut self.mono[..frame_count];
        for (frame, sample) in mono.iter_mut().enumerate() {
            *sample = output[frame * channel_count + channel];
        }
        self.cascade.process_clip(mono, factor);
        for (frame, &sample) in mono.iter().enumerate() {
            output[frame * channel_count + channel] = sample;
        }
    }

    /// Upsample -> clip -> downsample at `factor` (1, 2, 4 or 8; anything
    /// else is a plain clip), in place, delayed by `latency_frames(factor)`.
    /// Tests only; the engine goes through `process_clip_interleaved`.
    #[cfg(test)]
    pub fn process_clip(&mut self, samples: &mut [f32], factor: u32) {
        self.cascade.process_clip(samples, factor);
    }
}

impl Cascade {
    /// See `ChannelOversampler::process_clip`. A block longer than the
    /// scratch is processed in pieces that fit.
    fn process_clip(&mut self, samples: &mut [f32], factor: u32) {
        if samples.len() > self.max_block_frames {
            for piece in samples.chunks_mut(self.max_block_frames.max(1)) {
                self.process_clip(piece, factor);
            }
            return;
        }
        let stages = stage_count(factor);
        // Nothing reaches the ceiling: a plain clamp is exact, and skipping
        // the cascade keeps the cost proportional to how much material
        // clips (running it unconditionally caused underruns on small
        // buffers). It delays by the same `latency_frames` as the cascade,
        // so a block never moves against its neighbours.
        if stages == 0 || !samples.iter().any(|s| s.abs() > 1.0) {
            let latency = latency_frames(factor) as usize;
            for s in samples.iter_mut() {
                self.history[self.history_pos] = *s;
                let delayed = self.history[(self.history_pos + HISTORY - latency) % HISTORY];
                self.history_pos = (self.history_pos + 1) % HISTORY;
                *s = delayed.clamp(-1.0, 1.0);
            }
            self.active_stages = 0;
            return;
        }

        if self.active_stages != stages {
            self.prime(stages);
            self.active_stages = stages;
        }
        for &s in samples.iter() {
            self.history[self.history_pos] = s;
            self.history_pos = (self.history_pos + 1) % HISTORY;
        }
        self.run_cascade(samples, stages);
    }

    /// Brings the cascade to the state it would be in had it run over the
    /// recent input: run it over the history and discard the output. (Zeroed
    /// delay lines ramped the block's first samples in from silence;
    /// priming with one repeated sample let an over-ceiling sample through
    /// nearly unclipped.)
    fn prime(&mut self, stages: usize) {
        for stage in self.stages[..stages].iter_mut() {
            stage.up.delay = [0.0; HALFBAND_TAPS];
            stage.down.delay = [0.0; HALFBAND_TAPS];
        }
        self.padding = [0.0; MAX_PADDING];
        self.padding_pos = 0;
        // Oldest first: the next write position holds the oldest frame.
        let mut recent = [0.0_f32; HISTORY];
        for (i, slot) in recent.iter_mut().enumerate() {
            *slot = self.history[(self.history_pos + i) % HISTORY];
        }
        for piece in recent.chunks_mut(self.max_block_frames.clamp(1, HISTORY)) {
            self.run_cascade(piece, stages);
        }
    }

    /// The test reference: the cascade on every block, never the bypass.
    #[cfg(test)]
    fn run_always(&mut self, samples: &mut [f32], factor: u32) {
        let stages = stage_count(factor);
        self.run_cascade(samples, stages);
    }

    /// Upsample, clip at the top rate, pad to a whole frame, downsample;
    /// in place, `samples` no longer than the scratch's block length.
    // `j` indexes several arrays at once.
    #[allow(clippy::needless_range_loop)]
    fn run_cascade(&mut self, samples: &mut [f32], stages: usize) {
        let n = samples.len();
        // Upsample: zero-stuff then lowpass (gain 2.0 restores the level).
        let mut cur_len = n;
        for (i, stage) in self.stages[..stages].iter_mut().enumerate() {
            let src_is_input = i == 0;
            for j in 0..cur_len {
                let x = if src_is_input {
                    samples[j]
                } else {
                    self.scratch[i - 1][j]
                };
                self.scratch[i][2 * j] = stage.up.process(x);
                self.scratch[i][2 * j + 1] = stage.up.process(0.0);
            }
            cur_len *= 2;
        }

        // Clip at the oversampled rate, then delay to a whole base frame.
        let padding_len = top_rate_padding(stages);
        let top = &mut self.scratch[stages - 1][..cur_len];
        for s in top.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
            if padding_len > 0 {
                std::mem::swap(s, &mut self.padding[self.padding_pos]);
                self.padding_pos = (self.padding_pos + 1) % padding_len;
            }
        }

        // Downsample: lowpass then decimate, in reverse stage order.
        for i in (0..stages).rev() {
            let stage = &mut self.stages[i];
            let dst_is_output = i == 0;
            for j in 0..cur_len / 2 {
                let filtered = stage.down.process(self.scratch[i][2 * j]);
                let _ = stage.down.process(self.scratch[i][2 * j + 1]);
                if dst_is_output {
                    samples[j] = filtered;
                } else {
                    self.scratch[i - 1][j] = filtered;
                }
            }
            cur_len /= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(factor: u32, input: &[f32]) -> Vec<f32> {
        let mut ch = ChannelOversampler::new(input.len());
        let mut buf = input.to_vec();
        ch.process_clip(&mut buf, factor);
        buf
    }

    #[test]
    fn factor_1_is_a_plain_clip_with_no_filtering() {
        let input = vec![0.5, -2.0, 0.3, 1.5, -0.5];
        let out = round_trip(1, &input);
        assert_eq!(out, vec![0.5, -1.0, 0.3, 1.0, -0.5]);
    }

    #[test]
    fn a_quiet_dc_signal_survives_the_round_trip_at_roughly_unity_gain() {
        // Below the ceiling: tests the cascade's unity gain, not the clip.
        for factor in [2, 4, 8] {
            let input = vec![0.3_f32; 200];
            let out = round_trip(factor, &input);
            // Skip the filters' startup ramp.
            let settled = &out[100..];
            let mean: f32 = settled.iter().sum::<f32>() / settled.len() as f32;
            assert!(
                (mean - 0.3).abs() < 0.02,
                "factor {factor}: expected ~0.3 (unity gain) once settled, got mean {mean}"
            );
        }
    }

    #[test]
    fn clipping_a_loud_dc_signal_still_settles_at_the_clip_ceiling() {
        for factor in [1, 2, 4, 8] {
            let input = vec![5.0_f32; 200];
            let out = round_trip(factor, &input);
            let settled = &out[100..];
            let mean: f32 = settled.iter().sum::<f32>() / settled.len() as f32;
            assert!((mean - 1.0).abs() < 0.05, "factor {factor}: expected the settled output to sit at the clip ceiling (~1.0), got mean {mean}");
            assert!(settled.iter().all(|&s| s <= 1.05), "factor {factor}: expected nothing to overshoot the clip ceiling by more than filter ripple, got max {:?}", settled.iter().cloned().fold(f32::MIN, f32::max));
        }
    }

    #[test]
    fn a_block_that_never_nears_the_ceiling_is_the_input_delayed_by_the_latency() {
        // Nothing near the ceiling: the bypass must be bit-exact.
        for factor in [2, 4, 8] {
            let l = latency_frames(factor) as usize;
            let input: Vec<f32> = (0..64).map(|i| 0.4 * (i as f32 * 0.3).sin()).collect();
            let out = round_trip(factor, &input);
            assert!(out[..l].iter().all(|&s| s == 0.0), "factor {factor}");
            assert_eq!(
                out[l..],
                input[..64 - l],
                "factor {factor}: expected the input, delayed by {l} frames and otherwise exact"
            );
        }
    }

    #[test]
    fn the_latency_per_factor_is_0_7_11_13() {
        let all: Vec<u32> = [1, 2, 4, 8, 3, 16]
            .iter()
            .map(|&f| latency_frames(f))
            .collect();
        assert_eq!(all, [0, 7, 11, 13, 0, 0]);
    }

    #[test]
    fn a_block_that_does_clip_still_gets_the_real_filtered_treatment() {
        // One sample over the ceiling must run the real cascade, not the
        // bypass.
        let mut input = vec![0.2_f32; 64];
        input[32] = 5.0;
        let l = latency_frames(4) as usize;
        let mut plain_clamp = vec![0.0_f32; l];
        plain_clamp.extend(input.iter().map(|s| s.clamp(-1.0, 1.0)));
        plain_clamp.truncate(input.len());
        let out = round_trip(4, &input);
        assert_ne!(out, plain_clamp, "expected the real filtered cascade to run (not the plain-clamp bypass) once something in the block clips");
    }

    /// Runs `input` through one oversampler in blocks of `block` frames.
    fn run_blocks(factor: u32, input: &[f32], block: usize) -> Vec<f32> {
        let mut ch = ChannelOversampler::new(block);
        let mut out = input.to_vec();
        for piece in out.chunks_mut(block) {
            ch.process_clip(piece, factor);
        }
        out
    }

    /// A tone whose envelope keeps crossing the ceiling, so blocks flip
    /// between clipping and not many times.
    fn swelling_sine(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f32;
                (0.45 + 0.95 * (t * 0.011).sin().abs()) * (t * 0.05 * std::f32::consts::TAU).sin()
            })
            .collect()
    }

    fn largest_jump(x: &[f32]) -> f32 {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn silence_stays_silent() {
        for factor in [1, 2, 4, 8] {
            let input = vec![0.0_f32; 64];
            let out = round_trip(factor, &input);
            assert!(
                out.iter().all(|&s| s.abs() < 1e-6),
                "factor {factor}: expected silence to stay silent, got {out:?}"
            );
        }
    }

    /// A panic mid-block (here: a caller's index error) can't leave the
    /// oversampler unusable: the next block processes normally. The old
    /// `mem::take` of the mono buffer left it empty after a panic.
    #[test]
    fn a_panic_mid_block_does_not_break_the_next_block() {
        let mut ch = ChannelOversampler::new(64);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut too_short = vec![5.0_f32; 7];
            // Channel 3 of a 2-channel buffer: out of bounds.
            ch.process_clip_interleaved(&mut too_short, 3, 2, 4);
        }));
        assert!(panicked.is_err());
        let mut buf: Vec<f32> = (0..64).flat_map(|_| [5.0_f32, 0.2]).collect();
        ch.process_clip_interleaved(&mut buf, 0, 2, 4);
        assert!(buf.chunks(2).skip(16).all(|f| f[0] <= 1.05 && f[0] > 0.9));
    }

    #[test]
    fn frames_beyond_the_built_size_are_left_alone_not_out_of_bounds() {
        let mut ch = ChannelOversampler::new(16);
        let mut buf = vec![5.0_f32; 40 * 2];
        ch.process_clip_interleaved(&mut buf, 0, 2, 2);
        // Processed (clipped, filter startup ringing aside) ...
        assert!(buf[..16 * 2].chunks(2).all(|f| f[0] < 2.0));
        // ... and past the built size, untouched.
        assert!(buf[16 * 2..].chunks(2).all(|f| f[0] == 5.0));
        let mut long = vec![5.0_f32; 40];
        ch.process_clip(&mut long, 2);
        assert!(
            long.iter().all(|&s| s < 2.0),
            "processed in pieces, all of it"
        );
    }

    #[test]
    fn interleaved_processing_only_touches_its_own_channel() {
        // 2 channels: L constant at 5.0 (should clip), R constant at 0.2
        // (never processed here).
        let mut ch = ChannelOversampler::new(64);
        let mut interleaved: Vec<f32> = (0..40).flat_map(|_| [5.0_f32, 0.2_f32]).collect();
        ch.process_clip_interleaved(&mut interleaved, 0, 2, 4);
        for frame in 0..40 {
            assert!(
                interleaved[frame * 2] <= 1.1,
                "left channel should have clipped, got {}",
                interleaved[frame * 2]
            );
            assert_eq!(
                interleaved[frame * 2 + 1],
                0.2,
                "right channel must be untouched by processing channel 0"
            );
        }
    }

    /// Impulses of 2.0 (clipping) and 0.5 (not) alternating in a train,
    /// blocks shorter than the spacing so some blocks clip and others
    /// don't.
    #[test]
    fn every_impulse_comes_out_exactly_the_latency_late_whether_its_block_clips_or_not() {
        for factor in [2, 4, 8] {
            let l = latency_frames(factor) as usize;
            let mut input = vec![0.0_f32; 400];
            let positions: Vec<usize> = (0..10).map(|k| 20 + 37 * k).collect();
            for (k, &p) in positions.iter().enumerate() {
                input[p] = if k % 3 == 0 { 0.5 } else { 2.0 };
            }
            for block in [8, 16, 64] {
                let out = run_blocks(factor, &input, block);
                for &p in &positions {
                    let window = &out[p..p + 30];
                    let peak = window
                        .iter()
                        .enumerate()
                        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
                        .unwrap()
                        .0;
                    assert_eq!(peak, l, "factor {factor}, block {block}, impulse at {p}");
                }
            }
        }
    }

    #[test]
    fn a_sine_crossing_in_and_out_of_clipping_has_no_jump_at_the_switches() {
        let input = swelling_sine(20_000);
        for factor in [2, 4, 8] {
            let out = run_blocks(factor, &input, 16);
            let mut reference = input.clone();
            let mut ch = ChannelOversampler::new(16);
            for piece in reference.chunks_mut(16) {
                ch.cascade.run_always(piece, factor);
            }
            let (jump, reference_jump) = (largest_jump(&out), largest_jump(&reference));
            assert!(
                jump <= reference_jump + 0.1,
                "factor {factor}: largest step {jump} vs {reference_jump} when the cascade always runs"
            );
        }
    }

    #[test]
    fn silence_after_a_clipping_block_decays_to_silence() {
        for factor in [2, 4, 8] {
            let mut input = vec![0.0_f32; 200];
            input[10] = 3.0;
            let out = run_blocks(factor, &input, 16);
            assert!(out[100..].iter().all(|&s| s == 0.0), "factor {factor}");
        }
    }

    #[test]
    #[ignore = "bench; run with --release --nocapture"]
    fn bench_master_clip() {
        for factor in [2, 8] {
            for (label, amp) in [("not clipping", 0.5_f32), ("clipping", 1.5)] {
                let block = 256;
                let mut ch = ChannelOversampler::new(block);
                let src: Vec<f32> = (0..block).map(|i| amp * (i as f32 * 0.1).sin()).collect();
                let mut buf = src.clone();
                let runs = 20_000;
                let start = std::time::Instant::now();
                for _ in 0..runs {
                    buf.copy_from_slice(&src);
                    ch.process_clip(&mut buf, factor);
                    std::hint::black_box(&buf);
                }
                let ns = start.elapsed().as_nanos() as f64 / runs as f64;
                println!(
                    "bench factor {factor} {label}: {ns:.0} ns per 256-frame block ({:.2} ns/frame)",
                    ns / block as f64
                );
            }
        }
    }
}
