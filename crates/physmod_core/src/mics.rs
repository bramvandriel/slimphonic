//! Microphones (plan 9, 28, 29): one or two mics placed around, over or
//! inside the cabinet, each Omni or Cardioid with a Level.
//!
//! Every gain is a smooth function of the mic's signed distance s to the
//! outline (Size units, `canvas::Outline::signed_distance`; s < 0 inside),
//! so a mic dragged across the outline never steps (test 17). With
//! w_in = smoothstep(0.1, -0.1, s) (1 deep inside, 0 outside):
//!
//! - *Body*: 0 dB outside, falling to -6 dB deep inside; each mode
//!   weighted by how near the mic is to that mode's nearest antinode (the
//!   body's own job, `body::listener_weights`); +3 dB above 1 kHz within
//!   0.1 Size of a hole when inside.
//! - *Directs* (the strings' bridge force and the Mechanics send):
//!   `DIRECT_GAIN_DB` outside (Bram #3's -10 dB re the body, not plan 9's
//!   -18: the directs stand in for the dense radiating modes the 32-mode
//!   body lacks), `DIRECT_INSIDE_DB` deep inside, through the Upright's
//!   case leak outside only (inside the case nothing leaks).
//! - *Distance*: 1 / (1 + s)^0.25 for s > 0 on everything (a make-up
//!   gain on the 1 / (1 + s) spreading, `DISTANCE_EXP`), and a first-order
//!   low-pass falling from 20 kHz at s = 0.5 to 6 kHz at s = 5 (voicing,
//!   far beyond air absorption, so "far" is audible; continued above
//!   20 kHz closer in, so it never switches on in a step).
//! - *Cardioid*: off-axis -6 dB x (1 - cos a) / 2 per source (the body's
//!   centre, the bridge, each rattle), and the proximity effect, a low
//!   shelf below 150 Hz, +6 dB at the source fading to 0 at 0.5 Size from
//!   it. Plan 9 measures that from the outline; here each source's own
//!   distance sets it: the body's low modes (the only ones the shelf
//!   reaches) radiate from its centre, the breathing modes' antinode, and
//!   the directs from the bridge. From the outline, the Init pair's +4.2
//!   dB lifted the body's 110 and 190 Hz "tok" 1.3-1.8 dB past the limit
//!   Bram #3 set (`tests/exciter_character.rs`) and darkened every note;
//!   from the sources, a mic at the board's edge lifts little and one
//!   brought in over the board lifts it all.
//!
//! - *Lid* (the Grand's, a property of the body: `body::radiation_toward`):
//!   how the body radiates toward the mic, a high shelf above
//!   `body::LID_CORNER_HZ` and a small level, on everything the channel
//!   hears, fading out as the mic goes inside the case.
//!
//! Stereo (plan 9): with two mics, mic 1 is the left channel and mic 2
//! the right, each mono. With one, both channels are mic 1: the body
//! dual-mono, the directs and clinks panned by where they sit across from
//! the mic (constant power, 0 dB each side at the centre, at most half
//! way to a side). The directs come from the latest note's place along
//! the bridge (Key spread), gliding there over 20 ms, not per voice.
//!
//! Delays. Sound takes distance / 343 m/s to each mic, but only the
//! differences are heard: the nearer mic's channel arrives at once, the
//! farther one late by the difference in their distances to the body's
//! centre (so two mics comb when summed, as real ones do). Delaying every
//! path by its whole distance added latency a played instrument shouldn't
//! have (91 samples at 48 kHz for the phase-1 mic; up to 44 ms for a far
//! mic on a big box). The directs and clinks arrive with their channel's
//! body: the directs stand in for the body's own top, and a separate
//! bridge-to-mic delay combed each note's fundamental by up to 8 dB, key
//! by key (phase 1). Every gain and delay glides over 20 ms, per sample.

use delay_line::DelayLine;

use crate::body::Listener;
use crate::canvas::{self, Outline};
use crate::params::{self, mic, ParamValues, MAX_MICS, MAX_RATTLES};

