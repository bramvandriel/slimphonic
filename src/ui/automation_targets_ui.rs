//! The Automation track's targets dialog: what clicking its name button
//! opens. Two columns in the flat menu look of `widgets::picker_popup`.
//! Left: an "Add last tweaked" shortcut, an Element > Plugin >
//! Parameter tree of every automatable parameter in the session
//! (`parameters::list_parameters`), and Add. Right: the track's current
//! targets and Remove. Double-clicking a parameter in the tree adds it.
//! A Linked Automation Track's dialog lists only its parent's own
//! parameters and has no "last tweaked" (plan
//! `20261007-GroupingUngrouping` 1.8).
//! The dialog only reports what the user asked for
//! (`AutomationTargetsAction`); `ui/tracks.rs` applies it to the track.

use super::widgets::popup_title;
use crate::ui::icons;
use std::collections::HashSet;

use eframe::egui;

use super::file_browser::TreeNav;
use super::list_click::list_click;
use super::widgets::{picker_popup_with, pill_button_enabled, pill_painted};
use crate::parameters::{
    list_parameters, parameter, LastTouchedParameter, Parameter, ParameterId, ParameterOwner,
};
use crate::texts;
use crate::truncate_label;
use crate::AutomationTarget;

/// Width of each column; the tree's parameter names are truncated to
/// fit it rather than widening the dialog.
const COLUMN_WIDTH: f32 = 230.0;
/// Both columns are sized so the tree shows this many rows before it
/// scrolls (a hosted plugin can have hundreds of parameters); the right
/// column fills the same height, so Add and Remove sit on one floor.
const LIST_ROWS: usize = 16;
/// The "Add last tweaked" button is two lines tall.
const LAST_TWEAKED_BUTTON_HEIGHT: f32 = 36.0;
const TREE_INDENT: f32 = 14.0;
/// Longest text on any row before it's ellipsized.
const ROW_MAX_CHARS: usize = 28;

/// What the user asked the dialog to do to the track's targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutomationTargetsAction {
    Add(ParameterId),
    /// The target at this place in the lane's list, waiting or not.
    Remove(usize),
}

/// The tree's own expand/collapse and selection state, kept in
/// `ui.memory` per Automation track so it survives the dialog closing.
#[derive(Clone, Default)]
struct DialogState {
    expanded: HashSet<TreeNode>,
    /// What the keys or a click rest on: a folder, or a parameter picked in the tree, not yet
    /// added. A parameter that is both in the Recently tweaked list and in the tree has two
    /// rows with one key: the keys then step from the first (accepted: only a linked track
    /// lists both).
    nav: TreeNav<Key>,
    /// One of the track's own targets, picked in the right column.
    selected_existing: Option<usize>,
}

/// A collapsible level of the tree. `Element` is a track (by id) or
/// Master (`None`); `Plugin` is the owner that groups its parameters
/// (a track's Mixer strip, its instrument, one effect slot).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum TreeNode {
    Element(Option<u64>),
    Plugin(ParameterOwner),
}

/// What the keys rest on: a folder or a parameter row.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Node(TreeNode),
    Param(ParameterId),
}

fn state_id(track_id: u64) -> egui::Id {
    egui::Id::new(("automation_targets_dialog", track_id))
}

/// The "last tweaked" button's second line: the first and last part of
/// a "Track — Plugin — Param" name, so the important ends fit the column.
fn first_and_last_part(display_name: &str) -> String {
    let parts: Vec<&str> = display_name.split(" — ").collect();
    match parts.as_slice() {
        [] => String::new(),
        [only] => truncate_label(only, ROW_MAX_CHARS),
        [first, .., last] => {
            let first = truncate_label(first, ROW_MAX_CHARS / 2 - 1);
            let last = truncate_label(last, ROW_MAX_CHARS / 2 - 1);
            format!("{first} … {last}")
        }
    }
}

