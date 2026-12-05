//! Test-only: the Slim Stereo Imager panel headless, drawn as the editor window draws it inside
//! a `ParamUndo`: every parameter's control and its one undo step, a reset, two panes in one
//! row at one height, one centre per line, borderless pills that fit, the value texts, Solo,
//! one size whatever the controls hold, the reserved readout places, the tapers and the probe
//! against the bundled plugin.

use super::*;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::ui::panel_probe::{find_text, walk};
use crate::ui::widgets::PERCENT_FORMAT;

const SCREEN: egui::Vec2 = egui::vec2(1200.0, 700.0);
const SAMPLE_RATE: u32 = 48_000;

struct Rig {
    ctx: egui::Context,
    time: f64,
    controls: Vec<effects::EffectControl>,
    undo: ParamUndo,
    shapes: Vec<egui::epaint::ClippedShape>,
    panes: Option<Panes>,
    size: egui::Vec2,
    tap: Option<Arc<effects::SpectrumTap>>,
    repaint_delay: std::time::Duration,
}

impl Rig {
    fn new() -> Self {
        let controls = probe_controls();
        let mut undo = ParamUndo::default();
        undo.bind(&controls);
        let mut rig = Self {
            ctx: crate::fonts::context(),
            time: 0.0,
            controls,
            undo,
            shapes: Vec::new(),
            panes: None,
            size: egui::Vec2::ZERO,
            tap: None,
            repaint_delay: std::time::Duration::MAX,
        };
        rig.frame(vec![]);
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let (controls, undo, tap) = (&self.controls, &mut self.undo, self.tap.as_ref());
        let mut drawn = None;
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let gesture = GestureInput::from_ctx(ui.ctx());
                undo.frame(controls, gesture, || {
                    drawn = Some(draw_panel_contents(ui, controls, 1, SAMPLE_RATE, tap));
                });
            });
        });
        let (size, panes) = drawn.unwrap();
        self.size = size;
        self.panes = Some(panes);
        self.repaint_delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        self.shapes = out.shapes;
    }

    fn panes(&self) -> Panes {
        self.panes.unwrap()
    }

    fn control(&self, name: &str) -> &effects::EffectControl {
        find(&self.controls, name).unwrap_or_else(|| panic!("no control {name}"))
    }

    fn value(&self, name: &str) -> f32 {
        self.control(name).value.get()
    }

    fn text(&self, text: &str) -> egui::Rect {
        find_text(&self.shapes, text).unwrap_or_else(|| panic!("{text:?} was not drawn"))
    }

    /// Whether an accent arc is drawn on the knob under `label`.
    fn arc_on(&self, label: &str) -> bool {
        let knob = self.knob_under(label).expand(3.0);
        let mut found = false;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Path(p) = shape {
                    found |= p.stroke.width == 2.5 && p.points.iter().all(|at| knob.contains(*at));
                }
            });
        }
        found
    }

    /// The knob face (the black disc) under the label `label`.
    fn knob_under(&self, label: &str) -> egui::Rect {
        let label = self.text(label);
        let mut best: Option<egui::Rect> = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Circle(c) = shape {
                    let near = |at: egui::Pos2| (at.x - label.center().x).abs();
                    if c.fill == egui::Color32::BLACK
                        && c.center.y > label.bottom()
                        && best.is_none_or(|b| near(c.center) < near(b.center()))
                    {
                        best = Some(egui::Rect::from_center_size(
                            c.center,
                            egui::Vec2::splat(2.0 * c.radius),
                        ));
                    }
                }
            });
        }
        best.unwrap_or_else(|| panic!("no knob under {label:?}"))
    }

    fn pointer(&mut self, at: egui::Pos2, pressed: Option<bool>) {
        let mut events = vec![egui::Event::PointerMoved(at)];
        if let Some(pressed) = pressed {
            events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        self.frame(events);
    }

    fn click(&mut self, at: egui::Pos2, times: usize) {
        self.pointer(at, None);
        for _ in 0..times {
            self.pointer(at, Some(true));
            self.pointer(at, Some(false));
        }
        self.frame(vec![]);
    }

    /// A drag of the knob under `label` by `dy` points (up is negative), then two idle frames.
    fn drag(&mut self, label: &str, dy: f32) {
        let knob = self.knob_under(label).center();
        self.pointer(knob, None);
        self.pointer(knob, Some(true));
        for step in 1..=4 {
            self.pointer(knob + egui::vec2(0.0, dy * step as f32 / 4.0), None);
        }
        self.pointer(knob + egui::vec2(0.0, dy), Some(false));
        self.frame(vec![]);
        self.frame(vec![]);
    }

    fn undo_once(&mut self) -> bool {
        self.undo.undo(&self.controls, None)
    }

    /// The fill of the pill whose label is `label`.
    fn pill_fill(&self, label: &str) -> egui::Color32 {
        let at = self.text(label).center();
        let mut fill = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.rect.height() == crate::ui::widgets::PILL_HEIGHT
                        && r.rect.contains(at)
                        && r.fill != egui::Color32::TRANSPARENT
                    {
                        fill = Some(r.fill);
                    }
                }
            });
        }
        fill.unwrap_or_else(|| panic!("no pill under {label:?}"))
    }
}

