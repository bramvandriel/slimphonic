use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::automation::tempo::{evaluate_tempo_row, percent_of_bpm, percent_of_factor};
use crate::automation::AutomationClipKind;
use crate::editor_window::EditorWindow;
use crate::lane_owner::LaneOwner;
use crate::loop_range::LoopRange;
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
        self.ctx.run(input, |ctx| app.draw_top_bar(ctx))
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
        self.app.app_undo_stack.len()
    }
}

fn row_clip(
    app: &SlimphonicApp,
    n: usize,
) -> (
    &crate::AutomationClipInstance,
    &crate::automation::AutomationLibraryClip,
) {
    let inst = &app.tempo_row.instances[n];
    let clip = app
        .automation_library
        .iter()
        .find(|c| c.id == inst.clip_id)
        .unwrap();
    (inst, clip)
}

fn values(clip: &crate::automation::AutomationLibraryClip) -> Vec<f32> {
    clip.points.iter().map(|p| p.value).collect()
}

/// A sample clip on a new track, so a tempo change has something to restretch.
fn with_a_sample_clip(app: &mut SlimphonicApp, at: f32) {
    let idx = app.add_track(crate::InstrumentKind::Sample);
    let wav = temp_wav("tempo_menu", 44100, 88200);
    app.create_sample_instance(idx, &wav, at);
    app.tracks[idx].sample_instances[0].stretch = crate::clip_mix::ClipStretch::Off;
    std::fs::remove_file(&wav).ok();
}

#[test]
fn each_preset_lands_on_the_loop_range_with_the_plans_values_and_opens_in_the_editor() {
    let mut rig = Rig::new();
    let app = &mut rig.app;
    app.song_loop.range = LoopRange::new(8.0, 16.0);
    app.add_tempo_preset(TempoPreset::Ritardando);
    app.add_tempo_preset(TempoPreset::Accelerando);
    app.add_tempo_preset(TempoPreset::Fermata);
    app.add_tempo_preset(TempoPreset::TempoChange);
    assert!(app.tempo_row_shown());
    let (inst, clip) = row_clip(app, 0);
    assert_eq!((inst.start_beat, clip.length_beats), (8.0, 8.0));
    assert_eq!(clip.kind, AutomationClipKind::Adjustment);
    assert_eq!(
        values(clip),
        [percent_of_factor(1.0), percent_of_factor(0.7)]
    );
    assert!(clip.points[0].tension > 0.0, "eased toward the end");
    let (_, accel) = row_clip(app, 1);
    assert_eq!(
        values(accel),
        [percent_of_factor(1.0), percent_of_factor(1.3)]
    );
    let (inst, fermata) = row_clip(app, 2);
    assert_eq!(
        (inst.start_beat, fermata.length_beats),
        (15.0, 1.0),
        "the last beat"
    );
    assert_eq!(values(fermata), [percent_of_factor(0.5); 2]);
    let (inst, change) = row_clip(app, 3);
    assert_eq!((inst.start_beat, change.length_beats), (8.0, 8.0));
    assert_eq!(change.kind, AutomationClipKind::Tempo);
    assert_eq!(
        values(change),
        [percent_of_bpm(120.0); 2],
        "the tempo there"
    );
    assert_eq!(
        app.open_editor_window(),
        Some(EditorWindow::Automation(change.id)),
        "the last preset's editor is the open one"
    );
    // Two fermatas stacked make the beat four times as long.
    app.add_tempo_preset(TempoPreset::Fermata);
    let row = app.placed_tempo_row();
    let fermatas_only = {
        let mut only = row.clone();
        only.adjustments.retain(|c| c.length_beats == 1.0);
        evaluate_tempo_row(&only, 120.0, 15.5)
    };
    assert_eq!(fermatas_only, 30.0);
}

