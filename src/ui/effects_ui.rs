//! The bottom panel (the selected channel's or Master's filters & routing
//! summary, plus its effect chain), the effect-chain widget itself, every
//! instrument/effect editor pop-out window, and the knob-cluster helpers
//! those editors are built from.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;

use crate::{effects, instrument_viewport_id, knob_ui, nested_knob_ui, theme, truncate_label, AnyPluginInfo, ClapInstrumentHandle, DragPayload, InstrumentSlot, MinimalDawApp, RouteTarget, KNOB_SIZE};

fn effect_viewport_id(slot_id: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("effect_editor", slot_id))
}

/// Exact param names the two bundled plugins (and, at this host's own
/// choice, any other CLAP instrument that happens to match) expose for
/// their ADSR — in this order. A plugin whose params include all six of
/// these by exact name gets the nicer 4-knob-plus-tension-pair layout
/// (see `instrument::adsr_controls_ui`, which this mirrors) instead of
/// plain sliders for that part of its control list. This is purely an
/// opt-in convenience this host applies by name-matching — not a CLAP
/// convention of any kind — so a third-party plugin using different
/// names just gets sliders for everything, same as before.
const ADSR_PARAM_NAMES: [&str; 8] = ["Attack", "Attack Tension", "Hold", "Decay", "Decay Tension", "Sustain", "Release", "Release Tension"];
/// Root note every bundled instrument plugin uses for its "Test Note"
/// button — C5, the same "C4 = middle C = 60" convention the old
/// hardcoded Sampler used.
const TEST_NOTE: u8 = 72;
/// Height of the instrument-editor wrapper's top bar — see
/// `draw_instrument_windows`.
const WRAPPER_BAR_HEIGHT: f32 = 28.0;

/// The generic instrument-editor panel: works identically for the
/// bundled Sampler/Additive Synth and any other CLAP instrument plugin —
/// there's no more special-cased per-instrument GUI code anywhere in this
/// app. A press-and-hold Test Note button (works for any instrument via
/// plain note-on/off), the loaded sample's file name if the plugin has
/// one, the ADSR knob cluster if the plugin's params match
/// `ADSR_PARAM_NAMES`, and a plain slider for every other param.
fn draw_generic_instrument_panel(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, track: &Arc<crate::audio::TrackHandle>, test_note_held: &mut bool) {
    ui.horizontal(|ui| {
        if let Some(name) = handle.sample_path.lock().unwrap().as_ref().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())) {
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

    let adsr_indices: Option<Vec<usize>> = ADSR_PARAM_NAMES.iter().map(|want| handle.controls.iter().position(|c| c.name == *want)).collect();
    // Same opt-in-by-name-match idea as the ADSR cluster: the bundled
    // Additive Synth's "Osc N Waveform"/"Osc N Level" pairs (N = 1, 2, 3)
    // get the waveform-icon-picker-plus-level-knob layout; any other
    // plugin's params just fall through to plain sliders below.
    let osc_indices: Vec<(usize, usize)> = (1..=3u32)
        .filter_map(|n| {
            let wf = handle.controls.iter().position(|c| c.name == format!("Osc {n} Waveform"))?;
            let lvl = handle.controls.iter().position(|c| c.name == format!("Osc {n} Level"))?;
            Some((wf, lvl))
        })
        .collect();
    let osc_flat_indices: Vec<usize> = osc_indices.iter().flat_map(|&(a, b)| [a, b]).collect();
    let salt = Arc::as_ptr(handle) as usize;

    egui::ScrollArea::vertical().show(ui, |ui| {
        if !osc_indices.is_empty() {
            ui.horizontal(|ui| {
                for (osc_num, &(wf_idx, lvl_idx)) in osc_indices.iter().enumerate() {
                    draw_osc_control(ui, osc_num + 1, salt, &handle.controls[wf_idx], &handle.controls[lvl_idx]);
                }
            });
            ui.separator();
        }
        if let Some(indices) = &adsr_indices {
            draw_adsr_knob_cluster(ui, handle, indices, salt);
            ui.separator();
        }
        for (i, control) in handle.controls.iter().enumerate() {
            if adsr_indices.as_ref().is_some_and(|idx| idx.contains(&i)) || osc_flat_indices.contains(&i) {
                continue; // already drawn above
            }
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(&control.name).truncate());
                let mut value = control.value.get();
                if ui.add(egui::Slider::new(&mut value, control.min..=control.max)).changed() {
                    control.value.set(value);
                }
            });
        }
    });
}