/// Speed of sound (m/s).
pub const SPEED_OF_SOUND: f64 = 343.0;
/// The distance law's exponent: a mic s Size out hears 1 / (1 + s)^this.
/// Spreading alone is 1, but then a mic dragged out mostly turned the
/// instrument down, the far end 15 dB under the close pair, as if each
/// mic had no make-up gain (Bram's play test #9). At 0.25 the far end
/// sits 4 dB down, and moving a mic changes the sound (the balance of
/// body, strings and mechanics, the proximity bass, the far low-pass, the
/// comb, the lid) more than the level.
const DISTANCE_EXP: f64 = 0.25;
/// Each Shape's level deep inside its case re outside (dB, fading in with
/// w_in), so a mic taken inside changes the sound, not mainly the level:
/// the Inside setup at Level 0 within ~2 LU of the Close pair's Init A3.
/// The open boards (Upright, Grand) put the strings' directs at -6 dB
/// inside against -10 to -18 out, over a body their Shape trim lifts
/// (`instrument::SHAPE_OUTPUT_TRIM_DB`): inside they played 5 and 10 LU
/// over the pair; Rounded and Violin 3 and 2 under (`tests/mics.rs`
/// `diag_mic_setups`). The open boards' values come down with the trim's
/// rise that their acceleration tilt took (`body::acceleration_tilt`);
/// the Violin's 2 dB since its A0 and B1 pair radiate less
/// (`body::VIOLIN_B1_RADIATION`), so inside the strings stand out more.
const INSIDE_LEVEL_DB: [f64; crate::bridge::Template::COUNT] = [-9.0, 3.3, 2.3 - 2.0, -12.6, -10.0];
/// The string directs outside the cabinet, re the body's level. Plan 9
/// says -18 dB, but the directs also stand in for the dense radiating
/// modes the 32-mode body lacks above ~1 kHz: at -18 dB the body's two
/// lowest modes sat 32 dB over the string's own spectrum, where the
/// exciters differ, and the four exciter pills sounded alike (Bram #3).
/// The Upright, whose dense residual radiates the top itself, takes its
/// directs down to -18 dB on top of this (`body::UPRIGHT_DIRECT_DB`).
pub const DIRECT_GAIN_DB: f64 = -10.0;
/// The directs and the body deep inside the cabinet (plan 9): both -6 dB,
/// the strings as loud as the board right over them.
pub const DIRECT_INSIDE_DB: f64 = -6.0;
pub const BODY_INSIDE_DB: f64 = -6.0;
/// The mechanics layer inside the cabinet, on top of the directs' own
/// inside level: the mic is a few centimetres from the pick or hammer.
pub const MECHANICS_INSIDE_DB: f64 = 12.0;
/// w_in's blend: inside from s < -0.1, outside from s > 0.1 (Size).
const ZONE_BLEND: f64 = 0.1;
/// Cardioid off-axis loss at the back (plan 9: voicing, not a null).
const OFF_AXIS_DB: f64 = -6.0;
/// The proximity shelf: +6 dB below 150 Hz at a source, gone at 0.5 Size
/// from it.
const PROXIMITY_DB: f64 = 6.0;
const PROXIMITY_HZ: f64 = 150.0;
const PROXIMITY_REACH: f64 = 0.5;
/// Inside, near a hole: +3 dB above 1 kHz within 0.1 Size of it.
const HOLE_DB: f64 = 3.0;
const HOLE_HZ: f64 = 1_000.0;
const HOLE_REACH: f64 = 0.1;
/// The far low-pass: 20 kHz at s = 0.5 Size, 6 kHz at s = 5 Size, a power
/// law in s between (and beyond, both ways).
const FAR_HZ: (f64, f64) = (20_000.0, 6_000.0);
/// A 1-mic pan reaches its widest at this far across from the mic (Size),
/// and its widest is this share of a hard pan: one mic places the strings
/// a little to one side (-5.3 / +2.3 dB), never in one channel alone.
const PAN_REACH: f64 = 0.5;
const PAN_WIDTH: f64 = 0.5;
/// DC blocker corner (plan 3).
const DC_BLOCK_HZ: f64 = 15.0;
/// Gains, delays and filters glide to their targets with this time
/// constant (s): a dragged or automated mic never zippers.
const SMOOTHING_S: f64 = 0.02;
/// Longest inter-mic delay (s): two mics on opposite sides at the far
/// end of the far zone on a 3 m box, 3 x (5 + 0.7) x 2 / 343 m/s = 0.1 s.
const MAX_DELAY_S: f64 = 0.11;
/// The whole mic stage's trim (dB): it puts the Init A3 at v100 where the
/// phase-1 mic played it (`instrument::INIT_PEAK_DBFS`; Bram #13 judges
/// by loudness). Without it the Init pair (1 / 1.15 for its 0.15 Size,
/// the per-mode nearness weights) played the Rounded 2.0 / 2.5 dB under
/// the phase-1 peak (Eco / High). +1.6 dB matched the peaks but lifted
/// the loudest single v127 note (`diag_headroom_survey`: Eco Rounded
/// hammer, G3 at 17.5 cm) to -5.9 dBFS, over the output stage's -6 dB
/// knee; +1.2 keeps it at -6.3, phase 1's margin. Measured with it
/// (`tests/mics.rs`, `tests/cabinet.rs`): Rounded Init -20.9 / -21.7 dBFS
/// peak (phase 1 -20.8 / -21.0), -35.8 / -35.9 LUFS (-35.6 / -35.6).
/// 0.3 since the distance law's make-up (`DISTANCE_EXP`): the Init pair's
/// 0.15 Size now costs 0.3 dB, not 1.2.
pub const MIC_TRIM_DB: f64 = 0.3;

