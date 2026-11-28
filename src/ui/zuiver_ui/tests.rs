use super::*;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::ui::panel_probe::{find_text, walk};
use crate::ui::widgets::{BLACK_KEY, WHITE_KEY};

const RATE: u32 = 48_000;
/// D minor, as the plugin defaults.
const D_MINOR: u16 = 1717;
/// C major: C D E F G A B.
const C_MAJOR: u16 = 0b1010_1011_0101;
const WHITE_W: f32 = KEYBOARD_SIZE.x / 7.0;

fn slot() -> Arc<effects::EffectSlot> {
    probe_effect_slot("Zuiver", probe_controls())
}

fn control<'a>(slot: &'a effects::EffectSlot, name: &str) -> &'a effects::EffectControl {
    find(&slot.controls, name).unwrap()
}

fn notes_of(slot: &effects::EffectSlot) -> u16 {
    control(slot, "Notes").value.get() as u16
}

/// One panel in one egui context, drawn as the editor window draws it: inside an `EditScope`
/// whose edits a `ParamUndo` absorbs.
struct Rig {
    ctx: egui::Context,
    time: f64,
    slot: Arc<effects::EffectSlot>,
    undo: ParamUndo,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Rig {
    fn new() -> Self {
        Self::with(slot())
    }

    fn with(slot: Arc<effects::EffectSlot>) -> Self {
        let mut undo = ParamUndo::default();
        undo.bind(&slot.controls);
        let mut rig = Self {
            ctx: crate::fonts::context(),
            time: 0.0,
            slot,
            undo,
            shapes: Vec::new(),
        };
        rig.frame(vec![]);
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let (slot, undo) = (&self.slot, &mut self.undo);
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let gesture = GestureInput::from_ctx(ui.ctx());
                undo.frame(&slot.controls, gesture, || {
                    draw_panel(ui, slot, RATE, C_MAJOR);
                });
            });
        });
        self.shapes = out.shapes;
    }

    fn button(at: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_with(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![Self::button(at, button, true)]);
        self.frame(vec![Self::button(at, button, false)]);
        self.frame(vec![]);
    }

    fn click(&mut self, at: egui::Pos2) {
        self.click_with(at, egui::PointerButton::Primary);
    }

    fn text(&self, text: &str) -> egui::Rect {
        find_text(&self.shapes, text).unwrap_or_else(|| panic!("{text:?} was drawn"))
    }

    /// The keyboard's top left: the white keys are the only rects as tall as the strip.
    fn keyboard_origin(&self) -> egui::Pos2 {
        let mut origin = egui::pos2(f32::MAX, f32::MAX);
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if (r.rect.height() - KEYBOARD_SIZE.y).abs() < 0.01 {
                        origin = origin.min(r.rect.min);
                    }
                }
            });
        }
        assert!(origin.x < f32::MAX, "the keyboard was drawn");
        origin
    }

    /// Where to press for pitch class `pc` (white keys low, black keys high).
    fn key_pos(&self, pc: u8) -> egui::Pos2 {
        let origin = self.keyboard_origin();
        let (x, y) = key_geometry(pc);
        origin + egui::vec2(x, y)
    }

    fn key_fill(&self, pc: u8) -> egui::Color32 {
        let origin = self.keyboard_origin();
        let (x, _) = key_geometry(pc);
        let black = [1, 3, 6, 8, 10].contains(&pc);
        let centre = origin
            + egui::vec2(
                x,
                if black {
                    KEYBOARD_SIZE.y * 0.62 / 2.0
                } else {
                    KEYBOARD_SIZE.y / 2.0
                },
            );
        let mut fill = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.fill != egui::Color32::TRANSPARENT
                        && (r.rect.center().x - centre.x).abs() < 0.6
                        && (r.rect.center().y - centre.y).abs() < 0.6
                    {
                        fill = Some(r.fill);
                    }
                }
            });
        }
        fill.unwrap_or_else(|| panic!("key {pc} was drawn"))
    }

    fn undo_once(&mut self) -> bool {
        self.undo.undo(&self.slot.controls, None)
    }
}

