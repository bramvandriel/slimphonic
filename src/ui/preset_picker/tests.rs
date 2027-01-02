//! Test-only: the preset bar and its picker through real frames.

use std::path::{Path, PathBuf};

use super::*;
use crate::presets::PresetFile;
use crate::settings::with_temp_config_home;
use crate::ui::drumkit_ui::KitSource;
use crate::ui::effects_ui::InstrumentPresetHost;
use crate::ui::panel_probe::{button_event, find_text, key_press};
use crate::ui::preset_ui::{load_dropped_preset, preset_bar, BarSnapshot};
use test_tmp::TestDir;

const SALT: usize = 7;

/// A synth without factory presets: the lists hold only what a test puts there.
const SYNTH: &str = "com.slimphonic.test_synth";

/// A window drawing one preset bar over `source`.
struct Window<'a> {
    ctx: egui::Context,
    source: &'a dyn PickerSource,
}

impl<'a> Window<'a> {
    fn new(source: &'a dyn PickerSource) -> Self {
        Self {
            ctx: crate::fonts::context(),
            source,
        }
    }

    fn frame(&self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                preset_bar(ui, self.source, SALT, None);
            });
        })
        .shapes
    }

    fn shows(&self, text: &str) -> bool {
        find_text(&self.frame(Vec::new()), text).is_some()
    }

    /// Frames until `text` is painted: the folders are indexed on a worker.
    fn wait_for(&self, text: &str) {
        for _ in 0..500 {
            if self.shows(text) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{text:?} never shown");
    }

    fn click(&self, text: &str) {
        self.wait_for(text);
        let at = find_text(&self.frame(Vec::new()), text).unwrap().center();
        let button = |pressed| button_event(at, egui::PointerButton::Primary, pressed);
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frame(Vec::new());
    }

    fn key(&self, key: egui::Key) {
        self.frame(vec![key_press(key)]);
        self.frame(Vec::new());
    }

    fn type_text(&self, text: &str) {
        self.frame(vec![egui::Event::Text(text.to_string())]);
        self.frame(Vec::new());
    }

    fn loaded(&self) -> String {
        self.source.target().host.unwrap().bar_snapshot().name()
    }

    fn open(&self) -> bool {
        self.shows("Where")
    }
}

/// Presets need no plugin to be listed and loaded: a host over an empty track keeps the
/// bar's state. Leaked, so the target can be handed around.
fn synth() -> PresetTarget<'static> {
    let track = Box::leak(Box::new(crate::audio::TrackHandle::new(1)));
    let handle = crate::ui::panel_probe::probe_instrument_handle(SYNTH, "Synth", Vec::new());
    let handle = Box::leak(Box::new(handle));
    PresetTarget {
        plugin_id: SYNTH,
        controls: &[],
        host: Some(Box::leak(Box::new(InstrumentPresetHost::new(
            track,
            None,
            Some(handle),
        )))),
    }
}

fn preset(dir: &Path, name: &str) {
    preset_of(SYNTH, dir, name, "");
}

fn preset_of(id: &str, dir: &Path, name: &str, author: &str) {
    let file = PresetFile::new(id, author.into(), "".into(), "".into(), Default::default());
    let path = dir.join(format!("{name}.{}", presets::preset_extension(id)));
    presets::save_preset(&path, &file).unwrap();
}

/// A preset's row in the list: its icon and name.
fn row(name: &str) -> String {
    format!("{} {name}", icons::INSTRUMENT)
}

fn user_dir() -> PathBuf {
    presets::user_preset_dir(SYNTH)
}

