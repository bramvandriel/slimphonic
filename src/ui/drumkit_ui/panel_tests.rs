//! Tests: the Drum Kit's panel through real frames on the committed `drumkit.clap`: the 16 pads
//! it shows, the Status line a load leaves and the warning mark in the preset bar, files dropped on
//! the pads, a kit import, the selection clamp, and a kit with pads past 16 through save and
//! reopen.

use super::*;
use crate::app_state::Severity;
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

    /// The line the window hands the Status bar, once.
    fn status(&self) -> Option<(Severity, String)> {
        kit_window(&self.handle()).take_status(&self.ctx)
    }

    /// The warning mark's rect, while a problem is unread.
    fn mark(&self) -> Option<egui::Rect> {
        find_text(&self.shapes, icons::WARNING)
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
        assert_eq!(
            load_pad(&track, 20, &kick.display().to_string()),
            Some(true)
        );
        assert_eq!(
            load_pad(&track, 40, &snare.display().to_string()),
            Some(true)
        );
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
    assert_eq!(
        rig.status(),
        Some((Severity::Info, "3 files loaded onto pads 3-5.".to_string()))
    );
    assert_eq!(rig.mark(), None, "a clean load leaves no mark");
    assert!(!rig.has("3 files loaded onto pads 3-5."), "no message row");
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
    assert_eq!(
        rig.status().map(|(_, text)| text),
        Some("3 files loaded onto pads 14-16; 2 did not fit.".to_string())
    );
}

/// A file that is neither audio nor a kit is refused once and loads nothing.
#[test]
fn a_text_file_dropped_on_the_pads_is_refused_with_one_line() {
    let mut rig = Rig::new("text");
    let note = rig.dir.join("notes.txt");
    std::fs::write(&note, "hello").unwrap();
    rig.drop_files(&[note]);
    assert!(
        rig.mark().is_some(),
        "the refusal is a problem behind the mark"
    );
    assert!(
        !rig.has("notes.txt is not an audio file or a kit."),
        "no message row"
    );
    let (severity, line) = rig.status().expect("a short Status line");
    assert_eq!(severity, Severity::Warn);
    assert!(line.contains("1 problem"), "{line}");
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
    // The import's outcome goes to the Status bar; the ignored file is a problem behind the mark.
    let (severity, line) = rig.status().expect("the import's outcome");
    assert_eq!(severity, Severity::Info);
    assert!(line.starts_with("Loaded 2 pad(s)"), "{line}");
    assert!(rig.mark().is_some(), "the ignored file is a problem");
    rig.click(icons::WARNING);
    assert!(
        rig.has("The kit won; ignored: loose.wav."),
        "named in the popup"
    );
}

