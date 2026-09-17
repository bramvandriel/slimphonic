//! The Filters & Effects pane (the selected track's or Master's effect
//! chain, plus a read-only summary of its current inputs/outputs — actual
//! routing *management*, pulling and dropping cables, is the Mixer pane's
//! job, not this one's), the effect-chain widget itself, and every
//! instrument/effect editor pop-out window. The knob-cluster helpers those
//! editors are built from live in `ui/widgets.rs`.

use crate::lock::LockIgnorePoison;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use super::tracks::track_color;
use super::widgets::{
    draw_adsr_knob_cluster, knob_ui, percent_of_control, right_aligned_knob, AdsrLabels,
    KnobFormat, KnobSize, ADSR_PARAM_NAMES,
};
use crate::clap_host::ClapMenuItem;
use crate::{
    blend_color, effects, instrument_viewport_id, parameters, theme, truncate_label, AnyPluginInfo,
    ClapInstrumentHandle, DragPayload, InstrumentSlot, RouteTarget, SlimphonyApp,
    Vst3InstrumentHandle,
};

fn effect_viewport_id(slot_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("effect_editor", slot_id))
}

/// Turns drained `clap.undo` host callbacks (`ClapEffect`/`ClapInstrument
/// ::drain_undo_events`) into real `SlimphonyApp` undo/redo actions —
/// shared by `draw_effect_windows`/`draw_instrument_windows`, both of
/// which collect events while a borrow of `self.tracks`/`self.audio` is
/// still live and apply them here afterward (see either function's own
/// doc comment for why).
///
/// `ChangeMade` without a preceding `BeginChange` is a best-effort
/// fallback (push a snapshot *now*, even though the plugin's own edit
/// has technically already landed by the time this runs) — see `clap_
/// host::PendingUndoEvent::ChangeMade`'s own doc comment for the named
/// limitation that implies. A well-behaved plugin calling `begin_change`
/// first (this host answers it by pushing a snapshot immediately,
/// *before* the edit lands) doesn't have this problem.
fn apply_undo_events(app: &mut SlimphonyApp, events: Vec<crate::clap_host::PendingUndoEvent>) {
    use crate::clap_host::PendingUndoEvent;
    for event in events {
        match event {
            PendingUndoEvent::BeginChange => app.push_app_undo(),
            PendingUndoEvent::CancelChange => app.cancel_pending_undo(),
            PendingUndoEvent::ChangeMade => app.push_app_undo(),
            PendingUndoEvent::RequestUndo => app.undo(),
            PendingUndoEvent::RequestRedo => app.redo(),
        }
    }
}

/// Renders a `clap.context-menu` item list (`clap_host::ClapMenuItem`)
/// into an already-open `egui` menu, calling `on_click(action_id)` for
/// whichever entry the user picks. Deliberately flattened, not a true
/// nested flyout: `BeginSubmenu`/`EndSubmenu` just become an italic
/// section header + separator rather than an actual nested `egui::Ui::
/// menu_button` — every item is still reachable and clickable, this
/// just doesn't visually group a deep menu the exact way the plugin's
/// own structure intended. A reasonable, named scope cut (real nesting
/// needs a small recursive parse over the flat Begin/End-marked list,
/// which fights `egui::Response::context_menu`'s own `FnOnce` closure
/// shape more than this feature is worth spending more time on right
/// now) rather than a silent gap.
fn draw_clap_menu_items(ui: &mut egui::Ui, items: &[ClapMenuItem], mut on_click: impl FnMut(u32)) {
    for item in items {
        match item {
            ClapMenuItem::Entry {
                label,
                enabled,
                action_id,
            } => {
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
                    .add_enabled(*enabled, egui::Checkbox::new(&mut checked_mut, label))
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

/// Root note every bundled instrument plugin uses for its "Test Note"
/// button — C5, the same "C4 = middle C = 60" convention the old
/// hardcoded Sampler used.
pub(crate) const TEST_NOTE: u8 = 72;
/// Every effect-chain slot box (`draw_effect_chain_ui`) is this exact
/// size, regardless of how much it's showing today — a slot with few
/// parameters looks the same size as one with many, and adding a new
/// one to the chain never reflows the others taller or shorter. Wide/
/// tall enough for the name+Bypass row, a separator, and several rows
/// of the slot's own generic parameter knobs (`right_aligned_knob`,
/// `KnobSize::S`) below — a slot with more parameters than fit just
/// scrolls (`draw_effect_chain_ui`'s own inner `ScrollArea::vertical`)
/// rather than growing the box.
const EFFECT_SLOT_WIDTH: f32 = 150.0;
const EFFECT_SLOT_HEIGHT: f32 = 160.0;
/// Rough vertical budget the name+Bypass row, separator, and their own
/// spacing take out of `EFFECT_SLOT_HEIGHT` before the parameter
/// `ScrollArea` gets whatever's left — kept as its own constant so the
/// `ScrollArea`'s `max_height` and the fixed row heights above it stay
/// in agreement without repeating the same number.
const EFFECT_SLOT_HEADER_HEIGHT: f32 = 34.0;
/// Height of the instrument-editor wrapper's top bar — see
/// `draw_instrument_windows`.
const WRAPPER_BAR_HEIGHT: f32 = 28.0;
/// Matches `egui::Frame::central_panel`'s own default `inner_margin` (8pt
/// on every side) — the wrapper window's target size (see
/// `wrapper_size_for_native`) adds this back on top of a plugin's native
/// GUI size so the *reserved content rect*, which `CentralPanel` insets by
/// exactly this much before our code ever sees it, ends up exactly the
/// right size instead of a bit too small.
const CENTRAL_PANEL_MARGIN: f32 = 8.0;

/// The wrapper window's own logical `InnerSize`/`MinInnerSize` for a
/// native GUI reporting `native_size` physical pixels — its own size plus
/// the wrapper bar and `CentralPanel`'s default margin, converted to
/// logical points at `ppp`. Shared by the one-time snap-to-native-size on
/// embed and the min-size floor enforced for a non-resizable plugin (see
/// `draw_instrument_windows`) so both agree on exactly what "big enough"
/// means.
fn wrapper_size_for_native(native_size: (u32, u32), ppp: f32) -> egui::Vec2 {
    egui::vec2(
        native_size.0 as f32 / ppp + 2.0 * CENTRAL_PANEL_MARGIN,
        native_size.1 as f32 / ppp + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
    )
}

// ============================================================
// Shared native-GUI embedding — one implementation driving both the
// instrument-editor wrapper (`draw_instrument_windows`) and the
// effect-editor wrapper (`draw_effect_editor_window`). `clap.gui` is a
// plain plugin-level extension with no "instrument vs effect" concept
// in the spec — a hosted filter (Surge XT's own effects, say) can
// implement it exactly as validly as a hosted synth can — so there was
// never a real reason for only instruments to get a Native tab. See
// `clap_host.rs`'s own `ClapGui` for the host-side half of this same
// dedup.
// ============================================================

/// Reaches a loaded CLAP plugin's own `clap.gui` surface, whichever
/// concrete type the caller is actually driving (an instrument track's
/// `Arc<TrackHandle>`, or an effect chain's `Arc<EffectSlot>`) — see
/// `InstrumentGuiAccess`/`EffectGuiAccess`, the only two
/// implementations. Each method re-acquires its own short-lived lock
/// internally (`with_clap_instrument_mut`/`with_clap_effect_mut`), the
/// exact same per-call granularity those were already used at before
/// this trait existed — nothing here changes real-time-safety or
/// locking behavior, just where the "which concrete plugin type is
/// this" downcast happens, so `draw_native_gui_or_fallback` (the one
/// thing actually written against this trait) can drive either through
/// one shared implementation instead of two copies of the same dance.
trait PluginGuiAccess {
    fn gui_supported(&self) -> bool;
    fn gui_create(&self) -> Option<(u32, u32)>;
    fn gui_embed(&self, x11_window: u64) -> bool;
    fn gui_show(&self);
    fn gui_hide(&self);
    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)>;
    fn gui_pump(&self);
    fn gui_take_pending_resize(&self) -> Option<(u32, u32)>;
    fn gui_was_closed(&self) -> bool;
    fn gui_destroy(&self);
}

struct InstrumentGuiAccess<'a>(&'a Arc<crate::audio::TrackHandle>);

// Every method here runs through `TrackHandle::with_clap_gui_mut` — a
// plain blocking lock, safe to use unconditionally now because that
// mutex is never touched by the audio thread at all (see `clap_gui`'s
// own field doc comment, `audio.rs`, for the full story: before this
// split, every one of these calls shared the *same* lock the audio
// thread holds for the whole duration of that instrument's own
// `process()`, and losing that race often enough — a CPU-heavy plugin
// like Vital — is what read as its native GUI window flickering/
// rebuilding). No more graceful-skip-on-contention needed anywhere here.
impl PluginGuiAccess for InstrumentGuiAccess<'_> {
    // Cached, not re-checked every frame — see `audio::TrackHandle::
    // gui_supported_cache`'s own doc comment: a plugin's own declared
    // GUI support never changes after the first successful check, so
    // `get_or_init`'s closure running once, ever, is deliberate, not
    // just an optimization.
    fn gui_supported(&self) -> bool {
        *self.0.gui_supported_cache().get_or_init(|| {
            self.0
                .with_clap_gui_mut(|gui| gui.gui_supported())
                .unwrap_or(false)
        })
    }
    fn gui_create(&self) -> Option<(u32, u32)> {
        self.0.with_clap_gui_mut(|gui| gui.gui_create()).flatten()
    }
    fn gui_embed(&self, x11_window: u64) -> bool {
        self.0
            .with_clap_gui_mut(|gui| gui.gui_embed(x11_window))
            .unwrap_or(false)
    }
    fn gui_show(&self) {
        let _ = self.0.with_clap_gui_mut(|gui| gui.gui_show());
    }
    fn gui_hide(&self) {
        let _ = self.0.with_clap_gui_mut(|gui| gui.gui_hide());
    }
    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.0
            .with_clap_gui_mut(|gui| gui.gui_set_size(width, height))
            .flatten()
    }
    fn gui_pump(&self) {
        let _ = self.0.with_clap_gui_mut(|gui| gui.gui_pump());
    }
    fn gui_take_pending_resize(&self) -> Option<(u32, u32)> {
        self.0
            .with_clap_gui_mut(|gui| gui.gui_take_pending_resize())
            .flatten()
    }
    fn gui_was_closed(&self) -> bool {
        self.0
            .with_clap_gui_mut(|gui| gui.gui_was_closed())
            .unwrap_or(false)
    }
    fn gui_destroy(&self) {
        let _ = self.0.with_clap_gui_mut(|gui| gui.gui_destroy());
    }
}

struct EffectGuiAccess<'a>(&'a Arc<effects::EffectSlot>);

// Same "try_lock throughout, except the one-shot embed/hide/destroy
// transitions" reasoning as `InstrumentGuiAccess` above.
impl PluginGuiAccess for EffectGuiAccess<'_> {
    // Cached, not a fresh `try_lock` every frame — see `effects::
    // EffectSlot::gui_supported_cache`'s own doc comment.
    fn gui_supported(&self) -> bool {
        *self.0.gui_supported_cache.get_or_init(|| {
            self.0
                .with_clap_effect_mut(|e| e.gui_supported())
                .unwrap_or(false)
        })
    }
    fn gui_create(&self) -> Option<(u32, u32)> {
        self.0
            .try_with_clap_effect_mut(|e| e.gui_create())
            .flatten()
    }
    fn gui_embed(&self, x11_window: u64) -> bool {
        self.0
            .with_clap_effect_mut(|e| e.gui_embed(x11_window))
            .unwrap_or(false)
    }
    fn gui_show(&self) {
        let _ = self.0.try_with_clap_effect_mut(|e| e.gui_show());
    }
    fn gui_hide(&self) {
        let _ = self.0.with_clap_effect_mut(|e| e.gui_hide());
    }
    fn gui_set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.0
            .try_with_clap_effect_mut(|e| e.gui_set_size(width, height))
            .flatten()
    }
    fn gui_pump(&self) {
        let _ = self.0.try_with_clap_effect_mut(|e| e.gui_pump());
    }
    fn gui_take_pending_resize(&self) -> Option<(u32, u32)> {
        self.0
            .try_with_clap_effect_mut(|e| e.gui_take_pending_resize())
            .flatten()
    }
    fn gui_was_closed(&self) -> bool {
        self.0
            .try_with_clap_effect_mut(|e| e.gui_was_closed())
            .unwrap_or(false)
    }
    fn gui_destroy(&self) {
        let _ = self.0.with_clap_effect_mut(|e| e.gui_destroy());
    }
}

