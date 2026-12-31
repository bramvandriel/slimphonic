mod actions;
mod audio;
mod audio_backend;
mod audio_input;
mod audio_role;
mod automation;
mod automation_override;
mod fonts;
// `biquad`/`fft` are separate crates (shared with the plugins), not
// modules here.
mod app_ab;
#[cfg(test)]
mod app_ab_tests;
mod app_automation;
mod app_autosave;
mod app_bake;
mod app_bus_hardware;
mod app_busy;
#[cfg(test)]
mod app_busy_tests;
mod app_clip_audio;
mod app_clip_play;
mod app_clip_preview;
mod app_clips;
mod app_command_line;
#[cfg(test)]
mod app_command_line_tests;
#[cfg(test)]
mod app_edit_gate_tests;
mod app_effect_move;
mod app_eraser;
mod app_export;
mod app_follow;
mod app_freeze;
mod app_groovebox;
mod app_groovebox_play;
mod app_groovebox_song;
#[cfg(test)]
mod app_groovebox_song_tests;
mod app_grouping;
mod app_inputs;
mod app_keys;
mod app_link_sync;
#[cfg(test)]
mod app_link_sync_tests;
mod app_listen;
#[cfg(test)]
mod app_listen_tests;
mod app_locks;
#[cfg(test)]
mod app_locks_tests;
mod app_log;
mod app_meter_bridge;
#[cfg(test)]
mod app_meter_bridge_tests;
mod app_midi;
mod app_midi_links;
mod app_midi_record;
mod app_midi_sync;
mod app_missing;
mod app_online_libraries;
mod app_pieces_watch;
#[cfg(test)]
mod app_pieces_watch_tests;
mod app_plugin_host;
mod app_presence;
#[cfg(test)]
mod app_presence_tests;
mod app_project_io;
mod app_routing;
mod app_rt_raise;
mod app_sample_folders;
mod app_samples;
#[cfg(test)]
mod app_save_undo_tests;
mod app_sections;
mod app_self_test;
mod app_session_marker;
#[cfg(test)]
mod app_session_marker_tests;
mod app_slice_kit;
mod app_smoke;
mod app_state;
mod app_tempo_menu;
mod app_tempo_row;
mod app_tracks;
mod app_transport;
mod app_undo;
mod app_versions;
#[cfg(test)]
mod app_versions_tests;
mod app_web_catalog;
mod atomic_value;
mod clap_host;
mod clip_mix;
mod clip_placement;
mod clip_time;
mod clock_drift;
mod collab;
mod computer_keyboard;
mod controls;
mod correlation;
mod crash_record;
mod data_housekeeping;
#[cfg(test)]
mod data_housekeeping_tests;
mod decoded_audio;
#[cfg(test)]
mod docs_map_tests;
mod edit_history;
mod editor_window;
mod effects;
mod embedded_gui;
mod encoders;
mod env_switch;
mod export_pipeline;
mod fd_waker;
mod file_kind;
mod grid_assist;
mod gui_wake;
mod hardware_latency;
mod headless_frame;
mod instrument;
mod key_set;
#[cfg(test)]
mod keyboard_chord_tests;
mod ladspa;
mod lane_owner;
mod link_sync;
mod live_events;
mod load_safety;
mod lock;
#[cfg(test)]
mod lock_discipline_tests;
mod loop_range;
mod meter_bridge;
mod metering;
mod midi;
mod midi_clip;
mod midi_file;
mod midi_generator;
mod midi_links;
mod midi_performance;
mod midi_sync;
mod midi_take;
mod missing_plugin;
mod name_color;
mod names;
mod natural_order;
mod note_input;
mod note_log;
mod note_queue;
mod one_shot;
mod online_libraries;
mod oversampling;
mod param_mirror;
mod param_undo;
mod parameters;
mod piano_roll;
mod platform;
mod plugin_callback_guard;
mod plugin_category;
mod plugin_channels;
#[cfg(test)]
mod plugin_channels_tests;
mod plugin_file_drop;
mod plugin_files;
mod plugin_format;
mod plugin_gui;
mod plugin_host;
#[cfg(test)]
mod plugin_host_tests;
mod plugin_key;
mod plugin_library;
mod plugin_lifecycle;
mod plugin_log;
mod plugin_prefs;
mod plugin_readouts;
mod plugin_restart;
mod plugin_run_loop;
mod plugin_sandbox;
mod plugin_sleep;
mod plugin_source;
mod polled_cache;
mod presets;
mod project;
mod published;
mod routing_graph;
mod rt_priority;
mod sample_analysis;
mod sample_preview;
mod sections;
mod selection;
mod settings;
mod slice_export;
mod song_swing;
mod soundfont;
mod soundfont_item;
#[cfg(test)]
mod soundfont_item_tests;
mod soundfont_missing;
#[cfg(test)]
mod source_audit;
mod span_edit;
mod spectrum;
mod starter_pack;
mod swing;
mod take_drift;
mod take_timing;
mod take_writer;
mod taper;
mod tempo_estimate;
mod tempo_map;
mod tempo_tap;
mod texts;
mod theme;
mod thread_pool;
mod time;
#[cfg(test)]
mod time_audit;
mod time_signature;
mod track_hierarchy;
mod track_layout;
mod track_selection;
mod transport_fields;
mod ui;
mod versioned;
mod vst3_host;
mod waveform_overview;
mod web_catalog;

use crate::clip_placement::{PlacedClip, Placement};
use crate::ui::icons;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

/// How often the unsaved-changes indicator re-fingerprints the session
/// model.
const DIRTY_CHECK_INTERVAL_SECS: f64 = 0.25;

pub(crate) const KNOB_SIZE: f32 = 28.0;

/// Fixed so every lane starts at the same x and the ruler can reserve it.
const NAME_COL_WIDTH: f32 = 92.0;
const NAME_MAX_CHARS: usize = 11;
const MUTE_COL_WIDTH: f32 = 24.0;
/// The Tracks pane's Input pan and Input gain knobs, side by side in one
/// column (Mixer order: Pan first): their size and the gap between them
/// (room for both automation rings, `width / 2 + 2` each, without
/// touching).
const INPUT_KNOB_SIZE: ui::KnobSize = ui::KnobSize::S;
const INPUT_KNOB_GAP: f32 = 4.0;
const INPUT_KNOB_COL_WIDTH: f32 = 2.0 * INPUT_KNOB_SIZE.px() + INPUT_KNOB_GAP;
/// The empty strip at every row's left edge, where the track hierarchy's
/// indentation is drawn; a press there is the row background's. With the
/// input knobs' column it spans 44 px, so the knobs' right edge, the
/// names and the lanes keep their x.
const HEADER_GUTTER_WIDTH: f32 = 14.0;
/// The gap between two indentation bars: a track at depth `d` draws `d`
/// bars side by side in `HEADER_GUTTER_WIDTH` (plan 1.9,
/// `ui/tracks/indent.rs`), each `TrackLayoutConfig::indent_bar_width`
/// wide, this far apart so neighbouring levels read as separate bars.
const INDENT_BAR_GAP: f32 = 2.0;
/// Ruler height; the mixer reserves the same space above its rows.
const RULER_HEIGHT: f32 = 20.0;
/// One text size everywhere; headings differ by weight only. `pub(crate)`
/// so plugin-panel code (`ui/widgets/panes.rs`'s `pane_heading`, etc.) can read
/// the exact same value rather than duplicating the literal.
pub(crate) const UI_FONT_SIZE: f32 = 13.0;

/// Every volume knob shares this range: 0..120%, unity at 100%.
const DEFAULT_VOLUME: f32 = 100.0;
const VOLUME_MAX: f32 = 120.0;
const DEFAULT_PAN: f32 = 50.0; // center

/// Only these time signatures; nothing reasons about odd ones yet.
/// The Top menu's meters; a bar is `time_signature::quarters_per_bar`
/// of each (6/8 = 3 quarters, 7/8 = 3.5).
const TIME_SIG_PRESETS: [(u32, u32); 7] = [(2, 4), (3, 4), (4, 4), (5, 4), (6, 8), (7, 8), (12, 8)];
/// Snap-grid resolutions, "1/N" (binary for straight, others for
/// triplets). Shared with the piano roll.
pub(crate) const GRID_OPTIONS: [u32; 7] = [1, 2, 3, 4, 6, 8, 12];
/// [`grid_option_label`] of each of [`GRID_OPTIONS`], for a knob stepping them.
pub(crate) const GRID_LABELS: [&str; 7] = ["1/1", "1/2", "1/3", "1/4", "1/6", "1/8", "1/12"];
/// The grid a new project or a fresh start opens with: one beat (Bram, 2026-10-30).
pub(crate) const DEFAULT_GRID_DIVISION: u32 = 1;
/// Buffer sizes offered in the Audio popup; `None` = device default.
const BUFFER_SIZE_OPTIONS: [Option<u32>; 7] = [
    None,
    Some(64),
    Some(128),
    Some(256),
    Some(512),
    Some(1024),
    Some(2048),
];
/// How long a pop-out window keeps re-requesting focus after (re)opening
/// — one request isn't reliable (see `SlimphonicApp::send_editor_focus`).
pub(crate) const VIEWPORT_FOCUS_RETRY_SECS: f64 = 0.5;

pub(crate) fn grid_option_label(division: u32) -> String {
    format!("1/{division}")
}

/// A piano roll's standalone "audition this clip" playback (see
/// `step_clip_preview`): fires note-on/off directly on the track on a
/// wall-clock timer, independent of the transport.
struct ClipPreview {
    clip_id: u64,
    /// The track the clip previews on: an Instrument, or a Group whose
    /// instruments all sound.
    track_id: u64,
    /// Each instrument that target plays through.
    handles: Vec<Arc<audio::TrackHandle>>,
    /// `SlimphonicApp::ui_time` when the current loop iteration's beat 0
    /// last occurred.
    loop_start_time: f64,
    /// Beats into the current loop iteration as of the last step; starts
    /// slightly negative so a note at beat 0 fires.
    cursor_beat: f32,
    /// Pitches sounding because of this preview, with their release beat.
    sounding: Vec<app_clip_preview::SoundingNote>,
    /// The clip's performed, swung notes, on the preview's content axis.
    notes: app_clip_preview::AloneNotes,
    /// A Listen press on a placement: `notes` are its song-beat notes and this the stretch
    /// they play once; none for the audition's looping clip content.
    placed: Option<app_clip_preview::PlacedSpan>,
}

/// One placement of a library MIDI clip on a track's lane. Its position
/// and trimmed window are the shared `Placement` (`clip_placement.rs`),
/// reachable as `inst.start_beat` etc. through `Deref`.
#[derive(Clone)]
struct MidiClipInstance {
    /// Stable identity of this placement.
    id: u64,
    midi_id: u64,
    placement: Placement,
}

/// `Deref`/`DerefMut` to the embedded `Placement` for every instance
/// kind, so `inst.start_beat` reads and writes the shared field.
macro_rules! placed_clip {
    ($ty:ident $({ $($extra:tt)* })?) => {
        impl std::ops::Deref for $ty {
            type Target = Placement;
            fn deref(&self) -> &Placement {
                &self.placement
            }
        }
        impl std::ops::DerefMut for $ty {
            fn deref_mut(&mut self) -> &mut Placement {
                &mut self.placement
            }
        }
        impl PlacedClip for $ty {
            fn id(&self) -> u64 {
                self.id
            }
            fn set_id(&mut self, id: u64) {
                self.id = id;
            }
            fn placement(&self) -> &Placement {
                &self.placement
            }
            fn placement_mut(&mut self) -> &mut Placement {
                &mut self.placement
            }
            $($($extra)*)?
        }
    };
}
placed_clip!(MidiClipInstance);
placed_clip!(SampleClipInstance {
    /// A clip stretched to the song tempo is fixed in beats (its ratio follows the tempo); every
    /// other keeps the seconds of its trim and length.
    fn set_start(&mut self, start: f32, map: &tempo_map::TempoMap) {
        if self.stretch == clip_mix::ClipStretch::ToTempo {
            self.placement.start_beat = start;
        } else {
            self.placement.move_start_on_map(start, map);
        }
    }
});
placed_clip!(AutomationClipInstance);

impl MidiClipInstance {
    /// The pinned length, or the clip's current length minus the trim; one bar when the clip
    /// is not there (a waiting stub).
    fn effective_length(
        &self,
        midi_library: &[crate::midi_clip::MidiClip],
        beats_per_bar: f32,
    ) -> f32 {
        let natural = midi_library
            .iter()
            .find(|c| c.id == self.midi_id)
            .map(|c| c.length_beats(beats_per_bar));
        self.placement.effective_length_of(natural, beats_per_bar)
    }
}

/// A named sample in the project's shared library, referenced by
/// `SampleClipInstance`s (deduped by path); renaming it renames every
/// placement.
#[derive(Clone)]
struct SampleLibraryClip {
    id: u64,
    name: String,
    path: PathBuf,
    /// Real playback duration in seconds, so an untrimmed instance keeps
    /// its true length at any tempo (`natural_length_beats`); an instance
    /// may be resized past it (silence follows). An
    /// exact decode from the container's own header when it reports a
    /// frame count (WAV/AIFF/MP4); otherwise a placeholder corrected
    /// once `overview` lands (`app_samples::poll_waveform_overviews`) --
    /// pinned instances keep their beats, so this correction never
    /// resizes them.
    natural_length_secs: f32,
    /// The sample's own tempo, when known (an ACID chunk, or a loop the import's estimate
    /// recognised). `None` is a real state: "Stretch to song tempo" is then unavailable.
    tempo_bpm: Option<f32>,
    /// The fixed-density per-channel overview drawn inside each placed
    /// instance (`plans/20260919.WaveformLodAndInlineAutomation.md` Part
    /// A); `None` until the background worker's reply lands -- the clip
    /// still draws its box, border and name meanwhile.
    overview: Option<waveform_overview::WaveformOverview>,
    /// `(rate, frames)` of the decoded original, set when a render reply carries it (the
    /// file as the engine reads it); `None` until then. Not saved.
    original_frames: Option<(u32, usize)>,
}

/// One placement of a library sample on a Sample or Recording track's
/// lane, played by the clip player; `trim_start` is where in the sample it
/// starts. Untrimmed it follows the sample's natural length
/// (so the tempo); an edge drag pins it. Its place in
/// `Track::sample_instances` is its stacking order, later on top; the fades
/// and gain are read through `clip_mix::resolve_clips`.
#[derive(Clone)]
struct SampleClipInstance {
    id: u64,
    sample_id: u64,
    placement: Placement,
    fade_in: clip_mix::ClipFade,
    fade_out: clip_mix::ClipFade,
    /// Clip gain in dB, `clip_mix::MIN_GAIN_DB..=MAX_GAIN_DB`.
    gain_db: f32,
    /// Played-length / original-length, rendered from the original sample.
    stretch: clip_mix::ClipStretch,
    /// False: a silent clip, never heard, covering nothing and not drawn on the lane
    /// (`clip_mix::resolve_track_with` leaves it out).
    plays: bool,
    /// Plays its part of the sample backwards; the placement's trim then counts from the
    /// sample's end (`flip`).
    reversed: bool,
    edits: clip_mix::ClipEdits,
    /// Brings the whole sample to a target level, trimmed or not: a gain on top of `gain_db`
    /// (`ClipAudio::normalize_gain`). `None` is Off.
    normalize: Option<sample_asset::NormalizeMode>,
}

impl SampleLibraryClip {
    /// The length in beats at `tempo_bpm` once stretched by `ratio` (1 = the sample as it
    /// is): the one place a library length becomes beats.
    fn natural_length_beats(&self, ratio: f64, tempo_bpm: f32) -> f32 {
        clip_mix::beats_of_secs(self.source_secs(ratio), tempo_bpm)
    }

    /// The seconds of source at `ratio`: the lane, the engine and every length read it
    /// here (`clip_mix::stretched_source_secs`).
    fn source_secs(&self, ratio: f64) -> f64 {
        clip_mix::stretched_source_secs(self.natural_length_secs, self.original_frames, ratio)
    }

    /// Whether a clip of it can be reversed (`sample_asset::reversible`).
    fn reversible(&self) -> bool {
        match self.original_frames {
            Some((rate, frames)) => sample_asset::reversible(frames, rate),
            // The overview's length, rounded up to whole buckets: just under the limit reads as
            // the limit. An exact minute is settled by its decode.
            None => f64::from(self.natural_length_secs) <= sample_asset::REVERSIBLE_MAX_SECS,
        }
    }
}

impl SampleClipInstance {
    /// A clip that plays its sample as it is.
    fn new(id: u64, sample_id: u64, placement: Placement) -> Self {
        Self {
            id,
            sample_id,
            placement,
            fade_in: Default::default(),
            fade_out: Default::default(),
            gain_db: 0.0,
            stretch: Default::default(),
            plays: true,
            reversed: false,
            edits: Default::default(),
            normalize: None,
        }
    }

    /// Played length over the sample's: the stretch times what a tape-like tune makes of it. Every
    /// length of the clip is read through it. At the song tempo where the clip starts: a
    /// `ToTempo` clip stretches by the ratio there, then plays position-only
    /// (`TempoMap::drawn_len_beats`).
    fn played_ratio(&self, sample_bpm: Option<f32>, map: &tempo_map::TempoMap) -> f64 {
        let local_bpm = map.bpm_at(f64::from(self.placement.start_beat)) as f32;
        let stretch = self.stretch.ratio(sample_bpm, local_bpm);
        clip_mix::playable_ratio(stretch * self.edits.tape_factor())
    }

