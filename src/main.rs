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
mod instrument;
mod ladspa;
mod metering;
mod midi;
mod midi_file;
mod name_color;
mod oversampling;
mod atomic_value;
mod parameters;
mod piano_roll;
mod project;
mod settings;
mod theme;
mod thread_pool;
mod ui;
mod vst3_host;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;
use serde::Serialize;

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
mod alloc_tracking {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static THREAD_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    }

    /// This thread's own allocation count so far — call once before a
    /// measurement window (forcing this thread-local's own lazy
    /// initialization to happen *before* the window starts, not
    /// counted as part of it) and once after, and compare the two.
    pub(crate) fn thread_alloc_count() -> usize {
        THREAD_ALLOC_COUNT.with(|c| c.get())
    }

    pub(crate) struct CountingAllocator;

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
            System.alloc(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            System.dealloc(ptr, layout);
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            THREAD_ALLOC_COUNT.with(|c| c.set(c.get() + 1));
            System.realloc(ptr, layout, new_size)
        }
    }
}

#[cfg(test)]
#[global_allocator]
static ALLOC_TRACKING_ALLOCATOR: alloc_tracking::CountingAllocator = alloc_tracking::CountingAllocator;

/// Shared row height for the main panel's track rows and the mixer's
/// track rows, so the two stay vertically aligned as tracks are
/// added/removed.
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
const BUFFER_SIZE_OPTIONS: [Option<u32>; 7] = [None, Some(64), Some(128), Some(256), Some(512), Some(1024), Some(2048)];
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

/// Suffix characters tried, in order, when a MIDI clip name collides —
/// "1".."9" then "A".."Z", appended (not prepended, unlike track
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
/// disambiguated track name "3. Vital") so it lands on the actually
/// meaningful word instead.
fn first_alphanumeric_word(name: &str) -> Option<String> {
    name.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .find(|w| w.chars().any(|c| c.is_alphabetic()))
        .map(|w| w.to_string())
}

/// A freshly-created MIDI clip's default name: `<word>_<suffix>` where
/// `word` is `source_track`'s own first alphanumeric word (its
/// instrument's name, typically — "Vital" for a track named "Vital" or
/// "3. Vital") and `suffix` is the first free `midi_default_suffix`
/// value — "Vital_1", "Vital_2", and so on. Falls back to plain "MIDI"
/// naming (see `make_unique_name`) with no source track to draw a word
/// from.
fn default_midi_clip_name(tracks: &[Track], midi_library: &[piano_roll::MidiClip], source_track: Option<usize>) -> String {
    let Some(word) = source_track.and_then(|idx| tracks.get(idx)).and_then(|c| first_alphanumeric_word(&c.name)) else {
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
            None => midi_library.iter().find(|c| c.id == self.midi_id).map(|c| (c.length_beats(beats_per_bar) - self.trim_start).max(0.0)).unwrap_or(0.0),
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
            (AnyPluginInfo::Ladspa(a), AnyPluginInfo::Ladspa(b)) => a.path == b.path && a.index == b.index,
            (AnyPluginInfo::Clap(a), AnyPluginInfo::Clap(b)) => a.path == b.path && a.plugin_id == b.plugin_id,
            (AnyPluginInfo::Vst3(a), AnyPluginInfo::Vst3(b)) => a.so_path == b.so_path && a.class_id == b.class_id,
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
    /// bundled Sampler/TriWave) rather than an effect (droppable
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
            AnyPluginInfo::Clap(p) => format!("{} (CLAP)\nDrag onto a track or Master's chain.", p.vendor),
            AnyPluginInfo::Vst3(_) => "(VST3, experimental)\nDrag onto a track or Master's chain.".to_string(),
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
    RouteConnection { source_track_id: u64 },
    /// `grab_offset_beats` is where within the instance the drag actually
    /// started (beats past its own `start_beat`) — the landing preview
    /// and the eventual drop both subtract it back out, so the point you
    /// grabbed stays under the cursor instead of the instance's left
    /// edge always snapping there.
    MidiInstance { source_track_idx: usize, instance_id: u64, grab_offset_beats: f32 },
    MidiFromLibrary(u64),
    /// Same idea as `MidiInstance`, for a placed `SampleClipInstance` —
    /// only ever moves within/between Sample tracks.
    SampleInstance { source_track_idx: usize, instance_id: u64, grab_offset_beats: f32 },
    /// Same idea again, for a placed `AutomationClipInstance` — only ever
    /// moves within/between `TrackKind::Automation` tracks. No edge-
    /// resize counterpart yet (see that struct's own doc comment), so
    /// this is always a body-drag move, never a trim.
    AutomationInstance { source_track_idx: usize, instance_id: u64, grab_offset_beats: f32 },
    /// Same idea as `MidiFromLibrary`, for the Clips browser's own
    /// Automation section — dropping a fresh library clip onto an
    /// Automation track's lane places a new instance of it there.
    AutomationFromLibrary(u64),
    Plugin(AnyPluginInfo),
    /// Dragged from a track row's reorder handle — dropping it on
    /// another row moves it there. Indexed rather than id-keyed since the
    /// move is applied immediately on drop, the same frame the index is
    /// still valid.
    TrackReorder { from_idx: usize },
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
const BUNDLED_SAMPLER_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/slimphony_sampler/sampler.clap");
const BUNDLED_SAMPLER_ID: &str = "com.slimphony.sampler";
const BUNDLED_TRIWAVE_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/plugins/slimphony_triwave/triwave.clap");
const BUNDLED_TRIWAVE_ID: &str = "com.slimphony.triwave_synth";
/// The Parametric EQ (`plugins/slimphony_parametric_eq`) — unlike
/// Sampler/TriWave this isn't a "Basic" quick-add instrument (it's an
/// effect, discovered generically from `clap_host::default_search_
/// paths` the same way a third-party effect is), so there's no
/// matching `_PATH` constant to go with it — this id exists purely for
/// `ui/effects_ui.rs`'s dedicated-panel dispatch, matching
/// `BUNDLED_TRIWAVE_ID`'s own role on the instrument side. Must match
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
/// The Drum Kit (`plugins/slimphony_drumkit`) — like TriWave/Sampler,
/// reached through the generic discovered-plugin path (`clap_host::
/// default_search_paths` already includes `plugins/slimphony_drumkit`),
/// not a "Basic" quick-add constructed directly; this id exists purely
/// for `ui/effects_ui.rs`'s dedicated-panel dispatch, matching `BUNDLED_
/// TRIWAVE_ID`'s own role. Must match `PLUGIN_ID` in `plugins/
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
/// and `TriWave` are real bundled CLAP plugins (see
/// `plugins/slimphony_sampler` and `plugins/slimphony_triwave`), not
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
    TriWave,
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
            InstrumentKind::TriWave => (BUNDLED_TRIWAVE_PATH, BUNDLED_TRIWAVE_ID),
            InstrumentKind::Bus => unreachable!("Bus has no bundled plugin -- callers must special-case it before calling this"),
            InstrumentKind::Sample => unreachable!("Sample has no bundled plugin -- callers must special-case it before calling this"),
        }
    }
    fn label(self) -> &'static str {
        match self {
            InstrumentKind::Sampler => "Sampler",
            InstrumentKind::TriWave => "TriWave",
            InstrumentKind::Bus => "Bus (no instrument)",
            InstrumentKind::Sample => "Sample track",
        }
    }
    /// A track actually named after this kind uses this instead of the
    /// picker's more descriptive `label()` — "Bus (no instrument)"/"Sample
    /// track" read fine as menu entries but are poor, truncation-prone
    /// track names next to Sampler/TriWave's own short ones.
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
/// sample lives on disk. Every *bundled* instrument (Sampler, TriWave)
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
    tracks: Vec<TrackSnapshot>,
}

#[derive(Serialize)]
struct MidiClipSnapshot {
    id: u64,
    name: String,
    notes: Vec<(u8, f32, f32)>,
}

#[derive(Serialize)]
struct TrackSnapshot {
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    midi_instances: Vec<(u64, f32, f32, Option<f32>)>,
    instrument: InstrumentSnapshot,
}

#[derive(Serialize)]
enum InstrumentSnapshot {
    Empty,
    Clap { plugin_id: String, params: Vec<(String, f32)>, sample_path: Option<String> },
    Vst3 { class_id: [u8; 16], params: Vec<(String, f32)> },
}

// --- app-level undo/redo ---
//
// A separate, coarser-grained undo stack from the piano roll's: it
// checkpoints the whole track list before any *structural* action a
// misclick could plausibly need undoing — add/remove a track, change or
// load an instrument, create or move a MIDI clip — not continuous
// per-frame changes like dragging a volume knob, which would flood the
// stack with near-duplicate states for no real benefit. Restoring rebuilds
// every track from scratch (fresh track, fresh instrument params) rather
// than trying to patch live `Arc`s in place — simpler and, since window
// identity is keyed by the stable numeric `id` saved in the snapshot (not
// by which `Arc` backs it), just as correct.
struct AppSnapshot {
    tracks: Vec<TrackSnap>,
    midi_library: Vec<piano_roll::MidiClip>,
    sample_library: Vec<SampleLibraryClip>,
    automation_library: Vec<automation::AutomationLibraryClip>,
}

struct TrackSnap {
    id: u64,
    name: String,
    input_volume: f32,
    output_volume: f32,
    pan: f32,
    muted: bool,
    solo: bool,
    kind: TrackKind,
    route_targets: Vec<RouteEdge>,
    slot: SlotSnap,
    midi_instances: Vec<MidiClipInstance>,
    sample_instances: Vec<SampleClipInstance>,
    automation_target: Option<parameters::ParameterId>,
    automation_instances: Vec<AutomationClipInstance>,
}

enum SlotSnap {
    Empty,
    Clap { plugin_path: PathBuf, plugin_id: String, display_name: String, params: Vec<(String, f32)>, sample_path: Option<PathBuf> },
    Vst3 { so_path: PathBuf, class_id: [u8; 16], display_name: String, params: Vec<(String, f32)> },
}

