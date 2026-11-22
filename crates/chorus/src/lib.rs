//! A stereo chorus: each channel is read from its own modulated delay line, the two
//! modulations a set phase apart, mixed with the dry signal by the house dry/wet law
//! (`mix_law::dry_wet_gains`) under a smoothed mix.
//!
//! The shape is `warmth::Warmth`'s: the character is set with [`Chorus::set`], the knob
//! travels with each block ([`Chorus::process_stereo`]'s `mix`). Settings are a
//! `#[non_exhaustive]` struct so a field added later (voices, feedback, tone, tempo sync)
//! breaks no caller: start from `Default` or a named constructor and assign fields.
//!
//! Real-time safe: everything is allocated in [`Chorus::new`].

use delay_line::{DelayLine, Lfo};
use mix_law::dry_wet_gains;

/// The longest delay the lines are sized for, base plus depth, in milliseconds.
pub const MAX_DELAY_MS: f32 = 40.0;
/// The mix moves to a new target in a straight line over this long.
pub const MIX_RAMP_MS: f32 = 10.0;

const RATE_RANGE: (f32, f32) = (0.01, 10.0);

/// The chorus's character. Public fields; `#[non_exhaustive]`, so other crates build one
/// from [`Default`] or a named constructor and assign what they change:
///
/// ```
/// let mut settings = chorus::ChorusSettings::electric_piano();
/// settings.rate_hz = 0.4;
/// ```
///
/// A struct literal outside this crate does not compile, so a field added later breaks
/// no caller:
///
/// ```compile_fail
/// let _ = chorus::ChorusSettings { rate_hz: 1.0, ..chorus::ChorusSettings::default() };
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct ChorusSettings {
    /// LFO rate in Hz (0.01 to 10).
    pub rate_hz: f32,
    /// How far the delay swings either side of the base, in ms (0 to the room the line
    /// leaves around the base).
    pub depth_ms: f32,
    /// The centre of the delay, in ms (0 to [`MAX_DELAY_MS`]).
    pub base_delay_ms: f32,
    /// How far the right channel's LFO leads the left's, in degrees (any value, wrapped).
    pub stereo_phase_deg: f32,
}

impl Default for ChorusSettings {
    /// A moderate general-purpose chorus.
    fn default() -> Self {
        Self {
            rate_hz: 0.8,
            depth_ms: 3.0,
            base_delay_ms: 10.0,
            stereo_phase_deg: 90.0,
        }
    }
}

impl ChorusSettings {
    /// The classic slow, wide stereo chorus of a Rhodes patch: 0.6 Hz, the delay sweeping
    /// 7 to 15 ms, the channels a quarter turn apart.
    pub fn electric_piano() -> Self {
        Self {
            rate_hz: 0.6,
            depth_ms: 4.0,
            base_delay_ms: 11.0,
            stereo_phase_deg: 90.0,
        }
    }

    /// The same settings forced into what the line can hold; a non-finite field falls
    /// back to the default's.
    fn clamped(&self) -> Self {
        let d = Self::default();
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        let base = finite(self.base_delay_ms, d.base_delay_ms).clamp(0.0, MAX_DELAY_MS);
        let room = base.min(MAX_DELAY_MS - base);
        Self {
            rate_hz: finite(self.rate_hz, d.rate_hz).clamp(RATE_RANGE.0, RATE_RANGE.1),
            depth_ms: finite(self.depth_ms, d.depth_ms).clamp(0.0, room),
            base_delay_ms: base,
            stereo_phase_deg: finite(self.stereo_phase_deg, d.stereo_phase_deg).rem_euclid(360.0),
        }
    }
}

/// The delay sweep. The two LFOs are read once per [`CELL`] frames and the delay moves
/// in a straight line between those readings: a sine at a chorus's rate is smooth far past
/// that grid, and it costs two `sin` calls per cell instead of per frame.
///
/// The LFOs run `2 * CELL - pos` frames ahead of the delay being applied (the cell after the
/// next is already read); that lead is what `advance` and a re-prime account for.
struct Sweep {
    /// Sine and cosine of the left LFO's phase; the right channel is their rotation by the
    /// stereo phase, so changing it never jumps.
    sin_lfo: Lfo,
    cos_lfo: Lfo,
    /// Delays in samples (a read position, so `1` is the sample just written) at the start of
    /// this cell and of the next, and the per-frame step between them.
    from: [f32; 2],
    to: [f32; 2],
    step: [f32; 2],
    /// Frames into the cell.
    pos: u32,
    primed: bool,
}

