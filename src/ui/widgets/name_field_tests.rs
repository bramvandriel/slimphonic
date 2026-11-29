//! The editors' Name field through the app's real editor windows: the piano roll, the
//! automation editor, the LFO-macher, the Schrittmacher and the Groovebox commit a typed name
//! the same way, however the field lets go of it or the window closes.

use crate::editor_window::EditorWindow;
use crate::ui::widgets::{name_field_id, TypedNames};
use crate::SlimphonicApp;
use eframe::egui;

#[derive(Clone, Copy, Debug)]
enum Editor {
    PianoRoll,
    Automation,
    LfoMacher,
    Schrittmacher,
    Groovebox,
}

const EDITORS: [Editor; 5] = [
    Editor::PianoRoll,
    Editor::Automation,
    Editor::LfoMacher,
    Editor::Schrittmacher,
    Editor::Groovebox,
];

/// How a test closes the editor.
#[derive(Clone, Copy, Debug)]
enum Close {
    /// The window's own close button.
    Button,
    /// Escape in the field: the typing is dropped and the editor closes.
    FieldEscape,
    /// Escape in the main window, the field still holding the typing.
    MainWindowEscape,
    /// Another editor opening (the one-editor policy).
    AnotherEditor,
}

struct Rig {
    ctx: egui::Context,
    app: SlimphonicApp,
    time: f64,
    window: EditorWindow,
    /// An automation clip whose editor `Close::AnotherEditor` opens.
    other: u64,
    /// The modifiers held on every frame.
    modifiers: egui::Modifiers,
}

impl Rig {
    fn new(editor: Editor) -> Self {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let other = app.create_automation_clip(4.0);
        let window = match editor {
            Editor::PianoRoll => EditorWindow::PianoRoll(app.create_kept_midi_clip(None)),
            Editor::Automation => EditorWindow::Automation(app.create_automation_clip(4.0)),
            Editor::LfoMacher => {
                EditorWindow::Automation(app.create_generated_automation_clip(Default::default()))
            }
            Editor::Schrittmacher => {
                let kind = crate::midi_generator::GeneratorKind::Schrittmacher;
                EditorWindow::PianoRoll(app.create_generator_clip_from(kind, kind.init()))
            }
            Editor::Groovebox => {
                let drumkit =
                    crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
                let idx =
                    app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
                EditorWindow::Instrument(app.tracks[idx].id)
            }
        };
        app.open_editor(window);
        let mut rig = Rig {
            ctx,
            app,
            time: 0.0,
            window,
            other,
            modifiers: egui::Modifiers::NONE,
        };
        rig.frames(2);
        rig
    }

    /// One frame of every editor window; `close` sends the windows' close button.
    fn frame_with(&mut self, events: Vec<egui::Event>, close: bool) {
        self.time += 0.05;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            ..Default::default()
        };
        if close {
            // Headless, every viewport reads the root's input.
            let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            root.events.push(egui::ViewportEvent::Close);
        }
        let app = &mut self.app;
        let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_piano_roll_windows(ctx);
            app.draw_automation_editor_windows(ctx);
            app.draw_instrument_windows(ctx);
            // Only an editor's own Escape: the main window gets no key here.
            app.apply_editor_close_policy(ctx, false);
        });
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.frame_with(events, false);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn field(&self) -> egui::Rect {
        self.ctx
            .read_response(name_field_id(self.window))
            .expect("the Name field was drawn")
            .rect
    }

    fn click(&mut self, at: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(at, true)]);
        self.frame(vec![button(at, false)]);
    }

    /// Clicks into the field and types `text` at the end of the name.
    fn type_into_field(&mut self, text: &str) {
        self.click(self.field().center());
        self.frame(vec![key(egui::Key::End)]);
        self.frame(vec![egui::Event::Text(text.into())]);
    }

    fn name(&self) -> String {
        name_of(&self.app, self.window)
    }

    fn is_open(&self) -> bool {
        self.app.open_editor_window() == Some(self.window)
    }

    fn close(&mut self, how: Close) {
        match how {
            Close::Button => self.frame_with(Vec::new(), true),
            Close::FieldEscape => self.frame(vec![key(egui::Key::Escape)]),
            Close::MainWindowEscape => {
                let ctx = self.ctx.clone();
                self.app.apply_editor_close_policy(&ctx, true);
            }
            Close::AnotherEditor => self.app.open_editor(EditorWindow::Automation(self.other)),
        }
        self.frames(2);
    }

    fn steps(&self) -> usize {
        self.app.undo.undo_stack.len()
    }
}

