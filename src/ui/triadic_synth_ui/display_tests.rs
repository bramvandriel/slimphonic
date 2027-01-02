//! The oscillator display blocks: their geometry in the real panel, the
//! scrollbars' edits through real pointer input, and the scope's ring.

use std::sync::Arc;

use chaos_osc::Kind;
use eframe::egui;

use super::scope::{self, ChaosScope, MAX_STEP_SECS, RING_POINTS};
use super::*;
use crate::param_undo::{EditScope, GestureInput, ParamUndo};
use crate::ui::panel_probe::find_text;
use crate::ui::widgets::{pill_geometry, SCOPE_ROUNDING, SCOPE_SCREEN};
use crate::{parameters, InstrumentKind, InstrumentSlot, SlimphonicApp};

/// Pane headings, as painted (`pane_heading` upper-cases them).
const HEADINGS: [&str; 3] = ["MOD\u{2192}OSC 2", "MOD\u{2192}OSC 3", "UNISON"];
const FRAME_SECS: f64 = 1.0 / 30.0;

/// What one frame drew of the three display blocks, top to bottom.
#[derive(Debug, Default)]
struct Drawn {
    screens: Vec<egui::Rect>,
    /// Horizontal gutters (the Waveform bars).
    waveform_bars: Vec<egui::Rect>,
    /// Vertical gutters (the Freedom bars).
    freedom_bars: Vec<egui::Rect>,
    /// Knob faces, as their allocated `KnobSize::M` squares.
    knobs: Vec<egui::Rect>,
    /// The same for the `KnobSize::L` faces (the Osc rows' level).
    large: Vec<egui::Rect>,
    /// Each Osc pane's heading label's top-left.
    headings: Vec<egui::Pos2>,
}

fn drawn(out: &egui::FullOutput) -> Drawn {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    let mut d = Drawn::default();
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Rect(r) if r.fill == SCOPE_SCREEN => {
                if (f32::from(r.corner_radius.nw) - SCOPE_ROUNDING).abs() < 0.01 {
                    d.screens.push(r.rect);
                } else if (f32::from(r.corner_radius.nw) - SCROLLBAR_THICKNESS / 2.0).abs() < 0.01 {
                    if r.rect.width() > r.rect.height() {
                        d.waveform_bars.push(r.rect);
                    } else {
                        d.freedom_bars.push(r.rect);
                    }
                }
            }
            egui::Shape::Circle(c)
                if c.fill == egui::Color32::BLACK && (11.0..14.0).contains(&c.radius) =>
            {
                d.large.push(egui::Rect::from_center_size(
                    c.center,
                    egui::Vec2::splat(KnobSize::L.px()),
                ));
            }
            // The M knobs: not the L knobs.
            egui::Shape::Circle(c)
                if c.fill == egui::Color32::BLACK && (7.0..10.0).contains(&c.radius) =>
            {
                d.knobs.push(egui::Rect::from_center_size(
                    c.center,
                    egui::Vec2::splat(KnobSize::M.px()),
                ));
            }
            egui::Shape::Text(t) if HEADINGS.contains(&t.galley.text()) => d.headings.push(t.pos),
            _ => {}
        }
    }
    let by_top = |a: &egui::Rect, b: &egui::Rect| a.top().total_cmp(&b.top());
    d.screens.sort_by(by_top);
    d.waveform_bars.sort_by(by_top);
    d.freedom_bars.sort_by(by_top);
    d.headings.sort_by(|a, b| a.y.total_cmp(&b.y));
    d
}

/// A real Triadic Synth's panel in one context, its clock and its editor
/// window's param undo.
struct Harness {
    _app: SlimphonicApp,
    handle: Arc<InstrumentHandle>,
    ctx: egui::Context,
    time: f64,
    undo: ParamUndo,
    /// Whether the editor window has the focus, as the host reports it.
    focused: bool,
}

impl Harness {
    fn new() -> Self {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(InstrumentKind::TriadicSynth);
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let mut undo = ParamUndo::default();
        undo.bind(&handle.controls);
        Self {
            _app: app,
            handle,
            ctx: crate::fonts::context(),
            time: 0.0,
            undo,
            focused: true,
        }
    }

    fn control(&self, name: &str) -> &effects::EffectControl {
        find(&self.handle.controls, name).unwrap_or_else(|| panic!("{name}"))
    }

    fn input(&mut self, events: Vec<egui::Event>) -> egui::RawInput {
        self.time += FRAME_SECS;
        let viewport = egui::ViewportInfo {
            focused: Some(self.focused),
            ..Default::default()
        };
        egui::RawInput {
            events,
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            time: Some(self.time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1_400.0, 1_000.0),
            )),
            ..Default::default()
        }
    }

    /// One frame of the panel; the param undo observes it as the editor
    /// window does.
    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let scope = EditScope::enter();
        let input = self.input(events);
        let handle = &self.handle;
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_triadic_synth_panel(ui, handle, None);
            });
        });
        self.undo.absorb(
            scope.finish(),
            &self.handle.controls,
            GestureInput::from_ctx(&self.ctx),
        );
        out
    }

    /// A frame that draws nothing of the panel (its window hidden).
    fn frame_without_panel(&mut self) {
        let input = self.input(vec![]);
        let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |_| {});
        });
    }

    fn settled(&mut self) -> Drawn {
        self.frame(vec![]);
        drawn(&self.frame(vec![]))
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Somewhere off the panel, to hover nothing.
    const AWAY: egui::Pos2 = egui::pos2(5.0, 990.0);

    /// A click at `pos`: press and release on frames of their own.
    fn click(&mut self, pos: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![Self::button(pos, true)]);
        self.frame(vec![Self::button(pos, false)]);
        self.frame(vec![egui::Event::PointerMoved(Self::AWAY)]);
    }

    /// A drag from `from` to `to` in a few moves.
    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.frame(vec![Self::button(from, true)]);
        for step in 1..=4 {
            let pos = from + (to - from) * (step as f32 / 4.0);
            self.frame(vec![egui::Event::PointerMoved(pos)]);
        }
        self.frame(vec![Self::button(to, false)]);
        self.frame(vec![egui::Event::PointerMoved(Self::AWAY)]);
    }

    fn scope_cell(&self, osc_num: usize) -> scope::ScopeCell {
        let salt = Arc::as_ptr(&self.handle) as usize;
        scope::scope_cell(&self.ctx, egui::Id::new((salt, "scope", osc_num)))
    }
}

/// Where along a bar `track` long the pill of `entries` entries (None:
/// continuous) is centred at `t`.
fn pill_centre(track: f32, entries: Option<usize>, t: f32) -> f32 {
    let pill = pill_geometry(track, entries, t);
    pill.start + pill.length / 2.0
}

#[test]
fn the_three_display_blocks_share_one_geometry_and_line_up_with_the_pane() {
    let mut h = Harness::new();
    let d = h.settled();
    assert_eq!(d.screens.len(), 3, "{d:#?}");
    assert_eq!(d.waveform_bars.len(), 3);
    assert_eq!(d.freedom_bars.len(), 3);
    assert_eq!(d.headings.len(), 3);
    let first = d.screens[0];
    assert!(first.width() > 60.0, "a usable screen: {first:?}");
    assert_eq!(first.width(), first.height(), "square");
    let mut knob_columns = Vec::new();
    for row in 0..3 {
        let screen = d.screens[row];
        let (wf, fr) = (d.waveform_bars[row], d.freedom_bars[row]);
        assert_eq!(screen.size(), first.size(), "row {row}");
        assert_eq!(screen.left(), first.left(), "row {row}");
        // The bars hug the screen: Waveform under it, as wide; Freedom on
        // its right, as tall.
        assert_eq!((wf.left(), wf.width()), (screen.left(), screen.width()));
        assert_eq!(wf.top(), screen.bottom() + SCOPE_BAR_GAP);
        assert_eq!((fr.top(), fr.height()), (screen.top(), screen.height()));
        assert_eq!(fr.left(), screen.right() + SCOPE_BAR_GAP);
        // The block runs from the heading's top to the knobs' floor.
        assert!(
            (screen.top() - d.headings[row].y).abs() <= 1.0,
            "row {row}: screen at {}, heading at {}",
            screen.top(),
            d.headings[row].y
        );
        let column: Vec<egui::Rect> = d
            .knobs
            .iter()
            .copied()
            .filter(|k| {
                k.left() > fr.right()
                    && k.right() < d.headings[row].x
                    && k.top() >= screen.top()
                    && k.bottom() <= wf.bottom() + 2.0
            })
            .collect();
        assert_eq!(column.len(), 6, "row {row}: step, fine, atk .. rel");
        let floor = column.iter().map(|k| k.bottom()).fold(f32::MIN, f32::max);
        assert!(
            (floor - wf.bottom()).abs() <= 1.0,
            "row {row}: knobs end at {floor}, the block at {}",
            wf.bottom()
        );
        knob_columns.push(column.iter().map(|k| k.left()).fold(f32::MAX, f32::min));
    }
    assert!(
        knob_columns.iter().all(|&x| x == knob_columns[0]),
        "the knob columns line up: {knob_columns:?}"
    );
}

