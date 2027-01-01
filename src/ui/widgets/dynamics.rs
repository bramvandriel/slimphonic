//! The dynamics transfer-curve graph, gain-reduction meter and waveform
//! overlay shared by the Gate, Compressor and Limiter panels.

use super::*;
use crate::plugin_readouts;
use crate::ui::pace::{keep_moving, Pace};

// Dynamics transfer-curve graph + gain-reduction meter, shared by the
// Gate/Compressor/Limiter panels; generic over `dynamics_core::GainComputer`.

/// The frame an input-vs-output graph draws its curve over: the
/// background on `rect`, then, over `plot` (where `range` spans both
/// axes), a faint grid line each way at every value of `grid` and the
/// unity diagonal, the baseline a transfer curve reads against.
pub(crate) fn io_graph_frame(
    ui: &egui::Ui,
    rect: egui::Rect,
    plot: egui::Rect,
    range: std::ops::RangeInclusive<f32>,
    grid: impl IntoIterator<Item = f32>,
) {
    let (lo, hi) = (*range.start(), *range.end());
    let span = hi - lo;
    let to_x = |v: f32| plot.left() + (v - lo) / span * plot.width();
    let to_y = |v: f32| plot.bottom() - (v - lo) / span * plot.height();
    let weak_text_color = ui.visuals().weak_text_color();
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let grid_stroke = egui::Stroke::new(1.0_f32, weak_text_color.gamma_multiply(0.25));
    for v in grid {
        let (x, y) = (to_x(v), to_y(v));
        painter.line_segment(
            [egui::pos2(x, plot.top()), egui::pos2(x, plot.bottom())],
            grid_stroke,
        );
        painter.line_segment(
            [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
            grid_stroke,
        );
    }
    painter.line_segment(
        [
            egui::pos2(to_x(lo), to_y(lo)),
            egui::pos2(to_x(hi), to_y(hi)),
        ],
        egui::Stroke::new(1.0_f32, weak_text_color),
    );
}

/// Which of [`transfer_curve_graph`]'s handles a press grabbed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferCurveHandle {
    Threshold,
    Ratio,
}

/// Vertical drag pixels per unit of `ratio`: a fixed sensitivity, since
/// the curve isn't linear in ratio at a fixed screen position.
const RATIO_DRAG_PIXELS_PER_UNIT: f32 = 6.0;

/// The live level dot's radius on [`transfer_curve_graph`]'s curve.
pub(crate) const LEVEL_DOT_RADIUS: f32 = 3.5;

/// A graph handle's dot radius and grab radius, shared by every graph with a draggable handle.
pub(crate) const HANDLE_RADIUS: f32 = 4.0;
pub(crate) const HANDLE_GRAB: f32 = 14.0;

/// A graph handle: a dot in `fill` with a 1 px `outline`.
pub(crate) fn paint_handle(
    painter: &egui::Painter,
    pos: egui::Pos2,
    fill: egui::Color32,
    outline: egui::Color32,
) {
    painter.circle_filled(pos, HANDLE_RADIUS, fill);
    painter.circle_stroke(pos, HANDLE_RADIUS, egui::Stroke::new(1.0_f32, outline));
}

/// What a transfer-curve graph draws besides the curve and its handles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CurveMarks {
    /// The live level dot: the detector's level (dB), and the gain the
    /// plugin applies there now (dB), or `None` to ride the curve.
    pub(crate) level: Option<(f32, Option<f32>)>,
    /// The curve never goes lower than this gain (dB, `<= 0`): a gate's Range.
    pub(crate) gain_floor_db: Option<f32>,
    /// A faint vertical line this far under the threshold: where an open
    /// gate closes (`dynamics_core::GATE_HYSTERESIS_DB`).
    pub(crate) close_below_db: Option<f32>,
}

/// A static input-vs-output dB transfer curve for `computer` with a
/// draggable threshold marker and ratio marker, a square plot over
/// `db_range`, and `marks` (the level dot: below the range it is hidden,
/// above it sits at the right edge; the gain floor; the close line). Mutates
/// `computer` (caller-owned scratch rebuilt from the live params every frame)
/// and returns whether anything changed, and the graph's rect.
#[allow(clippy::too_many_arguments)]
pub(crate) fn transfer_curve_graph(
    ui: &mut egui::Ui,
    id: egui::Id,
    size: egui::Vec2,
    computer: &mut GainComputer,
    db_range: std::ops::RangeInclusive<f32>,
    threshold_range: std::ops::RangeInclusive<f32>,
    ratio_range: std::ops::RangeInclusive<f32>,
    marks: CurveMarks,
) -> (bool, egui::Rect) {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    // Owned colors up front: `drag_point_2d` needs `&mut ui`.
    let strong_text_color = ui.visuals().strong_text_color();
    let border_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let db_min = *db_range.start();
    let db_max = *db_range.end();
    let span = (db_max - db_min).max(1.0);
    let to_x = |db: f32| rect.left() + (db - db_min) / span * rect.width();
    let to_y = |db: f32| rect.bottom() - (db - db_min) / span * rect.height();
    let x_to_db = |x: f32| db_min + (x - rect.left()) / rect.width().max(1.0) * span;

    // Gridlines every 20dB; a dB axis never needs to adapt to tempo.
    const GRID_STEP_DB: f32 = 20.0;
    let first_grid_db = (db_min / GRID_STEP_DB).ceil() * GRID_STEP_DB;
    let grid = std::iter::successors(Some(first_grid_db), |db| Some(db + GRID_STEP_DB))
        .take_while(|db| *db <= db_max);
    io_graph_frame(ui, rect, rect, db_range.clone(), grid);

    // One segment per pixel column, recomputed every frame.
    let accent = theme::palette().selection_stroke;
    let floor = marks.gain_floor_db.unwrap_or(f32::NEG_INFINITY);
    let output_db =
        |input_db: f32| (input_db + computer.gain_db(input_db).max(floor)).clamp(db_min, db_max);
    if let Some(below) = marks.close_below_db {
        let x = to_x(computer.threshold_db - below);
        if x > rect.left() {
            ui.painter().line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                egui::Stroke::new(1.0_f32, accent.gamma_multiply(0.35)),
            );
        }
    }
    let steps = (rect.width().round() as usize).max(2);
    let curve_points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let x_db = db_min + span * i as f32 / steps as f32;
            egui::pos2(to_x(x_db), to_y(output_db(x_db)))
        })
        .collect();
    ui.painter().add(egui::Shape::line(
        curve_points,
        egui::Stroke::new(2.0_f32, accent), // line, not a border: the curve
    ));

    // The threshold handle sits on the curve at the threshold; the ratio
    // handle at the far edge in the direction the curve bends.
    let threshold_pos = egui::pos2(
        to_x(computer.threshold_db),
        to_y(output_db(computer.threshold_db)),
    );
    let ratio_x_db = if computer.mode == GainMode::Compress {
        db_max
    } else {
        db_min
    };
    let ratio_pos = egui::pos2(to_x(ratio_x_db), to_y(output_db(ratio_x_db)));
    let level_pos = marks
        .level
        .filter(|(db, _)| *db >= db_min)
        .map(|(db, gain)| {
            let db = db.min(db_max);
            let out = gain.map_or_else(|| output_db(db), |g| (db + g).clamp(db_min, db_max));
            egui::pos2(to_x(db), to_y(out))
        });

    let grabbed = drag_point_2d(
        ui,
        id.with("handle"),
        rect,
        HANDLE_GRAB,
        [
            (TransferCurveHandle::Threshold, threshold_pos),
            (TransferCurveHandle::Ratio, ratio_pos),
        ]
        .into_iter(),
    );

    let mut changed = false;
    if response.dragged() {
        let delta = response.drag_delta() * super::fine_scale(ui);
        match grabbed {
            Some(TransferCurveHandle::Threshold) => {
                let new_threshold = drag_axis_value(
                    threshold_pos.x,
                    delta.x,
                    rect.left()..=rect.right(),
                    x_to_db,
                )
                .clamp(*threshold_range.start(), *threshold_range.end());
                if (new_threshold - computer.threshold_db).abs() > f32::EPSILON {
                    computer.threshold_db = new_threshold;
                    changed = true;
                }
            }
            Some(TransferCurveHandle::Ratio) => {
                // Dragging away from the diagonal increases ratio.
                let away_from_diagonal = if computer.mode == GainMode::Compress {
                    delta.y
                } else {
                    -delta.y
                };
                let new_ratio = (computer.ratio + away_from_diagonal / RATIO_DRAG_PIXELS_PER_UNIT)
                    .clamp(*ratio_range.start(), *ratio_range.end());
                if (new_ratio - computer.ratio).abs() > f32::EPSILON {
                    computer.ratio = new_ratio;
                    changed = true;
                }
            }
            None => {}
        }
    }

    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.0_f32, border_color),
        egui::StrokeKind::Inside,
    );
    // Under the handles, so a dot sitting on the threshold never hides it.
    if let Some(pos) = level_pos {
        ui.painter().circle_filled(pos, LEVEL_DOT_RADIUS, accent);
    }
    for (pos, weight) in [(threshold_pos, 1.0), (ratio_pos, 0.7)] {
        paint_handle(
            ui.painter(),
            pos,
            accent.gamma_multiply(weight),
            strong_text_color,
        );
    }

    (changed, rect)
}

/// The text size of the dynamics graph's and meter's own readouts.
const DYNAMICS_READOUT_FONT_SIZE: f32 = 9.0;

/// The makeup readout's text: one decimal, signed unless it is zero.
pub(crate) fn makeup_readout_text(makeup_db: f32) -> String {
    if makeup_db.abs() < 0.05 {
        "auto 0.0 dB".to_string()
    } else {
        format!("auto {makeup_db:+.1} dB")
    }
}

/// Ballistics for the transfer graph's live level dot: a short hold, a quick decay.
const LEVEL_DOT_HOLD_SECONDS: f32 = 0.15;
const LEVEL_DOT_DECAY_DB_PER_SECOND: f32 = 40.0;

/// Samples shown by [`dynamics_waveform_overlay_ui`], about 170ms at
/// 48kHz: a "what's happening right now" strip.
pub(crate) const DYNAMICS_WAVEFORM_WINDOW_SAMPLES: usize = 8192;