#[test]
fn a_click_or_an_arrow_key_loads_at_once_and_enter_also_closes() {
    with_temp_config_home(|| {
        preset(&user_dir(), "Aa");
        let author = "Somebody with a very long name indeed";
        preset_of(SYNTH, &user_dir(), "Bb", author);
        let target = synth();
        let w = Window::new(&target);
        let save = || find_text(&w.frame(Vec::new()), "Save").unwrap();
        let bare = save();
        w.click("No preset");
        w.wait_for(&row("Bb"));
        assert!(!w.ctx.egui_wants_keyboard_input(), "notes still play");
        w.key(egui::Key::ArrowDown);
        assert_eq!(w.loaded(), "Aa");
        w.key(egui::Key::ArrowDown);
        assert_eq!(w.loaded(), "Bb");
        assert!(w.open(), "browsing keeps it open");
        assert_eq!(save(), bare, "the author's line has its own place");
        w.click(&row("Aa"));
        assert_eq!(w.loaded(), "Aa");
        assert!(w.open());
        w.key(egui::Key::Enter);
        assert!(!w.open());

        // Opening Save closes the picker.
        w.click("Aa");
        assert!(w.open());
        w.frame(vec![egui::Event::Key {
            key: egui::Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
        assert!(!w.open());
    });
}

/// The filter searches every folder of "Where", subfolders included, and the arrows step
/// through what it left, also once the picker is closed again.
#[test]
fn the_arrows_step_through_the_filtered_list_of_every_folder() {
    with_temp_config_home(|| {
        for name in ["Bass", "Warm Lead", "Warm Pad"] {
            preset(&user_dir(), name);
        }
        let library = TestDir::new("picker_library");
        preset(&library.join("deep"), "Warm Sub");
        let edit = LibraryEdit::Add {
            name: "Mine".to_string(),
            path: library.to_path_buf(),
        };
        crate::ui::preset_ui::apply_preset_library_edits(SYNTH, vec![edit]);
        let target = synth();
        let w = Window::new(&target);
        w.click("No preset");
        w.click("Filter");
        assert!(w.ctx.egui_wants_keyboard_input(), "typing plays no notes");
        w.type_text("warm");
        w.wait_for(&row("Warm Sub"));
        assert!(!w.shows(&row("Bass")));
        assert!(w.shows("Mine/deep"), "a hit shows its folder");
        // A click outside, on the arrow, closes the picker and steps.
        for name in ["Warm Lead", "Warm Pad", "Warm Sub", "Warm Lead"] {
            w.click("\u{25B8}");
            assert_eq!(w.loaded(), name);
        }
        assert!(!w.open());
    });
}

#[test]
fn it_opens_on_the_loaded_preset_far_down_the_list() {
    with_temp_config_home(|| {
        for n in 10..70 {
            preset(&user_dir(), &format!("P{n}"));
        }
        let target = synth();
        let w = Window::new(&target);
        w.click("\u{25C2}");
        assert_eq!(w.loaded(), "P69");
        w.click("P69");
        w.wait_for(&row("P69"));
        assert!(!w.shows(&row("P10")));
    });
}

#[test]
fn escape_clears_the_filter_then_closes() {
    with_temp_config_home(|| {
        preset(&user_dir(), "Aa");
        let target = synth();
        // With the keyboard in the filter field, and after a click elsewhere took it away.
        for elsewhere in [None, Some("Details")] {
            let w = Window::new(&target);
            w.click("No preset");
            w.click("Filter");
            w.type_text("zz");
            w.wait_for("Nothing found");
            if let Some(text) = elsewhere {
                w.click(text);
            }
            w.key(egui::Key::Escape);
            assert!(
                w.open() && w.shows(&row("Aa")),
                "{elsewhere:?}: the filter went"
            );
            w.key(egui::Key::Escape);
            assert!(!w.open(), "{elsewhere:?}: then the picker");
        }
    });
}

/// Five kits and an `.idf` in one folder: the picked file's kit is imported, in one undo step.
/// A sample library without a kit is not a row of "Where".
#[test]
fn the_picked_one_of_five_kits_in_a_folder_is_the_one_imported() {
    with_temp_config_home(|| {
        let kits = TestDir::new("picker_kits");
        let loops = TestDir::new("picker_loops");
        let tone = vec![0.5_f32; 480];
        wav_writer::write_wav_f32(&loops.join("loop.wav"), 1, 48_000, &tone).unwrap();
        wav_writer::write_wav_f32(&kits.join("hit.wav"), 1, 48_000, &tone).unwrap();
        for name in ["full_kit", "one", "two", "three", "four"] {
            let region = format!("<region> sample=hit.wav key=36 group_label={name}_pad\n");
            std::fs::write(kits.join(format!("{name}.sfz")), region).unwrap();
        }
        std::fs::write(kits.join("two.idf"), "").unwrap();
        // `two` includes it, so it is no kit of its own.
        std::fs::write(kits.join("part.sfz"), "").unwrap();
        let two = "#include \"part.sfz\"\n<region> sample=hit.wav key=36 group_label=two_pad\n";
        std::fs::write(kits.join("two.sfz"), two).unwrap();
        // Past the parser's size limit: unreadable.
        let bad = std::fs::File::create(kits.join("bad.sfz")).unwrap();
        bad.set_len(17 * 1024 * 1024).unwrap();
        std::fs::write(kits.join("empty.sfz"), "<region> sample=nope.wav key=36\n").unwrap();
        let library = |name: &str, path: &Path| crate::settings::SampleLibraryEntry {
            name: name.to_string(),
            path: path.to_path_buf(),
        };
        crate::settings::save_sample_libraries(&[library("Kits", &kits), library("Loops", &loops)])
            .unwrap();

        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track_with_clap_plugin(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
            "Drums",
        );
        let handle = app.tracks[idx].slot.handle().unwrap().clone();
        let track = app.tracks[idx].track.clone();
        let host = InstrumentPresetHost::new(&track, None, Some(&handle));
        let window = crate::ui::drumkit_ui::kit_window(&handle);
        let source = KitSource {
            target: PresetTarget {
                plugin_id: crate::BUNDLED_DRUMKIT_ID,
                controls: &handle.controls,
                host: Some(&host),
            },
            track: &track,
            window: &window,
            shows: 16,
        };
        let first_pad = || crate::ui::drumkit_ui::pad_names(&track)[0].name.clone();

        let w = Window::new(&source);
        w.click("No preset");
        w.click("Kits");
        assert!(!w.shows("Loops"), "no kit in it");
        w.click(&format!("{} three", icons::DRUM_KIT));
        assert_eq!(w.loaded(), "three");
        assert_eq!(first_pad(), "three_pad");
        // Listed until the worker has read the folder.
        let part = format!("{} part", icons::DRUM_KIT);
        for _ in 0..500 {
            if !w.shows(&part) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!w.shows(&part), "a fragment is no kit");
        assert!(host.replaced.borrow().is_some(), "the state to undo to");
        assert!(host.bar_replaced.borrow().is_some());

        // An unreadable file changes nothing: no name, no undo step.
        host.replaced.take();
        host.bar_replaced.take();
        w.click(&format!("{} bad", icons::DRUM_KIT));
        assert_eq!(w.loaded(), "three");
        assert!(host.replaced.borrow().is_none());
        assert!(host.bar_replaced.borrow().is_none());

        // One with none of its sounds is refused alike. The arrow steps from the file last
        // tried.
        w.click("\u{25B8}");
        assert_eq!(w.loaded(), "three");
        assert_eq!(first_pad(), "three_pad");
        assert!(host.replaced.borrow().is_none());

        // A dropped kit is named too, and the state it replaced brings the pads back.
        w.click("three"); // the name box
        w.click(&format!("{} three", icons::DRUM_KIT));
        host.replaced.take();
        let drop = crate::ui::drumkit_ui::KitWork::Drop {
            files: vec![kits.join("one.sfz")],
            pads: 0..16,
            shows: 16,
        };
        crate::ui::drumkit_ui::run_kit_work(&w.ctx, &track, window.clone(), drop);
        w.frame(Vec::new());
        assert_eq!(w.loaded(), "one");
        assert_eq!(first_pad(), "one_pad");
        let before = host.replaced.take().expect("an undo step");
        assert!(crate::param_undo::StateAccess::load_state(&host, &before));
        assert_eq!(first_pad(), "three_pad");

        // A picked `.idf` opens the `.sfz` of its own name.
        let said = crate::ui::drumkit_ui::import_kit(&track, &kits.join("two.idf")).unwrap();
        assert!(said.contains("two.sfz"), "{said}");
    });
}

/// The loaded preset is part of the song: it goes with a moved folder and a deleted track's
/// undo, the arrows go on from it, and Init stays Init.
#[test]
fn a_reopened_song_shows_the_loaded_preset_and_the_arrow_steps_on_from_it() {
    with_temp_config_home(|| {
        let root = TestDir::new("bar_reopen");
        let (song, moved) = (root.join("song"), root.join("moved"));
        let mut app = crate::SlimphonicApp::for_test();
        app.add_track(crate::InstrumentKind::TriadicSynth);
        let kind = crate::midi_generator::GeneratorKind::Schrittmacher;
        app.create_generator_clip_from(kind, kind.init());
        // A kit, a preset or a file that is gone: the name is the file's.
        let gone = song.join("Gone.schrittmacher");
        app.midi_library[0].bar = BarSnapshot::of_file(&gone, kind.preset_id());
        // Runs `f` on the first track's preset bar.
        let bar = |app: &crate::SlimphonicApp, f: &dyn Fn(&PresetTarget<'_>)| {
            let handle = app.tracks[0].slot.handle().unwrap();
            let host = InstrumentPresetHost::new(&app.tracks[0].track, None, Some(handle));
            f(&PresetTarget {
                plugin_id: handle.plugin_id(),
                controls: &handle.controls,
                host: Some(&host),
            });
            host.bar_replaced.take().map(|bar| bar.name())
        };
        app.save_project_as(song.clone()).unwrap();
        for name in ["Aa", "Bb"] {
            preset_of(
                crate::BUNDLED_TRIADIC_SYNTH_ID,
                &song.join("presets"),
                name,
                "",
            );
        }
        bar(&app, &|target| {
            load_dropped_preset(&song.join("presets/Aa.triadic"), target)
        });
        app.save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        std::fs::rename(&song, &moved).unwrap();
        app.open_project(moved.clone()).unwrap();
        assert_eq!(app.midi_library[0].bar.name(), "Gone");

        app.remove_track(0);
        app.undo();
        let replaced = bar(&app, &|target| {
            let w = Window::new(target);
            assert_eq!(w.loaded(), "Aa");
            w.click("\u{25B8}");
            assert_eq!(w.loaded(), "Bb", "the next one in the moved folder");
        });
        assert_eq!(replaced.as_deref(), Some("Aa"), "what undo brings back");

        bar(&app, &|target| Window::new(target).click("Init"));
        app.save_project(crate::app_state::SaveTier::Manual)
            .unwrap();
        app.open_project(moved.clone()).unwrap();
        bar(&app, &|target| {
            assert_eq!(Window::new(target).loaded(), "Init")
        });
    });
}

/// The picker opens below the name box at the top of the synth window, so it must fit within
/// the panel's own height or its foot falls outside the window.
#[test]
fn the_players_picker_lists_the_folders_that_hold_a_soundfont() {
    with_temp_config_home(|| {
        let pianos = TestDir::new("picker-pianos");
        crate::soundfont::tests::sound(&pianos);
        pianos.file("Upright.sfz", "<region> sample=a.wav key=60");
        pianos.file("Twin.sf2", sf2::fixture::font().bytes());
        pianos.file("source.json", r#"{"licence":"CC0","maker":"FreePats"}"#);
        let loops = TestDir::new("picker-loops");
        crate::soundfont::tests::sound(&loops);
        let entry = |name: &str, dir: &TestDir| crate::settings::SampleLibraryEntry {
            name: name.to_string(),
            path: dir.to_path_buf(),
        };
        let libraries = [entry("Loops", &loops), entry("Pianos", &pianos)];
        crate::settings::save_sample_libraries(&libraries).unwrap();
        let track = crate::audio::TrackHandle::new(1);
        let source = crate::ui::soundfont_ui::SoundfontSource {
            target: PresetTarget {
                plugin_id: crate::BUNDLED_SOUNDFONT_ID,
                controls: &[],
                host: None,
            },
            track: &track,
            info: Default::default(),
        };
        let w = Window::new(&source);
        w.click("No SoundFont");
        w.wait_for("Pianos");
        assert!(w.shows("User"), "own versions");
        w.click("Pianos");
        w.click(&format!("{} Upright", icons::SOUND_FONT));
        assert!(!w.shows("Loops"), "no SoundFont in it");
        for detail in ["Sounds", "CC0", "FreePats"] {
            assert!(w.shows(detail), "{detail}");
        }
        // An `.sf2` hit opens on its presets, which the filter would hide.
        w.click("Filter");
        w.type_text("twin");
        w.click("Twin.sf2");
        w.wait_for(&format!("{} Keys", icons::SOUND_FONT));
    });
}

/// An `.sf2` hit is a folder, as unfiltered: as a file it stood for a preset the list did not
/// hold, and the arrows stuck there.
#[test]
fn a_filtered_list_shows_an_sf2_as_a_folder() {
    let dir = TestDir::new("picker-sf2");
    let sf2 = dir.file("Twin.sf2", sf2::fixture::font().bytes());
    let sfz = dir.file("Twist.sfz", "<region> sample=a.wav key=60");
    let places = [Place {
        name: "L".into(),
        root: dir.to_path_buf(),
        only_with_files: false,
    }];
    let mut search = SampleSearch::new(Arc::new(crate::file_kind::is_sound_font));
    let ctx = crate::fonts::context();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let mut shown = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            let list = listing(ui, &mut search, &places, &dir, "tw");
            shown = Some((list.folders, list.files));
        });
        let (folders, files) = shown.expect("a frame");
        if !search.is_indexing() {
            let files: Vec<PathBuf> = files.into_iter().map(|(path, _)| path).collect();
            assert_eq!((folders, files), (vec![sf2], vec![sfz]));
            return;
        }
        assert!(std::time::Instant::now() < deadline, "never indexed");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn the_picker_fits_the_synth_panel() {
    with_temp_config_home(|| {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let panel = crate::ui::triadic_synth_ui::measure_panel_size(&handle);
        let target = synth();
        let w = Window::new(&target);
        w.click("No preset");
        w.wait_for("Nothing found");
        let last_id = egui::Id::new((SALT, "preset_last"));
        let dialog = w
            .ctx
            .memory(|m| m.area_rect(open_id(last_id).with("area")))
            .expect("the picker should have been drawn");
        assert!(
            dialog.bottom() <= panel.y,
            "the picker ends at {}px ({}px tall), the synth panel is only {}px",
            dialog.bottom(),
            dialog.height(),
            panel.y
        );
    });
}