/// Draws a plugin's embedded native GUI (Native tab, `clap.gui`) or
/// falls back to `draw_fallback` (the Generic tab, or a plugin with no
/// native GUI at all) — the create/embed/resize-follow/destroy-
/// cooldown/overflow-hint dance, shared by `draw_instrument_windows`
/// and `draw_effect_editor_window`. `embedded_gui`/`gui_hidden_since`
/// are the caller's own per-slot storage for this (`Track`'s or
/// `EffectSlot`'s own fields, named identically on both so this reads
/// the same regardless of which one is calling).
///
/// `active_tab_is_native` is the caller's own `effective_tab ==
/// WrapperTab::Native && gui.gui_supported()` — passed in rather than
/// computed here since the caller also needs `gui_supported` to decide
/// whether to offer the Native tab at all in its own wrapper bar.
///
/// `any_gui_destroyed_at`/the recreate-cooldown guard below: a fast
/// destroy-then-recreate (closing this editor and immediately reopening
/// it) was observed crashing Vital's own EGL/BGFX surface setup outright
/// ("Failed to create surface", `abort()`), almost certainly because its
/// teardown from the previous `destroy()` hadn't actually settled yet.
/// Deliberately keyed off a single *global* timestamp (any plugin's own
/// destroy, not just this one's) — CLAP plugin libraries commonly share
/// process-wide rendering/driver state (that Vital crash bottomed out in
/// `libnvidia-gpucomp.so`, a *driver* library, not anything scoped to one
/// instance), so a create on one instance can just as plausibly race a
/// destroy on a completely different one.
/// `main_window_focused` — `SlimphonyApp::main_window_focused`, one
/// frame stale by the same "cached at the top of `update`" reasoning as
/// that field's own doc comment — combined with this specific wrapper
/// viewport's own `ctx.input(|i| i.focused)` to decide whether the
/// embedded companion window should currently assert itself above other
/// windows at all; see the `win.hide()` call below for why that decision
/// exists.
///
/// `last_wrapper_pos` — the caller's own per-slot storage (same shape
/// as `embedded_gui`/`gui_hidden_since`) for the wrapper's own screen
/// position as of the last frame. Used to detect "the wrapper window is
/// currently being dragged" — many window managers report a window as
/// *not* OS-focused for the duration of an interactive move/resize grab
/// (the WM itself owns the pointer grab), which `own_app_focused` below
/// would otherwise read as "switched away entirely" and unmap the
/// companion window for the whole drag, turning the plugin's own GUI
/// solid black until the drag ends. A window's own screen position
/// changing frame-to-frame is a reliable, focus-independent signal that
/// *this* window is what's actively being interacted with, regardless
/// of what the raw focus flag says.
#[allow(clippy::too_many_arguments)]
fn draw_native_gui_or_fallback(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    active_tab_is_native: bool,
    main_window_focused: bool,
    gui: &dyn PluginGuiAccess,
    embedded_gui: &mut Option<crate::embedded_gui::EmbeddedPluginGui>,
    gui_hidden_since: &mut Option<f64>,
    last_wrapper_pos: &mut Option<(f32, f32)>,
    any_gui_destroyed_at: Option<f64>,
    overflow_hint_salt: impl std::hash::Hash,
    slot_label: &str,
    draw_fallback: impl FnOnce(&mut egui::Ui),
) {
    if !active_tab_is_native {
        // Switched away from the Native tab (or this plugin never had
        // one) while it was embedded — same "not showing it right now,
        // might well come back" situation as closing the whole editor,
        // so it gets the same treatment: hide, don't destroy, and start
        // the same reclaim-it-eventually clock (`destroy_long_hidden_
        // editors`/its effect-side counterpart).
        if embedded_gui.is_some() {
            if let Some(win) = embedded_gui.as_mut() {
                win.hide();
            }
            gui.gui_hide();
            *gui_hidden_since = Some(ctx.input(|i| i.time));
        }
        draw_fallback(ui);
        return;
    }

    // Reserve the space now (before we know whether embedding actually
    // succeeds this frame) so layout doesn't jump once it does.
    let content_rect = ui.available_rect_before_wrap();
    ui.allocate_rect(content_rect, egui::Sense::hover());

    // A plain reopen (the editor was merely hidden) never hits this
    // branch at all — `embedded_gui` stays `Some` the whole time, so
    // this only runs for a genuinely fresh embed. See this function's
    // own doc comment for what the cooldown itself guards against.
    const GUI_RECREATE_COOLDOWN_SECS: f64 = 0.5;
    let now = ctx.input(|i| i.time);
    let cooldown_elapsed = any_gui_destroyed_at
        .is_none_or(|destroyed_at| now - destroyed_at >= GUI_RECREATE_COOLDOWN_SECS);

    if embedded_gui.is_none() && cooldown_elapsed {
        let created = gui.gui_create();
        if let Some(native_size) = created {
            if let Ok(win) = crate::embedded_gui::EmbeddedPluginGui::new() {
                let ok = gui.gui_embed(win.window_id());
                if ok {
                    *embedded_gui = Some(win);
                    // Snap to the plugin's own preferred size once,
                    // right now — after this the user is free to
                    // resize the window (a fixed literal passed to
                    // `with_inner_size` on every subsequent frame
                    // doesn't fight a manual resize — egui's own
                    // viewport-builder diffing only reacts to a
                    // *changed* value, not the window's live actual
                    // size).
                    let ppp = ctx.pixels_per_point();
                    let target = wrapper_size_for_native(native_size, ppp);
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
                }
                // `ok == false`: `win`'s Drop destroys the companion
                // X11 window again; falls through to the fallback panel
                // below.
            }
        }
    }

    // A plugin that reported its GUI closed on its own (spec says this
    // "shouldn't normally" happen for an embedded, non-floating GUI
    // like ours, but a plugin is free to do it anyway) tears down the
    // same way the wrapper window's own close would.
    let plugin_closed_its_gui = embedded_gui.is_some() && gui.gui_was_closed();
    if plugin_closed_its_gui {
        gui.gui_destroy();
        *embedded_gui = None;
        *gui_hidden_since = None;
    }

    if let Some(win) = embedded_gui.as_mut() {
        // We're actively showing it this frame — tell the plugin so
        // (idempotent, same trust already placed in calling `gui_
        // create`/`gui_set_size` every frame below regardless of
        // whether anything actually changed), and clear any hidden-
        // since timestamp so a reclaim timer doesn't destroy an editor
        // that's plainly open right now.
        gui.gui_show();
        *gui_hidden_since = None;

        // See `last_wrapper_pos`'s own doc comment: a window that's
        // currently moving is unambiguously still "in use" by this app,
        // regardless of what the OS focus flag reports during the WM's
        // own move/resize grab.
        let current_pos = ctx
            .input(|i| i.viewport().inner_rect)
            .map(|r| (r.min.x, r.min.y));
        let window_is_moving = matches!((last_wrapper_pos.as_ref(), current_pos.as_ref()), (Some(last), Some(current)) if last != current);
        if let Some(pos) = current_pos {
            *last_wrapper_pos = Some(pos);
        }

        // `win.has_input_focus()` — the missing signal: X11 focus can
        // be on the companion window's own subtree (the user actively
        // clicking/typing inside the plugin's own GUI) without either
        // the main app window or this wrapper's own viewport reading
        // as focused, since that's a genuinely different top-level X11
        // window. Without this, the very first click inside a plugin's
        // embedded content read as "switched to a different app
        // entirely" and unmapped it — see that method's own doc
        // comment for the full mechanism.
        let own_app_focused = main_window_focused
            || ctx.input(|i| i.focused)
            || window_is_moving
            || win.has_input_focus();
        if !own_app_focused {
            // The companion window is X11 `override_redirect` (see
            // `embedded_gui.rs`'s own doc comment for why) — which
            // floats above every *normal* window regardless of focus,
            // including a completely unrelated application's once the
            // user has switched away from this app entirely (reported
            // directly: Vital's own GUI stayed on top of whatever the
            // user clicked into next). X11 has no way to ask an
            // override-redirect window to merely stop floating above
            // the normal stacking order while staying mapped, so
            // unmapping it here is the only reliable fix. Deliberately
            // *not* the same as `gui_hide`'s heavier "the editor closed/
            // switched tabs" treatment above — the plugin itself is
            // never told it's hidden, and `gui_hidden_since`'s reclaim
            // timer never starts, since this is expected to reverse the
            // instant focus comes back. `win`'s own `rect` resets to
            // `None`, so the next frame this app (or this specific
            // wrapper) regains focus, the `sync_rect` call below
            // naturally remaps and repositions it — the same "just
            // shown" path a fresh embed takes, MINUS that path's own
            // focus-steal (`hide_for_focus_loss`, not plain `hide` —
            // see that method's own doc comment for the self-sustaining
            // flicker loop stealing focus back here would cause).
            win.hide_for_focus_loss();
        } else {
            // Drain a plugin-initiated resize (e.g. a size preset
            // picked inside its own GUI) *before* computing this
            // frame's target size below — sending the wrapper-resize
            // command first means `content_rect` (read fresh at the top
            // of this call, once per frame) reflects it as soon as the
            // OS applies it, rather than this frame's still-stale
            // `content_rect` immediately fighting the plugin's own
            // request.
            if let Some((w, h)) = gui.gui_take_pending_resize() {
                let ppp = ctx.pixels_per_point();
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    w as f32 / ppp,
                    h as f32 / ppp + WRAPPER_BAR_HEIGHT,
                )));
            }

            // Always *try* to follow the wrapper's own reserved content
            // rect, regardless of what the plugin claims about its own
            // resizability — the CLAP spec doesn't gate `set_size()` on
            // it, and in practice Vital honors a `set_size()` call and
            // shrinks its own content to fit even though it reports
            // itself as non-resizable. `gui_set_size()` returns the
            // size the plugin actually applied (after its own `adjust_
            // size()` rounding — see `ClapGui::set_size`'s own doc
            // comment for why that, rather than the size we asked for,
            // is load-bearing here: a plugin with size constraints
            // (fixed aspect ratio, integer scale steps) silently
            // applies its own adjusted size regardless of what we
            // requested, and syncing the companion window to our
            // *requested* size instead of what was actually applied
            // left it fighting the plugin's own layout every frame,
            // which is what the visible "plugin keeps resizing"/
            // flicker symptom traced back to). A plugin that genuinely
            // refuses falls back to its native size — either way, still
            // clamped to never exceed the *current* content rect: the
            // companion window is a separate top-level X11 window (see
            // `embedded_gui.rs`), not a true child, so nothing else
            // would clip an oversized one, and without this clamp a
            // plugin that refused to shrink would leave a stray black
            // rectangle hanging past the wrapper's edges instead of
            // shrinking with it.
            let native_size = gui.gui_create();
            if let Some(inner) = ctx.input(|i| i.viewport().inner_rect) {
                let ppp = ctx.pixels_per_point();
                let content_w = (content_rect.width() * ppp).round() as u32;
                let content_h = (content_rect.height() * ppp).round() as u32;
                let applied_size = gui.gui_set_size(content_w.max(1), content_h.max(1));
                let (mut target_w, mut target_h) =
                    applied_size.unwrap_or_else(|| native_size.unwrap_or((content_w, content_h)));
                target_w = target_w.min(content_w.max(1));
                target_h = target_h.min(content_h.max(1));
                let x = ((inner.min.x + content_rect.min.x) * ppp).round() as i32;
                let y = ((inner.min.y + content_rect.min.y) * ppp).round() as i32;
                win.sync_rect(x, y, target_w, target_h);
                // The plugin didn't honor the resize and its own native
                // size overflows what's currently available — a clear,
                // visible signal rather than just missing controls with
                // no explanation. See `embedded_gui.rs`'s own doc
                // comment for why a real scrollable viewport isn't
                // implemented here (the companion window has no true
                // child-window clipping to pan within safely).
                if applied_size.is_none() {
                    if let Some(native) = native_size {
                        if native.0 > content_w || native.1 > content_h {
                            let msg = format!("{slot_label} needs at least {}x{} — enlarge this window to see all of it", native.0, native.1);
                            egui::Area::new(egui::Id::new((
                                "gui_overflow_hint",
                                overflow_hint_salt,
                            )))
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
            }
        }
        win.pump();
        gui.gui_pump();
        // Keep repainting continuously while a native GUI is open, so
        // its `clap.timer-support` heartbeat (what a JUCE-toolkit
        // plugin like Vital animates off) actually gets serviced at a
        // reasonable rate rather than only whenever something else
        // causes a repaint.
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    } else {
        draw_fallback(ui);
    }
}