/// One mic's knobs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MicSpec {
    pub angle_deg: f64,
    /// The distance travel (`canvas::radius_for_travel`).
    pub travel: f64,
    pub aim_deg: f64,
    pub cardioid: bool,
    pub level_db: f64,
}

impl MicSpec {
    pub fn from_params(p: &ParamValues, slot: usize) -> Self {
        let get = |o| p.get(params::mic_param(slot, o));
        Self {
            angle_deg: get(mic::ANGLE),
            travel: get(mic::DISTANCE),
            aim_deg: get(mic::AIM),
            cardioid: get(mic::PATTERN) >= 0.5,
            level_db: get(mic::LEVEL),
        }
    }
}

/// Where everything the mics hear sits.
#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    pub outline: &'a Outline,
    pub size_m: f64,
    /// The hole count (`canvas::holes`).
    pub holes: usize,
    /// Where the latest note sits along the bridge from its point (m, Key
    /// spread): where the directs come from.
    pub bridge_offset_m: f64,
    /// The Grand's lid opening, 0..1 (`params::LID`).
    pub lid: f64,
    /// The rattles' plate positions, and which are in play (bit s).
    pub rattles: [(f64, f64); MAX_RATTLES],
    pub rattle_mask: u32,
    pub two: bool,
    pub mics: [MicSpec; MAX_MICS],
}

impl<'a> Scene<'a> {
    /// The scene the parameter values `p` describe on `outline`, the
    /// directs `bridge_offset_m` along the bridge.
    pub fn from_params(
        p: &ParamValues,
        outline: &'a Outline,
        bridge_offset_m: f64,
        rattle_mask: u32,
    ) -> Self {
        let hole_index = (p.get(params::HOLE_COUNT).round() as usize).min(3);
        Self {
            outline,
            size_m: p.get(params::SIZE),
            holes: crate::body::HOLE_COUNTS[hole_index],
            bridge_offset_m,
            lid: p.get(params::LID),
            rattles: std::array::from_fn(|s| {
                let r = params::rattle_params(p, s);
                (r.x, r.y)
            }),
            rattle_mask,
            two: params::two_mics(p),
            mics: std::array::from_fn(|s| MicSpec::from_params(p, s)),
        }
    }
}

/// What one output channel hears, as targets (linear gains, Hz, s).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelTargets {
    /// The body's gain, the directs' (before the case leak), and how far
    /// inside the mic is (w_in: the leak applies to the rest).
    pub body: f64,
    pub direct: f64,
    /// The mechanics layer's own gain (a small airborne source, so a true
    /// spreading law with distance; before the case leak).
    pub mechanics: f64,
    pub inside: f64,
    /// Each rattle's clink gain.
    pub clinks: [f64; MAX_RATTLES],
    /// Arrival after the nearest mic (s).
    pub delay_s: f64,
    /// The proximity shelves on the body and on the directs (dB).
    pub proximity_db: [f64; 2],
    pub hole_db: f64,
    /// The lid's high shelf (dB, `body::radiation_toward`).
    pub lid_db: f64,
    /// The far low-pass corner (Hz; infinite: none).
    pub lowpass_hz: f64,
}

