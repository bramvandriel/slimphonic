//! What the Drum Kit and the Groovebox hand the preset picker: their presets plus kits
//! (`.sfz`, `.idf`), the bundled ones, the sample libraries' and the downloaded ones. A picked
//! kit is imported.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::super::file_browser::{queue_sample_library_edits, FileTest};
use super::super::library_dialog::{folder_name, LibraryEdit};
use super::super::preset_picker::{Libraries, PickerSource, Place};
use super::super::preset_ui::{detail_row, show_loaded, PresetTarget};
use super::{run_kit_work, KitWindow, KitWork};
use crate::file_kind::FileKind;
use crate::ui::icons;

pub(crate) struct KitSource<'a> {
    pub(crate) target: PresetTarget<'a>,
    pub(crate) track: &'a Arc<crate::audio::TrackHandle>,
    pub(crate) window: &'a KitWindow,
    /// How many pads the window shows.
    pub(crate) shows: usize,
}

fn bundled_kits() -> PathBuf {
    crate::plugin_library::resources_root().join("assets/drumkits")
}

impl PickerSource for KitSource<'_> {
    fn target(&self) -> &PresetTarget<'_> {
        &self.target
    }

    fn places(&self) -> Vec<Place> {
        let mut places = self.target.places();
        let place = |name: String, root, only_with_files| Place {
            name,
            root,
            only_with_files,
        };
        let bundled = bundled_kits();
        if bundled.is_dir() {
            places.push(place("Bundled kits".to_string(), bundled, false));
        }
        for library in crate::settings::load_sample_libraries() {
            places.push(place(library.name, library.path, true));
        }
        // A folder per service; the half-downloaded ones lie in a hidden folder.
        let downloads = crate::online_libraries::default_download_root();
        let mut services: Vec<PathBuf> = crate::polled_cache::read_dir_entries(&downloads)
            .into_iter()
            .filter_map(|(path, is_dir)| is_dir.then_some(path))
            .collect();
        crate::natural_order::sort_paths(&mut services);
        for service in services {
            places.push(place(folder_name(&service), service, true));
        }
        places
    }

    fn file_test(&self) -> FileTest {
        let preset = self.target.file_test();
        Arc::new(move |path| FileKind::Kit.is(path) || preset(path))
    }

    fn start_dir(&self) -> PathBuf {
        let bundled = bundled_kits();
        if bundled.is_dir() {
            bundled
        } else {
            self.target.start_dir()
        }
    }

    fn load(&self, ui: &egui::Ui, path: &Path, last_id: egui::Id) -> bool {
        if !FileKind::Kit.is(path) {
            return self.target.load(ui, path, last_id);
        }
        // One undo step: the state the import replaces, and the name.
        if let Some(host) = self.target.host {
            if let Some(before) = host.save_state() {
                host.state_replaced(before);
            }
        }
        show_loaded(ui, &self.target, last_id, path);
        let import = KitWork::Import {
            file: path.to_path_buf(),
            shows: self.shows,
        };
        run_kit_work(ui.ctx(), self.track, self.window.clone(), import);
        true
    }

    fn details(&self, ui: &mut egui::Ui, path: &Path, library: &str) {
        if !FileKind::Kit.is(path) {
            self.target.details(ui, path, library);
            return;
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        detail_row(ui, "Name", &name);
        detail_row(ui, "Library", library);
        let size = std::fs::metadata(path).map(|meta| meta.len());
        let size = size.map_or_else(|_| String::new(), crate::app_online_libraries::format_size);
        let folder = path.parent().unwrap_or(path).display().to_string();
        detail_row(ui, "Size", &size).on_hover_text(folder); // not a text: the kit's folder
    }

    fn icon(&self) -> &'static str {
        icons::DRUM_KIT
    }

    fn libraries(&self) -> Libraries {
        Libraries {
            title: "Sample Libraries",
            noun: "sample",
            rows: crate::settings::load_sample_libraries()
                .into_iter()
                .map(|l| (l.name, l.path))
                .collect(),
        }
    }

    fn edit_libraries(&self, ctx: &egui::Context, edits: Vec<LibraryEdit>) {
        queue_sample_library_edits(ctx, edits);
    }
}
