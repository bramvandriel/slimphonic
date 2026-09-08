mod audio;
mod clap_host;
mod effects;
mod embedded_gui;
mod instrument;
mod ladspa;
mod metering;
mod midi;
mod midi_file;
mod name_color;
mod params;
mod piano_roll;
mod project;
mod theme;
mod ui;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;
use serde::Serialize;

/// Shared row height for the main panel's channel rows and the mixer's
/// channel rows, so the two stay vertically aligned as channels are
/// added/removed.
const ROW_HEIGHT: f32 = 48.0;
pub(crate) const KNOB_SIZE: f32 = 28.0;
/// Fixed width of the channel-name column. Fixed (rather than
/// content-driven) so every row's timeline lane starts at the same x
/// position, and so the ruler can reserve the identical amount of space.
const NAME_COL_WIDTH: f32 = 92.0;
const NAME_MAX_CHARS: usize = 11;
const MUTE_COL_WIDTH: f32 = 24.0;
/// Width of the channel-reorder drag-handle column, leftmost in every
/// channel row (before the input-volume knob).
const REORDER_HANDLE_WIDTH: f32 = 16.0;
/// Height of the timing ruler shown above the channel rows. The mixer
/// panel reserves the same amount of empty space above its rows so the
/// two panels' rows line up.
const RULER_HEIGHT: f32 = 20.0;
/// One text size used everywhere in the UI; headings are distinguished by
/// weight (bold), not by a larger size.
const UI_FONT_SIZE: f32 = 13.0;

/// Every volume knob in the DAW (channel input, mixer output, Master,
/// and per-connection routing gain) shares this same default and range:
/// 0..120%, unity gain (no change) at 100%, with headroom above that to
/// amplify a signal a little rather than only ever attenuate it.
const DEFAULT_VOLUME: f32 = 100.0;
const VOLUME_MAX: f32 = 120.0;
const DEFAULT_PAN: f32 = 50.0; // center

/// Time signatures worth supporting for now — free-form ones aren't useful
/// yet since nothing (grid, snapping, a future piano roll) reasons about
/// odd ones, and restricting to these lets the whole thing be one dropdown.
const TIME_SIG_PRESETS: [(u32, u32); 3] = [(2, 4), (3, 4), (4, 4)];
/// Snap-grid resolutions, as "1 beat divided into N" and labeled "1/N" —
/// binary values for straight subdivisions, the others for triplet feels.
/// `pub(crate)` because the piano roll uses the same set for its own,
/// independent grid.
pub(crate) const GRID_OPTIONS: [u32; 8] = [2, 3, 4, 6, 8, 12, 16, 24];
/// Audio callback buffer sizes offered in the top bar — `None` is the
/// device's own default; the rest are frames per callback, powers of two
/// like every other audio app offers. Larger trades latency for headroom,
/// which matters once a plugin-heavy chain is doing real work per block.
const BUFFER_SIZE_OPTIONS: [Option<u32>; 7] = [None, Some(64), Some(128), Some(256), Some(512), Some(1024), Some(2048)];
/// How long a press-and-hold on a MIDI tab entry takes to trigger a
/// rename, in seconds.
const LONG_PRESS_SECONDS: f64 = 0.5;

pub(crate) fn grid_option_label(division: u32) -> String {
    format!("1/{division}")
}

/// Rounds `beat` to the nearest grid line when snapping is on; returns it
/// unchanged otherwise. A free function (not a `&self` method) so it can
/// be called from inside closures that already hold a mutable borrow of
/// `self.channels` — `MinimalDawApp::snap_beat` just delegates here.
fn snap_beat(beat: f32, grid_division: u32, snap_enabled: bool) -> f32 {
    if !snap_enabled {
        return beat;
    }
    let step = 1.0 / grid_division as f32;
    (beat / step).round() * step
}

/// Suffix characters tried, in order, when a MIDI clip name collides —
/// "1".."9" then "A".."Z", appended (not prepended, unlike channel
/// naming) since that's what reads naturally for something like "Bass 2".
const NAME_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The counter alphabet for a freshly-created MIDI clip's default name
/// (see `default_midi_clip_name`) — "1".."9" then "A".."Z", same
/// characters as `NAME_SUFFIXES` but with its own recursive continuation
/// once all 35 are taken (see `midi_default_suffix`) instead of ever
/// giving up.
const MIDI_DEFAULT_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The Nth (1-based) suffix in the default-MIDI-name counting scheme:
/// "1", "2", ... "9", "A", ... "Z" for `n` in `1..=35`; past that it
/// prepends "Z" and recurses — "Z1", "Z2", ... "ZZ", "ZZ1", ... — rather
/// than a standard bijective-base-35 counter (which would move on to
/// "A1" after "Z"), since a stable "Z" prefix reads more clearly as
/// "still counting past Z" than a leading letter that looks like it
/// could be a fresh first letter.
fn midi_default_suffix(n: u64) -> String {
    let chars: Vec<char> = MIDI_DEFAULT_SUFFIXES.chars().collect();
    let base = chars.len() as u64;
    if n <= base {
        chars[(n - 1) as usize].to_string()
    } else {
        format!("Z{}", midi_default_suffix(n - base))
    }
}

/// The first whitespace-separated word in `name` that contains a letter
/// — trimmed of any leading/trailing punctuation — or `None` if there
/// isn't one. Skips a purely-numeric leading token (like the "3" in a
/// disambiguated channel name "3. Vital") so it lands on the actually
/// meaningful word instead.
fn first_alphanumeric_word(name: &str) -> Option<String> {
    name.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .find(|w| w.chars().any(|c| c.is_alphabetic()))
        .map(|w| w.to_string())
}

/// A freshly-created MIDI clip's default name: `<word>_<suffix>` where
/// `word` is `source_channel`'s own first alphanumeric word (its
/// instrument's name, typically — "Vital" for a channel named "Vital" or
/// "3. Vital") and `suffix` is the first free `midi_default_suffix`
/// value — "Vital_1", "Vital_2", and so on. Falls back to plain "MIDI"
/// naming (see `make_unique_name`) with no source channel to draw a word
/// from.
fn default_midi_clip_name(channels: &[Channel], midi_library: &[piano_roll::MidiClip], source_channel: Option<usize>) -> String {
    let Some(word) = source_channel.and_then(|idx| channels.get(idx)).and_then(|c| first_alphanumeric_word(&c.name)) else {
        return make_unique_name("MIDI", |n| midi_library.iter().any(|c| c.name == n)).unwrap_or_else(|| "MIDI".to_string());
    };
    for n in 1u64.. {
        let candidate = format!("{word}_{}", midi_default_suffix(n));
        if !midi_library.iter().any(|c| c.name == candidate) {
            return candidate;
        }
    }
    unreachable!("midi_default_suffix never repeats, so a free candidate always exists")
}

/// If `desired` doesn't collide (per `taken`), returns it unchanged.
/// Otherwise tries appending " 1", " 2", ... " 9", " A", ... " Z" and
/// returns the first that's free. `None` if all 36 of those still
/// collide too — the caller should then ask the user to pick a different
/// name outright rather than silently failing.
fn make_unique_name(desired: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    if !taken(desired) {
        return Some(desired.to_string());
    }
    for ch in NAME_SUFFIXES.chars() {
        let candidate = format!("{desired} {ch}");
        if !taken(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Splits a trailing " N" or "-N" token off `name` — `N` being either a
/// run of digits or a single letter — returning `(prefix, separator,
/// token)`. `None` if the name doesn't end that way.
fn split_trailing_token(name: &str) -> Option<(&str, char, &str)> {
    let last_sep = name.rfind([' ', '-'])?;
    let sep = name.as_bytes()[last_sep] as char;
    let (prefix, rest) = name.split_at(last_sep);
    let token = &rest[1..];
    if !token.is_empty() && (token.chars().all(|c| c.is_ascii_digit()) || (token.chars().count() == 1 && token.chars().next().unwrap().is_ascii_alphabetic())) {
        Some((prefix, sep, token))
    } else {
        None
    }
}

/// Clone naming: if `base` ends with a recognizable "N" or single-letter
/// token (space- or dash-separated), increments it — "Vital A" clones to
/// "Vital B", "Bass-3" clones to "Bass-4" — so a family of clips reads as
/// a sequence. Falls back to the general uniqueness scheme (`make_unique_
/// name`) if there's no such token, the increment is somehow still taken,
/// or the token can't be incremented further (a letter already at 'Z').
fn clone_midi_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if let Some((prefix, sep, token)) = split_trailing_token(base) {
        let incremented = if let Ok(n) = token.parse::<u64>() {
            Some((n + 1).to_string())
        } else {
            let ch = token.chars().next().unwrap();
            if (ch.is_ascii_uppercase() && ch != 'Z') || (ch.is_ascii_lowercase() && ch != 'z') {
                Some((((ch as u8) + 1) as char).to_string())
            } else {
                None
            }
        };
        if let Some(inc) = incremented {
            let candidate = format!("{prefix}{sep}{inc}");
            if !taken(&candidate) {
                return candidate;
            }
            if let Some(unique) = make_unique_name(&candidate, &taken) {
                return unique;
            }
        }
    }
    make_unique_name(base, &taken).unwrap_or_else(|| format!("{base} (copy)"))
}

/// A piano roll's standalone "audition just this clip" playback — see
/// `MinimalDawApp::step_clip_preview`. Never touches the song transport;
/// just fires `note_on`/`note_off` directly on `channel_id`'s track on a
/// wall-clock timer, looping every `clip.length_beats(...)`.
struct ClipPreview {
    clip_id: u64,
    channel_id: u64,
    /// `MinimalDawApp::ui_time` when the current loop iteration's beat 0
    /// last occurred.
    loop_start_time: f64,
    /// Where the last frame's step left off, in beats since the current
    /// loop iteration's start — compared against this frame's position to
    /// find which notes' onsets/releases just got crossed. Starts at a
    /// tiny negative sentinel so a note sitting exactly at beat 0 still
    /// fires on the very first step.
    cursor_beat: f32,
    /// Pitches currently sounding because of this preview, each with the
    /// in-loop beat at which to release it — released early (and
    /// cleared) on a loop wrap or when the preview stops.
    sounding: Vec<(u8, f32)>,
}

/// One placement of a library MIDI clip (`piano_roll::MidiClip`,
/// referenced by `midi_id`) on a channel's lane. The same clip can be
/// placed several times — on one channel or several — each instance with
/// its own song position and its own trimmed playback window into the
/// clip's notes: dragging an instance's left edge later increases
/// `trim_start` (skipping more of the clip's own beginning, so it "kicks
/// in" further into the clip) without moving the clip's own notes or
/// affecting any other instance; dragging the right edge only changes
/// `length`.
#[derive(Clone)]
struct MidiClipInstance {
    /// Stable identity for this placement, independent of the clip it
    /// references (several instances can share one `midi_id`) and of its
    /// position in the channel's list.
    id: u64,
    midi_id: u64,
    /// Where this instance starts in the song's absolute beats.
    start_beat: f32,
    /// Offset into the referenced clip's own beat-0-relative notes where
    /// this instance's playback window begins.
    trim_start: f32,
    /// How many beats of the clip, starting at `trim_start`, this
    /// instance actually plays — `None` until the user explicitly drags
    /// either edge, meaning "not pinned yet: track the clip's own current
    /// length" (so a freshly placed instance grows automatically as notes
    /// are added). The moment either edge gets dragged, this becomes
    /// `Some`, pinned to whatever that drag left it at, and stops
    /// auto-growing — see `effective_length`.
    length: Option<f32>,
}

impl MidiClipInstance {
    /// The instance's actual on-lane length right now: the pinned value
    /// if the user has ever resized an edge, otherwise the referenced
    /// clip's current length minus this instance's own trim — so an
    /// untouched instance's block keeps growing on the lane as notes are
    /// added in the piano roll, exactly matching what it'll actually
    /// play. Zero if the clip no longer exists.
    fn effective_length(&self, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> f32 {
        match self.length {
            Some(v) => v,
            None => midi_library.iter().find(|c| c.id == self.midi_id).map(|c| (c.length_beats(beats_per_bar) - self.trim_start).max(0.0)).unwrap_or(0.0),
        }
    }
}

/// A discovered plugin, regardless of which backend hosts it — lets the
/// Plugins tab, the Instruments tab's file browser, and the effect-chain
/// drop logic treat LADSPA and CLAP identically everywhere except the one
/// spot that actually has to load one (`add_effect_to_chain`).
#[derive(Clone)]
enum AnyPluginInfo {
    Ladspa(Arc<ladspa::LadspaPluginInfo>),
    Clap(Arc<clap_host::ClapPluginInfo>),
}

impl AnyPluginInfo {
    fn name(&self) -> &str {
        match self {
            AnyPluginInfo::Ladspa(p) => &p.name,
            AnyPluginInfo::Clap(p) => &p.name,
        }
    }
    /// Whether this is a generator (droppable onto a channel row, like the
    /// bundled Sampler/Additive Synth) rather than an effect (droppable
    /// only onto a channel's or Master's effect chain). LADSPA has no
    /// concept of an instrument at all — every LADSPA plugin is an effect.
    fn is_instrument(&self) -> bool {
        match self {
            AnyPluginInfo::Ladspa(_) => false,
            AnyPluginInfo::Clap(p) => p.is_instrument,
        }
    }
    fn hover_text(&self) -> String {
        match self {
            AnyPluginInfo::Ladspa(p) => format!(
                "{} (LADSPA)\n{} in / {} out, {} control{}\nDrag onto a channel or Master's chain.",
                p.maker,
                p.audio_in_count,
                p.audio_out_count,
                p.control_count,
                if p.control_count == 1 { "" } else { "s" }
            ),
            AnyPluginInfo::Clap(p) if p.is_instrument => {
                format!("{} (CLAP instrument)\nClick: add as a new channel. Drag onto a channel: change its instrument. Drag onto the + slot: add a new channel.", p.vendor)
            }
            AnyPluginInfo::Clap(p) => format!("{} (CLAP)\nDrag onto a channel or Master's chain.", p.vendor),
        }
    }
}

/// What's currently being dragged: a `.wav`, an instrument type, or a
/// plugin from the left panel (the first two droppable onto a channel row
/// or the add-channel slot, the plugin onto a channel's or Master's
/// effect chain); an existing MIDI instance being repositioned/moved
/// between channels (dragged directly off a channel's own lane); a
/// library MIDI clip being placed as a brand-new instance (dragged from
/// the MIDI tab); or a mixer routing connection being drawn from a
/// channel's own connector dot to another strip's.
#[derive(Clone)]
enum DragPayload {
    Wav(PathBuf),
    /// Dragged (past the cable-pull radius) from a channel's own routing
    /// endpoint — dropping it on another channel's or Master's endpoint
    /// adds that destination to the source channel's `route_targets`.
    /// Carries the source channel's stable `id`, not its index, since the
    /// drag can outlive a reorder.
    RouteConnection { source_channel_id: u64 },
    Instrument(InstrumentKind),
    /// `grab_offset_beats` is where within the instance the drag actually
    /// started (beats past its own `start_beat`) — the landing preview
    /// and the eventual drop both subtract it back out, so the point you
    /// grabbed stays under the cursor instead of the instance's left
    /// edge always snapping there.
    MidiInstance { source_channel_idx: usize, instance_id: u64, grab_offset_beats: f32 },
    MidiFromLibrary(u64),
    Plugin(AnyPluginInfo),
    /// Dragged from a channel row's reorder handle — dropping it on
    /// another row moves it there. Indexed rather than id-keyed since the
    /// move is applied immediately on drop, the same frame the index is
    /// still valid.
    ChannelReorder { from_idx: usize },
}

/// Absolute paths to this app's two bundled CLAP instrument plugins —
/// baked in at compile time from the source tree's own location (`cargo
/// build` always knows where it is), same as any other build-time
/// constant. This only works for a locally built dev copy; a distributed
/// build would need these resolved relative to the installed app instead.
const BUNDLED_SAMPLER_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/minimal_daw_sampler/sampler.clap");
const BUNDLED_SAMPLER_ID: &str = "com.minimaldaw.sampler";
const BUNDLED_SYNTH_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/minimal_daw_synth/synth.clap");
const BUNDLED_SYNTH_ID: &str = "com.minimaldaw.additive_synth";

/// The "Basic" entries quick-added from the Instruments tab. `Sampler`
/// and `AdditiveSynth` are real bundled CLAP plugins (see
/// `plugins/minimal_daw_sampler` and `plugins/minimal_daw_synth`), not
/// special-cased Rust modules — once loaded, a channel's slot doesn't
/// remember which of these it came from, it's just `InstrumentSlot::Clap`
/// like any other loaded plugin. `Bus` is different: it never loads a
/// plugin at all, just marks the channel as deliberately instrument-less
/// (see `Channel::is_bus`) — `bundled_path_and_id` is meaningless for it,
/// and every caller must check for it first, same as they'd check for any
/// other kind that needs different handling.
#[derive(Clone, Copy, PartialEq)]
enum InstrumentKind {
    Sampler,
    // The "+Add"/"Change Instrument" menus reach the bundled Additive
    // Synth through the generic discovered-plugin path now (it's just
    // another `available_plugins` entry, same as Vital) rather than
    // constructing this variant directly — kept for `bundled_path_and_id`
    // /`label`'s own match arms and exercised directly by tests.
    #[allow(dead_code)]
    AdditiveSynth,
    Bus,
}

impl InstrumentKind {
    fn bundled_path_and_id(self) -> (&'static str, &'static str) {
        match self {
            InstrumentKind::Sampler => (BUNDLED_SAMPLER_PATH, BUNDLED_SAMPLER_ID),
            InstrumentKind::AdditiveSynth => (BUNDLED_SYNTH_PATH, BUNDLED_SYNTH_ID),
            InstrumentKind::Bus => unreachable!("Bus has no bundled plugin -- callers must special-case it before calling this"),
        }
    }
    fn label(self) -> &'static str {
        match self {
            InstrumentKind::Sampler => "Sampler",
            InstrumentKind::AdditiveSynth => "Additive Synth",
            InstrumentKind::Bus => "Bus (no instrument)",
        }
    }
    /// A channel actually named after this kind uses this instead of the
    /// picker's more descriptive `label()` — "Bus (no instrument)" reads
    /// fine as a menu entry but is a poor, truncation-prone channel name
    /// next to Sampler/Additive Synth's own short ones.
    fn channel_name(self) -> &'static str {
        match self {
            InstrumentKind::Bus => "Bus",
            other => other.label(),
        }
    }
}

/// A loaded CLAP instrument plugin's GUI-facing state: its param list
/// (each control's `Arc<AtomicF32>` shared directly with the audio-thread
/// `clap_host::ClapInstrument`, same lock-free pattern every other module
/// in this app uses), and — only meaningful for a plugin with a
/// `clap.state`-backed sample, like the bundled Sampler — where that
/// sample lives on disk. There is no more special-cased "Sampler"/"Synth"
/// GUI or DSP code anywhere in this app; every instrument, bundled or
/// not, is hosted exactly this way.
struct ClapInstrumentHandle {
    plugin_path: PathBuf,
    plugin_id: String,
    display_name: String,
    controls: Vec<effects::EffectControl>,
    sample_path: Mutex<Option<PathBuf>>,
}

/// What, if anything, is plugged into a channel's instrument slot.
enum InstrumentSlot {
    Empty,
    Clap(Arc<ClapInstrumentHandle>),
}

// --- unsaved-changes detection ---
//
// Rather than threading `self.dirty = true` through every single knob,
// drag, and edit across the whole UI (mixer knobs, ADSR knobs, piano-roll
// note edits, ...) — tedious and easy to miss a spot — we instead snapshot
// everything that matters into a plain serializable struct and compare its
// JSON against the JSON captured at the last save. Cheap (no file I/O, a
// few KB of JSON) and, unlike a hand-maintained flag, can't drift out of
// sync with what actually changed.

#[derive(Serialize)]
struct DirtySnapshot {
    project_name: String,
    tempo_bpm: f32,
    time_sig_num: u32,
    time_sig_den: u32,
    grid_division: u32,
    snap_enabled: bool,
    master_volume: f32,
    master_pan: f32,
    midi_library: Vec<MidiClipSnapshot>,
    channels: Vec<ChannelSnapshot>,
}

#[derive(Serialize)]
struct MidiClipSnapshot {
    id: u64,
    name: String,
    notes: Vec<(u8, f32, f32)>,
}

#[derive(Serialize)]
struct ChannelSnapshot {
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    midi_instances: Vec<(u64, f32, f32, Option<f32>)>,
    instrument: InstrumentSnapshot,
}

#[derive(Serialize)]
enum InstrumentSnapshot {
    Empty,
    Clap { plugin_id: String, params: Vec<(String, f32)>, sample_path: Option<String> },
}

// --- app-level undo/redo ---
//
// A separate, coarser-grained undo stack from the piano roll's: it
// checkpoints the whole channel list before any *structural* action a
// misclick could plausibly need undoing — add/remove a channel, change or
// load an instrument, create or move a MIDI clip — not continuous
// per-frame changes like dragging a volume knob, which would flood the
// stack with near-duplicate states for no real benefit. Restoring rebuilds
// every channel from scratch (fresh track, fresh instrument params) rather
// than trying to patch live `Arc`s in place — simpler and, since window
// identity is keyed by the stable numeric `id` saved in the snapshot (not
// by which `Arc` backs it), just as correct.
struct AppSnapshot {
    channels: Vec<ChannelSnap>,
    midi_library: Vec<piano_roll::MidiClip>,
}

struct ChannelSnap {
    id: u64,
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    is_bus: bool,
    route_targets: Vec<RouteEdge>,
    slot: SlotSnap,
    midi_instances: Vec<MidiClipInstance>,
}

enum SlotSnap {
    Empty,
    Clap { plugin_path: PathBuf, plugin_id: String, display_name: String, params: Vec<(String, f32)>, sample_path: Option<PathBuf> },
}

/// A filesystem-safe stand-in for a channel name, used for its `.mid`
/// filename — channel names can contain spaces and punctuation that are
/// fine on-screen but better avoided in a filename meant to be portable.
fn sanitize_filename(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Derives a channel name from a dropped sample's file name: strips a
/// leading run of alphanumeric characters, spaces, dots, and dashes —
/// the numeric-id-and-punctuation prefix many sample packs (Freesound's
/// own `<id>__<user>__<description>.<ext>` convention included) put in
/// front of the part that actually describes the sound — then drops the
/// extension. Falls back to the plain file stem if that strip would
/// otherwise leave nothing (a name with no such prefix to strip, e.g.
/// "kick.wav").
fn sample_display_name(path: &Path) -> String {
    let file_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let stripped = file_name.trim_start_matches(|c: char| c.is_alphanumeric() || c.is_whitespace() || c == '.' || c == '-');
    let stem = Path::new(stripped).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if stem.trim().is_empty() {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(file_name)
    } else {
        stem
    }
}

#[cfg(test)]
mod sample_display_name_tests {
    use super::*;

    #[test]
    fn strips_a_freesound_style_numeric_id_prefix() {
        assert_eq!(sample_display_name(Path::new("265998__bootstrap193__multi-clap.wav")), "__bootstrap193__multi-clap");
    }

    #[test]
    fn strips_a_short_alphanumeric_prefix_before_an_underscore() {
        assert_eq!(sample_display_name(Path::new("c5_synth_tone.wav")), "_synth_tone");
    }

    #[test]
    fn falls_back_to_the_plain_stem_when_theres_no_prefix_to_strip() {
        // Every character here is alphanumeric or a dot, so the strip
        // would otherwise consume the whole name (extension included),
        // leaving nothing -- the fallback keeps this a sane result
        // instead of an empty channel name.
        assert_eq!(sample_display_name(Path::new("kick.wav")), "kick");
    }
}

fn instrument_viewport_id(channel_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("instrument_editor", channel_id))
}

fn piano_roll_viewport_id(clip_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("piano_roll", clip_id))
}

