//! Linear Phase mode: a single FIR impulse response designed from the
//! bands' combined target magnitude (zero phase, fixed latency, some
//! pre-ringing on steep settings), applied by FFT overlap-add block
//! convolution. [`design_impulse_response`] allocates nothing (caller-
//! owned scratch); [`OverlapAddConvolver`] is one fixed-chunk engine;
//! [`LinearPhaseChannel`] owns a live and a spare convolver and
//! crossfades between old and new impulse responses so a parameter
//! change doesn't click.

use std::collections::VecDeque;

use biquad::{BiquadCoeffs, FilterKind, FilterParams};

/// The internal block size every channel stages into, independent of the
/// host's block size; small and fixed so the added latency stays small
/// at every precision.
pub const CHUNK: usize = 256;

/// The three impulse-response lengths, powers of two; latency scales
/// with them, and a longer one has finer low-frequency accuracy.
pub const PRECISION_IR_LENS: [usize; 3] = [512, 1024, 2048];

/// Silence front-loaded into the output queue so `process` never pops a
/// sample not yet produced. Not the same as `total_latency_samples`:
/// padding by `P` pushes the real output `ir_len / 2` later than `P`
/// (measured), so the reported latency is `P + ir_len / 2`.
fn output_queue_padding_samples() -> usize {
    CHUNK - 1
}

/// Total added latency for an `ir_len` channel, reported via
/// `clap.latency`.
pub fn total_latency_samples(ir_len: usize) -> u32 {
    (output_queue_padding_samples() + ir_len / 2) as u32
}

/// One band's parameters as a plain snapshot (`None` kind = Off), so this
/// module is testable without `lib.rs`.
#[derive(Clone, Copy)]
pub struct BandDesignParams {
    pub kind: Option<FilterKind>,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    pub stage_count: usize,
}

/// The combined linear-gain magnitude of every active band at `freq_hz`
/// (series filters multiply), for a magnitude-only FFT design target.
pub fn combined_magnitude_linear(
    bands: &[BandDesignParams],
    freq_hz: f32,
    sample_rate: f32,
) -> f32 {
    let db: f32 = bands
        .iter()
        .filter_map(|b| {
            let kind = b.kind?;
            let coeffs = BiquadCoeffs::from_params(
                &FilterParams {
                    kind,
                    freq_hz: b.freq_hz,
                    gain_db: b.gain_db,
                    q: b.q,
                },
                sample_rate,
            );
            let stages = if matches!(kind, FilterKind::LowPass | FilterKind::HighPass) {
                b.stage_count
            } else {
                1
            };
            Some(coeffs.magnitude_response_db(freq_hz, sample_rate) * stages as f32)
        })
        .sum();
    10f32.powf(db / 20.0)
}

/// Designs a zero-phase, causal, windowed impulse response of length
/// `out.len()` (a power of two) from `bands`' combined magnitude;
/// `window` (Blackman-Harris) and `scratch` are same-length caller
/// buffers, so nothing allocates. Builds a real, even (mirrored around
/// Nyquist) spectrum so its inverse FFT is real and even, then shifts it
/// by half its length so the peak lands in the center for the window.
pub fn design_impulse_response(
    bands: &[BandDesignParams],
    sample_rate: f32,
    window: &[f32],
    out: &mut [f32],
    scratch: &mut [f32],
) {
    let ir_len = out.len();
    debug_assert_eq!(window.len(), ir_len);
    debug_assert_eq!(scratch.len(), ir_len);

    for k in 0..=ir_len / 2 {
        let freq = k as f32 * sample_rate / ir_len as f32;
        let mag = combined_magnitude_linear(bands, freq, sample_rate);
        out[k] = mag;
        let mirror = ir_len - k;
        if k > 0 && mirror < ir_len {
            out[mirror] = mag;
        }
    }
    scratch.fill(0.0);
    fft::ifft_real_in_place(out, scratch);

    let half = ir_len / 2;
    for (i, s) in scratch.iter_mut().enumerate() {
        *s = out[(i + half) % ir_len];
    }
    out.copy_from_slice(scratch);

    for (o, w) in out.iter_mut().zip(window) {
        *o *= w;
    }
}

