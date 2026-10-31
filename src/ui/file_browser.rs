//! The left navigation panel — Samples/Insts/Effects/Clips tabs — plus the
//! directory-browsing state and plugin-discovery helpers it's built on.

use crate::ui::icons;
use std::path::{Path, PathBuf};

use eframe::egui;

use super::library_dialog::LibraryDialog;
use super::list_click::{list_click, rename_click, ListClick};
use super::tracks::{change_color_menu, ColorMenu, ColorPick, RESET_TO_NAME_COLOR};
use super::widgets::{tab_strip, RenameEvent, TAB_STRIP_HEIGHT};
use crate::app_clips::{ClipColor, ClipLibraries};
use crate::app_web_catalog::WebCatalog;
use crate::midi_generator::GeneratorTemplate;
use crate::plugin_category::PluginCategory;
use crate::plugin_format::{PluginFormat, UnloadablePlugin};
use crate::plugin_key::PluginKey;
use crate::plugin_prefs::HiddenBy;
use crate::{name_color, settings, AnyPluginInfo, ClipRef, DragPayload, SlimphonicApp};

/// A library clip's "Change color" entry, or `None` for a kind drawn in
/// its track's colour (MIDI) and so without one.
fn clip_color_menu(libs: &ClipLibraries<'_>, clip: ClipRef) -> Option<ColorMenu> {
    libs.own_color(clip).map(|(current, overridden)| ColorMenu {
        current,
        overridden,
        reset_label: RESET_TO_NAME_COLOR,
    })
}

/// One row of a folder-plus-items browser's flattened keyboard-nav
/// `order`: a folder or an actionable item. Generic so the Insts and
/// Effects tabs share it.
#[derive(Clone, PartialEq)]
pub(crate) enum NavItem<T> {
    Dir(PathBuf),
    Item(T),
}

/// The Insts or Effects tab's selection: one plugin row, or one folder
/// row of its "Browse for more" section, never both.
pub(crate) type PluginTabSelection = Option<NavItem<AnyPluginInfo>>;

/// Tallest the Samples tab's Project list grows before it scrolls.
const PROJECT_SAMPLES_MAX_HEIGHT: f32 = 140.0;

/// What each Browser tab has selected; a click or Up/Down moves it,
/// double-click or Enter acts.
#[derive(Default)]
pub(crate) struct BrowserSelection {
    pub(crate) sample: Option<PathBuf>,
    pub(crate) instrument: PluginTabSelection,
    pub(crate) effect: PluginTabSelection,
    /// The Clips tab: a MIDI clip, an automation clip, or a row of MIDI's
    /// "Browse for more" section (one at a time).
    pub(crate) midi_clip: Option<u64>,
    pub(crate) automation_clip: Option<u64>,
    pub(crate) midi_browse: Option<PathBuf>,
    /// A `Generators` template row (nothing to open: Enter shows a hint).
    pub(crate) generator_template: Option<GeneratorTemplate>,
    /// One-frame flag after Up/Down moved the sample selection: scroll it
    /// into view. Not set on clicks.
    pub(crate) scroll_to_selection: bool,
}

/// The Clips tab's color dot for a MIDI clip: it carries no color of its
/// own, so it shows the color of the first track it's placed on
/// (`tracks::track_color`, the same color that track's row wears), and
/// the inactive-button grey of Mute/Solo while it isn't placed anywhere.
/// Automation clips are different: they keep their own name-derived color.
fn placed_clip_color(
    ui: &egui::Ui,
    tracks: &[crate::Track],
    placed_on: impl Fn(&crate::Track) -> bool,
) -> egui::Color32 {
    tracks
        .iter()
        .find(|t| placed_on(t))
        .map(super::tracks::track_color)
        .unwrap_or(ui.visuals().widgets.inactive.bg_fill)
}

/// `NavItem` for the Clips tab, whose `order` spans MIDI clip ids,
/// browse paths and Automation clip ids.
#[derive(Clone, PartialEq)]
enum ClipsNavItem {
    Midi(u64),
    GeneratorTemplate(GeneratorTemplate),
    Dir(PathBuf),
    File(PathBuf),
    Automation(u64),
}

/// What the Clips tab's template rows tell the user instead of opening anything.
const TEMPLATE_HINT: &str = "Drag onto an Instrument lane";

/// What the Clips tab's MIDI rows asked for this frame, applied once every
/// row is drawn (a row can't borrow the app for the action it triggers).
#[derive(Default)]
struct MidiRowActions {
    open: Option<u64>,
    clone: Option<u64>,
    delete: Option<u64>,
}

impl SlimphonicApp {
    /// One library MIDI clip's row on the Clips tab, plain or generated: the
    /// placing track's colour dot, the name (drag to place, double-click to
    /// open, the rename click to rename, right-click for rename/clone/delete), and
    /// for a generator clip the generated glyph before the name. While the
    /// clip is being renamed, the rename field instead.
    fn draw_midi_clip_row(&mut self, ui: &mut egui::Ui, midi_id: u64, rows: &mut MidiRowActions) {
        let Some((name, generated)) = self
            .midi_library
            .iter()
            .find(|c| c.id == midi_id)
            .map(|c| (c.name.clone(), c.generator.is_some()))
        else {
            return;
        };

        if self.midi_rename.is(&midi_id) {
            let event = self.midi_rename.show(ui, |ui, edit| {
                ui.add_sized([ui.available_width(), 20.0], edit)
            });
            if let RenameEvent::Confirmed(desired) = event {
                match self.rename_midi_clip(midi_id, &desired) {
                    Ok(()) => self.midi_rename.finish(),
                    Err(()) => {
                        self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                    }
                }
            }
            return;
        }

        ui.horizontal(|ui| {
            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            let dot_color = placed_clip_color(ui, &self.tracks, |t| t.midi_instances.iter().any(|i| i.midi_id == midi_id));
            // A generator clip's dot is the ▦ glyph in the same colour, in the dot's own
            // slot, so every row's name starts at the same x.
            if generated {
                generated_glyph_in_slot(ui, dot_rect, dot_color);
            } else {
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
            }
            let label = name.clone();
            let is_selected = self.browser_selection.midi_clip == Some(midi_id);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, label, egui::Sense::click_and_drag())
                    .on_hover_text(format!("Click: select. Double-click, Enter or a second click: open its editor. Drag onto a track: place an instance. {}: rename. Right-click: rename/clone/delete.", rename_hint()))
            });

            if response.drag_started() {
                self.dragging = Some(DragPayload::MidiFromLibrary(midi_id));
            }
            let click = list_click(ui, egui::Id::new(("midi_clip_row", midi_id)), &response);
            if rename_click(ui, click, &response) {
                self.midi_rename.start(midi_id, name.clone());
            } else if click.is_double() || (click.is_single() && is_selected) {
                // A second click on the selected row opens it too.
                rows.open = Some(midi_id);
            } else if click.is_single() {
                self.browser_selection.midi_clip = Some(midi_id);
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
            }
            response.context_menu(|ui| {
                // not a pill: menu entry
                if ui.button("Clone").clicked() {
                    rows.clone = Some(midi_id);
                    ui.close_menu();
                }
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.midi_rename.start(midi_id, name.clone());
                    ui.close_menu();
                }
                // not a pill: menu entry
                if ui.button("Delete").clicked() {
                    rows.delete = Some(midi_id);
                    ui.close_menu();
                }
            });

        });
    }

    /// A `Generators` template: no colour dot (its slot is kept so the
    /// names line up), no rename, clone or delete; dragging a Schrittmacher
    /// onto an Instrument lane makes a new generator clip there, an LFO-macher
    /// onto an Automation lane.
    fn draw_generator_template_row(&mut self, ui: &mut egui::Ui, kind: GeneratorTemplate) {
        ui.horizontal(|ui| {
            let (slot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            generated_glyph_in_slot(ui, slot, ui.visuals().weak_text_color());
            let is_selected = self.browser_selection.generator_template == Some(kind);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, kind.label(), egui::Sense::click_and_drag()).on_hover_text(
                    format!(
                        "{TEMPLATE_HINT}: a new {} clip is made where you drop it.",
                        kind.name()
                    ),
                )
            });
            if response.drag_started() {
                self.dragging = Some(match kind {
                    GeneratorTemplate::Midi(midi_kind) => DragPayload::NewGenerator(midi_kind),
                    GeneratorTemplate::Lfo => DragPayload::NewLfoMacher,
                });
            }
            if response.clicked() {
                self.browser_selection.generator_template = Some(kind);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
            }
        });
    }
}

/// Up/Down moves `*selected` through `order` (rebuilt every frame),
/// clamped at the ends; no valid selection picks the first item.
/// Returns `(enter_pressed, moved)`: Enter means "activate the
/// selection" (same as double-click); `moved` can only be acted on next
/// frame, see `BrowserSelection::scroll_to_selection`. `active == false` is a
/// complete no-op, so a stray Enter (confirming a rename elsewhere) can
/// never activate a stale Browser selection.
fn handle_list_navigation<T: PartialEq + Clone>(
    ctx: &egui::Context,
    order: &[T],
    selected: &mut Option<T>,
    active: bool,
) -> (bool, bool) {
    if !active {
        return (false, false);
    }
    let (up, down, enter) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowUp),
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::Enter),
        )
    });
    let mut moved = false;
    if (up || down) && !order.is_empty() {
        let current_index = selected
            .as_ref()
            .and_then(|s| order.iter().position(|item| item == s));
        let next_index = match current_index {
            Some(i) if down => (i + 1).min(order.len() - 1),
            Some(i) => i.saturating_sub(1), // up (the only other case `current_index` can reach here)
            None => 0,
        };
        *selected = Some(order[next_index].clone());
        moved = true;
    }
    (enter, moved)
}

/// The selected-row fill: a subtle grey while the Browser is active, a
/// fainter one once the user clicked elsewhere. The selection itself stays.
pub(crate) fn selected_row_fill(ui: &egui::Ui, active: bool) -> egui::Color32 {
    // A grey just above the panel's (Bram, 2026-10-31: the blue cursor was too loud):
    // the panes' grey with the keyboard, halfway to the panel without it.
    let pane = crate::theme::palette().pane_fill;
    if active {
        pane
    } else {
        ui.visuals().panel_fill.lerp_to_gamma(pane, 0.5)
    }
}

/// A Browser row drawn by `add`, with the selected-row fill behind it
/// while `selected` (`selected_row_fill`'s `active` look while the
/// Browser has the keyboard). The fill is painted under the row,
/// through a placeholder shape, since the row's rect is only known once
/// it's drawn.
pub(super) fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    active: bool,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let response = add(ui);
    if selected {
        let fill = selected_row_fill(ui, active);
        ui.painter().set(
            background,
            egui::Shape::rect_filled(response.rect.expand(1.0), 2.0, fill),
        );
    }
    response
}

/// A query only filters from this many characters: a single character
/// matches too broadly and made the first keystroke feel laggy.
const MIN_SEARCH_CHARS: usize = 2;

/// Whether `query` is long enough to filter (see `MIN_SEARCH_CHARS`).
pub(super) fn search_active(query: &str) -> bool {
    query.chars().count() >= MIN_SEARCH_CHARS
}

/// Filters `items` to those whose `name_of` contains `query`
/// (case-insensitive), prefix matches first, each group alphabetical. A
/// short query returns everything in original order. Shared by every
/// Browser list.
fn filter_and_rank<'a, T>(items: &'a [T], query: &str, name_of: impl Fn(&T) -> &str) -> Vec<&'a T> {
    if !search_active(query) {
        return items.iter().collect();
    }
    let q = query.to_lowercase();
    let mut prefix: Vec<&T> = Vec::new();
    let mut contains: Vec<&T> = Vec::new();
    for item in items {
        let name = name_of(item).to_lowercase();
        if name.starts_with(&q) {
            prefix.push(item);
        } else if name.contains(&q) {
            contains.push(item);
        }
    }
    prefix.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    contains.sort_by(|a, b| crate::natural_order::natural_cmp(name_of(a), name_of(b)));
    prefix.into_iter().chain(contains).collect()
}

#[cfg(test)]
mod filter_and_rank_tests {
    use super::*;

    #[test]
    fn prefix_matches_come_first_alphabetically_then_substring_matches() {
        // "Bram" ranks BramAaa/BramBbb/Bramsterdam ahead of "Different
        // than Bram"/"Similar to Bram", each group alphabetical.
        let items = [
            "Bramsterdam filter",
            "Different than Bram filter",
            "BramBbb filter",
            "Similar to Bram filter",
            "BramAaa filter",
        ];
        let ranked: Vec<&str> = filter_and_rank(&items, "Bram", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec![
                "BramAaa filter",
                "BramBbb filter",
                "Bramsterdam filter",
                "Different than Bram filter",
                "Similar to Bram filter"
            ]
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let items = ["REVERB", "delay", "Bram Reverb"];
        let ranked: Vec<&str> = filter_and_rank(&items, "reverb", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(ranked, vec!["REVERB", "Bram Reverb"]);
    }

    #[test]
    fn empty_query_returns_everything_unranked() {
        let items = ["Zebra", "Apple", "Mango"];
        let ranked: Vec<&str> = filter_and_rank(&items, "", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Zebra", "Apple", "Mango"],
            "an empty query shouldn't reorder anything"
        );
    }

    #[test]
    fn no_matches_returns_empty() {
        let items = ["Zebra", "Apple"];
        assert!(filter_and_rank(&items, "xyz", |s| s).is_empty());
    }

    /// One character behaves like an empty query; two starts filtering.
    #[test]
    fn a_single_character_query_does_not_filter_yet() {
        let items = ["Kick", "Snare", "Hat"];
        let ranked: Vec<&str> = filter_and_rank(&items, "K", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Kick", "Snare", "Hat"],
            "one character shouldn't filter or reorder anything yet"
        );

        let ranked: Vec<&str> = filter_and_rank(&items, "Ki", |s| s)
            .into_iter()
            .copied()
            .collect();
        assert_eq!(
            ranked,
            vec!["Kick"],
            "two characters should start filtering as usual"
        );
    }
}

#[cfg(test)]
mod browser_filters_tests {
    use super::*;

    /// Regression test for a real, reported bug: a single shared filter
    /// string meant switching Browser tabs carried an unrelated query
    /// over (e.g. an Instruments search for "synth" landing on the
    /// Samples tab). Each tab must keep its own independent text.
    #[test]
    fn each_tab_keeps_its_own_independent_filter_text() {
        let mut filters = BrowserFilters::default();
        *filters.get_mut(LeftTab::Samples) = "hihat".to_string();
        *filters.get_mut(LeftTab::Instruments) = "synth".to_string();

        assert_eq!(filters.get(LeftTab::Samples), "hihat");
        assert_eq!(filters.get(LeftTab::Instruments), "synth");
        // Untouched tabs stay empty, not sharing either query.
        assert_eq!(filters.get(LeftTab::Effects), "");
        assert_eq!(filters.get(LeftTab::Clips), "");
    }

    #[test]
    fn editing_one_tabs_filter_never_touches_another_tabs() {
        let mut filters = BrowserFilters::default();
        *filters.get_mut(LeftTab::Samples) = "kick".to_string();
        *filters.get_mut(LeftTab::Clips) = "bassline".to_string();

        filters.get_mut(LeftTab::Samples).clear();

        assert_eq!(filters.get(LeftTab::Samples), "");
        assert_eq!(
            filters.get(LeftTab::Clips),
            "bassline",
            "clearing the Samples tab's filter must not clear the Clips tab's"
        );
    }
}

#[cfg(test)]
mod search_skips_collapsing_header_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::write_test_wav;

    /// Every text the Browser draws this frame, with where.
    pub(super) fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut texts = Vec::new();
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    pub(super) fn lists(texts: &[(String, egui::Rect)], needle: &str) -> bool {
        texts.iter().any(|(text, _)| text.contains(needle))
    }

    /// The search covers a library the user collapsed (its
    /// `CollapsingHeader` body never runs while collapsed, so the search
    /// skips the header rather than forcing it open), and once the query
    /// clears the library is collapsed again, as the user left it.
    #[test]
    fn a_search_lists_a_collapsed_librarys_samples_and_leaves_it_collapsed() {
        let root =
            std::env::temp_dir().join(format!("slimphonic_browser_search_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        write_test_wav(&root.join("kick_drum.wav"), 44100, 441);
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Drums".into(), root.clone())];

        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "kick_drum"), "open by default: {texts:?}");
        let (_, header) = texts
            .iter()
            .find(|(text, _)| text == "Drums")
            .expect("the library's header")
            .clone();
        let press = |pressed| egui::Event::PointerButton {
            pos: header.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(header.center()), press(true)],
        );
        frame(&mut app, &ctx, vec![press(false)]);
        // Past the collapse animation.
        for _ in 0..30 {
            frame(&mut app, &ctx, Vec::new());
        }
        assert!(
            !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
            "collapsed by the click"
        );

        app.browser_filters
            .get_mut(LeftTab::Samples)
            .push_str("kick");
        assert!(
            lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
            "the search lists the collapsed library's sample"
        );

        app.browser_filters.get_mut(LeftTab::Samples).clear();
        for _ in 0..30 {
            frame(&mut app, &ctx, Vec::new());
        }
        assert!(
            !lists(&frame(&mut app, &ctx, Vec::new()), "kick_drum"),
            "collapsed again once the query clears"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod handle_list_navigation_tests {
    use super::*;

    /// `active: false` must be a genuine no-op, so a stray Enter (e.g.
    /// confirming a rename) never activates a stale selection.
    #[test]
    fn inactive_ignores_enter_and_arrows_and_leaves_selection_untouched() {
        let ctx = crate::fonts::context();
        let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let mut selected = Some(PathBuf::from("a"));
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut result = (false, false);
        let _ = ctx.run(raw, |ctx| {
            result = handle_list_navigation(ctx, &order, &mut selected, false);
        });
        assert_eq!(result, (false, false), "an inactive Browser must report neither Enter nor a move, regardless of what was actually pressed");
        assert_eq!(
            selected,
            Some(PathBuf::from("a")),
            "the selection itself must stay exactly where it was"
        );
    }

    /// The same key event with `active: true` behaves normally.
    #[test]
    fn active_still_reports_enter_and_moves_the_selection() {
        let ctx = crate::fonts::context();
        let order = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let mut selected = Some(PathBuf::from("a"));
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut result = (false, false);
        let _ = ctx.run(raw, |ctx| {
            result = handle_list_navigation(ctx, &order, &mut selected, true);
        });
        assert_eq!(result, (true, true));
        assert_eq!(selected, Some(PathBuf::from("b")));
    }
}

/// Browses the real filesystem from the launch directory, for the
/// Insts/Effects "find a plugin anywhere" section and the Clips tab's
/// MIDI-file import browser. The Samples tab browses configured
/// `SampleLibrary` roots instead.
pub(crate) struct FileBrowser {
    current_dir: PathBuf,
}

impl FileBrowser {
    pub(crate) fn new() -> Self {
        Self {
            current_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    /// (subdirectories, plugin files) in the current directory, sorted.
    fn plugin_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut plugins = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_plugin_file(&path) {
                    plugins.push(path);
                }
            }
        }
        crate::natural_order::sort_paths(&mut dirs);
        crate::natural_order::sort_paths(&mut plugins);
        (dirs, plugins)
    }

    /// (subdirectories, MIDI files) in the current directory, sorted.
    fn midi_entries(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut dirs = Vec::new();
        let mut midis = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&self.current_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if is_supported_midi_file(&path) {
                    midis.push(path);
                }
            }
        }
        crate::natural_order::sort_paths(&mut dirs);
        crate::natural_order::sort_paths(&mut midis);
        (dirs, midis)
    }
}

/// One configured sample-library root, shown on the Samples tab as a
/// collapsible tree; `name`/`root` are persisted, `expanded` (the
/// subfolders currently open, by absolute path) is transient. The root
/// itself has no row and is always expanded.
pub(crate) struct SampleLibrary {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    expanded: std::collections::HashSet<PathBuf>,
}

impl SampleLibrary {
    pub(crate) fn new(name: String, root: PathBuf) -> Self {
        Self {
            name,
            root,
            expanded: std::collections::HashSet::new(),
        }
    }

    /// A folder `old` was renamed to `new`: open folders under it stay open.
    pub(crate) fn remap_expanded(&mut self, old: &Path, new: &Path) {
        remap_paths_under(&mut self.expanded, old, new);
    }
}

/// `path` once the folder `old` it lies in (or is) became `new`; `None`
/// when it isn't under `old`.
pub(crate) fn remap_path(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    Some(if rest.as_os_str().is_empty() {
        new.to_path_buf()
    } else {
        new.join(rest)
    })
}

/// [`remap_path`] over every path in `set`.
fn remap_paths_under(set: &mut std::collections::HashSet<PathBuf>, old: &Path, new: &Path) {
    *set = set
        .drain()
        .map(|p| remap_path(&p, old, new).unwrap_or(p))
        .collect();
}

/// (subdirectories, sample files) directly inside `dir`, sorted. One
/// real filesystem read; the Samples tab only ever goes through
/// `SampleDirCache`, never calls this per frame.
fn read_dir_listing(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    let mut wavs = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            // `file_type()` comes free with the directory entry on most
            // filesystems; only a symlink (or a filesystem that doesn't
            // report types) needs the extra `stat`.
            let is_dir = match entry.file_type() {
                Ok(t) if t.is_dir() => true,
                Ok(t) if t.is_symlink() => path.is_dir(),
                Ok(_) => false,
                Err(_) => path.is_dir(),
            };
            if is_dir {
                dirs.push(path);
            } else if is_supported_audio_file(&path) {
                wavs.push(path);
            }
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut wavs);
    (dirs, wavs)
}

/// One cached directory listing plus the directory's own mtime, which
/// changes whenever an entry inside it is added, removed or renamed.
struct CachedDirListing {
    modified: Option<std::time::SystemTime>,
    dirs: Vec<PathBuf>,
    wavs: Vec<PathBuf>,
    /// Drawn since the last `refresh` sweep; anything else is evicted
    /// there, so the sweep only ever stats folders still on screen.
    used: bool,
}