/// One destination a channel's mixer output can go to — visualized as a
/// "rope" from its connector knob. `Master` (the default, and the only
/// option that existed before mixer routing) needs no id to find;
/// `Channel` names another channel's stable `id` so it survives that
/// channel being reordered. A `Channel::route_targets` list can hold
/// several of these at once (1-to-N fan-out). Resolved to the actual
/// `Arc<audio::TrackHandle>`s the audio engine sums into once a frame —
/// see the `route_targets` sync in `MinimalDawApp::update`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RouteTarget {
    Master,
    Channel(u64),
}

/// One outgoing connection from a channel: where it goes, and this
/// connection's own gain (0..100, default 100 at creation) — two
/// channels feeding the same destination each get their own independent
/// value here, rather than sharing one "how loud is this input" knob on
/// the destination. See `routing_endpoint_ui`'s per-edge binding in
/// `ui::mixer`.
#[derive(Clone, Copy, PartialEq, Debug)]
struct RouteEdge {
    target: RouteTarget,
    gain: f32,
}

struct Channel {
    /// Stable identity independent of position in `channels` — needed
    /// because the instrument editor's OS window is keyed off this (an
    /// index-keyed id would cause a channel's window to close and reopen
    /// under a new id whenever an earlier channel is removed).
    id: u64,
    name: String,
    /// Channel-row knob: input gain going into this channel's own
    /// instrument. Independent of `output_volume` — the two are separate
    /// stages, not mirrored. Meaningless (and hidden) for a Bus channel,
    /// which has no instrument of its own; a bus's *incoming* connections
    /// each carry their own gain instead — see `RouteEdge`.
    input_volume: f32, // 0.0 ..= 100.0
    /// Mixer-row knob: output gain to the master bus.
    output_volume: f32, // 0.0 ..= 100.0
    pan: f32, // 0.0 ..= 100.0 (50 = center)
    muted: bool,
    /// Shared with the audio engine's mixer thread; knob values are pushed
    /// into it every frame and it owns the real decoded clip buffers and
    /// (if any) the live instrument.
    track: Arc<audio::TrackHandle>,
    slot: InstrumentSlot,
    /// Deliberately empty — a group/bus channel added via the Insts tab's
    /// "Bus (no instrument)" entry rather than a channel nobody's gotten
    /// around to configuring yet. Purely a display distinction (its header
    /// shows "Bus" instead of the usual instrument picker) until something
    /// routes into it, at which point it also gets to run an effects chain
    /// on the summed signal before forwarding to its own route target.
    /// Cleared the moment a real instrument gets loaded into the slot.
    is_bus: bool,
    /// Every destination this channel's output goes to, each with its own
    /// gain — a channel (or Master) can appear at most once; empty means
    /// it goes nowhere. Support for 1-to-N routing (fan-out to several
    /// destinations, e.g. a channel feeding both Master and a
    /// sidechain-input bus) — see `RouteEdge` and the audio engine's
    /// per-callback topological mix order in `audio::mix_callback`.
    route_targets: Vec<RouteEdge>,
    /// Whether this channel's instrument editor window is currently open.
    /// Every instrument opens in its own native window (in preparation for
    /// CLAP/VST3 plugin editors later, which *must* — they render outside
    /// egui entirely), rather than inline in the main window.
    show_editor: bool,
    /// Whether that editor window's "Test Note" button is currently held
    /// down. Lives per-channel (not per-app) since more than one editor
    /// window can be open at once.
    test_note_held: bool,
    /// Which of the wrapper's tabs is showing — `None` means "no explicit
    /// choice yet", which defaults to `Native` for a plugin that supports
    /// embedding its own GUI (`clap.gui`, x11) and `Generic` otherwise;
    /// set explicitly once the user actually clicks a tab.
    wrapper_tab: Option<WrapperTab>,
    /// The plugin's own native GUI, embedded via a borderless companion
    /// window tracking the wrapper viewport's reserved content rect —
    /// live only while the `Native` tab is showing and the editor window
    /// is open. See `embedded_gui::EmbeddedPluginGui`.
    embedded_gui: Option<embedded_gui::EmbeddedPluginGui>,
    /// `MinimalDawApp::ui_time` this channel's instrument GUI was last
    /// *hidden* (soft-closed via `hide_editor`, not destroyed) — `None`
    /// while it's actually shown, or once it's been destroyed for real.
    /// Checked once a frame by `MinimalDawApp::destroy_long_hidden_
    /// editors`, which actually destroys a GUI that's stayed hidden long
    /// enough to reclaim its resources — see that method's own doc.
    gui_hidden_since: Option<f64>,
    /// Ballistics for the mixer's own VU-meter-style fill behind this
    /// channel's volume knob (`ui/mixer.rs`) — persistent per-channel so
    /// its hold/decay carries smoothly across frames instead of jumping
    /// straight to each new block's raw peak.
    vu_peak_hold: metering::PeakHold,

    /// Placements of library MIDI clips on this channel's lane — each one
    /// an independent, draggable/resizable box referencing a clip in
    /// `MinimalDawApp::midi_library` by id, not owning any notes itself.
    midi_instances: Vec<MidiClipInstance>,
}

impl Channel {
    fn new(name: &str, track: Arc<audio::TrackHandle>, id: u64) -> Self {
        Self {
            id,
            name: name.to_string(),
            input_volume: DEFAULT_VOLUME,
            output_volume: DEFAULT_VOLUME,
            pan: DEFAULT_PAN,
            muted: false,
            track,
            slot: InstrumentSlot::Empty,
            is_bus: false,
            route_targets: vec![RouteEdge { target: RouteTarget::Master, gain: 100.0 }],
            show_editor: false,
            test_note_held: false,
            wrapper_tab: None,
            embedded_gui: None,
            gui_hidden_since: None,
            vu_peak_hold: metering::PeakHold::new(metering::VU_HOLD_SECONDS, metering::VU_DECAY_DB_PER_SECOND),
            midi_instances: Vec::new(),
        }
    }

    /// *Really* closes this channel's instrument editor — destroys the
    /// plugin's native GUI resources for good, not just hides them. Only
    /// call this where the GUI genuinely isn't coming back for this
    /// instance: Change Instrument (the old one's being replaced),
    /// removing the channel, app exit — or `destroy_long_hidden_editors`,
    /// reclaiming one that's been merely hidden for a good while. Every
    /// "get this out of the way for now, might well come back to it"
    /// gesture should go through `hide_editor` instead — seem below for
    /// why that distinction is a real one, not just a naming nicety.
    fn close_editor(&mut self) {
        if self.embedded_gui.is_some() {
            self.track.with_clap_instrument_mut(|inst| inst.gui_destroy());
        }
        self.embedded_gui = None;
        self.show_editor = false;
        self.gui_hidden_since = None;
    }

    /// Closes this channel's instrument editor *window* without
    /// destroying the plugin's native GUI resources — reopening (`show_
    /// editor = true` again) is then just a re-show, not a rebuild. Used
    /// by every "close this editor for now" gesture: the editor window's
    /// own close button, opening a different channel's editor instead,
    /// and the main window regaining focus (which fires on every single
    /// focus transition back to it — extremely frequent during normal
    /// use, unlike an explicit close).
    ///
    /// This isn't just an optimization. A full `gui_destroy` +
    /// `gui_create` round trip on a fast close-then-reopen was observed
    /// crashing Vital's own EGL/BGFX surface setup outright ("Failed to
    /// create surface", `abort()`) — its own teardown from the previous
    /// `destroy()` most likely hadn't actually settled yet. Calling
    /// `gui_hide`/`gui_show` instead (CLAP's own dedicated pair for
    /// exactly this, distinct from `create`/`destroy` — see their own
    /// doc comments) sidesteps that architecturally: nothing is ever
    /// torn down or rebuilt for a plain show/hide, so there's no
    /// destroy/recreate race left to lose. The GUI does eventually get
    /// destroyed for real if it stays hidden long enough without being
    /// reopened — see `MinimalDawApp::destroy_long_hidden_editors` — so
    /// this doesn't just leak every instrument's GUI forever, it only
    /// defers reclaiming it.
    fn hide_editor(&mut self, now: f64) {
        if let Some(win) = self.embedded_gui.as_mut() {
            win.hide();
        }
        self.track.with_clap_instrument_mut(|inst| inst.gui_hide());
        self.show_editor = false;
        if self.embedded_gui.is_some() {
            self.gui_hidden_since = Some(now);
        }
    }
}

/// The instrument editor wrapper window's two tabs — see `Channel::wrapper_tab`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapperTab {
    /// The plugin's own native GUI, embedded via `clap.gui`.
    Native,
    /// This app's generic knob/slider panel (`draw_generic_instrument_panel`)
    /// — the only option for a plugin with no native GUI extension, and
    /// always available as a fallback even for one that has it.
    Generic,
}

/// Which loudness measure the Master strip's history chart (`ui/mixer.rs`)
/// is currently showing — clicking the chart cycles through these in
/// order, clearing its history each time so the previous mode's trace
/// never bleeds into the next one's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MasterChartMode {
    Lufs,
    Db,
    DbA,
}

impl MasterChartMode {
    pub(crate) fn next(self) -> Self {
        match self {
            MasterChartMode::Lufs => MasterChartMode::Db,
            MasterChartMode::Db => MasterChartMode::DbA,
            MasterChartMode::DbA => MasterChartMode::Lufs,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            MasterChartMode::Lufs => "LUFS",
            MasterChartMode::Db => "dB",
            MasterChartMode::DbA => "dB(A)",
        }
    }
}

struct MinimalDawApp {
    project_name: String,
    tempo_bpm: f32,
    time_sig_num: u32,
    time_sig_den: u32,
    /// Snap-grid resolution as "1 beat divided into N" (see `GRID_OPTIONS`);
    /// drawn as fine lines in each lane, and used to snap newly placed
    /// clips when `snap_enabled` is on.
    grid_division: u32,
    snap_enabled: bool,
    master_volume: f32,
    master_pan: f32,
    /// Ballistics for the mixer's Master volume-knob VU-meter-style fill
    /// — same idea as `Channel::vu_peak_hold`, just the one Master
    /// strip's own instance.
    master_vu_peak_hold: metering::PeakHold,
    /// Which measure the Master strip's loudness-history chart is
    /// currently showing — see `MasterChartMode`.
    master_chart_mode: MasterChartMode,
    /// The last 20 seconds of `master_chart_mode` readings, as
    /// `(ctx.input's time, reading in dB)` — oldest first, evicted past
    /// the 20s window every frame. Cleared whenever `master_chart_mode`
    /// changes (a mode switch is a fresh trace, not a continuation).
    master_chart_history: std::collections::VecDeque<(f64, f32)>,
    playing: bool,
    recording: bool,
    playhead_beats: f32,

    channels: Vec<Channel>,
    next_channel_id: u64,
    /// Set by `remove_channel` when the channel being removed still has
    /// its own instrument editor window open — holds that channel's id
    /// until the *next* frame, when `update` actually finishes the
    /// removal via `finish_remove_channel`. See `remove_channel`'s doc
    /// comment for why this one-frame gap matters.
    pending_channel_removal: Option<u64>,
    /// `ctx.input(|i| i.time)`, refreshed once at the very top of
    /// `update` — cached here so methods that don't already have `ctx`
    /// in scope (`start_clip_preview`, `step_clip_preview`) can still
    /// timestamp against "now" without threading it through everywhere.
    ui_time: f64,
    /// A piano roll's Space bar, toggled on/off — "audition just this
    /// clip, alone, through its own resolved instrument" (see
    /// `resolved_preview_channel_id`), looping at the clip's length,
    /// entirely independent of the song transport. `None` when nothing's
    /// previewing. See `step_clip_preview`.
    clip_preview: Option<ClipPreview>,
    /// `ui_time` any instrument's native GUI was last actually destroyed
    /// (`Channel::close_editor`'s real `gui_destroy`, from *any* channel
    /// — not just the one about to reopen) — read by `ui/effects_ui.rs`'s
    /// recreate-cooldown guard before letting a fresh `gui_create` run.
    /// Deliberately global rather than per-channel: a create on one
    /// plugin instance racing a destroy on a *different* one is just as
    /// plausible a way to repeat the destroy-then-recreate crash
    /// `hide_editor` mostly sidesteps as racing against its own — CLAP
    /// plugin libraries commonly share process-wide rendering/driver
    /// state (confirmed here: Vital's crash backtrace bottoms out in
    /// `libnvidia-gpucomp.so`, a *driver* library, not anything scoped to
    /// one instance) — so there's no reason to assume destroys and
    /// creates on two different instances can't contend with each other
    /// too. `None` when nothing's been destroyed (yet), or once the
    /// cooldown's comfortably elapsed.
    any_gui_destroyed_at: Option<f64>,
    /// Every named MIDI clip in the project's shared library — see the
    /// `MidiClipInstance` doc comment for how a channel places one on its
    /// lane. Alphabetically listed in the MIDI tab.
    midi_library: Vec<piano_roll::MidiClip>,
    next_midi_clip_id: u64,
    next_midi_instance_id: u64,
    selected_channel: Option<usize>,
    /// Whether the Master strip (not a real channel) is the current
    /// selection — mutually exclusive with `selected_channel`, so the
    /// bottom panel knows to show Master's routing instead of a channel's.
    master_selected: bool,
    /// Sideways "pluck" displacement of whichever mixer routing rope was
    /// last touched (see `draw_rope`), in points — 0 at rest. Driven
    /// directly while that rope's handle is dragged, then relaxed back
    /// to 0 by a damped spring each frame it isn't (`rope_pluck_velocity`
    /// is that spring's momentum). A channel can have several ropes
    /// visible at once now (1-to-N routing), so `rope_pluck_key`
    /// (the plucked rope's `(source channel id, destination)`) says
    /// which one this offset/velocity actually belongs to — every other
    /// rope draws with zero offset regardless of these two fields.
    rope_pluck_key: Option<(u64, RouteTarget)>,
    rope_pluck_offset: f32,
    rope_pluck_velocity: f32,
    file_browser: ui::FileBrowser,
    left_tab: ui::LeftTab,
    /// `left_tab` as of the *previous* frame — compared each frame to
    /// detect a tab switch, which is when the Browser's search box
    /// re-grabs keyboard focus (see `draw_file_browser`).
    left_tab_prev: ui::LeftTab,
    /// The Browser pane's shared search/filter text — one box, filtering
    /// whatever the active tab is currently showing (see
    /// `filter_and_rank`), not a separate filter per tab.
    browser_filter: String,
    status_message: Option<String>,
    /// Set while a `.wav` or instrument-type label is being dragged from
    /// the left panel; cleared on pointer release regardless of whether it
    /// landed on a channel.
    dragging: Option<DragPayload>,