/// Draws the dialog below `anchor` while its popup is open and returns
/// what the user asked for this frame (at most one action). `params` is
/// the session's full parameter list, `lane` the track's targets (one not in effect is listed
/// by its saved name and `whys`, the resolver's reasons), `last_touched` the last knob the user moved anywhere,
/// `recent` the last few, newest first (a linked track lists those in
/// its parent's reach), `linked_to` the parent of a Linked Automation Track.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_automation_targets_popup(
    ui: &egui::Ui,
    popup_id: egui::Id,
    anchor: &egui::Response,
    track_id: u64,
    params: &[Parameter],
    lane: &[AutomationTarget],
    whys: &[(u64, usize, String)],
    last_touched: Option<&(ParameterId, String)>,
    recent: &[(ParameterId, String)],
    linked_to: Option<u64>,
) -> Option<AutomationTargetsAction> {
    let offered = offered_params(params, linked_to);
    let mut state: DialogState = ui
        .memory(|m| m.data.get_temp(state_id(track_id)))
        .unwrap_or_default();
    // A target removed elsewhere can't stay selected.
    if state.selected_existing.is_some_and(|at| at >= lane.len()) {
        state.selected_existing = None;
    }
    let mut action = None;
    // Stays open while the user browses; only a click outside closes it.
    picker_popup_with(
        popup_id,
        anchor,
        COLUMN_WIDTH * 2.0 + 24.0,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let targets: Vec<ParameterId> = lane.iter().filter_map(|t| t.id).collect();
            // One fixed column height for both sides: the left one's tree
            // gets `LIST_ROWS` rows, and each column's bottom button is
            // pushed to that same floor.
            let row_h = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            let separator_h = 2.0 * ui.spacing().item_spacing.y + 2.0;
            let button_h = ui.spacing().interact_size.y;
            let column_h = LAST_TWEAKED_BUTTON_HEIGHT
                + separator_h
                + LIST_ROWS as f32 * row_h
                + separator_h
                + button_h
                + ui.spacing().item_spacing.y;
            let column_size = egui::vec2(COLUMN_WIDTH, column_h);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    column_size,
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(column_h);
                        action = draw_add_column(
                            ui,
                            &mut state,
                            &offered,
                            &targets,
                            last_touched.filter(|_| linked_to.is_none()),
                            &recent_for_picker(recent, linked_to),
                            linked_to.is_some(),
                        );
                    },
                );
                ui.separator();
                ui.allocate_ui_with_layout(
                    column_size,
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_height(column_h);
                        if let Some(a) = draw_targets_column(ui, &mut state, params, lane, &|at| {
                            why_of(whys, track_id, at)
                        }) {
                            action = Some(a);
                        }
                    },
                );
            });
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(state_id(track_id), state));
    action
}

impl crate::SlimphonicApp {
    /// Automation track `track_id`'s picker and the hover text of its name button `name`,
    /// drawn after the rows: the parameter list is built only while the picker is open.
    pub(crate) fn draw_target_menus(
        &self,
        ui: &egui::Ui,
        track_id: u64,
        name: &egui::Response,
        whys: &[(u64, usize, String)],
    ) -> Option<AutomationTargetsAction> {
        let track = self.tracks.iter().find(|t| t.id == track_id)?;
        let master = self.audio.as_ref().map(|a| a.master_effects.as_ref());
        let popup_id = egui::Id::new(("automation_targets_popup", track_id));
        let mut action = None;
        if egui::Popup::is_id_open(ui.ctx(), popup_id) {
            let pair = |t: &LastTouchedParameter| t.id.map(|id| (id, t.display_name.clone()));
            let last_touched = self.last_touched_parameter.as_ref().and_then(pair);
            let recent: Vec<_> = self.recent_touches.iter().filter_map(pair).collect();
            action = draw_automation_targets_popup(
                ui,
                popup_id,
                name,
                track_id,
                &list_parameters(&self.tracks, master),
                &track.automation_targets,
                whys,
                last_touched.as_ref(),
                &recent,
                track.linked_to,
            );
        }
        name.clone().on_hover_ui(|ui| {
            if track.automation_targets.is_empty() {
                ui.label(texts::text("tracks.automation_unconnected"));
                return;
            }
            ui.label(texts::text("tracks.automating"));
            for (at, t) in track.automation_targets.iter().enumerate() {
                let shown = match (t.id, why_of(whys, track_id, at)) {
                    (Some(id), None) => parameter(&self.tracks, master, id)
                        .map_or_else(|| MISSING.to_string(), |p| p.display_name),
                    (_, why) => {
                        let why = why.as_deref().unwrap_or(WAITING);
                        format!("{} ({why})", t.saved.name)
                    }
                };
                ui.label(shown);
            }
        });
        action
    }
}

/// What the dialog's tree offers: every parameter for a free Automation
/// track, only its parent's own for a linked one (`track_hierarchy::
/// target_allowed`, the rule every target edit checks).
pub(crate) fn offered_params(params: &[Parameter], linked_to: Option<u64>) -> Vec<&Parameter> {
    params
        .iter()
        .filter(|p| crate::track_hierarchy::target_allowed(linked_to, p.id))
        .collect()
}