/// How a dynamics panel's waveform overlay reads: its window and, for a
/// panel that wants them, the input aligned with the output and the
/// plugin's own gain drawn over both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WaveformOverlay {
    /// Samples across the strip: more scroll slower.
    pub(crate) window_samples: usize,
    /// Delay the input trace by the slot's latency, so a 1:1 setting
    /// draws input and output on top of each other.
    pub(crate) align_to_latency: bool,
    /// Draw the plugin's applied gain (`PluginReadouts::gain_trace`) in
    /// the accent, 0 dB at the top edge down to this many dB (negative)
    /// at the bottom.
    pub(crate) gain_floor_db: Option<f32>,
    /// Draw input and output as their peak level per column (dBFS) on an
    /// axis from 0 dBFS at the top to `AMPLITUDE_FLOOR_DB` at the bottom,
    /// not as waveforms. The gain line has its own `gain_floor_db`: the
    /// same axis for the Compressor and Gate (input minus output reads as
    /// gain), a magnified one for the Limiter.
    pub(crate) amplitude: bool,
    /// Write the output's momentary LUFS (400 ms, K-weighted at this
    /// sample rate) as a number at the chart's top left; no line.
    pub(crate) lufs_rate: Option<u32>,
}

impl WaveformOverlay {
    /// The Limiter's: the latest window, no alignment, no gain.
    pub(crate) const PLAIN: Self = Self {
        window_samples: DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        align_to_latency: false,
        gain_floor_db: None,
        amplitude: false,
        lufs_rate: None,
    };
    /// The Compressor's and the Gate's: fifteen plain windows (Bram,
    /// 2026-10-30: slow enough to read what happens), input and output as
    /// peak levels, the input delayed by the plugin's lookahead so the two
    /// sit on top of each other while it passes, and the gain on the same
    /// axis: 0 dB(FS) at the top to -48 dB at the bottom, so a 12 dB
    /// reduction sits as far down as a 12 dB lower level.
    pub(crate) const LEVELS: Self = Self {
        window_samples: 15 * DYNAMICS_WAVEFORM_WINDOW_SAMPLES,
        align_to_latency: true,
        gain_floor_db: Some(-48.0),
        amplitude: true,
        lufs_rate: None,
    };

    /// The De-esser's: the `LEVELS` strip with the gain line down to -24 dB, so the 8 dB it
    /// takes at most by default is a third of the strip, not a sliver.
    pub(crate) const DE_ESSER: Self = Self {
        gain_floor_db: Some(-24.0),
        ..Self::LEVELS
    };

    /// The Limiter's: the `LEVELS` strip with the gain line on a magnified
    /// axis against the levels' 0 to -48 dB, 0 dB at the top to -18 dB at
    /// the bottom: a limiter reduces by 0 to 6 dB,
    /// which on the Compressor's -48 dB axis is a hairline (3 dB is 9 px
    /// there, 25 px here). The momentary LUFS at `sample_rate` is written
    /// over it as a number.
    pub(crate) const fn levels_with_lufs_number(sample_rate: u32) -> Self {
        Self {
            gain_floor_db: Some(-18.0),
            lufs_rate: Some(sample_rate),
            ..Self::LEVELS
        }
    }
}

/// The longest latency a `LEVELS` overlay lines its input up through: the
/// Compressor's 10 ms lookahead at the highest rate the app offers.
const MAX_OVERLAY_LATENCY: usize = 1920;
// The tap's history must hold the whole window behind that latency.
const _: () = assert!(
    WaveformOverlay::LEVELS.window_samples + MAX_OVERLAY_LATENCY <= effects::SPECTRUM_RING_CAPACITY
);

/// The amplitude overlay's floor when the overlay names none.
const AMPLITUDE_FLOOR_DB: f32 = -48.0;

/// The overlay's input and output columns (min/max per bucket) and, when
/// asked, its gain line (dB per bucket), from `slice` (the tap's newest
/// frames, oldest first): the output's newest `window` frames, the input
/// `latency` frames earlier so it lines up with what the plugin made of
/// it. Missing older frames are silent.
pub(crate) fn overlay_columns(
    slice: &effects::SpectrumSlice,
    window: usize,
    latency: usize,
    buckets: usize,
    gain_trace: Option<&plugin_readouts::GainTrace>,
) -> OverlayColumns {
    let len = slice.pre.len().min(slice.post.len());
    // Frame `i` of the window (0 oldest) is `back` frames before the newest.
    let at = |lane: &[f32], i: usize, extra: usize| {
        let back = window - 1 - i + extra;
        if back < len {
            lane[len - 1 - back]
        } else {
            0.0
        }
    };
    let pre = compute_waveform_peaks_with(window, 1, buckets, |_ch, frame| {
        at(&slice.pre, frame as usize, latency)
    });
    let post = compute_waveform_peaks_with(window, 1, buckets, |_ch, frame| {
        at(&slice.post, frame as usize, 0)
    });
    let gain =
        gain_trace.map(|trace| scope_line_to(trace, slice.newest_stamp, window as u64, buckets));
    OverlayColumns { pre, post, gain }
}

/// What [`overlay_columns`] works out: min/max per bucket of the input
/// and the output, and the gain (dB) per bucket when asked.
pub(crate) struct OverlayColumns {
    pub(crate) pre: Vec<(f32, f32)>,
    pub(crate) post: Vec<(f32, f32)>,
    pub(crate) gain: Option<Vec<f32>>,
}

/// The dim-original + grey-processed overlay for a dynamics panel, as
/// waveforms or (`overlay.amplitude`) levels, from `slot`'s tap's most
/// recent pre/post audio, read as `overlay` says.
pub(crate) fn dynamics_waveform_overlay_ui(
    ui: &mut egui::Ui,
    height: f32,
    slot: &effects::EffectSlot,
    tap: &effects::SpectrumTap,
    overlay: WaveformOverlay,
) {
    let response = waveform_frame_ui(ui, ui.available_width(), height);
    let rect = response.rect;
    let bucket_count = (rect.width().round() as usize).max(1);
    let input_color = name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2);
    // Plain grey, not the plugin's own accent -- same fix as
    // Sampler's own waveform. Shared by every caller of this
    // function (Gate/Compressor/Limiter/Wummsgeber/Saturation), so fixing
    // it here fixes all five at once.
    let output_color = ui.visuals().widgets.noninteractive.fg_stroke.color;
    // A dry-bypassed slot isn't delayed.
    let latency = if overlay.align_to_latency && !slot.passes_dry() {
        slot.latency.load(std::sync::atomic::Ordering::Relaxed) as usize
    } else {
        0
    };
    let trace = overlay.gain_floor_db.map(|_| slot.readouts.gain_trace());
    if overlay.amplitude {
        let window = overlay.window_samples;
        let frames = amplitude_column_frames(window, bucket_count);
        // One column's worth more than the window: the leftmost column
        // starts before it.
        let slice = tap.read_since(
            0,
            window + latency + frames as usize + GLIDE_MAX_LAG_FRAMES as usize,
        );
        let shown = glide_end(ui, tap, slice.newest_stamp);
        let mut columns = amplitude_columns(&slice, window, latency, bucket_count, trace.as_ref());
        if let Some(rate) = overlay.lufs_rate {
            columns.add_lufs(&slice, rate);
        }
        let colors = AmplitudeColors {
            input: input_color,
            output: output_color,
            gain: ui.visuals().selection.bg_fill,
            text: ui.visuals().strong_text_color(),
        };
        let gain_floor_db = overlay.gain_floor_db.unwrap_or(AMPLITUDE_FLOOR_DB);
        amplitude_ui(ui, rect, &columns, shown, window, gain_floor_db, colors);
        return;
    }
    if overlay == WaveformOverlay::PLAIN {
        let window = overlay.window_samples;
        let frames = amplitude_column_frames(window, bucket_count) as usize;
        let slice = tap.read_since(0, window + GLIDE_MAX_LAG_FRAMES as usize + frames);
        let shown = glide_end(ui, tap, slice.newest_stamp);
        let columns = plain_columns(&slice, window, bucket_count);
        let span = columns.span(rect, window, shown);
        let mut inner = clipped_child(ui, rect);
        waveform_peaks_ui(&mut inner, span, &columns.pre, input_color);
        waveform_peaks_ui(&mut inner, span, &columns.post, output_color);
        return;
    }
    let slice = tap.read_since(0, overlay.window_samples + latency);
    let OverlayColumns {
        pre: pre_peaks,
        post: post_peaks,
        gain,
    } = overlay_columns(
        &slice,
        overlay.window_samples,
        latency,
        bucket_count,
        trace.as_ref(),
    );
    waveform_peaks_ui(ui, rect, &pre_peaks, input_color);
    waveform_peaks_ui(ui, rect, &post_peaks, output_color);
    if let (Some(line), Some(floor_db)) = (gain, overlay.gain_floor_db) {
        let points: Vec<egui::Pos2> = scope_step_points(&line)
            .into_iter()
            .map(|(x, db)| {
                egui::pos2(
                    rect.left() + x * rect.width(),
                    gain_line_y(rect, db, floor_db),
                )
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            egui::Stroke::new(1.5_f32, ui.visuals().selection.bg_fill), // line, not a border: the curve
        ));
    }
}

/// Frames per amplitude column: a whole number, so columns sit on fixed
/// absolute frame positions.
fn amplitude_column_frames(window: usize, columns: usize) -> u64 {
    (window as u64 / columns.max(1) as u64).max(1)
}

/// A tap's right edge as drawn: it follows the tap's newest frame stamp at the audio rate
/// instead of stepping with each block, so a strip scrolls evenly between blocks. It trails
/// the newest frame by up to a block or two, so it never runs ahead of the audio.
#[derive(Clone, Copy, Debug)]
struct StampGlide {
    newest: u64,
    /// Frames the stamp last advanced by (what one look at the tap saw land).
    step: u64,
    /// The drawn edge, as a stamp.
    shown: f64,
    /// `time` of the last advance.
    at: f64,
    /// Frames per second, measured over `RATE_WINDOW_SECONDS` of the stamp's own progress.
    rate: f64,
    anchor: (u64, f64),
}

impl StampGlide {
    const RATE_WINDOW_SECONDS: f64 = 0.5;
    const DEFAULT_RATE: f64 = 48_000.0;