/// Picks between TriadicSynth's own dedicated panel (`triadic_synth_ui::draw_
/// triadic_synth_panel` — its ~50-param control set stopped fitting the
/// generic name-matching panel's assumptions, see that module's own doc
/// comment), the bundled Sampler's own dedicated panel (`sampler_ui::
/// draw_sampler_panel` — a waveform view with loop markers, `plans/
/// G.BetterSampler.md` phase 5), and the generic one every other CLAP
/// instrument still uses, by exact plugin id — not name, so a
/// third-party plugin happening to also call itself "Triadic Synth"/"Sampler"
/// can't accidentally trigger either dedicated panel.
fn draw_instrument_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    test_note_held: &mut bool,
    sampler_waveform_cache: &mut super::sampler_ui::WaveformCache,
    tempo_bpm: f32,
    beats_per_bar: u32,
) {
    if handle.plugin_id == crate::BUNDLED_TRIADIC_SYNTH_ID {
        super::triadic_synth_ui::draw_triadic_synth_panel(ui, handle, track, test_note_held);
    } else if handle.plugin_id == crate::BUNDLED_SAMPLER_ID {
        super::sampler_ui::draw_sampler_panel(
            ui,
            handle,
            track,
            sampler_waveform_cache,
            tempo_bpm,
            beats_per_bar,
        );
    } else if handle.plugin_id == crate::BUNDLED_DRUMKIT_ID {
        super::drumkit_ui::draw_panel(ui, handle, track);
    } else {
        draw_generic_instrument_panel(ui, handle, track, test_note_held);
    }
}

/// The VST3 instrument panel — no dedicated per-plugin layout (no ADSR/
/// oscillator-cluster special-casing the way the CLAP generic panel
/// applies to the *bundled* TriadicSynth/Sampler's own param names; a
/// third-party VST3 instrument's params are shown as plain sliders
/// only), and no native-GUI fallback plumbing (`vst3_host.rs` doesn't
/// implement `IPlugView` embedding yet — see that module's own doc
/// comment). A Test Note button plus one slider per control is the
/// whole of this pass's own VST3 instrument editor.
fn draw_vst3_instrument_panel(
    ui: &mut egui::Ui,
    handle: &Arc<Vst3InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    test_note_held: &mut bool,
) {
    ui.horizontal(|ui| {
        let test_btn = ui.button("Test Note (hold)");
        if test_btn.is_pointer_button_down_on() {
            if !*test_note_held {
                track.note_on(TEST_NOTE, 100);
                *test_note_held = true;
            }
        } else if *test_note_held {
            track.note_off(TEST_NOTE);
            *test_note_held = false;
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for control in &handle.controls {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(&control.name).truncate());
                let mut value = control.value.get();
                let resp = ui.add(egui::Slider::new(&mut value, control.min..=control.max));
                if resp.changed() {
                    parameters::record_control_touch(control);
                    control.value.set(value);
                }
                // See `ui/widgets.rs`'s `labeled_knob_control_sized` for
                // why this exists.
                if resp.drag_started() {
                    control.set_user_controlled(true);
                } else if resp.drag_stopped() {
                    control.set_user_controlled(false);
                }
            });
        }
    });
}

/// The generic instrument-editor panel: works identically for the
/// bundled Sampler and any other CLAP instrument plugin (besides
/// TriadicSynth, which gets its own dedicated panel — see `draw_instrument_
/// panel`) — no special-cased per-instrument GUI code for any of these.
/// A press-and-hold Test Note button (works for any instrument via
/// plain note-on/off), the loaded sample's file name if the plugin has
/// one, the ADSR knob cluster if the plugin's params match
/// `ADSR_PARAM_NAMES`, and a plain slider for every other param.
fn draw_generic_instrument_panel(
    ui: &mut egui::Ui,
    handle: &Arc<ClapInstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    test_note_held: &mut bool,
) {
    ui.horizontal(|ui| {
        if let Some(name) = handle
            .sample_path
            .lock_ignore_poison()
            .as_ref()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        {
            ui.label(format!("Sample: {name}"));
        }
        let test_btn = ui.button("Test Note (hold)");
        if test_btn.is_pointer_button_down_on() {
            if !*test_note_held {
                track.note_on(TEST_NOTE, 100);
                *test_note_held = true;
            }
        } else if *test_note_held {
            track.note_off(TEST_NOTE);
            *test_note_held = false;
        }
    });
    ui.separator();

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES
        .iter()
        .map(|want| handle.controls.iter().position(|c| c.name == *want))
        .collect();
    // Same opt-in-by-name-match idea as the ADSR cluster: the bundled
    // TriadicSynth's "Osc N Waveform"/"Osc N Level" pairs (N = 1, 2, 3)
    // get the waveform-icon-picker-plus-level-knob layout; any other
    // plugin's params just fall through to plain sliders below.
    let osc_indices: Vec<(usize, usize)> = (1..=3u32)
        .filter_map(|n| {
            let wf = handle
                .controls
                .iter()
                .position(|c| c.name == format!("Osc {n} Waveform"))?;
            let lvl = handle
                .controls
                .iter()
                .position(|c| c.name == format!("Osc {n} Level"))?;
            Some((wf, lvl))
        })
        .collect();
    let osc_flat_indices: Vec<usize> = osc_indices.iter().flat_map(|&(a, b)| [a, b]).collect();
    let salt = Arc::as_ptr(handle) as usize;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if !osc_indices.is_empty() {
            ui.horizontal(|ui| {
                for (osc_num, &(wf_idx, lvl_idx)) in osc_indices.iter().enumerate() {
                    draw_osc_control(
                        ui,
                        osc_num + 1,
                        salt,
                        &handle.controls[wf_idx],
                        &handle.controls[lvl_idx],
                    );
                }
            });
            ui.separator();
        }
        if let Some(indices) = &adsr_indices {
            draw_adsr_knob_cluster(ui, handle, indices, salt, AdsrLabels::Full, 1.0);
            ui.separator();
        }
        for (i, control) in handle.controls.iter().enumerate() {
            if adsr_indices.as_ref().is_some_and(|idx| idx.contains(&i))
                || osc_flat_indices.contains(&i)
            {
                continue; // already drawn above
            }
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(&control.name).truncate());
                let mut value = control.value.get();
                let resp = ui.add(egui::Slider::new(&mut value, control.min..=control.max));
                if resp.changed() {
                    parameters::record_control_touch(control);
                    control.value.set(value);
                }
                // See `ui/widgets.rs`'s `labeled_knob_control_sized` for
                // why this exists.
                if resp.drag_started() {
                    control.set_user_controlled(true);
                } else if resp.drag_stopped() {
                    control.set_user_controlled(false);
                }
            });
        }
    });
}

/// The six waveform shapes the bundled TriadicSynth's oscillators support,
/// matching `Waveform`'s own numbering in the C plugin exactly (0 = Saw,
/// 1 = Sine, 2 = Pyramid, 3 = Block, 4 = Saw+Block hybrid, 5 = Noise).
pub(crate) const WAVEFORM_ICONS: [(&str, u8); 6] = [
    ("Saw", 0),
    ("Sine", 1),
    ("Pyramid", 2),
    ("Block", 3),
    ("SawBlk", 4),
    ("Noise", 5),
];

/// One cycle of `waveform`'s shape at `phase` (0..1), scaled -1..1 — just
/// enough to draw a recognizable icon, not an actual oscillator (the real
/// one runs in the plugin's own C code).
fn waveform_shape(waveform: u8, phase: f32) -> f32 {
    match waveform {
        0 => 2.0 * phase - 1.0,
        1 => (phase * std::f32::consts::TAU).sin(),
        2 => {
            if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            }
        }
        3 => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        4 => {
            // Ramp up, brief flat top, sharp drop, flat bottom -- the
            // Saw/Block hybrid (`WAVE_SAW_BLOCK` in the C plugin).
            if phase < 0.4 {
                -1.0 + 2.0 * (phase / 0.4)
            } else if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        _ => {
            // A jagged, deterministic pseudo-random zigzag — just needs
            // to *look* noisy for the icon, not actually be audio-
            // quality noise (the real generator lives in the plugin's
            // own C code, `WAVE_NOISE`).
            let h = phase.to_bits().wrapping_mul(2654435761).rotate_left(13) ^ phase.to_bits();
            ((h >> 8) & 0xFF) as f32 / 255.0 * 2.0 - 1.0
        }
    }
}

/// One waveform-shape icon button: a small hand-drawn plot of the shape,
/// highlighted when it's the currently selected one. Click to select.
pub(crate) fn waveform_icon_button(
    ui: &mut egui::Ui,
    waveform: u8,
    selected: bool,
) -> egui::Response {
    let size = egui::vec2(24.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected {
        visuals.selection.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    let stroke_color = if selected {
        visuals.selection.stroke.color
    } else if response.hovered() {
        visuals.widgets.hovered.fg_stroke.color
    } else {
        visuals.widgets.inactive.fg_stroke.color
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, bg);
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, stroke_color));
    let n = 20;
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let x = i as f32 / n as f32;
            let y = waveform_shape(waveform, x);
            egui::pos2(
                rect.left() + 3.0 + x * (rect.width() - 6.0),
                rect.center().y - y * (rect.height() * 0.35),
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        pts,
        egui::Stroke::new(1.3_f32, stroke_color),
    ));
    response
}

/// One oscillator's controls: its waveform-icon picker plus a Level knob
/// underneath, the same pairing (and the same icon shapes) the old
/// hand-rolled TriadicSynth panel used before it became a generic CLAP
/// plugin.
fn draw_osc_control(
    ui: &mut egui::Ui,
    osc_num: usize,
    salt: usize,
    waveform_control: &effects::EffectControl,
    level_control: &effects::EffectControl,
) {
    ui.vertical(|ui| {
        ui.label(format!("Osc {osc_num}"));
        let current_wf = waveform_control.value.get().round() as u8;
        ui.horizontal(|ui| {
            for (name, val) in WAVEFORM_ICONS {
                if waveform_icon_button(ui, val, current_wf == val)
                    .on_hover_text(name)
                    .clicked()
                {
                    parameters::record_control_touch(waveform_control);
                    waveform_control.value.set(val as f32);
                }
            }
        });
        let mut lvl = level_control.value.get();
        let level_resp = knob_ui(
            ui,
            egui::Id::new((salt, "osclvl", osc_num)),
            &mut lvl,
            level_control.min,
            level_control.max,
            KnobSize::L,
            level_control.default,
            percent_of_control(level_control),
        );
        if level_resp.changed() {
            parameters::record_control_touch(level_control);
        }
        // See `ui/widgets.rs`'s `labeled_knob_control_sized` for why
        // this exists — done before `on_hover_text` below, which
        // consumes this `Response`.
        if level_resp.drag_started() {
            level_control.set_user_controlled(true);
        } else if level_resp.drag_stopped() {
            level_control.set_user_controlled(false);
        }
        level_resp.on_hover_text("Level");
        level_control.value.set(lvl);
    });
}

