//! Linear Phase mode (`plans/F.ParametricEq.md` phase 6): instead of
//! running the cascaded IIR biquads (`lib.rs`'s Standard-mode path),
//! this designs a single FIR impulse response directly from the bands'
//! combined *target* magnitude response (zero phase — every frequency
//! delayed equally, at the cost of a fixed processing latency and a
//! tendency toward pre-ringing on steep settings) and applies it via
//! FFT-based overlap-add block convolution.
//!
//! Three pieces, each independently testable:
//! - [`combined_magnitude_linear`]/[`design_impulse_response`] — turn
//!   the current band parameters into a windowed, causal impulse
//!   response, with zero heap allocation (every buffer is caller-owned
//!   scratch) so this can run from the audio thread.
//! - [`OverlapAddConvolver`] — one fixed-chunk-size FFT convolution
//!   engine, reusable per channel.
//! - [`LinearPhaseChannel`] — owns a pair of `OverlapAddConvolver`s (a
//!   live one plus a spare), input/output staging, and the crossfade
//!   between old and new impulse responses that lets a parameter change
//!   take effect without a click (`plans/F.ParametricEq.md`'s own
//!   "allowing fast parameter changes without clicking").

use std::collections::VecDeque;

use biquad::{BiquadCoeffs, FilterKind, FilterParams};

/// The internal block size every `LinearPhaseChannel` stages input into
/// and produces output from, regardless of whatever block size the host
/// actually calls `process()` with. Small and fixed (not tied to the
/// impulse response's own length) so the "wait for a full chunk before
/// any of it can be convolved" latency this adds stays small and
/// predictable at every precision setting — see `TOTAL_LATENCY_SAMPLES`.
pub const CHUNK: usize = 256;

/// The three selectable impulse-response lengths (`plans/
/// F.ParametricEq.md`'s own "at least one precision/window-size
/// setting") — already powers of two, so no rounding is needed when
/// they're used directly as an FFT design size. Reported latency scales
/// with these (`TOTAL_LATENCY_SAMPLES`): short is lower latency and
/// coarser low-frequency accuracy (fewer FFT bins below, say, 100Hz),
/// long is the reverse.
pub const PRECISION_IR_LENS: [usize; 3] = [512, 1024, 2048];

/// How many samples of silence `LinearPhaseChannel::new` front-loads
/// into its output queue — just enough that `process` never tries to
/// pop a sample that hasn't been produced yet (see that queue's own doc
/// comment). Deliberately *not* the same value as `total_latency_
/// samples`: padding by any amount `P` measurably pushes the real
/// output `ir_len / 2` samples *later* than `P` (confirmed empirically
/// — see this module's own `latency_matches_the_measured_impulse_
/// response_peak` test, which is what actually caught the first, wrong
/// assumption that these two could just be the same number), so the
/// *reported* latency has to be `P + ir_len / 2`, not `P` itself.
fn output_queue_padding_samples() -> usize {
    CHUNK - 1
}

/// Total added latency, in samples, for a `LinearPhaseChannel` built
/// with the given impulse-response length — what gets reported via
/// `clap.latency`. See `output_queue_padding_samples`'s own doc comment
/// for why this isn't simply that padding value.
pub fn total_latency_samples(ir_len: usize) -> u32 {
    (output_queue_padding_samples() + ir_len / 2) as u32
}

/// One band's parameters, as `linear_phase` needs them — a plain,
/// `lib.rs`-independent snapshot (`None` kind meaning the band is Off)
/// so this module stays testable without depending on `lib.rs`'s own
/// `BandType`/atomics.
#[derive(Clone, Copy)]
pub struct BandDesignParams {
    pub kind: Option<FilterKind>,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
    pub stage_count: usize,
}

/// The combined (series) linear-gain magnitude response of every active
/// band at `freq_hz` — the same "sum each band's own dB response, since
/// series filters multiply in linear gain" reasoning `ui::
/// parametric_eq_ui`'s own `combined_response_db` uses host-side, just
/// returning a linear amplitude (what a magnitude-only FFT design
/// target needs) rather than dB.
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
/// `out.len()` (a power of two) from `bands`' combined target magnitude
/// response, written into `out`. `window` must be the same length
/// (Blackman-Harris per the plan — see `blackman_harris_window`);
/// `scratch` is spare same-length working space. Zero heap allocation:
/// every buffer is caller-owned, so this is safe to call from the audio
/// thread.
///
/// The technique: build a real, even-symmetric (mirrored around
/// Nyquist) magnitude spectrum — real because there's no phase target,
/// even because that's what makes its inverse FFT come out real and
/// even too (`fft::ifft_real_in_place`'s own doc comment) — then
/// circularly shift the result by half its length so the (currently
/// wrapped-around-zero) peak lands in the center, ready for a
/// symmetric window to taper both edges.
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