/// A filesystem-safe stand-in for a track name, used for its `.mid`
/// filename — track names can contain spaces and punctuation that are
/// fine on-screen but better avoided in a filename meant to be portable.
fn sanitize_filename(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Derives a track name from a dropped sample's file name: strips a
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
        // instead of an empty track name.
        assert_eq!(sample_display_name(Path::new("kick.wav")), "kick");
    }
}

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
    /// The `project::ChannelData::kind` string tag this maps to/from —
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
            route_targets: vec![RouteEdge { target: RouteTarget::Master, gain: 100.0 }],
            show_editor: false,
            test_note_held: false,
            sampler_waveform_cache: ui::sampler_ui::WaveformCache::default(),
            wrapper_tab: None,
            embedded_gui: None,
            gui_hidden_since: None,
            last_wrapper_pos: None,
            cached_effect_slots: Vec::new(),
            vu_peak_hold: metering::PeakHold::new(metering::VU_HOLD_SECONDS, metering::VU_DECAY_DB_PER_SECOND),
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
    fn new(ctx: egui::Context, audio: Option<audio::AudioEngine>, audio_error: Option<String>) -> Self {
        let preferred_midi_port = settings::load_last_midi_port();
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
            master_chart_reading_hold: metering::PeakHold::new(metering::MASTER_CHART_READING_HOLD_SECONDS, metering::MASTER_CHART_READING_DECAY_DB_PER_SECOND),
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
            sample_libraries: settings::load_sample_libraries().into_iter().map(|e| ui::SampleLibrary::new(e.name, e.path)).collect(),
            sample_library_manager: None,
            status_message: None,
            audio_last_heartbeat: 0,
            audio_last_heartbeat_seen_at: 0.0,
            left_tab: ui::LeftTab::Samples,
            left_tab_prev: ui::LeftTab::Samples,
            browser_filter: String::new(),
            dragging: None,
            loaded_clip: None,
            app_undo_stack: Vec::new(),
            app_redo_stack: Vec::new(),
            project_dir: None,
            folder_picker: None,
            last_saved_snapshot: None,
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
            main_window_was_focused: true,
            tracks_scroll_y: 0.0,
            tracks_visible_bars: audio::TIMELINE_BARS as f32,
            tracks_scroll_beats: 0.0,
            buffer_size_frames: audio.as_ref().and_then(|a| a.buffer_size_frames),
            audio_settings_popup_open: false,
            audio_settings_popup_rect: None,
            audio_settings_child_combo_open: false,
            cpu_load_peak_hold: metering::PeakHold::new(metering::CPU_LOAD_HOLD_SECONDS, metering::CPU_LOAD_DECAY_PERCENT_PER_SECOND),
            plugin_cpu_peak_holds: std::collections::HashMap::new(),
            audio,
            audio_error,
            midi,
            available_plugins: ladspa::scan_plugins()
                .into_iter()
                .map(|p| AnyPluginInfo::Ladspa(Arc::new(p)))
                .chain(clap_host::scan_plugins().into_iter().map(|p| AnyPluginInfo::Clap(Arc::new(p))))
                .chain(vst3_host::scan_plugins().into_iter().map(|p| AnyPluginInfo::Vst3(Arc::new(p))))
                .collect(),
            plugin_browser: ui::FileBrowser::new(),
            plugin_browser_cache: (PathBuf::new(), Vec::new()),
            sample_search_cache: (PathBuf::new(), Vec::new()),
            midi_browser: ui::FileBrowser::new(),
            preferred_midi_port,
        }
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

    /// Selects a real track, deselecting Master if it was selected.
    fn select_track(&mut self, idx: usize) {
        self.selected_track = Some(idx);
        self.master_selected = false;
    }

    /// Picks a name unique among current tracks: the instrument's plain
    /// type name if free, else postfixed "N 1", "N 2", ... "N 9", "N A",
    /// "N B", ... "N Z" — same scheme (and same `make_unique_name` helper)
    /// as MIDI clip naming, so loading the same plugin twice reads the
    /// same way as placing the same clip twice.
    fn unique_instrument_name(&self, base: &str) -> String {
        self.unique_name_excluding(base, None)
    }

    /// Trims a leading "Slimphony " off a plugin's own declared name
    /// before it becomes a track name or effect-chain slot label — every
    /// bundled plugin's own descriptor name is "Slimphony <Thing>" (see
    /// e.g. `plugins/slimphony_parametric_eq/src/lib.rs`'s own name
    /// constant), and in the width available for a track name or an
    /// effect row's label that reads as a truncated "Slimphony…"
    /// everywhere, which is never more informative than the plugin's own
    /// actual name. Left untouched for a third-party plugin, whose name
    /// never carries this prefix to begin with — and left untouched
    /// wherever a plugin's *raw* name is still wanted verbatim (the
    /// plugin browser's own listing, an error message naming which
    /// plugin failed to load), so this is applied only at the specific
    /// call sites that turn a plugin name into a track/effect label, not
    /// inside `AnyPluginInfo::name` itself.
    fn strip_slimphony_prefix(name: &str) -> &str {
        name.strip_prefix("Slimphony ").unwrap_or(name)
    }

    /// Same as `unique_instrument_name`, but a specific track's own
    /// current name is never treated as a collision — for renaming a
    /// track in place (e.g. after loading a new sample into it),
    /// where checking against every OTHER track is what's wanted, not
    /// including the one about to receive this exact name itself.
    fn unique_name_excluding(&self, base: &str, exclude_idx: Option<usize>) -> String {
        let taken = |candidate: &str| self.tracks.iter().enumerate().any(|(j, c)| Some(j) != exclude_idx && c.name == candidate);
        make_unique_name(base, taken).unwrap_or_else(|| format!("{base} {}", self.tracks.len()))
    }

    /// Creates a fresh, empty library clip, opens its piano roll
    /// immediately, and returns its id — the only way a MIDI clip comes
    /// into being. `source_track`, when given (the track whose lane
    /// was clicked to start this), names it after that track's own
    /// instrument — see `default_midi_clip_name`; `None` (the "+ New
    /// MIDI" button, not tied to any one track) falls back to plain
    /// "MIDI"/"MIDI N" naming. Either way the clip discards itself if its
    /// piano roll closes while it's still empty — see
    /// `close_piano_roll`.
    fn create_midi_clip(&mut self, source_track: Option<usize>) -> u64 {
        self.push_app_undo();
        let name = default_midi_clip_name(&self.tracks, &self.midi_library, source_track);
        let id = self.next_midi_clip_id;
        self.next_midi_clip_id += 1;
        let mut clip = piano_roll::MidiClip::new(id, name);
        clip.show_piano_roll = true;
        clip.discard_if_closed_empty = true;
        clip.name_needs_focus = true;
        clip.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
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
        clip.name_needs_focus = true;
        clip.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
        self.midi_library.push(clip);
        Ok(id)
    }

    /// Opens `id`'s piano roll — the Clips browser's own "activate" for
    /// a MIDI library row (double-click, or Enter once keyboard-
    /// selected). Only one piano roll open at a time, so every other one
    /// gets closed first via `close_piano_roll` (not just `show_piano_
    /// roll = false`), which also discards a still-empty, never-touched
    /// freshly-created clip rather than leaving it stray in the library.
    fn open_midi_clip_piano_roll(&mut self, id: u64) {
        let to_close: Vec<u64> = self.midi_library.iter().filter(|c| c.show_piano_roll && c.id != id).map(|c| c.id).collect();
        for close_id in to_close {
            self.close_piano_roll(close_id);
        }
        if let Some(c) = self.midi_library.iter_mut().find(|c| c.id == id) {
            c.show_piano_roll = true;
            c.needs_scroll_reset = true;
            c.name_edit = c.name.clone();
            c.focus_until = Some(self.ui_time + VIEWPORT_FOCUS_RETRY_SECS);
        }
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
            for track in &mut self.tracks {
                track.midi_instances.retain(|inst| inst.midi_id != midi_id);
            }
            if self.renaming_midi == Some(midi_id) {
                self.renaming_midi = None;
            }
        }
    }

    /// Creates a new library automation clip (two points at `(0, 0%)`
    /// and `(length_beats, 0%)` — see `automation::AutomationLibraryClip
    /// ::new`) and opens its editor immediately. The low-level piece
    /// `add_automation_clip_at` (the "click empty lane space" flow) and
    /// project-load both build on, mirroring `create_midi_clip`.
    fn create_automation_clip(&mut self, length_beats: f32) -> u64 {
        let id = self.next_automation_clip_id;
        self.next_automation_clip_id += 1;
        let mut clip = automation::AutomationLibraryClip::new(id, format!("Automation {}", id + 1), length_beats);
        clip.show_editor = true;
        self.automation_library.push(clip);
        id
    }

    /// Places `clip_id` on `track_idx`'s automation lane at `start_beat`
    /// — mirrors `create_midi_instance`.
    fn create_automation_instance(&mut self, track_idx: usize, clip_id: u64, start_beat: f32) {
        let id = self.next_automation_instance_id;
        self.next_automation_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.automation_instances.push(AutomationClipInstance { id, clip_id, start_beat });
        }
    }

    /// Clicking empty automation-lane space: creates a fresh library
    /// clip one bar long (the user's own "end-of-bar" default), places
    /// it right there, and opens its editor — the automation-track
    /// equivalent of `place_new_midi_at` + `create_midi_clip` +
    /// `create_midi_instance` combined into one gesture, since (unlike a
    /// MIDI clip) an automation clip is never meaningfully "empty" to
    /// begin with, so there's no separate "create blank, maybe discard
    /// later" step worth keeping apart.
    fn add_automation_clip_at(&mut self, track_idx: usize, start_beat: f32) {
        let length_beats = self.time_sig_num.max(1) as f32;
        let clip_id = self.create_automation_clip(length_beats);
        self.create_automation_instance(track_idx, clip_id, start_beat);
    }

    /// Same idea as `add_automation_clip_at`, for a clip-bound automation
    /// lane (plans/D.Automation.md section 4.2) instead of a track-bound
    /// Automation track: clicking empty space in the piano roll's own
    /// mini-timeline (`piano_roll::draw_panel`'s automation mode)
    /// creates a fresh library clip, opens its editor (`create_automation
    /// _clip` already does both), and places it — clip-relative, `length_
    /// beats` long — on `midi_id`'s `target` lane, creating that lane on
    /// first use. Shared by two callers with different length defaults:
    /// `place_new_midi_clip_automation` (a deliberate click, one bar —
    /// matches `add_automation_clip_at`'s own default) and `ensure_
    /// default_midi_clip_automation` (auto-created on first selecting a
    /// target at all, spanning the whole clip).
    fn add_midi_clip_automation_at(&mut self, midi_id: u64, target: piano_roll::MidiAutomationTarget, start_beat: f32, length_beats: f32) {
        let clip_id = self.create_automation_clip(length_beats);
        let instance_id = self.next_automation_instance_id;
        self.next_automation_instance_id += 1;
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            let lane = match clip.automation_lanes.iter().position(|l| l.target == target) {
                Some(idx) => &mut clip.automation_lanes[idx],
                None => {
                    clip.automation_lanes.push(piano_roll::MidiAutomationLane { target, instances: Vec::new() });
                    clip.automation_lanes.last_mut().expect("just pushed")
                }
            };
            lane.instances.push(AutomationClipInstance { id: instance_id, clip_id, start_beat });
        }
    }

    /// Auto-defaults a clip-bound automation lane the first time its
    /// target is ever selected (`PanelResult::newly_selected_automation_
    /// target`) — per the user's own spec, a single instance starting at
    /// clip-relative `0.0` and spanning the whole clip's own length
    /// (rounded up to bars, `MidiClip::length_beats`), so switching the
    /// Vel pane to e.g. "Mod Wheel" immediately has a full-width curve
    /// ready to edit instead of an empty lane requiring a manual click
    /// first (which still works for adding *additional*, shorter
    /// regions afterward). A no-op if that target already has at least
    /// one instance, so reselecting an already-automated target doesn't
    /// stomp it.
    fn ensure_default_midi_clip_automation(&mut self, midi_id: u64, target: piano_roll::MidiAutomationTarget) {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let Some(clip) = self.midi_library.iter().find(|c| c.id == midi_id) else { return };
        if clip.automation_lanes.iter().any(|l| l.target == target && !l.instances.is_empty()) {
            return;
        }
        let length_beats = clip.length_beats(beats_per_bar);
        self.add_midi_clip_automation_at(midi_id, target, 0.0, length_beats);
    }

    /// Removes one placed instance from `midi_id`'s clip-bound automation
    /// lanes by instance id — the library clip itself is untouched
    /// (same "unbind/detach, never delete the shared clip" reasoning as
    /// `remove_automation_instance` for track-bound automation).
    fn remove_midi_clip_automation_instance(&mut self, midi_id: u64, instance_id: u64) {
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            for lane in &mut clip.automation_lanes {
                lane.instances.retain(|inst| inst.id != instance_id);
            }
        }
    }

    /// Closes a library automation clip's editor window — unlike
    /// `close_piano_roll`, never discards the clip: an automation clip
    /// always has at least two points (its editor's own point-count
    /// floor — see `ui/automation_ui.rs`), so it's never "empty" the way
    /// a just-created, never-touched MIDI clip can be.
    fn close_automation_editor(&mut self, clip_id: u64) {
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.show_editor = false;
        }
    }

    /// Flattens every automation track's own library-clip placements
    /// into the audio-engine-facing resolved shape (`automation::
    /// PlacedAutomationTrack`) — mirrors `instance_notes`'s own MIDI
    /// flattening: absolute session-time position, no library/instance
    /// indirection left for the audio thread to resolve itself. Called
    /// fresh every frame (`update`'s own per-frame push), same "cheap
    /// enough at hobby-project scale" reasoning as everything else
    /// pushed that way.
    fn resolve_automation_tracks(&self) -> Vec<automation::PlacedAutomationTrack> {
        self.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Automation)
            .map(|track| {
                let clips = track
                    .automation_instances
                    .iter()
                    .filter_map(|inst| {
                        let lib = self.automation_library.iter().find(|c| c.id == inst.clip_id)?;
                        let points = lib.points.iter().map(|p| automation::AutomationPoint { id: p.id, time_beats: p.time_beats + inst.start_beat, value: p.value, tension: p.tension }).collect();
                        Some(automation::PlacedAutomationClip { start_beats: inst.start_beat, length_beats: lib.length_beats, points })
                    })
                    .collect();
                automation::PlacedAutomationTrack { target: track.automation_target, clips }
            })
            .collect()
    }

    /// Same idea as `resolve_automation_tracks`, for clip-bound
    /// automation (plans/D.Automation.md section 4.2) instead of
    /// track-bound: every MIDI clip instance placed on any track, for
    /// each of its clip's own `automation_lanes`, flattened to absolute
    /// session time and grouped by `(track_id, target)` — several
    /// instances of the same clip (or several placed automation clips
    /// within one lane) targeting the same MIDI concept on the same
    /// track's instrument fold into one `PlacedMidiAutomation` entry's
    /// `clips`, the same "several clips on one timeline" shape
    /// `evaluate_track` already handles for a track-bound Automation
    /// track's own lane.
    fn resolve_midi_automation(&self) -> Vec<automation::PlacedMidiAutomation> {
        let mut result: Vec<automation::PlacedMidiAutomation> = Vec::new();
        for track in &self.tracks {
            for instance in &track.midi_instances {
                let Some(clip) = self.midi_library.iter().find(|c| c.id == instance.midi_id) else { continue };
                for lane in &clip.automation_lanes {
                    let placed_clips: Vec<automation::PlacedAutomationClip> = lane
                        .instances
                        .iter()
                        .filter_map(|inst| {
                            let lib = self.automation_library.iter().find(|c| c.id == inst.clip_id)?;
                            let start_beats = instance.start_beat + inst.start_beat;
                            let points = lib.points.iter().map(|p| automation::AutomationPoint { id: p.id, time_beats: p.time_beats + start_beats, value: p.value, tension: p.tension }).collect();
                            Some(automation::PlacedAutomationClip { start_beats, length_beats: lib.length_beats, points })
                        })
                        .collect();
                    if placed_clips.is_empty() {
                        continue;
                    }
                    match result.iter_mut().find(|p| p.track_id == track.id && p.target == lane.target) {
                        Some(existing) => existing.track.clips.extend(placed_clips),
                        None => result.push(automation::PlacedMidiAutomation { track_id: track.id, target: lane.target, track: automation::PlacedAutomationTrack { target: None, clips: placed_clips } }),
                    }
                }
            }
        }
        result
    }

    /// Which track's instrument a piano roll's Space/Ctrl+Space preview
    /// and note-entry "ring" resolve to — the clip's own explicit
    /// dropdown override (`MidiClip::preview_track_id`) if it's still
    /// valid (that track still exists and still actually places this
    /// clip), else whichever track places it first, scanning top to
    /// bottom. `None` only when the clip isn't placed anywhere yet.
    fn resolved_preview_track_id(&self, clip_id: u64) -> Option<u64> {
        let explicit = self.midi_library.iter().find(|c| c.id == clip_id).and_then(|c| c.preview_track_id);
        if let Some(id) = explicit {
            if self.tracks.iter().any(|c| c.id == id && c.midi_instances.iter().any(|i| i.midi_id == clip_id)) {
                return Some(id);
            }
        }
        self.tracks.iter().find(|c| c.midi_instances.iter().any(|i| i.midi_id == clip_id)).map(|c| c.id)
    }

    /// Starts (or restarts, if already previewing a different clip)
    /// `ClipPreview` for `clip_id` — a no-op if it isn't placed on any
    /// track yet (nothing to audition through). See `ClipPreview`.
    ///
    /// The real transport and a standalone clip preview must never run
    /// at once on the same track (see `step_clip_preview`) —
    /// `toggle_playback` already enforces this in one direction
    /// (starting the main transport stops any active preview); this is
    /// the other direction, so pressing Space in a piano roll while the
    /// song is already playing gets a clean, isolated preview instead
    /// of it overlapping the main transport's own instances of that
    /// same track.
    fn start_clip_preview(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        if self.playing {
            if let Some(audio) = &self.audio {
                audio.stop();
            }
            self.playing = false;
            self.playhead_beats = 0.0;
        }
        let Some(track_id) = self.resolved_preview_track_id(clip_id) else { return };
        self.clip_preview = Some(ClipPreview { clip_id, track_id, loop_start_time: self.ui_time, cursor_beat: -0.001, sounding: Vec::new() });
    }

    /// Releases every currently-sounding preview note and clears
    /// `clip_preview`, if any is active. Safe to call unconditionally.
    fn stop_clip_preview(&mut self) {
        if let Some(preview) = self.clip_preview.take() {
            if let Some(track) = self.tracks.iter().find(|c| c.id == preview.track_id) {
                for &(pitch, _) in &preview.sounding {
                    track.track.note_off(pitch);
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
    /// instrument-track and make sure it's playing — same "instrument"
    /// resolution as the dropdown/plain-Space preview, just seeking the
    /// real transport instead of auditioning standalone. Falls back to
    /// the plain-Space behavior (`start_clip_preview`) when that specific
    /// combination isn't placed anywhere, per the user's own spec.
    fn ctrl_space_seek_to_clip(&mut self, clip_id: u64) {
        self.stop_clip_preview();
        let target = self.resolved_preview_track_id(clip_id).and_then(|track_id| {
            self.tracks
                .iter()
                .find(|c| c.id == track_id)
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
    /// resolved track's track for whatever the clip's own notes cross
    /// this frame, looping at the clip's length. Entirely independent of
    /// the song transport (`audio::AudioEngine`) — it never touches the
    /// real playhead or `set_midi_notes`, so it can never conflict with
    /// normal playback of the very same track; `toggle_playback` and
    /// `ctrl_space_seek_to_clip` both stop this first specifically so the
    /// two mechanisms never run at once on the same notes.
    fn step_clip_preview(&mut self, ctx: &egui::Context) {
        let Some(mut preview) = self.clip_preview.take() else { return };
        let (Some(clip), Some(track)) = (self.midi_library.iter().find(|c| c.id == preview.clip_id), self.tracks.iter().find(|c| c.id == preview.track_id)) else {
            self.clip_preview = None;
            return;
        };
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        // Only actually loop if the clip has an explicit loop point set
        // (the same marker used to repeat a motif when this clip's block
        // is stretched on a track's lane) — otherwise this is a single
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
                track.track.note_off(pitch);
            }
            self.clip_preview = None;
            return;
        }

        if wrapped {
            for n in &clip.notes {
                if n.start_beat > preview.cursor_beat && n.start_beat <= loop_len {
                    track.track.note_on(n.note, n.velocity);
                    preview.sounding.push((n.note, n.start_beat + n.length_beats));
                }
            }
            for &(pitch, _) in &preview.sounding {
                track.track.note_off(pitch);
            }
            preview.sounding.clear();
        } else {
            preview.sounding.retain(|&(pitch, off_beat)| {
                let done = off_beat <= cur_beat;
                if done {
                    track.track.note_off(pitch);
                }
                !done
            });
        }
        for n in &clip.notes {
            let onset = if wrapped { n.start_beat <= cur_beat } else { n.start_beat > preview.cursor_beat && n.start_beat <= cur_beat };
            if onset {
                track.track.note_on(n.note, n.velocity);
                preview.sounding.push((n.note, n.start_beat + n.length_beats));
            }
        }
        preview.cursor_beat = cur_beat;
        self.clip_preview = Some(preview);
        ctx.request_repaint();
    }

    /// The actual rename logic, without pushing an app-undo entry — see
    /// `rename_midi_clip` (one undo-able action, for gestures that commit
    /// once) vs. `live_rename_midi_clip` (no undo entry, for the piano
    /// roll toolbar's name field, which commits on every keystroke and
    /// would otherwise flood the undo stack one entry per character
    /// typed). Auto-suffixes on a collision (see `make_unique_name`).
    /// Empty/whitespace-only input falls back to the clip's own current
    /// name (a no-op) rather than failing. Returns `Err` (leaving the name
    /// unchanged) only if even the auto-suffixed variants of a genuinely
    /// different desired name are all taken.
    fn set_midi_clip_name(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.midi_library.iter().find(|c| c.id == midi_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        let unique = make_unique_name(&desired, |n| self.midi_library.iter().any(|c| c.id != midi_id && c.name == n)).ok_or(())?;
        if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library clip as one undo-able action — used by the MIDI
    /// tab's own rename gesture (click/long-press, type, Enter: one
    /// keystroke sequence really is one action). See `set_midi_clip_name`
    /// for the rename logic itself and `live_rename_midi_clip` for the
    /// piano roll toolbar's per-keystroke path.
    fn rename_midi_clip(&mut self, midi_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_midi_clip_name(midi_id, desired);
        if result.is_err() {
            // Nothing actually changed — drop the snapshot we just
            // pushed rather than leaving a no-op step on the undo stack.
            self.app_undo_stack.pop();
        }
        result
    }

    /// Live-commits the piano roll toolbar's name field on every edit,
    /// without an app-undo entry (see `set_midi_clip_name`'s doc comment).
    /// On success, also resyncs the clip's `name_edit` buffer so the field
    /// visibly reflects whatever actually got committed — relevant when a
    /// collision got auto-suffixed, or an empty field fell back to the
    /// clip's last real name.
    fn live_rename_midi_clip(&mut self, midi_id: u64, desired: &str) {
        if self.set_midi_clip_name(midi_id, desired).is_ok() {
            if let Some(clip) = self.midi_library.iter_mut().find(|c| c.id == midi_id) {
                clip.name_edit = clip.name.clone();
            }
        }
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

    /// Deletes a library clip and every instance of it on every track —
    /// an instance with no backing clip left would be meaningless, so
    /// this cascades rather than leaving orphans.
    fn delete_midi_clip(&mut self, midi_id: u64) {
        self.push_app_undo();
        self.midi_library.retain(|c| c.id != midi_id);
        for track in &mut self.tracks {
            track.midi_instances.retain(|inst| inst.midi_id != midi_id);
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
            DragPayload::MidiInstance { source_track_idx, instance_id, .. } => self
                .tracks
                .get(*source_track_idx)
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

    /// Same idea as `dragged_midi_name`, for a `DragPayload::
    /// SampleInstance` — "sample clip" if it's somehow already gone.
    fn dragged_sample_name(&self, source_track_idx: usize, instance_id: u64) -> String {
        let sample_id = self.tracks.get(source_track_idx).and_then(|t| t.sample_instances.iter().find(|inst| inst.id == instance_id)).map(|inst| inst.sample_id);
        sample_id
            .and_then(|id| self.sample_library.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "sample clip".to_string())
    }

    /// Same idea as `dragged_sample_name`, for a placed
    /// `AutomationClipInstance`.
    fn dragged_automation_name(&self, payload: &DragPayload) -> String {
        let clip_id = match payload {
            DragPayload::AutomationInstance { source_track_idx, instance_id, .. } => {
                self.tracks.get(*source_track_idx).and_then(|t| t.automation_instances.iter().find(|inst| inst.id == *instance_id)).map(|inst| inst.clip_id)
            }
            DragPayload::AutomationFromLibrary(id) => Some(*id),
            _ => None,
        };
        clip_id.and_then(|id| self.automation_library.iter().find(|c| c.id == id)).map(|c| c.name.clone()).unwrap_or_else(|| "automation clip".to_string())
    }

    /// Places a new instance of library clip `midi_id` on `track_idx`'s
    /// lane at `start_beat` — already whatever snap the caller wants
    /// (fine grid for an existing clip being dropped, a bar floor for a
    /// brand-new one — see `create_midi_clip`'s callers), just clamped to
    /// non-negative here. Its length is left unpinned (`None`) so it
    /// tracks the clip's own current length — see
    /// `MidiClipInstance::effective_length`. Does nothing if `midi_id` no
    /// longer exists.
    fn create_midi_instance(&mut self, track_idx: usize, midi_id: u64, start_beat: f32) {
        if !self.midi_library.iter().any(|c| c.id == midi_id) {
            return;
        }
        let start_beat = start_beat.max(0.0);
        self.push_app_undo();
        let id = self.next_midi_instance_id;
        self.next_midi_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.push(MidiClipInstance { id, midi_id, start_beat, trim_start: 0.0, length: None });
        }
    }

    /// Places a sample dropped on a `TrackKind::Sample` track's lane at
    /// `start_beat` (already snapped by the caller), sized to the
    /// sample's own real playback duration at the current tempo — see
    /// `SampleClipInstance`'s own doc comment for why this doesn't go
    /// through the MIDI-clip-style shared-library/instance split. A no-op
    /// (with a status message) if the track isn't actually a Sample
    /// track, or if the file fails to decode — mirrors `load_wav_as_
    /// sampler`'s own refusal for the same "dropping content must never
    /// change what kind of track this is" reason.
    /// Returns the placed instance's library `sample_id` on success —
    /// used by the drop handler in `ui/tracks.rs` to "load the cursor"
    /// with whatever was just dropped (see `loaded_clip`).
    fn create_sample_instance(&mut self, track_idx: usize, path: &std::path::Path, start_beat: f32) -> Option<u64> {
        let track = self.tracks.get(track_idx)?;
        if track.kind != TrackKind::Sample {
            self.status_message = Some(format!("{} isn't a sample track — drop a sample on a sample track's lane, or an instrument track's Sampler.", track.name));
            return None;
        }
        self.push_app_undo();
        let sample_id = match self.find_or_create_sample_clip(path) {
            Ok(id) => id,
            Err(e) => {
                self.status_message = Some(e);
                self.app_undo_stack.pop(); // nothing actually changed
                return None;
            }
        };
        let length_beats = self.sample_library.iter().find(|c| c.id == sample_id).map(|c| c.natural_length_beats).unwrap_or(0.01);

        let start_beat = start_beat.max(0.0);
        let id = self.next_sample_instance_id;
        self.next_sample_instance_id += 1;
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.push(SampleClipInstance { id, sample_id, start_beat, trim_start: 0.0, length_beats });
        }
        Some(sample_id)
    }

    /// Decodes `sample_id`'s file and feeds it into `track_idx`'s (a
    /// `TrackKind::Sample` track) hidden Sampler, recording it in
    /// `loaded_sample_id` on success — the one place that actually does
    /// this (disk-decoding) work, shared by the playhead-driven auto-
    /// preload (`update`'s own per-frame track loop, which only collects
    /// *which* tracks need this rather than doing it inline, to avoid
    /// holding `self.tracks` borrowed two ways at once) and by forcing a
    /// specific clip's sample to be current when its editor is about to
    /// open (`set_sample_editor_target`). A no-op if `sample_id` is
    /// already loaded. Returns whether it ends up loaded, either just
    /// now or already.
    fn reload_sample_track_instrument(&mut self, track_idx: usize, sample_id: u64) -> bool {
        if self.tracks.get(track_idx).map(|t| t.loaded_sample_id) == Some(Some(sample_id)) {
            return true;
        }
        let Some(lib_clip) = self.sample_library.iter().find(|c| c.id == sample_id) else { return false };
        let path = lib_clip.path.clone();
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        match audio::load_audio_file_resampled(&path, sample_rate) {
            Ok(buffer) => {
                let Some(track) = self.tracks.get_mut(track_idx) else { return false };
                if track.track.instrument_load_sample(buffer) {
                    track.loaded_sample_id = Some(sample_id);
                    // Same bookkeeping `load_wav_as_sampler` does for an
                    // Instrument track's own drop — without this, the
                    // hidden Sampler has real audio loaded (playback
                    // works), but its own dedicated editor panel
                    // (`ui/sampler_ui.rs`), which reads `sample_path` to
                    // know whether/what to show, would still say "No
                    // sample loaded" and draw an empty waveform.
                    if let InstrumentSlot::Clap(handle) = &track.slot {
                        *handle.sample_path.lock().unwrap() = Some(path);
                    }
                    true
                } else {
                    false
                }
            }
            Err(e) => {
                self.status_message = Some(format!("Failed to load {}: {e}", path.display()));
                false
            }
        }
    }

    /// Forces `sample_id` to be what's loaded in `track_idx`'s hidden
    /// Sampler, overriding whatever the playhead-driven auto-preload
    /// would otherwise have chosen — used right before opening a Sample
    /// track's editor by clicking a specific placed clip (`ui/tracks.
    /// rs`), so the editor that opens actually shows/plays the clip the
    /// user just clicked rather than whatever happens to be under the
    /// playhead. The per-frame auto-preload itself then leaves this
    /// alone for as long as the editor stays open — see its own comment
    /// in `update`.
    fn set_sample_editor_target(&mut self, track_idx: usize, sample_id: u64) {
        self.reload_sample_track_instrument(track_idx, sample_id);
    }

    /// Applies one `RecorderPanelAction` gathered this frame from a
    /// Recorder effect's editor panel — see that enum's own doc comment
    /// for why this is deferred rather than handed `&mut self` directly.
    fn apply_recorder_panel_action(&mut self, action: RecorderPanelAction) {
        match action {
            RecorderPanelAction::AddToLibrary(path) => match self.find_or_create_sample_clip(&path) {
                Ok(_) => self.status_message = Some(format!("Added {} to the sample library", sample_display_name(&path))),
                Err(e) => self.status_message = Some(e),
            },
            RecorderPanelAction::LoadIntoCursor(path) => match self.find_or_create_sample_clip(&path) {
                Ok(sample_id) => {
                    self.loaded_clip = Some(ClipRef::Sample(sample_id));
                    self.status_message = Some(format!("Loaded {} — click a Sample track's lane to place it", sample_display_name(&path)));
                }
                Err(e) => self.status_message = Some(e),
            },
            RecorderPanelAction::SliceToLibrary(paths) => {
                let total = paths.len();
                let mut added = 0;
                let mut last_err = None;
                for path in paths {
                    match self.find_or_create_sample_clip(&path) {
                        Ok(_) => added += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                self.status_message = Some(match last_err {
                    Some(e) if added == 0 => e,
                    Some(e) => format!("Added {added}/{total} slices to the sample library ({e})"),
                    None => format!("Added {added} slice(s) to the sample library"),
                });
            }
            RecorderPanelAction::ShowError(e) => {
                self.status_message = Some(e);
            }
        }
    }

    /// Finds an existing library entry for `path` by canonicalized path
    /// (so the same file dropped again reuses the same entry — and its
    /// name, however it's been renamed since — rather than creating an
    /// unrelated duplicate), or decodes it fresh and adds a new one, deduped
    /// against existing library names the same way a MIDI clip import is
    /// (see `make_unique_name`). Returns its id, or `Err` with a status-
    /// message-ready reason if the file can't be decoded.
    fn find_or_create_sample_clip(&mut self, path: &std::path::Path) -> Result<u64, String> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(existing) = self.sample_library.iter().find(|c| c.path.canonicalize().unwrap_or_else(|_| c.path.clone()) == canonical) {
            return Ok(existing.id);
        }
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let buffer = audio::load_audio_file_resampled(path, sample_rate).map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        let duration_secs = buffer.frames as f32 / sample_rate as f32;
        let natural_length_beats = (duration_secs * self.tempo_bpm / 60.0).max(0.01);
        let desired = sample_display_name(path);
        let name = make_unique_name(&desired, |n| self.sample_library.iter().any(|c| c.name == n)).unwrap_or(desired);
        let id = self.next_sample_clip_id;
        self.next_sample_clip_id += 1;
        let waveform_peaks = audio::compute_waveform_peaks(&buffer, audio::WAVEFORM_PEAK_POINTS);
        self.sample_library.push(SampleLibraryClip { id, name, path: path.to_path_buf(), natural_length_beats, waveform_peaks });
        Ok(id)
    }

    /// The actual sample-clip rename logic, without pushing an app-undo
    /// entry — see `rename_sample_clip` (one undo-able action) vs.
    /// `live_rename_sample_clip` (no undo entry, per-keystroke), same
    /// split as `set_midi_clip_name`/`rename_midi_clip`/`live_rename_
    /// midi_clip`. Empty/whitespace-only input falls back to the clip's
    /// own current name (a no-op) rather than failing.
    fn set_sample_clip_name(&mut self, sample_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.sample_library.iter().find(|c| c.id == sample_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        let unique = make_unique_name(&desired, |n| self.sample_library.iter().any(|c| c.id != sample_id && c.name == n)).ok_or(())?;
        if let Some(clip) = self.sample_library.iter_mut().find(|c| c.id == sample_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library sample as one undo-able action — used by the
    /// shift-click-on-lane popup (`ui/tracks.rs`'s `draw_clip_rename_
    /// popup`); see `rename_midi_clip`'s own doc comment for the shape
    /// this mirrors.
    fn rename_sample_clip(&mut self, sample_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_sample_clip_name(sample_id, desired);
        if result.is_err() {
            self.app_undo_stack.pop();
        }
        result
    }

    /// Live-commits a sample clip's name on every edit, without an
    /// app-undo entry — see `live_rename_midi_clip`'s own doc comment.
    #[allow(dead_code)] // `live_rename_midi_clip`'s own call site is the piano roll toolbar's name field — samples have no equivalent per-keystroke-editable field anywhere (yet); the shift-click-on-lane popup commits once via `rename_sample_clip` instead, same as every other in-place rename here. Kept for whenever a sample editor/toolbar UI needs the same per-keystroke behavior MIDI's already has.
    fn live_rename_sample_clip(&mut self, sample_id: u64, desired: &str) {
        let _ = self.set_sample_clip_name(sample_id, desired);
    }

    /// Same shape as `set_sample_clip_name`, for the automation library.
    fn set_automation_clip_name(&mut self, clip_id: u64, desired: &str) -> Result<(), ()> {
        let desired = desired.trim();
        let desired = if desired.is_empty() {
            match self.automation_library.iter().find(|c| c.id == clip_id) {
                Some(clip) => clip.name.clone(),
                None => return Err(()),
            }
        } else {
            desired.to_string()
        };
        let unique = make_unique_name(&desired, |n| self.automation_library.iter().any(|c| c.id != clip_id && c.name == n)).ok_or(())?;
        if let Some(clip) = self.automation_library.iter_mut().find(|c| c.id == clip_id) {
            clip.name = unique;
        }
        Ok(())
    }

    /// Renames a library automation clip as one undo-able action — see
    /// `rename_midi_clip`'s own doc comment for the shape this mirrors.
    fn rename_automation_clip(&mut self, clip_id: u64, desired: &str) -> Result<(), ()> {
        self.push_app_undo();
        let result = self.set_automation_clip_name(clip_id, desired);
        if result.is_err() {
            self.app_undo_stack.pop();
        }
        result
    }

    /// Swaps a placed sample clip's own referenced content, without
    /// touching its position or size on the lane — used when a sample
    /// from the Browser is dropped directly onto an already-placed clip
    /// instead of empty lane space (which instead creates a new one via
    /// `create_sample_instance`). `trim_start` resets to 0 (whatever
    /// offset it held was into the *old* sample's content, meaningless
    /// for the new one); `length_beats` is left exactly as the user sized
    /// it, which may now run past the new sample's own natural length —
    /// harmless, same "stays silent past the content" behavior any
    /// stretched sample clip already has.
    fn replace_sample_instance_content(&mut self, track_idx: usize, instance_id: u64, path: &std::path::Path) {
        self.push_app_undo();
        let sample_id = match self.find_or_create_sample_clip(path) {
            Ok(id) => id,
            Err(e) => {
                self.status_message = Some(e);
                self.app_undo_stack.pop(); // nothing actually changed
                return;
            }
        };
        if let Some(track) = self.tracks.get_mut(track_idx) {
            if let Some(inst) = track.sample_instances.iter_mut().find(|c| c.id == instance_id) {
                inst.sample_id = sample_id;
                inst.trim_start = 0.0;
            }
        }
    }

    /// Right-click removal of one placed sample clip — same gesture as
    /// `remove_midi_instance`.
    fn remove_sample_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.retain(|c| c.id != instance_id);
        }
    }

    /// Repositions a sample clip (snapped to the grid unless `snap` is
    /// `false` — Alt held down, see `ui/tracks.rs`'s own drag handling),
    /// moving it to a different track's `sample_instances` list if
    /// dropped there — same shape as `move_midi_instance`.
    fn move_sample_instance(&mut self, source_idx: usize, instance_id: u64, target_idx: usize, new_start_beat: f32, snap: bool) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = track.sample_instances.iter_mut().find(|c| c.id == instance_id) {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else { return };
        let Some(pos) = source.sample_instances.iter().position(|c| c.id == instance_id) else { return };
        let mut inst = source.sample_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.sample_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.sample_instances.push(inst);
        }
    }

    /// Finishes a Ctrl+drag duplicate of a sample clip, started in
    /// `tracks.rs`'s row loop — same shape as
    /// `finish_duplicate_midi_instance`.
    fn finish_duplicate_sample_instance(&mut self, track_idx: usize, new_id: u64, mut dup: SampleClipInstance) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_sample_instance_id = self.next_sample_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.sample_instances.push(dup);
        }
    }

    /// Same shape as `move_sample_instance`, for a placed
    /// `AutomationClipInstance`.
    fn move_automation_instance(&mut self, source_idx: usize, instance_id: u64, target_idx: usize, new_start_beat: f32, snap: bool) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = track.automation_instances.iter_mut().find(|c| c.id == instance_id) {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else { return };
        let Some(pos) = source.automation_instances.iter().position(|c| c.id == instance_id) else { return };
        let mut inst = source.automation_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.automation_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.automation_instances.push(inst);
        }
    }

    /// Finishes a Ctrl+drag duplicate of an automation clip instance,
    /// started in `tracks.rs`'s row loop — same shape as
    /// `finish_duplicate_sample_instance`.
    fn finish_duplicate_automation_instance(&mut self, track_idx: usize, new_id: u64, mut dup: AutomationClipInstance) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_automation_instance_id = self.next_automation_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.automation_instances.push(dup);
        }
    }

    /// Removes just this one placement from an automation track's lane —
    /// the library clip itself (and any other placement of it) is
    /// completely untouched. Same shape as `remove_sample_instance`.
    fn remove_automation_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.automation_instances.retain(|inst| inst.id != instance_id);
        }
    }

    /// Repositions an instance (snapped to the grid unless `snap` is
    /// `false` — Alt held down), moving it to a different track's
    /// `midi_instances` list if dropped there — an instance isn't bound
    /// to any particular track by identity, so moving it to another
    /// track simply means that track's instrument plays the referenced
    /// clip from now on.
    fn move_midi_instance(&mut self, source_idx: usize, instance_id: u64, target_idx: usize, new_start_beat: f32, snap: bool) {
        self.push_app_undo();
        let new_start_beat = snap_beat(new_start_beat.max(0.0), self.grid_division, snap);
        if source_idx == target_idx {
            if let Some(track) = self.tracks.get_mut(source_idx) {
                if let Some(inst) = track.midi_instances.iter_mut().find(|c| c.id == instance_id) {
                    inst.start_beat = new_start_beat;
                }
            }
            return;
        }
        let Some(source) = self.tracks.get_mut(source_idx) else { return };
        let Some(pos) = source.midi_instances.iter().position(|c| c.id == instance_id) else { return };
        let mut inst = source.midi_instances.remove(pos);
        inst.start_beat = new_start_beat;
        if let Some(target) = self.tracks.get_mut(target_idx) {
            target.midi_instances.push(inst);
        } else if let Some(source) = self.tracks.get_mut(source_idx) {
            // Target vanished somehow (shouldn't happen) — put it back
            // rather than silently discarding it.
            source.midi_instances.push(inst);
        }
    }

    /// Removes one *placement* of a library clip from a track's lane —
    /// the clip itself (and any other placement of it, on this track or
    /// any other) is completely untouched. The right-click counterpart to
    /// `create_midi_instance`: adding one is a single click, so removing
    /// one should be too.
    fn remove_midi_instance(&mut self, track_idx: usize, instance_id: u64) {
        self.push_app_undo();
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.retain(|inst| inst.id != instance_id);
        }
    }

    /// Finishes a Ctrl+drag duplicate started in `tracks.rs`'s row
    /// loop: `dup` is a full clone of the original instance (same clip,
    /// position, trim, length) with `new_id` already predicted — via a
    /// plain read of `next_midi_instance_id` — *before* the loop that
    /// borrows `self.tracks` even started, so `self.dragging` could
    /// reference it from the very first frame of the drag. This just
    /// makes that id real: bumps the counter past it and actually inserts
    /// the clone.
    fn finish_duplicate_midi_instance(&mut self, track_idx: usize, new_id: u64, mut dup: MidiClipInstance) {
        self.push_app_undo();
        dup.id = new_id;
        self.next_midi_instance_id = self.next_midi_instance_id.max(new_id + 1);
        if let Some(track) = self.tracks.get_mut(track_idx) {
            track.midi_instances.push(dup);
        }
    }

    /// Drops a WAV file onto a track: feeds it into whatever's
    /// currently loaded there via `clap.state` if it accepts one (the
    /// bundled Sampler does) — or, if the track is empty, loads a fresh
    /// bundled Sampler first and feeds it into that. A track that
    /// already has some *other* instrument loaded (TriWave, a
    /// third-party synth, ...) is left alone: this used to silently swap
    /// such an instrument out for a Sampler whenever it didn't accept a
    /// sample, which is exactly backwards — dropping a WAV on a synth
    /// track should tell you it can't take a sample, not quietly
    /// replace the synth you deliberately chose.
    ///
    /// Only ever acts on an `Instrument`-kind track: a Bus or Sample
    /// track has an empty `slot` too, but "empty" there means
    /// deliberately instrument-less, not "not configured yet" — treating
    /// it the same as a fresh instrument track used to silently load a
    /// Sampler onto it, turning a Sample track into an instrument track
    /// just by dropping a sample on it. Dropping content onto a track
    /// must never change what kind of track it is.
    /// The Samples tab's own "select it, hear it" behavior: decodes and
    /// plays `path` once from the start through the standalone preview
    /// voice (`audio::PreviewPlayer`, via `AudioEngine::preview_play`),
    /// completely independent of any track. A decode failure just
    /// surfaces as a status message — nothing about the current
    /// selection changes.
    fn preview_sample(&mut self, path: &std::path::Path) {
        let Some(audio) = &self.audio else { return };
        match audio::load_audio_file_resampled(path, audio.sample_rate) {
            Ok(buffer) => audio.preview_play(buffer),
            Err(e) => self.status_message = Some(format!("Failed to preview {}: {e}", path.display())),
        }
    }

    /// Space, while the Samples tab has a selection: stop if currently
    /// previewing, else restart the same sample from the beginning —
    /// never re-decodes, since `PreviewPlayer` already remembers the
    /// last-loaded buffer itself.
    fn toggle_sample_preview(&mut self) {
        if let Some(audio) = &self.audio {
            audio.preview_toggle();
        }
    }

    /// Double-click or Enter on a Samples-tab row: creates a brand new
    /// Instrument track with the bundled Sampler loaded and this sample
    /// in it — distinct from a plain click/arrow-key selection, which
    /// only previews the sample without touching any track at all.
    fn add_instrument_track_with_sample(&mut self, path: &std::path::Path) {
        let idx = self.add_track(InstrumentKind::Sampler);
        self.load_wav_as_sampler(idx, path);
    }

    fn load_wav_as_sampler(&mut self, idx: usize, path: &std::path::Path) {
        let Some(track) = self.tracks.get(idx) else { return };
        if track.kind != TrackKind::Instrument {
            self.status_message = Some(match track.kind {
                TrackKind::Bus => format!("{} is a bus — it has no instrument to load a sample into.", track.name),
                TrackKind::Sample => format!("Sample clips on {} aren't supported yet — drop on an instrument track's Sampler, or the + slot, for now.", track.name),
                TrackKind::Automation => format!("{} is an automation track — it has no instrument to load a sample into.", track.name),
                TrackKind::Instrument => unreachable!("excluded by the `!= TrackKind::Instrument` check above"),
            });
            return;
        }

        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let buffer = match audio::load_audio_file_resampled(path, sample_rate) {
            Ok(b) => b,
            Err(e) => {
                self.status_message = Some(format!("Failed to load {}: {e}", path.display()));
                return;
            }
        };

        let Some(track) = self.tracks.get(idx) else { return };
        let is_empty = matches!(track.slot, InstrumentSlot::Empty);

        self.push_app_undo();

        if is_empty {
            let (bundled_path, bundled_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(idx, Path::new(bundled_path), bundled_id, InstrumentKind::Sampler.label(), &[], &None, true);
        }

        let Some(track) = self.tracks.get(idx) else { return };
        if !track.track.instrument_load_sample(buffer) {
            self.status_message = Some(format!("{} can't load samples — drop a WAV on an empty track or the + slot instead.", track.name));
            self.select_track(idx);
            return;
        }

        if let Some(InstrumentSlot::Clap(handle)) = self.tracks.get(idx).map(|c| &c.slot) {
            *handle.sample_path.lock().unwrap() = Some(path.to_path_buf());
        }

        // Renaming after a successful load (not before) means a rejected
        // drop onto an incompatible instrument above never touches the
        // track's name.
        let base_name = sample_display_name(path);
        let new_name = self.unique_name_excluding(&base_name, Some(idx));
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = new_name;
        }

        self.select_track(idx);
        self.status_message = None;
    }

    /// Loads the CLAP plugin at `plugin_path`/`plugin_id` into track
    /// `idx`'s instrument slot, applies `params` by name, and (if
    /// `sample_path` is set) loads that `.wav` into it via `clap.state` —
    /// the one place that actually instantiates a plugin and installs it
    /// on a track, shared by the "+Add"/"Change Instrument" menus
    /// (empty `params`, no `sample_path`), project-open, and undo/redo
    /// restore (both of which have real `params`/`sample_path` to
    /// reapply). A failure surfaces as the usual status message and
    /// leaves the track's previous slot untouched.
    /// `force_instrument_kind`: whether loading this plugin should also
    /// stamp the track as `TrackKind::Instrument` — true for every
    /// ordinary case (dropping/picking a real instrument plugin onto a
    /// track, repurposing a Bus/Sample track along the way), but `false`
    /// for the one case that isn't repurposing anything: a `TrackKind::
    /// Sample` track's own hidden Sampler instance (see
    /// `SlimphonyApp::add_track`'s Sample branch and `change_instrument`'s),
    /// which must stay a Sample track despite genuinely hosting a Clap
    /// instrument under the hood.
    #[allow(clippy::too_many_arguments)]
    fn load_clap_instrument_onto_track(&mut self, idx: usize, plugin_path: &Path, plugin_id: &str, display_name: &str, params: &[(String, f32)], sample_path: &Option<PathBuf>, force_instrument_kind: bool) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let info = clap_host::ClapPluginInfo {
            path: plugin_path.to_path_buf(),
            plugin_id: plugin_id.to_string(),
            name: display_name.to_string(),
            vendor: "Slimphony".to_string(),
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
                if let Some(track) = self.tracks.get_mut(idx) {
                    // Whatever instrument used to live here (if any) is
                    // about to be dropped by `set_instrument` below.
                    // Left to its own `Drop` safety net, that tears the
                    // plugin's own GUI down (`gui_destroy`, if it had
                    // one open) *after* `embedded_gui` (our own
                    // companion window wrapping it) below — backwards:
                    // a plugin with a real embedded native GUI (Vital,
                    // say) reparents its own window as a *child* of our
                    // companion window (`gui_embed`/`set_parent`), and
                    // X11 destroys a window's children right along with
                    // it. Destroying our companion window first quietly
                    // invalidates the plugin's own child window out from
                    // under it *before* it ever gets a chance to clean
                    // up after itself the normal way — the plugin's own
                    // subsequent X11 calls on that now-dead window then
                    // draw a `BadWindow` protocol error, which crashed
                    // the whole process outright (Vital swapped for
                    // TriWave/Sampler, `winit`'s own next window-title
                    // update the one to actually trip over it). Calling
                    // `gui_destroy` explicitly here — before touching
                    // `embedded_gui` at all — lets the *plugin* unparent/
                    // tear down its own window on its own terms first;
                    // the Drop safety net below still fires afterward,
                    // now just a guaranteed no-op (`gui_destroy` itself
                    // already guards `!gui_created`).
                    track.track.with_clap_gui_mut(|gui| gui.gui_destroy());
                    // ...*then* our own companion window (wrapping the
                    // GUI just destroyed above) — nothing above ever
                    // clears it when the instrument being replaced is
                    // the reason it's going away, only when the editor
                    // itself is closed first. Left stale, the new
                    // instrument's own first-ever embed would wrongly
                    // skip straight to reusing it instead of creating
                    // its own from scratch.
                    if track.embedded_gui.is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    track.embedded_gui = None;
                    track.gui_hidden_since = None;
                    track.track.set_instrument(Some(instrument));
                    track.slot = InstrumentSlot::Clap(handle);
                    // Loading a real instrument here means this track
                    // is no longer deliberately empty, wherever the call
                    // came from (add, "Change Instrument", a WAV/plugin
                    // drop) — same rule uniformly instead of every
                    // caller having to remember to clear it themselves.
                    // Skipped for a Sample track's own hidden Sampler —
                    // see `force_instrument_kind`'s own doc comment; that
                    // one is internal plumbing the user never asked to
                    // see, so it also shouldn't pop its editor open.
                    if force_instrument_kind {
                        track.kind = TrackKind::Instrument;
                    }
                }
                // Opening the editor right away — rather than requiring
                // a separate click after the drop — is the user's own
                // explicit call: they just picked this instrument, so
                // its editor is almost certainly what they want to see
                // next. Skipped for the same `force_instrument_kind ==
                // false` case as the `TrackKind::Instrument` line above
                // (a Sample track's own hidden Sampler, internal
                // plumbing the user never asked to see) — and for the
                // bundled Sampler specifically, even when it *is* the
                // track's own real instrument: dropping a sample (onto
                // an empty track, a fresh + slot, or an already-loaded
                // Sampler) is about placing a sound, not tweaking the
                // Sampler's own knobs, so there's nothing there the
                // user needs to see right away.
                if force_instrument_kind && plugin_id != BUNDLED_SAMPLER_ID {
                    self.open_editor_exclusively(idx);
                }
            }
            Err(e) => self.status_message = Some(format!("Failed to load {display_name}: {e}")),
        }
    }

    /// Same role as `load_clap_instrument_onto_track`, for a discovered
    /// VST3 instrument class (`vst3_host::instantiate_instrument`) — no
    /// `sample_path`/`clap.state` counterpart (see `Vst3InstrumentHandle`
    /// 's own doc comment), so this is a shorter, VST3-only parallel
    /// rather than a generalization of the CLAP version: same "two
    /// separate implementations" shape `vst3_host.rs`'s own `instantiate`
    /// /`instantiate_instrument` split already uses, for the same reason.
    /// Still tears down any *previous* CLAP instrument's own embedded GUI
    /// first (`with_clap_gui_mut`/`embedded_gui`) — see that block's own
    /// comment in `load_clap_instrument_onto_track` for why the ordering
    /// matters; a harmless no-op when there wasn't one.
    fn load_vst3_instrument_onto_track(&mut self, idx: usize, so_path: &Path, class_id: [u8; 16], display_name: &str, params: &[(String, f32)]) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        let info = vst3_host::Vst3PluginInfo { so_path: so_path.to_path_buf(), class_id, name: display_name.to_string(), is_instrument: true };
        match vst3_host::instantiate_instrument(&info, sample_rate, effects::MAX_BLOCK_FRAMES) {
            Ok((instrument, controls)) => {
                for (name, value) in params {
                    if let Some(control) = controls.iter().find(|c| &c.name == name) {
                        control.value.set(*value);
                    }
                }
                let handle = Arc::new(Vst3InstrumentHandle { so_path: so_path.to_path_buf(), class_id, display_name: display_name.to_string(), controls });
                if let Some(track) = self.tracks.get_mut(idx) {
                    track.track.with_clap_gui_mut(|gui| gui.gui_destroy());
                    if track.embedded_gui.is_some() {
                        self.any_gui_destroyed_at = Some(self.ui_time);
                    }
                    track.embedded_gui = None;
                    track.gui_hidden_since = None;
                    track.track.set_instrument(Some(instrument));
                    track.slot = InstrumentSlot::Vst3(handle);
                    track.kind = TrackKind::Instrument;
                }
                self.open_editor_exclusively(idx);
            }
            Err(e) => self.status_message = Some(format!("Failed to load {display_name}: {e}")),
        }
    }

    /// Opens `idx`'s instrument editor and closes every other track's
    /// own (soft-closed via `hide_editor`, not destroyed — see its own
    /// doc comment) — this app's "only one instrument editor open at a
    /// time" rule, pulled out so a freshly loaded instrument opening
    /// its own editor (see `load_clap_instrument_onto_track`) follows
    /// the exact same rule as a manual click already does (see
    /// `ui/tracks.rs`'s `open_and_focus` handling).
    fn open_editor_exclusively(&mut self, idx: usize) {
        let now = self.ui_time;
        for (j, track) in self.tracks.iter_mut().enumerate() {
            if j == idx {
                track.show_editor = true;
            } else if track.show_editor {
                track.hide_editor(now);
            }
        }
        // Opening an instrument editor ("opens a synth") is one of the
        // user's own explicit examples of leaving the Tracks pane —
        // unload whatever clip was in the cursor. See `loaded_clip`.
        self.loaded_clip = None;
    }

    /// Loads `plugin` for real and appends it to `chain` (a track's or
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
            AnyPluginInfo::Vst3(info) => vst3_host::instantiate(info, sample_rate, effects::MAX_BLOCK_FRAMES),
        };
        match result {
            Ok((processor, controls)) => {
                let source = match plugin {
                    AnyPluginInfo::Ladspa(info) => effects::EffectSource::Ladspa { path: info.path.clone(), index: info.index },
                    AnyPluginInfo::Clap(info) => effects::EffectSource::Clap { path: info.path.clone(), plugin_id: info.plugin_id.clone() },
                    AnyPluginInfo::Vst3(info) => effects::EffectSource::Vst3 { so_path: info.so_path.clone(), class_id: info.class_id },
                };
                // The Parametric EQ's own dedicated panel overlays a
                // spectrum analyzer on its response graph, and each
                // Dynamics plugin's own dedicated panel overlays a dim
                // "original" + accent-color "gain-reduced" waveform pair
                // (`plans/O.Dynamics.md` section 2's own "waveform-with-
                // processing overlay") plus, for the Limiter, a LUFS
                // reading computed from the tapped *post* audio (see that
                // section's own reuse note on `metering::KWeighting`) —
                // every other slot (LADSPA, third-party CLAP, no
                // dedicated panel) has nothing to draw one on, so skip
                // the (cheap but non-zero) tap for those.
                let wants_spectrum_tap = matches!(source.plugin_id(), Some(BUNDLED_PARAMETRIC_EQ_ID | BUNDLED_GATE_ID | BUNDLED_COMPRESSOR_ID | BUNDLED_LIMITER_ID | BUNDLED_WUMMSGEBER_ID | BUNDLED_SATURATION_ID));
                let spectrum_tap = if wants_spectrum_tap { Some(effects::SpectrumTap::new()) } else { None };
                slots.push(effects::EffectSlot::new(Self::strip_slimphony_prefix(plugin.name()).to_string(), source, controls, processor, spectrum_tap));
            }
            Err(e) => {
                drop(slots);
                self.status_message = Some(format!("Failed to load {}: {e}", plugin.name()));
            }
        }
    }

    /// Same as `add_effect_to_chain`, but resolves "the chain" itself from
    /// current selection (Master if selected, else the selected track)
    /// — used by a plain click on an Effects-tab row, where (unlike a
    /// drag-and-drop onto a specific chain widget) there's no chain
    /// already at hand.
    fn add_effect_to_current_chain(&mut self, plugin: &AnyPluginInfo) {
        if self.master_selected {
            match self.audio.as_ref().map(|a| a.master_effects.clone()) {
                Some(chain) => self.add_effect_to_chain(&chain, plugin),
                None => self.status_message = Some("No audio device — effects unavailable.".to_string()),
            }
        } else if let Some(track) = self.selected_track.and_then(|i| self.tracks.get(i)).map(|c| c.track.clone()) {
            self.add_effect_to_chain(&track.effects, plugin);
        } else {
            self.status_message = Some("Select a track or Master first.".to_string());
        }
    }

    /// Reconstructs one effect-chain slot from a saved project
    /// (`project::EffectSlotData`) — same "construct a synthetic info
    /// struct with only the fields `instantiate` actually reads,
    /// matching exactly what was saved" approach `load_clap_instrument_
    /// onto_track` already uses for instruments, reused here via
    /// `add_effect_to_chain` so both paths share the same MAX_CHAIN_LEN
    /// guard, EQ spectrum-tap opt-in, and `EffectSource` tagging rather
    /// than a second, parallel loading path. A plugin that's since been
    /// moved/uninstalled fails the same way it would from the Effects
    /// tab (a status message, chain left as-is) rather than aborting
    /// the whole project load.
    fn load_effect_onto_chain(&mut self, chain: &effects::EffectChain, data: &project::EffectSlotData) -> Option<Arc<effects::EffectSlot>> {
        let plugin = match data {
            project::EffectSlotData::Ladspa { plugin_path, index, display_name, .. } => AnyPluginInfo::Ladspa(Arc::new(ladspa::LadspaPluginInfo {
                path: PathBuf::from(plugin_path),
                index: *index,
                name: display_name.clone(),
                maker: String::new(),
                audio_in_count: 0,
                audio_out_count: 0,
                control_count: 0,
            })),
            project::EffectSlotData::Clap { plugin_path, plugin_id, display_name, .. } => AnyPluginInfo::Clap(Arc::new(clap_host::ClapPluginInfo {
                path: PathBuf::from(plugin_path),
                plugin_id: plugin_id.clone(),
                name: display_name.clone(),
                vendor: "Slimphony".to_string(),
                is_instrument: false,
            })),
            project::EffectSlotData::Vst3 { so_path, class_id, display_name, .. } => {
                AnyPluginInfo::Vst3(Arc::new(vst3_host::Vst3PluginInfo { so_path: PathBuf::from(so_path), class_id: *class_id, name: display_name.clone(), is_instrument: false }))
            }
        };
        self.add_effect_to_chain(chain, &plugin);
        let (params, bypassed) = match data {
            project::EffectSlotData::Ladspa { params, bypassed, .. } | project::EffectSlotData::Clap { params, bypassed, .. } | project::EffectSlotData::Vst3 { params, bypassed, .. } => (params, *bypassed),
        };
        let slot = chain.slots.lock().unwrap().last().cloned();
        if let Some(slot) = &slot {
            for (name, value) in params {
                if let Some(control) = slot.controls.iter().find(|c| &c.name == name) {
                    control.value.set(*value);
                }
            }
            slot.bypassed.store(bypassed, std::sync::atomic::Ordering::Relaxed);
        }
        slot
    }

    /// Creates a new track with `kind`'s bundled instrument loaded,
    /// named after it (see `unique_instrument_name`), and selects it.
    /// This is the only way tracks come into being from the UI.
    fn add_track(&mut self, kind: InstrumentKind) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.track_name());
        let idx = self.add_track_with_name(name);
        if kind == InstrumentKind::Bus {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Bus;
            }
        } else if kind == InstrumentKind::Sample {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Sample;
            }
            // A Sample track's own hidden Sampler — see `SampleClipInstance`'s
            // own doc comment and `force_instrument_kind`'s. Loaded up
            // front (not lazily on first clip drop) so a freshly-created
            // Sample track is always immediately ready to play whatever
            // gets placed on it.
            let (sampler_path, sampler_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(idx, Path::new(sampler_path), sampler_id, InstrumentKind::Sampler.label(), &[], &None, false);
        } else {
            let (path, id) = kind.bundled_path_and_id();
            self.load_clap_instrument_onto_track(idx, Path::new(path), id, kind.label(), &[], &None, true);
        }
        self.select_track(idx);
        idx
    }

    /// Creates a bare Instrument track with no plugin loaded, named
    /// literally "(empty)" — not run through `unique_instrument_name`,
    /// since it isn't standing in for any real instrument's identity the
    /// way an auto-generated "Vital 2" would be. Used by the add-track
    /// slot's "Add instrument track" option; the user then picks a
    /// specific plugin from the new track's own name button, which opens
    /// the instrument list one level deeper (see the name-click handling
    /// in `ui/tracks.rs`).
    fn add_empty_instrument_track(&mut self) -> usize {
        self.push_app_undo();
        let idx = self.add_track_with_name("(empty)".to_string());
        self.select_track(idx);
        idx
    }

    /// Creates a new `TrackKind::Automation` track — the "+ Add" slot's
    /// "Automation" option. Built on the same `add_track_with_name` every
    /// other kind uses, just switching `kind` afterward and skipping any
    /// instrument load, the same shape `add_track`'s own `Bus`/`Sample`
    /// branches already use.
    fn add_automation_track(&mut self) -> usize {
        self.push_app_undo();
        let name = self.unique_instrument_name("Automation");
        let idx = self.add_track_with_name(name);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.kind = TrackKind::Automation;
        }
        self.select_track(idx);
        idx
    }

    /// Creates a new, empty track named exactly `name` (no auto-
    /// uniquifying) and returns its index — the low-level piece
    /// `add_track`, project-open, and undo/redo restore all build on,
    /// loading a real instrument into it (or not) as a separate step.
    fn add_track_with_name(&mut self, name: String) -> usize {
        let idx = self.tracks.len();
        let id = self.next_track_id;
        self.next_track_id += 1;
        let track = match &self.audio {
            Some(engine) => engine.add_track(id),
            None => audio::TrackHandle::new(id),
        };
        self.tracks.push(Track::new(&name, track, id));
        idx
    }

    /// Swaps a track's instrument and renames it to match the new one
    /// (an old custom name likely doesn't make sense for a different
    /// module) — used by the right-click "Change Instrument" menu.
    fn change_instrument(&mut self, idx: usize, kind: InstrumentKind) {
        self.push_app_undo();
        let name = self.unique_instrument_name(kind.track_name());
        if kind == InstrumentKind::Bus {
            // A bus holds no generator at all — clear whatever instrument
            // was there rather than leaving it running silently underneath
            // the new label.
            if let Some(track) = self.tracks.get_mut(idx) {
                track.track.set_instrument(None);
                track.slot = InstrumentSlot::Empty;
                track.kind = TrackKind::Bus;
                track.name = name;
            }
            return;
        }
        if kind == InstrumentKind::Sample {
            if let Some(track) = self.tracks.get_mut(idx) {
                track.kind = TrackKind::Sample;
            }
            // See `add_track`'s own Sample branch — every Sample track
            // gets its own hidden Sampler, whatever instrument (if any)
            // used to be here. Clearing first isn't needed: `load_clap_
            // instrument_onto_track` already replaces `track.slot`
            // wholesale, dropping the old instrument along with it.
            let (sampler_path, sampler_id) = InstrumentKind::Sampler.bundled_path_and_id();
            self.load_clap_instrument_onto_track(idx, Path::new(sampler_path), sampler_id, InstrumentKind::Sampler.label(), &[], &None, false);
            if let Some(track) = self.tracks.get_mut(idx) {
                track.name = name;
            }
            return;
        }
        let (path, id) = kind.bundled_path_and_id();
        self.load_clap_instrument_onto_track(idx, Path::new(path), id, kind.label(), &[], &None, true);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Same as `add_track`, but for a CLAP instrument plugin discovered
    /// on disk (the Insts tab) rather than one of the two bundled kinds —
    /// used by drag-onto-the-+-slot and click-to-add for those rows.
    fn add_track_with_clap_plugin(&mut self, plugin_path: &Path, plugin_id: &str, display_name: &str) -> usize {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        self.load_clap_instrument_onto_track(idx, plugin_path, plugin_id, display_name, &[], &None, true);
        self.select_track(idx);
        idx
    }

    /// Same as `change_instrument`, but for a discovered CLAP instrument
    /// plugin rather than one of the two bundled kinds.
    fn change_instrument_to_clap_plugin(&mut self, idx: usize, plugin_path: &Path, plugin_id: &str, display_name: &str) {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        self.load_clap_instrument_onto_track(idx, plugin_path, plugin_id, display_name, &[], &None, true);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Same as `add_track_with_clap_plugin`, for a discovered VST3
    /// instrument class.
    fn add_track_with_vst3_plugin(&mut self, so_path: &Path, class_id: [u8; 16], display_name: &str) -> usize {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        let idx = self.add_track_with_name(name);
        self.load_vst3_instrument_onto_track(idx, so_path, class_id, display_name, &[]);
        self.select_track(idx);
        idx
    }

    /// Same as `change_instrument_to_clap_plugin`, for a discovered VST3
    /// instrument class.
    fn change_instrument_to_vst3_plugin(&mut self, idx: usize, so_path: &Path, class_id: [u8; 16], display_name: &str) {
        self.push_app_undo();
        let display_name = Self::strip_slimphony_prefix(display_name);
        let name = self.unique_instrument_name(display_name);
        self.load_vst3_instrument_onto_track(idx, so_path, class_id, display_name, &[]);
        if let Some(track) = self.tracks.get_mut(idx) {
            track.name = name;
        }
    }

    /// Captures every track's current structural state (not knob values
    /// alone — the whole instrument slot and MIDI clip list) into a
    /// restorable snapshot.
    fn snapshot_tracks(&self) -> AppSnapshot {
        AppSnapshot {
            tracks: self
                .tracks
                .iter()
                .map(|c| TrackSnap {
                    id: c.id,
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.track.output_gain(),
                    pan: c.track.pan(),
                    muted: c.muted,
                    solo: c.solo,
                    kind: c.kind,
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
                        InstrumentSlot::Vst3(handle) => SlotSnap::Vst3 {
                            so_path: handle.so_path.clone(),
                            class_id: handle.class_id,
                            display_name: handle.display_name.clone(),
                            params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                        },
                    },
                    midi_instances: c.midi_instances.clone(),
                    sample_instances: c.sample_instances.clone(),
                    automation_target: c.automation_target,
                    automation_instances: c.automation_instances.clone(),
                })
                .collect(),
            midi_library: self.midi_library.clone(),
            sample_library: self.sample_library.clone(),
            automation_library: self.automation_library.clone(),
        }
    }

    /// Pushes the current state onto the undo stack (capped) and clears
    /// the redo stack — call right before any structural mutation a
    /// misclick could plausibly need undoing.
    fn push_app_undo(&mut self) {
        self.app_undo_stack.push(self.snapshot_tracks());
        if self.app_undo_stack.len() > 50 {
            self.app_undo_stack.remove(0);
        }
        self.app_redo_stack.clear();
    }

    /// Pops whatever `push_app_undo` most recently pushed — the "push
    /// then pop if it turned out to be a no-op" pattern already used at
    /// several call sites in this file, given its own name here for a
    /// new caller: `ui/effects_ui.rs`'s `clap.undo` wiring, when a
    /// hosted plugin's own `begin_change` (which this host answers by
    /// pushing a snapshot up front — see that module's own doc comment)
    /// is followed by `cancel_change` instead of `change_made`, meaning
    /// nothing actually happened.
    fn cancel_pending_undo(&mut self) {
        self.app_undo_stack.pop();
    }

    /// Tears down every current track (unregistering its track from the
    /// audio engine) and rebuilds the track list from `snapshot` — used
    /// by both undo and redo, which differ only in which stack the
    /// pre-restore state gets pushed onto.
    fn restore_snapshot(&mut self, snapshot: AppSnapshot) {
        if let Some(audio) = &self.audio {
            for track in &self.tracks {
                audio.remove_track(&track.track);
            }
        }
        self.tracks.clear();
        self.selected_track = None;
        self.master_selected = false;

        let mut max_id = self.next_track_id;
        for cs in snapshot.tracks {
            max_id = max_id.max(cs.id + 1);
            let track = match &self.audio {
                Some(engine) => engine.add_track(cs.id),
                None => audio::TrackHandle::new(cs.id),
            };
            let mut track = Track::new(&cs.name, track, cs.id);
            track.input_volume = cs.input_volume;
            track.track.set_output_gain(cs.output_volume);
            track.track.set_pan(cs.pan);
            track.muted = cs.muted;
            track.solo = cs.solo;
            track.kind = cs.kind;
            track.route_targets = cs.route_targets;
            track.midi_instances = cs.midi_instances;
            track.sample_instances = cs.sample_instances;
            track.automation_target = cs.automation_target;
            track.automation_instances = cs.automation_instances;
            self.tracks.push(track);
            let idx = self.tracks.len() - 1;

            match cs.slot {
                SlotSnap::Empty => {}
                SlotSnap::Clap { plugin_path, plugin_id, display_name, params, sample_path } => {
                    self.load_clap_instrument_onto_track(idx, &plugin_path, &plugin_id, &display_name, &params, &sample_path, cs.kind != TrackKind::Sample);
                }
                SlotSnap::Vst3 { so_path, class_id, display_name, params } => {
                    self.load_vst3_instrument_onto_track(idx, &so_path, class_id, &display_name, &params);
                }
            }
        }
        self.next_track_id = max_id;

        let mut max_instance_id = self.next_midi_instance_id;
        for track in &self.tracks {
            for inst in &track.midi_instances {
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

        let mut max_sample_instance_id = self.next_sample_instance_id;
        for track in &self.tracks {
            for inst in &track.sample_instances {
                max_sample_instance_id = max_sample_instance_id.max(inst.id + 1);
            }
        }
        self.next_sample_instance_id = max_sample_instance_id;

        let mut max_sample_clip_id = self.next_sample_clip_id;
        for clip in &snapshot.sample_library {
            max_sample_clip_id = max_sample_clip_id.max(clip.id + 1);
        }
        self.next_sample_clip_id = max_sample_clip_id;
        self.sample_library = snapshot.sample_library;

        let mut max_automation_instance_id = self.next_automation_instance_id;
        for track in &self.tracks {
            for inst in &track.automation_instances {
                max_automation_instance_id = max_automation_instance_id.max(inst.id + 1);
            }
        }
        self.next_automation_instance_id = max_automation_instance_id;

        let mut max_automation_clip_id = self.next_automation_clip_id;
        for clip in &snapshot.automation_library {
            max_automation_clip_id = max_automation_clip_id.max(clip.id + 1);
        }
        self.next_automation_clip_id = max_automation_clip_id;
        self.automation_library = snapshot.automation_library;
        // `daw_muted` isn't itself part of `TrackSnap` — every track was
        // just rebuilt fresh above with `solo` restored, so it needs
        // recomputing from that rather than defaulting to `false` (which
        // would silently un-daw-mute everything on an undo/redo that
        // crosses a Solo toggle).
        self.recompute_daw_mutes();
    }

    fn undo(&mut self) {
        if let Some(snapshot) = self.app_undo_stack.pop() {
            let current = self.snapshot_tracks();
            self.app_redo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_track_removal = None;
            self.status_message = Some("Undo".to_string());
        }
    }

    fn redo(&mut self) {
        if let Some(snapshot) = self.app_redo_stack.pop() {
            let current = self.snapshot_tracks();
            self.app_undo_stack.push(current);
            self.restore_snapshot(snapshot);
            self.pending_track_removal = None;
            self.status_message = Some("Redo".to_string());
        }
    }

    /// Removes a track entirely — both its instrument and its audio
    /// track — used by the right-click "Remove Instrument and Track" menu.
    ///
    /// If that track's own instrument editor window is currently open,
    /// the removal is deferred by one frame (see `pending_track_removal`,
    /// processed at the top of `update`): this frame just closes the
    /// editor (`Track::close_editor`), which lets its OS viewport tear
    /// down on its own, uneventful "no longer requested" pass while the
    /// `Track` — and the live `track.name` its window title is
    /// rebuilt from every frame in `draw_instrument_windows` — is still
    /// intact. Only once that's resolved does the track struct itself,
    /// and the viewport id tied to it, actually disappear. Removing both
    /// in the same tick was observed to trigger a `BadWindow` panic deep
    /// in `winit`'s X11 backend (a viewport command queued against that
    /// window replayed after it was already destroyed) — see
    /// `ClaudeMakesMusic.md`, "Session 2" for the original repro.
    fn remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        self.push_app_undo();
        if self.tracks[idx].show_editor {
            self.tracks[idx].close_editor();
            self.any_gui_destroyed_at = Some(self.ui_time);
            self.pending_track_removal = Some(self.tracks[idx].id);
            self.status_message = Some("Removing instrument…".to_string());
            return;
        }
        self.finish_remove_track(idx);
    }

    /// The actual track/track teardown — see `remove_track` for why
    /// this can run either immediately or one frame later.
    fn finish_remove_track(&mut self, idx: usize) {
        if idx >= self.tracks.len() {
            return;
        }
        let mut track = self.tracks.remove(idx);
        // `remove_track` only routes through `close_editor` (which tears
        // down the plugin's native GUI via `gui_destroy` before dropping
        // our own companion window) when the editor is *open*
        // (`show_editor`) at the moment of removal. A track whose editor
        // was merely hidden (`hide_editor` — the common case: closing
        // the wrapper window, or just switching focus away, leaves
        // `embedded_gui` alive on purpose, see `hide_editor`'s own doc
        // comment) skipped that path entirely and reached here with a
        // live, un-torn-down `embedded_gui` still attached — dropping
        // `track` below would then destroy our companion window
        // directly (`EmbeddedPluginGui::drop`) with the plugin never
        // told its GUI was going away, the exact ordering mismatch that
        // produces a `BadWindow` X11 crash. `close_editor` is a no-op if
        // there's nothing embedded, so calling it unconditionally here
        // is always safe.
        track.close_editor();
        if let Some(audio) = &self.audio {
            audio.remove_track(&track.track);
        }
        // Anything routed into the deleted track drops that one entry
        // (any other destinations it also had stay untouched) rather than
        // pointing at a track that no longer exists — the per-frame
        // sync below would otherwise just never find it and silently
        // drop that audio instead. Deliberately does *not* fall back to
        // Master when that leaves a track with nowhere at all to go: a
        // track routed only into a Bus that just got deleted (or into
        // any other track that just got deleted) ends up silent, same
        // as `clear_incoming_connections`'s own "removing a connection
        // must never create a different one" rule — the user has to
        // deliberately route it somewhere again, not have this deletion
        // guess Master on their behalf.
        for other in &mut self.tracks {
            other.route_targets.retain(|e| e.target != RouteTarget::Track(track.id));
        }
        // Any effect slot's own sidechain tap (`plans/P.Sidechain.md`)
        // pointed at the deleted track also gets cleared — same "leave
        // it disconnected, don't silently reroute" rule as the route-
        // targets cleanup just above. Unlike a route, there's no
        // visible cable in the main window to notice this by, so each
        // cleared slot also flags itself (`sidechain_source_cleared`)
        // for the Routing tab's own ⚠ badge and gets a status-bar
        // message, rather than clearing silently.
        let mut cleared_sidechain_names: Vec<String> = Vec::new();
        for other in &self.tracks {
            for slot in other.track.effects.slots.lock().unwrap().iter() {
                if slot.sidechain_source() == Some(track.id) {
                    slot.sidechain_source.store(effects::NO_SIDECHAIN_SOURCE, std::sync::atomic::Ordering::Relaxed);
                    slot.sidechain_source_cleared.store(true, std::sync::atomic::Ordering::Relaxed);
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
            }
        }
        if let Some(audio) = &self.audio {
            for slot in audio.master_effects.slots.lock().unwrap().iter() {
                if slot.sidechain_source() == Some(track.id) {
                    slot.sidechain_source.store(effects::NO_SIDECHAIN_SOURCE, std::sync::atomic::Ordering::Relaxed);
                    slot.sidechain_source_cleared.store(true, std::sync::atomic::Ordering::Relaxed);
                    cleared_sidechain_names.push(slot.display_name.clone());
                }
            }
        }
        for name in cleared_sidechain_names {
            self.status_message = Some(format!("Sidechain source for '{name}' was disconnected (its track was deleted)."));
        }
        // Any automation track bound to this one's volume/pan/plugin
        // params goes back to "unbound" rather than pointing at a track
        // that no longer exists — per the plan's own explicit edge case
        // ("Plugin swapped out on a track that has automation pointing
        // at one of its parameters") — the clip placements themselves
        // are left untouched so re-connecting later doesn't lose them.
        for auto_track in self.tracks.iter_mut().filter(|t| t.kind == TrackKind::Automation) {
            let bound_to_this_track =
                matches!(auto_track.automation_target, Some(parameters::ParameterId::TrackVolume(id) | parameters::ParameterId::TrackPan(id) | parameters::ParameterId::PluginParam(id, _)) if id == track.id);
            if bound_to_this_track {
                auto_track.automation_target = None;
            }
        }
        match self.selected_track {
            Some(sel) if sel == idx => self.selected_track = None,
            Some(sel) if sel > idx => self.selected_track = Some(sel - 1),
            _ => {}
        }
    }

    /// A Bus track's own "Clear incoming connections" context-menu
    /// action: unbinds every *other* track currently routed into
    /// `track_id`, full stop — deliberately does *not* fall back to
    /// routing those tracks to Master the way `finish_remove_track` does
    /// when a track disappears entirely. Removing a connection here must
    /// never create a different one in the same action: a track left
    /// with nowhere to go afterward is just silent until the user
    /// deliberately routes it somewhere else, which is the whole point
    /// of asking to clear connections in the first place.
    fn clear_incoming_connections(&mut self, track_id: u64) {
        self.push_app_undo();
        for other in &mut self.tracks {
            other.route_targets.retain(|e| e.target != RouteTarget::Track(track_id));
        }
    }

    /// Winds down every loaded instrument in three distinct, paced
    /// phases — stop making sound, stop running, terminate — rather than
    /// letting every plugin instance tear itself down back-to-back in
    /// the very same instant, which is what ordinary `Drop` (dropping
    /// `self.tracks` all at once, as part of the app itself going
    /// away) would otherwise do. Called from `on_exit`, before that
    /// happens.
    ///
    /// Prompted by a hard system freeze (GPU driver wedged, needed a
    /// reboot) traced to a segfault inside a "Render Thread" — almost
    /// certainly Vital's own internal GUI-rendering thread, not
    /// anything in this crate — at the moment ten-ish open Vital
    /// instances were all closed by exiting the app at once. Auditing
    /// the actual shutdown *ordering* (`ClapInstrument`'s `Drop`, the
    /// `tracks`/`audio` field-drop order, `cpal::Stream::drop`'s own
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
        // track at once. Near-instant and low-risk regardless of
        // ordering (no GUI/thread/library teardown involved), so there's
        // no need to pace this part.
        for track in &self.tracks {
            track.track.reset_instrument();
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
        while let Some(mut track) = self.tracks.pop() {
            track.close_editor();
            // This track's own effect-chain editors too, before
            // `audio.remove_track` below drops the `TrackHandle` (and
            // its `EffectChain`) out from under them — same "explicit
            // destroy, not just an implicit one from something else's
            // drop" reasoning as `close_editor` right above. A hosted
            // effect's own native GUI is exactly as real a `clap.gui`
            // to close cleanly here as the track's own instrument.
            for slot in track.track.effects.slots.lock().unwrap().iter() {
                slot.close_editor();
            }
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
            drop(track);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Master's own effect chain isn't tied to any one track, so it
        // needs its own explicit pass — same one-at-a-time pacing as
        // the loop above, for the same reason (several native-GUI
        // teardowns landing in the very same instant is exactly the
        // race `any_gui_destroyed_at`'s own doc comment describes).
        if let Some(audio) = &self.audio {
            let slots: Vec<Arc<effects::EffectSlot>> = audio.master_effects.slots.lock().unwrap().clone();
            for slot in slots {
                slot.close_editor();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    /// The furthest beat any placed MIDI or sample clip instance
    /// reaches, across every track — `0.0` if the song is completely
    /// empty. Tracks themselves no longer have any fixed length cap;
    /// this is what both the playback loop (`song_length_bars`, via
    /// `AudioEngine::set_loop_length_beats`) and the Tracks pane's own
    /// scrollable range (`ui/tracks.rs`) size themselves off instead —
    /// the actual content, not a guessed-at constant.
    fn song_length_beats(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        self.tracks
            .iter()
            .flat_map(|track| {
                let midi_ends = track.midi_instances.iter().map(|inst| inst.start_beat + inst.effective_length(&self.midi_library, beats_per_bar));
                let sample_ends = track.sample_instances.iter().map(|inst| inst.start_beat + inst.length_beats);
                let automation_ends = track
                    .automation_instances
                    .iter()
                    .filter_map(|inst| self.automation_library.iter().find(|c| c.id == inst.clip_id).map(|c| inst.start_beat + c.length_beats));
                midi_ends.chain(sample_ends).chain(automation_ends)
            })
            .fold(0.0_f32, f32::max)
    }

    /// `song_length_beats`, rounded up to the next full bar and floored
    /// at `audio::TIMELINE_BARS` — a bar count, not a raw beat count,
    /// since the ruler/grid always wants to end exactly on a bar line,
    /// never mid-bar. Sizes the Tracks pane's scrollable range (which
    /// adds a few bars of overscroll room on top — see `ui/tracks.rs`,
    /// `ui/timeline.rs`'s `OVERSCROLL_BARS`), so there's still room to
    /// place something past the song's current end even when it's short.
    /// The playback loop point deliberately does *not* use this — see
    /// `loop_length_bars` — a floor that makes sense for "how much empty
    /// grid to show" would otherwise force even a 2-bar clip to sit
    /// through several bars of silence before looping back.
    fn song_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(audio::TIMELINE_BARS as f32)
    }

    /// Where the transport actually loops back to `0` — the real content
    /// length, rounded up to the end of the last bar anything is placed
    /// in, floored only at one bar (not `song_length_bars`'s
    /// `audio::TIMELINE_BARS`) so an entirely empty song still loops
    /// something rather than the sub-beat sliver `set_loop_length_beats`
    /// would otherwise clamp a literal `0.0` down to.
    fn loop_length_bars(&self) -> f32 {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let bars = (self.song_length_beats() / beats_per_bar).ceil();
        bars.max(1.0)
    }

    /// Recomputes every track's `Track::daw_muted` from scratch off the
    /// current set of soloed tracks (Master, not itself a `Track`, is
    /// never affected either way) — called after *any* track's own
    /// `solo` flag changes, rather than trying to patch just the
    /// affected tracks in place, since toggling solo off the last-soloed
    /// track needs every other track un-daw-muted again and there's no
    /// cheaper way to know "was that the last one" than just recounting.
    /// Soloing isn't exclusive: with two tracks soloed, both play and
    /// every other track is daw-muted, same as most DAWs' own Solo.
    fn recompute_daw_mutes(&mut self) {
        let any_solo = self.tracks.iter().any(|t| t.solo);
        for t in self.tracks.iter_mut() {
            t.daw_muted = any_solo && !t.solo;
        }
    }

    /// Checked once a frame from `update`: actually destroys any
    /// track's instrument GUI that's been merely *hidden* (via
    /// `Track::hide_editor`, not destroyed) for at least
    /// `GUI_DESTROY_AFTER_HIDDEN_SECS` — reclaiming its resources once
    /// it's been long enough that the user probably isn't coming right
    /// back to it, without paying the destroy-then-recreate crash risk
    /// `hide_editor` exists to avoid on every single close.
    ///
    /// Set to 5 minutes — long enough that a user briefly closing an
    /// editor to glance at another track almost never pays the
    /// destroy-then-recreate cost, while a genuinely long-abandoned
    /// editor still eventually gives its resources back.
    ///
    /// Destroys at most *one* track's editor per call — with several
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
        const GUI_DESTROY_AFTER_HIDDEN_SECS: f64 = 5.0 * 60.0;
        if let Some(track) = self.tracks.iter_mut().find(|c| c.gui_hidden_since.is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS)) {
            track.close_editor();
            self.any_gui_destroyed_at = Some(now);
            return;
        }
        // Same reclaim timer, extended to effect slots — a hosted
        // effect's own `clap.gui` (Surge XT's filters, say) is exactly
        // as real a native GUI to eventually reclaim as an
        // instrument's. Still at most one per call, same self-pacing
        // reasoning as above, now spanning both instrument and effect
        // editors combined rather than just the former.
        let is_overdue = |slot: &Arc<effects::EffectSlot>| slot.gui_hidden_since.lock().unwrap().is_some_and(|hidden_at| now - hidden_at >= GUI_DESTROY_AFTER_HIDDEN_SECS);
        // `try_lock`, not `effects.slots.lock().unwrap()` — this runs
        // every frame, for every track, on the same `Mutex` `EffectChain::
        // process` itself `try_lock()`s every audio block. A reclaim
        // timer measured in minutes doesn't care about a one-frame-late
        // check on contention, so there's no reason to risk blocking the
        // audio thread out of its own read here.
        for track in &self.tracks {
            let Ok(slots) = track.track.effects.slots.try_lock() else { continue };
            if let Some(slot) = slots.iter().find(|s| is_overdue(s)) {
                slot.close_editor();
                self.any_gui_destroyed_at = Some(now);
                return;
            }
        }
        if let Some(audio) = &self.audio {
            if let Ok(slots) = audio.master_effects.slots.try_lock() {
                if let Some(slot) = slots.iter().find(|s| is_overdue(s)) {
                    slot.close_editor();
                    self.any_gui_destroyed_at = Some(now);
                }
            }
        }
    }

    /// Refreshes every loaded plugin's cached `clap.latency` value —
    /// every track's instrument, every track's effect chain, and
    /// Master's — once per frame, from the main thread. This is the
    /// *only* place the real `clap.latency.get()` ever gets called; see
    /// `effects::Effect::refresh_latency_cache`'s own doc comment for
    /// why it can't be the audio thread's own PDC pass doing this
    /// instead (that's `latency_samples`, a plain cached read).
    ///
    /// `try_lock`, not a blocking `.lock()`, on every mutex here
    /// (instrument, each chain's own slot list, each slot's own
    /// processor) — this used to block, on the reasoning that "a brief
    /// hold here just means one block, at worst, skips that one slot."
    /// That reasoning held for this codebase's own fast Rust code, but
    /// not once a loaded plugin's own native `clap.gui`/`clap.timer-
    /// support` calls (driven from the very same main thread, in the
    /// very same frame — `ui/effects_ui.rs`'s `PluginGuiAccess`) can run
    /// for a real, third-party-controlled, unbounded duration: a
    /// blocking `.lock()` here, across *every* track and slot, widened
    /// the odds of colliding with the audio thread's own `try_lock()`
    /// on any of them — confirmed, not assumed, as a real source of
    /// audible stutter that got worse the more a hosted plugin's native
    /// GUI (Vital, say) had to do in response to mouse movement. A
    /// skipped refresh here is inaudible and self-heals next frame,
    /// same staleness this codebase already accepts everywhere else a
    /// GUI-side value is rebuilt from a `try_lock`'d read.
    fn refresh_latency_caches(&self) {
        for track in &self.tracks {
            track.track.refresh_instrument_latency_cache();
            if let Ok(slots) = track.track.effects.slots.try_lock() {
                for slot in slots.iter() {
                    if let Ok(processor) = slot.processor.try_lock() {
                        processor.refresh_latency_cache();
                    }
                }
            }
        }
        if let Some(audio) = &self.audio {
            if let Ok(slots) = audio.master_effects.slots.try_lock() {
                for slot in slots.iter() {
                    if let Ok(processor) = slot.processor.try_lock() {
                        processor.refresh_latency_cache();
                    }
                }
            }
        }
    }

    /// Moves the track at `from` to sit at `to` (dragged via the
    /// reorder handle) — a no-op for an out-of-range index or a drop back
    /// onto itself. Remaps `selected_track`/`renaming_track` through
    /// the move so either keeps pointing at the same track, not
    /// whatever now occupies its old index.
    ///
    /// Doesn't push an undo snapshot itself: the drag that calls this
    /// applies it live, once per row crossed, so undo-ing the *whole*
    /// drag as one step means the snapshot has to be taken once, up
    /// front, by the caller (see the reorder handle's `drag_started`) —
    /// not on every intermediate hop.
    fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() || to >= self.tracks.len() || from == to {
            return;
        }
        let track = self.tracks.remove(from);
        self.tracks.insert(to, track);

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
        if let Some(sel) = self.selected_track {
            self.selected_track = Some(remap(sel));
        }
        if let Some(r) = self.renaming_track {
            self.renaming_track = Some(remap(r));
        }
    }

    /// Initializes a fresh project at `dir` (must not already contain a
    /// `project.json`) and discards the current in-memory tracks —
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
            tracks: self
                .tracks
                .iter()
                .map(|c| TrackSnapshot {
                    name: c.name.clone(),
                    input_volume: c.input_volume,
                    output_volume: c.track.output_gain(),
                    pan: c.track.pan(),
                    muted: c.muted,
                    solo: c.solo,
                    midi_instances: c.midi_instances.iter().map(|inst| (inst.midi_id, inst.start_beat, inst.trim_start, inst.length)).collect(),
                    instrument: match &c.slot {
                        InstrumentSlot::Empty => InstrumentSnapshot::Empty,
                        InstrumentSlot::Clap(handle) => InstrumentSnapshot::Clap {
                            plugin_id: handle.plugin_id.clone(),
                            params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                            sample_path: handle.sample_path.lock().unwrap().as_ref().map(|p| p.display().to_string()),
                        },
                        InstrumentSlot::Vst3(handle) => {
                            InstrumentSnapshot::Vst3 { class_id: handle.class_id, params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect() }
                        }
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

        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.midi_library.clear();
        self.selected_track = None;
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

        for track in self.tracks.drain(..) {
            if let Some(audio) = &self.audio {
                audio.remove_track(&track.track);
            }
        }
        self.midi_library.clear();
        self.selected_track = None;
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
            let automation_lanes_data = mld.automation_lanes;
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
                    clip.automation_lanes = automation_lanes_data
                        .into_iter()
                        .map(|lane_data| {
                            let target = match lane_data.target {
                                project::MidiAutomationTargetData::Cc { number } => piano_roll::MidiAutomationTarget::Cc(number),
                                project::MidiAutomationTargetData::PitchBend => piano_roll::MidiAutomationTarget::PitchBend,
                                project::MidiAutomationTargetData::ModWheel => piano_roll::MidiAutomationTarget::ModWheel,
                            };
                            let instances = lane_data
                                .instances
                                .into_iter()
                                .map(|ad| {
                                    let id = self.next_automation_instance_id;
                                    self.next_automation_instance_id += 1;
                                    AutomationClipInstance { id, clip_id: ad.clip_id, start_beat: ad.start_beat }
                                })
                                .collect();
                            piano_roll::MidiAutomationLane { target, instances }
                        })
                        .collect();
                    self.midi_library.push(clip);
                }
                Err(e) => self.status_message = Some(format!("Failed to load {}: {e}", abs.display())),
            }
        }
        self.next_midi_clip_id = max_clip_id;

        let mut max_sample_clip_id = self.next_sample_clip_id;
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(44100);
        for sld in project_file.sample_library {
            max_sample_clip_id = max_sample_clip_id.max(sld.id + 1);
            let abs_path = dir.join(sld.path);
            // Not persisted in the project file (it's a derived cache,
            // not real project state — see its own doc comment), so a
            // reopened project recomputes it here, same one-time decode
            // `find_or_create_sample_clip` does when a sample is first
            // dropped.
            let waveform_peaks = audio::load_audio_file_resampled(&abs_path, sample_rate).map(|b| audio::compute_waveform_peaks(&b, audio::WAVEFORM_PEAK_POINTS)).unwrap_or_default();
            self.sample_library.push(SampleLibraryClip { id: sld.id, name: sld.name, path: abs_path, natural_length_beats: sld.natural_length_beats, waveform_peaks });
        }
        self.next_sample_clip_id = max_sample_clip_id;

        let mut max_automation_clip_id = self.next_automation_clip_id;
        for ald in project_file.automation_library {
            max_automation_clip_id = max_automation_clip_id.max(ald.id + 1);
            let points: Vec<automation::AutomationPoint> =
                ald.points.into_iter().map(|p| automation::AutomationPoint { id: p.id, time_beats: p.time_beats, value: p.value, tension: p.tension }).collect();
            let next_point_id = points.iter().map(|p| p.id + 1).max().unwrap_or(1);
            self.automation_library.push(automation::AutomationLibraryClip {
                id: ald.id,
                name: ald.name,
                points,
                length_beats: ald.length_beats,
                show_editor: false,
                next_point_id,
                needs_scroll_reset: true,
                visible_bars: 4.0,
                scroll_beats: 0.0,
            });
        }
        self.next_automation_clip_id = max_automation_clip_id;

        // `project::AutomationTargetData::TrackVolume`/`TrackPan` name
        // the target track by its position among `project_file.channels`
        // (see that type's own doc comment) — a *different* channel's
        // position may not have its `Track` created yet at the point a
        // given channel is loaded below (a target can point at a track
        // later in the file), so every `(owning track index, requested
        // target)` pair is only recorded here and resolved in one pass
        // once every channel below has been turned into a real `Track`.
        let mut pending_automation_targets: Vec<(usize, project::AutomationTargetData)> = Vec::new();
        // Same "resolve by position once every channel exists" reasoning
        // as `pending_automation_targets`, for a route's own destination
        // track.
        let mut pending_route_targets: Vec<(usize, Vec<project::RouteEdgeData>)> = Vec::new();
        // Same "resolve by position once every channel exists"
        // reasoning as the two above, for an effect slot's own
        // `sidechain_source` (`plans/P.Sidechain.md`) — the slot itself
        // (not an owning track index) is what gets resolved onto, since
        // an effect slot has no stable index of its own the way a
        // track does.
        let mut pending_sidechain_sources: Vec<(Arc<effects::EffectSlot>, usize)> = Vec::new();

        for cd in project_file.channels {
            let idx = self.add_track_with_name(cd.name);
            match cd.instrument {
                project::InstrumentData::Empty => {}
                project::InstrumentData::Clap { plugin_path, plugin_id, display_name, params, sample_path } => {
                    let params: Vec<(String, f32)> = params.into_iter().collect();
                    let sample_path_abs = sample_path.map(|rel| dir.join(rel));
                    self.load_clap_instrument_onto_track(idx, Path::new(&plugin_path), &plugin_id, &display_name, &params, &sample_path_abs, TrackKind::from_project_str(&cd.kind) != TrackKind::Sample);
                }
                project::InstrumentData::Vst3 { so_path, class_id, display_name, params } => {
                    self.load_vst3_instrument_onto_track(idx, Path::new(&so_path), class_id, &display_name, &params);
                }
            }
            let Some(track) = self.tracks.get_mut(idx) else { continue };
            track.input_volume = cd.input_volume;
            track.track.set_output_gain(cd.output_volume);
            track.track.set_pan(cd.pan);
            track.muted = cd.muted;
            track.solo = cd.solo;
            track.kind = TrackKind::from_project_str(&cd.kind);

            for mid in cd.midi_instances {
                let id = self.next_midi_instance_id;
                self.next_midi_instance_id += 1;
                track.midi_instances.push(MidiClipInstance { id, midi_id: mid.midi_id, start_beat: mid.start_beat, trim_start: mid.trim_start, length: mid.length });
            }
            for sd in cd.sample_instances {
                let id = self.next_sample_instance_id;
                self.next_sample_instance_id += 1;
                track.sample_instances.push(SampleClipInstance { id, sample_id: sd.sample_id, start_beat: sd.start_beat, trim_start: sd.trim_start, length_beats: sd.length_beats });
            }
            for ad in cd.automation_instances {
                let id = self.next_automation_instance_id;
                self.next_automation_instance_id += 1;
                track.automation_instances.push(AutomationClipInstance { id, clip_id: ad.clip_id, start_beat: ad.start_beat });
            }
            if let Some(target) = cd.automation_target {
                pending_automation_targets.push((idx, target));
            }
            pending_route_targets.push((idx, cd.route_targets));

            if let Some(handle) = self.tracks.get(idx).map(|t| t.track.clone()) {
                for effect_data in &cd.effects {
                    if let Some(slot) = self.load_effect_onto_chain(&handle.effects, effect_data) {
                        if let Some(channel_index) = effect_data.sidechain_source_channel_index() {
                            pending_sidechain_sources.push((slot, channel_index));
                        }
                    }
                }
            }
        }

        for (owner_idx, target) in pending_automation_targets {
            let resolved = match target {
                project::AutomationTargetData::TrackVolume { channel_index } => self.tracks.get(channel_index).map(|t| parameters::ParameterId::TrackVolume(t.id)),
                project::AutomationTargetData::TrackPan { channel_index } => self.tracks.get(channel_index).map(|t| parameters::ParameterId::TrackPan(t.id)),
            };
            if let Some(track) = self.tracks.get_mut(owner_idx) {
                track.automation_target = resolved;
            }
        }

        for (owner_idx, route_data) in pending_route_targets {
            let resolved: Vec<RouteEdge> = route_data
                .into_iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        project::RouteTargetData::Master => RouteTarget::Master,
                        project::RouteTargetData::Track { channel_index } => RouteTarget::Track(self.tracks.get(channel_index)?.id),
                    };
                    Some(RouteEdge { target, gain: edge.gain })
                })
                .collect();
            if let Some(track) = self.tracks.get_mut(owner_idx) {
                track.route_targets = resolved;
            }
        }

        if let Some(audio) = &self.audio {
            let master_effects = audio.master_effects.clone();
            for effect_data in &project_file.master_effects {
                // Master's own effect chain never offers the Routing tab
                // (`ui/effects_ui.rs` — see `master_effects.process`'s
                // own call site in `audio.rs` for why), so a project
                // that somehow carries a sidechain source here (hand-
                // edited, or saved by a future build that does support
                // it) just has nothing to resolve it onto — no pending
                // entry is pushed.
                self.load_effect_onto_chain(&master_effects, effect_data);
            }
        }

        for (slot, channel_index) in pending_sidechain_sources {
            if let Some(track) = self.tracks.get(channel_index) {
                slot.set_sidechain_source(Some(track.id));
            }
        }

        self.recompute_daw_mutes();
        self.project_dir = Some(dir);
        self.mark_saved();
        Ok(())
    }

    /// Writes the current state to `project_dir` (must already be set) as
    /// `project.json`, copying any referenced sample not already under
    /// `samples/` into it first, and writing a fresh `.mid` per track
    /// that has piano-roll notes — regenerated from current data every
    /// time rather than tracked as dirty/clean, so it's always correct.
    fn save_project(&mut self) -> Result<(), String> {
        let Some(dir) = self.project_dir.clone() else {
            return Err("No project folder selected yet.".to_string());
        };

        for track in &mut self.tracks {
            if let InstrumentSlot::Clap(handle) = &track.slot {
                let current = handle.sample_path.lock().unwrap().clone();
                if let Some(path) = current {
                    if !project::is_in_samples_dir(&dir, &path) {
                        let new_path = project::copy_into_samples(&dir, &path).map_err(|e| e.to_string())?;
                        *handle.sample_path.lock().unwrap() = Some(new_path);
                    }
                }
            }
        }
        // Sample-library entries live once, project-wide (not per-track,
        // per-instance — see `SampleLibraryClip`), so their own paths
        // only need copying in once here too.
        for clip in &mut self.sample_library {
            if !project::is_in_samples_dir(&dir, &clip.path) {
                clip.path = project::copy_into_samples(&dir, &clip.path).map_err(|e| e.to_string())?;
            }
        }

        let midi_dir = dir.join("midi");
        std::fs::create_dir_all(&midi_dir).map_err(|e| e.to_string())?;

        let mut midi_library_data = Vec::with_capacity(self.midi_library.len());
        // Every `.mid` filename this save actually (re)writes — swept
        // against what's already on disk below, so a renamed or deleted
        // clip's now-stale file doesn't linger forever (a `.mid` is
        // fully regenerated from `clip.notes` every save, unlike a WAV,
        // so there's nothing irreplaceable at risk in cleaning this up
        // automatically rather than needing a manual button).
        let mut kept_midi_paths = std::collections::HashSet::new();
        for clip in &self.midi_library {
            let file_name = format!("{}_{}.mid", sanitize_filename(&clip.name), clip.id);
            let path = midi_dir.join(&file_name);
            let smf_notes: Vec<midi_file::SmfNote> =
                clip.notes.iter().map(|n| midi_file::SmfNote { note: n.note, start_beat: n.start_beat, length_beats: n.length_beats, velocity: n.velocity }).collect();
            midi_file::write_smf(&path, &smf_notes, self.tempo_bpm, self.time_sig_num).map_err(|e| e.to_string())?;
            // Canonicalized *after* writing — the file must already
            // exist on disk for this to succeed, which a brand-new or
            // just-renamed clip's target filename isn't guaranteed to
            // before `write_smf` runs.
            kept_midi_paths.insert(path.canonicalize().unwrap_or_else(|_| path.clone()));
            let automation_lanes = clip
                .automation_lanes
                .iter()
                .map(|lane| project::MidiAutomationLaneData {
                    target: match lane.target {
                        piano_roll::MidiAutomationTarget::Cc(number) => project::MidiAutomationTargetData::Cc { number },
                        piano_roll::MidiAutomationTarget::PitchBend => project::MidiAutomationTargetData::PitchBend,
                        piano_roll::MidiAutomationTarget::ModWheel => project::MidiAutomationTargetData::ModWheel,
                    },
                    instances: lane.instances.iter().map(|inst| project::AutomationInstanceData { clip_id: inst.clip_id, start_beat: inst.start_beat }).collect(),
                })
                .collect();
            midi_library_data.push(project::MidiLibraryData { id: clip.id, name: clip.name.clone(), midi_file: project::relative_to(&dir, &path), automation_lanes });
        }
        // Removes whatever a rename or `delete_midi_clip` left behind —
        // see `kept_midi_paths`'s own doc comment above.
        project::cleanup_unused_midi(&dir, &kept_midi_paths);

        let sample_library_data: Vec<project::SampleLibraryData> = self
            .sample_library
            .iter()
            .map(|clip| project::SampleLibraryData { id: clip.id, name: clip.name.clone(), path: project::relative_to(&dir, &clip.path), natural_length_beats: clip.natural_length_beats })
            .collect();

        let automation_library_data: Vec<project::AutomationLibraryData> = self
            .automation_library
            .iter()
            .map(|clip| project::AutomationLibraryData {
                id: clip.id,
                name: clip.name.clone(),
                points: clip.points.iter().map(|p| project::AutomationPointData { id: p.id, time_beats: p.time_beats, value: p.value, tension: p.tension }).collect(),
                length_beats: clip.length_beats,
            })
            .collect();
        // `ParameterId::TrackVolume(track_id)`/`TrackPan(track_id)` name a
        // *runtime* track id, which isn't itself persisted anywhere (see
        // `project::AutomationTargetData`'s own doc comment) — resolve it
        // to the target track's own position in `self.tracks` instead,
        // which is what actually gets saved. A target whose track was
        // since removed (shouldn't happen — removal unbinds it — but
        // cheap to guard) is just dropped rather than saving a dangling
        // reference.
        let automation_target_data = |target: Option<parameters::ParameterId>| -> Option<project::AutomationTargetData> {
            match target? {
                parameters::ParameterId::TrackVolume(id) => self.tracks.iter().position(|t| t.id == id).map(|channel_index| project::AutomationTargetData::TrackVolume { channel_index }),
                parameters::ParameterId::TrackPan(id) => self.tracks.iter().position(|t| t.id == id).map(|channel_index| project::AutomationTargetData::TrackPan { channel_index }),
                parameters::ParameterId::PluginParam(..) => None,
            }
        };

        // Same "runtime id isn't itself persisted, resolve to position
        // in `self.tracks` instead" reasoning as `automation_target_
        // data` above, applied to a route's own destination track.
        let route_targets_data = |route_targets: &[RouteEdge]| -> Vec<project::RouteEdgeData> {
            route_targets
                .iter()
                .filter_map(|edge| {
                    let target = match edge.target {
                        RouteTarget::Master => project::RouteTargetData::Master,
                        RouteTarget::Track(id) => project::RouteTargetData::Track { channel_index: self.tracks.iter().position(|t| t.id == id)? },
                    };
                    Some(project::RouteEdgeData { target, gain: edge.gain })
                })
                .collect()
        };

        let effect_chain_data = |chain: &effects::EffectChain| -> Vec<project::EffectSlotData> {
            chain
                .slots
                .lock()
                .unwrap()
                .iter()
                .map(|slot| {
                    let params: Vec<(String, f32)> = slot.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect();
                    let bypassed = slot.bypassed.load(std::sync::atomic::Ordering::Relaxed);
                    let sidechain_source_channel_index = slot.sidechain_source().and_then(|id| self.tracks.iter().position(|t| t.id == id));
                    match &slot.source {
                        effects::EffectSource::Ladspa { path, index } => {
                            project::EffectSlotData::Ladspa { plugin_path: path.display().to_string(), index: *index, display_name: slot.display_name.clone(), params, bypassed, sidechain_source_channel_index }
                        }
                        effects::EffectSource::Clap { path, plugin_id } => project::EffectSlotData::Clap {
                            plugin_path: path.display().to_string(),
                            plugin_id: plugin_id.clone(),
                            display_name: slot.display_name.clone(),
                            params,
                            bypassed,
                            sidechain_source_channel_index,
                        },
                        effects::EffectSource::Vst3 { so_path, class_id } => {
                            project::EffectSlotData::Vst3 { so_path: so_path.display().to_string(), class_id: *class_id, display_name: slot.display_name.clone(), params, bypassed, sidechain_source_channel_index }
                        }
                    }
                })
                .collect()
        };
        let master_effects_data = self.audio.as_ref().map(|a| effect_chain_data(&a.master_effects)).unwrap_or_default();

        // `project::ChannelData`/`ProjectFile::channels` keep their old
        // names on purpose, unlike the in-app `Channel` → `Track` rename —
        // this is the on-disk project format (plain field-name-keyed
        // JSON, no `#[serde(rename)]`), and changing it here would silently
        // break loading every project saved before this rename, including
        // `demo_song/`. The two sides are already fully decoupled by this
        // explicit field-by-field mapping, so there's no cost to leaving
        // them named differently.
        let mut track_data = Vec::with_capacity(self.tracks.len());
        for track in &self.tracks {
            let midi_instances =
                track.midi_instances.iter().map(|inst| project::MidiInstanceData { midi_id: inst.midi_id, start_beat: inst.start_beat, trim_start: inst.trim_start, length: inst.length }).collect();
            let sample_instances = track
                .sample_instances
                .iter()
                .map(|inst| project::SampleInstanceData { sample_id: inst.sample_id, start_beat: inst.start_beat, trim_start: inst.trim_start, length_beats: inst.length_beats })
                .collect();
            let automation_instances =
                track.automation_instances.iter().map(|inst| project::AutomationInstanceData { clip_id: inst.clip_id, start_beat: inst.start_beat }).collect();

            let instrument = match &track.slot {
                InstrumentSlot::Empty => project::InstrumentData::Empty,
                InstrumentSlot::Clap(handle) => project::InstrumentData::Clap {
                    plugin_path: handle.plugin_path.display().to_string(),
                    plugin_id: handle.plugin_id.clone(),
                    display_name: handle.display_name.clone(),
                    params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                    sample_path: handle.sample_path.lock().unwrap().as_ref().map(|p| project::relative_to(&dir, p)),
                },
                InstrumentSlot::Vst3(handle) => project::InstrumentData::Vst3 {
                    so_path: handle.so_path.display().to_string(),
                    class_id: handle.class_id,
                    display_name: handle.display_name.clone(),
                    params: handle.controls.iter().map(|ctl| (ctl.name.clone(), ctl.value.get())).collect(),
                },
            };

            track_data.push(project::ChannelData {
                name: track.name.clone(),
                input_volume: track.input_volume,
                output_volume: track.track.output_gain(),
                pan: track.track.pan(),
                muted: track.muted,
                solo: track.solo,
                kind: track.kind.as_project_str().to_string(),
                midi_instances,
                sample_instances,
                automation_target: automation_target_data(track.automation_target),
                automation_instances,
                instrument,
                effects: effect_chain_data(&track.track.effects),
                route_targets: route_targets_data(&track.route_targets),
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
            sample_library: sample_library_data,
            automation_library: automation_library_data,
            master_effects: master_effects_data,
            channels: track_data,
        };

        project::write(&dir, &project_file)?;
        self.mark_saved();
        Ok(())
    }

    /// Deletes every file under `<project_dir>/samples/` that no current
    /// track *or sample-library clip* references. Returns how many were
    /// removed.
    fn cleanup_unused_samples(&self) -> usize {
        let Some(dir) = &self.project_dir else { return 0 };
        let mut keep = std::collections::HashSet::new();
        for track in &self.tracks {
            if let InstrumentSlot::Clap(handle) = &track.slot {
                if let Some(p) = handle.sample_path.lock().unwrap().as_ref() {
                    if let Ok(c) = p.canonicalize() {
                        keep.insert(c);
                    }
                }
            }
        }
        // `TrackKind::Sample` tracks never go through `InstrumentSlot::
        // Clap` — their clips reference a `sample_library` entry
        // directly (see `SampleClipInstance`/`create_sample_instance`),
        // so those paths must be kept too, or this cleanup deletes WAVs
        // that are still very much in use.
        for clip in &self.sample_library {
            if let Ok(c) = clip.path.canonicalize() {
                keep.insert(c);
            }
        }
        project::cleanup_unused_samples(dir, &keep)
    }

    /// Renames a sample file on disk in place (`old_path`'s directory,
    /// new file name `desired` — extension included, same as any file
    /// manager's rename). Updates any loaded track's `sample_path`, and
    /// any `sample_library` clip's own `path`, that currently points at
    /// `old_path` so neither ends up referencing a now-stale path.
    /// Leaves everything untouched and returns `Err` if `desired` is
    /// empty, a file already exists under that name, or the actual
    /// filesystem rename fails.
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
        for track in &mut self.tracks {
            if let InstrumentSlot::Clap(handle) = &track.slot {
                let mut sample_path = handle.sample_path.lock().unwrap();
                if sample_path.as_deref() == Some(old_path) {
                    *sample_path = Some(new_path.clone());
                }
            }
        }
        for clip in &mut self.sample_library {
            if clip.path == old_path {
                clip.path = new_path.clone();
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
        // run at once on the same track — see `step_clip_preview`.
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
                for track in &mut self.tracks {
                    track.vu_peak_hold.reset();
                }
                self.master_vu_peak_hold.reset();
            } else {
                audio.set_playing(true);
                self.playing = true;
            }
        }
    }

    /// Notices when the audio callback has stopped running at all (its
    /// own heartbeat counter hasn't moved in over `WATCHDOG_TIMEOUT_SECS`)
    /// and rebuilds the stream — see `AudioEngine::heartbeat`'s own doc
    /// comment for why nothing else in this app would otherwise ever
    /// detect that: the play/stop flag and playhead position the rest of
    /// the UI reads every frame are plain atomics with no idea whether
    /// anything is still alive to act on them. Rebuilding reuses
    /// `set_buffer_size` at the size already in use — every track,
    /// effect, and transport state is `Arc`-shared and untouched by that
    /// call, only the actual device connection is torn down and
    /// recreated, so nothing about the session itself is lost.
    fn check_audio_watchdog(&mut self) {
        const WATCHDOG_TIMEOUT_SECS: f64 = 2.0;
        let Some(audio) = &mut self.audio else { return };
        let hb = audio.heartbeat();
        if hb != self.audio_last_heartbeat {
            self.audio_last_heartbeat = hb;
            self.audio_last_heartbeat_seen_at = self.ui_time;
            return;
        }
        if self.ui_time - self.audio_last_heartbeat_seen_at < WATCHDOG_TIMEOUT_SECS {
            return;
        }
        // Deliberately loud and impossible to miss — this is a recovery
        // from a real failure the rest of the app can't otherwise show,
        // not routine housekeeping. See this method's own doc comment:
        // masking that failure entirely (a silent, "successful" auto-fix)
        // is exactly what the user asked this *not* to do, since it
        // would hide whatever actually stalled the callback instead of
        // surfacing it.
        let stalled_secs = self.ui_time - self.audio_last_heartbeat_seen_at;
        let frames = audio.buffer_size_frames;
        let sample_rate = audio.sample_rate;
        eprintln!(
            "[{}] AUDIO WATCHDOG: callback stalled for {stalled_secs:.2}s (heartbeat stuck at {hb}) — rebuilding stream (buffer={frames:?} frames, {sample_rate}Hz, was_playing={}, playhead_beats={:.3})",
            timestamp_str(),
            self.playing,
            self.playhead_beats,
        );
        self.status_message = match audio.set_buffer_size(frames) {
            Ok(()) => {
                eprintln!("[{}] AUDIO WATCHDOG: stream rebuilt successfully", timestamp_str());
                Some("Audio stream stalled — reconnected (see terminal).".to_string())
            }
            Err(e) => {
                eprintln!("[{}] AUDIO WATCHDOG: stream rebuild FAILED: {e}", timestamp_str());
                Some(format!("Audio stream stalled and could not reconnect: {e}"))
            }
        };
        // Fresh window regardless of outcome — a failed rebuild attempt
        // shouldn't retry every single frame; it'll try again after
        // another full timeout instead.
        self.audio_last_heartbeat = audio.heartbeat();
        self.audio_last_heartbeat_seen_at = self.ui_time;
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
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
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
    ui.allocate_exact_size(egui::vec2(REORDER_HANDLE_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(KNOB_SIZE, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(NAME_COL_WIDTH, height), egui::Sense::hover());
    ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, height), egui::Sense::hover());
}

/// Linearly blends `tint` into `base` by `tint_fraction` (0..1) — used to
/// paint a selected track row's background as a faded wash of its own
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
/// for every row in both the track list and the mixer (and their ruler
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
        self.midi.set_active_track(self.selected_track.and_then(|i| self.tracks.get(i)).map(|c| c.track.clone()));

        // Unsaved-changes indicator + window title: "Slimphony" alone
        // with no project open, "Slimphony - Name" once one exists,
        // "Slimphony - Name *" while it differs from the last save.
        if self.project_dir.is_some() {
            let current = serde_json::to_string(&self.build_dirty_snapshot()).ok();
            self.dirty = current != self.last_saved_snapshot;
        } else {
            self.dirty = false;
        }
        let title = match &self.project_dir {
            Some(_) => format!("Slimphony - {}{}", self.project_name, if self.dirty { " *" } else { "" }),
            None => "Slimphony".to_string(),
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
            for track in &mut self.tracks {
                track.hide_editor(now);
            }
            let open_ids: Vec<u64> = self.midi_library.iter().filter(|c| c.show_piano_roll).map(|c| c.id).collect();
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
                    DragPayload::MidiInstance { .. } | DragPayload::MidiFromLibrary(_) => format!("🎹 {}", self.dragged_midi_name(payload)),
                    DragPayload::SampleInstance { source_track_idx, instance_id, .. } => format!("🎵 {}", self.dragged_sample_name(*source_track_idx, *instance_id)),
                    DragPayload::AutomationInstance { .. } | DragPayload::AutomationFromLibrary(_) => format!("🔗 {}", self.dragged_automation_name(payload)),
                    DragPayload::Plugin(plugin) if plugin.is_instrument() => format!("🎛 {}", plugin.name()),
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
        let track_by_id: std::collections::HashMap<u64, Arc<audio::TrackHandle>> = self.tracks.iter().map(|c| (c.id, c.track.clone())).collect();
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
            let master_edge = track.route_targets.iter().find(|e| e.target == RouteTarget::Master);
            let route_targets: Vec<(Arc<audio::TrackHandle>, f32)> = track
                .route_targets
                .iter()
                .filter_map(|e| match e.target {
                    RouteTarget::Master => None,
                    RouteTarget::Track(id) => track_by_id.get(&id).cloned().map(|t| (t, e.gain)),
                })
                .collect();
            track.track.set_routes_to_master(master_edge.is_some());
            track.track.set_master_gain(master_edge.map(|e| e.gain).unwrap_or(100.0));
            track.track.set_route_targets(route_targets);
            track.track.set_midi_notes(track.midi_instances.iter().flat_map(|inst| instance_notes(inst, &self.midi_library, beats_per_bar)).collect());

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
                    if let Some(desired_id) = desired_sample_for_track(&track.sample_instances, playhead_beats) {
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
                            natural_length_beats: sample_library.iter().find(|c| c.id == inst.sample_id).map(|c| c.natural_length_beats).unwrap_or(0.0),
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
fn desired_sample_for_track(sample_instances: &[SampleClipInstance], playhead_beats: f32) -> Option<u64> {
    if let Some(inst) = sample_instances.iter().find(|inst| playhead_beats >= inst.start_beat && playhead_beats < inst.start_beat + inst.length_beats) {
        return Some(inst.sample_id);
    }
    sample_instances
        .iter()
        .filter(|inst| inst.start_beat >= playhead_beats)
        .min_by(|a, b| a.start_beat.partial_cmp(&b.start_beat).unwrap_or(std::cmp::Ordering::Equal))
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

#[cfg(test)]
mod desired_sample_for_track_tests {
    use super::*;

    fn inst(id: u64, sample_id: u64, start_beat: f32, length_beats: f32) -> SampleClipInstance {
        SampleClipInstance { id, sample_id, start_beat, trim_start: 0.0, length_beats }
    }

    #[test]
    fn picks_the_clip_the_playhead_is_currently_inside() {
        let instances = vec![inst(1, 100, 0.0, 4.0), inst(2, 200, 4.0, 4.0)];
        assert_eq!(desired_sample_for_track(&instances, 5.0), Some(200));
    }

    #[test]
    fn falls_back_to_the_earliest_upcoming_clip_when_playhead_is_in_a_gap() {
        let instances = vec![inst(1, 100, 0.0, 2.0), inst(2, 200, 10.0, 2.0), inst(3, 300, 6.0, 2.0)];
        // Playhead at 3.0 is inside no clip (first ends at 2.0, next
        // starts at 6.0) — the nearer-upcoming one (id 300 at beat 6.0)
        // should win, not whichever happens to come first in the list.
        assert_eq!(desired_sample_for_track(&instances, 3.0), Some(300));
    }

    #[test]
    fn none_when_nothing_is_placed_at_or_after_the_playhead() {
        let instances = vec![inst(1, 100, 0.0, 2.0)];
        assert_eq!(desired_sample_for_track(&instances, 5.0), None, "nothing upcoming to prepare for — leave whatever's loaded alone");
    }

    #[test]
    fn none_on_an_empty_track() {
        assert_eq!(desired_sample_for_track(&[], 0.0), None);
    }
}

/// The first instance of `clip_id` found scanning tracks top to bottom
/// (matching their displayed order) — within a track, the earliest one
/// by `start_beat` if it's placed there more than once. `None` if the
/// clip isn't placed on any track at all.
fn first_instance_of(tracks: &[Track], clip_id: u64) -> Option<&MidiClipInstance> {
    for track in tracks {
        let best = track.midi_instances.iter().filter(|i| i.midi_id == clip_id).min_by(|a, b| a.start_beat.total_cmp(&b.start_beat));
        if best.is_some() {
            return best;
        }
    }
    None
}

/// Every track (by id, display order, deduped) that currently places
/// `clip_id` somewhere on its lane — feeds the piano roll's own
/// instrument-picker dropdown (`draw_piano_roll_windows`).
pub(crate) fn tracks_placing(tracks: &[Track], clip_id: u64) -> Vec<(u64, String)> {
    let mut seen = std::collections::HashSet::new();
    tracks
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
        "Slimphony",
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

            Ok(Box::new(SlimphonyApp::new(cc.egui_ctx.clone(), audio, audio_error)))
        }),
    )
}

// Exercises the actual app-level plumbing (add_track ->
// load_clap_instrument_onto_track -> note_on -> render), not just the
// isolated plugin host — a regression test for the CLAP instrument
// conversion, kept permanently since (unlike the LADSPA/CLAP effect host
// tests) it only depends on the bundled plugins already committed to the
// repo, not an external file supplied via an env var.
#[cfg(test)]
mod app_instrument_flow_tests {
    use super::*;

    /// Regression coverage for a user-reported "the Width knob doesn't
    /// seem to do anything" investigation: it turned out to work
    /// correctly at the DSP level all along, and the reason it's easy to
    /// wrongly conclude otherwise (by ear, or with a naive per-channel-
    /// energy measurement) is worth pinning down so it isn't
    /// "re-discovered" as a bug later. TriWave's unison voices always
    /// come in symmetric L/R pairs (equal detune magnitude, mirrored
    /// pan), so *aggregate* L energy equals aggregate R energy
    /// regardless of Width — that's an inherent property of the
    /// symmetry, not evidence Width does nothing. The side/difference
    /// signal (L-R) is what actually reveals stereo spread: exactly zero
    /// at Width=0 (every voice centered, so L==R every single sample),
    /// clearly nonzero at Width=100 if panning is genuinely happening.
    /// (Width also has no audible effect at all while Unison Voices is
    /// at its default of 1 — a single voice always plays at the
    /// oscillator's own Pan, by design, per `osc_unison_width`'s own doc
    /// comment in `triwave_clap.c` — this test raises Voices to 4 first
    /// so Width has something to actually spread.)
    #[test]
    fn triwave_unison_width_spreads_voices_across_the_stereo_field() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriWave);
        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else { panic!("expected Clap slot") };
        let set = |name: &str, v: f32| handle.controls.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no control {name}")).value.set(v);
        set("Osc 1 Unison Voices", 4.0);
        app.tracks[idx].track.note_on(60, 127);

        let side_channel_energy = |width: f32| -> f32 {
            set("Osc 1 Unison Width", width);
            let mut side_energy = 0.0f32;
            let mut block = vec![0.0f32; 512 * 2];
            // 2 real seconds, proper block-sized calls (matches real
            // cpal-callback usage — a single giant call would exceed the
            // plugin's own declared max_block).
            for _ in 0..(48000 * 2 / 512) {
                block.iter_mut().for_each(|s| *s = 0.0);
                app.tracks[idx].track.render_for_test(&mut block, 2, 48000, 1.0, 1.0);
                for frame in 0..block.len() / 2 {
                    let side = block[frame * 2] - block[frame * 2 + 1];
                    side_energy += side * side;
                }
            }
            side_energy
        };
        let side_at_zero = side_channel_energy(0.0);
        let side_at_max = side_channel_energy(100.0);
        assert_eq!(side_at_zero, 0.0, "Width=0 should leave every voice dead center (L==R every sample), got side energy {side_at_zero}");
        assert!(side_at_max > 1.0, "Width=100 should clearly spread the 4 unison voices across the stereo field, got side energy {side_at_max}");
    }

    #[test]
    fn add_track_loads_bundled_sampler_and_produces_audio() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)), "expected the Sampler to load into a Clap slot");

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
        assert!(app.tracks[idx].track.instrument_load_sample(buffer), "expected the bundled Sampler to accept clap.state");

        if let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot {
            let attack = handle.controls.iter().find(|c| c.name == "Attack").expect("Attack param");
            attack.value.set(0.0);
            let decay = handle.controls.iter().find(|c| c.name == "Decay").expect("Decay param");
            decay.value.set(0.0);
            let sustain = handle.controls.iter().find(|c| c.name == "Sustain").expect("Sustain param");
            sustain.value.set(1.0);
        } else {
            panic!("expected a Clap slot");
        }

        app.tracks[idx].track.note_on(72, 127);
        let mut out = vec![0.0f32; 256 * 2];
        app.tracks[idx].track.render_for_test(&mut out, 2, 48000, 1.0, 1.0);
        let energy: f32 = out.iter().map(|s| s.abs()).sum();
        eprintln!("energy through the real app plumbing: {energy}");
        assert!(energy > 0.01, "expected audible output through add_track's own code path, got energy {energy}");

        let idx2 = app.add_track(InstrumentKind::TriWave);
        assert!(matches!(app.tracks[idx2].slot, InstrumentSlot::Clap(_)), "expected the TriWave to load into a Clap slot too");
    }

    /// The user's own explicit call: loading a real instrument onto a
    /// track (a fresh drop, "Change Instrument", the Basic quick-add
    /// buttons — anything that reaches `load_clap_instrument_onto_
    /// track` with `force_instrument_kind: true`) should open its
    /// editor right away rather than leaving the user to find and click
    /// it separately.
    #[test]
    fn loading_a_real_instrument_opens_its_editor() {
        // TriWave, not Sampler — see `sampler_never_auto_opens_its_
        // editor` below for why Sampler is its own exception.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriWave);
        assert!(app.tracks[idx].show_editor, "expected add_track to open the new instrument's editor");
    }

    /// Loading a second real instrument must close the first one's
    /// editor (soft, via `hide_editor` — not destroy it), preserving
    /// the app's "only one instrument editor open at a time" rule the
    /// same way a manual click already does (see `ui/tracks.rs`'s
    /// `open_and_focus` handling).
    #[test]
    fn loading_a_second_instrument_closes_the_first_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::TriWave);
        assert!(app.tracks[idx_a].show_editor);

        let idx_b = app.add_track(InstrumentKind::TriWave);
        assert!(app.tracks[idx_b].show_editor, "the new instrument's editor should be open");
        assert!(!app.tracks[idx_a].show_editor, "the previous one's editor should have been closed");
    }

    /// The user's own explicit call: the Sampler holds a sample, not a
    /// synthesized sound to dial in from scratch, so there's nothing
    /// its editor offers right after a fresh load that the user
    /// actually needs to see — unlike every other instrument, loading
    /// it (a quick-add, a WAV dropped on an empty track or the + slot,
    /// "Change Instrument") must never auto-open its editor.
    #[test]
    fn sampler_never_auto_opens_its_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(!app.tracks[idx].show_editor, "the Sampler must not auto-open its editor on load");
    }

    /// A Sample track's own hidden Sampler (`force_instrument_kind:
    /// false` — see `load_clap_instrument_onto_track`'s own doc
    /// comment) is internal plumbing the user never asked to see, so
    /// creating a Sample track must not pop its editor open.
    #[test]
    fn creating_a_sample_track_does_not_open_its_hidden_samplers_editor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(!app.tracks[idx].show_editor, "the Sample track's own hidden Sampler shouldn't open an editor");
    }

    /// "Opens a synth" is one of the user's own explicit examples of
    /// leaving the Tracks pane for something else — a clip "loaded into
    /// the mouse cursor" (`loaded_clip`) should be unloaded the instant
    /// that happens, not sit there stale (see `open_editor_exclusively`).
    #[test]
    fn opening_an_instrument_editor_unloads_the_clip_cursor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].show_editor = false; // add_track itself already opened it — start clean

        app.loaded_clip = Some(ClipRef::Midi(1));
        app.open_editor_exclusively(idx);
        assert!(app.tracks[idx].show_editor);
        assert_eq!(app.loaded_clip, None);
    }

    #[test]
    fn recompute_daw_mutes_silences_every_other_track_while_one_is_soloed() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);
        let c = app.add_track(InstrumentKind::Sampler);

        app.tracks[b].solo = true;
        app.recompute_daw_mutes();
        assert!(app.tracks[a].daw_muted && app.tracks[a].effective_muted(), "not soloed -> silenced");
        assert!(!app.tracks[b].daw_muted && !app.tracks[b].effective_muted(), "the soloed track itself must stay audible");
        assert!(app.tracks[c].daw_muted && app.tracks[c].effective_muted());

        // Toggling the same track's Solo back off must un-silence
        // everyone else again — the reported spec's own example.
        app.tracks[b].solo = false;
        app.recompute_daw_mutes();
        assert!(!app.tracks[a].daw_muted);
        assert!(!app.tracks[c].daw_muted);
    }

    #[test]
    fn recompute_daw_mutes_is_not_exclusive_two_soloed_tracks_both_stay_audible() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);
        let c = app.add_track(InstrumentKind::Sampler);

        app.tracks[a].solo = true;
        app.tracks[c].solo = true;
        app.recompute_daw_mutes();
        assert!(!app.tracks[a].daw_muted);
        assert!(app.tracks[b].daw_muted, "the only non-soloed track of the three");
        assert!(!app.tracks[c].daw_muted);
    }

    #[test]
    fn a_users_own_mute_survives_soloing_a_different_track_and_unsoloing_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let a = app.add_track(InstrumentKind::Sampler);
        let b = app.add_track(InstrumentKind::Sampler);

        app.tracks[a].muted = true; // user-muted, independent of any solo
        app.tracks[b].solo = true;
        app.recompute_daw_mutes();
        assert!(app.tracks[a].muted, "the user's own mute must never be touched by solo logic");

        app.tracks[b].solo = false;
        app.recompute_daw_mutes();
        assert!(app.tracks[a].muted, "still muted by the user after solo is toggled off again");
        assert!(app.tracks[a].effective_muted());
    }
}