/// Every directory listing the Samples tab draws, so a frame never
/// touches the filesystem: re-listing each expanded folder per frame
/// (a `read_dir` plus one `stat` per entry) measured ~6 ms per folder on
/// a FUSE-mounted sample pack, and every animated scroll or held arrow
/// key paid that on every frame. Freshness comes from a once-a-second
/// mtime sweep of the folders on screen, plus explicit `clear`s where
/// the app itself renames or deletes samples.
#[derive(Default)]
pub(crate) struct SampleDirCache {
    entries: std::collections::HashMap<PathBuf, CachedDirListing>,
    /// `ui.input().time` of the last mtime sweep.
    last_refresh: f64,
}

impl SampleDirCache {
    /// How often `refresh` actually stats the on-screen folders.
    const REFRESH_INTERVAL_SECS: f64 = 1.0;

    /// (subdirectories, sample files) of `dir`, listing it on first use.
    pub(crate) fn listing(&mut self, dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let entry = self
            .entries
            .entry(dir.to_path_buf())
            .or_insert_with(|| Self::list(dir));
        entry.used = true;
        (entry.dirs.clone(), entry.wavs.clone())
    }

    /// Every sample file anywhere under `root`, sorted, for search mode;
    /// walked through the same per-folder cache so the sweep keeps it
    /// fresh too.
    pub(crate) fn files_under(&mut self, root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            let (dirs, wavs) = self.listing(&dir);
            out.extend(wavs);
            pending.extend(dirs);
        }
        crate::natural_order::sort_paths(&mut out);
        out
    }

    /// Once per `REFRESH_INTERVAL_SECS`: re-list any drawn folder whose
    /// mtime moved (or that vanished), and forget the ones not drawn
    /// since the previous sweep. Call once per frame with the frame time.
    pub(crate) fn refresh(&mut self, now: f64) {
        if now - self.last_refresh < Self::REFRESH_INTERVAL_SECS {
            return;
        }
        self.last_refresh = now;
        self.entries.retain(|_, e| std::mem::take(&mut e.used));
        for (dir, entry) in &mut self.entries {
            if Self::modified(dir) != entry.modified {
                *entry = Self::list(dir);
                entry.used = true;
            }
        }
    }

    /// Forget everything; the next frame re-lists what it draws.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Whether `path` is a folder row the tree drew, answered from the
    /// listings already cached (a root is a key, any other folder is in
    /// its parent's `dirs`), so no `stat` per frame.
    pub(crate) fn is_folder_row(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
            || path
                .parent()
                .and_then(|parent| self.entries.get(parent))
                .is_some_and(|e| e.dirs.iter().any(|d| d == path))
    }

    fn list(dir: &Path) -> CachedDirListing {
        let (dirs, wavs) = read_dir_listing(dir);
        CachedDirListing {
            modified: Self::modified(dir),
            dirs,
            wavs,
            used: false,
        }
    }

    fn modified(dir: &Path) -> Option<std::time::SystemTime> {
        std::fs::metadata(dir).and_then(|m| m.modified()).ok()
    }
}

/// The Samples tab's button, opening the libraries dialog on its Add tab.
pub(crate) const SAMPLE_LIBRARIES_BUTTON: &str = "Manage libraries";
/// The Samples tab's right-click entry, opening it on the Manage tab.
pub(crate) const SAMPLE_LIBRARIES_MENU_ENTRY: &str = "Manage libraries…";

/// Whether `path`'s extension is one `symphonia` can decode; this list
/// and the features in `Cargo.toml` must stay in sync. Also the Drum
/// Kit's "Browse for sample" filter.
pub(crate) fn is_supported_audio_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(ext) if ["wav", "aiff", "aif", "flac", "mp3", "m4a", "aac", "ogg"].iter().any(|s| ext.eq_ignore_ascii_case(s))
    )
}

/// The default folder a standalone sample picker (`draw_sample_picker`)
/// should start in: the first configured sample library, else home.
/// Never `assets/drumkits` (kit definitions, which would show as empty
/// here) — the Drum Kit's own "Browse for a Drum Kit…" button, a
/// different picker entirely, is what starts there.
pub(crate) fn default_sample_browse_dir() -> PathBuf {
    settings::load_sample_libraries()
        .into_iter()
        .next()
        .map(|lib| lib.path)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        })
}

/// A minimal, standalone sample picker: the same configured library
/// roots and format filter as the Samples tab itself (`settings::
/// load_sample_libraries`, `is_supported_audio_file`), walked one
/// directory at a time — driven by purely local state (`current_dir`,
/// the caller's own, first seeded from `default_sample_browse_dir`)
/// rather than `&mut SlimphonicApp`, which the real Samples tab's own
/// tree/search/rename/drag machinery is inseparably tied to and which
/// isn't available from inside a plugin editor's own separate viewport.
/// The Drum Kit's "Browse for sample N" button opens it, so it follows
/// whatever `is_supported_audio_file` supports and whichever sample
/// libraries are actually configured, instead of hand-rolling its own
/// directory walk from a guessed starting folder (the bug this replaced:
/// the old per-pad browser started at the *first* library root with no
/// way to reach any other one). A thin wrapper
/// over `draw_file_picker` — its own two call sites are untouched by
/// that genericization (`plans/20260922.PresetManagement.md` section
/// 4/8 phase 1: the preset browser needs this exact shape too, and this
/// is the one piece of the sample browser cheap enough to genericize
/// directly rather than build a parallel copy of). Returns the file
/// picked this frame, if any.
pub(crate) fn draw_sample_picker(
    ui: &mut egui::Ui,
    current_dir: &mut PathBuf,
    id_salt: impl std::hash::Hash,
) -> Option<PathBuf> {
    let libraries: Vec<(String, PathBuf)> = settings::load_sample_libraries()
        .into_iter()
        .map(|e| (e.name, e.path))
        .collect();
    // `pick_on_double_click: false` (every click picks immediately, same
    // as always) means the selection this tracks is never actually read
    // by anything -- a plain scratch local, not backed by `ui.memory`.
    let mut selected = None;
    draw_file_picker(
        ui,
        current_dir,
        id_salt,
        &libraries,
        is_supported_audio_file,
        icons::SAMPLE,
        "No supported audio files here.",
        false,
        false,
        &mut selected,
    )
}

/// A folder browser's header row: an up-one-directory button and the
/// folder's name (its full path on hover).
fn dir_up_header(ui: &mut egui::Ui, dir: &mut PathBuf) {
    ui.horizontal(|ui| {
        if ui
            .button(icons::UP_DIR)
            .on_hover_text("Up one directory")
            .clicked()
        {
            if let Some(parent) = dir.parent() {
                *dir = parent.to_path_buf();
            }
        }
        let dir_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| dir.display().to_string());
        truncating_label(ui, dir_name, egui::Sense::hover())
            .on_hover_text(dir.display().to_string());
    });
}

/// The generic form `draw_sample_picker` wraps: a named-library-root row,
/// an up-one-directory / current-folder row, then a scrollable folder
/// tree filtered by `is_supported` — every bit of behavior `draw_sample_
/// picker`'s own doc comment describes, minus which libraries/file types
/// it's for. `libraries` is `(name, root)` pairs rather than a named
/// type: the sample and preset library-entry shapes are both already
/// exactly this (`settings::SampleLibraryEntry`, and the equivalent
/// preset type), so a plain tuple avoids a third, redundant shape purely
/// for this one call boundary. `file_icon`/`empty_message` are the only
/// other caller-visible differences (folders always show 📁 regardless
/// of kind). `strip_file_extension`: whether a listed *file*'s own
/// extension is hidden from its displayed name (directories never show
/// one regardless) — `false` for `draw_sample_picker` (a sample's
/// extension, `.wav` vs `.aiff`, is real information), `true` for a
/// per-plugin preset picker (`presets::preset_extension`'s own value is
/// implied by which plugin's browser this is, so showing it on every
/// row is just noise — requested live, "never show the extension, just
/// the file name before the dot, for a clean look"). `pick_on_double_
/// click`: `false` (the Sample picker) keeps a single click picking
/// immediately, as always; `true` (TriadicSynth's own Load dialog, for
/// its metadata preview column) makes a single click only update
/// `selected` (highlighted the same way `plugin_row_ui`/`draw_plugin_
/// list_section` already highlight a selected plugin row), and a
/// double click is what actually picks — so the caller can show a
/// preset's own details before committing to loading it. In that mode
/// Up/Down also move `selected` through the listed files (unless a text
/// field has focus), so a caller that acts on the selection (the preset
/// Load dialog loads it) can be browsed from the keyboard. Returns the
/// file picked (activated) this frame, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_file_picker(
    ui: &mut egui::Ui,
    current_dir: &mut PathBuf,
    id_salt: impl std::hash::Hash,
    libraries: &[(String, PathBuf)],
    is_supported: impl Fn(&Path) -> bool,
    file_icon: &str,
    empty_message: &str,
    strip_file_extension: bool,
    pick_on_double_click: bool,
    selected: &mut Option<PathBuf>,
) -> Option<PathBuf> {
    if !libraries.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for (name, path) in libraries {
                let at_this_library = current_dir == path || current_dir.starts_with(path);
                if ui.selectable_label(at_this_library, name).clicked() {
                    *current_dir = path.clone();
                }
            }
        });
    }
    dir_up_header(ui, current_dir);
    ui.separator();

    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    // A supported entry is a file even when it is a directory on disk (a .vst3 bundle).
    for (entry_path, is_dir) in cached_listing(ui, &id_salt, current_dir).iter() {
        if is_supported(entry_path) {
            files.push(entry_path.clone());
        } else if *is_dir {
            dirs.push(entry_path.clone());
        }
    }
    crate::natural_order::sort_paths(&mut dirs);
    crate::natural_order::sort_paths(&mut files);

    let mut keyboard_moved = false;
    if pick_on_double_click && !files.is_empty() && ui.memory(|m| m.focused().is_none()) {
        let (down, up) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
            )
        });
        if down != up {
            *selected = step_file_selection(&files, selected.as_deref(), down);
            keyboard_moved = true;
        }
    }

    let mut picked = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt(id_salt)
        .show(ui, |ui| {
            for dir in &dirs {
                let name = dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                if truncating_label(
                    ui,
                    format!("{} {name}", icons::FOLDER),
                    egui::Sense::click(),
                )
                .clicked()
                {
                    *current_dir = dir.clone();
                }
            }
            if dirs.is_empty() && files.is_empty() {
                ui.weak(empty_message);
            }
            for file in &files {
                let shown = if strip_file_extension {
                    file.file_stem()
                } else {
                    file.file_name()
                };
                let name = shown.unwrap_or_default().to_string_lossy().to_string();
                let is_selected =
                    pick_on_double_click && selected.as_deref() == Some(file.as_path());
                let response = selectable_row(ui, is_selected, true, |ui| {
                    truncating_label(ui, format!("{file_icon} {name}"), egui::Sense::click())
                });
                if is_selected && keyboard_moved {
                    response.scroll_to_me(None);
                }
                if pick_on_double_click {
                    match list_click(ui, egui::Id::new(("file_picker", file)), &response) {
                        ListClick::Double => picked = Some(file.clone()),
                        ListClick::Single => *selected = Some(file.clone()),
                        ListClick::None => {}
                    }
                } else if response.clicked() {
                    picked = Some(file.clone());
                }
            }
        });
    picked
}

/// How long one folder listing is kept before the folder is read again.
const LISTING_TTL_SECS: f64 = 2.0;

#[derive(Clone)]
struct Listing {
    dir: PathBuf,
    read_at: f64,
    entries: std::sync::Arc<Vec<(PathBuf, bool)>>,
}

/// The entries of `dir` with whether each is a directory, read at most every
/// `LISTING_TTL_SECS` per picker, not on every frame (a read and a stat per entry).
fn cached_listing(
    ui: &egui::Ui,
    id_salt: &impl std::hash::Hash,
    dir: &Path,
) -> std::sync::Arc<Vec<(PathBuf, bool)>> {
    let id = egui::Id::new(("file_picker_listing", id_salt));
    let now = ui.input(|i| i.time);
    if let Some(l) = ui.data(|d| d.get_temp::<Listing>(id)) {
        if l.dir == dir && now - l.read_at < LISTING_TTL_SECS {
            return l.entries;
        }
    }
    let entries: Vec<(PathBuf, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let path = e.path();
            let is_dir = path.is_dir();
            (path, is_dir)
        })
        .collect();
    let entries = std::sync::Arc::new(entries);
    ui.data_mut(|d| {
        d.insert_temp(
            id,
            Listing {
                dir: dir.to_path_buf(),
                read_at: now,
                entries: entries.clone(),
            },
        )
    });
    entries
}

/// The file one step down (or up) from `selected` in `files`, stopping at
/// either end; the first (or last) when nothing listed is selected.
fn step_file_selection(files: &[PathBuf], selected: Option<&Path>, down: bool) -> Option<PathBuf> {
    let last = files.len().checked_sub(1)?;
    let index = match selected.and_then(|s| files.iter().position(|f| f == s)) {
        Some(i) if down => (i + 1).min(last),
        Some(i) => i.saturating_sub(1),
        None if down => 0,
        None => last,
    };
    Some(files[index].clone())
}

#[cfg(test)]
mod step_file_selection_tests {
    use super::*;

    fn files() -> Vec<PathBuf> {
        ["a", "b", "c"].iter().map(PathBuf::from).collect()
    }

    #[test]
    fn steps_down_and_up_and_stops_at_the_ends() {
        let f = files();
        let at = |p: &str| Some(PathBuf::from(p));
        assert_eq!(step_file_selection(&f, Some(Path::new("a")), true), at("b"));
        assert_eq!(
            step_file_selection(&f, Some(Path::new("b")), false),
            at("a")
        );
        assert_eq!(step_file_selection(&f, Some(Path::new("c")), true), at("c"));
        assert_eq!(
            step_file_selection(&f, Some(Path::new("a")), false),
            at("a")
        );
    }

    #[test]
    fn with_nothing_listed_selected_starts_at_the_near_end() {
        let f = files();
        assert_eq!(
            step_file_selection(&f, None, true),
            Some(PathBuf::from("a"))
        );
        assert_eq!(
            step_file_selection(&f, Some(Path::new("elsewhere")), false),
            Some(PathBuf::from("c"))
        );
        assert_eq!(step_file_selection(&[], None, true), None);
    }
}

/// The outcome of one frame's interaction with [`draw_folder_browser`].
#[derive(Debug)]
pub(crate) enum FolderPick {
    None,
    /// Navigate into (or up out of) a folder; the caller re-draws next
    /// frame with this as the new `dir`.
    BrowseInto(PathBuf),
    /// A pickable folder was clicked: the caller highlights it.
    Select(PathBuf),
    /// The confirm button was clicked (for the highlighted folder if
    /// any, else the one being shown), or a pickable folder was
    /// double-clicked.
    Confirmed(PathBuf),
    Cancel,
}

/// A folder-only browser for picking a directory to use as a new
/// library root: up-one-level, navigate into a subfolder, create a new
/// subfolder, "Use This Folder"/"Cancel". Originally the Samples
/// browser's own "Manage sample libraries" -> "+ Add Library…" flow;
/// factored out here so TriadicSynth's own preset-library "+ Add
/// library…" flow and the New/Open Project folder picker
/// (`top_bar.rs`'s `draw_folder_picker_window`, previously its own
/// third hand-rolled copy) all reuse the exact same widget instead of
/// three near-identical implementations (requested live: "re-use that
/// library browser... make it a generic ui element" — and, once the
/// New/Open picker's own "Create new folder" field surfaced during that
/// merge, "ensure that all browsers will get that button thanks to
/// making things more generic", which is why it's built into this
/// function unconditionally rather than an opt-in flag one caller could
/// forget to pass). Purely a function of `dir` and `new_folder_name` —
/// the caller owns all persisted state (which directory is currently
/// shown, the in-progress new-folder name, whether the picker is even
/// open) and decides what a `Confirmed` pick means.
///
/// `entry_suffix` is the one deliberate escape hatch, for a caller-
/// specific annotation next to a subfolder's own name — the New/Open
/// picker's own "(project)" marker on a folder that already has a
/// `project.json`, which this shared widget has no business knowing
/// about by itself (that's a project-browser concept, not a generic
/// folder-browsing one). Callers with nothing to add just pass `|_| None`.
///
/// `pickable` marks folders that are chosen as a whole rather than
/// browsed into (a project, for Open): like a file in a file dialog, a
/// click highlights one (`Select`, shown via `selected`) and a
/// double-click confirms it. The confirm button acts on `selected` if
/// set, else on `dir`, and is enabled per `confirm_enabled`. Callers
/// that only pick plain folders pass `|_| false`, `None`, `true`.
/// `dismiss_label` names the button beside it that answers `Cancel`
/// ("Cancel" for a picker, "Close" where it closes a whole dialog).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_folder_browser(
    ui: &mut egui::Ui,
    dir: &Path,
    scroll_id: impl std::hash::Hash,
    new_folder_name: &mut String,
    entry_suffix: impl Fn(&Path) -> Option<String>,
    pickable: impl Fn(&Path) -> bool,
    selected: Option<&Path>,
    confirm_label: &str,
    confirm_enabled: bool,
    dismiss_label: &str,
) -> FolderPick {
    let mut result = FolderPick::None;
    ui.horizontal(|ui| {
        if ui
            .button(icons::UP_DIR)
            .on_hover_text("Up one directory")
            .clicked()
        {
            if let Some(parent) = dir.parent() {
                result = FolderPick::BrowseInto(parent.to_path_buf());
            }
        }
        ui.add(egui::Label::new(dir.display().to_string()).truncate());
    });
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .max_height(220.0)
        .show(ui, |ui| {
            if let Ok(read_dir) = std::fs::read_dir(dir) {
                let mut dirs: Vec<PathBuf> = read_dir
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                crate::natural_order::sort_paths(&mut dirs);
                for d in dirs {
                    let name = d
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = match entry_suffix(&d) {
                        Some(suffix) => format!("{} {name}  {suffix}", icons::FOLDER),
                        None => format!("{} {name}", icons::FOLDER),
                    };
                    if pickable(&d) {
                        let row = ui.selectable_label(selected == Some(d.as_path()), label);
                        match list_click(ui, egui::Id::new(("folder_browser", &d)), &row) {
                            ListClick::Double => result = FolderPick::Confirmed(d),
                            ListClick::Single => result = FolderPick::Select(d),
                            ListClick::None => {}
                        }
                    } else if ui.selectable_label(false, label).clicked() {
                        result = FolderPick::BrowseInto(d);
                    }
                }
            }
        });
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("New folder:");
        crate::ui::widgets::flat_field(ui, |ui| ui.text_edit_singleline(new_folder_name));
        if crate::ui::widgets::pill_button(ui, "Create").clicked()
            && !new_folder_name.trim().is_empty()
        {
            let new_dir = dir.join(new_folder_name.trim());
            if std::fs::create_dir_all(&new_dir).is_ok() {
                result = FolderPick::BrowseInto(new_dir);
                new_folder_name.clear();
            }
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        let confirm = crate::ui::widgets::pill_button_enabled(ui, confirm_label, confirm_enabled);
        if confirm.clicked() {
            result = FolderPick::Confirmed(selected.unwrap_or(dir).to_path_buf());
        }
        if crate::ui::widgets::pill_button(ui, dismiss_label).clicked() {
            result = FolderPick::Cancel;
        }
    });
    result
}

/// Whether `path`'s extension is one a format lists here (`FormatSpec::browse_extensions`).
fn is_supported_plugin_file(path: &Path) -> bool {
    PluginFormat::for_browse_file(path).is_some()
}

/// Whether `path`'s extension is a Standard MIDI File format `midi_file`
/// (this project's own hand-rolled SMF reader) can load.
fn is_supported_midi_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some(ext) if ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"))
}

/// Every plugin exported by one file, through the `plugins_in_file` of the format its
/// extension names.
fn any_plugins_in_file(path: &Path) -> Vec<AnyPluginInfo> {
    PluginFormat::for_browse_file(path)
        .and_then(|format| (format.spec().plugins_in_file)(path).ok())
        .unwrap_or_default()
}

/// The "Browser" heading, then the tab strip with its top level with the separator line the
/// Tracks pane draws under its own heading. Returns the heading's rect (tests) and the strip.
fn browser_heading_and_tabs(
    ui: &mut egui::Ui,
    selected: usize,
) -> (egui::Rect, super::widgets::TabStrip) {
    // The strip's top is the Tracks pane's separator line, not directly under the heading.
    ui.add_space(super::widgets::MAIN_PANE_HEADER_TOP_PAD);
    let line_offset = super::widgets::main_pane_header_line_offset(ui);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let heading = ui.strong("Browser").rect;
        ui.add_space(line_offset);
        let strip = ui
            .horizontal(|ui| {
                tab_strip(
                    ui,
                    &BROWSER_TAB_LABELS,
                    selected,
                    TAB_STRIP_HEIGHT,
                    Some(crate::theme::palette().daw_accent),
                )
            })
            .inner;
        (heading, strip)
    })
    .inner
}

/// Gap from the strip to the Filter box and from the box to the separator line under it
/// (item spacing plus the half separator), the box itself drawing 2 pt inside its allocation:
/// measured 8 pt visible on both sides.
const FILTER_BOX_PADDING: f32 = 6.0;

/// The Filter box with `FILTER_BOX_PADDING` above it (under the tab strip) and the same below,
/// up to the separator line that closes it. Returns the box and the separator.
fn browser_filter_box(ui: &mut egui::Ui, text: &mut String) -> (egui::Response, egui::Response) {
    ui.add_space(FILTER_BOX_PADDING - ui.spacing().item_spacing.y);
    let filter = crate::ui::widgets::flat_field(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(text)
                .hint_text("Filter…")
                .desired_width(f32::INFINITY),
        )
    });
    let separator = ui.separator();
    (filter, separator)
}

/// The Browser's tab labels, left to right (the order of the tabs array in `draw_file_browser`).
pub(crate) const BROWSER_TAB_LABELS: [&str; 5] = ["Samples", "Insts", "Effects", "Clips", "Web"];

