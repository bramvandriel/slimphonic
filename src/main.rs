mod audio;
mod automation;
// `biquad` is a real dependency (see Cargo.toml's own comment), not a
// `mod` here — `crates/biquad`, shared with `plugins/slimphony_
// parametric_eq`'s separate Cargo project.
mod clap_host;
mod effects;
mod embedded_gui;
// `fft` is now a standalone crate (crates/fft), not a module here — see
// its own doc comment for why (shared with the Parametric EQ plugin's
// Linear Phase mode, same reasoning as `biquad`).
#[cfg(test)]
mod alloc_tracking;
mod app_automation;
mod app_clip_preview;
mod app_midi;
mod app_project_io;
mod app_samples;
mod app_tracks;
mod app_transport;
mod app_undo;
mod atomic_value;
mod instrument;
mod ladspa;
mod live_events;
mod lock;
mod metering;
mod midi;
mod midi_file;
mod name_color;
mod oversampling;
mod parameters;
mod piano_roll;
mod plugin_readouts;
mod project;
mod settings;
mod theme;
mod thread_pool;
mod ui;
mod vst3_host;

#[cfg(test)]
use crate::lock::LockIgnorePoison;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;

/// A `#[cfg(test)]`-only counting global allocator — exists purely so
/// `effects::sidechain_tests` can *prove*, not just assert by
/// inspection, that `EffectChain::process`'s own sidechain resolution
/// no longer allocates a fresh `Vec` per call once its scratch buffer
/// has already grown to the right size (the actual fix `plans/
/// P.Sidechain.md`'s own follow-up made — see that test's own doc
/// comment). Never compiled into a real build: gated on `#[cfg(test)]`
/// at both the module and the `#[global_allocator]` static, so it has
/// zero effect on `cargo build --release`. Wraps `System` (the same
/// allocator every non-test build already uses) rather than replacing
/// its behavior — just counts calls.
///
/// **Thread-local, not a single shared atomic** — `cargo test` runs
/// tests concurrently by default, so a plain global counter picks up
/// every *other* test's own allocations happening on other threads at
/// the same time, not just the one test actually measuring itself
/// (this was a real, observed false failure the first time this was
/// written with a shared `AtomicUsize`: passed in isolation, failed as
/// part of the full suite). A thread-local counter only ever sees
/// allocations from the thread that's actually running the test that
/// reads it.
#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator =
    alloc_tracking::CountingAllocator;

/// Shared row height for the main panel's track rows and the mixer's
/// track rows, so the two stay vertically aligned as tracks are
/// added/removed.
/// How often the unsaved-changes indicator re-fingerprints the session
/// model (`SlimphonyApp::dirty_fingerprint`).
const DIRTY_CHECK_INTERVAL_SECS: f64 = 0.25;

const ROW_HEIGHT: f32 = 38.0;
/// Shared vertical gap between consecutive rows in both the Tracks pane
/// and the Mixer — set explicitly (rather than left at egui's own
/// default `item_spacing.y`, 3.0) so both panels use the exact same
/// value and their rows stay aligned; half that default, per the
/// user's own call once the Mixer's old per-row separator line (see
/// `ui/mixer.rs`) was removed.
const ROW_GAP: f32 = 1.5;
pub(crate) const KNOB_SIZE: f32 = 28.0;

/// Fixed width of the track-name column. Fixed (rather than
/// content-driven) so every row's timeline lane starts at the same x
/// position, and so the ruler can reserve the identical amount of space.
const NAME_COL_WIDTH: f32 = 92.0;
const NAME_MAX_CHARS: usize = 11;
const MUTE_COL_WIDTH: f32 = 24.0;
/// Width of the track-reorder drag-handle column, leftmost in every
/// track row (before the input-volume knob).
const REORDER_HANDLE_WIDTH: f32 = 16.0;
/// Height of the timing ruler shown above the track rows. The mixer
/// panel reserves the same amount of empty space above its rows so the
/// two panels' rows line up.
const RULER_HEIGHT: f32 = 20.0;
/// One text size used everywhere in the UI; headings are distinguished by
/// weight (bold), not by a larger size.
const UI_FONT_SIZE: f32 = 13.0;

/// Every volume knob in the DAW (track input, mixer output, Master,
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
pub(crate) const GRID_OPTIONS: [u32; 7] = [1, 2, 3, 4, 6, 8, 12];
/// Audio callback buffer sizes offered in the top bar — `None` is the
/// device's own default; the rest are frames per callback, powers of two
/// like every other audio app offers. Larger trades latency for headroom,
/// which matters once a plugin-heavy chain is doing real work per block.
const BUFFER_SIZE_OPTIONS: [Option<u32>; 7] = [
    None,
    Some(64),
    Some(128),
    Some(256),
    Some(512),
    Some(1024),
    Some(2048),
];
/// How long a press-and-hold on a MIDI tab entry takes to trigger a
/// rename, in seconds.
const LONG_PRESS_SECONDS: f64 = 0.5;
/// How long `draw_piano_roll_windows`/`draw_effect_windows` keep re-
/// sending `ViewportCommand::Focus` to a pop-out window that just
/// (re)opened — see `piano_roll::MidiClip::focus_until`'s own doc
/// comment for why a single request isn't reliable enough on its own.
/// Not piano-roll-specific despite the name's history: the exact same
/// race applies to any `show_viewport_immediate`-based window, and an
/// effect editor window (`ui/effects_ui.rs`) — the Parametric EQ's own
/// panel in particular, being the heaviest of them to render — can
/// reopen behind the main window for the same reason a piano roll
/// once could.
pub(crate) const VIEWPORT_FOCUS_RETRY_SECS: f64 = 0.5;

pub(crate) fn grid_option_label(division: u32) -> String {
    format!("1/{division}")
}

/// Rounds `beat` to the nearest grid line when snapping is on; returns it
/// unchanged otherwise. A free function (not a `&self` method) so it can
/// be called from inside closures that already hold a mutable borrow of
/// `self.tracks` — `SlimphonyApp::snap_beat` just delegates here.
fn snap_beat(beat: f32, grid_division: u32, snap_enabled: bool) -> f32 {
    if !snap_enabled {
        return beat;
    }
    let step = 1.0 / grid_division as f32;
    (beat / step).round() * step
}

/// A piano roll's standalone "audition just this clip" playback — see
/// `SlimphonyApp::step_clip_preview`. Never touches the song transport;
/// just fires `note_on`/`note_off` directly on `track_id`'s track on a
/// wall-clock timer, looping every `clip.length_beats(...)`.
struct ClipPreview {
    clip_id: u64,
    track_id: u64,
    /// `SlimphonyApp::ui_time` when the current loop iteration's beat 0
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
/// referenced by `midi_id`) on a track's lane. The same clip can be
/// placed several times — on one track or several — each instance with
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
    /// position in the track's list.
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
            None => midi_library
                .iter()
                .find(|c| c.id == self.midi_id)
                .map(|c| (c.length_beats(beats_per_bar) - self.trim_start).max(0.0))
                .unwrap_or(0.0),
        }
    }
}

/// A named, reusable sample living in the project's shared library —
/// independent of any particular track, exactly mirroring the role
/// `piano_roll::MidiClip` plays for MIDI: placing it on a Sample track's
/// lane creates a `SampleClipInstance` that references this entry by id
/// rather than copying its name/path, so the same file dropped several
/// times (deduped by path in `SlimphonyApp::find_or_create_sample_clip`)
/// shares one name across every placement, and renaming it (shift-click a
/// placed instance, same gesture a track's own name uses) updates every
/// one of them at once.
#[derive(Clone)]
struct SampleLibraryClip {
    /// Stable identity — every instance referencing this entry, and the
    /// dedup lookup in `find_or_create_sample_clip`, are keyed off this.
    id: u64,
    name: String,
    path: PathBuf,
    /// The sample's own real playback duration in beats, at the tempo it
    /// was first dropped at — fixed for the life of this library entry.
    /// A placed instance can be resized past this freely (see
    /// `resize_right_result`'s own call site in `ui/tracks.rs`) — it just
    /// plays silence past the point playback reaches the sample's last
    /// frame, same as a MIDI instance stretched past its clip's notes.
    natural_length_beats: f32,
    /// A cached, coarse (min, max) waveform overview — see
    /// `audio::compute_waveform_peaks` — computed once when this entry
    /// is first created, drawn by `ui/tracks.rs`'s `draw_lane` inside
    /// every placed instance's own box, stretched/cropped to whatever
    /// portion of the sample that particular instance's `trim_start`/
    /// `length_beats` window actually covers.
    waveform_peaks: Vec<(f32, f32)>,
}

/// One placement of a library sample (`SampleLibraryClip`, referenced by
/// `sample_id`) on a `TrackKind::Sample` track's lane — same shape as
/// `MidiClipInstance`, right down to `trim_start`, kept so the
/// drag/resize code stays genuinely shared with `MidiClipInstance`
/// rather than a second, parallel implementation (see `hit_test_edges_
/// generic` in `ui/tracks.rs`). Played back through the track's own
/// hidden Sampler CLAP instance (see `Track::loaded_sample_id` and
/// `desired_sample_for_track`) exactly the way a MIDI instance is played
/// through the track's real instrument — `trim_start` becomes the
/// Sampler's own "Start Offset" param, set right before the note-on that
/// triggers this instance (see `audio::mix_callback`'s sample-note scan).
/// Right-click removes one placement; the library entry (and any other
/// placement of it) is untouched, same as a MIDI instance's own
/// right-click.
#[derive(Clone)]
struct SampleClipInstance {
    /// Stable identity for this placement, independent of its position
    /// in the track's list.
    id: u64,
    sample_id: u64,
    /// Where this instance starts in the song's absolute beats.
    start_beat: f32,
    trim_start: f32,
    /// The clip's current on-lane length — starts equal to the library
    /// entry's own `natural_length_beats` and shrinks/grows as the user
    /// drags either edge, clamped to `[min_len, natural_length_beats -
    /// trim_start]` (see `resize_left_result`/`resize_right_result`).
    length_beats: f32,
}

/// One placement of a library automation clip (`automation::
/// AutomationLibraryClip`) on a `TrackKind::Automation` track's lane —
/// mirrors `MidiClipInstance`'s own relationship to `piano_roll::
/// MidiClip` exactly (including drag-to-move and Ctrl+drag-to-duplicate,
/// via `DragPayload::AutomationInstance`), minus the loop-point/pinned-
/// length edge-resize that one supports and this doesn't need yet (an
/// instance's on-lane length always just matches its library clip's own
/// `length_beats` — see `ui/tracks.rs`'s own `TrackKind::Automation`
/// branches for exactly what's and isn't wired up).
#[derive(Clone)]
struct AutomationClipInstance {
    /// Stable identity for this placement, independent of the clip it
    /// references (several instances, on the same track or different
    /// ones, can share one `clip_id` — placing the same clip on a
    /// different track changes what it automates, since the clip itself
    /// carries no parameter reference at all).
    id: u64,
    clip_id: u64,
    /// Where this instance starts in the song's absolute beats.
    start_beat: f32,
}

/// Which library a shift-click-rename on a placed clip instance targets —
/// see `SlimphonyApp::renaming_clip`. Carries the *library* id
/// (`midi_id`/`sample_id`), not the placed instance's own id, since
/// renaming is always a library-level operation that shows up on every
/// placement.
#[derive(Clone, Copy, PartialEq, Debug)]
enum ClipRef {
    Midi(u64),
    Sample(u64),
    Automation(u64),
}

/// A discovered plugin, regardless of which backend hosts it — lets the
/// Plugins tab, the Instruments tab's file browser, and the effect-chain
/// drop logic treat LADSPA and CLAP identically everywhere except the one
/// spot that actually has to load one (`add_effect_to_chain`).
#[derive(Clone)]
enum AnyPluginInfo {
    Ladspa(Arc<ladspa::LadspaPluginInfo>),
    Clap(Arc<clap_host::ClapPluginInfo>),
    /// `vst3_host`'s own first-pass, single-effect-focused host — see
    /// that module's own doc comment for exactly what's (and isn't)
    /// supported yet.
    Vst3(Arc<vst3_host::Vst3PluginInfo>),
}

