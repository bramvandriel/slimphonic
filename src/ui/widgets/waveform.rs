//! The waveform view (peaks, markers, regions, tempo grid, drag helpers)
//! used by the Sampler, and the AHDSR envelope overlay.

use super::*;
use crate::time_signature::TimeSignature;

// Waveform view: a peaks-based plot with draggable markers, used by
// the Sampler.

/// Downsamples `frame_count` frames read through `read(channel, frame)`
/// (extra channels averaged in) into `bucket_count` `(min, max)` pairs,
/// one per pixel column. Reading through a closure lets a caller bucket
/// a zoomed sub-range or an edit-applied view without a second buffer.
/// Zero buckets or frames return an empty `Vec`.
pub(crate) fn compute_waveform_peaks_with(
    frame_count: usize,
    channels: u16,
    bucket_count: usize,
    read: impl Fn(usize, i64) -> f32,
) -> Vec<(f32, f32)> {
    compute_waveform_peaks_rms_with(frame_count, channels, bucket_count, read).0
}

/// [`compute_waveform_peaks_with`] plus each bucket's RMS (of the channel
/// average), for the brighter core drawn by [`waveform_rms_ui`].
pub(crate) fn compute_waveform_peaks_rms_with(
    frame_count: usize,
    channels: u16,
    bucket_count: usize,
    read: impl Fn(usize, i64) -> f32,
) -> (Vec<(f32, f32)>, Vec<f32>) {
    let channels = channels.max(1) as usize;
    if bucket_count == 0 || frame_count == 0 {
        return (Vec::new(), Vec::new());
    }
    (0..bucket_count)
        .map(|b| {
            let start = b * frame_count / bucket_count;
            let end = ((b + 1) * frame_count / bucket_count)
                .max(start + 1)
                .min(frame_count);
            let mut lo = 0.0f32;
            let mut hi = 0.0f32;
            let mut square_sum = 0.0f64;
            for frame in start..end {
                let mut v = 0.0f32;
                for ch in 0..channels {
                    v += read(ch, frame as i64);
                }
                v /= channels as f32;
                lo = lo.min(v);
                hi = hi.max(v);
                square_sum += f64::from(v * v);
            }
            ((lo, hi), (square_sum / (end - start) as f64).sqrt() as f32)
        })
        .unzip()
}

/// Allocates a waveform plot's rect and draws only its background and
/// border; the caller layers [`waveform_peaks_ui`], markers and overlays
/// on top. `width` is explicit: `available_width` is unbounded inside a
/// measuring probe.
pub(crate) fn waveform_frame_ui(ui: &mut egui::Ui, width: f32, height: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0, visuals.extreme_bg_color);
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0f32, visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    response
}

/// The screen y a gain `gain` (0..1, a full-scale wave scaled by it) peaks at, over a waveform
/// painted between `top` and `bottom` the way [`waveform_peaks_with`] does: from the centre line
/// by the waveform law, so a gain curve over a wave meets its envelope.
pub(crate) fn gain_over_wave_y(top: f32, bottom: f32, gain: f32) -> f32 {
    let (mid, half) = wave_mid_and_half(top, bottom);
    mid - waveform_scale::height(gain) * half
}

/// The inverse of [`gain_over_wave_y`]: the gain a pointer at `y` stands for (0 on or below
/// the centre line), so a handle on the curve stays under the pointer while it drags.
pub(crate) fn gain_at_wave_y(top: f32, bottom: f32, y: f32) -> f32 {
    let (mid, half) = wave_mid_and_half(top, bottom);
    waveform_scale::gain_at((mid - y) / half.max(1.0))
}

/// The centre line and the half height a wave between `top` and `bottom` is drawn with.
fn wave_mid_and_half(top: f32, bottom: f32) -> (f32, f32) {
    ((top + bottom) * 0.5, ((bottom - top) * 0.5 - 1.0).max(0.0))
}

/// Draws `peaks` as a filled min/max bar per bucket into `rect`, heights through the app's
/// waveform law (`waveform_scale`); the layerable half, so traces can stack.
pub(crate) fn waveform_peaks_ui(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    color: egui::Color32,
) {
    waveform_peaks_with(ui, rect, peaks, color, waveform_scale::signed);
}

/// [`waveform_peaks_ui`] with the law a parameter, so a test can prove the painter follows it.
pub(crate) fn waveform_peaks_with(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    color: egui::Color32,
    law: impl Fn(f32) -> f32,
) {
    if peaks.is_empty() {
        return;
    }
    let mid_y = rect.center().y;
    let half_h = rect.height() * 0.5 - 1.0;
    // Each bar's edges come from its own fraction of the width; clamping
    // sub-pixel bars up to 1px let the last bar drift past `rect.right()`.
    for (i, &(lo, hi)) in peaks.iter().enumerate() {
        let x0 = rect.left() + i as f32 * rect.width() / peaks.len() as f32;
        let x1 = rect.left() + (i + 1) as f32 * rect.width() / peaks.len() as f32;
        let y_top = mid_y - law(hi).clamp(-1.0, 1.0) * half_h;
        let y_bot = mid_y - law(lo).clamp(-1.0, 1.0) * half_h;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, y_top.min(y_bot).min(mid_y)),
                egui::pos2(x1, y_top.max(y_bot).max(mid_y)),
            ),
            0.0,
            color,
        );
    }
}

