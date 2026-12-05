//! The stereo correlation reading: left against right over about 300 ms, from blocks of samples,
//! and the bar that draws it.

use eframe::egui;

/// The correlation's window, as the time constant of its running sums.
const CORRELATION_SECONDS: f64 = 0.3;
/// Mean square under which a signal counts as silent (-80 dBFS).
pub(crate) const SILENCE_ENERGY: f64 = 1e-8;

/// Left against right over about 300 ms: exponentially decaying sums.
#[derive(Default)]
pub(crate) struct Correlation {
    ll: f64,
    rr: f64,
    lr: f64,
    /// -1..1; rests at the last value while either side is silent.
    pub(crate) value: f32,
    pub(crate) active: bool,
}

impl Correlation {
    /// Adds `left` and `right` after `elapsed` frames of audio since the last call.
    pub(crate) fn push(&mut self, left: &[f32], right: &[f32], elapsed: u64, sample_rate: u32) {
        let tau = CORRELATION_SECONDS * f64::from(sample_rate);
        let decay = (-(elapsed as f64) / tau).exp();
        for sum in [&mut self.ll, &mut self.rr, &mut self.lr] {
            *sum *= decay;
        }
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

pub(crate) const CORRELATION_MARKER_SIZE: egui::Vec2 = egui::vec2(3.0, 10.0);
const TRACK_HEIGHT: f32 = 2.0;
const DIMMED: f32 = 0.4;

/// A thin track from -1 to +1 with ticks at the ends and the centre, a fill from the centre to
/// the marker, in `colour`, dimmed while a side is silent (`active` false).
pub(crate) fn correlation_bar(
    ui: &mut egui::Ui,
    strip: egui::Rect,
    value: f32,
    active: bool,
    colour: egui::Color32,
) {
    let fade = |color: egui::Color32| {
        if active {
            color
        } else {
            color.gamma_multiply(DIMMED)
        }
    };
    let painter = ui.painter_at(strip);
    let (left, right) = (
        strip.left() + CORRELATION_MARKER_SIZE.x,
        strip.right() - CORRELATION_MARKER_SIZE.x,
    );
    let middle = strip.center();
    let track = egui::Rect::from_x_y_ranges(
        left..=right,
        middle.y - TRACK_HEIGHT / 2.0..=middle.y + TRACK_HEIGHT / 2.0,
    );
    painter.rect_filled(track, 0.0, ui.visuals().extreme_bg_color);
    let tick = ui.visuals().weak_text_color().gamma_multiply(DIMMED);
    for x in [left, middle.x, right] {
        // line, not a border: a tick on the correlation track
        painter.vline(x, strip.y_range(), egui::Stroke::new(1.0_f32, tick));
    }
    let x = middle.x + value * (right - left) / 2.0;
    let fill = egui::Rect::from_x_y_ranges(x.min(middle.x)..=x.max(middle.x), track.y_range());
    painter.rect_filled(fill, 0.0, fade(colour.gamma_multiply(0.5)));
    let marker = egui::Rect::from_center_size(egui::pos2(x, middle.y), CORRELATION_MARKER_SIZE);
    painter.rect_filled(marker, 0.0, fade(colour));
}
