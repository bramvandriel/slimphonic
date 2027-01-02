//! Picker and dialog popups, and the computer-keyboard root/scale picker.

use super::*;

/// The app's layer rule, bottom to top. Same-order layers composite in submission order, so
/// anything that must sit under a popup lives on a lower order, never on the popups' own.
/// - panels: `Order::Background`;
/// - the Mixer's cables and their pluck handles: [`CABLE_ORDER`], above the panels and under
///   every dialog;
/// - dialogs (popups, windows and modal backdrops: [`DIALOG_ORDER`]), pickers, menus and
///   egui's own `ComboBox` lists: `Order::Foreground` (egui opens every `Popup::menu` and
///   `ComboBox` list there, so a dropdown opened from a dialog lands above it by being
///   submitted later). A window left on egui's default `Order::Middle` would paint under the
///   cables: egui draws a bare painter layer after every area of its order;
/// - tooltips, drag ghosts and plugin-window overlays: `Order::Tooltip`.
pub(crate) const DIALOG_ORDER: egui::Order = egui::Order::Foreground;
pub(crate) const CABLE_ORDER: egui::Order = egui::Order::Middle;

/// The one gap between whatever opens a popup (a button, a dropdown, the pointer of a
/// right-click) and the popup, in points; it holds when the popup flips above. Every popup
/// opens through this file, a test keeps `Popup::menu` and its kin out of the rest.
pub(crate) const POPUP_GAP: f32 = 2.0;

/// A pick-one-item popup below `anchor`, in the look of an egui menu:
/// flat, full-width items with a hover highlight and no button frames,
/// exactly as a track's "Change Instrument" submenu. egui's own popup
/// alone draws its items as ordinary framed grey buttons, which every
/// Add menu ("+ Add" under the tracks, the effect chain's "+", an Automation
/// track's connect list) used to look like. `add_contents` draws plain
/// `ui.button`s; the popup closes on any click. `None` while closed.
pub(crate) fn picker_popup<R>(
    popup_id: egui::Id,
    anchor: &egui::Response,
    min_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    picker_popup_with(
        popup_id,
        anchor,
        min_width,
        egui::PopupCloseBehavior::CloseOnClick,
        add_contents,
    )
}

/// `picker_popup` with its own close rule: `CloseOnClickOutside` for a
/// dialog the user browses inside of (the Automation targets dialog).
pub(crate) fn picker_popup_with<R>(
    popup_id: egui::Id,
    anchor: &egui::Response,
    min_width: f32,
    close_behavior: egui::PopupCloseBehavior,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    popup_below(popup_id, anchor, close_behavior, |ui| {
        apply_menu_style(ui.style_mut());
        ui.set_min_width(min_width);
        add_contents(ui)
    })
}

/// A popup under `anchor`, at least as wide as it, open while `popup_id` is open in egui's
/// memory (`egui::Popup::toggle_id` and friends). `None` while closed.
pub(crate) fn popup_below<R>(
    popup_id: egui::Id,
    anchor: &egui::Response,
    close_behavior: egui::PopupCloseBehavior,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    egui::Popup::from_response(anchor)
        .id(popup_id)
        .open_memory(None)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(POPUP_GAP)
        .layout(egui::Layout::top_down_justified(egui::Align::LEFT))
        .width(anchor.rect.width())
        .close_behavior(close_behavior)
        .show(|ui| {
            ui.set_min_width(ui.available_width().min(MENU_MAX_WIDTH));
            one_line_entries(ui);
            add_contents(ui)
        })
        .map(|shown| shown.inner)
}

/// The widest a menu entry grows, in points.
const MENU_MAX_WIDTH: f32 = 480.0;

/// Every entry of the menu `ui` is one line and the menu as wide as its widest entry; past
/// [`MENU_MAX_WIDTH`] an entry is cut with an ellipsis. egui sizes a menu in its first pass
/// with justified layout off; after it the menu keeps the width it found (a cap of 480 would
/// stretch every justified entry to 480). Under the cap entries then `Extend`, so a longer
/// entry than the first pass saw widens the menu one frame later; at the cap they truncate.
fn one_line_entries(ui: &mut egui::Ui) {
    let sizing = ui.is_sizing_pass();
    let available = ui.available_width();
    ui.set_max_width(if sizing {
        MENU_MAX_WIDTH
    } else {
        available.min(MENU_MAX_WIDTH)
    });
    ui.style_mut().wrap_mode = Some(if !sizing && available < MENU_MAX_WIDTH {
        egui::TextWrapMode::Extend
    } else {
        egui::TextWrapMode::Truncate
    });
}

/// `add_contents` run with [`one_line_entries`] applied: what a menu opener shows.
fn one_line<R>(add_contents: impl FnOnce(&mut egui::Ui) -> R) -> impl FnOnce(&mut egui::Ui) -> R {
    move |ui| {
        one_line_entries(ui);
        add_contents(ui)
    }
}

/// Our menus close through `ui.close()` or a click outside, never on any click inside:
/// entries such as Tap, a checkbox or a radio keep the menu open (egui 0.32 closes on every
/// click by default). Submenus inherit this from the menu they hang off.
fn menu_config() -> egui::containers::menu::MenuConfig {
    egui::containers::menu::MenuConfig::new()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// The menu openers with the house close rule ([`menu_config`]).
pub(crate) trait MenuUntilClosedExt {
    /// A right-click menu on this response.
    fn context_menu_until_closed(
        &self,
        add_contents: impl FnOnce(&mut egui::Ui),
    ) -> Option<egui::InnerResponse<()>>;

    /// The menu of a placed item: opened by the right-click that the control scheme gives the
    /// menu (`Controls::rmb_on_item`), never by the one that deletes.
    fn item_menu_until_closed(
        &self,
        add_contents: impl FnOnce(&mut egui::Ui),
    ) -> Option<egui::InnerResponse<()>>;
}

impl MenuUntilClosedExt for egui::Response {
    fn context_menu_until_closed(
        &self,
        add_contents: impl FnOnce(&mut egui::Ui),
    ) -> Option<egui::InnerResponse<()>> {
        let config = menu_config();
        egui::Popup::context_menu(self)
            .close_behavior(config.close_behavior)
            .gap(POPUP_GAP)
            .show(one_line(add_contents))
    }

    fn item_menu_until_closed(
        &self,
        add_contents: impl FnOnce(&mut egui::Ui),
    ) -> Option<egui::InnerResponse<()>> {
        let open = if self.secondary_clicked() {
            let mods = self.ctx.input(|i| i.modifiers);
            let menu = crate::controls::current().rmb_on_item(&mods);
            Some(egui::SetOpenCommand::Bool(
                menu == crate::controls::RmbAction::Menu,
            ))
        } else if self.clicked() {
            Some(egui::SetOpenCommand::Bool(false))
        } else {
            None
        };
        egui::Popup::context_menu(self)
            .close_behavior(menu_config().close_behavior)
            .gap(POPUP_GAP)
            .open_memory(open)
            .show(one_line(add_contents))
    }
}

/// A submenu inside a menu, inheriting the house close rule. It carries the Browser folders'
/// triangle: egui's own "⏵" is a glyph our fonts lack and shows as a box.
pub(crate) fn submenu<'a, R>(
    ui: &mut egui::Ui,
    label: impl egui::IntoAtoms<'a>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    // not a pill: the submenu entry of a menu
    let button = egui::Button::new(label).right_text(crate::ui::icons::FOLD_CLOSED);
    let (response, inner) =
        egui::containers::menu::SubMenuButton::from_button(button).ui(ui, add_contents);
    egui::InnerResponse::new(inner.map(|i| i.inner), response)
}

