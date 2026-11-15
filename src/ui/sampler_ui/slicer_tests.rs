//! Test-only: the Sampler panel's Slicer through real frames: the mode toggle, the two lower
//! rows' one size, and (on a real app's Sampler track, the committed `sampler.clap`, its editor
//! window drawn as the app draws it) the Slicing and Play panes, their undo, the Status bar
//! lines, the marker snap on the plugin's onsets and the window's Ctrl+Z order.

use super::panel_tests::{
    button, knob_under, marker_at_height, plates, text, waveform_frame, Harness,
};
use super::*;
use crate::edit_history::GestureEdge;
use crate::ui::panel_probe::find_text;
use crate::SlimphonicApp;
use sample_asset::{BeatGrid, SliceMethod, SliceTable};

/// The lower row's plates, left to right.
fn lower_plates(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
    plates(shapes)[5..].to_vec()
}

/// Both lower rows: three panes of one height ending at one floor, and the panel keeps its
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
            vec!["KEYS", "LOOP", "DIRECTION"]
        } else {
            vec!["SLICING", "SLICE", "PLAY"]
        };
        for title in titles {
            text(&out.shapes, title);
        }
        seen.push((lower[0].top(), lower[0].bottom(), lower[2].right(), size));
    }
    assert_eq!(seen[0], seen[1], "the lower row and the panel do not move");
    let measured = measure_panel_size()
        - egui::Vec2::splat(crate::ui::panel_probe::MEASURED_SIZE_SAFETY_MARGIN);
    assert!(
        (measured - seen[0].3).length() < 0.5,
        "{measured:?} vs {:?}",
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

/// In Slicer mode Keys keep tempo is inert: a slice voice never keeps the song's tempo.
#[test]
fn keys_keep_tempo_is_inactive_in_slicer_mode() {
    let mut h = Harness::loaded();
    h.set("Stretch", 1.0);
    let shapes = h.shapes();
    let at = text(&shapes, "Keys keep tempo").center();
    h.click(at);
    assert_eq!(
        h.get("Keys Keep Tempo"),
        1.0,
        "live in Playback with Stretch on"
    );
    h.set("Mode", 1.0);
    h.click(at);
    assert_eq!(h.get("Keys Keep Tempo"), 1.0, "inert in Slicer mode");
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
}

impl Rig {
    fn new(tag: &str, samples: &[f32]) -> Self {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_slicer_panel_{tag}_{}.wav",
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

    /// The knob under `label`, dragged up by `dy` points.
    fn turn(&mut self, label: &str, dy: f32) {
        let knob = knob_under(&self.shapes, self.at(label)).center();
        self.drag(knob, egui::vec2(0.0, -dy));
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

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.wav).ok();
    }
}

fn set_method(method: SliceMethod) -> impl FnOnce(&mut SliceTable) {
    move |table| {
        table.set_method(method, &[]);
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
                .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Tempo"))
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
                "the Sample Tempo beside the grid only under Beats"
            );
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
        rig.turn("Sensitivity", 40.0);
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
        rig.turn("Count", -40.0);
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

/// Into Manual the shown slices stay, now as manual points.
#[test]
fn switching_to_manual_keeps_the_shown_points_as_manual_ones() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::slicer("manual");
        rig.click_text("Divisions");
        rig.edit(knobs(|k| k.count = 8));
        let shown: Vec<f32> = rig.slices().slices.iter().map(|s| s.slice.start).collect();
        assert_eq!(shown.len(), 8);
        rig.click_text("Manual");
        let after = rig.slices();
        assert_eq!(rig.table().method(), SliceMethod::Manual);
        let kept: Vec<f32> = after.slices.iter().map(|s| s.slice.start).collect();
        assert_eq!(kept, shown);
        assert!(!rig.table().manual_points().is_empty());
        assert!(after.slices[1..].iter().all(|s| s.slice.manual));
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
        // Clicks at 0.2 and 0.6 of two seconds.
        let mut samples = vec![0.0f32; 96_000];
        for at in [19_200usize, 57_600] {
            for k in 0..144 {
                samples[at + k] = if k % 2 == 0 { 0.9 } else { -0.9 } * (1.0 - k as f32 / 144.0);
            }
        }
        let mut rig = Rig::new("snap", &samples);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let onsets = loop {
            let cached = rig.app.tracks[rig.idx]
                .view
                .sampler_waveform_cache
                .onsets
                .clone();
            if let Some(onsets) = cached {
                break onsets;
            }
            assert!(std::time::Instant::now() < deadline, "never found");
            let mut out = vec![0.0f32; 512];
            rig.app.tracks[rig.idx]
                .track
                .render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
            rig.idle();
        };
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
        rig.turn("Gain", 30.0);
        let g1 = gain(&rig);
        rig.turn("Sensitivity", 40.0);
        let s1 = sensitivity(&rig);
        rig.turn("Gain", 30.0);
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
