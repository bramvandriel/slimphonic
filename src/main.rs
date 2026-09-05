mod audio;
mod clap_host;
mod effects;
mod instrument;
mod ladspa;
mod midi;
mod midi_file;
mod name_color;
mod params;
mod piano_roll;
mod project;
mod theme;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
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
/// Height of the timing ruler shown above the channel rows. The mixer
/// panel reserves the same amount of empty space above its rows so the
/// two panels' rows line up.
const RULER_HEIGHT: f32 = 20.0;
/// One text size used everywhere in the UI; headings are distinguished by
/// weight (bold), not by a larger size.
const UI_FONT_SIZE: f32 = 13.0;

const DEFAULT_VOLUME: f32 = 80.0;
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

/// Which instance (if any) on this lane a beat position falls within.
fn hit_test_midi_instance(instances: &[MidiClipInstance], beat: f32, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> Option<u64> {
    instances.iter().find(|c| beat >= c.start_beat && beat < c.start_beat + c.effective_length(midi_library, beats_per_bar)).map(|c| c.id)
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
}

/// Hit-tests `pos` against `instances`, including a small pixel tolerance
/// around each instance's edges so a resize drag is easy to grab —
/// mirrors the piano roll's own note-edge tolerance.
fn hit_test_instance_edges(instances: &[MidiClipInstance], view: TimelineView, rect: egui::Rect, pos: egui::Pos2, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> Option<InstanceHit> {
    const EDGE_PX: f32 = 6.0;
    // Edges first, checked directly in pixel space across every instance
    // — the exact right edge is precisely where "is `beat` inside
    // `[start, start+length)`" (a half-open range) says *no*, so gating
    // edge detection behind that containment check the way the body-hit
    // fallback below does would make the edge itself the one place a
    // resize drag could never actually start from.
    for inst in instances {
        let length = inst.effective_length(midi_library, beats_per_bar);
        let left_x = view.beat_to_x(rect, inst.start_beat);
        let right_x = view.beat_to_x(rect, inst.start_beat + length);
        if (pos.x - right_x).abs() <= EDGE_PX {
            return Some(InstanceHit::RightEdge(inst.id));
        }
        if (pos.x - left_x).abs() <= EDGE_PX {
            return Some(InstanceHit::LeftEdge(inst.id));
        }
    }
    let beat = view.x_to_beat(rect, pos.x);
    let inst = instances.iter().find(|c| beat >= c.start_beat && beat < c.start_beat + c.effective_length(midi_library, beats_per_bar))?;
    Some(InstanceHit::Body(inst.id))
}

#[derive(Clone, Copy, PartialEq)]
enum InstanceDragKind {
    ResizeLeft,
    ResizeRight,
}

/// Local (not `self.dragging`-based) drag state for trimming an
/// instance's edges, stored in `ui.memory()` keyed per-lane — a resize
/// never crosses channels, so unlike a body-drag move it doesn't need the
/// app-wide pick-up/ghost/drop-zone machinery, just live mutation of the
/// instance for the duration of the drag.
#[derive(Clone, Copy)]
struct InstanceDragState {
    instance_id: u64,
    kind: InstanceDragKind,
    orig_start_beat: f32,
    orig_trim_start: f32,
    orig_length: f32,
}

/// Pure resize math for trimming an instance's left edge — the offset
/// into the clip and the start move together (clamped so the offset
/// can't go negative and the window can't shrink below the grid's
/// minimum), while the end stays put. Returns the new
/// `(start_beat, trim_start, length)`. Extracted out of the drag
/// handler specifically so it's unit-testable without a live egui
/// context/pointer — see `resize_tests` below.
fn resize_left_result(state: &InstanceDragState, delta_beats: f32, grid_division: u32, snap_enabled: bool) -> (f32, f32, f32) {
    let min_len = 1.0 / grid_division.max(1) as f32;
    let raw_start = state.orig_start_beat + delta_beats;
    let snapped_start = snap_beat(raw_start, grid_division, snap_enabled).max(0.0);
    let applied_delta = (snapped_start - state.orig_start_beat).clamp(-state.orig_trim_start, state.orig_length - min_len);
    (state.orig_start_beat + applied_delta, state.orig_trim_start + applied_delta, state.orig_length - applied_delta)
}

/// Pure resize math for trimming/extending an instance's right edge.
/// `max_length` is `f32::MAX` for a looped clip (or one whose backing
/// clip wasn't found), otherwise the clip's own note-content length
/// minus the trim offset — computing that is the caller's job since it
/// needs the MIDI library lookup; this function only does the
/// beat/snap/clamp arithmetic. Returns the new `length`.
fn resize_right_result(state: &InstanceDragState, delta_beats: f32, grid_division: u32, snap_enabled: bool, max_length: f32) -> f32 {
    let min_len = 1.0 / grid_division.max(1) as f32;
    let raw_end = state.orig_start_beat + state.orig_length + delta_beats;
    let snapped_end = snap_beat(raw_end, grid_division, snap_enabled);
    (snapped_end - state.orig_start_beat).clamp(min_len, max_length)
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
    MidiInstance { source_channel_idx: usize, instance_id: u64 },
    MidiFromLibrary(u64),
    Plugin(AnyPluginInfo),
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

/// A channel's name must be alphanumeric and at least 2 characters — the
/// auto-generated defaults (which use ". " and spaces) bypass this since
/// they're not user input, only a manual rename goes through it.
fn is_valid_channel_name(s: &str) -> bool {
    s.chars().count() >= 2 && s.chars().all(|c| c.is_alphanumeric())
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
    route_targets: Vec<RouteTarget>,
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

fn instrument_viewport_id(channel_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("instrument_editor", channel_id))
}

fn piano_roll_viewport_id(clip_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("piano_roll", clip_id))
}

fn effect_viewport_id(slot_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("effect_editor", slot_id))
}

/// The categorized instrument picker: today just one "Basic" category with
/// the two built-in modules. Shared between the add-channel slot's menu and
/// a channel's right-click "Change Instrument" submenu so both stay in
/// sync automatically as modules are added later.
fn instrument_picker_ui(ui: &mut egui::Ui, mut on_pick: impl FnMut(InstrumentKind)) {
    ui.set_min_width(140.0);
    ui.label(egui::RichText::new("Basic").weak());
    if ui.button("Sampler").clicked() {
        on_pick(InstrumentKind::Sampler);
        ui.close_menu();
    }
    if ui.button("Additive Synth").clicked() {
        on_pick(InstrumentKind::AdditiveSynth);
        ui.close_menu();
    }
    if ui.button(InstrumentKind::Bus.label()).clicked() {
        on_pick(InstrumentKind::Bus);
        ui.close_menu();
    }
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

struct Channel {
    /// Stable identity independent of position in `channels` — needed
    /// because the instrument editor's OS window is keyed off this (an
    /// index-keyed id would cause a channel's window to close and reopen
    /// under a new id whenever an earlier channel is removed).
    id: u64,
    name: String,
    /// Channel-row knob: input gain going into the channel. Independent of
    /// `output_volume` — the two are separate stages, not mirrored. Also
    /// doubles as the mixer routing dot's input-gain knob when this channel
    /// is a bus with at least one incoming connection — see
    /// `mixer_receives_a_connection`.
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
    /// Every destination this channel's output goes to — a channel (or
    /// Master) can appear at most once; empty means it goes nowhere.
    /// Support for 1-to-N routing (fan-out to several destinations, e.g.
    /// a channel feeding both Master and a sidechain-input bus) — see
    /// `RouteTarget` and the audio engine's per-callback topological
    /// mix order in `audio::mix_callback`.
    route_targets: Vec<RouteTarget>,
    /// Whether this channel's instrument editor window is currently open.
    /// Every instrument opens in its own native window (in preparation for
    /// CLAP/VST3 plugin editors later, which *must* — they render outside
    /// egui entirely), rather than inline in the main window.
    show_editor: bool,
    /// Whether that editor window's "Test Note" button is currently held
    /// down. Lives per-channel (not per-app) since more than one editor
    /// window can be open at once.
    test_note_held: bool,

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
            route_targets: vec![RouteTarget::Master],
            show_editor: false,
            test_note_held: false,
            midi_instances: Vec::new(),
        }
    }
}

/// Browses the real filesystem for audio samples to load (see
/// `is_supported_audio_file` for which formats), rooted wherever the app
/// was launched from.
struct FileBrowser {
    current_dir: PathBuf,
}

impl FileBrowser {
    fn new() -> Self {
        Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// Returns (subdirectories, wav files, plugin files, other files) in
    /// the current directory, sorted — the generic "shows everything"
    /// listing: recognized types get their own bucket so the caller can
    /// make them draggable/clickable, anything else falls into `other`.
    fn entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut wavs = Vec::new();
        let mut plugins = Vec::new();
        let mut other = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_audio_file(&path) {
                    wavs.push(path);
                } else if is_supported_plugin_file(&path) {
                    plugins.push(path);
                } else {
                    other.push(path);
                }
            }
        }
        dirs.sort();
        wavs.sort();
        plugins.sort();
        other.sort();
        (dirs, wavs, plugins, other)
    }

    /// Returns (subdirectories, plugin files) in the current directory,
    /// sorted — for browsing to a plugin anywhere on disk, same navigation
    /// as `entries()` but filtered by `is_supported_plugin_file` instead
    /// of `.wav`.
    fn plugin_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut plugins = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_plugin_file(&path) {
                    plugins.push(path);
                }
            }
        }
        dirs.sort();
        plugins.sort();
        (dirs, plugins)
    }
}

/// Whether `path`'s extension is an audio format `decode_audio_file`
/// (via `symphonia`) can load — every extension here has a matching
/// feature enabled in `Cargo.toml`, so this list and that one must be
/// kept in sync.
fn is_supported_audio_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(ext) if ["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"].iter().any(|s| ext.eq_ignore_ascii_case(s))
    )
}

/// Whether `path`'s extension identifies it as a plugin file this DAW
/// knows how to host — LADSPA's `.so` or CLAP's `.clap`.
fn is_supported_plugin_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("so") || ext.eq_ignore_ascii_case("clap"))
}