/// A button that opens a menu below it, with the house close rule. For a submenu inside a
/// menu use [`submenu`].
pub(crate) fn menu_button_until_closed<R>(
    ui: &mut egui::Ui,
    atoms: impl for<'a> egui::IntoAtoms<'a>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    // egui's `MenuButton` has no gap, so its button and menu are built here.
    // not a pill: the button of egui's own `MenuButton`, which it replaces
    let response = ui.add(egui::Button::new(atoms));
    let config = menu_config();
    let inner = egui::Popup::menu(&response)
        .close_behavior(config.close_behavior)
        .style(config.style.clone())
        .gap(POPUP_GAP)
        .info(
            egui::UiStackInfo::new(egui::UiKind::Menu)
                .with_tag_value(egui::containers::menu::MenuConfig::MENU_CONFIG_TAG, config),
        )
        .show(one_line(add_contents));
    egui::InnerResponse::new(inner.map(|i| i.inner), response)
}

/// Keeps `popup_id` open for another frame. egui drops an open popup that nothing kept alive
/// for a frame; `egui::Popup::show` does it itself, a popup drawn by our own `Area` calls this.
pub(crate) fn keep_popup_open(ctx: &egui::Context, popup_id: egui::Id) {
    #[allow(deprecated)] // egui has no other keep-alive for a popup it does not draw
    ctx.memory_mut(|m| m.keep_popup_open(popup_id));
}

/// What a [`dropdown`] shows and how wide it is.
pub(crate) struct DropdownOpts {
    /// The closed box's width; its content's own width when `None`.
    pub width: Option<f32>,
    /// Cut a name that no longer fits with an ellipsis instead of growing the box.
    pub truncate: bool,
    pub selected_text: String,
    /// Its label in the panel's accent: the dropdown is "on", as a lit pill
    /// is (the Triadic Synth's LFO -> Osc rows).
    pub lit: bool,
    /// Its label in this colour (a track's colour, a warning); `lit` wins.
    pub color: Option<egui::Color32>,
    /// The box's widget id, so keyboard focus survives widgets appearing before it; the next
    /// automatic id when `None`.
    pub id: Option<egui::Id>,
    /// The open list shows every entry instead of scrolling past the usual height.
    pub whole_list: bool,
}

impl DropdownOpts {
    pub(crate) fn new(selected_text: impl Into<String>) -> Self {
        Self {
            whole_list: false,
            id: None,
            width: None,
            truncate: false,
            selected_text: selected_text.into(),
            lit: false,
            color: None,
        }
    }

    pub(crate) fn color(mut self, color: Option<egui::Color32>) -> Self {
        self.color = color;
        self
    }

    pub(crate) fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub(crate) fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    pub(crate) fn whole_list(mut self) -> Self {
        self.whole_list = true;
        self
    }
}

/// Every dropdown in the app, drawn as the Top menu's are: a flat [`flat_field`] with no
/// outline, a corner square on hover, the pill's rounding, and an arrow in the darkest
/// grey that always points down (egui's own turns up whenever the list would open above
/// the box), so the chosen value stands out.
pub(crate) fn dropdown<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    opts: DropdownOpts,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    ui.scope(|ui| {
        // The caller's accent, before a plugin panel's dropdown takes the
        // DAW's visuals.
        let accent = ui.visuals().selection.bg_fill;
        if crate::theme::is_plugin_panel(ui.visuals()) {
            // The accent and the panel fills are for the panel's knobs; a dropdown reads as
            // the DAW's own, only tighter.
            *ui.visuals_mut() = crate::theme::daw_visuals();
            let spacing = ui.spacing_mut();
            spacing.button_padding.x = spacing.button_padding.x.min(PLUGIN_DROPDOWN_PAD_X);
            spacing.button_padding.y = 0.0;
            spacing.interact_size.y = PLUGIN_DROPDOWN_HEIGHT;
        }
        let (font, pad, icon_room) = label_metrics(ui);
        let natural = text_size(ui, &opts.selected_text, &font).x;
        let box_id = ui.make_persistent_id(id_salt);
        let popup_id = box_id.with("popup");
        let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        // A box given a width still grows to show its text, unless it is to truncate it.
        let fits = natural + 2.0 * pad + icon_room;
        let width = match opts.width {
            Some(w) if opts.truncate => w,
            Some(w) => w.max(fits),
            None => fits,
        };
        // `lit` means the caller's accent, which a plugin panel's visuals replaced above.
        let color = if opts.lit { Some(accent) } else { opts.color };
        let face = DropdownOpts {
            id: Some(box_id),
            width: Some(width),
            lit: false,
            color,
            ..opts
        };
        let whole_list = face.whole_list;
        let response = dropdown_face(ui, face, open);
        let inner = egui::Popup::menu(&response)
            .id(popup_id)
            .width(response.rect.width())
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .gap(POPUP_GAP)
            .show(|ui| {
                ui.set_min_width(ui.available_width());
                // The box is often narrower than its entries: they widen the list.
                one_line_entries(ui);
                egui::ScrollArea::vertical()
                    .max_height(if whole_list {
                        f32::INFINITY
                    } else {
                        ui.spacing().combo_height
                    })
                    .show(ui, add_contents)
                    .inner
            })
            .map(|r| r.inner);
        egui::InnerResponse::new(inner, response)
    })
    .inner
}

/// The closed box width that shows the widest of `labels` in full, in `ui`'s style (a plugin
/// panel's tighter padding included): one width whatever is picked, so the line never shifts.
pub(crate) fn dropdown_width_for<'a>(
    ui: &egui::Ui,
    labels: impl IntoIterator<Item = &'a str>,
) -> f32 {
    let (font, pad, icon_room) = label_metrics(ui);
    let pad = if crate::theme::is_plugin_panel(ui.visuals()) {
        pad.min(PLUGIN_DROPDOWN_PAD_X)
    } else {
        pad
    };
    let widest = labels
        .into_iter()
        .map(|label| text_size(ui, label, &font).x)
        .fold(0.0, f32::max);
    (widest + 2.0 * pad + icon_room).ceil()
}

/// The label's font, the box's left padding and the arrow's room: what sizes a dropdown.
fn label_metrics(ui: &egui::Ui) -> (egui::FontId, f32, f32) {
    let spacing = ui.spacing();
    (
        egui::TextStyle::Button.resolve(ui.style()),
        spacing.button_padding.x,
        spacing.icon_width + spacing.icon_spacing,
    )
}

fn text_size(ui: &egui::Ui, text: &str, font: &egui::FontId) -> egui::Vec2 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
        .size()
}

/// A closed dropdown's label over its box `response.rect`: centred in the whole box while it
/// fits clear of the arrow on both sides, else in the room left of the arrow, so a label the
/// box was sized for never loses letters.
fn paint_dropdown_label(
    ui: &egui::Ui,
    response: &egui::Response,
    opts: &DropdownOpts,
    accent: egui::Color32,
) {
    let (font, pad, icon_room) = label_metrics(ui);
    let rect = response.rect;
    // The room egui's own label had: between the left padding and the arrow.
    let text_area = egui::Rect::from_min_max(
        rect.min + egui::vec2(pad, 0.0),
        rect.max - egui::vec2(pad + icon_room, 0.0),
    );
    let text_color = if opts.lit {
        accent
    } else {
        opts.color
            .unwrap_or_else(|| ui.style().interact(response).text_color())
    };
    let mut job =
        egui::text::LayoutJob::simple_singleline(opts.selected_text.clone(), font, text_color);
    if opts.truncate {
        job.wrap = egui::text::TextWrapping::truncate_at_width(text_area.width().max(1.0));
    }
    let galley = ui.painter().layout_job(job);
    let centred_room = rect.width() - 2.0 * (pad + icon_room);
    let area = if galley.size().x <= centred_room {
        rect
    } else {
        text_area
    };
    let at = egui::Align2::CENTER_CENTER.align_size_within_rect(galley.size(), area);
    ui.painter()
        .with_clip_rect(rect)
        .galley(at.min, galley, egui::Color32::PLACEHOLDER);
}

