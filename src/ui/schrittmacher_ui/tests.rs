use super::*;
use crate::edit_history::UndoStep;
use crate::midi_generator::steps::Nudge;
use crate::midi_generator::GeneratorEntry;
use crate::time_signature::TimeSignature;
const OFF: u8 = 0;
const NORMAL: u8 = 100;
const ACCENT: u8 = 127;
use crate::ui::generator_ui::{self, WindowOutput};
use crate::{presets, InstrumentKind, SlimphonicApp};

const MODIFIERS_NONE: egui::Modifiers = egui::Modifiers::NONE;

/// A generator editor window driven through real `ctx.run` frames, applied to the app the
/// way `draw_piano_roll_windows` applies it.
struct Window {
    ctx: egui::Context,
    time: f64,
    app: SlimphonicApp,
    clip_id: u64,
    panel: GeneratorPanelCtx<'static>,
    /// What a step click sounds on.
    engine: std::sync::Arc<crate::audio::TrackHandle>,
    last: WindowOutput,
    /// Every text the last frame painted.
    shown: String,
    /// Where the last frame painted each text.
    text_at: Vec<(String, egui::Pos2)>,
}

impl Window {
    fn new() -> Self {
        let mut app = SlimphonicApp::for_test();
        let clip_id = app.create_generator_clip_from(
            GeneratorKind::Schrittmacher,
            GeneratorKind::Schrittmacher.init(),
        );
        let mut window = Window {
            ctx: egui::Context::default(),
            time: 0.0,
            app,
            clip_id,
            engine: crate::audio::TrackHandle::new(1),
            panel: GeneratorPanelCtx {
                song_beat: None,
                preview_beat: None,
                meter: TimeSignature::COMMON,
                accent: egui::Color32::from_rgb(200, 120, 40),
                note_key: None,
                tempo_bpm: 120.0,
                transport_playing: false,
                audition_tracks: &[],
            },
            last: WindowOutput::default(),
            shown: String::new(),
            text_at: Vec::new(),
        };
        window.frame(Vec::new(), MODIFIERS_NONE);
        window
    }

    fn frame(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(self.time),
            modifiers,
            events,
            ..Default::default()
        };
        let clip = self
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == self.clip_id)
            .unwrap();
        let panel = GeneratorPanelCtx {
            audition_tracks: std::slice::from_ref(&self.engine),
            ..self.panel
        };
        let mut output = WindowOutput::default();
        let full = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                output = generator_ui::window_body(ui, clip, &panel);
            });
        });
        self.text_at = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_string(), text.pos)),
                _ => None,
            })
            .collect();
        self.shown = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.last = WindowOutput {
            edits: output.edits.clone(),
            from_history: output.from_history.clone(),
            status: None,
            renamed: output.renamed.clone(),
        };
        self.app.apply_generator_window_output(self.clip_id, output);
    }

    fn plain(&mut self, events: Vec<egui::Event>) {
        self.frame(events, MODIFIERS_NONE);
    }

    fn rect(&self, what: &str) -> egui::Rect {
        super::GEOMETRY
            .try_get(&self.ctx, what)
            .unwrap_or_else(|| panic!("no {what} in the panel"))
    }

    fn generator(&self) -> Schrittmacher {
        match self.clip().generator.as_ref().unwrap() {
            Generator::Schrittmacher(s) => s.clone(),
        }
    }

    fn clip(&self) -> &MidiClip {
        self.app
            .midi_library
            .iter()
            .find(|c| c.id == self.clip_id)
            .unwrap()
    }

    fn history_depth(&self) -> usize {
        let mut history = self.clip().generator_history.clone();
        let mut depth = 0;
        let mut current = self.clip().generator.clone().unwrap();
        while let Some(previous) = history.undo(GeneratorEntry::plain(current)) {
            current = previous.generator;
            depth += 1;
        }
        depth
    }

    /// Presses on `from`, moves in `steps` equal frames to `to`, releases.
    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, steps: usize) {
        self.plain(vec![egui::Event::PointerMoved(from)]);
        self.plain(vec![button(true, from)]);
        for k in 1..=steps {
            let at = from + (to - from) * (k as f32 / steps as f32);
            self.plain(vec![egui::Event::PointerMoved(at)]);
        }
        self.plain(vec![button(false, to)]);
    }

    /// A click on the button painting `label`.
    fn click_label(&mut self, label: &str) {
        let at = self
            .text_at
            .iter()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| panic!("no {label:?} painted"))
            .1
            + egui::vec2(3.0, 3.0);
        self.plain(vec![egui::Event::PointerMoved(at)]);
        self.plain(vec![button(true, at)]);
        self.plain(vec![button(false, at)]);
        self.plain(Vec::new());
    }

    fn note_ons(&self) -> Vec<(u8, u8)> {
        std::iter::from_fn(|| self.engine.pop_live_event())
            .filter_map(|e| match e {
                crate::live_events::LiveEvent::NoteOn { note, velocity, .. } => {
                    Some((note, velocity))
                }
                _ => None,
            })
            .collect()
    }

    fn bar_name(&self) -> String {
        crate::ui::preset_ui::bar_snapshot(&self.ctx)
            .name()
            .to_string()
    }

    fn ctrl_y(&mut self) {
        let command = egui::Modifiers::COMMAND;
        self.frame(
            vec![egui::Event::Key {
                key: egui::Key::Y,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: command,
            }],
            command,
        );
    }

    fn ctrl_z(&mut self) {
        let command = egui::Modifiers::COMMAND;
        self.frame(
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: command,
            }],
            command,
        );
    }
}

fn button(pressed: bool, pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: MODIFIERS_NONE,
    }
}

fn knob_key(window: &Window, name: &str, row: Option<usize>) -> String {
    let id = match row {
        Some(row) => egui::Id::new(("schrittmacher_knob", name, (window.clip_id, row))),
        None => egui::Id::new((name, window.clip_id)),
    };
    format!("{id:?}")
}

