use super::*;
use crate::ui::panel_probe::{find_text, knob_beside, walk};
use crate::ui::widgets::{PANE_MARGIN, PANE_RIGHT_MARGIN, PILL_HEIGHT, WAVEFORM_EDITOR_HEIGHT};

mod resize_tests;

#[test]
fn the_sampler_probe_gets_fixture_controls() {
    let live = probe_handle();
    let panes = Panes {
        handle: &live,
        salt: 7,
        has_sample: false,
        total_secs: 0.0,
        quarters_per_bar: 4.0,
        song_bpm: 120.0,
        file_tempo: None,
        detecting: false,
        sending_to_kit: false,
        detect_clicked: Default::default(),
    };
    let seen = std::cell::RefCell::new(Vec::new());
    let ctx = crate::fonts::context();
    let _ = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            on_floor(ui, &panes, |_, _, p| {
                seen.borrow_mut().push(Arc::as_ptr(p.handle));
            });
        });
    });
    let seen = seen.into_inner();
    assert_eq!(seen.len(), 2, "one measuring run, one real");
    assert_ne!(
        seen[0],
        Arc::as_ptr(&live),
        "the probe is not on the live handle"
    );
    assert_eq!(seen[1], Arc::as_ptr(&live), "the drawing is");
}

/// A Sampler panel in a big window, driven frame by frame.
pub(super) struct Harness {
    ctx: egui::Context,
    pub(super) handle: Arc<InstrumentHandle>,
    pub(super) track: Arc<crate::audio::TrackHandle>,
    cache: WaveformCache,
    picker: SamplePicker,
    time: f64,
    modifiers: egui::Modifiers,
    /// The last Status bar line the panel returned.
    status: Option<String>,
}

impl Harness {
    pub(super) fn new() -> Self {
        Self {
            ctx: crate::fonts::context(),
            handle: probe_handle(),
            track: crate::audio::TrackHandle::new(1),
            cache: WaveformCache::default(),
            picker: |_, _| None,
            time: 0.0,
            modifiers: egui::Modifiers::NONE,
            status: None,
        }
    }

    /// With a synthetic one-second stereo sample "loaded": the handle
    /// names it and the cache holds it, so nothing is decoded.
    pub(super) fn loaded() -> Self {
        let mut h = Self::new();
        let path = PathBuf::from("/nonexistent/a_sample.wav");
        *h.handle.sample_path.lock_ignore_poison() = Some(path.clone());
        h.cache.path = Some(path);
        let samples = (0..96_000)
            .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5)
            .collect();
        h.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
        h.cache.display.visible_secs = 1.0;
        h
    }

    pub(super) fn set(&self, name: &str, value: f32) {
        find_control(&self.handle.controls, name)
            .unwrap()
            .value
            .set(value);
    }

    pub(super) fn get(&self, name: &str) -> f32 {
        find_control(&self.handle.controls, name)
            .unwrap()
            .value
            .get()
    }

    pub(super) fn run(&mut self, events: Vec<egui::Event>) -> (egui::FullOutput, Option<PathBuf>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(2000.0, 1500.0),
            )),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            ..Default::default()
        };
        let mut picked = None;
        let mut status = None;
        let (handle, track, cache, picker) =
            (&self.handle, &self.track, &mut self.cache, self.picker);
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let (_, p) =
                    draw_panel(ui, handle, track, cache, 120.0, Default::default(), picker);
                picked = picked.take().or(p.browse);
                status = p.status;
            });
        });
        self.status = status.or(self.status.take());
        (out, picked)
    }

    /// A tone of `hz` as the loaded sample, with `noise` instead if set.
    fn load_tone(&mut self, hz: f32, noise: bool) {
        let mut seed = 7u32;
        let samples = (0..96_000)
            .map(|i| {
                if noise {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    return (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                }
                ((i / 2) as f32 / 48_000.0 * hz * std::f32::consts::TAU).sin() * 0.5
            })
            .collect();
        self.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
    }

    /// Clicks Detect and runs frames until the status line arrives.
    fn detect(&mut self) -> Option<String> {
        self.status = None;
        let at = self.detect_pos();
        self.click(at);
        for _ in 0..200 {
            if self.status.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.run(Vec::new());
        }
        self.status.clone()
    }

    fn detect_pos(&mut self) -> egui::Pos2 {
        let shapes = self.shapes();
        find_text(&shapes, DETECT_LABEL)
            .expect("Detect pill")
            .center()
    }

    pub(super) fn shapes(&mut self) -> Vec<egui::epaint::ClippedShape> {
        self.run(Vec::new()).0.shapes
    }

    /// A click at `at`: a hover, then the press and the release on
    /// frames of their own (StyleGuide 8). What the frames picked.
    pub(super) fn click(&mut self, at: egui::Pos2) -> Option<PathBuf> {
        let mut picked = self.run(vec![egui::Event::PointerMoved(at)]).1;
        for pressed in [true, false] {
            picked = picked.or(self.run(vec![button(at, pressed)]).1);
        }
        picked
    }

    /// A primary drag from `from` by `delta`, a frame per step.
    fn drag(&mut self, from: egui::Pos2, delta: egui::Vec2) {
        self.run(vec![egui::Event::PointerMoved(from)]);
        self.run(vec![button(from, true)]);
        for step in 1..=4 {
            let at = from + delta * (step as f32 / 4.0);
            self.run(vec![egui::Event::PointerMoved(at)]);
        }
        self.run(vec![button(from + delta, false)]);
    }
}

pub(super) fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(super) fn text(shapes: &[egui::epaint::ClippedShape], t: &str) -> egui::Rect {
    find_text(shapes, t).unwrap_or_else(|| panic!("no text {t:?}"))
}

/// The pane plates (accent-filled, taller than a pill), top row first,
/// each row left to right.
pub(super) fn plates(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    let accent = crate::fonts::context()
        .global_style()
        .visuals
        .selection
        .bg_fill;
    let mut plates = Vec::new();
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.fill == accent && r.rect.height() > 40.0 {
                    plates.push(r.rect);
                }
            }
        });
    }
    plates.sort_by(|a, b| {
        (a.top().round(), a.left())
            .partial_cmp(&(b.top().round(), b.left()))
            .unwrap()
    });
    // Playback's lower row has two panes, the Slicer's three.
    assert!(
        matches!(plates.len(), n if n == TOP_PANES + 2 || n == TOP_PANES + 3),
        "{plates:?}"
    );
    plates
}

/// Panes in the top row; `plates` lists them first.
const TOP_PANES: usize = 5;
/// The plates' indices, top row then the playback row.
const SAMPLE: usize = 0;
const TUNE: usize = 1;
const STRETCH: usize = 2;
const ENVELOPE: usize = 3;
const OUTPUT: usize = 4;
const KEYS: usize = 5;
const LOOP: usize = 6;

/// The colour `label`'s text is drawn in.
fn text_colour(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Color32 {
    let mut colour = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == label {
                    colour = Some(t.override_text_color.unwrap_or(t.fallback_color));
                }
            }
        });
    }
    colour.unwrap_or_else(|| panic!("no text {label:?}"))
}

/// The waveform plot's frame.
pub(super) fn waveform_frame(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
    let mut frame = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                // The widest: the dimmed bands outside the play region
                // are as tall as the frame.
                if r.rect.height() == WAVEFORM_EDITOR_HEIGHT
                    && frame.is_none_or(|f: egui::Rect| r.rect.width() > f.width())
                {
                    frame = Some(r.rect);
                }
            }
        });
    }
    frame.expect("the waveform frame")
}

/// The knob face (the black disc) nearest under `label`.
pub(super) fn knob_under(shapes: &[egui::epaint::ClippedShape], label: egui::Rect) -> egui::Rect {
    let mut best: Option<egui::Rect> = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                let near = |at: egui::Pos2| (at - label.center()).length();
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
    best.expect("a knob under the label")
}

/// The knob widget's rect around its face, at `size`.
fn knob_rect(face: egui::Rect, size: KnobSize) -> egui::Rect {
    egui::Rect::from_center_size(face.center(), egui::Vec2::splat(size.px()))
}

