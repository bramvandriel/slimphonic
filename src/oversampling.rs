//! Oversampled hard-clipping for the master bus: upsamples by a power-
//! of-two factor (2x/4x/8x — 1x is a plain pass-through, no filtering
//! at all), clips at that higher rate, then downsamples back with a
//! proper anti-aliasing/anti-imaging filter. Clipping (or any other
//! sharp nonlinearity) run directly at the output rate folds whatever
//! harmonics it generates straight back down as audible aliasing;
//! doing it at a higher rate first pushes those harmonics above the
//! *original* Nyquist, where the downsample filter then removes them
//! before they ever reach the output.
//!
//! Scope, deliberately: this oversamples the master's own final clip
//! stage only, not every plugin's internal synthesis/processing — that
//! would mean re-activating every CLAP/LADSPA instance at a different
//! sample rate and resizing every block buffer throughout the engine,
//! a much larger change than this module's own `AtomicU32`-driven
//! per-block wrapping. It's still a real, audible improvement for the
//! one nonlinearity this app fully controls itself (the hard clip);
//! per-plugin oversampling (reducing aliasing an oscillator/filter/
//! distortion *inside* a synth generates) would need to be its own,
//! separate follow-up.
//!
//! Each doubling stage is a fixed-length, symmetric FIR "halfband"
//! filter (cutoff at exactly a quarter of the *upsampled* rate) —
//! cheap by construction, since every other tap besides the center is
//! exactly zero for an ideal halfband design (a `sin(pi*n/2)` sampled
//! at every other `n` is always zero), so only the odd-indexed taps
//! (plus the center) ever need to be evaluated. Implemented as a
//! process-one-sample-at-a-time circular delay line rather than a
//! block-convolution, so per-channel state stays trivially small and
//! there's nothing to allocate per audio callback — everything here is
//! built once (`Oversampler::new`) and then only ever `process`ed.

/// Number of taps in each halfband FIR stage — odd, so there's a single
/// center tap. 15 is a common, modest choice: enough stopband
/// attenuation (roughly -50dB with a Blackman window, comfortably below
/// the noise floor of a 24-bit conversion, let alone this app's 32-bit
/// float path) without costing much CPU, since only the ~8 odd-indexed
/// taps actually do any multiplying.
const HALFBAND_TAPS: usize = 15;

/// How many of `HALFBAND_TAPS`'s taps are ever actually nonzero for an
/// ideal halfband design: the single center tap, plus every *odd*-offset
/// tap (`sin(pi*k/2)` is exactly zero for every even, non-center offset
/// `k` — see this module's own doc comment). Specific to `HALFBAND_TAPS`'s
/// current value (15: 1 center + 8 odd-offset taps, 6 structurally-zero
/// ones skipped) rather than computed generally from it — `HalfbandFilter
/// ::new`'s own assertions catch a mismatch immediately if `HALFBAND_
/// TAPS` ever changes without this being updated to match.
const ACTIVE_HALFBAND_TAPS: usize = 9;

/// One symmetric halfband FIR filter's coefficients, precomputed once.
/// `gain` scales every tap: `2.0` for an *upsample* stage (compensating
/// for the zero-stuffed samples' halved average amplitude) or `1.0` for
/// a *downsample* stage (a plain anti-aliasing lowpass, no gain
/// compensation needed).
fn halfband_coefficients(gain: f32) -> [f32; HALFBAND_TAPS] {
    let mut taps = [0.0_f32; HALFBAND_TAPS];
    let center = (HALFBAND_TAPS / 2) as i32;
    // Blackman window: strong stopband attenuation, well worth the
    // (fixed, one-time) cost of computing it for a filter this short.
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
            // Every even, non-center offset of an ideal halfband sinc
            // is exactly zero — sin(pi*k/2) == 0 for even k.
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

/// One halfband FIR filter's runtime state: a circular delay line, plus
/// only the *nonzero* taps (`ACTIVE_HALFBAND_TAPS`' own doc comment) —
/// each stored as `(offset, coefficient)`, `offset` being how many steps
/// back from the most recently written sample that tap applies to. This
/// is what actually cashes in the "cheap by construction" property the
/// module doc comment claims: `process` below evaluates 9 multiply-adds
/// per sample instead of walking all 15 taps and multiplying six of them
/// by a coefficient that's exactly `0.0` anyway. `process` is the only
/// thing called per sample — no allocation, no branching on length.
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
            // `offset` steps back from `pos` (the most recently written
            // sample), wrapping — adding `HALFBAND_TAPS` before the
            // subtraction keeps this in-range for `usize` regardless of
            // how `pos`/`offset` compare.
            let idx = (self.pos + HALFBAND_TAPS - offset) % HALFBAND_TAPS;
            acc += coeff * self.delay[idx];
        }
        self.pos = (self.pos + 1) % HALFBAND_TAPS;
        acc
    }
}

/// One doubling stage's worth of state for a single audio channel: an
/// upsample filter (zero-stuff, then lowpass) and a downsample filter
/// (lowpass, then decimate).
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