const ALL_KNOBS: [&str; 15] = [
    "Width",
    "Pan",
    "Mid gain",
    "Side gain",
    "Output",
    "Pan L",
    "Pan R",
    "Time",
    "Shadow",
    "Low width",
    "Mid width",
    "High width",
    "Low split",
    "High split",
    "Stereoize",
];

#[test]
fn every_parameter_has_a_control_and_a_drag_or_click_is_one_undo_step() {
    let mut rig = Rig::new();
    assert_eq!(rig.controls.len(), 19);
    let mut seen = 0;
    for name in ALL_KNOBS.into_iter() {
        let before = rig.value(name);
        let mid = (rig.control(name).min() + rig.control(name).max()) / 2.0;
        rig.drag(name, if before > mid { 30.0 } else { -30.0 });
        assert_ne!(rig.value(name), before, "{name}");
        assert!(rig.undo_once(), "{name}: one undo step");
        assert_eq!(rig.value(name), before, "{name}: undone");
        assert!(!rig.undo_once(), "{name}: only one step");
        seen += 1;
    }
    for (param, label) in [
        ("Swap L/R", "Swap L/R"),
        ("\u{d8} L", "\u{d8} L"),
        ("\u{d8} R", "\u{d8} R"),
    ] {
        rig.click(rig.text(label).center(), 1);
        assert_eq!(rig.value(param), 1.0, "{param}");
        assert!(rig.undo_once() && !rig.undo_once(), "{param}: one step");
        seen += 1;
    }
    rig.click(rig.text("Side").center(), 1);
    assert_eq!(rig.value("Solo"), 2.0);
    assert!(rig.undo_once() && !rig.undo_once());
    seen += 1;
    assert_eq!(seen, 19, "one control per parameter");
}

#[test]
fn a_double_click_on_a_knob_resets_it_to_the_default() {
    // A fresh rig per knob: egui counts clicks across knobs pressed in quick succession.
    for (name, away) in [("Width", 150.0), ("Output", 6.0), ("Pan R", 40.0)] {
        let mut rig = Rig::new();
        let default = rig.control(name).default();
        rig.control(name).value.set(away);
        rig.frame(vec![]);
        rig.click(rig.knob_under(name).center(), 2);
        assert_eq!(rig.value(name), default, "{name}");
    }
}

#[test]
fn the_two_panes_sit_in_one_row_at_one_height() {
    let rig = Rig::new();
    let p = rig.panes();
    assert_eq!(p.basic.top(), p.advanced.top());
    assert!(
        (p.basic.height() - p.advanced.height()).abs() < 0.5,
        "{p:?}"
    );
    let gap = p.advanced.left() - p.basic.right();
    assert!((0.0..=PANEL_ROW_GAP + 0.5).contains(&gap), "{gap}");
    rig.text("BASIC");
    rig.text("ADVANCED");
}