/// The four waveform shapes the bundled Additive Synth's oscillators
/// support, matching `Waveform::to_u8`'s numbering exactly (0 = Saw,
/// 1 = Sine, 2 = Pyramid, 3 = Block).
const WAVEFORM_ICONS: [(&str, u8); 4] = [("Saw", 0), ("Sine", 1), ("Pyramid", 2), ("Block", 3)];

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
        _ => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
    }
}

/// One waveform-shape icon button: a small hand-drawn plot of the shape,
/// highlighted when it's the currently selected one. Click to select.
fn waveform_icon_button(ui: &mut egui::Ui, waveform: u8, selected: bool) -> egui::Response {
    let size = egui::vec2(24.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let visuals = ui.visuals().clone();
    let bg = if selected { visuals.selection.bg_fill } else { visuals.extreme_bg_color };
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
            egui::pos2(rect.left() + 3.0 + x * (rect.width() - 6.0), rect.center().y - y * (rect.height() * 0.35))
        })
        .collect();
    painter.add(egui::Shape::line(pts, egui::Stroke::new(1.3_f32, stroke_color)));
    response
}

/// One oscillator's controls: its waveform-icon picker plus a Level knob
/// underneath, the same pairing (and the same icon shapes) the old
/// hand-rolled Additive Synth panel used before it became a generic CLAP
/// plugin.
fn draw_osc_control(ui: &mut egui::Ui, osc_num: usize, salt: usize, waveform_control: &effects::EffectControl, level_control: &effects::EffectControl) {
    ui.vertical(|ui| {
        ui.label(format!("Osc {osc_num}"));
        let current_wf = waveform_control.value.get().round() as u8;
        ui.horizontal(|ui| {
            for (name, val) in WAVEFORM_ICONS {
                if waveform_icon_button(ui, val, current_wf == val).on_hover_text(name).clicked() {
                    waveform_control.value.set(val as f32);
                }
            }
        });
        let mut lvl = level_control.value.get();
        knob_ui(ui, egui::Id::new((salt, "osclvl", osc_num)), &mut lvl, level_control.min, level_control.max, KNOB_SIZE).on_hover_text("Level");
        level_control.value.set(lvl);
    });
}

/// Attack, Hold, Decay, Sustain, Release (AHDSR), each its own labeled
/// knob — Attack, Decay, and Release each carry a smaller "tension" knob
/// nested right on top of them (shaping that stage's curve), rather than
/// the tension pair sitting off to the side the way it used to. Hold and
/// Sustain have no shape to tension (Hold is a flat plateau at full
/// level, Sustain a flat held level), so they stay plain knobs. Driven by
/// whichever `EffectControl`s `indices` (into `handle.controls`, in
/// `ADSR_PARAM_NAMES` order) point at.
fn draw_adsr_knob_cluster(ui: &mut egui::Ui, handle: &Arc<ClapInstrumentHandle>, indices: &[usize], salt: usize) {
    let tension_size = KNOB_SIZE * 0.5;
    ui.horizontal(|ui| {
        nested_knob_control(
            ui,
            "Attack",
            (salt, "atk"),
            &handle.controls[indices[0]],
            "Attack Tension",
            (salt, "atten"),
            &handle.controls[indices[1]],
            tension_size,
        );
        labeled_knob_control(ui, "Hold", (salt, "hold"), &handle.controls[indices[2]]);
        nested_knob_control(
            ui,
            "Decay",
            (salt, "dec"),
            &handle.controls[indices[3]],
            "Decay Tension",
            (salt, "dten"),
            &handle.controls[indices[4]],
            tension_size,
        );
        labeled_knob_control(ui, "Sustain", (salt, "sus"), &handle.controls[indices[5]]);
        nested_knob_control(
            ui,
            "Release",
            (salt, "rel"),
            &handle.controls[indices[6]],
            "Release Tension",
            (salt, "rten"),
            &handle.controls[indices[7]],
            tension_size,
        );
    });
}

