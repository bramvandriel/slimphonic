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
//! A [`Voicing`] gives a chorus up to [`MAX_TAPS`] taps per side, a sine or triangle sweep, a
//! cross-feed, a trim and an optional fast shimmer. The plain one-tap sine voicing of `Default`
//! and `electric_piano()` keeps its `delay_line::Lfo` arithmetic bit for bit; any other voicing
//! sweeps from one shared `f64` phase, and there the depth target is scaled by
//! `min(1, 2 Hz / rate)` (a fast rate cannot swing the pitch by semitones) and a change of
//! depth or rate glides over [`DEPTH_GLIDE_MS`] (the first depth, set before any audio, snaps).
//!
//! [`Chorus::set_clock`] gives the main sweep an external tempo line ([`Clock`]: cycles at the
//! next frame and per frame, set once per segment): the phase follows it, a difference (play
//! start, a seek) is chased the shortest way round at 0.75 to 1.25 times the clock's rate and
//! never stepped, and the shimmer and the piano's plain sine voicing ignore it.
//!
//! [`Chorus::set`] edits the current voicing in place (the knobs); [`Chorus::switch_to`] moves
//! to another one: up to [`MAX_LAYERS`] voicings sound at once, each with a gain moving to 1
//! (the selected) or 0 over [`SWITCH_MS`], all reading the same lines and phases, so a switch
//! never clicks and costs one render loop, not one per voicing.
//!
//! Real-time safe: everything is allocated in [`Chorus::new`].

use delay_line::DelayLine;
use mix_law::dry_wet_gains;
use sweep::{Ramp, Sweep};

mod sweep;

/// The longest delay the lines are sized for, base plus depth, in milliseconds.
pub const MAX_DELAY_MS: f32 = 40.0;
/// The mix moves to a new target in a straight line over this long.
pub const MIX_RAMP_MS: f32 = 10.0;

/// Most taps one side can read.
pub const MAX_TAPS: usize = 3;
/// How much of the other side's wet [`ChorusSettings::wide`] subtracts from each side.
pub const WIDE_CROSS_FEED: f32 = 0.5;
/// Most voicings that sound at once while one fades into another.
pub const MAX_LAYERS: usize = 3;
/// A switch of voicing crossfades over this long.
pub const SWITCH_MS: f32 = 20.0;
/// The shimmer's rate: fixed, free-running, whatever the Rate.
pub const SHIMMER_HZ: f32 = 6.0;
/// A changed depth moves to its new value in a straight line over this long.
pub const DEPTH_GLIDE_MS: f32 = 20.0;

/// The shimmer's amplitude in the Ensemble, in ms.
const ENSEMBLE_SHIMMER_MS: f32 = 0.15;
/// Wet trims that put the three voicings within 0.5 dB of each other (stereo pink noise, wet
/// only, each at its default depth and 0.5 Hz); Classic is the reference. Measured untrimmed:
/// the Ensemble is 1.64 dB and Wide 0.96 dB louder than Classic (the taps add, and Wide's
/// cross-feed adds the other side's power).
const CLASSIC_TRIM: f32 = 1.0;
const ENSEMBLE_TRIM: f32 = 0.828;
const WIDE_TRIM: f32 = 0.896;

const RATE_RANGE: (f32, f32) = (0.01, 10.0);
/// The range a [`Clock`]'s rate is clamped to, in Hz (the free knob's is narrower).
pub const CLOCK_RATE_RANGE: (f32, f32) = (0.01, 40.0);
/// Frames per stack chunk of `process_stereo`.
const CHUNK: usize = 256;

/// The main LFO's phase as an external tempo clock gives it: at the first frame of the frames
/// rendered next, and its rate. See [`Chorus::set_clock`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    /// Cycles of the LFO at that frame (any value; its fraction counts).
    pub cycles: f64,
    pub cycles_per_frame: f64,
}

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
    /// A sine at [`SHIMMER_HZ`] added to every tap's delay, +-this many ms (0 to 2), at the
    /// taps' own phases. Free-running and not scaled by the depth or the rate: it is part of
    /// the voicing at any Depth.
    pub shimmer_ms: f32,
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
            shimmer_ms: 0.0,
        }
    }
}