/// Identity, not structural equality — two `AnyPluginInfo`s are the
/// "same" plugin exactly when a real plugin would be (its own file path
/// plus whichever id distinguishes it from siblings in the same file:
/// a LADSPA library can export several plugins by index, a CLAP bundle
/// by string id). Used by the Browser's own Insts/Effects tab selection
/// highlighting to recognize "is this the row the user selected" across
/// frames, even though `available_plugins`/the on-disk browser cache
/// hand back fresh `AnyPluginInfo` values each time rather than the
/// exact same one.
impl PartialEq for AnyPluginInfo {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (AnyPluginInfo::Ladspa(a), AnyPluginInfo::Ladspa(b)) => {
                a.path == b.path && a.index == b.index
            }
            (AnyPluginInfo::Clap(a), AnyPluginInfo::Clap(b)) => {
                a.path == b.path && a.plugin_id == b.plugin_id
            }
            (AnyPluginInfo::Vst3(a), AnyPluginInfo::Vst3(b)) => {
                a.so_path == b.so_path && a.class_id == b.class_id
            }
            _ => false,
        }
    }
}

impl AnyPluginInfo {
    fn name(&self) -> &str {
        match self {
            AnyPluginInfo::Ladspa(p) => &p.name,
            AnyPluginInfo::Clap(p) => &p.name,
            AnyPluginInfo::Vst3(p) => &p.name,
        }
    }
    /// Whether this is a generator (droppable onto a track row, like the
    /// bundled Sampler/TriadicSynth) rather than an effect (droppable
    /// only onto a track's or Master's effect chain). LADSPA has no
    /// concept of an instrument at all — every LADSPA plugin is an effect.
    /// For VST3, `vst3_host::scan_plugins` already determined this at
    /// scan time by probing for a `kEvent`/input bus (see `Vst3PluginInfo
    /// ::is_instrument`'s own doc comment) — an effect-chain slot reload
    /// (`load_effect_onto_chain`) rebuilds a throwaway `Vst3PluginInfo`
    /// with this hardcoded `false` since it's never asked in that
    /// context either way.
    fn is_instrument(&self) -> bool {
        match self {
            AnyPluginInfo::Ladspa(_) => false,
            AnyPluginInfo::Clap(p) => p.is_instrument,
            AnyPluginInfo::Vst3(p) => p.is_instrument,
        }
    }
    fn hover_text(&self) -> String {
        match self {
            AnyPluginInfo::Ladspa(p) => format!(
                "{} (LADSPA)\n{} in / {} out, {} control{}\nDrag onto a track or Master's chain.",
                p.maker,
                p.audio_in_count,
                p.audio_out_count,
                p.control_count,
                if p.control_count == 1 { "" } else { "s" }
            ),
            AnyPluginInfo::Clap(p) if p.is_instrument => {
                format!("{} (CLAP instrument)\nClick: add as a new track. Drag onto a track: change its instrument. Drag onto the + slot: add a new track.", p.vendor)
            }
            AnyPluginInfo::Clap(p) => {
                format!("{} (CLAP)\nDrag onto a track or Master's chain.", p.vendor)
            }
            AnyPluginInfo::Vst3(_) => {
                "(VST3, experimental)\nDrag onto a track or Master's chain.".to_string()
            }
        }
    }
}

/// What's currently being dragged: a `.wav` or a plugin from the left
/// panel (droppable onto a track row or the add-track slot, an effect
/// plugin also onto a track's or Master's effect chain); an existing
/// MIDI instance or sample clip being repositioned/moved between tracks
/// (dragged directly off a track's own lane); a library MIDI clip being
/// placed as a brand-new instance (dragged from the Clips tab); or a
/// mixer routing connection being drawn from a track's own connector dot
/// to another strip's.
#[derive(Clone)]
enum DragPayload {
    Wav(PathBuf),
    /// Dragged (past the cable-pull radius) from a track's own routing
    /// endpoint — dropping it on another track's or Master's endpoint
    /// adds that destination to the source track's `route_targets`.
    /// Carries the source track's stable `id`, not its index, since the
    /// drag can outlive a reorder.
    RouteConnection {
        source_track_id: u64,
    },
    /// `grab_offset_beats` is where within the instance the drag actually
    /// started (beats past its own `start_beat`) — the landing preview
    /// and the eventual drop both subtract it back out, so the point you
    /// grabbed stays under the cursor instead of the instance's left
    /// edge always snapping there.
    MidiInstance {
        source_track_idx: usize,
        instance_id: u64,
        grab_offset_beats: f32,
    },
    MidiFromLibrary(u64),
    /// Same idea as `MidiInstance`, for a placed `SampleClipInstance` —
    /// only ever moves within/between Sample tracks.
    SampleInstance {
        source_track_idx: usize,
        instance_id: u64,
        grab_offset_beats: f32,
    },
    /// Same idea again, for a placed `AutomationClipInstance` — only ever
    /// moves within/between `TrackKind::Automation` tracks. No edge-
    /// resize counterpart yet (see that struct's own doc comment), so
    /// this is always a body-drag move, never a trim.
    AutomationInstance {
        source_track_idx: usize,
        instance_id: u64,
        grab_offset_beats: f32,
    },
    /// Same idea as `MidiFromLibrary`, for the Clips browser's own
    /// Automation section — dropping a fresh library clip onto an
    /// Automation track's lane places a new instance of it there.
    AutomationFromLibrary(u64),
    Plugin(AnyPluginInfo),
    /// Dragged from a track row's reorder handle — dropping it on
    /// another row moves it there. Indexed rather than id-keyed since the
    /// move is applied immediately on drop, the same frame the index is
    /// still valid.
    TrackReorder {
        from_idx: usize,
    },
}

/// Something `ui/recorder_ui.rs::draw_panel` wants done that needs
/// `&mut SlimphonyApp` it doesn't have (it's reached through a chain of
/// `&self`/free functions from `draw_effect_windows` — see that
/// function's own doc comment on why deferring rather than threading
/// `&mut self` all the way down). Collected per-frame by `draw_effect_
/// windows` and applied afterward by `apply_recorder_panel_action`, the
/// same "collect an action during a closure, apply it once the closure
/// (and its borrows) are done" shape `ui/tracks.rs` already uses for
/// drops onto a track lane.
enum RecorderPanelAction {
    /// Register a file (a whole take, or an already-trimmed selection
    /// `ui/recorder_ui.rs` wrote out) as a sample-library entry — the
    /// "Send to library" pane's two buttons both resolve to this, just
    /// with different paths.
    AddToLibrary(std::path::PathBuf),
    /// Register this file as a sample-library entry (same as
    /// `AddToLibrary`) *and* load it into `SlimphonyApp::loaded_clip` —
    /// the same "loaded into the cursor, a plain click on a Sample
    /// track's lane places it" mechanism a freshly dropped library
    /// sample already leaves behind (`ui/tracks.rs`'s own comments on
    /// `loaded_clip`). This is a deliberate substitute for real
    /// drag-and-drop out of the Recorder's editor: that editor is its
    /// own separate OS window (`ctx.show_viewport_immediate`), and a
    /// drag gesture that starts in one native window can't be dropped
    /// in a different one — the OS delivers the button-release back to
    /// whichever window still holds the implicit grab, not wherever the
    /// cursor visually ended up. Two ordinary clicks (one here, one on
    /// the destination track) sidestep that entirely.
    LoadIntoCursor(std::path::PathBuf),
    /// "Slice at Hitpoints": register every inter-hitpoint region
    /// (already trimmed to its own file by `ui/recorder_ui.rs`) as its
    /// own sample-library entry in one action — the auto-slicing
    /// feature from `plans/I.RecorderAndWaveEditor.md` decision 4,
    /// "treat each marker pair as one playable slice."
    SliceToLibrary(Vec<std::path::PathBuf>),
    /// Something went wrong (e.g. trimming a selection failed) that the
    /// panel itself has no status bar to report through — surfaced via
    /// the main window's own status message instead.
    ShowError(String),
}

/// Absolute paths to this app's two bundled CLAP instrument plugins —
/// baked in at compile time from the source tree's own location (`cargo
/// build` always knows where it is), same as any other build-time
/// constant. This only works for a locally built dev copy; a distributed
/// build would need these resolved relative to the installed app instead.
const BUNDLED_SAMPLER_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/plugins/slimphony_sampler/sampler.clap"
);
const BUNDLED_SAMPLER_ID: &str = "com.slimphony.sampler";
const BUNDLED_TRIADIC_SYNTH_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/plugins/slimphony_triadic_synth/triadic_synth.clap"
);
// Deliberately unchanged from the old "TriWave" id — see this
// plugin's own `.id` field in `plugins/slimphony_triadic_synth/
// triadic_synth_clap.c` for why a display-name rename doesn't also
// move the stable id.
const BUNDLED_TRIADIC_SYNTH_ID: &str = "com.slimphony.triwave_synth";
/// The Parametric EQ (`plugins/slimphony_parametric_eq`) — unlike
/// Sampler/TriadicSynth this isn't a "Basic" quick-add instrument (it's an
/// effect, discovered generically from `clap_host::default_search_
/// paths` the same way a third-party effect is), so there's no
/// matching `_PATH` constant to go with it — this id exists purely for
/// `ui/effects_ui.rs`'s dedicated-panel dispatch, matching
/// `BUNDLED_TRIADIC_SYNTH_ID`'s own role on the instrument side. Must match
/// `PLUGIN_ID` in `plugins/slimphony_parametric_eq/src/lib.rs` exactly.
const BUNDLED_PARAMETRIC_EQ_ID: &str = "com.slimphony.parametric-eq";
/// The Recorder (`plugins/slimphony_recorder`) — same "effect,
/// discovered generically, no `_PATH` quick-add constant" role as
/// `BUNDLED_PARAMETRIC_EQ_ID` above. Must match `PLUGIN_ID` in
/// `plugins/slimphony_recorder/src/lib.rs` exactly.
const BUNDLED_RECORDER_ID: &str = "com.slimphony.recorder";
/// The Delay (`plugins/slimphony_delay`) — same "effect, discovered
/// generically, no `_PATH` quick-add constant" role as `BUNDLED_
/// PARAMETRIC_EQ_ID` above. Must match `PLUGIN_ID` in `plugins/
/// slimphony_delay/src/lib.rs` exactly.
const BUNDLED_DELAY_ID: &str = "com.slimphony.delay";
/// The Reverb (`plugins/slimphony_reverb`) — same "effect, discovered
/// generically, no `_PATH` quick-add constant" role as `BUNDLED_
/// PARAMETRIC_EQ_ID` above. Must match `PLUGIN_ID` in `plugins/
/// slimphony_reverb/src/lib.rs` exactly. Supersedes that directory's
/// earlier `reverb.c` (a LADSPA plugin, scanned via `ladspa::default_
/// search_paths`'s own now-removed special case for it) — a real CLAP
/// plugin discovered the same way as every other bundled effect now.
const BUNDLED_REVERB_ID: &str = "com.slimphony.reverb";
/// The Drum Kit (`plugins/slimphony_drumkit`) — like TriadicSynth/Sampler,
/// reached through the generic discovered-plugin path (`clap_host::
/// default_search_paths` already includes `plugins/slimphony_drumkit`),
/// not a "Basic" quick-add constructed directly; this id exists purely
/// for `ui/effects_ui.rs`'s dedicated-panel dispatch, matching `BUNDLED_
/// TRIADIC_SYNTH_ID`'s own role. Must match `PLUGIN_ID` in `plugins/
/// slimphony_drumkit/src/lib.rs` exactly.
const BUNDLED_DRUMKIT_ID: &str = "com.slimphony.drumkit";
/// The Gate/Expander (`plugins/slimphony_gate`) — same "effect,
/// discovered generically, no `_PATH` quick-add constant" role as
/// `BUNDLED_PARAMETRIC_EQ_ID` above. Must match `PLUGIN_ID` in
/// `plugins/slimphony_gate/src/lib.rs` exactly.
const BUNDLED_GATE_ID: &str = "com.slimphony.gate";
/// The Compressor (`plugins/slimphony_compressor`) — same role as
/// `BUNDLED_GATE_ID` above. Must match `PLUGIN_ID` in `plugins/
/// slimphony_compressor/src/lib.rs` exactly.
const BUNDLED_COMPRESSOR_ID: &str = "com.slimphony.compressor";
/// The Limiter (`plugins/slimphony_limiter`) — same role as `BUNDLED_
/// GATE_ID` above. Must match `PLUGIN_ID` in `plugins/slimphony_
/// limiter/src/lib.rs` exactly.
const BUNDLED_LIMITER_ID: &str = "com.slimphony.limiter";
/// Slimphony Wummsgeber (`plugins/slimphony_wummsgeber`,
/// `plans/Q.EnvelopeShaper.md`) — same role as `BUNDLED_GATE_ID`
/// above. Must match `PLUGIN_ID` in `plugins/slimphony_wummsgeber/
/// src/lib.rs` exactly.
const BUNDLED_WUMMSGEBER_ID: &str = "com.slimphony.wummsgeber";
/// Slimphony Saturation (`plugins/slimphony_saturation`,
/// `plans/R.Saturation.md`) — same role as `BUNDLED_GATE_ID` above.
/// Must match `PLUGIN_ID` in `plugins/slimphony_saturation/src/lib.rs`
/// exactly.
const BUNDLED_SATURATION_ID: &str = "com.slimphony.saturation";

