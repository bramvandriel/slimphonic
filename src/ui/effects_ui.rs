//! The Filters & Effects pane (the selected track's or Master's chain
//! plus a read-only routing summary; routing management is the Mixer's
//! job), the effect-chain widget, and every instrument/effect editor
//! pop-out window. The knob-cluster helpers live in `ui/widgets/`.

use crate::app_missing::{MissingAction, MissingTarget};
use crate::app_undo::EffectStep;
use crate::effects::SlotInput;
use crate::lock::LockIgnorePoison;
use crate::ui::icons;
use crate::web_catalog::manifest::Catalog;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use super::list_click::list_click;
use super::missing_plugin_ui::{missing_menu_items, missing_panel, missing_slot_body};
use super::plugin_facts::{draw_facts_line, plugin_facts, PluginFacts};
use super::tracks::{select_or_open, track_color, SelectOpen};
use super::widgets::{
    adsr_cluster_format, adsr_indices, commit_control_edit, effect_slot_curve_strip,
    knob_control_ui_with_popups, knob_took_right_click, picker_popup, right_aligned_knob,
    tab_strip_styled, KnobFormat, KnobPopups, KnobSize, TabStyle, TAB_STRIP_HEIGHT,
    TAB_STROKE_WIDTH,
};
use super::window_placement::{EditorWindow, WindowPlacements};
use super::wrapper_overlay::{BarLayer, PickerItem};
use crate::clap_host::ClapMenuItem;
use crate::param_undo::{GestureInput, ParamUndo};
use crate::{
    blend_color, effects, parameters, theme, truncate_label, AnyPluginInfo, DragPayload,
    InstrumentHandle, InstrumentSlot, RouteTarget, SlimphonicApp,
};

fn effect_viewport_id(slot_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("effect_editor", slot_id))
}

/// The empty Filters & Effects pane's hint while an Automation track,
/// which holds no effects, is selected.
const AUTOMATION_SELECTED_HINT: &str = "Automation tracks hold no effects: select another track.";

/// The accent of an effect slot's owner: the owning track's colour (the
/// colour of its name pill), or the theme's selection accent for Master's
/// chain, which has no colour of its own. The slot in the Filters &
/// Effects pane and the slot's editor window both use it, so the window
/// shows whose effect it is. An instrument's wrapper uses its track's
/// colour the same way.
pub(crate) fn effect_owner_accent(
    track: Option<&crate::Track>,
    visuals: &egui::Visuals,
) -> egui::Color32 {
    track.map(track_color).unwrap_or(visuals.selection.bg_fill)
}

/// Folds this frame's panel edits into the editor window's own undo
/// history (`param_undo`), from that window's own input.
fn observe_param_edits(
    ctx: &egui::Context,
    undo: &mut ParamUndo,
    before: &[f32],
    controls: &[effects::EffectControl],
) {
    if undo.observe(before, controls, GestureInput::from_ctx(ctx)) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            crate::param_undo::SCROLL_SETTLE_SECS,
        ));
    }
}

/// The instrument editor window's `PresetHost`: the instrument's
/// `clap.state` through its main-thread half (`TrackHandle::with_clap_
/// main_thread`, never the audio lock), and what the preset bar did this
/// frame, read back by the window afterwards.
pub(super) struct InstrumentPresetHost<'a> {
    track: &'a crate::audio::TrackHandle,
    /// The callback's heartbeat, so a state save waits for pending param
    /// changes to reach the plugin; `None` with no stream.
    heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
    pub(super) replaced: std::cell::RefCell<Option<Vec<u8>>>,
    /// The preset bar's state a load or Init replaced this frame.
    pub(super) bar_replaced: std::cell::RefCell<Option<super::preset_ui::BarSnapshot>>,
    /// The editor window's context, where the preset bar keeps its state.
    ctx: egui::Context,
    pub(super) status: std::cell::RefCell<Option<String>>,
}

impl<'a> InstrumentPresetHost<'a> {
    pub(super) fn new(
        track: &'a crate::audio::TrackHandle,
        heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
        ctx: &egui::Context,
    ) -> Self {
        Self {
            track,
            heartbeat,
            replaced: Default::default(),
            bar_replaced: Default::default(),
            ctx: ctx.clone(),
            status: Default::default(),
        }
    }
}

impl crate::param_undo::StateAccess for InstrumentPresetHost<'_> {
    fn save_state(&self) -> Option<Vec<u8>> {
        // Presets and editor undo carry a `clap.state` (`presets::
        // preset_carries_state`), CLAP's alone.
        match self.track.save_instrument_state(self.heartbeat)? {
            crate::plugin_source::SavedPluginState::Clap(bytes) => Some(bytes),
            _ => None,
        }
    }

    fn load_state(&self, bytes: &[u8]) -> bool {
        self.track
            .with_clap_main_thread(|main| main.load_state(bytes))
            .unwrap_or(false)
    }

    fn note_user_state_load(&self) {
        self.track
            .with_clap_main_thread(|main| main.note_user_state_load());
    }

    fn bar_snapshot(&self) -> super::preset_ui::BarSnapshot {
        super::preset_ui::bar_snapshot(&self.ctx)
    }

    fn restore_bar(&self, snapshot: &super::preset_ui::BarSnapshot) {
        super::preset_ui::restore_bar(&self.ctx, snapshot);
    }
}

impl super::preset_ui::PresetHost for InstrumentPresetHost<'_> {
    fn init_state(&self) -> Option<Vec<u8>> {
        self.track
            .with_clap_main_thread(|main| main.init_state().map(<[u8]>::to_vec))
            .flatten()
    }

    fn state_replaced(&self, before: Vec<u8>) {
        self.replaced.borrow_mut().get_or_insert(before);
    }

    fn bar_replaced(&self, before: super::preset_ui::BarSnapshot) {
        self.bar_replaced.borrow_mut().get_or_insert(before);
    }

    fn report(&self, message: String) {
        *self.status.borrow_mut() = Some(message);
    }

    fn missing_files(&self) -> Vec<String> {
        self.track
            .with_clap_main_thread(|main| main.unloaded_drum_pads())
            .unwrap_or_default()
            .into_iter()
            .map(|(pad, path)| format!("pad {}: {path}", pad + 1))
            .collect()
    }
}

/// Turns drained `clap.undo` host callbacks into `SlimphonicApp` undo
/// actions; collected while `self.tracks`/`self.audio` are borrowed and
/// applied here afterwards. A `BeginChange` takes the checkpoint before the
/// edit, so the `ChangeMade` that closes the pair adds none; a `ChangeMade`
/// without a `BeginChange` pushes one now, after the edit already landed (a
/// named limitation).
fn apply_undo_events(app: &mut SlimphonicApp, events: Vec<crate::clap_host::PendingUndoEvent>) {
    use crate::clap_host::PendingUndoEvent;
    for event in events {
        match event {
            PendingUndoEvent::BeginChange => {
                app.push_app_undo();
                app.plugin_change_open = true;
            }
            PendingUndoEvent::CancelChange => {
                if std::mem::take(&mut app.plugin_change_open) {
                    app.cancel_pending_undo();
                }
            }
            PendingUndoEvent::ChangeMade => {
                if !std::mem::take(&mut app.plugin_change_open) {
                    app.push_app_undo();
                }
            }
            PendingUndoEvent::RequestUndo => app.undo(),
            PendingUndoEvent::RequestRedo => app.redo(),
        }
    }
}

const FROZEN_CHAIN_HINT: &str = "Frozen with effects: Unfreeze from the track menu";

const CHAIN_POWER_HINT: &str = "Effects on/off. Off: the track's audio passes this chain untouched and its latency counts 0, so the other tracks' delay compensation shifts.";

/// The chain's power pill at the right end of the heading row, in a child
/// `Ui` bounded to the row's remaining width (a bare right-to-left layout
/// would take the pane's whole width). A click flips the chain at once and
/// returns the state it had, for the caller's undo step (`EffectStep::ChainPower`).
///
/// A track frozen with effects shows a ❄ in the pill's place instead: the
/// effects are in its file, and the chain's own on/off is not touched.
///
/// `frozen_stale` is the hover of an out-of-date freeze (`Track::freeze_hover`):
/// the ❄ then wears the warning colour.
fn chain_power_toggle(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    frozen_wet: bool,
    frozen_stale: Option<&str>,
) -> Option<bool> {
    let mut was = None;
    let size = egui::vec2(
        ui.available_width().max(ui.spacing().interact_size.y),
        ui.spacing().interact_size.y,
    );
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if frozen_wet {
                let size = ui.spacing().interact_size.y;
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    super::icons::SNOWFLAKE,
                    egui::FontId::proportional(size * 0.8),
                    match frozen_stale {
                        Some(_) => ui.visuals().warn_fg_color,
                        None => ui.visuals().text_color(),
                    },
                );
                response.on_hover_text(frozen_stale.unwrap_or(FROZEN_CHAIN_HINT));
                return;
            }
            let on = chain.is_enabled();
            let response = super::widgets::power_toggle(ui, on).on_hover_text(CHAIN_POWER_HINT);
            #[cfg(test)]
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::new(CHAIN_POWER_PROBE_ID), response.rect));
            if response.clicked() {
                chain.set_enabled(!on);
                was = Some(on);
            }
        },
    );
    was
}

/// Renders a `clap.context-menu` item list into an open egui menu,
/// calling `on_click(action_id)`. Flattened: submenus become an italic
/// header plus separator rather than a nested flyout (real nesting fights
/// `context_menu`'s `FnOnce` closure more than it's worth).
fn draw_clap_menu_items(ui: &mut egui::Ui, items: &[ClapMenuItem], mut on_click: impl FnMut(u32)) {
    for item in items {
        match item {
            ClapMenuItem::Entry {
                label,
                enabled,
                action_id,
            } => {
                // not a pill: menu entry
                if ui.add_enabled(*enabled, egui::Button::new(label)).clicked() {
                    on_click(*action_id);
                    ui.close_menu();
                }
            }
            ClapMenuItem::CheckEntry {
                label,
                enabled,
                checked,
                action_id,
            } => {
                let mut checked_mut = *checked;
                if ui
                    .add_enabled(*enabled, egui::Checkbox::new(&mut checked_mut, label)) // not a pill: plugin menu check entry
                    .clicked()
                {
                    on_click(*action_id);
                    ui.close_menu();
                }
            }
            ClapMenuItem::Separator => {
                ui.separator();
            }
            ClapMenuItem::Title { title, enabled } => {
                let text = egui::RichText::new(title.as_str()).strong();
                ui.label(if *enabled { text } else { text.weak() });
            }
            ClapMenuItem::BeginSubmenu { label, enabled } => {
                ui.separator();
                let text = egui::RichText::new(label.as_str()).italics();
                ui.label(if *enabled {
                    text.weak()
                } else {
                    text.weak().strikethrough()
                });
            }
            ClapMenuItem::EndSubmenu => {}
        }
    }
}

/// The "Test Note" for every instrument: C4 (60), the Sampler's default
/// root, so a freshly loaded sample auditions at its own pitch.
pub(crate) const TEST_NOTE: u8 = 60;

/// A press-and-hold button that plays `TEST_NOTE` on `track` while held;
/// `held` remembers across frames whether it's sounding.
fn test_note_button(ui: &mut egui::Ui, track: &crate::audio::TrackHandle, held: &mut bool) {
    let button = super::widgets::pill_button(ui, "Test Note (hold)");
    if button.is_pointer_button_down_on() {
        if !*held {
            track.note_on(TEST_NOTE, 100);
            *held = true;
        }
    } else if *held {
        track.note_off(TEST_NOTE);
        *held = false;
    }
}

/// Runs a closure on a plugin's main-thread half (`NativeGui`: CLAP or
/// VST3), if it has one.
type MainThreadCall<'a> = &'a dyn Fn(&mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui));

/// Runs `f` on the CLAP main-thread half behind `call_main`, if it is one:
/// what only CLAP offers (`clap.context-menu`).
fn with_clap_main(
    call_main: MainThreadCall,
    f: &mut dyn FnMut(&mut crate::clap_host::ClapMainThread),
) {
    call_main(&mut |gui| {
        if let Some(main) = gui.as_clap_main_mut() {
            f(main);
        }
    });
}

/// A generic panel row's reach into its plugin's main-thread half, either
/// format: the control's index (its identity), the call (the value's text
/// both ways, `NativeGui::param_text`), and whether the plugin offers a
/// `clap.context-menu`.
#[derive(Clone, Copy)]
struct PluginRow<'a> {
    index: usize,
    call_main: MainThreadCall<'a>,
    context_menu: bool,
}

/// Which widget a control's declared flags give its generic row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RowKind {
    Slider,
    /// Whole steps, shown as the plugin's own text ("Saw").
    Stepped,
    /// A readout.
    ReadOnly,
    /// The bypass toggle every effect slot has.
    Bypass,
}

pub(crate) fn row_kind(flags: effects::ControlFlags) -> RowKind {
    if flags.read_only() {
        RowKind::ReadOnly
    } else if flags.bypass() {
        RowKind::Bypass
    } else if flags.stepped() || flags.is_enum() {
        RowKind::Stepped
    } else {
        RowKind::Slider
    }
}

/// The generic list's slider rail, the same for every row so the rails line up.
const GENERIC_SLIDER_WIDTH: f32 = 120.0;
/// The least room a slider's value box takes.
const GENERIC_VALUE_WIDTH: f32 = 64.0;
/// The longest value text a box shows whole; the box is sized for it, and
/// longer text is cut with an ellipsis (whole on hover). The Compressor's
/// Ratio, at 11 characters, is the widest value a bundled plugin writes.
const VALUE_BOX_SAMPLE: &str = "82 % ~4.5:1";
/// Decimals a value shows at most.
const VALUE_MAX_DECIMALS: usize = 5;

/// The value box's fixed width: [`VALUE_BOX_SAMPLE`] plus the box's own
/// padding, never less than [`GENERIC_VALUE_WIDTH`]. Every row's box is
/// this wide, so a long value can't push its row's column out of line.
fn generic_value_width(ui: &egui::Ui) -> f32 {
    let text = ui
        .painter()
        .layout_no_wrap(
            VALUE_BOX_SAMPLE.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            egui::Color32::WHITE,
        )
        .size()
        .x;
    (text + 2.0 * ui.spacing().button_padding.x).max(GENERIC_VALUE_WIDTH)
}

/// The generic list's widget column: the rail, egui's gap and the value box.
fn generic_widget_column_width(ui: &egui::Ui) -> f32 {
    GENERIC_SLIDER_WIDTH + ui.spacing().item_spacing.x + generic_value_width(ui)
}

/// A plain number as a value box shows it: whole numbers bare, otherwise at
/// most [`VALUE_MAX_DECIMALS`] decimals without trailing zeros.
fn value_number_text(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round());
    }
    let text = format!("{v:.VALUE_MAX_DECIMALS$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `text` fitted to a value box: every decimal run cut to
/// [`VALUE_MAX_DECIMALS`] digits, then anything past
/// [`VALUE_BOX_SAMPLE`]'s length cut with an ellipsis.
fn value_box_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut decimals: Option<usize> = None;
    let mut prev_digit = false;
    for c in text.chars() {
        if c.is_ascii_digit() {
            if let Some(n) = decimals.as_mut() {
                *n += 1;
                if *n > VALUE_MAX_DECIMALS {
                    continue;
                }
            }
            prev_digit = true;
        } else {
            decimals = (c == '.' && prev_digit).then_some(0);
            prev_digit = false;
        }
        out.push(c);
    }
    let max = VALUE_BOX_SAMPLE.chars().count();
    if out.chars().count() > max {
        out = out.chars().take(max - 1).collect::<String>() + "…";
    }
    out
}

/// A row's value box: a fixed-width `DragValue` over `min..=max` (a drag
/// across it spans the range as the rail does), its text from `format`
/// fitted by [`value_box_text`], the whole text on hover when cut; a typed
/// value goes through `parse`. With `step`, the value lands on a step.
fn value_box(
    ui: &mut egui::Ui,
    value: &mut f32,
    (min, max): (f32, f32),
    step: Option<f32>,
    format: &dyn Fn(f64) -> String,
    parse: &dyn Fn(&str) -> Option<f64>,
) -> egui::Response {
    let full = format(f64::from(*value));
    let speed = f64::from((max - min).abs()) / f64::from(GENERIC_SLIDER_WIDTH);
    let drag = egui::DragValue::new(value)
        .range(min..=max)
        .speed(speed)
        .custom_formatter(|v, _| value_box_text(&format(v)))
        .custom_parser(parse);
    let size = egui::vec2(generic_value_width(ui), ui.spacing().interact_size.y);
    let mut response = ui.add_sized(size, drag);
    if let Some(step) = step.filter(|s| *s > 0.0) {
        *value = (min + ((*value - min) / step).round() * step).clamp(min.min(max), max.max(min));
    }
    if value_box_text(&full) != full {
        response = response.on_hover_text(full);
    }
    response
}

/// Where one generic row put its pieces (only the tests read them).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowRects {
    pub name: egui::Rect,
    /// The column the widget sits in, flush with the panel's right edge.
    pub column: egui::Rect,
    pub widget: egui::Rect,
}

/// A generic panel's row for `control`: its name left-aligned (truncated to the room
/// left), the widget its flags call for (`row_kind`) in a fixed column flush right,
/// committed as a user edit (drag edges latch it user-controlled). With `plugin`, a value
/// shows as the plugin's own text when it gives one (`NativeGui::param_text`), a typed
/// value is read by the plugin (`param_value_from_text`), and a right-click on the row,
/// its name or its widget shows the plugin's `clap.context-menu` for the param.
fn generic_control_row(
    ui: &mut egui::Ui,
    control: &effects::EffectControl,
    plugin: Option<PluginRow>,
) -> RowRects {
    let text_of = |value: f32| -> Option<String> {
        let plugin = plugin?;
        let mut text = None;
        (plugin.call_main)(&mut |gui| text = gui.param_text(plugin.index, value));
        text
    };
    let value_of = |text: &str| -> Option<f64> {
        let mut value = None;
        if let Some(plugin) = plugin {
            (plugin.call_main)(&mut |gui| {
                value = gui.param_value_from_text(plugin.index, text);
            });
        }
        value.map(f64::from).or_else(|| text.trim().parse().ok())
    };
    let row = ui.horizontal(|ui| {
        let height = ui.spacing().interact_size.y;
        let column_width = generic_widget_column_width(ui);
        let name_width =
            (ui.available_width() - column_width - ui.spacing().item_spacing.x).max(0.0);
        let label = ui
            .allocate_ui_with_layout(
                egui::vec2(name_width, height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // Claims the whole name column, so the widget column lands flush right.
                    ui.set_min_width(name_width);
                    ui.add(egui::Label::new(&*control.name()).truncate())
                },
            )
            .inner;
        let before = control.value.get();
        let mut value = before;
        let (min, max) = (control.min(), control.max());
        let meta = control.meta();
        let kind = row_kind(meta.flags);
        // Sliders start at the column's left edge, so every rail starts at the same x;
        // a readout or a toggle sits at its right edge, under the values.
        let layout = match kind {
            RowKind::Slider | RowKind::Stepped => egui::Layout::left_to_right(egui::Align::Center),
            RowKind::ReadOnly | RowKind::Bypass => egui::Layout::right_to_left(egui::Align::Center),
        };
        let column = ui.allocate_ui_with_layout(egui::vec2(column_width, height), layout, |ui| {
            ui.set_min_width(column_width);
            ui.spacing_mut().slider_width = GENERIC_SLIDER_WIDTH;
            match kind {
                RowKind::Slider => {
                    let rail = ui.add(egui::Slider::new(&mut value, min..=max).show_value(false)); // not a pill: the Generic tab is plain on purpose
                                                                                                   // The plugin's own text when it has one ("440 Hz"; a VST3 value is
                                                                                                   // otherwise a bare 0..1), else the number.
                    let has_text = text_of(before).is_some();
                    let format = |v: f64| {
                        has_text
                            .then(|| text_of(v as f32))
                            .flatten()
                            .unwrap_or_else(|| value_number_text(v))
                    };
                    let boxed = value_box(ui, &mut value, (min, max), None, &format, &value_of);
                    let response = rail.union(boxed);
                    commit_control_edit(control, &response, before, value);
                    response
                }
                RowKind::Stepped => {
                    let step = meta.step_size(min, max);
                    let rail = ui.add(
                        egui::Slider::new(&mut value, min..=max) // not a pill: the Generic tab is plain on purpose
                            .step_by(step as f64)
                            .show_value(false),
                    );
                    let format = |v: f64| {
                        text_of(v as f32).unwrap_or_else(|| {
                            // The step's number: counted from the range's start
                            // when the range is cut into steps.
                            let at = if meta.step_count > 0 {
                                (v - min as f64) / step as f64
                            } else {
                                v
                            };
                            format!("{}", at.round())
                        })
                    };
                    let boxed =
                        value_box(ui, &mut value, (min, max), Some(step), &format, &value_of);
                    let response = rail.union(boxed);
                    commit_control_edit(control, &response, before, value);
                    response
                }
                RowKind::ReadOnly => {
                    let full = text_of(before).unwrap_or_else(|| value_number_text(before.into()));
                    let shown = value_box_text(&full);
                    let label = ui.label(&shown);
                    if shown != full {
                        label.on_hover_text(full)
                    } else {
                        label
                    }
                }
                RowKind::Bypass => {
                    let bypassed = control.is_on();
                    let toggle = bypass_toggle(ui, bypassed);
                    if toggle.clicked() {
                        parameters::apply_user_edit(control, control.on_value(!bypassed));
                    }
                    toggle
                }
            }
        });
        let rects = RowRects {
            name: label.rect,
            column: column.response.rect,
            widget: column.inner.rect,
        };
        ([label, column.inner], rects)
    });
    let ([label, widget], rects) = row.inner;
    if let Some(plugin) = plugin.filter(|p| p.context_menu) {
        // The name and the widget take the pointer over the row itself.
        for response in [&label, &widget, &row.response] {
            response.context_menu(|ui| clap_param_menu(ui, plugin.index, plugin.call_main));
        }
    }
    rects
}

/// What `generic_control_list` put on screen.
#[derive(Default)]
pub(crate) struct DrawnRows {
    /// Control index and widget, in drawing order.
    pub rows: Vec<(usize, RowKind)>,
    /// Where each of `rows` was drawn.
    pub rects: Vec<RowRects>,
    /// Module headers, in drawing order.
    pub headers: Vec<String>,
    /// What the Generic tab's head asked for (`draw_generic_panel` fills it).
    pub head: GenericHeadActions,
    /// The parameter list's scroll area, where `generic_panel` drew it.
    pub list: Option<egui::Rect>,
}

/// What the Generic tab's head decided this frame, applied by the caller after the frame
/// (it needs `&mut self` beyond the borrowed track or slot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GenericHeadActions {
    /// "Reload plugin" was clicked.
    pub reload: bool,
    /// The sleep checkbox's new state, if it was toggled.
    pub may_sleep: Option<bool>,
    /// The "Keep on one core" checkbox's new state, if it was toggled.
    pub keep_on_one_core: Option<bool>,
}

/// More visible controls than this start with their module headers closed.
const MODULES_OPEN_UP_TO: usize = 40;

/// Every control of a generic panel as a `generic_control_row`, hidden
/// ones and those `skip` names left out. A control's index is its
/// identity, so nothing is renumbered. Controls with a `module` sit under
/// a collapsing header per module (after those without one); a plugin
/// that gives none gets a flat list.
fn generic_control_list(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    skip: &dyn Fn(usize) -> bool,
    call_main: Option<MainThreadCall>,
    context_menu: bool,
) -> DrawnRows {
    let mut drawn = DrawnRows::default();
    let visible: Vec<usize> = (0..controls.len())
        .filter(|&i| !controls[i].flags().hidden() && !skip(i))
        .collect();
    // Only rows in view are laid out (a plugin may have thousands: Fire has
    // 4634): a row out of view takes the height it had when last drawn
    // (remembered per row, a plain row's height until then) as empty space.
    let clip = ui.clip_rect();
    let default_height = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let row = |ui: &mut egui::Ui, drawn: &mut DrawnRows, i: usize| {
        let height_id = ui.id().with(("generic_row_height", i));
        let top = ui.cursor().top();
        let height = ui
            .data(|d| d.get_temp::<f32>(height_id))
            .unwrap_or(default_height);
        if top + height < clip.top() || top > clip.bottom() {
            ui.add_space(height);
            return;
        }
        let plugin = call_main.map(|call_main| PluginRow {
            index: i,
            call_main,
            context_menu,
        });
        let rects = generic_control_row(ui, &controls[i], plugin);
        let drawn_height = ui.cursor().top() - top;
        ui.data_mut(|d| d.insert_temp(height_id, drawn_height));
        drawn.rows.push((i, row_kind(controls[i].flags())));
        drawn.rects.push(rects);
    };
    for &i in visible
        .iter()
        .filter(|&&i| controls[i].meta().module.is_empty())
    {
        row(ui, &mut drawn, i);
    }
    let mut modules: Vec<Arc<str>> = Vec::new();
    for &i in &visible {
        let module = controls[i].meta().module;
        if !module.is_empty() && !modules.contains(&module) {
            modules.push(module);
        }
    }
    // Two panels in one window may share a module name.
    ui.push_id(controls.as_ptr(), |ui| {
        for module in modules {
            drawn.headers.push(module.to_string());
            egui::CollapsingHeader::new(&*module)
                .default_open(visible.len() <= MODULES_OPEN_UP_TO)
                .icon(plain_fold_icon)
                .show(ui, |ui| {
                    for &i in visible
                        .iter()
                        .filter(|&&i| controls[i].meta().module == module)
                    {
                        row(ui, &mut drawn, i);
                    }
                });
        }
    });
    drawn
}

/// The plugin's `clap.context-menu` for the param at control `index`.
fn clap_param_menu(ui: &mut egui::Ui, index: usize, call_main: MainThreadCall) {
    let kind = clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_PARAM;
    let mut param_id = None;
    with_clap_main(call_main, &mut |m| param_id = m.param_id_at_index(index));
    let Some(param_id) = param_id else {
        return;
    };
    let mut items = Vec::new();
    with_clap_main(call_main, &mut |m| {
        items = m.context_menu_populate(kind, param_id)
    });
    draw_clap_menu_items(ui, &items, |action_id| {
        with_clap_main(call_main, &mut |m| {
            m.context_menu_perform(kind, param_id, action_id);
        });
    });
}
/// The plugin's `clap.context-menu` for the plugin as a whole.
fn clap_global_menu(ui: &mut egui::Ui, call_main: MainThreadCall) {
    let kind = clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL;
    let mut items = Vec::new();
    with_clap_main(call_main, &mut |m| items = m.context_menu_populate(kind, 0));
    if items.is_empty() {
        ui.weak("No plugin menu entries.");
    }
    draw_clap_menu_items(ui, &items, |action_id| {
        with_clap_main(call_main, &mut |m| {
            m.context_menu_perform(kind, 0, action_id);
        });
    });
}

/// Right-click anywhere on a wrapper bar's free space opens the plugin's
/// global menu, when it has the extension. Call before the bar's widgets
/// so they stay on top and keep their own clicks. On the overlay `layer`
/// the menu opens at the click in the overlay window, above a docked GUI.
fn wrapper_bar_global_menu(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    supported: bool,
    call_main: MainThreadCall,
    layer: BarLayer,
) {
    if !supported {
        return;
    }
    let id = ui.id().with(id_salt);
    let bar = ui.interact(ui.max_rect(), id, egui::Sense::click());
    let BarLayer::Overlay { plugin_focused } = layer else {
        bar.context_menu(|ui| clap_global_menu(ui, call_main));
        return;
    };
    let popup_id = id.with("overlay_menu");
    let pos_id = popup_id.with("pos");
    if bar.secondary_clicked() {
        if let Some(pos) = bar.interact_pointer_pos() {
            ui.ctx().data_mut(|d| d.insert_temp(pos_id, pos));
            ui.memory_mut(|m| m.open_popup(popup_id));
        }
    }
    if !ui.memory(|m| m.is_popup_open(popup_id)) {
        return;
    }
    let Some(pos) = ui.ctx().data(|d| d.get_temp::<egui::Pos2>(pos_id)) else {
        return;
    };
    let kind = clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_GLOBAL;
    let mut entries = Vec::new();
    with_clap_main(call_main, &mut |m| {
        entries = m.context_menu_populate(kind, 0)
    });
    let (items, actions) = clap_menu_picker_items(&entries, ui.visuals());
    let picked = super::wrapper_overlay::overlay_list(
        ui.ctx(),
        plugin_focused,
        popup_id,
        egui::Rect::NOTHING,
        pos,
        0.0,
        &items,
    );
    if let Some(action_id) = picked.and_then(|i| actions[i]) {
        with_clap_main(call_main, &mut |m| {
            m.context_menu_perform(kind, 0, action_id);
        });
    }
}

/// A `clap.context-menu` item list as bar picker rows, flattened as
/// `draw_clap_menu_items` draws it, with each row's action (`None` for a
/// row only to read). A checked entry shows selected.
fn clap_menu_picker_items(
    items: &[ClapMenuItem],
    visuals: &egui::Visuals,
) -> (Vec<PickerItem>, Vec<Option<u32>>) {
    let weak = visuals.weak_text_color();
    let entry = |label: &str, enabled: bool, selected: bool| {
        let text = egui::RichText::new(label);
        if enabled {
            PickerItem::new(text, selected)
        } else {
            PickerItem::new(text.color(weak), selected).inert()
        }
    };
    let mut rows = Vec::new();
    for item in items {
        let row = match item {
            ClapMenuItem::Entry {
                label,
                enabled,
                action_id,
            } => (entry(label, *enabled, false), enabled.then_some(*action_id)),
            ClapMenuItem::CheckEntry {
                label,
                enabled,
                checked,
                action_id,
            } => (
                entry(label, *enabled, *checked),
                enabled.then_some(*action_id),
            ),
            ClapMenuItem::Separator => (PickerItem::separator(), None),
            ClapMenuItem::Title { title, enabled } => {
                let text = egui::RichText::new(title.as_str()).strong();
                let text = if *enabled { text } else { text.weak() };
                (PickerItem::new(text, false).inert(), None)
            }
            ClapMenuItem::BeginSubmenu { label, enabled } => {
                rows.push((PickerItem::separator(), None));
                let text = egui::RichText::new(label.as_str()).italics().weak();
                let text = if *enabled { text } else { text.strikethrough() };
                (PickerItem::new(text, false).inert(), None)
            }
            ClapMenuItem::EndSubmenu => continue,
        };
        rows.push(row);
    }
    if rows.is_empty() {
        let text = egui::RichText::new("No plugin menu entries.").color(weak);
        rows.push((PickerItem::new(text, false).inert(), None));
    }
    rows.into_iter().unzip()
}

/// The control an effect's header promotes to a knob, in this order of preference: "Mix",
/// then any name ending in "Mix" ("Output Mix", Surge XT Effects' wet control), then
/// "Dry/Wet", then "Output" — so a mix wins when both exist and the other stays in the
/// body; compared case-insensitively. Read-only and hidden controls never qualify.
pub(crate) fn header_knob_index(controls: &[effects::EffectControl]) -> Option<usize> {
    let usable = |c: &effects::EffectControl| {
        let flags = c.flags();
        !flags.read_only() && !flags.hidden()
    };
    let exact = |wanted: &str| {
        controls
            .iter()
            .position(|c| usable(c) && c.name().eq_ignore_ascii_case(wanted))
    };
    let ends_with_mix = || {
        controls.iter().position(|c| {
            let name = c.name().to_ascii_lowercase();
            usable(c) && name != "mix" && name.ends_with(" mix")
        })
    };
    exact("mix")
        .or_else(ends_with_mix)
        .or_else(|| exact("dry/wet"))
        .or_else(|| exact("output"))
}

/// Where `draw_header_controls` put its widgets (only the tests read them).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct HeaderRects {
    pub knob: Option<egui::Rect>,
    pub bypass: egui::Rect,
    /// The slot's Bypass state before a click this frame flipped it.
    pub bypass_was: Option<bool>,
}

/// The right end of an effect slot's header in the Filters & Effects pane, for a
/// right-to-left layout: the promoted knob (`draw_header_knob`) flush right and the Bypass
/// switch (the power symbol) directly left of it.
fn draw_header_controls(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    accent: Option<egui::Color32>,
) -> HeaderRects {
    let knob = draw_header_knob(ui, slot, accent, BarLayer::Plain);
    let was = slot.is_bypassed();
    let bypass = bypass_toggle(ui, was);
    let clicked = bypass.clicked();
    if clicked {
        slot.toggle_bypass_by_user();
    }
    HeaderRects {
        knob,
        bypass: bypass.rect,
        bypass_was: clicked.then_some(was),
    }
}

/// The power symbol as an effect's on/off: lit while the effect is active, grey while
/// bypassed; a click toggles. The effect slot's Bypass and a plugin's own bypass parameter
/// in the Generic list, the same switch as the chain's.
fn bypass_toggle(ui: &mut egui::Ui, bypassed: bool) -> egui::Response {
    #[cfg(test)]
    BYPASS_TOGGLES_DRAWN.with(|n| n.set(n.get() + 1));
    super::widgets::power_toggle(ui, !bypassed).on_hover_text("Bypass")
}

#[cfg(test)]
thread_local! {
    /// How many `bypass_toggle`s this thread drew: where a test looks for a Bypass.
    static BYPASS_TOGGLES_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// An effect's promoted control (`header_knob_index`) as a small knob, no label, name and
/// value on hover; `None` when it has none. `accent` themes the knob when the caller is
/// outside a plugin-visuals scope (the editor window's bar).
fn draw_header_knob(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    accent: Option<egui::Color32>,
    layer: BarLayer,
) -> Option<egui::Rect> {
    header_knob_index(&slot.controls).map(|index| {
        let control = &slot.controls[index];
        let format = panel_knob_formats(slot.source.plugin_id(), false, &slot.controls)[index]
            .unwrap_or(KnobFormat::Raw {
                decimals: 2,
                suffix: "",
            });
        let draw = |ui: &mut egui::Ui| {
            // Above a docked GUI its readout and type-in box stay in the bar, left of
            // it: the bar is the one place the plugin does not cover, and typing
            // needs this window's keyboard focus, which an overlay window never takes.
            let popups = match layer {
                BarLayer::Plain => KnobPopups::Below,
                BarLayer::Overlay { .. } => KnobPopups::Left,
            };
            // A salt of its own: a bundled panel may draw this control too, in the same window.
            let response = knob_control_ui_with_popups(
                ui,
                egui::Id::new(("header_knob", slot.id)),
                control,
                KnobSize::S,
                format,
                popups,
            );
            let text = format!(
                "{}: {}",
                control.name(),
                format.display(control.value.get())
            );
            super::wrapper_overlay::hover_text(response, layer, text).rect
        };
        match accent {
            Some(accent) => {
                ui.scope(|ui| {
                    *ui.visuals_mut() = theme::plugin_visuals(accent);
                    draw(ui)
                })
                .inner
            }
            None => draw(ui),
        }
    })
}

/// Every effect-chain slot box is this size regardless of content: a
/// slot with more parameters than fit scrolls rather than growing.
const EFFECT_SLOT_WIDTH: f32 = 150.0;
const EFFECT_SLOT_HEIGHT: f32 = 130.0;
/// Vertical budget of the name+Bypass row and separator, so the
/// parameter `ScrollArea`'s `max_height` agrees with them.
const EFFECT_SLOT_HEADER_HEIGHT: f32 = 34.0;
/// Height of the instrument-editor wrapper's top bar: a tab strip plus the bar frame's
/// vertical margins (`wrapper_bar_frame`: 4 above, 2 below), so the tabs get the Browser's
/// height — see `draw_instrument_windows`.
const WRAPPER_BAR_HEIGHT: f32 = TAB_STRIP_HEIGHT + 6.0;
/// The gap between the bar's groups (strip, sidechain, preset, undo): no separator lines,
/// the touching tabs and their baseline already read as the bar's edge.
pub(super) const WRAPPER_BAR_GAP: f32 = 10.0;

/// The wrapper bar's panel: the default top panel's frame with 2 pt more room above the
/// tabs, and no separator line under it (the tab strip's own baseline is the only line).
pub(super) fn wrapper_bar_panel(ctx: &egui::Context, id: &'static str) -> egui::TopBottomPanel {
    let frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin {
        left: 8.0,
        right: 8.0,
        top: 4.0,
        bottom: 2.0,
    });
    egui::TopBottomPanel::top(id)
        .exact_height(WRAPPER_BAR_HEIGHT)
        .frame(frame)
        .show_separator_line(false)
}

/// A plain label on the wrapper bar's fill (`theme::wrapper_bar_fill`), in the
/// panels' plain light grey.
fn bar_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(theme::plain_text_color())
}

/// The first tab of every wrapper, instrument or effect alike: "Native" for a
/// plugin's own GUI, "Slimphonic" for a bundled plugin's host-drawn panel, none
/// (Generic alone) for a plugin with neither.
pub(crate) fn wrapper_first_tab(gui_supported: bool, has_own_panel: bool) -> Option<&'static str> {
    if gui_supported {
        Some("Native")
    } else if has_own_panel {
        Some("Slimphonic")
    } else {
        None
    }
}

/// The tab a wrapper shows until the user picks one: its first tab, if it has one.
fn default_wrapper_tab(first_tab: Option<&str>) -> crate::WrapperTab {
    if first_tab.is_some() {
        crate::WrapperTab::Native
    } else {
        crate::WrapperTab::Generic
    }
}

/// What `wrapper_tab_strip` drew: the tab clicked, and the bar's fill and baseline
/// (only the tests read those).
struct WrapperStrip {
    clicked: Option<crate::WrapperTab>,
    #[cfg_attr(not(test), allow(dead_code))]
    fill: egui::Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    baseline: (egui::Rangef, f32),
}

/// The wrapper bar's tab strip every editor window draws: `first_label`
/// (`wrapper_first_tab`) beside Generic, or Generic alone (permanently
/// active) when there is no first view. The bar stands out from the window:
/// `theme::wrapper_bar_fill` from the window's top edge down to the baseline,
/// and the baseline edge to edge, both over the bar panel's whole width
/// (its clip rect), behind everything the bar draws after the strip.
fn wrapper_tab_strip(
    ui: &mut egui::Ui,
    first_label: Option<&str>,
    effective: crate::WrapperTab,
    accent: egui::Color32,
) -> WrapperStrip {
    let (labels, selected): (Vec<&str>, usize) = match first_label {
        Some(label) => (
            vec![label, "Generic"],
            usize::from(effective == crate::WrapperTab::Generic),
        ),
        None => (vec!["Generic"], 0),
    };
    let strip = wrapper_bar_strip(ui, &labels, selected, accent);
    let clicked = strip.clicked.map(|i| {
        if first_label.is_some() && i == 0 {
            crate::WrapperTab::Native
        } else {
            crate::WrapperTab::Generic
        }
    });
    WrapperStrip {
        clicked,
        fill: strip.fill,
        baseline: strip.baseline,
    }
}

/// What `wrapper_bar_strip` drew: the index of the tab clicked, the bar's fill and baseline.
pub(super) struct BarStrip {
    pub clicked: Option<usize>,
    pub fill: egui::Rect,
    pub baseline: (egui::Rangef, f32),
}

/// A wrapper bar's tab strip over any `labels`, the one every editor window and the Online
/// libraries' window draw (`wrapper_tab_strip` is its plugin form).
pub(super) fn wrapper_bar_strip(
    ui: &mut egui::Ui,
    labels: &[&str],
    selected: usize,
    accent: egui::Color32,
) -> BarStrip {
    // Painted once the baseline is known, but behind the tabs.
    let fill_slot = ui.painter().add(egui::Shape::Noop);
    let bar = ui.clip_rect();
    // The tabs belong to the panel below them, not to the grey bar: each is
    // filled with the window's own background, with the plain strip's
    // colours (the open tab's label in the plugin's accent).
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let style = TabStyle {
        selected_label: accent,
        selected_border: line,
        other: ui.visuals().weak_text_color(),
        other_border: line,
        line,
        baseline: bar.x_range(),
        fill: Some(ui.visuals().panel_fill),
    };
    let strip = tab_strip_styled(ui, labels, selected, TAB_STRIP_HEIGHT, style);
    let fill = egui::Rect::from_x_y_ranges(
        bar.x_range(),
        bar.top()..=strip.baseline_y - TAB_STROKE_WIDTH / 2.0,
    );
    ui.painter().set(
        fill_slot,
        egui::Shape::rect_filled(fill, 0.0, theme::wrapper_bar_fill()),
    );
    BarStrip {
        clicked: strip.clicked,
        fill,
        baseline: (bar.x_range(), strip.baseline_y),
    }
}

/// `egui::Frame::central_panel`'s default `inner_margin`; the wrapper's
/// target size adds it back so the reserved content rect isn't too small.
pub(super) const CENTRAL_PANEL_MARGIN: f32 = 8.0;

/// The largest share of the monitor a wrapper window may take.
const MAX_WRAPPER_SCREEN_SHARE: f32 = 0.9;

/// The most physical pixels a native GUI may have so that its wrapper
/// (GUI + bar + margins) stays within `MAX_WRAPPER_SCREEN_SHARE` of a
/// monitor of `monitor` points.
fn max_native_size_on(monitor: egui::Vec2, ppp: f32) -> (u32, u32) {
    let content = monitor * MAX_WRAPPER_SCREEN_SHARE - wrapper_window_size(egui::Vec2::ZERO);
    (
        (content.x * ppp).floor().max(1.0) as u32,
        (content.y * ppp).floor().max(1.0) as u32,
    )
}

/// `max_native_size_on` for `ctx`'s monitor; `None` until egui knows it.
fn max_native_size(ctx: &egui::Context) -> Option<(u32, u32)> {
    let monitor = ctx.input(|i| i.viewport().monitor_size)?;
    Some(max_native_size_on(monitor, ctx.pixels_per_point()))
}

/// The wrapper window's logical size for a native GUI of `native_size`
/// physical pixels: the GUI plus the wrapper bar and panel margin at
/// `ppp`. Shared by the snap-to-native-size on embed and the min-size
/// floor for a non-resizable plugin.
fn wrapper_size_for_native(native_size: (u32, u32), ppp: f32) -> egui::Vec2 {
    wrapper_window_size(egui::vec2(
        native_size.0 as f32 / ppp,
        native_size.1 as f32 / ppp,
    ))
}

/// `wrapper_size_for_native` for a size a plugin asked for after the first open, within `max`.
fn capped_wrapper_size(native_size: (u32, u32), max: Option<(u32, u32)>, ppp: f32) -> egui::Vec2 {
    let size = max.map_or(native_size, |max| {
        crate::plugin_gui::cap_native_size(native_size, max)
    });
    wrapper_size_for_native(size, ppp)
}

/// After any plugin's GUI is destroyed, no GUI is created for this long: a
/// fast destroy-then-recreate crashed Vital's EGL surface setup (`abort()`),
/// and plugin libraries share process-wide driver state.
const GUI_RECREATE_COOLDOWN_SECS: f64 = 0.5;

/// Whether the recreate cooldown after the last GUI destroy is over at `now`.
fn gui_cooldown_elapsed(any_gui_destroyed_at: Option<f64>, now: f64) -> bool {
    any_gui_destroyed_at.is_none_or(|destroyed_at| now - destroyed_at >= GUI_RECREATE_COOLDOWN_SECS)
}

/// The scale a plugin's native GUI is created at: the user's choice for this
/// plugin in percent (the wrapper bar's scale pill, `PluginPrefs::gui_scale`),
/// else the display scale. Sizes stay physical pixels either way, so the
/// wrapper still converts them with the window's own `ppp`.
pub(crate) fn native_gui_scale(percent: Option<u16>, ppp: f32) -> f32 {
    percent.map_or(ppp, |p| f32::from(p) / 100.0)
}

/// The native GUI's size before its wrapper's viewport is drawn, for the
/// viewport builder: `create` (idempotent) once the recreate cooldown is
/// over, else the last size this viewport learned. Creating during the
/// cooldown would undo it for a GUI the scale pill just threw away; and a
/// builder without the size leaves an open window's size alone.
fn native_size_hint(
    ctx: &egui::Context,
    viewport_id: egui::ViewportId,
    any_gui_destroyed_at: Option<f64>,
    create: impl FnOnce() -> Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    let id = egui::Id::new("native_size_hint").with(viewport_id);
    let now = ctx.input(|i| i.time);
    if !gui_cooldown_elapsed(any_gui_destroyed_at, now) {
        return ctx.memory(|m| m.data.get_temp::<(u32, u32)>(id));
    }
    let size = create();
    if let Some(size) = size {
        ctx.memory_mut(|m| m.data.insert_temp(id, size));
    }
    size
}

/// Whether a native GUI's size is unknown only because the recreate cooldown
/// holds its creation back: its wrapper's builder then gives no size, so an
/// open window keeps its own instead of jumping to the no-size guess.
fn native_size_unknown_in_cooldown(
    ctx: &egui::Context,
    gui_supported: bool,
    native_size_hint: Option<(u32, u32)>,
    any_gui_destroyed_at: Option<f64>,
) -> bool {
    gui_supported
        && native_size_hint.is_none()
        && !gui_cooldown_elapsed(any_gui_destroyed_at, ctx.input(|i| i.time))
}

/// The scale pill's text for a choice (`plugin_prefs::GUI_SCALE_CHOICES`).
fn gui_scale_label(percent: Option<u16>) -> String {
    match percent {
        None => "Auto".to_string(),
        Some(p) => format!("{p} %"),
    }
}

/// The scale pill's hover; `size_fallback` adds that this plugin ignores the
/// host's scale and is sized by it instead.
fn gui_scale_hover(display: f32, size_fallback: bool) -> String {
    let mut text = format!(
        "The scale this plugin draws its own window at, remembered for this \
         plugin. Auto follows the display scale ({display} %); some plugins \
         zoom on top of it themselves (Surge XT)."
    );
    if size_fallback {
        text.push_str(" (scaled by size: this plugin ignores the host scale)");
    }
    text
}

/// What the wrapper bar's scale pill drew and picked.
struct ScalePill {
    #[cfg_attr(not(test), allow(dead_code))]
    rect: egui::Rect,
    /// A choice other than `current`: `Some(None)` is Auto.
    picked: Option<Option<u16>>,
    #[cfg_attr(not(test), allow(dead_code))]
    popup_id: egui::Id,
}

/// The wrapper bar's native-GUI scale pill: the current choice
/// (`GUI_SCALE_CHOICES`), opening the four in the house picker. Only while
/// the Native tab shows a plugin's own GUI (`native_shown`); draws nothing
/// otherwise. A pick is remembered per plugin (`PluginPrefs::set_gui_scale`)
/// and the GUI is created anew at it (`destroy_native_gui_for_rescale`):
/// plugins answer a live `set_scale`/`setContentScaleFactor` unevenly (a JUCE
/// editor relayouts only on the host's `onSize`, DPF applies it late), a
/// fresh GUI always reads it before its first size.
fn gui_scale_pill(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    native_shown: bool,
    layer: BarLayer,
    current: Option<u16>,
    size_fallback: bool,
) -> Option<ScalePill> {
    if !native_shown {
        return None;
    }
    let labels: Vec<String> = crate::plugin_prefs::GUI_SCALE_CHOICES
        .iter()
        .map(|c| gui_scale_label(*c))
        .collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let width = super::widgets::pill_width_for(ui, &label_refs);
    let popup_id = ui.make_persistent_id(("gui_scale_popup", id_salt));
    let open = ui.memory(|m| m.is_popup_open(popup_id));
    let display = (ui.ctx().pixels_per_point() * 100.0).round();
    let response = super::wrapper_overlay::hover_text(
        super::widgets::button_pill(ui, &gui_scale_label(current), open, width),
        layer,
        gui_scale_hover(display, size_fallback),
    );
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let items: Vec<PickerItem> = crate::plugin_prefs::GUI_SCALE_CHOICES
        .iter()
        .zip(&labels)
        .map(|(choice, label)| {
            let text = if choice.is_none() {
                format!("{label} ({display} %)")
            } else {
                label.clone()
            };
            PickerItem::new(text, *choice == current)
        })
        .collect();
    let picked = super::wrapper_overlay::bar_picker(ui, layer, popup_id, &response, width, &items)
        .map(|i| crate::plugin_prefs::GUI_SCALE_CHOICES[i])
        .filter(|choice| *choice != current);
    Some(ScalePill {
        rect: response.rect,
        picked,
        popup_id,
    })
}

/// The padding either side of a lone glyph on a pill: a glyph has no letters
/// to crowd, so it skips the breathing room a label gets, which keeps the
/// keyboard pill clear of the Mix knob in the narrowest native wrapper.
const GLYPH_PILL_PAD: f32 = 6.0;

/// The wrapper bar's keyboard pill, just the keyboard glyph: selected
/// ("typing here"), letters, digits and Space go to the plugin's own GUI;
/// unselected, the DAW grabs them (`embedded_gui::KeyGrab::for_wrapper`).
/// Only while the Native tab shows a plugin's own GUI (`native_shown`): our
/// own panels are drawn in-process and need no grab. Lit in the wrapper's
/// `accent`, as the open tab's label. Whether it was clicked this frame.
fn keyboard_pill(
    ui: &mut egui::Ui,
    native_shown: bool,
    layer: BarLayer,
    typing_here: bool,
    accent: egui::Color32,
) -> Option<egui::Response> {
    if !native_shown {
        return None;
    }
    let width = super::widgets::pill_width_padded(
        ui,
        &[icons::KEYBOARD],
        &egui::FontId::proportional(crate::UI_FONT_SIZE),
        2.0 * GLYPH_PILL_PAD,
        super::widgets::PILL_WIDTH,
    );
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().selection.bg_fill = accent;
            super::widgets::button_pill(ui, icons::KEYBOARD, typing_here, width)
        })
        .inner;
    Some(super::wrapper_overlay::hover_text(
        response,
        layer,
        "Selected: typing here. Letters, digits, Space and Escape go to the \
         plugin's own window (e.g. to name a preset).\n\
         Not selected: the DAW takes the keys. Letters and digits play notes \
         from the computer keyboard and Space plays and stops, even while the \
         plugin's own window has focus.\n\
         Ctrl+Space always plays and stops. Remembered for this plugin.",
    ))
}

/// Plays a frame's grabbed letters and digits (`RoutedKeys::notes`) where the
/// computer keyboard goes (`held_table` routes them as device 1), through its
/// mapping (`keyboard`: root, scale and octave). They are raw X11 events from the plugin GUI's own connection,
/// where auto-repeat arrives as release+press pairs (`HeldKeys` absorbs them).
fn play_grabbed_keys(
    ctx: &egui::Context,
    held: &mut crate::computer_keyboard::HeldKeys,
    notes: &[(egui::Key, bool)],
    keyboard: crate::computer_keyboard::KeyboardLayout,
    held_table: &crate::midi::KeyboardNotes,
) {
    let now = ctx.input(|i| i.time);
    for &(key, pressed) in notes {
        if pressed {
            let note = crate::computer_keyboard::note_for_physical_key(key, keyboard);
            if let Some(note) = held.press(key, note) {
                held_table.note_on(note, 100);
            }
        } else {
            held.release(key, now);
        }
    }
    for note in held.due_offs(now) {
        held_table.note_off(note);
    }
    if held.has_pending_release() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(
            crate::computer_keyboard::RELEASE_GRACE_SECS,
        ));
    }
}

/// Throws a plugin's native GUI away so that it is created anew, at a new
/// scale, once the recreate cooldown the caller starts is over: the plugin's
/// GUI first, then its companion window, like every teardown.
fn destroy_native_gui_for_rescale(
    gui: &dyn PluginGuiAccess,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
) {
    gui.gui_destroy();
    *embedded_gui = None;
}

/// The wrapper window's size for `content` drawn inside it: the content
/// plus the `CentralPanel` margin on every side (a measured panel probes
/// inside one, so without it the window insets the content twice) and
/// the wrapper bar.
fn wrapper_window_size(content: egui::Vec2) -> egui::Vec2 {
    content
        + egui::vec2(
            2.0 * CENTRAL_PANEL_MARGIN,
            WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        )
}

// Shared native-GUI embedding, driving both the instrument-editor and
// effect-editor wrappers: `clap.gui` has no instrument/effect concept.

/// Reaches a loaded plugin's native GUI through either an instrument
/// track's `Arc<TrackHandle>` or an effect chain's `Arc<EffectSlot>`, so
/// `draw_native_gui_or_fallback` has one implementation. Each method takes
/// its own short-lived lock.
pub(super) trait PluginGuiAccess {
    fn gui_supported(&self) -> bool;
    fn gui_create(&self, pixels_per_point: f32, max: Option<(u32, u32)>) -> Option<(u32, u32)>;
    fn gui_embed(&self, x11_window: u64) -> bool;
    fn gui_show(&self);
    fn gui_hide(&self);
    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)>;
    fn gui_set_focus(&self, focused: bool);
    fn gui_pump(&self) -> Option<std::time::Duration>;
    fn gui_take_pending_resize(&self) -> Option<(u32, u32)>;
    fn gui_was_closed(&self) -> bool;
    fn gui_destroy(&self);
    fn gui_external_window(&self) -> bool;
    fn gui_set_external_window_visible(&self, visible: bool, title: &str, ppp: f32) -> bool;
    fn gui_external_window_visible(&self) -> bool;
}

/// What owns a plugin's main-thread half (`plugin_gui::NativeGui`): a
/// track's instrument or an effect slot.
trait NativeGuiOwner {
    fn with_native_gui<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R>;
    /// Whether the plugin can embed a GUI, cached after the first check.
    fn gui_supported_cache(&self) -> &crate::plugin_gui::GuiSupportedCache;
}

impl NativeGuiOwner for crate::audio::TrackHandle {
    fn with_native_gui<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        self.with_native_gui_mut(f)
    }
    fn gui_supported_cache(&self) -> &crate::plugin_gui::GuiSupportedCache {
        crate::audio::TrackHandle::gui_supported_cache(self)
    }
}

impl NativeGuiOwner for effects::EffectSlot {
    fn with_native_gui<R>(
        &self,
        f: impl FnOnce(&mut dyn crate::plugin_gui::NativeGui) -> R,
    ) -> Option<R> {
        self.with_native_gui_mut(f)
    }
    fn gui_supported_cache(&self) -> &crate::plugin_gui::GuiSupportedCache {
        &self.gui_supported_cache
    }
}

/// Every method runs through the owner's `native_gui` mutex, a plain
/// blocking lock the audio thread never touches, for CLAP and VST3 alike.
///
/// The second field is the plugin's library file: a web-installed plugin's first GUI
/// creation then runs under an editor marker (`web_catalog::editor_marks`), and while its
/// marker was left behind by a crash the GUI is not created at all (Retry clears it).
struct NativeGuiAccess<'a, O: NativeGuiOwner>(&'a O, Option<&'a std::path::Path>);

impl<O: NativeGuiOwner> NativeGuiAccess<'_, O> {
    fn held(&self) -> bool {
        self.1
            .is_some_and(crate::web_catalog::editor_marks::is_held)
    }
    fn mark(&self) -> Option<crate::web_catalog::probe::Guard> {
        self.1.and_then(crate::web_catalog::editor_marks::arm)
    }
}

impl<O: NativeGuiOwner> PluginGuiAccess for NativeGuiAccess<'_, O> {
    // Cached: a plugin's GUI support never changes after the first check.
    // A held editor is not asked (a VST3 view is created by the question) and not cached.
    fn gui_supported(&self) -> bool {
        if self.held() {
            return true;
        }
        self.0.gui_supported_cache().get_or_init(|| {
            let _marked = self.mark();
            self.0
                .with_native_gui(|gui| gui.supported())
                .unwrap_or(false)
        })
    }
    fn gui_create(&self, pixels_per_point: f32, max: Option<(u32, u32)>) -> Option<(u32, u32)> {
        if self.held() {
            return None;
        }
        self.0
            .with_native_gui(|gui| {
                // Only the first creation is the risky one; the calls after it are idempotent.
                let _marked = if gui.gui_created() { None } else { self.mark() };
                gui.create_fitted(pixels_per_point, max)
            })
            .flatten()
    }
    fn gui_embed(&self, x11_window: u64) -> bool {
        if self.held() {
            return false;
        }
        self.0
            .with_native_gui(|gui| {
                let _marked = self.mark();
                gui.embed(x11_window)
            })
            .unwrap_or(false)
    }
    fn gui_show(&self) {
        let _ = self.0.with_native_gui(|gui| gui.show());
    }
    fn gui_hide(&self) {
        let _ = self.0.with_native_gui(|gui| gui.hide());
    }
    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.0
            .with_native_gui(|gui| gui.set_size(width, height))
            .flatten()
    }
    fn gui_set_focus(&self, focused: bool) {
        let _ = self.0.with_native_gui(|gui| gui.set_focus(focused));
    }
    fn gui_pump(&self) -> Option<std::time::Duration> {
        self.0.with_native_gui(|gui| gui.pump()).flatten()
    }
    fn gui_take_pending_resize(&self) -> Option<(u32, u32)> {
        self.0
            .with_native_gui(|gui| gui.take_pending_resize())
            .flatten()
    }
    fn gui_was_closed(&self) -> bool {
        self.0
            .with_native_gui(|gui| gui.was_closed())
            .unwrap_or(false)
    }
    fn gui_destroy(&self) {
        let _ = self.0.with_native_gui(|gui| gui.destroy());
    }
    fn gui_external_window(&self) -> bool {
        self.0
            .with_native_gui(|gui| gui.external_window())
            .unwrap_or(false)
    }
    fn gui_set_external_window_visible(&self, visible: bool, title: &str, ppp: f32) -> bool {
        self.0
            .with_native_gui(|gui| gui.set_external_window_visible(visible, title, ppp))
            .unwrap_or(false)
    }
    fn gui_external_window_visible(&self) -> bool {
        self.0
            .with_native_gui(|gui| gui.external_window_visible())
            .unwrap_or(false)
    }
}

/// The wrapper bar's button for a plugin whose GUI is a window of its own
/// (`NativeGui::external_window`): it opens and closes that window, and
/// shows it open while it is, so the plugin closing it itself turns the
/// button off. While open, the window comes and goes with its wrapper (a
/// closed editor hides it; reopening the editor shows it again) and is
/// serviced at its timers' rate like an embedded GUI. Draws nothing for any
/// other plugin; returns the button's rect when drawn.
fn external_window_button(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    gui: &dyn PluginGuiAccess,
    title: &str,
) -> Option<egui::Rect> {
    if !gui.gui_external_window() {
        return None;
    }
    let ppp = ctx.pixels_per_point();
    let mut open = gui.gui_external_window_visible();
    if open {
        // Shown again after the wrapper was closed and reopened; a no-op
        // while it shows.
        open = gui.gui_set_external_window_visible(true, title, ppp);
    }
    ui.add_space(WRAPPER_BAR_GAP);
    let label = format!("{} Plugin window", icons::EXTERNAL_WINDOW);
    let response = super::widgets::pill_toggle(ui, &label, open).on_hover_text(if open {
        "Close the plugin's own window"
    } else {
        "Open the plugin's own window: it can't be shown inside this one"
    });
    if response.clicked() {
        open = gui.gui_set_external_window_visible(!open, title, ppp);
    }
    if open {
        let next = gui.gui_pump();
        schedule_native_gui_service(ctx, next, std::time::Duration::ZERO);
    }
    Some(response.rect)
}

/// The wrapper bar's Retry for a plugin whose editor crashed while opening last time
/// (`web_catalog::editor_marks`): drawn only while that marker is left, and a click clears it,
/// so the next frame creates the editor again (marked anew). Returns whether it was clicked.
fn editor_retry_pill(ui: &mut egui::Ui, plugin: Option<&std::path::Path>) -> bool {
    let Some(plugin) = plugin.filter(|p| crate::web_catalog::editor_marks::is_held(p)) else {
        return false;
    };
    ui.add_space(WRAPPER_BAR_GAP);
    let response = super::widgets::pill_button(ui, "Retry").on_hover_text(
        "The editor crashed while opening last time, so it was not opened again by itself. \
         Try to open it again",
    );
    if response.clicked() {
        crate::web_catalog::editor_marks::retry(plugin);
        return true;
    }
    false
}

/// While a wrapper is hidden but its native GUI still exists, the GUI is
/// serviced at most this often: enough to keep a VST3 view's X11 queue
/// and a CLAP plugin's message loop drained, without frames at its
/// timers' full rate for a window nobody sees.
const HIDDEN_GUI_SERVICE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// How soon the next frame comes while a companion window is still
/// looking for its wrapper to dock into.
const DOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

/// The repaint delay that makes the next frame land `wait` from now.
/// egui brings every delayed repaint forward by its predicted frame time
/// (`InputState::predicted_dt`, about 17 ms): a request for less than that
/// becomes "right now", and a GUI asking to be serviced every 16 ms kept
/// the app repainting at the display's full rate.
pub(crate) fn repaint_delay_for(
    wait: std::time::Duration,
    predicted_dt: f32,
) -> std::time::Duration {
    wait + std::time::Duration::try_from_secs_f32(predicted_dt).unwrap_or_default()
}

/// Schedules the frame that next services a native GUI, `next` from its
/// `pump` (nothing if it has nothing scheduled), no sooner than `floor`.
fn schedule_native_gui_service(
    ctx: &egui::Context,
    next: Option<std::time::Duration>,
    floor: std::time::Duration,
) {
    if let Some(wait) = next {
        let predicted_dt = ctx.input(|i| i.predicted_dt);
        ctx.request_repaint_after(repaint_delay_for(wait.max(floor), predicted_dt));
    }
}

/// A plugin wrapper viewport's builder: its title plus the app id that lets
/// `EmbeddedPluginGui::try_dock` find its X11 window
/// (`embedded_gui::wrapper_app_id`). Both wrappers start from this.
pub(super) fn plugin_wrapper_builder(
    viewport_id: egui::ViewportId,
    title: impl Into<String>,
) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(title)
        .with_app_id(crate::embedded_gui::wrapper_app_id(viewport_id))
}

/// Draws a plugin's embedded native GUI (Native tab) or falls back to
/// `draw_fallback`: the create/embed/resize-follow/destroy-cooldown
/// dance shared by the instrument and effect wrappers. `embedded_gui` and
/// `gui_hidden_since` (`Track::gui_hidden_since`) are the caller's per-slot
/// storage. Must run inside a viewport built by `plugin_wrapper_builder`.
///
/// A fresh embed docks and maps the companion window before the plugin's
/// `set_parent` (`gui_embed`): baseview discovers its ancestors' mapped state
/// once, at window creation, and only learns of later changes through events
/// it selects on those ancestors, so a companion docked and mapped after that
/// is easily missed and the plugin then never draws. Until then (a frame or
/// two) the plugin is not called at all, as CLAP requires.
///
/// Once docked (`EmbeddedPluginGui::try_dock`), the GUI is shown exactly
/// while its wrapper is: the X server maps and unmaps it with the
/// wrapper, so nothing here reacts to focus or window moves.
///
/// `any_gui_destroyed_at`: no GUI is created within
/// `GUI_RECREATE_COOLDOWN_SECS` of any plugin's destroy. `gui_scale` is
/// what the GUI is created at (`native_gui_scale`).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_native_gui_or_fallback(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    active_tab_is_native: bool,
    gui: &dyn PluginGuiAccess,
    gui_scale: f32,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
    gui_hidden_since: &mut Option<f64>,
    any_gui_destroyed_at: Option<f64>,
    overflow_hint_salt: impl std::hash::Hash,
    slot_label: &str,
    draw_fallback: impl FnOnce(&mut egui::Ui),
) {
    if !active_tab_is_native {
        // Switched away from the Native tab while embedded: hide, don't
        // destroy; the hidden clock starts (once: this runs every frame
        // the Generic tab shows).
        if let Some(win) = embedded_gui.as_mut() {
            win.hide();
            if !win.plugin_parented() {
                draw_fallback(ui);
                return;
            }
            gui.gui_hide();
            gui_hidden_since.get_or_insert(ctx.input(|i| i.time));
            // Keep servicing the plugin's own event loop while merely
            // hidden: a VST3 view's `Linux::IRunLoop` fds are its own X11
            // connection, and going unserviced while this tab shows would
            // let that queue back up (`plans/20260920.Vst3Gui.md`'s risk
            // callout). CLAP's timers tolerate this better, but there's no
            // reason to skip it there either.
            let next = gui.gui_pump();
            schedule_native_gui_service(ctx, next, HIDDEN_GUI_SERVICE_INTERVAL);
        }
        draw_fallback(ui);
        return;
    }

    // Reserve the space now (before we know whether embedding actually
    // succeeds this frame) so layout doesn't jump once it does.
    let content_rect = ui.available_rect_before_wrap();
    ui.allocate_rect(content_rect, egui::Sense::hover());

    // Only a genuinely fresh embed reaches this; a reopen keeps
    // `embedded_gui`. See the doc comment for the cooldown.
    let now = ctx.input(|i| i.time);
    let cooldown_elapsed = gui_cooldown_elapsed(any_gui_destroyed_at, now);
    if embedded_gui.is_none() && !cooldown_elapsed {
        // Nothing else may bring a frame once the cooldown is over.
        let left = any_gui_destroyed_at.map_or(0.0, |at| at + GUI_RECREATE_COOLDOWN_SECS - now);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.0)));
    }

    if embedded_gui.is_none() && cooldown_elapsed {
        let created = gui.gui_create(gui_scale, max_native_size(ctx));
        if let Some(native_size) = created {
            if let Ok(mut win) = crate::embedded_gui::EmbeddedPluginGui::new() {
                win.set_waker(ctx);
                *embedded_gui = Some(win);
                // Snap to the plugin's preferred size once; a fixed
                // literal on later frames doesn't fight a manual resize
                // (egui only reacts to a changed value).
                let ppp = ctx.pixels_per_point();
                let target = wrapper_size_for_native(native_size, ppp);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
            }
        }
    }

    // Parent the plugin into the companion only once the companion is docked
    // and mapped (see the doc comment).
    if let Some(win) = embedded_gui.as_mut() {
        if !win.plugin_parented() {
            let docked = win.try_dock(&crate::embedded_gui::wrapper_app_id(ctx.viewport_id()));
            if !docked && win.docking() {
                // `try_dock` retries once per frame.
                win.pump();
                schedule_native_gui_service(ctx, Some(DOCK_RETRY_INTERVAL), DOCK_RETRY_INTERVAL);
                return;
            }
            // Docked, or out of attempts and floating.
            if let Some(native_size) = gui.gui_create(gui_scale, max_native_size(ctx)) {
                let ppp = ctx.pixels_per_point();
                let (w, h) = clamped_native_size(native_size, content_rect, ppp);
                if let Some((x, y)) = companion_origin(ctx, docked, content_rect, ppp) {
                    win.sync_rect(x, y, w, h);
                }
            }
            win.flush_sync();
            if gui.gui_embed(win.window_id()) {
                win.set_plugin_parented();
            } else {
                // The companion's Drop destroys it; falls through to the
                // fallback panel.
                *embedded_gui = None;
            }
        }
    }

    // A plugin that closed its own GUI tears down like a wrapper close.
    let plugin_closed_its_gui = embedded_gui.is_some() && gui.gui_was_closed();
    if plugin_closed_its_gui {
        gui.gui_destroy();
        *embedded_gui = None;
    }

    if let Some(win) = embedded_gui.as_mut() {
        // Actively shown this frame: tell the plugin (a no-op unless it
        // was hidden).
        gui.gui_show();
        *gui_hidden_since = None;

        let ppp = ctx.pixels_per_point();
        let was_docked = win.is_docked();
        let docked = win.try_dock(&crate::embedded_gui::wrapper_app_id(ctx.viewport_id()));
        // baseview selects its events on the new parent only after it sees
        // the ReparentNotify; mapping a frame after a re-dock lets it, so the
        // map isn't lost.
        let just_redocked = docked && !was_docked;
        // The wrapper, or the plugin's own window inside it, has the keys.
        let focused = ctx.input(|i| i.focused) || win.has_input_focus();
        gui.gui_set_focus(focused);

        // Drain a plugin-initiated resize before computing this frame's
        // target size, so `content_rect` reflects it next frame instead
        // of fighting it.
        if let Some((w, h)) = gui.gui_take_pending_resize() {
            // The same rule as the first open: the GUI plus bar and margins,
            // within the screen.
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(capped_wrapper_size(
                (w, h),
                max_native_size(ctx),
                ppp,
            )));
        }

        // Follow the wrapper's content rect when the plugin is resizable
        // (`gui_set_size` is `None` otherwise: CLAP checks `can_resize`).
        // Sync the companion window to the size the plugin actually
        // applied (after `adjust_size`), not the requested one; the
        // mismatch left it fighting the plugin's layout every frame.
        // Clamped to the content rect either way. Both calls are no-ops
        // while the size is unchanged, so a wrapper drag sends nothing.
        let native_size = gui.gui_create(gui_scale, max_native_size(ctx));
        let (content_w, content_h) = content_px(content_rect, ppp);
        let applied_size = gui.gui_set_size(content_w.max(1), content_h.max(1));
        let (mut target_w, mut target_h) =
            applied_size.unwrap_or_else(|| native_size.unwrap_or((content_w, content_h)));
        target_w = target_w.min(content_w.max(1));
        target_h = target_h.min(content_h.max(1));
        if just_redocked {
            ctx.request_repaint();
        } else if let Some((x, y)) = companion_origin(ctx, docked, content_rect, ppp) {
            win.sync_rect(x, y, target_w, target_h);
        }
        // The plugin didn't honor the resize and overflows: a visible
        // hint rather than silently missing controls.
        if applied_size.is_none() {
            if let Some(native) = native_size {
                if native.0 > content_w || native.1 > content_h {
                    let msg = format!(
                        "{slot_label} needs at least {}x{} — enlarge this window to see all of it",
                        native.0, native.1
                    );
                    egui::Area::new(egui::Id::new(("gui_overflow_hint", overflow_hint_salt)))
                        .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(6.0, -6.0))
                        .order(egui::Order::Foreground)
                        .show(ctx, |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.colored_label(theme::palette().status_error, msg);
                            });
                        });
                }
            }
        }
        win.pump();
        // The next frame comes when the plugin's own timers are due; a
        // grabbed key or a ready plugin fd wakes one sooner (`fd_waker`);
        // nothing else about an open GUI needs a frame.
        let next = gui.gui_pump();
        schedule_native_gui_service(ctx, next, std::time::Duration::ZERO);
        if win.docking() {
            // `try_dock` retries once per frame.
            schedule_native_gui_service(ctx, Some(DOCK_RETRY_INTERVAL), DOCK_RETRY_INTERVAL);
        }
    } else {
        draw_fallback(ui);
    }
}

/// The content rect in physical pixels.
fn content_px(content_rect: egui::Rect, ppp: f32) -> (u32, u32) {
    (
        (content_rect.width() * ppp).round() as u32,
        (content_rect.height() * ppp).round() as u32,
    )
}

/// The plugin's native size, clamped to the content rect.
fn clamped_native_size(native: (u32, u32), content_rect: egui::Rect, ppp: f32) -> (u32, u32) {
    let (content_w, content_h) = content_px(content_rect, ppp);
    (
        native.0.min(content_w.max(1)),
        native.1.min(content_h.max(1)),
    )
}

/// Where the companion goes, in physical pixels: docked, it sits inside the
/// wrapper; floating, it tracks the wrapper's screen position (`None` until
/// that is known).
fn companion_origin(
    ctx: &egui::Context,
    docked: bool,
    content_rect: egui::Rect,
    ppp: f32,
) -> Option<(i32, i32)> {
    let origin = if docked {
        Some(egui::Pos2::ZERO)
    } else {
        ctx.input(|i| i.viewport().inner_rect).map(|r| r.min)
    };
    origin.map(|o| {
        (
            ((o.x + content_rect.min.x) * ppp).round() as i32,
            ((o.y + content_rect.min.y) * ppp).round() as i32,
        )
    })
}

/// The app's own in-flight Browser-pane sample drag, as seen from *any*
/// instrument editor's own separate OS viewport — reconstructed by the
/// per-track loop below (`root_global_cursor_pos`/`root_drag_released`)
/// from the ROOT window's own authoritative pointer state, not read
/// from a given editor's own `ctx.input()`. Confirmed live (with a
/// diagnostic overlay on both sides, during the Drum Kit case this was
/// first built for) that an editor window's own pointer state is
/// useless for a drag that started elsewhere: the press landed in the
/// Browser pane's own, separate OS window, and X11's implicit pointer
/// grab keeps routing every subsequent motion and the eventual release
/// to *that* window for the rest of the gesture — the editor window
/// observes none of it, so `ctx.input(|i| i.pointer.hover_pos()/
/// primary_down())` there just stay frozen at whatever they were the
/// instant before the drag began. A genuine OS-level file drop (from
/// the system's own file manager) is unaffected and still read straight
/// off the editor's own `ctx.input()`: XDND actually targets whichever
/// window the file is currently over, unlike this app-internal drag.
#[derive(Clone, Copy)]
pub(crate) struct AppDrag<'a> {
    pub path: &'a Path,
    /// The drag's current position in this viewport's own local
    /// coordinates, computed by the caller as `root_global_cursor_pos -
    /// this_viewport_outer_rect.min` — `None` until the caller has
    /// learned both.
    pub local_pos: Option<egui::Pos2>,
    /// Whether the ROOT window's own pointer was released this frame.
    pub released: bool,
}

/// The ROOT window's pointer in screen space, from its content rect (not the decorated outer
/// rect). The X11 implicit grab ends on release and `hover_pos()` can go `None` on exactly
/// that frame, when the drop needs it, so the last known position is cached every frame and
/// used when the release frame has none.
pub(crate) fn root_global_cursor_pos(ctx: &egui::Context) -> Option<egui::Pos2> {
    let released = ctx.input(|i| i.pointer.any_released());
    let fresh = ctx.input(|i| i.viewport().inner_rect).and_then(|rect| {
        ctx.input(|i| i.pointer.hover_pos())
            .map(|local| rect.min + local.to_vec2())
    });
    let id = egui::Id::new("root_global_cursor_pos_last_known");
    if let Some(pos) = fresh {
        ctx.memory_mut(|m| m.data.insert_temp(id, pos));
        Some(pos)
    } else if released {
        ctx.memory(|m| m.data.get_temp::<egui::Pos2>(id))
    } else {
        None
    }
}

/// Where an instrument editor's content sits on screen, as its own viewport pass last saw
/// it: remembered here because the ROOT pass draws the Tracks pane before the editors.
fn editor_inner_rect_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::new("editor_inner_rect").with(viewport)
}

pub(crate) fn editor_inner_rect(
    ctx: &egui::Context,
    viewport: egui::ViewportId,
) -> Option<egui::Rect> {
    ctx.memory(|m| {
        m.data
            .get_temp::<egui::Rect>(editor_inner_rect_id(viewport))
    })
}

/// Whether a drag at `cursor` (screen space) is over one of the open editor windows'
/// content rects. The X11 grab routes the whole gesture, release included, to the ROOT
/// window, so the Tracks pane still sees the cursor "over" a lane that an editor window
/// covers; the editor resolves the drop itself, so the pane must neither light up nor accept
/// it.
pub(crate) fn drop_claimed_by_viewport(
    cursor: Option<egui::Pos2>,
    editor_inner_rects: impl IntoIterator<Item = egui::Rect>,
) -> bool {
    cursor.is_some_and(|c| editor_inner_rects.into_iter().any(|r| r.contains(c)))
}

impl crate::SlimphonicApp {
    /// True while a Browser sample drag is over an open instrument editor window: computed
    /// once per frame before the Tracks pane draws, which then ignores the pointer.
    pub(crate) fn wav_drop_claimed_by_editor(&self, ctx: &egui::Context) -> bool {
        if !matches!(self.dragging, Some(DragPayload::Wav(_))) {
            return false;
        }
        let rects = self
            .tracks
            .iter()
            .filter(|t| t.show_editor)
            .filter_map(|t| editor_inner_rect(ctx, t.editor_viewport_id()));
        drop_claimed_by_viewport(root_global_cursor_pos(ctx), rects)
    }
}

/// Which bundled instrument (if any) `plugin_id` names — the one place
/// that resolves a plugin id into "this instrument has its own
/// dedicated, Slimphonic-drawn panel (`draw_instrument_panel`'s own
/// dispatch below) instead of relying on a real `clap.gui`." Unlike a
/// hosted third-party synth's Native tab (a genuinely separate
/// embedded window), these have no such window at all -- but they
/// still have a *preferred, non-generic* view, the same shape as
/// Native/Generic conceptually, just drawn in-process instead of
/// embedded.
///
/// Every site that needs this (the wrapper's tab label/window sizing,
/// `draw_instrument_panel`'s own content dispatch, the Drum Kit
/// drag-and-drop check) matches on this one resolved value now,
/// instead of each independently repeating the same three `plugin_id
/// ==` comparisons — consolidated after an adversarial review found
/// four separate copies of the identical check, meaning a fourth
/// bundled dedicated-panel instrument would have needed updating in
/// several places to stay in sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BundledInstrumentKind {
    TriadicSynth,
    Sampler,
    DrumKit,
    /// The Drum Kit's engine with a host-side pattern (`groovebox_ui`).
    Groovebox,
    Luthier,
}

impl BundledInstrumentKind {
    pub(crate) fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        if plugin_id == crate::BUNDLED_TRIADIC_SYNTH_ID {
            Some(Self::TriadicSynth)
        } else if plugin_id == crate::BUNDLED_SAMPLER_ID {
            Some(Self::Sampler)
        } else if plugin_id == crate::BUNDLED_DRUMKIT_ID {
            Some(Self::DrumKit)
        } else if plugin_id == crate::BUNDLED_GROOVEBOX_ID {
            Some(Self::Groovebox)
        } else if plugin_id == crate::BUNDLED_LUTHIER_ID {
            Some(Self::Luthier)
        } else {
            None
        }
    }
}

/// The knob format each of `controls` is drawn with, where its panel
/// declares one (a non-linear knob, and every Luthier knob); `None` for a
/// control drawn linearly or not as a knob. Walks the same dispatch as the
/// editor windows: a bundled panel by `plugin_id`, and for an instrument
/// the ADSR cluster the Sampler, Triadic Synth and generic panels draw
/// once all of `ADSR_PARAM_NAMES` exist. `is_instrument` picks between an
/// instrument's panel and an effect's.
pub(crate) fn panel_knob_formats(
    plugin_id: Option<&str>,
    is_instrument: bool,
    controls: &[effects::EffectControl],
) -> Vec<Option<KnobFormat>> {
    let mut formats: Vec<Option<KnobFormat>> = vec![None; controls.len()];
    let instrument = plugin_id
        .filter(|_| is_instrument)
        .and_then(BundledInstrumentKind::from_plugin_id);
    let effect = plugin_id
        .filter(|_| !is_instrument)
        .and_then(effects::BundledEffectKind::from_plugin_id);
    // Only the two bundled panels with an envelope cluster draw one; the
    // generic panel matches nothing by name.
    let draws_adsr_cluster = matches!(
        instrument,
        Some(BundledInstrumentKind::TriadicSynth | BundledInstrumentKind::Sampler)
    );
    if draws_adsr_cluster {
        let slots = adsr_indices(controls);
        for (slot, index) in slots.into_iter().flatten().enumerate() {
            formats[index] = adsr_cluster_format(slot);
        }
    }
    for (index, (format, control)) in formats.iter_mut().zip(controls).enumerate() {
        let name_cell = control.name();
        let name: &str = &name_cell;
        let declared = match (instrument, effect) {
            (Some(BundledInstrumentKind::TriadicSynth), _) => {
                super::triadic_synth_ui::tapered_knob_format(name)
            }
            (Some(BundledInstrumentKind::Luthier), _) => {
                super::luthier_ui::knob_format_of(name).map(|f| f(control))
            }
            (Some(BundledInstrumentKind::DrumKit | BundledInstrumentKind::Groovebox), _) => {
                super::drumkit_ui::tapered_knob_format(index)
            }
            (_, Some(effects::BundledEffectKind::Compressor)) => {
                super::compressor_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Gate)) => {
                super::gate_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Delay)) => {
                super::delay_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Reverb)) => {
                super::reverb_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::TransientShaper)) => {
                super::transient_shaper_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::ParametricEq)) => {
                super::parametric_eq_ui::tapered_knob_format(index)
            }
            _ => None,
        };
        if declared.is_some() {
            *format = declared;
        }
    }
    formats
}

/// Declares every control's knob taper from its panel
/// (`panel_knob_formats`) when a plugin loads, so automation turns the
/// knob, not the raw value, even before the panel is first drawn.
/// Drawing a knob declares the same thing again
/// (`widgets::declare_knob_taper`).
pub(crate) fn seed_control_tapers(
    plugin_id: Option<&str>,
    is_instrument: bool,
    controls: &[effects::EffectControl],
) {
    for (control, format) in
        controls
            .iter()
            .zip(panel_knob_formats(plugin_id, is_instrument, controls))
    {
        control
            .range
            .set_taper(format.map_or(crate::taper::Taper::Linear, KnobFormat::taper));
    }
}

/// What the Groovebox arm of `draw_instrument_panel` reads and reports: the track's
/// pattern in, the panel's edits out (applied after the windows' loop).
pub(crate) struct GrooveboxPanelIo<'a> {
    pattern: Option<&'a crate::midi_generator::groovebox::Groovebox>,
    transport_playing: bool,
    /// A running Groovebox Play of this track: where it is in the pattern, and its slot.
    play: Option<(f32, usize)>,
    out: &'a mut Option<super::groovebox_ui::GrooveboxOutput>,
}

/// Picks the dedicated panel for a bundled instrument by exact plugin
/// id (never by name), else the generic panel -- unless `force_generic`
/// (the Generic tab explicitly picked), which always shows the generic
/// raw parameter list regardless of plugin id, the same list a
/// third-party synth's own Generic tab already showed. `drumkit_drag`/
/// `drumkit_drag_resolved` only matter for the Drum Kit arm — see
/// `AppDrag`'s own doc comment. Every *other* arm's drop handling
/// (a sample landing anywhere on its editor loads it the same way
/// dropping on the track's own lane would, CLAP or VST3 alike) is
/// resolved generically one level up, in the per-track loop that calls
/// this — see that loop's own `generic_sample_drops` doc comment.
#[allow(clippy::too_many_arguments)]
fn draw_instrument_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    preset_host: &dyn super::preset_ui::PresetHost,
    test_note_held: &mut bool,
    sampler_waveform_cache: &mut super::sampler_ui::WaveformCache,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    drumkit_drag: Option<AppDrag<'_>>,
    drumkit_drag_resolved: &mut bool,
    force_generic: bool,
    facts: &PluginFacts,
    sampler_out: &mut super::sampler_ui::SamplerPanelOutput,
    groovebox: GrooveboxPanelIo<'_>,
) -> GenericHeadActions {
    let kind = (!force_generic)
        .then(|| BundledInstrumentKind::from_plugin_id(handle.plugin_id()))
        .flatten();
    match kind {
        Some(BundledInstrumentKind::TriadicSynth) => {
            super::triadic_synth_ui::draw_triadic_synth_panel(
                ui,
                handle,
                track,
                test_note_held,
                Some(preset_host),
            );
        }
        Some(BundledInstrumentKind::Sampler) => {
            *sampler_out = super::sampler_ui::draw_sampler_panel(
                ui,
                handle,
                track,
                sampler_waveform_cache,
                tempo_bpm,
                meter,
            );
        }
        Some(BundledInstrumentKind::DrumKit) => {
            *drumkit_drag_resolved =
                super::drumkit_ui::draw_panel(ui, handle, track, drumkit_drag, Some(preset_host));
        }
        Some(BundledInstrumentKind::Groovebox) => {
            let Some(pattern) = groovebox.pattern else {
                return GenericHeadActions::default();
            };
            let panel = super::groovebox_ui::GrooveboxCtx {
                meter,
                tempo_bpm,
                transport_playing: groovebox.transport_playing,
                play: groovebox.play,
                app_drag: drumkit_drag,
                preset_host: Some(preset_host),
            };
            let out = super::groovebox_ui::draw_panel(ui, handle, track, pattern, panel);
            *drumkit_drag_resolved = out.drag_resolved;
            // Rows and Length change the panel's size: fit the window to it, sent only
            // on a change (every viewport command asks for a repaint).
            let wanted = super::groovebox_ui::window_content_size(pattern, meter);
            let sent_id = egui::Id::new(("groovebox_window_size", Arc::as_ptr(handle) as usize));
            if ui.memory(|m| m.data.get_temp::<egui::Vec2>(sent_id)) != Some(wanted) {
                ui.memory_mut(|m| m.data.insert_temp(sent_id, wanted));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(wrapper_window_size(
                        wanted,
                    )));
            }
            *groovebox.out = Some(out);
        }
        Some(BundledInstrumentKind::Luthier) => {
            let salt = Arc::as_ptr(handle) as usize;
            let readout = track.luthier_readouts();
            if let Some(workshop) = super::luthier_ui::draw_luthier_panel(
                ui,
                &handle.controls,
                readout,
                salt,
                Some(preset_host),
            ) {
                // Workshop opens or closes rows: fit the window to the
                // panel's measured size for the new state.
                let content = super::luthier_ui::measure_panel_size(&handle.controls, workshop);
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(wrapper_window_size(
                        content,
                    )));
            }
            // Keep the readouts live while notes sound, even with the
            // transport stopped (live MIDI), as the Sampler's playhead does.
            if readout.is_some_and(|r| r.voices > 0) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        None => {
            let menu_supported = track
                .with_clap_main_thread(|m| m.context_menu_supported())
                .unwrap_or(false);
            let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                track.with_native_gui_mut(|g| f(g));
            };
            return draw_generic_panel(
                ui,
                &handle.controls,
                None,
                facts,
                Some((track, test_note_held)),
                !track.instrument_readouts().keep_awake(),
                Some(&call_main),
                menu_supported,
            )
            .head;
        }
    }
    GenericHeadActions::default()
}

/// The Generic tab of every wrapper (CLAP or VST3 instrument, CLAP, VST3 or
/// LADSPA effect): the facts line, the Reload button (and an instrument's Test Note
/// button), the sleep checkbox (`may_sleep` is its state), a separator, then every parameter as one plain row in parameter order. Nothing
/// is matched by name, so the look is the same whatever it wraps; `header_knob`
/// is the control an effect's header already shows. Plain on purpose: every text
/// is the default light grey (`theme::plain_text_color`), only the sliders'
/// handles keep the plugin's accent.
#[allow(clippy::too_many_arguments)]
fn draw_generic_panel(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    header_knob: Option<usize>,
    facts: &PluginFacts,
    test_note: Option<(&crate::audio::TrackHandle, &mut bool)>,
    may_sleep: bool,
    call_main: Option<MainThreadCall>,
    context_menu: bool,
) -> DrawnRows {
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = Some(theme::plain_text_color());
        // `horizontal`, not `horizontal_centered`: the latter claims the whole remaining
        // height for this one row and left nothing for the list (seen live: an empty
        // Generic tab).
        ui.horizontal(|ui| {
            draw_facts_line(ui, facts);
        });
        let mut head = GenericHeadActions::default();
        ui.horizontal(|ui| {
            if super::widgets::pill_button(ui, "Reload plugin")
                .on_hover_text("Save the plugin's state, make a new instance with it, same slot")
                .clicked()
            {
                head.reload = true;
            }
            if let Some((track, held)) = test_note {
                test_note_button(ui, track, held);
            }
        });
        let mut checked = may_sleep;
        if super::widgets::checkbox_ui(ui, &mut checked, "May be put to sleep when silent")
            .on_hover_text("Off keeps the plugin processing even when it has nothing to play")
            .changed()
        {
            head.may_sleep = Some(checked);
        }
        if let Some(one_core) = facts.one_core {
            head.keep_on_one_core = keep_on_one_core_row(ui, one_core);
        }
        ui.separator();
        // Not shrunk sideways: the bar stays at the panel's right edge when every module
        // is collapsed.
        let list = egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                generic_control_list(
                    ui,
                    controls,
                    &|i| header_knob == Some(i),
                    call_main,
                    context_menu,
                )
            });
        let mut drawn = list.inner;
        drawn.head = head;
        drawn.list = Some(list.inner_rect);
        drawn
    })
    .inner
}

/// The Generic tab's "Keep on one core" checkbox and the built-in verdict under it; the
/// new state if it was toggled. Greyed for a plugin on the built-in list, which
/// unchecking cannot release.
fn keep_on_one_core_row(ui: &mut egui::Ui, one_core: crate::app_tracks::OneCore) -> Option<bool> {
    let mut checked = one_core.kept;
    let state = super::widgets::WidgetState::active_if(!one_core.listed);
    let changed = super::widgets::widget_state_scope(ui, state, |ui| {
        super::widgets::checkbox_ui(ui, &mut checked, "Keep on one core")
            .on_hover_text(
                "Render this plugin on the audio thread itself, never on another core beside \
                 other tracks: for a plugin that misbehaves with Threads on Auto",
            )
            .changed()
    });
    ui.label(if one_core.listed {
        "Auto: kept on one core (known issue)"
    } else {
        "Auto: may share cores"
    });
    changed.then_some(checked)
}

#[cfg(test)]
mod keep_on_one_core_tests {
    use super::*;
    use crate::app_tracks::OneCore;

    /// Clicks the row's checkbox (press and release on two frames) and returns what the
    /// row reported on each frame.
    fn click_row(one_core: OneCore) -> Vec<Option<bool>> {
        let ctx = crate::fonts::context();
        let mut at = egui::Pos2::ZERO;
        let mut picks = Vec::new();
        let frame =
            |events: Vec<egui::Event>, picks: &mut Vec<Option<bool>>, at: &mut egui::Pos2| {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        *at = ui.cursor().min + egui::vec2(8.0, 8.0);
                        picks.push(keep_on_one_core_row(ui, one_core));
                    });
                });
            };
        frame(Vec::new(), &mut picks, &mut at);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let pos = at;
        frame(
            vec![egui::Event::PointerMoved(pos), press(pos, true)],
            &mut picks,
            &mut at,
        );
        frame(vec![press(pos, false)], &mut picks, &mut at);
        picks
    }

    #[test]
    fn the_checkbox_shows_the_effective_value_and_a_click_turns_it() {
        let kept = OneCore {
            kept: true,
            listed: false,
        };
        assert_eq!(
            click_row(kept).last(),
            Some(&Some(false)),
            "checked, so a click unchecks"
        );
        let shared = OneCore {
            kept: false,
            listed: false,
        };
        assert_eq!(click_row(shared).last(), Some(&Some(true)));
    }

    #[test]
    fn a_listed_plugin_s_checkbox_ignores_clicks() {
        let listed = OneCore {
            kept: true,
            listed: true,
        };
        assert!(click_row(listed).iter().all(Option::is_none));
    }
}

/// A module header's fold triangle in the plain text grey rather than the widget
/// accent `paint_default_icon` reads.
fn plain_fold_icon(ui: &mut egui::Ui, openness: f32, response: &egui::Response) {
    let saved = ui.visuals().widgets.clone();
    let grey = theme::plain_text_color();
    let widgets = &mut ui.visuals_mut().widgets;
    for state in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        state.fg_stroke.color = grey;
    }
    egui::collapsing_header::paint_default_icon(ui, openness, response);
    ui.visuals_mut().widgets = saved;
}

/// A bundled effect's default editor-window size, wrapper bar included.
/// Measured panels lay out inside a probe `CentralPanel`, so its margin
/// is added back once here; otherwise the real window insets the content
/// a second time (~12px too small, `StyleGuideAndTips.md` section 5, step 5).
fn dedicated_effect_window_size(kind: effects::BundledEffectKind) -> [f32; 2] {
    use effects::BundledEffectKind as K;
    let content = match kind {
        // The EQ graph stretches to a fixed width; only height is measured.
        K::ParametricEq => egui::vec2(
            super::parametric_eq_ui::PANEL_WIDTH,
            super::parametric_eq_ui::measure_panel_height(),
        ),
        K::Recorder => super::recorder_ui::measure_panel_size(),
        K::Delay => super::delay_ui::measure_panel_size(),
        K::Reverb => super::reverb_ui::measure_panel_size(),
        K::Gate => super::gate_ui::measure_panel_size(),
        K::Compressor => super::compressor_ui::measure_panel_size(),
        K::Limiter => super::limiter_ui::measure_panel_size(),
        K::Wummsgeber => super::wummsgeber_ui::measure_panel_size(),
        K::Saturation => super::saturation_ui::measure_panel_size(),
        K::TransientShaper => super::transient_shaper_ui::measure_panel_size(),
    };
    wrapper_window_size(content).into()
}

/// One effect slot's editor window: a control per parameter, writing the
/// same atomics the processor reads. Closing clears `show_editor`.
/// Returns whether Space was pressed in this window (its own OS window,
/// so the main window's check never sees it).
#[allow(clippy::too_many_arguments)]
fn draw_effect_editor_window(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    project_dir: Option<&std::path::Path>,
    tempo_bpm: f32,
    // The Tracks pane's grid and meter (the Recorder's ruler, the
    // Wummsgeber's cycle grid).
    grid: crate::span_edit::SnapGrid,
    playhead_beats: f32,
    is_playing: bool,
    any_gui_destroyed_at: Option<f64>,
    // Whose chain the slot sits on: a track or Master.
    owner: crate::RouteTarget,
    // The owner's accent (`effect_owner_accent`): the bar and the panel.
    accent: egui::Color32,
    track_picker: &[SidechainPick],
    window_placements: &mut WindowPlacements,
    facts: &PluginFacts,
    // The user's scale for this plugin's native GUI (`native_gui_scale`).
    gui_scale_choice: Option<u16>,
    keys: EffectWindowKeys,
) -> EffectWindowOutcome {
    if !slot.show_editor.load(Ordering::Relaxed) {
        return EffectWindowOutcome::default();
    }
    // A missing plugin has no controls for a bundled panel to read.
    let bundled = slot
        .source
        .bundled_kind()
        .filter(|_| slot.missing.is_none());
    let viewport_id = effect_viewport_id(slot.id);
    // Checked up front so the default size and the tab strip can be
    // decided before the viewport opens.
    let access = NativeGuiAccess(&**slot, Some(slot.source.path()));
    let gui_supported = access.gui_supported();
    let first_tab = wrapper_first_tab(gui_supported, bundled.is_some());
    let effective_tab = slot
        .wrapper_tab
        .lock_ignore_poison()
        .unwrap_or(default_wrapper_tab(first_tab));
    // A bundled effect's own panel is its first tab; Generic shows the plain list.
    let bundled_panel = bundled.filter(|_| effective_tab == crate::WrapperTab::Native);

    // Dedicated panels have a measured default size; a native GUI sizes
    // off its reported size. `WRAPPER_BAR_HEIGHT` is added either way.
    let gui_scale = native_gui_scale(gui_scale_choice, ctx.pixels_per_point());
    let native_size_hint = if gui_supported {
        native_size_hint(ctx, viewport_id, any_gui_destroyed_at, || {
            access.gui_create(gui_scale, max_native_size(ctx))
        })
    } else {
        None
    };
    let size = if let Some(native_size) = native_size_hint {
        let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
        [v.x, v.y]
    } else if gui_supported {
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else if let Some(kind) = bundled {
        dedicated_effect_window_size(kind)
    } else {
        // Room for a name column beside the generic list's slider column.
        [420.0, 400.0 + WRAPPER_BAR_HEIGHT]
    };
    let mut builder = plugin_wrapper_builder(viewport_id, slot.display_name.clone());
    if !native_size_unknown_in_cooldown(ctx, gui_supported, native_size_hint, any_gui_destroyed_at)
    {
        builder = builder.with_inner_size(size);
    }
    let placement_key = EditorWindow::Effect(slot.id);
    let builder = window_placements.place(builder, placement_key, viewport_id, size.into());
    let mut close_requested = false;
    let mut space_toggled = false;
    let mut recorder_action = None;
    // The editor window's own parameter undo, over the panel it draws.
    let host_panel_shown =
        !(effective_tab == crate::WrapperTab::Native && gui_supported) && !slot.controls.is_empty();
    let mut param_undo = slot.param_undo.lock_ignore_poison();
    let mut undo_step = None;
    let native_shown = effective_tab == crate::WrapperTab::Native && gui_supported;
    let mut gui_scale_picked = None;
    let mut keys_to_plugin_picked = None;
    let mut head_actions = GenericHeadActions::default();
    let mut missing_action: Option<MissingAction> = None;
    let mut new_slot_source: Option<(SlotInput, u64)> = None;
    let mut effect_steps: Vec<EffectStep> = Vec::new();
    let mut playing_keys = false;
    let mut notes = Vec::new();
    let mut keys_feed = crate::computer_keyboard::KeyboardFeed::default();
    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        window_placements.observe(
            placement_key,
            ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
        );
        // Above the main window while the app is in use, like the
        // instrument editor; sent only on a change.
        let (gui_embedded, gui_focused) = slot
            .embedded_gui
            .lock_ignore_poison()
            .as_mut()
            .map_or((false, false), |gui| (true, gui.has_input_focus()));
        let layer = BarLayer::for_wrapper(native_shown && gui_embedded, gui_focused);
        let this_focused = ctx.input(|i| i.focused);
        feed_effect_wrapper_keys(
            &mut keys_feed,
            ctx,
            keys.keyboard_as_midi,
            this_focused,
            native_shown && gui_embedded,
        );
        super::window_placement::note_window_focus(ctx, this_focused || gui_focused);
        let level = super::window_placement::editor_window_level(ctx);
        let level_id = egui::Id::new("effect_window_level_sent").with(viewport_id);
        if ctx.memory(|m| m.data.get_temp::<egui::WindowLevel>(level_id)) != Some(level) {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            ctx.memory_mut(|m| m.data.insert_temp(level_id, level));
        }
        // The same wrapper bar every editor gets (`wrapper_first_tab`).
        wrapper_bar_panel(ctx, "effect_wrapper_bar").show(ctx, |ui| {
            let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                slot.with_native_gui_mut(|g| f(g));
            };
            wrapper_bar_global_menu(
                ui,
                "effect_global_menu",
                slot.context_menu_supported,
                &call_main,
                layer,
            );
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                if let Some(tab) = wrapper_tab_strip(ui, first_tab, effective_tab, accent).clicked {
                    *slot.wrapper_tab.lock_ignore_poison() = Some(tab);
                }
                if native_shown {
                    ui.add_space(WRAPPER_BAR_GAP);
                }
                let size_fallback = native_shown
                    && slot
                        .with_native_gui_mut(|g| g.scale_fallback_applied())
                        .unwrap_or(false);
                gui_scale_picked = gui_scale_pill(
                    ui,
                    slot.id,
                    native_shown,
                    layer,
                    gui_scale_choice,
                    size_fallback,
                )
                .and_then(|pill| pill.picked);
                if let Some(pill) = keyboard_pill(ui, native_shown, layer, keys.to_plugin, accent) {
                    if pill.clicked() {
                        keys_to_plugin_picked = Some(!keys.to_plugin);
                    }
                }
                external_window_button(ctx, ui, &access, &slot.display_name);
                editor_retry_pill(ui, Some(slot.source.path()));
                for kind in [SlotInput::Sidechain, SlotInput::Midi] {
                    if slot.has_input(kind) {
                        ui.add_space(WRAPPER_BAR_GAP);
                        if let Some(source) = draw_slot_source_picker(
                            ui,
                            slot,
                            owner,
                            track_picker,
                            layer,
                            kind,
                            &mut effect_steps,
                        ) {
                            new_slot_source = Some((kind, source));
                        }
                    }
                }
                if host_panel_shown {
                    ui.add_space(WRAPPER_BAR_GAP);
                    undo_step = super::widgets::undo_redo_request(
                        ui,
                        param_undo.can_undo(),
                        param_undo.can_redo(),
                        !ctx.wants_keyboard_input(),
                    );
                }
                // Flush right, level with the tabs; the strip above sets the row's height.
                // No Bypass here: that stays on the slot in the Filters & Effects pane.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    draw_header_knob(ui, slot, Some(accent), layer);
                });
            });
        });
        if let Some(step) = undo_step {
            param_undo.step(step, &slot.controls, None);
        }
        // A new scale: the GUI is created anew after the cooldown this starts.
        let any_gui_destroyed_at = if gui_scale_picked.is_some() {
            destroy_native_gui_for_rescale(&access, &mut slot.embedded_gui.lock_ignore_poison());
            Some(ctx.input(|i| i.time))
        } else {
            any_gui_destroyed_at
        };
        let values_before = ParamUndo::snapshot(&slot.controls);
        egui::CentralPanel::default().show(ctx, |ui| {
            // Host-drawn panel content gets `theme::plugin_visuals()` in
            // the owner's accent; a plugin's own native GUI is unaffected.
            ui.scope(|ui| {
                *ui.visuals_mut() = theme::plugin_visuals(accent);
                draw_plugin_error(ui, &slot.readouts);
                let mut embedded_gui = slot.embedded_gui.lock_ignore_poison();
                let mut gui_hidden_since = slot.gui_hidden_since.lock_ignore_poison();
                draw_native_gui_or_fallback(
                    ctx,
                    ui,
                    native_shown,
                    &access,
                    gui_scale,
                    &mut embedded_gui,
                    &mut gui_hidden_since,
                    any_gui_destroyed_at,
                    viewport_id,
                    &slot.display_name,
                    |ui| {
                        use effects::BundledEffectKind as K;
                        if let Some(kind) = bundled_panel {
                            match kind {
                                K::ParametricEq => {
                                    super::parametric_eq_ui::draw_panel(
                                        ui,
                                        slot.id,
                                        &slot.controls,
                                        sample_rate,
                                        slot.spectrum_tap.as_ref(),
                                    );
                                }
                                K::Recorder => {
                                    (recorder_action, _) = super::recorder_ui::draw_panel(
                                        ui,
                                        slot,
                                        project_dir,
                                        tempo_bpm,
                                        grid.meter,
                                        playhead_beats,
                                        is_playing,
                                    );
                                }
                                K::Delay => {
                                    super::delay_ui::draw_panel(ui, slot);
                                }
                                K::Reverb => {
                                    super::reverb_ui::draw_panel(ui, slot);
                                }
                                K::Gate => {
                                    super::gate_ui::draw_panel(ui, slot);
                                }
                                K::Compressor => {
                                    super::compressor_ui::draw_panel(ui, slot);
                                }
                                K::Limiter => {
                                    super::limiter_ui::draw_panel(ui, slot, sample_rate);
                                }
                                K::Wummsgeber => {
                                    super::wummsgeber_ui::draw_panel(ui, slot, grid, tempo_bpm);
                                }
                                K::Saturation => {
                                    super::saturation_ui::draw_panel(ui, slot);
                                }
                                K::TransientShaper => {
                                    super::transient_shaper_ui::draw_panel(ui, slot);
                                }
                            }
                        } else if let Some(missing) = &slot.missing {
                            missing_action =
                                missing_panel(ui, missing, facts.catalogue_id.is_some());
                        } else if slot.controls.is_empty() {
                            ui.weak("No adjustable parameters.");
                        } else {
                            let call_main =
                                |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                                    slot.with_native_gui_mut(|g| f(g));
                                };
                            head_actions = draw_generic_panel(
                                ui,
                                &slot.controls,
                                header_knob_index(&slot.controls),
                                facts,
                                None,
                                !slot.readouts.keep_awake(),
                                Some(&call_main),
                                slot.context_menu_supported,
                            )
                            .head;
                        }
                    },
                );
                // Keys grabbed by the embedded GUI arrive on its own X11 event
                // queue (drained by `pump()`), never via `ctx.input`. With its
                // keys to the DAW the letters play notes, which the caller sends
                // where the computer keyboard plays (`play_effect_wrapper_keys`).
                if let Some(gui) = embedded_gui.as_mut() {
                    // As the instrument wrapper: once the app has lost the
                    // focus a held note's release never reaches the grab.
                    let own_app_focused = keys.main_window_focused
                        || ctx.input(|i| i.focused)
                        || gui.has_input_focus();
                    playing_keys = keys.keyboard_as_midi && own_app_focused && !keys.to_plugin;
                    gui.set_key_grab(crate::embedded_gui::KeyGrab::for_wrapper(
                        keys.to_plugin,
                        playing_keys,
                    ));
                    let routed = gui.route_keys(|key| {
                        slot.with_native_gui_mut(|g| g.key_event(key))
                            .unwrap_or(false)
                    });
                    space_toggled |= routed.transport;
                    if playing_keys {
                        notes = routed.notes;
                    }
                }
            });
        });
        observe_param_edits(ctx, &mut param_undo, &values_before, &slot.controls);
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            space_toggled = true;
        }
    });
    drop(param_undo);
    crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    if close_requested {
        // A hide, not a destroy; see `EffectSlot::hide_editor`.
        slot.hide_editor(ctx.input(|i| i.time));
    }
    // Re-send Focus for a short window after (re)opening: a single
    // request on the opening frame isn't reliable.
    let mut focus_until = slot.focus_until.lock_ignore_poison();
    if let Some(deadline) = *focus_until {
        let now = ctx.input(|i| i.time);
        if now < deadline {
            ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        } else {
            *focus_until = None;
        }
    }
    drop(focus_until);
    EffectWindowOutcome {
        space_toggled,
        recorder_action,
        gui_scale_picked,
        keys_to_plugin_picked,
        head_actions,
        missing_action,
        new_slot_source,
        effect_steps,
        playing_keys,
        notes,
        keys: keys_feed,
    }
}

/// Feeds an effect wrapper's own key events into the app's one keyboard
/// feed, unless a native GUI is docked in it: that GUI's keys come through
/// the X11 grab (`play_effect_wrapper_keys`) and must not be played twice.
/// A key is owned by one path for its whole press, so a note held through
/// the grab is never released through this feed.
pub(crate) fn feed_effect_wrapper_keys(
    feed: &mut crate::computer_keyboard::KeyboardFeed,
    ctx: &egui::Context,
    enabled: bool,
    window_focused: bool,
    native_gui_docked: bool,
) {
    if !native_gui_docked {
        feed.feed(ctx, enabled, window_focused);
    }
}

/// What an effect wrapper's key grab is decided from.
#[derive(Clone, Copy, Debug, Default)]
struct EffectWindowKeys {
    /// The plugin's keyboard pill is selected (`PluginPrefs::keys_to_plugin`).
    to_plugin: bool,
    /// The computer keyboard plays notes (the app's toggle).
    keyboard_as_midi: bool,
    main_window_focused: bool,
}

/// What one effect editor window decided this frame, applied by the caller.
#[derive(Default)]
struct EffectWindowOutcome {
    space_toggled: bool,
    recorder_action: Option<crate::RecorderPanelAction>,
    /// The scale pill's pick (`Some(None)`: Auto); the GUI is already destroyed.
    gui_scale_picked: Option<Option<u16>>,
    /// The keyboard pill's new state, saved for the plugin by the caller.
    keys_to_plugin_picked: Option<bool>,
    /// The Generic tab's Reload and sleep checkbox.
    head_actions: GenericHeadActions,
    /// A missing plugin's button pressed in the window.
    missing_action: Option<MissingAction>,
    /// A track picked under "New sidechain input:" or "New MIDI input:"
    /// (its id), to route in.
    new_slot_source: Option<(SlotInput, u64)>,
    /// Source picks made in the bar, each already applied (one undo step apiece).
    effect_steps: Vec<EffectStep>,
    /// The window's grab takes the playing letters this frame.
    playing_keys: bool,
    /// The letter and digit (key, pressed) events it grabbed for notes.
    notes: Vec<(egui::Key, bool)>,
    /// The window's own key events for the computer-keyboard driver.
    keys: crate::computer_keyboard::KeyboardFeed,
}

/// The wrapper bar's "Sidechain: [source]" or "MIDI in: [source]" dropdown
/// (`kind`): which track feeds this slot's sidechain, or sends it notes.
/// The MIDI one lists only Instrument tracks (a Schrittmacher on one
/// qualifies), has no "(not routed)" row (a pick without its rope is
/// cleared, `sync_midi_inputs`), and says "New MIDI input:". The sidechain
/// one lists the tracks routed into `owner`, then
/// under "New sidechain input:" every other track that could be routed in;
/// picking one of those asks the caller (the return value) for a gain-0 route
/// plus the source, since the picker cannot reach the app. A source that
/// is no longer routed in stays selected (it still feeds the detector, so a
/// removed cable never silently changes the sound, and undoing the removal
/// restores it), marked "(not routed)"; picking None or a routed track
/// replaces it. The list is a bar picker on `layer`, so it shows above a
/// docked plugin GUI.
fn draw_slot_source_picker(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    owner: crate::RouteTarget,
    picks: &[SidechainPick],
    layer: BarLayer,
    kind: SlotInput,
    steps: &mut Vec<EffectStep>,
) -> Option<u64> {
    let options = slot_source_options(picks, owner, kind);
    let current = slot.input(kind).get();
    let mut selection = sidechain_selection(picks, &options, current);
    if let (SlotInput::Midi, SidechainSelection::NotRouted(_)) = (kind, &selection) {
        selection = SidechainSelection::None;
    }
    let rows = slot_source_rows(picks, owner, kind, &selection);
    let warn = ui.visuals().warn_fg_color;
    let weak = ui.visuals().weak_text_color();
    let pick_text = |t: &SidechainPick| {
        let text = egui::RichText::new(&t.name);
        match t.color {
            Some(color) => text.color(color),
            None => text,
        }
    };
    let not_routed_text =
        |t: &SidechainPick| egui::RichText::new(format!("{} (not routed)", t.name)).color(warn);
    let selected_text = match selection {
        SidechainSelection::None => egui::RichText::new("None"),
        SidechainSelection::Routed(t) => pick_text(t),
        SidechainSelection::NotRouted(t) => not_routed_text(t),
    };
    let (label, popup_name, new_label) = match kind {
        SlotInput::Sidechain => ("Sidechain:", "sidechain_source", "New sidechain input:"),
        SlotInput::Midi => ("MIDI in:", "midi_source", "New MIDI input:"),
    };
    ui.label(bar_text(label));
    let popup_id = ui.make_persistent_id((popup_name, slot.id));
    let open = ui.memory(|m| m.is_popup_open(popup_id));
    let combo = combo_button(ui, selected_text, open, SIDECHAIN_COMBO_WIDTH);
    if combo.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let items: Vec<PickerItem> = rows
        .iter()
        .map(|row| match row {
            SidechainRow::None => PickerItem::new("None", current.is_none()),
            SidechainRow::Routed(t) | SidechainRow::New(t) => {
                PickerItem::new(pick_text(t), current == Some(t.id))
            }
            SidechainRow::NotRouted(t) => PickerItem::new(not_routed_text(t), true).inert(),
            SidechainRow::NoneYet => PickerItem::new(
                egui::RichText::new("(none connected yet)").color(weak),
                false,
            )
            .inert(),
            SidechainRow::Separator => PickerItem::separator(),
            SidechainRow::NewLabel => {
                PickerItem::new(egui::RichText::new(new_label).color(weak), false).inert()
            }
        })
        .collect();
    let picked = super::wrapper_overlay::bar_picker(
        ui,
        layer,
        popup_id,
        &combo,
        SIDECHAIN_COMBO_WIDTH,
        &items,
    );
    let mut new_source = None;
    match picked.and_then(|i| rows.get(i)) {
        Some(SidechainRow::None) => {
            steps.push(EffectStep::Source(slot.id, kind, current));
            slot.set_source(kind, None)
        }
        Some(SidechainRow::Routed(t)) => {
            steps.push(EffectStep::Source(slot.id, kind, current));
            slot.set_source(kind, Some(t.id))
        }
        Some(SidechainRow::New(t)) => new_source = Some(t.id),
        _ => {}
    }
    #[cfg(test)]
    {
        let probed = ui.ctx().data(|d| {
            d.get_temp::<Vec<egui::Rect>>(super::wrapper_overlay::row_probe_id(popup_id))
        });
        if ui.memory(|m| m.is_popup_open(popup_id)) {
            for (row, rect) in rows.iter().zip(probed.unwrap_or_default()) {
                match row {
                    SidechainRow::None => record_sidechain_probe(ui.ctx(), None, rect),
                    SidechainRow::Routed(t) | SidechainRow::New(t) => {
                        record_sidechain_probe(ui.ctx(), Some(t.id), rect)
                    }
                    _ => {}
                }
            }
        }
    }
    let hover = match (kind, selection) {
        (SlotInput::Midi, _) => "Instrument tracks routed into this one send it their \
              notes, in step with its audio. A track under \"New MIDI input\" gets \
              a silent (0 %) route into this one when picked; erasing the cable \
              clears the choice."
            .to_string(),
        (_, SidechainSelection::NotRouted(t)) => format!(
            "{} still feeds this sidechain but is no longer routed into this \
             track. Route it in again in the Mixer, or pick another source.",
            t.name
        ),
        _ => "Tracks routed into this one, at any level. A track under \"New \
              sidechain input\" gets a silent (0 %) route into this one when \
              picked: it feeds the sidechain without being heard."
            .to_string(),
    };
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID), combo.rect));
    let combo_response = super::wrapper_overlay::hover_text(combo, layer, hover);
    // The source was cleared because its track was deleted; the badge
    // stays until the dropdown is next opened.
    if slot.sidechain.cleared.load(Ordering::Relaxed) {
        if combo_response.clicked() {
            slot.sidechain.cleared.store(false, Ordering::Relaxed);
        } else {
            super::wrapper_overlay::hover_text(
                ui.colored_label(warn, icons::WARNING),
                layer,
                "The sidechain source track was deleted.",
            );
        }
    }
    new_source
}

/// A dropdown's closed look, `width` wide, as egui's combo box draws it:
/// `text` at the left, truncated, and the arrow at the right; lit while
/// its list is `open`.
fn combo_button(ui: &mut egui::Ui, text: egui::RichText, open: bool, width: f32) -> egui::Response {
    let height = ui.spacing().interact_size.y;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = if open {
            ui.visuals().widgets.open
        } else {
            *ui.style().interact(&response)
        };
        let painter = ui.painter();
        painter.rect(
            rect.expand(visuals.expansion),
            visuals.rounding,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
        );
        let inner = rect.shrink2(ui.spacing().button_padding);
        let icon = egui::Vec2::splat(ui.spacing().icon_width);
        let galley = egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            inner.width() - ui.spacing().icon_spacing - icon.x,
            egui::TextStyle::Button,
        );
        let text_pos = egui::Align2::LEFT_CENTER
            .align_size_within_rect(galley.size(), inner)
            .min;
        painter.galley(text_pos, galley, visuals.text_color());
        // egui's own combo arrow: a downward triangle in the icon's box.
        let icon_rect = egui::Align2::RIGHT_CENTER.align_size_within_rect(icon, inner);
        let arrow = egui::Rect::from_center_size(
            icon_rect.center(),
            egui::vec2(icon_rect.width() * 0.7, icon_rect.height() * 0.45),
        );
        painter.add(egui::Shape::convex_polygon(
            vec![arrow.left_top(), arrow.right_top(), arrow.center_bottom()],
            visuals.fg_stroke.color,
            egui::Stroke::NONE,
        ));
    }
    response
}

/// Tests only: where the dropdown and each of its entries (`None` = the
/// "None" entry) were drawn last frame, so a test can click them.
#[cfg(test)]
const SIDECHAIN_COMBO_PROBE_ID: &str = "sidechain_combo_probe";
#[cfg(test)]
const SIDECHAIN_ENTRY_PROBE_ID: &str = "sidechain_entry_probe";

#[cfg(test)]
fn record_sidechain_probe(ctx: &egui::Context, entry: Option<u64>, rect: egui::Rect) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(
            SIDECHAIN_ENTRY_PROBE_ID,
        ))
        .push((entry, rect))
    });
}

/// One device the "Claim MIDI" list offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimDevice {
    pub id: crate::midi::DeviceId,
    pub label: String,
    pub present: bool,
}

/// The list's devices: connected ones, then remembered absent ones, the
/// computer keyboard last.
pub(crate) fn claim_devices(registry: &crate::midi::DeviceRegistry) -> Vec<ClaimDevice> {
    let row = |e: &crate::midi::DeviceEntry, keyboard: bool| ClaimDevice {
        id: e.id.clone(),
        label: if keyboard {
            e.id.as_str().to_string()
        } else {
            e.id.short_label().to_string()
        },
        present: e.present,
    };
    let mut rows: Vec<ClaimDevice> = registry
        .listed()
        .into_iter()
        .map(|e| row(e, false))
        .collect();
    rows.extend(registry.keyboard().map(|e| row(e, true)));
    rows
}

/// The list's rows: one per device, the device a track claims but the
/// registry does not know appended as absent.
fn claim_entries(
    devices: &[ClaimDevice],
    claims: &[crate::midi::routing::MidiClaim],
) -> Vec<ClaimDevice> {
    let mut all = devices.to_vec();
    for claim in claims {
        if !all.iter().any(|d| d.id == claim.device) {
            all.push(ClaimDevice {
                id: claim.device.clone(),
                label: claim.device.short_label().to_string(),
                present: false,
            });
        }
    }
    all
}

/// The instrument wrapper bar's "Claim MIDI: [summary]" dropdown: the devices
/// this track always hears, as a check list. Checking one takes that
/// device out of the pool that follows the focus track. Returns the check
/// toggled this frame, applied after the frame as one undo step.
fn draw_claim_picker(
    ui: &mut egui::Ui,
    track_id: u64,
    claims: &[crate::midi::routing::MidiClaim],
    devices: &[ClaimDevice],
    layer: BarLayer,
) -> Option<crate::midi::routing::ClaimAction> {
    ui.label(bar_text("Claim MIDI:"));
    let popup_id = ui.make_persistent_id(("midi_claims", track_id));
    let open = ui.memory(|m| m.is_popup_open(popup_id));
    let summary = crate::midi::routing::claim_summary(claims);
    let combo = combo_button(
        ui,
        egui::RichText::new(summary),
        open,
        SIDECHAIN_COMBO_WIDTH,
    );
    let combo = super::wrapper_overlay::hover_text(
        combo,
        layer,
        "Devices this track always hears. A claimed device no longer follows the focus track.",
    );
    if combo.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let weak = ui.visuals().weak_text_color();
    let entries = claim_entries(devices, claims);
    let items: Vec<PickerItem> = entries
        .iter()
        .map(|device| {
            let name = if device.present {
                device.label.clone()
            } else {
                format!("{} (not connected)", device.label)
            };
            let text = egui::RichText::new(name);
            let text = if device.present {
                text
            } else {
                text.color(weak)
            };
            let on = claims.iter().any(|c| c.device == device.id);
            PickerItem::new(text, on)
        })
        .collect();
    let picked = super::wrapper_overlay::bar_picker(
        ui,
        layer,
        popup_id,
        &combo,
        SIDECHAIN_COMBO_WIDTH,
        &items,
    )?;
    let device = entries.get(picked)?;
    let on = !claims.iter().any(|c| c.device == device.id);
    Some(crate::midi::routing::ClaimAction {
        track_id,
        device: device.id.clone(),
        on,
    })
}

/// The sidechain dropdown's fixed width, so a long track name can't widen
/// the wrapper bar past a narrow panel.
const SIDECHAIN_COMBO_WIDTH: f32 = 110.0;

/// One track as the sidechain dropdown sees it.
pub(crate) struct SidechainPick {
    pub id: u64,
    pub name: String,
    /// `Track::color`, what the Tracks pane draws.
    pub color: Option<egui::Color32>,
    pub kind: crate::TrackKind,
    /// Where this one's output is routed, at any gain: the Mixer's
    /// "Sidechain to ..." is a gain-0 route.
    pub routes_to: Vec<crate::RouteTarget>,
}

/// Every track as the sidechain dropdowns see it, in track order.
pub(crate) fn sidechain_picks(tracks: &[crate::Track]) -> Vec<SidechainPick> {
    tracks
        .iter()
        .map(|t| SidechainPick {
            id: t.id,
            name: t.name.clone(),
            color: t.display_color(),
            kind: t.kind,
            routes_to: t.route_targets.iter().map(|edge| edge.target).collect(),
        })
        .collect()
}

/// What the sidechain dropdown shows as selected.
#[derive(Debug, PartialEq)]
enum SidechainSelection<'a> {
    None,
    Routed(&'a SidechainPick),
    /// Selected, but no longer among `sidechain_options`.
    NotRouted(&'a SidechainPick),
}

impl std::fmt::Debug for SidechainPick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SidechainPick({})", self.id)
    }
}

impl PartialEq for SidechainPick {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

fn sidechain_selection<'a>(
    picks: &'a [SidechainPick],
    options: &[&'a SidechainPick],
    current: Option<u64>,
) -> SidechainSelection<'a> {
    let Some(id) = current else {
        return SidechainSelection::None;
    };
    if let Some(t) = options.iter().find(|t| t.id == id) {
        return SidechainSelection::Routed(t);
    }
    // A deleted source track was already cleared on deletion.
    match picks.iter().find(|t| t.id == id) {
        Some(t) => SidechainSelection::NotRouted(t),
        None => SidechainSelection::None,
    }
}

/// `owner` and everything it feeds, directly or through buses.
fn sidechain_downstream(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
) -> Vec<crate::RouteTarget> {
    let mut downstream = vec![owner];
    let mut i = 0;
    while let Some(&target) = downstream.get(i) {
        let crate::RouteTarget::Track(id) = target else {
            i += 1;
            continue;
        };
        if let Some(t) = picks.iter().find(|t| t.id == id) {
            for &target in &t.routes_to {
                if !downstream.contains(&target) {
                    downstream.push(target);
                }
            }
        }
        i += 1;
    }
    downstream
}

/// The sources the dropdown offers an effect on `owner` (a track or Master)
/// for the input `kind`: the tracks routed into `owner` (any gain), in
/// track order, that `offers` (the sidechain: any but an Automation track,
/// which is never audio) and any track `owner` also feeds, directly or through
/// buses -- a routing cycle that would loop `owner`'s own output back
/// into its detector.
fn slot_source_options(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
) -> Vec<&SidechainPick> {
    let downstream = sidechain_downstream(picks, owner);
    picks
        .iter()
        .filter(|t| t.routes_to.contains(&owner))
        .filter(|t| !downstream.contains(&crate::RouteTarget::Track(t.id)))
        .filter(|t| offers(kind, t.kind))
        .collect()
}

/// Whether a track of `track_kind` can be a source of `kind`: the sidechain
/// takes any audio-making track, MIDI only Instrument tracks (Groups are
/// not offered in v1).
pub(crate) fn offers(kind: SlotInput, track_kind: crate::TrackKind) -> bool {
    match kind {
        SlotInput::Sidechain => track_kind != crate::TrackKind::Automation,
        SlotInput::Midi => track_kind == crate::TrackKind::Instrument,
    }
}

/// The tracks that could become a new sidechain input of `owner`: every one
/// that makes audio and is not routed in already, `owner` itself or
/// downstream of it (a route from there would loop).
fn slot_source_new(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
) -> Vec<&SidechainPick> {
    let downstream = sidechain_downstream(picks, owner);
    picks
        .iter()
        .filter(|t| !t.routes_to.contains(&owner))
        .filter(|t| !downstream.contains(&crate::RouteTarget::Track(t.id)))
        .filter(|t| offers(kind, t.kind))
        .collect()
}

/// One row of the sidechain dropdown, in the order shown.
#[derive(Debug, PartialEq)]
enum SidechainRow<'a> {
    None,
    Routed(&'a SidechainPick),
    /// The selected source that is no longer routed in; only to read.
    NotRouted(&'a SidechainPick),
    /// Shown in place of the routed sources when there are none.
    NoneYet,
    Separator,
    NewLabel,
    New(&'a SidechainPick),
}

fn slot_source_rows<'a>(
    picks: &'a [SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
    selection: &SidechainSelection<'a>,
) -> Vec<SidechainRow<'a>> {
    let mut rows = vec![SidechainRow::None];
    let options = slot_source_options(picks, owner, kind);
    rows.extend(options.iter().map(|&t| SidechainRow::Routed(t)));
    if let SidechainSelection::NotRouted(t) = selection {
        rows.push(SidechainRow::NotRouted(t));
    }
    if options.is_empty() {
        rows.push(SidechainRow::NoneYet);
    }
    let new = slot_source_new(picks, owner, kind);
    if !new.is_empty() {
        rows.push(SidechainRow::Separator);
        rows.push(SidechainRow::NewLabel);
        rows.extend(new.into_iter().map(SidechainRow::New));
    }
    rows
}

/// Opens (or re-foregrounds) an effect slot's editor: the box's own click
/// and the name label's click both land here.
fn open_slot_editor(ui: &egui::Ui, slot: &effects::EffectSlot) {
    // The pane has no app to open through; the request is picked up once
    // per frame by `SlimphonicApp::take_slot_editor_request`.
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(SLOT_EDITOR_REQUEST), slot.id));
}

const SLOT_EDITOR_REQUEST: &str = "slot_editor_request";

impl crate::SlimphonicApp {
    /// Opens the effect editor a Filters & Effects slot asked for this
    /// frame, through the one policy (`open_editor`).
    pub(crate) fn take_slot_editor_request(&mut self, ctx: &egui::Context) {
        let id = ctx.data_mut(|d| d.remove_temp::<u64>(egui::Id::new(SLOT_EDITOR_REQUEST)));
        if let Some(id) = id {
            self.open_editor(crate::editor_window::EditorWindow::Effect(id));
        }
    }
}

/// One row of an effect slot's parameter list in the Filters & Effects pane
/// (`right_aligned_knob`: a label beside a small knob), for `show_rows`.
fn slot_param_row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
        .max(KnobSize::S.px())
}

/// How an effect slot in the Filters & Effects pane colours itself, so an active effect
/// stands out from a bypassed one. Active: the header's underline and the mini curve in the
/// track's accent (the colour of its selected name pill; Master's selection accent), and so
/// are the knobs' value arcs. Bypassed: the underline as plain as the slot's border, and the curve, the knobs'
/// value arcs and every text grey.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SlotLook {
    underline: egui::Color32,
    curve: egui::Color32,
    knob_accent: egui::Color32,
    /// Overrides the slot's text colour (`None`: the pane's own).
    text: Option<egui::Color32>,
}

fn slot_look(bypassed: bool, accent: egui::Color32, visuals: &egui::Visuals) -> SlotLook {
    if bypassed {
        // The inactive state every panel widget shares.
        let look = crate::ui::widgets::inactive_look(visuals);
        SlotLook {
            underline: look.underline,
            curve: look.accent,
            knob_accent: look.accent,
            text: Some(look.text),
        }
    } else {
        SlotLook {
            underline: accent,
            curve: accent,
            knob_accent: accent,
            text: None,
        }
    }
}

/// The share of a slot's width, from its left edge, where a dropped effect
/// lands before it; over the rest it lands after it. Not half: adding after
/// is the default.
const DROP_BEFORE_SHARE: f32 = 0.4;

/// Where an effect dropped at `x` lands in a chain whose slots span `slots`
/// (left to right): the index it is inserted at. In a gap or the left
/// `DROP_BEFORE_SHARE` of a slot, before that slot; over the rest of a slot,
/// right after it; past the last slot (or on an empty chain), appended.
pub(crate) fn effect_drop_index(x: f32, slots: &[egui::Rangef]) -> usize {
    slots
        .iter()
        .position(|span| x < span.min + span.span() * DROP_BEFORE_SHARE)
        .unwrap_or(slots.len())
}

/// The x of the insertion line for a drop at `index` among `slots`: the
/// middle of the gap it lands in, half a `spacing` outside the chain's
/// ends, `fallback` on an empty chain.
fn effect_drop_line_x(index: usize, slots: &[egui::Rangef], spacing: f32, fallback: f32) -> f32 {
    match (
        index.checked_sub(1).and_then(|i| slots.get(i)),
        slots.get(index),
    ) {
        (Some(before), Some(after)) => (before.max + after.min) / 2.0,
        (None, Some(after)) => after.min - spacing / 2.0,
        (Some(before), None) => before.max + spacing / 2.0,
        (None, None) => fallback,
    }
}

/// An effect the user chose for a chain, and where it goes: `Some(index)`
/// to insert before that position, `None` to append.
type PickedEffect = (AnyPluginInfo, Option<usize>);

/// What the user did to one chain this frame, applied by the app once the
/// pane is drawn, each as one app undo step.
#[derive(Default)]
struct ChainEdits {
    /// The effect to add, if any, with where it goes.
    picked: Option<PickedEffect>,
    /// A slot to remove, by `EffectSlot::id`.
    removed: Option<u64>,
    /// A reorder drag ended with the chain in a new order: the slot ids as
    /// they were when it started. The drag reorders live, frame by frame.
    reordered_from: Option<Vec<u64>>,
    /// A missing plugin's action from its slot menu: the slot (`EffectSlot::id`) and what.
    missing: Option<(u64, MissingAction)>,
    /// A reorder drag left the pane: the chain is back in its starting order
    /// and this slot (id, name) is now carried to another track.
    hand_off: Option<(u64, String)>,
    /// A carried slot came back over the pane: the reorder drag resumes.
    resumed: bool,
    /// Bypass clicks made this frame, already applied: one undo step each.
    steps: Vec<EffectStep>,
}

/// Tests only: every slot box the last frame drew, left to right.
#[cfg(test)]
const EFFECT_SLOT_RECTS_PROBE_ID: &str = "effect_slot_rects_probe";

/// Where the test reads which slot's context menu showed this pass.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_MENU_PROBE_ID: &str = "effect_slot_menu_probe";
/// Tests only: the Bypass switch of the last slot header drawn, and the chain's power switch.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_BYPASS_PROBE_ID: &str = "effect_slot_bypass_probe";
#[cfg(test)]
pub(crate) const CHAIN_POWER_PROBE_ID: &str = "chain_power_probe";
/// Where the test reads the last drawn slot's header knob.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_HEADER_KNOB_PROBE_ID: &str = "effect_slot_header_knob_probe";

/// The slot box's own response, read as right-clicked when this pass's
/// right-click landed anywhere in `slot_rect` and no knob took it: the
/// header label, curve strip, a row's label and the param list's scroll area
/// sit on top of the box and would otherwise keep it from the menu.
fn slot_menu_target(
    ui: &egui::Ui,
    box_response: &egui::Response,
    slot_rect: egui::Rect,
) -> egui::Response {
    let mut target = box_response.clone();
    let right_click_inside = ui.is_enabled()
        && ui.input(|i| {
            i.pointer.button_clicked(egui::PointerButton::Secondary)
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| slot_rect.contains(p))
        });
    if right_click_inside && !knob_took_right_click(ui.ctx()) {
        // `context_menu` reads exactly these two (with the raw click).
        target.clicked = true;
        target.hovered = true;
    }
    target
}

/// Draws one effect chain as a row of slot boxes plus a trailing
/// add-effect zone (a drop target and a button opening a picker of
/// `available_effects`). Bypass and open act on the shared
/// `Arc<EffectSlot>`s directly, so this is a free function; an add, a
/// removal and the end of a reorder drag are returned (`ChainEdits`) for
/// the app to apply as undo steps. The effect to add goes before
/// `Some(index)` for a drop (`effect_drop_index`); `None`, the picker,
/// appends.
#[allow(clippy::too_many_arguments)]
fn draw_effect_chain_ui(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    selected_slot: &mut Option<u64>,
    accent: egui::Color32,
    dragging_effect: Option<&AnyPluginInfo>,
    // Past this rect a reorder drag turns into a carried effect (`DragPayload::EffectSlot`);
    // `in_hand` is such a slot (`EffectSlot::id`) of this chain, resumed when the
    // pointer is back inside.
    pane_rect: egui::Rect,
    in_hand: Option<u64>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    available_effects: &[AnyPluginInfo],
    // Where a missing plugin's Install looks for its entry; `None` offers none.
    catalog: Option<&Catalog>,
) -> ChainEdits {
    let mut result = None;
    // Each slot box's horizontal span as drawn, for placing a drop.
    let mut slot_spans: Vec<egui::Rangef> = Vec::new();
    // Their common vertical span (every slot box is the same height).
    let mut slot_rows: Option<egui::Rangef> = None;
    let mut steps: Vec<EffectStep> = Vec::new();
    let mut removed_slot = None;
    let mut missing_action: Option<(u64, MissingAction)> = None;
    let mut reordered_from = None;
    // Counted from the snapshot drawn below, so the "+" square always
    // matches what the row shows.
    let mut slot_count = 0usize;
    // The whole row accepts a dropped effect, not just the "+" square.
    let row_rect = ui.available_rect_before_wrap();
    // Drag-to-reorder state in `ui.memory()`, keyed per chain: a purely
    // local gesture that never crosses app boundaries.
    let reorder_drag_id = ui.id().with((
        "effect_reorder_drag",
        chain as *const effects::EffectChain as usize,
    ));
    let mut dragging_slot: Option<usize> = ui
        .memory(|m| m.data.get_temp::<Option<usize>>(reorder_drag_id))
        .flatten();
    // The chain's order when the reorder drag started, for its undo step.
    let reorder_start_id = reorder_drag_id.with("start_order");
    let mut resumed = false;
    let mut hand_off: Option<(u64, String)> = None;
    if let (Some(slot_id), Some(pos)) = (in_hand, pointer_pos) {
        if pane_rect.contains(pos) {
            if let Some(idx) = chain.snapshot().iter().position(|s| s.id == slot_id) {
                ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(idx)));
                dragging_slot = Some(idx);
                resumed = true;
            }
        }
    }
    let mut reorder: Option<(usize, usize)> = None;

    // Middle-drag panning, as on the timeline -- but written straight
    // into this ScrollArea's own persisted offset (by id, below) rather
    // than through `Ui::scroll_with_delta`. That method queues onto
    // `PassState::scroll_delta`, a *single value shared by every
    // `ScrollArea` in the whole frame* (confirmed by reading egui's own
    // `scroll_area.rs`: `Prepared::end` unconditionally `take()`s it,
    // "to avoid them leaking to other scroll areas" -- which only holds
    // if exactly one `ScrollArea` ever reads it per frame). Each effect
    // slot below has its own *inner* vertical `ScrollArea` for its
    // parameter list, and every one of those finishes (and drains the
    // shared value) before this outer horizontal row's own `end()` ever
    // runs, since they're nested inside its content closure -- so the
    // first slot's own param list silently ate the pan delta every
    // time, before the row itself saw any of it (reported live: a
    // middle-drag over a slot scrolled its params vertically instead --
    // egui's own built-in drag-to-scroll on that inner area, not
    // anything this file draws -- and the row never panned at all,
    // hovering a slot or the empty space between slots alike).
    let scroll_id_salt = (
        "effect_chain_scroll",
        chain as *const effects::EffectChain as usize,
    );
    let mut pan_delta_x = 0.0_f32;
    if let Some(pos) = ui.ctx().input(|i| i.pointer.hover_pos()) {
        if row_rect.contains(pos)
            && ui
                .ctx()
                .input(|i| i.pointer.button_down(egui::PointerButton::Middle))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            pan_delta_x = ui.ctx().input(|i| i.pointer.delta().x);
        }
    }

    let mut scroll_area = egui::ScrollArea::horizontal()
        .id_salt(scroll_id_salt)
        // Only once the row overflows; a few effects that fit show no bar.
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded);
    if pan_delta_x != 0.0 {
        // `ScrollArea::id_salt` hashes its salt into an `Id` before
        // `make_persistent_id`, so the same two steps find its state; the raw
        // tuple finds nothing and the pan restarted from 0 every frame.
        let scroll_id = ui.make_persistent_id(egui::Id::new(scroll_id_salt));
        let current_offset = egui::scroll_area::State::load(ui.ctx(), scroll_id)
            .map(|s| s.offset.x)
            .unwrap_or(0.0);
        scroll_area = scroll_area.horizontal_scroll_offset(current_offset - pan_delta_x);
    }
    scroll_area.show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut remove_idx: Option<usize> = None;
                {
                    // The GUI mirror: drawing never touches the audio thread's lock.
                    let slots: Vec<Arc<effects::EffectSlot>> = chain.snapshot();
                    slot_count = slots.len();
                    for (i, slot) in slots.iter().enumerate() {
                        let bypassed = slot.is_bypassed();
                        let slot_size = egui::vec2(EFFECT_SLOT_WIDTH, EFFECT_SLOT_HEIGHT);
                        let slot_rect = egui::Rect::from_min_size(ui.cursor().min, slot_size);
                        // The whole box is the drag source and right-click target,
                        // registered before its content so the smaller click widgets on
                        // top still win their clicks (egui's hit-test resolves this).
                        let drag_id = ui.id().with((
                            "effect_slot_drag",
                            chain as *const effects::EffectChain as usize,
                            slot.id,
                        ));
                        let drag_response =
                            ui.interact(slot_rect, drag_id, egui::Sense::click_and_drag());
                        // The cursor only changes once a drag is really under
                        // way; a grab hand on mere hover read as "can't click".
                        // Primary button specifically -- `Response::dragged()`
                        // fires for *any* button by default (per its own doc
                        // comment: "to find out which button(s), use
                        // dragged_by"), so a middle-mouse pan gesture over
                        // this slot picked up and reordered it instead of
                        // panning the row (reported live).
                        if in_hand.is_none() && drag_response.dragged_by(egui::PointerButton::Primary)
                        {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        // Same select-then-open shape as a track's own name
                        // button (plans/done/20260923.
                        // SelectThenOpenPattern.md): a click selects; a
                        // click on an already-selected slot opens it; a
                        // double-click opens it directly either way.
                        let click = list_click(
                            ui,
                            egui::Id::new(("effect_slot", slot.id)),
                            &drag_response,
                        );
                        match select_or_open(click, *selected_slot == Some(slot.id)) {
                            SelectOpen::Open => {
                                *selected_slot = Some(slot.id);
                                open_slot_editor(ui, slot);
                            }
                            SelectOpen::Select => *selected_slot = Some(slot.id),
                            SelectOpen::None => {}
                        }
                        if drag_response.drag_started_by(egui::PointerButton::Primary) {
                            let order: Vec<u64> = slots.iter().map(|s| s.id).collect();
                            ui.memory_mut(|m| {
                                m.data.insert_temp(reorder_drag_id, Some(i));
                                m.data.insert_temp(reorder_start_id, order);
                            });
                        }

                        // Selection is just this frame's own border color
                        // changing to the owning track's accent (the same
                        // bright accent its name button uses) -- no
                        // separate pane/shade drawn behind or around it,
                        // per the earlier fix's own regression (a second,
                        // larger accent-colored outline drawn outside this
                        // frame's already-visible default border read as
                        // "another pane behind it," not one changed
                        // border).
                        let border = if *selected_slot == Some(slot.id) {
                            egui::Stroke::new(2.0_f32, accent)
                        } else {
                            ui.visuals().widgets.noninteractive.bg_stroke
                        };
                        let slot_response = egui::Frame::group(ui.style())
                            .stroke(border)
                            .fill(if bypassed {
                                ui.visuals().faint_bg_color
                            } else {
                                ui.visuals().extreme_bg_color
                            })
                            .show(ui, |ui| {
                                ui.set_width(EFFECT_SLOT_WIDTH);
                                ui.set_height(EFFECT_SLOT_HEIGHT);
                                let look = slot_look(bypassed, accent, ui.visuals());
                                // The knobs' value arcs read `selection.bg_fill`.
                                ui.visuals_mut().selection.bg_fill = look.knob_accent;
                                ui.visuals_mut().override_text_color = match &slot.missing {
                                    // The warning colour all through, so a missing slot reads at a glance.
                                    Some(_) => Some(ui.visuals().warn_fg_color),
                                    None => look.text,
                                };
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        let (shown_name, name_hover) = match &slot.missing {
                                            Some(missing) => (
                                                format!(
                                                    "{} {}",
                                                    icons::WARNING,
                                                    truncate_label(&slot.display_name, 14)
                                                ),
                                                format!(
                                                    "{} is missing: {}",
                                                    slot.display_name,
                                                    missing.reason.describe()
                                                ),
                                            ),
                                            None => (
                                                truncate_label(&slot.display_name, 16),
                                                format!(
                                                    "{} — click to select, click again (or double-click) to edit parameters",
                                                    slot.display_name
                                                ),
                                            ),
                                        };
                                        let label = ui
                                            .add(
                                                egui::Label::new(shown_name)
                                                    .sense(egui::Sense::click())
                                                    .selectable(false),
                                            )
                                            .on_hover_text(name_hover);
                                        let click = list_click(
                                            ui,
                                            egui::Id::new(("effect_slot", slot.id)),
                                            &label,
                                        );
                                        match select_or_open(click, *selected_slot == Some(slot.id)) {
                                            SelectOpen::Open => {
                                                *selected_slot = Some(slot.id);
                                                open_slot_editor(ui, slot);
                                            }
                                            SelectOpen::Select => *selected_slot = Some(slot.id),
                                            SelectOpen::None => {}
                                        }
                                        // Mix/Output knob top-right with Bypass left of it.
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let _header =
                                                    draw_header_controls(ui, slot, None);
                                                if let Some(was) = _header.bypass_was {
                                                    steps.push(EffectStep::Bypass(slot.id, was));
                                                }
                                                #[cfg(test)]
                                                ui.ctx().data_mut(|d| {
                                                    d.insert_temp(
                                                        egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID),
                                                        _header.bypass,
                                                    )
                                                });
                                                #[cfg(test)]
                                                ui.ctx().data_mut(|d| {
                                                    d.insert_temp(
                                                        egui::Id::new(
                                                            EFFECT_SLOT_HEADER_KNOB_PROBE_ID,
                                                        ),
                                                        _header.knob,
                                                    )
                                                });
                                            },
                                        );
                                    });
                                    ui.scope(|ui| {
                                        ui.visuals_mut().widgets.noninteractive.bg_stroke.color =
                                            look.underline;
                                        ui.separator();
                                    });
                                    if let Some(missing) = &slot.missing {
                                        missing_slot_body(ui, missing);
                                        return;
                                    }
                                    let curve_height =
                                        effect_slot_curve_strip(ui, slot, look.curve);
                                    draw_plugin_error(ui, &slot.readouts);
                                    // The generic parameter list, scrolling rather than
                                    // growing the box. Plain `ScrollArea`: a left-gutter
                                    // variant wrapped this in a `horizontal`, which
                                    // unbounded the rows' width and spread every label
                                    // and knob across the pane. The bar is hidden (wheel
                                    // and drag still scroll): shown, it covered the
                                    // right-aligned knobs. A hovered knob claims the
                                    // wheel itself (`knob_at_rect`).
                                    egui::ScrollArea::vertical()
                                        .scroll_bar_visibility(
                                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                        )
                                        .id_salt((
                                            "effect_slot_params",
                                            chain as *const effects::EffectChain as usize,
                                            slot.id,
                                        ))
                                        .max_height(
                                            (EFFECT_SLOT_HEIGHT
                                                - EFFECT_SLOT_HEADER_HEIGHT
                                                - curve_height)
                                                .max(0.0),
                                        )
                                        .show_rows(ui, slot_param_row_height(ui), {
                                            let promoted = header_knob_index(&slot.controls);
                                            slot.controls.len()
                                                - usize::from(promoted.is_some())
                                        }, |ui, rows| {
                                            // Only the rows in view are laid out: a
                                            // plugin with thousands of parameters (Fire:
                                            // 4634) cost ~12 ms a frame in release, far
                                            // more in a debug build, when every one was.
                                            // Each knob in its panel's format: a knob
                                            // declares its taper as it draws, and the
                                            // editor window may draw the same control
                                            // this frame (`declare_knob_taper`).
                                            let formats = panel_knob_formats(
                                                slot.source.plugin_id(),
                                                false,
                                                &slot.controls,
                                            );
                                            let promoted = header_knob_index(&slot.controls);
                                            let shown = slot
                                                .controls
                                                .iter()
                                                .zip(formats)
                                                .enumerate()
                                                .filter(|(p, _)| promoted != Some(*p));
                                            for (p, (control, format)) in
                                                shown.skip(rows.start).take(rows.len())
                                            {
                                                right_aligned_knob(
                                                    ui,
                                                    &control.name(),
                                                    (
                                                        chain as *const effects::EffectChain
                                                            as usize,
                                                        slot.id,
                                                        p,
                                                    ),
                                                    control,
                                                    KnobSize::S,
                                                    format.unwrap_or(KnobFormat::Raw {
                                                        decimals: 2,
                                                        suffix: "",
                                                    }),
                                                );
                                            }
                                        });
                                });
                            })
                            .response;
                        // The menu answers a right-click anywhere on the box (header,
                        // curve, a row's label, empty space), after the content so
                        // a knob that took it for its value box keeps it.
                        let menu_target = slot_menu_target(ui, &drag_response, slot_response.rect);
                        menu_target.context_menu(|ui| {
                            #[cfg(test)]
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(egui::Id::new(EFFECT_SLOT_MENU_PROBE_ID), slot.id)
                            });
                            if let Some(missing) = &slot.missing {
                                let install = catalog
                                    .and_then(|c| super::plugin_facts::catalogue_id_of(c, &missing.source))
                                    .is_some();
                                if let Some(action) = missing_menu_items(ui, missing, install) {
                                    missing_action = Some((slot.id, action));
                                    ui.close_menu();
                                }
                                ui.separator();
                            }
                            // Right-click for destructive actions, as elsewhere.
                            // not a pill: menu entry
                            if ui.button("Remove").clicked() {
                                remove_idx = Some(i);
                                ui.close_menu();
                            }
                        });
                        slot_spans.push(slot_response.rect.x_range());
                        slot_rows.get_or_insert(slot_response.rect.y_range());
                        if let Some(from) = dragging_slot {
                            if from != i {
                                if let Some(pos) = pointer_pos {
                                    if slot_response.rect.contains(pos) {
                                        // Live reflow the instant the drag crosses
                                        // another slot, as with track reordering.
                                        reorder = Some((from, i));
                                    }
                                }
                            }
                        }
                    }
                    // Out of the pane the reorder becomes a carried effect: the chain goes
                    // back to its order before the drag.
                    if let (Some(from), Some(pos)) = (dragging_slot, pointer_pos) {
                        if !pointer_released && !pane_rect.contains(pos) {
                            if let Some(carried) = slots.get(from) {
                                hand_off = Some((carried.id, carried.display_name.clone()));
                            }
                            let start = ui.memory_mut(|m| {
                                m.data.insert_temp(reorder_drag_id, None::<usize>);
                                m.data.get_temp::<Vec<u64>>(reorder_start_id)
                            });
                            if let Some(start) = start {
                                chain.edit(|slots| {
                                    slots.sort_by_key(|s| {
                                        start.iter().position(|id| *id == s.id).unwrap_or(usize::MAX)
                                    })
                                });
                            }
                            dragging_slot = None;
                            reorder = None;
                        }
                    }
                    // A "holding" ghost label follows the cursor while reordering
                    // (local, since there's no `&mut self` for the app-global ghost).
                    if let Some(from) = dragging_slot {
                        if let Some(pos) = pointer_pos {
                            if let Some(dragged_name) =
                                slots.get(from).map(|s| s.display_name.clone())
                            {
                                egui::Area::new(ui.id().with((
                                    "effect_drag_ghost",
                                    chain as *const effects::EffectChain as usize,
                                )))
                                .fixed_pos(pos + egui::vec2(12.0, 12.0))
                                .order(egui::Order::Tooltip)
                                .interactable(false)
                                .show(ui.ctx(), |ui| {
                                    egui::Frame::popup(&ui.ctx().style()).show(ui, |ui| {
                                        ui.label(format!("{} {dragged_name}", crate::ui::icons::PLUGIN_FILE));
                                    });
                                });
                            }
                        }
                    }
                }
                if let Some((from, to)) = reorder {
                    chain.edit(|slots| {
                        let moved = slots.remove(from);
                        slots.insert(to, moved);
                    });
                    // Track the dragged effect from its new spot.
                    if !pointer_released {
                        ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(to)));
                    }
                }
                if pointer_released && dragging_slot.is_some() {
                    let start = ui.memory_mut(|m| {
                        m.data.insert_temp(reorder_drag_id, None::<usize>);
                        m.data.get_temp::<Vec<u64>>(reorder_start_id)
                    });
                    let now: Vec<u64> = chain.snapshot().iter().map(|s| s.id).collect();
                    reordered_from = start.filter(|start| *start != now);
                }
                if let Some(idx) = remove_idx {
                    // The app removes it after this pass (an undo step); its
                    // box was drawn this one last time and takes no drop.
                    removed_slot = chain.snapshot().get(idx).map(|slot| slot.id);
                    slot_count = slot_count.saturating_sub(1);
                }

                let can_add = slot_count < effects::MAX_CHAIN_LEN;
                if can_add {
                    // Same `Frame::group` as a real slot box so it lines up.
                    let weak_color = ui.visuals().weak_text_color();
                    let group_response = egui::Frame::group(ui.style())
                        .fill(ui.visuals().extreme_bg_color)
                        .show(ui, |ui| {
                            ui.set_width(48.0);
                            ui.set_height(EFFECT_SLOT_HEIGHT);
                            ui.centered_and_justified(|ui| {
                                ui.label(egui::RichText::new("+").size(16.0).color(weak_color));
                            });
                        });
                    let response = ui.interact(
                        group_response.response.rect,
                        ui.id().with((
                            "add_effect_slot",
                            chain as *const effects::EffectChain as usize,
                        )),
                        egui::Sense::click(),
                    );
                    let popup_id = ui.make_persistent_id((
                        "add_effect_popup",
                        chain as *const effects::EffectChain as usize,
                    ));
                    if response.clicked() {
                        ui.memory_mut(|m| m.toggle_popup(popup_id));
                    }
                    picker_popup(ui, popup_id, &response, 160.0, |ui| {
                        if available_effects.is_empty() {
                            ui.weak("No effects found.");
                        } else {
                            for plugin in available_effects {
                                // not a pill: menu entry
                                if ui.button(plugin.name()).clicked() {
                                    result = Some((plugin.clone(), None));
                                }
                            }
                        }
                    });
                }
            });
        });

    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(EFFECT_SLOT_RECTS_PROBE_ID),
            slot_spans
                .iter()
                .map(|x| {
                    egui::Rect::from_x_y_ranges(*x, slot_rows.unwrap_or(egui::Rangef::NOTHING))
                })
                .collect::<Vec<_>>(),
        )
    });
    // A slot removed this frame leaves its span behind: no drop then.
    let can_add_drop = slot_count < effects::MAX_CHAIN_LEN && slot_spans.len() == slot_count;
    if can_add_drop {
        if let Some(dragged) = dragging_effect {
            if let Some(pos) = pointer_pos {
                if row_rect.contains(pos) {
                    // A vertical line in the gap where the effect will land.
                    let index = effect_drop_index(pos.x, &slot_spans);
                    let x = effect_drop_line_x(
                        index,
                        &slot_spans,
                        ui.spacing().item_spacing.x,
                        row_rect.left() + 2.0,
                    );
                    let rows = slot_rows.unwrap_or(egui::Rangef::new(
                        row_rect.top(),
                        row_rect.top() + EFFECT_SLOT_HEIGHT,
                    ));
                    ui.painter().with_clip_rect(row_rect).vline(
                        x,
                        rows,
                        egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
                    );
                    if pointer_released {
                        result = Some((dragged.clone(), Some(index)));
                    }
                }
            }
        }
    }
    ChainEdits {
        picked: result,
        removed: removed_slot,
        reordered_from,
        missing: missing_action,
        hand_off,
        resumed,
        steps,
    }
}

impl SlimphonicApp {
    /// The Filters & Effects pane: the selected track's (or Master's)
    /// chain plus a read-only routing summary.
    pub(crate) fn draw_bottom_panel(&mut self, ctx: &egui::Context) {
        self.draw_bottom_panel_inner(ctx);
    }
}

/// The Filters & Effects header's height, shared by its tint rect and
/// `effects_pane_height`.
const EFFECTS_PANE_HEADER_HEIGHT: f32 = 4.0 + 18.0 + 14.0;
/// Room for the row's horizontal scrollbar, which floats over the row's
/// bottom edge once it overflows.
const HORIZONTAL_SCROLLBAR_ROOM: f32 = 12.0;
/// The header's tint band is this fraction of the header's layout
/// height (15% shorter) less `HEADER_TINT_TRIM_PX`, ending just under
/// the title line with a sliver of plain background before the slots.
const HEADER_TINT_HEIGHT_FACTOR: f32 = 0.85;
const HEADER_TINT_TRIM_PX: f32 = 4.0;
/// The gap between the header band and the slot row.
const HEADER_TO_SLOTS_GAP: f32 = 6.0;

/// The Filters & Effects pane's full height: its frame margins (omitting
/// those clipped the boxes), header, one row of fixed-size slots and the
/// scrollbar room. Also the Mixer's Master pane's height, so the two
/// stay level whatever the slot height becomes.
pub(crate) fn effects_pane_height(ctx: &egui::Context) -> f32 {
    let margin = egui::Frame::side_top_panel(&ctx.style()).inner_margin;
    margin.top
        + EFFECTS_PANE_HEADER_HEIGHT
        + EFFECT_SLOT_HEIGHT
        + margin.bottom
        + HORIZONTAL_SCROLLBAR_ROOM
}

/// What an instrument editor shows for its track's current plugin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InstrumentEditorView {
    /// The plugin embeds a native GUI (`clap.gui`, VST3 `IPlugView`).
    pub gui_supported: bool,
    /// One of our bundled instruments, drawn with its own panel.
    pub bundled_kind: Option<BundledInstrumentKind>,
    /// The tab showing: the user's pick, else Native (the plugin's GUI, or
    /// our panel for a bundled one) when there is one, else Generic.
    pub effective_tab: crate::WrapperTab,
}

/// `InstrumentEditorView` for `track`. `gui_supported` is asked of the
/// current plugin once and cached until its next swap
/// (`TrackHandle::set_instrument`).
pub(crate) fn instrument_editor_view(track: &crate::Track) -> InstrumentEditorView {
    let plugin_file = track.slot.handle().map(|h| h.source.path());
    let held = plugin_file.is_some_and(crate::web_catalog::editor_marks::is_held);
    // A held editor is not asked (a VST3 view is created by the question) and not cached.
    let gui_supported = held
        || track.track.gui_supported_cache().get_or_init(|| {
            let _marked = plugin_file.and_then(crate::web_catalog::editor_marks::arm);
            track
                .track
                .with_native_gui_mut(|gui| gui.supported())
                .unwrap_or(false)
        });
    // Real native embedding or one of our own bundled instruments'
    // dedicated panel: either way the wrapper offers a real two-tab choice
    // (`BundledInstrumentKind`). Only `gui_supported` governs sizing and
    // embedding; a dedicated panel is drawn in-process, never embedded.
    let bundled_kind = track
        .slot
        .handle()
        .and_then(|handle| BundledInstrumentKind::from_plugin_id(handle.plugin_id()));
    let first_tab = wrapper_first_tab(gui_supported, bundled_kind.is_some());
    let effective_tab = track.wrapper_tab.unwrap_or(default_wrapper_tab(first_tab));
    InstrumentEditorView {
        gui_supported,
        bundled_kind,
        effective_tab,
    }
}

impl SlimphonicApp {
    fn draw_bottom_panel_inner(&mut self, ctx: &egui::Context) {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // An Automation track neither takes audio in nor makes any, so it
        // has no chain: selecting one empties the pane, as at start-up
        // (nothing shown, nothing accepted, no "+"), with its own hint.
        let selected_is_automation = self
            .focus_track_idx()
            .and_then(|i| self.tracks.get(i))
            .is_some_and(|t| t.kind == crate::TrackKind::Automation);
        if selected_is_automation {
            self.effects_pane_master = false;
            self.effects_pane_track_id = None;
        } else {
            self.effects_pane_master = self.selection.is_master();
            self.effects_pane_track_id = self
                .focus_track_idx()
                .and_then(|i| self.tracks.get(i))
                .map(|t| t.id);
        }
        let shown_master = self.effects_pane_master;
        let shown_track: Option<usize> = self
            .effects_pane_track_id
            .and_then(|id| self.tracks.iter().position(|t| t.id == id));

        // Which chain the panel shows, captured before the panel closure
        // so it doesn't re-borrow `self`.
        enum ChainOwner {
            Master,
            Track(Arc<crate::audio::TrackHandle>),
        }
        let shown_track_id = shown_track.and_then(|i| self.tracks.get(i)).map(|c| c.id);
        let chain_owner = if shown_master {
            Some(ChainOwner::Master)
        } else {
            shown_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| ChainOwner::Track(c.track.clone()))
        };
        let master_chain = self.audio.as_ref().map(|a| a.master_effects.clone());
        let shown_chain_id = if shown_master {
            Some(crate::EffectChainId::Master)
        } else {
            shown_track_id.map(crate::EffectChainId::Track)
        };
        let in_hand = match &self.dragging {
            Some(DragPayload::EffectSlot { from, slot_id, .. })
                if Some(*from) == shown_chain_id =>
            {
                Some(*slot_id)
            }
            _ => None,
        };
        let dragging_effect = match &self.dragging {
            Some(DragPayload::Plugin(p)) if !p.is_instrument() => Some(p.clone()),
            _ => None,
        };
        let available_effects: Vec<AnyPluginInfo> = self
            .web_catalog
            .prefs
            .visible_plugins(&self.available_plugins)
            .iter()
            .filter(|p| !p.is_instrument())
            .cloned()
            .collect();
        let mut edits = ChainEdits::default();
        let mut power_step: Option<EffectStep> = None;
        let mut background_clicked = false;

        // Matches the selected track row's highlight; Master gets no tint
        // (it has no name-derived color). Painted behind the header only.
        let panel_bg = if shown_master {
            None
        } else {
            shown_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| blend_color(ctx.style().visuals.panel_fill, track_color(c), 0.15))
        };
        // The slots' accent: the owner's, as in its editor windows.
        let slot_selection_accent = effect_owner_accent(
            shown_track.and_then(|i| self.tracks.get(i)),
            &ctx.style().visuals,
        );

        let panel_frame = egui::Frame::side_top_panel(&ctx.style());
        // Reverse the frame's inner margin so the tint reaches the pane's
        // outer edges.
        let panel_margin = panel_frame.inner_margin;
        let header_height = EFFECTS_PANE_HEADER_HEIGHT;
        let panel_height = effects_pane_height(ctx);

        egui::TopBottomPanel::bottom("bottom_panel")
            .frame(panel_frame)
            .resizable(false)
            .exact_height(panel_height)
            .show(ctx, |ui| {
                // The whole pane, margins included: where a reorder drag stays a reorder.
                let pane_rect = egui::Rect::from_min_max(
                    ui.max_rect().min - egui::vec2(panel_margin.left, panel_margin.top),
                    ui.max_rect().max + egui::vec2(panel_margin.right, panel_margin.bottom),
                );
                // Registered before the header and the slots, so every widget
                // drawn later wins its own click and this one only sees the
                // pane's bare background.
                let background = ui.interact(
                    ui.max_rect(),
                    ui.id().with("effects_background_click"),
                    egui::Sense::click(),
                );
                if background.clicked_by(egui::PointerButton::Primary)
                    && ui.input(|i| i.modifiers.is_none())
                {
                    background_clicked = true;
                }
                if let Some(bg) = panel_bg {
                    // A flat fill; `bg` is already near the plain background.
                    // Deliberately shorter than the header's own layout
                    // height: the tint stops just under the title line.
                    let header_rect = egui::Rect::from_min_size(
                        ui.max_rect().min - egui::vec2(panel_margin.left, panel_margin.top),
                        egui::vec2(
                            ui.available_width() + panel_margin.left + panel_margin.right,
                            (header_height + panel_margin.top) * HEADER_TINT_HEIGHT_FACTOR
                                - HEADER_TINT_TRIM_PX,
                        ),
                    );
                    ui.painter().rect_filled(header_rect, 0.0, bg);
                }
                ui.add_space(4.0);
                if shown_master {
                    let inputs: Vec<String> = self
                        .tracks
                        .iter()
                        .filter_map(|c| {
                            c.route_targets
                                .iter()
                                .find(|e| e.target == RouteTarget::Master)
                                .map(|e| format!("{} ({:.0}%)", c.name, e.gain))
                        })
                        .collect();
                    let inputs = if inputs.is_empty() {
                        "(none)".to_string()
                    } else {
                        inputs.join(", ")
                    };
                    ui.horizontal(|ui| {
                        ui.strong("Filters & Effects");
                        ui.separator();
                        ui.label("Master");
                        ui.separator();
                        ui.label(format!("In: {inputs}"));
                        ui.separator();
                        ui.label("Out: Speakers");
                        if let Some(chain) = &master_chain {
                            if let Some(was) = chain_power_toggle(ui, chain, false, None) {
                                power_step =
                                    Some(EffectStep::ChainPower(crate::EffectChainId::Master, was));
                            }
                        }
                    });
                } else {
                    match shown_track.and_then(|i| self.tracks.get(i)) {
                        Some(track) => {
                            // A bound Recording track's own external input
                            // reads alongside whatever else routes into it.
                            let mut inputs: Vec<String> = track
                                .audio_input
                                .as_ref()
                                .map(|b| b.display_name.clone())
                                .into_iter()
                                .collect();
                            inputs.extend(
                                self.tracks
                                    .iter()
                                    .filter(|c| c.id != track.id)
                                    .filter_map(|c| {
                                        c.route_targets
                                            .iter()
                                            .find(|e| e.target == RouteTarget::Track(track.id))
                                            .map(|e| format!("{} ({:.0}%)", c.name, e.gain))
                                    }),
                            );
                            let inputs = if inputs.is_empty() {
                                "(none)".to_string()
                            } else {
                                inputs.join(", ")
                            };
                            let outputs: Vec<String> = track
                                .route_targets
                                .iter()
                                .map(|edge| {
                                    let name = match edge.target {
                                        RouteTarget::Master => "Master".to_string(),
                                        RouteTarget::Track(id) => self
                                            .tracks
                                            .iter()
                                            .find(|c| c.id == id)
                                            .map(|c| c.name.clone())
                                            .unwrap_or_else(|| "?".to_string()),
                                    };
                                    format!("{name} ({:.0}%)", edge.gain)
                                })
                                .collect();
                            let outputs = if outputs.is_empty() {
                                "(none)".to_string()
                            } else {
                                outputs.join(", ")
                            };
                            let name = track.name.clone();
                            let chain = track.track.clone();
                            let track_id = track.id;
                            let frozen_wet = track.is_frozen_with_effects();
                            let frozen_stale = track
                                .is_frozen_stale()
                                .then(|| track.freeze_hover())
                                .flatten();
                            ui.horizontal(|ui| {
                                ui.strong("Filters & Effects");
                                ui.separator();
                                ui.label(name);
                                ui.separator();
                                ui.label(format!("In: {inputs}"));
                                ui.separator();
                                ui.label(format!("Out: {outputs}"));
                                if let Some(was) = chain_power_toggle(
                                    ui,
                                    &chain.effects,
                                    frozen_wet,
                                    frozen_stale.as_deref(),
                                ) {
                                    power_step = Some(EffectStep::ChainPower(
                                        crate::EffectChainId::Track(track_id),
                                        was,
                                    ));
                                }
                            });
                        }
                        None if selected_is_automation => {
                            ui.weak(AUTOMATION_SELECTED_HINT);
                        }
                        None => {
                            ui.weak("Select a track to view its filters and effects.");
                        }
                    }
                }
                // No separator under the title: the tinted header band
                // already sets it apart from the slots.
                ui.add_space(HEADER_TO_SLOTS_GAP);
                match &chain_owner {
                    Some(ChainOwner::Master) => match &master_chain {
                        Some(chain) => {
                            edits = draw_effect_chain_ui(
                                ui,
                                chain,
                                &mut self.selected_effect_slot,
                                slot_selection_accent,
                                dragging_effect.as_ref(),
                                pane_rect,
                                in_hand,
                                pointer_pos,
                                pointer_released,
                                &available_effects,
                                Some(&self.web_catalog.catalog),
                            );
                        }
                        None => {
                            ui.weak("No audio device — effects unavailable.");
                        }
                    },
                    Some(ChainOwner::Track(track)) => {
                        edits = draw_effect_chain_ui(
                            ui,
                            &track.effects,
                            &mut self.selected_effect_slot,
                            slot_selection_accent,
                            dragging_effect.as_ref(),
                            pane_rect,
                            in_hand,
                            pointer_pos,
                            pointer_released,
                            &available_effects,
                            Some(&self.web_catalog.catalog),
                        );
                    }
                    None => {}
                }
            });
        if background_clicked {
            self.left_tab = crate::ui::LeftTab::Effects;
        }
        for step in power_step
            .into_iter()
            .chain(std::mem::take(&mut edits.steps))
        {
            self.push_effect_step(step);
        }
        let Some(chain_id) = shown_chain_id.filter(|_| chain_owner.is_some()) else {
            return;
        };
        if let Some((slot_id, name)) = edits.hand_off {
            self.dragging = Some(DragPayload::EffectSlot {
                from: chain_id,
                slot_id,
                name,
            });
        } else if edits.resumed {
            self.dragging = None;
        }
        if let Some(before) = edits.reordered_from {
            self.effect_chain_reordered(chain_id, &before);
        }
        if let Some(slot) = edits.removed {
            self.remove_effect(chain_id, slot);
        }
        if let Some((slot, action)) = edits.missing {
            self.apply_missing_action(MissingTarget::Effect(chain_id, slot), action);
        }
        if let Some((plugin, at)) = edits.picked {
            let added = match &chain_owner {
                Some(ChainOwner::Master) => master_chain
                    .as_ref()
                    .and_then(|chain| self.add_effect_to_chain_at(chain, &plugin, at)),
                Some(ChainOwner::Track(track)) => {
                    self.add_effect_to_chain_at(&track.effects, &plugin, at)
                }
                None => None,
            };
            // Only a drop names a position; the "+" picker appends and stays closed.
            if let (Some(id), Some(_)) = (added, at) {
                self.open_editor(crate::editor_window::EditorWindow::Effect(id));
            }
        }
    }

    /// Opens an OS window for every effect slot flagged `show_editor`
    /// (an atomic, since `EffectSlot` is shared with the audio thread).
    /// Returns whether Space was pressed in one of them.
    pub(crate) fn draw_effect_windows(
        &mut self,
        ctx: &egui::Context,
    ) -> (bool, Vec<crate::RecorderPanelAction>) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(48_000);
        // The global recreate-cooldown timestamp; see `any_gui_destroyed_at`.
        let any_gui_destroyed_at = self.any_gui_destroyed_at;
        let mut space_toggled = false;
        let mut recorder_actions = Vec::new();
        // `clap.undo`: collected while borrowed, applied after.
        let mut undo_events = Vec::new();
        // The scale and keyboard pills' picks, saved after the loops.
        let mut scale_picks = Vec::new();
        let mut keys_picks = Vec::new();
        // The Generic head's picks, applied after the loops.
        let mut reload_slots = Vec::new();
        let mut missing_actions: Vec<(MissingTarget, MissingAction)> = Vec::new();
        let mut sleep_picks = Vec::new();
        let mut one_core_picks = Vec::new();
        // The letters the effect wrappers grabbed for notes, played after.
        let mut playing_keys = false;
        let mut notes = Vec::new();
        let mut new_slot_sources = Vec::new();
        let mut effect_steps: Vec<EffectStep> = Vec::new();
        let prefs = &self.web_catalog.prefs;
        let one_core = |source: &crate::plugin_source::PluginSource| {
            crate::app_tracks::one_core_of(source, crate::app_tracks::KEEP_ON_ONE_CORE, prefs)
        };
        let (keyboard_as_midi, main_window_focused) =
            (self.keyboard_as_midi_enabled, self.main_window_focused);
        let keys_for = |slot: &effects::EffectSlot| EffectWindowKeys {
            to_plugin: slot.source.key().is_some_and(|k| prefs.keys_to_plugin(&k)),
            keyboard_as_midi,
            main_window_focused,
        };
        // The sidechain dropdowns' source list, built once.
        let track_picker = sidechain_picks(&self.tracks);
        let grid = self.snap_grid();
        let visuals = ctx.style().visuals.clone();
        // The GUI mirror, never the audio thread's lock, so every open editor
        // is shown every frame (egui tears down a viewport skipped for even
        // one frame: visible flicker).
        for track in &mut self.tracks {
            // Read every frame, so a colour change shows next frame.
            let accent = effect_owner_accent(Some(track), &visuals);
            for slot in &track.track.effects.snapshot() {
                let outcome = draw_effect_editor_window(
                    ctx,
                    slot,
                    sample_rate,
                    self.project_dir.as_deref(),
                    self.tempo_bpm,
                    grid,
                    self.playhead_beats,
                    self.playing,
                    any_gui_destroyed_at,
                    crate::RouteTarget::Track(track.id),
                    accent,
                    &track_picker,
                    &mut self.window_placements,
                    &plugin_facts(
                        &slot.source,
                        &self.available_plugins,
                        &self.web_catalog.catalog,
                    )
                    .with_latency(slot.latency.load(Ordering::Relaxed), sample_rate)
                    .with_host_calls(slot.readouts.host_calls.rates())
                    .with_one_core(one_core(&slot.source)),
                    slot.source
                        .key()
                        .and_then(|key| self.web_catalog.prefs.gui_scale(&key)),
                    keys_for(slot),
                );
                space_toggled |= outcome.space_toggled;
                recorder_actions.extend(outcome.recorder_action);
                if let Some(pick) = outcome.gui_scale_picked {
                    scale_picks.push((slot.source.key(), pick));
                }
                if let Some(on) = outcome.keys_to_plugin_picked {
                    keys_picks.push((slot.source.key(), on));
                }
                if outcome.head_actions.reload {
                    reload_slots.push((crate::EffectChainId::Track(track.id), slot.id));
                }
                if let Some(action) = outcome.missing_action {
                    missing_actions.push((
                        MissingTarget::Effect(crate::EffectChainId::Track(track.id), slot.id),
                        action,
                    ));
                }
                if let Some(on) = outcome.head_actions.may_sleep {
                    sleep_picks.push((slot.source.key(), on, slot.readouts.clone()));
                }
                if let Some(on) = outcome.head_actions.keep_on_one_core {
                    one_core_picks.push((slot.source.key(), on));
                }
                effect_steps.extend(outcome.effect_steps);
                if let Some((kind, source)) = outcome.new_slot_source {
                    new_slot_sources.push((
                        kind,
                        slot.clone(),
                        crate::RouteTarget::Track(track.id),
                        source,
                    ));
                }
                playing_keys |= outcome.playing_keys;
                notes.extend(outcome.notes);
                self.keyboard_feed.absorb(outcome.keys);
                if let Some(events) = slot.with_clap_main_thread(|m| m.drain_undo_events()) {
                    undo_events.extend(events);
                }
            }
        }
        if let Some(slots) = self.audio.as_ref().map(|a| a.master_effects.snapshot()) {
            for slot in &slots {
                let outcome = draw_effect_editor_window(
                    ctx,
                    slot,
                    sample_rate,
                    self.project_dir.as_deref(),
                    self.tempo_bpm,
                    grid,
                    self.playhead_beats,
                    self.playing,
                    any_gui_destroyed_at,
                    crate::RouteTarget::Master,
                    effect_owner_accent(None, &visuals),
                    &track_picker,
                    &mut self.window_placements,
                    &plugin_facts(
                        &slot.source,
                        &self.available_plugins,
                        &self.web_catalog.catalog,
                    )
                    .with_latency(slot.latency.load(Ordering::Relaxed), sample_rate)
                    .with_host_calls(slot.readouts.host_calls.rates())
                    .with_one_core(one_core(&slot.source)),
                    slot.source
                        .key()
                        .and_then(|key| self.web_catalog.prefs.gui_scale(&key)),
                    keys_for(slot),
                );
                space_toggled |= outcome.space_toggled;
                recorder_actions.extend(outcome.recorder_action);
                if let Some(pick) = outcome.gui_scale_picked {
                    scale_picks.push((slot.source.key(), pick));
                }
                if let Some(on) = outcome.keys_to_plugin_picked {
                    keys_picks.push((slot.source.key(), on));
                }
                if outcome.head_actions.reload {
                    reload_slots.push((crate::EffectChainId::Master, slot.id));
                }
                if let Some(action) = outcome.missing_action {
                    missing_actions.push((
                        MissingTarget::Effect(crate::EffectChainId::Master, slot.id),
                        action,
                    ));
                }
                if let Some(on) = outcome.head_actions.may_sleep {
                    sleep_picks.push((slot.source.key(), on, slot.readouts.clone()));
                }
                if let Some(on) = outcome.head_actions.keep_on_one_core {
                    one_core_picks.push((slot.source.key(), on));
                }
                effect_steps.extend(outcome.effect_steps);
                if let Some((kind, source)) = outcome.new_slot_source {
                    new_slot_sources.push((kind, slot.clone(), crate::RouteTarget::Master, source));
                }
                playing_keys |= outcome.playing_keys;
                notes.extend(outcome.notes);
                self.keyboard_feed.absorb(outcome.keys);
                if let Some(events) = slot.with_clap_main_thread(|m| m.drain_undo_events()) {
                    undo_events.extend(events);
                }
            }
        }
        apply_undo_events(self, undo_events);
        for step in effect_steps {
            self.push_effect_step(step);
        }
        for (kind, slot, owner, source) in new_slot_sources {
            self.add_slot_route(kind, &slot, owner, source);
        }
        for (key, pick) in scale_picks {
            self.apply_gui_scale_pick(ctx, key, pick);
        }
        for (key, on) in keys_picks {
            self.apply_keys_to_plugin_pick(key, on);
        }
        for (key, on, readouts) in sleep_picks {
            self.apply_may_sleep_pick(key, on, &readouts);
        }
        for (key, on) in one_core_picks {
            self.apply_keep_on_one_core_pick(key, on);
        }
        for (chain, slot_id) in reload_slots {
            self.reload_effect(chain, slot_id);
        }
        for (target, action) in missing_actions {
            self.apply_missing_action(target, action);
        }

        self.play_effect_wrapper_keys(ctx, playing_keys, &notes);
        (space_toggled, recorder_actions)
    }

    /// Plays the letters an effect wrapper grabbed from its plugin's own GUI
    /// where the computer keyboard plays notes (`KeyboardNotes::targets`), as the
    /// instrument wrapper plays its own track. `playing`: an effect wrapper
    /// takes the playing keys this frame. When none does, or the target
    /// tracks change, the held notes end on the tracks they went to.
    fn play_effect_wrapper_keys(
        &mut self,
        ctx: &egui::Context,
        playing: bool,
        notes: &[(egui::Key, bool)],
    ) {
        let targets = if playing {
            self.midi.keyboard().targets()
        } else {
            Vec::new()
        };
        let old = &self.effect_wrapper_note_targets;
        let changed =
            targets.len() != old.len() || targets.iter().zip(old).any(|(a, b)| !Arc::ptr_eq(a, b));
        if changed {
            for note in self.effect_wrapper_held_notes.release_all() {
                self.midi.keyboard().note_off(note);
            }
            self.effect_wrapper_note_targets = targets;
        }
        if !self.effect_wrapper_note_targets.is_empty() {
            play_grabbed_keys(
                ctx,
                &mut self.effect_wrapper_held_notes,
                notes,
                self.keyboard,
                self.midi.keyboard(),
            );
        }
    }

    /// A wrapper's scale pill picked `percent` (`None`: Auto) for the plugin
    /// with `key`, its GUI already destroyed: remembered for the plugin, and
    /// the recreate cooldown starts.
    fn apply_gui_scale_pick(
        &mut self,
        ctx: &egui::Context,
        key: Option<crate::plugin_key::PluginKey>,
        percent: Option<u16>,
    ) {
        self.any_gui_destroyed_at = Some(ctx.input(|i| i.time));
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_gui_scale(&key, percent) {
            self.status_message = Some(format!("Could not save the plugin scale: {e}"));
        }
    }

    /// A wrapper's keyboard pill was clicked for the plugin with `key`:
    /// remembered for the plugin (`on`: typing here).
    fn apply_keys_to_plugin_pick(&mut self, key: Option<crate::plugin_key::PluginKey>, on: bool) {
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_keys_to_plugin(&key, on) {
            self.status_message = Some(format!("Could not save the keys setting: {e}"));
        }
    }

    /// A wrapper's sleep checkbox was toggled for the plugin with `key`: remembered for the
    /// plugin and applied to this instance at once (`readouts` is its audio half's flag).
    fn apply_may_sleep_pick(
        &mut self,
        key: Option<crate::plugin_key::PluginKey>,
        on: bool,
        readouts: &crate::plugin_readouts::PluginReadouts,
    ) {
        readouts.set_may_sleep(on);
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_may_sleep(&key, on) {
            self.status_message = Some(format!("Could not save the sleep setting: {e}"));
        }
    }

    /// Saves a "Keep on one core" pick; the next frame's `push_graph_settings` moves the
    /// tracks holding the plugin.
    pub(crate) fn apply_keep_on_one_core_pick(
        &mut self,
        key: Option<crate::plugin_key::PluginKey>,
        on: bool,
    ) {
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_keep_on_one_core(&key, on) {
            self.status_message = Some(format!("Could not save the Keep on one core setting: {e}"));
        }
    }

    /// Every track with `show_editor` gets its own OS window via egui's
    /// multi-viewport support.
    pub(crate) fn draw_instrument_windows(&mut self, ctx: &egui::Context) {
        let mut space_toggled = false;
        // Read once; every track checks the same global timestamp.
        let any_gui_destroyed_at = self.any_gui_destroyed_at;
        // For the Sampler's tempo/bar grid.
        let tempo_bpm = self.tempo_bpm;
        let meter = self.time_sig();
        // For the wrapper's alphanumeric-keys-to-DAW passthrough.
        let keyboard_as_midi_enabled = self.keyboard_as_midi_enabled;
        let keyboard_layout = self.keyboard;
        // `inner_rect`, not `outer_rect`, for the drag-position math below:
        // `outer_rect` includes the window manager's decorations (egui's
        // doc on `ViewportInfo::outer_rect`), while `hover_pos()` and every
        // widget rect are relative to the content area. Mixing them puts a
        // drop off by about a title bar's height.
        // Read once, before the loop borrows `self.tracks`: every open
        // instrument editor (any plugin is a plausible drop target) stays
        // `WindowLevel::AlwaysOnTop` while a sample drag from the Browser
        // is in flight, and normal stacking applies otherwise
        // (`plans/20260920.DrumKitBrowserDragDrop.md`). Gated on a drag
        // already under way, not on hovering the Browser: `AlwaysOnTop`
        // also takes input from whatever it overlaps, so raising it on
        // hover could swallow the very click that starts the drag.
        let browser_drag_active = matches!(&self.dragging, Some(DragPayload::Wav(_)));
        // Same reasoning, same pre-loop capture: a Drum Kit pad reads
        // this from inside its own separate viewport, which has no
        // access to `self.dragging` otherwise.
        let dragging_wav_path: Option<PathBuf> = match &self.dragging {
            Some(DragPayload::Wav(path)) => Some(path.clone()),
            _ => None,
        };
        // The ROOT window's own authoritative view of the in-flight drag
        // — a Drum Kit pad's drop target can't be resolved from *its
        // own* pointer state (see `drumkit_ui::AppDrag`'s doc comment:
        // this window never observes a gesture that began in a
        // different OS window at all, thanks to X11's implicit pointer
        // grab keeping it routed to the Browser pane's window for the
        // whole gesture). `hover_pos` here is ROOT's own window-local
        // pointer position, translated to screen space via its own
        // *content* rect (`main_window_inner_rect`, not the decorated
        // outer rect); the Drum
        // Kit's own viewport later re-translates this into *its* local
        // space the same way, via its own content rect, known only
        // from inside its own `show_viewport_immediate` closure.
        let root_drag_released = ctx.input(|i| i.pointer.any_released());
        let root_global_cursor_pos = root_global_cursor_pos(ctx);
        let mut any_drumkit_drag_resolved = false;
        // A sample resolved onto some *other* open instrument editor
        // this frame (track index, dropped path) — applied after the
        // loop via `SlimphonicApp::load_wav_as_sampler`, the same
        // function a same-window drop onto the track's own Tracks-pane
        // lane already goes through. Deferred, like `main.rs`'s
        // `sample_reloads_needed`: that call needs `&mut self` beyond
        // `self.tracks`, which is still borrowed for the remainder of
        // this loop.
        let mut generic_sample_drops: Vec<(usize, PathBuf)> = Vec::new();
        // `clap.undo`: drained per track, applied after the loop.
        let mut undo_events = Vec::new();
        // The scale and keyboard pills' picks, saved after the loop.
        let mut scale_picks = Vec::new();
        let mut keys_picks = Vec::new();
        let mut claim_actions = Vec::new();
        // The Generic head's picks, applied after the loop.
        let mut reload_tracks = Vec::new();
        let mut missing_actions: Vec<(MissingTarget, MissingAction)> = Vec::new();
        let mut sleep_picks = Vec::new();
        let mut one_core_picks = Vec::new();
        let mut groovebox_outputs = Vec::new();
        let mut groovebox_steps = Vec::new();
        let mut groovebox_space = None;
        let claim_devices = claim_devices(self.midi.devices());
        let frame = InstrumentWindowFrame {
            sample_rate: self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(48_000),
            claim_devices: &claim_devices,
            any_gui_destroyed_at,
            tempo_bpm,
            meter,
            keyboard_as_midi_enabled,
            keyboard_layout,
            main_window_focused: self.main_window_focused,
            browser_drag_active,
            dragging_wav_path,
            root_drag_released,
            root_global_cursor_pos,
            heartbeat: self.audio.as_ref().map(|a| a.heartbeat_counter()),
            plugins: &self.available_plugins,
            catalog: &self.web_catalog.catalog,
            prefs: &self.web_catalog.prefs,
            keyboard: self.midi.keyboard(),
            transport_playing: self.playing,
            groovebox_play: self.groovebox_play.as_ref().and_then(|p| {
                let (position, slot) = self.groovebox_play_state(p.track_id)?;
                Some((p.track_id, position, slot))
            }),
        };
        let window_placements = &mut self.window_placements;
        for (track_index, track) in self.tracks.iter_mut().enumerate() {
            let outcome = draw_instrument_window(ctx, track, &frame, window_placements);
            // A closed or hidden window reports no key, which releases a held one.
            crate::app_clip_preview::step_strip_key(
                &mut track.sampler_strip_key_held,
                &track.track,
                outcome.sampler_strip_key,
            );
            undo_events.extend(outcome.undo_events);
            space_toggled |= outcome.space_toggled;
            self.keyboard_feed.absorb(outcome.keys);
            any_drumkit_drag_resolved |= outcome.drumkit_drag_resolved;
            if let Some(path) = outcome.generic_drop {
                generic_sample_drops.push((track_index, path));
            }
            if let Some(status) = outcome.status {
                self.status_message = Some(status);
            }
            if let Some(pick) = outcome.gui_scale_picked {
                let key = track.slot.handle().and_then(|h| h.source.key());
                scale_picks.push((key, pick));
            }
            claim_actions.extend(outcome.claim_action);
            if let Some(on) = outcome.keys_to_plugin_picked {
                keys_picks.push((track.slot.handle().and_then(|h| h.source.key()), on));
            }
            if outcome.head_actions.reload {
                reload_tracks.push(track.id);
            }
            if let Some(action) = outcome.missing_action {
                missing_actions.push((MissingTarget::Instrument(track.id), action));
            }
            if let Some(out) = outcome.groovebox {
                groovebox_outputs.push((track.id, out));
            }
            if let Some(step) = outcome.groovebox_step {
                groovebox_steps.push((track.id, step));
            }
            if outcome.groovebox_space {
                groovebox_space = Some(track.id);
            }
            if let Some(on) = outcome.head_actions.may_sleep {
                let key = track.slot.handle().and_then(|h| h.source.key());
                sleep_picks.push((key, on, track.track.instrument_readouts()));
            }
            if let Some(on) = outcome.head_actions.keep_on_one_core {
                let key = track.slot.handle().and_then(|h| h.source.key());
                one_core_picks.push((key, on));
            }
        }
        for (key, on, readouts) in sleep_picks {
            self.apply_may_sleep_pick(key, on, &readouts);
        }
        for (key, on) in one_core_picks {
            self.apply_keep_on_one_core_pick(key, on);
        }
        for id in reload_tracks {
            self.reload_instrument(id);
        }
        for (target, action) in missing_actions {
            self.apply_missing_action(target, action);
        }
        if let Some(id) = groovebox_space {
            self.toggle_groovebox_play(id);
        }
        for (id, step) in groovebox_steps {
            self.step_groovebox_pattern(id, step);
        }
        for (id, out) in groovebox_outputs {
            self.apply_groovebox_output(id, out);
        }
        for (key, pick) in scale_picks {
            self.apply_gui_scale_pick(ctx, key, pick);
        }
        for (key, on) in keys_picks {
            self.apply_keys_to_plugin_pick(key, on);
        }
        for action in claim_actions {
            self.apply_claim_action(action);
        }
        if space_toggled {
            self.toggle_playback_by_space();
        }
        // Deferred like `main.rs`'s `sample_reloads_needed`: needs
        // `&mut self` beyond `self.tracks`, which the loop above still
        // had borrowed. In practice at most one editor can plausibly
        // resolve a single in-flight drag, but looping is no more
        // expensive than an `if let` and stays correct if that ever
        // changes.
        for (track_index, path) in generic_sample_drops {
            self.load_wav_as_sampler(track_index, &path);
        }
        if any_drumkit_drag_resolved {
            // The drag ended over this window (or was cancelled there);
            // either way, the Browser pane's own release-driven clear
            // (`SlimphonicApp::update`) never saw it, since it happened
            // in a different OS window.
            self.dragging = None;
        }
        apply_undo_events(self, undo_events);
    }
}

/// What every instrument editor window reads this frame, captured before
/// the loop over `self.tracks` borrows it (see `draw_instrument_windows`
/// for why each is read where it is).
struct InstrumentWindowFrame<'a> {
    /// The engine's rate, for the facts line's latency.
    sample_rate: u32,
    /// What the "Claim MIDI" list offers (`claim_devices`).
    claim_devices: &'a [ClaimDevice],
    any_gui_destroyed_at: Option<f64>,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    keyboard_as_midi_enabled: bool,
    keyboard_layout: crate::computer_keyboard::KeyboardLayout,
    main_window_focused: bool,
    /// A sample drag from the Browser is in flight, and its file.
    browser_drag_active: bool,
    dragging_wav_path: Option<PathBuf>,
    /// The ROOT window's view of that drag, in screen space.
    root_drag_released: bool,
    root_global_cursor_pos: Option<egui::Pos2>,
    /// The audio callback's heartbeat (`InstrumentPresetHost`).
    heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
    /// What the wrapper's facts line is resolved from.
    plugins: &'a [AnyPluginInfo],
    catalog: &'a crate::web_catalog::manifest::Catalog,
    /// Each plugin's native-GUI scale (`PluginPrefs::gui_scale`) and
    /// keyboard pill (`PluginPrefs::keys_to_plugin`).
    prefs: &'a crate::plugin_prefs::PluginPrefs,
    /// Where the computer keyboard's notes are recorded as held (device 1).
    keyboard: &'a crate::midi::KeyboardNotes,
    /// The song is playing (a Groovebox step click then sounds nothing).
    transport_playing: bool,
    /// The running Groovebox Play: its track, where it is in the pattern, its slot.
    groovebox_play: Option<(u64, f32, usize)>,
}

/// What one instrument editor window decided this frame, applied after
/// the loop (it needs `&mut self` beyond the track).
#[derive(Default)]
struct WindowOutcome {
    /// A claim checked or unchecked in this window's "Claim MIDI" list.
    claim_action: Option<crate::midi::routing::ClaimAction>,
    undo_events: Vec<crate::clap_host::PendingUndoEvent>,
    space_toggled: bool,
    drumkit_drag_resolved: bool,
    /// A sample dropped onto this (non-Drum Kit) editor.
    generic_drop: Option<PathBuf>,
    /// The Sampler piano strip key the mouse holds this frame.
    sampler_strip_key: Option<u8>,
    /// A preset bar's message for the status bar.
    status: Option<String>,
    /// The scale pill's pick (`Some(None)`: Auto); the GUI is already destroyed.
    gui_scale_picked: Option<Option<u16>>,
    /// The keyboard pill's new state, saved for the plugin after the loop.
    keys_to_plugin_picked: Option<bool>,
    /// The Generic tab's Reload and sleep checkbox.
    head_actions: GenericHeadActions,
    /// A missing plugin's button pressed in the window.
    missing_action: Option<MissingAction>,
    /// The key events this editor's own window saw, for the app's one
    /// computer-keyboard driver (`SlimphonicApp::apply_keyboard_events`).
    keys: crate::computer_keyboard::KeyboardFeed,
    /// The Groovebox panel's edits and row commands.
    groovebox: Option<super::groovebox_ui::GrooveboxOutput>,
    /// Space in a Groovebox window: Groovebox Play.
    groovebox_space: bool,
    /// The Groovebox window's undo or redo of a pattern edit (app undo).
    groovebox_step: Option<crate::edit_history::UndoStep>,
}

/// One track's instrument editor: its OS window (kept alive, invisible,
/// while the plugin's native GUI is), the wrapper bar, the native GUI or
/// panel, drag-and-drop onto it, and its keyboard passthrough.
fn draw_instrument_window(
    ctx: &egui::Context,
    track: &mut crate::Track,
    frame: &InstrumentWindowFrame<'_>,
    window_placements: &mut WindowPlacements,
) -> WindowOutcome {
    let &InstrumentWindowFrame {
        any_gui_destroyed_at,
        tempo_bpm,
        meter,
        keyboard_as_midi_enabled,
        keyboard_layout,
        main_window_focused,
        browser_drag_active,
        ref dragging_wav_path,
        root_drag_released,
        root_global_cursor_pos,
        heartbeat,
        plugins,
        catalog,
        prefs,
        keyboard,
        claim_devices: _,
        sample_rate,
        transport_playing,
        groovebox_play,
    } = frame;
    let mut outcome = WindowOutcome::default();
    // `with_native_gui_mut`: a blocking lock is fine, the audio
    // thread never touches this mutex. `clap.undo` has no VST3
    // equivalent (`plans/20260920.Vst3Gui.md`'s "Out of scope"),
    // hence the `as_clap_main_mut` downcast -- `None` for a VST3
    // instrument's `Vst3Gui`.
    if let Some(events) = track
        .track
        .with_native_gui_mut(|gui| gui.as_clap_main_mut().map(|g| g.drain_undo_events()))
        .flatten()
    {
        outcome.undo_events.extend(events);
    }
    // Keep the wrapper's OS window alive (invisible) as long as the
    // plugin's native GUI is: not calling `show_viewport_immediate`
    // closes a viewport for good, and a companion window reparenting
    // against a mid-teardown wrapper produced a `BadWindow` panic.
    // The wrapper closes only once `embedded_gui` is `None` too.
    let editor_visible_now = track.show_editor;
    let viewport_id = track.editor_viewport_id();
    let visible_sent_id = egui::Id::new("instrument_window_visible_sent").with(viewport_id);
    if !editor_visible_now && track.embedded_gui.is_none() {
        // The viewport closes; a new one starts from its builder.
        ctx.memory_mut(|m| m.data.remove::<bool>(visible_sent_id));
        return outcome;
    }
    // This instrument's own accent is its owning track's color
    // (`plans/2026-PluginLayout.md` section 2) -- computed early,
    // before any of `track`'s individual fields start being
    // mutably borrowed below (`track_color` only reads `track`
    // immutably; interleaving that with a later `&mut track.
    // some_field` borrow within the same expression doesn't
    // compile, even though the two are logically disjoint).
    let accent = track_color(track);
    let slot_label = match &track.slot {
        InstrumentSlot::Empty => "Empty".to_string(),
        InstrumentSlot::Plugin(handle) => handle.display_name.clone(),
        InstrumentSlot::Missing { plugin, .. } => plugin.display_name.clone(),
    };
    // Checked up front (cached) so the default size and tab strip
    // can be decided before the viewport opens.
    let InstrumentEditorView {
        gui_supported,
        bundled_kind,
        effective_tab,
    } = instrument_editor_view(track);
    let first_tab = wrapper_first_tab(gui_supported, bundled_kind.is_some());

    // The Groovebox's pads take a sample dropped on them as the Drum Kit's do.
    let is_drumkit = matches!(
        bundled_kind,
        Some(BundledInstrumentKind::DrumKit | BundledInstrumentKind::Groovebox)
    );
    // `gui_create` takes no window handle, so it can run before
    // the viewport exists purely to learn the preferred size; it's
    // idempotent. Opening at the real size avoids the visible
    // resize hop. The generic default fits the two-per-oscillator
    // layout plus the wrapper bar.
    let generic_default = [460.0, 400.0 + WRAPPER_BAR_HEIGHT];
    let plugin_key = track.slot.handle().and_then(|h| h.source.key());
    let gui_scale_choice = plugin_key.as_ref().and_then(|key| prefs.gui_scale(key));
    let keys_to_plugin = plugin_key
        .as_ref()
        .is_some_and(|key| prefs.keys_to_plugin(key));
    let gui_scale = native_gui_scale(gui_scale_choice, ctx.pixels_per_point());
    let native_size_hint = if gui_supported {
        native_size_hint(ctx, viewport_id, any_gui_destroyed_at, || {
            track
                .track
                .with_native_gui_mut(|gui| gui.create_fitted(gui_scale, max_native_size(ctx)))
                .flatten()
        })
    } else {
        None
    };
    let default_size = if let Some(native_size) = native_size_hint {
        let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
        [v.x, v.y]
    } else if gui_supported {
        // No size reported: a reasonable guess, corrected by
        // the per-frame sync later.
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else if let InstrumentSlot::Plugin(handle) = &track.slot {
        match bundled_kind {
            Some(BundledInstrumentKind::TriadicSynth) => {
                // Sized from `measure_panel_size`'s real layout pass.
                let content = super::triadic_synth_ui::measure_panel_size(handle, &track.track);
                wrapper_window_size(content).into()
            }
            Some(BundledInstrumentKind::Sampler) => {
                let content = super::sampler_ui::measure_panel_size();
                wrapper_window_size(content).into()
            }
            Some(BundledInstrumentKind::DrumKit) => {
                // The Drum Kit's panel, from its layout constants.
                let content = super::drumkit_ui::measure_panel_size();
                wrapper_window_size(content).into()
            }
            Some(BundledInstrumentKind::Groovebox) => match &track.groovebox {
                Some(pattern) => {
                    wrapper_window_size(super::groovebox_ui::window_content_size(pattern, meter))
                        .into()
                }
                None => generic_default,
            },
            Some(BundledInstrumentKind::Luthier) => {
                // Measured like TriadicSynth's.
                let workshop = super::luthier_ui::workshop_on(ctx, Arc::as_ptr(handle) as usize);
                let content = super::luthier_ui::measure_panel_size(&handle.controls, workshop);
                wrapper_window_size(content).into()
            }
            None => generic_default,
        }
    } else {
        generic_default
    };
    // `with_drag_and_drop(true)`: off by default per viewport, needed
    // for the Drum Kit's pad drag-and-drop.
    let mut builder =
        plugin_wrapper_builder(viewport_id, format!("{} — {}", track.name, slot_label))
            .with_visible(editor_visible_now)
            .with_drag_and_drop(true);
    if !native_size_unknown_in_cooldown(ctx, gui_supported, native_size_hint, any_gui_destroyed_at)
    {
        builder = builder.with_inner_size(default_size);
    }
    // Placed on opening (and on reappearing after being hidden), or
    // where the user last moved this track's editor; keyed by track,
    // so an instrument swap's new viewport keeps the spot.
    let placement_key = EditorWindow::Instrument(track.id);
    if editor_visible_now {
        builder = window_placements.place(builder, placement_key, viewport_id, default_size.into());
    }

    // The editor window's own parameter undo, over the panel it
    // draws (never a plugin's own native GUI: that has its own).
    let controls: &[effects::EffectControl] = match &track.slot {
        InstrumentSlot::Plugin(h) => &h.controls,
        InstrumentSlot::Empty | InstrumentSlot::Missing { .. } => &[],
    };
    track.param_undo.bind(controls);
    let param_undo = &mut track.param_undo;
    // A Groovebox window's Ctrl+Z undoes its newest edit, a knob (this history) or a
    // step (app undo, applied after the loop): `UndoLanes` keeps their order.
    let is_groovebox = track.groovebox.is_some();
    let track_id = track.id;
    let groovebox_lanes = &mut track.groovebox_lanes;
    let mut groovebox_step = None;
    let host_panel_shown =
        !(effective_tab == crate::WrapperTab::Native && gui_supported) && !controls.is_empty();
    let mut undo_step = None;
    let native_shown = effective_tab == crate::WrapperTab::Native && gui_supported;
    let mut gui_scale_picked = None;
    let slot = &track.slot;
    let facts = slot
        .handle()
        .map(|h| plugin_facts(&h.source, plugins, catalog))
        .unwrap_or_default()
        .with_latency(track.track.instrument_latency(), sample_rate)
        .with_host_calls(track.track.instrument_readouts().host_calls.rates())
        .with_one_core(slot.handle().and_then(|h| {
            crate::app_tracks::one_core_of(&h.source, crate::app_tracks::KEEP_ON_ONE_CORE, prefs)
        }));
    let test_note_held = &mut track.test_note_held;
    let sampler_waveform_cache = &mut track.sampler_waveform_cache;
    let wrapper_tab = &mut track.wrapper_tab;
    let embedded_gui = &mut track.embedded_gui;
    let gui_hidden_since = &mut track.gui_hidden_since;
    let mut keys_to_plugin_picked = None;
    let mut head_actions = GenericHeadActions::default();
    let mut missing_action: Option<MissingAction> = None;
    let wrapper_keyboard_held_notes = &mut track.wrapper_keyboard_held_notes;
    // The engine's handle, named apart from the GUI-side `track`.
    let track_handle = &track.track;
    let preset_host = InstrumentPresetHost::new(track_handle, heartbeat, ctx);
    let mut close_requested = false;
    // Only meaningful for the Drum Kit arm below; every other
    // plugin ignores both. `drumkit_drag_path` is `Some` only
    // for a Drum Kit track, so a sample dragged from the Browser
    // pane can never accidentally "land" on some other open
    // editor's window.
    let drumkit_drag_path = is_drumkit.then_some(dragging_wav_path.as_deref()).flatten();
    let mut drumkit_drag_resolved = false;
    // The same drag, offered to every *other* open instrument
    // editor generically — see the `if !is_drumkit` block inside
    // the closure below for what "resolved" means here (either
    // an app-internal drop or a real OS file drop), and
    // `generic_sample_drops`, collected after the whole loop,
    // for how it's applied.
    let generic_drag_path = (!is_drumkit)
        .then_some(dragging_wav_path.as_deref())
        .flatten();
    let mut generic_drag_resolved: Option<PathBuf> = None;
    // A file picked through the Sampler's "Browse for Sample": loaded
    // like a drop on the editor (`generic_sample_drops`).
    let mut sampler_out = super::sampler_ui::SamplerPanelOutput::default();
    let groovebox_pattern = track.groovebox.as_ref();
    let mut groovebox_out = None;
    // Translated into this viewport's own local space from
    // *inside* its own `show_viewport_immediate` closure below,
    // since only there is its own current outer rect known —
    // see `root_global_cursor_pos`'s own doc comment above.

    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        // `with_visible` only sets the initial state; keep it in
        // sync, sending only a change: every viewport command also
        // requests a repaint, so a per-frame send kept the app
        // repainting at the display's full rate.
        if ctx.memory(|m| m.data.get_temp::<bool>(visible_sent_id)) != Some(editor_visible_now) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(editor_visible_now));
            ctx.memory_mut(|m| m.data.insert_temp(visible_sent_id, editor_visible_now));
        }
        if !editor_visible_now {
            // Hidden but alive: nothing else to do this frame.
            return;
        }
        window_placements.observe(
            placement_key,
            ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
        );
        // Re-evaluated from *this* viewport's own frame, not the
        // root window's: if the main window goes idle (loses
        // focus, stops repainting -- ordinary reactive-GUI
        // behavior), a command sent only from its own pass would
        // never fire again, leaving whatever `WindowLevel` was
        // last sent stuck at the OS level with nothing left to
        // correct it. `main_window_focused || this window's own
        // focus` covers both click-to-focus and focus-follows-
        // mouse window managers -- a drag that's moved onto this
        // window without a click yet (focus-follows-mouse) or
        // still in flight from the Browser pane under click-to-
        // focus (this window was never clicked, so the main
        // window plausibly still has focus) must both still count.
        let this_focused = ctx.input(|i| i.focused);
        outcome
            .keys
            .feed(ctx, keyboard_as_midi_enabled, this_focused);
        super::window_placement::note_window_focus(
            ctx,
            this_focused
                || embedded_gui
                    .as_mut()
                    .is_some_and(|gui| gui.has_input_focus()),
        );
        let level = if browser_drag_active && (main_window_focused || this_focused) {
            egui::WindowLevel::AlwaysOnTop
        } else {
            // The open editor stays above the main window while the app
            // is in use (`editor_window_level`).
            super::window_placement::editor_window_level(ctx)
        };
        // Sent only on a change: each send is an X11 `_NET_WM_STATE`
        // message, and one per frame is enough window-manager churn to
        // stop a drag in the Browser from ever passing its threshold.
        // Keyed per viewport, since every open editor runs this.
        let level_id = egui::Id::new("instrument_window_level_sent").with(viewport_id);
        if ctx.memory(|m| m.data.get_temp::<egui::WindowLevel>(level_id)) != Some(level) {
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            ctx.memory_mut(|m| m.data.insert_temp(level_id, level));
        }
        // This viewport's own local view of the in-flight
        // app-internal drag, built from the ROOT window's
        // authoritative position and release state (`root_
        // global_cursor_pos`/`root_drag_released`, captured
        // before the loop) rather than this window's own
        // `ctx.input()` — see `AppDrag`'s own doc comment for why
        // that's necessary. Shared by the Drum Kit arm below and
        // the generic drop handling right after it.
        let this_viewport_inner_rect = ctx.input(|i| i.viewport().inner_rect);
        if let Some(rect) = this_viewport_inner_rect {
            // Read the viewport id before taking the memory lock: egui's context is
            // one RwLock, so `ctx.viewport_id()` inside `memory_mut` deadlocks the
            // GUI thread (seen live as an editor that never paints, then a hang).
            let slot = editor_inner_rect_id(ctx.viewport_id());
            ctx.memory_mut(|m| m.data.insert_temp(slot, rect));
        }
        let this_local_pos = root_global_cursor_pos
            .and_then(|global| this_viewport_inner_rect.map(|rect| global - rect.min.to_vec2()));
        let drumkit_drag = drumkit_drag_path.map(|path| AppDrag {
            path,
            local_pos: this_local_pos,
            released: root_drag_released,
        });
        // Every *other* open instrument editor — not Drum Kit,
        // which resolves its own drop per-pad above and ignores
        // this — is a plausible drop target too, CLAP or VST3,
        // bundled or third-party alike: a sample landing anywhere
        // on the window loads the same way dropping it on the
        // track's own lane in the Tracks pane already does
        // (`SlimphonicApp::load_wav_as_sampler`, applied once per
        // the whole loop, below), regardless of which specific
        // plugin is loaded — this block never inspects `slot` to
        // decide whether to offer the visual/drop at all, only
        // whether one actually lands. `arrived` mirrors the same
        // "inside this window's own bounds" check `AppDrag`'s
        // consumers already use for their own ghost visuals,
        // since `this_local_pos` is known well before the cursor
        // has actually reached this window. An OS-level file drop
        // needs no such check: unlike Drum Kit's sixteen pads,
        // there's only one drop target here, so the position-less
        // XDND protocol (see `AppDrag`'s doc comment) is no
        // obstacle at all.
        if !is_drumkit {
            let arrived =
                this_local_pos.is_some_and(|p| ctx.input(|i| i.screen_rect()).contains(p));
            if let Some(path) = generic_drag_path.filter(|_| arrived) {
                let text = format!(
                    "{} {}",
                    icons::SAMPLE,
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                super::widgets::draw_drag_ghost(ctx, this_local_pos, text);
            }
            let os_dropped_path =
                ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()));
            if let Some(path) = os_dropped_path {
                generic_drag_resolved = Some(path);
            } else if arrived && root_drag_released {
                if let Some(path) = generic_drag_path {
                    generic_drag_resolved = Some(path.to_path_buf());
                }
            }
        }
        // The wrapper bar: `wrapper_first_tab` beside Generic, as in the effect
        // wrapper, or Generic alone for a plugin with neither a GUI nor a panel of ours.
        // A docked GUI covers anything egui paints below the bar.
        let layer = match embedded_gui.as_mut() {
            Some(gui) => BarLayer::for_wrapper(native_shown, gui.has_input_focus()),
            None => BarLayer::Plain,
        };
        wrapper_bar_panel(ctx, "instrument_wrapper_bar").show(ctx, |ui| {
            let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                track.track.with_native_gui_mut(|g| f(g));
            };
            let menu_supported = track
                .track
                .with_clap_main_thread(|m| m.context_menu_supported())
                .unwrap_or(false);
            wrapper_bar_global_menu(
                ui,
                "instrument_global_menu",
                menu_supported,
                &call_main,
                layer,
            );
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                if let Some(tab) = wrapper_tab_strip(ui, first_tab, effective_tab, accent).clicked {
                    *wrapper_tab = Some(tab);
                }
                ui.add_space(WRAPPER_BAR_GAP);
                outcome.claim_action =
                    draw_claim_picker(ui, track.id, &track.midi_claims, frame.claim_devices, layer);
                if native_shown {
                    ui.add_space(WRAPPER_BAR_GAP);
                }
                let size_fallback = native_shown
                    && track_handle
                        .with_native_gui_mut(|g| g.scale_fallback_applied())
                        .unwrap_or(false);
                gui_scale_picked = gui_scale_pill(
                    ui,
                    viewport_id,
                    native_shown,
                    layer,
                    gui_scale_choice,
                    size_fallback,
                )
                .and_then(|pill| pill.picked);
                external_window_button(
                    ctx,
                    ui,
                    &NativeGuiAccess(&**track_handle, Some(&facts.path)),
                    &slot_label,
                );
                editor_retry_pill(ui, Some(&facts.path));
                if let Some(pill) = keyboard_pill(ui, native_shown, layer, keys_to_plugin, accent) {
                    if pill.clicked() {
                        keys_to_plugin_picked = Some(!keys_to_plugin);
                    }
                }
                if host_panel_shown {
                    ui.add_space(WRAPPER_BAR_GAP);
                    undo_step = super::widgets::undo_redo_request(
                        ui,
                        param_undo.can_undo()
                            || (is_groovebox
                                && groovebox_lanes.can(crate::edit_history::UndoStep::Undo)),
                        param_undo.can_redo()
                            || (is_groovebox
                                && groovebox_lanes.can(crate::edit_history::UndoStep::Redo)),
                        !ctx.wants_keyboard_input(),
                    );
                }
            });
        });
        if let Some(step) = undo_step {
            let lane = is_groovebox.then(|| groovebox_lanes.take(step)).flatten();
            if lane == Some(crate::app_groovebox::UndoLane::Pattern) {
                groovebox_step = Some(step);
            } else {
                param_undo.step(step, controls, Some(&preset_host));
            }
        }
        let pushed_before = param_undo.pushed();
        // A new scale: the GUI is created anew after the cooldown this starts.
        let any_gui_destroyed_at = if gui_scale_picked.is_some() {
            destroy_native_gui_for_rescale(
                &NativeGuiAccess(&**track_handle, Some(&facts.path)),
                embedded_gui,
            );
            Some(ctx.input(|i| i.time))
        } else {
            any_gui_destroyed_at
        };
        let values_before = ParamUndo::snapshot(controls);
        // Same nested theme scope as the effect editor, this
        // instrument's own accent (its owning track's color).
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.scope(|ui| {
                *ui.visuals_mut() = theme::plugin_visuals(accent);
                draw_plugin_error(ui, &track_handle.instrument_readouts());
                match slot {
                    InstrumentSlot::Plugin(handle) => {
                        let access = NativeGuiAccess(&**track_handle, Some(&facts.path));
                        draw_native_gui_or_fallback(
                            ctx,
                            ui,
                            native_shown,
                            &access,
                            gui_scale,
                            embedded_gui,
                            gui_hidden_since,
                            any_gui_destroyed_at,
                            viewport_id,
                            &slot_label,
                            |ui| {
                                head_actions = draw_instrument_panel(
                                    ui,
                                    handle,
                                    track_handle,
                                    &preset_host,
                                    test_note_held,
                                    sampler_waveform_cache,
                                    tempo_bpm,
                                    meter,
                                    drumkit_drag,
                                    &mut drumkit_drag_resolved,
                                    effective_tab == crate::WrapperTab::Generic,
                                    &facts,
                                    &mut sampler_out,
                                    GrooveboxPanelIo {
                                        pattern: groovebox_pattern,
                                        transport_playing,
                                        play: groovebox_play
                                            .filter(|p| p.0 == track_id)
                                            .map(|p| (p.1, p.2)),
                                        out: &mut groovebox_out,
                                    },
                                )
                            },
                        );
                    }
                    InstrumentSlot::Empty => {
                        ui.weak("No instrument loaded.");
                    }
                    InstrumentSlot::Missing { plugin, .. } => {
                        let install =
                            super::plugin_facts::catalogue_id_of(catalog, &plugin.source).is_some();
                        missing_action = missing_panel(ui, plugin, install);
                    }
                }
            });
        });
        if let Some(before) = preset_host.replaced.take() {
            param_undo.record_state_before(before, ctx.input(|i| i.time));
        }
        if let Some(before) = preset_host.bar_replaced.take() {
            param_undo.record_bar_before(before, ctx.input(|i| i.time));
        }
        observe_param_edits(ctx, param_undo, &values_before, controls);
        if is_groovebox && param_undo.pushed() > pushed_before {
            groovebox_lanes.record(crate::app_groovebox::UndoLane::Params);
        }
        if let Some(status) = preset_host.status.take() {
            outcome.status = Some(status);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        // Its own OS window. Ctrl+Space always reaches the main
        // transport, whatever has keyboard focus here.
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Space)) {
            outcome.space_toggled = true;
        }
        // Plain Space toggles the main transport, as everywhere; in a Groovebox window it
        // plays the pattern (Groovebox Play).
        if !ctx.wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Space) && !i.modifiers.ctrl)
        {
            if is_groovebox {
                outcome.groovebox_space = true;
            } else {
                outcome.space_toggled = true;
            }
        }
        // Computer-keyboard-as-MIDI wrapper passthrough. An egui wrapper's
        // own key events feed the app's one driver (the `feed` above); the
        // grab below exists only while a docked native GUI is embedded,
        // and also requires the global feature to be on -- otherwise keys
        // would be grabbed away from the plugin for a feature that isn't
        // even active.
        match embedded_gui.as_mut() {
            Some(gui) => {
                // Same signal `draw_native_gui_or_fallback` uses to
                // decide whether the companion window should even
                // stay mapped: has this app's own OS focus
                // genuinely left to another application (not just
                // moved to a different one of our own windows)?
                // Without it, a note held while the user switches to
                // another application never gets its key-up (it no
                // longer reaches this window's X11 grab) and rings on.
                let own_app_focused =
                    main_window_focused || ctx.input(|i| i.focused) || gui.has_input_focus();
                // Only while the computer keyboard reaches this track (the
                // pool or a claim); the router sends the notes there.
                let reached = keyboard
                    .targets()
                    .iter()
                    .any(|h| Arc::ptr_eq(h, track_handle));
                let playing_keys = keyboard_as_midi_enabled && own_app_focused && reached;
                gui.set_key_grab(crate::embedded_gui::KeyGrab::for_wrapper(
                    keys_to_plugin,
                    playing_keys,
                ));
                // Grabbed keys arrive on the GUI's own X11 event queue, never
                // via `ctx.input`; the plugin gets the first say (VST3).
                let routed = gui.route_keys(|key| {
                    track_handle
                        .with_native_gui_mut(|g| g.key_event(key))
                        .unwrap_or(false)
                });
                outcome.space_toggled |= routed.transport;
                if playing_keys {
                    play_grabbed_keys(
                        ctx,
                        wrapper_keyboard_held_notes,
                        &routed.notes,
                        keyboard_layout,
                        keyboard,
                    );
                } else if !wrapper_keyboard_held_notes.is_empty() {
                    for note in wrapper_keyboard_held_notes.release_all() {
                        keyboard.note_off(note);
                    }
                }
            }
            None if !wrapper_keyboard_held_notes.is_empty() => {
                // The embedded GUI just closed/was torn down with
                // keys still held -- release them rather than
                // stranding a note.
                for note in wrapper_keyboard_held_notes.release_all() {
                    keyboard.note_off(note);
                }
            }
            None => {}
        }
    });

    crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    if close_requested {
        // The window's [X]: a hide, see `Track::hide_editor`.
        track.hide_editor(ctx.input(|i| i.time));
    }
    outcome.drumkit_drag_resolved = drumkit_drag_resolved;
    outcome.generic_drop = generic_drag_resolved.or(sampler_out.browse);
    outcome.sampler_strip_key = sampler_out.held_strip_key;
    if let Some(status) = sampler_out.status.take() {
        outcome.status = Some(status);
    }
    outcome.gui_scale_picked = gui_scale_picked;
    outcome.keys_to_plugin_picked = keys_to_plugin_picked;
    outcome.head_actions = head_actions;
    outcome.missing_action = missing_action;
    outcome.groovebox = groovebox_out;
    outcome.groovebox_step = groovebox_step;
    outcome
}

#[cfg(all(test, target_os = "linux"))]
#[path = "native_gui_live_tests.rs"]
mod native_gui_live_tests;

#[cfg(test)]
#[path = "effect_drop_tests.rs"]
mod effect_drop_tests;

#[cfg(test)]
mod effect_owner_accent_tests {
    use super::*;

    /// An app on the fake backend, so Master has a chain.
    fn app_on_fake() -> SlimphonicApp {
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        SlimphonicApp::new(crate::fonts::context(), Some(engine), None)
    }

    fn bundled_gate() -> crate::AnyPluginInfo {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_gate/gate.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Gate");
        crate::AnyPluginInfo::from_arc(Arc::new(info))
    }

    /// The colour of the open tab's label (`tab`) in the effect windows the
    /// app draws: the window's accent.
    fn open_tab_colour(app: &mut SlimphonicApp, tab: &str) -> egui::Color32 {
        let ctx = crate::fonts::context();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(Default::default(), |ctx| {
                let _ = app.draw_effect_windows(ctx);
            }));
        }
        let mut colour = None;
        for s in &out.unwrap().shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == tab {
                        colour = Some(t.galley.job.sections[0].format.color);
                    }
                }
            });
        }
        colour.expect("the open tab's label")
    }

    #[test]
    fn reloading_an_effect_keeps_its_slot_id_its_editor_and_every_parameter_value() {
        crate::settings::with_temp_config_home(|| {
            // No engine: the parameter values reach the plugin by the offline flush, as a project
            // save does.
            let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &bundled_gate());
            let old = handle.effects.snapshot()[0].clone();
            old.show_editor.store(true, Ordering::Relaxed);
            for (i, control) in old.controls.iter().enumerate() {
                let range = control.range.clone();
                let (lo, hi) = (range.min(), range.max());
                control
                    .value
                    .set(lo + (hi - lo) * (0.3 + 0.1 * (i % 5) as f32));
            }
            let before: Vec<(String, f32)> = old
                .controls
                .iter()
                .map(|c| (c.name().to_string(), c.value.get()))
                .collect();
            app.reload_effect(crate::EffectChainId::Track(app.tracks[bass].id), old.id);
            let slots = handle.effects.snapshot();
            assert_eq!(slots.len(), 1);
            let new = &slots[0];
            assert!(!Arc::ptr_eq(new, &old), "a new instance");
            assert_eq!(new.id, old.id, "the same slot id");
            assert!(
                new.show_editor.load(Ordering::Relaxed),
                "the editor stays open"
            );
            let after: Vec<(String, f32)> = new
                .controls
                .iter()
                .map(|c| (c.name().to_string(), c.value.get()))
                .collect();
            assert_eq!(after.len(), before.len());
            for ((name, was), (_, now)) in before.iter().zip(&after) {
                assert!((was - now).abs() < 1e-4, "{name}: {was} became {now}");
            }
            assert_eq!(app.status_message.as_deref(), Some("Reloaded Gate"));
        });
    }

    #[test]
    fn a_plugin_the_user_keeps_awake_loads_with_the_sleep_flag_off() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let gate = bundled_gate();
            app.web_catalog
                .prefs
                .set_may_sleep(&gate.key(), false)
                .unwrap();
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &gate);
            assert!(handle.effects.snapshot()[0].readouts.keep_awake());
        });
    }

    #[test]
    fn a_track_effects_window_takes_the_tracks_colour_and_follows_a_change() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let bass = app.add_track_with_name("Bass".into());
            let handle = app.tracks[bass].track.clone();
            app.add_effect_to_chain(&handle.effects, &bundled_gate());
            let slot = handle.effects.snapshot()[0].clone();
            slot.show_editor.store(true, Ordering::Relaxed);
            let colour = track_color(&app.tracks[bass]);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), colour);
            let picked = egui::Color32::from_rgb(20, 200, 90);
            assert_ne!(picked, colour);
            app.tracks[bass].color_override = Some(picked);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), picked);
        });
    }

    #[test]
    fn a_master_effects_window_takes_the_master_slots_accent() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let master = app.audio.as_ref().unwrap().master_effects.clone();
            app.add_effect_to_chain(&master, &bundled_gate());
            master.snapshot()[0]
                .show_editor
                .store(true, Ordering::Relaxed);
            let visuals = crate::fonts::context().style().visuals.clone();
            let accent = visuals.selection.bg_fill;
            assert_eq!(effect_owner_accent(None, &visuals), accent);
            assert_eq!(open_tab_colour(&mut app, "Slimphonic"), accent);
        });
    }

    #[test]
    fn a_third_party_effects_window_takes_the_tracks_colour_too() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app_on_fake();
            let pad = app.add_track_with_name("Pad".into());
            let slot = crate::ui::panel_probe::probe_effect_slot(
                "Some LADSPA Echo",
                crate::ui::panel_probe::probe_controls_from([("Delay", 0.0, 1.0, 0.5)]),
            );
            assert!(slot.source.bundled_kind().is_none());
            slot.show_editor.store(true, Ordering::Relaxed);
            app.tracks[pad].track.effects.edit(|slots| slots.push(slot));
            assert_eq!(
                open_tab_colour(&mut app, "Generic"),
                track_color(&app.tracks[pad])
            );
        });
    }
}

#[cfg(test)]
mod native_gui_service_tests {
    use super::*;
    use std::time::Duration;

    /// A plugin timer 20 ms out gets its frame 20 ms out, not "now": egui
    /// subtracts its predicted frame time from every delayed repaint.
    #[test]
    fn a_timer_wait_survives_egui_bringing_the_repaint_forward() {
        let predicted_dt = 1.0 / 60.0;
        let wait = Duration::from_millis(20);
        let asked = repaint_delay_for(wait, predicted_dt);
        let egui_waits = asked.saturating_sub(Duration::try_from_secs_f32(predicted_dt).unwrap());
        assert_eq!(egui_waits, wait);
        // The old fixed 16 ms request became an immediate repaint.
        assert_eq!(
            Duration::from_millis(16)
                .saturating_sub(Duration::try_from_secs_f32(predicted_dt).unwrap()),
            Duration::ZERO
        );
    }

    /// X11 sizes are physical pixels and the wrapper divides by the scale
    /// exactly once, whatever `set_scale` told the plugin.
    #[test]
    fn wrapper_size_divides_a_physical_native_size_by_the_scale_once() {
        let at_two = wrapper_size_for_native((1000, 600), 2.0);
        assert_eq!(at_two, wrapper_window_size(egui::vec2(500.0, 300.0)));
        let at_one = wrapper_size_for_native((1000, 600), 1.0);
        assert_eq!(at_one, wrapper_window_size(egui::vec2(1000.0, 600.0)));
    }

    /// A plugin that resizes itself after `create` (Vital and Surge do, right
    /// after embedding) gets the same window as the first open: GUI plus
    /// bar plus both margins, not the bar alone.
    #[test]
    fn a_plugin_initiated_resize_gets_the_same_window_as_the_first_open() {
        for ppp in [1.0, 1.5, 2.0] {
            for native in [(1572, 921), (260, 180), (1000, 600)] {
                let first = wrapper_size_for_native(native, ppp);
                assert_eq!(capped_wrapper_size(native, None, ppp), first);
                assert_eq!(capped_wrapper_size(native, Some((9999, 9999)), ppp), first);
                let content = egui::vec2(native.0 as f32 / ppp, native.1 as f32 / ppp);
                assert_eq!(
                    first - content,
                    egui::vec2(
                        2.0 * CENTRAL_PANEL_MARGIN,
                        WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN
                    )
                );
            }
        }
    }

    /// Surge XT's own report (2396x1493 px at 1.5x) on a 1706x960 point
    /// monitor: the window used to be taller than the screen.
    #[test]
    fn an_oversized_gui_is_capped_to_the_monitors_share() {
        let monitor = egui::vec2(1706.0, 960.0);
        let ppp = 1.5;
        let max = max_native_size_on(monitor, ppp);
        let window = capped_wrapper_size((2396, 1493), Some(max), ppp);
        assert!(
            window.x <= monitor.x * MAX_WRAPPER_SCREEN_SHARE + 0.01,
            "{window:?}"
        );
        assert!(
            window.y <= monitor.y * MAX_WRAPPER_SCREEN_SHARE + 0.01,
            "{window:?}"
        );
        // The cap binds on the tighter axis and is used fully.
        assert!(
            window.y >= monitor.y * MAX_WRAPPER_SCREEN_SHARE - 1.0,
            "{window:?}"
        );
        // A GUI that fits is left alone.
        assert_eq!(
            capped_wrapper_size((1572, 921), Some(max), ppp),
            wrapper_size_for_native((1572, 921), ppp)
        );
    }

    /// A viewport command asks for a repaint of its viewport, so sending
    /// one every frame is a repaint loop; the wrapper and the main window
    /// send theirs only on a change.
    #[test]
    fn a_viewport_command_requests_a_repaint() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title("x".into()));
        });
        assert!(ctx.has_requested_repaint());
    }
}

#[cfg(test)]
mod sidechain_picker_tests {
    use super::*;
    use crate::{RouteEdge, RouteTarget, SlimphonicApp, TrackKind};

    fn pick(id: u64, kind: TrackKind, routes_to: &[u64]) -> SidechainPick {
        SidechainPick {
            id,
            name: format!("t{id}"),
            color: None,
            kind,
            routes_to: routes_to.iter().map(|&id| RouteTarget::Track(id)).collect(),
        }
    }

    fn ids(picks: &[SidechainPick], owner: u64) -> Vec<u64> {
        slot_source_options(picks, RouteTarget::Track(owner), SlotInput::Sidechain)
            .iter()
            .map(|t| t.id)
            .collect()
    }

    fn route(app: &mut SlimphonicApp, from: usize, to: usize, gain: f32) {
        let target = RouteTarget::Track(app.tracks[to].id);
        app.tracks[from]
            .route_targets
            .push(RouteEdge { target, gain });
    }

    /// Bram's example: Kick feeds Bass through a Mixer "Sidechain to this
    /// track" (a gain-0 route), Pad through an ordinary route; Hats only
    /// goes to Master. Bass's dropdown offers Kick and Pad, never Hats.
    #[test]
    fn only_tracks_routed_in_are_offered_at_any_gain() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let kick = app.add_track_with_name("Kick".into());
        let bass = app.add_track_with_name("Bass".into());
        let hats = app.add_track_with_name("Hats".into());
        let pad = app.add_track_with_name("Pad".into());
        route(&mut app, kick, bass, 0.0);
        route(&mut app, pad, bass, 100.0);
        let picks = sidechain_picks(&app.tracks);
        let bass_id = app.tracks[bass].id;
        assert_eq!(
            ids(&picks, bass_id),
            vec![app.tracks[kick].id, app.tracks[pad].id]
        );
        assert!(!ids(&picks, bass_id).contains(&app.tracks[hats].id));
        // Nothing is routed into Kick, so its dropdown has only None.
        assert!(ids(&picks, app.tracks[kick].id).is_empty());
    }

    /// A track the owner also feeds (a routing cycle) would loop the
    /// owner's own output into its detector; an Automation track is never
    /// audio.
    #[test]
    fn a_cycle_and_an_automation_track_are_not_offered() {
        let picks = [
            pick(1, TrackKind::Instrument, &[2]),
            pick(2, TrackKind::Bus, &[1]),
            pick(3, TrackKind::Automation, &[1]),
            pick(4, TrackKind::Sample, &[1]),
        ];
        assert_eq!(ids(&picks, 1), vec![4]);
    }

    /// Removing the cable keeps the source selected (and feeding), shown
    /// as "not routed" rather than silently swapped or dropped.
    #[test]
    fn a_source_no_longer_routed_in_stays_selected_and_is_marked() {
        let routed = [
            pick(1, TrackKind::Instrument, &[2]),
            pick(2, TrackKind::Instrument, &[]),
        ];
        let options = slot_source_options(&routed, RouteTarget::Track(2), SlotInput::Sidechain);
        assert_eq!(
            sidechain_selection(&routed, &options, Some(1)),
            SidechainSelection::Routed(&routed[0])
        );
        let unrouted = [
            pick(1, TrackKind::Instrument, &[]),
            pick(2, TrackKind::Instrument, &[]),
        ];
        let options = slot_source_options(&unrouted, RouteTarget::Track(2), SlotInput::Sidechain);
        assert!(options.is_empty());
        assert_eq!(
            sidechain_selection(&unrouted, &options, Some(1)),
            SidechainSelection::NotRouted(&unrouted[0])
        );
        assert_eq!(
            sidechain_selection(&unrouted, &options, None),
            SidechainSelection::None
        );
        // A source id with no track left reads as None, never a stray name.
        assert_eq!(
            sidechain_selection(&unrouted, &options, Some(99)),
            SidechainSelection::None
        );
    }

    /// The dropdown's rows: None, the sources routed in, a separator and the
    /// "New sidechain input:" label, then every other audio track. The owner,
    /// a track it feeds and an Automation track are never offered.
    #[test]
    fn the_rows_list_routed_sources_then_the_new_input_candidates() {
        let picks = [
            pick(1, TrackKind::Instrument, &[5]),
            pick(2, TrackKind::Instrument, &[]),
            pick(3, TrackKind::Automation, &[]),
            pick(4, TrackKind::Bus, &[]),
            pick(5, TrackKind::Instrument, &[4]),
            pick(6, TrackKind::Sample, &[]),
        ];
        let owner = RouteTarget::Track(5);
        let options = slot_source_options(&picks, owner, SlotInput::Sidechain);
        let selection = sidechain_selection(&picks, &options, None);
        assert_eq!(
            slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection),
            vec![
                SidechainRow::None,
                SidechainRow::Routed(&picks[0]),
                SidechainRow::Separator,
                SidechainRow::NewLabel,
                SidechainRow::New(&picks[1]),
                SidechainRow::New(&picks[5]),
            ],
            "no Automation (3), no Bus 4 (the owner feeds it), not the owner"
        );
        let owner = RouteTarget::Track(2);
        let selection = SidechainSelection::None;
        let rows = slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection);
        assert_eq!(rows[..2], [SidechainRow::None, SidechainRow::NoneYet]);
    }

    /// A new input is one undo step: the gain-0 route goes on undo and comes
    /// back on redo (the slot's source is not part of undo: it stays selected,
    /// shown "not routed", like any source whose cable is removed); a loop
    /// changes nothing.
    /// The MIDI list is the same rows over Instrument tracks only.
    #[test]
    fn the_midi_rows_hold_only_instrument_tracks() {
        let owner = RouteTarget::Track(9);
        let picks = vec![
            pick(1, TrackKind::Instrument, &[9]),
            pick(2, TrackKind::Bus, &[9]),
            pick(3, TrackKind::Sample, &[]),
            pick(4, TrackKind::Instrument, &[]),
            pick(5, TrackKind::Group, &[]),
            pick(9, TrackKind::Bus, &[]),
        ];
        let selection = SidechainSelection::None;
        assert_eq!(
            slot_source_rows(&picks, owner, SlotInput::Midi, &selection),
            [
                SidechainRow::None,
                SidechainRow::Routed(&picks[0]),
                SidechainRow::Separator,
                SidechainRow::NewLabel,
                SidechainRow::New(&picks[3]),
            ]
        );
    }

    #[test]
    fn a_new_sidechain_input_adds_a_silent_route_and_the_source_in_one_undo_step() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Wummsgeber");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let kick = app.add_track_with_name("Kick".into());
        let bass = app.add_track_with_name("Bass".into());
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.effects.snapshot()[0].clone();
        let (kick_id, bass_id) = (app.tracks[kick].id, app.tracks[bass].id);
        let target = RouteTarget::Track(bass_id);

        app.add_slot_route(crate::effects::SlotInput::Sidechain, &slot, target, kick_id);
        assert_eq!(slot.sidechain_source(), Some(kick_id));
        let edge = app.tracks[kick]
            .route_targets
            .iter()
            .find(|e| e.target == target)
            .expect("the route");
        assert_eq!(edge.gain, 0.0);
        assert_eq!(
            app.new_rope.map(|r| (r.source_id, r.target)),
            Some((kick_id, target))
        );

        app.undo();
        assert!(app.tracks[kick]
            .route_targets
            .iter()
            .all(|e| e.target != target));
        app.redo();
        assert_eq!(slot.sidechain_source(), Some(kick_id));
        assert!(app.tracks[kick]
            .route_targets
            .iter()
            .any(|e| e.target == target));

        // Bass already feeds nothing; make Kick downstream of Bass and a pick refused.
        app.tracks[bass].route_targets.push(RouteEdge {
            target: RouteTarget::Track(kick_id),
            gain: 100.0,
        });
        app.tracks[kick].route_targets.clear();
        slot.set_sidechain_source(None);
        app.add_slot_route(crate::effects::SlotInput::Sidechain, &slot, target, kick_id);
        assert_eq!(slot.sidechain_source(), None, "a loop is refused");
    }

    fn click_frames(ctx: &egui::Context, pos: egui::Pos2, mut frame: impl FnMut(&egui::Context)) {
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| frame(ctx));
        }
    }

    /// The whole editor window: a track's Wummsgeber shows the dropdown in
    /// its bar and picking Kick sets the slot's `sidechain_source`; the
    /// same plugin on Master lists the tracks routed to Master
    /// (a 0 % edge included), never one that is not.
    #[test]
    fn picking_a_source_in_the_editor_bar_sets_it_and_master_lists_tracks_routed_to_it() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Wummsgeber");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let kick = app.add_track_with_name("Kick".into());
        let bass = app.add_track_with_name("Bass".into());
        let hats = app.add_track_with_name("Hats".into());
        route(&mut app, kick, bass, 0.0);
        let handle = app.tracks[bass].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.effects.snapshot()[0].clone();
        assert!(slot.has_sidechain_port());
        slot.show_editor.store(true, Ordering::Relaxed);
        let picks = sidechain_picks(&app.tracks);
        let bass_id = app.tracks[bass].id;
        let kick_id = app.tracks[kick].id;
        let hats_id = app.tracks[hats].id;
        let mut placements = WindowPlacements::default();

        let ctx = crate::fonts::context();
        let mut draw = |ctx: &egui::Context, owner: RouteTarget| {
            ctx.data_mut(|d| {
                d.remove::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID));
                d.remove::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(SIDECHAIN_ENTRY_PROBE_ID));
            });
            let _ = draw_effect_editor_window(
                ctx,
                &slot,
                48_000,
                None,
                120.0,
                crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::COMMON),
                0.0,
                false,
                None,
                owner,
                effect_owner_accent(None, &ctx.style().visuals),
                &picks,
                &mut placements,
                &PluginFacts::default(),
                None,
                EffectWindowKeys::default(),
            );
        };
        let combo_rect = |ctx: &egui::Context| {
            ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID)))
        };
        let entries = |ctx: &egui::Context| {
            ctx.data(|d| {
                d.get_temp::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(
                    SIDECHAIN_ENTRY_PROBE_ID,
                ))
            })
            .unwrap_or_default()
        };

        let bass_t = RouteTarget::Track(bass_id);
        let _ = ctx.run(Default::default(), |ctx| draw(ctx, bass_t));
        let combo = combo_rect(&ctx).expect("the picker in the wrapper bar");
        click_frames(&ctx, combo.center(), |ctx| draw(ctx, bass_t));
        // A popup's first frame is an invisible sizing pass; read the
        // entries where the next one draws them.
        let _ = ctx.run(Default::default(), |ctx| draw(ctx, bass_t));
        let listed = entries(&ctx);
        let listed_ids: Vec<Option<u64>> = listed.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            listed_ids,
            vec![None, Some(kick_id), Some(hats_id)],
            "None, the routed Kick, then Hats under the new inputs"
        );
        let kick_entry = listed[1].1;
        click_frames(&ctx, kick_entry.center(), |ctx| draw(ctx, bass_t));
        assert_eq!(slot.sidechain_source(), Some(kick_id));
    }

    /// Master's own slots get the dropdown, listing exactly the tracks
    /// routed to Master (a 0 % sidechain edge included).
    #[test]
    fn master_slots_list_the_tracks_routed_to_master() {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let kick = app.add_track_with_name("Kick".into());
        let pad = app.add_track_with_name("Pad".into());
        let hats = app.add_track_with_name("Hats".into());
        // New tracks route to Master by default; set each edge by hand.
        for track in &mut app.tracks {
            track.route_targets.clear();
        }
        for (idx, gain) in [(kick, 0.0), (pad, 100.0)] {
            app.tracks[idx].route_targets.push(RouteEdge {
                target: RouteTarget::Master,
                gain,
            });
        }
        route(&mut app, hats, pad, 100.0);
        let picks = sidechain_picks(&app.tracks);
        let listed: Vec<u64> =
            slot_source_options(&picks, RouteTarget::Master, SlotInput::Sidechain)
                .iter()
                .map(|t| t.id)
                .collect();
        assert_eq!(listed, vec![app.tracks[kick].id, app.tracks[pad].id]);
    }
}

/// "plugin error (processing stopped)" while the plugin's `process`
/// reports `CLAP_PROCESS_ERROR` (a bundled plugin does so for good after a
/// panic; its audio is silenced).
fn draw_plugin_error(ui: &mut egui::Ui, readouts: &crate::plugin_readouts::PluginReadouts) {
    if readouts.process_failed() {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "plugin error (processing stopped)",
        );
    }
}

/// Test-only: draws `draw` once headlessly (a panel over probe controls,
/// whose knobs declare their tapers as they draw), then checks every
/// knob it drew against `panel_knob_formats` -- what automation uses
/// before the panel is first opened -- so the two can't drift apart.
#[cfg(test)]
pub(crate) fn assert_drawn_tapers_match_panel_formats(
    plugin_id: &str,
    is_instrument: bool,
    controls: &[effects::EffectControl],
    mut draw: impl FnMut(&mut egui::Ui),
) {
    let ctx = crate::fonts::context();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| draw(ui));
    });
    let formats = panel_knob_formats(Some(plugin_id), is_instrument, controls);
    let mut tapered = 0;
    for (control, format) in controls.iter().zip(formats) {
        let Some(drawn) = control.range.declared_taper() else {
            continue;
        };
        let declared = format.map_or(crate::taper::Taper::Linear, KnobFormat::taper);
        assert_eq!(
            declared, drawn,
            "{plugin_id} '{}': the panel draws a {drawn:?} knob, panel_knob_formats says {declared:?}",
            control.name()
        );
        if drawn != crate::taper::Taper::Linear {
            tapered += 1;
        }
    }
    assert!(
        tapered > 0,
        "{plugin_id}: the probe drew no tapered knob to check"
    );
}

#[cfg(test)]
mod knob_taper_tests {
    use super::*;
    use crate::taper::Taper;

    fn controls(names: &[&str]) -> Vec<effects::EffectControl> {
        names
            .iter()
            .map(|name| {
                effects::EffectControl::new(
                    name.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    1.0,
                    1000.0,
                    1.0,
                )
            })
            .collect()
    }

    fn seeded(plugin_id: Option<&str>, is_instrument: bool, names: &[&str]) -> Vec<Taper> {
        let controls = controls(names);
        seed_control_tapers(plugin_id, is_instrument, &controls);
        controls.iter().map(|c| c.range.taper()).collect()
    }

    #[test]
    fn bundled_frequency_knobs_seed_a_log_taper() {
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_COMPRESSOR_ID),
                false,
                &["Threshold", "Attack", "Release"]
            ),
            [Taper::Linear, Taper::Log, Taper::Log]
        );
        assert_eq!(
            seeded(Some(crate::BUNDLED_DELAY_ID), false, &["Low Cut", "Mix"]),
            [Taper::Log, Taper::Linear]
        );
        // The EQ by position: band 1's Type, Freq, Gain, Q.
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_PARAMETRIC_EQ_ID),
                false,
                &["a", "b", "c", "d"]
            ),
            [Taper::Linear, Taper::Log, Taper::Linear, Taper::Log]
        );
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_TRIADIC_SYNTH_ID),
                true,
                &["Filter Cutoff", "Filter Fade In Time", "Filter Resonance"]
            ),
            [Taper::Log, Taper::AdsrTime, Taper::Linear]
        );
    }

    /// Luthier's formats come from its pane layout, including another
    /// string's (a signed offset from the main row, so linear) and a
    /// sympathetic string's copy of a knob.
    #[test]
    fn luthier_knobs_take_their_layout_format() {
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_LUTHIER_ID),
                true,
                &["Damping", "String 2 damping", "Sym 3 damping", "Unknown"]
            ),
            [Taper::Log, Taper::Linear, Taper::Log, Taper::Linear]
        );
        // The Cabinet and Rattles panes (phase 4 unit 7), any rattle slot.
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_LUTHIER_ID),
                true,
                &[
                    "Size",
                    "Hole size",
                    "Rattle 4 weight",
                    "Rattle 1 tone",
                    "Strain"
                ]
            ),
            [
                Taper::Log,
                Taper::Log,
                Taper::Log,
                Taper::Log,
                Taper::Linear
            ]
        );
    }

    /// Any instrument with the full ADSR set gets the cluster's time
    /// curve (the generic panel draws it for a third-party plugin too);
    /// an effect with the same names, drawn as sliders, stays linear.
    #[test]
    fn the_adsr_cluster_tapers_its_time_knobs_on_any_instrument() {
        let want = [
            Taper::AdsrTime,
            Taper::Linear,
            Taper::AdsrTime,
            Taper::AdsrTime,
            Taper::Linear,
            Taper::Linear,
            Taper::AdsrTime,
            Taper::Linear,
        ];
        assert_eq!(
            seeded(None, true, &super::super::widgets::ADSR_PARAM_NAMES),
            [Taper::Linear; 8],
            "the generic panel draws no cluster, so a non-bundled synth gets no cluster tapers"
        );
        assert_eq!(
            seeded(
                Some(crate::BUNDLED_SAMPLER_ID),
                true,
                &super::super::widgets::ADSR_PARAM_NAMES
            ),
            want
        );
        assert_eq!(
            seeded(None, false, &super::super::widgets::ADSR_PARAM_NAMES),
            [Taper::Linear; 8]
        );
        // Not the whole set: the generic panel draws sliders.
        assert_eq!(
            seeded(None, true, &["Attack", "Release"]),
            [Taper::Linear; 2]
        );
    }

    /// Every bundled effect in the Filters & Effects pane: its knobs keep
    /// the tapers the plugin's panel declared at load.
    #[test]
    fn the_effect_chain_pane_draws_every_bundled_effect_in_its_panels_tapers() {
        let effects: Vec<_> = crate::clap_host::scan_plugins()
            .into_iter()
            .filter(|p| !p.is_instrument() && p.plugin_id.starts_with("com.slimphonic."))
            .collect();
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        for info in effects {
            app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
        }
        let tapers = || -> Vec<(String, Taper)> {
            handle
                .effects
                .snapshot()
                .iter()
                .flat_map(|slot| {
                    slot.controls
                        .iter()
                        .map(|c| {
                            (
                                format!("{}: {}", slot.display_name, c.name()),
                                c.range.taper(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let seeded = tapers();
        if !seeded.iter().any(|(_, taper)| *taper != Taper::Linear) {
            eprintln!("skipping: no bundled effect with a tapered knob loaded");
            return;
        }
        let _ = crate::fonts::context().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    &handle.effects,
                    &mut None,
                    egui::Color32::WHITE,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
            });
        });
        assert_eq!(tapers(), seeded);
    }

    /// The Filters & Effects pane draws every parameter of a slot as a
    /// small knob while the slot's editor window draws the plugin's panel.
    /// Both declare the knob's taper as they draw, so a pane knob in a
    /// format of its own flipped the Freq knob's taper twice a frame, and
    /// automation, which maps its percent through the taper every block,
    /// jumped between two values.
    #[test]
    fn the_effect_chain_pane_keeps_the_panels_tapers_under_automation() {
        let Some(info) = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
        else {
            eprintln!("skipping: parametric_eq.clap not found");
            return;
        };
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
        let slot = handle.effects.snapshot()[0].clone();
        let seeded: Vec<Taper> = slot.controls.iter().map(|c| c.range.taper()).collect();
        let freq = slot
            .controls
            .iter()
            .find(|c| c.has_name("Band 1 Freq"))
            .expect("Band 1 Freq")
            .clone();
        let at_20_percent = Taper::Log.value_at(0.2, freq.min(), freq.max());
        let automate = || {
            freq.apply_automated_percent(20.0);
            freq.value.get()
        };
        let editor = crate::fonts::context();
        let pane = crate::fonts::context();
        for frame in 0..3 {
            let _ = editor.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::super::parametric_eq_ui::draw_panel(
                        ui,
                        slot.id,
                        &slot.controls,
                        48_000,
                        None,
                    );
                });
            });
            assert_eq!(automate(), at_20_percent, "frame {frame}, after the editor");
            let _ = pane.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_effect_chain_ui(
                        ui,
                        &handle.effects,
                        &mut None,
                        egui::Color32::WHITE,
                        None,
                        egui::Rect::EVERYTHING,
                        None,
                        None,
                        false,
                        &[],
                        None,
                    );
                });
            });
            assert_eq!(automate(), at_20_percent, "frame {frame}, after the pane");
        }
        let drawn: Vec<Taper> = slot.controls.iter().map(|c| c.range.taper()).collect();
        assert_eq!(
            drawn, seeded,
            "no knob changed the taper the panel declared"
        );
    }

    /// A middle-drag over an overflowing effect row pans it and the offset
    /// stays put after release and across idle frames.
    #[test]
    fn a_middle_drag_pans_the_effect_row_and_it_stays() {
        let effects: Vec<_> = crate::clap_host::scan_plugins()
            .into_iter()
            .filter(|p| !p.is_instrument() && p.plugin_id.starts_with("com.slimphonic."))
            .take(8)
            .collect();
        assert!(effects.len() >= 6, "needs 6 bundled effects");
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        for info in effects {
            app.add_effect_to_chain(&handle.effects, &AnyPluginInfo::from_arc(Arc::new(info)));
        }
        let ctx = crate::fonts::context();
        let chain = &handle.effects;
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| -> f32 {
            time += 0.016;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                time: Some(time),
                ..Default::default()
            };
            let mut read = 0.0;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_effect_chain_ui(
                        ui,
                        chain,
                        &mut None,
                        egui::Color32::WHITE,
                        None,
                        egui::Rect::EVERYTHING,
                        None,
                        None,
                        false,
                        &[],
                        None,
                    );
                    let id = ui.make_persistent_id(egui::Id::new((
                        "effect_chain_scroll",
                        chain as *const effects::EffectChain as usize,
                    )));
                    read = egui::scroll_area::State::load(ctx, id)
                        .map(|s| s.offset.x)
                        .unwrap_or(0.0);
                });
            });
            read
        };
        let at = egui::pos2(300.0, 60.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![]);
        frame(vec![button(at, true)]);
        let mut last = 0.0;
        for step in 1..=6 {
            let pos = egui::pos2(at.x - 40.0 * step as f32, at.y);
            last = frame(vec![egui::Event::PointerMoved(pos)]);
            eprintln!("drag {step}: offset {last}");
        }
        assert!(last > 100.0, "the drag panned the row: {last}");
        let end = egui::pos2(at.x - 240.0, at.y);
        let released = frame(vec![button(end, false)]);
        eprintln!("released: {released}");
        assert!(
            released >= last - 1.0,
            "release kept the offset: {released} vs {last}"
        );
        for _ in 0..2 {
            let idle = frame(vec![]);
            eprintln!("idle: {idle}");
            assert!(
                idle >= last - 1.0,
                "idle frame kept the offset: {idle} vs {last}"
            );
        }
    }

    #[test]
    fn a_third_party_effect_stays_linear() {
        assert_eq!(
            seeded(Some("org.example.filter"), false, &["Cutoff"]),
            [Taper::Linear]
        );
    }
}

#[cfg(test)]
mod generic_control_row_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn value_text_keeps_at_most_five_decimals_and_fits_the_sample() {
        assert_eq!(value_number_text(120.0), "120");
        assert_eq!(value_number_text(4.986751234), "4.98675");
        assert_eq!(value_number_text(0.5), "0.5");
        assert_eq!(value_box_text("4.986751234 ms"), "4.98675 ms");
        assert_eq!(
            value_box_text("82 % ~4.5:1"),
            "82 % ~4.5:1",
            "the sample fits whole"
        );
        assert_eq!(
            value_box_text("1.2.3456789"),
            "1.2.34567",
            "each decimal run"
        );
        assert_eq!(value_box_text("Very long plugin text"), "Very long …");
    }

    /// A long value can't widen its row: every row's widget column and
    /// value box keep the same edges whatever the value reads.
    #[test]
    fn a_long_value_keeps_the_rows_lined_up() {
        let control = |name: &str, value: f32, max: f32| {
            effects::EffectControl::new(
                name.to_string(),
                Arc::new(crate::atomic_value::AtomicF32::new(value)),
                0.0,
                max,
                value,
            )
        };
        let controls = [
            control("Beats Per Minute", 120.0, 200.0),
            control("Chorus Delay 1", 4.986_751, 10.0),
            control("Ratio", 1_234.567_9, 100_000.0),
        ];
        let ctx = crate::fonts::context();
        let mut rects = Vec::new();
        let mut value_width = 0.0;
        for _ in 0..2 {
            rects.clear();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    value_width = generic_value_width(ui);
                    for c in &controls {
                        rects.push(generic_control_row(ui, c, None));
                    }
                });
            });
        }
        let first = rects[0];
        for r in &rects {
            assert!((r.widget.left() - first.widget.left()).abs() < 0.5, "{r:?}");
            assert!(
                (r.widget.right() - first.widget.right()).abs() < 0.5,
                "{r:?}"
            );
        }
        assert!(
            first.widget.width()
                <= GENERIC_SLIDER_WIDTH + ctx.style().spacing.item_spacing.x + value_width + 0.5,
            "the column holds the rail and one fixed box: {first:?}"
        );
    }

    /// Right-clicks a generic row; returns how often it reached the plugin's
    /// main thread (the value's text every frame, the param's menu on the
    /// right-click).
    fn right_click_row(with_menu: bool) -> usize {
        let control = effects::EffectControl::new(
            "Cutoff".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
            0.0,
            1.0,
            0.5,
        );
        let calls = Cell::new(0);
        let call_main = |_: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
            calls.set(calls.get() + 1);
        };
        let ctx = crate::fonts::context();
        let pos = egui::pos2(20.0, 10.0);
        for (frame, pressed) in [None, Some(true), Some(false), None, None]
            .into_iter()
            .enumerate()
        {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let plugin = PluginRow {
                        index: 3,
                        call_main: &call_main,
                        context_menu: with_menu,
                    };
                    generic_control_row(ui, &control, Some(plugin));
                });
            });
        }
        calls.get()
    }

    /// The `clap.context-menu` a generic effect row had, every generic row
    /// (a CLAP instrument's too) now gets through the one row widget.
    #[test]
    fn a_right_click_asks_the_plugin_for_the_param_menu() {
        assert!(right_click_row(true) > right_click_row(false));
    }

    /// A stepped VST3 param (normalized 0..1, `stepCount` 4) dragged across
    /// its slider reaches exactly its five values (the review's C3: a step
    /// of 1 reached only the ends).
    #[test]
    fn a_four_step_param_reaches_all_five_values() {
        let control = effects::EffectControl::new(
            "Mode".to_string(),
            Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
            0.0,
            1.0,
            0.0,
        )
        .with_meta(effects::ControlMeta {
            flags: effects::ControlFlags::from_vst3(vst3_abi::PARAM_CAN_AUTOMATE, 4),
            step_count: 4,
            ..Default::default()
        });
        let ctx = crate::fonts::context();
        let frame = |events: Vec<egui::Event>, n: usize| {
            let input = egui::RawInput {
                time: Some(n as f64 * 0.05),
                events,
                ..Default::default()
            };
            let mut rects = None;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rects = Some(generic_control_row(ui, &control, None));
                });
            });
            rects.unwrap()
        };
        let rail = frame(Vec::new(), 0).widget;
        let (left, right, y) = (
            rail.left(),
            rail.left() + GENERIC_SLIDER_WIDTH,
            rail.center().y,
        );
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let start = egui::pos2(left, y);
        frame(
            vec![egui::Event::PointerMoved(start), button(start, true)],
            1,
        );
        let mut seen = Vec::new();
        for i in 0..=40 {
            let pos = egui::pos2(left + (right - left) * i as f32 / 40.0, y);
            frame(vec![egui::Event::PointerMoved(pos)], 2 + i);
            let value = control.value.get();
            if !seen.contains(&value) {
                seen.push(value);
            }
        }
        assert_eq!(seen, [0.0, 0.25, 0.5, 0.75, 1.0]);
    }
}

#[cfg(test)]
mod undo_event_tests {
    use super::*;
    use crate::clap_host::PendingUndoEvent::*;

    fn undo_depth_after(events: Vec<crate::clap_host::PendingUndoEvent>) -> usize {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        apply_undo_events(&mut app, events);
        app.app_undo_stack.len()
    }

    #[test]
    fn a_begin_and_its_change_made_make_one_undo_entry() {
        assert_eq!(undo_depth_after(vec![BeginChange, ChangeMade]), 1);
        assert_eq!(
            undo_depth_after(vec![BeginChange, ChangeMade, BeginChange, ChangeMade]),
            2,
            "one per pair"
        );
    }

    #[test]
    fn a_change_made_without_a_begin_still_makes_one() {
        assert_eq!(undo_depth_after(vec![ChangeMade]), 1);
        assert_eq!(
            undo_depth_after(vec![BeginChange, ChangeMade, ChangeMade]),
            2
        );
    }

    #[test]
    fn a_cancelled_pair_leaves_no_entry() {
        assert_eq!(undo_depth_after(vec![BeginChange, CancelChange]), 0);
        assert_eq!(undo_depth_after(vec![CancelChange]), 0, "nothing to pop");
    }
}

/// The generic panel's rows against the test probe, which declares one
/// parameter per flag and an enum in `Probe/…` modules.
#[cfg(test)]
mod generic_control_list_tests {
    use super::*;
    use crate::clap_host::{instantiate, plugins_in_file, ClapEffect};
    use std::cell::RefCell;

    fn plugin(dir: &str, file: &str) -> crate::clap_host::ClapPluginInfo {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(dir)
            .join(file);
        plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("committed")
    }

    fn probe() -> (Box<dyn effects::Effect>, Vec<effects::EffectControl>) {
        instantiate(
            &plugin("slimphonic_test_probe", "test_probe.clap"),
            48_000,
            512,
        )
        .expect("loads")
    }

    fn draw(
        controls: &[effects::EffectControl],
        main: Option<&RefCell<&mut crate::clap_host::ClapMainThread>>,
        frames: usize,
    ) -> DrawnRows {
        let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
            f(&mut **main.unwrap().borrow_mut());
        };
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        for frame in 0..frames {
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawn = generic_control_list(
                        ui,
                        controls,
                        &|_| false,
                        main.map(|_| &call_main as MainThreadCall),
                        false,
                    );
                });
            });
        }
        drawn
    }

    #[test]
    fn each_flag_gets_its_widget_and_hidden_is_skipped_without_renumbering() {
        let (_effect, controls) = probe();
        let drawn = draw(&controls, None, 2);
        use RowKind::*;
        assert_eq!(
            drawn.rows,
            [
                (0, Slider),
                (2, ReadOnly),
                (3, Bypass),
                (4, Slider),
                (5, Stepped),
                (6, Stepped),
                (7, Stepped),
                (8, Stepped),
                (9, Stepped),
                (10, Stepped),
                (11, Stepped)
            ],
            "index 1 (Hidden) is absent, every other row keeps its index"
        );
        assert_eq!(controls.len(), 12);
        assert_eq!(&*controls[1].name(), "Hidden");
        assert_eq!(&*controls[6].name(), "Shape");
    }

    #[test]
    fn modules_become_headers_and_a_moduleless_plugin_stays_flat() {
        let (_effect, controls) = probe();
        let drawn = draw(&controls, None, 1);
        assert_eq!(
            drawn.headers,
            ["Probe/Flags", "Probe/Enum", "Probe/Control"]
        );
        let plain: Vec<_> = ["A", "B"]
            .iter()
            .map(|n| {
                effects::EffectControl::new(
                    n.to_string(),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.0)),
                    0.0,
                    1.0,
                    0.0,
                )
            })
            .collect();
        let drawn = draw(&plain, None, 1);
        assert!(drawn.headers.is_empty());
        assert_eq!(drawn.rows.len(), 2);
    }

    #[test]
    fn an_enum_shows_the_plugin_text_and_asks_once_per_value() {
        let (mut effect, controls) = probe();
        let main = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .main_thread_mut()
            .unwrap();
        controls[6].value.set(1.0);
        assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
        assert_eq!(main.param_text(6, 1.0).as_deref(), Some("Saw"));
        assert_eq!(main.text_queries, 1, "the second ask is a compare");
        assert_eq!(main.param_text(6, 2.0).as_deref(), Some("Square"));
        assert_eq!(main.text_queries, 2, "a new value is asked once");
        let cell = RefCell::new(main);
        draw(&controls, Some(&cell), 1);
        let after_one_frame = cell.borrow().text_queries;
        draw(&controls, Some(&cell), 4);
        assert_eq!(
            cell.borrow().text_queries,
            after_one_frame,
            "more frames over unchanged values ask the plugin nothing"
        );
    }

    #[test]
    fn the_parametric_eq_type_param_shows_its_names() {
        let (mut effect, controls) = instantiate(
            &plugin("slimphonic_parametric_eq", "parametric_eq.clap"),
            48_000,
            512,
        )
        .expect("loads");
        let index = controls
            .iter()
            .position(|c| c.has_name("Band 1 Type"))
            .expect("Band 1 Type");
        assert!(row_kind(controls[index].flags()) == RowKind::Stepped);
        let main = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .main_thread_mut()
            .unwrap();
        assert_eq!(main.param_text(index, 0.0).as_deref(), Some("Off"));
        assert_eq!(main.param_text(index, 5.0).as_deref(), Some("Peaking"));
    }
}

#[cfg(test)]
mod editor_retry_tests {
    use super::*;
    use crate::web_catalog::editor_marks::{self, EditorMarks};
    use crate::web_catalog::probe::Quarantine;

    fn frame(
        ctx: &egui::Context,
        plugin: &std::path::Path,
        events: Vec<egui::Event>,
    ) -> egui::Rect {
        let mut rect = egui::Rect::NOTHING;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    editor_retry_pill(ui, Some(plugin));
                    rect = ui.min_rect();
                });
            });
        });
        rect
    }

    #[test]
    fn retry_on_the_wrapper_bar_clears_the_marker() {
        crate::settings::with_temp_config_home(|| {
            let file = std::path::Path::new("/home/someone/.clap/Bad.clap");
            // An editor open that never returned.
            std::mem::forget(Quarantine::in_settings().unwrap().arm_editor(file).unwrap());
            editor_marks::install(EditorMarks::new(
                Quarantine::in_settings(),
                vec![file.to_path_buf()],
            ));
            let ctx = crate::fonts::context();
            let rect = frame(&ctx, file, vec![]);
            assert!(rect.width() > 10.0, "the Retry pill is drawn while held");

            let pos = egui::pos2(rect.right() - 4.0, rect.center().y);
            for pressed in [true, false] {
                frame(
                    &ctx,
                    file,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert!(!editor_marks::is_held(file));
            assert!(Quarantine::in_settings()
                .unwrap()
                .pending_editors()
                .is_empty());
            assert!(
                frame(&ctx, file, vec![]).width() < 1.0,
                "no pill once cleared"
            );
        });
    }
}

#[cfg(test)]
mod wrapper_bar_tests {
    use super::*;

    /// Every line segment one frame of the bar emits, as (from, to), with `extra` run
    /// after the strip and the undo/redo buttons (a control for the assertions).
    fn bar_segments(
        panel: impl Fn(&egui::Context) -> egui::TopBottomPanel,
        extra: impl Fn(&mut egui::Ui),
    ) -> Vec<(egui::Pos2, egui::Pos2)> {
        let ctx = crate::fonts::context();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            panel(ctx).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    wrapper_tab_strip(
                        ui,
                        Some("Slimphonic"),
                        crate::WrapperTab::Native,
                        egui::Color32::from_rgb(200, 60, 60),
                    );
                    ui.add_space(WRAPPER_BAR_GAP);
                    super::super::widgets::undo_redo_request(ui, true, true, false);
                    extra(ui);
                });
            });
        });
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                // egui still emits the panel's separator with a zero-width stroke.
                egui::Shape::LineSegment { points, stroke } if stroke.width > 0.0 => {
                    Some((points[0], points[1]))
                }
                _ => None,
            })
            .collect()
    }

    fn horizontal_below_the_strip(segs: &[(egui::Pos2, egui::Pos2)]) -> usize {
        // The strip's baseline is at 4 + TAB_STRIP_HEIGHT - 0.75; the bar ends 2 pt lower.
        let limit = WRAPPER_BAR_HEIGHT - 2.0;
        segs.iter()
            .filter(|(a, b)| a.y == b.y && a.y > limit - 1.0 && (b.x - a.x).abs() > 50.0)
            .count()
    }

    #[test]
    fn no_line_under_the_tabs_and_no_separator_beside_them() {
        let segs = bar_segments(|ctx| wrapper_bar_panel(ctx, "bar"), |_| {});
        assert!(!segs.is_empty(), "the baseline should be there");
        assert_eq!(horizontal_below_the_strip(&segs), 0, "{segs:?}");
        assert!(
            segs.iter().all(|(a, b)| a.x != b.x),
            "a vertical separator: {segs:?}"
        );
    }

    #[test]
    fn the_checks_can_fail() {
        let segs = bar_segments(
            |ctx| wrapper_bar_panel(ctx, "bar").show_separator_line(true),
            |ui| {
                ui.separator();
            },
        );
        assert!(horizontal_below_the_strip(&segs) > 0, "{segs:?}");
        assert!(segs.iter().any(|(a, b)| a.x == b.x), "{segs:?}");
    }

    #[test]
    fn narrow_bar_fits_claim_dropdown() {
        use crate::midi::routing::MidiClaim;
        let ctx = crate::fonts::context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
        // Where the dropdown ends and where undo starts, for a claim list.
        let layout = |claims: &[MidiClaim]| {
            let mut ends = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            wrapper_tab_strip(
                                ui,
                                Some("Slimphonic"),
                                crate::WrapperTab::Native,
                                egui::Color32::from_rgb(200, 60, 60),
                            );
                            ui.add_space(WRAPPER_BAR_GAP);
                            draw_claim_picker(ui, 1, claims, &[], BarLayer::Plain);
                            let combo_end = ui.cursor().left();
                            ui.add_space(WRAPPER_BAR_GAP);
                            let undo =
                                super::super::widgets::undo_redo_request(ui, true, true, false);
                            ends = Some((combo_end, undo.is_none(), ui.min_rect().right()));
                        });
                    });
                },
            );
            ends.unwrap()
        };
        let long = vec![
            MidiClaim {
                device: crate::midi::DeviceId::new("A very long controller name:Port 1"),
            },
            MidiClaim {
                device: crate::midi::DeviceId::new("Pad"),
            },
        ];
        let (empty_end, _, empty_right) = layout(&[]);
        let (long_end, _, long_right) = layout(&long);
        assert_eq!(empty_end, long_end, "the summary truncates, never widens");
        assert_eq!(empty_right, long_right);
        assert!(long_right <= screen.right(), "ends at {long_right}");
        assert_eq!(claim_entries(&[], &long).len(), 2, "one row per device");
    }

    #[test]
    fn the_bar_is_two_points_taller_than_before() {
        assert_eq!(WRAPPER_BAR_HEIGHT, TAB_STRIP_HEIGHT + 6.0);
    }

    /// Filled rects with their fill, and horizontal lines as (left, right, y).
    type BarShapes = (Vec<(egui::Rect, egui::Color32)>, Vec<(f32, f32, f32)>);

    /// One frame of the bar in a 500 pt wide window: what the strip reports, the window,
    /// and every filled rect and horizontal line it emitted.
    fn bar_frame() -> (WrapperStrip, egui::Rect, BarShapes) {
        let ctx = crate::fonts::context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
        let mut strip = None;
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        strip = Some(wrapper_tab_strip(
                            ui,
                            Some("Slimphonic"),
                            crate::WrapperTab::Native,
                            egui::Color32::from_rgb(200, 60, 60),
                        ));
                        ui.add_space(WRAPPER_BAR_GAP);
                        super::super::widgets::undo_redo_request(ui, true, true, false);
                    });
                });
            },
        );
        let mut fills = Vec::new();
        let mut lines = Vec::new();
        for shape in &out.shapes {
            match &shape.shape {
                egui::Shape::Rect(r) => fills.push((r.rect, r.fill)),
                egui::Shape::LineSegment { points, stroke }
                    if stroke.width > 0.0 && points[0].y == points[1].y =>
                {
                    lines.push((
                        points[0].x.min(points[1].x),
                        points[0].x.max(points[1].x),
                        points[0].y,
                    ));
                }
                _ => {}
            }
        }
        (strip.unwrap(), screen, (fills, lines))
    }

    #[test]
    fn the_line_under_the_tabs_spans_the_whole_window() {
        let (strip, screen, (_, lines)) = bar_frame();
        let (span, y) = strip.baseline;
        assert_eq!(span, screen.x_range(), "edge to edge");
        let on_baseline: Vec<_> = lines.iter().filter(|l| l.2 == y).collect();
        let left = on_baseline.iter().map(|l| l.0).fold(f32::MAX, f32::min);
        let right = on_baseline.iter().map(|l| l.1).fold(f32::MIN, f32::max);
        assert_eq!(
            (left, right),
            (screen.left(), screen.right()),
            "{on_baseline:?}"
        );
    }

    #[test]
    fn the_grey_fill_runs_from_the_top_of_the_window_to_the_line() {
        let (strip, screen, (fills, _)) = bar_frame();
        let grey = theme::wrapper_bar_fill();
        let fill = fills
            .iter()
            .find(|(_, c)| *c == grey)
            .expect("the bar's fill")
            .0;
        assert_eq!(fill, strip.fill);
        assert_eq!(fill.top(), screen.top(), "from the window's top edge");
        assert_eq!(fill.x_range(), screen.x_range(), "edge to edge");
        let (_, y) = strip.baseline;
        assert_eq!(
            fill.bottom(),
            y - TAB_STROKE_WIDTH / 2.0,
            "down to the line's top"
        );
        assert_eq!(grey, theme::palette().pane_fill, "the panes' grey");
        // Painted behind the tabs and buttons: the first shape the bar emits after its
        // panel frame.
        let first_fill = fills.iter().position(|(_, c)| *c == grey).unwrap();
        assert!(first_fill <= 1, "{fills:?}");
    }
}

#[cfg(test)]
mod header_knob_tests {
    use super::*;
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    fn controls(names: &[&str]) -> Vec<effects::EffectControl> {
        probe_controls_from(names.iter().map(|n| (*n, 0.0, 100.0, 50.0)))
    }

    #[test]
    fn mix_beats_output_and_case_does_not_matter() {
        assert_eq!(
            header_knob_index(&controls(&["Drive", "Output", "Mix"])),
            Some(2)
        );
        assert_eq!(header_knob_index(&controls(&["Drive", "output"])), Some(1));
        assert_eq!(header_knob_index(&controls(&["mIX", "Output"])), Some(0));
    }

    #[test]
    fn a_name_ending_in_mix_and_dry_wet_qualify_but_output_gain_does_not() {
        // Surge XT Effects: "Output Mix" is its wet control.
        assert_eq!(
            header_knob_index(&controls(&["Drive", "Output Gain", "Output Mix"])),
            Some(2)
        );
        assert_eq!(
            header_knob_index(&controls(&["Output Mix", "Mix"])),
            Some(1),
            "a plain Mix beats Output Mix"
        );
        assert_eq!(
            header_knob_index(&controls(&["Drive", "Output Gain", "Dry/Wet"])),
            Some(2)
        );
        assert_eq!(
            header_knob_index(&controls(&["Dry/Wet", "Output"])),
            Some(0),
            "Dry/Wet beats Output"
        );
        assert_eq!(
            header_knob_index(&controls(&["Drive", "Output Gain"])),
            None
        );
        assert_eq!(
            header_knob_index(&controls(&["Remix"])),
            None,
            "no space before Mix"
        );
        assert_eq!(header_knob_index(&[]), None);
    }

    #[test]
    fn a_read_only_or_hidden_control_is_ignored() {
        let list = controls(&["Mix", "Output", "Mix"]);
        let flagged = |clap_flags| effects::ControlMeta {
            module: Arc::from(""),
            flags: effects::ControlFlags::from_clap(clap_flags),
            step_count: 0,
        };
        list[0].set_meta(flagged(clap_abi::CLAP_PARAM_IS_READONLY));
        assert_eq!(header_knob_index(&list), Some(2), "the next Mix");
        list[2].set_meta(flagged(clap_abi::CLAP_PARAM_IS_HIDDEN));
        assert_eq!(header_knob_index(&list), Some(1), "falls back to Output");
    }

    /// One header row as the pane draws it, `width` wide: the right-aligned controls, the
    /// row's height and the container's right edge.
    fn header(slot: &effects::EffectSlot, width: f32) -> (HeaderRects, f32, f32) {
        let ctx = crate::fonts::context();
        let mut out = None;
        for frame in 0..2 {
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(width);
                    let right = ui.max_rect().right();
                    let row = ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            draw_header_controls(ui, slot, None)
                        })
                        .inner
                    });
                    out = Some((row.inner, row.response.rect.height(), right));
                });
            });
        }
        out.unwrap()
    }

    fn assert_knob_at_the_right_edge(names: &[&str]) {
        let with = probe_effect_slot("Fx", controls(names));
        let (rects, height, right) = header(&with, 150.0);
        let knob = rects.knob.expect("promoted");
        assert!((knob.right() - right).abs() <= 1.0, "{knob:?} vs {right}");
        assert!(
            rects.bypass.right() <= knob.left(),
            "{:?} {knob:?}",
            rects.bypass
        );
        assert!(knob.left() - rects.bypass.right() <= 8.0, "directly left");
        assert_eq!(knob.height(), KnobSize::S.px());
        let without = probe_effect_slot("Fx", controls(&["Drive"]));
        let (plain, plain_height, _) = header(&without, 150.0);
        assert!(plain.knob.is_none());
        assert_eq!(height, plain_height, "the header's height is unchanged");
        assert!(
            (plain.bypass.right() - right).abs() <= 1.0,
            "bypass alone sits flush right"
        );
    }

    #[test]
    fn mix_sits_at_the_right_edge_with_bypass_left_of_it() {
        assert_knob_at_the_right_edge(&["Drive", "Mix"]);
    }

    #[test]
    fn output_alone_is_promoted_too() {
        assert_knob_at_the_right_edge(&["Drive", "Output"]);
    }

    #[test]
    fn the_generic_list_drops_the_promoted_control() {
        let list = controls(&["Drive", "Mix", "Output"]);
        let promoted = header_knob_index(&list);
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                drawn = generic_control_list(ui, &list, &|i| promoted == Some(i), None, false);
            });
        });
        let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, [0, 2], "Mix is in the header, Output stays");
    }

    #[test]
    fn a_bundled_panel_still_finds_the_promoted_control_by_name() {
        // Compressor, Delay, Reverb, Saturation and Wummsgeber draw their own Mix through
        // `find_control`; the header takes no control away from them.
        let slot = probe_effect_slot("Compressor", controls(&["Mix"]));
        assert_eq!(header_knob_index(&slot.controls), Some(0));
        assert!(effects::find_control(&slot.controls, "Mix").is_some());
    }
}

/// The one generic panel: parameter order, no name-matched widgets.
#[cfg(test)]
mod generic_panel_tests {
    use super::*;
    use crate::ui::panel_probe::probe_controls_from;

    /// The texts of one frame of the panel and what it drew.
    fn draw(
        controls: &[effects::EffectControl],
        header_knob: Option<usize>,
        track: Option<&crate::audio::TrackHandle>,
    ) -> (DrawnRows, Vec<String>) {
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        let mut held = false;
        let facts = PluginFacts::default();
        let mut texts = Vec::new();
        for frame in 0..2 {
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    drawn = draw_generic_panel(
                        ui,
                        controls,
                        header_knob,
                        &facts,
                        track.map(|t| (t, &mut held)),
                        true,
                        None,
                        false,
                    );
                });
            });
            texts = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect();
        }
        (drawn, texts)
    }

    fn triadic_names() -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for n in 1..=3 {
            names.push(format!("Osc {n} Waveform"));
            names.push(format!("Osc {n} Level"));
        }
        names.extend(
            super::super::widgets::ADSR_PARAM_NAMES
                .iter()
                .map(|n| n.to_string()),
        );
        names.push("Filter Cutoff".to_string());
        names
    }

    fn named(names: &[String]) -> Vec<effects::EffectControl> {
        probe_controls_from(names.iter().map(|n| (n.clone(), 0.0, 1.0, 0.5)))
    }

    /// The real Triadic Synth's parameters sit under module headers, in the
    /// order the table first names them.
    #[test]
    fn the_triadic_synth_s_generic_tab_groups_its_parameters_under_modules() {
        let mut app = crate::SlimphonicApp::new(crate::fonts::context(), None, None);
        let idx = app.add_track(crate::InstrumentKind::TriadicSynth);
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected a Clap slot");
        };
        assert!(handle.controls.iter().all(|c| !c.meta().module.is_empty()));
        let (drawn, _) = draw(&handle.controls, None, None);
        assert_eq!(
            drawn.headers,
            [
                "Osc 1",
                "Osc 2",
                "Osc 3",
                "Amp envelope",
                "Mix",
                "Filter",
                "LFO",
                "Voice",
                "Output"
            ]
        );
    }

    #[test]
    fn the_triadic_synth_lists_exactly_its_parameters_in_order() {
        let names = triadic_names();
        let controls = named(&names);
        let (drawn, texts) = draw(&controls, None, None);
        let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, (0..names.len()).collect::<Vec<_>>());
        let labels: Vec<&String> = texts.iter().filter(|t| names.contains(t)).collect();
        assert_eq!(
            labels,
            names.iter().collect::<Vec<_>>(),
            "row labels, in order"
        );
        for cluster_word in ["Osc 1", "Osc 2", "Osc 3", "Sample:"] {
            assert!(
                !texts.iter().any(|t| t == cluster_word),
                "cluster widget {cluster_word:?} drawn: {texts:?}"
            );
        }
    }

    #[test]
    fn a_vst3_shaped_control_set_gets_plain_rows() {
        let controls = named(&["Gain".to_string(), "Program".to_string()]);
        controls[0].set_meta(effects::ControlMeta {
            module: Arc::from(""),
            flags: effects::ControlFlags::from_vst3(1, 0),
            step_count: 0,
        });
        controls[1].set_meta(effects::ControlMeta {
            module: Arc::from(""),
            flags: effects::ControlFlags::from_vst3(1 | 16, 0),
            step_count: 0,
        });
        let (drawn, _) = draw(&controls, None, None);
        assert_eq!(drawn.rows, [(0, RowKind::Slider)], "hidden skipped");
        assert!(drawn.headers.is_empty());
    }

    #[test]
    fn an_effect_with_modules_groups_them_and_skips_the_header_knob() {
        let controls = named(&["Mix".to_string(), "Drive".to_string(), "Tone".to_string()]);
        let module = |m: &str| effects::ControlMeta {
            module: Arc::from(m),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        };
        controls[1].set_meta(module("Stage"));
        controls[2].set_meta(module("Stage"));
        let promoted = header_knob_index(&controls);
        assert_eq!(promoted, Some(0));
        let (drawn, _) = draw(&controls, promoted, None);
        assert_eq!(drawn.headers, ["Stage"]);
        let indices: Vec<usize> = drawn.rows.iter().map(|(i, _)| *i).collect();
        assert_eq!(indices, [1, 2]);
    }

    /// Live regression: `horizontal_centered` took the whole panel for the Test Note row,
    /// so the parameter rows were never drawn.
    #[test]
    fn the_parameter_rows_are_drawn_below_the_test_note_row() {
        let controls = named(&["Alpha".to_string(), "Beta".to_string()]);
        let track = crate::audio::TrackHandle::new(1);
        let facts = PluginFacts::default();
        let ctx = crate::fonts::context();
        let mut held = false;
        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        for frame in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460.0, 400.0),
                )),
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_generic_panel(
                        ui,
                        &controls,
                        None,
                        &facts,
                        Some((&track, &mut held)),
                        true,
                        None,
                        false,
                    );
                });
            });
            texts = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
        }
        let find = |name: &str| {
            texts
                .iter()
                .find(|(t, _)| t.starts_with(name))
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("{name} not drawn: {texts:?}"))
        };
        let button = find("Test Note");
        let alpha = find("Alpha");
        let beta = find("Beta");
        assert!(
            button.top() < 40.0,
            "the Test Note row sits at the top: {button:?}"
        );
        assert!(alpha.top() > button.bottom(), "{alpha:?} under {button:?}");
        assert!(beta.top() > alpha.bottom(), "{beta:?} under {alpha:?}");
    }

    #[test]
    fn the_generic_head_runs_facts_then_reload_and_test_note_then_the_sleep_checkbox_then_the_list()
    {
        let controls = named(&["Alpha".to_string()]);
        let track = crate::audio::TrackHandle::new(1);
        let facts = PluginFacts {
            format: "CLAP",
            version: Some("1.3.4".into()),
            licence: Some("GPL-3.0".into()),
            ..PluginFacts::default()
        }
        .with_latency(512, 48_000);
        let ctx = crate::fonts::context();
        let mut held = false;
        let mut rects: Vec<(String, egui::Rect)> = Vec::new();
        for frame in 0..2 {
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_generic_panel(
                        ui,
                        &controls,
                        None,
                        &facts,
                        Some((&track, &mut held)),
                        true,
                        None,
                        false,
                    );
                });
            });
            rects = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
        }
        let find = |needle: &str| {
            rects
                .iter()
                .find(|(t, _)| t.contains(needle))
                .unwrap_or_else(|| panic!("{needle} not drawn: {rects:?}"))
                .1
        };
        let line = find("CLAP · 1.3.4 · GPL-3.0, latency 10.7 ms");
        let reload = find("Reload plugin");
        let test_note = find("Test Note");
        let sleep = find("May be put to sleep when silent");
        let alpha = find("Alpha");
        assert!(reload.top() >= line.bottom(), "{line:?} above {reload:?}");
        assert!(
            test_note.left() > reload.right(),
            "{reload:?} {test_note:?}"
        );
        assert!(
            (reload.center().y - test_note.center().y).abs() <= 2.0,
            "{reload:?} {test_note:?}"
        );
        assert!(sleep.top() >= reload.bottom(), "{reload:?} above {sleep:?}");
        assert!(alpha.top() >= sleep.bottom(), "{sleep:?} above {alpha:?}");
    }

    #[test]
    fn an_effects_generic_head_has_reload_and_the_checkbox_but_no_test_note() {
        let controls = named(&["Alpha".to_string()]);
        let (_, texts) = draw(&controls, None, None);
        for wanted in ["Reload plugin", "May be put to sleep when silent"] {
            assert!(texts.iter().any(|t| t == wanted), "{wanted}: {texts:?}");
        }
        assert!(!texts.iter().any(|t| t.contains("Test Note")), "{texts:?}");
    }

    #[test]
    fn the_list_scrollbar_stays_at_the_panels_right_edge_with_every_module_collapsed() {
        // More than `MODULES_OPEN_UP_TO` visible controls start with every module closed.
        let names: Vec<String> = (0..MODULES_OPEN_UP_TO + 5)
            .map(|i| format!("P{i}"))
            .collect();
        let controls = named(&names);
        for control in &controls {
            control.set_meta(effects::ControlMeta {
                module: Arc::from("Stage"),
                flags: effects::ControlFlags::DEFAULT,
                step_count: 0,
            });
        }
        let ctx = crate::fonts::context();
        let facts = PluginFacts::default();
        let mut bar = egui::Rect::NOTHING;
        let mut list = egui::Rect::NOTHING;
        for frame in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460.0, 400.0),
                )),
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    bar = ui.max_rect();
                    list = draw_generic_panel(ui, &controls, None, &facts, None, true, None, false)
                        .list
                        .unwrap();
                });
            });
        }
        let (_, texts) = draw(&controls, None, None);
        assert!(!texts.iter().any(|t| t == "P0"), "collapsed: {texts:?}");
        assert!(
            (list.right() - bar.right()).abs() <= 0.5,
            "the list spans the panel: {list:?} in {bar:?}"
        );
    }

    #[test]
    fn the_test_note_button_is_for_instruments_only() {
        let controls = named(&["A".to_string()]);
        let track = crate::audio::TrackHandle::new(1);
        let (_, with) = draw(&controls, None, Some(&track));
        assert!(with.iter().any(|t| t.contains("Test Note")), "{with:?}");
        let (_, without) = draw(&controls, None, None);
        assert!(
            !without.iter().any(|t| t.contains("Test Note")),
            "{without:?}"
        );
    }
}

/// Bram's 2026-10-10 wrapper requests: one tab rule for both wrappers, no Bypass in the effect
/// wrapper, a radio for the slot's Bypass, and a plain, right-aligned Generic list.
#[cfg(test)]
mod wrapper_consistency_tests {
    use super::*;
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    fn texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn bypass_toggles_drawn() -> usize {
        BYPASS_TOGGLES_DRAWN.with(|n| n.get())
    }

    #[test]
    fn the_first_tab_is_native_for_a_gui_and_slimphonic_for_our_own_panel() {
        assert_eq!(wrapper_first_tab(true, false), Some("Native"));
        assert_eq!(wrapper_first_tab(false, true), Some("Slimphonic"));
        assert_eq!(wrapper_first_tab(true, true), Some("Native"));
        assert_eq!(wrapper_first_tab(false, false), None, "Generic alone");
        assert_eq!(
            default_wrapper_tab(Some("Slimphonic")),
            crate::WrapperTab::Native
        );
        assert_eq!(default_wrapper_tab(None), crate::WrapperTab::Generic);
    }

    /// A bundled effect on a track with its editor open, drawn like the app does.
    fn bundled_effect_slot() -> Arc<effects::EffectSlot> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/slimphonic_wummsgeber/wummsgeber.clap");
        let info = crate::clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Wummsgeber");
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        let track = app.add_track_with_name("Bass".into());
        let handle = app.tracks[track].track.clone();
        app.add_effect_to_chain(
            &handle.effects,
            &crate::AnyPluginInfo::from_arc(Arc::new(info)),
        );
        let slot = handle.effects.snapshot()[0].clone();
        assert!(slot.source.bundled_kind().is_some());
        slot.show_editor.store(true, Ordering::Relaxed);
        slot
    }

    fn editor_frame(slot: &Arc<effects::EffectSlot>, facts: &PluginFacts) -> Vec<String> {
        let ctx = crate::fonts::context();
        let mut placements = WindowPlacements::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(Default::default(), |ctx| {
                let _ = draw_effect_editor_window(
                    ctx,
                    slot,
                    48_000,
                    None,
                    120.0,
                    crate::span_edit::SnapGrid::new(
                        4,
                        crate::time_signature::TimeSignature::COMMON,
                    ),
                    0.0,
                    false,
                    None,
                    crate::RouteTarget::Master,
                    effect_owner_accent(None, &ctx.style().visuals),
                    &[],
                    &mut placements,
                    facts,
                    None,
                    EffectWindowKeys::default(),
                );
            }));
        }
        texts(&out.unwrap()).into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn a_bundled_effect_gets_slimphonic_and_generic_tabs_and_no_bypass() {
        let slot = bundled_effect_slot();
        let facts = PluginFacts {
            format: "CLAP",
            version: Some("9.9".into()),
            ..PluginFacts::default()
        };
        let before = bypass_toggles_drawn();
        let shown = editor_frame(&slot, &facts);
        assert!(shown.iter().any(|t| t == "Slimphonic"), "{shown:?}");
        assert!(shown.iter().any(|t| t == "Generic"), "{shown:?}");
        assert!(!shown.iter().any(|t| t == "Native"), "{shown:?}");
        assert!(
            !shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
            "our own panel first: {shown:?}"
        );
        assert_eq!(
            bypass_toggles_drawn(),
            before,
            "no Bypass in the effect wrapper"
        );

        // The Generic tab is the plain list, facts line first; still no Bypass of the slot's.
        *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
        let bypass_params = slot
            .controls
            .iter()
            .filter(|c| row_kind(c.flags()) == RowKind::Bypass && !c.flags().hidden())
            .count();
        let before = bypass_toggles_drawn();
        let shown = editor_frame(&slot, &facts);
        assert!(
            shown.iter().any(|t| t.starts_with("CLAP · 9.9")),
            "{shown:?}"
        );
        assert_eq!(
            bypass_toggles_drawn() - before,
            2 * bypass_params,
            "two frames"
        );
    }

    /// One header row of the Filters & Effects pane over a few frames, clicking at `click`
    /// (press and release on frames of their own); returns the bypass radio's rect.
    fn header_frames(slot: &effects::EffectSlot, click: Option<egui::Pos2>) -> egui::Rect {
        let ctx = crate::fonts::context();
        let mut bypass = egui::Rect::NOTHING;
        let presses: Vec<Option<bool>> = match click {
            Some(_) => vec![None, Some(true), Some(false), None],
            None => vec![None, None],
        };
        for (frame, pressed) in presses.into_iter().enumerate() {
            let mut events = Vec::new();
            if let (Some(pos), Some(pressed)) = (click, pressed) {
                events.push(egui::Event::PointerMoved(pos));
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(150.0);
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            bypass = draw_header_controls(ui, slot, None).bypass;
                        });
                    });
                });
            });
        }
        bypass
    }

    #[test]
    fn the_slot_headers_radio_toggles_bypass() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Drive", 0.0, 1.0, 0.5)]));
        let before = bypass_toggles_drawn();
        let rect = header_frames(&slot, None);
        assert!(
            bypass_toggles_drawn() > before,
            "the pane's header draws the radio"
        );
        assert!(!slot.is_bypassed());
        header_frames(&slot, Some(rect.center()));
        assert!(slot.is_bypassed(), "a click bypasses");
        header_frames(&slot, Some(rect.center()));
        assert!(!slot.is_bypassed(), "a second click enables");
    }

    struct GenericFrame {
        drawn: DrawnRows,
        panel: egui::Rect,
        texts: Vec<(String, egui::Rect)>,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    const ACCENT: egui::Color32 = egui::Color32::from_rgb(200, 60, 60);

    /// The Generic tab of an instrument in a 460 pt window, inside the plugin visuals.
    fn generic_frame(controls: &[effects::EffectControl]) -> GenericFrame {
        let track = crate::audio::TrackHandle::new(1);
        let facts = PluginFacts {
            format: "CLAP",
            version: Some("1.0".into()),
            ..PluginFacts::default()
        };
        let ctx = crate::fonts::context();
        let mut held = false;
        let mut drawn = DrawnRows::default();
        let mut panel = egui::Rect::NOTHING;
        let mut out = None;
        for frame in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(460.0, 400.0),
                )),
                time: Some(frame as f64 * 0.05),
                ..Default::default()
            };
            out = Some(ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.scope(|ui| {
                        *ui.visuals_mut() = theme::plugin_visuals(ACCENT);
                        panel = ui.max_rect();
                        drawn = draw_generic_panel(
                            ui,
                            controls,
                            None,
                            &facts,
                            Some((&track, &mut held)),
                            true,
                            None,
                            false,
                        );
                    });
                });
            }));
        }
        let out = out.unwrap();
        GenericFrame {
            drawn,
            panel,
            texts: texts(&out),
            shapes: out.shapes,
        }
    }

    fn named(names: &[&str]) -> Vec<effects::EffectControl> {
        probe_controls_from(names.iter().map(|n| (*n, 0.0, 1.0, 0.5)))
    }

    #[test]
    fn a_separator_sits_between_the_facts_line_and_the_parameters() {
        let frame = generic_frame(&named(&["Alpha", "Beta"]));
        let facts = frame
            .texts
            .iter()
            .find(|(t, _)| t.starts_with("CLAP · 1.0"))
            .expect("facts line")
            .1;
        let first_row = frame.drawn.rects[0].name;
        let between = |y: f32| y > facts.bottom() && y < first_row.top();
        let separators: Vec<_> = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.width > 0.0 && points[0].y == points[1].y && between(points[0].y) =>
                {
                    Some((points[0].x, points[1].x))
                }
                _ => None,
            })
            .collect();
        assert_eq!(separators.len(), 1, "{separators:?}");
        let (a, b) = separators[0];
        assert!(
            (b - a).abs() >= frame.panel.width() - 1.0,
            "spans the panel: {separators:?} {:?}",
            frame.panel
        );
    }

    #[test]
    fn names_sit_left_and_the_sliders_line_up_at_the_right_edge() {
        let controls = named(&["A", "A much longer parameter name", "Mid name"]);
        let frame = generic_frame(&controls);
        let rects = &frame.drawn.rects;
        assert_eq!(rects.len(), 3);
        let right = frame.panel.right();
        for r in rects {
            assert!(
                (r.name.left() - frame.panel.left()).abs() <= 0.5,
                "name left-aligned: {r:?}"
            );
            assert!(
                (r.column.right() - right).abs() <= 0.5,
                "column flush right: {r:?} vs {right}"
            );
            assert!(r.name.right() <= r.column.left(), "{r:?}");
        }
        let lefts: Vec<f32> = rects.iter().map(|r| r.widget.left()).collect();
        let rights: Vec<f32> = rects.iter().map(|r| r.widget.right()).collect();
        assert!(
            lefts.iter().all(|&x| (x - lefts[0]).abs() <= 0.5),
            "{lefts:?}"
        );
        assert!(
            rights.iter().all(|&x| (x - rights[0]).abs() <= 0.5),
            "{rights:?}"
        );
        assert!((rights[0] - right).abs() <= 1.0, "{rights:?} vs {right}");
    }

    #[test]
    fn a_module_rows_slider_lines_up_with_the_flat_rows() {
        let controls = named(&["Flat", "In module"]);
        controls[1].set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        });
        let frame = generic_frame(&controls);
        let [flat, module] = [frame.drawn.rects[0], frame.drawn.rects[1]];
        assert!(
            module.name.left() > flat.name.left(),
            "indented under its header"
        );
        assert!((module.widget.left() - flat.widget.left()).abs() <= 0.5);
        assert!((module.widget.right() - flat.widget.right()).abs() <= 0.5);
    }

    /// Every text drawn (facts line, Test Note, module header, names, values) in the plain
    /// light grey; the slider handles keep the accent.
    #[test]
    fn every_text_is_plain_grey_and_only_the_handles_keep_the_accent() {
        let controls = named(&["Flat", "In module"]);
        controls[1].set_meta(effects::ControlMeta {
            module: Arc::from("Stage"),
            flags: effects::ControlFlags::DEFAULT,
            step_count: 0,
        });
        let frame = generic_frame(&controls);
        let grey = theme::plain_text_color();
        let mut seen = Vec::new();
        for shape in &frame.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                for section in &t.galley.job.sections {
                    let color = t.override_text_color.unwrap_or(
                        if section.format.color == egui::Color32::PLACEHOLDER {
                            t.fallback_color
                        } else {
                            section.format.color
                        },
                    );
                    assert_eq!(color, grey, "{:?} is {color:?}", t.galley.text());
                }
                seen.push(t.galley.text().to_string());
            }
        }
        for wanted in [
            "CLAP · 1.0",
            "Test Note (hold)",
            "Stage",
            "Flat",
            "In module",
            "0.5",
        ] {
            assert!(
                seen.iter().any(|t| t.starts_with(wanted)),
                "{wanted:?} not drawn: {seen:?}"
            );
        }
        let accent_handles = frame
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.stroke.color == ACCENT))
            .count();
        assert_eq!(accent_handles, 2, "one accent handle per slider");
    }
}

#[cfg(test)]
mod many_params_tests {
    use super::*;

    /// A plugin with thousands of parameters (Fire has 4634) lays out only the rows in
    /// view: drawing all of them cost ~12 ms a frame in release.
    #[test]
    fn the_generic_list_draws_only_the_rows_in_view() {
        let controls: Vec<effects::EffectControl> = (0..3000)
            .map(|i| {
                effects::EffectControl::new(
                    format!("Param {i}"),
                    Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                    0.0,
                    1.0,
                    0.5,
                )
            })
            .collect();
        let facts = PluginFacts::default();
        let ctx = crate::fonts::context();
        let mut drawn = DrawnRows::default();
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        drawn = draw_generic_panel(
                            ui, &controls, None, &facts, None, true, None, false,
                        );
                    });
                },
            );
        }
        assert!(
            !drawn.rows.is_empty() && drawn.rows[0].0 == 0,
            "the top rows are drawn"
        );
        assert!(drawn.rows.len() < 60, "{} rows laid out", drawn.rows.len());
    }
}

#[cfg(test)]
mod mini_curve_slot_tests {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};
    use crate::ui::widgets::{MINI_CURVE_STRIP_HEIGHT, SEPARATOR_LINES, STRIPS_DRAWN};

    /// An effect slot hosting the fake plugin, with `curves` mini curves
    /// (`None`: no `clap.mini-curve-display` at all).
    fn fake_slot(curves: Option<u32>) -> (Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        if let Some(count) = curves {
            state.curve_count.store(count, Ordering::Relaxed);
            state
                .answers
                .lock_ignore_poison()
                .push(c"clap.mini-curve-display/3");
        }
        let (processor, controls) = fake_effect(state.clone(), "Fake");
        let slot = effects::EffectSlot::new(
            "Fake".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        );
        (state, slot)
    }

    /// One frame of `chain` in the pane; the row's height.
    fn draw(ctx: &egui::Context, chain: &effects::EffectChain) -> f32 {
        let mut height = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let top = ui.cursor().top();
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    egui::Color32::WHITE,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
                height = ui.min_rect().bottom() - top;
            });
        });
        height
    }

    fn strips() -> Vec<(u64, egui::Rect)> {
        STRIPS_DRAWN.with(|strips| std::mem::take(&mut *strips.borrow_mut()))
    }

    /// A slot whose plugin offers a curve gets a full-width strip under
    /// its header; the slot keeps its height, and its first knob row sits
    /// below the strip, inside the slot. A slot without one draws no strip
    /// and is laid out as before.
    #[test]
    fn a_curve_strip_keeps_the_slot_height_and_its_first_knob() {
        let ctx = crate::fonts::context();
        let (curve_state, curve_slot) = fake_slot(Some(1));
        let (_, plain_slot) = fake_slot(None);
        let with_curve = effects::EffectChain::new();
        with_curve.edit(|slots| slots.push(curve_slot.clone()));
        let plain = effects::EffectChain::new();
        plain.edit(|slots| slots.push(plain_slot.clone()));

        strips();
        let plain_height = draw(&ctx, &plain);
        assert!(strips().is_empty(), "no curve, no strip");
        SEPARATOR_LINES.with(|lines| lines.borrow_mut().clear());
        let curve_height = draw(&ctx, &with_curve);
        assert_eq!(curve_height, plain_height, "same outer height");

        let drawn = strips();
        assert_eq!(drawn.len(), 1);
        let (id, strip) = drawn[0];
        assert_eq!(id, curve_slot.id);
        assert_eq!(strip.height(), MINI_CURVE_STRIP_HEIGHT);
        let line_y = SEPARATOR_LINES.with(|lines| lines.borrow().last().copied());
        let gap = line_y.expect("a separator under the strip") - strip.bottom();
        assert!(
            (gap - 2.0).abs() < 0.01,
            "the separator sits 2 px under the curve, got {gap}"
        );
        assert!(
            (strip.width() - EFFECT_SLOT_WIDTH).abs() < 1.0,
            "full slot width: {}",
            strip.width()
        );
        let knob_id = egui::Id::new((
            &with_curve as *const effects::EffectChain as usize,
            curve_slot.id,
            0usize,
        ));
        let knob = ctx.read_response(knob_id).expect("the first knob").rect;
        assert!(
            knob.top() >= strip.bottom(),
            "knob {knob:?} under strip {strip:?}"
        );
        assert!(
            knob.bottom() <= strip.top() + EFFECT_SLOT_HEIGHT,
            "knob {knob:?} inside the slot"
        );
        assert_eq!(
            curve_state.curve_width_seen.load(Ordering::Relaxed),
            (strip.width() * ctx.pixels_per_point()).round() as u32,
            "one value per physical pixel"
        );
    }

    /// Every stroke colour one frame of `chain` paints, drawn with `accent`.
    fn stroke_colors(
        ctx: &egui::Context,
        chain: &effects::EffectChain,
        accent: egui::Color32,
    ) -> Vec<egui::Color32> {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    accent,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
            });
        });
        let solid = |stroke: &egui::epaint::PathStroke| match stroke.color {
            egui::epaint::ColorMode::Solid(c) if stroke.width > 0.0 => Some(c),
            _ => None,
        };
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { stroke, .. } => solid(stroke),
                egui::Shape::Path(path) => solid(&path.stroke),
                _ => None,
            })
            .collect()
    }

    /// An active slot draws its underline, curve and knob arcs in the owner's accent (a
    /// track's colour or Master's selection accent, whatever the chain is given); a bypassed
    /// one paints neither that nor the pane's blue anywhere.
    #[test]
    fn a_bypassed_slot_loses_its_colours() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(Some(1));
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let accent = egui::Color32::from_rgb(250, 10, 200);
        let knob_accent = ctx.style().visuals.selection.bg_fill;
        draw(&ctx, &chain);
        let active = stroke_colors(&ctx, &chain, accent);
        assert!(
            active.iter().filter(|&&c| c == accent).count() >= 3,
            "underline, curve and a knob arc: {active:?}"
        );
        assert!(
            !active.contains(&knob_accent),
            "no generic blue: {active:?}"
        );
        let master = egui::Color32::from_rgb(10, 240, 90);
        let on_master = stroke_colors(&ctx, &chain, master);
        assert!(
            on_master.iter().filter(|&&c| c == master).count() >= 3,
            "Master's accent: {on_master:?}"
        );
        slot.set_bypassed(true);
        let bypassed = stroke_colors(&ctx, &chain, accent);
        assert!(
            !bypassed.contains(&accent)
                && !bypassed.contains(&master)
                && !bypassed.contains(&knob_accent),
            "{bypassed:?}"
        );
    }

    /// Every mesh vertex colour one frame of `chain` paints, drawn with `accent`.
    fn fill_colors(
        ctx: &egui::Context,
        chain: &effects::EffectChain,
        accent: egui::Color32,
    ) -> Vec<egui::Color32> {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_effect_chain_ui(
                    ui,
                    chain,
                    &mut None,
                    accent,
                    None,
                    egui::Rect::EVERYTHING,
                    None,
                    None,
                    false,
                    &[],
                    None,
                );
            });
        });
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Mesh(mesh) => Some(mesh.vertices.iter().map(|v| v.color).collect()),
                _ => None,
            })
            .flat_map(|colors: Vec<egui::Color32>| colors)
            .collect()
    }

    /// The strip's curve is the Master chart's filled curve
    /// (`widgets::paint_filled_curve`): a fill under the line, both in the
    /// track's accent while active and both in the bypassed grey after.
    #[test]
    fn the_strip_draws_a_filled_curve_in_the_slot_look() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(Some(1));
        let chain = effects::EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let accent = egui::Color32::from_rgb(250, 10, 200);
        draw(&ctx, &chain);
        for bypassed in [false, true] {
            slot.set_bypassed(bypassed);
            let curve = slot_look(bypassed, accent, &ctx.style().visuals).curve;
            let fill = curve.gamma_multiply(crate::ui::widgets::CURVE_FILL_SHARE);
            assert!(
                fill_colors(&ctx, &chain, accent).contains(&fill),
                "bypassed {bypassed}: the fill"
            );
            assert!(
                stroke_colors(&ctx, &chain, accent).contains(&curve),
                "bypassed {bypassed}: the line"
            );
        }
    }

    #[test]
    fn slot_look_is_the_accent_while_active_and_grey_while_bypassed() {
        let visuals = egui::Visuals::dark();
        let accent = egui::Color32::from_rgb(250, 10, 200);
        let active = slot_look(false, accent, &visuals);
        assert_eq!(active.underline, accent);
        assert_eq!(active.curve, accent);
        assert_eq!(active.knob_accent, accent);
        assert_eq!(active.text, None);
        let bypassed = slot_look(true, accent, &visuals);
        assert_eq!(
            bypassed.underline,
            visuals.widgets.noninteractive.bg_stroke.color
        );
        for c in [bypassed.curve, bypassed.knob_accent, bypassed.text.unwrap()] {
            assert!(c.r() == c.g() && c.g() == c.b(), "grey: {c:?}");
        }
    }

    /// A bypassed slot and an inactive panel widget grey the same way.
    #[test]
    fn a_bypassed_slot_looks_like_an_inactive_widget() {
        let visuals = egui::Visuals::dark();
        let look = crate::ui::widgets::inactive_look(&visuals);
        let bypassed = slot_look(true, egui::Color32::from_rgb(250, 10, 200), &visuals);
        assert_eq!(bypassed.underline, look.underline);
        assert_eq!(bypassed.curve, look.accent);
        assert_eq!(bypassed.knob_accent, look.accent);
        assert_eq!(bypassed.text, Some(look.text));
        let mut inactive = visuals.clone();
        crate::ui::widgets::apply_inactive_visuals(&mut inactive);
        assert_eq!(inactive.selection.bg_fill, bypassed.knob_accent);
        assert_eq!(inactive.override_text_color, bypassed.text);
    }

    /// The app's per-frame service unobserves a curve no frame drew since
    /// the last one: the pane showing another chain, say.
    #[test]
    fn the_app_retires_a_curve_no_frame_drew() {
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let (state, slot) = fake_slot(Some(1));
        app.tracks[idx]
            .track
            .effects
            .edit(|slots| slots.push(slot.clone()));
        let observed = || {
            slot.with_clap_main_thread(|main| main.mini_curve_for_test())
                .flatten()
                .map(|(observed, _)| observed)
        };
        draw(&ctx, &app.tracks[idx].track.effects);
        assert_eq!(observed(), Some(true));
        assert_eq!(state.curve_renders.load(Ordering::Relaxed), 1);
        let pass = ctx.cumulative_pass_nr();
        app.retire_unseen_mini_curves(pass);
        assert_eq!(observed(), Some(true), "drawn in the pass before");
        app.retire_unseen_mini_curves(pass + 1);
        assert_eq!(observed(), Some(false));
        assert_eq!(state.renders_while_unobserved.load(Ordering::Relaxed), 0);
    }

    /// What the strip of `slot` currently shows: its first curve's values,
    /// and how many renders it took.
    fn eq_curve(slot: &effects::EffectSlot, ctx: &egui::Context, n: usize) -> (Vec<u16>, usize) {
        slot.with_clap_main_thread(|main| {
            let renders = main.mini_curve_for_test().expect("a curve").1;
            // The pass the strip drew in: no new render.
            let pass = ctx.cumulative_pass_nr() - 1;
            let view = main
                .mini_curve(pass, n, std::time::Instant::now())
                .expect("a curve");
            let (_, values) = view.curves().next().expect("one curve");
            (values.to_vec(), renders)
        })
        .expect("a CLAP slot")
    }

    /// The values the bundled EQ's strip should hold for its controls: the
    /// panel's own response (`parametric_eq_ui::response_from_controls`)
    /// at each value's pixel centre, on this host's gain-response axes.
    fn expected_eq_curve(slot: &effects::EffectSlot, sample_rate: f32, n: usize) -> Vec<u16> {
        let hints = crate::clap_host::axis_hints(
            clap_abi::CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE,
        )
        .expect("gain-response axes");
        let freqs: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i as f64 + 0.5) / n as f64;
                (hints.x_min * (hints.x_max / hints.x_min).powf(t)) as f32
            })
            .collect();
        super::super::parametric_eq_ui::response_from_controls(&slot.controls, sample_rate, &freqs)
            .into_iter()
            .map(|db| {
                let t =
                    ((f64::from(db) - hints.y_min) / (hints.y_max - hints.y_min)).clamp(0.0, 1.0);
                (1.0 + t * 65533.0).round() as u16
            })
            .collect()
    }

    /// The bundled Parametric EQ in a slot draws its response in the strip,
    /// the same response its panel draws. A band boosted from the host
    /// (delivered to the plugin, one block processed) makes the plugin
    /// report the change through `on_main_thread`; the next frame renders
    /// the new curve, once.
    #[test]
    fn the_parametric_eq_slot_draws_its_response_and_follows_a_band() {
        let info = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
            .expect("parametric_eq.clap is committed");
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        let chain = &handle.effects;
        app.add_effect_to_chain(chain, &AnyPluginInfo::from_arc(Arc::new(info)));
        let slot = chain.snapshot()[0].clone();
        // `add_effect_to_chain`'s rate with no stream running.
        let sample_rate = 44_100.0;

        strips();
        draw(&ctx, chain);
        let (_, strip) = strips()[0];
        let n = (strip.width() * ctx.pixels_per_point()).round() as usize;
        let (curve, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 1);
        assert_eq!(curve.len(), n);
        assert_eq!(curve, expected_eq_curve(&slot, sample_rate, n));

        // Band 4 (a Peaking band by default) up 9 dB at 1 kHz.
        let set = |name: &str, value: f32| {
            slot.controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("{name}"))
                .value
                .set(value)
        };
        set("Band 4 Freq", 1_000.0);
        set("Band 4 Gain", 9.0);
        slot.with_clap_effect_mut(|effect| {
            crate::audio_role::run_as_audio_role(|| {
                effect.flush_pending_params_offline();
                let mut block = vec![0.0f32; 2 * 64];
                crate::effects::Effect::process(effect, &mut block, 2, 44_100);
            })
        });
        app.service_plugin_callbacks();
        app.retire_unseen_mini_curves(ctx.cumulative_pass_nr());
        draw(&ctx, chain);
        let (moved, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 2, "rendered again, once");
        assert_ne!(moved, curve);
        assert_eq!(moved, expected_eq_curve(&slot, sample_rate, n));
    }

    /// The bundled Wummsgeber in a slot draws one cycle of its level as a
    /// time series on this host's axes (linear gain, 0..1): its default
    /// shape starts ducked to level 20 at -12 dB Mix, rises to unity, and
    /// its full duck sits near -12 dB. A deeper Mix from the host, once
    /// delivered, is told through `on_main_thread` and redrawn deeper.
    #[test]
    fn the_wummsgeber_slot_draws_its_cycle_and_follows_mix() {
        let info = crate::clap_host::scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == crate::BUNDLED_WUMMSGEBER_ID)
            .expect("wummsgeber.clap is committed");
        let ctx = crate::fonts::context();
        let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Bus);
        let handle = app.tracks[idx].track.clone();
        let chain = &handle.effects;
        app.add_effect_to_chain(chain, &AnyPluginInfo::from_arc(Arc::new(info)));
        let slot = chain.snapshot()[0].clone();
        let hints =
            crate::clap_host::axis_hints(clap_abi::CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES)
                .expect("time-series axes");
        let gain_of =
            |value: u16| hints.y_min + f64::from(value - 1) / 65533.0 * (hints.y_max - hints.y_min);

        strips();
        draw(&ctx, chain);
        let (_, strip) = strips()[0];
        let n = (strip.width() * ctx.pixels_per_point()).round() as usize;
        let (curve, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 1);
        let gains: Vec<f64> = curve.iter().map(|&v| gain_of(v)).collect();
        let lowest = gains.iter().copied().fold(f64::MAX, f64::min);
        let highest = gains.iter().copied().fold(f64::MIN, f64::max);
        assert!(
            (lowest - 10f64.powf(-0.98 * 12.0 / 20.0)).abs() < 0.01,
            "{lowest}"
        );
        assert!((highest - 1.0).abs() < 1e-3, "unity: {highest}");
        assert!(gains[0] < 0.4, "starts ducked: {}", gains[0]);

        slot.controls
            .iter()
            .find(|c| c.has_name("Mix"))
            .expect("Mix")
            .value
            .set(40.0);
        slot.with_clap_effect_mut(|effect| {
            crate::audio_role::run_as_audio_role(|| {
                effect.flush_pending_params_offline();
                let mut block = vec![0.0f32; 2 * 64];
                crate::effects::Effect::process(effect, &mut block, 2, 44_100);
            })
        });
        app.service_plugin_callbacks();
        app.retire_unseen_mini_curves(ctx.cumulative_pass_nr());
        draw(&ctx, chain);
        let (deeper, renders) = eq_curve(&slot, &ctx, n);
        assert_eq!(renders, 2, "rendered again, once");
        let lowest = deeper.iter().map(|&v| gain_of(v)).fold(f64::MAX, f64::min);
        assert!(lowest < 0.02, "-40 dB at the bottom: {lowest}");
    }

    /// A strip scrolled out of view is laid out but never asks for the
    /// curve: nothing observed, nothing rendered.
    #[test]
    fn a_strip_out_of_view_asks_nothing() {
        let ctx = crate::fonts::context();
        let (state, slot) = fake_slot(Some(1));
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_clip_rect(egui::Rect::from_min_size(
                    egui::pos2(-500.0, -500.0),
                    egui::vec2(10.0, 10.0),
                ));
                let height = effect_slot_curve_strip(ui, &slot, egui::Color32::WHITE);
                assert!(height >= MINI_CURVE_STRIP_HEIGHT, "room is still made");
            });
        });
        assert!(state.set_observed_calls.lock_ignore_poison().is_empty());
        assert_eq!(state.curve_renders.load(Ordering::Relaxed), 0);
    }
}

#[cfg(test)]
mod external_window_button_tests {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};

    fn fake_slot(floating_gui: bool) -> (Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        if floating_gui {
            state.answers.lock_ignore_poison().push(c"clap.gui");
        }
        let (processor, controls) = fake_effect(state.clone(), "Fake");
        let slot = effects::EffectSlot::new(
            "Fake".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        );
        (state, slot)
    }

    /// One frame of the button with `events`; its rect when drawn.
    fn frame(
        ctx: &egui::Context,
        slot: &effects::EffectSlot,
        events: Vec<egui::Event>,
    ) -> Option<egui::Rect> {
        let mut rect = None;
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rect = external_window_button(ctx, ui, &NativeGuiAccess(slot, None), "Fake");
            });
        });
        rect
    }

    fn click_at(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]
    }

    /// A click opens the plugin's window; the plugin closing it itself turns
    /// the button off (the next frame does not show it again), and a second
    /// click opens it once more.
    #[test]
    fn the_button_opens_the_window_and_follows_the_plugin_closing_it() {
        let ctx = crate::fonts::context();
        let (state, slot) = fake_slot(true);
        let rect = frame(&ctx, &slot, vec![]).expect("the button is drawn");
        assert!(state.take_gui_calls().is_empty(), "closed until clicked");

        frame(&ctx, &slot, click_at(rect.center(), true));
        frame(&ctx, &slot, click_at(rect.center(), false));
        assert_eq!(
            state.take_gui_calls(),
            ["create floating", "scale", "title Fake", "show"]
        );
        frame(&ctx, &slot, vec![]);
        assert!(state.take_gui_calls().is_empty(), "stays shown");

        state.close_gui(false);
        frame(&ctx, &slot, vec![]);
        frame(&ctx, &slot, vec![]);
        assert!(
            state.take_gui_calls().is_empty(),
            "closed by the plugin: not shown again"
        );

        frame(&ctx, &slot, click_at(rect.center(), true));
        frame(&ctx, &slot, click_at(rect.center(), false));
        assert_eq!(state.take_gui_calls(), ["show"]);
        assert!(slot.with_native_gui_mut(|g| g.external_window_visible()) == Some(true));
    }

    /// No button for a plugin that has no window of its own.
    #[test]
    fn no_button_without_an_external_window() {
        let ctx = crate::fonts::context();
        let (_, slot) = fake_slot(false);
        assert_eq!(frame(&ctx, &slot, vec![]), None);
    }
}

#[cfg(test)]
mod gui_scale_tests {
    use super::*;
    use crate::clap_host::fake_plugin::{fake_effect, FakeState};
    use crate::ui::panel_probe::{probe_controls_from, probe_effect_slot};

    const FAKE_KEY: &str = "clap:com.slimphonic.fake";

    /// The fake CLAP effect with a GUI that docks, on a new Bus track.
    fn app_with_fake_gui() -> (SlimphonicApp, Arc<FakeState>, Arc<effects::EffectSlot>) {
        let state = Arc::new(FakeState::default());
        state.answers.lock_ignore_poison().push(c"clap.gui");
        state.gui_embeddable.store(true, Ordering::Relaxed);
        let (processor, controls) = fake_effect(state.clone(), "Fake");
        let slot = effects::EffectSlot::new(
            "Fake".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        );
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        (app, state, slot)
    }

    /// One frame of the app's effect windows at `time`, with `events`.
    fn frame(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            let _ = app.draw_effect_windows(ctx);
        })
    }

    fn text_rect(out: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
        let mut found = None;
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = Some(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
    }

    /// Presses and releases at `pos`, a frame each; the output after both.
    fn click(
        ctx: &egui::Context,
        app: &mut SlimphonicApp,
        time: f64,
        pos: egui::Pos2,
    ) -> egui::FullOutput {
        let mut out = None;
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            out = Some(frame(ctx, app, time, events));
        }
        out.unwrap()
    }

    #[test]
    fn auto_is_the_display_scale_and_a_choice_replaces_it() {
        assert_eq!(native_gui_scale(None, 1.5), 1.5);
        assert_eq!(native_gui_scale(None, 1.0), 1.0);
        assert_eq!(native_gui_scale(Some(100), 1.5), 1.0);
        assert_eq!(native_gui_scale(Some(125), 1.5), 1.25);
        assert_eq!(native_gui_scale(Some(150), 1.0), 1.5);
    }

    /// The pill's hover names the size fallback only when it was applied.
    #[test]
    fn the_scale_pill_hover_mentions_the_size_fallback_only_when_it_applied() {
        assert!(!gui_scale_hover(150.0, false).contains("scaled by size"));
        assert!(gui_scale_hover(150.0, true).contains("scaled by size: this plugin ignores"));
    }

    /// The scale a wrapper creates the GUI at reaches the plugin's `set_scale`:
    /// the choice when there is one, the display scale for Auto.
    #[test]
    fn the_chosen_scale_reaches_clap_set_scale_and_auto_passes_the_display_scale() {
        for (choice, expected) in [(Some(125), 1.25), (None, 1.5)] {
            let (_app, state, slot) = app_with_fake_gui();
            let access = NativeGuiAccess(&*slot, None);
            assert!(access.gui_supported());
            assert_eq!(
                access.gui_create(native_gui_scale(choice, 1.5), None),
                Some((400, 300))
            );
            assert_eq!(*state.gui_scales.lock_ignore_poison(), [expected]);
        }
    }

    /// The whole effect window: the pill shows on the Native tab only; picking
    /// 125 % saves it under the plugin's key in the settings file (never in the
    /// project), destroys the GUI and starts the recreate cooldown, and once
    /// that is over the GUI is created again at 1.25. The frames on the Native
    /// tab all run inside a cooldown, so no X11 window is ever made.
    #[test]
    fn picking_a_scale_saves_it_for_the_plugin_and_creates_the_gui_again_at_it() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let ppp = f64::from(ctx.pixels_per_point());
            let (mut app, state, slot) = app_with_fake_gui();
            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            let out = frame(&ctx, &mut app, 1.0, vec![]);
            assert_eq!(text_rect(&out, "Auto"), None, "no pill on the Generic tab");
            assert_eq!(*state.gui_scales.lock_ignore_poison(), [ppp], "Auto");

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Native);
            app.any_gui_destroyed_at = Some(2.0);
            frame(&ctx, &mut app, 2.0, vec![]);
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let pill = text_rect(&out, "Auto").expect("the pill on the Native tab");
            click(&ctx, &mut app, 2.0, pill.center());
            // The popup shows from the frame after the click.
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let item = text_rect(&out, "125 %").expect("the picker is open");
            state.take_gui_calls();
            click(&ctx, &mut app, 2.1, item.center());
            assert_eq!(state.take_gui_calls(), ["destroy"]);
            assert_eq!(app.any_gui_destroyed_at, Some(2.1), "the cooldown starts");
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            assert_eq!(app.web_catalog.prefs.gui_scale(&key), Some(125));
            assert_eq!(
                crate::settings::load_plugin_prefs().gui_scales,
                [(FAKE_KEY.to_string(), 125)].into()
            );
            let out = frame(&ctx, &mut app, 2.2, vec![]);
            assert!(
                text_rect(&out, "125 %").is_some(),
                "the pill shows the choice"
            );
            assert_eq!(
                state.take_gui_calls(),
                Vec::<String>::new(),
                "not within the cooldown"
            );

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            frame(&ctx, &mut app, 2.7, vec![]);
            assert_eq!(state.take_gui_calls(), ["create embedded", "scale"]);
            assert_eq!(state.gui_scales.lock_ignore_poison().last(), Some(&1.25));

            let dir = tempfile_dir();
            app.save_project_as(dir.clone()).unwrap();
            let project = std::fs::read_to_string(dir.join("project.json")).unwrap();
            assert!(
                !project.contains("gui_scale"),
                "an app setting, not the project's"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    /// The keyboard pill is an app setting under the plugin's key, never the project's.
    #[test]
    fn keys_to_the_plugin_are_saved_in_the_settings_not_the_project() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _state, _slot) = app_with_fake_gui();
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            app.web_catalog
                .prefs
                .set_keys_to_plugin(&key, true)
                .unwrap();
            assert_eq!(
                crate::settings::load_plugin_prefs().keys_to_plugin,
                [FAKE_KEY.to_string()]
            );
            let dir = tempfile_dir();
            app.save_project_as(dir.clone()).unwrap();
            let project = std::fs::read_to_string(dir.join("project.json")).unwrap();
            assert!(
                !project.contains("keys_to"),
                "an app setting, not the project's"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "slimphonic-gui-scale-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The effect wrapper's bar with a native GUI shown, `width` wide: the tabs,
    /// the scale pill, the keyboard pill and the Mix knob flush right, as
    /// `draw_effect_editor_window` lays them out (undo/redo shows only with our
    /// own panel, never beside these pills). Returns the scale pill's, the
    /// keyboard pill's and the knob's rects.
    fn native_bar(width: f32) -> [egui::Rect; 3] {
        let slot = probe_effect_slot(
            "Fx",
            probe_controls_from([("Drive", 0.0, 1.0, 0.5), ("Mix", 0.0, 1.0, 0.5)]),
        );
        let ctx = crate::fonts::context();
        let mut rects = None;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            wrapper_tab_strip(
                                ui,
                                Some("Native"),
                                crate::WrapperTab::Native,
                                egui::Color32::RED,
                            );
                            ui.add_space(WRAPPER_BAR_GAP);
                            let pill =
                                gui_scale_pill(ui, 1u64, true, BarLayer::Plain, Some(125), false)
                                    .unwrap();
                            let keys =
                                keyboard_pill(ui, true, BarLayer::Plain, true, egui::Color32::RED)
                                    .unwrap()
                                    .rect;
                            let knob = ui
                                .with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        draw_header_knob(
                                            ui,
                                            &slot,
                                            Some(egui::Color32::RED),
                                            BarLayer::Plain,
                                        )
                                    },
                                )
                                .inner
                                .expect("the Mix knob");
                            rects = Some([pill.rect, keys, knob]);
                        });
                    });
                },
            );
        }
        rects.unwrap()
    }

    /// The narrowest wrapper a native GUI gets in practice, a 480 px wide one
    /// at 1.5 plus the panel margins: the pill and the knob stay apart, both
    /// inside the bar's height.
    #[test]
    fn the_scale_pill_keyboard_pill_and_mix_knob_do_not_overlap_in_a_narrow_wrapper() {
        let width = wrapper_size_for_native((480, 320), 1.5).x;
        let [pill, keys, knob] = native_bar(width);
        for (left, right) in [(pill, keys), (keys, knob)] {
            assert!(left.right() + 4.0 <= right.left(), "{left:?} {right:?}");
        }
        assert!(keys.height() <= TAB_STRIP_HEIGHT, "{keys:?}");
        assert!(
            keys.width() >= text_width_in_pill(icons::KEYBOARD),
            "measured: {keys:?}"
        );
        assert!(knob.right() <= width, "{knob:?} in {width}");
        assert!(pill.height() <= TAB_STRIP_HEIGHT, "{pill:?}");
        assert!(
            pill.width() >= text_width_in_pill("125 %"),
            "measured: {pill:?}"
        );
    }

    fn text_width_in_pill(text: &str) -> f32 {
        let ctx = crate::fonts::context();
        let mut w = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                w = super::super::widgets::text_width_in_font(
                    ui,
                    text,
                    &egui::FontId::proportional(crate::UI_FONT_SIZE),
                );
            });
        });
        w
    }

    /// The keyboard pill is the standard borderless pill with the keyboard glyph
    /// and nothing else on it, lit in the wrapper's accent while typing here.
    #[test]
    fn the_keyboard_pill_is_borderless_shows_only_the_glyph_and_lights_in_the_accent() {
        let accent = egui::Color32::from_rgb(200, 40, 90);
        for typing_here in [false, true] {
            crate::ui::panel_probe::assert_pills_are_borderless(1, |ui| {
                keyboard_pill(ui, true, BarLayer::Plain, typing_here, accent);
            });
            let shapes = crate::ui::panel_probe::painted_shapes(|ui| {
                keyboard_pill(ui, true, BarLayer::Plain, typing_here, accent);
            });
            let mut texts = Vec::new();
            let mut lit = false;
            for shape in &shapes {
                crate::ui::panel_probe::walk(shape, &mut |shape| match shape {
                    egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                    egui::Shape::Rect(r) => lit |= r.fill == accent,
                    _ => {}
                });
            }
            assert_eq!(texts, [icons::KEYBOARD]);
            assert_eq!(lit, typing_here, "accent only while typing here");
        }
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(keyboard_pill(ui, false, BarLayer::Plain, false, accent).is_none());
            });
        });
    }

    /// The whole effect window: its bar shows the keyboard pill on the Native
    /// tab (none on Generic), and a click selects it for the plugin, saved in the
    /// settings under the plugin's key. The frames run inside a recreate
    /// cooldown, so no X11 window is made.
    #[test]
    fn clicking_an_effect_s_keyboard_pill_hands_its_keys_to_the_plugin() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let (mut app, _state, slot) = app_with_fake_gui();
            let key = crate::plugin_key::PluginKey::parse(FAKE_KEY).unwrap();
            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
            let out = frame(&ctx, &mut app, 1.0, vec![]);
            assert_eq!(text_rect(&out, icons::KEYBOARD), None, "not on Generic");

            *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Native);
            app.any_gui_destroyed_at = Some(2.0);
            frame(&ctx, &mut app, 2.0, vec![]);
            let out = frame(&ctx, &mut app, 2.0, vec![]);
            let pill = text_rect(&out, icons::KEYBOARD).expect("the pill on the Native tab");
            assert!(
                !app.web_catalog.prefs.keys_to_plugin(&key),
                "the DAW's by default"
            );
            click(&ctx, &mut app, 2.1, pill.center());
            assert!(app.web_catalog.prefs.keys_to_plugin(&key));
            assert_eq!(
                crate::settings::load_plugin_prefs().keys_to_plugin,
                [FAKE_KEY.to_string()]
            );
            click(&ctx, &mut app, 2.2, pill.center());
            assert!(!app.web_catalog.prefs.keys_to_plugin(&key), "and back");
        });
    }

    /// The host keeps `clap.preset-load`, but the bar no longer draws a path
    /// field or a Load button for it.
    #[test]
    fn the_effect_bar_draws_no_preset_path_field_or_load_button_for_a_preset_load_plugin() {
        let state = Arc::new(FakeState::default());
        {
            let mut answers = state.answers.lock_ignore_poison();
            answers.push(c"clap.gui");
            answers.push(c"clap.preset-load/2");
        }
        state.gui_embeddable.store(true, Ordering::Relaxed);
        let (processor, controls) = fake_effect(state.clone(), "Fake");
        let slot = effects::EffectSlot::new(
            "Fake".to_string(),
            crate::plugin_source::PluginSource::Clap {
                path: "/nowhere/fake.clap".into(),
                plugin_id: "com.slimphonic.fake".to_string(),
            },
            controls,
            processor,
            None,
        );
        assert!(slot.preset_load_supported, "the fake declares preset-load");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(crate::InstrumentKind::Bus);
        app.tracks[bus]
            .track
            .effects
            .edit(|chain| chain.push(slot.clone()));
        slot.show_editor.store(true, Ordering::Relaxed);
        let ctx = crate::fonts::context();
        frame(&ctx, &mut app, 1.0, vec![]);
        let out = frame(&ctx, &mut app, 1.0, vec![]);
        assert_eq!(text_rect(&out, "Load"), None, "no Load button");
        assert_eq!(text_rect(&out, "preset file path..."), None, "no path hint");
    }

    /// Runs `play_effect_wrapper_keys` in one frame at `time`.
    fn effect_keys(app: &mut SlimphonicApp, time: f64, playing: bool, notes: &[(egui::Key, bool)]) {
        let ctx = crate::fonts::context();
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            app.play_effect_wrapper_keys(ctx, playing, notes)
        });
    }

    fn live_events(app: &SlimphonicApp, idx: usize) -> Vec<crate::live_events::LiveEvent> {
        std::iter::from_fn(|| app.tracks[idx].track.pop_live_event()).collect()
    }

    /// A letter an effect wrapper grabbed with its keys to the DAW plays the
    /// focus track's instrument, as the computer keyboard does in the main
    /// window; it ends when the wrapper stops taking the playing keys, and a
    /// focus change mid-hold ends it on the track it went to.
    #[test]
    fn an_effect_wrapper_s_grabbed_letter_plays_the_focus_track_and_ends_cleanly() {
        use crate::live_events::LiveEvent::{NoteOff, NoteOn};
        let (mut app, _state, _slot) = app_with_fake_gui();
        let piano = app.add_empty_instrument_track();
        let organ = app.add_empty_instrument_track();
        app.selection = crate::Selection::single(app.tracks[piano].id);
        app.midi.set_routes(app.live_routes());
        let note =
            crate::computer_keyboard::note_for_physical_key(egui::Key::Z, app.keyboard).unwrap();

        effect_keys(&mut app, 1.0, true, &[(egui::Key::Z, true)]);
        assert_eq!(
            live_events(&app, piano),
            [NoteOn {
                note,
                velocity: 100
            }]
        );
        effect_keys(&mut app, 1.1, false, &[]);
        assert_eq!(live_events(&app, piano), [NoteOff { note }]);

        effect_keys(&mut app, 2.0, true, &[(egui::Key::Z, true)]);
        app.selection = crate::Selection::single(app.tracks[organ].id);
        app.midi.set_routes(app.live_routes());
        effect_keys(&mut app, 2.1, true, &[]);
        assert_eq!(
            live_events(&app, piano),
            [
                NoteOn {
                    note,
                    velocity: 100
                },
                NoteOff { note }
            ]
        );
        assert!(live_events(&app, organ).is_empty(), "never sent there");
    }

    /// One frame of a bare scale pill (current 100 %) on `layer` with `events`.
    fn scale_frame(
        ctx: &egui::Context,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (ScalePill, egui::FullOutput) {
        let mut pill = None;
        let out = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pill = gui_scale_pill(ui, 1u64, true, layer, Some(100), false);
                });
            },
        );
        (pill.expect("the pill"), out)
    }

    fn press(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]
    }

    /// Opens the picker with a click on the pill; the frame after.
    fn open_picker(ctx: &egui::Context, layer: BarLayer) -> (ScalePill, egui::FullOutput) {
        let (pill, _) = scale_frame(ctx, layer, vec![]);
        scale_frame(ctx, layer, press(pill.rect.center(), true));
        scale_frame(ctx, layer, press(pill.rect.center(), false));
        scale_frame(ctx, layer, vec![])
    }

    fn overlay_shown(ctx: &egui::Context, popup_id: egui::Id) -> bool {
        let overlay = super::super::wrapper_overlay::overlay_id(popup_id);
        ctx.memory(|m| {
            m.areas()
                .is_visible(&egui::LayerId::new(egui::Order::Tooltip, overlay))
        })
    }

    fn popup_shown(ctx: &egui::Context, popup_id: egui::Id) -> bool {
        ctx.memory(|m| {
            m.areas()
                .is_visible(&egui::LayerId::new(egui::Order::Foreground, popup_id))
        })
    }

    const DOCKED: BarLayer = BarLayer::Overlay {
        plugin_focused: false,
    };

    /// Above a docked GUI the picker opens in the overlay window, never as
    /// egui's popup under the plugin; otherwise it is the plain popup.
    #[test]
    fn the_scale_picker_opens_in_the_overlay_above_a_docked_gui_and_as_a_popup_otherwise() {
        let ctx = crate::fonts::context();
        let (pill, out) = open_picker(&ctx, DOCKED);
        assert!(overlay_shown(&ctx, pill.popup_id));
        assert!(!popup_shown(&ctx, pill.popup_id));
        assert!(text_rect(&out, "125 %").is_some(), "the choices");

        let ctx = crate::fonts::context();
        let (pill, out) = open_picker(&ctx, BarLayer::Plain);
        assert!(popup_shown(&ctx, pill.popup_id));
        assert!(!overlay_shown(&ctx, pill.popup_id));
        assert!(text_rect(&out, "125 %").is_some(), "the choices");
    }

    /// A click on a choice in the overlay picks it and closes the overlay.
    #[test]
    fn picking_in_the_overlay_applies_the_scale_and_closes_it() {
        let ctx = crate::fonts::context();
        let (_, out) = open_picker(&ctx, DOCKED);
        let item = text_rect(&out, "125 %").unwrap().center();
        let (pill, _) = scale_frame(&ctx, DOCKED, press(item, true));
        assert_eq!(pill.picked, None, "a press alone picks nothing");
        let (pill, _) = scale_frame(&ctx, DOCKED, press(item, false));
        assert_eq!(pill.picked, Some(Some(125)));
        scale_frame(&ctx, DOCKED, vec![]);
        assert!(!ctx.memory(|m| m.is_popup_open(pill.popup_id)));
        assert!(!overlay_shown(&ctx, pill.popup_id));
    }

    /// Escape, a press elsewhere in the wrapper and a click into the plugin GUI
    /// while open (it takes the focus) each close the overlay without a pick;
    /// focus still in the plugin when the picker opens does not.
    #[test]
    fn the_overlay_picker_closes_on_escape_a_press_elsewhere_and_the_plugin_s_focus() {
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let focused = BarLayer::Overlay {
            plugin_focused: true,
        };
        let cases: [(BarLayer, Vec<egui::Event>); 3] = [
            (DOCKED, vec![escape]),
            (DOCKED, press(egui::pos2(300.0, 300.0), true)),
            (focused, vec![]),
        ];
        for (layer, events) in cases {
            let ctx = crate::fonts::context();
            let (pill, _) = open_picker(&ctx, DOCKED);
            assert!(ctx.memory(|m| m.is_popup_open(pill.popup_id)));
            let (pill, _) = scale_frame(&ctx, layer, events);
            assert_eq!(pill.picked, None);
            assert!(!ctx.memory(|m| m.is_popup_open(pill.popup_id)));
            scale_frame(&ctx, DOCKED, vec![]);
            assert!(!overlay_shown(&ctx, pill.popup_id));
        }

        let ctx = crate::fonts::context();
        let (pill, _) = open_picker(&ctx, focused);
        for _ in 0..2 {
            scale_frame(&ctx, focused, vec![]);
        }
        assert!(ctx.memory(|m| m.is_popup_open(pill.popup_id)));
        assert!(overlay_shown(&ctx, pill.popup_id));
    }

    #[test]
    fn no_pill_without_a_native_gui_shown() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(gui_scale_pill(ui, 1u64, false, BarLayer::Plain, None, false).is_none());
            });
        });
    }

    // The bar's other popups: the sidechain list, the plugin menu, the Mix knob's boxes.

    const KICK_COLOR: egui::Color32 = egui::Color32::from_rgb(200, 60, 40);

    /// A slot on track 1 ("Bass") with Kick routed into it and Hats routed
    /// to Master, so Kick alone is listed.
    fn sidechain_setup() -> (Arc<effects::EffectSlot>, Vec<SidechainPick>) {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let pick = |id, name: &str, color, routes_to| SidechainPick {
            id,
            name: name.to_string(),
            color,
            kind: crate::TrackKind::Instrument,
            routes_to,
        };
        let picks = vec![
            pick(1, "Bass", None, vec![RouteTarget::Master]),
            pick(2, "Kick", Some(KICK_COLOR), vec![RouteTarget::Track(1)]),
            pick(3, "Hats", None, vec![RouteTarget::Master]),
        ];
        (slot, picks)
    }

    /// One frame of a bare sidechain picker for track 1 on `layer`; its
    /// popup id, the dropdown's rect and the frame's output.
    fn sidechain_frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &[SidechainPick],
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Id, egui::Rect, egui::FullOutput) {
        source_frame(ctx, slot, picks, layer, events, SlotInput::Sidechain)
    }

    /// `sidechain_frame` for either dropdown.
    fn source_frame(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &[SidechainPick],
        layer: BarLayer,
        events: Vec<egui::Event>,
        kind: SlotInput,
    ) -> (egui::Id, egui::Rect, egui::FullOutput) {
        let mut popup_id = egui::Id::NULL;
        let out = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let name = match kind {
                        SlotInput::Sidechain => "sidechain_source",
                        SlotInput::Midi => "midi_source",
                    };
                    popup_id = ui.make_persistent_id((name, slot.id));
                    draw_slot_source_picker(
                        ui,
                        slot,
                        RouteTarget::Track(1),
                        picks,
                        layer,
                        kind,
                        &mut Vec::new(),
                    );
                });
            },
        );
        let combo = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID)))
            .expect("the dropdown");
        (popup_id, combo, out)
    }

    /// Opens the sidechain list with a click on the dropdown; the frame after.
    fn open_sidechain(
        ctx: &egui::Context,
        slot: &Arc<effects::EffectSlot>,
        picks: &[SidechainPick],
        layer: BarLayer,
    ) -> (egui::Id, egui::FullOutput) {
        let (_, combo, _) = sidechain_frame(ctx, slot, picks, layer, vec![]);
        for pressed in [true, false] {
            sidechain_frame(ctx, slot, picks, layer, press(combo.center(), pressed));
        }
        let (id, _, out) = sidechain_frame(ctx, slot, picks, layer, vec![]);
        (id, out)
    }

    /// A click on an Instrument track in the "MIDI in" list sets the MIDI
    /// source, not the sidechain; a Sample track is not offered, and an
    /// unrouted Instrument track sits under "New MIDI input:".
    #[test]
    fn the_midi_in_list_offers_instrument_tracks_and_sets_the_midi_source() {
        let (slot, mut picks) = sidechain_setup();
        picks.push(SidechainPick {
            id: 4,
            name: "Pad".to_string(),
            color: None,
            kind: crate::TrackKind::Instrument,
            routes_to: vec![RouteTarget::Master],
        });
        picks.push(SidechainPick {
            id: 5,
            name: "Loops".to_string(),
            color: None,
            kind: crate::TrackKind::Sample,
            routes_to: vec![RouteTarget::Track(1)],
        });
        let ctx = crate::fonts::context();
        let open = |kind| {
            let (_, combo, _) = source_frame(&ctx, &slot, &picks, DOCKED, vec![], kind);
            for pressed in [true, false] {
                source_frame(
                    &ctx,
                    &slot,
                    &picks,
                    DOCKED,
                    press(combo.center(), pressed),
                    kind,
                );
            }
            let (id, _, out) = source_frame(&ctx, &slot, &picks, DOCKED, vec![], kind);
            (id, out)
        };
        let (popup_id, out) = open(SlotInput::Midi);
        assert!(text_rect(&out, "New MIDI input:").is_some());
        assert!(text_rect(&out, "Kick").is_some(), "routed in");
        assert!(text_rect(&out, "Pad").is_some(), "could be routed in");
        assert!(
            text_rect(&out, "Loops").is_none(),
            "a Sample track sends no MIDI"
        );
        assert!(text_rect(&out, "New sidechain input:").is_none());
        let kick = text_rect(&out, "Kick").unwrap().center();
        for pressed in [true, false] {
            source_frame(
                &ctx,
                &slot,
                &picks,
                DOCKED,
                press(kick, pressed),
                SlotInput::Midi,
            );
        }
        assert_eq!(slot.midi_source(), Some(2));
        assert_eq!(slot.sidechain_source(), None);
        source_frame(&ctx, &slot, &picks, DOCKED, vec![], SlotInput::Midi);
        assert!(!ctx.memory(|m| m.is_popup_open(popup_id)));

        // The sidechain list still offers the Sample track.
        let ctx2 = crate::fonts::context();
        let (_, combo, _) =
            source_frame(&ctx2, &slot, &picks, DOCKED, vec![], SlotInput::Sidechain);
        for pressed in [true, false] {
            source_frame(
                &ctx2,
                &slot,
                &picks,
                DOCKED,
                press(combo.center(), pressed),
                SlotInput::Sidechain,
            );
        }
        let (_, _, out) = source_frame(&ctx2, &slot, &picks, DOCKED, vec![], SlotInput::Sidechain);
        assert!(text_rect(&out, "Loops").is_some());
    }

    /// The colour `text` was laid out in.
    fn text_color(out: &egui::FullOutput, text: &str) -> Option<egui::Color32> {
        let mut found = None;
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == text {
                        found = t.galley.job.sections.first().map(|s| s.format.color);
                    }
                }
            });
        }
        found
    }

    /// Above a docked GUI the sidechain list opens in the overlay, Kick in its
    /// track colour; otherwise it is egui's popup, as before.
    #[test]
    fn the_sidechain_list_opens_in_the_overlay_above_a_docked_gui_and_as_a_popup_otherwise() {
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        assert!(overlay_shown(&ctx, popup_id));
        assert!(!popup_shown(&ctx, popup_id));
        assert!(text_rect(&out, "Kick").is_some());
        assert!(
            text_rect(&out, "New sidechain input:").is_some(),
            "Hats, not routed in, is offered under this label"
        );
        assert!(text_rect(&out, "Hats").is_some());
        assert_eq!(text_color(&out, "Kick"), Some(KICK_COLOR));

        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, BarLayer::Plain);
        assert!(popup_shown(&ctx, popup_id));
        assert!(!overlay_shown(&ctx, popup_id));
        assert_eq!(text_color(&out, "Kick"), Some(KICK_COLOR));
    }

    /// A click on Kick in the overlay sets the source and closes the list; a
    /// click on the "(not routed)" row picks nothing.
    #[test]
    fn picking_a_sidechain_source_in_the_overlay_sets_it_and_closes_it() {
        let (slot, picks) = sidechain_setup();
        let ctx = crate::fonts::context();
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        let kick = text_rect(&out, "Kick").unwrap().center();
        for pressed in [true, false] {
            sidechain_frame(&ctx, &slot, &picks, DOCKED, press(kick, pressed));
        }
        assert_eq!(slot.sidechain_source(), Some(2));
        sidechain_frame(&ctx, &slot, &picks, DOCKED, vec![]);
        assert!(!ctx.memory(|m| m.is_popup_open(popup_id)));
        assert!(!overlay_shown(&ctx, popup_id));

        // Hats is selected but no longer routed in: its row is only to read.
        slot.set_sidechain_source(Some(3));
        let (popup_id, out) = open_sidechain(&ctx, &slot, &picks, DOCKED);
        let row = text_rect(&out, "Hats (not routed)")
            .expect("the row")
            .center();
        for pressed in [true, false] {
            sidechain_frame(&ctx, &slot, &picks, DOCKED, press(row, pressed));
        }
        assert_eq!(slot.sidechain_source(), Some(3));
        assert!(ctx.memory(|m| m.is_popup_open(popup_id)));
    }

    /// One frame of a bar-like strip with the plugin's global menu on
    /// `layer` (a plugin with no entries); the menu's overlay id.
    fn menu_frame(
        ctx: &egui::Context,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Id, egui::FullOutput) {
        let mut popup_id = egui::Id::NULL;
        let out = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("bar")
                    .exact_height(32.0)
                    .show(ctx, |ui| {
                        popup_id = ui.id().with("menu").with("overlay_menu");
                        let call_main =
                            |_: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {};
                        wrapper_bar_global_menu(ui, "menu", true, &call_main, layer);
                    });
            },
        );
        (popup_id, out)
    }

    fn right_click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            },
        ]
    }

    /// Above a docked GUI a right-click on the bar opens the plugin menu in the
    /// overlay at the click, and Escape closes it; otherwise it is egui's
    /// context menu.
    #[test]
    fn the_plugin_menu_opens_in_the_overlay_at_the_click_above_a_docked_gui() {
        let at = egui::pos2(60.0, 12.0);
        let ctx = crate::fonts::context();
        menu_frame(&ctx, DOCKED, vec![]);
        for pressed in [true, false] {
            menu_frame(&ctx, DOCKED, right_click(at, pressed));
        }
        let (popup_id, out) = menu_frame(&ctx, DOCKED, vec![]);
        assert!(overlay_shown(&ctx, popup_id));
        let shown = ctx
            .memory(|m| m.area_rect(super::super::wrapper_overlay::overlay_id(popup_id)))
            .expect("the overlay");
        assert_eq!(shown.min, at, "at the click");
        assert!(text_rect(&out, "No plugin menu entries.").is_some());
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        menu_frame(&ctx, DOCKED, vec![escape]);
        menu_frame(&ctx, DOCKED, vec![]);
        assert!(!overlay_shown(&ctx, popup_id));

        let ctx = crate::fonts::context();
        menu_frame(&ctx, BarLayer::Plain, vec![]);
        for pressed in [true, false] {
            menu_frame(&ctx, BarLayer::Plain, right_click(at, pressed));
        }
        let (popup_id, out) = menu_frame(&ctx, BarLayer::Plain, vec![]);
        assert!(!overlay_shown(&ctx, popup_id));
        assert!(
            text_rect(&out, "No plugin menu entries.").is_some(),
            "egui's menu"
        );
    }

    /// The overlay lists the menu as `draw_clap_menu_items` draws it: an
    /// enabled entry carries its action, a disabled one and the headers none,
    /// a submenu flattens to a separator and an italic header, a checked entry
    /// shows selected.
    #[test]
    fn plugin_menu_rows_carry_their_actions_and_flatten_submenus() {
        let items = [
            ClapMenuItem::Title {
                title: "Fake".into(),
                enabled: true,
            },
            ClapMenuItem::Entry {
                label: "Reset".into(),
                enabled: true,
                action_id: 7,
            },
            ClapMenuItem::Entry {
                label: "Greyed".into(),
                enabled: false,
                action_id: 8,
            },
            ClapMenuItem::Separator,
            ClapMenuItem::BeginSubmenu {
                label: "More".into(),
                enabled: true,
            },
            ClapMenuItem::CheckEntry {
                label: "Oversample".into(),
                enabled: true,
                checked: true,
                action_id: 9,
            },
            ClapMenuItem::EndSubmenu,
        ];
        let (rows, actions) = clap_menu_picker_items(&items, &egui::Visuals::dark());
        assert_eq!(
            rows.len(),
            7,
            "the submenu adds a separator, its end nothing"
        );
        assert_eq!(
            actions,
            [None, Some(7), None, None, None, None, Some(9)],
            "Title, Reset, Greyed, separator, separator + More, Oversample"
        );
        let (rows, actions) = clap_menu_picker_items(&[], &egui::Visuals::dark());
        assert_eq!((rows.len(), actions), (1, vec![None]), "the empty note");
    }

    /// One frame of a wrapper bar with the slot's header knob flush right on
    /// `layer`; the bar's and the knob's rects.
    fn knob_bar_frame(
        ctx: &egui::Context,
        slot: &effects::EffectSlot,
        layer: BarLayer,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::Rect) {
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        let _ = ctx.run(
            egui::RawInput {
                // The held modifiers are the ones the test's click carries.
                modifiers: events
                    .iter()
                    .find_map(|e| match e {
                        egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                        _ => None,
                    })
                    .unwrap_or_default(),
                events,
                ..Default::default()
            },
            |ctx| {
                let bar = wrapper_bar_panel(ctx, "bar").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Tabs");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            draw_header_knob(ui, slot, None, layer)
                        })
                        .inner
                    })
                    .inner
                });
                rects = (bar.response.rect, bar.inner.expect("a Mix knob"));
            },
        );
        rects
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }
    }

    fn shift_right_click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        let mut events = right_click(pos, pressed);
        if let Some(egui::Event::PointerButton { modifiers, .. }) = events.last_mut() {
            *modifiers = egui::Modifiers::SHIFT;
        }
        events
    }

    /// Above a docked GUI the Mix knob's type-in box opens inside the bar, left
    /// of the knob, straight from the right-click (no room for the menu
    /// there), and a typed value with Enter sets the control; otherwise a
    /// Shift+right-click opens the knob's menu and its "Type value" opens the
    /// box below the knob.
    #[test]
    fn the_header_knob_s_type_in_box_stays_in_the_bar_above_a_docked_gui() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let edit_area = egui::Id::new(("header_knob", slot.id)).with("edit_area");
        let ctx = crate::fonts::context();
        let (bar, knob) = knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        for pressed in [true, false] {
            knob_bar_frame(&ctx, &slot, DOCKED, right_click(knob.center(), pressed));
        }
        knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        let shown = ctx.memory(|m| m.area_rect(edit_area)).expect("the box");
        assert!(bar.contains_rect(shown), "{shown:?} in {bar:?}");
        assert!(shown.right() <= knob.left(), "left of the knob");
        let mut typing = vec![key(egui::Key::End)];
        typing.extend((0..8).map(|_| key(egui::Key::Backspace)));
        typing.push(egui::Event::Text("40".into()));
        knob_bar_frame(&ctx, &slot, DOCKED, typing);
        knob_bar_frame(&ctx, &slot, DOCKED, vec![key(egui::Key::Enter)]);
        knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        assert!((slot.controls[0].value.get() - 40.0).abs() < 1e-3);

        let ctx = crate::fonts::context();
        let (_, knob) = knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        for pressed in [true, false] {
            knob_bar_frame(
                &ctx,
                &slot,
                BarLayer::Plain,
                shift_right_click(knob.center(), pressed),
            );
        }
        knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        let menu_area = egui::Id::new(("header_knob", slot.id)).with("menu_area");
        let menu = ctx.memory(|m| m.area_rect(menu_area)).expect("the menu");
        assert!(menu.top() >= knob.bottom(), "the menu is below the knob");
        // Its first entry, "Type value", a third of the way down.
        let entry = egui::pos2(menu.left() + 12.0, menu.top() + menu.height() / 6.0);
        for pressed in [true, false] {
            knob_bar_frame(&ctx, &slot, BarLayer::Plain, press(entry, pressed));
        }
        knob_bar_frame(&ctx, &slot, BarLayer::Plain, vec![]);
        let shown = ctx.memory(|m| m.area_rect(edit_area)).expect("the box");
        assert!(shown.top() >= knob.bottom(), "below the knob");
    }

    /// Above a docked GUI the Mix knob's live readout while dragging shows in
    /// the bar, left of the knob.
    #[test]
    fn the_header_knob_s_drag_readout_stays_in_the_bar_above_a_docked_gui() {
        let slot = probe_effect_slot("Fx", probe_controls_from([("Mix", 0.0, 100.0, 50.0)]));
        let readout = egui::Id::new(("header_knob", slot.id)).with("value_popup");
        let ctx = crate::fonts::context();
        let (bar, knob) = knob_bar_frame(&ctx, &slot, DOCKED, vec![]);
        let at = knob.center();
        knob_bar_frame(&ctx, &slot, DOCKED, press(at, true));
        for step in 1..4 {
            let pos = at - egui::vec2(0.0, 4.0 * step as f32);
            knob_bar_frame(&ctx, &slot, DOCKED, vec![egui::Event::PointerMoved(pos)]);
        }
        let shown = ctx.memory(|m| m.area_rect(readout)).expect("the readout");
        assert!(bar.contains_rect(shown), "{shown:?} in {bar:?}");
        assert!(shown.right() <= knob.left(), "left of the knob");
    }
}

#[cfg(test)]
mod chain_power_toggle_tests {
    use super::*;

    #[test]
    fn a_click_on_the_power_toggle_turns_the_chain_off_and_back_on() {
        let ctx = crate::fonts::context();
        let chain = effects::EffectChain::new();
        let frame = |ctx: &egui::Context| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Filters & Effects");
                    chain_power_toggle(ui, &chain, false, None);
                });
            });
        };
        // The pill sits at the row's right end; find it from a first frame.
        let screen = ctx.screen_rect();
        let _ = ctx.run(Default::default(), |ctx| frame(ctx));
        let pos = egui::pos2(screen.right() - 20.0, 12.0);
        let click = |pos: egui::Pos2| {
            for pressed in [true, false] {
                let input = egui::RawInput {
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| frame(ctx));
            }
        };
        assert!(chain.is_enabled());
        click(pos);
        assert!(!chain.is_enabled(), "the first click turns it off");
        click(pos);
        assert!(chain.is_enabled(), "the second turns it on");
    }

    fn toggle_texts(
        ctx: &egui::Context,
        chain: &effects::EffectChain,
        frozen_wet: bool,
    ) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Filters & Effects");
                    chain_power_toggle(ui, chain, frozen_wet, None);
                });
            });
        });
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn a_track_frozen_with_effects_shows_a_snowflake_in_the_toggles_place_and_a_dry_freeze_keeps_the_toggle(
    ) {
        let ctx = crate::fonts::context();
        let chain = effects::EffectChain::new();
        let flake = crate::ui::icons::SNOWFLAKE.to_string();
        let _ = toggle_texts(&ctx, &chain, true);
        assert!(toggle_texts(&ctx, &chain, true).contains(&flake));
        assert!(!toggle_texts(&ctx, &chain, false).contains(&flake));

        // A click where the pill would be does not flip the chain, and the
        // chain's own on/off is not touched by the freeze.
        let pos = egui::pos2(ctx.screen_rect().right() - 20.0, 12.0);
        for pressed in [true, false] {
            let input = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| chain_power_toggle(ui, &chain, true, None));
                });
            });
        }
        assert!(chain.is_enabled());
    }

    /// Every text one frame paints, with the colour it was asked to be drawn in.
    fn texts_with_colors(out: &egui::FullOutput) -> Vec<(String, Vec<egui::Color32>)> {
        fn collect(shape: &egui::Shape, out: &mut Vec<(String, Vec<egui::Color32>)>) {
            match shape {
                egui::Shape::Text(t) => {
                    let mut colors: Vec<egui::Color32> = t
                        .galley
                        .job
                        .sections
                        .iter()
                        .map(|s| s.format.color)
                        .collect();
                    colors.extend(t.override_text_color);
                    out.push((t.galley.text().to_string(), colors));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn the_missing_slot_and_track_name_show_the_warning_and_reason() {
        crate::settings::with_temp_config_home(|| {
            let ctx = crate::fonts::context();
            let warn = ctx.style().visuals.warn_fg_color;
            let mut app = crate::SlimphonicApp::new(ctx.clone(), None, None);
            let idx = app.add_track(crate::InstrumentKind::Sampler);
            let source = crate::plugin_source::PluginSource::clap(
                Path::new("/nowhere/Gone.clap"),
                "gone.plugin",
            );
            let plugin = Arc::new(crate::missing_plugin::MissingPlugin::failed(
                &source,
                "Gone",
                crate::app_undo::RemovedEffect {
                    params: Vec::new(),
                    state: None,
                },
                String::new(),
            ));
            assert!(plugin
                .reason
                .describe()
                .contains("not found at /nowhere/Gone.clap"));
            app.tracks[idx].name = "Lead".to_string();
            app.tracks[idx].slot = crate::InstrumentSlot::Missing {
                plugin: plugin.clone(),
                sample_path: None,
            };
            let chain = effects::EffectChain::new();
            chain.edit(|slots| slots.push(effects::EffectSlot::new_missing(plugin.clone())));
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_effect_chain_ui(
                        ui,
                        &chain,
                        &mut None,
                        egui::Color32::WHITE,
                        None,
                        egui::Rect::EVERYTHING,
                        None,
                        None,
                        false,
                        &[],
                        None,
                    );
                });
            });
            let texts = texts_with_colors(&out);
            let slot_text = |wanted: &str| texts.iter().find(|(t, _)| t == wanted);
            let (_, colors) = slot_text("⚠ Missing").expect("the slot says Missing");
            assert!(colors.contains(&warn), "in the warning colour: {colors:?}");
            assert!(slot_text("⚠ Gone").is_some(), "the slot's name wears the ⚠");

            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    app.draw_central_panel(ctx);
                },
            );
            let texts = texts_with_colors(&out);
            let name = texts
                .iter()
                .find(|(t, _)| t == "⚠ Lead")
                .expect("the track name wears the ⚠");
            assert!(name.1.contains(&warn));
        });
    }
}