/// A [`dropdown`]'s closed box as a plain button, for a list the caller opens itself (the
/// wrapper bar's overlay pickers): the same flat field, centred label and flat down arrow,
/// lit while the list is `open`. The caller toggles its list on the returned click.
pub(crate) fn dropdown_face(ui: &mut egui::Ui, opts: DropdownOpts, open: bool) -> egui::Response {
    let accent = ui.visuals().selection.bg_fill;
    let (font, pad, icon_room) = label_metrics(ui);
    let text = text_size(ui, &opts.selected_text, &font);
    let width = opts.width.unwrap_or(text.x + 2.0 * pad + icon_room);
    // The height egui's own combo box had, so no row moves.
    let spacing = ui.spacing();
    let height = (text.y.max(spacing.icon_width) + 2.0 * spacing.button_padding.y)
        .max(spacing.interact_size.y);
    let response = super::flat_field(ui, |ui| {
        let (auto_id, rect) = ui.allocate_space(egui::vec2(width, height));
        let id = opts.id.unwrap_or(auto_id);
        let response = ui.interact(rect, id, egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::ComboBox,
                ui.is_enabled(),
                &opts.selected_text,
            )
        });
        if ui.is_rect_visible(rect) {
            let visuals = if open {
                ui.visuals().widgets.open
            } else {
                *ui.style().interact(&response)
            };
            ui.painter().rect(
                rect.expand(visuals.expansion),
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
            let inner = rect.shrink2(ui.spacing().button_padding);
            let icon = egui::Vec2::splat(ui.spacing().icon_width);
            let icon_rect = egui::Align2::RIGHT_CENTER.align_size_within_rect(icon, inner);
            paint_flat_down_triangle(ui, icon_rect, &visuals, open);
        }
        response
    });
    if ui.is_rect_visible(response.rect) {
        paint_dropdown_label(ui, &response, &opts, accent);
    }
    response
}

/// A plugin panel's dropdown is tighter than the DAW's: the panels pack a dropdown into a
/// knob row (the Groovebox Mode column, a Schrittmacher row) where the DAW's roomy padding
/// and 18 pt height would crowd its neighbours.
const PLUGIN_DROPDOWN_PAD_X: f32 = 3.0;
const PLUGIN_DROPDOWN_HEIGHT: f32 = 16.0;

fn paint_flat_down_triangle(
    ui: &egui::Ui,
    rect: egui::Rect,
    _visuals: &egui::style::WidgetVisuals,
    _is_open: bool,
) {
    let rect = egui::Rect::from_center_size(
        rect.center(),
        egui::vec2(rect.width() * 0.7, rect.height() * 0.45),
    );
    ui.painter().add(egui::Shape::convex_polygon(
        vec![rect.left_top(), rect.right_top(), rect.center_bottom()],
        crate::theme::palette().daw_window_fill,
        egui::Stroke::NONE,
    ));
}

/// A menu placed by hand `POPUP_GAP` below `pos` (where a right-click landed), in the menu
/// frame and style. Close it when [`menu_dismissed`] says so for the returned rect.
pub(crate) fn menu_at_point<R>(
    ctx: &egui::Context,
    id: egui::Id,
    pos: egui::Pos2,
    min_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos + egui::vec2(0.0, POPUP_GAP))
        .show(ctx, |ui| {
            egui::Frame::menu(ui.style())
                .show(ui, |ui| {
                    apply_menu_style(ui.style_mut());
                    ui.set_min_width(min_width);
                    add_contents(ui)
                })
                .inner
        })
}

/// Whether a press outside `menu_rect` or Escape closes a menu drawn there.
pub(crate) fn menu_dismissed(ctx: &egui::Context, menu_rect: egui::Rect) -> bool {
    let (pressed_outside, escape) = ctx.input(|i| {
        let outside = i
            .pointer
            .interact_pos()
            .is_some_and(|p| !menu_rect.contains(p));
        (
            i.pointer.any_pressed() && outside,
            i.key_pressed(egui::Key::Escape),
        )
    });
    pressed_outside || escape
}

/// egui's own (private) menu style, so a picker's items read as menu
/// entries rather than buttons.
pub(crate) fn apply_menu_style(style: &mut egui::Style) {
    style.spacing.button_padding = egui::vec2(2.0, 0.0);
    style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
}

/// A popup's title: strong text over a separator.
pub(crate) fn popup_title(ui: &mut egui::Ui, text: &str) {
    ui.strong(text);
    ui.separator();
}

/// A self-contained dialog popup below `anchor`, for content that may
/// itself open another `egui`-managed popup (a `ComboBox`, in
/// practice). `egui::Memory` only ever tracks ONE open popup globally
/// (`Memory::popup: Option<Id>`, "only one can be open at a time" per
/// its own doc comment) — `picker_popup_with` above is built on that
/// single slot (via `popup_below`), so a `ComboBox` opening
/// its own dropdown *inside* a `picker_popup_with` dialog steals the
/// slot out from under the dialog itself, and the whole dialog vanishes
/// the instant that inner dropdown opens (reported live: TriadicSynth's
/// Save dialog's own Category dropdown "closes the entire Save
/// dialog"). This owns its open/closed state itself (`open: &mut bool`,
/// the caller's own persisted flag, e.g. a `ui.memory().data` bool) and
/// detects a click outside itself directly, rather than through `Memory
/// ::open_popup`/`is_popup_open`/`close_popup` — so nothing a nested
/// `ComboBox` does can ever close this dialog by accident. `None` only
/// while `*open` is already false; unlike `picker_popup_with` this never
/// closes itself mid-call before `add_contents` runs, so a caller can
/// rely on `add_contents` having drawn exactly when this returns `Some`.
pub(crate) fn dialog_popup_with<R>(
    ui: &egui::Ui,
    id: egui::Id,
    open: &mut bool,
    anchor: &egui::Response,
    min_width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    if !*open {
        return None;
    }
    // Before `add_contents`: a nested combo closes its own popup in the
    // frame its option is clicked, so checked only afterwards, that click
    // (on a dropdown hanging outside this dialog) would close the dialog.
    let nested_popup_was_open = egui::Popup::is_any_open(ui.ctx());
    let area = egui::Area::new(id)
        .kind(egui::UiKind::Popup)
        .order(DIALOG_ORDER)
        .fixed_pos(anchor.rect.left_bottom() + egui::vec2(0.0, POPUP_GAP))
        .default_width(min_width)
        .pivot(egui::Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .show(ui, |ui| {
                    let style = ui.style_mut();
                    style.spacing.button_padding = egui::vec2(2.0, 0.0);
                    style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
                    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
                    style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                    ui.set_min_width(min_width);
                    add_contents(ui)
                })
                .inner
        });

    let escape = ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
    let clicked_outside = ui.ctx().input(|i| i.pointer.any_click())
        && ui
            .ctx()
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| !area.response.rect.contains(p) && !anchor.rect.contains(p));
    // A `ComboBox` (or anything else built on the same single-slot
    // popup system) opened somewhere inside `add_contents` this frame
    // steals `Memory`'s one global popup slot; skip the outside-click
    // check while that's the case, since its own dropdown commonly
    // extends past this dialog's own rect, and a click inside IT would
    // otherwise read as "outside" this dialog and close it too.
    let nested_popup_open = nested_popup_was_open || egui::Popup::is_any_open(ui.ctx());
    if !nested_popup_open && (escape || clicked_outside) {
        *open = false;
    }
    Some(area.inner)
}