/// The kit's first `pads` pads loaded (named p1, p2 ... after their files) through the plugin, the panel drawn once.
fn kit_of(rig: &mut Rig, pads: usize) {
    for pad in 0..pads {
        let wav = rig.wav(&format!("p{}.wav", pad + 1));
        assert_eq!(
            load_pad(&rig.track(), pad, &wav.display().to_string()),
            Some(true),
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
    let mut rig = Rig::new("hidden_forty");
    kit_of(&mut rig, 40);
    assert_eq!(
        hidden_pads_line(&rig.track(), PAD_COUNT).as_deref(),
        Some("This window shows 16 pads: the other 24 play but are not shown.")
    );
    assert!(
        !rig.has("play but are not shown"),
        "the panel draws no message row"
    );
    for (tag, pads) in [("hidden_sixteen", 16), ("hidden_few", 3)] {
        let mut rig = Rig::new(tag);
        kit_of(&mut rig, pads);
        assert_eq!(hidden_pads_line(&rig.track(), PAD_COUNT), None, "{tag}");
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
/// as wide as the preset bar with "Export kit…" and the mark's place (688 x 296.4, measured).
#[test]
fn the_panel_without_pages_has_its_pinned_size() {
    let size = measure_panel_size();
    assert!((size.x - 688.0).abs() < 0.5, "{size:?}");
    assert!((size.y - 296.4).abs() < 0.5, "{size:?}");
}

/// Files `problems` as the window's own, as an import would, and draws it.
fn post_problems(rig: &mut Rig, problems: &[&str]) {
    let outcome = KitOutcome {
        info: None,
        problems: problems.iter().map(|p| p.to_string()).collect(),
        ..Default::default()
    };
    kit_window(&rig.handle()).post(&rig.ctx, outcome);
    rig.frame(Vec::new());
    rig.frame(Vec::new());
}

fn escape() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A kit import that reads nothing is a failure: the mark, and a warning on the Status bar.
#[test]
fn a_failed_kit_import_shows_the_mark_and_a_warning_status() {
    let mut rig = Rig::new("failed_import");
    let idf = rig.dir.join("names.idf");
    std::fs::write(&idf, "").unwrap();
    rig.drop_files(&[idf]);
    assert!(rig.mark().is_some(), "the mark shows");
    assert!(!rig.has("No .sfz file found in that folder — nothing to import."));
    let (severity, line) = rig.status().expect("a Status line");
    assert_eq!(severity, Severity::Warn);
    assert!(line.contains("1 problem"), "{line}");
}

/// A kit with layers, imported from SFZ text, reads back from the running plugin as the pads
/// the import loaded.
#[test]
fn the_running_kit_reads_back_as_the_pads_the_import_loaded() {
    let mut rig = Rig::new("read_back");
    rig.wav("a.wav");
    rig.wav("b.wav");
    let path = rig.dir.join("full_kit.sfz");
    std::fs::write(
        &path,
        "<group> group_label=Snare key=38 <region> sample=a.wav hivel=63 volume=-3 pan=50 \
         ampeg_release=0.25 group=2 off_by=3 lorand=0.5\n\
         <region> sample=b.wav lovel=64 seq_length=2 seq_position=2 trigger=release\n\
         <region> sample=*silence group=3 key=38\n\
         <region> sample=a.wav key=40 fil_type=lpf_2p cutoff=900 eq1_gain=2\n",
    )
    .unwrap();
    let parsed = sfz::parse_file(&path).unwrap();
    let wanted = sfz_import::kit_pads(&parsed, &rig.dir, &Default::default()).pads;
    rig.drop_files(&[path]);
    let got = running_kit_pads(&rig.track());
    assert_eq!(got.len(), wanted.len());
    for ((_, got), wanted) in got.iter().zip(&wanted) {
        assert_eq!((got.key, &got.layers), (wanted.key, &wanted.layers));
    }
    assert_eq!(got[0].1.label.as_deref(), Some("Snare"));
    assert_eq!(got[0].1.layers.len(), 3);
}

/// A pad nothing was loaded on reports no layers, and a pad that holds the most layers it can
/// reports them all.
#[test]
fn an_empty_pad_has_no_layers_and_a_full_pad_reads_back_whole() {
    let rig = Rig::new("layer_limit");
    let wav = rig.wav("a.wav").display().to_string();
    let track = rig.track();
    let layers_of = |pad: u32| {
        track
            .with_clap_main_thread(|main| main.drum_pad_layers(pad))
            .unwrap()
    };
    assert!(layers_of(100).is_empty());
    let layers: Vec<(String, ClapDrumkitLayer)> = (0..CLAP_DRUMKIT_MAX_LAYERS)
        .map(|i| {
            let rules = ClapDrumkitLayer {
                seq_length: CLAP_DRUMKIT_MAX_LAYERS,
                seq_position: i + 1,
                ..ClapDrumkitLayer::default()
            };
            (wav.clone(), rules)
        })
        .collect();
    assert!(load_pad_layers(&track, 100, &layers));
    assert_eq!(layers_of(100), layers);
}

/// A clean kit import: no mark, the outcome on the Status bar.
#[test]
fn a_clean_kit_import_has_no_mark_and_reports_to_the_status_bar() {
    let mut rig = Rig::new("clean_import");
    let kit = rig.kit();
    rig.drop_files(&[kit]);
    assert_eq!(rig.mark(), None);
    assert_eq!(
        rig.status(),
        Some((
            Severity::Info,
            "Loaded 2 pad(s), 2 layer(s) from full_kit.sfz.".to_string()
        ))
    );
}

/// A kit with a region of its own that cannot play: the outcome as Info with a pointer to the
/// mark, the warnings behind it, no message row anywhere.
#[test]
fn a_kit_import_with_warnings_keeps_them_behind_the_mark() {
    let mut rig = Rig::new("warned_import");
    rig.wav("hat.wav");
    let sfz = rig.dir.join("full_kit.sfz");
    std::fs::write(&sfz, "<region> sample=hat.wav key=42\n<region> key=38\n").unwrap();
    rig.drop_files(&[sfz]);
    let (severity, line) = rig.status().expect("the outcome");
    assert_eq!(severity, Severity::Info);
    assert!(line.starts_with("Loaded 1 pad(s)"), "{line}");
    assert!(line.contains("1 problem: see the warning mark"), "{line}");
    assert!(rig.mark().is_some());
    assert!(!rig.has("one or more regions had no sample assigned"));
}

/// A file that cannot load onto a pad is a problem; one that loads only reaches the Status bar.
#[test]
fn a_dropped_sample_that_fails_shows_the_mark_and_one_that_loads_does_not() {
    let mut rig = Rig::new("bad_sample");
    let good = rig.wav("good.wav");
    rig.drop_files(&[good]);
    assert_eq!(rig.mark(), None);
    assert_eq!(
        rig.status(),
        Some((Severity::Info, "Loaded good.wav onto pad 1.".to_string()))
    );
    let bad = rig.dir.join("bad.wav");
    std::fs::write(&bad, "not audio").unwrap();
    rig.drop_files(&[bad]);
    assert!(rig.mark().is_some(), "the failed load is a problem");
    assert!(!rig.has("Could not load bad.wav."));
}

/// A file whose header reads takes the pad at once; that its sound cannot be decoded is said
/// in one line after the load, for a dropped file and for a kit alike.
#[test]
fn a_sound_only_decoding_finds_bad_is_said_in_one_line() {
    let mut rig = Rig::new("unreadable");
    let empty = rig.dir.join("empty.wav");
    wav_writer::write_wav_f32(&empty, 1, 48_000, &[]).unwrap();
    let sfz = rig.dir.join("kit.sfz");
    std::fs::write(&sfz, "<region> sample=empty.wav key=36\n").unwrap();
    for (file, loaded, kit) in [
        (empty, "Loaded empty.wav onto pad 1.", "Kit"),
        (sfz, "Loaded 1 pad(s)", "kit"),
    ] {
        rig.drop_files(&[file]);
        let (_, line) = rig.status().expect("the outcome");
        assert!(line.starts_with(loaded), "{line}");
        let problems = kit_window(&rig.handle()).problems(&rig.ctx);
        let said = format!("{kit}: 1 sounds could not be read");
        assert_eq!(problems, [said]);
    }
}

/// A kit with none of its sounds on disk is refused before any pad is touched.
#[test]
fn a_refused_kit_leaves_the_pads_as_they_were() {
    let mut rig = Rig::new("refused_kit");
    let good = rig.wav("good.wav");
    rig.drop_files(&[good]);
    let sfz = rig.dir.join("gone.sfz");
    std::fs::write(&sfz, "<region> sample=gone.wav key=40\n").unwrap();
    rig.drop_files(&[sfz]);
    assert!(rig.mark().is_some());
    assert_eq!(pad_key(&rig.track(), 0), Some(36));
    let path = rig
        .track()
        .with_clap_main_thread(|m| m.drum_pad_path(0))
        .flatten();
    assert!(path.is_some_and(|p| p.ends_with("good.wav")));
}

/// The mark sits right after "Export kit…", inside the panel's measured width, and the panel's
/// own rows do not move when it arrives.
#[test]
fn the_mark_follows_export_inside_the_measured_width_and_moves_nothing() {
    let mut rig = Rig::new("mark_place");
    let before = rig.at("Export kit…");
    let pad_before = rig.at("1");
    post_problems(&mut rig, &["a problem"]);
    let mark = rig.mark().expect("the mark");
    let export = find_text(&rig.shapes, "Export kit…").expect("the export button");
    assert!(mark.min.x >= export.max.x, "{mark:?} {export:?}");
    assert!(
        (mark.center().y - export.center().y).abs() < 4.0,
        "{mark:?} {export:?}"
    );
    assert!(mark.max.x < measure_panel_size().x, "{mark:?}");
    assert_eq!(rig.at("Export kit…"), before);
    assert_eq!(rig.at("1"), pad_before, "the pads stay where they were");
}

/// Hover alone keeps the message; a click opens it in full; a click outside closes it and the
/// mark is gone the next frame.
#[test]
fn hovering_keeps_the_message_and_a_click_outside_the_popup_drops_it() {
    let mut rig = Rig::new("mark_click_outside");
    post_problems(&mut rig, &["first problem", "second problem"]);
    let mark = rig.mark().unwrap().center();
    rig.frame(vec![egui::Event::PointerMoved(mark)]);
    rig.frame(Vec::new());
    assert!(rig.mark().is_some(), "hover does not drop it");
    rig.click(icons::WARNING);
    assert!(rig.has("first problem\nsecond problem"), "the full text");
    let outside = rig.at("1");
    rig.frame(vec![egui::Event::PointerMoved(outside)]);
    rig.press(outside, true);
    rig.press(outside, false);
    rig.frame(Vec::new());
    assert_eq!(rig.mark(), None, "read, so dropped");
}

#[test]
fn escape_closes_the_popup_and_drops_the_message() {
    let mut rig = Rig::new("mark_escape");
    post_problems(&mut rig, &["a problem"]);
    rig.click(icons::WARNING);
    assert!(rig.has("a problem"));
    rig.frame(vec![escape()]);
    rig.frame(Vec::new());
    assert_eq!(rig.mark(), None);
    assert!(!rig.has("a problem"));
}

/// A second problem while one is unread replaces it, the mark staying.
#[test]
fn a_second_problem_replaces_the_unread_one() {
    let mut rig = Rig::new("mark_replace");
    post_problems(&mut rig, &["old problem"]);
    rig.click(icons::WARNING);
    post_problems(&mut rig, &["new problem"]);
    assert!(rig.mark().is_some());
    assert!(rig.has("new problem"));
    assert!(!rig.has("old problem"));
}

/// What the Export kit tests drive: the pill, the dialog's Export button and the folder the
/// export lands in (the remembered one, so the dialog starts there).
impl Rig {
    fn out(&self) -> PathBuf {
        let out = self.dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        crate::settings::save_drumkit_export_folder(&out).unwrap();
        out
    }

    /// Clicks "Export kit…", then the dialog's "Export". A dialog window takes no pointer
    /// input headless, so its body is drawn in the root frame for the click and the pick
    /// goes where the window would send it.
    fn export(&mut self) {
        self.export_after_clicking(&[]);
    }

    /// `export`, first clicking each of `rows` in the dialog (a folder to go into).
    fn export_after_clicking(&mut self, rows: &[&str]) {
        crate::headless_frame::draw_viewports_in_the_frame(&self.ctx);
        self.click("Export kit…");
        let (handle, track) = (self.handle(), self.track());
        let mut picked = None;
        let mut body = |rig: &mut Rig, events: Vec<egui::Event>| {
            rig.time += 0.05;
            let raw = egui::RawInput {
                time: Some(rig.time),
                events,
                ..Default::default()
            };
            let out = crate::headless_frame::run_frame(&rig.ctx, raw, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    picked = picked.take().or(export_dialog_body(ui, &handle));
                });
            });
            rig.shapes = out.shapes;
        };
        body(self, Vec::new());
        for text in rows.iter().chain(&["Export"]) {
            let at = self.at(text);
            body(self, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                let click = egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                body(self, vec![click]);
            }
            body(self, Vec::new());
        }
        start_export(&self.ctx, &handle, &track, &kit_window(&handle), picked);
        self.frame(Vec::new());
    }

    /// A one-second sine of `hz` (a DC sample cannot show a tuning).
    fn sine(&self, name: &str, hz: f32) -> PathBuf {
        let path = self.dir.join(name);
        let tone: Vec<f32> = (0..48_000)
            .map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin())
            .collect();
        wav_writer::write_wav_f32(&path, 1, 48_000, &tone).unwrap();
        path
    }

    /// A kit of three layers, fixed rules, on two keys.
    fn layered_kit(&self) -> PathBuf {
        self.wav("a.wav");
        self.wav("b.wav");
        let path = self.dir.join("layered.sfz");
        std::fs::write(
            &path,
            "<group> group_label=Snare key=38 <region> sample=a.wav hivel=63 volume=-3 pan=50 \
             ampeg_release=0.25 group=2 off_by=3\n\
             <region> sample=b.wav lovel=64\n\
             <region> sample=a.wav key=40\n",
        )
        .unwrap();
        path
    }
}

