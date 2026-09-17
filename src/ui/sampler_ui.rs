//! The bundled Sampler's own dedicated editor panel (`plans/
//! G.BetterSampler.md` phase 5) — reached via `effects_ui::draw_
//! instrument_panel`'s plugin-id dispatch, the same pattern `triadic_synth_ui`
//! and `parametric_eq_ui` use. Top to bottom: the "Envelope" toggle plus
//! (if on) the shared AHDSR knob cluster, then the waveform view (a dim
//! background trace of the untouched original file, the edit-applied
//! "effective" trace on top of it, loop markers, a live playhead, and
//! the AHDSR curve overlay), then plain controls for everything else —
//! built from as much of the existing widget library (`ui/widgets.rs`)
//! as fits, with only the waveform+marker/curve/playhead views
//! genuinely new (and put in `widgets.rs`, not here, specifically so a
//! future Recorder panel can reuse them too — see that plan's own
//! section 8).
//!
//! Every control here reads/writes the exact same `effects::
//! EffectControl` atomics the generic fallback panel
//! (`draw_generic_instrument_panel`) already does — this is a richer
//! *view* over the same live state, not a different mechanism. Looked
//! up by exact param name (same "opt-in by name match" convention
//! `ADSR_PARAM_NAMES`/`draw_adsr_knob_cluster` already use), so a
//! missing/renamed control just makes that one row disappear rather
//! than panicking.
//!
//! Zoom/scroll (Ctrl+scroll, middle-drag, and a scrollbar under the
//! waveform — the same three gestures `ui/timeline.rs` already gives
//! the Tracks pane and piano roll, reused here via that module's own
//! unit-agnostic `span_to_x`/`apply_span_zoom_gesture`/`apply_span_pan_
//! gesture`/`draw_span_scrollbar`, just with plain seconds as the unit
//! instead of beats), zero-crossing-snap buttons next to the loop
//! markers (`sample_asset::snap_to_zero_crossing`), and a tempo/bar
//! grid drawn behind the waveform (computed fresh from the project's
//! live tempo every frame, so retuning the song moves the grid
//! immediately) round out `plans/G.BetterSampler.md` section 5's three
//! previously-deferred items.

use crate::lock::LockIgnorePoison;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use super::timeline::{apply_span_pan_gesture, apply_span_zoom_gesture, draw_span_scrollbar};
use super::widgets::{
    compute_waveform_peaks_with, draw_adsr_knob_cluster, draw_tempo_grid,
    envelope_curve_overlay_ui, envelope_curve_points, knob_ui, labeled_knob_control_sized,
    visible_frac_to_whole_frac, waveform_frame_ui, waveform_marker_ui, waveform_peaks_ui,
    waveform_playhead_ui, waveform_region_ui, whole_frac_to_visible_frac, AdsrLabels, KnobFormat,
    KnobSize, ADSR_PARAM_NAMES,
};
use crate::{effects, name_color, theme, ClapInstrumentHandle};

/// GUI-side decoded copy of whatever `handle.sample_path` currently
/// names, kept only for drawing the waveform — entirely separate from
/// the plugin's own internal `SampleAsset`; re-decoded only when the
/// path changes, and its edit-applied ("effective") peaks recomputed
/// only when the relevant edit controls actually change. Lives on
/// `Track`, one per instrument editor.
#[derive(Default)]
pub(crate) struct WaveformCache {
    path: Option<PathBuf>,
    asset: Option<sample_asset::SampleAsset>,
    /// The untouched original file's own peaks — drawn as a dim
    /// background trace, per the user's own request: always show what
    /// the sample originally was, with the edit-applied state on top of
    /// it. Bucketed over the *currently visible* window (`scroll_secs
    /// ..scroll_secs+visible_secs`), not the whole file — re-bucketing
    /// on zoom/pan is what actually reveals more detail as you zoom in,
    /// rather than just stretching the same handful of buckets wider.
    raw_peaks: Vec<(f32, f32)>,
    edited_peaks: Vec<(f32, f32)>,
    applied_edits: Option<EditsSnapshot>,
    /// The waveform's own zoom/pan window, in seconds — deliberately
    /// *not* beats: this is scrolling through *audio*, not musical
    /// time, so the window a user has zoomed into shouldn't jump around
    /// just because the project's tempo changes. The tempo/bar grid
    /// drawn on top of the waveform is computed fresh from the live
    /// tempo every frame regardless of this window (see `draw_waveform_
    /// and_loop_section`'s own grid-drawing code).
    visible_secs: f32,
    scroll_secs: f32,
    /// `(applied_edits, (scroll_secs, visible_secs))` the peaks above
    /// were last computed for — recomputed whenever either half
    /// changes; see `ensure_waveform_cache`.
    applied_view: Option<(f32, f32)>,
    /// Whether dragging a loop marker snaps to the nearest beat of the
    /// tempo grid (`draw_tempo_grid`) — the Sampler's own toggle,
    /// deliberately independent of the main transport's own `snap_
    /// enabled` (which governs clip placement on the Tracks pane, a
    /// different kind of snapping entirely). Off by default: most
    /// loaded samples aren't tempo-locked material, so snapping loop
    /// points to a grid that may have nothing to do with the sample
    /// would more often surprise than help.
    snap_to_grid: bool,
}

