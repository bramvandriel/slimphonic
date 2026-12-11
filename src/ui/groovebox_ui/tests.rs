//! The Groovebox panel through real pointer input, applied to the app as the editor
//! window applies it.

use super::*;
use crate::edit_history::UndoLane;
use crate::live_events::LiveEvent;
use crate::midi_generator::groovebox::FIRST_PAD_NOTE;
use crate::ui::drumkit_ui::KitOutcome;
use crate::ui::icons;
use crate::SlimphonicApp;

struct Window {
    ctx: egui::Context,
    time: f64,
    app: SlimphonicApp,
    idx: usize,
    playing: bool,
    /// The app's own sample drag this frame: its file, where it is, whether it was let go.
    app_drag: Option<(std::path::PathBuf, egui::Pos2, bool)>,
    /// The last frame's shape count and tessellated vertex count.
    painted: (usize, usize),
    /// Every text the last frame drew, with where.
    text_at: Vec<(String, egui::Rect)>,
    /// The modifiers held on every frame.
    modifiers: egui::Modifiers,
    /// The panel's size as the last frame drew it.
    size: egui::Vec2,
}

impl Window {
    fn new() -> Self {
        let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_GROOVEBOX_ID, "Beat");
        let mut window = Window {
            ctx: egui::Context::default(),
            time: 0.0,
            app,
            idx,
            playing: false,
            app_drag: None,
            painted: (0, 0),
            text_at: Vec::new(),
            modifiers: egui::Modifiers::NONE,
            size: egui::Vec2::ZERO,
        };
        window.plain(Vec::new());
        window
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(self.time),
            modifiers: self.modifiers,
            events,
            ..Default::default()
        };
        let track = &self.app.tracks[self.idx];
        let handle = track.slot.handle().unwrap().clone();
        let engine = track.track.clone();
        let pattern = track.groovebox.clone().unwrap();
        let playing = self.playing;
        let app_drag = self.app_drag.clone();
        let mut out = GrooveboxOutput::default();
        self.app.tracks[self.idx]
            .view
            .param_undo
            .bind(&handle.controls);
        let track_name = self.app.tracks[self.idx].name.clone();
        let track_id = self.app.tracks[self.idx].id;
        let scope = crate::param_undo::EditScope::enter();
        let pushed_before = self.app.tracks[self.idx].view.param_undo.pushed();
        let full = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let panel = GrooveboxCtx {
                    meter: TimeSignature::COMMON,
                    tempo_bpm: 120.0,
                    transport_playing: playing,
                    play: None,
                    app_drag: app_drag.as_ref().map(|(path, at, released)| AppDrag {
                        path,
                        local_pos: Some(*at),
                        released: *released,
                    }),
                    preset_host: None,
                    track_name: &track_name,
                    track_id,
                };
                out = draw_panel(ui, &handle, &engine, &pattern, panel);
            });
        });
        fn count(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Vec(v) => v.iter().map(count).sum(),
                _ => 1,
            }
        }
        self.text_at = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_string(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
            .collect();
        let shapes = full.shapes.iter().map(|s| count(&s.shape)).sum();
        let vertices = self
            .ctx
            .tessellate(full.shapes, 1.0)
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                _ => 0,
            })
            .sum();
        self.painted = (shapes, vertices);
        let id = self.app.tracks[self.idx].id;
        let track = &mut self.app.tracks[self.idx];
        track.view.param_undo.absorb(
            scope.finish(),
            &handle.controls,
            crate::param_undo::GestureInput::from_ctx(&self.ctx),
        );
        if track.view.param_undo.pushed() > pushed_before {
            track.window_lanes.record(UndoLane::Params);
        }
        self.size = out.size;
        self.app.apply_groovebox_output(id, out);
    }

    fn plain(&mut self, events: Vec<egui::Event>) {
        self.frame(events);
    }

    fn click(&mut self, at: egui::Pos2) {
        self.plain(vec![egui::Event::PointerMoved(at)]);
        self.plain(vec![button(true, at)]);
        self.plain(vec![button(false, at)]);
        self.plain(Vec::new());
    }

    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, steps: usize) {
        self.plain(vec![egui::Event::PointerMoved(from)]);
        self.plain(vec![button(true, from)]);
        for k in 1..=steps {
            let at = from + (to - from) * (k as f32 / steps as f32);
            self.plain(vec![egui::Event::PointerMoved(at)]);
        }
        self.plain(vec![button(false, to)]);
        self.plain(Vec::new());
    }

    fn text_rect(&self, text: &str) -> egui::Rect {
        self.text_at
            .iter()
            .find(|(t, _)| t == text)
            .unwrap_or_else(|| panic!("no {text:?} drawn: {:?}", self.text_at))
            .1
    }

    fn has_text(&self, text: &str) -> bool {
        self.text_at.iter().any(|(t, _)| t == text)
    }

    /// Clicks the name field, replaces its text with `name` and presses Enter.
    fn type_name(&mut self, name: &str) {
        let at = self.rect("header:name").center();
        self.click(at);
        let key = |key, pressed, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        self.plain(vec![
            key(egui::Key::A, true, egui::Modifiers::COMMAND),
            key(egui::Key::A, false, egui::Modifiers::COMMAND),
        ]);
        self.plain(vec![egui::Event::Text(name.to_string())]);
        self.plain(vec![
            key(egui::Key::Enter, true, egui::Modifiers::NONE),
            key(egui::Key::Enter, false, egui::Modifiers::NONE),
        ]);
        self.plain(Vec::new());
    }

    fn rect(&self, what: &str) -> egui::Rect {
        super::GEOMETRY.get(&self.ctx, what)
    }

    fn groovebox(&self) -> Groovebox {
        self.app.tracks[self.idx].groovebox.clone().unwrap()
    }

    /// The centre of step `step` of row `row`.
    fn step(&self, row: usize, step: usize) -> egui::Pos2 {
        let rect = self.rect(&format!("steps{row}"));
        let group = step_group(TimeSignature::COMMON);
        egui::pos2(
            rect.left() + step_cell_left(step, group) + 7.0,
            rect.center().y,
        )
    }

    fn note_ons(&self) -> Vec<(u8, u8)> {
        let engine = &self.app.tracks[self.idx].track;
        std::iter::from_fn(|| engine.pop_live_event())
            .filter_map(|e| match e {
                LiveEvent::NoteOn { note, velocity, .. } => Some((note, velocity)),
                _ => None,
            })
            .collect()
    }
}

