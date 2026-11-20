//! Tests: the Drum Kit's panel through real frames on the committed `drumkit.clap`: the 16 pads
//! it shows and the line naming the ones it does not, files dropped on the pads, a kit import,
//! the selection clamp, and a kit with pads past 16 through save and reopen.

use super::*;
use crate::ui::panel_probe::find_text;

/// A Drum Kit track drawn in its panel, and a folder of sample files; both go with the rig.
struct Rig {
    ctx: egui::Context,
    app: crate::SlimphonicApp,
    idx: usize,
    panel: egui::Id,
    shapes: Vec<egui::epaint::ClippedShape>,
    time: f64,
    dir: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic_drumkit_panel_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Kit",
        );
        let mut rig = Self {
            ctx: crate::fonts::context(),
            app,
            idx,
            panel: egui::Id::NULL,
            shapes: Vec::new(),
            time: 0.0,
            dir,
        };
        rig.frame(Vec::new());
        rig
    }

    fn handle(&self) -> Arc<InstrumentHandle> {
        match &self.app.tracks[self.idx].slot {
            crate::InstrumentSlot::Plugin(h) => h.clone(),
            _ => panic!("no plugin"),
        }
    }

    fn track(&self) -> Arc<crate::audio::TrackHandle> {
        self.app.tracks[self.idx].track.clone()
    }

    fn wav(&self, name: &str) -> PathBuf {
        let path = self.dir.join(name);
        wav_writer::write_wav_f32(&path, 1, 48_000, &[0.5; 4_800]).unwrap();
        path
    }

    fn frame_with(&mut self, raw: egui::RawInput) {
        self.time += 0.05;
        let (handle, track) = (self.handle(), self.track());
        let mut panel = egui::Id::NULL;
        let raw = egui::RawInput {
            time: Some(self.time),
            ..raw
        };
        let out = crate::headless_frame::run_frame(&self.ctx, raw, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                panel = ui.id();
                draw_panel(ui, &handle, &track, None, None);
            });
        });
        self.panel = panel;
        self.shapes = out.shapes;
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.frame_with(egui::RawInput {
            events,
            ..Default::default()
        });
    }

    fn has(&self, text: &str) -> bool {
        find_text(&self.shapes, text).is_some()
    }

    /// Where `text` is drawn, the topmost when it is drawn more than once (a pad number over
    /// a choke group's letter).
    fn at(&self, text: &str) -> egui::Pos2 {
        let mut found: Vec<egui::Rect> = Vec::new();
        for s in &self.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found.push(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
            .into_iter()
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
            .unwrap_or_else(|| panic!("{text} is drawn"))
            .center()
    }

    fn press(&mut self, at: egui::Pos2, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }

    fn click(&mut self, text: &str) {
        let at = self.at(text);
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.press(at, true);
        self.press(at, false);
        self.frame(Vec::new());
    }

    fn selected(&self) -> usize {
        self.ctx
            .memory(|m| {
                m.data
                    .get_temp::<usize>(self.panel.with("drumkit_selected_pad"))
            })
            .unwrap_or(0)
    }

    /// An OS drop of several files at once.
    fn drop_files(&mut self, paths: &[PathBuf]) {
        self.frame_with(egui::RawInput {
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        self.frame(Vec::new());
    }

    /// The sample on `pad`, if it holds one.
    fn pad_path(&self, pad: usize) -> Option<String> {
        self.track()
            .with_clap_main_thread(|main| main.drum_pad_path(pad as u32))
            .flatten()
    }

    /// A kit of two keys, written next to the samples.
    fn kit(&self) -> PathBuf {
        self.wav("hat.wav");
        self.wav("rim.wav");
        let path = self.dir.join("full_kit.sfz");
        std::fs::write(
            &path,
            "<region> sample=hat.wav key=42\n<region> sample=rim.wav key=37\n",
        )
        .unwrap();
        path
    }

    /// The peak of a hit on `key`, rendered through the track.
    fn peak_of_key(&self, key: u8) -> f32 {
        let track = self.track();
        track.note_on(key, 127);
        let mut peak = 0.0f32;
        for _ in 0..8 {
            let mut out = vec![0.0f32; 256 * 2];
            track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
            peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        track.note_off(key);
        peak
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// A kit with pads past 16 comes back from a saved project with its keys and layers: a pad
/// that took a sample on its key, one saved without a key still without, both loaded.
#[test]
fn a_kit_with_pads_past_16_round_trips_through_save_and_reopen() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("reopen");
        let kick = rig.wav("kick.wav");
        let snare = rig.wav("snare.wav");
        let track = rig.track();
        assert!(load_pad(&track, 20, &kick.display().to_string()));
        assert!(load_pad(&track, 40, &snare.display().to_string()));
        set_pad_key(&track, 40, None);
        let project = rig.dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        rig.app.save_project_as(project.clone()).expect("save");

        let mut reopened = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        reopened.open_project(project).expect("open");
        let track = reopened.tracks[rig.idx].track.clone();
        let path_of = |pad: u32| {
            track
                .with_clap_main_thread(|main| main.drum_pad_path(pad))
                .flatten()
                .unwrap_or_default()
        };
        assert!(path_of(20).ends_with("kick.wav"), "{}", path_of(20));
        assert!(path_of(40).ends_with("snare.wav"), "{}", path_of(40));
        assert_eq!(pad_key(&track, 20), Some(56));
        assert_eq!(
            pad_key(&track, 40),
            None,
            "saved without a key, still without"
        );
    });
}

/// Three audio files dropped together fill three consecutive pads from the selected one, and
/// the panel says so once.
#[test]
fn three_files_dropped_together_fill_consecutive_pads() {
    let mut rig = Rig::new("fill");
    let files: Vec<PathBuf> = ["a.wav", "b.wav", "c.wav"].map(|n| rig.wav(n)).to_vec();
    rig.click("3");
    rig.drop_files(&files);
    for (k, file) in files.iter().enumerate() {
        assert_eq!(
            rig.pad_path(2 + k),
            Some(file.display().to_string()),
            "pad {}",
            3 + k
        );
    }
    assert_eq!(rig.pad_path(1), None);
    assert_eq!(rig.pad_path(5), None);
    assert!(rig.has("3 files loaded onto pads 3-5."));
}

/// Files that run past pad 16 are counted, not dropped silently, and nothing lands beyond it.
#[test]
fn files_past_pad_16_are_named_in_the_line() {
    let mut rig = Rig::new("overflow");
    let files: Vec<PathBuf> = (0..5).map(|n| rig.wav(&format!("f{n}.wav"))).collect();
    rig.click("14");
    rig.drop_files(&files);
    for pad in 13..16 {
        assert!(rig.pad_path(pad).is_some(), "pad {}", pad + 1);
    }
    assert_eq!(rig.pad_path(16), None, "nothing past pad 16");
    assert!(rig.has("3 files loaded onto pads 14-16; 2 did not fit."));
}

/// A file that is neither audio nor a kit is refused once and loads nothing.
#[test]
fn a_text_file_dropped_on_the_pads_is_refused_with_one_line() {
    let mut rig = Rig::new("text");
    let note = rig.dir.join("notes.txt");
    std::fs::write(&note, "hello").unwrap();
    rig.drop_files(&[note]);
    assert!(rig.has("notes.txt is not an audio file or a kit."));
    assert_eq!(rig.pad_path(0), None);
}

/// A kit among audio files imports and the audio files are named as ignored.
#[test]
fn a_kit_dropped_with_audio_files_wins() {
    let mut rig = Rig::new("kitwins");
    let kit = rig.kit();
    let loose = rig.wav("loose.wav");
    rig.drop_files(&[loose, kit]);
    assert!(
        rig.pad_path(0).is_some_and(|p| p.ends_with("rim.wav")),
        "the kit's pads"
    );
    assert!(rig.pad_path(1).is_some_and(|p| p.ends_with("hat.wav")));
    assert_eq!(rig.pad_path(2), None, "loose.wav went nowhere");
    // One text: the import's report, then the ignored file.
    let mut said = false;
    for shape in &rig.shapes {
        crate::ui::panel_probe::walk(&shape.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                said |= t
                    .galley
                    .text()
                    .ends_with("The kit won; ignored: loose.wav.");
            }
        });
    }
    assert!(said, "the ignored file is named");
}

