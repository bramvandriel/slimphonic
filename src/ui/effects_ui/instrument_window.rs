//! The instrument editor windows: `draw_instrument_windows` and the per-window drawing of one instrument's wrapper.

use super::*;
use crate::app_state::Severity;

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
    /// The song is playing (a Groovebox step click then sounds nothing).
    transport_playing: bool,
    /// The running Groovebox Play: its track, where it is in the pattern, its slot.
    groovebox_play: Option<(u64, f32, usize)>,
    /// The windows the user pinned open.
    pins: &'a crate::app_state::EditorPins,
    /// The notes and chords a Sampler's display names.
    analyses: &'a crate::sample_analysis::SampleAnalyses,
}

/// One thing an instrument editor window decided, applied by the app after the window loop
/// (it needs `&mut self` beyond the track), in the order the windows reported them.
enum InstrumentWindowAction {
    /// A preset bar's, the Sampler's or a kit window's message for the status bar.
    Status(crate::app_state::Severity, String),
    /// The wrapper bar's picks, keys and file drops (`apply_wrapper_bar`).
    Bar(WrapperBarOutcome),
    /// Space in a Groovebox window: Groovebox Play.
    GrooveboxPlay,
    /// The window's undo or redo of an app step: a Groovebox's pattern edit or a Sampler's
    /// slice table edit.
    AppStep(crate::edit_history::UndoStep),
    /// One of the Sampler's slice table edits.
    Slice(super::super::sampler_ui::SliceAction),
    /// The Sampler's "Create MIDI clip".
    SliceClip(crate::app_midi::SliceClipSource),
    /// The Sampler's "Send to Drum Kit".
    SendToKit(crate::app_slice_kit::KitSend),
    /// The Groovebox panel's edits and row commands.
    Groovebox(super::super::groovebox_ui::GrooveboxOutput),
    /// The window's close button hid it: the app commits a name still typed in it.
    Closed,
    /// A claim checked or unchecked in the "Claim MIDI" list.
    Claim(crate::midi::routing::ClaimAction),
    /// A sample picked through the Sampler's "Browse for Sample".
    SamplerBrowse(PathBuf),
    /// A Drum Kit drag ended over this window: the Browser's own clear never saw it.
    DragResolved,
    /// Files with a SoundFont among them let go on a Drum Kit's window: one SoundFont is a drop
    /// on its track, several make a track each.
    SoundFontOnKit(Vec<PathBuf>),
}

/// What one instrument editor window decided this frame.
#[derive(Default)]
struct WindowOutcome {
    /// `clap.undo` events, applied after every window's actions.
    undo_events: Vec<crate::clap_host::PendingUndoEvent>,
    /// The Sampler piano strip key the mouse holds this frame.
    sampler_strip_key: Option<u8>,
    actions: Vec<InstrumentWindowAction>,
}

