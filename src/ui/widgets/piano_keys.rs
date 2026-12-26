//! The piano key helpers shared by the piano roll's key column and the
//! Sampler's piano strip: which pitches are black, the two key colours,
//! and the strip itself (white keys tiled across a width, black keys
//! narrower on top). The strip's gestures are fixed, not the control
//! scheme's: a primary press plays the key under the pointer and a drag
//! glides from key to key; a right-click (or Shift+right-click) sets the root.

use std::ops::RangeInclusive;

use eframe::egui;

use crate::computer_keyboard::{played_keys, KeyboardLayout};

pub(crate) const WHITE_KEY: egui::Color32 = egui::Color32::from_gray(232);
pub(crate) const BLACK_KEY: egui::Color32 = egui::Color32::from_gray(28);

/// A black black key's width as a share of a white key's.
const BLACK_WIDTH_SHARE: f32 = 0.6;
/// A black key's height as a share of the strip's.
const BLACK_HEIGHT_SHARE: f32 = 0.62;
/// Tint of everything on a dimmed strip.
const DIMMED_SHARE: f32 = 0.45;
/// The hover text of a strip that only plays.
pub(crate) const CLICK_PLAYS: &str = "Click: play";

pub(crate) fn is_black_key(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// How a drawn key of one pitch looks: whether it is black, its fill and the colour of a label
/// written on it. The one place for these, so every painter of a piano agrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KeyColours {
    pub black: bool,
    pub fill: egui::Color32,
    pub label: egui::Color32,
}

pub(crate) fn key_colours(pitch: u8) -> KeyColours {
    if is_black_key(pitch) {
        KeyColours {
            black: true,
            fill: BLACK_KEY,
            label: egui::Color32::from_gray(180),
        }
    } else {
        KeyColours {
            black: false,
            fill: WHITE_KEY,
            label: egui::Color32::from_gray(25),
        }
    }
}

/// The shade of the grid row (or column) of `pitch`: darker behind a black note.
pub(crate) fn row_background(pitch: u8, visuals: &egui::Visuals) -> egui::Color32 {
    if is_black_key(pitch) {
        visuals.extreme_bg_color
    } else {
        visuals.faint_bg_color
    }
}

/// How a labelled key is named: "C4", "C" for a strip that is one octave of pitch classes, or
/// the letters of the computer keys that play it (one under the other when two do).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeyLabels {
    WithOctave,
    PitchClass,
    ComputerKeys(KeyboardLayout),
}

impl KeyLabels {
    fn name(self, note: u8) -> String {
        match self {
            KeyLabels::WithOctave => crate::midi_clip::note_name_in_key(note, None),
            KeyLabels::PitchClass => crate::midi_clip::pitch_class_name_in_key(note, None),
            KeyLabels::ComputerKeys(layout) => {
                let letters = played_keys(layout).filter(|(_, played)| *played == note);
                let letters: Vec<_> = letters.map(|(key, _)| key.name()).collect();
                letters.join("\n")
            }
        }
    }

    /// Note names stand on every C; a computer key's letter wherever it plays.
    fn on_key(self, note: u8) -> bool {
        matches!(self, KeyLabels::ComputerKeys(_)) || note.is_multiple_of(12)
    }
}

/// What the strip saw this frame.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct PianoStripResponse {
    /// The key the primary button is holding, following the pointer.
    pub held: Option<u8>,
    /// The key a right-click chose as the root.
    pub set_root: Option<u8>,
    /// The key a primary click finished on, for a strip that toggles keys instead of playing
    /// them (Zuiver's note set).
    pub clicked: Option<u8>,
    /// The key a right-click finished on, with or without a root (`set_root` needs one).
    pub right_clicked: Option<u8>,
}

/// The x extent of `note` on a strip `width` wide over `range`: white keys
/// fill `width` evenly, a black key straddles the border of its neighbours.
/// The range's ends are white keys' edges.
fn key_x_span(note: u8, range: &RangeInclusive<u8>, width: f32) -> (f32, f32) {
    let whites = |to: u8| (*range.start()..to).filter(|n| !is_black_key(*n)).count();
    let white_w = width / whites(*range.end() + 1).max(1) as f32;
    if is_black_key(note) {
        let centre = whites(note) as f32 * white_w;
        let half = white_w * BLACK_WIDTH_SHARE / 2.0;
        (centre - half, centre + half)
    } else {
        let left = whites(note) as f32 * white_w;
        (left, left + white_w)
    }
}

