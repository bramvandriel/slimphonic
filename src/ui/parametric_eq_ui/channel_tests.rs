//! The Channel knob, the Mid and Side Gain knobs, and the rule that splits the graph.

use super::*;

fn flatten(out: &egui::FullOutput) -> Vec<egui::Shape> {
    let mut flat = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| flat.push(shape.clone()));
    }
    flat
}

fn text_rect(shapes: &[egui::Shape], text: &str) -> Option<egui::Rect> {
    shapes.iter().find_map(|s| match s {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
        _ => None,
    })
}

/// One frame of the control row for `band`, with `events` as input.
fn row_frame(
    ctx: &egui::Context,
    controls: &[EffectControl],
    band: usize,
    events: Vec<egui::Event>,
) -> Vec<egui::Shape> {
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.set_width(PANEL_WIDTH);
            draw_band_readout(ui, 0, controls, band, read_band(controls, band));
        });
    });
    flatten(&out)
}

/// The middle of the knob under the title `label`.
fn knob_under(shapes: &[egui::Shape], label: &str) -> egui::Pos2 {
    let title = text_rect(shapes, label).unwrap_or_else(|| panic!("the '{label}' title"));
    egui::pos2(
        title.center().x,
        title.bottom() + 8.0 + crate::KNOB_SIZE * 0.5,
    )
}

/// The wheel turned `points` over `at` in `band`'s row.
fn wheel(
    ctx: &egui::Context,
    controls: &[EffectControl],
    band: usize,
    at: egui::Pos2,
    points: f32,
) {
    row_frame(ctx, controls, band, vec![egui::Event::PointerMoved(at)]);
    row_frame(
        ctx,
        controls,
        band,
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, points),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        }],
    );
}

#[test]
fn each_band_has_a_channel_control_beside_type() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    for band in 0..BAND_COUNT {
        let shapes = row_frame(&ctx, &controls, band, vec![]);
        let ty = text_rect(&shapes, "Type").expect("Type");
        let channel = text_rect(&shapes, "Channel").expect("Channel");
        let slope = text_rect(&shapes, "Slope");
        assert!((ty.top() - channel.top()).abs() < 1.0, "band {band}");
        assert!(
            channel.left() > ty.right(),
            "band {band}: beside, to Type's right"
        );
        if let Some(slope) = slope {
            assert!(channel.right() < slope.left(), "band {band}");
        }
    }
}

#[test]
fn mid_and_side_gain_sit_beside_output_gain() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let shapes = row_frame(&ctx, &controls, 1, vec![]);
    let [mid, side, out] = ["Mid", "Side", "Out"].map(|l| text_rect(&shapes, l).expect(l));
    assert!((mid.top() - out.top()).abs() < 1.0 && (side.top() - out.top()).abs() < 1.0);
    assert!(mid.right() < side.left() && side.right() < out.left());
    // Same column width as Out: equal centre spacing.
    let (a, b) = (
        side.center().x - mid.center().x,
        out.center().x - side.center().x,
    );
    assert!((a - b).abs() < 3.0, "{a} vs {b}");
    // Same knob height: the dB readout under each sits on one baseline.
    let readouts: Vec<f32> = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) if t.galley.text().contains("dB") => {
                Some(t.visual_bounding_rect().top())
            }
            _ => None,
        })
        .collect();
    assert!(
        readouts.iter().all(|r| (r - readouts[0]).abs() < 1.0),
        "{readouts:?}"
    );
}

#[test]
fn the_channel_control_selects_stereo_mid_side() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let channel = band_control(&controls, 1, SLOT_CHANNEL);
    let at = knob_under(&row_frame(&ctx, &controls, 1, vec![]), "Channel");
    let mut seen = vec![channel.value.get()];
    for _ in 0..2 {
        wheel(&ctx, &controls, 1, at, 500.0);
        seen.push(channel.value.get());
    }
    assert_eq!(seen, [0.0, 1.0, 2.0]);
    wheel(&ctx, &controls, 1, at, -500.0);
    assert_eq!(channel.value.get(), 1.0);
}