/// Draws each bucket's RMS as a bar of `±rms` about the centre line, kept
/// inside that bucket's `peaks`, over a trace [`waveform_peaks_ui`] drew.
pub(crate) fn waveform_rms_ui(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    rms: &[f32],
    color: egui::Color32,
) {
    waveform_rms_with(ui, rect, peaks, rms, color, waveform_scale::height);
}

/// [`waveform_rms_ui`] with the law a parameter.
pub(crate) fn waveform_rms_with(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[(f32, f32)],
    rms: &[f32],
    color: egui::Color32,
    law: impl Fn(f32) -> f32,
) {
    let count = peaks.len().min(rms.len());
    if count == 0 {
        return;
    }
    let mid_y = rect.center().y;
    let half_h = rect.height() * 0.5 - 1.0;
    for (i, (&(lo, hi), &level)) in peaks.iter().zip(rms).enumerate() {
        let x0 = rect.left() + i as f32 * rect.width() / count as f32;
        let x1 = rect.left() + (i + 1) as f32 * rect.width() / count as f32;
        let up = law(level.min(hi)).clamp(0.0, 1.0);
        let down = law(level.min(-lo)).clamp(0.0, 1.0);
        let (y_top, y_bottom) = (mid_y - up * half_h, mid_y + down * half_h);
        ui.painter().rect_filled(
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x1, y_bottom)),
            0.0,
            color,
        );
    }
}

/// A read-only vertical playhead line at `0.0..=1.0` across `plot_rect`.
pub(crate) fn waveform_playhead_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    position: f32,
    color: egui::Color32,
) {
    let x = plot_rect.left() + position.clamp(0.0, 1.0) * plot_rect.width();
    ui.painter().line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(2.0f32, color), // line, not a border: the waveform
    );
}

/// A draggable marker's line; a slice line is thinner, read beside the markers.
const MARKER_LINE_WIDTH: f32 = 1.5;
const SLICE_LINE_WIDTH: f32 = 1.0;

/// A vertical marker line at `x`, the plot's full height: every marker and slice line.
fn marker_line(
    painter: &egui::Painter,
    plot_rect: egui::Rect,
    x: f32,
    width: f32,
    color: egui::Color32,
) {
    painter.line_segment(
        [
            egui::pos2(x, plot_rect.top()),
            egui::pos2(x, plot_rect.bottom()),
        ],
        egui::Stroke::new(width, color), // line, not a border: a marker on the waveform
    );
}

/// Which part of the plot height a marker can be grabbed in. Two markers
/// that coincide take one band each; the line is full height either way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MarkerBand {
    /// The upper half, with a tab at the top.
    Upper,
    /// The lower half, with a tab at the bottom.
    Lower,
}

/// One draggable vertical marker at normalized `*pos`, with a handle and
/// `label`, grabbed in `band`. Updates `*pos` and returns whether it
/// changed this frame.
pub(crate) fn waveform_marker_in_band(
    ui: &mut egui::Ui,
    id: egui::Id,
    plot_rect: egui::Rect,
    pos: &mut f32,
    color: egui::Color32,
    label: &str,
    band: MarkerBand,
) -> bool {
    const HANDLE_SIZE: f32 = 8.0;
    const TAB_HEIGHT: f32 = 6.0;
    let x = plot_rect.left() + pos.clamp(0.0, 1.0) * plot_rect.width();
    let mid = plot_rect.center().y;
    let grab_rect = match band {
        MarkerBand::Upper => egui::Rect::from_min_max(
            egui::pos2(x - HANDLE_SIZE, plot_rect.top()),
            egui::pos2(x + HANDLE_SIZE, mid),
        ),
        MarkerBand::Lower => egui::Rect::from_min_max(
            egui::pos2(x - HANDLE_SIZE, mid),
            egui::pos2(x + HANDLE_SIZE, plot_rect.bottom()),
        ),
    };
    // Inert inside an inactive scope: its cover can't reach a marker,
    // which interacts outside the scope's own rect.
    let live = super::takes_raw_input(ui);
    let sense = if live {
        egui::Sense::drag()
    } else {
        egui::Sense::hover()
    };
    let mut response = ui.interact(grab_rect, id, sense);
    if live {
        response = response
            .on_hover_text(label)
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    }

    let mut changed = false;
    if response.dragged() {
        let step = response.drag_delta().x * super::fine_scale(ui);
        let new_x = (x + step).clamp(plot_rect.left(), plot_rect.right());
        let new_pos = ((new_x - plot_rect.left()) / plot_rect.width().max(1.0)).clamp(0.0, 1.0);
        if (new_pos - *pos).abs() > f32::EPSILON {
            *pos = new_pos;
            changed = true;
        }
    }

    let painter = ui.painter();
    let stroke_color = if live && (response.hovered() || response.dragged()) {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    marker_line(painter, plot_rect, x, MARKER_LINE_WIDTH, stroke_color);
    let y = if band == MarkerBand::Upper {
        plot_rect.top()
    } else {
        plot_rect.bottom() - TAB_HEIGHT
    };
    let tab = egui::Rect::from_min_size(
        egui::pos2(x - HANDLE_SIZE * 0.5, y),
        egui::vec2(HANDLE_SIZE, TAB_HEIGHT),
    );
    painter.rect_filled(tab, 1.0, stroke_color);
    changed
}

/// A shaded band between normalized `from`/`to` (either order).
pub(crate) fn waveform_region_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    from: f32,
    to: f32,
    color: egui::Color32,
) {
    let (lo, hi) = (from.min(to).clamp(0.0, 1.0), from.max(to).clamp(0.0, 1.0));
    let rect = egui::Rect::from_min_max(
        egui::pos2(plot_rect.left() + lo * plot_rect.width(), plot_rect.top()),
        egui::pos2(
            plot_rect.left() + hi * plot_rect.width(),
            plot_rect.bottom(),
        ),
    );
    ui.painter().rect_filled(rect, 0.0, color);
}

