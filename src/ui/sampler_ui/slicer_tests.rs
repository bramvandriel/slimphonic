//! Test-only: the Sampler panel's Slicer through real frames: the mode toggle, the two lower
//! rows' one size, and (on a real app's Sampler track, the committed `sampler.clap`, its editor
//! window drawn as the app draws it) the Slicing and Play panes, their undo, the Status bar
//! lines, the marker snap on the plugin's onsets and the window's Ctrl+Z order; the slices
//! drawn and edited on the waveform.

use super::panel_tests::{
    button, knob_under, marker_at_height, plates, text, waveform_frame, Harness,
};
use super::*;
use crate::edit_history::GestureEdge;
use crate::ui::panel_probe::{find_text, knob_beside};
use crate::ui::widgets::{is_black_key, BLACK_KEY, WHITE_KEY};
use crate::SlimphonicApp;
use sample_asset::{BeatGrid, SliceMethod, SliceTable};

/// The lower row's plates, left to right.
fn lower_plates(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    plates(shapes)[5..].to_vec()
}

/// Both lower rows: panes of one height ending at one floor, and the panel keeps its
/// size in both modes, the size `measure_panel_size` gives.
#[test]
fn the_lower_rows_share_one_height_and_the_panel_one_size_in_both_modes() {
    let mut h = Harness::new();
    let mut seen = Vec::new();
    for mode in [0.0, 1.0] {
        h.set("Mode", mode);
        let (out, _) = h.run(Vec::new());
        let lower = lower_plates(&out.shapes);
        let heights: Vec<f32> = lower.iter().map(|r| r.height()).collect();
        assert!(
            heights.iter().all(|x| (x - heights[0]).abs() < 0.5),
            "{heights:?}"
        );
        let size = {
            let mut cache = WaveformCache::default();
            let ctx = crate::fonts::context();
            let mut size = egui::Vec2::ZERO;
            let (handle, track) = (&h.handle, &h.track);
            crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    size = draw_panel(
                        ui,
                        handle,
                        track,
                        &mut cache,
                        120.0,
                        Default::default(),
                        |_, _| None,
                    )
                    .0;
                });
            });
            size
        };
        let titles: Vec<&str> = if mode == 0.0 {
            vec!["KEYS", "LOOP"]
        } else {
            vec!["SLICING", "SLICE", "PLAY"]
        };
        for title in titles {
            text(&out.shapes, title);
        }
        seen.push((
            lower[0].top(),
            lower[0].bottom(),
            lower.last().unwrap().right(),
            size,
        ));
    }
    assert_eq!(seen[0], seen[1], "the lower row and the panel do not move");
    let measured = measure_panel_size()
        - egui::Vec2::splat(crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN);
    assert!(
        (measured - seen[0].3).length() < 0.5,
        "{measured:?} vs {:?}",
        seen[0].3
    );
    // The Stretch pane (the top row's tallest) is Length, Keep onsets and the file-tempo line:
    // 20 px lower than with the Tempo field, ÷2/×2 and the Bars row, and as wide.
    assert!(
        (seen[0].3 - egui::vec2(791.0, 493.1)).length() < 0.5,
        "the panel is {:?}",
        seen[0].3
    );
    let width = seen[0].3.x;
    assert!(width <= 792.0, "the panel grew to {width}");
}

/// Without a sample the Slicer pill does nothing; with one it switches the Mode.
#[test]
fn the_slicer_pill_is_inactive_without_a_sample() {
    for (mut h, mode) in [(Harness::new(), 0.0), (Harness::loaded(), 1.0)] {
        let shapes = h.shapes();
        h.click(text(&shapes, "Slicer").center());
        assert_eq!(h.get("Mode"), mode);
    }
}

/// Keys keep tempo lives in the Keys pane, which Slicer mode swaps for its own row: a slice
/// voice never keeps the song's tempo, so the pill is not drawn there.
#[test]
fn keys_keep_tempo_is_drawn_in_playback_only() {
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    let shapes = h.shapes();
    h.click(text(&shapes, "Keep tempo").center());
    assert_eq!(h.get("Keys Keep Tempo"), 1.0, "live in Playback");
    h.set("Mode", 1.0);
    assert!(find_text(&h.shapes(), "Keep tempo").is_none());
}

/// A Sampler track playing a temporary mono WAV with its editor window open, drawn as the
/// app draws its instrument windows; the file goes with the rig.
struct Rig {
    ctx: egui::Context,
    app: SlimphonicApp,
    idx: usize,
    wav: std::path::PathBuf,
    time: f64,
    modifiers: egui::Modifiers,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// The last frame's repaint request (an embedded window's is the root's).
    repaint_delay: std::time::Duration,
}

impl Rig {
    fn new(tag: &str, samples: &[f32]) -> Self {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        // A counter too: two tests may share a tag, and they now run side by side.
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_slicer_panel_{tag}_{}_{n}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&wav, 1, 48_000, samples).unwrap();
        app.load_wav_as_sampler(idx, &wav);
        app.tracks[idx].view.show_editor = true;
        let mut rig = Self {
            ctx,
            app,
            idx,
            wav,
            time: 1.0,
            modifiers: egui::Modifiers::NONE,
            shapes: Vec::new(),
            repaint_delay: std::time::Duration::MAX,
        };
        rig.idle();
        rig
    }

    /// Two seconds at 0.5, at 120 BPM.
    fn plain(tag: &str) -> Self {
        let rig = Self::new(tag, &[0.5; 96_000]);
        rig.control("Sample Tempo").value.set(120.0);
        rig
    }

    /// In Slicer mode, through its pill.
    fn slicer(tag: &str) -> Self {
        let mut rig = Self::plain(tag);
        rig.click_text("Slicer");
        assert!(rig.control("Mode").value.get() >= 0.5);
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.01;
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
        let app = &mut self.app;
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = ui.ctx().clone();
            app.any_gui_destroyed_at = Some(1.0);
            app.draw_instrument_windows(&ctx);
        });
        self.repaint_delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        self.shapes = out.shapes;
    }

    fn idle(&mut self) {
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    fn at(&self, label: &str) -> egui::Rect {
        find_text(&self.shapes, label).unwrap_or_else(|| panic!("no {label:?} drawn"))
    }

    fn has(&self, label: &str) -> bool {
        find_text(&self.shapes, label).is_some()
    }

    fn click_at(&mut self, at: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(at, true)]);
        self.frame(vec![button(at, false)]);
        self.idle();
    }

    fn click_text(&mut self, label: &str) {
        let at = self.at(label).center();
        self.click_at(at);
    }

    fn right_click(&mut self, at: egui::Pos2) {
        let secondary = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![secondary(true)]);
        self.frame(vec![secondary(false)]);
        self.idle();
    }

    /// A primary drag from `from` by `delta`, a frame per step.
    fn drag(&mut self, from: egui::Pos2, delta: egui::Vec2) {
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.frame(vec![button(from, true)]);
        for step in 1..=4 {
            let at = from + delta * (step as f32 / 4.0);
            self.frame(vec![egui::Event::PointerMoved(at)]);
        }
        self.frame(vec![button(from + delta, false)]);
        self.idle();
    }

    /// The knob right of `label` (a label-left row), dragged up by `dy` points.
    fn turn_beside(&mut self, label: &str, dy: f32) {
        let knob = knob_beside(&self.shapes, self.at(label))
            .expect("a knob beside the label")
            .center();
        self.drag(knob, egui::vec2(0.0, -dy));
    }

    fn turn_under(&mut self, label: egui::Rect, dy: f32) {
        let knob = knob_under(&self.shapes, label).center();
        self.drag(knob, egui::vec2(0.0, -dy));
    }

    /// The topmost `label` drawn: the Output pane's "Gain" over the Slice pane's.
    fn at_top(&self, label: &str) -> egui::Rect {
        let mut found: Option<egui::Rect> = None;
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    if t.galley.text() == label && found.is_none_or(|f| rect.top() < f.top()) {
                        found = Some(rect);
                    }
                }
            });
        }
        found.unwrap_or_else(|| panic!("no {label:?} drawn"))
    }

    fn key(&mut self, key: egui::Key) {
        self.modifiers = egui::Modifiers::COMMAND;
        self.frame(vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
        self.modifiers = egui::Modifiers::NONE;
        self.idle();
    }

    fn control(&self, name: &str) -> &crate::effects::EffectControl {
        let crate::InstrumentSlot::Plugin(h) = &self.app.tracks[self.idx].slot else {
            panic!("no plugin");
        };
        find_control(&h.controls, name).unwrap()
    }

    fn id(&self) -> u64 {
        self.app.tracks[self.idx].id
    }

    fn table(&self) -> SliceTable {
        self.app.tracks[self.idx]
            .track
            .sampler_slice_table()
            .unwrap()
    }

    fn slices(&self) -> crate::clap_host::SamplerSlices {
        self.app.tracks[self.idx].track.sampler_slices().unwrap()
    }

    fn edit(&mut self, edit: impl FnOnce(&mut SliceTable)) {
        let id = self.id();
        assert!(self.app.edit_slice_table(id, GestureEdge::Instant, edit));
        self.idle();
    }

    fn steps(&self) -> usize {
        self.app.undo.undo_stack.len()
    }

    /// The text drawn right of `label` on its line.
    fn text_right_of(&self, label: &str) -> (String, egui::Rect) {
        let left = self.at(label);
        let mut best: Option<(String, egui::Rect)> = None;
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    let same_line = (rect.center().y - left.center().y).abs() < 3.0;
                    let nearer = best.as_ref().is_none_or(|b| rect.left() < b.1.left());
                    if same_line && rect.left() > left.right() && nearer {
                        best = Some((t.galley.text().to_string(), rect));
                    }
                }
            });
        }
        best.unwrap_or_else(|| panic!("nothing right of {label:?}"))
    }
}

impl Rig {
    /// The panel's copy of the plugin's onsets, once found: blocks render meanwhile, as the
    /// plugin's search answers on a later pass.
    fn wait_for_onsets(&mut self) -> Vec<sample_asset::OnsetPoint> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let cached = self.app.tracks[self.idx]
                .view
                .sampler_waveform_cache
                .onsets
                .clone();
            if let Some(onsets) = cached {
                return onsets;
            }
            assert!(std::time::Instant::now() < deadline, "never found");
            self.render(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.idle();
        }
    }

    /// `blocks` blocks of 256 frames through the track.
    fn render(&self, blocks: usize) {
        for _ in 0..blocks {
            let mut out = vec![0.0f32; 512];
            self.app.tracks[self.idx]
                .track
                .render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
        }
    }
}

/// Two seconds of silence with a decaying click of `level` at each `(fraction, level)`.
fn clicks(at: &[(f32, f32)]) -> Vec<f32> {
    let mut samples = vec![0.0f32; 96_000];
    for &(fraction, level) in at {
        let at = (fraction * 96_000.0) as usize;
        for k in 0..144 {
            samples[at + k] = if k % 2 == 0 { level } else { -level } * (1.0 - k as f32 / 144.0);
        }
    }
    samples
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.wav).ok();
    }
}

fn set_method(method: SliceMethod) -> impl FnOnce(&mut SliceTable) {
    move |table| {
        table.set_method(method);
        // A table that starts Manual has no proposals left to show.
        table.claim_shown(&[]);
    }
}

fn knobs(change: impl FnOnce(&mut sample_asset::SliceKnobs)) -> impl FnOnce(&mut SliceTable) {
    move |table| {
        let mut knobs = table.knobs();
        change(&mut knobs);
        table.set_knobs(knobs);
    }
}

