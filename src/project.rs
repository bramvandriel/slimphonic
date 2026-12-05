//! The on-disk project format: a folder with `song.json` and its piece files, `samples/`
//! (the WAVs used), `clips/<id>.mid` (a MIDI clip's notes) and content-named plugin states.
//! Zip the folder and you have a portable project; samples and MIDI open anywhere.

use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::automation::lfo::{self, Division, LfoGenerator, LfoRate, LfoShape, Polarity};
use crate::automation::AutomationPoint;
use crate::load_safety::LoadWarnings;
use crate::midi_generator::schrittmacher::{
    Mode, Rate, Row, Schrittmacher, NOTE_RANGE, ROWS, STEPS,
};
use crate::midi_generator::{steps, Generator, Phase};
use crate::midi_performance::{
    self, Arp, Chance, Flam, Humanize, Performance, Strum, StrumDirection, Velocity,
};

pub(crate) mod pieces;
#[cfg(test)]
mod pieces_prune_tests;
#[cfg(test)]
mod pieces_tests;

pub const DAW_VERSION: &str = env!("CARGO_PKG_VERSION");

fn default_swing() -> f32 {
    crate::swing::SWING_MIN
}

#[derive(Serialize, Deserialize)]
pub struct ProjectFile {
    pub daw_version: String,
    pub project_name: String,
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub grid_division: u32,
    pub snap_enabled: bool,
    /// "Declick clip edges": the 3 ms ramp every sample clip edge gets
    /// (`clip_mix`).
    pub declick_clip_edges: bool,
    /// The swing amount, percent of a sixteenth pair (`swing.rs`): 50 is straight.
    /// Defaulted, so a song saved before swing opens straight.
    #[serde(default = "default_swing")]
    pub swing: f32,
    /// The project's key; a file without it is D minor (`computer_keyboard::DEFAULT_KEY`).
    pub key: Option<KeyData>,
    /// Defaulted: the songs saved before the count-in rows and the follow
    /// mode existed lack both (the one reason for a default here).
    #[serde(default)]
    pub count_in: CountInData,
    /// "off", "page" or "smooth" (`app_follow::FollowMode`).
    #[serde(default = "default_follow")]
    pub follow: String,
    /// The song's loop range, `null` without one (`loop_range::LoopRange`;
    /// validated on load). Whether it is on isn't saved.
    pub loop_range: Option<LoopRangeData>,
    pub master_volume: f32,
    pub master_pan: f32,
    /// Every named MIDI clip in the project's shared library, independent
    /// of which track(s) place an instance of it — see `MidiLibraryData`.
    pub midi_library: Vec<MidiLibraryData>,
    /// Every named sample in the project's shared library, independent
    /// of which track(s) place an instance of it — see `SampleLibraryData`.
    pub sample_library: Vec<SampleLibraryData>,
    /// Every automation clip in the shared library (knob, tempo and adjustment).
    pub automation_library: Vec<AutomationLibraryData>,
    /// The tempo row's placements and height, absent while it is hidden and empty (`TempoRowData`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_row: Option<TempoRowData>,
    /// The Master bus's own MIDI and audio effects chain — see
    /// `TrackData::effects` for the per-track equivalent.
    pub master_effects: Vec<EffectSlotData>,
    /// Master's whole chain switched off (absent: on).
    #[serde(default)]
    pub master_effects_off: bool,
    pub tracks: Vec<TrackData>,
    /// Hardware CCs bound to parameters (`midi_links.rs`).
    #[serde(default)]
    pub links: Vec<ControllerLinkData>,
    /// Whether a Save copies outside samples into the project. Required: a file without it
    /// is malformed like any other.
    pub samples_choice: SamplesChoice,
}

/// Where the project's samples live: copied into its folder by every Save, or left where
/// they are (smaller, but the project then opens fully only on this computer).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SamplesChoice {
    Collect,
    #[default]
    Reference,
}

impl SamplesChoice {
    pub const ALL: [SamplesChoice; 2] = [SamplesChoice::Reference, SamplesChoice::Collect];

    /// The pill text in Save As.
    pub fn label(self) -> &'static str {
        match self {
            SamplesChoice::Collect => "Collect into project",
            SamplesChoice::Reference => "Keep references",
        }
    }

    /// The pill's hover.
    pub fn hover(self) -> &'static str {
        match self {
            SamplesChoice::Collect => "Copies every sample into the project.",
            SamplesChoice::Reference => {
                "Smaller; opens fully only on this computer and cannot be worked on together."
            }
        }
    }
}

/// The project's key as saved: the root as a pitch class (0 = C .. 11 = B) and the scale by
/// its settings id (`StoredId`, e.g. `"natural_minor"`). Checked on load (`song_key_from_data`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct KeyData {
    /// Wider than a pitch class, so a hand-edited 12 or -1 is reported, not a failed load.
    pub root: i64,
    pub scale: String,
}

/// The count-in choices as saved (`app_follow::CountIn`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountInData {
    pub on_record: bool,
    pub on_play: bool,
    pub bars: u32,
}

impl Default for CountInData {
    fn default() -> Self {
        Self {
            on_record: true,
            on_play: false,
            bars: 1,
        }
    }
}

fn default_true() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn default_follow() -> String {
    "off".to_string()
}

/// One controller link as saved: the device's stable id, the CC, the
/// target the way an Automation track names it (`SavedTarget`), and the mode as
/// `"absolute"`, `"relative-twos"`, `"relative-offset"` or `"relative-sign"`.
#[derive(Serialize, Deserialize, Debug)]
pub struct ControllerLinkData {
    pub device: String,
    pub channel: u8,
    pub cc: u8,
    pub target: SavedTarget,
    pub mode: String,
    /// The user picked the mode; absent in songs saved before it existed.
    #[serde(default)]
    pub mode_overridden: bool,
}

/// The loop range `[start, end)` in song beats.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct LoopRangeData {
    pub start: f32,
    pub end: f32,
}

/// One MIDI claim as saved: the device's stable id. An older file's
/// `"half"` key is ignored, so a keys or pads claim loads as the whole device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MidiClaimData {
    pub device: String,
}

#[derive(Serialize, Deserialize)]
pub struct TrackData {
    /// The track's id, unique in the project: every cross-reference
    /// (routes, automation targets, sidechain sources, the hierarchy)
    /// names a track by it, never by position.
    pub id: u64,
    /// The track holding this one (`Track::parent_id`); `null` at the top
    /// level.
    pub parent_id: Option<u64>,
    /// `Some(parent)` for a Linked Automation Track (`Track::linked_to`).
    pub linked_to: Option<u64>,
    /// The MIDI device halves this track claims (`Track::midi_claims`).
    #[serde(default)]
    pub midi_claims: Vec<MidiClaimData>,
    /// How tall the track is drawn (`Track::height`).
    pub height: TrackHeightData,
    /// Groups only: folded (`Track::folded`).
    pub folded: bool,
    /// A folded Group's member: the height it returns to on unfold.
    pub height_before_fold: Option<TrackHeightData>,
    pub name: String,
    /// The user's "Change color" pick as `#rrggbb`; absent (or `null`)
    /// means the colour comes from the name.
    pub color: Option<String>,
    /// Input gain (0..`VOLUME_MAX`) and Input pan (0..100, 50 = center).
    pub input_volume: f32,
    pub input_pan: f32,
    pub output_volume: f32,
    pub pan: f32,
    pub muted: bool,
    /// User-set Solo; the resulting `daw_muted` is recomputed after load.
    pub solo: bool,
    /// `"instrument"`, `"bus"`, `"sample"`, `"recording"`, `"automation"`
    /// or `"group"`.
    pub kind: String,
    /// Placements of library MIDI clips on this track's lane — see
    /// `MidiInstanceData`.
    pub midi_instances: Vec<MidiInstanceData>,
    /// Samples placed on this track's lane — only ever non-empty for a
    /// `"sample"`-kind track. See `SampleInstanceData`.
    pub sample_instances: Vec<SampleInstanceData>,
    /// The parameters this track's lane drives, resolving or waiting — only ever non-empty
    /// for an `"automation"`-kind track.
    pub automation_targets: Vec<SavedTarget>,
    /// Only non-empty for an `"automation"` track.
    pub automation_instances: Vec<AutomationInstanceData>,
    pub instrument: InstrumentData,
    /// This track's own audio effects chain, in processing order — see
    /// `EffectSlotData`.
    pub effects: Vec<EffectSlotData>,
    /// The whole chain switched off (absent: on).
    #[serde(default)]
    pub effects_off: bool,
    /// Its MIDI effects chain, in processing order (absent: empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_effects: Vec<EffectSlotData>,
    /// The MIDI effects chain switched off (absent: on).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub midi_effects_off: bool,
    /// Every destination this track's output goes to — see
    /// `RouteEdgeData`.
    pub route_targets: Vec<RouteEdgeData>,
    /// Only ever `Bound` for a `"recording"`-kind track — see
    /// `AudioInputData`.
    pub audio_input: AudioInputData,
    /// A Bus standing for hardware (`Track::hardware`); only ever on a `"bus"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<BusHardwareData>,
    /// An Input Bus: the id of the Output Bus roped into it (`Track::returns_from`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns_from: Option<u64>,
    /// The pair's latency in frames, its trim (-1..=1) and the Output Bus it was measured for.
    #[serde(default, skip_serializing_if = "is_zero_frames")]
    pub latency_base_frames: u32,
    #[serde(default, skip_serializing_if = "is_zero_trim")]
    pub latency_trim: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_measured_for: Option<u64>,
    /// The Groovebox's pattern, on a track playing the Groovebox only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groovebox: Option<GrooveboxData>,
    /// Present while the track plays a rendered file (`Track::frozen`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<FrozenData>,
}

/// `Track::frozen`; the file is `frozen/<track id>-<render>.wav`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FrozenData {
    pub render: u32,
    /// `"dry"` or `"wet"`.
    pub tap: String,
    pub start_beat: f64,
    pub frames: u64,
    pub sample_rate: u32,
    pub meter_denominator: u32,
    pub song_end_beats: f64,
    /// The song end in seconds through the tempo map the render was made with (the tempo row
    /// included): the file's longest length. Absent in a file saved before: that freeze is
    /// refused, the track loads unfrozen.
    #[serde(default)]
    pub song_end_secs: f64,
    /// A source changed since the render. Required: `None` (a file without
    /// it) is refused in `app_freeze::frozen_from_data`, so one bad block
    /// loads that track unfrozen rather than failing the whole file.
    #[serde(default)]
    pub stale: Option<bool>,
}

/// A Groovebox's pattern (`midi_generator::groovebox::Groovebox`): the plugin-wide Length
/// and row count, the selected slot, and four slots of the shown rows' step settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GrooveboxData {
    pub length: u8,
    pub rows: u8,
    pub selected: u8,
    pub slots: Vec<GrooveSlotData>,
    /// The baked clip's name; absent means the track's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GrooveSlotData {
    pub rows: Vec<GrooveRowData>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GrooveRowData {
    pub note_length: u8,
    /// `i32` so an out-of-range file clamps with a warning.
    pub offset_pct: i32,
    pub velocity: u8,
    /// 32 velocities, 0 = off.
    pub steps: Vec<u8>,
    #[serde(default, skip_serializing_if = "all_zero")]
    pub pitch: Vec<i8>,
    #[serde(default, skip_serializing_if = "all_zero")]
    pub pan: Vec<i8>,
}