/// A dark-to-red "hot" colormap over `t` in `0.0..=1.0`, shared by the
/// EQ heatmap.
pub(crate) fn heat_color(t: f32) -> egui::Color32 {
    const STOPS: [(f32, egui::Color32); 5] = [
        (0.0, egui::Color32::from_rgb(12, 14, 26)),
        (0.25, egui::Color32::from_rgb(35, 42, 130)),
        (0.5, egui::Color32::from_rgb(20, 165, 175)),
        (0.75, egui::Color32::from_rgb(235, 205, 45)),
        (1.0, egui::Color32::from_rgb(235, 55, 40)),
    ];
    let t = t.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let local = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * local).round() as u8;
            return egui::Color32::from_rgb(
                lerp(c0.r(), c1.r()),
                lerp(c0.g(), c1.g()),
                lerp(c0.b(), c1.b()),
            );
        }
    }
    STOPS[STOPS.len() - 1].1
}

/// Converts a `0.0..=1.0` position across the whole file into a
/// fraction of the visible zoom window; `total_secs <= 0.0` returns
/// `whole_frac` unchanged.
pub(crate) fn whole_frac_to_visible_frac(
    whole_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return whole_frac;
    }
    let time_secs = whole_frac * total_secs;
    (time_secs - scroll_secs) / visible_secs.max(0.0001)
}

/// The inverse of [`whole_frac_to_visible_frac`].
pub(crate) fn visible_frac_to_whole_frac(
    visible_frac: f32,
    total_secs: f32,
    scroll_secs: f32,
    visible_secs: f32,
) -> f32 {
    if total_secs <= 0.0 {
        return visible_frac;
    }
    let time_secs = scroll_secs + visible_frac * visible_secs;
    (time_secs / total_secs).clamp(0.0, 1.0)
}

/// Bar lines (numbered) and beat lines (only once far enough apart to
/// read) across a plot's visible window, where `map` puts them (second 0 is
/// song beat 0), computed fresh every call so a tempo change moves the grid
/// next frame.
pub(crate) fn draw_tempo_grid(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    map: &crate::tempo_map::TempoMap,
    meter: TimeSignature,
    scroll_secs: f32,
    visible_secs: f32,
) {
    if map.start_bpm <= 0.0 || visible_secs <= 0.0 {
        return;
    }
    // A "beat" here is the meter's beat unit (an eighth in 6/8), the tempo
    // being quarters per minute.
    let beats_per_bar = meter.units_per_bar() as i64;
    let unit = meter.beat_unit();
    let secs_of = |beat: i64| map.seconds_at(beat as f64 * unit) as f32;
    let visuals = ui.visuals();
    let painter = ui.painter().with_clip_rect(plot_rect);

    let first_beat = ((map.beat_at(f64::from(scroll_secs)) / unit).floor() as i64).max(0);
    let last_beat =
        ((map.beat_at(f64::from(scroll_secs + visible_secs)) / unit).ceil() as i64).max(0);
    let px_per_beat =
        plot_rect.width() * (secs_of(first_beat + 1) - secs_of(first_beat)) / visible_secs;
    if px_per_beat >= 6.0 {
        for beat in first_beat..=last_beat {
            if beat % beats_per_bar == 0 {
                continue; // bar lines below are drawn more prominently
            }
            let x = super::super::timeline::span_to_x(
                plot_rect,
                secs_of(beat),
                scroll_secs,
                visible_secs,
            );
            painter.line_segment(
                [
                    egui::pos2(x, plot_rect.top()),
                    egui::pos2(x, plot_rect.bottom()),
                ],
                egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.35)),
            );
        }
    }

    for bar in first_beat / beats_per_bar..=(last_beat + beats_per_bar - 1) / beats_per_bar {
        let x = super::super::timeline::span_to_x(
            plot_rect,
            secs_of(bar * beats_per_bar),
            scroll_secs,
            visible_secs,
        );
        painter.line_segment(
            [
                egui::pos2(x, plot_rect.top()),
                egui::pos2(x, plot_rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.6)),
        );
        painter.text(
            egui::pos2(x + 2.0, plot_rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            format!("{}", bar + 1),
            crate::fonts::small_font(),
            visuals.weak_text_color(),
        );
    }
}