/// One hit on `key`, eight blocks of the track's stereo output.
fn render_hit(track: &Arc<crate::audio::TrackHandle>, key: u8) -> Vec<f32> {
    track.note_on(key, 127);
    let mut all = Vec::new();
    for _ in 0..8 {
        let mut out = vec![0.0f32; 256 * 2];
        track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
        all.extend(out);
    }
    track.note_off(key);
    all
}

/// An exported kit read back through the SFZ import.
fn reimported(folder: &Path, name: &str) -> Vec<sfz_import::KitPad> {
    let sfz = sfz::parse_file(&folder.join(name).join(format!("{name}.sfz"))).unwrap();
    sfz_import::kit_pads(&sfz, &folder.join(name), &Default::default()).pads
}

/// The pill opens the dialog, Export writes the folder, and importing that folder gives the
/// running kit's pads with their samples inside it.
#[test]
fn an_exported_kit_imports_as_the_running_kit_with_its_samples_in_the_folder() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_whole");
        let kit = rig.layered_kit();
        rig.drop_files(&[kit]);
        let out = rig.out();
        let before = running_kit_pads(&rig.track());
        rig.export();
        let folder = out.join("Kit");
        assert!(folder.join("Kit.sfz").is_file());
        assert!(folder.join("samples/a.wav").is_file());
        assert!(folder.join("samples/b.wav").is_file());
        let after = reimported(&out, "Kit");
        assert_eq!(after.len(), before.len());
        for (after, (_, before)) in after.iter().zip(&before) {
            assert_eq!(after.key, before.key);
            assert_eq!(after.layers.len(), before.layers.len());
            for ((path, rules), (_, wanted)) in after.layers.iter().zip(&before.layers) {
                assert!(
                    Path::new(path).starts_with(folder.join("samples")),
                    "{path}"
                );
                assert_eq!(rules, wanted);
            }
        }
        let (severity, line) = rig.status().expect("a Status line");
        assert_eq!(severity, Severity::Info);
        assert_eq!(
            line,
            format!("Exported Kit: 2 samples to {}.", out.display())
        );
        assert_eq!(rig.mark(), None);
    });
}