    fn new(newest: u64, now: f64) -> Self {
        Self {
            newest,
            step: 0,
            shown: newest as f64,
            at: now,
            rate: Self::DEFAULT_RATE,
            anchor: (newest, now),
        }
    }

    /// Moves the edge on to `now` given the tap's `newest` stamp; true while the strip is
    /// still moving (a block landed, or the edge has not caught up with it).
    fn advance(&mut self, newest: u64, now: f64) -> bool {
        if newest < self.newest {
            *self = Self::new(newest, now);
            return true;
        }
        let landed = newest != self.newest;
        if landed {
            self.step = newest - self.newest;
            self.newest = newest;
        }
        let span = now - self.anchor.1;
        if span >= Self::RATE_WINDOW_SECONDS {
            if newest > self.anchor.0 {
                self.rate = ((newest - self.anchor.0) as f64 / span).clamp(8_000.0, 400_000.0);
            }
            self.anchor = (newest, now);
        }
        let lag = (2 * self.step).clamp(1, GLIDE_MAX_LAG_FRAMES) as f64;
        let dt = (now - self.at).max(0.0);
        self.at = now;
        let newest = newest as f64;
        self.shown = (self.shown + dt * self.rate).clamp(newest - lag, newest);
        landed || self.shown < newest
    }
}

/// The right edge to draw `tap` with, as a (fractional) stamp, kept per tap in egui memory;
/// asks for the next frame itself while the strip moves.
fn glide_end(ui: &egui::Ui, tap: &effects::SpectrumTap, newest: u64) -> f64 {
    let id = egui::Id::new(("stamp_glide", tap as *const effects::SpectrumTap as usize));
    let now = ui.input(|i| i.time);
    let (shown, moving) = ui.data_mut(|d| {
        let glide = d.get_temp_mut_or_insert_with(id, || StampGlide::new(newest, now));
        let moving = glide.advance(newest, now);
        (glide.shown, moving)
    });
    if moving {
        keep_moving(ui.ctx(), Pace::Motion);
    }
    shown
}

/// A child of `ui` over `rect` that paints nothing outside it, for a strip drawn wider than
/// its frame.
fn clipped_child(ui: &mut egui::Ui, rect: egui::Rect) -> egui::Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

/// Where `count` columns of `frames_each` frames, the last ending at stamp `last_end`, sit
/// in a `rect` showing `window_frames` frames up to stamp `shown_end`: `rect` widened and
/// shifted, so one pass of `waveform_peaks_ui` draws them at their scrolled x.
fn scrolled_span(
    rect: egui::Rect,
    window_frames: f64,
    shown_end: f64,
    last_end: f64,
    count: usize,
    frames_each: f64,
) -> egui::Rect {
    let per_frame = rect.width() as f64 / window_frames.max(1.0);
    let right = rect.right() as f64 + (last_end - shown_end) * per_frame;
    let left = right - count as f64 * frames_each * per_frame;
    egui::Rect::from_x_y_ranges(left as f32..=right as f32, rect.y_range())
}

/// A plain overlay's input and output as min/max per column, on the tap's absolute frame
/// stamps like [`AmplitudeColumns`]: a column's extremes are the same in every frame it is
/// drawn in, so a steady tone does not flicker as it scrolls.
struct PlainColumns {
    frames: u64,
    /// The stamp just past the newest column's last frame.
    last_end: u64,
    pre: Vec<(f32, f32)>,
    post: Vec<(f32, f32)>,
}

impl PlainColumns {
    /// The span for `waveform_peaks_ui` in `rect` (which shows `window` frames up to `shown_end`).
    fn span(&self, rect: egui::Rect, window: usize, shown_end: f64) -> egui::Rect {
        scrolled_span(
            rect,
            window as f64,
            shown_end,
            self.last_end as f64,
            self.post.len(),
            self.frames as f64,
        )
    }
}

/// [`PlainColumns`] for the newest `window` frames of `slice` (and the glide's slack to the
/// left), about `width` columns.
fn plain_columns(slice: &effects::SpectrumSlice, window: usize, width: usize) -> PlainColumns {
    let frames = amplitude_column_frames(window, width);
    let end = slice.newest_stamp;
    let len = slice.pre.len().min(slice.post.len()) as u64;
    let oldest = end.saturating_sub(len);
    let first = end.saturating_sub(window as u64 + GLIDE_MAX_LAG_FRAMES) / frames;
    let last = end.saturating_sub(1) / frames;
    let extremes = |lane: &[f32], k: u64| {
        // A column older than the history reads as silence; clamped first, nothing underflows.
        let from = (k * frames).clamp(oldest, end);
        let to = ((k + 1) * frames).clamp(from, end);
        lane[(from - oldest) as usize..(to - oldest) as usize]
            .iter()
            .fold((0.0f32, 0.0f32), |(lo, hi), &v| (lo.min(v), hi.max(v)))
    };
    let columns = if end == 0 { 0 } else { last - first + 1 };
    let per_lane = |lane: &[f32]| -> Vec<(f32, f32)> {
        (first..first + columns)
            .map(|k| extremes(lane, k))
            .collect()
    };
    PlainColumns {
        frames,
        last_end: (last + 1) * frames,
        pre: per_lane(&slice.pre),
        post: per_lane(&slice.post),
    }
}

/// The amplitude overlay's columns, binned on absolute frame positions:
/// column `k` covers frames `k * frames .. (k + 1) * frames` (the tap's
/// stamps), so a column's level is the same in every frame it is drawn
/// in and only its x moves as it scrolls. The newest column may still be
/// filling.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AmplitudeColumns {
    /// Frames per column.
    pub(crate) frames: u64,
    /// The first column's index.
    pub(crate) first: u64,
    /// The stamp just past the newest frame: the window's right edge.
    pub(crate) end: u64,
    /// Peak level (dBFS, silence `-inf`) per column: the input `latency`
    /// frames earlier, so it lines up with the output.
    pub(crate) pre_db: Vec<f32>,
    pub(crate) post_db: Vec<f32>,
    /// The plugin's applied gain (dB) at each column's middle.
    pub(crate) gain_db: Option<Vec<f32>>,
    /// The output's momentary LUFS at the newest frame; `None` unless
    /// asked, or until the tap holds the 400 ms and the filter's settling.
    pub(crate) lufs: Option<f32>,
}

/// How far the shown right edge may trail the newest frame ([`StampGlide`]); the columns and
/// buckets reach this much further left, so the left edge has no gap while it trails.
const GLIDE_MAX_LAG_FRAMES: u64 = 2048;

/// The momentary LUFS window and the filter's settling run before it, in
/// frames at `rate`.
fn lufs_frames(rate: u32) -> (u64, u64) {
    let frames = |seconds: f64| (rate as f64 * seconds).round() as u64;
    (frames(0.4), frames(0.05))
}

impl AmplitudeColumns {
    /// Fills `lufs`: the K-weighted momentary loudness of the output's
    /// newest 400 ms, from `slice`, which must be the one these columns
    /// were made from.
    pub(crate) fn add_lufs(&mut self, slice: &effects::SpectrumSlice, rate: u32) {
        let (window, settle) = lufs_frames(rate);
        let (window, needed) = (window as usize, (window + settle) as usize);
        // BS.1770: each channel K-weighted on its own, mean squares summed;
        // a one-channel source counts once.
        let channels: Vec<&[f32]> = match &slice.stereo {
            Some(s) if !s.mono_source => vec![&s.left, &s.right],
            _ => vec![&slice.post],
        };
        self.lufs = None;
        if channels.iter().any(|c| c.len() < needed) {
            return;
        }
        let mut power = 0.0f64;
        for channel in channels {
            let mut weighting = crate::metering::KWeighting::new(rate as f64);
            let tail = &channel[channel.len() - needed..];
            power += tail
                .iter()
                .map(|&sample| (weighting.process(sample) as f64).powi(2))
                .skip(needed - window)
                .sum::<f64>();
        }
        self.lufs = Some(loudness::lufs(power / window as f64) as f32);
    }

    /// Column `i`'s middle frame (the newest column's middle of what it
    /// holds so far), as a stamp.
    fn middle(&self, i: usize) -> f64 {
        let lo = (self.first + i as u64) * self.frames;
        let hi = (lo + self.frames).min(self.end);
        (lo + hi) as f64 / 2.0
    }
}

/// [`AmplitudeColumns`] for the newest `window` frames of `slice`
/// (oldest first, its newest frame just before `slice.newest_stamp`),
/// about `width` columns. Frames the slice doesn't hold are silent.
pub(crate) fn amplitude_columns(
    slice: &effects::SpectrumSlice,
    window: usize,
    latency: usize,
    width: usize,
    gain_trace: Option<&plugin_readouts::GainTrace>,
) -> AmplitudeColumns {
    let frames = amplitude_column_frames(window, width);
    let end = slice.newest_stamp;
    let first = end.saturating_sub(window as u64 + GLIDE_MAX_LAG_FRAMES) / frames;
    let last = end.saturating_sub(1) / frames;
    let len = slice.pre.len().min(slice.post.len()) as u64;
    let oldest = end.saturating_sub(len);
    let peak_db = |lane: &[f32], from: u64, to: u64| {
        let from = from.max(oldest);
        let to = to.min(end);
        let peak = (from..to)
            .map(|at| lane[(at - oldest) as usize].abs())
            .fold(0.0f32, f32::max);
        decibel::gain_to_db(peak)
    };
    let columns = if end == 0 { 0 } else { last - first + 1 };
    let mut pre_db = Vec::with_capacity(columns as usize);
    let mut post_db = Vec::with_capacity(columns as usize);
    for k in first..first + columns {
        let (lo, hi) = (k * frames, (k + 1) * frames);
        post_db.push(peak_db(&slice.post, lo, hi));
        let latency = latency as u64;
        pre_db.push(peak_db(
            &slice.pre,
            lo.saturating_sub(latency),
            hi.saturating_sub(latency),
        ));
    }
    let mut columns = AmplitudeColumns {
        frames,
        first,
        end,
        pre_db,
        post_db,
        gain_db: None,
        lufs: None,
    };
    columns.gain_db = gain_trace.map(|trace| {
        (0..columns.post_db.len())
            .map(|i| gain_at(trace, columns.middle(i) as u64))
            .collect()
    });
    columns
}