fn key_press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: MODIFIERS_NONE,
    }
}

// ------------------------------------------------------------------- the window

#[test]
fn a_knob_drag_is_one_undo_step_and_ctrl_z_undoes_the_whole_gesture() {
    let mut w = Window::new();
    let before = w.generator();
    let depth = w.app.undo.undo_stack.len();
    let knob = w.rect(&knob_key(&w, "off", Some(0))).center();

    w.drag(knob, knob + egui::vec2(0.0, -50.0), 5);

    let after = w.generator();
    assert!(
        after.rows[0].offset_pct > before.rows[0].offset_pct,
        "{}",
        after.rows[0].offset_pct
    );
    assert_eq!(w.app.undo.undo_stack.len(), depth + 1, "one app undo step");
    assert_eq!(w.history_depth(), 1, "one entry in the editor's history");

    w.ctrl_z();
    assert_eq!(
        w.generator(),
        before,
        "Ctrl+Z restores the pre-drag generator"
    );
    assert_eq!(
        w.history_depth(),
        0,
        "undo made no history entry of its own"
    );
    assert!(w.clip().generator_history.can_redo());
    assert_eq!(
        w.clip().notes.len(),
        4,
        "and the notes are rendered from it again"
    );
}

/// egui paints a fire and a message over a widget whose id another widget already used
/// that frame.
#[test]
fn no_two_widgets_of_the_window_share_an_id() {
    let mut w = Window::new();
    w.panel.song_beat = Some(1.0);
    w.plain(Vec::new());
    w.plain(Vec::new());
    assert!(w.shown.contains("Randomize all"), "the panel was drawn");
    assert!(!w.shown.contains('\u{1F525}'), "an id clash: {}", w.shown);
}

#[test]
fn a_five_frame_drag_sends_one_begin_and_continues() {
    let mut w = Window::new();
    let velocity = w.rect(&knob_key(&w, "vel", Some(0))).center();
    w.plain(vec![egui::Event::PointerMoved(velocity)]);
    w.plain(vec![button(true, velocity)]);
    let mut edges = Vec::new();
    for k in 1..=5 {
        w.plain(vec![egui::Event::PointerMoved(
            velocity + egui::vec2(0.0, -12.0 * k as f32),
        )]);
        edges.extend(w.last.edits.iter().map(|e| e.gesture));
    }
    w.plain(vec![button(false, velocity)]);
    assert_eq!(edges.first(), Some(&GestureEdge::Begin), "{edges:?}");
    assert_eq!(
        edges.iter().filter(|e| **e == GestureEdge::Begin).count(),
        1,
        "{edges:?}"
    );
    assert!(edges.len() >= 3, "{edges:?}");
    assert!(
        edges[1..].iter().all(|e| *e == GestureEdge::Continue),
        "{edges:?}"
    );
}

#[test]
fn a_vertical_drag_on_a_step_sets_its_velocity_as_one_undo_step() {
    let mut w = Window::new();
    let depth = w.app.undo.undo_stack.len();
    let bank = w.rect("bank1");
    let step = crate::ui::widgets::step_row_size(16, 4).x / 16.0;
    let at = egui::pos2(bank.left() + step * 2.5, bank.center().y);
    w.drag(at, at + egui::vec2(0.0, -60.0), 5);
    let steps = w.generator().rows[1].steps;
    assert!(steps[2] > 20, "{steps:?}");
    assert!(steps.iter().enumerate().all(|(i, &v)| i == 2 || v == 0));
    assert_eq!(w.app.undo.undo_stack.len(), depth + 1);
    assert_eq!(w.history_depth(), 1);
    w.ctrl_z();
    assert_eq!(w.generator().rows[1].steps, [OFF; 16]);
}

/// Runs `f` under a scheme where Alt with the mouse works, so Alt is the velocity wheel's key.
fn alt_usable<R>(f: impl FnOnce() -> R) -> R {
    crate::controls::with_scheme(
        crate::controls::Controls::preset_with(crate::controls::Preset::Slimphonic, true),
        f,
    )
}

#[test]
fn alt_wheel_over_a_step_changes_its_level_in_groovebox_and_schrittmacher() {
    alt_usable(|| {
        let mut w = Window::new();
        let bank = w.rect("bank1");
        let step = crate::ui::widgets::step_row_size(16, 4).x / 16.0;
        let at = egui::pos2(bank.left() + step * 2.5, bank.center().y);
        let alt = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        let notch = |up: bool| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, if up { 1.0 } else { -1.0 }),
            modifiers: alt,
        };
        w.plain(vec![egui::Event::PointerMoved(at)]);
        w.frame(vec![notch(true)], alt);
        assert_eq!(w.generator().rows[1].steps, [OFF; 16], "unlit: nothing");
        w.plain(vec![button(true, at)]);
        w.plain(vec![button(false, at)]);
        let lit = w.generator().rows[1].steps[2];
        assert!(lit > 0 && lit < 127, "{lit}");
        w.frame(vec![notch(true)], alt);
        assert_eq!(w.generator().rows[1].steps[2], lit + 5);
        w.frame(vec![notch(true)], alt);
        w.ctrl_z();
        assert_eq!(w.generator().rows[1].steps[2], lit, "one burst, one step");
    });
}