fn button(pressed: bool, pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn the_blocks_stand_on_the_bar_grid_and_the_slots_end_at_the_tool_column() {
    let mut w = Window::new();
    let id = w.app.tracks[w.idx].id;
    w.app.add_groovebox_row(id);
    w.plain(Vec::new());
    let (row0, row1, bar) = (w.rect("row0"), w.rect("row1"), w.rect("bar"));
    assert!((row0.height() - ROW_HEIGHT).abs() < 0.5, "{row0:?}");
    assert!(
        (row1.top() - row0.bottom() - GAP).abs() < 0.5,
        "rows {row0:?} {row1:?}"
    );
    let bake = w.rect("bake");
    assert!(
        (bake.right() - row0.right()).abs() < 1.0,
        "Bake MIDI {bake:?} ends at the tool column {row0:?}"
    );
    let steps = w.rect("steps0");
    assert!(
        (steps.width() - step_row_size(16, 4).x).abs() < 0.5,
        "{steps:?}"
    );
    // Length stands over the steps: its label starts where they do.
    assert!(
        bar.left() <= row0.left() + 0.5,
        "the bar starts at the rows {bar:?}"
    );
    let plus = w.rect("plus");
    assert!(
        plus.top() > row1.bottom(),
        "the Plus row is under the last row"
    );
}

#[test]
fn a_step_click_lights_it_in_one_undo_step_and_sounds_it_while_stopped() {
    let mut w = Window::new();
    let _ = w.note_ons();
    let at = w.step(0, 4);
    w.click(at);
    assert_eq!(w.groovebox().pattern().rows[0].steps[4], 100);
    assert_eq!(w.note_ons(), vec![(FIRST_PAD_NOTE, 100)], "the hit sounds");
    w.app.undo();
    assert_eq!(w.groovebox().pattern().rows[0].steps[4], 0);

    w.playing = true;
    w.plain(Vec::new());
    let _ = w.note_ons();
    w.click(at);
    assert_eq!(w.groovebox().pattern().rows[0].steps[4], 100);
    assert!(w.note_ons().is_empty(), "the song plays it, not the click");
}

fn wheel(up: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, if up { 1.0 } else { -1.0 }),
        modifiers,
    }
}

/// Runs `f` under a scheme where Alt with the mouse works, so Alt is the velocity wheel's key.
fn alt_usable<R>(f: impl FnOnce() -> R) -> R {
    crate::controls::with_scheme(
        crate::controls::Controls::preset_with(crate::controls::Preset::Slimphonic, true),
        f,
    )
}

fn alt() -> egui::Modifiers {
    egui::Modifiers {
        alt: true,
        ..Default::default()
    }
}

#[test]
fn alt_wheel_over_a_step_changes_its_level_in_groovebox_and_schrittmacher() {
    alt_usable(|| {
        let mut w = Window::new();
        let at = w.step(0, 4);
        w.plain(vec![egui::Event::PointerMoved(at)]);
        w.modifiers = alt();
        w.plain(vec![wheel(true, alt())]);
        assert_eq!(
            w.groovebox().pattern().rows[0].steps[4],
            0,
            "an unlit step does nothing"
        );
        w.modifiers = egui::Modifiers::NONE;
        w.click(at);
        w.modifiers = alt();
        w.plain(vec![wheel(false, alt())]);
        assert_eq!(w.groovebox().pattern().rows[0].steps[4], 95, "5 per notch");
        let fine = egui::Modifiers {
            shift: true,
            ..alt()
        };
        w.modifiers = fine;
        w.plain(vec![wheel(true, alt())]);
        assert_eq!(w.groovebox().pattern().rows[0].steps[4], 96, "1 when fine");
    });
}

#[test]
fn three_alt_wheel_notches_on_a_step_undo_as_one_step() {
    alt_usable(|| {
        let mut w = Window::new();
        let at = w.step(0, 4);
        w.click(at);
        w.plain(vec![egui::Event::PointerMoved(at)]);
        w.modifiers = alt();
        for _ in 0..3 {
            w.plain(vec![wheel(false, alt())]);
        }
        assert_eq!(w.groovebox().pattern().rows[0].steps[4], 85);
        w.modifiers = egui::Modifiers::NONE;
        w.app.undo();
        assert_eq!(
            w.groovebox().pattern().rows[0].steps[4],
            100,
            "the whole burst"
        );
        w.app.undo();
        assert_eq!(
            w.groovebox().pattern().rows[0].steps[4],
            0,
            "then the click"
        );
    });
}