/// A symmetric 4-term Blackman-Harris window: a deeper stopband than
/// Hann/Blackman at the cost of a wider main lobe.
pub fn blackman_harris_window(n: usize) -> Vec<f32> {
    if n <= 1 {
        return vec![1.0; n];
    }
    const A0: f32 = 0.35875;
    const A1: f32 = 0.48829;
    const A2: f32 = 0.14128;
    const A3: f32 = 0.01168;
    let m = (n - 1) as f32;
    (0..n)
        .map(|i| {
            let x = std::f32::consts::TAU * i as f32 / m;
            A0 - A1 * x.cos() + A2 * (2.0 * x).cos() - A3 * (3.0 * x).cos()
        })
        .collect()
}

/// One fixed-chunk FFT overlap-add convolution engine for a specific
/// impulse-response length.
pub struct OverlapAddConvolver {
    fft_size: usize,
    ir_len: usize,
    ir_fft_re: Vec<f32>,
    ir_fft_im: Vec<f32>,
    tail: Vec<f32>,
    tail_scratch: Vec<f32>,
    chunk_re: Vec<f32>,
    chunk_im: Vec<f32>,
    /// Precomputed once at this convolver's `fft_size` and reused by every
    /// FFT here (the audio thread's hot path in Linear Phase mode).
    twiddles: Vec<(f32, f32)>,
}

impl OverlapAddConvolver {
    pub fn new(ir_len: usize, chunk: usize) -> Self {
        let fft_size = fft::next_pow2(ir_len + chunk - 1);
        let tail_len = ir_len.saturating_sub(1);
        Self {
            fft_size,
            ir_len,
            ir_fft_re: vec![0.0; fft_size],
            ir_fft_im: vec![0.0; fft_size],
            tail: vec![0.0; tail_len],
            tail_scratch: vec![0.0; tail_len],
            chunk_re: vec![0.0; fft_size],
            chunk_im: vec![0.0; fft_size],
            twiddles: fft::precompute_twiddles(fft_size),
        }
    }

    /// Loads a new impulse response (this convolver's `ir_len`), zero-padded
    /// and FFT'd once. Doesn't touch `tail`; see [`reset`](Self::reset).
    pub fn set_impulse_response(&mut self, ir: &[f32]) {
        debug_assert_eq!(ir.len(), self.ir_len);
        self.ir_fft_re[..self.ir_len].copy_from_slice(ir);
        self.ir_fft_re[self.ir_len..].fill(0.0);
        self.ir_fft_im.fill(0.0);
        fft::fft_in_place_with_twiddles(&mut self.ir_fft_re, &mut self.ir_fft_im, &self.twiddles);
    }

    /// Clears the overlap tail, before reusing an instance for unrelated
    /// audio.
    pub fn reset(&mut self) {
        self.tail.fill(0.0);
    }

