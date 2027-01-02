//! A frame with no input must not touch any clip's notes: `Versioned::deref_mut` bumps the
//! generation that `publish_midi_notes` rebuilds on, so one view writing through `&mut` each
//! frame makes every destination rebuild each frame.

use crate::midi_clip::{LowerLane, MidiAutomationTarget, MidiClip, MidiNote};
use crate::midi_generator::GeneratorKind;
use crate::{InstrumentKind, SlimphonicApp};

struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
}

impl Rig {
    fn new() -> Self {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        Self {
            app: SlimphonicApp::new(ctx.clone(), None, None),
            ctx,
        }
    }

    /// A placed clip with two notes; returns its id.
    fn note_clip(&mut self) -> u64 {
        let track = self.app.add_track(InstrumentKind::TriadicSynth);
        let id = self.app.create_kept_midi_clip(Some(track));
        let clip = self
            .app
            .midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap();
        for (n, pitch, start) in [(1, 60, 0.0), (2, 64, 1.0)] {
            clip.notes_mut().push(MidiNote {
                id: n,
                note: pitch,
                start_beat: start,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
                expressions: Vec::new(),
            });
        }
        self.app.create_midi_instance(track, id, 0.0);
        id
    }

    fn clip(&mut self, id: u64) -> &mut MidiClip {
        self.app
            .midi_library
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
    }

    /// The panes and windows `update` draws, in its order, then the publish.
    fn frame(&mut self) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        let app = &mut self.app;
        crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            app.step_clip_preview(ctx);
            app.refresh_track_layout();
            app.with_main_window_edits(ctx, |app| {
                app.draw_top_bar(ui);
                app.draw_file_browser(ui);
                app.draw_mixer(ui);
                app.draw_bottom_panel(ui);
                app.draw_central_panel(ui);
            });
            app.draw_piano_roll_windows(ctx);
            app.draw_automation_editor_windows(ctx);
            let bar = app.bar_beats();
            app.publish_midi_notes(bar);
        });
    }

    fn generations(&self) -> Vec<(u64, u64)> {
        self.app
            .midi_library
            .iter()
            .map(|c| (c.id, c.notes.generation()))
            .collect()
    }

    /// One warm-up frame, then twenty with no input: no clip's notes may have changed.
    fn assert_quiet(&mut self) {
        self.frame();
        let before = self.generations();
        for _ in 0..20 {
            self.frame();
        }
        assert_eq!(self.generations(), before);
    }
}

#[test]
fn an_open_generator_editor_without_edits_does_not_rebuild_the_notes() {
    let mut rig = Rig::new();
    let init = rig.app.generator_init();
    let id = rig
        .app
        .create_generator_clip(GeneratorKind::Schrittmacher, init);
    let track = rig.app.add_track(InstrumentKind::TriadicSynth);
    rig.app.create_midi_instance(track, id, 0.0);
    rig.clip(id).show_piano_roll = true;
    rig.assert_quiet();
}

#[test]
fn an_open_automation_editor_without_edits_does_not_rebuild_the_notes() {
    let mut rig = Rig::new();
    rig.note_clip();
    let lane = rig.app.add_automation_track();
    let clip = rig.app.create_automation_clip(4.0);
    rig.app.create_automation_instance(lane, clip, 0.0);
    let lfo = rig.app.create_generated_automation_clip(Default::default());
    for c in rig.app.automation_library.iter_mut() {
        c.show_editor = c.id == clip || c.id == lfo;
    }
    rig.assert_quiet();
}

#[test]
fn an_open_controller_lane_without_edits_does_not_rebuild_the_notes() {
    let mut rig = Rig::new();
    let id = rig.note_clip();
    let target = MidiAutomationTarget::ModWheel;
    let clip = rig.clip(id);
    clip.controllers = vec![crate::midi_clip::curve(target, &[(0.0, 50.0)])];
    clip.lower_lane = LowerLane::Automation(target);
    clip.show_piano_roll = true;
    rig.assert_quiet();
}

#[test]
fn a_running_clip_preview_without_edits_does_not_rebuild_the_notes() {
    let mut rig = Rig::new();
    let id = rig.note_clip();
    rig.app.start_clip_preview(id);
    assert!(rig.app.clip_preview.is_some(), "the preview did not start");
    rig.assert_quiet();
}

#[test]
fn the_tracks_lanes_and_the_clips_tab_without_edits_do_not_rebuild_the_notes() {
    let mut rig = Rig::new();
    rig.note_clip();
    rig.app.left_tab = crate::ui::LeftTab::Clips;
    rig.assert_quiet();
}

#[test]
fn a_quiet_app_frame_rebuilds_no_notes() {
    let mut rig = Rig::new();
    let plain = rig.note_clip();
    rig.clip(plain).show_piano_roll = true;
    let banked = rig.note_clip();
    let target = MidiAutomationTarget::ModWheel;
    rig.clip(banked).controllers = vec![crate::midi_clip::curve(target, &[(0.0, 50.0)])];
    rig.clip(banked).lower_lane = LowerLane::Automation(target);
    let init = rig.app.generator_init();
    let generated = rig
        .app
        .create_generator_clip(GeneratorKind::Schrittmacher, init);
    let track = rig.app.add_track(InstrumentKind::TriadicSynth);
    rig.app.create_midi_instance(track, generated, 0.0);
    rig.clip(generated).show_piano_roll = true;
    let lane = rig.app.add_automation_track();
    let auto = rig.app.create_automation_clip(4.0);
    rig.app.create_automation_instance(lane, auto, 0.0);
    rig.app
        .automation_library
        .iter_mut()
        .for_each(|c| c.show_editor = c.id == auto);
    rig.app.left_tab = crate::ui::LeftTab::Clips;
    rig.app.start_clip_preview(plain);
    rig.assert_quiet();
}