#[test]
fn a_knob_drag_is_one_undo_step() {
    let mut w = Window::new();
    let id = format!(
        "{:?}",
        egui::Id::new(("groovebox_row_knob", "vel", salt(&w), 0))
    );
    let knob = w.rect(&id).center();
    w.drag(knob, knob - egui::vec2(0.0, 40.0), 8);
    let velocity = w.groovebox().pattern().rows[0].velocity;
    assert!(velocity > 100, "dragged up: {velocity}");
    w.app.undo();
    assert_eq!(
        w.groovebox().pattern().rows[0].velocity,
        100,
        "the whole drag"
    );
}

fn salt(w: &Window) -> usize {
    Arc::as_ptr(w.app.tracks[w.idx].slot.handle().unwrap()) as usize
}

#[test]
fn plus_adds_a_row_and_undo_takes_it_away() {
    let mut w = Window::new();
    assert_eq!(w.groovebox().rows, 1);
    let plus = w.rect("plus").center();
    w.click(plus);
    assert_eq!(w.groovebox().rows, 2);
    w.app.undo();
    assert_eq!(w.groovebox().rows, 1);
}

#[test]
fn bake_midi_adds_the_slot_as_a_library_clip() {
    let mut w = Window::new();
    let at = w.step(0, 0);
    w.click(at);
    let before = w.app.midi_library.len();
    let bake = w.rect("bake").center();
    w.click(bake);
    assert_eq!(w.app.midi_library.len(), before + 1);
    assert_eq!(w.app.midi_library.last().unwrap().name, "Beat");
}

#[test]
fn a_slot_button_selects_its_slot_and_keeps_the_others() {
    let mut w = Window::new();
    let at = w.step(0, 0);
    w.click(at);
    let b = w.rect("slot1").center();
    w.click(b);
    let g = w.groovebox();
    assert_eq!(g.selected, 1);
    assert!(g.pattern().is_empty(), "slot B starts empty");
    assert_eq!(g.slots[0].rows[0].steps[0], 100, "slot A kept its step");
}

/// The cached size at each scale is that scale's own measurement, whichever scale was asked
/// first. (Today's layout is the same at every scale, so this guards the cache key, not a
/// difference.)
#[test]
fn the_groovebox_size_follows_the_ui_scale() {
    let g = Groovebox::new(TimeSignature::COMMON);
    for scale in [1.0, 2.0, 1.0] {
        assert_eq!(
            measure_panel_size_at(scale, &g, TimeSignature::COMMON),
            measure_panel_size_uncached(scale, &g, TimeSignature::COMMON),
            "scale {scale}"
        );
    }
}

#[test]
fn the_measured_size_grows_by_one_row_per_row() {
    let mut g = Groovebox::new(TimeSignature::COMMON);
    let one = measure_panel_size(&g, TimeSignature::COMMON);
    g.rows = 2;
    let two = measure_panel_size(&g, TimeSignature::COMMON);
    assert!(
        (two.y - one.y - (ROW_HEIGHT + GAP)).abs() < 0.5,
        "{one:?} -> {two:?}"
    );
    assert!((two.x - one.x).abs() < 0.5, "rows never change the width");
    g.length = 32;
    let long = measure_panel_size(&g, TimeSignature::COMMON);
    assert!(
        long.x > two.x,
        "32 steps are wider than 16: {two:?} {long:?}"
    );
}