#[test]
fn everything_drawn_fits_the_measured_panel_size() {
    let mut h = Harness::new();
    let size = measure_panel_size(&h.handle);
    let d = h.settled();
    // The panel starts at the central panel's margin; `size` is net of it.
    let panel = egui::Rect::from_min_size(egui::Pos2::ZERO, size + egui::Vec2::splat(8.0));
    for rect in d
        .screens
        .iter()
        .chain(&d.waveform_bars)
        .chain(&d.freedom_bars)
        .chain(&d.knobs)
        .chain(&d.large)
    {
        assert!(panel.contains_rect(*rect), "{rect:?} outside {panel:?}");
    }
    assert!(size.x < 1000.0 && size.y < 1000.0, "{size:?}");
}

#[test]
fn the_waveform_bar_sets_every_entry_and_snaps() {
    let mut h = Harness::new();
    for (osc, entries) in [
        (1, waveform::waveforms(true).len()),
        (3, waveform::waveforms(false).len()),
    ] {
        let name = format!("Osc {osc} Waveform");
        assert_eq!(h.control(&name).max() as usize + 1, entries, "{name}");
        let bar = h.settled().waveform_bars[osc - 1];
        for k in (0..entries).rev() {
            let t = k as f32 / (entries - 1) as f32;
            let x = bar.left() + pill_centre(bar.width(), Some(entries), t);
            h.click(egui::pos2(x, bar.center().y));
            assert_eq!(h.control(&name).value.get(), k as f32, "{name} entry {k}");
        }
        // A drag ends on a whole entry wherever it stops.
        let from = egui::pos2(bar.left() + 2.0, bar.center().y);
        h.drag(
            from,
            egui::pos2(bar.left() + bar.width() * 0.37, bar.center().y),
        );
        let v = h.control(&name).value.get();
        assert_eq!(v.fract(), 0.0, "{name} after a drag: {v}");
        assert!(v > 0.0, "{name} moved");
    }
}

/// A double-click on the Waveform bar resets it to Saw (Bram), like a
/// knob or the Freedom bar: on Osc 1 from a chaos generator, on Osc 3
/// from Sine; two quick clicks at different entries are two picks.
#[test]
fn a_double_click_on_the_waveform_bar_resets_it_to_saw() {
    let mut h = Harness::new();
    let saw = waveform::DEFAULT_WAVE.index() as f32;
    for (osc, entries, from) in [
        (1, waveform::waveforms(true).len(), 7),
        (3, waveform::waveforms(false).len(), 0),
    ] {
        let name = format!("Osc {osc} Waveform");
        let bar = h.settled().waveform_bars[osc - 1];
        let x = |k: usize| {
            bar.left() + pill_centre(bar.width(), Some(entries), k as f32 / (entries - 1) as f32)
        };
        h.time += 1.0;
        h.click(egui::pos2(x(from), bar.center().y));
        assert_eq!(h.control(&name).value.get(), from as f32, "{name} picked");
        // Well after the last click, or egui counts a triple.
        h.time += 1.0;
        let at = egui::pos2(x(from), bar.center().y);
        h.click(at);
        h.click(at);
        assert_eq!(h.control(&name).value.get(), saw, "{name} reset to Saw");
        // Two quick clicks on two entries pick the second.
        h.time += 1.0;
        h.click(egui::pos2(x(1), bar.center().y));
        h.click(egui::pos2(x(entries - 1), bar.center().y));
        assert_eq!(
            h.control(&name).value.get(),
            (entries - 1) as f32,
            "{name}: two places, two picks"
        );
    }
}

#[test]
fn the_freedom_bar_runs_from_0_at_the_bottom_to_1_at_the_top() {
    let mut h = Harness::new();
    let bar = h.settled().freedom_bars[1];
    for t in [1.0, 0.25, 0.0, 0.6] {
        let y = bar.bottom() - pill_centre(bar.height(), None, t);
        h.click(egui::pos2(bar.center().x, y));
        let v = h.control("Osc 2 Freedom").value.get();
        assert!((v - t).abs() < 1e-3, "clicked at {t}: {v}");
    }
    // Dragging the pill moves it by the drag, not by where it was grabbed.
    let start = h.control("Osc 2 Freedom").value.get();
    let pill_y = bar.bottom() - pill_centre(bar.height(), None, start) + 3.0;
    let travel = bar.height() - pill_geometry(bar.height(), None, 0.0).length;
    h.drag(
        egui::pos2(bar.center().x, pill_y),
        egui::pos2(bar.center().x, pill_y + 0.25 * travel),
    );
    let v = h.control("Osc 2 Freedom").value.get();
    assert!(
        (v - (start - 0.25)).abs() < 1e-3,
        "{start} dragged down a quarter: {v}"
    );
    // A double-click on one spot resets it, like a knob (well after the
    // last click, or egui counts a triple).
    h.time += 1.0;
    let at = egui::pos2(bar.center().x, bar.top() + 3.0);
    h.click(at);
    h.click(at);
    assert_eq!(h.control("Osc 2 Freedom").value.get(), 0.0, "reset");
}

#[test]
fn each_bar_gesture_latches_automation_and_is_one_undo_step() {
    let mut h = Harness::new();
    let d = h.settled();
    let (wf_bar, fr_bar) = (d.waveform_bars[0], d.freedom_bars[0]);
    let wf_before = h.control("Osc 1 Waveform").value.get();
    let fr_before = h.control("Osc 1 Freedom").value.get();

    // A click on the Waveform bar's far end, then a drag on the Freedom
    // bar from its bottom to its middle: two gestures.
    h.click(egui::pos2(wf_bar.right() - 2.0, wf_bar.center().y));
    let wf_after = h.control("Osc 1 Waveform").value.get();
    assert_ne!(wf_after, wf_before);
    assert!(h.control("Osc 1 Waveform").is_automation_overridden());
    h.drag(
        egui::pos2(fr_bar.center().x, fr_bar.bottom() - 2.0),
        egui::pos2(fr_bar.center().x, fr_bar.center().y),
    );
    let fr_after = h.control("Osc 1 Freedom").value.get();
    assert!(fr_after > 0.3, "{fr_after}");
    assert!(h.control("Osc 1 Freedom").is_automation_overridden());

    let controls = &h.handle.controls;
    assert!(h.undo.undo(controls, None));
    assert_eq!(
        h.control("Osc 1 Freedom").value.get(),
        fr_before,
        "the drag, whole"
    );
    assert_eq!(h.control("Osc 1 Waveform").value.get(), wf_after, "not yet");
    assert!(h.undo.undo(controls, None));
    assert_eq!(h.control("Osc 1 Waveform").value.get(), wf_before);
    assert!(!h.undo.undo(controls, None), "two gestures, two steps");
}