impl Default for ChannelTargets {
    fn default() -> Self {
        Self {
            body: 0.0,
            direct: 0.0,
            mechanics: 0.0,
            inside: 0.0,
            clinks: [0.0; MAX_RATTLES],
            delay_s: 0.0,
            proximity_db: [0.0; 2],
            hole_db: 0.0,
            lid_db: 0.0,
            lowpass_hz: f64::INFINITY,
        }
    }
}

/// What the scene asks of the two channels and of the body's listeners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    pub channels: [ChannelTargets; 2],
    pub listeners: [Listener; 2],
}

fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// One mic, worked out from its knobs and the scene.
#[derive(Clone, Copy, Debug)]
struct Placed {
    pos: (f64, f64),
    facing: (f64, f64),
    s: f64,
    centre: f64,
    spec: MicSpec,
}

impl Placed {
    fn new(scene: &Scene, spec: MicSpec) -> Self {
        let pos = canvas::mic_position(scene.outline, spec.angle_deg, spec.travel);
        Self {
            pos,
            facing: canvas::mic_facing(spec.angle_deg, spec.aim_deg),
            s: scene.outline.signed_distance(pos),
            centre: pos.0.hypot(pos.1),
            spec,
        }
    }

    /// The cardioid's off-axis gain toward `source` (1 for an omni).
    fn off_axis(&self, source: (f64, f64)) -> f64 {
        if !self.spec.cardioid {
            return 1.0;
        }
        let cos = canvas::on_axis_cosine(self.pos, self.facing, source);
        db(OFF_AXIS_DB * (1.0 - cos) / 2.0)
    }

    /// How near the mic is to a source re the body's centre, plan 9's
    /// per-mode law (`body::listener_weights`): 1 at the centre's distance.
    fn locality(&self, source: (f64, f64)) -> f64 {
        crate::body::locality(self.centre, distance(self.pos, source))
    }
}

/// A 1-mic pan's (left, right) gains for a source `dx` across from the
/// mic (Size units): constant power, 1 each at the centre.
pub fn pan_gains(dx: f64) -> (f64, f64) {
    let pan = PAN_WIDTH * (dx / PAN_REACH).clamp(-1.0, 1.0);
    let a = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
    (
        std::f64::consts::SQRT_2 * a.cos(),
        std::f64::consts::SQRT_2 * a.sin(),
    )
}

/// The far low-pass corner at signed distance `s` (Size; infinite on
/// or inside the board).
pub fn lowpass_hz(s: f64) -> f64 {
    if s <= 0.0 {
        return f64::INFINITY;
    }
    let k = (FAR_HZ.0 / FAR_HZ.1).ln() / (canvas::FAR_REACH / canvas::CLOSE_REACH).ln();
    FAR_HZ.0 * (s / canvas::CLOSE_REACH).powf(-k)
}

/// Where the scene's mics stand: the costly part of [`setup`] (the
/// outline's ray and signed distance per mic), which only the mic knobs,
/// the Shape and the Size move, not a note's place or a rattle.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    placed: [Placed; MAX_MICS],
}

/// Places `scene`'s mics.
pub fn place(scene: &Scene) -> Placement {
    Placement {
        placed: std::array::from_fn(|m| Placed::new(scene, scene.mics[m])),
    }
}

/// What `scene` asks of the channels (pure: the tests call it directly).
pub fn setup(scene: &Scene) -> Setup {
    setup_placed(scene, &place(scene))
}

