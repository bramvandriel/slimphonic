//! The plugin wrapper window's bar: tab strip, window sizing, the GUI scale, keyboard pills, the external-window button, the editor retry pill and their pick appliers.

use super::*;

/// The wrapper bar's panel: the default top panel's frame with 2 pt more room above the
/// tabs, and no separator line under it (the tab strip's own baseline is the only line).
pub(in crate::ui) fn wrapper_bar_panel(ctx: &egui::Context, id: &'static str) -> egui::Panel {
    let frame = egui::Frame::side_top_panel(&ctx.global_style()).inner_margin(egui::Margin {
        left: 8,
        right: 8,
        top: 4,
        bottom: 2,
    });
    egui::Panel::top(id)
        .exact_size(WRAPPER_BAR_HEIGHT)
        .frame(frame)
        .show_separator_line(false)
}

/// A plain label on the wrapper bar's fill (`theme::wrapper_bar_fill`), in the
/// panels' plain light grey.
pub(super) fn bar_text(text: impl Into<String>) -> egui::RichText {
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
pub(super) fn default_wrapper_tab(first_tab: Option<&str>) -> crate::WrapperTab {
    if first_tab.is_some() {
        crate::WrapperTab::Native
    } else {
        crate::WrapperTab::Generic
    }
}

/// What `wrapper_tab_strip` drew: the tab clicked, and the bar's fill and baseline
/// (only the tests read those).
pub(super) struct WrapperStrip {
    pub(super) clicked: Option<crate::WrapperTab>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fill: egui::Rect,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) baseline: (egui::Rangef, f32),
}