/// One effect slot's parameter-editor window: a slider per LADSPA control
/// port, reading/writing the same atomics the audio-thread processor
/// reads every block — no extra syncing needed. Closing the window clears
/// `show_editor` so it doesn't reopen itself next frame. Returns whether
/// Space was pressed in this window (see `draw_effect_windows`) — this
/// pop-out is its own OS window, so the main window's own Space-bar
/// check never sees a key press that landed here.
#[allow(clippy::too_many_arguments)]
fn draw_effect_editor_window(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    project_dir: Option<&std::path::Path>,
    tempo_bpm: f32,
    beats_per_bar: u32,
    playhead_beats: f32,
    is_playing: bool,
    any_gui_destroyed_at: Option<f64>,
    main_window_focused: bool,
    // `None` for a slot on Master's own chain — the Routing tab never
    // offers itself there (`audio::mix_callback`'s own master-effects
    // call site doc comment has the reasoning); `Some(id)` excludes
    // `id` from `track_picker`, since a track can't sidechain off
    // itself. `track_picker`: every track's own `(id, name, output-
    // fader volume)`, for the Routing tab's source dropdown —
    // `plans/P.Sidechain.md`.
    owner_track_id: Option<u64>,
    track_picker: &[(u64, String, f32)],
) -> (bool, Option<crate::RecorderPanelAction>) {
    if !slot.show_editor.load(Ordering::Relaxed) {
        return (false, None);
    }
    let is_parametric_eq = slot.source.plugin_id() == Some(crate::BUNDLED_PARAMETRIC_EQ_ID);
    let is_recorder = slot.source.plugin_id() == Some(crate::BUNDLED_RECORDER_ID);
    let is_delay = slot.source.plugin_id() == Some(crate::BUNDLED_DELAY_ID);
    let is_reverb = slot.source.plugin_id() == Some(crate::BUNDLED_REVERB_ID);
    let is_gate = slot.source.plugin_id() == Some(crate::BUNDLED_GATE_ID);
    let is_compressor = slot.source.plugin_id() == Some(crate::BUNDLED_COMPRESSOR_ID);
    let is_limiter = slot.source.plugin_id() == Some(crate::BUNDLED_LIMITER_ID);
    let is_wummsgeber = slot.source.plugin_id() == Some(crate::BUNDLED_WUMMSGEBER_ID);
    let is_saturation = slot.source.plugin_id() == Some(crate::BUNDLED_SATURATION_ID);
    let viewport_id = effect_viewport_id(slot.id);
    // Checked up front (cheap — see `ClapGui::supported`'s own doc
    // comment on `ClapInstrument`'s identical check) so both the
    // window's default size and the wrapper bar's tab strip (or lack
    // of one) can be decided before the viewport even opens. A hosted
    // *effect* (Surge XT's own filters, say) implementing `clap.gui` is
    // exactly as valid as a hosted instrument doing so — see `clap_
    // host.rs`'s own module doc comment.
    let access = EffectGuiAccess(slot);
    let gui_supported = access.gui_supported();
    // Master's own chain never offers this (`owner_track_id` is `None`
    // there) — see `audio::mix_callback`'s master-effects call site for
    // why. `plans/P.Sidechain.md`.
    let has_sidechain_port = owner_track_id.is_some() && slot.has_sidechain_port;
    let effective_tab = slot
        .wrapper_tab
        .lock_ignore_poison()
        .unwrap_or(if gui_supported {
            crate::WrapperTab::Native
        } else {
            crate::WrapperTab::Generic
        });

    // Dedicated panels (Parametric EQ, Recorder) each already have a
    // real, measured default size for their own generic-tab content;
    // a plugin with a native GUI instead sizes off its own reported
    // size, same as the instrument wrapper's own `default_size` logic.
    // Either way, `WRAPPER_BAR_HEIGHT` is added on top now that every
    // effect editor gets the same tab strip an instrument's does, not
    // just the ones with a real `clap.gui` to embed.
    let native_size_hint = if gui_supported {
        access.gui_create()
    } else {
        None
    };
    let size = if let Some(native_size) = native_size_hint {
        let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
        [v.x, v.y]
    } else if gui_supported {
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else if is_parametric_eq {
        [760.0, 620.0 + WRAPPER_BAR_HEIGHT]
    } else if is_recorder {
        // Fixed content height — the waveform section (label, plot,
        // scrollbar row) is always drawn at the same size whether or
        // not a take exists yet (`ui/recorder_ui.rs`'s own doc comment),
        // so this panel has no `ScrollArea` to fall back on if it's cut
        // too short.
        [480.0, 520.0 + WRAPPER_BAR_HEIGHT]
    } else if is_delay {
        // Sized from the panel's own real, measured layout, same as
        // `triadic_synth_ui::measure_panel_size` does for TriadicSynth's own
        // window — a hand-typed guess here had drifted wide of the
        // panel's real (now narrower) footprint, per the user's own
        // "the window... is way too big; re-use logic to match the
        // TriadicSynth window" call.
        //
        // `measure_panel_size`'s own probe wraps that draw call in an
        // `egui::CentralPanel::default()`, same as the real window
        // below — so `content` is the size drawn *inside* that panel's
        // own default inner margin, not the margin included. Handing
        // `content` straight to `with_inner_size` let the real window's
        // own `CentralPanel` inset it a *second* time, silently
        // shrinking the actual content area by `2 * CENTRAL_PANEL_
        // MARGIN` per axis versus what was measured — the exact "~12px
        // too small and too low on opening" the user hit, the same bug
        // TriadicSynth's own window hit first (see that branch's own history
        // for the original diagnosis). Same `2.0 * CENTRAL_PANEL_
        // MARGIN` add-back `wrapper_size_for_native` already does for a
        // native GUI's own reported size, for the identical reason.
        let content = super::delay_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_reverb {
        // Same measured-layout approach as `is_delay` above, applied
        // from the start this time rather than after hitting the
        // "12px too small" bug once already — see `reverb_ui.rs`'s own
        // top-of-file doc comment.
        let content = super::reverb_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_gate {
        // Same measured-layout approach as `is_delay`/`is_reverb` above.
        let content = super::gate_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_compressor {
        let content = super::compressor_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_limiter {
        let content = super::limiter_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_wummsgeber {
        let content = super::wummsgeber_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else if is_saturation {
        let content = super::saturation_ui::measure_panel_size();
        [
            content.x + 2.0 * CENTRAL_PANEL_MARGIN,
            content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
        ]
    } else {
        [300.0, 400.0 + WRAPPER_BAR_HEIGHT]
    };
    let builder = egui::ViewportBuilder::default()
        .with_title(slot.display_name.clone())
        .with_inner_size(size);
    let mut close_requested = false;
    let mut space_toggled = false;
    let mut recorder_action = None;
    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        // Same "every editor gets this exact bar, Generic permanently
        // active if there's no Native option" convention the
        // instrument wrapper uses — see `draw_instrument_windows`'s
        // own doc comment on its identical bar for the reasoning.
        egui::TopBottomPanel::top("effect_wrapper_bar").exact_height(WRAPPER_BAR_HEIGHT).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                {
                    let mut wrapper_tab = slot.wrapper_tab.lock_ignore_poison();
                    if gui_supported {
                        if ui.selectable_label(effective_tab == crate::WrapperTab::Native, "Native").clicked() {
                            *wrapper_tab = Some(crate::WrapperTab::Native);
                        }
                        if ui.selectable_label(effective_tab == crate::WrapperTab::Generic, "Generic").clicked() {
                            *wrapper_tab = Some(crate::WrapperTab::Generic);
                        }
                    } else if ui.selectable_label(effective_tab != crate::WrapperTab::Routing, "Generic").clicked() {
                        *wrapper_tab = Some(crate::WrapperTab::Generic);
                    }
                    if has_sidechain_port {
                        // ⚠ while this slot's own sidechain source just
                        // got cleared out from under it (its track was
                        // deleted, `SlimphonyApp::finish_remove_track`)
                        // — cleared the moment the user opens this tab,
                        // same "acknowledge once, then quiet" shape as
                        // `focus_until`'s own one-shot timing elsewhere
                        // in this struct.
                        let cleared = slot.sidechain_source_cleared.load(Ordering::Relaxed);
                        let label = if cleared { "Routing ⚠" } else { "Routing" };
                        if ui.selectable_label(effective_tab == crate::WrapperTab::Routing, label).clicked() {
                            *wrapper_tab = Some(crate::WrapperTab::Routing);
                            slot.sidechain_source_cleared.store(false, Ordering::Relaxed);
                        }
                    }
                }

                // `clap.preset-load` — a plain path field + Load button
                // rather than a full preset-discovery-factory browser
                // (see `crates/clap_abi`'s own `CLAP_PRESET_DISCOVERY_
                // LOCATION_FILE` doc comment for why that's out of
                // scope): types/pastes a path to one of the plugin's
                // own preset files, the plugin loads it via `from_
                // location`, and the outcome (success or the plugin's
                // own error message) shows next to the button.
                if slot.preset_load_supported {
                    ui.separator();
                    let path_id = egui::Id::new(("preset_load_path", slot.id));
                    let status_id = egui::Id::new(("preset_load_status", slot.id));
                    let mut path = ui.memory(|m| m.data.get_temp::<String>(path_id)).unwrap_or_default();
                    ui.add(egui::TextEdit::singleline(&mut path).hint_text("preset file path...").desired_width(180.0));
                    if ui.button("Load").clicked() {
                        let trimmed = path.trim().to_string();
                        if !trimmed.is_empty() {
                            slot.with_clap_effect_mut(|e| e.load_preset(&trimmed));
                        }
                    }
                    ui.memory_mut(|m| m.data.insert_temp(path_id, path));
                    if let Some(result) = slot.with_clap_effect_mut(|e| e.take_preset_result()).flatten() {
                        let text = match result {
                            Ok(()) => "Preset loaded.".to_string(),
                            Err(msg) => format!("Preset load failed: {msg}"),
                        };
                        ui.memory_mut(|m| m.data.insert_temp(status_id, text));
                    }
                    if let Some(status) = ui.memory(|m| m.data.get_temp::<String>(status_id)) {
                        ui.weak(status);
                    }
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            // A host-drawn plugin panel's own content (dedicated `*_ui.rs`
            // panel, generic param sliders, or the Routing tab) gets its
            // own nested theme (`theme::plugin_visuals()`), distinct from
            // the DAW's own chrome — a third-party plugin's real "Native"
            // GUI, drawn by `draw_native_gui_or_fallback` outside egui
            // entirely, is unaffected either way.
            ui.scope(|ui| {
            *ui.visuals_mut() = theme::plugin_visuals();
            if effective_tab == crate::WrapperTab::Routing && has_sidechain_port {
                draw_sidechain_routing_panel(ui, slot, owner_track_id, track_picker);
                return;
            }
            let mut embedded_gui = slot.embedded_gui.lock_ignore_poison();
            let mut gui_hidden_since = slot.gui_hidden_since.lock_ignore_poison();
            let mut last_wrapper_pos = slot.last_wrapper_pos.lock_ignore_poison();
            draw_native_gui_or_fallback(
                ctx,
                ui,
                effective_tab == crate::WrapperTab::Native && gui_supported,
                main_window_focused,
                &access,
                &mut embedded_gui,
                &mut gui_hidden_since,
                &mut last_wrapper_pos,
                any_gui_destroyed_at,
                viewport_id,
                &slot.display_name,
                |ui| {
                    if is_parametric_eq {
                        super::parametric_eq_ui::draw_panel(ui, slot.id, &slot.controls, sample_rate, slot.spectrum_tap.as_ref());
                    } else if is_recorder {
                        recorder_action = super::recorder_ui::draw_panel(ui, slot, project_dir, tempo_bpm, beats_per_bar, playhead_beats, is_playing);
                    } else if is_delay {
                        super::delay_ui::draw_panel(ui, slot);
                    } else if is_reverb {
                        super::reverb_ui::draw_panel(ui, slot);
                    } else if is_gate {
                        super::gate_ui::draw_panel(ui, slot);
                    } else if is_compressor {
                        super::compressor_ui::draw_panel(ui, slot);
                    } else if is_limiter {
                        super::limiter_ui::draw_panel(ui, slot, sample_rate);
                    } else if is_wummsgeber {
                        super::wummsgeber_ui::draw_panel(ui, slot);
                    } else if is_saturation {
                        super::saturation_ui::draw_panel(ui, slot);
                    } else if slot.controls.is_empty() {
                        ui.weak("No adjustable parameters.");
                    } else {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for (index, control) in slot.controls.iter().enumerate() {
                                let row = ui.horizontal(|ui| {
                                    ui.add(egui::Label::new(&control.name).truncate());
                                    let mut value = control.value.get();
                                    let resp = ui.add(egui::Slider::new(&mut value, control.min..=control.max));
                                    if resp.changed() {
                                        parameters::record_control_touch(control);
                                        control.value.set(value);
                                    }
                                    // See `ui/widgets.rs`'s
                                    // `labeled_knob_control_sized` for
                                    // why this exists.
                                    if resp.drag_started() {
                                        control.set_user_controlled(true);
                                    } else if resp.drag_stopped() {
                                        control.set_user_controlled(false);
                                    }
                                });
                                // `clap.context-menu` — right-click this
                                // row for the plugin's own per-parameter
                                // actions (MIDI-learn, randomize, ...),
                                // when it implements the extension.
                                // `index` maps to the real `clap.params`
                                // id via `param_id_at_index` (never
                                // assumed to just *be* the id — see that
                                // method's own doc comment).
                                if slot.context_menu_supported {
                                    row.response.context_menu(|ui| {
                                        let Some(Some(param_id)) = slot.with_clap_effect_mut(|e| e.param_id_at_index(index)) else { return };
                                        let items = slot.with_clap_effect_mut(|e| e.context_menu_populate(clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_PARAM, param_id)).unwrap_or_default();
                                        draw_clap_menu_items(ui, &items, |action_id| {
                                            slot.with_clap_effect_mut(|e| e.context_menu_perform(clap_abi::CLAP_CONTEXT_MENU_TARGET_KIND_PARAM, param_id, action_id));
                                        });
                                    });
                                }
                            }
                        });
                    }
                },
            );
            // A grabbed Space press from the plugin's own embedded GUI
            // (see `embedded_gui::EmbeddedPluginGui::new`'s own doc
            // comment) never reaches `ctx.input(...)` below — it's
            // delivered on this connection's own event queue instead,
            // which `draw_native_gui_or_fallback` -> `pump()` just
            // drained. Folded into the same `space_toggled` the wrapper
            // window's own (non-embedded) Space check feeds.
            if embedded_gui.as_mut().is_some_and(|w| w.take_space_pressed()) {
                space_toggled = true;
            }
            });
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            space_toggled = true;
        }
    });
    if close_requested {
        // A "not right now" gesture, same as any other close-this-
        // editor action — see `EffectSlot::hide_editor`'s own doc
        // comment (mirroring `Track::hide_editor`'s) for why this is
        // deliberately a hide, not a destroy.
        slot.hide_editor(ctx.input(|i| i.time));
    }
    // Re-send Focus for a short window after this editor (re)opens —
    // see `EffectSlot::focus_until`'s own doc comment for why a single
    // request on the opening frame isn't reliable enough on its own
    // (this is what fixes an already-open editor silently staying
    // behind the main window when its row is clicked again).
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
    (space_toggled, recorder_action)
}

/// The Routing tab's own content (`plans/P.Sidechain.md`): a single
/// dropdown picking which other track this slot reads as its sidechain
/// detector input. Every track qualifies as a source — FL Studio's own
/// convention, and the user's own suggestion here — but a track
/// dedicated purely to feeding a sidechain is conventionally pulled to
/// zero on its own output fader (so it doesn't also sum into the
/// audible mix; see `TrackHandle::sidechain_tap`'s own doc comment for
/// why that still works), so those sort first with a "(likely
/// candidate)" hint rather than the dropdown just listing every track
/// in plain track order.
fn draw_sidechain_routing_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    owner_track_id: Option<u64>,
    track_picker: &[(u64, String, f32)],
) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("Sidechain source:");
        let current = slot.sidechain_source();
        let current_label = current
            .and_then(|id| {
                track_picker
                    .iter()
                    .find(|(tid, _, _)| *tid == id)
                    .map(|(_, name, _)| name.clone())
            })
            .unwrap_or_else(|| "None".to_string());
        egui::ComboBox::from_id_salt(("sidechain_source", slot.id))
            .selected_text(current_label)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), "None").clicked() {
                    slot.set_sidechain_source(None);
                }
                let mut candidates: Vec<&(u64, String, f32)> = track_picker
                    .iter()
                    .filter(|(id, _, _)| Some(*id) != owner_track_id)
                    .collect();
                candidates
                    .sort_by(|a, b| (a.2 > 0.0).cmp(&(b.2 > 0.0)).then_with(|| a.1.cmp(&b.1)));
                for (id, name, volume) in candidates {
                    let label = if *volume <= 0.0 {
                        format!("{name} (likely candidate)")
                    } else {
                        name.clone()
                    };
                    if ui.selectable_label(current == Some(*id), label).clicked() {
                        slot.set_sidechain_source(Some(*id));
                    }
                }
            });
    });
    ui.add_space(6.0);
    ui.weak("Any track can be a sidechain source. A track with its own\nVolume fader pulled to 0 is usually one dedicated to feeding\nthis — it still renders, it's just not heard on its own.");
}