/// A key's centre x on the strip and the y to press at.
fn key_geometry(pc: u8) -> (f32, f32) {
    match pc {
        0 => (0.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        2 => (1.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        4 => (2.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        5 => (3.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        7 => (4.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        9 => (5.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        11 => (6.5 * WHITE_W, 0.85 * KEYBOARD_SIZE.y),
        1 => (WHITE_W, 0.25 * KEYBOARD_SIZE.y),
        3 => (2.0 * WHITE_W, 0.25 * KEYBOARD_SIZE.y),
        6 => (4.0 * WHITE_W, 0.25 * KEYBOARD_SIZE.y),
        8 => (5.0 * WHITE_W, 0.25 * KEYBOARD_SIZE.y),
        10 => (6.0 * WHITE_W, 0.25 * KEYBOARD_SIZE.y),
        _ => unreachable!(),
    }
}

fn plain(pc: u8) -> egui::Color32 {
    if [1, 3, 6, 8, 10].contains(&pc) {
        BLACK_KEY
    } else {
        WHITE_KEY
    }
}

fn readout() -> ZuiverReadout {
    ZuiverReadout::default()
}

/// The target colour the keyboard takes from the window's visuals.
fn target() -> egui::Color32 {
    crate::fonts::context()
        .global_style()
        .visuals
        .selection
        .bg_fill
}

fn played() -> egui::Color32 {
    crate::theme::palette().midi_clip_fill
}

#[test]
fn keyboard_lights_held_and_lingering_notes() {
    let slot = slot();
    control(&slot, "Notes").value.set(f32::from(1u16 << 7)); // only G in the set
    let mut r = readout();
    r.held = 1 << 4; // E held
    r.latched = 1 << 11; // B latched
    r.lingering[2] = 128; // D fading, about half
    slot.readouts.set_zuiver(Some(r));
    let rig = Rig::with(slot);
    assert_eq!(rig.key_fill(4), played(), "a held key is the played colour");
    assert_eq!(
        rig.key_fill(11),
        WHITE_KEY.lerp_to_gamma(played(), LATCHED_SHARE),
        "a latched chord is steady"
    );
    assert_eq!(
        rig.key_fill(2),
        WHITE_KEY.lerp_to_gamma(played(), 128.0 / 255.0),
        "a lingering key fades by its share"
    );
    assert_ne!(rig.key_fill(2), rig.key_fill(4));
    // The set stays, dimmed behind the played notes.
    let dimmed = WHITE_KEY.lerp_to_gamma(target(), DIMMED_TARGET_SHARE);
    assert_eq!(rig.key_fill(7), dimmed);
    assert_eq!(rig.key_fill(0), WHITE_KEY, "everything else is plain");
}

#[test]
fn the_notes_set_is_lit_in_full_while_nothing_is_played() {
    let slot = slot();
    control(&slot, "Notes").value.set(f32::from(1u16 << 7));
    slot.readouts.set_zuiver(Some(readout()));
    let rig = Rig::with(slot);
    assert_eq!(rig.key_fill(7), WHITE_KEY.lerp_to_gamma(target(), 1.0));
    assert_eq!(rig.key_fill(5), WHITE_KEY);
}

#[test]
fn nothing_lights_with_midi_off() {
    let slot = slot();
    control(&slot, "MIDI").value.set(0.0);
    // Whatever was published before the switch must not show.
    let mut r = readout();
    r.held = 1 << 4;
    r.latched = 1 << 11;
    r.lingering[2] = 200;
    slot.readouts.set_zuiver(Some(r));
    let rig = Rig::with(slot);
    for pc in [2, 4, 11] {
        assert_ne!(rig.key_fill(pc), played(), "pc {pc}");
    }
    assert_eq!(
        rig.key_fill(4),
        WHITE_KEY.lerp_to_gamma(target(), 1.0).max_if_in_set(4)
    );
}

/// Test helper: a key not in the set stays plain, one in it is the target colour.
trait InSet {
    fn max_if_in_set(self, pc: u8) -> egui::Color32;
}

impl InSet for egui::Color32 {
    fn max_if_in_set(self, pc: u8) -> egui::Color32 {
        if D_MINOR >> pc & 1 != 0 {
            self
        } else {
            plain(pc)
        }
    }
}

#[test]
fn left_click_toggles_a_note_and_right_click_removes_it() {
    let mut rig = Rig::new();
    assert_eq!(notes_of(&rig.slot), D_MINOR);
    // B (pc 11) is not in D minor: a left click turns it on, a second one off.
    rig.click(rig.key_pos(11));
    assert_eq!(notes_of(&rig.slot), D_MINOR | 1 << 11);
    rig.click(rig.key_pos(11));
    assert_eq!(notes_of(&rig.slot), D_MINOR);
    // A right click removes D (pc 2) and does nothing to a note that is not there.
    rig.click_with(rig.key_pos(2), egui::PointerButton::Secondary);
    assert_eq!(notes_of(&rig.slot), D_MINOR & !(1 << 2));
    rig.click_with(rig.key_pos(2), egui::PointerButton::Secondary);
    assert_eq!(notes_of(&rig.slot), D_MINOR & !(1 << 2));
    // A black key too: Bb (pc 10).
    rig.click(rig.key_pos(10));
    assert_eq!(notes_of(&rig.slot), D_MINOR & !(1 << 2) & !(1 << 10));
}

#[test]
fn each_keyboard_gesture_is_one_undo_step() {
    let mut rig = Rig::new();
    rig.click(rig.key_pos(11));
    rig.click_with(rig.key_pos(2), egui::PointerButton::Secondary);
    assert!(rig.undo_once());
    assert_eq!(notes_of(&rig.slot), D_MINOR | 1 << 11, "the removal only");
    assert!(rig.undo_once());
    assert_eq!(notes_of(&rig.slot), D_MINOR, "the toggle only");
    assert!(!rig.undo_once(), "nothing older");
}

fn pill_pos(rig: &Rig, label: &str) -> egui::Pos2 {
    rig.text(label).center()
}

fn midi_on(slot: &effects::EffectSlot) -> bool {
    control(slot, "MIDI").value.get() >= 0.5
}

#[test]
fn fixed_and_from_midi_are_the_midi_parameter() {
    let mut rig = Rig::new();
    assert!(midi_on(&rig.slot), "From midi is the plugin's default");
    rig.click(pill_pos(&rig, FIXED_LABEL));
    assert!(!midi_on(&rig.slot));
    rig.click(pill_pos(&rig, FROM_MIDI_LABEL));
    assert!(midi_on(&rig.slot));
    assert!(rig.undo_once(), "one undo step for the second click");
    assert!(!midi_on(&rig.slot));
    assert!(rig.undo_once(), "one for the first");
    assert!(midi_on(&rig.slot));
    assert!(!rig.undo_once());
    // A click on the one already chosen writes nothing.
    rig.click(pill_pos(&rig, FROM_MIDI_LABEL));
    assert!(!rig.undo_once());
}

#[test]
fn a_right_click_on_fixed_brings_back_the_song_key() {
    let mut rig = Rig::new();
    rig.click_with(pill_pos(&rig, FIXED_LABEL), egui::PointerButton::Secondary);
    assert_eq!(notes_of(&rig.slot), C_MAJOR);
    assert!(midi_on(&rig.slot), "the right-click only resets the notes");
    assert!(rig.undo_once(), "one undo step");
    assert_eq!(notes_of(&rig.slot), D_MINOR, "the previous set, exactly");
    assert!(!rig.undo_once());
    // The same with Fixed chosen.
    rig.click(pill_pos(&rig, FIXED_LABEL));
    rig.click_with(pill_pos(&rig, FIXED_LABEL), egui::PointerButton::Secondary);
    assert_eq!(notes_of(&rig.slot), C_MAJOR);
    assert!(!midi_on(&rig.slot));
}

#[test]
fn from_song_and_all_keys_are_gone() {
    let rig = Rig::new();
    for gone in ["From song", "All keys"] {
        assert!(find_text(&rig.shapes, gone).is_none(), "{gone}");
    }
}

#[test]
fn the_key_labels_have_no_octave_digit() {
    let rig = Rig::new();
    rig.text("C");
    let mut labels = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                labels.push(t.galley.text().to_string());
            }
        });
    }
    assert!(!labels.iter().any(|l| l == "C4"), "{labels:?}");
    let named_note = |l: &String| {
        l.len() > 1
            && l.starts_with(|c| ('A'..='G').contains(&c))
            && l.ends_with(|c: char| c.is_ascii_digit())
    };
    assert!(!labels.iter().any(named_note), "{labels:?}");
}

/// Every text shape, as (text, rect).
fn texts(rig: &Rig) -> Vec<(String, egui::Rect)> {
    let mut all = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                all.push((t.galley.text().to_string(), rect));
            }
        });
    }
    all
}