#[test]
fn f1_toggles_the_shortcut_list() {
    let mut w = Window::new();
    let open_id = egui::Id::new(("groovebox_shortcuts_open", salt(&w)));
    let f1 = || egui::Event::Key {
        key: egui::Key::F1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    w.plain(vec![f1()]);
    assert_eq!(w.ctx.data(|d| d.get_temp::<bool>(open_id)), Some(true));
    w.plain(vec![f1()]);
    assert_eq!(w.ctx.data(|d| d.get_temp::<bool>(open_id)), Some(false));
}

#[test]
fn groovebox_f1_follows_a_remap() {
    let mut w = Window::new();
    let remap = [("undo".to_string(), serde_json::json!("F5"))].into();
    crate::actions::install(&w.ctx, crate::actions::Keymap::new(Some(&remap)));
    let f1 = egui::Event::Key {
        key: egui::Key::F1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    w.plain(vec![f1]);
    w.plain(Vec::new());
    let shown: String = w.text_at.iter().map(|t| t.0.as_str()).collect();
    assert!(shown.contains("F5"), "{shown}");
    assert!(!shown.contains("Ctrl + Z"), "{shown}");
}

#[test]
fn note_length_is_inactive_on_a_run_pad() {
    let mut w = Window::new();
    let id = format!(
        "{:?}",
        egui::Id::new(("groovebox_row_knob", "len", salt(&w), 0))
    );
    let knob = w.rect(&id).center();
    w.drag(knob, knob - egui::vec2(0.0, 40.0), 8);
    assert_eq!(w.groovebox().pattern().rows[0].note_length, 1, "Run: inert");
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    crate::parameters::apply_user_edit(&handle.controls[MODE_BASE_ID], 1.0);
    w.plain(Vec::new());
    w.drag(knob, knob - egui::vec2(0.0, 40.0), 8);
    assert!(
        w.groovebox().pattern().rows[0].note_length > 1,
        "Gate: it turns"
    );
}

fn has_rect(w: &Window, what: &str) -> bool {
    super::GEOMETRY.try_get(&w.ctx, what).is_some()
}

#[test]
fn picking_env_opens_the_envelope_dialog_with_the_pads_sample() {
    let mut w = Window::new();
    let wav = std::env::temp_dir().join(format!("groovebox_env_{}.wav", std::process::id()));
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
    let path = wav.display().to_string();
    let engine = w.app.tracks[w.idx].track.clone();
    assert_eq!(
        engine.with_clap_main_thread(|m| m.load_drum_pad(0, &path)),
        Some(true)
    );
    assert_eq!(
        engine
            .with_clap_main_thread(|m| m.drum_pad_path(0))
            .flatten(),
        Some(path.clone()),
        "the host reads the pad's file back"
    );
    assert_eq!(
        engine
            .with_clap_main_thread(|m| m.drum_pad_path(1))
            .flatten(),
        None
    );

    w.plain(Vec::new());
    let mode = w.rect("mode0").center();
    w.click(mode);
    let env = w.rect("mode0_2").center();
    w.click(env);
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    assert_eq!(crate::ui::drumkit_ui::pad_mode(&handle, 0), MODE_ENVELOPE);
    assert!(has_rect(&w, "env_view0"), "the dialog shows");

    // Leaving Env closes it.
    crate::parameters::apply_user_edit(&handle.controls[MODE_BASE_ID], 1.0);
    w.plain(Vec::new());
    assert!(!has_rect(&w, "env_view0"));
    std::fs::remove_file(&wav).ok();
}

#[test]
fn a_sample_dropped_under_the_rows_fills_the_next_pad_and_its_row() {
    let mut w = Window::new();
    let wav = std::env::temp_dir().join(format!("groovebox_drop_{}.wav", std::process::id()));
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
    // Right of the Plus button, still on its row.
    let at = w.rect("plus").right_center() + egui::vec2(200.0, 0.0);
    w.app_drag = Some((wav.clone(), at, false));
    w.plain(Vec::new());
    w.app_drag = Some((wav.clone(), at, true));
    w.plain(Vec::new());
    w.app_drag = None;
    w.app.grow_groovebox_rows_to_filled_pads();
    w.plain(Vec::new());
    let engine = w.app.tracks[w.idx].track.clone();
    assert_eq!(
        engine
            .with_clap_main_thread(|m| m.drum_pad_path(1))
            .flatten(),
        Some(wav.display().to_string()),
        "pad 2, the one under row 1"
    );
    assert_eq!(w.groovebox().rows, 2, "its row shows");
    std::fs::remove_file(&wav).ok();
}

impl Window {
    /// An OS drop of `paths` on the panel, then a quiet frame.
    fn drop_files(&mut self, paths: &[std::path::PathBuf]) {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            time: Some(self.time),
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let track = &self.app.tracks[self.idx];
        let handle = track.slot.handle().unwrap().clone();
        let engine = track.track.clone();
        let pattern = track.groovebox.clone().unwrap();
        crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let panel = GrooveboxCtx {
                    meter: TimeSignature::COMMON,
                    tempo_bpm: 120.0,
                    transport_playing: false,
                    play: None,
                    app_drag: None,
                    preset_host: None,
                    track_name: "Beat",
                    track_id: 0,
                };
                draw_panel(ui, &handle, &engine, &pattern, panel);
            });
        });
        self.plain(Vec::new());
    }
}