    /// Gives the clip `edits`, the tune within its range and, as on tape, no further than the
    /// length can follow. The start stays; trim and length scale, so the same part plays.
    fn set_edits(&mut self, mut edits: clip_mix::ClipEdits, map: &tempo_map::TempoMap) {
        let range = clip_mix::ClipEdits::TUNE_RANGE;
        edits.tune_cents = edits.tune_cents.clamp(*range.start(), *range.end());
        edits.keep_length |= self.stretch == clip_mix::ClipStretch::ToTempo;
        if !edits.keep_length {
            // Not to tempo, so the ratio needs none.
            let stretch = self.stretch.ratio(None, 0.0);
            let reaching = |ratio: f64| 1200.0 * (stretch / ratio).log2();
            let limits = clip_mix::STRETCH_RATIO_RANGE;
            let lowest = reaching(*limits.end()).ceil() as i32;
            let highest = reaching(*limits.start()).floor() as i32;
            edits.tune_cents = edits.tune_cents.clamp(lowest, highest);
        }
        // A clip stretched to tempo is never as on tape: its scale is 1 at any sample tempo.
        let before = self.played_ratio(None, map);
        self.edits = edits;
        let scale = (self.played_ratio(None, map) / before) as f32;
        self.placement.trim_start *= scale;
        if let clip_placement::PlacementLength::Pinned(length) = &mut self.placement.length {
            *length *= scale;
        }
    }

    /// The length the lane draws, in map beats: the stored (or natural) length is beats at the
    /// tempo of the clip's start, fixed in seconds, so on a ramp it spans more or fewer beats.
    fn length_beats(&self, sample_library: &[SampleLibraryClip], map: &tempo_map::TempoMap) -> f32 {
        let local = self.local_length_beats(sample_library, map);
        map.drawn_len_beats(f64::from(self.placement.start_beat), f64::from(local)) as f32
    }

    /// The length as stored: beats at the tempo of the clip's start, before the map draws it.
    fn local_length_beats(
        &self,
        sample_library: &[SampleLibraryClip],
        map: &tempo_map::TempoMap,
    ) -> f32 {
        self.placement.effective_length_of(
            self.natural_beats(sample_library, map),
            clip_placement::MISSING_CLIP_BEATS,
        )
    }

    /// The most the right edge may drag this clip to, in map beats: the audio from the trim
    /// to its end, drawn as `length_beats` draws it (none while the sample is missing).
    fn audio_end_length(
        &self,
        sample_library: &[SampleLibraryClip],
        map: &tempo_map::TempoMap,
    ) -> Option<f32> {
        let left = self.natural_beats(sample_library, map)? - self.placement.trim_start;
        let start = f64::from(self.placement.start_beat);
        Some(map.drawn_len_beats(start, f64::from(left.max(0.0))) as f32)
    }

    /// The whole sample's length in beats at the tempo of the clip's start, stretch included.
    fn natural_beats(
        &self,
        sample_library: &[SampleLibraryClip],
        map: &tempo_map::TempoMap,
    ) -> Option<f32> {
        let local_bpm = map.bpm_at(f64::from(self.placement.start_beat)) as f32;
        let c = sample_library.iter().find(|c| c.id == self.sample_id)?;
        let ratio = self.played_ratio(c.tempo_bpm, map);
        Some(c.natural_length_beats(ratio, local_bpm))
    }

    /// Turns `reversed` over, the clip in its place with the same part of the sample: the trim
    /// moves to the other end, and a box longer than its audio first shrinks to it. A clip with
    /// no audio in its box keeps its placement.
    fn flip(&mut self, sample_library: &[SampleLibraryClip], map: &tempo_map::TempoMap) {
        self.reversed = !self.reversed;
        let Some(natural) = self.natural_beats(sample_library, map) else {
            return;
        };
        let left = natural - self.placement.trim_start;
        let audible = self.local_length_beats(sample_library, map).min(left);
        // An untrimmed clip that follows its sample goes on following it.
        let whole = self.placement == Placement::at(self.placement.start_beat);
        if audible > 0.0 && !whole {
            self.placement.length = clip_placement::PlacementLength::Pinned(audible);
            self.placement.trim_start = (left - audible).max(0.0);
        }
    }
}

/// One placement of a library automation clip on an Automation track's
/// lane (or inside a MIDI clip's own automation lane). The clip carries
/// no parameter reference, so placing it on another track changes what
/// it automates. Follows the clip's length until an edge is dragged.
#[derive(Clone)]
struct AutomationClipInstance {
    /// Stable identity of this placement.
    id: u64,
    clip_id: u64,
    placement: Placement,
}

impl AutomationClipInstance {
    fn effective_length(&self, automation_library: &[automation::AutomationLibraryClip]) -> f32 {
        let natural = automation_library
            .iter()
            .find(|c| c.id == self.clip_id)
            .map(|c| c.length_beats);
        self.placement
            .effective_length_of(natural, clip_placement::MISSING_CLIP_BEATS)
    }

    /// Whether the clip placed here is an LFO-macher's.
    fn is_generated(&self, automation_library: &[automation::AutomationLibraryClip]) -> bool {
        automation_library
            .iter()
            .any(|c| c.id == self.clip_id && c.is_generated())
    }

    /// The shortest this placement may be dragged to: its generator's fades
    /// in whole bars; none for a drawn clip.
    fn minimal_length(
        &self,
        automation_library: &[automation::AutomationLibraryClip],
        bar_beats: f32,
    ) -> Option<f32> {
        let lfo = automation_library
            .iter()
            .find(|c| c.id == self.clip_id)?
            .generator()?;
        Some(lfo.minimal_length_beats(bar_beats))
    }
}

pub(crate) use plugin_format::{scan_all_plugins, AnyPluginInfo, HostedKind};
pub(crate) use track_selection::Selection;

/// A library clip: what a placed instance's rename targets (renaming is
/// library-level).
#[derive(Clone, Copy, PartialEq, Debug)]
enum ClipRef {
    Midi(u64),
    Sample(u64),
    Automation(u64),
}

/// Which instance list a dragged placement came from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ClipKind {
    Midi,
    Sample,
    Automation,
}

/// What's being dragged, from wherever it started.
#[derive(Clone)]
enum DragPayload {
    Wav(PathBuf),
    /// An `.sfz` row of the Samples tab: makes a track of its own where it is let go.
    SoundFont(PathBuf),
    /// A folder row of the Samples tab, to drop on another folder there.
    SampleFolder(PathBuf),
    /// A cable pulled from a track's routing endpoint; carries the source
    /// id since a reorder can happen mid-drag.
    RouteConnection {
        source_track_id: u64,
    },
    /// A placed clip of any kind dragged off its lane.
    /// `grab_offset_beats`: where inside the instance the drag started, so
    /// the grabbed point stays under the cursor.
    Instance {
        kind: ClipKind,
        source: crate::lane_owner::LaneOwner,
        instance_id: u64,
        grab_offset_beats: f32,
    },
    MidiFromLibrary(u64),
    /// A `.mid` file from the Browser's Clips tab: dropping it on a lane that
    /// takes MIDI clips imports it and places it (`drop_midi_file`).
    MidiFile(PathBuf),
    /// A Browser template dragged out: dropping makes a fresh generator
    /// clip and places it.
    NewGenerator(crate::midi_generator::GeneratorKind),
    /// A fresh automation clip from the Clips browser.
    AutomationFromLibrary(u64),
    /// The Browser's LFO-macher template dragged out: dropping on an
    /// Automation lane makes a fresh generated clip and places it.
    NewLfoMacher,
    Plugin(AnyPluginInfo),
    /// A configured effect carried out of the MIDI and audio effects pane
    /// (`app_effect_move.rs`): dropping it on another track's row, strip or
    /// Master's pane moves it there, or copies it while the copy modifier is held.
    EffectSlot {
        from: EffectChainId,
        slot_id: u64,
        name: String,
    },
    /// A track dragged by its row background, name or an empty lane spot:
    /// the grabbed track, which moves with the rest of the selection as
    /// one block.
    TrackReorder {
        track_id: u64,
    },
}

/// The ghost text of a sample file drag, from any window that shows one.
pub(crate) fn sample_drag_text(path: &std::path::Path) -> String {
    let glyph = if file_kind::is_sound_font(path) {
        icons::SOUND_FONT
    } else {
        icons::SAMPLE
    };
    format!("{glyph} {}", sample_name(path))
}

fn sample_name(path: &std::path::Path) -> String {
    file_kind::sound_font_name(path)
}

impl SlimphonicApp {
    /// The one label of a drag payload: its glyph and a noun (the clip's or slot's name,
    /// "connection", "track") that the Status bar's "Dragging ..." line and the ghost use.
    pub(crate) fn drag_label(&self, payload: &DragPayload) -> (&'static str, String) {
        match payload {
            DragPayload::Wav(wav) => (icons::SAMPLE, sample_name(wav)),
            DragPayload::SoundFont(path) => (icons::SOUND_FONT, sample_name(path)),
            DragPayload::SampleFolder(path) => (icons::FOLD_CLOSED, sample_name(path)),
            DragPayload::Instance {
                kind: ClipKind::Midi,
                ..
            }
            | DragPayload::MidiFromLibrary(_)
            | DragPayload::MidiFile(_)
            | DragPayload::NewGenerator(_) => (icons::INSTRUMENT, self.dragged_midi_name(payload)),
            DragPayload::Instance {
                kind: ClipKind::Sample,
                source,
                instance_id,
                ..
            } => (
                icons::SAMPLE,
                self.dragged_sample_name(source, *instance_id),
            ),
            DragPayload::Instance {
                kind: ClipKind::Automation,
                ..
            }
            | DragPayload::AutomationFromLibrary(_)
            | DragPayload::NewLfoMacher => (icons::LINK, self.dragged_automation_name(payload)),
            DragPayload::Plugin(plugin) => {
                let glyph = if self.web_catalog.prefs.kind_of(plugin) == HostedKind::Instrument {
                    icons::INSTRUMENT
                } else {
                    icons::EFFECT
                };
                (glyph, plugin.display_name().to_string())
            }
            DragPayload::EffectSlot { name, .. } => (icons::EFFECT, name.clone()),
            DragPayload::RouteConnection { .. } => (icons::LINK, "connection".to_string()),
            DragPayload::TrackReorder { .. } => (icons::REORDER, "track".to_string()),
        }
    }
}

/// The bundled instruments' paths, baked in from the source tree; a
/// distributed build would resolve these relative to the install.
fn bundled_sampler_path() -> PathBuf {
    plugin_library::bundled_plugin("slimphonic_sampler").path()
}
const BUNDLED_SAMPLER_ID: &str = plugin_library::bundled_id("slimphonic_sampler");
fn bundled_triadic_synth_path() -> PathBuf {
    plugin_library::bundled_plugin("slimphonic_triadic_synth").path()
}
// Unchanged from the old "TriWave" name: a display rename doesn't move a
// stable id.
const BUNDLED_TRIADIC_SYNTH_ID: &str = plugin_library::bundled_id("slimphonic_triadic_synth");
/// Slim Luthier, the physical-modelling string instrument. Found by the
/// generic plugin scan like TriadicSynth (its directory is in
/// `clap_host::scan_roots`); the path is for loading it
/// directly (the tests).
#[cfg(test)]
fn bundled_luthier_path() -> PathBuf {
    plugin_library::bundled_plugin("slimphonic_luthier").path()
}
const BUNDLED_LUTHIER_ID: &str = plugin_library::bundled_id("slimphonic_luthier");
/// Bundled effect/instrument ids, used for the dedicated-panel dispatch in
/// `ui/effects_ui.rs`. Each must match `PLUGIN_ID` in that plugin's
/// `src/lib.rs`.
const BUNDLED_PARAMETRIC_EQ_ID: &str = plugin_library::bundled_id("slimphonic_parametric_eq");
const BUNDLED_DELAY_ID: &str = plugin_library::bundled_id("slimphonic_delay");
const BUNDLED_REVERB_ID: &str = plugin_library::bundled_id("slimphonic_reverb");
const BUNDLED_DRUMKIT_ID: &str = plugin_library::bundled_id("slimphonic_drumkit");
const BUNDLED_SOUNDFONT_ID: &str = plugin_library::bundled_id("slimphonic_soundfont");
/// The Slim Groovebox: the Drum Kit's own `.clap` and engine under a second id, so the
/// host can give it the step-sequencer panel; its kits are the Drum Kit's.
const BUNDLED_GROOVEBOX_ID: &str = "com.slimphonic.groovebox";
/// The Slim Piano: found by this id, however it was loaded (it is not in the bundled dirs).
const BUNDLED_PIANO_ID: &str = plugin_library::bundled_id("slimphonic_piano");
/// The Slim Wind Instruments: found by this id, however it was loaded.
const BUNDLED_WINDS_ID: &str = plugin_library::bundled_id("slimphonic_winds");
const BUNDLED_GATE_ID: &str = plugin_library::bundled_id("slimphonic_gate");
const BUNDLED_COMPRESSOR_ID: &str = plugin_library::bundled_id("slimphonic_compressor");
const BUNDLED_LIMITER_ID: &str = plugin_library::bundled_id("slimphonic_limiter");
const BUNDLED_WUMMSGEBER_ID: &str = plugin_library::bundled_id("slimphonic_wummsgeber");
const BUNDLED_SATURATION_ID: &str = plugin_library::bundled_id("slimphonic_saturation");
const BUNDLED_TRANSIENT_SHAPER_ID: &str = plugin_library::bundled_id("slimphonic_transient_shaper");
const BUNDLED_CHORUS_ID: &str = plugin_library::bundled_id("slimphonic_chorus");
const BUNDLED_FLANGER_ID: &str = plugin_library::bundled_id("slimphonic_flanger");
const BUNDLED_PHASER_ID: &str = plugin_library::bundled_id("slimphonic_phaser");
const BUNDLED_DEESSER_ID: &str = plugin_library::bundled_id("slimphonic_deesser");
const BUNDLED_STEREO_IMAGER_ID: &str = plugin_library::bundled_id("slimphonic_stereo_imager");
const BUNDLED_METER_BRIDGE_ID: &str = plugin_library::bundled_id("slimphonic_meter_bridge");
const BUNDLED_ZUIVER_ID: &str = plugin_library::bundled_id("slimphonic_zuiver");
/// A MIDI effect: on a track's MIDI effects chain, notes in and notes out.
const BUNDLED_ARPEGGIATORE_ID: &str = plugin_library::bundled_id("slimphonic_arpeggiatore");

/// The "Basic" entries quick-added from the Instruments tab. Sampler/
/// TriadicSynth are real bundled CLAP plugins; `Bus`/`Sample` load no
/// plugin and every caller special-cases them before `bundled_source`.
#[derive(Clone, Copy, PartialEq)]
enum InstrumentKind {
    Sampler,
    TriadicSynth,
    Bus,
    /// The basic Samples track: sample-clip playback, no input.
    Sample,
    /// A Samples track plus a bound external input and the recording
    /// workflow -- see `TrackKind::Recording`/`TrackKind::supports_
    /// sample_clips`.
    Recording,
    /// A reference track (`TrackKind::Reference`): a song to compare the mix against.
    Reference,
}

impl InstrumentKind {
    fn bundled_source(self) -> plugin_source::PluginSource {
        let (path, id) = match self {
            InstrumentKind::Sampler => (bundled_sampler_path(), BUNDLED_SAMPLER_ID),
            InstrumentKind::TriadicSynth => (bundled_triadic_synth_path(), BUNDLED_TRIADIC_SYNTH_ID),
            InstrumentKind::Bus => unreachable!(
                "Bus has no bundled plugin -- callers must special-case it before calling this"
            ),
            InstrumentKind::Sample => unreachable!(
                "Sample has no bundled plugin -- callers must special-case it before calling this"
            ),
            InstrumentKind::Recording => unreachable!(
                "Recording has no bundled plugin -- callers must special-case it before calling this"
            ),
            InstrumentKind::Reference => unreachable!(
                "Reference has no bundled plugin -- callers must special-case it before calling this"
            ),
        };
        plugin_source::PluginSource::clap(&path, id)
    }
    fn label(self) -> &'static str {
        match self {
            InstrumentKind::Sampler => "Sampler",
            InstrumentKind::TriadicSynth => "Triadic Synth",
            InstrumentKind::Bus => "Bus (no instrument)",
            InstrumentKind::Sample => "Samples track",
            InstrumentKind::Recording => "Recording track",
            InstrumentKind::Reference => "Reference track",
        }
    }
    /// The short name a track gets when named after this kind.
    fn track_name(self) -> &'static str {
        match self {
            InstrumentKind::Bus => "Bus",
            InstrumentKind::Sample => "Samples",
            InstrumentKind::Reference => "Reference",
            // An unconnected Recording track's default name; a connected
            // input renames it to "<icon> <input name>" instead
            // (`app_inputs::connect_track_input`).
            InstrumentKind::Recording => "Record",
            other => other.label(),
        }
    }
}