    /// Convolves exactly one `chunk` of `input` into `output` via one
    /// forward FFT, a complex multiply and one inverse FFT, overlap-added
    /// against the previous call's tail.
    pub fn process_chunk(&mut self, input: &[f32], output: &mut [f32]) {
        let chunk = input.len();
        debug_assert_eq!(output.len(), chunk);
        debug_assert!(chunk + self.ir_len <= self.fft_size + 1, "chunk/ir_len exceed this convolver's own fft_size — linear, non-circular convolution requires fft_size >= chunk + ir_len - 1");

        self.chunk_re[..chunk].copy_from_slice(input);
        self.chunk_re[chunk..].fill(0.0);
        self.chunk_im.fill(0.0);
        fft::fft_in_place_with_twiddles(&mut self.chunk_re, &mut self.chunk_im, &self.twiddles);

        for i in 0..self.fft_size {
            let (ar, ai) = (self.chunk_re[i], self.chunk_im[i]);
            let (br, bi) = (self.ir_fft_re[i], self.ir_fft_im[i]);
            self.chunk_re[i] = ar * br - ai * bi;
            self.chunk_im[i] = ar * bi + ai * br;
        }
        fft::ifft_real_in_place_with_twiddles(
            &mut self.chunk_re,
            &mut self.chunk_im,
            &self.twiddles,
        );

        let tail_len = self.tail.len();
        for (i, out) in output.iter_mut().enumerate() {
            let from_tail = if i < tail_len { self.tail[i] } else { 0.0 };
            *out = self.chunk_re[i] + from_tail;
        }
        for j in 0..tail_len {
            let from_new = self.chunk_re.get(chunk + j).copied().unwrap_or(0.0);
            let from_old_tail = if chunk + j < tail_len {
                self.tail[chunk + j]
            } else {
                0.0
            };
            self.tail_scratch[j] = from_new + from_old_tail;
        }
        std::mem::swap(&mut self.tail, &mut self.tail_scratch);
    }
}

/// One channel of Linear Phase processing: `CHUNK` staging around a
/// `current` convolver and a `spare` that runs alongside it only during
/// the chunk a queued impulse-response update crossfades in.
pub struct LinearPhaseChannel {
    chunk: usize,
    current: OverlapAddConvolver,
    spare: OverlapAddConvolver,
    pending_ir: Vec<f32>,
    pending_ir_valid: bool,
    input_staging: Vec<f32>,
    input_filled: usize,
    output_queue: VecDeque<f32>,
    chunk_out_current: Vec<f32>,
    chunk_out_spare: Vec<f32>,
}

impl LinearPhaseChannel {
    /// `max_block_frames` sizes `output_queue`'s capacity so it never
    /// grows inside `process` (no allocation on the audio thread); one
    /// call can swell it by up to a block before draining.
    pub fn new(ir_len: usize, chunk: usize, max_block_frames: usize) -> Self {
        // Pre-filled with `output_queue_padding_samples` of silence: output
        // can lag input by up to `chunk - 1` samples, and this guarantees
        // `process` never pops an unproduced sample.
        let padding = output_queue_padding_samples();
        // `+ chunk` for rounding slack on top of the worst-case swell.
        let mut output_queue = VecDeque::with_capacity(padding + max_block_frames + chunk);
        output_queue.resize(padding, 0.0);
        Self {
            chunk,
            current: OverlapAddConvolver::new(ir_len, chunk),
            spare: OverlapAddConvolver::new(ir_len, chunk),
            pending_ir: vec![0.0; ir_len],
            pending_ir_valid: false,
            input_staging: vec![0.0; chunk],
            input_filled: 0,
            output_queue,
            chunk_out_current: vec![0.0; chunk],
            chunk_out_spare: vec![0.0; chunk],
        }
    }

    /// Sets the initial impulse response with no crossfade, for a fresh
    /// entry into Linear Phase mode.
    pub fn set_initial_impulse_response(&mut self, ir: &[f32]) {
        self.current.set_impulse_response(ir);
        self.current.reset();
        self.pending_ir_valid = false;
    }

    /// Queues `ir` to take effect with a one-chunk crossfade at the next
    /// chunk boundary, overwriting any not-yet-applied one.
    pub fn queue_pending_ir(&mut self, ir: &[f32]) {
        self.pending_ir.copy_from_slice(ir);
        self.pending_ir_valid = true;
    }