/// The kit's first `pads` pads loaded (named p1, p2 ... after their files) through the plugin, the panel drawn once.
fn kit_of(rig: &mut Rig, pads: usize) {
    for pad in 0..pads {
        let wav = rig.wav(&format!("p{}.wav", pad + 1));
        assert!(
            load_pad(&rig.track(), pad, &wav.display().to_string()),
            "pad {pad}"
        );
    }
    for _ in 0..3 {
        rig.frame(Vec::new());
    }
}

/// An empty kit and a kit of 40 pads both draw the grid of 16 and no page control.
#[test]
fn the_panel_draws_exactly_16_pads_and_no_bank_pill() {
    for (tag, pads) in [("empty", 0), ("forty", 40)] {
        let mut rig = Rig::new(tag);
        kit_of(&mut rig, pads);
        let label = |pad: usize| {
            if pads > 0 {
                format!("p{pad}")
            } else {
                pad.to_string()
            }
        };
        for pad in 1..=16 {
            assert!(rig.has(&label(pad)), "{tag}: pad {pad}");
        }
        assert!(
            !rig.has(&label(17)) && !rig.has("B"),
            "{tag}: nothing past 16"
        );
        assert!(rig.has("PAD 1 SETTINGS"), "{tag}");
    }
}

/// A kit of 40 pads says that 24 play but are not shown; 16 or fewer say nothing.
#[test]
fn the_hidden_pads_line_names_the_count_and_is_absent_for_16_or_fewer() {
    let said =
        |rig: &Rig| rig.has("This window shows 16 pads: the other 24 play but are not shown.");
    let mut rig = Rig::new("hidden_forty");
    kit_of(&mut rig, 40);
    assert!(said(&rig));
    for (tag, pads) in [("hidden_sixteen", 16), ("hidden_few", 3)] {
        let mut rig = Rig::new(tag);
        kit_of(&mut rig, pads);
        assert!(!rig.has("play but are not shown"), "{tag}");
    }
}