pub(crate) fn groovebox_to_data(g: &crate::midi_generator::groovebox::Groovebox) -> GrooveboxData {
    GrooveboxData {
        length: g.length,
        rows: g.rows,
        selected: g.selected as u8,
        name: g.name.clone(),
        slots: g
            .slots
            .iter()
            .map(|slot| GrooveSlotData {
                rows: slot
                    .rows
                    .iter()
                    .take(g.row_count())
                    .map(|r| GrooveRowData {
                        note_length: r.note_length,
                        offset_pct: i32::from(r.offset_pct),
                        velocity: r.velocity,
                        steps: r.steps.to_vec(),
                        pitch: r.pitch.to_vec(),
                        pan: r.pan.to_vec(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// Validates a file's Groovebox pattern: out-of-range values clamp, unknown names take
/// the default, a Length the meter doesn't offer moves to its nearest, each with one
/// warning; a missing slot or row is the default, an extra one dropped with a warning.
pub(crate) fn groovebox_from_data(
    d: GrooveboxData,
    ts: crate::time_signature::TimeSignature,
    warnings: &mut LoadWarnings,
) -> crate::midi_generator::groovebox::Groovebox {
    use crate::midi_generator::groovebox::{self as gb, Groovebox, MAX_ROWS, SLOTS};
    let mut g = Groovebox::new(ts);
    g.name = d.name.trim().to_string();
    g.rows = clamp_groove(i32::from(d.rows), 1, MAX_ROWS as i32, "row count", warnings) as u8;
    g.selected =
        clamp_groove(i32::from(d.selected), 0, SLOTS as i32 - 1, "slot", warnings) as usize;
    g.length = gb::nearest_length(ts, d.length);
    if g.length != d.length {
        warnings.push(format!(
            "groovebox: Length {} is not offered in {}/{}; using {}",
            d.length, ts.num, ts.den, g.length
        ));
    }
    if d.slots.len() > SLOTS {
        warnings.push(format!(
            "groovebox: {} slots, only {SLOTS} kept",
            d.slots.len()
        ));
    }
    for (s, slot) in d.slots.into_iter().take(SLOTS).enumerate() {
        if slot.rows.len() > g.row_count() {
            warnings.push(format!(
                "groovebox: slot {} holds {} rows for {}; the rest dropped",
                gb::SLOT_NAMES[s],
                slot.rows.len(),
                g.row_count()
            ));
        }
        for (r, row) in slot.rows.into_iter().take(g.row_count()).enumerate() {
            let what = format!("slot {} row {}", gb::SLOT_NAMES[s], r + 1);
            g.slots[s].rows[r] = groove_row_from_data(row, &what, warnings);
        }
    }
    g
}

fn groove_row_from_data(
    d: GrooveRowData,
    what: &str,
    warnings: &mut LoadWarnings,
) -> crate::midi_generator::groovebox::GrooveRow {
    use crate::midi_generator::groovebox::{GrooveRow, MAX_STEPS};
    let mut steps = [0; MAX_STEPS];
    if d.steps.len() == MAX_STEPS && d.steps.iter().all(|&v| v <= 127) {
        steps.copy_from_slice(&d.steps);
    } else {
        warnings.push(format!(
            "groovebox: {what} steps must be {MAX_STEPS} velocities of 0-127; cleared"
        ));
    }
    let field = |f: &str| format!("{what} {f}");
    GrooveRow {
        note_length: clamp_groove(
            i32::from(d.note_length),
            1,
            MAX_STEPS as i32,
            &field("note length"),
            warnings,
        ) as u8,
        offset_pct: clamp_groove(d.offset_pct, -100, 100, &field("offset"), warnings) as i8,
        velocity: clamp_groove(i32::from(d.velocity), 1, 127, &field("velocity"), warnings) as u8,
        pitch: step_lane(
            &d.pitch,
            &steps,
            steps::PITCH_RANGE,
            &field("pitch"),
            warnings,
        ),
        pan: step_lane(&d.pan, &steps, steps::PAN_STEPS, &field("pan"), warnings),
        steps,
    }
}

fn clamp_groove(value: i32, min: i32, max: i32, what: &str, warnings: &mut LoadWarnings) -> i32 {
    let clamped = value.clamp(min, max);
    if clamped != value {
        warnings.push(format!("groovebox: {what} {value} clamped to {clamped}"));
    }
    clamped
}

/// Which plugin, as `plugin_source::PluginSource` names it. Library paths
/// are absolute: a plugin is part of the installation, not project media.
#[derive(Serialize, Deserialize)]
#[serde(tag = "format")]
pub enum PluginSourceData {
    Ladspa {
        plugin_path: String,
        /// Which plugin inside `plugin_path` — one `.so` can export
        /// several (see `ladspa::LadspaPluginInfo::index`).
        index: u64,
    },
    Clap {
        plugin_path: String,
        plugin_id: String,
    },
    /// `class_id` is the raw 16-byte `TUID`.
    Vst3 { so_path: String, class_id: [u8; 16] },
}

/// One loaded plugin, effect or instrument.
#[derive(Serialize, Deserialize)]
pub struct PluginData {
    pub source: PluginSourceData,
    pub display_name: String,
    pub params: Vec<(String, f32)>,
    /// Relative path into the project of the plugin's saved state, a content-named file in
    /// its track's or the Master's folder
    /// (`plugin_source::SavedPluginState::encode`: a `clap.state` blob, a
    /// VST3 component and controller pair), or `None` if it keeps none or
    /// declined to give it. When present and accepted it wins over `params`
    /// on load.
    pub state_path: Option<String>,
}

/// One effect in a chain.
#[derive(Serialize, Deserialize)]
pub struct EffectSlotData {
    /// The slot's id, which names its state file; absent in a file saved before slots had
    /// ids: one is assigned at load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub plugin: PluginData,
    pub bypassed: bool,
    /// The sidechain source's track id.
    pub sidechain_source_track_id: Option<u64>,
    /// The track whose notes the effect receives (a plugin with a note port).
    pub midi_source_track_id: Option<u64>,
    /// Slim Meter Bridge only: it compares with the reference last selected or listened to
    /// (the followed track is never saved), and `sidechain_source_track_id` is then empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows_reference: Option<bool>,
}

/// A route's destination, by track id.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum RouteTargetData {
    Master,
    Track { track_id: u64 },
}

/// A track's height (`track_layout::TrackHeight`).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct TrackHeightData {
    pub state: HeightStateData,
    /// An Expanded track's multiple of the standard height; `null`
    /// follows the app's configured default.
    pub expanded_multiple: Option<f32>,
}

/// `"hidden"`, `"collapsed"`, `"standard"` or `"expanded"`.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum HeightStateData {
    Hidden,
    Collapsed,
    Standard,
    Expanded,
}

/// One of a track's outgoing routing connections — see
/// `RouteEdge`/`RouteTarget` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct RouteEdgeData {
    pub target: RouteTargetData,
    pub gain: f32,
}

/// Which raw channel(s) of a source a binding reads — mirrors
/// `audio_input::InputChannels`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(tag = "kind")]
pub enum AudioInputChannelsData {
    Mono { channel: u8 },
    Stereo { left: u8, right: u8 },
}

/// A Recording track's external input, or the lack of one — mirrors
/// `AudioInputBinding`. Required, not `#[serde(default)]`-guarded: this
/// project is pre-1.0 (see CLAUDE.md's "Established conventions"), and
/// every Recording track has an opinion on this one way or the other. Arm
/// state is never saved -- a project never opens armed.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum AudioInputData {
    None,
    Bound {
        source_id: String,
        source_channels: u8,
        /// The source's own name when it was bound (not the binding's label): how a project
        /// saved on one audio backend finds the same device on another.
        source_name: Option<String>,
        channels: AudioInputChannelsData,
        display_name: String,
    },
    /// What the rope from another track into this one delivers.
    Track {
        source_track_id: u64,
        channels: AudioInputChannelsData,
        display_name: String,
    },
    /// The port of the Input Bus this take track is linked under.
    Parent {
        channels: AudioInputChannelsData,
        display_name: String,
    },
}

fn is_zero_frames(v: &u32) -> bool {
    *v == 0
}

fn is_zero_trim(v: &f32) -> bool {
    *v == 0.0
}

/// `Track::hardware`: kind `"output"` or `"input"`, signal `"audio"` or `"midi"`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BusHardwareData {
    pub kind: String,
    pub signal: String,
    #[serde(default)]
    pub port: Option<PortPickData>,
}

/// `app_bus_hardware::PortPick`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind")]
pub enum PortPickData {
    Audio { device: String, ports: Vec<String> },
    Midi { id: String, channel: u8 },
}

/// The longest source id a project may name.
const MAX_SOURCE_ID_BYTES: usize = 1024;
/// The most raw channels a bound source may have.
const MAX_SOURCE_CHANNELS: u8 = 64;

/// `data` as loaded: a bound source id with a NUL byte or over [`MAX_SOURCE_ID_BYTES`], or a
/// channel count of 0 or above [`MAX_SOURCE_CHANNELS`], can only be hand-edited; it is
/// reported once and the track takes no input.
pub(crate) fn audio_input_checked(
    data: AudioInputData,
    track: &str,
    warnings: &mut LoadWarnings,
) -> AudioInputData {
    let AudioInputData::Bound {
        source_id,
        source_channels,
        ..
    } = &data
    else {
        return data;
    };
    let problem = if source_id.contains('\0') {
        "its source id contains a NUL byte".to_string()
    } else if source_id.len() > MAX_SOURCE_ID_BYTES {
        format!("its source id is over {MAX_SOURCE_ID_BYTES} bytes long")
    } else if *source_channels == 0 || *source_channels > MAX_SOURCE_CHANNELS {
        format!("its source has {source_channels} channels, not 1 to {MAX_SOURCE_CHANNELS}")
    } else {
        return data;
    };
    warnings.push(format!("track \"{track}\": input dropped, {problem}"));
    AudioInputData::None
}

/// A named sample in the project's shared library — see
/// `SampleLibraryClip` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleLibraryData {
    pub id: u64,
    pub name: String,
    /// As `TrackData::color`.
    pub color: Option<String>,
    /// Relative path (e.g. "samples/kick.wav") into the project folder,
    /// same convention as a Sampler instrument's own `sample_path`.
    pub path: String,
    pub natural_length_secs: f32,
    /// The sample's own tempo; absent means unknown (validated against `TEMPO_RANGE` on load).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo_bpm: Option<f32>,
}

/// Where a placed clip of any kind sits: mirrors
/// `clip_placement::Placement`. `length` is `None` while the placement
/// follows its library clip's own length, `Some` once pinned.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct PlacementData {
    pub start_beat: f32,
    pub trim_start: f32,
    pub length: Option<f32>,
}

/// One placement of a library sample (`sample_id`) on a track's lane —
/// see `SampleClipInstance` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleInstanceData {
    /// The placement's id; absent in a file saved before placements had ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub sample_id: u64,
    pub placement: PlacementData,
    pub fade_in: ClipFadeData,
    pub fade_out: ClipFadeData,
    /// Clip gain in dB (validated on load, clamped to -96..=24).
    pub gain_db: f32,
    /// Absent means an unstretched clip.
    #[serde(default, skip_serializing_if = "StretchData::is_off")]
    pub stretch: StretchData,
}

/// Mirrors `clip_mix::ClipStretch`: `"off"`, `"to_tempo"` or `{"ratio": 1.2}`
/// (played length / original length).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum StretchData {
    #[default]
    Off,
    ToTempo,
    Ratio(f32),
}

impl StretchData {
    fn is_off(&self) -> bool {
        *self == Self::Off
    }
}

/// One fade of a sample clip: `manual_secs` is `null` while the fade's length
/// is automatic and `curve` while its curve is (both computed by
/// `clip_mix::resolve_clips`); `curve` is `curve::sine_fade`'s tension.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct ClipFadeData {
    pub manual_secs: Option<f32>,
    #[serde(default)]
    pub curve: Option<f32>,
}

