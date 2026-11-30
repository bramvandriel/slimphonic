//! Tests: the Drum Kit's panel through real frames on the committed `drumkit.clap`: the 16 pads
//! it shows, the Status line a load leaves and the warning mark beside Browse, files dropped on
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
/// the size it had before the pages, less the message row (584.4 x 295.4, measured).
#[test]
fn the_panel_without_pages_has_its_pinned_size() {
    let size = measure_panel_size();
    assert!((size.x - 584.4).abs() < 0.5, "{size:?}");
    assert!((size.y - 295.4).abs() < 0.5, "{size:?}");
}

/// Files `problems` as the window's own, as an import would, and draws it.
fn post_problems(rig: &mut Rig, problems: &[&str]) {
    let outcome = KitOutcome {
        info: None,
        problems: problems.iter().map(|p| p.to_string()).collect(),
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
    let wanted = sfz_import::kit_pads(&sfz::parse_file(&path).unwrap(), &rig.dir).pads;
    rig.drop_files(&[path]);
    let got = running_kit_pads(&rig.track());
    assert_eq!(got.len(), wanted.len());
    for (got, wanted) in got.iter().zip(&wanted) {
        assert_eq!((got.key, &got.layers), (wanted.key, &wanted.layers));
    }
    assert_eq!(got[0].label.as_deref(), Some("Snare"));
    assert_eq!(got[0].layers.len(), 3);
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
    assert!(line.contains("1 problem: see the mark"), "{line}");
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

/// The mark sits right after the kit button, inside the panel's measured width, and the panel's
/// own rows do not move when it arrives.
#[test]
fn the_mark_follows_browse_inside_the_measured_width_and_moves_nothing() {
    let mut rig = Rig::new("mark_place");
    let before = rig.at("Browse for more kits");
    let pad_before = rig.at("1");
    post_problems(&mut rig, &["a problem"]);
    let mark = rig.mark().expect("the mark");
    let kits = find_text(&rig.shapes, "Browse for more kits").expect("the kit button");
    assert!(mark.min.x >= kits.max.x, "{mark:?} {kits:?}");
    assert!(
        (mark.center().y - kits.center().y).abs() < 4.0,
        "{mark:?} {kits:?}"
    );
    assert!(mark.max.x < measure_panel_size().x, "{mark:?}");
    assert_eq!(rig.at("Browse for more kits"), before);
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