#[test]
fn each_rows_elements_share_one_vertical_centre() {
    let rig = Rig::new();
    let centres =
        |names: &[&str]| -> Vec<f32> { names.iter().map(|n| rig.text(n).center().y).collect() };
    let same = |values: Vec<f32>, what: &str| {
        let first = values[0];
        assert!(
            values.iter().all(|v| (v - first).abs() < 0.5),
            "{what}: {values:?}"
        );
    };
    let knob_centres = |names: &[&str]| -> Vec<f32> {
        names.iter().map(|n| rig.knob_under(n).center().y).collect()
    };
    same(knob_centres(&["Width", "Pan"]), "large knob faces");
    same(
        knob_centres(&["Mid gain", "Side gain", "Output"]),
        "row 1 faces",
    );
    same(
        knob_centres(&["Pan L", "Pan R", "Time", "Shadow"]),
        "row 2 faces",
    );
    same(
        knob_centres(&[
            "Low width",
            "Mid width",
            "High width",
            "Low split",
            "High split",
            "Stereoize",
        ]),
        "row 3 faces",
    );
    same(centres(&["Width", "Pan"]), "large knobs");
    same(centres(&["Mid gain", "Side gain", "Output"]), "row 1");
    same(centres(&["Pan L", "Pan R", "Time", "Shadow"]), "row 2");
    same(
        centres(&[
            "Low width",
            "Mid width",
            "High width",
            "Low split",
            "High split",
            "Stereoize",
        ]),
        "row 3",
    );
    for pills in [
        vec!["Swap L/R", "\u{d8} L", "\u{d8} R"],
        vec!["Off", "Mid", "Side", "Left", "Right"],
    ] {
        let ys: Vec<f32> = pills.iter().map(|p| rig.text(p).center().y).collect();
        assert!(
            ys.iter().all(|y| (y - ys[0]).abs() < 0.5),
            "{pills:?} {ys:?}"
        );
    }
}

#[test]
fn the_pills_are_borderless_and_fit_their_labels() {
    let controls = probe_controls();
    crate::ui::panel_probe::assert_pills_are_borderless(8, |ui| {
        draw_panel_contents(ui, &controls, 1, SAMPLE_RATE, None);
    });
    let rig = Rig::new();
    let mut pills = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.rect.height() == crate::ui::widgets::PILL_HEIGHT {
                    pills.push(r.rect);
                }
            }
        });
    }
    for label in [
        "Swap L/R", "\u{d8} L", "\u{d8} R", "Off", "Mid", "Side", "Left", "Right",
    ] {
        let text = rig.text(label);
        assert!(
            pills.iter().any(|p| p.contains_rect(text)),
            "{label} {text:?} fits no pill"
        );
    }
}

#[test]
fn the_value_texts_read_as_specified() {
    assert_eq!(PERCENT_FORMAT.display(100.0), "100%");
    assert_eq!(PAN_FORMAT.display(-50.0), "-50 %");
    assert_eq!(PAN_FORMAT.display(0.0), "0 %");
    assert_eq!(PAN_FORMAT.display(100.0), "+100 %");
    assert_eq!(DB.display(3.0), "3.0 dB");
    assert_eq!(KnobFormat::Frequency.display(3000.0), "3.00 kHz");
}

#[test]
fn the_pan_arc_grows_from_the_middle_and_pan_l_and_r_follow() {
    let mut rig = Rig::new();
    assert!(!rig.arc_on("Pan"), "Pan is empty at rest");
    rig.control("Pan").value.set(rig.control("Pan").max() / 2.0);
    rig.frame(vec![]);
    assert!(rig.arc_on("Pan"), "Pan grows when turned");
    for name in ["Pan L", "Pan R"] {
        rig.control(name).value.set(0.0);
        rig.frame(vec![]);
        assert!(!rig.arc_on(name), "{name} is empty in the middle");
    }
    assert!(rig.arc_on("Width"), "a plain knob sweeps from its start");
}

#[test]
fn a_probe_without_one_parameter_draws_without_a_panic() {
    let mut rig = Rig::new();
    rig.controls.retain(|c| &*c.name() != "Pan R");
    rig.frame(vec![]);
    rig.text("Pan L");
}