/// The smallest painted rect holding `at` that `keep` accepts.
fn smallest_rect_at(
    shapes: &[egui::epaint::ClippedShape],
    at: egui::Pos2,
    keep: impl Fn(egui::Rect) -> bool,
) -> egui::Rect {
    let mut best: Option<egui::Rect> = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.rect.contains(at)
                    && keep(r.rect)
                    && best.is_none_or(|b| r.rect.area() < b.area())
                {
                    best = Some(r.rect);
                }
            }
        });
    }
    best.unwrap_or_else(|| panic!("no rect at {at:?}"))
}

/// The face of the pill labelled `label`.
fn pill(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Rect {
    smallest_rect_at(shapes, text(shapes, label).center(), |r| {
        r.height() == PILL_HEIGHT
    })
}

/// The floor of `pane`: where a row pushed down onto it ends.
fn floor(pane: egui::Rect) -> f32 {
    pane.bottom() - PANE_MARGIN - PUSH_TO_FLOOR_SLACK
}

#[test]
fn the_headings_read_sample_tune_stretch_envelope_output_then_keys_loop_direction() {
    let shapes = Harness::new().shapes();
    let rows: [&[&str]; 2] = [
        &["SAMPLE", "TUNE", "STRETCH", "ENVELOPE", "OUTPUT"],
        &["KEYS", "LOOP"],
    ];
    for row in rows {
        let rects: Vec<_> = row.iter().map(|t| text(&shapes, t)).collect();
        for pair in rects.windows(2) {
            assert!(pair[0].right() < pair[1].left(), "{row:?}");
        }
        assert!(rects.iter().all(|r| (r.top() - rects[0].top()).abs() < 0.5));
    }
    let wave = waveform_frame(&shapes);
    assert!(text(&shapes, "ENVELOPE").bottom() < wave.top());
    assert!(text(&shapes, "KEYS").top() > wave.bottom());
    assert!(text(&shapes, BROWSE_LABEL).bottom() < text(&shapes, "SAMPLE").top());
}

/// Every control's label (a pill's or a knob's) sits in its own pane and nowhere else:
/// the sample's row Sample | Tune | Stretch | Envelope | Output, the playback row Keys |
#[test]
fn each_pane_holds_exactly_its_controls() {
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    let shapes = h.shapes();
    let plates = plates(&shapes);
    let panes: [(usize, &[&str]); 7] = [
        (SAMPLE, &["Normalize", "Swap L/R", "Remove DC"]),
        (TUNE, &["Step", "Fine"]),
        (STRETCH, &[LENGTH_LABEL, "Keep onsets"]),
        (ENVELOPE, &["Attack", "Hold", "Decay", "Sustain", "Release"]),
        (OUTPUT, &["Delay", "Gain"]),
        (
            KEYS,
            &["Key track", "Root", DETECT_LABEL, "Reverse", "Keep tempo"],
        ),
        (
            LOOP,
            &[
                "Forward",
                "Fwd + release",
                "Ping-Pong",
                GRID_LABEL,
                START_ZERO_LABEL,
                END_ZERO_LABEL,
                "Xfade",
            ],
        ),
    ];
    for (pane, labels) in panes {
        for label in labels {
            let at = text(&shapes, label).center();
            let holders: Vec<_> = (0..plates.len())
                .filter(|i| plates[*i].contains(at))
                .collect();
            assert_eq!(holders, [pane], "{label}");
        }
    }
}

/// Each row's panes are one height, and both rows start and end where
/// the waveform does, with or without a sample and whatever the
/// toggles say.
#[test]
fn each_rows_panes_are_one_height_and_the_rows_end_level_with_the_display() {
    for loaded in [false, true] {
        for (envelope, loop_mode, tracking, stretch) in [(1.0, 0.0, 1.0, 0.0), (0.0, 1.0, 0.0, 1.0)]
        {
            let mut h = if loaded {
                Harness::loaded()
            } else {
                Harness::new()
            };
            h.set("Envelope", envelope);
            h.set("Loop Mode", loop_mode);
            h.set("Keyboard Tracking", tracking);
            h.set("Stretch", stretch);
            let shapes = h.shapes();
            let plates = plates(&shapes);
            let wave = waveform_frame(&shapes);
            for row in [&plates[..TOP_PANES], &plates[TOP_PANES..]] {
                for pane in row {
                    assert!((pane.height() - row[0].height()).abs() < 0.5, "{row:?}");
                    assert!((pane.top() - row[0].top()).abs() < 0.5, "{row:?}");
                }
                assert!(
                    (row[0].left() - wave.left()).abs() < 0.5,
                    "{row:?} {wave:?}"
                );
                let last = row[row.len() - 1];
                assert!(
                    (last.right() - wave.right()).abs() < 0.5,
                    "{row:?} {wave:?}"
                );
            }
            assert!(plates[0].bottom() < wave.top() && wave.bottom() < plates[KEYS].top());
        }
    }
}

/// A point inside the Envelope heading's power switch: at the pane's
/// inner right edge, level with the title.
fn envelope_switch_point(shapes: &[egui::epaint::ClippedShape]) -> egui::Pos2 {
    egui::pos2(
        plates(shapes)[ENVELOPE].right() - PANE_RIGHT_MARGIN - 2.0,
        text(shapes, "ENVELOPE").center().y,
    )
}

#[test]
fn the_envelope_switch_sits_at_the_right_of_its_heading() {
    let mut h = Harness::new();
    let shapes = h.shapes();
    let hit = envelope_switch_point(&shapes);
    // Inside the right edge toggles; well left of the switch does not.
    h.click(egui::pos2(hit.x - 30.0, hit.y));
    assert_eq!(
        h.get("Envelope"),
        1.0,
        "left of the switch is not the switch"
    );
    h.click(hit);
    assert_eq!(h.get("Envelope"), 0.0);
    h.click(egui::pos2(plates(&shapes)[ENVELOPE].right() + 3.0, hit.y));
    assert_eq!(
        h.get("Envelope"),
        0.0,
        "right of the plate is not the switch"
    );
}

#[test]
fn the_output_pane_holds_only_delay_and_gain() {
    let shapes = Harness::new().shapes();
    for t in ["None", "Cubic", "Sinc", "On"] {
        assert!(find_text(&shapes, t).is_none(), "{t}");
    }
    let output = plates(&shapes)[OUTPUT];
    let mut faces = 0;
    for s in &shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill == egui::Color32::BLACK && output.contains(c.center) {
                    faces += 1;
                }
            }
        });
    }
    assert_eq!(faces, 2, "Delay and Gain");
    assert!(output.contains(text(&shapes, "Gain").center()));
}

#[test]
fn the_sample_toggles_stack_in_one_column() {
    let shapes = Harness::new().shapes();
    let rects = ["Normalize", "Swap L/R", "Remove DC"].map(|t| text(&shapes, t));
    for pair in rects.windows(2) {
        assert!(
            (pair[0].center().x - pair[1].center().x).abs() < 0.5,
            "{rects:?}"
        );
        assert!(pair[0].bottom() < pair[1].top(), "{rects:?}");
    }
}

