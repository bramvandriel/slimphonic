//! Where an effect dropped on the MIDI and audio effects pane lands: the pure
//! landing rule, and a drop through the real pane.

use std::sync::Arc;

use eframe::egui;

use super::{
    effect_drop_index, effect_drop_line_x, CHAIN_POWER_PROBE_ID, EFFECT_SLOT_BYPASS_PROBE_ID,
    EFFECT_SLOT_HEADER_KNOB_PROBE_ID, EFFECT_SLOT_MENU_PROBE_ID, EFFECT_SLOT_RECTS_PROBE_ID,
};
use crate::editor_window::EditorWindow;
use crate::parameters::{ParameterId, ParameterOwner};
use crate::theme;
use crate::{AnyPluginInfo, DragPayload, SlimphonicApp};

/// Two 100-wide slots with a 10-wide gap between them.
fn spans() -> Vec<egui::Rangef> {
    vec![
        egui::Rangef::new(0.0, 100.0),
        egui::Rangef::new(110.0, 210.0),
    ]
}

#[test]
fn a_drop_between_two_slots_lands_between_them() {
    assert_eq!(effect_drop_index(105.0, &spans()), 1);
}

/// The left 40 % of a slot inserts before it, the right 60 % after it.
#[test]
fn the_left_forty_percent_inserts_before_and_the_rest_after() {
    let spans = spans();
    assert_eq!(effect_drop_index(1.0, &spans), 0);
    assert_eq!(effect_drop_index(39.9, &spans), 0);
    assert_eq!(effect_drop_index(40.1, &spans), 1);
    assert_eq!(effect_drop_index(99.0, &spans), 1);
    assert_eq!(effect_drop_index(149.9, &spans), 1);
    assert_eq!(effect_drop_index(150.1, &spans), 2);
    assert_eq!(effect_drop_index(209.0, &spans), 2);
}

#[test]
fn past_the_last_slot_or_on_an_empty_chain_appends() {
    assert_eq!(effect_drop_index(500.0, &spans()), 2);
    assert_eq!(effect_drop_index(-5.0, &spans()), 0);
    assert_eq!(effect_drop_index(42.0, &[]), 0);
}

/// The line sits in the middle of the gap it lands in, half a spacing
/// outside the chain's ends.
#[test]
fn the_insertion_line_sits_in_the_landing_gap() {
    let spans = spans();
    assert_eq!(effect_drop_line_x(0, &spans, 8.0, -1.0), -4.0);
    assert_eq!(effect_drop_line_x(1, &spans, 8.0, -1.0), 105.0);
    assert_eq!(effect_drop_line_x(2, &spans, 8.0, -1.0), 214.0);
    assert_eq!(effect_drop_line_x(0, &[], 8.0, -1.0), -1.0);
}

const SCREEN: egui::Vec2 = egui::vec2(1200.0, 700.0);

pub(super) fn bundled(dir: &str, file: &str) -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap(dir, file);
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

fn frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let time = ctx.input(|i| i.time) + 0.01;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(time),
        events,
        ..Default::default()
    };
    let drawn = crate::headless_frame::run_frame(ctx, input, |ui| app.draw_bottom_panel(ui));
    // The next frame's start, where a click's busy job runs.
    app.run_busy_jobs(ctx);
    drawn
}

fn slot_rects(ctx: &egui::Context) -> Vec<egui::Rect> {
    ctx.data(|d| d.get_temp::<Vec<egui::Rect>>(egui::Id::new(EFFECT_SLOT_RECTS_PROBE_ID)))
        .unwrap_or_default()
}

/// Every vertical line painted in the drop-highlight colour, by x.
fn drop_lines(output: &egui::FullOutput) -> Vec<f32> {
    let color = theme::palette().drag_drop_highlight;
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::LineSegment { points, stroke }
                if points[0].x == points[1].x && stroke.color == color =>
            {
                Some(points[0].x)
            }
            _ => None,
        })
        .collect()
}

fn release(pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn names(app: &SlimphonicApp, idx: usize) -> Vec<String> {
    app.tracks[idx]
        .track
        .effects
        .snapshot()
        .iter()
        .map(|s| s.display_name.clone())
        .collect()
}

/// A Delay dragged from the Browser onto the right part of the first of a
/// track's two effects (a Gate, then a Reverb) shows the insertion line in
/// the gap between them while hovering and lands there on release; the
/// Reverb's automation target and sidechain source, which name it by slot
/// id, stay on it at its new position. A second drop on the left part of
/// the Gate lands first.
#[test]
fn a_dropped_effect_lands_where_the_line_shows() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        let reverb = chain.effects.snapshot()[1].clone();
        reverb.set_live(crate::effects::SlotInput::Sidechain, Some(77));
        let auto = app.add_automation_track();
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackEffect(app.tracks[idx].id, reverb.id),
            0,
        );
        assert!(app.add_automation_target(auto, target));
        app.select_track(idx);
        let delay = bundled("slimphonic_delay", "delay.clap");

        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        assert_eq!(rects.len(), 2, "two slots drawn");
        // 70 % across the Gate: after it, so between the two.
        let pos = egui::pos2(
            rects[0].left() + rects[0].width() * 0.7,
            rects[0].center().y,
        );
        let gap = (rects[0].right() + rects[1].left()) / 2.0;

        app.dragging = Some(DragPayload::Plugin(delay.clone()));
        let hover = frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        assert_eq!(drop_lines(&hover), vec![gap], "the line in the landing gap");
        assert_eq!(
            names(&app, idx),
            ["Gate", "Reverb"],
            "nothing added while hovering"
        );

        frame(&mut app, &ctx, vec![release(pos)]);
        assert_eq!(names(&app, idx), ["Gate", "Delay", "Reverb"]);
        let moved = chain.effects.snapshot()[2].clone();
        assert_eq!(moved.id, reverb.id, "the Reverb is the same slot");
        assert_eq!(moved.chosen(crate::effects::SlotInput::Sidechain), Some(77));
        assert_eq!(app.tracks[auto].automation_targets, vec![target]);

        // 30 % across the Gate: before it.
        app.dragging = Some(DragPayload::Plugin(delay));
        let rects = slot_rects(&ctx);
        let pos = egui::pos2(
            rects[0].left() + rects[0].width() * 0.3,
            rects[0].center().y,
        );
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut app, &ctx, vec![release(pos)]);
        assert_eq!(names(&app, idx), ["Delay", "Gate", "Delay", "Reverb"]);
    });
}

/// A MIDI effect dragged over a Bus track's chain, which has no MIDI block, shows no line and
/// is refused on release with the status line; the plugin underneath is a real Delay, so an
/// accepted drop would show.
#[test]
fn a_midi_effect_dropped_on_a_track_without_a_midi_block_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.select_track(idx);
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        let pos = egui::pos2(
            rects[0].left() + rects[0].width() * 0.7,
            rects[0].center().y,
        );
        app.dragging = Some(DragPayload::Plugin(midi_effect()));
        let hover = frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        assert!(drop_lines(&hover).is_empty(), "no insertion line");
        frame(&mut app, &ctx, vec![release(pos)]);
        assert_eq!(names(&app, idx), ["Gate"]);
        assert!(midi_names(&app, idx).is_empty());
        assert!(
            status(&app).contains("takes no MIDI effects"),
            "{}",
            status(&app)
        );
    });
}

/// A drop opens the new slot's editor (the one-editor policy closes any
/// other); an add that names no position, as the "+" picker's does, does not.
#[test]
fn a_dropped_effect_opens_its_editor_and_an_appended_one_does_not() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.select_track(idx);
        assert!(app.open_editor_window().is_none(), "an add does not open");
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        let pos = egui::pos2(
            rects[0].left() + rects[0].width() * 0.7,
            rects[0].center().y,
        );
        app.dragging = Some(DragPayload::Plugin(bundled(
            "slimphonic_delay",
            "delay.clap",
        )));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        frame(&mut app, &ctx, vec![release(pos)]);
        let delay = chain.effects.snapshot()[1].clone();
        assert_eq!(delay.display_name, "Delay");
        assert_eq!(
            app.open_editor_window(),
            Some(EditorWindow::Effect(delay.id))
        );
    });
}