#[test]
fn the_solo_pills_light_one_and_a_click_switches() {
    let mut rig = Rig::new();
    // The unlit pills share one fill; the lit one differs from it.
    let lit = |rig: &Rig| -> Vec<usize> {
        let fills: Vec<_> = SOLO_LABELS.iter().map(|l| rig.pill_fill(l)).collect();
        let unlit = fills[4];
        let unlit = if fills[0] == fills[1] {
            fills[0]
        } else {
            unlit
        };
        (0..5).filter(|i| fills[*i] != unlit).collect()
    };
    assert_eq!(lit(&rig), vec![0], "Off is lit at first");
    rig.click(rig.text("Left").center(), 1);
    assert_eq!(rig.value("Solo"), 3.0);
    assert_eq!(lit(&rig), vec![3]);
    rig.click(rig.text("Off").center(), 1);
    assert_eq!(lit(&rig), vec![0]);
}

#[test]
fn no_control_changes_the_panels_size() {
    let size = measure_panel_size();
    assert_eq!(size, measure_panel_size());
    assert!(size.x > 300.0 && size.y > 100.0, "{size:?}");
    let mut rig = Rig::new();
    let at_rest = (rig.size, rig.panes().basic, rig.panes().advanced);
    for control in &rig.controls {
        control.value.set(control.max());
    }
    rig.frame(vec![]);
    assert_eq!((rig.size, rig.panes().basic, rig.panes().advanced), at_rest);
    for control in &rig.controls {
        control.value.set(control.min());
    }
    rig.frame(vec![]);
    assert_eq!((rig.size, rig.panes().basic, rig.panes().advanced), at_rest);
    assert!(
        size.x >= rig.size.x && size.y >= rig.size.y,
        "{size:?} {:?}",
        rig.size
    );
}

#[test]
fn the_readouts_places_are_reserved_at_their_named_sizes() {
    let rig = Rig::new();
    let p = rig.panes();
    assert!(
        (p.scope.width() - p.scope.height()).abs() < 0.5,
        "a square: {:?}",
        p.scope
    );
    assert!(p.advanced.contains_rect(p.scope));
    assert_eq!(p.correlation.height(), CORRELATION_STRIP_HEIGHT);
    assert!(p.basic.contains_rect(p.correlation));
    assert!(
        (p.scope.height() - p.controls.height()).abs() < 0.5 && p.scope.top() == p.controls.top(),
        "the square is as tall as the controls: {:?} vs {:?}",
        p.scope,
        p.controls
    );
    let solo = rig.text("Right");
    assert!(
        (p.controls.bottom() - (solo.center().y + crate::ui::widgets::PILL_HEIGHT / 2.0)).abs()
            < 0.5,
        "the Solo pills close the controls"
    );
}

#[test]
fn the_two_splits_use_a_log_taper() {
    let controls = probe_controls();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_STEREO_IMAGER_ID,
        false,
        &controls,
        |ui| {
            draw_panel_contents(ui, &controls, 1, SAMPLE_RATE, None);
        },
    );
    for (name, min, max) in [
        ("Low split", 40.0_f32, 800.0_f32),
        ("High split", 1000.0, 12000.0),
    ] {
        let taper = tapered_knob_format(name).expect(name).taper();
        let half = taper.value_at(0.5, min, max);
        let geometric = (min * max).sqrt();
        assert!(
            (half - geometric).abs() / geometric < 0.02,
            "{name}: {half} vs {geometric}"
        );
    }
    assert!(tapered_knob_format("Width").is_none());
}

#[test]
fn the_probe_matches_the_bundled_plugin_and_names_all_19_parameters() {
    let probe = probe_controls();
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Stereo Imager", &probe);
    let info = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Stereo Imager")
        .expect("the scan finds the bundled plugin");
    let (_effect, real) = crate::clap_host::instantiate(&info, 48_000, 512).unwrap();
    assert_eq!(real.len(), 19);
    for r in &real {
        assert!(
            find(&probe, &r.name()).is_some(),
            "{} has no probe control",
            r.name()
        );
    }
}

// --- the readouts ---

/// A deterministic noise in -1..1.
fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
}

fn sine(amplitude: f32, i: usize) -> f32 {
    amplitude * (i as f32 * 0.05).sin()
}

