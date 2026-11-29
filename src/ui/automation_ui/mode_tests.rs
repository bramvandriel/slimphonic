//! The clip editor's mode dropdown: what it offers, what it changes, and its undo.

use super::*;
use crate::app_state::IdKind;
use crate::automation::modes::add_offset_of_percent;
use crate::automation::tempo::factor_of_percent;
use crate::lane_owner::LaneOwner;
use crate::midi_clip::MidiAutomationTarget;
use crate::AutomationClipInstance;
use crate::ClipKind;

const SCREEN: (f32, f32) = (1200.0, 800.0);

/// An app with one open points editor on a drawn clip (a point at 80 %).
struct Rig {
    ctx: egui::Context,
    app: SlimphonicApp,
    clip: u64,
}

impl Rig {
    fn new() -> Self {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let clip = app.create_automation_clip(4.0);
        let lib = app.automation_library.iter_mut().find(|c| c.id == clip);
        let lib = lib.expect("the new clip");
        lib.points[1].value = 80.0;
        lib.show_editor = true;
        let mut rig = Self { ctx, app, clip };
        rig.frame(Vec::new());
        rig
    }

    fn clip(&self) -> &AutomationLibraryClip {
        self.app
            .automation_library
            .iter()
            .find(|c| c.id == self.clip)
            .expect("the clip")
    }

    /// One frame; the texts it painted.
    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(SCREEN.0, SCREEN.1),
            )),
            modifiers: events
                .iter()
                .find_map(|e| match e {
                    egui::Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or_default(),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let output = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.draw_automation_editor_windows(ctx)
        });
        output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                _ => None,
            })
            .collect()
    }

    fn click(&mut self, at: egui::Pos2) -> Vec<(String, egui::Rect)> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)])
    }

    fn rect_of(&mut self, text: &str) -> egui::Rect {
        let shapes = self.frame(Vec::new());
        shapes
            .into_iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("no {text:?} painted"))
            .1
    }

    /// Opens the dropdown and returns the entries it lists.
    fn open_dropdown(&mut self) -> Vec<String> {
        let current = mode_name(self.clip().mode);
        let at = self.rect_of(current).center();
        self.click(at);
        let shapes = self.frame(Vec::new());
        ["Absolute", "Add", "Multiply"]
            .into_iter()
            // The closed box paints the current name once; a list entry paints it again.
            .filter(|name| {
                let n = shapes.iter().filter(|(t, _)| t == name).count();
                n > usize::from(*name == current)
            })
            .map(str::to_string)
            .collect()
    }

    /// Picks `name` from the open dropdown.
    fn pick(&mut self, name: &str) {
        let shapes = self.frame(Vec::new());
        // The list entry, not the closed box: the lower of the two.
        let at = shapes
            .iter()
            .filter(|(t, _)| t == name)
            .map(|(_, r)| r.center())
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("no entry {name:?}"));
        self.click(at);
        self.frame(Vec::new());
    }

    fn put_on_tempo_row(&mut self) {
        self.app
            .automation_library
            .iter_mut()
            .find(|c| c.id == self.clip)
            .expect("the clip")
            .domain = ClipDomain::Tempo;
        assert!(self
            .app
            .place_automation_instance(&LaneOwner::TempoRow, self.clip, 0.0));
    }
}

fn values(clip: &AutomationLibraryClip) -> Vec<f32> {
    clip.points.iter().map(|p| p.value).collect()
}

#[test]
fn the_dropdown_changes_the_mode_and_keeps_the_shape() {
    let mut rig = Rig::new();
    let drawn = rig.clip().points.clone();
    let reading = |rig: &Rig| EditorProfile::of(rig.clip().domain, rig.clip().mode).axis();
    assert_eq!(reading(&rig).text(80.0), "80");

    assert_eq!(rig.open_dropdown(), ["Absolute", "Add", "Multiply"]);
    rig.pick("Add");
    assert_eq!(rig.clip().mode, ClipMode::Add);
    assert_eq!(rig.clip().points, drawn, "the stored points are unchanged");
    assert_eq!(reading(&rig).text(80.0), "+30");
    assert!((add_offset_of_percent(80.0) - 30.0).abs() < 1e-4);

    rig.open_dropdown();
    rig.pick("Multiply");
    assert_eq!(rig.clip().mode, ClipMode::Multiply);
    assert_eq!(rig.clip().points, drawn);
    assert!((factor_of_percent(80.0) - 1.516).abs() < 1e-3);
    assert_eq!(reading(&rig).text(80.0), "\u{d7}1.52");

    // One app undo step per change.
    rig.app.undo();
    assert_eq!(rig.clip().mode, ClipMode::Add);
    rig.app.undo();
    assert_eq!(rig.clip().mode, ClipMode::Absolute);
}