/// A hosted instrument's GUI-facing state, whatever its format: which
/// plugin it is, its controls (atomics shared with the audio-side
/// instance) and, for one that loads a sample (the Sampler), that
/// sample's path.
struct InstrumentHandle {
    source: plugin_source::PluginSource,
    display_name: String,
    controls: Vec<effects::EffectControl>,
    sample_path: Mutex<Option<PathBuf>>,
    /// The loaded preset or kit, as the preset bar shows it.
    bar: Mutex<ui::preset_ui::BarSnapshot>,
}

impl InstrumentHandle {
    /// The CLAP plugin id, empty for another format: what the bundled
    /// instruments' panels and presets key on, all of them CLAP.
    fn plugin_id(&self) -> &str {
        self.source.plugin_id().unwrap_or_default()
    }
}

/// What, if anything, is plugged into a track's instrument slot.
enum InstrumentSlot {
    Empty,
    Plugin(Arc<InstrumentHandle>),
    /// A plugin that was not found or failed to start: the track is silent,
    /// and the slot keeps what saves it back unchanged. `handle()` is `None`
    /// for it, so every site that means "a running instrument" skips it;
    /// the sites that mean "a plugin is here" match it explicitly.
    Missing {
        plugin: Arc<missing_plugin::MissingPlugin>,
        sample_path: Option<PathBuf>,
    },
}

impl InstrumentSlot {
    fn handle(&self) -> Option<&Arc<InstrumentHandle>> {
        match self {
            InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => None,
            InstrumentSlot::Plugin(handle) => Some(handle),
        }
    }

    /// Gives the running instrument, if any, the preset bar state it was saved with.
    fn keep_bar(&self, bar: &ui::preset_ui::BarSnapshot) {
        use lock::LockIgnorePoison;
        if let Some(handle) = self.handle() {
            *handle.bar.lock_ignore_poison() = bar.clone();
        }
    }

    fn missing(&self) -> Option<&Arc<missing_plugin::MissingPlugin>> {
        match self {
            InstrumentSlot::Missing { plugin, .. } => Some(plugin),
            _ => None,
        }
    }
}

/// A track's instrument editor viewport; `editor_generation` changes with
/// every instrument swap (`Track::reset_editor_for_new_instrument`).
fn instrument_viewport_id(track_id: u64, editor_generation: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("instrument_editor", track_id, editor_generation))
}

pub(crate) fn piano_roll_viewport_id(clip_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("piano_roll", clip_id))
}

/// Which effect chain: a track's audio or MIDI effects chain, by the
/// track's stable id, or Master's (which has no MIDI chain).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum EffectChainId {
    Track(u64),
    TrackMidi(u64),
    Master,
}

impl EffectChainId {
    /// Track `track`'s chain of `role`.
    pub(crate) fn track(track: u64, role: effects::EffectRole) -> Self {
        match role {
            effects::EffectRole::Audio => EffectChainId::Track(track),
            effects::EffectRole::Midi => EffectChainId::TrackMidi(track),
        }
    }

    /// The track that owns the chain; `None` for Master.
    pub(crate) fn track_id(self) -> Option<u64> {
        match self {
            EffectChainId::Track(id) | EffectChainId::TrackMidi(id) => Some(id),
            EffectChainId::Master => None,
        }
    }

    /// The song piece the chain is part of: its track's Sound, or the Master.
    pub(crate) fn piece(self) -> project::pieces::PieceName {
        match self.track_id() {
            Some(id) => project::pieces::PieceName::Sound(id),
            None => project::pieces::PieceName::Master,
        }
    }

    /// What the chain's slots are loaded as.
    pub(crate) fn role(self) -> effects::EffectRole {
        match self {
            EffectChainId::TrackMidi(_) => effects::EffectRole::Midi,
            EffectChainId::Track(_) | EffectChainId::Master => effects::EffectRole::Audio,
        }
    }

    /// The owner automation targets and controller links name a slot of
    /// this chain by.
    pub(crate) fn slot_owner(self, slot_id: u64) -> parameters::ParameterOwner {
        match self.track_id() {
            Some(track) => parameters::ParameterOwner::TrackEffect(track, slot_id),
            None => parameters::ParameterOwner::MasterEffect(slot_id),
        }
    }
}

/// One destination of a track's mixer output; `Track` names a stable id
/// so it survives reorders.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RouteTarget {
    Master,
    Track(u64),
}

/// A route added a moment ago (`SlimphonicApp::new_rope`); `since` is `ui_time`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NewRope {
    source_id: u64,
    target: RouteTarget,
    since: f64,
    /// The pluck wobble is seeded once, on the first frame the rope is drawn.
    seeded: bool,
}

/// One outgoing connection: destination plus this connection's own gain
/// (0..100).
#[derive(Clone, Copy, PartialEq, Debug)]
struct RouteEdge {
    target: RouteTarget,
    gain: f32,
}

/// The kind of a `Track`. Automation is a kind, not a parallel type, so
/// it shares the row machinery (reorder, lane grid, "+ Add"). `Recording`
/// is deliberately its own kind rather than a Sample track with a bound
/// input hanging off it (that was the pre-`20260919.RecordingTrack`
/// split, and it read to a user as one confusing track that sometimes
/// grew recording controls) -- see `TrackKind::supports_sample_clips`
/// for how it still shares every bit of Sample's own behavior.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TrackKind {
    Instrument,
    Bus,
    /// Plain sample-clip playback: no input gain knob, no recording
    /// workflow. The basic form both this and `Recording` build on.
    Sample,
    /// Everything `Sample` does, plus a bound external input and the
    /// recording workflow (`app_inputs.rs`) -- see `supports_sample_
    /// clips` for the rule that keeps it a superset in code, not just
    /// in intent.
    Recording,
    Automation,
    /// A Bus with membership (plan `20261007-GroupingUngrouping` 1.6): it
    /// sums what is routed into it like a Bus and also holds its grouped
    /// tracks as children, directly below it. Every Bus behaviour reaches
    /// it through `is_bus_like`, never a second copy.
    Group,
    /// Notes only: MIDI clips, piano roll, keys and recording, no instrument, no audio, no
    /// knobs, no effects. A hardware Bus's MIDI child today; not offered in the Add menu yet.
    Midi,
    /// A finished song to compare the mix against (plan `20261203.ReferenceTrack`): plays sample
    /// clips like a Sample track, with Gain and Pan, but is outside the mix (`is_outside_mix`).
    Reference,
}

impl TrackKind {
    /// The `project.json` tag.
    fn as_project_str(self) -> &'static str {
        match self {
            TrackKind::Instrument => "instrument",
            TrackKind::Bus => "bus",
            TrackKind::Sample => "sample",
            TrackKind::Recording => "recording",
            TrackKind::Automation => "automation",
            TrackKind::Group => "group",
            TrackKind::Midi => "midi",
            TrackKind::Reference => "reference",
        }
    }
    /// Inverse of `as_project_str`; `None` for a tag this build doesn't
    /// know.
    fn from_project_str(s: &str) -> Option<Self> {
        match s {
            "instrument" => Some(TrackKind::Instrument),
            "bus" => Some(TrackKind::Bus),
            "sample" => Some(TrackKind::Sample),
            "recording" => Some(TrackKind::Recording),
            "automation" => Some(TrackKind::Automation),
            "group" => Some(TrackKind::Group),
            "midi" => Some(TrackKind::Midi),
            "reference" => Some(TrackKind::Reference),
            _ => None,
        }
    }
    /// Whether this kind places/plays sample clips on its lane: true for
    /// `Sample` and `Recording` alike. Every call site that gates
    /// sample-clip behavior (lane hit-testing, drag/drop, the hidden
    /// Sampler, ...) goes through this predicate instead of comparing
    /// against `TrackKind::Sample` directly -- that's what makes a
    /// Recording track a structural superset of a Samples track rather
    /// than a promise to remember to update it twice: new Sample-track
    /// functionality that's written against this predicate covers
    /// Recording for free.
    fn supports_sample_clips(self) -> bool {
        matches!(
            self,
            TrackKind::Sample | TrackKind::Recording | TrackKind::Reference
        )
    }

    /// Whether the kind plays beside the song, not in it: its level never reaches Master (its one
    /// cable is computed at gain 0, `Track::reference_edge`), it takes no Mute or Solo and stays
    /// out of Solo's reckoning, its output stage is unity, and it is left out of stems.
    pub(crate) fn is_outside_mix(self) -> bool {
        self == TrackKind::Reference
    }

    /// Whether a cable, a send or a membership can point at a track of this kind: a Group takes
    /// it as a child, a track as a route target, an effect as a sidechain source's destination.
    /// False for a Reference, whose one computed cable to Master is at gain 0 (never drawn):
    /// its audio is heard only through the A/B and as a sidechain source.
    pub(crate) fn is_target(self) -> bool {
        !self.is_outside_mix()
    }

    /// Whether Freeze and Bake apply: the kinds with a signal of their own that joins the mix.
    pub(crate) fn can_render_into_a_file(self) -> bool {
        matches!(
            self,
            TrackKind::Instrument | TrackKind::Sample | TrackKind::Recording
        )
    }

    /// Whether this kind sounds MIDI itself: the kinds a MIDI destination answers with
    /// themselves (`track_hierarchy::midi_destination`).
    pub(crate) fn plays_notes(self) -> bool {
        matches!(self, TrackKind::Instrument | TrackKind::Midi)
    }

    /// Whether a track of this kind has a MIDI effects block: it plays notes into an instrument
    /// that makes audio (a Midi track plays notes but has no effects at all), or it is a Group
    /// with instruments below it (`has_midi_destination`, `track_hierarchy::accepts_midi_clips`),
    /// whose chain acts on the notes it sends them. `track_hierarchy::chain_takes` asks
    /// it for a track in the list.
    pub(crate) fn takes_midi_effects(self, has_midi_destination: bool) -> bool {
        (self.plays_notes() && self.makes_audio())
            || (self == TrackKind::Group && has_midi_destination)
    }

    /// The one rule for whether a track of this kind has a chain of `role` that takes an
    /// effect: the audio chain needs audio (a Midi track has none), the MIDI chain a MIDI
    /// effects block. Every drop target, the Mixer and the app's refusal ask it.
    pub(crate) fn chain_takes(self, accepts_midi: bool, role: effects::EffectRole) -> bool {
        match role {
            effects::EffectRole::Audio => self.makes_audio() && self != TrackKind::Reference,
            effects::EffectRole::Midi => self.takes_midi_effects(accepts_midi),
        }
    }

    /// Whether MIDI clips sit on this kind's lane with nothing loaded to play them.
    pub(crate) fn takes_midi_clips_without_instrument(self) -> bool {
        self == TrackKind::Midi
    }

    /// Whether the kind renders audio: false for the kinds that carry no signal. The
    /// sidechain offer, Freeze, the Mixer strip and the effect chain ask this (no audio, no
    /// effects).
    pub(crate) fn makes_audio(self) -> bool {
        !matches!(self, TrackKind::Automation | TrackKind::Midi)
    }

    /// Whether MIDI can be recorded into this kind: a kind that plays notes, or a Group,
    /// whose take lands on the instruments below it.
    pub(crate) fn records_midi(self) -> bool {
        self.plays_notes() || self == TrackKind::Group
    }

    /// The kinds a hardware Bus makes as its take or send track (`child_track_kind`).
    pub(crate) fn is_hardware_child_kind(self) -> bool {
        matches!(self, TrackKind::Recording | TrackKind::Midi)
    }

    /// Whether this kind only sums what is routed into it: no instrument,
    /// no lane or clips, its own effect chain, output and routing
    /// endpoint, and the reroute/break question when deleted while fed.
    /// True for a Bus and a Group: every Bus behaviour is written against
    /// this, so a Group gets it too.
    pub(crate) fn is_bus_like(self) -> bool {
        matches!(self, TrackKind::Bus | TrackKind::Group)
    }

    /// Whether a track of this kind can hold a `child` track (plan
    /// `20261007-GroupingUngrouping`, 1.2): a Group holds every kind but
    /// Group; Instrument and Samples tracks hold Automation tracks only; a Bus also
    /// holds the take track of an Input Bus or the send track of a MIDI Output Bus
    /// (`Track::is_take_track`, `Track::is_send_track`; the
    /// hierarchy rules narrow to the one the Bus's signal wants); Recording and
    /// Automation tracks hold nothing. Nothing accepts a Group, which is how a
    /// Group stays at depth 0. A Reference is no child of anything (`is_target`).
    pub(crate) fn accepts_child(self, child: TrackKind) -> bool {
        match self {
            TrackKind::Group => child != TrackKind::Group && child.is_target(),
            TrackKind::Instrument | TrackKind::Sample => child == TrackKind::Automation,
            TrackKind::Bus => matches!(
                child,
                TrackKind::Automation | TrackKind::Recording | TrackKind::Midi
            ),
            TrackKind::Recording
            | TrackKind::Automation
            | TrackKind::Midi
            | TrackKind::Reference => false,
        }
    }

    /// Whether every child of this kind is a Linked Automation Track,
    /// bound to automating this track's own parameters only. False for a Reference: no child
    /// (its Gain is still automated from a free lane).
    pub(crate) fn links_children(self) -> bool {
        matches!(
            self,
            TrackKind::Instrument | TrackKind::Sample | TrackKind::Bus
        )
    }
}

/// A Recording track's bound external input, 1:1 (`plans/
/// 20260919.AudioInput.md`). Only a Recording track has one -- a plain
/// Samples track never does. `arm` is deliberately not persisted (see
/// `pieces::Sound::audio_input`) -- a project never opens armed.
#[derive(Clone)]
struct AudioInputBinding {
    origin: InputOrigin,
    channels: audio_input::InputChannels,
    /// As the dialog showed it; kept even if the device later vanishes
    /// so the track can still be recognized and re-picked.
    display_name: String,
    arm: ArmState,
}

/// Where a Recording track's input comes from.
#[derive(Clone, PartialEq, Eq, Debug)]
enum InputOrigin {
    /// A sound-card source.
    Device {
        source_id: String,
        /// The source's own raw channel count, needed to reopen the same
        /// pick after a reload.
        source_channels: u8,
        /// The source's own name when it was bound: how a project finds the same device
        /// on another audio backend (`app_inputs::match_source_across_backends`).
        source_name: Option<String>,
    },
    /// What one rope from another track delivers into this track
    /// (`audio_input::track_feed`). The rope is the route: erasing it or deleting the
    /// track disconnects the input, which stays stored and reconnects when the rope is back
    /// (`sync_track_inputs`).
    Track { source_track_id: u64 },
    /// The sound-card pick of the parent Input Bus: a take track records the port its Bus
    /// listens to (a second tap on the same device), resolved when it connects.
    Parent,
}

impl AudioInputBinding {
    /// The sound-card source id, if this input is one.
    fn device_source_id(&self) -> Option<&str> {
        match &self.origin {
            InputOrigin::Device { source_id, .. } => Some(source_id),
            InputOrigin::Track { .. } | InputOrigin::Parent => None,
        }
    }

    /// The track whose rope this input records, if it is one.
    fn source_track_id(&self) -> Option<u64> {
        match self.origin {
            InputOrigin::Track { source_track_id } => Some(source_track_id),
            InputOrigin::Device { .. } | InputOrigin::Parent => None,
        }
    }
}

/// How a Recording track responds to Play -- see `app_inputs.rs` and
/// `plans/20260919.AudioInput.md`'s "Recording" section. Never
/// persisted.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum ArmState {
    #[default]
    Off,
    /// Records whenever the top bar's record button is on and the
    /// transport plays.
    WithDaw,
    /// Records from the very next Play, DAW record button or not.
    ArmedForPlay,
    /// "Record now": records like `ArmedForPlay`, but only this once --
    /// back to `Off` as soon as the transport is stopped again
    /// (`app_inputs::settle_record_now`).
    RecordNow,
}

/// What a frozen track plays instead of its plugins (`app_freeze.rs`): the
/// render's facts, so a load can validate the file and a tempo change can
/// place it again. The file is `<project dir>/frozen/<track id>-<render>.wav`,
/// its path derived, never stored.
#[derive(Clone, Debug, PartialEq)]
struct Frozen {
    /// The file's number for this track id (the next free one when made).
    render: u32,
    /// `Dry` (the effects stay live) or `Wet` (instrument and effects).
    tap: audio::TapPoint,
    /// The song beat of the file's first frame.
    start_beat: f64,
    /// The file's length.
    frames: u64,
    /// The file's own rate.
    sample_rate: u32,
    /// The song's meter denominator and end when it was made, and the end in seconds through
    /// the tempo map of the time (all a load checks the file's length against).
    meter_denominator: u32,
    song_end_beats: f64,
    song_end_secs: f64,
    /// A source changed since the render (sticky until Refreeze or Unfreeze);
    /// saved with the project.
    stale: bool,
    /// What `stale` was first noticed for, for the hover; empty when it was
    /// already stale on load. In memory only.
    stale_why: String,
    /// The inputs as they were when the render finished or the project
    /// settled after a load (`app_freeze::FreezeDigest`). In memory only.
    baseline: Option<app_freeze::FreezeDigest>,
}

#[cfg(test)]
impl Frozen {
    /// A fresh Dry render of one frame for tests to adjust with `..Frozen::stub()`.
    fn stub() -> Self {
        Frozen {
            render: 1,
            tap: audio::TapPoint::Dry,
            start_beat: 0.0,
            frames: 1,
            sample_rate: 48_000,
            song_end_secs: 2.0,
            meter_denominator: 4,
            song_end_beats: 4.0,
            stale: false,
            stale_why: String::new(),
            baseline: None,
        }
    }
}