/// The Browser's narrowest width: the tab strip squeezed to one space of padding each side
/// (223 pt measured by `widgets/tabs.rs`, plus 4 pt of margin).
pub(crate) const BROWSER_MIN_WIDTH: f32 = 227.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LeftTab {
    Samples,
    Instruments,
    Effects,
    /// "Clips": anything droppable on a track, grouped by kind.
    Clips,
    /// "Web": the catalogue of installable plugins (`web_tab.rs`).
    Web,
}

/// One filter/search string per Browser tab — a plain, single-key
/// switch to each field, not a `HashMap` (no need for `LeftTab` to be
/// `Hash`, and every tab's slot always exists, so `get`/`get_mut` never
/// need an `Option`). Was a single `browser_filter: String` shared
/// across every tab, which meant switching tabs mid-search carried an
/// unrelated query over (an Instruments search for "synth" landing on
/// the Samples tab, say) — reported live, since a query only ever makes
/// sense in the tab the user typed it into.
#[derive(Default)]
pub(crate) struct BrowserFilters {
    samples: String,
    instruments: String,
    effects: String,
    clips: String,
    web: String,
}

impl BrowserFilters {
    pub(super) fn get(&self, tab: LeftTab) -> &str {
        match tab {
            LeftTab::Samples => &self.samples,
            LeftTab::Instruments => &self.instruments,
            LeftTab::Effects => &self.effects,
            LeftTab::Clips => &self.clips,
            LeftTab::Web => &self.web,
        }
    }

    pub(super) fn get_mut(&mut self, tab: LeftTab) -> &mut String {
        match tab {
            LeftTab::Samples => &mut self.samples,
            LeftTab::Instruments => &mut self.instruments,
            LeftTab::Effects => &mut self.effects,
            LeftTab::Clips => &mut self.clips,
            LeftTab::Web => &mut self.web,
        }
    }
}

/// The ▦ glyph drawn into a row's 10 px colour-dot slot: a generator row's mark sits
/// where a MIDI row's dot sits, so names line up across the Clips tab.
fn generated_glyph_in_slot(ui: &egui::Ui, slot: egui::Rect, color: egui::Color32) {
    ui.painter().text(
        slot.center(),
        egui::Align2::CENTER_CENTER,
        icons::GENERATED,
        egui::FontId::proportional(slot.height() + 2.0),
        color,
    );
}

/// A width-truncating, non-text-selectable row label whose *only*
/// tooltip is the caller's own `.on_hover_text(...)` — unlike a plain
/// `ui.add(egui::Label::new(text).truncate())`, which shows *two*
/// stacked tooltip boxes on an actually-truncated row: `egui::Label`'s
/// own `Widget::ui` silently calls `response.on_hover_text(galley.
/// text())` whenever the layout elided anything (egui's built-in
/// "reveal what got truncated" behavior), and each `on_hover_text` call
/// gets its own separate floating tooltip `Area` (`egui::Response::
/// on_hover_text`'s own `next_tooltip_id`), so a caller's later, richer
/// `.on_hover_text(...)` stacks a second box under the first rather than
/// replacing it. This was reported live on the Samples tab specifically
/// — but the *code* wasn't actually different there: every row here that
/// pairs `.truncate()` with its own `.on_hover_text(...)` (Samples,
/// Instruments/Effects, and the Clips tab's MIDI/Automation rows) had
/// this exact same latent double-tooltip, and Samples was simply where
/// filenames are long/common enough to elide and surface it first.
/// `egui::Label` gives no way to opt out of its own auto-tooltip in this
/// egui version, so this bypasses `Widget::ui` via the same public
/// `layout_in_ui` it's built from and paints the result itself — the
/// exact `selectable(false)` paint-only path `Label::ui` already takes
/// (every call site this replaces already passes that), just without
/// the extra tooltip call. Not a fit for a row that still wants text
/// selection (`selectable_labels` defaults to `true`, and a few
/// directory-breadcrumb rows elsewhere in this file rely on that
/// default) — this is only for rows that already opted out of it.
pub(crate) fn truncating_label(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    sense: egui::Sense,
) -> egui::Response {
    let (pos, galley, response) = egui::Label::new(text)
        .sense(sense)
        .selectable(false)
        .truncate()
        .layout_in_ui(ui);
    if ui.is_rect_visible(response.rect) {
        let color = if sense != egui::Sense::hover() {
            ui.style().interact(&response).text_color()
        } else {
            ui.style().visuals.text_color()
        };
        ui.painter().galley(pos, galley, color);
    }
    response
}

/// Opens a plugin's web page in the system browser through egui's own
/// `open_url` (egui-winit's `webbrowser`, already compiled in), so there
/// is no process to spawn here. Only http(s): the URL comes from a
/// foreign descriptor. egui reports a failed launch to the log only.
pub(super) fn open_url(ctx: &egui::Context, url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("Not opening {url}: only http(s) links are opened."));
    }
    ctx.open_url(egui::OpenUrl::new_tab(url));
    Ok(())
}

/// Starts the plugin drag (onto a track, the Filters & Effects pane or the track area) when
/// `response` begins one; shared by the Instruments/Effects rows and the Web tab's.
pub(super) fn begin_plugin_drag(
    response: &egui::Response,
    plugin: &AnyPluginInfo,
    dragging: &mut Option<DragPayload>,
) {
    if response.drag_started() {
        *dragging = Some(DragPayload::Plugin(plugin.clone()));
    }
}

/// What a plugin row's right-click menu asked for, applied by `draw_plugin_tab` after the
/// rows are drawn (StyleGuideAndTips section 16: no `&mut self` inside the row closure).
#[derive(Default)]
struct PluginRowActions {
    /// Hide (`true`) or Unhide (`false`) the plugin with this key.
    hide: Option<(PluginKey, bool)>,
    /// The Web catalogue entry whose files a row's Uninstall removes.
    uninstall: Option<String>,
    /// File the plugin with this key under a category, or (`None`) back under its default.
    category: Option<(PluginKey, Option<PluginCategory>)>,
}

/// A bundled "Slim <Name>" plugin: the "Native" section, flat and curated, so its rows have
/// no Category menu. Known by where it is loaded from (`AnyPluginInfo::is_bundled`), never by
/// its name, which any plugin could take.
fn is_native(plugin: &AnyPluginInfo) -> bool {
    plugin.is_bundled()
}

/// What a plugin row reads (the visibility lists, the install records) and where its menu
/// clicks go.
struct PluginRowEnv<'a> {
    catalog: &'a WebCatalog,
    actions: &'a mut PluginRowActions,
    /// Every plugin library a track or chain holds this frame: no Uninstall for those.
    in_use: &'a [PathBuf],
}

/// Whether a Web-installed plugin's files are held by the project: a track's instrument
/// or an effect slot inside the record's files (a VST3 `.so` sits inside its bundle).
fn record_in_use(record: &crate::settings::Record, in_use: &[PathBuf]) -> bool {
    in_use
        .iter()
        .any(|used| record.files.iter().any(|(_, file)| used.starts_with(file)))
}

/// A row's hover text: the plugin's own, and who hid it if someone did.
fn plugin_row_hover(plugin: &AnyPluginInfo, hidden_by: Option<HiddenBy>) -> String {
    match hidden_by {
        Some(by) => format!("{}\n{}", plugin.hover_text(), by.hover_note()),
        None => plugin.hover_text(),
    }
}

/// One draggable, selectable plugin row, shared by "Discovered" and
/// "Browse for more". A click selects (the caller updates its state);
/// the caller classifies the click with `list_click` for the tab's own
/// double-click action. The right-click menu is Hide/Unhide, a Category submenu for a
/// non-bundled instrument, plus Uninstall for a plugin the Web tab installed; the
/// Manual/Website/Support links live in the Web tab's inspector.
fn plugin_row_ui(
    ui: &mut egui::Ui,
    plugin: &AnyPluginInfo,
    selected: bool,
    active: bool,
    dragging: &mut Option<DragPayload>,
    env: &mut PluginRowEnv<'_>,
) -> egui::Response {
    let hidden_by = env.catalog.prefs.hidden_by(plugin);
    let icon = if plugin.is_instrument() {
        icons::INSTRUMENT
    } else {
        icons::EFFECT
    };
    let response = selectable_row(ui, selected, active, |ui| {
        truncating_label(
            ui,
            format!("{icon} {}", plugin.name()),
            egui::Sense::click_and_drag(),
        )
        .on_hover_text(plugin_row_hover(plugin, hidden_by))
    });
    begin_plugin_drag(&response, plugin, dragging);
    response.context_menu(|ui| {
        let hide = hidden_by.is_none();
        // not a pill: menu entry
        if ui.button(if hide { "Hide" } else { "Unhide" }).clicked() {
            env.actions.hide = Some((plugin.key(), hide));
            ui.close_menu();
        }
        if plugin.is_instrument() && !is_native(plugin) {
            category_menu(ui, plugin, env);
        }
        // A plugin the project uses is not offered for removal (Bram, 2026-10-10).
        if let Some(record) = env.catalog.record_for_path(plugin.path()) {
            if !record_in_use(record, env.in_use)
                && ui
                    .button("Uninstall")
                    .on_hover_text(
                        env.catalog
                            .uninstall_note(&record.catalog_id)
                            .unwrap_or_else(|| "Removes the files its download placed".into()),
                    )
                    .clicked()
            {
                env.actions.uninstall = Some(record.catalog_id.clone());
                ui.close_menu();
            }
        }
    });
    response
}

/// What every plugin-list helper below shares: the selection it draws, where it records
/// rows and clicks, and the row environment.
struct PluginListCtx<'a, 'e> {
    selected: Option<&'a AnyPluginInfo>,
    active: bool,
    dragging: &'a mut Option<DragPayload>,
    /// Every drawn row in visual sequence, for keyboard navigation.
    order: &'a mut Vec<NavItem<AnyPluginInfo>>,
    select: &'a mut Option<AnyPluginInfo>,
    activate: &'a mut Option<AnyPluginInfo>,
    env: &'a mut PluginRowEnv<'e>,
}

/// One "Native"/"Discovered" section of a plugin tab.
struct PluginSection<'a> {
    title: &'a str,
    plugins: &'a [AnyPluginInfo],
    /// Listed under collapsible groups (`Grouping`) rather than as one flat list.
    grouped: bool,
}

/// How a tab splits a section into groups: the group labels in listed order, and each
/// plugin's index into them (an index past the end lands in the last group).
struct Grouping<'a> {
    labels: &'a [&'a str],
    group_of: &'a dyn Fn(&AnyPluginInfo) -> usize,
}

/// The Effects tab's groups: each plugin's `effect_group` in `CATEGORY_GROUPS`, "Other" last.
/// Only CLAP descriptors name a category.
fn effect_group_of(plugin: &AnyPluginInfo) -> usize {
    let groups = crate::clap_host::CATEGORY_GROUPS;
    groups
        .iter()
        .position(|g| *g == plugin.effect_group())
        .unwrap_or(groups.len() - 1)
}

/// The rows of one plugin list, each appended to `order` in visual sequence.
fn draw_plugin_rows(
    ui: &mut egui::Ui,
    plugins: Vec<AnyPluginInfo>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    for plugin in plugins {
        cx.order.push(NavItem::Item(plugin.clone()));
        let is_selected = cx.selected == Some(&plugin);
        let response = plugin_row_ui(ui, &plugin, is_selected, cx.active, cx.dragging, cx.env);
        match list_click(ui, egui::Id::new(("plugin_row", &plugin)), &response) {
            ListClick::Double => *cx.activate = Some(plugin),
            ListClick::Single => *cx.select = Some(plugin),
            ListClick::None => {}
        }
    }
}

/// The Category submenu: every category with the current one checked, and "Use default
/// (<label>)" while the user's own choice is set. Recorded, applied after the rows.
fn category_menu(ui: &mut egui::Ui, plugin: &AnyPluginInfo, env: &mut PluginRowEnv<'_>) {
    let prefs = &env.catalog.prefs;
    let current = prefs.category_of(plugin);
    let chosen = prefs.category_override(plugin);
    let default = prefs.default_category_of(plugin);
    ui.menu_button("Category", |ui| {
        for category in PluginCategory::ALL {
            if ui.radio(category == current, category.label()).clicked() {
                // not a pill: Category submenu entry
                env.actions.category = Some((plugin.key(), Some(category)));
                ui.close_menu();
            }
        }
        if chosen.is_some() {
            ui.separator();
            if ui
                .button(format!("Use default ({})", default.label()))
                .clicked()
            {
                env.actions.category = Some((plugin.key(), None));
                ui.close_menu();
            }
        }
    });
}

/// One plugin-list section drawn flat (a header and a filtered, ranked list in its own
/// scroll area): every section of a tab while a query is typed, or when the tab lists
/// nothing. Every row is appended to `order` in visual sequence for keyboard nav.
fn draw_plugin_list_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    section: &PluginSection<'_>,
    filter: &str,
    draw_empty: impl FnOnce(&mut egui::Ui),
    cx: &mut PluginListCtx<'_, '_>,
) {
    let filtered: Vec<AnyPluginInfo> = filter_and_rank(section.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    if filtered.is_empty() {
        // `draw_empty` decides whether to draw anything, header included:
        // an empty "Native" heading would read as a bug.
        draw_empty(ui);
        return;
    }
    ui.label(egui::RichText::new(section.title).weak());
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        // Default `auto_shrink` is `true` on both axes: the area (and so
        // its content's own `available_width()`, and where the vertical
        // scrollbar actually sits) shrinks to whatever's currently the
        // *widest row*, not the panel's real width -- so widening the
        // resizable Browser pane never gave a row's own `.truncate()`
        // any more room to work with, and the scrollbar drifted off the
        // panel's real right edge. Never shrink horizontally; still
        // shrink vertically, same as any ordinary scrollable list.
        .auto_shrink([false, true])
        .show(ui, |ui| draw_plugin_rows(ui, filtered, cx));
}

/// The "Hidden" section after "Native" and "Discovered": one flat list under a header that
/// is collapsed by default, the hidden plugins and then the files the scan could not load.
/// While a query is typed the header is a plain label instead (a collapsed one would hide
/// matches) and its saved open/closed state is left alone, as the Samples tab does. Draws
/// nothing when nothing matches. The caller supplies the scroll area.
fn draw_hidden_section(
    ui: &mut egui::Ui,
    id_salt: &str,
    hidden: &HiddenRows<'_>,
    filter: &str,
    cx: &mut PluginListCtx<'_, '_>,
) {
    let shown: Vec<AnyPluginInfo> = filter_and_rank(hidden.plugins, filter, |p| p.name())
        .into_iter()
        .cloned()
        .collect();
    let failed = filter_and_rank(hidden.unloadable, filter, |p| &p.name);
    if shown.is_empty() && failed.is_empty() {
        return;
    }
    let rows = |ui: &mut egui::Ui| {
        draw_plugin_rows(ui, shown, cx);
        draw_unloadable_rows(ui, &failed);
    };
    if search_active(filter) {
        ui.label(egui::RichText::new("Hidden").weak());
        rows(ui);
    } else {
        egui::CollapsingHeader::new("Hidden")
            .id_salt((id_salt, "hidden"))
            .default_open(false)
            .show(ui, rows);
    }
}

/// What a tab's "Hidden" section lists.
struct HiddenRows<'a> {
    /// The plugins the user or the Editor hid.
    plugins: &'a [AnyPluginInfo],
    /// The library files the scan could not load (both tabs list them all: whether a file
    /// that failed held instruments or effects is unknown).
    unloadable: &'a [UnloadablePlugin],
}

impl HiddenRows<'_> {
    fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.unloadable.is_empty()
    }
}

/// A library file the scan could not load: greyed, not selectable, draggable or reachable by
/// keyboard (there is nothing to load), why it failed on hover.
fn draw_unloadable_rows(ui: &mut egui::Ui, unloadable: &[&UnloadablePlugin]) {
    for plugin in unloadable {
        super::widgets::widget_state_scope_why(
            ui,
            super::widgets::WidgetState::Inactive,
            &plugin.hover_text(),
            |ui| {
                truncating_label(
                    ui,
                    format!("{} {}", icons::WARNING, plugin.name),
                    egui::Sense::hover(),
                );
            },
        );
    }
}

/// `plugins` split into `grouping`'s groups in one pass: listed order, empty groups left
/// out, each plugin keeping its place in `plugins` within its group.
fn plugins_by_group<'l>(
    plugins: &[AnyPluginInfo],
    grouping: &Grouping<'l>,
) -> Vec<(&'l str, Vec<AnyPluginInfo>)> {
    let last = grouping.labels.len().saturating_sub(1);
    let mut buckets: Vec<Vec<AnyPluginInfo>> = vec![Vec::new(); grouping.labels.len()];
    for plugin in plugins {
        if let Some(bucket) = buckets.get_mut((grouping.group_of)(plugin).min(last)) {
            bucket.push(plugin.clone());
        }
    }
    grouping
        .labels
        .iter()
        .zip(buckets)
        .filter(|(_, members)| !members.is_empty())
        .map(|(label, members)| (*label, members))
        .collect()
}

/// A tab's "Native" and "Discovered" sections in one scroll area, each either flat or split
/// into collapsible groups (`section.grouped`). A group header's open/closed state is egui's
/// persistent `CollapsingState` under an id salted per tab and section, like a sample
/// library's; a collapsed group draws no rows, so keyboard navigation skips them. The flat
/// "Hidden" section closes the same scroll area.
fn draw_grouped_plugin_sections(
    ui: &mut egui::Ui,
    tab_salt: &str,
    sections: &[PluginSection<'_>],
    grouping: &Grouping<'_>,
    hidden: &HiddenRows<'_>,
    cx: &mut PluginListCtx<'_, '_>,
) {
    egui::ScrollArea::vertical()
        .id_salt(format!("{tab_salt}_scroll"))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for section in sections {
                if section.plugins.is_empty() {
                    continue;
                }
                ui.label(egui::RichText::new(section.title).weak());
                if !section.grouped {
                    draw_plugin_rows(ui, section.plugins.to_vec(), cx);
                    continue;
                }
                for (group, members) in plugins_by_group(section.plugins, grouping) {
                    egui::CollapsingHeader::new(group)
                        .id_salt(category_header_id(tab_salt, section.title, group))
                        .default_open(true)
                        .show(ui, |ui| draw_plugin_rows(ui, members, cx));
                }
            }
            draw_hidden_section(ui, tab_salt, hidden, "", cx);
        });
}

/// A group header's id salt: per tab, so the Instruments and Effects tabs never share a
/// group's open/closed state.
fn category_header_id<'a>(tab_salt: &'a str, section: &'a str, group: &'a str) -> egui::Id {
    egui::Id::new(("plugin_category", tab_salt, section, group))
}

impl SlimphonicApp {
    /// Which configured library `path` lives under (longest-matching
    /// root); keyboard expand/collapse fires after the tree is drawn and
    /// needs to look it up.
    fn sample_library_index_for(&self, path: &Path) -> Option<usize> {
        self.sample_libraries
            .iter()
            .enumerate()
            .filter(|(_, lib)| path.starts_with(&lib.root))
            .max_by_key(|(_, lib)| lib.root.as_os_str().len())
            .map(|(i, _)| i)
    }

    /// Expands a folder in place and moves the selection onto its first
    /// row (Enter/Right); already expanded just moves onto the first child.
    /// Untouched if the folder is empty.
    fn expand_sample_dir(&mut self, dir: &Path) {
        let Some(i) = self.sample_library_index_for(dir) else {
            return;
        };
        self.sample_libraries[i].expanded.insert(dir.to_path_buf());
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        if let Some(first) = dirs.into_iter().next().or_else(|| wavs.into_iter().next()) {
            self.browser_selection.sample = Some(first);
        }
    }

    /// Collapses (Left): an expanded selected folder collapses in place;
    /// otherwise the enclosing folder collapses and the selection lands on
    /// it. No-op on a root-level row.
    fn collapse_sample_dir(&mut self, path: &Path) {
        let Some(i) = self.sample_library_index_for(path) else {
            return;
        };
        if self.sample_libraries[i].expanded.remove(path) {
            return;
        }
        let root = self.sample_libraries[i].root.clone();
        if let Some(parent) = path.parent() {
            if parent != root {
                self.sample_libraries[i].expanded.remove(parent);
                self.browser_selection.sample = Some(parent.to_path_buf());
            }
        }
    }

    /// A library's tree, or in search mode a flat ranked list of every
    /// matching file (folders are never results). Draws straight into the
    /// Samples tab's one shared ScrollArea: a per-library ScrollArea here
    /// gave each library its own scrollbar instead of one long list.
    fn draw_sample_library_body(
        &mut self,
        ui: &mut egui::Ui,
        library_index: usize,
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        let root = self.sample_libraries[library_index].root.clone();
        // Taken out of `self` for the `&mut self` walk.
        let mut expanded = std::mem::take(&mut self.sample_libraries[library_index].expanded);
        self.draw_sample_folder_body(ui, &root, &mut expanded, order, scroll_to_selection);
        self.sample_libraries[library_index].expanded = expanded;
    }

    /// The body of any library folder, a user's library or an Online libraries service:
    /// its tree with `expanded` open, or the search results under it.
    pub(super) fn draw_sample_folder_body(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        expanded: &mut std::collections::HashSet<PathBuf>,
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        let root = root.to_path_buf();
        if search_active(self.browser_filters.get(self.left_tab)) {
            let all = self.sample_dir_cache.files_under(&root);
            let wavs: Vec<PathBuf> =
                filter_and_rank(&all, self.browser_filters.get(self.left_tab), |p| {
                    p.file_name().and_then(|s| s.to_str()).unwrap_or("")
                })
                .into_iter()
                .cloned()
                .collect();
            for wav in &wavs {
                // Show the subfolder path to tell same-named files apart.
                let display = wav.strip_prefix(&root).unwrap_or(wav).display().to_string();
                self.draw_sample_file_row(
                    ui,
                    wav,
                    order,
                    0.0,
                    &display,
                    &display,
                    scroll_to_selection,
                );
            }
        } else {
            self.draw_sample_tree_node(ui, &root, 0, expanded, order, scroll_to_selection);
        }
    }