#[test]
fn shift_wheel_over_a_lit_step_changes_its_level_and_does_not_scroll_the_schrittmacher() {
    let scheme = crate::controls::Controls::preset_with(crate::controls::Preset::Slimphonic, false);
    if scheme.alt_press_usable() {
        return; // this desktop lets Alt through, so Alt is the key
    }
    crate::controls::with_scheme(scheme, || {
        let mut w = Window::new();
        let bank = w.rect("bank1");
        let step = crate::ui::widgets::step_row_size(16, 4).x / 16.0;
        let at = egui::pos2(bank.left() + step * 2.5, bank.center().y);
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let notch = |up: bool| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(if up { 1.0 } else { -1.0 }, 0.0),
            modifiers: shift,
        };
        w.plain(vec![egui::Event::PointerMoved(at)]);
        w.plain(vec![button(true, at)]);
        w.plain(vec![button(false, at)]);
        let lit = w.generator().rows[1].steps[2];
        w.frame(vec![notch(true)], shift);
        assert_eq!(w.generator().rows[1].steps[2], lit + 5);
        assert_eq!(w.rect("bank1"), bank, "the panel did not scroll sideways");
        w.frame(vec![notch(true)], shift);
        w.ctrl_z();
        assert_eq!(w.generator().rows[1].steps[2], lit, "one burst, one step");
    });
}

#[test]
fn clicking_a_step_in_gate_mode_still_edits_the_row() {
    let mut w = Window::new();
    let g = {
        let mut s = w.generator();
        s.mode = Mode::Gate;
        Generator::Schrittmacher(s)
    };
    w.app.apply_generator_edits(vec![GeneratorEdit {
        clip_id: w.clip_id,
        generator: g,
        gesture: GestureEdge::Instant,
        bar_before: None,
        bake: false,
    }]);
    w.plain(Vec::new());
    let bank = w.rect("bank2");
    let at = egui::pos2(bank.left() + 5.0, bank.center().y);
    w.plain(vec![egui::Event::PointerMoved(at)]);
    w.plain(vec![button(true, at)]);
    w.plain(vec![button(false, at)]);
    assert_eq!(w.generator().rows[2].steps[0], NORMAL);
}

#[test]
fn clicking_a_schrittmacher_step_sounds_it_while_stopped() {
    let mut w = Window::new();
    let _ = w.note_ons();
    let bank = w.rect("bank0");
    let at = egui::pos2(bank.left() + 5.0, bank.center().y);
    w.plain(vec![egui::Event::PointerMoved(at)]);
    w.plain(vec![button(true, at)]);
    w.plain(vec![button(false, at)]);
    let row = &w.generator().rows[0];
    assert_eq!(row.steps[0], NORMAL);
    assert_eq!(w.note_ons(), vec![(row.note, NORMAL)], "the hit sounds");

    w.panel.transport_playing = true;
    w.plain(Vec::new());
    let _ = w.note_ons();
    w.plain(vec![button(true, at)]);
    w.plain(vec![button(false, at)]);
    assert!(w.note_ons().is_empty(), "the song sounds it, not the click");
}

#[test]
fn schrittmacher_f1_lists_the_step_gestures() {
    let mut w = Window::new();
    assert!(!w.shown.contains("Shift + click"));
    w.plain(vec![egui::Event::Key {
        key: egui::Key::F1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: MODIFIERS_NONE,
    }]);
    w.plain(Vec::new());
    for gesture in [
        "Steps",
        " + wheel",
        "Shift + click",
        "Schrittmacher Shortcuts",
    ] {
        assert!(w.shown.contains(gesture), "F1 lists {gesture:?}");
    }
}

#[test]
fn schrittmacher_f1_follows_a_remap() {
    let mut w = Window::new();
    let remap = [("undo".to_string(), serde_json::json!("F5"))].into();
    crate::actions::install(&w.ctx, crate::actions::Keymap::new(Some(&remap)));
    w.plain(vec![egui::Event::Key {
        key: egui::Key::F1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: MODIFIERS_NONE,
    }]);
    w.plain(Vec::new());
    assert!(w.shown.contains("F5"), "{}", w.shown);
    assert!(!w.shown.contains("Ctrl + Z"), "{}", w.shown);
}

#[test]
fn the_note_selector_commits_a_typed_pitch_class_and_ignores_junk() {
    let mut w = Window::new();
    let before = w.generator().rows[0].note;
    assert_eq!(before, 43, "G2");
    let rect = w.rect("note0");
    let pitch = egui::pos2(rect.left() + 8.0, rect.center().y);
    let depth = w.app.undo.undo_stack.len();
    for (typed, expected) in [("H", 43), ("A", 45)] {
        w.plain(vec![egui::Event::PointerMoved(pitch)]);
        w.plain(vec![button(true, pitch)]);
        w.plain(vec![button(false, pitch)]);
        w.plain(Vec::new());
        w.plain(vec![egui::Event::Text(typed.to_string())]);
        w.plain(vec![key_press(egui::Key::Enter)]);
        w.plain(Vec::new());
        assert_eq!(w.generator().rows[0].note, expected, "after {typed:?}");
    }
    assert_eq!(
        w.app.undo.undo_stack.len(),
        depth + 1,
        "only the good name is an edit"
    );
}

#[test]
fn dragging_the_octave_box_is_one_undo_step_and_stays_in_the_range() {
    let mut w = Window::new();
    let rect = w.rect("note0");
    let octave = egui::pos2(rect.right() - 6.0, rect.center().y);
    let depth = w.app.undo.undo_stack.len();
    w.drag(octave, octave + egui::vec2(0.0, -400.0), 8);
    let note = w.generator().rows[0].note;
    assert!(NOTE_RANGE.contains(&note), "{note}");
    assert!(
        note == 119 || (note - 43).is_multiple_of(12),
        "octaves or the B8 clamp: {note}"
    );
    assert!(note > 43);
    assert_eq!(w.app.undo.undo_stack.len(), depth + 1);
    assert_eq!(w.history_depth(), 1);
}