#[test]
fn files_dropped_on_the_groovebox_fill_pads_and_a_kit_imports() {
    let mut w = Window::new();
    let dir = std::env::temp_dir().join(format!("groovebox_multi_drop_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let write = |name: &str| {
        let path = dir.join(name);
        wav_writer::write_wav_f32(&path, 1, 48_000, &tone).unwrap();
        path
    };
    let (a, b) = (write("a.wav"), write("b.wav"));
    let engine = w.app.tracks[w.idx].track.clone();
    let pad = |n: u32| {
        engine
            .with_clap_main_thread(|m| m.drum_pad_path(n))
            .flatten()
    };
    w.drop_files(&[a.clone(), b.clone()]);
    assert_eq!(pad(0), Some(a.display().to_string()));
    assert_eq!(pad(1), Some(b.display().to_string()));
    w.app.grow_groovebox_rows_to_filled_pads();
    assert_eq!(w.groovebox().rows, 2, "both rows show");

    let kit = dir.join("full_kit.sfz");
    std::fs::write(&kit, "<region> sample=a.wav key=40\n").unwrap();
    w.drop_files(&[kit, write("c.wav")]);
    assert!(pad(0).is_some_and(|p| p.ends_with("a.wav")));
    assert_eq!(pad(1), None, "the kit replaced the pads");
    assert_eq!(pad(2), None, "the audio file beside the kit is ignored");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_mode_dropdown_sets_the_pads_mode() {
    let mut w = Window::new();
    let mode = w.rect("mode0").center();
    w.click(mode);
    let gate = w.rect("mode0_1").center();
    w.click(gate);
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    assert_eq!(crate::ui::drumkit_ui::pad_mode(&handle, 0), 1, "Gate");
}

#[test]
fn the_window_is_never_shorter_than_six_rows() {
    let mut g = Groovebox::new(TimeSignature::COMMON);
    let one = window_content_size(&g, TimeSignature::COMMON);
    g.rows = 6;
    let six = window_content_size(&g, TimeSignature::COMMON);
    g.rows = 8;
    let eight = window_content_size(&g, TimeSignature::COMMON);
    assert_eq!(one, six, "one row opens as tall as six");
    assert!(eight.y > six.y, "more rows grow it: {six:?} {eight:?}");
}

#[test]
fn the_row_menu_puts_the_fills_on_one_line_and_has_no_invert() {
    let ctx = crate::fonts::context();
    let mut texts = Vec::new();
    let mut fill_rows = Vec::new();
    let output = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let _ = step_tools_menu(ui, true);
        });
    });
    for shape in &output.shapes {
        if let egui::Shape::Text(t) = &shape.shape {
            texts.push(t.galley.text().to_string());
            if ["2", "3", "4", "6"].contains(&t.galley.text()) {
                fill_rows.push(t.pos.y.round() as i32);
            }
        }
    }
    assert!(texts.iter().any(|t| t == "Fill"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Invert"), "{texts:?}");
    assert_eq!(fill_rows.len(), 4, "{texts:?}");
    assert!(
        fill_rows.iter().all(|&y| y == fill_rows[0]),
        "2 / 3 / 4 / 6 on one line: {fill_rows:?}"
    );
}

#[test]
fn every_mode_dropdown_is_one_width_whatever_it_shows() {
    let mut w = Window::new();
    let id = w.app.tracks[w.idx].id;
    w.app.add_groovebox_row(id);
    w.app.add_groovebox_row(id);
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    // Run, Gate, Env on the three rows.
    crate::parameters::apply_user_edit(&handle.controls[MODE_BASE_ID + 1], 1.0);
    crate::parameters::apply_user_edit(&handle.controls[MODE_BASE_ID + 2], 2.0);
    w.plain(Vec::new());
    let widths: Vec<f32> = (0..3)
        .map(|i| w.rect(&format!("mode{i}")).width())
        .collect();
    assert!(
        widths.iter().all(|x| (x - widths[0]).abs() < 0.5),
        "{widths:?}"
    );
}

/// The panel's measured columns, in the test fonts' context.
fn columns(w: &Window) -> Columns {
    let mut cols = None;
    let _ = crate::headless_frame::run_frame(
        &w.ctx,
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                cols = Some(Columns::new(ui, 16, TimeSignature::COMMON));
            });
        },
    );
    cols.unwrap()
}

#[test]
fn browse_and_clear_are_as_wide_as_init() {
    let w = Window::new();
    for what in ["browse", "clear"] {
        let width = w.rect(what).width();
        assert!((width - BAR_CELL).abs() < 0.5, "{what} is {width}");
    }
}

#[test]
fn length_label_starts_at_the_first_step_column() {
    let w = Window::new();
    let label = w.rect("length_label");
    let steps = w.rect("steps0");
    assert!(
        (label.left() - steps.left()).abs() < 1.0,
        "{label:?} {steps:?}"
    );
}

#[test]
fn mode_column_is_drawn_at_the_width_its_narrow_padding_needs() {
    let w = Window::new();
    let cols = columns(&w);
    let drawn = w.rect("mode0").width();
    assert!((drawn - cols.mode).abs() < 0.5, "drawn {drawn}");
}

#[test]
fn row_controls_are_evenly_spaced_with_wider_outer_gaps() {
    let w = Window::new();
    let rects: Vec<egui::Rect> = (0..CONTROLS).map(|k| w.rect(&format!("ctl{k}"))).collect();
    let gaps: Vec<f32> = rects
        .windows(2)
        .map(|p| p[1].left() - p[0].right())
        .collect();
    assert!(
        gaps.iter().all(|g| (g - gaps[0]).abs() < 0.5),
        "uneven {gaps:?}"
    );
    let pad_gap = rects[0].left() - w.rect("pad0").right();
    let steps_gap = w.rect("steps0").left() - rects[CONTROLS - 1].right();
    for outer in [pad_gap, steps_gap] {
        assert!(
            outer >= 1.5 * GAP - 0.5 && outer > gaps[0],
            "{outer} {gaps:?}"
        );
    }
}

#[test]
fn every_header_is_centred_over_its_control() {
    let mut w = Window::new();
    w.plain(Vec::new());
    for k in 0..CONTROLS {
        let (head, rect) = (w.rect(&format!("header{k}")), w.rect(&format!("ctl{k}")));
        assert!(
            (head.center().x - rect.center().x).abs() < 0.5,
            "header {k} at {head:?}, control {rect:?}"
        );
    }
}

#[test]
fn minus_removes_the_last_row_and_undo_restores_it() {
    let mut w = Window::new();
    let id = w.app.tracks[w.idx].id;
    w.app.add_groovebox_row(id);
    w.plain(Vec::new());
    let minus = w.rect("minus").center();
    w.click(minus);
    assert_eq!(w.groovebox().rows, 1);
    w.app.undo();
    assert_eq!(w.groovebox().rows, 2);
}

#[test]
fn minus_is_hidden_at_one_row() {
    let w = Window::new();
    assert!(!has_rect(&w, "minus"));
}