    /// One level of a library's tree: subfolders (with an arrow, children
    /// drawn recursively while expanded) then files, all pushed onto the
    /// flattened keyboard-nav `order`.
    fn draw_sample_tree_node(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        depth: usize,
        expanded: &mut std::collections::HashSet<PathBuf>,
        order: &mut Vec<PathBuf>,
        scroll_to_selection: bool,
    ) {
        const INDENT_PX: f32 = 14.0;
        let indent = depth as f32 * INDENT_PX;
        let (dirs, wavs) = self.sample_dir_cache.listing(dir);
        let active = self.browser_active;
        for child in &dirs {
            order.push(child.clone());
            let is_expanded = expanded.contains(child);
            let is_selected = self.browser_selection.sample.as_deref() == Some(child.as_path());
            let name = child
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if self.sample_rename.is(child) {
                ui.horizontal(|ui| {
                    ui.add_space(indent);
                    let event = self.sample_rename.show(ui, |ui, edit| {
                        ui.add_sized([ui.available_width(), 20.0], edit)
                    });
                    if let RenameEvent::Confirmed(desired) = event {
                        match self.rename_sample_folder(child, &desired) {
                            Ok(new_dir) => {
                                self.sample_rename.finish();
                                // This library's open folders are out of
                                // `self` during the walk.
                                remap_paths_under(expanded, child, &new_dir);
                            }
                            Err(e) => self.status_message = Some(e),
                        }
                    }
                });
                // Renamed, its children are drawn under the new name next
                // frame.
                if is_expanded && self.sample_rename.is(child) {
                    self.draw_sample_tree_node(
                        ui,
                        child,
                        depth + 1,
                        expanded,
                        order,
                        scroll_to_selection,
                    );
                }
                continue;
            }
            let row = ui.horizontal(|ui| {
                ui.add_space(indent);
                let arrow = if is_expanded {
                    icons::FOLD_OPEN
                } else {
                    icons::FOLD_CLOSED
                };
                let label = format!("{arrow} {} {name}", icons::FOLDER);
                let response = selectable_row(ui, is_selected, active, |ui| {
                    truncating_label(ui, label, egui::Sense::click()).on_hover_text(format!(
                        "{name}\n\nClick: open or close. {hint} or right-click: rename.",
                        hint = rename_hint()
                    ))
                });
                if rename_click(ui, ListClick::of(&response), &response) {
                    self.sample_rename.start(child.clone(), name.clone());
                } else if response.clicked() {
                    self.browser_selection.sample = Some(child.clone());
                    if is_expanded {
                        expanded.remove(child.as_path());
                    } else {
                        expanded.insert(child.clone());
                    }
                }
                response.context_menu(|ui| {
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.sample_rename.start(child.clone(), name.clone());
                        ui.close_menu();
                    }
                });
                response
            });
            // Keyboard Up/Down pulls the new selection into view — only if
            // it isn't already (`None`): recentering on every step moved the
            // whole list under the cursor each keypress.
            if is_selected && scroll_to_selection {
                row.inner.scroll_to_me(None);
            }
            if is_expanded {
                self.draw_sample_tree_node(
                    ui,
                    child,
                    depth + 1,
                    expanded,
                    order,
                    scroll_to_selection,
                );
            }
        }
        for wav in &wavs {
            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let hover = format!(
                "{name}\n\nClick: select and preview. Enter: add an instrument track with this sample. Drag onto a track: load into its sampler. {hint} or right-click: rename.",
                hint = rename_hint()
            );
            self.draw_sample_file_row(ui, wav, order, indent, &name, &hover, scroll_to_selection);
        }
    }

    /// One sample-file row, shared by the tree (bare filename, indented)
    /// and search mode (path relative to the root, flat).
    #[allow(clippy::too_many_arguments)]
    fn draw_sample_file_row(
        &mut self,
        ui: &mut egui::Ui,
        wav: &Path,
        order: &mut Vec<PathBuf>,
        indent: f32,
        display: &str,
        hover_text: &str,
        scroll_to_selection: bool,
    ) {
        order.push(wav.to_path_buf());
        ui.horizontal(|ui| {
            ui.add_space(indent);
            if self.sample_rename.target().map(PathBuf::as_path) == Some(wav) {
                let event = self.sample_rename.show(ui, |ui, edit| {
                    ui.add_sized([ui.available_width(), 20.0], edit)
                });
                if let RenameEvent::Confirmed(desired) = event {
                    match self.rename_sample_file(wav, &desired) {
                        Ok(()) => {
                            self.sample_rename.finish();
                            self.sample_dir_cache.clear();
                            self.preview_decoder.clear();
                        }
                        Err(e) => self.status_message = Some(e),
                    }
                }
                return;
            }

            let name = wav
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let label = format!("{} {display}", icons::SAMPLE);
            let is_selected = self.browser_selection.sample.as_deref() == Some(wav);
            let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                truncating_label(ui, &label, egui::Sense::click_and_drag())
                    .on_hover_text(hover_text)
            });
            if is_selected {
                // Keyboard Up/Down pulls the new selection into view, only
                // if it isn't already; see `draw_sample_tree_node`.
                if scroll_to_selection {
                    response.scroll_to_me(None);
                }
            }
            if response.drag_started() {
                self.dragging = Some(DragPayload::Wav(wav.to_path_buf()));
                self.stop_sample_preview();
            }
            let click = list_click(ui, egui::Id::new(("sample_row", wav)), &response);
            if rename_click(ui, click, &response) {
                self.sample_rename.start(wav.to_path_buf(), name.clone());
            } else if click.is_single() {
                self.browser_selection.sample = Some(wav.to_path_buf());
                self.preview_sample(wav);
            }
            response.context_menu(|ui| {
                // not a pill: menu entry
                if ui.button("Rename").clicked() {
                    self.sample_rename.start(wav.to_path_buf(), name.clone());
                    ui.close_menu();
                }
            });
        });
    }

    /// F2 / Ctrl+R in the active Browser: renames the current tab's
    /// selected row (the highlighted one a click or Up/Down moved to) in
    /// place. Samples: the file or folder on disk. Clips: the MIDI or
    /// automation clip. The plugin tabs have nothing to rename. Returns
    /// whether a rename opened.
    pub(crate) fn rename_browser_selection(&mut self) -> bool {
        match self.left_tab {
            LeftTab::Samples => {
                let Some(path) = self.browser_selection.sample.clone() else {
                    return false;
                };
                // A search lists files only; a folder's field wouldn't show.
                if path.is_dir() && search_active(self.browser_filters.get(self.left_tab)) {
                    return false;
                }
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                self.sample_rename.start(path, name);
                true
            }
            LeftTab::Clips => {
                if let Some(id) = self.browser_selection.midi_clip {
                    let Some(clip) = self.midi_library.iter().find(|c| c.id == id) else {
                        return false;
                    };
                    self.midi_rename.start(id, clip.name.clone());
                    true
                } else if let Some(id) = self.browser_selection.automation_clip {
                    let Some(clip) = self.automation_library.iter().find(|c| c.id == id) else {
                        return false;
                    };
                    self.automation_rename.start(id, clip.name.clone());
                    true
                } else {
                    false
                }
            }
            LeftTab::Instruments | LeftTab::Effects | LeftTab::Web => false,
        }
    }

    /// The inline field renaming library `i`'s display name, in place of
    /// its heading.
    fn draw_sample_library_rename(&mut self, ui: &mut egui::Ui, i: usize) {
        let event = self.sample_library_rename.show(ui, |ui, edit| {
            ui.add_sized([ui.available_width(), 20.0], edit)
        });
        if let RenameEvent::Confirmed(desired) = event {
            let desired = desired.trim();
            if crate::is_reasonable_name(desired) {
                self.sample_libraries[i].name = desired.to_string();
                self.persist_sample_libraries();
            }
            self.sample_library_rename.finish();
        }
    }

    /// Persists `sample_libraries` after every add/rename/remove.
    /// Best-effort: a failure is a status message.
    pub(crate) fn persist_sample_libraries(&mut self) {
        let entries: Vec<settings::SampleLibraryEntry> = self
            .sample_libraries
            .iter()
            .map(|l| settings::SampleLibraryEntry {
                name: l.name.clone(),
                path: l.root.clone(),
            })
            .collect();
        if let Err(e) = settings::save_sample_libraries(&entries) {
            self.status_message = Some(format!("Failed to save sample library settings: {e}"));
        }
    }

    /// After entering a folder, what the selection should land on: its
    /// first subfolder, else its first matching plugin (refreshing the
    /// cache now). `None` if empty.
    fn first_item_in_current_plugin_dir(
        &mut self,
        want_instruments: bool,
    ) -> Option<NavItem<AnyPluginInfo>> {
        let (dirs, _) = self.plugin_browser.plugin_entries();
        if let Some(dir) = dirs.into_iter().next() {
            return Some(NavItem::Dir(dir));
        }
        let current_dir = self.plugin_browser.current_dir.clone();
        if self.plugin_browser_cache.0 != current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (current_dir, plugins);
        }
        self.plugin_browser_cache
            .1
            .iter()
            .find(|p| p.is_instrument() == want_instruments)
            .cloned()
            .map(NavItem::Item)
    }

    /// The Insts (`instruments`) or Effects tab: the "Native" and
    /// "Discovered" lists, "Browse for more", and keyboard navigation
    /// across all three. Returns the plugin a double-click or Enter
    /// activated (the selection is then cleared, so the Enter doesn't
    /// stay pending and re-add on the next press); adding it is the
    /// caller's.
    fn draw_plugin_tab(&mut self, ui: &mut egui::Ui, instruments: bool) -> Option<AnyPluginInfo> {
        let mut selection = std::mem::take(if instruments {
            &mut self.browser_selection.instrument
        } else {
            &mut self.browser_selection.effect
        });
        let mut order: Vec<NavItem<AnyPluginInfo>> = Vec::new();
        let mut select: Option<AnyPluginInfo> = None;
        let mut select_dir: Option<PathBuf> = None;
        let mut activate: Option<AnyPluginInfo> = None;
        let selected_item = match &selection {
            Some(NavItem::Item(p)) => Some(p.clone()),
            _ => None,
        };
        let selected_dir = match &selection {
            Some(NavItem::Dir(d)) => Some(d.clone()),
            _ => None,
        };

        // "Native": every bundled "Slim <Name>" plugin ahead of the
        // alphabetical "Discovered" list (`is_native`).
        let (listed, hidden) = self
            .web_catalog
            .prefs
            .partition_hidden(&self.available_plugins);
        let (native, discovered): (Vec<AnyPluginInfo>, Vec<AnyPluginInfo>) = listed
            .iter()
            .filter(|p| p.is_instrument() == instruments)
            .cloned()
            .partition(is_native);
        let hidden: Vec<AnyPluginInfo> = hidden
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| p.is_instrument() == instruments)
            .collect();
        let mut row_actions = PluginRowActions::default();
        let in_use = self.plugin_paths_in_use();
        let mut env = PluginRowEnv {
            catalog: &self.web_catalog,
            actions: &mut row_actions,
            in_use: &in_use,
        };
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let salt = if instruments { "insts" } else { "effects" };
        // Effects group both sections by CLAP category; instruments group "Discovered" by
        // `PluginCategory` and keep the bundled "Native" ones flat. A query flattens every
        // section (a collapsed group would hide matches), as the Samples tab does.
        let prefs = &self.web_catalog.prefs;
        let instrument_group_of = |p: &AnyPluginInfo| prefs.category_of(p).index();
        let grouping = if instruments {
            Grouping {
                labels: &PluginCategory::LABELS,
                group_of: &instrument_group_of,
            }
        } else {
            Grouping {
                labels: crate::clap_host::CATEGORY_GROUPS,
                group_of: &effect_group_of,
            }
        };
        let sections = [
            PluginSection {
                title: "Native",
                plugins: &native,
                grouped: !instruments,
            },
            PluginSection {
                title: "Discovered",
                plugins: &discovered,
                grouped: true,
            },
        ];
        let mut cx = PluginListCtx {
            selected: selected_item.as_ref(),
            active: self.browser_active,
            dragging: &mut self.dragging,
            order: &mut order,
            select: &mut select,
            activate: &mut activate,
            env: &mut env,
        };
        let hidden = HiddenRows {
            plugins: &hidden,
            unloadable: &self.unloadable_plugins,
        };
        if !search_active(&filter) && !(native.is_empty() && discovered.is_empty()) {
            draw_grouped_plugin_sections(ui, salt, &sections, &grouping, &hidden, &mut cx);
        } else {
            let [native_section, discovered_section] = &sections;
            draw_plugin_list_section(
                ui,
                &format!("{salt}_native_scroll"),
                native_section,
                &filter,
                |_ui| {},
                &mut cx,
            );
            draw_plugin_list_section(
                ui,
                &format!("{salt}_discovered_scroll"),
                discovered_section,
                &filter,
                |ui| {
                    ui.label(egui::RichText::new("Discovered").weak());
                    if !filter.is_empty() {
                        ui.weak("No matches.");
                    } else if instruments {
                        ui.weak("No instrument plugins found.");
                    } else {
                        ui.weak("No effect plugins found.");
                        ui.weak("Scanned $LADSPA_PATH/$CLAP_PATH, or /usr/lib/ladspa, /usr/lib/clap and friends.");
                    }
                },
                &mut cx,
            );
            if !hidden.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(format!("{salt}_hidden_scroll"))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        draw_hidden_section(ui, salt, &hidden, &filter, &mut cx)
                    });
            }
        }

        // Browse for more is the Effects tab's: the Instruments tab lists what is installed.
        let browse = !instruments;
        if browse {
            ui.separator();
            ui.label(egui::RichText::new("Browse for more").weak());
            self.draw_plugin_browser(
                ui,
                instruments,
                selected_item.as_ref(),
                selected_dir.as_deref(),
                &mut order,
                &mut select,
                &mut select_dir,
                &mut activate,
                &mut row_actions,
            );
        }
        if let Some((key, hide)) = row_actions.hide.take() {
            if let Err(e) = self.web_catalog.prefs.set_hidden(&key, hide) {
                self.status_message = Some(format!("Could not save the plugin visibility: {e}"));
            }
        }
        if let Some((key, category)) = row_actions.category.take() {
            if let Err(e) = self.web_catalog.prefs.set_category(&key, category) {
                self.status_message = Some(format!("Could not save the plugin category: {e}"));
            }
        }
        if let Some(catalog_id) = row_actions.uninstall.take() {
            self.web_uninstall(&catalog_id);
        }
        if let Some(plugin) = select {
            selection = Some(NavItem::Item(plugin));
        }
        if let Some(dir) = select_dir {
            selection = Some(NavItem::Dir(dir));
        }

        let (enter_pressed, _moved) =
            handle_list_navigation(ui.ctx(), &order, &mut selection, self.browser_active);
        let (left_pressed, right_pressed) = if self.browser_active && browse {
            ui.ctx().input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                )
            })
        } else {
            (false, false)
        };
        match selection.clone() {
            Some(NavItem::Dir(dir)) if browse && (enter_pressed || right_pressed) => {
                self.plugin_browser.current_dir = dir;
                // Land on the entered folder's first row.
                selection = self.first_item_in_current_plugin_dir(instruments);
            }
            Some(NavItem::Item(plugin)) if enter_pressed => activate = Some(plugin),
            _ => {}
        }
        if left_pressed {
            // Step back out onto the folder just left.
            let previous_dir = self.plugin_browser.current_dir.clone();
            if let Some(parent) = previous_dir.parent() {
                self.plugin_browser.current_dir = parent.to_path_buf();
                selection = Some(NavItem::Dir(previous_dir));
            }
        }
        if activate.is_some() {
            selection = None;
        }
        *(if instruments {
            &mut self.browser_selection.instrument
        } else {
            &mut self.browser_selection.effect
        }) = selection;
        activate
    }

    /// The "browse anywhere on disk" section shared by the Insts and
    /// Effects tabs, filtered by `want_instruments`. Rows go onto `order`;
    /// a click writes `select`, a double-click `activate`, for the caller.
    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_browser(
        &mut self,
        ui: &mut egui::Ui,
        want_instruments: bool,
        selected: Option<&AnyPluginInfo>,
        selected_dir: Option<&Path>,
        order: &mut Vec<NavItem<AnyPluginInfo>>,
        select: &mut Option<AnyPluginInfo>,
        select_dir: &mut Option<PathBuf>,
        activate: &mut Option<AnyPluginInfo>,
        row_actions: &mut PluginRowActions,
    ) {
        let in_use = self.plugin_paths_in_use();
        dir_up_header(ui, &mut self.plugin_browser.current_dir);

        if self.plugin_browser_cache.0 != self.plugin_browser.current_dir {
            let (_, files) = self.plugin_browser.plugin_entries();
            let plugins = files.iter().flat_map(|f| any_plugins_in_file(f)).collect();
            self.plugin_browser_cache = (self.plugin_browser.current_dir.clone(), plugins);
        }
        let (dirs, _) = self.plugin_browser.plugin_entries();
        let matching: Vec<AnyPluginInfo> = self
            .plugin_browser_cache
            .1
            .iter()
            .filter(|p| p.is_instrument() == want_instruments)
            .cloned()
            .collect();
        let matching: Vec<AnyPluginInfo> =
            filter_and_rank(&matching, self.browser_filters.get(self.left_tab), |p| {
                p.name()
            })
            .into_iter()
            .cloned()
            .collect();

        let scroll_salt = if want_instruments {
            "plugin_browse_scroll_insts"
        } else {
            "plugin_browse_scroll_effects"
        };
        egui::ScrollArea::vertical()
            .id_salt(scroll_salt)
            // See the sibling comment on the Insts/Effects list's own
            // `ScrollArea` for why this matters.
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(NavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("{} {name}", icons::FOLDER);
                    let is_selected = selected_dir == Some(dir.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click()).on_hover_text(name)
                    });
                    if response.clicked() {
                        self.plugin_browser.current_dir = dir.clone();
                        *select_dir = Some(dir.clone());
                    }
                }
                if matching.is_empty() && dirs.is_empty() {
                    ui.weak("Nothing here.");
                }
                let mut env = PluginRowEnv {
                    catalog: &self.web_catalog,
                    actions: row_actions,
                    in_use: &in_use,
                };
                for plugin in matching {
                    order.push(NavItem::Item(plugin.clone()));
                    let is_selected = selected == Some(&plugin);
                    let response = plugin_row_ui(
                        ui,
                        &plugin,
                        is_selected,
                        self.browser_active,
                        &mut self.dragging,
                        &mut env,
                    );
                    match list_click(ui, egui::Id::new(("plugin_folder_row", &plugin)), &response) {
                        ListClick::Double => *activate = Some(plugin),
                        ListClick::Single => *select = Some(plugin),
                        ListClick::None => {}
                    }
                }
            });
    }

    /// The Clips tab's on-disk `.mid` browser; clicking a file imports it
    /// into the library and opens its piano roll. Rows go onto `order`.
    fn draw_midi_file_browser(
        &mut self,
        ui: &mut egui::Ui,
        selected: Option<&Path>,
        order: &mut Vec<ClipsNavItem>,
        select: &mut Option<PathBuf>,
    ) {
        dir_up_header(ui, &mut self.midi_browser.current_dir);

        let (dirs, files) = self.midi_browser.midi_entries();
        let files: Vec<PathBuf> =
            filter_and_rank(&files, self.browser_filters.get(self.left_tab), |p| {
                p.file_name().and_then(|s| s.to_str()).unwrap_or("")
            })
            .into_iter()
            .cloned()
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("midi_browse_scroll")
            // See the sibling comment on the Insts/Effects list's own
            // `ScrollArea` for why this matters.
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for dir in &dirs {
                    order.push(ClipsNavItem::Dir(dir.clone()));
                    let name = dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("{} {name}", icons::FOLDER);
                    let is_selected = selected == Some(dir.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click()).on_hover_text(name)
                    });
                    if response.clicked() {
                        self.midi_browser.current_dir = dir.clone();
                        *select = Some(dir.clone());
                    }
                }
                if dirs.is_empty() && files.is_empty() {
                    ui.weak("Nothing here.");
                }
                for file in &files {
                    order.push(ClipsNavItem::File(file.clone()));
                    let name = file
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    let label = format!("{} {name}", icons::MIDI_FILE);
                    let is_selected = selected == Some(file.as_path());
                    let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                        truncating_label(ui, label, egui::Sense::click_and_drag()).on_hover_text(
                            "Click to import into the MIDI library and open its piano roll. \
                             Drag onto an Instrument or Group lane: import it and place it there.",
                        )
                    });
                    if response.drag_started() {
                        self.dragging = Some(DragPayload::MidiFile(file.clone()));
                    }
                    if response.clicked() {
                        *select = Some(file.clone());
                        if let Err(e) = self.import_midi_file(file) {
                            self.status_message = Some(e);
                        }
                    }
                }
            });
    }

    /// The Browser: Samples/Insts/Effects/Clips tabs.
    pub(crate) fn draw_file_browser(&mut self, ctx: &egui::Context) {
        let side_panel_frame =
            egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::same(8.0));

        let browser_panel_response = egui::SidePanel::left("file_browser")
            .resizable(true)
            .default_width(200.0)
            .width_range(BROWSER_MIN_WIDTH..=400.0)
            .frame(side_panel_frame)
            .show(ctx, |ui| {
                let tabs = [
                    LeftTab::Samples,
                    LeftTab::Instruments,
                    LeftTab::Effects,
                    LeftTab::Clips,
                    LeftTab::Web,
                ];
                let selected = tabs.iter().position(|t| *t == self.left_tab).unwrap_or(0);
                let (_, strip) = browser_heading_and_tabs(ui, selected);
                strip.responses[0].clone().context_menu(|ui| {
                    // not a pill: menu entry
                    if ui.button(SAMPLE_LIBRARIES_MENU_ENTRY).clicked() {
                        self.open_sample_libraries_managing();
                        ui.close_menu();
                    }
                });
                if let Some(i) = strip.clicked {
                    self.left_tab = tabs[i];
                }
                // Its own filter box per tab (`BrowserFilters`), focused the
                // instant a tab is switched.
                let tab_just_switched = self.left_tab != self.left_tab_prev;
                self.left_tab_prev = self.left_tab;
                // The Samples tab's Project rows sit above its filter box:
                // the filter is for the libraries browser below, not this
                // short list.
                if self.left_tab == LeftTab::Samples {
                    self.draw_project_samples(ui);
                }
                let active_filter = self.browser_filters.get_mut(self.left_tab);
                let filter_was_empty = active_filter.is_empty();
                let (filter_response, _) = browser_filter_box(ui, active_filter);
                if tab_just_switched {
                    filter_response.request_focus();
                }
                // A leading Space in an empty filter box is dropped and falls
                // through to the global Play/Stop; only the very first keystroke.
                if filter_was_empty && self.browser_filters.get(self.left_tab) == " " {
                    self.browser_filters.get_mut(self.left_tab).clear();
                    self.toggle_playback();
                }

                match self.left_tab {
                    LeftTab::Samples => self.draw_samples_tab(ui),

                    LeftTab::Instruments => self.draw_instruments_tab(ui),

                    LeftTab::Effects => self.draw_effects_tab(ui),

                    LeftTab::Clips => self.draw_clips_tab(ui),

                    LeftTab::Web => super::web_tab::draw_web_tab(ui, self),
                }
            });

        // A click in the Browser unloads the clip cursor (see
        // `loaded_clip`); a drag past the click threshold isn't a click.
        if browser_panel_response.response.contains_pointer()
            && ctx.input(|i| i.pointer.any_click())
        {
            self.loaded_clip = None;
        }

        // A click inside the Browser activates it, elsewhere deactivates
        // it; read one frame behind, which is never visible for the bug
        // this fixes.
        if ctx.input(|i| i.pointer.any_click()) {
            self.browser_active = browser_panel_response.response.contains_pointer();
        }
    }

    /// The Samples tab below its Project section and filter box (both drawn by
    /// `draw_file_browser`): every configured library as a collapsible tree (a plain
    /// heading while searching), keyboard navigation with previews, and the
    /// "Add sample libraries" button.
    fn draw_samples_tab(&mut self, ui: &mut egui::Ui) {
        // Consumed one frame after `handle_list_navigation` set
        // it; see `BrowserSelection::scroll_to_selection`.
        let scroll_to_selection = std::mem::take(&mut self.browser_selection.scroll_to_selection);
        self.sample_dir_cache.refresh(ui.input(|i| i.time));
        // Always visible: the one way besides the tab's right-click
        // menu to open the add flow.
        egui::TopBottomPanel::bottom("sample_libraries_add_button")
            .frame(egui::Frame::none())
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    // So the focus outline isn't clipped.
                    ui.add_space(1.0);
                    if crate::ui::widgets::pill_button(ui, SAMPLE_LIBRARIES_BUTTON).clicked() {
                        self.open_sample_libraries_adding();
                    }
                });
                ui.add_space(4.0);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show_inside(ui, |ui| {
                if self.sample_libraries.is_empty() && self.online().recipes.is_empty() {
                    // An empty Samples tab shows only the button.
                    return;
                }

                if let Some(dir) = self.project_dir.clone() {
                    ui.add(egui::Label::new(dir.display().to_string()).truncate())
                        .on_hover_text(dir.display().to_string());
                    let clean_up = ui.button(format!("{} Clean Up Unused WAVs", icons::BROOM_SLOT));
                    // The broom goes over the em space the label starts with.
                    let em = ui.text_style_height(&egui::TextStyle::Button);
                    let slot = egui::Rect::from_min_size(
                        egui::pos2(
                            clean_up.rect.left() + ui.spacing().button_padding.x,
                            clean_up.rect.center().y - em / 2.0,
                        ),
                        egui::vec2(em, em),
                    );
                    let ink = ui.style().interact(&clean_up).fg_stroke.color;
                    icons::paint_broom(ui.painter(), slot, icons::line_art_stroke(em, ink));
                    if clean_up
                        .on_hover_text("Deletes samples/ files no track references anymore")
                        .clicked()
                    {
                        let removed = self.cleanup_unused_samples();
                        self.sample_dir_cache.clear();
                        self.preview_decoder.clear();
                        self.status_message =
                            Some(format!("Removed {removed} unused sample file(s)."));
                    }
                    ui.separator();
                }

                let mut order: Vec<PathBuf> = Vec::new();
                // The one scrollbar for every library. Not animated: a
                // keyboard step should land instantly, not slide.
                // `auto_shrink([false, true])`: see the sibling
                // comment on the Insts/Effects list's own
                // `ScrollArea` for why this matters.
                // While a query is active, each library's
                // `CollapsingHeader` is skipped, not forced open: its
                // body never runs while collapsed, so a collapsed
                // library would drop out of the results, and forcing
                // it open would overwrite its remembered state. Skipped,
                // that state is untouched and back once the query
                // clears (sub-folders work the same way, see
                // `draw_sample_library_body`).
                let searching = search_active(self.browser_filters.get(self.left_tab));
                egui::ScrollArea::vertical()
                    .id_salt("sample_libraries_scroll")
                    .animated(false)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        self.draw_online_libraries_section(ui, &mut order, scroll_to_selection);
                        for i in 0..self.sample_libraries.len() {
                            let name = self.sample_libraries[i].name.clone();
                            let root = self.sample_libraries[i].root.clone();
                            let header_id = ui.make_persistent_id(("sample_library", i));
                            let header = if self.sample_library_rename.is(&root) {
                                self.draw_sample_library_rename(ui, i);
                                // The body stays as it was, open or not.
                                let open = searching
                                    || egui::collapsing_header::CollapsingState::load(
                                        ui.ctx(),
                                        header_id,
                                    )
                                    .is_none_or(|s| s.is_open());
                                if open {
                                    ui.indent(header_id, |ui| {
                                        self.draw_sample_library_body(
                                            ui,
                                            i,
                                            &mut order,
                                            scroll_to_selection,
                                        );
                                    });
                                }
                                None
                            } else if searching {
                                let header = ui.add(
                                    egui::Label::new(egui::RichText::new(&name).strong())
                                        .sense(egui::Sense::click()),
                                );
                                self.draw_sample_library_body(
                                    ui,
                                    i,
                                    &mut order,
                                    scroll_to_selection,
                                );
                                Some(header)
                            } else {
                                let shown = egui::CollapsingHeader::new(&name)
                                    .id_salt(("sample_library", i))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        self.draw_sample_library_body(
                                            ui,
                                            i,
                                            &mut order,
                                            scroll_to_selection,
                                        );
                                    });
                                Some(shown.header_response)
                            };
                            // A library's name is its display name, as in
                            // the Manage dialog; the folder keeps its own.
                            if let Some(header) = header {
                                let header = header.on_hover_text(format!(
                                    "{}\n\n{} or right-click: rename this library.",
                                    root.display(),
                                    rename_hint()
                                ));
                                header.context_menu(|ui| {
                                    // not a pill: menu entry
                                    if ui.button("Rename").clicked() {
                                        self.sample_library_rename
                                            .start(root.clone(), name.clone());
                                        ui.close_menu();
                                    }
                                });
                                if rename_click(ui, ListClick::of(&header), &header) {
                                    self.sample_library_rename.start(root.clone(), name.clone());
                                }
                            }
                        }
                    });

                // Up/Down walk the flattened order across every
                // library, previewing each sample; Enter/Right expands
                // a folder, Left collapses. Space deliberately does not
                // preview: it's the transport's Play/Stop.
                let had_selection = self.browser_selection.sample.clone();
                let (enter_pressed, moved) = handle_list_navigation(
                    ui.ctx(),
                    &order,
                    &mut self.browser_selection.sample,
                    self.browser_active,
                );
                if moved {
                    self.browser_selection.scroll_to_selection = true;
                }
                // Gated on `browser_active` like `handle_list_navigation`.
                let (left_pressed, right_pressed) = if self.browser_active {
                    ui.ctx().input(|i| {
                        (
                            i.key_pressed(egui::Key::ArrowLeft),
                            i.key_pressed(egui::Key::ArrowRight),
                        )
                    })
                } else {
                    (false, false)
                };
                if let Some(path) = self.browser_selection.sample.clone() {
                    if path.is_dir() {
                        if enter_pressed || right_pressed {
                            self.expand_sample_dir(&path);
                        }
                    } else if enter_pressed {
                        self.add_instrument_track_with_sample(&path);
                        // Otherwise the Enter stays pending and would
                        // re-add on the next press.
                        self.browser_selection.sample = None;
                    } else if self.browser_selection.sample != had_selection {
                        self.preview_sample(&path);
                    }
                    if left_pressed {
                        self.collapse_sample_dir(&path);
                    }
                }
                // Keep the rows around the cursor decoded, and stop a
                // streamed preview the cursor has left; cheap when
                // nothing moved (see `PreviewDecoder::set_window`).
                if let Some(sample_rate) = self.audio.as_ref().map(|a| a.sample_rate) {
                    let window = crate::sample_preview::neighbour_window(
                        &order,
                        self.browser_selection.sample.as_deref(),
                        |p| !self.sample_dir_cache.is_folder_row(p),
                    );
                    self.preview_decoder.set_window(window, sample_rate);
                }
            });
    }

    /// The Insts tab: `draw_plugin_tab` for instruments; activating one adds
    /// a track with it.
    fn draw_instruments_tab(&mut self, ui: &mut egui::Ui) {
        // Instruments only (Bus/Sample quick-adds live in the
        // track menus). A click selects; double-click or Enter adds
        // a track. Up/Down walk "Discovered" + "Browse for more".
        if let Some(plugin) = self.draw_plugin_tab(ui, true) {
            if plugin.is_instrument() {
                self.add_track_with_plugin(&plugin.source(), plugin.name());
            }
        }
    }

    /// The Effects tab: `draw_plugin_tab` for effects; activating one adds it
    /// to the current chain.
    fn draw_effects_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(plugin) = self.draw_plugin_tab(ui, false) {
            self.add_effect_to_current_chain(&plugin);
        }
    }

    /// The Clips tab: the MIDI and Automation libraries, then MIDI's "Browse
    /// for more", with one keyboard pass over all of them. The project's
    /// sample clips live on the Samples tab, next to the files they came from.
    fn draw_clips_tab(&mut self, ui: &mut egui::Ui) {
        // Grouped: MIDI (configured Schrittmacher clips too, marked with the ▦
        // glyph), Generators (the templates), Automation, then "Browse for more"
        // (MIDI only).
        ui.strong("MIDI");

        // No "+ New MIDI" here: MIDI is created in the context of
        // a track.
        let filter = self.browser_filters.get(self.left_tab).to_string();
        let mut library_entries: Vec<(u64, String)> = self
            .midi_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        library_entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
        let library_empty = library_entries.is_empty();
        let sorted_ids: Vec<u64> =
            filter_and_rank(&library_entries, &filter, |(_, name)| name.as_str())
                .into_iter()
                .map(|(id, _)| *id)
                .collect();

        if library_empty {
            ui.weak("No MIDI clips yet.");
        } else if sorted_ids.is_empty() {
            ui.weak("No matches.");
        }

        let mut rows = MidiRowActions::default();
        // The flattened keyboard-nav order for the whole tab.
        let mut order: Vec<ClipsNavItem> = Vec::new();

        // `auto_shrink([false, true])`: see the sibling
        // comment on the Insts/Effects list's own
        // `ScrollArea` for why this matters.
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for midi_id in sorted_ids {
                    order.push(ClipsNavItem::Midi(midi_id));
                    self.draw_midi_clip_row(ui, midi_id, &mut rows);
                }
            });

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Generators");
        // A template is never filtered out: it is the only way to make a first clip.
        for kind in GeneratorTemplate::ALL {
            order.push(ClipsNavItem::GeneratorTemplate(kind));
            self.draw_generator_template_row(ui, kind);
        }

        if let Some(id) = rows.open {
            self.open_midi_clip_piano_roll(id, None);
        }
        if let Some(id) = rows.clone {
            self.clone_midi_clip(id);
        }
        if let Some(id) = rows.delete {
            self.delete_midi_clip(id);
        }

        ui.add_space(8.0);
        ui.separator();
        ui.strong("Automation");

        // No "+ New" here either; created from a track's lane.
        let mut automation_entries: Vec<(u64, String)> = self
            .automation_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        automation_entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
        let automation_empty = automation_entries.is_empty();
        let sorted_automation_ids: Vec<u64> = filter_and_rank(
            &automation_entries,
            self.browser_filters.get(self.left_tab),
            |(_, name)| name.as_str(),
        )
        .into_iter()
        .map(|(id, _)| *id)
        .collect();

        if automation_empty {
            ui.weak("No automation clips yet.");
        } else if sorted_automation_ids.is_empty() {
            ui.weak("No matches.");
        }

        let mut open_automation_id: Option<u64> = None;
        let mut delete_automation_id: Option<u64> = None;
        // A "Change color" pick on a sample or automation
        // clip, applied once the rows are drawn.
        let mut color_pick: Option<(ClipRef, ColorPick)> = None;

        for clip_id in sorted_automation_ids {
            order.push(ClipsNavItem::Automation(clip_id));
            let Some(name) = self
                .automation_library
                .iter()
                .find(|c| c.id == clip_id)
                .map(|c| c.name.clone())
            else {
                continue;
            };

            if self.automation_rename.is(&clip_id) {
                let event = self.automation_rename.show(ui, |ui, edit| {
                    ui.add_sized([ui.available_width(), 20.0], edit)
                });
                if let RenameEvent::Confirmed(desired) = event {
                    match self.rename_automation_clip(clip_id, &desired) {
                        Ok(()) => self.automation_rename.finish(),
                        Err(()) => {
                            self.status_message = Some("That name (and every auto-numbered variant of it) is already taken — pick something else.".to_string())
                        }
                    }
                }
                continue;
            }

            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                // An Automation clip keeps its own name-derived
                // color (its placed instances are drawn in it too),
                // unlike a MIDI clip, which takes its track's.
                let dot_color = self
                    .automation_library
                    .iter()
                    .find(|c| c.id == clip_id)
                    .map(ClipColor::color)
                    .unwrap_or_else(|| name_color::color_for_name(&name));
                // A generated clip's dot is the ▦ glyph, as a generated MIDI clip's.
                if self.automation_clip_is_generated(clip_id) {
                    generated_glyph_in_slot(ui, dot_rect, dot_color);
                } else {
                    ui.painter().rect_filled(dot_rect, 2.0, dot_color);
                }

                let is_selected = self.browser_selection.automation_clip == Some(clip_id);
                let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, &name, egui::Sense::click_and_drag())
                        .on_hover_text(format!("Click: select. Double-click, Enter or a second click: open its curve editor. Drag onto an Automation track: place an instance. Right-click: change color, rename, delete. {}: rename.", rename_hint()))
                });

                if response.drag_started() {
                    self.dragging = Some(DragPayload::AutomationFromLibrary(clip_id));
                }
                let click = list_click(ui, egui::Id::new(("automation_clip_row", clip_id)), &response);
                if rename_click(ui, click, &response) {
                    self.automation_rename.start(clip_id, name.clone());
                } else if click.is_double() || (click.is_single() && is_selected) {
                    // A second click on the selected row opens it too.
                    open_automation_id = Some(clip_id);
                } else if click.is_single() {
                    self.browser_selection.automation_clip = Some(clip_id);
                    self.browser_selection.midi_clip = None;
                    self.browser_selection.midi_browse = None;
                    self.browser_selection.generator_template = None;
                }
                let color_menu = clip_color_menu(&self.clip_libraries(), ClipRef::Automation(clip_id));
                response.context_menu(|ui| {
                    if let Some(menu) = color_menu {
                        if let Some(pick) = change_color_menu(ui, menu) {
                            color_pick = Some((ClipRef::Automation(clip_id), pick));
                        }
                        ui.separator();
                    }
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        self.automation_rename.start(clip_id, name.clone());
                        ui.close_menu();
                    }
                    // not a pill: menu entry
                    if ui.button("Delete").clicked() {
                        delete_automation_id = Some(clip_id);
                        ui.close_menu();
                    }
                });

            });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.label(egui::RichText::new("Browse for more").weak());
        let mut browse_select: Option<PathBuf> = None;
        let browse_selected = self.browser_selection.midi_browse.clone();
        self.draw_midi_file_browser(
            ui,
            browse_selected.as_deref(),
            &mut order,
            &mut browse_select,
        );
        if browse_select.is_some() {
            self.browser_selection.midi_browse = browse_select;
            self.browser_selection.midi_clip = None;
            self.browser_selection.automation_clip = None;
            self.browser_selection.generator_template = None;
        }

        // One combined key pass over the whole flattened order.
        let mut combined: Option<ClipsNavItem> = self
            .browser_selection
            .midi_clip
            .map(ClipsNavItem::Midi)
            .or(self
                .browser_selection
                .generator_template
                .map(ClipsNavItem::GeneratorTemplate))
            .or_else(|| {
                self.browser_selection.midi_browse.clone().map(|p| {
                    if p.is_dir() {
                        ClipsNavItem::Dir(p)
                    } else {
                        ClipsNavItem::File(p)
                    }
                })
            })
            .or_else(|| {
                self.browser_selection
                    .automation_clip
                    .map(ClipsNavItem::Automation)
            });
        let (enter_pressed, _moved) =
            handle_list_navigation(ui.ctx(), &order, &mut combined, self.browser_active);
        let (left_pressed, right_pressed) = if self.browser_active {
            ui.ctx().input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                )
            })
        } else {
            (false, false)
        };
        match combined {
            Some(ClipsNavItem::Midi(id)) => {
                self.browser_selection.midi_clip = Some(id);
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    self.open_midi_clip_piano_roll(id, None);
                    // Otherwise the Enter stays pending.
                    self.browser_selection.midi_clip = None;
                }
            }
            Some(ClipsNavItem::Dir(dir)) => {
                self.browser_selection.midi_browse = Some(dir.clone());
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed || right_pressed {
                    self.midi_browser.current_dir = dir;
                    // Land on the entered folder's first row.
                    let (dirs, files) = self.midi_browser.midi_entries();
                    self.browser_selection.midi_browse =
                        dirs.into_iter().next().or_else(|| files.into_iter().next());
                }
            }
            Some(ClipsNavItem::File(file)) => {
                self.browser_selection.midi_browse = Some(file.clone());
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    if let Err(e) = self.import_midi_file(&file) {
                        self.status_message = Some(e);
                    }
                    // Otherwise the Enter stays pending.
                    self.browser_selection.midi_browse = None;
                }
            }
            Some(ClipsNavItem::Automation(id)) => {
                self.browser_selection.automation_clip = Some(id);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.generator_template = None;
                if enter_pressed {
                    open_automation_id = Some(id);
                    // Otherwise the Enter stays pending.
                    self.browser_selection.automation_clip = None;
                    self.browser_selection.generator_template = None;
                }
            }
            Some(ClipsNavItem::GeneratorTemplate(kind)) => {
                self.browser_selection.generator_template = Some(kind);
                self.browser_selection.midi_clip = None;
                self.browser_selection.midi_browse = None;
                self.browser_selection.automation_clip = None;
                if enter_pressed {
                    self.status_message = Some(TEMPLATE_HINT.to_string());
                }
            }
            None => {}
        }
        if left_pressed {
            // The only folder here is MIDI's "Browse for more":
            // step back out and land on the folder just left.
            let previous_dir = self.midi_browser.current_dir.clone();
            if let Some(parent) = previous_dir.parent() {
                self.midi_browser.current_dir = parent.to_path_buf();
                self.browser_selection.midi_browse = Some(previous_dir);
                self.browser_selection.midi_clip = None;
                self.browser_selection.automation_clip = None;
                self.browser_selection.generator_template = None;
            }
        }

        if let Some(id) = open_automation_id {
            self.open_editor(crate::editor_window::EditorWindow::Automation(id));
        }
        if let Some(id) = delete_automation_id {
            self.delete_automation_clip(id);
        }
    }

    /// The Samples tab's "Project" section, above the filter box: every
    /// sample clip in the project's library, in its own colour, unfiltered
    /// (the filter is for the libraries below). The one place a sample
    /// clip's own menu lives (a right-click on a placement removes that
    /// placement), so "Change color" and "Rename" act on the library clip
    /// and every placement follows. Dragging a row places it like a
    /// library file. Scrolls past a fixed height so a big project can't
    /// push the libraries off the pane.
    fn draw_project_samples(&mut self, ui: &mut egui::Ui) {
        ui.strong("Project");
        let mut color_pick: Option<(ClipRef, ColorPick)> = None;
        if self.sample_library.is_empty() {
            ui.weak("no project samples yet");
        } else {
            egui::ScrollArea::vertical()
                .id_salt("project_samples")
                .max_height(PROJECT_SAMPLES_MAX_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| self.draw_sample_clip_rows(ui, &mut color_pick));
        }
        if let Some((clip, pick)) = color_pick {
            self.set_clip_color(clip, pick.as_override());
        }
        ui.add_space(4.0);
    }

    /// The rows of `draw_project_samples`.
    fn draw_sample_clip_rows(
        &mut self,
        ui: &mut egui::Ui,
        color_pick: &mut Option<(ClipRef, ColorPick)>,
    ) {
        let mut entries: Vec<(u64, String)> = self
            .sample_library
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect();
        entries.sort_by(|(_, a), (_, b)| crate::natural_order::natural_cmp(a, b));
        for (sample_id, _) in entries {
            let Some(clip) = self.sample_library.iter().find(|c| c.id == sample_id) else {
                continue;
            };
            let (name, path, dot_color) = (clip.name.clone(), clip.path.clone(), clip.color());
            let clip_ref = ClipRef::Sample(sample_id);
            let color_menu = clip_color_menu(&self.clip_libraries(), clip_ref);
            ui.horizontal(|ui| {
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().rect_filled(dot_rect, 2.0, dot_color);
                // Selected and previewed on a click, as a library file is.
                let is_selected = self.browser_selection.sample.as_deref() == Some(path.as_path());
                let response = selectable_row(ui, is_selected, self.browser_active, |ui| {
                    truncating_label(ui, &name, egui::Sense::click_and_drag()).on_hover_text(
                        format!(
                            "Click: select and preview. Drag onto a track: place it. \
                             Right-click: change color, rename. {}: rename.",
                            rename_hint()
                        ),
                    )
                });
                if response.drag_started() {
                    self.dragging = Some(DragPayload::Wav(path.clone()));
                    self.stop_sample_preview();
                }
                response.context_menu(|ui| {
                    if let Some(menu) = color_menu {
                        if let Some(pick) = change_color_menu(ui, menu) {
                            *color_pick = Some((clip_ref, pick));
                        }
                        ui.separator();
                    }
                    // not a pill: menu entry
                    if ui.button("Rename").clicked() {
                        // The same floating dialog as a placement's rename,
                        // above this row.
                        self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
                        ui.close_menu();
                    }
                });
                let click = list_click(
                    ui,
                    egui::Id::new(("project_sample_row", sample_id)),
                    &response,
                );
                if rename_click(ui, click, &response) {
                    self.start_clip_rename(clip_ref, name.clone(), Some(response.rect));
                } else if click.is_single() {
                    self.browser_selection.sample = Some(path.clone());
                    self.preview_sample(&path);
                }
            });
        }
    }

    /// The shared libraries dialog for the sample libraries, if open.
    pub(crate) fn draw_sample_library_manager_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.sample_library_manager else {
            return;
        };
        let rows: Vec<(String, PathBuf)> = self
            .sample_libraries
            .iter()
            .map(|l| (l.name.clone(), l.root.clone()))
            .collect();
        let (edits, close) = super::library_dialog::show_window(
            ctx,
            "sample_library_manager",
            "Sample Libraries",
            "sample",
            dialog,
            &rows,
        );
        self.apply_sample_library_edits(edits);
        if close {
            self.sample_library_manager = None;
        }
    }

    /// Applies the dialog's edits to `sample_libraries` and persists them.
    pub(crate) fn apply_sample_library_edits(
        &mut self,
        edits: Vec<super::library_dialog::LibraryEdit>,
    ) {
        use super::library_dialog::LibraryEdit;
        if edits.is_empty() {
            return;
        }
        for edit in edits {
            match edit {
                LibraryEdit::Add { name, path } => {
                    self.sample_libraries.push(SampleLibrary::new(name, path));
                }
                LibraryEdit::Rename { index, name } => {
                    if let Some(lib) = self.sample_libraries.get_mut(index) {
                        lib.name = name;
                    }
                }
                LibraryEdit::Remove(index) => {
                    if index < self.sample_libraries.len() {
                        self.sample_libraries.remove(index);
                    }
                }
            }
        }
        self.persist_sample_libraries();
    }

    /// The Samples tab's button: the libraries dialog on its Add tab.
    fn open_sample_libraries_adding(&mut self) {
        self.sample_library_manager = Some(LibraryDialog::new_adding(self.library_dialog_start()));
    }

    /// The Samples tab's right-click entry: the dialog on its Manage tab.
    fn open_sample_libraries_managing(&mut self) {
        self.sample_library_manager =
            Some(LibraryDialog::new_managing(self.library_dialog_start()));
    }

    /// Where the libraries dialog's Add tab starts browsing.
    fn library_dialog_start(&self) -> PathBuf {
        self.project_dir
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}