/// A symmetric 4-term Blackman-Harris window of length `n` — a deeper,
/// cleaner stopband than a plain Hann/Blackman window (the standard
/// choice for a magnitude-designed FIR per `plans/F.ParametricEq.md`),
/// at the cost of a slightly wider main lobe (a little less sharp
/// around a steep band's own corner) — an acceptable trade for this
/// mode, which already isn't trying to be surgically precise the way a
/// long, dedicated brickwall design would be.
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

/// One fixed-chunk-size FFT overlap-add convolution engine — built for
/// a specific impulse-response length and chunk size; convolves
/// `CHUNK`-sized pieces of audio against whatever impulse response was
/// last loaded via [`set_impulse_response`](Self::set_impulse_response).
pub struct OverlapAddConvolver {
    fft_size: usize,
    ir_len: usize,
    ir_fft_re: Vec<f32>,
    ir_fft_im: Vec<f32>,
    tail: Vec<f32>,
    tail_scratch: Vec<f32>,
    chunk_re: Vec<f32>,
    chunk_im: Vec<f32>,
    /// Precomputed once, at this convolver's own fixed `fft_size` — see
    /// `fft::precompute_twiddles`'s own doc comment. Every FFT this
    /// struct runs (`set_impulse_response`'s forward transform,
    /// `process_chunk`'s forward and inverse) is at this same size, so
    /// there's never a mismatch to worry about; reused instead of each
    /// of those recomputing `cos`/`sin` from scratch every single
    /// `process_chunk` call (every `CHUNK` samples, the real-time audio
    /// thread's own hot path for Linear Phase mode).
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

    /// Loads a new impulse response (must be this convolver's own
    /// `ir_len`), zero-padded and FFT'd once so `process_chunk` doesn't
    /// have to redo that work every call. Doesn't touch `tail` — see
    /// [`reset`](Self::reset) for clearing that separately when a caller
    /// wants a clean cut rather than continuing the existing overlap
    /// state into the new filter.
    pub fn set_impulse_response(&mut self, ir: &[f32]) {
        debug_assert_eq!(ir.len(), self.ir_len);
        self.ir_fft_re[..self.ir_len].copy_from_slice(ir);
        self.ir_fft_re[self.ir_len..].fill(0.0);
        self.ir_fft_im.fill(0.0);
        fft::fft_in_place_with_twiddles(&mut self.ir_fft_re, &mut self.ir_fft_im, &self.twiddles);
    }

    /// Clears the carried-over overlap tail — call before reusing a
    /// convolver instance for an unrelated stretch of audio (this
    /// module's own crossfade swap does this for whichever instance is
    /// about to become the new "spare").
    pub fn reset(&mut self) {
        self.tail.fill(0.0);
    }

