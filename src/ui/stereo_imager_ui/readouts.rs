//! The Stereo Imager's three readouts: the correlation bar and the "Mono input" mark in the Basic
//! pane, the vectorscope in the Advanced pane. The maths is pure (`Correlation`, `MonoInput`,
//! `scope_point`) and counts AUDIO time from the tap's frame stamps, never GUI frames, so it
//! reads the same at any frame rate; `Readouts` is the per-slot state that feeds them from the
//! plugin's stereo spectrum tap, once per GUI frame.

use std::sync::{Arc, Mutex};

use eframe::egui;

use super::Panes;
use crate::effects::SpectrumTap;
use crate::lock::LockIgnorePoison;
use crate::ui::widgets::{
    callout, callout_size, paint_phosphor_xy, request_strip_repaint, CalloutKind, PhosphorRing,
};

/// Frames read per GUI frame at most (about 43 ms at 48 kHz): bounded work, the scope's window.
const READ_CAP: usize = 2048;
/// Points the vectorscope keeps.
const SCOPE_POINTS: usize = 1024;
/// The correlation's window, as the time constant of its running sums.
const CORRELATION_SECONDS: f64 = 0.3;
/// Mean square under which a signal counts as silent (-80 dBFS).
const SILENCE_ENERGY: f64 = 1e-8;
/// Side energy at most this fraction of the mid energy is mono (-60 dB).
const MONO_SIDE_RATIO: f64 = 1e-6;
/// How long the input stays mono before the panel mentions it, in seconds of audio.
const MONO_SECONDS: u64 = 1;
/// How slowly the scope's gain lets go of a louder moment, in seconds of audio.
const SCOPE_RELEASE_SECONDS: f64 = 1.5;
/// The smallest peak the scope scales up from, so noise floors stay small.
const SCOPE_MIN_PEAK: f32 = 0.02;

pub(super) const MONO_INPUT_TEXT: &str = "Mono input";
const CORRELATION_HELP: &str = "Correlation: +1 is mono, 0 is wide, below 0 cancels in mono";
const SCOPE_HELP: &str = "Vectorscope: a vertical line is mono, a wide cloud is stereo, a \
                          horizontal line cancels in mono";
pub(super) const MARKER_SIZE: egui::Vec2 = egui::vec2(3.0, 10.0);
const TRACK_HEIGHT: f32 = 2.0;
const DIMMED: f32 = 0.4;

fn mean_square(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum::<f64>()
        / samples.len() as f64
}

/// The correlation of left and right over about the last 300 ms: exponentially decaying sums.
#[derive(Default)]
pub(super) struct Correlation {
    ll: f64,
    rr: f64,
    lr: f64,
    /// -1..1; rests at the last value while either side is silent.
    pub(super) value: f32,
    pub(super) active: bool,
}

impl Correlation {
    /// Adds `left` and `right` after `elapsed` frames of audio since the last call.
    pub(super) fn push(&mut self, left: &[f32], right: &[f32], elapsed: u64, sample_rate: u32) {
        let tau = CORRELATION_SECONDS * f64::from(sample_rate);
        let decay = (-(elapsed as f64) / tau).exp();
        self.ll *= decay;
        self.rr *= decay;
        self.lr *= decay;
        for (&l, &r) in left.iter().zip(right) {
            let (l, r) = (f64::from(l), f64::from(r));
            self.ll += l * l;
            self.rr += r * r;
            self.lr += l * r;
        }
        self.active = self.ll / tau > SILENCE_ENERGY && self.rr / tau > SILENCE_ENERGY;
        if self.active {
            self.value = (self.lr / (self.ll * self.rr).sqrt()).clamp(-1.0, 1.0) as f32;
        }
    }
}

/// Whether the INPUT has had no side signal for a second: the side 60 dB under the mid.
#[derive(Default)]
pub(super) struct MonoInput {
    quiet_frames: u64,
    pub(super) raised: bool,
}

