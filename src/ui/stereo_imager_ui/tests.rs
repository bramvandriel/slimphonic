//! Test-only: the Slim Stereo Imager panel headless, drawn as the editor window draws it inside
//! a `ParamUndo`: every parameter's control and its one undo step in each mode, a reset, three
//! panes in one row at one height, one centre per line, borderless pills that fit, the value
//! texts, Listen, one size in every mode, the reserved readout places and axis labels, the mono
//! line, the tapers, the probe against the bundled plugin and the hidden parameters on the real
//! `.clap`.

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

    fn set_mode(&mut self, mode: usize) {
        self.control("Mode").value.set(mode as f32);
        self.frame(vec![]);
    }

    /// The colour `text` is drawn in.
    fn text_colour(&self, text: &str) -> egui::Color32 {
        let mut found = None;
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = Some(
                            t.override_text_color
                                .unwrap_or(t.galley.job.sections[0].format.color),
                        );
                    }
                }
            });
        }
        found.unwrap_or_else(|| panic!("{text:?} was not drawn"))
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

/// Every parameter name the panel shows in `mode`.
fn shown(mode: usize) -> impl Iterator<Item = &'static str> {
    SHOWN[mode].iter().flat_map(|row| row.iter().copied())
}

const ALWAYS: [&str; 3] = ["Mode", "Output", "Listen"];

#[test]
fn every_parameter_has_a_control_and_a_drag_or_click_is_one_undo_step() {
    let mut rig = Rig::new();
    assert_eq!(rig.controls.len(), 22);
    let mut seen: Vec<&str> = ALWAYS.to_vec();
    let one_step = |rig: &mut Rig, what: &str| {
        assert!(rig.undo_once(), "{what}: one undo step");
        assert!(!rig.undo_once(), "{what}: only one step");
    };
    for mode in 0..3 {
        rig.set_mode(mode);
        for name in shown(mode) {
            seen.push(name);
            let before = rig.value(name);
            if PILLS.iter().any(|pill| pill.0 == name) {
                rig.click(rig.text(name).center(), 1);
            } else {
                let mid = (rig.control(name).min() + rig.control(name).max()) / 2.0;
                rig.drag(knob_label(name), if before > mid { 30.0 } else { -30.0 });
            }
            assert_ne!(rig.value(name), before, "{name}");
            one_step(&mut rig, name);
            assert_eq!(rig.value(name), before, "{name}: undone");
        }
    }
    let before = rig.value("Output");
    rig.drag("Output", -30.0);
    assert_ne!(rig.value("Output"), before);
    one_step(&mut rig, "Output");
    rig.click(rig.text("Side").center(), 1);
    assert_eq!(rig.value("Listen"), 2.0);
    one_step(&mut rig, "Listen");
    for (mode, title) in MODE_TITLES.iter().enumerate() {
        rig.set_mode((mode + 1) % 3);
        rig.click(rig.text(title).center(), 1);
        assert_eq!(rig.value("Mode"), mode as f32, "{title}");
        one_step(&mut rig, title);
    }
    let mut names: Vec<String> = rig.controls.iter().map(|c| c.name().to_string()).collect();
    names.sort();
    seen.sort();
    assert_eq!(seen, names, "one control per parameter, none twice");
}

#[test]
fn a_double_click_on_a_knob_resets_it_to_the_default() {
    // A fresh rig per knob: egui counts clicks across knobs pressed in quick succession.
    for (mode, name, away) in [
        (0, "Width", 150.0),
        (1, "Pan R", 40.0),
        (2, "Spread", 30.0),
        (0, "Output", 6.0),
    ] {
        let mut rig = Rig::new();
        rig.set_mode(mode);
        let default = rig.control(name).default();
        rig.control(name).value.set(away);
        rig.frame(vec![]);
        rig.click(rig.knob_under(knob_label(name)).center(), 2);
        assert_eq!(rig.value(name), default, "{name}");
    }
}

