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
| `ui/audio_input_ui.rs` | The Recording track's input dialog: source and channel picking, the "From tracks" section (roped tracks with Mono/Stereo, "Connect a track:" for new ropes), arm mode. |
| `ui/audio_load.rs` | Engine busy/calm state from the CPU light's load, published per frame so scopes can ease off. |
| `ui/button_audit.rs` | Test-only: a source grep keeping the DAW chrome on the one pill primitive; a stock egui button is allowed only as a menu entry or in a plugin panel. |
| `ui/automation_targets_ui.rs` | The Automation track's targets dialog: an Element > Plugin > Parameter tree and the current targets. |
| `ui/automation_ui.rs` | The automation clip editor window: toolbar with the mode dropdown, ruler, the profile's value grid, point and line editing. |
| `ui/automation_ui/mode_tests.rs` | Test-only: the clip editor's mode dropdown through real frames: what it offers per placement, the shape kept, the untouched clip's move to neutral, the editor's undo of the mode. |
| `ui/controls_ui.rs` | The Controls dialog (Top menu, beside Audio): the preset row and the five control-scheme choices, every pick through `controls.rs`'s setters, installed and saved at once; `capitalized` for `describe` phrases in sentences. |
| `ui/compressor_ui.rs` | Slim Compressor's dedicated editor panel: graph as wide as the Compress pane, with a live level dot and the "auto +x.x dB" makeup (`DynamicsGraph::show_level_dot`/`show_makeup`, off for Gate and Limiter); a slower overlay drawing input (one filled area, `filled_area_mesh`) and output (a line) as peak level per column, the input aligned through the latency, and the gain in the accent, all on one 0..-48 dB axis, each a 3-point-smoothed polyline; columns are binned on the tap's absolute frame stamps (`amplitude_columns`), so a column's level never changes as it scrolls, only its x (`WaveformOverlay::amplitude`; Gate, Limiter and Saturation keep waveforms); panes Compress, Envelope, Sidechain (inactive without a source, `titled_pane_in_state`; Ignore Bass is the standard `toggle_pill`), Output. |
| `ui/delay_ui.rs` | The Delay's dedicated editor panel (one row: Time, Character (cuts left, Character list right), Feedback, OUT (headed Ducking list left, Mix right), the Reverb's duck formats shared); the Time knob is `widgets::rate_control` through two `EffectControl`s, the Free/Sync pills sized to their labels. |
| `ui/drumkit_ui.rs` | The Drum Kit's editor panel: a 4x4 pad grid coloured by choke group, showing the kit's first 16 pads whatever keys they play on (`pad_names`, `pad_note`); the choke picker offers at most five groups (`PICKER_CHOKE_GROUPS`, one row; the engine keeps every group a kit carries); the SFZ/IDF importer. |
| `ui/drumkit_ui/sfz_import.rs` | An SFZ instrument as Drum Kit pads (`kit_pads`): one pad per key the kit uses, each region on it one layer with its controller modulations evaluated at their starting values; pure. |
| `ui/groovebox_ui.rs` | The Slim Groovebox's panel: a header row (the baked clip's Name, defaulting to the track's, `Groovebox::name`; no undo/redo of its own: the wrapper bar's pair, through `app_groovebox::take_window_step`; the kit bus's Glue, Transients and Warmth knobs right, unlabelled), the kit preset bar, Length, slots A..D, then one Schrittmacher-high row per pad (pad, Vol/Pan/Tune/Choke knobs, the Mode dropdown (one width, from its widest entry); Len/Offs/Vel; the steps; the row menu (a Fill label over 2 / 3 / 4 / 6, nudge, randomize, copy, paste, clear); every step a sixteenth); edits a working copy of `Track::groovebox` and hands it back with its gesture; refits the window per rows and Length, never shorter than six rows (`window_content_size` over `measure_panel_size`, cached per shape, sent only on a change: per instance, not a `OnceLock`). The window's Ctrl+Z undoes its newest edit, a knob (its parameter undo) or a step (app undo), in order (`app_groovebox::UndoLanes`); Space plays the pattern (`app_groovebox_play.rs`; the track's placed clips are silent and drawn dimmed while it runs); Bake MIDI places the slot as a clip where the pattern sits and moves the playhead to its end; picking Env in the Mode dropdown opens the pad's envelope over its sample; a sample dropped on the row under the last one loads onto the next pad (its row then shows); a step drag shows what it sets beside the pointer (`StepRowResponse::drag_readout`); F1 lists the keys. Dispatched as `BundledInstrumentKind::Groovebox`; its pads take drops as the Drum Kit's do. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/groovebox_ui/tests.rs` | Test-only: the Groovebox panel through real pointer input and app undo. |
| `ui/editor_profile.rs` | The automation editor's value axis chosen by the clip's domain and mode (`EditorProfile`: knob percent, Add (-50..+50 %) and factor views, tempo BPM on 40..300 snapping to 1 BPM or 0.1 without snap, adjustment factor on its log2 axis in 5 % steps with x1 on the grid): grid labels and lines, the `ValueAxis` the point menu types and the lanes and the editor snap through; no other file switches on the domain and mode for values. |
| `ui/editor_profile/tests.rs` | Test-only: the three profiles' labels, snap and typed text, and the row lane snapping through the profile. |
| `ui/effects_ui.rs` | The Filters & Effects pane and the plugin wrapper windows: the shared pieces (viewport ids, owner accent, undo events, `AppDrag`, the preset host, `draw_plugin_error`) and the module declarations; the rest is in `ui/effects_ui/`. |
| `ui/export_ui.rs` | The Export dialog: Render (range, tail, master/stems and the stem checklist), Format, Quality and Output panes, the progress footer and the done report; `ExportSettings` in `settings.rs`. |
| `ui/file_browser.rs` | The Browser: `draw_file_browser`, heading and tab strip, filter box, `LeftTab`, `BrowserFilters`, `FileBrowser`, `truncating_label`, the file-kind predicates and the module declarations; everything else is in `ui/file_browser/`. |
| `ui/library_dialog.rs` | The shared libraries dialog (tabs "Add library" and "Manage libraries": folder browser, rename, remove) for the Samples tab and every preset Load dialog; it holds no list, the caller passes rows in and applies the `LibraryEdit`s it gets back. |
| `ui/gate_ui.rs` | The Gate's editor panel: the transfer-curve graph (Range floor, close line, a dot at the applied gain) and the slow level overlay, no meter; panes Shape (Thres, Range, Ratio, Knee in one row), Envelope (Attack, Hold, Release), Sidechain (Low cut and High cut as label-left rows with hover texts saying they filter only what the gate listens to, inactive without a wrapper sidechain source), Out (Mix, as wide as Sidechain, knob centred), all as tall as the Sidechain pane with knobs on the floor (`widgets::on_floor`, shared with the Compressor); the panel is 10 % wider than the panes need, spread over the four panes in proportion so the row fills it (`pane_widths`). |
| `ui/generator_ui.rs` | The generator clip's editor window: dispatch by kind, `GeneratorPanelCtx`, edits returned. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/icons.rs` | The app's icon glyphs, named once, each checked to draw under the app's fonts. |
| `ui/lfo_macher_ui.rs` | The LFO-macher's editor panel: a header row (Name, the mode dropdown, undo/redo buttons; the same pieces as the automation clip editor's toolbar, the mode in the generator history, Level and Centre read per mode, the run view's middle line reading +0 or x1; the accent is the clip's first track colour), then a row of seven preset thumbnails as wide as the example-run view (fade-in, steady, fade-out; zoom, pan, draggable fade envelopes; a bright middle line and a fainter moved baseline), then the Shape, Rate, Level and Fade panes at one height; returns `LfoEdit`s, sized from its own measured layout. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/limiter_ui.rs` | The Limiter's editor panel, laid out like the Compressor's: the transfer graph, then the shared level overlay (`WaveformOverlay::levels_with_lufs`: input area, output line, one 0..-48 dB axis, no gain line) with the output's momentary LUFS (400 ms K-weighted, `AmplitudeColumns::add_lufs`) as an accent line on the same absolute columns plus its "-x.x LUFS" readout, no meter; panes Ceiling, Release (Auto, Release, Ahead), Detect (TP, Delta, Link), Dither (On, 16/24-bit), all as tall as the tallest with knobs on the floor, pills sized by `pill_width_for`. |
| `ui/limiter_ui/tests.rs` | Test-only: no meter, the LUFS columns scrolling with the level columns, a sine's loudness, equal pane heights, pill labels fitting, the measured size. |
| `ui/links_ui.rs` | The controller-link UI: the Status bar readout, the Links dialog and Ctrl+L; formats, draws, returns `LinkAction`s. |
| `ui/list_click.rs` | Per-item double-click detection for list rows (`ClickTracker`, `ListClick`) and the scheme's rename click (`rename_click`, `rename_shift_click`). |
| `ui/luthier_ui.rs` | Slim Luthier's dedicated panel: walnut and brass variant of the Triadic Synth vocabulary. |
| `ui/missing_plugin_ui.rs` | A missing plugin's look and dialogs: the ⚠ Missing slot body, the action pills in the wrapper window, the slot menu items, the Locate file picker and the Replace dialog (actions in `app_missing.rs`). |
| `ui/mixer.rs` | The Mixer: one strip per track plus Master, pan/volume knobs, routing endpoints and rope cables. |
| `ui/online_libraries_ui.rs` | The Online libraries window (a wrapper viewport: service tabs plus Settings on `wrapper_bar_strip`, Back and Forward beside them, Reload, the "Download to:" Library / Project toggle (Library the default) (a signed-in page is compact by itself); the page docked through `draw_native_gui_or_fallback`; a status line under it names where downloads go; one row per running download, oldest on top, growing upward, each row its own bar (accent fill in proportion, or sweeping, `sweep_span`) with its own "Download to:" destination (fixed when it started) and white "name · size" text, a row leaving 4 s after its download arrived, `status_line`, `status_line_height`, `draw_status_line`) and the Samples tab's Online libraries section; also in `src/online_libraries/CLAUDE.md`. |
| `ui/mod.rs` | The `ui` module root: declares each panel's submodule. |
| `ui/panel_probe.rs` | What bundled panels measure themselves with: synthetic control lists, throwaway effect slots, headless sizing. |
| `ui/parametric_eq_ui.rs` | The Parametric EQ's panel: response graph with a draggable token per band, readout, Output Gain. |
| `ui/point_menu.rs` | The menu on a free-drawn curve point ("Set value…" through a `ValueAxis`, "Delete" on interior points), shared by `edit_curve_points` and the automation lane gestures. |
| `ui/point_menu/tests.rs` | Test-only: the point menu through real pointer and key input under both control schemes. |
| `ui/plugin_manager.rs` | The Manage plugins dialog (the Instruments and Effects tabs' bottom button, `MANAGE_PLUGINS_BUTTON`): its own OS window, a filterable tree Instruments / Effects / Both, each split System-installed (collapsed by default) / Slimphonic-managed (has an install record) / Not yet installed (`tree_items`, `entry_place`), one selection; on the right a catalogue entry's inspector content and buttons (`web_inspector::draw_content`/`draw_buttons`/`run_button`), or a scanned plugin no entry lists (bundled ones are left out) with its facts; Close always in the footer; asks the large-download question in its own window. |
| `ui/plugin_manager/tests.rs` | Test-only: the tree's placement rules and the dialog through real frames. |
| `ui/plugin_facts.rs` | The wrapper window's facts line (format, version, licence), resolved from scan and catalogue. |
| `ui/preset_ui.rs` | The preset bar (Init/Load/Save) and its dialogs, shared by every instrument panel with presets; its buttons stand on the Drum Kit's pad grid (`BAR_CELL` wide, `BAR_GAP` apart, the arrow pair one cell). |
| `ui/recorder_ui.rs` | The Recorder's editor panel: state controls and a waveform view of the take. |
| `ui/reverb_ui.rs` | The Reverb's editor panel: Space, Character and Output panes. |
| `ui/sampler_ui.rs` | The Sampler's editor panel: Browse for Sample, panes Envelope (switch in the heading; Lin | Exp pills for how Decay and Release fall, Exp the default; a Delay knob before Attack, Hold's knob over 0..1 s, the note's start delay), Pitch (one row, Root readout, Detect), Output (Gain) over the waveform view (play and loop markers with `marker_snap`, the dimmed outside, onset ticks, envelope overlay, RMS core), then Sample, Loop and Stretch (switch, Sample Tempo with halve/double, bars and the length factor Stretch applies, Keep onsets) with the info strip, and the piano strip at the foot; measured size. |
| `ui/saturation_ui.rs` | The Saturation's panel: Character pills, curve view, custom curve. |
| `ui/schrittmacher_ui.rs` | The Schrittmacher editor panel: preset bar, global controls, eight step rows. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/timeline.rs` | The timeline cluster shared by lanes and piano roll: `TimelineView`, zoom, pan, ruler, playhead. |
| `ui/top_bar.rs` | The Top menu (transport, tempo, signature, grid, buffer, MIDI device list), the Status bar (link readout and Link button) and the Open/Save As folder picker (File > New needs none: it resets to a blank, unsaved project, asking first about unsaved work). |
| `tempo_estimate.rs` | A sample's likely bar count and tempo from its length, the song tempo and the meter. |
| `ui/tracks.rs` | The Tracks pane: `draw_central_panel`, the clip rename popup, the shared timeline bars and the module declarations; everything else is in `ui/tracks/`. |
| `ui/transient_shaper_ui.rs` | Slim Transient Shaper's panel: scrolling scope, then Detect, Shape and Out panes. |
| `ui/triadic_synth_ui.rs` | TriadicSynth's editor panel: an oscillator row per voice with display blocks and knobs. A double-click on Cutoff alternates 20 kHz and C4 (261.63 Hz). |
| `ui/web_inspector.rs` | The Web catalogue inspector: one entry's details in its own OS window. |
| `ui/web_tab.rs` | The catalogue rows the plugin tabs' From web section draws (`draw_one`, `from_web_rows`), their state labels and actions, the large-download question (`draw_download_confirm`, once a frame from `update`); acting only through `WebCatalog` mutators. |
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
| `ui/widgets/dynamics.rs` | The transfer-curve graph (with its live level dot) and waveform overlay of Gate, Compressor, Limiter; no gain-reduction meter (removed 2026-11-05). |
| `ui/widgets/envelope_edit.rs` | The fade envelope as a polyline, the one under the pointer and the vertical tension drag; shared by the LFO-macher editor and the Tracks lane's clip fades. |
| `ui/widgets/inline_rename.rs` | `InlineRename`: the one in-place rename field every renamable thing uses. |
| `ui/widgets/knob.rs` | The hand-drawn knob, and `GlowSlot`, the automation glow beneath any knob: drag, scroll, double-click resets, right-click value box, Shift+right-click menu (type a value, reset, link to the last moved hardware knob; the box alone beside a docked GUI); `KnobSize`, `KnobFormat`, AHDSR cluster. |
| `ui/widgets/glow_tests.rs` | Test-only: the automation glow under knobs (`GlowSlot`), plugin, strip and Generic-tab rows, latched and adjust-only. |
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
| `piano_roll/tests.rs` | Test-only: the piano roll's core helpers and editing behaviour. |
| `piano_roll/pointer_and_key_tests.rs` | Test-only: piano roll pointer and key handling through a real frame, including the editor and loop rulers. |
| `piano_roll/vertical_middle_drag_scroll_id_tests.rs` | Test-only: the middle-drag vertical scroll area id stays stable. |
| `piano_roll/note_value_lane_tests.rs` | Test-only: the note-value lane (pressure and other readouts) and the `WINDOW_SIZE` source scan. |
| `ui/effect_drop_tests.rs` | Test-only: where an effect dropped on the Filters & Effects pane lands, rule and real pane. |
| `ui/file_browser/navigation_tests.rs` | Test-only: the Browser's list navigation: filter and rank, Enter and arrows, file stepping, a search through collapsed libraries. |
| `ui/file_browser/file_browser_tests.rs` | Test-only: the Browser frame: per-tab filters, heading and tab strip, truncating labels, the rename shortcut. |
| `ui/file_browser/plugin_tabs_tests.rs` | Test-only: the Instruments and Effects tabs through the real Browser: visibility tiers, category grouping, From web, selection. |
| `ui/file_browser/clips_tab_tests.rs` | Test-only: the Clips tab: context menus, generator templates, clip colours. |
| `ui/file_browser/pickers_tests.rs` | Test-only: the folder browser's pick and confirm. |
| `ui/file_browser/samples_tab_tests.rs` | Test-only: the Samples tab's Project section and its place above the filter box. |
| `ui/file_browser/sample_libraries_tests.rs` | Test-only: the sample library dialog. |
| `ui/luthier_ui/canvas.rs` | The Luthier top view's canvas: cabinet, holes, bridge, strings, rattles and mics drawn from the plugin's params. |
| `ui/luthier_ui/ruler.rs` | The Luthier string ruler under the canvas: the selected string as a strip with centimetre ticks. |
| `ui/luthier_ui/top_view.rs` | The Luthier top view's gestures: palette row, canvas clicks, drags, scrolls, context menu, info line. |
| `ui/native_gui_live_tests.rs` | Test-only, live (ignored; needs a display and the real Vital): a native plugin GUI docks and stays mapped in its wrapper. |
| `ui/effects_ui/wrapper_bar_tests.rs` | Test-only: the plugin wrapper bar: tab strip, GUI scale and keyboard pills, retry pill, external window button. |
| `ui/effects_ui/effect_window_tests.rs` | Test-only: the wrapper windows: one bar and one tab rule, Claim MIDI, modal hide, owner accent. |
| `ui/effects_ui/header_controls_tests.rs` | Test-only: the chain power toggle and the effect slot header knobs. |
| `ui/effects_ui/generic_panel_tests.rs` | Test-only: the one generic panel: parameter order, rows, many parameters, keep-on-one-core. |
| `ui/effects_ui/chain_pane_tests.rs` | Test-only: the effect chain pane: knob tapers and the mini curve slots. |
| `ui/effects_ui/source_pickers_tests.rs` | Test-only: the sidechain picker. |
| `ui/effects_ui/effects_ui_tests.rs` | Test-only: undo events from the effects pane. |
| `ui/effects_ui/native_gui_service_tests.rs` | Test-only: the native GUI service. |
| `ui/parametric_eq_ui/analyzer_tests.rs` | Test-only: the EQ analyzer draws continuously across the FFT crossover and band-width seams. |
| `ui/lfo_macher_ui/tests.rs` | Test-only: the LFO panel through real pointer input, the history and the window size. |
| `ui/schrittmacher_ui/tests.rs` | Test-only: the Schrittmacher panel through real pointer input and undo. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/file_browser/navigation.rs` | `NavItem`, `BrowserSelection`, `handle_list_navigation`, the selected-row fill, `filter_and_rank`, `search_active`, `step_file_selection`. |
| `ui/file_browser/sample_libraries.rs` | `SampleLibrary`, path remapping, `SampleDirCache`, the Samples tab library tree, the libraries manager window and its edits. |
| `ui/file_browser/pickers.rs` | The standalone pickers: `draw_sample_picker`, `draw_file_picker` and its cached listing, `draw_folder_browser`, `FolderPick`, `dir_up_header`. |
| `ui/file_browser/plugin_rows.rs` | A plugin row and its menu, the tab tree (`draw_plugin_tree`: Native, Discovered, From web, Hidden), grouping, category menu, hidden and unloadable rows, `open_url`, `begin_plugin_drag`. |
| `ui/file_browser/plugin_tabs.rs` | The Insts and Effects tabs: `draw_plugin_tab`, the plugin and MIDI file browsers. |
| `ui/file_browser/samples_tab.rs` | The Samples tab body: `draw_samples_tab`, the Project section, sample clip rows. |
| `ui/file_browser/clips_tab.rs` | The Clips tab: `draw_clips_tab`, the sample-clip colour menu, MIDI, generator and Automation rows; a MIDI or Automation clip wears its first track's colour (`automation_clip_color`: the DAW accent on the Tempo row only, grey unplaced). |
| `ui/tracks/actions.rs` | The Tracks pane's deferred actions (`TracksPaneActions`) applied after the row loop. |
| `ui/tracks/stretch_grips.rs` | A sample clip's stretch grips in the lower corners: geometry and the drag-to-ratio function (`ClipStretch`), the readout text; hit-tested by `fade_handles.rs`, wired by `lane_gestures.rs`. |
| `ui/tracks/fade_handles.rs` | A sample clip's fade triangles, tension circles and gain semicircle in the lane: geometry, hit-testing and gesture-to-data functions, wired by `lane_gestures.rs`, painted by `draw_lane`. |
| `ui/tracks/indent.rs` | The track hierarchy's indentation bars: one per level in the header gutter. |
| `ui/tracks/reorder.rs` | The track reorder drag's target: slot under the pointer, insertion line or drop-into mark. |
| `ui/tracks/row.rs` | One Tracks-pane row: background, the lane's frame and painted contents, whole-row drop and reorder checks (`RowCtx`, `will_record`), the shared take box. |
| `ui/tracks/lane_gestures.rs` | What a press, drag and release on a track's lane does: clicks, the eraser, clip/fade/stretch drags, the hover cursor. |
| `ui/tracks/automation_lane.rs` | The automation lane: point snapping, `AutomationLaneMap`, instance rects, double-click and point-edit decisions, `draw_automation_instances`. |
| `ui/tracks/lane_selection.rs` | The clip-selection and clip-menu gestures every lane shares (`clip_click`, `erasing_press`, `menu_click`): no `Track`, no `RowCtx`; called by `lane_gestures.rs` and `tempo_row.rs`. A set drag is one mechanism for every owner too: `DragPayload::Instance` with its `source`, dropped on any lane (`drop_clip_set`), shadows on the tracks and the row. |
| `ui/tracks/automation_lane_gestures.rs` | The owner-free gestures on placed automation clips (`automation_lane_gestures`: clicks, eraser, point/curve/edge/body drags in, `LaneAction`s out); the Tracks lane (`lane_gestures.rs`'s `automation_lane`) and the piano roll's clip-bound lane (`SlimphonicApp::apply_lane_actions`) both call it. |
| `ui/tracks/tempo_row.rs` | The tempo row under the ruler: `draw_tempo_row` takes a `TempoRowView` and returns a `TempoRowOutput` (the height step, a select and an expand click, the shared lane gestures' `LaneAction`s with `LaneOwner::TempoRow`, a Browser drop's beat); the played tempo line, the start-tempo triangle (draggable, snapped as a tempo clip's points) and dotted hold line; applied by `app_tempo_row.rs` and `app_tempo_menu.rs`. |
| `ui/tracks/drop_zones.rs` | Where a drag lands: `row_drop_target`, `TracksRow`/`TracksDropZone`, the drop areas and hints below the last track. |
| `ui/tracks/header.rs` | A track's header, whole: `draw_row_header`, name button and its menus, input knobs, mute/solo, fold triangle, height buttons, row colours, armed pulse, separator, instrument picker. |
| `ui/tracks/hit_test.rs` | What a press lands on: `lane_click`, `hit_test_body`/`hit_test_edges`, `classify_press`, edge grabs, `select_or_open`, `finish_box_select`. |
| `ui/tracks/lane_draw.rs` | A track's timeline lane: `draw_lane`, note silhouettes, crossfades, fade curves, clip waveforms. |
| `ui/tracks/piano_roll_windows.rs` | The piano-roll pop-out windows (`draw_piano_roll_windows`) and the ghost clips they show. |
| `ui/tracks/track_menus.rs` | The track context menu and its colour, freeze, bake and group entries, plus the voices readout. |
| `ui/tracks/armed_pulse_tests.rs` | Test-only: the armed-track pulse period and its bar timing. |
| `ui/tracks/automation_lane_tests.rs` | Test-only: the lane's automation coordinate round-trips and press-priority routing. |
| `ui/tracks/central_panel_smoke_tests.rs` | Test-only: the whole Tracks pane through a real frame: the shared fixtures (`populated_app`, `frame`, `click`, ...) and the topic files below. |
| `ui/tracks/central_panel_smoke_tests/clip_selection_and_rename.rs` | Test-only: clip multi-selection, box select, clip edits and the rename shortcuts. |
| `ui/tracks/central_panel_smoke_tests/freeze_links_and_expanded_rows.rs` | Test-only: freeze menus and frozen lanes, linked-track dialogs, expanded rows. |
| `ui/tracks/central_panel_smoke_tests/lane_clicks_and_fades.rs` | Test-only: empty-lane clicks and the browser tab, mute/group row painting, rename keys, fade and stretch handles. |
| `ui/tracks/central_panel_smoke_tests/layout_drops_and_row_drag.rs` | Test-only: separator and zone layout, drops onto lanes, input knobs, row multi-selection and row drags. |
| `ui/tracks/central_panel_smoke_tests/placements_and_menus.rs` | Test-only: placement delete/erase/menu gestures and the name menus. |
| `ui/tracks/tempo_row_tests.rs` | Test-only: the tempo row through real frames: visibility, height buttons, alignment with the Mixer, double-click, Ctrl+drag, drops, the drawn lines. |
| `ui/tracks/automation_lane_gestures_tests.rs` | Test-only: the shared automation-lane gestures through real input, the piano roll's lane included (Ctrl+drag copy, trims, same actions as the Tracks lane). |
| `ui/tracks/crossfade_drawing_tests.rs` | Test-only: the complement fade drawn under an overlapping clip. |
| `ui/tracks/groovebox_pattern_wins_tests.rs` | Test-only: a Groovebox track's clips draw dimmed while its Play runs. |
| `ui/tracks/lane_click_tests.rs` | Test-only: what counts as a double click in a lane. |
| `ui/tracks/midi_instance_drag_tests.rs` | Test-only: MIDI instance edge hit-testing and drag position, grow and shrink. |
| `ui/tracks/midi_take_visual_tests.rs` | Test-only: a MIDI take's armed pulse and growing box. |
| `ui/tracks/mute_solo_vertical_centering_tests.rs` | Test-only: the mute/solo block centred in its row. |
| `ui/tracks/name_pill_tests.rs` | Test-only: the name pill and the add pill sharing one height. |
| `ui/tracks/row_background_tests.rs` | Test-only: an armed audio row's background pulse. |
| `ui/tracks/row_drop_target_tests.rs` | Test-only: which row a dragged plugin or clip lights as its drop target. |
| `ui/tracks/ruler_tests.rs` | Test-only: the Tracks ruler's loop-range gestures through the real pane, one undo step each. |
| `ui/tracks/timeline_span_tests.rs` | Test-only: the Tracks pane's scroll span past the song. |
| `ui/tracks/track_color_coding_tests.rs` | Test-only: which instrument tracks get their own colour. |
| `ui/tracks/tracks_drop_zone_tests.rs` | Test-only: the header/lane drop zones and the empty-area drop. |
| `ui/tracks/voice_info_readout_tests.rs` | Test-only: the voices-of-capacity readout text. |
| `ui/effects_ui/generic_panel.rs` | The Generic tab: `PluginRow`, the value box, `generic_control_row`/`generic_control_list`, the CLAP parameter and global menus, `draw_generic_panel`, the keep-on-one-core row. |
| `ui/effects_ui/header_controls.rs` | The slot header knob (`draw_header_knob`), `bypass_toggle` and the chain power toggle. |
| `ui/effects_ui/wrapper_bar.rs` | The wrapper bar: `wrapper_bar_panel`/`wrapper_bar_strip`, the tab strip, native-size caps and `wrapper_window_size`, the GUI scale and keyboard pills, the external-window button, the editor retry pill, the scale/keys/sleep/one-core pick appliers. |
| `ui/effects_ui/native_gui_service.rs` | Native GUI embedding: `PluginGuiAccess`/`NativeGuiAccess`, `draw_native_gui_or_fallback`, the hidden-GUI service schedule, companion placement. |
| `ui/effects_ui/instrument_panels.rs` | `BundledInstrumentKind`, `panel_knob_formats`, `seed_control_tapers`, `draw_instrument_panel` (the bundled instruments' own panels). |
| `ui/effects_ui/effect_window.rs` | An effect's editor window: `draw_effect_editor_window` and `SlimphonicApp::draw_effect_windows`, with the effect wrapper's key playing. |
| `ui/effects_ui/source_pickers.rs` | The wrapper bar's slot source pickers: sidechain and MIDI-in sources, the MIDI input claim picker. |
| `ui/effects_ui/chain_pane.rs` | The Filters & Effects pane: `draw_effect_chain_ui`, slot look, drop index and line, slot editor request, `draw_bottom_panel`, `instrument_editor_view`. |
| `ui/effects_ui/instrument_window.rs` | The instrument editor windows: `draw_instrument_windows`, `draw_instrument_window`. |
| `ui/triadic_synth_ui/display_tests.rs` | Test-only: the oscillator display blocks' geometry, scrollbar edits and scope ring. |
| `ui/triadic_synth_ui/lfo_pane.rs` | The Triadic Synth's LFO→Osc pane left of the Osc rows, one narrow column (Bram's layout, 2026-11-04): the SIN TRI SQR / SAW RND1 RND2 matrix (the Mod section's small pills); Free / Sync left, Retrig right; rate (`rate_control`, no value line), phase and jitter, fade in and fade out under rate and phase (`knob_column`); "Targets" with a row per oscillator (name, a lit `dropdown`, a bipolar depth knob, evenly apart, centred on one line: lesson 26); a level line per heard row across the gap to its Osc row's middle (`ropes`). |
| `ui/triadic_synth_ui/scope.rs` | What an oscillator display shows: a static waveform cycle, noise, or a live chaos phosphor trace. |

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
  signature with the unlabelled swing knob beside it (`swing.rs`), project name, the **Audio** settings popup (the CPU popup's
  Threads rows read "using k of N cores" and "n of M workers real-time", M being
  the workers the mixer can use, in the warning colour while RealtimeKit refused
  some (`workers_text`), and end in an "Increase DAW priority" pill while fewer workers are
  real-time than the mixer could use, after a Stop retried; it runs `pkexec`
  once, `app_rt_raise.rs`) (Sample
  Rate / Buffer — moved off the bar itself and into one button's popup
  so they don't crowd it; the master clip's own oversampling factor,
  a third control that used to live here too, is no longer user-
  facing — `audio::default_oversampling_factor` alone decides it now,
  keyed off the project's sample rate), the **tempo field** (stopped it shows the tempo at the playhead without adjustments, playing the tempo heard; an edit always changes the start tempo, and the Status bar says so when a tempo clip sets the tempo at the playhead; only a start-tempo edit asks to restretch) whose right-click menu (`draw_tempo_menu`, `app_tempo_menu.rs`) has "Tap" (the menu stays open; `tempo_tap.rs`) and the checkable "Show tempo row" above the sync entries, and the **Controls** dialog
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
  (no separator) over four tabs on `widgets::tab_strip` (touching, one
  shared border between neighbours; the top of the strip level with the
  Tracks pane's separator line): Samples, Instruments (its "Discovered" grouped by
  `PluginCategory`, "Native" flat), Effects (grouped by CLAP category; a filter flattens
  both), Clips (every droppable library
  clip, grouped `Project MIDI` (a configured Schrittmacher lists here with the ▦ glyph),
  `Project automation` (a configured LFO-macher lists here with the ▦ glyph),
  `Generators` (the two templates, "Schrittmacher (for MIDI)" and
  "LFO-macher (for automation)"; the LFO one drags onto an Automation lane)
  and `Browse for more` (a heading like the others);
  its `.mid` file rows import on a click, and drag onto an
  Instrument or Group lane to import and place, `DragPayload::MidiFile`). There is no Web tab
  (removed 2026-10-31): the catalogue is the plugin tabs' From web section and the Manage
  plugins dialog. The Samples tab opens with a `Project` section (the
  project's sample clips, or "no project samples yet"; an icon-only broom pill
  right-aligned on its heading cleans up unused WAVs when the project has a folder),
  then a `Libraries` heading over the filter box and the libraries. `BROWSER_MIN_WIDTH` is measured, not guessed: the fit test
  (`tabs.rs`) checks the last tab's right edge fits at that width.
  A From web row whose plugin is installed (an update waiting) drags onto a track like
  Instruments/Effects rows do (`web_tab.rs`). Both tabs draw through one path: `PluginSection { title,
  plugins, grouped }` per section, `Grouping { labels, group_of }` per tab (Effects: CLAP
  category, both sections; Instruments: `plugin_prefs::PluginPrefs::category_of`, Discovered
  only), `PluginListCtx` for the shared arguments, header ids salted per tab; the UI only
  calls the resolver. The Instruments and Effects tabs list "Native" (a plugin loaded from a
  bundled plugin's own directory, `AnyPluginInfo::is_bundled`, never by its "Slim " name),
  "Discovered" (both collapsible entry points, open by default; both tabs end in an always
  visible "Manage plugins" button, as the Samples tab ends in "Manage libraries", which opens
  `ui/plugin_manager.rs`), **"From web"** (closed by
  default; "Editor's picks" and "All other" inside: the catalogue entries of the tab's kind or
  `Both` that still have work left, i.e. everything but installed-and-current or installed by the
  system or the user, drawn by `web_tab::draw_one` so Details, the closed-source badge,
  the download confirmation, chips and drag all work; `web_tab::from_web_rows`, `NavItem::Web`,
  Enter acts as a double-click; the tab also triggers the daily catalogue refresh) and then
  **"Hidden"**, collapsed by default (every entry point is a plain label while a query is
  typed, so matches show; the filter covers From web by name, vendor and description): plugins the user hid or the Editor's list hides, still draggable,
  then the library files the scan could not load (`SlimphonicApp::unloadable_plugins`), in
  both tabs since a file that failed says nothing of what it holds: greyed (a disabled ui),
  "⚠ <file name>", never selectable, draggable or in the keyboard order, the format and
  the reason on hover (`draw_unloadable_rows`; a quarantined web install too, beside its
  Web-tab status).
  Every plugin row there has a right-click menu: Hide (Unhide on a hidden one), a Category
  submenu on a non-bundled instrument (every category, the current one checked, and "Use
  default (<label>)" while the user's own choice is set; a deferred `PluginRowActions`
  action like Hide), plus Uninstall when Slimphonic installed it (`WebCatalog::record_for_path`); the Manual/Website/Support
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
  frees it), a circle at the fade's middle bends its curve by a vertical drag
  (one value, `curve::sine_fade`: up towards a sine, down towards the end of a
  cosine, an S either way through +-50 %), and a right press on a triangle, a
  circle or the gain semicircle resets it (length and curve back to automatic:
  a crossfade's curve is the sine, any other the straight line) in every
  control scheme. The eraser's sweep skips the handles, so
  a right-drag starting there erases nothing. The **gain semicircle** on the
  lower edge drags the clip's gain in dB (every selected clip moves together;
  a clip under 48 px has none). Where a clip crosses one below, the lane also
  draws the **crossfade complement** line (the top fade turned round in time, `curve::sine_fade_mirror`, what the engine plays), and a clip another covers completely
  is a thin **covered strip**. A grip in each lower corner (`ui/tracks/stretch_grips.rs`)
  stretches the clip to a new length: the clip redraws at once, the end snaps to the grid
  while Snap is on, a readout names ratio, tempo and bars, and the drop is one
  undo step; the clip's edge still crops. The Play menu's "Declick clip edges" switch is the
  project option for the 3 ms edge ramp.
  The **Tempo row** (`ui/tracks/tempo_row.rs`, plan `20261101.TempoEffects.md`) sits between the ruler
  and the first track, outside `tracks`: it shows only while `TempoRowState::shown` is set
  (the tempo menu's "Show tempo row"), empty or not; hidden, it is no drop target and takes part in
  nothing. Its header has only the word "Tempo" (`header::draw_tempo_label`: an inert name
  pill, so it sits where an Instrument track's name does); a click on the header selects the row
  (`Selection::TempoRow`, which lights only the row and empties the Filters & Effects pane), and a selected
  row shows the standard height buttons (`header::draw_height_buttons`, keyed by `header::RowId`),
  which step only the row. Collapsed, the shared click band (`row::collapsed_row_clicks`) selects it, and
  a plain click while selected expands it, as for tracks. Its height and the ruler's come from
  `track_layout::timeline_header_height`, read by this pane and the Mixer's stand-in row, so the track rows
  stay aligned. The lane is `automation_lane_gestures` with `LaneOwner::TempoRow` (double-click on empty
  lane makes a one-bar tempo clip at the tempo there and opens its editor, discarded if closed untouched;
  Ctrl+drag copies; its clips take the clip selection's click, box, selected stroke and placed-clip menu
  like a track lane's, the row's `TempoRowOutput` carrying the click, the clear and the menu), the clips drawn by `draw_automation_instances`, the tempo the song plays as one line
  in the playhead colour (clamped to the row's edges outside 40..300), and the start tempo as a triangle at
  beat 0 with a dotted hold line.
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
  Vel, Rel, Pan, Tune, Press, Bright (the six per-note lanes, `draw_note_value_lane`) or one clip-automation
  lane. Pan and Tune are bipolar bars about a centre line, the others unipolar; a note at its default
  draws a ghost tick. The readout while dragging is `Vel 90`, `Rel 64`, `L 30 %`/`R 30 %`, `+2.00 st`,
  `Press 40 %`, `Bright 50 %`. A note with a recorded curve draws it as a thin step line across the note; a drag moves the whole curve by the bar's delta, shortening a note drops its points past the end (`MidiNote::set_length`). A drag on a selected note moves the whole selection by the same delta, an unselected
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
  The bar holds the same contents on every tab: the tabs, then (for a plugin with a native GUI at
  all) the "Size: auto" pill and the keyboard pill, the external-window and retry buttons, an
  effect's pickers and Mix knob, and always undo/redo; a pick made while the Native tab is
  not shown only stores the choice. An instrument's "Claim MIDI: [summary]" dropdown is not in
  the bar: it sits on the Generic tab's own row under "Reload plugin" (`draw_generic_panel`'s
  `extra_head`; `claim_devices`, `bar_picker`): one check per device (no keys/pads halves), each pick one undo step and closing the list (the track then hears only its claims;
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
  shown on every tab for a plugin with a native GUI, remembered per plugin,
  `PluginPrefs::keys_to_plugin`; selected, they go to the plugin, to type a preset name).
  An instrument's Generic tab ends in a piano strip (`piano_strip`, the Sampler's height and
  range) under the parameter list: the held key plays the track like the Sampler's, through
  `GenericHeadActions::held_key` and `step_strip_key`, so a closed tab or hidden window
  releases it. An effect's Generic tab has none.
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
  through `set_size`. The bar has a size pill right of
  the tabs (`gui_scale_pill`: Size: auto / 100 / 125 / 150 %, the house picker,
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
entry, "Delete note". Where right-click means the menu, a curve point's menu (`ui/point_menu.rs`, one for every free-drawn curve) offers "Set value…" (types the value in the axis's unit, Enter applies, Escape cancels) and, on an interior point, "Delete". Never erased: tracks, library clips, the loop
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
effect slot, piano roll and automation clip; a plugin wrapper is made
`WM_TRANSIENT_FOR` the main window (`ensure_transient_for_main`,
`embedded_gui::set_transient_for_main`), so it stays above the main window
and above no other program, and it hides while a `confirm_modal` dialog shows
in the main window (`note_modal_dialog`, `sync_wrapper_visible`)), `widgets/` (the shared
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
row: background, the lane frame and contents, whole-row drop checks, over a `RowCtx`), `lane_gestures.rs` (lane clicks and drags),
`actions.rs` (the deferred actions the row loop records and applies after it),
`reorder.rs` (the reorder drag's drop slot and the drop itself), `hit_test.rs`
(what a press lands on), `drop_zones.rs` (where a drag lands), `header.rs` (the
name button and the rest of a header), `track_menus.rs` (the context menu),
`automation_lane.rs`, `lane_draw.rs` (`draw_lane` and the clip drawing) and
`piano_roll_windows.rs`; `tracks.rs` keeps `draw_central_panel` and the rename
popup. **Shared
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
trims, nudges and quantize keep nearest-line `snap`. A placed clip's move (one clip or a
set, and its landing preview) snaps by whichever edge is nearer a line,
`clip_placement::snapped_move`, so a clip off the grid's length can end on the grid;
notes and the loop range snap their start alone. Frames:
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
  ordinary thread priority, never touches app state directly; see `docs/design-notes.md`'s `20260919.WaveformLodAndInlineAutomation` entry).
  Zoomed in past it (under half a bucket per pixel; the pane zooms in to
  `TRACKS_MIN_VISIBLE_SECS`, 50 ms), a clip whose render is in `ClipAudio::cache` draws
  from that render's frames instead (`ClipFrames`, `waveform_overview::columns_from_frames`)

# Lessons

One line per lesson of `StyleGuideAndTips.md`; the full text, with the examples and the
reasons, is in `docs/ui-lessons.md` (read the lesson before working in its area). Lessons 25 and 26 follow in full.

- **1. The recurring bug: unbounded-width layout frames** — Never put a centred or right-aligned layout inside a content-sized parent (`fixed_width: None`); it stretches to the whole available width, so bound the width explicitly (`labeled_knob_control_sized`, `allocate_ui_with_layout`).
- **2. Measure, don't guess** — Every legibility-critical width or height is measured with a headless text-layout probe and the number is left in a comment; hand-typed constants were wrong each time.
- **3. Probes in the same frame need their own salt** — An invisible measurement probe that runs in the same frame as the real draw uses a different widget-id salt, or egui paints "first use of widget id" warnings over the widget.
- **4. Continuous UI state vs. quantized model state** — A knob whose written value is quantized keeps two values: its raw, never-rounded position, and a derived rounded value written to the model and never fed back into the knob.
- **5. Sizing a panel/window from its own real layout** — Match pane sizes by running an invisible probe of the reference pane and passing the real `Rect` back as `fixed_width`/`min_height`, sharing one `_contents` function between probe and draw.
- **6. Specific egui gotchas worth remembering** — A list of measured egui quirks (`Grid` default `min_col_width`, `Layout::bottom_up` over-reporting its height, and others) with the fix for each.
- **7. Reuse before building — the standing rule** — Before writing a panel, grep the panel it is modelled on and `ui/widgets/` and extract shared code rather than reimplementing it.
- **8. Testing discipline for UI/layout code** — Prefer a pure-function extraction over a pixel test for arithmetic, reuse one `egui::Context` across frames when state must survive, and test with real input.
- **10. Quick checklist for a new plugin's dedicated GUI panel** — Reuse the closest panel and widgets, measure every label width, bound centred layouts, give probes their own salt, and follow the rest of the numbered checklist.
- **14. When a fix is "still broken" — the next report is new evidence, not a restatement** — A "still broken" after a real fix does not mean the fix was wrong; read the new, more specific wording as a new diagnostic clue and look for the second cause.
- **16. A method call inside the Tracks pane's row loop always needs the whole `&mut self`** — A closure literal may borrow disjoint `self` fields inside the row loop, but a method call may not, so defer it through `TracksPaneActions`.
- **17. A bare `return` inside the per-row closure skips the rest of that row's own UI** — `return` in the per-row closure bails out of the whole row (lane, overlays, everything after), so use a flag or `else` instead.
- **19. A drag that starts on a click-only widget goes to the drag-sensing widget under it** — When a large area senses drags, give every click-only control on top of it its own drag sense (a drag guard) and test it with a real drag.
- **20. Text, glyphs, scroll ids and drags** — Measure in `fonts::context()`, add `text_breathing_room` to labels, and follow the remaining text, glyph, scroll-id and drag rules from the 2026-10-09 visual pass.
- **21. Editor windows for model objects** — Measure a scoped child rather than `ui.min_rect()` under a `CentralPanel`, return deferred edits from panels drawn while the library is borrowed, and follow the Schrittmacher editor lessons.
- **22. Dynamics-style panels** — A panel that does not fit the 150 px top row measures itself with its own probe, and a GUI scope reads exact audio values from a lock-free per-block ring on `PluginReadouts`.
- **23. Bram's taste in editor panels** — Build to the LFO-macher rules from the first draft: one edge-to-edge grid, panes in a row sharing one height that does not change with mode, and the other taste rules listed.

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

## 26. The elements of one line share one vertical centre

Bram, 2026-11-05: elements that together make up a line (a label, a dropdown, a knob, a
pill, a value) are centred on one horizontal axis by default, in every new design. A label
next to a knob does not sit at the knob's top, and a dropdown next to a knob does not hang
from the row's top edge.

**How.** Give every element of the line a cell exactly as tall as the tallest element, with
a `Layout::left_to_right(egui::Align::Center)` inside it. Don't trust `ui.horizontal` alone:
a child allocated with height 0 (`allocate_ui_with_layout(vec2(w, 0.0), ..)`) or a widget
taller than its neighbours puts the shorter ones at the top. The Triadic Synth's LFO target rows
(`triadic_synth_ui/lfo_pane.rs`, `target_row`) are the example.

**Test.** Probe each element's rect and assert that their `center().y` agree to within half a
point (`each_target_row_centres_its_name_dropdown_and_knob_on_one_line`). A deliberate
exception, such as a baseline-aligned text run or a knob with its label above, is stated in a
comment on the line.

## Selection visuals

A selected clip or note is outlined 1 px in `palette().selection_stroke` (the brightest
grey, the clip-text tone); a selected note, its velocity bar and the selected EQ band
fill with `selection_fill` (the five note lanes' bars too). There is no yellow `selected_note` any more. The Tracks
ruler's clip-range band is `daw_accent` at 0.35.

## Testing

- Panel tests sit in `*_tests.rs` / `tests.rs` beside the panel (`ui/effects_ui/gui_scale_tests.rs`, `ui/lfo_macher_ui/tests.rs`, `ui/tracks/*_tests.rs`); drive egui headless (`egui::Context::run` with raw input events), as the neighbours do.
- Audits that read `src/ui`: `button_audit.rs`, `widgets/popups.rs`, `icons.rs` (all in `docs/guards.md`): a new widget builds on `pill_core`.
- A viewport's commands are reported under `ViewportId::ROOT`. `docs/recipes.md` has the rest.