    /// Convolves exactly `input.len()` samples (must be this
    /// convolver's own `chunk` size) against the current impulse
    /// response, via one forward FFT, a complex multiply, and one
    /// inverse FFT — writing `output.len()` (`== input.len()`) samples
    /// via overlap-add against the tail carried from the previous call.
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

/// One channel's worth of Linear Phase processing: input/output staging
/// at `CHUNK` granularity (independent of whatever block size the host
/// calls `process()` with) around a pair of [`OverlapAddConvolver`]s —
/// `current` (always live) and `spare` (idle except during the exact
/// chunk a queued impulse-response update takes effect, when both run
/// side by side and their outputs crossfade — see [`process`](Self::process)).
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
    /// `max_block_frames` bounds how large a single `process` call's own
    /// `input`/`output` slices will ever be (`lib.rs`'s own
    /// `MAX_BLOCK_FRAMES`) — needed only to size `output_queue`'s
    /// reserved capacity generously enough up front that it can never
    /// need to grow (reallocate) from inside `process` itself, which
    /// would violate this plugin's own "no allocation on the audio
    /// thread" rule. A single call can temporarily swell the queue by
    /// up to roughly that many samples (pushing a whole block's worth
    /// of newly produced output before draining any of it) before
    /// settling back down to its steady-state depth (`total_latency_
    /// samples`) once drained.
    pub fn new(ir_len: usize, chunk: usize, max_block_frames: usize) -> Self {
        // Pre-filled with `output_queue_padding_samples` worth of
        // silence — a chunk only ever gets flushed once `chunk` input
        // samples have arrived, so freshly produced output can lag
        // freshly arrived input by up to `chunk - 1` samples at any
        // given moment (`N` fed vs `N` asked-for-drained, `floor(N /
        // chunk) * chunk` actually produced). Front-loading that same
        // amount of silence into the queue up front guarantees
        // `process` never tries to pop a sample that hasn't been
        // produced yet — see `a_realistically_streamed_block_size_
        // never_underflows_the_output_queue`, which would catch it if
        // this padding were ever wrong.
        let padding = output_queue_padding_samples();
        // `+ chunk` for rounding slack (a flush can land just past a
        // block boundary) on top of the worst-case single-block swell
        // described in this fn's own doc comment above.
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

    /// Sets the impulse response `current` starts with, with no
    /// crossfade — for first-time setup (entering Linear Phase mode
    /// fresh) where there's no prior audio-domain state worth
    /// preserving continuity with, the same "just snap directly" rule
    /// `lib.rs`'s own `build_bands_at_rate` follows for a fresh
    /// `activate()`.
    pub fn set_initial_impulse_response(&mut self, ir: &[f32]) {
        self.current.set_impulse_response(ir);
        self.current.reset();
        self.pending_ir_valid = false;
    }

    /// Queues `ir` to take effect (with a one-chunk crossfade) at the
    /// next internal chunk boundary `process` reaches — overwrites any
    /// not-yet-applied previously queued one, so only the latest
    /// parameter state ever actually gets designed into the running
    /// filter.
    pub fn queue_pending_ir(&mut self, ir: &[f32]) {
        self.pending_ir.copy_from_slice(ir);
        self.pending_ir_valid = true;
    }

    /// Processes `input` into `output` (same length, any length — not
    /// tied to `chunk`): stages into fixed-size chunks, convolves each
    /// full one (applying any queued impulse-response update exactly
    /// once, crossfaded over that one chunk), and drains as many
    /// produced samples as `output` asks for. Every input sample
    /// eventually comes out some chunks later — see
    /// `total_latency_samples`.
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

    /// Drives `channel` the way a real host does: repeated `process`
    /// calls of a fixed (deliberately chunk-*mis*aligned) block size,
    /// never one giant call — the only way to actually exercise (and
    /// catch a bug in) the "wait for a full internal chunk before any
    /// of it can be produced" latency accounting `LinearPhaseChannel::
    /// new`'s own doc comment describes; feeding everything in one call
    /// hides that entirely, since by the time anything gets drained,
    /// every chunk boundary the input could ever reach has already been
    /// flushed.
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
        // `i` itself feeds the expected-value formula below (not just
        // an index into `output`), so `enumerate()` wouldn't simplify
        // this.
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
        // If `total_latency_samples`'s own padding (`LinearPhaseChannel
        // ::new`) were ever too small, `process` would start silently
        // returning phantom zeros instead of real (delayed) output,
        // permanently smearing every sample after that point — which
        // would show up here as a broken round trip, the same check
        // `linear_phase_channel_round_trips_an_identity_filter_after_
        // its_own_latency` already makes, just repeated across every
        // precision option and a worst-case-ish large single block.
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
        // A flat threshold on the raw sample-to-sample delta doesn't
        // work here: the boosted filter's own steady-state output has
        // a naturally larger swing than the flat one (a real,
        // expected effect of the +12dB boost, nothing to do with
        // whether the switch itself was smooth). Compare against a
        // hard, un-crossfaded switch at the exact same point instead —
        // crossfading should meaningfully reduce the worst jump
        // relative to that reference, not just stay under some
        // arbitrary absolute number.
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

        // The exact output index where the crossfade chunk's own new
        // content begins: `output_queue_padding_samples` leading zeros,
        // then `chunk` samples per already-flushed chunk (0 and 1, both
        // still all-flat), so chunk 2 (the one `queue_pending_ir`
        // affects) starts at `padding + 2 * chunk` — not the "worst
        // jump anywhere" (which is dominated by the boosted signal's
        // own naturally larger swing far from the switch, identical in
        // both versions and unrelated to how smooth the switch itself
        // was).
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