/// Loop's columns, left to right: the modes Forward, Fwd + release and Ping-Pong stacked
/// at one width; past a gap Grid, Start→0 and End→0 stacked at one width; Xfade right of
/// them. There is no Off pill: the heading's switch is the off.
#[test]
fn the_loop_pane_stacks_its_modes_then_its_buttons_with_xfade_right_of_them() {
    let shapes = Harness::new().shapes();
    let pane = plates(&shapes)[LOOP];
    assert!(find_text(&shapes, "Off").is_none(), "no Off pill");
    let modes = ["Forward", "Fwd + release", "Ping-Pong"].map(|t| pill(&shapes, t));
    let buttons = [GRID_LABEL, START_ZERO_LABEL, END_ZERO_LABEL].map(|t| pill(&shapes, t));
    for column in [&buttons[..], &modes[..]] {
        for pair in column.windows(2) {
            assert!((pair[0].left() - pair[1].left()).abs() < 0.5, "{column:?}");
            assert!(
                (pair[0].width() - pair[1].width()).abs() < 0.5,
                "{column:?}"
            );
            assert!(pair[0].bottom() < pair[1].top(), "{column:?}");
        }
        assert!(column.iter().all(|r| pane.contains_rect(*r)), "{column:?}");
    }
    assert!(
        (buttons[0].top() - modes[0].top()).abs() < 0.5,
        "both start under the title"
    );
    assert!(
        buttons[0].left() - modes[0].right() >= COLUMN_GAP,
        "{modes:?} {buttons:?}"
    );
    let xfade = knob_under(&shapes, text(&shapes, "Xfade"));
    assert!(
        text(&shapes, "Xfade").left() > buttons[0].right(),
        "{xfade:?}"
    );
    assert!(pane.contains(xfade.center()));
    let label = text(&shapes, "Xfade");
    assert!(
        (buttons[0].top() - label.top()).abs() < 0.5,
        "the label level with the first pill row: {label:?} {buttons:?}"
    );
}

/// The Loop heading's switch, at the pane's inner right edge in the heading row.
fn loop_switch_pos(h: &mut Harness) -> egui::Pos2 {
    let shapes = h.shapes();
    egui::pos2(
        plates(&shapes)[LOOP].right() - PANE_RIGHT_MARGIN - 2.0,
        text(&shapes, "LOOP").center().y,
    )
}

/// The switch turns the loop off and back on in the mode last used, Forward at first; a
/// mode chosen with the loop on is the one remembered.
#[test]
fn the_loop_switch_toggles_between_off_and_the_remembered_mode() {
    let mut h = Harness::loaded();
    let at = loop_switch_pos(&mut h);
    h.click(at);
    assert_eq!(h.get("Loop Mode"), LOOP_FORWARD, "Forward at first");
    click_text(&mut h, "Ping-Pong");
    assert_eq!(h.get("Loop Mode"), 2.0);
    h.click(at);
    assert_eq!(h.get("Loop Mode"), LOOP_OFF);
    h.click(at);
    assert_eq!(h.get("Loop Mode"), 2.0, "Ping-Pong again");
    click_text(&mut h, "Fwd + release");
    h.click(at);
    h.click(at);
    assert_eq!(h.get("Loop Mode"), 3.0);
}

/// With the loop off the whole pane but its switch is inactive: a mode pill does nothing.
#[test]
fn with_loop_off_the_mode_pills_are_inert() {
    let mut h = Harness::loaded();
    click_text(&mut h, "Forward");
    assert_eq!(h.get("Loop Mode"), LOOP_OFF);
    let off = text_colour(&h.shapes(), "Forward");
    h.set("Loop Mode", LOOP_FORWARD);
    assert_ne!(text_colour(&h.shapes(), "Forward"), off, "greyed while off");
}

/// A click on each mode pill sets Loop Mode to that mode's value.
#[test]
fn each_loop_mode_pill_sets_its_mode() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", LOOP_FORWARD);
    for pill in loop_mode_pills().iter().rev() {
        click_text(&mut h, pill.label);
        assert_eq!(h.get("Loop Mode"), pill.value as f32, "{}", pill.label);
    }
}

/// With Loop Off, Grid and Start→0 do nothing; with a loop they work.
#[test]
fn with_loop_off_grid_and_the_zero_buttons_are_inert() {
    for (mode, live) in [(0.0, false), (1.0, true)] {
        let mut h = Harness::loaded();
        h.set("Loop Mode", mode);
        h.set("Loop Start", 0.3);
        click_text(&mut h, GRID_LABEL);
        assert_eq!(h.cache.snap_to_grid, live, "Grid, mode {mode}");
        click_text(&mut h, START_ZERO_LABEL);
        assert_eq!(
            h.get("Loop Start") != 0.3,
            live,
            "Start to zero, mode {mode}"
        );
    }
}

/// The top row is as tall as its tallest content, the Stretch pane's five lines: no
/// selector row over a knob row anywhere.
#[test]
fn the_top_row_is_no_taller_than_the_stretch_pane_needs() {
    let shapes = Harness::new().shapes();
    let plates = plates(&shapes);
    assert!(
        find_text(&shapes, "On").is_none(),
        "no pill row in the top row"
    );
    let env = plates[ENVELOPE];
    assert!(env.height() < 160.0, "{env:?}");
}

/// Gain is Output's rightmost knob, and a big one.
#[test]
fn gain_is_the_rightmost_and_biggest_knob_of_output() {
    let shapes = Harness::new().shapes();
    let output = plates(&shapes)[OUTPUT];
    let gain = knob_under(&shapes, text(&shapes, "Gain"));
    assert!(output.contains(gain.center()));
    let mut faces = Vec::new();
    for s in &shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill == egui::Color32::BLACK && output.contains(c.center) {
                    faces.push(c.center.x);
                }
            }
        });
    }
    assert!(
        faces.iter().all(|x| *x <= gain.center().x + 0.5),
        "{faces:?}"
    );
    let step = knob_beside(&shapes, text(&shapes, "Step")).expect("the Step knob");
    assert!(gain.width() > step.width(), "{gain:?} vs {step:?}");
    // At the pane's right edge: it is stretched or not, Gain ends there.
    let gap = output.right() - PANE_RIGHT_MARGIN - knob_rect(gain, KnobSize::L).right();
    assert!((0.0..=12.0).contains(&gap), "{gap}");
}

#[test]
fn every_pill_is_borderless() {
    let handle = probe_handle();
    let track = crate::audio::TrackHandle::new(1);
    let mut cache = WaveformCache::default();
    // Browse, 3 sample, Playback, Slicer, then Key track, Detect, 3 loop modes, Grid,
    // Start→0, End→0, Reverse, Keys keep tempo; or the 4 methods, One-shot, Gate, Mono, Poly, Play through,
    // White keys only (the power switches are not pills, the Stretch pane's are inactive).
    for (mode, pills) in [(0.0, 16), (1.0, 16)] {
        find_control(&handle.controls, "Mode")
            .unwrap()
            .value
            .set(mode);
        crate::ui::panel_probe::assert_pills_are_borderless(pills, |ui| {
            draw_panel(
                ui,
                &handle,
                &track,
                &mut cache,
                120.0,
                Default::default(),
                |_, _| None,
            );
        });
    }
}

/// The top row's big knobs and Fine share one floor.
#[test]
fn the_knobs_sit_on_their_panes_floors() {
    let shapes = Harness::new().shapes();
    let bottom = |label: &str, size: KnobSize| {
        knob_rect(knob_under(&shapes, text(&shapes, label)), size).bottom()
    };
    let hold = bottom("Hold", KnobSize::L);
    for (label, size) in [("Gain", KnobSize::L), ("Delay", KnobSize::L)] {
        assert!((bottom(label, size) - hold).abs() <= 0.5, "{label} vs Hold");
    }
    let plates = plates(&shapes);
    assert!(
        (hold - floor(plates[ENVELOPE])).abs() <= 0.5,
        "{hold} vs {plates:?}"
    );
    let fine = knob_beside(&shapes, text(&shapes, "Fine")).expect("the Fine knob");
    let fine = knob_rect(fine, KnobSize::S).bottom();
    assert!((fine - hold).abs() <= 0.5, "Fine {fine} vs Hold {hold}");
}

/// Where a marker at whole-sample fraction `frac` is grabbed: just
/// right of its line, low in the plot.
fn marker_at(shapes: &[egui::epaint::ClippedShape], frac: f32) -> egui::Pos2 {
    marker_at_height(shapes, frac, 0.25)
}

/// `marker_at` at `height` of the plot: play markers grab in the upper
/// half, loop markers in the lower.
pub(super) fn marker_at_height(
    shapes: &[egui::epaint::ClippedShape],
    frac: f32,
    height: f32,
) -> egui::Pos2 {
    let wave = waveform_frame(shapes);
    egui::pos2(
        wave.left() + frac * wave.width() + 3.0,
        wave.top() + height * wave.height(),
    )
}

