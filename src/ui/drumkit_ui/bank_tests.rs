//! Tests: the Drum Kit's banks through real frames on the committed `drumkit.clap`: the bank
//! pills, a bank's pads, a sample dropped on a banked pad getting a key and playing, clear and
//! rename there, its inactive knobs, a kit with banked pads through save and reopen, and the
//! panel's measured size.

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
            "slimphonic_drumkit_banks_{tag}_{}",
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

    /// Where `text` is drawn, the topmost when it is drawn more than once (a bank pill's
    /// letter over a choke group's).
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

    /// An OS file drop: it lands on the selected pad.
    fn drop_file(&mut self, path: &Path) {
        self.frame_with(egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(path.to_path_buf()),
                ..Default::default()
            }],
            ..Default::default()
        });
        self.frame(Vec::new());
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

    fn pills(&self) -> Vec<char> {
        (0..BANKS)
            .map(bank_letter)
            .filter(|letter| self.has(&letter.to_string()))
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// A fresh kit offers banks A and B; B's pill shows pads 17 to 32 and selects pad 17.
#[test]
fn bank_b_shows_pads_17_to_32() {
    let mut rig = Rig::new("bank_b");
    assert_eq!(rig.pills(), ['A', 'B'], "A and the next empty one");
    assert!(rig.has("1") && rig.has("16") && !rig.has("17"));
    rig.click("B");
    assert_eq!(rig.selected(), 16);
    for pad in 17..=32 {
        assert!(rig.has(&pad.to_string()), "pad {pad}");
    }
    assert!(!rig.has("16") && !rig.has("33"));
    assert!(rig.has("PAD 17 SETTINGS"));
    rig.click("A");
    assert_eq!(rig.selected(), 0);
    assert!(rig.has("16"));
}

/// A sample dropped on a keyless banked pad gives it key 36 + its index, or the next free key
/// when another pad holds that one, and the pad plays there; the next empty bank's pill
/// follows, and no further one.
#[test]
fn a_sample_dropped_on_a_banked_pad_gets_a_key_and_plays() {
    let mut rig = Rig::new("drop");
    let kick = rig.wav("kick.wav");
    rig.click("B");
    rig.click("21");
    assert_eq!(rig.selected(), 20);
    assert_eq!(
        pad_key(&rig.track(), 20),
        None,
        "silent until it takes a sample"
    );
    rig.drop_file(&kick);
    assert_eq!(pad_key(&rig.track(), 20), Some(36 + 20));
    assert!(rig.peak_of_key(36 + 20) > 0.1, "it plays on its key");
    assert_eq!(rig.pills(), ['A', 'B', 'C'], "B holds a sample, C is next");

    set_pad_key(&rig.track(), 0, Some(57)); // pad 22's own key, on pad 1
    rig.click("22");
    rig.drop_file(&kick);
    assert_eq!(pad_key(&rig.track(), 21), Some(58), "the next free key");
    assert!(rig.peak_of_key(58) > 0.1);
}

/// A banked pad clears and renames as pad 1 does.
#[test]
fn a_banked_pad_clears_and_renames() {
    let mut rig = Rig::new("clear");
    let kick = rig.wav("kick.wav");
    rig.click("B");
    rig.drop_file(&kick);
    let path = |rig: &Rig| {
        rig.track()
            .with_clap_main_thread(|main| main.drum_pad_path(16))
            .flatten()
    };
    assert!(path(&rig).is_some());
    rig.click("Clear");
    assert_eq!(path(&rig), None);

    rig.frame(vec![egui::Event::Key {
        key: egui::Key::F2,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    rig.frame(Vec::new());
    rig.frame(vec![
        egui::Event::Text("Low".to_string()),
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    rig.frame(Vec::new());
    assert_eq!(
        pad_name(16, &pad_names(&rig.track())),
        Some("Low"),
        "pad 17 renamed"
    );
    assert!(rig.has("Low"));
}

/// A banked pad's knobs are inactive, say why on hover, and turn no parameter: a drag and a
/// wheel on its Volume, and its Mode pills, move nothing; pad 1's own Volume still turns.
#[test]
fn a_banked_pads_knobs_are_inactive_and_index_no_parameter() {
    let mut rig = Rig::new("knobs");
    let values = |rig: &Rig| -> Vec<f32> {
        rig.handle()
            .controls
            .iter()
            .map(|c| c.value.get())
            .collect()
    };
    // Pad settings draws the shown pad's Volume knob under this id (a banked pad's as pad 1's
    // of its stand-in handle).
    let volume = |rig: &Rig| {
        rig.ctx
            .read_response(egui::Id::new(("drumkit_pad_vol", 0usize)))
            .expect("the Volume knob is drawn")
            .rect
            .center()
    };
    let turn = |rig: &mut Rig, at: egui::Pos2| {
        rig.frame(vec![egui::Event::PointerMoved(at)]);
        rig.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(0.0, 5.0),
            modifiers: egui::Modifiers::NONE,
        }]);
        rig.press(at, true);
        for step in 1..=6 {
            rig.frame(vec![egui::Event::PointerMoved(
                at - egui::vec2(0.0, 10.0 * step as f32),
            )]);
        }
        rig.press(at - egui::vec2(0.0, 60.0), false);
        rig.frame(Vec::new());
    };
    rig.click("B");
    let before = values(&rig);
    let at = volume(&rig);
    turn(&mut rig, at);
    for pill in ["Gate", "Env"] {
        rig.click(pill);
    }
    assert_eq!(values(&rig), before, "no parameter moved");

    rig.frame(vec![egui::Event::PointerMoved(at)]);
    for _ in 0..30 {
        rig.frame(Vec::new());
    }
    assert!(rig.has(BANKED_PAD_KNOBS), "the hover says why");

    rig.click("A");
    let at = volume(&rig);
    turn(&mut rig, at);
    assert_ne!(values(&rig), before, "pad 1's own Volume still turns");
}

/// The pills: A, the banks holding a sample, the first empty one and the one shown.
#[test]
fn the_pills_offer_a_the_filled_banks_and_the_first_empty_one() {
    let filled = |banks: &[usize]| {
        let mut filled = [false; BANKS];
        banks.iter().for_each(|&b| filled[b] = true);
        filled
    };
    assert_eq!(shown_banks(&filled(&[]), 0), [0, 1]);
    assert_eq!(shown_banks(&filled(&[0]), 0), [0, 1]);
    assert_eq!(shown_banks(&filled(&[0, 1]), 0), [0, 1, 2]);
    assert_eq!(shown_banks(&filled(&[0, 3]), 0), [0, 1, 3]);
    assert_eq!(
        shown_banks(&filled(&[0, 3]), 5),
        [0, 1, 3, 5],
        "the bank shown stays"
    );
    assert_eq!(
        shown_banks(&filled(&(0..BANKS).collect::<Vec<_>>()), 0),
        (0..BANKS).collect::<Vec<_>>(),
        "every bank full: no empty one to add"
    );
}

/// A kit with banked pads comes back from a saved project with its keys and layers: a pad
/// that took a sample on its key, one saved without a key still without, both loaded.
#[test]
fn a_kit_with_banked_pads_round_trips_through_save_and_reopen() {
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

/// The bank pills take a row of their own between the preset bar and the grid: the panel is
/// that row taller than without banks (584.4 x 311.4 before, measured), as wide.
#[test]
fn the_bank_row_adds_one_pill_row_to_the_panel_and_no_width() {
    let size = measure_panel_size();
    assert!((size.x - 584.4).abs() < 0.5, "{size:?}");
    assert!((size.y - 322.4).abs() < 0.5, "{size:?}");
}