fn press(pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A slot's grab point: its header, left of the Bypass and Mix controls
/// (the parameter list below scrolls on a drag).
fn grab(slot: egui::Rect) -> egui::Pos2 {
    slot.left_top() + egui::vec2(24.0, 10.0)
}

/// Presses at `from`, moves through `path` and releases at its end.
fn drag_through(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    from: egui::Pos2,
    path: &[egui::Pos2],
) {
    frame(app, ctx, vec![egui::Event::PointerMoved(from), press(from)]);
    let mut at = from;
    for &to in path {
        for step in 1..=6 {
            let pos = at.lerp(to, step as f32 / 6.0);
            frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        at = to;
    }
    frame(app, ctx, vec![release(at)]);
    frame(app, ctx, Vec::new());
}

/// Reordering by dragging a slot in the pane is one app undo step per
/// drag that changes the order (the live reflow in between adds none); a
/// drag that ends where it started leaves no step. Undo puts the order
/// back.
#[test]
fn a_reorder_drag_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        app.select_track(idx);
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        assert_eq!(rects.len(), 2);
        let (first, second) = (grab(rects[0]), grab(rects[1]));

        let steps = app.undo.undo_stack.len();
        drag_through(&mut app, &ctx, first, &[second]);
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");

        drag_through(&mut app, &ctx, first, &[second, first]);
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "there and back: none");

        app.undo();
        assert_eq!(names(&app, idx), ["Gate", "Reverb"]);
        app.redo();
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
    });
}

/// A press on an effect's name drags the effect: labels are not selectable text, so the
/// name is not selected and the box takes the drag.
#[test]
fn a_heading_drag_reorders_the_effect() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        app.select_track(idx);
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        let drawn = frame(&mut app, &ctx, Vec::new());
        let name = crate::ui::panel_probe::find_text(&drawn.shapes, "Gate")
            .expect("the first box draws its name");
        drag_through(&mut app, &ctx, name.center(), &[rects[1].center()]);
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
    });
}

/// A right-click (press, then release) at `pos`, then one idle frame; returns
/// the slot whose context menu showed after it.
fn right_click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) -> Option<u64> {
    let probe = egui::Id::new(EFFECT_SLOT_MENU_PROBE_ID);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
    frame(app, ctx, vec![button(false)]);
    ctx.data_mut(|d| d.remove::<u64>(probe));
    frame(app, ctx, Vec::new());
    ctx.data(|d| d.get_temp::<u64>(probe))
}

/// Closes any open menu with a left click on empty pane space.
fn click_away(app: &mut SlimphonicApp, ctx: &egui::Context) {
    let away = egui::pos2(SCREEN.x - 20.0, SCREEN.y - 20.0);
    frame(app, ctx, vec![egui::Event::PointerMoved(away), press(away)]);
    frame(app, ctx, vec![release(away)]);
    frame(app, ctx, Vec::new());
}

/// A right-click anywhere on an effect slot (its name, the header's empty
/// middle, a parameter row's label, empty space low in the box) opens that
/// slot's menu; a right-click on a knob is the knob's own value box.
#[test]
fn a_right_click_anywhere_on_a_slot_opens_its_menu() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
        let slot_id = chain.effects.snapshot()[0].id;
        app.select_track(idx);
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rect = slot_rects(&ctx)[0];
        let knob = ctx
            .data(|d| {
                d.get_temp::<Option<egui::Rect>>(egui::Id::new(EFFECT_SLOT_HEADER_KNOB_PROBE_ID))
            })
            .flatten()
            .expect("the Reverb's header has its Mix knob");

        assert_eq!(
            right_click(&mut app, &ctx, knob.center()),
            None,
            "the knob's own"
        );
        click_away(&mut app, &ctx);

        let points = [
            ("name", rect.left_top() + egui::vec2(24.0, 10.0)),
            (
                "header middle",
                egui::pos2(rect.center().x, rect.top() + 10.0),
            ),
            (
                "a row's label",
                egui::pos2(rect.left() + 14.0, rect.center().y),
            ),
            (
                "low empty space",
                rect.left_bottom() + egui::vec2(6.0, -4.0),
            ),
            (
                "right edge",
                egui::pos2(rect.right() - 3.0, rect.center().y),
            ),
        ];
        for (what, pos) in points {
            assert_eq!(right_click(&mut app, &ctx, pos), Some(slot_id), "{what}");
            click_away(&mut app, &ctx);
        }
        assert_eq!(
            chain.effects.snapshot().len(),
            1,
            "a menu alone removes nothing"
        );
    });
}

/// An Automation track holds no effects: selecting one after a track with
/// a chain empties the pane, as at start-up, instead of leaving the last
/// chain on show; selecting the track again brings its chain back.
#[test]
fn selecting_an_automation_track_empties_the_pane() {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::for_test();
    let bus = app.add_track(crate::InstrumentKind::Bus);
    let bus_id = app.tracks[bus].id;
    let auto_id = crate::app_tracks::multi_track_tests::add_linked_automation(&mut app, bus);
    let auto = app.tracks.iter().position(|t| t.id == auto_id).unwrap();

    app.select_track(bus);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(app.effects_pane_track_id, Some(bus_id));

    let auto = app
        .tracks
        .iter()
        .position(|t| t.id == auto_id)
        .unwrap_or(auto);
    app.select_track(auto);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(app.effects_pane_track_id, None);
    assert!(!app.effects_pane_master);

    let bus = app.tracks.iter().position(|t| t.id == bus_id).unwrap();
    app.select_track(bus);
    frame(&mut app, &ctx, vec![]);
    assert_eq!(app.effects_pane_track_id, Some(bus_id));
}

/// A primary click at `pos` (press, release, idle frame).
fn click_at(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(pos)]);
    frame(app, ctx, vec![release(pos)]);
    frame(app, ctx, Vec::new());
}

/// A click on the pane's bare background steers the Browser to Effects,
/// whether or not a chain is shown; a click on a slot does not.
#[test]
fn a_click_on_the_pane_background_switches_the_browser_to_effects() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.select_track(idx);
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let slot = slot_rects(&ctx)[0];
        let bottom = ctx.content_rect().bottom();

        app.left_tab = crate::ui::LeftTab::Samples;
        click_at(&mut app, &ctx, grab(slot));
        assert_eq!(app.left_tab, crate::ui::LeftTab::Samples, "a slot click");

        let bare = egui::pos2(1100.0, bottom - 20.0);
        click_at(&mut app, &ctx, bare);
        assert_eq!(app.left_tab, crate::ui::LeftTab::Effects);

        app.selection = crate::Selection::None;
        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        app.left_tab = crate::ui::LeftTab::Samples;
        click_at(&mut app, &ctx, bare);
        assert_eq!(app.left_tab, crate::ui::LeftTab::Effects, "no chain shown");
    });
}

// ---- Carrying a configured effect to another track (`app_effect_move.rs`) ----

/// The panes the drag crosses, drawn in the app's own order, with the
/// modifiers on the top-level input and the release clearing the drag as
/// `update` does.
fn full_frame(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    mods: egui::Modifiers,
) -> egui::FullOutput {
    let time = ctx.input(|i| i.time) + 0.01;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(time),
        modifiers: mods,
        events,
        ..Default::default()
    };
    let drawn = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.handle_effect_drag(ctx);
        app.refresh_track_layout();
        app.draw_mixer(ui);
        app.draw_bottom_panel(ui);
        app.draw_central_panel(ui);
        if ctx.input(|i| i.pointer.any_released()) {
            app.dragging = None;
        }
    });
    app.run_busy_jobs(ctx);
    drawn
}

/// A rig: track 0 with a Gate then a Reverb, selected, plus an empty
/// Instrument track 1 and an Automation track 2.
pub(super) struct Rig {
    pub(super) app: SlimphonicApp,
    pub(super) ctx: egui::Context,
    _driver: crate::audio_backend::fake::FakeDriver,
}

pub(super) fn rig() -> Rig {
    let ctx = crate::fonts::context();
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    let a = app.add_empty_instrument_track();
    let chain = app.tracks[a].track.clone();
    app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
    app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
    app.add_empty_instrument_track();
    app.add_automation_track();
    app.select_track(a);
    for _ in 0..3 {
        full_frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    }
    Rig {
        app,
        ctx,
        _driver: driver,
    }
}

impl Rig {
    pub(super) fn frame(
        &mut self,
        events: Vec<egui::Event>,
        mods: egui::Modifiers,
    ) -> egui::FullOutput {
        full_frame(&mut self.app, &self.ctx, events, mods)
    }

    fn tracks_row(&self, idx: usize) -> egui::Pos2 {
        crate::ui::tracks::TracksLayoutProbe::last(&self.ctx).rows[idx]
            .0
            .center()
    }

    fn mixer_row(&self, idx: usize) -> egui::Pos2 {
        let id = self.app.tracks[idx].id;
        self.ctx
            .data(|d| {
                d.get_temp::<Vec<(u64, egui::Rect)>>(egui::Id::new(crate::ui::mixer::ROWS_PROBE_ID))
            })
            .expect("the Mixer was drawn")
            .into_iter()
            .find(|(t, _)| *t == id)
            .expect("the strip was drawn")
            .1
            .center()
    }