    /// App-level undo/redo history (structural channel/instrument/clip
    /// actions — see the `AppSnapshot` doc comment). Separate from each
    /// MIDI clip's own note-edit undo stack.
    app_undo_stack: Vec<AppSnapshot>,
    app_redo_stack: Vec<AppSnapshot>,

    /// The open project's folder, if any — `None` means everything is
    /// still scratch/in-memory (WAVs load from wherever they were found,
    /// nothing gets copied anywhere). Set by New/Open, used by Save.
    project_dir: Option<PathBuf>,
    folder_picker: Option<ui::FolderPicker>,
    /// JSON of the project state as of the last successful save/new/open —
    /// compared each frame against the current state to drive the
    /// unsaved-changes indicator (see `DirtySnapshot`).
    last_saved_snapshot: Option<String>,
    dirty: bool,

    /// Index of the channel currently being renamed in-place, if any.
    renaming_channel: Option<usize>,
    rename_buffer: String,
    /// One-shot flag: the rename `TextEdit` requests focus on the frame
    /// renaming starts, and only that frame (requesting it every frame
    /// would prevent ever clicking away to cancel).
    rename_needs_focus: bool,

    /// Id of the library MIDI clip currently being renamed in-place, if
    /// any — same pattern as `renaming_channel`, just keyed by the
    /// library's own id instead of a list index (there's no fixed row
    /// index to key off once the list is alphabetically sorted).
    renaming_midi: Option<u64>,
    midi_rename_buffer: String,
    midi_rename_needs_focus: bool,
    /// Tracks a long-press-to-rename gesture on a MIDI tab row: which
    /// clip's label is being held down, and when the press started
    /// (`ui.input(|i| i.time)`), so a hold past the threshold triggers a
    /// rename without waiting for release the way a right-click menu
    /// would.
    midi_long_press: Option<(u64, f64)>,

    /// Tracks a long-press-to-rename gesture on a channel's name label —
    /// same pattern as `midi_long_press`, keyed by list index since
    /// channel rename already uses index-based `renaming_channel`.
    channel_long_press: Option<(usize, f64)>,

    /// Path of the sample file currently being renamed in-place, if any —
    /// same in-place-rename pattern as `renaming_midi`/`renaming_channel`,
    /// except confirming it also renames the real file on disk via
    /// `std::fs::rename` (see `MinimalDawApp::rename_sample_file`).
    renaming_sample: Option<PathBuf>,
    sample_rename_buffer: String,
    sample_rename_needs_focus: bool,
    /// Long-press-to-rename state for a sample row — same shape as
    /// `midi_long_press`, keyed by the sample's path since a directory
    /// listing has no other stable id.
    sample_long_press: Option<(PathBuf, f64)>,

    /// Tracks the root window's OS focus so an instrument editor window
    /// can be hidden the moment the user clicks back onto the main window
    /// (detected as a rising edge, not "currently focused", so opening a
    /// new editor doesn't immediately close itself).
    main_window_was_focused: bool,

    /// Shared vertical scroll offset for the channel list and the mixer,
    /// so the two stay aligned even once the list is long enough to
    /// scroll. Updated from the channel list (the "master") each frame
    /// and applied to the mixer's scroll area.
    channels_scroll_y: f32,
    /// Horizontal zoom/pan for the channel lanes and ruler: how many bars
    /// are visible at once, and how far scrolled in. Ctrl+scroll and
    /// middle-drag over the timeline adjust these.
    channels_visible_bars: f32,
    channels_scroll_beats: f32,

    /// `None` when no output device could be opened; the GUI still runs,
    /// just without sound (channels stay editable but nothing mixes).
    audio: Option<audio::AudioEngine>,
    /// Mirrors `audio.buffer_size_frames` for the top-bar dropdown to
    /// read/compare against without borrowing `audio` — kept in sync
    /// whenever `set_buffer_size` succeeds.
    buffer_size_frames: Option<u32>,
    audio_error: Option<String>,
    midi: midi::MidiManager,

    /// LADSPA and CLAP plugins found on disk at startup (see
    /// `ladspa::scan_plugins`/`clap_host::scan_plugins`) — listed in the
    /// Plugins tab, draggable onto a channel's or Master's effect chain.
    /// Rescanning would just mean calling those again; nothing here
    /// assumes it only ever happens once.
    available_plugins: Vec<AnyPluginInfo>,

    /// A second, independent directory browser (separate navigation state
    /// from `file_browser`) for the Instruments tab's plugin section — for
    /// finding a plugin anywhere on disk, not just the fixed system paths
    /// `available_plugins` was scanned from.
    plugin_browser: ui::FileBrowser,
    /// Every plugin found in `plugin_browser.current_dir`'s files,
    /// recomputed only when that directory changes — dlopen-ing every
    /// plugin file in view is too expensive to redo every single frame
    /// while the tab is just sitting open.
    plugin_browser_cache: (PathBuf, Vec<AnyPluginInfo>),
    /// A third, independent directory browser for the Midi tab's own
    /// "browse for more" section — finding a `.mid`/`.midi` file anywhere
    /// on disk to import into the shared library.
    midi_browser: ui::FileBrowser,
}

impl MinimalDawApp {
    fn new(ctx: egui::Context, audio: Option<audio::AudioEngine>, audio_error: Option<String>) -> Self {
        let mut midi = midi::MidiManager::new(ctx);
        midi.auto_connect();
        Self {
            project_name: "Untitled Project".to_string(),
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            grid_division: 2,
            snap_enabled: true,
            master_volume: DEFAULT_VOLUME,
            master_pan: 50.0,
            master_vu_peak_hold: metering::PeakHold::new(metering::VU_HOLD_SECONDS, metering::VU_DECAY_DB_PER_SECOND),
            master_chart_mode: MasterChartMode::Lufs,
            master_chart_history: std::collections::VecDeque::new(),
            playing: false,
            recording: false,
            playhead_beats: 0.0,
            channels: Vec::new(),
            next_channel_id: 0,
            pending_channel_removal: None,
            ui_time: 0.0,
            clip_preview: None,
            any_gui_destroyed_at: None,
            midi_library: Vec::new(),
            next_midi_clip_id: 0,
            next_midi_instance_id: 0,
            selected_channel: None,
            master_selected: false,
            rope_pluck_key: None,
            rope_pluck_offset: 0.0,
            rope_pluck_velocity: 0.0,
            file_browser: ui::FileBrowser::new(),
            status_message: None,
            left_tab: ui::LeftTab::Samples,
            left_tab_prev: ui::LeftTab::Samples,
            browser_filter: String::new(),
            dragging: None,
            app_undo_stack: Vec::new(),
            app_redo_stack: Vec::new(),
            project_dir: None,
            folder_picker: None,
            last_saved_snapshot: None,
            dirty: false,
            renaming_channel: None,
            rename_buffer: String::new(),
            rename_needs_focus: false,
            renaming_midi: None,
            midi_rename_buffer: String::new(),
            midi_rename_needs_focus: false,
            midi_long_press: None,
            channel_long_press: None,
            renaming_sample: None,
            sample_rename_buffer: String::new(),
            sample_rename_needs_focus: false,
            sample_long_press: None,
            main_window_was_focused: true,
            channels_scroll_y: 0.0,
            channels_visible_bars: audio::TIMELINE_BARS as f32,
            channels_scroll_beats: 0.0,
            buffer_size_frames: audio.as_ref().and_then(|a| a.buffer_size_frames),
            audio,
            audio_error,
            midi,
            available_plugins: ladspa::scan_plugins()
                .into_iter()
                .map(|p| AnyPluginInfo::Ladspa(Arc::new(p)))
                .chain(clap_host::scan_plugins().into_iter().map(|p| AnyPluginInfo::Clap(Arc::new(p))))
                .collect(),
            plugin_browser: ui::FileBrowser::new(),
            plugin_browser_cache: (PathBuf::new(), Vec::new()),
            midi_browser: ui::FileBrowser::new(),
        }
    }

    /// Rounds `beat` to the nearest grid line when snapping is on;
    /// returns it unchanged otherwise.
    fn snap_beat(&self, beat: f32) -> f32 {
        snap_beat(beat, self.grid_division, self.snap_enabled)
    }