const CELL: u32 = 16;

impl Sweep {
    fn new() -> Self {
        Self {
            sin_lfo: Lfo::new(0.0),
            cos_lfo: Lfo::new(std::f32::consts::FRAC_PI_2),
            from: [0.0; 2],
            to: [0.0; 2],
            step: [0.0; 2],
            pos: 0,
            primed: false,
        }
    }

    /// Reads both LFOs and moves them on by one cell.
    fn read_cell(&mut self, s: &ChorusSettings, sample_rate: f32) -> [f32; 2] {
        let sin_a = self.sin_lfo.tick(s.rate_hz, sample_rate);
        let cos_a = self.cos_lfo.tick(s.rate_hz, sample_rate);
        for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
            lfo.advance(CELL as u64 - 1, s.rate_hz, sample_rate);
        }
        let (sin_p, cos_p) = s.stereo_phase_deg.to_radians().sin_cos();
        let to_samples = sample_rate * 0.001;
        let (base, depth) = (s.base_delay_ms * to_samples, s.depth_ms * to_samples);
        // A read of 1 is the sample just written, so a delay of `d` reads `d + 1`.
        [
            1.0 + base + depth * sin_a,
            1.0 + base + depth * (sin_a * cos_p + cos_a * sin_p),
        ]
    }

    fn set_cell(&mut self, to: [f32; 2]) {
        self.from = self.to;
        self.to = to;
        for ch in 0..2 {
            self.step[ch] = (self.to[ch] - self.from[ch]) / CELL as f32;
        }
        self.pos = 0;
    }

    fn ensure_primed(&mut self, s: &ChorusSettings, sample_rate: f32) {
        if !self.primed {
            self.to = self.read_cell(s, sample_rate);
            let next = self.read_cell(s, sample_rate);
            self.set_cell(next);
            self.primed = true;
        }
    }

    /// The delays of the current frame.
    fn now(&self) -> [f32; 2] {
        let p = self.pos as f32;
        [
            self.from[0] + self.step[0] * p,
            self.from[1] + self.step[1] * p,
        ]
    }

    /// Moves one frame on.
    fn tick(&mut self, s: &ChorusSettings, sample_rate: f32) {
        self.pos += 1;
        if self.pos == CELL {
            let next = self.read_cell(s, sample_rate);
            self.set_cell(next);
        }
    }

    /// Moves `frames` on without reading the delays: whole cells at the cost of one read each,
    /// and a long stretch in a single step.
    fn skip(&mut self, frames: u64, s: &ChorusSettings, sample_rate: f32) {
        if !self.primed {
            // Unread LFOs are exactly at the delay's time.
            for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
                lfo.advance(frames, s.rate_hz, sample_rate);
            }
        } else if frames < 4 * CELL as u64 {
            (0..frames).for_each(|_| self.tick(s, sample_rate));
        } else {
            let lead = 2 * CELL as u64 - self.pos as u64;
            for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
                lfo.advance(frames - lead, s.rate_hz, sample_rate);
            }
            self.primed = false;
            self.pos = 0;
        }
    }
}

/// A stereo chorus. See the crate docs.
pub struct Chorus {
    sample_rate: f32,
    settings: ChorusSettings,
    lines: [DelayLine; 2],
    sweep: Sweep,
    /// The mix ramps `ramp_from` -> `ramp_to` over `ramp_len` frames; `ramp_pos` counts
    /// them (an integer, so `advance` and block splits stay bit-exact).
    ramp_from: f32,
    ramp_to: f32,
    ramp_pos: u32,
    ramp_len: u32,
}

