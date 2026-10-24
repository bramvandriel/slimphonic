//! A note picker made of two tight boxes, pitch class ("C#") and octave ("3"), for a
//! MIDI note within a range. Each box takes typed text (committed on Enter or focus loss;
//! invalid or out-of-range text is ignored), a vertical drag that steps through its valid
//! values at the knob's pace, and one step per wheel notch. The pitch class steps by
//! semitone, so B wraps into the next octave's C; the octave steps by twelve.

use std::ops::RangeInclusive;

use super::*;
use crate::midi_clip::{note_name_in_key, pitch_class_name_in_key, NoteKey, NOTE_NAMES};
use crate::midi_generator::GestureEdge;

/// The knob's drag pace: this share of the range per pixel.
const DRAG_FRACTION_PER_PIXEL: f32 = 0.6 / 100.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    PitchClass,
    Octave,
}

impl Part {
    /// How many values the box cycles through within `range`.
    fn values(self, range: &RangeInclusive<u8>) -> usize {
        match self {
            Part::PitchClass => 12,
            Part::Octave => (octave_of(*range.end()) - octave_of(*range.start()) + 1) as usize,
        }
    }

    /// The box's text, spelt by `key` exactly as the piano roll spells the note.
    fn text(self, note: u8, key: Option<NoteKey>) -> String {
        match self {
            Part::PitchClass => pitch_class_name_in_key(note, key),
            Part::Octave => octave_text(note, key),
        }
    }

    /// Semitones one step moves the note.
    fn unit(self) -> i32 {
        match self {
            Part::PitchClass => 1,
            Part::Octave => 12,
        }
    }

    fn salt(self) -> &'static str {
        match self {
            Part::PitchClass => "pitch_class",
            Part::Octave => "octave",
        }
    }
}

fn octave_of(note: u8) -> i32 {
    i32::from(note) / 12 - 1
}

/// The octave `note_name_in_key` prints ("3" for B#3, which sounds as C4).
fn octave_text(note: u8, key: Option<NoteKey>) -> String {
    let name = note_name_in_key(note, key);
    let at = name
        .find(|c: char| c.is_ascii_digit() || c == '-')
        .unwrap_or(name.len());
    name[at..].to_string()
}

/// The note `text` makes in `part`'s box of `note`, if it is valid, within `range` and a
/// change.
fn typed(
    text: &str,
    part: Part,
    note: u8,
    range: &RangeInclusive<u8>,
    key: Option<NoteKey>,
) -> Option<u8> {
    let text = text.trim();
    let candidate = match part {
        Part::PitchClass => {
            let pc = (0..12u8).position(|pc| {
                pitch_class_name_in_key(60 + pc, key).eq_ignore_ascii_case(text)
                    || NOTE_NAMES[pc as usize].eq_ignore_ascii_case(text)
            })?;
            (octave_of(note) + 1) * 12 + pc as i32
        }
        Part::Octave => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            // The octave as printed, so a B#3 types as 3 although it sounds in octave 4.
            let wanted = text.trim_start_matches('+');
            i32::from((0..=127u8).find(|&n| n % 12 == note % 12 && octave_text(n, key) == wanted)?)
        }
    };
    let candidate = u8::try_from(candidate).ok()?;
    (range.contains(&candidate) && candidate != note).then_some(candidate)
}

/// `note` moved `steps` places in `part`'s box, held within `range`.
fn stepped(note: u8, part: Part, steps: i32, range: &RangeInclusive<u8>) -> u8 {
    let moved = i32::from(note) + steps * part.unit();
    moved.clamp(i32::from(*range.start()), i32::from(*range.end())) as u8
}

enum BoxEvent {
    Typed(String),
    Steps(i32, GestureEdge),
}

/// The two boxes in `size` together; a new note within `range` if one was chosen this
/// frame. `id` must be unique per selector.
#[allow(dead_code)] // for callers that need no undo gesture; the Schrittmacher folds drags
pub(crate) fn note_selector(
    ui: &mut egui::Ui,
    id: egui::Id,
    note: u8,
    range: RangeInclusive<u8>,
    size: egui::Vec2,
    key: Option<NoteKey>,
) -> Option<u8> {
    note_selector_edit(ui, id, note, range, size, key).map(|(note, _)| note)
}

