//! The effect editor window: `draw_effect_editor_window` and the per-frame pass that opens one window per effect slot.

use super::*;

/// The inputs of `slot` whose source pickers its bar draws on `owner`'s chain: the one
/// predicate for drawing them and for sizing the window (`effect_bar_floor`).
fn picker_inputs(
    slot: &effects::EffectSlot,
    owner: Option<crate::RouteTarget>,
) -> impl Iterator<Item = (SlotInput, crate::RouteTarget)> + '_ {
    [SlotInput::Sidechain, SlotInput::Midi]
        .into_iter()
        .filter_map(move |kind| owner.filter(|_| slot.has_input(kind)).map(|o| (kind, o)))
}

/// The narrowest an effect window may be: its bar's width from what it draws (`bar_floor`).
pub(super) fn effect_bar_floor(
    slot: &effects::EffectSlot,
    owner: Option<crate::RouteTarget>,
    gui: bool,
) -> f32 {
    bar_floor(gui, true, picker_inputs(slot, owner).count())
}

/// A bundled effect's default editor-window size, wrapper bar included.
/// Measured panels lay out inside a probe `CentralPanel`, so its margin
/// is added back once here; otherwise the real window insets the content
/// a second time (~12px too small, `StyleGuideAndTips.md` section 5, step 5).
pub(super) fn dedicated_effect_window_size(
    kind: effects::BundledEffectKind,
    min_width: f32,
) -> PanelWindow {
    use effects::BundledEffectKind as K;
    use PanelResize::{Fixed, Width};
    let (content, resize) = match kind {
        // The EQ graph stretches to a fixed width; only height is measured.
        K::ParametricEq => (
            egui::vec2(
                super::super::parametric_eq_ui::PANEL_WIDTH,
                super::super::parametric_eq_ui::measure_panel_height(),
            ),
            Width,
        ),
        K::Delay => (super::super::delay_ui::measure_panel_size(), Fixed),
        K::Reverb => (super::super::reverb_ui::measure_panel_size(), Fixed),
        K::Gate => (super::super::gate_ui::measure_panel_size(), Fixed),
        K::Compressor => (super::super::compressor_ui::measure_panel_size(), Fixed),
        K::Limiter => (super::super::limiter_ui::measure_panel_size(), Fixed),
        K::DeEsser => (super::super::deesser_ui::measure_panel_size(), Fixed),
        K::Wummsgeber => (super::super::wummsgeber_ui::measure_panel_size(), Fixed),
        K::Saturation => (super::super::saturation_ui::measure_panel_size(), Fixed),
        K::TransientShaper => (
            super::super::transient_shaper_ui::measure_panel_size(),
            Width,
        ),
        K::Chorus => (super::super::chorus_ui::measure_panel_size(), Fixed),
        K::Flanger => (super::super::flanger_ui::measure_panel_size(), Fixed),
        K::Phaser => (super::super::phaser_ui::measure_panel_size(), Fixed),
        K::StereoImager => (super::super::stereo_imager_ui::measure_panel_size(), Fixed),
        K::Arpeggiatore => (super::super::arpeggiatore_ui::measure_panel_size(), Width),
        K::Zuiver => (super::super::zuiver_ui::measure_panel_size(), Fixed),
        K::MeterBridge => (super::super::meter_bridge_ui::measure_panel_size(), Width),
    };
    PanelWindow {
        size: wrapper_window_size(content, min_width).into(),
        resize,
    }
}

/// The Meter Bridge window's key for `fit_window_on_change`.
pub(super) const METER_BRIDGE_FIT_KEY: &str = "meter_bridge_window_size";