/// How many recent touches a linked track's picker lists.
const RECENT_SHOWN: usize = 3;

/// The recent touches (newest first) a track linked to `linked_to` may
/// automate, at most `RECENT_SHOWN`. Empty for a free track, which has
/// its single "Add last tweaked" button instead.
fn recent_for_picker(
    recent: &[(ParameterId, String)],
    linked_to: Option<u64>,
) -> Vec<&(ParameterId, String)> {
    if linked_to.is_none() {
        return Vec::new();
    }
    recent
        .iter()
        .filter(|(id, _)| crate::track_hierarchy::target_allowed(linked_to, *id))
        .take(RECENT_SHOWN)
        .collect()
}

/// A pill `LAST_TWEAKED_BUTTON_HEIGHT` tall with a two-line label, as wide as the column.
fn tall_pill(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let size = egui::vec2(ui.available_width(), LAST_TWEAKED_BUTTON_HEIGHT);
    let accent = crate::theme::palette().daw_accent;
    pill_painted(ui, size, false, accent, enabled, |painter, rect, color| {
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let galley = painter.layout(text.to_owned(), font, color, rect.width());
        let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
        painter.galley(at.min, galley, color);
    })
}

fn draw_add_column(
    ui: &mut egui::Ui,
    state: &mut DialogState,
    params: &[&Parameter],
    targets: &[ParameterId],
    last_touched: Option<&(ParameterId, String)>,
    recent: &[&(ParameterId, String)],
    linked: bool,
) -> Option<AutomationTargetsAction> {
    let mut action = None;
    state.nav.begin();
    if linked {
        // Same height as the button it replaces, so both columns' floors
        // still line up.
        ui.allocate_ui_with_layout(
            egui::vec2(COLUMN_WIDTH, LAST_TWEAKED_BUTTON_HEIGHT),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_height(LAST_TWEAKED_BUTTON_HEIGHT);
                ui.weak("Linked automation track:\nits parent's parameters only");
            },
        );
        if !recent.is_empty() {
            ui.label("Recently tweaked");
            for (id, name) in recent {
                let label = first_and_last_part(name);
                let row = param_row(ui, state, *id, &label, targets, Some(name));
                if let Some(a) = row {
                    action = Some(a);
                }
            }
        }
    } else {
        let last = last_touched.filter(|(id, _)| !targets.contains(id));
        let label = match last {
            Some((_, name)) => format!("Add last tweaked:\n{}", first_and_last_part(name)),
            None => "Add last tweaked:\n(nothing tweaked yet)".to_string(),
        };
        if tall_pill(ui, &label, last.is_some()).clicked() {
            if let Some((id, _)) = last {
                action = Some(AutomationTargetsAction::Add(*id));
            }
        }
    }
    ui.separator();
    list_then_floor_button(ui, "automation_target_tree", |ui| {
        if let Some(a) = draw_tree(ui, state, params, targets) {
            action = Some(a);
        }
    });
    let nav = state.nav.finish(ui.ctx(), None);
    if let Some((Key::Node(node), open)) = nav.fold {
        if open {
            state.expanded.insert(node);
        } else {
            state.expanded.remove(&node);
        }
    }
    let pick = match state.nav.selected {
        Some(Key::Param(id)) if !targets.contains(&id) => Some(id),
        _ => None,
    };
    if pill_button_enabled(ui, "Add target", pick.is_some()).clicked() || nav.enter {
        action = pick.map(AutomationTargetsAction::Add).or(action);
    }
    action
}

/// The scrolling list part of a column, sized to leave exactly one
/// separator and one button's worth of room at the column's floor, so
/// the button drawn right after it sits at the same height in both
/// columns whatever the list holds.
fn list_then_floor_button(ui: &mut egui::Ui, id_salt: &str, add_list: impl FnOnce(&mut egui::Ui)) {
    let separator_h = 2.0 * ui.spacing().item_spacing.y + 2.0;
    let button_room = separator_h + ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let list_h = (ui.available_height() - button_room).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        .max_height(list_h)
        .show(ui, |ui| {
            // Fill the list's height even when it holds little, so the
            // button below never rides up.
            ui.set_min_height(list_h);
            add_list(ui);
        });
    ui.separator();
}