/// The key under `x`/`y` (strip-local); a black key wins in its upper part.
fn key_at(local: egui::Vec2, range: &RangeInclusive<u8>, width: f32, height: f32) -> Option<u8> {
    let in_range = |n: &u8| range.contains(n);
    let hit = |black: bool| {
        range
            .clone()
            .filter(in_range)
            .filter(|n| is_black_key(*n) == black)
            .find(|n| {
                let (a, b) = key_x_span(*n, range, width);
                local.x >= a && local.x < b
            })
    };
    if local.y < height * BLACK_HEIGHT_SHARE {
        if let Some(n) = hit(true) {
            return Some(n);
        }
    }
    hit(false)
}

/// Draws the strip `width` x `height` over `range` with `root` (if the strip has one) filled in
/// the accent and named; without one a right-click does nothing. `dimmed` greys it (it still plays and sets the root).
/// `key_tint` blends a key toward a colour by a share (the Sampler's slice keys); a held or
/// hovered key still shows over it. `sounding` (bit `k` for key `k`) lights the keys the
/// instrument plays, as a press does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn piano_strip(
    ui: &mut egui::Ui,
    id: egui::Id,
    width: f32,
    height: f32,
    range: RangeInclusive<u8>,
    root: Option<u8>,
    dimmed: bool,
    key_tint: &dyn Fn(u8) -> Option<(egui::Color32, f32)>,
    sounding: u128,
) -> PianoStripResponse {
    let hint = if root.is_some() {
        "Click: play \u{b7} right-click: set root"
    } else {
        CLICK_PLAYS
    };
    let labels = KeyLabels::WithOctave;
    piano_strip_hinted(
        ui, id, width, height, range, root, dimmed, key_tint, sounding, hint, labels,
    )
}

/// How far a key the plugin cannot sound is tinted toward the panel colour.
const UNPLAYABLE_KEY_SHARE: f32 = 0.6;

/// The Sampler's strip `width` wide with the keys outside `playable` (bit `k` for key `k`,
/// `com.slimphonic.key-range`) greyed; they still play when clicked. The key the pointer holds.
pub(crate) fn playable_strip(
    ui: &mut egui::Ui,
    id: egui::Id,
    width: f32,
    playable: u128,
    sounding: u128,
) -> Option<u8> {
    let grey = (ui.visuals().panel_fill, UNPLAYABLE_KEY_SHARE);
    piano_strip(
        ui,
        id,
        width,
        crate::ui::sampler_ui::STRIP_HEIGHT,
        crate::ui::sampler_ui::STRIP_RANGE,
        None,
        false,
        &|key| (playable >> key & 1 == 0).then_some(grey),
        sounding,
    )
    .held
}