/// Every plugin exported by one file, regardless of format — dispatches
/// on extension to the right backend's own `plugins_in_file`.
fn any_plugins_in_file(path: &Path) -> Vec<AnyPluginInfo> {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("so") => ladspa::plugins_in_file(path).into_iter().map(|p| AnyPluginInfo::Ladspa(Arc::new(p))).collect(),
        Some(ext) if ext.eq_ignore_ascii_case("clap") => clap_host::plugins_in_file(path).into_iter().map(|p| AnyPluginInfo::Clap(Arc::new(p))).collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum LeftTab {
    Files,
    Instruments,
    Effects,
    Midi,
}

#[derive(Clone, Copy, PartialEq)]
enum PickerMode {
    New,
    Open,
}

/// A folder-navigation window used for both "New Project" (pick or create
/// an empty folder) and "Open Project" (pick a folder containing
/// `project.json`) — built on our own in-app directory browsing rather
/// than a native OS dialog, keeping the project's zero-GTK/Qt dependency
/// footprint intact.
struct FolderPicker {
    mode: PickerMode,
    current_dir: PathBuf,
    new_folder_name: String,
}

enum PickerAction {
    Confirm(PathBuf),
    Cancel,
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
    /// The mixer routing dot's knob on the Master strip — a separate gain
    /// stage from `master_volume`'s own "Vol" fader, applied earlier (see
    /// `audio::AudioEngine::set_master_input_gain`). 0 marks Master as a
    /// sidechain input conceptually; there's no sidechain-aware effect
    /// yet, so today that's literal silence, not ducking.
    master_input_gain: f32,
    playing: bool,
    recording: bool,
    playhead_beats: f32,

    channels: Vec<Channel>,
    next_channel_id: u64,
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
    file_browser: FileBrowser,
    left_tab: LeftTab,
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
    folder_picker: Option<FolderPicker>,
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
    plugin_browser: FileBrowser,
    /// Every plugin found in `plugin_browser.current_dir`'s files,
    /// recomputed only when that directory changes — dlopen-ing every
    /// plugin file in view is too expensive to redo every single frame
    /// while the tab is just sitting open.
    plugin_browser_cache: (PathBuf, Vec<AnyPluginInfo>),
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
            master_volume: 80.0,
            master_pan: 50.0,
            master_input_gain: 100.0,
            playing: false,
            recording: false,
            playhead_beats: 0.0,
            channels: Vec::new(),
            next_channel_id: 0,
            midi_library: Vec::new(),
            next_midi_clip_id: 0,
            next_midi_instance_id: 0,
            selected_channel: None,
            master_selected: false,
            rope_pluck_key: None,
            rope_pluck_offset: 0.0,
            rope_pluck_velocity: 0.0,
            file_browser: FileBrowser::new(),
            status_message: None,
            left_tab: LeftTab::Files,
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
            plugin_browser: FileBrowser::new(),
            plugin_browser_cache: (PathBuf::new(), Vec::new()),
        }
    }

    /// Rounds `beat` to the nearest grid line when snapping is on;
    /// returns it unchanged otherwise.
    fn snap_beat(&self, beat: f32) -> f32 {
        snap_beat(beat, self.grid_division, self.snap_enabled)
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
        if !self.channels.iter().any(|c| c.name == base) {
            return base.to_string();
        }
        const PREFIXES: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        for ch in PREFIXES.chars() {
            let candidate = format!("{ch}. {base}");
            if !self.channels.iter().any(|c| c.name == candidate) {
                return candidate;
            }
        }
        format!("{base} {}", self.channels.len())
    }

    /// Creates a fresh, empty library clip named "MIDI" (or the first free
    /// "MIDI N" if that's taken), opens its piano roll immediately, and
    /// returns its id — the only way a MIDI clip comes into being.
    fn create_midi_clip(&mut self) -> u64 {
        self.push_app_undo();
        let name = make_unique_name("MIDI", |n| self.midi_library.iter().any(|c| c.name == n)).unwrap_or_else(|| "MIDI".to_string());
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.show_piano_roll = true;
        self.midi_library.push(clip);
        id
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
            DragPayload::MidiInstance { source_channel_idx, instance_id } => self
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
    /// lane at `drop_beat` (snapped), with its length left unpinned
    /// (`None`) so it tracks the clip's own current length — see
    /// `MidiClipInstance::effective_length`. Does nothing if `midi_id` no
    /// longer exists.
    fn create_midi_instance(&mut self, channel_idx: usize, midi_id: u64, drop_beat: f32) {
        if !self.midi_library.iter().any(|c| c.id == midi_id) {
            return;
        }
        let start_beat = self.snap_beat(drop_beat.max(0.0));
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

    /// The "browse anywhere on disk for a plugin" section shared by the
    /// Insts and Effects tabs — same navigable directory, same cache,
    /// just filtered by `want_instruments` so each tab only shows (and
    /// acts on) the half of the discovered list it owns.
    fn draw_plugin_browser(&mut self, ui: &mut egui::Ui, want_instruments: bool) {
        ui.horizontal(|ui| {
            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                if let Some(parent) = self.plugin_browser.current_dir.parent() {
                    self.plugin_browser.current_dir = parent.to_path_buf();
                }
            }
            let dir_name = self
                .plugin_browser
                .current_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| self.plugin_browser.current_dir.display().to_string());
            ui.add(egui::Label::new(dir_name).truncate()).on_hover_text(self.plugin_browser.current_dir.display().to_string());
        });

        if self.plugin_browser_cache.0 != self.plugin_browser.current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (self.plugin_browser.current_dir.clone(), plugins);
        }
        let (dirs, _) = self.plugin_browser.plugin_entries();
        let matching: Vec<AnyPluginInfo> = self.plugin_browser_cache.1.iter().filter(|p| p.is_instrument() == want_instruments).cloned().collect();

        let scroll_salt = if want_instruments { "plugin_browse_scroll_insts" } else { "plugin_browse_scroll_effects" };
        egui::ScrollArea::vertical().id_salt(scroll_salt).show(ui, |ui| {
            for dir in &dirs {
                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                let label = format!("📁 {}", truncate_label(&name, 22));
                if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                    self.plugin_browser.current_dir = dir.clone();
                }
            }
            if matching.is_empty() && dirs.is_empty() {
                ui.weak("Nothing here.");
            }
            for plugin in matching {
                if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                    match &plugin {
                        AnyPluginInfo::Clap(info) if info.is_instrument => {
                            self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                        }
                        _ => self.add_effect_to_current_chain(&plugin),
                    }
                }
            }
        });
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
            self.status_message = Some("Undo".to_string());
        }
    }

    fn redo(&mut self) {
        if let Some(snapshot) = self.app_redo_stack.pop() {
            let current = self.snapshot_channels();
            self.app_undo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.status_message = Some("Redo".to_string());
        }
    }

    /// Removes a channel entirely — both its instrument and its audio
    /// track — used by the right-click "Remove Instrument and Track" menu.
    fn remove_channel(&mut self, idx: usize) {
        if idx >= self.channels.len() {
            return;
        }
        self.push_app_undo();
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
            other.route_targets.retain(|t| *t != RouteTarget::Channel(channel.id));
            if other.route_targets.is_empty() {
                other.route_targets.push(RouteTarget::Master);
            }
        }
        match self.selected_channel {
            Some(sel) if sel == idx => self.selected_channel = None,
            Some(sel) if sel > idx => self.selected_channel = Some(sel - 1),
            _ => {}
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
        self.master_volume = 80.0;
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

    /// The one Play/Stop toggle, shared by the top-bar button, the main
    /// window's Space-bar shortcut, and every pop-out window's own
    /// Space-bar shortcut (each is a separate OS window, so each gets its
    /// own key events — see `draw_instrument_windows` and friends).
    fn toggle_playback(&mut self) {
        if let Some(audio) = &self.audio {
            if self.playing {
                // Stop hard-resets every instrument (release tails
                // included) so nothing keeps ringing, then they're
                // immediately ready for live MIDI/test-note input again.
                audio.stop();
                self.playing = false;
                self.playhead_beats = 0.0;
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Opens an OS window for every effect slot (across every channel's
    /// chain and Master's) currently flagged `show_editor` — same
    /// every-frame pattern as `draw_instrument_windows`/
    /// `draw_piano_roll_windows`, just driven by an atomic instead of a
    /// plain field since `EffectSlot` is shared with the audio thread.
    /// Returns whether Space was pressed in one of these windows — the
    /// caller (which has `&mut self`) applies `toggle_playback` for it,
    /// since this method itself only needs `&self`.
    fn draw_effect_windows(&self, ctx: &egui::Context) -> bool {
        let mut space_toggled = false;
        for channel in &self.channels {
            let slots: Vec<Arc<effects::EffectSlot>> = channel.track.effects.slots.lock().unwrap().clone();
            for slot in &slots {
                if draw_effect_editor_window(ctx, slot) {
                    space_toggled = true;
                }
            }
        }
        if let Some(audio) = &self.audio {
            let slots: Vec<Arc<effects::EffectSlot>> = audio.master_effects.slots.lock().unwrap().clone();
            for slot in &slots {
                if draw_effect_editor_window(ctx, slot) {
                    space_toggled = true;
                }
            }
        }
        space_toggled
    }

    /// Every channel with `show_editor` set gets its own real OS window
    /// this frame, via egui's multi-viewport support. Built-in modules
    /// render their own egui UI into it today; when CLAP/VST3 hosting
    /// lands, a plugin's own editor is the one thing that *can't* render
    /// through egui (it needs a raw platform window handle instead) — so
    /// giving every instrument its own window now keeps that transition
    /// from changing the UI's shape later.
    fn draw_instrument_windows(&mut self, ctx: &egui::Context) {
        let mut space_toggled = false;
        for channel in self.channels.iter_mut() {
            if !channel.show_editor {
                continue;
            }
            let slot_label = match &channel.slot {
                InstrumentSlot::Empty => "Empty".to_string(),
                InstrumentSlot::Clap(handle) => handle.display_name.clone(),
            };
            let viewport_id = instrument_viewport_id(channel.id);
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — {}", channel.name, slot_label))
                // Wide enough for the Additive Synth's three oscillator
                // columns (waveform-icon row + level knob each) to sit
                // side by side without the third one's icons clipping.
                .with_inner_size([460.0, 400.0]);

            let slot = &channel.slot;
            let track = &channel.track;
            let test_note_held = &mut channel.test_note_held;
            let mut close_requested = false;

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                egui::CentralPanel::default().show(ctx, |ui| match slot {
                    InstrumentSlot::Clap(handle) => {
                        draw_generic_instrument_panel(ui, handle, track, test_note_held);
                    }
                    InstrumentSlot::Empty => {
                        ui.weak("No instrument loaded.");
                    }
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window — the main window's own Space-bar
                // check never sees a key press that landed here.
                if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    space_toggled = true;
                }
            });

            if close_requested {
                channel.show_editor = false;
            }
        }
        if space_toggled {
            self.toggle_playback();
        }
    }

    /// For every MIDI clip currently open in its own piano-roll window,
    /// works out which *other* clips play in parallel with it — per the
    /// user's own rule: find this clip's first instance scanning channels
    /// top to bottom, find every other clip's first instance the same
    /// way, and keep the ones whose time window actually overlaps this
    /// clip's — and how far in time those other clips' notes need to
    /// shift to land in this clip's own local-beat coordinates. See
    /// `piano_roll::GhostClip`.
    fn compute_ghost_clips(&self) -> std::collections::HashMap<u64, Vec<piano_roll::GhostClip>> {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let mut result = std::collections::HashMap::new();
        for clip in &self.midi_library {
            if !clip.show_piano_roll {
                continue;
            }
            let Some(our) = first_instance_of(&self.channels, clip.id) else { continue };
            let our_anchor = our.start_beat - our.trim_start;
            let our_window = (our.start_beat, our.start_beat + our.effective_length(&self.midi_library, beats_per_bar));

            let mut ghosts = Vec::new();
            for other in &self.midi_library {
                if other.id == clip.id {
                    continue;
                }
                let Some(other_inst) = first_instance_of(&self.channels, other.id) else { continue };
                let other_window = (other_inst.start_beat, other_inst.start_beat + other_inst.effective_length(&self.midi_library, beats_per_bar));
                let overlaps = other_window.0 < our_window.1 && our_window.0 < other_window.1;
                if !overlaps {
                    continue;
                }
                let other_anchor = other_inst.start_beat - other_inst.trim_start;
                ghosts.push(piano_roll::GhostClip { notes: other.notes.clone(), transpose_beats: other_anchor - our_anchor });
            }
            if !ghosts.is_empty() {
                result.insert(clip.id, ghosts);
            }
        }
        result
    }

    /// Same pattern as `draw_instrument_windows`: every channel with
    /// `show_piano_roll` set gets its own OS window this frame. A clip
    /// isn't bound to any one channel any more, so its "active note"
    /// highlighting lights up a note if *any* channel currently placing
    /// an instance of this clip has that note sounding.
    fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let time_sig_num = self.time_sig_num;
        let channels = &self.channels;
        let ghost_map = self.compute_ghost_clips();
        let mut space_toggled = false;
        for clip in self.midi_library.iter_mut() {
            if !clip.show_piano_roll {
                continue;
            }
            let midi_id = clip.id;
            let viewport_id = piano_roll_viewport_id(clip.id);
            let builder = egui::ViewportBuilder::default().with_title(format!("MIDI — {}", clip.name)).with_inner_size([700.0, 520.0]);

            let mut close_requested = false;
            let ghosts = ghost_map.get(&midi_id).cloned().unwrap_or_default();

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                // Keep redrawing while open so notes lighting up from
                // live playback/MIDI input show up promptly.
                ctx.request_repaint();
                egui::CentralPanel::default().show(ctx, |ui| {
                    piano_roll::draw_panel(ui, clip, time_sig_num, &ghosts, |note| {
                        channels.iter().any(|c| c.midi_instances.iter().any(|inst| inst.midi_id == midi_id) && c.track.is_note_active(note))
                    });
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window — the main window's own Space-bar
                // check never sees a key press that landed here.
                if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    space_toggled = true;
                }
            });

            if close_requested {
                clip.show_piano_roll = false;
            }
        }
        if space_toggled {
            self.toggle_playback();
        }
    }

    /// Draws the New/Open folder-picker window, if one is active. Unlike
    /// the instrument/piano-roll windows, this one does *not* close when
    /// the main window regains focus — it behaves like a modal dialog you
    /// explicitly confirm or cancel, not a transient view.
    fn draw_folder_picker_window(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.folder_picker else { return };
        let mode = picker.mode;
        let title = match mode {
            PickerMode::New => "New Project — Choose an Empty Folder",
            PickerMode::Open => "Open Project — Choose a Project Folder",
        };
        let confirm_label = match mode {
            PickerMode::New => "Use This Folder",
            PickerMode::Open => "Open This Folder",
        };
        let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([440.0, 400.0]);
        let viewport_id = egui::ViewportId::from_hash_of("folder_picker");

        let mut action: Option<PickerAction> = None;

        ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                        if let Some(parent) = picker.current_dir.parent() {
                            picker.current_dir = parent.to_path_buf();
                        }
                    }
                    ui.add(egui::Label::new(picker.current_dir.display().to_string()).truncate());
                });
                ui.separator();

                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    if let Ok(read_dir) = std::fs::read_dir(&picker.current_dir) {
                        let mut dirs: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                        dirs.sort();
                        for d in dirs {
                            let name = d.file_name().unwrap_or_default().to_string_lossy().to_string();
                            let is_project = d.join("project.json").exists();
                            let label = if is_project { format!("📁 {name}  (project)") } else { format!("📁 {name}") };
                            if ui.selectable_label(false, label).clicked() {
                                picker.current_dir = d;
                            }
                        }
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("New folder:");
                    ui.text_edit_singleline(&mut picker.new_folder_name);
                    if ui.button("Create").clicked() && !picker.new_folder_name.trim().is_empty() {
                        let new_dir = picker.current_dir.join(picker.new_folder_name.trim());
                        if std::fs::create_dir_all(&new_dir).is_ok() {
                            picker.current_dir = new_dir;
                            picker.new_folder_name.clear();
                        }
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(confirm_label).clicked() {
                        action = Some(PickerAction::Confirm(picker.current_dir.clone()));
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(PickerAction::Cancel);
                    }
                });
            });
            if ctx.input(|i| i.viewport().close_requested()) {
                action = Some(PickerAction::Cancel);
            }
        });

        match action {
            Some(PickerAction::Confirm(dir)) => {
                self.folder_picker = None;
                let result = match mode {
                    PickerMode::New => self.start_new_project(dir),
                    PickerMode::Open => self.open_project(dir),
                };
                self.status_message = match result {
                    Ok(()) => Some("Project ready.".to_string()),
                    Err(e) => Some(e),
                };
            }
            Some(PickerAction::Cancel) => {
                self.folder_picker = None;
            }
            None => {}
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

/// One draggable plugin row — shared by the Plugins tab's fixed system-path
/// list and the Instruments tab's browsable-anywhere list, so both look
/// and behave identically regardless of format or where it came from.
/// One row in the Insts or Effects tab (or the effect chain's own "+"
/// picker): draggable everywhere, and clickable — the caller decides what
/// a click means (add a channel for an instrument, add to the current
/// chain for an effect) since that differs by which tab it's in. Returns
/// whether it was clicked this frame.
fn plugin_row_ui(ui: &mut egui::Ui, plugin: &AnyPluginInfo, dragging: &mut Option<DragPayload>) -> bool {
    let icon = if plugin.is_instrument() { "🎛" } else { "🔌" };
    let label = truncate_label(plugin.name(), 24);
    let response = ui.add(egui::Label::new(format!("{icon} {label}")).sense(egui::Sense::click_and_drag())).on_hover_text(plugin.hover_text());
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
    response.clicked()
}

/// Reserves the same width as a channel row's knob + name + mute columns,
/// without drawing anything. Used by the ruler row so its timeline area
/// starts at the exact same x as every channel row's timeline lane.
/// `height` must match the row's actual height (`RULER_HEIGHT` here, not
/// `KNOB_SIZE`) — sizing these to the wrong height was exactly what made
/// the ruler row silently taller than the mixer's matching spacer row,
/// throwing every row below it out of alignment by the difference.
fn row_prefix_spacer(ui: &mut egui::Ui, height: f32) {
    ui.allocate_exact_size(egui::vec2(KNOB_SIZE, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(NAME_COL_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, height), egui::Sense::hover());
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

/// A horizontally zoomable/scrollable window onto a beat timeline: maps
/// beats to x pixels within a rect given how many beats are currently
/// visible and how far scrolled in. Shared by the channel lanes/ruler and
/// the piano roll so zoom and pan behave identically in both.
#[derive(Clone, Copy)]
pub(crate) struct TimelineView {
    visible_beats: f32,
    scroll_beats: f32,
}

impl TimelineView {
    pub(crate) fn new(visible_bars: f32, scroll_beats: f32, beats_per_bar: f32) -> Self {
        Self { visible_beats: (visible_bars * beats_per_bar).max(0.01), scroll_beats }
    }
    pub(crate) fn beat_to_x(&self, rect: egui::Rect, beat: f32) -> f32 {
        rect.left() + (beat - self.scroll_beats) / self.visible_beats * rect.width()
    }
    pub(crate) fn x_to_beat(&self, rect: egui::Rect, x: f32) -> f32 {
        (self.scroll_beats + (x - rect.left()) / rect.width().max(1.0) * self.visible_beats).max(0.0)
    }
    /// How many beats one pixel-width's worth of drag delta corresponds
    /// to, at the current zoom level.
    pub(crate) fn visible_beats(&self) -> f32 {
        self.visible_beats
    }
}

/// Applies a Ctrl+scroll zoom gesture to `(visible_bars, scroll_beats)` if
/// the pointer is hovering `area` — consuming the scroll delta so whatever
/// `ScrollArea` contains `area` doesn't also treat it as a vertical
/// scroll. Zooms around the beat currently under the pointer, so that beat
/// stays fixed on screen rather than the view recentering underneath you.
pub(crate) fn apply_timeline_zoom(
    ctx: &egui::Context,
    area: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    min_bars: f32,
    visible_bars: &mut f32,
    scroll_beats: &mut f32,
) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.modifiers.ctrl) {
        return;
    }
    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
    if scroll_y == 0.0 {
        return;
    }
    ctx.input_mut(|i| i.raw_scroll_delta.y = 0.0);

    let total_beats = total_bars * beats_per_bar;
    let old_visible_beats = (*visible_bars * beats_per_bar).max(0.01);
    let frac = ((pos.x - area.left()) / area.width().max(1.0)).clamp(0.0, 1.0);
    let anchor_beat = *scroll_beats + frac * old_visible_beats;

    let zoom_factor = (scroll_y * 0.003).exp();
    let new_visible_bars = (*visible_bars / zoom_factor).clamp(min_bars, total_bars);
    let new_visible_beats = new_visible_bars * beats_per_bar;
    *scroll_beats = (anchor_beat - frac * new_visible_beats).clamp(0.0, (total_beats - new_visible_beats).max(0.0));
    *visible_bars = new_visible_bars;
}

/// Middle-mouse-drag panning: while the pointer is over `area` and the
/// middle button is held, dragging scrolls the timeline horizontally —
/// the mouse becomes a "grab the timeline and pull" hand tool.
pub(crate) fn apply_timeline_pan(ctx: &egui::Context, area: egui::Rect, total_bars: f32, beats_per_bar: f32, visible_bars: f32, scroll_beats: &mut f32) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle)) {
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grab);
    let delta_x = ctx.input(|i| i.pointer.delta().x);
    if delta_x == 0.0 {
        return;
    }
    let total_beats = total_bars * beats_per_bar;
    let visible_beats = (visible_bars * beats_per_bar).max(0.01);
    let delta_beats = -delta_x / area.width().max(1.0) * visible_beats;
    *scroll_beats = (*scroll_beats + delta_beats).clamp(0.0, (total_beats - visible_beats).max(0.0));
}

