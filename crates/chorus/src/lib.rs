//! A stereo chorus: each channel is read from its own modulated delay line, the two
//! modulations a set phase apart, mixed with the dry signal by the house dry/wet law
//! (`mix_law::dry_wet_gains`) under a smoothed mix.
//!
//! The shape is `warmth::Warmth`'s: the character is set with [`Chorus::set`], the knob
//! travels with each block ([`Chorus::process_stereo`]'s `mix`). Settings are a
//! `#[non_exhaustive]` struct so a field added later (voices, feedback, tone, tempo sync)
//! breaks no caller: start from `Default` or a named constructor and assign fields.
//!
//! A block runs in four steps, which [`Chorus::process_stereo`] chains over fixed stack
//! chunks: [`Chorus::begin`] (the mix target; says whether the mix rests at 0),
//! [`Chorus::render_wet`] (the delayed signal alone, or [`Chorus::skip_wet`] when idle) and
//! [`Chorus::mix`] (the ramped dry/wet blend). A plugin with its own wet chain (filters,
//! width) runs the steps itself and puts that chain between the last two.
//!
//! A [`Voicing`] gives a chorus up to [`MAX_TAPS`] taps per side, a sine or triangle sweep and
//! a cross-feed. The one-tap sine voicing of `Default` and `electric_piano()` keeps its
//! `delay_line::Lfo` arithmetic bit for bit; any other voicing sweeps from one shared `f64`
//! phase, and there the depth is scaled by `min(1, 2 Hz / rate)` (a fast rate cannot swing
//! the pitch by semitones; the caller glides the rate it sets) and a change of depth glides
//! over [`DEPTH_GLIDE_MS`] (the first depth, set before any audio, snaps).
//!
//! Real-time safe: everything is allocated in [`Chorus::new`].

use delay_line::{DelayLine, Lfo};
use mix_law::dry_wet_gains;

/// The longest delay the lines are sized for, base plus depth, in milliseconds.
pub const MAX_DELAY_MS: f32 = 40.0;
/// The mix moves to a new target in a straight line over this long.
pub const MIX_RAMP_MS: f32 = 10.0;

/// Most taps one side can read.
pub const MAX_TAPS: usize = 3;
/// How much of the other side's wet [`ChorusSettings::wide`] subtracts from each side.
pub const WIDE_CROSS_FEED: f32 = 0.5;
/// A changed depth moves to its new value in a straight line over this long.
pub const DEPTH_GLIDE_MS: f32 = 20.0;

const RATE_RANGE: (f32, f32) = (0.01, 10.0);
/// Frames per stack chunk of `process_stereo`.
const CHUNK: usize = 256;

/// The shape of the sweep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Sine,
    Triangle,
}

impl Shape {
    /// The sweep at `cycles` (any value; its fraction counts), -1..1, 0 at 0 and rising.
    fn wave(self, cycles: f64) -> f32 {
        let f = cycles.rem_euclid(1.0);
        match self {
            Shape::Sine => (std::f64::consts::TAU * f).sin() as f32,
            Shape::Triangle => (1.0 - 4.0 * ((f + 0.25).rem_euclid(1.0) - 0.5).abs()) as f32,
        }
    }
}

/// One tap of a side: its delay relative to the settings' base and where in the sweep it sits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tap {
    pub offset_ms: f32,
    pub phase_deg: f32,
}

/// How the wet is built from the sweep: the taps (each side reads every one, the sum scaled by
/// `1 / sqrt(count)`), the sweep's shape, a cross-feed and a trim. `Default` is the one-tap
/// sine of the piano's chorus.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Voicing {
    pub shape: Shape,
    pub taps: [Tap; MAX_TAPS],
    /// How many of `taps` count (1 to [`MAX_TAPS`]).
    pub tap_count: usize,
    /// Each side subtracts this much of the other's wet: L = wL - g * wR, R = wR - g * wL.
    /// In mono the sum keeps `1 - g` of its level.
    pub cross_feed: f32,
    /// The wet's gain (0 to 4).
    pub trim: f32,
}