#[cfg(test)]
mod truncating_label_tests {
    use super::*;

    /// Every `Order::Tooltip` layer currently open, after letting real
    /// tooltip timing (`Style::interaction.tooltip_delay`, 0.5s by
    /// default) actually elapse -- driven with an explicit, advancing
    /// `RawInput::time` rather than a real sleep, so this stays fast and
    /// deterministic. A first frame lays the widget out (rect not yet
    /// known before that); a second frame moves the pointer onto it
    /// (`time_since_last_movement` resets to 0, too soon to show
    /// anything yet); a third, one second later with no further pointer
    /// event, is where a real tooltip actually appears.
    /// A fixed-size, narrow child `Ui` (`ui.set_max_width` alone doesn't
    /// actually constrain a fresh `CentralPanel`'s own wrap width here —
    /// confirmed empirically, not assumed: it kept laying the label out
    /// at ~300px) so `.truncate()` is guaranteed to actually elide the
    /// long test string.
    fn add_in_30px_child(
        ui: &mut egui::Ui,
        add_widget: &impl Fn(&mut egui::Ui) -> egui::Response,
    ) -> egui::Response {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(30.0, 20.0),
        )));
        add_widget(&mut child)
    }

    fn open_tooltip_layer_count(add_widget: impl Fn(&mut egui::Ui) -> egui::Response) -> usize {
        let ctx = crate::fonts::context();
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx.run(
            egui::RawInput {
                time: Some(0.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = add_in_30px_child(ui, &add_widget).rect;
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                time: Some(0.0),
                events: vec![egui::Event::PointerMoved(rect.center())],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    add_in_30px_child(ui, &add_widget);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                time: Some(1.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    add_in_30px_child(ui, &add_widget);
                });
            },
        );
        ctx.memory(|m| {
            m.layer_ids()
                .filter(|l| l.order == egui::Order::Tooltip)
                .count()
        })
    }

    /// Regression test for a real, reported bug: hovering a Browser-pane
    /// sample name showed two stacked tooltip boxes instead of one.
    /// Root cause (confirmed by reading the vendored `egui::Label::ui`
    /// source, not guessed): `egui::Label`'s own `Widget::ui` silently
    /// adds its own `on_hover_text` whenever the layout actually elides
    /// text, so a caller's *own* `.on_hover_text(...)` on a truncated
    /// label stacks a second, separate tooltip `Area` under the first
    /// rather than replacing it. This counts real egui tooltip layers:
    /// `truncating_label` (used at every Samples/Instruments/Effects/
    /// Clips row) opens exactly one when its text elides at a 30px width.
    #[test]
    fn truncating_label_shows_one_tooltip_when_its_text_elides() {
        let long_text = "a_genuinely_long_name_that_must_elide_at_30px.wav";

        let fixed_count = open_tooltip_layer_count(|ui| {
            truncating_label(ui, long_text, egui::Sense::click_and_drag())
                .on_hover_text("richer hover text")
        });
        assert_eq!(
            fixed_count, 1,
            "truncating_label must show exactly one tooltip, even when its \
             text actually elides"
        );
    }

    /// The control for the test above: a widget of our own that hangs two
    /// tooltips on one response does count 2, so a count of 1 above means
    /// something.
    #[test]
    fn the_tooltip_counter_sees_two_stacked_tooltips() {
        let stacked = open_tooltip_layer_count(|ui| {
            ui.label("short")
                .on_hover_text("first")
                .on_hover_text("second")
        });
        assert_eq!(stacked, 2, "two on_hover_text calls stack two tooltips");
    }
}