/// Cheap pseudo-random noise in 0..1 from a single float seed — the
/// classic "sine-hash" trick, good enough for a flicker, no RNG crate
/// needed.
fn flame_noise(seed: f32) -> f32 {
    let x = seed.sin() * 43758.5453;
    x - x.floor()
}

/// Muted, "muddy" ember color for one flame blob — dull brown-orange at
/// its hottest (`t` near 0) fading to a dark brown-red (`t` near 1).
/// Deliberately capped well short of full brightness/saturation so it
/// reads as smoldering embers, not a vivid campfire.
fn flame_color(t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let hot = (200.0, 120.0, 45.0);
    let cool = (95.0, 40.0, 20.0);
    egui::Color32::from_rgb(
        (hot.0 + (cool.0 - hot.0) * t) as u8,
        (hot.1 + (cool.1 - hot.1) * t) as u8,
        (hot.2 + (cool.2 - hot.2) * t) as u8,
    )
}

/// A small 90s-demo-style fire glow behind the playhead: a few large,
/// soft-edged blobs stacked along its height. Neighboring blobs share a
/// small phase offset so they drift together rather than flickering
/// independently — bigger, muddier shapes that change slowly, rather
/// than a handful of small triangles sparkling on their own.
fn draw_fire(painter: &egui::Painter, rect: egui::Rect, x: f32, time: f64) {
    // Clipped to everything left of the line — an absolute guarantee (not
    // just careful geometry) that nothing ever renders to its right, so
    // the line itself stays perfectly crisp.
    let flame_rect = egui::Rect::from_min_max(rect.left_top(), egui::pos2(x, rect.bottom()));
    let painter = painter.with_clip_rect(flame_rect);

    const BLOBS: usize = 4;
    let blob_h = rect.height() / BLOBS as f32;
    let t = time as f32 * 0.17; // slow, coarse time evolution
    let max_width = (x - rect.left()).max(0.0);

    for i in 0..BLOBS {
        // A small phase offset between neighbors (1.3, not the ~11 a fully
        // independent sample would use) means adjacent blobs rise and
        // fall together — the visual "texture" of the fire is bigger.
        let seed = t + i as f32 * 1.3;
        let reach = flame_noise(seed);
        let width_n = flame_noise(seed * 0.9 + 4.0);
        let lean = flame_noise(seed * 0.7 + 9.0) * 4.0;

        let y0 = rect.top() + i as f32 * blob_h - blob_h * 0.2;
        let y1 = (y0 + blob_h * (1.3 + reach * 0.6)).min(rect.bottom());
        let width = (5.0 + width_n * 8.0).min(max_width);

        let color = flame_color(width_n);
        let alpha = (1.0 - i as f32 / BLOBS as f32 * 0.45) * 0.28;

        let blob_rect = egui::Rect::from_min_max(egui::pos2((x - width - lean).max(rect.left()), y0), egui::pos2(x, y1));
        painter.rect_filled(blob_rect, blob_h * 0.4, color.gamma_multiply(alpha));
    }
}

fn draw_playhead(painter: &egui::Painter, rect: egui::Rect, playhead_beats: f32, view: TimelineView, fire: bool, time: f64) {
    let x = view.beat_to_x(rect, playhead_beats);
    if fire {
        draw_fire(painter, rect, x, time);
    }
    painter.line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        egui::Stroke::new(2.0_f32, theme::palette().playhead),
    );
}

/// The ruler above the channel rows: bar numbers plus the playhead. Click
/// or drag to seek.
fn draw_ruler(ui: &mut egui::Ui, rect: egui::Rect, time_sig_num: u32, view: TimelineView, playhead_beats: f32, playing: bool, visuals: &egui::Visuals) -> Option<f32> {
    let response = ui.interact(rect, ui.id().with("ruler"), egui::Sense::click_and_drag());
    let mut seek_to = None;
    if response.clicked() || response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            seek_to = Some(view.x_to_beat(rect, pos.x));
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    for bar in 0..=audio::TIMELINE_BARS {
        let beat = (bar * beats_per_bar) as f32;
        let x = view.beat_to_x(rect, beat);
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0_f32, visuals.text_color()));
        if bar < audio::TIMELINE_BARS {
            painter.text(
                egui::pos2(x + 3.0, rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{}", bar + 1),
                egui::FontId::proportional(10.0),
                visuals.text_color(),
            );
        }
    }
    let time = ui.input(|i| i.time);
    draw_playhead(&painter, rect, playhead_beats, view, playing, time);
    seek_to
}

/// Exact param names the two bundled plugins (and, at this host's own
/// choice, any other CLAP instrument that happens to match) expose for
/// their ADSR — in this order. A plugin whose params include all six of
/// these by exact name gets the nicer 4-knob-plus-tension-pair layout
/// (see `instrument::adsr_controls_ui`, which this mirrors) instead of
/// plain sliders for that part of its control list. This is purely an
/// opt-in convenience this host applies by name-matching — not a CLAP
/// convention of any kind — so a third-party plugin using different
/// names just gets sliders for everything, same as before.
const ADSR_PARAM_NAMES: [&str; 7] = ["Attack", "Attack Tension", "Decay", "Decay Tension", "Sustain", "Release", "Release Tension"];
/// Root note every bundled instrument plugin uses for its "Test Note"
/// button — C5, the same "C4 = middle C = 60" convention the old
/// hardcoded Sampler used.
const TEST_NOTE: u8 = 72;

/// The generic instrument-editor panel: works identically for the
/// bundled Sampler/Additive Synth and any other CLAP instrument plugin —
/// there's no more special-cased per-instrument GUI code anywhere in this
/// app. A press-and-hold Test Note button (works for any instrument via
/// plain note-on/off), the loaded sample's file name if the plugin has
/// one, the ADSR knob cluster if the plugin's params match
/// `ADSR_PARAM_NAMES`, and a plain slider for every other param.
fn draw_generic_instrument_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<audio::TrackHandle>, test_note_held: &mut bool) {
    ui.horizontal(|ui| {
        if let Some(name) = handle.sample_path.lock().unwrap().as_ref().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())) {
            ui.label(format!("Sample: {name}"));
        }
        let test_btn = ui.button("Test Note (hold)");
        if test_btn.is_pointer_button_down_on() {
            if !*test_note_held {
                track.note_on(TEST_NOTE, 100);
                *test_note_held = true;
            }
        } else if *test_note_held {
            track.note_off(TEST_NOTE);
            *test_note_held = false;
        }
    });
    ui.separator();

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES.iter().map(|want| handle.controls.iter().position(|c| c.name == *want)).collect();
    // Same opt-in-by-name-match idea as the ADSR cluster: the bundled
    // Additive Synth's "Osc N Waveform"/"Osc N Level" pairs (N = 1, 2, 3)
    // get the waveform-icon-picker-plus-level-knob layout; any other
    // plugin's params just fall through to plain sliders below.
    let osc_indices: Vec<(usize, usize)> = (1..=3u32)
        .filter_map(|n| {
            let wf = handle.controls.iter().position(|c| c.name == format!("Osc {n} Waveform"))?;
            let lvl = handle.controls.iter().position(|c| c.name == format!("Osc {n} Level"))?;
            Some((wf, lvl))
        })
        .collect();
    let osc_flat_indices: Vec<usize> = osc_indices.iter().flat_map(|&(a, b)| [a, b]).collect();
    let salt = Arc::as_ptr(handle) as usize;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if !osc_indices.is_empty() {
            ui.horizontal(|ui| {
                for (osc_num, &(wf_idx, lvl_idx)) in osc_indices.iter().enumerate() {
                    draw_osc_control(ui, osc_num + 1, salt, &handle.controls[wf_idx], &handle.controls[lvl_idx]);
                }
            });
            ui.separator();
        }
        if let Some(indices) = &adsr_indices {
            draw_adsr_knob_cluster(ui, handle, indices, salt);
            ui.separator();
        }
        for (i, control) in handle.controls.iter().enumerate() {
            if adsr_indices.as_ref().is_some_and(|idx| idx.contains(&i)) || osc_flat_indices.contains(&i) {
                continue; // already drawn above
            }
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(&control.name).truncate());
                let mut value = control.value.get();
                if ui.add(egui::Slider::new(&mut value, control.min..=control.max)).changed() {
                    control.value.set(value);
                }
            });
        }
    });
}

/// The four waveform shapes the bundled Additive Synth's oscillators
/// support, matching `Waveform::to_u8`'s numbering exactly (0 = Saw,
/// 1 = Sine, 2 = Pyramid, 3 = Block).
const WAVEFORM_ICONS: [(&str, u8); 4] = [("Saw", 0), ("Sine", 1), ("Pyramid", 2), ("Block", 3)];

/// One cycle of `waveform`'s shape at `phase` (0..1), scaled -1..1 — just
/// enough to draw a recognizable icon, not an actual oscillator (the real
/// one runs in the plugin's own C code).
fn waveform_shape(waveform: u8, phase: f32) -> f32 {
    match waveform {
        0 => 2.0 * phase - 1.0,
        1 => (phase * std::f32::consts::TAU).sin(),
        2 => {
            if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            }
        }
        _ => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
    }
}

/// One waveform-shape icon button: a small hand-drawn plot of the shape,
/// highlighted when it's the currently selected one. Click to select.
fn waveform_icon_button(ui: &mut egui::Ui, waveform: u8, selected: bool) -> egui::Response {
    let size = egui::vec2(24.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected { visuals.selection.bg_fill } else { visuals.extreme_bg_color };
    let stroke_color = if selected {
        visuals.selection.stroke.color
    } else if response.hovered() {
        visuals.widgets.hovered.fg_stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    let n = 20;
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let x = i as f32 / n as f32;
            let y = waveform_shape(waveform, x);
            egui::pos2(rect.left() + 3.0 + x * (rect.width() - 6.0), rect.center().y - y * (rect.height() * 0.35))
        })
        .collect();
    painter.add(egui::Shape::line(pts, egui::Stroke::new(1.3_f32, stroke_color)));
    response
}

/// One oscillator's controls: its waveform-icon picker plus a Level knob
/// underneath, the same pairing (and the same icon shapes) the old
/// hand-rolled Additive Synth panel used before it became a generic CLAP
/// plugin.
fn draw_osc_control(ui: &mut egui::Ui, osc_num: usize, salt: usize, waveform_control: &effects::EffectControl, level_control: &effects::EffectControl) {
    ui.vertical(|ui| {
        ui.label(format!("Osc {osc_num}"));
        let current_wf = waveform_control.value.get().round() as u8;
        ui.horizontal(|ui| {
            for (name, val) in WAVEFORM_ICONS {
                if waveform_icon_button(ui, val, current_wf == val).on_hover_text(name).clicked() {
                    waveform_control.value.set(val as f32);
                }
            }
        });
        let mut lvl = level_control.value.get();
        knob_ui(ui, egui::Id::new((salt, "osclvl", osc_num)), &mut lvl, level_control.min, level_control.max, KNOB_SIZE).on_hover_text("Level");
        level_control.value.set(lvl);
    });
}

/// Attack, Decay, Sustain, Release, each its own labeled knob — Attack,
/// Decay, and Release each carry a smaller "tension" knob nested right on
/// top of them (shaping that stage's curve), rather than the tension pair
/// sitting off to the side the way it used to. Sustain has no shape to
/// tension (it's a flat held level), so it stays a single plain knob.
/// Driven by whichever `EffectControl`s `indices` (into `handle.controls`,
/// in `ADSR_PARAM_NAMES` order) point at.
fn draw_adsr_knob_cluster(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, indices: &[usize], salt: usize) {
    let tension_size = KNOB_SIZE * 0.5;
    ui.horizontal(|ui| {
        nested_knob_control(
            ui,
            "Attack",
            (salt, "atk"),
            &handle.controls[indices[0]],
            "Attack Tension",
            (salt, "atten"),
            &handle.controls[indices[1]],
            tension_size,
        );
        nested_knob_control(
            ui,
            "Decay",
            (salt, "dec"),
            &handle.controls[indices[2]],
            "Decay Tension",
            (salt, "dten"),
            &handle.controls[indices[3]],
            tension_size,
        );
        labeled_knob_control(ui, "Sustain", (salt, "sus"), &handle.controls[indices[4]]);
        nested_knob_control(
            ui,
            "Release",
            (salt, "rel"),
            &handle.controls[indices[5]],
            "Release Tension",
            (salt, "rten"),
            &handle.controls[indices[6]],
            tension_size,
        );
    });
}

fn labeled_knob_control(ui: &mut egui::Ui, label: &str, salt: (usize, &str), control: &effects::EffectControl) {
    ui.vertical(|ui| {
        ui.label(label);
        let mut v = control.value.get();
        knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, KNOB_SIZE);
        control.value.set(v);
    });
}

/// A labeled outer knob with a smaller tension knob nested on top of it
/// (see `nested_knob_ui`) — the ADSR-stage-plus-curve-shape pairing this
/// app's plugins all share.
#[allow(clippy::too_many_arguments)]
fn nested_knob_control(
    ui: &mut egui::Ui,
    outer_label: &str,
    outer_salt: (usize, &str),
    outer_control: &effects::EffectControl,
    inner_label: &str,
    inner_salt: (usize, &str),
    inner_control: &effects::EffectControl,
    inner_size: f32,
) {
    ui.vertical(|ui| {
        ui.label(outer_label);
        let mut outer_v = outer_control.value.get();
        let mut inner_v = inner_control.value.get();
        let (outer_resp, inner_resp) = nested_knob_ui(
            ui,
            egui::Id::new(outer_salt),
            &mut outer_v,
            outer_control.min,
            outer_control.max,
            KNOB_SIZE,
            egui::Id::new(inner_salt),
            &mut inner_v,
            inner_control.min,
            inner_control.max,
            inner_size,
        );
        outer_resp.on_hover_text(outer_label);
        inner_resp.on_hover_text(inner_label);
        outer_control.value.set(outer_v);
        inner_control.value.set(inner_v);
    });
}

/// One effect slot's parameter-editor window: a slider per LADSPA control
/// port, reading/writing the same atomics the audio-thread processor
/// reads every block — no extra syncing needed. Closing the window clears
/// `show_editor` so it doesn't reopen itself next frame. Returns whether
/// Space was pressed in this window (see `draw_effect_windows`) — this
/// pop-out is its own OS window, so the main window's own Space-bar
/// check never sees a key press that landed here.
fn draw_effect_editor_window(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) -> bool {
    if !slot.show_editor.load(Ordering::Relaxed) {
        return false;
    }
    let viewport_id = effect_viewport_id(slot.id);
    let builder = egui::ViewportBuilder::default().with_title(slot.display_name.clone()).with_inner_size([300.0, 400.0]);
    let mut close_requested = false;
    let mut space_toggled = false;
    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if slot.controls.is_empty() {
                ui.weak("No adjustable parameters.");
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for control in &slot.controls {
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(&control.name).truncate());
                            let mut value = control.value.get();
                            if ui.add(egui::Slider::new(&mut value, control.min..=control.max)).changed() {
                                control.value.set(value);
                            }
                        });
                    }
                });
            }
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            space_toggled = true;
        }
    });
    if close_requested {
        slot.show_editor.store(false, Ordering::Relaxed);
    }
    space_toggled
}