#[derive(Serialize, Deserialize)]
pub struct MidiLibraryData {
    pub id: u64,
    pub name: String,
    /// Relative path (e.g. "clips/150.mid") to this clip's notes, a
    /// real standalone Standard MIDI File.
    pub midi_file: String,
    /// Clip-bound automation lanes
    /// — see `MidiAutomationLaneData`.
    pub automation_lanes: Vec<MidiAutomationLaneData>,
    /// A generator clip's parameters; its `.mid` is then only an export of the
    /// rendered notes and the clip is rebuilt from these on load.
    pub generator: Option<GeneratorData>,
    /// The notes' expressions (the `.mid` has no place for them), only for
    /// notes that have any; matched to the notes by id on load. A file
    /// without the field reads as none.
    #[serde(default)]
    pub note_expressions: Vec<NoteExpressionData>,
    /// The clip's performance settings, absent while they are a new clip's
    /// (`Performance::new` of its id); never on a generator clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performance: Option<PerformanceData>,
    /// Written only when true; absent means the clip goes through the track's MIDI effects.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skips_midi_effects: bool,
    /// The piano roll's tab: `"scale"` when it is the Scale tab, left out for Piano.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_view: Option<String>,
}

/// Mirrors `midi_performance::Performance`; every value is checked on load.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PerformanceData {
    /// Written only when false (nothing in the UI switches it off); absent reads as on.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    pub seed: u64,
    pub vary_per_pass: bool,
    #[serde(default)]
    pub chance: ChanceData,
    #[serde(default)]
    pub arp: ArpData,
    #[serde(default)]
    pub strum: StrumData,
    #[serde(default)]
    pub flam: FlamData,
    #[serde(default)]
    pub humanize: HumanizeData,
    pub velocity: VelocityData,
}

/// Mirrors `midi_performance::Chance`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ChanceData {
    pub chance: i32,
    pub skew: i32,
    pub protect_root: bool,
}

impl Default for ChanceData {
    fn default() -> Self {
        chance_to_data(Chance::default())
    }
}

fn chance_to_data(c: Chance) -> ChanceData {
    let Chance {
        chance,
        skew,
        protect_root,
    } = c;
    ChanceData {
        chance: chance.into(),
        skew: skew.into(),
        protect_root,
    }
}

/// Mirrors `midi_performance::Arp`; the pattern by its `arp_patterns::Pattern::id`, absent
/// for Off.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ArpData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    pub rate: i64,
    pub range: i32,
}

impl Default for ArpData {
    fn default() -> Self {
        arp_to_data(Arp::default())
    }
}

fn arp_to_data(a: Arp) -> ArpData {
    let Arp {
        pattern,
        rate,
        range,
    } = a;
    ArpData {
        pattern: pattern.map(|p| p.id().to_string()),
        rate: rate.into(),
        range: range.into(),
    }
}

/// Mirrors `midi_performance::Strum`; the direction by its `StrumDirection::id`, absent
/// for Off.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StrumData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    pub speed: i32,
}

impl Default for StrumData {
    fn default() -> Self {
        strum_to_data(Strum::default())
    }
}

fn strum_to_data(s: Strum) -> StrumData {
    let Strum { direction, speed } = s;
    StrumData {
        direction: direction.map(|d| d.id().to_string()),
        speed: speed.into(),
    }
}

/// Mirrors `midi_performance::Flam`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct FlamData {
    pub time: i32,
    pub level: i32,
    pub above: i32,
}

impl Default for FlamData {
    fn default() -> Self {
        flam_to_data(Flam::default())
    }
}

fn flam_to_data(f: Flam) -> FlamData {
    let Flam { time, level, above } = f;
    FlamData {
        time: time.into(),
        level: level.into(),
        above: above.into(),
    }
}

/// Mirrors `midi_performance::Humanize`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct HumanizeData {
    pub timing: i32,
    pub length: i32,
    pub velocity: i32,
    pub release_velocity: i32,
    pub pan: i32,
    pub tuning: i32,
}

/// Mirrors `midi_performance::Velocity`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VelocityData {
    pub range: f32,
    pub offset: i32,
}

/// One expression of one note; see `midi_clip::NoteExpression`. `note_id`
/// is the id the note has after the clip is loaded (the loader numbers the
/// `.mid`'s notes in `midi_file::order_key` order), not its id in the
/// session that saved it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NoteExpressionData {
    pub note_id: u64,
    /// `NoteExpressionKind::name`: "pan", "tuning", "pressure".
    pub kind: String,
    pub points: Vec<ExpressionPointData>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ExpressionPointData {
    pub offset_beats: f32,
    pub value: f32,
}

/// Whether a kind lives in the song rather than the `.mid`: only Pan, which MPE has
/// no slot for; Tuning and Pressure are the `.mid`'s own (MPE, `midi_file`).
fn kind_lives_in_project_file(kind: crate::midi_clip::NoteExpressionKind) -> bool {
    kind == crate::midi_clip::NoteExpressionKind::Pan
}

/// The expressions of `notes` the `.mid` cannot hold, as file entries, `saved_id` giving
/// each note's id as the loader will number it.
pub(crate) fn note_expressions_to_data(
    notes: &[crate::midi_clip::MidiNote],
    saved_id: impl Fn(&crate::midi_clip::MidiNote) -> u64,
) -> Vec<NoteExpressionData> {
    notes
        .iter()
        .flat_map(|n| {
            let id = saved_id(n);
            n.expressions
                .iter()
                .filter(|e| kind_lives_in_project_file(e.kind))
                .map(move |e| NoteExpressionData {
                    note_id: id,
                    kind: e.kind.name().to_string(),
                    points: e
                        .points
                        .iter()
                        .map(|p| ExpressionPointData {
                            offset_beats: p.offset_beats,
                            value: p.value,
                        })
                        .collect(),
                })
        })
        .collect()
}

/// Gives each note its entries from the file. An entry that names no note
/// or kind, repeats a kind, has no points or holds a value outside the
/// kind's range is reported once and skipped; so is a Tuning or Pressure entry,
/// which only the `.mid` holds.
pub(crate) fn apply_note_expressions(
    notes: &mut [crate::midi_clip::MidiNote],
    data: Vec<NoteExpressionData>,
    clip_name: &str,
    warnings: &mut LoadWarnings,
) {
    use crate::midi_clip::{ExpressionPoint, NoteExpression, NoteExpressionKind};
    for d in data {
        let Some(kind) =
            NoteExpressionKind::from_name(&d.kind).filter(|&k| kind_lives_in_project_file(k))
        else {
            warnings.push(format!(
                "Clip \"{clip_name}\": \"{}\" is not a note expression the project file holds; skipped.",
                d.kind
            ));
            continue;
        };
        let (lo, hi) = kind.range();
        let usable = d
            .points
            .iter()
            .all(|p| p.offset_beats.is_finite() && p.offset_beats >= 0.0 && p.value.is_finite());
        if d.points.is_empty() || !usable {
            warnings.push(format!(
                "Clip \"{clip_name}\": the {} expression of note {} has no usable points; skipped.",
                d.kind, d.note_id
            ));
            continue;
        }
        if d.points.iter().any(|p| !(lo..=hi).contains(&p.value)) {
            warnings.push(format!(
                "Clip \"{clip_name}\": the {} expression of note {} is out of range ({lo} to {hi}); skipped.",
                d.kind, d.note_id
            ));
            continue;
        }
        let Some(note) = notes.iter_mut().find(|n| n.id == d.note_id) else {
            warnings.push(format!(
                "Clip \"{clip_name}\": the {} expression names note {}, which doesn't exist; skipped.",
                d.kind, d.note_id
            ));
            continue;
        };
        if note.has_expression(kind) {
            warnings.push(format!(
                "Clip \"{clip_name}\": note {} has {} twice; the second is skipped.",
                d.note_id, d.kind
            ));
            continue;
        }
        let mut points: Vec<ExpressionPoint> = d
            .points
            .iter()
            .map(|p| ExpressionPoint {
                offset_beats: p.offset_beats,
                value: p.value,
            })
            .collect();
        points.sort_by(|a, b| a.offset_beats.total_cmp(&b.offset_beats));
        note.expressions.push(NoteExpression { kind, points });
    }
}

/// A generator's parameters, hand-mapped from `midi_generator::Generator`
/// (see `generator_to_data`/`generator_from_data`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind")]
pub enum GeneratorData {
    Schrittmacher(SchrittmacherData),
}

/// See `midi_generator::schrittmacher::Schrittmacher`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SchrittmacherData {
    /// "clip-start" | "song-bars"
    pub phase: String,
    /// "pulse" | "gate"
    pub mode: String,
    /// Eight in a valid file; a `Vec` so a wrong count is repaired with a
    /// warning instead of failing the whole load.
    pub rows: Vec<SchrittmacherRowData>,
}

/// See `midi_generator::schrittmacher::Row`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SchrittmacherRowData {
    pub note: u8,
    /// `Rate::label()`: "1/16T", "Bar", ...
    pub rate: String,
    pub length: u8,
    pub velocity: u8,
    /// `i32` so an out-of-range file clamps with a warning.
    pub offset_pct: i32,
    /// 16 velocities, 0 = off; a `Vec` so a wrong count is repaired with a warning.
    pub steps: Vec<u8>,
    /// 16 note offsets in semitones; absent when all are 0.
    #[serde(default, skip_serializing_if = "all_zero")]
    pub pitch: Vec<i8>,
    /// 16 pans in 5 % steps; absent when all are 0.
    #[serde(default, skip_serializing_if = "all_zero")]
    pub pan: Vec<i8>,
}

fn all_zero(values: &[i8]) -> bool {
    values.iter().all(|&v| v == 0)
}

/// A clip-bound automation lane's target: a MIDI concept only, never a
/// track/plugin reference.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum MidiAutomationTargetData {
    Cc { number: u8 },
    PitchBend,
    ModWheel,
}

/// One clip-bound automation lane — see `crate::midi_clip::MidiAutomationLane`.
#[derive(Serialize, Deserialize)]
pub struct MidiAutomationLaneData {
    pub target: MidiAutomationTargetData,
    pub instances: Vec<AutomationInstanceData>,
}

/// One placement of library clip `midi_id`: where it starts and which
/// trimmed window of the notes it plays.
#[derive(Serialize, Deserialize)]
pub struct MidiInstanceData {
    /// The placement's id; absent in a file saved before placements had ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub midi_id: u64,
    pub placement: PlacementData,
}

/// The tempo row (`app_state::TempoRowState`): its placements of tempo and adjustment clips
/// from the automation library, its height and whether it is shown.
#[derive(Serialize, Deserialize)]
pub struct TempoRowData {
    /// "Show tempo row"; absent: hidden.
    #[serde(default)]
    pub shown: bool,
    pub height: TrackHeightData,
    pub instances: Vec<AutomationInstanceData>,
}

/// An automation clip in the shared library.
#[derive(Serialize, Deserialize)]
pub struct AutomationLibraryData {
    pub id: u64,
    pub name: String,
    /// `"knob"` or `"tempo"` (`ClipDomain`); absent or unknown: the clip is dropped on load.
    #[serde(default)]
    pub domain: Option<String>,
    /// `"absolute"`, `"add"` or `"multiply"` (`ClipMode`); absent or unknown: dropped on load.
    #[serde(default)]
    pub mode: Option<String>,
    /// Left out for an LFO-macher's clip: its points are re-rendered on load.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<AutomationPointData>,
    pub length_beats: f32,
    /// Present for a clip computed by an LFO (`LfoGeneratorData`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<LfoGeneratorData>,
}

/// See `automation::lfo::LfoGenerator`; enums are strings, validated on load.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LfoGeneratorData {
    /// "sine" | "triangle" | "saw-up" | "saw-down" | "square" | "random-hold" |
    /// "perlin" | "custom"
    pub shape: String,
    /// The Custom shape's one cycle: `time_beats` is the phase 0..1, `value` 0..1.
    pub custom: Vec<AutomationPointData>,
    /// A division label ("1 bar", "1/8T", ...) or "hz".
    pub rate: String,
    pub hz: f32,
    pub phase_deg: f32,
    pub centre: f32,
    pub depth: f32,
    /// "bipolar" | "up" | "down"
    pub polarity: String,
    pub pulse_width: f32,
    pub smooth: f32,
    pub steps: u32,
    pub fade_in_beats: f32,
    pub fade_in_tension: f32,
    pub fade_out_beats: f32,
    pub fade_out_tension: f32,
    pub seed: u64,
}