/// One effect slot's editor window: a control per parameter, writing the
/// same atomics the processor reads. Closing clears `show_editor`.
/// Returns whether Space was pressed in this window (its own OS window,
/// so the main window's check never sees it).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_effect_editor_window(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    tempo_bpm: f32,
    // The song key's pitch classes (bit 0 = C), for Zuiver's "From song".
    song_notes: u16,
    // The Tracks pane's grid and meter (the Wummsgeber's cycle grid).
    grid: crate::span_edit::SnapGrid,
    any_gui_destroyed_at: Option<f64>,
    // Whose chain the slot sits on, for its sidechain and MIDI pickers: a
    // track's audio chain or Master; `None` on a MIDI effects chain, whose
    // slots take no sources.
    owner: Option<crate::RouteTarget>,
    // The owner's accent (`effect_owner_accent`): the bar and the panel.
    accent: egui::Color32,
    track_picker: &SourcePicks,
    window_placements: &mut WindowPlacements,
    facts: &PluginFacts,
    // The user's scale for this plugin's native GUI (`native_gui_scale`).
    gui_scale_choice: Option<u16>,
    keys: EffectWindowKeys,
    pinned: bool,
) -> EffectWindowOutcome {
    if !slot.show_editor.load(Ordering::Relaxed) {
        forget_fitted_size(ctx, METER_BRIDGE_FIT_KEY, slot.id as usize);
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
    let bar_floor = effect_bar_floor(slot, owner, gui_supported);
    let dedicated = bundled.map(|kind| dedicated_effect_window_size(kind, bar_floor));
    let size = if let Some(native_size) = native_size_hint {
        let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
        [v.x, v.y]
    } else if gui_supported {
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else if let Some(dedicated) = dedicated {
        dedicated.size
    } else {
        // Room for a name column beside the generic list's slider column.
        [420.0, 400.0 + WRAPPER_BAR_HEIGHT]
    };
    // A bundled panel's fact holds on every tab; the others follow their GUI.
    let resize = match dedicated {
        Some(dedicated) => dedicated.resize,
        None => PanelResize::third_party(
            effective_tab == crate::WrapperTab::Native && gui_supported,
            &access,
        ),
    };
    // `with_drag_and_drop(true)`: off by default per viewport; a file dropped from the file
    // manager is handed to the plugin (`plugin_file_drop`).
    let mut builder = resize.apply(
        plugin_wrapper_builder(viewport_id, slot.display_name.clone()).with_drag_and_drop(true),
        size,
        bar_floor,
    );
    if !native_size_unknown_in_cooldown(ctx, gui_supported, native_size_hint, any_gui_destroyed_at)
    {
        builder = builder.with_inner_size(size);
    }
    let placement_key = EditorWindow::Effect(slot.id);
    let builder = window_placements.place(builder, placement_key, viewport_id, size.into());
    let builder = super::super::window_placement::start_hidden(builder);
    let mut close_requested = false;
    let mut bar = WrapperBarOutcome::default();
    // The editor window's own parameter undo, over the panel it draws.
    let mut param_undo = slot.param_undo.lock_ignore_poison();
    let mut undo_step = None;
    let native_shown = effective_tab == crate::WrapperTab::Native && gui_supported;
    let mut new_slot_source: Option<(SlotInput, u64)> = None;
    let mut effect_steps: Vec<EffectStep> = Vec::new();
    let mut playing_keys = false;
    let mut notes = Vec::new();
    ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
        let ctx = &ui.ctx().clone();
        bar.dropped_files = super::super::widgets::OsFileDrop::capture(ctx).dropped;
        // Everything this window draws, the bar's Mix knob included, edits into its history.
        let edits = EditScope::enter();
        window_placements.observe(
            placement_key,
            ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
        );
        let (gui_docked, gui_focused) = slot
            .embedded_gui
            .lock_ignore_poison()
            .as_mut()
            .map_or((None, false), |gui| {
                (Some(gui.is_docked()), gui.has_input_focus())
            });
        let gui_embedded = gui_docked.is_some();
        let layer = BarLayer::for_wrapper(native_shown && gui_embedded, gui_focused);
        let this_focused = ctx.input(|i| i.focused);
        feed_effect_wrapper_keys(
            &mut bar.keys,
            ctx,
            keys.keyboard_as_midi,
            this_focused,
            native_shown && gui_embedded,
        );
        let cooldown_over = gui_cooldown_elapsed(any_gui_destroyed_at, ctx.input(|i| i.time));
        // Hidden while a modal dialog shows in the main window; above the
        // main window and nothing else otherwise.
        super::super::window_placement::sync_wrapper_visible(
            ctx,
            viewport_id,
            super::super::window_placement::wrapper_wanted_visible(ctx, true),
            wrapper_ready(native_shown, gui_docked, cooldown_over),
        );
        super::super::window_placement::ensure_transient_for_main(
            ctx,
            viewport_id,
            crate::embedded_gui::set_transient_for_main,
        );
        // The same wrapper bar every editor gets (`wrapper_first_tab`).
        wrapper_bar_panel(ctx, "effect_wrapper_bar").show_inside(ui, |ui| {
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
                if gui_supported {
                    ui.add_space(WRAPPER_BAR_GAP);
                }
                let size_fallback = native_shown
                    && slot
                        .with_native_gui_mut(|g| g.scale_fallback_applied())
                        .unwrap_or(false);
                bar.gui_scale_picked = gui_scale_pill(
                    ui,
                    slot.id,
                    gui_supported,
                    layer,
                    gui_scale_choice,
                    size_fallback,
                )
                .and_then(|pill| pill.picked);
                if let Some(pill) = keyboard_pill(ui, gui_supported, layer, keys.to_plugin, accent)
                {
                    if pill.clicked() {
                        bar.keys_to_plugin_picked = Some(!keys.to_plugin);
                    }
                }
                external_window_button(ctx, ui, &access, &slot.display_name);
                editor_retry_pill(ui, Some(slot.source.path()));
                if let Some(failure) = slot.failure() {
                    ui.add_space(WRAPPER_BAR_GAP);
                    if let Some(action) = failed_notice(ui, &slot.display_name, failure) {
                        bar.missing_action = Some(action);
                    }
                } else if slot.not_responding() {
                    ui.add_space(WRAPPER_BAR_GAP);
                    not_responding_notice(ui, &slot.display_name);
                }
                for (kind, owner) in picker_inputs(slot, owner) {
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
                {
                    ui.add_space(WRAPPER_BAR_GAP);
                    undo_step = super::super::widgets::undo_redo_request(
                        ui,
                        param_undo.can_undo(),
                        param_undo.can_redo(),
                    );
                }
                // Flush right, level with the tabs; the strip above sets the row's height.
                // No Bypass here: that stays on the slot in the MIDI and audio effects pane.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    draw_header_knob(ui, slot, Some(accent), layer);
                    bar.pin = pin_toggle(ui, layer, pinned);
                });
            });
        });
        if let Some(step) = undo_step {
            param_undo.step(step, &slot.controls, Some(&EffectStateAccess(slot)));
        }
        // A new scale: the GUI is created anew after the cooldown this starts.
        let any_gui_destroyed_at = if bar.gui_scale_picked.is_some() {
            destroy_native_gui_for_rescale(&access, &mut slot.embedded_gui.lock_ignore_poison());
            Some(ctx.input(|i| i.time))
        } else {
            any_gui_destroyed_at
        };
        egui::CentralPanel::default().show_inside(ui, |ui| {
            // Host-drawn panel content gets `theme::plugin_visuals()` in
            // the owner's accent; a plugin's own native GUI is unaffected.
            ui.scope(|ui| {
                *ui.visuals_mut() = theme::plugin_visuals(accent);
                draw_plugin_error(ui, &slot.readouts);
                let mut embedded_gui = slot.embedded_gui.lock_ignore_poison();
                let mut gui_hidden_since = slot.gui_hidden_since.lock_ignore_poison();
                let gave_up = draw_native_gui_or_fallback(
                    ctx,
                    ui,
                    native_shown,
                    &access,
                    gui_scale,
                    &mut embedded_gui,
                    &mut gui_hidden_since,
                    any_gui_destroyed_at,
                    true, // route_drops
                    viewport_id,
                    &slot.display_name,
                    |ui| {
                        use effects::BundledEffectKind as K;
                        if let Some(kind) = bundled_panel {
                            match kind {
                                K::ParametricEq => {
                                    super::super::parametric_eq_ui::draw_panel(
                                        ui,
                                        slot.id,
                                        &slot.controls,
                                        sample_rate,
                                        slot.spectrum_tap.as_ref(),
                                    );
                                }
                                K::Delay => {
                                    super::super::delay_ui::draw_panel(ui, slot);
                                }
                                K::Reverb => {
                                    super::super::reverb_ui::draw_panel(ui, slot);
                                }
                                K::Gate => {
                                    super::super::gate_ui::draw_panel(ui, slot);
                                }
                                K::Compressor => {
                                    super::super::compressor_ui::draw_panel(ui, slot);
                                }
                                K::Limiter => {
                                    super::super::limiter_ui::draw_panel(ui, slot, sample_rate);
                                }
                                K::DeEsser => {
                                    super::super::deesser_ui::draw_panel(ui, slot);
                                }
                                K::Wummsgeber => {
                                    super::super::wummsgeber_ui::draw_panel(
                                        ui, slot, grid, tempo_bpm,
                                    );
                                }
                                K::Saturation => {
                                    super::super::saturation_ui::draw_panel(ui, slot);
                                }
                                K::TransientShaper => {
                                    super::super::transient_shaper_ui::draw_panel(ui, slot);
                                }
                                K::Chorus => {
                                    super::super::chorus_ui::draw_panel(ui, slot);
                                }
                                K::Flanger => {
                                    super::super::flanger_ui::draw_panel(ui, slot);
                                }
                                K::Phaser => {
                                    super::super::phaser_ui::draw_panel(ui, slot);
                                }
                                K::StereoImager => {
                                    super::super::stereo_imager_ui::draw_panel(
                                        ui,
                                        slot,
                                        sample_rate,
                                    );
                                }
                                K::Arpeggiatore => {
                                    super::super::arpeggiatore_ui::draw_panel(ui, slot);
                                }
                                K::MeterBridge => {
                                    // The compared track's name and colour, as the picker lists it.
                                    let reference = slot
                                        .sidechain_pick()
                                        .and_then(|id| {
                                            track_picker.tracks.iter().find(|t| t.id == id)
                                        })
                                        .map(|t| super::super::meter_bridge_ui::ReferenceLook {
                                            name: t.name.clone(),
                                            colour: t
                                                .color
                                                .unwrap_or(egui::Color32::from_gray(160)),
                                        });
                                    let wanted = super::super::meter_bridge_ui::draw_panel(
                                        ui,
                                        slot,
                                        sample_rate,
                                        reference,
                                        &|| {
                                            super::super::meter_bridge_ui::channel_feeds(
                                                track_picker,
                                                owner.unwrap_or(crate::RouteTarget::Master),
                                                accent,
                                            )
                                        },
                                    );
                                    fit_window_on_change(
                                        ui,
                                        METER_BRIDGE_FIT_KEY,
                                        slot.id as usize,
                                        wanted,
                                        PanelResize::Width,
                                        bar_floor,
                                    );
                                }
                                K::Zuiver => {
                                    super::super::zuiver_ui::draw_panel(
                                        ui,
                                        slot,
                                        sample_rate,
                                        song_notes,
                                    );
                                }
                            }
                        } else if let Some(missing) = &slot.missing {
                            bar.missing_action =
                                missing_panel(ui, missing, facts.installable_id.is_some());
                        } else if slot.controls.is_empty() {
                            ui.weak("No adjustable parameters.");
                        } else {
                            let call_main =
                                |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                                    slot.with_native_gui_mut(|g| f(g));
                                };
                            let promoted = control_layout(ui.ctx(), &slot.controls).promoted;
                            bar.head_actions = draw_generic_panel(
                                ui,
                                &slot.controls,
                                promoted,
                                facts,
                                None,
                                // A MIDI-chain slot (no `owner`) is always kept awake.
                                owner.is_some().then(|| !slot.readouts.keep_awake()),
                                Some(&call_main),
                                slot.context_menu_supported,
                                None,
                            )
                            .head;
                        }
                    },
                );
                bar.dropped_files
                    .extend(take_relayed_drops(&mut embedded_gui));
                if gave_up {
                    *slot.wrapper_tab.lock_ignore_poison() = Some(crate::WrapperTab::Generic);
                    bar.could_not_show = Some(slot.display_name.clone());
                    ctx.request_repaint();
                }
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
                    bar.space_toggled |= routed.transport;
                    if playing_keys {
                        notes = routed.notes;
                    }
                }
            });
        });
        absorb_edits(ctx, &mut param_undo, edits, &slot.controls);
        if ctx.input(|i| i.viewport().close_requested()) {
            close_requested = true;
        }
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            bar.space_toggled = true;
        }
    });
    crate::embedded_gui::remember_wrapper_window(viewport_id);
    drop(param_undo);
    crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    if close_requested && pinned {
        // The window's [X] on a pinned window only unpins; the next one closes it.
        bar.pin = Some(false);
    } else if close_requested {
        crate::embedded_gui::gui_debug!("{placement_key:?}: close requested by its window");
        // A hide, not a destroy; see `EffectSlot::hide_editor`.
        slot.hide_editor(ctx.input(|i| i.time));
    }
    EffectWindowOutcome {
        bar,
        new_slot_source,
        effect_steps,
        playing_keys,
        notes,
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
pub(super) struct EffectWindowKeys {
    /// The plugin's keyboard pill is selected (`PluginPrefs::keys_to_plugin`).
    to_plugin: bool,
    /// The computer keyboard plays notes (the app's toggle).
    keyboard_as_midi: bool,
    main_window_focused: bool,
}

/// What one effect editor window decided this frame, applied by the caller.
#[derive(Default)]
pub(super) struct EffectWindowOutcome {
    /// What the bar and the window around it report, the same for an instrument's window.
    bar: WrapperBarOutcome,
    /// A track picked under "New sidechain input:" or "New MIDI input:"
    /// (its id), to route in.
    new_slot_source: Option<(SlotInput, u64)>,
    /// Source picks made in the bar, each already applied (one undo step apiece).
    effect_steps: Vec<EffectStep>,
    /// The window's grab takes the playing letters this frame.
    playing_keys: bool,
    /// The letter and digit (key, pressed) events it grabbed for notes.
    notes: Vec<(egui::Key, bool)>,
}

impl SlimphonicApp {
    /// Opens an OS window for every effect slot flagged `show_editor`
    /// (an atomic, since `EffectSlot` is shared with the audio thread).
    /// Returns whether Space was pressed in one of them.
    pub(crate) fn draw_effect_windows(&mut self, ctx: &egui::Context) -> bool {
        let sample_rate = self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(48_000);
        // The global recreate-cooldown timestamp; see `any_gui_destroyed_at`.
        let any_gui_destroyed_at = self.any_gui_destroyed_at;
        let mut space_toggled = false;
        // `clap.undo`: collected while borrowed, applied after.
        let mut undo_events = Vec::new();
        // What every window's bar reported, applied after the loops.
        let mut bars = Vec::new();
        // The letters the effect wrappers grabbed for notes, played after.
        let mut playing_keys = false;
        let mut notes = Vec::new();
        let mut new_slot_sources = Vec::new();
        let mut effect_steps: Vec<EffectStep> = Vec::new();
        let prefs = &self.web_catalog.prefs;
        let one_core = |source: &crate::plugin_source::PluginSource| {
            crate::app_tracks::one_core_of(source, crate::app_tracks::KEEP_ON_ONE_CORE, prefs)
        };
        let (keyboard_as_midi, main_window_focused) = (
            self.computer_keys.keyboard_as_midi_enabled,
            self.main_window_focused,
        );
        let keys_for = |slot: &effects::EffectSlot| EffectWindowKeys {
            to_plugin: slot.source.key().is_some_and(|k| prefs.keys_to_plugin(&k)),
            keyboard_as_midi,
            main_window_focused,
        };
        // The sidechain dropdowns' source list, built once.
        let track_picker = sidechain_picks(self);
        let grid = self.snap_grid();
        let played_bpm = self.played_bpm();
        let song_notes = self.key.1.steps(self.key.0).pitch_class_mask();
        let visuals = ctx.global_style().visuals.clone();
        // The GUI mirror, never the audio thread's lock, so every open editor
        // is shown every frame (egui tears down a viewport skipped for even
        // one frame: visible flicker).
        for track in &mut self.tracks {
            // Read every frame, so a colour change shows next frame.
            let accent = effect_owner_accent(Some(track), &visuals);
            let handle = track.track.clone();
            for chain in handle.effect_chains() {
                let chain_id = crate::EffectChainId::track(track.id, chain.role());
                for slot in &chain.snapshot() {
                    let drawn = std::time::Instant::now();
                    let outcome = draw_effect_editor_window(
                        ctx,
                        slot,
                        sample_rate,
                        played_bpm,
                        song_notes,
                        grid,
                        any_gui_destroyed_at,
                        (chain.role() == effects::EffectRole::Audio)
                            .then_some(crate::RouteTarget::Track(track.id)),
                        accent,
                        &track_picker,
                        &mut self.window_placements,
                        &plugin_facts_memo(
                            ctx,
                            self.web_catalog.revision(),
                            &slot.source,
                            &self.available_plugins,
                            &self.web_catalog.catalog,
                        )
                        .with_latency(slot.latency.load(Ordering::Relaxed), sample_rate)
                        .with_host_calls(slot.readouts.host_calls.rates())
                        .with_one_core(one_core(&slot.source))
                        .with_sandboxed(crate::app_tracks::sandbox_row_of(
                            &slot.source,
                            slot.sandboxed(),
                        ))
                        .with_file_loading(
                            crate::app_tracks::file_loading_row_of(&slot.source, slot.loads_files),
                        ),
                        slot.source
                            .key()
                            .and_then(|key| self.web_catalog.prefs.gui_scale(&key)),
                        keys_for(slot),
                        self.editor_pins.is_pinned(EditorWindow::Effect(slot.id)),
                    );
                    self.perf.frame_trace.note_window(drawn.elapsed(), || {
                        format!("effect window {} on {}", slot.display_name, track.name)
                    });
                    bars.push((WindowTarget::Effect(chain_id, slot.clone()), outcome.bar));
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
                    if let Some(events) = slot.with_clap_main_thread(|m| m.drain_undo_events()) {
                        undo_events.extend(events);
                    }
                }
            }
        }
        if let Some(slots) = self.audio.as_ref().map(|a| a.master_effects.snapshot()) {
            for slot in &slots {
                let drawn = std::time::Instant::now();
                let outcome = draw_effect_editor_window(
                    ctx,
                    slot,
                    sample_rate,
                    self.played_bpm(),
                    song_notes,
                    grid,
                    any_gui_destroyed_at,
                    Some(crate::RouteTarget::Master),
                    effect_owner_accent(None, &visuals),
                    &track_picker,
                    &mut self.window_placements,
                    &plugin_facts_memo(
                        ctx,
                        self.web_catalog.revision(),
                        &slot.source,
                        &self.available_plugins,
                        &self.web_catalog.catalog,
                    )
                    .with_latency(slot.latency.load(Ordering::Relaxed), sample_rate)
                    .with_host_calls(slot.readouts.host_calls.rates())
                    .with_one_core(one_core(&slot.source))
                    .with_sandboxed(crate::app_tracks::sandbox_row_of(
                        &slot.source,
                        slot.sandboxed(),
                    ))
                    .with_file_loading(crate::app_tracks::file_loading_row_of(
                        &slot.source,
                        slot.loads_files,
                    )),
                    slot.source
                        .key()
                        .and_then(|key| self.web_catalog.prefs.gui_scale(&key)),
                    keys_for(slot),
                    self.editor_pins.is_pinned(EditorWindow::Effect(slot.id)),
                );
                self.perf.frame_trace.note_window(drawn.elapsed(), || {
                    format!("effect window {} on Master", slot.display_name)
                });
                bars.push((
                    WindowTarget::Effect(crate::EffectChainId::Master, slot.clone()),
                    outcome.bar,
                ));
                effect_steps.extend(outcome.effect_steps);
                if let Some((kind, source)) = outcome.new_slot_source {
                    new_slot_sources.push((kind, slot.clone(), crate::RouteTarget::Master, source));
                }
                playing_keys |= outcome.playing_keys;
                notes.extend(outcome.notes);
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
        for (target, bar) in bars {
            space_toggled |= self.apply_wrapper_bar(ctx, &target, bar);
        }

        self.play_effect_wrapper_keys(ctx, playing_keys, &notes);
        space_toggled
    }

    /// Plays the letters an effect wrapper grabbed from its plugin's own GUI
    /// where the computer keyboard plays notes (`KeyboardNotes::targets`), as the
    /// instrument wrapper plays its own track. `playing`: an effect wrapper
    /// takes the playing keys this frame. When none does, or the target
    /// tracks change, the held notes end on the tracks they went to.
    pub(super) fn play_effect_wrapper_keys(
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
        let old = &self.computer_keys.effect_wrapper_note_targets;
        let changed =
            targets.len() != old.len() || targets.iter().zip(old).any(|(a, b)| !Arc::ptr_eq(a, b));
        if changed {
            for note in self.computer_keys.effect_wrapper_held_notes.release_all() {
                self.midi.keyboard().note_off(note);
            }
            self.computer_keys.effect_wrapper_note_targets = targets;
        }
        if !self.computer_keys.effect_wrapper_note_targets.is_empty() {
            let layout = self.keyboard_layout();
            play_grabbed_keys(
                ctx,
                &mut self.computer_keys.effect_wrapper_held_notes,
                notes,
                layout,
                self.midi.keyboard(),
            );
        }
    }
}