/// A pad's Volume, Pan and Tune come out in the layers, and the export, loaded into a fresh
/// kit with its knobs at default, plays what the original does with its knobs.
#[test]
fn the_pad_knobs_come_out_in_the_layers_and_the_export_sounds_like_the_kit() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_knobs");
        rig.sine("a.wav", 440.0);
        let sfz = rig.dir.join("one.sfz");
        std::fs::write(&sfz, "<region> sample=a.wav key=36\n").unwrap();
        rig.drop_files(&[sfz]);
        let handle = rig.handle();
        for (slot, value) in [(SLOT_VOLUME_DB, -6.0), (SLOT_PAN, 0.5), (SLOT_TUNE, 3.0)] {
            crate::parameters::apply_user_edit(pad_control(&handle, 0, slot).unwrap(), value);
        }
        let out = rig.out();
        rig.export();
        let layer = &reimported(&out, "Kit")[0].layers[0].1;
        assert!((layer.gain_db - -6.0).abs() < 0.01, "{}", layer.gain_db);
        assert!((layer.pan - 0.5).abs() < 0.01, "{}", layer.pan);
        assert_eq!(layer.tune_cents, 300.0);

        let mut fresh = Rig::new("export_knobs_fresh");
        fresh.drop_files(&[out.join("Kit/Kit.sfz")]);
        let (was, now) = (render_hit(&rig.track(), 36), render_hit(&fresh.track(), 36));
        assert!(was.iter().any(|s| s.abs() > 0.01), "the original sounds");
        let worst = was
            .iter()
            .zip(&now)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(worst < 1e-3, "worst sample difference {worst}");
        // Tuned up three semitones the sine is not the untuned one: the check can see Tune.
        let mut plain = Rig::new("export_knobs_plain");
        plain.drop_files(&[rig.dir.join("one.sfz")]);
        let untuned = render_hit(&plain.track(), 36);
        let apart = was
            .iter()
            .zip(&untuned)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(apart > 0.05, "{apart}");
    });
}