/// Draws one effect chain (a track's or Master's — the chain doesn't
/// distinguish) as a horizontal row of loaded slots plus a trailing
/// add-effect zone, up to `effects::MAX_CHAIN_LEN`. That zone is both a
/// drop target for a dragged effect plugin (highlights and accepts one
/// while `dragging_effect` is `Some`) and a real button — clicking it
/// opens a popup listing `available_effects` to pick from directly,
/// covering the no-plugin-browser-open case the "+" used to be blind to.
/// Bypass, remove, and open-editor all act directly on the shared
/// `Arc<EffectSlot>`s' atomics/mutex — no `&mut self` needed, so this
/// stays a free function. Returns the effect to add (dropped or
/// picked), if any (the caller instantiates it, which needs `&mut
/// self`), and whether a slot's native GUI was actually torn down this
/// call (a removed slot whose Native tab had a real `clap.gui`
/// embedded) — the caller uses that second value to update
/// `SlimphonyApp::any_gui_destroyed_at`, the same cooldown-tracking
/// every instrument-side GUI teardown already feeds (see that field's
/// own doc comment for why it's a single global timestamp, not
/// per-slot).
fn draw_effect_chain_ui(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    dragging_effect: Option<&AnyPluginInfo>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    available_effects: &[AnyPluginInfo],
) -> (Option<AnyPluginInfo>, bool) {
    let mut result = None;
    let mut gui_destroyed = false;
    // The whole row — not just the small "+" square — accepts a dropped
    // effect, same forgiving, generous drop target a MIDI clip or sample
    // gets when dropped onto a track's full-width lane, rather than
    // requiring a pixel-precise drop on one small icon.
    let row_rect = ui.available_rect_before_wrap();
    // Drag-to-reorder state: which slot index (if any) is currently being
    // dragged by its handle — kept in `ui.memory()`, keyed per-chain,
    // since this is a purely local, transient gesture that doesn't need
    // to cross app boundaries the way `self.dragging` payloads do (this
    // function operates directly on the chain's own `Mutex`, no `&mut
    // self` at all).
    let reorder_drag_id = ui.id().with((
        "effect_reorder_drag",
        chain as *const effects::EffectChain as usize,
    ));
    let dragging_slot: Option<usize> = ui
        .memory(|m| m.data.get_temp::<Option<usize>>(reorder_drag_id))
        .flatten();
    let mut reorder: Option<(usize, usize)> = None;

    // Middle-mouse-drag panning, same "grab and drag" convention as the
    // timeline's own middle-drag pan (`ui/timeline.rs::apply_span_pan_
    // gesture`) — dragging right reveals content to the left. Must run
    // on `ui` right before the `ScrollArea` below consumes it
    // (`Ui::scroll_with_delta` stashes it in a single process-wide slot
    // that the very next `ScrollArea::show` call reads and clears).
    if let Some(pos) = ui.ctx().input(|i| i.pointer.hover_pos()) {
        if row_rect.contains(pos)
            && ui
                .ctx()
                .input(|i| i.pointer.button_down(egui::PointerButton::Middle))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            let delta_x = ui.ctx().input(|i| i.pointer.delta().x);
            if delta_x != 0.0 {
                ui.scroll_with_delta(egui::vec2(delta_x, 0.0));
            }
        }
    }

    egui::ScrollArea::horizontal()
        .id_salt((
            "effect_chain_scroll",
            chain as *const effects::EffectChain as usize,
        ))
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut remove_idx: Option<usize> = None;
                {
                    // Cloning the `Vec<Arc<EffectSlot>>` (cheap — bumping a
                    // handful of refcounts) and dropping the guard
                    // immediately, rather than holding `chain.slots`'s own
                    // lock for this whole drawing pass, matters for real:
                    // `EffectChain::process` only ever `try_lock()`s this
                    // same Mutex on the audio thread and silently skips the
                    // *entire* block (no processing at all, not even
                    // advancing a delay/reverb's own internal state) if it's
                    // contended — so a blocking hold here, on every single
                    // GUI frame this panel is visible (which mouse movement
                    // alone repaints constantly), was directly capable of
                    // dropping audio blocks and producing exactly the
                    // crackle/jitter reported during effect GUI interaction.
                    let slots: Vec<Arc<effects::EffectSlot>> =
                        chain.slots.lock_ignore_poison().clone();
                    for (i, slot) in slots.iter().enumerate() {
                        let bypassed = slot.bypassed.load(Ordering::Relaxed);
                        let slot_size = egui::vec2(EFFECT_SLOT_WIDTH, EFFECT_SLOT_HEIGHT);
                        let slot_rect = egui::Rect::from_min_size(ui.cursor().min, slot_size);
                        // The whole box is the drag source (and the right-
                        // click target — see the `context_menu` below) now,
                        // not a dedicated "☰" handle — reported directly as
                        // "I want the entire black background box... to be
                        // draggable", freeing up the name's own width too.
                        // Registered *before* the box's own content is drawn
                        // (below) so egui's own hit-test rules let the
                        // smaller click-only children (the name label, the
                        // Bypass button, each parameter knob) drawn on top
                        // still win their own plain clicks — a big drag-
                        // sense widget behind smaller click widgets is
                        // exactly the "ScrollArea behind a Button" case
                        // egui's own `hit_test` is built to resolve
                        // correctly; only registering this *after* the
                        // content (as the old handle-only approach could
                        // have gotten away without worrying about) would
                        // instead have let it swallow their clicks.
                        let drag_id = ui.id().with((
                            "effect_slot_drag",
                            chain as *const effects::EffectChain as usize,
                            slot.id,
                        ));
                        let drag_response =
                            ui.interact(slot_rect, drag_id, egui::Sense::click_and_drag());
                        if drag_response.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        } else if drag_response.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        if drag_response.drag_started() {
                            ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(i)));
                        }
                        drag_response.context_menu(|ui| {
                            // Matches the rest of the app's own convention
                            // (`draw_track_context_menu` et al.) — right-
                            // click for destructive/structural actions,
                            // rather than the small trash-can icon this
                            // used to have of its own.
                            if ui.button("Remove").clicked() {
                                remove_idx = Some(i);
                                ui.close_menu();
                            }
                        });

                        let slot_response = egui::Frame::group(ui.style())
                            .fill(if bypassed {
                                ui.visuals().faint_bg_color
                            } else {
                                ui.visuals().extreme_bg_color
                            })
                            .show(ui, |ui| {
                                ui.set_width(EFFECT_SLOT_WIDTH);
                                ui.set_height(EFFECT_SLOT_HEIGHT);
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        let label = ui
                                            .add(
                                                egui::Label::new(truncate_label(
                                                    &slot.display_name,
                                                    16,
                                                ))
                                                .sense(egui::Sense::click())
                                                .selectable(false),
                                            )
                                            .on_hover_text(format!(
                                                "{} — click to edit parameters",
                                                slot.display_name
                                            ));
                                        if label.clicked() {
                                            slot.show_editor.store(true, Ordering::Relaxed);
                                            // Bring it to the foreground even
                                            // if it was already open — see
                                            // `EffectSlot::focus_until`'s own
                                            // doc comment.
                                            *slot.focus_until.lock_ignore_poison() = Some(
                                                ui.input(|i| i.time)
                                                    + crate::VIEWPORT_FOCUS_RETRY_SECS,
                                            );
                                        }
                                        // Bypass now sits top-right, level
                                        // with the name — Remove moved to the
                                        // right-click menu above, freeing
                                        // this row for just these two.
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button(if bypassed {
                                                        "🔇"
                                                    } else {
                                                        "🔊"
                                                    })
                                                    .on_hover_text("Bypass")
                                                    .clicked()
                                                {
                                                    slot.bypassed
                                                        .store(!bypassed, Ordering::Relaxed);
                                                }
                                            },
                                        );
                                    });
                                    ui.separator();
                                    // The generic parameter list — every
                                    // loaded effect's own controls, plain
                                    // name-left/knob-right rows, same shared
                                    // widget the dedicated panels use
                                    // (`right_aligned_knob`). Scrolls instead
                                    // of growing the box for a plugin with
                                    // more parameters than fit — per the
                                    // user's own "there is a lot more room in
                                    // the effect now; let's use that to
                                    // expose the generic interface" call.
                                    egui::ScrollArea::vertical()
                                        .id_salt((
                                            "effect_slot_params",
                                            chain as *const effects::EffectChain as usize,
                                            slot.id,
                                        ))
                                        .max_height(
                                            (EFFECT_SLOT_HEIGHT - EFFECT_SLOT_HEADER_HEIGHT)
                                                .max(0.0),
                                        )
                                        .show(ui, |ui| {
                                            for (p, control) in slot.controls.iter().enumerate() {
                                                right_aligned_knob(
                                                    ui,
                                                    &control.name,
                                                    (
                                                        chain as *const effects::EffectChain
                                                            as usize,
                                                        slot.id,
                                                        p,
                                                    ),
                                                    control,
                                                    KnobSize::S,
                                                    KnobFormat::Raw {
                                                        decimals: 2,
                                                        suffix: "",
                                                    },
                                                );
                                            }
                                        });
                                });
                            })
                            .response;
                        if let Some(from) = dragging_slot {
                            if from != i {
                                if let Some(pos) = pointer_pos {
                                    if slot_response.rect.contains(pos) {
                                        // Live reflow — applied the instant the
                                        // drag crosses into another slot's own
                                        // rect, not just on release, mirroring
                                        // Track reordering's own `DragPayload::
                                        // TrackReorder` handling: the dragged
                                        // effect's neighbors make room for it
                                        // right away, so the user can see
                                        // exactly where it will land before
                                        // ever letting go — reported directly.
                                        reorder = Some((from, i));
                                    }
                                }
                            }
                        }
                    }
                    // A small "holding" ghost label follows the cursor while
                    // reordering — the same "physically attached to the
                    // cursor" idea `main.rs`'s own app-global `dragging_
                    // ghost` uses for every other drag payload, reimplemented
                    // locally here since this function has no `&mut self` to
                    // route through that shared one. Reported directly:
                    // dragging via the old small handle didn't feel like it
                    // was really "holding" the effect.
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
                                        ui.label(format!("🔌 {dragged_name}"));
                                    });
                                });
                            }
                        }
                    }
                }
                if pointer_released && dragging_slot.is_some() {
                    ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, None::<usize>));
                }
                if let Some((from, to)) = reorder {
                    {
                        let mut slots = chain.slots.lock_ignore_poison();
                        let moved = slots.remove(from);
                        slots.insert(to, moved);
                    }
                    // The dragged effect now sits at `to` — keep tracking it
                    // from there so next frame's own crossing check compares
                    // against its *current* spot, not where it started (same
                    // "reorder_target" live-tracking `ui/tracks.rs`'s own
                    // Track reordering already does).
                    if !pointer_released {
                        ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(to)));
                    }
                }
                if let Some(idx) = remove_idx {
                    let mut slots = chain.slots.lock_ignore_poison();
                    if let Some(slot) = slots.get(idx) {
                        // Torn down explicitly, *before* the `Vec::remove` below
                        // drops this slot's last `Arc` — not just relying on
                        // `ClapEffect`'s own `Drop` safety net to eventually get
                        // to it, since that drop and this frame's viewport loop
                        // no longer requesting this slot's window would
                        // otherwise both land in the very same tick, the same
                        // simultaneous-teardown race `main.rs`'s own
                        // `remove_track` guards against (see its doc comment).
                        if slot.embedded_gui.lock_ignore_poison().is_some() {
                            gui_destroyed = true;
                        }
                        slot.close_editor();
                    }
                    slots.remove(idx);
                }

                // `try_lock`, not a blocking `.lock()` — same reasoning as
                // the slot-drawing clone above: never contend with the audio
                // thread's own `try_lock()` in `EffectChain::process` on a
                // GUI frame. Defaults to "can't add" (`MAX_CHAIN_LEN`, never
                // `< MAX_CHAIN_LEN`) on contention — self-corrects next
                // frame, and momentarily hiding the "+" zone for one frame
                // is harmless next to risking a dropped audio block.
                let can_add = chain
                    .slots
                    .try_lock_ignore_poison()
                    .map(|s| s.len())
                    .unwrap_or(effects::MAX_CHAIN_LEN)
                    < effects::MAX_CHAIN_LEN;
                if can_add {
                    // Same `Frame::group` (fill, stroke, padding) as a real slot
                    // box just above — a bare `allocate_exact_size` rect here
                    // used to sit slightly lower than the slots beside it, since
                    // it had none of the group frame's own top padding baked in.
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
                    egui::popup_below_widget(
                        ui,
                        popup_id,
                        &response,
                        egui::PopupCloseBehavior::CloseOnClick,
                        |ui| {
                            ui.set_min_width(160.0);
                            if available_effects.is_empty() {
                                ui.weak("No effects found.");
                            } else {
                                for plugin in available_effects {
                                    if ui.button(plugin.name()).clicked() {
                                        result = Some(plugin.clone());
                                    }
                                }
                            }
                        },
                    );
                }
            });
        });

    // `try_lock`, not a blocking `.lock()` — same reasoning as `can_add`
    // above.
    let can_add_drop = chain
        .slots
        .try_lock_ignore_poison()
        .map(|s| s.len())
        .unwrap_or(effects::MAX_CHAIN_LEN)
        < effects::MAX_CHAIN_LEN;
    if can_add_drop {
        if let Some(dragged) = dragging_effect {
            if let Some(pos) = pointer_pos {
                if row_rect.contains(pos) {
                    ui.painter().rect_stroke(
                        row_rect.shrink(2.0),
                        4.0,
                        egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight),
                    );
                    if pointer_released {
                        result = Some(dragged.clone());
                    }
                }
            }
        }
    }
    (result, gui_destroyed)
}

