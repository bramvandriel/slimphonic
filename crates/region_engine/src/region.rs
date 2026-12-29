use std::ops::{Range, RangeInclusive};

use crate::LoopMode;

/// Controllers 0 to 511: MIDI's 128, then sfizz's extended numbers. The
/// per-note ones (131 to 141: velocity, key, random ...) are the voice's to
/// keep; nothing here sets them.
pub const CONTROLLERS: usize = 512;
/// The controller number the pitch bend is heard under, -1 to 1.
pub const BEND: u16 = 128;
/// The controller number the channel pressure is heard under.
pub const PRESSURE: u16 = 129;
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
}

impl Default for Region {
    fn default() -> Self {
        Region {
            sound: Sound::default(),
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
        }
    }
}