/// One axis of a "drag a point on a mapped canvas" gesture: re-derives
/// the domain value at the new screen position (clamped to the canvas)
/// rather than scaling the delta, so it's correct for a nonlinear axis.
pub(crate) fn drag_axis_value(
    current_screen: f32,
    delta: f32,
    screen_range: std::ops::RangeInclusive<f32>,
    to_domain: impl Fn(f32) -> f32,
) -> f32 {
    to_domain((current_screen + delta).clamp(*screen_range.start(), *screen_range.end()))
}

/// Resolves what a press on a canvas of points grabbed and remembers it
/// for the whole press (re-hit-testing every frame drifts once the
/// dragged point stops being nearest). `candidates` yields ids and
/// screen positions; the closest within `hit_test_radius` of the press
/// origin wins. `None` once nothing is pressed or nothing was in range.
pub(crate) fn drag_point_2d<T: Copy + PartialEq + Send + Sync + 'static>(
    ui: &mut egui::Ui,
    id: egui::Id,
    canvas_rect: egui::Rect,
    hit_test_radius: f32,
    candidates: impl Iterator<Item = (T, egui::Pos2)>,
) -> Option<T> {
    let grabbed_key = id.with("drag_point_2d_grabbed");
    let Some(press_pos) = ui
        .input(|i| i.pointer.press_origin())
        .filter(|p| canvas_rect.contains(*p))
    else {
        ui.memory_mut(|m| m.data.remove::<T>(grabbed_key));
        return None;
    };
    if let Some(grabbed) = ui.memory(|m| m.data.get_temp::<T>(grabbed_key)) {
        return Some(grabbed);
    }
    let hit = candidates
        .map(|(item, pos)| (item, pos.distance(press_pos)))
        .filter(|&(_, d)| d <= hit_test_radius)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(item, _)| item);
    if let Some(item) = hit {
        ui.memory_mut(|m| m.data.insert_temp(grabbed_key, item));
    }
    hit
}

// AHDSR envelope curve overlay, generic over `resampling::AdsrParams`.

/// One point of an envelope's shape: normalized `x`, `0.0..=1.0` level.
pub(crate) struct EnvelopePoint {
    pub x: f32,
    pub level: f32,
}

/// How long each stage of `params` lasts as the envelope plays it, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlayedStages {
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    pub release: f32,
}

impl PlayedStages {
    /// From the note-on to where the Release starts (the key held through Decay).
    pub(crate) fn release_at(&self) -> f32 {
        self.attack + self.hold + self.decay
    }

    /// From the note-on to the end of the Release.
    pub(crate) fn total(&self) -> f32 {
        self.release_at() + self.release
    }
}

/// The stage lengths the drawing and its time span share. A Decay or Release
/// shorter than an exponential fall's minimum (`MIN_EXP_STAGE_SECS`) still lasts
/// that minimum, as played, so the curve keeps its shape and is never cut short.
pub(crate) fn played_stages(params: &resampling::AdsrParams) -> PlayedStages {
    use resampling::{decay_stage_secs, falling_stage_secs, Fall};
    let decay = if params.decay_secs > 0.0 {
        decay_stage_secs(params)
    } else {
        0.0
    };
    let release = match params.fall {
        Fall::Linear => params.release_secs.max(0.0),
        Fall::Exponential => falling_stage_secs(params.release_secs, params.fall),
    };
    PlayedStages {
        attack: params.attack_secs.max(0.0),
        hold: params.hold_secs.max(0.0),
        decay,
        release,
    }
}

/// `params` as points across `total_secs`, releasing at
/// `release_at_secs`, with about `sample_count` points spread over the
/// stages by duration. Every stage boundary is an exact point and a
/// stage contributes both its start and end level even when it lasts no
/// time, so a zero Attack/Decay/Release draws as a full vertical edge
/// rather than a partial slope. Levels come from
/// `resampling::envelope_curve`, the shaping `AdsrEnvelope` plays with
/// (`matches_the_real_envelope` checks they agree). Returns empty for
/// `total_secs <= 0.0` or fewer than 2 points.
pub(crate) fn envelope_curve_points(
    params: resampling::AdsrParams,
    total_secs: f32,
    release_at_secs: f32,
    sample_count: usize,
) -> Vec<EnvelopePoint> {
    use resampling::envelope_curve;
    use resampling::{decay_level, release_factor};
    if total_secs <= 0.0 || sample_count < 2 {
        return Vec::new();
    }
    let PlayedStages {
        attack,
        hold,
        decay,
        release,
    } = played_stages(&params);
    let sustain = params.sustain_level.clamp(0.0, 1.0);
    let release_at = release_at_secs.clamp(0.0, total_secs);

    // One stage: where it starts, how long it lasts, and its level across
    // `u` in `0..=1`.
    type Shape<'a> = &'a dyn Fn(f32) -> f32;
    let attack_shape = |u: f32| envelope_curve(u, params.attack_tension);
    let hold_shape = |_: f32| 1.0;
    let decay_shape = |u: f32| decay_level(u, &params);
    let sustain_shape = |_: f32| sustain;
    let held: [(f32, f32, Shape); 4] = [
        (0.0, attack, &attack_shape),
        (attack, hold, &hold_shape),
        (attack + hold, decay, &decay_shape),
        (attack + hold + decay, f32::INFINITY, &sustain_shape),
    ];
    // The held part's level at `t`, as if the key stayed down.
    let held_at = |t: f32| {
        held.iter()
            .find(|(start, len, _)| t < start + len)
            .map(|(start, len, shape)| {
                let u = if *len > 0.0 { (t - start) / len } else { 1.0 };
                shape(u)
            })
            .unwrap_or(sustain)
    };
    // Release starts where the held part actually was (a note-off
    // mid-Attack releases from there) and, like `envelope::Envelope`,
    // never rises above the held curve.
    let release_from = held_at(release_at);
    let release_shape = |u: f32| {
        let released = release_from * release_factor(u, &params);
        released.min(held_at(release_at + u * release))
    };
    let silence = |_: f32| 0.0;
    let after: [(f32, f32, Shape); 2] = [
        (release_at, release, &release_shape),
        (release_at + release, f32::INFINITY, &silence),
    ];

    let mut points = Vec::with_capacity(sample_count + 16);
    let stages = held
        .iter()
        .map(|&(start, len, shape)| (start, len, shape, release_at))
        .chain(
            after
                .iter()
                .map(|&(start, len, shape)| (start, len, shape, total_secs)),
        );
    for (start, len, shape, cut) in stages {
        if start > cut {
            continue;
        }
        let end = (start + len).min(cut);
        let steps = ((sample_count as f32 * (end - start) / total_secs).ceil() as usize).max(1);
        for i in 0..=steps {
            let t = start + (end - start) * i as f32 / steps as f32;
            let u = if len > 0.0 && len.is_finite() {
                (t - start) / len
            } else if i == 0 {
                0.0
            } else {
                1.0
            };
            points.push(EnvelopePoint {
                x: t / total_secs,
                level: shape(u),
            });
        }
    }
    points
}