#[test]
fn identical_channels_correlate_at_plus_one_and_inverted_ones_at_minus_one() {
    let wave: Vec<f32> = (0..9_600).map(|i| sine(0.5, i)).collect();
    let inverted: Vec<f32> = wave.iter().map(|v| -v).collect();
    let mut same = readouts::Correlation::default();
    same.push(&wave, &wave, 9_600, SAMPLE_RATE);
    assert!((same.value - 1.0).abs() < 1e-4, "{}", same.value);
    let mut opposite = readouts::Correlation::default();
    opposite.push(&wave, &inverted, 9_600, SAMPLE_RATE);
    assert!((opposite.value + 1.0).abs() < 1e-4, "{}", opposite.value);
}

#[test]
fn independent_noise_correlates_near_zero() {
    let (mut a, mut b) = (1, 99);
    let left: Vec<f32> = (0..48_000).map(|_| noise(&mut a) * 0.5).collect();
    let right: Vec<f32> = (0..48_000).map(|_| noise(&mut b) * 0.5).collect();
    let mut c = readouts::Correlation::default();
    for (l, r) in left.chunks(480).zip(right.chunks(480)) {
        c.push(l, r, 480, SAMPLE_RATE);
    }
    assert!(c.value.abs() < 0.1, "{}", c.value);
}

#[test]
fn silence_holds_the_last_correlation_and_dims_it() {
    let wave: Vec<f32> = (0..9_600).map(|i| sine(0.5, i)).collect();
    let mut c = readouts::Correlation::default();
    c.push(&wave, &wave, 9_600, SAMPLE_RATE);
    assert!(c.active);
    for _ in 0..120 {
        c.push(&[0.0; 4_800], &[0.0; 4_800], 4_800, SAMPLE_RATE);
    }
    assert!(!c.active);
    assert!((c.value - 1.0).abs() < 1e-4, "{}", c.value);
}

/// A mid sine and a side `side_db` under it, fed in chunks of `chunk` frames for `frames`.
fn mono_after(side_db: f32, frames: usize, chunk: usize) -> bool {
    let side_gain = 10f32.powf(side_db / 20.0);
    let mid: Vec<f32> = (0..frames).map(|i| sine(0.5, i)).collect();
    let side: Vec<f32> = mid.iter().map(|v| v * side_gain).collect();
    let mut mono = readouts::MonoInput::default();
    for (m, s) in mid.chunks(chunk).zip(side.chunks(chunk)) {
        mono.push(m, s, m.len() as u64, SAMPLE_RATE);
    }
    mono.raised
}

#[test]
fn mono_input_is_raised_after_a_second_of_audio_and_not_after_nine_tenths() {
    assert!(!mono_after(-120.0, 43_200, 4_800));
    assert!(mono_after(-120.0, 48_000, 4_800));
}

#[test]
fn the_mono_rule_does_not_depend_on_how_the_audio_arrives() {
    for chunk in [64, 480, 4_800, 48_000] {
        assert!(mono_after(-120.0, 48_000, chunk), "chunk {chunk}");
        assert!(!mono_after(-120.0, 47_000, chunk), "chunk {chunk}");
    }
}

#[test]
fn the_mono_threshold_sits_at_minus_60_db() {
    assert!(!mono_after(-59.0, 96_000, 4_800));
    assert!(mono_after(-61.0, 96_000, 4_800));
}

#[test]
fn a_side_signal_clears_mono_input_at_once_and_silence_holds_it() {
    let loud: Vec<f32> = (0..4_800).map(|i| sine(0.5, i)).collect();
    let mut mono = readouts::MonoInput::default();
    for _ in 0..10 {
        mono.push(&loud, &[0.0; 4_800], 4_800, SAMPLE_RATE);
    }
    assert!(mono.raised);
    mono.push(&[0.0; 4_800], &[0.0; 4_800], 4_800, SAMPLE_RATE);
    assert!(mono.raised, "silence leaves it as it was");
    mono.push(&loud, &loud, 4, SAMPLE_RATE);
    assert!(!mono.raised, "a side signal clears it");
}

#[test]
fn the_scope_maps_mono_to_a_vertical_line_and_hard_left_to_the_left() {
    let (x, y) = readouts::scope_point(0.5, 0.5);
    assert!(x.abs() < 1e-6 && y > 0.0);
    let (x, _) = readouts::scope_point(0.5, 0.0);
    assert!(x < 0.0);
}