/// Every method shows its own controls and none of another's.
#[test]
fn each_method_shows_only_its_controls() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("methods");
        let tempos = |rig: &Rig| {
            rig.shapes
                .iter()
                .filter(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == LENGTH_LABEL),
                )
                .count()
        };
        let stretch_tempos = tempos(&rig);
        for (label, method, shown) in [
            ("Divisions", SliceMethod::Divisions, "Count"),
            ("Beats", SliceMethod::Beats, "1/16"),
            ("Onsets", SliceMethod::Onsets, "Sensitivity"),
            ("Manual", SliceMethod::Manual, ""),
        ] {
            rig.click_text(label);
            assert_eq!(rig.table().method(), method);
            for other in ["Count", "1/16", "Sensitivity", "Min length"] {
                let expected = other == shown || (shown == "Sensitivity" && other == "Min length");
                assert_eq!(rig.has(other), expected, "{other} under {label}");
            }
            let beats = method == SliceMethod::Beats;
            assert_eq!(
                tempos(&rig),
                stretch_tempos + usize::from(beats),
                "the Length beside the grid only under Beats"
            );
        }
    });
}

/// Every method's controls start level with the first method pill, under the heading's rule,
/// and the Slicing pane keeps its size (the panes right of it stay put) whatever the method.
#[test]
fn every_methods_controls_start_beside_the_first_pill_and_the_pane_keeps_its_size() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("methods_top");
        let mut panes = Vec::new();
        // Only Beats' dropdown text sits a little off its row's centre line; the knob rows do not.
        for (method, first, slack) in [
            ("Divisions", "Count", 0.5),
            ("Beats", "1/16", 3.0),
            ("Onsets", "Sensitivity", 0.5),
        ] {
            rig.click_text(method);
            let (pill, control) = (rig.at("Divisions"), rig.at(first));
            assert!(
                (control.center().y - pill.center().y).abs() < slack
                    && control.left() > pill.right(),
                "{first} is not in the first pill's row: {control:?} {pill:?}"
            );
            panes.push((
                rig.at("SLICE").min,
                rig.at("Send to Drum Kit").min,
                control.center().y,
            ));
        }
        for pane in &panes[1..] {
            assert_eq!(pane.0, panes[0].0, "the Slice pane stays where it is");
            assert_eq!(pane.1, panes[0].1, "the row keeps its height");
            assert!((pane.2 - panes[0].2).abs() < 3.0, "one y: {panes:?}");
        }
    });
}

/// A Sensitivity drag changes the table, one undo step for the whole drag.
#[test]
fn a_sensitivity_drag_changes_the_table_in_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("sensitivity");
        assert_eq!(rig.table().method(), SliceMethod::Onsets);
        // The plugin's own base key lands when its onsets do: compare the knobs.
        let before = rig.table().knobs();
        let steps = rig.steps();
        rig.turn_beside("Sensitivity", 40.0);
        let after = rig.table().knobs().sensitivity;
        assert!(after > before.sensitivity, "{after}");
        assert_eq!(rig.steps(), steps + 1, "one step for the drag");
        rig.app.undo();
        assert_eq!(rig.table().knobs(), before);
    });
}

/// A Count turn sets the divisions the plugin plays.
#[test]
fn a_count_change_sets_the_divisions() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("count");
        rig.click_text("Divisions");
        assert_eq!(rig.slices().slices.len(), 16);
        let steps = rig.steps();
        rig.turn_beside("Count", -40.0);
        let count = rig.table().knobs().count;
        assert!(count < 16, "{count}");
        assert_eq!(rig.slices().slices.len(), usize::from(count));
        assert_eq!(rig.steps(), steps + 1);
    });
}

/// On five seconds at 120 BPM a 1/32 grid would cut 80 slices: its entry is inert, 1/8's
/// is not.
#[test]
fn grid_entries_past_64_slices_are_inactive() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("grid", &[0.5; 240_000]);
        rig.control("Sample Tempo").value.set(120.0);
        rig.click_text("Slicer");
        rig.click_text("Beats");
        rig.click_text("1/16");
        rig.click_text("1/32");
        assert_eq!(
            rig.table().knobs().grid,
            BeatGrid::Sixteenth,
            "1/32 is inert"
        );
        if !rig.has("1/8") {
            rig.click_text("1/16");
        }
        rig.click_text("1/8");
        assert_eq!(rig.table().knobs().grid, BeatGrid::Eighth);
    });
}

/// Manual alone converts nothing: the way there and back through the pills leaves the table
/// as it was, one undo step per switch; a placed point then makes the shown slices manual.
#[test]
fn switching_to_manual_and_back_leaves_no_manual_slice() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("manual");
        rig.click_text("Divisions");
        rig.edit(knobs(|k| k.count = 8));
        let (shown, table, steps) = (rig.starts(), rig.table(), rig.steps());
        rig.click_text("Manual");
        assert_eq!(rig.table().method(), SliceMethod::Manual);
        assert_eq!((rig.starts(), rig.steps()), (shown.clone(), steps + 1));
        assert!(rig.table().manual_points().is_empty());
        rig.click_text("Divisions");
        assert_eq!((rig.table(), rig.steps()), (table, steps + 2));

        rig.click_text("Manual");
        rig.double_click_at(rig.on_plot(0.6, 0.5));
        assert_eq!(rig.table().manual_points().len(), shown.len() + 1);
    });
}

/// The first Move or Delete in untouched Manual turns every shown slice into a manual point,
/// then moves or removes only the one asked for.
#[test]
fn the_first_move_or_delete_in_untouched_manual_claims_every_shown_slice() {
    use crate::controls::RmbAction;
    crate::settings::with_temp_config_home(|| {
        crate::controls::with_scheme(scheme_with(RmbAction::Delete), || {
            for delete in [false, true] {
                let mut rig = Rig::slicer("claim");
                rig.edit(divisions(4));
                rig.click_text("Manual");
                let shown = rig.starts();
                let line = rig.line_of(3);
                if delete {
                    rig.right_click(line);
                } else {
                    rig.drag(line, egui::vec2(40.0, 0.0));
                }
                let table = rig.table();
                let points: Vec<f32> = table.manual_points().iter().map(|p| p.position).collect();
                assert_eq!(table.proposal_method(), SliceMethod::Manual);
                assert_eq!(
                    points.len(),
                    shown.len() - usize::from(delete),
                    "{points:?}"
                );
                assert!(!points.contains(&0.5), "{points:?}");
                for kept in shown.iter().filter(|s| **s != 0.5) {
                    assert!(points.contains(kept), "{kept} in {points:?}");
                }
                if !delete {
                    let expected = 0.5 + 40.0 / rig.plot().width();
                    assert!(
                        points.iter().any(|p| (p - expected).abs() < 0.01),
                        "{points:?}"
                    );
                }
            }
        });
    });
}

/// With Reverse on, the switch to Slicer flips Play Start and Play End so the same audio
/// stays selected, and one Ctrl+Z takes back the switch and the flip together.
#[test]
fn the_mode_flip_with_reverse_on_keeps_the_same_audio_in_one_gesture() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::plain("flip");
        rig.control("Reverse").value.set(1.0);
        rig.control("Play Start").value.set(0.25);
        rig.control("Play End").value.set(0.5);
        rig.idle();
        rig.click_text("Slicer");
        let get = |rig: &Rig, name: &str| rig.control(name).value.get();
        assert_eq!(get(&rig, "Mode"), 1.0);
        assert_eq!(
            (get(&rig, "Play Start"), get(&rig, "Play End")),
            (0.5, 0.75)
        );
        rig.key(egui::Key::Z);
        assert_eq!(get(&rig, "Mode"), 0.0);
        assert_eq!(
            (get(&rig, "Play Start"), get(&rig, "Play End")),
            (0.25, 0.5)
        );
    });
}

/// The base key field shows the resolved key, a drag sets it, a right-click hands it back to
/// the plugin, which picks the same key again.
#[test]
fn the_base_key_field_shows_sets_and_picks_again() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("base");
        rig.click_text("Divisions");
        let auto = rig.slices().base_key;
        let (shown, field) = rig.text_right_of("Base");
        assert_eq!(shown, crate::midi_clip::note_name_in_key(auto, None));
        rig.drag(field.center(), egui::vec2(40.0, 0.0));
        let set = rig.table().base_key().unwrap();
        assert!(set > auto, "{set} after {auto}");
        assert_eq!(rig.slices().base_key, set);
        assert_eq!(
            rig.text_right_of("Base").0,
            crate::midi_clip::note_name_in_key(set, None)
        );
        let field = rig.text_right_of("Base").1;
        rig.right_click(field.center());
        assert_eq!(rig.slices().base_key, auto, "picked again");
    });
}

/// White keys only sets the table's mapping, and back.
#[test]
fn white_keys_only_sets_the_tables_mapping() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("white");
        assert!(!rig.table().white_keys());
        rig.click_text("White keys only");
        assert!(rig.table().white_keys());
        rig.click_text("White keys only");
        assert!(!rig.table().white_keys());
    });
}

/// Trigger, Voices and Play through write their params.
#[test]
fn trigger_voices_and_play_through_write_their_params() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("play");
        let get = |rig: &Rig, name: &str| rig.control(name).value.get();
        assert_eq!(get(&rig, "Slice Voices"), 0.0, "Poly by default");
        for (label, name, value) in [
            ("Gate", "Slice Trigger", 1.0),
            ("One-shot", "Slice Trigger", 0.0),
            ("Mono", "Slice Voices", 1.0),
            ("Poly", "Slice Voices", 0.0),
            ("Play through", "Play Through", 1.0),
        ] {
            rig.click_text(label);
            assert_eq!(get(&rig, name), value, "{label}");
        }
    });
}

/// The Status bar says slices left out over 64 and slices above key 127 once per change.
#[test]
fn the_status_bar_says_each_left_out_count_once_per_change() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("status", &[0.5; 240_000]);
        rig.control("Sample Tempo").value.set(120.0);
        rig.click_text("Slicer");
        rig.app.status.clear();
        rig.edit(set_method(SliceMethod::Beats));
        rig.edit(knobs(|k| k.grid = BeatGrid::ThirtySecond));
        let over = rig.slices().over_max;
        assert!(over > 0);
        let said = rig.app.status.text().unwrap_or_default().to_string();
        assert!(
            said.contains(&format!("{over} slices past the 64")),
            "{said:?}"
        );
        rig.app.status.clear();
        rig.idle();
        assert_eq!(rig.app.status.text(), None, "said once, not every frame");

        rig.edit(set_method(SliceMethod::Divisions));
        rig.edit(knobs(|k| k.count = 8));
        rig.app.status.clear();
        rig.edit(|t| t.set_base_key(Some(124)));
        let keyless = rig.slices().keys_over_127;
        assert_eq!(keyless, 4);
        let said = rig.app.status.text().unwrap_or_default().to_string();
        assert!(said.contains("4 slices lie above key 127"), "{said:?}");
        rig.app.status.clear();
        rig.idle();
        assert_eq!(rig.app.status.text(), None);
    });
}