/// [`setup`] for mics already placed (`placement`, of this scene's mic
/// knobs, Shape and Size): what the instrument runs each time a note
/// lands at a new place along the bridge, cheaply.
pub fn setup_placed(scene: &Scene, placement: &Placement) -> Setup {
    let t = scene.outline.template;
    let placed = &placement.placed;
    let bridge = {
        let (x, y) = canvas::plate_to_canvas(t, canvas::bridge_point(t));
        (x + scene.bridge_offset_m / scene.size_m.max(1e-6), y)
    };
    let (hole_list, hole_count) = canvas::holes(t, scene.holes);
    let holes = hole_list.map(|h| canvas::plate_to_canvas(t, h));
    let rattles = scene.rattles.map(|r| canvas::plate_to_canvas(t, r));
    let source = |c: usize| if scene.two { c } else { 0 };
    let nearest = if scene.two {
        placed[0].centre.min(placed[1].centre)
    } else {
        placed[0].centre
    };
    let mut channels = [ChannelTargets::default(); 2];
    for (c, out) in channels.iter_mut().enumerate() {
        let m = &placed[source(c)];
        let w_in = smoothstep(ZONE_BLEND, -ZONE_BLEND, m.s);
        let radiation = crate::body::radiation_toward(t, scene.lid, m.pos, w_in);
        let level = radiation.level
            * db(m.spec.level_db + MIC_TRIM_DB + INSIDE_LEVEL_DB[t as usize] * w_in)
            / (1.0 + m.s.max(0.0)).powf(DISTANCE_EXP);
        let pan = |x: f64| {
            if scene.two {
                1.0
            } else {
                let (l, r) = pan_gains(x - m.pos.0);
                if c == 0 {
                    l
                } else {
                    r
                }
            }
        };
        let body_level = level * db(BODY_INSIDE_DB * w_in);
        out.body = body_level * m.off_axis((0.0, 0.0));
        // Re the outside level, which the instrument's direct send
        // already carries (`DIRECT_GAIN_DB`).
        out.direct = level
            * db((DIRECT_INSIDE_DB - DIRECT_GAIN_DB) * w_in)
            * m.off_axis(bridge)
            * pan(bridge.0);
        // The bow, pick and hammer noises are small sources next to the
        // bridge: loud to a mic in the case, then true 1/(1+s) spreading
        // (the strings' own send keeps the weak `DISTANCE_EXP`).
        out.mechanics = out.direct * db(MECHANICS_INSIDE_DB * w_in)
            / (1.0 + m.s.max(0.0)).powf(1.0 - DISTANCE_EXP);
        out.inside = w_in;
        for (r, &at) in rattles.iter().enumerate() {
            out.clinks[r] = if scene.rattle_mask & (1 << r) != 0 {
                body_level * m.off_axis(at) * m.locality(at) * pan(at.0)
            } else {
                0.0
            };
        }
        out.delay_s = (m.centre - nearest) * scene.size_m / SPEED_OF_SOUND;
        let proximity = |d: f64| {
            if m.spec.cardioid {
                PROXIMITY_DB * (1.0 - d / PROXIMITY_REACH).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        out.proximity_db = [proximity(m.centre), proximity(distance(m.pos, bridge))];
        let near_hole = holes[..hole_count]
            .iter()
            .map(|&h| (1.0 - distance(m.pos, h) / HOLE_REACH).clamp(0.0, 1.0))
            .fold(0.0, f64::max);
        out.hole_db = HOLE_DB * w_in * near_hole;
        out.lid_db = radiation.top_db;
        out.lowpass_hz = lowpass_hz(m.s);
    }
    let listener = |c: usize| {
        let m = &placed[source(c)];
        Listener {
            pos: m.pos,
            centre: m.centre,
        }
    };
    Setup {
        channels,
        listeners: [listener(0), listener(1)],
    }
}

/// A value that glides toward its target: per sub-block a one-pole step
/// toward it, per sample a straight line to that step's end.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    value: f64,
    end: f64,
    inc: f64,
}

impl Glide {
    fn aim(&mut self, target: f64, step: f64, samples: usize) {
        let next = self.end + (target - self.end) * step;
        self.end = if (next - target).abs() <= 1e-9 * target.abs().max(1e-6) {
            target
        } else {
            next
        };
        self.inc = (self.end - self.value) / samples as f64;
    }

    fn snap(&mut self, target: f64) {
        *self = Self {
            value: target,
            end: target,
            inc: 0.0,
        };
    }

    #[inline]
    fn next(&mut self) -> f64 {
        self.value += self.inc;
        self.value
    }
}

/// A first-order low-pass's state and coefficient (y = x + a (y1 - x)).
#[derive(Clone, Copy, Debug, Default)]
struct OnePole {
    a: f64,
    y: f64,
}

impl OnePole {
    fn set_hz(&mut self, hz: f64, fs: f64) {
        self.a = if hz.is_finite() {
            // No clamp at Nyquist: a corner past it just leaves a
            // smaller coefficient, so the filter opens continuously.
            (-2.0 * std::f64::consts::PI * hz / fs).exp()
        } else {
            0.0
        };
    }

    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        self.y = x + self.a * (self.y - x);
        self.y
    }
}