#[test]
fn the_scope_ring_is_fixed_and_advancing_never_allocates() {
    let mut scope = ChaosScope::new(Kind::Rossler, 0.3);
    assert_eq!(scope.ring.len(), RING_POINTS, "full from the start");
    scope.advance(10.0, 0.3);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    let mut added = 0;
    for frame in 1..=60 {
        added += scope.advance(10.0 + frame as f64 * FRAME_SECS, 0.3 + frame as f32 * 0.01);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocated");
    assert_eq!(alloc_counter::thread_free_count(), frees, "freed");
    assert!(added > RING_POINTS / 2, "two seconds of trace: {added}");
    assert_eq!(scope.ring.len(), RING_POINTS);
    assert!(scope
        .ring
        .iter()
        .all(|(x, y)| x.is_finite() && y.is_finite()));
    assert!(scope.gain.is_finite() && scope.gain > 0.0);
}

#[test]
fn the_scope_advances_only_while_drawn_and_asks_for_frames_only_then() {
    let mut h = Harness::new();
    h.control("Osc 1 Waveform").value.set(5.0); // Rössler
    let out = h.frame(vec![]);
    let animated_delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(
        animated_delay <= SCOPE_FRAME * 2,
        "a chaos display asks for its next frame: {animated_delay:?}"
    );
    let made = |h: &Harness| {
        let cell = h.scope_cell(1);
        let guard = cell.lock().unwrap();
        guard.as_ref().map_or(0, ChaosScope::points_made)
    };
    let start = made(&h);
    assert!(start > 0);
    for _ in 0..3 {
        h.frame(vec![]);
    }
    let drawn_3 = made(&h) - start;
    let per_frame = FRAME_SECS * scope::CYCLES_PER_SECOND * 48_000.0 / scope::REFERENCE_HZ / 3.0;
    assert!(
        (drawn_3 as f64 - 3.0 * per_frame).abs() <= 2.0,
        "three frames: {drawn_3} points, about {per_frame:.1} each"
    );
    // Hidden for five seconds: nothing runs, and drawn again it takes one
    // capped step, not five seconds' worth.
    let hidden_from = made(&h);
    for _ in 0..150 {
        h.frame_without_panel();
    }
    assert_eq!(made(&h), hidden_from, "advanced while hidden");
    h.frame(vec![]);
    let cap = MAX_STEP_SECS * scope::CYCLES_PER_SECOND * 48_000.0 / scope::REFERENCE_HZ / 3.0;
    assert!(
        (made(&h) - hidden_from) as f64 <= cap + 1.0,
        "one capped step after the pause"
    );

    // Basic waveforms everywhere: a still display, no frames asked for.
    h.control("Osc 1 Waveform").value.set(0.0);
    h.control("Osc 2 Waveform").value.set(3.0);
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let still_delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(
        still_delay > std::time::Duration::from_secs(1),
        "{still_delay:?}"
    );
}

/// The scope animates only while the editor window has the focus (Bram):
/// focused it asks for frames at about 30 fps and advances; unfocused it
/// asks for none (an immediate viewport would repaint the whole app with
/// it) and its ring stays as it was, point for point; focused again it
/// resumes with a frame's step, not the time it was away.
#[test]
fn the_scope_animates_only_while_the_editor_has_focus() {
    let mut h = Harness::new();
    h.control("Osc 1 Waveform").value.set(5.0); // Rössler
    let delay = |out: &egui::FullOutput| out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    for _ in 0..3 {
        let out = h.frame(vec![]);
        assert!(delay(&out) <= SCOPE_FRAME * 2, "focused: {:?}", delay(&out));
    }
    let snapshot = |h: &Harness| {
        let cell = h.scope_cell(1);
        let guard = cell.lock().unwrap();
        let scope = guard.as_ref().expect("a chaos scope");
        let ring: Vec<(u32, u32)> = scope
            .ring
            .iter()
            .map(|(x, y)| (x.to_bits(), y.to_bits()))
            .collect();
        (scope.points_made(), ring)
    };
    h.focused = false;
    let held = {
        let out = h.frame(vec![]);
        assert!(
            delay(&out) > std::time::Duration::from_secs(1),
            "{:?}",
            delay(&out)
        );
        snapshot(&h)
    };
    for _ in 0..60 {
        let out = h.frame(vec![]);
        assert!(
            delay(&out) > std::time::Duration::from_secs(1),
            "unfocused, no frame asked for: {:?}",
            delay(&out)
        );
    }
    assert_eq!(snapshot(&h), held, "the ring moved while unfocused");
    // A Freedom change while unfocused remakes the held trace once.
    h.control("Osc 1 Freedom").value.set(0.8);
    h.frame(vec![]);
    let remade = snapshot(&h);
    assert_ne!(remade.1, held.1);
    // The synth's LFO moves the slider's picture only.
    h.control("Osc 1 Freedom").cell().stamp_motion(9, 0.1);
    crate::atomic_value::with_shown_block(9, || h.frame(vec![]));
    assert_eq!(snapshot(&h), remade);
    let held = remade;

    h.focused = true;
    let out = h.frame(vec![]);
    assert!(delay(&out) <= SCOPE_FRAME * 2, "{:?}", delay(&out));
    h.frame(vec![]);
    let per_frame = FRAME_SECS * scope::CYCLES_PER_SECOND * 48_000.0 / scope::REFERENCE_HZ / 3.0;
    let resumed = snapshot(&h).0 - held.0;
    assert!(
        resumed > 0 && resumed as f64 <= per_frame + 1.0,
        "one frame's step after two seconds away: {resumed}, a frame {per_frame:.1}"
    );
}

/// While the audio engine is busy (the CPU light at 70 % and over) the
/// scope asks for frames at 10 fps, not 30, and keeps doing so until the
/// load falls under 50 %; each slower frame still advances the trace by
/// the time that passed, so it keeps its speed.
#[test]
fn the_scope_drops_to_ten_fps_while_the_audio_engine_is_busy() {
    use crate::ui::audio_load;
    let mut h = Harness::new();
    h.control("Osc 1 Waveform").value.set(5.0); // Rössler
    let delay = |out: &egui::FullOutput| out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    let is_fast = |d: std::time::Duration| d <= SCOPE_FRAME * 2;
    let is_slow = |d: std::time::Duration| d >= SCOPE_FRAME_BUSY && d < SCOPE_FRAME_BUSY * 2;
    let made = |h: &Harness| {
        let cell = h.scope_cell(1);
        let guard = cell.lock().unwrap();
        guard.as_ref().map_or(0, ChaosScope::points_made)
    };
    let out = h.frame(vec![]);
    assert!(is_fast(delay(&out)), "calm: {:?}", delay(&out));

    // The light publishes before the panel draws, as in the app.
    for (load, slow) in [
        (95.0, true),
        (60.0, true),
        (51.0, true),
        (45.0, false),
        (69.0, false),
    ] {
        audio_load::publish(&h.ctx, load);
        let out = h.frame(vec![]);
        let d = delay(&out);
        assert_eq!(is_slow(d), slow, "{load} %: {d:?}");
        assert_eq!(is_fast(d), !slow, "{load} %: {d:?}");
    }

    // A 10 fps frame advances the trace by its 0.1 s, not a capped step.
    audio_load::publish(&h.ctx, 95.0);
    h.frame(vec![]);
    let before = made(&h);
    h.time += 0.1 - FRAME_SECS; // `frame` adds the rest
    h.frame(vec![]);
    let per_tenth = 0.1 * scope::CYCLES_PER_SECOND * 48_000.0 / scope::REFERENCE_HZ / 3.0;
    let step = (made(&h) - before) as f64;
    assert!(
        (step - per_tenth).abs() <= 1.0,
        "{step} points, a tenth of a second {per_tenth:.1}"
    );
}

/// The panes' shared sizes are measured on the panel's first frame and
/// never again, and a fresh measurement in a smaller window with other
/// values (chaos waveforms, a unison stack, FM, the wheel) gives the same
/// sizes: they depend on which controls exist, not on values or room.
#[test]
fn the_layout_is_measured_once_and_never_depends_on_values_or_room() {
    let mut h = Harness::new();
    let measures = || LAYOUT_MEASURES.with(|n| n.get());
    let before = measures();
    for _ in 0..5 {
        h.frame(vec![]);
    }
    assert_eq!(measures() - before, 1, "measured once");
    let salt = Arc::as_ptr(&h.handle) as usize;
    let id = egui::Id::new((salt, "triadic_layout", h.ctx.pixels_per_point().to_bits()));
    let cached = h
        .ctx
        .data(|d| d.get_temp::<PanelLayout>(id))
        .expect("cached in memory");

    for (name, value) in [
        ("Osc 1 Waveform", 5.0),
        ("Osc 2 Waveform", 9.0),
        ("Osc 3 Unison Voices", 7.0),
        ("Mod Osc 1 -> Osc 2 Type", 1.0),
        ("Osc 1 Freedom", 1.0),
    ] {
        h.control(name).value.set(value);
    }
    let ctx = crate::fonts::context();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(300.0, 200.0),
        )),
        ..Default::default()
    };
    let mut fresh = None;
    let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            // The panel's own spacing, as it measures in.
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            fresh = Some(measure_layout(ui, &h.handle, salt));
        });
    });
    assert_eq!(fresh, Some(cached));
}