#[cfg(test)]
mod instrument_naming_tests {
    use super::*;

    #[test]
    fn loading_the_same_instrument_twice_postfixes_rather_than_prefixes() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::Sampler);
        assert_ne!(app.tracks[idx_a].name, app.tracks[idx_b].name);
        assert!(!app.tracks[idx_b].name.starts_with("0. "), "expected postfixed naming like MIDI clips, not the old '0. Name' prefix scheme");
        assert!(app.tracks[idx_b].name.starts_with(&app.tracks[idx_a].name), "expected the second instance's name to extend the first's, e.g. 'Sampler 2'");
    }
}

#[cfg(test)]
mod track_kind_tests {
    use super::*;

    #[test]
    fn adding_a_bus_track_sets_bus_kind_and_no_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    fn selecting_any_track_never_changes_the_browser_tab() {
        // Regression test for a removed behavior: track selection (of
        // any kind) used to jump the Browser to a "relevant" tab (Sample
        // -> Samples, an Instrument track's empty-lane click -> Clips).
        // The user's own correction: nothing done in the Tracks pane
        // should ever change which Browser tab is showing.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        let sample_idx = app.add_track(InstrumentKind::Sample);

        app.left_tab = ui::LeftTab::Clips;
        app.select_track(sample_idx);
        assert_eq!(app.left_tab, ui::LeftTab::Clips, "selecting a Sample track must not disturb an unrelated tab choice");

        app.left_tab = ui::LeftTab::Clips;
        app.select_track(instrument_idx);
        assert_eq!(app.left_tab, ui::LeftTab::Clips, "selecting an Instrument track must not disturb an unrelated tab choice");
    }