impl SlimphonyApp {
    /// The Filters & Effects pane: the selected track's (or Master's)
    /// effect chain, plus a read-only summary of who currently feeds it
    /// and where it currently goes. Actual routing *management* — pulling
    /// or dropping a cable — lives entirely in the Mixer pane; this is
    /// display only.
    pub(crate) fn draw_bottom_panel(&mut self, ctx: &egui::Context) {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // Which chain the bottom panel shows this frame — Master's or the
        // selected track's own — captured before the panel closure so
        // it doesn't need to re-borrow `self` inside (an `Arc<TrackHandle>`
        // clone for a track, `AudioEngine`'s own `Arc<EffectChain>` for
        // Master; both cheap, both keep the chain alive without holding
        // `self` borrowed).
        enum ChainOwner {
            Master,
            Track(Arc<crate::audio::TrackHandle>),
        }
        let chain_owner = if self.master_selected {
            Some(ChainOwner::Master)
        } else {
            self.selected_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| ChainOwner::Track(c.track.clone()))
        };
        let master_chain = self.audio.as_ref().map(|a| a.master_effects.clone());
        let dragging_effect = match &self.dragging {
            Some(DragPayload::Plugin(p)) if !p.is_instrument() => Some(p.clone()),
            _ => None,
        };
        let available_effects: Vec<AnyPluginInfo> = self
            .available_plugins
            .iter()
            .filter(|p| !p.is_instrument())
            .cloned()
            .collect();
        let mut picked_effect: Option<AnyPluginInfo> = None;

