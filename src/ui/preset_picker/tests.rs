//! Test-only: the preset bar and its picker through real frames.

use std::path::{Path, PathBuf};

use super::*;
use crate::settings::with_temp_config_home;
use crate::ui::drumkit_ui::KitSource;
use crate::ui::effects_ui::InstrumentPresetHost;
use crate::ui::panel_probe::{button_event, find_text, key_press};
use crate::ui::preset_ui::{bar_snapshot, preset_bar};
use test_tmp::TestDir;

const SALT: usize = 7;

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
        bar_snapshot(&self.ctx).name()
    }

    fn open(&self) -> bool {
        self.shows("Where")
    }
}

/// Presets need no plugin to be listed and loaded.
fn triadic() -> PresetTarget<'static> {
    PresetTarget {
        plugin_id: crate::BUNDLED_TRIADIC_SYNTH_ID,
        controls: &[],
        host: None,
    }
}

fn preset(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let json = r#"{"format_version":1,"plugin_id":"com.slimphonic.triadic_synth","params":{}}"#;
    std::fs::write(dir.join(format!("{name}.triadic")), json).unwrap();
}

/// A preset's row in the list: its icon and name.
fn row(name: &str) -> String {
    format!("{} {name}", icons::INSTRUMENT)
}

fn user_dir() -> PathBuf {
    presets::user_preset_dir(crate::BUNDLED_TRIADIC_SYNTH_ID)
}

#[test]
fn a_click_or_an_arrow_key_loads_at_once_and_enter_also_closes() {
    with_temp_config_home(|| {
        preset(&user_dir(), "Aa");
        preset(&user_dir(), "Bb");
        let target = triadic();
        let w = Window::new(&target);
        w.click("No preset");
        w.wait_for(&row("Bb"));
        assert!(!w.ctx.egui_wants_keyboard_input(), "notes still play");
        w.key(egui::Key::ArrowDown);
        assert_eq!(w.loaded(), "Aa");
        w.key(egui::Key::ArrowDown);
        assert_eq!(w.loaded(), "Bb");
        assert!(w.open(), "browsing keeps it open");
        w.click(&row("Aa"));
        assert_eq!(w.loaded(), "Aa");
        assert!(w.open());
        w.key(egui::Key::Enter);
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
        crate::ui::preset_ui::apply_preset_library_edits(
            crate::BUNDLED_TRIADIC_SYNTH_ID,
            vec![edit],
        );
        let target = triadic();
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
fn escape_clears_the_filter_then_closes() {
    with_temp_config_home(|| {
        preset(&user_dir(), "Aa");
        let target = triadic();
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
        let host = InstrumentPresetHost::new(&track, None, &egui::Context::default());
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
        assert!(host.replaced.borrow().is_some(), "the state to undo to");
        assert!(host.bar_replaced.borrow().is_some());

        // A picked `.idf` opens the `.sfz` of its own name.
        let said = crate::ui::drumkit_ui::import_kit(&track, &kits.join("two.idf")).unwrap();
        assert!(said.contains("two.sfz"), "{said}");
    });
}

/// The picker opens below the name box at the top of the synth window, so it must fit within
/// the panel's own height or its foot falls outside the window.
#[test]
fn the_picker_fits_the_synth_panel() {
    with_temp_config_home(|| {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        let handle = handle.clone();
        let panel =
            crate::ui::triadic_synth_ui::measure_panel_size(&handle, &app.tracks[idx].track);
        let target = triadic();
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