/// See `automation::AutomationPoint`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AutomationPointData {
    pub id: u64,
    pub time_beats: f32,
    pub value: f32,
    pub tension: f32,
}

/// One placement of a library automation clip on an Automation track
/// (or inside a MIDI clip's own automation lane).
#[derive(Serialize, Deserialize)]
pub struct AutomationInstanceData {
    /// The placement's id; absent in a file saved before placements had ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub clip_id: u64,
    pub placement: PlacementData,
}

/// A parameter the way the file names it: by identity, never by position. The owner is the
/// track or the effect slot by id; a plugin's parameter also names the plugin it was made for
/// (`PluginSource::identity`) and its own stable id, so a slot whose plugin changed, or a
/// plugin that lost the parameter, finds nothing instead of another parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "owner_kind")]
pub enum AutomationTargetData {
    /// One of the track's own knobs.
    TrackStrip {
        track_id: u64,
        control: crate::parameters::StripControl,
    },
    Instrument {
        track_id: u64,
        plugin: String,
        parameter: u32,
    },
    /// A slot of either of the track's chains: slot ids are unique across them.
    TrackEffect {
        track_id: u64,
        slot_id: u64,
        plugin: String,
        parameter: u32,
    },
    MasterEffect {
        slot_id: u64,
        plugin: String,
        parameter: u32,
    },
}

/// An Automation track's target as saved: its identity and the name shown while it does not
/// resolve (its plugin missing, replaced or the parameter gone).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTarget {
    pub target: AutomationTargetData,
    pub name: String,
}

/// A track's loaded instrument.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum InstrumentData {
    Empty,
    Plugin {
        plugin: PluginData,
        /// Relative path into the project folder, for a sample loaded
        /// through the plugin's state (the Sampler).
        sample_path: Option<String>,
    },
}

impl InstrumentData {
    /// The saved plugin-state file, if any.
    pub fn state_path(&self) -> Option<&str> {
        match self {
            InstrumentData::Empty => None,
            InstrumentData::Plugin { plugin, .. } => plugin.state_path.as_deref(),
        }
    }
}

/// A song read from its folder: what `apply_project` builds, the song's id and the problems
/// the read met (a piece skipped), to be reported with the load's own.
pub struct SongRead {
    pub file: ProjectFile,
    pub project_id: u64,
    /// The pieces that joined into the song: what a later save may tombstone.
    pub live: std::collections::HashSet<pieces::PieceName>,
    /// Tracks deleted by a tombstone, which the song's references to them are told apart by.
    pub removed: Vec<u64>,
    /// Clips deleted by a tombstone, which the song's placements of them are told apart by.
    pub removed_clips: Vec<(crate::ClipKind, u64)>,
    pub warnings: LoadWarnings,
}

/// Reads the song in `dir` from its pieces; `Err` when it is not a song this version reads.
pub fn read_song(dir: &Path) -> Result<SongRead, String> {
    let mut warnings = LoadWarnings::default();
    let pieces = pieces::read_pieces(dir, &mut warnings)?;
    let project_id = pieces.song.project_id;
    let live = pieces::live_pieces(&pieces);
    let removed = pieces::removed_tracks(&pieces);
    let removed_clips = pieces::removed_clips(&pieces);
    let file = pieces::join(pieces, &mut warnings);
    Ok(SongRead {
        file,
        project_id,
        live,
        removed,
        removed_clips,
        warnings,
    })
}

/// The piece in the file at `path`.
#[cfg(test)]
pub fn read_piece<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    let bytes = std::fs::read(path).expect("the piece reads");
    serde_json::from_slice::<pieces::Envelope<T>>(&bytes)
        .expect("a piece")
        .piece
}

/// Decodes the piece file at `path`, applies `edit` and writes it back with its manifest, as
/// a hand edit of a saved song would. `T = serde_json::Value` edits a key or a type untyped.
#[cfg(test)]
pub fn edit_piece<T: Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    edit: impl FnOnce(&mut T),
) {
    let bytes = std::fs::read(path).expect("the piece reads");
    let mut envelope: pieces::Envelope<T> = serde_json::from_slice(&bytes).expect("a piece");
    edit(&mut envelope.piece);
    let bytes = pieces::encode(&envelope.piece, envelope.manifest).expect("a piece encodes");
    std::fs::write(path, bytes).expect("the piece writes");
}

/// The side file of the song in `dir`: this machine's half of its pieces.
#[cfg(test)]
pub fn machine_path(dir: &Path) -> PathBuf {
    let saved = pieces::read_pieces(dir, &mut LoadWarnings::default()).expect("the song reads");
    pieces::machine_file(dir, saved.song.project_id).expect("a machine folder")
}

/// The saved tracks' lanes, in the order the song shows them.
#[cfg(test)]
pub fn saved_lanes(dir: &Path) -> Vec<pieces::Lane> {
    let mut lanes = pieces::read_pieces(dir, &mut LoadWarnings::default())
        .expect("the song reads")
        .lanes;
    lanes.sort_by(|a, b| a.order.cmp(&b.order));
    lanes
}

/// The path of a piece of the track at `index` in song order: `pieces::sound_file` or
/// `pieces::lane_file`.
#[cfg(test)]
pub fn track_piece(dir: &Path, index: usize, file: fn(u64) -> String) -> PathBuf {
    dir.join(file(saved_lanes(dir)[index].id))
}

/// The path of the first saved library clip (in library order) whose body `is`.
#[cfg(test)]
pub fn clip_piece(dir: &Path, is: fn(&pieces::ClipBody) -> bool) -> PathBuf {
    let mut clips = pieces::read_pieces(dir, &mut LoadWarnings::default())
        .expect("the song reads")
        .clips;
    clips.sort_by(|a, b| a.order.cmp(&b.order));
    let clip = clips
        .iter()
        .find(|c| is(&c.body))
        .expect("a clip of that kind");
    dir.join(pieces::clip_file(clip.id()))
}

/// Every piece file of the song in `dir`, its side file last when there is one.
#[cfg(test)]
pub fn piece_files(dir: &Path) -> Vec<PathBuf> {
    let files = pieces::song_files(dir, &mut LoadWarnings::default());
    let json = files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "json"));
    let machine = Some(machine_path(dir)).filter(|path| path.is_file());
    json.map(|f| dir.join(f)).chain(machine).collect()
}

/// `piece_files` decoded, for a test that compares or walks what a save wrote.
#[cfg(test)]
pub fn saved_values(dir: &Path) -> Vec<serde_json::Value> {
    piece_files(dir)
        .iter()
        .map(|file| read_piece(file))
        .collect()
}

/// `piece_files` as one text, for a test that looks for a key or a value anywhere in what a
/// save wrote.
#[cfg(test)]
pub fn saved_text(dir: &Path) -> String {
    let read = |path: PathBuf| std::fs::read_to_string(path).expect("a piece reads");
    piece_files(dir).into_iter().map(read).collect()
}

/// The id of the saved track named `name`.
#[cfg(test)]
pub fn track_id_named(dir: &Path, name: &str) -> u64 {
    let lanes = saved_lanes(dir);
    lanes.iter().find(|l| l.name == name).expect(name).id
}

/// Makes the second track's folder hold the first track's pieces (so it names an id that is not
/// its own), as a copy of one track folder over another would; returns the second's id.
#[cfg(test)]
pub fn copy_one_track_folder_over_another(dir: &Path) -> u64 {
    let mut ids: Vec<u64> = std::fs::read_dir(dir.join("tracks"))
        .expect("tracks/ exists")
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    ids.sort();
    for file in ["sound.json", "lane.json"] {
        let from = dir.join("tracks").join(ids[0].to_string()).join(file);
        let to = dir.join("tracks").join(ids[1].to_string()).join(file);
        std::fs::copy(from, to).expect("the piece copies");
    }
    ids[1]
}

/// `<project_dir>/samples/`: where every audio file the project uses is kept.
pub fn samples_dir(project_dir: &Path) -> PathBuf {
    project_dir.join("samples")
}

/// True if `path` is already located inside `<project_dir>/samples/`.
pub fn is_in_samples_dir(project_dir: &Path, path: &Path) -> bool {
    path.starts_with(samples_dir(project_dir))
}

/// How `store_sample` puts a file into `samples/`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The source stays where it is.
    Copy,
    /// The source is the app's own temporary (a take, a bake, a slice): it goes away.
    Move,
}

/// Where a sample ended up and what that took.
#[derive(Debug, PartialEq, Eq)]
pub struct CopyOutcome {
    /// The file inside `samples/`.
    pub path: PathBuf,
    /// Bytes written (0 when the same bytes were already there, or the source was already
    /// inside `samples/`).
    pub written: u64,
    /// A file of the same bytes was already there and was reused.
    pub checked: bool,
    /// Bytes read to name the file and to prove a reused one identical.
    pub read: u64,
}

/// A sample's file name: `<stem>-<hash8>.<ext>` (`digits` of the hash, 8 unless that name is taken), the stem made safe to write on every OS
/// (`names::file_stem`), `hash8` the first 8 hex digits of the SHA-256 of the file's bytes. The
/// one place a sample entering the project is named.
fn sample_file_name_with(stem: &str, hash: &str, ext: &str, digits: usize) -> String {
    let stem = crate::names::file_stem(stem);
    // A copy of a copy keeps its name: a hash is not added twice, whatever its length.
    let plain = sample_asset::split_trailing_hash(&stem).map_or(stem.as_str(), |(head, _)| head);
    format!("{plain}-{}.{ext}", &hash[..digits])
}

/// Where `store_sample` puts `file` under `stem` in `samples`, for a test to expect.
#[cfg(test)]
pub fn sample_path_for(samples: &Path, stem: &str, file: &Path) -> PathBuf {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("wav");
    samples.join(sample_file_name_with(
        stem,
        &hash_file(file).unwrap(),
        ext,
        8,
    ))
}

/// SHA-256 of a file's bytes, lower-case hex, read in chunks.
fn hash_file(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let (mut hasher, mut chunk) = (Sha256::new(), vec![0u8; 64 * 1024]);
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            return Ok(hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect());
        }
        hasher.update(&chunk[..n]);
    }
}

/// Where `store_sample` will put `source` under `stem`, and whether a file of these bytes is
/// already there (then that file, whatever stem it has).
pub struct SamplePlan {
    pub path: PathBuf,
    pub reused: bool,
    len: u64,
}