    fn master_pane(&self) -> egui::Pos2 {
        self.ctx
            .data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::mixer::MASTER_PANE_PROBE_ID))
            })
            .expect("the Mixer was drawn")
            .center()
    }

    fn first_slot(&self) -> egui::Pos2 {
        grab(slot_rects(&self.ctx)[0])
    }

    /// Presses on the first slot and moves to `to`, a step per frame.
    fn drag_to(&mut self, to: egui::Pos2, mods: egui::Modifiers) {
        let from = self.first_slot();
        self.frame(vec![egui::Event::PointerMoved(from), press(from)], mods);
        for step in 1..=6 {
            let pos = from.lerp(to, step as f32 / 6.0);
            self.frame(vec![egui::Event::PointerMoved(pos)], mods);
        }
    }

    fn let_go(&mut self, at: egui::Pos2, mods: egui::Modifiers) {
        self.frame(vec![release(at)], mods);
        self.frame(Vec::new(), egui::Modifiers::NONE);
    }

    fn names(&self, idx: usize) -> Vec<String> {
        names(&self.app, idx)
    }

    fn carried(&self) -> bool {
        matches!(self.app.dragging, Some(DragPayload::EffectSlot { .. }))
    }
}

fn highlights(output: &egui::FullOutput) -> usize {
    let color = theme::palette().drag_drop_highlight;
    output
        .shapes
        .iter()
        .filter(|clipped| {
            matches!(&clipped.shape, egui::Shape::Rect(r)
                if r.stroke.color == color)
        })
        .count()
}

#[test]
fn a_plain_drag_from_a_slot_onto_another_track_moves_the_effect() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let steps = r.app.undo.undo_stack.len();
        let target = r.tracks_row(1);
        r.drag_to(target, egui::Modifiers::NONE);
        assert!(
            r.carried(),
            "out of the pane the reorder is a carried effect"
        );
        assert_eq!(r.names(0), ["Gate", "Reverb"], "the chain is back in order");
        let hover = r.frame(Vec::new(), egui::Modifiers::NONE);
        assert!(highlights(&hover) > 0, "the row lights up");
        r.let_go(target, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Reverb"]);
        assert_eq!(r.names(1), ["Gate"]);
        assert_eq!(r.app.undo.undo_stack.len(), steps + 1, "one undo step");
        assert!(r.app.dragging.is_none());
    });
}

#[test]
fn a_ctrl_drag_copies_the_effect() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let ctrl = egui::Modifiers::COMMAND;
        let target = r.mixer_row(1);
        r.drag_to(target, ctrl);
        r.let_go(target, ctrl);
        assert_eq!(r.names(0), ["Gate", "Reverb"], "the original stays");
        assert_eq!(r.names(1), ["Gate"]);
    });
}

#[test]
fn releasing_ctrl_mid_drag_turns_the_copy_into_a_move() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let target = r.tracks_row(1);
        r.drag_to(target, egui::Modifiers::COMMAND);
        r.frame(Vec::new(), egui::Modifiers::NONE);
        r.let_go(target, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Reverb"]);
        assert_eq!(r.names(1), ["Gate"]);
    });
}

#[test]
fn an_automation_row_does_not_highlight_and_refuses_the_drop() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let steps = r.app.undo.undo_stack.len();
        let target = r.tracks_row(2);
        r.drag_to(target, egui::Modifiers::NONE);
        let hover = r.frame(Vec::new(), egui::Modifiers::NONE);
        assert_eq!(highlights(&hover), 0, "no row lights up");
        r.let_go(target, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Gate", "Reverb"]);
        assert_eq!(r.app.undo.undo_stack.len(), steps);
        let msg = r.app.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("takes no effects"), "{msg}");
    });
}

#[test]
fn dropping_on_masters_mixer_row_copies_to_master() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let master = r
            .app
            .audio
            .as_ref()
            .expect("an engine")
            .master_effects
            .clone();
        let ctrl = egui::Modifiers::COMMAND;
        let target = r.master_pane();
        r.drag_to(target, ctrl);
        r.let_go(target, ctrl);
        let on_master: Vec<String> = master
            .snapshot()
            .iter()
            .map(|s| s.display_name.clone())
            .collect();
        assert_eq!(on_master, ["Gate"]);
        assert_eq!(r.names(0), ["Gate", "Reverb"], "a copy leaves the original");
    });
}

#[test]
fn the_cursor_is_grabbing_copy_or_no_drop() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let row = r.tracks_row(1);
        r.drag_to(row, egui::Modifiers::NONE);
        let icon = |o: egui::FullOutput| o.platform_output.cursor_icon;
        assert_eq!(
            icon(r.frame(Vec::new(), egui::Modifiers::NONE)),
            egui::CursorIcon::Grabbing
        );
        assert_eq!(
            icon(r.frame(Vec::new(), egui::Modifiers::COMMAND)),
            egui::CursorIcon::Copy,
            "Ctrl held mid-drag"
        );
        assert_eq!(
            icon(r.frame(Vec::new(), egui::Modifiers::NONE)),
            egui::CursorIcon::Grabbing,
            "and released again"
        );
        let refused = r.tracks_row(2);
        r.frame(
            vec![egui::Event::PointerMoved(refused)],
            egui::Modifiers::NONE,
        );
        assert_eq!(
            icon(r.frame(Vec::new(), egui::Modifiers::NONE)),
            egui::CursorIcon::NoDrop
        );
    });
}

#[test]
fn a_drag_inside_the_pane_still_reorders() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let rects = slot_rects(&r.ctx);
        let to = grab(rects[1]);
        let from = r.first_slot();
        r.frame(
            vec![egui::Event::PointerMoved(from), press(from)],
            egui::Modifiers::NONE,
        );
        for step in 1..=6 {
            let pos = from.lerp(to, step as f32 / 6.0);
            r.frame(vec![egui::Event::PointerMoved(pos)], egui::Modifiers::NONE);
            assert!(!r.carried(), "never leaves the pane");
        }
        r.let_go(to, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Reverb", "Gate"]);
    });
}

#[test]
fn a_drag_let_go_while_the_pane_shows_another_track_is_forgotten() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let (from, to) = (r.first_slot(), grab(slot_rects(&r.ctx)[1]));
        let held = from + egui::vec2(12.0, 0.0);
        let none = egui::Modifiers::NONE;
        r.frame(vec![egui::Event::PointerMoved(from), press(from)], none);
        r.frame(vec![egui::Event::PointerMoved(held)], none);
        r.app.select_track(1);
        r.frame(Vec::new(), none);
        r.let_go(held, none);
        r.app.select_track(0);
        r.frame(Vec::new(), none);
        r.frame(vec![egui::Event::PointerMoved(to)], none);
        assert_eq!(r.names(0), ["Gate", "Reverb"]);
    });
}

#[test]
fn a_carried_effect_that_comes_back_over_the_pane_resumes_the_reorder() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let rects = slot_rects(&r.ctx);
        let second = grab(rects[1]);
        let away = r.tracks_row(1);
        r.drag_to(away, egui::Modifiers::NONE);
        assert!(r.carried());
        for step in 1..=6 {
            let pos = away.lerp(second, step as f32 / 6.0);
            r.frame(vec![egui::Event::PointerMoved(pos)], egui::Modifiers::NONE);
        }
        assert!(!r.carried(), "back in the pane");
        r.let_go(second, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Reverb", "Gate"]);
        assert_eq!(r.names(1), Vec::<String>::new());
    });
}

#[test]
fn escape_cancels_the_drag() {
    crate::settings::with_temp_config_home(|| {
        let mut r = rig();
        let target = r.tracks_row(1);
        r.drag_to(target, egui::Modifiers::NONE);
        assert!(r.carried());
        let escape = |pressed| egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        r.frame(vec![escape(true), escape(false)], egui::Modifiers::NONE);
        assert!(!r.carried());
        r.let_go(target, egui::Modifiers::NONE);
        assert_eq!(r.names(0), ["Gate", "Reverb"]);
        assert_eq!(r.names(1), Vec::<String>::new());
    });
}

/// A track with a Gate and a Reverb, selected, the project saved and the undo stack empty.
fn saved_rig() -> (egui::Context, SlimphonicApp) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_empty_instrument_track();
    let chain = app.tracks[idx].track.clone();
    app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
    app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_reverb", "reverb.clap"));
    app.select_track(idx);
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    for _ in 0..3 {
        frame(&mut app, &ctx, Vec::new());
    }
    app.undo.undo_stack.clear();
    app.mark_saved();
    (ctx, app)
}

fn probed_rect(ctx: &egui::Context, id: &str) -> egui::Rect {
    ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(id)))
        .expect("the switch was drawn")
}

fn click_frames(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(pos)]);
    frame(app, ctx, vec![release(pos)]);
    frame(app, ctx, Vec::new());
}