impl MonoInput {
    /// Judges one chunk of the input's mid and side; silence changes nothing, a side signal
    /// clears the mark at once.
    pub(super) fn push(&mut self, mid: &[f32], side: &[f32], elapsed: u64, sample_rate: u32) {
        let mid_energy = mean_square(mid);
        if mid.is_empty() || mid_energy < SILENCE_ENERGY {
            return;
        }
        if mean_square(side) <= mid_energy * MONO_SIDE_RATIO {
            self.quiet_frames += elapsed;
            if self.quiet_frames >= MONO_SECONDS * u64::from(sample_rate) {
                self.raised = true;
            }
        } else {
            self.quiet_frames = 0;
            self.raised = false;
        }
    }
}

/// A vectorscope's point for a frame: mono is a vertical line, a hard-left signal leans left.
pub(super) fn scope_point(left: f32, right: f32) -> (f32, f32) {
    let root_half = std::f32::consts::FRAC_1_SQRT_2;
    ((right - left) * root_half, (left + right) * root_half)
}

/// One slot's readout state, kept in egui memory under the panel's salt.
#[derive(Default)]
pub(super) struct Readouts {
    last_stamp: Option<u64>,
    pub(super) correlation: Correlation,
    pub(super) mono: MonoInput,
    pub(super) ring: PhosphorRing<SCOPE_POINTS>,
    scope_peak: f32,
}

impl Readouts {
    /// Reads what the tap gathered since the last call (at most `READ_CAP` frames); true when
    /// audible audio arrived, so the panel asks for another frame.
    fn advance(&mut self, tap: &SpectrumTap, sample_rate: u32) -> bool {
        let slice = tap.read_since(self.last_stamp.unwrap_or(0), READ_CAP);
        let Some(stereo) = &slice.stereo else {
            return false;
        };
        let n = stereo.left.len();
        let elapsed = match self.last_stamp {
            Some(last) if slice.newest_stamp >= last => slice.newest_stamp - last,
            _ => n as u64,
        };
        self.last_stamp = Some(slice.newest_stamp);
        if n == 0 {
            return false;
        }
        // The input's mid and side cover the latest `n` frames: the same span, give or take
        // the block that landed between the two reads, which a level judgement does not feel.
        let (mut mid, mut side) = (vec![0.0; n], vec![0.0; n]);
        let got = tap
            .copy_latest_mid_side(Some(&mut mid), None, Some(&mut side), None)
            .min(n);
        self.mono
            .push(&mid[..got], &side[..got], elapsed, sample_rate);
        self.correlation
            .push(&stereo.left, &stereo.right, elapsed, sample_rate);
        let audible = mean_square(&mid[..got]) >= SILENCE_ENERGY
            || mean_square(&stereo.left) >= SILENCE_ENERGY
            || mean_square(&stereo.right) >= SILENCE_ENERGY;
        if !audible {
            return false;
        }
        let release = (-(elapsed as f64) / (SCOPE_RELEASE_SECONDS * f64::from(sample_rate))).exp();
        self.scope_peak *= release as f32;
        for (&l, &r) in stereo
            .left
            .iter()
            .zip(&stereo.right)
            .skip(n.saturating_sub(SCOPE_POINTS))
        {
            let point = scope_point(l, r);
            self.scope_peak = self.scope_peak.max(point.0.abs()).max(point.1.abs());
            self.ring.push(point);
        }
        true
    }

    /// The scope's display gain: loud material fits, quiet material is scaled up.
    fn scope_gain(&self) -> f32 {
        0.92 / self.scope_peak.max(self.ring.peak()).max(SCOPE_MIN_PEAK)
    }
}

/// The slot's `Readouts` advanced by one read of its tap, shared out of egui memory; asks for
/// another frame only while audible audio arrives.
pub(super) fn advance_readouts(
    ui: &egui::Ui,
    salt: usize,
    tap: &SpectrumTap,
    sample_rate: u32,
) -> Arc<Mutex<Readouts>> {
    let id = egui::Id::new((salt, "stereo_imager_readouts"));
    let shared = ui.memory_mut(|m| {
        m.data
            .get_temp_mut_or_insert_with(id, || Arc::new(Mutex::new(Readouts::default())))
            .clone()
    });
    if shared.lock_ignore_poison().advance(tap, sample_rate) {
        request_strip_repaint(ui.ctx());
    }
    shared
}

