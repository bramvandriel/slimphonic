//! The shifter's sample memory: the input as it arrived (raw), the same low-passed for
//! grains that read faster than real time (filtered), the mono sum the mark search
//! correlates, and a copy of the tracker's 12 kHz signal for its coarse pass. All are rings
//! indexed by absolute frame, sized once.

use biquad::{BiquadCascade, BiquadCoeffs};
use resampling::PlaybackSource;
use std::cell::Cell;

/// Stages of the anti-alias low-pass: 48 dB/oct, so a read at 1.41x (Character +6) folds
/// back little above its cutoff.
const AA_STAGES: usize = 4;

fn clean(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

/// One channel's ring as a source for the cubic interpolator. A read past the newest frame
/// is a bug in the latency geometry: it returns silence and is counted.
pub(crate) struct View<'a> {
    buf: &'a [f32],
    mask: usize,
    newest: u64,
    late: &'a Cell<u64>,
}

impl PlaybackSource for View<'_> {
    fn len(&self) -> usize {
        usize::MAX
    }

    #[inline]
    fn read(&self, i: i64, _release_anchor: Option<i64>) -> f32 {
        if i < 0 {
            return 0.0;
        }
        let i = i as u64;
        if i > self.newest {
            self.late.set(self.late.get() + 1);
            return 0.0;
        }
        if self.newest - i > self.mask as u64 {
            return 0.0;
        }
        self.buf[i as usize & self.mask]
    }
}

/// The decimator's group delay in decimated samples, rounded up (three Butterworth stages at
/// 0.35 of the decimated rate delay 1.93 samples at any sample rate). The history is filled
/// by whole calls up to the tracker's newest true frame, which trails the input by that
/// delay; `decimated_at` reads only samples at least this far behind the shifter's own
/// newest frame, so a sample is there however short the calls were (whole and cut agree).
const DECIMATED_LAG_SAMPLES: u64 = 2;

pub(crate) struct History {
    mask: usize,
    raw: [Vec<f32>; 2],
    filtered: [Vec<f32>; 2],
    mono: Vec<f32>,
    decimated: Vec<f32>,
    dec_mask: usize,
    decimation: u64,
    /// The index of the next decimated sample to copy in.
    dec_next: u64,
    aa: [BiquadCascade; 2],
    frames: u64,
    late: Cell<u64>,
}

impl History {
    pub fn new(capacity: usize, decimation: usize, aa: BiquadCoeffs) -> Self {
        let cap = capacity.next_power_of_two();
        let dec_cap = (cap / decimation.max(1) + 16).next_power_of_two();
        History {
            mask: cap - 1,
            raw: [vec![0.0; cap], vec![0.0; cap]],
            filtered: [vec![0.0; cap], vec![0.0; cap]],
            mono: vec![0.0; cap],
            decimated: vec![0.0; dec_cap],
            dec_mask: dec_cap - 1,
            decimation: decimation.max(1) as u64,
            dec_next: 0,
            aa: [
                BiquadCascade::new(aa, AA_STAGES),
                BiquadCascade::new(aa, AA_STAGES),
            ],
            frames: 0,
            late: Cell::new(0),
        }
    }

    pub fn reset(&mut self) {
        for ring in self.raw.iter_mut().chain(&mut self.filtered) {
            ring.fill(0.0);
        }
        self.mono.fill(0.0);
        self.decimated.fill(0.0);
        for f in &mut self.aa {
            f.reset();
        }
        self.dec_next = 0;
        self.frames = 0;
        self.late.set(0);
    }

    pub fn retune(&mut self, coeffs: BiquadCoeffs) {
        for f in &mut self.aa {
            f.set_coeffs(coeffs);
        }
    }

    pub fn decimation(&self) -> i64 {
        self.decimation as i64
    }

    /// Reads that asked for a frame the stream had not reached yet.
    pub fn late_reads(&self) -> u64 {
        self.late.get()
    }

    /// The index of the newest frame; only after a `push`.
    pub fn newest(&self) -> u64 {
        self.frames - 1
    }

    pub fn push(&mut self, l: f32, r: f32) {
        let i = self.frames as usize & self.mask;
        let x = [clean(l), clean(r)];
        for (ch, &s) in x.iter().enumerate() {
            self.raw[ch][i] = s;
            self.filtered[ch][i] = self.aa[ch].process(s);
        }
        self.mono[i] = 0.5 * (x[0] + x[1]);
        self.frames += 1;
    }

    /// Copies in the decimated samples this call's slice has beyond what is held. `newest`
    /// is the input frame of the slice's last sample, its tracker stamp; a gap (a slice that
    /// does not reach back to the last sample held) is zeros.
    pub fn ingest(&mut self, samples: &[f32], newest_frame: u64) {
        if samples.is_empty() {
            return;
        }
        let last = newest_frame / self.decimation;
        // Signed: the stamp is the true frame, so early on the slice reaches before index 0.
        let first = (last + 1) as i64 - samples.len() as i64;
        // A stream far ahead of what is held: only the ring's worth matters.
        self.dec_next = self
            .dec_next
            .max((last + 1).saturating_sub(self.dec_mask as u64 + 1));
        while self.dec_next <= last {
            let j = self.dec_next;
            let v = if j as i64 >= first {
                clean(samples[(j as i64 - first) as usize])
            } else {
                0.0
            };
            self.decimated[j as usize & self.dec_mask] = v;
            self.dec_next += 1;
        }
    }

    pub fn mono_at(&self, i: i64) -> f32 {
        if i < 0 || i as u64 > self.newest() || self.newest() - i as u64 > self.mask as u64 {
            return 0.0;
        }
        self.mono[i as usize & self.mask]
    }

    /// The decimated sample `j` (the signal at input frame `j * decimation`), zero outside what
    /// is held or not yet complete: the tracker's low-pass runs `DECIMATED_LAG_SAMPLES` behind
    /// the input, so a sample is read only once the input has passed that, whichever way the
    /// stream is cut into calls.
    pub fn decimated_at(&self, j: i64) -> f32 {
        if j < 0
            || j as u64 >= self.dec_next
            || (j as u64 + DECIMATED_LAG_SAMPLES) * self.decimation > self.newest()
        {
            return 0.0;
        }
        if self.dec_next - j as u64 > self.dec_mask as u64 {
            return 0.0;
        }
        self.decimated[j as usize & self.dec_mask]
    }

    /// The input at the fractional frame `pos`, both channels, by cubic interpolation.
    pub fn read(&self, pos: f64, filtered: bool) -> [f32; 2] {
        let i0 = pos.floor();
        let frac = (pos - i0) as f32;
        let rings = if filtered { &self.filtered } else { &self.raw };
        let newest = self.newest();
        let at = |ch: usize| {
            let view = View {
                buf: &rings[ch],
                mask: self.mask,
                newest,
                late: &self.late,
            };
            resampling::cubic_interpolate_at(&view, i0 as i64, frac, None)
        };
        [at(0), at(1)]
    }

    /// The raw input at frame `i`: the delayed dry.
    pub fn raw_at(&self, i: u64) -> [f32; 2] {
        if i > self.newest() || self.newest() - i > self.mask as u64 {
            return [0.0; 2];
        }
        let k = i as usize & self.mask;
        [self.raw[0][k], self.raw[1][k]]
    }
}
