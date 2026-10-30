# GUI (`src/ui/`)

Loaded when a file under `src/ui/` is read. The region names below are the
agreed ones (also listed in the root `CLAUDE.md`). The second half holds
the egui lessons from `StyleGuideAndTips.md`, under their old numbers:
read them before building or fixing a panel.

## Map

Paths are relative to `src/`.

### Regions and panels

| File | Owns |
|---|---|
| `ui/audio_input_ui.rs` | The Recording track's input dialog: source and channel picking, arm mode. |
| `ui/audio_load.rs` | Engine busy/calm state from the CPU light's load, published per frame so scopes can ease off. |
| `ui/button_audit.rs` | Test-only: a source grep keeping the DAW chrome on the one pill primitive; a stock egui button is allowed only as a menu entry or in a plugin panel. |
| `ui/automation_targets_ui.rs` | The Automation track's targets dialog: an Element > Plugin > Parameter tree and the current targets. |
| `ui/automation_ui.rs` | The automation clip editor window: ruler, fixed 0..100% grid, point and line editing. |
| `ui/controls_ui.rs` | The Controls dialog (Top menu, beside Audio): the preset row and the five control-scheme choices, every pick through `controls.rs`'s setters, installed and saved at once; `capitalized` for `describe` phrases in sentences. |
| `ui/compressor_ui.rs` | Slim Compressor's dedicated editor panel: graph as wide as the Compress pane, with a live level dot and the "auto +x.x dB" makeup (`DynamicsGraph::show_level_dot`/`show_makeup`, off for Gate and Limiter); a slower overlay drawing input (one filled area, `filled_area_mesh`) and output (a line) as peak level per column, the input aligned through the latency, and the gain in the accent, all on one 0..-48 dB axis, each a 3-point-smoothed polyline; columns are binned on the tap's absolute frame stamps (`amplitude_columns`), so a column's level never changes as it scrolls, only its x (`WaveformOverlay::amplitude`; Gate, Limiter and Saturation keep waveforms); panes Compress, Envelope, Sidechain (inactive without a source, `titled_pane_in_state`; Ignore Bass is the standard `toggle_pill`), Output. |
| `ui/delay_ui.rs` | The Delay's dedicated editor panel (Time, Feedback, Filter, Character, Output); the Time knob is `widgets::rate_control` through two `EffectControl`s, the Free/Sync pills sized to their labels. |
| `ui/drumkit_ui.rs` | The Drum Kit's editor panel: a 4x4 pad grid coloured by choke group. |
| `ui/groovebox_ui.rs` | The Slim Groovebox's panel: the kit preset bar, Length, slots A..D, then one Schrittmacher-high row per pad (pad, Vol/Pan/Tune/Choke knobs, the Mode dropdown (one width, from its widest entry); Len/Offs/Vel; the steps; the row menu (a Fill label over 2 / 3 / 4 / 6, nudge, randomize, copy, paste, clear); every step a sixteenth); edits a working copy of `Track::groovebox` and hands it back with its gesture; refits the window per rows and Length, never shorter than six rows (`window_content_size` over `measure_panel_size`, cached per shape, sent only on a change: per instance, not a `OnceLock`). The window's Ctrl+Z undoes its newest edit, a knob (its parameter undo) or a step (app undo), in order (`app_groovebox::UndoLanes`); Space plays the pattern (`app_groovebox_play.rs`); Bake MIDI places the slot as a clip where the pattern sits and moves the playhead to its end; picking Env in the Mode dropdown opens the pad's envelope over its sample; a sample dropped on the row under the last one loads onto the next pad (its row then shows); a step drag shows what it sets beside the pointer (`StepRowResponse::drag_readout`); F1 lists the keys. Dispatched as `BundledInstrumentKind::Groovebox`; its pads take drops as the Drum Kit's do. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/groovebox_ui/tests.rs` | Test-only: the Groovebox panel through real pointer input and app undo. |
| `ui/effects_ui.rs` | The Filters & Effects pane, the effect-chain widget and the instrument/effect plugin wrapper windows. |
| `ui/export_ui.rs` | The Export dialog: Render (range, tail, master/stems and the stem checklist), Format, Quality and Output panes, the progress footer and the done report; `ExportSettings` in `settings.rs`. |
| `ui/file_browser.rs` | The Browser: Samples, Instruments, Effects, Clips tabs, directory state and plugin-discovery helpers. |
| `ui/library_dialog.rs` | The shared libraries dialog (tabs "Add library" and "Manage libraries": folder browser, rename, remove) for the Samples tab and every preset Load dialog; it holds no list, the caller passes rows in and applies the `LibraryEdit`s it gets back. |
| `ui/gate_ui.rs` | The Gate's editor panel: 12 params around the transfer-curve graph and meters. |
| `ui/generator_ui.rs` | The generator clip's editor window: dispatch by kind, `GeneratorPanelCtx`, edits returned. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/icons.rs` | The app's icon glyphs, named once, each checked to draw under the app's fonts. |
| `ui/lfo_macher_ui.rs` | The LFO-macher's editor panel: a row of seven preset thumbnails as wide as the example-run view (fade-in, steady, fade-out; zoom, pan, draggable fade envelopes; a bright middle line and a fainter moved baseline), then the Shape, Rate, Level and Fade panes at one height; returns `LfoEdit`s, sized from its own measured layout. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/limiter_ui.rs` | The Limiter's editor panel, with LUFS metering. |
| `ui/links_ui.rs` | The controller-link UI: the Status bar readout, the Links dialog and Ctrl+L; formats, draws, returns `LinkAction`s. |
| `ui/list_click.rs` | Per-item double-click detection for list rows (`ClickTracker`, `ListClick`) and the scheme's rename click (`rename_click`, `rename_shift_click`). |
| `ui/luthier_ui.rs` | Slim Luthier's dedicated panel: walnut and brass variant of the Triadic Synth vocabulary. |
| `ui/missing_plugin_ui.rs` | A missing plugin's look and dialogs: the ⚠ Missing slot body, the action pills in the wrapper window, the slot menu items, the Locate file picker and the Replace dialog (actions in `app_missing.rs`). |
| `ui/mixer.rs` | The Mixer: one strip per track plus Master, pan/volume knobs, routing endpoints and rope cables. |
| `ui/mod.rs` | The `ui` module root: declares each panel's submodule. |
| `ui/panel_probe.rs` | What bundled panels measure themselves with: synthetic control lists, throwaway effect slots, headless sizing. |
| `ui/parametric_eq_ui.rs` | The Parametric EQ's panel: response graph with a draggable token per band, readout, Output Gain. |
| `ui/plugin_facts.rs` | The wrapper window's facts line (format, version, licence), resolved from scan and catalogue. |
| `ui/preset_ui.rs` | The preset bar (Init/Load/Save) and its dialogs, shared by every instrument panel with presets; its buttons stand on the Drum Kit's pad grid (`BAR_CELL` wide, `BAR_GAP` apart, the arrow pair one cell). |
| `ui/recorder_ui.rs` | The Recorder's editor panel: state controls and a waveform view of the take. |
| `ui/reverb_ui.rs` | The Reverb's editor panel: Space, Character and Output panes. |
| `ui/sampler_ui.rs` | The Sampler's editor panel: Browse for Sample, panes Envelope (switch in the heading), Pitch (one row, Root readout, Detect), Output (Gain) over the waveform view (play and loop markers with `marker_snap`, the dimmed outside, onset ticks, envelope overlay, RMS core), the piano strip, then Sample, Loop and Stretch (switch, Sample Tempo with halve/double, bars, Keep onsets) with the info strip; measured size. |
| `ui/saturation_ui.rs` | The Saturation's panel: Character pills, curve view, custom curve. |
| `ui/schrittmacher_ui.rs` | The Schrittmacher editor panel: preset bar, global controls, eight step rows. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/timeline.rs` | The timeline cluster shared by lanes and piano roll: `TimelineView`, zoom, pan, ruler, playhead. |
| `ui/top_bar.rs` | The Top menu (transport, tempo, signature, grid, buffer, MIDI device list), the Status bar (link readout and Link button) and the Open/Save As folder picker (File > New needs none: it resets to a blank, unsaved project, asking first about unsaved work). |
| `tempo_estimate.rs` | A sample's likely bar count and tempo from its length, the song tempo and the meter. |
| `ui/tracks.rs` | The Tracks pane: track list, ruler, shared timeline, placed-clip drag and resize. |
| `ui/transient_shaper_ui.rs` | Slim Transient Shaper's panel: scrolling scope, then Detect, Shape and Out panes. |
| `ui/triadic_synth_ui.rs` | TriadicSynth's editor panel: an oscillator row per voice with display blocks and knobs. A double-click on Cutoff alternates 20 kHz and C4 (261.63 Hz). |
| `ui/web_inspector.rs` | The Web catalogue inspector: one entry's details in its own OS window. |
| `ui/web_tab.rs` | The Browser's Web tab: catalogue rows with install state, acting only through `WebCatalog` mutators. |
| `ui/window_placement.rs` | Where an editor window opens: the one placement rule (`window_top_left`, `clamp_on_screen`). |
| `ui/wummsgeber_ui.rs` | The Wummsgeber's panel: preset thumbnails strip and the editable cycle view. |
| `ui/wrapper_overlay.rs` | The plugin wrapper bar's pickers, plugin menu and hover texts in an always-on-top OS window of their own while a native GUI is docked (`BarLayer`), egui's popup and tooltip otherwise. |
| `fonts.rs` | The app's fonts (DejaVu Sans Condensed, Mono) and text-style sizes; the headless measuring context. |
| `name_color.rs` | A stable colour derived from a name (`color_for_name`), and the swatch grid. |
| `piano_roll.rs` | The piano roll editor windows: toolbar, note grid, lower lane (Velocity, Release velocity, Pan, Tuning, Pressure per note, or one clip-automation lane), loop ruler, shortcuts help. |
| `theme.rs` | The colour palette from `config/palette.json` and the two `egui::Visuals` (DAW, plugin). |
| `track_layout.rs` | Track heights and the once-per-frame layout pass that places every row. |

### Widgets

| File | Owns |
|---|---|
| `ui/widgets/buttons.rs` | `pill_core` and its `PillStyle`s (DAW, PANEL, and TRACK for the Tracks rows' name pill) with the corner-square hover; the DAW helpers `pill`, `pill_sized`, `pill_button(_enabled)`, `pill_toggle`, `daw_toggle_button`; `flat_field`; the drag ghost, undo/redo buttons. Lesson 25. |
| `ui/widgets/control_widgets.rs` | Widgets bound to one plugin param: choice pills, on/off pills, note selector, drag value. |
| `ui/widgets/dynamics.rs` | The transfer-curve graph, gain-reduction meter and waveform overlay of Gate, Compressor, Limiter. |
| `ui/widgets/envelope_edit.rs` | The fade envelope as a polyline, the one under the pointer and the vertical tension drag; shared by the LFO-macher editor and the Tracks lane's clip fades. |
| `ui/widgets/inline_rename.rs` | `InlineRename`: the one in-place rename field every renamable thing uses. |
| `ui/widgets/knob.rs` | The hand-drawn knob: drag, scroll, double-click resets, right-click value box, Shift+right-click menu (type a value, reset, link to the last moved hardware knob; the box alone beside a docked GUI); `KnobSize`, `KnobFormat`, AHDSR cluster. |
| `ui/widgets/look.rs` | The richer plugin-panel look (`Look::Rich`/`Flat`): gradient pills, pad shadow and bevel, knob arc glow, the active tab's underline; Flat in tests so geometry assertions see the plain shapes. |
| `ui/widgets/mini_curve.rs` | A plugin's mini curve display as a strip across an effect slot. |
| `ui/widgets/mod.rs` | The widgets module root: re-exports the cross-panel widgets. |
| `ui/widgets/note_selector.rs` | A MIDI note picker of two boxes, pitch class and octave. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/widgets/panes.rs` | Panes (`titled_pane_with_switch`: a power switch in the heading), pane headings, the plugin-panel pills (`button_pill`, `pill_button_look(_font)`, `pill_button_lit(_font)`, on `PillStyle::PANEL`), label-knob rows, the neutral checkbox. |
| `ui/widgets/rate_control.rs` | The synced-or-free rate knob (a division from a table, or a free value) as a value-in, value-out widget: the Delay's Time knob and the LFO-macher's Rate. |
| `ui/widgets/param_curve.rs` | A free-drawn curve stored as plugin params (point count plus time/value/tension per slot). |
| `ui/widgets/piano_keys.rs` | Piano key helpers shared by the piano roll's key column and the Sampler's piano strip: black keys, key colours, the strip (primary press plays and a drag glides, right-click sets the root). |
| `ui/widgets/pill_scrollbar.rs` | A scrollbar bound to one plugin param: a pill in a dark gutter, stepped or continuous. |
| `ui/widgets/popups.rs` | Picker and dialog popups, the computer-keyboard root/scale picker, and `dropdown`, the one flat `egui::ComboBox` (a test keeps `ComboBox::` out of every other file); owns `every_dropdown_is_flat` and `every_text_field_goes_through_flat_field`. |
| `ui/widgets/select_box.rs` | `SelectBox`: the rubber-band selection box (press, drag past 8 px, release as a click or a rect, paint), shared by the Tracks pane and the piano roll. |
| `ui/widgets/shortcuts.rs` | The F1 shortcuts window the main window and the piano roll share (`shortcuts_window`): grouped rows, brace tokens read the control scheme. |
| `ui/widgets/int_knob.rs` | `IntKnob`: a knob over a whole number that is not a parameter (a step row's length, velocity, offset), keeping its unrounded position while dragged and reporting a gesture edge. |
| `ui/widgets/step_row.rs` | A step-sequencer row of level cells (colour by level alone, readouts in the velocity the row plays, `steps::played_velocity`): click cycles off/normal/accent, right-click clears, drag sets the level; with `StepLanes`, a fixed Shift + drag sets a step's pitch (up/down) or pan (left/right), Shift + click resets both, drawn as a faint cross with a bright dot; groups of any size; `audition` reports what to sound; `step_tools_menu` is the shared row menu. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/widgets/tabs.rs` | The notebook tab strip: tabs open at the bottom on one baseline. |
| `ui/widgets/waveform.rs` | The waveform view (peaks, markers, regions, tempo grid) shared by Sampler and Recorder, plus the envelope overlay. |
| `ui/widgets/widget_state.rs` | `WidgetState` (active, inactive): the inactive look every standard widget shares with a bypassed effect slot (`inactive_look`, `widget_state_scope`). |
| `ui/widgets/xy_scope.rs` | A small oscilloscope screen: XY phosphor trace from a ring (`PhosphorRing`) and a line trace. |

### Submodules and tests

| File | Owns |
|---|---|
| `piano_roll/edit_ops.rs` | The piano roll's pure note operations (quantize, glue, legato, chop, paste, duplicate, shift, resize). |
| `ui/effect_drop_tests.rs` | Test-only: where an effect dropped on the Filters & Effects pane lands, rule and real pane. |
| `ui/file_browser/instrument_grouping_tests.rs` | Test-only: the Instruments tab's category grouping through the real Browser and catalogue. |
| `ui/luthier_ui/canvas.rs` | The Luthier top view's canvas: cabinet, holes, bridge, strings, rattles and mics drawn from the plugin's params. |
| `ui/luthier_ui/ruler.rs` | The Luthier string ruler under the canvas: the selected string as a strip with centimetre ticks. |
| `ui/luthier_ui/top_view.rs` | The Luthier top view's gestures: palette row, canvas clicks, drags, scrolls, context menu, info line. |
| `ui/native_gui_live_tests.rs` | Test-only, live (ignored; needs a display and the real Vital): a native plugin GUI docks and stays mapped in its wrapper. |
| `ui/parametric_eq_ui/analyzer_tests.rs` | Test-only: the EQ analyzer draws continuously across the FFT crossover and band-width seams. |
| `ui/lfo_macher_ui/tests.rs` | Test-only: the LFO panel through real pointer input, the history and the window size. |
| `ui/schrittmacher_ui/tests.rs` | Test-only: the Schrittmacher panel through real pointer input and undo. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/tracks/actions.rs` | The Tracks pane's deferred actions (`TracksPaneActions`) applied after the row loop. |
| `ui/tracks/stretch_grips.rs` | A sample clip's stretch grips in the lower corners: geometry and the drag-to-ratio function (`ClipStretch`), the readout text; hit-tested by `fade_handles.rs`, wired by `row.rs`. |
| `ui/tracks/fade_handles.rs` | A sample clip's fade triangles, tension circles and gain semicircle in the lane: geometry, hit-testing and gesture-to-data functions, wired by `row.rs`, painted by `draw_lane`. |
| `ui/tracks/indent.rs` | The track hierarchy's indentation bars: one per level in the header gutter. |
| `ui/tracks/reorder.rs` | The track reorder drag's target: slot under the pointer, insertion line or drop-into mark. |
| `ui/tracks/row.rs` | One Tracks-pane row: background, header, lane, whole-row drop and reorder checks (`RowCtx`, `will_record`), the shared take box. |
| `ui/tracks/ruler_tests.rs` | Test-only: the Tracks ruler's loop-range gestures through the real pane, one undo step each. |
| `ui/triadic_synth_ui/display_tests.rs` | Test-only: the oscillator display blocks' geometry, scrollbar edits and scope ring. |
| `ui/triadic_synth_ui/scope.rs` | What an oscillator display shows: a static waveform cycle, noise, or a live chaos phosphor trace. |
| `ui/window_level_live_tests.rs` | Test-only, live (ignored; needs an X server and window manager): editor window level above or below the main window. |

## Fonts

- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt). The face is DejaVu Sans
  Condensed (`assets/fonts/`, tracked, with its licence; DejaVu Sans Mono
  for monospace), set up by `fonts::font_definitions()` with egui's emoji
  fonts as fallbacks. Tight on purpose: `fonts::text_breathing_room` (two
  measured spaces) is added on top of tabs', pills' and buttons' own
  padding. Anything that measures text headlessly (panel probes, width
  tests) uses `fonts::context()`, a context with these fonts at the
  window's scale, never `Context::default()`.

## UI layout

Five-region `eframe` layout. These are the agreed names for each
region — use them consistently in code comments, commit messages, and
conversation, not ad hoc descriptions like "the left panel":

- **Top menu** (`TopBottomPanel::top`, id `"top_bar"`, `ui/top_bar.rs`)
  — full width. Global transport (Play/Pause, Stop, Record), tempo, time
  signature, project name, the **Audio** settings popup (the CPU popup's
  Threads rows read "using k of N cores" and "n of M workers real-time", M being
  the workers the mixer can use, in the warning colour while RealtimeKit refused
  some (`workers_text`), and end in an "Increase DAW priority" pill while fewer workers are
  real-time than the mixer could use, after a Stop retried; it runs `pkexec`
  once, `app_rt_raise.rs`) (Sample
  Rate / Buffer — moved off the bar itself and into one button's popup
  so they don't crowd it; the master clip's own oversampling factor,
  a third control that used to live here too, is no longer user-
  facing — `audio::default_oversampling_factor` alone decides it now,
  keyed off the project's sample rate), and the **Controls** dialog
  (`ui/controls_ui.rs`: the control scheme's preset row and five choices,
  `plans/20261019.ControlSchemes.md`; its pills are tight, the preset row's
  first preset is called "Default", and all three Alt pills are greyed with one
  hover until "Alt with the mouse works on this desktop" is ticked). The CPU light is a button whose
  dropdown is titled "CPU Load" with the engine's whole load at its right
  (`cpu_total_average`, the same one-second mean), then lists each plugin's load as its mean over the last second
  (`cpu_popup_rows`, `metering::WindowedAverage` on the per-frame peaks the
  plugins already publish; the window grows from nothing on open and is
  forgotten on close; a plugin the host let sleep reads "sleeping",
  `PluginReadouts::is_asleep`), then four dropout readings a user can act on (gaps
  in the sound, blocks rendered too late, other lost audio, lost MIDI events:
  `dropout_summary`, each a sum of counters) with every counter under a collapsed
  "Details". Play/Pause pauses
  in place and plays on from there; Space plays, and while playing (or
  counting in) is the Stop button (`toggle_playback_by_space`); Stop, always enabled, returns the
  playhead to the start position (a second Stop, to the song start) and
  silences everything (`stop_all`: the clip preview, a MIDI device's held
  notes, and `AudioEngine::panic`, which at the next block resets every
  instrument with CC 120/123 on all 16 channels and resets every effect,
  Master's too; LADSPA has no reset). The MIDI button (the Top menu's dialog-button width, `top_menu_button_width`, shared with Audio, Controls and Links) opens the device list: every device
  with its enable switch, presence, connect error and a Reassign for an absent one (rows "to <device>").
- **Status bar** (`TopBottomPanel::top`, id `"feedback_row"`) — full
  width, 22px, directly below the Top menu. Transient feedback only:
  load/connect errors, live drag-and-drop status, and the controller-link
  readout ("param (track · plugin) ← device CC n", greyed while half of the
  pair is missing) with the Link button, left of the note monitor
  (`ui/links_ui.rs`; the Link button always opens the Links dialog, Ctrl+L
  links the pending pair at once). Not a right-click
  menu — that's a separate, unrelated concept (context menus on tracks/
  clips).
- **Browser** (`SidePanel::left`, id `"file_browser"`, `ui/
  file_browser.rs`) — fixed width, always visible. A "Browser" heading
  (no separator) over five tabs on `widgets::tab_strip` (touching, one
  shared border between neighbours; the top of the strip level with the
  Tracks pane's separator line): Samples, Instruments (its "Discovered" grouped by
  `PluginCategory`, "Native" flat), Effects (grouped by CLAP category; a filter flattens
  both), Clips (every droppable library
  clip, grouped `MIDI` (a configured Schrittmacher lists here with the ▦ glyph),
  `Generators` (the two templates, "Schrittmacher (for MIDI)" and
  "LFO-macher (for automation)"; the LFO one drags onto an Automation lane)
  and `Automation` (a configured LFO-macher lists here with the ▦ glyph);
  its `.mid` file rows import on a click, and drag onto an
  Instrument or Group lane to import and place, `DragPayload::MidiFile`) and Web (`ui/web_tab.rs`: the plugin
  catalogue, editor's picks first, "Show all" for the rest, a state
  label per row; free closed-source entries carry a small "closed source" badge and, under
  "Show all", sit in their own "Free (closed source)" group after the open-source ones). The Samples tab opens with a `Project` section (the
  project's sample clips, or "no project samples yet") above the filter
  box, then the libraries. `BROWSER_MIN_WIDTH` is measured, not guessed: the fit test
  (`tabs.rs`) checks the last tab's right edge fits at that width.
  Web rows whose plugin is installed drag onto a track like Instruments/
  Effects rows do (`web_tab.rs`). Both tabs draw through one path: `PluginSection { title,
  plugins, grouped }` per section, `Grouping { labels, group_of }` per tab (Effects: CLAP
  category, both sections; Instruments: `plugin_prefs::PluginPrefs::category_of`, Discovered
  only), `PluginListCtx` for the shared arguments, header ids salted per tab; the UI only
  calls the resolver. The Instruments and Effects tabs list "Native" (a plugin loaded from a
  bundled plugin's own directory, `AnyPluginInfo::is_bundled`, never by its "Slim " name),
  "Discovered"
  and then a third header, **"Hidden"**, collapsed by default (a plain label while a query is
  typed, so matches show): plugins the user hid or the Editor's list hides, still draggable,
  then the library files the scan could not load (`SlimphonicApp::unloadable_plugins`), in
  both tabs since a file that failed says nothing of what it holds: greyed (a disabled ui),
  "⚠ <file name>", never selectable, draggable or in the keyboard order, the format and
  the reason on hover (`draw_unloadable_rows`; a quarantined web install too, beside its
  Web-tab status).
  Every plugin row there has a right-click menu: Hide (Unhide on a hidden one), a Category
  submenu on a non-bundled instrument (every category, the current one checked, and "Use
  default (<label>)" while the user's own choice is set; a deferred `PluginRowActions`
  action like Hide), plus Uninstall when the Web tab installed it (`WebCatalog::record_for_path`); the Manual/Website/Support
  links left these tabs. "Browse for more" belongs to the Effects tab alone (its Left/Right
  folder keys too). The pickers list `visible_plugins`; `plugin_facts` and a track already
  using a hidden plugin read the raw scan. A row's "Details…", or a double-click on an installed
  entry, opens the inspector (`ui/web_inspector.rs`) as its own OS
  viewport, placed through `WindowPlacements` under a per-entry key
  (`web_inspector::placement_key`).
- **Tracks** (`CentralPanel`, `ui/tracks.rs`) — the track list, top to
  bottom, one row per `Track` regardless of `TrackKind` (see the root `CLAUDE.md`, "Core data-model patterns"). Per row, left to right: a gutter holding
  the hierarchy's indentation (`ui/tracks/indent.rs`: one narrow dark
  bar per level of `track_hierarchy::depth`, `INDENT_BAR_WIDTH` wide,
  lit in the parent's selected-row colour; nothing else in the row
  moves, and the drag's insertion line starts where the landing depth's
  bars end; there is no reorder handle, a track drags by its background,
  name or a Bus's placeholder lane, never from an empty lane of a track
  with clips, which a later box selection takes), two small
  knobs side by side, Pan then Input gain (Instrument, and a Recording
  track with an input; every pan knob reads -100 % .. +100 %; the input stage, `audio::input_stage_gains`, the
  Mixer's `pan_law` normalized to unity at the center), name (a button —
  clicking opens whatever picker/editor/rename that kind's name button
  means, per `draw_track_name_button`), mute/solo (not on Automation),
  then the timeline lane. Deliberately not called "Sequencer."
  A **sample clip** on a Sample or Recording lane carries its handles
  (`ui/tracks/fade_handles.rs`; the data is on the instance, the fades the
  lane draws come from `clip_mix::resolve_clips`, the same call the engine plays):
  a triangle in each top corner sets the fade length (snapped; the fine modifier
  frees it), a circle at the fade's middle bends its tension by a vertical drag,
  a double-click on a fade toggles S-curve and single, and a right press on a
  triangle, a circle or the gain semicircle resets it (an auto fade back to
  automatic) in every control scheme. The eraser's sweep skips the handles, so
  a right-drag starting there erases nothing. The **gain semicircle** on the
  lower edge drags the clip's gain in dB (every selected clip moves together;
  a clip under 48 px has none). Where a clip crosses one below, the lane also
  draws the **crossfade complement** line, and a clip another covers completely
  is a thin **covered strip**. A grip in each lower corner (`ui/tracks/stretch_grips.rs`)
  stretches the clip to a new length: the clip redraws at once, the end snaps to the grid
  while Snap is on, a readout names ratio, tempo and bars, and the drop is one
  undo step; the clip's edge still crops. The Play menu's "Declick clip edges" switch is the
  project option for the 3 ms edge ramp.
  Above the rows, the ruler (`ui/timeline.rs`'s `draw_ruler`, returning a
  `RulerOutput` the pane applies after its row loop): a click sets the
  start position and moves the playhead there, snapped while Snap is on (Alt free; no drag-scrub);
  a drag on an empty spot creates the song's loop range (`RangeCreate`,
  snapped, Alt free; a drag that ends under the clips' minimum is a
  click), on its edge resizes it and on its body moves it, through the
  lanes' own clip code (`classify_press`, `apply_resize`,
  `LoopRange::moved_to`, the edge grab zones and resize cursor); a
  right-click on it removes it; a middle-drag pans. Each gesture is one
  undo step. The range is a band in the ruler with edge lines and handles
  (pinned with an arrow off-screen, `pinned_handle`, shared with the
  piano roll's loop handles) and a faint tint across every lane, after
  the grid and before the clips, all in `theme::loop_range_colors()`,
  derived from the palette's `playhead`.
  The ruler is shared with the piano roll: `timeline::draw_ruler` takes a
  `RulerCtx` (`greyed` spans for content the placement does not play,
  `beat_ticks`, `max_beat`, and `secondary_band`, the second band the Tracks
  ruler draws for an open piano roll's mapped play range in
  `theme::clip_range_band()`). The piano roll adds only its adapter:
  `draw_editor_ruler` builds the clip-local model (bars from 1) and
  `apply_editor_ruler` writes the runtime `play_range`/`editor_playhead`
  (no undo). The piano roll's playhead takes, in order, the clip-play
  cursor, the audition cursor, the mapped song playhead, the editor playhead.
  A row has one of three visuals, `track_selection::row_visual`:
  Default, Highlighted (dimmed background, name pill unlit) and Selected
  (dimmed background, pill in the bright accent). A Group is Highlighted
  when a member is selected and it is not itself; the Mixer no longer
  tints rows by selection. A Group is coloured by its name like every
  other kind (swatches override); a track under a parent (a Group member,
  a Group in a Group, a Linked Automation Track) takes its parent's colour
  unless it has its own pick (`track_hierarchy::resolved_color`,
  `Track::display_color`; the menu's reset reads "Reset to parent colour"),
  and its disclosure triangle shows only
  while it holds tracks. An Instrument, Samples or Bus track holding
  Linked Automation Tracks has the same triangle (`draw_fold_control`, at
  the Group's x, left of any input knobs; the folded count only where no
  knobs sit) and folds them the same way (`toggle_fold`, one undo step,
  saved). A selected row shows two small round buttons
  (`widgets::round_step_button`), + above -, that step the selection's
  height; Collapsed is the ordinary row drawn 3 px high (background,
  bars, lane with its scale, clips as slivers; no knobs, pill or
  buttons) with no Mixer cable to or from it. A Bus or Group without
  its own lane has a transparent lane area, so the row tint shows. A
  Group holding an Instrument track at any depth
  (`track_hierarchy::accepts_midi_clips`, the one predicate every MIDI-clip
  site asks, never `TrackKind::Instrument`) has a MIDI lane behaving as
  an Instrument lane (double-click creates and opens the piano roll,
  Del, Ctrl+drag, trims, Browser drop). Its clips, live input, the clip
  audition, the piano roll's keys, note names and lit keys all reach the
  track's MIDI destination (`track_hierarchy::midi_destination`: every
  instrument below, at most 16; `docs/session-model.md`, "The MIDI
  destination"), so the engine is unchanged (the track dropdown lists
  "Group X (n instruments)").
  An instrument plugin dropped on a Group row makes a new Instrument
  track playing it, the Group's last member, in one undo step
  (`add_instrument_into_group`); a Bus takes none.
  Removing the last instrument hides the lane but keeps the clips.
  A generator clip's lane box shows ▦ before its name; a double-click
  opens the generator's editor, never the piano roll.
  A piano roll opens centred on the clip's first notes; an empty clip opens with the C of the
  keyboard's root octave (`app.keyboard.low_octave`, C4 = 60) as its bottom row, or of the lowest
  `clap.note-name` note's octave for a Drum Kit (`piano_roll::initial_bottom_note`).
  The piano roll's bottom pane (`midi_clip::LowerLane`, picked in the key column's corner) shows
  Vel, Rel, Pan, Tune, Press (the five per-note lanes, `draw_note_value_lane`) or one clip-automation
  lane. Pan and Tune are bipolar bars about a centre line, the others unipolar; a note at its default
  draws a ghost tick. The readout while dragging is `Vel 90`, `Rel 64`, `L 30 %`/`R 30 %`, `+2.00 st`,
  `Press 40 %`. A drag on a selected note moves the whole selection by the same delta, an unselected
  note alone; double-click resets; one undo step per gesture. Model and snaps: `docs/session-model.md`,
  "Per-note expressions".
  A row that will record shows the armed pulse (`RowCtx::will_record`, audio or MIDI: an armed Recording
  track, or an Instrument/Group that is the focus or claims a device while Record is on, or has "Record
  now"); once a take runs it draws the growing take box (`take_box_rect`) and, for MIDI, the note
  silhouette (`note_silhouette_rects`), the same shapes for both media. "Overdub" is labelled on a
  looping MIDI take. The Instrument and Group name menu has "Record now" (`docs/session-model.md`,
  "Takes").
- **Mixer** (`SidePanel::right`, id `"mixer"`, `ui/mixer.rs`) — fixed
  width, always visible. One row per track, vertically aligned with the
  Tracks region's rows: both panes place every row from the one layout
  pass, `track_layout::compute` (each track's `HeightState`, sizes from
  `settings::TrackLayoutConfig`), computed once per frame into
  `SlimphonicApp::track_layout`; no drawing code works out a row's y
  itself. This is why an Automation track still reserves a same-height
  empty mixer row rather than being skipped outright. Pan/
  volume knobs, a routing endpoint for cable-based routing to Master or
  a bus, and (per `plans/D.Automation.md` section 5) a ring around a
  knob currently targeted by an Automation track.
- **Filters & Effects** (`TopBottomPanel::bottom`, id `"bottom_panel"`,
  `ui/effects_ui.rs`) — a plain click on its bare background switches the
  Browser to Effects (as an empty lane click goes to Clips and the empty
  header area below the last track to Instruments; selection never does).
  Empty by default. When a track or Master is
  selected, shows its effect chain (LADSPA/CLAP slots, either format
  through the same `EffectChain`) plus a read-only summary of its
  current routing. Routing *management* (pulling/dropping cables) lives
  entirely in the Mixer pane; this pane only displays the result. An
  effect dragged onto the row lands where a vertical line in the
  drop-highlight colour shows (`effect_drop_index`): in a gap or the left
  40 % of a slot, before it; over the rest of a slot, after it; past the
  last slot, appended (`add_effect_to_chain_at`; the "+" picker appends). A drop
  also opens the new slot's editor (`open_editor`); the "+" picker's add does not.
  A slot dragged out of the pane (pointer past its rect) snaps the chain back and
  becomes `DragPayload::EffectSlot`: dropped on another track's Tracks row, Mixer
  strip or Master's pane it moves there, with the copy modifier held at release it
  copies (`app_effect_move.rs`); back over the pane the reorder resumes, Escape drops it.
  Every reference to a slot names its `EffectSlot::id`, so an insert or
  reorder retargets nothing; only the project file stores positions,
  taken at save time. A right-click anywhere on a slot (name, header,
  curve, a row's label, empty space) opens its menu (Remove;
  `slot_menu_target`, asked after the content is drawn), except on a knob,
  whose right-click is its value box (`knob_took_right_click`).
  The pane returns its adds, removals and finished
  reorder drags (`ChainEdits`) for the app to apply as undo steps. A
  slot's header promotes a control named "Mix" (else "Output") to a
  small unlabelled knob at its top right with Bypass (the painted power
  symbol, `widgets::power_toggle`, lit in the accent while active, grey while
  bypassed; the chain's on/off at the pane heading's right end is the same
  switch) left of it
  (`header_knob_index`, `draw_header_controls`; the same `EffectControl`
  as the body's copy, so both move together; the generic list drops
  its copy). A plugin with its own bypass parameter (CLAP `IS_BYPASS`,
  VST3 `kIsBypass`, not read-only; `EffectSlot::own_bypass`) has that
  parameter as the slot's Bypass (Bram, 2026-10-13): a click is a user
  edit of it, the plugin keeps being processed and bypasses itself
  (latency still counted, tails ring out), and its own GUI or automation
  moving it moves the radio; it stays an automation target. Any other
  plugin is bypassed dry (`EffectSlot::passes_dry`: not called, its
  latency dropped). `is_bypassed`/`set_bypassed` read and write
  whichever applies. A middle-drag pans the row; it reads the scroll area's
  real persisted id (StyleGuideAndTips section 20). A slot whose plugin
  offers a `clap.mini-curve-display/3` curve gets a full-width strip
  (`MINI_CURVE_STRIP_HEIGHT`, 29 pt; its axis runs to 105 %, so a
  full-scale curve isn't clipped) and a separator 2 px under it, above
  the knobs (`widgets::effect_slot_curve_strip`, the one call in
  `draw_effect_chain_ui`); the slot keeps its fixed height, the knob list
  gives up the room. Without a curve the slot is unchanged. The curve
  is drawn like the Master chart's loudness history, one shared drawer
  for both (`widgets::paint_filled_curve`: a thin line over a translucent
  fill down to the strip's floor). An active
  slot's header underline, curve and knob arcs are in the track's accent (Master's selection accent on Master); a
  bypassed slot's underline is plain and its curve, knob arcs and text
  grey (`slot_look`).
- **Plugin wrapper window** (`ui/effects_ui.rs`, instrument and effect
  editors alike): a bar of tabs at `TAB_STRIP_HEIGHT` (the selected tab
  drawn in front of its neighbours, no separator before the buttons,
  glyphs from `icons`) on the panes' grey (`theme::wrapper_bar_fill`,
  `pane_fill` in `config/palette.json`, the one colour for both) from
  the window's top edge down to the tabs' baseline, which runs edge to
  edge (`wrapper_tab_strip` on `tab_strip_styled`); the tabs are filled
  with the window's background (the open one's label in the accent), bar
  labels are plain light grey (`bar_text`), buttons keep their own frames. Then the panel.
  An effect's bar has a "Sidechain:" dropdown: the tracks routed in, then under "New
  sidechain input:" every other audio track; picking one adds a gain-0 route and sets
  the source (`add_slot_route`, one undo step), and the Mixer shows that rope with
  its connect wobble for 1.5 s, fading to 2.0 s, whoever has the focus (`new_rope`,
  also set by the Mixer's own connectors via `show_new_rope`).
  An effect whose plugin has a note port also shows "MIDI in:" beside it, the same
  picker (`draw_slot_source_picker(.., kind)`, `slot_source_rows(.., kind)`, one
  predicate `offers(kind, track_kind)`, never a copy): Instrument tracks routed in,
  under "New MIDI input:" the other Instrument tracks not downstream; no "(not routed)"
  row (a pick lives only with its rope). A vocoder shows both. The Mixer is unchanged:
  the rope is the route, dimmed at gain 0, and erasing it clears the pick.
  An instrument's bar has a "Claim MIDI: [summary]" dropdown between Generic and the menu and
  undo/redo buttons (`claim_devices`, `bar_picker`): one check per device (no keys/pads halves), each pick one undo step and closing the list (the track then hears only its claims;
  `docs/session-model.md`, "Live input").
  The accent (the open tab's label, the bar's knob, the panel or Generic tab) is the
  owner's: an instrument's track colour; for an effect, bundled or not, the colour of the
  track whose chain holds it, Master's selection accent on Master, the same one its slot
  uses (`effect_owner_accent`, read every frame, so a colour change shows next frame).
  An editor window stays open until Escape or another editor opening
  (piano rolls and automation editors too; no click or focus change closes it;
  `app_tracks.rs`'s editor policy, `docs/session-model.md`; every editor
  viewport ends its frame with `EditorEscape::report_if_pressed(ctx)`; the host never grabs Escape from a docked native GUI, so Escape typed into it reaches the plugin
  alone and not us). An egui wrapper, instrument or effect (panel or Generic tab), feeds its own viewport's key
  events to the app's one computer-keyboard driver (`KeyboardFeed`, applied once per frame in
  `apply_keyboard_events`), so notes keep playing while it has the OS focus. What the wrapper grabs from a docked GUI (`embedded_gui::KeyGrab`):
  Ctrl+Space always, as the transport; bare Space, and the letters and digits while the
  computer keyboard plays notes, unless the bar's keyboard pill is selected ("typing here":
  `keyboard_pill`, a `button_pill` showing only the ⌨ glyph, lit in the owner's accent,
  shown with a native GUI on the Native tab, remembered per plugin,
  `PluginPrefs::keys_to_plugin`; selected, they go to the plugin, to type a preset name).
  Instrument and effect wrappers alike: an instrument's grabbed letters play its own track,
  an effect's play where the computer keyboard plays (`play_effect_wrapper_keys`, the focus
  track's MIDI destination, `live_routes`), both through `play_grabbed_keys`. A VST3
  view is offered each grabbed key first (`onKeyDown`) and keeps the ones it consumes
  (`docs/plugin-hosting.md`, "Keys in a native GUI"). Both
  wrappers take their tabs from `wrapper_first_tab`:
  "Native" (the plugin's own GUI) or "Slimphonic" (a bundled plugin's
  panel), then "Generic"; Generic alone for a plugin with neither. A plugin whose GUI is a window of its own that can't be embedded (`NativeGui::external_window`: CLAP `clap.gui` floating-only on X11; an LV2 external UI next) gets a "❐ Plugin window" button on the bar instead (`external_window_button`): it opens and closes that window and shows it open while it is, the plugin closing it itself (CLAP `gui.closed`; `was_destroyed` is destroyed by the host) turning it off; while open the window comes and goes with its wrapper (`hide_editor` hides it, reopening the editor shows it) and is serviced like an embedded GUI. None of the CLAPs installed here (2026-10-16) is floating-only (`live_gui_apis_of_installed_plugins` lists them); the fake plugin's `clap.gui` is. The
  effect wrapper's bar has the promoted Mix knob but no Bypass (that is
  the slot's, in the Filters & Effects pane). Every Generic tab is one
  `draw_generic_panel`: the facts line (`ui/plugin_facts.rs`: format,
  version, licence; vendor and path on hover; bundled ids are MIT OR Apache-2.0, the
  rest from the catalogue entry whose ids include the plugin; the loaded
  instance's latency ends the line), then a row with "Reload plugin" (state
  saved, a new instance with it under the same slot id, applied after the
  frame by `reload_effect`/`reload_instrument`) and, for instruments, Test
  Note, then the "May be put to sleep when silent" checkbox (per plugin type,
  `docs/plugin-hosting.md`), the "Keep on one core" checkbox (per plugin type,
  `PluginPrefs::keeps_on_one_core`; greyed and checked for a plugin on
  `app_tracks::KEEP_ON_ONE_CORE`) with its "Auto: ..." line, a separator, then each parameter as
  a row (name left, a fixed slider+value column flush right, so the
  rails line up; the value box is one fixed width, sized for the
  Compressor's "82 % ~4.5:1" (`VALUE_BOX_SAMPLE`): numbers keep at most
  five decimals and longer text is cut with an ellipsis, whole on hover,
  so no value can push its row out of line) grouped under its module header, driven by the
  parameter's flags, nothing matched by name, so the wrapper looks the
  same whatever it wraps. A value shows as the plugin's own text when it
  gives one and a typed value is read by the plugin (`NativeGui::
  param_text`/`param_value_from_text`, CLAP or VST3, through the row's
  `PluginRow`); a stepped row steps by `ControlMeta::step_size` (whole
  numbers for CLAP, 1/n of 0..1 for a VST3 `stepCount` n). Plain on purpose: all its text in
  `theme::plain_text_color`, only the slider handles in the accent. Sizing:
  `wrapper_window_size(content)` (content + bar + 2x `CENTRAL_PANEL_MARGIN`)
  for both the first open and a plugin's own later resize
  (`wrapper_size_for_native`), capped at `MAX_WRAPPER_SCREEN_SHARE` (90 %)
  of the monitor; a resizable plugin is asked for the capped size
  through `set_size`. On the Native tab the bar has a scale pill right of
  the tabs (`gui_scale_pill`: Auto / 100 / 125 / 150 %, the house picker,
  remembered per plugin; `docs/plugin-hosting.md`, "Native GUI scale"): a
  pick destroys the GUI, which comes back at the new scale after the
  recreate cooldown (`GUI_RECREATE_COOLDOWN_SECS`; the builder's size hint
  waits for it too, `native_size_hint`) and the wrapper snaps to its new size.
  A docked native GUI is an X11 child window over the wrapper's GL surface, so an egui
  popup or tooltip below the bar would draw under it, unseen: while one is docked the
  bar's scale picker, sidechain list, right-click plugin menu (at the click, submenus
  flattened as in egui's) and hover texts (scale pill, keyboard pill, sidechain dropdown,
  Mix knob) draw in a small borderless, always-on-top OS window of their own
  (`wrapper_overlay`: `BarLayer`, `bar_picker`/`overlay_list` over `PickerItem` rows,
  `hover_text`; an area in the window when viewports are embedded, as in tests), which
  closes on a pick, Escape, a press elsewhere in the wrapper or a click into the plugin
  (it takes the focus). The Mix knob's drag readout and type-in box move into the bar,
  left of the knob (`KnobPopups::Left`): typing needs the wrapper's keyboard focus, which
  the overlay never takes. With our own panel or the Generic tab they stay egui's popup,
  menu and tooltip.

Knobs have no native widget — hand-drawn with `egui::Painter`
(`ui/widgets/`), driven by drag or scroll-to-adjust; double-click
resets to the default; right-click types a value (the value box opens
at once), Shift+right-click opens the knob's menu ("Type value…",
"Reset to default", "Link to the last moved hardware knob", which marks
the knob touched and, through `take_knob_link_request` one pass later,
makes the Top menu link it at once). Beside a docked native GUI
(`KnobPopups::Left`) there is no room for the menu: both gestures open
the value box.

**Right-click and the eraser** follow the control scheme
(`controls.rs`, `plans/20261019.ControlSchemes.md`): on a placed clip,
an automation point, a note or a Mixer cable, `rmb_on_item` says
whether a right-click deletes or opens the item's menu, and Shift
picks the other. Where it deletes, the right button held is the
eraser (`app_eraser.rs`): the stroke since last frame is sampled every
`STROKE_STEP` points and each pane removes what it crosses, one undo
step per sweep. The placed clip's menu (Open, Rename…, Remove) is
`draw_clip_menu` in `ui/tracks/actions.rs`, an Area at the click that a
press elsewhere or Escape closes; the piano roll's note menu is one
entry, "Delete note". Never erased: tracks, library clips, the loop
range, knobs.

**Clip selection in the Tracks pane** (`docs/session-model.md`, "Clip
selection"): a clip click follows `click_mods`; every selected clip gets the
selected stroke in `draw_lane`. A press on an empty lane, or on the lanes
area below the last track, arms the shared `widgets::select_box::SelectBox`;
dragging past its 8 px travel paints the box clipped to the lanes and a
release selects the clips whose row and span overlap it, across rows, the
selection modifier (`box_adds`) adding. A shorter press is the ordinary
empty-lane click and fires nothing else (the 6-8 px dead zone selects
nothing); a box never starts a track reorder and never selects tracks.
Dragging a clip of a set of two or more draws `RowCtx::set_drag`
(the `SetDragPlan` and the frame's delta, computed once at pane level): every
member is hidden on its row and its shadow drawn at `start + delta`, every
lane is a drop target and the cursor-row preview is suppressed. Ctrl+C/X/V sit
beside Ctrl+D in `ui/tracks.rs`, all behind `i.focused` and the same
text-edit guards. In the piano roll the box is the same widget; the arrow
keys transpose the selected notes and ring only a lone note, and the precision
modifier with Left/Right nudges by `FINE_NUDGE_BEATS` instead of a grid step.

## `src/ui/` beyond the five regions

**`src/ui/` beyond the five regions**: one file per bundled plugin's
own GUI panel — `compressor_ui.rs`, `delay_ui.rs`, `drumkit_ui.rs`,
`gate_ui.rs`, `limiter_ui.rs`, `luthier_ui.rs` (with `luthier_ui/`: the
top-view `canvas.rs`, its gestures in `top_view.rs`, the string
`ruler.rs`), `parametric_eq_ui.rs`,
`recorder_ui.rs`, `reverb_ui.rs`, `sampler_ui.rs`, `saturation_ui.rs`,
`transient_shaper_ui.rs` (a scrolling scope over four panes: Shape, Release,
Bands, Out; the scope is `widgets::dynamics::dynamics_scroll_scope`, which
draws the audio tap's pre/post peaks over two seconds and the plugin's own
applied gain from the gain-trace ring on `PluginReadouts`, 256 blocks of one
packed atomic each), `triadic_synth_ui.rs` (with `triadic_synth_ui/scope.rs`: what
an oscillator's display shows, a basic waveform's or Noise's still
`StaticTrace` and the live `ChaosScope`, which drops from 30 to 10 fps while
`audio_load::is_busy`: the CPU light's reading, published by the light each
frame into the context's memory, busy from 70 % until under 50 %),
`wummsgeber_ui.rs` — each dispatched by plugin
id through `effects::BundledEffectKind` (`EffectSlot::bundled_kind`)
and `effects_ui::BundledInstrumentKind` (a hosted third-party plugin,
or `slimphonic_portable_gain`, falls back to a generic slider panel
instead of getting one of these). Plus `list_click.rs` (per-item
double-click for list rows and lanes, and the rename click),
`automation_ui.rs` (the automation-lane editor, not a plugin panel)
and `timeline.rs` (the shared waveform/timeline-view widget the
Sampler/Recorder waveform editors and the track lanes are all built
from), and `window_placement.rs` (where every editor window opens:
halfway between the opening click and the Tracks pane's lane area, on
screen, or where the user last moved it this session; one
`WindowPlacements` on `SlimphonicApp`, keyed per track instrument,
effect slot, piano roll and automation clip; the open plugin editor stays
above the main window while the app has the focus, `editor_window_level`,
and stacks normally while another application does or a `confirm_modal`
dialog shows), `widgets/` (the shared
widgets, by kind: `knob`, `panes`, `popups`, `buttons`, `waveform`,
`dynamics`, `pill_scrollbar` (`control_pill_scrollbar`: a param-bound
scrollbar, a pill in a black gutter, horizontal or vertical, stepped or
continuous, editing through `commit_control_edit` like a knob, so it
latches automation and is one param-undo step per gesture; not
`timeline::draw_span_scrollbar`, which pans a view), `xy_scope` (the
flat, rounded black scope screen, `PhosphorRing`'s fixed ring of points
drawn as an XY trace fading with age, and a plain one-cycle trace), and
`inline_rename`, the one in-place rename field every renamable thing
uses), `icons.rs` (every glyph the UI draws as a named
`&str` constant; two tests: each renders under `fonts::font_definitions()`,
and no other file in `src/ui` spells one as a literal; plus
`paint_metronome`, the top bar's painted click toggle, pendulum in the
accent when on), `plugin_facts.rs` (the wrapper's facts line), `src/fonts.rs`
(font definitions, `context()`, the breathing-room values), and `panel_probe.rs` (what a plugin panel
measures itself with: its `probe_controls`, a probe `EffectSlot`,
`measure_once`; each effect panel's `probe_controls` is tested against
the real bundled plugin).

**The Tracks pane's** `ui/tracks.rs` is split into `ui/tracks/row.rs` (one
row: background, header, lane, whole-row drop checks, over a `RowCtx`),
`actions.rs` (the deferred actions the row loop records and applies after it)
and `reorder.rs` (the reorder drag's drop slot and the drop itself). **Shared
widgets** beyond the knob: `widgets/tabs.rs` (the notebook `tab_strip`),
`control_widgets.rs` (widgets bound to one plugin param: choice pills, on/off
pills, a note selector, a drag value) and `param_curve.rs` (a free-drawn
curve stored as plugin params, the Saturation's Custom curve and the
Wummsgeber's shape). `span_edit.rs` is the time-span editing clips and
piano-roll notes share (snap a beat to the grid, the shortest span, moving one
edge with the other fixed). Its `SnapGrid` (division, meter, offset) is the
one snap rule: the nearest of the grid lines and the bar lines (beat-unit
lines only where they are grid lines), so in 7/8 on a division of 1 or 3 the
3.5 bar line catches, while every meter whose bars are grid lines (all /4,
6/8, 12/8) snaps bit for bit as a plain grid; an edge may stop on such a bar
line closer than one division (`min_length_from`/`min_length_to`).
Placing a new note or clip (piano-roll click, stamping the loaded clip, a
Browser/file/generator drop and its landing preview) uses `snap_place`,
left-biased: the cell's left line through two thirds of the cell; moves,
trims, nudges and quantize keep nearest-line `snap`. Frames:
song beats on the Tracks pane (`SlimphonicApp::snap_grid`), clip content beats
in the piano roll (notes, quantize, loop markers), a placed automation clip's
points in its lane's frame seen from its content 0
(`ui::tracks::automation_point_snap`), 4/4 in the automation clip editor,
and the Wummsgeber's cycle in fractions of the cycle (`SnapGrid::with_scale`,
the cycle's length in quarters; `wummsgeber_ui::CycleGrid`). That cycle
view draws its grid with the timelines' own `timeline::paint_grid_line`.
`computer_keyboard.rs` the scale-locked computer-keyboard-as-MIDI mapping
(pure lookup, driven from `main.rs::update()`).

- `name_color.rs` (track/clip color-coding)
- `theme.rs` (the OKLCH color palette)
- `waveform_overview.rs` (the off-thread, fixed-density per-channel waveform
  overview behind a placed sample clip's own drawing in `ui/tracks.rs` —
  ordinary thread priority, never touches app state directly; see `docs/design-notes.md`'s `20260919.WaveformLodAndInlineAutomation` entry)

# Lessons (`StyleGuideAndTips.md` sections)

## 1. The recurring bug: unbounded-width layout frames

This is the single most repeated mistake across three different panels
(TriWave's Osc cards, the generic ADSR cluster, and — worst — Delay's
entire panel on a first pass). Know it by name so it's recognized
immediately next time.

**The mechanism:** an egui layout that centers or right-aligns content
within a reference frame (`Layout::right_to_left`, `Layout::top_down(
Align::Center)`, or any layout using `Align::Center`/`Align::Max` on the
cross axis) "pretends" to fill whatever frame it's given if that frame
itself has no explicit width bound. If the *parent* `Ui` is itself
content-sized (`styled_pane`'s `fixed_width: None`, or any container
that just wraps its children), the "frame" ends up being the whole
window's available width — so the layout centers/right-aligns against
the *window edge*, not against its own content. The knob then visibly
drifts further right/center as the window is resized, and the
surrounding pane balloons to fill the row.

**Where this bit us:**
- `triadic_synth_ui`'s Osc cards, using the generic ADSR knob helper with a
  bare `ui.with_layout(Align::Center, ...)` — screenshots showed
  "Step"/"Fine" labels wrapping ("Ste"/"p") because the frame was far
  wider than intended, not because of an unrelated wrapping bug.
- Delay's very first panel version: every pane used `widgets::
  right_aligned_knob` (label beside knob, `Layout::right_to_left`)
  inside a content-sized (`fixed_width: None`) `styled_pane`. The user's
  report was exact and diagnostic: *"much, much too wide / even beyond
  window boundaries... some elements move further to the right with the
  window."* That sentence alone should trigger this diagnosis
  immediately in the future — it's the signature of this bug class.

**The fix, and the rule going forward:**
- `right_aligned_knob` (and anything else using `right_to_left`/
  `Align::Center` without its own bound) is **only safe inside a
  `styled_pane` given an explicit `fixed_width`** (e.g. TriWave's Mod/
  Unison column, `MOD_COLUMN_WIDTH`). Never pair it with `fixed_width:
  None`.
- The general-purpose fix is `labeled_knob_control_sized`
  (`ui/widgets/`): it allocates its own **exact-size child `Ui` up
  front** — `let desired = vec2(size.px() * width_factor,
  ui.available_height()); ui.allocate_ui_with_layout(desired, ...)` —
  so it self-bounds regardless of how wide a row it sits in. A
  content-sized pane wrapping several of these correctly measures the
  *sum* of self-bounded columns instead of one unbounded guess.
- When writing a new self-bounding widget, follow this exact shape:
  compute a `desired: Vec2` from real content needs, then
  `ui.allocate_ui_with_layout(desired, layout, |ui| { ... })`. Never
  `ui.with_layout(...)` directly on an unbounded `ui` when the layout
  uses centering/right-alignment.
- **Diagnostic shortcut**: if a user reports a pane/knob "too wide",
  "beyond the window", or "drifts right as the window resizes", check
  every `right_to_left`/`Align::Center` layout in that panel for a
  missing width bound before looking anywhere else.

- **Latest instance (2026-09-19):** wrapping an effect slot's parameter
  `ScrollArea` in a `ui.horizontal` (to put a hand-drawn scroll bar in a
  gutter on its left) handed the list an unbounded width, and every
  label-plus-knob row spread across the whole Filters & Effects pane.
  Reverted to the plain `ScrollArea` with egui's own bar on the right; a
  left-hand bar needs a bounded column (`allocate_ui_with_layout` with
  an explicit width), not a bare `horizontal`.

- **Same mechanism, a different widget (2026-09-23): `ui.vertical_
  centered` needs a *known* width to center against too**, exactly
  like `right_to_left`/`Align::Center` above. During `draw_triadic_
  synth_panel`'s own invisible width-measuring probe pass
  (`fixed_width: None`), the row's own width is unbounded, so centering
  a small vertical letter-strip (the Triadic Synth's oscillator-name column)
  inflated it to egui's own ~10,000pt headless-pass fallback,
  ballooning the whole row — caught immediately by this bug class's own
  regression tests (`measured_size_is_finite_and_sane`, `osc_row_does_
  not_balloon_in_an_ultra_wide_row`). Fixed the same way as every other
  instance here: allocate an *explicit* bounded-width column (measured
  via `layout_no_wrap`, section 2's own pattern) instead of relying on
  `vertical_centered`'s implicit one. Any `Align::Center`/`Align::Max`-
  based layout is a candidate for this bug, `vertical_centered` and
  `right_to_left` alike — the fix is always the same explicit bound.

## 2. Measure, don't guess

Every width/height constant in this codebase that matters for legibility
was, at some point, wrong when hand-typed and right after being
measured. Constants like `TIME_KNOB_WIDTH_FACTOR`, `FILTER_KNOB_WIDTH_
FACTOR`, `BAND_KNOB_WIDTH_FACTOR`, `SAMPLER_KNOB_WIDTH_FACTOR` all exist
because someone measured a real label's rendered width first.

**The probe pattern** (used repeatedly, safe to reuse verbatim):

```rust
let ctx = egui::Context::default();
let mut width = 0.0;
let _ = ctx.run(Default::default(), |ctx| {
    egui::CentralPanel::default().show(ctx, |ui| {
        width = ui.painter().layout_no_wrap(text.into(), egui::FontId::default(), egui::Color32::WHITE).size().x;
    });
});
```

Use this to pick a `width_factor` constant, then leave a comment citing
the *measured* number ("~55px measured") next to the constant — every
existing width-factor constant in this codebase does this; it's what
lets a future reader trust the number instead of re-measuring.

**Don't default a shared helper's width factor to "generously wide".**
An earlier version of `labeled_knob_control_sized` tried a single shared
constant "wide enough for everything" — this grew TriWave's own
headless-measured wrapper window out from under it, because TriWave's
`measure_panel_size` sizes the window to the *exact* layout pass, so any
slack anywhere shows up as visible extra window space. Every caller
picks its own factor from its own measured labels.

**"Measure, don't guess" applies to glyph *choice*, not just size.**
egui bundles a small, curated icon font (the same glyphs its own demo
widgets use — `⏹`/`▶`/`⏺` and similar), not full Unicode coverage. A
plausible-looking symbol picked from memory (a plain "●" for a record
dot, a geometric triangle for a metronome) can render as a missing-glyph
tofu box even though it's a perfectly normal character — this has
happened for real (the record-dot prefix on a bound Recording track's
name, `app_inputs.rs`). Before using a new icon glyph, check it with
`ctx.fonts(|f| f.has_glyph(&FontId::default(), c))` inside the same
`ctx.run(...)`-primed probe pattern above, the same way a width gets
measured before being trusted — `top_bar.rs`'s own
`transport_button_glyph_tests` is the reusable shape for this. Basic
musical notes (`♩♪♫♬`), transport glyphs (`⏹⏵⏸⏺`), and a handful of
clock/bell/hourglass emoji are covered; plain geometric shapes (`▲△▴`)
and several clock variants are not — don't assume either way without
checking.

## 3. Probes in the same frame need their own salt

**The bug, freshly re-discovered this session:** any invisible
measurement probe (`ui.new_child(...).invisible()`, real layout, zero
paint) that runs in the *same frame* as the real draw pass must use a
different widget-id salt than the real draw. If it reuses the real
salt, the widget ids collide — same id allocated twice in one frame —
and egui's own debug painter draws a warning ("first use of widget
id", flame-graph-style squiggles) directly over the widget. This reads
to a user as a leftover debug overlay, not a duplicate-id bug: *"There
is something over the widget: flames and 'first use of widget id' -
seems like something for debug to me, remove."* It's not a stray debug
flag to strip out — it's a real signal that two widgets in the frame
share an id, and the actual fix is giving the probe pass its own salt.

**`compressor_ui.rs` and `transient_shaper_ui.rs` have the right convention** —
a `PROBE_SALT` constant added to the panel's
own `salt` before every probe call — but `delay_ui.rs`'s own Character-
height probe was written without it, reusing the bare `salt`, which is
exactly what produced this bug. Fixed by adding one `PROBE_SALT`
constant and applying `salt.wrapping_add(PROBE_SALT)` to *every* probe
in the file (height and width alike) — one offset is enough, since
different probes within the same pass already use different internal
suffix keys (`"time_l"` vs `"fb_l"` vs `"highcut"`).

**Rule going forward: any `ui.new_child(...).invisible()` measurement
probe inside a real (non-headless) frame must salt its ids differently
from the real draw.** A *fully separate* headless `egui::Context::
default()` (used by `measure_panel_size` and by tests) doesn't need
this — a different `Context` has its own id-collision tracking, so
reusing the same salt there is fine.

## 4. Continuous UI state vs. quantized model state

A knob that must visually turn smoothly while the value it *writes* is
quantized (Delay's Time knob in Sync mode: smooth drag, but the plugin
param snaps to one of 13 note divisions) needs **two separate values**,
not one:

- the knob's own **raw, continuous, never-rounded** position — this is
  what `knob_ui`/`knob_at_rect` reads and writes every frame
- a **derived, rounded** value computed *from* the raw one, written
  into the actual model/plugin param, never fed back into the knob

**Why this matters mechanically:** `knob_at_rect`'s drag math adds a
*per-frame* mouse delta onto whatever value it's handed — it's not
tracking an absolute cursor-to-value mapping. If you round that value
and feed the rounded result back in as next frame's starting point, the
knob's own position jumps between quantized steps instead of gliding,
because each frame's "start" is itself already snapped. This is subtle
because it *looks* plausible in isolation and only shows up as visibly
wrong once you actually drag it — the earlier `time_knob` version passed
`cargo test`/`clippy` cleanly and still had this bug; it took the user
actually dragging the knob to catch it. **A round-trip through a model
value is not enough validation for a drag widget — actually drag it, or
write a test that simulates two frames in the same `egui::Context` and
checks the raw value didn't move.**

**The fix pattern is now one shared widget: `widgets::knob_control_ui`**
(the only way a knob should be bound to an `EffectControl` — it also
carries the touch/user-controlled hooks automation needs). Hand it a
stepped `KnobFormat` (`StepLabels`/`Steps`, `KnobFormat::is_stepped`)
and it becomes a stepped knob: the raw, never-rounded position lives in
`ui.memory` under `id.with("stepped_raw")` and runs over `[min, max + 1)`,
the control receives the raw position **rounded down**, so every whole
step owns an equal share of the arc (five values: `1.0..6.0`, each a
fifth of the turn). Don't hand-roll this again (the Delay's Sync knob,
the EQ's Type/Slope and the synth's Voices/Coarse all go through it),
and never "snap" a control after drawing a plain knob for it — that
re-seeds the drag from the snapped value every frame and the knob
stops turning (the EQ's Type knob shipped that way for one round).

The old "raw doesn't resync from an external write" limitation is gone:
the widget re-seeds its raw position mid-step whenever the control's
step differs from the raw position's, which can't be the case mid-drag
because the control then holds the knob's own last write.

## 5. Sizing a panel/window from its own real layout

Two related patterns, both established by `triadic_synth_ui.rs` first and
reused since:

**A. Height/width-matching between panes** (e.g. "make the Output pane
just as tall as the Character pane" or "align Output directly under
Filter"): run an invisible probe pass of the *reference* pane(s) first,
read the real `Rect` back, then pass that as a `fixed_width`/`min_height`
into the pane(s) that need to match. Don't hand-type a number — it will
drift the moment the reference pane's own content changes. If a real
draw and a probe need to share the exact same content function (not
just the same size), extract that content into its own `_contents`
function so both call sites run identically instead of risking two
copies drifting apart (`triadic_synth_ui`'s `unison_contents`/`envelope_
contents`, `delay_ui`'s `character_contents`).

**B. Sizing the wrapper window itself**: don't hand-type a window size
guess in `effects_ui.rs`'s `draw_effect_editor_window` — it drifts the
moment the panel's own content changes (this happened twice: TriWave's
window used to be a guess before `measure_panel_size` existed, and
Delay's `[560.0, 330.0 + WRAPPER_BAR_HEIGHT]` guess drifted wide once
the panel's own knobs were tuned narrower). Instead:
1. Have the panel's draw function return its own real, measured
   `egui::Vec2` size (the union of everything drawn — usually
   `ScrollArea::both().show(...).content_size`, not `ui`'s available
   space, which is normally larger than the panel's natural footprint).
2. Add a `measure_panel_size()` function that lays the panel out once
   inside a throwaway headless `egui::Context::default()` — against a
   synthetic/probe control set if the panel doesn't strictly need a real
   plugin instance to lay out (`delay_ui::probe_controls`) — and caches
   the result in a `static OnceLock`, since the layout only depends on
   which named controls exist, not their values.
3. Add a small safety margin (`MEASURED_SIZE_SAFETY_MARGIN`, `4.0px` in
   both `triadic_synth_ui` and `delay_ui`) — egui's layout has a little
   float-rounding slack frame to frame, and a window sized to the
   *exact* measured content can come up a fraction of a pixel short
   later and trigger `ScrollArea::both()`'s own scrollbars.
4. Call this from `effects_ui.rs`'s size-decision `if`/`else` chain
   instead of a literal array.
5. **Add `2.0 * CENTRAL_PANEL_MARGIN` to both axes of the result before
   handing it to `with_inner_size`.** `measure_panel_size`'s own probe
   lays the panel out *inside* an `egui::CentralPanel::default()`, same
   as the real window's own central panel — so the measured size is
   already net of that panel's default inner margin, not gross of it.
   Passing it straight through lets the real window's own `CentralPanel`
   inset the content a *second* time, silently shrinking the usable area
   by `2 * CENTRAL_PANEL_MARGIN` per axis versus what was measured. This
   is a genuinely easy step to forget — it was missed once for TriWave
   (symptom: *"still missing a dozen-odd pixels, in both directions, no
   matter how much margin I add inside the panel itself"*) and then
   missed *again* for Delay's own first `measure_panel_size` pass
   (symptom: *"roughly 12 pixels too small and too low on opening"*) —
   worth double-checking explicitly any time a new panel gets this
   treatment, not just trusting that copying `measure_panel_size`'s
   shape also copied this part. `wrapper_size_for_native` (the sibling
   path for a plugin's own native `clap.gui` size) needs the identical
   add-back, for the identical reason — check both when adding a third.
6. **A panel with an `egui::Grid` needs every pass of the probe frame.**
   `ctx.run` runs the frame again when a widget asks for a second pass,
   and a `Grid` sizes its columns on that second pass; the first comes
   out narrower. `panel_probe::probe_frame`/`measure_once` draw only the
   first pass (their closure is `FnOnce`), so the Drum Kit's pad grid
   measured 65 px short there. Measure such a panel in a `ctx.run` whose
   closure draws on every pass and keeps the last size
   (`drumkit_ui::measure_panel_size`), and test the measured size against
   a real frame's rect.

## 6. Specific egui gotchas worth remembering

- **`egui::Grid`'s default `min_col_width`** is `ui.spacing().interact_
  size.x` (~40px in this app's style), not the cell's own content
  width. A 24px icon button in a `Grid` cell silently gets padded out
  well past the `spacing()` gap you actually configured. Fix: pin
  `min_col_width` explicitly to the real content width
  (`Grid::new(...).min_col_width(24.0)`).
- **`Layout::bottom_up` measurably over-reports its own height** in
  this egui version — confirmed via a headless probe: a 20px budget
  came back reporting 30px used, a 48px budget came back as 58px (a
  fixed ~10px overshoot). This is what made `triadic_synth_ui`'s Mod/Envelope
  panes grow taller than the Osc card they were meant to match. Don't
  use `bottom_up` to bottom-align a single child; use `push_to_floor`
  (`ui/widgets/`) instead — a plain `ui.add_space(gap)` ahead of an
  ordinary top-down child, which only ever reports space actually used.
- **`bottom_up` flips add order.** If you do need it, the *last* thing
  added ends up visually lowest — write child rows in reverse of how
  you want them to read top-to-bottom (`triadic_synth_ui.rs`'s
  `bottom_up` block carries a comment on this).
- **Child `Ui`s inherit the parent's `Style` (including
  `spacing_mut().item_spacing`)** at the point `new_child`/`allocate_ui_
  with_layout` is called — set spacing on the parent *before* creating
  children that should inherit it, not after.
- **`styled_pane` returns `(egui::Rect, R)`** — the pane's own real
  outer bounding rect (background + margin) plus whatever its content
  closure returned. Read the rect back directly for measurement rather
  than re-deriving pane bounds a second way.
- **A `styled_pane`'s content `Ui` inherits the *layout direction* of
  whichever `Ui` built it — never resets to a fresh top-down default.**
  `styled_pane` builds its content via `ui.new_child(UiBuilder::new().
  max_rect(inner_rect))`, and `UiBuilder::layout`'s own doc comment says
  it plainly: "Will otherwise be inherited from the parent." Call
  `styled_pane` from inside a `ui.horizontal(|ui| { pane_a; pane_b; })`
  row (`drumkit_ui.rs`'s 3-column layout: pad grid + two side panes) and
  every widget inside that pane's own closure — title, separator, knob
  rows — silently lays out left-to-right instead of stacking, unless
  you wrap the whole closure body in `ui.vertical(|ui| { ... })` first
  to force it back. The visible symptom is distinctive: a title reads
  vertically centered next to what looks like a stray *vertical* rule
  (that's `ui.separator()` drawing itself sideways, since a horizontal-
  layout `Ui` makes a separator draw as a vertical line, not the
  horizontal one you'd expect), and multiple label+knob rows land side
  by side on one line instead of stacking as a list. `triadic_synth_
  ui.rs`'s own `styled_pane` calls already wrap every one of their
  closures in `ui.vertical` for exactly this reason (e.g. `unison_
  contents` starts with `ui.vertical(|ui| { ui.strong("Unison"); ... })`)
  — copy that shape for any new pane built from inside a horizontal row,
  don't assume a fresh child `Ui` defaults to vertical stacking.
- **Ctrl+C/Ctrl+X/Ctrl+V never arrive as `Key::C`/`X`/`V` presses.**
  `egui-winit`'s own keyboard handler (`on_keyboard_input`) recognizes
  those combinations at the raw OS-event layer and pushes `egui::Event::
  Copy`/`Cut`/`Paste(text)` instead, `return`-ing before the plain `Key`
  event would otherwise be pushed — so `ctrl && i.key_pressed(egui::
  Key::C)` (or `X`/`V`) can never be true, on any platform, no matter
  what has focus. This was a real, reported bug: the piano roll's copy/
  cut/paste shortcuts did nothing at all, silently, because they were
  written exactly that way. Detect these via `i.events.iter().any(|e|
  matches!(e, egui::Event::Copy))` (`Cut`, `Paste(_)`) instead — and if
  you're wiring a *new* clipboard-like shortcut, grep for `Key::C`/`Key::
  X`/`Key::V` first to make sure you're not repeating this. `Event::
  Paste`'s own payload is the OS text clipboard's contents; a feature
  with its own internal, non-text clipboard (the piano roll's own note
  clipboard lives in `ui.ctx()` memory) only needs the event's presence,
  not its string. A regression test for this needs to drive the real
  `ui.input()` wiring, not just the pure mutation function behind it —
  `piano_roll.rs`'s `ctrl_c_then_ctrl_v_copies_and_pastes_a_selected_
  note_through_real_input_events` runs the actual `draw_panel` through
  `egui::Context::run` with an injected `RawInput { events: vec![egui::
  Event::Copy], .. }`, since a test that only calls `paste_notes`
  directly (bypassing `ui.input()` entirely) is exactly the kind of test
  that let this bug ship unnoticed in the first place.
- **`egui::ComboBox`'s own dropdown popup hardcodes `Order::Foreground`,
  with no public override** (confirmed by reading egui's own source —
  no builder method touches it). This clashes with any dialog drawn at
  a *higher* order: `dialog_popup_with` moved to `Order::Tooltip`
  earlier this session (to win against the Mixer's own routing-cable
  painter, itself `Order::Foreground`), and a `ComboBox` nested *inside*
  one of those dialogs then rendered its own dropdown list *underneath*
  the dialog's surface instead of above it — a click meant for a
  dropdown option fell through to whatever was actually on top,
  unusable, and read as "the whole dialog closes itself" (two
  independent live reports, weeks apart: the Root note/Scale picker,
  then the Save-preset dialog's Category field). **Rule: never nest a
  plain `egui::ComboBox` inside a `dialog_popup_with` popup.** Use an
  inline `selectable_label` row or grid instead (`scale_keyboard_
  picker_button`'s own scale list, `triadic_synth_ui.rs`'s Category
  picker) — no second, separately-ordered popup surface to ever
  misorder against the dialog itself.
- **`Ui::scroll_with_delta` queues onto `PassState::scroll_delta`, a
  single value shared by *every* `ScrollArea` in the whole frame, not a
  per-`ScrollArea` channel** — confirmed by reading `scroll_area.rs`'s
  own `Prepared::end`, which unconditionally `take()`s it "to avoid
  leaking to other scroll areas." That guarantee only holds if exactly
  one `ScrollArea` reads it per frame: if the intended target contains
  *nested* child `ScrollArea`s (the Effects pane's own per-slot
  parameter-list scroller, nested inside the row's outer horizontal
  scroller), whichever one's own `end()` runs first drains the whole
  value — for a nested area, that's always the *inner* one, since it
  finishes before its own parent does. A middle-drag meant to pan the
  outer row instead silently vanished into the first slot's own
  vertical scroll (which genuinely applied it, just on the wrong axis/
  area) — the outer row never panned at all. **Fix: write directly into
  the target `ScrollArea`'s own persisted offset**
  (`egui::scroll_area::State::load`/`.store`, or its
  `.horizontal_scroll_offset()`/`.vertical_scroll_offset()` builder
  methods) instead of `scroll_with_delta`, any time a nested
  `ScrollArea` is anywhere in play.
- **`Response::dragged()`/`.drag_started()`, and `is_pointer_button_
  down_on()` alongside them, are button-agnostic by default** — the
  `dragged`/`drag_started` doc comments say so plainly ("to find out
  which button(s), use `dragged_by`"), and `is_pointer_button_down_on`
  doesn't even have a "_by" sibling to reach for. Easy to forget either
  way, since a widget's *primary*-button behavior is usually the only
  thing exercised during development. This produced four independent,
  live-reported bugs in one session, once the pattern was recognized it
  kept turning up: a Filters & Effects slot picked up and reordered on
  a *middle*-mouse pan gesture, a Tracks-pane clip did the same, then
  the track reorder handle, then the name-button long-press-to-rename
  check (which needed the primary button's own global down-state as a
  stand-in, since no `_by` variant exists to check against directly).
  **Rule: any drag- or press-classification code sitting in a screen
  area that also has a middle-mouse pan gesture must scope every
  `.dragged()`/`.drag_started()`/`is_pointer_button_down_on()` call to
  the primary button explicitly** — scoping only the cursor-icon check,
  or only the drag-start memory write, and missing a later plain
  `.dragged()` read of the same gesture, leaves the bug half-fixed.
- **Two silent repaint loops.** (a) Every `send_viewport_cmd`/
  `send_viewport_cmd_to` also requests an immediate repaint of that
  viewport, so a command sent every frame (the main window's `Title`,
  a wrapper's `Visible`) keeps the whole app repainting at the
  display's full rate, 240 Hz on Bram's laptop, forever. Send a
  viewport command only when its value changes (`sent_window_title`,
  `instrument_window_visible_sent`). (b) `request_repaint_after(d)`
  is brought forward by the viewport's predicted frame time (about
  17 ms), so any `d` below that is an immediate repaint: the plugin
  wrapper's old fixed 16 ms "service the timers" request was a loop at
  the display rate. For a frame at a real time, add `predicted_dt`
  back (`effects_ui::repaint_delay_for`). To find what keeps a window
  repainting, `ctx.repaint_causes()` names the file and line of every
  request (only those; a viewport command's shows egui's own
  `context.rs`).

## 7. Reuse before building — the standing rule

Per the user's own explicit instruction pattern this session ("first
check what you can reuse, make that part of our library or
functionality, and then start building") and the saved memory rule
"grep the modeled-after panel + `widgets/`/`timeline.rs` first;
extract, don't reimplement":

- Before writing a new panel (a new plugin's GUI, a new effect), grep
  the panel it's visually modeled after (usually `triadic_synth_ui.rs`, the
  most mature one) and `ui/widgets/` for anything already built —
  `styled_pane`, `pill_button`/`control_pill_row` (`pill_row` for a plain
  lit-index row), `knob_ui`/`labeled_knob_
  control_sized`, `push_to_floor`, `KnobSize`/`KnobFormat`. Don't
  hand-roll a second gradient box, a second pill toggle, a second knob
  painter.
- If a widget/behavior is genuinely needed by a *second* panel and
  currently lives private inside the first panel's own file, that's the
  trigger to **extract it into `widgets/`** (as `pub(crate)`), not
  copy-paste it. This happened concretely: `styled_pane`/`pill_button`/
  `control_pill_row`/`right_aligned_knob`/`push_to_floor` and their spacing
  constants were pulled out of `triadic_synth_ui.rs` into `widgets/`
  specifically so `delay_ui.rs` could reuse them instead of duplicating.
- Same principle one level up: a genuinely reusable *DSP* building
  block (not just UI) gets its own small crate under `crates/`, not a
  module living inside one plugin. `crates/mix_law` (the dry/wet
  "spillover" blend law) exists as its own crate specifically so *the
  next* effect's Mix knob reuses the identical curve instead of a
  second hand-rolled crossfade — same shape as `crates/biquad`/
  `crates/resampling`/`crates/clap_abi`.
- A widget/behavior shared by more than one panel belongs in a shared
  function — this is also stated directly in `CLAUDE.md`'s own
  "Established conventions" section; it isn't new guidance, just
  repeatedly the actual mistake to avoid.

- **A popup that picks one item goes through `widgets::picker_popup`**,
  never a bare `popup_below_widget`: the bare popup draws its items as
  framed grey buttons ("many grey pills"), while an egui *menu* draws
  flat full-width entries — the look the user liked on the "Change
  Instrument" submenu. `picker_popup` applies egui's own (private) menu
  style inside a `popup_below_widget`, so "+ Add", the effect
  chain's "+" and an Automation track's connect list all read the same.
- **Buttons, toggles, dropdowns and input fields are the DAW look's widgets**, never
  stock egui ones: lesson 25 has which widget for which job and the audit tests.
- **A tab row is `widgets::tab_strip`**, one call per row (never a tab
  button per tab: the baseline is the strip's).
  The Parametric EQ's "Display: Curve / Histogram / Heatmap" row stays
  `selectable_label`s on purpose: it is a view switch inside the
  analyzer's toolbar, beside its toggles, with no content pane opening
  under it for a tab to join.
- **A widget that is off is inactive, not disabled** (Bram, 2026-10-18):
  `widgets::widget_state_scope(ui, WidgetState::active_if(..), ..)`, or
  `titled_pane_in_state` for a whole pane, never `add_enabled_ui` (a test forbids it; escape `// not inactive: <why>`; `widget_state_scope_why` puts a reason on the cover), whose
  fade dims every colour toward the background. Inactive is exactly a
  bypassed effect slot's look (`inactive_look`, which `effects_ui::slot_look`
  also reads): the accent in `selection.bg_fill` becomes the text colour
  (knob arcs, curves), every text the weak grey
  (`override_text_color`, which also dims the knob outline), a heading's
  title that grey and its rule the pane-border grey. Beyond the slot's
  look, a pane's left edge is `InactiveLook::edge` (the pane fill a tad
  lighter), a selected pill that grey with the plain text grey, an
  unselected one `InactiveLook::pill` (the pane a little darker, not the
  black `extreme_bg_color`), so nothing inert stands out. The scope covers its
  content with one click-and-drag area, so nothing in it is clicked,
  dragged or hovered; a widget reading raw `ui.input` asks
  `takes_raw_input` (the knob's right-click does). The cover's id is the
  scope's `unique_id`: `ui.id()` is the same for sibling scopes, and two
  covers sharing it clash and let clicks through. Inactive today: the
  Compressor's Sidechain pane without a source, the EQ's Gain knob for a
  band type without gain, the Recorder's action buttons and punch
  beats while they can't act, the Drum Kit's next-choke-group square
  until it can start a group, and the Luthier's unplaced string pills,
  its "-"/"+" at the fewest/most, a greyed pane's per-string rows and
  the Top view's full chips, and the Sampler's envelope cluster (Envelope
  off), Root (Key track off) and loop controls and markers (Loop Off).
- **Every pill, button or toggle is painted by one core**, `widgets::pill_core`, in one
  of two `PillStyle`s (DAW chrome, plugin PANEL): lesson 25.
- **A step row's gestures are fixed, the one exception to the control scheme**
  (`widgets::step_row`, the Schrittmacher and the Groovebox): Shift + drag is a step's
  pitch (up/down) or pan (left/right), Shift + click resets both, whatever the scheme's
  modifiers mean elsewhere, because a step has no fine mode, copy or selection for them to
  mean. The Controls dialog's `describe` does not cover them; the Groovebox's F1 list
  names them as fixed.
- **Every audio-frequency knob uses `KnobFormat::Frequency`**, never
  `Raw { suffix: " Hz" }`: equal rotation per octave (20 Hz..20 kHz is
  ten octaves at a tenth of a turn each), Hz/kHz display, "2.5k" typed
  entry. A linear Hz knob spends 99% of its travel above 200 Hz. Rates
  (LFO/Mod Rate, sub-audio) and percent "damping amounts" aren't
  frequency selectors and stay as they are.

## 8. Testing discipline for UI/layout code

- **Prefer a pure-function extraction over a pixel-integration test**
  when the thing being verified is really arithmetic (e.g. "Character's
  width = Time+Feedback+gap"). `delay_ui::row_two_widths` exists
  specifically so the column-alignment math has a direct, deterministic
  unit test instead of a brittle test that re-lays-out the whole panel
  and measures pixels — and so a future change to that arithmetic can't
  accidentally test against its own (possibly wrong) re-derivation
  inside the test.
- **A regression test that simulates dragging should reuse the *same*
  `egui::Context` across multiple `ctx.run` calls** if it needs to prove
  state survives between frames (e.g. the continuous-position memory
  test) — a fresh `Context::default()` per iteration has empty memory
  each time and can't catch a frame-to-frame regression.
- **When you change a parameter's default value, immediately re-run the
  full test suite, not just the file you touched.** Changing `PARAM_
  SYNC`'s default from `0.0` to `1.0` silently broke four *existing*
  tests that set `PARAM_TIME_L_MS` without also setting `PARAM_SYNC`,
  because they'd been implicitly relying on the old default to mean
  Free mode. This class of bug is invisible from reading the diff of
  the file you actually changed.
- **Distinguish a wrong test from a wrong product** before "fixing"
  either. `mix_at_50_percent_...` initially asserted an absolute
  `wet_peak > 0.9` and measured `0.68803144` — this looked like a
  mix-law bug but was actually correct, physically-real filter smearing
  of a broadband impulse through the (wide-open, but still real)
  Low Cut/High Cut chain. The fix was comparing the 50% peak
  *relative to* the 0%/100% extremes (which share the identical filter
  chain), not lowering the threshold or "fixing" the DSP. When a test
  fails, ask whether the *expectation* or the *implementation* is wrong
  before changing either.
- **`cargo build --quiet && cargo test --quiet && cargo clippy --quiet
  --all-targets` clean, plus a runtime smoke test, is the actual
  definition of "done"** for any change in this codebase (`CLAUDE.md`'s
  own stated convention) — not "it compiles" and not "the specific test
  I was thinking about passes." A layout bug, an id-collision bug, and
  a stale-default bug were all things that passed a narrow check and
  failed a broad one.
- **A test that needs a modifier key (Shift/Ctrl/Alt) held during a
  simulated click must set it on `egui::RawInput`'s own top-level
  `modifiers` field, not (only) on the individual `Event::PointerButton`/
  `Event::Key`'s own `modifiers` field.** `ui.input(|i| i.modifiers)`
  reads the top-level one; a per-event `modifiers` is that event's own
  record and isn't what a widget's interaction code actually checks. A
  shift-click test that only set the event's own field silently read as
  a *plain* click every time — `drumkit_ui.rs`'s `pad_rename_tests`
  caught this only because its "plain click must not rename" negative
  test would otherwise have passed for the wrong reason (clicks not
  registering as shift-clicks at all, not "correctly ignored").
- **A simulated click (press then release) needs its press and release
  on two separate `ctx.run` frames, not both `Event::PointerButton`s in
  one `RawInput.events` list.** A same-frame press+release does not
  reliably produce `Response::clicked() == true` in this egui version;
  splitting them into consecutive frames (matching how a real gesture
  actually arrives) does.
- **Testing a channel-wide state change (a CC/pitch-bend-style value,
  not per-note) needs two separately-configured track instances, not
  two sequential renders on one.** A single voice's own phase/envelope
  keeps evolving between `render_for_test` calls on the same track, so
  two sequential blocks will differ from each other regardless of
  whether the state change under test does anything at all — a test
  shaped to pass even if the feature were never wired up, proving
  nothing. `triadic_synth_mod_wheel_toggle_scales_modulation_by_the_
  wheel` (`app_tracks.rs`) configures two identical fresh notes on two
  separate track instances, differing only in the one CC value under
  test, *before* either one's first render — isolating the one real
  variable. The same reasoning applies to any plugin-wide (not
  per-voice) state: pitch bend, mod wheel, aftertouch, sustain pedal.

## 10. Quick checklist for a new plugin's dedicated GUI panel

1. Grep the most similar existing panel (usually `triadic_synth_ui.rs`) and
   `ui/widgets/` first — reuse `styled_pane`, `control_pill_row`, `knob_ui`/
   `labeled_knob_control_sized`, `KnobSize`/`KnobFormat` rather than
   reinventing them.
2. For every knob/label width, measure the real text first (headless
   `layout_no_wrap` probe) before picking a `width_factor` constant;
   leave the measured number in a comment.
3. Never pair `right_to_left`/`Align::Center` layouts with a content-
   sized (`fixed_width: None`) parent — use `labeled_knob_control_sized`
   or an equivalent self-bounding `allocate_ui_with_layout` pattern.
4. Any invisible same-frame measurement probe gets its own salt offset
   (`PROBE_SALT`-style), never the real draw's own salt.
5. If a knob needs to look continuous but write a quantized value, keep
   the continuous position in `ui.memory()` and only round the
   *derived* value written to the model — never round the value fed
   back into the knob itself.
6. Size the wrapper window from the panel's own real, measured layout
   (`measure_panel_size`, `OnceLock`-cached, `+4px` safety margin) —
   not a hand-typed guess — wired into `effects_ui.rs`'s size `if`/
   `else` chain.
7. Lay it out to Bram's taste from the first draft (section 23): rows edge to
   edge with the main display, panes in a row one height and none resizing
   with a mode (a pane with its own on/off puts the switch in the heading:
   `titled_pane_with_switch`), matching knobs in matching columns, pills that hug their
   labels, no control he would rarely touch.
8. Before calling it done: `cargo build --quiet`, `cargo test --quiet`,
   `cargo clippy --quiet --all-targets`, and a redirected `SLIMPHONIC_SMOKE=1 timeout 30
   cargo run --release --quiet` smoke test, all clean.

## 14. When a fix is "still broken" — the next report is new evidence, not a restatement

From the Delay Sync-mode "spring effect" distortion — two real,
independently-valid fixes landed and were *kept*, and neither was the
actual bug.

- Rate-limiting the Sync-mode time smoother's slew and compensating
  Drive's makeup gain were both genuine, correct fixes for real,
  separate issues — but the user's very next report ("Sorry, still
  broken... it seems to be only there if the GUI is shown; then small
  'spring effect' distortions become audible") proved neither was the
  root cause of the distortion they'd originally reported. **Don't
  read a "still broken" after a real fix as proof the fix was wrong —
  read the user's new, more specific wording as new diagnostic
  evidence and keep investigating.** The precise phrases here — "only
  if I move the knobs," later refined to "only if the GUI is shown" —
  were what actually pinned the bug down; a vaguer restatement would
  have been much harder to act on.
- **The actual bug**: `delay_ui.rs`'s invisible size-measurement probe
  (see section 5's own "measure, don't guess" pattern) was handed the
  *real*, audio-thread-shared `EffectControl` slice instead of the
  existing `probe_controls()` synthetic fixture. Because the Sync-mode
  Time knob keeps a persistent, `ui.memory()`-cached "raw" position
  (section 4's continuous-vs-quantized pattern, deliberately never
  re-synced after its first seed), the probe's own *separately-salted*
  copy of that cache froze at whatever value existed on the panel's
  very first draw — and then wrote that stale value back into the
  *real* shared atomic on every single subsequent frame, immediately
  before the real draw pass (later in the same frame) corrected it
  back. Net effect: a continuous, sub-frame flicker on a real,
  audio-thread-read parameter — audible as periodic zipper noise, only
  while the panel was actually open, invisible to any single-frame
  screenshot or synchronous test. This matches the user's report
  exactly once you already know the mechanism, and not remotely
  obviously beforehand.
- **Rule going forward: a measurement probe must never be handed real,
  live model/shared state — always a throwaway/synthetic fixture
  (`probe_controls()`-style), even when the probe "only measures
  size" and looks read-only.** A probe can still mutate real state as
  a side effect of drawing widgets that happen to cache something in
  `ui.memory()`, purely because it was handed the real data to draw in
  the first place. Any panel using the section-5 probe pattern is
  worth a quick grep for this specifically: does the probe call site
  pass `c` (real controls) or a fixture?
- **This class of bug is real but not worth chasing with a new
  regression test.** It's only observable via GUI-open, timing-
  dependent behavior between two draw passes in one frame — no
  single-frame unit test can see it. Once the fix makes the probe
  provably have *zero* access to the real shared state (no
  `Arc<AtomicF32>` in scope at all, not just "currently unused"), that
  is the correctness proof; don't invent a fragile timing-based test
  to "cover" it.

## 16. A method call inside the Tracks pane's row loop (`ui/tracks.rs`, `ui/tracks/row.rs`) always needs the whole `&mut self`, even when a field write right next to it doesn't

The Tracks pane's row loop (`for (i, track) in self.tracks.iter_mut().
enumerate() { ... }`) holds a live mutable borrow of `self.tracks` for
the whole loop body. Rust 2021's disjoint closure capture lets a
closure *literal* inside that body — `|| { self.some_field =
Some(i); ... }`, passed straight to `draw_track_context_menu` — borrow
only the specific `self` fields it writes, which don't overlap `self.tracks` and so compile fine
right next to `track: &mut Track` from the same loop. A *method* call
written the same way — `self.refresh_input_sources()` — does not get
this treatment: a method always needs `&mut self` as a whole, which
conflicts with the loop's own borrow of `self.tracks` regardless of
what the method's body actually touches. The fix used throughout this
pane already (the deferred `TracksPaneActions` in
`ui/tracks/actions.rs`): never call a `&mut self` method from inside
the row loop; set a plain local flag/`Option` instead and apply it in
one pass after the loop ends. Recognize the error by its shape, not
just its text: `cannot borrow *self as mutable more than once at a
time`, with the *first* borrow pointing at the `for` loop's own `.iter_
mut()` and the *second* at a method call several hundred lines lower,
inside what looks like an ordinary closure. Swapping the method call
for a direct field write, if the method is a one-liner, also works,
but only if every field it reads/writes is truly disjoint from
`self.tracks` — the deferred-flag pattern is the safe default.

## 17. A bare `return` inside the per-row closure skips the rest of that row's own UI, not just the current `if`

While adding the automation lane's point-drag priority check (Part B of
`20260919.WaveformLodAndInlineAutomation`) to the `lane_response.drag_
started()` block, an early draft short-circuited the "priority 1 already
won, skip the generic edge/body classifier" case with a bare `return;`
inside that `if`. It compiled fine — the surrounding code is itself a
closure body (the per-row rendering closure passed to whatever lays out
one track's row), so `return` is perfectly legal Rust there — but its
effect is to bail out of the *entire rest of that row*: `draw_lane`, the
live-take overlay, everything after the drag-handling block for that
track, silently never runs for the row where the drag started. Nothing
panics and nothing warns; the symptom would have been "the row you're
dragging on flickers/vanishes mid-drag," easy to misdiagnose as an egui
layout or state bug rather than stray control flow. The fix: never
`return` out of a mid-row conditional to skip "the rest of this branch"
— wrap the code that should still run in its own `if`/`else` (as
`ui/tracks.rs`'s `drag_started` handling now does: `if point_press.is_
none() { /* generic classifier */ } else { /* just record no resize
state */ }`) so control always falls back out to the row's own
remaining code.

## 19. A drag that starts on a click-only widget goes to the drag-sensing widget under it

egui gives a drag to whatever widget under the press senses drags. A
button that senses only clicks (Mute, Solo) does not stop it: once the
track row's background was made drag-sensing (so a track drags by its
body, grouping chunk 1b), a drag that began on Mute moved the whole
track. When you make a large area drag-sensing, give every click-only
control on top of it its own drag sense and ignore the drag there (the
"drag guard" on Mute/Solo in `ui/tracks/row.rs`), and test it with a
real drag (`a_drag_starting_on_mute_does_not_move_the_track`). The same
rule makes the name button carry its own drag sense: that way its
drag is never read as a click, so it never starts a rename.

## 20. Text, glyphs, scroll ids and drags: lessons from the 2026-10-09 visual pass

**Measure with `fonts::context()`.** A headless `egui::Context::default()`
measures egui's own face at its own sizes, and a glyph's advance snaps to
a whole physical pixel, so the same text is a few points wider at 1.5
than at 1.0. `fonts::context()` has the app's fonts and text sizes at the
window's scale (`set_probe_pixels_per_point`, set every frame), so panel
probes, width tests and `wrapper_window_size` inputs see what the window
will draw. The wrapper sizes (W14) and the Luthier panel budget were each
wrong until their probes ran in it.

**The breathing-room rule.** The face is tight, so every tab, pill and
button adds `fonts::text_breathing_room` (two measured spaces) either
side of its label *on top of* its own padding; egui buttons get it
through `sync_button_padding`, which sets `spacing.button_padding`. Tabs
may squeeze to one space at narrow widths, no further. Never type a
pixel padding for a label: use the measured value.

**Glyphs come from `ui/icons.rs` only.** One named `&str` constant per
glyph; `every_icon_renders_with_the_apps_fonts` checks each against
`fonts::font_definitions()` (a missing glyph draws as a box, as undo/redo
and the folds once did), and `no_glyph_literal_outside_icons_rs` fails if
another file in `src/ui` spells one. To add one: pick a character the
fonts have (run the test), add the constant with a one-line doc of where
it is used, use it at the site. A symbol that is not a text glyph is
painted, like `paint_metronome`, `paint_power` and `paint_broom`; inside a
text label it goes over an em-space slot constant (`BROOM_SLOT`,
`KEYBOARD_SLOT`). A new line-art glyph draws with `icons::line_art_stroke`
(0.075 of its side): Bram found the power symbol's first 0.1 too heavy.

**A `ScrollArea`'s persisted id is not its salt.** `id_salt(x)` wraps `x`
in `egui::Id::new` before `ui.make_persistent_id`, so code that reads or
writes the area's state by id (the effects row's middle-drag pan) must do
`ui.make_persistent_id(egui::Id::new(salt))`; using the raw salt finds
nothing and the offset snaps back every frame. Test it by driving the
gesture over several frames and asserting the offset.

**A drag cannot start in a secondary OS viewport.** X11's implicit grab
keeps the pointer events with the window that got the press, and egui's
drag threshold needs motion across frames, so a draggable placed in a
second viewport (the Web inspector) never starts. Put draggables in the
main window (the Web tab's per-plugin chips sit under the row for this
reason).

## 21. Editor windows for model objects: lessons from the Schrittmacher (G2/G4)

**`ui.min_rect()` under a `CentralPanel` is the whole panel.** A probe
that draws a panel and reads `ui.min_rect()` gets the window's panel
rect, not the content's, and sizes the window to itself forever. Draw
the content in a scoped child and measure that: `PanelOutput.size`
carries the scope's rect, and the window sizes from it (section 5).

**A panel drawn in a viewport loop that holds `iter_mut()` on the
library cannot touch `self`.** The generator editor is drawn while
`midi_library.iter_mut()` is borrowed, and `push_app_undo` snapshots
that same library. Section 16's rule applies to editor windows too: the
panel returns deferred edits (`GeneratorEdit`, each carrying the whole
new value so two changes in one frame compose) and
`apply_generator_edits` applies them after the loop. The Schrittmacher's "Bake MIDI" (right end of the action row, aligned to the rows pane width of the previous frame) is such an edit (`bake`); its note names go through `note_name_in_key` with `KeyboardLayout::note_key()` (`GeneratorPanelCtx.note_key`), as the piano roll's do: sharps unless the picker's "Note names: By key" is chosen.

**The LFO editor is the same shape, for an automation clip** (`lfo_macher_ui.rs`):
`draw_automation_editor_windows` sends a generated clip to `lfo_macher_ui::window_body`
instead of the points editor, the panel returns `LfoEdit`s and the history step, and
`apply_lfo_window_output` applies them after the loop. Its knobs are not
`EffectControl`s, so `float_knob`/`int_knob` read and return a value and
`track_gesture` is called **every frame of a widget, changed or not**: the remembered
"a drag's undo step is open" flag must end with the drag, or the next drag's first
change reads as a `Continue` and folds into the last step. The example-run view
classifies a press from `pointer.press_origin()` (the pointer has moved on by
`drag_started`), draws the render as a polyline (a dense render through
`paint_curve` would be thousands of dots) and keeps its zoom in egui memory, fitted until
the user zooms. Tests find knobs by the rect each records (`test_geometry`), not by
guessing where a label's column puts them. Its panes share one height: each reports the
height its content needs (the cursor, since `titled_pane` stretches the min rect to
`min_height`) and the next frame gives all of them the largest, so the row also shrinks
back. A fade knob is `nested_knob_ui` (the AHDSR Attack's shape: the length on the outer
ring, the tension a small knob on top); a test grabs the ring off-centre, since the
centre is the inner knob.

**A lane draws a clip's curve with `automation_ui::curve_polyline`**: one polyline of the
visible stretch, straight segments as their two ends, folded to each pixel column's
first, lowest, highest and last point. Drawing every segment as its own
`segment_screen_points` shape (25 vertices each) cost about 225,000 vertices a frame
for one dense LFO clip.

**An integer knob keeps its raw float in egui memory or it never
moves.** Length, Velocity and Offset knobs take whole numbers; feeding
the rounded value back each frame re-seeds the drag from the snapped
value and the knob sits still. Section 4 again: the raw position lives
in `ui.memory`, the model gets the rounded one.

**`EditHistory` stores the state before an edit.** Push it on the
gesture's press edge (`GestureEdge::Begin`), not on every frame, and
fold the drag's later frames (`Continue`) into the open app-undo step
with `within_last_undo_step`; a click, menu action or preset load is
one `Instant` edit. Undo and redo apply their result through a setter
that does not push the history again.

**A temp file name shared between parallel tests is a flaky test.** G0's
Browser tests each wrote the same wav name in the temp dir; a parallel
run deleted another test's file mid-read. Every test that writes a file
owns a unique name (or a directory of its own).

## 22. Dynamics-style panels: lessons from the Transient Shaper

**The dynamics panels' measure helper assumes a 150 px top row.**
`measure_dynamics_panel` sizes a panel around `DYNAMICS_TOP_ROW_HEIGHT`
(150 px). A panel whose top is a scrolling scope over several panes does
not fit that shape; it measures itself with its own probe
(`invisible_probe` plus `measure_once`) instead of bending the shared
constant, and a test checks the probe's controls against the real
plugin.

**A GUI scope gets exact audio-thread values from a per-block ring on
`PluginReadouts`, with one packed atomic per slot and no lock.** The
audio thread writes the block's applied gain into slot `head % N` and
then advances `head`; the GUI reads `head`, copies the slots, and
re-reads `head` to drop any slot the audio thread lapped meanwhile
(`gain_trace`). The value is the plugin's own number, not a second
detector run on the GUI side that would lag the audio.

## 23. Bram's taste in editor panels: lessons from four LFO-macher rounds

The LFO-macher editor (`lfo_macher_ui.rs`) took four rounds of Bram's corrections
(2026-10-25). Each rule below is one he asked for; build a new panel to them from the
first draft. `lfo_macher_ui.rs` has the code for each.

**One grid, edge to edge.** Every row of the panel is exactly as wide as its widest
element (the main display): a strip of thumbnails stretches its buttons to that width,
and a row of panes ends on the display's right edge, the last pane taking whatever is
left (`pane_row`: `row_left + VIEW_SIZE.x - cursor`). Measure it; the first LFO row
overhung by 94 px and nobody saw it until Bram asked. Win room by tightening pills and
columns, never by letting a pane spill.

**Panes in a row share one height, and no pane changes height when a mode does.** The
tallest pane sets the height of all of them (`equal_pane` reports what its content
needs from the cursor; `pane_row` hands the largest to every pane next frame). Space
that only some modes use stays reserved: when another shape is picked, the Custom
curve's canvas is drawn as its bare outline in the grid grey, not hidden. Give spare
height to the element that can use it, ending on a line another pane already draws (the
canvas ends level with the Down pill: `level_floor`).

**Line things up across panes.** Matching pairs of knobs in neighbouring panes sit in
the same column widths (`knob_pair_columns`: Centre and Depth stand exactly as Rate and
Phase do). A knob under a pill is centred on that pill; a column of option pills stacks
under its knobs, centred, not beside them. The preset bar does the same over the Drum Kit's pads: Init, Load, the
arrow pair and Save one pad wide each, a pad's gap apart (`BAR_CELL`, `BAR_GAP`), on
every panel. Test the geometry (`test_geometry` rects), not the pixels.

**Pills hug their labels.** A choice pill is its widest label plus a few pixels
(`pill_width_tight`, or label + 4 px a side when a row must fit); equal widths within a
row, so the rows of a pill grid line up with whatever is drawn under them.

**Fewer controls.** Bram removes what he would rarely touch: no undo/redo buttons in an
editor window (Ctrl+Z / Ctrl+Y are enough, `undo_redo_key_request`); no button whose
effect another control already gives (Invert is Phase at 180°); no separate "New seed"
when the click that picks a random shape can draw one. Hide a dropped knob's call, keep
its code (`shape_detail_knobs`, `#[allow(dead_code)]` with the reason) in case it comes
back.

**Time-length knobs are big knobs with their curve on top.** A length that has a shape
(a fade, an attack) is an L knob with its tension as an S knob nested in its centre
(`nested_knob_ui`, the AHDSR Attack's look), on a row with its label on the left and
the knob flush right. Lengths are continuous with fine musical steps (eighths of a bar,
0 to 8 bars), shown without trailing zeros ("2.375 bars", "1 bar"), the unrounded
position kept in egui memory (lesson 4).

**Tension feels like an amount of push.** A positive tension makes a fade arrive early
(swell in fast, hold out late); dragging a curve upward raises it. Bram turned the first
version around because it read backwards.

**Displays: a quiet grid, the wave in front.** In a curve view the 50 % line is as bright
as a bar line; a baseline that has moved off its default (the centre off 50 for
Bipolar, the floor off 0 for Up, the ceiling off 100 for Down) gets a fainter line of its
own. Every other grid line is the beat grid's grey (`paint_grid_line`), never the
accent: the accent belongs to what can be grabbed (the fade envelopes), drawn on the
side of the wave that moves (the bottom for Down). A preset thumbnail shows a few cycles
of its own rate (`THUMB_BEATS` per preset), not one span for all: a fast LFO over four
bars is a solid block.

**A "nothing changed" report: check the binary first.** Bram's round-3 screenshot showed
round 1. Both binaries in the main checkout were older than the merge. Compare
`ls -l target/{debug,release}/slimphonic` with the commit time before you debug the
code.

## 25. The DAW look: one primitive, two families

Bram, 2026-10-28: the app never shows an egui default widget. Every button, toggle,
dropdown and field is ours, built on one primitive, and a test fails on a stray stock one.

**Which widget.**

| Need | Use |
|---|---|
| DAW button | `pill_button` (`pill_button_enabled` when it can be disabled); `pill` for a custom size, `pill_painted` for a glyph |
| DAW toggle | `pill_toggle`, or `daw_toggle_button` (Mute/Solo style) |
| Dropdown | `widgets::dropdown(ui, id, DropdownOpts, add)`, never `egui::ComboBox` |
| Text or number field | wrap it in `widgets::flat_field` |
| Menu entry (context menu, `menu_button`, `picker_popup`) | stays a flat egui entry, marked `// not a pill: <why>` |
| Plugin-panel button or toggle | `button_pill` / `toggle_pill` / `pill_button_lit` (`control_pills` for a stepped param) |

**Two families, one primitive.** `widgets::pill_core` (`buttons.rs`) paints every pill.
`PillStyle::DAW` is the chrome: the theme's inactive fill, an accent wash on
hover, the label lights on hover, white label on the accent when on. `PillStyle::PANEL` is
the plugin panels: `extreme_bg_color` base, `theme::muted_accent` hover,
`PillLit::Bright` as a third state, grey and inert inside an inactive `widget_state_scope`.
`PillStyle::TRACK` is only a Tracks row's name pill (`draw_track_name_button`): the DAW
shape and hover, bare while off so the row's tint shows, lit in the track's colour with the
clip-text label; "+ Add" under the last track is a DAW `pill_sized` as tall, as wide as
its label. Every style has the one corner radius, `PILL_ROUNDING` (3), the same as a
`flat_field`'s, and a face is egui's own anti-aliased rounded rect with the rich look's
gradient as a translucent tint on top (`look::fill_rect`), never an outline: a 1 px outline
once cut the corner dots to a third of a text field's. Do not unify the styles; do not
add a fourth.

**The hover rule.** Hover draws a square in the hovered-stroke colour behind the rounded
face, so only the four corner dots show. No outlines, ever. The square is exactly the face's
rect: any bigger and it pops out behind the face as a visible frame; any smaller and the
corners vanish. Dropdowns and flat fields draw the same hover.

**Accent rules.** The DAW accent means "on" (a lit toggle, a selected pill). Red is only for
record, arm and mute. Hover is a faint wash of the accent, never a fill of its own colour.

**Dialog buttons in the Top menu** (Audio, Controls, MIDI, Links) share one width,
`top_menu_button_width` (`top_bar.rs`), measured from the widest label; a new one joins the
list there rather than sizing itself.

**A new widget kind** is built on `pill_core` (a button-like face) or `flat_field` (an
input), and added to the audit. Never copy a painter or fill your own rect: that is what
`no_second_pill_painter` finds.

**What the audit catches.** `ui/button_audit.rs`: `no_bare_button_in_the_daw_chrome` (a stock
`ui.button` / `egui::Button` outside a menu entry or a listed plugin-panel file) and
`no_second_pill_painter` (a pill-like rect fill outside `pill_core`). `popups.rs`:
`every_dropdown_is_flat` and `every_text_field_goes_through_flat_field`. A deliberate
exception carries `// not a pill: <why>` on its line or one of the three above; the
panel-only files are listed by name in the audit. `every_pill_is_borderless` holds each
panel to no outline.

## Selection visuals

A selected clip or note is outlined 1 px in `palette().selection_stroke` (the brightest
grey, the clip-text tone); a selected note, its velocity bar and the selected EQ band
fill with `selection_fill` (the five note lanes' bars too). There is no yellow `selected_note` any more. The Tracks
ruler's clip-range band is `daw_accent` at 0.35.