/// The panel reads the plugin's own list (`chaos_osc::waveform`): Osc 1
/// and 2's Waveform ranges span all of it, Osc 3's the basic five, and the
/// scrollbar's labels are the list's names.
#[test]
fn the_waveform_list_follows_the_plugin() {
    let h = Harness::new();
    for osc in 1..=2 {
        let wf = h.control(&format!("Osc {osc} Waveform"));
        assert!(reaches_chaos(wf));
        assert_eq!(wf.max() as usize + 1, waveform::names(true).len());
    }
    let wf3 = h.control("Osc 3 Waveform");
    assert!(!reaches_chaos(wf3));
    assert_eq!(wf3.max() as usize + 1, waveform::names(false).len());
    assert_eq!(waveform::names(true)[5], Kind::Rossler.name());
    assert_eq!(waveform::names(true).last(), Some(&"Noise"));
}

/// The `n`th knob (from 0) right of `label` on its line.
fn knob_on_line(d: &Drawn, label: egui::Rect, n: usize) -> egui::Rect {
    let mut row: Vec<egui::Rect> = d
        .knobs
        .iter()
        .copied()
        .filter(|k| k.left() > label.right() && (k.center().y - label.center().y).abs() < 12.0)
        .collect();
    row.sort_by(|a, b| a.left().total_cmp(&b.left()));
    row[n]
}

/// The middle pane reads top to bottom: Pitch, one row of the Poly / Legato / Mono pill and the
/// Glide knob (one centre, lesson 26, no "glide" label), "bend in", "bend out", then LFO -> Osc.
#[test]
fn the_middle_pane_reads_pitch_bend_in_bend_out_then_the_lfo() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let d = drawn(&out);
    let at = |text: &str| text_rect(&out, text).unwrap_or_else(|| panic!("{text}"));
    let poly = at("Legato");
    assert!(
        text_rect(&out, "glide").is_none(),
        "the glide label is gone"
    );
    let knob = knob_on_line(&d, poly, 0);
    let centre = poly.center().y;
    assert!(
        (knob.center().y - centre).abs() <= 1.0,
        "one centre: {} against {centre}",
        knob.center().y
    );
    let order = [
        at("PITCH").top(),
        centre,
        at("bend in").center().y,
        at("vibrato").center().y,
        at("bend out").center().y,
        at(&format!("LFO{}OSC", LEADS_TO)).top(),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    let columns = |label| [0, 1].map(|n| knob_on_line(&d, at(label), n).center().x);
    for (label, like) in [
        ("bend in", "bend in"),
        ("vibrato", "bend in"),
        ("bend out", "bend in"),
        ("cutoff fade-in", "cutoff fade-in"),
        ("cutoff fade-out", "cutoff fade-in"),
        (FILTER_LFO_TITLE, "cutoff fade-in"),
    ] {
        assert!(at(label).height() < 16.0, "{label} wraps");
        let knob = knob_on_line(&d, at(label), 0);
        assert!(
            at(label).right() < knob.left(),
            "{label} runs into its knobs"
        );
        assert_eq!(columns(label), columns(like), "{label}'s columns");
    }
}

/// The four shape pills are one width and fill the pane's content width; below them one line:
/// Sync and Retrig at one width from the left, then "rate" and its knob, flush right on the
/// pane's content edge.
#[test]
fn the_shape_pills_fill_the_pane_and_the_clock_row_is_one_line() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let d = drawn(&out);
    let at = |text: &str| text_rect(&out, text).unwrap_or_else(|| panic!("{text}"));
    let face = |text: &str| pill_face(&out, at(text).center()).expect(text).0;
    let shapes = ["TRI", "SAW", "SQR", "RND"].map(face);
    assert!(shapes
        .iter()
        .all(|r| (r.width() - shapes[0].width()).abs() < 0.01));
    let content = shapes[3].right();
    let [sync, retrig] = ["Sync", "Retrig"].map(face);
    assert!((sync.width() - retrig.width()).abs() < 0.01);
    assert!((sync.left() - shapes[0].left()).abs() < 0.5, "flush left");
    assert!(sync.right() < retrig.left(), "{sync:?} before {retrig:?}");
    let label = at("rate");
    let knob = knob_on_line(&d, label, 0);
    let middle = (retrig.right() + knob.left()) / 2.0;
    assert!(
        (label.center().x - middle).abs() <= 1.0,
        "{label:?} centred between {retrig:?} and {knob:?}"
    );
    assert!(label.left() > retrig.right() && label.right() < knob.left());
    let line = at("Retrig").center().y;
    assert!((at("Sync").center().y - line).abs() <= 0.5, "one line");
    assert!((label.center().y - line).abs() <= 0.5, "{label:?}");
    // The knob's drawn face sits a pixel under its allocation's middle.
    assert!((knob.center().y - line).abs() <= 1.0, "{knob:?}");
    assert!((knob.right() - content).abs() <= 1.0, "knob at the edge");
}

/// The Voice Mode pill reads Legato in the off look (0), Legato lit (2) and Mono bright (1) in
/// one width, a click cycling the plugin's values 0 -> 2 -> 1 -> 0, and its hover is the state's
/// own text.
#[test]
fn the_voice_mode_pill_reads_legato_legato_mono_in_one_width() {
    let mut widths = vec![];
    // (value, word, hover, the value a click sets): a fresh panel per state, since egui shows
    // a tooltip again only after a pointer rest of its own.
    for (mode, word, hover, next) in [
        (0.0, "Legato off", "triadic.voice.poly", 2.0),
        (2.0, "Legato", "triadic.voice.legato", 1.0),
        (1.0, "Mono", "triadic.voice.mono", 0.0),
    ] {
        let mut h = Harness::new();
        h.control("Voice Mode").value.set(mode);
        h.frame(vec![]);
        let out = h.frame(vec![]);
        let text = word.trim_end_matches(" off");
        let pos = text_rect(&out, text).expect(word).center();
        let accent = h.ctx.global_style().visuals.selection.bg_fill;
        let (rect, fill) = pill_face(&out, pos).expect("the pill");
        widths.push(rect.width());
        match word {
            "Legato off" => assert_ne!(fill, accent, "off look"),
            "Legato" => assert_eq!(fill, accent, "lit"),
            _ => assert!(fill.r() > 200 && fill.g() > 200, "bright, {fill:?}"),
        }
        h.frame(vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..3 {
            h.time += 1.0;
            h.frame(vec![]);
        }
        let out = h.frame(vec![]);
        assert!(
            text_rect(&out, crate::texts::text(hover)).is_some(),
            "the hover {hover} in mode {mode}"
        );
        h.click(pos);
        assert_eq!(h.control("Voice Mode").value.get(), next, "after {word}");
    }
    assert!(widths.windows(2).all(|w| w[0] == w[1]), "{widths:?}");
}

/// Each pitch knob and the Gain knob moves its own parameter, as one undo step.
#[test]
fn each_pitch_knob_and_the_gain_knob_moves_its_parameter_in_one_undo_step() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let d = drawn(&out);
    for (label, n, name) in [
        ("bend in", 0, "Pitch Start Time"),
        ("bend in", 1, "Pitch Start Semitones"),
        ("vibrato", 0, "Vibrato Rate"),
        ("vibrato", 1, "Vibrato Depth"),
        ("bend out", 0, "Pitch End Time"),
        ("bend out", 1, "Pitch End Semitones"),
        ("Gain", 0, "Output Gain"),
        ("drive", 0, "Drive"),
    ] {
        let knob = knob_on_line(&d, text_rect(&out, label).expect(label), n);
        let before = h.control(name).value.get();
        h.drag(knob.center(), knob.center() + egui::vec2(0.0, -40.0));
        assert_ne!(h.control(name).value.get(), before, "{name}");
        let controls = &h.handle.controls;
        assert!(h.undo.undo(controls, None), "{name}");
        assert_eq!(h.control(name).value.get(), before, "{name} undone");
        assert!(!h.undo.undo(controls, None), "{name}: one step");
    }
}

