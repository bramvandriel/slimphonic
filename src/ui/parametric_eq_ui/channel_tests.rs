//! The layout pills, the Mid and Side Gain knobs, and the rule that splits the graph.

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

type Band = (f32, f32, f32);

/// Per band (Type value, Freq, Channel) after each pill, written from Bram's table of
/// 2026-12-13: Type 0 Off, 5 Peaking, 7 High Shelf.
#[rustfmt::skip]
const LAYOUT_TABLE: [(&str, [Band; BAND_COUNT]); 4] = [
    ("Stereo", [(0., 20., 0.), (5., 150., 0.), (5., 350., 0.), (5., 1000., 0.), (5., 3000., 0.), (7., 5000., 0.), (0., 20000., 0.)]),
    ("Mid/side A", [(0., 20., 1.), (5., 150., 1.), (5., 350., 1.), (5., 1000., 1.), (0., 20000., 1.), (0., 100., 2.), (7., 10000., 2.)]),
    ("Mid/side B", [(0., 20., 1.), (5., 150., 1.), (5., 1000., 1.), (0., 20000., 1.), (0., 100., 2.), (5., 3000., 2.), (7., 10000., 2.)]),
    ("Stereo + Side", [(0., 20., 0.), (5., 150., 0.), (5., 350., 0.), (5., 1000., 0.), (5., 3000., 0.), (0., 100., 2.), (7., 10000., 2.)]),
];

/// One frame of the whole panel; the shapes of it.
fn panel_frame(
    ctx: &egui::Context,
    controls: &[EffectControl],
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 700.0),
        )),
        events,
        ..Default::default()
    };
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.set_width(PANEL_WIDTH);
            draw_panel(ui, 0, controls, 48_000, None);
        });
    })
    .shapes
}

/// A click on the pill `label`, one undo gesture.
fn click_pill(
    ctx: &egui::Context,
    controls: &[EffectControl],
    undo: &mut crate::param_undo::ParamUndo,
    label: &str,
) {
    let at = crate::ui::panel_probe::find_text(&panel_frame(ctx, controls, vec![]), label)
        .unwrap_or_else(|| panic!("the '{label}' pill"))
        .center();
    crate::ui::panel_probe::drag_through_undo(controls, undo, (at, egui::Vec2::ZERO), |events| {
        panel_frame(ctx, controls, events);
        egui::Rect::NOTHING
    });
}

fn bound_undo(controls: &[EffectControl]) -> crate::param_undo::ParamUndo {
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(controls);
    undo
}

fn all_values(controls: &[EffectControl]) -> Vec<f32> {
    controls.iter().map(|c| c.value.get()).collect()
}

#[test]
fn each_layout_pill_resets_the_bands_to_its_table_and_lights_alone() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let mut undo = bound_undo(&controls);
    // Each pick starts from the previous layout: a full reset, not a patch.
    for (i, (label, bands)) in LAYOUT_TABLE.iter().enumerate() {
        click_pill(&ctx, &controls, &mut undo, label);
        for (band, want) in bands.iter().enumerate() {
            let got = [SLOT_TYPE, SLOT_FREQ, SLOT_CHANNEL]
                .map(|slot| band_control(&controls, band, slot).value.get());
            assert_eq!(got, [want.0, want.1, want.2], "{label}, band {}", band + 1);
            assert_eq!(read_band(&controls, band).gain_db, 0.0, "{label}");
        }
        assert_eq!(lit_layout(&controls), Some(i), "{label}");
    }
}

#[test]
fn a_layout_click_after_edits_resets_them_and_one_undo_restores_them() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    band_control(&controls, 1, SLOT_GAIN).value.set(5.0);
    band_control(&controls, 1, SLOT_FREQ).value.set(400.0);
    let edited = all_values(&controls);
    let mut undo = bound_undo(&controls);
    click_pill(&ctx, &controls, &mut undo, "Mid/side A");
    assert_eq!(band_control(&controls, 1, SLOT_GAIN).value.get(), 0.0);
    assert_eq!(band_control(&controls, 1, SLOT_FREQ).value.get(), 150.0);
    assert!(undo.undo(&controls, None));
    assert_eq!(all_values(&controls), edited);
}

#[test]
fn the_stereo_layout_on_a_fresh_eq_changes_no_parameter() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let fresh = all_values(&controls);
    click_pill(&ctx, &controls, &mut bound_undo(&controls), "Stereo");
    assert_eq!(all_values(&controls), fresh);
}

#[test]
fn a_channel_pattern_no_layout_has_lights_no_pill() {
    let controls = probe_controls();
    assert_eq!(lit_layout(&controls), Some(0));
    set_channel(&controls, 3, 1.0);
    assert_eq!(lit_layout(&controls), None);
}

#[test]
fn the_layout_pills_share_one_line_and_fit_the_panel() {
    let ctx = crate::fonts::context();
    let shapes = panel_frame(&ctx, &probe_controls(), vec![]);
    let rects = LAYOUT_TABLE.map(|(label, _)| {
        crate::ui::panel_probe::find_text(&shapes, label).unwrap_or_else(|| panic!("{label}"))
    });
    for pair in rects.windows(2) {
        assert!((pair[0].center().y - pair[1].center().y).abs() < 0.5);
        assert!(pair[0].right() < pair[1].left());
    }
    assert!(rects[3].right() < PANEL_WIDTH, "{:?}", rects[3]);
}