fn labeled_knob_control(ui: &mut egui::Ui, label: &str, salt: (usize, &str), control: &effects::EffectControl) {
    ui.vertical(|ui| {
        ui.label(label);
        let mut v = control.value.get();
        knob_ui(ui, egui::Id::new(salt), &mut v, control.min, control.max, KNOB_SIZE);
        control.value.set(v);
    });
}

/// A labeled outer knob with a smaller tension knob nested on top of it
/// (see `nested_knob_ui`) — the ADSR-stage-plus-curve-shape pairing this
/// app's plugins all share.
#[allow(clippy::too_many_arguments)]
fn nested_knob_control(
    ui: &mut egui::Ui,
    outer_label: &str,
    outer_salt: (usize, &str),
    outer_control: &effects::EffectControl,
    inner_label: &str,
    inner_salt: (usize, &str),
    inner_control: &effects::EffectControl,
    inner_size: f32,
) {
    ui.vertical(|ui| {
        ui.label(outer_label);
        let mut outer_v = outer_control.value.get();
        let mut inner_v = inner_control.value.get();
        let (outer_resp, inner_resp) = nested_knob_ui(
            ui,
            egui::Id::new(outer_salt),
            &mut outer_v,
            outer_control.min,
            outer_control.max,
            KNOB_SIZE,
            egui::Id::new(inner_salt),
            &mut inner_v,
            inner_control.min,
            inner_control.max,
            inner_size,
        );
        outer_resp.on_hover_text(outer_label);
        inner_resp.on_hover_text(inner_label);
        outer_control.value.set(outer_v);
        inner_control.value.set(inner_v);
    });
}

/// One effect slot's parameter-editor window: a slider per LADSPA control
/// port, reading/writing the same atomics the audio-thread processor
/// reads every block — no extra syncing needed. Closing the window clears
/// `show_editor` so it doesn't reopen itself next frame. Returns whether
/// Space was pressed in this window (see `draw_effect_windows`) — this
/// pop-out is its own OS window, so the main window's own Space-bar
/// check never sees a key press that landed here.
fn draw_effect_editor_window(ctx: &egui::Context, slot: &Arc<effects::EffectSlot>) -> bool {
    if !slot.show_editor.load(Ordering::Relaxed) {
        return false;
    }
    let viewport_id = effect_viewport_id(slot.id);
    let builder = egui::ViewportBuilder::default().with_title(slot.display_name.clone()).with_inner_size([300.0, 400.0]);
    let mut close_requested = false;
    let mut space_toggled = false;
    ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if slot.controls.is_empty() {
                ui.weak("No adjustable parameters.");
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for control in &slot.controls {
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(&control.name).truncate());
                            let mut value = control.value.get();
                            if ui.add(egui::Slider::new(&mut value, control.min..=control.max)).changed() {
                                control.value.set(value);
                            }
                        });
                    }
                });
            }
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            space_toggled = true;
        }
    });
    if close_requested {
        slot.show_editor.store(false, Ordering::Relaxed);
    }
    space_toggled
}