/// With Loop Off, Xfade and the loop markers are inert; with a loop
/// mode on, both move. The play markers are live either way.
#[test]
fn with_loop_off_xfade_and_the_markers_are_inert() {
    for (mode, live) in [(0.0, false), (1.0, true)] {
        let mut h = Harness::loaded();
        h.set("Loop Mode", mode);
        h.set("Loop Start", 0.5);
        let shapes = h.shapes();
        let xfade = knob_under(&shapes, text(&shapes, "Xfade")).center();
        h.drag(xfade, egui::vec2(0.0, -40.0));
        assert_eq!(h.get("Loop Crossfade") != 0.0, live, "Xfade, mode {mode}");
        let marker = marker_at_height(&shapes, 0.5, 0.75);
        h.drag(marker, egui::vec2(60.0, 0.0));
        assert_eq!(h.get("Loop Start") != 0.5, live, "marker, mode {mode}");
        h.drag(marker_at(&shapes, 0.0), egui::vec2(30.0, 0.0));
        assert!(h.get("Play Start") > 0.0, "play marker, mode {mode}");
    }
}

#[test]
fn the_play_markers_draw_and_drag() {
    let mut h = Harness::loaded();
    let shapes = h.shapes();
    let plot = waveform_frame(&shapes);
    let color = theme::palette().play_marker;
    let drawn = |shapes: &[egui::epaint::ClippedShape]| {
        let mut n = 0;
        for s in shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::LineSegment { stroke, .. } = shape {
                    n += (stroke.color == color) as usize;
                }
            });
        }
        n
    };
    assert_eq!(drawn(&shapes), 2);
    h.drag(marker_at(&shapes, 0.0), egui::vec2(60.0, 0.0));
    let start = h.get("Play Start");
    assert!(start > 0.05 && start < 0.2, "{start} of {}", plot.width());
    h.drag(
        marker_at(&shapes, 1.0) - egui::vec2(8.0, 0.0),
        egui::vec2(-60.0, 0.0),
    );
    assert!(h.get("Play End") < 0.95);
}

/// The grid snap lands on beats: 120 bpm is a beat every 0.5 s.
fn grid_on(h: &mut Harness) {
    // The Grid pill is live only with a loop on.
    h.set("Loop Mode", 1.0);
    let shapes = h.shapes();
    h.click(text(&shapes, GRID_LABEL).center());
    assert!(h.cache.snap_to_grid);
}

#[test]
fn dragging_play_start_with_grid_on_lands_on_a_beat() {
    let mut h = Harness::loaded();
    grid_on(&mut h);
    let shapes = h.shapes();
    let plot = waveform_frame(&shapes);
    h.drag(marker_at(&shapes, 0.0), egui::vec2(plot.width() * 0.6, 0.0));
    let start = h.get("Play Start");
    assert!(start > 0.0, "{start}");
    assert!(
        (start / 0.5 - (start / 0.5).round()).abs() < 1e-4,
        "{start}"
    );
}

#[test]
fn dragging_with_the_precision_modifier_is_free() {
    let mut h = Harness::loaded();
    grid_on(&mut h);
    // Every modifier at once, whichever one the scheme calls precision.
    h.modifiers = egui::Modifiers {
        alt: true,
        ctrl: true,
        shift: true,
        mac_cmd: false,
        command: true,
    };
    let shapes = h.shapes();
    h.drag(marker_at(&shapes, 0.0), egui::vec2(77.0, 0.0));
    let start = h.get("Play Start");
    assert!(start > 0.0, "{start}");
    assert!(
        (start / 0.5 - (start / 0.5).round()).abs() > 1e-3,
        "{start}"
    );
}

/// Under every preset a marker drag is freed from the snap by the scheme's snap-bypass key
/// (`Controls::snap`, as the piano roll and the lanes) and by no other key.
#[test]
fn the_snap_bypass_key_of_every_scheme_frees_a_marker_drag_and_no_other_key_does() {
    for (preset, scheme, key, mods, frees) in crate::controls::snap_bypass_cases() {
        crate::controls::with_scheme(scheme, || {
            let mut h = Harness::loaded();
            grid_on(&mut h);
            h.modifiers = mods;
            let shapes = h.shapes();
            h.drag(marker_at(&shapes, 0.0), egui::vec2(77.0, 0.0));
            let start = h.get("Play Start");
            let on_beat = (start / 0.5 - (start / 0.5).round()).abs() < 1e-4;
            assert_eq!(!on_beat, frees, "{preset:?} {key:?}: {start}");
        });
    }
}

#[test]
fn dragging_play_end_into_the_loop_pushes_loop_end_along() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", 1.0);
    h.set("Loop Start", 0.2);
    h.set("Loop End", 0.8);
    h.set("Play End", 0.9);
    let shapes = h.shapes();
    h.drag(
        marker_at(&shapes, 0.9) - egui::vec2(8.0, 0.0),
        egui::vec2(-150.0, 0.0),
    );
    let (play_end, loop_end) = (h.get("Play End"), h.get("Loop End"));
    assert!(play_end < 0.8, "{play_end}");
    assert!(
        loop_end <= play_end && loop_end < 0.8,
        "{loop_end} {play_end}"
    );
}

#[test]
fn with_coincident_markers_the_lower_half_grabs_the_loop_marker() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", 1.0);
    let shapes = h.shapes();
    h.drag(marker_at_height(&shapes, 0.0, 0.75), egui::vec2(60.0, 0.0));
    assert!(h.get("Loop Start") > 0.0);
    assert_eq!(h.get("Play Start"), 0.0);
}

#[test]
fn with_coincident_markers_the_upper_half_grabs_the_play_marker() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", 1.0);
    let shapes = h.shapes();
    h.drag(marker_at_height(&shapes, 0.0, 0.25), egui::vec2(60.0, 0.0));
    assert!(h.get("Play Start") > 0.0);
    // The play marker pushed the loop start along; it did not grab it.
    assert_eq!(h.get("Loop Start"), h.get("Play Start"));
}

#[test]
fn a_loop_marker_stops_at_play_start() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", 1.0);
    h.set("Play Start", 0.3);
    h.set("Loop Start", 0.5);
    let shapes = h.shapes();
    h.drag(
        marker_at_height(&shapes, 0.5, 0.75),
        egui::vec2(-300.0, 0.0),
    );
    assert!(h.get("Loop Start") >= 0.3, "{}", h.get("Loop Start"));
    assert_eq!(h.get("Play Start"), 0.3);
}

#[test]
fn dragging_the_loop_body_keeps_its_length() {
    let mut h = Harness::loaded();
    h.set("Loop Mode", 1.0);
    h.set("Loop Start", 0.2);
    h.set("Loop End", 0.5);
    let shapes = h.shapes();
    let plot = waveform_frame(&shapes);
    let at = egui::pos2(plot.left() + 0.35 * plot.width(), plot.center().y);
    h.drag(at, egui::vec2(plot.width() * 0.2, 0.0));
    let (ls, le) = (h.get("Loop Start"), h.get("Loop End"));
    assert!(ls > 0.3, "{ls}");
    assert!((le - ls - 0.3).abs() < 1e-3, "{ls} {le}");
    h.drag(
        at + egui::vec2(plot.width() * 0.2, 0.0),
        egui::vec2(plot.width(), 0.0),
    );
    assert!(h.get("Loop End") <= 1.0);
    assert!((h.get("Loop End") - h.get("Loop Start") - 0.3).abs() < 1e-3);
}

#[test]
fn switching_loop_on_takes_the_play_region() {
    let mut h = Harness::loaded();
    h.set("Play Start", 0.25);
    h.set("Play End", 0.75);
    let at = loop_switch_pos(&mut h);
    h.click(at);
    assert_eq!(h.get("Loop Mode"), 1.0);
    assert_eq!((h.get("Loop Start"), h.get("Loop End")), (0.25, 0.75));
    // A loop the user already shaped is left alone when switching on again.
    h.set("Loop Mode", 0.0);
    h.set("Loop Start", 0.4);
    h.click(at);
    assert_eq!(h.get("Loop Start"), 0.4);
}