/// The decision half of `store_sample`: hashes `source` and names (or finds) its file in
/// `samples`, writing nothing. An existing file whose name ends in this hash and whose bytes
/// hash the same is reused; a name taken by other bytes (a hash collision, or a file someone put
/// there) is never overwritten: the name lengthens until it is free or holds these very bytes.
pub fn plan_sample(samples: &Path, stem: &str, source: &Path) -> io::Result<SamplePlan> {
    let hash = hash_file(source)?;
    let len = std::fs::metadata(source)?.len();
    let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("wav");
    for digits in [8, 16, 32, 64] {
        let name = sample_file_name_with(stem, &hash, ext, digits);
        let suffix = format!("-{}.{ext}", &hash[..digits]);
        let same_hash = |entry: &std::fs::DirEntry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            file.ends_with(&suffix)
                && entry.path().is_file()
                && std::fs::metadata(entry.path()).is_ok_and(|m| m.len() == len)
                && hash_file(&entry.path()).is_ok_and(|h| h == hash)
        };
        let existing = std::fs::read_dir(samples)
            .into_iter()
            .flatten()
            .flatten()
            .find(|entry| same_hash(entry))
            .map(|entry| entry.path());
        if let Some(path) = existing {
            return Ok(SamplePlan {
                path,
                reused: true,
                len,
            });
        }
        let path = samples.join(&name);
        if path.symlink_metadata().is_err() {
            return Ok(SamplePlan {
                path,
                reused: false,
                len,
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free content name for the sample",
    ))
}

/// Puts `source` into `samples` under its content name (`sample_file_name_with`, `stem` for the
/// readable part; the choice is `plan_sample`'s). The same bytes arriving twice give one file,
/// whatever stem the first had. A file of the name is written once, atomically.
pub fn store_sample(
    samples: &Path,
    stem: &str,
    source: &Path,
    place: Place,
    durability: crate::platform::fs::Durability,
) -> io::Result<CopyOutcome> {
    let plan = plan_sample(samples, stem, source)?;
    std::fs::create_dir_all(samples)?;
    let mut outcome = CopyOutcome {
        path: plan.path,
        written: 0,
        checked: plan.reused,
        read: if plan.reused { 2 * plan.len } else { plan.len },
    };
    if plan.reused {
        if place == Place::Move && source != outcome.path {
            let _ = std::fs::remove_file(source);
        }
    } else if place == Place::Move && std::fs::rename(source, &outcome.path).is_ok() {
        outcome.written = plan.len;
    } else {
        outcome.written = crate::platform::fs::copy_atomic(source, &outcome.path, durability)?;
        if place == Place::Move {
            let _ = std::fs::remove_file(source);
        }
    }
    Ok(outcome)
}

/// `store_sample` for a file the project keeps a copy of, named after the file itself; a file
/// already inside `<project_dir>/samples/` is as it should be and comes back unchanged.
pub fn copy_into_samples_counting(
    project_dir: &Path,
    source: &Path,
    durability: crate::platform::fs::Durability,
) -> io::Result<CopyOutcome> {
    if is_in_samples_dir(project_dir, source) {
        return Ok(CopyOutcome {
            path: source.to_path_buf(),
            written: 0,
            checked: false,
            read: 0,
        });
    }
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sample");
    store_sample(
        &samples_dir(project_dir),
        stem,
        source,
        Place::Copy,
        durability,
    )
}

/// `copy_into_samples_counting`'s path.
pub fn copy_into_samples(
    project_dir: &Path,
    source: &Path,
    durability: crate::platform::fs::Durability,
) -> io::Result<PathBuf> {
    copy_into_samples_counting(project_dir, source, durability).map(|done| done.path)
}

/// A path relative to `project_dir` with forward slashes; falls back to
/// the absolute path.
pub fn relative_to(project_dir: &Path, path: &Path) -> String {
    match path.strip_prefix(project_dir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().to_string(),
    }
}

/// A sample file Clean Up moved out of `samples/` into `samples/.cleaned/`, so the undo
/// step can move it back.
#[derive(Clone, Debug, PartialEq)]
pub struct ParkedSample {
    pub original: PathBuf,
    pub parked: PathBuf,
}

/// Where Clean Up parks files: undoable until the project closes.
pub fn cleaned_dir(project_dir: &Path) -> PathBuf {
    samples_dir(project_dir).join(".cleaned")
}

/// The files directly in `<project_dir>/samples/` that aren't in `keep` (absolute,
/// canonicalized paths).
pub fn unused_samples(
    project_dir: &Path,
    keep: &std::collections::HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(samples_dir(project_dir)) else {
        return Vec::new();
    };
    let mut unused = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !keep.contains(&canonical) {
            unused.push(path);
        }
    }
    unused.sort();
    unused
}

/// Moves `from` to `to` unless something is already at `to` (a symlink counts).
pub fn move_without_overwriting(from: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", to.display()),
        ));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(from, to)
}

/// Moves each of `files` into `<project_dir>/samples/.cleaned/` under its own name (a
/// numbered one if taken). A file that can't move stays put and is left out.
pub fn park_samples(project_dir: &Path, files: &[PathBuf]) -> Vec<ParkedSample> {
    let cleaned = cleaned_dir(project_dir);
    let mut parked = Vec::new();
    for original in files {
        let Some(name) = original
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
        else {
            continue;
        };
        let unique =
            crate::names::unique_name(&name, |n| cleaned.join(n).symlink_metadata().is_ok());
        let target = cleaned.join(unique);
        if move_without_overwriting(original, &target).is_ok() {
            parked.push(ParkedSample {
                original: original.clone(),
                parked: target,
            });
        }
    }
    parked
}

/// Deletes the file `path` if it sits directly in `<project_dir>/samples/.cleaned/`, the
/// only place this app deletes a sample from. Anything else (another folder, a `..`
/// path, a directory) is refused. A symlink is removed itself, never followed.
pub fn remove_cleaned_file(project_dir: &Path, path: &Path) -> bool {
    let cleaned = cleaned_dir(project_dir);
    let inside = path.parent() == Some(cleaned.as_path())
        && path.file_name().is_some_and(|n| n != "." && n != "..");
    if !inside {
        return false;
    }
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_dir() => std::fs::remove_file(path).is_ok(),
        _ => false,
    }
}