/// `values` (dB) clamped to `floor_db`, so silence sits on the floor,
/// then each the mean of itself and its neighbours: a level that doesn't
/// stair-step from column to column.
fn smoothed_db(values: &[f32], floor_db: f32) -> Vec<f32> {
    let clamped: Vec<f32> = values.iter().map(|&db| db.max(floor_db)).collect();
    (0..clamped.len())
        .map(|i| {
            let around = &clamped[i.saturating_sub(1)..(i + 2).min(clamped.len())];
            around.iter().sum::<f32>() / around.len() as f32
        })
        .collect()
}

/// The amplitude overlay's colours: the input's dim fill, the output's
/// grey line and the gain in the accent.
#[derive(Clone, Copy)]
struct AmplitudeColors {
    input: egui::Color32,
    output: egui::Color32,
    gain: egui::Color32,
    /// The LUFS readout's.
    text: egui::Color32,
}

/// The amplitude overlay as an area chart: the input's level one filled
/// area from the bottom, the output's a line over it and the gain a line
/// in the accent (on `gain_floor_db`'s axis), each through the columns' middles at their scrolled
/// x. A filled output would hide the input wherever the makeup lifts the
/// output above it; a line over the fill keeps both readable, the gap
/// between them the gain.
fn amplitude_ui(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    columns: &AmplitudeColumns,
    shown_end: f64,
    window: usize,
    gain_floor_db: f32,
    colors: AmplitudeColors,
) {
    let floor_db = AMPLITUDE_FLOOR_DB;
    let painter = ui.painter().with_clip_rect(rect);
    let x = |i: usize| {
        let back = (shown_end - columns.middle(i)) / window.max(1) as f64;
        rect.right() - (back as f32) * rect.width()
    };
    let points_from = |values: &[f32], from: usize, floor_db: f32| -> Vec<egui::Pos2> {
        smoothed_db(values, floor_db)
            .into_iter()
            .enumerate()
            .map(|(i, db)| egui::pos2(x(from + i), gain_line_y(rect, db, floor_db)))
            .collect()
    };
    let points = |values: &[f32]| points_from(values, 0, floor_db);
    let bottom = gain_line_y(rect, floor_db, floor_db);
    painter.add(egui::Shape::mesh(super::filled_area_mesh(
        &points(&columns.pre_db),
        bottom,
        colors.input,
    )));
    painter.add(egui::Shape::line(
        points(&columns.post_db),
        egui::Stroke::new(1.5_f32, colors.output), // line, not a border: a meter trace
    ));
    if let Some(gain) = &columns.gain_db {
        painter.add(egui::Shape::line(
            points_from(gain, 0, gain_floor_db),
            egui::Stroke::new(1.5_f32, colors.gain), // line, not a border: a meter trace
        ));
    }
    if let Some(latest) = columns.lufs {
        let text = if latest.is_finite() {
            format!("{latest:.1} LUFS")
        } else {
            "-inf LUFS".to_string()
        };
        painter.text(
            rect.left_top() + egui::vec2(4.0, 2.0),
            egui::Align2::LEFT_TOP,
            text,
            egui::FontId::proportional(11.0),
            colors.text,
        );
    }
}

/// Where the overlay's gain line sits for `db` of gain: the top edge at
/// 0 dB, the bottom at `floor_db`, clamped inside the strip. The
/// amplitude overlay puts levels (dBFS) on `AMPLITUDE_FLOOR_DB`'s axis.
pub(crate) fn gain_line_y(rect: egui::Rect, db: f32, floor_db: f32) -> f32 {
    // A silent column's `-inf` divides to `+inf`: the bottom edge.
    let t = (db / floor_db).clamp(0.0, 1.0);
    rect.top() + 1.0 + t * (rect.height() - 2.0)
}

// The sections the Gate, Compressor and Limiter panels share: each
// panel keeps its own panes' contents and order (they diverge in
// features: hysteresis, true peak, LUFS), built from these.

/// The top row's height: the graph and the waveform overlay.
pub(crate) const DYNAMICS_TOP_ROW_HEIGHT: f32 = 150.0;

/// The hover of a Sidechain pane control (`key`); without a source it also says the filters
/// then work on this track's own signal.
pub(crate) fn sidechain_hover(key: &str, has_source: bool) -> String {
    let text = crate::texts::text(key);
    if has_source {
        text.to_owned()
    } else {
        format!("{text} {}", crate::texts::text("dynamics.own_signal"))
    }
}

/// One `KnobSize::M` knob of a dynamics pane for the param `name`,
/// labeled `label`, if the plugin has it; `width_factor` as in
/// `labeled_knob_control_sized`.
pub(crate) fn dynamics_knob(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    salt: usize,
    name: &str,
    label: &str,
    format: KnobFormat,
    width_factor: f32,
) {
    dynamics_knob_sized(
        ui,
        controls,
        salt,
        name,
        label,
        KnobSize::M,
        format,
        width_factor,
    );
}

/// [`dynamics_knob`] at any `size`; returns the knob column's response
/// (for a hover text), `None` if the plugin lacks `name`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dynamics_knob_sized(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    salt: usize,
    name: &str,
    label: &str,
    size: KnobSize,
    format: KnobFormat,
    width_factor: f32,
) -> Option<egui::Response> {
    let ctrl = effects::find_control(controls, name)?;
    Some(labeled_knob_control_sized(
        ui,
        label,
        (salt, name),
        ctrl,
        size,
        format,
        width_factor,
    ))
}

/// Where the graph's live level dot sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LevelDot {
    Off,
    /// On the curve at the detector's level (the Compressor: its gain is
    /// the curve's, smoothed).
    OnCurve,
    /// At the detector's level and the gain the plugin applies now (the
    /// Gate: open or closed is its hold and hysteresis, not the curve).
    AppliedGain,
}

/// What a dynamics panel's transfer-curve graph and meter show.
pub(crate) struct DynamicsGraph<'a> {
    pub(crate) mode: GainMode,
    pub(crate) threshold: &'a effects::EffectControl,
    /// `None` for a fixed ratio the graph can't change (the Limiter's).
    pub(crate) ratio: Option<&'a effects::EffectControl>,
    /// `ratio` holds the Compressor's Amount (0..100 %) rather than a
    /// ratio (`dynamics_core::amount_to_ratio`).
    pub(crate) ratio_is_amount: bool,
    pub(crate) fixed_ratio: f32,
    pub(crate) knee_db: f32,
    pub(crate) size: egui::Vec2,
    pub(crate) db_range: std::ops::RangeInclusive<f32>,
    /// The live level dot, if any.
    pub(crate) level_dot: LevelDot,
    /// The curve's lowest gain (dB, `<= 0`): the Gate's Range.
    pub(crate) gain_floor_db: Option<f32>,
    /// Where an open gate closes, this far under the threshold.
    pub(crate) close_below_db: Option<f32>,
    /// The plugin's automatic makeup, in the graph's lower right corner
    /// (inside the graph, so the top row keeps its measured height).
    pub(crate) show_makeup: bool,
}

/// The level dot's peak hold, and the pass it last advanced in.
#[derive(Clone)]
struct LevelDotState {
    hold: metering::PeakHold,
    pass: Option<u64>,
    held_db: f32,
}

/// The transfer-curve graph: it edits a scratch `GainComputer` rebuilt
/// from the live params each frame and pushes a dragged threshold (and
/// ratio, unless fixed) back.
pub(crate) fn dynamics_graph(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    salt: usize,
    graph: &DynamicsGraph,
) {
    let as_ratio = |v: f32| {
        if graph.ratio_is_amount {
            amount_to_ratio(v / 100.0)
        } else {
            v
        }
    };
    // The curve is drawn from the heard values; a drag moves the set values by what it
    // moved the drawn ones (`rebased`).
    let ratio = graph
        .ratio
        .map_or(graph.fixed_ratio, |r| as_ratio(r.shown_value()));
    let shown_threshold = graph.threshold.shown_value();
    let mut computer = GainComputer::new(graph.mode, shown_threshold, ratio, graph.knee_db);
    let ratio_range = graph
        .ratio
        .map_or(graph.fixed_ratio..=graph.fixed_ratio, |r| {
            as_ratio(r.min())..=as_ratio(r.max())
        });
    let dt = ui.input(|i| i.stable_dt);
    // Peak-hold ballistics, so the dot jumps up with a hit and falls back slowly enough to
    // read.
    // The slot's face and its open editor window draw this graph in one pass and share the
    // state: it advances once per pass, the second drawing reads what the first held. The
    // window is an immediate viewport inside the root's pass, whose own count differs.
    let pass = ui.ctx().cumulative_pass_nr_for(egui::ViewportId::ROOT);
    let level_db = if graph.level_dot != LevelDot::Off {
        slot.readouts.input_level_db().map(|level_db| {
            ui.memory_mut(|m| {
                let state =
                    m.data
                        .get_temp_mut_or_insert_with(egui::Id::new((salt, "level_dot")), || {
                            LevelDotState {
                                hold: metering::PeakHold::new(
                                    LEVEL_DOT_HOLD_SECONDS,
                                    LEVEL_DOT_DECAY_DB_PER_SECOND,
                                ),
                                pass: None,
                                held_db: level_db,
                            }
                        });
                if state.pass != Some(pass) {
                    state.pass = Some(pass);
                    state.held_db = state.hold.update(level_db, dt);
                }
                state.held_db
            })
        })
    } else {
        None
    };
    let (changed, graph_rect) = transfer_curve_graph(
        ui,
        // Per view: the box and an open editor window each keep their own grabbed handle.
        egui::Id::new((salt, "graph")).with(ui.id()),
        graph.size,
        &mut computer,
        graph.db_range.clone(),
        graph.threshold.min()..=graph.threshold.max(),
        ratio_range,
        CurveMarks {
            level: level_db.map(|db| {
                let applied = (graph.level_dot == LevelDot::AppliedGain)
                    .then(|| slot.readouts.gain_reduction_db().unwrap_or(0.0));
                (db, applied)
            }),
            gain_floor_db: graph.gain_floor_db,
            close_below_db: graph.close_below_db,
        },
    );
    if graph.show_makeup {
        let makeup_db = slot.readouts.makeup_db().unwrap_or(0.0);
        ui.painter().text(
            graph_rect.right_bottom() - egui::vec2(4.0, 3.0),
            egui::Align2::RIGHT_BOTTOM,
            makeup_readout_text(makeup_db),
            egui::FontId::proportional(DYNAMICS_READOUT_FONT_SIZE),
            ui.visuals().strong_text_color(),
        );
    }
    if changed {
        let threshold = graph
            .threshold
            .rebased(shown_threshold, computer.threshold_db);
        // not the primitive: one drag on the graph moves two params, each rebased on its own
        parameters::apply_user_edit(graph.threshold, threshold);
        if let Some(ratio) = graph.ratio {
            let value = if graph.ratio_is_amount {
                ratio_to_amount(computer.ratio) * 100.0
            } else {
                computer.ratio
            };
            let shown = ratio.shown_value();
            // not the primitive: the graph's second param
            parameters::apply_user_edit(ratio, ratio.rebased(shown, value));
        }
    }
}