#[test]
fn no_text_stands_right_of_the_keyboard() {
    for (notes, midi, voiced) in [
        (D_MINOR, 1.0, false),
        (D_MINOR, 1.0, true),
        (0, 1.0, true),
        (0, 0.0, false),
        (D_MINOR, 0.0, true),
    ] {
        let slot = slot();
        control(&slot, "Notes").value.set(f32::from(notes));
        control(&slot, "MIDI").value.set(midi);
        let mut r = readout();
        r.voiced = voiced;
        r.heard_hz = 220.0;
        r.output_hz = if notes == 0 { 0.0 } else { 220.0 };
        slot.readouts.set_zuiver(Some(r));
        let rig = Rig::with(slot);
        let keyboard = rig.keyboard_origin().x + KEYBOARD_SIZE.x;
        let speed = rig.text("Speed");
        let between: Vec<_> = texts(&rig)
            .into_iter()
            .filter(|(_, rect)| {
                rect.left() >= keyboard
                    && rect.right() <= speed.left()
                    && rect.center().y < speed.bottom()
            })
            .collect();
        assert!(between.is_empty(), "{notes} {midi} {voiced}: {between:?}");
        for (text, _) in texts(&rig) {
            for old in ["heard", "live keys ignored", "nothing corrected"] {
                assert!(!text.contains(old), "{text:?}");
            }
        }
    }
}

