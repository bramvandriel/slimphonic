//! Test-only: only a knob bound to a parameter offers "Link to the last moved hardware knob"
//! (the link binds the last touched parameter, which a knob that is none never sets), and a
//! wheel run on a knob that is no parameter is one undo step, as on a parameter knob.

use std::sync::Arc;

use super::*;
use crate::edit_history::GestureEdge;

const LINK: &str = "Link to the last moved";

fn screen() -> Option<egui::Rect> {
    Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(600.0, 400.0),
    ))
}

/// Every text painted in a frame.
fn texts(out: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, into: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => into.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, into)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    out.shapes.iter().for_each(|s| walk(&s.shape, &mut found));
    found
}

/// Whether the menu a Shift+right-click opens on the knob `draw` paints (returning its rect)
/// offers the hardware link.
fn offers_link(mut draw: impl FnMut(&mut egui::Ui) -> egui::Rect) -> bool {
    let ctx = crate::fonts::context();
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            modifiers: egui::Modifiers::SHIFT,
            screen_rect: screen(),
            events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| rect = draw(ui));
        });
        (rect, texts(&out))
    };
    let pos = frame(vec![]).0.center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::SHIFT,
    };
    frame(vec![egui::Event::PointerMoved(pos)]);
    frame(vec![button(true)]);
    frame(vec![button(false)]);
    let (_, painted) = frame(vec![]);
    assert!(
        painted.iter().any(|t| t.starts_with("Reset to default")),
        "the menu opened: {painted:?}"
    );
    painted.iter().any(|t| t.starts_with(LINK))
}

const RAW: KnobFormat = KnobFormat::Raw {
    decimals: 2,
    suffix: "",
};

fn int_knob() -> IntKnob<'static> {
    IntKnob {
        id: egui::Id::new("len"),
        min: 1,
        max: 1000,
        default: 16,
        suffix: "",
        signed: false,
        hover: "Len",
        accent: egui::Color32::RED,
        size: KnobSize::M,
        value_in_centre: true,
    }
}

#[test]
fn a_plugin_parameter_knob_offers_the_link() {
    let control = crate::effects::EffectControl::new(
        "Cutoff".to_string(),
        Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
        0.0,
        1.0,
        0.5,
    );
    assert!(offers_link(|ui| {
        knob_control_ui(ui, egui::Id::new("cutoff"), &control, KnobSize::M, RAW).rect
    }));
}

#[test]
fn a_mixer_strip_knob_offers_the_link() {
    let mut app = crate::SlimphonicApp::new(egui::Context::default(), None, None);
    let idx = app.add_track(crate::InstrumentKind::Bus);
    let track = &app.tracks[idx];
    let param = crate::parameters::track_volume(track);
    assert!(offers_link(|ui| {
        crate::ui::mixer::strip_param_knob(
            ui,
            egui::Id::new("strip"),
            &param,
            &track.track.volume_control,
            KnobSize::L,
            None,
        )
        .response
        .rect
    }));
}

/// The scenario: a hardware knob moved, a Drum Kit's Cutoff turned, then a Groovebox Len
/// knob's menu: with no link entry there, the hardware knob cannot end up on the Cutoff.
#[test]
fn a_whole_number_knob_that_is_no_parameter_offers_no_link() {
    let knob = int_knob();
    assert!(!offers_link(|ui| knob.show(ui, 16).1));
}

#[test]
fn a_plain_value_knob_offers_no_link() {
    let mut value = 0.5;
    assert!(!offers_link(|ui| {
        knob_ui(
            ui,
            egui::Id::new("swing"),
            &mut value,
            0.0,
            1.0,
            KnobSize::M,
            0.5,
            RAW,
            None,
            None,
        )
        .rect
    }));
}

