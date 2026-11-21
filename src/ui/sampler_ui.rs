//! The bundled Sampler's dedicated editor panel, in titled panes: a
//! "Browse for Sample" pill; the sample's own row SAMPLE | TUNE | STRETCH |
//! ENVELOPE | OUTPUT; the waveform view (info strip, dim original trace,
//! edit-applied trace on top, loop markers and crossfade, playhead, envelope
//! overlay, tempo grid, scrollbar); the Playback | Slicer toggle; the lower
//! row in two versions of one measured height, Playback's KEYS | LOOP and
//! the Slicer's SLICING | SLICE | PLAY (`slice_pane`).
//! Every pane of a row is as tall as the row's tallest, knobs on its floor,
//! and the rows end level with the display, so the panel never changes size. Every control
//! reads/writes the same `EffectControl` atomics as the generic panel,
//! looked up by exact param name. Zoom/pan reuse `ui/timeline.rs`'s
//! helpers with seconds as the unit.

use crate::lock::LockIgnorePoison;
use crate::one_shot::{JobPoll, OneShot};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::effects::find_control;

mod slice_pane;

#[cfg(test)]
mod slicer_tests;
pub(crate) use slice_pane::{SliceAction, SliceEdit};

use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::widgets::{
    adsr_indices, button_pill, compute_waveform_peaks_rms_with, compute_waveform_peaks_with,
    control_choice_pill, control_pills, db_format, drag_gesture_edge, draw_adsr_knob_cluster,
    dropdown, envelope_curve_overlay_ui, envelope_curve_points, fine_scale, inactive_look,
    knob_column, label_knob_row_width, label_knob_row_with, labeled_knob_control_sized,
    percent_of_control, piano_strip, pill_width_for, push_to_floor, stretch_last, text_width,
    titled_pane, titled_pane_with_switch, toggle_pill, waveform_peaks_ui, waveform_playhead_ui,
    waveform_region_ui, waveform_rms_ui, waveform_scrollbar, widget_state_scope,
    widget_state_scope_why, AdsrLabels, BrowseDialog, DragField, DropdownOpts, IntKnob, KnobFormat,
    KnobSize, MarkerBand, PillSpec, ValueKnob, WaveView, WidgetState, ADSR_KNOB_SPACING,
    FINE_FORMAT, PANEL_ROW_GAP, PUSH_TO_FLOOR_SLACK, STEP_FORMAT, WAVEFORM_EDITOR_HEIGHT,
};
use crate::{effects, name_color, theme, InstrumentHandle};

/// GUI-side decoded copy of `handle.sample_path`, for drawing only;
/// re-decoded when the path changes, effective peaks recomputed when the
/// edit controls change. One per instrument editor, on `Track`.
#[derive(Default)]
pub(crate) struct WaveformCache {
    path: Option<PathBuf>,
    asset: Option<sample_asset::SampleAsset>,
    /// The tempo the file states itself, read with the asset whenever the path changes.
    file_tempo: Option<f32>,
    /// The untouched file's peaks, drawn as a dim background trace.
    /// Bucketed over the visible window only, so zooming reveals detail.
    raw_peaks: Vec<(f32, f32)>,
    edited_peaks: Vec<(f32, f32)>,
    /// The edited trace's per-bucket RMS, the brighter core.
    edited_rms: Vec<f32>,
    applied_edits: Option<EditsSnapshot>,
    /// The zoom/pan window in seconds, not beats: scrolling through audio
    /// shouldn't jump when the tempo changes.
    visible_secs: f32,
    scroll_secs: f32,
    /// `(scroll_secs, visible_secs, buckets)` the peaks were last computed for.
    applied_view: Option<(f32, f32, usize)>,
    /// The waveform's drawn width last frame (`None` on a sample's first), so a resize can
    /// reveal or hide sample at the same seconds per point.
    drawn_width: Option<f32>,
    /// What the window gives the waveform beyond the measured panel size (`set_extra_room`;
    /// zero in a measuring pass).
    extra: egui::Vec2,
    /// How many times the peaks were recomputed, for the tests.
    #[cfg(test)]
    peak_passes: u32,
    /// Whether a dragged loop marker snaps to the tempo grid; independent
    /// of the transport's `snap_enabled`. Off by default, since most
    /// samples aren't tempo-locked.
    snap_to_grid: bool,
    /// The loop mode the header switch turns back on: the last one the param held other than
    /// Off (`None`: Forward).
    last_loop_mode: Option<f32>,
    /// The unsnapped position of the marker being dragged (its id), so a
    /// snap that pulls the marker back cannot swallow the small per-frame
    /// drag steps; cleared when the pointer is up.
    raw_drag: Option<(egui::Id, f32)>,
    /// The pitch detection running on its own thread, if any; dropped
    /// when the sample changes.
    detect: Option<OneShot<Option<pitch_detect::Detected>>>,
    /// The plugin's onsets of this sample (`TrackHandle::sampler_onsets`), for the markers'
    /// snap; `None` until it has found them, asked again each frame till then.
    onsets: Option<Vec<sample_asset::OnsetPoint>>,
    /// The Slicer's dropped and keyless slice counts the Status bar last said, so each
    /// change is said once.
    said_slice_counts: (usize, usize),
    /// The selected slice and the point being dragged.
    slice_edit: slice_pane::SliceEditing,
    /// This Sampler's Send to Drum Kit is writing its files (the app's `TrackView::kit_send`).
    sending_to_kit: bool,
}

impl WaveformCache {
    /// Whether this Sampler's Send to Drum Kit is still writing its files; set each frame by
    /// the window before the panel draws.
    pub(crate) fn set_sending_to_kit(&mut self, sending: bool) {
        self.sending_to_kit = sending;
    }

    /// The window's size beyond the panel's own measured window size (zero below it), which
    /// the waveform takes; set each frame by the window.
    pub(crate) fn set_extra_room(&mut self, window: Option<egui::Vec2>, measured: [f32; 2]) {
        self.extra = window.map_or(egui::Vec2::ZERO, |w| {
            (w - egui::Vec2::from(measured))
                .max(egui::Vec2::ZERO)
                .floor()
        });
    }
}

/// The fewest and most peak buckets a view takes; one per point of drawn width between.
const WAVEFORM_BUCKETS: std::ops::RangeInclusive<usize> = 256..=4096;

/// The peak buckets for a waveform `width` points wide.
fn bucket_count(width: f32) -> usize {
    (width.round() as usize).clamp(*WAVEFORM_BUCKETS.start(), *WAVEFORM_BUCKETS.end())
}

/// Keeps the seconds per point when the waveform's width changes, so a wider plot reveals more
/// of the sample and a narrower one hides some; the view stays inside the sample. The one
/// place a resize touches the view.
fn follow_width(cache: &mut WaveformCache, width: f32) {
    let total = cache_total_secs(cache);
    if let Some(before) = cache.drawn_width.filter(|&w| w > 0.0 && w != width) {
        if total > 0.0 {
            cache.visible_secs = (cache.visible_secs * width / before).clamp(0.0, total);
            cache.scroll_secs = cache.scroll_secs.clamp(0.0, total - cache.visible_secs);
        }
    }
    cache.drawn_width = Some(width);
}
/// How far (in frames, both directions) zero-crossing snap searches;
/// about 40ms at typical rates.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// Half the width of a marker's grab zone (`waveform_marker_in_band`'s handle
/// size); the loop body drag starts outside it.
const MARKER_GRAB_HALF_WIDTH: f32 = 8.0;
/// How often the panel asks the plugin again for onsets it is still finding.
const ONSETS_POLL: std::time::Duration = std::time::Duration::from_millis(50);
/// Play Start, Play End and Sample Tempo in Slicer mode (B29): the plugin slices again on its
/// main thread, so their automation lands a moment after the value.
const SLICER_AUTOMATION_LAG: &str =
    "In Slicer mode its automation takes effect a moment late: the slices follow on the \
     plugin's next pass";
/// How near (px) an onset must be for a dragged marker to take it.
const ONSET_SNAP_PX: f32 = 6.0;
/// The onset ticks drawn at the plot's top edge while a marker is dragged.
const ONSET_TICK_HEIGHT: f32 = 3.0;
/// The frame count the markers clamp against with nothing loaded.
const NO_SAMPLE_FRAMES: usize = 48_000;
/// A decode target for the waveform only; the exact rate doesn't affect
/// the plot.
const WAVEFORM_DECODE_SAMPLE_RATE: u32 = 48_000;
/// Column width per knob for the full-word labels ("Sustain", "Gain"),
/// passed explicitly: widening the shared default once grew
/// TriadicSynth's measured window.
const SAMPLER_KNOB_WIDTH_FACTOR: f32 = 1.8;
/// Room either side of a knob label wider than its column's minimum.
const KNOB_LABEL_ROOM: f32 = 4.0;
/// Middle C, what a double-click on the Root readout restores.
const ROOT_DEFAULT: f32 = 60.0;
/// The piano strip at the panel's foot: its height and the keys it spans.
pub(crate) const STRIP_HEIGHT: f32 = 28.0;
pub(crate) const STRIP_RANGE: std::ops::RangeInclusive<u8> = 24..=96;
/// Salt offset for the floor rows' own measuring runs (`on_floor`), which
/// also run inside the row probes (StyleGuide section 3).
const FLOOR_PROBE_SALT: usize = 0x0f10_0e00;
/// The waveform's text when nothing is loaded.
const EMPTY_TEXT: &str = "No sample \u{2014} browse or drop one on the track";

/// The Loop Mode param's values: 0 is Off, the header switch's off state.
const LOOP_OFF: f32 = 0.0;
const LOOP_FORWARD: f32 = 1.0;
/// The loop mode pills, in the order they stand (the values are the param's, 1..=3).
const LOOP_MODE_PILLS: [PillSpec<'static>; 3] = [
    PillSpec::new(1, "Forward"),
    PillSpec::new(3, "Fwd + release").with_hover(
        "Fwd + release: loop forward while the key is held; on release play on past the loop to \
         the end",
    ),
    PillSpec::new(2, "Ping-Pong"),
];
/// The space between a pane's columns (Loop's), on top of the item spacing.
const COLUMN_GAP: f32 = 12.0;
/// The Sample pane's toggles: (param, pill label, hover), one column.
const SAMPLE_TOGGLES: [(&str, &str, &str); 3] = [
    (
        "Normalize",
        "Normalize",
        "Peak-normalize to -0.1 dBFS (a stored RMS setting reads as on until toggled)",
    ),
    (
        "Swap Stereo",
        "Swap L/R",
        "Swap Stereo: the left and right channels trade places",
    ),
    (
        "Remove DC Offset",
        "Remove DC",
        "Remove DC Offset: centre the waveform on zero",
    ),
];
const GRID_LABEL: &str = "Grid";
const START_ZERO_LABEL: &str = "Start\u{2192}0";
const END_ZERO_LABEL: &str = "End\u{2192}0";
const DETECT_LABEL: &str = "Detect";
/// The lengths the Length knob stops at, in bars (those within the tempo range).
const LENGTH_LADDER: [f64; 14] = [
    0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0,
];
const LENGTH_KNOB: KnobSize = KnobSize::M;
const LENGTH_LABEL: &str = "Length";
/// Said beside the tempo while Stretch and Key track are both on.
const REPITCH_NOTE: &str = " \u{b7} other keys repitch";
/// The latency is Keys keep tempo's whole cost: 3072 frames, 64 ms at 48 kHz; the cap is
/// `resampling::KEEP_TEMPO_VOICES`.
const KEYS_KEEP_TEMPO_LABEL: &str = "Keep tempo";
const KEYS_KEEP_TEMPO_HINT: &str =
    "Keys keep tempo: every key plays at the song tempo at its own pitch. Adds 64 ms of \
     latency at 48 kHz (made up for clips, but felt when you play live) and holds at most 12 \
     keys at once; a 13th takes the oldest. Works with Stretch on";
const BROWSE_LABEL: &str = "Browse for Sample";

/// The edit-control values that change the effective trace, so it's only
/// re-read through `SampleAsset::read_edited` when one changes. Output
/// Gain is deliberately not one of these: unlike Reverse/Swap Stereo/
/// Remove DC/Normalize (which change what `SampleAsset::edits` actually
/// reads back, non-destructively), the plugin applies it as a final
/// output multiply after a voice already renders
/// (`plugins/slimphonic_sampler/src/lib.rs`'s own `out_l[i] *= gain`) --
/// a playback-loudness control, not a sample edit. Baking it into this
/// trace used to redraw the whole waveform on every knob tick and made
/// the displayed shape visually shrink/grow with loudness, which isn't
/// what the sample itself does.
#[derive(Clone, Copy, PartialEq)]
struct EditsSnapshot {
    reverse: bool,
    swap_stereo: bool,
    remove_dc: bool,
    normalize_mode: i32,
}

fn current_edits_snapshot(handle: &InstrumentHandle) -> EditsSnapshot {
    let flag =
        |name: &str| find_control(&handle.controls, name).is_some_and(|c| c.value.get() >= 0.5);
    EditsSnapshot {
        // The plugin plays a Slicer forward (`Params::edit_toggles`), so it is drawn so.
        reverse: flag("Reverse") && !flag("Mode"),
        swap_stereo: flag("Swap Stereo"),
        remove_dc: flag("Remove DC Offset"),
        normalize_mode: find_control(&handle.controls, "Normalize")
            .map(|c| c.value.get().round() as i32)
            .unwrap_or(0),
    }
}

/// The edits a slice file is written with: the panel's, but never the whole-sample Reverse,
/// which plays in Playback mode only.
fn slice_file_edits(handle: &InstrumentHandle) -> sample_asset::SampleEdits {
    let snapshot = current_edits_snapshot(handle);
    sample_asset::SampleEdits {
        swap_stereo: snapshot.swap_stereo,
        remove_dc_offset: snapshot.remove_dc,
        normalize: normalize_mode_from_index(snapshot.normalize_mode),
        ..sample_asset::SampleEdits::default()
    }
}

/// Must match the plugin's `normalize_mode_from_param` exactly, targets
/// included: this previews the plugin's own edit stack.
fn normalize_mode_from_index(i: i32) -> Option<sample_asset::NormalizeMode> {
    match i {
        1 => Some(sample_asset::NormalizeMode::Peak { target_dbfs: -0.1 }),
        2 => Some(sample_asset::NormalizeMode::Rms { target_dbfs: -18.0 }),
        _ => None,
    }
}

/// Whole-sample length in seconds — `0.0` with no asset loaded.
fn cache_total_secs(cache: &WaveformCache) -> f32 {
    cache
        .asset
        .as_ref()
        .map(|a| a.frame_count() as f32 / a.sample_rate as f32)
        .unwrap_or(0.0)
}

fn ensure_waveform_cache(cache: &mut WaveformCache, sample_path: &Option<PathBuf>) {
    if &cache.path != sample_path {
        cache.path = sample_path.clone();
        cache.detect = None;
        cache.onsets = None;
        cache.file_tempo = sample_path
            .as_deref()
            .and_then(crate::app_samples::file_tempo_of);
        cache.asset = sample_path.as_ref().and_then(|path| {
            match crate::audio::load_audio_file_resampled(path, WAVEFORM_DECODE_SAMPLE_RATE) {
                Ok(buffer) => Some(sample_asset::SampleAsset::new(
                    2,
                    WAVEFORM_DECODE_SAMPLE_RATE,
                    buffer.samples.clone(),
                )),
                Err(_) => None,
            }
        });
        // A (re)loaded sample opens fully zoomed out.
        cache.visible_secs = cache_total_secs(cache).max(0.001);
        cache.scroll_secs = 0.0;
        cache.raw_peaks.clear();
        cache.edited_peaks.clear();
        cache.edited_rms.clear();
        cache.applied_edits = None;
        cache.applied_view = None;
        cache.drawn_width = None;
    }
}

/// Recomputes the peaks over the visible range, `buckets` of them, when the edits, the view or
/// the bucket count changed. Costs one scan of the visible frames per trace, as before.
fn refresh_peaks(cache: &mut WaveformCache, handle: &InstrumentHandle, buckets: usize) {
    let Some(asset) = cache.asset.as_mut() else {
        return;
    };
    let snapshot = current_edits_snapshot(handle);
    let view = (cache.scroll_secs, cache.visible_secs, buckets);
    if cache.applied_edits == Some(snapshot) && cache.applied_view == Some(view) {
        return;
    }
    asset.edits.reverse = snapshot.reverse;
    asset.edits.swap_stereo = snapshot.swap_stereo;
    asset.edits.remove_dc_offset = snapshot.remove_dc;
    asset.edits.normalize = normalize_mode_from_index(snapshot.normalize_mode);
    asset.recompute_caches();

    // Bucket both traces over the visible range, clamped to the asset's
    // bounds so a stale view can't panic.
    let sr = asset.sample_rate as f32;
    let frame_count = asset.frame_count() as i64;
    let start_frame = ((cache.scroll_secs * sr).round() as i64).clamp(0, frame_count);
    let end_frame = (((cache.scroll_secs + cache.visible_secs) * sr).round() as i64)
        .clamp(start_frame, frame_count);
    let visible_frame_count = (end_frame - start_frame).max(0) as usize;

    let raw_channels = asset.channels.max(1) as usize;
    let raw_data = asset.raw_data();
    cache.raw_peaks =
        compute_waveform_peaks_with(visible_frame_count, asset.channels, buckets, |ch, frame| {
            let idx = (frame + start_frame) as usize * raw_channels + ch;
            raw_data.get(idx).copied().unwrap_or(0.0)
        });
    (cache.edited_peaks, cache.edited_rms) = compute_waveform_peaks_rms_with(
        visible_frame_count,
        asset.channels,
        buckets,
        |ch, frame| asset.read_edited(ch, frame + start_frame),
    );
    cache.applied_edits = Some(snapshot);
    cache.applied_view = Some(view);
    #[cfg(test)]
    {
        cache.peak_passes += 1;
    }
}

/// The plugin's onsets as the markers snap to them: fractions of the sample as drawn, mirrored
/// while the whole-sample Reverse plays it backwards.
fn snap_onsets(onsets: &[sample_asset::OnsetPoint], reversed: bool) -> Vec<f32> {
    onsets
        .iter()
        .map(|o| {
            if reversed {
                1.0 - o.position
            } else {
                o.position
            }
        })
        .collect()
}

/// Picks a sample file inside the open Browse dialog: the Drum Kit's
/// picker for real, a stub in tests (no file system walk headless).
type SamplePicker = fn(&mut egui::Ui, egui::Id) -> Option<PathBuf>;

fn pick_sample_file(ui: &mut egui::Ui, dir_id: egui::Id) -> Option<PathBuf> {
    super::drumkit_ui::pick_sample(ui, dir_id, "sampler_sample_browser_scroll")
}

/// What the panel hands its caller each frame.
#[derive(Default)]
pub(crate) struct SamplerPanelOutput {
    /// A sample file picked through "Browse for Sample", which the caller
    /// loads exactly as a drop on the track (`SlimphonicApp::load_wav_as_sampler`,
    /// deferred: it needs the app).
    pub browse: Option<PathBuf>,
    /// The piano strip key the mouse is holding, for the caller to play
    /// through the track (it owns the held-note state).
    pub held_strip_key: Option<u8>,
    /// What a finished Detect found, or what the Slicer left out, for the Status bar.
    pub status: Option<String>,
    /// The Slicer's table edits, for the app to apply after the window loop.
    pub slice_actions: Vec<SliceAction>,
    /// "To MIDI clip": the slices for the app to place as a clip after the window loop.
    pub slice_clip: Option<crate::app_midi::SliceClipSource>,
    /// "Send to Drum Kit": the sample, its edits and the slices, for the app to send.
    pub send_to_kit: Option<crate::app_slice_kit::KitSend>,
}