/// Peaks are computed once per loaded file at this many buckets —
/// enough detail for a full-width panel at typical window sizes without
/// recomputing (or storing) one bucket per sample for a multi-minute
/// file.
const WAVEFORM_BUCKET_COUNT: usize = 512;
const WAVEFORM_HEIGHT: f32 = 110.0;
/// How far in you can zoom the waveform, in seconds — small enough to
/// clearly see individual ripples/zero-crossings for snapping, not so
/// small that the view can collapse to a single sample and divide by
/// zero anywhere downstream.
const WAVEFORM_MIN_VISIBLE_SECS: f32 = 0.01;
const WAVEFORM_SCROLLBAR_HEIGHT: f32 = 10.0;
/// How far outward (in frames, both directions) `snap_to_zero_crossing`
/// searches from a loop marker's current position — generous enough to
/// find a genuine crossing nearby without scanning the whole file; at a
/// typical 44.1/48kHz rate this is on the order of 40ms either side.
const ZERO_CROSSING_SEARCH_RADIUS: usize = 2000;
/// A resample target used purely so `audio::load_audio_file_resampled`
/// has one to work with — the waveform is a visual peaks plot, so the
/// exact rate doesn't affect what it looks like, only how many raw
/// samples get decoded before bucketing.
const WAVEFORM_DECODE_SAMPLE_RATE: u32 = 48_000;
/// The Envelope-button-plus-AHDSR-cluster row's own fixed height — tall
/// enough for `draw_adsr_knob_cluster`'s own natural height (a label
/// line above each `KnobSize::L` knob) with a little headroom. Fixed
/// regardless of whether the cluster is actually drawn (the Envelope
/// toggle is off) — see this row's own call site for why.
const ADSR_ROW_HEIGHT: f32 = 56.0;
/// How much wider than a knob's own diameter the Sampler's Envelope/
/// AHDSR/Gain row reserves per knob column — full-word labels
/// ("Sustain", "Release", "Gain") need more room than the knob itself.
/// Passed explicitly to `draw_adsr_knob_cluster`/`labeled_knob_control_
/// sized` rather than baked into their own defaults, since TriadicSynth's
/// identical cluster (short labels: "Sus"/"Rel") already fits at the
/// plain `1.0` those default to, and widening it anyway once grew
/// TriadicSynth's own headless-measured wrapper window out from under it —
/// see `labeled_knob_control_sized`'s own doc comment.
const SAMPLER_KNOB_WIDTH_FACTOR: f32 = 1.8;
/// Reserved width for `draw_adsr_knob_cluster`'s own 5-slot layout when
/// right-aligning it via a leading spacer instead of a `right_to_left`
/// layout — `5 * KnobSize::L.px() * SAMPLER_KNOB_WIDTH_FACTOR + 4 * 3px`
/// inter-knob spacing (`5*28*1.8 + 4*3`), both from `ui/widgets.rs`. A
/// `right_to_left` wrapper was tried here first, but it also reordered
/// the cluster's own internal knobs — this way the cluster always
/// renders through its own unmodified, generic code path, in an
/// ordinary left-to-right row like every other call site.
const ADSR_CLUSTER_WIDTH: f32 = 264.0;
/// Same idea, for the single "Gain" knob shown next to it — `KnobSize::
/// L` (the same size as every AHDSR knob, per the user's own request),
/// so `KnobSize::L.px() * SAMPLER_KNOB_WIDTH_FACTOR` = `28*1.8`.
const GAIN_KNOB_WIDTH: f32 = 50.4;

fn control_by_name<'a>(
    handle: &'a ClapInstrumentHandle,
    name: &str,
) -> Option<&'a effects::EffectControl> {
    handle.controls.iter().find(|c| c.name == name)
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The subset of edit-related control values that change how the
/// "effective" waveform trace looks — snapshotted so `ensure_waveform_
/// cache` only re-reads through `SampleAsset::read_edited` (a
/// whole-buffer pass) when one of them actually changed, not every
/// frame.
#[derive(Clone, Copy, PartialEq)]
struct EditsSnapshot {
    reverse: bool,
    swap_stereo: bool,
    remove_dc: bool,
    normalize_mode: i32,
    output_gain_db: f32,
}

fn current_edits_snapshot(handle: &ClapInstrumentHandle) -> EditsSnapshot {
    let flag = |name: &str| control_by_name(handle, name).is_some_and(|c| c.value.get() >= 0.5);
    EditsSnapshot {
        reverse: flag("Reverse"),
        swap_stereo: flag("Swap Stereo"),
        remove_dc: flag("Remove DC Offset"),
        normalize_mode: control_by_name(handle, "Normalize")
            .map(|c| c.value.get().round() as i32)
            .unwrap_or(0),
        output_gain_db: control_by_name(handle, "Output Gain")
            .map(|c| c.value.get())
            .unwrap_or(0.0),
    }
}