    #[test]
    fn loading_a_real_instrument_resets_kind_to_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[idx].kind == TrackKind::Bus);

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(app.tracks[idx].kind == TrackKind::Instrument, "loading a real instrument onto a former bus track must clear its Bus kind");
    }

    #[test]
    fn changing_an_instrument_track_to_bus_clears_its_instrument() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Bus);

        assert!(app.tracks[idx].kind == TrackKind::Bus);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Empty));
    }

    #[test]
    fn undo_after_adding_a_bus_track_restores_its_kind_through_the_snapshot_roundtrip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        app.add_track(InstrumentKind::Sampler);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        assert!(app.tracks[bus_idx].kind == TrackKind::Bus);

        app.remove_track(bus_idx);
        assert!(app.tracks.iter().all(|t| t.kind != TrackKind::Bus), "expected the bus track to be gone after removal");

        app.undo();
        assert!(app.tracks.iter().any(|t| t.kind == TrackKind::Bus), "expected undo to restore the removed bus track, kind included");
    }

    #[test]
    fn clear_incoming_connections_never_reroutes_the_freed_tracks_to_master() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge { target: RouteTarget::Track(bus_id), gain: 100.0 }];

        app.clear_incoming_connections(bus_id);

        assert!(app.tracks[synth_idx].route_targets.is_empty(), "clearing incoming connections must leave the freed track with no route at all, not silently fall back to Master");
    }

    #[test]
    fn deleting_a_bus_leaves_tracks_that_only_routed_into_it_with_no_route() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge { target: RouteTarget::Track(bus_id), gain: 100.0 }];

        app.remove_track(bus_idx);

        let synth = app.tracks.iter().find(|t| t.id != bus_id).expect("the synth track should still be there");
        assert!(synth.route_targets.is_empty(), "deleting a bus must leave tracks that only routed into it with no route at all, not silently fall back to Master");
    }

    #[test]
    fn adding_a_sample_track_sets_sample_kind_with_a_hidden_sampler() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);
        // Sample-clip playback goes through a real Sampler CLAP instance
        // under the hood (see `add_track`'s Sample branch) — same
        // `InstrumentSlot::Clap` shape an Instrument track's own plugin
        // uses, just not user-swappable through the instrument picker.
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)), "expected a Sample track to have its own hidden Sampler loaded");
        assert_eq!(app.tracks[idx].name, "Sample", "the track's own name must stay independent of the hidden Sampler's plugin display name");
    }

    #[test]
    fn loading_a_real_instrument_resets_a_sample_track_to_instrument_kind() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        assert!(app.tracks[idx].kind == TrackKind::Sample);

        app.change_instrument(idx, InstrumentKind::Sampler);

        assert!(app.tracks[idx].kind == TrackKind::Instrument, "loading a real instrument onto a former sample track must clear its Sample kind");
    }

    #[test]
    fn changing_an_instrument_track_to_sample_swaps_in_a_hidden_sampler() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].kind == TrackKind::Instrument);

        app.change_instrument(idx, InstrumentKind::Sample);

        assert!(app.tracks[idx].kind == TrackKind::Sample);
        assert!(matches!(app.tracks[idx].slot, InstrumentSlot::Clap(_)), "expected the old instrument to be replaced by the Sample track's own hidden Sampler, not cleared to Empty");
    }

    #[test]
    fn bus_and_sample_tracks_get_distinct_names_from_each_other() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let sample_idx = app.add_track(InstrumentKind::Sample);
        assert_eq!(app.tracks[bus_idx].name, "Bus");
        assert_eq!(app.tracks[sample_idx].name, "Sample");
    }

    #[test]
    fn strip_slimphony_prefix_trims_only_a_leading_slimphony() {
        assert_eq!(SlimphonyApp::strip_slimphony_prefix("Slimphony Parametric EQ"), "Parametric EQ");
        assert_eq!(SlimphonyApp::strip_slimphony_prefix("Slimphony Delay"), "Delay");
        // A third-party plugin's own name never carries the prefix —
        // left completely untouched.
        assert_eq!(SlimphonyApp::strip_slimphony_prefix("Surge XT"), "Surge XT");
        // Not a prefix *match* unless followed by the separating space —
        // a hypothetical "SlimphonySomething" (no space) is left alone
        // rather than mangled.
        assert_eq!(SlimphonyApp::strip_slimphony_prefix("SlimphonySomething"), "SlimphonySomething");
    }

    #[test]
    fn adding_a_bundled_effect_names_its_chain_slot_without_the_slimphony_prefix() {
        let Some(eq_info) = clap_host::scan_plugins().into_iter().find(|p| p.name == "Slimphony Parametric EQ") else {
            eprintln!("skipping: Slimphony Parametric EQ not found by scan_plugins (build plugins/slimphony_parametric_eq first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::TriWave);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::Clap(Arc::new(eq_info)));
        let slots = handle.effects.slots.lock().unwrap();
        let slot = slots.first().expect("the EQ should have loaded into a slot");
        assert_eq!(slot.display_name, "Parametric EQ", "the chain slot's own label should have the redundant 'Slimphony' prefix trimmed off");
    }

    #[test]
    fn adding_a_bundled_instrument_track_by_discovery_names_it_without_the_slimphony_prefix() {
        let Some(info) = clap_host::scan_plugins().into_iter().find(|p| p.is_instrument && p.name == "Slimphony Drum Kit") else {
            eprintln!("skipping: Slimphony Drum Kit not found by scan_plugins (build plugins/slimphony_drumkit first)");
            return;
        };
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
        assert_eq!(app.tracks[idx].name, "Drum Kit", "a track named after a discovered bundled instrument should have the redundant 'Slimphony' prefix trimmed off");
    }

    /// Regression guard for a real, reported bug: manually renaming a
    /// track (shift-click/right-click Rename/long-press, type, Enter)
    /// used to assign `candidate` straight to `track.name` with no
    /// uniqueness check at all — renaming a track into a name that
    /// collides with another track's own left two rows reading the same
    /// name, which at a glance reads exactly like "renaming a track
    /// spawned an extra track" (reported verbatim). Drives the real
    /// `draw_central_panel` UI across two real frames (egui's own
    /// singleline `TextEdit` only surrenders focus, and hence fires
    /// `lost_focus()`, on the frame *after* it was requested) rather
    /// than calling the rename-commit logic directly, so this exercises
    /// the exact code path a real click-type-Enter gesture does.
    #[test]
    fn renaming_a_track_to_a_colliding_name_is_uniquified_not_left_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::TriWave);
        let idx_b = app.add_track(InstrumentKind::TriWave);
        assert_eq!(app.tracks[idx_a].name, "TriWave");
        assert_eq!(app.tracks[idx_b].name, "TriWave 1");

        // Frame 1: start renaming track A — the same state a shift-
        // click/right-click Rename/long-press gesture leaves behind.
        // `request_focus()` (called inside `draw_central_panel` because
        // `rename_needs_focus` is set) only takes effect for the *next*
        // frame's own interaction, not this one.
        app.renaming_track = Some(idx_a);
        app.rename_buffer = "TriWave".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        // Frame 2: the rename `TextEdit` now genuinely has focus. Set
        // the buffer to a name that collides with track B's own — same
        // end state real typing would leave — then feed a real Enter
        // keypress so the `TextEdit` itself surrenders focus and
        // `response.lost_focus() && enter` actually fires.
        app.rename_buffer = "TriWave 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(app.tracks.len(), 2, "renaming a track must never change the track count");
        assert_eq!(app.tracks[idx_b].name, "TriWave 1", "the other track's own name must stay untouched");
        assert_ne!(app.tracks[idx_a].name, "TriWave 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(app.renaming_track.is_none(), "committing the rename should exit rename mode");
    }

    /// Same regression guard as `renaming_a_track_to_a_colliding_name_is_
    /// uniquified_not_left_duplicated`, for a Bus track — reported
    /// directly: the earlier fix was thought to only cover Instrument
    /// tracks, with Bus/Automation suspected of still spawning an extra
    /// track on rename. `rename_commit`'s own handling in `ui/tracks.rs`
    /// is index-based and kind-agnostic (every `TrackKind` funnels
    /// through the identical deferred `rename_commit`/`unique_name_
    /// excluding` path — confirmed by reading it, not assumed), so this
    /// exercises that claim directly rather than just trusting the code
    /// reading.
    #[test]
    fn renaming_a_bus_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_track(InstrumentKind::Bus);
        let idx_b = app.add_track(InstrumentKind::Bus);
        assert_eq!(app.tracks[idx_a].name, "Bus");
        assert_eq!(app.tracks[idx_b].name, "Bus 1");
        let total_before = app.tracks.len();

        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Bus".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        app.rename_buffer = "Bus 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(app.tracks.len(), total_before, "renaming a Bus track must never change the track count");
        assert!(app.tracks.iter().all(|t| t.kind != TrackKind::Instrument), "renaming a Bus track must never create a new Instrument track");
        assert_eq!(app.tracks[idx_b].name, "Bus 1", "the other track's own name must stay untouched");
        assert_ne!(app.tracks[idx_a].name, "Bus 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(app.renaming_track.is_none(), "committing the rename should exit rename mode");
    }

    /// Same as the Bus test above, for an Automation track.
    #[test]
    fn renaming_an_automation_track_to_a_colliding_name_is_uniquified_not_duplicated() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx.clone(), None, None);
        let idx_a = app.add_automation_track();
        let idx_b = app.add_automation_track();
        assert_eq!(app.tracks[idx_a].name, "Automation");
        assert_eq!(app.tracks[idx_b].name, "Automation 1");
        let total_before = app.tracks.len();

        app.renaming_track = Some(idx_a);
        app.rename_buffer = "Automation".to_string();
        app.rename_needs_focus = true;
        let _ = ctx.run(Default::default(), |ctx| {
            app.draw_central_panel(ctx);
        });

        app.rename_buffer = "Automation 1".to_string();
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        let _ = ctx.run(raw, |ctx| {
            app.draw_central_panel(ctx);
        });

        assert_eq!(app.tracks.len(), total_before, "renaming an Automation track must never change the track count");
        assert!(app.tracks.iter().all(|t| t.kind != TrackKind::Instrument), "renaming an Automation track must never create a new Instrument track");
        assert_eq!(app.tracks[idx_b].name, "Automation 1", "the other track's own name must stay untouched");
        assert_ne!(app.tracks[idx_a].name, "Automation 1", "renaming into a name that collides with another track must not leave two tracks reading the same name");
        assert!(app.renaming_track.is_none(), "committing the rename should exit rename mode");
    }
}