/// The Filter column reads Filter, the drive row, a separator, then the filter's own rows; the
/// Out heading has a separator above it, under the Filter LFO row; the drive knob's hover is its
/// text.
#[test]
fn the_drive_row_sits_under_the_filter_heading_and_a_separator_sits_above_out() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let at = |text: &str| text_rect(&out, text).unwrap_or_else(|| panic!("{text}"));
    let (filter, drive, lfo, out_heading) = (
        at("FILTER").center().y,
        at("drive"),
        at(FILTER_LFO_TITLE).center().y,
        at("OUT").center().y,
    );
    // The y of every horizontal rule drawn in the Filter column.
    let mut rules: Vec<f32> = out
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::LineSegment { points, .. }
                if points[0].y == points[1].y && points[0].x > drive.left() - 4.0 =>
            {
                Some(points[0].y)
            }
            _ => None,
        })
        .collect();
    rules.sort_by(f32::total_cmp);
    let between = |a: f32, b: f32| rules.iter().filter(|y| (a..b).contains(y)).count();
    assert!(filter < drive.center().y, "drive under the heading");
    assert_eq!(
        between(drive.center().y, at("cut").top()),
        1,
        "one rule under drive"
    );
    assert_eq!(between(lfo, out_heading), 1, "one rule above Out");
    let knob = knob_on_line(&drawn(&out), drive, 0);
    h.frame(vec![egui::Event::PointerMoved(knob.center())]);
    for _ in 0..3 {
        h.time += 1.0;
        h.frame(vec![]);
    }
    let hovered = h.frame(vec![]);
    assert!(text_rect(&hovered, crate::texts::text("triadic.drive")).is_some());
}

/// The middle pane is as wide as the Output pane (the Filter column), and both end where the
/// three Osc rows do: the rows grown by the same share when a pane needs more than they gave it.
#[test]
fn the_side_columns_are_as_wide_and_end_level_with_the_osc_rows() {
    let h = Harness::new();
    let salt = Arc::as_ptr(&h.handle) as usize;
    let ctx = crate::fonts::context();
    let mut sizes = None;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PANEL_ROW_GAP, PANEL_ROW_GAP);
            let layout = measure_layout(ui, &h.handle, salt);
            let rows = 3.0 * layout.pane_height + 2.0 * PANEL_ROW_GAP;
            let c = &h.handle.controls;
            let mut probe = crate::ui::panel_probe::invisible_probe(ui, "level_probe");
            let output = draw_output_box(&mut probe, c, salt + 1, rows, layout.output_width);
            let mut probe = crate::ui::panel_probe::invisible_probe(ui, "middle_level_probe");
            let (_, left) =
                lfo_pane::middle_column(&mut probe, c, salt + 2, rows, layout.output_width);
            sizes = Some((output, left, rows));
        });
    });
    let (output, left, rows) = sizes.unwrap();
    assert!(
        (left.width() - output.width()).abs() < 0.5,
        "{left:?} against {output:?}"
    );
    for pane in [output, left] {
        assert!((pane.height() - rows).abs() < 0.5, "{pane:?}, rows {rows}");
    }
    assert_eq!(
        column_shortfall(3.0 * 100.0 + 2.0 * PANEL_ROW_GAP, 100.0),
        0.0
    );
    assert_eq!(
        column_shortfall(3.0 * 100.0 + 2.0 * PANEL_ROW_GAP + 5.5, 100.0),
        6.0
    );
}

/// Where painted text `text` sits in `out`, if anywhere (the first found).
fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Text(t) if t.galley.text() == text => {
                return Some(egui::Rect::from_min_size(
                    t.pos + t.galley.rect.min.to_vec2(),
                    t.galley.size(),
                ));
            }
            _ => {}
        }
    }
    None
}

/// The face (rect and fill) of the pill under `at` in `out`.
fn pill_face(out: &egui::FullOutput, at: egui::Pos2) -> Option<(egui::Rect, egui::Color32)> {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    let mut face = None;
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Rect(r)
                if r.rect.contains(at) && (r.rect.height() - PILL_HEIGHT).abs() < 0.01 =>
            {
                face = Some((r.rect, r.fill));
            }
            _ => {}
        }
    }
    face
}

/// The fill of the pill under `at` in `out`.
fn pill_fill(out: &egui::FullOutput, at: egui::Pos2) -> Option<egui::Color32> {
    pill_face(out, at).map(|(_, fill)| fill)
}

/// The comb buttons sit after Off/LP/HP/BP; each click on one steps Filter
/// Type off, once (lit like a selected pill), twice (bright, almost white,
/// a dark label), off. A comb button picked from another type starts at
/// once, and picking LP leaves both combs unlit: one filter at a time.
#[test]
fn the_comb_buttons_cycle_off_once_twice_and_light_up() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let at = |text: &str| text_rect(&out, text).unwrap_or_else(|| panic!("{text}"));
    let (bp, c1, c2, lp) = (at("BP"), at("C1"), at("C2"), at("LP"));
    assert!(
        bp.right() < c1.left() && c1.right() < c2.left(),
        "BP, C1, C2 in a row"
    );
    assert!((c1.center().y - bp.center().y).abs() < 1.0);
    let (c1, c2, lp) = (c1.center(), c2.center(), lp.center());
    let accent = h.ctx.global_style().visuals.selection.bg_fill;
    let unlit = pill_fill(&out, c1).expect("C1's pill");
    let step = |h: &mut Harness, pos: egui::Pos2, want: f32| {
        h.click(pos);
        assert_eq!(h.control("Filter Type").value.get(), want);
        let out = h.frame(vec![]);
        (pill_fill(&out, c1).unwrap(), pill_fill(&out, c2).unwrap())
    };
    let (once, _) = step(&mut h, c1, 4.0);
    assert_eq!(once, accent, "once: lit as selected");
    let (twice, _) = step(&mut h, c1, 5.0);
    assert!(
        twice.r() > 200 && twice.g() > 200 && twice.b() > 200,
        "twice: almost white, {twice:?}"
    );
    let (off, _) = step(&mut h, c1, 0.0);
    assert_eq!(off, unlit, "off again");
    let (_, c2_once) = step(&mut h, c2, 6.0);
    assert_eq!(c2_once, accent);
    let (c1_once, c2_off) = step(&mut h, c1, 4.0);
    assert_eq!((c1_once, c2_off), (accent, unlit), "C1 takes over at once");
    let (c1_off, c2_off) = step(&mut h, lp, 1.0);
    assert_eq!((c1_off, c2_off), (unlit, unlit), "LP leaves both combs off");
    // LP cycles like them: twice is 8, then off.
    step(&mut h, lp, 8.0);
    step(&mut h, lp, 0.0);
}

/// The filter buttons' values are the plugin's: Filter Type runs to 10 (BP
/// twice), and Filter Mix is there, 0-100 % at 100.
#[test]
fn the_filter_buttons_follow_the_plugin() {
    let h = Harness::new();
    let ty = h.control("Filter Type");
    let values: Vec<usize> = FILTER_PILLS
        .iter()
        .flat_map(|(_, v, _)| [v.once, v.twice])
        .collect();
    assert_eq!(values, [1, 8, 2, 9, 3, 10, 4, 5, 6, 7]);
    assert_eq!(ty.max(), 10.0);
    let mix = h.control("Filter Mix");
    assert_eq!((mix.min(), mix.max(), mix.default()), (0.0, 100.0, 100.0));
}

/// The Fade knobs sweep a comb's tuning too, so their rows draw active
/// (the same label colour) in a Comb mode as in an SVF mode.
#[test]
fn the_fade_rows_are_active_in_a_comb_mode() {
    let mut h = Harness::new();
    let fade_text_colour = |out: &egui::FullOutput| {
        let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
        let mut colour = None;
        while let Some(shape) = walk.pop() {
            match shape {
                egui::Shape::Vec(v) => walk.extend(v),
                egui::Shape::Text(t) if t.galley.text() == "cutoff fade-in" => {
                    colour = t.galley.job.sections.first().map(|s| s.format.color);
                }
                _ => {}
            }
        }
        colour.expect("the fade in label")
    };
    h.control("Filter Type").value.set(1.0);
    h.frame(vec![]);
    let active = fade_text_colour(&h.frame(vec![]));
    h.control("Filter Type").value.set(4.0);
    h.frame(vec![]);
    let comb = fade_text_colour(&h.frame(vec![]));
    assert_eq!(active, comb, "the label stays active in a comb mode");
}