/// Draws one effect chain (a channel's or Master's — the chain doesn't
/// distinguish) as a horizontal row of loaded slots plus a trailing
/// add-effect zone, up to `effects::MAX_CHAIN_LEN`. That zone is both a
/// drop target for a dragged effect plugin (highlights and accepts one
/// while `dragging_effect` is `Some`) and a real button — clicking it
/// opens a popup listing `available_effects` to pick from directly,
/// covering the no-plugin-browser-open case the "+" used to be blind to.
/// Bypass, remove, and open-editor all act directly on the shared
/// `Arc<EffectSlot>`s' atomics/mutex — no `&mut self` needed, so this
/// stays a free function. Returns the effect to add (dropped or picked),
/// if any — the caller instantiates it (needs `&mut self`).
fn draw_effect_chain_ui(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    dragging_effect: Option<&AnyPluginInfo>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    available_effects: &[AnyPluginInfo],
) -> Option<AnyPluginInfo> {
    let mut result = None;
    // The whole row — not just the small "+" square — accepts a dropped
    // effect, same forgiving, generous drop target a MIDI clip or sample
    // gets when dropped onto a channel's full-width lane, rather than
    // requiring a pixel-precise drop on one small icon.
    let row_rect = ui.available_rect_before_wrap();
    // Drag-to-reorder state: which slot index (if any) is currently being
    // dragged by its handle — kept in `ui.memory()`, keyed per-chain,
    // since this is a purely local, transient gesture that doesn't need
    // to cross app boundaries the way `self.dragging` payloads do (this
    // function operates directly on the chain's own `Mutex`, no `&mut
    // self` at all).
    let reorder_drag_id = ui.id().with(("effect_reorder_drag", chain as *const effects::EffectChain as usize));
    let dragging_slot: Option<usize> = ui.memory(|m| m.data.get_temp::<Option<usize>>(reorder_drag_id)).flatten();
    let mut reorder: Option<(usize, usize)> = None;
    ui.horizontal(|ui| {
        let mut remove_idx: Option<usize> = None;
        {
            let slots = chain.slots.lock().unwrap();
            for (i, slot) in slots.iter().enumerate() {
                let bypassed = slot.bypassed.load(Ordering::Relaxed);
                let slot_response = egui::Frame::group(ui.style())
                    .fill(if bypassed { ui.visuals().faint_bg_color } else { ui.visuals().extreme_bg_color })
                    .show(ui, |ui| {
                        ui.set_width(88.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let handle = ui.add(egui::Label::new("☰").sense(egui::Sense::drag()).selectable(false)).on_hover_text("Drag to reorder");
                                if handle.dragged() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                }
                                if handle.drag_started() {
                                    ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(i)));
                                }
                                let label = ui
                                    .add(egui::Label::new(truncate_label(&slot.display_name, 11)).sense(egui::Sense::click()).selectable(false))
                                    .on_hover_text(format!("{} — click to edit parameters", slot.display_name));
                                if label.clicked() {
                                    slot.show_editor.store(true, Ordering::Relaxed);
                                }
                            });
                            ui.horizontal(|ui| {
                                if ui.small_button(if bypassed { "🔇" } else { "🔊" }).on_hover_text("Bypass").clicked() {
                                    slot.bypassed.store(!bypassed, Ordering::Relaxed);
                                }
                                if ui.small_button("🗑").on_hover_text("Remove from chain").clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        });
                    })
                    .response;
                if let Some(from) = dragging_slot {
                    if from != i {
                        if let Some(pos) = pointer_pos {
                            if slot_response.rect.contains(pos) {
                                ui.painter().rect_stroke(slot_response.rect, 3.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                if pointer_released {
                                    reorder = Some((from, i));
                                }
                            }
                        }
                    }
                }
            }
        }
        if pointer_released && dragging_slot.is_some() {
            ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, None::<usize>));
        }
        if let Some((from, to)) = reorder {
            let mut slots = chain.slots.lock().unwrap();
            let moved = slots.remove(from);
            slots.insert(to, moved);
        }
        if let Some(idx) = remove_idx {
            chain.slots.lock().unwrap().remove(idx);
        }

        let can_add = chain.slots.lock().unwrap().len() < effects::MAX_CHAIN_LEN;
        if can_add {
            let (slot_rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 58.0), egui::Sense::click());
            let visuals = ui.visuals().clone();
            ui.painter().rect_stroke(slot_rect, 3.0, egui::Stroke::new(1.0_f32, visuals.weak_text_color()));
            ui.painter().text(slot_rect.center(), egui::Align2::CENTER_CENTER, "+", egui::FontId::proportional(16.0), visuals.weak_text_color());
            let popup_id = ui.make_persistent_id(("add_effect_popup", chain as *const effects::EffectChain as usize));
            if response.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup_id));
            }
            egui::popup_below_widget(ui, popup_id, &response, egui::PopupCloseBehavior::CloseOnClick, |ui| {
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
            });
        }
    });

    let can_add_drop = chain.slots.lock().unwrap().len() < effects::MAX_CHAIN_LEN;
    if can_add_drop {
        if let Some(dragged) = dragging_effect {
            if let Some(pos) = pointer_pos {
                if row_rect.contains(pos) {
                    ui.painter().rect_stroke(row_rect.shrink(2.0), 4.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                    if pointer_released {
                        result = Some(dragged.clone());
                    }
                }
            }
        }
    }
    result
}