/// The "Basic" entries quick-added from the Instruments tab. `Sampler`
/// and `TriadicSynth` are real bundled CLAP plugins (see
/// `plugins/slimphony_sampler` and `plugins/slimphony_triadic_synth`), not
/// special-cased Rust modules — once loaded, a track's slot doesn't
/// remember which of these it came from, it's just `InstrumentSlot::Clap`
/// like any other loaded plugin. `Bus` is different: it never loads a
/// plugin at all, just marks the track as deliberately instrument-less
/// (see `Track::kind`/`TrackKind::Bus`) — `bundled_path_and_id` is meaningless for it,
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
    TriadicSynth,
    Bus,
    /// A `TrackKind::Sample` track — see that enum's own doc comment.
    /// Same "no bundled plugin, special-cased by every caller before
    /// `bundled_path_and_id` is ever reached" treatment as `Bus`.
    Sample,
}

impl InstrumentKind {
    fn bundled_path_and_id(self) -> (&'static str, &'static str) {
        match self {
            InstrumentKind::Sampler => (BUNDLED_SAMPLER_PATH, BUNDLED_SAMPLER_ID),
            InstrumentKind::TriadicSynth => (BUNDLED_TRIADIC_SYNTH_PATH, BUNDLED_TRIADIC_SYNTH_ID),
            InstrumentKind::Bus => unreachable!(
                "Bus has no bundled plugin -- callers must special-case it before calling this"
            ),
            InstrumentKind::Sample => unreachable!(
                "Sample has no bundled plugin -- callers must special-case it before calling this"
            ),
        }
    }
    fn label(self) -> &'static str {
        match self {
            InstrumentKind::Sampler => "Sampler",
            InstrumentKind::TriadicSynth => "Triadic Synth",
            InstrumentKind::Bus => "Bus (no instrument)",
            InstrumentKind::Sample => "Sample track",
        }
    }
    /// A track actually named after this kind uses this instead of the
    /// picker's more descriptive `label()` — "Bus (no instrument)"/"Sample
    /// track" read fine as menu entries but are poor, truncation-prone
    /// track names next to Sampler/TriadicSynth's own short ones.
    fn track_name(self) -> &'static str {
        match self {
            InstrumentKind::Bus => "Bus",
            InstrumentKind::Sample => "Sample",
            other => other.label(),
        }
    }
}

/// A loaded CLAP instrument plugin's GUI-facing state: its param list
/// (each control's `Arc<AtomicF32>` shared directly with the audio-thread
/// `clap_host::ClapInstrument`, same lock-free pattern every other module
/// in this app uses), and — only meaningful for a plugin with a
/// `clap.state`-backed sample, like the bundled Sampler — where that
/// sample lives on disk. Every *bundled* instrument (Sampler, TriadicSynth)
/// is hosted exactly this way, as an ordinary CLAP plugin with no
/// special-cased GUI or DSP; `Vst3InstrumentHandle`, below, is the one
/// other real instrument-hosting path this app has, for a discovered
/// third-party VST3 instrument.
struct ClapInstrumentHandle {
    plugin_path: PathBuf,
    plugin_id: String,
    display_name: String,
    controls: Vec<effects::EffectControl>,
    sample_path: Mutex<Option<PathBuf>>,
}

/// Same role as `ClapInstrumentHandle`, for a hosted VST3 instrument
/// (`vst3_host::Vst3Instrument`) — no `sample_path` counterpart, since
/// this pass's VST3 hosting has no `clap.state`-equivalent sample-load
/// mechanism (see `vst3_host.rs`'s own doc comment).
struct Vst3InstrumentHandle {
    so_path: PathBuf,
    class_id: [u8; 16],
    display_name: String,
    controls: Vec<effects::EffectControl>,
}

/// What, if anything, is plugged into a track's instrument slot.
enum InstrumentSlot {
    Empty,
    Clap(Arc<ClapInstrumentHandle>),
    Vst3(Arc<Vst3InstrumentHandle>),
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

fn instrument_viewport_id(track_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("instrument_editor", track_id))
}

fn piano_roll_viewport_id(clip_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("piano_roll", clip_id))
}

/// One destination a track's mixer output can go to — visualized as a
/// "rope" from its connector knob. `Master` (the default, and the only
/// option that existed before mixer routing) needs no id to find;
/// `Track` names another track's stable `id` so it survives that
/// track being reordered. A `Track::route_targets` list can hold
/// several of these at once (1-to-N fan-out). Resolved to the actual
/// `Arc<audio::TrackHandle>`s the audio engine sums into once a frame —
/// see the `route_targets` sync in `SlimphonyApp::update`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RouteTarget {
    Master,
    Track(u64),
}

/// One outgoing connection from a track: where it goes, and this
/// connection's own gain (0..100, default 100 at creation) — two
/// tracks feeding the same destination each get their own independent
/// value here, rather than sharing one "how loud is this input" knob on
/// the destination. See `routing_endpoint_ui`'s per-edge binding in
/// `ui::mixer`.
#[derive(Clone, Copy, PartialEq, Debug)]
struct RouteEdge {
    target: RouteTarget,
    gain: f32,
}

/// What kind of track a `Track` is — `Instrument` (has its own instrument
/// slot), `Bus` (deliberately empty, sums whatever routes into it — see
/// `Track::kind`'s own doc), `Sample`, and `Automation` (a track-bound
/// automation lane — `plans/D.Automation.md` phase 4; no instrument, no
/// input/output gain, no mute/solo, no mixer strip — see the per-row
/// drawing code's own `TrackKind::Automation` branches for exactly what
/// it skips). Automation reuses this same enum/struct rather than being
/// its own parallel type specifically so it inherits the row machinery
/// every other kind already shares (the reorder handle, the lane's own
/// grid/bar lines, the "+ Add" flow) instead of reimplementing a smaller
/// copy of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TrackKind {
    Instrument,
    Bus,
    Sample,
    Automation,
}

impl TrackKind {
    /// The `project::TrackData::kind` string tag this maps to/from —
    /// see that field's own doc comment for why it's a plain string
    /// rather than a serde-tagged enum shared with `project.rs`.
    fn as_project_str(self) -> &'static str {
        match self {
            TrackKind::Instrument => "instrument",
            TrackKind::Bus => "bus",
            TrackKind::Sample => "sample",
            TrackKind::Automation => "automation",
        }
    }
    /// Inverse of `as_project_str`. Anything unrecognized (a future kind
    /// this build doesn't know about, or corrupted data) falls back to
    /// `Instrument` rather than failing the whole project load.
    ///
    /// Note: only the *kind* round-trips through save/load right now —
    /// an `Automation` track's own `automation_target`/`automation_
    /// instances` don't (neither did the standalone `AutomationTrack`
    /// this replaced). Persisting those is `plans/D.Automation.md`
    /// phase 6, a separate, not-yet-done piece of work, not a
    /// regression introduced here.
    fn from_project_str(s: &str) -> Self {
        match s {
            "bus" => TrackKind::Bus,
            "sample" => TrackKind::Sample,
            "automation" => TrackKind::Automation,
            _ => TrackKind::Instrument,
        }
    }
}

struct Track {
    /// Stable identity independent of position in `tracks` — needed
    /// because the instrument editor's OS window is keyed off this (an
    /// index-keyed id would cause a track's window to close and reopen
    /// under a new id whenever an earlier track is removed).
    id: u64,
    name: String,
    /// Track-row knob: input gain going into this track's own
    /// instrument. Independent of the mixer's own output-gain knob — the
    /// two are separate stages, not mirrored. Meaningless (and hidden)
    /// for a Bus track, which has no instrument of its own; a bus's
    /// *incoming* connections each carry their own gain instead — see
    /// `RouteEdge`.
    input_volume: f32, // 0.0 ..= 100.0
    /// User-set mute (the Mute button's own toggle) — orange highlight
    /// whenever this *or* `daw_muted` is true. See `effective_muted` for
    /// what's actually sent to the audio engine.
    muted: bool,
    /// Whether Solo, active on some *other* track, is silencing this one
    /// — recomputed for every track (never toggled directly) whenever
    /// any track's `solo` flag changes, by `SlimphonyApp::recompute_daw_
    /// mutes`. Not persisted: it's fully determined by every track's own
    /// `solo` flag, which is what actually round-trips.
    daw_muted: bool,
    /// User-set Solo toggle — green highlight on the Solo button.
    /// Soloing isn't exclusive: `recompute_daw_mutes` daw-mutes every
    /// track with `solo == false` whenever at least one track anywhere
    /// has `solo == true`, so soloing a second track on top of the first
    /// just widens what's audible rather than replacing it.
    solo: bool,
    /// Shared with the audio engine's mixer thread; it owns the real
    /// decoded clip buffers and (if any) the live instrument. Also the
    /// canonical, single-source-of-truth storage for this track's mixer-
    /// row output-gain/pan knobs (`output_gain()`/`pan()`,
    /// `set_output_gain()`/`set_pan()`) — see `parameters::Parameter`'s
    /// own doc comment for why those live here rather than as a separate
    /// `f32` field on `Track` pushed into this every frame the way most
    /// other per-track knob values still are (input gain, mute, ...).
    track: Arc<audio::TrackHandle>,
    slot: InstrumentSlot,
    /// `Bus`: deliberately empty — a group/bus track added via the Insts
    /// tab's "Bus (no instrument)" entry rather than a track nobody's
    /// gotten around to configuring yet. Purely a display distinction (its
    /// header shows "Bus" instead of the usual instrument picker) until
    /// something routes into it, at which point it also gets to run an
    /// effects chain on the summed signal before forwarding to its own
    /// route target. Reset to `Instrument` the moment a real instrument
    /// gets loaded into the slot.
    kind: TrackKind,
    /// Every destination this track's output goes to, each with its own
    /// gain — a track (or Master) can appear at most once; empty means
    /// it goes nowhere. Support for 1-to-N routing (fan-out to several
    /// destinations, e.g. a track feeding both Master and a
    /// sidechain-input bus) — see `RouteEdge` and the audio engine's
    /// per-callback topological mix order in `audio::mix_callback`.
    route_targets: Vec<RouteEdge>,
    /// Whether this track's instrument editor window is currently open.
    /// Every instrument opens in its own native window (in preparation for
    /// CLAP/VST3 plugin editors later, which *must* — they render outside
    /// egui entirely), rather than inline in the main window.
    show_editor: bool,
    /// Whether that editor window's "Test Note" button is currently held
    /// down. Lives per-track (not per-app) since more than one editor
    /// window can be open at once.
    test_note_held: bool,
    /// The bundled Sampler's own dedicated editor panel
    /// (`ui/sampler_ui.rs`) keeps a GUI-side decoded copy of the loaded
    /// sample purely to draw its waveform — lives here (not recomputed
    /// every frame) so it's only ever re-decoded when the sample path
    /// actually changes. Unused (stays at its `Default`) for every other
    /// instrument.
    sampler_waveform_cache: ui::sampler_ui::WaveformCache,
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
    /// `SlimphonyApp::ui_time` this track's instrument GUI was last
    /// *hidden* (soft-closed via `hide_editor`, not destroyed) — `None`
    /// while it's actually shown, or once it's been destroyed for real.
    /// Checked once a frame by `SlimphonyApp::destroy_long_hidden_
    /// editors`, which actually destroys a GUI that's stayed hidden long
    /// enough to reclaim its resources — see that method's own doc.
    gui_hidden_since: Option<f64>,
    /// The wrapper window's own screen position as of the last frame —
    /// see `ui/effects_ui.rs::draw_native_gui_or_fallback`'s own doc
    /// comment on its `last_wrapper_pos` parameter for why (detects an
    /// active window drag so it isn't mistaken for "switched away from
    /// the app entirely").
    last_wrapper_pos: Option<(f32, f32)>,
    /// The last effect-slot list actually read from `track.effects.slots`
    /// — reused whenever that `Mutex::try_lock()` (`ui::effects_ui::
    /// draw_effect_windows`) loses a race against the audio thread's own
    /// `try_lock()` on the identical mutex (`EffectChain::process`, held
    /// for the whole chain's processing, not just a quick read). Falling
    /// back to this cache rather than skipping the frame's own editor-
    /// window drawing entirely matters concretely: `egui`'s multi-
    /// viewport support treats a viewport whose `show_viewport_immediate`
    /// wasn't called *this* frame as closed, so one missed frame was
    /// enough to tear down and fully recreate a hosted plugin's own
    /// native-GUI window — the exact "wrapper reverts to a blank shell,
    /// then the plugin rebuilds its interface" flicker reported live,
    /// and far more disruptive than the brief staleness of drawing one
    /// frame's worth of editors from a list that's a few microseconds
    /// out of date (this list only ever changes on a low-frequency GUI
    /// action — adding/removing/reordering an effect slot — never from
    /// the audio thread, which only reads it).
    cached_effect_slots: Vec<Arc<effects::EffectSlot>>,
    /// Ballistics for the mixer's own VU-meter-style fill behind this
    /// track's volume knob (`ui/mixer.rs`) — persistent per-track so
    /// its hold/decay carries smoothly across frames instead of jumping
    /// straight to each new block's raw peak.
    vu_peak_hold: metering::PeakHold,