/// [`note_selector`] with how the change was reached: a drag is one `Begin` then
/// `Continue`s, so a caller can fold it into one undo step.
pub(crate) fn note_selector_edit(
    ui: &mut egui::Ui,
    id: egui::Id,
    note: u8,
    range: RangeInclusive<u8>,
    size: egui::Vec2,
    key: Option<NoteKey>,
) -> Option<(u8, GestureEdge)> {
    let note = note.clamp(*range.start(), *range.end());
    let pitch_width = (size.x * 0.58).round();
    let sizes = [
        egui::vec2(pitch_width, size.y),
        egui::vec2(size.x - pitch_width, size.y),
    ];
    let mut result = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            for (part, size) in [Part::PitchClass, Part::Octave].into_iter().zip(sizes) {
                let event = part_box(ui, id.with(part.salt()), part, note, &range, size, key);
                result = result.or(match event {
                    Some(BoxEvent::Typed(text)) => {
                        typed(&text, part, note, &range, key).map(|n| (n, GestureEdge::Instant))
                    }
                    Some(BoxEvent::Steps(steps, edge)) => {
                        let moved = stepped(note, part, steps, &range);
                        (moved != note).then_some((moved, edge))
                    }
                    None => None,
                });
            }
        });
    });
    result
}

/// One box: a painted label that drags and scrolls, or, after a click, a text edit.
fn part_box(
    ui: &mut egui::Ui,
    id: egui::Id,
    part: Part,
    note: u8,
    range: &RangeInclusive<u8>,
    size: egui::Vec2,
    key: Option<NoteKey>,
) -> Option<BoxEvent> {
    let shown = part.text(note, key);
    let editing_id = id.with("editing");
    let fresh_id = id.with("fresh");
    let buffer_id = id.with("buffer");
    let editing: bool = ui.memory(|m| m.data.get_temp(editing_id)).unwrap_or(false);

    if editing {
        let fresh: bool = ui.memory(|m| m.data.get_temp(fresh_id)).unwrap_or(false);
        let edit_id = id.with("edit");
        let mut buffer: String = ui
            .memory(|m| m.data.get_temp(buffer_id))
            .unwrap_or_else(|| shown.clone());
        if fresh {
            ui.memory_mut(|m| {
                m.request_focus(edit_id);
                m.data.remove::<bool>(fresh_id);
            });
        }
        let response = ui.add_sized(
            size,
            egui::TextEdit::singleline(&mut buffer)
                .id(edit_id)
                .char_limit(2)
                .horizontal_align(egui::Align::Center),
        );
        if fresh {
            select_all_text(ui.ctx(), edit_id, buffer.chars().count());
        }
        if response.lost_focus() {
            let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.memory_mut(|m| {
                m.data.insert_temp(editing_id, false);
                m.data.remove::<String>(buffer_id);
            });
            return (!escaped).then_some(BoxEvent::Typed(buffer));
        }
        ui.memory_mut(|m| m.data.insert_temp(buffer_id, buffer));
        return None;
    }

    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let response =
        response.on_hover_text("Click to type a note, or drag or scroll to step through the notes");
    let visuals = ui.visuals();
    let stroke = if response.hovered() || response.dragged() {
        visuals.widgets.hovered.bg_stroke
    } else {
        visuals.widgets.inactive.bg_stroke
    };
    ui.painter()
        .rect(rect, 2.0, visuals.extreme_bg_color, stroke);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        &shown,
        egui::TextStyle::Body.resolve(ui.style()),
        visuals.text_color(),
    );

    if response.clicked() {
        ui.memory_mut(|m| {
            m.data.insert_temp(editing_id, true);
            m.data.insert_temp(fresh_id, true);
            m.data.insert_temp(buffer_id, shown);
        });
        ui.ctx().request_repaint();
        return None;
    }

    let acc_id = id.with("acc");
    let open_id = id.with("open");
    let mut event = None;
    if response.dragged() {
        // The knob's pace: a full travel is `1 / DRAG_FRACTION_PER_PIXEL` pixels, shared
        // by this box's values.
        let pixels_per_step = 1.0 / DRAG_FRACTION_PER_PIXEL / part.values(range) as f32;
        let mut acc: f32 = ui.memory(|m| m.data.get_temp(acc_id)).unwrap_or(0.0);
        acc -= response.drag_delta().y;
        let steps = (acc / pixels_per_step).trunc();
        acc -= steps * pixels_per_step;
        ui.memory_mut(|m| m.data.insert_temp(acc_id, acc));
        if steps != 0.0 {
            let was_open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
            let edge = if was_open {
                GestureEdge::Continue
            } else {
                GestureEdge::Begin
            };
            ui.memory_mut(|m| m.data.insert_temp(open_id, true));
            event = Some(BoxEvent::Steps(steps as i32, edge));
        }
    } else {
        ui.memory_mut(|m| {
            m.data.remove::<f32>(acc_id);
            m.data.remove::<bool>(open_id);
        });
    }
    if response.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            event = Some(BoxEvent::Steps(
                scroll.signum() as i32,
                GestureEdge::Instant,
            ));
        }
        claim_wheel(ui);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANGE: RangeInclusive<u8> = 12..=119;
    const SIZE: egui::Vec2 = egui::vec2(50.0, 20.0);
    const ORIGIN: egui::Pos2 = egui::pos2(20.0, 20.0);

    #[test]
    fn typed_pitch_classes_are_case_insensitive_and_keep_the_octave() {
        // D#3 is 51; typing "a" makes A3.
        assert_eq!(typed("a", Part::PitchClass, 51, &RANGE, None), Some(57));
        assert_eq!(typed(" c# ", Part::PitchClass, 51, &RANGE, None), Some(49));
        assert_eq!(typed("H", Part::PitchClass, 51, &RANGE, None), None);
        assert_eq!(typed("", Part::PitchClass, 51, &RANGE, None), None);
        assert_eq!(
            typed("D#", Part::PitchClass, 51, &RANGE, None),
            None,
            "no change"
        );
    }

    #[test]
    fn typed_octaves_keep_the_pitch_class_and_stay_in_range() {
        assert_eq!(typed("4", Part::Octave, 51, &RANGE, None), Some(63));
        assert_eq!(typed("0", Part::Octave, 51, &RANGE, None), Some(15));
        assert_eq!(typed("8", Part::Octave, 51, &RANGE, None), Some(111));
        assert_eq!(typed("9", Part::Octave, 51, &RANGE, None), None, "above B8");
        assert_eq!(
            typed("-1", Part::Octave, 51, &RANGE, None),
            None,
            "below C0"
        );
        assert_eq!(typed("x", Part::Octave, 51, &RANGE, None), None);
        assert_eq!(typed("123", Part::Octave, 51, &RANGE, None), None);
    }

    #[test]
    fn stepping_clamps_at_c0_and_b8() {
        assert_eq!(stepped(13, Part::PitchClass, -5, &RANGE), 12);
        assert_eq!(stepped(118, Part::PitchClass, 5, &RANGE), 119);
        assert_eq!(stepped(14, Part::Octave, -1, &RANGE), 12);
        assert_eq!(stepped(115, Part::Octave, 1, &RANGE), 119);
        assert_eq!(stepped(60, Part::Octave, 1, &RANGE), 72);
    }

    #[test]
    fn the_pitch_class_steps_through_b_into_the_next_octave() {
        assert_eq!(stepped(59, Part::PitchClass, 1, &RANGE), 60);
        assert_eq!(stepped(60, Part::PitchClass, -1, &RANGE), 59);
    }

    #[test]
    fn the_octave_box_counts_nine_values_in_the_schrittmacher_range() {
        assert_eq!(Part::Octave.values(&RANGE), 9);
        assert_eq!(Part::PitchClass.values(&RANGE), 12);
    }

    struct Harness {
        ctx: egui::Context,
        time: f64,
        note: u8,
    }

    impl Harness {
        fn new(note: u8) -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                note,
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> Option<(u8, GestureEdge)> {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 100.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut out = None;
            let note = self.note;
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_space(ORIGIN.y - ui.cursor().top());
                    ui.horizontal(|ui| {
                        ui.add_space(ORIGIN.x - ui.cursor().left());
                        out = note_selector_edit(ui, egui::Id::new("sel"), note, RANGE, SIZE, None);
                    });
                });
            });
            if let Some((n, _)) = out {
                self.note = n;
            }
            out
        }

        fn pitch_box(&self) -> egui::Pos2 {
            egui::pos2(ORIGIN.x + 10.0, ORIGIN.y + 10.0)
        }

        fn octave_box(&self) -> egui::Pos2 {
            egui::pos2(ORIGIN.x + SIZE.x - 8.0, ORIGIN.y + 10.0)
        }
    }

    fn primary(pressed: bool, pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn drag_up(h: &mut Harness, at: egui::Pos2, dy: f32) -> Vec<(u8, GestureEdge)> {
        let mut out = Vec::new();
        out.extend(h.frame(vec![egui::Event::PointerMoved(at)]));
        out.extend(h.frame(vec![primary(true, at)]));
        let mut pos = at;
        for _ in 0..8 {
            pos.y -= dy / 8.0;
            out.extend(h.frame(vec![egui::Event::PointerMoved(pos)]));
        }
        out.extend(h.frame(vec![primary(false, pos)]));
        out
    }

    #[test]
    fn a_drag_on_the_octave_box_steps_octaves_as_one_gesture() {
        let mut h = Harness::new(60);
        let at = h.octave_box();
        let edits = drag_up(&mut h, at, 60.0);
        assert!(!edits.is_empty());
        assert_eq!(edits[0].1, GestureEdge::Begin);
        assert!(edits[1..].iter().all(|e| e.1 == GestureEdge::Continue));
        assert!(
            h.note > 60 && (h.note - 60).is_multiple_of(12),
            "{}",
            h.note
        );
    }

    #[test]
    fn a_drag_on_the_pitch_box_steps_semitones() {
        let mut h = Harness::new(60);
        let at = h.pitch_box();
        drag_up(&mut h, at, 60.0);
        assert!(h.note > 60 && h.note < 72, "{}", h.note);
    }

    #[test]
    fn a_long_drag_clamps_at_b8() {
        let mut h = Harness::new(100);
        let at = h.octave_box();
        drag_up(&mut h, at, 400.0);
        assert_eq!(h.note, 119, "clamped at B8");
    }

    #[test]
    fn a_wheel_notch_steps_one_value() {
        let mut h = Harness::new(60);
        h.frame(vec![egui::Event::PointerMoved(h.octave_box())]);
        let edit = h.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(edit, Some((72, GestureEdge::Instant)));
        h.frame(vec![egui::Event::PointerMoved(h.pitch_box())]);
        let edit = h.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(edit, Some((71, GestureEdge::Instant)));
    }

    #[test]
    fn typing_a_pitch_class_and_pressing_enter_commits_it_and_junk_is_ignored() {
        let mut h = Harness::new(60);
        let at = h.pitch_box();
        h.frame(vec![egui::Event::PointerMoved(at)]);
        h.frame(vec![primary(true, at)]);
        h.frame(vec![primary(false, at)]);
        h.frame(Vec::new());
        h.frame(vec![egui::Event::Text("zz".to_string())]);
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        h.frame(vec![enter(true)]);
        h.frame(vec![enter(false)]);
        h.frame(Vec::new());
        assert_eq!(h.note, 60, "junk text leaves the note");

        h.frame(vec![primary(true, at)]);
        h.frame(vec![primary(false, at)]);
        h.frame(Vec::new());
        h.frame(vec![egui::Event::Text("g#".to_string())]);
        h.frame(vec![enter(true)]);
        let committed = h.frame(vec![enter(false)]);
        let _ = committed;
        h.frame(Vec::new());
        assert_eq!(h.note, 68);
    }
}