/// In Envelope mode the plugin plays the pad's envelope for every layer, its own ignored: the
/// export carries the pad's, over a layer's own release.
#[test]
fn a_pad_in_envelope_mode_exports_its_envelope_over_its_layers_own() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_envelope");
        rig.wav("a.wav");
        let sfz = rig.dir.join("env.sfz");
        std::fs::write(&sfz, "<region> sample=a.wav key=36 ampeg_release=0.25\n").unwrap();
        rig.drop_files(&[sfz]);
        let handle = rig.handle();
        let pad = running_kit_pads(&rig.track())[0].0;
        crate::parameters::apply_user_edit(pad_mode_control(&handle, pad).unwrap(), 2.0);
        // Release, in milliseconds.
        crate::parameters::apply_user_edit(&handle.controls[envelope_indices(pad)[6]], 500.0);
        let out = rig.out();
        rig.export();
        let release = reimported(&out, "Kit")[0].layers[0].1.envelope[4];
        assert!((release - 0.5).abs() < 1e-3, "{release}");
    });
}

/// Plays `keys` in turn, four blocks apart, and returns the blocks after the last one.
fn play(track: &Arc<crate::audio::TrackHandle>, keys: &[u8]) -> Vec<f32> {
    let mut last = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        track.note_on(*key, 127);
        last.clear();
        for _ in 0..if i + 1 == keys.len() { 8 } else { 4 } {
            let mut out = vec![0.0f32; 256 * 2];
            track.render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
            last.extend(out);
        }
    }
    last
}