/// A dynamics panel's top row: the graph, then `extra`, then the waveform overlay read as
/// `overlay` says, filling the rest. No gain-reduction meter: every panel's overlay shows
/// what the plugin does (Bram).
pub(crate) fn dynamics_top_row_with(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    salt: usize,
    graph: Option<DynamicsGraph>,
    overlay: WaveformOverlay,
    extra: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        if let Some(graph) = &graph {
            dynamics_graph(ui, slot, salt, graph);
        }
        extra(ui);
        if let Some(tap) = &slot.spectrum_tap {
            ui.vertical(|ui| {
                dynamics_waveform_overlay_ui(ui, DYNAMICS_TOP_ROW_HEIGHT, slot, tap, overlay);
            });
        }
    });
}

// A scrolling scope: about two seconds of what a plugin heard and what it
// made, with its own applied gain drawn over them.

/// Frames each scope bucket covers; fixed in frames (not time) so the
/// buckets stay aligned to the tap's frame stamps and to the gain trace.
pub(crate) const SCROLL_SCOPE_BUCKET_FRAMES: u64 = 256;
/// Buckets the scope keeps: 384 x 256 frames is 2.05 s at 48 kHz.
pub(crate) const SCROLL_SCOPE_BUCKETS: usize = 384;
/// Buckets the history keeps: the scope's, and the glide's slack to the left.
const SCROLL_SCOPE_KEPT_BUCKETS: usize =
    SCROLL_SCOPE_BUCKETS + (GLIDE_MAX_LAG_FRAMES / SCROLL_SCOPE_BUCKET_FRAMES) as usize + 2;
/// The gain line's scale: +-15 dB spans the strip's half height, 0 dB is
/// the middle.
pub(crate) const SCROLL_SCOPE_GAIN_RANGE_DB: f32 = 15.0;
/// How far past the newest trace entry a bucket still takes its gain.
const SCROLL_SCOPE_HOLD_FRAMES: u64 = 4096;

/// The GUI-side history behind [`dynamics_scroll_scope`]: per-bucket
/// min/max of the tap's pre and post audio, filled each frame from
/// `SpectrumTap::read_since`. Buckets are aligned to absolute frames
/// (bucket `b` holds frames `b * 256 ..`), the newest still filling.
#[derive(Default)]
pub(crate) struct ScrollScopeState {
    /// The newest tap stamp already accumulated.
    last_stamp: u64,
    /// Index of the newest bucket in `pre`/`post`; meaningful when they
    /// are not empty.
    newest_bucket: u64,
    pre: std::collections::VecDeque<(f32, f32)>,
    post: std::collections::VecDeque<(f32, f32)>,
    /// The right edge to draw (a stamp, see [`glide_end`]); `None` draws the newest bucket's end.
    shown_end: Option<f64>,
}

impl ScrollScopeState {
    /// The stamp to hand `SpectrumTap::read_since`.
    pub(crate) fn last_stamp(&self) -> u64 {
        self.last_stamp
    }

    /// Folds `slice` (the tap's frames after `last_stamp`) in. A hole
    /// between what is held and what arrived (the tap's ring lapped, or
    /// the tap restarted) starts the history afresh rather than joining
    /// two stretches of audio.
    pub(crate) fn advance(&mut self, slice: &effects::SpectrumSlice) {
        let len = slice.post.len().min(slice.pre.len());
        let newest = slice.newest_stamp;
        if newest < self.last_stamp {
            self.clear();
        }
        if len == 0 {
            return;
        }
        let first_stamp = newest + 1 - len as u64;
        if first_stamp > self.last_stamp + 1 {
            self.clear();
        }
        for j in 0..len {
            // Stamp `s` is the `s`th frame handed over: frame index `s - 1`.
            let bucket = (first_stamp + j as u64 - 1) / SCROLL_SCOPE_BUCKET_FRAMES;
            if self.pre.is_empty() || bucket != self.newest_bucket {
                self.pre.push_back((0.0, 0.0));
                self.post.push_back((0.0, 0.0));
                self.newest_bucket = bucket;
                while self.pre.len() > SCROLL_SCOPE_KEPT_BUCKETS {
                    self.pre.pop_front();
                    self.post.pop_front();
                }
            }
            for (peaks, v) in [
                (&mut self.pre, slice.pre[j]),
                (&mut self.post, slice.post[j]),
            ] {
                if let Some(back) = peaks.back_mut() {
                    back.0 = back.0.min(v);
                    back.1 = back.1.max(v);
                }
            }
        }
        self.last_stamp = newest;
    }

    fn clear(&mut self) {
        self.pre.clear();
        self.post.clear();
        self.last_stamp = 0;
    }

    /// The end of the newest bucket, in frames: the right edge of the
    /// scope; `None` before any audio.
    fn right_edge_frames(&self) -> Option<u64> {
        (!self.pre.is_empty()).then(|| (self.newest_bucket + 1) * SCROLL_SCOPE_BUCKET_FRAMES)
    }

    /// `peaks` as exactly [`SCROLL_SCOPE_KEPT_BUCKETS`] pairs, the missing
    /// older ones silent, so the newest always sits at the right edge.
    fn padded(peaks: &std::collections::VecDeque<(f32, f32)>) -> Vec<(f32, f32)> {
        let missing = SCROLL_SCOPE_KEPT_BUCKETS.saturating_sub(peaks.len());
        std::iter::repeat_n((0.0, 0.0), missing)
            .chain(peaks.iter().copied())
            .collect()
    }
}

/// The applied gain in dB for each of `buckets` equal slices of the
/// `window_frames` ending at `end_frames`: each slice takes the gain of
/// the block that was running at its middle (a trace entry's stamp is
/// the end of its block). 0 dB where the trace has nothing, so an idle
/// plugin draws a flat line.
pub(crate) fn scope_line_to(
    trace: &plugin_readouts::GainTrace,
    end_frames: u64,
    window_frames: u64,
    buckets: usize,
) -> Vec<f32> {
    let start = end_frames.saturating_sub(window_frames);
    let span = end_frames - start;
    (0..buckets)
        .map(|b| {
            gain_at(
                trace,
                start + (2 * b as u64 + 1) * span / (2 * buckets as u64),
            )
        })
        .collect()
}

/// The plugin's applied gain (dB) at frame stamp `at`, from its trace.
fn gain_at(trace: &plugin_readouts::GainTrace, at: u64) -> f32 {
    let entries = &trace.entries;
    let next = entries.partition_point(|&(stamp, _)| stamp < at);
    match (entries.first(), entries.get(next)) {
        // Before the oldest block there is nothing to say, unless the
        // ring is full: then older blocks were only overwritten, and
        // the oldest value is the best known one.
        (Some(&(first, db)), _) if at <= first => {
            if entries.len() >= plugin_readouts::GAIN_TRACE_BLOCKS {
                db
            } else {
                0.0
            }
        }
        (_, Some(&(_, db))) => db,
        // Just past the newest block (the trace snapshot is a frame older
        // than the tap): its gain still holds. Far past it the plugin
        // stopped reporting (transport stopped), so no stale bump.
        (_, None) => entries
            .last()
            .filter(|&&(stamp, _)| at - stamp <= SCROLL_SCOPE_HOLD_FRAMES)
            .map_or(0.0, |&(_, db)| db),
    }
}

/// [`scope_line_to`] for the window ending at the trace's newest block.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn scope_line(
    trace: &plugin_readouts::GainTrace,
    window_frames: u64,
    buckets: usize,
) -> Vec<f32> {
    scope_line_to(
        trace,
        trace.newest_frames().unwrap_or(0),
        window_frames,
        buckets,
    )
}

/// The scrolling scope strip `height` high across the available width:
/// the audio `tap` heard as a faint fill, what it produced in the accent,
/// and `gain_trace` (the plugin's own applied gain, +-15 dB, 0 dB in the
/// middle) as a step line in the panel's accent. `state` is the caller's history, kept between
/// frames (`with_scroll_scope_state`).
pub(crate) fn dynamics_scroll_scope(
    ui: &mut egui::Ui,
    height: f32,
    tap: &effects::SpectrumTap,
    gain_trace: &plugin_readouts::GainTrace,
    state: &mut ScrollScopeState,
) {
    let slice = tap.read_since(state.last_stamp(), effects::SPECTRUM_RING_CAPACITY);
    state.advance(&slice);
    state.shown_end = Some(glide_end(ui, tap, state.last_stamp()));
    draw_scroll_scope(ui, height, gain_trace, state);
}