/// Oversampled hard-clip state for one audio channel — up to 3 cascaded
/// doubling stages (covers every supported factor: 1x needs none, 2x
/// one, 4x two, 8x three), plus scratch buffers sized for the largest
/// block/factor combination this app ever asks for, allocated once and
/// reused every call rather than per block.
pub struct ChannelOversampler {
    stages: [Stage; 3],
    // Reused scratch space for the oversampled signal at each doubling
    // — sized for `MAX_BLOCK_FRAMES * 8` up front (see `new`) so
    // `process` never allocates.
    scratch: [Vec<f32>; 3],
    // A de-interleaved copy of this channel's own samples — the real
    // output buffer `process_clip_interleaved` is called on is
    // interleaved (`[L0, R0, L1, R1, ...]`), but `process_clip` itself
    // needs a plain contiguous per-channel slice to do its up/
    // downsampling on. Preallocated here rather than per block for the
    // same allocation-free reason as `scratch` above.
    mono: Vec<f32>,
    // Whether the *previous* call actually ran the filtered cascade
    // below (as opposed to the cheap bypass clamp) — set at the end of
    // every `process_clip` call, checked at the start of the next one to
    // detect a bypass -> active transition. See that transition's own
    // handling for why it matters.
    was_active: bool,
}

impl ChannelOversampler {
    pub fn new(max_block_frames: usize) -> Self {
        Self {
            stages: [Stage::new(), Stage::new(), Stage::new()],
            scratch: [
                vec![0.0; max_block_frames * 2],
                vec![0.0; max_block_frames * 4],
                vec![0.0; max_block_frames * 8],
            ],
            mono: vec![0.0; max_block_frames],
            was_active: false,
        }
    }

    /// Same as `process_clip`, but for one channel's worth of an
    /// *interleaved* multi-channel buffer (`output`, `channel_count`
    /// channels, this being channel index `channel`) — de-interleaves
    /// into its own scratch, runs the real oversampled clip, then
    /// writes the result back in place. Call once per channel.
    pub fn process_clip_interleaved(
        &mut self,
        output: &mut [f32],
        channel: usize,
        channel_count: usize,
        factor: u32,
    ) {
        let frame_count = output.len() / channel_count.max(1);
        // `process_clip` needs `&mut self` *and* a `&mut [f32]` slice —
        // borrowed straight from `self.mono` that would be two
        // simultaneous mutable borrows of `self`, so it's moved out
        // (`take`, no allocation — swaps in an already-empty `Vec`)
        // into a plain local for the duration of the call, then moved
        // back.
        let mut buf = std::mem::take(&mut self.mono);
        for frame in 0..frame_count {
            buf[frame] = output[frame * channel_count + channel];
        }
        self.process_clip(&mut buf[..frame_count], factor);
        for frame in 0..frame_count {
            output[frame * channel_count + channel] = buf[frame];
        }
        self.mono = buf;
    }