/// One status line per frame: the first set wins, the preset bar's (drawn first) over the
/// Sampler's, so a second message never silently replaces the first.
pub(super) fn one_status_line(first: Option<String>, second: Option<String>) -> Option<String> {
    first.or(second)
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
        claim_devices: _,
        sample_rate,
        transport_playing,
        groovebox_play,
        pins,
        analyses,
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
    if !editor_visible_now {
        // LINUX-CHECK: hold A in a docked instrument editor, click its [X], release A: the note ends.
        for note in track.view.wrapper_keyboard_held_notes.release_all() {
            keyboard.note_off(note);
        }
    }
    if !editor_visible_now && track.view.embedded_gui.is_none() {
        if let InstrumentSlot::Plugin(handle) = &track.slot {
            for key in [GROOVEBOX_FIT_KEY, SOUNDFONT_FIT_KEY] {
                forget_fitted_size(ctx, key, Arc::as_ptr(handle) as usize);
            }
        }
        return outcome;
    }
    let placement_key = EditorWindow::Instrument(track.id);
    if super::super::window_placement::wrapper_waits(ctx, viewport_id, editor_visible_now) {
        // An instrument swapped by the dialog keeps its window's spot.
        window_placements.seen.insert(placement_key);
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
    // An instrument's bar has no Mix knob and no source picker.
    let takes_keys = gui_supported || NativeGuiAccess(&*track.track, None).in_childs_window();
    let floor = bar_floor(takes_keys, false, 0);
    // The bundled panel's own size and fact, when the instrument has one.
    let dedicated: Option<PanelWindow> = match (&track.slot, bundled_kind) {
        (InstrumentSlot::Plugin(handle), Some(kind)) => {
            use PanelResize::{Both, Fixed};
            let (content, resize) = match kind {
                // Sized from `measure_panel_size`'s real layout pass.
                BundledInstrumentKind::TriadicSynth => (
                    Some(super::super::triadic_synth_ui::measure_panel_size(
                        handle,
                        &track.track,
                    )),
                    Fixed,
                ),
                BundledInstrumentKind::Sampler => {
                    (Some(super::super::sampler_ui::measure_panel_size()), Both)
                }
                // The Drum Kit's panel, from its layout constants.
                BundledInstrumentKind::DrumKit => {
                    (Some(super::super::drumkit_ui::measure_panel_size()), Fixed)
                }
                BundledInstrumentKind::Groovebox => (
                    track.groovebox.as_ref().map(|pattern| {
                        super::super::groovebox_ui::window_content_size(pattern, meter)
                    }),
                    Fixed,
                ),
                // One size for all four sounds: two knob rows and the key strip.
                BundledInstrumentKind::Piano => {
                    (Some(super::super::piano_ui::measure_panel_size()), Fixed)
                }
                BundledInstrumentKind::Winds => {
                    (Some(super::super::winds_ui::measure_panel_size()), Fixed)
                }
                // A typical file's; the panel then fits the window to its own.
                BundledInstrumentKind::SoundFont => (
                    Some(super::super::soundfont_ui::measure_panel_size()),
                    Fixed,
                ),
                // Measured like TriadicSynth's.
                BundledInstrumentKind::Luthier => {
                    let workshop =
                        super::super::luthier_ui::workshop_on(ctx, Arc::as_ptr(handle) as usize);
                    (
                        Some(super::super::luthier_ui::measure_panel_size(
                            &handle.controls,
                            workshop,
                        )),
                        Both,
                    )
                }
            };
            Some(PanelWindow {
                size: content.map_or(generic_default, |c| wrapper_window_size(c, floor).into()),
                resize,
            })
        }
        _ => None,
    };
    let default_size = if let Some(native_size) = native_size_hint {
        let v = wrapper_size_for_native(native_size, ctx.pixels_per_point());
        [v.x, v.y]
    } else if gui_supported {
        // No size reported: a reasonable guess, corrected by
        // the per-frame sync later.
        [900.0, 650.0 + WRAPPER_BAR_HEIGHT]
    } else {
        dedicated.map_or(generic_default, |d| d.size)
    };
    // A bundled panel's fact holds on every tab; the others follow their GUI.
    let resize = match dedicated {
        Some(dedicated) => dedicated.resize,
        None => {
            let access = NativeGuiAccess(&*track.track, None);
            PanelResize::third_party(
                effective_tab == crate::WrapperTab::Native && gui_supported,
                &access,
            )
        }
    };
    // `with_drag_and_drop(true)`: off by default per viewport, needed
    // for the Drum Kit's pad drag-and-drop.
    let mut builder = resize.apply(
        plugin_wrapper_builder(viewport_id, format!("{} — {}", track.name, slot_label))
            .with_drag_and_drop(true),
        default_size,
        floor,
    );
    // The Sampler never shrinks below its measured size: the waveform takes any room above it.
    if bundled_kind == Some(BundledInstrumentKind::Sampler) {
        if let Some(d) = dedicated {
            builder = builder.with_min_inner_size(d.size);
        }
    }
    if !native_size_unknown_in_cooldown(ctx, gui_supported, native_size_hint, any_gui_destroyed_at)
    {
        builder = builder.with_inner_size(default_size);
    }
    // Placed on opening (and on reappearing after being hidden), or
    // where the user last moved this track's editor; keyed by track,
    // so an instrument swap's new viewport keeps the spot.
    if editor_visible_now {
        builder = window_placements.place(builder, placement_key, viewport_id, default_size.into());
    }

    let sample = (track.slot.handle()).and_then(|h| h.sample_path.lock_ignore_poison().clone());
    let key = keyboard_layout.note_key();
    track.view.sampler_waveform_cache.note_strip = super::super::widgets::NoteStrip {
        names: sample.map_or(Vec::new(), |path| analyses.names(&path, 0, key)),
        tone: super::super::tracks::dark(super::super::tracks::track_color(track)),
        fill: egui::Color32::TRANSPARENT,
    };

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
    let mut generic_claim_action = None;
    let slot = &track.slot;
    let facts = slot
        .handle()
        .map(|h| plugin_facts_memo(ctx, catalog_revision, &h.source, plugins, catalog))
        .unwrap_or_default()
        .with_latency(track.track.instrument_latency(), sample_rate)
        .with_host_calls(track.track.instrument_readouts().host_calls.rates())
        .with_voices(
            track
                .track
                .with_clap_main_thread(|main| main.voice_info())
                .flatten(),
        )
        .with_one_core(slot.handle().and_then(|h| {
            crate::app_tracks::one_core_of(&h.source, crate::app_tracks::KEEP_ON_ONE_CORE, prefs)
        }))
        .with_sandboxed(slot.handle().and_then(|h| {
            crate::app_tracks::sandbox_row_of(&h.source, track.track.instrument_sandboxed())
        }))
        .with_file_loading(slot.handle().is_some_and(|h| {
            crate::app_tracks::file_loading_row_of(
                &h.source,
                track.track.with_native_gui_mut(|g| g.loads_files()) == Some(true),
            )
        }));
    let test_note_held = &mut track.view.test_note_held;
    let sending_to_kit = track.view.kit_send.is_some();
    let sampler_waveform_cache = &mut track.view.sampler_waveform_cache;
    sampler_waveform_cache.set_sending_to_kit(sending_to_kit);
    let wrapper_tab = &mut track.view.wrapper_tab;
    let embedded_gui = &mut track.view.embedded_gui;
    let gui_hidden_since = &mut track.view.gui_hidden_since;
    let wrapper_keyboard_held_notes = &mut track.view.wrapper_keyboard_held_notes;
    // The engine's handle, named apart from the GUI-side `track`.
    let track_handle = &track.track;
    let instrument = track.slot.handle().cloned();
    let preset_host = InstrumentPresetHost::new(track_handle, heartbeat, instrument.as_deref());
    let preset_drops = std::mem::take(&mut track.view.pending_preset_drops);
    let native_offer = track.view.pending_native_offer.take();
    // How a hand-over to the plugin's own window ended: its file and whether it took it.
    let mut handed: Option<(PathBuf, bool)> = None;
    let mut close_requested = false;
    // Only meaningful for the Drum Kit arm below; every other
    // plugin ignores both. `drumkit_drag_path` is `Some` only
    // for a Drum Kit track, so a sample dragged from the Browser
    // pane can never accidentally "land" on some other open
    // editor's window.
    // A SoundFont let go on a Drum Kit's window is a drop on its track.
    let drum_kit_window = bundled_kind == Some(BundledInstrumentKind::DrumKit);
    let on_drum_kit = |path: &&Path| drum_kit_window && crate::file_kind::is_sound_font(path);
    let drumkit_drag_path = is_drumkit
        .then_some(dragging_wav_path.as_deref())
        .flatten()
        .filter(|path| !on_drum_kit(path));
    let dragged_on_drum_kit = dragging_wav_path.as_deref().filter(on_drum_kit);
    let mut on_drum_kit_drops: Vec<PathBuf> = Vec::new();
    let mut drumkit_drag_resolved = false;
    // The same drag, offered to every *other* open instrument
    // editor generically — see the `if !is_drumkit` block inside
    // the closure below for what "resolved" means here (either
    // an app-internal drop or real OS file drops), and
    // `apply_wrapper_bar`, after the whole loop, for how they're applied.
    // A SoundFont is a kit to a Drum Kit's window, an instrument to the SoundFont Player's
    // panel and nothing to any other.
    let takes_sound_fonts = bundled_kind.is_some_and(BundledInstrumentKind::takes_sound_fonts);
    let generic_drag_path = (!is_drumkit)
        .then_some(dragging_wav_path.as_deref())
        .flatten()
        .filter(|path| takes_sound_fonts || !crate::file_kind::is_sound_font(path));
    // A file picked through the Sampler's "Browse for Sample": loaded
    // as the sample (`sampler_browses`).
    let mut sampler_out = super::super::sampler_ui::SamplerPanelOutput::default();
    let mut bar = WrapperBarOutcome::default();
    let pinned = pins.is_pinned(EditorWindow::Instrument(track.id));
    let mut status = None;
    let mut kit_status = None;
    let mut groovebox_space = false;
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
        // Sends only a change: every viewport command also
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
        bar.keys.feed(ctx, !keys_to_plugin, this_focused);
        if let InstrumentSlot::Plugin(handle) = slot {
            let target = super::super::preset_ui::PresetTarget {
                plugin_id: handle.plugin_id(),
                controls: &handle.controls,
                host: Some(&preset_host),
            };
            for path in &preset_drops {
                super::super::preset_ui::load_dropped_preset(path, &target);
            }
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
        // bundled or third-party alike: what a file landing anywhere
        // on the window is for is decided after the whole loop, below
        // (`plugin_file_drop::drop_use`: a sample only for an
        // instrument that takes one, anything else handed to the
        // plugin), so this block never inspects `slot` to decide
        // whether to offer the visual/drop at all, only whether one
        // actually lands. `arrived` mirrors the same
        // "inside this window's own bounds" check `AppDrag`'s
        // consumers already use for their own ghost visuals,
        // since `this_local_pos` is known well before the cursor
        // has actually reached this window. An OS-level file drop
        // needs no such check: unlike Drum Kit's sixteen pads,
        // there's only one drop target here, so the position-less
        // XDND protocol (see `AppDrag`'s doc comment) is no
        // obstacle at all.
        let arrived = this_local_pos.is_some_and(|p| ctx.input(|i| i.content_rect()).contains(p));
        if drum_kit_window {
            // A SoundFont among the files takes them all: the others would overwrite its pads.
            let dropped = super::super::widgets::OsFileDrop::capture(ctx).dropped;
            if dropped.iter().any(|p| crate::file_kind::is_sound_font(p)) {
                on_drum_kit_drops = super::super::widgets::OsFileDrop::take(ctx, |_| true);
            }
            if let Some(path) = dragged_on_drum_kit.filter(|_| arrived) {
                let text = crate::sample_drag_text(path);
                super::super::widgets::draw_drag_ghost(ctx, this_local_pos, text);
                if root_drag_released {
                    on_drum_kit_drops.push(path.to_path_buf());
                }
            }
        }
        if !is_drumkit {
            if let Some(path) = generic_drag_path.filter(|_| arrived) {
                let text = crate::sample_drag_text(path);
                super::super::widgets::draw_drag_ghost(ctx, this_local_pos, text);
            }
            let os_dropped = super::super::widgets::OsFileDrop::capture(ctx).dropped;
            if !os_dropped.is_empty() {
                bar.dropped_files = os_dropped;
            } else if arrived && root_drag_released {
                if let Some(path) = generic_drag_path {
                    bar.dropped_files = vec![path.to_path_buf()];
                }
            }
        }
        let dropped_sound_font = bar
            .dropped_files
            .iter()
            .position(|path| takes_sound_fonts && crate::file_kind::is_sound_font(path))
            .map(|at| bar.dropped_files.remove(at));
        if let (Some(path), InstrumentSlot::Plugin(handle)) = (dropped_sound_font, slot) {
            super::super::soundfont_ui::load_dropped(ui, handle, track_handle, &preset_host, &path);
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
                bar.gui_scale_picked = gui_scale_pill(
                    ui,
                    viewport_id,
                    gui_supported,
                    layer,
                    gui_scale_choice,
                    size_fallback,
                )
                .and_then(|pill| pill.picked);
                if let Some(pill) = keyboard_pill(ui, takes_keys, layer, keys_to_plugin, accent) {
                    if pill.clicked() {
                        bar.keys_to_plugin_picked = Some(!keys_to_plugin);
                    }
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
                        bar.missing_action = Some(action);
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
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    bar.pin = pin_toggle(ui, layer, pinned);
                });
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
        let any_gui_destroyed_at = if bar.gui_scale_picked.is_some() {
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
                        let gave_up = draw_native_gui_or_fallback(
                            ctx,
                            ui,
                            native_shown,
                            &access,
                            gui_scale,
                            embedded_gui,
                            gui_hidden_since,
                            any_gui_destroyed_at,
                            true, // route_drops
                            viewport_id,
                            &slot_label,
                            |ui| {
                                if let Some(d) = dedicated {
                                    let inner = ctx.input(|i| i.viewport().inner_rect);
                                    sampler_waveform_cache
                                        .set_extra_room(inner.map(|r| r.size()), d.size);
                                }
                                bar.head_actions = draw_instrument_panel(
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
                                        track_id,
                                        bar_floor: floor,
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
                        bar.dropped_files.extend(take_relayed_drops(embedded_gui));
                        if gave_up {
                            *wrapper_tab = Some(crate::WrapperTab::Generic);
                            bar.could_not_show = Some(slot_label.clone());
                            ctx.request_repaint();
                        }
                    }
                    InstrumentSlot::Empty => {
                        ui.weak("No instrument loaded.");
                    }
                    InstrumentSlot::Missing { plugin, .. } => {
                        let install =
                            super::super::plugin_facts::installable_id_of(catalog, &plugin.source)
                                .is_some();
                        bar.missing_action = missing_panel(ui, plugin, install);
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
        status = preset_host.status.take();
        // A Drum Kit or Groovebox window's own load outcome, left by its panel or a busy job.
        kit_status = track
            .slot
            .handle()
            .and_then(|h| super::super::drumkit_ui::kit_window(h).take_status(ctx));
        if ctx.input(|i| i.viewport().close_requested()) {
            crate::embedded_gui::gui_debug!("{placement_key:?}: close requested by its window");
            close_requested = true;
        }
        // Its own OS window. Ctrl+Space always reaches the main
        // transport, whatever has keyboard focus here.
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Space)) {
            bar.space_toggled = true;
        }
        // Plain Space toggles the main transport, as everywhere; in a Groovebox window it
        // plays the pattern (Groovebox Play).
        if !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Space) && !i.modifiers.ctrl)
        {
            if is_groovebox {
                groovebox_space = true;
            } else {
                bar.space_toggled = true;
            }
        }
        if let Some(gui) = embedded_gui.as_mut() {
            if let Some(path) = native_offer.clone() {
                if !gui.offer_path(path.clone()) {
                    handed = Some((path, false));
                }
            }
            if handed.is_none() {
                handed = gui.take_offer_result();
            }
        }
        // Computer-keyboard-as-MIDI wrapper passthrough. An egui wrapper's
        // own key events feed the app's one driver (the `feed` above); the
        // grab below exists only while the plugin's native GUI shows.
        let mut playing_keys = false;
        let routed = route_editor_keys(&**track_handle, embedded_gui.as_mut(), |gui_focused| {
            // Has this app's own OS focus genuinely left to another
            // application (not just moved to a different one of our own
            // windows)? Without it, a note held while the user switches to
            // another application never gets its key-up (it no longer
            // reaches the grab) and rings on.
            let own_app_focused = main_window_focused || ctx.input(|i| i.focused) || gui_focused;
            // Only while the computer keyboard reaches this track (the
            // pool or a claim); the router sends the notes there.
            let reached = keyboard
                .targets()
                .iter()
                .any(|h| Arc::ptr_eq(h, track_handle));
            playing_keys = own_app_focused && reached;
            crate::embedded_gui::KeyGrab::for_wrapper(keys_to_plugin, playing_keys)
        });
        match routed {
            Some(routed) => {
                bar.space_toggled |= routed.transport;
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
    crate::embedded_gui::remember_wrapper_window(viewport_id);

    crate::app_tracks::EditorEscape::report_if_pressed(ctx);
    // The window's [X] on a pinned window only unpins; the next one closes it.
    if close_requested && pinned {
        bar.pin = Some(false);
        close_requested = false;
    }
    if close_requested {
        // The window's [X]: a hide, see `Track::hide_editor`.
        track.hide_editor(ctx.input(|i| i.time));
        // Windows would else activate whatever is next, another program's window too.
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }
    outcome.sampler_strip_key = sampler_out.held_strip_key.or(bar.head_actions.held_key);
    let status = one_status_line(status, sampler_out.status.take());
    let actions = &mut outcome.actions;
    actions.extend(status.map(|text| InstrumentWindowAction::Status(Severity::Info, text)));
    actions.extend(handed.map(|(path, accepted)| {
        let name = track.slot.handle().map_or(&track.name, |h| &h.display_name);
        let load = if accepted {
            crate::plugin_gui::FileLoad::Loaded
        } else {
            crate::plugin_gui::FileLoad::Unsupported
        };
        let (severity, text) = crate::plugin_file_drop::offer_line(name, &path, &load);
        InstrumentWindowAction::Status(severity, text)
    }));
    actions
        .extend(kit_status.map(|(severity, text)| InstrumentWindowAction::Status(severity, text)));
    actions.push(InstrumentWindowAction::Bar(bar));
    actions.extend(groovebox_space.then_some(InstrumentWindowAction::GrooveboxPlay));
    actions.extend(app_step.map(InstrumentWindowAction::AppStep));
    actions.extend(
        sampler_out
            .slice_actions
            .into_iter()
            .map(InstrumentWindowAction::Slice),
    );
    actions.extend(
        sampler_out
            .slice_clip
            .map(InstrumentWindowAction::SliceClip),
    );
    actions.extend(
        sampler_out
            .send_to_kit
            .map(InstrumentWindowAction::SendToKit),
    );
    actions.extend(groovebox_out.map(InstrumentWindowAction::Groovebox));
    actions.extend(close_requested.then_some(InstrumentWindowAction::Closed));
    actions.extend(generic_claim_action.map(InstrumentWindowAction::Claim));
    actions.extend(
        sampler_out
            .browse
            .map(InstrumentWindowAction::SamplerBrowse),
    );
    let resolved = drumkit_drag_resolved || !on_drum_kit_drops.is_empty();
    actions.extend(resolved.then_some(InstrumentWindowAction::DragResolved));
    let dropped = (!on_drum_kit_drops.is_empty()).then_some(on_drum_kit_drops);
    actions.extend(dropped.map(InstrumentWindowAction::SoundFontOnKit));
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
        let tempo_bpm = self.played_bpm();
        let meter = self.time_sig();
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
            Some(DragPayload::Wav(path) | DragPayload::SoundFont(path)) => Some(path.clone()),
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
        // Everything the windows decided, applied after the loop in the order reported.
        let mut actions: Vec<(u64, InstrumentWindowAction)> = Vec::new();
        // `clap.undo`: drained per track, applied after the loop.
        let mut undo_events = Vec::new();
        let claim_devices = claim_devices(self.midi.devices());
        let frame = InstrumentWindowFrame {
            sample_rate: self.audio.as_ref().map(|a| a.sample_rate).unwrap_or(48_000),
            claim_devices: &claim_devices,
            any_gui_destroyed_at,
            tempo_bpm,
            meter,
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
            transport_playing: self.playing,
            pins: &self.editor_pins,
            analyses: &self.sample_files.analyses,
            groovebox_play: self.groovebox_play.as_ref().and_then(|p| {
                let (position, slot) = self.groovebox_play_state(p.track_id)?;
                Some((p.track_id, position, slot))
            }),
        };
        let window_placements = &mut self.window_placements;
        let frame_trace = &mut self.perf.frame_trace;
        for track in self.tracks.iter_mut() {
            let drawn = std::time::Instant::now();
            let outcome = draw_instrument_window(ctx, track, &frame, window_placements);
            frame_trace.note_window(drawn.elapsed(), || {
                format!("instrument window of {}", track.name)
            });
            // A closed or hidden window reports no key, which releases a held one.
            crate::app_clip_preview::step_strip_key(
                &mut track.view.sampler_strip_key_held,
                &track.track,
                outcome.sampler_strip_key,
            );
            undo_events.extend(outcome.undo_events);
            actions.extend(outcome.actions.into_iter().map(|a| (track.id, a)));
        }
        for (id, action) in actions {
            match action {
                InstrumentWindowAction::Status(severity, text) => self.status.post(severity, text),
                InstrumentWindowAction::Bar(bar) => {
                    space_toggled |=
                        self.apply_wrapper_bar(ctx, &WindowTarget::Instrument(id), bar);
                }
                InstrumentWindowAction::GrooveboxPlay => self.toggle_groovebox_play(id),
                InstrumentWindowAction::AppStep(step) => self.step_window_app_undo(id, step),
                InstrumentWindowAction::Slice(action) => self.apply_slice_action(id, action),
                InstrumentWindowAction::SliceClip(source) => self.slices_to_midi_clip(id, &source),
                InstrumentWindowAction::SendToKit(send) => self.send_slices_to_drum_kit(id, send),
                InstrumentWindowAction::Groovebox(out) => self.apply_groovebox_output(id, out),
                InstrumentWindowAction::Closed => {
                    self.commit_typed_name(EditorWindow::Instrument(id))
                }
                InstrumentWindowAction::Claim(action) => self.apply_claim_action(action),
                InstrumentWindowAction::SamplerBrowse(path) => {
                    self.run_busy(move |app, _| {
                        if let Some(idx) = app.tracks.iter().position(|t| t.id == id) {
                            app.load_wav_as_sampler(idx, &path);
                        }
                    });
                }
                // The drag ended over this window (or was cancelled there); the Browser
                // pane's own release-driven clear (`SlimphonicApp::update`) never saw it,
                // since it happened in a different OS window.
                InstrumentWindowAction::DragResolved => self.dragging = None,
                InstrumentWindowAction::SoundFontOnKit(files) => {
                    let (fonts, rest): (Vec<PathBuf>, Vec<PathBuf>) = files
                        .into_iter()
                        .partition(|p| crate::file_kind::is_sound_font(p));
                    let rest: Vec<String> = rest
                        .iter()
                        .map(|p| crate::plugin_file_drop::file_name(p))
                        .collect();
                    self.run_busy(move |app, _| {
                        app.status.clear();
                        let onto = (fonts.len() == 1).then_some(id);
                        for font in &fonts {
                            app.drop_sound_font(font, onto);
                        }
                        if rest.is_empty() {
                            return;
                        }
                        // Behind what the SoundFonts themselves had to say.
                        let ignored = format!("Ignored beside the SoundFont: {}.", rest.join(", "));
                        if app.status.text().is_some() {
                            app.status.amend(|said| format!("{said} {ignored}"));
                        } else {
                            app.status.warn(ignored);
                        }
                    });
                }
            }
        }
        if space_toggled {
            self.toggle_playback_by_space();
        }
        apply_undo_events(self, undo_events);
    }
}