fn name_of(app: &SlimphonicApp, window: EditorWindow) -> String {
    match window {
        EditorWindow::PianoRoll(id) => {
            let clip = app.midi_library.iter().find(|c| c.id == id).unwrap();
            clip.name.clone()
        }
        EditorWindow::Automation(id) => {
            let clip = app.automation_library.iter().find(|c| c.id == id).unwrap();
            clip.name.clone()
        }
        EditorWindow::Instrument(id) => {
            let track = app.tracks.iter().find(|t| t.id == id).unwrap();
            let groovebox = track.groovebox.as_ref().unwrap();
            groovebox.shown_name(&track.name).to_string()
        }
        other => panic!("no name field in {other:?}"),
    }
}

fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

impl Rig {
    /// Ctrl+Z, with Ctrl held on the frame as a real keyboard holds it.
    fn ctrl_z(&mut self) {
        self.modifiers = egui::Modifiers::COMMAND;
        let mut z = key(egui::Key::Z);
        if let egui::Event::Key { modifiers, .. } = &mut z {
            *modifiers = egui::Modifiers::COMMAND;
        }
        self.frame(vec![z]);
        self.modifiers = egui::Modifiers::NONE;
        self.frames(1);
    }
}

#[test]
fn enter_or_a_click_elsewhere_renames_in_every_editor_as_one_undo_step() {
    for editor in EDITORS {
        for by_click in [false, true] {
            let mut rig = Rig::new(editor);
            let before = rig.name();
            let steps = rig.steps();
            rig.type_into_field(" x");
            assert_eq!(
                rig.name(),
                before,
                "{editor:?}: nothing renamed while typing"
            );
            if by_click {
                let field = rig.field();
                rig.click(egui::pos2(field.left() - 20.0, field.center().y));
            } else {
                rig.frame(vec![key(egui::Key::Enter)]);
            }
            rig.frames(1);
            assert_eq!(
                rig.name(),
                format!("{before} x"),
                "{editor:?}, click {by_click}"
            );
            assert_eq!(rig.steps(), steps + 1, "{editor:?}: one undo step");
            rig.app.undo();
            assert_eq!(rig.name(), before, "{editor:?}");
        }
    }
}

#[test]
fn every_way_of_closing_an_editor_keeps_a_typed_name_as_one_undo_step() {
    for editor in EDITORS {
        for how in [
            Close::Button,
            Close::FieldEscape,
            Close::MainWindowEscape,
            Close::AnotherEditor,
        ] {
            let mut rig = Rig::new(editor);
            let before = rig.name();
            rig.type_into_field(" x");
            let steps = rig.steps();
            rig.close(how);
            assert!(!rig.is_open(), "{editor:?} {how:?}: closed");
            if matches!(how, Close::FieldEscape) {
                // Escape in the field cancels: the old name, no step, no typing left behind.
                assert_eq!(rig.name(), before, "{editor:?} {how:?}");
                assert_eq!(rig.steps(), steps, "{editor:?} {how:?}: no undo step");
                assert_eq!(
                    rig.app.renames.typed_names.take(rig.window),
                    None,
                    "{editor:?} {how:?}"
                );
                continue;
            }
            assert_eq!(rig.name(), format!("{before} x"), "{editor:?} {how:?}");
            assert_eq!(rig.steps(), steps + 1, "{editor:?} {how:?}: one undo step");
            rig.app.undo();
            assert_eq!(rig.name(), before, "{editor:?} {how:?}: undone");
        }
    }
}

#[test]
fn a_reopened_editor_shows_the_committed_name_and_no_leftover_typing() {
    for editor in EDITORS {
        let mut rig = Rig::new(editor);
        let before = rig.name();
        rig.type_into_field(" x");
        rig.close(Close::Button);
        rig.app.undo();
        rig.app.open_editor(rig.window);
        rig.frames(2);
        assert_eq!(rig.name(), before, "{editor:?}");
        assert_eq!(
            rig.app.renames.typed_names.take(rig.window),
            None,
            "{editor:?}"
        );
        // The field shows the name: typing at its end and Enter gives the name plus that.
        rig.type_into_field("y");
        rig.frame(vec![key(egui::Key::Enter)]);
        rig.frames(1);
        assert_eq!(rig.name(), format!("{before}y"), "{editor:?}");
    }
}