/// In Playback the dragged Play Start snaps to the plugin's onsets, mirrored while the
/// whole-sample Reverse plays the sample backwards.
#[test]
fn the_playback_marker_snap_reads_the_plugins_onsets_mirrored_under_reverse() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("snap", &clicks(&[(0.2, 0.9), (0.6, 0.9)]));
        let onsets = rig.wait_for_onsets();
        let nearest = |to: f32| {
            onsets
                .iter()
                .map(|o| o.position)
                .min_by(|a, b| (a - to).abs().total_cmp(&(b - to).abs()))
                .unwrap()
        };
        let second = nearest(0.6);
        assert!((second - 0.6).abs() < 0.01, "{onsets:?}");
        for (reverse, target) in [(0.0, second), (1.0, 1.0 - second)] {
            rig.control("Reverse").value.set(reverse);
            rig.control("Play Start").value.set(0.0);
            rig.idle();
            let plot = waveform_frame(&rig.shapes);
            let from = marker_at_height(&rig.shapes, 0.0, 0.25);
            // 4 px short of the onset: inside its 6 px snap radius.
            let to = plot.left() + target * plot.width() - 1.0;
            rig.drag(from, egui::vec2(to - from.x, 0.0));
            let start = rig.control("Play Start").value.get();
            assert!((start - target).abs() < 1e-4, "{start} for {target}");
        }
    });
}

/// In the Sampler's window Ctrl+Z undoes the newest edit, a knob (the window's parameter
/// undo) or a slice table edit (an app step), newest first; Ctrl+Y redoes in order.
#[test]
fn the_windows_ctrl_z_undoes_knob_and_slice_edits_newest_first() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("ctrl_z");
        let gain = |rig: &Rig| rig.control("Output Gain").value.get();
        let sensitivity = |rig: &Rig| rig.table().knobs().sensitivity;
        let (g0, s0) = (gain(&rig), sensitivity(&rig));
        rig.turn_under(rig.at_top("Gain"), 30.0);
        let g1 = gain(&rig);
        rig.turn_beside("Sensitivity", 40.0);
        let s1 = sensitivity(&rig);
        rig.turn_under(rig.at_top("Gain"), 30.0);
        let g2 = gain(&rig);
        assert!(g0 != g1 && g1 != g2 && s0 != s1, "{g0} {g1} {g2} {s0} {s1}");

        rig.key(egui::Key::Z);
        assert_eq!(
            (gain(&rig), sensitivity(&rig)),
            (g1, s1),
            "the second knob turn"
        );
        rig.key(egui::Key::Z);
        assert_eq!((gain(&rig), sensitivity(&rig)), (g1, s0), "the slice edit");
        rig.key(egui::Key::Z);
        assert_eq!(
            (gain(&rig), sensitivity(&rig)),
            (g0, s0),
            "the first knob turn"
        );

        rig.key(egui::Key::Y);
        assert_eq!((gain(&rig), sensitivity(&rig)), (g1, s0));
        rig.key(egui::Key::Y);
        assert_eq!((gain(&rig), sensitivity(&rig)), (g1, s1));
        rig.key(egui::Key::Y);
        assert_eq!((gain(&rig), sensitivity(&rig)), (g2, s1));
    });
}

/// Every vertical line drawn in `color`: its x, top and bottom.
fn lines_in(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> Vec<(f32, f32, f32)> {
    let mut lines = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::LineSegment { points, stroke } = shape {
                if stroke.color == color && points[0].x == points[1].x {
                    let (a, b) = (points[0].y, points[1].y);
                    lines.push((points[0].x, a.min(b), a.max(b)));
                }
            }
        });
    }
    lines
}

/// The x of every full-height line in `color` across the plot.
fn full_lines(
    shapes: &[egui::epaint::ClippedShape],
    plot: egui::Rect,
    color: egui::Color32,
) -> Vec<f32> {
    lines_in(shapes, color)
        .into_iter()
        .filter(|(_, top, bottom)| (bottom - top - plot.height()).abs() < 0.5)
        .map(|(x, ..)| x)
        .collect()
}

/// Every text drawn in `color`.
fn texts_in(
    shapes: &[egui::epaint::ClippedShape],
    color: egui::Color32,
) -> Vec<(String, egui::Rect)> {
    let mut texts = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.override_text_color.unwrap_or(t.fallback_color) == color {
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    texts.push((t.galley.text().to_string(), rect));
                }
            }
        });
    }
    texts
}

/// The full-height fills over the plot in `color`.
fn fills_in(
    shapes: &[egui::epaint::ClippedShape],
    plot: egui::Rect,
    color: egui::Color32,
) -> Vec<egui::Rect> {
    let mut fills = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.fill == color && (r.rect.height() - plot.height()).abs() < 0.5 {
                    fills.push(r.rect);
                }
            }
        });
    }
    fills
}

/// The piano strip's keys as drawn: each note of `STRIP_RANGE` and its fill. The strip is
/// the lowest row of white-key-tall rects; whites are drawn in note order, then blacks.
fn strip_keys(
    shapes: &[egui::epaint::ClippedShape],
) -> std::collections::BTreeMap<u8, egui::Color32> {
    let mut rects = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.fill != egui::Color32::TRANSPARENT {
                    rects.push((r.rect, r.fill));
                }
            }
        });
    }
    let top = rects
        .iter()
        .filter(|(r, _)| r.height() == STRIP_HEIGHT)
        .map(|(r, _)| r.top())
        .fold(f32::MIN, f32::max);
    let row = |black: bool| {
        let mut keys: Vec<(egui::Rect, egui::Color32)> = rects
            .iter()
            .copied()
            .filter(|(r, _)| r.top() == top && (r.height() < STRIP_HEIGHT) == black)
            .filter(|(r, _)| r.height() > STRIP_HEIGHT * 0.5)
            .collect();
        keys.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        keys
    };
    let mut keys = std::collections::BTreeMap::new();
    for black in [false, true] {
        let notes: Vec<u8> = STRIP_RANGE.filter(|n| is_black_key(*n) == black).collect();
        let drawn = row(black);
        assert_eq!(drawn.len(), notes.len(), "the strip's keys, black {black}");
        for (note, (_, fill)) in notes.into_iter().zip(drawn) {
            keys.insert(note, fill);
        }
    }
    keys
}

fn divisions(count: u8) -> impl FnOnce(&mut SliceTable) {
    move |table| {
        table.set_method(SliceMethod::Divisions);
        let mut knobs = table.knobs();
        knobs.count = count;
        table.set_knobs(knobs);
    }
}

/// The plugin's resolve leaves out a point past Play End a pass later than the panel sees
/// Play End move: the panel draws only what lies in the region it shows, and the sounding
/// slice is one of those.
#[test]
fn a_point_outside_the_play_region_is_not_shown_nor_sounding() {
    let slice = |start: f32, end: f32| crate::clap_host::SamplerSlice {
        slice: sample_asset::Slice {
            start,
            end,
            key: None,
            gain_db: 0.0,
            pitch: 0.0,
            reverse: false,
            manual: false,
            active: true,
        },
        played_start: start,
    };
    let view = slice_pane::SliceView {
        table: SliceTable::default(),
        slices: Some(crate::clap_host::SamplerSlices {
            slices: vec![slice(0.0, 0.5), slice(0.5, 0.9), slice(0.9, 1.0)],
            ..Default::default()
        }),
        sample_secs: 2.0,
        sample_bpm: 120.0,
        play_start: 0.0,
        play_end: 0.75,
        selected: None,
    };
    let shown: Vec<usize> = view.shown().map(|(i, _)| i).collect();
    assert_eq!(shown, [0, 1]);
    assert_eq!(view.sounding(Some(0.6)), Some(1));
    assert_eq!(view.sounding(Some(0.95)), None);
    assert_eq!(view.sounding(None), None);
}

/// Computed and manual points draw as full-height lines in their two colours at their played
/// starts (a tone's zero crossings pull those off the points), numbered in slice order; a
/// point past Play End is not drawn; Playback draws none.
#[test]
fn manual_and_computed_points_draw_in_their_colours_at_their_played_starts_numbered_in_order() {
    crate::settings::with_temp_config_home(|| {
        // A quarter second, so the crossings' few frames are pixels.
        let tone: Vec<f32> = (0..12_000)
            .map(|i| (i as f32 / 48_000.0 * 317.3 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let mut rig = Rig::new("lines", &tone);
        rig.control("Sample Tempo").value.set(120.0);
        rig.click_text("Slicer");
        rig.edit(divisions(4));
        rig.edit(|t| {
            t.add_point(0.6);
        });
        let slices = rig.slices().slices;
        let points: Vec<(f32, bool)> = slices
            .iter()
            .map(|s| (s.slice.start, s.slice.manual))
            .collect();
        assert_eq!(
            points,
            [(0.0, false), (0.25, false), (0.6, true), (0.75, false)]
        );
        let plot = waveform_frame(&rig.shapes);
        let x_of = |frac: f32| plot.left() + frac * plot.width();
        assert!(
            slices
                .iter()
                .any(|s| (x_of(s.played_start) - x_of(s.slice.start)).abs() > 1.0),
            "a crossing moved a start by more than a pixel: {slices:?}"
        );
        let colors = theme::palette();
        for (i, s) in slices.iter().enumerate() {
            let color = if s.slice.manual {
                colors.slice_manual
            } else {
                colors.onset_tick
            };
            let x = x_of(s.played_start);
            let lines = full_lines(&rig.shapes, plot, color);
            assert!(
                lines.iter().any(|l| (l - x).abs() < 0.25),
                "slice {i} at {x}: {lines:?}"
            );
            let number = (i + 1).to_string();
            let texts = texts_in(&rig.shapes, color);
            let (_, rect) = texts
                .iter()
                .find(|(t, _)| *t == number)
                .unwrap_or_else(|| panic!("no {number} in its colour: {texts:?}"));
            assert!(
                (rect.left() - x - 2.0).abs() < 0.5,
                "{number} beside its line"
            );
            assert!(rect.top() > plot.top() && rect.bottom() < plot.center().y);
        }
        assert_eq!(full_lines(&rig.shapes, plot, colors.onset_tick).len(), 3);
        assert_eq!(full_lines(&rig.shapes, plot, colors.slice_manual).len(), 1);

        rig.control("Play End").value.set(0.7);
        rig.idle();
        let lines = full_lines(&rig.shapes, plot, colors.onset_tick);
        assert_eq!(
            lines.len(),
            2,
            "the point at 0.75 is past Play End: {lines:?}"
        );
        assert!(!texts_in(&rig.shapes, colors.onset_tick)
            .iter()
            .any(|(t, _)| t == "4"));

        rig.click_text("Playback");
        for color in [colors.onset_tick, colors.slice_manual] {
            assert!(full_lines(&rig.shapes, plot, color).is_empty());
            assert!(texts_in(&rig.shapes, color).is_empty());
        }
    });
}

/// In Onsets each onset is a mark on the plot's floor as tall as its strength, dimmed exactly
/// when Sensitivity leaves it out of the slices; a Sensitivity change re-dims them from the
/// same onsets; Divisions draws none.
#[test]
fn a_strength_mark_follows_its_strength_and_dims_under_sensitivity() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new(
            "strength",
            &clicks(&[(0.15, 0.9), (0.4, 0.05), (0.65, 0.01), (0.85, 0.002)]),
        );
        rig.control("Sample Tempo").value.set(120.0);
        rig.click_text("Slicer");
        assert_eq!(rig.table().method(), SliceMethod::Onsets);
        let onsets = rig.wait_for_onsets();
        assert!(onsets.len() >= 2, "{onsets:?}");
        let plot = waveform_frame(&rig.shapes);
        let bright = theme::palette().onset_tick;
        let dim = bright.gamma_multiply(slice_pane::BELOW_SENSITIVITY_DIM);
        // The marks on the floor in either look: (x, height, dimmed).
        let marks = |rig: &Rig| {
            let mut marks = Vec::new();
            for (color, dimmed) in [(bright, false), (dim, true)] {
                for (x, top, bottom) in lines_in(&rig.shapes, color) {
                    if (bottom - plot.bottom()).abs() < 0.5 && bottom - top < plot.height() - 0.5 {
                        marks.push((x, bottom - top, dimmed));
                    }
                }
            }
            marks
        };
        for sensitivity in [0.0, 1.0] {
            rig.edit(knobs(|k| k.sensitivity = sensitivity));
            let drawn = marks(&rig);
            assert_eq!(drawn.len(), onsets.len(), "{drawn:?}");
            let starts: Vec<f32> = rig.slices().slices.iter().map(|s| s.slice.start).collect();
            for o in &onsets {
                let x = plot.left() + o.position * plot.width();
                let (_, height, dimmed) = *drawn
                    .iter()
                    .find(|m| (m.0 - x).abs() < 0.25)
                    .unwrap_or_else(|| panic!("no mark at {x}: {drawn:?}"));
                let full = plot.height() * 0.25;
                assert!(
                    (height - o.strength * full).abs() < 0.25,
                    "{height} for {o:?}"
                );
                // A bright mark is a slice, a dim one is none: the clicks lie far apart, so
                // Min length drops none of them.
                assert_eq!(
                    dimmed,
                    !starts.contains(&o.position),
                    "{o:?} at sensitivity {sensitivity}: {starts:?}"
                );
            }
            if sensitivity == 0.0 {
                assert!(drawn.iter().any(|m| m.2) && drawn.iter().any(|m| !m.2));
            }
        }
        let cached = &rig.app.tracks[rig.idx].view.sampler_waveform_cache.onsets;
        assert_eq!(
            cached.as_ref(),
            Some(&onsets),
            "the same onsets, no new detection"
        );

        rig.edit(set_method(SliceMethod::Divisions));
        assert!(marks(&rig).is_empty(), "no marks in Divisions");
    });
}