/// Draws the panel.
pub(crate) fn draw_sampler_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    waveform_cache: &mut WaveformCache,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
) -> SamplerPanelOutput {
    draw_panel(
        ui,
        handle,
        track,
        waveform_cache,
        tempo_bpm,
        meter,
        pick_sample_file,
    )
    .1
}

/// What the panes need from the instrument.
struct Panes<'a> {
    handle: &'a Arc<InstrumentHandle>,
    salt: usize,
    has_sample: bool,
    /// The whole sample's length, and a bar in quarter notes: the Stretch
    /// pane's bar count.
    total_secs: f32,
    quarters_per_bar: f64,
    /// The song's tempo, which Stretch fits the sample to.
    song_bpm: f32,
    /// The tempo the sample file states (`WaveformCache::file_tempo`).
    file_tempo: Option<f32>,
    /// A pitch detection is running (the Detect pill reads lit).
    detecting: bool,
    /// Send to Drum Kit is writing the slice files (its pill reads lit).
    sending_to_kit: bool,
    /// The Detect pill was clicked this frame.
    detect_clicked: std::cell::Cell<bool>,
}

impl Panes<'_> {
    fn control(&self, name: &str) -> Option<&effects::EffectControl> {
        find_control(&self.handle.controls, name)
    }

    fn is_on(&self, name: &str) -> bool {
        self.control(name).is_some_and(|c| c.value.get() >= 0.5)
    }

    /// The play region's length in seconds.
    fn region_secs(&self) -> f32 {
        let fraction =
            |name: &str, default: f32| self.control(name).map_or(default, |c| c.value.get());
        self.total_secs * (fraction("Play End", 1.0) - fraction("Play Start", 0.0)).max(0.0)
    }

    /// Stretch is on: the sample plays at the song's tempo.
    fn stretching(&self) -> bool {
        self.is_on("Stretch")
    }

    /// Whether the tempo grid is the sample's own tempo rather than the song's: stretched,
    /// the unstretched waveform's beats are the sample's, and the Slicer's Beats method and
    /// timing readout count in it, so the snap must too.
    fn grid_follows_sample_tempo(&self) -> bool {
        self.stretching() || self.slicer()
    }

    /// The Mode param: Slicer.
    fn slicer(&self) -> bool {
        self.is_on("Mode")
    }

    /// `hover`, with the Slicer's automation lag said in Slicer mode (B29).
    fn slicer_lag(&self, hover: &str) -> String {
        if self.slicer() {
            format!("{hover}. {SLICER_AUTOMATION_LAG}")
        } else {
            hover.to_string()
        }
    }

    /// The Stretch pane's last line, for a file that states its tempo: what Stretch makes of it
    /// at the song's tempo ("Was 90, now 65 BPM"), or just the file's own with Stretch off.
    fn file_tempo_line(&self) -> Option<String> {
        let was = self.file_tempo?;
        let tempo = self.control("Sample Tempo")?.value.get();
        let bpm = |v: f32| {
            if (v - v.round()).abs() < 0.05 {
                format!("{v:.0}")
            } else {
                format!("{v:.1}")
            }
        };
        // not song time: the file's tempo scaled by the ratio of two tempos
        let now = was * self.song_bpm / tempo;
        Some(if self.stretching() {
            format!("Was {}, now {} BPM", bpm(was), bpm(now))
        } else {
            format!("Was {} BPM", bpm(was))
        })
    }

    fn loop_on(&self) -> bool {
        self.control("Loop Mode")
            .is_some_and(|c| c.value.get().round() as i32 != 0)
    }
}

/// The rows' natural pane widths and heights, measured on the probe
/// controls (never the live ones: StyleGuide section 14), and the width
/// both rows and the display share.
struct RowSizes {
    top: Vec<f32>,
    top_height: f32,
    /// Playback's lower row and the Slicer's; `bottom_height` is the taller of the two.
    bottom: Vec<f32>,
    slicer: Vec<f32>,
    bottom_height: f32,
    width: f32,
}

impl RowSizes {
    fn measure(ui: &mut egui::Ui, salt: usize) -> Self {
        let handle = probe_handle();
        let mut probe = invisible_probe(ui, ("sampler_rows_probe", salt));
        let p = Panes {
            handle: &handle,
            salt: salt.wrapping_add(PROBE_SALT),
            has_sample: false,
            total_secs: 0.0,
            quarters_per_bar: 4.0,
            song_bpm: 120.0,
            file_tempo: None,
            detecting: false,
            sending_to_kit: false,
            detect_clicked: Default::default(),
        };
        let top = [
            sample_pane(&mut probe, &p, 0.0, None),
            tune_pane(&mut probe, &p, 0.0, None),
            stretch_pane(&mut probe, &p, 0.0, None),
            envelope_pane(&mut probe, &p, 0.0, None),
            output_pane(&mut probe, &p, 0.0, None),
        ];
        let bottom = [
            keys_pane(&mut probe, &p, 0.0, None),
            loop_pane(&mut probe, &p, 0.0, None, false).0,
        ];
        let view = slice_pane::SliceView::probe(&p);
        let slicer = slice_pane::slicer_row(&mut probe, &p, &view, 0.0, None).rects;
        let widths = |rects: &[egui::Rect]| rects.iter().map(|r| r.width()).collect::<Vec<_>>();
        let height = |rects: &[egui::Rect]| {
            rects.iter().map(|r| r.height()).fold(0.0, f32::max) + PUSH_TO_FLOOR_SLACK
        };
        let row_width = |w: &[f32]| w.iter().sum::<f32>() + (w.len() - 1) as f32 * PANEL_ROW_GAP;
        let (top_w, bottom_w, slicer_w) = (widths(&top), widths(&bottom), widths(&slicer));
        Self {
            width: row_width(&top_w)
                .max(row_width(&bottom_w))
                .max(row_width(&slicer_w))
                .ceil(),
            top: top_w,
            top_height: height(&top),
            bottom: bottom_w,
            slicer: slicer_w,
            bottom_height: height(&bottom).max(height(&slicer)),
        }
    }

    /// A row's pane widths with its last pane stretched to `width`.
    fn stretched(&self, widths: &[f32]) -> Vec<f32> {
        stretch_last(widths, self.width, PANEL_ROW_GAP)
    }
}

/// The whole panel, with `picker` filling the Browse dialog. Returns the
/// drawn size and a picked sample file.
#[allow(clippy::too_many_arguments)]
fn draw_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    cache: &mut WaveformCache,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    picker: SamplePicker,
) -> (egui::Vec2, SamplerPanelOutput) {
    let sample_path = handle.sample_path.lock_ignore_poison().clone();
    ensure_waveform_cache(cache, &sample_path);
    let status = poll_detect(cache, handle);
    if cache.detect.is_some() {
        ui.ctx().request_repaint();
    }
    // Asking starts the plugin's search; until it answers, ask again on a later frame.
    if cache.onsets.is_none() && cache.asset.is_some() {
        cache.onsets = track.sampler_onsets();
        if cache.onsets.is_none() {
            ui.ctx().request_repaint_after(ONSETS_POLL);
        }
    }
    let salt = Arc::as_ptr(handle) as usize;
    let scope = ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
        let sizes = RowSizes::measure(ui, salt);
        let wave_width = sizes.width + cache.extra.x;
        follow_width(cache, wave_width);
        refresh_peaks(cache, handle, bucket_count(wave_width));
        let picked = browse_for_sample(ui, handle, picker);
        let p = Panes {
            handle,
            salt,
            has_sample: cache.asset.is_some(),
            total_secs: cache_total_secs(cache),
            quarters_per_bar: meter.quarters_per_bar(),
            song_bpm: tempo_bpm,
            file_tempo: cache.file_tempo,
            detecting: cache.detect.is_some(),
            sending_to_kit: cache.sending_to_kit,
            detect_clicked: Default::default(),
        };

        let top = sizes.stretched(&sizes.top);
        ui.horizontal(|ui| {
            sample_pane(ui, &p, sizes.top_height, Some(top[0]));
            tune_pane(ui, &p, sizes.top_height, Some(top[1]));
            stretch_pane(ui, &p, sizes.top_height, Some(top[2]));
            envelope_pane(ui, &p, sizes.top_height, Some(top[3]));
            output_pane(ui, &p, sizes.top_height, Some(top[4]));
        });

        // One read of each per frame: the display, the lower row and the strip share them.
        let playhead = track.sampler_playhead();
        let selected = cache.slice_edit.selected;
        let mut view = p
            .slicer()
            .then(|| slice_pane::SliceView::read(track, &p, selected));
        let sounding = view.as_ref().and_then(|v| v.sounding(playhead));
        let waveform = draw_display(
            ui,
            &p,
            playhead,
            view.as_ref().map(|v| (v, sounding)),
            cache,
            sample_path.as_deref(),
            wave_width,
            tempo_bpm,
            meter,
        );

        let grid_clicked = mode_toggle(ui, &p, cache.snap_to_grid);
        // A switch this frame draws its row at once.
        let selected = cache.slice_edit.selected;
        if p.slicer() != view.is_some() {
            view = p
                .slicer()
                .then(|| slice_pane::SliceView::read(track, &p, selected));
        }
        // The Slice pane shows a selection made on the waveform this frame.
        if let Some(view) = &mut view {
            view.selected = selected;
        }
        let slice_status = view
            .as_ref()
            .and_then(|v| slice_status(cache, v.slices.as_ref()));
        let mut slice_actions = waveform.actions;
        let mut slice_clip = None;
        let mut send_to_kit = None;
        let clicks = ui
            .horizontal(|ui| {
                if let Some(view) = &view {
                    let widths = sizes.stretched(&sizes.slicer);
                    let row =
                        slice_pane::slicer_row(ui, &p, view, sizes.bottom_height, Some(&widths));
                    slice_actions.extend(row.actions);
                    slice_clip = row.to_midi_clip;
                    send_to_kit = (sample_path.clone())
                        .filter(|_| row.send_to_kit)
                        .map(|path| view.kit_send(path, slice_file_edits(handle)));
                    return LoopClicks {
                        grid: grid_clicked,
                        ..LoopClicks::default()
                    };
                }
                let bottom = sizes.stretched(&sizes.bottom);
                keys_pane(ui, &p, sizes.bottom_height, Some(bottom[0]));
                loop_pane(
                    ui,
                    &p,
                    sizes.bottom_height,
                    Some(bottom[1]),
                    cache.snap_to_grid,
                )
                .1
            })
            .inner;
        if p.detect_clicked.get() {
            start_detect(cache, handle);
        }
        apply_loop_clicks(&p, cache, clicks);
        // The keys at the panel's foot (Bram, 2026-10-31), under the panes.
        let strip = draw_strip(ui, &p, sizes.width, view.as_ref().map(|v| (v, sounding)));
        SamplerPanelOutput {
            browse: picked,
            held_strip_key: strip.or(waveform.held_key),
            status: status.or(slice_status),
            slice_actions,
            slice_clip,
            send_to_kit,
        }
    });
    (scope.response.rect.size(), scope.inner)
}

/// Playback | Slicer under the waveform, the Mode param. The Slicer needs a sample. The
/// whole-sample Reverse plays only in Playback (the Slicer reverses per slice), so with it on
/// a switch flips Play Start and Play End, in the same undo step, to keep the same audio
/// selected (plan 4.3). In Slicer mode the Grid snap (`grid`), which Playback keeps in its
/// Loop pane, stands beside them: whether it was clicked.
fn mode_toggle(ui: &mut egui::Ui, p: &Panes, grid: bool) -> bool {
    let Some(mode) = p.control("Mode") else {
        return false;
    };
    let was_slicer = p.slicer();
    let w = pill_width_for(ui, &["Playback", "Slicer"]);
    let grid_clicked = ui
        .horizontal(|ui| {
            control_choice_pill(ui, mode, 0, "Playback", w)
                .on_hover_text("Playback: every key plays the sample, from Root");
            let state = WidgetState::active_if(p.has_sample || was_slicer);
            widget_state_scope_why(ui, state, "Slicer: load a sample first", |ui| {
                control_choice_pill(ui, mode, 1, "Slicer", w)
                    .on_hover_text("Slicer: the sample cut into slices, each on its own key");
            });
            if !was_slicer {
                return false;
            }
            ui.add_space(COLUMN_GAP);
            let w = pill_width_for(ui, &[GRID_LABEL]);
            let active = WidgetState::active_if(p.has_sample);
            widget_state_scope(ui, active, |ui| grid_pill(ui, grid, w).clicked())
        })
        .inner;
    if p.slicer() != was_slicer && p.is_on("Reverse") {
        if let (Some(start), Some(end)) = (p.control("Play Start"), p.control("Play End")) {
            let (s, e) = (start.value.get(), end.value.get());
            crate::parameters::apply_user_edit(start, 1.0 - e);
            crate::parameters::apply_user_edit(end, 1.0 - s);
        }
    }
    grid_clicked
}

/// The Status bar line for what the Slicer's last resolve could not play: slices past the 64
/// it plays, slices above key 127. Each count is said when it changes to one above zero,
/// once, not every frame.
fn slice_status(
    cache: &mut WaveformCache,
    slices: Option<&crate::clap_host::SamplerSlices>,
) -> Option<String> {
    let slices = slices?;
    let counts = (slices.over_max, slices.keys_over_127);
    let said = std::mem::replace(&mut cache.said_slice_counts, counts);
    let mut lines = Vec::new();
    if counts.0 != said.0 && counts.0 > 0 {
        lines.push(format!(
            "Slicer: {} slices past the {} it plays were left out",
            counts.0,
            sample_asset::MAX_SLICES
        ));
    }
    if counts.1 != said.1 && counts.1 > 0 {
        lines.push(format!(
            "Slicer: {} slices lie above key 127 and have no key: lower the base key",
            counts.1
        ));
    }
    (!lines.is_empty()).then(|| lines.join(". "))
}

/// Mixes the play region of the cached sample to mono and detects its
/// pitch on a thread of its own; `poll_detect` picks the result up.
fn start_detect(cache: &mut WaveformCache, handle: &InstrumentHandle) {
    let Some(asset) = cache.asset.as_ref() else {
        return;
    };
    let frames = asset.frame_count();
    let fraction = |name: &str, default: f32| {
        find_control(&handle.controls, name).map_or(default, |c| c.value.get().clamp(0.0, 1.0))
    };
    let start = (fraction("Play Start", 0.0) * frames as f32) as usize;
    let end = ((fraction("Play End", 1.0) * frames as f32) as usize).min(frames);
    let channels = usize::from(asset.channels).max(1);
    let mono: Vec<f32> = (start..end.max(start))
        .map(|i| {
            (0..channels)
                .map(|c| asset.read_edited(c, i as i64))
                .sum::<f32>()
                / channels as f32
        })
        .collect();
    let rate = asset.sample_rate;
    cache.detect = OneShot::spawn("sampler-detect", None, move || {
        pitch_detect::detect_root(&mono, rate)
    })
    .ok();
}

/// A finished detection written to Root Key and Fine Tune (one frame, so
/// one undo step); the Status bar line it earns.
fn poll_detect(cache: &mut WaveformCache, handle: &InstrumentHandle) -> Option<String> {
    let result = match cache.detect.as_ref()?.poll() {
        JobPoll::Done(result) => result,
        JobPoll::Pending => return None,
        JobPoll::Lost => {
            cache.detect = None;
            return Some("Pitch detection failed".to_string());
        }
    };
    cache.detect = None;
    let Some(found) = result else {
        return Some("No clear pitch found".to_string());
    };
    let mut line = format!("Root: {}", apply_detected_root(&handle.controls, found));
    if !found.is_certain() {
        line.push_str(" (low confidence)");
    }
    Some(line)
}

/// Writes a detected pitch to Root Key and Fine Tune (the sample sits
/// `cents` above the note, so it tunes down by that much); returns the
/// note and cents as the Status bar names them. Detect and a sample load
/// both set the root through here.
pub(crate) fn apply_detected_root(
    controls: &[effects::EffectControl],
    found: pitch_detect::Detected,
) -> String {
    if let Some(root) = find_control(controls, "Root Key") {
        crate::parameters::apply_user_edit(root, f32::from(found.note));
    }
    if let Some(fine) = find_control(controls, "Fine Tune") {
        let value = (-found.cents).clamp(fine.min(), fine.max());
        crate::parameters::apply_user_edit(fine, value);
    }
    format!(
        "{} {:+.0} ct",
        crate::midi_clip::note_name_in_key(found.note, None),
        found.cents
    )
}

/// The piano strip at the panel's foot: a left-click plays (the key held,
/// returned), a right-click writes Root Key. In Playback dimmed while Key track is off,
/// but still live: the root is stored either way. In Slicer mode (`slices` and the sounding
/// one) the keys that hold a slice are tinted, the sounding slice's more, and Root, which
/// slices do not use, is neither shown nor set.
fn draw_strip(
    ui: &mut egui::Ui,
    p: &Panes,
    width: f32,
    slices: Option<(&slice_pane::SliceView, Option<usize>)>,
) -> Option<u8> {
    let root = p.control("Root Key");
    let current = root.map_or(ROOT_DEFAULT, |c| c.value.get()).round() as u8;
    // Key track is Playback's: a slice plays at its own pitch in Slicer mode.
    let tracking = p.control("Keyboard Tracking").is_none() || p.is_on("Keyboard Tracking");
    let tint = |note: u8| slices.and_then(|(view, sounding)| view.key_tint(note, sounding));
    let out = piano_strip(
        ui,
        egui::Id::new((p.salt, "piano_strip")),
        width,
        STRIP_HEIGHT,
        STRIP_RANGE,
        slices.is_none().then_some(current),
        !tracking && slices.is_none(),
        &tint,
    );
    if let (Some(root), Some(note)) = (root, out.set_root) {
        crate::parameters::apply_user_edit(root, f32::from(note));
    }
    out.held
}

/// The "Browse for Sample" pill and its dialog (the Drum Kit's
/// `BrowseDialog`); the file picked this frame, if any.
fn browse_for_sample(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    picker: SamplePicker,
) -> Option<PathBuf> {
    let dialog = BrowseDialog::new(ui, "sampler_sample_browser");
    if super::drumkit_ui::plain_pill_button(ui, BROWSE_LABEL, 0.0)
        .on_hover_text("Pick a sample file to load, the same as dropping it on the track")
        .clicked()
    {
        dialog.toggle(ui);
    }
    // Salted with the handle: two Sampler editors can each have one open.
    let viewport_id =
        egui::ViewportId::from_hash_of(("sampler_sample_browser", Arc::as_ptr(handle) as usize));
    let dir_id = ui.id().with("sampler_sample_browser_dir");
    dialog.show(ui, viewport_id, "Browse for Sample", |ui| {
        picker(ui, dir_id)
    })
}