/// The drawing half of [`dynamics_scroll_scope`], over a given history
/// (also what a panel without a tap draws: the empty frame).
pub(crate) fn draw_scroll_scope(
    ui: &mut egui::Ui,
    height: f32,
    gain_trace: &plugin_readouts::GainTrace,
    state: &ScrollScopeState,
) {
    let rect = waveform_frame_ui(ui, ui.available_width(), height).rect;
    let Some(right_edge) = state.right_edge_frames() else {
        return;
    };
    let visuals = ui.visuals();
    let accent = visuals.selection.bg_fill;
    let weak = visuals.weak_text_color();
    let faint = name_color::lighten_toward_white(visuals.panel_fill, 0.2);
    // The output in the plain grey every other plugin waveform uses (the
    // dynamics scope's, the Sampler's), not the accent; the gain line, in
    // the panel's accent, is the one highlight.
    let output = visuals.widgets.noninteractive.fg_stroke.color;
    let window_frames = (SCROLL_SCOPE_BUCKETS as u64 * SCROLL_SCOPE_BUCKET_FRAMES) as f64;
    let shown_end = state
        .shown_end
        .map_or(right_edge as f64, |s| s.min(right_edge as f64));
    // The history reaches a little left of the frame, and the newest bucket past the shown edge.
    let span = scrolled_span(
        rect,
        window_frames,
        shown_end,
        right_edge as f64,
        SCROLL_SCOPE_KEPT_BUCKETS,
        SCROLL_SCOPE_BUCKET_FRAMES as f64,
    );
    let mut inner = clipped_child(ui, rect);
    waveform_peaks_ui(
        &mut inner,
        span,
        &ScrollScopeState::padded(&state.pre),
        faint,
    );
    waveform_peaks_ui(
        &mut inner,
        span,
        &ScrollScopeState::padded(&state.post),
        output,
    );

    let mid_y = rect.center().y;
    ui.painter().hline(
        rect.x_range(),
        mid_y,
        egui::Stroke::new(1.0_f32, weak.gamma_multiply(0.3)),
    );
    let line = scope_line_to(
        gain_trace,
        right_edge,
        SCROLL_SCOPE_KEPT_BUCKETS as u64 * SCROLL_SCOPE_BUCKET_FRAMES,
        SCROLL_SCOPE_KEPT_BUCKETS,
    );
    let half_h = rect.height() * 0.5 - 1.0;
    let points: Vec<egui::Pos2> = scope_step_points(&line)
        .into_iter()
        .map(|(x, db)| {
            // not a waveform height: the gain trace's dB axis
            let y = mid_y - (db / SCROLL_SCOPE_GAIN_RANGE_DB).clamp(-1.0, 1.0) * half_h;
            egui::pos2(span.left() + x * span.width(), y)
        })
        .collect();
    // After the peaks, so the waveforms never hide it. The accent is the
    // knob arcs' colour inside the panel's `plugin_visuals` scope.
    inner.painter().add(egui::Shape::line(
        points,
        egui::Stroke::new(1.5_f32, accent), // line, not a border: the curve
    ));
}

/// `line` (one value per bucket) as a step plot: `(x, value)` with x in 0..1,
/// each bucket a flat run over its own width. The gain is constant within a
/// block, so joining bucket middles would draw ramps that never happened.
fn scope_step_points(line: &[f32]) -> Vec<(f32, f32)> {
    let n = line.len() as f32;
    line.iter()
        .enumerate()
        .flat_map(|(i, &db)| [(i as f32 / n, db), ((i + 1) as f32 / n, db)])
        .collect()
}

/// Runs `draw` with the scope history kept in egui memory under `id`
/// (shared behind an `Arc` because memory hands values out by clone).
pub(crate) fn with_scroll_scope_state<R>(
    ui: &mut egui::Ui,
    id: egui::Id,
    draw: impl FnOnce(&mut egui::Ui, &mut ScrollScopeState) -> R,
) -> R {
    use crate::lock::LockIgnorePoison;
    let state = ui.memory_mut(|m| {
        m.data
            .get_temp_mut_or_insert_with(id, || {
                Arc::new(std::sync::Mutex::new(ScrollScopeState::default()))
            })
            .clone()
    });
    let mut state = state.lock_ignore_poison();
    draw(ui, &mut state)
}

/// A dynamics panel's measured size, once: `draw` draws the panel and
/// returns its lower row's size (`draw_panel`'s own return); the top row
/// is `top_row_width` wide at least and `DYNAMICS_TOP_ROW_HEIGHT` tall.
pub(crate) fn measure_dynamics_panel(
    cell: &crate::ui::panel_probe::PerScale<egui::Vec2>,
    top_row_width: f32,
    draw: impl FnOnce(&mut egui::Ui) -> egui::Vec2,
) -> egui::Vec2 {
    cell.measure(|ui| {
        let size = draw(ui);
        egui::vec2(
            size.x.max(top_row_width),
            size.y + DYNAMICS_TOP_ROW_HEIGHT + PANEL_ROW_GAP,
        )
    })
}

#[cfg(test)]
mod scroll_scope_tests {
    use super::*;
    use crate::plugin_readouts::{GainTrace, PluginReadouts};

    #[test]
    fn the_scope_line_is_flat_for_an_empty_trace_and_bumps_for_a_boost() {
        let flat = scope_line(&GainTrace::default(), 48_000, 100);
        assert_eq!(flat, vec![0.0; 100]);

        // 512-frame blocks over one second, +9 dB between 0.4 s and 0.5 s.
        let readouts = PluginReadouts::default();
        for block in 1..=100u64 {
            let end = block * 512;
            let boosted = (19_200..24_000).contains(&(end - 256));
            readouts.push_gain(end, if boosted { 9.0 } else { 0.0 });
        }
        let trace = readouts.gain_trace();
        let newest = trace.newest_frames().unwrap();
        let line = scope_line(&trace, 48_000, 96);
        assert_eq!(line.len(), 96);
        let peak = line.iter().copied().fold(f32::MIN, f32::max);
        assert!((peak - 9.0).abs() < 0.01, "{peak}");
        // The bump sits where its frames are: bucket = (frame - start) / 500.
        let start = newest - 48_000;
        let at = ((21_600 - start) / 500) as usize;
        assert!(line[at] > 8.9, "{:?}", &line[at - 2..at + 3]);
        assert_eq!(line[0], 0.0);
        assert_eq!(*line.last().unwrap(), 0.0);
        assert!(line.iter().filter(|&&db| db > 1.0).count() < 16);
    }

    #[test]
    fn the_step_plot_holds_each_bucket_flat_across_its_width() {
        let pts = scope_step_points(&[0.0, 9.0, 0.0, 0.0]);
        assert_eq!(pts.len(), 8);
        assert_eq!(pts[2], (0.25, 9.0));
        assert_eq!(pts[3], (0.5, 9.0));
        assert_eq!(pts[0].0, 0.0);
        assert_eq!(pts[7].0, 1.0);
        assert!(scope_step_points(&[]).is_empty());
    }

    #[test]
    fn the_scope_line_does_not_hold_a_stale_gain_after_the_plugin_stops_reporting() {
        let readouts = PluginReadouts::default();
        readouts.push_gain(512, 9.0);
        let trace = readouts.gain_trace();
        // Just past the entry its gain holds; long after it the plugin stopped
        // reporting, so the line is flat.
        assert_eq!(scope_line_to(&trace, 2000, 1000, 4), vec![9.0; 4]);
        assert_eq!(scope_line_to(&trace, 100_000, 1000, 4), vec![0.0; 4]);
        // A window ending before the oldest entry is flat too.
        let early = scope_line_to(&trace, 400, 400, 4);
        assert_eq!(early, vec![0.0; 4]);
    }

    #[test]
    fn the_trace_covers_the_whole_scope_window_at_small_blocks() {
        // 256-frame blocks for 3 s at 48 kHz, +6 dB throughout: the ring holds
        // far more than the 2.05 s window, so no bucket falls back to 0.
        let readouts = PluginReadouts::default();
        for block in 1..=(3 * 48_000 / 256) as u64 {
            readouts.push_gain(block * 256, 6.0);
        }
        let trace = readouts.gain_trace();
        let line = scope_line(
            &trace,
            SCROLL_SCOPE_BUCKETS as u64 * SCROLL_SCOPE_BUCKET_FRAMES,
            SCROLL_SCOPE_BUCKETS,
        );
        assert!(line.iter().all(|&db| db == 6.0), "{:?}", &line[..8]);
    }

    fn slice(newest: u64, len: usize, pre: f32, post: f32) -> effects::SpectrumSlice {
        effects::SpectrumSlice {
            pre: vec![pre; len],
            post: vec![post; len],
            sidechain: vec![0.0; len],
            stereo: None,
            newest_stamp: newest,
        }
    }

    #[test]
    fn peaks_fill_aligned_buckets_and_a_gap_starts_afresh() {
        let mut state = ScrollScopeState::default();
        state.advance(&slice(300, 300, 0.5, 0.25));
        // Frames 0..255 are bucket 0, 256..299 bucket 1.
        assert_eq!(state.post.len(), 2);
        assert_eq!(state.post[0], (0.0, 0.25));
        assert_eq!(state.pre[1], (0.0, 0.5));
        assert_eq!(state.last_stamp(), 300);
        // The next block continues bucket 1.
        state.advance(&slice(400, 100, 0.5, 0.75));
        assert_eq!(state.post.len(), 2);
        assert_eq!(state.post[1], (0.0, 0.75));
        // 1000 frames went missing: only the new audio remains.
        state.advance(&slice(1500, 100, 0.1, 0.1));
        assert_eq!(state.post.len(), 1);
        assert_eq!(state.post[0], (0.0, 0.1));
    }

    #[test]
    fn the_history_never_outgrows_its_window() {
        let mut state = ScrollScopeState::default();
        let mut stamp = 0;
        for _ in 0..200 {
            stamp += 4096;
            state.advance(&slice(stamp, 4096, 0.1, 0.1));
        }
        assert_eq!(state.post.len(), SCROLL_SCOPE_KEPT_BUCKETS);
        assert_eq!(
            ScrollScopeState::padded(&state.pre).len(),
            SCROLL_SCOPE_KEPT_BUCKETS
        );
    }
}

#[cfg(test)]
mod overlay_tests {
    use super::*;
    /// A tap's slice: `pre` a falling-and-rising test signal, `post` the
    /// same `latency` frames later (a plugin passing it 1:1).
    fn delayed_pass(len: usize, latency: usize) -> effects::SpectrumSlice {
        let pre: Vec<f32> = (0..len)
            .map(|i| (i as f32 * 0.013).sin() * (i as f32 * 0.0007).cos())
            .collect();
        let post = (0..len)
            .map(|i| if i >= latency { pre[i - latency] } else { 0.0 })
            .collect();
        effects::SpectrumSlice {
            pre,
            post,
            sidechain: Vec::new(),
            stereo: None,
            newest_stamp: len as u64,
        }
    }