#[test]
fn a_chain_power_click_is_one_step() {
    let (ctx, mut app) = saved_rig();
    let chain = app.tracks[0].track.clone();
    let at = probed_rect(&ctx, CHAIN_POWER_PROBE_ID).center();
    click_frames(&mut app, &ctx, at);
    assert!(!chain.effects.is_enabled());
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert!(app.has_unsaved_work());
    app.undo();
    assert!(chain.effects.is_enabled());
    app.redo();
    assert!(!chain.effects.is_enabled());
}

#[test]
fn undo_of_a_bypass_click_restores_it_on_a_kept_slot() {
    let (ctx, mut app) = saved_rig();
    let slot = app.tracks[0].track.effects.snapshot()[1].clone();
    // The last header drawn is the Reverb's, the second slot.
    let at = probed_rect(&ctx, EFFECT_SLOT_BYPASS_PROBE_ID).center();
    click_frames(&mut app, &ctx, at);
    assert!(slot.is_bypassed());
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert!(app.has_unsaved_work());
    app.undo();
    assert!(!slot.is_bypassed());
    assert!(
        Arc::ptr_eq(&slot, &app.tracks[0].track.effects.snapshot()[1]),
        "the slot is the same one"
    );
    app.redo();
    assert!(slot.is_bypassed());
}

#[test]
fn undo_of_a_sidechain_pick_restores_it() {
    let (_ctx, mut app) = saved_rig();
    let slot = app.tracks[0].track.effects.snapshot()[0].clone();
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(5));
    app.push_effect_step(crate::app_undo::EffectStep::Source(
        slot.id,
        crate::effects::SlotInput::Sidechain,
        None,
    ));
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(9));
    app.push_effect_step(crate::app_undo::EffectStep::Source(
        slot.id,
        crate::effects::SlotInput::Sidechain,
        Some(5),
    ));
    app.undo();
    assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), Some(5));
    app.undo();
    assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), None);
    app.redo();
    assert_eq!(slot.chosen(crate::effects::SlotInput::Sidechain), Some(5));
}

// ---- The pane's height in the whole window ----

/// One frame of every root pane, in `App::ui`'s order.
fn window_frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    let time = ctx.input(|i| i.time) + 0.01;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
        time: Some(time),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.handle_effect_drag(ctx);
        app.refresh_track_layout();
        app.draw_top_bar(ui);
        app.draw_file_browser(ui);
        app.draw_mixer(ui);
        app.draw_bottom_panel(ui);
        app.draw_central_panel(ui);
        if ctx.input(|i| i.pointer.any_released()) {
            app.dragging = None;
        }
    });
    app.run_busy_jobs(ctx);
}

fn panel_rect(ctx: &egui::Context, id: &str) -> egui::Rect {
    egui::PanelState::load(ctx, egui::Id::new(id))
        .unwrap_or_else(|| panic!("{id} was drawn"))
        .rect
}

/// Three idle frames, then the MIDI and audio effects pane's rect, after checking that no
/// root pane reaches below the window.
fn settled_pane(app: &mut SlimphonicApp, ctx: &egui::Context) -> egui::Rect {
    for _ in 0..3 {
        window_frame(app, ctx, Vec::new());
    }
    for id in ["feedback_row", "file_browser", "mixer", "bottom_panel"] {
        let bottom = panel_rect(ctx, id).bottom();
        assert!(
            bottom <= SCREEN.y,
            "{id} ends at {bottom}, below the window"
        );
    }
    panel_rect(ctx, "bottom_panel")
}

/// A click on the pane's background (which turns the Browser to its Effects tab) and an
/// effect dropped into it leave the pane its height, its bottom on the window's; so does
/// every Browser tab.
#[test]
fn the_effects_pane_keeps_its_height_after_a_click_and_a_drop() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.select_track(idx);
        let full = settled_pane(&mut app, &ctx);
        assert_eq!(full.bottom(), SCREEN.y);
        assert_eq!(full.height(), super::effects_pane_height(&ctx));

        let bare = egui::pos2(full.right() - 20.0, full.bottom() - 20.0);
        window_frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(bare), press(bare)],
        );
        window_frame(&mut app, &ctx, vec![release(bare)]);
        assert_eq!(app.left_tab, crate::ui::LeftTab::Effects);
        assert_eq!(
            settled_pane(&mut app, &ctx),
            full,
            "after a click on the background"
        );

        let pos = grab(slot_rects(&ctx)[0]);
        app.dragging = Some(DragPayload::Plugin(bundled(
            "slimphonic_delay",
            "delay.clap",
        )));
        window_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        window_frame(&mut app, &ctx, vec![release(pos)]);
        assert_eq!(names(&app, idx).len(), 2, "the drop landed");
        assert_eq!(settled_pane(&mut app, &ctx), full, "after a drop");

        for tab in [
            crate::ui::LeftTab::Samples,
            crate::ui::LeftTab::Instruments,
            crate::ui::LeftTab::Effects,
            crate::ui::LeftTab::Clips,
        ] {
            app.left_tab = tab;
            assert_eq!(settled_pane(&mut app, &ctx), full, "on the {tab:?} tab");
        }
    });
}

// ---- The MIDI block: a track's MIDI effects left of a separator, its audio chain right ----

/// A real Delay filed as a MIDI effect (`note-effect`), so a load succeeds.
fn midi_effect() -> AnyPluginInfo {
    let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
    let mut info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    info.features.push("note-effect".into());
    let plugin = AnyPluginInfo::from_arc(Arc::new(info));
    assert_eq!(plugin.kind(), crate::HostedKind::MidiEffect);
    plugin
}

fn midi_names(app: &SlimphonicApp, idx: usize) -> Vec<String> {
    app.tracks[idx]
        .track
        .midi_effects
        .snapshot()
        .iter()
        .map(|s| s.display_name.clone())
        .collect()
}

fn midi_slot_rects(ctx: &egui::Context) -> Vec<egui::Rect> {
    ctx.data(|d| {
        d.get_temp::<Vec<egui::Rect>>(super::slot_rects_probe_id(crate::effects::EffectRole::Midi))
    })
    .unwrap_or_default()
}

/// The MIDI block, the separator and the audio block of the last pane drawn with a MIDI
/// block; `None` when it showed none.
fn blocks(ctx: &egui::Context) -> Option<[egui::Rect; 3]> {
    ctx.data(|d| d.get_temp::<[egui::Rect; 3]>(egui::Id::new(super::EFFECT_BLOCKS_PROBE_ID)))
}

fn forget_blocks(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<[egui::Rect; 3]>(egui::Id::new(super::EFFECT_BLOCKS_PROBE_ID)));
}

/// An app with one Instrument track, selected: `midi` on its MIDI chain and `audio` on its
/// audio chain, then two idle frames of the pane.
fn midi_app(midi: &[(&str, &str)], audio: &[(&str, &str)]) -> (egui::Context, SlimphonicApp) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let idx = app.add_empty_instrument_track();
    let handle = app.tracks[idx].track.clone();
    for (dir, file) in midi {
        app.add_effect_to_chain(&handle.midi_effects, &bundled(dir, file));
    }
    for (dir, file) in audio {
        app.add_effect_to_chain(&handle.effects, &bundled(dir, file));
    }
    app.select_track(idx);
    for _ in 0..2 {
        frame(&mut app, &ctx, Vec::new());
    }
    (ctx, app)
}

const GATE: (&str, &str) = ("slimphonic_gate", "gate.clap");
const REVERB: (&str, &str) = ("slimphonic_reverb", "reverb.clap");

fn status(app: &SlimphonicApp) -> String {
    app.status.text().unwrap_or_default().to_string()
}

/// An instrument track's pane draws its MIDI group, a 1 px separator and its audio chain
/// left to right, then the one Add button; an empty MIDI group takes no width and has no
/// box. Master and a Bus track show no MIDI block, only the Add button.
#[test]
fn the_pane_of_an_instrument_track_shows_the_midi_block_the_separator_and_the_audio_chain() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[], &[GATE]);
        let out = frame(&mut app, &ctx, Vec::new());
        let [midi, separator, audio] = blocks(&ctx).expect("a MIDI block");
        assert_eq!(
            midi.width(),
            0.0,
            "an empty MIDI group draws nothing: {midi:?}"
        );
        assert!(
            midi.right() < separator.center().x,
            "{midi:?} {separator:?}"
        );
        assert!(
            separator.center().x < audio.left(),
            "{separator:?} {audio:?}"
        );
        let gate = slot_rects(&ctx)[0];
        assert!(
            audio.contains_rect(gate),
            "the Gate is in the audio block: {gate:?} {audio:?} {midi:?}"
        );
        assert!(
            gate.left() > separator.center().x,
            "the first slot is clear of the separator"
        );
        let separator_color = ctx
            .global_style()
            .visuals
            .widgets
            .noninteractive
            .bg_stroke
            .color;
        let painted = out.shapes.iter().any(|c| {
            matches!(&c.shape, egui::Shape::LineSegment { points, stroke }
                if points[0].x == separator.center().x
                    && points[1].x == separator.center().x
                    && stroke.width == theme::BORDER_WIDTH
                    && stroke.color == separator_color)
        });
        assert!(painted, "the separator is painted");
        assert_eq!(text_rects(&out, ADD_LABEL).len(), 1, "one Add button");

        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        let bus = app.add_track(crate::InstrumentKind::Bus);
        for (what, select) in [("Master", None), ("a Bus", Some(bus))] {
            match select {
                Some(idx) => app.select_track(idx),
                None => app.selection = crate::Selection::Master,
            }
            forget_blocks(&ctx);
            frame(&mut app, &ctx, Vec::new());
            assert!(blocks(&ctx).is_none(), "{what} shows no MIDI block");
            let out = frame(&mut app, &ctx, Vec::new());
            assert_eq!(
                text_rects(&out, ADD_LABEL).len(),
                1,
                "{what}: one Add button"
            );
        }
    });
}