    /// Rounds `beat` *down* to the start of whichever bar it falls in —
    /// unlike `snap_beat`, always applied regardless of the fine
    /// snap-grid setting. Used for placing a brand-new MIDI clip (see
    /// `place_new_midi_at`'s handling): a bar boundary is coarse enough
    /// that an accidental click still lands somewhere sane, and "which
    /// bar was I roughly clicking in" is a easier target to hit than any
    /// fine grid line.
    fn floor_to_bar(&self, beat: f32) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        (beat / beats_per_bar).floor() * beats_per_bar
    }

    /// Selects a real channel, deselecting Master if it was selected.
    fn select_channel(&mut self, idx: usize) {
        self.selected_channel = Some(idx);
        self.master_selected = false;
    }

    /// Picks a name unique among current channels: the instrument's plain
    /// type name if free, else that name prefixed "0. ", "1. ", ... "9. ",
    /// "A. ", "B. ", ... "Z. " — the first free prefix in that order.
    fn unique_instrument_name(&self, base: &str) -> String {
        self.unique_name_excluding(base, None)
    }

    /// Same as `unique_instrument_name`, but a specific channel's own
    /// current name is never treated as a collision — for renaming a
    /// channel in place (e.g. after loading a new sample into it),
    /// where checking against every OTHER channel is what's wanted, not
    /// including the one about to receive this exact name itself.
    fn unique_name_excluding(&self, base: &str, exclude_idx: Option<usize>) -> String {
        let taken = |candidate: &str| self.channels.iter().enumerate().any(|(j, c)| Some(j) != exclude_idx && c.name == candidate);
        if !taken(base) {
            return base.to_string();
        }
        const PREFIXES: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        for ch in PREFIXES.chars() {
            let candidate = format!("{ch}. {base}");
            if !taken(&candidate) {
                return candidate;
            }
        }
        format!("{base} {}", self.channels.len())
    }

    /// Creates a fresh, empty library clip, opens its piano roll
    /// immediately, and returns its id — the only way a MIDI clip comes
    /// into being. `source_channel`, when given (the channel whose lane
    /// was clicked to start this), names it after that channel's own
    /// instrument — see `default_midi_clip_name`; `None` (the "+ New
    /// MIDI" button, not tied to any one channel) falls back to plain
    /// "MIDI"/"MIDI N" naming. Either way the clip discards itself if its
    /// piano roll closes while it's still empty — see
    /// `close_piano_roll`.
    fn create_midi_clip(&mut self, source_channel: Option<usize>) -> u64 {
        self.push_app_undo();
        let name = default_midi_clip_name(&self.channels, &self.midi_library, source_channel);
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.show_piano_roll = true;
        clip.discard_if_closed_empty = true;
        self.midi_library.push(clip);
        id
    }

    /// Imports a `.mid`/`.midi` file from disk (the Midi tab's "Browse
    /// for more") as a new library clip — same shape as `create_midi_clip`
    /// (opens its piano roll immediately), except the name comes from the
    /// file itself (deduped against the library the same way a rename
    /// is) and the notes come from `midi_file::read_smf` instead of
    /// starting empty. Unlike a freshly created empty clip, an imported
    /// one already has real content, so it's never discarded just for
    /// having its piano roll closed unread.
    fn import_midi_file(&mut self, path: &Path) -> Result<u64, String> {
        let (notes, _tempo) = midi_file::read_smf(path).map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        self.push_app_undo();
        let desired = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "MIDI".to_string());
        let name = make_unique_name(&desired, |n| self.midi_library.iter().any(|c| c.name == n)).unwrap_or(desired);
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.notes = notes.into_iter().enumerate().map(|(i, n)| piano_roll::MidiNote { id: i as u64 + 1, note: n.note, start_beat: n.start_beat, length_beats: n.length_beats, velocity: n.velocity }).collect();
        clip.next_note_id = clip.notes.len() as u64 + 1;
        clip.show_piano_roll = true;
        self.midi_library.push(clip);
        Ok(id)
    }

    /// Closes a library clip's piano roll — every path that stops
    /// showing it (its own window's close button, opening a different
    /// clip's piano roll instead, clicking back on the main window) must
    /// go through this rather than setting `show_piano_roll = false`
    /// directly, so a freshly-created clip nobody ever added a note to
    /// (see `create_midi_clip`) gets discarded instead of lingering as a
    /// stray, empty, never-used clip in the library.
    fn close_piano_roll(&mut self, midi_id: u64) {
        // A closed window can't keep auditioning through it — see
        // `ClipPreview`.
        if self.clip_preview.as_ref().is_some_and(|p| p.clip_id == midi_id) {
            self.stop_clip_preview();
        }
        let discard = if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.show_piano_roll = false;
            clip.discard_if_closed_empty && clip.notes.is_empty()
        } else {
            false
        };
        if discard {
            self.midi_library.retain(|c| c.id != midi_id);
            for channel in &mut self.channels {
                channel.midi_instances.retain(|inst| inst.midi_id != midi_id);
            }
            if self.renaming_midi == Some(midi_id) {
                self.renaming_midi = None;
            }
        }
    }

    /// Which channel's instrument a piano roll's Space/Ctrl+Space preview
    /// and note-entry "ring" resolve to — the clip's own explicit
    /// dropdown override (`MidiClip::preview_channel_id`) if it's still
    /// valid (that channel still exists and still actually places this
    /// clip), else whichever channel places it first, scanning top to
    /// bottom. `None` only when the clip isn't placed anywhere yet.
    fn resolved_preview_channel_id(&self, clip_id: u64) -> Option<u64> {
        let explicit = self.midi_library.iter().find(|c| c.id == clip_id).and_then(|c| c.preview_channel_id);
        if let Some(id) = explicit {
            if self.channels.iter().any(|c| c.id == id && c.midi_instances.iter().any(|i| i.midi_id == clip_id)) {
                return Some(id);
            }
        }
        self.channels.iter().find(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id)).map(|c| c.id)
    }

    /// Starts (or restarts, if already previewing a different clip)
    /// `ClipPreview` for `clip_id` — a no-op if it isn't placed on any
    /// channel yet (nothing to audition through). See `ClipPreview`.
    fn start_clip_preview(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        let Some(channel_id) = self.resolved_preview_channel_id(clip_id) else { return };
        self.clip_preview = Some(ClipPreview { clip_id, channel_id, loop_start_time: self.ui_time, cursor_beat: -0.001, sounding: Vec::new() });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    fn stop_clip_preview(&mut self) {
        if let Some(preview) = self.clip_preview.take() {
            if let Some(channel) = self.channels.iter().find(|c| c.id == preview.channel_id) {
                for &(pitch, _) in &preview.sounding {
                    channel.track.note_off(pitch);
                }
            }
        }
    }

    /// Space, while a piano roll window has focus: start previewing this
    /// clip alone if nothing (or a different clip) is currently
    /// previewing, otherwise stop.
    fn toggle_clip_preview(&mut self, clip_id: u64) {
        if self.clip_preview.as_ref().is_some_and(|p| p.clip_id == clip_id) {
            self.stop_clip_preview();
        } else {
            self.start_clip_preview(clip_id);
        }
    }

    /// Ctrl+Space, while a piano roll window has focus: jump the *song*
    /// transport to this clip's first placement on its resolved
    /// instrument-channel and make sure it's playing — same "instrument"
    /// resolution as the dropdown/plain-Space preview, just seeking the
    /// real transport instead of auditioning standalone. Falls back to
    /// the plain-Space behavior (`start_clip_preview`) when that specific
    /// combination isn't placed anywhere, per the user's own spec.
    fn ctrl_space_seek_to_clip(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        let target = self.resolved_preview_channel_id(clip_id).and_then(|channel_id| {
            self.channels
                .iter()
                .find(|c| c.id == channel_id)
                .and_then(|c| c.midi_instances.iter().filter(|inst| inst.midi_id == clip_id).min_by(|a, b| a.start_beat.total_cmp(&b.start_beat)))
                .map(|inst| inst.start_beat)
        });
        match target {
            Some(start_beat) => {
                if let Some(audio) = &self.audio {
                    audio.seek(start_beat);
                    self.playhead_beats = start_beat;
                    if !self.playing {
                        audio.set_playing(true);
                        self.playing = true;
                    }
                }
            }
            None => self.start_clip_preview(clip_id),
        }
    }

    /// Steps `clip_preview` (if any) by however much wall-clock time has
    /// passed since last frame, firing `note_on`/`note_off` on the
    /// resolved channel's track for whatever the clip's own notes cross
    /// this frame, looping at the clip's length. Entirely independent of
    /// the song transport (`audio::AudioEngine`) — it never touches the
    /// real playhead or `set_midi_notes`, so it can never conflict with
    /// normal playback of the very same channel; `toggle_playback` and
    /// `ctrl_space_seek_to_clip` both stop this first specifically so the
    /// two mechanisms never run at once on the same notes.
    fn step_clip_preview(&mut self, ctx: &egui::Context) {
        let Some(mut preview) = self.clip_preview.take() else { return };
        let (Some(clip), Some(channel)) = (self.midi_library.iter().find(|c| c.id == preview.clip_id), self.channels.iter().find(|c| c.id == preview.channel_id)) else {
            self.clip_preview = None;
            return;
        };
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Only actually loop if the clip has an explicit loop point set
        // (the same marker used to repeat a motif when this clip's block
        // is stretched on a channel's lane) — otherwise this is a single
        // play-through: reaching the end just stops, it doesn't repeat.
        let looping = clip.loop_point > 0.0;
        let loop_len = if looping { clip.loop_point.max(0.05) } else { clip.length_beats(beats_per_bar).max(0.25) };
        let bps = self.tempo_bpm.max(1.0) / 60.0;
        let elapsed = (self.ui_time - preview.loop_start_time) as f32 * bps;
        let cur_beat = elapsed.rem_euclid(loop_len);
        let wrapped = cur_beat < preview.cursor_beat;

        if wrapped && !looping {
            // Reached the end with no loop point to repeat — stop
            // cleanly rather than wrapping back to the start.
            for &(pitch, _) in &preview.sounding {
                channel.track.note_off(pitch);
            }
            self.clip_preview = None;
            return;
        }

        if wrapped {
            for n in &clip.notes {
                if n.start_beat > preview.cursor_beat && n.start_beat <= loop_len {
                    channel.track.note_on(n.note, n.velocity);
                    preview.sounding.push((n.note, n.start_beat + n.length_beats));
                }
            }
            for &(pitch, _) in &preview.sounding {
                channel.track.note_off(pitch);
            }
            preview.sounding.clear();
        } else {
            preview.sounding.retain(|&(pitch, off_beat)| {
                let done = off_beat <= cur_beat;
                if done {
                    channel.track.note_off(pitch);
                }
                !done
            });
        }
        for n in &clip.notes {
            let onset = if wrapped { n.start_beat <= cur_beat } else { n.start_beat > preview.cursor_beat && n.start_beat <= cur_beat };
            if onset {
                channel.track.note_on(n.note, n.velocity);
                preview.sounding.push((n.note, n.start_beat + n.length_beats));
            }
        }
        preview.cursor_beat = cur_beat;
        self.clip_preview = Some(preview);
        ctx.request_repaint();
    }

    /// Renames a library clip, auto-suffixing on a collision (see
    /// `make_unique_name`). Returns `Err` (leaving the name unchanged) if
    /// even the auto-suffixed variants are all taken — the caller should
    /// then prompt for a genuinely different name.
    fn rename_midi_clip(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err(());
        }
        let unique = make_unique_name(desired, |n| self.midi_library.iter().any(|c| c.id != midi_id && c.name == n)).ok_or(())?;
        self.push_app_undo();
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.name = unique;
            // An explicit rename (whichever gesture triggered it) counts
            // as the clip having been named — the first-close naming
            // prompt (`draw_piano_roll_windows`) never needs to ask again.
            clip.named_once = true;
        }
        Ok(())
    }

    /// Duplicates a library clip's notes under a new, unique name —
    /// incrementing a trailing "N"/letter token if the source's name ends
    /// with one (see `clone_midi_name`). The clone starts out placed
    /// nowhere; drag it from the MIDI tab like any other clip.
    fn clone_midi_clip(&mut self, midi_id: u64) {
        let Some(source) = self.midi_library.iter().find(|c| c.id == midi_id) else { return };
        let base_name = source.name.clone();
        let notes = source.notes.clone();
        let default_length = source.default_length;
        let default_velocity = source.default_velocity;
        let grid_division = source.grid_division;
        // Copied notes keep their original ids, so the new clip's own
        // counter must start past them — otherwise the first fresh note
        // added to the clone could collide with one it was copied with.
        let next_note_id = source.next_note_id;

        let new_name = clone_midi_name(&base_name, |n| self.midi_library.iter().any(|c| c.name == n));

        self.push_app_undo();
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, new_name);
        clip.notes = notes;
        clip.default_length = default_length;
        clip.default_velocity = default_velocity;
        clip.grid_division = grid_division;
        clip.next_note_id = next_note_id;
        self.midi_library.push(clip);
    }

    /// Deletes a library clip and every instance of it on every channel —
    /// an instance with no backing clip left would be meaningless, so
    /// this cascades rather than leaving orphans.
    fn delete_midi_clip(&mut self, midi_id: u64) {
        self.push_app_undo();
        self.midi_library.retain(|c| c.id != midi_id);
        for channel in &mut self.channels {
            channel.midi_instances.retain(|inst| inst.midi_id != midi_id);
        }
        if self.renaming_midi == Some(midi_id) {
            self.renaming_midi = None;
        }
    }

    /// Display name for whatever MIDI clip a `DragPayload::MidiInstance`
    /// or `DragPayload::MidiFromLibrary` refers to, for the drag ghost and
    /// feedback row — "MIDI clip" if it's somehow already gone. Panics if
    /// called with any other payload variant; callers only do so from a
    /// match arm already guarded to one of the two MIDI variants.
    fn dragged_midi_name(&self, payload: &DragPayload) -> String {
        let midi_id = match payload {
            DragPayload::MidiInstance { source_channel_idx, instance_id, .. } => self
                .channels
                .get(*source_channel_idx)
                .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                .map(|inst| inst.midi_id),
            DragPayload::MidiFromLibrary(id) => Some(*id),
            _ => None,
        };
        midi_id
            .and_then(|id| self.midi_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "MIDI clip".to_string())
    }

    /// Places a new instance of library clip `midi_id` on `channel_idx`'s
    /// lane at `start_beat` — already whatever snap the caller wants
    /// (fine grid for an existing clip being dropped, a bar floor for a
    /// brand-new one — see `create_midi_clip`'s callers), just clamped to
    /// non-negative here. Its length is left unpinned (`None`) so it
    /// tracks the clip's own current length — see
    /// `MidiClipInstance::effective_length`. Does nothing if `midi_id` no
    /// longer exists.
    fn create_midi_instance(&mut self, channel_idx: usize, midi_id: u64, start_beat: f32) {
        if !self.midi_library.iter().any(|c| c.id == midi_id) {
            return;
        }
        let start_beat = start_beat.max(0.0);
        self.push_app_undo();
        let id = self.next_midi_instance_id;
        self.next_midi_instance_id += 1;
        if let Some(channel) = self.channels.get_mut(channel_idx) {
            channel.midi_instances.push(MidiClipInstance { id, midi_id, start_beat, trim_start: 0.0, length: None });
        }
    }

    /// Repositions an instance (snapped to the grid), moving it to a
    /// different channel's `midi_instances` list if dropped there — an
    /// instance isn't bound to any particular channel by identity, so
    /// moving it to another channel simply means that channel's
    /// instrument plays the referenced clip from now on.
    fn move_midi_instance(&mut self, source_idx: usize, instance_id: u64, target_idx: usize, new_start_beat: f32) {
        self.push_app_undo();
        let new_start_beat = self.snap_beat(new_start_beat.max(0.0));
        if source_idx == target_idx {
            if let Some(channel) = self.channels.get_mut(source_idx) {
                if let Some(inst) = channel.midi_instances.iter_mut().find(|c| c.id == instance_id) {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.channels.get_mut(source_idx) else { return };
        let Some(pos) = source.midi_instances.iter().position(|c| c.id == instance_id) else { return };
        let mut inst = source.midi_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.channels.get_mut(target_idx) {
            target.midi_instances.push(inst);
        } else if let Some(source) = self.channels.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.midi_instances.push(inst);
        }
    }

    /// Removes one *placement* of a library clip from a channel's lane —
    /// the clip itself (and any other placement of it, on this channel or
    /// any other) is completely untouched. The right-click counterpart to
    /// `create_midi_instance`: adding one is a single click, so removing
    /// one should be too.
    fn remove_midi_instance(&mut self, channel_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(channel) = self.channels.get_mut(channel_idx) {
            channel.midi_instances.retain(|inst| inst.id != instance_id);
        }
    }

    /// Finishes a Ctrl+drag duplicate started in `channels.rs`'s row
    /// loop: `dup` is a full clone of the original instance (same clip,
    /// position, trim, length) with `new_id` already predicted — via a
    /// plain read of `next_midi_instance_id` — *before* the loop that
    /// borrows `self.channels` even started, so `self.dragging` could
    /// reference it from the very first frame of the drag. This just
    /// makes that id real: bumps the counter past it and actually inserts
    /// the clone.
    fn finish_duplicate_midi_instance(&mut self, channel_idx: usize, new_id: u64, mut dup: MidiClipInstance) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_midi_instance_id = self.next_midi_instance_id.max(new_id + 1);
        if let Some(channel) = self.channels.get_mut(channel_idx) {
            channel.midi_instances.push(dup);
        }
    }

    /// Drops a WAV file onto a channel: feeds it into whatever's
    /// currently loaded there via `clap.state` if it accepts one (the
    /// bundled Sampler does) — or, if the channel is empty, loads a fresh
    /// bundled Sampler first and feeds it into that. A channel that
    /// already has some *other* instrument loaded (Additive Synth, a
    /// third-party synth, ...) is left alone: this used to silently swap
    /// such an instrument out for a Sampler whenever it didn't accept a
    /// sample, which is exactly backwards — dropping a WAV on a synth
    /// channel should tell you it can't take a sample, not quietly
    /// replace the synth you deliberately chose.
    fn load_wav_as_sampler(&mut self, idx: usize, path: &std::path::Path) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let buffer = match audio::load_audio_file_resampled(path, sample_rate) {
            Ok(b) => b,
            Err(e) => {
                self.status_message = Some(format!("Failed to load {}: {e}", path.display()));
                return;
            }
        };

        let Some(channel) = self.channels.get(idx) else { return };
        let is_empty = matches!(channel.slot, InstrumentSlot::Empty);

        self.push_app_undo();

        if is_empty {
            let (bundled_path, bundled_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_channel(idx, Path::new(bundled_path), bundled_id, InstrumentKind::Sampler.label(), &[], &None);
        }

        let Some(channel) = self.channels.get(idx) else { return };
        if !channel.track.instrument_load_sample(buffer) {
            self.status_message = Some(format!("{} can't load samples — drop a WAV on an empty channel or the + slot instead.", channel.name));
            self.select_channel(idx);
            return;
        }

        if let Some(InstrumentSlot::Clap(handle)) = self.channels.get(idx).map(|c| &c.slot) {
            *handle.sample_path.lock().unwrap() = Some(path.to_path_buf());
        }

        // Renaming after a successful load (not before) means a rejected
        // drop onto an incompatible instrument above never touches the
        // channel's name.
        let base_name = sample_display_name(path);
        let new_name = self.unique_name_excluding(&base_name, Some(idx));
        if let Some(channel) = self.channels.get_mut(idx) {
            channel.name = new_name;
        }

        self.select_channel(idx);
        self.status_message = None;
    }

    /// Loads the CLAP plugin at `plugin_path`/`plugin_id` into channel
    /// `idx`'s instrument slot, applies `params` by name, and (if
    /// `sample_path` is set) loads that `.wav` into it via `clap.state` —
    /// the one place that actually instantiates a plugin and installs it
    /// on a channel, shared by the "+Add"/"Change Instrument" menus
    /// (empty `params`, no `sample_path`), project-open, and undo/redo
    /// restore (both of which have real `params`/`sample_path` to
    /// reapply). A failure surfaces as the usual status message and
    /// leaves the channel's previous slot untouched.
    fn load_clap_instrument_onto_channel(&mut self, idx: usize, plugin_path: &Path, plugin_id: &str, display_name: &str, params: &[(String, f32)], sample_path: &Option<PathBuf>) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let info = clap_host::ClapPluginInfo {
            path: plugin_path.to_path_buf(),
            plugin_id: plugin_id.to_string(),
            name: display_name.to_string(),
            vendor: "minimal DAW".to_string(),
            is_instrument: true,
        };
        match clap_host::instantiate_instrument(&info, sample_rate, effects::MAX_BLOCK_FRAMES) {
            Ok((mut instrument, controls)) => {
                for (name, value) in params {
                    if let Some(control) = controls.iter().find(|c| &c.name == name) {
                        control.value.set(*value);
                    }
                }
                if let Some(path) = sample_path {
                    if let Ok(buffer) = audio::load_audio_file_resampled(path, sample_rate) {
                        if let Some(clap_instrument) = instrument.as_any_mut().downcast_mut::<clap_host::ClapInstrument>() {
                            clap_instrument.load_sample(&buffer);
                        }
                    }
                }
                let handle = Arc::new(ClapInstrumentHandle {
                    plugin_path: plugin_path.to_path_buf(),
                    plugin_id: plugin_id.to_string(),
                    display_name: display_name.to_string(),
                    controls,
                    sample_path: Mutex::new(sample_path.clone()),
                });
                if let Some(channel) = self.channels.get_mut(idx) {
                    // Whatever instrument used to live here (if any) is
                    // about to be dropped by `set_instrument` below — its
                    // own `Drop` tears its GUI down for real (`gui_
                    // destroy`, if it had one open) — but that leaves
                    // `embedded_gui` (our own companion window, wrapping
                    // *that* now-destroyed GUI) dangling: nothing above
                    // ever clears it when the instrument being replaced
                    // is the reason it's going away, only when the
                    // editor itself is closed first. Left stale, the new
                    // instrument's own first-ever embed would wrongly
                    // skip straight to reusing it instead of creating
                    // its own from scratch.
                    if channel.embedded_gui.is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    channel.embedded_gui = None;
                    channel.gui_hidden_since = None;
                    channel.track.set_instrument(Some(instrument));
                    channel.slot = InstrumentSlot::Clap(handle);
                    // Loading a real instrument here means this channel
                    // is no longer deliberately empty, wherever the call
                    // came from (add, "Change Instrument", a WAV/plugin
                    // drop) — same rule uniformly instead of every
                    // caller having to remember to clear it themselves.
                    channel.is_bus = false;
                }
            }
            Err(e) => self.status_message = Some(format!("Failed to load {display_name}: {e}")),
        }
    }

    /// Loads `plugin` for real and appends it to `chain` (a channel's or
    /// Master's effect chain — the chain itself doesn't care which),
    /// up to `effects::MAX_CHAIN_LEN` slots. A plugin that fails to
    /// instantiate (a broken third-party `.so`, say) surfaces as the
    /// usual status message instead of taking the app down.
    fn add_effect_to_chain(&mut self, chain: &effects::EffectChain, plugin: &AnyPluginInfo) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let mut slots = chain.slots.lock().unwrap();
        if slots.len() >= effects::MAX_CHAIN_LEN {
            drop(slots);
            self.status_message = Some(format!("Effect chain is full (max {}).", effects::MAX_CHAIN_LEN));
            return;
        }
        let result = match plugin {
            AnyPluginInfo::Ladspa(info) => ladspa::instantiate(info, sample_rate, effects::MAX_BLOCK_FRAMES),
            AnyPluginInfo::Clap(info) => clap_host::instantiate(info, sample_rate, effects::MAX_BLOCK_FRAMES),
        };
        match result {
            Ok((processor, controls)) => {
                slots.push(effects::EffectSlot::new(plugin.name().to_string(), controls, processor));
            }
            Err(e) => {
                drop(slots);
                self.status_message = Some(format!("Failed to load {}: {e}", plugin.name()));
            }
        }
    }

    /// Same as `add_effect_to_chain`, but resolves "the chain" itself from
    /// current selection (Master if selected, else the selected channel)
    /// — used by a plain click on an Effects-tab row, where (unlike a
    /// drag-and-drop onto a specific chain widget) there's no chain
    /// already at hand.
    fn add_effect_to_current_chain(&mut self, plugin: &AnyPluginInfo) {
        if self.master_selected {
            match self.audio.as_ref().map(|a| a.master_effects.clone()) {
                Some(chain) => self.add_effect_to_chain(&chain, plugin),
                None => self.status_message = Some("No audio device — effects unavailable.".to_string()),
            }
        } else if let Some(track) = self.selected_channel.and_then(|i| self.channels.get(i)).map(|c| c.track.clone()) {
            self.add_effect_to_chain(&track.effects, plugin);
        } else {
            self.status_message = Some("Select a channel or Master first.".to_string());
        }
    }

    /// Creates a new channel with `kind`'s bundled instrument loaded,
    /// named after it (see `unique_instrument_name`), and selects it.
    /// This is the only way channels come into being from the UI.
    fn add_channel(&mut self, kind: InstrumentKind) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.channel_name());
        let idx = self.add_channel_with_name(name);
        if kind == InstrumentKind::Bus {
            if let Some(channel) = self.channels.get_mut(idx) {
                channel.is_bus = true;
            }
        } else {
            let (path, id) = kind.bundled_path_and_id();
            self.load_clap_instrument_onto_channel(idx, Path::new(path), id, kind.label(), &[], &None);
        }
        self.select_channel(idx);
        idx
    }

    /// Creates a new, empty channel named exactly `name` (no auto-
    /// uniquifying) and returns its index — the low-level piece
    /// `add_channel`, project-open, and undo/redo restore all build on,
    /// loading a real instrument into it (or not) as a separate step.
    fn add_channel_with_name(&mut self, name: String) -> usize {
        let idx = self.channels.len();
        let track = match &self.audio {
            Some(engine) => engine.add_track(),
            None => audio::TrackHandle::new(),
        };
        let id = self.next_channel_id;
        self.next_channel_id += 1;
        self.channels.push(Channel::new(&name, track, id));
        idx
    }

    /// Swaps a channel's instrument and renames it to match the new one
    /// (an old custom name likely doesn't make sense for a different
    /// module) — used by the right-click "Change Instrument" menu.
    fn change_instrument(&mut self, idx: usize, kind: InstrumentKind) {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.channel_name());
        if kind == InstrumentKind::Bus {
            // A bus explicitly holds no generator — clear whatever
            // instrument was there rather than leaving it running
            // silently underneath the new "Bus" label.
            if let Some(channel) = self.channels.get_mut(idx) {
                channel.track.set_instrument(None);
                channel.slot = InstrumentSlot::Empty;
                channel.is_bus = true;
                channel.name = name;
            }
            return;
        }
        let (path, id) = kind.bundled_path_and_id();
        self.load_clap_instrument_onto_channel(idx, Path::new(path), id, kind.label(), &[], &None);
        if let Some(channel) = self.channels.get_mut(idx) {
            channel.name = name;
        }
    }

    /// Same as `add_channel`, but for a CLAP instrument plugin discovered
    /// on disk (the Insts tab) rather than one of the two bundled kinds —
    /// used by drag-onto-the-+-slot and click-to-add for those rows.
    fn add_channel_with_clap_plugin(&mut self, plugin_path: &Path, plugin_id: &str, display_name: &str) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_channel_with_name(name);
        self.load_clap_instrument_onto_channel(idx, plugin_path, plugin_id, display_name, &[], &None);
        self.select_channel(idx);
        idx
    }

    /// Same as `change_instrument`, but for a discovered CLAP instrument
    /// plugin rather than one of the two bundled kinds.
    fn change_instrument_to_clap_plugin(&mut self, idx: usize, plugin_path: &Path, plugin_id: &str, display_name: &str) {
        self.push_app_undo();
        let name = self.unique_instrument_name(display_name);
        self.load_clap_instrument_onto_channel(idx, plugin_path, plugin_id, display_name, &[], &None);
        if let Some(channel) = self.channels.get_mut(idx) {
            channel.name = name;
        }
    }

    /// Captures every channel's current structural state (not knob values
    /// alone — the whole instrument slot and MIDI clip list) into a
    /// restorable snapshot.
    fn snapshot_channels(&self) -> AppSnapshot {
        AppSnapshot {
            channels: self
                .channels
                .iter()
                .map(|c| ChannelSnap {
                    id: c.id,
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.output_volume,
                    pan: c.pan,
                    muted: c.muted,
                    is_bus: c.is_bus,
                    route_targets: c.route_targets.clone(),
                    slot: match &c.slot {
                        InstrumentSlot::Empty => SlotSnap::Empty,
                        InstrumentSlot::Clap(handle) => SlotSnap::Clap {
                            plugin_path: handle.plugin_path.clone(),
                            plugin_id: handle.plugin_id.clone(),
                            display_name: handle.display_name.clone(),
                            params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                            sample_path: handle.sample_path.lock().unwrap().clone(),
                        },
                    },
                    midi_instances: c.midi_instances.clone(),
                })
                .collect(),
            midi_library: self.midi_library.clone(),
        }
    }

    /// Pushes the current state onto the undo stack (capped) and clears
    /// the redo stack — call right before any structural mutation a
    /// misclick could plausibly need undoing.
    fn push_app_undo(&mut self) {
        self.app_undo_stack.push(self.snapshot_channels());
        if self.app_undo_stack.len() > 50 {
            self.app_undo_stack.remove(0);
        }
        self.app_redo_stack.clear();
    }

    /// Tears down every current channel (unregistering its track from the
    /// audio engine) and rebuilds the channel list from `snapshot` — used
    /// by both undo and redo, which differ only in which stack the
    /// pre-restore state gets pushed onto.
    fn restore_snapshot(&mut self, snapshot: AppSnapshot) {
        if let Some(audio) = &self.audio {
            for channel in &self.channels {
                audio.remove_track(&channel.track);
            }
        }
        self.channels.clear();
        self.selected_channel = None;
        self.master_selected = false;

        let mut max_id = self.next_channel_id;
        for cs in snapshot.channels {
            max_id = max_id.max(cs.id + 1);
            let track = match &self.audio {
                Some(engine) => engine.add_track(),
                None => audio::TrackHandle::new(),
            };
            let mut channel = Channel::new(&cs.name, track, cs.id);
            channel.input_volume = cs.input_volume;
            channel.output_volume = cs.output_volume;
            channel.pan = cs.pan;
            channel.muted = cs.muted;
            channel.is_bus = cs.is_bus;
            channel.route_targets = cs.route_targets;
            channel.midi_instances = cs.midi_instances;
            self.channels.push(channel);
            let idx = self.channels.len() - 1;

            if let SlotSnap::Clap { plugin_path, plugin_id, display_name, params, sample_path } = cs.slot {
                self.load_clap_instrument_onto_channel(idx, &plugin_path, &plugin_id, &display_name, &params, &sample_path);
            }
        }
        self.next_channel_id = max_id;

        let mut max_instance_id = self.next_midi_instance_id;
        for channel in &self.channels {
            for inst in &channel.midi_instances {
                max_instance_id = max_instance_id.max(inst.id + 1);
            }
        }
        self.next_midi_instance_id = max_instance_id;

        let mut max_clip_id = self.next_midi_clip_id;
        for clip in &snapshot.midi_library {
            max_clip_id = max_clip_id.max(clip.id + 1);
        }
        self.next_midi_clip_id = max_clip_id;
        self.midi_library = snapshot.midi_library;
    }

    fn undo(&mut self) {
        if let Some(snapshot) = self.app_undo_stack.pop() {
            let current = self.snapshot_channels();
            self.app_redo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_channel_removal = None;
            self.status_message = Some("Undo".to_string());
        }
    }

    fn redo(&mut self) {
        if let Some(snapshot) = self.app_redo_stack.pop() {
            let current = self.snapshot_channels();
            self.app_undo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_channel_removal = None;
            self.status_message = Some("Redo".to_string());
        }
    }

    /// Removes a channel entirely — both its instrument and its audio
    /// track — used by the right-click "Remove Instrument and Track" menu.
    ///
    /// If that channel's own instrument editor window is currently open,
    /// the removal is deferred by one frame (see `pending_channel_removal`,
    /// processed at the top of `update`): this frame just closes the
    /// editor (`Channel::close_editor`), which lets its OS viewport tear
    /// down on its own, uneventful "no longer requested" pass while the
    /// `Channel` — and the live `channel.name` its window title is
    /// rebuilt from every frame in `draw_instrument_windows` — is still
    /// intact. Only once that's resolved does the channel struct itself,
    /// and the viewport id tied to it, actually disappear. Removing both
    /// in the same tick was observed to trigger a `BadWindow` panic deep
    /// in `winit`'s X11 backend (a viewport command queued against that
    /// window replayed after it was already destroyed) — see
    /// `ClaudeMakesMusic.md`, "Session 2" for the original repro.
    fn remove_channel(&mut self, idx: usize) {
        if idx >= self.channels.len() {
            return;
        }
        self.push_app_undo();
        if self.channels[idx].show_editor {
            self.channels[idx].close_editor();
            self.any_gui_destroyed_at = Some(self.ui_time);
            self.pending_channel_removal = Some(self.channels[idx].id);
            self.status_message = Some("Removing instrument…".to_string());
            return;
        }
        self.finish_remove_channel(idx);
    }

    /// The actual channel/track teardown — see `remove_channel` for why
    /// this can run either immediately or one frame later.
    fn finish_remove_channel(&mut self, idx: usize) {
        if idx >= self.channels.len() {
            return;
        }
        let channel = self.channels.remove(idx);
        if let Some(audio) = &self.audio {
            audio.remove_track(&channel.track);
        }
        // Anything routed into the deleted channel drops that one entry
        // (any other destinations it also had stay untouched) rather than
        // pointing at a channel that no longer exists — the per-frame
        // sync below would otherwise just never find it and silently
        // drop that audio instead. A channel left with nowhere at all to
        // go falls back to Master rather than going silently silent as a
        // side effect of an unrelated deletion.
        for other in &mut self.channels {
            other.route_targets.retain(|e| e.target != RouteTarget::Channel(channel.id));
            if other.route_targets.is_empty() {
                other.route_targets.push(RouteEdge { target: RouteTarget::Master, gain: 100.0 });
            }
        }
        match self.selected_channel {
            Some(sel) if sel == idx => self.selected_channel = None,
            Some(sel) if sel > idx => self.selected_channel = Some(sel - 1),
            _ => {}
        }
    }

    /// Winds down every loaded instrument in three distinct, paced
    /// phases — stop making sound, stop running, terminate — rather than
    /// letting every plugin instance tear itself down back-to-back in
    /// the very same instant, which is what ordinary `Drop` (dropping
    /// `self.channels` all at once, as part of the app itself going
    /// away) would otherwise do. Called from `on_exit`, before that
    /// happens.
    ///
    /// Prompted by a hard system freeze (GPU driver wedged, needed a
    /// reboot) traced to a segfault inside a "Render Thread" — almost
    /// certainly Vital's own internal GUI-rendering thread, not
    /// anything in this crate — at the moment ten-ish open Vital
    /// instances were all closed by exiting the app at once. Auditing
    /// the actual shutdown *ordering* (`ClapInstrument`'s `Drop`, the
    /// `channels`/`audio` field-drop order, `cpal::Stream::drop`'s own
    /// join-before-return behavior) didn't turn up an actual thread-
    /// safety bug — every `[main-thread]`-only CLAP call already lands
    /// on the main thread, and the audio callback thread is always
    /// fully joined before any instance's real teardown runs. What
    /// ordinary `Drop` *doesn't* do is pace multiple instances' teardown
    /// apart from each other at all — if a plugin's own GUI/audio
    /// teardown isn't quite as synchronous as CLAP's spec asks for (very
    /// plausible for a JUCE-based synth with its own internal render
    /// thread and likely-shared static state across instances of the
    /// same loaded library), tearing down ten of them in the same
    /// instant is exactly the kind of thing that would stress that. This
    /// is a cheap, safe hedge against that specific possibility — not a
    /// confirmed fix, since Vital is closed-source and the crash itself
    /// couldn't be pinned to an exact line.
    fn graceful_shutdown_plugins(&mut self) {
        // Phase 1 — stop making sound: release every voice on every
        // channel at once. Near-instant and low-risk regardless of
        // ordering (no GUI/thread/library teardown involved), so there's
        // no need to pace this part.
        for channel in &self.channels {
            channel.track.reset_instrument();
        }
        // Phases 2 and 3 — stop running, then terminate: one instance at
        // a time, with a short pause between each. `close_editor` first
        // (own companion window + CLAP's own `gui.destroy()` — see its
        // doc comment for why skipping it leaves a native GUI window
        // running with nothing left to close it) so "stop running" (GUI
        // teardown) is a clearly separate step from "terminate" (pulling
        // the track out of the live audio graph and dropping it, which
        // is what actually triggers `ClapInstrument`'s own
        // stop_processing/deactivate/destroy/dlclose sequence, right
        // then, on this — the main — thread).
        while let Some(mut channel) = self.channels.pop() {
            channel.close_editor();
            if let Some(audio) = &self.audio {
                audio.remove_track(&channel.track);
            }
            drop(channel);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Checked once a frame from `update`: actually destroys any
    /// channel's instrument GUI that's been merely *hidden* (via
    /// `Channel::hide_editor`, not destroyed) for at least
    /// `GUI_DESTROY_AFTER_HIDDEN_SECS` — reclaiming its resources once
    /// it's been long enough that the user probably isn't coming right
    /// back to it, without paying the destroy-then-recreate crash risk
    /// `hide_editor` exists to avoid on every single close.
    ///
    /// Set to 2 seconds for now, deliberately low so this path (and the
    /// recreate-cooldown guard in `ui/effects_ui.rs` that protects it)
    /// gets exercised and can be watched for trouble during testing —
    /// the real value this is meant to ship at is 4 minutes
    /// (`4.0 * 60.0`).
    ///
    /// Destroys at most *one* channel's editor per call — with several
    /// instruments closed around the same time (opening/closing a
    /// handful of Vital instances in a row, say), their hidden-since
    /// timers can easily all cross the threshold within the same frame;
    /// destroying every one of them right then, back to back with no
    /// gap at all, is exactly the "closing several plugins in one go"
    /// pattern `graceful_shutdown_plugins` (used at actual app exit)
    /// already paces deliberately for the same reason. This path can't
    /// use a blocking sleep the way that one does — it runs on every
    /// ordinary frame, not just on the way out — so it self-paces
    /// instead: doing one and letting the rest wait for a later frame
    /// costs at most a handful of milliseconds per instrument, which is
    /// imperceptible next to a multi-second hidden timer anyway.
    fn destroy_long_hidden_editors(&mut self, now: f64) {
        const GUI_DESTROY_AFTER_HIDDEN_SECS: f64 = 2.0;
        let Some(channel) = self.channels.iter_mut().find(|c| c.gui_hidden_since.is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS)) else {
            return;
        };
        channel.close_editor();
        self.any_gui_destroyed_at = Some(now);
    }

    /// Moves the channel at `from` to sit at `to` (dragged via the
    /// reorder handle) — a no-op for an out-of-range index or a drop back
    /// onto itself. Remaps `selected_channel`/`renaming_channel` through
    /// the move so either keeps pointing at the same channel, not
    /// whatever now occupies its old index.
    ///
    /// Doesn't push an undo snapshot itself: the drag that calls this
    /// applies it live, once per row crossed, so undo-ing the *whole*
    /// drag as one step means the snapshot has to be taken once, up
    /// front, by the caller (see the reorder handle's `drag_started`) —
    /// not on every intermediate hop.
    fn move_channel(&mut self, from: usize, to: usize) {
        if from >= self.channels.len() || to >= self.channels.len() || from == to {
            return;
        }
        let channel = self.channels.remove(from);
        self.channels.insert(to, channel);

        let remap = |idx: usize| -> usize {
            if idx == from {
                to
            } else if from < to && idx > from && idx <= to {
                idx - 1
            } else if to < from && idx >= to && idx < from {
                idx + 1
            } else {
                idx
            }
        };
        if let Some(sel) = self.selected_channel {
            self.selected_channel = Some(remap(sel));
        }
        if let Some(r) = self.renaming_channel {
            self.renaming_channel = Some(remap(r));
        }
    }

    /// Initializes a fresh project at `dir` (must not already contain a
    /// `project.json`) and discards the current in-memory channels —
    /// there's no unsaved-changes prompt, so this is a one-way door.
    fn build_dirty_snapshot(&self) -> DirtySnapshot {
        DirtySnapshot {
            project_name: self.project_name.clone(),
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            grid_division: self.grid_division,
            snap_enabled: self.snap_enabled,
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: self
                .midi_library
                .iter()
                .map(|c| MidiClipSnapshot { id: c.id, name: c.name.clone(), notes: c.notes.iter().map(|n| (n.note, n.start_beat, n.length_beats)).collect() })
                .collect(),
            channels: self
                .channels
                .iter()
                .map(|c| ChannelSnapshot {
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.output_volume,
                    pan: c.pan,
                    muted: c.muted,
                    midi_instances: c.midi_instances.iter().map(|inst| (inst.midi_id, inst.start_beat, inst.trim_start, inst.length)).collect(),
                    instrument: match &c.slot {
                        InstrumentSlot::Empty => InstrumentSnapshot::Empty,
                        InstrumentSlot::Clap(handle) => InstrumentSnapshot::Clap {
                            plugin_id: handle.plugin_id.clone(),
                            params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                            sample_path: handle.sample_path.lock().unwrap().as_ref().map(|p| p.display().to_string()),
                        },
                    },
                })
                .collect(),
        }
    }

    /// Marks the current state as "the last saved one" — called after a
    /// successful save, and after a fresh New/Open so a just-opened
    /// project doesn't immediately show as unsaved.
    fn mark_saved(&mut self) {
        self.last_saved_snapshot = serde_json::to_string(&self.build_dirty_snapshot()).ok();
    }

    fn start_new_project(&mut self, dir: PathBuf) -> Result<(), String> {
        if dir.join("project.json").exists() {
            return Err("A project already exists in this folder — use Open instead.".to_string());
        }
        std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir.join("midi")).map_err(|e| e.to_string())?;

        for channel in self.channels.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&channel.track);
            }
        }
        self.midi_library.clear();
        self.selected_channel = None;
        self.master_selected = false;
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();
        self.project_name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Untitled Project".to_string());
        self.tempo_bpm = 120.0;
        self.time_sig_num = 4;
        self.time_sig_den = 4;
        self.grid_division = 2;
        self.snap_enabled = true;
        self.master_volume = DEFAULT_VOLUME;
        self.master_pan = 50.0;
        self.project_dir = Some(dir);

        self.save_project()
    }

    /// Loads a project from `dir` (must contain `project.json`), replacing
    /// whatever's currently open.
    fn open_project(&mut self, dir: PathBuf) -> Result<(), String> {
        let project_file = project::read(&dir)?;

        for channel in self.channels.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&channel.track);
            }
        }
        self.midi_library.clear();
        self.selected_channel = None;
        self.master_selected = false;
        self.app_undo_stack.clear();
        self.app_redo_stack.clear();

        self.project_name = project_file.project_name;
        self.tempo_bpm = project_file.tempo_bpm;
        self.time_sig_num = project_file.time_sig_num;
        self.time_sig_den = project_file.time_sig_den;
        self.grid_division = project_file.grid_division;
        self.snap_enabled = project_file.snap_enabled;
        self.master_volume = project_file.master_volume;
        self.master_pan = project_file.master_pan;

        let mut max_clip_id = self.next_midi_clip_id;
        for mld in project_file.midi_library {
            max_clip_id = max_clip_id.max(mld.id + 1);
            let abs = dir.join(&mld.midi_file);
            match midi_file::read_smf(&abs) {
                Ok((notes, _tempo)) => {
                    let mut clip = piano_roll::MidiClip::new(mld.id, mld.name);
                    clip.show_piano_roll = false;
                    // Loaded from a saved project — already has a real,
                    // presumably user-chosen name; never prompt for one
                    // just because this is the first time *this session*
                    // closes its piano roll.
                    clip.named_once = true;
                    clip.notes = notes
                        .into_iter()
                        .enumerate()
                        .map(|(i, n)| piano_roll::MidiNote { id: i as u64 + 1, note: n.note, start_beat: n.start_beat, length_beats: n.length_beats, velocity: n.velocity })
                        .collect();
                    clip.next_note_id = clip.notes.len() as u64 + 1;
                    self.midi_library.push(clip);
                }
                Err(e) => self.status_message = Some(format!("Failed to load {}: {e}", abs.display())),
            }
        }
        self.next_midi_clip_id = max_clip_id;

        for cd in project_file.channels {
            let idx = self.add_channel_with_name(cd.name);
            if let project::InstrumentData::Clap { plugin_path, plugin_id, display_name, params, sample_path } = cd.instrument {
                let params: Vec<(String, f32)> = params.into_iter().collect();
                let sample_path_abs = sample_path.map(|rel| dir.join(rel));
                self.load_clap_instrument_onto_channel(idx, Path::new(&plugin_path), &plugin_id, &display_name, &params, &sample_path_abs);
            }
            let Some(channel) = self.channels.get_mut(idx) else { continue };
            channel.input_volume = cd.input_volume;
            channel.output_volume = cd.output_volume;
            channel.pan = cd.pan;
            channel.muted = cd.muted;

            for mid in cd.midi_instances {
                let id = self.next_midi_instance_id;
                self.next_midi_instance_id += 1;
                channel.midi_instances.push(MidiClipInstance { id, midi_id: mid.midi_id, start_beat: mid.start_beat, trim_start: mid.trim_start, length: mid.length });
            }
        }

        self.project_dir = Some(dir);
        self.mark_saved();
        Ok(())
    }

    /// Writes the current state to `project_dir` (must already be set) as
    /// `project.json`, copying any referenced sample not already under
    /// `samples/` into it first, and writing a fresh `.mid` per channel
    /// that has piano-roll notes — regenerated from current data every
    /// time rather than tracked as dirty/clean, so it's always correct.
    fn save_project(&mut self) -> Result<(), String> {
        let Some(dir) = self.project_dir.clone() else {
            return Err("No project folder selected yet.".to_string());
        };

        for channel in &mut self.channels {
            if let InstrumentSlot::Clap(handle) = &channel.slot {
                let current = handle.sample_path.lock().unwrap().clone();
                if let Some(path) = current {
                    if !project::is_in_samples_dir(&dir, &path) {
                        let new_path = project::copy_into_samples(&dir, &path).map_err(|e| e.to_string())?;
                        *handle.sample_path.lock().unwrap() = Some(new_path);
                    }
                }
            }
        }

        let midi_dir = dir.join("midi");
        std::fs::create_dir_all(&midi_dir).map_err(|e| e.to_string())?;

        let mut midi_library_data = Vec::with_capacity(self.midi_library.len());
        for clip in &self.midi_library {
            let file_name = format!("{}_{}.mid", sanitize_filename(&clip.name), clip.id);
            let path = midi_dir.join(&file_name);
            let smf_notes: Vec<midi_file::SmfNote> =
                clip.notes.iter().map(|n| midi_file::SmfNote { note: n.note, start_beat: n.start_beat, length_beats: n.length_beats, velocity: n.velocity }).collect();
            midi_file::write_smf(&path, &smf_notes, self.tempo_bpm, self.time_sig_num).map_err(|e| e.to_string())?;
            midi_library_data.push(project::MidiLibraryData { id: clip.id, name: clip.name.clone(), midi_file: project::relative_to(&dir, &path) });
        }

        let mut channel_data = Vec::with_capacity(self.channels.len());
        for channel in &self.channels {
            let midi_instances =
                channel.midi_instances.iter().map(|inst| project::MidiInstanceData { midi_id: inst.midi_id, start_beat: inst.start_beat, trim_start: inst.trim_start, length: inst.length }).collect();

            let instrument = match &channel.slot {
                InstrumentSlot::Empty => project::InstrumentData::Empty,
                InstrumentSlot::Clap(handle) => project::InstrumentData::Clap {
                    plugin_path: handle.plugin_path.display().to_string(),
                    plugin_id: handle.plugin_id.clone(),
                    display_name: handle.display_name.clone(),
                    params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                    sample_path: handle.sample_path.lock().unwrap().as_ref().map(|p| project::relative_to(&dir, p)),
                },
            };

            channel_data.push(project::ChannelData {
                name: channel.name.clone(),
                input_volume: channel.input_volume,
                output_volume: channel.output_volume,
                pan: channel.pan,
                muted: channel.muted,
                midi_instances,
                instrument,
            });
        }

        let project_file = project::ProjectFile {
            daw_version: project::DAW_VERSION.to_string(),
            project_name: self.project_name.clone(),
            tempo_bpm: self.tempo_bpm,
            time_sig_num: self.time_sig_num,
            time_sig_den: self.time_sig_den,
            grid_division: self.grid_division,
            snap_enabled: self.snap_enabled,
            master_volume: self.master_volume,
            master_pan: self.master_pan,
            midi_library: midi_library_data,
            channels: channel_data,
        };

        project::write(&dir, &project_file)?;
        self.mark_saved();
        Ok(())
    }

    /// Deletes every file under `<project_dir>/samples/` that no current
    /// channel references. Returns how many were removed.
    fn cleanup_unused_samples(&self) -> usize {
        let Some(dir) = &self.project_dir else { return 0 };
        let mut keep = std::collections::HashSet::new();
        for channel in &self.channels {
            if let InstrumentSlot::Clap(handle) = &channel.slot {
                if let Some(p) = handle.sample_path.lock().unwrap().as_ref() {
                    if let Ok(c) = p.canonicalize() {
                        keep.insert(c);
                    }
                }
            }
        }
        project::cleanup_unused_samples(dir, &keep)
    }

    /// Renames a sample file on disk in place (`old_path`'s directory,
    /// new file name `desired` — extension included, same as any file
    /// manager's rename). Updates any loaded channel's `sample_path` that
    /// currently points at `old_path` so an already-loaded sample doesn't
    /// end up referencing a now-stale path. Leaves everything untouched
    /// and returns `Err` if `desired` is empty, a file already exists
    /// under that name, or the actual filesystem rename fails.
    fn rename_sample_file(&mut self, old_path: &Path, desired: &str) -> Result<(), String> {
        let desired = desired.trim();
        if desired.is_empty() {
            return Err("Name can't be empty.".to_string());
        }
        let Some(parent) = old_path.parent() else {
            return Err("Can't rename this file.".to_string());
        };
        let new_path = parent.join(desired);
        if new_path == old_path {
            return Ok(());
        }
        if new_path.exists() {
            return Err(format!("{desired} already exists."));
        }
        std::fs::rename(old_path, &new_path).map_err(|e| e.to_string())?;
        for channel in &mut self.channels {
            if let InstrumentSlot::Clap(handle) = &channel.slot {
                let mut sample_path = handle.sample_path.lock().unwrap();
                if sample_path.as_deref() == Some(old_path) {
                    *sample_path = Some(new_path.clone());
                }
            }
        }
        Ok(())
    }

    /// The one Play/Stop toggle, shared by the top-bar button, the main
    /// window's Space-bar shortcut, and every pop-out window's own
    /// Space-bar shortcut (each is a separate OS window, so each gets its
    /// own key events — see `draw_instrument_windows` and friends).
    fn toggle_playback(&mut self) {
        // The real transport and a standalone clip preview must never
        // run at once on the same channel — see `step_clip_preview`.
        self.stop_clip_preview();
        if let Some(audio) = &self.audio {
            if self.playing {
                // Stop hard-resets every instrument (release tails
                // included) so nothing keeps ringing, then they're
                // immediately ready for live MIDI/test-note input again.
                audio.stop();
                self.playing = false;
                self.playhead_beats = 0.0;
                // Snap every VU meter dark immediately rather than
                // waiting out its own decay ballistics — nothing's
                // sounding anymore, so there's nothing left to animate
                // (see `ui/mixer.rs`'s own repaint-request logic, which
                // stops asking for continuous repaints once every meter
                // reads fully dark).
                for channel in &mut self.channels {
                    channel.vu_peak_hold.reset();
                }
                self.master_vu_peak_hold.reset();
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    } else {
        s.to_string()
    }
}

/// Reserves the same width as a channel row's knob + name + mute columns,
/// without drawing anything. Used by the ruler row so its timeline area
/// starts at the exact same x as every channel row's timeline lane.
/// `height` must match the row's actual height (`RULER_HEIGHT` here, not
/// `KNOB_SIZE`) — sizing these to the wrong height was exactly what made
/// the ruler row silently taller than the mixer's matching spacer row,
/// throwing every row below it out of alignment by the difference.
fn row_prefix_spacer(ui: &mut egui::Ui, height: f32) {
    ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(KNOB_SIZE, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(NAME_COL_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, height), egui::Sense::hover());
}

/// Linearly blends `tint` into `base` by `tint_fraction` (0..1) — used to
/// paint a selected channel row's background as a faded wash of its own
/// highlight color rather than the full-strength color, which would be
/// too loud spread across a whole row.
pub(crate) fn blend_color(base: egui::Color32, tint: egui::Color32, tint_fraction: f32) -> egui::Color32 {
    let base_fraction = 1.0 - tint_fraction;
    egui::Color32::from_rgb(
        (base.r() as f32 * base_fraction + tint.r() as f32 * tint_fraction).round() as u8,
        (base.g() as f32 * base_fraction + tint.g() as f32 * tint_fraction).round() as u8,
        (base.b() as f32 * base_fraction + tint.b() as f32 * tint_fraction).round() as u8,
    )
}

/// Allocates one row's worth of layout space (full available width, given
/// height) and runs `add_contents` centered inside it — used identically
/// for every row in both the channel list and the mixer (and their ruler
/// rows) so the two panels' rows can never silently drift out of
/// alignment. Previously each panel hand-wrote its own copy of this
/// wrapper, which is exactly the kind of duplication that let alignment
/// quietly rot as the two grew apart; routing every row through one
/// function is also what makes it tractable to later skip rows for a
/// collapsed group in just one place.
fn row_frame(ui: &mut egui::Ui, height: f32, add_contents: impl FnOnce(&mut egui::Ui)) -> egui::Rect {
    let response = ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        ui.horizontal_centered(add_contents);
    });
    response.response.rect
}