impl Default for Voicing {
    fn default() -> Self {
        let tap = Tap {
            offset_ms: 0.0,
            phase_deg: 0.0,
        };
        Self {
            shape: Shape::Sine,
            taps: [tap; MAX_TAPS],
            tap_count: 1,
            cross_feed: 0.0,
            trim: 1.0,
        }
    }
}

impl Voicing {
    /// The piano's path: one sine tap at phase 0, which reads the `Lfo` pair as it always did.
    fn is_legacy(&self) -> bool {
        self.shape == Shape::Sine && self.tap_count == 1 && self.taps[0].phase_deg == 0.0
    }

    fn clamped(&self, base: f32) -> Self {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        let mut v = *self;
        v.tap_count = v.tap_count.clamp(1, MAX_TAPS);
        for t in &mut v.taps {
            t.offset_ms = finite(t.offset_ms, 0.0).clamp(-base, MAX_DELAY_MS - base);
            t.phase_deg = finite(t.phase_deg, 0.0).rem_euclid(360.0);
        }
        v.cross_feed = finite(v.cross_feed, 0.0).clamp(-1.0, 1.0);
        v.trim = finite(v.trim, 1.0).clamp(0.0, 4.0);
        v
    }
}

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
    /// How far the right channel's LFO leads the left's, in degrees (any value, wrapped;
    /// 180 inverts it).
    pub stereo_phase_deg: f32,
    pub voicing: Voicing,
}

impl Default for ChorusSettings {
    /// A moderate general-purpose chorus.
    fn default() -> Self {
        Self {
            rate_hz: 0.8,
            depth_ms: 3.0,
            base_delay_ms: 10.0,
            stereo_phase_deg: 90.0,
            voicing: Voicing::default(),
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
            voicing: Voicing::default(),
        }
    }

    /// A Juno-style chorus: triangle sweep, 7 ms, the right side inverted. `depth_ms` is
    /// half of the 3 ms maximum (5.2 cents at 0.5 Hz).
    pub fn classic() -> Self {
        let voicing = Voicing {
            shape: Shape::Triangle,
            ..Voicing::default()
        };
        Self {
            rate_hz: 0.5,
            depth_ms: 1.5,
            base_delay_ms: 7.0,
            stereo_phase_deg: 180.0,
            voicing,
        }
    }

    /// Classic's wider cousin: 7.5 ms, half of the 2.5 ms maximum, and a cross-feed of
    /// [`WIDE_CROSS_FEED`], so the mono sum keeps half its wet.
    pub fn wide() -> Self {
        let mut s = Self::classic();
        s.depth_ms = 1.25;
        s.base_delay_ms = 7.5;
        s.voicing.cross_feed = WIDE_CROSS_FEED;
        s
    }

    /// The same settings forced into what the line can hold; a non-finite field falls
    /// back to the default's.
    fn clamped(&self) -> Self {
        let d = Self::default();
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        let base = finite(self.base_delay_ms, d.base_delay_ms).clamp(0.0, MAX_DELAY_MS);
        let voicing = self.voicing.clamped(base);
        // The depth must fit around every tap.
        let room = voicing.taps[..voicing.tap_count]
            .iter()
            .map(|t| (base + t.offset_ms).min(MAX_DELAY_MS - (base + t.offset_ms)))
            .fold(f32::MAX, f32::min)
            .max(0.0);
        Self {
            rate_hz: finite(self.rate_hz, d.rate_hz).clamp(RATE_RANGE.0, RATE_RANGE.1),
            depth_ms: finite(self.depth_ms, d.depth_ms).clamp(0.0, room),
            base_delay_ms: base,
            stereo_phase_deg: finite(self.stereo_phase_deg, d.stereo_phase_deg).rem_euclid(360.0),
            voicing,
        }
    }
}