/// Matches `plugins/slimphony_sampler`'s own `normalize_mode_from_param`
/// exactly (including the fixed -0.1/-18.0 dBFS targets) — this is a
/// *visual preview* of what the plugin's own edit stack does, so it has
/// to agree with the plugin's own numbers, not invent its own.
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

fn ensure_waveform_cache(
    cache: &mut WaveformCache,
    handle: &ClapInstrumentHandle,
    sample_path: &Option<PathBuf>,
) {
    if &cache.path != sample_path {
        cache.path = sample_path.clone();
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
        // A freshly (re)loaded sample always opens fully zoomed out —
        // whatever zoom/pan a *previous* sample was left at has no
        // meaning for a different file's own length.
        cache.visible_secs = cache_total_secs(cache).max(0.001);
        cache.scroll_secs = 0.0;
        cache.raw_peaks.clear();
        cache.edited_peaks.clear();
        cache.applied_edits = None;
        cache.applied_view = None;
    }

    let Some(asset) = cache.asset.as_mut() else {
        return;
    };
    let snapshot = current_edits_snapshot(handle);
    let view = (cache.scroll_secs, cache.visible_secs);
    if cache.applied_edits == Some(snapshot) && cache.applied_view == Some(view) {
        return;
    }
    asset.edits.reverse = snapshot.reverse;
    asset.edits.swap_stereo = snapshot.swap_stereo;
    asset.edits.remove_dc_offset = snapshot.remove_dc;
    asset.edits.normalize = normalize_mode_from_index(snapshot.normalize_mode);
    asset.recompute_caches();
    let gain = db_to_linear(snapshot.output_gain_db);

    // Bucket both traces over the currently *visible* frame range only
    // (see `WaveformCache::raw_peaks`'s own doc comment) — clamped to
    // the asset's real bounds since the view's own clamping happens
    // against `cache_total_secs` every frame in `draw_waveform_and_
    // loop_section`, but a stale view read here (same frame edits
    // changed and the asset just got shorter somehow) shouldn't panic.
    let sr = asset.sample_rate as f32;
    let frame_count = asset.frame_count() as i64;
    let start_frame = ((cache.scroll_secs * sr).round() as i64).clamp(0, frame_count);
    let end_frame = (((cache.scroll_secs + cache.visible_secs) * sr).round() as i64)
        .clamp(start_frame, frame_count);
    let visible_frame_count = (end_frame - start_frame).max(0) as usize;

    let raw_channels = asset.channels.max(1) as usize;
    let raw_data = asset.raw_data();
    cache.raw_peaks = compute_waveform_peaks_with(
        visible_frame_count,
        asset.channels,
        WAVEFORM_BUCKET_COUNT,
        |ch, frame| {
            let idx = (frame + start_frame) as usize * raw_channels + ch;
            raw_data.get(idx).copied().unwrap_or(0.0)
        },
    );
    cache.edited_peaks = compute_waveform_peaks_with(
        visible_frame_count,
        asset.channels,
        WAVEFORM_BUCKET_COUNT,
        |ch, frame| asset.read_edited(ch, frame + start_frame) * gain,
    );
    cache.applied_edits = Some(snapshot);
    cache.applied_view = Some(view);
}