#[test]
fn a_preset_load_is_one_edit_one_undo_step() {
    let mut w = Window::new();
    let (name, waterfall) = &factory_presets()[1];
    assert_eq!(*name, "Waterfall");
    let host = GeneratorPresetHost::new(GeneratorKind::Schrittmacher, &w.generator());
    let bytes = generator_state_bytes(&Generator::Schrittmacher(waterfall.clone()));
    assert!(host.load_state(&bytes));
    let queued = host.take_loaded();
    assert_eq!(queued.len(), 1);

    let depth = w.app.undo.undo_stack.len();
    let before = w.generator();
    w.app.apply_generator_edits(
        queued
            .into_iter()
            .map(|generator| GeneratorEdit {
                clip_id: w.clip_id,
                generator,
                gesture: GestureEdge::Instant,
                bar_before: None,
                bake: false,
            })
            .collect(),
    );
    assert_eq!(w.generator(), *waterfall);
    assert_eq!(w.app.undo.undo_stack.len(), depth + 1);
    assert_eq!(w.history_depth(), 1);
    w.ctrl_z();
    assert_eq!(w.generator(), before);
}

#[test]
fn the_preset_host_rejects_garbage_and_knows_the_init() {
    let host = GeneratorPresetHost::new(GeneratorKind::Schrittmacher, &Schrittmacher::init());
    assert!(!host.load_state(b"not json"));
    assert!(!host.load_state(br#"{"kind":"Nope"}"#));
    assert!(host.take_loaded().is_empty());
    let init = host.init_state().unwrap();
    assert!(host.load_state(&init));
    assert_eq!(
        host.take_loaded(),
        vec![Generator::Schrittmacher(Schrittmacher::init())]
    );
    assert_eq!(
        host.save_state().unwrap(),
        init,
        "saving the Init gives the Init's bytes"
    );
}

/// The real window loop, headless: the generator clip gets its editor, drawn from the
/// panel and not the piano roll, and a song playing through a placement lights the marker.
#[test]
fn the_piano_roll_window_loop_draws_a_generator_editor_and_applies_its_edits() {
    let mut app = SlimphonicApp::for_test();
    let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
    let track = app.add_track(InstrumentKind::TriadicSynth);
    app.create_midi_instance(track, id, 0.0);
    app.midi_library
        .iter_mut()
        .find(|c| c.id == id)
        .unwrap()
        .show_piano_roll = true;
    app.playing = true;
    app.playhead_beats = 1.25;
    let ctx = egui::Context::default();
    let mut texts = String::new();
    for _ in 0..3 {
        let output = crate::headless_frame::run_frame(
            &ctx,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                let ctx = &ui.ctx().clone();
                app.draw_piano_roll_windows(ctx)
            },
        );
        texts = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    assert!(
        texts.contains("Randomize all"),
        "no generator panel in: {texts}"
    );
    assert!(!texts.contains("Instrument:"), "the piano roll was drawn");
}

// ----------------------------------------------------------------------- sizing

/// Pulse, Gate and both phase pills are standard borderless pills.
#[test]
fn every_pill_is_borderless() {
    let mut window = Window::new();
    let panel = window.panel;
    let clip_id = window.clip_id;
    let clip = window
        .app
        .midi_library
        .iter_mut()
        .find(|c| c.id == clip_id)
        .unwrap();
    crate::ui::panel_probe::assert_pills_are_borderless(4, |ui| {
        generator_ui::window_body(ui, clip, &panel);
    });
}

#[test]
fn the_panel_fits_its_measured_size_and_never_balloons() {
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let measured = generator_ui::measured_window_size_in(
            crate::fonts::context_at(scale),
            GeneratorKind::Schrittmacher,
        );
        assert!(
            measured.x > 400.0 && measured.x < 1400.0 && measured.y > 250.0 && measured.y < 800.0,
            "{scale}: {measured:?}"
        );
        let margins = 2.0 * crate::ui::effects_ui::CENTRAL_PANEL_MARGIN;
        for screen in [egui::vec2(600.0, 400.0), egui::vec2(3000.0, 2000.0)] {
            let ctx = crate::fonts::context_at(scale);
            let mut clip = MidiClip::new(0, "probe".to_string());
            clip.generator = Some(GeneratorKind::Schrittmacher.init());
            clip.rerender_generator(TimeSignature::COMMON);
            let mut used = egui::Vec2::ZERO;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    used = generator_ui::draw_panel(
                        ui,
                        &clip,
                        &GeneratorPanelCtx {
                            song_beat: None,
                            preview_beat: None,
                            meter: TimeSignature::COMMON,
                            accent: ui.visuals().selection.bg_fill,
                            note_key: None,
                            tempo_bpm: 120.0,
                            transport_playing: false,
                            audition_tracks: &[],
                        },
                    )
                    .size;
                });
            });
            let total = used + egui::Vec2::splat(margins);
            assert!(
                total.x <= measured.x && total.y <= measured.y,
                "{scale} on {screen:?}: the panel took {total:?}, measured {measured:?}"
            );
            assert!(
                measured.x - total.x <= 2.0 * crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN
                    && measured.y - total.y
                        <= 2.0 * crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN,
                "{scale} on {screen:?}: {total:?} leaves slack in {measured:?}"
            );
        }
    }
}

#[test]
fn the_rows_set_the_width_and_the_preset_bar_has_room_for_a_name() {
    // The preset bar grows by a loaded preset's name; nothing may then push the window wider
    // or be pushed out of it.
    for scale in [1.0_f32, 1.5] {
        let ctx = crate::fonts::context_at(scale);
        let mut clip = MidiClip::new(0, "probe".to_string());
        clip.generator = Some(GeneratorKind::Schrittmacher.init());
        clip.rerender_generator(TimeSignature::COMMON);
        let mut found = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let size = generator_ui::draw_panel(
                    ui,
                    &clip,
                    &GeneratorPanelCtx {
                        song_beat: None,
                        preview_beat: None,
                        meter: TimeSignature::COMMON,
                        accent: egui::Color32::WHITE,
                        note_key: None,
                        tempo_bpm: 120.0,
                        transport_playing: false,
                        audition_tracks: &[],
                    },
                )
                .size;
                found = Some((
                    size,
                    super::GEOMETRY.try_get(ui.ctx(), "bar1").unwrap(),
                    super::GEOMETRY.try_get(ui.ctx(), "bar2").unwrap(),
                    super::GEOMETRY.try_get(ui.ctx(), "bar3").unwrap(),
                ));
            });
        });
        let (size, bar1, bar2, bar3) = found.unwrap();
        let name = "Four-on-the-floor and then some";
        let name_room = text_width_of(&ctx, name);
        assert!(
            bar1.width() + name_room <= size.x,
            "{scale}: the preset bar ({}) and a long name ({name_room}) must fit {}",
            bar1.width(),
            size.x
        );
        assert!(bar2.width() <= size.x && bar3.width() <= size.x, "{scale}");
    }
}