impl Voicing {
    /// One sine tap at phase 0 and no shimmer: the piano's path, which reads the `Lfo` pair.
    fn is_plain_sine(&self) -> bool {
        self.shape == Shape::Sine
            && self.tap_count == 1
            && self.taps[0].phase_deg == 0.0
            && self.shimmer_ms == 0.0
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
        v.shimmer_ms = finite(v.shimmer_ms, 0.0).clamp(0.0, 2.0);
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
    /// half of the 3 ms maximum (5.2 cents at 0.5 Hz). The trim is 1: the reference the other
    /// voicings are matched to.
    pub fn classic() -> Self {
        let voicing = Voicing {
            shape: Shape::Triangle,
            trim: CLASSIC_TRIM,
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
        s.voicing.trim = WIDE_TRIM;
        s
    }

    /// Three sine taps per side (7, 10.3 and 14.1 ms, a third of a turn apart, summed at
    /// 1/sqrt(3)), the right side a quarter turn on, `depth_ms` half of the 3 ms maximum, and a
    /// 6 Hz shimmer of +-0.15 ms on every tap that runs at any Depth.
    pub fn ensemble() -> Self {
        let tap = |offset_ms, phase_deg| Tap {
            offset_ms,
            phase_deg,
        };
        let voicing = Voicing {
            shape: Shape::Sine,
            taps: [tap(0.0, 0.0), tap(3.3, 120.0), tap(7.1, 240.0)],
            tap_count: 3,
            cross_feed: 0.0,
            trim: ENSEMBLE_TRIM,
            shimmer_ms: ENSEMBLE_SHIMMER_MS,
        };
        Self {
            rate_hz: 0.5,
            depth_ms: 1.5,
            base_delay_ms: 7.0,
            stereo_phase_deg: 90.0,
            voicing,
        }
    }

    /// Whether `other` is the same voicing in the sense of a Type: the knobs (rate, depth) may
    /// differ.
    fn same_type(&self, other: &Self) -> bool {
        self.voicing == other.voicing
            && self.base_delay_ms == other.base_delay_ms
            && self.stereo_phase_deg == other.stereo_phase_deg
    }

    /// The same settings forced into what the line can hold; a non-finite field falls
    /// back to the default's.
    fn clamped(&self) -> Self {
        let d = Self::default();
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        let base = finite(self.base_delay_ms, d.base_delay_ms).clamp(0.0, MAX_DELAY_MS);
        let voicing = self.voicing.clamped(base);
        // The depth (and the shimmer) must fit around every tap.
        let room = voicing.taps[..voicing.tap_count]
            .iter()
            .map(|t| (base + t.offset_ms).min(MAX_DELAY_MS - (base + t.offset_ms)))
            .fold(f32::MAX, f32::min)
            .max(0.0);
        let room = (room - voicing.shimmer_ms).max(0.0);
        Self {
            rate_hz: finite(self.rate_hz, d.rate_hz).clamp(RATE_RANGE.0, RATE_RANGE.1),
            depth_ms: finite(self.depth_ms, d.depth_ms).clamp(0.0, room),
            base_delay_ms: base,
            stereo_phase_deg: finite(self.stereo_phase_deg, d.stereo_phase_deg).rem_euclid(360.0),
            voicing,
        }
    }
}

/// A stereo chorus. See the crate docs.
pub struct Chorus {
    sample_rate: f32,
    lines: [DelayLine; 2],
    sweep: Sweep,
    mix: Ramp,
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
            lines: [DelayLine::new(capacity), DelayLine::new(capacity)],
            sweep: Sweep::new(sample_rate, ChorusSettings::default().clamped()),
            mix: Ramp::settled(0.0, ramp_len),
        }
    }

    /// Sets the character of the current voicing, clamped to what the line holds. The LFO
    /// keeps its phase. The delay follows a changed base or stereo phase within two cells
    /// (2 ms), so a knob that sweeps them is fine but nothing smooths a jump of the base. A
    /// changed depth glides (see the crate docs). A different voicing goes through
    /// [`Self::switch_to`].
    pub fn set(&mut self, settings: &ChorusSettings) {
        self.sweep.set(settings.clamped());
    }

