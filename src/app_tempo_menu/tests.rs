use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::automation::tempo::{percent_of_bpm, percent_of_factor};
use crate::automation::{ClipDomain, ClipMode};
use crate::lane_owner::LaneOwner;
use crate::ui::panel_probe::find_text;
use eframe::egui;

/// An app and the top bar's frames: real pointer events, with the clock in the input.
struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
    time: f64,
}

impl Rig {
    fn new() -> Self {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.tempo_bpm = 120.0;
        Self {
            app,
            ctx,
            time: 1.0,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 800.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        crate::headless_frame::run_frame(&self.ctx, input, |ui| app.draw_top_bar(ui))
    }

    /// Frames until the bar and any menu have settled; the last one's output.
    fn settle(&mut self) -> egui::FullOutput {
        self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn press(&mut self, pos: egui::Pos2, button: egui::PointerButton, pressed: bool) {
        let event = egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![event]);
    }

    fn click(&mut self, pos: egui::Pos2, button: egui::PointerButton) {
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.press(pos, button, true);
        self.press(pos, button, false);
        self.settle();
    }

    /// The tempo field's centre.
    fn field(&mut self) -> egui::Pos2 {
        let out = self.settle();
        out.shapes
            .iter()
            .find_map(|s| {
                let mut at = None;
                crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        if t.galley.text().ends_with(" BPM") {
                            at = Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                        }
                    }
                });
                at
            })
            .expect("the tempo field is drawn")
    }

    fn open_menu(&mut self) {
        let field = self.field();
        self.click(field, egui::PointerButton::Secondary);
    }

    /// Clicks the menu entry `label`; the menu must be open.
    fn pick(&mut self, label: &str) {
        let out = self.settle();
        let at = find_text(&out.shapes, label)
            .unwrap_or_else(|| panic!("{label:?} is in the menu"))
            .center();
        self.click(at, egui::PointerButton::Primary);
    }

    fn has_entry(&mut self, label: &str) -> bool {
        let out = self.settle();
        find_text(&out.shapes, label).is_some()
    }

    fn undo_depth(&self) -> usize {
        self.app.undo.undo_stack.len()
    }
}

/// A sample clip on a new track, so a tempo change has something to restretch.
fn with_a_sample_clip(app: &mut SlimphonicApp, at: f32) {
    let idx = app.add_track(crate::InstrumentKind::Sample);
    let wav = temp_wav("tempo_menu", 44100, 88200);
    app.create_sample_instance(idx, &wav, at);
    app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Off;
    std::fs::remove_file(&wav).ok();
}

/// A one-beat fermata over beat 3 (halves the tempo there), opened in the editor.
fn add_a_fermata(app: &mut SlimphonicApp) {
    app.add_row_clip(crate::app_tempo_row::RowClip {
        domain: ClipDomain::Tempo,
        mode: ClipMode::Multiply,
        name: "Fermata",
        start_beat: 3.0,
        length_beats: 1.0,
        line: [(percent_of_factor(0.5), 0.0); 2],
        discard_if_untouched: false,
    });
}

#[test]
fn the_tempo_menu_has_no_add_entries_and_shows_the_toggle_with_clips_present() {
    let mut rig = Rig::new();
    add_a_fermata(&mut rig.app);
    rig.open_menu();
    for label in [
        "Add tempo change",
        "Add ritardando",
        "Add accelerando",
        "Add fermata",
    ] {
        assert!(!rig.has_entry(label), "{label}");
    }
    assert!(rig.has_entry("Show tempo row") && rig.has_entry("Tap"));
}

#[test]
fn show_tempo_row_toggles_the_row_and_is_not_an_undo_step() {
    let mut rig = Rig::new();
    let depth = rig.undo_depth();
    rig.open_menu();
    rig.pick("Show tempo row");
    assert!(rig.app.tempo_row_shown());
    assert_eq!(rig.undo_depth(), depth);
    rig.open_menu();
    assert!(rig.has_entry("Show tempo row"), "one entry, a toggle");
    rig.pick("Show tempo row");
    assert!(!rig.app.tempo_row_shown());
    assert_eq!(rig.undo_depth(), depth);
}

#[test]
fn four_taps_half_a_second_apart_set_120_in_one_undo_step_and_the_menu_stays_open() {
    let mut rig = Rig::new();
    rig.app.tempo_bpm = 90.0;
    rig.open_menu();
    let depth = rig.undo_depth();
    for beat in 0..8 {
        rig.time = 10.0 + beat as f64 * 0.5;
        rig.pick("Tap");
        assert!(rig.has_entry("Tap"), "the menu stays open while tapping");
        if beat < 3 {
            assert_eq!(rig.app.tempo_bpm, 90.0, "no tempo before the fourth tap");
        }
    }
    assert_eq!(rig.app.tempo_bpm, 120.0);
    assert_eq!(rig.undo_depth(), depth + 1, "one undo step per run");
    rig.app.undo();
    assert_eq!(rig.app.tempo_bpm, 90.0);
}

#[test]
fn a_gap_over_two_seconds_starts_a_new_run_and_the_restretch_is_asked_once_per_run() {
    let mut rig = Rig::new();
    with_a_sample_clip(&mut rig.app, 0.0);
    rig.app.tempo_bpm = 90.0;
    for k in 0..6 {
        rig.app.tap_tempo(10.0 + k as f64 * 0.5);
    }
    assert_eq!(rig.app.tempo_bpm, 120.0);
    assert_eq!(rig.app.pending_tempo_restretch, None, "not per tap");
    rig.app.end_stale_tap_run(14.4);
    assert_eq!(
        rig.app.pending_tempo_restretch, None,
        "the run is not over yet"
    );
    rig.app.end_stale_tap_run(14.6);
    assert_eq!(rig.app.pending_tempo_restretch, Some((90.0, 120.0)));
    // The next run starts over, with its own undo step and its own question.
    rig.app.pending_tempo_restretch = None;
    let depth = rig.undo_depth();
    for k in 0..4 {
        rig.app.tap_tempo(20.0 + k as f64);
    }
    assert_eq!(rig.app.tempo_bpm, 60.0);
    assert_eq!(rig.undo_depth(), depth + 1);
    // A tap after a gap ends this run on the spot.
    rig.app.tap_tempo(30.0);
    assert_eq!(rig.app.pending_tempo_restretch, Some((120.0, 60.0)));
}