/// How a knob's value is displayed (in the live drag/scroll popup and the
/// right-click manual-entry box) and parsed back from typed text — every
/// knob in the app is one of these two:
/// - `Percent`: the common case (volume, pan, sustain, tension, level —
///   whatever "most often a percentage" covers). `hundred_percent_at` is
///   whatever raw stored value counts as 100%: a volume/pan knob is
///   already stored directly in percent-like units (0..120, 0..100) so
///   that's `100.0`; a CLAP plugin param stored `0.0..=1.0` (Sustain,
///   Tension, oscillator Level) uses its own `max` (`1.0`) instead. The
///   displayed number is always `value / hundred_percent_at * 100`, and
///   typed input is the inverse of that, clamped to `[min, max]`.
/// - `SecondsFromMs`: Attack/Hold/Decay/Release specifically — these are
///   stored in the plugin's own native milliseconds, displayed/typed in
///   seconds (`value / 1000.0`, three decimal places).
#[derive(Clone, Copy)]
pub(crate) enum KnobFormat {
    Percent { hundred_percent_at: f32 },
    SecondsFromMs,
}

/// Shorthand for every host-native volume/pan-style knob (channel input,
/// mixer output, Master volume/pan) — all already stored directly in
/// percent-like units where 100.0 means unity/center, so this is what
/// every one of them passes as its own `KnobFormat`.
pub(crate) const HOST_PERCENT_FORMAT: KnobFormat = KnobFormat::Percent { hundred_percent_at: 100.0 };