pub(crate) fn draw_sampler_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    waveform_cache: &mut WaveformCache,
    tempo_bpm: f32,
    beats_per_bar: u32,
) {
    let sample_path = handle.sample_path.lock_ignore_poison().clone();
    ensure_waveform_cache(waveform_cache, handle, &sample_path);

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES
        .iter()
        .map(|want| handle.controls.iter().position(|c| c.name == *want))
        .collect();
    let salt = Arc::as_ptr(handle) as usize;

    let gain = control_by_name(handle, "Output Gain");
    if let Some(envelope_active) = control_by_name(handle, "Envelope") {
        let mut active = envelope_active.value.get() >= 0.5;
        // A fixed-height row — reserved via `allocate_ui_with_layout`'s
        // own desired-size mechanism (same one `labeled_knob_control`
        // uses to bound a knob's own column), not a bordered box: the
        // row can't reflow anything below it when toggling Envelope,
        // without a visible frame around the AHDSR cluster.
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), ADSR_ROW_HEIGHT), egui::Layout::left_to_right(egui::Align::TOP), |ui| {
            // Full manual control over gaps below — egui's own ambient
            // `item_spacing.x` between successive widgets in this row
            // would otherwise add unaccounted-for gaps on top of the
            // spacers computed here, which is exactly what pushed the
            // Gain knob out past the row's own right edge before.
            ui.spacing_mut().item_spacing.x = 0.0;

            // The standard button fill every ordinary (non mute/solo-
            // style) toggle in this app uses — egui's own themed
            // selection tint when on, its plain inactive-widget fill
            // otherwise; both already adapt to light/dark themes, unlike
            // a fixed app-palette accent color chosen for a different
            // semantic purpose (track Mute/Solo).
            let button = egui::Button::new("Envelope").fill(if active { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.inactive.bg_fill });
            if ui.add(button).on_hover_text("Shows and enables AHDSR envelope shaping; off plays the entire sample at full level regardless of the AHDSR knobs, ignoring note-off (a MIDI note stopping never chokes it early)").clicked() {
                active = !active;
                envelope_active.value.set(if active { 1.0 } else { 0.0 });
            }

            // The Gain knob always sits flush against the row's own
            // right edge; the AHDSR cluster (when shown) is centered in
            // whatever space is left between the button and Gain,
            // rather than crowding straight up against either one — see
            // `ADSR_CLUSTER_WIDTH`'s own doc comment for why this uses
            // plain spacers instead of a `right_to_left` layout.
            let remaining = ui.available_width();
            if active {
                let middle = (remaining - GAIN_KNOB_WIDTH).max(0.0);
                let side_gap = ((middle - ADSR_CLUSTER_WIDTH) / 2.0).max(0.0);
                ui.add_space(side_gap);
                if let Some(indices) = &adsr_indices {
                    draw_adsr_knob_cluster(ui, handle, indices, salt, AdsrLabels::Full, SAMPLER_KNOB_WIDTH_FACTOR);
                }
                ui.add_space(side_gap);
            } else {
                ui.add_space((remaining - GAIN_KNOB_WIDTH).max(0.0));
            }
            if let Some(gain) = gain {
                labeled_knob_control_sized(ui, "Gain", (Arc::as_ptr(handle), "gain_top"), gain, KnobSize::L, KnobFormat::Raw { decimals: 1, suffix: " dB" }, SAMPLER_KNOB_WIDTH_FACTOR);
            }
        });
        ui.separator();
    } else {
        // No "Envelope" control at all (an older/different plugin
        // build) — fall back to always showing the cluster, same as
        // before this toggle existed.
        ui.horizontal(|ui| {
            if let Some(indices) = &adsr_indices {
                draw_adsr_knob_cluster(
                    ui,
                    handle,
                    indices,
                    salt,
                    AdsrLabels::Full,
                    SAMPLER_KNOB_WIDTH_FACTOR,
                );
            }
            if let Some(gain) = gain {
                labeled_knob_control_sized(
                    ui,
                    "Gain",
                    (Arc::as_ptr(handle), "gain_top"),
                    gain,
                    KnobSize::L,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: " dB",
                    },
                    SAMPLER_KNOB_WIDTH_FACTOR,
                );
            }
        });
        ui.separator();
    }

    draw_waveform_and_loop_section(ui, handle, track, waveform_cache, tempo_bpm, beats_per_bar);
    ui.separator();

    egui::ScrollArea::vertical().show(ui, |ui| {
        draw_pitch_and_voice_controls(ui, handle);
    });
}

/// A stepped param (`min..=max`, integer values) shown as an
/// `egui::ComboBox` with `labels[value as usize]` as each entry — the
/// established pattern for a small fixed set of named choices elsewhere
/// in this app (`ui/top_bar.rs`'s time-signature/sample-rate/buffer-size
/// combos), reused here for the Sampler's own Loop Mode/Interpolation
/// choices rather than a raw 0..N slider a user would have to guess the
/// meaning of. `width`, if given, overrides the dropdown's own default
/// closed-button width (`ui/top_bar.rs`'s combos do the same for
/// theirs).
fn control_combo(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    labels: &[&str],
    width: Option<f32>,
) {
    let mut current = control.value.get().round() as usize;
    let text = labels.get(current).copied().unwrap_or("?");
    let mut combo = egui::ComboBox::from_id_salt(id_salt).selected_text(text);
    if let Some(width) = width {
        combo = combo.width(width);
    }
    combo.show_ui(ui, |ui| {
        for (i, label) in labels.iter().enumerate() {
            if ui.selectable_value(&mut current, i, *label).changed() {
                control.value.set(i as f32);
            }
        }
    });
}

fn control_checkbox(ui: &mut egui::Ui, label: &str, control: &effects::EffectControl) {
    let mut on = control.value.get() >= 0.5;
    if ui.checkbox(&mut on, label).changed() {
        control.value.set(if on { 1.0 } else { 0.0 });
    }
}