/// Draws one effect chain (a channel's or Master's — the chain doesn't
/// distinguish) as a horizontal row of loaded slots plus a trailing
/// add-effect zone, up to `effects::MAX_CHAIN_LEN`. That zone is both a
/// drop target for a dragged effect plugin (highlights and accepts one
/// while `dragging_effect` is `Some`) and a real button — clicking it
/// opens a popup listing `available_effects` to pick from directly,
/// covering the no-plugin-browser-open case the "+" used to be blind to.
/// Bypass, remove, and open-editor all act directly on the shared
/// `Arc<EffectSlot>`s' atomics/mutex — no `&mut self` needed, so this
/// stays a free function. Returns the effect to add (dropped or picked),
/// if any — the caller instantiates it (needs `&mut self`).
fn draw_effect_chain_ui(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    dragging_effect: Option<&AnyPluginInfo>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    available_effects: &[AnyPluginInfo],
) -> Option<AnyPluginInfo> {
    let mut result = None;
    // The whole row — not just the small "+" square — accepts a dropped
    // effect, same forgiving, generous drop target a MIDI clip or sample
    // gets when dropped onto a channel's full-width lane, rather than
    // requiring a pixel-precise drop on one small icon.
    let row_rect = ui.available_rect_before_wrap();
    ui.horizontal(|ui| {
        let mut remove_idx: Option<usize> = None;
        {
            let slots = chain.slots.lock().unwrap();
            for (i, slot) in slots.iter().enumerate() {
                let bypassed = slot.bypassed.load(Ordering::Relaxed);
                egui::Frame::group(ui.style())
                    .fill(if bypassed { ui.visuals().faint_bg_color } else { ui.visuals().extreme_bg_color })
                    .show(ui, |ui| {
                        ui.set_width(88.0);
                        ui.vertical(|ui| {
                            let label = ui
                                .add(egui::Label::new(truncate_label(&slot.display_name, 13)).sense(egui::Sense::click()))
                                .on_hover_text(format!("{} — click to edit parameters", slot.display_name));
                            if label.clicked() {
                                slot.show_editor.store(true, Ordering::Relaxed);
                            }
                            ui.horizontal(|ui| {
                                if ui.small_button(if bypassed { "🔇" } else { "🔊" }).on_hover_text("Bypass").clicked() {
                                    slot.bypassed.store(!bypassed, Ordering::Relaxed);
                                }
                                if ui.small_button("✕").on_hover_text("Remove from chain").clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        });
                    });
            }
        }
        if let Some(idx) = remove_idx {
            chain.slots.lock().unwrap().remove(idx);
        }

        let can_add = chain.slots.lock().unwrap().len() < effects::MAX_CHAIN_LEN;
        if can_add {
            let (slot_rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 58.0), egui::Sense::click());
            let visuals = ui.visuals().clone();
            ui.painter().rect_stroke(slot_rect, 3.0, egui::Stroke::new(1.0_f32, visuals.weak_text_color()));
            ui.painter().text(slot_rect.center(), egui::Align2::CENTER_CENTER, "+", egui::FontId::proportional(16.0), visuals.weak_text_color());
            let popup_id = ui.make_persistent_id(("add_effect_popup", chain as *const effects::EffectChain as usize));
            if response.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup_id));
            }
            egui::popup_below_widget(ui, popup_id, &response, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                ui.set_min_width(160.0);
                if available_effects.is_empty() {
                    ui.weak("No effects found.");
                } else {
                    for plugin in available_effects {
                        if ui.button(plugin.name()).clicked() {
                            result = Some(plugin.clone());
                        }
                    }
                }
            });
        }
    });

    let can_add_drop = chain.slots.lock().unwrap().len() < effects::MAX_CHAIN_LEN;
    if can_add_drop {
        if let Some(dragged) = dragging_effect {
            if let Some(pos) = pointer_pos {
                if row_rect.contains(pos) {
                    ui.painter().rect_stroke(row_rect.shrink(2.0), 4.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                    if pointer_released {
                        result = Some(dragged.clone());
                    }
                }
            }
        }
    }
    result
}

/// The channel-name button's selected-highlight color, when it should
/// differ from the theme's default: the color of whichever library MIDI
/// clip appears most often among this channel's placed instances (ties
/// broken toward the instance encountered last) — so a channel playing
/// mostly one clip reads, at a glance, in that clip's own color. `None`
/// (falling back to the ordinary selection color) if the channel has no
/// MIDI instances at all.
fn channel_highlight_color(channel: &Channel, midi_library: &[piano_roll::MidiClip]) -> Option<egui::Color32> {
    let mut counts: Vec<(u64, usize)> = Vec::new();
    for inst in &channel.midi_instances {
        match counts.iter_mut().find(|(id, _)| *id == inst.midi_id) {
            Some(entry) => entry.1 += 1,
            None => counts.push((inst.midi_id, 1)),
        }
    }
    let (mode_id, _) = counts.into_iter().max_by_key(|&(_, count)| count)?;
    let name = &midi_library.iter().find(|c| c.id == mode_id)?.name;
    Some(name_color::color_for_name(name))
}

/// A channel row's timeline lane: a beat/bar grid with finer snap-grid
/// subdivisions, placed MIDI instances (colored and labeled by their
/// referenced library clip's name), and the playhead.
#[allow(clippy::too_many_arguments)]
fn draw_lane(
    painter: &egui::Painter,
    rect: egui::Rect,
    time_sig_num: u32,
    grid_division: u32,
    view: TimelineView,
    playhead_beats: f32,
    playing: bool,
    time: f64,
    midi_instances: &[MidiClipInstance],
    midi_library: &[piano_roll::MidiClip],
    visuals: &egui::Visuals,
) {
    let painter = painter.with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let total_lines = audio::TIMELINE_BARS * beats_per_bar;

    // Fine snap-grid subdivisions, drawn first (and fainter) so the beat
    // and bar lines drawn on top of them stay the visually dominant ones.
    if grid_division > 1 {
        let sub_color = visuals.widgets.noninteractive.bg_stroke.color.gamma_multiply(0.5);
        for beat in 0..total_lines {
            for sub in 1..grid_division {
                let beat_frac = beat as f32 + sub as f32 / grid_division as f32;
                let x = view.beat_to_x(rect, beat_frac);
                painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(0.5_f32, sub_color));
            }
        }
    }

    for beat in 0..=total_lines {
        let x = view.beat_to_x(rect, beat as f32);
        let is_bar = beat % beats_per_bar == 0;
        let (width, color) = if is_bar {
            (1.0_f32, visuals.weak_text_color())
        } else {
            (0.5_f32, visuals.widgets.noninteractive.bg_stroke.color)
        };
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(width, color));
    }

    for inst in midi_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(rect, inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32));
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let source_clip = midi_library.iter().find(|c| c.id == inst.midi_id);
        let name = source_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let fill = name_color::color_for_name(name);
        let clip_rect = egui::Rect::from_min_max(egui::pos2(x0, rect.top() + 2.0), egui::pos2(x1, rect.bottom() - 1.0));
        painter.rect_filled(clip_rect, 2.0, fill);
        // A looping clip stretched past one cycle: mark each repeat
        // boundary so it's visually obvious the block is a repeated
        // motif, not one long hand-drawn pattern.
        if let Some(clip) = source_clip {
            if clip.loop_point > 0.0 {
                let mut cycle_beat = inst.start_beat + clip.loop_point;
                while cycle_beat < inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32) {
                    let x = view.beat_to_x(rect, cycle_beat);
                    if x > x0 && x < x1 {
                        painter.line_segment(
                            [egui::pos2(x, clip_rect.top()), egui::pos2(x, clip_rect.bottom())],
                            egui::Stroke::new(1.0_f32, theme::palette().loop_point),
                        );
                    }
                    cycle_beat += clip.loop_point;
                }
            }
        }
        // A miniature piano-roll silhouette: every note actually playing
        // in this instance's window (already resolved to absolute song
        // beats, loop-tiling included, by the same `instance_notes` the
        // audio engine itself plays back), pitch mapped to *this clip's
        // own* lowest..highest range rather than the full MIDI range —
        // so the shape reads as "this melody's contour", not a speck near
        // the bottom of a 0..127 scale. Skipped on slivers too thin for
        // it to read as anything but noise.
        if clip_rect.width() > 10.0 {
            let notes = instance_notes(inst, midi_library, beats_per_bar as f32);
            if let (Some(min_note), Some(max_note)) = (notes.iter().map(|n| n.note).min(), notes.iter().map(|n| n.note).max()) {
                let note_span = (max_note as i32 - min_note as i32).max(1) as f32;
                let pad = 3.0_f32;
                let top = clip_rect.top() + pad;
                let bottom = clip_rect.bottom() - pad;
                let usable_height = (bottom - top).max(1.0);
                let note_color = egui::Color32::from_white_alpha(190);
                for note in &notes {
                    let nx0 = view.beat_to_x(rect, note.start_beat).max(clip_rect.left());
                    let nx1 = view.beat_to_x(rect, note.start_beat + note.length_beats).min(clip_rect.right());
                    if nx1 <= clip_rect.left() || nx0 >= clip_rect.right() {
                        continue;
                    }
                    let t = (note.note as i32 - min_note as i32) as f32 / note_span;
                    let y = bottom - t * usable_height;
                    let note_rect = egui::Rect::from_min_max(egui::pos2(nx0, y - 0.8), egui::pos2(nx1.max(nx0 + 1.0), y + 0.8));
                    painter.rect_filled(note_rect, 0.5, note_color);
                }
            }
        }

        if clip_rect.width() > 24.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    draw_playhead(&painter, rect, playhead_beats, view, playing, time);
}

/// A hand-drawn knob widget. Drag or scroll to adjust; double-click to type
/// an exact value in `min..=max`. `size` is the knob's diameter in points —
/// pass `KNOB_SIZE` for a normal knob, smaller for a compact secondary one.
pub(crate) fn knob_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, min: f32, max: f32, size: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    knob_at_rect(ui, rect, id, value, min, max)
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
    inner_id: egui::Id,
    inner_value: &mut f32,
    inner_min: f32,
    inner_max: f32,
    inner_size: f32,
) -> (egui::Response, egui::Response) {
    let (outer_rect, _) = ui.allocate_exact_size(egui::vec2(outer_size, outer_size), egui::Sense::hover());
    let outer_response = knob_at_rect(ui, outer_rect, outer_id, outer_value, outer_min, outer_max);
    let inner_rect = egui::Rect::from_center_size(outer_rect.center(), egui::vec2(inner_size, inner_size));
    let inner_response = knob_at_rect(ui, inner_rect, inner_id, inner_value, inner_min, inner_max);
    (outer_response, inner_response)
}

/// The interactive/drawing guts of a knob at an already-allocated `rect`
/// — separated from `knob_ui` so `nested_knob_ui` can place two of these
/// at different sizes around the same center without a layout slot each.
fn knob_at_rect(ui: &mut egui::Ui, rect: egui::Rect, id: egui::Id, value: &mut f32, min: f32, max: f32) -> egui::Response {
    let mut response = ui.interact(rect, id, egui::Sense::click_and_drag());

    if response.dragged() {
        let delta = -response.drag_delta().y;
        *value = (*value + delta * 0.6 * (max - min) / 100.0).clamp(min, max);
        response.mark_changed();
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1 * (max - min) / 100.0).clamp(min, max);
            response.mark_changed();
        }
    }

    // Small ranges (e.g. -1..1 tension, 0..1 sustain) need decimal
    // precision to be readable/typeable; wide ranges (ms, 0..100) don't.
    let decimals = if (max - min) <= 2.0 { 2 } else { 0 };

    let editing_id = id.with("editing");
    let buf_id = id.with("buf");
    let just_opened = response.double_clicked();
    if just_opened {
        ui.memory_mut(|m| {
            m.data.insert_temp(editing_id, true);
            m.data.insert_temp(buf_id, format!("{:.*}", decimals, *value));
        });
    }

    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id).unwrap_or(false));
    if editing {
        let mut buf: String = ui.memory(|m| m.data.get_temp(buf_id).unwrap_or_default());
        let mut close_editing = false;
        egui::Area::new(id.with("edit_area"))
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, 2.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let text_response = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(40.0));
                    if just_opened {
                        text_response.request_focus();
                    }
                    let confirmed = text_response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if confirmed {
                        if let Ok(v) = buf.trim().parse::<f32>() {
                            *value = v.clamp(min, max);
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

    painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, color));

    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let start_angle = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let angle = start_angle + t * sweep;
    let dir = egui::vec2(angle.cos(), angle.sin());
    painter.line_segment([center, center + dir * radius * 0.85], egui::Stroke::new(2.0_f32, color));

    response
}

/// How a mixer strip's routing endpoint paints itself — its interactive
/// behavior (drag-to-adjust, cable-pull, drop target) never changes, only
/// what it looks like at rest, so the mixer reads at a glance without
/// needing to select anything:
/// - `Knob`: this strip currently receives at least one connection (from
///   anyone, not just the selected channel) — shown as the usual
///   ring-and-needle knob bound to its input-gain trim.
/// - `WhiteDot`: this is the *selected* channel's own endpoint, and it
///   currently has at least one outgoing connection — a solid dot, a
///   cable plugged into this jack.
/// - `EmptyCircle`: nothing routes through here right now — a hollow
///   ring, an open jack waiting for a cable.
#[derive(Clone, Copy, PartialEq)]
enum EndpointVisual {
    Knob,
    WhiteDot,
    EmptyCircle,
}

/// A mixer strip's routing endpoint — see `EndpointVisual` for what it
/// looks like; always the same widget underneath; bound to `value` (this
/// strip's own input-gain trim, meaningful whenever it's actually
/// receiving, but stored/adjustable regardless).
///
/// Doubles as where a routing "cable" is pulled from or dropped onto: a
/// drag that stays within `CABLE_PULL_RADIUS` of the knob adjusts
/// `value` like a normal knob; drag farther and (if `allow_cable_pull`)
/// it's reinterpreted as pulling a cable out instead, leaving `value` at
/// whatever it was the moment that threshold was crossed.
/// `already_pulling` makes that decision *sticky* for the rest of one
/// continuous drag — passed in by the caller, which tracks it via
/// `self.dragging` — so the cable can't flicker back into a value tweak
/// if the pointer happens to drift back within the radius.
/// `allow_cable_pull` is false for Master, which is a valid destination
/// but never a drag source. Returns `(rect, pulling_cable)`.
fn routing_endpoint_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut f32, already_pulling: bool, allow_cable_pull: bool, visual: EndpointVisual) -> (egui::Rect, bool) {
    const CABLE_PULL_RADIUS: f32 = 16.0;
    let size = KNOB_SIZE * 0.5;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());

    let mut pulling_cable = allow_cable_pull && already_pulling;
    if response.dragged() {
        if allow_cable_pull && !pulling_cable {
            if let (Some(press), Some(cur)) = ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos())) {
                pulling_cable = press.distance(cur) > CABLE_PULL_RADIUS;
            }
        }
        if !pulling_cable {
            let delta = -response.drag_delta().y;
            *value = (*value + delta * 0.6).clamp(0.0, 100.0);
        }
    }
    if !pulling_cable && response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll * 0.1).clamp(0.0, 100.0);
        }
    }

    let painter = ui.painter();
    let center = rect.center();
    let radius = rect.width() / 2.0 - 1.0;
    let color = if pulling_cable || response.dragged() {
        ui.visuals().widgets.active.fg_stroke.color
    } else if response.hovered() {
        ui.visuals().widgets.hovered.fg_stroke.color
    } else {
        ui.visuals().widgets.inactive.fg_stroke.color
    };
    match visual {
        EndpointVisual::Knob => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
            let t = (*value / 100.0).clamp(0.0, 1.0);
            let start_angle = std::f32::consts::PI * 0.75;
            let sweep = std::f32::consts::PI * 1.5;
            let angle = start_angle + t * sweep;
            let dir = egui::vec2(angle.cos(), angle.sin());
            painter.line_segment([center, center + dir * radius * 0.85], egui::Stroke::new(1.5_f32, color));
        }
        EndpointVisual::WhiteDot => {
            painter.circle_filled(center, radius, egui::Color32::WHITE);
            painter.circle_stroke(center, radius, egui::Stroke::new(1.0_f32, egui::Color32::from_black_alpha(120)));
        }
        EndpointVisual::EmptyCircle => {
            painter.circle_stroke(center, radius, egui::Stroke::new(1.2_f32, color));
        }
    }

    (rect, pulling_cable)
}