#[test]
fn init_resets_rows_and_steps_and_undo_restores_them() {
    let mut w = Window::new();
    let id = w.app.tracks[w.idx].id;
    w.app.add_groovebox_row(id);
    w.app.add_groovebox_row(id);
    let mut g = w.groovebox();
    g.pattern_mut().rows[1].steps[0] = 100;
    w.app.apply_groovebox_edit(id, g, GestureEdge::Instant);
    let wav = std::env::temp_dir().join(format!("groovebox_init_{}.wav", std::process::id()));
    wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.25; 4800]).unwrap();
    let handle = w.app.tracks[w.idx].track.clone();
    // A pad past the row count holds a sample too.
    handle.with_clap_main_thread(|m| m.load_drum_pad(5, &wav.display().to_string()));
    let named = |w: &Window| {
        crate::midi_clip::note_name_override(
            FIRST_PAD_NOTE + 5,
            &w.app.tracks[w.idx].track.note_names_cached(),
        )
        .is_some()
    };
    assert!(named(&w));
    w.plain(Vec::new());
    let before = w.groovebox();
    let init = w.rect("bar").left_top() + egui::vec2(6.0, 6.0);
    w.click(init);
    w.plain(Vec::new());
    let after = w.groovebox();
    assert_eq!(after, Groovebox::new(TimeSignature::COMMON));
    assert!(!named(&w), "every pad is empty");
    w.app.undo();
    assert_eq!(w.groovebox(), before, "undo brings back the rows and steps");
    assert!(named(&w), "undo brings the sample back");
    std::fs::remove_file(&wav).ok();
}

/// The cost of the rich look on the Groovebox panel: shapes and tessellated vertices per
/// frame, flat against rich (run with `--nocapture` for the numbers).
#[test]
fn the_rich_look_costs_a_bounded_number_of_extra_shapes() {
    use crate::ui::widgets::look::Look;
    let mut w = Window::new();
    Look::set(&w.ctx, Look::Flat);
    w.plain(Vec::new());
    let flat = w.painted;
    Look::set(&w.ctx, Look::Rich);
    w.plain(Vec::new());
    let rich = w.painted;
    println!("groovebox shapes/vertices: flat {flat:?}, rich {rich:?}");
    assert!(rich.0 < flat.0 * 2, "{flat:?} -> {rich:?}");
}

fn jobs_for(path: &str) -> usize {
    PEAK_JOBS
        .lock()
        .unwrap()
        .iter()
        .filter(|p| *p == path)
        .count()
}

fn pad_with_file(w: &Window, name: &str, bad: bool) -> (std::path::PathBuf, String) {
    let wav = std::env::temp_dir().join(format!("{name}_{}.wav", std::process::id()));
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    wav_writer::write_wav_f32(&wav, 1, 48_000, &tone).unwrap();
    let path = wav.display().to_string();
    let engine = w.app.tracks[w.idx].track.clone();
    assert_eq!(
        engine.with_clap_main_thread(|m| m.load_drum_pad(0, &path)),
        Some(true)
    );
    if bad {
        std::fs::write(&wav, b"not audio").unwrap();
    }
    (wav, path)
}

#[test]
fn the_env_dialog_never_decodes_on_the_gui_thread() {
    let w = Window::new();
    let (wav, path) = pad_with_file(&w, "groovebox_peaks_async", false);
    let engine = w.app.tracks[w.idx].track.clone();
    assert!(
        pad_peaks(&w.ctx, &engine, 0).is_none(),
        "first frame: no peaks yet"
    );
    assert_eq!(jobs_for(&path), 1, "one request");
    let mut landed = None;
    for _ in 0..500 {
        landed = pad_peaks(&w.ctx, &engine, 0);
        if landed.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        landed.is_some_and(|p| !p.peaks.is_empty()),
        "the peaks land"
    );
    assert_eq!(jobs_for(&path), 1, "and were asked for once");
    std::fs::remove_file(&wav).ok();
}

#[test]
fn a_pad_file_that_fails_is_not_decoded_again() {
    let w = Window::new();
    let (wav, path) = pad_with_file(&w, "groovebox_peaks_bad", true);
    let engine = w.app.tracks[w.idx].track.clone();
    for _ in 0..60 {
        assert!(pad_peaks(&w.ctx, &engine, 0).is_none());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(jobs_for(&path), 1);
    std::fs::remove_file(&wav).ok();
}

/// A kit whose pads sit on their own keys (an SFZ import: pad 1 on key 26) still plays pad
/// i from row i, on a step click and in the pattern; it once played key 36 + i, the pad
/// ten rows further down.
#[test]
fn row_i_plays_pad_i_on_the_key_the_kit_put_it() {
    let mut w = Window::new();
    let track = w.app.tracks[w.idx].track.clone();
    let moved = track
        .with_clap_main_thread(|main| main.set_drum_pad_key(0, Some(26)))
        .unwrap_or(false);
    assert!(moved, "the Groovebox's kit moves its pad");
    assert_eq!(pad_keys(&track)[..2], [26, FIRST_PAD_NOTE + 1]);

    let _ = w.note_ons();
    let at = w.step(0, 0);
    w.click(at);
    assert_eq!(
        w.note_ons(),
        vec![(26, 100)],
        "the click sounds pad 1 on its key"
    );
    let notes = w.app.render_groovebox(w.idx, 0).notes;
    assert_eq!(notes.iter().map(|n| n.note).collect::<Vec<_>>(), [26]);
}

#[test]
fn the_header_row_has_name_and_three_bus_knobs_on_one_centre_and_no_undo_redo() {
    let w = Window::new();
    let (name, glue, transients, warmth) = (
        w.rect("header:name"),
        w.rect("header:glue"),
        w.rect("header:transients"),
        w.rect("header:warmth"),
    );
    let label = w.text_rect(crate::ui::automation_ui::CLIP_NAME_LABEL);
    assert!(!w.has_text("Name"), "no bare Name");
    // Undo and redo stay on the wrapper bar only (Bram, 2026-11-05).
    assert!(
        !w.has_text(crate::ui::icons::UNDO) && !w.has_text(crate::ui::icons::REDO),
        "no undo/redo pair in the panel"
    );
    let centres = [
        label.center().y,
        name.center().y,
        glue.center().y,
        transients.center().y,
        warmth.center().y,
    ];
    for c in centres {
        // A text galley sits on the pixel grid: up to a pixel off its widget's centre.
        assert!((c - centres[2]).abs() <= 1.0, "centres {centres:?}");
    }
    assert!(label.right() < name.left(), "Name, then its field");
    assert!(
        name.right() < glue.left()
            && glue.right() < transients.left()
            && transients.right() < warmth.left(),
        "the bus knobs follow, in the bus's signal order"
    );
    assert!(
        (warmth.right() - w.rect("row0").right()).abs() <= 1.0,
        "and end at the panel's right edge"
    );
    assert!(
        w.rect("bar").top() > glue.bottom(),
        "the header is above the top bar"
    );
}

#[test]
fn baking_names_the_clip_from_the_header_name_made_unique() {
    let mut w = Window::new();
    let at = w.step(0, 0);
    w.click(at);
    let bake = w.rect("bake").center();
    w.click(bake);
    assert_eq!(
        w.app.midi_library.last().unwrap().name,
        "Beat",
        "the track's name until one is typed"
    );
    w.type_name("Four on the floor");
    assert_eq!(w.groovebox().name, "Four on the floor");
    w.click(bake);
    w.click(bake);
    let names: Vec<&str> = w.app.midi_library.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        &names[names.len() - 2..],
        ["Four on the floor", "Four on the floor 1"],
        "{names:?}"
    );
}