/// A labeled knob whose column width is whichever of the label or the
/// knob itself is wider (plain `ui.vertical_centered`, no fixed-width
/// bound) — unlike `labeled_knob_control`, which deliberately bounds
/// its column to the knob's own diameter so a long label can't drag an
/// unbounded-width container out with it (see that function's own doc
/// comment). Used for the Sampler's Coarse/Fine Tune specifically,
/// whose labels are wider than an `M`-sized knob's own bounded column —
/// safe here since this always sits in an already width-bounded row
/// (`ui.horizontal`), so there's no unbounded-container risk to guard
/// against in the first place.
fn auto_width_knob(
    ui: &mut egui::Ui,
    label: &str,
    salt: impl std::hash::Hash,
    control: &effects::EffectControl,
    size: KnobSize,
    format: KnobFormat,
) {
    // Plain `ui.vertical` (`Layout::top_down(Align::Min)`), not
    // `vertical_centered` — `Align::Center` needs an explicit reference
    // frame to center within, and without one (this column is
    // deliberately unbounded, sized to whichever of the label/knob is
    // wider — see this function's own name) egui's placer "pretends"
    // the *whole remaining row* was used (`Placer::advance_after_rects`'s
    // own doc comment), so each knob in a row of them silently claimed
    // most of the row instead of just its own content width — exactly
    // the "floating in strange positions" the user reported. `Align::
    // Min` needs no such frame: it just left-aligns the label/knob to
    // the column's own natural width, which is also what the user
    // explicitly asked for here (Coarse left-aligned, Fine right next
    // to it) rather than each one centered as its own little island.
    ui.vertical(|ui| {
        ui.label(label);
        let mut value = control.value.get();
        if knob_ui(
            ui,
            egui::Id::new(salt),
            &mut value,
            control.min,
            control.max,
            size,
            control.default,
            format,
        )
        .changed()
        {
            control.value.set(value);
        }
    });
}

/// Whether a whole-sample-relative marker is at least partly within the
/// current zoom window (with a small margin) — markers that have
/// scrolled entirely out of view are skipped rather than drawn pinned
/// to whichever edge they overshot, which would otherwise misleadingly
/// read as "the marker is right here."
fn marker_is_visible(visible_frac: f32) -> bool {
    (-0.02..=1.02).contains(&visible_frac)
}

/// Rounds a whole-sample-relative position to the nearest beat of the
/// tempo grid (`draw_tempo_grid`'s own finest line) — used when a loop
/// marker is dragged while `WaveformCache::snap_to_grid` is on. `whole_
/// frac` unchanged if there's no meaningful grid to snap to (nothing
/// loaded, or a non-positive tempo).
fn snap_frac_to_grid(whole_frac: f32, total_secs: f32, tempo_bpm: f32) -> f32 {
    if total_secs <= 0.0 || tempo_bpm <= 0.0 {
        return whole_frac;
    }
    let secs_per_beat = 60.0 / tempo_bpm;
    let time_secs = whole_frac * total_secs;
    let snapped_secs = (time_secs / secs_per_beat).round() * secs_per_beat;
    (snapped_secs / total_secs).clamp(0.0, 1.0)
}