/// Element > Plugin > Parameter, elements and plugins alphabetical,
/// parameters in the plugin's own order. A parameter already targeted
/// is shown but can't be picked again.
fn draw_tree(
    ui: &mut egui::Ui,
    state: &mut DialogState,
    params: &[&Parameter],
    targets: &[ParameterId],
) -> Option<AutomationTargetsAction> {
    let mut action = None;
    // Elements, alphabetical by name; each keeps first-seen order of its
    // plugins for the tie-break, then plugins alphabetical too.
    let mut elements: Vec<(Option<u64>, &str)> = Vec::new();
    for p in params {
        let key = owner_of(p.id).track_id();
        if !elements.iter().any(|(k, _)| *k == key) {
            elements.push((key, &p.element));
        }
    }
    elements.sort_by_key(|(_, name)| name.to_lowercase());

    for (element_key, element_name) in elements {
        let node = TreeNode::Element(element_key);
        let open = state.expanded.contains(&node);
        let key = Key::Node(node);
        let row = state.nav.row(key, 0, Some(open), |sel| {
            tree_row(ui, 0.0, Some(open), element_name, sel)
        });
        if row.clicked() {
            toggle(&mut state.expanded, node);
        }
        if !open {
            continue;
        }
        let mut plugins: Vec<(ParameterOwner, &str)> = Vec::new();
        for p in params
            .iter()
            .filter(|p| owner_of(p.id).track_id() == element_key)
        {
            let owner = owner_of(p.id);
            if !plugins.iter().any(|(o, _)| *o == owner) {
                plugins.push((owner, &p.plugin));
            }
        }
        plugins.sort_by_key(|(_, name)| name.to_lowercase());
        for (owner, plugin_name) in plugins {
            let node = TreeNode::Plugin(owner);
            let open = state.expanded.contains(&node);
            let row = state.nav.row(Key::Node(node), 1, Some(open), |sel| {
                tree_row(ui, TREE_INDENT, Some(open), plugin_name, sel)
            });
            if row.clicked() {
                toggle(&mut state.expanded, node);
            }
            if !open {
                continue;
            }
            for p in params.iter().filter(|p| owner_of(p.id) == owner) {
                if let Some(a) = param_row(ui, state, p.id, &p.name, targets, None) {
                    action = Some(a);
                }
            }
        }
    }
    action
}

/// A parameter row of the tree or of the recent list, on the one selection: a click selects
/// it, a double-click adds it. A parameter already targeted is shown but can't be picked.
/// `full_name` is the hover of a row whose label is shortened.
fn param_row(
    ui: &mut egui::Ui,
    state: &mut DialogState,
    id: ParameterId,
    label: &str,
    targets: &[ParameterId],
    full_name: Option<&str>,
) -> Option<AutomationTargetsAction> {
    // A recent row (with a full name) sits at the top level.
    let depth = if full_name.is_some() { 0 } else { 2 };
    let before = state.nav.selected;
    let response = state.nav.row(Key::Param(id), depth, None, |sel| {
        tree_row(ui, TREE_INDENT * 2.0, None, label, sel)
    });
    if targets.contains(&id) {
        state.nav.selected = before;
        response.on_hover_text(crate::texts::text("automation_targets.already"));
        return None;
    }
    if let Some(name) = full_name {
        response.clone().on_hover_text(name);
    }
    // One id per list: the two rows of one parameter must not count as one double-click.
    let click = list_click(
        ui,
        egui::Id::new(("automation_target", full_name.is_some(), id)),
        &response,
    );
    click
        .is_double()
        .then_some(AutomationTargetsAction::Add(id))
}

fn draw_targets_column(
    ui: &mut egui::Ui,
    state: &mut DialogState,
    params: &[Parameter],
    lane: &[AutomationTarget],
    why: &dyn Fn(usize) -> Option<String>,
) -> Option<AutomationTargetsAction> {
    popup_title(ui, "Automation targets:");
    list_then_floor_button(ui, "automation_targets_list", |ui| {
        if lane.is_empty() {
            ui.weak("None yet");
        }
        for (at, target) in lane.iter().enumerate() {
            // A target not in effect shows its saved name and why, greyed.
            let why = why(at);
            let lost = why.is_some() || target.id.is_none();
            let name = match target.id {
                Some(id) if !lost => target_name(params, id),
                _ => {
                    let why = why.unwrap_or_else(|| WAITING.to_string());
                    format!("{} ({why})", target.saved.name)
                }
            };
            let text = egui::RichText::new(truncate_label(&name, ROW_MAX_CHARS + 6));
            let text = if lost { text.weak() } else { text };
            if ui
                .selectable_label(state.selected_existing == Some(at), text)
                .on_hover_text(&name)
                .clicked()
            {
                state.selected_existing = Some(at);
            }
        }
    });
    let mut action = None;
    if pill_button_enabled(ui, "Remove", state.selected_existing.is_some()).clicked() {
        if let Some(at) = state.selected_existing.take() {
            action = Some(AutomationTargetsAction::Remove(at));
        }
    }
    action
}

