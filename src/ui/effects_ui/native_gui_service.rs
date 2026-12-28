//! Embedding a plugin's native GUI in a wrapper: the `PluginGuiAccess` trait over a track or an effect slot, the hidden-GUI service schedule, companion placement.

use super::*;
use crate::embedded_gui::Dock;
use crate::ui::pace::repaint_delay_for;

// Shared native-GUI embedding, driving both the instrument-editor and
// effect-editor wrappers: `clap.gui` has no instrument/effect concept.

/// Reaches a loaded plugin's native GUI through either an instrument
/// track's `Arc<TrackHandle>` or an effect chain's `Arc<EffectSlot>`, so
/// `draw_native_gui_or_fallback` has one implementation. Each method takes
/// its own short-lived lock.
pub(in crate::ui) trait PluginGuiAccess {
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
    /// Whether the created GUI reports a fixed size (the plugin refuses `can_resize`);
    /// false before it exists, so its window stays resizable until the size is known.
    fn gui_fixed_size(&self) -> bool {
        false
    }
}

/// What owns a plugin's main-thread half (`plugin_gui::NativeGui`): a
/// track's instrument or an effect slot.
pub(super) trait NativeGuiOwner {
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
        &self.host.gui_supported_cache
    }
}

/// Every method runs through the owner's `native_gui` mutex, a plain
/// blocking lock the audio thread never touches, for CLAP and VST3 alike.
///
/// The second field is the plugin's library file: a web-installed plugin's first GUI
/// creation then runs under an editor marker (`web_catalog::editor_marks`), and while its
/// marker was left behind by a crash the GUI is not created at all (Retry clears it).
pub(super) struct NativeGuiAccess<'a, O: NativeGuiOwner>(
    pub(super) &'a O,
    pub(super) Option<&'a std::path::Path>,
);

impl<O: NativeGuiOwner> NativeGuiAccess<'_, O> {
    fn held(&self) -> bool {
        self.1
            .is_some_and(crate::web_catalog::editor_marks::is_held)
    }
    fn mark(&self) -> Option<crate::web_catalog::probe::Guard> {
        self.1.and_then(crate::web_catalog::editor_marks::arm)
    }
    /// Whether the plugin's window is one of its host child's own, whose keys the DAW takes.
    pub(super) fn in_childs_window(&self) -> bool {
        self.0
            .with_native_gui(|gui| gui.sandboxed() && gui.external_window())
            .unwrap_or(false)
    }
}