    /// Placements of library MIDI clips on this track's lane — each one
    /// an independent, draggable/resizable box referencing a clip in
    /// `SlimphonyApp::midi_library` by id, not owning any notes itself.
    midi_instances: Vec<MidiClipInstance>,
    /// Samples dropped on this track's lane — only ever non-empty on a
    /// `TrackKind::Sample` track. Placements of a shared `SampleLibraryClip`
    /// library entry, same relationship `midi_instances` has to
    /// `SlimphonyApp::midi_library` — see `SampleClipInstance`'s own doc
    /// comment.
    sample_instances: Vec<SampleClipInstance>,
    /// Which `SampleLibraryClip` (by id) is currently loaded into this
    /// `TrackKind::Sample` track's own hidden Sampler — `None` until the
    /// first reload. Compared each frame against whatever `desired_
    /// sample_for_track` says should be loaded so the (relatively
    /// expensive, disk-decoding) reload only actually happens on a real
    /// change, not every frame. Meaningless for any other track kind.
    loaded_sample_id: Option<u64>,
    /// Which parameter this lane drives — only meaningful on a
    /// `TrackKind::Automation` track, same "meaningless for any other
    /// kind" convention `loaded_sample_id` above already uses. `None`
    /// until the user picks one via the row's own "🔗" connect control.
    automation_target: Option<parameters::ParameterId>,
    /// Placements of library automation clips on this track's lane —
    /// only ever non-empty on a `TrackKind::Automation` track. Same
    /// relationship `midi_instances`/`sample_instances` have to their
    /// own libraries — see `automation::AutomationLibraryClip`'s own doc
    /// comment.
    automation_instances: Vec<AutomationClipInstance>,
}

impl Track {
    fn new(name: &str, track: Arc<audio::TrackHandle>, id: u64) -> Self {
        Self {
            id,
            name: name.to_string(),
            input_volume: DEFAULT_VOLUME,
            muted: false,
            daw_muted: false,
            solo: false,
            track,
            slot: InstrumentSlot::Empty,
            kind: TrackKind::Instrument,
            route_targets: vec![RouteEdge {
                target: RouteTarget::Master,
                gain: 100.0,
            }],
            show_editor: false,
            test_note_held: false,
            sampler_waveform_cache: ui::sampler_ui::WaveformCache::default(),
            wrapper_tab: None,
            embedded_gui: None,
            gui_hidden_since: None,
            last_wrapper_pos: None,
            cached_effect_slots: Vec::new(),
            vu_peak_hold: metering::PeakHold::new(
                metering::VU_HOLD_SECONDS,
                metering::VU_DECAY_DB_PER_SECOND,
            ),
            midi_instances: Vec::new(),
            sample_instances: Vec::new(),
            loaded_sample_id: None,
            automation_target: None,
            automation_instances: Vec::new(),
        }
    }

    /// What's actually sent to the audio engine (`AudioEngine::TrackHandle
    /// ::set_muted`) — silenced either because the user muted it directly
    /// or because some other track is soloed and this one isn't.
    fn effective_muted(&self) -> bool {
        self.muted || self.daw_muted
    }

    /// *Really* closes this track's instrument editor — destroys the
    /// plugin's native GUI resources for good, not just hides them. Only
    /// call this where the GUI genuinely isn't coming back for this
    /// instance: Change Instrument (the old one's being replaced),
    /// removing the track, app exit — or `destroy_long_hidden_editors`,
    /// reclaiming one that's been merely hidden for a good while. Every
    /// "get this out of the way for now, might well come back to it"
    /// gesture should go through `hide_editor` instead — seem below for
    /// why that distinction is a real one, not just a naming nicety.
    fn close_editor(&mut self) {
        if self.embedded_gui.is_some() {
            self.track.with_clap_gui_mut(|gui| gui.gui_destroy());
        }
        self.embedded_gui = None;
        self.show_editor = false;
        self.gui_hidden_since = None;
    }

    /// Closes this track's instrument editor *window* without
    /// destroying the plugin's native GUI resources — reopening (`show_
    /// editor = true` again) is then just a re-show, not a rebuild. Used
    /// by every "close this editor for now" gesture: the editor window's
    /// own close button, opening a different track's editor instead,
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
    /// reopened — see `SlimphonyApp::destroy_long_hidden_editors` — so
    /// this doesn't just leak every instrument's GUI forever, it only
    /// defers reclaiming it.
    fn hide_editor(&mut self, now: f64) {
        if let Some(win) = self.embedded_gui.as_mut() {
            win.hide();
        }
        self.track.with_clap_gui_mut(|gui| gui.gui_hide());
        self.show_editor = false;
        if self.embedded_gui.is_some() {
            self.gui_hidden_since = Some(now);
        }
    }
}

/// The instrument editor wrapper window's two tabs — see `Track::wrapper_tab`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapperTab {
    /// The plugin's own native GUI, embedded via `clap.gui`.
    Native,
    /// This app's generic knob/slider panel (`draw_generic_instrument_panel`)
    /// — the only option for a plugin with no native GUI extension, and
    /// always available as a fallback even for one that has it.
    Generic,
    /// Sidechain source picker (`plans/P.Sidechain.md`) — **effect**
    /// wrapper only (`ui/effects_ui.rs::draw_effect_editor_window`),
    /// never shown on the instrument-editor wrapper
    /// (`draw_instrument_windows`): an instrument never receives audio
    /// input in this architecture, only generates it, so there is
    /// nothing there to route. Gated on the plugin having actually
    /// declared a usable second input port.
    Routing,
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

struct SlimphonyApp {
    /// A clone of the `egui::Context` this app itself was constructed
    /// with — kept around specifically so CLAP plugin-loading code
    /// (`app_tracks.rs`'s own `clap_host::instantiate`/`instantiate_
    /// instrument` call sites) can hand it down into `clap_host.rs`,
    /// which stores it in `ClapHostData` so a plugin's own `host.
    /// latency.changed()`/`host.request_restart()` callback can wake
    /// this app's own next frame directly (`egui::Context::request_
    /// repaint` is `Send`/`Sync`, safe to call from any thread) instead
    /// of the change silently waiting for whatever unrelated reason the
    /// GUI next happens to repaint on its own — see `plans/
    /// V.LatencyTempoMidStreamChanges.md` part 1. Cheap to clone
    /// (`egui::Context` is `Arc`-backed).
    egui_ctx: egui::Context,
    /// The most recent automatable parameter the user actually tweaked
    /// — this DAW's own track volume/pan, or a value inside any hosted
    /// CLAP/VST3 plugin (instrument or effect, on any track or Master)
    /// — resolved once per frame from whatever `parameters::take_
    /// pending_control_touch`/the mixer's own direct writes captured;
    /// see `parameters.rs`'s own "Last-touched-parameter tracking"
    /// section for the full mechanism. `None` until the first tweak of
    /// the session. Not yet surfaced anywhere in the UI, and not
    /// persisted — purely the tracking half of `plans/D.Automation.md`'s
    /// eventual "assign automation to whatever I just touched" step.
    last_touched_parameter: Option<parameters::LastTouchedParameter>,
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
    /// — same idea as `Track::vu_peak_hold`, just the one Master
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
    /// Ballistics for the Master chart's own numeric readout (`draw_
    /// master_loudness_chart`'s `reading_text`) — deliberately separate
    /// from `master_vu_peak_hold` (a much faster meter-style decay) and
    /// from the chart's own instantaneous trace: the user's own report
    /// that the plain per-frame number was too jumpy to actually read at
    /// a glance, so this one decays slowly enough to hold a peak on
    /// screen. Reset (via `PeakHold::update` naturally settling) is
    /// implicit — no explicit clear on a mode switch is needed since the
    /// held value just decays/rises to match whichever mode's own scale
    /// it's now fed.
    master_chart_reading_hold: metering::PeakHold,
    playing: bool,
    recording: bool,
    playhead_beats: f32,