struct Track {
    /// Stable identity independent of list position (editor windows are
    /// keyed on it), saved in the project.
    id: u64,
    /// The track holding this one; the single source of truth for the
    /// hierarchy (children and depth are derived: `track_hierarchy`).
    parent_id: Option<u64>,
    /// `Some(parent)` for a Linked Automation Track, permanently attached to its
    /// parent and automating only its parameters (`track_hierarchy::link_allows`); on a
    /// Recording or Instrument track it means "follows its parent hardware Bus"
    /// (`Track::is_take_track`, `Track::is_send_track`).
    linked_to: Option<u64>,
    /// What a track linked under a hardware Bus is to it (take or send); derived from the
    /// Bus's hardware, never saved (`SlimphonicApp::refresh_bus_children`).
    bus_child: Option<app_bus_hardware::BusChild>,
    /// Instrument tracks: the device halves this track always hears. Any
    /// claim takes it out of the focus pool; a claim on an absent device
    /// stays, inactive (`midi::routing`).
    midi_claims: Vec<midi::routing::MidiClaim>,
    /// How tall the track is drawn (`track_layout`). A Linked Automation
    /// Track's own is never drawn: it follows its parent's
    /// (`track_layout::effective_state`).
    height: track_layout::TrackHeight,
    /// Groups only: folded, every descendant drawn Collapsed.
    folded: bool,
    /// A folded Group's member: the height it goes back to on unfold.
    height_before_fold: Option<track_layout::TrackHeight>,
    name: String,
    /// The user's "Change color" pick; `None` = derived from the name
    /// (`ui::tracks::track_color`).
    color_override: Option<egui::Color32>,
    /// User-set mute; see `effective_muted`.
    muted: bool,
    /// Silenced because another track is soloed; recomputed by
    /// `recompute_daw_mutes`, not persisted.
    daw_muted: bool,
    /// The parent's resolved colour (`track_hierarchy::resolved_color`), refreshed
    /// once per frame by `SlimphonicApp::refresh_inherited_colors`.
    inherited_color: Option<egui::Color32>,
    /// Solo is additive: several tracks can be soloed at once.
    solo: bool,
    /// The audio-engine side of this track; also the single source of
    /// truth for the mixer's volume/pan.
    track: Arc<audio::TrackHandle>,
    slot: InstrumentSlot,
    /// See `TrackKind`; reset to `Instrument` when an instrument is loaded.
    kind: TrackKind,
    /// Every destination this track feeds (each at most once).
    route_targets: Vec<RouteEdge>,
    /// Placements of library MIDI clips on this lane.
    midi_instances: Vec<MidiClipInstance>,
    /// Placements of library samples (Sample and Recording tracks only).
    sample_instances: Vec<SampleClipInstance>,
    /// The parameters this lane drives, every one of them getting the
    /// same curve (Automation tracks only).
    automation_targets: Vec<AutomationTarget>,
    /// Placements of library automation clips (Automation tracks only).
    automation_instances: Vec<AutomationClipInstance>,
    /// This track's bound external input (Recording tracks only) -- see
    /// `AudioInputBinding`.
    audio_input: Option<AudioInputBinding>,
    /// A Bus that stands for hardware (`app_bus_hardware.rs`); `None` is a plain Bus, and
    /// never `Some` on another kind.
    hardware: Option<app_bus_hardware::BusHardware>,
    /// An Input Bus: the Output Bus whose OUT is roped into this IN (the hardware rope,
    /// `app_bus_hardware::connect_hardware_rope`).
    returns_from: Option<u64>,
    /// The measured (or typed) round-trip latency of the pair, in frames. Applied capped at
    /// `audio::MAX_COMPENSATION_SAMPLES`, what the engine's delay lines hold.
    latency_base_frames: u32,
    /// The fine trim on the base, -1..=+1 (`applied_latency_frames`).
    latency_trim: f32,
    /// The Output Bus the base was measured for; a rope to another Bus starts unmeasured.
    latency_measured_for: Option<u64>,
    /// The Groovebox's pattern, exactly while the instrument is the Groovebox
    /// (`app_groovebox::sync_groovebox`).
    groovebox: Option<midi_generator::groovebox::Groovebox>,
    /// Which history each of its plugin window's undo steps lives in (a Groovebox's pattern
    /// and a Sampler's slice table are app steps, the knobs the window's own).
    window_lanes: edit_history::UndoLanes,
    /// Set while the track plays a rendered file instead of its plugins.
    frozen: Option<Frozen>,
    /// Declared last on purpose: fields drop in order, and the plugin's native GUI
    /// (`view.embedded_gui`) must go before its companion window; Vital crashed
    /// with `BadWindow` when the window went first (`reset_editor_for_new_instrument`).
    /// `track` and `slot` above drop before it, as they always did.
    view: app_state::TrackView,
}

impl Track {
    pub(crate) fn is_frozen(&self) -> bool {
        self.frozen.is_some()
    }

    /// The ❄'s hover text in the track's name; `None` when not frozen.
    pub(crate) fn freeze_hover(&self) -> Option<String> {
        self.frozen.as_ref().map(|f| {
            if f.stale {
                return app_freeze::stale_hover(&f.stale_why);
            }
            match f.tap {
                audio::TapPoint::Wet => texts::text("tracks.frozen_wet"),
                _ => texts::text("tracks.frozen_dry"),
            }
            .to_string()
        })
    }

    /// Frozen, and a source has changed since: Refreeze would differ.
    pub(crate) fn is_frozen_stale(&self) -> bool {
        self.frozen.as_ref().is_some_and(|f| f.stale)
    }

    /// Frozen at the wet tap: the effects are in the file too.
    pub(crate) fn is_frozen_with_effects(&self) -> bool {
        self.frozen
            .as_ref()
            .is_some_and(|f| f.tap == audio::TapPoint::Wet)
    }

    /// Whether the header draws the Input gain / Input pan knobs: an Instrument, a Reference
    /// (its Gain and Pan, the only level it has), a Recording
    /// track with a bound input, a Bus standing for a hardware audio Input.
    pub(crate) fn shows_input_knobs(&self) -> bool {
        self.kind == TrackKind::Instrument
            || self.kind == TrackKind::Reference
            || (self.accepts_audio_input()
                && (self.kind == TrackKind::Bus || self.audio_input.is_some()))
    }

    /// Whether the model has the knobs: targets resolve, values are never reset. Wider than
    /// `shows_input_knobs` (a Bus whose Kind is not Input keeps them, undrawn); only a
    /// Samples track has none (`open_project` loads them neutral).
    pub(crate) fn has_input_knobs(&self) -> bool {
        matches!(
            self.kind,
            TrackKind::Instrument | TrackKind::Bus | TrackKind::Recording | TrackKind::Reference
        )
    }

    /// The parameters this lane drives now: its targets that resolve.
    pub(crate) fn live_targets(&self) -> impl Iterator<Item = parameters::ParameterId> + '_ {
        self.automation_targets.iter().filter_map(|t| t.id)
    }

    pub(crate) fn drives(&self, target: parameters::ParameterId) -> bool {
        self.live_targets().any(|t| t == target)
    }

    /// Whether a placement of the library clip `clip` sits on this track.
    pub(crate) fn places(&self, clip: ClipRef) -> bool {
        match clip {
            ClipRef::Midi(id) => self.midi_instances.iter().any(|i| i.midi_id == id),
            ClipRef::Sample(id) => self.sample_instances.iter().any(|i| i.sample_id == id),
            ClipRef::Automation(id) => self.automation_instances.iter().any(|i| i.clip_id == id),
        }
    }

    /// Whether this track gets a real name-derived color: every kind but a Reference, which
    /// stays neutral grey.
    pub(crate) fn has_own_color(&self) -> bool {
        self.kind != TrackKind::Reference
    }

    /// The track's own color: the user's "Change color" pick on any kind,
    /// else name-derived once `has_own_color`; `None` for a track drawn in
    /// the neutral color. What the Tracks pane draws and what hosted
    /// plugins are told (`clap.track-info`, VST3 channel context).
    pub(crate) fn color(&self) -> Option<egui::Color32> {
        self.color_override.or_else(|| {
            self.has_own_color()
                .then(|| name_color::color_for_name(&self.name))
        })
    }

    /// The colour as drawn and told to plugins: the user's pick, else the
    /// parent's colour (a Group member, a linked automation track), else
    /// `color()`.
    pub(crate) fn display_color(&self) -> Option<egui::Color32> {
        self.color_override
            .or(self.inherited_color)
            .or_else(|| self.color())
    }

    fn new(name: &str, track: Arc<audio::TrackHandle>, id: u64) -> Self {
        Self {
            id,
            parent_id: None,
            linked_to: None,
            bus_child: None,
            midi_claims: Vec::new(),
            height: track_layout::TrackHeight::STANDARD,
            folded: false,
            height_before_fold: None,
            name: name.to_string(),
            color_override: None,
            muted: false,
            daw_muted: false,
            inherited_color: None,
            solo: false,
            track,
            slot: InstrumentSlot::Empty,
            kind: TrackKind::Instrument,
            route_targets: vec![RouteEdge {
                target: RouteTarget::Master,
                gain: 100.0,
            }],
            midi_instances: Vec::new(),
            sample_instances: Vec::new(),
            automation_targets: Vec::new(),
            automation_instances: Vec::new(),
            audio_input: None,
            hardware: None,
            returns_from: None,
            latency_base_frames: 0,
            latency_trim: 0.0,
            latency_measured_for: None,
            groovebox: None,
            window_lanes: Default::default(),
            frozen: None,
            view: app_state::TrackView::new(),
        }
    }

    /// Muted by the user, or by someone else's solo.
    fn effective_muted(&self) -> bool {
        self.muted || self.daw_muted
    }

    /// Destroys the native GUI and closes the window: track removal, exit,
    /// and a GUI hidden for `GUI_DESTROY_AFTER_HIDDEN_SECS`
    /// (`SlimphonicApp::destroy_long_hidden_editors`), which the next open
    /// rebuilds through the fresh embed. Closing the window otherwise uses
    /// `hide_editor`. The plugin's GUI goes before its companion window
    /// (`reset_editor_for_new_instrument`); `destroy` is safe on a GUI that
    /// was never created.
    fn close_editor(&mut self) {
        self.track.with_native_gui_mut(|gui| gui.destroy());
        self.view.embedded_gui = None;
        self.view.gui_hidden_since = None;
        self.view.show_editor = false;
    }

    /// Forgets everything the instrument editor knew about the outgoing
    /// plugin; every instrument swap calls this before the new one (or
    /// none) goes in. The plugin's native GUI is destroyed before its
    /// companion window (X11 destroys a window's children with it, and
    /// Vital crashed with `BadWindow` when its window vanished first). The
    /// view choice (`wrapper_tab`) and the plugin-specific caches start
    /// over, so the new plugin gets its own default view: native GUI if it
    /// has one, our panel if bundled, Generic otherwise. `show_editor` is
    /// the caller's call. Returns whether a live GUI was torn down (the
    /// caller starts the recreate cooldown, `any_gui_destroyed_at`).
    fn reset_editor_for_new_instrument(&mut self) -> bool {
        self.track.with_native_gui_mut(|gui| gui.destroy());
        let destroyed = self.view.embedded_gui.take().is_some();
        self.view.gui_hidden_since = None;
        self.view.wrapper_tab = None;
        self.view.wrapper_keyboard_held_notes = Default::default();
        self.view.test_note_held = false;
        self.view.sampler_waveform_cache = Default::default();
        self.view.param_undo = Default::default();
        self.view.editor_generation += 1;
        destroyed
    }

    /// This track's instrument editor viewport, for its current instrument.
    fn editor_viewport_id(&self) -> egui::ViewportId {
        instrument_viewport_id(self.id, self.view.editor_generation)
    }

    /// Closes the editor window without destroying the native GUI, so
    /// reopening within `GUI_DESTROY_AFTER_HIDDEN_SECS` is a re-show; later
    /// `destroy_long_hidden_editors` has torn it down. `now` (`ui_time`)
    /// starts that clock, unless the Generic tab already hid the GUI.
    fn hide_editor(&mut self, now: f64) {
        if let Some(win) = self.view.embedded_gui.as_mut() {
            win.hide();
            self.view.gui_hidden_since.get_or_insert(now);
        }
        self.track.with_native_gui_mut(|gui| gui.hide());
        self.view.show_editor = false;
    }
}

/// A plugin wrapper window's two tabs, instrument or effect — see `Track::wrapper_tab`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WrapperTab {
    /// The plugin's own native GUI (tab "Native"), or a bundled plugin's
    /// host-drawn panel (tab "Slimphonic"): `ui::effects_ui::wrapper_first_tab`.
    Native,
    /// The generic knob/slider panel; always available.
    Generic,
}

/// One parameter an Automation track drives, kept by identity: `saved` names it (its plugin,
/// its stable parameter id and the name shown while it waits), `id` is where that identity
/// points now (`SlimphonicApp::resolve_targets` refreshes it when a plugin or an instrument
/// changes), `None` while its plugin is missing, replaced or the parameter gone. Such a target
/// stays on the lane, drives nothing, is saved by identity and is drawn as lost.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AutomationTarget {
    saved: project::SavedTarget,
    id: Option<parameters::ParameterId>,
}

struct SlimphonicApp {
    /// The last automatable parameter the user tweaked (see
    /// `parameters.rs`). Not yet surfaced in the UI.
    last_touched_parameter: Option<parameters::LastTouchedParameter>,
    /// The last few distinct touched parameters, newest first (runtime only).
    recent_touches: parameters::RecentTouches,
    /// Hardware CCs bound to parameters (`app_midi_links.rs`).
    links: Vec<midi_links::ControllerLink>,
    /// The links or the controls they point at changed: the controls'
    /// `linked` flags are refreshed in the next frame's `update_links`.
    links_dirty: bool,
    /// How many dropped linked-CC messages the status line already told of.
    linked_cc_dropped_reported: u64,
    /// The undo step a run of linked CC moves shares (`app_midi_links.rs`).
    link_burst: Option<app_midi_links::LinkBurst>,
    /// Round-robin position of `poll_plugin_params`.
    param_poll_cursor: usize,
    /// `ui_time` of `poll_plugin_params`' last round-robin share.
    param_poll_last_round_robin: f64,
    project_name: String,
    tempo_bpm: f32,
    time_sig_num: u32,
    time_sig_den: u32,
    /// Snap grid as "1 beat divided into N".
    grid_division: u32,
    snap_enabled: bool,
    /// The project's "Declick clip edges" (`clip_mix`), saved with it; no undo step.
    declick_clip_edges: bool,
    /// The project's swing (`swing.rs`), played on every MIDI note; a song setting.
    swing: swing::Swing,
    /// The project's key, root and scale (D minor in a new project): a song setting. The
    /// computer keyboard plays in it (`keyboard_layout`).
    key: midi_clip::NoteKey,
    computer_keys: app_state::ComputerKeys,
    /// Grid assist, record Strength and Latch, set in the MIDI dialog.
    play_helpers: app_state::PlayHelpers,
    master_volume: f32,
    master_pan: f32,
    /// A tempo drag is in progress and its undo step is open (`draw_tempo_field`).
    tempo_drag_open: bool,
    /// The tempo before the BPM field's current edit, until the edit ends.
    tempo_edit_from: Option<f32>,
    /// A finished tempo edit `(old, new)` whose sample clips the user is asked to
    /// restretch (`draw_tempo_restretch_dialog`).
    pending_tempo_restretch: Option<(f32, f32)>,
    /// The Master strip's VU meters and loudness chart.
    master_meters: ui::MasterMeterState,
    playing: bool,
    recording: bool,
    /// The top-bar metronome toggle. Not persisted, not undo-tracked --
    /// same treatment as `recording`/`playing`, pure transient session
    /// state.
    metronome_enabled: bool,
    playhead_beats: f32,
    /// The song's loop range (`loop_range.rs`): saved, undoable, pushed
    /// to the engine every frame.
    song_loop: loop_range::SongLoop,
    /// Where Play starts and Stop returns (transport state: not saved,
    /// not undoable).
    transport_start: loop_range::TransportStart,