    /// Delayed by the latency, a 1:1 plugin's input column is its output
    /// column, bucket for bucket; not delayed, they drift apart.
    #[test]
    fn with_the_latency_the_input_and_output_columns_coincide() {
        let (window, latency) = (3 * DYNAMICS_WAVEFORM_WINDOW_SAMPLES, 480);
        let slice = delayed_pass(window + latency, latency);
        let aligned = overlay_columns(&slice, window, latency, 300, None);
        assert_eq!(aligned.pre, aligned.post);
        assert!(aligned.gain.is_none());
        let unaligned = overlay_columns(&slice, window, 0, 300, None);
        assert_ne!(unaligned.pre, unaligned.post);
    }

    /// Fewer frames than the window: the older end is silent, the newest
    /// frames sit at the right.
    #[test]
    fn a_short_history_is_silent_at_the_left() {
        let slice = delayed_pass(1000, 0);
        let pre = overlay_columns(&slice, 4000, 0, 4, None).pre;
        assert_eq!(pre[0], (0.0, 0.0));
        assert_ne!(pre[3], (0.0, 0.0));
    }

    #[test]
    fn the_gain_line_runs_from_0_db_at_the_top_to_the_floor_at_the_bottom() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 102.0));
        assert_eq!(gain_line_y(rect, 0.0, -24.0), 21.0);
        assert_eq!(gain_line_y(rect, -12.0, -24.0), 71.0);
        assert_eq!(gain_line_y(rect, -24.0, -24.0), 121.0);
        assert_eq!(gain_line_y(rect, -40.0, -24.0), 121.0, "clamped");
        assert_eq!(gain_line_y(rect, 3.0, -24.0), 21.0, "clamped");
    }

    /// A slot reducing a steady 12 dB: the overlay draws its gain as a
    /// line in the accent, halfway down a 0..-24 dB strip, across it.
    #[test]
    fn the_gain_is_drawn_in_the_accent_at_its_height() {
        let tap = effects::SpectrumTap::new(effects::TapLayout::Mono);
        let slot = effects::EffectSlot::new(
            "Compressor".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(effects::NoopEffect),
            Some(tap.clone()),
        );
        let block = vec![0.5f32; 2 * 256];
        for _ in 0..40 {
            tap.capture_pre(&block, 2);
            tap.push_post(&block, 2);
            slot.readouts.push_gain(tap.frames_pushed(), -12.0);
        }
        let overlay = WaveformOverlay {
            window_samples: 8192,
            align_to_latency: true,
            gain_floor_db: Some(-24.0),
            amplitude: false,
            lufs_rate: None,
        };
        let height = 120.0;
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.set_width(300.0);
                dynamics_waveform_overlay_ui(ui, height, &slot, &tap, overlay);
            });
        });
        let accent = ctx.global_style().visuals.selection.bg_fill;
        let mut frame = None;
        let mut lines = Vec::new();
        for clipped in &out.shapes {
            match &clipped.shape {
                egui::Shape::Rect(r) if r.rect.height() == height => frame = Some(r.rect),
                egui::Shape::Path(p)
                    if p.stroke.color == egui::epaint::ColorMode::Solid(accent) =>
                {
                    lines.push(p.points.clone())
                }
                _ => {}
            }
        }
        let frame = frame.expect("the overlay's frame");
        assert_eq!(lines.len(), 1, "one gain line");
        let want = gain_line_y(frame, -12.0, -24.0);
        // The newest blocks (the right part) all reduce by 12 dB.
        let right: Vec<&egui::Pos2> = lines[0].iter().filter(|p| p.x > frame.center().x).collect();
        assert!(!right.is_empty());
        assert!(right.iter().all(|p| (p.y - want).abs() < 0.01), "{right:?}");
    }

    #[test]
    fn the_plain_overlay_draws_no_gain() {
        let plain = WaveformOverlay {
            window_samples: 8192,
            align_to_latency: false,
            gain_floor_db: None,
            amplitude: false,
            lufs_rate: None,
        };
        assert_eq!(WaveformOverlay::PLAIN, plain);
    }

    /// The Compressor's overlay, on a tapped slot: amplitude on a 0..-48 dB
    /// axis shared with the gain.
    const AMPLITUDE: WaveformOverlay = WaveformOverlay {
        window_samples: 8192,
        align_to_latency: true,
        gain_floor_db: Some(-48.0),
        amplitude: true,
        lufs_rate: None,
    };

    /// What the overlay drew: its frame, the input fill's top edge (one
    /// point per column, from its one mesh), how many meshes and
    /// input-coloured rects it painted, the output line's points and the
    /// gain line's.
    struct Drawn {
        frame: egui::Rect,
        input_tops: Vec<egui::Pos2>,
        meshes: usize,
        input_rects: usize,
        output: Vec<egui::Pos2>,
        gain: Vec<egui::Pos2>,
    }

    /// A 1 kHz sine at `input_db` dBFS into a tapped slot, `gain_db` out
    /// of it (and in its gain trace), drawn by `overlay` 300 px wide.
    fn draw_sine(
        overlay: WaveformOverlay,
        input_db: f32,
        gain_db: f32,
    ) -> (Drawn, Vec<egui::Shape>) {
        let tap = effects::SpectrumTap::new(effects::TapLayout::Mono);
        let slot = effects::EffectSlot::new(
            "Compressor".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(effects::NoopEffect),
            Some(tap.clone()),
        );
        let amp = 10f32.powf(input_db / 20.0);
        let out_amp = amp * 10f32.powf(gain_db / 20.0);
        let mut phase = 0usize;
        for _ in 0..40 {
            let (mut pre, mut post) = (Vec::new(), Vec::new());
            for _ in 0..256 {
                let s = (std::f32::consts::TAU * 1000.0 * phase as f32 / 48_000.0).sin();
                phase += 1;
                pre.extend([amp * s; 2]);
                post.extend([out_amp * s; 2]);
            }
            tap.capture_pre(&pre, 2);
            tap.push_post(&post, 2);
            slot.readouts.push_gain(tap.frames_pushed(), gain_db);
            // Drained as the GUI would, so the transfer ring never fills.
            tap.read_since(0, 0);
        }
        let ctx = crate::fonts::context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(316.0, 200.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                dynamics_waveform_overlay_ui(ui, 120.0, &slot, &tap, overlay);
            });
        });
        let visuals = ctx.global_style().visuals.clone();
        let input_color = name_color::lighten_toward_white(visuals.panel_fill, 0.2);
        let output_color = visuals.widgets.noninteractive.fg_stroke.color;
        let accent = visuals.selection.bg_fill;
        let mut drawn = Drawn {
            frame: egui::Rect::NOTHING,
            input_tops: Vec::new(),
            meshes: 0,
            input_rects: 0,
            output: Vec::new(),
            gain: Vec::new(),
        };
        let shapes: Vec<egui::Shape> = out.shapes.into_iter().map(|c| c.shape).collect();
        for shape in &shapes {
            match shape {
                egui::Shape::Rect(r) if r.rect.height() == 120.0 => drawn.frame = r.rect,
                egui::Shape::Rect(r) if r.fill == input_color => drawn.input_rects += 1,
                egui::Shape::Mesh(m) => {
                    drawn.meshes += 1;
                    // Each quad's first vertex is its top left; the last
                    // quad's second its top right.
                    let quads: Vec<_> = m.vertices.chunks(4).collect();
                    drawn.input_tops = quads.iter().map(|q| q[0].pos).collect();
                    if let Some(q) = quads.last() {
                        drawn.input_tops.push(q[1].pos);
                    }
                }
                egui::Shape::Path(p)
                    if p.stroke.color == egui::epaint::ColorMode::Solid(output_color) =>
                {
                    drawn.output = p.points.clone()
                }
                egui::Shape::Path(p)
                    if p.stroke.color == egui::epaint::ColorMode::Solid(accent) =>
                {
                    drawn.gain = p.points.clone()
                }
                _ => {}
            }
        }
        (drawn, shapes)
    }

    /// The newest half of a line's points (the history fills the right).
    fn right_half(points: &[egui::Pos2], frame: egui::Rect) -> Vec<f32> {
        points
            .iter()
            .filter(|p| p.x > frame.center().x)
            .map(|p| p.y)
            .collect()
    }

    /// A steady -12 dBFS sine: the input fill's top and the output line
    /// run flat at the -12 dB height, the input one mesh and no
    /// per-column rectangles.
    #[test]
    fn a_steady_minus_12_dbfs_sine_draws_both_levels_at_the_minus_12_db_height() {
        let (d, _) = draw_sine(AMPLITUDE, -12.0, 0.0);
        assert_eq!(d.meshes, 1, "one filled area for the input");
        assert_eq!(d.input_rects, 0, "no per-column rectangles");
        let want = gain_line_y(d.frame, -12.0, -48.0);
        let output = right_half(&d.output, d.frame);
        assert!(!output.is_empty());
        assert!(
            output.iter().all(|y| (y - want).abs() < 0.5),
            "{output:?} vs {want}"
        );
        let input = right_half(&d.input_tops, d.frame);
        assert!(input.len() > 100, "{} input points", input.len());
        assert!(
            input.iter().all(|y| (y - want).abs() < 0.5),
            "{input:?} vs {want}"
        );
    }

    /// At 1:1 (Amount 0) the output line runs along the input's top edge,
    /// point for point.
    #[test]
    fn at_1_to_1_the_input_and_output_levels_coincide() {
        let (d, _) = draw_sine(AMPLITUDE, -20.0, 0.0);
        assert_eq!(d.input_tops.len(), d.output.len());
        assert!(d.output.len() >= 300, "{}", d.output.len());
        for (top, out) in d.input_tops.iter().zip(&d.output) {
            assert!((top.x - out.x).abs() < 1e-3 && (top.y - out.y).abs() < 1e-3);
        }
    }

    /// A 12 dB reduction: the gain line sits as far below the top as the
    /// output sits below the input, one dB axis for both.
    #[test]
    fn the_gain_line_sits_as_far_down_as_the_level_drops() {
        let (d, _) = draw_sine(AMPLITUDE, -6.0, -12.0);
        let input = *right_half(&d.input_tops, d.frame).last().unwrap();
        let output = *right_half(&d.output, d.frame).last().unwrap();
        let gain = *right_half(&d.gain, d.frame).last().unwrap();
        let top = gain_line_y(d.frame, 0.0, -48.0);
        assert!(
            ((gain - top) - (output - input)).abs() < 0.5,
            "{gain} {output} {input}"
        );
        assert!((gain - gain_line_y(d.frame, -12.0, -48.0)).abs() < 0.01);
    }

    /// The same absolute frames give a column the same level whatever the
    /// scroll: read again 37 frames later (not a column's multiple), every
    /// complete column both reads hold is unchanged.
    #[test]
    fn a_columns_level_does_not_change_as_it_scrolls() {
        let (window, latency, width) = (6 * DYNAMICS_WAVEFORM_WINDOW_SAMPLES, 480, 300);
        let total = window + latency + 2000;
        let signal = delayed_pass(total, latency);
        let read = |end: usize| effects::SpectrumSlice {
            pre: signal.pre[..end].to_vec(),
            post: signal.post[..end].to_vec(),
            sidechain: Vec::new(),
            stereo: None,
            newest_stamp: end as u64,
        };
        let a = amplitude_columns(&read(total - 100), window, latency, width, None);
        let b = amplitude_columns(&read(total - 63), window, latency, width, None);
        assert_eq!(a.frames, b.frames);
        assert_ne!(a.end % a.frames, b.end % b.frames, "a different scroll");
        // Each read's newest column may still be filling.
        let complete = |c: &AmplitudeColumns| c.first..c.first + c.post_db.len() as u64 - 1;
        let shared: Vec<u64> = complete(&a).filter(|k| complete(&b).contains(k)).collect();
        assert!(shared.len() > 200, "{}", shared.len());
        for k in shared {
            let (i, j) = ((k - a.first) as usize, (k - b.first) as usize);
            assert_eq!(a.post_db[i], b.post_db[j], "column {k}");
            assert_eq!(a.pre_db[i], b.pre_db[j], "column {k}");
        }
    }

    /// The Gate's overlay still draws waveforms: bars that cross the
    /// middle, no level line and no gain.
    #[test]
    fn the_gates_overlay_still_draws_waveforms() {
        let (d, shapes) = draw_sine(WaveformOverlay::PLAIN, -12.0, 0.0);
        assert!(d.gain.is_empty() && d.output.is_empty());
        let mid = d.frame.center().y;
        let bars = shapes
            .iter()
            .filter(|s| matches!(s, egui::Shape::Rect(r) if r.rect.top() < mid && r.rect.bottom() > mid && r.rect.height() < 120.0))
            .count();
        assert!(bars >= 600, "{bars} bars: input and output, one per column");
    }
}