/// The keys pressed in `owner`'s plugin window that are the DAW's, the plugin asked first: from
/// the docked companion (its own event queue, never `ctx.input`) or from a window of a host
/// child. `grab_for` picks what is taken from the plugin, told whether that window has the
/// focus. `None` with no such window.
// LINUX-CHECK: with a native editor focused and its keyboard pill off, Space plays and stops,
// letters play notes, a digit reaches the plugin, and a held letter's note ends when another
// program gets the focus.
pub(super) fn route_editor_keys(
    owner: &impl NativeGuiOwner,
    embedded_gui: Option<&mut crate::embedded_gui::EmbeddedPluginGui>,
    mut grab_for: impl FnMut(bool) -> crate::embedded_gui::KeyGrab,
) -> Option<crate::embedded_gui::RoutedKeys> {
    let Some(gui) = embedded_gui else {
        return owner
            .with_native_gui(|g| g.external_window_keys(&mut grab_for))
            .flatten();
    };
    let grab = grab_for(gui.has_input_focus());
    gui.set_key_grab(grab);
    Some(gui.route_keys(|key| owner.with_native_gui(|g| g.key_event(key)).unwrap_or(false)))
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
    fn gui_fixed_size(&self) -> bool {
        self.0
            .with_native_gui(|gui| gui.gui_created() && !gui.can_resize())
            .unwrap_or(false)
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

/// While a wrapper is hidden but its native GUI still exists, the GUI is
/// serviced at most this often: enough to keep a VST3 view's X11 queue
/// and a CLAP plugin's message loop drained, without frames at its
/// timers' full rate for a window nobody sees.
const HIDDEN_GUI_SERVICE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// How often a frame runs while a relayed file drag is in progress.
const DROP_RELAY_TICK: std::time::Duration = std::time::Duration::from_millis(250);

/// The files the XDND relay took from drops on this wrapper's docked GUI since the last frame,
/// to join the egui-dropped ones (`WrapperBarOutcome::dropped_files`).
pub(in crate::ui) fn take_relayed_drops(
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
) -> Vec<std::path::PathBuf> {
    embedded_gui
        .as_mut()
        .map(|win| win.take_dropped_files())
        .unwrap_or_default()
}

/// How soon the next frame comes while a companion window is still
/// looking for its wrapper to dock into.
const DOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

/// Schedules the frame that next services a native GUI, `next` from its
/// `pump` (nothing if it has nothing scheduled), no sooner than `floor`.
pub(super) fn schedule_native_gui_service(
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
/// Created visible: see `WindowPlacements::place`.
pub(in crate::ui) fn plugin_wrapper_builder(
    viewport_id: egui::ViewportId,
    title: impl Into<String>,
) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(title)
        .with_app_id(crate::embedded_gui::wrapper_app_id(viewport_id))
        .with_min_inner_size([MIN_WRAPPER_WIDTH, WRAPPER_BAR_HEIGHT])
}

/// What a plugin window lets the user resize: a panel that gains nothing from more room
/// states `Fixed` or `Width`, one that does (a plugin's own GUI that can resize, the
/// generic list, the Sampler) `Both`. Every bundled panel states it beside its size
/// (`dedicated_effect_window_size`, the instrument size match).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum PanelResize {
    Fixed,
    Width,
    Both,
}

impl PanelResize {
    /// The fact for a plugin with no bundled panel: its own GUI is as resizable as the
    /// plugin says, anything else (the generic list, no GUI yet) is free.
    pub(in crate::ui) fn third_party(native_shown: bool, access: &impl PluginGuiAccess) -> Self {
        if native_shown && access.gui_fixed_size() {
            Self::Fixed
        } else {
            Self::Both
        }
    }

    /// Applies the fact to a wrapper's builder, `size` being the window's inner size
    /// (a width-only window keeps its height); no window is narrower than its bar needs
    /// (`floor`, from `bar_floor`).
    pub(in crate::ui) fn apply(
        self,
        builder: egui::ViewportBuilder,
        size: [f32; 2],
        floor: f32,
    ) -> egui::ViewportBuilder {
        match self {
            Self::Fixed => builder
                .with_resizable(false)
                .with_min_inner_size([floor, WRAPPER_BAR_HEIGHT]),
            Self::Width => builder
                .with_resizable(true)
                .with_min_inner_size([floor, size[1]])
                .with_max_inner_size([f32::INFINITY, size[1]]),
            Self::Both => builder
                .with_resizable(true)
                .with_min_inner_size([floor, WRAPPER_BAR_HEIGHT]),
        }
    }
}

/// The widest a `Width` window may grow: finite, because egui-winit reads a maximum with a
/// non-finite axis as no maximum at all, which would unpin the height too.
pub(super) const MAX_WRAPPER_WIDTH: f32 = 16384.0;

/// Fits the wrapper window to `content` (the panel's size) the first time it is asked and
/// whenever it changes, never every frame: each viewport command asks for a repaint. The last
/// size sent is kept per window (`key`, `window`) in `ui.memory`. A `Width` window pins its
/// height by minimum and maximum, so those follow the new height too, or the window would
/// clamp the inner size back, and its minimum width is the content's own width (the panel's
/// design width). `bar_floor` is the floor the window opened with, so a fit never jumps.
/// `true` when it sent.
pub(in crate::ui) fn fit_window_on_change(
    ui: &egui::Ui,
    key: &'static str,
    window: usize,
    content: egui::Vec2,
    resize: PanelResize,
    bar_floor: f32,
) -> bool {
    let sent_id = egui::Id::new((key, window));
    let previous = ui.memory(|m| m.data.get_temp::<egui::Vec2>(sent_id));
    if previous == Some(content) {
        return false;
    }
    ui.memory_mut(|m| m.data.insert_temp(sent_id, content));
    let size = wrapper_window_size(content, bar_floor);
    if resize == PanelResize::Width {
        let min = egui::ViewportCommand::MinInnerSize(size);
        let max = egui::ViewportCommand::MaxInnerSize(egui::vec2(MAX_WRAPPER_WIDTH, size.y));
        // The minimum never passes the maximum, not even between two commands.
        let growing = previous.is_none_or(|p| wrapper_window_size(p, bar_floor).y < size.y);
        let (first, second) = if growing { (max, min) } else { (min, max) };
        ui.ctx().send_viewport_cmd(first);
        ui.ctx().send_viewport_cmd(second);
    }
    send_wrapper_size(ui.ctx(), size, "its panel changed");
    true
}

/// Sizes the calling wrapper's window; the one place that does, so that the log shows every
/// size a window was sent, and `why`.
pub(super) fn send_wrapper_size(ctx: &egui::Context, size: egui::Vec2, why: &str) {
    crate::embedded_gui::gui_debug!(
        "wrapper {:?}: sent size {size:?} (points, scale {}): {why}",
        ctx.viewport_id(),
        ctx.pixels_per_point()
    );
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
}

/// Forgets the size [`fit_window_on_change`] last sent for a window that closed: its next open
/// starts at the panel's default size, so the first frame must send the content's.
pub(in crate::ui) fn forget_fitted_size(ctx: &egui::Context, key: &'static str, window: usize) {
    ctx.memory_mut(|m| m.data.remove::<egui::Vec2>(egui::Id::new((key, window))));
}

/// A bundled panel's window: its inner size and what the user may resize.
#[derive(Clone, Copy, Debug)]
pub(in crate::ui) struct PanelWindow {
    pub size: [f32; 2],
    pub resize: PanelResize,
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
/// The GUI is shown only once docked (`EmbeddedPluginGui::try_dock`), and then
/// exactly while its wrapper is: the X server maps and unmaps it with the
/// wrapper, so nothing here reacts to focus or window moves. True when
/// docking gave up: the caller turns to the wrapper's own controls.
///
/// `any_gui_destroyed_at`: no GUI is created within
/// `GUI_RECREATE_COOLDOWN_SECS` of any plugin's destroy. `gui_scale` is
/// what the GUI is created at (`native_gui_scale`).
///
/// Known, accepted (2026-11-13): when a native `create` fails (in process too) the fallback is
/// drawn where it cannot be seen, so the Native tab stays empty. The user is expected to
/// check the Generic tab; fix when users report being lost.
#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn draw_native_gui_or_fallback(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    active_tab_is_native: bool,
    gui: &dyn PluginGuiAccess,
    gui_scale: f32,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
    gui_hidden_since: &mut Option<f64>,
    any_gui_destroyed_at: Option<f64>,
    route_drops: bool,
    overflow_hint_salt: impl std::hash::Hash,
    slot_label: &str,
    draw_fallback: impl FnOnce(&mut egui::Ui),
) -> bool {
    // The frame trace's "native gui" time: the plugin's service, without the fallback panel.
    let started = std::time::Instant::now();
    let mut fallback_took = std::time::Duration::ZERO;
    let gave_up = draw_native_gui_or_fallback_inner(
        ctx,
        ui,
        active_tab_is_native,
        gui,
        gui_scale,
        embedded_gui,
        gui_hidden_since,
        any_gui_destroyed_at,
        route_drops,
        overflow_hint_salt,
        slot_label,
        |ui| {
            let fallback_started = std::time::Instant::now();
            draw_fallback(ui);
            fallback_took = fallback_started.elapsed();
        },
    );
    crate::app_state::add_native_gui_time(started.elapsed().saturating_sub(fallback_took));
    gave_up
}

#[allow(clippy::too_many_arguments)]
fn draw_native_gui_or_fallback_inner(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    active_tab_is_native: bool,
    gui: &dyn PluginGuiAccess,
    gui_scale: f32,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
    gui_hidden_since: &mut Option<f64>,
    any_gui_destroyed_at: Option<f64>,
    route_drops: bool,
    overflow_hint_salt: impl std::hash::Hash,
    slot_label: &str,
    draw_fallback: impl FnOnce(&mut egui::Ui),
) -> bool {
    if !active_tab_is_native {
        // Switched away from the Native tab while embedded: hide, don't
        // destroy; the hidden clock starts (once: this runs every frame
        // the Generic tab shows).
        if let Some(win) = embedded_gui.as_mut() {
            win.hide();
            if !win.plugin_parented() {
                draw_fallback(ui);
                return false;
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
        return false;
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
                send_wrapper_size(ctx, target, "the plugin GUI was created");
            }
        }
    }

    // Parent the plugin into the companion only once the companion is docked
    // and mapped (see the doc comment).
    let mut just_redocked = false;
    if let Some(win) = embedded_gui.as_mut() {
        let was_docked = win.is_docked();
        match win.try_dock(&crate::embedded_gui::wrapper_app_id(ctx.viewport_id())) {
            Dock::Show => {}
            Dock::Wait => {
                win.pump();
                schedule_native_gui_service(ctx, Some(DOCK_RETRY_INTERVAL), DOCK_RETRY_INTERVAL);
                return false;
            }
            Dock::GiveUp => return true,
        }
        // baseview selects its events on the new parent only after it sees
        // the ReparentNotify; mapping a frame after a re-dock lets it, so the
        // map isn't lost.
        just_redocked = !was_docked && win.plugin_parented();
        if !win.plugin_parented() {
            if let Some(native_size) = gui.gui_create(gui_scale, max_native_size(ctx)) {
                let ppp = ctx.pixels_per_point();
                let (w, h) = clamped_native_size(native_size, content_rect, ppp);
                let (x, y) = companion_origin(content_rect, ppp);
                win.sync_rect(x, y, w, h);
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
        crate::embedded_gui::gui_debug!("{slot_label}: the plugin closed its own GUI");
        gui.gui_destroy();
        *embedded_gui = None;
    }

    if let Some(win) = embedded_gui.as_mut() {
        // Actively shown this frame: tell the plugin (a no-op unless it
        // was hidden).
        gui.gui_show();
        *gui_hidden_since = None;

        let ppp = ctx.pixels_per_point();
        // Files dragged from the file manager reach the docked plugin GUI through the XDND
        // relay (`take_relayed_drops` collects what it took itself); a web page must not get
        // them (it would navigate to the file), so its caller says no.
        win.route_os_drops_to_plugin(route_drops && win.plugin_parented());
        // The wrapper, or the plugin's own window inside it, has the keys.
        let focused = ctx.input(|i| i.focused) || win.has_input_focus();
        gui.gui_set_focus(focused);

        // Drain a plugin-initiated resize before computing this frame's
        // target size, so `content_rect` reflects it next frame instead
        // of fighting it.
        if let Some((w, h)) = gui.gui_take_pending_resize() {
            // The same rule as the first open: the GUI plus bar and margins,
            // within the screen.
            let size = capped_wrapper_size((w, h), max_native_size(ctx), ppp);
            send_wrapper_size(ctx, size, &format!("the plugin asked for {w}x{h} px"));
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
        } else {
            let (x, y) = companion_origin(content_rect, ppp);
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
        if win.drop_relay_active() {
            // A relayed drag's timeout needs a frame without any input.
            schedule_native_gui_service(ctx, Some(DROP_RELAY_TICK), DROP_RELAY_TICK);
        }
    } else {
        draw_fallback(ui);
    }
    false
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

/// Where the companion goes inside its wrapper, in physical pixels.
fn companion_origin(content_rect: egui::Rect, ppp: f32) -> (i32, i32) {
    (
        (content_rect.min.x * ppp).round() as i32,
        (content_rect.min.y * ppp).round() as i32,
    )
}