/// [`piano_strip`] with its own hover text and key `labels`, for a strip whose clicks mean
/// something other than playing (read `clicked` and `right_clicked` from the response).
#[allow(clippy::too_many_arguments)]
pub(crate) fn piano_strip_hinted(
    ui: &mut egui::Ui,
    id: egui::Id,
    width: f32,
    height: f32,
    range: RangeInclusive<u8>,
    root: Option<u8>,
    dimmed: bool,
    key_tint: &dyn Fn(u8) -> Option<(egui::Color32, f32)>,
    sounding: u128,
    hint: &str,
    labels: KeyLabels,
) -> PianoStripResponse {
    let rect = ui
        .allocate_exact_size(egui::vec2(width, height), egui::Sense::hover())
        .0;
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    let key_under = |pos: egui::Pos2| key_at(pos - rect.min, &range, width, height);
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let out = PianoStripResponse {
        held: pointer
            .filter(|_| primary_down && response.is_pointer_button_down_on())
            .and_then(key_under),
        set_root: pointer
            .filter(|_| root.is_some() && response.secondary_clicked())
            .and_then(key_under),
        clicked: pointer.filter(|_| response.clicked()).and_then(key_under),
        right_clicked: pointer
            .filter(|_| response.secondary_clicked())
            .and_then(key_under),
    };
    let hover_key = response.hover_pos().and_then(key_under);

    let tint = |c: egui::Color32| {
        if dimmed {
            c.gamma_multiply(DIMMED_SHARE)
        } else {
            c
        }
    };
    let accent = tint(ui.visuals().selection.bg_fill);
    let label_color = tint(KEY_LABEL);
    let font = egui::FontId::proportional((height * 0.3).clamp(8.0, 11.0));
    let painter = ui.painter_at(rect);
    let draw_key = |note: u8| {
        let (a, b) = key_x_span(note, &range, width);
        let KeyColours {
            black,
            fill: plain,
            label,
        } = key_colours(note);
        let bottom = if black {
            rect.top() + height * BLACK_HEIGHT_SHARE
        } else {
            rect.bottom()
        };
        let key = egui::Rect::from_min_max(
            egui::pos2(rect.left() + a, rect.top()),
            egui::pos2(rect.left() + b, bottom),
        );
        let base = key_tint(note).map_or(plain, |(c, share)| plain.lerp_to_gamma(c, share));
        let lit =
            out.held == Some(note) || hover_key == Some(note) || sounding >> (note & 0x7F) & 1 == 1;
        let fill = if Some(note) == root {
            accent
        } else if lit {
            tint(base.gamma_multiply(if black { 2.0 } else { 0.85 }))
        } else {
            tint(base)
        };
        painter.rect_filled(key, 0.0, fill);
        painter.rect_stroke(
            key,
            0.0,
            egui::Stroke::new(1.0_f32, tint(BLACK_KEY)),
            egui::StrokeKind::Inside,
        );
        let is_root = Some(note) == root;
        if is_root || labels.on_key(note) {
            let color = match (is_root, black) {
                (true, _) => tint(egui::Color32::WHITE),
                (false, true) => tint(label),
                (false, false) => label_color,
            };
            painter.text(
                egui::pos2(key.center().x, key.bottom() - 2.0),
                egui::Align2::CENTER_BOTTOM,
                labels.name(note),
                font.clone(),
                color,
            );
        }
    };
    // Whites first, then blacks over their borders.
    for black in [false, true] {
        range
            .clone()
            .filter(|n| is_black_key(*n) == black)
            .for_each(draw_key);
    }
    // The keys the instrument sounds change with no input event: keep frames coming.
    if sounding != 0 {
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Live);
    }
    response.on_hover_text(hint);
    out
}

/// A black key's height in the equal-column strip, as a share of the strip's.
const EQUAL_BLACK_HEIGHT_SHARE: f32 = 0.6;
/// The key labels' grey (the labels of [`piano_strip`] too).
const KEY_LABEL: egui::Color32 = egui::Color32::from_gray(110);

/// The column of twelve pitch classes `first..first + 12` (`first` is a C) a point at `x`
/// (strip-local) is over.
fn equal_column(x: f32, width: f32) -> usize {
    ((x / width * 12.0).floor().max(0.0) as usize).min(11)
}

/// The key under `local` in the equal-column strip: a black key in the upper part of its
/// column; below it the column belongs half to the white key on each side.
fn equal_key_at(local: egui::Vec2, width: f32, height: f32, first: u8) -> Option<u8> {
    if !(0.0..width).contains(&local.x) || !(0.0..height).contains(&local.y) {
        return None;
    }
    let column = equal_column(local.x, width);
    let note = first + column as u8;
    if !is_black_key(note) || local.y < height * EQUAL_BLACK_HEIGHT_SHARE {
        return Some(note);
    }
    let in_left_half = local.x < (column as f32 + 0.5) * width / 12.0;
    Some(if in_left_half { note - 1 } else { note + 1 })
}

