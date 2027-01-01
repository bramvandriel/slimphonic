//! The Generic tab of a plugin wrapper: parameter rows, the value box, the control list, the CLAP parameter and global menus, and the keep-on-one-core row.

use super::*;
use crate::ui::widgets::MenuUntilClosedExt;
use crate::ui::widgets::{drawn, heard_shown, lend, param_click, param_widget, GlowSlot};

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
                    ui.close();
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
                    ui.close();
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

/// The keyboard pane's height under the Generic tab's scroll area.
const KEYBOARD_PANE_HEIGHT: f32 = super::super::sampler_ui::STRIP_HEIGHT;

/// The least height the scroll area keeps in a window too short for the keyboard pane.
const MIN_LIST_HEIGHT: f32 = 40.0;

/// A press-and-hold button that plays `TEST_NOTE` on `track` while held;
/// `held` remembers across frames whether it's sounding.
fn test_note_button(ui: &mut egui::Ui, track: &crate::audio::TrackHandle, held: &mut bool) {
    let button = super::super::widgets::pill_button(ui, "Test Note (hold)");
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
pub(super) type MainThreadCall<'a> =
    &'a dyn Fn(&mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui));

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
pub(super) struct PluginRow<'a> {
    pub(super) index: usize,
    pub(super) call_main: MainThreadCall<'a>,
    pub(super) context_menu: bool,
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
pub(super) const GENERIC_SLIDER_WIDTH: f32 = 120.0;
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
pub(super) fn generic_value_width(ui: &egui::Ui) -> f32 {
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
pub(super) fn value_number_text(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        return format!("{}", v.round());
    }
    let text = format!("{v:.VALUE_MAX_DECIMALS$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `text` fitted to a value box: every decimal run cut to
/// [`VALUE_MAX_DECIMALS`] digits, then anything past
/// [`VALUE_BOX_SAMPLE`]'s length cut with an ellipsis.
pub(super) fn value_box_text(text: &str) -> String {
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

/// A row's value box: a fixed-width `DragField` over `min..=max` (a drag
/// across it spans the range as the rail does), its text from `format`
/// fitted by [`value_box_text`], the whole text on hover when cut; a typed
/// value goes through `parse`. With `step`, the set value lands on a step.
fn value_box(
    ui: &mut egui::Ui,
    (set, shown): (&mut f32, f32),
    (min, max): (f32, f32),
    step: Option<f32>,
    format: &dyn Fn(f64) -> String,
    parse: &dyn Fn(&str) -> Option<f64>,
) -> egui::Response {
    let full = format(f64::from(shown));
    let speed = f64::from((max - min).abs()) / f64::from(GENERIC_SLIDER_WIDTH);
    let size = egui::vec2(generic_value_width(ui), ui.spacing().interact_size.y);
    // `add_sized`, with the field's `lend` inside the ui it makes.
    let layout = egui::Layout::centered_and_justified(ui.layout().main_dir());
    let mut response = ui
        .allocate_ui_with_layout(size, layout, |ui| {
            lend(ui, set, shown, |ui, value| {
                ui.add(
                    crate::ui::widgets::DragField::new(value)
                        .range(min..=max)
                        .speed(speed)
                        .custom_formatter(|v, _| value_box_text(&format(v)))
                        .custom_parser(parse),
                )
            })
        })
        .inner;
    if let Some(step) = step.filter(|s| *s > 0.0) {
        *set = (min + ((*set - min) / step).round() * step).clamp(min.min(max), max.max(min));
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

/// The row's glow behind the slider handle, at the handle's place on the rail (egui's own
/// geometry: a circle of a 2.5th of the rail's height, inset by its radius).
fn glow_behind_handle(
    glow: GlowSlot,
    ui: &egui::Ui,
    control: &effects::EffectControl,
    rail: &egui::Response,
    value: f32,
) {
    let radius = rail.rect.height() / 2.5;
    let span = (control.max() - control.min()).max(f32::EPSILON);
    let t = ((value - control.min()) / span).clamp(0.0, 1.0);
    let x = egui::lerp(rail.rect.x_range().shrink(radius), t);
    glow.fill(
        ui,
        control,
        egui::pos2(x, rail.rect.center().y),
        radius,
        rail,
    );
}

/// What typed `text` reads as: the plugin's own reading. A bare number is the app's to read
/// only for a parameter that is not stepped: a stepped one's text is the plugin's to accept
/// or refuse ("3" on a choice), and the app must not undo a refusal.
pub(super) fn typed_value(plugin: Option<PluginRow>, stepped: bool, text: &str) -> Option<f64> {
    let mut value = None;
    if let Some(plugin) = plugin {
        (plugin.call_main)(&mut |gui| {
            value = gui.param_value_from_text(plugin.index, text);
        });
    }
    let value = value.map(f64::from);
    if stepped {
        value
    } else {
        value.or_else(|| text.trim().parse().ok())
    }
}

/// A generic panel's row for `control`: its name left-aligned (truncated to the room
/// left), the widget its flags call for (`row_kind`) in a fixed column flush right,
/// committed as a user edit (drag edges latch it user-controlled). With `plugin`, a value
/// shows as the plugin's own text when it gives one (`NativeGui::param_text`), a typed
/// value is read by the plugin (`param_value_from_text`), and a right-click on the row,
/// its name or its widget shows the plugin's `clap.context-menu` for the param.
pub(super) fn generic_control_row(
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
    let stepped = row_kind(control.flags()) == RowKind::Stepped;
    let value_of = |text: &str| typed_value(plugin, stepped, text);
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
                    // Click-sensing for the param menu's right-click; a drag still goes to the row.
                    // The plain grey is set here: a clickable label would take its hover colour.
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&*control.name()).color(theme::plain_text_color()),
                        )
                        .truncate()
                        .sense(egui::Sense::CLICK),
                    )
                },
            )
            .inner;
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
                RowKind::Slider | RowKind::Stepped => {
                    let step = (kind == RowKind::Stepped).then(|| meta.step_size(min, max));
                    param_widget(ui, control, |ui, set, mut shown| {
                        // egui's slider rounds what it is given to a step, and that would
                        // read as an edit: a moved value comes in on a step.
                        if let Some(step) = step.filter(|s| shown != *set && *s > 0.0) {
                            let (min, step) = (f64::from(min), f64::from(step));
                            shown = (min + ((f64::from(shown) - min) / step).round() * step) as f32;
                        }
                        let glow = GlowSlot::reserve(ui);
                        let rail = lend(ui, set, shown, |ui, value| {
                            let slider = egui::Slider::new(value, min..=max).show_value(false); // not a pill: the Generic tab is plain on purpose
                            ui.add(match step {
                                Some(step) => slider.step_by(f64::from(step)),
                                None => slider,
                            })
                        });
                        // The plugin's own text when it has one ("440 Hz"; a VST3 value is
                        // otherwise a bare 0..1), else the number.
                        let has_text = step.is_none() && text_of(shown).is_some();
                        let format = |v: f64| match step {
                            None => has_text
                                .then(|| text_of(v as f32))
                                .flatten()
                                .unwrap_or_else(|| value_number_text(v)),
                            Some(step) => text_of(v as f32).unwrap_or_else(|| {
                                // The step's number: counted from the range's start
                                // when the range is cut into steps.
                                let at = if meta.step_count > 0 {
                                    (v - f64::from(min)) / f64::from(step)
                                } else {
                                    v
                                };
                                format!("{}", at.round())
                            }),
                        };
                        let now = drawn(&rail, *set, shown);
                        glow_behind_handle(glow, ui, control, &rail, now);
                        rail.union(value_box(
                            ui,
                            (set, now),
                            (min, max),
                            step,
                            &format,
                            &value_of,
                        ))
                    })
                }
                RowKind::ReadOnly => {
                    let value = heard_shown(ui, control);
                    let full = text_of(value).unwrap_or_else(|| value_number_text(value.into()));
                    let cut = value_box_text(&full);
                    let label = ui.add(egui::Label::new(&cut).sense(egui::Sense::CLICK));
                    if cut != full {
                        label.on_hover_text(full)
                    } else {
                        label
                    }
                }
                RowKind::Bypass => param_click(
                    ui,
                    control,
                    |ui, shown| bypass_toggle(ui, shown > (min + max) * 0.5),
                    |_| control.on_value(!control.is_on()),
                ),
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
            response.context_menu_until_closed(|ui| {
                clap_param_menu(ui, plugin.index, plugin.call_main)
            });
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
    /// The Generic tab's one scroll area (head rows and parameter list), where
    /// `draw_generic_panel` drew it.
    pub list: Option<egui::Rect>,
}

/// What the Generic tab's head decided this frame, applied by the caller after the frame
/// (it needs `&mut self` beyond the borrowed track or slot).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GenericHeadActions {
    /// "Reload plugin" was clicked.
    pub reload: bool,
    /// The file picked through "Load preset file...", to be handed to the plugin as a dropped
    /// file is.
    pub preset_file: Option<PathBuf>,
    /// The sleep checkbox's new state, if it was toggled.
    pub may_sleep: Option<bool>,
    /// The "Keep on one core" checkbox's new state, if it was toggled.
    pub keep_on_one_core: Option<bool>,
    /// The "Crash protection (sandbox)" checkbox's new state, if it was toggled.
    pub crash_protection: Option<bool>,
    /// The key of the keyboard pane the pointer holds, an instrument's Generic tab only.
    pub held_key: Option<u8>,
}

