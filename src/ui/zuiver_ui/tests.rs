use super::*;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::ui::panel_probe::{find_text, walk};
use crate::ui::widgets::{BLACK_KEY, WHITE_KEY};

const RATE: u32 = 48_000;
const TEMPO: f32 = 120.0;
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
                    draw_panel(ui, slot, RATE, TEMPO, C_MAJOR);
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
    assert!(
        find_text(&rig.shapes, MIDI_OFF_LINE).is_none(),
        "MIDI is On: no off line"
    );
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
    rig.text(MIDI_OFF_LINE);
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

#[test]
fn from_song_replaces_the_set_with_the_song_key() {
    let mut rig = Rig::new();
    rig.click(pill_pos(&rig, FROM_SONG_LABEL));
    assert_eq!(notes_of(&rig.slot), C_MAJOR);
    assert!(rig.undo_once(), "one undo step");
    assert_eq!(notes_of(&rig.slot), D_MINOR, "the previous set, exactly");
    assert!(!rig.undo_once());
}

#[test]
fn all_keys_sets_twelve() {
    let mut rig = Rig::new();
    rig.click(pill_pos(&rig, ALL_KEYS_LABEL));
    assert_eq!(notes_of(&rig.slot), ALL_NOTES);
    assert_eq!(ALL_NOTES.count_ones(), 12);
    assert!(rig.undo_once(), "one undo step");
    assert_eq!(notes_of(&rig.slot), D_MINOR);
    assert!(!rig.undo_once());
}

#[test]
fn the_readout_shows_heard_and_target_and_dashes_when_unvoiced() {
    let slot = slot();
    let mut r = readout();
    r.voiced = true;
    r.heard_hz = 218.0; // about -16 cents under A3
    r.target_hz = 220.0;
    slot.readouts.set_zuiver(Some(r));
    let rig = Rig::with(slot.clone());
    let a3 = crate::midi_clip::note_name_in_key(57, None);
    let text = readout_text(Some(&r));
    assert!(text.starts_with(&format!("heard {a3} -16c")), "{text}");
    assert!(text.ends_with(&a3), "{text}");
    rig.text(&text);
    // Unvoiced: dashes, whatever pitches the plugin left behind.
    r.voiced = false;
    slot.readouts.set_zuiver(Some(r));
    let mut rig = Rig::with(slot);
    rig.frame(vec![]);
    rig.text(&format!("heard -- {} --", crate::ui::icons::LEADS_TO));
    assert_eq!(pitch_of_hz(0.0), None);
    assert_eq!(pitch_of_hz(f32::NAN), None);
    assert_eq!(pitch_of_hz(440.0), Some((69, 0)));
}

#[test]
fn a_voice_heard_with_no_target_reads_dashes_only_on_the_right() {
    let mut r = readout();
    r.voiced = true;
    r.heard_hz = 218.0;
    r.target_hz = 0.0;
    let a3 = crate::midi_clip::note_name_in_key(57, None);
    let arrow = crate::ui::icons::LEADS_TO;
    assert_eq!(
        readout_text(Some(&r)),
        format!("heard {a3} -16c {arrow} --")
    );
    // Unvoiced is dashes on the left, whatever target is left behind.
    r.voiced = false;
    r.target_hz = 220.0;
    assert_eq!(readout_text(Some(&r)), format!("heard -- {arrow} --"));
}

#[test]
fn an_empty_set_says_nothing_is_corrected_and_a_set_does_not() {
    let slot = slot();
    control(&slot, "Notes").value.set(0.0);
    let mut rig = Rig::with(slot.clone());
    rig.text(NO_NOTES_LINE);
    control(&slot, "Notes").value.set(D_MINOR as f32);
    rig.frame(vec![]);
    assert!(find_text(&rig.shapes, NO_NOTES_LINE).is_none());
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
            draw_panel(ui, &slot, RATE, TEMPO, C_MAJOR);
        },
    );
}

#[test]
fn linger_reads_sixteenths_then_latch() {
    assert_eq!(show_linger(2.0), "2.0/16");
    assert_eq!(show_linger(15.5), "15.5/16");
    assert_eq!(show_linger(16.0), "Latch");
    let slot = slot();
    let linger = control(&slot, "Linger");
    // A sixteenth at 120 BPM is 125 ms.
    assert_eq!(linger_ms_text(&slot.controls, 120.0), "= 250 ms");
    linger.value.set(1.0);
    assert_eq!(linger_ms_text(&slot.controls, 120.0), "= 125 ms");
    linger.value.set(16.0);
    assert_eq!(linger_ms_text(&slot.controls, 120.0), "until the next note");
}

/// Every knob's centre, by its label drawn above it.
fn knob_centre(rig: &Rig, name: &str) -> egui::Pos2 {
    let label = rig.text(name);
    let mut best: Option<egui::Pos2> = None;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                let below = c.center.y > label.bottom() && c.center.y < label.bottom() + 40.0;
                let nearer = |b: egui::Pos2| {
                    (c.center.x - label.center().x).abs() < (b.x - label.center().x).abs()
                };
                if c.fill == egui::Color32::BLACK && below && best.is_none_or(nearer) {
                    best = Some(c.center);
                }
            }
        });
    }
    best.unwrap_or_else(|| {
        let mut all = Vec::new();
        for s in &rig.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    all.push((c.center, c.radius, c.fill));
                }
            });
        }
        panic!("a knob under {name} at {label:?}: {all:?}")
    })
}

const KNOBS: [&str; 7] = [
    "Speed",
    "Amount",
    "Humanize",
    "Vibrato",
    "Hold",
    "Character",
    "Linger",
];

#[test]
fn double_click_resets_every_knob() {
    let mut rig = Rig::new();
    for name in KNOBS {
        let control = control(&rig.slot, name).clone();
        let moved = control.default() + 0.3 * (control.max() - control.default());
        control.value.set(moved);
        rig.frame(vec![]);
        let at = knob_centre(&rig, name);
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
    for name in KNOBS {
        let at = knob_centre(&rig, name);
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
fn mode_change_asks_for_one_restart() {
    use crate::plugin_readouts::ATTENTION_RESTART;
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Zuiver")
    else {
        eprintln!("skipping: Slim Zuiver not found by scan_plugins");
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
        draw_panel(ui, &slot, RATE, TEMPO, C_MAJOR);
    });
}

#[test]
fn every_heading_rule_fits_inside_its_pane() {
    let slot = slot();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel(ui, &slot, RATE, TEMPO, C_MAJOR);
    });
    assert_eq!(rules, 6);
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Zuiver", &probe_controls());
}

#[test]
fn the_measured_size_covers_every_state_the_panel_takes() {
    let measured = measure_panel_size();
    let size_with = |notes: f32, midi: f32, voiced: bool| {
        let slot = slot();
        control(&slot, "Notes").value.set(notes);
        control(&slot, "MIDI").value.set(midi);
        let mut r = readout();
        r.voiced = voiced;
        r.heard_hz = 233.0;
        r.target_hz = 233.08;
        slot.readouts.set_zuiver(Some(r));
        crate::ui::panel_probe::probe_frame(|ui| draw_panel(ui, &slot, RATE, TEMPO, 0))
    };
    for notes in [1717.0, 0.0, 4095.0] {
        for (midi, voiced) in [(1.0, false), (1.0, true), (0.0, false), (0.0, true)] {
            let size = size_with(notes, midi, voiced);
            assert!(
                size.x <= measured.x && size.y <= measured.y,
                "{size:?} in a window of {measured:?} (notes {notes}, midi {midi}, voiced {voiced})"
            );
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
