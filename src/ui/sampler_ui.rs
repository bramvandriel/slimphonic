//! The bundled Sampler's own dedicated editor panel (`plans/
//! G.BetterSampler.md` phase 5) — reached via `effects_ui::draw_
//! instrument_panel`'s plugin-id dispatch, the same pattern `triwave_ui`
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
//! No zoom/scroll on the waveform, no zero-crossing-snap buttons, and
//! no tempo/grid background behind the waveform (all three listed in
//! `plans/G.BetterSampler.md` section 5 — the grid item specifically
//! says to reuse "a widened version of the existing widget from the
//! track") — deferred rather than half-built; the peaks-based static
//! full view, draggable loop markers, playhead, and envelope overlay
//! are the load-bearing part of "see what this plugin is actually
//! doing." If that grid background gets built later, `ui/timeline.rs::
//! TimelineView` (already shared by `piano_roll.rs`/`ui/tracks.rs`/
//! `ui/automation_ui.rs`) is the "existing widget" the plan means —
//! this view doesn't currently have a beat/bar axis of its own to
//! reuse it against at all.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use crate::{effects, name_color, theme, ClapInstrumentHandle};
use super::widgets::{
    compute_waveform_peaks, compute_waveform_peaks_with, draw_adsr_knob_cluster, envelope_curve_overlay_ui, envelope_curve_points, knob_ui, labeled_knob_control_sized, waveform_frame_ui, waveform_marker_ui,
    waveform_peaks_ui, waveform_playhead_ui, waveform_region_ui, AdsrLabels, KnobFormat, KnobSize, ADSR_PARAM_NAMES,
};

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
    /// it.
    raw_peaks: Vec<(f32, f32)>,
    edited_peaks: Vec<(f32, f32)>,
    applied_edits: Option<EditsSnapshot>,
}

/// Peaks are computed once per loaded file at this many buckets —
/// enough detail for a full-width panel at typical window sizes without
/// recomputing (or storing) one bucket per sample for a multi-minute
/// file.
const WAVEFORM_BUCKET_COUNT: usize = 512;
const WAVEFORM_HEIGHT: f32 = 110.0;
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
/// sized` rather than baked into their own defaults, since TriWave's
/// identical cluster (short labels: "Sus"/"Rel") already fits at the
/// plain `1.0` those default to, and widening it anyway once grew
/// TriWave's own headless-measured wrapper window out from under it —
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

fn control_by_name<'a>(handle: &'a ClapInstrumentHandle, name: &str) -> Option<&'a effects::EffectControl> {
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
        normalize_mode: control_by_name(handle, "Normalize").map(|c| c.value.get().round() as i32).unwrap_or(0),
        output_gain_db: control_by_name(handle, "Output Gain").map(|c| c.value.get()).unwrap_or(0.0),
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

fn ensure_waveform_cache(cache: &mut WaveformCache, handle: &ClapInstrumentHandle, sample_path: &Option<PathBuf>) {
    if &cache.path != sample_path {
        cache.path = sample_path.clone();
        cache.asset = sample_path.as_ref().and_then(|path| match crate::audio::load_audio_file_resampled(path, WAVEFORM_DECODE_SAMPLE_RATE) {
            Ok(buffer) => Some(sample_asset::SampleAsset::new(2, WAVEFORM_DECODE_SAMPLE_RATE, buffer.samples.clone())),
            Err(_) => None,
        });
        cache.raw_peaks = cache.asset.as_ref().map(|a| compute_waveform_peaks(a.raw_data(), a.channels, WAVEFORM_BUCKET_COUNT)).unwrap_or_default();
        cache.edited_peaks.clear();
        cache.applied_edits = None;
    }

    let Some(asset) = cache.asset.as_mut() else { return };
    let snapshot = current_edits_snapshot(handle);
    if cache.applied_edits == Some(snapshot) {
        return;
    }
    asset.edits.reverse = snapshot.reverse;
    asset.edits.swap_stereo = snapshot.swap_stereo;
    asset.edits.remove_dc_offset = snapshot.remove_dc;
    asset.edits.normalize = normalize_mode_from_index(snapshot.normalize_mode);
    asset.recompute_caches();
    let gain = db_to_linear(snapshot.output_gain_db);
    let edited = compute_waveform_peaks_with(asset.frame_count(), asset.channels, WAVEFORM_BUCKET_COUNT, |ch, frame| asset.read_edited(ch, frame) * gain);
    cache.edited_peaks = edited;
    cache.applied_edits = Some(snapshot);
}