/// The four control points of a routing "cable"'s sagging curve between
/// two endpoints — shared by `draw_rope` (rendering) and
/// `point_near_rope` (right-click hit-testing) so both always agree on
/// exactly the same shape.
///
/// The sag is stylized rather than physical: instead of hanging straight
/// down under gravity, it bulges sideways — positive pulls the belly to
/// the right, matching the "gravity pulls it to the right" brief
/// literally rather than simulating real gravity. `pluck_offset` (an
/// extra, animated sideways displacement driven by `MinimalDawApp`'s
/// spring state) adds on top of that static sag so grabbing the rope
/// visibly deforms it.
fn rope_bezier(from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> [egui::Pos2; 4] {
    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    let belly_x = (from.x + to.x) * 0.5 + static_sag + pluck_offset;
    let belly_y = (from.y + to.y) * 0.5;
    let belly = egui::pos2(belly_x, belly_y);
    // Control points pull the curve toward the belly near its middle
    // while staying anchored (no sideways pull) at the ends, so the rope
    // reads as slack in the middle, taut at the endpoints.
    let c1 = egui::pos2(from.x + (belly.x - from.x) * 0.6, from.y + span * 0.33);
    let c2 = egui::pos2(to.x + (belly.x - to.x) * 0.6, from.y + span * 0.67);
    [from, c1, c2, to]
}

fn sample_cubic_bezier(pts: [egui::Pos2; 4], segments: usize) -> Vec<egui::Pos2> {
    (0..=segments)
        .map(|i| {
            let t = i as f32 / segments as f32;
            let mt = 1.0 - t;
            let p = pts[0].to_vec2() * (mt * mt * mt) + pts[1].to_vec2() * (3.0 * mt * mt * t) + pts[2].to_vec2() * (3.0 * mt * t * t) + pts[3].to_vec2() * (t * t * t);
            p.to_pos2()
        })
        .collect()
}

fn distance_point_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Whether `pos` (a click position) is close enough to the rope drawn
/// between `from` and `to` to count as clicking the rope itself — used
/// for right-click-to-remove. Samples the same curve `draw_rope` renders
/// and checks distance to the nearest sampled segment.
fn point_near_rope(pos: egui::Pos2, from: egui::Pos2, to: egui::Pos2, pluck_offset: f32) -> bool {
    const HIT_THRESHOLD: f32 = 8.0;
    let points = sample_cubic_bezier(rope_bezier(from, to, pluck_offset), 24);
    points.windows(2).any(|w| distance_point_to_segment(pos, w[0], w[1]) <= HIT_THRESHOLD)
}

/// Draws a "cable" between two routing endpoints on an unclipped
/// foreground layer (so it can cross the mixer's ScrollArea boundary and
/// bulge past the panel's own edge), and returns the screen position of
/// its belly (the point a click-and-drag "pluck" handle should sit at).
/// Rendered as a true cubic Bezier `Shape` — egui tessellates that into
/// its own smooth curve — rather than a hand-sampled polyline; an
/// earlier version added a small per-segment sine wobble for a
/// "hand-drawn" look, but it read as jittery rather than rope-like, so
/// the curve is now left clean.
fn draw_rope(painter: &egui::Painter, from: egui::Pos2, to: egui::Pos2, color: egui::Color32, pluck_offset: f32) -> egui::Pos2 {
    let pts = rope_bezier(from, to, pluck_offset);
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(pts, false, egui::Color32::TRANSPARENT, egui::Stroke::new(2.5_f32, color)));

    // A small "plug" nub at each end so the rope reads as plugged into
    // the knob rather than just stopping near it — small enough not to
    // cover the knob's own ring/needle underneath.
    painter.circle_filled(from, KNOB_SIZE * 0.12, egui::Color32::WHITE);
    painter.circle_filled(to, KNOB_SIZE * 0.12, egui::Color32::WHITE);

    let span = to.y - from.y;
    let static_sag = (span.abs() * 0.28).clamp(14.0, 50.0);
    egui::pos2((from.x + to.x) * 0.5 + static_sag + pluck_offset, (from.y + to.y) * 0.5)
}