impl KnobFormat {
    /// The live/drag popup's text, unit suffix included.
    fn display(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => format!("{:.0}%", percent_of(value, hundred_percent_at)),
            KnobFormat::SecondsFromMs => format!("{:.3}s", value / 1000.0),
        }
    }

    /// The manual-entry box's initial text — same number as `display`,
    /// no unit suffix (the user types a bare number back).
    fn editable(self, value: f32) -> String {
        match self {
            KnobFormat::Percent { hundred_percent_at } => format!("{:.0}", percent_of(value, hundred_percent_at)),
            KnobFormat::SecondsFromMs => format!("{:.3}", value / 1000.0),
        }
    }

    /// Parses manually-typed text (already in this format's own display
    /// unit) back into the knob's raw stored value, clamped to
    /// `[min, max]`. Never errors outward for a wild or out-of-range
    /// number (e.g. typing "1044" against a 0..100 knob) — it's just
    /// clamped silently, same as a drag past either end already is.
    /// Unparsable text (`None`) leaves the value untouched.
    fn parse(self, text: &str, min: f32, max: f32) -> Option<f32> {
        let typed: f32 = text.trim().parse().ok()?;
        let raw = match self {
            KnobFormat::Percent { hundred_percent_at } => typed / 100.0 * hundred_percent_at,
            KnobFormat::SecondsFromMs => typed * 1000.0,
        };
        Some(raw.clamp(min, max))
    }
}

#[cfg(test)]
mod knob_format_tests {
    use super::*;

    #[test]
    fn volume_style_percent_shows_the_raw_value_directly() {
        // hundred_percent_at = 100.0 (a host volume/pan knob, already
        // stored in percent-like units) -- 120 (max headroom) should
        // read "120%", not get rescaled against some other range.
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.display(120.0), "120%");
        assert_eq!(format.display(100.0), "100%");
        assert_eq!(format.display(0.0), "0%");
    }

    #[test]
    fn zero_to_one_style_percent_scales_up_by_a_hundred() {
        // A CLAP param stored 0.0..=1.0 (Sustain, oscillator Level) --
        // its own max (1.0) is what counts as 100%.
        let format = KnobFormat::Percent { hundred_percent_at: 1.0 };
        assert_eq!(format.display(0.7), "70%");
        assert_eq!(format.display(1.0), "100%");
    }

    #[test]
    fn symmetric_tension_range_maps_to_signed_percent() {
        let format = KnobFormat::Percent { hundred_percent_at: 1.0 };
        assert_eq!(format.display(-0.5), "-50%");
        assert_eq!(format.display(-1.0), "-100%");
    }

    #[test]
    fn seconds_from_ms_converts_and_keeps_three_decimals() {
        assert_eq!(KnobFormat::SecondsFromMs.display(23000.0), "23.000s");
        assert_eq!(KnobFormat::SecondsFromMs.display(5.0), "0.005s");
        assert_eq!(KnobFormat::SecondsFromMs.editable(150.0), "0.150");
    }

    #[test]
    fn parsing_percent_clamps_out_of_range_input_instead_of_erroring() {
        // A volume knob capped at 120 -- typing something wild like
        // "1044" must not panic/error, just clamp to the real max.
        let format = HOST_PERCENT_FORMAT;
        assert_eq!(format.parse("1044", 0.0, 120.0), Some(120.0));
        assert_eq!(format.parse("-50", 0.0, 120.0), Some(0.0));
        assert_eq!(format.parse("82", 0.0, 120.0), Some(82.0));
    }

    #[test]
    fn parsing_seconds_converts_back_to_milliseconds_and_clamps() {
        assert_eq!(KnobFormat::SecondsFromMs.parse("2.50", 0.0, 5000.0), Some(2500.0));
        assert_eq!(KnobFormat::SecondsFromMs.parse("999", 0.0, 5000.0), Some(5000.0));
    }

    #[test]
    fn unparsable_text_returns_none() {
        assert_eq!(HOST_PERCENT_FORMAT.parse("not a number", 0.0, 100.0), None);
        assert_eq!(KnobFormat::SecondsFromMs.parse("", 0.0, 5000.0), None);
    }

    #[test]
    fn a_zero_hundred_percent_reference_does_not_divide_by_zero() {
        let format = KnobFormat::Percent { hundred_percent_at: 0.0 };
        assert_eq!(format.display(5.0), "0%");
    }
}

fn percent_of(value: f32, hundred_percent_at: f32) -> f32 {
    if hundred_percent_at == 0.0 {
        0.0
    } else {
        value / hundred_percent_at * 100.0
    }
}

/// A hand-drawn knob widget. Drag or scroll to adjust (showing a small
/// live popup with the current value while doing so); double-click to
/// reset to `default`; right-click to type an exact value. `size` is the
/// knob's diameter in points — pass `KNOB_SIZE` for a normal knob,
/// smaller for a compact secondary one.
pub(crate) fn knob_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, min: f32, max: f32, size: f32, default: f32, format: KnobFormat) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(ui, rect, id, value, min, max, default, format, ui.visuals().extreme_bg_color)
}

/// How many times per second the clip-warning overlay's *primary* wave
/// switches between visible and transparent — fast enough to read as an
/// alarm rather than a slow pulse. The actual on-screen toggle rate ends
/// up higher and irregular, not a clean multiple of this — see
/// `vu_clip_flicker_on`.
const VU_CLIP_FLICKER_HZ: f64 = 17.0;
/// A second toggle wave, combined with the primary one in
/// `vu_clip_flicker_on`, at a deliberately non-integer ratio to it (so
/// the two never re-synchronize on any short, predictable cycle) — this
/// is what turns a clean metronomic blink into an irregular flicker.
const VU_CLIP_FLICKER_HZ_2: f64 = VU_CLIP_FLICKER_HZ * 1.37;

/// A stable, per-id phase offset in `[0, 1)` for the clip-warning
/// flicker, so different knobs don't all toggle in perfect lockstep —
/// purely a display/dedup concern, so this doesn't need to be a real
/// random number, just spread out and deterministic per id.
///
/// `id.value()` is a near-full-range `u64`; casting that directly to
/// `f64` before extracting a fraction throws away exactly the low-order
/// bits the fraction would depend on (an `f64` mantissa is 52 bits), so
/// two different large ids can silently collapse to the *same* phase.
/// Fibonacci-hashing it first (multiplying by the odd 64-bit constant
/// nearest `2^64/φ`, a standard technique for spreading hash bits) and
/// keeping only the low 53 bits — which convert to `f64` exactly,
/// losslessly — avoids that collapse.
fn vu_clip_flicker_phase(id: egui::Id) -> f64 {
    let mixed = id.value().wrapping_mul(0x9E3779B97F4A7C15);
    let low53 = mixed & ((1u64 << 53) - 1);
    low53 as f64 / (1u64 << 53) as f64
}