#[test]
fn a_tempo_edit_names_the_curves_inside_notes_only_when_there_are_some() {
    use crate::midi_clip::{
        ExpressionPoint, MidiClip, MidiNote, NoteExpression, NoteExpressionKind,
    };
    const WORDS: &str = "Aftertouch and bends inside notes follow the new tempo too.";
    for (points, sample_clip) in [(1, false), (2, false), (1, true), (2, true)] {
        let mut rig = Rig::new();
        if sample_clip {
            with_a_sample_clip(&mut rig.app, 0.0);
        }
        let mut clip = MidiClip::new(1, "Bends".to_string());
        let point = ExpressionPoint {
            offset_beats: 0.0,
            value: 0.5,
        };
        clip.notes.push(MidiNote {
            id: 1,
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: vec![NoteExpression {
                kind: NoteExpressionKind::Pressure,
                points: vec![point; points],
            }],
        });
        rig.app.midi_library.push(clip);
        rig.app.tempo_edit_from = Some(90.0);
        rig.app.finish_start_tempo_edit();
        let curves = points > 1;
        let said = (curves && !sample_clip).then_some(WORDS);
        assert_eq!(rig.app.status.text(), said, "{points} {sample_clip}");
        if sample_clip {
            let app = &mut rig.app;
            let mut shapes = Vec::new();
            for _ in 0..2 {
                shapes = crate::headless_frame::run_frame(&rig.ctx, Default::default(), |ui| {
                    app.draw_tempo_restretch_dialog(&ui.ctx().clone())
                })
                .shapes;
            }
            assert!(find_text(&shapes, "Leave").is_some());
            let mut named = false;
            for s in &shapes {
                crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                    if let egui::Shape::Text(t) = shape {
                        named |= t.galley.text().ends_with(WORDS);
                    }
                });
            }
            assert_eq!(named, curves);
        }
    }
}

#[test]
fn a_row_edit_never_asks_to_restretch() {
    let mut rig = Rig::new();
    with_a_sample_clip(&mut rig.app, 0.0);
    rig.app.add_tempo_clip_at(0.0);
    rig.app.add_tempo_clip_at(8.0);
    rig.settle();
    assert_eq!(rig.app.pending_tempo_restretch, None);
}

#[test]
fn the_field_shows_the_tempo_at_the_playhead_without_adjustments_and_the_heard_one_when_playing() {
    let mut rig = Rig::new();
    let clip = rig.app.push_library_automation_clip(Vec::new(), 8.0);
    {
        let c = rig
            .app
            .automation_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        c.domain = crate::automation::ClipDomain::Tempo;
        c.points
            .iter_mut()
            .for_each(|p| p.value = percent_of_bpm(200.0));
    }
    rig.app
        .place_automation_instance(&LaneOwner::TempoRow, clip, 0.0);
    add_a_fermata(&mut rig.app);
    let beat = 3.5;
    rig.app.playhead_beats = beat;
    rig.app.playing = false;
    assert_eq!(rig.app.tempo_field_value(), 200.0);
    rig.app.playing = true;
    assert_eq!(rig.app.tempo_field_value(), 100.0, "the fermata halves it");
}

#[test]
fn dragging_the_field_over_a_tempo_clip_edits_the_start_tempo_and_the_status_bar_says_so() {
    let mut rig = Rig::new();
    let clip = rig.app.push_library_automation_clip(Vec::new(), 64.0);
    {
        let c = rig
            .app
            .automation_library
            .iter_mut()
            .find(|c| c.id == clip)
            .unwrap();
        c.domain = crate::automation::ClipDomain::Tempo;
        c.points
            .iter_mut()
            .for_each(|p| p.value = percent_of_bpm(200.0));
    }
    rig.app
        .place_automation_instance(&LaneOwner::TempoRow, clip, 32.0);
    rig.app.playhead_beats = 36.0;
    assert_eq!(rig.app.tempo_clip_bar_at_playhead(), Some(9));
    let field = rig.field();
    assert!(rig.app.tempo_field_value() == 200.0);
    let depth = rig.undo_depth();
    rig.frame(vec![egui::Event::PointerMoved(field)]);
    rig.press(field, egui::PointerButton::Primary, true);
    for step in 1..=5 {
        rig.frame(vec![egui::Event::PointerMoved(
            field + egui::vec2(step as f32 * 2.0, 0.0),
        )]);
    }
    rig.press(
        field + egui::vec2(10.0, 0.0),
        egui::PointerButton::Primary,
        false,
    );
    rig.settle();
    assert!(
        rig.app.tempo_bpm > 120.0 && rig.app.tempo_bpm < 140.0,
        "{}",
        rig.app.tempo_bpm
    );
    assert_eq!(rig.undo_depth(), depth + 1, "one step per drag");
    let status = rig.app.status.text().unwrap().to_string();
    assert!(
        status.starts_with("Start tempo 1") && status.ends_with("bar 9 on is set by a tempo clip"),
        "{status}"
    );
    rig.app.undo();
    assert_eq!(rig.app.tempo_bpm, 120.0);
}