/// One octave as twelve equal columns, one per pitch class from `first` (a C): a white key is
/// its own column over the full height plus the lower part of the black columns beside it
/// (split in the middle by a thin line), a black key a dark column over its own semitone
/// from the top to [`EQUAL_BLACK_HEIGHT_SHARE`] of the height. White keys carry their letter.
/// Gestures as [`piano_strip_hinted`]'s `clicked` / `right_clicked`, only when `interactive`;
/// `key_tint` blends a key toward a colour by a share.
#[allow(clippy::too_many_arguments)]
pub(crate) fn equal_column_piano(
    ui: &mut egui::Ui,
    id: egui::Id,
    width: f32,
    height: f32,
    first: u8,
    interactive: bool,
    key_tint: &dyn Fn(u8) -> Option<(egui::Color32, f32)>,
    hint: &str,
) -> PianoStripResponse {
    debug_assert!(first.is_multiple_of(12), "the strip starts on a C");
    let rect = ui
        .allocate_exact_size(egui::vec2(width, height), egui::Sense::hover())
        .0;
    let sense = if interactive {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let key_under = |pos: egui::Pos2| equal_key_at(pos - rect.min, width, height, first);
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    let out = PianoStripResponse {
        clicked: pointer.filter(|_| response.clicked()).and_then(key_under),
        right_clicked: pointer
            .filter(|_| response.secondary_clicked())
            .and_then(key_under),
        ..Default::default()
    };
    let hover_key = interactive
        .then(|| response.hover_pos().and_then(key_under))
        .flatten();
    let fill = |note: u8| {
        let KeyColours {
            black, fill: plain, ..
        } = key_colours(note);
        let base = key_tint(note).map_or(plain, |(c, share)| plain.lerp_to_gamma(c, share));
        if hover_key == Some(note) {
            base.gamma_multiply(if black { 2.0 } else { 0.85 })
        } else {
            base
        }
    };
    let column = width / 12.0;
    let black_bottom = rect.top() + height * EQUAL_BLACK_HEIGHT_SHARE;
    let x_of = |at: f32| rect.left() + at * column;
    let line = egui::Stroke::new(1.0_f32, BLACK_KEY);
    let font = egui::FontId::proportional((height * 0.3).clamp(8.0, 11.0));
    let painter = ui.painter_at(rect);
    for i in 0..12u8 {
        let note = first + i;
        let (left, right) = (x_of(f32::from(i)), x_of(f32::from(i) + 1.0));
        if is_black_key(note) {
            // Under the black key the column is the lower halves of its two white neighbours.
            let middle = 0.5 * (left + right);
            for (from, to, white) in [(left, middle, note - 1), (middle, right, note + 1)] {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(from, black_bottom),
                        egui::pos2(to, rect.bottom()),
                    ),
                    0.0,
                    fill(white),
                );
            }
            painter.line_segment(
                [
                    egui::pos2(middle, black_bottom),
                    egui::pos2(middle, rect.bottom()),
                ],
                line,
            );
            let key = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2(right, black_bottom),
            );
            painter.rect_filled(key, 0.0, fill(note));
            painter.rect_stroke(key, 0.0, line, egui::StrokeKind::Inside);
        } else {
            let key = egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2(right, rect.bottom()),
            );
            painter.rect_filled(key, 0.0, fill(note));
            // Two whites side by side (E F, B C) are told apart by a line.
            if !is_black_key(note + 1) && i < 11 {
                painter.line_segment(
                    [
                        egui::pos2(right, rect.top()),
                        egui::pos2(right, rect.bottom()),
                    ],
                    line,
                );
            }
            painter.text(
                egui::pos2(key.center().x, rect.top() + 2.0),
                egui::Align2::CENTER_TOP,
                KeyLabels::PitchClass.name(note),
                font.clone(),
                KEY_LABEL,
            );
        }
    }
    painter.rect_stroke(rect, 0.0, line, egui::StrokeKind::Inside);
    response.on_hover_text(hint);
    out
}