#[test]
fn an_untouched_clip_moves_to_neutral_on_switching_to_add_or_multiply() {
    for mode in [ClipMode::Add, ClipMode::Multiply] {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let id = app.create_automation_clip(4.0);
        assert!(app.set_automation_clip_mode(id, mode));
        let clip = app.automation_library.iter().find(|c| c.id == id).unwrap();
        assert_eq!(values(clip), [50.0, 50.0], "{mode:?}");
        assert_eq!(clip.mode, mode);
    }
    // Absolute needs no move, and a drawn clip keeps its shape.
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let id = app.create_automation_clip(4.0);
    app.automation_library[0].points[1].value = 20.0;
    assert!(app.set_automation_clip_mode(id, ClipMode::Add));
    assert_eq!(values(&app.automation_library[0]), [0.0, 20.0]);
}

#[test]
fn undo_in_the_open_editor_brings_the_mode_and_view_back() {
    let mut rig = Rig::new();
    assert!(rig
        .app
        .set_automation_clip_mode(rig.clip, ClipMode::Multiply));
    let shapes = rig.frame(Vec::new());
    assert!(
        shapes.iter().any(|(t, _)| t == "\u{d7}2"),
        "the factor view"
    );
    assert!(!shapes.iter().any(|(t, _)| t == "100%"));

    let ctrl_z = |pressed| egui::Event::Key {
        key: egui::Key::Z,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    rig.frame(vec![ctrl_z(true)]);
    let shapes = rig.frame(vec![ctrl_z(false)]);
    assert_eq!(rig.clip().mode, ClipMode::Absolute);
    assert!(shapes.iter().any(|(t, _)| t == "100%"), "the percent view");
    assert_eq!(values(rig.clip()), [0.0, 80.0]);
}

#[test]
fn the_tempo_row_offers_no_add() {
    let mut rig = Rig::new();
    rig.put_on_tempo_row();
    let offers = rig.app.automation_clip_mode_offers(rig.clip);
    assert_eq!(offers.modes, [ClipMode::Absolute, ClipMode::Multiply]);
    assert_eq!(offers.locked, None);
    assert_eq!(rig.open_dropdown(), ["Absolute", "Multiply"]);
    assert!(!rig.app.set_automation_clip_mode(rig.clip, ClipMode::Add));
}

#[test]
fn a_piano_roll_lane_offers_only_absolute() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let midi = app.create_midi_clip(None);
    app.add_midi_clip_automation_at(midi, MidiAutomationTarget::ModWheel, 0.0, 4.0);
    let inst = app.midi_library[0].automation_lanes[0].instances[0].clone();
    let offers = app.automation_clip_mode_offers(inst.clip_id);
    assert_eq!(offers.modes, [ClipMode::Absolute]);
    assert!(!app.set_automation_clip_mode(inst.clip_id, ClipMode::Add));

    // Placed on a track too, it still fits both owners only as Absolute; and a clip on a
    // track alone gets all three.
    let track = app.add_automation_track();
    app.create_automation_instance(track, inst.clip_id, 0.0);
    assert_eq!(
        app.automation_clip_mode_offers(inst.clip_id).modes,
        [ClipMode::Absolute]
    );
    let lone = app.create_automation_clip(4.0);
    app.create_automation_instance(track, lone, 0.0);
    assert_eq!(app.automation_clip_mode_offers(lone).modes.len(), 3);
}

#[test]
fn a_generated_clip_on_the_tempo_row_is_locked_to_multiply() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let id = app.create_generated_automation_clip(Default::default());
    // U7 makes such a clip; built directly here.
    let clip = app.automation_library.iter_mut().find(|c| c.id == id);
    clip.expect("the clip").domain = ClipDomain::Tempo;
    let instance = app.ids.fresh(IdKind::Instance(ClipKind::Automation));
    app.tempo_row.instances.push(AutomationClipInstance {
        id: instance,
        clip_id: id,
        placement: crate::clip_placement::Placement::at(0.0),
    });
    let offers = app.automation_clip_mode_offers(id);
    assert_eq!(offers.modes, [ClipMode::Multiply]);
    assert!(offers.locked.is_some(), "greyed, with its reason");
    assert!(!app.set_automation_clip_mode(id, ClipMode::Absolute));
}