    tracks: Vec<Track>,
    next_track_id: u64,
    next_automation_instance_id: u64,
    /// The project's shared automation-clip library — see `automation::
    /// AutomationLibraryClip`'s own doc comment for why this exists
    /// (mirrors `midi_library`'s own relationship to `MidiClipInstance`).
    automation_library: Vec<automation::AutomationLibraryClip>,
    next_automation_clip_id: u64,
    /// Set by `remove_track` when the track being removed still has
    /// its own instrument editor window open — holds that track's id
    /// until the *next* frame, when `update` actually finishes the
    /// removal via `finish_remove_track`. See `remove_track`'s doc
    /// comment for why this one-frame gap matters.
    pending_track_removal: Option<u64>,
    /// `ctx.input(|i| i.time)`, refreshed once at the very top of
    /// `update` — cached here so methods that don't already have `ctx`
    /// in scope (`start_clip_preview`, `step_clip_preview`) can still
    /// timestamp against "now" without threading it through everywhere.
    ui_time: f64,
    /// Whether the *main* window currently has OS-level input focus —
    /// `ctx.input(|i| i.focused)` on the root viewport, refreshed once
    /// at the very top of `update`, one frame behind by the same
    /// "cached, not threaded through everywhere" reasoning as `ui_time`
    /// above. Read by `draw_native_gui_or_fallback` (`ui/effects_ui.rs`)
    /// to decide whether a hosted plugin's own embedded companion
    /// window should still assert itself above other applications: that
    /// window is X11 `override_redirect` (see `embedded_gui.rs`'s own
    /// doc comment for why), which floats above every *normal* window
    /// regardless of focus — including some completely unrelated
    /// application's, once the user has actually switched away from
    /// this app entirely. Treating "the main window has focus" as
    /// equivalent to "this specific wrapper viewport has focus" (rather
    /// than requiring the exact wrapper to be focused) covers the
    /// common case of working in the Tracks/Mixer view while a plugin
    /// editor sits visibly alongside it, without needing to track every
    /// other open wrapper viewport's own focus state too.
    main_window_focused: bool,
    /// A piano roll's Space bar, toggled on/off — "audition just this
    /// clip, alone, through its own resolved instrument" (see
    /// `resolved_preview_track_id`), looping at the clip's length,
    /// entirely independent of the song transport. `None` when nothing's
    /// previewing. See `step_clip_preview`.
    clip_preview: Option<ClipPreview>,
    /// `ui_time` any instrument's native GUI was last actually destroyed
    /// (`Track::close_editor`'s real `gui_destroy`, from *any* track
    /// — not just the one about to reopen) — read by `ui/effects_ui.rs`'s
    /// recreate-cooldown guard before letting a fresh `gui_create` run.
    /// Deliberately global rather than per-track: a create on one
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
    /// The last effect-slot list actually read from the Master chain's
    /// own `audio.master_effects.slots` — the Master-chain counterpart
    /// to `Track::cached_effect_slots`; see that field's own doc comment
    /// for why a `try_lock()` failure falls back to this instead of
    /// skipping Master's own effect editor windows for the frame.
    cached_master_effect_slots: Vec<Arc<effects::EffectSlot>>,
    /// Every named MIDI clip in the project's shared library — see the
    /// `MidiClipInstance` doc comment for how a track places one on its
    /// lane. Alphabetically listed in the MIDI tab.
    midi_library: Vec<piano_roll::MidiClip>,
    next_midi_clip_id: u64,
    next_midi_instance_id: u64,
    /// Every named sample in the project's shared library — see
    /// `SampleLibraryClip`'s own doc comment for how a Sample track
    /// places one on its lane.
    sample_library: Vec<SampleLibraryClip>,
    next_sample_clip_id: u64,
    next_sample_instance_id: u64,
    selected_track: Option<usize>,
    /// Whether the Master strip (not a real track) is the current
    /// selection — mutually exclusive with `selected_track`, so the
    /// bottom panel knows to show Master's routing instead of a track's.
    master_selected: bool,
    /// Sideways "pluck" displacement of whichever mixer routing rope was
    /// last touched (see `draw_rope`), in points — 0 at rest. Driven
    /// directly while that rope's handle is dragged, then relaxed back
    /// to 0 by a damped spring each frame it isn't (`rope_pluck_velocity`
    /// is that spring's momentum). A track can have several ropes
    /// visible at once now (1-to-N routing), so `rope_pluck_key`
    /// (the plucked rope's `(source track id, destination)`) says
    /// which one this offset/velocity actually belongs to — every other
    /// rope draws with zero offset regardless of these two fields.
    rope_pluck_key: Option<(u64, RouteTarget)>,
    rope_pluck_offset: f32,
    rope_pluck_velocity: f32,
    /// The in-progress cable's own eased endpoint while a new connection
    /// is being dragged out (`DragPayload::RouteConnection`) — a light
    /// critically-ish-damped spring chasing the raw cursor position
    /// rather than the rope drawing straight to it, so a fast mouse move
    /// visibly stretches the cable before it catches up (`ui/mixer.rs`'s
    /// "live cable" block). `None` whenever no such drag is in progress;
    /// reset the frame one starts so it doesn't snap in from wherever the
    /// previous drag last left it.
    drag_cable_visual_pos: Option<egui::Pos2>,
    drag_cable_velocity: egui::Vec2,
    /// Configured sample-library roots (persisted via `settings.rs`) —
    /// one collapsible section per entry on the Samples tab; the tab
    /// shows nothing else (just the persistent "Add Sample Libraries…"
    /// button) until at least one exists. See `ui::SampleLibrary`.
    sample_libraries: Vec<ui::SampleLibrary>,
    /// The "Manage sample libraries" dialog (right-click the Samples
    /// tab), if open.
    sample_library_manager: Option<ui::SampleLibraryManager>,
    left_tab: ui::LeftTab,
    /// `left_tab` as of the *previous* frame — compared each frame to
    /// detect a tab switch, which is when the Browser's search box
    /// re-grabs keyboard focus (see `draw_file_browser`).
    left_tab_prev: ui::LeftTab,
    /// The Browser pane's shared search/filter text — one box, filtering
    /// whatever the active tab is currently showing (see
    /// `filter_and_rank`), not a separate filter per tab.
    browser_filter: String,
    /// Whether the Browser is the thing a keypress should act on right
    /// now — `true` for as long as the user is actually browsing,
    /// `false` from the moment they click anywhere else in the app
    /// (a track/clip rename field, the Tracks pane, another window...).
    /// Sighted directly: renaming a track or MIDI clip and pressing
    /// Enter to confirm it *also* fired whichever Browser row was still
    /// selected from earlier browsing (Enter's own `handle_list_
    /// navigation` check was never scoped to whether the Browser
    /// actually had focus) — reported as "pressing Enter sometimes
    /// generates a new track" with no obvious connection to the
    /// Browser at all. Set from `draw_file_browser`'s own click check
    /// each frame: `true` when this frame's click landed inside the
    /// Browser panel's own rect, `false` when it landed anywhere else.
    /// The selection itself (`browser_selected_sample`/etc.) is never
    /// touched by this flag — only Up/Down/Enter's own reaction to it,
    /// so clicking back into the Browser resumes exactly where the user
    /// left off, not from scratch.
    browser_active: bool,
    status_message: Option<String>,
    /// The last `AudioEngine::heartbeat()` reading `check_audio_watchdog`
    /// saw, and `ui_time` at that moment — together let it notice the
    /// counter has stopped moving (the callback thread died/stalled,
    /// e.g. an ALSA underrun the driver didn't cleanly recover from)
    /// without needing any signal from the audio thread itself, which by
    /// definition can't signal anything once it's the one that's stuck.
    audio_last_heartbeat: u64,
    audio_last_heartbeat_seen_at: f64,
    /// Set while a `.wav` or instrument-type label is being dragged from
    /// the left panel; cleared on pointer release regardless of whether it
    /// landed on a track.
    dragging: Option<DragPayload>,

    /// A library clip "loaded into the mouse cursor," ready to be
    /// stamped down again with a plain click — set by single-clicking an
    /// already-placed clip instance on a track (which also selects it;
    /// see `ui/tracks.rs`'s row loop) or by dropping a fresh clip onto a
    /// track from the Browser, and consumed by a later single-click on
    /// *empty* lane space on a track of the matching kind, which places
    /// another instance of it there without touching this field — so a
    /// user can drop one kick sample once and then keep clicking new
    /// beats to place more copies. "Unloaded" (set back to `None`)
    /// wherever the user's attention visibly leaves the Tracks pane for
    /// something else: opening a track's instrument editor
    /// (`open_editor_exclusively`, `ui/tracks.rs`'s own `open_and_focus`
    /// handling), opening a piano roll (`ui/tracks.rs`'s `open_piano_
    /// roll_for` handling), or a click anywhere in the Mixer or Browser
    /// panels (`ui/mixer.rs`/`ui/file_browser.rs`). Purely a live editing
    /// convenience — not persisted, not part of either undo stack.
    loaded_clip: Option<ClipRef>,

    /// App-level undo/redo history (structural track/instrument/clip
    /// actions — see the `AppSnapshot` doc comment). Separate from each
    /// MIDI clip's own note-edit undo stack.
    app_undo_stack: Vec<app_undo::AppSnapshot>,
    app_redo_stack: Vec<app_undo::AppSnapshot>,

    /// The open project's folder, if any — `None` means everything is
    /// still scratch/in-memory (WAVs load from wherever they were found,
    /// nothing gets copied anywhere). Set by New/Open, used by Save.
    project_dir: Option<PathBuf>,
    folder_picker: Option<ui::FolderPicker>,
    /// JSON of the project state as of the last successful save/new/open —
    /// compared each frame against the current state to drive the
    /// unsaved-changes indicator (see `DirtySnapshot`).
    last_saved_snapshot: Option<u64>,
    /// `ui_time` of the last dirty-flag recomputation — see `update`.
    last_dirty_check: f64,
    dirty: bool,

    /// Index of the track currently being renamed in-place, if any.
    renaming_track: Option<usize>,
    rename_buffer: String,
    /// One-shot flag: the rename `TextEdit` requests focus on the frame
    /// renaming starts, and only that frame (requesting it every frame
    /// would prevent ever clicking away to cancel).
    rename_needs_focus: bool,

    /// Id of the library MIDI clip currently being renamed in-place, if
    /// any — same pattern as `renaming_track`, just keyed by the
    /// library's own id instead of a list index (there's no fixed row
    /// index to key off once the list is alphabetically sorted).
    renaming_midi: Option<u64>,
    midi_rename_buffer: String,
    midi_rename_needs_focus: bool,

    /// Same in-place-rename pattern as `renaming_midi`, for the Clips
    /// browser's own Automation section row (not to be confused with
    /// `renaming_clip`, the floating dialog reached by shift-clicking a
    /// *placed* automation instance on a track's lane — this is the
    /// browser list row's own inline `TextEdit`, same mechanism `renaming_
    /// midi`/`renaming_sample` already use for their own tabs).
    renaming_automation: Option<u64>,
    automation_rename_buffer: String,
    automation_rename_needs_focus: bool,
    /// Same shape as `midi_long_press`, for an Automation browser row.
    automation_long_press: Option<(u64, f64)>,

    /// Which library clip is currently being renamed via a shift-click
    /// on one of its *placed instances* on a track's lane — same
    /// gesture, and the same underlying `rename_midi_clip`/`rename_
    /// sample_clip`, as every other in-place rename here, just reached
    /// from the lane instead of a list row or a track's own name. Since
    /// this renames the *library* entry, the result is visible on every
    /// placement of it, not just the one shift-clicked.
    renaming_clip: Option<ClipRef>,
    clip_rename_buffer: String,
    clip_rename_needs_focus: bool,
    /// Tracks a long-press-to-rename gesture on a MIDI tab row: which
    /// clip's label is being held down, and when the press started
    /// (`ui.input(|i| i.time)`), so a hold past the threshold triggers a
    /// rename without waiting for release the way a right-click menu
    /// would.
    midi_long_press: Option<(u64, f64)>,

    /// Tracks a long-press-to-rename gesture on a track's name label —
    /// same pattern as `midi_long_press`, keyed by list index since
    /// track rename already uses index-based `renaming_track`.
    track_long_press: Option<(usize, f64)>,

    /// Path of the sample file currently being renamed in-place, if any —
    /// same in-place-rename pattern as `renaming_midi`/`renaming_track`,
    /// except confirming it also renames the real file on disk via
    /// `std::fs::rename` (see `SlimphonyApp::rename_sample_file`).
    renaming_sample: Option<PathBuf>,
    sample_rename_buffer: String,
    sample_rename_needs_focus: bool,
    /// Long-press-to-rename state for a sample row — same shape as
    /// `midi_long_press`, keyed by the sample's path since a directory
    /// listing has no other stable id.
    sample_long_press: Option<(PathBuf, f64)>,