#[cfg(test)]
mod sample_clip_instance_tests {
    use super::*;

    /// A minimal valid PCM16 mono WAV file — just enough for
    /// `audio::load_audio_file_resampled` (via `symphonia`) to decode
    /// without pulling in a WAV-writing dependency just for tests.
    fn write_test_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
        let data_size = frames * 2; // 16-bit mono: 2 bytes/frame
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
        bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data_size as usize));
        std::fs::write(path, bytes).unwrap();
    }

    fn temp_wav(name: &str, sample_rate: u32, frames: u32) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("slimphony_test_{name}_{}.wav", std::process::id()));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    #[test]
    fn dropping_a_sample_on_a_sample_track_creates_a_clip_and_keeps_the_track_name() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let original_name = app.tracks[idx].name.clone();
        let path = temp_wav("sample_track_ok", 44100, 44100); // exactly 1 second

        app.create_sample_instance(idx, &path, 2.0);

        assert_eq!(app.tracks[idx].kind, TrackKind::Sample, "placing a sample clip must never change the track's own kind");
        assert_eq!(app.tracks[idx].name, original_name, "a sample track's name must stay generic, not get renamed to the dropped file's name");
        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        let clip = &app.tracks[idx].sample_instances[0];
        assert_eq!(clip.start_beat, 2.0);
        // 1 second at the default 120 BPM is exactly 2 beats.
        assert!((clip.length_beats - 2.0).abs() < 0.01, "expected ~2 beats for a 1-second sample at 120 BPM, got {}", clip.length_beats);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn opening_a_sample_clips_editor_populates_the_hidden_samplers_sample_path() {
        // Regression test: `reload_sample_track_instrument` loaded real
        // audio into the hidden Sampler (playback worked) but never told
        // its `ClapInstrumentHandle::sample_path` — the field its own
        // dedicated editor panel (`ui/sampler_ui.rs`) reads to decide
        // whether/what waveform to show — so opening a placed clip's
        // editor showed "No sample loaded" despite the plugin actually
        // having the sample loaded.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("sample_editor_path", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        let sample_id = app.tracks[idx].sample_instances[0].sample_id;

        app.set_sample_editor_target(idx, sample_id);

        let InstrumentSlot::Clap(handle) = &app.tracks[idx].slot else { panic!("expected a Sample track to have its own hidden Sampler loaded") };
        let loaded_path = handle.sample_path.lock().unwrap().clone();
        assert_eq!(loaded_path.and_then(|p| p.canonicalize().ok()), path.canonicalize().ok(), "opening a sample clip's editor should populate the hidden Sampler's own sample_path");

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn dropping_a_sample_on_a_bus_or_instrument_track_never_creates_a_sample_clip() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        let path = temp_wav("non_sample_track", 44100, 4410);

        app.create_sample_instance(bus_idx, &path, 0.0);
        app.create_sample_instance(instrument_idx, &path, 0.0);

        assert!(app.tracks[bus_idx].sample_instances.is_empty());
        assert!(app.tracks[instrument_idx].sample_instances.is_empty());
        assert_eq!(app.tracks[bus_idx].kind, TrackKind::Bus);
        assert_eq!(app.tracks[instrument_idx].kind, TrackKind::Instrument);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn removing_a_sample_clip_leaves_others_and_the_track_untouched() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("remove_sample", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        app.create_sample_instance(idx, &path, 4.0);
        assert_eq!(app.tracks[idx].sample_instances.len(), 2);

        let doomed_id = app.tracks[idx].sample_instances[0].id;
        let survivor_id = app.tracks[idx].sample_instances[1].id;
        app.remove_sample_instance(idx, doomed_id);

        assert_eq!(app.tracks[idx].sample_instances.len(), 1);
        assert_eq!(app.tracks[idx].sample_instances[0].id, survivor_id);
        assert_eq!(app.tracks[idx].kind, TrackKind::Sample);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn moving_a_sample_clip_within_its_own_track_repositions_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("move_same_track", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);
        let id = app.tracks[idx].sample_instances[0].id;

        app.move_sample_instance(idx, id, idx, 8.0, true);

        assert_eq!(app.tracks[idx].sample_instances.len(), 1, "moving within the same track must not duplicate it");
        assert_eq!(app.tracks[idx].sample_instances[0].start_beat, 8.0);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn moving_a_sample_clip_to_another_track_transfers_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sample);
        let idx_b = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("move_cross_track", 44100, 4410);
        app.create_sample_instance(idx_a, &path, 0.0);
        let id = app.tracks[idx_a].sample_instances[0].id;

        app.move_sample_instance(idx_a, id, idx_b, 4.0, true);

        assert!(app.tracks[idx_a].sample_instances.is_empty(), "the source track must no longer have it");
        assert_eq!(app.tracks[idx_b].sample_instances.len(), 1);
        assert_eq!(app.tracks[idx_b].sample_instances[0].id, id);
        assert_eq!(app.tracks[idx_b].sample_instances[0].start_beat, 4.0);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn replacing_a_sample_clips_content_keeps_its_position_and_length_but_swaps_the_sample() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path_a = temp_wav("replace_a", 44100, 4410);
        let path_b = temp_wav("replace_b", 44100, 8820);
        app.create_sample_instance(idx, &path_a, 3.0);
        let id = app.tracks[idx].sample_instances[0].id;
        let original_sample_id = app.tracks[idx].sample_instances[0].sample_id;
        // Resize it away from its natural length first, so the test can
        // confirm the replace genuinely leaves placement/size alone.
        app.tracks[idx].sample_instances[0].length_beats = 1.5;
        app.tracks[idx].sample_instances[0].trim_start = 0.5;

        app.replace_sample_instance_content(idx, id, &path_b);

        let inst = &app.tracks[idx].sample_instances[0];
        assert_eq!(inst.id, id, "replacing content must not change the placement's own identity");
        assert_eq!(inst.start_beat, 3.0, "position on the lane must be untouched");
        assert_eq!(inst.length_beats, 1.5, "the user's own resize must be untouched");
        assert_eq!(inst.trim_start, 0.0, "trim was an offset into the old sample's content — meaningless for the new one");
        assert_ne!(inst.sample_id, original_sample_id, "expected the referenced library sample to actually change");
        assert_eq!(app.sample_library.iter().find(|c| c.id == inst.sample_id).unwrap().path, path_b);

        std::fs::remove_file(&path_a).ok();
        std::fs::remove_file(&path_b).ok();
    }

    #[test]
    fn duplicating_a_sample_clip_copies_its_position_without_removing_the_original() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("duplicate_sample", 44100, 4410);
        app.create_sample_instance(idx, &path, 2.0);
        let original = app.tracks[idx].sample_instances[0].clone();

        let mut dup = original.clone();
        dup.start_beat = 10.0; // as if the drag had already moved the copy before drop
        let new_id = app.next_sample_instance_id;
        app.finish_duplicate_sample_instance(idx, new_id, dup);

        assert_eq!(app.tracks[idx].sample_instances.len(), 2, "the original must stay in place alongside the new copy");
        assert!(app.tracks[idx].sample_instances.iter().any(|i| i.id == original.id));
        let copy = app.tracks[idx].sample_instances.iter().find(|i| i.id == new_id).expect("expected the duplicate at the predicted id");
        assert_eq!(copy.start_beat, 10.0);
        assert!(app.next_sample_instance_id > new_id, "the id counter must have moved past the predicted id");

        std::fs::remove_file(&path).ok();
    }

    /// `ui/tracks.rs`'s drop handler leans on this return value to "load
    /// the cursor" with whatever sample was just dropped (see
    /// `SlimphonyApp::loaded_clip`) — a silent `()` would leave it with
    /// nothing to load.
    #[test]
    fn create_sample_instance_returns_the_placed_clips_library_id() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("returns_library_id", 44100, 4410);

        let first = app.create_sample_instance(idx, &path, 0.0).expect("expected a library id back");
        // Same file dropped again finds the existing library entry
        // rather than creating a second one (`find_or_create_sample_
        // clip`) — the returned id should reflect that reuse.
        let second = app.create_sample_instance(idx, &path, 4.0).expect("expected a library id back");
        assert_eq!(first, second, "the same file dropped twice should resolve to the same library clip");

        let instrument_idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(app.create_sample_instance(instrument_idx, &path, 0.0), None, "an instrument track isn't a sample track — nothing to load");

        std::fs::remove_file(&path).ok();
    }

    fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slimphony_sample_library_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Regression test: `cleanup_unused_samples` used to build its
    /// "still referenced" set only from `InstrumentSlot::Clap` handles,
    /// never from `sample_library` — so a WAV placed only on a Sample
    /// track (never loaded into any instrument's Sampler) looked
    /// unreferenced and got deleted by the "Clean Up Unused WAVs"
    /// button, even though a `SampleClipInstance` was still actively
    /// using it.
    #[test]
    fn cleanup_unused_samples_keeps_a_wav_used_only_by_a_sample_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("cleanup_keeps_sample_track_wav", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);

        let dir = temp_project_dir("cleanup");
        app.project_dir = Some(dir.clone());
        // Copies the dropped WAV into `<dir>/samples/` and repoints
        // `sample_library[0].path` there — the same step a real save
        // does, and the state `cleanup_unused_samples` actually runs
        // against in practice.
        app.save_project().expect("save should succeed");
        let library_path = app.sample_library[0].path.clone();
        assert!(library_path.exists(), "expected the sample to have been copied into the project's samples/ folder");

        let removed = app.cleanup_unused_samples();

        assert_eq!(removed, 0, "a WAV still referenced by a sample-track clip must not be deleted");
        assert!(library_path.exists(), "the sample-library clip's own file must still be on disk after cleanup");

        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Regression test: `rename_sample_file` used to patch only
    /// `InstrumentSlot::Clap` handles' `sample_path`, leaving any
    /// `sample_library` entry pointing at the same file with a now-
    /// dangling path after the rename.
    #[test]
    fn renaming_a_sample_file_updates_the_sample_library_path_too() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("rename_updates_library", 44100, 4410);
        app.create_sample_instance(idx, &path, 0.0);

        let dir = temp_project_dir("rename");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("save should succeed");
        let old_path = app.sample_library[0].path.clone();

        app.rename_sample_file(&old_path, "renamed.wav").expect("rename should succeed");

        let new_path = old_path.parent().unwrap().join("renamed.wav");
        assert_eq!(app.sample_library[0].path, new_path, "the sample-library entry must follow the file to its new name");
        assert!(new_path.exists());
        assert!(!old_path.exists());

        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod midi_clip_naming_tests {
    use super::*;

    #[test]
    fn live_rename_dedupes_against_the_library() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id_a = app.create_midi_clip(None);
        let id_b = app.create_midi_clip(None);
        let name_a = app.midi_library.iter().find(|c| c.id == id_a).unwrap().name.clone();

        app.live_rename_midi_clip(id_b, &name_a);

        let name_b = app.midi_library.iter().find(|c| c.id == id_b).unwrap().name.clone();
        assert_ne!(name_b, name_a, "expected a collision with clip A's name to get auto-suffixed");
        assert!(name_b.starts_with(&name_a), "expected the suffixed name to extend clip A's own name");
    }

    #[test]
    fn live_rename_falls_back_to_the_previous_name_on_empty_input() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let original = app.midi_library.iter().find(|c| c.id == id).unwrap().name.clone();

        app.live_rename_midi_clip(id, "   ");

        let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
        assert_eq!(clip.name, original, "expected empty/whitespace input to fall back to the clip's last real name");
        assert_eq!(clip.name_edit, original, "expected the toolbar buffer to resync to the restored name");
    }

    #[test]
    fn live_rename_does_not_push_an_app_undo_entry() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        let stack_len_before = app.app_undo_stack.len();

        app.live_rename_midi_clip(id, "Renamed Live");

        assert_eq!(app.app_undo_stack.len(), stack_len_before, "per-keystroke live renames must not flood the app-level undo stack");
    }
}

