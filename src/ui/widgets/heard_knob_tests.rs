//! Test-only: a parameter knob (plugin, strip, nested, rate) draws the heard value while an
//! Add/Multiply lane is current and edits the set value.

use super::*;
use crate::atomic_value::{with_shown_block, LANE_ADJUST};

fn control_with_heard_100() -> crate::effects::EffectControl {
    let controls = crate::ui::panel_probe::probe_controls_from([("Level", 0.0, 100.0, 0.0)]);
    let control = controls[0].clone();
    control.heard.set_lanes(LANE_ADJUST);
    control.heard.stamp(&control.value, 10, 100.0);
    control
}

/// One frame of the knob after `events`; the pointer line's end point (the white 1.5 px line).
fn pointer_end(
    ctx: &egui::Context,
    control: &crate::effects::EffectControl,
    events: Vec<egui::Event>,
) -> (egui::Pos2, egui::Rect) {
    let mut knob_rect = egui::Rect::NOTHING;
    let out = crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                knob_rect = knob_control_ui(
                    ui,
                    egui::Id::new("heard_knob"),
                    control,
                    KnobSize::M,
                    KnobFormat::Raw {
                        decimals: 1,
                        suffix: "",
                    },
                )
                .rect;
            });
        },
    );
    let end = out
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 1.5 && stroke.color == egui::Color32::WHITE =>
            {
                Some(points[1])
            }
            _ => None,
        })
        .expect("a pointer line");
    (end, knob_rect)
}

#[test]
fn the_knob_points_at_the_heard_value_and_returns_to_the_set_value_after() {
    let ctx = crate::fonts::context();
    let heard = control_with_heard_100();
    let at_base = pointer_end(&ctx, &heard, Vec::new()).0;
    let shown = with_shown_block(10, || pointer_end(&ctx, &heard, Vec::new()).0);
    let at_100 = {
        let full = crate::ui::panel_probe::probe_controls_from([("Level", 0.0, 100.0, 100.0)]);
        pointer_end(&ctx, &full[0], Vec::new()).0
    };
    assert_ne!(shown, at_base, "moved by the lane");
    assert_eq!(shown, at_100, "to the heard value's angle");
    let later = with_shown_block(10_000, || pointer_end(&ctx, &heard, Vec::new()).0);
    assert_eq!(later, at_base, "back at the set value");
}

/// Drags the knob 20 points up by button `by`, calling `each` after every frame.
fn drag_up(control: &crate::effects::EffectControl, by: egui::PointerButton, each: impl Fn()) {
    let ctx = crate::fonts::context();
    let center = with_shown_block(10, || pointer_end(&ctx, control, Vec::new()).1).center();
    let up = center - egui::vec2(0.0, 20.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: by,
        pressed,
        modifiers: Default::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(center)],
        vec![button(center, true)],
        vec![egui::Event::PointerMoved(up)],
        vec![button(up, false)],
    ] {
        with_shown_block(10, || pointer_end(&ctx, control, events));
        each();
    }
}

#[test]
fn a_drag_on_a_heard_knob_starts_from_the_set_value_and_leaves_the_stamp() {
    let control = control_with_heard_100();
    drag_up(&control, egui::PointerButton::Primary, || ());
    let value = control.value.get();
    // Up from the base 0 is a few units; up from the heard 100 would stay at 100.
    assert!(value > 0.0 && value < 50.0, "got {value}");
    assert_eq!(
        control.heard.at(10),
        Some(100.0),
        "the stamp is the audio pass's"
    );
}

#[test]
fn a_middle_drag_across_a_knob_leaves_its_value_and_its_automation() {
    let control = control_with_heard_100();
    drag_up(&control, egui::PointerButton::Middle, || {
        assert!(!control.is_automation_overridden());
    });
    assert_eq!(control.value.get(), 0.0);
}

// The other entry points: each draws the knob through `frame`, whose pointer ends are the
// knob's picture, and is compared with the same knob at rest on the heard value.

/// One frame of `draw` after `events`: the end of every knob pointer line (1.5 px white with an
/// accent ring, 2 px without) in paint order, and the rect `draw` returns.
fn frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    mut draw: impl FnMut(&mut egui::Ui) -> egui::Rect,
) -> (Vec<egui::Pos2>, egui::Rect) {
    let mut rect = egui::Rect::NOTHING;
    let out = crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| rect = draw(ui));
        },
    );
    let ends = out
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, stroke }
                if (stroke.width == 1.5 && stroke.color == egui::Color32::WHITE)
                    || stroke.width == 2.0 =>
            {
                Some(points[1])
            }
            _ => None,
        })
        .collect();
    (ends, rect)
}