/// Feeds `rig`'s tap `frames` frames of a stereo input (`pre`) and output (`post`), one block
/// of 480 at a time, left and right made by `lr`.
fn feed(
    rig: &mut Rig,
    frames: usize,
    pre: impl Fn(usize) -> (f32, f32),
    post: impl Fn(usize) -> (f32, f32),
) {
    let tap = rig
        .tap
        .get_or_insert_with(|| effects::SpectrumTap::new(effects::TapLayout::Stereo));
    for start in (0..frames).step_by(480) {
        let block = |f: &dyn Fn(usize) -> (f32, f32)| -> Vec<f32> {
            (start..start + 480)
                .flat_map(|i| [f(i).0, f(i).1])
                .collect()
        };
        tap.capture_pre(&block(&pre), 2);
        tap.push_post(&block(&post), 2);
        // The GUI drains between blocks; a full transfer ring would drop frames.
        tap.read_since(0, 0);
    }
}

fn mono_mark_drawn(rig: &Rig) -> bool {
    let mut found = false;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                found |= t.galley.text() == crate::ui::icons::WARNING;
            }
        });
    }
    found
}

/// The correlation marker's centre, if drawn.
fn marker(rig: &Rig) -> Option<egui::Pos2> {
    let mut found = None;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if (r.rect.size() - crate::ui::widgets::CORRELATION_MARKER_SIZE)
                    .abs()
                    .max_elem()
                    < 0.01
                {
                    found = Some(r.rect.center());
                }
            }
        });
    }
    found
}

#[test]
fn the_bar_sits_at_the_right_end_for_a_mono_output_and_left_of_centre_out_of_phase() {
    let mut rig = Rig::new();
    feed(
        &mut rig,
        24_000,
        |i| (sine(0.5, i), sine(0.5, i)),
        |i| (sine(0.5, i), sine(0.5, i)),
    );
    rig.frame(vec![]);
    let strip = rig.panes().correlation;
    let at = marker(&rig).expect("a marker");
    assert!(at.x > strip.right() - 6.0, "{at:?} in {strip:?}");

    let mut rig = Rig::new();
    feed(
        &mut rig,
        24_000,
        |i| (sine(0.5, i), sine(0.5, i)),
        |i| (sine(0.5, i), -sine(0.5, i)),
    );
    rig.frame(vec![]);
    let strip = rig.panes().correlation;
    let at = marker(&rig).expect("a marker");
    assert!(at.x < strip.center().x, "{at:?} in {strip:?}");
}

#[test]
fn mono_input_appears_after_a_second_of_a_mono_input_and_goes_with_a_stereo_one() {
    let mut rig = Rig::new();
    let mono = |i| (sine(0.5, i), sine(0.5, i));
    // One GUI frame per 1,920 frames of audio, as the frames come in live.
    for _ in 0..22 {
        feed(&mut rig, 1_920, mono, mono);
        rig.frame(vec![]);
    }
    assert!(!mono_mark_drawn(&rig), "not yet after 0.88 s");
    for _ in 0..4 {
        feed(&mut rig, 1_920, mono, mono);
        rig.frame(vec![]);
    }
    assert!(mono_mark_drawn(&rig));
    assert_eq!(readouts::MONO_INPUT_TEXT, "Mono input");
    feed(&mut rig, 1_920, |i| (sine(0.5, i), sine(0.3, i + 7)), mono);
    rig.frame(vec![]);
    assert!(!mono_mark_drawn(&rig));
}

#[test]
fn width_at_zero_makes_the_bar_mono_without_the_input_warning() {
    let mut rig = Rig::new();
    let stereo = |i| (sine(0.5, i), sine(0.3, i * 3 + 1));
    let summed = |i| {
        let (l, r) = stereo(i);
        ((l + r) / 2.0, (l + r) / 2.0)
    };
    feed(&mut rig, 96_000, stereo, summed);
    rig.frame(vec![]);
    let strip = rig.panes().correlation;
    assert!(marker(&rig).expect("a marker").x > strip.right() - 6.0);
    assert!(!mono_mark_drawn(&rig), "the warning judges the input");
}