#[cfg(test)]
mod midi_instance_placement_tests {
    use super::*;

    #[test]
    fn removing_one_instance_leaves_the_library_clip_and_other_placements_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);
        app.create_midi_instance(idx, midi_id, 4.0);
        assert_eq!(app.tracks[idx].midi_instances.len(), 2);

        let doomed_id = app.tracks[idx].midi_instances[0].id;
        let survivor_id = app.tracks[idx].midi_instances[1].id;
        app.remove_midi_instance(idx, doomed_id);

        assert_eq!(app.tracks[idx].midi_instances.len(), 1, "expected only the targeted placement to be removed");
        assert_eq!(app.tracks[idx].midi_instances[0].id, survivor_id);
        assert!(app.midi_library.iter().any(|c| c.id == midi_id), "the library clip itself must survive removing one of its placements");
    }

    #[test]
    fn removing_an_instance_on_one_track_does_not_touch_another_tracks_placement() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::TriWave);
        let midi_id = app.create_midi_clip(Some(idx_a));
        app.create_midi_instance(idx_a, midi_id, 0.0);
        app.create_midi_instance(idx_b, midi_id, 0.0);

        let id_on_a = app.tracks[idx_a].midi_instances[0].id;
        app.remove_midi_instance(idx_a, id_on_a);

        assert!(app.tracks[idx_a].midi_instances.is_empty());
        assert_eq!(app.tracks[idx_b].midi_instances.len(), 1, "the other track's own placement of the same clip must be untouched");
    }

    #[test]
    fn duplicating_an_instance_copies_its_position_and_trim_without_removing_the_original() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 2.0);
        let original = app.tracks[idx].midi_instances[0].clone();

        let mut dup = original.clone();
        dup.trim_start = 0.5; // as if the user had trimmed it before Ctrl+dragging a copy
        let new_id = app.next_midi_instance_id;
        app.finish_duplicate_midi_instance(idx, new_id, dup);

        assert_eq!(app.tracks[idx].midi_instances.len(), 2, "expected the original to stay in place alongside the new copy");
        assert!(app.tracks[idx].midi_instances.iter().any(|i| i.id == original.id), "the original instance must be untouched");
        let copy = app.tracks[idx].midi_instances.iter().find(|i| i.id == new_id).expect("expected the duplicate at the predicted id");
        assert_eq!(copy.midi_id, original.midi_id);
        assert_eq!(copy.start_beat, original.start_beat);
        assert_eq!(copy.trim_start, 0.5);
        assert!(app.next_midi_instance_id > new_id, "the id counter must have moved past the predicted id");
    }

    /// Regression guard for the fixed `TIMELINE_BARS` cap this
    /// replaced: a track's real length is no longer capped there —
    /// `song_length_bars` must grow to fit content placed well past
    /// it, rather than silently truncating the song.
    #[test]
    fn song_length_bars_grows_past_the_old_fixed_span_when_content_needs_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(app.song_length_bars(), audio::TIMELINE_BARS as f32, "an empty song should fall back to the old default span");

        let midi_id = app.create_midi_clip(Some(idx));
        // A note starting at beat 100 — well past the old fixed 8-bar
        // (32-beat, at this project's default 4/4) span.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 100.0, length_beats: 1.0, velocity: 100 });
        }
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(app.song_length_bars() > audio::TIMELINE_BARS as f32, "expected the song's length to grow past the old fixed span to fit the placed note, got {} bars", app.song_length_bars());
    }

    /// `loop_length_bars` must track the actual last-placed content, not
    /// `song_length_bars`'s `TIMELINE_BARS` floor — a short clip should
    /// loop right back to `0` after its own last bar, not sit through
    /// several bars of silence first (reported live: the transport
    /// "rarely" looked like it looped at all on a short project, because
    /// it was actually waiting out the rest of an 8-bar floor each time).
    #[test]
    fn loop_length_bars_tracks_real_content_not_the_timeline_bars_floor() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert_eq!(app.loop_length_bars(), 1.0, "an empty song should still loop something, not a literal zero-length span");

        let midi_id = app.create_midi_clip(Some(idx));
        // A single one-beat note at the very start of bar 2 (4/4: beat
        // 4.0) — its own bar ends at beat 8.0, well short of the 8-bar
        // (32-beat) `TIMELINE_BARS` floor `song_length_bars` would
        // otherwise impose.
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 4.0, length_beats: 1.0, velocity: 100 });
        }
        app.create_midi_instance(idx, midi_id, 0.0);

        assert_eq!(app.loop_length_bars(), 2.0, "expected the loop point to end at the note's own bar, not wait out the TIMELINE_BARS floor");
        assert_eq!(app.song_length_bars(), audio::TIMELINE_BARS as f32, "the Tracks pane's own displayed span should still keep its minimum floor");
    }
}