/// The keys that hold a slice are tinted toward its colour, the rest plain; they follow
/// White keys only and a base key change.
#[test]
fn the_keys_that_hold_a_slice_are_tinted_and_follow_white_keys_and_the_base_key() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("strip");
        rig.edit(divisions(4));
        let root = rig.control("Root Key").value.get().round() as u8;
        let tint = theme::palette().onset_tick;
        let check = |rig: &Rig| {
            let keys: Vec<u8> = rig
                .slices()
                .slices
                .iter()
                .filter_map(|s| s.slice.key)
                .collect();
            assert_eq!(keys.len(), 4);
            assert!(!keys.contains(&root), "{keys:?} against the root {root}");
            for (note, fill) in strip_keys(&rig.shapes) {
                if note == root {
                    continue;
                }
                let plain = if is_black_key(note) {
                    BLACK_KEY
                } else {
                    WHITE_KEY
                };
                let expected = if keys.contains(&note) {
                    plain.lerp_to_gamma(tint, slice_pane::KEY_TINT)
                } else {
                    plain
                };
                assert_eq!(fill, expected, "key {note}, slices on {keys:?}");
            }
            keys
        };
        let chromatic = check(&rig);
        assert!(chromatic.iter().any(|k| is_black_key(*k)), "{chromatic:?}");
        rig.click_text("White keys only");
        let white = check(&rig);
        assert!(white.iter().all(|k| !is_black_key(*k)), "{white:?}");
        rig.edit(|t| t.set_base_key(Some(72)));
        assert_eq!(check(&rig)[0], 72);
    });
}

/// The slice the playhead is in is lit, its region over the waveform and its key: a forward
/// slice as its playhead runs right, a reversed one as its playhead runs left over its own
/// region (the playhead extension maps the mirror back).
#[test]
fn the_lit_slice_follows_the_playhead_also_reversed() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("lit");
        rig.edit(divisions(4));
        let slices = rig.slices().slices;
        rig.edit(|t| {
            t.set_slice_reverse(&slices[1].slice, true);
        });
        let slices = rig.slices().slices;
        assert!(slices[1].slice.reverse);
        let plot = waveform_frame(&rig.shapes);
        let x_of = |frac: f32| plot.left() + frac * plot.width();
        // The reversed slice is manual now, so a fill in either colour counts.
        let lit_fills = |rig: &Rig| {
            let colors = theme::palette();
            [colors.onset_tick, colors.slice_manual]
                .into_iter()
                .flat_map(|c| {
                    fills_in(
                        &rig.shapes,
                        plot,
                        c.gamma_multiply(slice_pane::SOUNDING_FILL),
                    )
                })
                .collect::<Vec<_>>()
        };
        // The playhead the panel draws and the one lit region: both inside slice `i`, its
        // key lit on the strip.
        let lit_at = |rig: &mut Rig, i: usize| -> f32 {
            rig.render(6);
            rig.idle();
            let playhead = rig.app.tracks[rig.idx]
                .track
                .sampler_playhead()
                .expect("a voice");
            let color = slice_pane::slice_color(&slices[i].slice);
            let fills = fills_in(
                &rig.shapes,
                plot,
                color.gamma_multiply(slice_pane::SOUNDING_FILL),
            );
            assert_eq!(fills.len(), 1, "one lit slice: {fills:?}");
            let s = &slices[i];
            assert!((fills[0].left() - x_of(s.played_start)).abs() < 0.25);
            assert!((fills[0].right() - x_of(s.slice.end)).abs() < 0.25);
            let x = x_of(playhead);
            let heads = lines_in(&rig.shapes, theme::palette().playhead);
            assert!(heads.iter().any(|h| (h.0 - x).abs() < 0.25), "{heads:?}");
            assert!(
                fills[0].left() <= x && x <= fills[0].right(),
                "{x} in {:?}",
                fills[0]
            );
            let key = s.slice.key.unwrap();
            let plain = if is_black_key(key) {
                BLACK_KEY
            } else {
                WHITE_KEY
            };
            assert_eq!(
                strip_keys(&rig.shapes)[&key],
                plain.lerp_to_gamma(color, slice_pane::SOUNDING_KEY_TINT)
            );
            playhead
        };
        let track = rig.app.tracks[rig.idx].track.clone();
        let quiet = |rig: &mut Rig| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while track.sampler_playhead().is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the voice never ended"
                );
                rig.render(16);
            }
            rig.idle();
        };

        track.note_on(slices[2].slice.key.unwrap(), 127);
        let (a, b) = (lit_at(&mut rig, 2), lit_at(&mut rig, 2));
        assert!(b > a, "forward: {a} then {b}");
        track.note_off(slices[2].slice.key.unwrap());
        quiet(&mut rig);

        // The mirror comes with the Slicer's build on the worker; a reversed slice plays
        // forward until it is installed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let key = slices[1].slice.key.unwrap();
            track.note_on(key, 127);
            let (a, b) = (lit_at(&mut rig, 1), lit_at(&mut rig, 1));
            track.note_off(key);
            quiet(&mut rig);
            if b < a {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "never played backwards"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            lit_fills(&rig).is_empty(),
            "nothing lit once the voice is gone"
        );
    });
}

/// With slice lines on the plot, Play Start and Play End drag as before, also where a line's
/// grab zone meets theirs: the markers lie over the line zones. A point three pixels inside
/// each marker stays put while the marker moves; lower down, out of the markers' band, the
/// same line drags its point.
#[test]
fn play_start_and_play_end_still_drag_with_slice_lines_on_screen() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("markers");
        let px = 3.0 / rig.plot().width();
        rig.edit(|t| {
            t.set_method(SliceMethod::Manual);
            t.claim_shown(&[]);
            t.add_point(px);
            t.add_point(1.0 - px);
        });
        let points = |rig: &Rig| -> Vec<f32> {
            let table = rig.table();
            table.manual_points().iter().map(|m| m.position).collect()
        };
        let placed = points(&rig);
        assert_eq!(rig.starts(), [0.0, px, 1.0 - px]);

        rig.drag(
            marker_at_height(&rig.shapes, 0.0, 0.25),
            egui::vec2(60.0, 0.0),
        );
        let start = rig.control("Play Start").value.get();
        assert!(start > 0.05 && start < 0.2, "{start}");
        assert_eq!(points(&rig), placed, "Play Start took the drag");

        rig.drag(
            marker_at_height(&rig.shapes, 1.0, 0.25) - egui::vec2(6.0, 0.0),
            egui::vec2(-60.0, 0.0),
        );
        assert!(rig.control("Play End").value.get() < 0.95);
        assert_eq!(points(&rig), placed, "Play End took the drag");

        rig.control("Play End").value.set(1.0);
        rig.idle();
        rig.drag(rig.on_plot(1.0 - px, 0.75), egui::vec2(-20.0, 0.0));
        let moved = points(&rig);
        assert!(moved[1] < 1.0 - px * 5.0, "{moved:?}");
    });
}

/// With slices drawn the waveform and the strip keep their place in both modes, and in
/// Slicer mode with nothing sounding the panel asks for no repaint.
#[test]
fn slices_on_screen_keep_the_panels_size_and_ask_no_repaint_while_silent() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("size", &clicks(&[(0.2, 0.9), (0.6, 0.5)]));
        rig.control("Sample Tempo").value.set(120.0);
        rig.wait_for_onsets();
        let place = |rig: &Rig| {
            let keys = strip_keys(&rig.shapes).len();
            (
                waveform_frame(&rig.shapes),
                rig.at("Browse for Sample"),
                keys,
                rig.at("C2"),
            )
        };
        let playback = place(&rig);
        rig.click_text("Slicer");
        rig.edit(divisions(8));
        assert!(!full_lines(&rig.shapes, playback.0, theme::palette().onset_tick).is_empty());
        assert_eq!(place(&rig), playback);
        rig.idle();
        assert!(
            rig.repaint_delay > std::time::Duration::from_secs(1),
            "{:?}",
            rig.repaint_delay
        );
    });
}

// --- editing points on the waveform (S7a) ---------------------------------------------

/// The scheme with `rmb` as a plain right-click on an item.
fn scheme_with(rmb: crate::controls::RmbAction) -> crate::controls::Controls {
    let mut scheme = crate::controls::Controls::preset(crate::controls::Preset::Slimphonic);
    scheme.set_rmb(rmb);
    scheme
}

impl Rig {
    fn plot(&self) -> egui::Rect {
        waveform_frame(&self.shapes)
    }

    /// A point on the plot at whole-sample fraction `frac`, `height` down it (0 top, 1 bottom).
    fn on_plot(&self, frac: f32, height: f32) -> egui::Pos2 {
        let plot = self.plot();
        egui::pos2(
            plot.left() + frac * plot.width(),
            plot.top() + height * plot.height(),
        )
    }

    /// Where slice `n` (from 1, in slice order) is drawn, at mid-height of its lower half.
    fn line_of(&self, n: usize) -> egui::Pos2 {
        let at = self.slices().slices[n - 1].played_start;
        self.on_plot(at, 0.75)
    }

    fn selected(&self) -> Option<f32> {
        self.app.tracks[self.idx]
            .view
            .sampler_waveform_cache
            .slice_edit
            .selected
    }

    fn starts(&self) -> Vec<f32> {
        self.slices().slices.iter().map(|s| s.slice.start).collect()
    }