    /// Processes `input` into `output` (same length, any length): stages
    /// into chunks, convolves each full one (applying a queued update
    /// once, crossfaded), and drains what `output` asks for.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        debug_assert_eq!(input.len(), output.len());
        for &sample in input {
            self.input_staging[self.input_filled] = sample;
            self.input_filled += 1;
            if self.input_filled == self.chunk {
                self.flush_chunk();
                self.input_filled = 0;
            }
        }
        for out in output.iter_mut() {
            *out = self.output_queue.pop_front().unwrap_or(0.0);
        }
    }

    fn flush_chunk(&mut self) {
        let crossfading = self.pending_ir_valid;
        if crossfading {
            self.spare.reset();
            self.spare.set_impulse_response(&self.pending_ir);
            self.pending_ir_valid = false;
        }

        self.current
            .process_chunk(&self.input_staging, &mut self.chunk_out_current);
        if crossfading {
            self.spare
                .process_chunk(&self.input_staging, &mut self.chunk_out_spare);
            for i in 0..self.chunk {
                let t = (i + 1) as f32 / self.chunk as f32;
                self.output_queue
                    .push_back(self.chunk_out_current[i] * (1.0 - t) + self.chunk_out_spare[i] * t);
            }
            std::mem::swap(&mut self.current, &mut self.spare);
        } else {
            self.output_queue
                .extend(self.chunk_out_current.iter().copied());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_bands() -> [BandDesignParams; 1] {
        [BandDesignParams {
            kind: None,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.0,
            stage_count: 1,
        }]
    }

    #[test]
    fn combined_magnitude_is_unity_when_every_band_is_off() {
        for freq in [50.0, 500.0, 5000.0, 15000.0] {
            let m = combined_magnitude_linear(&identity_bands(), freq, 48_000.0);
            assert!(
                (m - 1.0).abs() < 1e-4,
                "expected unity gain at {freq}Hz with every band off, got {m}"
            );
        }
    }

    #[test]
    fn combined_magnitude_reflects_an_active_peaking_boost() {
        let bands = [BandDesignParams {
            kind: Some(FilterKind::Peaking),
            freq_hz: 1000.0,
            gain_db: 12.0,
            q: 1.0,
            stage_count: 1,
        }];
        let at_center = combined_magnitude_linear(&bands, 1000.0, 48_000.0);
        let far_away = combined_magnitude_linear(&bands, 50.0, 48_000.0);
        assert!(
            at_center > 3.0,
            "expected a strong boost near the peaking band's own center, got {at_center}"
        );
        assert!(
            (far_away - 1.0).abs() < 0.2,
            "expected near-unity gain far from a narrow peaking band, got {far_away}"
        );
    }

    #[test]
    fn an_all_off_design_is_a_clean_centered_impulse() {
        let ir_len = 512;
        let window = blackman_harris_window(ir_len);
        let mut out = vec![0.0; ir_len];
        let mut scratch = vec![0.0; ir_len];
        design_impulse_response(&identity_bands(), 48_000.0, &window, &mut out, &mut scratch);

        let (peak_i, &peak_v) = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .unwrap();
        assert_eq!(
            peak_i,
            ir_len / 2,
            "expected the identity design's peak at the centered position"
        );
        assert!(peak_v > 0.9, "expected the centered peak to sit near the window's own near-unity center value, got {peak_v}");
        let energy_elsewhere: f32 = out
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != peak_i)
            .map(|(_, v)| v.abs())
            .sum();
        assert!(energy_elsewhere < 0.5, "expected the identity design's energy to be overwhelmingly concentrated at its own center tap, got {energy_elsewhere} elsewhere");
    }

    #[test]
    fn overlap_add_convolver_matches_direct_convolution() {
        let ir_len = 32;
        let chunk = 16;
        let ir: Vec<f32> = (0..ir_len).map(|i| (-(i as f32) * 0.2).exp()).collect();
        let input: Vec<f32> = (0..chunk * 5).map(|i| (i as f32 * 0.37).sin()).collect();

        // Direct (naive) convolution, as the reference.
        let mut expected = vec![0.0_f32; input.len()];
        for n in 0..expected.len() {
            let mut acc = 0.0;
            for (k, &h) in ir.iter().enumerate() {
                if k <= n {
                    acc += h * input[n - k];
                }
            }
            expected[n] = acc;
        }

        let mut conv = OverlapAddConvolver::new(ir_len, chunk);
        conv.set_impulse_response(&ir);
        let mut actual = vec![0.0_f32; input.len()];
        for (in_chunk, out_chunk) in input.chunks(chunk).zip(actual.chunks_mut(chunk)) {
            conv.process_chunk(in_chunk, out_chunk);
        }

        for i in 0..actual.len() {
            assert!(
                (actual[i] - expected[i]).abs() < 1e-3,
                "sample {i}: got {}, expected {}",
                actual[i],
                expected[i]
            );
        }
    }

    /// Drives `channel` like a real host: repeated calls of a fixed,
    /// chunk-misaligned block size, the only way to exercise the chunk
    /// latency accounting (one giant call hides it).
    fn stream_process(
        channel: &mut LinearPhaseChannel,
        input: &[f32],
        block_size: usize,
    ) -> Vec<f32> {
        let mut output = vec![0.0_f32; input.len()];
        let mut pos = 0;
        while pos < input.len() {
            let end = (pos + block_size).min(input.len());
            channel.process(&input[pos..end], &mut output[pos..end]);
            pos = end;
        }
        output
    }

    #[test]
    fn linear_phase_channel_round_trips_an_identity_filter_after_its_own_latency() {
        let ir_len = 512;
        let window = blackman_harris_window(ir_len);
        let mut ir = vec![0.0; ir_len];
        let mut scratch = vec![0.0; ir_len];
        design_impulse_response(&identity_bands(), 48_000.0, &window, &mut ir, &mut scratch);

        let mut channel = LinearPhaseChannel::new(ir_len, CHUNK, 512);
        channel.set_initial_impulse_response(&ir);

        let n = 4096;
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin()).collect();
        // 73: an arbitrary, deliberately chunk-misaligned host block size.
        let output = stream_process(&mut channel, &input, 73);

        let latency = total_latency_samples(ir_len) as usize;
        // `i` feeds the expected-value formula, so `enumerate()` wouldn't
        // simplify this.
        #[allow(clippy::needless_range_loop)]
        for i in 1000..n - 10 {
            let expected = ((i - latency) as f32 * 0.05).sin();
            assert!(
                (output[i] - expected).abs() < 0.05,
                "sample {i}: got {}, expected ~{expected} (latency={latency})",
                output[i]
            );
        }
    }

    #[test]
    fn latency_matches_the_measured_impulse_response_peak() {
        for &ir_len in &PRECISION_IR_LENS {
            let window = blackman_harris_window(ir_len);
            let mut ir = vec![0.0; ir_len];
            let mut scratch = vec![0.0; ir_len];
            design_impulse_response(&identity_bands(), 48_000.0, &window, &mut ir, &mut scratch);

            let mut channel = LinearPhaseChannel::new(ir_len, CHUNK, 512);
            channel.set_initial_impulse_response(&ir);

            let n = ir_len * 4;
            let mut impulse_in = vec![0.0_f32; n];
            impulse_in[0] = 1.0;
            let out = stream_process(&mut channel, &impulse_in, 73);

            let (peak_i, _) = out
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
                .unwrap();
            assert_eq!(
                peak_i,
                total_latency_samples(ir_len) as usize,
                "ir_len {ir_len}: measured peak position must match total_latency_samples"
            );
        }
    }

    #[test]
    fn a_realistically_streamed_block_size_never_underflows_the_output_queue() {
        // Too little padding would make `process` return phantom zeros and
        // break the round trip; repeated across every precision and a large
        // block.
        for &ir_len in &PRECISION_IR_LENS {
            let window = blackman_harris_window(ir_len);
            let mut ir = vec![0.0; ir_len];
            let mut scratch = vec![0.0; ir_len];
            design_impulse_response(&identity_bands(), 48_000.0, &window, &mut ir, &mut scratch);

            let mut channel = LinearPhaseChannel::new(ir_len, CHUNK, 4096);
            channel.set_initial_impulse_response(&ir);

            let n = ir_len * 6;
            let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin()).collect();
            let output = stream_process(&mut channel, &input, 4096);

            let latency = total_latency_samples(ir_len) as usize;
            #[allow(clippy::needless_range_loop)]
            for i in (ir_len * 2)..n - 10 {
                let expected = ((i - latency) as f32 * 0.05).sin();
                assert!(
                    (output[i] - expected).abs() < 0.05,
                    "ir_len {ir_len}, sample {i}: got {}, expected ~{expected}",
                    output[i]
                );
            }
        }
    }

    #[test]
    fn queuing_a_new_ir_crossfades_more_smoothly_than_a_hard_switch() {
        // A flat threshold on the raw delta doesn't work: the boosted
        // filter's output naturally swings more. Compare against a hard,
        // un-crossfaded switch at the same point instead.
        let ir_len = 512;
        let window = blackman_harris_window(ir_len);
        let mut ir_flat = vec![0.0; ir_len];
        let mut scratch = vec![0.0; ir_len];
        design_impulse_response(
            &identity_bands(),
            48_000.0,
            &window,
            &mut ir_flat,
            &mut scratch,
        );

        let boosted_bands = [BandDesignParams {
            kind: Some(FilterKind::Peaking),
            freq_hz: 1000.0,
            gain_db: 12.0,
            q: 1.0,
            stage_count: 1,
        }];
        let mut ir_boosted = vec![0.0; ir_len];
        design_impulse_response(
            &boosted_bands,
            48_000.0,
            &window,
            &mut ir_boosted,
            &mut scratch,
        );

        let n = CHUNK * 6;
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin()).collect();

        let mut crossfaded = LinearPhaseChannel::new(ir_len, CHUNK, 512);
        crossfaded.set_initial_impulse_response(&ir_flat);
        let mut out_crossfaded = vec![0.0_f32; n];
        crossfaded.process(&input[..CHUNK * 2], &mut out_crossfaded[..CHUNK * 2]);
        crossfaded.queue_pending_ir(&ir_boosted);
        crossfaded.process(&input[CHUNK * 2..], &mut out_crossfaded[CHUNK * 2..]);

        let mut hard = LinearPhaseChannel::new(ir_len, CHUNK, 512);
        hard.set_initial_impulse_response(&ir_flat);
        let mut out_hard = vec![0.0_f32; n];
        hard.process(&input[..CHUNK * 2], &mut out_hard[..CHUNK * 2]);
        hard.set_initial_impulse_response(&ir_boosted); // a hard swap: no crossfade, straight to the reference implementation would-be worst case
        hard.process(&input[CHUNK * 2..], &mut out_hard[CHUNK * 2..]);

        assert!(
            out_crossfaded.iter().all(|s| s.is_finite()),
            "expected finite output through a mid-stream IR crossfade"
        );

        // The output index where the crossfade chunk's new content begins:
        // the padding, then chunks 0 and 1 (still flat), so chunk 2 starts
        // at `padding + 2 * chunk`.
        let boundary = output_queue_padding_samples() + CHUNK * 2;
        let jump_at = |buf: &[f32], i: usize| (buf[i] - buf[i - 1]).abs();
        let crossfaded_jump = jump_at(&out_crossfaded, boundary);
        let hard_jump = jump_at(&out_hard, boundary);
        assert!(
            crossfaded_jump < hard_jump * 0.5,
            "expected crossfading to meaningfully reduce the discontinuity right at the switch boundary vs. a hard switch, got crossfaded={crossfaded_jump} hard={hard_jump}"
        );
    }
}