#[test]
fn an_off_bands_channel_can_be_turned_and_un_splits_the_graph() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    // Band 1 is Off in the probe: its Channel still splits the graph, so it must still turn.
    let channel = band_control(&controls, 0, SLOT_CHANNEL);
    channel.value.set(2.0);
    assert!(graph_is_split(&controls));
    let at = knob_under(&row_frame(&ctx, &controls, 0, vec![]), "Channel");
    wheel(&ctx, &controls, 0, at, 500.0);
    assert_eq!(channel.value.get(), 2.0, "already at the last step");
    wheel(&ctx, &controls, 0, at, -500.0);
    wheel(&ctx, &controls, 0, at, -500.0);
    assert_eq!(channel.value.get(), 0.0);
    assert!(!graph_is_split(&controls));
}

#[test]
fn a_double_click_resets_mid_gain() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    controls[PARAM_MID_GAIN_INDEX].value.set(6.0);
    let at = knob_under(&row_frame(&ctx, &controls, 0, vec![]), "Mid");
    let press = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    row_frame(&ctx, &controls, 0, vec![egui::Event::PointerMoved(at)]);
    row_frame(
        &ctx,
        &controls,
        0,
        vec![press(true), press(false), press(true), press(false)],
    );
    assert_eq!(controls[PARAM_MID_GAIN_INDEX].value.get(), 0.0);
}

fn set_channel(controls: &[EffectControl], band: usize, channel: f32) {
    band_control(controls, band, SLOT_CHANNEL)
        .value
        .set(channel);
}

#[test]
fn all_stereo_and_zero_gains_is_not_split() {
    assert!(!graph_is_split(&probe_controls()));
}

#[test]
fn one_mid_band_splits() {
    let controls = probe_controls();
    set_channel(&controls, 3, 1.0);
    assert!(graph_is_split(&controls));
}

#[test]
fn an_off_side_band_splits() {
    let controls = probe_controls();
    // Band 1 is Off in the probe.
    assert!(
        BandType::from_param_value(band_control(&controls, 0, SLOT_TYPE).value.get())
            == BandType::Off
    );
    set_channel(&controls, 0, 2.0);
    assert!(graph_is_split(&controls));
}

#[test]
fn a_nonzero_side_gain_splits() {
    let controls = probe_controls();
    controls[PARAM_SIDE_GAIN_INDEX].value.set(-3.0);
    assert!(graph_is_split(&controls));
    controls[PARAM_SIDE_GAIN_INDEX].value.set(0.0);
    controls[PARAM_MID_GAIN_INDEX].value.set(2.0);
    assert!(graph_is_split(&controls));
}

#[test]
fn an_absolute_lane_on_a_channel_splits_even_at_stereo() {
    let controls = probe_controls();
    band_control(&controls, 4, SLOT_CHANNEL)
        .heard
        .set_lanes(crate::atomic_value::LANE_ABSOLUTE);
    assert!(graph_is_split(&controls));
    let controls = probe_controls();
    controls[PARAM_SIDE_GAIN_INDEX]
        .heard
        .set_lanes(crate::atomic_value::LANE_ABSOLUTE);
    assert!(graph_is_split(&controls));
}

#[test]
fn an_add_or_multiply_lane_does_not_split() {
    let controls = probe_controls();
    band_control(&controls, 4, SLOT_CHANNEL)
        .heard
        .set_lanes(crate::atomic_value::LANE_ADJUST);
    controls[PARAM_MID_GAIN_INDEX]
        .heard
        .set_lanes(crate::atomic_value::LANE_ADJUST);
    assert!(!graph_is_split(&controls));
}

#[test]
fn automation_moving_a_channel_does_not_flip_the_rule_mid_pass() {
    // An Add lane stamps a heard value; the base stays Stereo, so the layout holds.
    let controls = probe_controls();
    let channel = band_control(&controls, 2, SLOT_CHANNEL);
    channel.heard.set_lanes(crate::atomic_value::LANE_ADJUST);
    channel.heard.stamp(&channel.value, 7, 2.0);
    assert!(!graph_is_split(&controls));
    // Only the base value counts: a user edit of the base flips it.
    channel.value.set(2.0);
    assert!(graph_is_split(&controls));
}