/// Delays in samples (a read position, so `1` is the sample just written): per side, per tap.
type Delays = [[f32; MAX_TAPS]; 2];

/// The delay sweep. The LFOs are read once per [`CELL`] frames and the delay moves in a
/// straight line between those readings: a sweep at a chorus's rate is smooth far past that
/// grid, and it costs a few `sin` calls per cell instead of per frame.
///
/// The LFOs run `2 * CELL - pos` frames ahead of the delay being applied (the cell after the
/// next is already read); that lead is what `advance` and a re-prime account for.
struct Sweep {
    /// Sine and cosine of the left LFO's phase (the piano's one-tap path); the right channel
    /// is their rotation by the stereo phase, so changing it never jumps.
    sin_lfo: Lfo,
    cos_lfo: Lfo,
    /// The phase in cycles every other voicing sweeps from.
    phase: f64,
    /// Delays at the start of this cell and of the next, and the per-frame step between them.
    from: Delays,
    to: Delays,
    step: Delays,
    /// Frames into the cell.
    pos: u32,
    primed: bool,
    /// The depth in ms as the cells see it: gliding from `depth_from` to `depth_to`, `glide_pos`
    /// of `glide_cells` cells in. Unknown until the first cell is read, which snaps.
    depth: f32,
    depth_from: f32,
    depth_to: f32,
    glide_pos: u32,
    glide_cells: u32,
    depth_known: bool,
}

const CELL: u32 = 16;

impl Sweep {
    fn new(sample_rate: f32) -> Self {
        Self {
            sin_lfo: Lfo::new(0.0),
            cos_lfo: Lfo::new(std::f32::consts::FRAC_PI_2),
            phase: 0.0,
            from: [[0.0; MAX_TAPS]; 2],
            to: [[0.0; MAX_TAPS]; 2],
            step: [[0.0; MAX_TAPS]; 2],
            pos: 0,
            primed: false,
            depth: 0.0,
            depth_from: 0.0,
            depth_to: 0.0,
            glide_pos: 0,
            glide_cells: ((DEPTH_GLIDE_MS * 0.001 * sample_rate / CELL as f32).round() as u32)
                .max(1),
            depth_known: false,
        }
    }

    /// The depth for this cell: `target`, reached in a straight line from where the last
    /// change found it (the first reading snaps).
    fn glided_depth(&mut self, target: f32) -> f32 {
        if !self.depth_known {
            self.depth_known = true;
            self.depth = target;
            self.depth_to = target;
            self.glide_pos = self.glide_cells;
        } else if target != self.depth_to {
            self.depth_from = self.depth;
            self.depth_to = target;
            self.glide_pos = 0;
        }
        if self.glide_pos < self.glide_cells {
            self.glide_pos += 1;
            self.depth = if self.glide_pos == self.glide_cells {
                self.depth_to
            } else {
                let t = self.glide_pos as f32 / self.glide_cells as f32;
                self.depth_from + (self.depth_to - self.depth_from) * t
            };
        }
        self.depth
    }