#[cfg(test)]
mod folder_browser_pick_tests {
    use super::*;

    /// A project folder is picked like a file (click highlights,
    /// double-click opens), while a plain folder still browses in.
    #[test]
    fn a_pickable_folder_selects_on_click_and_confirms_on_double_click() {
        let root = std::env::temp_dir().join(format!("slimphonic_pick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("a_project");
        let plain = root.join("b_plain");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(project.join("project.json"), "{}").unwrap();

        let ctx = crate::fonts::context();
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| -> FolderPick {
            time += 0.05;
            let input = egui::RawInput {
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut pick = FolderPick::None;
            let mut name = String::new();
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pick = draw_folder_browser(
                        ui,
                        &root,
                        "pick_test",
                        &mut name,
                        |_| None,
                        |d| d.join("project.json").is_file(),
                        None,
                        "Open",
                        true,
                        "Cancel",
                    );
                });
            });
            pick
        };
        let button = |pressed, pos| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |frame: &mut dyn FnMut(Vec<egui::Event>) -> FolderPick, pos| {
            frame(vec![egui::Event::PointerMoved(pos), button(true, pos)]);
            frame(vec![button(false, pos)])
        };

        frame(Vec::new());
        let mut project_row = None;
        let mut saw_browse_into_plain = false;
        for y in (20..200).step_by(4) {
            let pos = egui::pos2(60.0, y as f32);
            match click(&mut frame, pos) {
                FolderPick::Select(d) if d == project => project_row = Some(pos),
                FolderPick::BrowseInto(d) if d == plain => saw_browse_into_plain = true,
                _ => {}
            }
            // Let the double-click window lapse between probes.
            for _ in 0..7 {
                frame(Vec::new());
            }
        }
        let pos = project_row.expect("clicking the project row selects it");
        assert!(saw_browse_into_plain, "a plain folder still browses in");

        // Past egui's triple-click window (0.6 s), or the probes above
        // turn the double-click below into a triple.
        for _ in 0..20 {
            frame(Vec::new());
        }
        click(&mut frame, pos);
        let second = click(&mut frame, pos);
        assert!(
            matches!(&second, FolderPick::Confirmed(d) if *d == project),
            "a double-click on the project row opens it, got {second:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod clip_context_menu_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::midi_generator::GeneratorKind;
    use crate::InstrumentKind;

    /// Every piece of text drawn this frame, with where it was drawn.
    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        texts(&output.shapes)
    }

    /// Right-clicks the Clips-tab row labelled `name`; returns every
    /// text the next frame draws (the open menu's entries among them).
    fn right_click_row(app: &mut SlimphonicApp, name: &str) -> Vec<String> {
        let ctx = crate::fonts::context();
        let drawn = frame(app, &ctx, Vec::new());
        let (_, rect) = drawn
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .clone();
        let pos = rect.center();
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, &ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
        frame(app, &ctx, vec![press(false)]);
        frame(app, &ctx, Vec::new())
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    /// The Samples tab's Project section lists the sample clips; right-clicking
    /// a sample clip (Samples tab) or automation clip (Clips tab) offers "Change color" then "Rename" (an
    /// automation clip also "Delete"), a MIDI clip (drawn in its track's
    /// colour) keeps Clone/Rename/Delete.
    #[test]
    fn library_clips_offer_change_color_in_the_browser() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Clips;
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(synth));
        app.midi_library[0].name = "Keys".into();
        let samples = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("browser_clip_menu", 44100, 4410);
        app.create_sample_instance(samples, &path, 0.0);
        app.sample_library[0].name = "Kick".into();
        let automation = app.add_automation_track();
        let clip_id = app.create_automation_clip(4.0);
        app.create_automation_instance(automation, clip_id, 0.0);
        app.automation_library[0].name = "Sweep".into();

        for (tab, name) in [(LeftTab::Samples, "Kick"), (LeftTab::Clips, "Sweep")] {
            app.left_tab = tab;
            let shown = right_click_row(&mut app, name);
            let at = |entry: &str| shown.iter().position(|t| t == entry);
            let (color, rename) = (at("Change color"), at("Rename"));
            assert!(color.is_some(), "{name}: {shown:?}");
            assert!(color < rename, "{name}: Change color comes first");
        }
        app.left_tab = LeftTab::Clips;
        let shown = right_click_row(&mut app, "Sweep");
        assert!(shown.iter().any(|t| t == "Delete"), "{shown:?}");
        let shown = right_click_row(&mut app, "Keys");
        assert!(!shown.iter().any(|t| t == "Change color"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Clone"), "{shown:?}");
        assert!(app.midi_library.iter().any(|c| c.id == midi_id));
        let _ = std::fs::remove_file(path);
    }

    /// A click on a Project sample selects it, as a click on a library file
    /// does (and previews it, which needs an audio device).
    #[test]
    fn a_click_on_a_project_sample_selects_it() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Samples;
        let samples = app.add_track(InstrumentKind::Sample);
        let path = temp_wav("browser_project_click", 44100, 4410);
        app.create_sample_instance(samples, &path, 0.0);
        app.sample_library[0].name = "Kick".into();
        let ctx = crate::fonts::context();
        let drawn = frame(&mut app, &ctx, Vec::new());
        let pos = drawn
            .iter()
            .find(|(t, _)| t == "Kick")
            .expect("listed")
            .1
            .center();
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(pos), press(true)],
        );
        frame(&mut app, &ctx, vec![press(false)]);
        assert_eq!(
            app.browser_selection.sample.as_deref(),
            Some(path.as_path())
        );
        let _ = std::fs::remove_file(path);
    }

    fn app_with_a_generator_clip() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Clips;
        let id = app.create_generator_clip(GeneratorKind::Schrittmacher, app.generator_init());
        assert_eq!(app.midi_library[0].id, id);
        app
    }

    const SCHRITTMACHER_TEMPLATE: &str = "Schrittmacher (for MIDI)";
    const LFO_TEMPLATE: &str = "LFO-macher (for automation)";

    #[test]
    fn the_clips_tab_draws_midi_then_generators_then_automation() {
        let mut app = app_with_a_generator_clip();
        let ctx = crate::fonts::context();
        let drawn = frame(&mut app, &ctx, Vec::new());
        let y_of = |label: &str| {
            drawn
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("{label} is drawn: {drawn:?}"))
                .1
                .top()
        };
        let (midi, generators, automation) = (y_of("MIDI"), y_of("Generators"), y_of("Automation"));
        assert!(midi < generators && generators < automation);
        // Both templates sit under the one heading.
        let (schritt, lfo) = (y_of(SCHRITTMACHER_TEMPLATE), y_of(LFO_TEMPLATE));
        assert!(generators < schritt && schritt < lfo && lfo < automation);
        // A configured Schrittmacher is a MIDI clip: it lists under MIDI, once.
        let clip = y_of("Schrittmacher 1");
        assert!(midi < clip && clip < generators);
        assert_eq!(
            drawn.iter().filter(|(t, _)| t == "Schrittmacher 1").count(),
            1
        );
        assert!(!drawn.iter().any(|(t, _)| t == "MIDI generators"));
    }

    #[test]
    fn the_filter_finds_a_generator_clip_and_keeps_the_templates() {
        let mut app = app_with_a_generator_clip();
        let ctx = crate::fonts::context();
        app.browser_filters.get_mut(LeftTab::Clips).push_str("zzz");
        let drawn = frame(&mut app, &ctx, Vec::new());
        for template in [SCHRITTMACHER_TEMPLATE, LFO_TEMPLATE] {
            assert!(drawn.iter().any(|(t, _)| t == template), "{drawn:?}");
        }
        assert!(
            !drawn.iter().any(|(t, _)| t.ends_with("Schrittmacher 1")),
            "{drawn:?}"
        );
        app.browser_filters.get_mut(LeftTab::Clips).clear();
        app.browser_filters
            .get_mut(LeftTab::Clips)
            .push_str("schritt");
        let drawn = frame(&mut app, &ctx, Vec::new());
        assert!(
            drawn.iter().any(|(t, _)| t.ends_with("Schrittmacher 1")),
            "{drawn:?}"
        );
        assert!(
            drawn.iter().any(|(t, _)| t == SCHRITTMACHER_TEMPLATE),
            "{drawn:?}"
        );
    }

    #[test]
    fn a_template_row_has_no_rename_or_delete_and_a_generator_clip_has_both() {
        let mut app = app_with_a_generator_clip();
        let shown = right_click_row(&mut app, SCHRITTMACHER_TEMPLATE);
        for entry in ["Rename", "Delete", "Clone"] {
            assert!(!shown.iter().any(|t| t == entry), "{entry}: {shown:?}");
        }
        let shown = right_click_row(&mut app, "Schrittmacher 1");
        for entry in ["Rename", "Delete", "Clone"] {
            assert!(shown.iter().any(|t| t == entry), "{entry}: {shown:?}");
        }
    }

    #[test]
    fn dragging_a_template_starts_a_new_generator_drag() {
        let mut app = app_with_a_generator_clip();
        let ctx = crate::fonts::context();
        let drawn = frame(&mut app, &ctx, Vec::new());
        let rect = drawn
            .iter()
            .find(|(t, _)| t == SCHRITTMACHER_TEMPLATE)
            .unwrap()
            .1;
        let start = rect.center();
        let press = |pressed| egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(start), press(true)],
        );
        for step in 1..=4 {
            let pos = start + egui::vec2(20.0 * step as f32, 0.0);
            frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        assert!(matches!(
            app.dragging,
            Some(DragPayload::NewGenerator(GeneratorKind::Schrittmacher))
        ));
    }

    #[test]
    fn dragging_the_lfo_template_starts_a_new_lfo_macher_drag() {
        let mut app = app_with_a_generator_clip();
        let ctx = crate::fonts::context();
        let drawn = frame(&mut app, &ctx, Vec::new());
        let start = drawn
            .iter()
            .find(|(t, _)| t == LFO_TEMPLATE)
            .unwrap()
            .1
            .center();
        let press = |pressed| egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(start), press(true)],
        );
        for step in 1..=4 {
            let pos = start + egui::vec2(20.0 * step as f32, 0.0);
            frame(&mut app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        }
        assert!(matches!(app.dragging, Some(DragPayload::NewLfoMacher)));
    }

    #[test]
    fn a_generated_automation_clip_lists_under_automation_with_the_glyph() {
        let mut app = app_with_a_generator_clip();
        let id = app.create_generated_automation_clip(Default::default());
        let name = app
            .automation_library
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .name
            .clone();
        let ctx = crate::fonts::context();
        let drawn = frame(&mut app, &ctx, Vec::new());
        let y_of = |label: &str| drawn.iter().find(|(t, _)| t == label).unwrap().1.top();
        assert!(y_of("Automation") < y_of(&name), "listed under Automation");
        // The drop and double-click texts are the plain automation row's.
        let shown = right_click_row(&mut app, &name);
        assert!(shown.iter().any(|t| t == "Delete"), "{shown:?}");
    }

    #[test]
    fn a_clips_color_menu_reflects_its_pick() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let automation = app.add_automation_track();
        let clip_id = app.create_automation_clip(4.0);
        app.create_automation_instance(automation, clip_id, 0.0);
        let clip = ClipRef::Automation(clip_id);
        let menu = clip_color_menu(&app.clip_libraries(), clip).unwrap();
        assert!(!menu.overridden);
        assert_eq!(menu.reset_label, RESET_TO_NAME_COLOR);
        let pick = name_color::swatch_color(1, 6);
        app.set_clip_color(clip, Some(pick));
        let menu = clip_color_menu(&app.clip_libraries(), clip).unwrap();
        assert_eq!((menu.current, menu.overridden), (pick, true));
        assert_eq!(app.automation_library[0].color(), pick);
    }
}

/// The Insts and Effects tabs share `draw_plugin_tab`; these drive it
/// through the real Browser.
/// The Effects tab lists "Discovered" plugins under category groups, and
/// flat while a query is typed; the Instruments tab is always flat.
#[cfg(test)]
mod effects_grouping_tests {
    use super::search_skips_collapsing_header_tests::{frame, lists};
    use super::*;

    fn surge_pair() -> [AnyPluginInfo; 2] {
        [
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::vst3_host::Vst3PluginInfo {
                so_path: "/usr/lib/vst3/Surge XT.vst3".into(),
                class_id: [
                    0xab, 0xcd, 0xef, 0x01, 0x91, 0x82, 0xfa, 0xeb, 0x56, 0x6d, 0x62, 0x41, 0x53,
                    0x67, 0x58, 0x54,
                ],
                name: "Surge XT".into(),
                is_instrument: true,
                sub_categories: String::new(),
                replaces: Vec::new(),
            })),
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
                plugin_id: "org.surge-synth-team.surge-xt".into(),
                name: "Surge XT".into(),
                features: vec!["instrument".into()],
                ..Default::default()
            })),
        ]
    }

    #[test]
    fn a_plugin_installed_in_both_formats_is_listed_once_but_kept_in_the_scan() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Instruments;
        app.available_plugins = surge_pair().to_vec();
        let texts = frame(&mut app, &ctx, Vec::new());
        let rows = texts
            .iter()
            .filter(|(t, _)| t.ends_with("Surge XT"))
            .count();
        assert_eq!(rows, 1, "{texts:?}");
        assert_eq!(app.available_plugins.len(), 2);
        // Without its CLAP sibling the VST3 shows.
        app.available_plugins.truncate(1);
        let texts = frame(&mut app, &ctx, Vec::new());
        assert_eq!(
            texts
                .iter()
                .filter(|(t, _)| t.ends_with("Surge XT"))
                .count(),
            1
        );
    }

    fn y_of(texts: &[(String, egui::Rect)], needle: &str) -> f32 {
        texts
            .iter()
            .find(|(t, _)| t.contains(needle))
            .unwrap_or_else(|| panic!("{needle} is not drawn: {texts:?}"))
            .1
            .min
            .y
    }

    #[test]
    fn bundled_effects_sit_under_their_group_and_a_query_flattens_them() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Effects;
        // Only the bundled plugins, so the Native section is the whole list.
        app.available_plugins
            .retain(|p| is_native(p) && !p.is_instrument());
        let texts = frame(&mut app, &ctx, Vec::new());
        let header_y = |label: &str| {
            texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("no {label} header: {texts:?}"))
                .1
                .min
                .y
        };
        // (group, its bundled effects), in the order the groups are listed.
        let expected: [(&str, &[&str]); 6] = [
            ("Reverb", &["Slim Reverb"]),
            ("Delay", &["Slim Delay"]),
            ("EQ and filters", &["Slim Parametric EQ"]),
            (
                "Dynamics",
                &[
                    "Slim Compressor",
                    "Slim Gate",
                    "Slim Limiter",
                    "Slim Wummsgeber",
                ],
            ),
            ("Distortion", &["Slim Saturation"]),
            ("Utility and mixing", &["Slim Recorder"]),
        ];
        for (i, (group, names)) in expected.iter().enumerate() {
            let top = header_y(group);
            let bottom = expected.get(i + 1).map_or(f32::MAX, |(g, _)| header_y(g));
            for name in *names {
                let y = y_of(&texts, name);
                assert!(
                    top < y && y < bottom,
                    "{name} is not under {group}: {texts:?}"
                );
            }
        }

        app.browser_filters
            .get_mut(LeftTab::Effects)
            .push_str("slim");
        let texts = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&texts, "Slim Reverb") && lists(&texts, "Slim Gate"));
        assert!(!lists(&texts, "Dynamics"), "flat under a query: {texts:?}");
    }

    #[test]
    fn groups_follow_the_listed_order_and_unnamed_categories_are_other() {
        let clap = |name: &str, features: &[&str]| {
            AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
                name: name.into(),
                features: features.iter().map(|f| f.to_string()).collect(),
                ..Default::default()
            }))
        };
        let effects = Grouping {
            labels: crate::clap_host::CATEGORY_GROUPS,
            group_of: &effect_group_of,
        };
        let groups = plugins_by_group(
            &[
                clap("plain", &["audio-effect"]),
                clap("verb", &["audio-effect", "reverb"]),
                clap("squash", &["audio-effect", "limiter"]),
                clap("another", &["audio-effect", "compressor"]),
            ],
            &effects,
        );
        let shape: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(g, ps)| (*g, ps.iter().map(|p| p.name()).collect()))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("Reverb", vec!["verb"]),
                ("Dynamics", vec!["squash", "another"]),
                ("Other", vec!["plain"]),
            ]
        );
    }

    #[test]
    fn the_instruments_tab_never_shows_an_effect_group() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Instruments;
        let texts = frame(&mut app, &ctx, Vec::new());
        // "Other" is a label both tabs have.
        for group in crate::clap_host::CATEGORY_GROUPS
            .iter()
            .filter(|g| **g != "Other")
        {
            assert!(!texts.iter().any(|(t, _)| t == group), "{group}: {texts:?}");
        }
    }
}