/// Deletes `<project_dir>/samples/.cleaned/` and what it holds (the undo history that
/// could bring it back has ended). Returns how many files went.
pub fn purge_cleaned_samples(project_dir: &Path) -> usize {
    let cleaned = cleaned_dir(project_dir);
    // A `.cleaned` that is itself a link is not ours to empty.
    if !cleaned
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
    {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(&cleaned) else {
        return 0;
    };
    let removed = entries
        .flatten()
        .filter(|e| remove_cleaned_file(project_dir, &e.path()))
        .count();
    let _ = std::fs::remove_dir(&cleaned);
    removed
}

const LFO_SHAPES: [(&str, LfoShape); 8] = [
    ("sine", LfoShape::Sine),
    ("triangle", LfoShape::Triangle),
    ("saw-up", LfoShape::SawUp),
    ("saw-down", LfoShape::SawDown),
    ("square", LfoShape::Square),
    ("random-hold", LfoShape::RandomHold),
    ("perlin", LfoShape::Perlin),
    ("custom", LfoShape::Custom),
];
const LFO_POLARITIES: [(&str, Polarity); 3] = [
    ("bipolar", Polarity::Bipolar),
    ("up", Polarity::UnipolarUp),
    ("down", Polarity::UnipolarDown),
];
const LFO_RATE_HZ: &str = "hz";

pub(crate) fn lfo_to_data(lfo: &LfoGenerator) -> LfoGeneratorData {
    let name_of = |shape: LfoShape| {
        LFO_SHAPES
            .iter()
            .find(|(_, s)| *s == shape)
            .map(|(n, _)| *n)
    };
    let polarity = LFO_POLARITIES
        .iter()
        .find(|(_, p)| *p == lfo.polarity)
        .map(|(n, _)| *n);
    let (rate, hz) = match lfo.rate {
        LfoRate::Synced(division) => (division.label().to_string(), 1.0),
        LfoRate::Hz(hz) => (LFO_RATE_HZ.to_string(), hz),
    };
    LfoGeneratorData {
        shape: name_of(lfo.shape).unwrap_or("sine").to_string(),
        custom: lfo
            .custom
            .iter()
            .map(|p| AutomationPointData {
                id: p.id,
                time_beats: p.time_beats,
                value: p.value,
                tension: p.tension,
            })
            .collect(),
        rate,
        hz,
        phase_deg: lfo.phase_deg,
        centre: lfo.centre,
        depth: lfo.depth,
        polarity: polarity.unwrap_or("bipolar").to_string(),
        pulse_width: lfo.pulse_width,
        smooth: lfo.smooth,
        steps: lfo.steps,
        fade_in_beats: lfo.fade_in_beats,
        fade_in_tension: lfo.fade_in_tension,
        fade_out_beats: lfo.fade_out_beats,
        fade_out_tension: lfo.fade_out_tension,
        seed: lfo.seed,
    }
}

/// Validates a file's LFO into the runtime one: an unknown name takes the
/// default, a NaN takes the default value and an out-of-range number is
/// clamped, a bad custom curve is replaced by the default one; each problem
/// is reported once, tagged with the clip's `name`.
pub(crate) fn lfo_from_data(
    d: LfoGeneratorData,
    name: &str,
    warnings: &mut LoadWarnings,
) -> LfoGenerator {
    let mut lfo = LfoGenerator::default();
    let tag = |what: &str| format!("LFO-macher \"{name}\": {what}");
    lfo.shape = LFO_SHAPES.iter().find(|(n, _)| *n == d.shape).map_or_else(
        || {
            warnings.push(tag(&format!("unknown shape \"{}\", using sine", d.shape)));
            lfo.shape
        },
        |(_, s)| *s,
    );
    lfo.polarity = LFO_POLARITIES
        .iter()
        .find(|(n, _)| *n == d.polarity)
        .map_or_else(
            || {
                warnings.push(tag(&format!(
                    "unknown polarity \"{}\", using bipolar",
                    d.polarity
                )));
                lfo.polarity
            },
            |(_, p)| *p,
        );
    let defaults = LfoGenerator::default();
    let mut number = |value: f32, lo: f32, hi: f32, default: f32, what: &str| -> f32 {
        lfo_number(value, (lo, hi), default, &tag(what), warnings)
    };
    lfo.phase_deg = number(d.phase_deg, 0.0, 360.0, defaults.phase_deg, "phase");
    lfo.centre = number(d.centre, 0.0, 100.0, defaults.centre, "centre");
    lfo.depth = number(d.depth, 0.0, 100.0, defaults.depth, "depth");
    lfo.pulse_width = number(
        d.pulse_width,
        *lfo::PULSE_WIDTH_RANGE.start(),
        *lfo::PULSE_WIDTH_RANGE.end(),
        defaults.pulse_width,
        "pulse width",
    );
    lfo.smooth = number(d.smooth, 0.0, 1.0, defaults.smooth, "smooth");
    lfo.fade_in_beats = number(d.fade_in_beats, 0.0, MAX_FADE_BEATS, 0.0, "fade in");
    lfo.fade_out_beats = number(d.fade_out_beats, 0.0, MAX_FADE_BEATS, 0.0, "fade out");
    lfo.fade_in_tension = number(d.fade_in_tension, -1.0, 1.0, 0.0, "fade-in tension");
    lfo.fade_out_tension = number(d.fade_out_tension, -1.0, 1.0, 0.0, "fade-out tension");
    let hz = number(
        d.hz,
        *lfo::HZ_RANGE.start(),
        *lfo::HZ_RANGE.end(),
        1.0,
        "rate in Hz",
    );
    lfo.rate = if d.rate == LFO_RATE_HZ {
        LfoRate::Hz(hz)
    } else if let Some(index) = note_values::LFO_LABELS.iter().position(|l| *l == d.rate) {
        LfoRate::Synced(Division(index))
    } else {
        warnings.push(tag(&format!("unknown rate \"{}\", using 1 bar", d.rate)));
        defaults.rate
    };
    lfo.seed = d.seed;
    lfo.steps = if d.steps > lfo::MAX_STEPS {
        warnings.push(tag(&format!(
            "steps {} clamped to {}",
            d.steps,
            lfo::MAX_STEPS
        )));
        lfo::MAX_STEPS
    } else {
        d.steps
    };
    match custom_from_data(&d.custom) {
        Ok(points) => lfo.custom = points,
        Err(why) => warnings.push(tag(&format!("custom curve {why}, using the default curve"))),
    }
    lfo
}

/// `value` within `range`, or `default` for a NaN, each with one warning.
fn lfo_number(
    value: f32,
    range: (f32, f32),
    default: f32,
    what: &str,
    warnings: &mut LoadWarnings,
) -> f32 {
    if !value.is_finite() {
        warnings.push(format!("{what} is not a number, using {default}"));
        return default;
    }
    let clamped = value.clamp(range.0, range.1);
    if clamped != value {
        warnings.push(format!("{what} {value} clamped to {clamped}"));
    }
    clamped
}

/// The longest fade a file may name; far past any clip, it only keeps an
/// absurd number from reaching the renderer.
const MAX_FADE_BEATS: f32 = 4096.0;

/// A custom curve's points, or what is wrong with them.
fn custom_from_data(data: &[AutomationPointData]) -> Result<Vec<AutomationPoint>, String> {
    if !lfo::CUSTOM_POINTS.contains(&data.len()) {
        return Err(format!(
            "has {} points, expected {} to {}",
            data.len(),
            lfo::CUSTOM_POINTS.start(),
            lfo::CUSTOM_POINTS.end()
        ));
    }
    let sorted = data.windows(2).all(|w| w[0].time_beats < w[1].time_beats);
    let in_range = data.iter().all(|p| {
        (0.0..=1.0).contains(&p.time_beats)
            && (0.0..=1.0).contains(&p.value)
            && (-1.0..=1.0).contains(&p.tension)
    });
    let ids: std::collections::HashSet<u64> = data.iter().map(|p| p.id).collect();
    if !sorted || !in_range || ids.len() != data.len() {
        return Err("is out of order, out of range or repeats an id".to_string());
    }
    Ok(data
        .iter()
        .map(|p| AutomationPoint {
            id: p.id,
            time_beats: p.time_beats,
            value: p.value,
            tension: p.tension,
        })
        .collect())
}

const PHASE_CLIP_START: &str = "clip-start";
const PHASE_SONG_BARS: &str = "song-bars";
const MODE_PULSE: &str = "pulse";
const MODE_GATE: &str = "gate";

pub(crate) fn generator_to_data(generator: &Generator) -> GeneratorData {
    match generator {
        Generator::Schrittmacher(s) => GeneratorData::Schrittmacher(SchrittmacherData {
            phase: match s.phase {
                Phase::ClipStart => PHASE_CLIP_START,
                Phase::SongBars => PHASE_SONG_BARS,
            }
            .to_string(),
            mode: match s.mode {
                Mode::Pulse => MODE_PULSE,
                Mode::Gate => MODE_GATE,
            }
            .to_string(),
            rows: s
                .rows
                .iter()
                .map(|r| SchrittmacherRowData {
                    note: r.note,
                    rate: r.rate.label().to_string(),
                    length: r.length,
                    velocity: r.velocity,
                    offset_pct: r.offset_pct as i32,
                    steps: r.steps.to_vec(),
                    pitch: r.pitch.to_vec(),
                    pan: r.pan.to_vec(),
                })
                .collect(),
        }),
    }
}

/// Validates a file's generator into the runtime one: every out-of-range value
/// is clamped and every unknown name takes the Init value, each with a warning.
pub(crate) fn generator_from_data(data: GeneratorData, warnings: &mut LoadWarnings) -> Generator {
    match data {
        GeneratorData::Schrittmacher(d) => {
            Generator::Schrittmacher(schrittmacher_from_data(d, warnings))
        }
    }
}

fn schrittmacher_from_data(d: SchrittmacherData, warnings: &mut LoadWarnings) -> Schrittmacher {
    let mut s = Schrittmacher::init();
    s.phase = match d.phase.as_str() {
        PHASE_CLIP_START => Phase::ClipStart,
        PHASE_SONG_BARS => Phase::SongBars,
        other => {
            warnings.push(format!(
                "generator: unknown phase \"{other}\", using clip-start"
            ));
            s.phase
        }
    };
    s.mode = match d.mode.as_str() {
        MODE_PULSE => Mode::Pulse,
        MODE_GATE => Mode::Gate,
        other => {
            warnings.push(format!("generator: unknown mode \"{other}\", using pulse"));
            s.mode
        }
    };
    if d.rows.len() != ROWS {
        warnings.push(format!(
            "generator: {} rows, expected {ROWS}; padded or cut",
            d.rows.len()
        ));
    }
    let init_rows = std::mem::take(&mut s.rows);
    let mut given = d.rows.into_iter();
    s.rows = init_rows
        .into_iter()
        .enumerate()
        .map(|(i, init)| match given.next() {
            Some(row) => row_from_data(row, i + 1, warnings),
            // A padding row is silent: the Init's own steps would add notes.
            None => Row {
                steps: [0; STEPS],
                ..init
            },
        })
        .collect();
    s
}

fn row_from_data(d: SchrittmacherRowData, number: usize, warnings: &mut LoadWarnings) -> Row {
    let what = |field: &str| format!("row {number} {field}");
    let rate = Rate::ALL
        .into_iter()
        .find(|r| r.label() == d.rate)
        .unwrap_or_else(|| {
            warnings.push(format!(
                "generator: row {number} has unknown rate \"{}\", using 1/16",
                d.rate
            ));
            Rate::N16
        });
    // One bad value makes the row's whole pattern untrustworthy: all-off, one line.
    let mut steps = [0; STEPS];
    if d.steps.len() == STEPS && d.steps.iter().all(|&v| v <= 127) {
        steps.copy_from_slice(&d.steps);
    } else {
        warnings.push(format!(
            "generator: row {number} steps must be {STEPS} velocities of 0-127; cleared"
        ));
    }
    Row {
        note: clamp_warn(
            d.note as i32,
            i32::from(*NOTE_RANGE.start()),
            i32::from(*NOTE_RANGE.end()),
            &what("note"),
            warnings,
        ) as u8,
        rate,
        length: clamp_warn(d.length as i32, 1, STEPS as i32, &what("length"), warnings) as u8,
        velocity: clamp_warn(d.velocity as i32, 1, 127, &what("velocity"), warnings) as u8,
        offset_pct: clamp_warn(d.offset_pct, -100, 100, &what("offset"), warnings) as i8,
        pitch: step_lane(
            &d.pitch,
            &steps,
            steps::PITCH_RANGE,
            &format!("generator: {}", what("pitch")),
            warnings,
        ),
        pan: step_lane(
            &d.pan,
            &steps,
            steps::PAN_STEPS,
            &format!("generator: {}", what("pan")),
            warnings,
        ),
        steps,
    }
}

/// A row's pitch or pan lane: absent is all 0; a wrong count or a value past `limit`
/// clears the lane with one warning; an off step's value is dropped (it is always 0).
fn step_lane<const N: usize>(
    given: &[i8],
    steps: &[u8; N],
    limit: i8,
    what: &str,
    warnings: &mut LoadWarnings,
) -> [i8; N] {
    let mut lane = [0; N];
    if given.is_empty() {
        return lane;
    }
    if given.len() != N || given.iter().any(|v| !(-limit..=limit).contains(v)) {
        warnings.push(format!(
            "{what} must be {N} values of -{limit}..{limit}; cleared"
        ));
        return lane;
    }
    for (i, &v) in given.iter().enumerate() {
        if steps[i] > 0 {
            lane[i] = v;
        }
    }
    lane
}

fn clamp_warn(value: i32, min: i32, max: i32, what: &str, warnings: &mut LoadWarnings) -> i32 {
    let clamped = value.clamp(min, max);
    if clamped != value {
        warnings.push(format!("generator: {what} {value} clamped to {clamped}"));
    }
    clamped
}

pub(crate) fn performance_to_data(p: &Performance) -> PerformanceData {
    let Velocity { range, offset } = p.velocity;
    let Humanize {
        timing,
        length,
        velocity,
        release_velocity,
        pan,
        tuning,
    } = p.humanize;
    PerformanceData {
        enabled: p.enabled,
        seed: p.seed,
        vary_per_pass: p.vary_per_pass,
        chance: chance_to_data(p.chance),
        arp: arp_to_data(p.arp),
        strum: strum_to_data(p.strum),
        flam: flam_to_data(p.flam),
        humanize: HumanizeData {
            timing: timing.into(),
            length: length.into(),
            velocity: velocity.into(),
            release_velocity: release_velocity.into(),
            pan: pan.into(),
            tuning: tuning.into(),
        },
        velocity: VelocityData {
            range,
            offset: offset.into(),
        },
    }
}

/// A file's performance settings, each value clamped into its range with one warning
/// naming `clip`.
pub(crate) fn performance_from_data(
    d: PerformanceData,
    clip: &str,
    warnings: &mut LoadWarnings,
) -> Performance {
    let what = |value: &str| format!("MIDI clip {clip:?}: Velocity {value}");
    let v = d.velocity;
    let range = &midi_performance::VELOCITY_RANGE;
    let offset = &midi_performance::VELOCITY_OFFSET;
    let h = d.humanize;
    let humanize_what = |value: &str| format!("MIDI clip {clip:?}: Humanize {value}");
    let amount = |value: i32, range: &RangeInclusive<u8>, name: &str, w: &mut LoadWarnings| {
        int_in(value, range.clone(), &humanize_what(name), w)
    };
    let humanize = Humanize {
        timing: amount(
            h.timing,
            &midi_performance::HUMANIZE_TIMING,
            "timing",
            warnings,
        ),
        length: amount(
            h.length,
            &midi_performance::HUMANIZE_LENGTH,
            "length",
            warnings,
        ),
        velocity: amount(
            h.velocity,
            &midi_performance::HUMANIZE_VELOCITY,
            "velocity",
            warnings,
        ),
        release_velocity: amount(
            h.release_velocity,
            &midi_performance::HUMANIZE_RELEASE_VELOCITY,
            "release velocity",
            warnings,
        ),
        pan: amount(h.pan, &midi_performance::HUMANIZE_PAN, "pan", warnings),
        tuning: amount(
            h.tuning,
            &midi_performance::HUMANIZE_TUNING,
            "tuning",
            warnings,
        ),
    };
    let chance_what = |value: &str| format!("MIDI clip {clip:?}: Chance {value}");
    let c = d.chance;
    let chance = Chance {
        chance: int_in(
            c.chance,
            midi_performance::CHANCE,
            &chance_what("chance"),
            warnings,
        ),
        skew: int_in(
            c.skew,
            midi_performance::CHANCE_SKEW,
            &chance_what("skew"),
            warnings,
        ),
        protect_root: c.protect_root,
    };
    let arp_what = |value: &str| format!("MIDI clip {clip:?}: Arp {value}");
    let a = d.arp;
    let pattern = a.pattern.as_deref().and_then(|id| {
        let pattern = arp_patterns::Pattern::from_id(id);
        if pattern.is_none() {
            warnings.push(format!(
                "{} \"{id}\", using Off",
                arp_what("has an unknown pattern")
            ));
        }
        pattern
    });
    let rate = crate::GRID_OPTIONS
        .into_iter()
        .find(|&r| i64::from(r) == a.rate)
        .unwrap_or_else(|| {
            warnings.push(format!(
                "{} {} is not a grid division, using 1/{}",
                arp_what("rate"),
                a.rate,
                midi_performance::ARP_RATE_DEFAULT
            ));
            midi_performance::ARP_RATE_DEFAULT
        });
    let arp = Arp {
        pattern,
        rate,
        range: int_in(
            a.range,
            midi_performance::ARP_RANGE,
            &arp_what("range"),
            warnings,
        ),
    };
    let strum_what = |value: &str| format!("MIDI clip {clip:?}: Strum {value}");
    let direction = d.strum.direction.as_deref().and_then(|id| {
        let direction = StrumDirection::from_id(id);
        if direction.is_none() {
            warnings.push(format!(
                "{} \"{id}\", using Off",
                strum_what("has an unknown direction")
            ));
        }
        direction
    });
    let strum = Strum {
        direction,
        speed: int_in(
            d.strum.speed,
            midi_performance::STRUM_SPEED,
            &strum_what("speed"),
            warnings,
        ),
    };
    let flam_what = |value: &str| format!("MIDI clip {clip:?}: Flam {value}");
    let f = d.flam;
    let flam = Flam {
        time: int_in(
            f.time,
            midi_performance::FLAM_TIME,
            &flam_what("time"),
            warnings,
        ),
        level: int_in(
            f.level,
            midi_performance::FLAM_LEVEL,
            &flam_what("level"),
            warnings,
        ),
        above: int_in(
            f.above,
            midi_performance::FLAM_ABOVE,
            &flam_what("above"),
            warnings,
        ),
    };
    Performance {
        enabled: d.enabled,
        seed: d.seed,
        vary_per_pass: d.vary_per_pass,
        chance,
        arp,
        strum,
        flam,
        humanize,
        velocity: Velocity {
            range: lfo_number(
                v.range,
                (*range.start(), *range.end()),
                midi_performance::VELOCITY_RANGE_DEFAULT,
                &what("range"),
                warnings,
            ),
            offset: int_in(v.offset, offset.clone(), &what("offset"), warnings),
        },
    }
}

/// `value` clamped into `range` as a `T`, with one warning when it was outside.
fn int_in<T: Copy + Into<i32> + TryFrom<i32>>(
    value: i32,
    range: RangeInclusive<T>,
    what: &str,
    warnings: &mut LoadWarnings,
) -> T {
    let clamped = value.clamp((*range.start()).into(), (*range.end()).into());
    if clamped != value {
        warnings.push(format!("{what} {value} clamped to {clamped}"));
    }
    // Within `range` now, so the conversion holds.
    T::try_from(clamped).unwrap_or(*range.start())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("project_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes `file` as Save would, through `pieces::split`, keeping the song's id.
    fn write_file(dir: &Path, file: &ProjectFile) {
        let id = read_song(dir).map_or(1, |song| song.project_id);
        let file = serde_json::from_value(serde_json::to_value(file).unwrap()).unwrap();
        let pieces = pieces::split(file, id).unwrap();
        let durability = crate::platform::fs::Durability::Unsynced;
        crate::app_project_io::write_song_for_tests(dir, &pieces, durability).unwrap();
    }

    /// No "color" key means the colour comes from the name.
    #[test]
    fn an_absent_colour_reads_as_no_pick() {
        let data: SampleLibraryData = serde_json::from_str(
            r#"{"id": 1, "name": "Kick", "path": "samples/kick.wav", "natural_length_secs": 1.0}"#,
        )
        .unwrap();
        assert_eq!(data.color, None);
    }

    #[test]
    fn the_song_round_trips() {
        let dir = temp_dir("json");
        let file = ProjectFile {
            daw_version: "0.1.0".to_string(),
            project_name: "Test Song".to_string(),
            tempo_bpm: 128.0,
            time_sig_num: 3,
            time_sig_den: 4,
            grid_division: 16,
            snap_enabled: false,
            declick_clip_edges: false,
            swing: 62.0,
            key: Some(KeyData {
                root: 9,
                scale: "dorian".to_string(),
            }),
            count_in: CountInData {
                on_record: false,
                on_play: true,
                bars: 2,
            },
            follow: "smooth".to_string(),
            loop_range: Some(LoopRangeData {
                start: 4.0,
                end: 12.0,
            }),
            master_volume: 90.0,
            master_pan: 55.0,
            midi_library: vec![MidiLibraryData {
                id: 1,
                name: "Bass Loop".to_string(),
                midi_file: "midi/Bass Loop.mid".to_string(),
                generator: None,
                note_expressions: Vec::new(),
                performance: None,
                skips_midi_effects: false,
                pitch_view: None,
                automation_lanes: vec![MidiAutomationLaneData {
                    target: MidiAutomationTargetData::Cc { number: 74 },
                    instances: vec![AutomationInstanceData {
                        id: None,
                        clip_id: 3,
                        placement: PlacementData {
                            start_beat: 0.0,
                            trim_start: 0.0,
                            length: None,
                        },
                    }],
                }],
            }],
            sample_library: vec![SampleLibraryData {
                id: 2,
                name: "Kick".to_string(),
                color: Some("#12abef".to_string()),
                path: "samples/kick.wav".to_string(),
                natural_length_secs: 2.0,
                tempo_bpm: Some(100.0),
            }],
            tempo_row: None,
            automation_library: vec![AutomationLibraryData {
                domain: Some("knob".to_string()),
                mode: Some("absolute".to_string()),
                id: 3,
                name: "Fade".to_string(),
                points: vec![
                    AutomationPointData {
                        id: 1,
                        time_beats: 0.0,
                        value: 0.0,
                        tension: 0.0,
                    },
                    AutomationPointData {
                        id: 2,
                        time_beats: 4.0,
                        value: 100.0,
                        tension: 0.5,
                    },
                ],
                length_beats: 4.0,
                generator: None,
            }],
            master_effects: Vec::new(),
            master_effects_off: false,
            tracks: vec![
                TrackData {
                    id: 7,
                    parent_id: None,
                    linked_to: None,
                    midi_claims: Vec::new(),
                    height: TrackHeightData {
                        state: HeightStateData::Expanded,
                        expanded_multiple: Some(3.0),
                    },
                    folded: false,
                    height_before_fold: None,
                    name: "0. Sampler".to_string(),
                    color: None,
                    input_volume: 80.0,
                    input_pan: 30.0,
                    output_volume: 75.0,
                    pan: 40.0,
                    muted: true,
                    solo: false,
                    kind: "instrument".to_string(),
                    midi_instances: vec![MidiInstanceData {
                        id: None,
                        midi_id: 1,
                        placement: PlacementData {
                            start_beat: 0.0,
                            trim_start: 0.0,
                            length: Some(4.0),
                        },
                    }],
                    sample_instances: vec![SampleInstanceData {
                        id: None,
                        sample_id: 2,
                        placement: PlacementData {
                            start_beat: 8.0,
                            trim_start: 0.0,
                            length: Some(2.0),
                        },
                        fade_in: ClipFadeData {
                            manual_secs: Some(0.25),
                            curve: Some(-0.5),
                        },
                        fade_out: ClipFadeData {
                            manual_secs: None,
                            curve: None,
                        },
                        gain_db: -3.5,
                        stretch: StretchData::Ratio(1.2),
                    }],
                    automation_targets: Vec::new(),
                    automation_instances: Vec::new(),
                    instrument: InstrumentData::Plugin {
                        plugin: PluginData {
                            source: PluginSourceData::Clap {
                                plugin_path: "/opt/plugins/sampler.clap".to_string(),
                                plugin_id: "com.slimphonic.sampler".to_string(),
                            },
                            display_name: "Sampler".to_string(),
                            params: vec![("Decay Tension".to_string(), 0.2)],
                            state_path: Some("plugins/track_1.clapstate".to_string()),
                        },
                        sample_path: Some("samples/kick.wav".to_string()),
                    },
                    effects: Vec::new(),
                    effects_off: false,
                    midi_effects: Vec::new(),
                    midi_effects_off: false,
                    route_targets: vec![RouteEdgeData {
                        target: RouteTargetData::Master,
                        gain: 100.0,
                    }],
                    audio_input: AudioInputData::Bound {
                        source_id: "alsa_input.usb-MOTU_M4".to_string(),
                        source_channels: 4,
                        source_name: Some("MOTU M4".to_string()),
                        channels: AudioInputChannelsData::Stereo { left: 0, right: 1 },
                        display_name: "MOTU M4 (In 1+2)".to_string(),
                    },
                    hardware: None,
                    returns_from: None,
                    latency_base_frames: 0,
                    latency_trim: 0.0,
                    latency_measured_for: None,
                    groovebox: None,
                    frozen: None,
                },
                TrackData {
                    id: 3,
                    parent_id: Some(7),
                    linked_to: Some(7),
                    midi_claims: Vec::new(),
                    height: TrackHeightData {
                        state: HeightStateData::Collapsed,
                        expanded_multiple: None,
                    },
                    folded: false,
                    height_before_fold: Some(TrackHeightData {
                        state: HeightStateData::Standard,
                        expanded_multiple: None,
                    }),
                    name: "Automation".to_string(),
                    color: None,
                    input_volume: 0.0,
                    input_pan: 50.0,
                    output_volume: 0.0,
                    pan: 50.0,
                    muted: false,
                    solo: false,
                    kind: "automation".to_string(),
                    midi_instances: Vec::new(),
                    sample_instances: Vec::new(),
                    // Targets the Sampler above by its id.
                    automation_targets: vec![SavedTarget {
                        target: AutomationTargetData::TrackStrip {
                            track_id: 7,
                            control: crate::parameters::StripControl::Volume,
                        },
                        name: "Volume".to_string(),
                    }],
                    automation_instances: vec![AutomationInstanceData {
                        id: None,
                        clip_id: 3,
                        placement: PlacementData {
                            start_beat: 0.0,
                            trim_start: 0.0,
                            length: None,
                        },
                    }],
                    instrument: InstrumentData::Empty,
                    effects: Vec::new(),
                    effects_off: false,
                    midi_effects: Vec::new(),
                    midi_effects_off: false,
                    route_targets: vec![RouteEdgeData {
                        target: RouteTargetData::Master,
                        gain: 100.0,
                    }],
                    audio_input: AudioInputData::None,
                    hardware: None,
                    returns_from: None,
                    latency_base_frames: 0,
                    latency_trim: 0.0,
                    latency_measured_for: None,
                    groovebox: None,
                    frozen: None,
                },
            ],
            samples_choice: SamplesChoice::Collect,
            links: vec![ControllerLinkData {
                device: "Pad:Pad MIDI 1".to_string(),
                channel: 0,
                cc: 74,
                target: SavedTarget {
                    target: AutomationTargetData::TrackStrip {
                        track_id: 1,
                        control: crate::parameters::StripControl::Volume,
                    },
                    name: "Volume".to_string(),
                },
                mode: "absolute".to_string(),
                mode_overridden: true,
            }],
        };

        write_file(&dir, &file);
        assert!(dir.join("song.json").exists());
        assert!(dir.join("samples").is_dir());

        let read_back = read_song(&dir).unwrap().file;
        assert_eq!(read_back.project_name, "Test Song");
        assert_eq!(read_back.time_sig_num, 3);
        assert_eq!(read_back.swing, 62.0);
        assert_eq!(
            read_back.key,
            Some(KeyData {
                root: 9,
                scale: "dorian".to_string()
            })
        );
        // A song saved before swing existed opens straight.
        let mut json = serde_json::to_value(&read_back).unwrap();
        json.as_object_mut().unwrap().remove("swing");
        let old: ProjectFile = serde_json::from_value(json).unwrap();
        assert_eq!(old.swing, crate::swing::SWING_MIN);
        assert_eq!(read_back.follow, "smooth");
        assert_eq!(
            read_back.count_in,
            CountInData {
                on_record: false,
                on_play: true,
                bars: 2
            }
        );
        // A song saved before the count-in rows and the follow mode existed
        // loads with the defaults.
        let mut json = serde_json::to_value(&read_back).unwrap();
        let object = json.as_object_mut().unwrap();
        assert!(object.remove("count_in").is_some() && object.remove("follow").is_some());
        let old: ProjectFile = serde_json::from_value(json).unwrap();
        assert_eq!(old.count_in, CountInData::default());
        assert_eq!(old.follow, "off");
        write_file(&dir, &file);
        assert_eq!(
            read_back.loop_range,
            Some(LoopRangeData {
                start: 4.0,
                end: 12.0
            })
        );
        assert_eq!(read_back.midi_library.len(), 1);
        assert_eq!(read_back.midi_library[0].name, "Bass Loop");
        assert_eq!(read_back.midi_library[0].automation_lanes.len(), 1);
        match &read_back.midi_library[0].automation_lanes[0].target {
            MidiAutomationTargetData::Cc { number } => assert_eq!(*number, 74),
            _ => panic!("expected Cc{{number: 74}}"),
        }
        assert_eq!(
            read_back.midi_library[0].automation_lanes[0].instances[0].clip_id,
            3
        );
        assert_eq!(read_back.sample_library.len(), 1);
        assert_eq!(read_back.sample_library[0].name, "Kick");
        assert_eq!(read_back.sample_library[0].path, "samples/kick.wav");
        assert_eq!(read_back.sample_library[0].natural_length_secs, 2.0);
        assert_eq!(read_back.tracks.len(), 2);
        assert_eq!(read_back.links.len(), 1);
        assert_eq!(Some(read_back.links[0].cc), Some(74));
        assert_eq!(read_back.tracks[0].name, "0. Sampler");
        assert_eq!(read_back.tracks[0].kind, "instrument");
        assert_eq!(read_back.tracks[0].sample_instances.len(), 1);
        assert_eq!(read_back.tracks[0].sample_instances[0].sample_id, 2);
        assert_eq!(
            read_back.tracks[0].sample_instances[0].placement.start_beat,
            8.0
        );
        assert!(read_back.tracks[0].muted);
        match &read_back.tracks[0].audio_input {
            AudioInputData::Bound {
                source_id,
                source_channels,
                source_name,
                channels,
                ..
            } => {
                assert_eq!(source_id, "alsa_input.usb-MOTU_M4");
                assert_eq!(*source_channels, 4);
                assert_eq!(source_name.as_deref(), Some("MOTU M4"));
                assert_eq!(
                    *channels,
                    AudioInputChannelsData::Stereo { left: 0, right: 1 }
                );
            }
            _ => panic!("expected a bound input to round-trip"),
        }
        assert!(matches!(
            read_back.tracks[1].audio_input,
            AudioInputData::None
        ));
        assert_eq!(read_back.tracks[0].midi_instances.len(), 1);
        assert_eq!(read_back.tracks[0].midi_instances[0].midi_id, 1);
        assert!(
            (read_back.tracks[0].midi_instances[0]
                .placement
                .length
                .unwrap()
                - 4.0)
                .abs()
                < 0.001
        );

        assert_eq!(read_back.automation_library.len(), 1);
        assert_eq!(read_back.automation_library[0].name, "Fade");
        assert_eq!(read_back.automation_library[0].points.len(), 2);
        assert!((read_back.automation_library[0].points[1].tension - 0.5).abs() < 0.001);

        assert_eq!(read_back.tracks[1].kind, "automation");
        assert_eq!(read_back.tracks[1].id, 3);
        assert_eq!(read_back.tracks[1].parent_id, Some(7));
        assert_eq!(read_back.tracks[1].linked_to, Some(7));
        assert_eq!(read_back.tracks[0].height, file.tracks[0].height);
        assert_eq!(read_back.tracks[1].height, file.tracks[1].height);
        assert_eq!(
            read_back.tracks[1].height_before_fold,
            file.tracks[1].height_before_fold
        );
        assert_eq!(read_back.tracks[1].automation_instances.len(), 1);
        assert_eq!(read_back.tracks[1].automation_instances[0].clip_id, 3);
        match read_back.tracks[1].automation_targets.as_slice() {
            [SavedTarget {
                target: AutomationTargetData::TrackStrip { track_id, control },
                ..
            }] => {
                assert_eq!(
                    (*track_id, *control),
                    (7, crate::parameters::StripControl::Volume)
                )
            }
            other => panic!("expected one volume TrackStrip of track 7, got {other:?}"),
        }
        match &read_back.tracks[0].instrument {
            InstrumentData::Plugin {
                plugin:
                    PluginData {
                        source: PluginSourceData::Clap { plugin_id, .. },
                        params,
                        ..
                    },
                sample_path,
            } => {
                assert_eq!(sample_path.as_deref(), Some("samples/kick.wav"));
                assert_eq!(plugin_id, "com.slimphonic.sampler");
                assert!((params[0].1 - 0.2).abs() < 0.001);
            }
            _ => panic!("expected CLAP instrument data"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    fn copy(dir: &Path, source: &Path) -> PathBuf {
        copy_into_samples(dir, source, crate::platform::fs::Durability::Synced).unwrap()
    }

    #[test]
    fn the_same_sample_imported_twice_is_one_file() {
        let dir = temp_dir("copy_twice");
        let outside = temp_dir("copy_twice_src");
        let (a, b) = (outside.join("a"), outside.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("Kick.wav"), b"AAAA").unwrap();
        // Another folder, another case, the same bytes.
        std::fs::write(b.join("kick.wav"), b"AAAA").unwrap();

        let first = copy(&dir, &a.join("Kick.wav"));
        assert_eq!(
            first,
            sample_path_for(&dir.join("samples"), "Kick", &a.join("Kick.wav"))
        );
        assert_eq!(copy(&dir, &a.join("Kick.wav")), first);
        assert_eq!(
            copy(&dir, &b.join("kick.wav")),
            first,
            "the hash decides, not the stem"
        );
        // A copy of the copy (Save As) keeps its name instead of adding the hash again.
        let other = temp_dir("copy_twice_other");
        assert_eq!(copy(&other, &first).file_name(), first.file_name());
        std::fs::remove_dir_all(&other).ok();
        assert_eq!(std::fs::read_dir(dir.join("samples")).unwrap().count(), 1);

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn a_file_already_at_the_name_with_other_bytes_is_never_overwritten() {
        let dir = temp_dir("copy_taken");
        let outside = temp_dir("copy_taken_src");
        std::fs::write(outside.join("Kick.wav"), b"AAAA").unwrap();
        // Someone's other bytes sit at the very name this file would get.
        let taken = sample_path_for(&dir.join("samples"), "Kick", &outside.join("Kick.wav"));
        std::fs::create_dir_all(dir.join("samples")).unwrap();
        std::fs::write(&taken, b"other bytes").unwrap();

        let stored = copy(&dir, &outside.join("Kick.wav"));

        assert_ne!(stored, taken);
        assert_eq!(std::fs::read(&taken).unwrap(), b"other bytes");
        assert_eq!(std::fs::read(&stored).unwrap(), b"AAAA");
        assert_eq!(copy(&dir, &outside.join("Kick.wav")), stored, "found again");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn two_samples_with_one_name_and_other_bytes_get_two_files() {
        let dir = temp_dir("copy_names");
        let outside = temp_dir("copy_names_src");
        let (a, b) = (outside.join("a"), outside.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // Equal lengths still differ by content.
        std::fs::write(a.join("kick.wav"), b"1234").unwrap();
        std::fs::write(b.join("kick.wav"), b"1235").unwrap();

        let (one, two) = (
            copy(&dir, &a.join("kick.wav")),
            copy(&dir, &b.join("kick.wav")),
        );
        assert_ne!(one, two);
        for path in [&one, &two] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                name.starts_with("kick-") && name.ends_with(".wav"),
                "{name}"
            );
        }
        assert_eq!(std::fs::read(&one).unwrap(), b"1234");
        assert_eq!(std::fs::read(&two).unwrap(), b"1235");
        assert_eq!(copy(&dir, &b.join("kick.wav")), two);
        assert_eq!(std::fs::read_dir(dir.join("samples")).unwrap().count(), 2);

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn a_sample_file_name_is_made_safe_and_hashed() {
        assert_eq!(
            sample_file_name_with("a/b: c", &"0".repeat(64), "wav", 8),
            "a_b_ c-00000000.wav"
        );
    }

    #[test]
    fn a_lengthened_name_shows_without_its_hash_and_is_not_hashed_twice() {
        let long = format!("kick-{}", "0123abcd".repeat(2));
        let hash = "0123abcd".repeat(8);
        // A stem that already carries its 8-digit hash gets the 16-digit one in its place.
        assert_eq!(
            sample_file_name_with("kick-0123abcd", &hash, "wav", 16),
            format!("kick-{}.wav", &hash[..16])
        );
        assert_eq!(
            sample_file_name_with(&long, &hash, "wav", 32),
            format!("kick-{}.wav", &hash[..32])
        );
    }

    #[test]
    fn relative_to_uses_forward_slashes() {
        let dir = PathBuf::from("/tmp/proj");
        let path = dir.join("samples").join("kick.wav");
        assert_eq!(relative_to(&dir, &path), "samples/kick.wav");
    }

    /// A raw 16-byte `TUid` must round-trip through JSON exactly.
    #[test]
    fn effect_slot_data_vst3_round_trips() {
        let slot = EffectSlotData {
            id: None,
            plugin: PluginData {
                source: PluginSourceData::Vst3 {
                    so_path:
                        "/usr/lib/vst3/Surge XT Effects.vst3/Contents/x86_64-linux/Surge XT Effects.so"
                            .to_string(),
                    class_id: [
                        171, 205, 239, 1, 18, 52, 171, 205, 86, 109, 98, 65, 83, 103, 88, 84,
                    ],
                },
                display_name: "Surge XT Effects".to_string(),
                params: vec![("Mix".to_string(), 0.75)],
                state_path: Some("plugins/1_2.vst3state".to_string()),
            },
            bypassed: true,
            sidechain_source_track_id: Some(2),
            midi_source_track_id: Some(3),
            follows_reference: None,
        };
        let json = serde_json::to_string(&slot).unwrap();
        let read_back: EffectSlotData = serde_json::from_str(&json).unwrap();
        let PluginSourceData::Vst3 { so_path, class_id } = read_back.plugin.source else {
            panic!("expected Vst3 slot data, got {json}");
        };
        assert_eq!(
            so_path,
            "/usr/lib/vst3/Surge XT Effects.vst3/Contents/x86_64-linux/Surge XT Effects.so"
        );
        assert_eq!(
            class_id,
            [171, 205, 239, 1, 18, 52, 171, 205, 86, 109, 98, 65, 83, 103, 88, 84]
        );
        assert_eq!(read_back.plugin.display_name, "Surge XT Effects");
        assert_eq!(read_back.plugin.params, vec![("Mix".to_string(), 0.75)]);
        assert!(read_back.bypassed);
        assert_eq!(read_back.sidechain_source_track_id, Some(2));
        assert_eq!(read_back.midi_source_track_id, Some(3));
        assert_eq!(
            read_back.plugin.state_path.as_deref(),
            Some("plugins/1_2.vst3state")
        );
    }

    #[test]
    fn a_link_round_trips_its_override_and_a_song_without_the_key_loads_as_detected() {
        let json = r#"{"device":"Pad","channel":0,"cc":74,
            "target":{"target":{"owner_kind":"TrackStrip","track_id":1,"control":"volume"},
            "name":"Volume"},"mode":"absolute"}"#;
        let old: ControllerLinkData = serde_json::from_str(json).unwrap();
        assert!(!old.mode_overridden);
        let again: ControllerLinkData = serde_json::from_str(
            &serde_json::to_string(&ControllerLinkData {
                mode_overridden: true,
                ..old
            })
            .unwrap(),
        )
        .unwrap();
        assert!(again.mode_overridden);
    }

    #[test]
    fn a_bad_source_id_in_a_hand_edited_project_warns_once() {
        let bound = |id: &str, channels: u8| AudioInputData::Bound {
            source_id: id.to_string(),
            source_channels: channels,
            source_name: None,
            channels: AudioInputChannelsData::Mono { channel: 0 },
            display_name: "x".to_string(),
        };
        let mut warnings = LoadWarnings::default();
        let cases = [
            bound("mic\0evil", 2),
            bound(&"a".repeat(2000), 2),
            bound("Mic:capture_1", 0),
            bound("Mic:capture_1", 99),
        ];
        for case in cases {
            let checked = audio_input_checked(case, "Vocals", &mut warnings);
            assert!(matches!(checked, AudioInputData::None));
        }
        let ok = audio_input_checked(bound("Mic:capture_1", 2), "Vocals", &mut warnings);
        assert!(matches!(ok, AudioInputData::Bound { .. }));
        let message = warnings.into_status_message("Loaded").unwrap();
        assert_eq!(message.matches("track \"Vocals\"").count(), 4, "{message}");
        assert!(message.contains("NUL") && message.contains("1024") && message.contains("99"));
    }
}