    fn note_active(&self, key: u8) -> bool {
        self.app.tracks[self.idx].track.is_note_active(key)
    }

    fn double_click_at(&mut self, at: egui::Pos2) {
        // Far from the clicks before it, which would make this one a triple click.
        self.time += 1.0;
        self.frame(vec![egui::Event::PointerMoved(at)]);
        for _ in 0..2 {
            self.frame(vec![button(at, true)]);
            self.frame(vec![button(at, false)]);
        }
        self.idle();
    }

    fn plain_key(&mut self, key: egui::Key) {
        self.frame(vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        self.idle();
    }
}

/// A click on a slice's region selects it, draws its line in the selection colour, names it
/// in the Slice pane, and plays its key while the button is down, as a strip key does; a
/// click outside every region deselects.
#[test]
fn a_click_on_a_slice_selects_it_and_plays_its_key_while_pressed() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("select");
        rig.edit(divisions(4));
        rig.control("Play End").value.set(0.9);
        rig.idle();
        assert!(rig.has("Select a slice"));
        let third = rig.slices().slices[2];
        let key = third.slice.key.unwrap();
        let at = rig.on_plot(0.6, 0.5);
        rig.frame(vec![egui::Event::PointerMoved(at)]);
        rig.frame(vec![button(at, true)]);
        assert!(rig.note_active(key), "the press plays slice 3's key");
        rig.frame(vec![button(at, false)]);
        rig.idle();
        assert!(!rig.note_active(key), "the release lets it go");
        assert_eq!(rig.selected(), Some(third.slice.start));
        assert!(rig.has("Slice 3") && !rig.has("Select a slice"));
        let plot = rig.plot();
        let x = plot.left() + third.played_start * plot.width();
        let lit = full_lines(&rig.shapes, plot, theme::palette().selection_stroke);
        assert!(lit.iter().any(|l| (l - x).abs() < 0.5), "{lit:?} at {x}");
        let fill = theme::palette()
            .selection_fill
            .gamma_multiply(slice_pane::SELECTED_FILL);
        assert_eq!(fills_in(&rig.shapes, plot, fill).len(), 1);

        rig.click_at(rig.on_plot(0.95, 0.5));
        assert_eq!(rig.selected(), None, "past Play End is no slice");
        assert!(rig.has("Select a slice"));
    });
}

/// Dragging a proposal's line moves the point, one undo step from press to release; the
/// proposal becomes a manual point (suppressed where it was), the selection follows it, and
/// a knob turn afterwards keeps it.
#[test]
fn a_dragged_proposal_moves_in_one_undo_step_and_survives_a_knob_turn() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("drag");
        rig.edit(divisions(4));
        let steps = rig.steps();
        let from = rig.line_of(3);
        rig.drag(from, egui::vec2(40.0, 0.0));
        assert_eq!(rig.steps(), steps + 1, "one undo step");
        let table = rig.table();
        assert_eq!(table.suppressed(), [0.5]);
        let [moved] = table.manual_points() else {
            panic!("{table:?}");
        };
        let expected = 0.5 + 40.0 / rig.plot().width();
        assert!((moved.position - expected).abs() < 0.01, "{moved:?}");
        assert_eq!(rig.selected(), Some(moved.position));
        assert!(rig.slices().slices[2].slice.manual);

        rig.edit(divisions(8));
        let starts = rig.starts();
        assert!(starts.contains(&moved.position), "{starts:?}");
        assert!(!starts.contains(&0.5), "{starts:?}");
    });
}

/// With Grid on a dragged point lands on a beat; with the precision modifier held it lands
/// where it was let go.
#[test]
fn the_precision_modifier_frees_a_slice_drag_from_the_snap() {
    crate::settings::with_temp_config_home(|| {
        let moved = |modifiers: egui::Modifiers| {
            let mut rig = Rig::slicer("precision");
            rig.app.tracks[rig.idx]
                .view
                .sampler_waveform_cache
                .snap_to_grid = true;
            rig.edit(divisions(2));
            let delta = -0.18 * rig.plot().width();
            rig.modifiers = modifiers;
            rig.drag(rig.line_of(2), egui::vec2(delta, 0.0));
            rig.modifiers = egui::Modifiers::NONE;
            rig.table().manual_points()[0].position
        };
        // Two seconds at 120 BPM: a beat is a quarter of the sample.
        let snapped = moved(egui::Modifiers::NONE);
        assert!((snapped - 0.25).abs() < 1e-4, "{snapped}");
        // Every modifier at once, whichever one the scheme calls precision.
        let all = egui::Modifiers {
            alt: true,
            ctrl: true,
            shift: true,
            mac_cmd: false,
            command: true,
        };
        let free = moved(all);
        assert!((free - 0.32).abs() < 0.01, "{free}");
    });
}

/// In Slicer mode the Grid snap counts beats at the Sample Tempo, not the song's, so a dragged
/// point lands where the Beats method puts a slice at that tempo.
#[test]
fn the_grid_snap_in_slicer_mode_agrees_with_beats_at_the_sample_tempo() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("sample_tempo_grid");
        // Two seconds at 60 BPM, the song at 120: a beat is half the sample, not a quarter.
        rig.control("Sample Tempo").value.set(60.0);
        rig.app.tracks[rig.idx]
            .view
            .sampler_waveform_cache
            .snap_to_grid = true;
        // A third of the sample, dragged to 0.36: the song's beat would pull it to 0.25, the
        // sample's to 0.5.
        rig.edit(divisions(3));
        let delta = 0.03 * rig.plot().width();
        rig.drag(rig.line_of(2), egui::vec2(delta, 0.0));
        let snapped = rig.table().manual_points()[0].position;
        assert!((snapped - 0.5).abs() < 1e-4, "{snapped}");
        rig.edit(set_method(SliceMethod::Beats));
        rig.edit(knobs(|k| k.grid = BeatGrid::Quarter));
        assert!(
            rig.starts().iter().any(|s| (s - snapped).abs() < 1e-4),
            "{snapped} not in {:?}",
            rig.starts()
        );
    });
}

/// Under every preset a slice-point drag is freed from the snap by the scheme's snap-bypass
/// key and by no other key.
#[test]
fn the_snap_bypass_key_of_every_scheme_frees_a_slice_drag_and_no_other_key_does() {
    crate::settings::with_temp_config_home(|| {
        for (preset, scheme, key, mods, frees) in crate::controls::snap_bypass_cases() {
            crate::controls::with_scheme(scheme, || {
                let mut rig = Rig::slicer("bypass");
                rig.app.tracks[rig.idx]
                    .view
                    .sampler_waveform_cache
                    .snap_to_grid = true;
                rig.edit(divisions(2));
                let delta = -0.18 * rig.plot().width();
                rig.modifiers = mods;
                rig.drag(rig.line_of(2), egui::vec2(delta, 0.0));
                rig.modifiers = egui::Modifiers::NONE;
                let moved = rig.table().manual_points()[0].position;
                // Two seconds at 120 BPM: a beat is a quarter of the sample.
                let on_beat = (moved - 0.25).abs() < 1e-4;
                assert_eq!(!on_beat, frees, "{preset:?} {key:?}: {moved}");
            });
        }
    });
}

/// A slice line's hover names the scheme's own snap-bypass key under every preset.
#[test]
fn a_slice_line_hover_names_the_schemes_snap_bypass_key() {
    for (preset, scheme, ..) in crate::controls::snap_bypass_cases() {
        let hover = super::slice_pane::line_hover(2, &scheme);
        let key = scheme.precision().label();
        assert!(
            hover.contains(&format!("hold {key} while dragging")),
            "{preset:?}: {hover}"
        );
    }
}

/// Where a right-click deletes, a right-click on a line deletes its point at once; where it
/// opens a menu, the menu's Delete does.
#[test]
fn a_right_click_deletes_a_point_or_opens_its_menu_as_the_scheme_says() {
    use crate::controls::RmbAction;
    crate::settings::with_temp_config_home(|| {
        crate::controls::with_scheme(scheme_with(RmbAction::Delete), || {
            let mut rig = Rig::slicer("rmb_delete");
            rig.edit(divisions(4));
            let steps = rig.steps();
            rig.right_click(rig.line_of(3));
            assert_eq!(rig.starts(), [0.0, 0.25, 0.75]);
            assert_eq!(rig.steps(), steps + 1);
            assert!(!rig.has("Delete"), "no menu");
        });
        crate::controls::with_scheme(scheme_with(RmbAction::Menu), || {
            let mut rig = Rig::slicer("rmb_menu");
            rig.edit(divisions(4));
            rig.right_click(rig.line_of(3));
            assert_eq!(rig.starts().len(), 4, "the menu only opens");
            rig.click_text("Delete");
            assert_eq!(rig.starts(), [0.0, 0.25, 0.75]);
            assert!(!rig.has("Delete"), "the menu closed");
        });
    });
}

/// A deleted proposal stays deleted through a knob turn and comes back with a method change.
#[test]
fn a_deleted_proposal_stays_deleted_after_a_knob_turn_until_the_method_changes() {
    use crate::controls::RmbAction;
    crate::settings::with_temp_config_home(|| {
        crate::controls::with_scheme(scheme_with(RmbAction::Delete), || {
            let mut rig = Rig::slicer("deleted");
            rig.edit(divisions(4));
            rig.right_click(rig.line_of(3));
            rig.edit(divisions(8));
            assert!(!rig.starts().contains(&0.5), "{:?}", rig.starts());
            rig.edit(set_method(SliceMethod::Beats));
            rig.edit(divisions(4));
            assert!(rig.starts().contains(&0.5), "{:?}", rig.starts());
        });
    });
}

/// A double-click on the waveform places a manual point where it was clicked and selects it.
#[test]
fn a_double_click_places_a_manual_point_and_selects_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("add");
        rig.edit(set_method(SliceMethod::Manual));
        rig.double_click_at(rig.on_plot(0.6, 0.5));
        let table = rig.table();
        let [added] = table.manual_points() else {
            panic!("{table:?}");
        };
        assert!((added.position - 0.6).abs() < 0.005, "{added:?}");
        assert_eq!(rig.selected(), Some(added.position));
        assert_eq!(rig.starts(), [0.0, added.position]);
        assert!(rig.has("Slice 2"));
    });
}

/// Escape deselects and leaves the window open; the next Escape is the window's.
#[test]
fn escape_deselects_a_slice_and_keeps_the_window_open() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("escape");
        rig.edit(divisions(4));
        rig.click_at(rig.on_plot(0.6, 0.5));
        assert!(rig.selected().is_some());
        rig.plain_key(egui::Key::Escape);
        assert_eq!(rig.selected(), None);
        assert!(rig.app.tracks[rig.idx].view.show_editor);
    });
}

/// In Slicer mode the loop markers are neither drawn nor grabbed, and a right-click on the
/// strip sets no Root; Playback keeps both.
#[test]
fn slicer_mode_has_no_loop_markers_and_no_root_from_the_strip() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::plain("no_loop");
        for (name, value) in [("Loop Mode", 1.0), ("Loop Start", 0.3), ("Loop End", 0.6)] {
            rig.control(name).value.set(value);
        }
        rig.idle();
        let loop_color = theme::palette().loop_point;
        assert_eq!(full_lines(&rig.shapes, rig.plot(), loop_color).len(), 2);

        rig.click_text("Slicer");
        rig.edit(set_method(SliceMethod::Manual));
        assert!(full_lines(&rig.shapes, rig.plot(), loop_color).is_empty());
        rig.drag(rig.on_plot(0.3, 0.75), egui::vec2(30.0, 0.0));
        assert_eq!(rig.control("Loop Start").value.get(), 0.3);

        let root = rig.control("Root Key").value.get();
        rig.right_click(rig.at("C2").center());
        assert_eq!(rig.control("Root Key").value.get(), root);
    });
}