#[cfg(test)]
mod instrument_grouping_tests;

#[cfg(test)]
mod plugin_tab_tests {
    use super::*;

    fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let mut all = vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))];
        all.extend(events);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events: all,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.draw_file_browser(ctx));
    }

    fn enter() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn native(app: &SlimphonicApp, name: &str) -> Option<AnyPluginInfo> {
        app.available_plugins
            .iter()
            .find(|p| p.name() == name)
            .cloned()
    }

    #[test]
    fn a_plugin_link_opens_only_as_http_or_https() {
        let ctx = crate::fonts::context();
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "xdg-open", ""] {
            assert!(open_url(&ctx, bad).is_err(), "{bad}");
        }
        assert!(open_url(&ctx, "https://example.org/manual").is_ok());
    }

    #[test]
    fn enter_on_a_selected_instrument_adds_a_track_and_clears_the_selection() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        let Some(synth) = native(&app, "Slim Triadic Synth") else {
            eprintln!("skipping: Slim Triadic Synth not scanned");
            return;
        };
        app.left_tab = LeftTab::Instruments;
        frame(&mut app, &ctx, Vec::new()); // the pointer makes the Browser active
        assert!(app.browser_active);
        let before = app.tracks.len();
        app.browser_selection.instrument = Some(NavItem::Item(synth));
        frame(&mut app, &ctx, vec![enter()]);
        assert_eq!(app.tracks.len(), before + 1);
        assert!(app.browser_selection.instrument.is_none());
    }

    #[test]
    fn the_effects_tab_keeps_its_own_selection_and_moves_it_with_the_arrows() {
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Effects;
        frame(&mut app, &ctx, Vec::new());
        let down = egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![down]);
        match &app.browser_selection.effect {
            Some(NavItem::Item(p)) => assert!(!p.is_instrument(), "{} is an instrument", p.name()),
            Some(NavItem::Dir(_)) => {}
            None => panic!("ArrowDown selects the first row"),
        }
        assert!(
            app.browser_selection.instrument.is_none(),
            "the Insts tab is untouched"
        );
    }
}

/// The scheme's rename gesture for hover texts ("Shift+click, F2 or Ctrl+R").
fn rename_hint() -> String {
    crate::controls::current().describe(crate::controls::Intention::Rename)
}

/// One rename rule in the Browser: the scheme's rename click (Shift+click by
/// default), F2 and Ctrl/Cmd+R rename; folders rename on disk with every
/// reference.
#[cfg(test)]
mod rename_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    /// A library `Lib` at a fresh temp dir holding `Drums/Sub/kick.wav`
    /// (a real WAV) and `Drums/snare.wav`, placed on a Samples track.
    struct Fixture {
        root: PathBuf,
        drums: PathBuf,
        kick: PathBuf,
    }

    fn fixture(app: &mut SlimphonicApp, name: &str) -> Fixture {
        let root =
            std::env::temp_dir().join(format!("slimphonic_rename_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let drums = root.join("Drums");
        std::fs::create_dir_all(drums.join("Sub")).unwrap();
        let kick = drums.join("Sub").join("kick.wav");
        let wav = temp_wav(&format!("rename_{name}"), 44100, 441);
        std::fs::copy(&wav, &kick).unwrap();
        std::fs::copy(&wav, drums.join("snare.wav")).unwrap();
        let _ = std::fs::remove_file(wav);
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
        let idx = app.add_track(InstrumentKind::Sample);
        app.create_sample_instance(idx, &kick, 0.0).unwrap();
        assert_eq!(app.sample_library[0].path, kick);
        Fixture { root, drums, kick }
    }

    /// Every piece of text drawn this frame, with where it was drawn.
    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// One Browser frame `dt` seconds after the last, through the main
    /// window's rename shortcut as `update` runs it.
    fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        dt: f64,
        modifiers: egui::Modifiers,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput {
            // Tall enough that the fixture's library rows sit in the Samples list's visible
            // part below the Project and Online libraries sections.
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 1000.0),
            )),
            time: Some(ctx.input(|i| i.time) + dt),
            modifiers,
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            app.handle_rename_shortcut(ctx);
            app.draw_file_browser(ctx);
        });
        texts(&output.shapes)
    }

    /// Where the row whose text ends with `label` was drawn last frame.
    fn row_center(drawn: &[(String, egui::Rect)], label: &str) -> egui::Pos2 {
        drawn
            .iter()
            .find(|(text, _)| text.ends_with(label))
            .unwrap_or_else(|| panic!("{label} is listed: {drawn:?}"))
            .1
            .center()
    }

    fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        }
    }

    /// Presses the row labelled `label`, holds it `hold` seconds and
    /// releases it, with `modifiers` held.
    fn press_row(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        label: &str,
        hold: f64,
        modifiers: egui::Modifiers,
    ) {
        let drawn = frame(app, ctx, 0.0, modifiers, Vec::new());
        let pos = row_center(&drawn, label);
        frame(
            app,
            ctx,
            1.0,
            modifiers,
            vec![egui::Event::PointerMoved(pos)],
        );
        frame(
            app,
            ctx,
            0.05,
            modifiers,
            vec![button(pos, true, modifiers)],
        );
        let steps = (hold / 0.1).ceil() as usize;
        for _ in 0..steps {
            frame(app, ctx, 0.1, modifiers, Vec::new());
        }
        frame(
            app,
            ctx,
            0.05,
            modifiers,
            vec![button(pos, false, modifiers)],
        );
        frame(app, ctx, 0.05, modifiers, Vec::new());
    }

    fn key_events(key: egui::Key, modifiers: egui::Modifiers) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }]
    }

    const RENAME_KEYS: [(egui::Key, egui::Modifiers); 2] = [
        (egui::Key::F2, egui::Modifiers::NONE),
        (egui::Key::R, egui::Modifiers::COMMAND),
    ];

    fn none() -> egui::Modifiers {
        egui::Modifiers::NONE
    }

    fn shift() -> egui::Modifiers {
        egui::Modifiers::SHIFT
    }

    #[test]
    fn renaming_a_sample_folder_moves_every_reference_under_it() {
        crate::settings::with_temp_config_home(|| {
            let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
            let f = fixture(&mut app, "folder_refs");
            let sub = f.drums.join("Sub");
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            app.sample_libraries[0].expanded.insert(sub.clone());
            app.browser_selection.sample = Some(f.kick.clone());

            let perc = app.rename_sample_folder(&f.drums, " Perc ").unwrap();
            assert_eq!(perc, f.root.join("Perc"));
            assert!(perc.is_dir() && !f.drums.exists());
            let moved_kick = perc.join("Sub").join("kick.wav");
            assert!(moved_kick.is_file());
            assert_eq!(app.sample_library[0].path, moved_kick, "the clip follows");
            assert_eq!(app.browser_selection.sample, Some(moved_kick));
            let expanded = &app.sample_libraries[0].expanded;
            assert!(expanded.contains(&perc) && expanded.contains(&perc.join("Sub")));

            // Refused, nothing touched: a taken name, an unusable one, a
            // library root.
            std::fs::create_dir(f.root.join("Taken")).unwrap();
            let err = app.rename_sample_folder(&perc, "Taken").unwrap_err();
            assert!(err.contains("already exists"), "{err}");
            for bad in ["", "a/b", ".."] {
                assert!(app.rename_sample_folder(&perc, bad).is_err(), "{bad:?}");
            }
            assert!(app.rename_sample_folder(&f.root, "Other").is_err());
            assert!(perc.is_dir() && f.root.is_dir());
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// F2 and Ctrl+R rename the active Browser's selected row: a sample
    /// file and a folder (on disk, references updated), a MIDI clip and
    /// an automation clip. A plugin tab has nothing to rename.
    #[test]
    fn the_rename_shortcut_renames_the_browsers_selected_row() {
        crate::settings::with_temp_config_home(|| {
            for (n, (key, mods)) in RENAME_KEYS.into_iter().enumerate() {
                let ctx = crate::fonts::context();
                let mut app = SlimphonicApp::new(ctx.clone(), None, None);
                let f = fixture(&mut app, &format!("shortcut_{n}"));
                app.left_tab = LeftTab::Samples;
                app.browser_active = true;
                frame(&mut app, &ctx, 0.1, none(), Vec::new());

                // A sample file, on disk.
                let snare = f.drums.join("snare.wav");
                app.browser_selection.sample = Some(snare.clone());
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.sample_rename.is(&snare), "{key:?}: the file");
                app.sample_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

                // A folder, on disk, with what's under it.
                app.browser_selection.sample = Some(f.drums.clone());
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.sample_rename.is(&f.drums), "{key:?}: the folder");
                *app.sample_rename.buffer_mut() = "Perc".into();
                frame(
                    &mut app,
                    &ctx,
                    0.1,
                    none(),
                    key_events(egui::Key::Enter, none()),
                );
                assert!(app.sample_rename.target().is_none(), "{key:?}: committed");
                let moved_kick = f.root.join("Perc").join("Sub").join("kick.wav");
                assert!(moved_kick.is_file(), "{key:?}: renamed on disk");
                assert_eq!(app.sample_library[0].path, moved_kick);

                // A MIDI clip, then an automation clip.
                app.left_tab = LeftTab::Clips;
                let midi = app.create_kept_midi_clip(None);
                app.browser_selection.midi_clip = Some(midi);
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.midi_rename.is(&midi), "{key:?}: the MIDI clip");
                app.midi_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
                let automation = app.create_automation_clip(4.0);
                app.browser_selection.midi_clip = None;
                app.browser_selection.automation_clip = Some(automation);
                frame(&mut app, &ctx, 0.1, mods, key_events(key, mods));
                assert!(app.automation_rename.is(&automation), "{key:?}");
                app.automation_rename.finish();
                frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field

                app.left_tab = LeftTab::Instruments;
                assert!(!app.rename_browser_selection());
                let _ = std::fs::remove_dir_all(&f.root);
            }
        });
    }

    /// Ctrl is the selection modifier; on a Browser row it's a plain click:
    /// it selects and never renames.
    #[test]
    fn a_ctrl_click_on_a_browser_row_selects_without_renaming() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "ctrl");
            app.left_tab = LeftTab::Samples;
            let shift = egui::Modifiers::COMMAND;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            press_row(&mut app, &ctx, "snare.wav", 0.0, shift);
            let snare = f.drums.join("snare.wav");
            assert_eq!(app.browser_selection.sample, Some(snare));
            assert!(app.sample_rename.target().is_none());

            app.left_tab = LeftTab::Clips;
            let midi = app.create_kept_midi_clip(None);
            // Not the default "MIDI", which the group heading also reads.
            let name = "Keys".to_string();
            app.midi_library
                .iter_mut()
                .find(|c| c.id == midi)
                .unwrap()
                .name = name.clone();
            press_row(&mut app, &ctx, &name, 0.0, shift);
            assert_eq!(app.browser_selection.midi_clip, Some(midi));
            assert!(app.midi_rename.target().is_none());

            let automation = app.create_automation_clip(4.0);
            app.automation_library
                .iter_mut()
                .find(|c| c.id == automation)
                .unwrap()
                .name = "Sweep".into();
            press_row(&mut app, &ctx, "Sweep", 0.0, shift);
            assert_eq!(app.browser_selection.automation_clip, Some(automation));
            assert!(app.automation_rename.target().is_none());
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// Two quick presses of the row labelled `label`, one frame apart.
    fn double_click_row(app: &mut SlimphonicApp, ctx: &egui::Context, label: &str) {
        let drawn = frame(app, ctx, 0.0, none(), Vec::new());
        let pos = row_center(&drawn, label);
        frame(app, ctx, 1.0, none(), vec![egui::Event::PointerMoved(pos)]);
        for _ in 0..2 {
            frame(app, ctx, 0.05, none(), vec![button(pos, true, none())]);
            frame(app, ctx, 0.05, none(), vec![button(pos, false, none())]);
        }
        frame(app, ctx, 0.05, none(), Vec::new());
    }

    #[test]
    fn a_double_click_on_a_sample_row_selects_it_and_adds_no_track() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "dbl_no_add");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            let before = app.tracks.len();
            double_click_row(&mut app, &ctx, "snare.wav");
            assert_eq!(app.tracks.len(), before);
            assert_eq!(
                app.browser_selection.sample,
                Some(f.drums.join("snare.wav"))
            );
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    #[test]
    fn enter_on_a_selected_sample_adds_a_track_with_that_sample() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "enter_adds");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());
            press_row(&mut app, &ctx, "snare.wav", 0.0, none());
            let before = app.tracks.len();
            frame(
                &mut app,
                &ctx,
                0.05,
                none(),
                key_events(egui::Key::Enter, none()),
            );
            assert_eq!(app.tracks.len(), before + 1);
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }

    /// The rename click (Shift+click by default) renames every kind of
    /// Browser row: a sample file, a folder, a library's heading (its
    /// display name), a MIDI and an automation clip, and a project sample
    /// clip (the clip popup, above its row).
    #[test]
    fn a_shift_click_renames_every_kind_of_browser_row() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            let f = fixture(&mut app, "shift_click");
            app.left_tab = LeftTab::Samples;
            app.sample_libraries[0].expanded.insert(f.drums.clone());

            press_row(&mut app, &ctx, "snare.wav", 0.0, shift());
            assert!(app.sample_rename.is(&f.drums.join("snare.wav")), "file");
            app.sample_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            press_row(&mut app, &ctx, "📁 Drums", 0.0, shift());
            assert!(app.sample_rename.is(&f.drums), "folder");
            app.sample_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            press_row(&mut app, &ctx, "Lib", 0.0, shift());
            assert!(app.sample_library_rename.is(&f.root), "library heading");
            *app.sample_library_rename.buffer_mut() = "Kits".into();
            frame(&mut app, &ctx, 0.1, none(), Vec::new());
            frame(
                &mut app,
                &ctx,
                0.1,
                none(),
                key_events(egui::Key::Enter, none()),
            );
            assert_eq!(app.sample_libraries[0].name, "Kits", "display name only");
            assert_eq!(
                app.sample_libraries[0].root, f.root,
                "the folder keeps its name"
            );

            app.left_tab = LeftTab::Clips;
            let midi = app.create_kept_midi_clip(None);
            // Not the default "MIDI", which the group heading also reads.
            let name = "Keys".to_string();
            app.midi_library
                .iter_mut()
                .find(|c| c.id == midi)
                .unwrap()
                .name = name.clone();
            press_row(&mut app, &ctx, &name, 0.0, shift());
            assert!(app.midi_rename.is(&midi), "MIDI clip");
            app.midi_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            let automation = app.create_automation_clip(4.0);
            app.automation_library
                .iter_mut()
                .find(|c| c.id == automation)
                .unwrap()
                .name = "Sweep".into();
            press_row(&mut app, &ctx, "Sweep", 0.0, shift());
            assert!(app.automation_rename.is(&automation), "automation clip");
            app.automation_rename.finish();
            frame(&mut app, &ctx, 0.1, none(), Vec::new()); // focus leaves the field
            app.left_tab = LeftTab::Samples;
            let sample_clip = app.sample_library[0].name.clone();
            press_row(&mut app, &ctx, &sample_clip, 0.0, shift());
            assert_eq!(
                app.clip_rename.target(),
                Some(&ClipRef::Sample(app.sample_library[0].id)),
                "sample clip"
            );
            assert!(app.clip_rename_anchor.is_some(), "above its row");
            let _ = std::fs::remove_dir_all(&f.root);
        });
    }
}

/// The Samples tab's Project section and its place above the filter box.
#[cfg(test)]
mod project_section_tests {
    use super::*;
    use crate::app_samples::sample_clip_instance_tests::temp_wav;
    use crate::InstrumentKind;

    fn drawn_texts(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut out = Vec::new();
        output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    fn find<'a>(texts: &'a [(String, egui::Rect)], label: &str) -> &'a egui::Rect {
        &texts
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label} is drawn: {texts:?}"))
            .1
    }

    /// `tag` keeps each test's wav files its own: the tests run in parallel
    /// and each removes its files at the end.
    fn app_with_two_samples(tag: &str) -> (SlimphonicApp, Vec<PathBuf>) {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.left_tab = LeftTab::Samples;
        let track = app.add_track(InstrumentKind::Sample);
        let paths: Vec<PathBuf> = ["kick", "snare"]
            .iter()
            .map(|n| temp_wav(&format!("project_section_{tag}_{n}"), 44100, 441))
            .collect();
        for (i, path) in paths.iter().enumerate() {
            app.create_sample_instance(track, path, i as f32).unwrap();
        }
        app.sample_library[0].name = "Kick".into();
        app.sample_library[1].name = "Snare".into();
        (app, paths)
    }

    #[test]
    fn an_empty_project_shows_its_heading_and_line_above_the_filter_within_the_min_width() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = SlimphonicApp::new(ctx.clone(), None, None);
            app.left_tab = LeftTab::Samples;
            let drawn = drawn_texts(&mut app, &ctx);
            let heading = find(&drawn, "Project");
            let empty = find(&drawn, "no project samples yet");
            let filter = find(&drawn, "Filter…");
            assert!(heading.bottom() <= empty.top() + 0.5, "heading above line");
            assert!(empty.bottom() <= filter.top(), "line above the filter box");
            let right = drawn.iter().map(|(_, r)| r.right()).fold(0.0, f32::max);
            assert!(right <= BROWSER_MIN_WIDTH, "overflow: {right}: {drawn:?}");
        });
    }

    #[test]
    fn project_rows_are_drawn_above_the_filter_box() {
        let ctx = crate::fonts::context();
        let (mut app, paths) = app_with_two_samples("project_rows_are_drawn_above_the_filter_box");
        let drawn = drawn_texts(&mut app, &ctx);
        let filter = find(&drawn, "Filter…");
        let heading = find(&drawn, "Project");
        for name in ["Kick", "Snare"] {
            let row = find(&drawn, name);
            assert!(row.top() >= heading.bottom(), "{name} under the heading");
            assert!(row.bottom() <= filter.top(), "{name} above the filter");
        }
        assert!(!drawn.iter().any(|(t, _)| t == "no project samples yet"));
        paths.iter().for_each(|p| {
            let _ = std::fs::remove_file(p);
        });
    }

    #[test]
    fn the_filter_reaches_the_libraries_and_not_the_project_rows() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let (mut app, paths) =
                app_with_two_samples("the_filter_reaches_the_libraries_and_not_the_project_rows");
            let root = std::env::temp_dir()
                .join(format!("slimphonic_project_section_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::copy(&paths[0], root.join("tom.wav")).unwrap();
            std::fs::copy(&paths[0], root.join("hat.wav")).unwrap();
            app.sample_libraries = vec![SampleLibrary::new("Lib".into(), root.clone())];
            app.sample_dir_cache = Default::default();
            app.browser_filters
                .get_mut(LeftTab::Samples)
                .push_str("tom");
            // A few frames: the directory cache fills in the background.
            let mut drawn = Vec::new();
            for _ in 0..50 {
                drawn = drawn_texts(&mut app, &ctx);
                if drawn.iter().any(|(t, _)| t.ends_with("tom.wav")) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(drawn.iter().any(|(t, _)| t == "Kick"), "{drawn:?}");
            assert!(drawn.iter().any(|(t, _)| t == "Snare"), "{drawn:?}");
            assert!(
                drawn.iter().any(|(t, _)| t.ends_with("tom.wav")),
                "{drawn:?}"
            );
            assert!(
                !drawn.iter().any(|(t, _)| t.ends_with("hat.wav")),
                "{drawn:?}"
            );
            let _ = std::fs::remove_dir_all(&root);
            paths.iter().for_each(|p| {
                let _ = std::fs::remove_file(p);
            });
        });
    }

    #[test]
    fn the_clips_tab_no_longer_has_a_samples_group() {
        let ctx = crate::fonts::context();
        let (mut app, paths) = app_with_two_samples("the_clips_tab_no_longer_has_a_samples_group");
        app.left_tab = LeftTab::Clips;
        let drawn = drawn_texts(&mut app, &ctx);
        // Below the tab strip: the tab itself is also labelled "Samples".
        let strip_bottom = find(&drawn, "Clips").bottom();
        for gone in ["Samples", "Kick", "Snare", "No samples placed yet."] {
            let in_body = drawn
                .iter()
                .any(|(t, r)| t == gone && r.top() > strip_bottom);
            assert!(!in_body, "{gone}: {drawn:?}");
        }
        find(&drawn, "MIDI");
        find(&drawn, "Automation");
        paths.iter().for_each(|p| {
            let _ = std::fs::remove_file(p);
        });
    }
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    #[test]
    fn the_tab_strip_starts_one_separator_below_the_heading() {
        let ctx = crate::fonts::context();
        let mut out = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::left("file_browser").show(ctx, |ui| {
                let (heading, strip) = browser_heading_and_tabs(ui, 0);
                out = Some((heading, strip.responses[0].rect, ui.min_rect()));
            });
        });
        let (heading, tab, used) = out.unwrap();
        assert!(
            heading.height() > 0.0 && heading.width() > 0.0,
            "no heading drawn"
        );
        // The strip starts at the Tracks pane's separator line: item spacing plus half the
        // separator below the heading.
        assert_eq!(
            tab.top() - heading.bottom(),
            3.0 + 3.0,
            "tabs start at the separator line"
        );
        assert_eq!(tab.height(), TAB_STRIP_HEIGHT);
        // Only the shared top pad sits between the pane's top and the heading.
        assert_eq!(
            heading.top() - used.top(),
            crate::ui::widgets::MAIN_PANE_HEADER_TOP_PAD
        );
    }

    #[test]
    fn the_strip_top_is_level_with_the_tracks_separator_line() {
        let ctx = crate::fonts::context();
        let (mut line_y, mut strip_top) = (0.0, 0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let margin = egui::Margin::same(8.0);
            egui::SidePanel::left("file_browser")
                .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(margin))
                .show(ctx, |ui| {
                    strip_top = browser_heading_and_tabs(ui, 0).1.responses[0].rect.top();
                });
            egui::CentralPanel::default().show(ctx, |ui| {
                line_y = super::super::widgets::main_pane_header(ui, "Tracks");
            });
        });
        assert!(
            (line_y - strip_top).abs() <= 0.5,
            "line {line_y}, strip {strip_top}"
        );
    }

    #[test]
    fn the_filter_box_has_equal_padding_above_and_below() {
        let ctx = crate::fonts::context();
        let (mut above, mut below) = (0.0, 0.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (_, strip) = browser_heading_and_tabs(ui, 0);
                let mut text = String::new();
                let (filter, sep) = browser_filter_box(ui, &mut text);
                above = filter.rect.top() - strip.responses[0].rect.bottom();
                below = sep.rect.center().y - filter.rect.bottom();
            });
        });
        assert!((above - below).abs() <= 0.5, "above {above}, below {below}");
    }
}