/// The filter's rows fit the Output pane: the C2 button and the Mix knob
/// end inside its right edge (where the right-aligned Gain knob ends),
/// and Mix sits on Cut/Res/Key's line.
#[test]
fn the_filter_rows_fit_the_output_pane() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let d = drawn(&out);
    let edge = knob_on_line(&d, text_rect(&out, "Gain").unwrap(), 0).right();
    let under = |label: egui::Rect| {
        d.knobs
            .iter()
            .copied()
            .filter(|k| {
                k.top() > label.bottom() - 1.0 && (k.center().x - label.center().x).abs() < 12.0
            })
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap()
    };
    let (cut, mix) = (
        under(text_rect(&out, "cut").unwrap()),
        under(text_rect(&out, "mix").unwrap()),
    );
    assert_eq!(cut.top(), mix.top(), "one row");
    let c2 = text_rect(&out, "C2").unwrap();
    let c2_pill = pill_fill(&out, c2.center()).map(|_| c2.center().x + PILL_WIDTH / 2.0);
    assert!(
        c2_pill.unwrap() <= edge + 0.5 && mix.right() <= edge + 0.5,
        "C2 ends at {:?}, Mix at {}, the pane's content at {edge}",
        c2_pill,
        mix.right()
    );
}

/// The GUI cost of the open panel, two chaos displays animating (Osc 1
/// and 2; Osc 3 has none) against all three still, per frame: layout and
/// paint (`ctx.run`) plus tessellation. `cargo test --release
/// bench_triadic_panel_frame -- --ignored --nocapture`.
#[test]
#[ignore]
fn bench_triadic_panel_frame() {
    let mut h = Harness::new();
    let measure = |h: &mut Harness, label: &str| {
        for _ in 0..30 {
            h.frame(vec![]);
        }
        let frames = 300;
        let mut run = std::time::Duration::ZERO;
        let mut tessellate = std::time::Duration::ZERO;
        for _ in 0..frames {
            let t0 = std::time::Instant::now();
            let out = h.frame(vec![]);
            let t1 = std::time::Instant::now();
            let _ = h.ctx.tessellate(out.shapes, out.pixels_per_point);
            tessellate += t1.elapsed();
            run += t1 - t0;
        }
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3 / frames as f64;
        eprintln!(
            "{label}: {:.3} ms per frame (run {:.3}, tessellate {:.3})",
            ms(run + tessellate),
            ms(run),
            ms(tessellate)
        );
    };
    let chaos = |kind: Kind| OscWave::Chaos(kind).index() as f32;
    h.control("Osc 1 Waveform").value.set(3.0);
    h.control("Osc 2 Waveform").value.set(3.0);
    measure(&mut h, "still (Saw, Saw, Saw)");
    h.control("Osc 1 Waveform").value.set(chaos(Kind::Rossler));
    h.control("Osc 2 Waveform").value.set(chaos(Kind::Rossler));
    measure(&mut h, "animated (Rössler, Rössler, Saw)");
    h.control("Osc 1 Waveform").value.set(chaos(Kind::Duffing));
    h.control("Osc 2 Waveform").value.set(chaos(Kind::Henon));
    measure(&mut h, "animated (Duffing, Hénon, Saw)");
}

/// Where the Cutoff knob's face is: just under its "cut" label.
fn cutoff_knob_centre(out: &egui::FullOutput) -> egui::Pos2 {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Text(t) if t.galley.text() == "cut" => {
                let label = t.galley.size();
                return egui::pos2(
                    t.pos.x + KnobSize::M.px() / 2.0,
                    t.pos.y + label.y + 4.0 + KnobSize::M.px() / 2.0,
                );
            }
            _ => {}
        }
    }
    panic!("no cut label drawn");
}

#[test]
fn a_double_click_on_cutoff_alternates_between_20_khz_and_c4_and_resets_from_elsewhere() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let at = cutoff_knob_centre(&out);
    let cutoff = h.control("Filter Cutoff");
    assert_eq!(cutoff.value.get(), 20_000.0);
    let double = |h: &mut Harness| {
        h.time += 1.0;
        h.click(at);
        h.click(at);
    };
    double(&mut h);
    assert!((h.control("Filter Cutoff").value.get() - 261.63).abs() < 0.01);
    double(&mut h);
    assert_eq!(h.control("Filter Cutoff").value.get(), 20_000.0);
    h.control("Filter Cutoff").value.set(1_000.0);
    double(&mut h);
    assert_eq!(h.control("Filter Cutoff").value.get(), 20_000.0);
}

/// The LFO -> Osc pane's tables have one entry per plugin value: the
/// Shape pills, the Target entries (Osc 3 with Detune and Width in place
/// of Mod amount) and the
/// Sync divisions.
#[test]
fn the_lfo_tables_follow_the_plugin() {
    let h = Harness::new();
    let entries = |name: &str| h.control(name).max() as usize + 1;
    assert_eq!(entries("Osc LFO Shape"), lfo_pane::shape_pills().len());
    for o in 0..3 {
        let name = format!("Osc {} LFO Target", o + 1);
        assert_eq!(entries(&name), lfo_pane::row_targets(o).len(), "{name}");
    }
    assert_eq!(entries("Osc LFO Division"), lfo_pane::DIVISION_LABELS.len());
    assert_eq!(
        lfo_pane::DIVISION_LABELS[h.control("Osc LFO Division").default() as usize],
        "1/4"
    );
}

/// The four Shape pills sit in one row, and each sets its own value.
#[test]
fn the_shape_pills_are_one_row_and_each_sets_its_value() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    let pills: Vec<egui::Rect> = lfo_pane::shape_pills()
        .iter()
        .map(|p| text_rect(&out, p.label).expect(p.label))
        .collect();
    assert!(pills
        .iter()
        .all(|r| (r.center().y - pills[0].center().y).abs() <= 1.0));
    assert_eq!(h.control("Osc LFO Shape").value.get(), 0.0);
    for (i, rect) in pills.iter().enumerate().rev() {
        h.click(rect.center());
        assert_eq!(h.control("Osc LFO Shape").value.get(), i as f32);
    }
    // One undo step per click: the last one (to TRI) back to SAW.
    assert!(h.undo.undo(&h.handle.controls, None));
    assert_eq!(h.control("Osc LFO Shape").value.get(), 1.0);
}

/// The ropes: none while no target row does something; one per row that
/// does (a target and a depth), a level line across the column gap (from
/// the Osc rows' right edge to the pane's left, `COLUMN_GAP` less the
/// spacing) at the middle of its Osc row, the three one Osc row apart.
#[test]
fn each_heard_target_row_ropes_level_to_the_middle_of_its_osc_row() {
    let mut h = Harness::new();
    let ropes = |out: &egui::FullOutput| {
        let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
        let mut found = Vec::new();
        while let Some(shape) = walk.pop() {
            match shape {
                egui::Shape::Vec(v) => walk.extend(v),
                egui::Shape::LineSegment { points, stroke } if stroke.width == 2.0 => {
                    found.push(points)
                }
                _ => {}
            }
        }
        found.sort_by(|a, b| a[0].y.total_cmp(&b[0].y));
        found
    };
    h.frame(vec![]);
    assert!(ropes(&h.frame(vec![])).is_empty(), "no rope at depth 0");
    for o in 1..=3 {
        parameters::apply_user_edit(h.control(&format!("Osc {o} LFO Target")), 3.0);
        parameters::apply_user_edit(h.control(&format!("Osc {o} LFO Depth")), 50.0);
    }
    let out = h.frame(vec![]);
    let all = ropes(&out);
    assert_eq!(all.len(), 3);
    let left = |text| find_text(&out.shapes, text).expect(text).left();
    assert!(left("level") < all[0][0].x && all[0][1].x < left("PITCH"));
    assert!(left("PITCH") < left("FILTER"), "Osc, Pitch and LFO, Filter");
    for [from, to] in &all {
        assert_eq!(from.y, to.y, "level");
        assert_eq!(to.x, all[0][1].x, "all end at the pane");
        assert!((to.x - from.x - COLUMN_GAP).abs() < 1.0, "across the gap");
    }
    let ys: Vec<f32> = all.iter().map(|r| r[0].y).collect();
    assert!((ys[1] - ys[0] - (ys[2] - ys[1])).abs() < 0.5, "{ys:?}");
    parameters::apply_user_edit(h.control("Osc 2 LFO Depth"), 0.0);
    assert_eq!(
        ropes(&h.frame(vec![])).len(),
        2,
        "a row at depth 0 has no rope"
    );
}