/// One output channel's chain.
struct Channel {
    body: Glide,
    direct: Glide,
    mechanics: Glide,
    delay: Glide,
    inside: f64,
    clinks: [f64; MAX_RATTLES],
    /// Smoothed dB of the shelves and the low-pass corner's log.
    proximity_db: [f64; 2],
    hole_db: f64,
    lid_db: f64,
    log_lowpass: f64,
    proximity_gain: [f64; 2],
    hole_gain: f64,
    lid_gain: f64,
    proximity_lp: [OnePole; 2],
    hole_lp: OnePole,
    lid_lp: OnePole,
    far: OnePole,
    line: DelayLine,
    dc_x1: f64,
    dc_y1: f64,
    /// The filters have not been made from the smoothed values yet.
    refilter_due: bool,
}

/// Where the far low-pass's corner sits when there is none: high enough
/// that `OnePole::set_hz` treats it as open (the log glides from there).
const OPEN_LOG_HZ: f64 = 30.0;

impl Channel {
    fn new(sample_rate: f64) -> Self {
        let mut c = Self {
            body: Glide::default(),
            direct: Glide::default(),
            mechanics: Glide::default(),
            delay: Glide::default(),
            inside: 0.0,
            clinks: [0.0; MAX_RATTLES],
            proximity_db: [0.0; 2],
            hole_db: 0.0,
            lid_db: 0.0,
            log_lowpass: OPEN_LOG_HZ,
            proximity_gain: [1.0; 2],
            hole_gain: 1.0,
            lid_gain: 1.0,
            proximity_lp: [OnePole::default(); 2],
            hole_lp: OnePole::default(),
            lid_lp: OnePole::default(),
            far: OnePole::default(),
            line: DelayLine::new((MAX_DELAY_S * sample_rate) as usize + 8),
            dc_x1: 0.0,
            dc_y1: 0.0,
            refilter_due: true,
        };
        for lp in c.proximity_lp.iter_mut() {
            lp.set_hz(PROXIMITY_HZ, sample_rate);
        }
        c.hole_lp.set_hz(HOLE_HZ, sample_rate);
        c.lid_lp.set_hz(crate::body::LID_CORNER_HZ, sample_rate);
        c
    }

    fn reset(&mut self) {
        self.line.reset();
        for lp in self.proximity_lp.iter_mut() {
            lp.y = 0.0;
        }
        self.hole_lp.y = 0.0;
        self.lid_lp.y = 0.0;
        self.far.y = 0.0;
        self.dc_x1 = 0.0;
        self.dc_y1 = 0.0;
    }
}

fn log_corner(hz: f64) -> f64 {
    if hz.is_finite() {
        hz.ln().min(OPEN_LOG_HZ)
    } else {
        OPEN_LOG_HZ
    }
}

/// The two output channels' mic chains.
pub struct Mics {
    sample_rate: f64,
    channels: [Channel; 2],
    dc_r: f64,
}