/// Plugin visibility tiers in the real Browser: the Hidden header, the row menu, and
/// "Browse for more" on the Effects tab only.
#[cfg(test)]
mod plugin_visibility_tests {
    use super::*;
    use crate::plugin_format::PluginFormat;
    use crate::settings::with_temp_config_home;
    use crate::web_catalog::install::Record;
    use std::sync::Arc;

    pub(super) type Texts = Vec<(String, egui::Rect)>;

    pub(super) fn clap(name: &str, id: &str, features: &[&str], path: &str) -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::clap_host::ClapPluginInfo {
            path: path.into(),
            plugin_id: id.into(),
            name: name.into(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        }))
    }

    /// A path inside a bundled plugin's directory: what makes a test plugin "Native".
    pub(super) fn bundled_path(file: &str) -> String {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/slimphonic_delay");
        dir.join(file).to_string_lossy().into_owned()
    }

    /// "Native" is where a plugin is loaded from: a third-party plugin calling itself
    /// "Slim ..." (even with a `com.slimphonic.` id) is not, a bundled binary is.
    #[test]
    fn a_plugin_named_slim_elsewhere_is_not_native() {
        let spoof = clap(
            "Slim Spoof",
            "com.slimphonic.spoof",
            &["instrument"],
            "/home/u/.clap/spoof.clap",
        );
        assert!(!is_native(&spoof));
        let bundled = clap(
            "Slim Delay",
            "com.slimphonic.delay",
            &[],
            &bundled_path("x.clap"),
        );
        assert!(is_native(&bundled));
    }

    fn cabinet() -> AnyPluginInfo {
        AnyPluginInfo::from_arc(Arc::new(crate::ladspa::LadspaPluginInfo {
            path: "/usr/lib/ladspa/caps.so".into(),
            index: 0,
            unique_id: 2601,
            label: "CabinetIII".into(),
            name: "C* CabinetIII".into(),
            maker: "Tim Goetze".into(),
            audio_in_count: 1,
            audio_out_count: 1,
            control_count: 0,
        }))
    }

    /// Four instruments (Native, Discovered, one hidden by the user, one by the Editor) and
    /// four effects likewise; "Plain Synth" carries a Web install record.
    fn app() -> SlimphonicApp {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let synth = |n: &str, id: &str, path: &str| clap(n, id, &["instrument"], path);
        let fx = |n: &str, id: &str, f: &str| clap(n, id, &["audio-effect", f], "/fx.clap");
        let (bundled_synth, bundled_fx) = (bundled_path("t.clap"), bundled_path("d.clap"));
        app.available_plugins = vec![
            synth("Slim Test Synth", "com.slimphonic.t", &bundled_synth),
            synth("Plain Synth", "org.a.plain", "/home/u/.clap/plain.clap"),
            synth("User Hid Synth", "org.a.user", "/u.clap"),
            synth("Editor Hid Synth", "org.a.editor", "/e.clap"),
            clap(
                "Slim Test Delay",
                "com.slimphonic.d",
                &["audio-effect", "delay"],
                &bundled_fx,
            ),
            fx("Plain Fx", "org.b.plain", "reverb"),
            fx("User Hid Fx", "org.b.user", "reverb"),
            cabinet(),
        ];
        let record = Record {
            catalog_id: "plain".into(),
            version: "1".into(),
            files: vec![(PluginFormat::Clap, "/home/u/.clap/plain.clap".into())],
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
        };
        app.web_catalog = crate::app_web_catalog::WebCatalog::for_tests(
            &["clap:org.a.editor", "ladspa:2601"],
            vec![record],
        );
        for id in ["org.a.user", "org.b.user"] {
            let key = crate::plugin_key::PluginKey::new(PluginFormat::Clap, id);
            app.web_catalog.prefs.set_hidden(&key, true).unwrap();
        }
        app
    }

    /// One Browser frame a second after the last, with the pointer parked in the Browser so
    /// its keys are live; every text drawn, with where.
    pub(super) fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Texts {
        fn walk(shape: &egui::Shape, out: &mut Texts) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_string(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            time: Some(ctx.input(|i| i.time) + 0.1),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut out = Vec::new();
        output.shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    pub(super) fn is_text(drawn: &str, needle: &str) -> bool {
        drawn == needle || drawn.ends_with(&format!(" {needle}"))
    }

    pub(super) fn lists(texts: &Texts, needle: &str) -> bool {
        texts.iter().any(|(t, _)| is_text(t, needle))
    }

    pub(super) fn rect_of(texts: &Texts, needle: &str) -> egui::Rect {
        texts
            .iter()
            .find(|(t, _)| is_text(t, needle))
            .unwrap_or_else(|| panic!("{needle} is not drawn: {texts:?}"))
            .1
    }

    pub(super) fn y_of(texts: &Texts, needle: &str) -> f32 {
        rect_of(texts, needle).min.y
    }

    pub(super) fn button(
        pos: egui::Pos2,
        button: egui::PointerButton,
        pressed: bool,
    ) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Clicks the text `needle` with the left button.
    pub(super) fn click_text(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
        let pos = rect_of(&frame(app, ctx, Vec::new()), needle).center();
        let p = egui::PointerButton::Primary;
        frame(
            app,
            ctx,
            vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
        );
        frame(app, ctx, vec![button(pos, p, false)]);
        frame(app, ctx, Vec::new());
    }

    /// Opens the right-click menu of the row `name`; the frame that draws it.
    pub(super) fn open_menu(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) -> Texts {
        let pos = rect_of(&frame(app, ctx, Vec::new()), name).center();
        let s = egui::PointerButton::Secondary;
        frame(
            app,
            ctx,
            vec![egui::Event::PointerMoved(pos), button(pos, s, true)],
        );
        frame(app, ctx, vec![button(pos, s, false)]);
        frame(app, ctx, Vec::new());
        frame(app, ctx, Vec::new())
    }

    /// The row menu's entries (everything it can offer, by exact text).
    fn menu_of(app: &mut SlimphonicApp, ctx: &egui::Context, name: &str) -> Vec<String> {
        let open = open_menu(app, ctx, name);
        let entries = [
            "Hide",
            "Unhide",
            "Uninstall",
            "Manual…",
            "Website…",
            "Support…",
        ];
        let shown = entries
            .iter()
            .filter(|e| open.iter().any(|(t, _)| t == *e))
            .map(|e| e.to_string())
            .collect();
        // Close it so the next row's menu starts clean.
        frame(
            app,
            ctx,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        shown
    }

    #[test]
    fn the_instruments_tab_draws_native_discovered_then_a_collapsed_hidden() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Instruments;
            let texts = frame(&mut app, &ctx, Vec::new());
            let (native, discovered, hidden) = (
                y_of(&texts, "Native"),
                y_of(&texts, "Discovered"),
                y_of(&texts, "Hidden"),
            );
            assert!(native < y_of(&texts, "Slim Test Synth"));
            assert!(native < discovered && discovered < y_of(&texts, "Plain Synth"));
            assert!(
                y_of(&texts, "Plain Synth") < hidden,
                "Hidden follows Discovered"
            );
            assert!(
                !lists(&texts, "User Hid Synth") && !lists(&texts, "Editor Hid Synth"),
                "collapsed by default: {texts:?}"
            );

            click_text(&mut app, &ctx, "Hidden");
            let open = frame(&mut app, &ctx, Vec::new());
            assert!(
                lists(&open, "User Hid Synth") && lists(&open, "Editor Hid Synth"),
                "{open:?}"
            );
            // A hidden row's hover (egui shows no tooltip to a test's pointer) says who hid it.
            let plugin = app.available_plugins[2].clone();
            let by = app.web_catalog.prefs.hidden_by(&plugin);
            assert!(plugin_row_hover(&plugin, by).ends_with("\nHidden by you."));
            let editor = app.available_plugins[3].clone();
            let by = app.web_catalog.prefs.hidden_by(&editor);
            assert!(plugin_row_hover(&editor, by).ends_with("\nHidden by the Editor."));
            assert!(!plugin_row_hover(&editor, None).contains("Hidden by"));
        });
    }

    #[test]
    fn the_effects_tab_puts_hidden_below_its_groups() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Effects;
            let texts = frame(&mut app, &ctx, Vec::new());
            let hidden = y_of(&texts, "Hidden");
            for shown in [
                "Slim Test Delay",
                "Plain Fx",
                "Native",
                "Discovered",
                "Reverb",
                "Delay",
            ] {
                assert!(
                    y_of(&texts, shown) < hidden,
                    "{shown} sits above Hidden: {texts:?}"
                );
            }
            assert!(!lists(&texts, "User Hid Fx") && !lists(&texts, "C* CabinetIII"));
            click_text(&mut app, &ctx, "Hidden");
            let open = frame(&mut app, &ctx, Vec::new());
            assert!(
                lists(&open, "User Hid Fx") && lists(&open, "C* CabinetIII"),
                "{open:?}"
            );
            assert!(y_of(&open, "User Hid Fx") > hidden && y_of(&open, "C* CabinetIII") > hidden);
        });
    }

    /// The colour every text `needle` is painted in this frame.
    fn colors_of(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) -> Vec<egui::Color32> {
        fn walk(shape: &egui::Shape, needle: &str, out: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Text(t) if is_text(t.galley.text(), needle) => {
                    out.push(t.override_text_color.unwrap_or(t.fallback_color))
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, needle, out)),
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            time: Some(ctx.input(|i| i.time) + 0.1),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw_file_browser(ctx));
        let mut out = Vec::new();
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, needle, &mut out));
        out
    }

    /// Presses on `needle`, drags it 40 pt right and lets go.
    fn drag_text(app: &mut SlimphonicApp, ctx: &egui::Context, needle: &str) {
        let at = rect_of(&frame(app, ctx, Vec::new()), needle).center();
        let p = egui::PointerButton::Primary;
        frame(app, ctx, vec![egui::Event::PointerMoved(at)]);
        frame(app, ctx, vec![button(at, p, true)]);
        for step in 1..=4 {
            let to = at + egui::vec2(10.0 * step as f32, 0.0);
            frame(app, ctx, vec![egui::Event::PointerMoved(to)]);
        }
    }

    /// A library file the scan could not load is listed under "Hidden" in both tabs, greyed,
    /// neither selectable nor draggable, its reason on hover.
    #[test]
    fn an_unloadable_file_is_listed_greyed_under_hidden_in_both_tabs() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.unloadable_plugins = vec![UnloadablePlugin::new(
                PluginFormat::Clap,
                "/home/u/.clap/Broken.clap".into(),
                "no clap_entry symbol".into(),
            )];
            for tab in [LeftTab::Instruments, LeftTab::Effects] {
                app.left_tab = tab;
                let closed = frame(&mut app, &ctx, Vec::new());
                assert!(!lists(&closed, "Broken.clap"), "collapsed: {closed:?}");
                if !lists(&closed, "User Hid Synth") && !lists(&closed, "User Hid Fx") {
                    click_text(&mut app, &ctx, "Hidden");
                }
                let open = frame(&mut app, &ctx, Vec::new());
                assert!(
                    y_of(&open, "Broken.clap") > y_of(&open, "Hidden"),
                    "{tab:?}: {open:?}"
                );
                let hidden_plugin = if tab == LeftTab::Instruments {
                    "User Hid Synth"
                } else {
                    "User Hid Fx"
                };
                assert_ne!(
                    colors_of(&mut app, &ctx, "Broken.clap"),
                    colors_of(&mut app, &ctx, hidden_plugin),
                    "{tab:?}: greyed"
                );

                click_text(&mut app, &ctx, "Broken.clap");
                assert!(
                    app.browser_selection.instrument.is_none()
                        && app.browser_selection.effect.is_none(),
                    "{tab:?}: not selectable"
                );
                drag_text(&mut app, &ctx, "Broken.clap");
                assert!(app.dragging.is_none(), "{tab:?}: not draggable");
                frame(
                    &mut app,
                    &ctx,
                    vec![button(
                        egui::pos2(0.0, 0.0),
                        egui::PointerButton::Primary,
                        false,
                    )],
                );
                // The same gesture on a hidden plugin does drag: the check above is real.
                drag_text(&mut app, &ctx, hidden_plugin);
                assert!(app.dragging.is_some(), "{tab:?}: {hidden_plugin} drags");
                app.dragging = None;
                frame(
                    &mut app,
                    &ctx,
                    vec![button(
                        egui::pos2(0.0, 0.0),
                        egui::PointerButton::Primary,
                        false,
                    )],
                );
            }
            let hover = app.unloadable_plugins[0].hover_text();
            assert!(
                hover.contains("CLAP")
                    && hover.contains("no clap_entry symbol")
                    && hover.contains("/home/u/.clap/Broken.clap"),
                "{hover}"
            );
            // A query reaches it too.
            app.browser_filters
                .get_mut(LeftTab::Effects)
                .push_str("broken");
            assert!(lists(&frame(&mut app, &ctx, Vec::new()), "Broken.clap"));
        });
    }

    #[test]
    fn a_query_lists_hidden_matches_and_leaves_the_header_collapsed_afterwards() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Instruments;
            app.browser_filters
                .get_mut(LeftTab::Instruments)
                .push_str("hid");
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                lists(&texts, "User Hid Synth") && lists(&texts, "Editor Hid Synth"),
                "{texts:?}"
            );
            assert!(!lists(&texts, "Plain Synth"));
            app.browser_filters.get_mut(LeftTab::Instruments).clear();
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                !lists(&texts, "User Hid Synth"),
                "collapsed again: {texts:?}"
            );
        });
    }

    #[test]
    fn a_record_whose_file_the_project_holds_counts_as_in_use() {
        let record = crate::settings::Record {
            catalog_id: "x".into(),
            version: "1".into(),
            files: vec![(
                crate::plugin_format::PluginFormat::Vst3,
                PathBuf::from("/home/u/.vst3/X.vst3"),
            )],
            installed_at: 0,
            data_dirs: Vec::new(),
            data_files: None,
        };
        let inside = PathBuf::from("/home/u/.vst3/X.vst3/Contents/x86_64-linux/X.so");
        assert!(record_in_use(&record, &[inside]));
        assert!(!record_in_use(
            &record,
            &[PathBuf::from("/home/u/.clap/Y.clap")]
        ));
        assert!(!record_in_use(&record, &[]));
    }

    #[test]
    fn the_row_menu_offers_hide_unhide_and_uninstall_and_no_links() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Instruments;
            assert_eq!(menu_of(&mut app, &ctx, "Slim Test Synth"), ["Hide"]);
            assert_eq!(
                menu_of(&mut app, &ctx, "Plain Synth"),
                ["Hide", "Uninstall"]
            );
            click_text(&mut app, &ctx, "Hidden");
            assert_eq!(menu_of(&mut app, &ctx, "User Hid Synth"), ["Unhide"]);
            assert_eq!(menu_of(&mut app, &ctx, "Editor Hid Synth"), ["Unhide"]);
            // The Effects tab's rows too (a CLAP descriptor's links are no longer offered).
            app.left_tab = LeftTab::Effects;
            assert_eq!(menu_of(&mut app, &ctx, "Plain Fx"), ["Hide"]);
        });
    }

    #[test]
    fn clicking_hide_and_unhide_moves_the_row_and_saves() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Instruments;
            let plain = app.available_plugins[1].clone();
            let open = open_menu(&mut app, &ctx, "Plain Synth");
            let pos = rect_of(&open, "Hide").center();
            let p = egui::PointerButton::Primary;
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
            );
            frame(&mut app, &ctx, vec![button(pos, p, false)]);
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                !lists(&texts, "Plain Synth"),
                "moved under the collapsed Hidden: {texts:?}"
            );
            assert_eq!(
                app.web_catalog.prefs.hidden_by(&plain),
                Some(crate::plugin_prefs::HiddenBy::User)
            );
            assert!(crate::settings::load_plugin_prefs()
                .hidden
                .contains(&"clap:org.a.plain".to_string()));

            // Unhide an Editor-hidden one: it joins Discovered and an override is saved.
            click_text(&mut app, &ctx, "Hidden");
            let open = open_menu(&mut app, &ctx, "Editor Hid Synth");
            let pos = rect_of(&open, "Unhide").center();
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(pos), button(pos, p, true)],
            );
            frame(&mut app, &ctx, vec![button(pos, p, false)]);
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(
                y_of(&texts, "Editor Hid Synth") < y_of(&texts, "Hidden"),
                "{texts:?}"
            );
            assert_eq!(
                crate::settings::load_plugin_prefs().unhidden,
                ["clap:org.a.editor".to_string()]
            );
        });
    }

    #[test]
    fn browse_for_more_is_the_effects_tabs_alone() {
        with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let mut app = app();
            app.left_tab = LeftTab::Effects;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(lists(&texts, "Browse for more"), "{texts:?}");
            // Control: Left on the Effects tab steps the folder browser up.
            let start = app.plugin_browser.current_dir.clone();
            assert!(start.parent().is_some());
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))],
            );
            frame(&mut app, &ctx, vec![key(egui::Key::ArrowLeft)]);
            assert_ne!(app.plugin_browser.current_dir, start);

            app.plugin_browser.current_dir = start.clone();
            app.left_tab = LeftTab::Instruments;
            let texts = frame(&mut app, &ctx, Vec::new());
            assert!(!lists(&texts, "Browse for more"), "{texts:?}");
            frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(egui::pos2(40.0, 300.0))],
            );
            for k in [
                egui::Key::ArrowLeft,
                egui::Key::ArrowRight,
                egui::Key::Enter,
            ] {
                frame(&mut app, &ctx, vec![key(k)]);
            }
            assert_eq!(app.plugin_browser.current_dir, start);
        });
    }
}

#[cfg(test)]
mod library_dialog_tests {
    use super::*;
    use crate::ui::library_dialog::{LibraryEdit, LibraryTab};

    fn app() -> SlimphonicApp {
        SlimphonicApp::new(egui::Context::default(), None, None)
    }

    #[test]
    fn the_samples_tab_button_says_manage_libraries_and_opens_on_the_add_tab() {
        assert_eq!(SAMPLE_LIBRARIES_BUTTON, "Manage libraries");
        let mut app = app();
        app.open_sample_libraries_adding();
        assert_eq!(
            app.sample_library_manager.as_ref().map(|d| d.tab()),
            Some(LibraryTab::Add)
        );
    }

    #[test]
    fn the_right_click_entry_opens_on_the_manage_tab() {
        let mut app = app();
        app.open_sample_libraries_managing();
        assert_eq!(
            app.sample_library_manager.as_ref().map(|d| d.tab()),
            Some(LibraryTab::Manage)
        );
    }

    #[test]
    fn removing_a_sample_library_forgets_it_and_keeps_its_files() {
        crate::settings::with_temp_config_home(|| {
            let dir = std::env::temp_dir().join(format!("slim_lib_keep_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("a.wav"), b"x").unwrap();
            let mut app = app();
            let before = app.sample_libraries.len();
            app.apply_sample_library_edits(vec![LibraryEdit::Add {
                name: "Mine".into(),
                path: dir.clone(),
            }]);
            assert_eq!(app.sample_libraries.len(), before + 1);
            app.apply_sample_library_edits(vec![LibraryEdit::Rename {
                index: before,
                name: "Renamed".into(),
            }]);
            assert_eq!(app.sample_libraries[before].name, "Renamed");
            app.apply_sample_library_edits(vec![LibraryEdit::Remove(before)]);
            assert_eq!(app.sample_libraries.len(), before);
            assert!(dir.join("a.wav").exists());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn one_dialog_serves_both() {
        // Both callers open and edit through the one shared type.
        let _: fn(&mut SlimphonicApp, Vec<LibraryEdit>) = SlimphonicApp::apply_sample_library_edits;
        let _: fn(&str, Vec<LibraryEdit>) = crate::ui::preset_ui::apply_preset_library_edits;
    }
}