fn text_width_of(ctx: &egui::Context, text: &str) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout_no_wrap(
            text.to_string(),
            egui::FontId::proportional(crate::UI_FONT_SIZE),
            egui::Color32::WHITE,
        )
        .size()
        .x
    })
}

// --------------------------------------------------------------- the step marker

fn drift_pattern() -> Schrittmacher {
    let mut s = Schrittmacher::init();
    s.rows[1].length = 12;
    s.rows[2].rate = Rate::N8;
    s.rows[3].offset_pct = 50;
    s
}

#[test]
fn the_marker_steps_each_row_at_its_own_rate_and_length() {
    let s = drift_pattern();
    let at = |beat: f32| playing_steps(&s, Some(beat), 12.0, TimeSignature::COMMON);
    assert_eq!(at(0.0)[0], Some(0));
    assert_eq!(at(0.25)[0], Some(1), "a 1/16 step is a quarter beat");
    assert_eq!(at(1.0)[2], Some(2), "1/8 steps are half a beat");
    assert_eq!(at(3.0)[1], Some(0), "a 12-step row wraps at 3 beats");
    assert_eq!(at(3.25)[1], Some(1));
    assert_eq!(at(4.0)[0], Some(0), "16 steps of 1/16 wrap at 4 beats");
    // Half a step of offset: the step lands half a step late, so at the very start the
    // row is still on its last step.
    assert_eq!(at(0.0)[3], Some(15));
    assert_eq!(at(0.125)[3], Some(0));
    assert_eq!(
        playing_steps(&s, None, 12.0, TimeSignature::COMMON),
        [None; ROWS]
    );
}

#[test]
fn the_marker_follows_a_playing_song_through_the_first_placement_in_both_phases() {
    let mut w = Window::new();
    let track = w.app.add_track(InstrumentKind::TriadicSynth);
    w.app.create_midi_instance(track, w.clip_id, 8.0);
    w.app.tracks[track].midi_instances[0].trim_start = 1.0;
    let beats = 4.0;
    let song_beat = |app: &SlimphonicApp, beat: f32| {
        crate::app_midi::song_to_content_beat(
            &app.tracks,
            &app.midi_library,
            w.clip_id,
            beat,
            beats,
            None,
        )
    };
    assert_eq!(song_beat(&w.app, 7.0), None, "before the placement");

    // Clip start: the placement's start is the clip's beat `trim`.
    let content = song_beat(&w.app, 9.5).unwrap();
    assert_eq!(content, 2.5);
    assert_eq!(
        playing_steps(&w.generator(), Some(content), 4.0, TimeSignature::COMMON)[0],
        Some(10)
    );

    // Song bars: the song's own beat folded into the cycle, whatever the trim says
    // (as playback plays it, `playing_trim`).
    let mut s = w.generator();
    s.phase = Phase::SongBars;
    w.app.apply_generator_edits(vec![GeneratorEdit {
        clip_id: w.clip_id,
        generator: Generator::Schrittmacher(s.clone()),
        gesture: GestureEdge::Instant,
        bar_before: None,
        bake: false,
    }]);
    let content = song_beat(&w.app, 9.5).unwrap();
    assert_eq!(content, 1.5, "9.5 mod 4");
    assert_eq!(
        playing_steps(&s, Some(content), 4.0, TimeSignature::COMMON)[0],
        Some(6),
        "9.5 mod 4 = 1.5"
    );
}

#[test]
fn the_window_draws_the_marker_it_is_given() {
    let mut w = Window::new();
    w.panel.song_beat = Some(0.5);
    w.plain(Vec::new());
    // Drawn without panicking at a beat past the cycle, and with the preview winning.
    w.panel.preview_beat = Some(97.0);
    w.plain(Vec::new());
    assert_eq!(w.panel.marker_beat(), Some(97.0));
}

// ---------------------------------------------------------------------- the labels

#[test]
fn the_cycle_label_reads_in_bars_or_beats() {
    assert_eq!(cycle_label(4.0, TimeSignature::COMMON), "cycle: 1 bar");
    assert_eq!(cycle_label(28.0, TimeSignature::COMMON), "cycle: 7 bars");
    assert_eq!(cycle_label(3.0, TimeSignature::COMMON), "cycle: 3 beats");
    assert_eq!(cycle_label(7.5, TimeSignature::COMMON), "cycle: 7.5 beats");
    assert_eq!(cycle_label(1.0, TimeSignature::COMMON), "cycle: 1 beat");
    assert_eq!(cycle_label(3.0, TimeSignature::new(3, 4)), "cycle: 1 bar");
    assert_eq!(cycle_label(0.0, TimeSignature::COMMON), "cycle: 0 beats");
    // Eighth meters: true bars, and beat units of an eighth.
    let six_eight = TimeSignature::new(6, 8);
    assert_eq!(cycle_label(3.0, six_eight), "cycle: 1 bar");
    assert_eq!(cycle_label(6.0, six_eight), "cycle: 2 bars");
    assert_eq!(cycle_label(1.5, six_eight), "cycle: 3 beats");
    assert_eq!(cycle_label(3.5, TimeSignature::new(7, 8)), "cycle: 1 bar");
    assert_eq!(cycle_label(4.0, TimeSignature::new(7, 8)), "cycle: 8 beats");
}

// -------------------------------------------------------------------- the row menu