pub(crate) fn draw_sampler_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, waveform_cache: &mut WaveformCache) {
    let sample_path = handle.sample_path.lock().unwrap().clone();
    ensure_waveform_cache(waveform_cache, handle, &sample_path);

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES.iter().map(|want| handle.controls.iter().position(|c| c.name == *want)).collect();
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
            if ui.add(button).on_hover_text("Shows and enables AHDSR envelope shaping; off plays a fixed, click-free on/off gate instead").clicked() {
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
                draw_adsr_knob_cluster(ui, handle, indices, salt, AdsrLabels::Full, SAMPLER_KNOB_WIDTH_FACTOR);
            }
            if let Some(gain) = gain {
                labeled_knob_control_sized(ui, "Gain", (Arc::as_ptr(handle), "gain_top"), gain, KnobSize::L, KnobFormat::Raw { decimals: 1, suffix: " dB" }, SAMPLER_KNOB_WIDTH_FACTOR);
            }
        });
        ui.separator();
    }

    draw_waveform_and_loop_section(ui, handle, track, waveform_cache);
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
fn control_combo(ui: &mut egui::Ui, id_salt: impl std::hash::Hash, control: &effects::EffectControl, labels: &[&str], width: Option<f32>) {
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
fn auto_width_knob(ui: &mut egui::Ui, label: &str, salt: impl std::hash::Hash, control: &effects::EffectControl, size: KnobSize, format: KnobFormat) {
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
        if knob_ui(ui, egui::Id::new(salt), &mut value, control.min, control.max, size, control.default, format).changed() {
            control.value.set(value);
        }
    });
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
fn draw_waveform_and_loop_section(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, cache: &WaveformCache) {
    let frame_response = waveform_frame_ui(ui, WAVEFORM_HEIGHT);
    let plot_rect = frame_response.rect;

    if cache.raw_peaks.is_empty() {
        let visuals = ui.visuals();
        ui.painter().text(plot_rect.center(), egui::Align2::CENTER_CENTER, "No sample loaded", egui::FontId::default(), visuals.weak_text_color());
    } else {
        // The original file's own trace, dimmed almost into the
        // background — close to the panel's own background fill (not
        // the waveform box's own darker `extreme_bg_color`, which it's
        // already drawn on top of), so it reads as a faint shadow of
        // the raw file rather than competing with the edit-applied
        // trace on top of it. Nudged a little lighter than the bare
        // panel fill (the user's own follow-up call after the previous
        // "match the background" pass turned out a shade too dark to
        // actually read as a shadow) rather than all the way back to a
        // flat grey.
        waveform_peaks_ui(ui, plot_rect, &cache.raw_peaks, name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2));
        waveform_peaks_ui(ui, plot_rect, &cache.edited_peaks, ui.visuals().widgets.inactive.fg_stroke.color);
    }

    let (Some(loop_start), Some(loop_end), Some(crossfade)) = (control_by_name(handle, "Loop Start"), control_by_name(handle, "Loop End"), control_by_name(handle, "Loop Crossfade")) else { return };

    let mut start = loop_start.value.get().clamp(0.0, 1.0);
    let mut end = loop_end.value.get().clamp(0.0, 1.0);
    let loop_len = (end - start).max(0.0);
    let crossfade_frac = crossfade.value.get().clamp(0.0, 1.0) * loop_len;

    let colors = theme::palette();
    if loop_len > 0.0 && crossfade_frac > 0.0 {
        waveform_region_ui(ui, plot_rect, end - crossfade_frac, end, colors.waveform_selected.gamma_multiply(0.5));
    }

    // The envelope curve, drawn relative to the loaded sample's own
    // full length (treated as "held until the sample's natural end,
    // then released") — `plans/G.BetterSampler.md` section 5's own
    // "AHDSR-curve, incl. effect of tension, plotted accurately on the
    // waveform." Only drawn while the Envelope toggle is on; a fixed
    // gate envelope (the "off" state) has nothing meaningful to show.
    let envelope_on = control_by_name(handle, "Envelope").is_none_or(|c| c.value.get() >= 0.5);
    if envelope_on {
        if let Some(params) = read_adsr_params(handle) {
            if let Some(asset) = &cache.asset {
                let total_secs = asset.frame_count() as f32 / asset.sample_rate as f32;
                let release_at = (total_secs - params.release_secs).max(0.0);
                let points = envelope_curve_points(params, total_secs, release_at, WAVEFORM_BUCKET_COUNT);
                envelope_curve_overlay_ui(ui, plot_rect, &points, colors.playhead.gamma_multiply(0.8));
            }
        }
    }

    let start_id = egui::Id::new((Arc::as_ptr(handle), "loop_start_marker"));
    let end_id = egui::Id::new((Arc::as_ptr(handle), "loop_end_marker"));
    if waveform_marker_ui(ui, start_id, plot_rect, &mut start, colors.loop_point, "Loop Start (drag)") {
        loop_start.value.set(start.min(end));
    }
    if waveform_marker_ui(ui, end_id, plot_rect, &mut end, colors.loop_point, "Loop End (drag)") {
        loop_end.value.set(end.max(start));
    }

    // A live playhead — `track.with_clap_instrument_mut` reaches
    // straight into the plugin's own custom `com.slimphony.sampler.
    // playhead` extension (`ClapInstrument::sampler_playhead`); `None`
    // whenever no voice is currently active/audible. Repaints
    // continuously while a voice IS active so the marker actually
    // animates, same idea as the native-GUI-embedding code's own
    // "keep repainting while something is animating off-screen" timer.
    if let Some(position) = track.with_clap_instrument_mut(|inst| inst.sampler_playhead()).flatten() {
        waveform_playhead_ui(ui, plot_rect, position, colors.playhead);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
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
    });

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
            auto_width_knob(ui, "Coarse", (Arc::as_ptr(handle), "coarse_tune"), c, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: " st" });
        }
        if let Some(c) = control_by_name(handle, "Fine Tune") {
            auto_width_knob(ui, "Fine", (Arc::as_ptr(handle), "fine_tune"), c, KnobSize::M, KnobFormat::Raw { decimals: 0, suffix: "\u{a2}" });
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
                control_combo(ui, (Arc::as_ptr(handle), "interp"), c, &["None", "Cubic", "Sinc"], Some(INTERPOLATION_COMBO_WIDTH));
            });
        }
    });
}