/// Where each text `wanted` was painted in `out`.
fn text_rects(out: &egui::FullOutput, wanted: &str) -> Vec<egui::Rect> {
    let mut found = Vec::new();
    for c in &out.shapes {
        crate::ui::panel_probe::walk(&c.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == wanted {
                    found.push(t.galley.rect.translate(t.pos.to_vec2()));
                }
            }
        });
    }
    found
}

/// How many lines each text `wanted` was laid out in, in `out`.
fn galley_rows(out: &egui::FullOutput, wanted: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for c in &out.shapes {
        crate::ui::panel_probe::walk(&c.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == wanted {
                    found.push(t.galley.rows.len());
                }
            }
        });
    }
    found
}

/// What the one Add button says, one word per line.
const ADD_LABEL: &str = "+\nAdd\neffect";

/// The width of a chain's "+" box before the one Add button: an empty MIDI chain's "+ MIDI effect".
const OLD_EMPTY_ADD_BOX_WIDTH: f32 = 99.0;

/// The Add button as the last frame drew it; `None` when it was not drawn.
fn add_box(ctx: &egui::Context) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(super::ADD_BOX_PROBE_ID)))
}

fn forget_add_box(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<egui::Rect>(egui::Id::new(super::ADD_BOX_PROBE_ID)));
}

/// An empty track's one Add button reads "+ / Add / effect" on three lines, narrower than the
/// old one-line box, its label inside it, and sits inside the pane even in a narrow window; the
/// old per-block boxes' labels are gone.
#[test]
fn an_empty_track_has_one_add_box_of_three_lines_and_no_per_block_boxes() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[], &[]);
        for width in [SCREEN.x, 420.0] {
            let input = |events| egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, SCREEN.y),
                )),
                time: Some(ctx.input(|i| i.time) + 0.01),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input(Vec::new()), |ui| {
                app.draw_bottom_panel(ui)
            });
            let out = crate::headless_frame::run_frame(&ctx, input(Vec::new()), |ui| {
                app.draw_bottom_panel(ui)
            });
            let rect = add_box(&ctx).expect("the Add button was drawn");
            let text = text_rects(&out, ADD_LABEL);
            assert_eq!(text.len(), 1, "one Add label at {width}");
            assert!(rect.contains_rect(text[0]), "{text:?} in {rect:?}");
            assert_eq!(galley_rows(&out, ADD_LABEL), [3], "three lines");
            assert!(
                rect.width() < OLD_EMPTY_ADD_BOX_WIDTH,
                "narrower than the old box: {rect:?}"
            );
            assert!(
                rect.right() <= width,
                "inside the pane at {width}: {rect:?}"
            );
            for old in ["+\nMIDI\neffects", "+\nAudio\neffects"] {
                assert!(text_rects(&out, old).is_empty(), "no {old:?} box");
            }
        }
    });
}

/// The Add button is the last box of the row, after the audio slots; the MIDI group ends at
/// its last slot.
#[test]
fn the_add_box_ends_the_row_after_the_audio_slots_and_the_midi_group_ends_at_its_last_slot() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, _app) = midi_app(&[GATE], &[REVERB]);
        let add = add_box(&ctx).expect("the Add button");
        let [midi, _, audio] = blocks(&ctx).expect("a MIDI group");
        assert!(add.left() > slot_rects(&ctx)[0].right(), "{add:?}");
        assert!(add.left() >= audio.right(), "{add:?} after {audio:?}");
        assert!(
            (midi.right() - midi_slot_rects(&ctx)[0].right()).abs() < 8.0,
            "the group ends at its slot: {midi:?}"
        );
    });
}

/// Left to right on the one row: the MIDI slots, the separator, the audio slots, the Add box.
#[test]
fn the_one_row_runs_midi_slots_separator_audio_slots_add_box() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, _app) = midi_app(&[GATE, GATE], &[REVERB, REVERB]);
        let [_, separator, _] = blocks(&ctx).expect("a MIDI group");
        let mut xs: Vec<f32> = midi_slot_rects(&ctx).iter().map(|r| r.center().x).collect();
        xs.push(separator.center().x);
        xs.extend(slot_rects(&ctx).iter().map(|r| r.center().x));
        xs.push(add_box(&ctx).expect("the Add button").center().x);
        assert_eq!(xs.len(), 6);
        assert!(xs.windows(2).all(|w| w[0] < w[1]), "{xs:?}");
    });
}

/// The Add button is absent when both chains are full, and its menu lists no MIDI category
/// while only the MIDI chain is full.
#[test]
fn the_add_button_is_absent_when_both_chains_are_full() {
    crate::settings::with_temp_config_home(|| {
        let full = crate::effects::MAX_CHAIN_LEN;
        let (ctx, mut app) = midi_app(&[GATE; 12], &[GATE; 12]);
        assert_eq!(midi_names(&app, 0).len(), full);
        assert_eq!(names(&app, 0).len(), full);
        forget_add_box(&ctx);
        let out = frame(&mut app, &ctx, Vec::new());
        assert!(add_box(&ctx).is_none(), "no Add button");
        assert!(text_rects(&out, ADD_LABEL).is_empty());
    });
}

/// With the row scrolled, an audio effect let go over a MIDI slot lands at the end of the
/// audio block; the MIDI chain does not take it.
#[test]
fn an_audio_effect_dropped_over_a_scrolled_midi_group_lands_at_the_end_of_the_audio_block() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE; 3], &[REVERB; 4]);
        let over = midi_slot_rects(&ctx)[0].center();
        wheel_over(&mut app, &ctx, over, -60.0);
        let at = midi_slot_rects(&ctx)[1].center();
        app.dragging = Some(DragPayload::Plugin(bundled(GATE.0, GATE.1)));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, &ctx, vec![release(at)]);
        assert_eq!(midi_names(&app, 0), ["Gate"; 3]);
        assert_eq!(
            names(&app, 0),
            ["Reverb", "Reverb", "Reverb", "Reverb", "Gate"]
        );
    });
}

/// The two blocks and the separator span one height, and the slots of both blocks stand
/// on one line: their headers share one vertical centre.
#[test]
fn the_two_blocks_and_the_separator_share_the_panes_height_and_their_headers_one_centre() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE], &[REVERB]);
        frame(&mut app, &ctx, Vec::new());
        let [midi, separator, audio] = blocks(&ctx).expect("a MIDI block");
        assert_eq!(midi.y_range(), separator.y_range());
        assert_eq!(audio.y_range(), separator.y_range());
        let pane = egui::PanelState::load(&ctx, egui::Id::new("bottom_panel"))
            .expect("the pane was drawn")
            .rect;
        assert!(
            (pane.bottom() - midi.bottom()).abs() <= 8.0,
            "the blocks reach down the pane: {midi:?} in {pane:?}"
        );
        let (midi_slot, audio_slot) = (midi_slot_rects(&ctx)[0], slot_rects(&ctx)[0]);
        assert!(midi.contains_rect(midi_slot), "{midi_slot:?} in {midi:?}");
        assert_eq!(midi_slot.center().y, audio_slot.center().y);
        assert_eq!(midi_slot.top(), audio_slot.top());
    });
}