/// Draws `add` (handed the salt and the panes' state to use) on the floor of `ui`'s
/// remaining height, its height measured first by an invisible run of `add` on a fixture
/// instrument, never the live one (lesson 14).
fn on_floor(ui: &mut egui::Ui, p: &Panes, add: impl Fn(&mut egui::Ui, usize, &Panes)) {
    thread_local! {
        static FIXTURE: Arc<InstrumentHandle> = probe_handle();
    }
    let mut probe = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(ui.available_rect_before_wrap())
            .layout(*ui.layout())
            .invisible(),
    );
    let height = FIXTURE.with(|fixture| {
        let fixture_panes = Panes {
            handle: fixture,
            salt: p.salt.wrapping_add(FLOOR_PROBE_SALT),
            has_sample: p.has_sample,
            total_secs: p.total_secs,
            quarters_per_bar: p.quarters_per_bar,
            song_bpm: p.song_bpm,
            file_tempo: p.file_tempo,
            detecting: p.detecting,
            sending_to_kit: p.sending_to_kit,
            detect_clicked: Default::default(),
        };
        add(&mut probe, fixture_panes.salt, &fixture_panes);
        probe.min_rect().height()
    });
    push_to_floor(ui, height, |ui| add(ui, p.salt, p));
}

/// A knob column's width: the knob's at `SAMPLER_KNOB_WIDTH_FACTOR`, or
/// the label's with a little room, whichever is wider (a wider label
/// would wrap).
fn knob_width(ui: &egui::Ui, label: &str, size: KnobSize) -> f32 {
    (text_width(ui, label, egui::TextStyle::Body) + 2.0 * KNOB_LABEL_ROOM)
        .max(size.px() * SAMPLER_KNOB_WIDTH_FACTOR)
        .ceil()
}

/// A labelled knob over `ctrl`, its column `knob_width` wide.
fn knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    ctrl: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    let width = knob_width(ui, label, size);
    labeled_knob_control_sized(ui, label, salt, ctrl, size, format, width / size.px());
}

/// Each pane below is `height` tall (`0.0`: its content's height) and
/// `width` wide (`None`: its content's width); each returns its rect.
///
/// Normalize, Swap L/R and Remove DC: one column.
fn sample_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Sample", height, width, |ui| {
        let labels = SAMPLE_TOGGLES.map(|(_, label, _)| label);
        let w = pill_width_for(ui, &labels);
        for (name, label, hover) in SAMPLE_TOGGLES {
            if let Some(c) = p.control(name) {
                toggle_pill(ui, c, label, w).on_hover_text(hover);
            }
        }
    })
    .0
}

/// Step (the Coarse Tune) over Fine, label-left rows of the small knob on the floor.
fn tune_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Tune", height, width, |ui| {
        on_floor(ui, p, |ui, salt, p| {
            let size = KnobSize::S;
            let w = label_knob_row_width(ui, &["Step", "Fine"], size);
            for (name, label, key, format) in [
                ("Coarse Tune", "Step", "coarse", STEP_FORMAT),
                ("Fine Tune", "Fine", "fine", FINE_FORMAT),
            ] {
                if let Some(c) = p.control(name) {
                    // Bipolar: untouched reads as no arc at 0, the way Pan does.
                    label_knob_row_with(ui, label, (salt, key), c, size, format, w, true);
                }
            }
        });
    })
    .0
}

/// The switch in the heading and the AHDSR cluster, on the floor.
fn envelope_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    // No "Envelope" control: the envelope always applies, with no switch.
    let on = p.control("Envelope").is_none() || p.is_on("Envelope");
    let content = |ui: &mut egui::Ui| {
        on_floor(ui, p, |ui, salt, p| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = ADSR_KNOB_SPACING;
                if let Some(indices) = adsr_indices(&p.handle.controls) {
                    draw_adsr_knob_cluster(
                        ui,
                        p.handle,
                        &indices,
                        salt,
                        AdsrLabels::Full,
                        SAMPLER_KNOB_WIDTH_FACTOR,
                    );
                }
            });
        });
    };
    match p.control("Envelope") {
        None => titled_pane(ui, "Envelope", height, width, content).0,
        Some(ctrl) => {
            let (rect, switch, ()) =
                titled_pane_with_switch(ui, "Envelope", on, height, width, content);
            if switch.clicked() {
                crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
            }
            switch.on_hover_text(
                "Enables AHDSR envelope shaping; off plays the entire sample at full level \
                 regardless of the AHDSR knobs, ignoring note-off (a MIDI note stopping never \
                 chokes it early)",
            );
            rect
        }
    }
}

/// Delay: the whole voice's start delay (sound and envelope together), on Hold's knob over
/// 0..1 s. It applies whatever the Envelope switch says.
fn delay_knob(ui: &mut egui::Ui, salt: impl std::hash::Hash, delay: &effects::EffectControl) {
    knob(
        ui,
        "Delay",
        salt,
        delay,
        KnobSize::L,
        KnobFormat::SecondsFromMs,
    );
}

/// Key track, Root, Detect, the whole-sample Reverse and Keep tempo (the Keys Keep Tempo
/// switch) stacked under the title; the pills take the Root row's width, measured on an invisible copy of the row.
/// Reverse and Keys keep tempo are playback settings: the Slicer reverses per slice and keeps
/// no keys' tempo, and this pane is drawn in Playback only.
fn keys_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Keys", height, width, |ui| {
        let salt = p.salt;
        let tracking_ctrl = p.control("Keyboard Tracking");
        // The plugin ignores Root while Key track is off.
        let tracking = tracking_ctrl.is_none_or(|c| c.value.get() >= 0.5);
        let root = p.control("Root Key");
        // The Root row's width; without Root, the widest label's pill.
        let row_w = match root {
            Some(root) => {
                let mut probe = invisible_probe(ui, ("sampler_root_row", salt));
                root_readout(&mut probe, root, tracking);
                probe.min_rect().width()
            }
            None => pill_width_for(
                ui,
                &["Key track", DETECT_LABEL, "Reverse", KEYS_KEEP_TEMPO_LABEL],
            ),
        };
        if let Some(c) = tracking_ctrl {
            toggle_pill(ui, c, "Key track", row_w).on_hover_text(
                "Keyboard Tracking: each key plays the sample transposed from Root; off, every \
                 key plays it at its own pitch",
            );
        }
        let Some(root) = root else {
            return;
        };
        root_readout(ui, root, tracking);
        widget_state_scope(ui, WidgetState::active_if(p.has_sample), |ui| {
            let response = button_pill(ui, DETECT_LABEL, p.detecting, row_w).on_hover_text(
                "Detect: estimate the sample's pitch and set Root and Fine so it plays in tune",
            );
            if response.clicked() && p.has_sample && !p.detecting {
                p.detect_clicked.set(true);
            }
        });
        if let Some(c) = p.control("Reverse") {
            toggle_pill(ui, c, "Reverse", row_w).on_hover_text("Play the sample backwards");
        }
        if let Some(keys) = p.control("Keys Keep Tempo") {
            // Only a stretched sample has a tempo to keep. The pane is drawn in Playback only,
            // where this applies.
            widget_state_scope(ui, WidgetState::active_if(p.stretching()), |ui| {
                toggle_pill(ui, keys, KEYS_KEEP_TEMPO_LABEL, row_w)
                    .on_hover_text(KEYS_KEEP_TEMPO_HINT);
            });
        }
    })
    .0
}

/// The Root Key as a note name ("C4") you drag in semitones; a double-click
/// resets it to middle C.
fn root_readout(ui: &mut egui::Ui, root: &effects::EffectControl, active: bool) {
    let (min, max) = (root.min(), root.max());
    let response = ui
        .horizontal(|ui| {
            ui.label("Root");
            ui.spacing_mut().interact_size.x = note_field_width(ui);
            super::widgets::control_drag_value(ui, root, active, |drag| note_drag(drag, min..=max))
        })
        .inner;
    if response.double_clicked() {
        response.surrender_focus();
        crate::parameters::apply_user_edit(root, ROOT_DEFAULT);
    }
    response.on_hover_text(
        "Root: the note that plays the sample at its own pitch (drag to change, \
         double-click for C4)",
    );
}

/// A note field's width: as wide for "C4" as for "G#-1", so dragging never widens its pane.
fn note_field_width(ui: &egui::Ui) -> f32 {
    let widest = (0..12u8)
        .map(|n| {
            text_width(
                ui,
                &crate::midi_clip::note_name_in_key(n, None),
                egui::TextStyle::Button,
            )
        })
        .fold(0.0, f32::max);
    widest + 2.0 * ui.spacing().button_padding.x
}

/// A field over a MIDI note in `range`, shown as its name and typed as a name or a number:
/// the Root readout and the Slicer's base key.
fn note_drag<N: egui::emath::Numeric>(
    drag: DragField<'_, N>,
    range: std::ops::RangeInclusive<f32>,
) -> DragField<'_, N> {
    drag.speed(0.1)
        .range(range)
        .custom_formatter(|v, _| {
            crate::midi_clip::note_name_in_key(v.round().clamp(0.0, 127.0) as u8, None)
        })
        .custom_parser(|text| parse_note_name(text).map(f64::from))
}

/// "C4", "f#3" or a bare MIDI number.
fn parse_note_name(text: &str) -> Option<u8> {
    let text = text.trim();
    if let Ok(n) = text.parse::<u8>() {
        return Some(n);
    }
    (0..=127u8).find(|n| crate::midi_clip::note_name_in_key(*n, None).eq_ignore_ascii_case(text))
}

/// Delay and Gain, the big knobs, on the floor, Gain at the pane's right edge.
fn output_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Output", height, width, |ui| {
        // The content's own width so far, before the floor row adds to it.
        let content_width = ui.min_rect().width();
        let inner = width.map(|w| w - super::widgets::pane_horizontal_margins());
        on_floor(ui, p, |ui, salt, p| {
            ui.horizontal(|ui| {
                let Some(gain) = p.control("Output Gain") else {
                    return;
                };
                let delay = p.control("Start Delay");
                let gain_w = knob_width(ui, "Gain", KnobSize::L);
                let delay_w = delay.map_or(0.0, |_| {
                    knob_width(ui, "Delay", KnobSize::L) + ui.spacing().item_spacing.x
                });
                ui.add_space((inner.unwrap_or(content_width) - gain_w - delay_w).max(0.0));
                if let Some(delay) = delay {
                    delay_knob(ui, (salt, "delay"), delay);
                }
                knob(ui, "Gain", (salt, "gain"), gain, KnobSize::L, db_format(1));
            });
        });
    })
    .0
}

/// What the Loop pane's buttons asked for this frame.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct LoopClicks {
    /// The header switch.
    switch: bool,
    grid: bool,
    start_to_zero: bool,
    end_to_zero: bool,
}

/// The switch in the heading (Loop Mode Off or not), then three columns: the modes Forward,
/// Fwd + release and Ping-Pong stacked; Grid, Start→0 and End→0 stacked; Xfade on the floor.
/// With the loop off the whole content is inactive, as the Stretch pane's is; Start/End→0
/// are inactive without a sample too.
fn loop_pane(
    ui: &mut egui::Ui,
    p: &Panes,
    height: f32,
    width: Option<f32>,
    snap_to_grid: bool,
) -> (egui::Rect, LoopClicks) {
    let snaps_on = WidgetState::active_if(p.has_sample);
    let content = |ui: &mut egui::Ui| {
        let mut clicks = LoopClicks::default();
        // Every column runs down to the pane's floor, so Xfade's can stand on it.
        let floor = ui.available_height().max(0.0);
        ui.horizontal_top(|ui| {
            if let Some(mode) = p.control("Loop Mode") {
                let labels = LOOP_MODE_PILLS.map(|pill| pill.label);
                let w = pill_width_for(ui, &labels);
                column(ui, w, floor, |ui| {
                    control_pills(ui, mode, &LOOP_MODE_PILLS, w)
                });
                ui.add_space(COLUMN_GAP);
            }
            let w = pill_width_for(ui, &[GRID_LABEL, START_ZERO_LABEL, END_ZERO_LABEL]);
            column(ui, w, floor, |ui| {
                clicks.grid = grid_pill(ui, snap_to_grid, w).clicked();
                widget_state_scope(ui, snaps_on, |ui| {
                    clicks.start_to_zero = button_pill(ui, START_ZERO_LABEL, false, w)
                        .on_hover_text("Move Loop Start to the nearest zero crossing")
                        .clicked();
                    clicks.end_to_zero = button_pill(ui, END_ZERO_LABEL, false, w)
                        .on_hover_text("Move Loop End to the nearest zero crossing")
                        .clicked();
                });
            });
            if p.control("Loop Crossfade").is_some() {
                ui.add_space(COLUMN_GAP);
                column(ui, knob_width(ui, "Xfade", KnobSize::M), floor, |ui| {
                    on_floor(ui, p, |ui, salt, p| {
                        let Some(xfade) = p.control("Loop Crossfade") else {
                            return;
                        };
                        knob(
                            ui,
                            "Xfade",
                            (salt, "xfade"),
                            xfade,
                            KnobSize::M,
                            percent_of_control(xfade),
                        );
                    });
                });
            }
        });
        clicks
    };
    if p.control("Loop Mode").is_none() {
        return titled_pane(ui, "Loop", height, width, content);
    }
    let (rect, switch, mut clicks) =
        titled_pane_with_switch(ui, "Loop", p.loop_on(), height, width, content);
    clicks.switch = switch.clicked();
    switch.on_hover_text(
        "Loop on or off; switching on plays the last loop mode used (Forward at first)",
    );
    (rect, clicks)
}

/// The panel's Grid snap (`WaveformCache::snap_to_grid`), in Playback's Loop pane and beside
/// the mode toggle in Slicer mode: one state, one pill.
fn grid_pill(ui: &mut egui::Ui, on: bool, width: f32) -> egui::Response {
    button_pill(ui, GRID_LABEL, on, width).on_hover_text(
        "Grid: snap dragged markers and slice points to the nearest beat of the tempo grid \
         (independent of the main window's Snap to Grid)",
    )
}

/// A top-down column `width` wide and `height` tall (`0.0`: its content's height), for a
/// pane laid out in columns.
fn column(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::top_down(egui::Align::Min),
        add,
    );
}

/// The Stretch pane: the switch in the heading, the Length the play region fills, whether
/// drum hits keep their attack, and, for a file that states its tempo, what Stretch makes of
/// it.
fn stretch_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    let on = p.stretching();
    let content = |ui: &mut egui::Ui| {
        // Room for "Was 000, now 000 BPM"; a longer line is cut short, its hover whole.
        let row_w = length_row_width(ui).max(
            crate::ui::widgets::text_width_in_font(
                ui,
                "Was 000, now 000 BPM",
                &crate::fonts::small_font(),
            )
            .ceil(),
        );
        if let Some(tempo) = p.control("Sample Tempo") {
            length_row(ui, p, tempo, "stretch_length", row_w);
        }
        if let Some(keep) = p.control("Keep Onsets") {
            toggle_pill(
                ui,
                keep,
                "Keep onsets",
                pill_width_for(ui, &["Keep onsets"]),
            )
            .on_hover_text("Keep drum hits sharp: each hit plays unstretched");
        }
        if let Some(line) = p.file_tempo_line() {
            ui.scope(|ui| {
                ui.set_max_width(row_w);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&line)
                            .weak()
                            .font(crate::fonts::small_font()),
                    )
                    .truncate(),
                )
                .on_hover_text(line);
            });
        }
    };
    let Some(ctrl) = p.control("Stretch") else {
        return titled_pane(ui, "Stretch", height, width, content).0;
    };
    let (rect, switch, ()) = titled_pane_with_switch(ui, "Stretch", on, height, width, content);
    if switch.clicked() {
        crate::parameters::apply_user_edit(ctrl, if on { 0.0 } else { 1.0 });
    }
    switch.on_hover_text(
        "Stretch fits the sample to the song tempo at the root key; other keys change speed \
         with pitch, tape style, unless Keys keep tempo is on",
    );
    rect
}

/// The row's width: the label, the longest length text and the knob.
fn length_row_width(ui: &egui::Ui) -> f32 {
    let text = |t: &str| text_width(ui, t, egui::TextStyle::Body);
    (text(LENGTH_LABEL) + text("0.00 bars") + LENGTH_KNOB.px() + 2.0 * ui.spacing().item_spacing.x)
        .ceil()
}

/// The Length row, the Stretch pane's and the Slicer's Beats: how many bars of the song the play
/// region fills at the Sample Tempo, as text with a knob flush right. The knob edits the bars and
/// writes the tempo that makes the region that long; it snaps to `LENGTH_LADDER` (to whole beats
/// with the precision key held), stops at the tempo range's ends and, double-clicked, goes to the
/// automatic length. Inactive while the region is empty.
fn length_row(
    ui: &mut egui::Ui,
    p: &Panes,
    tempo: &effects::EffectControl,
    salt: &str,
    width: f32,
) {
    let (region_secs, qpb) = (p.region_secs(), p.quarters_per_bar);
    let bars_at = |bpm: f32| sample_bars(region_secs, bpm, qpb);
    let bars = bars_at(tempo.value.get());
    let range = bars_at(tempo.min()).zip(bars_at(tempo.max()));
    let live = bars.zip(range);
    let automatic = bars_at(
        (crate::app_samples::automatic_tempo(
            p.file_tempo,
            f64::from(region_secs),
            f64::from(p.song_bpm),
            qpb,
        ) as f32)
            .clamp(tempo.min(), tempo.max()),
    );
    let id = egui::Id::new((p.salt, salt));
    let state = WidgetState::active_if(live.is_some());
    widget_state_scope_why(ui, state, "The play region is empty", |ui| {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(width, LENGTH_KNOB.px()), egui::Sense::hover());
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row.label(LENGTH_LABEL);
        row.weak(bars.map_or("\u{2013}".to_string(), bars_text));
        let (bars, (lo, hi)) = live.unwrap_or((1.0, (0.25, 32.0)));
        let whole_beats = fine_scale(&row) < 1.0;
        // The unsnapped position of a drag, or a step finer than the ladder could never be
        // crossed: kept while it still snaps to the shown length.
        let raw_id = id.with("raw");
        let raw = row
            .memory(|m| m.data.get_temp::<f64>(raw_id))
            .filter(|raw| same_bars(snap_length(*raw, (lo, hi), qpb, whole_beats), bars))
            .unwrap_or(bars);
        let knob = ValueKnob {
            id,
            range: (lo as f32, hi as f32),
            default: automatic.map_or(bars as f32, |a| a as f32),
            format: KnobFormat::LogRaw {
                decimals: 2,
                suffix: " bars",
            },
            hover: "How many bars of the song the sample fills. Double-click for the automatic \
                    length.",
            accent: row.visuals().selection.bg_fill,
            size: LENGTH_KNOB,
            value_in_centre: false,
            label: None,
        };
        let (edit, _) = row
            .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                knob.show(ui, raw as f32)
            })
            .inner;
        let Some((edited, edge)) = edit else { return };
        // A drag or a wheel notch snaps; a double-click or a typed value is taken as it is.
        let exact = matches!(edge, crate::edit_history::GestureEdge::Instant);
        let edited = f64::from(edited).clamp(lo, hi);
        row.memory_mut(|m| m.data.insert_temp(raw_id, edited));
        let target = if exact {
            edited
        } else {
            snap_length(edited, (lo, hi), qpb, whole_beats)
        };
        if !same_bars(target, bars) {
            let bpm = crate::time::bpm_spanning(target * qpb, f64::from(region_secs)) as f32;
            crate::parameters::apply_user_edit(tempo, bpm.clamp(tempo.min(), tempo.max()));
        }
    });
}