/// What a lost target says when the resolver has no reason for it.
const WAITING: &str = "waiting";

/// The reason target `at` of lane `lane` is not in effect, when there is one.
pub(crate) fn why_of(whys: &[(u64, usize, String)], lane: u64, at: usize) -> Option<String> {
    let found = whys.iter().find(|(l, i, _)| (*l, *i) == (lane, at));
    found.map(|(.., text)| text.clone())
}

/// What stands for a target the parameter list has no entry for.
const MISSING: &str = "(missing)";

/// A live target's name as the parameter list shows it.
fn target_name(params: &[Parameter], id: ParameterId) -> String {
    params
        .iter()
        .find(|p| p.id == id)
        .map_or_else(|| MISSING.to_string(), |p| p.display_name.clone())
}

/// One tree row: an expand arrow for a folder (`open` is `Some`), an
/// indented, optionally selected label for a parameter.
fn tree_row(
    ui: &mut egui::Ui,
    indent: f32,
    open: Option<bool>,
    text: &str,
    selected: bool,
) -> egui::Response {
    let label = match open {
        Some(true) => format!(
            "{} {}",
            icons::FOLD_OPEN,
            truncate_label(text, ROW_MAX_CHARS)
        ),
        Some(false) => format!(
            "{} {}",
            icons::FOLD_CLOSED,
            truncate_label(text, ROW_MAX_CHARS)
        ),
        None => truncate_label(text, ROW_MAX_CHARS),
    };
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.selectable_label(selected, label)
    })
    .inner
}

fn toggle(set: &mut HashSet<TreeNode>, node: TreeNode) {
    if !set.remove(&node) {
        set.insert(node);
    }
}