/// A MIDI effect dropped on the empty MIDI block lands there as one undo step; dropped over
/// the audio block it lands at the end of the MIDI block, with no refusal.
#[test]
fn a_midi_effect_dropped_anywhere_on_the_row_lands_in_the_midi_block() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[], &[GATE]);
        let [midi, _, _] = blocks(&ctx).expect("a MIDI block");
        let steps = app.undo.undo_stack.len();
        app.dragging = Some(DragPayload::Plugin(midi_effect()));
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(midi.center())],
        );
        frame(&mut app, &ctx, vec![release(midi.center())]);
        assert_eq!(
            midi_names(&app, 0),
            ["Delay"],
            "an empty block is reachable"
        );
        assert_eq!(names(&app, 0), ["Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");

        // Over the audio block: the end of the MIDI block, not the audio chain.
        frame(&mut app, &ctx, Vec::new());
        let gate = slot_rects(&ctx)[0].center();
        app.dragging = Some(DragPayload::Plugin(midi_effect()));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(gate)]);
        frame(&mut app, &ctx, vec![release(gate)]);
        assert_eq!(midi_names(&app, 0), ["Delay", "Delay"]);
        assert_eq!(names(&app, 0), ["Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 2);
        assert_eq!(status(&app), "", "nothing was refused");
    });
}

/// An audio effect dropped over the MIDI block lands at the end of the audio block; inside the
/// audio block it lands at the pointer. Each is one undo step.
#[test]
fn an_audio_effect_dropped_over_the_midi_block_lands_at_the_audio_blocks_end_and_inside_it_at_the_pointer(
) {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE], &[GATE]);
        let steps = app.undo.undo_stack.len();
        let gate = midi_slot_rects(&ctx)[0].center();
        app.dragging = Some(DragPayload::Plugin(bundled(REVERB.0, REVERB.1)));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(gate)]);
        frame(&mut app, &ctx, vec![release(gate)]);
        assert_eq!(midi_names(&app, 0), ["Gate"]);
        assert_eq!(names(&app, 0), ["Gate", "Reverb"], "the audio block's end");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");

        frame(&mut app, &ctx, Vec::new());
        let first = slot_rects(&ctx)[0];
        let at = egui::pos2(first.left() + first.width() * 0.2, first.center().y);
        app.dragging = Some(DragPayload::Plugin(bundled(REVERB.0, REVERB.1)));
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, &ctx, vec![release(at)]);
        assert_eq!(
            names(&app, 0),
            ["Reverb", "Gate", "Reverb"],
            "at the pointer"
        );
        assert_eq!(midi_names(&app, 0), ["Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 2);
    });
}

/// A dragged plugin's insertion line shows in the block of its kind, wherever the pointer is
/// on the row: where it will land, not under the pointer in the wrong block.
#[test]
fn the_drop_line_shows_in_the_block_of_the_dragged_plugins_kind_wherever_the_pointer_is() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE], &[GATE]);
        let [midi, _, audio] = blocks(&ctx).expect("a MIDI block");
        let over_midi = midi_slot_rects(&ctx)[0].center();
        let over_audio = slot_rects(&ctx)[0].center();
        let cases = [
            (midi_effect(), over_midi, midi),
            (midi_effect(), over_audio, midi),
            (bundled(REVERB.0, REVERB.1), over_audio, audio),
            (bundled(REVERB.0, REVERB.1), over_midi, audio),
        ];
        // A line stands in the gap, half a spacing outside the block's ends.
        let spacing = ctx.global_style().spacing.item_spacing.x;
        for (plugin, at, block) in cases {
            let name = plugin.name().to_string();
            app.dragging = Some(DragPayload::Plugin(plugin));
            let hover = frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
            let lines = drop_lines(&hover);
            assert_eq!(lines.len(), 1, "{name} at {at:?}: {lines:?}");
            assert!(
                block.x_range().expand(spacing).contains(lines[0]),
                "{name} at {at:?}: {lines:?} in {block:?}"
            );
        }
        app.dragging = None;
    });
}

/// A slot dragged inside the MIDI block reorders the MIDI chain, as one undo step.
#[test]
fn a_slot_is_reordered_inside_the_midi_block() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE, REVERB], &[]);
        let rects = midi_slot_rects(&ctx);
        assert_eq!(rects.len(), 2, "both MIDI slots drawn");
        let steps = app.undo.undo_stack.len();
        drag_through(&mut app, &ctx, grab(rects[0]), &[grab(rects[1])]);
        assert_eq!(midi_names(&app, 0), ["Reverb", "Gate"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one step");
    });
}

/// Bypassing a MIDI slot from its header and removing it from its menu are one undo step
/// each, and undo brings each back.
#[test]
fn bypassing_and_removing_a_midi_slot_from_the_pane_are_one_undo_step_each() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE], &[]);
        let slot = app.tracks[0].track.midi_effects.snapshot()[0].clone();
        let steps = app.undo.undo_stack.len();
        // The audio chain is empty: the last header drawn is the MIDI Gate's.
        let bypass = probed_rect(&ctx, EFFECT_SLOT_BYPASS_PROBE_ID);
        click_frames(&mut app, &ctx, bypass.center());
        assert!(slot.is_bypassed());
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        app.undo();
        assert!(!slot.is_bypassed());

        let steps = app.undo.undo_stack.len();
        let rect = midi_slot_rects(&ctx)[0];
        assert_eq!(right_click(&mut app, &ctx, grab(rect)), Some(slot.id));
        let menu = frame(&mut app, &ctx, Vec::new());
        let mut remove = None;
        for c in &menu.shapes {
            crate::ui::panel_probe::walk(&c.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == "Remove" {
                        remove = Some(t.pos + t.galley.size() / 2.0);
                    }
                }
            });
        }
        click_frames(&mut app, &ctx, remove.expect("the slot menu's Remove"));
        assert!(midi_names(&app, 0).is_empty(), "removed");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
        app.undo();
        assert_eq!(midi_names(&app, 0), ["Gate"]);
    });
}

/// A rig on the fake backend: track 0, selected, with a Gate on its MIDI chain and a Reverb
/// on its audio chain; an empty Instrument track 1 and a Bus track 2.
fn midi_rig() -> Rig {
    let ctx = crate::fonts::context();
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
    let a = app.add_empty_instrument_track();
    let handle = app.tracks[a].track.clone();
    app.add_effect_to_chain(&handle.midi_effects, &bundled(GATE.0, GATE.1));
    app.add_effect_to_chain(&handle.effects, &bundled(REVERB.0, REVERB.1));
    app.add_empty_instrument_track();
    app.add_track(crate::InstrumentKind::Bus);
    app.select_track(a);
    for _ in 0..3 {
        full_frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
    }
    Rig {
        app,
        ctx,
        _driver: driver,
    }
}

impl Rig {
    /// Presses on the first MIDI slot and moves to `to`, a step per frame.
    fn drag_midi_slot_to(&mut self, to: egui::Pos2) {
        let from = grab(midi_slot_rects(&self.ctx)[0]);
        let none = egui::Modifiers::NONE;
        self.frame(vec![egui::Event::PointerMoved(from), press(from)], none);
        for step in 1..=6 {
            let pos = from.lerp(to, step as f32 / 6.0);
            self.frame(vec![egui::Event::PointerMoved(pos)], none);
        }
    }
}

/// A MIDI slot carried onto the audio block is refused with a status line; both chains
/// stay as they were.
#[test]
fn a_midi_slot_dragged_onto_the_audio_block_is_refused() {
    crate::settings::with_temp_config_home(|| {
        let mut r = midi_rig();
        let steps = r.app.undo.undo_stack.len();
        let target = slot_rects(&r.ctx)[0].center();
        r.drag_midi_slot_to(target);
        assert!(r.carried(), "out of its block the slot is carried");
        r.let_go(target, egui::Modifiers::NONE);
        assert_eq!(midi_names(&r.app, 0), ["Gate"]);
        assert_eq!(r.names(0), ["Reverb"]);
        assert_eq!(r.app.undo.undo_stack.len(), steps);
        assert_eq!(status(&r.app), "A MIDI effect belongs in the MIDI block");
    });
}

/// A MIDI slot carried onto another Instrument track's row moves to that track's MIDI
/// chain, as one undo step; a Bus row does not light for it.
#[test]
fn a_midi_slot_is_moved_to_another_tracks_midi_block() {
    crate::settings::with_temp_config_home(|| {
        let mut r = midi_rig();
        let steps = r.app.undo.undo_stack.len();
        let bus = r.tracks_row(2);
        r.drag_midi_slot_to(bus);
        let hover = r.frame(Vec::new(), egui::Modifiers::NONE);
        assert_eq!(highlights(&hover), 0, "a Bus row does not light");
        let target = r.tracks_row(1);
        for step in 1..=6 {
            let pos = bus.lerp(target, step as f32 / 6.0);
            r.frame(vec![egui::Event::PointerMoved(pos)], egui::Modifiers::NONE);
        }
        let hover = r.frame(Vec::new(), egui::Modifiers::NONE);
        assert!(highlights(&hover) > 0, "the Instrument row lights up");
        r.let_go(target, egui::Modifiers::NONE);
        assert!(midi_names(&r.app, 0).is_empty());
        assert_eq!(midi_names(&r.app, 1), ["Gate"]);
        assert!(r.names(1).is_empty(), "not on its audio chain");
        assert_eq!(r.app.undo.undo_stack.len(), steps + 1, "one undo step");
    });
}

