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
use crate::texts;

mod slice_pane;

#[cfg(test)]
mod slicer_tests;
pub(crate) use slice_pane::{SliceAction, SliceEdit};

use super::panel_probe::{invisible_probe, probe_controls_from, PerScale, PROBE_SALT};
use super::widgets::{
    adsr_indices, button_pill, compute_waveform_peaks_rms_with, compute_waveform_peaks_with,
    control_choice_pill, control_pills, db_format, drag_gesture_edge, draw_adsr_knob_cluster,
    dropdown, envelope_curve_overlay_ui, envelope_curve_points, fine_scale, inactive_look,
    label_knob_row_width, label_knob_row_with, labeled_knob_control_sized, percent_of_control,
    piano_strip, pill_width_for, push_to_floor, split_hold, stretch_last, text_width, titled_pane,
    titled_pane_with_switch, toggle_pill, top_row_gap, waveform_peaks_ui, waveform_playhead_ui,
    waveform_region_ui, waveform_rms_ui, waveform_scrollbar, widget_state_scope,
    widget_state_scope_why, AdsrLabels, AdsrLayout, BrowseDialog, DragField, DropdownOpts, IntKnob,
    KnobFormat, KnobSize, MarkerBand, PillSpec, ValueKnob, WaveView, WidgetState,
    ADSR_KNOB_SPACING, BLOCK_GAP, FINE_FORMAT, PANEL_ROW_GAP, PUSH_TO_FLOOR_SLACK, STEP_FORMAT,
    WAVEFORM_EDITOR_HEIGHT,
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
/// Salt offset for the Slicing pane's in-pane controls probe, apart from `FLOOR_PROBE_SALT`'s.
const SLICE_CONTROLS_PROBE_SALT: usize = 0x0f20_0e00;
/// The waveform's text when nothing is loaded.
const EMPTY_TEXT: &str = "No sample \u{2014} browse or drop one on the track";

/// The Loop Mode param's values: 0 is Off, the header switch's off state.
const LOOP_OFF: f32 = 0.0;
const LOOP_FORWARD: f32 = 1.0;
/// The loop mode pills, in the order they stand (the values are the param's, 1..=3).
fn loop_mode_pills() -> [PillSpec<'static>; 3] {
    [
        PillSpec::new(1, "Forward"),
        PillSpec::new(3, "Fwd + release").with_hover(texts::text("sampler.loop.fwd_release")),
        PillSpec::new(2, "Ping-Pong"),
    ]
}
/// The space between a pane's columns (Loop's), on top of the item spacing.
const COLUMN_GAP: f32 = 12.0;
/// The Sample pane's toggles: (param, pill label, hover key), one column.
const SAMPLE_TOGGLES: [(&str, &str, &str); 3] = [
    ("Normalize", "Normalize", "sampler.normalize"),
    ("Swap Stereo", "Swap L/R", "sampler.swap_stereo"),
    ("Remove DC Offset", "Remove DC", "sampler.remove_dc"),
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
    /// "Create MIDI clip": the slices for the app to place as a clip after the window loop.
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

    /// Where a note at the Root key starts in the picture and how fast it runs through it
    /// (`envelope_placement`), from the heard values of Stretch, Sample Tempo, Step and Fine.
    fn envelope_placement(
        &self,
        ui: &egui::Ui,
        play_start: f32,
        slice: Option<&crate::clap_host::SamplerSlice>,
    ) -> (f32, f32) {
        let value = |name: &str| {
            self.control(name)
                .map_or(0.0, |c| super::widgets::heard_shown(ui, c))
        };
        let stretch_ratio = self
            .stretching()
            .then(|| f64::from(value("Sample Tempo")) / f64::from(self.song_bpm));
        let step = value("Coarse Tune").round() + value("Fine Tune") / 100.0;
        envelope_placement(stretch_ratio, step, play_start, slice)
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
            format!("{hover}. {}", texts::text("sampler.slicer_automation_lag"))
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
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Live);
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
        // Rows of panes are `PANEL_ROW_GAP` apart (added where a pane row meets a block); the
        // parts of the display block and the piano strip sit `BLOCK_GAP` apart.
        ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, BLOCK_GAP);
        let sizes = RowSizes::measure(ui, salt);
        let wave_width = sizes.width + cache.extra.x;
        follow_width(cache, wave_width);
        refresh_peaks(cache, handle, bucket_count(wave_width));
        let picked = browse_for_sample(ui, handle, picker);
        top_row_gap(ui);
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

        ui.add_space(PANEL_ROW_GAP - BLOCK_GAP);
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
        ui.add_space(PANEL_ROW_GAP - BLOCK_GAP);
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
        let strip = draw_strip(
            ui,
            &p,
            sizes.width,
            view.as_ref().map(|v| (v, sounding)),
            track.instrument_readouts().held_keys(),
        );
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
            // Pills of one group, not panes.
            ui.spacing_mut().item_spacing.x = BLOCK_GAP;
            control_choice_pill(ui, mode, 0, "Playback", w)
                .on_hover_text(texts::text("sampler.mode.playback"));
            let state = WidgetState::active_if(p.has_sample || was_slicer);
            widget_state_scope_why(
                ui,
                state,
                texts::text("sampler.mode.slicer_inactive"),
                |ui| {
                    control_choice_pill(ui, mode, 1, "Slicer", w)
                        .on_hover_text(texts::text("sampler.mode.slicer"));
                },
            );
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
        lines.push(texts::fill(
            "sampler.slices_left_out",
            &[("count", &counts.0), ("max", &sample_asset::MAX_SLICES)],
        ));
    }
    if counts.1 != said.1 && counts.1 > 0 {
        lines.push(texts::fill(
            "sampler.slices_without_key",
            &[("count", &counts.1)],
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
    cache.detect = OneShot::spawn("sampler-detect", move || {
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
/// both set the root through here, folded into A3..F5 (`app_samples::fold_root`).
pub(crate) fn apply_detected_root(
    controls: &[effects::EffectControl],
    found: pitch_detect::Detected,
) -> String {
    let (note, name) = crate::app_samples::placed_root(found.note);
    if let Some(root) = find_control(controls, "Root Key") {
        crate::parameters::apply_user_edit(root, f32::from(note));
    }
    if let Some(fine) = find_control(controls, "Fine Tune") {
        let value = (-found.cents).clamp(fine.min(), fine.max());
        crate::parameters::apply_user_edit(fine, value);
    }
    format!("{name} {:+.0} ct", found.cents)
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
    held_keys: u128,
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
        held_keys,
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
        .on_hover_text(texts::text("sampler.browse"))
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
) -> egui::Response {
    let width = knob_width(ui, label, size);
    labeled_knob_control_sized(ui, label, salt, ctrl, size, format, width / size.px())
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
                toggle_pill(ui, c, label, w).on_hover_text(texts::text(hover));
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
            for (name, label, key, format, hover) in [
                (
                    "Coarse Tune",
                    "Step",
                    "coarse",
                    STEP_FORMAT,
                    "sampler.coarse",
                ),
                ("Fine Tune", "Fine", "fine", FINE_FORMAT, "sampler.fine"),
            ] {
                if let Some(c) = p.control(name) {
                    // Bipolar: untouched reads as no arc at 0, the way Pan does.
                    label_knob_row_with(ui, label, (salt, key), c, size, format, w, true)
                        .1
                        .on_hover_text(texts::text(hover));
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
                    let (stages, hold) = split_hold(&indices);
                    draw_adsr_knob_cluster(
                        ui,
                        &p.handle.controls,
                        &stages,
                        AdsrLayout::Row { hold },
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
            switch.on_hover_text(texts::text("sampler.envelope"));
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

/// Two columns under the title: Key track, Root and Detect; Keep tempo (the Keys Keep Tempo
/// switch) and the whole-sample Reverse. The pills of both columns take the Root row's width (or the widest
/// label's), measured on an invisible copy of the row. Reverse and Keys keep tempo are playback settings: the Slicer
/// reverses per slice and keeps no keys' tempo, and this pane is drawn in Playback only.
fn keys_pane(ui: &mut egui::Ui, p: &Panes, height: f32, width: Option<f32>) -> egui::Rect {
    titled_pane(ui, "Keys", height, width, |ui| {
        let salt = p.salt;
        let tracking_ctrl = p.control("Keyboard Tracking");
        // The plugin ignores Root while Key track is off.
        let tracking = tracking_ctrl.is_none_or(|c| c.value.get() >= 0.5);
        let root = p.control("Root Key");
        let pill_w = pill_width_for(
            ui,
            &["Key track", DETECT_LABEL, KEYS_KEEP_TEMPO_LABEL, "Reverse"],
        );
        // The Root row's width or the widest pill's, for both columns.
        let col_w = match root {
            Some(root) => {
                let mut probe = invisible_probe(ui, ("sampler_root_row", salt));
                root_readout(&mut probe, root, tracking);
                probe.min_rect().width().max(pill_w)
            }
            None => pill_w,
        };
        ui.horizontal_top(|ui| {
            column(ui, col_w, 0.0, |ui| {
                if let Some(c) = tracking_ctrl {
                    toggle_pill(ui, c, "Key track", col_w)
                        .on_hover_text(texts::text("sampler.key_track"));
                }
                let Some(root) = root else {
                    return;
                };
                root_readout(ui, root, tracking);
                widget_state_scope(ui, WidgetState::active_if(p.has_sample), |ui| {
                    let response = button_pill(ui, DETECT_LABEL, p.detecting, col_w)
                        .on_hover_text(texts::text("sampler.detect"));
                    if response.clicked() && p.has_sample && !p.detecting {
                        p.detect_clicked.set(true);
                    }
                });
            });
            ui.add_space(COLUMN_GAP);
            column(ui, col_w, 0.0, |ui| {
                if let Some(keys) = p.control("Keys Keep Tempo") {
                    let hover = if p.stretching() {
                        "sampler.keys_keep_tempo_stretched"
                    } else {
                        "sampler.keys_keep_tempo"
                    };
                    toggle_pill(ui, keys, KEYS_KEEP_TEMPO_LABEL, col_w)
                        .on_hover_text(texts::text(hover));
                }
                if let Some(c) = p.control("Reverse") {
                    toggle_pill(ui, c, "Reverse", col_w)
                        .on_hover_text(texts::text("sampler.reverse"));
                }
            });
        });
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
    response.on_hover_text(texts::text("sampler.root"));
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
                let labels = loop_mode_pills().map(|pill| pill.label);
                let w = pill_width_for(ui, &labels);
                column(ui, w, floor, |ui| {
                    control_pills(ui, mode, &loop_mode_pills(), w)
                });
                ui.add_space(COLUMN_GAP);
            }
            let w = pill_width_for(ui, &[GRID_LABEL, START_ZERO_LABEL, END_ZERO_LABEL]);
            column(ui, w, floor, |ui| {
                clicks.grid = grid_pill(ui, snap_to_grid, w).clicked();
                widget_state_scope(ui, snaps_on, |ui| {
                    clicks.start_to_zero = button_pill(ui, START_ZERO_LABEL, false, w)
                        .on_hover_text(texts::text("sampler.loop.start_to_zero"))
                        .clicked();
                    clicks.end_to_zero = button_pill(ui, END_ZERO_LABEL, false, w)
                        .on_hover_text(texts::text("sampler.loop.end_to_zero"))
                        .clicked();
                });
            });
            if p.control("Loop Crossfade").is_some() {
                ui.add_space(COLUMN_GAP);
                column(ui, knob_width(ui, "Xfade", KnobSize::M), floor, |ui| {
                    if let Some(xfade) = p.control("Loop Crossfade") {
                        knob(
                            ui,
                            "Xfade",
                            (p.salt, "xfade"),
                            xfade,
                            KnobSize::M,
                            percent_of_control(xfade),
                        )
                        .on_hover_text(texts::text("sampler.loop.xfade"));
                    }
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
    switch.on_hover_text(texts::text("sampler.loop.switch"));
    (rect, clicks)
}

/// The panel's Grid snap (`WaveformCache::snap_to_grid`), in Playback's Loop pane and beside
/// the mode toggle in Slicer mode: one state, one pill.
fn grid_pill(ui: &mut egui::Ui, on: bool, width: f32) -> egui::Response {
    button_pill(ui, GRID_LABEL, on, width).on_hover_text(texts::text("sampler.grid"))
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
            .on_hover_text(texts::text("sampler.keep_onsets"));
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
    switch.on_hover_text(texts::text("sampler.stretch"));
    rect
}

/// The row's width: the label, the longest length text and the knob.
fn length_row_width(ui: &egui::Ui) -> f32 {
    let text = |t: &str| text_width(ui, t, egui::TextStyle::Body);
    (text(LENGTH_LABEL) + text("0.00 bars") + LENGTH_KNOB.px() + 2.0 * ui.spacing().item_spacing.x)
        .ceil()
}

/// A row `width` wide and a Length knob tall, its content laid left to right on the centre line.
fn knob_row_ui(ui: &mut egui::Ui, width: f32) -> egui::Ui {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, LENGTH_KNOB.px()), egui::Sense::hover());
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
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
    widget_state_scope_why(ui, state, texts::text("sampler.length_inactive"), |ui| {
        let mut row = knob_row_ui(ui, width);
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
            hover: texts::text("sampler.length"),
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
    // Key track is unused in Slicer mode (`slices` is set there).
    let repitch = slices.is_none()
        && p.stretching()
        && p.is_on("Keyboard Tracking")
        && !p.is_on("Keys Keep Tempo");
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
    // The frames the crossfade really uses, by the plugin's own limit, as fractions of the
    // sample: what Forward fades ends at the loop end; Ping-Pong blends around both turns.
    let (play, (loop_a, loop_b)) = drawn.regions(frame_count);
    let limits = sample_asset::LoopSettings {
        start: loop_a,
        end: loop_b,
        crossfade_len: (super::widgets::heard_shown(ui, crossfade).clamp(0.0, 1.0)
            * (loop_b - loop_a) as f32) as usize,
        play_end: play.end,
        ..Default::default()
    };
    let frac = |frames: usize| frames as f32 / frame_count.max(1) as f32;
    let pingpong = p
        .control("Loop Mode")
        .is_some_and(|c| c.value.get().round() as i32 == 2);
    let fades: Vec<(f32, f32)> = if pingpong {
        let (at_start, at_end) = limits.turn_halves(frame_count);
        let (a, b) = (frac(at_start), frac(at_end));
        vec![(start - a, start + a), (end - b, end + b)]
    } else {
        vec![(end - frac(limits.fade_len()), end)]
    };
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

    if loop_len > 0.0 && !p.slicer() {
        for (from, to) in fades.into_iter().filter(|(from, to)| to > from) {
            let (from, to) = (view.visible_frac_of(from), view.visible_frac_of(to));
            waveform_region_ui(ui, plot_rect, from, to, region_color);
        }
    }

    // The envelope as heard at the Root key: it starts where a note starts (Play Start, the
    // selected slice) and runs through the picture at the note's speed. Release starts as Decay
    // ends since a static preview has no note-off. Mapped like the grid, so zoom/pan move it
    // in step.
    let envelope_on = p.control("Envelope").is_none() || p.is_on("Envelope");
    if envelope_on && total_secs > 0.0 {
        if let Some(params) = read_adsr_params(ui, p.handle) {
            let selected = slices.and_then(|(view, _)| view.selected());
            let (origin, speed) =
                p.envelope_placement(ui, set.play_start, selected.map(|(_, s)| s));
            let (scroll, visible) = envelope_window(
                origin * total_secs,
                speed,
                view.scroll_secs,
                view.visible_secs,
            );
            let visible_points =
                envelope_visible_points(params, scroll, visible, bucket_count(width));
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
        &p.slicer_lag(texts::text("sampler.marker.play_start")),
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
        &p.slicer_lag(texts::text("sampler.marker.play_end")),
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
                texts::text("sampler.marker.loop_start"),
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
                texts::text("sampler.marker.loop_end"),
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
        size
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

/// Where a note at the Root key starts in the picture (a fraction of the sample) and how many
/// picture seconds it runs through per heard second, negative for a reversed slice, which
/// runs left from its end. Stretch (the ratio of Sample Tempo to the song's) plays the sample
/// at the song's tempo, Step and Fine baked in; without it Step (semitones, Fine included)
/// speeds the sample up or down. A slice's own pitch comes on top.
fn envelope_placement(
    stretch_ratio: Option<f64>,
    step: f32,
    play_start: f32,
    slice: Option<&crate::clap_host::SamplerSlice>,
) -> (f32, f32) {
    let speed = match stretch_ratio {
        Some(ratio) => (1.0 / stretch::bounded_ratio(ratio)) as f32,
        None => (step / 12.0).exp2(),
    };
    match slice {
        None => (play_start, speed),
        Some(s) => {
            let speed = speed * (s.slice.pitch / 12.0).exp2();
            if s.slice.reverse {
                (s.slice.end, -speed)
            } else {
                (s.played_start, speed)
            }
        }
    }
}

/// The picture's window in the envelope's own seconds, for an envelope that starts `origin_secs`
/// into the picture and runs through it `speed` picture seconds per heard second (negative:
/// to the left): the one map from envelope time to picture position
/// (`envelope_visible_points` reads it).
fn envelope_window(
    origin_secs: f32,
    speed: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> (f32, f32) {
    ((scroll_secs - origin_secs) / speed, visible_secs / speed)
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
            x: (abs_secs - scroll_secs) / visible_secs,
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
mod envelope_visible_points_tests;
#[cfg(test)]
mod panel_tests;