#[test]
fn the_row_menu_functions_edit_one_row() {
    let ctx = egui::Context::default();
    let mut ed = Editor::new(1, &Schrittmacher::init());
    apply_row_action(&ctx, &mut ed, 7, StepTool::Nudge(Nudge::Right));
    assert_eq!(ed.working.rows[7].steps[1], NORMAL);
    assert_eq!(ed.working.rows[7].steps[0], OFF);
    apply_row_action(&ctx, &mut ed, 7, StepTool::Nudge(Nudge::Left));
    assert_eq!(ed.working.rows[7].steps[0], NORMAL);

    apply_row_action(&ctx, &mut ed, 7, StepTool::Copy);
    assert_eq!(
        steps_clipboard(&ctx).map(|c| c.steps),
        Some(ed.working.rows[7].steps)
    );
    apply_row_action(&ctx, &mut ed, 3, StepTool::Paste);
    assert_eq!(ed.working.rows[3].steps, ed.working.rows[7].steps);

    apply_row_action(&ctx, &mut ed, 3, StepTool::Clear);
    assert_eq!(ed.working.rows[3].steps, [OFF; 16]);
    assert_eq!(
        ed.working.rows[7].steps[0], NORMAL,
        "the other rows keep theirs"
    );
    assert!(ed.edits().iter().all(|e| e.gesture == GestureEdge::Instant));
}

#[test]
fn fill_lights_every_nth_step_of_one_row_at_the_normal_level() {
    let ctx = egui::Context::default();
    let mut init = Schrittmacher::init();
    init.rows[2].length = 10;
    init.rows[2].velocity = 80;
    let mut ed = Editor::new(1, &init);
    apply_row_action(&ctx, &mut ed, 2, StepTool::Fill(4));
    let steps = ed.working.rows[2].steps;
    assert_eq!(
        (0..10).filter(|&i| steps[i] > 0).collect::<Vec<_>>(),
        [0, 4, 8]
    );
    assert_eq!(
        steps[4], NORMAL,
        "a normal hit, which plays at the row's 80"
    );
    assert_eq!(
        ed.working.rows[1], init.rows[1],
        "the other rows keep theirs"
    );
    assert_eq!(ed.edits().len(), 1);
    assert_eq!(ed.edits()[0].gesture, GestureEdge::Instant);
}

#[test]
fn copy_and_paste_carry_a_rows_pitch_and_pan_and_nudge_moves_them() {
    let ctx = egui::Context::default();
    let mut init = Schrittmacher::init();
    init.rows[7].pitch[0] = 5;
    init.rows[7].pan[0] = -2;
    let mut ed = Editor::new(1, &init);
    apply_row_action(&ctx, &mut ed, 7, StepTool::Copy);
    apply_row_action(&ctx, &mut ed, 2, StepTool::Paste);
    assert_eq!(
        (ed.working.rows[2].pitch[0], ed.working.rows[2].pan[0]),
        (5, -2)
    );
    apply_row_action(&ctx, &mut ed, 2, StepTool::Nudge(Nudge::Right));
    assert_eq!(
        ed.working.rows[2].pitch[1], 5,
        "the pitch moves with its step"
    );
    apply_row_action(&ctx, &mut ed, 2, StepTool::Clear);
    assert!(ed.working.rows[2].pitch.iter().all(|&p| p == 0));
}

#[test]
fn pasting_with_an_empty_clipboard_does_nothing() {
    let ctx = egui::Context::default();
    let mut ed = Editor::new(1, &Schrittmacher::init());
    apply_row_action(&ctx, &mut ed, 0, StepTool::Paste);
    assert!(ed.edits().is_empty());
}

#[test]
fn each_randomize_differs_and_a_seed_can_be_pinned() {
    let ctx = egui::Context::default();
    let mut ed = Editor::new(7, &Schrittmacher::init());
    apply_row_action(&ctx, &mut ed, 1, StepTool::Randomize);
    let first = ed.working.rows[1].steps;
    apply_row_action(&ctx, &mut ed, 1, StepTool::Randomize);
    assert_ne!(
        ed.working.rows[1].steps, first,
        "a second click is a new pattern"
    );

    let mut a = Schrittmacher::init();
    let mut b = Schrittmacher::init();
    a.randomize_all(&mut rng_for(7, 0));
    b.randomize_all(&mut rng_for(7, 0));
    assert_eq!(a, b);
    let mut c = Schrittmacher::init();
    c.randomize_all(&mut rng_for(7, 1));
    assert_ne!(a, c);
}

#[test]
fn two_changes_in_one_frame_are_one_step_and_a_no_op_makes_no_edit() {
    let mut ed = Editor::new(1, &Schrittmacher::init());
    ed.change_row(0, GestureEdge::Instant, |r| r.velocity = 50);
    ed.change_row(1, GestureEdge::Instant, |r| r.length = 8);
    ed.change(GestureEdge::Instant, |_| {});
    assert_eq!(ed.edits().len(), 1);
    let Generator::Schrittmacher(last) = &ed.edits()[0].generator;
    assert_eq!((last.rows[0].velocity, last.rows[1].length), (50, 8));
}

// --------------------------------------------------------------------- the presets

fn factory_presets() -> Vec<(&'static str, Schrittmacher)> {
    let init = Schrittmacher::init();

    // Each row one step shorter than the one above, a hit on every beat of its loop.
    let mut waterfall = init.clone();
    for (i, row) in waterfall.rows.iter_mut().enumerate() {
        row.length = (STEPS - i) as u8;
        row.steps = [OFF; STEPS];
        for step in (0..STEPS).step_by(4) {
            row.steps[step] = if step == 0 { ACCENT } else { NORMAL };
        }
    }

    // Kick, snare and hat on the bottom three rows (pads 1-3 of the Init).
    let mut four = init.clone();
    four.rows[7].velocity = 110;
    four.rows[7].steps = [OFF; STEPS];
    for step in [0, 4, 8, 12] {
        four.rows[7].steps[step] = NORMAL;
    }
    four.rows[6].steps = [OFF; STEPS];
    for step in [4, 12] {
        four.rows[6].steps[step] = NORMAL;
    }
    four.rows[5].velocity = 80;
    four.rows[5].steps = [OFF; STEPS];
    for step in [2, 6, 10, 14] {
        four.rows[5].steps[step] = NORMAL;
    }

    vec![
        ("Init", init),
        ("Waterfall", waterfall),
        ("Four-on-the-floor", four),
    ]
}

