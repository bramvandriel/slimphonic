//! What the Drum Kit and the Groovebox hand the preset picker: their presets plus kits
//! (`.sfz`), the bundled ones, the sample libraries' and the downloaded ones. A picked kit is
//! imported.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use super::super::file_browser::{queue_sample_library_edits, FileTest};
use super::super::library_dialog::LibraryEdit;
use super::super::preset_picker::{BarStatus, Details, Libraries, More, PickerSource, Place};
use super::super::preset_ui::{
    library_places, own_places, sample_libraries, show_loaded, sound_font_test, PresetTarget,
};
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
        let bundled = bundled_kits();
        if bundled.is_dir() {
            places.push(Place {
                name: "Bundled kits".to_string(),
                root: bundled,
                only_with_files: false,
            });
        }
        places.extend(library_places(ui));
        places
    }

    /// Kits are listed by their `.sfz`: an `.idf` cannot load without one.
    fn file_test(&self) -> FileTest {
        sound_font_test(&self.target, |path| has_extension(path, &["sfz"]))
    }

    fn start_dir(&self) -> PathBuf {
        let bundled = bundled_kits();
        if bundled.is_dir() {
            bundled
        } else {
            self.target.start_dir()
        }
    }

    fn load(&self, ui: &egui::Ui, path: &Path) {
        if !FileKind::Kit.is(path) {
            self.target.load(ui, path);
            return;
        }
        let import = KitWork::Import {
            file: path.to_path_buf(),
            shows: self.shows,
        };
        run_kit_work(ui.ctx(), self.track, self.window.clone(), import);
    }

    /// The name box fills while the kit's sounds load, as the player's does.
    fn status(&self, _ui: &egui::Ui) -> BarStatus {
        BarStatus {
            loading: crate::soundfont::info(self.track).and_then(|info| info.loading),
            ..BarStatus::default()
        }
    }

    /// A kit that was imported (picked or dropped): one undo step, and its name.
    fn settle(&self, ui: &egui::Ui) {
        let Some((path, before)) = self.window.take_imported(ui.ctx()) else {
            return;
        };
        if let Some(host) = self.target.host {
            host.state_replaced(before);
        }
        show_loaded(&self.target, &path);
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
        sample_libraries()
    }

    fn edit_libraries(&self, ctx: &egui::Context, edits: Vec<LibraryEdit>) {
        queue_sample_library_edits(ctx, edits);
    }
}