/// Draws the three readouts into the places `Panes` names.
pub(super) fn draw_readouts(ui: &mut egui::Ui, panes: &Panes, readouts: &Readouts, salt: usize) {
    draw_correlation(ui, panes.correlation, &readouts.correlation, salt);
    draw_scope(ui, panes.scope, readouts, salt);
    if readouts.mono.raised {
        let size = callout_size(ui, CalloutKind::Warning);
        let at = egui::pos2(panes.basic.right() - size.x - 4.0, panes.basic.top() + 4.0);
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(at, size)),
            |ui| callout(ui, "mono_input", CalloutKind::Warning, MONO_INPUT_TEXT),
        );
    }
}

/// A thin track from -1 to +1 with ticks at the ends and the centre, a fill from the centre to
/// the marker and the marker itself; dimmed while a side is silent.
fn draw_correlation(ui: &mut egui::Ui, strip: egui::Rect, c: &Correlation, salt: usize) {
    let visuals = ui.visuals();
    let grey = crate::theme::palette().selection_stroke;
    let (track, tick) = (visuals.extreme_bg_color, visuals.weak_text_color());
    let fade = |color: egui::Color32| {
        if c.active {
            color
        } else {
            color.gamma_multiply(DIMMED)
        }
    };
    let painter = ui.painter_at(strip);
    let (left, right) = (strip.left() + MARKER_SIZE.x, strip.right() - MARKER_SIZE.x);
    let middle = strip.center();
    let track_rect = egui::Rect::from_min_max(
        egui::pos2(left, middle.y - TRACK_HEIGHT / 2.0),
        egui::pos2(right, middle.y + TRACK_HEIGHT / 2.0),
    );
    painter.rect_filled(track_rect, 0.0, track);
    for x in [left, middle.x, right] {
        // line, not a border: a tick on the correlation track
        painter.line_segment(
            [
                egui::pos2(x, middle.y - strip.height() / 2.0),
                egui::pos2(x, middle.y + strip.height() / 2.0),
            ],
            egui::Stroke::new(1.0_f32, tick.gamma_multiply(DIMMED)),
        );
    }
    let x = middle.x + c.value * (right - left) / 2.0;
    painter.rect_filled(
        egui::Rect::from_x_y_ranges(x.min(middle.x)..=x.max(middle.x), track_rect.y_range()),
        0.0,
        fade(grey.gamma_multiply(0.5)),
    );
    painter.rect_filled(
        egui::Rect::from_center_size(egui::pos2(x, middle.y), MARKER_SIZE),
        0.0,
        fade(grey),
    );
    ui.interact(
        strip,
        egui::Id::new((salt, "correlation_bar")),
        egui::Sense::hover(),
    )
    .on_hover_text(CORRELATION_HELP);
}

/// The output as a phosphor XY trace over the faint left and right axes.
fn draw_scope(ui: &mut egui::Ui, rect: egui::Rect, readouts: &Readouts, salt: usize) {
    let grey = crate::theme::palette().selection_stroke;
    let painter = ui.painter_at(rect);
    let inner = rect.shrink(6.0);
    let axis = egui::Stroke::new(1.0_f32, grey.gamma_multiply(0.15));
    // line, not a border: the left and right axes of the vectorscope
    painter.line_segment([inner.left_top(), inner.right_bottom()], axis);
    // line, not a border: the left and right axes of the vectorscope
    painter.line_segment([inner.left_bottom(), inner.right_top()], axis);
    paint_phosphor_xy(&painter, rect, &readouts.ring, readouts.scope_gain(), grey);
    ui.interact(
        rect,
        egui::Id::new((salt, "vectorscope")),
        egui::Sense::hover(),
    )
    .on_hover_text(SCOPE_HELP);
}