    tracks: Vec<Track>,
    /// The shared automation-clip library.
    automation_library: Vec<automation::AutomationLibraryClip>,
    /// Track removals deferred one frame because their editor was open
    /// (see `remove_track`).
    pending_track_removal: Vec<u64>,
    /// Tracks an undo/redo removed, with their editor already closed; kept
    /// one frame for the same reason as `pending_track_removal`.
    retired_tracks: Vec<Track>,
    /// `ctx.input(|i| i.time)`, cached at the top of `update`.
    ui_time: f64,
    /// The editor window `open_editor` last opened, still being asked for focus.
    editor_focus: Option<app_state::EditorFocus>,
    /// The editor windows the user pinned open (`SlimphonicApp::editor_may_close`).
    editor_pins: app_state::EditorPins,
    /// Whether the main window has OS focus (one frame behind): a plugin
    /// wrapper's computer-keyboard grab lets go once the user switches to
    /// another application, and a Browser drag pins wrappers on top only
    /// while this app is in front.
    main_window_focused: bool,
    /// The piano roll's standalone clip audition, if running (see
    /// `step_clip_preview`).
    clip_preview: Option<ClipPreview>,
    /// The piano roll's range playing in a loop (`app_clip_play.rs`).
    clip_play: Option<app_clip_play::ClipPlay>,
    /// The clip whose Stop just put its editor playhead at the start of
    /// the play; a second Stop takes it to the range start.
    clip_play_parked: Option<u64>,
    /// A Groovebox window's pattern playing in a loop (`app_groovebox_play.rs`).
    groovebox_play: Option<app_groovebox_play::GrooveboxPlay>,
    /// The open piano roll windows' own state: held key-column keys, modes.
    piano_roll_windows: app_state::PianoRollWindows,
    /// When any instrument GUI was last destroyed, for the recreate
    /// cooldown in `ui/effects_ui.rs`. Global, not per track: plugins
    /// share driver state (Vital's crash was inside the GPU driver).
    any_gui_destroyed_at: Option<f64>,
    /// The shared MIDI clip library.
    midi_library: Vec<crate::midi_clip::MidiClip>,
    /// The shared sample library.
    sample_library: Vec<SampleLibraryClip>,
    /// What is selected: a track, Master, or nothing.
    selection: Selection,
    /// What the MIDI and audio effects pane shows: follows the selection except
    /// onto an Automation track, which has no chain (see
    /// `draw_bottom_panel`).
    effects_pane_master: bool,
    effects_pane_track_id: Option<u64>,
    /// Which effect slot is selected in the MIDI and audio effects pane
    /// (`EffectSlot::id`, globally unique — see `effects.rs`'s
    /// `fresh_effect_id`). Single click selects, double click opens the
    /// editor; kept as real app state, not `ui.memory()`, so a future
    /// keyboard-driven workflow has something durable to act on.
    selected_effect_slot: Option<u64>,
    /// Pluck displacement of the last-touched routing rope and its spring
    /// velocity; `rope_pluck_key` says which rope.
    rope_pluck_key: Option<(u64, RouteTarget)>,
    rope_pluck_offset: f32,
    rope_pluck_velocity: f32,
    /// The route just added, by the Mixer or by a sidechain pick: the Mixer
    /// shows its rope for a moment even when the source is not the focus track.
    new_rope: Option<NewRope>,
    /// The in-progress routing cable's eased endpoint (a spring chasing
    /// the cursor).
    drag_cable_visual_pos: Option<egui::Pos2>,
    drag_cable_velocity: egui::Vec2,
    /// Configured sample-library roots (persisted in settings).
    sample_libraries: Vec<ui::SampleLibrary>,
    /// The "Manage sample libraries" dialog, if open.
    sample_library_manager: Option<ui::LibraryDialog>,
    /// In-flight `AudioInputBackend::open` calls, polled from `update()`
    /// (`app_inputs::poll_pending_input_connects`) so the actual Pulse
    /// connect never happens on the GUI thread.
    pending_input_connects: Vec<app_inputs::PendingInputConnect>,
    /// The web catalogue: the catalogue, installs and records (`app_web_catalog.rs`).
    pub(crate) web_catalog: app_web_catalog::WebCatalog,
    /// The Online libraries' window and web child (`app_online_libraries.rs`).
    pub(crate) online: Arc<Mutex<app_online_libraries::OnlineLibraries>>,
    /// What the Online libraries' window hands the root pass (`OnlineWindowIo`).
    pub(crate) online_io: Arc<Mutex<ui::online_libraries_ui::OnlineWindowIo>>,
    /// The input dialog's source list, refreshed on a worker
    /// (`app_inputs::refresh_input_sources`); empty until the first
    /// refresh lands.
    input_sources: Vec<audio_input::InputSource>,
    input_sources_rx: Option<one_shot::OneShot<Vec<audio_input::InputSource>>>,
    dialogs: app_state::Dialogs,
    takes: app_state::Takes,
    input_state: app_state::InputState,
    left_tab: ui::LeftTab,
    /// Previous frame's tab, to detect a switch (the search box re-focuses).
    left_tab_prev: ui::LeftTab,
    /// The Browser's search text, one per tab (`ui::BrowserFilters`).
    browser_filters: ui::BrowserFilters,
    /// The web catalogue's Show all, selection and pending download confirmation.
    web_tab: ui::WebTabState,
    /// Whether keypresses act on the Browser: set by clicks inside it,
    /// cleared by clicks elsewhere. Without it, Enter confirming a rename
    /// also fired the still-selected Browser row.
    browser_active: bool,
    /// The Status bar's notice.
    status: app_state::StatusLine,
    /// The right-drag eraser's sweep in progress and this frame's stroke
    /// segment, computed once per frame before the panes draw
    /// (`app_eraser.rs`).
    eraser_sweep: Option<app_eraser::EraserSweep>,
    eraser_stroke: Option<(egui::Pos2, egui::Pos2)>,
    perf: app_state::PerfReadouts,
    /// Performed notes kept between frames: the piano rolls' played views, the song's placements.
    performed: app_state::PerformedNotes,
    /// Which drained `clap.log` messages reach the status bar
    /// (`drain_plugin_log`).
    plugin_log: plugin_log::LogReporter,
    /// `SLIMPHONIC_SMOKE` mode's progress (`app_smoke.rs`); `None` normally.
    smoke: Option<app_smoke::SmokeRun>,
    /// The current drag payload; cleared on pointer release.
    dragging: Option<DragPayload>,

    /// A library clip "loaded into the cursor": a click on empty lane
    /// space of a matching track places another instance. Cleared when
    /// attention leaves the Tracks pane. Not persisted.
    loaded_clip: Option<app_clips::LoadedClip>,
    /// The placed clips selected on the lanes, the last-clicked one the
    /// focus; see `SlimphonicApp::selected_clip_instance`. Not persisted.
    clip_selection: selection::IdSelection<app_clips::SelectedClipInstance>,
    /// Ctrl+C / Ctrl+X in the Tracks pane; runtime only.
    clip_clipboard: Vec<app_clips::ClipboardClip>,

    /// The main window's undo/redo history and gesture folding.
    undo: app_state::UndoState,
    /// A hosted plugin's `clap.undo` `begin_change` pushed the checkpoint
    /// and its `change_made` hasn't arrived yet (`effects_ui::apply_undo_events`).
    plugin_change_open: bool,
    /// The copy a Ctrl+drag made at this gesture's press, whose checkpoint
    /// already covers its drop (`drop_on_track`, `drop_clip_set`), so a
    /// duplicate-and-move is one undo step. Taken back on a release no drop claimed.
    duplicating_instance: Option<app_clips::DragCopy>,

    save: app_state::SaveState,
    folder_picker: Option<ui::FolderPicker>,
    /// The Locate picker and Replace dialog of a missing plugin (`app_missing.rs`).
    missing_dialogs: app_missing::MissingDialogs,
    /// The Export dialog while it is open (`ui/export_ui.rs`).
    export_dialog: Option<ui::export_ui::ExportDialog>,
    /// A running freeze, the decoded frozen buffers and what was published.
    freeze: app_freeze::FreezeState,
    clip_audio: app_clip_audio::ClipAudio,
    bake: app_bake::BakeState,

    renames: app_state::Renames,
    /// The hardware Buses' running ports and slots (`app_bus_hardware.rs`).
    hardware_buses: app_state::HardwareBuses,
    /// The resolved routing the engine is fed from; refreshed inside `stage_routes`, which
    /// only has `&self` (`app_state/routing.rs`).
    routing: std::cell::RefCell<app_state::RoutingView>,
    tracks_view: app_state::TracksView,
    /// The tempo row: its clips, height and the compiled map (`app_tempo_row.rs`).
    tempo_row: app_state::TempoRowState,
    /// The song's named sections, the selected one (`app_sections.rs`).
    sections: app_state::Sections,
    /// The starter pack of samples and its download (`starter_pack.rs`).
    starter_pack: starter_pack::StarterPack,
    tutorial: app_state::Tutorial,

    /// Per-tab Browser selection: a click or Up/Down moves it,
    /// double-click or Enter acts.
    browser_selection: ui::BrowserSelection,

    /// Where editor windows open and were moved to, this session only.
    window_placements: ui::window_placement::WindowPlacements,
    /// When the metronome counts in, saved with the project.
    count_in: app_follow::CountIn,

    /// `None` when no output device could be opened; the GUI still runs.
    audio: Option<audio::AudioEngine>,
    /// The Audio popup's Threads choice (`settings::save_threads` on change).
    threads: settings::Threads,
    /// The running "Increase DAW priority" pkexec call.
    rt_raise: Option<one_shot::OneShot<app_rt_raise::RaiseResult>>,
    audio_error: Option<String>,
    midi: midi::MidiManager,

    /// Plugins found at startup, listed in the Browser.
    available_plugins: Vec<AnyPluginInfo>,
    /// Library files the scan could not load, listed greyed under the Browser's "Hidden".
    unloadable_plugins: Vec<plugin_format::UnloadablePlugin>,
    /// What project saves copied into the project from outside it this session (a Drum Kit
    /// pad's sample), each to its copy: the plugin still names the original.
    plugin_file_copies: plugin_files::FileCopies,

    /// Every folder listing the Samples tab draws; see its own doc comment.
    sample_dir_cache: ui::SampleDirCache,
    /// The Samples tab's off-thread preview decoder; see `sample_preview.rs`.
    preview_decoder: sample_preview::PreviewDecoder,
    sample_files: app_state::SampleFiles,
    /// A directory browser for importing `.mid` files.
    midi_browser: ui::FileBrowser,
    /// External sync (MIDI clock in or out), from the BPM field's
    /// right-click menu; see `midi_sync.rs`/`app_midi_sync.rs`.
    midi_sync: midi_sync::MidiSync,
    /// Ableton Link (`app_link_sync.rs`).
    link: app_state::LinkState,
}

impl SlimphonicApp {
    /// A start with no command line, for tests.
    #[cfg(test)]
    fn new(
        ctx: egui::Context,
        audio: Option<audio::AudioEngine>,
        audio_error: Option<String>,
    ) -> Self {
        Self::new_with(
            ctx,
            audio,
            audio_error,
            app_command_line::CommandLine::default(),
        )
    }