impl eframe::App for MinimalDawApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(audio) = &self.audio {
            audio.set_tempo(self.tempo_bpm);
            audio.set_time_sig_num(self.time_sig_num);
            audio.set_master_volume(self.master_volume);
            audio.set_master_pan(self.master_pan);
            audio.set_master_input_gain(self.master_input_gain);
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
            for channel in &mut self.channels {
                channel.show_editor = false;
            }
            for clip in &mut self.midi_library {
                clip.show_piano_roll = false;
            }
        }
        self.main_window_was_focused = main_focused_now;

        let pointer_released = ctx.input(|i| i.pointer.any_released());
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

        let top_bar_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin { left: 10.0, right: 10.0, top: 10.0, bottom: 8.0 });
        egui::TopBottomPanel::top("top_bar").frame(top_bar_frame).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("New").on_hover_text("Start a new project in an empty folder").clicked() {
                    self.folder_picker = Some(FolderPicker {
                        mode: PickerMode::New,
                        current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        new_folder_name: String::new(),
                    });
                }
                if ui.button("Open").on_hover_text("Open a project folder").clicked() {
                    self.folder_picker = Some(FolderPicker {
                        mode: PickerMode::Open,
                        current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                        new_folder_name: String::new(),
                    });
                }
                if ui.button("Save").on_hover_text("Save the project").clicked() {
                    if self.project_dir.is_some() {
                        self.status_message = match self.save_project() {
                            Ok(()) => Some("Project saved.".to_string()),
                            Err(e) => Some(format!("Save failed: {e}")),
                        };
                    } else {
                        self.folder_picker = Some(FolderPicker {
                            mode: PickerMode::New,
                            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                            new_folder_name: String::new(),
                        });
                    }
                }

                ui.separator();

                // App-level undo/redo (channel/instrument/MIDI-clip
                // structural actions — see `AppSnapshot`). Ctrl+Z / Ctrl+Y
                // do the same thing; each open piano roll has its own,
                // separate undo history for note edits.
                ui.add_enabled_ui(!self.app_undo_stack.is_empty(), |ui| {
                    if ui.button("↶").on_hover_text("Undo (Ctrl+Z)").clicked() {
                        self.undo();
                    }
                });
                ui.add_enabled_ui(!self.app_redo_stack.is_empty(), |ui| {
                    if ui.button("↷").on_hover_text("Redo (Ctrl+Y)").clicked() {
                        self.redo();
                    }
                });

                ui.separator();

                // One play/stop toggle rather than separate play/pause and
                // stop buttons — there's no pause state, so showing both
                // never made sense. Space bar does the same thing, except
                // while some other widget (a text field, a rename) wants
                // the keyboard.
                let space_toggled = !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space));
                let icon = if self.playing { "⏹" } else { "▶" };
                let hover = if self.playing { "Stop (Space)" } else { "Play (Space)" };
                if ui.button(icon).on_hover_text(hover).clicked() || space_toggled {
                    self.toggle_playback();
                }
                let record_button = egui::Button::new("⏺").fill(if self.recording {
                    theme::palette().record_active
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                });
                if ui
                    .add(record_button)
                    .on_hover_text("Recording not implemented yet")
                    .clicked()
                {
                    self.recording = !self.recording;
                }

                ui.separator();

                ui.label("Tempo");
                ui.add(egui::DragValue::new(&mut self.tempo_bpm).speed(0.5).range(20.0..=300.0).suffix(" BPM"));

                ui.separator();

                ui.label("Time Sig");
                let time_sig_label = format!("{}/{}", self.time_sig_num, self.time_sig_den);
                egui::ComboBox::from_id_salt("time_sig_combo").width(42.0).selected_text(time_sig_label).show_ui(ui, |ui| {
                    for (num, den) in TIME_SIG_PRESETS {
                        let is_selected = self.time_sig_num == num && self.time_sig_den == den;
                        if ui.selectable_label(is_selected, format!("{num}/{den}")).clicked() {
                            self.time_sig_num = num;
                            self.time_sig_den = den;
                        }
                    }
                });

                ui.separator();

                ui.label("Grid");
                egui::ComboBox::from_id_salt("grid_division_combo")
                    .width(42.0)
                    .selected_text(grid_option_label(self.grid_division))
                    .show_ui(ui, |ui| {
                        for division in GRID_OPTIONS {
                            ui.selectable_value(&mut self.grid_division, division, grid_option_label(division));
                        }
                    });
                ui.toggle_value(&mut self.snap_enabled, "Snap").on_hover_text("Snap new clips to the grid");

                ui.separator();

                // Lets a plugin-heavy chain (or just a slower machine) get
                // more headroom per callback — cpal rebuilds the whole
                // stream on change, but every track/effect/transport Arc
                // carries straight over untouched, so nothing resets.
                ui.label("Buffer").on_hover_text("Audio callback size — raise this if plugins cause crackling/underruns");
                let buffer_label = match self.buffer_size_frames {
                    Some(n) => format!("{n}"),
                    // "Default" was requested — show the size it actually
                    // resolved to (measured from the running stream) once
                    // known, rather than the meaningless word "Default".
                    None => match self.audio.as_ref().and_then(|a| a.observed_buffer_frames()) {
                        Some(n) => format!("{n} (Default)"),
                        None => "Default".to_string(),
                    },
                };
                egui::ComboBox::from_id_salt("buffer_size_combo").width(64.0).selected_text(buffer_label).show_ui(ui, |ui| {
                    for option in BUFFER_SIZE_OPTIONS {
                        let label = match option {
                            Some(n) => format!("{n}"),
                            None => "Default".to_string(),
                        };
                        if ui.selectable_label(self.buffer_size_frames == option, label).clicked() && self.buffer_size_frames != option {
                            if let Some(audio) = &mut self.audio {
                                match audio.set_buffer_size(option) {
                                    Ok(()) => {
                                        self.buffer_size_frames = audio.buffer_size_frames;
                                        self.status_message = None;
                                    }
                                    Err(e) => self.status_message = Some(format!("Failed to change buffer size: {e}")),
                                }
                            }
                        }
                    }
                });

                ui.separator();

                ui.label("MIDI In:");
                self.midi.auto_connect();
                let current = self.midi.connected_port_name().unwrap_or("— none —").to_string();
                egui::ComboBox::from_id_salt("midi_port_combo").selected_text(current).show_ui(ui, |ui| {
                    let ports = self.midi.available_ports();
                    if ports.is_empty() {
                        ui.weak("No MIDI devices found");
                    }
                    for port in ports {
                        let is_selected = self.midi.connected_port_name() == Some(port.as_str());
                        if ui.selectable_label(is_selected, &port).clicked() {
                            if let Err(e) = self.midi.connect(&port) {
                                self.status_message = Some(format!("MIDI connect failed: {e}"));
                            }
                        }
                    }
                });

                if let Some(event_text) = self.midi.last_event_text() {
                    ui.add_space(6.0);
                    ui.monospace(event_text);
                }

                if let Some(err) = &self.audio_error {
                    ui.separator();
                    ui.colored_label(theme::palette().status_error, "⚠ no audio device")
                        .on_hover_text(err.as_str());
                }
            });
        });

        // A slim row for transient feedback (load/connect failures, drag
        // status) — kept separate from the bottom panel, which now holds
        // only filters/routing for the selected channel.
        egui::TopBottomPanel::top("feedback_row").exact_height(22.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(msg) = &self.status_message {
                    ui.colored_label(theme::palette().status_error, msg);
                } else if let Some(payload) = &self.dragging {
                    let what = match payload {
                        DragPayload::Wav(wav) => wav.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        DragPayload::Instrument(kind) => kind.label().to_string(),
                        DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => self.dragged_midi_name(payload),
                        DragPayload::Plugin(plugin) => plugin.name().to_string(),
                        DragPayload::RouteConnection { .. } => "connection".to_string(),
                    };
                    let hint = match payload {
                        DragPayload::Plugin(p) if !p.is_instrument() => "drop on the selected channel or Master's effect chain",
                        DragPayload::RouteConnection { .. } => "drop on Master's dot or a bus channel's dot",
                        _ => "drop on a channel row or the + slot",
                    };
                    ui.weak(format!("Dragging {what} — {hint}"));
                }
            });
        });

        // egui's default SidePanel top inner-margin (2px) differs from
        // CentralPanel's (8px); match it here so the "Files"/"Mixer"/
        // "Channels" headings all sit at the same y.
        let side_panel_frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

        let mut focus_viewport: Option<egui::ViewportId> = None;
        let mut focus_piano_roll_viewport: Option<egui::ViewportId> = None;

        egui::SidePanel::left("file_browser")
            .resizable(true)
            .default_width(200.0)
            .width_range(120.0..=400.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.left_tab, LeftTab::Files, "Files");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Instruments, "Insts");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Effects, "Effects");
                    ui.selectable_value(&mut self.left_tab, LeftTab::Midi, "Midi");
                });
                ui.separator();

                match self.left_tab {
                    LeftTab::Files => {
                        if let Some(dir) = self.project_dir.clone() {
                            ui.add(egui::Label::new(dir.display().to_string()).truncate()).on_hover_text(dir.display().to_string());
                            if ui.button("🧹 Clean Up Unused WAVs").on_hover_text("Deletes samples/ files no channel references anymore").clicked() {
                                let removed = self.cleanup_unused_samples();
                                self.status_message = Some(format!("Removed {removed} unused sample file(s)."));
                            }
                            ui.separator();
                        }

                        ui.horizontal(|ui| {
                            if ui.button("⬆").on_hover_text("Up one directory").clicked() {
                                if let Some(parent) = self.file_browser.current_dir.parent() {
                                    self.file_browser.current_dir = parent.to_path_buf();
                                }
                            }
                            // Only the current directory's own name,
                            // truncated with an ellipsis if needed — a
                            // full path can be arbitrarily long and was
                            // forcing this panel wider than it should
                            // ever need to be.
                            let dir_name = self
                                .file_browser
                                .current_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| self.file_browser.current_dir.display().to_string());
                            ui.add(egui::Label::new(dir_name).truncate())
                                .on_hover_text(self.file_browser.current_dir.display().to_string());
                        });
                        ui.separator();

                        // Generic: every file in the current directory is
                        // listed, not just audio samples — recognized
                        // types (audio samples, LADSPA/CLAP plugins) are
                        // draggable and clickable, landing wherever that
                        // type actually makes sense (a sample onto a
                        // channel's sampler, a plugin onto a channel or an
                        // effect chain); anything else is just shown by
                        // name.
                        let (dirs, wavs, plugins, other) = self.file_browser.entries();
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for dir in &dirs {
                                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                                let label = format!("📁 {}", truncate_label(&name, 22));
                                if ui.selectable_label(false, label).on_hover_text(name).clicked() {
                                    self.file_browser.current_dir = dir.clone();
                                }
                            }
                            for wav in &wavs {
                                let label = format!("🎵 {}", wav.file_name().unwrap_or_default().to_string_lossy());
                                let response = ui
                                    .add(egui::Label::new(&label).sense(egui::Sense::click_and_drag()).truncate())
                                    .on_hover_text("Click or drag onto a channel: load into its sampler.");
                                if response.drag_started() {
                                    self.dragging = Some(DragPayload::Wav(wav.clone()));
                                }
                                if response.clicked() {
                                    if self.channels.is_empty() {
                                        self.status_message = Some("Add a channel first".to_string());
                                    } else {
                                        let idx = self.selected_channel.unwrap_or(0).min(self.channels.len() - 1);
                                        self.load_wav_as_sampler(idx, wav);
                                    }
                                }
                            }
                            for plugin_path in &plugins {
                                for plugin in any_plugins_in_file(plugin_path) {
                                    let clicked = plugin_row_ui(ui, &plugin, &mut self.dragging);
                                    if clicked {
                                        match &plugin {
                                            AnyPluginInfo::Clap(info) if info.is_instrument => {
                                                self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                                            }
                                            _ => self.add_effect_to_current_chain(&plugin),
                                        }
                                    }
                                }
                            }
                            for path in &other {
                                let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                                ui.weak(truncate_label(&name, 26));
                            }
                        });
                    }

                    LeftTab::Instruments => {
                        ui.label(egui::RichText::new("Basic").weak());
                        for kind in [InstrumentKind::Sampler, InstrumentKind::AdditiveSynth, InstrumentKind::Bus] {
                            let response = ui
                                .add(egui::Label::new(kind.label()).sense(egui::Sense::click_and_drag()))
                                .on_hover_text("Click: add as a new channel. Drag onto a channel: change its instrument. Drag onto the + slot: add a new channel.");
                            if response.drag_started() {
                                self.dragging = Some(DragPayload::Instrument(kind));
                            }
                            if response.clicked() {
                                self.add_channel(kind);
                            }
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| p.is_instrument()).cloned().collect();
                        if discovered.is_empty() {
                            ui.weak("No instrument plugins found.");
                        } else {
                            egui::ScrollArea::vertical().id_salt("insts_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                                        if let AnyPluginInfo::Clap(info) = &plugin {
                                            self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                                        }
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        self.draw_plugin_browser(ui, true);
                    }

                    LeftTab::Effects => {
                        ui.label(egui::RichText::new("Discovered").weak());
                        let discovered: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().collect();
                        if discovered.is_empty() {
                            ui.weak("No effect plugins found.");
                            ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                        } else {
                            egui::ScrollArea::vertical().id_salt("effects_discovered_scroll").show(ui, |ui| {
                                for plugin in discovered {
                                    if plugin_row_ui(ui, &plugin, &mut self.dragging) {
                                        self.add_effect_to_current_chain(&plugin);
                                    }
                                }
                            });
                        }

                        ui.separator();
                        ui.label(egui::RichText::new("Browse for more").weak());
                        self.draw_plugin_browser(ui, false);
                    }

                    LeftTab::Midi => {
                        if ui.button("+ New MIDI").on_hover_text("Creates an empty MIDI clip and opens its piano roll").clicked() {
                            self.create_midi_clip();
                        }
                        ui.separator();

                        let mut sorted_ids: Vec<u64> = self.midi_library.iter().map(|c| c.id).collect();
                        sorted_ids.sort_by_key(|id| self.midi_library.iter().find(|c| c.id == *id).map(|c| c.name.to_lowercase()).unwrap_or_default());

                        if sorted_ids.is_empty() {
                            ui.weak("No MIDI clips yet.");
                        }

                        let mut open_id: Option<u64> = None;
                        let mut clone_id: Option<u64> = None;
                        let mut delete_id: Option<u64> = None;

                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for midi_id in sorted_ids {
                                let Some(name) = self.midi_library.iter().find(|c| c.id == midi_id).map(|c| c.name.clone()) else { continue };

                                if self.renaming_midi == Some(midi_id) {
                                    let response = ui.add_sized([ui.available_width(), 20.0], egui::TextEdit::singleline(&mut self.midi_rename_buffer));
                                    if self.midi_rename_needs_focus {
                                        response.request_focus();
                                        self.midi_rename_needs_focus = false;
                                    }
                                    let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                    let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                    if response.lost_focus() && enter {
                                        let desired = self.midi_rename_buffer.clone();
                                        match self.rename_midi_clip(midi_id, &desired) {
                                            Ok(()) => self.renaming_midi = None,
                                            Err(()) => {
                                                self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                                            }
                                        }
                                    } else if escape || (response.lost_focus() && !enter) {
                                        self.renaming_midi = None;
                                    }
                                    continue;
                                }

                                ui.horizontal(|ui| {
                                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                    ui.painter().rect_filled(dot_rect, 2.0, name_color::color_for_name(&name));

                                    let response = ui
                                        .add(egui::Label::new(truncate_label(&name, 20)).sense(egui::Sense::click_and_drag()))
                                        .on_hover_text("Click: open its piano roll. Drag onto a channel: place an instance. Long-press or right-click: rename/clone/delete.");

                                    if response.drag_started() {
                                        self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
                                    }
                                    if response.clicked() {
                                        open_id = Some(midi_id);
                                    }
                                    response.context_menu(|ui| {
                                        if ui.button("Clone").clicked() {
                                            clone_id = Some(midi_id);
                                            ui.close_menu();
                                        }
                                        if ui.button("Rename").clicked() {
                                            self.renaming_midi = Some(midi_id);
                                            self.midi_rename_buffer = name.clone();
                                            self.midi_rename_needs_focus = true;
                                            ui.close_menu();
                                        }
                                        if ui.button("Delete").clicked() {
                                            delete_id = Some(midi_id);
                                            ui.close_menu();
                                        }
                                    });

                                    // Long-press (without dragging) to
                                    // rename — a quicker path than the
                                    // right-click menu for the same thing.
                                    if response.is_pointer_button_down_on() && !response.dragged() {
                                        let now = ui.input(|i| i.time);
                                        match self.midi_long_press {
                                            Some((id, start)) if id == midi_id => {
                                                if now - start >= LONG_PRESS_SECONDS {
                                                    self.renaming_midi = Some(midi_id);
                                                    self.midi_rename_buffer = name.clone();
                                                    self.midi_rename_needs_focus = true;
                                                    self.midi_long_press = None;
                                                }
                                            }
                                            _ => self.midi_long_press = Some((midi_id, now)),
                                        }
                                    } else if self.midi_long_press.map(|(id, _)| id) == Some(midi_id) {
                                        self.midi_long_press = None;
                                    }
                                });
                            }
                        });

                        if let Some(id) = open_id {
                            for c in &mut self.midi_library {
                                let is_target = c.id == id;
                                c.show_piano_roll = is_target;
                                if is_target {
                                    c.needs_scroll_reset = true;
                                }
                            }
                            focus_piano_roll_viewport = Some(piano_roll_viewport_id(id));
                        }
                        if let Some(id) = clone_id {
                            self.clone_midi_clip(id);
                        }
                        if let Some(id) = delete_id {
                            self.delete_midi_clip(id);
                        }
                    }
                }
            });

        // Filled in while drawing the mixer below: every channel's own
        // routing endpoint position, by id, plus Master's — the
        // rope-drawing pass right after the panel needs both, in screen
        // space, and can't be done from inside the panel closure since it
        // has to paint on an unclipped layer that extends past the panel.
        let mut channel_endpoint_positions: std::collections::HashMap<u64, egui::Pos2> = std::collections::HashMap::new();
        let mut master_endpoint_pos: Option<egui::Pos2> = None;
        // Every channel currently named as *anyone's* route target — its
        // endpoint paints as the receiving knob regardless of who's
        // selected. Built ahead of the panel since it needs to see every
        // channel's `route_targets` at once, before the loop below starts
        // mutably borrowing them one at a time.
        let receiving_ids: std::collections::HashSet<u64> =
            self.channels.iter().flat_map(|c| c.route_targets.iter().filter_map(|t| if let RouteTarget::Channel(id) = t { Some(*id) } else { None })).collect();
        let receiving_master = self.channels.iter().any(|c| c.route_targets.contains(&RouteTarget::Master));
        // Which channel (if any) is currently having a cable pulled out
        // of its own endpoint — checked against every channel's widget so
        // exactly one can claim `already_pulling`, and read back
        // afterward to draw the live, cursor-following cable.
        let dragging_source_id = match &self.dragging {
            Some(DragPayload::RouteConnection { source_channel_id }) => Some(*source_channel_id),
            _ => None,
        };
        // Applied after the panel closes: a connection add (drag a cable
        // out and drop it) or removal (right-click on an existing rope).
        let mut new_connection: Option<(u64, RouteTarget)> = None;
        let mut removed_connection: Option<(u64, RouteTarget)> = None;
        // A right-click this frame, and where — checked against every
        // rope actually drawn (the selected channel's own) once the
        // panel closes.
        let secondary_click_pos = ctx.input(|i| if i.pointer.button_clicked(egui::PointerButton::Secondary) { i.pointer.interact_pos() } else { None });

        egui::SidePanel::right("mixer")
            .resizable(false)
            .exact_width(140.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.strong("Mixer");
                ui.separator();

                // Master gets its own fixed box (same knob layout as every
                // other strip) below the scrolling channels — not part of
                // the "effects chain" bottom panel, and not scrolling with
                // the rest since it isn't a channel.
                const MASTER_BOX_HEIGHT: f32 = 96.0;
                let scroll_height = (ui.available_height() - MASTER_BOX_HEIGHT).max(0.0);

                egui::ScrollArea::vertical()
                    .id_salt("mixer_scroll")
                    .max_height(scroll_height)
                    .vertical_scroll_offset(self.channels_scroll_y)
                    .show(ui, |ui| {
                        // Spacer matching the ruler's height, via the same
                        // `row_frame` wrapper the ruler itself uses, so row
                        // 0 here lines up exactly with row 0 in the
                        // channel list — not just "the same height" but
                        // the same layout call, so they can't drift.
                        row_frame(ui, RULER_HEIGHT, |ui| {
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_HEIGHT), egui::Sense::hover());
                        });

                        for (i, channel) in self.channels.iter_mut().enumerate() {
                            let row_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                                knob_ui(ui, egui::Id::new(("mixer_pan", i)), &mut channel.pan, 0.0, 100.0, KNOB_SIZE);
                                knob_ui(ui, egui::Id::new(("mixer_vol", i)), &mut channel.output_volume, 0.0, 100.0, KNOB_SIZE);

                                // Every channel is both a valid routing
                                // source and destination now (any channel
                                // to any channel, including for
                                // sidechaining) — same widget everywhere,
                                // bound to its own input-gain trim, but
                                // painted according to its current role
                                // (see `EndpointVisual`) so the mixer
                                // reads at a glance without selecting
                                // anything.
                                let is_selected_sender = self.selected_channel == Some(i) && !self.master_selected && !channel.route_targets.is_empty();
                                let visual = if receiving_ids.contains(&channel.id) {
                                    EndpointVisual::Knob
                                } else if is_selected_sender {
                                    EndpointVisual::WhiteDot
                                } else {
                                    EndpointVisual::EmptyCircle
                                };
                                let already_pulling = dragging_source_id == Some(channel.id);
                                let (endpoint_rect, pulling_cable) =
                                    routing_endpoint_ui(ui, egui::Id::new(("mixer_endpoint", i)), &mut channel.input_volume, already_pulling, true, visual);
                                if pulling_cable {
                                    self.dragging = Some(DragPayload::RouteConnection { source_channel_id: channel.id });
                                }
                                channel_endpoint_positions.insert(channel.id, endpoint_rect.center());
                            });
                            // Any channel is a valid drop target now —
                            // hit-tested against the *whole row*, not
                            // just the small knob (easy to miss with a
                            // real mouse release), same as effects
                            // already drop anywhere on a channel's row
                            // rather than needing a precise slot.
                            if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                                if pointer_released && *source_channel_id != channel.id {
                                    if let Some(pos) = pointer_pos {
                                        if row_rect.contains(pos) {
                                            new_connection = Some((*source_channel_id, RouteTarget::Channel(channel.id)));
                                        }
                                    }
                                }
                            }
                            ui.separator();
                        }
                    });

                ui.separator();
                let master_frame = if self.master_selected {
                    egui::Frame::group(ui.style()).stroke(egui::Stroke::new(1.5_f32, theme::palette().waveform_selected))
                } else {
                    egui::Frame::group(ui.style())
                };
                let master_response = master_frame
                    .show(ui, |ui| {
                        ui.strong("Master");
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label("Pan");
                                knob_ui(ui, egui::Id::new("master_pan"), &mut self.master_pan, 0.0, 100.0, KNOB_SIZE);
                            });
                            ui.vertical(|ui| {
                                ui.label("Vol");
                                knob_ui(ui, egui::Id::new("master_vol"), &mut self.master_volume, 0.0, 100.0, KNOB_SIZE);
                            });
                            ui.vertical(|ui| {
                                ui.add_space(18.0);
                                // Master is always a valid destination,
                                // never a drag source (nothing routes
                                // further downstream of it) — so it's
                                // either the receiving knob or an empty
                                // circle, never the selected-sender dot.
                                let master_visual = if receiving_master { EndpointVisual::Knob } else { EndpointVisual::EmptyCircle };
                                let (endpoint_rect, _) = routing_endpoint_ui(ui, egui::Id::new("master_endpoint"), &mut self.master_input_gain, false, false, master_visual);
                                master_endpoint_pos = Some(endpoint_rect.center());
                            });
                        });
                    })
                    .response;
                // Hit-tested against the whole Master box, not just the
                // small knob — same reasoning as a channel row above.
                if let Some(DragPayload::RouteConnection { source_channel_id }) = &self.dragging {
                    if pointer_released {
                        if let Some(pos) = pointer_pos {
                            if master_response.rect.contains(pos) {
                                new_connection = Some((*source_channel_id, RouteTarget::Master));
                            }
                        }
                    }
                }
                if master_response.interact(egui::Sense::click()).clicked() {
                    self.master_selected = true;
                    self.selected_channel = None;
                }
            });

        if let Some((source_id, target)) = new_connection {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                if !channel.route_targets.contains(&target) {
                    channel.route_targets.push(target);
                }
            }
            ctx.request_repaint();
        }

        // Routing ropes: only ever shown while a real channel (not
        // Master) is selected, per the brief — everything stays hidden
        // otherwise, except the live cable currently being pulled (drawn
        // regardless of selection, since you're actively dragging it).
        // Drawn on an unclipped foreground layer since a rope has to
        // cross the mixer ScrollArea's clip boundary and can bulge past
        // the panel's own right edge.
        let rope_painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("mixer_ropes")));
        let selected = self.selected_channel.filter(|_| !self.master_selected).and_then(|idx| self.channels.get(idx));
        let mut any_rope_drawn = false;
        if let Some(channel) = selected {
            let source_id = channel.id;
            let color = channel_highlight_color(channel, &self.midi_library).unwrap_or(theme::palette().waveform_selected);
            if let Some(&from) = channel_endpoint_positions.get(&source_id) {
                for target in channel.route_targets.clone() {
                    let to = match target {
                        RouteTarget::Master => master_endpoint_pos,
                        RouteTarget::Channel(id) => channel_endpoint_positions.get(&id).copied(),
                    };
                    let Some(to) = to else { continue };
                    any_rope_drawn = true;
                    let key = (source_id, target);
                    let is_plucked_rope = self.rope_pluck_key == Some(key);
                    let pluck_offset = if is_plucked_rope { self.rope_pluck_offset } else { 0.0 };
                    let belly = draw_rope(&rope_painter, from, to, color, pluck_offset);

                    if let Some(pos) = secondary_click_pos {
                        if point_near_rope(pos, from, to, pluck_offset) {
                            removed_connection = Some(key);
                        }
                    }

                    // An invisible drag handle at the rope's belly so it
                    // can be "plucked" — dragging it live-deforms the sag
                    // sideways; letting go hands off to the spring
                    // relaxation below. Only one rope's spring state is
                    // ever tracked at a time (`rope_pluck_key` says
                    // which); every other rope just draws flat.
                    let handle_size = 22.0;
                    let handle_rect = egui::Rect::from_center_size(belly, egui::vec2(handle_size, handle_size));
                    let pluck_id = egui::Id::new(("rope_pluck_handle", source_id, target));
                    egui::Area::new(pluck_id)
                        .fixed_pos(handle_rect.min)
                        .order(egui::Order::Foreground)
                        .show(ctx, |ui| {
                            let (_, resp) = ui.allocate_exact_size(handle_rect.size(), egui::Sense::click_and_drag());
                            if resp.dragged() {
                                self.rope_pluck_key = Some(key);
                                self.rope_pluck_offset = (self.rope_pluck_offset + resp.drag_delta().x).clamp(-70.0, 90.0);
                                self.rope_pluck_velocity = 0.0;
                                ctx.request_repaint();
                            } else if is_plucked_rope && (self.rope_pluck_offset.abs() > 0.02 || self.rope_pluck_velocity.abs() > 0.02) {
                                // Damped spring relaxing the pluck back to
                                // rest — stiff enough to feel taut,
                                // underdamped enough to overshoot once or
                                // twice like a plucked string.
                                let dt = ui.input(|i| i.stable_dt).min(0.05);
                                let stiffness = 140.0;
                                let damping = 7.0;
                                let accel = -stiffness * self.rope_pluck_offset - damping * self.rope_pluck_velocity;
                                self.rope_pluck_velocity += accel * dt;
                                self.rope_pluck_offset += self.rope_pluck_velocity * dt;
                                ctx.request_repaint();
                            } else if is_plucked_rope {
                                self.rope_pluck_offset = 0.0;
                                self.rope_pluck_velocity = 0.0;
                                self.rope_pluck_key = None;
                            }
                        });
                }
            }
        }
        if !any_rope_drawn && self.rope_pluck_key.is_some() {
            // Nothing to pluck any more (selection changed, or the
            // plucked connection was just removed) — snap the spring
            // state back to rest so it doesn't jump when a rope appears
            // again later.
            self.rope_pluck_key = None;
            self.rope_pluck_offset = 0.0;
            self.rope_pluck_velocity = 0.0;
        }

        // The live cable actually being pulled — drawn all the way from
        // its source's endpoint to wherever the pointer currently is, so
        // it reads as being pulled out of the dot in real time, not just
        // appearing once dropped.
        if let Some(source_id) = dragging_source_id {
            if let (Some(&from), Some(cursor)) = (channel_endpoint_positions.get(&source_id), pointer_pos) {
                let color = self
                    .channels
                    .iter()
                    .find(|c| c.id == source_id)
                    .and_then(|c| channel_highlight_color(c, &self.midi_library))
                    .unwrap_or(theme::palette().waveform_selected);
                draw_rope(&rope_painter, from, cursor, color, 0.0);
                ctx.request_repaint();
            }
        }

        if let Some((source_id, target)) = removed_connection {
            if let Some(channel) = self.channels.iter_mut().find(|c| c.id == source_id) {
                channel.route_targets.retain(|t| *t != target);
            }
            ctx.request_repaint();
        }

        // Which chain the bottom panel shows this frame — Master's or the
        // selected channel's own — captured before the panel closure so
        // it doesn't need to re-borrow `self` inside (an `Arc<TrackHandle>`
        // clone for a channel, `AudioEngine`'s own `Arc<EffectChain>` for
        // Master; both cheap, both keep the chain alive without holding
        // `self` borrowed).
        enum ChainOwner {
            Master,
            Channel(Arc<audio::TrackHandle>),
        }
        let chain_owner = if self.master_selected {
            Some(ChainOwner::Master)
        } else {
            self.selected_channel.and_then(|i| self.channels.get(i)).map(|c| ChainOwner::Channel(c.track.clone()))
        };
        let master_chain = self.audio.as_ref().map(|a| a.master_effects.clone());
        let dragging_effect = match &self.dragging {
            Some(DragPayload::Plugin(p)) if !p.is_instrument() => Some(p.clone()),
            _ => None,
        };
        let available_effects: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().collect();
        let mut picked_effect: Option<AnyPluginInfo> = None;

        egui::TopBottomPanel::bottom("bottom_panel")
            .resizable(false)
            .exact_height(120.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                if self.master_selected {
                    ui.strong("Master — Filters & Routing");
                    ui.label("Output: Speakers");
                } else {
                    match self.selected_channel.and_then(|i| self.channels.get(i)) {
                        Some(channel) => {
                            ui.strong(format!("{} — Filters & Routing", channel.name));
                            let outputs: Vec<String> = channel
                                .route_targets
                                .iter()
                                .map(|t| match t {
                                    RouteTarget::Master => "Master".to_string(),
                                    RouteTarget::Channel(id) => self.channels.iter().find(|c| c.id == *id).map(|c| c.name.clone()).unwrap_or_else(|| "?".to_string()),
                                })
                                .collect();
                            let output = if outputs.is_empty() { "(none)".to_string() } else { outputs.join(", ") };
                            ui.label(format!("Output: {output}"));
                        }
                        None => {
                            ui.weak("Select a channel to view its filters and routing.");
                        }
                    }
                }
                ui.separator();
                match &chain_owner {
                    Some(ChainOwner::Master) => match &master_chain {
                        Some(chain) => {
                            picked_effect = draw_effect_chain_ui(ui, chain, dragging_effect.as_ref(), pointer_pos, pointer_released, &available_effects);
                        }
                        None => {
                            ui.weak("No audio device — effects unavailable.");
                        }
                    },
                    Some(ChainOwner::Channel(track)) => {
                        picked_effect = draw_effect_chain_ui(ui, &track.effects, dragging_effect.as_ref(), pointer_pos, pointer_released, &available_effects);
                    }
                    None => {}
                }
            });
        if let Some(plugin) = picked_effect {
            match &chain_owner {
                Some(ChainOwner::Master) => {
                    if let Some(chain) = &master_chain {
                        self.add_effect_to_chain(chain, &plugin);
                    }
                }
                Some(ChainOwner::Channel(track)) => {
                    self.add_effect_to_chain(&track.effects, &plugin);
                }
                None => {}
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            // Background click-catcher for the whole Channels box: placed
            // before anything else is drawn so every more specific widget
            // added afterward (the heading is a plain, non-interactive
            // label, but every row's knobs/name/mute/lane are real
            // widgets) naturally wins hit-testing at its own position,
            // leaving this to catch only genuinely empty space — the
            // heading, gaps between rows, any margin to the right of a
            // short channel list. Clicking there has no action of its own
            // defined, so it just surfaces the MIDI library tab — unlike
            // clicking empty lane space on a specific channel (below),
            // there's no channel/instrument at hand here to actually
            // place a new clip on, so it doesn't create one.
            let mut switch_to_midi_tab = false;
            let background_rect = ui.available_rect_before_wrap();
            if ui.interact(background_rect, ui.id().with("channels_background"), egui::Sense::click()).clicked() {
                switch_to_midi_tab = true;
            }

            ui.add_space(4.0);
            ui.strong("Channels");
            ui.separator();

            // Ctrl+scroll zooms the timeline (in/out around the beat under
            // the cursor), middle-drag pans it — both scoped to hovering
            // this panel so they don't fire while the mouse is elsewhere.
            let timeline_area = ui.available_rect_before_wrap();
            let beats_per_bar = self.time_sig_num as f32;
            apply_timeline_zoom(
                ctx,
                timeline_area,
                audio::TIMELINE_BARS as f32,
                beats_per_bar,
                0.5,
                &mut self.channels_visible_bars,
                &mut self.channels_scroll_beats,
            );
            apply_timeline_pan(ctx, timeline_area, audio::TIMELINE_BARS as f32, beats_per_bar, self.channels_visible_bars, &mut self.channels_scroll_beats);
            let total_beats_val = audio::TIMELINE_BARS as f32 * beats_per_bar;
            let visible_beats_val = self.channels_visible_bars * beats_per_bar;
            self.channels_scroll_beats = self.channels_scroll_beats.clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
            let view = TimelineView::new(self.channels_visible_bars, self.channels_scroll_beats, beats_per_bar);

            let mut seek_to = None;
            let mut drop_target: Option<(usize, egui::Rect)> = None;
            let mut new_channel_slot: Option<InstrumentKind> = None;
            let mut drop_on_add_slot = false;
            let mut open_and_focus: Option<usize> = None;
            let mut select_channel_idx: Option<usize> = None;
            let mut open_piano_roll_for: Option<u64> = None;
            let mut place_new_midi_at: Option<(usize, f32)> = None;
            let mut change_instrument_action: Option<(usize, InstrumentKind)> = None;
            let mut remove_channel_idx: Option<usize> = None;
            let beats_per_bar_val = self.time_sig_num.max(1) as f32;

            // The dragged instance's (or library clip's, if fresh from the
            // MIDI tab) own length, looked up once before the per-row loop
            // below (which mutably borrows `self.channels`) — needed so
            // every row can draw an accurate landing-position preview, not
            // just a generic highlight, while dragging.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                Some(DragPayload::MidiInstance { source_channel_idx, instance_id }) => self
                    .channels
                    .get(*source_channel_idx)
                    .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.midi_library, beats_per_bar_val)),
                Some(DragPayload::MidiFromLibrary(midi_id)) => self.midi_library.iter().find(|c| c.id == *midi_id).map(|c| c.length_beats(beats_per_bar_val)),
                _ => None,
            };

            let scroll_output = egui::ScrollArea::vertical()
                .id_salt("channels_scroll")
                .show(ui, |ui| {
                    let visuals = ui.visuals().clone();
                    let time = ui.input(|i| i.time);

                    // Ruler: reserves the same knob/name/mute width as the
                    // rows below so its timeline starts at the same x.
                    row_frame(ui, RULER_HEIGHT, |ui| {
                        row_prefix_spacer(ui, RULER_HEIGHT);
                        let (ruler_rect, _) =
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_HEIGHT), egui::Sense::hover());
                        seek_to = draw_ruler(ui, ruler_rect, self.time_sig_num, view, self.playhead_beats, self.playing, &visuals);
                    });

                    let selected = self.selected_channel;
                    for (i, channel) in self.channels.iter_mut().enumerate() {
                        row_frame(ui, ROW_HEIGHT, |ui| {
                            knob_ui(ui, egui::Id::new(("channel_vol", i)), &mut channel.input_volume, 0.0, 100.0, KNOB_SIZE);

                            if self.renaming_channel == Some(i) {
                                let response =
                                    ui.add_sized([NAME_COL_WIDTH, KNOB_SIZE], egui::TextEdit::singleline(&mut self.rename_buffer));
                                if self.rename_needs_focus {
                                    response.request_focus();
                                    self.rename_needs_focus = false;
                                }
                                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                if response.lost_focus() && enter {
                                    let candidate = self.rename_buffer.trim().to_string();
                                    if is_valid_channel_name(&candidate) {
                                        channel.name = candidate;
                                    }
                                    self.renaming_channel = None;
                                } else if escape || (response.lost_focus() && !enter) {
                                    self.renaming_channel = None;
                                }
                            } else {
                                let highlight = channel_highlight_color(channel, &self.midi_library);
                                let name_response = ui
                                    .scope(|ui| {
                                        if let Some(color) = highlight {
                                            ui.visuals_mut().selection.bg_fill = color;
                                            ui.visuals_mut().selection.stroke.color = theme::palette().clip_text;
                                        }
                                        ui.add_sized(
                                            [NAME_COL_WIDTH, KNOB_SIZE],
                                            egui::SelectableLabel::new(selected == Some(i), truncate_label(&channel.name, NAME_MAX_CHARS)),
                                        )
                                    })
                                    .inner;
                                if name_response.clicked() {
                                    open_and_focus = Some(i);
                                }
                                name_response.context_menu(|ui| {
                                    if ui.button("Rename").clicked() {
                                        self.renaming_channel = Some(i);
                                        self.rename_buffer = channel.name.clone();
                                        self.rename_needs_focus = true;
                                        ui.close_menu();
                                    }
                                    ui.menu_button("Change Instrument", |ui| {
                                        instrument_picker_ui(ui, |slot| change_instrument_action = Some((i, slot)));
                                    });
                                    if ui.button("Remove Instrument and Track").clicked() {
                                        remove_channel_idx = Some(i);
                                        ui.close_menu();
                                    }
                                });
                            }

                            if ui
                                .add_sized(
                                    [MUTE_COL_WIDTH, KNOB_SIZE],
                                    egui::Button::new("M").fill(if channel.muted {
                                        theme::palette().mute_active
                                    } else {
                                        ui.visuals().widgets.inactive.bg_fill
                                    }),
                                )
                                .clicked()
                            {
                                channel.muted = !channel.muted;
                            }

                            let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT - 8.0);
                            let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
                            let resize_id = lane_response.id.with("instance_resize");

                            // Resize-arrow cursor whenever the pointer is
                            // near an instance's edge — while just
                            // hovering, or for the whole duration of an
                            // active resize drag — same convention as the
                            // piano roll's own note-edge cursor.
                            let resizing_now = lane_response.dragged() && ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten().is_some();
                            let near_edge = resizing_now
                                || lane_response
                                    .hover_pos()
                                    .map(|pos| matches!(hit_test_instance_edges(&channel.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val), Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_))))
                                    .unwrap_or(false);
                            if near_edge {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                            }

                            // Click an instance: open its clip's editor
                            // and select this channel (but *not* its own
                            // instrument editor — that's a separate,
                            // explicit action via the channel name).
                            // Click empty lane space on a channel that
                            // actually has an instrument loaded: start a
                            // brand-new MIDI clip, place it right there
                            // (at the clicked beat), and open its piano
                            // roll. An empty (no-instrument) channel has
                            // nothing to play a new clip with, so it just
                            // falls back to the same "no other action
                            // defined" rule as the Channels box's own
                            // background: surface the MIDI tab, don't
                            // create anything.
                            if lane_response.clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    match hit_test_midi_instance(&channel.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        Some(instance_id) => {
                                            if let Some(inst) = channel.midi_instances.iter().find(|c| c.id == instance_id) {
                                                open_piano_roll_for = Some(inst.midi_id);
                                            }
                                            select_channel_idx = Some(i);
                                        }
                                        None if !matches!(channel.slot, InstrumentSlot::Empty) => {
                                            place_new_midi_at = Some((i, beat));
                                            select_channel_idx = Some(i);
                                            switch_to_midi_tab = true;
                                        }
                                        None => {
                                            switch_to_midi_tab = true;
                                        }
                                    }
                                }
                            }
                            // Drag off an instance's body: pick it up for
                            // a cross-channel move (reuses the same
                            // `self.dragging` machinery as file/instrument
                            // drops). Drag off an edge: trim it in place —
                            // a purely local interaction (never crosses
                            // channels), so it's tracked in `ui.memory()`
                            // rather than `self.dragging`, and applied
                            // live every frame rather than only on drop.
                            if lane_response.drag_started() {
                                // Classify the drag from where the pointer
                                // was *pressed*, not `interact_pointer_pos()`
                                // — by the frame `drag_started()` fires, the
                                // pointer has already moved past egui's drag
                                // threshold, so `interact_pointer_pos()` can
                                // sit several pixels away from the actual
                                // press point. That was enough to push an
                                // edge grab outside `EDGE_PX`'s tolerance,
                                // silently falling through to a body hit
                                // (a move) instead of a resize. `press_origin`
                                // is also what the resize-delta math below
                                // already anchors to, so this keeps both
                                // ends of the drag consistent with the same
                                // reference point.
                                let hit = ui
                                    .input(|inp| inp.pointer.press_origin())
                                    .or_else(|| lane_response.interact_pointer_pos())
                                    .and_then(|pos| hit_test_instance_edges(&channel.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val));
                                let resize_state = match hit {
                                    Some(InstanceHit::Body(id)) => {
                                        self.dragging = Some(DragPayload::MidiInstance { source_channel_idx: i, instance_id: id });
                                        None
                                    }
                                    Some(InstanceHit::LeftEdge(id)) | Some(InstanceHit::RightEdge(id)) => channel.midi_instances.iter().find(|c| c.id == id).map(|inst| InstanceDragState {
                                        instance_id: id,
                                        kind: if matches!(hit, Some(InstanceHit::LeftEdge(_))) { InstanceDragKind::ResizeLeft } else { InstanceDragKind::ResizeRight },
                                        orig_start_beat: inst.start_beat,
                                        orig_trim_start: inst.trim_start,
                                        orig_length: inst.effective_length(&self.midi_library, beats_per_bar_val),
                                    }),
                                    None => None,
                                };
                                // Always write — `None` included — so a
                                // drag that starts on empty space (or on a
                                // body, which uses `self.dragging` instead)
                                // can never inherit stale resize state left
                                // behind by a previous resize on this same
                                // lane.
                                ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
                            }
                            if lane_response.dragged() {
                                if let Some(state) = ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten() {
                                    if let (Some(press), Some(cur)) = (ui.input(|inp| inp.pointer.press_origin()), ui.input(|inp| inp.pointer.interact_pos())) {
                                        let delta_beats = (cur.x - press.x) / lane_rect.width() * view.visible_beats();
                                        let min_len = 1.0 / self.grid_division.max(1) as f32;
                                        match state.kind {
                                            InstanceDragKind::ResizeLeft => {
                                                let (new_start, new_trim_start, new_length) = resize_left_result(&state, delta_beats, self.grid_division, self.snap_enabled);
                                                if let Some(inst) = channel.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                    inst.start_beat = new_start;
                                                    inst.trim_start = new_trim_start;
                                                    // Trimming an edge is the explicit
                                                    // resize that pins the length —
                                                    // it stops auto-growing with the
                                                    // clip's own notes from here on.
                                                    inst.length = Some(new_length);
                                                }
                                            }
                                            InstanceDragKind::ResizeRight => {
                                                let midi_id = channel.midi_instances.iter().find(|c| c.id == state.instance_id).map(|inst| inst.midi_id);
                                                let clip = midi_id.and_then(|id| self.midi_library.iter().find(|c| c.id == id));
                                                // A clip with a loop point set can be
                                                // stretched arbitrarily far — the loop
                                                // repeats to fill whatever length the
                                                // user drags it to. Without one, it's
                                                // still capped at the clip's own note
                                                // content, same as before.
                                                let max_length = match clip {
                                                    Some(c) if c.loop_point > 0.0 => f32::MAX,
                                                    Some(c) => (c.length_beats(beats_per_bar_val) - state.orig_trim_start).max(min_len),
                                                    None => f32::MAX,
                                                };
                                                let new_length = resize_right_result(&state, delta_beats, self.grid_division, self.snap_enabled, max_length);
                                                if let Some(inst) = channel.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                    // Pins the length (see the ResizeLeft
                                                    // arm above) — dragging the right edge,
                                                    // even to extend it, is an explicit
                                                    // choice that overrides auto-growth.
                                                    inst.length = Some(new_length);
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            draw_lane(
                                ui.painter(),
                                lane_rect,
                                self.time_sig_num,
                                self.grid_division,
                                view,
                                self.playhead_beats,
                                self.playing,
                                time,
                                &channel.midi_instances,
                                &self.midi_library,
                                &visuals,
                            );

                            if self.dragging.is_some() {
                                if let Some(pos) = pointer_pos {
                                    if lane_rect.contains(pos) {
                                        ui.painter().rect_stroke(lane_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                        // A MIDI clip being dragged shows
                                        // exactly where it will land if
                                        // dropped here right now: snapped to
                                        // the grid and clamped to t=0, the
                                        // same computation `move_midi_clip`
                                        // will actually apply on release —
                                        // so the preview never lies.
                                        if let Some(len) = dragging_clip_len {
                                            let raw_beat = view.x_to_beat(lane_rect, pos.x);
                                            let snapped = snap_beat(raw_beat.max(0.0), self.grid_division, self.snap_enabled);
                                            let x0 = view.beat_to_x(lane_rect, snapped);
                                            let x1 = view.beat_to_x(lane_rect, snapped + len);
                                            let preview_rect =
                                                egui::Rect::from_min_max(egui::pos2(x0, lane_rect.top() + 2.0), egui::pos2(x1, lane_rect.bottom() - 1.0));
                                            let preview_painter = ui.painter().with_clip_rect(lane_rect);
                                            preview_painter.rect_filled(preview_rect, 2.0, theme::palette().midi_clip_fill.gamma_multiply(0.55));
                                            preview_painter.rect_stroke(preview_rect, 2.0, egui::Stroke::new(1.5_f32, theme::palette().midi_clip_fill));
                                        }
                                        if pointer_released {
                                            drop_target = Some((i, lane_rect));
                                        }
                                    }
                                }
                            }
                        });

                        ui.separator();
                    }

                    // The "add channel" slot always sits right after the
                    // last channel, in the middle of where the next one
                    // will appear, laid out exactly like a real channel row
                    // (knob/name/mute columns, then a lane) so it reads as
                    // a preview of that shape rather than a generic button.
                    // The "+" sits specifically in the name column — where
                    // the new channel's instrument name will appear — to
                    // make clear what clicking it is for.
                    let add_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                        ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::hover());

                        ui.menu_button("+ Add", |ui| {
                            instrument_picker_ui(ui, |slot| new_channel_slot = Some(slot));
                        });

                        ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Sense::hover());

                        let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT - 8.0);
                        let (lane_rect, _) = ui.allocate_exact_size(lane_size, egui::Sense::hover());
                        ui.painter().rect_filled(lane_rect, 2.0, visuals.extreme_bg_color);
                    });
                    ui.painter().rect_stroke(add_rect.shrink(3.0), 4.0, egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()));

                    if self.dragging.is_some() {
                        if let Some(pos) = pointer_pos {
                            if add_rect.contains(pos) {
                                ui.painter().rect_stroke(add_rect.shrink(3.0), 4.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                if pointer_released {
                                    drop_on_add_slot = true;
                                }
                            }
                        }
                    }
                });
            self.channels_scroll_y = scroll_output.state.offset.y;

            if let Some(beats) = seek_to {
                self.playhead_beats = beats;
                if let Some(audio) = &self.audio {
                    audio.seek(beats);
                }
            }
            if let Some((idx, drop_lane_rect)) = drop_target {
                match self.dragging.take() {
                    Some(DragPayload::Wav(path)) => self.load_wav_as_sampler(idx, &path),
                    Some(DragPayload::Instrument(kind)) => self.change_instrument(idx, kind),
                    Some(DragPayload::MidiInstance { source_channel_idx, instance_id }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        self.move_midi_instance(source_channel_idx, instance_id, idx, beat);
                    }
                    Some(DragPayload::MidiFromLibrary(midi_id)) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        self.create_midi_instance(idx, midi_id, beat);
                    }
                    // An instrument plugin drops onto a channel row just
                    // like the bundled Sampler/Additive Synth. An effect
                    // (LADSPA, or a non-instrument CLAP plugin) has no
                    // audio input so it can't become a channel's
                    // instrument — dropped here instead of on the bottom
                    // panel's own chain widget, it selects this channel
                    // (so its chain becomes visible) and appends straight
                    // onto the end of its chain, combining what would
                    // otherwise be a select-then-drag-again into one drag.
                    Some(DragPayload::Plugin(plugin)) => match &plugin {
                        AnyPluginInfo::Clap(info) if info.is_instrument => {
                            self.change_instrument_to_clap_plugin(idx, &info.path, &info.plugin_id, &info.name);
                        }
                        _ => {
                            self.select_channel(idx);
                            if let Some(track) = self.channels.get(idx).map(|c| c.track.clone()) {
                                self.add_effect_to_chain(&track.effects, &plugin);
                            }
                        }
                    },
                    // A routing connection only means anything dropped on
                    // a mixer dot (handled separately, after the mixer
                    // panel below) — dropped on a channel's timeline lane
                    // instead, it's just discarded.
                    Some(DragPayload::RouteConnection { .. }) => {}
                    None => {}
                }
            }
            if let Some(slot) = new_channel_slot {
                self.add_channel(slot);
            }
            if drop_on_add_slot {
                match self.dragging.take() {
                    Some(DragPayload::Wav(path)) => {
                        let idx = self.add_channel(InstrumentKind::Sampler);
                        self.load_wav_as_sampler(idx, &path);
                    }
                    Some(DragPayload::Instrument(kind)) => {
                        self.add_channel(kind);
                    }
                    // Dropping a MIDI instance or a fresh library clip on
                    // the add-slot isn't a supported move — there's no
                    // channel there yet to receive it, so it simply stays
                    // (or, for an instance, isn't removed from its source
                    // until `move_midi_instance` runs).
                    Some(DragPayload::MidiInstance { .. }) => {}
                    Some(DragPayload::MidiFromLibrary(_)) => {}
                    // An instrument plugin creates a brand-new channel,
                    // same as dragging Sampler/Additive Synth here; an
                    // effect plugin still has nowhere to go on this slot.
                    Some(DragPayload::Plugin(plugin)) => {
                        if let AnyPluginInfo::Clap(info) = &plugin {
                            if info.is_instrument {
                                self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                            }
                        }
                    }
                    Some(DragPayload::RouteConnection { .. }) => {}
                    None => {}
                }
            }
            if let Some((idx, slot)) = change_instrument_action {
                self.change_instrument(idx, slot);
            }
            if let Some(idx) = remove_channel_idx {
                self.remove_channel(idx);
            }
            if let Some(idx) = open_and_focus {
                self.select_channel(idx);
                for (j, c) in self.channels.iter_mut().enumerate() {
                    c.show_editor = j == idx && !matches!(c.slot, InstrumentSlot::Empty);
                }
                if let Some(c) = self.channels.get(idx) {
                    if !matches!(c.slot, InstrumentSlot::Empty) {
                        focus_viewport = Some(instrument_viewport_id(c.id));
                    }
                }
            }
            if let Some(idx) = select_channel_idx {
                self.select_channel(idx);
            }
            if let Some((idx, beat)) = place_new_midi_at {
                let new_id = self.create_midi_clip();
                self.create_midi_instance(idx, new_id, beat);
                open_piano_roll_for = Some(new_id);
            }
            if let Some(midi_id) = open_piano_roll_for {
                // Only one piano roll open at a time, same as the
                // instrument editors — close every other clip's.
                for c in &mut self.midi_library {
                    let is_target = c.id == midi_id;
                    c.show_piano_roll = is_target;
                    if is_target {
                        c.needs_scroll_reset = true;
                    }
                }
                focus_piano_roll_viewport = Some(piano_roll_viewport_id(midi_id));
            }
            if switch_to_midi_tab {
                self.left_tab = LeftTab::Midi;
            }
        });

        if pointer_released {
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
            let routes_to_master = channel.route_targets.iter().any(|t| matches!(t, RouteTarget::Master));
            let route_targets: Vec<Arc<audio::TrackHandle>> = channel
                .route_targets
                .iter()
                .filter_map(|t| match t {
                    RouteTarget::Master => None,
                    RouteTarget::Channel(id) => track_by_id.get(id).cloned(),
                })
                .collect();
            channel.track.set_routes_to_master(routes_to_master);
            channel.track.set_route_targets(route_targets);
            channel.track.set_midi_notes(channel.midi_instances.iter().flat_map(|inst| instance_notes(inst, &self.midi_library, beats_per_bar)).collect());
        }
    }
}