#[test]
fn marker_snap_tries_free_then_onset_then_grid_then_zero_crossing() {
    // A square-ish signal: positive for 100 frames, negative for 100.
    let samples: Vec<f32> = (0..1000)
        .map(|i| if (i / 100) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let asset = sample_asset::SampleAsset::new(1, 1000, samples);
    let onsets = [0.3];
    let all = SnapSources {
        onsets: &onsets,
        onset_radius_frac: 0.01,
        grid: Some((1.0, 120.0)),
        zero: Some(&asset),
    };
    assert_eq!(marker_snap(0.2995, &all, true), 0.2995, "free");
    assert_eq!(marker_snap(0.305, &all, false), 0.3, "onset wins over grid");
    assert_eq!(marker_snap(0.46, &all, false), 0.5, "grid wins over zero");
    let no_grid = SnapSources { grid: None, ..all };
    let snapped = marker_snap(0.46, &no_grid, false);
    assert!((snapped - 0.4).abs() < 0.011 || (snapped - 0.5).abs() < 0.011);
    assert_ne!(snapped, 0.46, "zero crossing");
    let bare = SnapSources {
        onsets: &[],
        onset_radius_frac: 0.0,
        grid: None,
        zero: None,
    };
    assert_eq!(marker_snap(0.46, &bare, false), 0.46);
}

/// With Envelope off the cluster (Hold, a plain knob of it) is inert
/// while On stays live.
#[test]
fn with_envelope_off_the_cluster_is_inert_and_on_stays_live() {
    let mut h = Harness::new();
    h.set("Envelope", 0.0);
    let shapes = h.shapes();
    let hold = knob_under(&shapes, text(&shapes, "Hold")).center();
    h.drag(hold, egui::vec2(0.0, -40.0));
    assert_eq!(h.get("Hold"), 0.0, "inert");
    h.click(envelope_switch_point(&shapes));
    assert_eq!(h.get("Envelope"), 1.0, "the switch turned it back on");
    h.drag(hold, egui::vec2(0.0, -40.0));
    assert_ne!(h.get("Hold"), 0.0, "live again");
}

/// The Envelope pane shows no Lin | Exp pills (the curve, Lin by default, is on the
/// Generic tab); the Delay knob, which drags like Hold, sits in the Output pane beside Gain.
#[test]
fn the_envelope_has_no_curve_pills_and_the_delay_knob_is_in_output_beside_gain() {
    let mut h = Harness::new();
    let shapes = h.shapes();
    for t in ["Lin", "Exp"] {
        assert!(find_text(&shapes, t).is_none(), "{t}");
    }
    assert_eq!(h.get("Envelope Curve"), 0.0, "Lin by default");
    let delay = text(&shapes, "Delay");
    let plates = plates(&shapes);
    assert!(plates[OUTPUT].contains(delay.center()), "in Output");
    assert!(
        !plates[ENVELOPE].contains(delay.center()),
        "not in Envelope"
    );
    assert!(delay.right() < text(&shapes, "Gain").left(), "left of Gain");
    assert!(delay.left() > plates[OUTPUT].left());
    let knob = knob_under(&shapes, delay).center();
    h.drag(knob, egui::vec2(0.0, -40.0));
    let moved = h.get("Start Delay");
    assert!(moved > 0.0 && moved < 1_000.0, "{moved}");
}

/// Start Delay applies whether the envelope is on or off: with the switch off the
/// cluster is inert and drawn inactive while Delay drags and is drawn as Gain is.
#[test]
fn with_envelope_off_delay_stays_live_and_active() {
    let mut h = Harness::new();
    let active = text_colour(&h.shapes(), "Hold");
    h.set("Envelope", 0.0);
    let shapes = h.shapes();
    let inactive = text_colour(&shapes, "Hold");
    assert_ne!(inactive, active, "the cluster greys");
    assert_eq!(text_colour(&shapes, "Delay"), active, "Delay does not");
    assert_eq!(text_colour(&shapes, "Gain"), active);
    let hold = knob_under(&shapes, text(&shapes, "Hold")).center();
    h.drag(hold, egui::vec2(0.0, -40.0));
    assert_eq!(h.get("Hold"), 0.0, "inert");
    let delay = knob_under(&shapes, text(&shapes, "Delay")).center();
    h.drag(delay, egui::vec2(0.0, -40.0));
    assert!(h.get("Start Delay") > 0.0, "live");
    assert_eq!(h.get("Envelope"), 0.0);
}

/// A fresh bundled Sampler's envelope falls linearly: its Envelope Curve reads Lin.
#[test]
fn a_fresh_bundled_sampler_falls_linearly() {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == "Slim Sampler")
    else {
        eprintln!("skipping: Slim Sampler not found by scan_plugins");
        return;
    };
    let (_effect, controls) =
        crate::clap_host::instantiate(&info, 48_000, 512).expect("hosting the Sampler");
    let curve = find_control(&controls, "Envelope Curve").expect("the Envelope Curve");
    assert_eq!(curve.value.get(), 0.0);
}

/// With Key track off Root is inert (the plugin ignores it then).
#[test]
fn with_key_track_off_root_is_inert() {
    for (tracking, live) in [(0.0, false), (1.0, true)] {
        let mut h = Harness::new();
        h.set("Keyboard Tracking", tracking);
        let shapes = h.shapes();
        h.drag(c4_readout_and_strip(&shapes).0, egui::vec2(40.0, 0.0));
        assert_eq!(h.get("Root Key") != 60.0, live, "tracking {tracking}");
    }
}

/// The Keys pane's Root readout and the strip's C4 label (the root,
/// drawn lower), in that order.
fn c4_readout_and_strip(shapes: &[egui::epaint::ClippedShape]) -> (egui::Pos2, egui::Pos2) {
    let mut found = Vec::new();
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == "C4" {
                    found.push(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                }
            }
        });
    }
    assert_eq!(found.len(), 2, "the readout and the strip: {found:?}");
    found.sort_by(|a, b| a.y.total_cmp(&b.y));
    (found[0], found[1])
}

#[test]
fn right_clicking_a_strip_key_sets_root() {
    let mut h = Harness::new();
    let shapes = h.shapes();
    let (_, c4) = c4_readout_and_strip(&shapes);
    let white_w = waveform_frame(&shapes).width() / 43.0;
    // Four white keys up from C4 is G4 (MIDI 67).
    let g4 = c4 + egui::vec2(4.0 * white_w, 0.0);
    h.run(vec![egui::Event::PointerMoved(g4)]);
    for pressed in [true, false] {
        h.run(vec![egui::Event::PointerButton {
            pos: g4,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    assert_eq!(h.get("Root Key"), 67.0);
    // A left click plays, it does not move the root.
    h.click(c4);
    assert_eq!(h.get("Root Key"), 67.0);
}

/// Keys' left column stacks Key track, Root and Detect on one left edge under the title, the
/// two pills as wide as the Root row or wider.
#[test]
fn the_keys_pane_stacks_key_track_root_and_detect_as_wide_as_the_root_row() {
    let shapes = Harness::new().shapes();
    let pane = plates(&shapes)[KEYS];
    let (key_track, detect) = (pill(&shapes, "Key track"), pill(&shapes, DETECT_LABEL));
    let root_label = text(&shapes, "Root");
    let readout = c4_readout_and_strip(&shapes).0;
    let root_box = smallest_rect_at(&shapes, readout, |r| r.height() < 40.0);
    let root_w = root_box.right() - root_label.left();
    for pill in [key_track, detect] {
        assert!(
            (pill.left() - root_label.left()).abs() < 0.5,
            "{pill:?} {root_label:?}"
        );
        assert!(pill.width() > root_w - 0.5, "{pill:?} vs Root row {root_w}");
        assert!(pane.contains_rect(pill));
    }
    assert!(key_track.bottom() < root_box.top() && root_box.bottom() < detect.top());
    assert!((root_label.center().y - root_box.center().y).abs() < 0.5);
    let modes_top = pill(&shapes, "Forward").top();
    assert!(
        (key_track.top() - modes_top).abs() < 0.5,
        "under the title, as Loop's columns"
    );
}

/// Keys' right column holds Keep tempo over Reverse, right of Key track with its top level, all
/// four pills one width, and no Direction pane is drawn.
#[test]
fn the_keys_panes_right_column_holds_keep_tempo_over_reverse_level_with_key_track() {
    let shapes = Harness::new().shapes();
    let pane = plates(&shapes)[KEYS];
    let [key_track, detect, keep, reverse] =
        ["Key track", DETECT_LABEL, "Keep tempo", "Reverse"].map(|t| pill(&shapes, t));
    assert!(pane.contains_rect(reverse) && pane.contains_rect(keep));
    assert!(keep.left() > key_track.right() && (keep.top() - key_track.top()).abs() < 0.5);
    assert!(keep.bottom() < reverse.top() && (reverse.left() - keep.left()).abs() < 0.5);
    for pill in [detect, keep, reverse] {
        assert!((pill.width() - key_track.width()).abs() < 0.5, "{pill:?}");
    }
    let drawn = |wanted: &str| {
        let mut found = false;
        for s in &shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    found |= t.galley.text().eq_ignore_ascii_case(wanted);
                }
            });
        }
        found
    };
    assert!(!drawn("Direction"));
    assert_eq!(plates(&shapes).len(), TOP_PANES + 2, "Keys and Loop only");
}