#[test]
fn the_three_panes_sit_in_one_row_at_one_height() {
    let rig = Rig::new();
    let p = rig.panes();
    for pane in [p.stereo, p.output] {
        assert_eq!(p.mode.top(), pane.top());
        assert!((p.mode.height() - pane.height()).abs() < 0.5, "{p:?}");
    }
    for (left, right) in [(p.mode, p.stereo), (p.stereo, p.output)] {
        let gap = right.left() - left.right();
        assert!((0.0..=PANEL_ROW_GAP + 0.5).contains(&gap), "{gap}");
    }
    for heading in ["BALANCE", "STEREO", "OUTPUT"] {
        rig.text(heading);
    }
}

#[test]
fn each_rows_elements_share_one_vertical_centre() {
    let mut rig = Rig::new();
    let same = |values: Vec<f32>, what: &str| {
        assert!(
            values.iter().all(|v| (v - values[0]).abs() < 0.5),
            "{what}: {values:?}"
        );
    };
    for (mode, rows) in SHOWN.iter().enumerate() {
        rig.set_mode(mode);
        for row in *rows {
            let faces = |names: Vec<&str>| -> Vec<f32> {
                names
                    .iter()
                    .map(|n| rig.knob_under(knob_label(n)).center().y)
                    .collect()
            };
            let knobs: Vec<&str> = row
                .iter()
                .copied()
                .filter(|n| KNOBS.iter().any(|k| k.0 == *n))
                .collect();
            same(faces(knobs.clone()), &format!("{row:?} faces"));
            same(
                knobs
                    .iter()
                    .map(|n| rig.text(knob_label(n)).center().y)
                    .collect(),
                &format!("{row:?} labels"),
            );
            let pills: Vec<f32> = row
                .iter()
                .filter(|n| PILLS.iter().any(|p| p.0 == **n))
                .map(|n| rig.text(n).center().y)
                .collect();
            same(pills, &format!("{row:?} pills"));
        }
    }
    same(
        MODE_TITLES.iter().map(|p| rig.text(p).center().y).collect(),
        "the Mode pills",
    );
}

#[test]
fn each_split_knob_stands_under_its_width_knob() {
    let rig = Rig::new();
    for (split, width) in [("Low split", "Low width"), ("High split", "High width")] {
        let (split, width) = (
            rig.knob_under(knob_label(split)),
            rig.knob_under(knob_label(width)),
        );
        assert!((split.center().x - width.center().x).abs() < 0.5);
        assert!(split.center().y > width.center().y);
    }
}