fn click_events(center: egui::Pos2, to: egui::Pos2) -> [Vec<egui::Event>; 4] {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    [
        vec![egui::Event::PointerMoved(center)],
        vec![button(center, true)],
        vec![egui::Event::PointerMoved(to)],
        vec![button(to, false)],
    ]
}

/// Draws `draw` heard (block 10), at rest, and at rest with the base moved to `heard`
/// (`set_base`), and checks the three claims: the heard picture equals the moved base's, it
/// differs from the rest, and a later block is back at the rest.
fn assert_follows_the_heard_value(
    draw: &mut dyn FnMut(&mut egui::Ui) -> egui::Rect,
    set_base: &dyn Fn(),
) {
    let ctx = crate::fonts::context();
    let at_base = frame(&ctx, Vec::new(), &mut *draw).0;
    let heard = with_shown_block(10, || frame(&ctx, Vec::new(), &mut *draw).0);
    let later = with_shown_block(10_000, || frame(&ctx, Vec::new(), &mut *draw).0);
    set_base();
    let at_heard = with_shown_block(10_000, || frame(&ctx, Vec::new(), &mut *draw).0);
    assert_ne!(heard, at_base, "moved by the lane");
    assert_eq!(heard, at_heard, "to the heard value's angle");
    assert_eq!(later, at_base, "back at the set value");
}

fn strip_track() -> (crate::SlimphonicApp, usize) {
    let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
    let i = app.add_track(crate::InstrumentKind::TriadicSynth);
    (app, i)
}

fn draw_strip(
    ui: &mut egui::Ui,
    track: &crate::Track,
    control: &crate::effects::EffectControl,
) -> egui::Rect {
    let param = crate::parameters::track_pan(track);
    crate::ui::mixer::strip_param_knob(
        ui,
        egui::Id::new("heard_strip"),
        &param,
        control,
        KnobSize::L,
        None,
    )
    .response
    .rect
}

#[test]
fn a_strip_parameter_knob_points_at_the_heard_value_and_returns_to_the_set_value_after() {
    let (app, i) = strip_track();
    let track = &app.tracks[i];
    let control = track.track.pan_control.clone();
    control.value.set(control.min());
    control.heard.set_lanes(LANE_ADJUST);
    control.heard.stamp(&control.value, 10, control.max());
    let max = control.max();
    assert_follows_the_heard_value(&mut |ui| draw_strip(ui, track, &control), &|| {
        control.value.set(max)
    });
}

#[test]
fn a_drag_on_a_heard_strip_knob_starts_from_the_set_value() {
    let (app, i) = strip_track();
    let track = &app.tracks[i];
    let control = track.track.pan_control.clone();
    control.value.set(control.min());
    control.heard.set_lanes(LANE_ADJUST);
    control.heard.stamp(&control.value, 10, control.max());
    let ctx = crate::fonts::context();
    let center = with_shown_block(10, || {
        frame(&ctx, Vec::new(), |ui| draw_strip(ui, track, &control)).1
    })
    .center();
    for events in click_events(center, center - egui::vec2(0.0, 20.0)) {
        with_shown_block(10, || {
            frame(&ctx, events, |ui| draw_strip(ui, track, &control))
        });
    }
    let value = control.value.get();
    assert!(
        value > control.min() && value < control.max() * 0.5,
        "got {value}"
    );
}

fn nested_controls() -> (crate::effects::EffectControl, crate::effects::EffectControl) {
    let c = crate::ui::panel_probe::probe_controls_from([
        ("Attack", 0.0, 100.0, 0.0),
        ("Attack Tension", 0.0, 100.0, 0.0),
    ]);
    (c[0].clone(), c[1].clone())
}

fn draw_nested(
    ui: &mut egui::Ui,
    outer: &crate::effects::EffectControl,
    inner: &crate::effects::EffectControl,
) -> egui::Rect {
    nested_knob_control(
        ui,
        "Attack",
        (0, "outer"),
        outer,
        "Attack Tension",
        (0, "inner"),
        inner,
        KnobSize::S,
        false,
        1.0,
    );
    // The inner knob's own rect, as its interaction left it.
    ui.ctx()
        .read_response(egui::Id::new((0, "inner")))
        .map_or(egui::Rect::NOTHING, |r| r.rect)
}