/// Tune holds Step (the Coarse Tune) over Fine, label-left rows of the small knob, each
/// centred on its line, Fine on the pane's floor.
#[test]
fn the_tune_pane_holds_step_over_fine_on_its_floor() {
    let shapes = Harness::new().shapes();
    let pane = plates(&shapes)[TUNE];
    let (step, fine) = (text(&shapes, "Step"), text(&shapes, "Fine"));
    let step_knob = knob_beside(&shapes, step).expect("the Step knob");
    let fine_knob = knob_beside(&shapes, fine).expect("the Fine knob");
    for (label, knob) in [(step, step_knob), (fine, fine_knob)] {
        assert!(
            (label.center().y - knob.center().y).abs() < 0.5,
            "{label:?} {knob:?}"
        );
        assert!(pane.contains(knob.center()) && pane.contains(label.center()));
    }
    assert!((step.left() - fine.left()).abs() < 0.5);
    assert!((step_knob.center().x - fine_knob.center().x).abs() < 0.5);
    let xfade = knob_under(&shapes, text(&shapes, "Xfade"));
    assert!(
        step_knob.width() < xfade.width(),
        "the small knob: {step_knob:?}"
    );
    assert!(step_knob.bottom() < fine_knob.top());
    let fine_bottom = knob_rect(fine_knob, KnobSize::S).bottom();
    assert!(
        (fine_bottom - floor(pane)).abs() <= 0.5,
        "{fine_bottom} vs {pane:?}"
    );
    assert!(find_text(&shapes, "Coarse").is_none());
}

/// A click on "Browse for Sample" opens the dialog, and the file
/// picked in it comes back as the load action (no real dialog here:
/// the picker is a stub).
#[test]
fn browse_for_sample_returns_the_picked_file_as_a_load_action() {
    let mut h = Harness::new();
    h.picker = |_, _| Some(PathBuf::from("/samples/kick.wav"));
    let shapes = h.shapes();
    assert_eq!(h.run(Vec::new()).1, None, "nothing until clicked");
    let mut picked = h.click(text(&shapes, BROWSE_LABEL).center());
    picked = picked.or(h.run(Vec::new()).1);
    assert_eq!(picked, Some(PathBuf::from("/samples/kick.wav")));
    assert_eq!(h.run(Vec::new()).1, None, "the dialog closed on the pick");
}

/// `measure_panel_size` is the drawn panel's size, which no toggle or
/// sample changes.
/// A loaded sample of `secs`, the Sample Tempo at `bpm`, Stretch on (off, the pane is
/// inactive): the Bars field's rig.
fn bars_rig(secs: f32, bpm: f32) -> Harness {
    let mut h = Harness::loaded();
    let frames = (48_000.0 * secs) as usize;
    let samples = (0..frames * 2)
        .map(|i| (i as f32 * 0.01).sin() * 0.5)
        .collect();
    h.cache.asset = Some(sample_asset::SampleAsset::new(2, 48_000, samples));
    h.set("Sample Tempo", bpm);
    h.set("Stretch", 1.0);
    h
}

/// The Length knob's face.
fn length_knob_pos(h: &mut Harness) -> egui::Pos2 {
    let shapes = h.shapes();
    knob_beside(&shapes, text(&shapes, LENGTH_LABEL))
        .expect("the Length knob")
        .center()
}

fn bars_now(h: &Harness, secs: f32) -> f64 {
    sample_bars(secs, h.get("Sample Tempo"), 4.0).unwrap()
}

/// A knob drag by `dy` pixels (up is positive), one frame per step, through the undo scope.
fn drag_length(h: &mut Harness, dy: f32) -> crate::param_undo::ParamUndo {
    use crate::param_undo::{GestureInput, ParamUndo};
    let controls = h.handle.controls.clone();
    let mut undo = ParamUndo::default();
    undo.bind(&controls);
    let from = length_knob_pos(h);
    let mut frames = vec![
        (vec![egui::Event::PointerMoved(from)], false),
        (vec![button(from, true)], true),
    ];
    for step in 1..=4 {
        let at = from - egui::vec2(0.0, dy * step as f32 / 4.0);
        frames.push((vec![egui::Event::PointerMoved(at)], true));
    }
    frames.push((vec![button(from - egui::vec2(0.0, dy), false)], false));
    frames.push((Vec::new(), false));
    for (events, pointer_down) in frames {
        let now = h.time;
        undo.frame(
            &controls,
            GestureInput {
                pointer_down,
                now,
                ..Default::default()
            },
            || {
                h.run(events);
            },
        );
    }
    undo
}

#[test]
fn a_drag_on_length_lands_on_a_ladder_value_as_one_undo_step() {
    // Four seconds of 4/4 at 118.2 BPM is 1.97 bars.
    let mut h = bars_rig(4.0, 118.2);
    assert!((bars_now(&h, 4.0) - 1.97).abs() < 1e-4);
    let mut undo = drag_length(&mut h, 30.0);
    let bars = bars_now(&h, 4.0);
    assert!(
        LENGTH_LADDER.iter().any(|step| (step - bars).abs() < 1e-4),
        "{bars} is a ladder step"
    );
    assert!((bars - 1.97).abs() > 0.01, "the knob moved it");
    assert_eq!(undo.pushed(), 1);
    let controls = h.handle.controls.clone();
    assert!(undo.undo(&controls, None));
    assert!((h.get("Sample Tempo") - 118.2).abs() < 1e-3);
}

#[test]
fn with_the_precision_key_held_a_drag_on_length_lands_on_a_whole_beat() {
    let mut h = bars_rig(4.0, 118.2);
    h.modifiers = egui::Modifiers::SHIFT;
    drag_length(&mut h, 60.0);
    let beats = bars_now(&h, 4.0) * 4.0;
    assert!((beats - beats.round()).abs() < 1e-4, "{beats} beats");
    assert!((bars_now(&h, 4.0) - 1.97).abs() > 0.01, "the knob moved it");
}

#[test]
fn snapping_keeps_to_the_tempo_range() {
    // One second: 40 BPM is 0.17 bars, 300 BPM 1.25 bars.
    let range = (40.0 / 240.0, 300.0 / 240.0);
    assert_eq!(
        snap_length(2.0, range, 4.0, false),
        1.0,
        "the longest step that fits"
    );
    assert_eq!(snap_length(0.01, range, 4.0, false), 0.25, "the shortest");
    assert_eq!(snap_length(0.8, range, 4.0, false), 0.75);
    assert_eq!(snap_length(0.9, range, 4.0, false), 1.0);
    assert_eq!(
        snap_length(0.9, range, 4.0, true),
        1.0,
        "whole beats: 3.6 of 4 beats"
    );
    assert_eq!(
        snap_length(9.0, range, 4.0, true),
        1.25,
        "five beats is the last"
    );
    assert!(
        (snap_length(0.01, range, 4.0, true) - 0.25).abs() < 1e-9,
        "one beat"
    );
}