/// Ctrl+Z in the window undoes a move, a delete and an add, newest first.
#[test]
fn the_windows_ctrl_z_undoes_a_move_a_delete_and_an_add_in_order() {
    use crate::controls::RmbAction;
    crate::settings::with_temp_config_home(|| {
        crate::controls::with_scheme(scheme_with(RmbAction::Delete), || {
            let mut rig = Rig::slicer("edit_undo");
            rig.edit(divisions(4));
            let mut tables = vec![rig.table()];
            rig.drag(rig.line_of(3), egui::vec2(30.0, 0.0));
            tables.push(rig.table());
            rig.right_click(rig.line_of(4));
            tables.push(rig.table());
            rig.double_click_at(rig.on_plot(0.15, 0.5));
            let added = rig.table();
            assert!(tables.iter().all(|t| *t != added));
            for (step, before) in tables.iter().rev().enumerate() {
                rig.key(egui::Key::Z);
                assert_eq!(rig.table(), *before, "undo {}", step + 1);
            }
        });
    });
}

/// A slice line's hover names the gesture that deletes it and the one that opens its menu,
/// as the scheme has them.
#[test]
fn a_slice_lines_hover_names_the_schemes_delete_gesture() {
    use crate::controls::RmbAction;
    let delete = slice_pane::line_hover(3, &scheme_with(RmbAction::Delete));
    assert!(delete.starts_with("Slice 3: drag to move"), "{delete}");
    assert!(
        delete.contains("Right-click deletes it, Shift+right-click opens its menu"),
        "{delete}"
    );
    let menu = slice_pane::line_hover(3, &scheme_with(RmbAction::Menu));
    assert!(
        menu.contains("Shift+right-click deletes it, right-click opens its menu"),
        "{menu}"
    );
}

// --- the Slice pane and the timing readout (S7b) --------------------------------------

impl Rig {
    /// Divisions of 4 with slice 3 (from 0.5) selected by a click on its region.
    fn third_selected(tag: &str) -> Self {
        let mut rig = Self::slicer(tag);
        rig.edit(divisions(4));
        rig.click_at(rig.on_plot(0.6, 0.5));
        assert_eq!(rig.selected(), Some(0.5));
        rig
    }

    /// The table's manual point at `position`.
    fn manual_at(&self, position: f32) -> Option<sample_asset::ManualPoint> {
        let table = self.table();
        table
            .manual_points()
            .iter()
            .find(|m| m.position == position)
            .copied()
    }

    /// Where the Slice pane's controls, the next pane and the strip under them are drawn.
    fn slice_pane_place(&self) -> [egui::Rect; 5] {
        ["Reverse", "Gain", "Pitch", "PLAY", "C2"].map(|label| self.at(label))
    }

    fn texts_starting(&self, prefix: &str) -> Vec<String> {
        let mut found = Vec::new();
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text().starts_with(prefix) {
                        found.push(t.galley.text().to_string());
                    }
                }
            });
        }
        found
    }
}

/// A Reverse click on a computed slice makes it a manual point in place, drawn in the manual
/// colour, and the selection stays on it.
#[test]
fn a_setting_on_a_proposal_makes_it_manual_and_keeps_the_selection() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("proposal");
        assert!(!rig.slices().slices[2].slice.manual);
        rig.click_text("Reverse");
        let point = rig.manual_at(0.5).expect("a manual point in place");
        assert!(point.reverse);
        assert_eq!(rig.table().suppressed(), [0.5]);
        assert!(rig.slices().slices[2].slice.manual);
        assert_eq!(rig.selected(), Some(0.5));
        assert!(rig.has("Slice 3"));
        rig.click_at(rig.on_plot(0.9, 0.5));
        let plot = rig.plot();
        let manual = full_lines(&rig.shapes, plot, theme::palette().slice_manual);
        let x = plot.left() + rig.slices().slices[2].played_start * plot.width();
        assert!(
            manual.iter().any(|l| (l - x).abs() < 0.5),
            "{manual:?} at {x}"
        );
    });
}

/// Reverse flips the selected slice and back; the waveform shows the reversed slice's
/// number after the arrow.
#[test]
fn reverse_toggles_the_slice_and_the_waveform_shows_the_reversed_cue() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("reverse");
        let cue = format!("{}3", crate::ui::icons::COMES_FROM);
        assert!(!rig.has(&cue));
        rig.click_text("Reverse");
        assert!(rig.slices().slices[2].slice.reverse);
        assert!(rig.has(&cue));
        rig.click_text("Reverse");
        assert!(!rig.slices().slices[2].slice.reverse);
        assert!(!rig.has(&cue));
    });
}

/// Gain and Pitch set the selected slice, Pitch in whole semitones; a double-click puts
/// each back to its default, 0 dB and 0 semitones (the knobs' own reset: a right-click
/// types a value, as on every knob).
#[test]
fn the_slice_knobs_set_gain_and_whole_semitones_and_a_double_click_resets_each() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("knobs");
        rig.turn_beside("Gain", 30.0);
        rig.turn_beside("Pitch", 30.0);
        let point = rig.manual_at(0.5).unwrap();
        assert!(point.gain_db > 0.0, "{point:?}");
        assert!(point.pitch > 0.0 && point.pitch.fract() == 0.0, "{point:?}");
        assert_eq!(rig.slices().slices[2].slice.gain_db, point.gain_db);
        for label in ["Gain", "Pitch"] {
            let knob = knob_beside(&rig.shapes, rig.at(label)).unwrap().center();
            rig.double_click_at(knob);
        }
        let point = rig.manual_at(0.5).unwrap();
        assert_eq!((point.gain_db, point.pitch), (0.0, 0.0));
    });
}

/// With no slice selected the pane says so and its controls change nothing; selecting a
/// slice leaves the pane its size.
#[test]
fn the_slice_controls_are_inert_with_no_selection_and_the_pane_keeps_its_size() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("inert");
        rig.edit(divisions(4));
        assert!(rig.has("Select a slice"));
        let empty = rig.slice_pane_place();
        let before = rig.table();
        rig.turn_beside("Gain", 30.0);
        rig.turn_beside("Pitch", 30.0);
        rig.click_text("Reverse");
        assert_eq!(rig.table(), before);
        rig.click_at(rig.on_plot(0.6, 0.5));
        assert!(rig.has("Slice 3"));
        assert_eq!(rig.slice_pane_place(), empty);
    });
}

/// A knob drag is one undo step, and the window's Ctrl+Z takes back the newest first, the
/// proposal coming back with the last.
#[test]
fn a_slice_knob_drag_is_one_undo_step_and_the_windows_ctrl_z_undoes_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("knob_undo");
        let original = rig.table();
        let steps = rig.steps();
        rig.turn_beside("Gain", 30.0);
        assert_eq!(rig.steps(), steps + 1);
        let after_gain = rig.table();
        rig.turn_beside("Pitch", 30.0);
        assert_eq!(rig.steps(), steps + 2);
        rig.key(egui::Key::Z);
        assert_eq!(rig.table(), after_gain);
        rig.key(egui::Key::Z);
        assert_eq!(rig.table(), original);
    });
}

/// The info strip names the pointed-at point's distance from the nearest sixteenth (two
/// seconds at 120 BPM: a sixteenth is 125 ms), also mid-drag, and goes back to the file name
/// when no point is pointed at.
#[test]
fn the_timing_readout_says_on_late_or_early_with_the_percentage_and_milliseconds() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("readout");
        rig.edit(|table| {
            table.set_method(SliceMethod::Manual);
            for at in [0.25, 0.5075, 0.7375] {
                table.add_point(at);
            }
        });
        let name = rig.wav.file_name().unwrap().to_string_lossy().into_owned();
        let hover = |rig: &mut Rig, at: f32| {
            rig.frame(vec![egui::Event::PointerMoved(rig.on_plot(at, 0.75))]);
            rig.idle();
        };
        for (at, text) in [
            (0.25, "Slice 2: on the sixteenth"),
            (0.5075, "Slice 3: 12 % late (15 ms)"),
            (0.7375, "Slice 4: 20 % early (25 ms)"),
        ] {
            hover(&mut rig, at);
            assert!(rig.has(text), "{text}: {:?}", rig.texts_starting("Slice"));
            assert!(!rig.has(&name));
        }
        hover(&mut rig, 0.4);
        assert!(rig.texts_starting("Slice 2:").is_empty());
        assert!(rig.has(&name));

        let from = rig.on_plot(0.5075, 0.75);
        rig.frame(vec![egui::Event::PointerMoved(from)]);
        rig.frame(vec![button(from, true)]);
        for step in 1..=3 {
            let at = from + egui::vec2(4.0 * step as f32, 0.0);
            rig.frame(vec![egui::Event::PointerMoved(at)]);
        }
        let mid = rig.texts_starting("Slice 3: ");
        assert!(
            mid.iter()
                .any(|t| t.ends_with(" ms)") || t.ends_with("sixteenth")),
            "{mid:?}"
        );
        rig.frame(vec![button(from + egui::vec2(12.0, 0.0), false)]);
    });
}

/// The pure readout at several tempos, sixteenths counted from Play Start as Beats counts.
#[test]
fn the_sixteenth_offset_counts_from_play_start_at_any_tempo() {
    let close = |got: Option<(f32, f32)>, share: f32, secs: f32| {
        let (s, t) = got.unwrap();
        assert!(
            (s - share).abs() < 1e-3 && (t - secs).abs() < 1e-5,
            "{got:?}"
        );
    };
    // 120 BPM over 2 s: a sixteenth is 125 ms, 1/16 of the sample.
    close(slice_pane::sixteenth_offset(0.5, 0.0, 2.0, 120.0), 0.0, 0.0);
    close(
        slice_pane::sixteenth_offset(0.5075, 0.0, 2.0, 120.0),
        0.12,
        0.015,
    );
    // 90 BPM over 4 s: a sixteenth is 1/6 s, 1/24 of the sample; Play Start at 0.1 shifts
    // the grid off the sample's start.
    let quarter_of_one = 0.25 / 24.0;
    close(
        slice_pane::sixteenth_offset(0.1 + quarter_of_one, 0.1, 4.0, 90.0),
        0.25,
        1.0 / 24.0,
    );
    close(
        slice_pane::sixteenth_offset(0.1 - quarter_of_one, 0.1, 4.0, 90.0),
        -0.25,
        -1.0 / 24.0,
    );
    close(
        slice_pane::sixteenth_offset(0.1 + 3.0 / 24.0, 0.1, 4.0, 90.0),
        0.0,
        0.0,
    );
    // 174 BPM over 1 s: 40 % of a sixteenth late is 34.5 ms.
    let sixteenth = 60.0 / 174.0 / 4.0;
    close(
        slice_pane::sixteenth_offset(3.4 * sixteenth, 0.0, 1.0, 174.0),
        0.4,
        0.4 * sixteenth,
    );
    // Nearest is either side: 60 % late of one is 40 % early of the next.
    close(
        slice_pane::sixteenth_offset(2.6 * sixteenth, 0.0, 1.0, 174.0),
        -0.4,
        -0.4 * sixteenth,
    );
    assert_eq!(slice_pane::sixteenth_offset(0.5, 0.0, 0.0, 120.0), None);
    assert_eq!(slice_pane::sixteenth_offset(0.5, 0.0, 2.0, 0.0), None);

    assert_eq!(
        slice_pane::timing_text(5, 0.004, 0.0005),
        "Slice 5: on the sixteenth"
    );
    assert_eq!(
        slice_pane::timing_text(5, 0.12, 0.015),
        "Slice 5: 12 % late (15 ms)"
    );
    assert_eq!(
        slice_pane::timing_text(5, -0.3, -0.0375),
        "Slice 5: 30 % early (38 ms)"
    );
    assert_eq!(
        slice_pane::timing_text(2, 0.02, 0.0012),
        "Slice 2: 2 % late (1.2 ms)"
    );
}