impl Mics {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            sample_rate,
            channels: [Channel::new(sample_rate), Channel::new(sample_rate)],
            dc_r: (-2.0 * std::f64::consts::PI * DC_BLOCK_HZ / sample_rate).exp(),
        }
    }

    pub fn reset(&mut self) {
        for c in self.channels.iter_mut() {
            c.reset();
        }
    }

    /// One sub-block of `samples`: every glide steps toward `targets`
    /// (`step` of the way, the instrument's 20 ms smoothing) and the
    /// filters take the new values.
    pub fn sub_block(&mut self, targets: &[ChannelTargets; 2], samples: usize) {
        let step = (samples as f64 / (SMOOTHING_S * self.sample_rate)).min(1.0);
        let fs = self.sample_rate;
        for (c, t) in self.channels.iter_mut().zip(targets) {
            c.body.aim(t.body, step, samples);
            c.direct.aim(t.direct, step, samples);
            c.mechanics.aim(t.mechanics, step, samples);
            c.delay.aim(t.delay_s * fs, step, samples);
            c.inside += (t.inside - c.inside) * step;
            for (k, target) in c.clinks.iter_mut().zip(t.clinks) {
                *k += (target - *k) * step;
            }
            // The filters are a function of these alone: unmoved, they are
            // what `refilter` last made them.
            let before = (c.proximity_db, c.hole_db, c.lid_db, c.log_lowpass);
            for (now, target) in c.proximity_db.iter_mut().zip(t.proximity_db) {
                *now += (target - *now) * step;
            }
            c.hole_db += (t.hole_db - c.hole_db) * step;
            c.lid_db += (t.lid_db - c.lid_db) * step;
            c.log_lowpass += (log_corner(t.lowpass_hz) - c.log_lowpass) * step;
            if c.refilter_due || before != (c.proximity_db, c.hole_db, c.lid_db, c.log_lowpass) {
                Self::refilter(c, fs);
                c.refilter_due = false;
            }
        }
    }

    /// Jumps to `targets` (nothing sounding to glide under).
    pub fn snap(&mut self, targets: &[ChannelTargets; 2]) {
        let fs = self.sample_rate;
        for (c, t) in self.channels.iter_mut().zip(targets) {
            c.body.snap(t.body);
            c.direct.snap(t.direct);
            c.mechanics.snap(t.mechanics);
            c.delay.snap(t.delay_s * fs);
            c.inside = t.inside;
            c.clinks = t.clinks;
            c.proximity_db = t.proximity_db;
            c.hole_db = t.hole_db;
            c.lid_db = t.lid_db;
            c.log_lowpass = log_corner(t.lowpass_hz);
            Self::refilter(c, fs);
        }
    }

    fn refilter(c: &mut Channel, fs: f64) {
        c.proximity_gain = c.proximity_db.map(db);
        c.hole_gain = db(c.hole_db);
        c.lid_gain = db(c.lid_db);
        let hz = if c.log_lowpass >= OPEN_LOG_HZ - 1e-9 {
            f64::INFINITY
        } else {
            c.log_lowpass.exp()
        };
        c.far.set_hz(hz, fs);
    }

    /// One sample: each channel's body signal (its listener's), the
    /// rattles' clinks (bit s of `mask` in play), the directs before the
    /// case and the case's leak; the two output channels, DC-blocked.
    #[inline]
    pub fn tick(
        &mut self,
        body: [f64; 2],
        clinks: &[f64; MAX_RATTLES],
        mask: u32,
        direct: f64,
        mechanics: f64,
        leak: f64,
    ) -> [f64; 2] {
        let mut out = [0.0; 2];
        for (o, (c, b)) in out.iter_mut().zip(self.channels.iter_mut().zip(body)) {
            let b = b + (c.hole_gain - 1.0) * (b - c.hole_lp.tick(b));
            let b = b + (c.proximity_gain[0] - 1.0) * c.proximity_lp[0].tick(b);
            let d = direct * (leak + (1.0 - leak) * c.inside);
            let d = d + (c.proximity_gain[1] - 1.0) * c.proximity_lp[1].tick(d);
            let case = leak + (1.0 - leak) * c.inside;
            let mut x =
                c.body.next() * b + c.direct.next() * d + c.mechanics.next() * mechanics * case;
            let mut bits = mask;
            while bits != 0 {
                let r = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                x += c.clinks[r] * clinks[r];
            }
            // The lid's shelf on all of it (exactly x when it is 0 dB).
            let x = x + (c.lid_gain - 1.0) * (x - c.lid_lp.tick(x));
            c.line.write(x as f32);
            let delay = c.delay.next();
            let y = if delay <= 0.0 {
                x
            } else {
                c.line.read_lagrange3((delay + 1.0) as f32) as f64
            };
            let y = c.far.tick(y);
            let dc = y - c.dc_x1 + self.dc_r * c.dc_y1;
            c.dc_x1 = y;
            c.dc_y1 = if dc.abs() < 1e-30 { 0.0 } else { dc };
            *o = dc;
        }
        out
    }

    pub fn flush_denormals(&mut self) {
        for c in self.channels.iter_mut() {
            let [p0, p1] = &mut c.proximity_lp;
            for f in [p0, p1, &mut c.hole_lp, &mut c.lid_lp, &mut c.far] {
                if f.y.abs() < 1e-30 {
                    f.y = 0.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Template;

    fn scene(outline: &Outline, two: bool, mics: [MicSpec; 2]) -> Scene<'_> {
        Scene {
            outline,
            size_m: 1.0,
            holes: 1,
            bridge_offset_m: 0.0,
            lid: 1.0,
            rattles: [(0.5, 0.5); MAX_RATTLES],
            rattle_mask: 0,
            two,
            mics,
        }
    }

    fn mic(angle: f64, travel: f64) -> MicSpec {
        MicSpec {
            angle_deg: angle,
            travel,
            aim_deg: 0.0,
            cardioid: true,
            level_db: 0.0,
        }
    }

    #[test]
    fn the_init_pair_is_symmetric_and_undelayed() {
        let o = Outline::new(Template::Rounded);
        let v = ParamValues::default();
        let s = setup(&Scene::from_params(&v, &o, 0.0, 0));
        let [l, r] = s.channels;
        assert_eq!(l.delay_s, 0.0);
        assert!(r.delay_s.abs() < 1e-12);
        assert!((l.body - r.body).abs() < 1e-12);
        assert_eq!(l.proximity_db[0], r.proximity_db[0]);
        // The body's centre is past the shelf's reach; the bridge just
        // inside it.
        assert_eq!(l.proximity_db[0], 0.0);
        assert!(l.proximity_db[1] < 1.5, "{l:?}");
        assert!(l.lowpass_hz > 20_000.0);
        assert_eq!(l.inside, smoothstep(0.1, -0.1, 0.15));
    }

    #[test]
    fn one_mic_pans_the_directs_and_the_farther_mic_arrives_later() {
        let o = Outline::new(Template::Rounded);
        // A mic on the bass side: the bridge sits right of it.
        let one = setup(&scene(&o, false, [mic(-90.0, 0.5), mic(90.0, 0.5)]));
        let [l, r] = one.channels;
        assert!(r.direct > l.direct, "{l:?} {r:?}");
        assert_eq!(l.body, r.body);
        assert_eq!(l.delay_s, 0.0);
        assert_eq!(r.delay_s, 0.0);
        assert_eq!(one.listeners[0], one.listeners[1]);
        // Two mics, the second 1 Size farther: 2.9 ms later at Size 1.
        let two = setup(&scene(&o, true, [mic(0.0, 0.4), mic(180.0, 0.8)]));
        let far = canvas::radius_for_travel(o.ray_extent(180.0), 0.8);
        let near = canvas::radius_for_travel(o.ray_extent(0.0), 0.4);
        assert_eq!(two.channels[0].delay_s, 0.0);
        let want = (far - near) / SPEED_OF_SOUND;
        assert!((two.channels[1].delay_s - want).abs() < 1e-12);
        // Constant power, 0 dB each at the centre.
        let (a, b) = pan_gains(0.0);
        assert!((a - 1.0).abs() < 1e-12 && (b - 1.0).abs() < 1e-12);
        for dx in [-1.0, -0.2, 0.3, 2.0] {
            let (a, b) = pan_gains(dx);
            assert!((a * a + b * b - 2.0).abs() < 1e-12);
        }
    }

    #[test]
    fn the_far_corner_follows_the_plan() {
        assert!(lowpass_hz(0.0).is_infinite());
        assert!((lowpass_hz(0.5) - 20_000.0).abs() < 1e-6);
        assert!((lowpass_hz(5.0) - 6_000.0).abs() < 1e-6);
        assert!(lowpass_hz(0.15) > 30_000.0);
    }

    #[test]
    fn no_common_delay_and_dc_is_blocked() {
        let fs = 48_000.0;
        let mut mics = Mics::new(fs);
        let o = Outline::new(Template::Rounded);
        let t = setup(&scene(&o, true, [mic(-20.0, 0.43), mic(20.0, 0.43)]));
        mics.snap(&t.channels);
        let mut first = Vec::new();
        for i in 0..200 {
            if i % 32 == 0 {
                mics.sub_block(&t.channels, 32);
            }
            let x = if i == 0 { 1.0 } else { 0.0 };
            first.push(mics.tick([x, x], &[0.0; MAX_RATTLES], 0, 0.0, 0.0, 1.0)[0]);
        }
        let arrival = first.iter().position(|v| v.abs() > 0.5).unwrap();
        assert_eq!(arrival, 0);
        let mut last = [0.0; 2];
        for i in 0..48_000 {
            if i % 32 == 0 {
                mics.sub_block(&t.channels, 32);
            }
            last = mics.tick([1.0, 1.0], &[0.0; MAX_RATTLES], 0, 1.0, 0.0, 1.0);
        }
        assert!(
            last[0].abs() < 1e-3 && last[1].abs() < 1e-3,
            "DC must decay: {last:?}"
        );
    }
}