#[cfg(test)]
mod instrument_editor_lifecycle_tests {
    use super::*;

    #[test]
    fn destroy_long_hidden_editors_waits_out_the_cooldown() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(200.0); // 100s elapsed — below the 5-minute threshold
        assert!(app.tracks[idx].gui_hidden_since.is_some(), "shouldn't be destroyed yet");
        assert!(app.any_gui_destroyed_at.is_none());

        app.destroy_long_hidden_editors(401.0); // 301s elapsed — past it
        assert!(app.tracks[idx].gui_hidden_since.is_none(), "close_editor clears this");
        assert_eq!(app.any_gui_destroyed_at, Some(401.0), "so the recreate-cooldown guard has something to check");
    }

    #[test]
    fn destroy_long_hidden_editors_only_destroys_one_per_call() {
        // Several instruments crossing the hidden-timer threshold in the
        // very same frame (closing a handful of editors around the same
        // time) must not all get torn down back to back in one go — see
        // the method's own doc for why.
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx_a = app.add_track(InstrumentKind::Sampler);
        let idx_b = app.add_track(InstrumentKind::TriWave);
        app.tracks[idx_a].gui_hidden_since = Some(100.0);
        app.tracks[idx_b].gui_hidden_since = Some(100.0);

        app.destroy_long_hidden_editors(401.0);
        let still_pending = [app.tracks[idx_a].gui_hidden_since.is_some(), app.tracks[idx_b].gui_hidden_since.is_some()];
        assert_eq!(still_pending.iter().filter(|&&pending| pending).count(), 1, "expected exactly one of the two still waiting its turn, not zero or both handled at once");
    }

    #[test]
    fn destroy_long_hidden_editors_leaves_a_never_hidden_editor_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        assert!(app.tracks[idx].gui_hidden_since.is_none());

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
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        app.tracks[idx].hide_editor(42.0);
        assert!(app.tracks[idx].gui_hidden_since.is_none());
    }
}