/// Pads past 16 keep their sample and their key in the plugin though the panel never shows them.
#[test]
fn pads_past_16_stay_in_the_plugin_and_play_from_their_keys() {
    let mut rig = Rig::new("past_16");
    kit_of(&mut rig, 40);
    for pad in [16, 20, 39] {
        assert!(rig.pad_path(pad).is_some(), "pad {pad}");
        let key = pad_key(&rig.track(), pad).expect("a key");
        assert!(rig.peak_of_key(key) > 0.1, "pad {pad} on key {key}");
    }
}

/// A selection stored beyond pad 16 (from an older panel) comes back as pad 16.
#[test]
fn a_stored_selection_of_pad_30_is_clamped_to_pad_16() {
    let mut rig = Rig::new("clamp");
    let id = rig.panel.with("drumkit_selected_pad");
    rig.ctx.memory_mut(|m| m.data.insert_temp(id, 29usize));
    rig.frame(Vec::new());
    rig.frame(Vec::new());
    assert_eq!(rig.selected(), 15);
    assert!(rig.has("PAD 16 SETTINGS"));
}

/// The pads past 16 read no parameter of the first pads or the bus, whatever those hold.
#[test]
fn parameters_of_the_first_pads_never_reach_a_pad_past_16() {
    let rig = Rig::new("params_dont_leak");
    let handle = rig.handle();
    for control in &handle.controls[GLUE_PARAM_ID..PARAM_COUNT] {
        crate::parameters::apply_user_edit(control, 2.0);
    }
    for pad in PAD_COUNT..CLAP_DRUMKIT_MAX_PADS as usize {
        assert_eq!(choke_group_of(&handle, pad), 0, "pad {pad}");
        assert!(pad_control(&handle, pad, SLOT_CHOKE_GROUP).is_none());
        assert!(pad_mode_control(&handle, pad).is_none());
        assert_eq!(pad_mode(&handle, pad), 0);
    }
}

/// The panel is back to one preset bar, the 4x4 grid and the panes, with no pill row between:
/// the size it had before the pages (584.4 x 311.4, measured).
#[test]
fn the_panel_without_pages_has_its_pinned_size() {
    let size = measure_panel_size();
    assert!((size.x - 584.4).abs() < 0.5, "{size:?}");
    assert!((size.y - 311.4).abs() < 0.5, "{size:?}");
}
