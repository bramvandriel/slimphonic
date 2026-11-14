//! Where an effect dropped on the MIDI and audio effects pane lands: the pure
//! landing rule, and a drop through the real pane.

use std::sync::atomic::Ordering;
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

fn bundled(dir: &str, file: &str) -> AnyPluginInfo {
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
    crate::headless_frame::run_frame(ctx, input, |ui| app.draw_bottom_panel(ui))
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
        reverb.sidechain.id.store(77, Ordering::Relaxed);
        let auto = app.add_automation_track();
        let target = ParameterId::PluginParam(
            ParameterOwner::TrackEffect(app.tracks[idx].id, reverb.id),
            0,
        );
        assert!(app.tracks[auto].add_automation_target(target));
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
        assert_eq!(moved.sidechain.id.load(Ordering::Relaxed), 77);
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

/// A MIDI effect dragged over a track's audio chain shows no line and is refused on
/// release; the plugin underneath is a real Delay, so an accepted drop would show.
#[test]
fn a_midi_effect_is_refused_by_the_audio_effect_chain() {
    crate::settings::with_temp_config_home(|| {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_empty_instrument_track();
        let chain = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&chain.effects, &bundled("slimphonic_gate", "gate.clap"));
        app.select_track(idx);
        let path = crate::plugin_library::bundled_clap("slimphonic_delay", "delay.clap");
        let mut info = crate::clap_host::plugins_in_file(&path)
            .expect("the bundled plugin scans")
            .remove(0);
        info.features.push("note-effect".into());
        let midi_effect = AnyPluginInfo::from_arc(Arc::new(info));
        assert_eq!(midi_effect.kind(), crate::HostedKind::MidiEffect);

        for _ in 0..2 {
            frame(&mut app, &ctx, Vec::new());
        }
        let rects = slot_rects(&ctx);
        let pos = egui::pos2(
            rects[0].left() + rects[0].width() * 0.7,
            rects[0].center().y,
        );
        app.dragging = Some(DragPayload::Plugin(midi_effect));
        let hover = frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        assert!(drop_lines(&hover).is_empty(), "no insertion line");
        frame(&mut app, &ctx, vec![release(pos)]);
        assert_eq!(names(&app, idx), ["Gate"]);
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
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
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
    crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.handle_effect_drag(ctx);
        app.refresh_track_layout();
        app.draw_mixer(ui);
        app.draw_bottom_panel(ui);
        app.draw_central_panel(ui);
        if ctx.input(|i| i.pointer.any_released()) {
            app.dragging = None;
        }
    })
}

/// A rig: track 0 with a Gate then a Reverb, selected, plus an empty
/// Instrument track 1 and an Automation track 2.
struct Rig {
    app: SlimphonicApp,
    ctx: egui::Context,
    _driver: crate::audio_backend::fake::FakeDriver,
}

fn rig() -> Rig {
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
    fn frame(&mut self, events: Vec<egui::Event>, mods: egui::Modifiers) -> egui::FullOutput {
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
    slot.set_sidechain_source(Some(5));
    app.push_effect_step(crate::app_undo::EffectStep::Source(
        slot.id,
        crate::effects::SlotInput::Sidechain,
        None,
    ));
    slot.set_sidechain_source(Some(9));
    app.push_effect_step(crate::app_undo::EffectStep::Source(
        slot.id,
        crate::effects::SlotInput::Sidechain,
        Some(5),
    ));
    app.undo();
    assert_eq!(slot.sidechain_source(), Some(5));
    app.undo();
    assert_eq!(slot.sidechain_source(), None);
    app.redo();
    assert_eq!(slot.sidechain_source(), Some(5));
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