fn owner_of(id: ParameterId) -> ParameterOwner {
    let ParameterId::PluginParam(owner, _) = id;
    owner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_tweaked_label_keeps_the_first_and_last_part() {
        assert_eq!(
            first_and_last_part("Lead — Slim Parametric EQ — Band 7 Freq"),
            "Lead … Band 7 Freq"
        );
        // Long ends are ellipsized to half a row each.
        assert_eq!(
            first_and_last_part("Instrument track 1 — Slim Parametric EQ — Band 7 Freq"),
            "Instrument t… … Band 7 Freq"
        );
        assert_eq!(first_and_last_part("Lead — Volume"), "Lead … Volume");
        assert_eq!(first_and_last_part("Volume"), "Volume");
    }

    #[test]
    fn a_waiting_target_is_listed_by_its_saved_name_and_removed_by_its_place() {
        let waiting = AutomationTarget {
            saved: crate::project::SavedTarget {
                target: crate::project::AutomationTargetData::MasterEffect {
                    slot_id: 5,
                    plugin: "clap:some.delay".to_string(),
                    parameter: 2,
                },
                name: "Bus — Delay — Time".to_string(),
            },
            id: None,
        };
        let lane = [waiting];
        let ctx = crate::fonts::context();
        let mut state = DialogState {
            selected_existing: Some(0),
            ..Default::default()
        };
        let mut action = None;
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            action = draw_targets_column(ui, &mut state, &[], &lane, &|_| None);
        });
        assert!(
            crate::ui::panel_probe::find_text(&out.shapes, "Bus — Delay — Time (waiting)")
                .is_some(),
            "listed by its saved name"
        );
        // The Remove pill is not reachable headless; the selection it acts on is by place.
        assert_eq!(action, None);
        assert_eq!(state.selected_existing, Some(0));
    }

    fn param(owner: ParameterOwner, n: usize) -> ParameterId {
        ParameterId::PluginParam(owner, n)
    }

    #[test]
    fn a_recent_row_selects_on_the_trees_one_selection_and_add_target_adds_it() {
        let (fresh, taken, other) = (
            param(ParameterOwner::Instrument(4), 0),
            param(ParameterOwner::Instrument(4), 1),
            param(ParameterOwner::Instrument(4), 2),
        );
        let recent = [
            (fresh, "Lead — Synth — Cutoff".to_string()),
            (taken, "Lead — Synth — Reso".to_string()),
        ];
        let recent: Vec<&(ParameterId, String)> = recent.iter().collect();
        let ctx = crate::fonts::context();
        let mut state = DialogState::default();
        state.nav.selected = Some(Key::Param(other));
        // Clicks `text`'s row; the first action any of the click's frames returned.
        let click = |state: &mut DialogState, text: &str| {
            let mut action = None;
            let mut draw = |ui: &mut egui::Ui| {
                let a = draw_add_column(ui, state, &[], &[taken], None, &recent, true);
                action = action.or(a);
            };
            let shapes = crate::ui::panel_probe::accent_frame(&ctx, Vec::new(), &mut draw).shapes;
            let at = crate::ui::panel_probe::find_text(&shapes, text)
                .unwrap()
                .center();
            crate::ui::panel_probe::hover_and_click(&ctx, at, &mut draw);
            action
        };
        // A taken row can't be selected; a free one replaces the tree's selection.
        click(&mut state, "Lead … Reso");
        assert_eq!(state.nav.selected, Some(Key::Param(other)));
        assert_eq!(click(&mut state, "Lead … Cutoff"), None);
        assert_eq!(state.nav.selected, Some(Key::Param(fresh)));
        assert_eq!(
            click(&mut state, "Add target"),
            Some(AutomationTargetsAction::Add(fresh))
        );
    }

    #[test]
    fn the_keys_open_walk_and_add_in_the_targets_tree() {
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        app.add_group_track();
        let params = crate::parameters::list_parameters(&app.tracks, None);
        let offered: Vec<&Parameter> = params.iter().collect();
        let mut state = DialogState::default();
        let press = |state: &mut DialogState, key: egui::Key| {
            let event = crate::ui::panel_probe::key_press(key);
            let mut action = None;
            let mut draw = |ui: &mut egui::Ui| {
                let a = draw_add_column(ui, state, &offered, &[], None, &[], false);
                action = action.or(a);
            };
            crate::ui::panel_probe::accent_frame(&ctx, vec![event], &mut draw);
            crate::ui::panel_probe::accent_frame(&ctx, Vec::new(), &mut draw);
            action
        };
        let on = |state: &DialogState| state.nav.selected;
        press(&mut state, egui::Key::ArrowDown);
        assert!(matches!(on(&state), Some(Key::Node(TreeNode::Element(_)))));
        press(&mut state, egui::Key::ArrowRight);
        assert!(!state.expanded.is_empty(), "Right opens the element");
        assert!(matches!(on(&state), Some(Key::Node(TreeNode::Element(_)))));
        press(&mut state, egui::Key::ArrowRight);
        assert!(matches!(on(&state), Some(Key::Node(TreeNode::Plugin(_)))));
        press(&mut state, egui::Key::ArrowRight);
        press(&mut state, egui::Key::ArrowRight);
        assert_eq!(on(&state), Some(Key::Param(params[0].id)));
        assert_eq!(
            press(&mut state, egui::Key::Enter),
            Some(AutomationTargetsAction::Add(params[0].id)),
            "Enter adds the selected parameter"
        );
        press(&mut state, egui::Key::ArrowLeft);
        assert!(matches!(on(&state), Some(Key::Node(TreeNode::Plugin(_)))));
        press(&mut state, egui::Key::ArrowLeft);
        assert_eq!(state.expanded.len(), 1, "Left closes the open plugin");
    }

    #[test]
    fn the_picker_lists_the_newest_three_in_reach_and_none_for_a_free_track() {
        let recent: Vec<(ParameterId, String)> = (0..6)
            .map(|n| (param(ParameterOwner::Instrument(4), n), format!("p{n}")))
            .chain([(param(ParameterOwner::TrackStrip(9), 0), "other".to_string())])
            .collect();
        let names: Vec<&str> = recent_for_picker(&recent, Some(4))
            .iter()
            .map(|(_, n)| n.as_str())
            .collect();
        assert_eq!(names, ["p0", "p1", "p2"], "newest first, capped at three");
        assert!(recent_for_picker(&recent, None).is_empty());
        assert!(recent_for_picker(&recent, Some(5)).is_empty());
    }
}