    /// `new` with a fresh egui context, no audio engine and no audio error.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new(egui::Context::default(), None, None)
    }

    fn new_with(
        ctx: egui::Context,
        audio: Option<audio::AudioEngine>,
        audio_error: Option<String>,
        command_line: app_command_line::CommandLine,
    ) -> Self {
        let keyboard_octave_and_spelling = settings::load_keyboard_layout();
        // The control scheme is read everywhere through `controls::current()`;
        // installed once here, then by the Control scheme dialog on each change.
        controls::set_current(settings::load_controls());
        actions::install(&ctx, settings::load_keymap());
        let midi = midi::MidiManager::new(ctx.clone());
        // Tests keep the default sizes, whatever the user's settings say.
        let mut settings_warnings = load_safety::LoadWarnings::default();
        let track_layout_config = if cfg!(test) {
            settings::TrackLayoutConfig::DEFAULT
        } else {
            settings::load_track_layout(&mut settings_warnings)
        };
        let mut web_warnings = load_safety::LoadWarnings::default();
        let mut web_catalog =
            app_web_catalog::WebCatalog::new(&mut web_warnings, !command_line.self_test);
        // A self-test loads only the bundled plugins, by path: no foreign code in an install check.
        let plugin_scan = if command_line.self_test {
            Default::default()
        } else {
            web_catalog.scan_plugins()
        };
        let (available_plugins, unloadable_plugins) = (plugin_scan.plugins, plugin_scan.unloadable);
        let adopted_notice = web_catalog.set_scanned(&available_plugins);
        let open = settings::sessions_dir()
            .map(|sessions| app_state::session_marker::live_open_dirs(&sessions))
            .unwrap_or_default();
        let pruned = settings::prune_old_unsaved_projects(&open);
        if let Some(root) = settings::state_dir() {
            project::pieces::prune_old_machine_folders(&root, std::time::SystemTime::now(), &open);
        }
        let pruned_notice =
            (pruned > 0).then(|| format!("Removed {pruned} unsaved projects older than 30 days"));
        let save = app_state::SaveState::new();
        let frozen_scratch = app_freeze::frozen_dir_of(save.home.dir(), save.project_id);
        let start_up_message = [
            adopted_notice,
            pruned_notice,
            settings_warnings.into_status_message("Settings file"),
            web_warnings.into_status_message("Web catalogue"),
            web_catalog.quarantine_notice(),
            web_catalog.editor_notice(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let mut app = Self {
            web_catalog,
            online: Arc::new(Mutex::new(app_online_libraries::OnlineLibraries::new())),
            online_io: Arc::default(),
            last_touched_parameter: None,
            recent_touches: parameters::RecentTouches::default(),
            links: Vec::new(),
            links_dirty: false,
            linked_cc_dropped_reported: 0,
            link_burst: None,
            param_poll_cursor: 0,
            param_poll_last_round_robin: f64::NEG_INFINITY,
            project_name: "Untitled Project".to_string(),
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            grid_division: DEFAULT_GRID_DIVISION,
            snap_enabled: true,
            declick_clip_edges: true,
            swing: swing::Swing::STRAIGHT,
            key: computer_keyboard::DEFAULT_KEY,
            computer_keys: app_state::ComputerKeys::new(keyboard_octave_and_spelling),
            play_helpers: app_state::PlayHelpers::load(),
            master_volume: DEFAULT_VOLUME,
            master_pan: 50.0,
            tempo_drag_open: false,
            tempo_edit_from: None,
            pending_tempo_restretch: None,
            master_meters: ui::MasterMeterState::new(),
            playing: false,
            recording: false,
            metronome_enabled: false,
            playhead_beats: 0.0,
            song_loop: loop_range::SongLoop::default(),
            transport_start: loop_range::TransportStart::default(),
            tracks: Vec::new(),
            automation_library: Vec::new(),
            pending_track_removal: Vec::new(),
            retired_tracks: Vec::new(),
            ui_time: 0.0,
            editor_focus: None,
            editor_pins: Default::default(),
            main_window_focused: true,
            clip_preview: None,
            clip_play: None,
            clip_play_parked: None,
            groovebox_play: None,
            piano_roll_windows: Default::default(),
            any_gui_destroyed_at: None,
            midi_library: Vec::new(),
            sample_library: Vec::new(),
            selection: Selection::None,
            effects_pane_master: false,
            effects_pane_track_id: None,
            selected_effect_slot: None,
            rope_pluck_key: None,
            rope_pluck_offset: 0.0,
            rope_pluck_velocity: 0.0,
            new_rope: None,
            drag_cable_visual_pos: None,
            drag_cable_velocity: egui::Vec2::ZERO,
            sample_libraries: settings::load_sample_libraries()
                .into_iter()
                .map(|e| ui::SampleLibrary::new(e.name, e.path))
                .collect(),
            sample_library_manager: None,
            pending_input_connects: Vec::new(),
            input_state: app_state::InputState::new(
                audio.as_ref().map(|a| a.backend_name()).unwrap_or_default(),
            ),
            input_sources: Vec::new(),
            input_sources_rx: None,
            dialogs: app_state::Dialogs::new(&ctx),
            takes: app_state::Takes::new(),
            status: app_state::StatusLine::starting_with(
                (!start_up_message.is_empty()).then(|| start_up_message.join("  ")),
            ),
            eraser_sweep: None,
            eraser_stroke: None,
            perf: app_state::PerfReadouts::new(),
            performed: app_state::PerformedNotes::new(),
            plugin_log: Default::default(),
            smoke: None,
            left_tab: ui::LeftTab::Samples,
            left_tab_prev: ui::LeftTab::Samples,
            browser_filters: ui::BrowserFilters::default(),
            web_tab: Default::default(),
            browser_selection: Default::default(),
            browser_active: true,
            dragging: None,
            loaded_clip: None,
            clip_selection: Default::default(),
            clip_clipboard: Vec::new(),
            undo: Default::default(),
            plugin_change_open: false,
            duplicating_instance: None,
            save,
            folder_picker: None,
            missing_dialogs: Default::default(),
            export_dialog: None,
            freeze: app_freeze::FreezeState::new(frozen_scratch),
            clip_audio: Default::default(),
            bake: app_bake::BakeState::default(),
            renames: app_state::Renames::new(&ctx),
            hardware_buses: app_state::HardwareBuses::new(),
            routing: Default::default(),
            tracks_view: app_state::TracksView::new(track_layout_config),
            tempo_row: app_state::TempoRowState::new(),
            sections: Default::default(),
            window_placements: Default::default(),
            count_in: app_follow::CountIn::default(),
            threads: settings::load_threads(),
            rt_raise: None,
            audio,
            audio_error,
            midi,
            available_plugins,
            unloadable_plugins,
            plugin_file_copies: plugin_files::FileCopies::new(),
            sample_dir_cache: ui::SampleDirCache::default(),
            preview_decoder: sample_preview::PreviewDecoder::with_gain_db(
                settings::load_preview_gain_db(),
            ),
            sample_files: Default::default(),
            midi_browser: ui::FileBrowser::new(),
            // Tests stay off the user's real MIDI ports.
            midi_sync: midi_sync::MidiSync::new(if cfg!(test) {
                Default::default()
            } else {
                settings::load_midi_sync()
            }),
            link: app_state::LinkState::new(),
            starter_pack: Default::default(),
            tutorial: Default::default(),
        };
        // Before the session's plugins load, so a plugin that crashed the last run comes back
        // with Crash protection (sandbox) on.
        let crashed = crash_record::report_previous(
            &app.available_plugins,
            &mut app.web_catalog.prefs,
            &mut app.dialogs.last_crash,
        )
        .join("  ");
        // Asked for a song (or safe mode, a rescue): a crashed session's marker stays for the
        // next plain start.
        let plain = command_line.open.is_none();
        let mut recovering = false;
        match command_line.open {
            Some(dir) if command_line.safe_mode => app.open_in_safe_mode(dir),
            Some(path) => app.open_from_command_line(path),
            None => recovering = app.recover_crashed_session(),
        }
        app.report_driver_at_start();
        app.show_crash_notice(crashed);
        // After a recovered project's load, so a session that is already running keeps its tempo.
        if !cfg!(test) {
            app.start_up_link(&ctx);
        }
        // Not over a recovery or an asked-for song, and not in a run nobody watches.
        let unattended = cfg!(test) || command_line.self_test || app_smoke::requested();
        if plain && !(recovering || unattended) && settings::load_show_welcome() {
            app.open_welcome();
        }
        app
    }

    /// Lays out every track's row (`track_layout::compute`): once per
    /// frame, before any pane draws.
    fn refresh_track_layout(&mut self) {
        self.settle_ab();
        self.settle_meter_bridges();
        self.settle_reference_meters();
        // While a button is down or a clip drag runs the rows stay as they were, so none moves
        // under the pointer. A clip added meanwhile sits on no row until the release (accepted).
        if !self.tracks_view.layers_held {
            let map = self.played_map();
            let library = &self.sample_library;
            for track in self
                .tracks
                .iter_mut()
                .filter(|t| t.kind.supports_sample_clips())
            {
                // Each sample's rank in name order (equal names by id), so a row follows its sample.
                let mut samples: Vec<(&str, u64)> = (track.sample_instances.iter())
                    .map(|c| (library.iter().find(|l| l.id == c.sample_id), c.sample_id))
                    .map(|(l, id)| (l.map_or("", |l| l.name.as_str()), id))
                    .collect();
                samples.sort_by(|a, b| natural_order::natural_cmp(a.0, b.0).then(a.1.cmp(&b.1)));
                samples.dedup();
                let clips: Vec<(f64, f64, u64, usize)> = (track.sample_instances.iter())
                    .map(|c| {
                        let start = f64::from(c.start_beat);
                        let rank = samples.iter().position(|s| s.1 == c.sample_id);
                        let end = start + f64::from(c.length_beats(library, &map));
                        (start, end, c.id, rank.unwrap_or(0))
                    })
                    .collect();
                let mut rows = clip_mix::layer_rows(&clips);
                let silent = track.sample_instances.iter().any(|c| !c.plays);
                let layers = clip_mix::layers(&clips, silent);
                if layers == clip_mix::Layers::None {
                    rows.clear();
                    track.view.layers_open = false;
                }
                track.view.layer_rows = rows;
                track.view.layer_lines = layers == clip_mix::Layers::Shown;
            }
        }
        // Rule 15: a layers' height that changed eases from where it was; the layout is
        // computed again with the eased heights.
        let (config, now) = (&self.tracks_view.track_layout_config, self.ui_time);
        self.tracks
            .iter_mut()
            .for_each(|t| t.view.layers_shown = None);
        let mut layout = track_layout::compute(&self.tracks, config);
        let mut easing = false;
        for (i, track) in self.tracks.iter_mut().enumerate() {
            let view = &mut track.view;
            // A row that shows no layers (Collapsed, folded away) forgets its height, so
            // shown again its layers appear at once: nothing else animates (rule 17).
            use track_layout::HeightState::{Expanded, Standard};
            let shown = layout
                .row(i)
                .filter(|r| matches!(r.state, Standard | Expanded));
            let Some(target) = shown.map(|r| r.layers_height) else {
                (view.layers_target, view.layers_shown) = (None, None);
                continue;
            };
            if view.layers_target != Some(target) {
                view.layers_from = view.layers_height_at(now);
                // A track new to the layout shows its target at once.
                let new = view.layers_target.is_none();
                view.layers_changed_at = if new { f64::NEG_INFINITY } else { now };
                view.layers_target = Some(target);
            }
            view.layers_shown = view.layers_easing(now).then(|| view.layers_height_at(now));
            easing |= view.layers_shown.is_some();
        }
        if easing {
            layout = track_layout::compute(&self.tracks, config);
        }
        self.tracks_view.track_layout = layout;
        self.tracks_view.in_flight.take_if(|f| {
            let track = self.tracks.iter().find(|t| t.id == f.track_id);
            track.is_none_or(|t| {
                !t.view.layers_unfolded() || f.remaining(t.view.layers_changed_at, now) <= 0.0
            })
        });
    }

    /// Refreshes the layout if the track list changed since it was
    /// computed: a pane drawn after a mid-frame edit, or one drawn on its
    /// own (tests), never draws a row at another track's place.
    fn ensure_track_layout(&mut self) {
        if !self.tracks_view.track_layout.matches(&self.tracks) {
            self.refresh_track_layout();
        }
    }

    /// The computer keyboard's layout: the project's key over this machine's octave and
    /// spelling. The one reader of the two halves.
    pub(crate) fn keyboard_layout(&self) -> computer_keyboard::KeyboardLayout {
        let (root, scale) = self.key;
        computer_keyboard::KeyboardLayout {
            root,
            scale,
            low_octave: self.computer_keys.low_octave,
            spelling: self.computer_keys.spelling,
        }
    }

    /// Takes the layout the Top menu's picker left: a new root or scale is the project's
    /// key (one undo step), a new octave or spelling goes to `settings.json` alone.
    pub(crate) fn set_keyboard_layout(&mut self, layout: computer_keyboard::KeyboardLayout) {
        if (layout.root, layout.scale) != self.key
            && !self.refuse_if_held(project::pieces::PieceName::Song)
        {
            let before = self.song_settings();
            self.key = (layout.root, layout.scale);
            self.push_song_step(edit_history::GestureEdge::Instant, before);
        }
        let machine = (layout.low_octave, layout.spelling);
        if machine != (self.computer_keys.low_octave, self.computer_keys.spelling) {
            (self.computer_keys.low_octave, self.computer_keys.spelling) = machine;
            let _ = settings::save_keyboard_layout(layout.low_octave, layout.spelling);
        }
    }

    /// The computer keyboard as MIDI: the key events every window fed
    /// this frame (`KeyboardFeed`) become note-ons, and graced releases
    /// become note-offs. Runs once per frame, after the main window, the
    /// instrument wrappers and the piano rolls have fed it; one `HeldKeys` table serves
    /// them all, so a chord that moves between windows ends cleanly.
    /// The main window's computer-keyboard feed. A modal dialog pauses it (`keys_free` false);
    /// MIDI devices are not gated by it.
    fn feed_main_window_keys(&mut self, ctx: &egui::Context, keys_free: bool) {
        let focused = keys_free && ctx.input(|i| i.focused);
        let feed = &mut self.computer_keys.keyboard_feed;
        // Always on: only a dialog or a lost focus pauses it.
        feed.feed(ctx, true, focused);
    }

    fn apply_keyboard_events(&mut self, ctx: &egui::Context) {
        let feed = std::mem::take(&mut self.computer_keys.keyboard_feed);
        let keyboard_target = self.midi.keyboard().targets();
        let keyboard_target_changed = keyboard_target.len()
            != self.computer_keys.keyboard_target_tracks.len()
            || keyboard_target
                .iter()
                .zip(&self.computer_keys.keyboard_target_tracks)
                .any(|(a, b)| !Arc::ptr_eq(a, b));
        if keyboard_target_changed {
            // The tracks about to stop being the target -- not the new
            // ones -- own whatever notes are still held, so switching
            // tracks mid-hold never strands a note.
            self.release_all_held_keyboard_notes();
        }
        self.computer_keys.keyboard_target_tracks = keyboard_target.clone();
        if !feed.eligible {
            if !self.computer_keys.keyboard_held_notes.is_empty() {
                crate::keys_trace!("not eligible: no window can play");
            }
            // Covers a text field gaining focus, a dialog opening, or no
            // window of the app having OS focus (another application, or a
            // hosted plugin's own native GUI window, taking it) -- any of
            // which could otherwise strand a note whose key-release event
            // this handler will never see.
            self.release_all_held_keyboard_notes();
        } else if !keyboard_target.is_empty() {
            let now = feed.time;
            for fed in &feed.events {
                if fed.pressed && !fed.repeat && !fed.chord {
                    let note =
                        computer_keyboard::note_for_physical_key(fed.key, self.keyboard_layout());
                    self.midi.keyboard().press(
                        &mut self.computer_keys.keyboard_held_notes,
                        fed.key,
                        note,
                    );
                } else if !fed.pressed {
                    self.midi.keyboard().release(
                        &mut self.computer_keys.keyboard_held_notes,
                        fed.key,
                        now,
                    );
                }
            }
            for note in self.computer_keys.keyboard_held_notes.due_offs(now) {
                self.midi.keyboard().note_off(note);
            }
            if self.computer_keys.keyboard_held_notes.has_pending_release() {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                    computer_keyboard::RELEASE_GRACE_SECS,
                ));
            }
        }
    }

    /// Releases every note the computer keyboard currently holds on
    /// `track` (`plans/20260923.ComputerKeyboardAsMidi.md`) -- not the
    /// bigger-hammer Stop reset (`TrackHandle::apply_reset`), which would also
    /// cut off a real MIDI keyboard's or a playing clip's own notes on
    /// that track. Called when the toggle switches off, the selected
    /// track changes mid-hold, or the main window loses keyboard focus.
    fn release_all_held_keyboard_notes(&mut self) {
        for note in self.computer_keys.keyboard_held_notes.release_all() {
            self.midi.keyboard().note_off(note);
        }
    }
}

/// "hh:mm:ss.mmm" on the local clock, for a log line.
fn timestamp_str() -> String {
    let now = std::time::SystemTime::now();
    let t = platform::stdout::local_time(now);
    let millis = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_millis();
    format!("{:02}:{:02}:{:02}.{millis:03}", t.hour, t.minute, t.second)
}

/// The longest name a user can give a track, clip or library entry.
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// Whether `name` is something a user may call a track, a MIDI or
/// automation clip, or a sample file: anything printable goes (spaces,
/// digits, punctuation, any script), as long as it isn't blank, holds no
/// control characters and fits `MAX_NAME_CHARS`. The one rule every
/// rename goes through; callers `trim()` first.
pub(crate) fn is_reasonable_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control)
}

#[cfg(test)]
mod reasonable_name_tests {
    use super::*;

    #[test]
    fn spaces_digits_punctuation_and_other_scripts_are_fine() {
        for name in [
            "Lead Synth 2",
            "2",
            "Bass (DI)",
            "Kick & Snare",
            "Gitarre – Übung",
            "ドラム",
        ] {
            assert!(is_reasonable_name(name), "{name:?} should be accepted");
        }
    }

    #[test]
    fn blank_control_characters_and_overlong_names_are_not() {
        assert!(!is_reasonable_name(""));
        assert!(!is_reasonable_name("   "));
        assert!(!is_reasonable_name("Lead\tSynth"));
        assert!(!is_reasonable_name("Lead\nSynth"));
        assert!(!is_reasonable_name(&"x".repeat(MAX_NAME_CHARS + 1)));
        assert!(is_reasonable_name(&"x".repeat(MAX_NAME_CHARS)));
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

/// Reserves a row's knob + name + mute columns, so the ruler's timeline
/// starts at the same x. `height` must match the row's actual height.
fn row_prefix_spacer(ui: &mut egui::Ui, height: f32) {
    ui.allocate_exact_size(
        egui::vec2(HEADER_GUTTER_WIDTH, height),
        egui::Sense::hover(),
    );
    ui.allocate_exact_size(
        egui::vec2(INPUT_KNOB_COL_WIDTH, height),
        egui::Sense::hover(),
    );
    ui.allocate_exact_size(egui::vec2(NAME_COL_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, height), egui::Sense::hover());
}

/// Blends `tint` into `base` by `tint_fraction`.
pub(crate) fn blend_color(
    base: egui::Color32,
    tint: egui::Color32,
    tint_fraction: f32,
) -> egui::Color32 {
    let base_fraction = 1.0 - tint_fraction;
    egui::Color32::from_rgb(
        (base.r() as f32 * base_fraction + tint.r() as f32 * tint_fraction).round() as u8,
        (base.g() as f32 * base_fraction + tint.g() as f32 * tint_fraction).round() as u8,
        (base.b() as f32 * base_fraction + tint.b() as f32 * tint_fraction).round() as u8,
    )
}

/// One row's layout, shared by the track list, the mixer and their rulers
/// so they can't drift out of alignment.
fn row_frame(
    ui: &mut egui::Ui,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let response = ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        ui.horizontal_centered(add_contents);
    });
    response.response.rect
}

impl SlimphonicApp {
    /// Moves the frame's pending touch (if any) into the last-touched value
    /// and the recent history.
    fn drain_touch_mailbox(&mut self) {
        if let Some(pending) = parameters::take_pending_touch() {
            let (id, display_name) = match pending {
                parameters::PendingTouch::Resolved(id, display_name) => (Some(id), display_name),
                parameters::PendingTouch::Control(weak, fallback_name) => {
                    parameters::resolve_control_touch(
                        &self.tracks,
                        self.audio.as_ref().map(|a| &*a.master_effects),
                        &weak,
                        &fallback_name,
                    )
                }
            };
            let touch = parameters::LastTouchedParameter {
                id,
                display_name,
                at: self.ui_time,
            };
            self.recent_touches.push(touch.clone());
            self.last_touched_parameter = Some(touch);
        }
    }
}