    /// Reads the sweep and moves it on by one cell.
    fn read_cell(&mut self, s: &ChorusSettings, sample_rate: f32) -> Delays {
        let depth_ms = self.glided_depth(s.depth_ms);
        let to_samples = sample_rate * 0.001;
        let v = &s.voicing;
        let mut out = [[0.0; MAX_TAPS]; 2];
        if v.is_legacy() {
            let sin_a = self.sin_lfo.tick(s.rate_hz, sample_rate);
            let cos_a = self.cos_lfo.tick(s.rate_hz, sample_rate);
            for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
                lfo.advance(CELL as u64 - 1, s.rate_hz, sample_rate);
            }
            let (sin_p, cos_p) = s.stereo_phase_deg.to_radians().sin_cos();
            let (base, depth) = (s.base_delay_ms * to_samples, depth_ms * to_samples);
            // A read of 1 is the sample just written, so a delay of `d` reads `d + 1`.
            out[0][0] = 1.0 + base + depth * sin_a;
            out[1][0] = 1.0 + base + depth * (sin_a * cos_p + cos_a * sin_p);
        } else {
            let cycles = self.phase;
            self.phase =
                (cycles + s.rate_hz as f64 / sample_rate as f64 * CELL as f64).rem_euclid(1.0);
            let depth = depth_ms * (2.0 / s.rate_hz).min(1.0) * to_samples;
            let right = s.stereo_phase_deg as f64 / 360.0;
            for (i, tap) in v.taps[..v.tap_count].iter().enumerate() {
                let base = (s.base_delay_ms + tap.offset_ms) * to_samples;
                let at = cycles + tap.phase_deg as f64 / 360.0;
                out[0][i] = 1.0 + base + depth * v.shape.wave(at);
                out[1][i] = 1.0 + base + depth * v.shape.wave(at + right);
            }
        }
        out
    }

    fn set_cell(&mut self, to: Delays) {
        self.from = self.to;
        self.to = to;
        for ch in 0..2 {
            for t in 0..MAX_TAPS {
                self.step[ch][t] = (self.to[ch][t] - self.from[ch][t]) / CELL as f32;
            }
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

    /// The delays of the current frame, for the first `taps` taps.
    fn now(&self, taps: usize) -> Delays {
        let p = self.pos as f32;
        let mut out = [[0.0; MAX_TAPS]; 2];
        for ((o, from), step) in out.iter_mut().zip(&self.from).zip(&self.step) {
            for ((o, from), step) in o.iter_mut().zip(from).zip(step).take(taps) {
                *o = from + step * p;
            }
        }
        out
    }

    /// Moves one frame on.
    fn tick(&mut self, s: &ChorusSettings, sample_rate: f32) {
        self.pos += 1;
        if self.pos == CELL {
            let next = self.read_cell(s, sample_rate);
            self.set_cell(next);
        }
    }

    /// Moves the oscillators `frames` on in one step.
    fn advance_oscillators(&mut self, frames: u64, s: &ChorusSettings, sample_rate: f32) {
        for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
            lfo.advance(frames, s.rate_hz, sample_rate);
        }
        self.phase =
            (self.phase + s.rate_hz as f64 / sample_rate as f64 * frames as f64).rem_euclid(1.0);
    }

    /// Moves `frames` on without reading the delays: whole cells at the cost of one read each,
    /// and a long stretch in a single step (which also lets a depth glide in flight snap).
    fn skip(&mut self, frames: u64, s: &ChorusSettings, sample_rate: f32) {
        if !self.primed {
            // Unread LFOs are exactly at the delay's time.
            self.advance_oscillators(frames, s, sample_rate);
        } else if frames < 4 * CELL as u64 {
            (0..frames).for_each(|_| self.tick(s, sample_rate));
        } else {
            let lead = 2 * CELL as u64 - self.pos as u64;
            self.advance_oscillators(frames - lead, s, sample_rate);
            self.primed = false;
            self.pos = 0;
            self.depth_known = false;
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
            sweep: Sweep::new(sample_rate),
            ramp_from: 0.0,
            ramp_to: 0.0,
            ramp_pos: ramp_len,
            ramp_len,
        }
    }

    /// Sets the character, clamped to what the line holds. The LFO keeps its phase. The
    /// delay follows a changed base or stereo phase within two cells (2 ms), so a knob that
    /// sweeps them is fine but nothing smooths a jump of the base. A changed depth glides
    /// (see the crate docs); a rate that jumps jumps the depth scale of a new voicing with it,
    /// so a caller glides the rate it sets.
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
        self.sweep = Sweep::new(self.sample_rate);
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
    /// While the mix has settled at 0 the signal is left untouched. This is [`Self::begin`],
    /// [`Self::render_wet`] (or [`Self::skip_wet`]) and [`Self::mix`] in sequence.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32], mix: f32) {
        debug_assert_eq!(left.len(), right.len());
        let idle = self.begin(mix);
        let (mut wet_l, mut wet_r) = ([0.0; CHUNK], [0.0; CHUNK]);
        for (l, r) in left.chunks_mut(CHUNK).zip(right.chunks_mut(CHUNK)) {
            if idle {
                self.skip_wet(l, r);
            } else {
                let n = l.len();
                self.render_wet(l, r, &mut wet_l[..n], &mut wet_r[..n]);
                self.mix(l, r, &wet_l[..n], &wet_r[..n]);
            }
        }
    }

    /// Starts a block: sets the mix target (non-finite reads as 0) and says whether the mix
    /// rests at 0, in which case the dry signal stays untouched and the caller runs
    /// [`Self::skip_wet`] instead of [`Self::render_wet`] and [`Self::mix`].
    pub fn begin(&mut self, mix: f32) -> bool {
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
        self.is_idle()
    }

    fn is_idle(&self) -> bool {
        self.ramp_to == 0.0 && self.ramp_pos >= self.ramp_len
    }

    /// Writes the input to the lines and renders the delayed signal alone into `wet_l` and
    /// `wet_r` (cross-feed and trim of the voicing applied); all four slices have one length.
    /// The input is not changed.
    pub fn render_wet(
        &mut self,
        left: &[f32],
        right: &[f32],
        wet_l: &mut [f32],
        wet_r: &mut [f32],
    ) {
        debug_assert!(left.len() == right.len() && left.len() == wet_l.len());
        debug_assert_eq!(left.len(), wet_r.len());
        self.sweep.ensure_primed(&self.settings, self.sample_rate);
        let v = self.settings.voicing;
        let taps = v.tap_count;
        let weight = 1.0 / (taps as f32).sqrt();
        for i in 0..left.len() {
            let delays = self.sweep.now(taps);
            self.sweep.tick(&self.settings, self.sample_rate);
            self.lines[0].write(left[i]);
            self.lines[1].write(right[i]);
            let mut wet = [0.0f32; 2];
            for (ch, w) in wet.iter_mut().enumerate() {
                // Four-point interpolation keeps the gliding delay from also sweeping a
                // low-pass (`DelayLine::read` is linear, which does).
                *w = self.lines[ch].read_lagrange3(delays[ch][0]);
                for d in &delays[ch][1..taps] {
                    *w += self.lines[ch].read_lagrange3(*d);
                }
                if taps > 1 {
                    *w *= weight;
                }
            }
            if v.cross_feed != 0.0 {
                wet = [
                    wet[0] - v.cross_feed * wet[1],
                    wet[1] - v.cross_feed * wet[0],
                ];
            }
            wet_l[i] = wet[0] * v.trim;
            wet_r[i] = wet[1] * v.trim;
        }
    }

    /// What [`Self::render_wet`] leaves in the lines and the sweep, without the wet: the same
    /// bits as rendering and discarding it, so a mix raised later hears what it would have.
    pub fn skip_wet(&mut self, left: &[f32], right: &[f32]) {
        debug_assert_eq!(left.len(), right.len());
        self.sweep.ensure_primed(&self.settings, self.sample_rate);
        for (l, r) in left.iter().zip(right) {
            self.sweep.tick(&self.settings, self.sample_rate);
            self.lines[0].write(*l);
            self.lines[1].write(*r);
        }
    }

    /// Blends `wet_l` and `wet_r` into the dry `left` and `right` in place under the ramped
    /// mix (the house law). Does nothing while the mix rests at 0.
    pub fn mix(&mut self, left: &mut [f32], right: &mut [f32], wet_l: &[f32], wet_r: &[f32]) {
        if self.is_idle() {
            return;
        }
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            let m = self.mix_now();
            self.ramp_pos = (self.ramp_pos + 1).min(self.ramp_len);
            let (dry, wet) = dry_wet_gains(m);
            *l = dry * *l + wet * wet_l[i];
            *r = dry * *r + wet * wet_r[i];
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
#[cfg(test)]
mod voicing_tests;