/// Draws an envelope curve (a gain over the wave behind it) as a line over a plot rect; `x` may fall
/// outside `0.0..=1.0` (the envelope can be shorter or longer than the
/// window), clipped clean at the box's edge.
pub(crate) fn envelope_curve_overlay_ui(
    ui: &mut egui::Ui,
    plot_rect: egui::Rect,
    points: &[EnvelopePoint],
    color: egui::Color32,
) {
    if points.len() < 2 {
        return;
    }
    // A level is a gain on the wave drawn behind it: it sits where that wave would peak.
    let pts: Vec<egui::Pos2> = points
        .iter()
        .map(|p| {
            egui::pos2(
                plot_rect.left() + p.x * plot_rect.width(),
                gain_over_wave_y(plot_rect.top(), plot_rect.bottom(), p.level.clamp(0.0, 1.0)),
            )
        })
        .collect();
    // Clipped a stroke's width outside the box, so an edge lying on the
    // box's border (a zero Attack at the sample start, full level at the
    // top) draws whole rather than half-cut.
    let stroke = egui::Stroke::new(1.5f32, color); // line, not a border: the waveform
    ui.painter()
        .with_clip_rect(plot_rect.expand(stroke.width))
        .add(egui::Shape::line(pts, stroke));
}

#[cfg(test)]
mod envelope_curve_points_tests {
    use super::*;
    use resampling::AdsrParams;

    #[test]
    fn empty_for_non_positive_duration_or_too_few_samples() {
        let params = AdsrParams::default();
        assert!(envelope_curve_points(params, 0.0, 0.0, 10).is_empty());
        assert!(envelope_curve_points(params, 1.0, 0.0, 1).is_empty());
    }