/// A MIDI effect dragged from the Browser onto an Instrument track's row is appended to
/// that track's MIDI chain; a Bus row does not light for it.
#[test]
fn a_midi_effect_dropped_on_an_instrument_row_joins_its_midi_chain_and_a_bus_row_does_not_light() {
    crate::settings::with_temp_config_home(|| {
        let mut r = midi_rig();
        let none = egui::Modifiers::NONE;
        r.app.dragging = Some(DragPayload::Plugin(midi_effect()));
        let bus = r.tracks_row(2);
        r.frame(vec![egui::Event::PointerMoved(bus)], none);
        let hover = r.frame(Vec::new(), none);
        assert_eq!(highlights(&hover), 0, "a Bus row does not light");
        let row = r.tracks_row(1);
        r.frame(vec![egui::Event::PointerMoved(row)], none);
        let hover = r.frame(Vec::new(), none);
        assert!(highlights(&hover) > 0, "the Instrument row lights up");
        r.let_go(row, none);
        assert_eq!(midi_names(&r.app, 1), ["Delay"]);
        assert!(r.names(1).is_empty(), "not on its audio chain");
    });
}

// ---- A Group's MIDI block: the notes it sends its instruments ----

/// An app with a Group of one track (an Instrument track, or a Samples track when
/// `audio_only`), the Group selected, then two idle frames of the pane. Returns the Group's
/// index.
fn group_app(audio_only: bool) -> (egui::Context, SlimphonicApp, usize) {
    let ctx = crate::fonts::context();
    let mut app = SlimphonicApp::new(ctx.clone(), None, None);
    let member = if audio_only {
        app.add_track(crate::InstrumentKind::Sample)
    } else {
        app.add_empty_instrument_track()
    };
    let id = app.tracks[member].id;
    let group_id = app.group_tracks(&[id]).expect("grouped");
    let group = app.tracks.iter().position(|t| t.id == group_id).unwrap();
    app.select_track(group);
    for _ in 0..2 {
        frame(&mut app, &ctx, Vec::new());
    }
    (ctx, app, group)
}

#[test]
fn the_pane_of_a_group_with_an_instrument_shows_the_midi_block_and_of_one_with_only_audio_tracks_none(
) {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app, _) = group_app(false);
        frame(&mut app, &ctx, Vec::new());
        assert!(blocks(&ctx).is_some(), "a Group with an instrument");
        let (ctx, mut app, _) = group_app(true);
        forget_blocks(&ctx);
        frame(&mut app, &ctx, Vec::new());
        assert!(blocks(&ctx).is_none(), "a Group of audio tracks only");
    });
}

#[test]
fn a_midi_effect_dropped_on_a_groups_midi_block_joins_its_midi_chain_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app, group) = group_app(false);
        let [midi, _, _] = blocks(&ctx).expect("a MIDI block");
        let steps = app.undo.undo_stack.len();
        app.dragging = Some(DragPayload::Plugin(midi_effect()));
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(midi.center())],
        );
        frame(&mut app, &ctx, vec![release(midi.center())]);
        assert_eq!(midi_names(&app, group), ["Delay"]);
        assert!(names(&app, group).is_empty(), "not on its audio chain");
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
    });
}

#[test]
fn a_midi_effect_dropped_on_a_groups_row_joins_its_midi_chain_as_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        let member = app.add_empty_instrument_track();
        let id = app.tracks[member].id;
        let group_id = app.group_tracks(&[id]).expect("grouped");
        let group = app.tracks.iter().position(|t| t.id == group_id).unwrap();
        app.select_track(group);
        let mut r = Rig {
            app,
            ctx,
            _driver: driver,
        };
        let none = egui::Modifiers::NONE;
        for _ in 0..3 {
            r.frame(Vec::new(), none);
        }
        let steps = r.app.undo.undo_stack.len();
        r.app.dragging = Some(DragPayload::Plugin(midi_effect()));
        let row = r.tracks_row(group);
        r.frame(vec![egui::Event::PointerMoved(row)], none);
        let hover = r.frame(Vec::new(), none);
        assert!(highlights(&hover) > 0, "the Group's row lights up");
        r.let_go(row, none);
        assert_eq!(midi_names(&r.app, group), ["Delay"]);
        assert!(r.names(group).is_empty(), "not on its audio chain");
        assert_eq!(r.app.undo.undo_stack.len(), steps + 1, "one undo step");
    });
}

// ---- One chain: the MIDI and audio groups scroll as one row ----

/// A wheel turn over `at`, then settling frames (egui eases a scroll over a few frames).
fn wheel_over(app: &mut SlimphonicApp, ctx: &egui::Context, at: egui::Pos2, dx: f32) {
    frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
    frame(
        app,
        ctx,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(dx, 0.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    for _ in 0..40 {
        frame(app, ctx, Vec::new());
    }
}

/// With more effects than the pane is wide, both groups sit on one row with one scroll: a
/// wheel turn over either group moves the MIDI slots and the audio slots by the same
/// distance, and the audio group's end is past the pane's edge until it is scrolled.
#[test]
fn a_wheel_turn_over_either_group_scrolls_the_one_row_of_both() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = midi_app(&[GATE; 3], &[REVERB; 4]);
        let pane = egui::PanelState::load(&ctx, egui::Id::new("bottom_panel"))
            .expect("the pane was drawn")
            .rect;
        let end = |ctx: &egui::Context| add_box(ctx).expect("the Add button").right();
        assert!(end(&ctx) > pane.right(), "the row overflows: {pane:?}");
        let (midi0, audio0) = (midi_slot_rects(&ctx)[0].left(), slot_rects(&ctx)[0].left());
        for (over_midi, dx) in [(true, -60.0), (false, 30.0)] {
            let (m, a) = (midi_slot_rects(&ctx)[0], slot_rects(&ctx)[0]);
            let at = if over_midi { m.center() } else { a.center() };
            let before = (m.left(), a.left());
            wheel_over(&mut app, &ctx, at, dx);
            let after = (midi_slot_rects(&ctx)[0].left(), slot_rects(&ctx)[0].left());
            let moved = (after.0 - before.0, after.1 - before.1);
            assert!(
                moved.0.abs() > 1.0,
                "the row scrolled (over_midi {over_midi}): {moved:?}"
            );
            assert!(
                (moved.0 - moved.1).abs() < 0.5,
                "both groups moved together (over_midi {over_midi}): {moved:?}"
            );
        }
        assert!(midi_slot_rects(&ctx)[0].left() < midi0 && slot_rects(&ctx)[0].left() < audio0);
    });
}

// ---- The Add button's menu: the installed effects by type, MIDI first ----

/// A track whose pane offers a Gate, a Reverb and a MIDI Delay.
fn menu_app(midi: &[(&str, &str)], audio: &[(&str, &str)]) -> (egui::Context, SlimphonicApp) {
    let (ctx, mut app) = midi_app(midi, audio);
    app.available_plugins = vec![
        bundled(GATE.0, GATE.1),
        bundled(REVERB.0, REVERB.1),
        midi_effect(),
    ];
    (ctx, app)
}

/// Every text painted in `out`.
fn all_texts(out: &egui::FullOutput) -> Vec<String> {
    let mut texts = Vec::new();
    for c in &out.shapes {
        crate::ui::panel_probe::walk(&c.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    texts
}

/// The middle of the first text in `out` that is `wanted` or a row of it (a row's text starts
/// with its icon).
fn row_at(out: &egui::FullOutput, wanted: &str) -> Option<egui::Pos2> {
    let mut found = None;
    for c in &out.shapes {
        crate::ui::panel_probe::walk(&c.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                let text = t.galley.text();
                if found.is_none() && (text == wanted || text.ends_with(&format!(" {wanted}"))) {
                    found = Some(t.pos + t.galley.size() / 2.0);
                }
            }
        });
    }
    found
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Clicks the Add button and settles one idle frame: the menu as drawn.
fn open_menu(app: &mut SlimphonicApp, ctx: &egui::Context) -> egui::FullOutput {
    let mut at = add_box(ctx).expect("the Add button").center();
    if at.x > SCREEN.x - 30.0 {
        // A long row: scroll the button into view first.
        wheel_over(app, ctx, egui::pos2(300.0, at.y), SCREEN.x - at.x - 150.0);
        at = add_box(ctx).expect("the Add button").center();
    }
    click_at(app, ctx, at);
    assert!(egui::Popup::is_any_open(ctx), "the menu opened at {at:?}");
    frame(app, ctx, Vec::new())
}

/// Clicks the header or row `wanted` of the open menu; returns the next frame.
fn click_row(app: &mut SlimphonicApp, ctx: &egui::Context, wanted: &str) -> egui::FullOutput {
    let out = frame(app, ctx, Vec::new());
    let at = row_at(&out, wanted).unwrap_or_else(|| panic!("{wanted:?} in {:?}", all_texts(&out)));
    click_at(app, ctx, at);
    frame(app, ctx, Vec::new())
}

fn group_label(app: &SlimphonicApp, reg: (&str, &str)) -> &'static str {
    let plugin = bundled(reg.0, reg.1);
    app.web_catalog.prefs.effect_group_of(&plugin).label()
}