// Computer-keyboard-as-MIDI root/scale picker
// (`plans/20260923.ComputerKeyboardAsMidi.md`).

const SCALE_KEYBOARD_WHITE_KEY_PC: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
const SCALE_KEYBOARD_BLACK_KEY_PC: [i32; 5] = [1, 3, 6, 8, 10];
/// Column position (in white-key units) of each black key, left to
/// right -- the two gaps (after index 2 and after index 6) are the
/// real E/F and B/C piano gaps, not evenly spaced.
const SCALE_KEYBOARD_BLACK_KEY_COLS: [f32; 5] = [0.5, 1.5, 3.5, 4.5, 5.5];
const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// One octave of a real piano drawn as uniformly-sized circles, on top
/// of an ordinary `egui::Button`'s own chrome (its grey-pill fill and
/// hover/press states, the same as every other top-bar button, "Audio"
/// included) rather than a hand-painted background -- only the circles
/// themselves are custom-drawn. White fill = the root, accent fill =
/// another note in the scale, outline only (transparent fill) = not in
/// the scale. The root's dot sits at wherever that pitch class actually
/// falls on the drawn keyboard (root D highlights the second white
/// key); the keyboard shape itself never rearranges. The whole button
/// is a single click target -- the 12 circles are painted, never laid
/// out as separate widgets, so nothing about them is individually
/// clickable.
fn scale_keyboard_icon(
    ui: &mut egui::Ui,
    root: u8,
    scale: crate::computer_keyboard::KeyboardScale,
) -> egui::Response {
    let width = 58.0;
    // The same height egui gives any other default single-line button
    // in this context (e.g. "Audio") -- not a fixed guess, so it always
    // matches, theme changes included.
    let height = ui.spacing().interact_size.y;
    // Fully transparent rather than a solid fill: a nice hitbox with no
    // extra visual clutter at this small a size (requested live after
    // an intermediate black-fill pass).
    let response = ui.add_sized(
        [width, height],
        // not a pill: the hit area of a painted key picker
        egui::Button::new("").fill(egui::Color32::TRANSPARENT),
    );
    if ui.is_rect_visible(response.rect) {
        let rect = response.rect;
        let painter = ui.painter();
        let accent = ui.visuals().selection.bg_fill;
        let outline = ui.visuals().text_color();
        let steps = scale.steps(root);
        let key_color = |pc: i32| {
            if (pc - root as i32).rem_euclid(12) == 0 {
                egui::Color32::WHITE
            } else if steps.contains(pc as u8) {
                accent
            } else {
                egui::Color32::TRANSPARENT
            }
        };
        // Both rows share one radius (a row-dependent radius read as
        // "not all circles are the same size"), a bit smaller than the
        // first pass. Each row is pushed to its own extreme instead of
        // huddling near center: the black-key row's top pixels touch
        // the button's own top edge, the white-key row's bottom pixels
        // touch its bottom edge.
        let r = (height * 0.16).min(width / 7.0 * 0.36);
        // A further 1px inward from each edge (requested live) -- the
        // black-key row now sits a shade below the button's own top
        // edge, the white-key row a shade above its bottom edge.
        let white_cy = rect.bottom() - r - 3.0;
        let black_cy = rect.top() + r + 1.0;
        for (i, &pc) in SCALE_KEYBOARD_WHITE_KEY_PC.iter().enumerate() {
            let cx = rect.left() + (i as f32 + 0.5) * rect.width() / 7.0;
            painter.circle(
                egui::pos2(cx, white_cy),
                r,
                key_color(pc),
                egui::Stroke::new(1.0_f32, outline),
            );
        }
        for (i, &pc) in SCALE_KEYBOARD_BLACK_KEY_PC.iter().enumerate() {
            let cx = rect.left() + (SCALE_KEYBOARD_BLACK_KEY_COLS[i] + 0.5) * rect.width() / 7.0;
            painter.circle(
                egui::pos2(cx, black_cy),
                r,
                key_color(pc),
                egui::Stroke::new(1.0_f32, outline),
            );
        }
    }
    response
}