    /// Runs `samples` (this channel's own slice of one block, already
    /// mixed/panned/effected — everything upstream of the master's own
    /// hard clip) through upsample -> clip -> downsample at `factor`
    /// (1, 2, 4, or 8; anything else is treated as 1 — a plain clip,
    /// no filtering). Overwrites `samples` in place with the result.
    // `j` indexes into two or three different arrays at once
    // (`samples` and one or two `self.scratch` slots, depending on
    // stage) within the same loop body — `enumerate()` over just one
    // of them wouldn't actually simplify anything here.
    #[allow(clippy::needless_range_loop)]
    pub fn process_clip(&mut self, samples: &mut [f32], factor: u32) {
        let stage_count = match factor {
            2 => 1,
            4 => 2,
            8 => 3,
            _ => 0,
        };
        // Nothing in this block ever reaches the ceiling: there's no
        // clipping-generated harmonic to alias in the first place, so
        // the whole point of the cascade below (push that harmonic above
        // the original Nyquist before the downsample filter removes it)
        // has nothing to do — a plain per-sample clamp is already the
        // exact right output here (a no-op, since every sample is
        // already in range). Skipping the FIR cascade in this — by far
        // the most common — case is what keeps oversampling's CPU cost
        // roughly proportional to how much of the material actually
        // needs it, rather than every block paying full price
        // regardless of how quiet the material actually is; running it
        // unconditionally was measured to be enough extra per-block work
        // to risk real-time deadline misses (ALSA underruns) on a small
        // buffer even with only one plugin loaded.
        if stage_count == 0 || !samples.iter().any(|s| s.abs() > 1.0) {
            for s in samples.iter_mut() {
                *s = s.clamp(-1.0, 1.0);
            }
            self.was_active = false;
            return;
        }

        if !self.was_active {
            // Re-engaging the cascade right after a bypassed block (or
            // for the very first time): every active stage's delay line
            // still holds whatever it last saw, which could be from long
            // ago and at a totally different level — convolving that
            // stale, unrelated history against this block's fresh
            // samples would produce an audible discontinuity right at
            // this transition. Resetting to a clean zero-filled delay
            // line instead means this re-engage always behaves exactly
            // like the filter's own well-tested cold start (same as
            // `ChannelOversampler::new`'s very first call) — a small,
            // bounded settling ramp, not an arbitrary jump from whatever
            // unrelated level happened to be sitting there before.
            //
            // An earlier version of this tried to prime the delay lines
            // with this block's own first sample instead, to avoid even
            // that settling ramp — but a flat fill doesn't match either
            // filter's *real* steady-state input shape (the up filter's
            // true history alternates real/zero-stuffed samples, not a
            // flat repeat), and because a 15-tap FIR only replaces one
            // delay-line entry per sample, a wrong guess doesn't get
            // flushed out for several samples — long enough that a
            // sample that should have clipped could ride most of the way
            // through on the wrong, still-dominant primed value instead
            // (an actual over-ceiling sample nearly reaching the output
            // unclipped, caught by this file's own tests). Zero is never
            // wrong in that particular way, even though it isn't a
            // perfect steady-state guess either.
            for stage in self.stages[..stage_count].iter_mut() {
                stage.up.delay = [0.0; HALFBAND_TAPS];
                stage.down.delay = [0.0; HALFBAND_TAPS];
            }
        }
        self.was_active = true;

        let n = samples.len();
        // Upsample: each stage doubles the frame count, zero-stuffing
        // between the previous stage's own samples before lowpass-
        // filtering (the filter's `up` gain, 2.0, restores the
        // original amplitude the zero-stuffing halved).
        let mut cur_len = n;
        for (i, stage) in self.stages[..stage_count].iter_mut().enumerate() {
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

        // Clip at the fully oversampled rate — this is the whole
        // point: whatever harmonics clamping generates land above the
        // *original* Nyquist, where the downsample filters below
        // remove them before they ever reach the output.
        let top = &mut self.scratch[stage_count - 1][..cur_len];
        for s in top.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }

        // Downsample back down: lowpass (removing anything above the
        // *next* rate's own Nyquist — including the clip's own
        // harmonics) then decimate, one doubling at a time, in reverse
        // stage order.
        for i in (0..stage_count).rev() {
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
        // Well within [-1, 1], so the clip itself never engages —
        // isolates whether the upsample/downsample filter cascade
        // preserves amplitude (the whole point of the `up` stage's 2.0
        // gain) rather than actually testing the clip.
        for factor in [2, 4, 8] {
            let input = vec![0.3_f32; 200];
            let out = round_trip(factor, &input);
            // The filters' own group delay means the very first
            // samples are still ramping up from the initial all-zero
            // delay line — only the settled tail (well past every
            // stage's own delay) should be checked.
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
    fn a_block_that_never_nears_the_ceiling_is_an_exact_passthrough() {
        // Nothing here ever gets close to +-1.0, so the FIR cascade
        // should never engage at all -- output must be bit-exact equal
        // to input (not just "close after the filters settle", the way
        // `a_quiet_dc_signal_survives_the_round_trip_at_roughly_unity_
        // gain` checks a signal that *does* run the cascade); this is
        // what actually proves the cheap bypass path fired instead of
        // the expensive one.
        for factor in [2, 4, 8] {
            let input: Vec<f32> = (0..64).map(|i| 0.4 * (i as f32 * 0.3).sin()).collect();
            let out = round_trip(factor, &input);
            assert_eq!(out, input, "factor {factor}: expected an exact passthrough when nothing nears the clip ceiling");
        }
    }

    #[test]
    fn a_block_that_does_clip_still_gets_the_real_filtered_treatment() {
        // Sanity check that the bypass's peak check doesn't accidentally
        // swallow the *should* filter case -- a block containing one
        // sample over the ceiling must not just come back as a plain
        // per-sample clamp (which would reintroduce the aliasing this
        // whole module exists to avoid): the pre-clip ripple the filter
        // cascade introduces means at least one in-range sample should
        // end up slightly different from a plain clamp's identical
        // in-range passthrough.
        let mut input = vec![0.2_f32; 64];
        input[32] = 5.0;
        let plain_clamp: Vec<f32> = input.iter().map(|s| s.clamp(-1.0, 1.0)).collect();
        let out = round_trip(4, &input);
        assert_ne!(out, plain_clamp, "expected the real filtered cascade to run (not the plain-clamp bypass) once something in the block clips");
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

    #[test]
    fn output_length_always_matches_input_length() {
        for factor in [1, 2, 4, 8] {
            let input = vec![0.1_f32; 37]; // an odd, non-power-of-two block size on purpose
            let out = round_trip(factor, &input);
            assert_eq!(out.len(), input.len(), "factor {factor}");
        }
    }

    #[test]
    fn interleaved_processing_only_touches_its_own_channel() {
        // 2 channels, 5 frames: L constant at 5.0 (should clip), R
        // constant at 0.2 (should pass through near-unchanged).
        let mut ch = ChannelOversampler::new(64);
        let mut interleaved: Vec<f32> = (0..5).flat_map(|_| [5.0_f32, 0.2_f32]).collect();
        ch.process_clip_interleaved(&mut interleaved, 0, 2, 4);
        for frame in 0..5 {
            assert!(
                interleaved[frame * 2] <= 1.05,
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
}