/// The menu opens collapsed: "MIDI" first, then the type of each installed audio effect, no
/// plugin rows and none of the Browser's management sections.
#[test]
fn the_add_menu_lists_the_types_collapsed_midi_first_and_nothing_of_the_browsers_management() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = menu_app(&[], &[]);
        let out = open_menu(&mut app, &ctx);
        let texts = all_texts(&out);
        let (gate, reverb) = (group_label(&app, GATE), group_label(&app, REVERB));
        let y = |label: &str| {
            row_at(&out, label)
                .unwrap_or_else(|| panic!("{label}: {texts:?}"))
                .y
        };
        assert!(y("MIDI") < y(gate).min(y(reverb)), "MIDI first: {texts:?}");
        for plugin in ["Slim Gate", "Slim Reverb", "Slim Delay"] {
            assert!(row_at(&out, plugin).is_none(), "{plugin} is collapsed");
        }
        for browser in ["From web", "Hidden", "Native", "Discovered"] {
            assert!(!texts.iter().any(|t| t == browser), "no {browser}");
        }
    });
}

/// No MIDI category on Master or a Bus, nor when the MIDI chain is full; no audio categories
/// when only the audio chain is full.
#[test]
fn the_add_menu_offers_midi_only_where_a_midi_chain_has_room() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = menu_app(&[GATE; 12], &[]);
        let out = open_menu(&mut app, &ctx);
        assert!(
            row_at(&out, "MIDI").is_none(),
            "a full MIDI chain offers none"
        );
        assert!(row_at(&out, group_label(&app, REVERB)).is_some());

        let (ctx, mut app) = menu_app(&[], &[GATE; 12]);
        let out = open_menu(&mut app, &ctx);
        assert!(row_at(&out, "MIDI").is_some());
        assert!(
            row_at(&out, group_label(&app, REVERB)).is_none(),
            "a full audio chain"
        );

        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(ctx.clone(), Some(engine), None);
        let bus = app.add_track(crate::InstrumentKind::Bus);
        let sample = app.add_track(crate::InstrumentKind::Sample);
        app.available_plugins = vec![bundled(REVERB.0, REVERB.1), midi_effect()];
        for (what, select) in [
            ("Master", None),
            ("a Bus", Some(bus)),
            ("a Sample", Some(sample)),
        ] {
            egui::Popup::close_all(&ctx);
            match select {
                Some(idx) => app.select_track(idx),
                None => app.selection = crate::Selection::Master,
            }
            for _ in 0..2 {
                frame(&mut app, &ctx, Vec::new());
            }
            let out = open_menu(&mut app, &ctx);
            assert!(row_at(&out, "MIDI").is_none(), "{what} offers no MIDI");
            assert!(
                row_at(&out, group_label(&app, REVERB)).is_some(),
                "{what}: audio types"
            );
        }
    });
}

/// A category header opens without closing the menu; a plugin row adds it to the chain of its
/// kind as one undo step, opens no editor and closes the menu. The row reads the full name.
#[test]
fn clicking_a_category_shows_its_plugins_and_a_plugin_joins_the_chain_of_its_kind() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = menu_app(&[], &[]);
        open_menu(&mut app, &ctx);
        let reverb = group_label(&app, REVERB);
        let out = click_row(&mut app, &ctx, reverb);
        assert_eq!(
            bundled(REVERB.0, REVERB.1).display_name(),
            "Reverb",
            "the Browser's row drops the Slim"
        );
        assert!(
            egui::Popup::is_any_open(&ctx),
            "a header does not close the menu"
        );
        assert!(
            row_at(&out, "Slim Reverb").is_some(),
            "the full name: {:?}",
            all_texts(&out)
        );
        assert!(
            all_texts(&out)
                .iter()
                .all(|t| !t.ends_with(" Reverb") || t.ends_with("Slim Reverb")),
            "not the Browser's short name"
        );

        let steps = app.undo.undo_stack.len();
        click_row(&mut app, &ctx, "Slim Reverb");
        assert_eq!(names(&app, 0), ["Reverb"]);
        assert!(midi_names(&app, 0).is_empty());
        assert_eq!(app.undo.undo_stack.len(), steps + 1, "one undo step");
        assert!(app.open_editor_window().is_none(), "an add opens no editor");
        assert!(!egui::Popup::is_any_open(&ctx), "a pick closes the menu");

        let steps = app.undo.undo_stack.len();
        open_menu(&mut app, &ctx);
        click_row(&mut app, &ctx, "MIDI");
        click_row(&mut app, &ctx, "Slim Delay");
        assert_eq!(
            midi_names(&app, 0),
            ["Delay"],
            "a MIDI effect joins the MIDI block"
        );
        assert_eq!(names(&app, 0), ["Reverb"]);
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(!egui::Popup::is_any_open(&ctx));
    });
}

/// A right-click on a menu row opens no Hide / Category menu; a hidden plugin is not
/// listed.
#[test]
fn the_add_menu_has_no_row_menu_and_lists_no_hidden_plugin() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = menu_app(&[], &[]);
        let gate = bundled(GATE.0, GATE.1);
        app.web_catalog.prefs.set_hidden(&gate.key(), true).unwrap();
        open_menu(&mut app, &ctx);
        let reverb = group_label(&app, REVERB);
        let out = click_row(&mut app, &ctx, reverb);
        let at = row_at(&out, "Slim Reverb").expect("the row");
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(at), button(true)],
        );
        frame(&mut app, &ctx, vec![button(false)]);
        let out = frame(&mut app, &ctx, Vec::new());
        let texts = all_texts(&out);
        for entry in ["Hide", "Unhide", "Category", "Uninstall"] {
            assert!(!texts.iter().any(|t| t == entry), "no {entry:?}: {texts:?}");
        }
        assert!(
            row_at(&out, "Slim Gate").is_none(),
            "a hidden plugin is not listed"
        );
    });
}

/// A query filters across every category; Enter adds the first match, Up/Down move to
/// another row first; Escape closes; a query with no match says so.
#[test]
fn the_add_menus_search_filters_across_types_and_enter_adds_the_first_match() {
    crate::settings::with_temp_config_home(|| {
        let (ctx, mut app) = menu_app(&[], &[]);
        open_menu(&mut app, &ctx);
        let out = frame(&mut app, &ctx, vec![egui::Event::Text("rev".into())]);
        assert!(
            row_at(&out, "Slim Reverb").is_some(),
            "{:?}",
            all_texts(&out)
        );
        assert!(row_at(&out, "Slim Gate").is_none(), "{:?}", all_texts(&out));
        assert!(row_at(&out, "MIDI").is_none(), "flat, no type headers");

        frame(&mut app, &ctx, vec![egui::Event::Text("zzz".into())]);
        // "revzzz": nothing matches.
        let out = frame(&mut app, &ctx, Vec::new());
        assert!(all_texts(&out).iter().any(|t| t == "No matches."));

        // A fresh menu: "slim" matches all three, Delay (MIDI) first.
        egui::Popup::close_all(&ctx);
        frame(&mut app, &ctx, Vec::new());
        open_menu(&mut app, &ctx);
        let out = frame(&mut app, &ctx, vec![egui::Event::Text("slim".into())]);
        let ys: Vec<f32> = ["Slim Delay", "Slim Gate", "Slim Reverb"]
            .map(|n| row_at(&out, n).unwrap_or_else(|| panic!("{n}")).y)
            .to_vec();
        assert!(ys[0] < ys[1] && ys[1] < ys[2], "ranked by name: {ys:?}");
        for _ in 0..2 {
            frame(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
        }
        let steps = app.undo.undo_stack.len();
        frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert_eq!(
            names(&app, 0),
            ["Gate"],
            "Down twice reached the second row"
        );
        assert_eq!(app.undo.undo_stack.len(), steps + 1);
        assert!(!egui::Popup::is_any_open(&ctx), "Enter closes the menu");

        open_menu(&mut app, &ctx);
        frame(&mut app, &ctx, vec![egui::Event::Text("slim".into())]);
        frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert_eq!(
            midi_names(&app, 0),
            ["Delay"],
            "Enter alone adds the first match"
        );

        open_menu(&mut app, &ctx);
        frame(&mut app, &ctx, vec![key(egui::Key::Escape)]);
        assert!(!egui::Popup::is_any_open(&ctx), "Escape closes the menu");
    });
}