        // Matches the selected track row's own highlight (`ui/
        // tracks.rs`: 85% panel background + 15% the track's own
        // color) — Master gets no tint at all (a deliberate exception:
        // it has no name-derived color of its own, and a fixed stand-in
        // accent here read as an arbitrary color choice rather than a
        // meaningful highlight). Painted behind just the header row
        // below (not the whole panel) — the effect-slots area underneath
        // stays the standard panel background regardless of which
        // track/Master is selected.
        let panel_bg = if self.master_selected {
            None
        } else {
            self.selected_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| blend_color(ctx.style().visuals.panel_fill, track_color(c), 0.15))
        };

        let panel_frame = egui::Frame::side_top_panel(&ctx.style());
        // The frame's own inner margin insets `ui.max_rect()`/
        // `available_width()` on every side — reversing it out here is
        // what lets the tint below actually reach the pane's true outer
        // edges (left/right) instead of stopping short by that margin.
        let panel_margin = panel_frame.inner_margin;

        // The one-line header's own allotted height (top space + text
        // line + space before the effect slots) — kept as its own
        // variable so the header-tint rect below and `panel_height` stay
        // in exact agreement rather than repeating the same numbers
        // twice.
        let header_height: f32 = 4.0 + 18.0 + 14.0;
        // Tall enough for the header above, plus one row of fixed-size
        // effect slots (`EFFECT_SLOT_HEIGHT`) below, plus the frame's
        // own top/bottom margin — every slot is the same size regardless
        // of what it's showing, so this never has to grow or shrink as
        // effects are added/removed. This used to omit the frame's own
        // margins entirely, which silently clipped the bottom of the
        // effect boxes — reported directly ("Filters & Effects pane is
        // not high enough to hold the black boxes"). The +20 (rather
        // than a tighter fit) also leaves room for the effect row's own
        // horizontal scrollbar (`draw_effect_chain_ui`'s `ScrollArea`,
        // needed now that up to `MAX_CHAIN_LEN` slots can outgrow the
        // panel's width) sitting just below the slots.
        let panel_height: f32 =
            panel_margin.top + header_height + EFFECT_SLOT_HEIGHT + panel_margin.bottom + 20.0;

        egui::TopBottomPanel::bottom("bottom_panel")
            .frame(panel_frame)
            .resizable(false)
            .exact_height(panel_height)
            .show(ctx, |ui| {
                if let Some(bg) = panel_bg {
                    // Flat fill (the track's own tint, already blended
                    // 85%/15% into the panel background above) rather
                    // than a gradient — it never needs to line up with
                    // the separator below `Filters & Effects` anyway,
                    // since `bg` is already close to indistinguishable
                    // from the plain background.
                    let header_rect = egui::Rect::from_min_size(
                        ui.max_rect().min - egui::vec2(panel_margin.left, panel_margin.top),
                        egui::vec2(
                            ui.available_width() + panel_margin.left + panel_margin.right,
                            header_height + panel_margin.top,
                        ),
                    );
                    ui.painter().rect_filled(header_rect, 0.0, bg);
                }
                ui.add_space(4.0);
                if self.master_selected {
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
                    });
                } else {
                    match self.selected_track.and_then(|i| self.tracks.get(i)) {
                        Some(track) => {
                            let inputs: Vec<String> = self
                                .tracks
                                .iter()
                                .filter(|c| c.id != track.id)
                                .filter_map(|c| {
                                    c.route_targets
                                        .iter()
                                        .find(|e| e.target == RouteTarget::Track(track.id))
                                        .map(|e| format!("{} ({:.0}%)", c.name, e.gain))
                                })
                                .collect();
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
                            ui.horizontal(|ui| {
                                ui.strong("Filters & Effects");
                                ui.separator();
                                ui.label(name);
                                ui.separator();
                                ui.label(format!("In: {inputs}"));
                                ui.separator();
                                ui.label(format!("Out: {outputs}"));
                            });
                        }
                        None => {
                            ui.weak("Select a track to view its filters and effects.");
                        }
                    }
                }
                ui.separator();
                let mut effect_gui_destroyed = false;
                match &chain_owner {
                    Some(ChainOwner::Master) => match &master_chain {
                        Some(chain) => {
                            (picked_effect, effect_gui_destroyed) = draw_effect_chain_ui(
                                ui,
                                chain,
                                dragging_effect.as_ref(),
                                pointer_pos,
                                pointer_released,
                                &available_effects,
                            );
                        }
                        None => {
                            ui.weak("No audio device — effects unavailable.");
                        }
                    },
                    Some(ChainOwner::Track(track)) => {
                        (picked_effect, effect_gui_destroyed) = draw_effect_chain_ui(
                            ui,
                            &track.effects,
                            dragging_effect.as_ref(),
                            pointer_pos,
                            pointer_released,
                            &available_effects,
                        );
                    }
                    None => {}
                }
                if effect_gui_destroyed {
                    self.any_gui_destroyed_at = Some(self.ui_time);
                }
            });
        if let Some(plugin) = picked_effect {
            match &chain_owner {
                Some(ChainOwner::Master) => {
                    if let Some(chain) = &master_chain {
                        self.add_effect_to_chain(chain, &plugin);
                    }
                }
                Some(ChainOwner::Track(track)) => {
                    self.add_effect_to_chain(&track.effects, &plugin);
                }
                None => {}
            }
        }
    }

    /// Opens an OS window for every effect slot (across every track's
    /// chain and Master's) currently flagged `show_editor` — same
    /// every-frame pattern as `draw_instrument_windows`/
    /// `draw_piano_roll_windows`, just driven by an atomic instead of a
    /// plain field since `EffectSlot` is shared with the audio thread.
    /// Returns whether Space was pressed in one of these windows — the
    /// caller (which has `&mut self`) applies `toggle_playback` for it,
    /// since this method itself only needs `&self`.
    pub(crate) fn draw_effect_windows(
        &mut self,
        ctx: &egui::Context,
    ) -> (bool, Vec<crate::RecorderPanelAction>) {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(48_000);
        // Same global recreate-cooldown timestamp the instrument
        // wrapper's own `draw_instrument_windows` reads — see `any_gui_
        // destroyed_at`'s own doc comment for why this is deliberately
        // shared process-wide, not scoped to instruments only.
        let any_gui_destroyed_at = self.any_gui_destroyed_at;
        let mut space_toggled = false;
        let mut recorder_actions = Vec::new();
        // `clap.undo` — same "collect while `self.tracks`/`self.audio`
        // are still borrowed, apply once that ends" restructuring as
        // `draw_instrument_windows`'s own identical wiring; see that
        // function's own doc comment.
        let mut undo_events = Vec::new();
        // The Routing tab's own source dropdown (`plans/P.Sidechain.md`)
        // — every track's `(id, name, output-fader volume)`, built once
        // here rather than per slot.
        let track_picker: Vec<(u64, String, f32)> = self
            .tracks
            .iter()
            .map(|t| (t.id, t.name.clone(), t.track.output_gain()))
            .collect();
        // `try_lock`, not `effects.slots.lock().unwrap()` — this runs
        // every frame, for every track, on the same `Mutex` `EffectChain::
        // process` itself `try_lock()`s every audio block (held for the
        // whole chain's processing, not just a quick read) just to read
        // this same slot list. A contended frame reuses `track.cached_
        // effect_slots` (last successful read) rather than skipping this
        // track's own editor windows outright — skipping used to mean
        // not calling `show_viewport_immediate` for a currently-open
        // editor that one frame, which egui treats as "closed" and fully
        // tears down/recreates, the exact "wrapper reverts to a blank
        // shell, then rebuilds" flicker reported live. The audio thread
        // never writes this list (only the GUI thread adds/removes/
        // reorders slots), so a few-microseconds-stale cache is
        // harmless — the GUI simply keeps drawing what it drew last
        // frame instead of nothing at all.
        for track in &mut self.tracks {
            if let Ok(slots) = track.track.effects.slots.try_lock_ignore_poison() {
                track.cached_effect_slots = slots.clone();
            }
            let slots = &track.cached_effect_slots;
            for slot in slots {
                let (toggled, action) = draw_effect_editor_window(
                    ctx,
                    slot,
                    sample_rate,
                    self.project_dir.as_deref(),
                    self.tempo_bpm,
                    self.time_sig_num,
                    self.playhead_beats,
                    self.playing,
                    any_gui_destroyed_at,
                    self.main_window_focused,
                    Some(track.id),
                    &track_picker,
                );
                space_toggled |= toggled;
                recorder_actions.extend(action);
                // `try_with_clap_effect_mut` — same reasoning as `try_
                // with_clap_instrument_mut` above, for the identical
                // reason: this is `EffectSlot::processor`'s own `Mutex`,
                // not just the slot list.
                if let Some(events) = slot.try_with_clap_effect_mut(|e| e.drain_undo_events()) {
                    undo_events.extend(events);
                }
            }
        }
        if let Some(audio) = &self.audio {
            if let Ok(slots) = audio.master_effects.slots.try_lock_ignore_poison() {
                self.cached_master_effect_slots = slots.clone();
            }
        }
        if self.audio.is_some() {
            let slots = self.cached_master_effect_slots.clone();
            for slot in &slots {
                let (toggled, action) = draw_effect_editor_window(
                    ctx,
                    slot,
                    sample_rate,
                    self.project_dir.as_deref(),
                    self.tempo_bpm,
                    self.time_sig_num,
                    self.playhead_beats,
                    self.playing,
                    any_gui_destroyed_at,
                    self.main_window_focused,
                    None,
                    &track_picker,
                );
                space_toggled |= toggled;
                recorder_actions.extend(action);
                if let Some(events) = slot.try_with_clap_effect_mut(|e| e.drain_undo_events()) {
                    undo_events.extend(events);
                }
            }
        }
        apply_undo_events(self, undo_events);
        (space_toggled, recorder_actions)
    }

    /// Every track with `show_editor` set gets its own real OS window
    /// this frame, via egui's multi-viewport support. Built-in modules
    /// render their own egui UI into it today; when CLAP/VST3 hosting
    /// lands, a plugin's own editor is the one thing that *can't* render
    /// through egui (it needs a raw platform window handle instead) — so
    /// giving every instrument its own window now keeps that transition
    /// from changing the UI's shape later.
    pub(crate) fn draw_instrument_windows(&mut self, ctx: &egui::Context) {
        let mut space_toggled = false;
        // Read once, outside the loop — every track's own recreate-
        // cooldown guard checks the *same* global timestamp; see its own
        // doc comment on `any_gui_destroyed_at` for why this is
        // deliberately not per-track.
        let any_gui_destroyed_at = self.any_gui_destroyed_at;
        // Read once, outside the loop, for the Sampler's own tempo/bar
        // grid (`sampler_ui::draw_waveform_and_loop_section`) — a plain
        // `f32`/`u32` copy, not a borrow, so retuning the song is
        // visible on the very next frame with no extra plumbing.
        let tempo_bpm = self.tempo_bpm;
        let beats_per_bar = self.time_sig_num;
        // The main window's own outer rect, captured once here (this
        // function runs directly from `update`, so `ctx` is still the
        // root viewport's context — one level up from the
        // `show_viewport_immediate` closure below, which gets a child
        // viewport's `ctx` instead). Used to give every newly-opened
        // instrument window an explicit starting position instead of
        // leaving it to the window manager's own placement heuristic,
        // which was landing new windows wherever the WM guessed (e.g.
        // cascaded off whatever unrelated window last had focus) rather
        // than anywhere near this app.
        let main_window_rect = ctx.input(|i| i.viewport().outer_rect);
        // `clap.undo` — drained per-track below, applied once after the
        // loop (same "collect while borrowing `self.tracks`, apply once
        // that borrow ends" restructuring `draw_effect_windows` uses,
        // for the identical reason: `apply_undo_events` needs `&mut
        // self` as a whole, which can't happen while `self.tracks.iter_
        // mut()` is still borrowed).
        let mut undo_events = Vec::new();
        for (track_index, track) in self.tracks.iter_mut().enumerate() {
            // `with_clap_gui_mut`, not `with_clap_instrument_mut` — this
            // state moved to `ClapGuiState` (see that struct's own doc
            // comment); a plain blocking lock here is fine (and correct
            // — no result to lose to contention) since the audio thread
            // never touches this mutex at all.
            if let Some(events) = track.track.with_clap_gui_mut(|gui| gui.drain_undo_events()) {
                undo_events.extend(events);
            }
            // Keep the wrapper's own OS window alive — just invisible —
            // for as long as its plugin's native GUI is too, rather than
            // fully tearing it down and recreating it on every hide/show
            // cycle: *not* calling `show_viewport_immediate` for a given
            // id is what closes a viewport for good (see
            // `SlimphonyApp::remove_track`'s own doc comment on
            // that — it hit basically this same class of bug, just via
            // track removal instead of a hide/show cycle), so
            // doing that on every `hide_editor` would still destroy the
            // wrapper each time even though `embedded_gui` itself now
            // survives one. That mismatch — the companion window still
            // alive, trying to reparent itself against a wrapper that's
            // mid-teardown/recreate — was observed producing a
            // `BadWindow` panic in winit's own `XResizeWindow`. The
            // wrapper only actually gets to close once `embedded_gui` is
            // `None` too (a real `close_editor`, not just `hide_editor`).
            let editor_visible_now = track.show_editor;
            if !editor_visible_now && track.embedded_gui.is_none() {
                continue;
            }
            let slot_label = match &track.slot {
                InstrumentSlot::Empty => "Empty".to_string(),
                InstrumentSlot::Clap(handle) => handle.display_name.clone(),
                InstrumentSlot::Vst3(handle) => handle.display_name.clone(),
            };
            // Checked up front (cheap — just two extension-pointer
            // lookups) so both the window's default size and the wrapper
            // bar's tab strip (or lack of one) can be decided before the
            // viewport even opens. `None`/no-Clap-slot both read as
            // unsupported.
            // Cached, not a fresh `try_lock` every frame — see `audio::
            // TrackHandle::gui_supported_cache`'s own doc comment.
            let gui_supported = *track.track.gui_supported_cache().get_or_init(|| {
                track
                    .track
                    .with_clap_gui_mut(|gui| gui.gui_supported())
                    .unwrap_or(false)
            });
            let effective_tab = track.wrapper_tab.unwrap_or(if gui_supported {
                crate::WrapperTab::Native
            } else {
                crate::WrapperTab::Generic
            });

            let viewport_id = instrument_viewport_id(track.id);
            // `gui_create` doesn't need a window to call into — CLAP's
            // `create()` only takes the API name and a floating/embedded
            // flag, no window handle (that comes later, via `set_parent`
            // — see `gui_embed`) — so it's safe to call here, before the
            // viewport (and hence the window whose size we're deciding)
            // even exists yet, purely to learn the plugin's own preferred
            // size ahead of time. It's already established elsewhere as
            // cheap/idempotent to call repeatedly (a no-op past the very
            // first time, on this or any later reopen — `hide_editor`
            // never invalidates it), so calling it a little earlier here
            // costs nothing. Knowing the real size up front means the
            // viewport can open *already* correctly sized instead of
            // opening at a rough guess and snapping to the real size a
            // frame or two later — that snap was the actual source of
            // the little "resize hop" that made the wrapper visibly lag
            // behind Vital's own (instantly-sized, since its companion
            // window is never WM-animated at all) content appearing.
            // Wide enough for a bundled instrument's two-per-oscillator
            // generic layout (waveform-icon row + level knob each) to
            // sit side by side without the third one's icons clipping;
            // tall enough for the generic panel's usual content plus the
            // wrapper bar reserved above it. The fallback for every case
            // below that isn't TriadicSynth's own measured size.
            let generic_default = [460.0, 400.0 + WRAPPER_BAR_HEIGHT];
            let native_size_hint = if gui_supported {
                track
                    .track
                    .with_clap_gui_mut(|gui| gui.gui_create())
                    .flatten()
            } else {
                None
            };
            let default_size = if let Some(native_size) = native_size_hint {
                let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
                [v.x, v.y]
            } else if gui_supported {
                // The plugin declined to report a size up front (or
                // `gui_create` itself failed) — fall back to the same
                // reasonable guess as before; the per-frame `gui_set_
                // size`/sync logic in the viewport below still corrects
                // it once it can, same as it always has.
                [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
            } else if let InstrumentSlot::Clap(handle) = &track.slot {
                if handle.plugin_id == crate::BUNDLED_TRIADIC_SYNTH_ID {
                    // TriadicSynth's own dedicated panel (`triadic_synth_ui`) —
                    // sized from `measure_panel_size`'s own real layout
                    // pass (a headless `egui::Context` run through the
                    // exact same drawing code the real panel uses), not
                    // a hand-typed pixel estimate: that used to drift
                    // from what's actually drawn (not wide enough, too
                    // tall), leaving the window sized loosely around the
                    // panes instead of tightly.
                    //
                    // `measure_panel_size`'s own probe wraps that draw
                    // call in an `egui::CentralPanel::default()`, same as
                    // the real window below — so `content` is the size
                    // drawn *inside* that panel's own default inner
                    // margin, not the margin included. Handing `content`
                    // straight to `with_inner_size` let the real
                    // window's own `CentralPanel` inset it a *second*
                    // time, silently shrinking the actual content area
                    // by `2 * CENTRAL_PANEL_MARGIN` per axis versus what
                    // was measured — exactly the "still missing a dozen-
                    // odd pixels, in both directions, no matter how much
                    // margin I add inside the panel itself" the user hit
                    // after already fixing the Amp Envelope box's own
                    // height. Same `2.0 * CENTRAL_PANEL_MARGIN` add-back
                    // `wrapper_size_for_native` already does for a native
                    // GUI's own reported size, for the identical reason.
                    let content = super::triadic_synth_ui::measure_panel_size(handle, &track.track);
                    [
                        content.x + 2.0 * CENTRAL_PANEL_MARGIN,
                        content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
                    ]
                } else if handle.plugin_id == crate::BUNDLED_SAMPLER_ID {
                    // The Sampler's own dedicated panel (`sampler_ui`) —
                    // wide/tall enough for the Envelope/AHDSR/Gain row
                    // (fixed height), the waveform view (fixed 110px
                    // tall) plus its Loop/Crossfade and edit-toggle
                    // rows, and the pitch/tune/Interpolation rows below,
                    // without a fresh window opening pre-scrolled or
                    // (the previous estimate's own problem) noticeably
                    // taller than the panel actually needs.
                    [520.0, 360.0 + WRAPPER_BAR_HEIGHT]
                } else if handle.plugin_id == crate::BUNDLED_DRUMKIT_ID {
                    // The Drum Kit's own dedicated panel (`drumkit_ui`)
                    // — computed from that panel's own layout constants
                    // (`drumkit_ui::measure_panel_size`; see its own doc
                    // comment for why this isn't a real measured layout
                    // pass the way `triadic_synth_ui`'s own equivalent
                    // is).
                    let content = super::drumkit_ui::measure_panel_size();
                    [
                        content.x + 2.0 * CENTRAL_PANEL_MARGIN,
                        content.y + WRAPPER_BAR_HEIGHT + 2.0 * CENTRAL_PANEL_MARGIN,
                    ]
                } else {
                    generic_default
                }
            } else {
                generic_default
            };
            // `with_drag_and_drop(true)`: off by default per-viewport in
            // this eframe version — needed for `drumkit_ui.rs`'s own
            // pad drag-and-drop (this is the instrument-editor viewport
            // the Drum Kit's own panel opens inside), and harmless for
            // every other instrument panel besides.
            let mut builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — {}", track.name, slot_label))
                .with_inner_size(default_size)
                .with_visible(editor_visible_now)
                .with_drag_and_drop(true);
            if let Some(main_rect) = main_window_rect {
                // Centered on the main window, with a small per-track
                // cascade so several instrument windows opened at once
                // don't land in an identical, fully-overlapping stack —
                // this is only ever the *initial* position (see
                // `ViewportBuilder::with_position`'s own doc comment), so
                // it never fights a window the user has since dragged
                // elsewhere.
                let cascade = egui::vec2(
                    (track_index % 6) as f32 * 24.0,
                    (track_index % 6) as f32 * 24.0,
                );
                let top_left = main_rect.center()
                    - egui::vec2(default_size[0], default_size[1]) / 2.0
                    + cascade;
                builder = builder.with_position(top_left);
            }

            let main_window_focused = self.main_window_focused;
            let slot = &track.slot;
            let test_note_held = &mut track.test_note_held;
            let sampler_waveform_cache = &mut track.sampler_waveform_cache;
            let wrapper_tab = &mut track.wrapper_tab;
            let embedded_gui = &mut track.embedded_gui;
            let gui_hidden_since = &mut track.gui_hidden_since;
            let last_wrapper_pos = &mut track.last_wrapper_pos;
            // The audio engine's own handle for this track — named
            // distinctly from `track` itself (the GUI-side struct, whose
            // own `hide_editor` is still needed after this closure runs,
            // see below) to avoid shadowing it.
            let track_handle = &track.track;
            let mut close_requested = false;

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                // `with_visible` above only sets the *initial* state —
                // keep it in sync on every later frame too (a plain
                // `Visible` toggle, not a rebuild, so nothing here races
                // the companion window the way tearing the whole
                // viewport down would).
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(editor_visible_now));
                if !editor_visible_now {
                    // Hidden but kept alive (see the loop's own comment
                    // above) — nothing else to do this frame. In
                    // particular: no `gui_show`/`sync_rect`/repaint-
                    // request churn for a plugin GUI that's deliberately
                    // not being shown right now either.
                    return;
                }
                // A wrapper around the instrument's own content — its
                // top bar reserved for plugin settings/management (a
                // sidechain-source picker, etc. — placeholder for now)
                // plus the same Native/Generic tab strip every instrument
                // gets, not just ones with a real embeddable native GUI
                // (`gui_supported`): TriadicSynth and the bundled Sampler have
                // no `clap.gui` extension to embed, so there's simply no
                // Native option to offer them, but they still wrap in
                // this exact bar with "Generic" shown as the one
                // (permanently active) tab — rather than the misleading
                // "coming soon" placeholder this used to show even
                // though real content (TriadicSynth's own dedicated panel, or
                // the generic knob/slider one) was already rendering
                // right below it the whole time.
                egui::TopBottomPanel::top("instrument_wrapper_bar")
                    .exact_height(WRAPPER_BAR_HEIGHT)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            if gui_supported {
                                if ui
                                    .selectable_label(
                                        effective_tab == crate::WrapperTab::Native,
                                        "Native",
                                    )
                                    .clicked()
                                {
                                    *wrapper_tab = Some(crate::WrapperTab::Native);
                                }
                                if ui
                                    .selectable_label(
                                        effective_tab == crate::WrapperTab::Generic,
                                        "Generic",
                                    )
                                    .clicked()
                                {
                                    *wrapper_tab = Some(crate::WrapperTab::Generic);
                                }
                            } else {
                                // No native GUI to embed — no Native option
                                // to offer, just the one (permanently
                                // active) Generic tab.
                                let _ = ui.selectable_label(true, "Generic");
                            }

                            // `clap.preset-load` — same plain path-field +
                            // Load button as `draw_effect_editor_window`'s
                            // own identical wrapper-bar addition; see that
                            // call site's own doc comment.
                            if track_handle.instrument_preset_load_supported() {
                                ui.separator();
                                let path_id = egui::Id::new(("preset_load_path", track.id));
                                let status_id = egui::Id::new(("preset_load_status", track.id));
                                let mut path = ui
                                    .memory(|m| m.data.get_temp::<String>(path_id))
                                    .unwrap_or_default();
                                ui.add(
                                    egui::TextEdit::singleline(&mut path)
                                        .hint_text("preset file path...")
                                        .desired_width(180.0),
                                );
                                if ui.button("Load").clicked() {
                                    let trimmed = path.trim().to_string();
                                    if !trimmed.is_empty() {
                                        track_handle.with_clap_instrument_mut(|inst| {
                                            inst.load_preset(&trimmed)
                                        });
                                    }
                                }
                                ui.memory_mut(|m| m.data.insert_temp(path_id, path));
                                if let Some(result) = track_handle
                                    .with_clap_gui_mut(|gui| gui.take_preset_result())
                                    .flatten()
                                {
                                    let text = match result {
                                        Ok(()) => "Preset loaded.".to_string(),
                                        Err(msg) => format!("Preset load failed: {msg}"),
                                    };
                                    ui.memory_mut(|m| m.data.insert_temp(status_id, text));
                                }
                                if let Some(status) =
                                    ui.memory(|m| m.data.get_temp::<String>(status_id))
                                {
                                    ui.weak(status);
                                }
                            }
                        });
                    });
                // Same nested-theme scope as the effect editor viewport
                // above (`theme::plugin_visuals()`) — see that call
                // site's own doc comment.
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.scope(|ui| {
                        *ui.visuals_mut() = theme::plugin_visuals();
                        match slot {
                            InstrumentSlot::Clap(handle) => {
                                let access = InstrumentGuiAccess(track_handle);
                                draw_native_gui_or_fallback(
                                    ctx,
                                    ui,
                                    effective_tab == crate::WrapperTab::Native && gui_supported,
                                    main_window_focused,
                                    &access,
                                    embedded_gui,
                                    gui_hidden_since,
                                    last_wrapper_pos,
                                    any_gui_destroyed_at,
                                    viewport_id,
                                    &slot_label,
                                    |ui| {
                                        draw_instrument_panel(
                                            ui,
                                            handle,
                                            track_handle,
                                            test_note_held,
                                            sampler_waveform_cache,
                                            tempo_bpm,
                                            beats_per_bar,
                                        )
                                    },
                                );
                            }
                            InstrumentSlot::Vst3(handle) => {
                                draw_vst3_instrument_panel(
                                    ui,
                                    handle,
                                    track_handle,
                                    test_note_held,
                                );
                            }
                            InstrumentSlot::Empty => {
                                ui.weak("No instrument loaded.");
                            }
                        }
                    });
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // A grabbed Space press from the plugin's own embedded
                // GUI (see `embedded_gui::EmbeddedPluginGui::new`'s own
                // doc comment) never reaches `ctx.input(...)` below —
                // it's delivered on this connection's own event queue
                // instead, which `draw_native_gui_or_fallback` -> the
                // embedded window's own `pump()` just drained. Folded
                // into the same `space_toggled` the wrapper window's own
                // (non-embedded) Space check feeds below.
                if embedded_gui
                    .as_mut()
                    .is_some_and(|w| w.take_space_pressed())
                {
                    space_toggled = true;
                }
                // Its own OS window — the main window's own key checks
                // never see a key press that landed here.
                //
                // Ctrl+Space always reaches the main transport, no matter
                // what has keyboard focus inside this window right now
                // (unlike plain Space below, still gated on `wants_
                // keyboard_input` so a real text field keeps typing a
                // literal space) — the combo is unambiguous enough to
                // never collide with typing, so it's always caught.
                if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Space)) {
                    space_toggled = true;
                }
                // Plain Space always means "toggle the main transport"
                // here, same as everywhere else in the app — the
                // Sampler's own wrapper used to instead retrigger the
                // loaded sample at its Root Key, which read as "the
                // spacebar sometimes doesn't control playback, it just
                // plays a sample instead" (reported directly): an
                // instrument's own editor window being open must never
                // change what the spacebar does to the transport. A
                // sample preview is still one click away on the generic
                // panel's own "Test Note" button.
                if !ctx.wants_keyboard_input()
                    && ctx.input(|i| i.key_pressed(egui::Key::Space) && !i.modifiers.ctrl)
                {
                    space_toggled = true;
                }
            });

            if close_requested {
                // The window's own [X] button — a plain "not right now",
                // same as any other close-this-editor gesture; see
                // `Track::hide_editor`.
                track.hide_editor(self.ui_time);
            }
        }
        if space_toggled {
            self.toggle_playback();
        }
        apply_undo_events(self, undo_events);
    }
}