#[test]
fn the_pills_are_borderless_and_fit_their_labels() {
    let controls = probe_controls();
    crate::ui::panel_probe::assert_pills_are_borderless(8, |ui| {
        draw_panel_contents(ui, &controls, 1, SAMPLE_RATE, None);
    });
    let mut rig = Rig::new();
    for mode in [0, 1] {
        rig.set_mode(mode);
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
        let labels = MODE_TITLES
            .iter()
            .chain(&LISTEN_LABELS)
            .copied()
            .chain(shown(mode).filter(|n| PILLS.iter().any(|p| p.0 == *n)));
        for label in labels {
            let text = rig.text(label);
            assert!(
                pills.iter().any(|p| p.contains_rect(text)),
                "{label} {text:?} fits no pill"
            );
        }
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
fn the_pan_arc_grows_from_the_middle_in_both_modes_that_pan() {
    let mut rig = Rig::new();
    for (mode, name) in [
        (0, "Balance pan"),
        (2, "Position pan"),
        (1, "Pan L"),
        (1, "Pan R"),
    ] {
        rig.set_mode(mode);
        rig.control(name).value.set(0.0);
        rig.frame(vec![]);
        assert!(
            !rig.arc_on(knob_label(name)),
            "{name} is empty in the middle"
        );
        rig.control(name).value.set(rig.control(name).max() / 2.0);
        rig.frame(vec![]);
        assert!(rig.arc_on(knob_label(name)), "{name} grows when turned");
    }
    rig.set_mode(0);
    assert!(rig.arc_on("Width"), "a plain knob sweeps from its start");
}

#[test]
fn a_probe_without_one_parameter_draws_without_a_panic() {
    let mut rig = Rig::new();
    rig.set_mode(1);
    rig.controls.retain(|c| &*c.name() != "Pan R");
    rig.frame(vec![]);
    rig.text("Pan L");
}

#[test]
fn the_listen_pills_light_one_and_a_click_switches_and_the_heading_follows() {
    let mut rig = Rig::new();
    // The unlit pills share one fill; the lit one differs from it.
    let lit = |rig: &Rig| -> Vec<usize> {
        let fills: Vec<_> = LISTEN_LABELS.iter().map(|l| rig.pill_fill(l)).collect();
        (0..5).filter(|i| fills[*i] != fills[4]).collect()
    };
    let heading = |rig: &Rig| rig.text_colour("OUTPUT");
    let (resting, accent) = (heading(&rig), crate::theme::palette().daw_accent);
    assert_eq!(lit(&rig), vec![0], "Off is lit at first");
    rig.click(rig.text("Left").center(), 1);
    assert_eq!(rig.value("Listen"), 3.0);
    assert_eq!((lit(&rig), heading(&rig)), (vec![3], accent));
    rig.click(rig.text("Off").center(), 1);
    assert_eq!((lit(&rig), heading(&rig)), (vec![0], resting));
}

#[test]
fn no_control_or_mode_changes_the_panels_size() {
    let size = measure_panel_size();
    assert_eq!(size, measure_panel_size());
    assert!(size.x > 300.0 && size.y > 100.0, "{size:?}");
    let mut rig = Rig::new();
    let at_rest = (rig.size, rig.panes().mode, rig.panes().stereo);
    for mode in 0..3 {
        for extreme in [f32::min, f32::max] {
            for control in &rig.controls {
                control.value.set(extreme(control.min(), control.max()));
            }
            rig.set_mode(mode);
            assert_eq!(
                (rig.size, rig.panes().mode, rig.panes().stereo),
                at_rest,
                "mode {mode}"
            );
        }
    }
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
    assert!(p.stereo.contains_rect(p.scope));
    assert_eq!(p.correlation.height(), CORRELATION_STRIP_HEIGHT);
    assert_eq!(p.correlation.width(), p.scope.width());
    assert_eq!(p.correlation.left(), p.scope.left());
    assert!(p.stereo.contains_rect(p.correlation));
    assert!(p.correlation.top() > p.scope.bottom());
    assert!(
        (p.stereo.bottom() - p.correlation.bottom()).abs() < 12.0,
        "the strip closes the pane: {p:?}"
    );
}

#[test]
fn the_axis_labels_stand_at_the_diagonals_top_ends() {
    let rig = Rig::new();
    let scope = rig.panes().scope;
    let (l, r) = (rig.text("L"), rig.text("R"));
    assert!(l.center().x < scope.center().x && r.center().x > scope.center().x);
    for label in [l, r] {
        assert!(
            label.center().y < scope.top() + scope.height() / 4.0,
            "{label:?} in {scope:?}"
        );
        assert!(scope.contains_rect(label));
    }
    assert!((l.left() - scope.left()).abs() < 12.0 && (scope.right() - r.right()).abs() < 12.0);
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
fn the_probe_matches_the_bundled_plugin_and_names_all_22_parameters() {
    let probe = probe_controls();
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Stereo Imager", &probe);
    let info = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Stereo Imager")
        .expect("the scan finds the bundled plugin");
    let (_effect, real) = crate::clap_host::instantiate(&info, 48_000, 512).unwrap();
    assert_eq!(real.len(), 22);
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

/// Where the "Mono input" mark is drawn, if it is.
fn mono_mark(rig: &Rig) -> Option<egui::Pos2> {
    let mut found = None;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == crate::ui::icons::WARNING {
                    found = Some(t.pos);
                }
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
    assert!(mono_mark(&rig).is_none(), "not yet after 0.88 s");
    for _ in 0..4 {
        feed(&mut rig, 1_920, mono, mono);
        rig.frame(vec![]);
    }
    let (mark, knob) = (
        mono_mark(&rig).expect("the mark"),
        rig.panes().stereoize.unwrap(),
    );
    assert!(mark.x > knob.right() && (mark.y - knob.center().y).abs() < knob.height());
    assert_eq!(readouts::MONO_INPUT_TEXT, "Mono input");
    feed(&mut rig, 1_920, |i| (sine(0.5, i), sine(0.3, i + 7)), mono);
    rig.frame(vec![]);
    assert!(mono_mark(&rig).is_none());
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
    assert!(mono_mark(&rig).is_none(), "the warning judges the input");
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
    assert_eq!(plain.panes().mode.height(), tapped.panes().mode.height());
    assert_eq!(tapped.panes().mode.height(), tapped.panes().stereo.height());
    let measured = measure_panel_size();
    assert!(
        (measured.x - 608.6).abs() < 1.0 && (measured.y - 217.0).abs() < 1.0,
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

/// The mono line for Position knobs given by name (pan in percent, spread in degrees);
/// unnamed knobs read 0.
fn line_for(values: &[(&str, f32)]) -> String {
    mono_line(|name| {
        values
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(0.0, |(_, v)| *v)
    })
}

#[test]
fn the_mono_line_reads_the_positions_of_the_pair() {
    let dip = line_for(&[("Spread", 60.0), ("Time", 100.0)]);
    assert!(
        dip.starts_with("Mono: -") && dip.contains(" dB at "),
        "{dip}"
    );
    assert!(dip.ends_with(" Hz") || dip.ends_with(" kHz"), "{dip}");
    for (what, values) in [
        (
            "hard left and right, no Shadow",
            vec![("Spread", 90.0), ("Time", 100.0)],
        ),
        (
            "no Time, full Shadow",
            vec![("Spread", 60.0), ("Shadow", 100.0)],
        ),
        ("nothing", vec![]),
    ] {
        assert_eq!(line_for(&values), "Mono: safe", "{what}");
    }
    let turned = line_for(&[("Position pan", 50.0), ("Spread", 60.0), ("Time", 100.0)]);
    assert_ne!(turned, dip, "Pan moves the pair");
}

#[test]
fn the_mono_line_is_drawn_under_the_position_row_and_only_there() {
    let mut rig = Rig::new();
    for mode in [0, 1] {
        rig.set_mode(mode);
        assert!(
            find_text(&rig.shapes, "Mono: safe").is_none(),
            "mode {mode}"
        );
    }
    rig.set_mode(2);
    let (row, line) = (rig.text("Shadow"), rig.text("Mono: safe"));
    assert!(line.top() > row.bottom());
}

/// `blocks` blocks of noise through a fresh real Stereo Imager set to `values`, as bits.
fn through_the_plugin(values: &[(&str, f32)]) -> Vec<u32> {
    let file =
        crate::plugin_library::bundled_clap("slimphonic_stereo_imager", "stereo_imager.clap");
    let info = crate::clap_host::plugins_in_file(&file)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the committed Stereo Imager");
    let (mut effect, controls) = crate::clap_host::instantiate(&info, SAMPLE_RATE, 480).unwrap();
    for (name, value) in values {
        find(&controls, name).unwrap().value.set(*value);
    }
    let mut seed = 7;
    let mut out = Vec::new();
    for _ in 0..8 {
        let mut block: Vec<f32> = (0..960).map(|_| noise(&mut seed) * 0.4).collect();
        effect.process(&mut block, 2, SAMPLE_RATE);
        out.extend(block.iter().map(|v| v.to_bits()));
    }
    out
}

#[test]
fn each_mode_ignores_every_parameter_the_panel_does_not_show() {
    let fixture = probe_controls();
    for mode in 0..3 {
        // Off the edges and off centre, so a leaking Time, Shadow or pan is heard; Low width
        // below 100 % so a leaking band split is heard in every mode.
        let base = [
            ("Mode", mode as f32),
            ("Balance pan", 30.0),
            ("Position pan", 30.0),
            ("Low width", 50.0),
            ("Pan L", -40.0),
            ("Pan R", 50.0),
        ];
        let reference = through_the_plugin(&base);
        for control in fixture.iter().map(|c| c.name().to_string()) {
            if ALWAYS.contains(&control.as_str()) {
                continue;
            }
            let spec = find(&fixture, &control).unwrap();
            let away = spec.min() + (spec.max() - spec.min()) * 0.7;
            let events = [&base[..], &[(control.as_str(), away)]].concat();
            let heard = through_the_plugin(&events) != reference;
            assert_eq!(
                heard,
                shown(mode).any(|n| n == control),
                "mode {mode}, {control}"
            );
        }
    }
}