/// Whether the clip-warning overlay should be visible at `time` seconds
/// — not a single clean square wave, but two hard on/off waves (`hz` and
/// `hz * 1.37`, both offset by `phase` so different knobs stay out of
/// sync) combined with XOR. Two waves at an incommensurate frequency
/// ratio never realign on a short, predictable cycle, so the combined
/// result reads as an irregular, unstable flicker rather than a
/// metronomic blink — no randomness needed, just a beat pattern between
/// two deterministic waves. Pulled out of `vu_knob_ui` as a pure
/// function so the toggling itself can be unit-tested without a live
/// `egui::Ui`.
fn vu_clip_flicker_on(time: f64, phase: f64, hz: f64) -> bool {
    let primary = ((time * hz + phase).floor() as i64).rem_euclid(2) == 0;
    let secondary = ((time * hz * 1.37 + phase * 1.71).floor() as i64).rem_euclid(2) == 0;
    primary ^ secondary
}

/// Like `knob_ui`, but with a solid VU-meter-style disc painted behind
/// it first when `vu_fill` is `Some` — the mixer's own volume knobs only
/// (see `ui/mixer.rs`), reflecting how loud that channel or Master
/// currently is. `None` draws exactly like a plain `knob_ui`.
///
/// `clipping` never changes `vu_fill` itself — the base color always
/// stays the channel's own stable hue, only its lightness tracking
/// loudness. Instead, a second circle is superimposed on top: plain
/// white, fully transparent at rest, and while `clipping` is true it
/// flickers irregularly (see `vu_clip_flicker_on`) — not a smooth fade,
/// not even a regular blink — so going over 0dBFS reads as an
/// unmistakable, unstable warning rather than just a different static
/// color.
#[allow(clippy::too_many_arguments)]
pub(crate) fn vu_knob_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, min: f32, max: f32, size: f32, default: f32, format: KnobFormat, vu_fill: Option<egui::Color32>, clipping: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let fill = vu_fill.unwrap_or(ui.visuals().extreme_bg_color);
    let response = knob_at_rect(ui, rect, id, value, min, max, default, format, fill);
    if clipping {
        // Painted *after* the knob itself (on top of its ring/indicator,
        // not underneath) — a full-knob white flash is meant to be the
        // loudest thing on screen for a moment, not a subtle background
        // tint peeking out from behind the ring.
        let time = ui.input(|i| i.time);
        if vu_clip_flicker_on(time, vu_clip_flicker_phase(id), VU_CLIP_FLICKER_HZ) {
            ui.painter().circle_filled(rect.center(), size / 2.0, egui::Color32::WHITE);
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 / (VU_CLIP_FLICKER_HZ_2 * 2.0)));
    }
    response
}

#[cfg(test)]
mod vu_clip_flicker_tests {
    use super::*;

    #[test]
    fn is_deterministic_for_the_same_inputs() {
        let hz = VU_CLIP_FLICKER_HZ;
        for t in [0.0, 0.123, 0.5, 1.777] {
            assert_eq!(vu_clip_flicker_on(t, 0.0, hz), vu_clip_flicker_on(t, 0.0, hz), "the same (time, phase, hz) must always agree with itself");
        }
    }

    #[test]
    fn toggles_more_often_than_the_primary_wave_alone() {
        // Combining two incommensurate waves (see `vu_clip_flicker_on`'s
        // own doc comment) should toggle at *least* as often as either
        // wave alone, not accidentally cancel out into something calmer
        // than the base rate -- sanity check for "flicker faster", not
        // an exact rate assertion (that's what the irregularity is for).
        let hz = VU_CLIP_FLICKER_HZ;
        let window_seconds = 1.0;
        let samples = 4000;
        let mut transitions = 0;
        let mut prev = vu_clip_flicker_on(0.0, 0.0, hz);
        for i in 1..samples {
            let t = window_seconds * i as f64 / samples as f64;
            let cur = vu_clip_flicker_on(t, 0.0, hz);
            if cur != prev {
                transitions += 1;
            }
            prev = cur;
        }
        assert!(transitions as f64 > hz, "expected more than {hz} transitions/sec from the combined wave, got {transitions}");
    }

    #[test]
    fn is_not_perfectly_periodic_at_the_primary_rate() {
        // A single plain square wave at `hz` repeats identically every
        // 1/hz seconds. The combined wave shouldn't, since the second
        // wave's own (incommensurate) period keeps drifting relative to
        // it -- that drift is exactly what makes the flicker read as
        // irregular rather than a clean metronome.
        let hz = VU_CLIP_FLICKER_HZ;
        let period = 1.0 / hz;
        let reference = vu_clip_flicker_on(0.01, 0.0, hz);
        let differs = (1..20).any(|k| vu_clip_flicker_on(0.01 + period * k as f64, 0.0, hz) != reference);
        assert!(differs, "expected the flicker pattern to eventually drift out of sync with the primary wave's own period");
    }

    #[test]
    fn different_phases_disagree_across_a_full_cycle() {
        // The whole point of a per-id phase offset: two knobs clipping
        // at the same moment shouldn't blink in perfect lockstep for
        // the whole cycle -- assert they disagree at *some* point
        // across one full period, not necessarily at every instant (a
        // phase offset doesn't guarantee opposite parity at every single
        // sampled time, only that the two sequences aren't identical).
        let hz = VU_CLIP_FLICKER_HZ;
        let disagreement = (0..24).any(|i| {
            let t = i as f64 / (hz * 2.0);
            vu_clip_flicker_on(t, 0.0, hz) != vu_clip_flicker_on(t, 0.5, hz)
        });
        assert!(disagreement, "a half-cycle phase offset should disagree with zero phase somewhere across a full cycle");
    }

    #[test]
    fn phase_is_deterministic_and_spreads_across_distinct_ids() {
        let p1 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        let p2 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 1)));
        assert_eq!(p1, p2, "the same id must always produce the same phase");

        let p3 = vu_clip_flicker_phase(egui::Id::new(("mixer_vol", 2)));
        assert_ne!(p1, p3, "different ids should (almost always) land on different phases");
        assert!((0.0..1.0).contains(&p1) && (0.0..1.0).contains(&p3));
    }
}

/// Two knobs drawn concentrically in a single layout slot: an outer one
/// at `outer_size` and a smaller "tension"-style one at `inner_size`
/// centered on top of it. Both are fully independent controls (their own
/// drag/scroll/double-click-to-type) — egui resolves the overlap by
/// giving whichever was interacted-with last (here, the inner one, drawn
/// second) priority wherever the two hit-boxes overlap, so a drag
/// starting inside the inner circle only ever moves `inner_value`, and
/// one starting in the outer ring only ever moves `outer_value`. Keep
/// `inner_size` enough smaller than `outer_size` that there's a real ring
/// of outer-only hit area left — too close together and the outer knob
/// becomes hard to grab.
#[allow(clippy::too_many_arguments)]
fn nested_knob_ui(
    ui: &mut egui::Ui,
    outer_id: egui::Id,
    outer_value: &mut f32,
    outer_min: f32,
    outer_max: f32,
    outer_size: f32,
    outer_default: f32,
    outer_format: KnobFormat,
    inner_id: egui::Id,
    inner_value: &mut f32,
    inner_min: f32,
    inner_max: f32,
    inner_size: f32,
    inner_default: f32,
    inner_format: KnobFormat,
) -> (egui::Response, egui::Response) {
    let fill = ui.visuals().extreme_bg_color;
    let (outer_rect, _) = ui.allocate_exact_size(egui::vec2(outer_size, outer_size), egui::Sense::hover());
    let outer_response = knob_at_rect(ui, outer_rect, outer_id, outer_value, outer_min, outer_max, outer_default, outer_format, fill);
    let inner_rect = egui::Rect::from_center_size(outer_rect.center(), egui::vec2(inner_size, inner_size));
    let inner_response = knob_at_rect(ui, inner_rect, inner_id, inner_value, inner_min, inner_max, inner_default, inner_format, fill);
    (outer_response, inner_response)
}

/// The interactive/drawing guts of a knob at an already-allocated `rect`
/// — separated from `knob_ui` so `nested_knob_ui` can place two of these
/// at different sizes around the same center without a layout slot each.
///
/// Drag or scroll to adjust `value` (clamped to `[min, max]`), showing a
/// small live popup with the current value (formatted per `format`)
/// right below the knob while doing so — it disappears the moment the
/// drag/scroll interaction ends. Double-click resets `value` to
/// `default`. Right-click opens a small text box (also positioned right
/// below the knob) to type an exact value in the same units `format`
/// displays; Enter confirms (parsed via `format`, silently clamped to
/// `[min, max]` rather than erroring on wild input), Escape (or losing
/// focus without pressing Enter) leaves `value` unchanged. `fill` paints
/// a solid disc behind the ring before anything else — every knob gets
/// one now (previously only some did), so a plain, unfilled knob no
/// longer exists in this app.
#[allow(clippy::too_many_arguments)]
fn knob_at_rect(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, value: &mut f32, min: f32, max: f32, default: f32, format: KnobFormat, fill: egui::Color32) -> egui::Response {
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let mut show_value_popup = false;

    if response.dragged() {
        let delta = -response.drag_delta().y;
        *value = (*value + delta * 0.6 * (max - min) / 100.0).clamp(min, max);
        response.mark_changed();
        show_value_popup = true;
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1 * (max - min) / 100.0).clamp(min, max);
            response.mark_changed();
            show_value_popup = true;
        }
    }

    // Double-click resets to the plugin/host's own default rather than
    // opening the manual-entry box (that's now on right-click instead —
    // see the doc comment above).
    if response.double_clicked() {
        *value = default.clamp(min, max);
        response.mark_changed();
    }

    // `response.secondary_clicked()` doesn't reliably fire for a plain
    // `Sense::click_and_drag()` interact in this egui version/setup (the
    // same reason `ui/mixer.rs`'s routing endpoint checks this by hand
    // rather than trusting it) — check the raw pointer event against
    // this widget's own rect instead.
    let right_clicked = ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary)) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| rect.contains(p));

    let editing_id = id.with("editing");
    let buf_id = id.with("buf");
    if right_clicked {
        ui.memory_mut(|m| {
            m.data.insert_temp(editing_id, true);
            m.data.insert_temp(buf_id, format.editable(*value));
        });
    }

    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id).unwrap_or(false));
    let just_opened = right_clicked;
    if editing {
        let mut buf: String = ui.memory(|m| m.data.get_temp(buf_id).unwrap_or_default());
        let mut close_editing = false;
        egui::Area::new(id.with("edit_area"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let text_response = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(44.0));
                    if just_opened {
                        text_response.request_focus();
                    }
                    let confirmed = text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if confirmed {
                        if let Some(v) = format.parse(&buf, min, max) {
                            *value = v;
                            response.mark_changed();
                        }
                        close_editing = true;
                    } else if cancelled || (text_response.lost_focus() && !confirmed) {
                        close_editing = true;
                    }
                });
            });
        ui.memory_mut(|m| {
            m.data.insert_temp(buf_id, buf);
            if close_editing {
                m.data.insert_temp(editing_id, false);
            }
        });
    } else if show_value_popup {
        // The live value readout while actively dragging/scrolling —
        // gone the instant that stops (no `editing` state of its own to
        // persist across frames, unlike the manual-entry box above).
        egui::Area::new(id.with("value_popup"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(format.display(*value));
                });
            });
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.5;
    let color = if response.dragged() || editing {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };

    painter.circle_filled(center, radius, fill);
    painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, color));

    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let start_angle = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let angle = start_angle + t * sweep;
    let dir = egui::vec2(angle.cos(), angle.sin());
    painter.line_segment([center, center + dir * radius * 0.85], egui::Stroke::new(2.0_f32, color));

    response
}

impl eframe::App for MinimalDawApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Finish a channel removal that was deferred last frame because
        // its instrument editor was still open — see `remove_channel`.
        // By now that editor's viewport went a full frame without being
        // requested (closing normally), so it's safe to drop the channel
        // itself.
        if let Some(id) = self.pending_channel_removal.take() {
            if let Some(idx) = self.channels.iter().position(|c| c.id == id) {
                self.finish_remove_channel(idx);
            }
        }
        self.ui_time = ctx.input(|i| i.time);
        self.step_clip_preview(ctx);
        self.midi.poll_hotplug(self.ui_time);
        self.destroy_long_hidden_editors(self.ui_time);
        if let Some(audio) = &self.audio {
            audio.set_tempo(self.tempo_bpm);
            audio.set_time_sig_num(self.time_sig_num);
            audio.set_time_sig_den(self.time_sig_den);
            audio.set_master_volume(self.master_volume);
            audio.set_master_pan(self.master_pan);
            self.playing = audio.is_playing();
            self.playhead_beats = audio.playhead_beats();
        }
        if self.playing {
            ctx.request_repaint();
        }

        // Whichever channel is selected receives live MIDI input.
        self.midi.set_active_track(self.selected_channel.and_then(|i| self.channels.get(i)).map(|c| c.track.clone()));

        // Unsaved-changes indicator + window title: "minimal DAW" alone
        // with no project open, "minimal DAW - Name" once one exists,
        // "minimal DAW - Name *" while it differs from the last save.
        if self.project_dir.is_some() {
            let current = serde_json::to_string(&self.build_dirty_snapshot()).ok();
            self.dirty = current != self.last_saved_snapshot;
        } else {
            self.dirty = false;
        }
        let title = match &self.project_dir {
            Some(_) => format!("minimal DAW - {}{}", self.project_name, if self.dirty { " *" } else { "" }),
            None => "minimal DAW".to_string(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));

        // Clicking back on the main window hides any open instrument
        // editors — detected as a focus *transition* so it doesn't fire on
        // the very frame we just opened one (the main window still counts
        // as focused until the new OS window steals it, typically next
        // frame).
        let main_focused_now = ctx.input(|i| i.focused);
        if main_focused_now && !self.main_window_was_focused {
            let now = self.ui_time;
            for channel in &mut self.channels {
                channel.hide_editor(now);
            }
            let open_ids: Vec<u64> = self.midi_library.iter().filter(|c| c.show_piano_roll).map(|c| c.id).collect();
            for id in open_ids {
                self.close_piano_roll(id);
            }
        }
        self.main_window_was_focused = main_focused_now;

        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // App-level undo/redo (channel/instrument/MIDI-clip structural
        // actions) — scoped to the main window only, same guard as Space
        // for Play/Stop, so it doesn't fire while a rename field or a
        // piano-roll window (which has its own, separate Ctrl+Z) wants the
        // keyboard.
        if !ctx.wants_keyboard_input() {
            let (undo_pressed, redo_pressed) = ctx.input(|i| {
                let ctrl = i.modifiers.command;
                (
                    ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z)) || (ctrl && i.key_pressed(egui::Key::Y)),
                )
            });
            if undo_pressed {
                self.undo();
            } else if redo_pressed {
                self.redo();
            }
        }

        // Visually "pick up" whatever's being dragged: a small ghost label
        // follows the cursor, right next to the tip so it reads as
        // physically attached, and the cursor itself changes.
        if let Some(payload) = &self.dragging {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(pos) = pointer_pos {
                let text = match payload {
                    DragPayload::Wav(wav) => format!("🎵 {}", wav.file_name().unwrap_or_default().to_string_lossy()),
                    DragPayload::Instrument(kind) => format!("🎛 {}", kind.label()),
                    DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => format!("🎹 {}", self.dragged_midi_name(payload)),
                    DragPayload::Plugin(plugin) if plugin.is_instrument() => format!("🎛 {}", plugin.name()),
                    DragPayload::Plugin(plugin) => format!("🔌 {}", plugin.name()),
                    DragPayload::RouteConnection { .. } => "🔗 Route".to_string(),
                    DragPayload::ChannelReorder { .. } => "↕ Reorder".to_string(),
                };
                egui::Area::new(egui::Id::new("dragging_ghost"))
                    .fixed_pos(pos + egui::vec2(4.0, 4.0))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ctx, |ui| {
                        egui::Frame::popup(&ctx.style()).show(ui, |ui| {
                            ui.label(text);
                        });
                    });
            }
        }

        self.draw_top_bar(ctx);
        let mut focus_piano_roll_viewport = self.draw_file_browser(ctx);
        self.draw_mixer(ctx);
        self.draw_bottom_panel(ctx);
        let (focus_viewport, central_piano_focus) = self.draw_central_panel(ctx);
        if let Some(id) = central_piano_focus {
            focus_piano_roll_viewport = Some(id);
        }

        if ctx.input(|i| i.pointer.any_released()) {
            self.dragging = None;
        }

        self.draw_instrument_windows(ctx);
        if let Some(id) = focus_viewport {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }

        self.draw_piano_roll_windows(ctx);
        if let Some(id) = focus_piano_roll_viewport {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }

        self.draw_folder_picker_window(ctx);
        self.draw_effect_windows(ctx);

        // Push every knob's current value — and the piano roll's notes —
        // into the shared track state once per frame; cheap enough at
        // hobby-project scale, and keeps the audio callback decoupled from
        // exactly when/where in the UI a value changed.
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Built once, ahead of the loop below, so resolving each
        // channel's route target doesn't need a second borrow of
        // `self.channels` while the loop already holds one.
        let track_by_id: std::collections::HashMap<u64, Arc<audio::TrackHandle>> = self.channels.iter().map(|c| (c.id, c.track.clone())).collect();
        for channel in &self.channels {
            channel.track.set_input_gain(channel.input_volume);
            channel.track.set_output_gain(channel.output_volume);
            channel.track.set_pan(channel.pan);
            channel.track.set_muted(channel.muted);
            let master_edge = channel.route_targets.iter().find(|e| e.target == RouteTarget::Master);
            let route_targets: Vec<(Arc<audio::TrackHandle>, f32)> = channel
                .route_targets
                .iter()
                .filter_map(|e| match e.target {
                    RouteTarget::Master => None,
                    RouteTarget::Channel(id) => track_by_id.get(&id).cloned().map(|t| (t, e.gain)),
                })
                .collect();
            channel.track.set_routes_to_master(master_edge.is_some());
            channel.track.set_master_gain(master_edge.map(|e| e.gain).unwrap_or(100.0));
            channel.track.set_route_targets(route_targets);
            channel.track.set_midi_notes(channel.midi_instances.iter().flat_map(|inst| instance_notes(inst, &self.midi_library, beats_per_bar)).collect());
        }

        // A channel removal was deferred to next frame this frame (see
        // `remove_channel`) — force that next frame to run promptly
        // rather than waiting on the next input event.
        if self.pending_channel_removal.is_some() {
            ctx.request_repaint();
        }
    }

    /// Called once on shutdown, before the app itself (and every loaded
    /// plugin instance along with it — see `clap_host.rs`'s `Drop for
    /// ClapInstrument`) is actually dropped. Silences every channel the
    /// same way transport Stop does, *regardless* of whether the user
    /// ever pressed Stop: a plugin (Vital, in practice) reaching teardown
    /// while still actively processing a voice is exactly the scenario
    /// that produced a segfault on exit — nothing should still be
    /// sounding by the time `Drop` runs.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(audio) = &self.audio {
            audio.stop();
        }
        self.graceful_shutdown_plugins();
    }
}