/// The wrapper bar's tab strip every editor window draws: `first_label`
/// (`wrapper_first_tab`) beside Generic, or Generic alone (permanently
/// active) when there is no first view. The bar stands out from the window:
/// `theme::wrapper_bar_fill` from the window's top edge down to the baseline,
/// and the baseline edge to edge, both over the bar panel's whole width
/// (its clip rect), behind everything the bar draws after the strip.
pub(super) fn wrapper_tab_strip(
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
pub(in crate::ui) struct BarStrip {
    pub clicked: Option<usize>,
    pub fill: egui::Rect,
    pub baseline: (egui::Rangef, f32),
}

/// A wrapper bar's tab strip over any `labels`, the one every editor window and the Online
/// libraries' window draw (`wrapper_tab_strip` is its plugin form).
pub(in crate::ui) fn wrapper_bar_strip(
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
    let style = TabStyle {
        fill: Some(ui.visuals().panel_fill),
        ..TabStyle::plain(ui, Some(accent), bar.x_range())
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
pub(in crate::ui) const CENTRAL_PANEL_MARGIN: f32 = 8.0;

/// The largest share of the monitor a wrapper window may take.
pub(super) const MAX_WRAPPER_SCREEN_SHARE: f32 = 0.9;

/// The most physical pixels a native GUI may have so that its wrapper
/// (GUI + bar + margins) stays within `MAX_WRAPPER_SCREEN_SHARE` of a
/// monitor of `monitor` points.
pub(super) fn max_native_size_on(monitor: egui::Vec2, ppp: f32) -> (u32, u32) {
    let content = monitor * MAX_WRAPPER_SCREEN_SHARE - wrapper_chrome();
    (
        (content.x * ppp).floor().max(1.0) as u32,
        (content.y * ppp).floor().max(1.0) as u32,
    )
}

/// `max_native_size_on` for `ctx`'s monitor; `None` until egui knows it.
pub(super) fn max_native_size(ctx: &egui::Context) -> Option<(u32, u32)> {
    let monitor = ctx.input(|i| i.viewport().monitor_size)?;
    Some(max_native_size_on(monitor, ctx.pixels_per_point()))
}

/// The wrapper window's logical size for a native GUI of `native_size`
/// physical pixels: the GUI plus the wrapper bar and panel margin at
/// `ppp`. Shared by the snap-to-native-size on embed and the min-size
/// floor for a non-resizable plugin.
pub(super) fn wrapper_size_for_native(native_size: (u32, u32), ppp: f32) -> egui::Vec2 {
    wrapper_window_size(
        egui::vec2(native_size.0 as f32 / ppp, native_size.1 as f32 / ppp),
        MIN_WRAPPER_WIDTH,
    )
}

/// `wrapper_size_for_native` for a size a plugin asked for after the first open, within `max`.
pub(super) fn capped_wrapper_size(
    native_size: (u32, u32),
    max: Option<(u32, u32)>,
    ppp: f32,
) -> egui::Vec2 {
    let size = max.map_or(native_size, |max| {
        crate::plugin_gui::cap_native_size(native_size, max)
    });
    wrapper_size_for_native(size, ppp)
}

/// After any plugin's GUI is destroyed, no GUI is created for this long: a
/// fast destroy-then-recreate crashed Vital's EGL surface setup (`abort()`),
/// and plugin libraries share process-wide driver state.
pub(super) const GUI_RECREATE_COOLDOWN_SECS: f64 = 0.5;

/// Whether the recreate cooldown after the last GUI destroy is over at `now`.
pub(super) fn gui_cooldown_elapsed(any_gui_destroyed_at: Option<f64>, now: f64) -> bool {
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
pub(super) fn native_size_hint(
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
pub(super) fn native_size_unknown_in_cooldown(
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
        None => "Size: auto".to_string(),
        Some(p) => format!("Size: {p} %"),
    }
}

/// The scale pill's hover; `size_fallback` adds that this plugin ignores the
/// host's scale and is sized by it instead.
pub(super) fn gui_scale_hover(display: f32, size_fallback: bool) -> String {
    let mut text = texts::fill("wrapper.gui_scale", &[("display", &display)]);
    if size_fallback {
        text.push(' ');
        text.push_str(texts::text("wrapper.gui_scale_size_fallback"));
    }
    text
}

/// What the wrapper bar's scale pill drew and picked.
pub(super) struct ScalePill {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) rect: egui::Rect,
    /// A choice other than `current`: `Some(None)` is Auto.
    pub(super) picked: Option<Option<u16>>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) popup_id: egui::Id,
}

/// The wrapper bar's native-GUI scale pill: the current choice
/// (`GUI_SCALE_CHOICES`), opening the four in the house picker. On every
/// tab, for a plugin that has a native GUI at all (`gui_supported`); draws
/// nothing otherwise. A pick is remembered per plugin (`PluginPrefs::set_gui_scale`)
/// and the GUI is created anew at it (`destroy_native_gui_for_rescale`):
/// plugins answer a live `set_scale`/`setContentScaleFactor` unevenly (a JUCE
/// editor relayouts only on the host's `onSize`, DPF applies it late), a
/// fresh GUI always reads it before its first size.
pub(super) fn gui_scale_pill(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    gui_supported: bool,
    layer: BarLayer,
    current: Option<u16>,
    size_fallback: bool,
) -> Option<ScalePill> {
    if !gui_supported {
        return None;
    }
    let labels: Vec<String> = crate::plugin_prefs::GUI_SCALE_CHOICES
        .iter()
        .map(|c| gui_scale_label(*c))
        .collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let width = super::super::widgets::pill_width_for(ui, &label_refs);
    let popup_id = ui.make_persistent_id(("gui_scale_popup", id_salt));
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let display = (ui.ctx().pixels_per_point() * 100.0).round();
    let response = super::super::wrapper_overlay::hover_text(
        super::super::widgets::button_pill(ui, &gui_scale_label(current), open, width),
        layer,
        gui_scale_hover(display, size_fallback),
    );
    if response.clicked() {
        egui::Popup::toggle_id(ui.ctx(), popup_id);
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
    let picked =
        super::super::wrapper_overlay::bar_picker(ui, layer, popup_id, &response, width, &items)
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
/// On every tab, for a plugin that has a native GUI at all (`gui_supported`);
/// while none is docked it only changes the remembered choice. Lit in the wrapper's
/// `accent`, as the open tab's label. Whether it was clicked this frame.
pub(super) fn keyboard_pill(
    ui: &mut egui::Ui,
    gui_supported: bool,
    layer: BarLayer,
    typing_here: bool,
    accent: egui::Color32,
) -> Option<egui::Response> {
    if !gui_supported {
        return None;
    }
    let width = super::super::widgets::pill_width_padded(
        ui,
        &[icons::KEYBOARD],
        &egui::FontId::proportional(crate::UI_FONT_SIZE),
        2.0 * GLYPH_PILL_PAD,
        super::super::widgets::PILL_WIDTH,
    );
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().selection.bg_fill = accent;
            super::super::widgets::button_pill(ui, icons::KEYBOARD, typing_here, width)
        })
        .inner;
    Some(super::super::wrapper_overlay::hover_text(
        response,
        layer,
        texts::text("wrapper.keys"),
    ))
}

/// The Pin at the bar's right edge, on both window kinds: lit while the app may not close the
/// window (`SlimphonicApp::editor_may_close`). The new state when clicked.
pub(super) fn pin_toggle(ui: &mut egui::Ui, layer: BarLayer, pinned: bool) -> Option<bool> {
    let width = super::super::widgets::pill_width_for(ui, &["Pin"]);
    let response = super::super::wrapper_overlay::hover_text(
        super::super::widgets::button_pill(ui, "Pin", pinned, width),
        layer,
        texts::text("wrapper.pin"),
    );
    response.clicked().then_some(!pinned)
}

/// Plays a frame's grabbed letters and digits (`RoutedKeys::notes`) where the
/// computer keyboard goes (`held_table` routes them as device 1), through its
/// mapping (`keyboard`: root, scale and octave). They are raw X11 events from the plugin GUI's own connection,
/// where auto-repeat arrives as release+press pairs (`HeldKeys` absorbs them).
pub(super) fn play_grabbed_keys(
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
            held_table.press(held, key, note);
        } else {
            held_table.release(held, key, now);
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
pub(super) fn destroy_native_gui_for_rescale(
    gui: &dyn PluginGuiAccess,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
) {
    gui.gui_destroy();
    *embedded_gui = None;
}

/// The wrapper window's size for `content` drawn inside it: the content
/// plus the `CentralPanel` margin on every side (a measured panel probes
/// inside one, so without it the window insets the content twice) and
/// the wrapper bar, never narrower than `min_width`, the bar's own need
/// (`BarHolds::floor`).
pub(in crate::ui) fn wrapper_window_size(content: egui::Vec2, min_width: f32) -> egui::Vec2 {
    let size = content + wrapper_chrome();
    egui::vec2(size.x.max(min_width), size.y)
}

/// What the window adds around its content: the panel margins and the bar.
fn wrapper_chrome() -> egui::Vec2 {
    egui::vec2(
        2.0 * CENTRAL_PANEL_MARGIN,
        WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
    )
}

/// The parts of a wrapper bar's width, from what
/// `the_narrowest_wrapper_holds_its_bar_without_overlap` measures (a bar's need plus 8 pt of
/// slack): the tabs, undo/redo and Pin every bar draws, the Mix knob an effect adds, the scale
/// and keyboard pills a native GUI adds, and each source picker's label and 110 pt dropdown.
pub(in crate::ui) const BAR_BASE_WIDTH: f32 = 353.0;
const BAR_MIX_WIDTH: f32 = 22.0;
const BAR_GUI_PILLS_WIDTH: f32 = 128.0;
const BAR_PICKER_WIDTH: f32 = 197.0;

/// The full bar, a native GUI's with the Mix knob: the narrowest a native GUI's wrapper is.
pub(in crate::ui) const MIN_WRAPPER_WIDTH: f32 =
    BAR_BASE_WIDTH + BAR_MIX_WIDTH + BAR_GUI_PILLS_WIDTH;

/// The short bar, an effect's without a native GUI or a picker (what the tests compare with).
#[cfg(test)]
pub(in crate::ui) const MIN_SHORT_WRAPPER_WIDTH: f32 = BAR_BASE_WIDTH + BAR_MIX_WIDTH;

/// What a wrapper bar draws that costs width: the window's narrowest follows from it
/// (`floor`), as the bar draws from the same facts (`picker_inputs`, `gui_supported`).
#[derive(Clone, Copy)]
pub(in crate::ui) struct BarHolds {
    /// A native GUI: the scale and keyboard pills.
    pub(in crate::ui) gui: bool,
    /// The header (Mix) knob: an effect's bar, never an instrument's.
    pub(in crate::ui) mix: bool,
    /// Source pickers: the sidechain's and the MIDI in's, at most two.
    pub(in crate::ui) pickers: usize,
    /// A third-party plugin's bar can add the failure, not-responding and Retry items (a
    /// sandboxed plugin, a web-installed file), as wide as the plugin's name: it keeps at
    /// least the full bar's width. Bundled plugins never show them.
    pub(in crate::ui) notices: bool,
}

impl BarHolds {
    pub(in crate::ui) fn floor(self) -> f32 {
        let parts = BAR_BASE_WIDTH
            + if self.mix { BAR_MIX_WIDTH } else { 0.0 }
            + if self.gui { BAR_GUI_PILLS_WIDTH } else { 0.0 }
            + self.pickers as f32 * BAR_PICKER_WIDTH;
        if self.notices {
            parts.max(MIN_WRAPPER_WIDTH)
        } else {
            parts
        }
    }
}

/// The wrapper bar's button for a plugin whose GUI is a window of its own
/// (`NativeGui::external_window`): it opens and closes that window, and
/// shows it open while it is, so the plugin closing it itself turns the
/// button off. While open, the window comes and goes with its wrapper (a
/// closed editor hides it; reopening the editor shows it again) and is
/// serviced at its timers' rate like an embedded GUI. Draws nothing for any
/// other plugin; returns the button's rect when drawn.
pub(super) fn external_window_button(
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
    let response =
        super::super::widgets::pill_toggle(ui, &label, open).on_hover_text(texts::text(if open {
            "wrapper.plugin_window_close"
        } else {
            "wrapper.plugin_window_open"
        }));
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
pub(super) fn editor_retry_pill(ui: &mut egui::Ui, plugin: Option<&std::path::Path>) -> bool {
    let Some(plugin) = plugin.filter(|p| crate::web_catalog::editor_marks::is_held(p)) else {
        return false;
    };
    ui.add_space(WRAPPER_BAR_GAP);
    let response = super::super::widgets::pill_button(ui, "Retry")
        .on_hover_text(texts::text("wrapper.retry_editor"));
    if response.clicked() {
        crate::web_catalog::editor_marks::retry(plugin);
        return true;
    }
    false
}

/// What a plugin window's bar, and the window around it, decided this frame: the same for an
/// instrument's and an effect's, applied by `apply_wrapper_bar` once the window loop ends (it
/// needs `&mut self` beyond the track or slot the window borrows).
#[derive(Default)]
pub(super) struct WrapperBarOutcome {
    /// Ctrl+Space, or Space where Space is the transport's.
    pub(super) space_toggled: bool,
    /// The scale pill's pick (`Some(None)`: Auto); the GUI is already destroyed.
    pub(super) gui_scale_picked: Option<Option<u16>>,
    /// The keyboard pill's new state, saved for the plugin.
    pub(super) keys_to_plugin_picked: Option<bool>,
    /// The Generic tab's Reload and checkboxes.
    pub(super) head_actions: GenericHeadActions,
    /// A missing or crashed plugin's button pressed in the window.
    pub(super) missing_action: Option<MissingAction>,
    /// The window's own key events for the app's one computer-keyboard driver.
    pub(super) keys: crate::computer_keyboard::KeyboardFeed,
    /// Files dropped on the window, in order.
    pub(super) dropped_files: Vec<PathBuf>,
    /// The Pin's new state: a click on it, or the close button on a pinned window (which
    /// only unpins).
    pub(super) pin: Option<bool>,
}

/// Which plugin window a `WrapperBarOutcome` came from.
pub(super) enum WindowTarget {
    Instrument(u64),
    Effect(crate::EffectChainId, Arc<effects::EffectSlot>),
}

impl WindowTarget {
    fn editor_window(&self) -> EditorWindow {
        match self {
            WindowTarget::Instrument(id) => EditorWindow::Instrument(*id),
            WindowTarget::Effect(_, slot) => EditorWindow::Effect(slot.id),
        }
    }

    fn missing(&self) -> MissingTarget {
        match self {
            WindowTarget::Instrument(track) => MissingTarget::Instrument(*track),
            WindowTarget::Effect(chain, slot) => MissingTarget::Effect(*chain, slot.id),
        }
    }
}

impl SlimphonicApp {
    /// Applies what `target`'s window decided, in the order the picks always had; returns
    /// whether Space toggled the transport there (the caller applies it once, for all windows).
    pub(super) fn apply_wrapper_bar(
        &mut self,
        ctx: &egui::Context,
        target: &WindowTarget,
        bar: WrapperBarOutcome,
    ) -> bool {
        self.computer_keys.keyboard_feed.absorb(bar.keys);
        if let Some(on) = bar.pin {
            self.editor_pins.set(target.editor_window(), on);
        }
        let mut heads = bar.head_actions;
        let picked = bar.gui_scale_picked.is_some()
            || bar.keys_to_plugin_picked.is_some()
            || heads.may_sleep.is_some()
            || heads.keep_on_one_core.is_some()
            || heads.crash_protection.is_some();
        if picked {
            let (key, readouts, name) = match target {
                WindowTarget::Effect(_, slot) => (
                    slot.source.key(),
                    slot.readouts.clone(),
                    slot.display_name.clone(),
                ),
                WindowTarget::Instrument(id) => {
                    let Some(track) = self.tracks.iter().find(|t| t.id == *id) else {
                        return bar.space_toggled;
                    };
                    let handle = track.slot.handle();
                    (
                        handle.and_then(|h| h.source.key()),
                        track.track.instrument_readouts(),
                        handle.map(|h| h.display_name.clone()).unwrap_or_default(),
                    )
                }
            };
            if let Some(pick) = bar.gui_scale_picked {
                self.apply_gui_scale_pick(ctx, key.clone(), pick);
            }
            if let Some(on) = bar.keys_to_plugin_picked {
                self.apply_keys_to_plugin_pick(key.clone(), on);
            }
            if let Some(on) = heads.may_sleep {
                self.apply_may_sleep_pick(key.clone(), on, &readouts);
            }
            if let Some(on) = heads.keep_on_one_core {
                self.apply_keep_on_one_core_pick(key.clone(), on);
            }
            if let Some(on) = heads.crash_protection {
                self.apply_crash_protection_pick(key, on, target.missing(), &name);
            }
        }
        if heads.reload {
            self.reload_plugin(target.missing());
        }
        if let Some(action) = bar.missing_action {
            self.apply_missing_action(target.missing(), action);
        }
        // A file picked in "Load preset file..." goes the way a dropped one does.
        let mut files = bar.dropped_files;
        files.extend(heads.preset_file.take());
        if !files.is_empty() {
            let window = match target {
                WindowTarget::Instrument(id) => {
                    crate::plugin_file_drop::DropWindow::Instrument(*id)
                }
                WindowTarget::Effect(_, slot) => {
                    crate::plugin_file_drop::DropWindow::Effect(slot.clone())
                }
            };
            self.drop_files_on_plugin_window(window, files);
        }
        bar.space_toggled
    }

    /// Reloads the instrument or effect at `target` from its kept state.
    fn reload_plugin(&mut self, target: MissingTarget) {
        match target {
            MissingTarget::Effect(chain, slot) => self.reload_effect(chain, slot),
            MissingTarget::Instrument(track) => self.reload_instrument(track),
        }
    }

    /// A wrapper's scale pill picked `percent` (`None`: Auto) for the plugin
    /// with `key`, its GUI already destroyed: remembered for the plugin, and
    /// the recreate cooldown starts.
    pub(super) fn apply_gui_scale_pick(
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
            self.status
                .error(format!("Could not save the plugin scale: {e}"));
        }
    }

    /// A wrapper's keyboard pill was clicked for the plugin with `key`:
    /// remembered for the plugin (`on`: typing here).
    pub(super) fn apply_keys_to_plugin_pick(
        &mut self,
        key: Option<crate::plugin_key::PluginKey>,
        on: bool,
    ) {
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_keys_to_plugin(&key, on) {
            self.status
                .error(format!("Could not save the keys setting: {e}"));
        }
    }

    /// A wrapper's sleep checkbox was toggled for the plugin with `key`: remembered for the
    /// plugin and applied to this instance at once (`readouts` is its audio half's flag).
    pub(super) fn apply_may_sleep_pick(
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
            self.status
                .error(format!("Could not save the sleep setting: {e}"));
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
            self.status
                .error(format!("Could not save the Keep on one core setting: {e}"));
        }
    }

    /// A "Crash protection (sandbox)" toggle for the plugin with `key`: saved for every
    /// instance, but only the instance at `target` is reloaded, so it moves in or out of
    /// its host child at once. Not an undo step.
    pub(crate) fn apply_crash_protection_pick(
        &mut self,
        key: Option<crate::plugin_key::PluginKey>,
        on: bool,
        target: MissingTarget,
        name: &str,
    ) {
        let Some(key) = key else {
            return;
        };
        if let Err(e) = self.web_catalog.prefs.set_sandboxed(&key, on) {
            self.status
                .error(format!("Could not save the crash protection setting: {e}"));
            return;
        }
        self.reload_plugin(target);
        // A reload that failed left the old instance and its error in the Status bar.
        if self.runs_sandboxed(target) == Some(on) {
            self.status.info(format!(
                "{name} now runs {} crash protection",
                if on { "with" } else { "without" }
            ));
        }
    }

    /// Whether the plugin at `target` runs in a host child; `None` if it is gone.
    fn runs_sandboxed(&self, target: MissingTarget) -> Option<bool> {
        match target {
            MissingTarget::Effect(chain, slot_id) => self
                .effect_chain(chain)?
                .snapshot()
                .into_iter()
                .find(|s| s.id == slot_id)
                .map(|s| s.sandboxed()),
            MissingTarget::Instrument(track_id) => self
                .tracks
                .iter()
                .find(|t| t.id == track_id)
                .map(|t| t.track.instrument_sandboxed()),
        }
    }
}