    #[test]
    fn reaches_full_level_after_attack_and_holds_until_release() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.1,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.2,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.8, 100);
        // Well after attack, well before release: should be at (or very
        // near) full level.
        let mid = points
            .iter()
            .min_by(|a, b| (a.x - 0.5).abs().total_cmp(&(b.x - 0.5).abs()))
            .unwrap();
        assert!(
            mid.level > 0.95,
            "expected near-full level mid-sustain, got {}",
            mid.level
        );
    }

    #[test]
    fn drops_toward_zero_after_release_point() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.01,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.05,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.5, 200);
        let last = points.last().unwrap();
        assert!(
            last.level < 0.1,
            "expected the envelope to have released to near-silence by the end, got {}",
            last.level
        );
    }

    #[test]
    fn starts_near_zero_with_a_slow_attack() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.5,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.1,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.9, 100);
        assert!(
            points[0].level < 0.1,
            "expected a slow attack to start near silence, got {}",
            points[0].level
        );
    }

    /// The levels drawn at exactly `x`, in drawing order.
    fn levels_at(points: &[EnvelopePoint], x: f32) -> Vec<f32> {
        points
            .iter()
            .filter(|p| (p.x - x).abs() < 1e-6)
            .map(|p| p.level)
            .collect()
    }

    fn assert_vertical_edge(points: &[EnvelopePoint], x: f32, from: f32, to: f32) {
        let levels = levels_at(points, x);
        let has = |want: f32| levels.iter().any(|l| (l - want).abs() < 1e-6);
        assert!(
            has(from) && has(to),
            "expected a vertical edge at x={x} from {from} to {to}, got levels {levels:?}"
        );
    }

    #[test]
    fn a_zero_attack_draws_a_full_vertical_edge_at_the_start() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.2,
            sustain_level: 0.5,
            release_secs: 0.3,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 0.5, 0.2, 200);
        assert_eq!((points[0].x, points[0].level), (0.0, 0.0));
        assert_vertical_edge(&points, 0.0, 0.0, 1.0);
    }

    #[test]
    fn a_zero_release_draws_a_full_vertical_edge_to_silence() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.1,
            hold_secs: 0.0,
            decay_secs: 0.1,
            sustain_level: 0.6,
            release_secs: 0.0,
            ..Default::default()
        };
        // The Sampler's layout: release at A+H+D, which is also the end.
        let points = envelope_curve_points(params, 0.2, 0.2, 200);
        assert_vertical_edge(&points, 1.0, 0.6, 0.0);
        assert_eq!(points.last().unwrap().level, 0.0);
    }

    #[test]
    fn a_zero_decay_draws_a_vertical_edge_down_to_sustain() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.1,
            hold_secs: 0.1,
            decay_secs: 0.0,
            sustain_level: 0.25,
            release_secs: 0.2,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 0.6, 0.4, 200);
        assert_vertical_edge(&points, 0.2 / 0.6, 1.0, 0.25);
    }

    #[test]
    fn every_stage_zero_draws_a_rectangle() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.0,
            hold_secs: 0.0,
            decay_secs: 0.0,
            sustain_level: 1.0,
            release_secs: 0.0,
            ..Default::default()
        };
        let points = envelope_curve_points(params, 1.0, 0.5, 50);
        assert_vertical_edge(&points, 0.0, 0.0, 1.0);
        assert_vertical_edge(&points, 0.5, 1.0, 0.0);
    }

    /// With every stage longer than the real envelope's 1 ms floor, the
    /// drawn curve is what `AdsrEnvelope` plays.
    #[test]
    fn matches_the_real_envelope() {
        let params = AdsrParams {
            delay_secs: 0.0,
            fall: resampling::Fall::Linear,
            attack_secs: 0.1,
            attack_tension: 0.6,
            hold_secs: 0.05,
            decay_secs: 0.2,
            decay_tension: -0.4,
            sustain_level: 0.4,
            release_secs: 0.25,
            release_tension: 0.3,
        };
        let total = 0.7;
        let release_at = 0.3; // mid-Decay
        let points = envelope_curve_points(params, total, release_at, 400);
        let rate = 1000.0;
        let mut env = resampling::AdsrEnvelope::new(params, rate);
        let mut released = false;
        for n in 1..(total * rate) as usize {
            let t = n as f32 / rate;
            if !released && t > release_at {
                env.note_off();
                released = true;
            }
            let played = env.advance();
            // The drawn level at `t`, interpolated between its points.
            let x = t / total;
            let i = points
                .partition_point(|p| p.x < x)
                .clamp(1, points.len() - 1);
            let (a, b) = (&points[i - 1], &points[i]);
            let f = if b.x > a.x {
                (x - a.x) / (b.x - a.x)
            } else {
                1.0
            };
            let drawn = a.level + (b.level - a.level) * f;
            assert!(
                (drawn - played).abs() < 0.02,
                "at t={t}: drawn {drawn}, played {played}"
            );
        }
    }

    #[test]
    fn the_drawn_envelope_equals_the_played_envelope() {
        for fall in [resampling::Fall::Exponential, resampling::Fall::Linear] {
            for tension in [-0.5, 0.0, 0.5] {
                let params = AdsrParams {
                    delay_secs: 0.0,
                    fall,
                    attack_secs: 0.1,
                    attack_tension: 0.0,
                    hold_secs: 0.05,
                    decay_secs: 0.4,
                    decay_tension: tension,
                    sustain_level: 0.3,
                    release_secs: 0.25,
                    release_tension: 0.0,
                };
                let total = 1.0;
                let points = envelope_curve_points(params, total, total, 4_000);
                let rate = 48_000.0;
                let mut env = resampling::AdsrEnvelope::new(params, rate);
                for n in 1..(0.9 * rate) as usize {
                    let x = n as f32 / rate / total;
                    let played = env.advance();
                    let i = points
                        .partition_point(|p| p.x < x)
                        .clamp(1, points.len() - 1);
                    let (a, b) = (&points[i - 1], &points[i]);
                    let f = if b.x > a.x {
                        (x - a.x) / (b.x - a.x)
                    } else {
                        1.0
                    };
                    let drawn = a.level + (b.level - a.level) * f;
                    assert!(
                        (drawn - played).abs() < 1e-3,
                        "{fall:?} {tension} at {x}: drawn {drawn}, played {played}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod waveform_peaks_tests {
    use super::*;

    /// A flat-slice wrapper; real call sites read through a closure.
    fn peaks_of(samples: &[f32], channels: u16, bucket_count: usize) -> Vec<(f32, f32)> {
        let channels_n = channels.max(1) as usize;
        let frame_count = samples.len() / channels_n;
        compute_waveform_peaks_with(frame_count, channels, bucket_count, |ch, frame| {
            samples[frame as usize * channels_n + ch]
        })
    }

    #[test]
    fn rms_lies_inside_the_peaks_and_is_the_bucket_rms() {
        // Two buckets of two frames: (0.5, -0.5) and (0.3, 0.3).
        let samples = [0.5f32, -0.5, 0.3, 0.3];
        let (peaks, rms) =
            compute_waveform_peaks_rms_with(4, 1, 2, |_ch, frame| samples[frame as usize]);
        assert_eq!(peaks, vec![(-0.5, 0.5), (0.0, 0.3)]);
        assert!((rms[0] - 0.5).abs() < 1e-6, "{rms:?}");
        assert!((rms[1] - 0.3).abs() < 1e-6, "{rms:?}");
        for (&(lo, hi), &level) in peaks.iter().zip(&rms) {
            assert!(level <= hi.max(-lo) + 1e-6);
        }
        assert!(compute_waveform_peaks_rms_with(0, 1, 2, |_, _| 0.0)
            .1
            .is_empty());
    }

    #[test]
    fn empty_input_produces_no_peaks() {
        assert!(peaks_of(&[], 1, 10).is_empty());
        assert!(peaks_of(&[1.0, 2.0], 1, 0).is_empty());
    }

    #[test]
    fn mono_peaks_capture_min_and_max_per_bucket() {
        // 8 mono frames split into 2 buckets of 4 each.
        let samples = [0.1, -0.5, 0.9, 0.2, -0.9, 0.3, 0.1, 0.0];
        let peaks = peaks_of(&samples, 1, 2);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0].0 - -0.5).abs() < 1e-6 && (peaks[0].1 - 0.9).abs() < 1e-6);
        assert!((peaks[1].0 - -0.9).abs() < 1e-6 && (peaks[1].1 - 0.3).abs() < 1e-6);
    }

    #[test]
    fn stereo_channels_are_averaged() {
        // One stereo frame: L=1.0, R=-1.0 -> averaged to 0.0.
        let samples = [1.0, -1.0];
        let peaks = peaks_of(&samples, 2, 1);
        assert_eq!(peaks, vec![(0.0, 0.0)]);
    }

    #[test]
    fn bucket_count_larger_than_frame_count_still_covers_every_frame() {
        let samples = [0.5, -0.5];
        let peaks = peaks_of(&samples, 1, 10);
        assert_eq!(peaks.len(), 10);
        // Every frame still ends up in *some* bucket — the overall min/max
        // across all buckets should match the data's own.
        let overall_min = peaks.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let overall_max = peaks.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
        assert!((overall_min - -0.5).abs() < 1e-6);
        assert!((overall_max - 0.5).abs() < 1e-6);
    }
}

/// A sample waveform editor's plot height (the Sampler).
pub(crate) const WAVEFORM_EDITOR_HEIGHT: f32 = 110.0;
/// The narrowest a waveform editor zooms to, in seconds.
pub(crate) const WAVEFORM_MIN_VISIBLE_SECS: f32 = 0.01;
/// The scrollbar row under a waveform editor.
pub(crate) const WAVEFORM_SCROLLBAR_HEIGHT: f32 = 10.0;

/// One frame of a zoomable waveform editor: its plot rect and the window
/// (`scroll_secs`, `visible_secs`) it shows of a sample `total_secs` long.
/// Markers and overlays take whole-sample fractions and map through it.
#[derive(Clone, Copy)]
pub(crate) struct WaveView {
    pub(crate) rect: egui::Rect,
    pub(crate) total_secs: f32,
    pub(crate) scroll_secs: f32,
    pub(crate) visible_secs: f32,
}

impl WaveView {
    /// Draws the plot frame and applies Ctrl+scroll zoom and middle-drag
    /// pan to the caller's persisted `scroll_secs`/`visible_secs`.
    pub(crate) fn begin(
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        total_secs: f32,
        scroll_secs: &mut f32,
        visible_secs: &mut f32,
    ) -> Self {
        let rect = waveform_frame_ui(ui, width, height).rect;
        if total_secs > 0.0 {
            let ctx = ui.ctx();
            crate::ui::timeline::apply_span_zoom_gesture(
                ctx,
                rect,
                total_secs,
                WAVEFORM_MIN_VISIBLE_SECS,
                visible_secs,
                scroll_secs,
            );
            crate::ui::timeline::apply_span_pan_gesture(
                ctx,
                rect,
                total_secs,
                *visible_secs,
                scroll_secs,
            );
        }
        Self {
            rect,
            total_secs,
            scroll_secs: *scroll_secs,
            visible_secs: *visible_secs,
        }
    }

    /// A whole-sample fraction as a fraction of the plot's width.
    pub(crate) fn visible_frac_of(&self, whole_frac: f32) -> f32 {
        whole_frac_to_visible_frac(
            whole_frac,
            self.total_secs,
            self.scroll_secs,
            self.visible_secs,
        )
    }

    /// A fraction of the plot's width as a whole-sample fraction.
    pub(crate) fn whole_frac_of(&self, visible_frac: f32) -> f32 {
        visible_frac_to_whole_frac(
            visible_frac,
            self.total_secs,
            self.scroll_secs,
            self.visible_secs,
        )
    }

    /// Whether a plot-width fraction is at least partly in view: scrolled
    /// out markers are skipped rather than pinned to an edge.
    pub(crate) fn in_view(visible_frac: f32) -> bool {
        (-0.02..=1.02).contains(&visible_frac)
    }

    /// `text` centred in the empty plot.
    pub(crate) fn empty_text(&self, ui: &egui::Ui, text: &str) {
        ui.painter().text(
            self.rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::default(),
            ui.visuals().weak_text_color(),
        );
    }

    /// The tempo grid behind the waveform, from the live tempo map.
    pub(crate) fn tempo_grid(
        &self,
        ui: &mut egui::Ui,
        map: &crate::tempo_map::TempoMap,
        meter: TimeSignature,
    ) {
        draw_tempo_grid(
            ui,
            self.rect,
            map,
            meter,
            self.scroll_secs,
            self.visible_secs,
        );
    }

    /// The plot's x of a whole-sample fraction, if it is in view.
    pub(crate) fn x_of(&self, whole_frac: f32) -> Option<f32> {
        let visible = self.visible_frac_of(whole_frac);
        Self::in_view(visible).then(|| self.rect.left() + visible * self.rect.width())
    }

    /// A shaded band between two whole-sample fractions.
    pub(crate) fn region(&self, ui: &mut egui::Ui, from: f32, to: f32, color: egui::Color32) {
        let (from, to) = (self.visible_frac_of(from), self.visible_frac_of(to));
        waveform_region_ui(ui, self.rect, from, to, color);
    }

    /// A short mark `height` tall at whole-sample fraction `whole_frac`, hanging from the
    /// plot's top (`Upper`) or standing on its bottom (`Lower`), if it is in view.
    pub(crate) fn tick(
        &self,
        ui: &egui::Ui,
        whole_frac: f32,
        edge: MarkerBand,
        height: f32,
        color: egui::Color32,
    ) {
        let visible = self.visible_frac_of(whole_frac);
        if !(0.0..=1.0).contains(&visible) {
            return;
        }
        let x = self.rect.left() + visible * self.rect.width();
        let (from, to) = match edge {
            MarkerBand::Upper => (self.rect.top(), self.rect.top() + height),
            MarkerBand::Lower => (self.rect.bottom(), self.rect.bottom() - height),
        };
        ui.painter().line_segment(
            [egui::pos2(x, from), egui::pos2(x, to)],
            egui::Stroke::new(1.0_f32, color),
        );
    }

    /// A slice line at whole-sample fraction `whole_frac` with `label` beside its top, one
    /// text row down so it clears the tempo grid's bar numbers; drawn only, never grabbed.
    /// Its x, if it is in view.
    pub(crate) fn slice_line(
        &self,
        ui: &egui::Ui,
        whole_frac: f32,
        label: &str,
        color: egui::Color32,
    ) -> Option<f32> {
        let x = self.x_of(whole_frac)?;
        let painter = ui.painter().with_clip_rect(self.rect);
        marker_line(&painter, self.rect, x, SLICE_LINE_WIDTH, color);
        let galley = painter.layout_no_wrap(label.to_owned(), crate::fonts::small_font(), color);
        let at = egui::pos2(x + 2.0, self.rect.top() + 1.0 + galley.size().y);
        painter.galley(at, galley, color);
        Some(x)
    }

    /// A draggable marker at whole-sample fraction `whole_frac`, grabbed
    /// only in `band`, if it's in view; the new whole-sample fraction while
    /// it's dragged.
    pub(crate) fn marker_in(
        &self,
        ui: &mut egui::Ui,
        id: egui::Id,
        whole_frac: f32,
        color: egui::Color32,
        hint: &str,
        band: MarkerBand,
    ) -> Option<f32> {
        let mut visible = self.visible_frac_of(whole_frac);
        (Self::in_view(visible)
            && waveform_marker_in_band(ui, id, self.rect, &mut visible, color, hint, band))
        .then(|| self.whole_frac_of(visible))
    }
}

/// The scrollbar row under a waveform editor, `id_salt` naming it: always
/// reserved, drawn once there's a sample to scroll.
pub(crate) fn waveform_scrollbar(
    ui: &mut egui::Ui,
    width: f32,
    id_salt: impl std::hash::Hash,
    total_secs: f32,
    visible_secs: f32,
    scroll_secs: &mut f32,
) {
    let rect = ui
        .allocate_exact_size(
            egui::vec2(width, WAVEFORM_SCROLLBAR_HEIGHT),
            egui::Sense::hover(),
        )
        .0;
    if total_secs > 0.0 {
        crate::ui::timeline::draw_span_scrollbar(
            ui,
            id_salt,
            rect,
            total_secs,
            visible_secs,
            scroll_secs,
        );
    }
}

#[cfg(test)]
mod waveform_frame_width_tests {
    use super::*;

    #[test]
    fn the_frame_is_exactly_the_width_it_is_given_inside_an_unbounded_probe() {
        let mut width = 0.0;
        let _ =
            crate::headless_frame::run_frame(&crate::fonts::context(), Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    // An unbounded probe: `available_width` is infinite here.
                    let mut probe = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                ui.cursor().min,
                                egui::vec2(f32::INFINITY, 400.0),
                            ))
                            .sizing_pass()
                            .invisible(),
                    );
                    width = waveform_frame_ui(&mut probe, 321.0, 50.0).rect.width();
                });
            });
        assert_eq!(width, 321.0);
    }
}