fn same_bars(a: f64, b: f64) -> bool {
    (a / b - 1.0).abs() < 1e-4
}

/// `bars` as the nearest length the Length knob stops at inside `(lo, hi)`: a step of the ladder,
/// or with `whole_beats` a whole number of beats (`quarters_per_bar` to a bar). Where none fits
/// the range, `bars` held to it.
fn snap_length(bars: f64, (lo, hi): (f64, f64), quarters_per_bar: f64, whole_beats: bool) -> f64 {
    let held = bars.clamp(lo, hi);
    if whole_beats {
        let (first, last) = (
            (lo * quarters_per_bar - 1e-6).ceil().max(1.0),
            (hi * quarters_per_bar + 1e-6).floor(),
        );
        return if first <= last {
            (held * quarters_per_bar).round().clamp(first, last) / quarters_per_bar
        } else {
            held
        };
    }
    LENGTH_LADDER
        .into_iter()
        .filter(|step| (lo * (1.0 - 1e-6)..=hi * (1.0 + 1e-6)).contains(step))
        .min_by(|a, b| (a / held).ln().abs().total_cmp(&(b / held).ln().abs()))
        .unwrap_or(held)
}

/// Switching a loop on while it still spans the whole sample and the play
/// region does not: the loop becomes the play region (Simpler's default).
fn loop_takes_play_region(p: &Panes) {
    let (Some(ps), Some(pe), Some(ls), Some(le)) = (
        p.control("Play Start"),
        p.control("Play End"),
        p.control("Loop Start"),
        p.control("Loop End"),
    ) else {
        return;
    };
    let (play_start, play_end) = (ps.value.get(), pe.value.get());
    if ls.value.get() == 0.0 && le.value.get() == 1.0 && (play_start != 0.0 || play_end != 1.0) {
        crate::parameters::apply_user_edit(ls, play_start);
        crate::parameters::apply_user_edit(le, play_end);
    }
}

/// Applies the Loop pane's clicks: the header switch (off, or back on in the remembered mode),
/// the Grid snap, the panel's own (independent of the transport's), and Start/End→0, which
/// move a loop point to the nearest zero crossing of the edit-applied sample.
fn apply_loop_clicks(p: &Panes, cache: &mut WaveformCache, clicks: LoopClicks) {
    if clicks.grid {
        cache.snap_to_grid = !cache.snap_to_grid;
    }
    if let Some(mode) = p.control("Loop Mode") {
        // Read after this frame's pill click, and whatever set it (automation, a load).
        if p.loop_on() {
            cache.last_loop_mode = Some(mode.value.get());
        }
        if clicks.switch {
            if p.loop_on() {
                crate::parameters::apply_user_edit(mode, LOOP_OFF);
            } else {
                crate::parameters::apply_user_edit(
                    mode,
                    cache.last_loop_mode.unwrap_or(LOOP_FORWARD),
                );
                loop_takes_play_region(p);
            }
        }
    }
    let (Some(loop_start), Some(loop_end), Some(asset)) = (
        p.control("Loop Start"),
        p.control("Loop End"),
        cache.asset.as_ref(),
    ) else {
        return;
    };
    let frame_count = asset.frame_count();
    if frame_count == 0 {
        return;
    }
    let start = loop_start.value.get().clamp(0.0, 1.0);
    let end = loop_end.value.get().clamp(0.0, 1.0);
    let snapped = |frac: f32| {
        let from = (frac * frame_count as f32).round() as usize;
        let at = sample_asset::snap_to_zero_crossing(asset, 0, from, ZERO_CROSSING_SEARCH_RADIUS);
        (at as f32 / frame_count as f32).clamp(0.0, 1.0)
    };
    if clicks.start_to_zero {
        crate::parameters::apply_user_edit(loop_start, snapped(start).min(end));
    }
    if clicks.end_to_zero {
        crate::parameters::apply_user_edit(loop_end, snapped(end).max(start));
    }
}

/// Rounds a whole-sample position to the nearest tempo-grid beat;
/// unchanged with nothing loaded or a non-positive tempo.
fn snap_frac_to_grid(whole_frac: f32, total_secs: f32, tempo_bpm: f32) -> f32 {
    if total_secs <= 0.0 || tempo_bpm <= 0.0 {
        return whole_frac;
    }
    let time_secs = whole_frac * total_secs;
    let beat = crate::time::beat_at_seconds_f32(time_secs, tempo_bpm).round();
    let snapped_secs = crate::time::seconds_at_beat_f32(beat, tempo_bpm);
    (snapped_secs / total_secs).clamp(0.0, 1.0)
}

/// Where a dragged marker may snap, in the order `marker_snap` tries them.
struct SnapSources<'a> {
    /// Onset positions as whole-sample fractions.
    onsets: &'a [f32],
    /// How close an onset must be to win: 6 px at the current zoom, as a
    /// whole-sample fraction.
    onset_radius_frac: f32,
    /// `(total_secs, tempo_bpm)` while Grid is on.
    grid: Option<(f32, f32)>,
    /// The sample whose zero crossings the marker falls back to.
    zero: Option<&'a sample_asset::SampleAsset>,
}

/// The one snap rule of every marker: free (the snap-bypass key) stays put;
/// else a near onset; else the tempo grid; else the nearest zero crossing.
fn marker_snap(frac: f32, sources: &SnapSources, mods_free: bool) -> f32 {
    if mods_free {
        return frac;
    }
    let near_onset = sources
        .onsets
        .iter()
        .copied()
        .filter(|o| (o - frac).abs() <= sources.onset_radius_frac)
        .min_by(|a, b| (a - frac).abs().total_cmp(&(b - frac).abs()));
    if let Some(onset) = near_onset {
        return onset;
    }
    if let Some((total_secs, tempo_bpm)) = sources.grid {
        return snap_frac_to_grid(frac, total_secs, tempo_bpm);
    }
    if let Some(asset) = sources.zero {
        let frame_count = asset.frame_count();
        if frame_count > 0 {
            let from = (frac * frame_count as f32).round() as usize;
            let at =
                sample_asset::snap_to_zero_crossing(asset, 0, from, ZERO_CROSSING_SEARCH_RADIUS);
            return (at as f32 / frame_count as f32).clamp(0.0, 1.0);
        }
    }
    frac
}

/// The veil over the waveform where no key plays: outside the play region, and a slice
/// switched off.
fn unplayed_dim(visuals: &egui::Visuals) -> egui::Color32 {
    visuals.panel_fill.gamma_multiply(0.55)
}

/// The info strip (file name, length), the waveform `width` wide (the
/// original dimmed, edited on top, dimmed again outside the play region),
/// the play and loop markers and crossfade region, the envelope overlay, a playhead, and the scrollbar;
/// in Slicer mode the slices (`slices`, the sounding one) and their gestures, with no loop
/// markers (slices do not loop). Loop params are `0.0..=1.0` fractions of the sample, the
/// plot's own x-axis.
#[allow(clippy::too_many_arguments)]
fn draw_display(
    ui: &mut egui::Ui,
    p: &Panes,
    playhead: Option<f32>,
    slices: Option<(&slice_pane::SliceView, Option<usize>)>,
    cache: &mut WaveformCache,
    sample_path: Option<&Path>,
    width: f32,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
) -> slice_pane::WaveformEdits {
    let total_secs = cache_total_secs(cache);
    let fraction = |name: &str, default: f32| p.control(name).map_or(default, |c| c.value.get());
    let region_secs = total_secs * (fraction("Play End", 1.0) - fraction("Play Start", 0.0));
    // The sample's own tempo is the one store; the song's only when the
    // plugin has none.
    let sample_bpm = p
        .control("Sample Tempo")
        .map_or(tempo_bpm, |c| c.value.get());
    let tempo_text = tempo_label(
        sample_bpm,
        sample_bars(region_secs, sample_bpm, meter.quarters_per_bar()),
    );
    let repitch = p.stretching() && p.is_on("Keyboard Tracking") && !p.is_on("Keys Keep Tempo");
    let grid_bpm = grid_tempo(p.grid_follows_sample_tempo(), sample_bpm, tempo_bpm);
    // Its room now, its text once the slices' gestures have said which point is pointed at.
    let strip = InfoStrip {
        rect: ui
            .allocate_exact_size(
                egui::vec2(width, ui.text_style_height(&egui::TextStyle::Body)),
                egui::Sense::hover(),
            )
            .0,
        path: sample_path.filter(|_| cache.asset.is_some()),
        bars_tempo: tempo_text,
        repitch,
        total_secs,
    };
    let view = WaveView::begin(
        ui,
        width,
        WAVEFORM_EDITOR_HEIGHT + cache.extra.y,
        total_secs,
        &mut cache.scroll_secs,
        &mut cache.visible_secs,
    );
    let plot_rect = view.rect;

    if cache.raw_peaks.is_empty() {
        view.empty_text(ui, EMPTY_TEXT);
    } else {
        view.tempo_grid(
            ui,
            &crate::tempo_map::TempoMap::flat(f64::from(grid_bpm)),
            meter,
        );
        // Plain light grey, not the plugin's accent: `inactive.fg_stroke`
        // is what the accent takeover repurposes for knob rings and pill
        // borders; `noninteractive.fg_stroke` is never touched by it.
        let trace = ui.visuals().widgets.noninteractive.fg_stroke.color;
        waveform_peaks_ui(
            ui,
            plot_rect,
            &cache.raw_peaks,
            name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
        );
        waveform_peaks_ui(ui, plot_rect, &cache.edited_peaks, trace);
        waveform_rms_ui(
            ui,
            plot_rect,
            &cache.edited_peaks,
            &cache.edited_rms,
            name_color::lighten_toward_white(trace, 0.35),
        );
    }

    // Always reserved, so loading a sample never changes the panel's size.
    waveform_scrollbar(
        ui,
        width,
        (Arc::as_ptr(p.handle), "waveform_scrollbar"),
        total_secs,
        cache.visible_secs,
        &mut cache.scroll_secs,
    );

    let colors = theme::palette();
    let (Some(loop_start), Some(loop_end), Some(crossfade), Some(play_start), Some(play_end)) = (
        p.control("Loop Start"),
        p.control("Loop End"),
        p.control("Loop Crossfade"),
        p.control("Play Start"),
        p.control("Play End"),
    ) else {
        strip.paint(ui, None);
        return slice_pane::WaveformEdits::default();
    };
    let frame_count = cache
        .asset
        .as_ref()
        .map_or(NO_SAMPLE_FRAMES, |a| a.frame_count());
    // Drawn at the heard positions; a drag edits the set ones (`EffectControl::rebased`).
    let drawn = sample_asset::MarkerSet {
        play_start: super::widgets::heard_shown(ui, play_start),
        play_end: super::widgets::heard_shown(ui, play_end),
        loop_start: super::widgets::heard_shown(ui, loop_start),
        loop_end: super::widgets::heard_shown(ui, loop_end),
    };
    let set = drawn.clamped(frame_count);
    let (start, end) = (set.loop_start, set.loop_end);
    let loop_len = (end - start).max(0.0);
    let crossfade_frac = super::widgets::heard_shown(ui, crossfade).clamp(0.0, 1.0) * loop_len;
    let loop_on = p.loop_on();
    // With Loop Off the markers and crossfade are grey and inert.
    let grey = inactive_look(ui.visuals()).text;
    let (marker_color, region_color) = if loop_on {
        (
            colors.loop_point,
            colors.waveform_selected.gamma_multiply(0.5),
        )
    } else {
        (grey, grey.gamma_multiply(0.3))
    };

    // Under the dimming, which then covers the strength marks outside the play region too.
    if let Some((slices, sounding)) = slices.filter(|_| !cache.raw_peaks.is_empty()) {
        let onsets = cache.onsets.as_deref().unwrap_or_default();
        slice_pane::draw_on_waveform(ui, &view, slices, onsets, sounding);
    }
    // What lies outside the play region never sounds: dimmed over the peaks.
    if !cache.raw_peaks.is_empty() {
        let dim = unplayed_dim(ui.visuals());
        waveform_region_ui(
            ui,
            plot_rect,
            0.0,
            view.visible_frac_of(set.play_start),
            dim,
        );
        waveform_region_ui(ui, plot_rect, view.visible_frac_of(set.play_end), 1.0, dim);
    }

    if loop_len > 0.0 && crossfade_frac > 0.0 && !p.slicer() {
        waveform_region_ui(
            ui,
            plot_rect,
            view.visible_frac_of(end - crossfade_frac),
            view.visible_frac_of(end),
            region_color,
        );
    }

    // The envelope at its real configured duration (A+H+D+R seconds),
    // not stretched to the sample; Release starts as Decay ends since a
    // static preview has no note-off. Anchored at the sample's start and
    // mapped like the grid, so zoom/pan move it in step.
    let envelope_on = p.control("Envelope").is_none() || p.is_on("Envelope");
    if envelope_on && total_secs > 0.0 {
        if let Some(params) = read_adsr_params(ui, p.handle) {
            let visible_points = envelope_visible_points(
                params,
                view.scroll_secs,
                view.visible_secs,
                bucket_count(width),
            );
            envelope_curve_overlay_ui(
                ui,
                plot_rect,
                &visible_points,
                colors.playhead.gamma_multiply(0.8),
            );
        }
    }

    let start_id = egui::Id::new((Arc::as_ptr(p.handle), "loop_start_marker"));
    let end_id = egui::Id::new((Arc::as_ptr(p.handle), "loop_end_marker"));
    let body_id = egui::Id::new((Arc::as_ptr(p.handle), "loop_body"));
    let play_start_id = egui::Id::new((Arc::as_ptr(p.handle), "play_start_marker"));
    let play_end_id = egui::Id::new((Arc::as_ptr(p.handle), "play_end_marker"));
    // The one snap-bypass rule of every editor (`Controls::snap`).
    let free = ui.input(|i| !crate::controls::current().snap(true, &i.modifiers));
    let gap = 1.0 / frame_count.max(1) as f32;
    let secs_per_px_frac = if total_secs > 0.0 {
        view.visible_secs / total_secs / plot_rect.width().max(1.0)
    } else {
        0.0
    };
    let onsets = snap_onsets(
        cache.onsets.as_deref().unwrap_or_default(),
        p.is_on("Reverse") && !p.slicer(),
    );
    // Only while a marker or a slice point is held: where it would snap to.
    if cache.raw_drag.is_some() || cache.slice_edit.dragging() {
        for &onset in &onsets {
            let tick = colors.onset_tick;
            view.tick(ui, onset, MarkerBand::Upper, ONSET_TICK_HEIGHT, tick);
        }
    }
    let sources = SnapSources {
        onsets: &onsets,
        onset_radius_frac: ONSET_SNAP_PX * secs_per_px_frac,
        grid: cache.snap_to_grid.then_some((total_secs, grid_bpm)),
        zero: cache.asset.as_ref(),
    };
    let raw_drag = &mut cache.raw_drag;
    // The snapped position for a marker reported at `dragged` while it
    // sits at `current`: the step is added to the unsnapped anchor.
    let mut drag = |id: egui::Id, current: f32, dragged: f32| {
        let raw = match *raw_drag {
            Some((held, raw)) if held == id => raw + (dragged - current),
            _ => dragged,
        };
        *raw_drag = Some((id, raw));
        marker_snap(raw, &sources, free)
    };
    let mut next = set;
    let mut edited = false;
    // In a child over the plot, never allocated: a scope's allocation
    // would add a row gap only while Loop is Off. Play markers grab in the
    // upper half, loop markers in the lower, so coincident ones both stay
    // reachable.
    let mut markers = ui.new_child(egui::UiBuilder::new().max_rect(plot_rect));
    // Before the play markers, which are then over the slice lines' zones and win there.
    let edits = match slices.filter(|_| !cache.raw_peaks.is_empty()) {
        Some((slices, _)) => slice_pane::edit_on_waveform(
            &mut markers,
            &view,
            slices,
            &mut cache.slice_edit,
            &|frac| marker_snap(frac, &sources, free),
            Arc::as_ptr(p.handle) as usize,
        ),
        None => slice_pane::WaveformEdits::default(),
    };
    // Live with Loop Off too: the play region is not the loop's.
    let play_color = colors.play_marker;
    if let Some(dragged) = view.marker_in(
        &mut markers,
        play_start_id,
        set.play_start,
        play_color,
        &p.slicer_lag("Play Start (drag)"),
        MarkerBand::Upper,
    ) {
        next.play_start = drag(play_start_id, set.play_start, dragged).min(set.play_end - gap);
        edited = true;
    }
    if let Some(dragged) = view.marker_in(
        &mut markers,
        play_end_id,
        set.play_end,
        play_color,
        &p.slicer_lag("Play End (drag)"),
        MarkerBand::Upper,
    ) {
        next.play_end = drag(play_end_id, set.play_end, dragged).max(set.play_start + gap);
        edited = true;
    }
    // Slices do not loop: in Slicer mode there are no loop markers to draw or grab.
    if !p.slicer() {
        widget_state_scope(&mut markers, WidgetState::active_if(loop_on), |ui| {
            if loop_on && secs_per_px_frac > 0.0 {
                let x_of = |frac: f32| {
                    plot_rect.left()
                        + view.visible_frac_of(frac).clamp(0.0, 1.0) * plot_rect.width()
                };
                let body = egui::Rect::from_min_max(
                    egui::pos2(x_of(start) + MARKER_GRAB_HALF_WIDTH, plot_rect.top()),
                    egui::pos2(x_of(end) - MARKER_GRAB_HALF_WIDTH, plot_rect.bottom()),
                );
                if body.width() > 0.0 {
                    let response = ui
                        .interact(body, body_id, egui::Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    if response.dragged_by(egui::PointerButton::Primary) {
                        let moved =
                            start + response.drag_delta().x * fine_scale(ui) * secs_per_px_frac;
                        let new_start = drag(body_id, start, moved)
                            .min(set.play_end - loop_len)
                            .max(set.play_start);
                        next.loop_start = new_start;
                        next.loop_end = new_start + loop_len;
                        edited = true;
                    }
                }
            }
            if let Some(dragged) = view.marker_in(
                ui,
                start_id,
                start,
                marker_color,
                "Loop Start (drag)",
                MarkerBand::Lower,
            ) {
                next.loop_start = drag(start_id, start, dragged).min(end - gap);
                edited = true;
            }
            if let Some(dragged) = view.marker_in(
                ui,
                end_id,
                end,
                marker_color,
                "Loop End (drag)",
                MarkerBand::Lower,
            ) {
                next.loop_end = drag(end_id, end, dragged).max(start + gap);
                edited = true;
            }
        });
    }
    if edited {
        let next = next.clamped(frame_count);
        for (control, old, new) in [
            (play_start, drawn.play_start, next.play_start),
            (play_end, drawn.play_end, next.play_end),
            (loop_start, drawn.loop_start, next.loop_start),
            (loop_end, drawn.loop_end, next.loop_end),
        ] {
            if new != old {
                crate::parameters::apply_user_edit(control, control.rebased(old, new));
            }
        }
    }
    if !ui.input(|i| i.pointer.any_down()) {
        cache.raw_drag = None;
    }

    let readout = slices
        .zip(edits.pointed)
        .and_then(|((view, _), (number, at))| view.timing_readout(number, at));
    strip.paint(ui, readout.as_deref());

    // A live playhead from the plugin's playhead extension; repaint
    // continuously while a voice is active.
    if let Some(position) = playhead {
        let position_visible = view.visible_frac_of(position);
        if WaveView::in_view(position_visible) {
            waveform_playhead_ui(ui, plot_rect, position_visible, colors.playhead);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    edits
}

/// The tempo the waveform's grid lines and the Grid snap use, one value for both.
fn grid_tempo(follows_sample: bool, sample_bpm: f32, song_bpm: f32) -> f32 {
    if follows_sample {
        sample_bpm
    } else {
        song_bpm
    }
}

/// Bars in `region_secs` at `bpm` (quarters a minute) in bars of
/// `quarters_per_bar`; none for an empty region.
fn sample_bars(region_secs: f32, bpm: f32, quarters_per_bar: f64) -> Option<f64> {
    let bars =
        crate::tempo_estimate::bars_at(f64::from(region_secs), f64::from(bpm), quarters_per_bar);
    (bars.is_finite() && bars > 0.0).then_some(bars)
}

/// A bar count to two decimals without trailing zeros: "2", "0.5".
fn format_bars(bars: f64) -> String {
    ((bars * 100.0).round() / 100.0).to_string()
}

/// "2 bars", "1 bar".
fn bars_text(bars: f64) -> String {
    let unit = if (bars - 1.0).abs() < 0.005 {
        "bar"
    } else {
        "bars"
    };
    format!("{} {unit}", format_bars(bars))
}

/// "2 bars · 100.0 BPM" (the bars when the region has any).
fn tempo_label(bpm: f32, bars: Option<f64>) -> String {
    match bars {
        Some(bars) => format!("{} \u{b7} {bpm:.1} BPM", bars_text(bars)),
        None => format!("{bpm:.1} BPM"),
    }
}

/// One text line over the waveform: the file name left (in Slicer mode the timing readout
/// in its place while a slice point is pointed at or dragged), then the bars and tempo and
/// the length right; empty with nothing loaded.
struct InfoStrip<'a> {
    rect: egui::Rect,
    path: Option<&'a Path>,
    bars_tempo: String,
    repitch: bool,
    total_secs: f32,
}

impl InfoStrip<'_> {
    fn paint(&self, ui: &egui::Ui, readout: Option<&str>) {
        let rect = self.rect;
        let Some(path) = self.path else {
            return;
        };
        let font = egui::TextStyle::Body.resolve(ui.style());
        let color = ui.visuals().text_color();
        let length = format!("{:.2} s", self.total_secs);
        let length_width = text_width(ui, &length, egui::TextStyle::Body);
        ui.painter().text(
            rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            length,
            font.clone(),
            color,
        );
        let label = &self.bars_tempo;
        let mut taken = length_width;
        let label_width = text_width(ui, label, egui::TextStyle::Body);
        // The repitch note follows the tempo in the weak colour.
        let mut label_right = length_width + 12.0;
        if self.repitch {
            let note_width = text_width(ui, REPITCH_NOTE, egui::TextStyle::Body);
            ui.painter().text(
                rect.right_center() - egui::vec2(label_right, 0.0),
                egui::Align2::RIGHT_CENTER,
                REPITCH_NOTE,
                font.clone(),
                ui.visuals().weak_text_color(),
            );
            label_right += note_width;
            taken += note_width;
        }
        ui.painter().text(
            rect.right_center() - egui::vec2(label_right, 0.0),
            egui::Align2::RIGHT_CENTER,
            label,
            font.clone(),
            color,
        );
        taken += label_width + 12.0;
        // The name (or the readout) cut to the room left of them.
        let left = match readout {
            Some(readout) => readout.to_string(),
            None => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        };
        let mut job = egui::text::LayoutJob::simple_singleline(left, font, color);
        job.wrap =
            egui::text::TextWrapping::truncate_at_width((rect.width() - taken - 8.0).max(0.0));
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(rect.left_top(), galley, color);
    }
}

/// The panel's whole size, laid out once headless on the probe controls
/// (`StyleGuideAndTips.md` section 5), plus the safety margin. Constant:
/// nothing in the panel changes size with its values or a sample.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.measure(|ui| {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let mut cache = WaveformCache::default();
        let (size, _) = draw_panel(
            ui,
            &handle,
            &track,
            &mut cache,
            120.0,
            Default::default(),
            pick_sample_file,
        );
        size + egui::Vec2::splat(super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN)
    })
}