#[test]
fn a_drag_on_length_stops_at_the_last_step_the_tempo_range_allows() {
    // One second at 280 BPM is 1.17 bars; 300 BPM (1.25 bars) is the range's end, and the
    // ladder's last step under it is one bar: 240 BPM.
    let mut h = bars_rig(1.0, 280.0);
    drag_length(&mut h, 60.0);
    assert!(
        (h.get("Sample Tempo") - 240.0).abs() < 1e-3,
        "{}",
        h.get("Sample Tempo")
    );
    // And down: 40 BPM is 0.17 bars, the ladder's first step above it is a quarter.
    let mut h = bars_rig(1.0, 60.0);
    drag_length(&mut h, -120.0);
    assert!(
        (h.get("Sample Tempo") - 60.0).abs() < 1e-3,
        "{}",
        h.get("Sample Tempo")
    );
}

#[test]
fn double_clicking_length_puts_back_the_load_tempo_acid_first() {
    use crate::app_samples::wav_meta_tests::wav_with_acid;
    let acid = wav_with_acid("length_acid", 2.4, Some(90.0));
    let plain = wav_with_acid("length_plain", 2.4, None);
    let mut found = Vec::new();
    for path in [&acid, &plain] {
        // 2.4 s estimates 100 BPM at the song's 120 (one bar); the ACID file says 90.
        let mut h = bars_rig(2.4, 150.0);
        *h.handle.sample_path.lock_ignore_poison() = Some(path.clone());
        h.run(Vec::new());
        let at = length_knob_pos(&mut h);
        h.click(at);
        h.click(at);
        found.push(h.get("Sample Tempo"));
    }
    std::fs::remove_file(&acid).ok();
    std::fs::remove_file(&plain).ok();
    assert!(
        (found[0] - 90.0).abs() < 0.01,
        "the ACID tempo first: {}",
        found[0]
    );
    assert!(
        (found[1] - 100.0).abs() < 0.01,
        "else the estimate: {}",
        found[1]
    );
}

#[test]
fn length_is_inactive_with_stretch_off_or_without_a_play_region() {
    let mut off = bars_rig(1.0, 120.0);
    off.set("Stretch", 0.0);
    drag_length(&mut off, 30.0);
    assert_eq!(off.get("Sample Tempo"), 120.0, "Stretch off: inert");
    let mut empty = bars_rig(1.0, 120.0);
    empty.set("Play End", empty.get("Play Start"));
    drag_length(&mut empty, 30.0);
    assert_eq!(empty.get("Sample Tempo"), 120.0, "no play region: inert");
    let mut none = Harness::new();
    none.set("Stretch", 1.0);
    drag_length(&mut none, 30.0);
    assert_eq!(none.get("Sample Tempo"), 120.0, "no sample: inert");
}

/// The Stretch pane's last line, for a file that states its tempo.
#[test]
fn the_stretch_pane_says_what_stretch_makes_of_the_files_tempo() {
    let mut h = bars_rig(2.0, 180.0);
    h.cache.file_tempo = Some(90.0);
    // A song at 120 here (the rig's): 90 at 180 plays at 60.
    assert!(find_text(&h.shapes(), "Was 90, now 60 BPM").is_some());
    h.set("Sample Tempo", 90.0);
    assert!(find_text(&h.shapes(), "Was 90, now 120 BPM").is_some());
    h.set("Sample Tempo", 100.0);
    assert!(find_text(&h.shapes(), "Was 90, now 108 BPM").is_some());
    h.set("Stretch", 0.0);
    assert!(find_text(&h.shapes(), "Was 90 BPM").is_some());
    h.cache.file_tempo = None;
    assert!(
        find_text(&h.shapes(), "Was 90 BPM").is_none(),
        "no line without a file tempo"
    );
}

#[test]
fn a_files_tempo_is_read_once_per_sample_not_per_frame() {
    use crate::app_samples::wav_meta_tests::wav_with_acid;
    let acid = wav_with_acid("length_once", 2.4, Some(90.0));
    let mut h = Harness::new();
    *h.handle.sample_path.lock_ignore_poison() = Some(acid.clone());
    h.run(Vec::new());
    assert_eq!(h.cache.file_tempo, Some(90.0));
    // Gone from disk: every later frame answers from the cache.
    std::fs::remove_file(&acid).ok();
    for _ in 0..5 {
        h.run(Vec::new());
    }
    assert_eq!(h.cache.file_tempo, Some(90.0));
    *h.handle.sample_path.lock_ignore_poison() = None;
    h.run(Vec::new());
    assert_eq!(h.cache.file_tempo, None, "a new path forgets it");
}

#[test]
fn the_measured_size_is_the_drawn_size_in_every_state() {
    use crate::ui::panel_probe::{probe_frame, MEASURED_SIZE_SAFETY_MARGIN};
    let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
    let states: [(bool, &[(&str, f32)]); 5] = [
        (false, &[]),
        (true, &[]),
        (true, &[("Envelope", 0.0), ("Loop Mode", 2.0)]),
        (false, &[("Keyboard Tracking", 0.0), ("Loop Mode", 3.0)]),
        (true, &[("Stretch", 1.0), ("Sample Tempo", 40.0)]),
    ];
    for (loaded, settings) in states {
        let mut h = if loaded {
            Harness::loaded()
        } else {
            Harness::new()
        };
        for (name, value) in settings {
            h.set(name, *value);
        }
        let drawn = probe_frame(|ui| {
            draw_panel(
                ui,
                &h.handle,
                &h.track,
                &mut h.cache,
                120.0,
                Default::default(),
                |_, _| None,
            )
            .0
        });
        assert!(
            (drawn - measured).length() < 0.5,
            "{loaded} {settings:?}: {drawn:?} vs {measured:?}"
        );
    }
}

#[test]
fn a_name_mirrors_with_reverse_in_playback_and_not_in_slicer_mode() {
    let mut h = Harness::loaded();
    h.cache.note_strip.names = vec![crate::sample_analysis::NamedArea {
        from: 0.1,
        to: 0.4,
        name: "Am".to_string(),
    }];
    for (reverse, mode, starts) in [(0.0, 0.0, 0.1), (1.0, 0.0, 0.6), (1.0, 1.0, 0.1)] {
        h.set("Reverse", reverse);
        h.set("Mode", mode);
        let shapes = h.shapes();
        let (name, wave) = (text(&shapes, "Am"), waveform_frame(&shapes));
        let at = (name.left() - wave.left()) / wave.width();
        assert!((at - starts).abs() < 0.01, "{reverse} {mode}: {at}");
    }
}

/// A pill click through the real panel is a user edit like any knob:
/// it latches the automation override.
#[test]
fn a_toggle_pill_click_latches_the_automation_override() {
    let mut h = Harness::new();
    let shapes = h.shapes();
    let reverse = find_control(&h.handle.controls, "Reverse").unwrap();
    assert!(!reverse.is_automation_overridden());
    h.click(text(&shapes, "Reverse").center());
    let reverse = find_control(&h.handle.controls, "Reverse").unwrap();
    assert_eq!(reverse.value.get(), 1.0, "the click toggled it");
    assert!(reverse.is_automation_overridden());
}

#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Sampler", &probe_controls());
}

