use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

use crate::routes::lookup;
use crate::{Filter, Lfo, LoopMode, Route};

/// Controllers 0 to 511: MIDI's 128, then sfizz's extended numbers. The
/// per-note ones (131 to 141: velocity, key, random ...) are the voice's to
/// keep; nothing here sets them.
pub const CONTROLLERS: usize = 512;
/// The controller number the pitch bend is heard under, -1 to 1.
pub const BEND: u16 = 128;
/// The controller number the channel pressure is heard under.
pub const PRESSURE: u16 = 129;
/// The controller number the poly pressure is heard under, the latest of any key.
pub const POLY_PRESSURE: u16 = 130;
/// The sostenuto pedal.
pub const SOSTENUTO: u16 = 66;
/// The value from which a pedal is down, unless a region says otherwise.
pub const PEDAL_DOWN: f32 = 1.0 / 127.0;
/// A polyphony without a limit.
pub const NO_LIMIT: u32 = u32::MAX;

/// A controller and the values of it, ends included.
pub type ControllerRange = (u16, RangeInclusive<f32>);

/// The sound a region plays: which one of the instrument's, which frames and
/// how it loops them. [`crate::Playback`] clamps all of it to the data.
#[derive(Clone, Debug, Default)]
pub struct Sound {
    pub index: u32,
    /// `offset` to `end`, the last one outside.
    pub frames: Range<u64>,
    /// `loop_mode`.
    pub loop_mode: LoopMode,
    /// `loop_start` to `loop_end`, the last one outside (SFZ and `smpl` name
    /// the last frame inside).
    pub loop_frames: Range<u64>,
    /// `loop_crossfade`, seconds.
    pub loop_crossfade: f32,
}

/// How loud a region plays and where it stands.
#[derive(Clone, Debug)]
pub struct Amp {
    /// `volume` and the headers' volumes summed, `amplitude` folded in.
    pub gain_db: f32,
    /// `pan`, -1 to 1.
    pub pan: f32,
    /// `width`: 1 as recorded, 0 mono, -1 swapped. Stereo sounds only.
    pub width: f32,
    /// `position`, -1 to 1. Stereo sounds only.
    pub position: f32,
    /// `amp_veltrack`, -1 to 1.
    pub velocity_tracking: f32,
    /// `amp_velcurve_N` filled in: the gain at velocity n / 127. None: the
    /// velocity squared.
    pub velocity_curve: Option<Arc<[f32; 128]>>,
    /// The most the gain, velocity and routes come to, a factor.
    pub max_gain: f32,
}

impl Amp {
    /// The gain a velocity of 0 to 1 plays at.
    pub fn velocity_gain(&self, velocity: f32) -> f32 {
        self.velocity_gain_by(velocity, 0.0)
    }

    /// With `more` on the tracking (`amp_veltrack_onccN`).
    pub(crate) fn velocity_gain_by(&self, velocity: f32, more: f32) -> f32 {
        let squared = velocity * velocity;
        let curve = self.velocity_curve.as_ref();
        let curve = curve.map_or(squared, |t| lookup(t, velocity));
        velocity_law((self.velocity_tracking + more).clamp(-1.0, 1.0), curve)
    }
}

/// The gain of `amp_veltrack` (-1 to 1) on a velocity curve's value. A
/// negative one falls from full; sfizz's own law breaks near 0.
pub fn velocity_law(tracking: f32, curve: f32) -> f32 {
    if tracking >= 0.0 {
        1.0 - tracking + tracking * curve
    } else {
        1.0 + tracking * curve
    }
}