/// In Slicer mode Grid stands beside the mode toggle and is the Loop pane's Grid: one state,
/// set in either mode, and one pill on screen at a time.
#[test]
fn the_grid_pill_works_in_slicer_mode_and_is_playbacks_grid() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::plain("grid");
        let snap = |rig: &Rig| {
            rig.app.tracks[rig.idx]
                .view
                .sampler_waveform_cache
                .snap_to_grid
        };
        let grids = |rig: &Rig| {
            rig.texts_starting("Grid")
                .iter()
                .filter(|t| *t == "Grid")
                .count()
        };
        rig.control("Loop Mode").value.set(1.0);
        rig.idle();
        assert_eq!(grids(&rig), 1);
        rig.click_text("Grid");
        assert!(snap(&rig));
        rig.click_text("Slicer");
        assert_eq!(grids(&rig), 1);
        let grid = rig.at("Grid");
        assert!(
            grid.top() < rig.at("SLICING").top(),
            "beside the mode toggle"
        );
        rig.click_text("Grid");
        assert!(!snap(&rig));
        rig.click_text("Playback");
        rig.click_text("Grid");
        assert!(snap(&rig));
    });
}

// --- Create MIDI clip (S8) ------------------------------------------------------------------

/// "Create MIDI clip" places the slices as a selected clip on the Sampler's own track, named
/// after the sample, and the Sampler window stays open.
#[test]
fn to_midi_clip_places_the_slices_on_the_samplers_track_and_keeps_the_window_open() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("to_clip");
        rig.edit(divisions(8));
        rig.click_text("Create MIDI clip");
        let track = &rig.app.tracks[rig.idx];
        assert!(track.view.show_editor, "the Sampler window stays open");
        let [placed] = track.midi_instances.as_slice() else {
            panic!("{:?}", track.midi_instances.len());
        };
        let clip = rig.app.midi_library.last().unwrap();
        assert_eq!(placed.midi_id, clip.id);
        let stem = rig.wav.file_stem().unwrap().to_string_lossy().into_owned();
        assert_eq!(clip.name, format!("{stem} slices"));
        assert_eq!(clip.notes.len(), 8);
        assert!(!clip.show_piano_roll, "no piano roll opens");
        assert_eq!(rig.app.clip_selection.len(), 1);
    });
}

/// The window's Ctrl+Z leaves the clip to the main window, as after the Groovebox's Bake
/// MIDI: the newest app step is not the window's, so it says so and changes nothing.
#[test]
fn the_windows_ctrl_z_leaves_the_clip_to_the_main_window() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("to_clip_undo");
        rig.click_text("Reverse");
        let reversed = rig.table();
        rig.click_text("Create MIDI clip");
        assert_eq!(rig.app.tracks[rig.idx].midi_instances.len(), 1);
        rig.key(egui::Key::Z);
        assert_eq!(rig.app.tracks[rig.idx].midi_instances.len(), 1);
        assert_eq!(rig.table(), reversed);
        assert!(rig
            .app
            .status
            .text()
            .is_some_and(|m| m.contains("outside this window")));
    });
}

/// The hover says what Stretch means for the clip, in the state it is in.
#[test]
fn to_midi_clips_hover_says_what_stretch_means_for_the_clip() {
    assert!(slice_pane::to_midi_clip_hover(true)
        .ends_with("With Stretch on it plays the loop at any song tempo"));
    assert!(slice_pane::to_midi_clip_hover(false)
        .ends_with("With Stretch off it plays the loop only at the sample's own tempo"));
}

// --- Send to Drum Kit (K2b) -------------------------------------------------------------

/// The project folder a rig's sends write their slice files to, removed with everything in it.
struct Project(std::path::PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Rig {
    /// `slicer` with `count` Divisions on a saved project of its own.
    fn sending(tag: &str, count: u8) -> (Self, Project) {
        // A rising ramp: every slice holds other bytes, so each is a file of its own.
        let ramp: Vec<f32> = (0..96_000).map(|i| 0.9 * i as f32 / 96_000.0).collect();
        let mut rig = Self::new(tag, &ramp);
        rig.control("Sample Tempo").value.set(120.0);
        rig.click_text("Slicer");
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_test_slicer_send_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        rig.app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
        rig.edit(divisions(count));
        (rig, Project(dir))
    }

    /// The pointer off the window, so no hover colours what is read next.
    fn pointer_away(&mut self) {
        self.frame(vec![egui::Event::PointerMoved(egui::pos2(1990.0, 1490.0))]);
        self.idle();
    }

    /// The fills of every rect drawn under the middle of `label`.
    fn fills_under(&self, label: &str) -> Vec<egui::Color32> {
        let at = self.at(label).center();
        let mut fills = Vec::new();
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Rect(r) = shape {
                    if r.rect.contains(at) {
                        fills.push(r.fill);
                    }
                }
            });
        }
        fills
    }
}

/// "Send to Drum Kit" sits under "Create MIDI clip" in the Play pane, centred under it in the
/// same column (the panel keeps its size: `the_lower_rows_share_one_height_and_...`).
#[test]
fn send_to_drum_kit_sits_under_to_midi_clip_in_the_play_pane() {
    crate::settings::with_temp_config_home(|| {
        let (rig, _project) = Rig::sending("send_place", 4);
        let (clip, send) = (rig.at("Create MIDI clip"), rig.at("Send to Drum Kit"));
        assert!(send.top() > clip.bottom(), "{clip:?} {send:?}");
        assert!((send.center().x - clip.center().x).abs() < 0.5);
        assert!(
            send.right() < rig.at("Play through").left(),
            "in the left column"
        );
    });
}

/// A click sends: the pill lights while the files are written and a second click does
/// nothing; then a Drum Kit track sits right under the Sampler's, named after the sample,
/// the Sampler window still open and the pill unlit.
#[test]
fn send_to_drum_kit_lights_while_it_writes_and_makes_a_kit_under_the_sampler() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, project) = Rig::sending("send_click", 4);
        rig.pointer_away();
        let idle = rig.fills_under("Send to Drum Kit");
        rig.click_text("Send to Drum Kit");
        assert!(rig.app.tracks[rig.idx].view.kit_send.is_some(), "sending");
        rig.pointer_away();
        assert_ne!(
            rig.fills_under("Send to Drum Kit"),
            idle,
            "lit while it writes"
        );
        rig.click_text("Send to Drum Kit");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while rig.app.tracks[rig.idx].view.kit_send.is_some() {
            assert!(std::time::Instant::now() < deadline, "the files never came");
            std::thread::sleep(std::time::Duration::from_millis(2));
            rig.app.poll_kit_sends();
        }
        rig.pointer_away();
        assert_eq!(rig.app.tracks.len(), 2, "one kit for the two clicks");
        let stem = rig.wav.file_stem().unwrap().to_string_lossy().into_owned();
        let kit = &rig.app.tracks[rig.idx + 1];
        assert_eq!(kit.name, format!("{stem} kit"));
        assert!(crate::ui::drumkit_ui::pad_key(&kit.track, 3).is_some());
        assert_eq!(kit.midi_instances.len(), 1);
        assert!(
            rig.app.tracks[rig.idx].view.show_editor,
            "the Sampler window stays open"
        );
        assert_eq!(rig.fills_under("Send to Drum Kit"), idle, "unlit once done");
        let files = std::fs::read_dir(project.0.join("samples"))
            .unwrap()
            .count();
        assert_eq!(files, 4);
    });
}

/// The hover says what a send makes, and while one writes, that it is under way.
#[test]
fn send_to_drum_kits_hover_says_what_it_makes_and_when_it_is_busy() {
    let idle = slice_pane::send_to_kit_hover(false);
    assert!(
        idle.starts_with("Send to Drum Kit: a new track under this one"),
        "{idle}"
    );
    assert!(
        idle.contains("one pad per slice with its gain and pitch"),
        "{idle}"
    );
    assert!(
        idle.ends_with("written to the project's samples folder"),
        "{idle}"
    );
    assert_eq!(
        slice_pane::send_to_kit_hover(true),
        "Sending the slices to a Drum Kit..."
    );
}

// --- Switching a slice off ------------------------------------------------------------------

impl Rig {
    /// Every slice's key, in slice order.
    fn keys(&self) -> Vec<Option<u8>> {
        self.slices().slices.iter().map(|s| s.slice.key).collect()
    }

    /// Slice `n` (from 1) switched off through the table, one undo step.
    fn switch_off(&mut self, n: usize) {
        let slice = self.slices().slices[n - 1].slice;
        self.edit(|t| {
            t.set_slice_active(&slice, false);
        });
    }

    /// The colours of the full-height lines drawn at whole-sample fraction `at`.
    fn line_colors_at(&self, at: f32) -> Vec<egui::Color32> {
        let plot = self.plot();
        let x = plot.left() + at * plot.width();
        let mut colors = Vec::new();
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::LineSegment { points, stroke } = shape {
                    let full = ((points[1].y - points[0].y).abs() - plot.height()).abs() < 0.5;
                    if full && (points[0].x - x).abs() < 0.5 {
                        colors.push(stroke.color);
                    }
                }
            });
        }
        colors
    }
}

/// The Active pill switches the selected slice off, one undo step: it keeps its place and its
/// selection, the keys after it move down; on again, and the window's Ctrl+Z takes both back.
#[test]
fn the_active_pill_switches_the_selected_slice_off_in_one_undo_step_and_ctrl_z_restores_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::third_selected("active_pill");
        let original = rig.table();
        let steps = rig.steps();
        rig.click_text("Active");
        assert_eq!(rig.steps(), steps + 1);
        assert!(!rig.manual_at(0.5).expect("a manual point in place").active);
        assert_eq!(rig.keys(), [Some(48), Some(49), None, Some(50)]);
        assert_eq!(rig.starts(), [0.0, 0.25, 0.5, 0.75]);
        assert_eq!(
            rig.selected(),
            Some(0.5),
            "still selected, to switch on again"
        );
        rig.click_text("Active");
        assert_eq!(rig.steps(), steps + 2);
        assert_eq!(rig.keys(), [Some(48), Some(49), Some(50), Some(51)]);
        rig.key(egui::Key::Z);
        assert_eq!(rig.keys(), [Some(48), Some(49), None, Some(50)]);
        rig.key(egui::Key::Z);
        assert_eq!(rig.table(), original);
    });
}

