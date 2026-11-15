//! The instrument editor windows: `draw_instrument_windows` and the per-window drawing of one instrument's wrapper.

use super::*;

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
    /// The file of a sample drag from the Browser in flight.
    dragging_wav_path: Option<PathBuf>,
    /// The ROOT window's view of that drag, in screen space.
    root_drag_released: bool,
    root_global_cursor_pos: Option<egui::Pos2>,
    /// The audio callback's heartbeat (`InstrumentPresetHost`).
    heartbeat: Option<&'a std::sync::atomic::AtomicU64>,
    /// What the wrapper's facts line is resolved from.
    plugins: &'a [AnyPluginInfo],
    catalog: &'a crate::web_catalog::manifest::Catalog,
    /// `WebCatalog::revision`, what the facts line is memoized on.
    catalog_revision: u64,
    /// Each plugin's native-GUI scale (`PluginPrefs::gui_scale`) and
    /// keyboard pill (`PluginPrefs::keys_to_plugin`).
    prefs: &'a crate::plugin_prefs::PluginPrefs,
    /// Where the computer keyboard's notes are recorded as held (device 1).
    keyboard: &'a crate::midi::KeyboardNotes,
    /// The Play helpers' Latch, for the bar's Latch pill.
    latch: bool,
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
    /// The Latch pill's new state, the Play helpers' Latch.
    latch_picked: Option<bool>,
    /// The Generic tab's Reload and sleep checkbox.
    head_actions: GenericHeadActions,
    /// A missing plugin's button pressed in the window.
    missing_action: Option<MissingAction>,
    /// The key events this editor's own window saw, for the app's one
    /// computer-keyboard driver (`SlimphonicApp::apply_keyboard_events`).
    keys: crate::computer_keyboard::KeyboardFeed,
    /// The Groovebox panel's edits and row commands.
    groovebox: Option<super::super::groovebox_ui::GrooveboxOutput>,
    /// Space in a Groovebox window: Groovebox Play.
    groovebox_space: bool,
    /// The window's undo or redo of an app step: a Groovebox's pattern edit or a Sampler's
    /// slice table edit.
    app_step: Option<crate::edit_history::UndoStep>,
    /// The Sampler's slice table edits, applied by the app after the loop.
    slice_actions: Vec<super::super::sampler_ui::SliceAction>,
    /// The Sampler's "To MIDI clip", placed by the app after the loop.
    slice_clip: Option<crate::app_midi::SliceClipSource>,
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
        ref dragging_wav_path,
        root_drag_released,
        root_global_cursor_pos,
        heartbeat,
        plugins,
        catalog,
        catalog_revision,
        prefs,
        keyboard,
        latch,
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
    let editor_visible_now = track.view.show_editor;
    let viewport_id = track.editor_viewport_id();
    let visible_sent_id = super::super::window_placement::wrapper_visible_sent_id(viewport_id);
    if !editor_visible_now && track.view.embedded_gui.is_none() {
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
        let v =
            wrapper_size_for_native(native_size, ctx.pixels_per_point(), INSTRUMENT_SHOWS_LATCH);
        [v.x, v.y]
    } else if gui_supported {
        // No size reported: a reasonable guess, corrected by
        // the per-frame sync later.
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else if let InstrumentSlot::Plugin(handle) = &track.slot {
        match bundled_kind {
            Some(BundledInstrumentKind::TriadicSynth) => {
                // Sized from `measure_panel_size`'s real layout pass.
                let content =
                    super::super::triadic_synth_ui::measure_panel_size(handle, &track.track);
                wrapper_window_size(content, INSTRUMENT_SHOWS_LATCH).into()
            }
            Some(BundledInstrumentKind::Sampler) => {
                let content = super::super::sampler_ui::measure_panel_size();
                wrapper_window_size(content, INSTRUMENT_SHOWS_LATCH).into()
            }
            Some(BundledInstrumentKind::DrumKit) => {
                // The Drum Kit's panel, from its layout constants.
                let content = super::super::drumkit_ui::measure_panel_size();
                wrapper_window_size(content, INSTRUMENT_SHOWS_LATCH).into()
            }
            Some(BundledInstrumentKind::Groovebox) => match &track.groovebox {
                Some(pattern) => wrapper_window_size(
                    super::super::groovebox_ui::window_content_size(pattern, meter),
                    INSTRUMENT_SHOWS_LATCH,
                )
                .into(),
                None => generic_default,
            },
            Some(BundledInstrumentKind::Luthier) => {
                // Measured like TriadicSynth's.
                let workshop =
                    super::super::luthier_ui::workshop_on(ctx, Arc::as_ptr(handle) as usize);
                let content =
                    super::super::luthier_ui::measure_panel_size(&handle.controls, workshop);
                wrapper_window_size(content, INSTRUMENT_SHOWS_LATCH).into()
            }
            None => generic_default,
        }
    } else {
        generic_default
    };
    // `with_drag_and_drop(true)`: off by default per viewport, needed
    // for the Drum Kit's pad drag-and-drop.
    let mut builder = plugin_wrapper_builder(
        viewport_id,
        format!("{} — {}", track.name, slot_label),
        INSTRUMENT_SHOWS_LATCH,
    )
    .with_visible(super::super::window_placement::wrapper_wanted_visible(
        ctx,
        editor_visible_now,
    ))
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
    track.view.param_undo.bind(controls);
    let param_undo = &mut track.view.param_undo;
    // A Groovebox's or a Sampler's window's Ctrl+Z undoes its newest edit, a knob (this
    // history) or a pattern step or slice table edit (app undo, applied after the loop):
    // `UndoLanes` keeps their order.
    let is_groovebox = track.groovebox.is_some();
    let has_app_lane = is_groovebox
        || track
            .slot
            .handle()
            .is_some_and(|h| h.plugin_id() == crate::BUNDLED_SAMPLER_ID);
    let track_id = track.id;
    let window_lanes = &mut track.window_lanes;
    let mut app_step = None;
    let mut undo_step = None;
    let native_shown = effective_tab == crate::WrapperTab::Native && gui_supported;
    let mut gui_scale_picked = None;
    let mut generic_claim_action = None;
    let slot = &track.slot;
    let facts = slot
        .handle()
        .map(|h| plugin_facts_memo(ctx, catalog_revision, &h.source, plugins, catalog))
        .unwrap_or_default()
        .with_latency(track.track.instrument_latency(), sample_rate)
        .with_host_calls(track.track.instrument_readouts().host_calls.rates())
        .with_one_core(slot.handle().and_then(|h| {
            crate::app_tracks::one_core_of(&h.source, crate::app_tracks::KEEP_ON_ONE_CORE, prefs)
        }))
        .with_sandboxed(slot.handle().and_then(|h| {
            crate::app_tracks::sandbox_row_of(&h.source, track.track.instrument_sandboxed())
        }));
    let test_note_held = &mut track.view.test_note_held;
    let sampler_waveform_cache = &mut track.view.sampler_waveform_cache;
    let wrapper_tab = &mut track.view.wrapper_tab;
    let embedded_gui = &mut track.view.embedded_gui;
    let gui_hidden_since = &mut track.view.gui_hidden_since;
    let mut keys_to_plugin_picked = None;
    let mut latch_picked = None;
    let mut head_actions = GenericHeadActions::default();
    let mut missing_action: Option<MissingAction> = None;
    let wrapper_keyboard_held_notes = &mut track.view.wrapper_keyboard_held_notes;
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
    let mut sampler_out = super::super::sampler_ui::SamplerPanelOutput::default();
    let groovebox_pattern = track.groovebox.as_ref();
    let mut groovebox_out = None;
    let groovebox_track_name = track.name.as_str();
    // Translated into this viewport's own local space from
    // *inside* its own `show_viewport_immediate` closure below,
    // since only there is its own current outer rect known —
    // see `root_global_cursor_pos`'s own doc comment above.

    ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
        let ctx = &ui.ctx().clone();
        let edits = EditScope::enter();
        // `with_visible` only sets the initial state; keep it in
        // sync, sending only a change: every viewport command also
        // requests a repaint, so a per-frame send kept the app
        // repainting at the display's full rate.
        super::super::window_placement::sync_wrapper_visible(
            ctx,
            viewport_id,
            super::super::window_placement::wrapper_wanted_visible(ctx, editor_visible_now),
        );
        // Above the main window, and above nothing else.
        super::super::window_placement::ensure_transient_for_main(
            ctx,
            viewport_id,
            crate::embedded_gui::set_transient_for_main,
        );
        if !editor_visible_now {
            // Hidden but alive: nothing else to do this frame.
            return;
        }
        window_placements.observe(
            placement_key,
            ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
        );
        let this_focused = ctx.input(|i| i.focused);
        outcome
            .keys
            .feed(ctx, keyboard_as_midi_enabled, this_focused);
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
                this_local_pos.is_some_and(|p| ctx.input(|i| i.content_rect()).contains(p));
            if let Some(path) = generic_drag_path.filter(|_| arrived) {
                let text = format!(
                    "{} {}",
                    icons::SAMPLE,
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                super::super::widgets::draw_drag_ghost(ctx, this_local_pos, text);
            }
            let os_dropped_path = super::super::widgets::OsFileDrop::capture(ctx)
                .dropped
                .into_iter()
                .next();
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
        wrapper_bar_panel(ctx, "instrument_wrapper_bar").show_inside(ui, |ui| {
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
                if gui_supported {
                    ui.add_space(WRAPPER_BAR_GAP);
                }
                let size_fallback = native_shown
                    && track_handle
                        .with_native_gui_mut(|g| g.scale_fallback_applied())
                        .unwrap_or(false);
                gui_scale_picked = gui_scale_pill(
                    ui,
                    viewport_id,
                    gui_supported,
                    layer,
                    gui_scale_choice,
                    size_fallback,
                )
                .and_then(|pill| pill.picked);
                if let Some(pill) = keyboard_pill(ui, gui_supported, layer, keys_to_plugin, accent)
                {
                    if pill.clicked() {
                        keys_to_plugin_picked = Some(!keys_to_plugin);
                    }
                }
                if latch_pill(ui, layer, latch, accent).clicked() {
                    latch_picked = Some(!latch);
                }
                external_window_button(
                    ctx,
                    ui,
                    &NativeGuiAccess(&**track_handle, Some(&facts.path)),
                    &slot_label,
                );
                editor_retry_pill(ui, Some(&facts.path));
                if let Some(failure) = track_handle.instrument_failure() {
                    ui.add_space(WRAPPER_BAR_GAP);
                    if let Some(action) = failed_notice(ui, &slot_label, failure) {
                        missing_action = Some(action);
                    }
                } else if track_handle.instrument_not_responding() {
                    ui.add_space(WRAPPER_BAR_GAP);
                    not_responding_notice(ui, &slot_label);
                }
                {
                    ui.add_space(WRAPPER_BAR_GAP);
                    undo_step = super::super::widgets::undo_redo_request(
                        ui,
                        param_undo.can_undo()
                            || (has_app_lane
                                && window_lanes.can(crate::edit_history::UndoStep::Undo)),
                        param_undo.can_redo()
                            || (has_app_lane
                                && window_lanes.can(crate::edit_history::UndoStep::Redo)),
                        !ctx.egui_wants_keyboard_input(),
                    );
                }
            });
        });
        if let Some(step) = undo_step {
            app_step = crate::edit_history::take_window_step(
                step,
                has_app_lane.then_some(&mut *window_lanes),
                param_undo,
                controls,
                &preset_host,
            );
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
        // Same nested theme scope as the effect editor, this
        // instrument's own accent (its owning track's color).
        egui::CentralPanel::default().show_inside(ui, |ui| {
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
                            INSTRUMENT_SHOWS_LATCH,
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
                                        track_name: groovebox_track_name,
                                    },
                                    Some(&mut |ui: &mut egui::Ui| {
                                        generic_claim_action = draw_claim_picker(
                                            ui,
                                            track_id,
                                            &track.midi_claims,
                                            frame.claim_devices,
                                            layer,
                                        );
                                    }),
                                )
                            },
                        );
                    }
                    InstrumentSlot::Empty => {
                        ui.weak("No instrument loaded.");
                    }
                    InstrumentSlot::Missing { plugin, .. } => {
                        let install =
                            super::super::plugin_facts::catalogue_id_of(catalog, &plugin.source)
                                .is_some();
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
        absorb_edits(ctx, param_undo, edits, controls);
        if has_app_lane && param_undo.pushed() > pushed_before {
            window_lanes.record(crate::edit_history::UndoLane::Params);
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
        if !ctx.egui_wants_keyboard_input()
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
    outcome.sampler_strip_key = sampler_out.held_strip_key.or(head_actions.held_key);
    outcome.claim_action = generic_claim_action;
    if let Some(status) = sampler_out.status.take() {
        outcome.status = Some(status);
    }
    outcome.gui_scale_picked = gui_scale_picked;
    outcome.keys_to_plugin_picked = keys_to_plugin_picked;
    outcome.latch_picked = latch_picked;
    outcome.head_actions = head_actions;
    outcome.missing_action = missing_action;
    outcome.groovebox = groovebox_out;
    outcome.app_step = app_step;
    outcome.slice_actions = std::mem::take(&mut sampler_out.slice_actions);
    outcome.slice_clip = sampler_out.slice_clip.take();
    outcome
}

impl SlimphonicApp {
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
        let keyboard_as_midi_enabled = self.computer_keys.keyboard_as_midi_enabled;
        let keyboard_layout = self.keyboard_layout();
        // `inner_rect`, not `outer_rect`, for the drag-position math below:
        // `outer_rect` includes the window manager's decorations (egui's
        // doc on `ViewportInfo::outer_rect`), while `hover_pos()` and every
        // widget rect are relative to the content area. Mixing them puts a
        // drop off by about a title bar's height.
        // Read once, before the loop borrows `self.tracks`: a Drum Kit pad reads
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
        let mut latch_pick = None;
        let mut claim_actions = Vec::new();
        // The Generic head's picks, applied after the loop.
        let mut reload_tracks = Vec::new();
        let mut missing_actions: Vec<(MissingTarget, MissingAction)> = Vec::new();
        let mut sleep_picks = Vec::new();
        let mut one_core_picks = Vec::new();
        let mut sandbox_picks = Vec::new();
        let mut groovebox_outputs = Vec::new();
        let mut app_steps = Vec::new();
        let mut slice_actions = Vec::new();
        let mut slice_clips = Vec::new();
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
            dragging_wav_path,
            root_drag_released,
            root_global_cursor_pos,
            heartbeat: self.audio.as_ref().map(|a| a.heartbeat_counter()),
            plugins: &self.available_plugins,
            catalog: &self.web_catalog.catalog,
            catalog_revision: self.web_catalog.revision(),
            prefs: &self.web_catalog.prefs,
            keyboard: self.midi.keyboard(),
            latch: self.play_helpers.latch(),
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
                &mut track.view.sampler_strip_key_held,
                &track.track,
                outcome.sampler_strip_key,
            );
            undo_events.extend(outcome.undo_events);
            space_toggled |= outcome.space_toggled;
            self.computer_keys.keyboard_feed.absorb(outcome.keys);
            any_drumkit_drag_resolved |= outcome.drumkit_drag_resolved;
            if let Some(path) = outcome.generic_drop {
                generic_sample_drops.push((track_index, path));
            }
            if let Some(status) = outcome.status {
                self.status.info(status);
            }
            if let Some(pick) = outcome.gui_scale_picked {
                let key = track.slot.handle().and_then(|h| h.source.key());
                scale_picks.push((key, pick));
            }
            claim_actions.extend(outcome.claim_action);
            if let Some(on) = outcome.keys_to_plugin_picked {
                keys_picks.push((track.slot.handle().and_then(|h| h.source.key()), on));
            }
            latch_pick = outcome.latch_picked.or(latch_pick);
            if outcome.head_actions.reload {
                reload_tracks.push(track.id);
            }
            if let Some(action) = outcome.missing_action {
                missing_actions.push((MissingTarget::Instrument(track.id), action));
            }
            if let Some(out) = outcome.groovebox {
                groovebox_outputs.push((track.id, out));
            }
            if let Some(step) = outcome.app_step {
                app_steps.push((track.id, step));
            }
            slice_actions.extend(outcome.slice_actions.into_iter().map(|a| (track.id, a)));
            slice_clips.extend(outcome.slice_clip.map(|c| (track.id, c)));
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
            if let Some(on) = outcome.head_actions.crash_protection {
                if let Some(h) = track.slot.handle() {
                    let target = MissingTarget::Instrument(track.id);
                    sandbox_picks.push((h.source.key(), on, target, h.display_name.clone()));
                }
            }
        }
        for (key, on, readouts) in sleep_picks {
            self.apply_may_sleep_pick(key, on, &readouts);
        }
        for (key, on) in one_core_picks {
            self.apply_keep_on_one_core_pick(key, on);
        }
        for (key, on, target, name) in sandbox_picks {
            self.apply_crash_protection_pick(key, on, target, &name);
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
        for (id, step) in app_steps {
            self.step_window_app_undo(id, step);
        }
        for (id, action) in slice_actions {
            self.apply_slice_action(id, action);
        }
        for (id, source) in slice_clips {
            self.slices_to_midi_clip(id, &source);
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
        if let Some(on) = latch_pick {
            self.apply_play_helpers_action(PlayHelpersAction::Latch(on));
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