#[test]
fn a_preset_without_a_loop_range_lands_on_the_last_bar_and_in_an_empty_song_on_bar_one() {
    let mut rig = Rig::new();
    rig.app.add_tempo_preset(TempoPreset::Ritardando);
    let (inst, clip) = row_clip(&rig.app, 0);
    assert_eq!((inst.start_beat, clip.length_beats), (0.0, 4.0));
    let mut rig = Rig::new();
    with_a_sample_clip(&mut rig.app, 20.0);
    rig.app.add_tempo_preset(TempoPreset::Accelerando);
    let (inst, clip) = row_clip(&rig.app, 0);
    assert_eq!(
        (inst.start_beat, clip.length_beats),
        (20.0, 4.0),
        "bar 6 of 6"
    );
}

#[test]
fn a_tempo_change_starts_from_the_tempo_a_tempo_clip_gives_there() {
    let mut rig = Rig::new();
    rig.app.song_loop.range = LoopRange::new(8.0, 12.0);
    let earlier = rig.app.push_library_automation_clip(Vec::new(), 4.0);
    {
        let clip = rig
            .app
            .automation_library
            .iter_mut()
            .find(|c| c.id == earlier)
            .unwrap();
        clip.kind = AutomationClipKind::Tempo;
        clip.points
            .iter_mut()
            .for_each(|p| p.value = percent_of_bpm(90.0));
    }
    assert!(rig
        .app
        .place_automation_instance(&LaneOwner::TempoRow, earlier, 0.0));
    rig.app.add_tempo_preset(TempoPreset::TempoChange);
    let (_, clip) = row_clip(&rig.app, 1);
    assert_eq!(values(clip), [percent_of_bpm(90.0); 2]);
}

#[test]
fn the_menu_entries_add_the_preset_show_the_row_and_open_the_editor() {
    let mut rig = Rig::new();
    rig.app.song_loop.range = LoopRange::new(8.0, 16.0);
    assert!(!rig.app.tempo_row_shown());
    rig.open_menu();
    let depth = rig.undo_depth();
    rig.pick("Add ritardando");
    assert_eq!(rig.app.tempo_row.instances.len(), 1);
    assert_eq!(rig.undo_depth(), depth + 1, "one undo step");
    assert!(rig.app.tempo_row_shown());
    let (inst, clip) = row_clip(&rig.app, 0);
    assert_eq!(inst.start_beat, 8.0);
    assert_eq!(
        rig.app.open_editor_window(),
        Some(EditorWindow::Automation(clip.id))
    );
}

#[test]
fn show_and_hide_tempo_row_toggle_an_empty_row_and_vanish_once_it_holds_a_clip() {
    let mut rig = Rig::new();
    rig.open_menu();
    rig.pick("Show tempo row");
    assert!(rig.app.tempo_row_shown());
    rig.open_menu();
    assert!(!rig.has_entry("Show tempo row"));
    rig.pick("Hide tempo row");
    assert!(!rig.app.tempo_row_shown());
    rig.app.add_tempo_preset(TempoPreset::Fermata);
    rig.app.refresh_tempo_row();
    rig.open_menu();
    assert!(!rig.has_entry("Show tempo row") && !rig.has_entry("Hide tempo row"));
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
fn a_row_edit_never_asks_to_restretch() {
    let mut rig = Rig::new();
    with_a_sample_clip(&mut rig.app, 0.0);
    rig.app.add_tempo_preset(TempoPreset::Ritardando);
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
        c.kind = AutomationClipKind::Tempo;
        c.points
            .iter_mut()
            .for_each(|p| p.value = percent_of_bpm(200.0));
    }
    rig.app
        .place_automation_instance(&LaneOwner::TempoRow, clip, 0.0);
    rig.app.add_tempo_preset(TempoPreset::Fermata);
    let (start, len) = rig.app.preset_range();
    let beat = start + len - 0.5;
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
        c.kind = AutomationClipKind::Tempo;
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
    let status = rig.app.status_message.clone().unwrap();
    assert!(
        status.starts_with("Start tempo 1") && status.ends_with("bar 9 on is set by a tempo clip"),
        "{status}"
    );
    rig.app.undo();
    assert_eq!(rig.app.tempo_bpm, 120.0);
}