/// The weak grey of the dim triangle and the accent of the bright one.
fn dim_colour() -> egui::Color32 {
    crate::fonts::context()
        .global_style()
        .visuals
        .weak_text_color()
}

/// The x of the apex of each closed three-point path filled with `colour`.
fn triangle_apexes(rig: &Rig, colour: egui::Color32) -> Vec<(f32, f32)> {
    let mut found = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Path(p) = shape {
                if p.closed && p.points.len() == 3 && p.fill == colour {
                    let apex = p.points.iter().min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
                    found.push((apex.x, apex.y));
                }
            }
        });
    }
    found
}

/// The one triangle of `colour`, as its apex x measured in cells from the left of the scale
/// (a pitch class k is at k + 0.5).
fn triangle_cells(rig: &Rig, colour: egui::Color32) -> Option<f32> {
    let found = triangle_apexes(rig, colour);
    assert!(found.len() <= 1, "{found:?}");
    let cell = KEYBOARD_SIZE.x / 12.0;
    found
        .first()
        .map(|(x, _)| (x - rig.keyboard_origin().x) / cell)
}

/// `hz` of the note `pc` (0 = C, in the octave of A3 for 9) plus `cents`.
fn hz_at(pc: f32, cents: f32) -> f32 {
    let midi = 57.0 - 9.0 + pc + cents / 100.0;
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

fn rig_with_pitches(heard_hz: f32, output_hz: f32) -> Rig {
    let slot = slot();
    let mut r = readout();
    r.voiced = true;
    r.heard_hz = heard_hz;
    r.output_hz = output_hz;
    slot.readouts.set_zuiver(Some(r));
    Rig::with(slot)
}

#[test]
fn the_dim_triangle_sits_at_the_measured_pitch_to_the_cent() {
    let at = |hz: f32| triangle_cells(&rig_with_pitches(hz, 0.0), dim_colour()).unwrap();
    let a_centre = at(hz_at(9.0, 0.0));
    assert!(
        (a_centre - 9.5).abs() < 0.01,
        "A is at the centre of its cell: {a_centre}"
    );
    assert!(
        (at(hz_at(9.0, 20.0)) - a_centre - 0.2).abs() < 0.01,
        "20 cents sharp"
    );
    assert!((at(hz_at(9.0, -50.0)) - 9.0).abs() < 0.01, "halfway to G#");
    // Octaves fold to one place.
    for octave in [0.25, 0.5, 2.0, 4.0] {
        let x = at(hz_at(9.0, 20.0) * octave);
        assert!((x - a_centre - 0.2).abs() < 0.01, "octave {octave}: {x}");
    }
    // B plus 60 cents is just left of C's centre, at the left end.
    let wrapped = at(hz_at(11.0, 60.0));
    assert!((wrapped - 0.1).abs() < 0.01, "{wrapped}");
    // Nothing else (the bright one) is drawn with no output pitch.
    assert!(triangle_cells(&rig_with_pitches(hz_at(9.0, 0.0), 0.0), target()).is_none());
}

#[test]
fn the_bright_triangle_sits_at_the_output_pitch() {
    let heard = hz_at(9.0, -40.0);
    let bright = |output: f32| triangle_cells(&rig_with_pitches(heard, output), target()).unwrap();
    let dim = triangle_cells(&rig_with_pitches(heard, hz_at(9.0, 0.0)), dim_colour()).unwrap();
    assert!((dim - 9.1).abs() < 0.01, "{dim}");
    assert!(
        (bright(hz_at(9.0, 0.0)) - 9.5).abs() < 0.01,
        "fully corrected: at A"
    );
    assert!((bright(hz_at(9.0, -20.0)) - 9.3).abs() < 0.01, "halfway");
    assert!(
        (bright(heard) - dim).abs() < 0.01,
        "no correction: on the dim one"
    );
    // Across the wrap each triangle is at its own place.
    let rig = rig_with_pitches(hz_at(11.0, 30.0), hz_at(11.0, 60.0));
    let (dim, bright) = (
        triangle_cells(&rig, dim_colour()).unwrap(),
        triangle_cells(&rig, target()).unwrap(),
    );
    assert!((dim - 11.8).abs() < 0.01, "{dim}");
    assert!((bright - 0.1).abs() < 0.01, "{bright}");
}

#[test]
fn the_triangles_hide_when_unvoiced_and_the_bright_one_when_nothing_is_corrected() {
    let slot = slot();
    let mut r = readout();
    r.heard_hz = hz_at(9.0, -10.0);
    r.output_hz = hz_at(9.0, 0.0);
    // Pitches left behind with no voice are not drawn.
    slot.readouts.set_zuiver(Some(r));
    let rig = Rig::with(slot.clone());
    assert!(triangle_apexes(&rig, dim_colour()).is_empty());
    assert!(triangle_apexes(&rig, target()).is_empty());
    // No readout at all.
    slot.readouts.set_zuiver(None);
    let rig = Rig::with(slot.clone());
    assert!(triangle_apexes(&rig, dim_colour()).is_empty());
    // Voiced with nothing to pull to: the dim one only.
    r.voiced = true;
    r.output_hz = 0.0;
    slot.readouts.set_zuiver(Some(r));
    control(&slot, "Notes").value.set(0.0);
    let rig = Rig::with(slot);
    assert_eq!(triangle_apexes(&rig, dim_colour()).len(), 1);
    assert!(triangle_apexes(&rig, target()).is_empty());
}

#[test]
fn the_triangles_hang_under_the_scale_under_the_keyboard() {
    let rig = rig_with_pitches(hz_at(9.0, 0.0), hz_at(9.0, 0.0));
    let keyboard_bottom = rig.keyboard_origin().y + KEYBOARD_SIZE.y;
    let (_, y) = triangle_apexes(&rig, dim_colour())[0];
    assert!(
        y > keyboard_bottom + SCALE_TICK_HEIGHT,
        "{y} vs {keyboard_bottom}"
    );
}

#[test]
fn the_notes_pane_reads_pills_keyboard_knobs_from_left_to_right() {
    let rig = Rig::new();
    let fixed = rig.text(FIXED_LABEL);
    let keyboard = rig.keyboard_origin().x;
    let speed = rig.text("Speed");
    let amount = rig.text("Amount");
    let linger = rig.text("Linger");
    assert!(
        fixed.right() < keyboard,
        "the pills are left of the keyboard"
    );
    assert!(
        keyboard + KEYBOARD_SIZE.x < speed.left(),
        "the knobs are right of it"
    );
    assert!(speed.right() < amount.left() && amount.right() < linger.left());
    let from_midi = rig.text(FROM_MIDI_LABEL);
    assert!(fixed.center().y < from_midi.center().y, "stacked");
}
#[test]
fn speed_is_drawn_log_like_and_zero_is_reachable() {
    let slot = slot();
    let speed = control(&slot, "Speed");
    let taper = SPEED_FORMAT.taper();
    let at = taper.position_of(25.0, speed.min(), speed.max());
    assert!((0.33..0.67).contains(&at), "25 ms sits at {at}");
    assert_eq!(taper.value_at(0.0, speed.min(), speed.max()), 0.0);
    assert!((taper.value_at(1.0, speed.min(), speed.max()) - 400.0).abs() < 0.01);
    assert_eq!(
        tapered_knob_format("Speed").map(KnobFormat::taper),
        Some(taper)
    );
    assert!(tapered_knob_format("Amount").is_none());
}

#[test]
fn tapered_knobs_match_the_panel() {
    let slot = slot();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_ZUIVER_ID,
        false,
        &slot.controls,
        |ui| {
            draw_panel(ui, &slot, RATE, C_MAJOR);
        },
    );
}

