//! What the Drum Kit and the Groovebox hand the preset picker: their presets plus kits
//! (`.sfz`), the bundled ones, the sample libraries' and the downloaded ones. A picked kit is
//! imported.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::super::file_browser::{cached_listing, queue_sample_library_edits, FileTest};
use super::super::library_dialog::{folder_name, LibraryEdit};
use super::super::preset_picker::{Details, Libraries, More, PickerSource, Place};
use super::super::preset_ui::{own_places, show_loaded, PresetTarget};
use super::{run_kit_work, KitWindow, KitWork};
use crate::file_kind::{has_extension, FileKind};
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

    /// No preset libraries: "Manage libraries…" here is the sample libraries', and every row
    /// can be managed.
    fn places(&self, ui: &egui::Ui) -> Vec<Place> {
        let mut places = own_places(self.target.plugin_id);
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
        let mut services: Vec<PathBuf> = cached_listing(ui, &downloads)
            .iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(path, _)| path.clone())
            .collect();
        crate::natural_order::sort_paths(&mut services);
        for service in services {
            places.push(place(folder_name(&service), service, true));
        }
        places
    }

    /// Kits are listed by their `.sfz`: an `.idf` cannot load without one.
    fn file_test(&self) -> FileTest {
        let preset = self.target.file_test();
        Arc::new(move |path| has_extension(path, &["sfz"]) || preset(path))
    }

    fn start_dir(&self) -> PathBuf {
        let bundled = bundled_kits();
        if bundled.is_dir() {
            bundled
        } else {
            self.target.start_dir()
        }
    }

    fn load(&self, ui: &egui::Ui, path: &Path, last_id: egui::Id) {
        if !FileKind::Kit.is(path) {
            self.target.load(ui, path, last_id);
            return;
        }
        let import = KitWork::Import {
            file: path.to_path_buf(),
            shows: self.shows,
        };
        run_kit_work(ui.ctx(), self.track, self.window.clone(), import);
    }

    /// A kit that was imported (picked or dropped): one undo step, and its name.
    fn settle(&self, ui: &egui::Ui, last_id: egui::Id) {
        let Some((path, before)) = self.window.take_imported(ui.ctx()) else {
            return;
        };
        if let Some(host) = self.target.host {
            host.state_replaced(before);
        }
        show_loaded(ui, &self.target, last_id, &path);
    }

    fn details(&self, path: &Path, library: &str) -> Details {
        if !FileKind::Kit.is(path) {
            return self.target.details(path, library);
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let size = std::fs::metadata(path).map(|meta| meta.len());
        let size = size.map_or_else(|_| String::new(), crate::app_online_libraries::format_size);
        let folder = path.parent().unwrap_or(path).display().to_string();
        Details {
            rows: vec![
                ("Name", name.into_owned()),
                ("Library", library.to_string()),
                ("Size", size),
            ],
            more: More::RowHover(folder),
        }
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