#[test]
fn the_bus_knobs_drive_the_kits_glue_transients_and_warmth() {
    use crate::ui::drumkit_ui::{GLUE_PARAM_ID, TRANSIENTS_PARAM_ID, WARMTH_PARAM_ID};
    let mut w = Window::new();
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    for (knob, param) in [
        ("header:glue", GLUE_PARAM_ID),
        ("header:transients", TRANSIENTS_PARAM_ID),
        ("header:warmth", WARMTH_PARAM_ID),
    ] {
        let before = handle.controls[param].value.get();
        let at = w.rect(knob).center();
        w.drag(at, at - egui::vec2(0.0, 30.0), 8);
        assert_ne!(handle.controls[param].value.get(), before, "{knob}");
    }
}

#[test]
fn the_name_round_trips_through_the_project_file() {
    let mut g = Groovebox::new(TimeSignature::COMMON);
    g.name = "Boom bap".to_string();
    let json = serde_json::to_string(&crate::project::groovebox_to_data(&g)).unwrap();
    let data: crate::project::GrooveboxData = serde_json::from_str(&json).unwrap();
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let loaded = crate::project::groovebox_from_data(data, TimeSignature::COMMON, &mut warnings);
    assert_eq!(loaded.name, "Boom bap");
    let unnamed = serde_json::to_string(&crate::project::groovebox_to_data(&Groovebox::new(
        TimeSignature::COMMON,
    )))
    .unwrap();
    assert!(!unnamed.contains("name"), "no name, no key: {unnamed}");
}

#[test]
fn the_groovebox_len_knob_shows_its_length() {
    let w = Window::new();
    let knob = w.rect(&format!("ctl{}", MODE_AT + 1));
    let length = w.groovebox().pattern().rows[0].note_length.to_string();
    // The same digits may be drawn elsewhere (a header, a step); the one inside the knob counts.
    let shown = w
        .text_at
        .iter()
        .find(|(t, at)| *t == length && knob.contains(at.center()))
        .unwrap_or_else(|| panic!("{length:?} not drawn in {knob:?}: {:?}", w.text_at));
    assert!(
        (shown.1.center() - knob.center()).length() < 0.5,
        "{shown:?} vs {knob:?}"
    );
}

#[test]
fn the_choke_knob_shows_its_group_in_its_centre() {
    let w = Window::new();
    let knob = w.rect("ctl3");
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    let group = handle.controls[SLOT_CHOKE_GROUP].value.get().round() as usize;
    let label = CHOKE_LABELS[group];
    let shown = w
        .text_at
        .iter()
        .find(|(t, at)| *t == label && knob.contains(at.center()))
        .unwrap_or_else(|| panic!("{label:?} not drawn in {knob:?}: {:?}", w.text_at));
    assert!(
        (shown.1.center() - knob.center()).length() < 0.5,
        "{shown:?} vs {knob:?}"
    );
}

/// The header's "Clip name" says on hover what the name is for: the clip Bake MIDI places.
#[test]
fn the_clip_name_label_says_on_hover_it_names_the_baked_clip() {
    let mut w = Window::new();
    let at = w
        .text_rect(crate::ui::automation_ui::CLIP_NAME_LABEL)
        .center();
    w.plain(vec![egui::Event::PointerMoved(at)]);
    let shown = (0..40).any(|_| {
        w.plain(Vec::new());
        w.has_text(crate::texts::text("groovebox.name"))
    });
    assert!(shown, "the hover: {:?}", w.text_at);
}