#[test]
fn linger_is_a_plain_millisecond_knob_and_reads_latch_at_the_top() {
    assert_eq!(show_linger(250.0), "250 ms");
    assert_eq!(show_linger(1989.0), "1989 ms");
    assert_eq!(show_linger(1990.0), "Latch");
    assert_eq!(show_linger(LINGER_MAX_MS), "Latch");
    let slot = slot();
    let linger = control(&slot, "Linger");
    assert_eq!(
        (linger.min(), linger.max(), linger.default()),
        (0.0, 2000.0, 250.0)
    );
    assert!(
        tapered_knob_format("Linger").is_none(),
        "default knob travel"
    );
    let taper = LINGER_FORMAT.taper();
    assert!((taper.position_of(1000.0, 0.0, 2000.0) - 0.5).abs() < 1e-4);
    let rig = Rig::with(slot.clone());
    // The old sixteenths text and the millisecond line under the switch are gone.
    for (text, _) in texts(&rig) {
        assert!(!text.contains("/16") && !text.starts_with("= "), "{text:?}");
    }
    linger.value.set(LINGER_MAX_MS);
    assert_eq!(LINGER_FORMAT.display(linger.value.get()), "Latch");
}

/// The colours the text `text` is drawn in.
fn text_colours(rig: &Rig, text: &str) -> Vec<(Option<egui::Color32>, egui::Color32)> {
    let mut found = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == text {
                    found.push((t.override_text_color, t.fallback_color));
                }
            }
        });
    }
    found
}