/// The icon above plus its picker popup: a root-note "options list" (12
/// plain selectable buttons, immediate write) and a scale `ComboBox`
/// (`KeyboardScale::ALL`, immediate write) -- both changes are visible
/// at once through the icon's own live-redrawn colors, the same way a
/// knob's paint always reflects its control's current value. Built on
/// `dialog_popup_with` specifically because the scale `ComboBox` must
/// live safely inside this dialog without stealing `egui::Memory`'s
/// single popup slot out from under it (see that function's own doc
/// comment).
pub(crate) fn scale_keyboard_picker_button(
    ui: &mut egui::Ui,
    layout: &mut crate::computer_keyboard::KeyboardLayout,
) -> egui::Response {
    let response = scale_keyboard_icon(ui, layout.root, layout.scale);
    let response = response.on_hover_text(crate::texts::text("top_menu.keyboard_layout"));
    let open_id = response.id.with("scale_keyboard_popup_open");
    let mut open: bool = ui.memory(|m| m.data.get_temp(open_id)).unwrap_or(false);
    if response.clicked() {
        open = !open;
    }
    dialog_popup_with(
        ui,
        response.id.with("scale_keyboard_popup"),
        &mut open,
        &response,
        200.0,
        |ui| {
            ui.label("Root note");
            ui.horizontal_wrapped(|ui| {
                for (i, name) in NOTE_NAMES.iter().enumerate() {
                    if ui.selectable_label(layout.root == i as u8, *name).clicked() {
                        layout.root = i as u8;
                    }
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.label("Octave");
            ui.horizontal(|ui| {
                for octave in crate::computer_keyboard::KeyboardLayout::MIN_OCTAVE
                    ..=crate::computer_keyboard::KeyboardLayout::MAX_OCTAVE
                {
                    if ui
                        .selectable_label(layout.low_octave == octave, octave.to_string())
                        .on_hover_text(crate::texts::text("top_menu.keyboard_octave"))
                        .clicked()
                    {
                        layout.set_low_octave(octave);
                    }
                }
            });
            ui.add_space(4.0);
            ui.separator();
            // Inline pills, not a ComboBox inside a dialog popup (lesson 6).
            ui.horizontal(|ui| {
                use crate::computer_keyboard::NoteSpelling;
                ui.label("Note names:");
                let width = pill_width_for(ui, &["Default", "By key"]);
                if button_pill(ui, "Default", layout.spelling == NoteSpelling::Plain, width)
                    .on_hover_text(crate::texts::text("top_menu.keyboard_names_plain"))
                    .clicked()
                {
                    layout.spelling = NoteSpelling::Plain;
                }
                if button_pill(ui, "By key", layout.spelling == NoteSpelling::ByKey, width)
                    .on_hover_text(crate::texts::text("top_menu.keyboard_names_by_key"))
                    .clicked()
                {
                    layout.spelling = NoteSpelling::ByKey;
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.label("Scale");
            egui::Grid::new(response.id.with("scale_keyboard_scale_grid"))
                .num_columns(2)
                .show(ui, |ui| {
                    for (i, candidate) in crate::computer_keyboard::KeyboardScale::ALL
                        .into_iter()
                        .enumerate()
                    {
                        if ui
                            .selectable_label(layout.scale == candidate, candidate.name())
                            .clicked()
                        {
                            layout.scale = candidate;
                        }
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    response
}

/// What a dialog window's frame returned, and whether the user asked to close it.
pub(crate) struct DialogOutcome<R> {
    pub(crate) value: R,
    /// The window's close button or Escape. A content closure that must see Escape first (an
    /// open popup, a field being edited) consumes the key before it returns.
    pub(crate) close: bool,
}

/// The shell every dialog that opens in its own OS window is drawn through, so they all close
/// alike. `builder` carries the title, size and placement; `content` fills the window.
pub(crate) fn dialog_viewport<R>(
    ctx: &egui::Context,
    id: egui::ViewportId,
    builder: egui::ViewportBuilder,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> DialogOutcome<R> {
    let mut content = Some(content);
    let mut value = None;
    let close = ctx.show_viewport_immediate(id, builder, |ui, _class| {
        let ctx = ui.ctx().clone();
        super::note_misdrop(&ctx);
        // egui takes the keyboard from a text field at the frame's start when Escape is down, so
        // by the time the content has run the field is already gone: what the last frame ended
        // with says whether this Escape was the field's.
        let typing_key = egui::Id::new(("dialog_was_typing", id));
        let was_typing = ctx
            .data(|d| d.get_temp::<bool>(typing_key))
            .unwrap_or(false);
        value = content.take().map(|content| content(ui));
        let typing = ctx.egui_wants_keyboard_input();
        ctx.data_mut(|d| d.insert_temp(typing_key, typing));
        ctx.input(|i| {
            i.viewport().close_requested() || (i.key_pressed(egui::Key::Escape) && !was_typing)
        })
    });
    DialogOutcome {
        value: value.expect("an immediate viewport draws once"),
        close,
    }
}

/// The size a `BrowseDialog` window opens at.
const BROWSE_DIALOG_SIZE: egui::Vec2 = egui::vec2(380.0, 520.0);

/// A small dialog in its own OS window, opened from a button in a plugin
/// editor (a same-window popup can't grow past a short editor window).
/// Its open flag and where it opens live in egui memory
/// under one key, since a plugin panel has no app state of its own. It
/// stays above the editor that opened it (`AlwaysOnTop`) and opens at the
/// click that opened it, kept on screen.
#[derive(Clone)]
pub(crate) struct BrowseDialog {
    id: egui::Id,
}

impl BrowseDialog {
    pub(crate) fn new(ui: &egui::Ui, key: impl std::hash::Hash) -> Self {
        Self {
            id: ui.id().with(("browse_dialog", key)),
        }
    }

    /// A dialog whose state lives under `id`, for a panel that reaches it
    /// from more than one `Ui`.
    pub(crate) fn at(id: egui::Id) -> Self {
        Self { id }
    }

    pub(crate) fn is_open(&self, ui: &egui::Ui) -> bool {
        ui.memory(|m| m.data.get_temp::<bool>(self.id.with("open")))
            .unwrap_or(false)
    }

    /// Opens or closes the dialog; opening records the click's screen
    /// position as where it appears.
    pub(crate) fn toggle(&self, ui: &egui::Ui) {
        let open = !self.is_open(ui);
        if open {
            let pos = ui.ctx().input(|i| {
                let local = i.pointer.interact_pos().or_else(|| i.pointer.hover_pos())?;
                dialog_top_left(local, i.viewport(), BROWSE_DIALOG_SIZE)
            });
            if let Some(pos) = pos {
                ui.memory_mut(|m| m.data.insert_temp(self.id.with("pos"), pos));
            }
        }
        ui.memory_mut(|m| m.data.insert_temp(self.id.with("open"), open));
    }

    /// Draws the dialog's window titled `title` while it's open, with
    /// `add` as its content; `add` returns `Some` once the dialog is done
    /// (a file picked), which closes it, as does closing the window.
    pub(crate) fn show<R>(
        &self,
        ui: &egui::Ui,
        viewport_id: egui::ViewportId,
        title: &str,
        add: impl FnOnce(&mut egui::Ui) -> Option<R>,
    ) -> Option<R> {
        if !self.is_open(ui) {
            return None;
        }
        // Created visible: see WindowPlacements::place.
        let mut builder = egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(BROWSE_DIALOG_SIZE)
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
        if let Some(pos) = ui.memory(|m| m.data.get_temp::<egui::Pos2>(self.id.with("pos"))) {
            builder = builder.with_position(pos);
        }
        let outcome = dialog_viewport(ui.ctx(), viewport_id, builder, |ui| {
            egui::CentralPanel::default().show_inside(ui, add).inner
        });
        let done = outcome.value;
        if done.is_some() || outcome.close {
            ui.memory_mut(|m| m.data.insert_temp(self.id.with("open"), false));
        }
        done
    }
}

/// Where a dialog `size` big opens for a click at `local` in the window
/// `viewport` describes: the click in screen space, kept on that window's
/// monitor. `local` is relative to the window's content, so the origin is
/// its inner rect (the outer one includes the title bar).
fn dialog_top_left(
    local: egui::Pos2,
    viewport: &egui::ViewportInfo,
    size: egui::Vec2,
) -> Option<egui::Pos2> {
    let origin = viewport.inner_rect?.min;
    let pos = origin + local.to_vec2();
    let Some(monitor_size) = viewport.monitor_size else {
        return Some(pos);
    };
    let window = viewport.outer_rect?;
    let monitor = crate::ui::window_placement::monitor_rect(monitor_size, window);
    Some(crate::ui::window_placement::clamp_on_screen(
        pos, size, monitor,
    ))
}

/// Width of a confirm modal's text, bounded so the window sizes to it
/// rather than to the screen (`StyleGuideAndTips.md` section 1).
const CONFIRM_MODAL_WIDTH: f32 = 380.0;

/// The one shell of every modal: a dimmed full-screen backdrop and a centred, fixed `Window`
/// the caller fills with `.show(ctx, ..)`. The backdrop is painted only (not interactable), so
/// a click can never raise it over its dialog; what lies beneath is made inert by egui's modal
/// layer (`Memory::set_modal_layer`: no layer under the window takes a click, scroll or focus,
/// while dropdowns and popups opened later, which sit above it, still work). Two stacked modals:
/// the one shown last, which lies higher, answers. A click outside changes nothing.
pub(crate) fn modal_window(
    ctx: &egui::Context,
    id: egui::Id,
    title: impl Into<egui::WidgetText>,
) -> egui::Window<'static> {
    // The open plugin editor stops staying on top meanwhile.
    crate::ui::window_placement::note_modal_dialog(ctx);
    let screen = ctx.content_rect();
    egui::Area::new(id.with("backdrop"))
        .order(DIALOG_ORDER)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(140));
        });
    let layer = egui::LayerId::new(DIALOG_ORDER, id);
    ctx.memory_mut(|m| m.set_modal_layer(layer));
    egui::Window::new(title)
        .id(id)
        .order(DIALOG_ORDER)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
}

/// A question as a modal: a centered window titled `title` over a
/// backdrop that swallows clicks, so nothing behind it can be used until
/// it's answered. `buttons` left to right; returns the index of the one
/// clicked, `cancel` for Escape, `None` while it's still open. Every
/// "are you sure" in the main window goes through this.
pub(crate) fn confirm_modal(
    ctx: &egui::Context,
    title: &str,
    message: &str,
    buttons: &[&str],
    cancel: usize,
) -> Option<usize> {
    confirm_modal_with(ctx, title, message, buttons, cancel, |_| {})
}

/// `confirm_modal` with `extra` drawn between the message and the buttons (a link).
pub(crate) fn confirm_modal_with(
    ctx: &egui::Context,
    title: &str,
    message: &str,
    buttons: &[&str],
    cancel: usize,
    extra: impl FnOnce(&mut egui::Ui),
) -> Option<usize> {
    let mut answer = None;
    modal_window(ctx, egui::Id::new(("confirm_modal", title)), title).show(ctx, |ui| {
        ui.set_max_width(CONFIRM_MODAL_WIDTH);
        ui.label(message);
        extra(ui);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (i, label) in buttons.iter().enumerate() {
                if pill_button(ui, label).clicked() {
                    answer = Some(i);
                }
            }
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        answer = Some(cancel);
    }
    answer
}

#[cfg(test)]
mod browse_dialog_tests {
    use super::*;

    fn viewport() -> egui::ViewportInfo {
        egui::ViewportInfo {
            // A 30 px title bar above the content.
            outer_rect: Some(egui::Rect::from_min_size(
                egui::pos2(100.0, 100.0),
                egui::vec2(600.0, 430.0),
            )),
            inner_rect: Some(egui::Rect::from_min_size(
                egui::pos2(100.0, 130.0),
                egui::vec2(600.0, 400.0),
            )),
            monitor_size: Some(egui::vec2(1920.0, 1080.0)),
            ..Default::default()
        }
    }

    /// The click is content-relative: measured from the outer rect, the
    /// dialog opened a title bar above it.
    #[test]
    fn a_dialog_opens_at_the_click_not_a_title_bar_above() {
        let size = egui::vec2(380.0, 520.0);
        let at = dialog_top_left(egui::pos2(50.0, 20.0), &viewport(), size);
        assert_eq!(at, Some(egui::pos2(150.0, 150.0)));
    }

    #[test]
    fn a_dialog_near_the_screen_edge_stays_on_it() {
        let size = egui::vec2(380.0, 520.0);
        let at = dialog_top_left(egui::pos2(580.0, 390.0), &viewport(), size).unwrap();
        assert!(at.y + size.y <= 1080.0, "{at:?}");
    }

    #[test]
    fn escape_closes_the_browse_dialog() {
        let ctx = crate::fonts::context();
        crate::headless_frame::draw_viewports_in_the_frame(&ctx);
        let dialog = BrowseDialog::at(egui::Id::new("escape_browse"));
        let vp = egui::ViewportId::from_hash_of("escape_browse_window");
        let mut states = Vec::new();
        for events in [
            Vec::new(),
            vec![super::super::modal_tests::key(egui::Key::Escape)],
        ] {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                if states.is_empty() {
                    dialog.toggle(ui);
                }
                dialog.show(ui, vp, "Browse", |_| None::<()>);
                states.push(dialog.is_open(ui));
            });
        }
        assert_eq!(states, [true, false]);
    }
}

#[cfg(test)]
mod dialog_popup_tests {
    use super::*;

    /// A click on a nested combo's option lands outside the dialog (the
    /// dropdown hangs below it), and the combo closes its own popup in
    /// the same frame, before the dialog checks: the dialog stays open.
    #[test]
    fn picking_a_nested_combo_option_outside_the_dialog_keeps_it_open() {
        let ctx = crate::fonts::context();
        let outside = egui::pos2(150.0, 380.0);
        let nested = egui::Id::new("nested_combo");
        let mut open = true;
        let frame = |events: Vec<egui::Event>, open: &mut bool| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Audio");
                    dialog_popup_with(ui, egui::Id::new("dialog"), open, &anchor, 100.0, |ui| {
                        ui.label("content");
                        // The combo's option click closes its popup.
                        if ui.input(|i| i.pointer.any_click()) {
                            egui::Popup::close_all(ui.ctx());
                        }
                    });
                });
            });
        };
        frame(Vec::new(), &mut open);
        egui::Popup::open_id(&ctx, nested);
        let press = |pressed| egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            vec![egui::Event::PointerMoved(outside), press(true)],
            &mut open,
        );
        frame(vec![press(false)], &mut open);
        assert!(open);
    }
}

#[cfg(test)]
mod layer_rule_tests {
    use super::*;
    use std::cell::Cell;

    /// The layers in egui's paint order, bottom to top.
    fn paint_order(ctx: &egui::Context) -> Vec<egui::LayerId> {
        ctx.memory(|m| m.layer_ids().collect())
    }

    fn at(ctx: &egui::Context, layer: egui::LayerId) -> usize {
        paint_order(ctx)
            .iter()
            .position(|l| *l == layer)
            .expect("layer drawn")
    }

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// One frame of a dialog holding a dropdown.
    struct Rig {
        ctx: egui::Context,
        open: bool,
        picked: usize,
        combo: Cell<egui::Rect>,
        entry: Cell<egui::Rect>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                ctx: crate::fonts::context(),
                open: true,
                picked: 0,
                combo: Cell::new(egui::Rect::NOTHING),
                entry: Cell::new(egui::Rect::NOTHING),
            }
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 500.0),
                )),
                events,
                ..Default::default()
            };
            let (open, picked, combo, entry) =
                (&mut self.open, &mut self.picked, &self.combo, &self.entry);
            let _ = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let anchor = ui.button("Audio");
                    dialog_popup_with(ui, egui::Id::new("dialog"), open, &anchor, 200.0, |ui| {
                        let shown = dropdown(
                            ui,
                            "combo",
                            DropdownOpts::new(format!("item {picked}")),
                            |ui| {
                                let r = ui.selectable_label(false, "second");
                                entry.set(r.rect);
                                if r.clicked() {
                                    *picked = 1;
                                }
                            },
                        );
                        combo.set(shown.response.rect);
                    });
                });
            });
        }

        fn click(&mut self, pos: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
            self.frame(vec![press(pos, false)]);
            self.frame(Vec::new());
        }
    }

    #[test]
    fn a_dropdown_in_a_dialog_draws_above_the_dialog() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.frame(Vec::new());
        let dialog = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("dialog"));
        let before = paint_order(&rig.ctx);
        rig.click(rig.combo.get().center());
        let list: Vec<_> = paint_order(&rig.ctx)
            .into_iter()
            .filter(|l| l.order == egui::Order::Foreground && !before.contains(l))
            .collect();
        assert_eq!(list.len(), 1, "the dropdown opens one list layer");
        assert!(
            at(&rig.ctx, list[0]) > at(&rig.ctx, dialog),
            "list under the dialog"
        );
        // The entry is hit by the list, not by the dialog beneath it.
        rig.click(rig.entry.get().center());
        assert_eq!(rig.picked, 1);
        assert!(rig.open, "picking an entry keeps the dialog open");
    }

    /// A cable is a bare painter layer, which egui draws after every area of its own order,
    /// so a dialog window must sit on a higher order to cover it: the shapes of a window on
    /// `DIALOG_ORDER` come after a cable painted beneath it, and a default (Middle) one would not.
    #[test]
    fn cables_draw_under_every_dialog() {
        let covered_after_cable = |order: egui::Order| {
            let ctx = crate::fonts::context();
            // The first frame only sizes a window.
            let frame = || {
                crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                    egui::Window::new("dialog")
                        .order(order)
                        .fixed_pos(egui::Pos2::ZERO)
                        .show(ui.ctx(), |ui| {
                            ui.label("content");
                        });
                    ui.ctx()
                        .layer_painter(egui::LayerId::new(CABLE_ORDER, egui::Id::new("cables")))
                        .circle_filled(egui::pos2(20.0, 20.0), 3.0, egui::Color32::RED);
                })
            };
            frame();
            let out = frame();
            let cable = out
                .shapes
                .iter()
                .position(|s| matches!(s.shape, egui::Shape::Circle(_)))
                .expect("cable painted");
            out.shapes[cable + 1..]
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "content"))
        };
        assert!(covered_after_cable(DIALOG_ORDER));
        assert!(
            !covered_after_cable(egui::Order::Middle),
            "the premise: Middle is not enough"
        );
    }
}