fn category_of(name: &str) -> &'static str {
    if name == "Init" {
        "Template"
    } else {
        "Percussion"
    }
}

/// The factory files are built from `factory_presets` above; `SLIMPHONIC_WRITE_FACTORY_
/// PRESETS=1 cargo test factory_presets` rewrites them, any other run checks them.
#[test]
fn the_factory_presets_are_the_built_ones_and_load_back_as_valid_generators() {
    let id = GeneratorKind::Schrittmacher.preset_id();
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("assets/presets")
        .join("schrittmacher");
    for (name, built) in factory_presets() {
        let path = dir.join(format!("{name}.{}", presets::preset_extension(id)));
        if std::env::var_os("SLIMPHONIC_WRITE_FACTORY_PRESETS").is_some() {
            let mut file = presets::PresetFile::new(
                id,
                "Slimphonic".to_string(),
                category_of(name).to_string(),
                String::new(),
                Default::default(),
            );
            file.state = Some(presets::encode_state(&generator_state_bytes(
                &Generator::Schrittmacher(built.clone()),
            )));
            presets::save_preset(&path, &file).unwrap();
        }
        let preset = presets::read_preset(&path, id).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let bytes = preset
            .decoded_state()
            .unwrap()
            .unwrap_or_else(|| panic!("{path:?} has no state"));
        let host = GeneratorPresetHost::new(GeneratorKind::Schrittmacher, &Schrittmacher::init());
        assert!(host.load_state(&bytes), "{path:?} is not a generator");
        assert!(
            host.take_report().is_none(),
            "{path:?} loaded with warnings"
        );
        assert_eq!(
            host.take_loaded(),
            vec![Generator::Schrittmacher(built)],
            "{path:?} differs from the built preset"
        );
    }
}