impl MinimalDawApp {
    /// The bottom panel: the selected channel's (or Master's) filters &
    /// routing summary, and its effect chain.
    pub(crate) fn draw_bottom_panel(&mut self, ctx: &egui::Context) {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // Which chain the bottom panel shows this frame — Master's or the
        // selected channel's own — captured before the panel closure so
        // it doesn't need to re-borrow `self` inside (an `Arc<TrackHandle>`
        // clone for a channel, `AudioEngine`'s own `Arc<EffectChain>` for
        // Master; both cheap, both keep the chain alive without holding
        // `self` borrowed).
        enum ChainOwner {
            Master,
            Channel(Arc<crate::audio::TrackHandle>),
        }
        let chain_owner = if self.master_selected {
            Some(ChainOwner::Master)
        } else {
            self.selected_channel.and_then(|i| self.channels.get(i)).map(|c| ChainOwner::Channel(c.track.clone()))
        };
        let master_chain = self.audio.as_ref().map(|a| a.master_effects.clone());
        let dragging_effect = match &self.dragging {
            Some(DragPayload::Plugin(p)) if !p.is_instrument() => Some(p.clone()),
            _ => None,
        };
        let available_effects: Vec<AnyPluginInfo> = self.available_plugins.iter().filter(|p| !p.is_instrument()).cloned().collect();
        let mut picked_effect: Option<AnyPluginInfo> = None;

        egui::TopBottomPanel::bottom("bottom_panel")
            .resizable(false)
            .exact_height(120.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                if self.master_selected {
                    ui.strong("Master — Filters & Routing");
                    ui.label("Output: Speakers");
                } else {
                    match self.selected_channel.and_then(|i| self.channels.get(i)) {
                        Some(channel) => {
                            ui.strong(format!("{} — Filters & Routing", channel.name));
                            let outputs: Vec<String> = channel
                                .route_targets
                                .iter()
                                .map(|edge| {
                                    let name = match edge.target {
                                        RouteTarget::Master => "Master".to_string(),
                                        RouteTarget::Channel(id) => self.channels.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_else(|| "?".to_string()),
                                    };
                                    format!("{name} ({:.0}%)", edge.gain)
                                })
                                .collect();
                            let output = if outputs.is_empty() { "(none)".to_string() } else { outputs.join(", ") };
                            ui.label(format!("Output: {output}"));
                        }
                        None => {
                            ui.weak("Select a channel to view its filters and routing.");
                        }
                    }
                }
                ui.separator();
                match &chain_owner {
                    Some(ChainOwner::Master) => match &master_chain {
                        Some(chain) => {
                            picked_effect = draw_effect_chain_ui(ui, chain, dragging_effect.as_ref(), pointer_pos, pointer_released, &available_effects);
                        }
                        None => {
                            ui.weak("No audio device — effects unavailable.");
                        }
                    },
                    Some(ChainOwner::Channel(track)) => {
                        picked_effect = draw_effect_chain_ui(ui, &track.effects, dragging_effect.as_ref(), pointer_pos, pointer_released, &available_effects);
                    }
                    None => {}
                }
            });
        if let Some(plugin) = picked_effect {
            match &chain_owner {
                Some(ChainOwner::Master) => {
                    if let Some(chain) = &master_chain {
                        self.add_effect_to_chain(chain, &plugin);
                    }
                }
                Some(ChainOwner::Channel(track)) => {
                    self.add_effect_to_chain(&track.effects, &plugin);
                }
                None => {}
            }
        }
    }

    /// Opens an OS window for every effect slot (across every channel's
    /// chain and Master's) currently flagged `show_editor` — same
    /// every-frame pattern as `draw_instrument_windows`/
    /// `draw_piano_roll_windows`, just driven by an atomic instead of a
    /// plain field since `EffectSlot` is shared with the audio thread.
    /// Returns whether Space was pressed in one of these windows — the
    /// caller (which has `&mut self`) applies `toggle_playback` for it,
    /// since this method itself only needs `&self`.
    pub(crate) fn draw_effect_windows(&self, ctx: &egui::Context) -> bool {
        let mut space_toggled = false;
        for channel in &self.channels {
            let slots: Vec<Arc<effects::EffectSlot>> = channel.track.effects.slots.lock().unwrap().clone();
            for slot in &slots {
                if draw_effect_editor_window(ctx, slot) {
                    space_toggled = true;
                }
            }
        }
        if let Some(audio) = &self.audio {
            let slots: Vec<Arc<effects::EffectSlot>> = audio.master_effects.slots.lock().unwrap().clone();
            for slot in &slots {
                if draw_effect_editor_window(ctx, slot) {
                    space_toggled = true;
                }
            }
        }
        space_toggled
    }

    /// Every channel with `show_editor` set gets its own real OS window
    /// this frame, via egui's multi-viewport support. Built-in modules
    /// render their own egui UI into it today; when CLAP/VST3 hosting
    /// lands, a plugin's own editor is the one thing that *can't* render
    /// through egui (it needs a raw platform window handle instead) — so
    /// giving every instrument its own window now keeps that transition
    /// from changing the UI's shape later.
    pub(crate) fn draw_instrument_windows(&mut self, ctx: &egui::Context) {
        let mut space_toggled = false;
        for channel in self.channels.iter_mut() {
            if !channel.show_editor {
                continue;
            }
            let slot_label = match &channel.slot {
                InstrumentSlot::Empty => "Empty".to_string(),
                InstrumentSlot::Clap(handle) => handle.display_name.clone(),
            };
            let viewport_id = instrument_viewport_id(channel.id);
            let builder = egui::ViewportBuilder::default()
                .with_title(format!("{} — {}", channel.name, slot_label))
                // Wide enough for the Additive Synth's three oscillator
                // columns (waveform-icon row + level knob each) to sit
                // side by side without the third one's icons clipping;
                // tall enough for the generic panel's usual content plus
                // the wrapper bar reserved above it.
                .with_inner_size([460.0, 400.0 + WRAPPER_BAR_HEIGHT]);

            let slot = &channel.slot;
            let track = &channel.track;
            let test_note_held = &mut channel.test_note_held;
            let mut close_requested = false;

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                // A wrapper around the instrument's own content: today
                // that's just this generic knob/slider panel, but this
                // bar is the seam a real plugin GUI (hosted as a native
                // child window once we support that) and per-instrument
                // settings (e.g. picking a sidechain source) will slot
                // into later — placeholder only for now.
                egui::TopBottomPanel::top("instrument_wrapper_bar").exact_height(WRAPPER_BAR_HEIGHT).show(ctx, |ui| {
                    ui.add_space(4.0);
                    ui.weak("Plugin Settings — coming soon");
                });
                egui::CentralPanel::default().show(ctx, |ui| match slot {
                    InstrumentSlot::Clap(handle) => {
                        draw_generic_instrument_panel(ui, handle, track, test_note_held);
                    }
                    InstrumentSlot::Empty => {
                        ui.weak("No instrument loaded.");
                    }
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window — the main window's own Space-bar
                // check never sees a key press that landed here.
                if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    space_toggled = true;
                }
            });

            if close_requested {
                channel.show_editor = false;
            }
        }
        if space_toggled {
            self.toggle_playback();
        }
    }
}