/// The waveform (original file dimmed in the background, current
/// edit-applied state on top), its Loop Mode selector, its two
/// draggable loop markers, the crossfade region between them, a live
/// playhead, and (when the Envelope is active) the AHDSR curve overlay.
/// The loop markers/crossfade are bound directly to controls whose own
/// values are already normalized `0.0..=1.0` fractions of the sample's
/// length (`plugins/slimphony_sampler`'s own `PARAM_LOOP_START`/`_END`/
/// `_CROSSFADE` doc comments), exactly the plot's own x-axis, so no unit
/// conversion is needed between "where the user dragged" and "what the
/// param means."
#[allow(clippy::too_many_arguments)]
fn draw_waveform_and_loop_section(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    cache: &mut WaveformCache,
    tempo_bpm: f32,
    beats_per_bar: u32,
) {
    let total_secs = cache_total_secs(cache);

    let frame_response = waveform_frame_ui(ui, WAVEFORM_HEIGHT);
    let plot_rect = frame_response.rect;

    // Ctrl+scroll to zoom (anchored under the cursor), middle-drag to
    // pan — the exact same two gestures `ui/timeline.rs` already gives
    // the Tracks pane/piano roll, just with seconds as the unit instead
    // of beats. No-op with nothing loaded.
    if total_secs > 0.0 {
        apply_span_zoom_gesture(
            ui.ctx(),
            plot_rect,
            total_secs,
            WAVEFORM_MIN_VISIBLE_SECS,
            &mut cache.visible_secs,
            &mut cache.scroll_secs,
        );
        apply_span_pan_gesture(
            ui.ctx(),
            plot_rect,
            total_secs,
            cache.visible_secs,
            &mut cache.scroll_secs,
        );
    }
    let (scroll_secs, visible_secs) = (cache.scroll_secs, cache.visible_secs);

    if cache.raw_peaks.is_empty() {
        let visuals = ui.visuals();
        ui.painter().text(
            plot_rect.center(),
            egui::Align2::CENTER_CENTER,
            "No sample loaded",
            egui::FontId::default(),
            visuals.weak_text_color(),
        );
    } else {
        // The tempo/bar grid sits behind the waveform itself, computed
        // fresh from the *live* project tempo every frame (no caching)
        // so retuning the song moves it immediately — never baked into
        // anything persisted. Muted enough to read as a background
        // reference, not compete with the waveform on top of it.
        draw_tempo_grid(
            ui,
            plot_rect,
            tempo_bpm,
            beats_per_bar,
            scroll_secs,
            visible_secs,
        );
        waveform_peaks_ui(
            ui,
            plot_rect,
            &cache.raw_peaks,
            name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2),
        );
        waveform_peaks_ui(
            ui,
            plot_rect,
            &cache.edited_peaks,
            ui.visuals().widgets.inactive.fg_stroke.color,
        );
    }

    // The always-visible scrollbar/zoom-range indicator right under the
    // waveform — same reasoning `ui/timeline.rs::draw_horizontal_
    // scrollbar`'s own doc comment gives: Ctrl+scroll/middle-drag alone
    // is purely gesture-driven, with no visual sign of where you are or
    // how far you can go.
    if total_secs > 0.0 {
        let scrollbar_rect = ui
            .allocate_exact_size(
                egui::vec2(ui.available_width(), WAVEFORM_SCROLLBAR_HEIGHT),
                egui::Sense::hover(),
            )
            .0;
        draw_span_scrollbar(
            ui,
            (Arc::as_ptr(handle), "waveform_scrollbar"),
            scrollbar_rect,
            total_secs,
            cache.visible_secs,
            &mut cache.scroll_secs,
        );
    }

    let (Some(loop_start), Some(loop_end), Some(crossfade)) = (
        control_by_name(handle, "Loop Start"),
        control_by_name(handle, "Loop End"),
        control_by_name(handle, "Loop Crossfade"),
    ) else {
        return;
    };

    let mut start = loop_start.value.get().clamp(0.0, 1.0);
    let mut end = loop_end.value.get().clamp(0.0, 1.0);
    let loop_len = (end - start).max(0.0);
    let crossfade_frac = crossfade.value.get().clamp(0.0, 1.0) * loop_len;

    let colors = theme::palette();
    if loop_len > 0.0 && crossfade_frac > 0.0 {
        let region_start =
            whole_frac_to_visible_frac(end - crossfade_frac, total_secs, scroll_secs, visible_secs);
        let region_end = whole_frac_to_visible_frac(end, total_secs, scroll_secs, visible_secs);
        waveform_region_ui(
            ui,
            plot_rect,
            region_start,
            region_end,
            colors.waveform_selected.gamma_multiply(0.5),
        );
    }

    // The envelope curve, drawn at the envelope's own real, configured
    // duration — Attack+Hold+Decay+Release, each already real seconds
    // (`read_adsr_params`'s own doc comment on the ms -> seconds
    // conversion) — rather than stretched to fit the sample's own
    // length. Forcing Release to always land exactly at the sample's
    // end (the old behavior) didn't reflect what the AHDSR knobs
    // actually specify, and put the curve visibly out of sync with the
    // tempo grid's own real-seconds x-axis (reported directly).
    // Release begins immediately once Decay finishes — there's no real
    // note-off for a static preview like this one, so Sustain is never
    // shown holding for any length of its own — which means the
    // envelope's own total duration can come out shorter *or* longer
    // than the sample (`envelope_curve_overlay_ui`'s own clip to
    // `plot_rect` handles the "longer" case: the curve just crops
    // clean at the box's edge instead of bleeding past it). Anchored
    // at the sample's own start (absolute time `0.0`, the same origin
    // the waveform/grid/markers all share) and mapped through the
    // exact same `(seconds - scroll_secs) / visible_secs` the tempo
    // grid uses (`timeline::span_to_x`), so zooming/panning the
    // waveform — and retuning the song, which only moves the grid,
    // since these times are absolute, not tempo-relative — both move
    // the curve exactly in step with everything else in the plot.
    let envelope_on = control_by_name(handle, "Envelope").is_none_or(|c| c.value.get() >= 0.5);
    if envelope_on && total_secs > 0.0 {
        if let Some(params) = read_adsr_params(handle) {
            let visible_points =
                envelope_visible_points(params, scroll_secs, visible_secs, WAVEFORM_BUCKET_COUNT);
            envelope_curve_overlay_ui(
                ui,
                plot_rect,
                &visible_points,
                colors.playhead.gamma_multiply(0.8),
            );
        }
    }

    let start_visible = whole_frac_to_visible_frac(start, total_secs, scroll_secs, visible_secs);
    let end_visible = whole_frac_to_visible_frac(end, total_secs, scroll_secs, visible_secs);
    let start_id = egui::Id::new((Arc::as_ptr(handle), "loop_start_marker"));
    let end_id = egui::Id::new((Arc::as_ptr(handle), "loop_end_marker"));
    if marker_is_visible(start_visible) {
        let mut v = start_visible;
        if waveform_marker_ui(
            ui,
            start_id,
            plot_rect,
            &mut v,
            colors.loop_point,
            "Loop Start (drag)",
        ) {
            start = visible_frac_to_whole_frac(v, total_secs, scroll_secs, visible_secs);
            if cache.snap_to_grid {
                start = snap_frac_to_grid(start, total_secs, tempo_bpm);
            }
            loop_start.value.set(start.min(end));
        }
    }
    if marker_is_visible(end_visible) {
        let mut v = end_visible;
        if waveform_marker_ui(
            ui,
            end_id,
            plot_rect,
            &mut v,
            colors.loop_point,
            "Loop End (drag)",
        ) {
            end = visible_frac_to_whole_frac(v, total_secs, scroll_secs, visible_secs);
            if cache.snap_to_grid {
                end = snap_frac_to_grid(end, total_secs, tempo_bpm);
            }
            loop_end.value.set(end.max(start));
        }
    }

    // A live playhead — `track.with_clap_instrument_mut` reaches
    // straight into the plugin's own custom `com.slimphony.sampler.
    // playhead` extension (`ClapInstrument::sampler_playhead`); `None`
    // whenever no voice is currently active/audible. Repaints
    // continuously while a voice IS active so the marker actually
    // animates, same idea as the native-GUI-embedding code's own
    // "keep repainting while something is animating off-screen" timer.
    if let Some(position) = track.sampler_playhead() {
        let position_visible =
            whole_frac_to_visible_frac(position, total_secs, scroll_secs, visible_secs);
        if marker_is_visible(position_visible) {
            waveform_playhead_ui(ui, plot_rect, position_visible, colors.playhead);
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }

    ui.horizontal(|ui| {
        if let Some(loop_mode) = control_by_name(handle, "Loop Mode") {
            ui.label("Loop:");
            control_combo(ui, (Arc::as_ptr(handle), "loop_mode"), loop_mode, &["Off", "Forward", "Ping-Pong", "Until Release"], None);
        }
        ui.add_space(12.0);
        ui.label("Crossfade:");
        let mut v = crossfade.value.get();
        if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(true)).changed() {
            crossfade.value.set(v);
        }
        ui.add_space(12.0);
        // This Sampler's own snap toggle — deliberately independent of
        // the main transport's `snap_enabled` (Tracks-pane clip
        // placement), which governs a different kind of snapping
        // entirely; see `WaveformCache::snap_to_grid`'s own doc comment.
        ui.checkbox(&mut cache.snap_to_grid, "Snap to Grid").on_hover_text("Snap dragged loop markers to the nearest beat of the tempo grid above — independent of the main window's own Snap to Grid");
    });

    // "Snap to nearest zero crossing" for each loop marker independently
    // — `plans/G.BetterSampler.md` section 5's own quick action, reading
    // through `sample_asset::snap_to_zero_crossing` (already applies
    // current edits via `SampleAsset::read_edited`, so this snaps to
    // what's actually heard, not the raw file).
    if let Some(asset) = &cache.asset {
        let frame_count = asset.frame_count();
        if frame_count > 0 {
            ui.horizontal(|ui| {
                if ui.small_button("Snap Start to Zero-Crossing").clicked() {
                    let from = (start * frame_count as f32).round() as usize;
                    let snapped = sample_asset::snap_to_zero_crossing(
                        asset,
                        0,
                        from,
                        ZERO_CROSSING_SEARCH_RADIUS,
                    );
                    loop_start.value.set(
                        (snapped as f32 / frame_count as f32)
                            .clamp(0.0, 1.0)
                            .min(end),
                    );
                }
                if ui.small_button("Snap End to Zero-Crossing").clicked() {
                    let from = (end * frame_count as f32).round() as usize;
                    let snapped = sample_asset::snap_to_zero_crossing(
                        asset,
                        0,
                        from,
                        ZERO_CROSSING_SEARCH_RADIUS,
                    );
                    loop_end.value.set(
                        (snapped as f32 / frame_count as f32)
                            .clamp(0.0, 1.0)
                            .max(start),
                    );
                }
            });
        }
    }

    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Reverse") {
            control_checkbox(ui, "Reverse", c);
        }
        if let Some(c) = control_by_name(handle, "Swap Stereo") {
            control_checkbox(ui, "Swap Stereo", c);
        }
        if let Some(c) = control_by_name(handle, "Remove DC Offset") {
            control_checkbox(ui, "Remove DC Offset", c);
        }
        if let Some(c) = control_by_name(handle, "Normalize") {
            // A plain on/off toggle, not the plugin's own 3-way Off/
            // Peak/RMS choice — RMS is hidden from this panel entirely
            // per the user's own request; "on" always means Peak (value
            // `1.0`), so a value already at RMS (`2.0`, e.g. from an
            // older project) reads as "on" here and settles back to
            // Peak the moment it's toggled at all.
            let mut on = c.value.get() >= 0.5;
            if ui.checkbox(&mut on, "Normalize").changed() {
                c.value.set(if on { 1.0 } else { 0.0 });
            }
        }
    });
}