impl Chorus {
    /// Allocates the lines for [`MAX_DELAY_MS`] at `sample_rate`. Call in `activate`: a
    /// new rate builds a new chorus.
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = if sample_rate.is_finite() && sample_rate > 1.0 {
            sample_rate
        } else {
            48_000.0
        };
        let capacity = (MAX_DELAY_MS * 0.001 * sample_rate).ceil() as usize + 4;
        let ramp_len = ((MIX_RAMP_MS * 0.001 * sample_rate).round() as u32).max(1);
        Self {
            sample_rate,
            settings: ChorusSettings::default().clamped(),
            lines: [DelayLine::new(capacity), DelayLine::new(capacity)],
            sweep: Sweep::new(),
            ramp_from: 0.0,
            ramp_to: 0.0,
            ramp_pos: ramp_len,
            ramp_len,
        }
    }

    /// Sets the character, clamped to what the line holds. The LFO keeps its phase. The
    /// delay follows a changed base, depth or stereo phase within two cells (2 ms), so a
    /// knob that sweeps them is fine but nothing smooths a jump of the base.
    pub fn set(&mut self, settings: &ChorusSettings) {
        self.settings = settings.clamped();
    }

    /// The settings as they were clamped.
    pub fn settings(&self) -> &ChorusSettings {
        &self.settings
    }

    /// Back to the start-up state: lines silent, LFOs at their start, mix 0. The settings
    /// are kept.
    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.sweep = Sweep::new();
        self.ramp_from = 0.0;
        self.ramp_to = 0.0;
        self.ramp_pos = self.ramp_len;
    }

    /// The state `frames` of silence would have left: the LFO phase moved on, the lines
    /// holding the silence (emptied when it outlasts them), the mix ramp run on. For a host
    /// that let the plugin sleep. A long stretch moves the phase in one `f64` step, so it
    /// differs from ticking through the silence by rounding only.
    pub fn advance(&mut self, frames: u64) {
        self.sweep.skip(frames, &self.settings, self.sample_rate);
        if frames >= self.lines[0].capacity() as u64 {
            self.lines.iter_mut().for_each(DelayLine::reset);
        } else {
            for line in &mut self.lines {
                (0..frames).for_each(|_| line.write(0.0));
            }
        }
        self.ramp_pos = (self.ramp_pos as u64 + frames).min(self.ramp_len as u64) as u32;
    }

    /// Processes a stereo block in place; the slices have one length. `mix` 0..1 is the
    /// knob's target for this block (non-finite reads as 0), reached in [`MIX_RAMP_MS`]. The
    /// smoothed mix goes through the house law: from 0 to 0.5 the dry stays at full gain while
    /// the wet rises to full (the classic chorus, dry and wet in equal parts, about 3 dB
    /// louder than the dry), from 0.5 to 1 the dry fades out towards pure vibrato. A piano
    /// that wants the chorus and never the vibrato maps its Chorus knob 0..1 onto mix 0..0.5.
    /// While the mix has settled at 0 the signal is left untouched.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32], mix: f32) {
        debug_assert_eq!(left.len(), right.len());
        let target = if mix.is_finite() {
            mix.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if target != self.ramp_to {
            self.ramp_from = self.mix_now();
            self.ramp_to = target;
            self.ramp_pos = 0;
        }
        if self.ramp_to == 0.0 && self.ramp_pos >= self.ramp_len {
            // Dry, bit for bit. The lines still hear every sample, so a later raise
            // replays nothing older than the delay.
            for (l, r) in left.iter().zip(right.iter()) {
                self.lines[0].write(*l);
                self.lines[1].write(*r);
            }
            self.sweep
                .skip(left.len() as u64, &self.settings, self.sample_rate);
            return;
        }
        self.sweep.ensure_primed(&self.settings, self.sample_rate);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let m = self.mix_now();
            self.ramp_pos = (self.ramp_pos + 1).min(self.ramp_len);
            let [delay_l, delay_r] = self.sweep.now();
            self.sweep.tick(&self.settings, self.sample_rate);
            self.lines[0].write(*l);
            self.lines[1].write(*r);
            // Four-point interpolation keeps the gliding delay from also sweeping a
            // low-pass (and avoids `DelayLine::read`'s once-per-lap error at the wrap).
            let wet_l = self.lines[0].read_lagrange3(delay_l);
            let wet_r = self.lines[1].read_lagrange3(delay_r);
            let (dry, wet) = dry_wet_gains(m);
            *l = dry * *l + wet * wet_l;
            *r = dry * *r + wet * wet_r;
        }
    }

    /// The smoothed mix at the current ramp position; exactly the target once the ramp
    /// has run.
    fn mix_now(&self) -> f32 {
        if self.ramp_pos >= self.ramp_len {
            self.ramp_to
        } else {
            self.ramp_from
                + (self.ramp_to - self.ramp_from) * (self.ramp_pos as f32 / self.ramp_len as f32)
        }
    }
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod tests;