fn energy(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s * s).sum()
}

/// A choke group of two pads exports as the exact SFZ form: a hit of one cuts the other, and a
/// pad's repeated hit does not cut its own first. (The tones are whole cycles over the four
/// blocks between hits, so two hits of one pad add in phase.)
#[test]
fn a_two_pad_choke_group_cuts_the_other_pad_and_never_its_own() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_choke");
        rig.sine("a.wav", 468.75);
        rig.sine("b.wav", 937.5);
        let sfz = rig.dir.join("two.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=a.wav key=36\n<region> sample=b.wav key=37\n",
        )
        .unwrap();
        rig.drop_files(&[sfz]);
        let handle = rig.handle();
        for (pad, _) in running_kit_pads(&rig.track()) {
            crate::parameters::apply_user_edit(
                pad_control(&handle, pad, SLOT_CHOKE_GROUP).unwrap(),
                1.0,
            );
        }
        let out = rig.out();
        rig.export();
        let load = |tag: &str| {
            let mut fresh = Rig::new(tag);
            fresh.drop_files(&[out.join("Kit/Kit.sfz")]);
            fresh
        };
        let (a_then_b, b_alone) = (load("export_choke_ab"), load("export_choke_b"));
        let (cut, alone) = (
            energy(&play(&a_then_b.track(), &[36, 37])),
            energy(&play(&b_alone.track(), &[37])),
        );
        assert!((cut - alone).abs() < 0.15 * alone, "{cut} vs {alone}");
        let (twice, once) = (load("export_choke_aa"), load("export_choke_a"));
        let (twice, once) = (
            energy(&play(&twice.track(), &[36, 36])),
            energy(&play(&once.track(), &[36])),
        );
        assert!(twice > 3.0 * once, "{twice} vs {once}");
    });
}

/// A dialog closed by its window keeps what it held; the next open starts from the remembered
/// folder and the default name.
#[test]
fn the_dialog_opens_from_the_remembered_folder_after_its_window_was_closed() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_reopen");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        let (first, second) = (rig.out(), rig.dir.join("elsewhere"));
        std::fs::create_dir_all(&second).unwrap();
        let held = |rig: &Rig| {
            let id = export_state_id(&rig.handle());
            rig.ctx
                .memory(|m| m.data.get_temp::<ExportState>(id))
                .map(|s| s.0)
        };
        rig.click("Export kit…");
        rig.frame(Vec::new());
        assert_eq!(held(&rig), Some(first));
        rig.click("Export kit…");
        crate::settings::save_drumkit_export_folder(&second).unwrap();
        rig.click("Export kit…");
        rig.frame(Vec::new());
        assert_eq!(held(&rig), Some(second));
    });
}