    /// Changes to another voicing without a click: the new one fades in over [`SWITCH_MS`]
    /// while the old one fades out (equal power), both reading the same lines and the same
    /// phases. A switch inside a fade retargets the gains; the rate is the new settings'.
    /// Before any audio it acts as [`Self::set`].
    pub fn switch_to(&mut self, settings: &ChorusSettings) {
        self.sweep.switch_to(settings.clamped());
    }

    /// Makes the main LFO follow `clock` (the plugin calls it once per segment, before
    /// [`Self::render_wet`] or [`Self::skip_wet`] of that segment's frames), or run free at
    /// `rate_hz` again with `None`, from the phase it has reached, so nothing steps.
    ///
    /// While a clock is set the phase of each cell is the clock's line. A difference between the
    /// phase running and the line (the first clock after free-running, a seek, a loop wrap
    /// that is not a whole number of cycles) is chased the shortest way round at 0.75 to 1.25
    /// times the clock's rate, never stepped: half a cycle takes two cycles of the LFO. The
    /// depth scale reads the clock's rate, clamped to [`CLOCK_RATE_RANGE`]; above 40 Hz the phase
    /// cannot keep up (it runs at most 50 Hz) and never locks. The clock is re-anchored each
    /// call, so block cuts differ only by the `f64` rounding of the caller's line. The shimmer
    /// ignores the clock, and so does the plain one-tap sine voicing (the piano's), which keeps
    /// its bits. A clock that is not a finite forward line counts as `None`. Before any audio
    /// the first clock just sets the phase. [`Self::advance`] moves the phase on at the clock's
    /// rate.
    pub fn set_clock(&mut self, clock: Option<Clock>) {
        self.sweep.set_clock(clock);
    }

    /// The current voicing's settings as they were clamped.
    pub fn settings(&self) -> &ChorusSettings {
        self.sweep.settings()
    }

    /// Back to the start-up state: lines silent, LFOs at their start, mix 0, one voicing.
    /// The current settings are kept.
    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.sweep = Sweep::new(self.sample_rate, *self.sweep.settings());
        self.mix = Ramp::settled(0.0, self.mix.len);
    }

    /// The state `frames` of silence would have left: the LFO phase moved on, the lines
    /// holding the silence (emptied when it outlasts them), the mix ramp and any switch run
    /// on. For a host that let the plugin sleep. A long stretch moves the phase in one `f64`
    /// step, so it differs from ticking through the silence by rounding only.
    pub fn advance(&mut self, frames: u64) {
        self.sweep.skip(frames);
        if frames >= self.lines[0].capacity() as u64 {
            self.lines.iter_mut().for_each(DelayLine::reset);
        } else {
            for line in &mut self.lines {
                (0..frames).for_each(|_| line.write(0.0));
            }
        }
        self.mix.advance(frames);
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
        self.mix.retarget(target);
        self.is_idle()
    }

    fn is_idle(&self) -> bool {
        self.mix.to == 0.0 && self.mix.done()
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
        self.sweep.ensure_primed();
        for i in 0..left.len() {
            self.lines[0].write(left[i]);
            self.lines[1].write(right[i]);
            let [l, r] = self.sweep.wet(&self.lines);
            wet_l[i] = l;
            wet_r[i] = r;
            self.sweep.tick();
        }
    }

    /// What [`Self::render_wet`] leaves in the lines and the sweep, without the wet: the same
    /// bits as rendering and discarding it, so a mix raised later hears what it would have.
    pub fn skip_wet(&mut self, left: &[f32], right: &[f32]) {
        debug_assert_eq!(left.len(), right.len());
        self.sweep.ensure_primed();
        for (l, r) in left.iter().zip(right) {
            self.sweep.tick();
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
            let m = self.mix.now();
            self.mix.step();
            let (dry, wet) = dry_wet_gains(m);
            *l = dry * *l + wet * wet_l[i];
            *r = dry * *r + wet * wet_r[i];
        }
    }
}

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod listen_tests;
#[cfg(test)]
mod switch_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod voicing_tests;