impl Default for Amp {
    fn default() -> Self {
        Amp {
            gain_db: 0.0,
            pan: 0.0,
            width: 1.0,
            position: 0.0,
            velocity_tracking: 1.0,
            velocity_curve: None,
            // +48 dB, the most `volume` itself may say.
            max_gain: 251.2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pitch {
    /// `pitch_keycenter`: the key that plays the sound as recorded.
    pub key_center: u8,
    /// `pitch_keytrack`, cents per key.
    pub key_track: f32,
    /// `tune` and `transpose`, cents.
    pub tune: f32,
    /// `bend_up`, `bend_down`: cents at the two ends of the wheel.
    /// [`Bank::new`](crate::Bank::new) makes a route of them.
    pub bend_up: f32,
    pub bend_down: f32,
    /// `bend_smooth`, seconds, as a route has it.
    pub bend_smooth: f32,
}

impl Default for Pitch {
    fn default() -> Self {
        Pitch {
            key_center: 60,
            key_track: 100.0,
            tune: 0.0,
            bend_up: 200.0,
            bend_down: -200.0,
            bend_smooth: 0.0,
        }
    }
}

/// The amplitude envelope's values: seconds, and the sustain as 0 to 1.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stages {
    pub delay: f32,
    pub attack: f32,
    pub hold: f32,
    /// To the bottom of the fall, not to the sustain.
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}

/// `ampeg_*`, with `ampeg_vel2*` as what velocity 127 adds.
#[derive(Clone, Copy, Debug)]
pub struct Eg {
    pub stages: Stages,
    pub velocity: Stages,
    /// How far decay and release fall, as `exp(-depth)`.
    pub depth: f32,
    /// `ampeg_dynamic`: its routes move a sounding voice's envelope.
    pub dynamic: bool,
    /// `ampeg_attack_shape`, `_decay_shape`, `_release_shape`
    /// ([`envelope::Fall::Shaped`]); `depth` is not read with them.
    pub shapes: Option<[f32; 3]>,
}

/// The extended controller numbers of a note's velocity and key.
pub const VELOCITY_CC: u16 = 131;
pub const KEY_CC: u16 = 133;

/// A value of MIDI's steps as the upper edge of a range: just under the next
/// step, see [`Region`].
pub fn upper_edge(value: f32, top: f32) -> f32 {
    if value < top && value.fract() == 0.0 {
        ((value + 1.0) / top).next_down()
    } else {
        value / top
    }
}

/// sfizz's fall: -90 dB.
pub const SFZ_EG_DEPTH: f32 = 10.3616;
/// ARIA's `off_shape` when the file says none.
pub const SFZ_OFF_SHAPE: f32 = -SFZ_EG_DEPTH;

impl Default for Eg {
    fn default() -> Self {
        Eg {
            stages: Stages {
                sustain: 1.0,
                release: 0.03,
                ..Stages::default()
            },
            velocity: Stages::default(),
            depth: SFZ_EG_DEPTH,
            dynamic: false,
            shapes: None,
        }
    }
}

/// `trigger`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trigger {
    #[default]
    Attack,
    /// Only while no other key is held.
    First,
    /// Only while another key is held.
    Legato,
    /// At the key's release, or when the pedal that held it lifts.
    Release,
    /// At the key's release, pedal or not.
    ReleaseKey,
}

/// `off_mode` and `off_time`: how a voice of this region ends when silenced.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OffMode {
    #[default]
    Fast,
    Normal,
    /// Seconds.
    Time(f32),
}

/// Key switches. `None` is no such condition.
#[derive(Clone, Debug, Default)]
pub struct Switches {
    /// `sw_last`, or `sw_lolast` to `sw_hilast`: the last of these keys played.
    pub last: Option<RangeInclusive<u8>>,
    /// `sw_down`: while this key is down.
    pub down: Option<u8>,
    /// `sw_previous`: the note before was this one.
    pub previous: Option<u8>,
    /// `sw_default`: the key switch in force at load.
    pub default: Option<u8>,
}