/// A source that is gone exports as silence, counted in the problems behind the mark.
#[test]
fn a_missing_source_exports_as_silence_with_the_count_in_the_outcome() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_missing");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        std::fs::remove_file(rig.dir.join("rim.wav")).unwrap();
        let out = rig.out();
        rig.export();
        let text = std::fs::read_to_string(out.join("Kit/Kit.sfz")).unwrap();
        assert!(text.contains("*silence"), "{text}");
        assert!(!out.join("Kit/samples/rim.wav").exists());
        let (_, line) = rig.status().expect("a Status line");
        assert!(line.contains("Exported Kit: 1 sample to"), "{line}");
        assert!(line.contains("1 problem"), "{line}");
        assert!(rig.mark().is_some());
    });
}

/// A folder that already holds something is refused; nothing is written into it.
#[test]
fn an_existing_folder_with_files_is_refused_and_nothing_is_written() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_clash");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        let out = rig.out();
        std::fs::create_dir_all(out.join("Kit")).unwrap();
        std::fs::write(out.join("Kit/keep.txt"), "mine").unwrap();
        rig.export();
        assert_eq!(std::fs::read_dir(out.join("Kit")).unwrap().count(), 1);
        let (severity, line) = rig.status().expect("a Status line");
        assert_eq!(severity, Severity::Warn);
        assert!(line.contains("1 problem"), "{line}");
        assert!(rig.mark().is_some());
    });
}

/// With no pads loaded the pill is inactive: a click opens no dialog.
#[test]
fn the_export_pill_is_inactive_for_an_empty_kit() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_empty");
        crate::headless_frame::draw_viewports_in_the_frame(&rig.ctx);
        rig.click("Export kit…");
        rig.frame(Vec::new());
        assert!(!rig.has("Name:"), "no dialog");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        rig.click("Export kit…");
        rig.frame(Vec::new());
        assert!(rig.has("Name:"), "the dialog opens once there are pads");
    });
}

/// A kit-wide knob off its default, or a pad with layers in Gate mode, adds the "Not exported"
/// sentence; a clean kit, and a pad in Envelope mode (folded), have none.
#[test]
fn glue_off_default_adds_the_not_exported_sentence() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_left_out");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        let out = rig.out();
        rig.export();
        let (_, clean) = rig.status().expect("a Status line");
        assert!(!clean.contains("Not exported"), "{clean}");
        crate::parameters::apply_user_edit(&rig.handle().controls[GLUE_PARAM_ID], 40.0);
        std::fs::remove_dir_all(out.join("Kit")).unwrap();
        rig.export();
        let (_, line) = rig.status().expect("a Status line");
        assert!(
            line.ends_with("Not exported: Glue, Warmth, Transients, pad modes."),
            "{line}"
        );
        crate::parameters::apply_user_edit(&rig.handle().controls[GLUE_PARAM_ID], 0.0);
        let pad = running_kit_pads(&rig.track())[0].0;
        let mode = pad_mode_control(&rig.handle(), pad).unwrap().clone();
        for (value, said) in [(2.0, false), (1.0, true)] {
            crate::parameters::apply_user_edit(&mode, value);
            std::fs::remove_dir_all(out.join("Kit")).unwrap();
            rig.export();
            let (_, line) = rig.status().expect("a Status line");
            assert_eq!(line.contains("Not exported"), said, "{line}");
        }
    });
}

/// The folder an export went into is where the next one starts.
#[test]
fn the_last_export_folder_is_remembered() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("export_remember");
        let kit = rig.kit();
        rig.drop_files(&[kit]);
        let out = rig.out();
        crate::settings::save_drumkit_export_folder(&rig.dir).unwrap();
        // The dialog starts in the saved folder; go into `out`, then export.
        rig.export_after_clicking(&["out"]);
        assert!(out.join("Kit/Kit.sfz").is_file());
        assert_eq!(crate::settings::load_drumkit_export_folder(), Some(out));
    });
}