/// Chaos shows on a Block's display: its tops sag (the coupling
/// capacitors' tilt) where the clean block's are flat, and each basic
/// waveform's picture moves away from its clean one (the Triangle least: 0.04 of full scale at 0.8).
#[test]
fn chaos_shows_on_a_basic_waveform_s_display() {
    let top_spread = |t: &scope::StaticTrace| {
        let top = &t.values[8..48];
        let max = top.iter().fold(f32::MIN, |m, &v| m.max(v));
        max - top.iter().fold(f32::MAX, |m, &v| m.min(v))
    };
    let clean = scope::StaticTrace::basic(BasicWave::Block, 0.0);
    let analog = scope::StaticTrace::basic(BasicWave::Block, 0.8);
    assert!(
        top_spread(&clean) < 0.01,
        "clean top {}",
        top_spread(&clean)
    );
    assert!(
        top_spread(&analog) > 0.1,
        "analog top {}",
        top_spread(&analog)
    );
    for wave in [
        BasicWave::Sine,
        BasicWave::Triangle,
        BasicWave::Block,
        BasicWave::Saw,
        BasicWave::SawBlock,
    ] {
        let a = scope::StaticTrace::basic(wave, 0.0);
        let b = scope::StaticTrace::basic(wave, 0.8);
        let moved = a
            .values
            .iter()
            .zip(&b.values)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f32::max);
        assert!(moved > 0.03, "{wave:?} moved {moved}");
    }
}

/// Each target row is one line: the oscillator's name, the target dropdown and the depth knob
/// share one vertical centre (Bram, 2026-11-05; `src/ui/CLAUDE.md` lesson 26).
#[test]
fn each_target_row_centres_its_name_dropdown_and_knob_on_one_line() {
    let mut h = Harness::new();
    h.frame(vec![]);
    h.frame(vec![]);
    for o in 0..3 {
        let rects: [egui::Rect; 3] = h
            .ctx
            .data(|d| d.get_temp(egui::Id::new(("lfo_target_row_probe", o))))
            .expect("the row was drawn");
        let centre = rects[2].center().y;
        for r in &rects {
            assert!(r.is_positive(), "row {o}: {rects:?}");
            assert!(
                (r.center().y - centre).abs() <= 0.5,
                "row {o}: centres {:?}",
                rects.map(|r| r.center().y)
            );
        }
    }
}

/// A target row lights (and gets its line) only when something can move: the depth is not 0 and
/// the knob has room in its direction, a Mod amt route has a type, a Detune or Width row has a
/// stack of 2 voices or more.
#[test]
fn a_target_row_lights_only_when_something_can_move() {
    let h = Harness::new();
    // (the row's Osc, its target, params set first, depth, lit)
    type Case = (
        usize,
        &'static str,
        &'static [(&'static str, f32)],
        f32,
        bool,
    );
    let table: [Case; 17] = [
        (0, "Level", &[("Osc 1 Level", 1.0)], 50.0, false),
        (0, "Level", &[("Osc 1 Level", 1.0)], -50.0, true),
        (0, "Level", &[("Osc 1 Level", 0.5)], 50.0, true),
        (0, "Level", &[("Osc 1 Level", 0.5)], 0.0, false),
        (0, "Chaos", &[("Osc 1 Freedom", 0.0)], -50.0, false),
        (0, "Chaos", &[("Osc 1 Freedom", 0.0)], 50.0, true),
        (
            0,
            "Mod amt",
            &[("Mod Osc 1 -> Osc 2 Type", 0.0)],
            50.0,
            false,
        ),
        (
            0,
            "Mod amt",
            &[("Mod Osc 1 -> Osc 2 Type", 1.0)],
            50.0,
            true,
        ),
        (
            0,
            "Mod amt",
            &[
                ("Mod Osc 1 -> Osc 2 Type", 1.0),
                ("Mod Osc 1 -> Osc 2 Amount", 1.0),
            ],
            50.0,
            false,
        ),
        (0, "Fine", &[], 0.0, false),
        (
            2,
            "Width",
            &[("Osc 3 Unison Voices", 3.0), ("Osc 3 Unison Width", 100.0)],
            50.0,
            false,
        ),
        (
            2,
            "Width",
            &[("Osc 3 Unison Voices", 3.0), ("Osc 3 Unison Width", 100.0)],
            -50.0,
            true,
        ),
        (
            2,
            "Width",
            &[("Osc 3 Unison Voices", 1.0), ("Osc 3 Unison Width", 50.0)],
            50.0,
            false,
        ),
        (
            2,
            "Width",
            &[("Osc 3 Unison Voices", 3.0), ("Osc 3 Unison Width", 50.0)],
            50.0,
            true,
        ),
        (
            2,
            "Detune",
            &[("Osc 3 Unison Voices", 1.0), ("Osc 3 Unison Detune", 10.0)],
            50.0,
            false,
        ),
        (
            2,
            "Detune",
            &[("Osc 3 Unison Voices", 2.0), ("Osc 3 Unison Detune", 10.0)],
            50.0,
            true,
        ),
        (
            2,
            "Detune",
            &[("Osc 3 Unison Voices", 2.0), ("Osc 3 Unison Detune", 0.0)],
            -50.0,
            false,
        ),
    ];
    for (o, label, set, depth, lit) in table {
        for (name, value) in set {
            parameters::apply_user_edit(h.control(name), *value);
        }
        assert_eq!(
            super::lfo_pane::row_moves(&h.handle.controls, o, label, depth),
            lit,
            "Osc {} {label} at depth {depth} after {set:?}",
            o + 1
        );
    }
}

/// The Filter pane's LFO row is titled "Filter LFO", as the plugin names
/// the module of its params (the Generic tab's heading).
#[test]
fn the_filter_pane_s_lfo_row_reads_filter_lfo() {
    let mut h = Harness::new();
    h.frame(vec![]);
    let out = h.frame(vec![]);
    assert!(
        text_rect(&out, FILTER_LFO_TITLE).is_some(),
        "the row's title"
    );
    assert_eq!(FILTER_LFO_TITLE, "Filter LFO");
    for name in ["Filter LFO Rate", "Filter LFO Depth"] {
        assert_eq!(&*h.control(name).meta().module, FILTER_LFO_TITLE, "{name}");
    }
}

/// The paths drawn inside `screen`: an oscillator display's trace.
fn traces_in(out: &egui::FullOutput, screen: egui::Rect) -> Vec<Vec<egui::Pos2>> {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    let mut found = Vec::new();
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Path(p) if p.points.iter().all(|q| screen.expand(1.0).contains(*q)) => {
                found.push(p.points);
            }
            egui::Shape::LineSegment { points, .. }
                if points.iter().all(|q| screen.expand(1.0).contains(*q)) =>
            {
                found.push(points.to_vec());
            }
            _ => {}
        }
    }
    found
}

#[test]
fn an_oscillator_display_draws_the_heard_freedom_and_returns_to_the_set_one() {
    use crate::atomic_value::{with_shown_block, LANE_ADJUST};
    let mut h = Harness::new();
    h.control("Osc 1 Waveform").value.set(2.0);
    let freedom = h.control("Osc 1 Freedom").clone();
    freedom.value.set(0.0);
    freedom.heard.set_lanes(LANE_ADJUST);
    freedom.heard.stamp(&freedom.value, 10, 0.8);
    let screen = h.settled().screens[0];
    let trace = |h: &mut Harness, block: u64| {
        with_shown_block(block, || {
            h.frame(vec![]);
            traces_in(&h.frame(vec![]), screen)
        })
    };
    let at_base = trace(&mut h, 10_000);
    let heard = trace(&mut h, 10);
    let later = trace(&mut h, 10_000);
    freedom.value.set(0.8);
    let at_heard = trace(&mut h, 10_000);
    assert!(!at_base.is_empty(), "a trace is drawn");
    assert_ne!(heard, at_base, "the freedom moved the picture");
    assert_eq!(heard, at_heard, "to the heard freedom's picture");
    assert_eq!(later, at_base, "back at the set freedom");
}