/// Converts an AHDSR envelope's own real, configured shape (already
/// real seconds — see `read_adsr_params`'s own doc comment) into the
/// waveform plot's visible-fraction coordinate space. Pulled out of
/// `draw_waveform_and_loop_section` so this arithmetic — the
/// envelope's own total duration, where Release actually starts, the
/// absolute-seconds-to-visible-fraction conversion — has a direct,
/// deterministic test instead of only being reachable through a full
/// panel draw (same "extract a pure function" reasoning `StyleGuideAndTips.md`
/// section 8 gives for layout arithmetic; this is the identical class
/// of bug, just for a plot's time axis instead of pixel widths).
///
/// Release begins immediately once Decay finishes — there's no real
/// note-off for a static preview like this one, so Sustain is never
/// shown holding for any length of its own — which means the
/// envelope's own total duration can come out shorter *or* longer than
/// whatever `visible_secs` currently shows; the returned points' `x`
/// is allowed to fall outside `0.0..=1.0` for exactly that reason (see
/// `envelope_curve_overlay_ui`'s own doc comment on why that's safe to
/// hand it directly).
fn envelope_visible_points(
    params: resampling::AdsrParams,
    scroll_secs: f32,
    visible_secs: f32,
    bucket_count: usize,
) -> Vec<super::widgets::EnvelopePoint> {
    let envelope_total_secs =
        (params.attack_secs + params.hold_secs + params.decay_secs + params.release_secs)
            .max(0.001);
    let release_at = params.attack_secs + params.hold_secs + params.decay_secs;
    envelope_curve_points(params, envelope_total_secs, release_at, bucket_count)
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

/// Reads the live Attack/Hold/Decay/Sustain/Release(+tensions) control
/// values into a `resampling::AdsrParams`, converting the ms-stored
/// Attack/Hold/Decay/Release to the seconds `AdsrParams`/
/// `envelope_curve_points` expect (matching `PluginInstance::
/// envelope_params`'s own conversion exactly, per `PARAM_ATTACK`'s own
/// doc comment on why these are stored in ms in the first place). `None`
/// if any of the 8 `ADSR_PARAM_NAMES` controls is missing.
fn read_adsr_params(handle: &ClapInstrumentHandle) -> Option<resampling::AdsrParams> {
    let get = |name: &str| control_by_name(handle, name).map(|c| c.value.get());
    Some(resampling::AdsrParams {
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

fn draw_pitch_and_voice_controls(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>) {
    // Coarse/Fine Tune (knobs, not sliders) sit on their own row, above
    // Root Key — the user's own explicit call, after `auto_width_knob`'s
    // vertically-centered column let them read as floating oddly when
    // sharing a row with Interpolation's differently-shaped label+
    // dropdown stack. `auto_width_knob` is still what they use (their
    // own labels are wider than an `M`-sized knob's usual bounded
    // column — see that function's own doc comment) rather than
    // `labeled_knob_control`.
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Coarse Tune") {
            auto_width_knob(
                ui,
                "Coarse",
                (Arc::as_ptr(handle), "coarse_tune"),
                c,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: " st",
                },
            );
        }
        if let Some(c) = control_by_name(handle, "Fine Tune") {
            auto_width_knob(
                ui,
                "Fine",
                (Arc::as_ptr(handle), "fine_tune"),
                c,
                KnobSize::M,
                KnobFormat::Raw {
                    decimals: 0,
                    suffix: "\u{a2}",
                },
            );
        }
    });
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Root Key") {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new("Root Key").truncate());
                let mut value = c.value.get();
                if super::widgets::note_name_slider_ui(ui, &mut value, c.min, c.max).changed() {
                    c.value.set(value);
                }
            });
        }
        if let Some(c) = control_by_name(handle, "Keyboard Tracking") {
            control_checkbox(ui, "Keyboard Tracking", c);
        }
    });
    // Polyphony is deliberately not shown at all — it's a CPU-safety
    // ceiling (`plugins/slimphony_sampler`'s own `DEFAULT_POLYPHONY`/
    // `MAX_POLYPHONY` doc comments), not a control a user needs to
    // tune; its default is high enough that ordinary playing never
    // reaches it. Still a real, automatable `clap.params` entry
    // underneath (project files/automation/a host's generic editor can
    // still see and set it), just not surfaced in this dedicated panel.
    ui.horizontal(|ui| {
        if let Some(c) = control_by_name(handle, "Interpolation") {
            ui.vertical(|ui| {
                ui.label("Interpolation");
                const INTERPOLATION_COMBO_WIDTH: f32 = 90.0;
                control_combo(
                    ui,
                    (Arc::as_ptr(handle), "interp"),
                    c,
                    &["None", "Cubic", "Sinc"],
                    Some(INTERPOLATION_COMBO_WIDTH),
                );
            });
        }
    });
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
        // 0.1s attack, shown against a 1.0s-wide window (e.g. a 1s
        // sample) starting at scroll 0.0 — the peak (level ~1.0) must
        // land near x = 0.1, not x = 1.0 (the old, "always stretch to
        // fill the sample" behavior this replaces).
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
        // A short, fast envelope (well under a second) against a much
        // longer 10-second window — the curve must end near its own
        // real total duration, not stretch out to x=1.0.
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
        // A slow envelope (several seconds) against a short 0.2-second
        // window (e.g. a kick sample) — the curve must still *start*
        // at the window's own origin, but its end is allowed past
        // x=1.0 rather than being compressed to fit.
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

    #[test]
    fn scrolling_the_window_shifts_the_curve_by_the_same_amount() {
        // Panning the visible window by 0.5s should shift every point's
        // own visible-fraction x by exactly -0.5 / visible_secs — the
        // same rigid-shift behavior the waveform/grid/markers all get
        // from `(seconds - scroll_secs) / visible_secs`.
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