#[test]
fn the_scope_draws_a_vertical_trace_for_a_mono_output() {
    let mut rig = Rig::new();
    let mono = |i| (sine(0.5, i), sine(0.5, i));
    feed(&mut rig, 4_800, mono, mono);
    rig.frame(vec![]);
    let scope = rig.panes().scope;
    let mut xs = Vec::new();
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, stroke } = shape {
                if (stroke.width - 1.3).abs() < 0.01 {
                    xs.extend(points.map(|p| (p.x, p.y)));
                }
            }
        });
    }
    assert!(!xs.is_empty(), "a trace");
    assert!(xs.iter().all(|(x, _)| (x - scope.center().x).abs() < 0.5));
    let (lo, hi) = xs.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
        (lo.min(p.1), hi.max(p.1))
    });
    assert!(hi - lo > scope.height() * 0.5, "{lo} {hi}");
}

#[test]
fn the_readouts_leave_the_panels_size_and_pane_heights_alone() {
    let plain = Rig::new();
    let mut tapped = Rig::new();
    feed(
        &mut tapped,
        96_000,
        |i| (sine(0.5, i), sine(0.5, i)),
        |i| (sine(0.5, i), sine(0.5, i)),
    );
    tapped.frame(vec![]);
    assert_eq!(plain.size, tapped.size);
    assert_eq!(plain.panes().basic.height(), tapped.panes().basic.height());
    assert_eq!(
        tapped.panes().basic.height(),
        tapped.panes().advanced.height()
    );
    let measured = measure_panel_size();
    assert!(
        (measured.x - 870.94).abs() < 1.0 && (measured.y - 208.0).abs() < 1.0,
        "{measured:?}"
    );
}

#[test]
fn no_repaint_is_asked_when_no_audio_arrives() {
    let mut rig = Rig::new();
    rig.tap = Some(effects::SpectrumTap::new(effects::TapLayout::Stereo));
    for _ in 0..3 {
        rig.frame(vec![]);
    }
    assert_eq!(rig.repaint_delay, std::time::Duration::MAX);
    feed(
        &mut rig,
        4_800,
        |i| (sine(0.5, i), sine(0.2, i)),
        |i| (sine(0.5, i), sine(0.2, i)),
    );
    rig.frame(vec![]);
    assert!(rig.repaint_delay < std::time::Duration::MAX);
    for _ in 0..3 {
        rig.frame(vec![]);
    }
    assert_eq!(
        rig.repaint_delay,
        std::time::Duration::MAX,
        "nothing new arrived"
    );
}

/// The line for knob values (percent) given by name; unnamed knobs read 0.
fn line_for(values: &[(&str, f32)]) -> String {
    mono_line(|name| {
        values
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(0.0, |(_, v)| *v)
    })
}

const HARD: [(&str, f32); 2] = [("Pan L", -100.0), ("Pan R", 100.0)];

#[test]
fn the_mono_line_says_safe_when_time_and_shadow_are_zero() {
    assert_eq!(line_for(&[]), "Mono: safe");
    assert_eq!(
        line_for(&[HARD[0], HARD[1], ("Shadow", 100.0)]),
        "Mono: safe"
    );
}

#[test]
fn the_mono_line_names_the_dip_and_its_frequency() {
    let line = line_for(&[("Pan L", -50.0), ("Pan R", 50.0), ("Time", 100.0)]);
    assert!(
        line.starts_with("Mono: -") && line.contains(" dB at "),
        "{line}"
    );
    assert!(line.ends_with(" Hz") || line.ends_with(" kHz"), "{line}");
    println!("time 100: {line}");
}

#[test]
fn the_mono_line_follows_pan() {
    let at = |pan| {
        line_for(&[
            ("Pan", pan),
            ("Pan L", -50.0),
            ("Pan R", 50.0),
            ("Time", 100.0),
        ])
    };
    assert_ne!(at(0.0), at(50.0));
    let hard = line_for(&[HARD[0], HARD[1], ("Time", 100.0), ("Shadow", 100.0)]);
    println!("hard, time 100 shadow 100: {hard}");
    println!(
        "hard, time 100 shadow 0: {}",
        line_for(&[HARD[0], HARD[1], ("Time", 100.0)])
    );
}

#[test]
fn the_mono_line_is_drawn_under_the_position_row() {
    let rig = Rig::new();
    let (row, line) = (rig.text("Shadow"), rig.text("Mono: safe"));
    assert!(line.top() > row.bottom());
}