/// Every painted `text` in `out`, top to bottom.
fn text_rects(out: &egui::FullOutput, text: &str) -> Vec<egui::Rect> {
    let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
    let mut found = Vec::new();
    while let Some(shape) = walk.pop() {
        match shape {
            egui::Shape::Vec(v) => walk.extend(v),
            egui::Shape::Text(t) if t.galley.text() == text => {
                found.push(egui::Rect::from_min_size(
                    t.pos + t.galley.rect.min.to_vec2(),
                    t.galley.size(),
                ));
            }
            _ => {}
        }
    }
    found.sort_by(|a, b| a.top().total_cmp(&b.top()));
    found
}

/// Each oscillator row reads left to right: a large level, the display, step over fine, then
/// atk dec over sus rel, mid knobs on two lines shared by both grids, at the same columns in every
/// row at one row pitch; each envelope knob edits its own oscillator's parameter alone (no
/// tension is on it), as one undo step.
#[test]
fn each_osc_row_reads_level_display_step_over_fine_then_a_two_by_two_envelope() {
    let mut h = Harness::new();
    let out = {
        h.frame(vec![]);
        h.frame(vec![])
    };
    let screens = drawn(&out).screens;
    let level = text_rects(&out, "level");
    let [step, atk, dec] = ["step", "atk", "dec"].map(|l| text_rects(&out, l));
    let [fine, sus, rel] = ["fine", "sus", "rel"].map(|l| text_rects(&out, l));
    let (upper, lower) = ([&step, &atk, &dec], [&fine, &sus, &rel]);
    for labels in upper.into_iter().chain(lower).chain([&level]) {
        assert_eq!(labels.len(), 3, "one label per oscillator row");
    }
    let circles: Vec<(egui::Pos2, f32)> = {
        let mut walk: Vec<egui::Shape> = out.shapes.iter().map(|c| c.shape.clone()).collect();
        let mut found = Vec::new();
        while let Some(shape) = walk.pop() {
            match shape {
                egui::Shape::Vec(v) => walk.extend(v),
                egui::Shape::Circle(c) if c.fill == egui::Color32::BLACK => {
                    found.push((c.center, c.radius))
                }
                _ => {}
            }
        }
        found
    };
    // Text snaps to whole pixels, so label centres differ by up to a pixel.
    let near = |a: f32, b: f32| (a - b).abs() < 1.0;
    // The face nearest under a label (a knob is several circles: the biggest).
    let face = |label: egui::Rect| {
        circles
            .iter()
            .copied()
            .filter(|(c, _)| near(c.x, label.center().x) && c.y > label.bottom())
            .min_by(|a, b| a.0.y.total_cmp(&b.0.y).then(b.1.total_cmp(&a.1)))
            .expect("a knob under its label")
    };
    for row in 0..3 {
        let screen = screens[row];
        assert!(level[row].right() < screen.left(), "left of the display");
        assert!(step[row].right() < atk[row].left(), "step before atk");
        let (centre, radius) = face(level[row]);
        assert!((radius - KnobSize::L.px() / 2.0).abs() < 2.0, "{radius}");
        let middle = (level[row].top() + centre.y + radius) / 2.0;
        assert!((middle - screen.center().y).abs() < 10.0, "centred");
        for (col, (top, bottom)) in upper.iter().zip(lower).enumerate() {
            let (top, bottom) = (top[row], bottom[row]);
            assert!(
                near(top.center().x, bottom.center().x),
                "column {col} aligned"
            );
            assert!(bottom.top() > top.bottom(), "two lines");
            assert!(
                near(top.center().x, upper[col][0].center().x),
                "same column in every row"
            );
        }
        for line in [upper.map(|t| t[row]), lower.map(|e| e[row])] {
            assert!(
                line.iter().all(|l| near(l.center().y, line[0].center().y)),
                "one line"
            );
            assert!(
                line.windows(2).all(|w| w[0].right() < w[1].left()),
                "left to right"
            );
        }
    }
    let pitch = |i: usize| atk[i + 1].top() - atk[i].top();
    assert!(
        (pitch(0) - pitch(1)).abs() < 0.5,
        "the rows share one height"
    );

    let names: Vec<String> = (1..=3)
        .flat_map(|n| {
            [
                "Attack",
                "Attack Tension",
                "Decay",
                "Decay Tension",
                "Sustain",
                "Release",
            ]
            .into_iter()
            .chain(["Release Tension"])
            .map(move |p| format!("Osc {n} {p}"))
        })
        .collect();
    let knobs = [
        (&atk, "Attack"),
        (&dec, "Decay"),
        (&sus, "Sustain"),
        (&rel, "Release"),
    ];
    for (row, n) in (1..=3).enumerate() {
        for (labels, param) in knobs {
            let label = labels[row];
            let (centre, _) = face(label);
            let name = format!("Osc {n} {param}");
            let control = h.control(&name);
            let up = control.value.get() < (control.min() + control.max()) / 2.0;
            let before: Vec<f32> = names.iter().map(|p| h.control(p).value.get()).collect();
            h.drag(
                centre,
                centre + egui::vec2(0.0, if up { -30.0 } else { 30.0 }),
            );
            let changed: Vec<&String> = names
                .iter()
                .zip(&before)
                .filter(|(p, b)| h.control(p).value.get() != **b)
                .map(|(p, _)| p)
                .collect();
            assert_eq!(changed, [&name], "a drag on row {n}'s {param} knob");
            let controls = &h.handle.controls;
            assert!(h.undo.undo(controls, None), "{name}: one step");
            assert_eq!(
                h.control(&name).value.get(),
                before[names.iter().position(|p| *p == name).unwrap()]
            );
        }
    }
}

/// `osc_used`, with Osc 1's own level down in every case.
#[test]
fn an_oscillator_is_used_when_its_level_its_lfo_row_or_its_mod_chain_can_be_heard() {
    let h = Harness::new();
    let (osc_3, lfo) = (("Osc 3 Level", 1.0), ("Osc 3 LFO Target", 2.0));
    let (fm, am) = (
        ("Mod Osc 1 -> Osc 2 Type", 1.0),
        ("Mod Osc 2 -> Osc 3 Type", 2.0),
    );
    type Case<'a> = (&'a [(&'a str, f32)], [bool; 3]);
    let cases: [Case; 6] = [
        (&[("Osc 3 LFO Depth", 10.0)], [false, false, false]),
        (&[("Osc 2 Level", 0.5)], [false, true, false]),
        (&[lfo, ("Osc 3 LFO Depth", 10.0)], [false, false, true]),
        (&[lfo, ("Osc 3 LFO Depth", -10.0)], [false, false, false]),
        (&[osc_3, fm, am], [true, true, true]),
        (&[osc_3, fm], [false, false, true]),
    ];
    for (settings, expected) in cases {
        for control in &h.handle.controls {
            control.value.set(control.default());
        }
        for &(name, value) in [("Osc 1 Level", 0.0)].iter().chain(settings) {
            h.control(name).value.set(value);
        }
        let used = [1, 2, 3].map(|o| osc_used(&h.handle.controls, o));
        assert_eq!(used, expected, "{settings:?}");
    }
}

/// An unused chaos display asks for no frames and steps no generator, yet shows a muted trace.
#[test]
fn an_unused_chaos_display_is_muted_and_still() {
    let mut h = Harness::new();
    h.control("Osc 1 Waveform").value.set(5.0); // Rössler
    h.control("Osc 1 Level").value.set(0.0);
    let screen = h.settled().screens[0];
    let cell = h.scope_cell(1);
    let points = || cell.lock().unwrap().as_ref().map(ChaosScope::points_made);
    let made = points().expect("run once");
    let out = h.frame(vec![]);
    let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay > std::time::Duration::from_secs(1), "{delay:?}");
    assert_eq!(points(), Some(made));
    // The newest segment of the trace is drawn in the trace's own colour.
    let muted = h.ctx.global_style().visuals.weak_text_color();
    assert!(out.shapes.iter().any(|c| {
        matches!(&c.shape, egui::Shape::LineSegment { points, stroke }
            if stroke.color == muted && points.iter().all(|p| screen.contains(*p)))
    }));
}