#[test]
fn linger_is_dimmed_while_fixed() {
    let mut rig = Rig::new();
    let on = text_colours(&rig, "Linger");
    let speed_on = text_colours(&rig, "Speed");
    control(&rig.slot, "MIDI").value.set(0.0);
    rig.frame(vec![]);
    assert_ne!(text_colours(&rig, "Linger"), on, "Linger looks inactive");
    assert_eq!(text_colours(&rig, "Speed"), speed_on, "Speed does not");
    // And takes no input: a double-click leaves it where it is.
    let linger = control(&rig.slot, "Linger").clone();
    linger.value.set(900.0);
    rig.frame(vec![]);
    let at = knob_below(&rig, "Linger");
    rig.time += 1.0;
    rig.frame(vec![egui::Event::PointerMoved(at)]);
    for pressed in [true, false, true, false] {
        rig.frame(vec![Rig::button(at, egui::PointerButton::Primary, pressed)]);
    }
    rig.frame(vec![]);
    assert_eq!(linger.value.get(), 900.0);
}
/// The centre of the knob drawn just below `label`'s text.
fn knob_below(rig: &Rig, label: &str) -> egui::Pos2 {
    let label = rig.text(label);
    nearest_knob(rig, |c| {
        let below = c.y > label.bottom() && c.y < label.bottom() + 40.0;
        below.then(|| (c.x - label.center().x).abs())
    })
}

/// The centre of the knob drawn at the right of `label`'s text, on its row.
fn knob_beside(rig: &Rig, label: &str) -> egui::Pos2 {
    let label = rig.text(label);
    nearest_knob(rig, |c| {
        let beside = c.x > label.right() && (c.y - label.center().y).abs() < 8.0;
        beside.then(|| c.x - label.right())
    })
}

fn nearest_knob(rig: &Rig, distance: impl Fn(egui::Pos2) -> Option<f32>) -> egui::Pos2 {
    let mut best: Option<(f32, egui::Pos2)> = None;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill != egui::Color32::BLACK {
                    return;
                }
                if let Some(d) = distance(c.center) {
                    if best.is_none_or(|(b, _)| d < b) {
                        best = Some((d, c.center));
                    }
                }
            }
        });
    }
    best.expect("a knob there").1
}

/// Each knob: its parameter, the label drawn with it, and whether the label is above it (the
/// three main knobs and Voice) or at its left (the Feel rows).
const KNOBS: [(&str, &str, bool); 7] = [
    ("Speed", "Speed", true),
    ("Amount", "Amount", true),
    ("Linger", "Linger", true),
    ("Character", "Voice", true),
    ("Humanize", "Humanize", false),
    ("Vibrato", "Vibrato", false),
    ("Hold", "Hold", false),
];