/// Every note `instance` actually plays, in absolute song beats, within
/// its `[trim_start, trim_start + length)` window into the referenced
/// clip, shifted so the window's start lands at `instance.start_beat`.
/// Empty if the clip no longer exists.
///
/// A note already sounding at `trim_start` (it started earlier but
/// hasn't ended yet — dragging an instance's left edge later than a
/// note's own start is the usual way this happens) is cut short to
/// begin exactly at the window's edge rather than dropped entirely, so
/// trimming into a note still lets it play, just for less time.
///
/// If the clip has a loop point set (> 0 beats), the window is filled by
/// tiling the `[0, loop_point)` motif with that period instead of reading
/// the clip's notes directly — this is what lets a channel's block be
/// stretched past the clip's own note content and have it repeat, rather
/// than just leaving the extra space silent.
fn instance_notes(instance: &MidiClipInstance, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> Vec<audio::PlacedMidiNote> {
    let Some(clip) = midi_library.iter().find(|c| c.id == instance.midi_id) else { return Vec::new() };
    let length = instance.effective_length(midi_library, beats_per_bar);
    let window_end = instance.trim_start + length;

    if clip.loop_point > 0.0 {
        let period = clip.loop_point;
        let motif: Vec<&piano_roll::MidiNote> = clip.notes.iter().filter(|n| n.start_beat < period).collect();
        let first_cycle = (instance.trim_start / period).floor() as i64;
        let last_cycle = (window_end / period).ceil() as i64;
        let mut out = Vec::new();
        for cycle in first_cycle..last_cycle {
            let cycle_offset = cycle as f32 * period;
            for n in &motif {
                let clip_beat = cycle_offset + n.start_beat;
                let clip_beat_end = clip_beat + n.length_beats;
                // A note already sounding right at the trim point (it
                // started earlier but hasn't ended yet) still plays —
                // cut short to start exactly at the window's edge —
                // rather than being dropped entirely just because its
                // own start falls before `trim_start`.
                if clip_beat_end <= instance.trim_start || clip_beat >= window_end {
                    continue;
                }
                let effective_start = clip_beat.max(instance.trim_start);
                out.push(audio::PlacedMidiNote {
                    note: n.note,
                    start_beat: instance.start_beat + (effective_start - instance.trim_start),
                    length_beats: clip_beat_end - effective_start,
                    velocity: n.velocity,
                });
            }
        }
        out
    } else {
        clip.notes
            .iter()
            .filter_map(|n| {
                let note_end = n.start_beat + n.length_beats;
                // Same cut-short-rather-than-drop treatment as the
                // looped branch above.
                if note_end <= instance.trim_start || n.start_beat >= window_end {
                    return None;
                }
                let effective_start = n.start_beat.max(instance.trim_start);
                Some(audio::PlacedMidiNote {
                    note: n.note,
                    start_beat: instance.start_beat + (effective_start - instance.trim_start),
                    length_beats: note_end - effective_start,
                    velocity: n.velocity,
                })
            })
            .collect()
    }
}

/// Regression coverage for the "cut short, don't drop" trim behavior —
/// added alongside the fix (a note straddling `trim_start` used to
/// vanish entirely rather than just losing its already-past portion).
#[cfg(test)]
mod instance_notes_tests {
    use super::*;

    #[test]
    fn a_note_still_sounding_at_trim_start_is_cut_short_not_dropped() {
        let mut clip = piano_roll::MidiClip::new(1, "Test".to_string());
        // Starts at beat 0, lasts 4 beats -- still sounding at beat 2,
        // exactly where this instance's trim point falls.
        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 4.0, velocity: 100 });
        let midi_library = vec![clip];
        let inst = MidiClipInstance { id: 1, midi_id: 1, start_beat: 10.0, trim_start: 2.0, length: Some(4.0) };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert_eq!(notes.len(), 1, "expected the straddling note to still play, just shortened");
        assert_eq!(notes[0].start_beat, 10.0, "should start right at the instance's own beginning");
        assert_eq!(notes[0].length_beats, 2.0, "should be cut down to whatever's left after the trim point");
    }

    #[test]
    fn a_note_entirely_before_trim_start_is_still_dropped() {
        let mut clip = piano_roll::MidiClip::new(1, "Test".to_string());
        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 1.0, velocity: 100 });
        let midi_library = vec![clip];
        let inst = MidiClipInstance { id: 1, midi_id: 1, start_beat: 10.0, trim_start: 2.0, length: Some(4.0) };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert!(notes.is_empty(), "a note that ends before the trim point shouldn't play at all");
    }

    #[test]
    fn a_looped_note_still_sounding_at_trim_start_is_cut_short() {
        let mut clip = piano_roll::MidiClip::new(1, "Test".to_string());
        clip.loop_point = 8.0;
        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 4.0, velocity: 100 });
        let midi_library = vec![clip];
        let inst = MidiClipInstance { id: 1, midi_id: 1, start_beat: 10.0, trim_start: 2.0, length: Some(2.0) };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert_eq!(notes.len(), 1, "expected the same cut-short treatment inside a looped motif");
        assert_eq!(notes[0].start_beat, 10.0);
        assert_eq!(notes[0].length_beats, 2.0);
    }
}

/// The first instance of `clip_id` found scanning channels top to bottom
/// (matching their displayed order) — within a channel, the earliest one
/// by `start_beat` if it's placed there more than once. `None` if the
/// clip isn't placed on any channel at all.
fn first_instance_of(channels: &[Channel], clip_id: u64) -> Option<&MidiClipInstance> {
    for channel in channels {
        let best = channel.midi_instances.iter().filter(|i| i.midi_id == clip_id).min_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        if best.is_some() {
            return best;
        }
    }
    None
}

/// Every channel (by id, display order, deduped) that currently places
/// `clip_id` somewhere on its lane — feeds the piano roll's own
/// instrument-picker dropdown (`draw_piano_roll_windows`).
pub(crate) fn channels_placing(channels: &[Channel], clip_id: u64) -> Vec<(u64, String)> {
    let mut seen = std::collections::HashSet::new();
    channels
        .iter()
        .filter(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id))
        .filter(|c| seen.insert(c.id))
        .map(|c| (c.id, c.name.clone()))
        .collect()
}

fn main() -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 750.0]),
        ..Default::default()
    };
    eframe::run_native(
        "minimal DAW",
        native_options,
        Box::new(|cc| {
            let mut style = (*cc.egui_ctx.style()).clone();
            for font_id in style.text_styles.values_mut() {
                font_id.size = UI_FONT_SIZE;
            }
            cc.egui_ctx.set_style(style);

            let (audio, audio_error) = match audio::AudioEngine::new() {
                Ok(engine) => (Some(engine), None),
                Err(e) => {
                    eprintln!("Failed to initialize audio: {e}");
                    (None, Some(e))
                }
            };

            Ok(Box::new(MinimalDawApp::new(cc.egui_ctx.clone(), audio, audio_error)))
        }),
    )
}

// Exercises the actual app-level plumbing (add_channel ->
// load_clap_instrument_onto_channel -> note_on -> render), not just the
// isolated plugin host — a regression test for the CLAP instrument
// conversion, kept permanently since (unlike the LADSPA/CLAP effect host
// tests) it only depends on the bundled plugins already committed to the
// repo, not an external file supplied via an env var.
#[cfg(test)]
mod app_instrument_flow_tests {
    use super::*;

    #[test]
    fn add_channel_loads_bundled_sampler_and_produces_audio() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        assert!(matches!(app.channels[idx].slot, InstrumentSlot::Clap(_)), "expected the Sampler to load into a Clap slot");

        // Feed it a one-cycle sine "sample" the same way a dropped .wav
        // would, via load_wav_as_sampler's own downcast path — but since
        // we have no real file here, call the lower-level track method
        // directly with a synthesized buffer instead.
        let frames = 480;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * i as f32 / frames as f32).sin();
            samples.push(s);
            samples.push(s);
        }
        let buffer = std::sync::Arc::new(audio::AudioBuffer { samples, frames });
        assert!(app.channels[idx].track.instrument_load_sample(buffer), "expected the bundled Sampler to accept clap.state");

        if let InstrumentSlot::Clap(handle) = &app.channels[idx].slot {
            let attack = handle.controls.iter().find(|c| c.name == "Attack").expect("Attack param");
            attack.value.set(0.0);
            let decay = handle.controls.iter().find(|c| c.name == "Decay").expect("Decay param");
            decay.value.set(0.0);
            let sustain = handle.controls.iter().find(|c| c.name == "Sustain").expect("Sustain param");
            sustain.value.set(1.0);
        } else {
            panic!("expected a Clap slot");
        }

        app.channels[idx].track.note_on(72, 127);
        let mut out = vec![0.0f32; 256 * 2];
        app.channels[idx].track.render_for_test(&mut out, 2, 48000, 1.0, 1.0);
        let energy: f32 = out.iter().map(|s| s.abs()).sum();
        eprintln!("energy through the real app plumbing: {energy}");
        assert!(energy > 0.01, "expected audible output through add_channel's own code path, got energy {energy}");

        let idx2 = app.add_channel(InstrumentKind::AdditiveSynth);
        assert!(matches!(app.channels[idx2].slot, InstrumentSlot::Clap(_)), "expected the Additive Synth to load into a Clap slot too");
    }
}

#[cfg(test)]
mod midi_instance_placement_tests {
    use super::*;

    #[test]
    fn removing_one_instance_leaves_the_library_clip_and_other_placements_alone() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);
        app.create_midi_instance(idx, midi_id, 4.0);
        assert_eq!(app.channels[idx].midi_instances.len(), 2);

        let doomed_id = app.channels[idx].midi_instances[0].id;
        let survivor_id = app.channels[idx].midi_instances[1].id;
        app.remove_midi_instance(idx, doomed_id);

        assert_eq!(app.channels[idx].midi_instances.len(), 1, "expected only the targeted placement to be removed");
        assert_eq!(app.channels[idx].midi_instances[0].id, survivor_id);
        assert!(app.midi_library.iter().any(|c| c.id == midi_id), "the library clip itself must survive removing one of its placements");
    }

    #[test]
    fn removing_an_instance_on_one_channel_does_not_touch_another_channels_placement() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx_a = app.add_channel(InstrumentKind::Sampler);
        let idx_b = app.add_channel(InstrumentKind::AdditiveSynth);
        let midi_id = app.create_midi_clip(Some(idx_a));
        app.create_midi_instance(idx_a, midi_id, 0.0);
        app.create_midi_instance(idx_b, midi_id, 0.0);

        let id_on_a = app.channels[idx_a].midi_instances[0].id;
        app.remove_midi_instance(idx_a, id_on_a);

        assert!(app.channels[idx_a].midi_instances.is_empty());
        assert_eq!(app.channels[idx_b].midi_instances.len(), 1, "the other channel's own placement of the same clip must be untouched");
    }

    #[test]
    fn duplicating_an_instance_copies_its_position_and_trim_without_removing_the_original() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 2.0);
        let original = app.channels[idx].midi_instances[0].clone();

        let mut dup = original.clone();
        dup.trim_start = 0.5; // as if the user had trimmed it before Ctrl+dragging a copy
        let new_id = app.next_midi_instance_id;
        app.finish_duplicate_midi_instance(idx, new_id, dup);

        assert_eq!(app.channels[idx].midi_instances.len(), 2, "expected the original to stay in place alongside the new copy");
        assert!(app.channels[idx].midi_instances.iter().any(|i| i.id == original.id), "the original instance must be untouched");
        let copy = app.channels[idx].midi_instances.iter().find(|i| i.id == new_id).expect("expected the duplicate at the predicted id");
        assert_eq!(copy.midi_id, original.midi_id);
        assert_eq!(copy.start_beat, original.start_beat);
        assert_eq!(copy.trim_start, 0.5);
        assert!(app.next_midi_instance_id > new_id, "the id counter must have moved past the predicted id");
    }
}

#[cfg(test)]
mod instrument_editor_lifecycle_tests {
    use super::*;

    #[test]
    fn destroy_long_hidden_editors_waits_out_the_cooldown() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        app.channels[idx].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(101.0); // 1s elapsed — below the 2s threshold
        assert!(app.channels[idx].gui_hidden_since.is_some(), "shouldn't be destroyed yet");
        assert!(app.any_gui_destroyed_at.is_none());

        app.destroy_long_hidden_editors(103.0); // 3s elapsed — past it
        assert!(app.channels[idx].gui_hidden_since.is_none(), "close_editor clears this");
        assert_eq!(app.any_gui_destroyed_at, Some(103.0), "so the recreate-cooldown guard has something to check");
    }

    #[test]
    fn destroy_long_hidden_editors_only_destroys_one_per_call() {
        // Several instruments crossing the hidden-timer threshold in the
        // very same frame (closing a handful of editors around the same
        // time) must not all get torn down back to back in one go — see
        // the method's own doc for why.
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx_a = app.add_channel(InstrumentKind::Sampler);
        let idx_b = app.add_channel(InstrumentKind::AdditiveSynth);
        app.channels[idx_a].gui_hidden_since = Some(100.0);
        app.channels[idx_b].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(103.0);
        let still_pending = [app.channels[idx_a].gui_hidden_since.is_some(), app.channels[idx_b].gui_hidden_since.is_some()];
        assert_eq!(still_pending.iter().filter(|&&pending| pending).count(), 1, "expected exactly one of the two still waiting its turn, not zero or both handled at once");
    }

    #[test]
    fn destroy_long_hidden_editors_leaves_a_never_hidden_editor_alone() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        assert!(app.channels[idx].gui_hidden_since.is_none());

        app.destroy_long_hidden_editors(1000.0);
        assert!(app.any_gui_destroyed_at.is_none(), "nothing was ever hidden, so nothing should get destroyed");
    }

    #[test]
    fn hide_editor_is_a_no_op_when_there_was_never_a_native_gui_to_hide() {
        // The bundled Sampler has no `clap.gui` extension at all — hiding
        // its (nonexistent) editor must not panic or otherwise misbehave,
        // and shouldn't start the destroy timer either (there being
        // nothing there to destroy).
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        app.channels[idx].hide_editor(42.0);
        assert!(app.channels[idx].gui_hidden_since.is_none());
    }
}

#[cfg(test)]
mod midi_default_naming_tests {
    use super::*;

    #[test]
    fn suffix_counts_one_through_z_then_recurses_with_a_z_prefix() {
        assert_eq!(midi_default_suffix(1), "1");
        assert_eq!(midi_default_suffix(9), "9");
        assert_eq!(midi_default_suffix(10), "A");
        assert_eq!(midi_default_suffix(35), "Z");
        assert_eq!(midi_default_suffix(36), "Z1");
        assert_eq!(midi_default_suffix(37), "Z2");
        assert_eq!(midi_default_suffix(70), "ZZ");
        assert_eq!(midi_default_suffix(71), "ZZ1");
    }

    #[test]
    fn suffix_ordering_sorts_digits_before_letters_as_plain_strings() {
        // The whole point of this scheme (per the user's own request) is
        // that a plain lexicographic sort already puts these in the
        // right order — no natural/numeric-aware comparator needed.
        let mut names: Vec<String> = (1..=40).map(midi_default_suffix).collect();
        let sorted = {
            let mut s = names.clone();
            s.sort();
            s
        };
        names.sort();
        assert_eq!(names, sorted);
        assert!(names.iter().position(|n| n == "9").unwrap() < names.iter().position(|n| n == "A").unwrap());
        assert!(names.iter().position(|n| n == "Z").unwrap() < names.iter().position(|n| n == "Z1").unwrap());
    }

    #[test]
    fn first_alphanumeric_word_skips_a_leading_pure_number() {
        assert_eq!(first_alphanumeric_word("Vital"), Some("Vital".to_string()));
        assert_eq!(first_alphanumeric_word("3. Vital"), Some("Vital".to_string()));
        assert_eq!(first_alphanumeric_word("12 Vital"), Some("Vital".to_string()));
        assert_eq!(first_alphanumeric_word("123"), None);
        assert_eq!(first_alphanumeric_word(""), None);
    }

    #[test]
    fn default_clip_names_increment_from_the_source_channels_word() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        let base_word = first_alphanumeric_word(&app.channels[idx].name).unwrap();

        let id1 = app.create_midi_clip(Some(idx));
        let id2 = app.create_midi_clip(Some(idx));
        let name1 = app.midi_library.iter().find(|c| c.id == id1).unwrap().name.clone();
        let name2 = app.midi_library.iter().find(|c| c.id == id2).unwrap().name.clone();
        assert_eq!(name1, format!("{base_word}_1"));
        assert_eq!(name2, format!("{base_word}_2"));
    }

    #[test]
    fn new_midi_button_falls_back_to_plain_midi_naming_with_no_source_channel() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        assert_eq!(app.midi_library.iter().find(|c| c.id == id).unwrap().name, "MIDI");
    }

    #[test]
    fn closing_a_freshly_created_empty_clip_discards_it() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        assert!(app.midi_library.iter().any(|c| c.id == id));

        app.close_piano_roll(id);
        assert!(!app.midi_library.iter().any(|c| c.id == id), "an empty, never-edited clip should be discarded on close");
    }

    #[test]
    fn closing_a_freshly_created_clip_with_notes_keeps_it() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        let idx = app.add_channel(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == id) {
            clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 1.0, velocity: 100 });
        }

        app.close_piano_roll(id);
        assert!(app.midi_library.iter().any(|c| c.id == id), "a clip with notes should survive closing");
    }

    #[test]
    fn floor_to_bar_rounds_down_to_the_containing_bars_start() {
        let ctx = egui::Context::default();
        let mut app = MinimalDawApp::new(ctx, None, None);
        app.time_sig_num = 4;
        assert_eq!(app.floor_to_bar(0.0), 0.0);
        assert_eq!(app.floor_to_bar(3.9), 0.0);
        assert_eq!(app.floor_to_bar(4.0), 4.0);
        assert_eq!(app.floor_to_bar(5.7), 4.0);
        assert_eq!(app.floor_to_bar(11.99), 8.0);
    }
}

