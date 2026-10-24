//! Where an effect dropped on the Filters & Effects pane lands: the pure
//! landing rule, and a drop through the real pane.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use super::{
    effect_drop_index, effect_drop_line_x, EFFECT_SLOT_HEADER_KNOB_PROBE_ID,
    EFFECT_SLOT_MENU_PROBE_ID, EFFECT_SLOT_RECTS_PROBE_ID,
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
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join(dir)
        .join(file);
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
    ctx.run(input, |ctx| app.draw_bottom_panel(ctx))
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
                if points[0].x == points[1].x
                    && stroke.color == egui::epaint::ColorMode::Solid(color) =>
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
        reverb.sidechain_source.store(77, Ordering::Relaxed);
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
        assert_eq!(moved.sidechain_source.load(Ordering::Relaxed), 77);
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

        let steps = app.app_undo_stack.len();
        drag_through(&mut app, &ctx, first, &[second]);
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
        assert_eq!(app.app_undo_stack.len(), steps + 1, "one step");

        drag_through(&mut app, &ctx, first, &[second, first]);
        assert_eq!(names(&app, idx), ["Reverb", "Gate"]);
        assert_eq!(app.app_undo_stack.len(), steps + 1, "there and back: none");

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
        let bottom = ctx.screen_rect().bottom();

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