    /// The Browser's own per-tab keyboard/click selection — a single
    /// click (or Up/Down) only ever moves this, never acts on it; a
    /// double-click or Enter is what performs each tab's own action
    /// (preview-and-nothing-else is the one exception: selecting a
    /// sample also previews it immediately, see `preview_sample`). Each
    /// tab's selection is independent, so switching tabs and back
    /// doesn't lose the other one's place.
    browser_selected_sample: Option<PathBuf>,
    browser_selected_instrument: Option<AnyPluginInfo>,
    browser_selected_effect: Option<AnyPluginInfo>,
    /// A folder row currently selected (via Up/Down) in the Insts/
    /// Effects tabs' own "Browse for more" section — mutually exclusive
    /// with `browser_selected_instrument`/`_effect` (only one of the two
    /// is ever `Some` per tab): selecting a folder clears the plugin
    /// selection and vice versa, same as the Samples tab's own single
    /// `PathBuf`-typed selection already does for both at once.
    browser_selected_instrument_dir: Option<PathBuf>,
    browser_selected_effect_dir: Option<PathBuf>,
    browser_selected_midi_clip: Option<u64>,
    browser_selected_automation_clip: Option<u64>,
    /// A folder or file row currently selected (via Up/Down) in the
    /// Clips tab's own MIDI "Browse for more" section — mutually
    /// exclusive with `browser_selected_midi_clip`/`_automation_clip`
    /// (only one of the three is ever `Some`), same convention as
    /// `browser_selected_instrument_dir`.
    browser_selected_midi_browse: Option<PathBuf>,
    /// Set for one frame after Up/Down actually moves `browser_selected_
    /// sample` (`handle_list_navigation`'s own `moved` return, consumed
    /// the *next* frame — see that function's own doc comment on why
    /// this can't happen the same frame it's set): tells the Samples
    /// tab's row draw to call `response.scroll_to_me` on whichever row
    /// is now selected, so keyboard navigation never walks the
    /// selection out of the visible scroll area (reported directly — a
    /// large library made this easy to hit). Deliberately *not* set on
    /// a mouse click/drag selection — the clicked row is already
    /// visible by definition, and unconditionally scrolling on every
    /// selected-row redraw would also fight a user manually scrolling
    /// the list away from an already-made selection.
    browser_scroll_to_selection: bool,

    /// Tracks the root window's OS focus so an instrument editor window
    /// can be hidden the moment the user clicks back onto the main window
    /// (detected as a rising edge, not "currently focused", so opening a
    /// new editor doesn't immediately close itself).
    main_window_was_focused: bool,

    /// Shared vertical scroll offset for the track list and the mixer,
    /// so the two stay aligned even once the list is long enough to
    /// scroll. Updated from the track list (the "master") each frame
    /// and applied to the mixer's scroll area.
    tracks_scroll_y: f32,
    /// Horizontal zoom/pan for the track lanes and ruler: how many bars
    /// are visible at once, and how far scrolled in. Ctrl+scroll and
    /// middle-drag over the timeline adjust these.
    tracks_visible_bars: f32,
    tracks_scroll_beats: f32,

    /// `None` when no output device could be opened; the GUI still runs,
    /// just without sound (tracks stay editable but nothing mixes).
    audio: Option<audio::AudioEngine>,
    /// Mirrors `audio.buffer_size_frames` for the top-bar dropdown to
    /// read/compare against without borrowing `audio` — kept in sync
    /// whenever `set_buffer_size` succeeds.
    buffer_size_frames: Option<u32>,
    /// Whether the Audio Settings popup (Sample Rate/Buffer) is open —
    /// tracked ourselves, deliberately *not* through egui's own
    /// `Memory::open_popup`/`toggle_popup`/`is_popup_open`, which share
    /// one single global slot for "the currently open popup" (`Memory::
    /// popup: Option<Id>`, its own doc comment: "at most, only one
    /// popup can be open at a time"). This popup nests two real
    /// `ComboBox`es (Sample Rate, Buffer), and each one opening its own
    /// dropdown calls that exact same `toggle_popup`, silently evicting
    /// *this* popup's id from that shared slot the instant either combo
    /// is clicked — confirmed directly (a standalone multi-frame egui
    /// repro), not assumed: no `PopupCloseBehavior` tuning on the outer
    /// popup can fix this, since the eviction isn't `close_behavior`-
    /// driven at all, it's `Memory::popup` simply being reassigned to
    /// the inner combo's own id. This was reported directly: "clicking
    /// on the buffer dropdown immediately hides the entire dialog." See
    /// `draw_audio_settings_button`'s own doc comment for the fix.
    audio_settings_popup_open: bool,
    /// The Audio Settings popup's own outer rect, as of the frame it
    /// was last drawn — used for `draw_audio_settings_button`'s own
    /// manual "did a click land truly outside this panel" check (the
    /// one-frame staleness is the same trade-off `any_gui_destroyed_at`
    /// and friends already accept elsewhere in this struct).
    audio_settings_popup_rect: Option<egui::Rect>,
    /// Whether either of the Audio Settings popup's own nested Sample
    /// Rate/Buffer `ComboBox` dropdowns was open as of the *previous*
    /// frame — read-then-written each frame `draw_audio_settings_
    /// button` runs, purely to suppress that function's own manual
    /// click-outside check while a combo's own dropdown (a separate
    /// `Area`, not contained within `audio_settings_popup_rect`) is
    /// showing. See that function's own doc comment for the regression
    /// this fixes: without it, clicking a Sample Rate/Buffer option
    /// closed the whole panel before the combo's own click handling
    /// ever got to apply the new value.
    audio_settings_child_combo_open: bool,
    /// Ballistics for the top bar's CPU-load light (`vu_light_ui` in
    /// `ui/top_bar.rs`) — same `PeakHold` idea as `master_vu_peak_hold`,
    /// just fed `audio.cpu_load_percent()` each frame instead of a dB
    /// reading (`PeakHold`'s own doc comment: works on any
    /// already-"louder is bigger" unit, not dB specifically). A short
    /// hold plus a fast decay so a brief spike is still visible for a
    /// moment rather than vanishing the instant load drops, without
    /// smearing into a meter that reads as constantly hot.
    cpu_load_peak_hold: metering::PeakHold,
    /// Same `PeakHold` ballistics as `cpu_load_peak_hold`, one per row
    /// of the CPU dropdown (`ui/top_bar.rs::draw_cpu_button`) — keyed by
    /// a stable per-plugin id (`"effect:<EffectSlot::id>"`/
    /// `"instrument:<Track::id>"`) rather than display name, so two
    /// same-named plugins never collide and a renamed/reordered track
    /// doesn't reset its own row's smoothing. Only ever populated/
    /// updated while the dropdown is actually open — see that
    /// function's own doc comment for why there's no point maintaining
    /// it every frame otherwise. A row for a since-removed plugin just
    /// stops being touched and ages out next time the dropdown opens
    /// fresh (`draw_cpu_button` clears the whole map on open), so this
    /// never accumulates stale entries.
    plugin_cpu_peak_holds: std::collections::HashMap<String, metering::PeakHold>,
    audio_error: Option<String>,
    midi: midi::MidiManager,

    /// LADSPA and CLAP plugins found on disk at startup (see
    /// `ladspa::scan_plugins`/`clap_host::scan_plugins`) — listed in the
    /// Plugins tab, draggable onto a track's or Master's effect chain.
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
    /// Same idea as `plugin_browser_cache`, for the Samples tab's own
    /// recursive-search mode (`file_browser::all_audio_files_under`) —
    /// walking the whole library tree on every repainted frame while the
    /// filter box is active (not just when its text actually changes)
    /// was what made typing there feel sluggish.
    sample_search_cache: (PathBuf, Vec<PathBuf>),
    /// A third, independent directory browser for the Midi tab's own
    /// "browse for more" section — finding a `.mid`/`.midi` file anywhere
    /// on disk to import into the shared library.
    midi_browser: ui::FileBrowser,
    /// The MIDI input port last selected, per `settings::load_last_midi_
    /// port` — read once at startup and handed to every `auto_connect`
    /// call since (the top bar's own per-frame retry included, for a
    /// preferred device that shows up a little after launch), rather
    /// than re-reading settings off disk every frame.
    preferred_midi_port: Option<String>,
}

impl SlimphonyApp {
    fn new(
        ctx: egui::Context,
        audio: Option<audio::AudioEngine>,
        audio_error: Option<String>,
    ) -> Self {
        let preferred_midi_port = settings::load_last_midi_port();
        let egui_ctx = ctx.clone();
        #[cfg_attr(test, allow(unused_mut))]
        let mut midi = midi::MidiManager::new(ctx);
        // Skipped in tests: `SlimphonyApp::new` is the constructor
        // dozens of unrelated unit tests use just to get an app
        // instance to exercise their own logic on, and this environment
        // (like many Linux boxes/CI containers) genuinely has real ALSA
        // sequencer ports available — auto-connecting for real here
        // opened an actual MIDI device, and then persisted it as the
        // "last used" one (see `MidiManager::select_port`), as a side
        // effect of tests that have nothing to do with MIDI at all.
        // That raced with `settings::tests`' own sandboxed writes and
        // could silently touch the real user's settings file outside
        // that sandbox.
        #[cfg(not(test))]
        midi.auto_connect(preferred_midi_port.as_deref());
        Self {
            egui_ctx,
            last_touched_parameter: None,
            project_name: "Untitled Project".to_string(),
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            grid_division: 2,
            snap_enabled: true,
            master_volume: DEFAULT_VOLUME,
            master_pan: 50.0,
            master_vu_peak_hold: metering::PeakHold::new(
                metering::VU_HOLD_SECONDS,
                metering::VU_DECAY_DB_PER_SECOND,
            ),
            master_chart_mode: MasterChartMode::Lufs,
            master_chart_history: std::collections::VecDeque::new(),
            master_chart_reading_hold: metering::PeakHold::new(
                metering::MASTER_CHART_READING_HOLD_SECONDS,
                metering::MASTER_CHART_READING_DECAY_DB_PER_SECOND,
            ),
            playing: false,
            recording: false,
            playhead_beats: 0.0,
            tracks: Vec::new(),
            next_track_id: 0,
            next_automation_instance_id: 0,
            automation_library: Vec::new(),
            next_automation_clip_id: 0,
            pending_track_removal: None,
            ui_time: 0.0,
            main_window_focused: true,
            clip_preview: None,
            any_gui_destroyed_at: None,
            cached_master_effect_slots: Vec::new(),
            midi_library: Vec::new(),
            next_midi_clip_id: 0,
            next_midi_instance_id: 0,
            sample_library: Vec::new(),
            next_sample_clip_id: 0,
            next_sample_instance_id: 0,
            selected_track: None,
            master_selected: false,
            rope_pluck_key: None,
            rope_pluck_offset: 0.0,
            rope_pluck_velocity: 0.0,
            drag_cable_visual_pos: None,
            drag_cable_velocity: egui::Vec2::ZERO,
            sample_libraries: settings::load_sample_libraries()
                .into_iter()
                .map(|e| ui::SampleLibrary::new(e.name, e.path))
                .collect(),
            sample_library_manager: None,
            status_message: None,
            audio_last_heartbeat: 0,
            audio_last_heartbeat_seen_at: 0.0,
            left_tab: ui::LeftTab::Samples,
            left_tab_prev: ui::LeftTab::Samples,
            browser_filter: String::new(),
            browser_active: true,
            dragging: None,
            loaded_clip: None,
            app_undo_stack: Vec::new(),
            app_redo_stack: Vec::new(),
            project_dir: None,
            folder_picker: None,
            last_saved_snapshot: None,
            last_dirty_check: f64::NEG_INFINITY,
            dirty: false,
            renaming_track: None,
            rename_buffer: String::new(),
            rename_needs_focus: false,
            renaming_midi: None,
            midi_rename_buffer: String::new(),
            midi_rename_needs_focus: false,
            renaming_automation: None,
            automation_rename_buffer: String::new(),
            automation_rename_needs_focus: false,
            automation_long_press: None,
            renaming_clip: None,
            clip_rename_buffer: String::new(),
            clip_rename_needs_focus: false,
            midi_long_press: None,
            track_long_press: None,
            renaming_sample: None,
            sample_rename_buffer: String::new(),
            sample_rename_needs_focus: false,
            sample_long_press: None,
            browser_selected_sample: None,
            browser_selected_instrument: None,
            browser_selected_effect: None,
            browser_selected_instrument_dir: None,
            browser_selected_effect_dir: None,
            browser_selected_midi_clip: None,
            browser_selected_automation_clip: None,
            browser_selected_midi_browse: None,
            browser_scroll_to_selection: false,
            main_window_was_focused: true,
            tracks_scroll_y: 0.0,
            tracks_visible_bars: audio::TIMELINE_BARS as f32,
            tracks_scroll_beats: 0.0,
            buffer_size_frames: audio.as_ref().and_then(|a| a.buffer_size_frames),
            audio_settings_popup_open: false,
            audio_settings_popup_rect: None,
            audio_settings_child_combo_open: false,
            cpu_load_peak_hold: metering::PeakHold::new(
                metering::CPU_LOAD_HOLD_SECONDS,
                metering::CPU_LOAD_DECAY_PERCENT_PER_SECOND,
            ),
            plugin_cpu_peak_holds: std::collections::HashMap::new(),
            audio,
            audio_error,
            midi,
            available_plugins: ladspa::scan_plugins()
                .into_iter()
                .map(|p| AnyPluginInfo::Ladspa(Arc::new(p)))
                .chain(
                    clap_host::scan_plugins()
                        .into_iter()
                        .map(|p| AnyPluginInfo::Clap(Arc::new(p))),
                )
                .chain(
                    vst3_host::scan_plugins()
                        .into_iter()
                        .map(|p| AnyPluginInfo::Vst3(Arc::new(p))),
                )
                .collect(),
            plugin_browser: ui::FileBrowser::new(),
            plugin_browser_cache: (PathBuf::new(), Vec::new()),
            sample_search_cache: (PathBuf::new(), Vec::new()),
            midi_browser: ui::FileBrowser::new(),
            preferred_midi_port,
        }
    }
}