/// The pill sits beside Reverse and the panel keeps its size
/// (`the_lower_rows_share_one_height_and_the_panel_one_size_in_both_modes` pins it).
#[test]
fn the_active_pill_sits_beside_reverse_above_the_slice_knobs() {
    crate::settings::with_temp_config_home(|| {
        let rig = Rig::third_selected("active_place");
        let (reverse, active) = (rig.at("Reverse"), rig.at("Active"));
        assert!((reverse.center().y - active.center().y).abs() < 0.5);
        assert!(active.left() > reverse.right());
        let mut above = active.bottom();
        for label in ["Gain", "Pitch"] {
            let text = rig.at(label);
            let knob = knob_beside(&rig.shapes, text).expect("a knob beside the label");
            assert!(text.right() < knob.left(), "{label} left of its knob");
            assert!(
                (text.center().y - knob.center().y).abs() < 0.5,
                "{label}: one centre"
            );
            assert!(text.top() > above, "{label} under the row above");
            above = knob.bottom();
        }
        assert!(
            active.right() < rig.at("PLAY").left(),
            "inside the Slice pane"
        );
    });
}

/// A line's menu switches its slice off and on again, one undo step each.
#[test]
fn the_line_menu_deactivates_and_activates_a_slice_in_one_undo_step_each() {
    use crate::controls::RmbAction;
    crate::settings::with_temp_config_home(|| {
        crate::controls::with_scheme(scheme_with(RmbAction::Menu), || {
            let mut rig = Rig::slicer("active_menu");
            rig.edit(divisions(4));
            let steps = rig.steps();
            rig.right_click(rig.line_of(3));
            assert!(!rig.has("Activate slice"));
            rig.click_text("Deactivate slice");
            assert_eq!(rig.keys(), [Some(48), Some(49), None, Some(50)]);
            assert_eq!(rig.steps(), steps + 1);
            assert!(!rig.has("Deactivate slice"), "the menu closed");
            rig.right_click(rig.line_of(3));
            rig.click_text("Activate slice");
            assert_eq!(rig.keys(), [Some(48), Some(49), Some(50), Some(51)]);
            assert_eq!(rig.steps(), steps + 2);
        });
    });
}

/// A slice switched off is veiled over the waveform as what lies outside the play region is,
/// its line drawn grey, and its key on the strip is no longer tinted.
#[test]
fn a_slice_switched_off_is_veiled_its_line_grey_and_no_key_tinted_for_it() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("active_veil");
        rig.edit(divisions(4));
        let veil = unplayed_dim(&rig.ctx.global_style().visuals);
        let plot = rig.plot();
        let x = |frac: f32| plot.left() + frac * plot.width();
        let veils = |rig: &Rig| -> Vec<egui::Rect> {
            fills_in(&rig.shapes, plot, veil)
                .into_iter()
                .filter(|r| r.width() > 1.0)
                .collect()
        };
        assert!(veils(&rig).is_empty());
        let at = rig.slices().slices[1].played_start;
        let onset = theme::palette().onset_tick;
        assert!(rig.line_colors_at(at).contains(&onset));
        rig.switch_off(2);
        let [veiled] = veils(&rig)[..] else {
            panic!("{:?}", veils(&rig));
        };
        assert!((veiled.left() - x(at)).abs() < 0.5);
        assert!((veiled.right() - x(0.5)).abs() < 0.5);
        let colors = rig.line_colors_at(at);
        assert!(!colors.contains(&onset), "{colors:?}");
        assert!(
            colors.iter().any(|c| c.r() == c.g() && c.g() == c.b()),
            "a grey line: {colors:?}"
        );
        let tinted: Vec<u8> = strip_keys(&rig.shapes)
            .into_iter()
            .filter(|&(note, fill)| {
                let plain = if is_black_key(note) {
                    BLACK_KEY
                } else {
                    WHITE_KEY
                };
                fill != plain && (48..=51).contains(&note)
            })
            .map(|(note, _)| note)
            .collect();
        assert_eq!(tinted, [48, 49, 50]);
    });
}

/// Create MIDI clip leaves a slice switched off out: three notes on the three keys, at the
/// starts of slices 1, 3 and 4.
#[test]
fn to_midi_clip_leaves_a_slice_switched_off_out() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("active_clip");
        rig.edit(divisions(4));
        rig.switch_off(2);
        rig.click_text("Create MIDI clip");
        let clip = rig.app.midi_library.last().expect("a clip");
        let notes: Vec<(u8, f32)> = clip.notes.iter().map(|n| (n.note, n.start_beat)).collect();
        assert_eq!(notes, [(48, 0.0), (49, 2.0), (50, 3.0)]);
    });
}

/// Send to Drum Kit makes pads for the active slices only, one after another, each named and
/// its file numbered as the slice is in the Sampler.
#[test]
fn send_to_drum_kit_makes_pads_for_the_active_slices_only() {
    crate::settings::with_temp_config_home(|| {
        let (mut rig, project) = Rig::sending("send_active", 4);
        rig.switch_off(2);
        rig.click_text("Send to Drum Kit");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while rig.app.tracks[rig.idx].view.kit_send.is_some() {
            assert!(std::time::Instant::now() < deadline, "the files never came");
            std::thread::sleep(std::time::Duration::from_millis(2));
            rig.app.poll_kit_sends();
        }
        let kit = rig.app.tracks[rig.idx + 1].track.clone();
        let keys: Vec<Option<u8>> = (0..4)
            .map(|pad| crate::ui::drumkit_ui::pad_key(&kit, pad))
            .collect();
        assert!(keys[..3].iter().all(Option::is_some), "{keys:?}");
        let path = |pad: u32| {
            kit.with_clap_main_thread(|m| m.drum_pad_path(pad))
                .flatten()
        };
        assert!((0..3).all(|pad| path(pad).is_some()));
        assert_eq!(path(3), None, "no fourth pad");
        let names = crate::ui::drumkit_ui::pad_names(&kit);
        let named: Vec<&str> = keys[..3]
            .iter()
            .map(|key| {
                let key = i16::from(key.unwrap());
                names.iter().find(|e| e.key == key).unwrap().name.as_str()
            })
            .collect();
        assert_eq!(named, ["Slice 01", "Slice 03", "Slice 04"]);
        let mut files: Vec<String> = std::fs::read_dir(project.0.join("samples"))
            .unwrap()
            .map(|e| {
                let stem = e
                    .unwrap()
                    .path()
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                format!("{}.wav", sample_asset::sample_stem_without_hash(&stem))
            })
            .collect();
        files.sort();
        let stem = rig.wav.file_stem().unwrap().to_string_lossy().into_owned();
        let expected: Vec<String> = [1, 3, 4]
            .iter()
            .map(|n| format!("{stem} slice {n:02}.wav"))
            .collect();
        assert_eq!(files, expected);
        let clip = rig.app.midi_library.last().expect("the kit's clip");
        assert_eq!(clip.notes.len(), 3);
    });
}

/// With every slice switched off both buttons are inert, and the app refuses either action
/// with a Status bar line.
#[test]
fn with_every_slice_switched_off_nothing_is_handed_on() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("active_none");
        rig.edit(divisions(4));
        for n in 1..=4 {
            rig.switch_off(n);
        }
        assert!(rig.keys().iter().all(Option::is_none));
        let tracks = rig.app.tracks.len();
        rig.click_text("Create MIDI clip");
        rig.click_text("Send to Drum Kit");
        assert!(rig.app.tracks[rig.idx].midi_instances.is_empty());
        assert!(rig.app.tracks[rig.idx].view.kit_send.is_none());
        assert_eq!(rig.app.tracks.len(), tracks);

        let source = crate::app_midi::SliceClipSource {
            slices: Vec::new(),
            play_start: 0.0,
            play_end: 1.0,
            sample_secs: 2.0,
            sample_bpm: 120.0,
        };
        let id = rig.id();
        rig.app.slices_to_midi_clip(id, &source);
        assert_eq!(
            rig.app.status.text(),
            Some("Create MIDI clip: no active slices")
        );
        let send = crate::app_slice_kit::KitSend {
            source: rig.wav.clone(),
            edits: sample_asset::SampleEdits::default(),
            clip: source,
            spans: Vec::new(),
        };
        rig.app.send_slices_to_drum_kit(None, id, send);
        assert_eq!(
            rig.app.status.text(),
            Some("Send to Drum Kit: no active slices")
        );
        assert!(rig.app.tracks[rig.idx].view.kit_send.is_none());
    });
}

// The pictures follow the heard value under an Add/Multiply lane; a drag edits the set one.

/// The envelope picture's points: the one path in the envelope overlay's colour.
fn envelope_picture(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Pos2> {
    let colour = egui::epaint::ColorMode::Solid(theme::palette().playhead.gamma_multiply(0.8));
    let mut found = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Path(path) = shape {
                if path.stroke.color == colour {
                    found.extend(path.points.iter().copied());
                }
            }
        });
    }
    found
}

#[test]
fn the_envelope_picture_follows_the_heard_attack_and_returns_to_the_set_one() {
    use crate::atomic_value::{with_shown_block, LANE_ADJUST};
    let mut rig = Rig::plain("heard_envelope");
    let attack = rig.control("Attack").clone();
    attack.value.set(100.0);
    attack.heard.set_lanes(LANE_ADJUST);
    attack.heard.stamp(&attack.value, 10, 1_500.0);
    rig.idle();
    let at_base = envelope_picture(&rig.shapes);
    assert!(at_base.len() > 2, "an envelope is drawn");
    with_shown_block(10, || rig.idle());
    let heard = envelope_picture(&rig.shapes);
    rig.idle();
    let later = envelope_picture(&rig.shapes);
    attack.value.set(1_500.0);
    rig.idle();
    let at_heard = envelope_picture(&rig.shapes);
    assert_ne!(heard, at_base, "the slower attack moved the curve");
    assert_eq!(heard, at_heard, "to the heard attack's curve");
    assert_eq!(later, at_base, "back at the set attack once the lane ends");
}

#[test]
fn the_precision_key_drags_a_play_marker_a_tenth_as_far() {
    let moved = |held: egui::Modifiers| {
        let mut rig = Rig::plain("fine_marker");
        let end = rig.control("Play End").clone();
        end.value.set(0.5);
        rig.idle();
        let grab =
            super::panel_tests::marker_at_height(&rig.shapes, 0.5, 0.25) - egui::vec2(6.0, 0.0);
        rig.modifiers = held;
        rig.drag(grab, egui::vec2(-100.0, 0.0));
        0.5 - end.value.get()
    };
    let plain = moved(egui::Modifiers::NONE);
    let fine = moved(egui::Modifiers::SHIFT);
    assert!(plain > 0.01, "{plain}");
    assert!(
        fine > 0.0 && (fine * 10.0 - plain).abs() < plain * 0.3,
        "{fine} vs {plain}"
    );
}

#[test]
fn a_play_marker_drawn_at_the_heard_position_drags_the_set_one() {
    use crate::atomic_value::{with_shown_block, LANE_ADJUST};
    let mut rig = Rig::plain("heard_marker");
    let end = rig.control("Play End").clone();
    end.value.set(0.5);
    end.heard.set_lanes(LANE_ADJUST);
    end.heard.stamp(&end.value, 10, 1.0);
    with_shown_block(10, || {
        rig.idle();
        let grab =
            super::panel_tests::marker_at_height(&rig.shapes, 1.0, 0.25) - egui::vec2(6.0, 0.0);
        rig.drag(grab, egui::vec2(-60.0, 0.0));
    });
    // Dragged left from the heard 1.0 by a few tenths; the base moves by as much.
    let value = end.value.get();
    assert!(
        value < 0.5 && value > 0.0,
        "the set end moved left from 0.5: {value}"
    );
}