/// A handle around `probe_controls`, for measuring and testing the panel.
fn probe_handle() -> Arc<InstrumentHandle> {
    super::panel_probe::probe_instrument_handle(
        crate::BUNDLED_SAMPLER_ID,
        "Sampler",
        probe_controls(),
    )
}

/// The params the panel draws, as the plugin declares them (Polyphony
/// stays on the Generic tab).
fn probe_controls() -> Vec<effects::EffectControl> {
    probe_controls_from([
        ("Root Key", 0.0, 127.0, 60.0),
        ("Keyboard Tracking", 0.0, 1.0, 1.0),
        ("Coarse Tune", -48.0, 48.0, 0.0),
        ("Fine Tune", -100.0, 100.0, 0.0),
        ("Interpolation", 0.0, 2.0, 2.0),
        ("Attack", 0.0, 32_000.0, 0.0),
        ("Attack Tension", -1.0, 1.0, 0.0),
        ("Hold", 0.0, 4_000.0, 0.0),
        ("Decay", 0.0, 32_000.0, 2.0),
        ("Decay Tension", -1.0, 1.0, 0.0),
        ("Sustain", 0.0, 1.0, 1.0),
        ("Release", 0.0, 32_000.0, 10.0),
        ("Release Tension", -1.0, 1.0, 0.0),
        ("Loop Mode", 0.0, 3.0, 0.0),
        ("Loop Start", 0.0, 1.0, 0.0),
        ("Loop End", 0.0, 1.0, 1.0),
        ("Loop Crossfade", 0.0, 1.0, 0.0),
        ("Play Start", 0.0, 1.0, 0.0),
        ("Play End", 0.0, 1.0, 1.0),
        ("Reverse", 0.0, 1.0, 0.0),
        ("Swap Stereo", 0.0, 1.0, 0.0),
        ("Remove DC Offset", 0.0, 1.0, 0.0),
        ("Normalize", 0.0, 2.0, 0.0),
        ("Output Gain", -12.0, 6.0, 0.0),
        ("Envelope", 0.0, 1.0, 1.0),
        ("Stretch", 0.0, 1.0, 0.0),
        ("Sample Tempo", 40.0, 300.0, 120.0),
        ("Keep Onsets", 0.0, 1.0, 1.0),
        ("Keys Keep Tempo", 0.0, 1.0, 0.0),
        ("Envelope Curve", 0.0, 1.0, 0.0),
        ("Start Delay", 0.0, 1_000.0, 0.0),
        ("Slice Trigger", 0.0, 1.0, 0.0),
        ("Slice Voices", 0.0, 1.0, 0.0),
        ("Play Through", 0.0, 1.0, 0.0),
        ("Mode", 0.0, 1.0, 0.0),
    ])
}

/// Converts the envelope's real configured shape into the plot's
/// visible-fraction space; a pure function so the time-axis arithmetic
/// has a direct test. Release begins as Decay ends, so `x` may fall
/// outside `0.0..=1.0`.
fn envelope_visible_points(
    params: resampling::AdsrParams,
    scroll_secs: f32,
    visible_secs: f32,
    bucket_count: usize,
) -> Vec<super::widgets::EnvelopePoint> {
    // The stages as played: an exponential Release under its 10 ms minimum
    // still lasts 10 ms, so the span must too, or the curve is cut short.
    let stages = super::widgets::played_stages(&params);
    let envelope_total_secs = stages.total().max(0.001);
    envelope_curve_points(
        params,
        envelope_total_secs,
        stages.release_at(),
        bucket_count,
    )
    .into_iter()
    .map(|p| {
        let abs_secs = p.x * envelope_total_secs;
        super::widgets::EnvelopePoint {
            x: (abs_secs - scroll_secs) / visible_secs.max(0.0001),
            level: p.level,
        }
    })
    .collect()
}

/// The AHDSR control values as the envelope picture draws them (the heard ones under an
/// Add/Multiply lane) as `resampling::AdsrParams`, ms converted to seconds exactly as the
/// plugin does. `None` if any of the 8 controls is missing.
fn read_adsr_params(ui: &egui::Ui, handle: &InstrumentHandle) -> Option<resampling::AdsrParams> {
    let get = |name: &str| {
        find_control(&handle.controls, name).map(|c| super::widgets::heard_shown(ui, c))
    };
    Some(resampling::AdsrParams {
        delay_secs: 0.0,
        // A missing Envelope Curve reads as the plugin's default, Lin.
        fall: match get("Envelope Curve") {
            Some(v) if v >= 0.5 => resampling::Fall::Exponential,
            _ => resampling::Fall::Linear,
        },
        attack_secs: get("Attack")? / 1000.0,
        attack_tension: get("Attack Tension")?,
        hold_secs: get("Hold")? / 1000.0,
        decay_secs: get("Decay")? / 1000.0,
        decay_tension: get("Decay Tension")?,
        sustain_level: get("Sustain")?.clamp(0.0, 1.0),
        release_secs: get("Release")? / 1000.0,
        release_tension: get("Release Tension")?,
    })
}

#[cfg(test)]
mod panel_tests {
    use super::*;
    use crate::ui::panel_probe::{find_text, knob_beside, walk};
    use crate::ui::widgets::{PANE_MARGIN, PANE_RIGHT_MARGIN, PILL_HEIGHT, WAVEFORM_EDITOR_HEIGHT};

    mod resize_tests;