/// The row under an [`equal_column_piano`]: twelve equal columns shaded the way the piano
/// roll shades its rows (`extreme_bg_color` for black notes, `faint_bg_color` for white ones),
/// thin lines between them. Returns its rect, for what is drawn inside it.
pub(crate) fn equal_column_scale_row(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    first: u8,
) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let visuals = ui.visuals();
    let line = egui::Stroke::new(1.0_f32, visuals.weak_text_color().gamma_multiply(0.6));
    let painter = ui.painter_at(rect);
    let column = width / 12.0;
    for i in 0..12u8 {
        let left = rect.left() + f32::from(i) * column;
        let cell = egui::Rect::from_min_max(
            egui::pos2(left, rect.top()),
            egui::pos2(left + column, rect.bottom()),
        );
        painter.rect_filled(cell, 0.0, row_background(first + i, visuals));
        if i > 0 {
            painter.line_segment([cell.left_top(), cell.left_bottom()], line);
        }
    }
    painter.rect_stroke(rect, 0.0, line, egui::StrokeKind::Inside);
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: RangeInclusive<u8> = 24..=96;
    const W: f32 = 700.0;
    const H: f32 = 28.0;
    const ORIGIN: egui::Pos2 = egui::pos2(10.0, 10.0);

    struct Rig {
        ctx: egui::Context,
        time: f64,
        out: PianoStripResponse,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                ctx: crate::fonts::context(),
                time: 0.0,
                out: PianoStripResponse::default(),
            }
        }

        fn run(&mut self, events: Vec<egui::Event>) {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 200.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut out = PianoStripResponse::default();
            let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    ui.add_space(ORIGIN.y - ui.cursor().top());
                    ui.horizontal(|ui| {
                        ui.add_space(ORIGIN.x - ui.cursor().left());
                        out = piano_strip(
                            ui,
                            egui::Id::new("strip"),
                            W,
                            H,
                            RANGE,
                            Some(60),
                            false,
                            &|_| None,
                            0,
                        );
                    });
                });
            });
            self.out = out;
        }

        fn button(at: egui::Pos2, b: egui::PointerButton, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos: at,
                button: b,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        }
    }

    /// The window point of `note`'s lower half (white) or upper half (black).
    fn centre_of(note: u8) -> egui::Pos2 {
        let (a, b) = key_x_span(note, &RANGE, W);
        let y = if is_black_key(note) {
            H * 0.25
        } else {
            H * 0.85
        };
        ORIGIN + egui::vec2((a + b) / 2.0, y)
    }

    #[test]
    fn white_keys_tile_the_width() {
        let whites: Vec<u8> = RANGE.filter(|n| !is_black_key(*n)).collect();
        let mut edge = 0.0;
        for n in &whites {
            let (a, b) = key_x_span(*n, &RANGE, W);
            assert!((a - edge).abs() < 1e-3, "{n} starts where the last ended");
            edge = b;
        }
        assert!((edge - W).abs() < 1e-3, "the last key ends at the width");
    }

    #[test]
    fn a_black_key_sits_between_its_white_neighbours() {
        for n in RANGE.filter(|n| is_black_key(*n)) {
            let (a, b) = key_x_span(n, &RANGE, W);
            let (_, below_right) = key_x_span(n - 1, &RANGE, W);
            let (above_left, _) = key_x_span(n + 1, &RANGE, W);
            assert!(
                a < below_right && b > above_left,
                "{n} straddles the border"
            );
            assert!(b - a < below_right - key_x_span(n - 1, &RANGE, W).0);
        }
    }

    #[test]
    fn right_click_reports_set_root_and_left_click_does_not() {
        let at = centre_of(67);
        let mut roots = Vec::new();
        // The click lands on the release frame, not the press.
        let mut rig2 = Rig::new();
        rig2.run(vec![egui::Event::PointerMoved(at)]);
        rig2.run(vec![Rig::button(at, egui::PointerButton::Secondary, true)]);
        roots.push(rig2.out.set_root);
        rig2.run(vec![Rig::button(at, egui::PointerButton::Secondary, false)]);
        roots.push(rig2.out.set_root);
        assert_eq!(roots, vec![None, Some(67)]);

        let mut left = Rig::new();
        left.run(vec![egui::Event::PointerMoved(at)]);
        left.run(vec![Rig::button(at, egui::PointerButton::Primary, true)]);
        assert_eq!(left.out.set_root, None);
        left.run(vec![Rig::button(at, egui::PointerButton::Primary, false)]);
        assert_eq!(left.out.set_root, None);
    }

    #[test]
    fn holding_and_gliding_reports_the_key_under_the_pointer() {
        let mut rig = Rig::new();
        let (c4, d4, cs4) = (centre_of(60), centre_of(62), centre_of(61));
        rig.run(vec![egui::Event::PointerMoved(c4)]);
        assert_eq!(rig.out.held, None, "hovering plays nothing");
        rig.run(vec![Rig::button(c4, egui::PointerButton::Primary, true)]);
        assert_eq!(rig.out.held, Some(60));
        rig.run(vec![egui::Event::PointerMoved(cs4)]);
        assert_eq!(rig.out.held, Some(61), "the black key above wins");
        rig.run(vec![egui::Event::PointerMoved(d4)]);
        assert_eq!(rig.out.held, Some(62));
        rig.run(vec![Rig::button(d4, egui::PointerButton::Primary, false)]);
        assert_eq!(rig.out.held, None);
    }

    #[test]
    fn a_drag_across_keys_reports_no_click_and_the_root_strip_still_sets_its_root() {
        let mut rig = Rig::new();
        let (c4, d4) = (centre_of(60), centre_of(62));
        rig.run(vec![egui::Event::PointerMoved(c4)]);
        rig.run(vec![Rig::button(c4, egui::PointerButton::Primary, true)]);
        rig.run(vec![egui::Event::PointerMoved(d4)]);
        assert_eq!(rig.out.held, Some(62), "the drag plays the key it is over");
        rig.run(vec![Rig::button(d4, egui::PointerButton::Primary, false)]);
        assert_eq!(rig.out.clicked, None, "a drag is no click");
        assert_eq!(rig.out.set_root, None);
        // The strip still takes a right-click as the root after the drag.
        let g4 = centre_of(67);
        rig.run(vec![egui::Event::PointerMoved(g4)]);
        rig.run(vec![Rig::button(g4, egui::PointerButton::Secondary, true)]);
        rig.run(vec![Rig::button(g4, egui::PointerButton::Secondary, false)]);
        assert_eq!(rig.out.set_root, Some(67));
        assert_eq!(rig.out.clicked, None);
    }

    #[test]
    fn a_strip_without_a_root_reports_clicks_and_right_clicks_on_the_key() {
        let at = centre_of(67);
        let mut rig = Rig::new();
        let run = |rig: &mut Rig, events| {
            rig.run(events);
            rig.out
        };
        let _ = run(&mut rig, vec![egui::Event::PointerMoved(at)]);
        let out = run(
            &mut rig,
            vec![Rig::button(at, egui::PointerButton::Primary, true)],
        );
        assert_eq!(out.clicked, None, "a click ends on the release");
        let out = run(
            &mut rig,
            vec![Rig::button(at, egui::PointerButton::Primary, false)],
        );
        assert_eq!(out.clicked, Some(67));
        assert_eq!(out.right_clicked, None);
        let _ = run(
            &mut rig,
            vec![Rig::button(at, egui::PointerButton::Secondary, true)],
        );
        let out = run(
            &mut rig,
            vec![Rig::button(at, egui::PointerButton::Secondary, false)],
        );
        assert_eq!(out.right_clicked, Some(67));
        assert_eq!(out.clicked, None);
    }

    /// The text drawn by one strip frame.
    fn labels_drawn(draw: impl FnOnce(&mut egui::Ui)) -> Vec<String> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 200.0),
            )),
            ..Default::default()
        };
        let mut draw = Some(draw);
        let out = crate::headless_frame::run_frame(&crate::fonts::context(), input, |ui| {
            if let Some(draw) = draw.take() {
                egui::CentralPanel::default().show_inside(ui, draw);
            }
        });
        let mut labels = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    labels.push(t.galley.text().to_string());
                }
            });
        }
        labels
    }

    #[test]
    fn a_strip_names_its_keys_with_the_octave_unless_asked_for_pitch_classes() {
        let strip = |labels: Option<KeyLabels>| {
            labels_drawn(|ui| {
                let id = egui::Id::new("strip");
                match labels {
                    None => {
                        piano_strip(ui, id, W, H, RANGE, Some(60), false, &|_| None, 0);
                    }
                    Some(labels) => {
                        piano_strip_hinted(
                            ui,
                            id,
                            W,
                            H,
                            RANGE,
                            Some(60),
                            false,
                            &|_| None,
                            0,
                            "",
                            labels,
                        );
                    }
                }
            })
        };
        let plain = strip(None);
        assert!(plain.contains(&"C4".to_string()) && plain.contains(&"C2".to_string()));
        assert_eq!(plain, strip(Some(KeyLabels::WithOctave)));
        let classes = strip(Some(KeyLabels::PitchClass));
        assert!(classes.iter().all(|l| l == "C"), "{classes:?}");
        assert_eq!(classes.len(), plain.len());
    }

    #[test]
    fn the_equal_column_strip_finds_keys_by_column_and_height() {
        let (w, h) = (168.0, 44.0);
        let col = w / 12.0;
        let at = |pc: f32, y: f32| equal_key_at(egui::vec2(pc * col, y), w, h, 60);
        assert_eq!(at(0.5, 40.0), Some(60), "C, low");
        assert_eq!(
            at(0.5, 2.0),
            Some(60),
            "C, high: its column is white all the way"
        );
        assert_eq!(at(1.5, 5.0), Some(61), "the black key over its own column");
        assert_eq!(at(1.25, 40.0), Some(60), "under it, the left half is C");
        assert_eq!(at(1.75, 40.0), Some(62), "and the right half D");
        assert_eq!(at(11.9, 43.0), Some(71));
        assert_eq!(at(12.5, 10.0), None, "outside");
    }

    #[test]
    fn a_strip_that_is_not_interactive_reports_no_click() {
        let ctx = crate::fonts::context();
        let mut seen = Vec::new();
        for interactive in [true, false] {
            let mut clicked = None;
            let mut run = |events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                };
                let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        let out = equal_column_piano(
                            ui,
                            egui::Id::new("equal"),
                            168.0,
                            44.0,
                            60,
                            interactive,
                            &|_| None,
                            "hint",
                        );
                        clicked = clicked.or(out.clicked);
                    });
                });
            };
            run(vec![]);
            // The panel's top left is about (8, 8): press low in the first column.
            let at = egui::pos2(14.0, 40.0);
            for pressed in [None, Some(true), Some(false)] {
                run(vec![match pressed {
                    None => egui::Event::PointerMoved(at),
                    Some(pressed) => egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                }]);
            }
            run(vec![]);
            seen.push(clicked);
        }
        assert_eq!(seen, [Some(60), None]);
    }

    /// The panels' and the Generic tab's strip lights only the keys the plugin sounds.
    #[test]
    fn the_playable_strip_greys_the_keys_outside_the_mask() {
        let ctx = crate::fonts::context();
        let range = |keys: RangeInclusive<u8>| keys.fold(0u128, |mask, key| mask | 1 << key);
        let mut lit = Vec::new();
        for playable in [u128::MAX, range(53..=84), range(29..=89), 0] {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    playable_strip(ui, egui::Id::new("strip"), W, playable, 0);
                });
            });
            lit.push(crate::ui::panel_probe::lit_white_keys(&out.shapes));
        }
        // The narrower range lights fewer keys, the wider range more, an empty mask none.
        assert!(lit[0] > lit[2] && lit[2] > lit[1] && lit[1] > 0, "{lit:?}");
        assert_eq!(lit[3], 0);
    }

    #[test]
    fn a_strip_lights_the_keys_the_instrument_sounds_as_a_press_does() {
        let ctx = crate::fonts::context();
        let pressed = WHITE_KEY.gamma_multiply(0.85);
        let lit_keys = |sounding: u128| {
            let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    piano_strip(
                        ui,
                        egui::Id::new("s"),
                        W,
                        H,
                        RANGE,
                        None,
                        false,
                        &|_| None,
                        sounding,
                    );
                });
            });
            let mut lit = 0;
            for s in &out.shapes {
                crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                    lit += usize::from(matches!(shape, egui::Shape::Rect(r) if r.fill == pressed));
                });
            }
            lit
        };
        assert_eq!(lit_keys(0), 0);
        assert_eq!(lit_keys(1 << 60 | 1 << 64), 2);
    }
}