impl eframe::App for SlimphonicApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.perf.frame_trace.start();
        let ctx = &ui.ctx().clone();
        // Before anything draws: a field that lets go of the focus on Enter still owns it.
        self.computer_keys.note_text_field(ctx);
        let (now, gap) = ctx.input(|i| (i.time, i.unstable_dt));
        if let Some(report) = self
            .perf
            .frame_times
            .record(now, gap, frame.info().cpu_usage)
        {
            if app_state::frame_log_on() {
                eprintln!(
                    "[frames] {:.1} per second, longest gap {:.0} ms",
                    report.fps, report.worst_gap_ms
                );
            }
        }
        fonts::sync_button_padding(ctx);
        fonts::set_probe_pixels_per_point(ctx.pixels_per_point());
        self.perf.frame_trace.lap();
        self.run_busy_jobs(ctx);
        self.perf.frame_trace.mark("busy jobs");
        self.drive_smoke_run(ctx);
        self.handle_quit_request(ctx);
        self.draw_tempo_restretch_dialog(ctx);
        self.draw_new_project_question(ctx);
        self.draw_open_question(ctx);
        self.run_versions_dialog(ctx);
        self.draw_save_version_dialog(ctx);
        self.draw_collaboration_dialog(ctx);
        self.draw_tutorial_dialog(ctx);
        self.draw_open_failure(ctx);
        self.draw_take_over_question(ctx);
        self.draw_diverged_leave_question(ctx);
        self.draw_delete_for_good_question(ctx);
        self.draw_delete_folder_question(ctx);
        if let Some(notice) = settings::take_write_notice() {
            self.status.error(notice);
        }
        // Finish a track removal deferred last frame (its editor viewport
        // needed a frame to close).
        for id in std::mem::take(&mut self.pending_track_removal) {
            if let Some(idx) = self.tracks.iter().position(|c| c.id == id) {
                self.finish_remove_track(idx);
            }
        }
        self.retired_tracks.clear();
        self.forget_removed_eq_memory(ctx);
        self.ui_time = ctx.input(|i| i.time);
        settings::poll_files(self.ui_time);
        if let Some(Err(e)) = self.web_catalog.prefs.write_rested_slicing(self.ui_time) {
            self.status
                .error(format!("Could not save the Slicer settings: {e}"));
        }
        self.status.tick(self.ui_time);
        self.drop_stale_tempo_offer();
        self.main_window_focused = ctx.input(|i| i.focused);
        self.window_placements
            .begin_frame(ui::window_placement::RootFrame::read(ctx));
        self.step_clip_preview(ctx);
        self.step_clip_play(ctx);
        self.step_groovebox_play();
        self.preview_decoder.set_context(ctx);
        self.poll_preview_decodes();
        self.sample_files.overviews.set_context(ctx);
        self.poll_waveform_overviews();
        self.poll_sample_analyses();
        self.clip_audio.set_context(ctx);
        self.perf.frame_trace.lap();
        self.midi.poll_hotplug(
            self.ui_time,
            self.takes.midi_take_running() || self.takes.take_running(),
        );
        self.perf.frame_trace.mark("midi hotplug");
        self.poll_midi_sync(ctx);
        self.poll_link_sync(ctx);
        self.perf.frame_trace.mark("midi sync");
        self.poll_input_sources();
        self.poll_pending_input_connects();
        self.poll_kit_sends();
        self.start_quarantine_recheck();
        self.poll_web_catalog();
        self.poll_priority_raise();
        self.update_listening(ctx);
        self.update_recording();
        self.update_midi_recording();
        self.update_links();
        // Resolve a pending last-touched-parameter signal (see
        // `parameters.rs`).
        self.drain_touch_mailbox();
        self.refresh_latency_caches();
        // Before any panel draws: the clock `EffectControl::shown_value` reads.
        atomic_value::set_shown_block(self.audio.as_ref().map_or(0, |a| a.block_serial()));
        self.perf.frame_trace.lap();
        self.service_plugin_callbacks();
        self.report_soundfonts();
        self.perf.frame_trace.mark("plugins");
        self.retire_unseen_mini_curves(ctx.cumulative_pass_nr());
        self.poll_plugin_params();
        self.grow_groovebox_rows_to_filled_pads();
        self.destroy_long_hidden_editors(self.ui_time);
        self.poll_online_libraries();
        self.poll_starter_pack();
        if let Some(line) = self.tutorial.take_failure() {
            self.status.warn(line);
        }
        self.drain_plugin_log();
        self.refresh_inherited_colors();
        self.sync_plugin_track_info();
        if self.hosts_sandboxed_plugin() {
            ctx.request_repaint_after(app_plugin_host::SANDBOX_WATCH_INTERVAL);
        }
        // Before the resolvers and the lane drawing, which read the renders.
        self.refresh_generated_automation();
        self.refresh_tempo_row();
        if let Some(audio) = &self.audio {
            // Frees, on this thread, whatever the audio thread replaced
            // since the last frame (see `published.rs`).
            audio.collect_retired();
            audio.publish_map(self.played_map());
            audio.set_time_sig_num(self.time_sig_num);
            audio.set_time_sig_den(self.time_sig_den);
            self.push_song_loop(audio);
            self.push_graph_settings(audio);
            let lanes = self.resolve_automation_tracks();
            self.mark_lane_coverage(&lanes);
            audio.set_automation_tracks(lanes);
            audio.set_midi_automation(self.resolve_midi_automation());
            audio.set_master_volume(self.master_volume);
            audio.set_master_pan(self.master_pan);
            audio.set_metronome_enabled(self.metronome_enabled);
            audio.set_preview_gain_db(self.preview_decoder.gain_db);
        }
        if let Some(audio) = &self.audio {
            self.playing = audio.is_playing();
            self.playhead_beats = audio.playhead_beats();
        }
        self.sync_automation_indications();
        self.check_audio_watchdog();
        if self.perf.driver_lost_at.is_some() {
            // The tries ride on frames, also while nothing else moves.
            ui::pace::keep_moving(ctx, ui::pace::Pace::Live);
        }
        // After it: the watchdog would date a new stream's first block at this frame's start.
        self.open_asked_driver();
        self.perf.frame_trace.lap();
        self.check_output_links();
        self.perf.frame_trace.mark("audio link");
        self.keep_system_awake();
        self.check_realtime_status();
        if self.playing {
            ui::pace::keep_moving(ctx, ui::pace::Pace::Motion);
        }
        // While any pointer button is held, keep this viewport repainting
        // every frame rather than waiting for the next OS event. A plain
        // click can register from one coalesced frame (press+release
        // together), but egui's drag-threshold detection needs several
        // separate frames of accumulated motion to promote a hold+move
        // into an actual drag — if this viewport isn't being repainted
        // often enough while it's competing with another open OS-level
        // viewport (an instrument editor's own window) for the event
        // loop's wake cadence, that motion is never seen frame-by-frame,
        // so a hold+move gesture always resolves as an ordinary click.
        if ctx.input(|i| i.pointer.any_down()) {
            ui::pace::keep_moving(ctx, ui::pace::Pace::Motion);
        }

        // Live MIDI input goes where the pool and the tracks' claims say.
        self.midi.set_routes(self.live_routes());

        // Unsaved-changes indicator + window title, re-fingerprinted a few
        // times a second (it hashes every plugin's state).
        // A blank session starts clean: its first pass is the baseline edits are measured from.
        if self.save.kept_baseline().is_none() {
            self.mark_saved();
        }
        self.perf.frame_trace.lap();
        if let Some(secs) = self.presence_frame() {
            // The heartbeat and the poll ride on frames: an idle or hidden window needs them.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(secs));
        }
        self.publish_recording();
        if self.ui_time - self.save.last_dirty_check >= DIRTY_CHECK_INTERVAL_SECS {
            self.save.last_dirty_check = self.ui_time;
            let pair = self.change_pair();
            self.save.dirty = self.differs_from(pair);
            // A change seen once stays one: a reloaded plugin can bring the old pair back.
            self.save.untouched.take_if(|(_, then)| *then != pair);
            self.check_frozen_stale(self.change_key_with(pair.1));
            self.autosave_tick(pair);
            self.watch_pieces(false);
            self.rest_pieces(pair);
        }
        self.perf.frame_trace.mark("autosave");
        let suffix = self.title_suffix();
        let title = format!(
            "Slimphonic - {}{}{}",
            self.project_name,
            suffix,
            if self.save.dirty { " *" } else { "" }
        );
        // The asterisk means "a change is not yet on disk"; the title bar is the OS's, so it
        // can carry no hover text.
        if title != self.save.sent_window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.save.sent_window_title = title;
        }

        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // A modal dialog answers the keys: nothing behind it reacts to a shortcut.
        let keys_free = !ui::window_placement::modal_dialog_showing(ctx);
        // App-level undo/redo, main window only (a piano roll has its own).
        if keys_free && !ctx.egui_wants_keyboard_input() {
            if actions::pressed(ctx, actions::Action::Undo) {
                self.undo();
            } else if actions::pressed(ctx, actions::Action::Redo) {
                self.redo();
            }
        }
        if keys_free {
            self.handle_export_shortcut(ctx);
            self.handle_rename_shortcut(ctx);
            self.handle_group_shortcuts(ctx);
            self.handle_link_shortcut(ctx);
            self.handle_fixed_keys(ctx);
        }

        // Computer keyboard as a scale-locked MIDI keyboard
        // (`plans/20260923.ComputerKeyboardAsMidi.md`). Targets
        // the focus track, the same way `self.midi` above
        // targets it for real hardware -- both are just producers into
        // the same per-track live-event queue (`TrackHandle::note_on`/
        // `note_off`), so a real MIDI keyboard and this one coexist
        // with nothing to coordinate.
        self.feed_main_window_keys(ctx, keys_free);

        // Escape and the live Move/Copy cursor of a carried effect; the rows
        // that refuse it set NoDrop later in the frame.
        self.handle_effect_drag(ctx);

        // A ghost label follows the cursor while dragging (`ui::draw_drag_
        // ghost`, shared with any plugin editor's own separate viewport
        // that's a valid cross-window drop target — the Drum Kit's own
        // pads call the same function with their own locally-resolved
        // text, from inside `drumkit_ui::draw_panel`).
        if let Some(payload) = &self.dragging {
            let (glyph, name) = self.drag_label(payload);
            // The ghost adds its verb or caption to the noun the Status bar uses.
            let text = match payload {
                DragPayload::EffectSlot { .. } if app_effect_move::copy_held(ctx) => {
                    format!("{glyph} Copy {name}")
                }
                DragPayload::EffectSlot { .. } => format!("{glyph} Move {name}"),
                DragPayload::RouteConnection { .. } => format!("{glyph} Route"),
                DragPayload::TrackReorder { .. } => format!("{glyph} Reorder"),
                _ => format!("{glyph} {name}"),
            };
            ui::draw_drag_ghost(ctx, pointer_pos, text);
        }

        self.perf.frame_trace.mark("pre-draw");
        self.hold_layer_rows(ctx);
        self.refresh_track_layout();
        self.follow_playhead_view();
        if self.tracks_view.follow_animation.is_some()
            || self.tracks_view.in_flight.is_some()
            || self.tracks.iter().any(|t| t.view.layers_shown.is_some())
        {
            ui::pace::keep_moving(ctx, ui::pace::Pace::Motion);
        }
        self.update_eraser(ctx);
        self.with_main_window_edits(ctx, |app| {
            app.perf.frame_trace.lap();
            app.draw_top_bar(ui);
            app.perf.frame_trace.mark("top menu");
            app.draw_file_browser(ui);
            app.perf.frame_trace.mark("browser");
            app.draw_mixer(ui);
            app.perf.frame_trace.mark("mixer");
            app.draw_bottom_panel(ui);
            app.take_slot_editor_request(ctx);
            app.perf.frame_trace.mark("effects pane");
            app.draw_central_panel(ui);
            app.perf.frame_trace.mark("tracks");
        });
        // A click on the cover over a held control says who holds it, with "Take over…".
        if let Some(piece) = ui::widgets::take_held_click(ctx) {
            self.refuse_if_held(piece);
        }
        self.draw_shortcuts_help(ctx);
        // The one editor policy (`app_tracks.rs`): Escape in the root window is read here,
        // applied after every window drew, so an open this frame wins over it.
        let close_editor = keys_free && self.editor_close_requests(ctx);

        // `draw_instrument_windows` needs first crack at `self.dragging`
        // while it's still valid: on the exact frame the button is
        // released, a Drum Kit pad's own cross-window drop resolution
        // (`drumkit_ui::AppDrag::released`) reads it to know a drop just
        // landed, so the unconditional clear below must run after it (run
        // first, it wipes the drop before the Drum Kit sees it). It is a
        // catch-all for anything neither `draw_central_panel` (same-window drops,
        // already resolved by the time it returns) nor `draw_instrument_
        // windows` (clears it itself via `any_drumkit_drag_resolved`
        // when it resolves one) claimed.
        self.perf.frame_trace.lap();
        self.draw_instrument_windows(ctx);
        self.perf.frame_trace.mark("instrument windows");
        if ctx.input(|i| i.pointer.any_released()) {
            self.end_unclaimed_drag();
        }

        self.draw_piano_roll_windows(ctx);
        self.perf.frame_trace.mark("piano roll windows");
        // After the main window, the instrument wrappers and the piano rolls fed the computer
        // keyboard; the effect wrappers, drawn below, are applied on the next frame.
        self.apply_keyboard_events(ctx);
        self.perf.frame_trace.lap();
        self.draw_automation_editor_windows(ctx);
        self.draw_sample_editor_window(ctx);
        self.perf.frame_trace.mark("automation editors");
        self.draw_bus_window(ctx);
        self.perf.frame_trace.mark("bus window");
        self.draw_web_inspector(ctx);
        self.draw_plugin_manager(ctx);
        // Below the missing-plugins dialog, should an open have left both.
        self.draw_welcome(ctx);
        self.draw_about(ctx);
        self.draw_missing_plugins(ctx);
        self.draw_download_confirm(ctx);
        self.draw_online_libraries_window(ctx);
        self.send_editor_focus(ctx);

        self.draw_folder_picker_window(ctx);
        self.draw_missing_plugin_dialogs(ctx);
        self.draw_export_dialog(ctx);
        self.draw_freeze_dialog(ctx);
        self.draw_bake_dialog(ctx);
        self.draw_sample_library_manager_window(ctx);
        if ui::widgets::take_misdrop(ctx) {
            self.status.info(ui::widgets::NO_FILES_HERE);
        }
        self.perf.frame_trace.mark("dialogs");
        let effects_space_toggled = self.draw_effect_windows(ctx);
        self.perf.frame_trace.mark("effect windows");
        self.apply_editor_close_policy(ctx, close_editor);
        // Space in an effect editor reaches the transport too.
        if effects_space_toggled {
            self.toggle_playback_by_space();
        }

        self.perf.frame_trace.mark("draw");
        // Push per-track state into the audio-shared handles once per frame.
        let beats_per_bar = self.bar_beats();
        self.sync_hardware_buses();
        self.sync_routes_to_engine();
        self.refresh_frozen_audio();
        // A Group's Mute or Solo reaches its members the same frame.
        self.push_mutes_to_engine();
        self.publish_midi_notes(beats_per_bar);
        self.clip_audio.released = ctx.input(|i| i.pointer.any_released());
        self.publish_clip_schedules();

        // A deferred removal needs the next frame promptly.
        if !self.pending_track_removal.is_empty() || !self.retired_tracks.is_empty() {
            ctx.request_repaint();
        }
        self.session_marker_frame();
        ui::ui_scale::judge_saved(ctx);
        if let Some(line) = self.perf.frame_trace.finish() {
            app_state::frame_trace_log(&line);
        }
    }

    /// Silences every track before plugins are dropped: a plugin torn down
    /// mid-voice segfaulted on exit (Vital).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // A plugin calling `exit` from here on ends the user's quit, not a crash to restart.
        platform::signals::mark_run_closing();
        // A plain close with nothing unsaved reaches neither `quit_now` nor a home change.
        self.leave_presence();
        if let Some(audio) = &self.audio {
            audio.stop_at(self.transport_start.start_beat);
        }
        self.abandon_export();
        self.release_working_folder();
        self.takes.finish_takes_for_exit();
        self.purge_parked_samples();
        self.housekeep_data_dir_on_exit();
        self.graceful_shutdown_plugins();
        #[cfg(windows)]
        online_libraries::win::stop();
        self.shut_down_link();
        if let Some(run) = &self.smoke {
            run.report_shutdown();
        }
    }
}

/// Every note `instance` plays, in absolute song beats, within its
/// trimmed window, loop included (`midi_clip::expand_notes`, the same
/// mapping the Tracks pane draws the loop markers from).
fn instance_notes(
    instance: &MidiClipInstance,
    midi_library: &[crate::midi_clip::MidiClip],
    beats_per_bar: f32,
) -> Vec<audio::PlacedMidiNote> {
    instance_curved_notes(instance, midi_library, beats_per_bar)
        .into_iter()
        .map(|c| c.note)
        .collect()
}

/// `instance_notes` with each note's mid-note expression curves, as written.
fn instance_curved_notes(
    instance: &MidiClipInstance,
    midi_library: &[crate::midi_clip::MidiClip],
    beats_per_bar: f32,
) -> Vec<audio::CurvedNote> {
    instance_window(instance, midi_library, beats_per_bar).map_or_else(
        Vec::new,
        |(clip, trim, length)| {
            let expanded =
                crate::midi_clip::expand_notes(&clip.notes, trim, length, clip.loop_region());
            placed_curved_notes(instance.start_beat, expanded)
        },
    )
}

/// The notes `instance` plays in the song: as written, then through the clip's performance
/// settings (`midi_performance::perform`) in the project's `key`. The views keep
/// `instance_notes`.
fn instance_performed_notes(
    instance: &MidiClipInstance,
    midi_library: &[crate::midi_clip::MidiClip],
    beats_per_bar: f32,
    key: crate::midi_clip::NoteKey,
) -> Vec<audio::CurvedNote> {
    let Some((clip, trim, length)) = instance_window(instance, midi_library, beats_per_bar) else {
        return Vec::new();
    };
    performed_curved_notes(
        clip,
        trim,
        length,
        clip.loop_region(),
        0,
        instance.start_beat,
        key,
    )
}

/// `clip`'s notes over a window of `window_len` beats from content beat `trim` through
/// `region` (`midi_clip::expand_notes`), through the clip's performance settings, each
/// offset placed from song beat `start_beat`. `first_pass` is added to every note's pass
/// before it performs (a clip played alone counts its wraps there; the song passes 0).
/// `key` is the project's. Shared by the song and the clips played alone
/// (`SlimphonicApp::clip_alone_notes`).
fn performed_curved_notes(
    clip: &crate::midi_clip::MidiClip,
    trim: f32,
    window_len: f32,
    region: Option<crate::midi_clip::LoopRegion>,
    first_pass: u32,
    start_beat: f32,
    key: crate::midi_clip::NoteKey,
) -> Vec<audio::CurvedNote> {
    let mut notes = placed_curved_notes(
        start_beat,
        performed_expanded(clip, trim, window_len, region, first_pass, key),
    );
    if clip.bypasses_midi_effects() {
        notes.iter_mut().for_each(|c| c.note.bypass = true);
    }
    notes
}

/// `performed_curved_notes` before placing: offsets from the window's start, each note still
/// naming its written note (`ExpandedNote::source`). The key reaches the performance only as
/// the clip's root flags, and only when it reads them.
fn performed_expanded(
    clip: &crate::midi_clip::MidiClip,
    trim: f32,
    window_len: f32,
    region: Option<crate::midi_clip::LoopRegion>,
    first_pass: u32,
    key: crate::midi_clip::NoteKey,
) -> Vec<crate::midi_clip::ExpandedNote> {
    let mut expanded = crate::midi_clip::expand_notes(&clip.notes, trim, window_len, region);
    if !clip.performance.is_neutral() {
        for n in &mut expanded {
            n.pass += first_pass;
        }
        let segments = crate::midi_clip::content_segments(trim, window_len, region);
        let roots = clip.performance.reads_key().then(|| clip.root_flags(key));
        expanded = crate::midi_performance::perform(
            expanded,
            &clip.notes,
            &segments,
            window_len,
            &clip.performance,
            roots.as_deref(),
        );
    }
    expanded
}