/// A wall-clock timestamp for a log line meant to be found later in
/// scrollback — `ui_time`/`Instant`-based timings elsewhere in this app
/// are relative to process start, useless for lining a report up
/// against "when did this happen" after the fact. No time-formatting
/// crate is otherwise a dependency here, so this stays a plain
/// `SECONDS.MILLIS` Unix timestamp rather than pulling one in just for
/// a handful of watchdog log lines.
fn timestamp_str() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", now.as_secs(), now.subsec_millis())
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    } else {
        s.to_string()
    }
}

/// Reserves the same width as a track row's knob + name + mute columns,
/// without drawing anything. Used by the ruler row so its timeline area
/// starts at the exact same x as every track row's timeline lane.
/// `height` must match the row's actual height (`RULER_HEIGHT` here, not
/// `KNOB_SIZE`) — sizing these to the wrong height was exactly what made
/// the ruler row silently taller than the mixer's matching spacer row,
/// throwing every row below it out of alignment by the difference.
fn row_prefix_spacer(ui: &mut egui::Ui, height: f32) {
    ui.allocate_exact_size(
        egui::vec2(REORDER_HANDLE_WIDTH, height),
        egui::Sense::hover(),
    );
    ui.allocate_exact_size(egui::vec2(KNOB_SIZE, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(NAME_COL_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, height), egui::Sense::hover());
}

/// Linearly blends `tint` into `base` by `tint_fraction` (0..1) — used to
/// paint a selected track row's background as a faded wash of its own
/// highlight color rather than the full-strength color, which would be
/// too loud spread across a whole row.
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

/// Allocates one row's worth of layout space (full available width, given
/// height) and runs `add_contents` centered inside it — used identically
/// for every row in both the track list and the mixer (and their ruler
/// rows) so the two panels' rows can never silently drift out of
/// alignment. Previously each panel hand-wrote its own copy of this
/// wrapper, which is exactly the kind of duplication that let alignment
/// quietly rot as the two grew apart; routing every row through one
/// function is also what makes it tractable to later skip rows for a
/// collapsed group in just one place.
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

impl eframe::App for SlimphonyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Finish a track removal that was deferred last frame because
        // its instrument editor was still open — see `remove_track`.
        // By now that editor's viewport went a full frame without being
        // requested (closing normally), so it's safe to drop the track
        // itself.
        if let Some(id) = self.pending_track_removal.take() {
            if let Some(idx) = self.tracks.iter().position(|c| c.id == id) {
                self.finish_remove_track(idx);
            }
        }
        self.ui_time = ctx.input(|i| i.time);
        self.main_window_focused = ctx.input(|i| i.focused);
        self.step_clip_preview(ctx);
        self.midi.poll_hotplug(self.ui_time);
        self.destroy_long_hidden_editors(self.ui_time);
        // See `parameters.rs`'s own "Last-touched-parameter tracking"
        // section — resolving a `PendingTouch::Control` needs `&self.
        // tracks`/Master's own effect chain, which the widget layer that
        // actually records one never has, so this is the once-per-frame
        // "act on the signal" half of that mechanism.
        if let Some(pending) = parameters::take_pending_touch() {
            let (id, display_name) = match pending {
                parameters::PendingTouch::Resolved(id, display_name) => (Some(id), display_name),
                parameters::PendingTouch::Control(weak, fallback_name) => match &self.audio {
                    Some(audio) => parameters::resolve_control_touch(
                        &self.tracks,
                        &audio.master_effects,
                        &weak,
                        &fallback_name,
                    ),
                    None => (None, fallback_name),
                },
            };
            self.last_touched_parameter = Some(parameters::LastTouchedParameter {
                id,
                display_name,
                at: self.ui_time,
            });
        }
        self.refresh_latency_caches();
        if let Some(audio) = &self.audio {
            audio.set_tempo(self.tempo_bpm);
            audio.set_time_sig_num(self.time_sig_num);
            audio.set_time_sig_den(self.time_sig_den);
            audio.set_loop_length_beats(self.loop_length_bars() * self.time_sig_num.max(1) as f32);
            audio.set_automation_tracks(self.resolve_automation_tracks());
            audio.set_midi_automation(self.resolve_midi_automation());
            audio.set_master_volume(self.master_volume);
            audio.set_master_pan(self.master_pan);
            self.playing = audio.is_playing();
            self.playhead_beats = audio.playhead_beats();
            // A loop wrap sends note-offs for whatever's still held on
            // every track, right as playback crosses back to the top,
            // without actually touching the transport (the callback
            // already handled the wrap/playhead reset itself) — but
            // deliberately does *not* use the harder `reset_all_
            // instruments` a manual Stop uses: that forces every
            // instrument's full DSP state (filters, oscillators,
            // envelopes, LFOs) back to startup, which for an evolving
            // pad or anything with a real release tail is an audible,
            // jarring hard cut on every single pass through a seamless
            // loop. `stop_all_notes` lets each instrument keep running
            // and release naturally, exactly as it would mid-song.
            if audio.take_loop_wrapped() {
                audio.stop_all_notes();
            }
        }
        self.check_audio_watchdog();
        if self.playing {
            ctx.request_repaint();
        }

        // Whichever track is selected receives live MIDI input.
        self.midi.set_active_track(
            self.selected_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| c.track.clone()),
        );

        // Unsaved-changes indicator + window title: "Slimphony" alone
        // with no project open, "Slimphony - Name" once one exists,
        // "Slimphony - Name *" while it differs from the last save.
        // Recomputed a few times a second, not every frame: the
        // fingerprint serializes the whole session model.
        if self.project_dir.is_none() {
            self.dirty = false;
        } else if self.ui_time - self.last_dirty_check >= DIRTY_CHECK_INTERVAL_SECS {
            self.last_dirty_check = self.ui_time;
            self.dirty = Some(self.dirty_fingerprint()) != self.last_saved_snapshot;
        }
        let title = match &self.project_dir {
            Some(_) => format!(
                "Slimphony - {}{}",
                self.project_name,
                if self.dirty { " *" } else { "" }
            ),
            None => "Slimphony".to_string(),
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));

        // Clicking back on the main window hides any open piano rolls —
        // detected as a focus *transition* so it doesn't fire on the very
        // frame we just opened one (the main window still counts as
        // focused until the new OS window steals it, typically next
        // frame). Instrument editors are deliberately NOT included here
        // any more: per the user's own spec, one may stay open at all
        // times (so a sample can be dragged into it) across an ordinary
        // click back to the main window — only opening a *different*
        // instrument's editor (`open_editor_exclusively`) or an edit
        // screen (`hide_all_instrument_editors`, called from the piano
        // roll/automation-editor open sites) hides it.
        let main_focused_now = ctx.input(|i| i.focused);
        if main_focused_now && !self.main_window_was_focused {
            let open_ids: Vec<u64> = self
                .midi_library
                .iter()
                .filter(|c| c.show_piano_roll)
                .map(|c| c.id)
                .collect();
            for id in open_ids {
                self.close_piano_roll(id);
            }
        }
        self.main_window_was_focused = main_focused_now;

        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // App-level undo/redo (track/instrument/MIDI-clip structural
        // actions) — scoped to the main window only, same guard as Space
        // for Play/Stop, so it doesn't fire while a rename field or a
        // piano-roll window (which has its own, separate Ctrl+Z) wants the
        // keyboard.
        if !ctx.wants_keyboard_input() {
            let (undo_pressed, redo_pressed) = ctx.input(|i| {
                let ctrl = i.modifiers.command;
                (
                    ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                        || (ctrl && i.key_pressed(egui::Key::Y)),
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
                    DragPayload::Wav(wav) => format!(
                        "🎵 {}",
                        wav.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => {
                        format!("🎹 {}", self.dragged_midi_name(payload))
                    }
                    DragPayload::SampleInstance {
                        source_track_idx,
                        instance_id,
                        ..
                    } => format!(
                        "🎵 {}",
                        self.dragged_sample_name(*source_track_idx, *instance_id)
                    ),
                    DragPayload::AutomationInstance { .. }
                    | DragPayload::AutomationFromLibrary(_) => {
                        format!("🔗 {}", self.dragged_automation_name(payload))
                    }
                    DragPayload::Plugin(plugin) if plugin.is_instrument() => {
                        format!("🎛 {}", plugin.name())
                    }
                    DragPayload::Plugin(plugin) => format!("🔌 {}", plugin.name()),
                    DragPayload::RouteConnection { .. } => "🔗 Route".to_string(),
                    DragPayload::TrackReorder { .. } => "↕ Reorder".to_string(),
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
        self.draw_file_browser(ctx);
        self.draw_mixer(ctx);
        self.draw_bottom_panel(ctx);
        let focus_viewport = self.draw_central_panel(ctx);

        if ctx.input(|i| i.pointer.any_released()) {
            self.dragging = None;
        }

        self.draw_instrument_windows(ctx);
        if let Some(id) = focus_viewport {
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }

        // A newly (re)opened piano roll's own focus is retried across
        // several frames inside `draw_piano_roll_windows` itself — see
        // `piano_roll::MidiClip::focus_until`'s doc comment for why a
        // single request (what used to happen here) isn't reliable
        // enough on its own.
        self.draw_piano_roll_windows(ctx);
        self.draw_automation_editor_windows(ctx);

        self.draw_folder_picker_window(ctx);
        self.draw_sample_library_manager_window(ctx);
        let (effects_space_toggled, recorder_actions) = self.draw_effect_windows(ctx);
        for action in recorder_actions {
            self.apply_recorder_panel_action(action);
        }
        // `draw_effect_windows`' own return value — pressing Space in an
        // open effect editor window must reach the main transport, same
        // as everywhere else, instead of being silently dropped here.
        if effects_space_toggled {
            self.toggle_playback();
        }

        // Push every knob's current value — and the piano roll's notes —
        // into the shared track state once per frame; cheap enough at
        // hobby-project scale, and keeps the audio callback decoupled from
        // exactly when/where in the UI a value changed.
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Built once, ahead of the loop below, so resolving each
        // track's route target doesn't need a second borrow of
        // `self.tracks` while the loop already holds one.
        let track_by_id: std::collections::HashMap<u64, Arc<audio::TrackHandle>> = self
            .tracks
            .iter()
            .map(|c| (c.id, c.track.clone()))
            .collect();
        // Read once, ahead of the loop below (which needs `&mut self.
        // tracks` for `loaded_sample_id` bookkeeping — see its own
        // comment) rather than through `self.` field access inside it,
        // so this doesn't fight the borrow checker over two different
        // fields of `self` at once.
        let sample_library = &self.sample_library;
        let playhead_beats = self.playhead_beats;
        // Which tracks actually need a reload this frame — collected
        // here (cheap: just indices/ids) rather than reloaded inline,
        // since the actual reload goes through `reload_sample_track_
        // instrument` (a `&mut self` method, shared with the explicit
        // click-to-open-Sampler path in `ui/tracks.rs`) and this loop
        // already holds `self.tracks` mutably borrowed for its other,
        // per-track bookkeeping.
        let mut sample_reloads_needed: Vec<(usize, u64)> = Vec::new();
        for (track_idx, track) in self.tracks.iter_mut().enumerate() {
            track.track.set_input_gain(track.input_volume);
            // Output gain and pan are no longer pushed here — the mixer's
            // knobs (`ui/mixer.rs`) read/write `track.track`'s own
            // `output_gain()`/`pan()` directly now (see `parameters::
            // Parameter`'s own doc comment), so there's no separate GUI-
            // side copy left to push into it every frame.
            track.track.set_muted(track.effective_muted());
            let master_edge = track
                .route_targets
                .iter()
                .find(|e| e.target == RouteTarget::Master);
            let route_targets: Vec<(Arc<audio::TrackHandle>, f32)> = track
                .route_targets
                .iter()
                .filter_map(|e| match e.target {
                    RouteTarget::Master => None,
                    RouteTarget::Track(id) => track_by_id.get(&id).cloned().map(|t| (t, e.gain)),
                })
                .collect();
            track.track.set_routes_to_master(master_edge.is_some());
            track
                .track
                .set_master_gain(master_edge.map(|e| e.gain).unwrap_or(100.0));
            track.track.set_route_targets(route_targets);
            track.track.set_midi_notes(
                track
                    .midi_instances
                    .iter()
                    .flat_map(|inst| instance_notes(inst, &self.midi_library, beats_per_bar))
                    .collect(),
            );

            if track.kind == TrackKind::Sample {
                // Keep the hidden Sampler loaded with whatever it should
                // be playing right now (or about to play next) — see
                // `desired_sample_for_track`'s own doc comment — so
                // playback started anywhere, including mid-clip, always
                // has the right content ready. Skipped while the user
                // has this track's Sampler editor open: they clicked a
                // specific placed clip to look at (see `open_and_focus`'s
                // handling in `ui/tracks.rs`), and playhead-driven
                // auto-swapping out from under that would just fight
                // them — see `set_sample_editor_target`.
                if !track.show_editor {
                    if let Some(desired_id) =
                        desired_sample_for_track(&track.sample_instances, playhead_beats)
                    {
                        if track.loaded_sample_id != Some(desired_id) {
                            sample_reloads_needed.push((track_idx, desired_id));
                        }
                    }
                }
                track.track.set_sample_notes(
                    track
                        .sample_instances
                        .iter()
                        .map(|inst| audio::PlacedSampleNote {
                            start_beat: inst.start_beat,
                            length_beats: inst.length_beats,
                            trim_start_beats: inst.trim_start,
                            natural_length_beats: sample_library
                                .iter()
                                .find(|c| c.id == inst.sample_id)
                                .map(|c| c.natural_length_beats)
                                .unwrap_or(0.0),
                        })
                        .collect(),
                );
            }
        }
        for (track_idx, sample_id) in sample_reloads_needed {
            self.reload_sample_track_instrument(track_idx, sample_id);
        }

        // A track removal was deferred to next frame this frame (see
        // `remove_track`) — force that next frame to run promptly
        // rather than waiting on the next input event.
        if self.pending_track_removal.is_some() {
            ctx.request_repaint();
        }
    }

    /// Called once on shutdown, before the app itself (and every loaded
    /// plugin instance along with it — see `clap_host.rs`'s `Drop for
    /// ClapInstrument`) is actually dropped. Silences every track the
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
/// the clip's notes directly — this is what lets a track's block be
/// stretched past the clip's own note content and have it repeat, rather
/// than just leaving the extra space silent.
fn instance_notes(
    instance: &MidiClipInstance,
    midi_library: &[piano_roll::MidiClip],
    beats_per_bar: f32,
) -> Vec<audio::PlacedMidiNote> {
    let Some(clip) = midi_library.iter().find(|c| c.id == instance.midi_id) else {
        return Vec::new();
    };
    let length = instance.effective_length(midi_library, beats_per_bar);
    let window_end = instance.trim_start + length;

    if clip.loop_point > 0.0 {
        let period = clip.loop_point;
        let motif: Vec<&piano_roll::MidiNote> = clip
            .notes
            .iter()
            .filter(|n| n.start_beat < period)
            .collect();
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

/// Which library sample (by id) a Sample track's hidden Sampler should
/// have loaded right now: the placed instance whose span contains
/// `playhead_beats` (so playback started right where the cursor already
/// sits picks up the correct content immediately), or — if none does —
/// the earliest instance starting at or after it (so it's ready ahead of
/// its own onset instead of only being noticed once already inside it).
/// `None` if nothing on this track starts at or after `playhead_beats`
/// at all, in which case whatever's currently loaded is simply left
/// alone (there's nothing upcoming to prepare for).
///
/// Deliberately unaware of two different-sample clips overlapping in
/// time on the same track — the hidden Sampler is one instance with one
/// loaded sample, so only one of an overlapping pair can ever be
/// "current" here; that's a known, narrow limitation of triggering
/// sample-clip playback through a single per-track Sampler rather than
/// one per placed clip, not something this function tries to paper
/// over.
fn desired_sample_for_track(
    sample_instances: &[SampleClipInstance],
    playhead_beats: f32,
) -> Option<u64> {
    if let Some(inst) = sample_instances.iter().find(|inst| {
        playhead_beats >= inst.start_beat && playhead_beats < inst.start_beat + inst.length_beats
    }) {
        return Some(inst.sample_id);
    }
    sample_instances
        .iter()
        .filter(|inst| inst.start_beat >= playhead_beats)
        .min_by(|a, b| {
            a.start_beat
                .partial_cmp(&b.start_beat)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|inst| inst.sample_id)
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
        clip.notes.push(piano_roll::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 4.0,
            velocity: 100,
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            start_beat: 10.0,
            trim_start: 2.0,
            length: Some(4.0),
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
        let mut clip = piano_roll::MidiClip::new(1, "Test".to_string());
        clip.notes.push(piano_roll::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            start_beat: 10.0,
            trim_start: 2.0,
            length: Some(4.0),
        };
        let notes = instance_notes(&inst, &midi_library, 4.0);
        assert!(
            notes.is_empty(),
            "a note that ends before the trim point shouldn't play at all"
        );
    }

    #[test]
    fn a_looped_note_still_sounding_at_trim_start_is_cut_short() {
        let mut clip = piano_roll::MidiClip::new(1, "Test".to_string());
        clip.loop_point = 8.0;
        clip.notes.push(piano_roll::MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 4.0,
            velocity: 100,
        });
        let midi_library = vec![clip];
        let inst = MidiClipInstance {
            id: 1,
            midi_id: 1,
            start_beat: 10.0,
            trim_start: 2.0,
            length: Some(2.0),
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
}

#[cfg(test)]
mod desired_sample_for_track_tests {
    use super::*;

    fn inst(id: u64, sample_id: u64, start_beat: f32, length_beats: f32) -> SampleClipInstance {
        SampleClipInstance {
            id,
            sample_id,
            start_beat,
            trim_start: 0.0,
            length_beats,
        }
    }

    #[test]
    fn picks_the_clip_the_playhead_is_currently_inside() {
        let instances = vec![inst(1, 100, 0.0, 4.0), inst(2, 200, 4.0, 4.0)];
        assert_eq!(desired_sample_for_track(&instances, 5.0), Some(200));
    }

    #[test]
    fn falls_back_to_the_earliest_upcoming_clip_when_playhead_is_in_a_gap() {
        let instances = vec![
            inst(1, 100, 0.0, 2.0),
            inst(2, 200, 10.0, 2.0),
            inst(3, 300, 6.0, 2.0),
        ];
        // Playhead at 3.0 is inside no clip (first ends at 2.0, next
        // starts at 6.0) — the nearer-upcoming one (id 300 at beat 6.0)
        // should win, not whichever happens to come first in the list.
        assert_eq!(desired_sample_for_track(&instances, 3.0), Some(300));
    }

    #[test]
    fn none_when_nothing_is_placed_at_or_after_the_playhead() {
        let instances = vec![inst(1, 100, 0.0, 2.0)];
        assert_eq!(
            desired_sample_for_track(&instances, 5.0),
            None,
            "nothing upcoming to prepare for — leave whatever's loaded alone"
        );
    }

    #[test]
    fn none_on_an_empty_track() {
        assert_eq!(desired_sample_for_track(&[], 0.0), None);
    }
}

/// `parameters::record_control_touch`/`resolve_control_touch` — see
/// `parameters.rs`'s own "Last-touched-parameter tracking" section.
/// Lives here (not `parameters.rs`'s own test module) because it needs
/// to construct real `Track`/`ClapInstrumentHandle` fixtures, both
/// private to this module.
#[cfg(test)]
mod last_touched_parameter_tests {
    use super::*;
    use crate::parameters::{self, ParameterId, ParameterOwner};

    /// `process`/`as_any_mut` are `effects::Effect`'s only two required
    /// methods — everything else defaults — so this is enough to build
    /// a real `EffectSlot` without needing a real hosted plugin.
    struct NoopEffect;
    impl effects::Effect for NoopEffect {
        fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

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
        track.slot = InstrumentSlot::Clap(Arc::new(ClapInstrumentHandle {
            plugin_path: PathBuf::new(),
            plugin_id: "test.instrument".to_string(),
            display_name: "Test Synth".to_string(),
            controls: vec![instrument_control.clone()],
            sample_path: Mutex::new(None),
        }));
        let effect_control = control("Threshold");
        let slot = effects::EffectSlot::new(
            "Test Gate".to_string(),
            effects::EffectSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            vec![effect_control.clone()],
            Box::new(NoopEffect),
            None,
        );
        track.track.effects.slots.lock_ignore_poison().push(slot);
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
            &master_effects,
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
        let slot_id = track.track.effects.slots.lock_ignore_poison()[0].id;

        parameters::record_control_touch(&effect_control);
        let (weak, fallback) = match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Control(weak, fallback)) => (weak, fallback),
            other => panic!("expected a Control touch, got {}", other.is_some()),
        };
        let (id, name) = parameters::resolve_control_touch(
            std::slice::from_ref(&track),
            &master_effects,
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
            effects::EffectSource::Ladspa {
                path: PathBuf::new(),
                index: 0,
            },
            vec![master_control.clone()],
            Box::new(NoopEffect),
            None,
        );
        let slot_id = slot.id;
        master_effects.slots.lock_ignore_poison().push(slot);

        parameters::record_control_touch(&master_control);
        let (weak, fallback) = match parameters::take_pending_touch() {
            Some(parameters::PendingTouch::Control(weak, fallback)) => (weak, fallback),
            other => panic!("expected a Control touch, got {}", other.is_some()),
        };
        let (id, name) =
            parameters::resolve_control_touch(&tracks, &master_effects, &weak, &fallback);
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
        let (id, name) =
            parameters::resolve_control_touch(&tracks, &master_effects, &weak, "Orphaned Param");
        assert_eq!(id, None);
        assert_eq!(name, "Orphaned Param");
    }

    /// `SlimphonyApp::update`'s own drain step (not itself unit-tested
    /// here — it needs a real `egui::Context`/audio engine, more than
    /// this mechanism's own correctness needs) constructs exactly this
    /// shape from whatever `resolve_control_touch`/`record_resolved_
    /// touch` hand back; asserted directly here so the type itself is a
    /// real, checked contract, not just a field list nothing reads yet.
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
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1100.0, 750.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Slimphony",
        native_options,
        Box::new(|cc| {
            let mut style = (*cc.egui_ctx.style()).clone();
            for font_id in style.text_styles.values_mut() {
                font_id.size = UI_FONT_SIZE;
            }
            cc.egui_ctx.set_style(style);
            cc.egui_ctx.set_visuals(theme::daw_visuals());

            let (audio, audio_error) = match audio::AudioEngine::new() {
                Ok(engine) => (Some(engine), None),
                Err(e) => {
                    eprintln!("Failed to initialize audio: {e}");
                    (None, Some(e))
                }
            };

            Ok(Box::new(SlimphonyApp::new(
                cc.egui_ctx.clone(),
                audio,
                audio_error,
            )))
        }),
    )
}