#[test]
fn deleting_a_clip_while_its_name_is_typed_commits_nothing_and_leaves_no_typing() {
    for editor in [
        Editor::PianoRoll,
        Editor::Automation,
        Editor::LfoMacher,
        Editor::Schrittmacher,
    ] {
        let mut rig = Rig::new(editor);
        let before = rig.name();
        rig.type_into_field(" x");
        let steps = rig.steps();
        match rig.window {
            EditorWindow::PianoRoll(id) => rig.app.delete_midi_clip(id),
            EditorWindow::Automation(id) => rig.app.delete_automation_clip(id),
            _ => unreachable!(),
        }
        rig.frames(2);
        assert_eq!(rig.steps(), steps + 1, "{editor:?}: the delete's step only");
        assert_eq!(
            rig.app.renames.typed_names.take(rig.window),
            None,
            "{editor:?}"
        );
        rig.app.undo();
        assert_eq!(rig.name(), before, "{editor:?}: back as it was");
    }
}

#[test]
fn a_midi_clip_and_an_automation_clip_with_one_number_keep_their_own_typing() {
    let mut rig = Rig::new(Editor::PianoRoll);
    let EditorWindow::PianoRoll(midi_id) = rig.window else {
        unreachable!()
    };
    // Ids are drawn from one source, so the two kinds only share a number by hand.
    let automation_id = midi_id;
    rig.app
        .automation_library
        .iter_mut()
        .find(|c| c.id == rig.other)
        .expect("the other editor's clip")
        .id = automation_id;
    rig.type_into_field(" x");
    let typed = TypedNames::new(&rig.ctx);
    assert_eq!(typed.take(EditorWindow::Automation(automation_id)), None);
    assert!(typed.take(EditorWindow::PianoRoll(midi_id)).is_some());
}

/// Ctrl+Z while the Name field has the keyboard is the field's, not the editor's history.
#[test]
fn ctrl_z_in_the_name_field_leaves_the_piano_rolls_and_the_automation_editors_edits() {
    for editor in [Editor::PianoRoll, Editor::Automation] {
        let mut rig = Rig::new(editor);
        let window = rig.window;
        let edited = |app: &SlimphonicApp| match window {
            EditorWindow::PianoRoll(id) => app
                .midi_library
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .notes
                .len(),
            EditorWindow::Automation(id) => {
                let clip = app.automation_library.iter().find(|c| c.id == id).unwrap();
                clip.points.len()
            }
            _ => unreachable!(),
        };
        let before = edited(&rig.app);
        match rig.window {
            EditorWindow::PianoRoll(id) => {
                let clip = rig
                    .app
                    .midi_library
                    .iter_mut()
                    .find(|c| c.id == id)
                    .unwrap();
                let snapshot = clip.history_entry();
                clip.history.push(snapshot);
                clip.notes.push(crate::midi_clip::MidiNote {
                    id: 1,
                    note: 60,
                    start_beat: 0.0,
                    length_beats: 1.0,
                    velocity: 100,
                    release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                    expressions: Vec::new(),
                });
            }
            EditorWindow::Automation(id) => {
                let clip = rig
                    .app
                    .automation_library
                    .iter_mut()
                    .find(|c| c.id == id)
                    .unwrap();
                clip.history.push((clip.points.clone(), clip.mode));
                let point = clip.points[0];
                clip.points.insert(1, point);
            }
            _ => unreachable!(),
        }
        assert_eq!(edited(&rig.app), before + 1, "{editor:?}: the edit");
        rig.type_into_field("z");
        rig.ctrl_z();
        assert_eq!(edited(&rig.app), before + 1, "{editor:?}: the edit stays");
        // Away from the field, the window's Ctrl+Z undoes it.
        let field = rig.field();
        rig.click(egui::pos2(field.left() - 20.0, field.center().y));
        rig.frames(1);
        rig.ctrl_z();
        assert_eq!(
            edited(&rig.app),
            before,
            "{editor:?}: undone outside the field"
        );
    }
}