#[cfg(test)]
mod smooth_tests {
    use super::*;

    /// Pushes `blocks` more blocks of the continuing sine; `phase` counts frames so far.
    fn push_blocks(tap: &effects::SpectrumTap, phase: &mut usize, blocks: usize, block: usize) {
        for _ in 0..blocks {
            let mut samples = Vec::new();
            for _ in 0..block {
                let s = 0.8 * (std::f32::consts::TAU * 1000.0 * *phase as f32 / 48_000.0).sin();
                *phase += 1;
                samples.extend([s; 2]);
            }
            tap.capture_pre(&samples, 2);
            tap.push_post(&samples, 2);
            tap.read_since(0, 0);
        }
    }

    /// Runs the audio at 48 kHz in `block`-frame blocks against 60 Hz frames for `seconds`,
    /// calling `each(frame_time, newest_stamp)` per frame, the stamp as the GUI sees it.
    fn run_blocks_against_frames(block: u64, seconds: f64, mut each: impl FnMut(f64, u64)) {
        let (block_secs, frame_secs) = (block as f64 / 48_000.0, 1.0 / 60.0);
        let (mut landed, mut t) = (0u64, 0.0);
        while t < seconds {
            landed = landed.max((t / block_secs) as u64);
            each(t, landed * block);
            t += frame_secs;
        }
    }

    #[test]
    fn the_display_end_glides_monotonically_and_never_passes_the_newest_stamp() {
        for block in [256, 512, 1024] {
            let mut glide = StampGlide::new(0, 0.0);
            let mut shown = Vec::new();
            run_blocks_against_frames(block, 3.0, |t, newest| {
                glide.advance(newest, t);
                assert!(
                    glide.shown <= newest as f64,
                    "block {block}: ahead of the audio"
                );
                assert!(glide.shown >= newest as f64 - GLIDE_MAX_LAG_FRAMES as f64);
                shown.push(glide.shown);
            });
            assert!(
                shown.windows(2).all(|w| w[1] >= w[0]),
                "block {block}: went back"
            );
            // One frame at 48 kHz is 800 audio frames; once running, no frame moves the
            // edge by much less or more (the unsmoothed picture moved 0, one or two blocks).
            let moves: Vec<f64> = shown.windows(2).skip(60).map(|w| w[1] - w[0]).collect();
            let (least, most) = moves
                .iter()
                .fold((f64::MAX, 0.0f64), |(lo, hi), &m| (lo.min(m), hi.max(m)));
            assert!(
                least > 400.0 && most < 1200.0,
                "block {block}: {least}..{most}"
            );
        }
    }

    #[test]
    fn a_scope_moves_less_than_one_column_between_frames_across_a_block_arrival() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 100.0));
        let window = (SCROLL_SCOPE_BUCKETS as u64 * SCROLL_SCOPE_BUCKET_FRAMES) as f64;
        let column = rect.width() as f64 / SCROLL_SCOPE_BUCKETS as f64;
        // Where the scope draws the audio at stamp 50 000, for a right edge and newest stamp.
        let x_of_fixed_frame = |shown: f64, newest: u64| {
            let right_edge =
                (newest.div_ceil(SCROLL_SCOPE_BUCKET_FRAMES) * SCROLL_SCOPE_BUCKET_FRAMES) as f64;
            let span = scrolled_span(
                rect,
                window,
                shown,
                right_edge,
                SCROLL_SCOPE_KEPT_BUCKETS,
                SCROLL_SCOPE_BUCKET_FRAMES as f64,
            );
            span.right() as f64 - (right_edge - 50_000.0) * rect.width() as f64 / window
        };
        for block in [512, 1024] {
            let mut glide = StampGlide::new(0, 0.0);
            let mut xs = Vec::new();
            run_blocks_against_frames(block, 2.0, |t, newest| {
                glide.advance(newest, t);
                xs.push((x_of_fixed_frame(glide.shown, newest), t));
            });
            // The fixed bucket must move with the frame time, within a column.
            let per_frame = 800.0 * rect.width() as f64 / window;
            for w in xs.windows(2).skip(60) {
                let step = w[0].0 - w[1].0;
                assert!(
                    (step - per_frame).abs() < column,
                    "block {block}: moved {step}"
                );
            }
        }
    }

    #[test]
    fn saturation_columns_survive_a_history_shorter_than_the_window() {
        let window = DYNAMICS_WAVEFORM_WINDOW_SAMPLES;
        for (newest, len) in [
            (window as u64 * 3 + 77, 512),
            (1000, 1000),
            (5, 5),
            (4096, 0),
        ] {
            let slice = effects::SpectrumSlice {
                pre: vec![0.5; len],
                post: vec![0.25; len],
                sidechain: vec![0.0; len],
                stereo: None,
                newest_stamp: newest,
            };
            let columns = plain_columns(&slice, window, 300);
            assert_eq!(columns.pre.len(), columns.post.len());
        }
    }

    #[test]
    fn saturation_columns_keep_their_values_across_block_offsets() {
        let (window, width) = (DYNAMICS_WAVEFORM_WINDOW_SAMPLES, 300);
        let (tap, mut phase) = (effects::SpectrumTap::new(effects::TapLayout::Mono), 0usize);
        let read = |tap: &effects::SpectrumTap| {
            let slice = tap.read_since(0, window + GLIDE_MAX_LAG_FRAMES as usize + 64);
            plain_columns(&slice, window, width)
        };
        push_blocks(&tap, &mut phase, 40, 512);
        let a = read(&tap);
        push_blocks(&tap, &mut phase, 1, 512);
        let b = read(&tap);
        let index =
            |c: &PlainColumns, i: usize| c.last_end / c.frames - c.post.len() as u64 + i as u64;
        assert_eq!(a.frames, b.frames);
        // Complete columns only: each read's newest may still be filling.
        let mut shared = 0;
        for (i, post) in a.post.iter().enumerate().take(a.post.len() - 1) {
            if let Some(j) = (0..b.post.len() - 1).find(|&j| index(&b, j) == index(&a, i)) {
                assert_eq!(*post, b.post[j], "column {}", index(&a, i));
                assert_eq!(a.pre[i], b.pre[j]);
                shared += 1;
            }
        }
        assert!(shared > 250, "{shared} shared columns");
    }

    fn overlay_slot(
        tap: &std::sync::Arc<effects::SpectrumTap>,
    ) -> std::sync::Arc<effects::EffectSlot> {
        effects::EffectSlot::new(
            "Saturation".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(effects::NoopEffect),
            Some(tap.clone()),
        )
    }

    #[test]
    fn an_overlay_with_a_moving_tap_asks_for_a_repaint_and_eases_off_when_busy() {
        let tap = effects::SpectrumTap::new(effects::TapLayout::Mono);
        let slot = overlay_slot(&tap);
        let ctx = crate::fonts::context();
        let mut phase = 0usize;
        push_blocks(&tap, &mut phase, 40, 512);
        // The repaint delay the frame at `time` asked for.
        let frame = |time: f64| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(316.0, 200.0),
                )),
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    dynamics_waveform_overlay_ui(ui, 120.0, &slot, &tap, WaveformOverlay::PLAIN);
                });
            })
            .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        frame(0.0);
        push_blocks(&tap, &mut phase, 1, 512);
        let moving = frame(0.017);
        assert!(
            moving > std::time::Duration::ZERO && moving < std::time::Duration::from_millis(40),
            "a moving tap asks for the motion delay, not now: {moving:?}"
        );
        // Let the edge catch up: nothing moves, nothing is asked.
        for i in 2..40 {
            frame(0.017 * i as f64);
        }
        assert_eq!(
            frame(1.0),
            std::time::Duration::MAX,
            "a still tap asks for nothing"
        );
        crate::ui::audio_load::publish(&ctx, 95.0);
        push_blocks(&tap, &mut phase, 1, 512);
        let busy = frame(1.017);
        assert!(
            busy >= std::time::Duration::from_millis(50),
            "busy: {busy:?}"
        );
    }
}