/// A kit with warnings, long enough that its old message row wrapped, and the folder it sits in.
fn warned_kit(dir: &std::path::Path) -> std::path::PathBuf {
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    wav_writer::write_wav_f32(&dir.join("a.wav"), 1, 48_000, &tone).unwrap();
    let kit = dir.join("full_kit.sfz");
    std::fs::write(
        &kit,
        "<region> sample=a.wav key=40 pitcheg_attack=0.1 amp_veltrack_oncc1=3 fil_gain=2 \
         eg01_time1=1 lfo01_freq=2 lfo01_pitch=5 amplfo_depth=3 fillfo_depth=2 pitchlfo_depth=4\n\
         <region> key=38\n<region> sample=missing.wav\n",
    )
    .unwrap();
    kit
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("groovebox_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Window {
    /// The line the window hands the Status bar, once.
    fn status(&self) -> Option<(crate::app_state::Severity, String)> {
        let handle = self.app.tracks[self.idx].slot.handle().unwrap().clone();
        kit_window(&handle).take_status(&self.ctx)
    }
}

/// A kit import with many warnings: the window's content still fits its measured size, no
/// message row is drawn, the warning mark follows Browse and the Status bar got the outcome.
#[test]
fn a_kit_import_with_warnings_fits_the_measured_window_and_marks_the_problems() {
    let mut w = Window::new();
    let dir = TempDir::new("warned");
    let kit = warned_kit(&dir.0);
    w.drop_files(&[kit]);
    let (severity, line) = w.status().expect("the outcome");
    assert_eq!(severity, crate::app_state::Severity::Info);
    assert!(line.starts_with("Loaded 1 pad(s)"), "{line}");
    // A second, very long problem: the old message row wrapped it under the bar.
    let handle = w.app.tracks[w.idx].slot.handle().unwrap().clone();
    let long = "A very long warning that no window is wide enough for. ".repeat(40);
    kit_window(&handle).post(&w.ctx, KitOutcome::problem(long));
    w.plain(Vec::new());
    w.plain(Vec::new());
    let measured = measure_panel_size(&w.groovebox(), TimeSignature::COMMON);
    assert!(
        w.size.y <= measured.y && w.size.x <= measured.x,
        "the content {:?} fits the window {measured:?}",
        w.size
    );
    assert!(
        !w.text_at.iter().any(|(t, _)| t.contains("regions had no")),
        "no message row"
    );
    let mark = w.text_rect(icons::WARNING);
    let browse = w.rect("browse");
    assert!(
        mark.min.x >= browse.max.x,
        "after Browse: {browse:?} {mark:?}"
    );
    assert!(
        (mark.center().y - browse.center().y).abs() < 4.0,
        "{browse:?} {mark:?}"
    );
    let cols = columns(&w);
    assert!(
        mark.max.x <= cols.steps_left() - GAP + 0.5,
        "the slot was reserved: {mark:?}"
    );
}

/// A clean import: no mark; the Status bar has the outcome and the pads the window leaves out.
#[test]
fn a_clean_kit_import_leaves_no_mark_and_says_what_it_loaded() {
    let mut w = Window::new();
    let dir = TempDir::new("clean");
    let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    let mut sfz = String::new();
    for key in 36..56 {
        let name = format!("k{key}.wav");
        wav_writer::write_wav_f32(&dir.0.join(&name), 1, 48_000, &tone).unwrap();
        sfz.push_str(&format!("<region> sample={name} key={key}\n"));
    }
    let kit = dir.0.join("full_kit.sfz");
    std::fs::write(&kit, sfz).unwrap();
    w.drop_files(&[kit]);
    assert!(!w.has_text(icons::WARNING), "no mark");
    let (severity, line) = w.status().expect("the outcome");
    assert_eq!(severity, crate::app_state::Severity::Info);
    assert!(
        line.starts_with("Loaded 20 pad(s), 20 layer(s) from full_kit.sfz"),
        "{line}"
    );
    assert!(
        line.ends_with("This window shows 16 pads: the other 4 play but are not shown."),
        "the hidden pads ride with the outcome: {line}"
    );
}

/// An import that reads nothing: the mark and a short warning on the Status bar.
#[test]
fn a_failed_kit_import_shows_the_mark_and_warns_on_the_status_bar() {
    let mut w = Window::new();
    let dir = TempDir::new("failed");
    let idf = dir.0.join("names.idf");
    std::fs::write(&idf, "").unwrap();
    w.drop_files(&[idf]);
    assert!(w.has_text(icons::WARNING), "the mark");
    let (severity, line) = w.status().expect("a warning");
    assert_eq!(severity, crate::app_state::Severity::Warn);
    assert!(line.contains("1 problem"), "{line}");
    assert!(
        !w.text_at.iter().any(|(t, _)| t.contains("No .sfz")),
        "no message row"
    );
}

/// Clicking the mark opens the full text under it; a click outside drops it and the mark is gone.
#[test]
fn the_mark_opens_its_text_and_a_click_outside_drops_it() {
    let mut w = Window::new();
    let dir = TempDir::new("mark");
    let idf = dir.0.join("names.idf");
    std::fs::write(&idf, "").unwrap();
    w.drop_files(&[idf]);
    let mark = w.text_rect(icons::WARNING).center();
    w.click(mark);
    assert!(
        w.text_at
            .iter()
            .any(|(t, _)| t.starts_with("No .sfz file found")),
        "the full text"
    );
    w.click(egui::pos2(1390.0, 890.0));
    assert!(!w.has_text(icons::WARNING), "read, so dropped");
}