#[test]
fn generator_presets_are_filed_under_their_own_folder_and_carry_their_state() {
    let id = GeneratorKind::Schrittmacher.preset_id();
    assert!(presets::preset_carries_state(id));
    assert_eq!(presets::preset_extension(id), "schrittmacher");
    let factory = presets::factory_preset_dir(id).expect("assets/presets/schrittmacher");
    assert!(factory.ends_with("schrittmacher"));
    assert!(presets::user_preset_dir(id).ends_with("schrittmacher/User"));
    // The Load dialog lists the files but not the Init (the Init button stands in for it).
    let listed: Vec<String> = presets::listed_presets(id, &factory)
        .iter()
        .map(|p| p.file_stem().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(listed, ["Four-on-the-floor", "Waterfall"]);
}

#[test]
fn the_history_step_helper_walks_undo_and_redo() {
    let mut clip = MidiClip::new(1, "g".to_string());
    let init = GeneratorKind::Schrittmacher.init();
    clip.generator = Some(init.clone());
    let mut changed = Schrittmacher::init();
    changed.rows[0].velocity = 3;
    clip.generator_history
        .push(GeneratorEntry::plain(init.clone()));
    clip.generator = Some(Generator::Schrittmacher(changed.clone()));
    let bar = crate::ui::preset_ui::BarSnapshot::default();
    assert_eq!(
        generator_ui::step_history(&mut clip, UndoStep::Undo, &bar),
        Some((init, None))
    );
    clip.generator = Some(GeneratorKind::Schrittmacher.init());
    assert_eq!(
        generator_ui::step_history(&mut clip, UndoStep::Redo, &bar),
        Some((Generator::Schrittmacher(changed), None))
    );
    assert_eq!(
        generator_ui::step_history(&mut clip, UndoStep::Redo, &bar),
        None
    );
}

/// The Schrittmacher path (the generator shim, the clip's own history): a preset load and
/// Init each carry the bar's name through undo and redo, and an edit after the load keeps
/// the name when it is undone.
#[test]
fn undo_and_redo_of_a_schrittmacher_load_and_init_restore_the_preset_bar() {
    let mut w = Window::new();
    let initial = w.generator();
    assert_eq!(w.bar_name(), "");

    w.click_label("\u{25B8}");
    let loaded = w.generator();
    assert_ne!(
        loaded, initial,
        "the first factory preset differs from Init"
    );
    let name = w.bar_name();
    assert!(!name.is_empty(), "the bar shows the loaded preset");
    let after_load = crate::ui::preset_ui::bar_snapshot(&w.ctx);

    // An edit after the load: its undo leaves the name as loaded.
    let rect = w.rect("note0");
    let octave = egui::pos2(rect.right() - 6.0, rect.center().y);
    w.drag(octave, octave + egui::vec2(0.0, -400.0), 8);
    assert_ne!(w.generator(), loaded);
    w.ctrl_z();
    assert_eq!(w.generator(), loaded);
    assert_eq!(w.bar_name(), name, "only the load's own undo reverts it");

    // Init: no preset any more; undo brings the loaded one and its name back.
    w.click_label("Init");
    assert_eq!(w.bar_name(), "");
    assert_eq!(w.generator(), initial);
    w.ctrl_z();
    assert_eq!(w.generator(), loaded);
    assert_eq!(crate::ui::preset_ui::bar_snapshot(&w.ctx), after_load);
    w.ctrl_y();
    assert_eq!(w.bar_name(), "", "Init redone");
    w.ctrl_z();

    // The load.
    w.ctrl_z();
    assert_eq!(w.generator(), initial);
    assert_eq!(w.bar_name(), "", "load undone");
    w.ctrl_y();
    assert_eq!(w.generator(), loaded);
    assert_eq!(crate::ui::preset_ui::bar_snapshot(&w.ctx), after_load);
}

#[test]
fn bake_midi_bakes_the_rendered_notes_in_one_undo_step_and_undo_restores_the_generator() {
    let mut w = Window::new();
    let notes_before = w.clip().notes.clone();
    let loop_before = (w.clip().loop_start, w.clip().loop_end);
    assert!(!notes_before.is_empty());
    let depth = w.app.undo.undo_stack.len();

    w.plain(Vec::new());
    let bake = w.rect("bake").center();
    w.plain(vec![egui::Event::PointerMoved(bake)]);
    w.plain(vec![button(true, bake)]);
    w.plain(vec![button(false, bake)]);

    let clip = w.clip();
    assert!(clip.generator.is_none());
    assert_eq!(clip.notes, notes_before);
    assert_eq!((clip.loop_start, clip.loop_end), loop_before);
    assert_eq!(w.app.undo.undo_stack.len(), depth + 1, "one app undo step");

    w.app.undo();
    assert!(
        w.clip().generator.is_some(),
        "undo brings the generator back"
    );
    assert_eq!(w.clip().notes, notes_before);
}

#[test]
fn bake_midi_stores_each_note_at_its_level_scaled_by_the_rows_velocity() {
    let mut w = Window::new();
    let mut s = w.generator();
    for row in &mut s.rows {
        row.steps = [OFF; 16];
    }
    let row = &mut s.rows[7];
    row.velocity = 60;
    row.steps[0] = NORMAL;
    row.steps[4] = ACCENT;
    row.steps[8] = 50;
    let clip_id = w.clip_id;
    w.app.set_generator(clip_id, Generator::Schrittmacher(s));
    w.plain(Vec::new());
    let bake = w.rect("bake").center();
    w.plain(vec![egui::Event::PointerMoved(bake)]);
    w.plain(vec![button(true, bake)]);
    w.plain(vec![button(false, bake)]);

    let clip = w.clip();
    assert!(clip.generator.is_none(), "baked");
    let mut played: Vec<(f32, u8)> = clip
        .notes
        .iter()
        .map(|n| (n.start_beat, n.velocity))
        .collect();
    played.sort_by(|a, b| a.0.total_cmp(&b.0));
    played.dedup();
    assert_eq!(
        played[..3],
        [(0.0, 60), (1.0, 76), (2.0, 30)],
        "normal = the row's 60, accent 1.27 times it, half level half of it"
    );
}

#[test]
fn the_bake_midi_button_sits_at_the_far_right_of_the_action_row() {
    let mut w = Window::new();
    w.plain(Vec::new());
    let bake = w.rect("bake");
    let randomize_text = w
        .text_at
        .iter()
        .find(|(t, _)| t == "Randomize all")
        .unwrap()
        .1;
    assert!(
        bake.left() > randomize_text.x + 40.0,
        "{bake:?} vs {randomize_text:?}"
    );
    let rows = w.rect("rows");
    assert!(
        rows.right() - bake.right() >= 0.0 && rows.right() - bake.right() < 30.0,
        "{bake:?} vs {rows:?}"
    );
}

#[test]
fn note_names_are_spelt_by_the_key() {
    use crate::computer_keyboard::KeyboardScale;
    let mut w = Window::new();
    let key = (1, KeyboardScale::HarmonicMinor);
    w.panel.note_key = Some(key);
    w.plain(Vec::new());
    let c_row = w
        .generator()
        .rows
        .iter()
        .find(|r| r.note % 12 == 0)
        .map(|r| r.note);
    let note = c_row.expect("the init has a C row");
    let name = crate::midi_clip::note_name_in_key(note, Some(key));
    let pitch = crate::midi_clip::pitch_class_name_in_key(note, Some(key));
    assert_ne!(pitch, "C", "the key respells the C row");
    assert!(
        w.shown.contains(&pitch),
        "{pitch} ({name}) not in {}",
        w.shown
    );
}

/// The header's "Clip name" field renames the generator clip itself, through the Clips tab's
/// path (one undo step), and a rename made elsewhere shows in the field.
#[test]
fn the_clip_name_field_renames_the_clip_as_one_undo_step_and_shows_a_rename_from_elsewhere() {
    let mut w = Window::new();
    let label = crate::ui::automation_ui::CLIP_NAME_LABEL;
    assert!(w.shown.lines().any(|t| t == label), "{}", w.shown);
    assert!(!w.shown.lines().any(|t| t == "Name"), "no bare Name");
    let before = w.clip().name.clone();
    assert!(w.shown.contains(&before), "the field shows the clip's name");
    let field = w.rect("name");
    assert!(
        field.top() < w.rect("bar1").top(),
        "the name leads the editor"
    );

    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: MODIFIERS_NONE,
    };
    let at = field.center();
    w.plain(vec![egui::Event::PointerMoved(at)]);
    w.plain(vec![button(true, at)]);
    w.plain(vec![button(false, at)]);
    let steps = w.app.undo.undo_stack.len();
    let select_all = egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    w.frame(vec![select_all], egui::Modifiers::COMMAND);
    w.plain(vec![egui::Event::Text("Hi-hat run".into())]);
    assert_eq!(w.clip().name, before, "nothing renamed while typing");
    w.plain(vec![key(egui::Key::Enter)]);
    w.plain(Vec::new());
    assert_eq!(
        w.clip().name,
        "Hi-hat run",
        "the library clip, which lane and Clips tab show"
    );
    assert_eq!(w.app.undo.undo_stack.len(), steps + 1, "one undo step");
    w.app.undo();
    assert_eq!(w.clip().name, before);

    w.app
        .rename_midi_clip(w.clip_id, "Renamed in the Clips tab")
        .unwrap();
    w.plain(Vec::new());
    assert!(
        w.shown.contains("Renamed in the Clips tab"),
        "the field follows the clip: {}",
        w.shown
    );
}