#[test]
fn detect_sets_root_and_fine_as_one_undo_step() {
    use crate::param_undo::{GestureInput, ParamUndo};
    let mut h = Harness::loaded();
    // A2 (110 Hz) sharp by 20 cents: the root is placed an octave up, at A3.
    h.load_tone(110.0 * 2f32.powf(0.2 / 12.0), false);
    let controls = h.handle.controls.clone();
    let mut undo = ParamUndo::default();
    undo.bind(&controls);
    let at = h.detect_pos();
    let mut status = None;
    let mut frames = vec![
        vec![egui::Event::PointerMoved(at)],
        vec![button(at, true)],
        vec![button(at, false)],
    ];
    frames.extend((0..200).map(|_| Vec::new()));
    for events in frames {
        let time = h.time;
        undo.frame(
            &controls,
            GestureInput {
                now: time,
                ..Default::default()
            },
            || {
                h.run(events);
            },
        );
        if h.status.is_some() {
            status = h.status.clone();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(status.as_deref(), Some("Root: A2 placed at A3 +20 ct"));
    assert_eq!(h.get("Root Key"), 57.0);
    assert!(
        (h.get("Fine Tune") + 20.0).abs() < 2.0,
        "{}",
        h.get("Fine Tune")
    );
    assert_eq!(undo.pushed(), 1);
    assert!(undo.undo(&controls, None));
    assert_eq!(h.get("Root Key"), 60.0);
    assert_eq!(h.get("Fine Tune"), 0.0);
}

#[test]
fn detect_on_a_noise_burst_says_no_clear_pitch() {
    let mut h = Harness::loaded();
    h.load_tone(0.0, true);
    assert_eq!(h.detect().as_deref(), Some("No clear pitch found"));
    assert_eq!(h.get("Root Key"), 60.0);
}

#[test]
fn detect_is_inactive_without_a_sample() {
    let mut h = Harness::new();
    let at = h.detect_pos();
    h.click(at);
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run(Vec::new());
    }
    assert!(h.status.is_none());
    assert!(h.cache.detect.is_none());
}

/// Clicks the centre of `label`.
fn click_text(h: &mut Harness, label: &str) {
    let shapes = h.shapes();
    h.click(text(&shapes, label).center());
}

/// The Stretch switch: at the pane's inner right edge, in the heading row.
fn stretch_switch_pos(h: &mut Harness) -> egui::Pos2 {
    let shapes = h.shapes();
    let heading = text(&shapes, "STRETCH");
    let plate = plates(&shapes)[STRETCH];
    egui::pos2(plate.right() - 12.0, heading.center().y)
}

#[test]
fn a_click_on_the_normalize_pill_steps_off_peak_rms() {
    let mut h = Harness::loaded();
    for (reads, sets) in [("Normalize", 1.0), ("Peak", 2.0), ("RMS", 0.0)] {
        click_text(&mut h, reads);
        assert_eq!(h.get("Normalize"), sets, "{reads}");
    }
}

#[test]
fn the_stretch_switch_turns_stretch_on() {
    let mut h = Harness::loaded();
    assert_eq!(h.get("Stretch"), 0.0);
    let at = stretch_switch_pos(&mut h);
    h.click(at);
    assert_eq!(h.get("Stretch"), 1.0);
    let at = stretch_switch_pos(&mut h);
    h.click(at);
    assert_eq!(h.get("Stretch"), 0.0);
}

#[test]
fn the_bars_readout_follows_the_tempo_and_the_play_region() {
    // One second at 120 BPM in 4/4 is half a bar.
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    assert!(find_text(&h.shapes(), "0.5 bars").is_some());
    h.set("Sample Tempo", 180.0);
    assert!(find_text(&h.shapes(), "0.75 bars").is_some());
    h.set("Play End", 0.5);
    assert!(find_text(&h.shapes(), "0.38 bars").is_some());
    assert_eq!(sample_bars(1.0, 120.0, 4.0), Some(0.5));
    assert_eq!(sample_bars(0.0, 120.0, 4.0), None);
    assert_eq!(
        sample_bars(1.5, 120.0, 3.0),
        Some(1.0),
        "a 3/4 bar is 3 quarters"
    );
}

#[test]
fn keep_onsets_toggles() {
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    assert_eq!(h.get("Keep Onsets"), 1.0);
    click_text(&mut h, "Keep onsets");
    assert_eq!(h.get("Keep Onsets"), 0.0);
    click_text(&mut h, "Keep onsets");
    assert_eq!(h.get("Keep Onsets"), 1.0);
}

/// The pill is in Keys, as wide as its neighbours, and its label fits inside it.
#[test]
fn keys_keep_tempo_sits_in_keys_as_wide_as_the_other_pills() {
    let shapes = Harness::loaded().shapes();
    let keys = plates(&shapes)[KEYS];
    let label = text(&shapes, "Keep tempo");
    let face = pill(&shapes, "Keep tempo");
    assert!(keys.contains_rect(face), "inside Keys");
    assert!(
        !plates(&shapes)[STRETCH].contains(label.center()),
        "not in Stretch"
    );
    assert!(face.contains_rect(label), "label {label:?} fits {face:?}");
    assert!((face.width() - pill(&shapes, "Reverse").width()).abs() < 0.5);
}

#[test]
fn keys_keep_tempo_toggles_with_stretch_off_and_on() {
    let mut h = Harness::loaded();
    for stretch in [0.0, 1.0] {
        h.set("Stretch", stretch);
        click_text(&mut h, "Keep tempo");
        assert_eq!(h.get("Keys Keep Tempo"), 1.0, "Stretch {stretch}");
        click_text(&mut h, "Keep tempo");
        assert_eq!(h.get("Keys Keep Tempo"), 0.0, "Stretch {stretch}");
    }
}

#[test]
fn with_stretch_on_the_grid_follows_the_sample_tempo() {
    assert_eq!(grid_tempo(true, 90.0, 120.0), 90.0);
    assert_eq!(grid_tempo(false, 90.0, 120.0), 120.0);
}

/// Slicer mode takes the sample's tempo for the grid even with Stretch off, as Beats and
/// the timing readout do; Playback without Stretch keeps the song's.
#[test]
fn the_grid_tempo_is_the_samples_in_slicer_mode_and_with_stretch_only() {
    let h = Harness::loaded();
    h.set("Sample Tempo", 90.0);
    let own = |h: &Harness| {
        let p = Panes {
            handle: &h.handle,
            salt: 0,
            has_sample: true,
            total_secs: 2.0,
            quarters_per_bar: 4.0,
            song_bpm: 120.0,
            file_tempo: None,
            detecting: false,
            sending_to_kit: false,
            detect_clicked: Default::default(),
        };
        p.grid_follows_sample_tempo()
    };
    assert!(!own(&h), "Playback without Stretch follows the song");
    h.set("Stretch", 1.0);
    assert!(own(&h));
    h.set("Stretch", 0.0);
    h.set("Mode", 1.0);
    assert!(own(&h), "the Slicer follows the sample");
}

#[test]
fn the_info_strip_reads_sample_tempo() {
    let mut h = Harness::loaded();
    h.set("Sample Tempo", 240.0);
    assert!(find_text(&h.shapes(), "1 bar \u{b7} 240.0 BPM").is_some());
    assert_eq!(tempo_label(100.0, Some(2.0)), "2 bars \u{b7} 100.0 BPM");
}

#[test]
fn other_keys_repitch_is_said_only_with_stretch_and_key_track_on() {
    let mut h = Harness::loaded();
    for (stretch, tracking, said) in [
        (0.0, 1.0, false),
        (1.0, 0.0, false),
        (1.0, 1.0, true),
        (0.0, 0.0, false),
    ] {
        h.set("Stretch", stretch);
        h.set("Keyboard Tracking", tracking);
        let shapes = h.shapes();
        assert_eq!(
            find_text(&shapes, REPITCH_NOTE).is_some(),
            said,
            "{stretch} {tracking}"
        );
    }
}

#[test]
fn the_repitch_note_goes_with_keys_keep_tempo_on() {
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    h.set("Keyboard Tracking", 1.0);
    assert!(find_text(&h.shapes(), REPITCH_NOTE).is_some());
    h.set("Keys Keep Tempo", 1.0);
    assert!(find_text(&h.shapes(), REPITCH_NOTE).is_none());
    h.set("Keys Keep Tempo", 0.0);
    assert!(find_text(&h.shapes(), REPITCH_NOTE).is_some());
}

#[test]
fn the_info_strip_estimates_bars_from_the_length() {
    // One second at the default 120 BPM, 4/4: half a bar.
    let mut h = Harness::loaded();
    let shapes = h.shapes();
    assert!(find_text(&shapes, "0.5 bars \u{b7} 120.0 BPM").is_some());
}