#[cfg(test)]
mod clip_preview_transport_tests {
    use super::*;

    /// The user's own explicit call: the real transport and a
    /// standalone clip preview must never run at once on the same
    /// track (see `step_clip_preview`'s own doc comment) —
    /// `toggle_playback` already enforced this in one direction
    /// (starting the main transport stops any active preview); Space in
    /// a piano roll while the song is already playing must stop it in
    /// the other direction too, rather than the two silently
    /// overlapping.
    #[test]
    fn starting_a_clip_preview_stops_the_main_transport_if_it_was_playing() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        app.playing = true;
        app.start_clip_preview(midi_id);

        assert!(!app.playing, "expected starting a clip preview to stop the main transport");
        assert!(app.clip_preview.is_some(), "expected the clip preview to actually start");
    }

    /// The same guard must not misfire when the transport was already
    /// stopped — no spurious state churn for the common case.
    #[test]
    fn starting_a_clip_preview_leaves_a_stopped_transport_alone() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        assert!(!app.playing);
        app.start_clip_preview(midi_id);
        assert!(!app.playing);
        assert!(app.clip_preview.is_some());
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
    fn default_clip_names_increment_from_the_source_tracks_word() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let base_word = first_alphanumeric_word(&app.tracks[idx].name).unwrap();

        let id1 = app.create_midi_clip(Some(idx));
        let id2 = app.create_midi_clip(Some(idx));
        let name1 = app.midi_library.iter().find(|c| c.id == id1).unwrap().name.clone();
        let name2 = app.midi_library.iter().find(|c| c.id == id2).unwrap().name.clone();
        assert_eq!(name1, format!("{base_word}_1"));
        assert_eq!(name2, format!("{base_word}_2"));
    }

    #[test]
    fn new_midi_button_falls_back_to_plain_midi_naming_with_no_source_track() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let id = app.create_midi_clip(None);
        assert_eq!(app.midi_library.iter().find(|c| c.id == id).unwrap().name, "MIDI");
    }

    #[test]
    fn closing_a_freshly_created_empty_clip_discards_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let id = app.create_midi_clip(Some(idx));
        assert!(app.midi_library.iter().any(|c| c.id == id));

        app.close_piano_roll(id);
        assert!(!app.midi_library.iter().any(|c| c.id == id), "an empty, never-edited clip should be discarded on close");
    }

    #[test]
    fn closing_a_freshly_created_clip_with_notes_keeps_it() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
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
        let mut app = SlimphonyApp::new(ctx, None, None);
        app.time_sig_num = 4;
        assert_eq!(app.floor_to_bar(0.0), 0.0);
        assert_eq!(app.floor_to_bar(3.9), 0.0);
        assert_eq!(app.floor_to_bar(4.0), 4.0);
        assert_eq!(app.floor_to_bar(5.7), 4.0);
        assert_eq!(app.floor_to_bar(11.99), 8.0);
    }
}

#[cfg(test)]
mod automation_persistence_tests {
    use super::*;

    fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slimphony_automation_persist_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// End-to-end save/reload coverage for the app-level wiring
    /// `project.rs`'s own schema test can't reach: an Automation track's
    /// `automation_target` names another track by *runtime* id, which is
    /// freshly reassigned on every load — this exercises the actual
    /// channel-index resolution (`save_project`'s `automation_target_
    /// data`, `open_project`'s `pending_automation_targets`), not just
    /// that the JSON itself round-trips.
    #[test]
    fn automation_target_and_clip_survive_save_and_reload() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let synth_idx = app.add_track(InstrumentKind::Sampler);
        let synth_id = app.tracks[synth_idx].id;

        let auto_idx = app.add_automation_track();
        app.tracks[auto_idx].automation_target = Some(parameters::ParameterId::TrackVolume(synth_id));
        app.add_automation_clip_at(auto_idx, 4.0);

        let dir = temp_project_dir("basic");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("save should succeed");

        let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("reload should succeed");

        let reloaded_auto = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Automation).expect("automation track should survive reload");
        assert_eq!(reloaded_auto.automation_instances.len(), 1, "the placed automation clip instance should survive reload");
        assert_eq!(reloaded_auto.automation_instances[0].start_beat, 4.0);
        assert_eq!(reloaded.automation_library.len(), 1, "the library clip itself should survive reload");

        let reloaded_synth_id = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Instrument).expect("instrument track should survive reload").id;
        assert_eq!(
            reloaded_auto.automation_target,
            Some(parameters::ParameterId::TrackVolume(reloaded_synth_id)),
            "the target should resolve to the *reloaded* track's own freshly-assigned id, not the old (now-meaningless) one"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Regression coverage distinct from `project_json_round_trips`
    /// (`project.rs`) and `automation_target_and_clip_survive_save_and_
    /// reload` above: neither exercises a MIDI clip with *no notes yet*
    /// (the state a freshly created, still-open clip is actually in) —
    /// this confirms one still shows up in the library after a save and
    /// reload, not just that a clip with real content does.
    #[test]
    fn freshly_created_note_less_midi_clip_survives_save_and_reload() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));
        app.create_midi_instance(idx, midi_id, 0.0);

        let dir = temp_project_dir("midiclip_note_less");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("save should succeed");

        let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("reload should succeed");
        assert_eq!(reloaded.midi_library.len(), 1, "expected the created midi clip to survive save+reload, got {} clips", reloaded.midi_library.len());

        std::fs::remove_dir_all(&dir).ok();
    }

    fn write_test_wav(path: &std::path::Path, sample_rate: u32, frames: u32) {
        let data_size = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data_size as usize));
        std::fs::write(path, bytes).unwrap();
    }
    fn temp_wav(name: &str, sample_rate: u32, frames: u32) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("slimphony_test_{name}_{}.wav", std::process::id()));
        write_test_wav(&path, sample_rate, frames);
        path
    }

    /// Full-coverage save/reload regression test: one project exercising
    /// as much user-reachable state as possible without a live audio
    /// device — every track kind, both bundled instruments, a MIDI clip
    /// with notes plus a clip-bound automation lane, a sample clip, a
    /// track-bound automation clip, a non-default route (to a Bus, not
    /// Master, with a custom gain), and an effect chain (CLAP, plus
    /// LADSPA if one happens to be installed) on a track. Written after
    /// an assessment found two real gaps this test exists to pin down:
    /// effect chains and routing weren't persisted at all before
    /// `EffectSlot::source`/`EffectSlotData`/`ChannelData::route_targets`
    /// (see their own doc comments).
    #[test]
    fn full_demo_song_survives_save_and_reload() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);

        // --- Instrument track 1: TriWave, MIDI clip + clip-bound automation ---
        let synth_idx = app.add_track(InstrumentKind::TriWave);
        let midi_id = app.create_midi_clip(Some(synth_idx));
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 1.0, velocity: 100 });
            clip.next_note_id = 2;
        }
        app.create_midi_instance(synth_idx, midi_id, 0.0);
        app.ensure_default_midi_clip_automation(midi_id, piano_roll::MidiAutomationTarget::ModWheel);
        let clip_automation_id = app.automation_library.last().unwrap().id;
        if let Some(clip) = app.automation_library.iter_mut().find(|c| c.id == clip_automation_id) {
            clip.points[0].value = 77.0;
            clip.points[0].tension = 0.5;
        }

        // --- Instrument track 2: Sampler, real decoded WAV + custom ADSR ---
        let sampler_idx = app.add_track(InstrumentKind::Sampler);
        let sampler_id = app.tracks[sampler_idx].id;
        let instrument_wav = temp_wav("full_demo_instrument", 44100, 4410);
        app.load_wav_as_sampler(sampler_idx, &instrument_wav);
        if let InstrumentSlot::Clap(handle) = &app.tracks[sampler_idx].slot {
            handle.controls.iter().find(|c| c.name == "Attack").expect("Attack param").value.set(0.123);
        } else {
            panic!("expected the Sampler to load into a Clap slot");
        }

        // --- Bus track, and a non-default route into it ---
        let bus_idx = app.add_track(InstrumentKind::Bus);
        let bus_id = app.tracks[bus_idx].id;
        app.tracks[synth_idx].route_targets = vec![RouteEdge { target: RouteTarget::Track(bus_id), gain: 42.0 }];

        // --- Instrument track 3 (conditional): a real installed VST3 instrument ---
        let vst3_instrument_info = vst3_host::scan_plugins().into_iter().find(|p| p.is_instrument);
        let vst3_instrument_available = vst3_instrument_info.is_some();
        if let Some(info) = &vst3_instrument_info {
            app.add_track_with_vst3_plugin(&info.so_path, info.class_id, &info.name);
        } else {
            eprintln!("skipping VST3 instrument coverage: no instrument-capable VST3 plugin found on this system");
        }

        // --- Sample track + sample clip ---
        let sample_idx = app.add_track(InstrumentKind::Sample);
        let sample_wav = temp_wav("full_demo_sample_clip", 44100, 44100);
        let sample_id = app.create_sample_instance(sample_idx, &sample_wav, 2.0).expect("dropping a wav on a Sample track should create a library entry");

        // --- Automation track targeting the Sampler's own Volume ---
        let auto_idx = app.add_automation_track();
        app.tracks[auto_idx].automation_target = Some(parameters::ParameterId::TrackVolume(sampler_id));
        app.add_automation_clip_at(auto_idx, 4.0);

        // --- Effect chain: bundled Parametric EQ on the TriWave track ---
        let eq_info = clap_host::scan_plugins().into_iter().find(|p| p.name == "Slimphony Parametric EQ");
        let synth_handle = app.tracks[synth_idx].track.clone();
        let eq_available = eq_info.is_some();
        if let Some(info) = eq_info {
            app.add_effect_to_chain(&synth_handle.effects, &AnyPluginInfo::Clap(Arc::new(info)));
            let slots = synth_handle.effects.slots.lock().unwrap();
            let slot = slots.first().expect("EQ should have loaded into a slot");
            slot.controls.iter().find(|c| c.name == "Input Gain").expect("Input Gain param").value.set(3.0);
            slot.bypassed.store(true, std::sync::atomic::Ordering::Relaxed);
        } else {
            eprintln!("skipping EQ effect coverage: parametric_eq.clap not built");
        }
        // --- Effect chain: any installed LADSPA plugin on the Bus track ---
        let ladspa_info = ladspa::scan_plugins().into_iter().next();
        let bus_handle = app.tracks[bus_idx].track.clone();
        if let Some(info) = ladspa_info.clone() {
            app.add_effect_to_chain(&bus_handle.effects, &AnyPluginInfo::Ladspa(Arc::new(info)));
        } else {
            eprintln!("skipping LADSPA effect coverage: no LADSPA plugins found on this system");
        }
        // --- Effect chain: any installed VST3 plugin on the Sample track ---
        let vst3_info = vst3_host::scan_plugins().into_iter().next();
        let sample_handle = app.tracks[sample_idx].track.clone();
        if let Some(info) = vst3_info.clone() {
            app.add_effect_to_chain(&sample_handle.effects, &AnyPluginInfo::Vst3(Arc::new(info)));
        } else {
            eprintln!("skipping VST3 effect coverage: no VST3 plugins found on this system");
        }

        // --- Save, then reload into a *fresh* app (simulates close+reopen) ---
        let dir = temp_project_dir("full_demo_song");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("save should succeed");

        let mut reloaded = SlimphonyApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.clone()).expect("reload should succeed");

        assert_eq!(reloaded.tracks.len(), 5 + usize::from(vst3_instrument_available), "every track should survive reload");
        let r_synth = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Instrument && matches!(&t.slot, InstrumentSlot::Clap(h) if h.plugin_id.contains("triwave"))).expect("TriWave track should survive reload");
        let r_sampler =
            reloaded.tracks.iter().find(|t| matches!(&t.slot, InstrumentSlot::Clap(h) if h.plugin_id.contains("sampler"))).expect("Sampler track should survive reload");
        let r_bus = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Bus).expect("Bus track should survive reload");
        let r_sample_track = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Sample).expect("Sample track should survive reload");
        let r_auto = reloaded.tracks.iter().find(|t| t.kind == TrackKind::Automation).expect("Automation track should survive reload");

        // MIDI clip + notes + clip-bound automation.
        assert_eq!(r_synth.midi_instances.len(), 1, "the placed MIDI clip instance should survive reload");
        let r_midi_clip = reloaded.midi_library.iter().find(|c| c.id == r_synth.midi_instances[0].midi_id).expect("MIDI library clip should survive reload");
        assert_eq!(r_midi_clip.notes.len(), 1, "the MIDI clip's own note should survive reload");
        assert_eq!(r_midi_clip.notes[0].note, 60);
        let r_lane = r_midi_clip.automation_lanes.iter().find(|l| l.target == piano_roll::MidiAutomationTarget::ModWheel).expect("the clip-bound Mod Wheel lane should survive reload");
        assert_eq!(r_lane.instances.len(), 1);
        let r_clip_auto = reloaded.automation_library.iter().find(|c| c.id == r_lane.instances[0].clip_id).expect("the clip-bound automation library entry should survive reload");
        assert_eq!(r_clip_auto.points[0].value, 77.0, "the edited automation point's own value should survive reload");
        assert_eq!(r_clip_auto.points[0].tension, 0.5);

        // Sampler + ADSR param.
        if let InstrumentSlot::Clap(handle) = &r_sampler.slot {
            let attack = handle.controls.iter().find(|c| c.name == "Attack").expect("Attack param should exist after reload");
            assert!((attack.value.get() - 0.123).abs() < 1e-4, "the custom Attack value should survive reload, got {}", attack.value.get());
        } else {
            panic!("expected the reloaded Sampler track to still be a Clap slot");
        }

        // Routing: the TriWave track should still point at the Bus, not
        // silently revert to Master, with its own custom gain intact.
        assert_eq!(
            r_synth.route_targets,
            vec![RouteEdge { target: RouteTarget::Track(r_bus.id), gain: 42.0 }],
            "custom routing to a Bus (instead of the default Master) should survive reload"
        );

        // Sample track + clip.
        assert_eq!(r_sample_track.sample_instances.len(), 1, "the placed sample clip instance should survive reload");
        let r_sample_lib = reloaded.sample_library.iter().find(|c| c.id == sample_id).expect("sample library entry should survive reload (by the same id)");
        assert_eq!(r_sample_lib.id, sample_id);

        // Track-bound automation.
        assert_eq!(r_auto.automation_target, Some(parameters::ParameterId::TrackVolume(r_sampler.id)), "the automation target should resolve to the reloaded Sampler track");
        assert_eq!(r_auto.automation_instances.len(), 1);

        // Effect chains.
        if eq_available {
            let r_synth_slots = r_synth.track.effects.slots.lock().unwrap();
            assert_eq!(r_synth_slots.len(), 1, "the Parametric EQ effect slot on the TriWave track should survive reload");
            let slot = r_synth_slots.first().expect("checked len == 1 above");
            let gain = slot.controls.iter().find(|c| c.name == "Input Gain").expect("Input Gain param should exist after reload");
            assert!((gain.value.get() - 3.0).abs() < 1e-4, "the custom Input Gain value should survive reload, got {}", gain.value.get());
            assert!(slot.bypassed.load(std::sync::atomic::Ordering::Relaxed), "the bypassed flag should survive reload");
        }
        if ladspa_info.is_some() {
            let r_bus_slots = r_bus.track.effects.slots.lock().unwrap();
            assert_eq!(r_bus_slots.len(), 1, "the LADSPA effect slot on the Bus track should survive reload");
        }
        if vst3_info.is_some() {
            let r_sample_slots = r_sample_track.track.effects.slots.lock().unwrap();
            assert_eq!(r_sample_slots.len(), 1, "the VST3 effect slot on the Sample track should survive reload");
        }
        if vst3_instrument_available {
            let r_vst3_instrument = reloaded.tracks.iter().find(|t| matches!(&t.slot, InstrumentSlot::Vst3(_))).expect("the VST3 instrument track should survive reload");
            assert_eq!(r_vst3_instrument.kind, TrackKind::Instrument, "a reloaded VST3 instrument track should still be TrackKind::Instrument");
        }

        std::fs::remove_file(&instrument_wav).ok();
        std::fs::remove_file(&sample_wav).ok();
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod midi_orphan_cleanup_tests {
    use super::*;

    fn temp_project_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("slimphony_midi_orphan_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn midi_file_count(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir.join("midi")).map(|entries| entries.flatten().filter(|e| e.path().is_file()).count()).unwrap_or(0)
    }

    /// Regression test for the "rename-orphan bug" named in
    /// `plans/E.Collaboration.md`: `save_project` names each `.mid` file
    /// after the clip's *current* name, so renaming a clip used to leave
    /// its previous save's file behind forever. `save_project` now
    /// sweeps `midi/` (via `project::cleanup_unused_midi`) against the
    /// filenames it just wrote, so the stale one should be gone after
    /// the very next save.
    #[test]
    fn renaming_a_midi_clip_removes_its_old_mid_file_on_next_save() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));

        let dir = temp_project_dir("rename");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("first save should succeed");
        assert_eq!(midi_file_count(&dir), 1, "expected exactly one .mid file after the first save");

        app.rename_midi_clip(midi_id, "Renamed Clip").expect("rename should succeed");
        app.save_project().expect("second save should succeed");

        assert_eq!(midi_file_count(&dir), 1, "renaming and re-saving must leave exactly one .mid file, not an old one plus a new one");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Companion regression: `delete_midi_clip` never touched the
    /// filesystem at all, so a deleted clip's `.mid` file lingered
    /// forever even though nothing in the project referenced it any
    /// more — the same `cleanup_unused_midi` sweep in `save_project`
    /// fixes this half of the bug too, since a deleted clip's filename
    /// is simply never in the "just wrote this" keep set.
    #[test]
    fn deleting_a_midi_clip_removes_its_mid_file_on_next_save() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let idx = app.add_track(InstrumentKind::Sampler);
        let midi_id = app.create_midi_clip(Some(idx));

        let dir = temp_project_dir("delete");
        app.project_dir = Some(dir.clone());
        app.save_project().expect("first save should succeed");
        assert_eq!(midi_file_count(&dir), 1, "expected exactly one .mid file after the first save");

        app.delete_midi_clip(midi_id);
        app.save_project().expect("second save should succeed");

        assert_eq!(midi_file_count(&dir), 0, "deleting the clip and re-saving must remove its now-orphaned .mid file");

        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod clip_bound_automation_tests {
    use super::*;

    /// `resolve_midi_automation`'s own flattening: a clip-bound
    /// automation lane's placed instance must land at the *sum* of the
    /// MIDI clip instance's own placement on the track and the
    /// automation instance's placement within the clip — clip-relative,
    /// per plans/D.Automation.md section 4.2, so dragging the MIDI clip
    /// in time carries its automation with it automatically.
    #[test]
    fn placement_is_midi_instance_start_plus_automation_instance_start() {
        let ctx = egui::Context::default();
        let mut app = SlimphonyApp::new(ctx, None, None);
        let track_idx = app.add_track(InstrumentKind::Sampler);
        let track_id = app.tracks[track_idx].id;

        let midi_id = app.create_midi_clip(Some(track_idx));
        app.create_midi_instance(track_idx, midi_id, 8.0);

        let lib_id = app.create_automation_clip(4.0);
        if let Some(lib) = app.automation_library.iter_mut().find(|c| c.id == lib_id) {
            lib.points[0].value = 60.0;
        }
        if let Some(clip) = app.midi_library.iter_mut().find(|c| c.id == midi_id) {
            clip.automation_lanes.push(piano_roll::MidiAutomationLane {
                target: piano_roll::MidiAutomationTarget::Cc(74),
                instances: vec![AutomationClipInstance { id: 1, clip_id: lib_id, start_beat: 2.0 }],
            });
        }

        let resolved = app.resolve_midi_automation();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].track_id, track_id);
        assert_eq!(resolved[0].target, piano_roll::MidiAutomationTarget::Cc(74));
        // 8.0 (midi instance placement) + 2.0 (automation instance
        // placement within the clip) + 0.0 (the point's own clip-
        // relative time) = 10.0.
        assert_eq!(automation::evaluate_track(&resolved[0].track, 10.0), Some(60.0));
        // Well before the clip starts (session time), nothing has
        // happened yet.
        assert_eq!(automation::evaluate_track(&resolved[0].track, 5.0), None);
    }
}