#[cfg(test)]
mod scale_keyboard_picker_tests {
    use super::*;
    use crate::computer_keyboard::KeyboardLayout;
    use crate::ui::panel_probe::find_text;

    fn click(pos: egui::Pos2) -> Vec<Vec<egui::Event>> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
        ]
    }

    #[test]
    fn the_picker_lists_octave_between_root_note_and_scale_and_a_click_sets_it() {
        let ctx = crate::fonts::context();
        let mut layout = KeyboardLayout::default();
        let frame = |events: Vec<egui::Event>, layout: &mut KeyboardLayout| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 500.0),
                )),
                events,
                ..Default::default()
            };
            let mut icon = egui::Rect::NOTHING;
            let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    icon = scale_keyboard_picker_button(ui, layout).rect;
                });
            });
            (out, icon)
        };
        let (_, icon) = frame(vec![], &mut layout);
        for events in click(icon.center()) {
            let _ = frame(events, &mut layout);
        }
        let _ = frame(vec![], &mut layout);
        let (out, _) = frame(vec![], &mut layout);
        let y = |text: &str| {
            find_text(&out.shapes, text)
                .unwrap_or_else(|| panic!("{text}"))
                .top()
        };
        assert!(y("Root note") < y("Octave") && y("Octave") < y("Scale"));
        let two = find_text(&out.shapes, "2").expect("an octave 2 label");
        for events in click(two.center()) {
            let _ = frame(events, &mut layout);
        }
        assert_eq!(layout.low_octave, 2);
        assert_eq!(layout.root, 0, "only the octave changed");
    }
}