fn knob_centre(rig: &Rig, label: &str, above: bool) -> egui::Pos2 {
    if above {
        knob_below(rig, label)
    } else {
        knob_beside(rig, label)
    }
}

#[test]
fn double_click_resets_every_knob() {
    let mut rig = Rig::new();
    for (name, label, above) in KNOBS {
        let control = control(&rig.slot, name).clone();
        let moved = control.default() + 0.3 * (control.max() - control.default());
        control.value.set(moved);
        rig.frame(vec![]);
        let at = knob_centre(&rig, label, above);
        // Past egui's double-click window since the last knob.
        rig.time += 1.0;
        rig.frame(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false, true, false] {
            rig.frame(vec![Rig::button(at, egui::PointerButton::Primary, pressed)]);
        }
        rig.frame(vec![]);
        assert_eq!(control.value.get(), control.default(), "{name}");
    }
}

#[test]
fn right_click_opens_the_value_box() {
    let mut rig = Rig::new();
    let salt = Arc::as_ptr(&rig.slot) as usize;
    for (name, label, above) in KNOBS {
        let at = knob_centre(&rig, label, above);
        rig.click_with(at, egui::PointerButton::Secondary);
        let editing = rig.ctx.memory(|m| {
            m.data
                .get_temp::<bool>(egui::Id::new((salt, name)).with("editing"))
                .unwrap_or(false)
        });
        assert!(editing, "{name}");
        rig.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
}

#[test]
fn mode_is_two_stacked_pills_with_the_latency_under_them() {
    let slot = slot();
    slot.latency
        .store(1440, std::sync::atomic::Ordering::Relaxed);
    let rig = Rig::with(slot);
    let (fast, precise) = (rig.text("Fast"), rig.text("Precise"));
    let latency = rig.text("latency 30 ms");
    assert!(fast.bottom() <= precise.top(), "Fast above Precise");
    assert!(precise.bottom() <= latency.top(), "the latency under both");
    assert!(
        (fast.center().x - precise.center().x).abs() < 1.0,
        "one column"
    );
    let keyboard_bottom = rig.keyboard_origin().y + KEYBOARD_SIZE.y;
    assert!(fast.top() > keyboard_bottom, "below the Notes pane");
}

#[test]
fn feel_has_voice_on_the_left_and_three_label_left_rows_on_the_right() {
    let rig = Rig::new();
    let voice = rig.text("Voice");
    let rows = ["Humanize", "Vibrato", "Hold"].map(|r| rig.text(r));
    let voice_knob = knob_below(&rig, "Voice");
    assert!(voice_knob.y > voice.bottom(), "the label above its knob");
    for row in rows {
        assert!(voice.center().x < row.left(), "Voice is the left column");
        assert!(voice_knob.x < row.left());
    }
    assert!(rows[0].bottom() <= rows[1].top() && rows[1].bottom() <= rows[2].top());
    for (name, row) in ["Humanize", "Vibrato", "Hold"].into_iter().zip(rows) {
        let knob = knob_beside(&rig, name);
        assert!(
            knob.x > row.right(),
            "{name}: the knob at the right of its label"
        );
        assert!((knob.y - row.center().y).abs() < 4.0, "{name}: on its row");
    }
    // Under the Mode pane's row, in the same row of panes.
    assert!((rig.text("Fast").top() - rows[0].top()).abs() < 40.0);
}

#[test]
fn mode_change_asks_for_one_restart() {
    use crate::plugin_readouts::ATTENTION_RESTART;
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Zuiver pitch-correct")
    else {
        eprintln!("skipping: Slim Zuiver pitch-correct not found by scan_plugins");
        return;
    };
    let (mut effect, controls) =
        crate::clap_host::instantiate(&info, RATE, 256).expect("Zuiver loads");
    let readouts = effect
        .as_any_mut()
        .downcast_mut::<crate::clap_host::ClapEffect>()
        .expect("a real ClapEffect")
        .readouts();
    let slot = effects::EffectSlot::new(
        "Zuiver".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        Box::new(effects::NoopEffect),
        None,
    );
    let mut rig = Rig::with(slot);
    let blocks = |effect: &mut Box<dyn effects::Effect>, n: usize| {
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        crate::audio_role::run_as_audio_role(|| {
            for _ in 0..n {
                let mut buffer = vec![0.0f32; 512];
                effect.set_transport(&transport, 0);
                effect.process(&mut buffer, 2, RATE);
            }
        });
    };
    blocks(&mut effect, 4);
    assert!(
        !readouts.take_attention_bit(ATTENTION_RESTART),
        "no change, no restart"
    );
    rig.click(pill_pos(&rig, "Precise"));
    assert_eq!(control(&rig.slot, "Mode").value.get(), 1.0);
    // Choosing the mode already in effect writes nothing and asks nothing.
    rig.click(pill_pos(&rig, "Precise"));
    blocks(&mut effect, 8);
    assert!(
        readouts.take_attention_bit(ATTENTION_RESTART),
        "one restart asked"
    );
    blocks(&mut effect, 8);
    assert!(
        !readouts.take_attention_bit(ATTENTION_RESTART),
        "and only one"
    );
    assert!(rig.undo_once(), "the pick is one undo step");
    assert_eq!(control(&rig.slot, "Mode").value.get(), 0.0);
}

#[test]
fn every_pill_is_borderless() {
    let slot = slot();
    crate::ui::panel_probe::assert_pills_are_borderless(4, |ui| {
        draw_panel(ui, &slot, RATE, C_MAJOR);
    });
}

#[test]
fn every_heading_rule_fits_inside_its_pane() {
    let slot = slot();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel(ui, &slot, RATE, C_MAJOR);
    });
    assert_eq!(rules, 3, "Notes, Mode and Feel");
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin(
        "Slim Zuiver pitch-correct",
        &probe_controls(),
    );
}