/// More visible controls than this start with their module headers closed.
pub(super) const MODULES_OPEN_UP_TO: usize = 40;

/// Every control of a generic panel as a `generic_control_row`, hidden
/// ones and those `skip` names left out. A control's index is its
/// identity, so nothing is renumbered. Controls with a `module` sit under
/// a collapsing header per module (after those without one); a plugin
/// that gives none gets a flat list.
pub(super) fn generic_control_list(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    skip: &dyn Fn(usize) -> bool,
    call_main: Option<MainThreadCall>,
    context_menu: bool,
) -> DrawnRows {
    let mut drawn = DrawnRows::default();
    let layout = control_layout(ui.ctx(), controls);
    let shown = |members: &[usize]| members.iter().copied().filter(|&i| !skip(i)).count();
    let visible =
        shown(&layout.plain) + layout.modules.iter().map(|(_, m)| shown(m)).sum::<usize>();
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
    for &i in layout.plain.iter().filter(|&&i| !skip(i)) {
        row(ui, &mut drawn, i);
    }
    // Two panels in one window may share a module name.
    ui.push_id(controls.as_ptr(), |ui| {
        for (module, members) in &layout.modules {
            if shown(members) == 0 {
                continue;
            }
            drawn.headers.push(module.to_string());
            egui::CollapsingHeader::new(&**module)
                .default_open(visible <= MODULES_OPEN_UP_TO)
                .icon(plain_fold_icon)
                .show(ui, |ui| {
                    for &i in members.iter().filter(|&&i| !skip(i)) {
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
pub(super) fn wrapper_bar_global_menu(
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
        bar.context_menu_until_closed(|ui| clap_global_menu(ui, call_main));
        return;
    };
    let popup_id = id.with("overlay_menu");
    let pos_id = popup_id.with("pos");
    if bar.secondary_clicked() {
        if let Some(pos) = bar.interact_pointer_pos() {
            ui.ctx().data_mut(|d| d.insert_temp(pos_id, pos));
            egui::Popup::open_id(ui.ctx(), popup_id);
        }
    }
    if !egui::Popup::is_id_open(ui.ctx(), popup_id) {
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
    let picked = super::super::wrapper_overlay::overlay_list(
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
pub(super) fn clap_menu_picker_items(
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

/// The Generic tab of every wrapper (CLAP or VST3 instrument, CLAP, VST3 or
/// LADSPA effect), all in one vertical scroll area: the facts line, a separator, the Reload
/// button (and an instrument's Test Note button), the sleep checkbox (`may_sleep` is its
/// state; `None` offers none), the one-core and crash-protection rows, `extra_head` (Claim
/// MIDI), a separator, then every parameter as one plain row in parameter order. An
/// instrument's keyboard strip stays fixed under the area. Nothing
/// is matched by name, so the look is the same whatever it wraps; `header_knob`
/// is the control an effect's header already shows. Plain on purpose: every text
/// is the default light grey (`theme::plain_text_color`), only the sliders'
/// handles keep the plugin's accent.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_generic_panel(
    ui: &mut egui::Ui,
    controls: &[effects::EffectControl],
    header_knob: Option<usize>,
    facts: &PluginFacts,
    test_note: Option<(&crate::audio::TrackHandle, &mut bool)>,
    may_sleep: Option<bool>,
    call_main: Option<MainThreadCall>,
    context_menu: bool,
    extra_head: Option<&mut dyn FnMut(&mut egui::Ui)>,
) -> DrawnRows {
    ui.scope(|ui| {
        ui.visuals_mut().override_text_color = Some(theme::plain_text_color());
        let mut head = GenericHeadActions::default();
        let keyboard = test_note.is_some();
        let sounding = test_note
            .as_ref()
            .map_or(0, |(track, _)| track.instrument_readouts().held_keys());
        // One scroll area holds the head rows and the list; an instrument's keyboard pane sits
        // fixed at the foot, so the area takes the height left above it. Not shrunk sideways:
        // the bar stays at the panel's right edge when every module is collapsed.
        let keyboard_reserve = KEYBOARD_PANE_HEIGHT + 2.0 * ui.spacing().item_spacing.y;
        let mut area = egui::ScrollArea::vertical();
        area = if keyboard {
            area.max_height((ui.available_height() - keyboard_reserve).max(MIN_LIST_HEIGHT))
                .auto_shrink([false, false])
        } else {
            area.auto_shrink([false, true])
        };
        let list = area.show(ui, |ui| {
            // `horizontal`, not `horizontal_centered`: the latter claims the whole remaining
            // height for this one row and left nothing for the list (seen live: an empty
            // Generic tab).
            ui.horizontal(|ui| {
                draw_facts_line(ui, facts);
            });
            ui.separator();
            ui.horizontal(|ui| {
                if super::super::widgets::pill_button(ui, "Reload plugin")
                    .on_hover_text(texts::text("plugin.reload"))
                    .clicked()
                {
                    head.reload = true;
                }
                if facts.loads_files {
                    head.preset_file = load_preset_file_pill(ui);
                }
                if let Some((track, held)) = test_note {
                    test_note_button(ui, track, held);
                }
            });
            if let Some(mut checked) = may_sleep {
                if super::super::widgets::checkbox_ui(
                    ui,
                    &mut checked,
                    "May be put to sleep when silent",
                )
                .on_hover_text(texts::text("plugin.sleep_when_silent"))
                .changed()
                {
                    head.may_sleep = Some(checked);
                }
            }
            if let Some(one_core) = facts.one_core {
                head.keep_on_one_core = keep_on_one_core_row(ui, one_core);
            }
            if let Some(running) = facts.sandboxed {
                head.crash_protection = crash_protection_row(ui, running);
                let mut own_window = false;
                if let Some(call) = call_main.filter(|_| running) {
                    call(&mut |gui| own_window = gui.external_window());
                }
                if own_window {
                    ui.weak(texts::text("wrapper.protected_own_window"));
                }
            }
            if let Some(extra_head) = extra_head {
                ui.horizontal(|ui| extra_head(ui));
            }
            ui.separator();
            generic_control_list(
                ui,
                controls,
                &|i| header_knob == Some(i),
                call_main,
                context_menu,
            )
        });
        if keyboard {
            ui.separator();
            // Keys the plugin cannot sound are greyed; they still play when clicked.
            let mut playable = u128::MAX;
            if let Some(call) = call_main {
                call(&mut |gui| playable = gui.playable_keys());
            }
            head.held_key = super::super::widgets::playable_strip(
                ui,
                ui.id().with("generic_keyboard"),
                ui.available_width(),
                playable,
                sounding,
                &|_| None,
            );
        }
        let mut drawn = list.inner;
        drawn.head = head;
        drawn.list = Some(list.inner_rect);
        drawn
    })
    .inner
}

/// The Generic tab's "Load preset file..." pill and the file browser it opens (the Sampler's
/// Browse dialog, `BrowseDialog`); the file picked this frame, if any. Every file is listed:
/// the plugin's own check, through the same path a dropped file takes, says whether it opens
/// it.
fn load_preset_file_pill(ui: &mut egui::Ui) -> Option<PathBuf> {
    let dialog = super::super::widgets::BrowseDialog::new(ui, "load_preset_file");
    let label = format!("Load preset file{}", super::super::icons::ELLIPSIS);
    if super::super::widgets::pill_button(ui, &label)
        .on_hover_text(texts::text("plugin.load_preset_file"))
        .clicked()
    {
        dialog.toggle(ui);
    }
    // Salted with the pill's own id: an instrument's and an effect's windows can each have one open.
    let viewport_id = egui::ViewportId::from_hash_of(("load_preset_file", ui.id()));
    let dir_id = ui.id().with("load_preset_file_dir");
    dialog.show(ui, viewport_id, "Load preset file", |ui| {
        let mut dir = ui
            .memory(|m| m.data.get_temp::<PathBuf>(dir_id))
            .unwrap_or_else(super::super::file_browser::default_sample_browse_dir);
        let picked = super::super::file_browser::draw_file_picker(
            ui,
            &mut dir,
            "load_preset_file_scroll",
            &[],
            |_: &Path| true,
            super::super::icons::INSTRUMENT,
            "Nothing here.",
        );
        ui.memory_mut(|m| m.data.insert_temp(dir_id, dir));
        picked
    })
}

/// The Generic tab's "Keep on one core" checkbox and the built-in verdict under it; the
/// new state if it was toggled. Greyed for a plugin on the built-in list, which
/// unchecking cannot release.
pub(super) fn keep_on_one_core_row(
    ui: &mut egui::Ui,
    one_core: crate::app_tracks::OneCore,
) -> Option<bool> {
    let mut checked = one_core.kept;
    let state = super::super::widgets::WidgetState::active_if(!one_core.listed);
    let changed = super::super::widgets::widget_state_scope(ui, state, |ui| {
        super::super::widgets::checkbox_ui(ui, &mut checked, "Keep on one core")
            .on_hover_text(texts::text("plugin.keep_on_one_core"))
            .changed()
    });
    ui.label(if one_core.listed {
        "Auto: kept on one core (known issue)"
    } else {
        "Auto: may share cores"
    });
    changed.then_some(checked)
}

/// The Generic tab's "Crash protection (sandbox)" checkbox; the new state if it was toggled.
pub(super) fn crash_protection_row(ui: &mut egui::Ui, running: bool) -> Option<bool> {
    let mut checked = running;
    super::super::widgets::checkbox_ui(ui, &mut checked, "Crash protection (sandbox)")
        .on_hover_text(texts::text("plugin.crash_protection"))
        .changed()
        .then_some(checked)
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