/// A run of wheel notches on a whole-number knob is `Begin` then `Continue`, as on a parameter
/// knob, so the run is one undo step.
#[test]
fn a_wheel_run_on_a_whole_number_knob_is_one_undo_step() {
    let ctx = crate::fonts::context();
    let knob = int_knob();
    let mut value = 500;
    let mut edges = Vec::new();
    let mut frame = |time: f64, events: Vec<egui::Event>, value: &mut i32| {
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: screen(),
            events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let mut edit = None;
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                (edit, rect) = knob.show(ui, *value);
            });
        });
        if let Some((new, edge)) = edit {
            *value = new;
            edges.push(edge);
        }
        rect
    };
    let pos = frame(0.0, vec![], &mut value).center();
    frame(0.01, vec![egui::Event::PointerMoved(pos)], &mut value);
    let notch = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, -20.0),
        modifiers: egui::Modifiers::NONE,
    };
    for n in 0..4 {
        frame(0.1 + 0.1 * f64::from(n), vec![notch.clone()], &mut value);
    }
    assert!(edges.len() >= 2, "{edges:?}");
    assert_eq!(edges[0], GestureEdge::Begin);
    assert!(
        edges[1..].iter().all(|e| *e == GestureEdge::Continue),
        "{edges:?}"
    );
}

#[test]
fn the_master_volume_knob_bus_trim_and_lfo_fade_knobs_offer_no_link() {
    let mut value = 0.5;
    assert!(!offers_link(|ui| {
        vu_knob_ui(
            ui,
            egui::Id::new("master_vol"),
            &mut value,
            0.0,
            1.0,
            KnobSize::L,
            0.5,
            RAW,
            None,
            false,
            false,
            None,
        )
        .rect
    }));
    assert!(!offers_link(|ui| {
        pan_knob_ui(
            ui,
            egui::Id::new("trim"),
            &mut value,
            -1.0,
            1.0,
            KnobSize::S,
            0.0,
            RAW,
            None,
            egui::Color32::RED,
        )
        .rect
    }));
    let mut inner = 0.5;
    assert!(!offers_link(|ui| {
        nested_knob_ui(
            ui,
            egui::Id::new("fade"),
            &mut value,
            0.0,
            1.0,
            KnobSize::L,
            0.5,
            RAW,
            egui::Id::new("fade_tension"),
            &mut inner,
            0.0,
            1.0,
            KnobSize::S,
            0.5,
            RAW,
            egui::Color32::RED,
            false,
        )
        .0
        .rect
    }));
}

fn value_knob() -> ValueKnob<'static> {
    ValueKnob {
        id: egui::Id::new("gain"),
        range: (0.0, 1.0),
        default: 0.5,
        format: RAW,
        hover: "",
        accent: egui::Color32::RED,
        size: KnobSize::M,
        value_in_centre: false,
        label: None,
    }
}

#[test]
fn a_value_knob_wheel_run_is_one_undo_step_and_offers_no_link() {
    let knob = value_knob();
    assert!(!offers_link(|ui| knob.show(ui, 0.5).1));

    let ctx = crate::fonts::context();
    let mut value = 0.5;
    let mut edges = Vec::new();
    let mut frame = |time: f64, events: Vec<egui::Event>, value: &mut f32| {
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: screen(),
            events,
            ..Default::default()
        };
        let mut rect = egui::Rect::NOTHING;
        let mut edit = None;
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                (edit, rect) = knob.show(ui, *value);
            });
        });
        if let Some((new, edge)) = edit {
            *value = new;
            edges.push(edge);
        }
        rect
    };
    let pos = frame(0.0, vec![], &mut value).center();
    frame(0.01, vec![egui::Event::PointerMoved(pos)], &mut value);
    let notch = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, -20.0),
        modifiers: egui::Modifiers::NONE,
    };
    for n in 0..4 {
        frame(0.1 + 0.1 * f64::from(n), vec![notch.clone()], &mut value);
    }
    assert!(edges.len() >= 2, "{edges:?}");
    assert_eq!(edges[0], GestureEdge::Begin);
    assert!(
        edges[1..].iter().all(|e| *e == GestureEdge::Continue),
        "{edges:?}"
    );
}