/// The panel's measured size before the Fixed / From midi rework.
const SIZE_BEFORE: egui::Vec2 = egui::vec2(459.0, 249.0);

#[test]
fn the_measured_size_covers_every_state_the_panel_takes() {
    let measured = measure_panel_size();
    eprintln!("zuiver panel measured {measured:?} (before {SIZE_BEFORE:?})");
    assert!(
        measured.x <= SIZE_BEFORE.x && measured.y <= SIZE_BEFORE.y,
        "{measured:?} is larger than the panel it replaces, {SIZE_BEFORE:?}"
    );
    let size_with = |notes: f32, midi: f32, voiced: bool, latency: u32| {
        let slot = slot();
        control(&slot, "Notes").value.set(notes);
        control(&slot, "MIDI").value.set(midi);
        slot.latency
            .store(latency, std::sync::atomic::Ordering::Relaxed);
        let mut r = readout();
        r.voiced = voiced;
        r.heard_hz = 233.0;
        r.output_hz = 233.08;
        slot.readouts.set_zuiver(Some(r));
        crate::ui::panel_probe::probe_frame(|ui| draw_panel(ui, &slot, RATE, 0))
    };
    for notes in [1717.0, 0.0, 4095.0] {
        for (midi, voiced) in [(1.0, false), (1.0, true), (0.0, false), (0.0, true)] {
            for latency in [0, 1440, 5136] {
                let size = size_with(notes, midi, voiced, latency);
                assert!(
                    size.x <= measured.x && size.y <= measured.y,
                    "{size:?} in a window of {measured:?} (notes {notes}, midi {midi}, \
                     voiced {voiced}, latency {latency})"
                );
            }
        }
    }
}

#[test]
fn the_panel_is_as_big_as_the_other_bundled_panels() {
    let size = measure_panel_size();
    let others = [
        ("Delay", crate::ui::delay_ui::measure_panel_size()),
        ("Reverb", crate::ui::reverb_ui::measure_panel_size()),
        ("Compressor", crate::ui::compressor_ui::measure_panel_size()),
        ("Limiter", crate::ui::limiter_ui::measure_panel_size()),
        ("Chorus", crate::ui::chorus_ui::measure_panel_size()),
        (
            "Transient Shaper",
            crate::ui::transient_shaper_ui::measure_panel_size(),
        ),
    ];
    eprintln!("zuiver panel {size:?}; others {others:?}");
    let tallest = others.iter().map(|o| o.1.y).fold(0.0, f32::max);
    let widest = others.iter().map(|o| o.1.x).fold(0.0, f32::max);
    assert!(size.y <= tallest && size.x <= widest, "{size:?}");
}

#[test]
fn the_kind_is_recognised_by_its_plugin_id() {
    assert_eq!(
        effects::BundledEffectKind::from_plugin_id(crate::BUNDLED_ZUIVER_ID),
        Some(effects::BundledEffectKind::Zuiver)
    );
}