    #[test]
    fn the_sampler_probe_gets_fixture_controls() {
        let live = probe_handle();
        let panes = Panes {
            handle: &live,
            salt: 7,
            has_sample: false,
            total_secs: 0.0,
            quarters_per_bar: 4.0,
            song_bpm: 120.0,
            file_tempo: None,
            detecting: false,
            sending_to_kit: false,
            detect_clicked: Default::default(),
        };
        let seen = std::cell::RefCell::new(Vec::new());
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                on_floor(ui, &panes, |_, _, p| {
                    seen.borrow_mut().push(Arc::as_ptr(p.handle));
                });
            });
        });
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 2, "one measuring run, one real");
        assert_ne!(
            seen[0],
            Arc::as_ptr(&live),
            "the probe is not on the live handle"
        );
        assert_eq!(seen[1], Arc::as_ptr(&live), "the drawing is");
    }

    /// A Sampler panel in a big window, driven frame by frame.
    pub(super) struct Harness {
        ctx: egui::Context,
        pub(super) handle: Arc<InstrumentHandle>,
        pub(super) track: Arc<crate::audio::TrackHandle>,
        cache: WaveformCache,
        picker: SamplePicker,
        time: f64,
        modifiers: egui::Modifiers,
        /// The last Status bar line the panel returned.
        status: Option<String>,
    }

    impl Harness {
        pub(super) fn new() -> Self {
            Self {
                ctx: crate::fonts::context(),
                handle: probe_handle(),
                track: crate::audio::TrackHandle::new(1),
                cache: WaveformCache::default(),
                picker: |_, _| None,
                time: 0.0,
                modifiers: egui::Modifiers::NONE,
                status: None,
            }
        }

        /// With a synthetic one-second stereo sample "loaded": the handle
        /// names it and the cache holds it, so nothing is decoded.
        pub(super) fn loaded() -> Self {
            let mut h = Self::new();
            let path = PathBuf::from("/nonexistent/a_sample.wav");
            *h.handle.sample_path.lock_ignore_poison() = Some(path.clone());
            h.cache.path = Some(path);
            let samples = (0..96_000)
                .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5)
                .collect();
            h.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
            h.cache.visible_secs = 1.0;
            h
        }

        pub(super) fn set(&self, name: &str, value: f32) {
            find_control(&self.handle.controls, name)
                .unwrap()
                .value
                .set(value);
        }

        pub(super) fn get(&self, name: &str) -> f32 {
            find_control(&self.handle.controls, name)
                .unwrap()
                .value
                .get()
        }

        pub(super) fn run(
            &mut self,
            events: Vec<egui::Event>,
        ) -> (egui::FullOutput, Option<PathBuf>) {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(2000.0, 1500.0),
                )),
                time: Some(self.time),
                modifiers: self.modifiers,
                events,
                ..Default::default()
            };
            let mut picked = None;
            let mut status = None;
            let (handle, track, cache, picker) =
                (&self.handle, &self.track, &mut self.cache, self.picker);
            let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let (_, p) =
                        draw_panel(ui, handle, track, cache, 120.0, Default::default(), picker);
                    picked = picked.take().or(p.browse);
                    status = p.status;
                });
            });
            self.status = status.or(self.status.take());
            (out, picked)
        }

        /// A tone of `hz` as the loaded sample, with `noise` instead if set.
        fn load_tone(&mut self, hz: f32, noise: bool) {
            let mut seed = 7u32;
            let samples = (0..96_000)
                .map(|i| {
                    if noise {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        return (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                    }
                    ((i / 2) as f32 / 48_000.0 * hz * std::f32::consts::TAU).sin() * 0.5
                })
                .collect();
            self.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
        }

        /// Clicks Detect and runs frames until the status line arrives.
        fn detect(&mut self) -> Option<String> {
            self.status = None;
            let at = self.detect_pos();
            self.click(at);
            for _ in 0..200 {
                if self.status.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                self.run(Vec::new());
            }
            self.status.clone()
        }

        fn detect_pos(&mut self) -> egui::Pos2 {
            let shapes = self.shapes();
            find_text(&shapes, DETECT_LABEL)
                .expect("Detect pill")
                .center()
        }

        pub(super) fn shapes(&mut self) -> Vec<egui::epaint::ClippedShape> {
            self.run(Vec::new()).0.shapes
        }

        /// A click at `at`: a hover, then the press and the release on
        /// frames of their own (StyleGuide 8). What the frames picked.
        pub(super) fn click(&mut self, at: egui::Pos2) -> Option<PathBuf> {
            let mut picked = self.run(vec![egui::Event::PointerMoved(at)]).1;
            for pressed in [true, false] {
                picked = picked.or(self.run(vec![button(at, pressed)]).1);
            }
            picked
        }

        /// A primary drag from `from` by `delta`, a frame per step.
        fn drag(&mut self, from: egui::Pos2, delta: egui::Vec2) {
            self.run(vec![egui::Event::PointerMoved(from)]);
            self.run(vec![button(from, true)]);
            for step in 1..=4 {
                let at = from + delta * (step as f32 / 4.0);
                self.run(vec![egui::Event::PointerMoved(at)]);
            }
            self.run(vec![button(from + delta, false)]);
        }
    }

    pub(super) fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    pub(super) fn text(shapes: &[egui::epaint::ClippedShape], t: &str) -> egui::Rect {
        find_text(shapes, t).unwrap_or_else(|| panic!("no text {t:?}"))
    }

    /// The pane plates (accent-filled, taller than a pill), top row first,
    /// each row left to right.
    pub(super) fn plates(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        let accent = crate::fonts::context()
            .global_style()
            .visuals
            .selection
            .bg_fill;
        let mut plates = Vec::new();
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.fill == accent && r.rect.height() > 40.0 {
                        plates.push(r.rect);
                    }
                }
            });
        }
        plates.sort_by(|a, b| {
            (a.top().round(), a.left())
                .partial_cmp(&(b.top().round(), b.left()))
                .unwrap()
        });
        // Playback's lower row has two panes, the Slicer's three.
        assert!(
            matches!(plates.len(), n if n == TOP_PANES + 2 || n == TOP_PANES + 3),
            "{plates:?}"
        );
        plates
    }

    /// Panes in the top row; `plates` lists them first.
    const TOP_PANES: usize = 5;
    /// The plates' indices, top row then the playback row.
    const SAMPLE: usize = 0;
    const TUNE: usize = 1;
    const STRETCH: usize = 2;
    const ENVELOPE: usize = 3;
    const OUTPUT: usize = 4;
    const KEYS: usize = 5;
    const LOOP: usize = 6;

    /// The colour `label`'s text is drawn in.
    fn text_colour(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Color32 {
        let mut colour = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == label {
                        colour = Some(t.override_text_color.unwrap_or(t.fallback_color));
                    }
                }
            });
        }
        colour.unwrap_or_else(|| panic!("no text {label:?}"))
    }

    /// The waveform plot's frame.
    pub(super) fn waveform_frame(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
        let mut frame = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    // The widest: the dimmed bands outside the play region
                    // are as tall as the frame.
                    if r.rect.height() == WAVEFORM_EDITOR_HEIGHT
                        && frame.is_none_or(|f: egui::Rect| r.rect.width() > f.width())
                    {
                        frame = Some(r.rect);
                    }
                }
            });
        }
        frame.expect("the waveform frame")
    }

    /// The knob face (the black disc) nearest under `label`.
    pub(super) fn knob_under(
        shapes: &[egui::epaint::ClippedShape],
        label: egui::Rect,
    ) -> egui::Rect {
        let mut best: Option<egui::Rect> = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    let near = |at: egui::Pos2| (at - label.center()).length();
                    if c.fill == egui::Color32::BLACK
                        && c.center.y > label.bottom()
                        && best.is_none_or(|b| near(c.center) < near(b.center()))
                    {
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best.expect("a knob under the label")
    }

    /// The knob widget's rect around its face, at `size`.
    fn knob_rect(face: egui::Rect, size: KnobSize) -> egui::Rect {
        egui::Rect::from_center_size(face.center(), egui::Vec2::splat(size.px()))
    }

    /// The smallest painted rect holding `at` that `keep` accepts.
    fn smallest_rect_at(
        shapes: &[egui::epaint::ClippedShape],
        at: egui::Pos2,
        keep: impl Fn(egui::Rect) -> bool,
    ) -> egui::Rect {
        let mut best: Option<egui::Rect> = None;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.rect.contains(at)
                        && keep(r.rect)
                        && best.is_none_or(|b| r.rect.area() < b.area())
                    {
                        best = Some(r.rect);
                    }
                }
            });
        }
        best.unwrap_or_else(|| panic!("no rect at {at:?}"))
    }

    /// The face of the pill labelled `label`.
    fn pill(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Rect {
        smallest_rect_at(shapes, text(shapes, label).center(), |r| {
            r.height() == PILL_HEIGHT
        })
    }

    /// The floor of `pane`: where a row pushed down onto it ends.
    fn floor(pane: egui::Rect) -> f32 {
        pane.bottom() - PANE_MARGIN - PUSH_TO_FLOOR_SLACK
    }

    #[test]
    fn the_headings_read_sample_tune_stretch_envelope_output_then_keys_loop_direction() {
        let shapes = Harness::new().shapes();
        let rows: [&[&str]; 2] = [
            &["SAMPLE", "TUNE", "STRETCH", "ENVELOPE", "OUTPUT"],
            &["KEYS", "LOOP"],
        ];
        for row in rows {
            let rects: Vec<_> = row.iter().map(|t| text(&shapes, t)).collect();
            for pair in rects.windows(2) {
                assert!(pair[0].right() < pair[1].left(), "{row:?}");
            }
            assert!(rects.iter().all(|r| (r.top() - rects[0].top()).abs() < 0.5));
        }
        let wave = waveform_frame(&shapes);
        assert!(text(&shapes, "ENVELOPE").bottom() < wave.top());
        assert!(text(&shapes, "KEYS").top() > wave.bottom());
        assert!(text(&shapes, BROWSE_LABEL).bottom() < text(&shapes, "SAMPLE").top());
    }

    /// Every control's label (a pill's or a knob's) sits in its own pane and nowhere else:
    /// the sample's row Sample | Tune | Stretch | Envelope | Output, the playback row Keys |
    #[test]
    fn each_pane_holds_exactly_its_controls() {
        let mut h = Harness::loaded();
        h.set("Stretch", 1.0);
        let shapes = h.shapes();
        let plates = plates(&shapes);
        let panes: [(usize, &[&str]); 7] = [
            (SAMPLE, &["Normalize", "Swap L/R", "Remove DC"]),
            (TUNE, &["Step", "Fine"]),
            (STRETCH, &[LENGTH_LABEL, "Keep onsets"]),
            (ENVELOPE, &["Attack", "Hold", "Decay", "Sustain", "Release"]),
            (OUTPUT, &["Delay", "Gain"]),
            (
                KEYS,
                &["Key track", "Root", DETECT_LABEL, "Reverse", "Keep tempo"],
            ),
            (
                LOOP,
                &[
                    "Forward",
                    "Fwd + release",
                    "Ping-Pong",
                    GRID_LABEL,
                    START_ZERO_LABEL,
                    END_ZERO_LABEL,
                    "Xfade",
                ],
            ),
        ];
        for (pane, labels) in panes {
            for label in labels {
                let at = text(&shapes, label).center();
                let holders: Vec<_> = (0..plates.len())
                    .filter(|i| plates[*i].contains(at))
                    .collect();
                assert_eq!(holders, [pane], "{label}");
            }
        }
    }

    /// Each row's panes are one height, and both rows start and end where
    /// the waveform does, with or without a sample and whatever the
    /// toggles say.
    #[test]
    fn each_rows_panes_are_one_height_and_the_rows_end_level_with_the_display() {
        for loaded in [false, true] {
            for (envelope, loop_mode, tracking, stretch) in
                [(1.0, 0.0, 1.0, 0.0), (0.0, 1.0, 0.0, 1.0)]
            {
                let mut h = if loaded {
                    Harness::loaded()
                } else {
                    Harness::new()
                };
                h.set("Envelope", envelope);
                h.set("Loop Mode", loop_mode);
                h.set("Keyboard Tracking", tracking);
                h.set("Stretch", stretch);
                let shapes = h.shapes();
                let plates = plates(&shapes);
                let wave = waveform_frame(&shapes);
                for row in [&plates[..TOP_PANES], &plates[TOP_PANES..]] {
                    for pane in row {
                        assert!((pane.height() - row[0].height()).abs() < 0.5, "{row:?}");
                        assert!((pane.top() - row[0].top()).abs() < 0.5, "{row:?}");
                    }
                    assert!(
                        (row[0].left() - wave.left()).abs() < 0.5,
                        "{row:?} {wave:?}"
                    );
                    let last = row[row.len() - 1];
                    assert!(
                        (last.right() - wave.right()).abs() < 0.5,
                        "{row:?} {wave:?}"
                    );
                }
                assert!(plates[0].bottom() < wave.top() && wave.bottom() < plates[KEYS].top());
            }
        }
    }

    /// A point inside the Envelope heading's power switch: at the pane's
    /// inner right edge, level with the title.
    fn envelope_switch_point(shapes: &[egui::epaint::ClippedShape]) -> egui::Pos2 {
        egui::pos2(
            plates(shapes)[ENVELOPE].right() - PANE_RIGHT_MARGIN - 2.0,
            text(shapes, "ENVELOPE").center().y,
        )
    }

    #[test]
    fn the_envelope_switch_sits_at_the_right_of_its_heading() {
        let mut h = Harness::new();
        let shapes = h.shapes();
        let hit = envelope_switch_point(&shapes);
        // Inside the right edge toggles; well left of the switch does not.
        h.click(egui::pos2(hit.x - 30.0, hit.y));
        assert_eq!(
            h.get("Envelope"),
            1.0,
            "left of the switch is not the switch"
        );
        h.click(hit);
        assert_eq!(h.get("Envelope"), 0.0);
        h.click(egui::pos2(plates(&shapes)[ENVELOPE].right() + 3.0, hit.y));
        assert_eq!(
            h.get("Envelope"),
            0.0,
            "right of the plate is not the switch"
        );
    }

    #[test]
    fn the_output_pane_holds_only_delay_and_gain() {
        let shapes = Harness::new().shapes();
        for t in ["None", "Cubic", "Sinc", "On"] {
            assert!(find_text(&shapes, t).is_none(), "{t}");
        }
        let output = plates(&shapes)[OUTPUT];
        let mut faces = 0;
        for s in &shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    if c.fill == egui::Color32::BLACK && output.contains(c.center) {
                        faces += 1;
                    }
                }
            });
        }
        assert_eq!(faces, 2, "Delay and Gain");
        assert!(output.contains(text(&shapes, "Gain").center()));
    }

    #[test]
    fn the_sample_toggles_stack_in_one_column() {
        let shapes = Harness::new().shapes();
        let rects = ["Normalize", "Swap L/R", "Remove DC"].map(|t| text(&shapes, t));
        for pair in rects.windows(2) {
            assert!(
                (pair[0].center().x - pair[1].center().x).abs() < 0.5,
                "{rects:?}"
            );
            assert!(pair[0].bottom() < pair[1].top(), "{rects:?}");
        }
    }

    /// Loop's columns, left to right: the modes Forward, Fwd + release and Ping-Pong stacked
    /// at one width; past a gap Grid, Start→0 and End→0 stacked at one width; Xfade right of
    /// them. There is no Off pill: the heading's switch is the off.
    #[test]
    fn the_loop_pane_stacks_its_modes_then_its_buttons_with_xfade_right_of_them() {
        let shapes = Harness::new().shapes();
        let pane = plates(&shapes)[LOOP];
        assert!(find_text(&shapes, "Off").is_none(), "no Off pill");
        let modes = ["Forward", "Fwd + release", "Ping-Pong"].map(|t| pill(&shapes, t));
        let buttons = [GRID_LABEL, START_ZERO_LABEL, END_ZERO_LABEL].map(|t| pill(&shapes, t));
        for column in [&buttons[..], &modes[..]] {
            for pair in column.windows(2) {
                assert!((pair[0].left() - pair[1].left()).abs() < 0.5, "{column:?}");
                assert!(
                    (pair[0].width() - pair[1].width()).abs() < 0.5,
                    "{column:?}"
                );
                assert!(pair[0].bottom() < pair[1].top(), "{column:?}");
            }
            assert!(column.iter().all(|r| pane.contains_rect(*r)), "{column:?}");
        }
        assert!(
            (buttons[0].top() - modes[0].top()).abs() < 0.5,
            "both start under the title"
        );
        assert!(
            buttons[0].left() - modes[0].right() >= COLUMN_GAP,
            "{modes:?} {buttons:?}"
        );
        let xfade = knob_under(&shapes, text(&shapes, "Xfade"));
        assert!(
            text(&shapes, "Xfade").left() > buttons[0].right(),
            "{xfade:?}"
        );
        assert!(pane.contains(xfade.center()));
    }

    /// The Loop heading's switch, at the pane's inner right edge in the heading row.
    fn loop_switch_pos(h: &mut Harness) -> egui::Pos2 {
        let shapes = h.shapes();
        egui::pos2(
            plates(&shapes)[LOOP].right() - PANE_RIGHT_MARGIN - 2.0,
            text(&shapes, "LOOP").center().y,
        )
    }

    /// The switch turns the loop off and back on in the mode last used, Forward at first; a
    /// mode chosen with the loop on is the one remembered.
    #[test]
    fn the_loop_switch_toggles_between_off_and_the_remembered_mode() {
        let mut h = Harness::loaded();
        let at = loop_switch_pos(&mut h);
        h.click(at);
        assert_eq!(h.get("Loop Mode"), LOOP_FORWARD, "Forward at first");
        click_text(&mut h, "Ping-Pong");
        assert_eq!(h.get("Loop Mode"), 2.0);
        h.click(at);
        assert_eq!(h.get("Loop Mode"), LOOP_OFF);
        h.click(at);
        assert_eq!(h.get("Loop Mode"), 2.0, "Ping-Pong again");
        click_text(&mut h, "Fwd + release");
        h.click(at);
        h.click(at);
        assert_eq!(h.get("Loop Mode"), 3.0);
    }

    /// With the loop off the whole pane but its switch is inactive: a mode pill does nothing.
    #[test]
    fn with_loop_off_the_mode_pills_are_inert() {
        let mut h = Harness::loaded();
        click_text(&mut h, "Forward");
        assert_eq!(h.get("Loop Mode"), LOOP_OFF);
        let off = text_colour(&h.shapes(), "Forward");
        h.set("Loop Mode", LOOP_FORWARD);
        assert_ne!(text_colour(&h.shapes(), "Forward"), off, "greyed while off");
    }

    /// A click on each mode pill sets Loop Mode to that mode's value.
    #[test]
    fn each_loop_mode_pill_sets_its_mode() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", LOOP_FORWARD);
        for pill in LOOP_MODE_PILLS.iter().rev() {
            click_text(&mut h, pill.label);
            assert_eq!(h.get("Loop Mode"), pill.value as f32, "{}", pill.label);
        }
    }

    /// With Loop Off, Grid and Start→0 do nothing; with a loop they work.
    #[test]
    fn with_loop_off_grid_and_the_zero_buttons_are_inert() {
        for (mode, live) in [(0.0, false), (1.0, true)] {
            let mut h = Harness::loaded();
            h.set("Loop Mode", mode);
            h.set("Loop Start", 0.3);
            click_text(&mut h, GRID_LABEL);
            assert_eq!(h.cache.snap_to_grid, live, "Grid, mode {mode}");
            click_text(&mut h, START_ZERO_LABEL);
            assert_eq!(
                h.get("Loop Start") != 0.3,
                live,
                "Start to zero, mode {mode}"
            );
        }
    }

    /// The top row is as tall as its tallest content, the Stretch pane's five lines: no
    /// selector row over a knob row anywhere.
    #[test]
    fn the_top_row_is_no_taller_than_the_stretch_pane_needs() {
        let shapes = Harness::new().shapes();
        let plates = plates(&shapes);
        assert!(
            find_text(&shapes, "On").is_none(),
            "no pill row in the top row"
        );
        let env = plates[ENVELOPE];
        assert!(env.height() < 160.0, "{env:?}");
    }

    /// Gain is Output's rightmost knob, and a big one.
    #[test]
    fn gain_is_the_rightmost_and_biggest_knob_of_output() {
        let shapes = Harness::new().shapes();
        let output = plates(&shapes)[OUTPUT];
        let gain = knob_under(&shapes, text(&shapes, "Gain"));
        assert!(output.contains(gain.center()));
        let mut faces = Vec::new();
        for s in &shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    if c.fill == egui::Color32::BLACK && output.contains(c.center) {
                        faces.push(c.center.x);
                    }
                }
            });
        }
        assert!(
            faces.iter().all(|x| *x <= gain.center().x + 0.5),
            "{faces:?}"
        );
        let step = knob_beside(&shapes, text(&shapes, "Step")).expect("the Step knob");
        assert!(gain.width() > step.width(), "{gain:?} vs {step:?}");
        // At the pane's right edge: it is stretched or not, Gain ends there.
        let gap = output.right() - PANE_RIGHT_MARGIN - knob_rect(gain, KnobSize::L).right();
        assert!((0.0..=12.0).contains(&gap), "{gap}");
    }

    #[test]
    fn every_pill_is_borderless() {
        let handle = probe_handle();
        let track = crate::audio::TrackHandle::new(1);
        let mut cache = WaveformCache::default();
        // Browse, 3 sample, Playback, Slicer, then Key track, Detect, 3 loop modes, Grid,
        // Start→0, End→0, Reverse, Keys keep tempo; or the 4 methods, One-shot, Gate, Mono, Poly, Play through,
        // White keys only (the power switches are not pills, the Stretch pane's are inactive).
        for (mode, pills) in [(0.0, 16), (1.0, 16)] {
            find_control(&handle.controls, "Mode")
                .unwrap()
                .value
                .set(mode);
            crate::ui::panel_probe::assert_pills_are_borderless(pills, |ui| {
                draw_panel(
                    ui,
                    &handle,
                    &track,
                    &mut cache,
                    120.0,
                    Default::default(),
                    |_, _| None,
                );
            });
        }
    }

    /// The top row's big knobs and Fine share one floor, and Xfade sits on the Loop pane's.
    #[test]
    fn the_knobs_sit_on_their_panes_floors() {
        let shapes = Harness::new().shapes();
        let bottom = |label: &str, size: KnobSize| {
            knob_rect(knob_under(&shapes, text(&shapes, label)), size).bottom()
        };
        let hold = bottom("Hold", KnobSize::L);
        for (label, size) in [("Gain", KnobSize::L), ("Delay", KnobSize::L)] {
            assert!((bottom(label, size) - hold).abs() <= 0.5, "{label} vs Hold");
        }
        let plates = plates(&shapes);
        assert!(
            (hold - floor(plates[ENVELOPE])).abs() <= 0.5,
            "{hold} vs {plates:?}"
        );
        let fine = knob_beside(&shapes, text(&shapes, "Fine")).expect("the Fine knob");
        let fine = knob_rect(fine, KnobSize::S).bottom();
        assert!((fine - hold).abs() <= 0.5, "Fine {fine} vs Hold {hold}");
        let xfade = bottom("Xfade", KnobSize::M);
        assert!(
            (xfade - floor(plates[LOOP])).abs() <= 0.5,
            "{xfade} vs {plates:?}"
        );
    }

    /// Where a marker at whole-sample fraction `frac` is grabbed: just
    /// right of its line, low in the plot.
    fn marker_at(shapes: &[egui::epaint::ClippedShape], frac: f32) -> egui::Pos2 {
        marker_at_height(shapes, frac, 0.25)
    }

    /// `marker_at` at `height` of the plot: play markers grab in the upper
    /// half, loop markers in the lower.
    pub(super) fn marker_at_height(
        shapes: &[egui::epaint::ClippedShape],
        frac: f32,
        height: f32,
    ) -> egui::Pos2 {
        let wave = waveform_frame(shapes);
        egui::pos2(
            wave.left() + frac * wave.width() + 3.0,
            wave.top() + height * wave.height(),
        )
    }

    /// With Loop Off, Xfade and the loop markers are inert; with a loop
    /// mode on, both move. The play markers are live either way.
    #[test]
    fn with_loop_off_xfade_and_the_markers_are_inert() {
        for (mode, live) in [(0.0, false), (1.0, true)] {
            let mut h = Harness::loaded();
            h.set("Loop Mode", mode);
            h.set("Loop Start", 0.5);
            let shapes = h.shapes();
            let xfade = knob_under(&shapes, text(&shapes, "Xfade")).center();
            h.drag(xfade, egui::vec2(0.0, -40.0));
            assert_eq!(h.get("Loop Crossfade") != 0.0, live, "Xfade, mode {mode}");
            let marker = marker_at_height(&shapes, 0.5, 0.75);
            h.drag(marker, egui::vec2(60.0, 0.0));
            assert_eq!(h.get("Loop Start") != 0.5, live, "marker, mode {mode}");
            h.drag(marker_at(&shapes, 0.0), egui::vec2(30.0, 0.0));
            assert!(h.get("Play Start") > 0.0, "play marker, mode {mode}");
        }
    }

    #[test]
    fn the_play_markers_draw_and_drag() {
        let mut h = Harness::loaded();
        let shapes = h.shapes();
        let plot = waveform_frame(&shapes);
        let color = theme::palette().play_marker;
        let drawn = |shapes: &[egui::epaint::ClippedShape]| {
            let mut n = 0;
            for s in shapes {
                walk(&s.shape, &mut |shape| {
                    if let egui::Shape::LineSegment { stroke, .. } = shape {
                        n += (stroke.color == color) as usize;
                    }
                });
            }
            n
        };
        assert_eq!(drawn(&shapes), 2);
        h.drag(marker_at(&shapes, 0.0), egui::vec2(60.0, 0.0));
        let start = h.get("Play Start");
        assert!(start > 0.05 && start < 0.2, "{start} of {}", plot.width());
        h.drag(
            marker_at(&shapes, 1.0) - egui::vec2(8.0, 0.0),
            egui::vec2(-60.0, 0.0),
        );
        assert!(h.get("Play End") < 0.95);
    }

    /// The grid snap lands on beats: 120 bpm is a beat every 0.5 s.
    fn grid_on(h: &mut Harness) {
        // The Grid pill is live only with a loop on.
        h.set("Loop Mode", 1.0);
        let shapes = h.shapes();
        h.click(text(&shapes, GRID_LABEL).center());
        assert!(h.cache.snap_to_grid);
    }

    #[test]
    fn dragging_play_start_with_grid_on_lands_on_a_beat() {
        let mut h = Harness::loaded();
        grid_on(&mut h);
        let shapes = h.shapes();
        let plot = waveform_frame(&shapes);
        h.drag(marker_at(&shapes, 0.0), egui::vec2(plot.width() * 0.6, 0.0));
        let start = h.get("Play Start");
        assert!(start > 0.0, "{start}");
        assert!(
            (start / 0.5 - (start / 0.5).round()).abs() < 1e-4,
            "{start}"
        );
    }

    #[test]
    fn dragging_with_the_precision_modifier_is_free() {
        let mut h = Harness::loaded();
        grid_on(&mut h);
        // Every modifier at once, whichever one the scheme calls precision.
        h.modifiers = egui::Modifiers {
            alt: true,
            ctrl: true,
            shift: true,
            mac_cmd: false,
            command: true,
        };
        let shapes = h.shapes();
        h.drag(marker_at(&shapes, 0.0), egui::vec2(77.0, 0.0));
        let start = h.get("Play Start");
        assert!(start > 0.0, "{start}");
        assert!(
            (start / 0.5 - (start / 0.5).round()).abs() > 1e-3,
            "{start}"
        );
    }

    /// Under every preset a marker drag is freed from the snap by the scheme's snap-bypass key
    /// (`Controls::snap`, as the piano roll and the lanes) and by no other key.
    #[test]
    fn the_snap_bypass_key_of_every_scheme_frees_a_marker_drag_and_no_other_key_does() {
        for (preset, scheme, key, mods, frees) in crate::controls::snap_bypass_cases() {
            crate::controls::with_scheme(scheme, || {
                let mut h = Harness::loaded();
                grid_on(&mut h);
                h.modifiers = mods;
                let shapes = h.shapes();
                h.drag(marker_at(&shapes, 0.0), egui::vec2(77.0, 0.0));
                let start = h.get("Play Start");
                let on_beat = (start / 0.5 - (start / 0.5).round()).abs() < 1e-4;
                assert_eq!(!on_beat, frees, "{preset:?} {key:?}: {start}");
            });
        }
    }

    #[test]
    fn dragging_play_end_into_the_loop_pushes_loop_end_along() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", 1.0);
        h.set("Loop Start", 0.2);
        h.set("Loop End", 0.8);
        h.set("Play End", 0.9);
        let shapes = h.shapes();
        h.drag(
            marker_at(&shapes, 0.9) - egui::vec2(8.0, 0.0),
            egui::vec2(-150.0, 0.0),
        );
        let (play_end, loop_end) = (h.get("Play End"), h.get("Loop End"));
        assert!(play_end < 0.8, "{play_end}");
        assert!(
            loop_end <= play_end && loop_end < 0.8,
            "{loop_end} {play_end}"
        );
    }

    #[test]
    fn with_coincident_markers_the_lower_half_grabs_the_loop_marker() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", 1.0);
        let shapes = h.shapes();
        h.drag(marker_at_height(&shapes, 0.0, 0.75), egui::vec2(60.0, 0.0));
        assert!(h.get("Loop Start") > 0.0);
        assert_eq!(h.get("Play Start"), 0.0);
    }

    #[test]
    fn with_coincident_markers_the_upper_half_grabs_the_play_marker() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", 1.0);
        let shapes = h.shapes();
        h.drag(marker_at_height(&shapes, 0.0, 0.25), egui::vec2(60.0, 0.0));
        assert!(h.get("Play Start") > 0.0);
        // The play marker pushed the loop start along; it did not grab it.
        assert_eq!(h.get("Loop Start"), h.get("Play Start"));
    }

    #[test]
    fn a_loop_marker_stops_at_play_start() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", 1.0);
        h.set("Play Start", 0.3);
        h.set("Loop Start", 0.5);
        let shapes = h.shapes();
        h.drag(
            marker_at_height(&shapes, 0.5, 0.75),
            egui::vec2(-300.0, 0.0),
        );
        assert!(h.get("Loop Start") >= 0.3, "{}", h.get("Loop Start"));
        assert_eq!(h.get("Play Start"), 0.3);
    }

    #[test]
    fn dragging_the_loop_body_keeps_its_length() {
        let mut h = Harness::loaded();
        h.set("Loop Mode", 1.0);
        h.set("Loop Start", 0.2);
        h.set("Loop End", 0.5);
        let shapes = h.shapes();
        let plot = waveform_frame(&shapes);
        let at = egui::pos2(plot.left() + 0.35 * plot.width(), plot.center().y);
        h.drag(at, egui::vec2(plot.width() * 0.2, 0.0));
        let (ls, le) = (h.get("Loop Start"), h.get("Loop End"));
        assert!(ls > 0.3, "{ls}");
        assert!((le - ls - 0.3).abs() < 1e-3, "{ls} {le}");
        h.drag(
            at + egui::vec2(plot.width() * 0.2, 0.0),
            egui::vec2(plot.width(), 0.0),
        );
        assert!(h.get("Loop End") <= 1.0);
        assert!((h.get("Loop End") - h.get("Loop Start") - 0.3).abs() < 1e-3);
    }

    #[test]
    fn switching_loop_on_takes_the_play_region() {
        let mut h = Harness::loaded();
        h.set("Play Start", 0.25);
        h.set("Play End", 0.75);
        let at = loop_switch_pos(&mut h);
        h.click(at);
        assert_eq!(h.get("Loop Mode"), 1.0);
        assert_eq!((h.get("Loop Start"), h.get("Loop End")), (0.25, 0.75));
        // A loop the user already shaped is left alone when switching on again.
        h.set("Loop Mode", 0.0);
        h.set("Loop Start", 0.4);
        h.click(at);
        assert_eq!(h.get("Loop Start"), 0.4);
    }

    #[test]
    fn marker_snap_tries_free_then_onset_then_grid_then_zero_crossing() {
        // A square-ish signal: positive for 100 frames, negative for 100.
        let samples: Vec<f32> = (0..1000)
            .map(|i| if (i / 100) % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let asset = sample_asset::SampleAsset::new(1, 1000, samples);
        let onsets = [0.3];
        let all = SnapSources {
            onsets: &onsets,
            onset_radius_frac: 0.01,
            grid: Some((1.0, 120.0)),
            zero: Some(&asset),
        };
        assert_eq!(marker_snap(0.2995, &all, true), 0.2995, "free");
        assert_eq!(marker_snap(0.305, &all, false), 0.3, "onset wins over grid");
        assert_eq!(marker_snap(0.46, &all, false), 0.5, "grid wins over zero");
        let no_grid = SnapSources { grid: None, ..all };
        let snapped = marker_snap(0.46, &no_grid, false);
        assert!((snapped - 0.4).abs() < 0.011 || (snapped - 0.5).abs() < 0.011);
        assert_ne!(snapped, 0.46, "zero crossing");
        let bare = SnapSources {
            onsets: &[],
            onset_radius_frac: 0.0,
            grid: None,
            zero: None,
        };
        assert_eq!(marker_snap(0.46, &bare, false), 0.46);
    }

    /// With Envelope off the cluster (Hold, a plain knob of it) is inert
    /// while On stays live.
    #[test]
    fn with_envelope_off_the_cluster_is_inert_and_on_stays_live() {
        let mut h = Harness::new();
        h.set("Envelope", 0.0);
        let shapes = h.shapes();
        let hold = knob_under(&shapes, text(&shapes, "Hold")).center();
        h.drag(hold, egui::vec2(0.0, -40.0));
        assert_eq!(h.get("Hold"), 0.0, "inert");
        h.click(envelope_switch_point(&shapes));
        assert_eq!(h.get("Envelope"), 1.0, "the switch turned it back on");
        h.drag(hold, egui::vec2(0.0, -40.0));
        assert_ne!(h.get("Hold"), 0.0, "live again");
    }

    /// The Envelope pane shows no Lin | Exp pills (the curve, Lin by default, is on the
    /// Generic tab); the Delay knob, which drags like Hold, sits in the Output pane beside Gain.
    #[test]
    fn the_envelope_has_no_curve_pills_and_the_delay_knob_is_in_output_beside_gain() {
        let mut h = Harness::new();
        let shapes = h.shapes();
        for t in ["Lin", "Exp"] {
            assert!(find_text(&shapes, t).is_none(), "{t}");
        }
        assert_eq!(h.get("Envelope Curve"), 0.0, "Lin by default");
        let delay = text(&shapes, "Delay");
        let plates = plates(&shapes);
        assert!(plates[OUTPUT].contains(delay.center()), "in Output");
        assert!(
            !plates[ENVELOPE].contains(delay.center()),
            "not in Envelope"
        );
        assert!(delay.right() < text(&shapes, "Gain").left(), "left of Gain");
        assert!(delay.left() > plates[OUTPUT].left());
        let knob = knob_under(&shapes, delay).center();
        h.drag(knob, egui::vec2(0.0, -40.0));
        let moved = h.get("Start Delay");
        assert!(moved > 0.0 && moved < 1_000.0, "{moved}");
    }

    /// Start Delay applies whether the envelope is on or off: with the switch off the
    /// cluster is inert and drawn inactive while Delay drags and is drawn as Gain is.
    #[test]
    fn with_envelope_off_delay_stays_live_and_active() {
        let mut h = Harness::new();
        let active = text_colour(&h.shapes(), "Hold");
        h.set("Envelope", 0.0);
        let shapes = h.shapes();
        let inactive = text_colour(&shapes, "Hold");
        assert_ne!(inactive, active, "the cluster greys");
        assert_eq!(text_colour(&shapes, "Delay"), active, "Delay does not");
        assert_eq!(text_colour(&shapes, "Gain"), active);
        let hold = knob_under(&shapes, text(&shapes, "Hold")).center();
        h.drag(hold, egui::vec2(0.0, -40.0));
        assert_eq!(h.get("Hold"), 0.0, "inert");
        let delay = knob_under(&shapes, text(&shapes, "Delay")).center();
        h.drag(delay, egui::vec2(0.0, -40.0));
        assert!(h.get("Start Delay") > 0.0, "live");
        assert_eq!(h.get("Envelope"), 0.0);
    }

    /// A fresh bundled Sampler's envelope falls linearly: its Envelope Curve reads Lin.
    #[test]
    fn a_fresh_bundled_sampler_falls_linearly() {
        let Some(info) = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Sampler")
        else {
            eprintln!("skipping: Slim Sampler not found by scan_plugins");
            return;
        };
        let (_effect, controls) =
            crate::clap_host::instantiate(&info, 48_000, 512).expect("hosting the Sampler");
        let curve = find_control(&controls, "Envelope Curve").expect("the Envelope Curve");
        assert_eq!(curve.value.get(), 0.0);
    }

    /// With Key track off Root is inert (the plugin ignores it then).
    #[test]
    fn with_key_track_off_root_is_inert() {
        for (tracking, live) in [(0.0, false), (1.0, true)] {
            let mut h = Harness::new();
            h.set("Keyboard Tracking", tracking);
            let shapes = h.shapes();
            h.drag(c4_readout_and_strip(&shapes).0, egui::vec2(40.0, 0.0));
            assert_eq!(h.get("Root Key") != 60.0, live, "tracking {tracking}");
        }
    }

    /// The Keys pane's Root readout and the strip's C4 label (the root,
    /// drawn lower), in that order.
    fn c4_readout_and_strip(shapes: &[egui::epaint::ClippedShape]) -> (egui::Pos2, egui::Pos2) {
        let mut found = Vec::new();
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == "C4" {
                        found.push(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                    }
                }
            });
        }
        assert_eq!(found.len(), 2, "the readout and the strip: {found:?}");
        found.sort_by(|a, b| a.y.total_cmp(&b.y));
        (found[0], found[1])
    }

    #[test]
    fn right_clicking_a_strip_key_sets_root() {
        let mut h = Harness::new();
        let shapes = h.shapes();
        let (_, c4) = c4_readout_and_strip(&shapes);
        let white_w = waveform_frame(&shapes).width() / 43.0;
        // Four white keys up from C4 is G4 (MIDI 67).
        let g4 = c4 + egui::vec2(4.0 * white_w, 0.0);
        h.run(vec![egui::Event::PointerMoved(g4)]);
        for pressed in [true, false] {
            h.run(vec![egui::Event::PointerButton {
                pos: g4,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(h.get("Root Key"), 67.0);
        // A left click plays, it does not move the root.
        h.click(c4);
        assert_eq!(h.get("Root Key"), 67.0);
    }

    /// Keys stacks Key track, Root and Detect on one left edge under the title, the two
    /// pills as wide as the Root row.
    #[test]
    fn the_keys_pane_stacks_key_track_root_and_detect_as_wide_as_the_root_row() {
        let shapes = Harness::new().shapes();
        let pane = plates(&shapes)[KEYS];
        let (key_track, detect) = (pill(&shapes, "Key track"), pill(&shapes, DETECT_LABEL));
        let root_label = text(&shapes, "Root");
        let readout = c4_readout_and_strip(&shapes).0;
        let root_box = smallest_rect_at(&shapes, readout, |r| r.height() < 40.0);
        let root_w = root_box.right() - root_label.left();
        for pill in [key_track, detect] {
            assert!(
                (pill.left() - root_label.left()).abs() < 0.5,
                "{pill:?} {root_label:?}"
            );
            assert!(
                (pill.width() - root_w).abs() < 0.5,
                "{pill:?} vs Root row {root_w}"
            );
            assert!(pane.contains_rect(pill));
        }
        assert!(key_track.bottom() < root_box.top() && root_box.bottom() < detect.top());
        assert!((root_label.center().y - root_box.center().y).abs() < 0.5);
        let modes_top = pill(&shapes, "Forward").top();
        assert!(
            (key_track.top() - modes_top).abs() < 0.5,
            "under the title, as Loop's columns"
        );
    }

    /// Reverse is the Keys pane's fourth pill, as wide as the others under Detect, and no
    /// Direction pane is drawn.
    #[test]
    fn reverse_sits_under_detect_in_the_keys_pane_and_no_direction_pane_remains() {
        let shapes = Harness::new().shapes();
        let pane = plates(&shapes)[KEYS];
        let (detect, reverse) = (pill(&shapes, DETECT_LABEL), pill(&shapes, "Reverse"));
        assert!(pane.contains_rect(reverse), "{reverse:?} in {pane:?}");
        assert!(detect.bottom() < reverse.top());
        assert!((reverse.left() - detect.left()).abs() < 0.5);
        assert!((reverse.width() - detect.width()).abs() < 0.5);
        let drawn = |wanted: &str| {
            let mut found = false;
            for s in &shapes {
                walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        found |= t.galley.text().eq_ignore_ascii_case(wanted);
                    }
                });
            }
            found
        };
        assert!(!drawn("Direction"));
        assert_eq!(plates(&shapes).len(), TOP_PANES + 2, "Keys and Loop only");
    }

    /// Tune holds Step (the Coarse Tune) over Fine, label-left rows of the small knob, each
    /// centred on its line, Fine on the pane's floor.
    #[test]
    fn the_tune_pane_holds_step_over_fine_on_its_floor() {
        let shapes = Harness::new().shapes();
        let pane = plates(&shapes)[TUNE];
        let (step, fine) = (text(&shapes, "Step"), text(&shapes, "Fine"));
        let step_knob = knob_beside(&shapes, step).expect("the Step knob");
        let fine_knob = knob_beside(&shapes, fine).expect("the Fine knob");
        for (label, knob) in [(step, step_knob), (fine, fine_knob)] {
            assert!(
                (label.center().y - knob.center().y).abs() < 0.5,
                "{label:?} {knob:?}"
            );
            assert!(pane.contains(knob.center()) && pane.contains(label.center()));
        }
        assert!((step.left() - fine.left()).abs() < 0.5);
        assert!((step_knob.center().x - fine_knob.center().x).abs() < 0.5);
        let xfade = knob_under(&shapes, text(&shapes, "Xfade"));
        assert!(
            step_knob.width() < xfade.width(),
            "the small knob: {step_knob:?}"
        );
        assert!(step_knob.bottom() < fine_knob.top());
        let fine_bottom = knob_rect(fine_knob, KnobSize::S).bottom();
        assert!(
            (fine_bottom - floor(pane)).abs() <= 0.5,
            "{fine_bottom} vs {pane:?}"
        );
        assert!(find_text(&shapes, "Coarse").is_none());
    }

    /// A click on "Browse for Sample" opens the dialog, and the file
    /// picked in it comes back as the load action (no real dialog here:
    /// the picker is a stub).
    #[test]
    fn browse_for_sample_returns_the_picked_file_as_a_load_action() {
        let mut h = Harness::new();
        h.picker = |_, _| Some(PathBuf::from("/samples/kick.wav"));
        let shapes = h.shapes();
        assert_eq!(h.run(Vec::new()).1, None, "nothing until clicked");
        let mut picked = h.click(text(&shapes, BROWSE_LABEL).center());
        picked = picked.or(h.run(Vec::new()).1);
        assert_eq!(picked, Some(PathBuf::from("/samples/kick.wav")));
        assert_eq!(h.run(Vec::new()).1, None, "the dialog closed on the pick");
    }

    /// `measure_panel_size` is the drawn panel's size, which no toggle or
    /// sample changes.
    /// A loaded sample of `secs`, the Sample Tempo at `bpm`, Stretch on (off, the pane is
    /// inactive): the Bars field's rig.
    fn bars_rig(secs: f32, bpm: f32) -> Harness {
        let mut h = Harness::loaded();
        let frames = (48_000.0 * secs) as usize;
        let samples = (0..frames * 2)
            .map(|i| (i as f32 * 0.01).sin() * 0.5)
            .collect();
        h.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
        h.set("Sample Tempo", bpm);
        h.set("Stretch", 1.0);
        h
    }

    /// The Length knob's face.
    fn length_knob_pos(h: &mut Harness) -> egui::Pos2 {
        let shapes = h.shapes();
        knob_beside(&shapes, text(&shapes, LENGTH_LABEL))
            .expect("the Length knob")
            .center()
    }

    fn bars_now(h: &Harness, secs: f32) -> f64 {
        sample_bars(secs, h.get("Sample Tempo"), 4.0).unwrap()
    }

    /// A knob drag by `dy` pixels (up is positive), one frame per step, through the undo scope.
    fn drag_length(h: &mut Harness, dy: f32) -> crate::param_undo::ParamUndo {
        use crate::param_undo::{GestureInput, ParamUndo};
        let controls = h.handle.controls.clone();
        let mut undo = ParamUndo::default();
        undo.bind(&controls);
        let from = length_knob_pos(h);
        let mut frames = vec![
            (vec![egui::Event::PointerMoved(from)], false),
            (vec![button(from, true)], true),
        ];
        for step in 1..=4 {
            let at = from - egui::vec2(0.0, dy * step as f32 / 4.0);
            frames.push((vec![egui::Event::PointerMoved(at)], true));
        }
        frames.push((vec![button(from - egui::vec2(0.0, dy), false)], false));
        frames.push((Vec::new(), false));
        for (events, pointer_down) in frames {
            let now = h.time;
            undo.frame(
                &controls,
                GestureInput {
                    pointer_down,
                    now,
                    ..Default::default()
                },
                || {
                    h.run(events);
                },
            );
        }
        undo
    }

    #[test]
    fn a_drag_on_length_lands_on_a_ladder_value_as_one_undo_step() {
        // Four seconds of 4/4 at 118.2 BPM is 1.97 bars.
        let mut h = bars_rig(4.0, 118.2);
        assert!((bars_now(&h, 4.0) - 1.97).abs() < 1e-4);
        let mut undo = drag_length(&mut h, 30.0);
        let bars = bars_now(&h, 4.0);
        assert!(
            LENGTH_LADDER.iter().any(|step| (step - bars).abs() < 1e-4),
            "{bars} is a ladder step"
        );
        assert!((bars - 1.97).abs() > 0.01, "the knob moved it");
        assert_eq!(undo.pushed(), 1);
        let controls = h.handle.controls.clone();
        assert!(undo.undo(&controls, None));
        assert!((h.get("Sample Tempo") - 118.2).abs() < 1e-3);
    }

    #[test]
    fn with_the_precision_key_held_a_drag_on_length_lands_on_a_whole_beat() {
        let mut h = bars_rig(4.0, 118.2);
        h.modifiers = egui::Modifiers::SHIFT;
        drag_length(&mut h, 60.0);
        let beats = bars_now(&h, 4.0) * 4.0;
        assert!((beats - beats.round()).abs() < 1e-4, "{beats} beats");
        assert!((bars_now(&h, 4.0) - 1.97).abs() > 0.01, "the knob moved it");
    }

    #[test]
    fn snapping_keeps_to_the_tempo_range() {
        // One second: 40 BPM is 0.17 bars, 300 BPM 1.25 bars.
        let range = (40.0 / 240.0, 300.0 / 240.0);
        assert_eq!(
            snap_length(2.0, range, 4.0, false),
            1.0,
            "the longest step that fits"
        );
        assert_eq!(snap_length(0.01, range, 4.0, false), 0.25, "the shortest");
        assert_eq!(snap_length(0.8, range, 4.0, false), 0.75);
        assert_eq!(snap_length(0.9, range, 4.0, false), 1.0);
        assert_eq!(
            snap_length(0.9, range, 4.0, true),
            1.0,
            "whole beats: 3.6 of 4 beats"
        );
        assert_eq!(
            snap_length(9.0, range, 4.0, true),
            1.25,
            "five beats is the last"
        );
        assert!(
            (snap_length(0.01, range, 4.0, true) - 0.25).abs() < 1e-9,
            "one beat"
        );
    }

    #[test]
    fn a_drag_on_length_stops_at_the_last_step_the_tempo_range_allows() {
        // One second at 280 BPM is 1.17 bars; 300 BPM (1.25 bars) is the range's end, and the
        // ladder's last step under it is one bar: 240 BPM.
        let mut h = bars_rig(1.0, 280.0);
        drag_length(&mut h, 60.0);
        assert!(
            (h.get("Sample Tempo") - 240.0).abs() < 1e-3,
            "{}",
            h.get("Sample Tempo")
        );
        // And down: 40 BPM is 0.17 bars, the ladder's first step above it is a quarter.
        let mut h = bars_rig(1.0, 60.0);
        drag_length(&mut h, -120.0);
        assert!(
            (h.get("Sample Tempo") - 60.0).abs() < 1e-3,
            "{}",
            h.get("Sample Tempo")
        );
    }

    #[test]
    fn double_clicking_length_puts_back_the_load_tempo_acid_first() {
        use crate::app_samples::wav_meta_tests::wav_with_acid;
        let acid = wav_with_acid("length_acid", 2.4, Some(90.0));
        let plain = wav_with_acid("length_plain", 2.4, None);
        let mut found = Vec::new();
        for path in [&acid, &plain] {
            // 2.4 s estimates 100 BPM at the song's 120 (one bar); the ACID file says 90.
            let mut h = bars_rig(2.4, 150.0);
            *h.handle.sample_path.lock_ignore_poison() = Some(path.clone());
            h.run(Vec::new());
            let at = length_knob_pos(&mut h);
            h.click(at);
            h.click(at);
            found.push(h.get("Sample Tempo"));
        }
        std::fs::remove_file(&acid).ok();
        std::fs::remove_file(&plain).ok();
        assert!(
            (found[0] - 90.0).abs() < 0.01,
            "the ACID tempo first: {}",
            found[0]
        );
        assert!(
            (found[1] - 100.0).abs() < 0.01,
            "else the estimate: {}",
            found[1]
        );
    }

    #[test]
    fn length_is_inactive_with_stretch_off_or_without_a_play_region() {
        let mut off = bars_rig(1.0, 120.0);
        off.set("Stretch", 0.0);
        drag_length(&mut off, 30.0);
        assert_eq!(off.get("Sample Tempo"), 120.0, "Stretch off: inert");
        let mut empty = bars_rig(1.0, 120.0);
        empty.set("Play End", empty.get("Play Start"));
        drag_length(&mut empty, 30.0);
        assert_eq!(empty.get("Sample Tempo"), 120.0, "no play region: inert");
        let mut none = Harness::new();
        none.set("Stretch", 1.0);
        drag_length(&mut none, 30.0);
        assert_eq!(none.get("Sample Tempo"), 120.0, "no sample: inert");
    }

    /// The Stretch pane's last line, for a file that states its tempo.
    #[test]
    fn the_stretch_pane_says_what_stretch_makes_of_the_files_tempo() {
        let mut h = bars_rig(2.0, 180.0);
        h.cache.file_tempo = Some(90.0);
        // A song at 120 here (the rig's): 90 at 180 plays at 60.
        assert!(find_text(&h.shapes(), "Was 90, now 60 BPM").is_some());
        h.set("Sample Tempo", 90.0);
        assert!(find_text(&h.shapes(), "Was 90, now 120 BPM").is_some());
        h.set("Sample Tempo", 100.0);
        assert!(find_text(&h.shapes(), "Was 90, now 108 BPM").is_some());
        h.set("Stretch", 0.0);
        assert!(find_text(&h.shapes(), "Was 90 BPM").is_some());
        h.cache.file_tempo = None;
        assert!(
            find_text(&h.shapes(), "Was 90 BPM").is_none(),
            "no line without a file tempo"
        );
    }

    #[test]
    fn a_files_tempo_is_read_once_per_sample_not_per_frame() {
        use crate::app_samples::wav_meta_tests::wav_with_acid;
        let acid = wav_with_acid("length_once", 2.4, Some(90.0));
        let mut h = Harness::new();
        *h.handle.sample_path.lock_ignore_poison() = Some(acid.clone());
        h.run(Vec::new());
        assert_eq!(h.cache.file_tempo, Some(90.0));
        // Gone from disk: every later frame answers from the cache.
        std::fs::remove_file(&acid).ok();
        for _ in 0..5 {
            h.run(Vec::new());
        }
        assert_eq!(h.cache.file_tempo, Some(90.0));
        *h.handle.sample_path.lock_ignore_poison() = None;
        h.run(Vec::new());
        assert_eq!(h.cache.file_tempo, None, "a new path forgets it");
    }

    #[test]
    fn the_measured_size_is_the_drawn_size_in_every_state() {
        use crate::ui::panel_probe::{probe_frame, MEASURED_SIZE_SAFETY_MARGIN};
        let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
        let states: [(bool, &[(&str, f32)]); 5] = [
            (false, &[]),
            (true, &[]),
            (true, &[("Envelope", 0.0), ("Loop Mode", 2.0)]),
            (false, &[("Keyboard Tracking", 0.0), ("Loop Mode", 3.0)]),
            (true, &[("Stretch", 1.0), ("Sample Tempo", 40.0)]),
        ];
        for (loaded, settings) in states {
            let mut h = if loaded {
                Harness::loaded()
            } else {
                Harness::new()
            };
            for (name, value) in settings {
                h.set(name, *value);
            }
            let drawn = probe_frame(|ui| {
                draw_panel(
                    ui,
                    &h.handle,
                    &h.track,
                    &mut h.cache,
                    120.0,
                    Default::default(),
                    |_, _| None,
                )
                .0
            });
            assert!(
                (drawn - measured).length() < 0.5,
                "{loaded} {settings:?}: {drawn:?} vs {measured:?}"
            );
        }
    }

    /// A pill click through the real panel is a user edit like any knob:
    /// it latches the automation override.
    #[test]
    fn a_toggle_pill_click_latches_the_automation_override() {
        let mut h = Harness::new();
        let shapes = h.shapes();
        let reverse = find_control(&h.handle.controls, "Reverse").unwrap();
        assert!(!reverse.is_automation_overridden());
        h.click(text(&shapes, "Reverse").center());
        let reverse = find_control(&h.handle.controls, "Reverse").unwrap();
        assert_eq!(reverse.value.get(), 1.0, "the click toggled it");
        assert!(reverse.is_automation_overridden());
    }

    #[test]
    fn the_probe_matches_the_bundled_plugin() {
        crate::ui::panel_probe::assert_probe_matches_bundled_plugin(
            "Slim Sampler",
            &probe_controls(),
        );
    }

    #[test]
    fn detect_sets_root_and_fine_as_one_undo_step() {
        use crate::param_undo::{GestureInput, ParamUndo};
        let mut h = Harness::loaded();
        // A3 (220 Hz) sharp by 20 cents.
        h.load_tone(220.0 * 2f32.powf(0.2 / 12.0), false);
        let controls = h.handle.controls.clone();
        let mut undo = ParamUndo::default();
        undo.bind(&controls);
        let at = h.detect_pos();
        let mut status = None;
        let mut frames = vec![
            vec![egui::Event::PointerMoved(at)],
            vec![button(at, true)],
            vec![button(at, false)],
        ];
        frames.extend((0..200).map(|_| Vec::new()));
        for events in frames {
            let time = h.time;
            undo.frame(
                &controls,
                GestureInput {
                    now: time,
                    ..Default::default()
                },
                || {
                    h.run(events);
                },
            );
            if h.status.is_some() {
                status = h.status.clone();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(status.as_deref(), Some("Root: A3 +20 ct"));
        assert_eq!(h.get("Root Key"), 57.0);
        assert!(
            (h.get("Fine Tune") + 20.0).abs() < 2.0,
            "{}",
            h.get("Fine Tune")
        );
        assert_eq!(undo.pushed(), 1);
        assert!(undo.undo(&controls, None));
        assert_eq!(h.get("Root Key"), 60.0);
        assert_eq!(h.get("Fine Tune"), 0.0);
    }

    #[test]
    fn detect_on_a_noise_burst_says_no_clear_pitch() {
        let mut h = Harness::loaded();
        h.load_tone(0.0, true);
        assert_eq!(h.detect().as_deref(), Some("No clear pitch found"));
        assert_eq!(h.get("Root Key"), 60.0);
    }

    #[test]
    fn detect_is_inactive_without_a_sample() {
        let mut h = Harness::new();
        let at = h.detect_pos();
        h.click(at);
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.run(Vec::new());
        }
        assert!(h.status.is_none());
        assert!(h.cache.detect.is_none());
    }

    /// Clicks the centre of `label`.
    fn click_text(h: &mut Harness, label: &str) {
        let shapes = h.shapes();
        h.click(text(&shapes, label).center());
    }

    /// The Stretch switch: at the pane's inner right edge, in the heading row.
    fn stretch_switch_pos(h: &mut Harness) -> egui::Pos2 {
        let shapes = h.shapes();
        let heading = text(&shapes, "STRETCH");
        let plate = plates(&shapes)[STRETCH];
        egui::pos2(plate.right() - 12.0, heading.center().y)
    }

    #[test]
    fn the_stretch_switch_turns_stretch_on() {
        let mut h = Harness::loaded();
        assert_eq!(h.get("Stretch"), 0.0);
        let at = stretch_switch_pos(&mut h);
        h.click(at);
        assert_eq!(h.get("Stretch"), 1.0);
        let at = stretch_switch_pos(&mut h);
        h.click(at);
        assert_eq!(h.get("Stretch"), 0.0);
    }

    #[test]
    fn the_bars_readout_follows_the_tempo_and_the_play_region() {
        // One second at 120 BPM in 4/4 is half a bar.
        let mut h = Harness::loaded();
        h.set("Stretch", 1.0);
        assert!(find_text(&h.shapes(), "0.5 bars").is_some());
        h.set("Sample Tempo", 180.0);
        assert!(find_text(&h.shapes(), "0.75 bars").is_some());
        h.set("Play End", 0.5);
        assert!(find_text(&h.shapes(), "0.38 bars").is_some());
        assert_eq!(sample_bars(1.0, 120.0, 4.0), Some(0.5));
        assert_eq!(sample_bars(0.0, 120.0, 4.0), None);
        assert_eq!(
            sample_bars(1.5, 120.0, 3.0),
            Some(1.0),
            "a 3/4 bar is 3 quarters"
        );
    }

    #[test]
    fn keep_onsets_toggles() {
        let mut h = Harness::loaded();
        h.set("Stretch", 1.0);
        assert_eq!(h.get("Keep Onsets"), 1.0);
        click_text(&mut h, "Keep onsets");
        assert_eq!(h.get("Keep Onsets"), 0.0);
        click_text(&mut h, "Keep onsets");
        assert_eq!(h.get("Keep Onsets"), 1.0);
    }

    /// The pill is as wide as its neighbours in Keys and its label fits inside it.
    #[test]
    fn keys_keep_tempo_sits_in_keys_under_reverse_as_wide_as_the_other_pills() {
        let shapes = Harness::loaded().shapes();
        let keys = plates(&shapes)[KEYS];
        let label = text(&shapes, "Keep tempo");
        let face = pill(&shapes, "Keep tempo");
        assert!(keys.contains_rect(face), "inside Keys");
        assert!(
            !plates(&shapes)[STRETCH].contains(label.center()),
            "not in Stretch"
        );
        assert!(face.contains_rect(label), "label {label:?} fits {face:?}");
        assert!(
            face.top() > pill(&shapes, "Reverse").bottom() - 0.5,
            "under Reverse"
        );
        assert!((face.width() - pill(&shapes, "Reverse").width()).abs() < 0.5);
    }

    #[test]
    fn keys_keep_tempo_is_inactive_without_stretch() {
        let mut h = Harness::loaded();
        assert_eq!(h.get("Keys Keep Tempo"), 0.0);
        click_text(&mut h, "Keep tempo");
        assert_eq!(h.get("Keys Keep Tempo"), 0.0, "Stretch is off");
        h.set("Stretch", 1.0);
        click_text(&mut h, "Keep tempo");
        assert_eq!(h.get("Keys Keep Tempo"), 1.0);
        click_text(&mut h, "Keep tempo");
        assert_eq!(h.get("Keys Keep Tempo"), 0.0);
    }

    #[test]
    fn with_stretch_on_the_grid_follows_the_sample_tempo() {
        assert_eq!(grid_tempo(true, 90.0, 120.0), 90.0);
        assert_eq!(grid_tempo(false, 90.0, 120.0), 120.0);
    }

    /// Slicer mode takes the sample's tempo for the grid even with Stretch off, as Beats and
    /// the timing readout do; Playback without Stretch keeps the song's.
    #[test]
    fn the_grid_tempo_is_the_samples_in_slicer_mode_and_with_stretch_only() {
        let h = Harness::loaded();
        h.set("Sample Tempo", 90.0);
        let own = |h: &Harness| {
            let p = Panes {
                handle: &h.handle,
                salt: 0,
                has_sample: true,
                total_secs: 2.0,
                quarters_per_bar: 4.0,
                song_bpm: 120.0,
                file_tempo: None,
                detecting: false,
                sending_to_kit: false,
                detect_clicked: Default::default(),
            };
            p.grid_follows_sample_tempo()
        };
        assert!(!own(&h), "Playback without Stretch follows the song");
        h.set("Stretch", 1.0);
        assert!(own(&h));
        h.set("Stretch", 0.0);
        h.set("Mode", 1.0);
        assert!(own(&h), "the Slicer follows the sample");
    }

    #[test]
    fn the_info_strip_reads_sample_tempo() {
        let mut h = Harness::loaded();
        h.set("Sample Tempo", 240.0);
        assert!(find_text(&h.shapes(), "1 bar \u{b7} 240.0 BPM").is_some());
        assert_eq!(tempo_label(100.0, Some(2.0)), "2 bars \u{b7} 100.0 BPM");
    }

    #[test]
    fn other_keys_repitch_is_said_only_with_stretch_and_key_track_on() {
        let mut h = Harness::loaded();
        for (stretch, tracking, said) in [
            (0.0, 1.0, false),
            (1.0, 0.0, false),
            (1.0, 1.0, true),
            (0.0, 0.0, false),
        ] {
            h.set("Stretch", stretch);
            h.set("Keyboard Tracking", tracking);
            let shapes = h.shapes();
            assert_eq!(
                find_text(&shapes, REPITCH_NOTE).is_some(),
                said,
                "{stretch} {tracking}"
            );
        }
    }

    #[test]
    fn the_repitch_note_goes_with_keys_keep_tempo_on() {
        let mut h = Harness::loaded();
        h.set("Stretch", 1.0);
        h.set("Keyboard Tracking", 1.0);
        assert!(find_text(&h.shapes(), REPITCH_NOTE).is_some());
        h.set("Keys Keep Tempo", 1.0);
        assert!(find_text(&h.shapes(), REPITCH_NOTE).is_none());
        h.set("Keys Keep Tempo", 0.0);
        assert!(find_text(&h.shapes(), REPITCH_NOTE).is_some());
    }

    #[test]
    fn the_info_strip_estimates_bars_from_the_length() {
        // One second at the default 120 BPM, 4/4: half a bar.
        let mut h = Harness::loaded();
        let shapes = h.shapes();
        assert!(find_text(&shapes, "0.5 bars \u{b7} 120.0 BPM").is_some());
    }
}

#[cfg(test)]
mod envelope_visible_points_tests {
    use super::*;

    fn params_with(
        attack_secs: f32,
        hold_secs: f32,
        decay_secs: f32,
        sustain_level: f32,
        release_secs: f32,
    ) -> resampling::AdsrParams {
        resampling::AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs,
            attack_tension: 0.0,
            hold_secs,
            decay_secs,
            decay_tension: 0.0,
            sustain_level,
            release_secs,
            release_tension: 0.0,
        }
    }

    #[test]
    fn peak_lands_at_the_real_attack_time_not_stretched_to_fill_the_window() {
        // A 0.1s attack in a 1s window peaks near x = 0.1, not x = 1.0.
        let params = params_with(0.1, 0.0, 0.05, 0.7, 0.05);
        let points = envelope_visible_points(params, 0.0, 1.0, 200);
        let peak = points
            .iter()
            .max_by(|a, b| a.level.partial_cmp(&b.level).unwrap())
            .unwrap();
        assert!(
            (peak.x - 0.1).abs() < 0.02,
            "expected the peak near x=0.1 (the real attack time), got x={}",
            peak.x
        );
    }

    #[test]
    fn a_fast_envelope_ends_well_before_a_long_visible_window() {
        // A short envelope in a long window ends near its real duration.
        let params = params_with(0.01, 0.0, 0.01, 0.5, 0.01);
        let points = envelope_visible_points(params, 0.0, 10.0, 200);
        let last = points.last().unwrap();
        assert!(
            last.x < 0.02,
            "a 0.03s-total envelope in a 10s window should end near x=0.003, got x={}",
            last.x
        );
    }

    #[test]
    fn a_slow_envelope_runs_past_a_short_visible_window() {
        // A slow envelope in a short window starts at the origin and may
        // end past x=1.0.
        let params = params_with(2.0, 0.0, 2.0, 0.5, 2.0);
        let points = envelope_visible_points(params, 0.0, 0.2, 200);
        assert!(
            (points.first().unwrap().x).abs() < 1e-4,
            "must still start at the window's own origin"
        );
        assert!(
            points.last().unwrap().x > 1.0,
            "a 6s envelope in a 0.2s window should run well past x=1.0, got x={}",
            points.last().unwrap().x
        );
    }

    /// An exponential Release set under its 10 ms minimum plays 10 ms: the
    /// curve keeps that shape and reaches silence, never cut off early.
    #[test]
    fn a_release_under_the_exponential_minimum_is_drawn_whole() {
        let mut short = params_with(0.0, 0.0, 0.002, 1.0, 0.002);
        short.fall = resampling::Fall::Exponential;
        let mut floor = short;
        floor.release_secs = 0.01;
        let a = envelope_visible_points(short, 0.0, 0.1, 200);
        let b = envelope_visible_points(floor, 0.0, 0.1, 200);
        assert_eq!(a.len(), b.len());
        for (p, q) in a.iter().zip(&b) {
            assert!((p.x - q.x).abs() < 1e-6 && (p.level - q.level).abs() < 1e-6);
        }
        let last = a.last().unwrap();
        assert!(last.level < 1e-3, "ends in silence: {}", last.level);
        // The 2 ms Decay and Release each last their 10 ms minimum.
        assert!((last.x - 0.2).abs() < 1e-3, "after 20 ms: x={}", last.x);
    }

    #[test]
    fn scrolling_the_window_shifts_the_curve_by_the_same_amount() {
        // Panning by 0.5s shifts every x by exactly -0.5 / visible_secs.
        let params = params_with(0.1, 0.0, 0.1, 0.5, 0.1);
        let unscrolled = envelope_visible_points(params, 0.0, 1.0, 50);
        let scrolled = envelope_visible_points(params, 0.5, 1.0, 50);
        for (a, b) in unscrolled.iter().zip(scrolled.iter()) {
            assert!(
                (a.x - 0.5 - b.x).abs() < 1e-4,
                "expected a rigid -0.5 shift: unscrolled.x={} scrolled.x={}",
                a.x,
                b.x
            );
        }
    }
}