#[test]
fn a_nested_knob_pair_points_at_the_heard_values_and_returns_to_the_set_values_after() {
    for heard_is_outer in [true, false] {
        let (outer, inner) = nested_controls();
        let heard = if heard_is_outer { &outer } else { &inner };
        heard.heard.set_lanes(LANE_ADJUST);
        heard.heard.stamp(&heard.value, 10, 100.0);
        assert_follows_the_heard_value(&mut |ui| draw_nested(ui, &outer, &inner), &|| {
            heard.value.set(100.0)
        });
    }
}

#[test]
fn a_drag_on_a_heard_nested_inner_knob_starts_from_the_set_value() {
    let (outer, inner) = nested_controls();
    inner.heard.set_lanes(LANE_ADJUST);
    inner.heard.stamp(&inner.value, 10, 100.0);
    let ctx = crate::fonts::context();
    // Drawn twice: the inner knob's rect is known after its first frame.
    let _ = with_shown_block(10, || {
        frame(&ctx, Vec::new(), |ui| draw_nested(ui, &outer, &inner))
    });
    let center = with_shown_block(10, || {
        frame(&ctx, Vec::new(), |ui| draw_nested(ui, &outer, &inner)).1
    })
    .center();
    for events in click_events(center, center - egui::vec2(0.0, 20.0)) {
        with_shown_block(10, || {
            frame(&ctx, events, |ui| draw_nested(ui, &outer, &inner))
        });
    }
    let value = inner.value.get();
    assert!(value > 0.0 && value < 50.0, "got {value}");
}

const RATE_LABELS: [&str; 4] = ["1/4", "1/8", "1/16", "1/32"];

fn rate_controls() -> (crate::effects::EffectControl, crate::effects::EffectControl) {
    let c = crate::ui::panel_probe::probe_controls_from([
        ("Time", 0.0, 100.0, 0.0),
        ("Division", 0.0, 3.0, 0.0),
    ]);
    (c[0].clone(), c[1].clone())
}

fn draw_rate(
    ui: &mut egui::Ui,
    synced: bool,
    time: &crate::effects::EffectControl,
    division: &crate::effects::EffectControl,
) -> egui::Rect {
    let spec = RateSpec {
        labels: &RATE_LABELS,
        division_default: 0,
        free_min: 0.0,
        free_max: 100.0,
        free_default: 0.0,
        free_format: KnobFormat::Raw {
            decimals: 1,
            suffix: "",
        },
        free_readout: |v| format!("{v:.1}"),
        size: KnobSize::L,
        column_width: KnobSize::L.px(),
        readout: true,
        parameter: true,
    };
    let state = RateState {
        synced,
        division: division.value.get() as usize,
        free: time.value.get(),
    };
    let shown = heard_rate_state(ui, synced, division, time);
    let out = rate_control_shown(
        ui,
        egui::Id::new("heard_rate"),
        "Time",
        state,
        Some(shown),
        &spec,
    );
    // What the callers write back.
    if out.response.changed() {
        if synced {
            division.value.set(out.state.division as f32);
        } else {
            time.value.set(out.state.free);
        }
    }
    out.response.rect
}

#[test]
fn a_free_rate_knob_points_at_the_heard_value_and_returns_to_the_set_value_after() {
    let (time, division) = rate_controls();
    time.heard.set_lanes(LANE_ADJUST);
    time.heard.stamp(&time.value, 10, 100.0);
    assert_follows_the_heard_value(&mut |ui| draw_rate(ui, false, &time, &division), &|| {
        time.value.set(100.0)
    });
}

#[test]
fn a_synced_rate_knob_points_at_the_heard_division_and_returns_to_the_set_division_after() {
    let (time, division) = rate_controls();
    division.heard.set_lanes(LANE_ADJUST);
    division.heard.stamp(&division.value, 10, 3.0);
    assert_follows_the_heard_value(&mut |ui| draw_rate(ui, true, &time, &division), &|| {
        division.value.set(3.0)
    });
}

#[test]
fn a_drag_on_a_heard_free_rate_knob_starts_from_the_set_value() {
    let (time, division) = rate_controls();
    time.heard.set_lanes(LANE_ADJUST);
    time.heard.stamp(&time.value, 10, 100.0);
    let ctx = crate::fonts::context();
    let center = with_shown_block(10, || {
        frame(&ctx, Vec::new(), |ui| {
            draw_rate(ui, false, &time, &division)
        })
        .1
    })
    .center();
    for events in click_events(center, center - egui::vec2(0.0, 20.0)) {
        with_shown_block(10, || {
            frame(&ctx, events, |ui| draw_rate(ui, false, &time, &division))
        });
    }
    let value = time.value.get();
    assert!(value > 0.0 && value < 50.0, "got {value}");
}