/// Every note `instance` actually plays, in absolute song beats, within
/// its `[trim_start, trim_start + length)` window into the referenced
/// clip, shifted so the window's start lands at `instance.start_beat`.
/// Empty if the clip no longer exists.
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
                if clip_beat >= instance.trim_start && clip_beat < window_end {
                    out.push(audio::PlacedMidiNote {
                        note: n.note,
                        start_beat: instance.start_beat + (clip_beat - instance.trim_start),
                        length_beats: n.length_beats,
                        velocity: n.velocity,
                    });
                }
            }
        }
        out
    } else {
        clip.notes
            .iter()
            .filter(|n| n.start_beat >= instance.trim_start && n.start_beat < window_end)
            .map(|n| audio::PlacedMidiNote {
                note: n.note,
                start_beat: instance.start_beat + (n.start_beat - instance.trim_start),
                length_beats: n.length_beats,
                velocity: n.velocity,
            })
            .collect()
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

/// Regression coverage for the channel-lane MIDI instance interactions
/// (position/grow/shrink via drag) — added alongside the bugs they
/// caught rather than after the fact, so this file is the record of
/// "what already broke once" as the app grows. New drag/resize bugs
/// should get a case here the same way; a case that would have caught a
/// real interaction bug (not just restated the implementation) is worth
/// more than one that merely mirrors the code.
#[cfg(test)]
mod midi_instance_drag_tests {
    use super::*;

    fn test_view_and_rect() -> (TimelineView, egui::Rect) {
        // 100 beats visible across 1000px -> 1 beat == 10.0 px, scrolled
        // to 0 — makes expected pixel math trivial to check by hand in
        // each test below.
        (TimelineView::new(100.0, 0.0, 1.0), egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0)))
    }

    fn instance_at(id: u64, midi_id: u64, start_beat: f32, length: Option<f32>) -> MidiClipInstance {
        MidiClipInstance { id, midi_id, start_beat, trim_start: 0.0, length }
    }

    // --- hit_test_instance_edges: this exact tolerance/containment logic
    // is what silently broke resize-from-the-right-edge earlier this
    // session (an exclusive `beat < end` pre-filter made the precise
    // right edge unreachable) — pin its behavior at the boundaries.

    #[test]
    fn hit_test_finds_right_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // Instance spans beats [2, 6) -> pixels [20, 60).
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(60.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::RightEdge(1))), "expected RightEdge exactly at the boundary pixel, got {:?}", hit.is_some());
    }

    #[test]
    fn hit_test_finds_left_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(20.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::LeftEdge(1))));
    }

    #[test]
    fn hit_test_finds_body_between_the_edges() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(40.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::Body(1))));
    }

    #[test]
    fn hit_test_finds_nothing_in_the_gap_between_instances() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 0.0, Some(2.0)), instance_at(2, 100, 5.0, Some(2.0))];
        // Gap is beats [2, 5) -> pixels [20, 50); well clear of both
        // instances' own edge tolerance.
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(35.0, 20.0), &midi_library, 4.0);
        assert!(hit.is_none());
    }

    // --- effective_length / auto-grow vs. pinned: the "grow while
    // adding notes, then stop growing the instant a user shortens it"
    // behavior the auto-grow bug fix implemented.

    #[test]
    fn unpinned_instance_tracks_the_clips_current_length() {
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        let midi_library = vec![clip.clone()];
        let inst = instance_at(1, 100, 0.0, None);
        assert_eq!(inst.effective_length(&midi_library, 4.0), 4.0, "empty clip should report one bar");

        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 9.0, velocity: 100 });
        let midi_library = vec![clip];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 12.0, "an unpinned instance should grow to the clip's new content length");
    }

    #[test]
    fn pinned_instance_ignores_further_clip_growth() {
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 2.0, velocity: 100 });
        let inst = instance_at(1, 100, 0.0, Some(3.0));
        let midi_library = vec![clip.clone()];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 3.0, "a pinned instance should report exactly the pinned length");

        clip.notes.push(piano_roll::MidiNote { id: 2, note: 60, start_beat: 0.0, length_beats: 20.0, velocity: 100 });
        let midi_library = vec![clip];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 3.0, "growing the clip's own content must not move a pinned instance's length");
    }

    // --- resize_left_result / resize_right_result: the pure arithmetic
    // behind dragging an instance's edges, extracted specifically so
    // this suite doesn't need a live egui pointer to exercise it.

    #[test]
    fn resize_right_extends_length_by_the_dragged_delta() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 2.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let new_length = resize_right_result(&state, 3.0, 2, true, f32::MAX);
        assert_eq!(new_length, 7.0);
    }

    #[test]
    fn resize_right_extend_is_capped_at_max_length_without_a_loop() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 0.0, orig_trim_start: 0.0, orig_length: 4.0 };
        // Dragging far past what an un-looped clip's own content
        // supports must clamp, not silently do nothing (the earlier
        // "always moves instead of resizing" symptom looked exactly
        // like this from the outside).
        let new_length = resize_right_result(&state, 100.0, 2, true, 4.0);
        assert_eq!(new_length, 4.0);
    }

    #[test]
    fn resize_right_shrink_is_not_capped_by_max_length() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 0.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let new_length = resize_right_result(&state, -2.0, 2, true, 4.0);
        assert_eq!(new_length, 2.0, "shrinking should always work regardless of the clip's own content cap");
    }

    #[test]
    fn resize_left_moves_start_and_trim_together_and_shrinks_length() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeLeft, orig_start_beat: 2.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let (new_start, new_trim_start, new_length) = resize_left_result(&state, 1.0, 2, true);
        assert_eq!(new_start, 3.0);
        assert_eq!(new_trim_start, 1.0);
        assert_eq!(new_length, 3.0, "the end must stay put: length shrinks by exactly the start's delta");
    }

    #[test]
    fn resize_left_cannot_push_trim_start_negative() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeLeft, orig_start_beat: 2.0, orig_trim_start: 1.0, orig_length: 4.0 };
        // Dragging left far enough to ask for more of the clip than
        // exists before its own trim point must clamp at trim_start ==
        // 0 (reading before the clip's beat 0 isn't possible), not go
        // negative — start_beat is locked to the same delta, so it
        // floors at orig_start_beat - orig_trim_start, not all the way
        // to wherever the drag itself reached.
        let (new_start, new_trim_start, _) = resize_left_result(&state, -10.0, 2, true);
        assert_eq!(new_trim_start, 0.0);
        assert_eq!(new_start, 1.0);
    }
}