#[cfg(test)]
mod dropdown_tests {
    use super::*;

    /// The triangles a frame paints, each as (base y, tip y), and the hover square's rect.
    fn triangles() -> Vec<(f32, f32)> {
        let ctx = crate::fonts::context();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 120.0),
            )),
            ..Default::default()
        };
        let draw = |ui: &mut egui::Ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                // Near the window's foot: egui opens the list above.
                ui.add_space(80.0);
                dropdown(ui, "ours", DropdownOpts::new("Gate"), |ui| {
                    ui.label("Gate");
                });
            });
        };
        let _ = crate::headless_frame::run_frame(&ctx, input(), draw);
        let output = crate::headless_frame::run_frame(&ctx, input(), draw);
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Path(path) if path.closed && path.points.len() == 3 => {
                    Some((path.points[0].y, path.points[2].y))
                }
                _ => None,
            })
            .collect()
    }

    /// One dropdown reading "Gate", drawn in the DAW's or a red plugin panel's visuals:
    /// its box rect and the visible (not transparent) label's rect and colour.
    fn gate_dropdown(plugin: bool) -> (egui::Rect, egui::Rect, egui::Color32) {
        let ctx = crate::fonts::context();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 120.0),
            )),
            ..Default::default()
        };
        let boxed = std::cell::Cell::new(egui::Rect::NOTHING);
        let draw = |ui: &mut egui::Ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                if plugin {
                    *ui.visuals_mut() = crate::theme::plugin_visuals(egui::Color32::RED);
                }
                let shown = dropdown(ui, "gate", DropdownOpts::new("Gate").width(90.0), |ui| {
                    ui.label("Gate");
                });
                boxed.set(shown.response.rect);
            });
        };
        let _ = crate::headless_frame::run_frame(&ctx, input(), draw);
        let out = crate::headless_frame::run_frame(&ctx, input(), draw);
        let mut label = None;
        for clipped in &out.shapes {
            crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    let color = t.galley.job.sections[0].format.color;
                    if t.galley.text() == "Gate" && color != egui::Color32::TRANSPARENT {
                        label = Some((egui::Rect::from_min_size(t.pos, t.galley.size()), color));
                    }
                }
            });
        }
        let (text, color) = label.expect("the visible label");
        (boxed.get(), text, color)
    }

    #[test]
    fn a_dropdown_in_a_plugin_panel_paints_its_text_in_the_daw_text_colour() {
        let (_, _, daw) = gate_dropdown(false);
        let (_, _, plugin) = gate_dropdown(true);
        assert_eq!(plugin, daw);
        assert_ne!(plugin, egui::Color32::RED);
    }

    #[test]
    fn a_dropdowns_selected_text_is_centred() {
        for plugin in [false, true] {
            let (boxed, text, _) = gate_dropdown(plugin);
            let off = text.center() - boxed.center();
            assert!(
                off.x.abs() <= 1.0 && off.y.abs() <= 1.0,
                "{plugin}: {off:?}"
            );
        }
    }

    /// A box sized as egui sizes it (padding, label, arrow) shows the whole label: the
    /// Groovebox Mode column and the Top menu's Grid and meter pickers are sized that way.
    #[test]
    fn a_box_sized_for_its_label_shows_the_whole_label() {
        for plugin in [false, true] {
            for truncate in [false, true] {
                let ctx = crate::fonts::context();
                let input = || egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 120.0),
                    )),
                    ..Default::default()
                };
                let draw = |ui: &mut egui::Ui| {
                    egui::CentralPanel::default().show_inside(ui, |ui| {
                        if plugin {
                            *ui.visuals_mut() = crate::theme::plugin_visuals(egui::Color32::RED);
                        }
                        // The width the caller measures: the label, the padding, the arrow.
                        let mut probe = ui.style().as_ref().clone();
                        if plugin {
                            probe.spacing.button_padding.x =
                                probe.spacing.button_padding.x.min(PLUGIN_DROPDOWN_PAD_X);
                        }
                        let text_w = ui
                            .painter()
                            .layout_no_wrap(
                                "Env".into(),
                                egui::TextStyle::Button.resolve(&probe),
                                egui::Color32::WHITE,
                            )
                            .size()
                            .x;
                        let width = text_w
                            + 2.0 * probe.spacing.button_padding.x
                            + probe.spacing.icon_width
                            + probe.spacing.icon_spacing;
                        let mut opts = DropdownOpts::new("Env").width(width);
                        if truncate {
                            opts = opts.truncate();
                        }
                        dropdown(ui, "tight", opts, |ui| ui.label("Env"));
                    });
                };
                let _ = crate::headless_frame::run_frame(&ctx, input(), draw);
                let out = crate::headless_frame::run_frame(&ctx, input(), draw);
                let mut texts = Vec::new();
                for clipped in &out.shapes {
                    crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                        if let egui::Shape::Text(t) = shape {
                            if t.galley.job.sections[0].format.color != egui::Color32::TRANSPARENT {
                                texts.push(t.galley.text().to_string());
                            }
                        }
                    });
                }
                assert!(
                    texts.iter().any(|t| t == "Env"),
                    "plugin {plugin}, truncate {truncate}: {texts:?}"
                );
            }
        }
    }

    #[test]
    fn a_dropdown_in_a_plugin_panel_is_more_compact_than_in_the_daw() {
        let (daw, _, _) = gate_dropdown(false);
        let (plugin, _, _) = gate_dropdown(true);
        assert!(plugin.height() < daw.height(), "{plugin:?} {daw:?}");
        println!("daw {} plugin {}", daw.height(), plugin.height());
    }

    #[test]
    fn a_dropdown_points_down_even_where_its_list_opens_above() {
        let ours = triangles();
        assert!(matches!(ours[..], [(base, tip)] if tip > base), "{ours:?}");
    }

    /// What a frame paints, the invisible text of a ComboBox left out: rects, polygons and
    /// the visible labels with their positions.
    fn painted(draw: impl Fn(&mut egui::Ui)) -> Vec<String> {
        let ctx = crate::fonts::context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 120.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
        });
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.job.sections[0].format.color.a() == 0 => None,
                egui::Shape::Text(t) => Some(format!("{:?} {:?}", t.pos, t.galley.job.text)),
                egui::Shape::Rect(r) => {
                    Some(format!("{:?} {:?} {:?}", r.rect, r.fill, r.corner_radius))
                }
                egui::Shape::Path(p) => Some(format!("{:?} {:?}", p.points, p.fill)),
                _ => None,
            })
            .collect()
    }

    /// The wrapper bar's pickers draw the closed box through the same label and arrow
    /// painters as `dropdown`, so the two never drift apart.
    #[test]
    fn a_dropdown_face_paints_the_shapes_of_a_dropdown_with_the_same_text_and_width() {
        let ours = painted(|ui| {
            dropdown(
                ui,
                "ours",
                DropdownOpts::new("Kick bus").width(150.0),
                |ui| {
                    ui.label("Kick bus");
                },
            );
        });
        let face = painted(|ui| {
            dropdown_face(ui, DropdownOpts::new("Kick bus").width(150.0), false);
        });
        assert!(ours.len() >= 2, "{ours:?}");
        assert_eq!(face, ours);
    }

    /// Every field's rect when hovered: the square drawn behind it is its exact rect.
    #[test]
    fn a_hovered_field_paints_its_corner_square_exactly_behind_it() {
        let ctx = crate::fonts::context();
        let mut value = 120.0_f64;
        let field = std::cell::Cell::new(egui::Rect::NOTHING);
        let mut frame = |hover: Option<egui::Pos2>| {
            let mut events = vec![];
            if let Some(pos) = hover {
                events.push(egui::Event::PointerMoved(pos));
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 100.0),
                )),
                events,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let r = super::super::flat_field(ui, |ui| {
                        ui.add(super::super::DragField::new(&mut value))
                    });
                    field.set(r.rect);
                });
            })
        };
        let _ = frame(None);
        let _ = frame(Some(field.get().center()));
        let out = frame(Some(field.get().center()));
        let hover = ctx.global_style().visuals.widgets.hovered.bg_stroke.color;
        let squares: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(r)
                    if r.fill == hover && r.corner_radius == egui::CornerRadius::ZERO =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            squares,
            vec![field.get()],
            "one square, exactly the field's rect"
        );
    }

    fn rust_files() -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !crate::source_audit::is_test_module_file(&path)
                {
                    files.push(path);
                }
            }
        }
        files
    }

    /// Every popup opens through this file, so every one keeps `POPUP_GAP` and the flat look.
    #[test]
    fn every_popup_opens_through_popups_rs() {
        let bare = [
            "Popup::menu(",
            "Popup::from_response(",
            "Popup::context_menu(",
            "Popup::new(",
            "Popup::from_toggle_button_response(",
            "ComboBox::",
            "MenuButton::new(",
        ];
        let mut offenders = Vec::new();
        for path in rust_files() {
            if path.ends_with("ui/widgets/popups.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (n, line) in crate::source_audit::production_lines(&text) {
                if bare.iter().any(|b| line.contains(b)) {
                    offenders.push(format!("{}:{n}", path.display()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use dropdown, popup_below or *_until_closed: {offenders:?}"
        );
    }

    /// A right-click menu keeps the house close rule (egui 0.32 closes a menu on any click).
    #[test]
    fn every_right_click_menu_closes_the_house_way() {
        let bare = [".context", "_menu("].concat();
        let mut offenders = Vec::new();
        for path in rust_files() {
            let text = std::fs::read_to_string(&path).unwrap();
            for (n, line) in crate::source_audit::production_lines(&text) {
                if line.contains(&bare) {
                    offenders.push(format!("{}:{n}", path.display()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use context_menu_until_closed: {offenders:?}"
        );
    }

    /// Files and the reasons their fields keep a look of their own.
    const OWN_LOOK: &[(&str, &str)] = &[
        // The value box inside a knob's popup is part of the knob's own dialog look.
        ("ui/widgets/knob.rs", "knob popup value box"),
        // Sits in the note selector's two-box widget, drawn flush with its neighbour.
        ("ui/widgets/note_selector.rs", "note selector box"),
        // The widget wraps every DragField itself, with its own look per knob size.
        ("ui/widgets/control_widgets.rs", "generic control widget"),
        // The generic slider's value box inside a plugin panel (plugin-panel look, own unit).
        ("ui/effects_ui/generic_panel.rs", "plugin panel value box"),
    ];

    /// Every field in `src/ui` goes through `flat_field` unless its file is listed above.
    #[test]
    fn every_text_field_goes_through_flat_field() {
        let mut offenders = Vec::new();
        for path in rust_files() {
            let rel = path.display().to_string().replace('\\', "/");
            if !rel.contains("/src/ui/") || OWN_LOOK.iter().any(|(f, _)| rel.ends_with(f)) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let numbered = crate::source_audit::production_lines(&text);
            let lines: Vec<&str> = numbered.iter().map(|l| l.1).collect();
            for (n, line) in lines.iter().enumerate() {
                let field = [
                    "DragField::new",
                    "TextEdit::singleline",
                    "text_edit_singleline",
                ]
                .iter()
                .any(|k| line.contains(k));
                if !field {
                    continue;
                }
                let before = &lines[n.saturating_sub(12)..=n];
                if !before.iter().any(|l| l.contains("flat_field")) {
                    offenders.push(format!("{rel}:{}", numbered[n].0));
                }
            }
        }
        assert!(offenders.is_empty(), "wrap in flat_field: {offenders:?}");
    }

    /// The production lines of `text` that build an egui `DragValue` directly.
    fn drag_value_builders(rel: &str, text: &str) -> Vec<String> {
        crate::source_audit::production_lines(text)
            .into_iter()
            .filter(|(_, line)| {
                line.contains("DragValue::new") && !line.trim_start().starts_with("//")
            })
            .map(|(n, _)| format!("{rel}:{n}"))
            .collect()
    }

    /// One numeric field, one behaviour (the control scheme's precision key): `DragField`
    /// is the only place that builds egui's `DragValue`.
    #[test]
    fn drag_value_is_built_only_by_the_shared_drag_field() {
        let mut offenders = Vec::new();
        for path in rust_files() {
            let rel = path.display().to_string().replace('\\', "/");
            if rel.ends_with("ui/widgets/drag_field.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            offenders.extend(drag_value_builders(&rel, &text));
        }
        assert!(
            offenders.is_empty(),
            "use widgets::DragField: {offenders:?}"
        );
    }

    #[test]
    fn the_drag_value_audit_flags_a_planted_second_builder() {
        let planted = "fn f(ui: &mut Ui) {\n    ui.add(egui::DragValue::new(&mut x));\n}\n";
        assert_eq!(drag_value_builders("x.rs", planted), ["x.rs:2"]);
        let fine = "fn f(ui: &mut Ui) {\n    ui.add(DragField::new(&mut x));\n}\n";
        assert!(drag_value_builders("x.rs", fine).is_empty());
    }
}