/// How `clip`'s written notes play on pass `pass`, for the piano roll's played view: a window
/// from content beat 0 to the loop end (the whole clip without a loop), performed as that
/// pass, each written note's first occurrence by its id. A note the window does not play
/// (one after the loop end) has none; one in the window none of whose notes plays (Chance
/// dropped them all) is listed as skipped. Every note the panel added in the window is listed too. `key` is the project's.
fn played_notes(
    clip: &crate::midi_clip::MidiClip,
    beats_per_bar: f32,
    pass: u32,
    key: crate::midi_clip::NoteKey,
) -> crate::midi_performance::PlayedNotes {
    let region = clip.loop_region();
    let window = region.map_or_else(|| clip.length_beats(beats_per_bar), |r| r.end);
    let mut played = crate::midi_performance::PlayedNotes::default();
    // Every written note any of whose generated notes plays, an Arp's later steps included.
    let mut playing = std::collections::HashSet::new();
    for n in performed_expanded(clip, 0.0, window, region, pass, key) {
        if let Some(written) = clip.notes.get(n.source) {
            playing.insert(written.id);
        }
        if n.added {
            played.added.push(crate::midi_performance::AddedNote {
                start: n.offset,
                length: n.length_beats,
                pitch: n.note,
                velocity: n.velocity,
            });
            continue;
        }
        let Some(written) = clip.notes.get(n.source) else {
            continue;
        };
        played
            .written
            .entry(written.id)
            .or_insert(crate::midi_performance::PlayedNote {
                start: n.offset,
                length: n.length_beats,
                velocity: n.velocity,
                pan: n.expressions.pan,
                tuning: n.expressions.tuning,
            });
    }
    // A written note in the window none of whose generated notes plays was skipped: by Chance
    // on every one of its steps.
    played.skipped = crate::midi_clip::expand_notes(&clip.notes, 0.0, window, region)
        .iter()
        .filter_map(|n| clip.notes.get(n.source).map(|w| w.id))
        .filter(|id| !playing.contains(id))
        .collect();
    played
}

/// The loop pass `instance` plays at `song_beat` (its `ExpandedNote::pass`), `None` outside
/// its window.
fn placement_pass_at(
    instance: &MidiClipInstance,
    midi_library: &[crate::midi_clip::MidiClip],
    beats_per_bar: f32,
    song_beat: f32,
) -> Option<u32> {
    let (clip, trim, length) = instance_window(instance, midi_library, beats_per_bar)?;
    let offset = song_beat - instance.start_beat;
    if !(0.0..length).contains(&offset) {
        return None;
    }
    let segments = crate::midi_clip::content_segments(trim, length, clip.loop_region());
    let pass = segments.iter().rposition(|s| s.offset <= offset)?;
    Some(pass as u32)
}

/// `instance`'s clip, the content beat its window starts at and the window's length.
fn instance_window<'a>(
    instance: &MidiClipInstance,
    midi_library: &'a [crate::midi_clip::MidiClip],
    beats_per_bar: f32,
) -> Option<(&'a crate::midi_clip::MidiClip, f32, f32)> {
    let clip = midi_library.iter().find(|c| c.id == instance.midi_id)?;
    let length = instance.effective_length(midi_library, beats_per_bar);
    Some((clip, playing_trim(instance, clip), length))
}

/// The one mapper from a placement's expanded notes to the engine's notes in song beats.
fn placed_curved_notes(
    start_beat: f32,
    expanded: Vec<crate::midi_clip::ExpandedNote>,
) -> Vec<audio::CurvedNote> {
    expanded
        .into_iter()
        .map(|n| audio::CurvedNote {
            note: audio::PlacedMidiNote {
                note: n.note,
                start_beat: start_beat + n.offset,
                length_beats: n.length_beats,
                velocity: n.velocity,
                release_velocity: n.release_velocity,
                expressions: n.expressions,
                bypass: false,
            },
            curves: n.curves,
        })
        .collect()
}

/// The content beat `instance` plays from at its start. A generator pinned to the
/// song's bars: step 1 sits on bar 1, so the content under the placement's start is
/// wherever the cycle then is, whatever the trim says (a left-edge trim moves start
/// and trim together). Shared by playback (`instance_notes`) and the editors' song
/// playhead (`app_midi::song_to_content_beat`), so what is shown is what plays.
fn playing_trim(instance: &MidiClipInstance, clip: &crate::midi_clip::MidiClip) -> f32 {
    match &clip.generator {
        Some(g) if g.phase() == midi_generator::Phase::SongBars && clip.loop_end > 0.0 => {
            instance.start_beat.rem_euclid(clip.loop_end)
        }
        _ => instance.trim_start,
    }
}

#[cfg(test)]
mod instance_notes_tests {
    use super::*;
    use crate::clip_placement::PlacementLength;

    #[test]
    fn a_note_still_sounding_at_trim_start_is_cut_short_not_dropped() {
        let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
        // Still sounding at beat 2, the trim point.
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 4.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            placement: Placement {
                start_beat: 10.0,
                trim_start: 2.0,
                length: PlacementLength::Pinned(4.0),
            },
        };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert_eq!(
            notes.len(),
            1,
            "expected the straddling note to still play, just shortened"
        );
        assert_eq!(
            notes[0].start_beat, 10.0,
            "should start right at the instance's own beginning"
        );
        assert_eq!(
            notes[0].length_beats, 2.0,
            "should be cut down to whatever's left after the trim point"
        );
    }

    #[test]
    fn a_note_entirely_before_trim_start_is_still_dropped() {
        let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            placement: Placement {
                start_beat: 10.0,
                trim_start: 2.0,
                length: PlacementLength::Pinned(4.0),
            },
        };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert!(
            notes.is_empty(),
            "a note that ends before the trim point shouldn't play at all"
        );
    }

    #[test]
    fn a_looped_note_still_sounding_at_trim_start_is_cut_short() {
        let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
        clip.loop_end = 8.0;
        clip.notes.push(crate::midi_clip::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 4.0,
            velocity: 100,
            release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
            expressions: Vec::new(),
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            placement: Placement {
                start_beat: 10.0,
                trim_start: 2.0,
                length: PlacementLength::Pinned(2.0),
            },
        };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert_eq!(
            notes.len(),
            1,
            "expected the same cut-short treatment inside a looped motif"
        );
        assert_eq!(notes[0].start_beat, 10.0);
        assert_eq!(notes[0].length_beats, 2.0);
    }

    #[test]
    fn a_stretched_instance_plays_the_intro_once_then_loops_in_song_beats() {
        let mut clip = crate::midi_clip::MidiClip::new(1, "Test".to_string());
        clip.loop_start = 4.0;
        clip.loop_end = 8.0;
        for (id, start) in [(1, 0.0), (2, 4.0), (3, 8.0)] {
            clip.notes.push(crate::midi_clip::MidiNote {
                id,
                note: 60 + id as u8,
                start_beat: start,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            placement: Placement {
                start_beat: 16.0,
                trim_start: 0.0,
                length: PlacementLength::Pinned(16.0),
            },
        };
        let starts: Vec<(u8, f32)> = instance_notes(&inst, &midi_library, 4.0)
            .iter()
            .map(|n| (n.note, n.start_beat))
            .collect();
        assert_eq!(starts, vec![(61, 16.0), (62, 20.0), (62, 24.0), (62, 28.0)]);
    }
}

/// Needs private `Track`/`InstrumentHandle` fixtures, hence here.
#[cfg(test)]
mod last_touched_parameter_tests {
    use super::*;
    use crate::parameters::{self, ParameterId, ParameterOwner};

    fn control(name: &str) -> effects::EffectControl {
        effects::EffectControl::new(
            name.to_string(),
            Arc::new(atomic_value::AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        )
    }

    fn track_with_instrument_and_effect(
        track_id: u64,
    ) -> (Track, effects::EffectControl, effects::EffectControl) {
        let mut track = Track::new("Synth", audio::TrackHandle::new(track_id), track_id);
        let instrument_control = control("Cutoff");
        track.slot = InstrumentSlot::Plugin(Arc::new(InstrumentHandle {
            source: crate::plugin_source::PluginSource::Clap {
                path: PathBuf::new(),
                plugin_id: "test.instrument".to_string(),
            },
            display_name: "Test Synth".to_string(),
            controls: vec![instrument_control.clone()],
            sample_path: Mutex::new(None),
            bar: Default::default(),
        }));
        let effect_control = control("Threshold");
        let slot = effects::EffectSlot::new(
            "Test Gate".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            vec![effect_control.clone()],
            Box::new(crate::effects::NoopEffect),
            None,
        );
        track.track.effects.edit(|slots| slots.push(slot));
        (track, instrument_control, effect_control)
    }

    #[test]
    fn resolved_touch_round_trips_through_the_mailbox_unchanged() {
        parameters::record_resolved_touch(
            ParameterId::PluginParam(ParameterOwner::TrackStrip(7), 0),
            "Kick — Volume".to_string(),
        );
        match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Resolved(id, name)) => {
                assert_eq!(
                    id,
                    ParameterId::PluginParam(ParameterOwner::TrackStrip(7), 0)
                );
                assert_eq!(name, "Kick — Volume");
            }
            other => panic!("expected a Resolved touch, got {}", other.is_some()),
        }
        assert!(
            parameters::take_pending_touch().is_none(),
            "the mailbox should be empty once drained"
        );
        let fixed = control("Mode").with_meta(effects::ControlMeta {
            flags: effects::ControlFlags::from_clap(0),
            ..Default::default()
        });
        parameters::record_control_touch(&fixed);
        assert!(
            parameters::take_pending_touch().is_none(),
            "no lane takes it"
        );
    }

    #[test]
    fn control_touch_on_an_instrument_resolves_to_its_own_owning_track() {
        let (track, instrument_control, _effect_control) = track_with_instrument_and_effect(1);
        let master_effects = effects::EffectChain::new();

        parameters::record_control_touch(&instrument_control);
        let (weak, fallback) = match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Control(weak, fallback)) => (weak, fallback),
            other => panic!("expected a Control touch, got {}", other.is_some()),
        };
        let (id, name) = parameters::resolve_control_touch(
            std::slice::from_ref(&track),
            Some(&master_effects),
            &weak,
            &fallback,
        );
        assert_eq!(
            id,
            Some(ParameterId::PluginParam(ParameterOwner::Instrument(1), 0))
        );
        assert_eq!(name, "Synth — Cutoff");
    }

    #[test]
    fn control_touch_on_a_track_effect_slot_resolves_with_the_slots_own_id() {
        let (track, _instrument_control, effect_control) = track_with_instrument_and_effect(2);
        let master_effects = effects::EffectChain::new();
        let slot_id = track.track.effects.snapshot()[0].id;

        parameters::record_control_touch(&effect_control);
        let (weak, fallback) = match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Control(weak, fallback)) => (weak, fallback),
            other => panic!("expected a Control touch, got {}", other.is_some()),
        };
        let (id, name) = parameters::resolve_control_touch(
            std::slice::from_ref(&track),
            Some(&master_effects),
            &weak,
            &fallback,
        );
        assert_eq!(
            id,
            Some(ParameterId::PluginParam(
                ParameterOwner::TrackEffect(2, slot_id),
                0
            ))
        );
        assert_eq!(name, "Synth — Test Gate — Threshold");
    }

    #[test]
    fn control_touch_on_a_master_effect_slot_resolves_with_no_track_id() {
        let tracks: Vec<Track> = Vec::new();
        let master_effects = effects::EffectChain::new();
        let master_control = control("Ceiling");
        let slot = effects::EffectSlot::new(
            "Test Limiter".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            vec![master_control.clone()],
            Box::new(crate::effects::NoopEffect),
            None,
        );
        let slot_id = slot.id;
        master_effects.edit(|slots| slots.push(slot));

        parameters::record_control_touch(&master_control);
        let (weak, fallback) = match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Control(weak, fallback)) => (weak, fallback),
            other => panic!("expected a Control touch, got {}", other.is_some()),
        };
        let (id, name) =
            parameters::resolve_control_touch(&tracks, Some(&master_effects), &weak, &fallback);
        assert_eq!(
            id,
            Some(ParameterId::PluginParam(
                ParameterOwner::MasterEffect(slot_id),
                0
            ))
        );
        assert_eq!(name, "Master — Test Limiter — Ceiling");
        if let Some(ParameterId::PluginParam(owner, _)) = id {
            assert_eq!(
                owner.track_id(),
                None,
                "a Master-effect parameter isn't scoped to any one track"
            );
        }
    }

    #[test]
    fn a_control_that_matches_nothing_falls_back_to_its_own_captured_name() {
        // The control's own plugin/slot isn't in `tracks`/`master_effects`
        // at all — e.g. it was removed the same frame it was touched.
        let orphan = control("Orphaned Param");
        let weak = std::sync::Arc::downgrade(&orphan.value);
        let tracks: Vec<Track> = Vec::new();
        let master_effects = effects::EffectChain::new();
        let (id, name) = parameters::resolve_control_touch(
            &tracks,
            Some(&master_effects),
            &weak,
            "Orphaned Param",
        );
        assert_eq!(id, None);
        assert_eq!(name, "Orphaned Param");
    }

    /// The type is a checked contract, not an unread field list.
    #[test]
    fn last_touched_parameter_carries_every_field_a_future_ui_would_need() {
        let touch = parameters::LastTouchedParameter {
            id: Some(ParameterId::PluginParam(ParameterOwner::TrackStrip(3), 1)),
            display_name: "Kick — Pan".to_string(),
            at: 12.5,
        };
        assert_eq!(
            touch.id,
            Some(ParameterId::PluginParam(ParameterOwner::TrackStrip(3), 1))
        );
        assert_eq!(touch.display_name, "Kick — Pan");
        assert_eq!(touch.at, 12.5);
    }
}

fn main() -> eframe::Result<()> {
    platform::process::no_system_error_boxes();
    // The plugin probe child: no window, no audio, no settings (`web_catalog/probe.rs`).
    if let Some(code) = web_catalog::probe::child_mode_entry() {
        vst3_host::exit_modules();
        clap_host::deinit_entries();
        std::process::exit(code);
    }
    // The Online libraries' web child: GTK and WebKit, never loaded in the app itself
    // (`online_libraries/child/`).
    if let Some(code) = online_libraries::child::child_mode_entry() {
        std::process::exit(code);
    }
    // The plugin host child of the sandbox: one hosted plugin per process, no window of its own
    // (`plugin_sandbox/`).
    if let Some(code) = plugin_sandbox::child_mode_entry() {
        std::process::exit(code);
    }
    // Read once; `--version` and `--self-test` answer on the terminal, so before the log redirect.
    let command_line = app_command_line::command_line();
    if command_line.version {
        println!("Slimphonic {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    if command_line.self_test {
        std::process::exit(app_self_test::run_and_report());
    }
    app_log::redirect_for_gui_run();
    crash_record::install_for_gui_run();
    let _panic_is_no_exit_call = platform::signals::RunEndsOnUnwind;
    // A smoke run plays on the user's desktop: its window must not take the keyboard.
    let smoke = app_smoke::requested();
    let ui_scale = settings::load_ui_scale();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // The window's class: a desktop ties it to packaging/linux's menu entry by it.
            .with_app_id("eu.slimphonic.Slimphonic")
            .with_inner_size(ui::ui_scale::MAIN_SIZE * ui::ui_scale::factor(ui_scale))
            .with_active(!smoke),
        // XWayland only: a forced backend wins over `WAYLAND_DISPLAY`.
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11 as _;
            builder.with_x11();
        })),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Slimphonic",
        native_options,
        Box::new(move |cc| {
            embedded_gui::keep_foreign_x_errors_from_winit(cc);
            embedded_gui::remember_main_window(cc);
            if smoke {
                embedded_gui::map_main_window_without_focus();
            }
            fd_waker::set_repaint_context(&cc.egui_ctx);
            gui_wake::start(cc.egui_ctx.clone());
            // The DAW has one look. Pinned before any style is set: on "follow the system" a
            // desktop switch to light would move egui to its other, untouched style.
            cc.egui_ctx.set_theme(egui::ThemePreference::Dark);
            fonts::apply_text_style_sizes(&cc.egui_ctx);
            // Ctrl+Plus/Minus/0 are the Tracks zoom (`actions`); egui's whole-UI zoom stays off.
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            ui::ui_scale::install(&cc.egui_ctx, ui_scale);
            cc.egui_ctx.set_visuals(theme::daw_visuals());
            // egui (0.31+) turns these on in debug builds: orange "Unaligned" lines on any
            // rect off the pixel grid and a warning when a rect changes id, both flashing while
            // a window lays itself out. A debug build should look like the release one.
            // `Style::debug` exists only in debug builds.
            #[cfg(debug_assertions)]
            cc.egui_ctx.global_style_mut(|s| {
                s.debug.show_unaligned = false;
                s.debug.warn_if_rect_changes_id = false;
            });
            // Context-wide: secondary viewports share it, so once is enough.
            cc.egui_ctx.set_fonts(fonts::font_definitions());

            let (audio, audio_error) = match audio::AudioEngine::new() {
                Ok(engine) => (Some(engine), None),
                Err(e) => {
                    eprintln!("Failed to initialize audio: {e}");
                    (None, Some(e))
                }
            };

            let mut app =
                SlimphonicApp::new_with(cc.egui_ctx.clone(), audio, audio_error, command_line);
            app.smoke = app_smoke::SmokeRun::from_env();
            if let Some(run) = &app.smoke {
                run.guard(cc.egui_ctx.clone());
            }
            Ok(Box::new(app))
        }),
    );
    // The window closed on purpose: the next start has nothing to recover, whatever a plugin's
    // exit does (the app is dropped, the Master's plugins with it), and the coming `exit` is
    // the app's own.
    app_session_marker::remove_own_marker();
    vst3_host::exit_modules();
    clap_host::deinit_entries();
    platform::signals::mark_run_ended();
    if smoke {
        // Without this line a fault came at or before the plugins' exit, with it in the teardown.
        eprintln!("[smoke] exit done");
    }
    result
}