/// One region, every value resolved. The default is SFZ's.
///
/// Values from MIDI's steps are n / 127, but the upper edge of a velocity or
/// controller range lies just under the next step (the float below
/// (n + 1) / 127, for n up to 126), so that 0.5 between `hivel=63` and
/// `lovel=64` still starts something. Whoever builds regions applies it, as
/// sfizz does on reading (`kFillGap` in `OpcodeSpec::normalizeInput`).
#[derive(Clone, Debug)]
pub struct Region {
    pub sound: Sound,
    /// Whose [`Part`](crate::Part) plays it: a Drum Kit pad, the player's only one 0.
    pub part: u8,
    /// `lokey`, `hikey`. Empty (`key=-1`): no note starts it.
    pub keys: RangeInclusive<u8>,
    /// `lovel`, `hivel`, 0 to 1.
    pub velocity: RangeInclusive<f32>,
    /// `loccN`, `hiccN`: all must hold. `lobend`, `hibend`, `lochanaft` and
    /// `hichanaft` are conditions on [`BEND`] and [`PRESSURE`].
    pub conditions: Vec<ControllerRange>,
    /// `lorand`, `hirand`: the top is outside.
    pub random: Range<f32>,
    /// `seq_length`.
    pub sequence_length: u32,
    /// `seq_position`, from 1.
    pub sequence_position: u32,
    /// `loprog`, `hiprog`.
    pub program: RangeInclusive<u8>,
    pub switches: Switches,
    /// `sw_vel=previous`: plays with the velocity of the note before.
    pub previous_velocity: bool,
    pub trigger: Trigger,
    /// `on_loccN`, `on_hiccN`: any of them starts the region, besides its keys.
    pub on_controllers: Vec<ControllerRange>,
    /// `group`.
    pub group: i64,
    /// `off_by`: a start in that group silences this region's voices.
    pub off_by: Option<i64>,
    pub off_mode: OffMode,
    /// `off_shape` of the fade that ends a silenced voice; [`SFZ_OFF_SHAPE`]
    /// is sfizz's exponential fall.
    pub off_shape: f32,
    /// The regions one event starts leave each other alone. SF2's exclusive
    /// class; SFZ, as sfizz and ARIA, silences them like any other voice.
    pub spares_own_note: bool,
    /// `polyphony` of this region.
    pub polyphony: u32,
    /// `polyphony` of its `group`.
    pub group_polyphony: u32,
    /// `note_polyphony`.
    pub note_polyphony: u32,
    /// `note_selfmask`.
    pub self_mask: bool,
    /// `sustain_sw`, `sustain_cc`; the pedal is down from `sustain_lo` on.
    pub sustain: bool,
    pub sustain_controller: u16,
    pub sustain_lo: f32,
    /// `sostenuto_sw`.
    pub sostenuto: bool,
    /// `rt_decay`, dB per second the key was held.
    pub rt_decay: f32,
    pub amp: Amp,
    pub pitch: Pitch,
    pub eg: Eg,
    /// The first and the second filter, in series.
    pub filters: [Option<Filter>; 2],
    /// What a route moves by is the voice's `LFO` source of its place here.
    pub lfos: Vec<Lfo>,
    /// `pitcheg_*` and `fileg_*`, each the source of its place; what one
    /// moves, and how far, is a route. Their `dynamic` is not read.
    pub mod_egs: [Option<Eg>; 2],
    /// The EQ's bands, after the filters: peaking ones of two poles, the
    /// width in octaves as their resonance.
    pub eq: [Option<Filter>; 3],
    /// What controllers and the note's values move.
    pub routes: Vec<Route>,
    /// `delay`, seconds before the voice starts.
    pub delay: f32,
    /// `delay_random`, the most added to it.
    pub delay_random: f32,
    /// `offset_random`, the most frames a voice starts past the sound's first.
    pub offset_random: u64,
    /// `amp_random`, dB, and `pitch_random`, cents: a voice draws up to this.
    pub amp_random: f32,
    pub pitch_random: f32,
}

impl Region {
    /// An LFO or a modulation envelope runs.
    pub(crate) fn moves_itself(&self) -> bool {
        !self.lfos.is_empty() || self.mod_egs.iter().any(Option::is_some)
    }

    /// Its voices need an [`Extra`](crate::voice::Extra).
    pub(crate) fn needs_extra(&self) -> bool {
        self.moves_itself() || self.eq.iter().any(Option::is_some)
    }
}

impl Default for Region {
    fn default() -> Self {
        Region {
            sound: Sound::default(),
            part: 0,
            keys: 0..=127,
            velocity: 0.0..=1.0,
            conditions: Vec::new(),
            random: 0.0..1.0,
            sequence_length: 1,
            sequence_position: 1,
            program: 0..=127,
            switches: Switches::default(),
            previous_velocity: false,
            trigger: Trigger::Attack,
            on_controllers: Vec::new(),
            group: 0,
            off_by: None,
            off_mode: OffMode::Fast,
            off_shape: SFZ_OFF_SHAPE,
            spares_own_note: false,
            polyphony: NO_LIMIT,
            group_polyphony: NO_LIMIT,
            note_polyphony: NO_LIMIT,
            self_mask: true,
            sustain: true,
            sustain_controller: 64,
            sustain_lo: PEDAL_DOWN,
            sostenuto: true,
            rt_decay: 0.0,
            amp: Amp::default(),
            pitch: Pitch::default(),
            eg: Eg::default(),
            filters: [None; 2],
            lfos: Vec::new(),
            mod_egs: [None; 2],
            eq: [None; 3],
            routes: Vec::new(),
            delay: 0.0,
            delay_random: 0.0,
            offset_random: 0,
            amp_random: 0.0,
            pitch_random: 0.0,
        }
    }
}
