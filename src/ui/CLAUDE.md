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
| `ui/arpeggiatore_ui.rs` | Slim Arpeggiatore's panel (a MIDI effect, `BundledEffectKind::Arpeggiatore`): one Arp pane, one line of Pattern and Rate dropdowns (the clip Arp's words: the nine `arp_patterns` names, the grid's "1/1".."1/12"), Range and Gate knobs with their values in the centre, each a column with its label above, every control centred on one line; the hint line under it; the pane spans the window and is tall enough for the Pattern list to open in full (`open_list_height`). |
| `ui/audio_input_ui.rs` | The Recording track's input dialog: two columns built from `input_source_ui.rs` (the source tree with Disconnect under it; Level, Gain and arm on the right); `InputDialogView` in, `InputDialogAction` out; the feedback-risk modal. |
| `ui/input_source_ui.rs` | The source-and-level widget the Recording dialog and the Bus window share: the source tree (`draw_source_tree`: inputs with Connected tracks / Audio interfaces / Hidden each optional, or output ports by device; folds reset at each opening through `open_epoch` + `TreeScope`), the right pane (`draw_arm_pane`: Level row titled by `binding_title` with chart and a light that reads like the Mixer's VU discs, Gain row, the arm pills and Go wild); one folder per sound card (`device_groups`, `device_picks`). |
| `ui/audio_load.rs` | Engine busy/calm state from the CPU light's load, published per frame so scopes can ease off. |
| `ui/bus_window.rs` | The Bus window (a left-click on a Bus name): Kind and Signal, a separator, then the pane they decide: MIDI's Channel and Port dropdown; Output + Audio's Width pills over the shared tree in outputs mode; Input + Audio's two panes from `input_source_ui.rs` (interfaces only; Level, Gain, arm). Then the latency rows (value, trim knob, Measure latency with its countdown, the first-time hint). Fixed width, height measured from the content each frame; `BusView` in, one `BusAction` out (`app_bus_hardware.rs` applies it); a vanished port stays named in grey. |
| `ui/test_geometry.rs` | Test-only: `Geometry`, one recorder of where a panel drew its named parts this frame (`note`, `note_first` for a name drawn several times, `try_get`, `get`, `forget`, `clear`), one per panel by scope: the Groovebox, the Performance pane, Schrittmacher and the LFO-macher each hold one as a `GEOMETRY` constant, and the tests aim pointer input at what it holds. |
| `ui/button_audit.rs` | Test-only: a source grep keeping the DAW chrome on the one pill primitive; a stock egui button is allowed only as a menu entry or in a plugin panel; and the plugin panels' pane gap (lesson 27). |
| `ui/automation_targets_ui.rs` | The Automation track's targets dialog: an Element > Plugin > Parameter tree and the current targets. |
| `ui/automation_ui.rs` | The automation clip editor window: toolbar with "Automation name" (`widgets::name_field`; `CLIP_NAME_LABEL`, `AUTOMATION_NAME_LABEL`) and the mode dropdown, ruler, the profile's value grid, point and line editing. |
| `ui/automation_ui/mode_tests.rs` | Test-only: the clip editor's mode dropdown through real frames: what it offers per placement, the shape kept, the untouched clip's move to neutral, the editor's undo of the mode. |
| `ui/controls_ui.rs` | The Controls dialog (Top menu, beside Audio): the preset row and the five control-scheme choices, every pick through `controls.rs`'s setters, installed and saved at once; `capitalized` for `describe` phrases in sentences. |
| `ui/chorus_ui.rs` | Slim Chorus's panel (one row, the Delay's way: controls by name through the shared knob and pill calls): Chorus (the Type pills, Free/Sync over the Rate knob, Rate, Depth, Width), Tone (High cut over Low cut small, Colour), Out (Mix); measured size, tapers for Rate and the cuts; its tests in `ui/chorus_ui/tests.rs`. |
| `ui/flanger_ui.rs` | Slim Flanger's panel (`BundledEffectKind::Flanger`, no tap): Sweep (the live comb graph, `flanger::response` at the delay `PluginReadouts::sweep` reports or Manual, one handle: x 500 / Manual Hz: the first notch, a peak below zero Feedback, y Feedback, a drag one undo step, a right-click resets both; Free/Sync, Manual, Depth, Rate), Feedback (Feedback, Low cut with Off at its lowest position, `KnobFormat::FrequencyOff`) and Out (Width, the Tape pill, Mix); its tests in `ui/flanger_ui/tests.rs`. |
| `ui/phaser_ui.rs` | Slim Phaser's panel (`BundledEffectKind::Phaser`, no tap): Sweep (the response graph, `phaser::response` at the frequency `PluginReadouts::sweep` reports or Centre, one handle: x Centre, y Feedback, a drag one undo step, a right-click resets both; the Stages bar under the graph, Free/Sync, Depth, Width, Rate), Notches (Centre, Feedback) and Out (Mix); built on the Flanger's Sweep pane, pane rows, handle edit and graph points; its tests in `ui/phaser_ui/tests.rs`. |
| `ui/deesser_ui.rs` | Slim De-esser's panel (`BundledEffectKind::DeEsser`, mono tap): the level display across the panel's width (`WaveformOverlay::DE_ESSER`, the plugin's reduction on a 0 to -24 dB axis, no graph), then Detect (Frequency, Listen under it) and Reduce (Threshold L and Range M on one centre and one label line, Split / Wide under them) at one height spread over the 320 px panel, knobs on the floor; its tests in `ui/deesser_ui/tests.rs`. |
| `ui/compressor_ui.rs` | Slim Compressor's dedicated editor panel: graph as wide as the Compress pane, with a live level dot and the "auto +x.x dB" makeup (`DynamicsGraph::level_dot`/`show_makeup`; the Limiter's dot rides the curve too, the Gate's the applied gain, no makeup for either); a slower overlay drawing input (one filled area, `filled_area_mesh`) and output (a line) as peak level per column, the input aligned through the latency, and the gain in the accent, all on one 0..-48 dB axis, each a 3-point-smoothed polyline; columns are binned on the tap's absolute frame stamps (`amplitude_columns`), so a column's level never changes as it scrolls, only its x (`WaveformOverlay::amplitude`; Gate, Limiter and Saturation keep waveforms); panes Compress, Envelope, Sidechain (inactive without a source, `titled_pane_in_state`; Ignore Bass is the standard `toggle_pill`), Output. |
| `ui/delay_ui.rs` | The Delay's dedicated editor panel (one row: Time, Character (cuts left, Character list right), Feedback, OUT (Ducking label over its list left, Mix right), the Reverb's duck formats shared); the Time knob is `widgets::param_rate_control` through two `EffectControl`s, the Free/Sync pills `widgets::sync_pills`, the cuts `widgets::cut_knob`. |
| `ui/drumkit_ui.rs` | The Drum Kit's editor panel: a 4x4 pad grid coloured by choke group, the kit's first 16 pads whatever keys they play on (`pad_names`, `pad_note`; `pad_key` for any pad); pads past 16 play but are not shown, said on the Status bar after an import (`hidden_pads_line`, shared with the Groovebox and Send to Drum Kit); `pad_control`/`pad_mode_control` are `None` past pad 16; the choke picker offers at most five groups (`PICKER_CHOKE_GROUPS`, one row; the engine keeps every group a kit carries); the SFZ/IDF importer. |
| `ui/drumkit_ui/panel_tests.rs` | Test-only: the Drum Kit's panel through real frames on the committed `drumkit.clap`: the 16 pads, the Status lines and the warning mark of a load, files dropped on the pads, the selection clamp, save and reopen with pads past 16, the measured size. |
| `ui/drumkit_ui/kit_report.rs` | What a kit window says about a load: `KitOutcome` (the outcome for the Status bar, the problems behind the warning mark), `KitWindow` (the report store found from the instrument handle, `problems_mark`). |
| `ui/widgets/callout.rs` | `callout`: the small warning mark or drawn info icon in a bar; hover shows the text, a click opens it under the mark until a click outside or Escape. The popup never outgrows its window: long text scrolls, and then a close X sits at its top right. |
| `ui/widgets/callout_tests.rs` | Test-only: the callout's two kinds and colours, its pill-row height, hover, click, click outside and Escape. |
| `ui/drumkit_ui/sfz_import.rs` | An SFZ instrument as Drum Kit pads (`kit_pads`): one pad per key the kit uses, each region on it one layer with its controller modulations evaluated at their starting values; pure. |
| `ui/drumkit_ui/sfz_export.rs` | "Export kit...": the running kit as `<name>/<name>.sfz` plus `samples/` (`export_kit`), the pad knobs folded into the layers as the plugin combines them (`fold_knobs`, `combine_pan`, `choke_ids`); the Status line (`outcome`). |
| `ui/drumkit_ui/sfz_export_tests.rs` | Test-only: the export's file rules (names, missing and unreadable sources, a refused folder) and the pan law. |
| `ui/groovebox_ui.rs` | The Slim Groovebox's panel: a header row ("Clip name", the baked clip's name, defaulting to the track's, `Groovebox::name`, its hover saying so; no undo/redo of its own: the wrapper bar's pair, through `edit_history::take_window_step`; the kit bus's Glue, Transients and Warmth knobs right, unlabelled), the kit preset bar, Length, slots A..D, then one Schrittmacher-high row per pad (pad, Vol/Pan/Tune/Choke knobs (Choke's group letter in its centre, "–" for none), the Mode dropdown (one width, from its widest entry); Len (its number in the knob's centre; inactive on a Run pad, its hover saying why) / Offs / Vel; the steps; the row menu (a Fill label over 2 / 3 / 4 / 6, nudge, randomize, copy, paste, clear); every step a sixteenth); edits a working copy of `Track::groovebox` and hands it back with its gesture; refits the window per rows and Length, never shorter than six rows (`window_content_size` over `measure_panel_size`, cached per shape, sent only on a change: per instance, not a `OnceLock`). The window's Ctrl+Z undoes its newest edit, a knob (its parameter undo) or a step (app undo), in order (`edit_history::UndoLanes`, shared with the Sampler's slice table); Space plays the pattern (`app_groovebox_play.rs`; the track's placed clips are silent and drawn dimmed while it runs); Bake MIDI places the slot as a clip where the pattern sits and moves the playhead to its end; picking Env in the Mode dropdown opens the pad's envelope over its sample; a sample dropped on the row under the last one loads onto the next pad (its row then shows); a step drag shows what it sets beside the pointer (`StepRowResponse::drag_readout`); F1 lists the keys. Dispatched as `BundledInstrumentKind::Groovebox`; its pads take drops as the Drum Kit's do. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/groovebox_ui/tests.rs` | Test-only: the Groovebox panel through real pointer input and app undo. |
| `ui/editor_profile.rs` | The automation editor's value axis chosen by the clip's domain and mode (`EditorProfile`: knob percent, Add (-50..+50 %) and factor views, tempo BPM on 40..300 snapping to 1 BPM or 0.1 without snap, adjustment factor on its log2 axis in 5 % steps with x1 on the grid): grid labels and lines, the `ValueAxis` the point menu types and the lanes and the editor snap through; no other file switches on the domain and mode for values. |
| `ui/editor_profile/tests.rs` | Test-only: the three profiles' labels, snap and typed text, and the row lane snapping through the profile. |
| `ui/effects_ui.rs` | The MIDI and audio effects pane and the plugin wrapper windows: the shared pieces (viewport ids, owner accent, undo events, `AppDrag`, the preset host, `draw_plugin_error`) and the module declarations; the rest is in `ui/effects_ui/`. |
| `ui/export_ui.rs` | The Export dialog: Render (range, tail, master/stems and the stem checklist), Format, Quality (with "External hardware: record in real time first" when an Input Bus is live) and Output panes, the progress footer (the real-time pass first, then the render) and the done report; `ExportSettings` in `settings.rs`. |
| `ui/export_ui/report.rs` | The Export dialog's measurement report (after a check and after an export with a master): `ReportView` in, the rows (`rows`), the written-file line, `draw_measurement` returning the `Jump` a click on a value with a position asks for; tests in `export_ui/report_tests.rs`. |
| `ui/export_ui/report_tests.rs` | Test-only: the Export dialog's Check button (the job's request, nothing left on disk, also cancelled) and the report through real frames: the rows' texts, dashes, overs, the Normalise heading and written-file line, and a click seeking at a 96 kHz render. |
| `ui/file_browser.rs` | The Browser: `draw_file_browser`, heading and tab strip, filter box, `LeftTab`, `BrowserFilters`, `FileBrowser`, `truncating_label`, the file-kind predicates, `open_folder_entry` (every folder row's "Open Folder" menu entry) and the module declarations; everything else is in `ui/file_browser/`. |
| `ui/library_dialog.rs` | The shared libraries dialog (tabs "Add library" and "Manage libraries": folder browser, rename, remove) for the Samples tab and every preset Load dialog; it holds no list, the caller passes rows in and applies the `LibraryEdit`s it gets back. |
| `ui/gate_ui.rs` | The Gate's editor panel: the transfer-curve graph (Range floor, close line, a dot at the applied gain) and the slow level overlay, no meter; panes Shape (Thres, Range, Ratio, Knee in one row), Envelope (Attack, Hold, Release), Sidechain (Low cut and High cut as label-left rows with hover texts saying they filter only what the gate listens to, inactive without a wrapper sidechain source), Out (Mix, as wide as Sidechain, knob centred), all as tall as the Sidechain pane with knobs on the floor (`widgets::on_floor`, shared with the Compressor); the panel is 10 % wider than the panes need, spread over the four panes in proportion so the row fills it (`pane_widths`). |
| `ui/generator_ui.rs` | The generator clip's editor window: dispatch by kind, `GeneratorPanelCtx`, edits returned. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/icons.rs` | The app's icon glyphs, named once, each checked to draw under the app's fonts, and the drawn icons (`PaintedIcon`: transport faces, Plug, Link, Folder). A drawn icon in a row of text goes through `widgets::icon_label`, never into the string. |
| `ui/lfo_macher_ui.rs` | The LFO-macher's editor panel: a header row ("Automation name", the mode dropdown, undo/redo buttons; the same pieces as the automation clip editor's toolbar, the mode in the generator history, Level and Centre read per mode, the run view's middle line reading +0 or x1; the accent is the clip's first track colour), then a row of seven preset thumbnails as wide as the example-run view (fade-in, steady, fade-out; zoom, pan, draggable fade envelopes; a bright middle line and a fainter moved baseline), then the Shape, Rate, Level and Fade panes at one height; returns `LfoEdit`s, sized from its own measured layout. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/limiter_ui.rs` | The Limiter's editor panel, laid out like the Compressor's: the transfer graph, then the shared level overlay (`WaveformOverlay::levels_with_lufs`: input area, output line, one 0..-48 dB axis, no gain line) with the output's momentary LUFS (400 ms K-weighted, `AmplitudeColumns::add_lufs`) as an accent line on the same absolute columns plus its "-x.x LUFS" readout, no meter; panes Ceiling, Release (Auto, Release, Ahead), Detect (TP, Delta, Link), Gain (Match pill, Gain knob), all as tall as the tallest with knobs on the floor, pills sized by `pill_width_for`. |
| `ui/limiter_ui/tests.rs` | Test-only: no meter, the LUFS columns scrolling with the level columns, a sine's loudness, equal pane heights, pill labels fitting, the measured size. |
| `ui/link_ui.rs` | Ableton Link's Top menu texts as a pure view (`link_view`: the sync menu's entry, the BPM field's peer marker and tooltip with the 10 s no-peers hint). |
| `ui/link_ui/tests.rs` | Test-only: the labels, marker and tooltip strings, and the "Ableton Link, never Link alone" wording audit. |
| `ui/links_ui.rs` | The controller-link UI: the Status bar readout, the Links dialog and Ctrl+L; formats, draws, returns `LinkAction`s. |
| `ui/list_click.rs` | Per-item double-click detection for list rows (`ClickTracker`, `ListClick`) and the scheme's rename click (`rename_click`, `rename_shift_click`). |
| `ui/luthier_ui.rs` | Slim Luthier's dedicated panel: walnut and brass variant of the Triadic Synth vocabulary. |
| `ui/missing_plugin_ui.rs` | A missing plugin's look and dialogs: the ⚠ Missing slot body, the action pills in the wrapper window, the slot menu items, the Locate file picker and the Replace dialog (actions in `app_missing.rs`); the same warning with Restart for a sandboxed plugin whose child died (`failed_notice`, in the slot and the wrapper bar). |
| `ui/mixer.rs` | The Mixer: one strip per track plus Master, pan/volume knobs, routing endpoints and rope cables. |
| `ui/mixer/reference_strip.rs` | The Mixer's rows of one `track_layout::Segment` (`draw_mixer_segment`, the song's and the pinned Reference strip above Master) and the always-drawn rope from a reference's OUT to Master. |
| `ui/mixer/reference_strip_tests.rs` | Test-only: the strip's rope without focus, its Gain and Pan knobs, no cable pulled from it, its place on Master. |
| `ui/online_libraries_ui.rs` | The Online libraries window (a wrapper viewport: service tabs plus Settings on `wrapper_bar_strip`, Back and Forward beside them, Reload, the "Download to:" Library / Project toggle (Library the default) (a signed-in page is compact by itself); the page docked through `draw_native_gui_or_fallback`; a status line under it names where downloads go; one row per running download, oldest on top, growing upward, each row its own bar (accent fill in proportion, or sweeping, `sweep_span`) with its own "Download to:" destination (fixed when it started) and white "name · size" text, a row leaving 4 s after its download arrived, `status_line`, `status_line_height`, `draw_status_line`) and the Samples tab's Online libraries section (a tree row per service: the triangle or the name shows or hides its downloads, the underlined "open" after the name opens the window on it, `service_row_header`; the name is cut short first; "Open Folder" in its menu); also in `src/online_libraries/CLAUDE.md`. |
| `ui/mod.rs` | The `ui` module root: declares each panel's submodule. |
| `ui/pace.rs` | The one repaint pace: `keep_moving(ctx, Pace::Motion or Live)` asks for the next frame of what moves (60 a second, 20 under high audio load, `audio_load`), `repaint_delay_for` adds egui's predicted frame back to a wait; no loop calls `request_repaint()`. |
| `ui/panel_probe.rs` | What bundled panels measure themselves with: synthetic control lists, throwaway effect slots, headless sizing, `PerScale` (a measured size kept per display scale; `measure` adds the safety margin, `SafetyMargin::with_margin` is its one home). |
| `ui/parametric_eq_ui.rs` | The Parametric EQ's panel: response graph with a draggable token per band, readout, Output Gain. |
| `ui/piano_ui.rs` | The Slim Piano's panel (`BundledInstrumentKind::Piano`, found by plugin id however the plugin was loaded): the Grand / Upright / Electric pills (their tooltips carry the set's credit and licence, the Upright's both sources and CC0) one weak credit line, six knobs in row one and, only while the sound is Electric, Tremolo / Chorus / Drive in row two under the first three columns (no preset bar); a failed set load (the plugin's last `clap.log` error, `plugin_log::last_error_of`) shows one line in place of the knobs; `PianoView` in (`piano_view`), `PianoAction::SetSound` out; the window is one fixed size for all three sounds (two knob rows); in full: `docs/ui-layout.md`, "The Piano's panel". |
| `ui/piano_ui/tests.rs` | Test-only: the Piano panel headless: the view's texts, the electric knobs, the three pills and the selector's one action, the failure line, the one window size, the size sent once per switch. |
| `ui/point_menu.rs` | The menu on a free-drawn curve point ("Set value…" through a `ValueAxis`, "Delete" on interior points), shared by `edit_curve_points` and the automation lane gestures. |
| `ui/point_menu/tests.rs` | Test-only: the point menu through real pointer and key input under both control schemes. |
| `ui/play_helpers_ui.rs` | The MIDI dialog's Play helpers group (Top menu, under the device list): Grid assist (`pill_toggle`) with the Top menu's grid beside it, read-only (`grid_option_label`), the Strength knob 0..100 % with its value (inactive while Grid assist is off; saved at a gesture's end), Latch; every line on one centre; `PlayHelpersView` in, one `PlayHelpersAction` out, applied to `app_state::PlayHelpers`. |
| `ui/play_helpers_ui/tests.rs` | Test-only: the Play helpers group through real Top menu frames: placement under the devices, each control's effect and what is saved, the grid text, one centre per line. |
| `ui/plugin_manager.rs` | The Manage plugins dialog (the Instruments and Effects tabs' bottom button, `MANAGE_PLUGINS_BUTTON`): its own OS window, a filterable tree Instruments / Effects / MIDI effects / Both (a scanned plugin under the kind `PluginPrefs::kind_of` resolves), each split System-installed (collapsed by default) / Slimphonic-managed (has an install record) / Not yet installed (`tree_items`, `entry_place`), one selection; on the right a catalogue entry's inspector content and buttons (`web_inspector::draw_content`/`draw_buttons`/`run_button`), or a scanned plugin no entry lists (bundled ones are left out) with its facts; Close always in the footer; asks the large-download question in its own window. |
| `ui/plugin_manager/tests.rs` | Test-only: the tree's placement rules and the dialog through real frames. |
| `ui/plugin_facts.rs` | The wrapper window's facts line (format, version, licence), resolved from scan and catalogue. |
| `ui/preset_ui.rs` | The preset bar (Init/Load/Save) and its dialogs, shared by every instrument panel with presets; its buttons stand on the Drum Kit's pad grid (`BAR_CELL` wide, `BAR_GAP` apart, the arrow pair one cell). |
| `ui/reverb_ui.rs` | The Reverb's editor panel: Space, Character and Output panes. |
| `ui/online_libraries_ui/service_row_tests.rs` | Test-only: the Samples tab's Online libraries rows through real frames: the name folds, "open" opens the window, the downloads listed once as draggable sample rows, "No downloads yet", a long name cut short before "(open)", Open Folder. |
| `ui/sampler_ui.rs` | The Sampler's editor panel: Browse for Sample; the sample's own row Sample (Normalize, Swap L/R, Remove DC), Tune (Step (the Coarse Tune) over Fine, label-left rows of the small knob on the floor), Stretch (switch, the Length row (also the Slicer's Beats): a `ValueKnob` over bars snapping to a ladder or, with the precision key, whole beats, a double-click puts back `app_samples::automatic_tempo`; Keep onsets; the file's own tempo as "Was 90, now 65 BPM", read once per sample into `WaveformCache::file_tempo`), Envelope (switch in the heading; the AHDSR cluster; defaults play a new sample as the Browser does: Attack 0, Decay 2 ms, Sustain 100 %, Release 10 ms; the Lin/Exp Envelope Curve, Lin by default, only on the Generic tab), Output (Delay, the voice's start delay on Hold's knob over 0..1 s, then Gain); the info strip and the waveform view (play and loop markers with `marker_snap`, the dimmed outside, onset ticks, envelope overlay, RMS core); the Playback | Slicer toggle under the waveform (the Mode param; the Slicer needs a sample; with Reverse on a switch flips Play Start and Play End in the same undo step; the waveform is drawn unreversed in Slicer mode; in Slicer mode the Grid snap beside it, the Loop pane's one pill and state, `grid_pill`); in Slicer mode the info strip shows the timing readout in the file name's place while a slice point is hovered or dragged (painted after the waveform's gestures, so with no frame's lag); the lower row in two versions of one measured height: Playback's Keys (two columns: Key track, the Root readout, Detect; Keep tempo and the whole-sample Reverse; the pills one width, the Root row's or wider) and Loop (a switch in the heading, Loop Mode Off or not, `titled_pane_with_switch` as Stretch's, back on in `WaveformCache::last_loop_mode`; columns: the modes Forward, Fwd + release, Ping-Pong; Grid, Start→0, End→0; Xfade, its label level with the first pill row, stretched to the row's end), or the Slicer's Slicing, Slice and Play (`sampler_ui/slice_pane.rs`); the marker snap on the plugin's onsets (`TrackHandle::sampler_onsets`, mirrored under Reverse in Playback); in Slicer mode the slices over the waveform and on the strip (`slice_pane::draw_on_waveform`, the `SliceView` read once per frame before the display, as the playhead is), their gestures (`slice_pane::edit_on_waveform`, before the play markers, which win where they meet a line) and no loop markers, the strip setting no Root there; Status bar lines for slices left out over 64 or above key 127, once per change; the piano strip at the foot; each row's pane widths measured (`RowSizes`), measured size. |
| `ui/sampler_ui/slice_pane.rs` | The Sampler's Slicer lower row: Slicing (Divisions, Beats, Onsets, Manual and only the chosen method's controls, label-left rows of the knob beside the pills (`knob_row`, Beats' Length row's style): Count; the grid dropdown, entries past 64 slices inactive, with the shared Sample Tempo rows; Sensitivity and Min length), Slice ("Slice N" or "Select a slice"; Reverse and Active, then Gain in dB and Pitch in whole semitones for the selected slice as label-left `knob_row`s like Slicing's, as `SliceEdit::Reverse`/`Gain`/`Pitch`, read from the table's manual point, a proposal becoming manual in place; drawn inactive with no selection, so the pane keeps its size), Play (One-shot/Gate, Mono/Poly, "Create MIDI clip" under them (inactive without slices; its hover says what Stretch means for the clip; the shown slices leave as `SlicerRow::to_midi_clip`, placed by `SlimphonicApp::slices_to_midi_clip` after the window loop, the window staying open), "Send to Drum Kit" under it (same width; lit while the slice files are written, `Panes::sending_to_kit` from the app's `TrackView::kit_send`, a click then ignored; `SlicerRow::send_to_kit`, sent by `SlimphonicApp::send_slices_to_drum_kit` as `app_slice_kit::KitSend`), Play through, White keys only, the base key field: a drag or a typed note sets it, a right-click hands it back to the plugin); `SliceView` in, `SliceAction { edit: SliceEdit, gesture }` out, applied by `SlimphonicApp::apply_slice_action` after the window loop. The slices on the waveform: each a numbered line at its played start (computed in `onset_tick`, manual in `slice_manual`, a reversed one's number after `icons::COMES_FROM`; only those in the play region), in Onsets each onset's strength mark on the floor, dimmed unless `SliceTable::passing_onsets` passes it, the sounding slice (the playhead's) a faint fill; on the strip the keys that hold a slice tinted, the sounding one's more. Editing on the waveform (`edit_on_waveform`, state in `SliceEditing` on the `WaveformCache`): a click on a slice's region selects it (by its stored start; line in `selection_stroke`, region in a faint `selection_fill`, "Slice N" in the Slice pane) and holds its key while pressed, as a strip key; a click outside every region or Escape deselects; a line (all but the first, on Play Start) drags its point through `marker_snap`, between its neighbours, one undo step (`SliceEdit::Move`); a right-click on a line deletes it or opens its menu as `Controls::rmb_on_item` says (`SliceEdit::Delete`, `item_menu_until_closed`), the hover naming both; a double-click places a manual point (`SliceEdit::Add`). The timing readout (`sixteenth_offset`, `timing_text`): the pointed point's distance from the nearest sixteenth of the Sample Tempo, counted from Play Start as Beats counts, as a percentage of a sixteenth with milliseconds second. |
| `ui/sampler_ui/slicer_tests.rs` | Test-only: the Slicer through real frames: the mode toggle, both lower rows' one size, and on a real app's Sampler window the methods, their undo, the Status lines, the onset snap and the window's Ctrl+Z order; the slice lines, strength marks, strip tints and the lit slice, forward and reversed; selecting, dragging, deleting and adding points, their undo, and the play markers winning over a line beside them; the Slice pane's Reverse, Gain and Pitch (manual in place, reset, inert with no selection, one undo step each), the timing readout and the Grid pill in Slicer mode; Create MIDI clip (the clip on the Sampler's track with the window open, the window's Ctrl+Z leaving it to the main window, its hover); Send to Drum Kit (its place under Create MIDI clip, lit while it writes, a second click ignored, the kit under the Sampler with the window open, its hover). |
| `ui/sampler_ui/panel_tests.rs` | Test-only: the Sampler's panel through real frames (the rows, knobs, panes and their sizes); parent of `resize_tests`. |
| `ui/sampler_ui/envelope_visible_points_tests.rs` | Test-only: which envelope points the Sampler's envelope view shows. |
| `ui/sampler_ui/panel_tests/resize_tests.rs` | Test-only: the Sampler's waveform following its window: extra width widens the plot at the same seconds per point (a whole sample stays whole, narrowing restores the view), extra height makes it taller with the lower panes moving down, peak buckets one per drawn point (256..=4096) recomputed once per resize, a marker drag at the wider size. |
| `ui/stereo_imager_ui.rs` | Slim Stereo Imager's panel (`BundledEffectKind::StereoImager`): the Mode pills, then three panes at one height: the chosen mode's controls only (`SHOWN`, the pan first; Balance, Per channel, Position with the mono line), Stereo (the vectorscope with L and R axis labels over the correlation bar) and Output (Output knob, Listen pills, heading lit while Listen is on); one window size in every mode (`probe_layout`); `Panes` hands the readouts' places on; the splits' log taper in `tapered_knob_format`. |
| `ui/saturation_ui.rs` | The Saturation's panel: Character pills, curve view, custom curve. |
| `ui/schrittmacher_ui.rs` | The Schrittmacher editor panel: the clip's name ("Clip name") on its own line, preset bar, global controls, eight step rows. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/timeline.rs` | The timeline cluster shared by lanes and piano roll: `TimelineView`, zoom, pan, ruler, playhead. |
| `ui/top_bar.rs` | The Top menu (transport, tempo, signature, grid, buffer, MIDI device list), the Status bar (link readout and Link button) and the Open/Save As folder picker (File > New needs none: it resets to a blank, unsaved project, asking first about unsaved work). |
| `tempo_estimate.rs` | A sample's likely bar count and tempo from its length, the song tempo and the meter. |
| `ui/tracks.rs` | The Tracks pane: `draw_central_panel`, the clip rename popup, the shared timeline bars and the module declarations; everything else is in `ui/tracks/`. |
| `ui/transient_shaper_ui.rs` | Slim Transient Shaper's panel: scrolling scope, then Detect, Shape and Out panes. |
| `ui/triadic_synth_ui.rs` | TriadicSynth's editor panel: an oscillator row per voice with display blocks and knobs. A double-click on Cutoff alternates 20 kHz and C4 (261.63 Hz). |
| `ui/web_inspector.rs` | The Web catalogue inspector: one entry's details in its own OS window. |
| `ui/web_tab.rs` | The catalogue rows the plugin tabs' From web section draws (`draw_one`, `from_web_rows`), their state labels and actions, the install question (`draw_download_confirm`, once a frame from `update`: a large download and, for a free closed-source entry, its vendor licence with an "Accept and install" button, remembered per entry and licence URL in `settings.json`); acting only through `WebCatalog` mutators. |
| `ui/web_tab/licence_tests.rs` | Test-only: the licence question through the row action and the real dialog frames. |
| `ui/window_placement.rs` | Where an editor window opens: the one placement rule (`window_top_left`, `clamp_on_screen`); a dialog without an editor key (library dialog, Manage plugins, folder picker) opens inside the main window (`place_dialog_in_main_window`: vertically centred, on a fraction of its width, the library dialog a third in so it covers the Browser). |
| `ui/wummsgeber_ui.rs` | The Wummsgeber's panel: preset thumbnails strip and the editable cycle view. |
| `ui/zuiver_ui.rs` | Slim Zuiver's panel (`BundledEffectKind::Zuiver`): a Notes pane (the Fixed / From midi pills, which are the MIDI parameter, a right-click on Fixed putting the song's key back; the `equal_column_piano` keyboard that edits the Fixed set on a click and right-click, or with From midi shows only the notes played into the effect and cannot be clicked; the `equal_column_scale_row` semitone row under it carrying the two triangles (heard pitch dim, output pitch in the accent); Glide, Amount and Linger as large knobs, Linger inactive while Fixed), then Mode (Fast and Precise side by side, the latency under them, a fixed width) and Character (Voice, a large centre-origin knob, and Humanize, Vibrato, Hold as label-left rows); `ZuiverView` in (`zuiver_view`), `ZuiverAction`s for the note set out (`apply_zuiver_action`, one write each). |
| `ui/zuiver_ui/tests.rs` | Test-only: the Zuiver panel through real frames and a `ParamUndo`: the keyboard under Fixed and From midi, the strip's equal columns and the scale row's shading, clicks and right-clicks, the right-click on Fixed as one undo step, the triangles' places, Glide's taper, Linger's text and inactive state, the knob rules and sizes, Voice's centre origin, the Mode pane's width, one restart on a Mode change on the real plugin, the measured size.
| `ui/wrapper_overlay.rs` | The plugin wrapper bar's pickers, plugin menu and hover texts in an always-on-top OS window of their own while a native GUI is docked (`BarLayer`), egui's popup and tooltip otherwise. |
| `fonts.rs` | The app's fonts (DejaVu Sans Condensed, Mono) and text-style sizes; `SMALL_FONT_SIZE` / `small_font()`, the one small-label size (9 pt: "wheel", axis and lane labels, a knob's centre value); the headless measuring context. |
| `name_color.rs` | A stable colour derived from a name (`color_for_name`), and the swatch grid. |
| `piano_roll.rs` | The piano roll editor windows: toolbar (row 1 name, instrument, undo/redo; row 2 the Piano / Scale tabs, the modes, the Performance toggle), note grid (one grid for both tabs, through `PitchAxis`; the played view, the note flash, the sounding-row tint), lower lane (Velocity, Release velocity, Pan, Tuning, Pressure per note, each bar with a value mark at the played value, or one clip-automation lane), loop ruler, shortcuts help. |
| `theme.rs` | The colour palette from `config/palette.json` and the two `egui::Visuals` (DAW, plugin). |
| `track_layout.rs` | Track heights and the once-per-frame layout pass that places every row. |

### Widgets

| File | Owns |
|---|---|
| `ui/widgets/buttons.rs` | `pill_core` and its `PillStyle`s (DAW, PANEL, and TRACK for the Tracks rows' name pill) with the corner-square hover; the DAW helpers `pill`, `pill_sized`, `pill_button(_enabled)`, `pill_toggle`, `daw_toggle_button`; `flat_field`; the drag ghost, undo/redo buttons. Lesson 25. |
| `ui/widgets/edit_tool.rs` | `EditTool` (Edit, Paint, Cut, Listen: glyph, number key; `edits()` is false for Listen, whose press and hold plays the song or, in the piano roll, the pressed note or the notes under a scrub line) and `tool_pills`, the pill group the piano roll and the Tracks header share; each owner passes its own hover texts. |
| `ui/widgets/drag_field.rs` | The one numeric drag field (`DragField`, the only place that builds `egui::DragValue`): the drag slows by the control scheme's precision key (egui's own Shift rule cancelled), `reset_to` for a double-click default; callers wrap it in `flat_field`. |
| `ui/widgets/drag_field_tests.rs` | Test-only: the drag field under every control scheme preset. |
| `ui/widgets/control_widgets.rs` | Widgets bound to one plugin param: choice pills, on/off pills, note selector, drag value; `derived_drag_value` for a value derived from params (a drag lands on whole steps, the setter may refuse). |
| `ui/widgets/dynamics.rs` | The transfer-curve graph (with its live level dot) and waveform overlay of Gate, Compressor, Limiter, Saturation, plus the Transient Shaper's scroll scope: columns binned on absolute stamps, the right edge gliding at the audio rate (`glide_end`), repaints only while a strip moves; no gain-reduction meter. Curves and dots are `selection_stroke` grey: the palette has no green. |
| `ui/widgets/envelope_edit.rs` | The fade envelope as a polyline, the one under the pointer and the vertical tension drag; shared by the LFO-macher editor and the Tracks lane's clip fades. |
| `ui/widgets/file_drop.rs` | `OsFileDrop::capture`: files dragged in from the OS file manager (hovering, dropped; what each is: `FileKind::of`), read once for the main window, the Drum Kit and the instrument and effect editors; `note_misdrop`/`take_misdrop`: a window of its own that takes no files notes a drop, the main window's frame posts `NO_FILES_HERE`. |
| `ui/widgets/form_row.rs` | `form_row` and `fixed_cell`: a form dialog's `label ... controls` row, the label left in a fixed column, the controls right-aligned in the next (the Export dialog and the Bus window). |
| `ui/widgets/icon_label.rs` | `icon_label` and `icon_label_after`: a row of text led by a glyph or a drawn icon (`icons::RowIcon`), one response, truncated, the icon in the text's colour. |
| `ui/widgets/inline_rename.rs` | `InlineRename`: the one in-place rename box every renamable row, track, pad and placed clip uses, opened over the item by a gesture. |
| `ui/widgets/filter_field.rs` | `filter_field`: the Browser's, the Manage plugins and the Add menu's filter / search field: one `flat_field` face, a painted X inside its right edge while there is text (a click or Escape in the focused field empties it, reported as `cleared` and `changed()`). |
| `ui/widgets/filter_field_tests.rs` | Test-only: the X shows with text and clears and keeps focus, Escape clears and is consumed, or is left alone when empty. |
| `ui/widgets/name_field.rs` | `name_field`: the Name field in an editor window's header (piano roll, automation editor, LFO-macher, Schrittmacher, Groovebox), keyed by its `EditorWindow`; hands back what is typed on Enter or a click away (Escape cancels: the typing is dropped); `TypedNames`, the app's way to commit a name still typed when an editor closes (`SlimphonicApp::commit_typed_name`). |
| `ui/widgets/name_field_tests.rs` | Test-only: the five editors' Name field through the app's real windows: Enter, a click away and every close keep the typed name as one undo step, a reopened editor, a deleted clip, one number in two id spaces, Ctrl+Z in the field. |
| `ui/widgets/knob.rs` | The hand-drawn knob, and `GlowSlot`, the automation glow beneath any knob: drag, scroll (a tenth as far with the scheme's precision key held, `fine_scale`; `KNOB_TRAVEL_PER_PIXEL` is the one travel constant), double-click resets, right-click value box, Shift+right-click menu (type a value, reset, link to the last moved hardware knob; the box alone beside a docked GUI); `KnobSize`, `KnobFormat`, AHDSR cluster; `knob_ui_face` (a knob with the `KnobFace` its caller sets) / `KnobFace::value_in_centre`: the same knob with its formatted value in the centre in the small font, read by that instead of the accent arc (none drawn; the pointer starts at 0.7 of the radius) and coloured as a dropdown's label: the darker weak grey while inactive, the brighter label grey while it can turn, near white hovered or dragged (`centre_value_color`), `IntKnob::value_in_centre` for whole numbers (a `signed` one, an offset, is drawn from the centre like Pan), `knob_control_ui_value_in_centre` for a parameter; a parameter knob (`knob_control_ui*`, `pan_knob_control_ui`, the strip knobs of `strip_param_knob`, `nested_knob_control`, `rate_control_shown`) draws `EffectControl::shown_value` through `heard_shown` (`KnobFace::shown`: the heard value under an Add/Multiply lane; it requests the repaint while a lane moves the control) and edits the set value; a picture that is also a drag surface edits through `EffectControl::rebased`. |
| `ui/widgets/knob_link_tests.rs` | Test-only: only a parameter knob (plugin, Mixer strip) offers the hardware link, never a whole-number, plain, Master, Bus trim or LFO fade knob; a wheel run on an `IntKnob` is one undo step. |
| `ui/widgets/heard_knob_tests.rs` | Test-only: a parameter knob draws the heard value while an Add/Multiply lane is current, and a drag edits the set value. |
| `ui/widgets/glow_tests.rs` | Test-only: the automation glow under knobs (`GlowSlot`), plugin, strip and Generic-tab rows, latched and adjust-only. |
| `ui/widgets/look.rs` | The richer plugin-panel look (`Look::Rich`/`Flat`): gradient pills, pad shadow and bevel, knob arc glow, the active tab's underline; the pane grain (`pane_texture`: a lazily made, screen-anchored white-noise tile behind `pane_noise_tile`); Flat in tests so geometry assertions see the plain shapes. |
| `ui/widgets/loudness_chart.rs` | The one loudness chart (Mixer's Master row, the Recording dialog's and the Bus window's Level row), drawing and behaviour: `loudness_chart` over a `LoudnessChartState` that owns the `LoudnessMode` (LUFS, dB, dB(A); a click cycles it and restarts the curve), fed `LoudnessReadings` (plus `extra` curves keyed by id: the Master chart's Reference tracks); the reading "<value> <unit>" inside the canvas top left, value right-aligned in a fixed slot; the per-mode ballistics are constants of the file, never a caller's choice. |
| `ui/widgets/loudness_chart_tests.rs` | Test-only: the chart's readout layout, click, timings per mode, drawn through real frames. |
| `ui/widgets/mini_curve.rs` | A plugin's mini curve display as a strip across an effect slot. |
| `ui/widgets/mod.rs` | The widgets module root: re-exports the cross-panel widgets. |
| `ui/widgets/note_selector.rs` | A MIDI note picker of two boxes, pitch class and octave. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/widgets/panes.rs` | Panes (`titled_pane_with(PaneOptions)` is the one pane; `PaneOptions::foldable` makes it foldable: a triangle (`paint_fold_triangle`, also the Tracks header's) at the heading's left, a click on the heading row folds it to the heading, the contents closure not run and the return `None`. Fold stacked panes or whole rows only, never one pane beside open ones; the state is in egui memory under the caller's id scope, per title (or `PaneOptions::fold_key`, shared by the panes of one row, `pane_is_open` reads it), never saved; the window follows through `native_gui_service::fit_window_on_change`, which sends min and max height too for a `Width` window; `titled_pane_with_switch`: a power switch in the heading), pane headings (text in `selection_stroke`, the lightest grey; only the rule under it is the accent), the plugin-panel pills (`button_pill`, `pill_button_look(_font)`, `pill_button_lit(_font)`, on `PillStyle::PANEL`), label-knob rows, the neutral checkbox. |
| `ui/widgets/panes_fold_tests.rs` | Test-only: the foldable pane (`PaneOptions::foldable`): heading click, folded height, start state, per-instance state. |
| `ui/widgets/rate_control.rs` | The synced-or-free rate knob (a division from a table, or a free value) as a value-in, value-out widget (the LFO-macher's Rate) and over two `EffectControl`s (`param_rate_control`: the Delay's Time, the Chorus's Rate); with it the Free/Sync pills (`sync_pills`), the large knob column (`l_knob_column_width`, `large_param_knob`) and the small cut knob (`cut_knob`) those panels share. |
| `ui/widgets/param_curve.rs` | A free-drawn curve stored as plugin params (point count plus time/value/tension per slot). |
| `ui/widgets/piano_keys.rs` | Piano key helpers shared by the piano roll's key column and the Sampler's piano strip: black keys, the one home of a drawn piano's colours (`key_colours`, `row_background`: every piano painter uses them, `source_audit` checks), the strip (primary press plays and a drag glides, right-click sets the root; a caller may tint keys, as the Slicer its slice keys; `piano_strip_hinted` also reports `clicked` and `right_clicked` and takes its own hover text, for a strip that toggles keys; `equal_column_piano` is the one octave as twelve equal columns (black keys over their own column to 60 % of the height, white keys filling the rest) with `equal_column_scale_row` under it, shaded like the piano roll's rows: Zuiver's, panel: `docs/ui-layout.md`, "The Zuiver's panel"). |
| `ui/widgets/pill_scrollbar.rs` | A scrollbar bound to one plugin param: a pill in a dark gutter, stepped or continuous. |
| `ui/widgets/popups.rs` | Picker and dialog popups, the computer-keyboard root/scale picker, and `dropdown`, the one flat `egui::ComboBox` (a test keeps `ComboBox::` out of every other file); `MenuUntilClosedExt` (`context_menu_until_closed`; `item_menu_until_closed`, a placed item's menu, opened only by the right-click the control scheme gives the menu); owns `every_dropdown_is_flat` and `every_text_field_goes_through_flat_field`. `modal_window` is the one shell of every modal (dimmed backdrop that is only painted, plus egui's modal layer so everything under the dialog is inert; `confirm_modal` and Export, Bake, Freeze, the missing-plugin Replace prompt use it): never hand-build a backdrop, a click on it would be raised over its dialog and disable it. |
| `ui/widgets/modal_tests.rs` | Test-only: a click beside a modal changes nothing and its buttons still answer; the app behind takes no click, scroll or key; stacked modals; `Screen`, the headless rig every dialog's own click test uses. |
| `ui/widgets/cut_line.rs` | `CutLine`: the Cut tool's vertical line (press with the button's drop-shorter flag, release as a click or a drag, `cut_beat` snapped on request, paint), shared by the piano roll and the Tracks pane; free of note types. |
| `ui/widgets/cut_line_tests.rs` | Test-only: the cut beat snaps only when asked; a press without travel is a click, the right button drops the shorter part. |
| `ui/widgets/response_graph.rs` | `response_graph`: a log-frequency response graph with one handle (frame, grid, the caller's curve, a two-axis drag reported as Hz and a height fraction, a right-click reset); the Flanger's panel calls it. |
| `ui/widgets/select_box.rs` | `SelectBox`: the rubber-band selection box (press, drag past 8 px, release as a click or a rect, paint), shared by the Tracks pane and the piano roll. |
| `ui/widgets/shortcuts.rs` | The F1 shortcuts window the main window and the piano roll share (`shortcuts_window`): grouped rows, brace tokens read the control scheme. |
| `ui/widgets/value_knob.rs` | `IntKnob`: a knob over a whole number that is not a parameter (a step row's length, velocity, offset), keeping its unrounded position while dragged and reporting a gesture edge; `ValueKnob`: the same for an f32 (no hardware link, a wheel run one undo step), optionally under a label. |
| `ui/widgets/step_audition.rs` | A step click sounding its note while the transport is stopped (`audition_step`, ended by `release_due_auditions`), the Groovebox's and the Schrittmacher's. |
| `ui/widgets/step_row.rs` | A step-sequencer row of level cells (colour by level alone, readouts in the velocity the row plays, `steps::played_velocity`): click cycles off/normal/accent, right-click clears, drag sets the level; with `StepLanes`, a fixed Shift + drag sets a step's pitch (up/down) or pan (left/right), Shift + click resets both, drawn as a faint cross with a bright dot; groups of any size; `audition` reports what to sound; `step_tools_menu` is the shared row menu. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/widgets/tabs.rs` | The notebook tab strip: tabs open at the bottom on one baseline. |
| `ui/widgets/waveform.rs` | The waveform view (peaks, markers, regions, tempo grid) used by the Sampler, plus the envelope overlay; `WaveView`'s ticks, regions and drawn-only slice lines share the markers' one line painter. |
| `ui/widgets/widget_state.rs` | `WidgetState` (active, inactive): the inactive look every standard widget shares with a bypassed effect slot (`inactive_look`, `widget_state_scope`). |
| `ui/widgets/correlation.rs` | `correlation_bar`, the strip the Stereo Imager and the Meter Bridge draw the `Correlation` reading (`src/correlation.rs`) with. |
| `ui/widgets/xy_scope.rs` | A small oscilloscope screen: XY phosphor trace from a ring (`PhosphorRing`) and a line trace. |

### Submodules and tests

| File | Owns |
|---|---|
| `piano_roll/edit_ops.rs` | The piano roll's pure note operations (quantize, glue, legato, chop, paste, duplicate, shift, resize, placing a note, the paint drag's slots live in `span_edit::PaintRun`). |
| `piano_roll/tests.rs` | Test-only: the piano roll's core helpers and editing behaviour. |
| `piano_roll/pointer_and_key_tests.rs` | Test-only: piano roll pointer and key handling through a real frame, including the editor and loop rulers. |
| `piano_roll/cut_mode_tests.rs` | Test-only: the piano roll's Cut mode through real frames: a click splits a note at the snapped beat, a right-click drops the shorter part, a selected note takes the selection along, the cut-repeat modifier, the cut line (both buttons), one undo step each, no menu or eraser, the hover line. |
| `piano_roll/paint_mode_tests.rs` | Test-only: the piano roll's modes through real frames: the toolbar's two rows (order, one centre each, the fit, F1, the Name field), the mode pills and number keys, Paint's drag on empty space (back to back, skip occupied, follow modifier, one undo step), and what sets the length and velocity a placed note gets. |
| `piano_roll/vertical_middle_drag_scroll_id_tests.rs` | Test-only: the middle-drag vertical scroll area id stays stable. |
| `piano_roll/note_value_lane_tests.rs` | Test-only: the note-value lane (pressure and other readouts) and the `WINDOW_SIZE` source scan. |
| `piano_roll/performance_pane.rs` | The performance panel: a 166 px DAW window frame (shadow left and below) over the right of the note grid, shown while the toolbar's Performance button is on (that button only shows or hides it): a title above each section's mid-sized arc knobs (Arp with Off first and the Rate `division_knob`, Chance, Strum, Flam, Humanize, Randomize, Velocity; a ruler between blocks), the foot with Rand, each pass, Print and Init, then the "Ignore other MIDI effects" checkbox; a read-only view in, one `PaneEdit` and a Print click out, the edit applied as one clip-history step by `draw_panel`. |
| `piano_roll/pitch_axis.rs` | The note grid's pitch axis (`PitchAxis::Piano`, and `Scale` over `scale_steps`: a row per scale note, an off-scale pitch a 3 px line on the row boundary) and the row height `ROW_H`: which pitches are rows, `span` (a note's y extent), `row_of`, `pitch_at_row` / `pitch_at_y`, `shift`, `cut_shift` (the part of a move the whole selection can take: D5), `octave_rows`, `labels`, `marks_octave`. Every rect, hit test and scroll position of the grid asks it; `source_audit` keeps `ROW_H` out of the rest of the piano roll. |
| `piano_roll/pitch_axis_tests.rs` | Test-only: the axis's round trips, spans against the old row arithmetic, shifts, and the key colours and row shades against their constants. |
| `piano_roll/pitch_tabs.rs` | The Piano / Scale tabs of the second toolbar row (they reach down to the row's rule). |
| `piano_roll/pitch_tabs_tests.rs` | Test-only: the tabs' bottom line and the rule are one line at both scales, the label stays level with the pills, the row's space is unchanged. |
| `piano_roll/scale_tab_tests.rs` | Test-only: the Scale tab through real frames (chord drags and arrows in scale rows, clicks and paint on scale notes only, the off-scale lines, key colours, labels, tints, the inactive tab on a named-notes clip, the tab switch's scroll). |
| `piano_roll/tools_menu.rs` | The Tools menu of the second toolbar row and `Tool::apply`, the one place a note command (Quantize, Glue, Legato, Chop, Duplicate) runs for its key and its menu entry; the keys table. |
| `piano_roll/quantize_dialog.rs` | The Quantize dialog of the Tools menu (`widgets::modal_window`: Strength, Starts, Ends, Keep length, Apply / Cancel; Enter applies, Escape and a click outside close it): its open state and the saved `QuantizeSettings` live in the egui context, Apply runs `Tool::Quantize` and saves to `settings.json`. |
| `piano_roll/tools_menu_tests.rs` | Test-only: the menu in row 2, a click doing what the key does, the whole clip when nothing is selected, Ctrl+U / Alt+U. |
| `piano_roll/listen.rs` | The Listen tool in the note grid: `wanted` reports the (pitch, velocity) pairs a held primary press sounds (a press on a note: that note while held; on empty space: the notes under the pointer's beat, with the shared cut line), none while the song plays; `PanelResult::listened`, which the window diffs against `PianoRollWindows::notes_held` (`app_clip_preview::step_held_set`). |
| `piano_roll/lock.rs` | The Scale tab's lock: a note outside the scale is drawn but never picked. `retain_editable` (rule 1: the selection never holds a locked note; run twice a frame in `draw_panel`), `editable_notes` (rule 2: the one source of every path that picks notes without the selection: hit test, Select all, rubber band, Cut's line, the lower lane), `on_locked_note` (the swallowed press). `source_audit` flags a raw walk of `notes` in the roll. |
| `piano_roll/lock_tests.rs` | Test-only: the lock through real frames (a click, Paint, Select all, a rubber band, Cut, the eraser, the lower lane and a ramp, a tab switch, an undo, a paste, a key change, Ctrl+Z with Delete), the locked line's look with the Arp, the pixel snap, the dirty mark of a tab switch, the arrow-key scroll reveal. |
| `piano_roll/key_rows.rs` | One row of the key column and its grid row, drawn by pitch (`draw_key_row`: key and row colours, sounding tint, separator, octave line, label; `draw_held_key`), and `SoundingTint`. The colours come from `widgets::piano_keys`. |
| `piano_roll/key_rows_tests.rs` | Test-only: `draw_key_row` paints the shapes of the row loop it replaced, kept in the test as the reference. |
| `piano_roll/played_view.rs` | The note grid's played view: a note's fill where it plays and its outline where it is written (`played_fill`), the hover naming its played pan and tuning; hit-testing never reads it. |
| `piano_roll/performance_pane_tests.rs` | Test-only: the performance panel through real frames: one undo step per gesture, its fit in the window and its frame, the played view's shapes and clicks. |
| `ui/misdrop_tests.rs` | Test-only: files dropped on the piano roll, automation editor, Bus window, plugin manager, inspector and library dialog are noted once for the Status line (`widgets::note_misdrop`) and change nothing. |
| `ui/quiet_frame_tests.rs` | Test-only: a frame with no input leaves every clip's notes generation alone, per view (generator editor, automation editors, clip-bound lane, clip preview, Tracks lanes and Clips tab) and for the whole app. |
| `ui/effect_drop_tests.rs` | Test-only: where an effect dropped on the MIDI and audio effects pane lands, rule and real pane; the one row of two groups and the one three-line Add box ("+ / Add / effect"), the Add menu's tree, search, keys and routing by kind. |
| `ui/file_browser/navigation_tests.rs` | Test-only: the Browser's list navigation: filter and rank, Enter and arrows, file stepping, a search through collapsed libraries. |
| `ui/file_browser/enter_in_fields_tests.rs` | Test-only: Enter in a text field (the Filter box, Manage plugins, New folder, a track rename) never adds the Browser's selected row; the Filter box's arrows-then-Enter; Enter on a Samples or Instruments row is one undo step, an undecodable sample none. |
| `ui/file_browser/file_browser_tests.rs` | Test-only: the Browser frame: per-tab filters, heading and tab strip, truncating labels, the rename shortcut. |
| `ui/file_browser/plugin_tabs_tests.rs` | Test-only: the Instruments and Effects tabs through the real Browser: visibility tiers, category grouping, From web, selection. |
| `ui/file_browser/clips_tab_tests.rs` | Test-only: the Clips tab: context menus, generator templates, clip colours. |
| `ui/file_browser/open_folder_tests.rs` | Test-only: the Browser's "Open Folder" entry through real frames: the rows that offer it, the folder handed to the file manager, a folder that is gone. |
| `ui/top_bar/save_as_picker_tests.rs` | Test-only: Save As through the real picker window: a name and a place make `<name>.slimphonic`, refusals, a project row is no place, Enter in the name field. |
| `ui/top_bar/view_setting_tests.rs` | Test-only: snap, grid, count-in and follow mode each mark the song changed. |
| `ui/top_bar/sync_menu_tests.rs` | Test-only: the sync port list refreshes only when a submenu opens. |
| `ui/top_bar/transport_button_glyph_tests.rs` | Test-only: the play button shows pause while playing. |
| `ui/top_bar/audio_settings_popup_tests.rs` | Test-only: the Audio and CPU popups keep a sane width; the backend row without an engine. |
| `ui/top_bar/quit_tests.rs` | Test-only: the quit, New and Open questions (refused while recording, unasked when nothing changed, asking on unsaved work, a failed final write), and the Save As samples row and Collect samples. |
| `ui/top_bar/cpu_popup_tests.rs` | Test-only: the CPU popup rows, plugin sleep state and the memory reading; the play button's menu, the transport buttons' one size, the metronome's fill, the declick switch, the compact undo pair, the Links button's place. |
| `ui/top_bar/dropout_summary_tests.rs` | Test-only: the popup heading sums the four dropout readings. |
| `ui/top_bar/overdub_label_tests.rs` | Test-only: the overdub label only with loop and a MIDI take. |
| `ui/top_bar/workers_text_tests.rs` | Test-only: the workers line counts only the usable workers. |
| `ui/top_bar/tempo_field_tests.rs` | Test-only: the tempo field keeps one width, shows one decimal, focus alone keeps the tempo. |
| `ui/top_bar/stream_change_tests.rs` | Test-only: when the audio popup refuses a stream change; buffer label and backend retry row. |
| `ui/top_bar/status_bar_tests.rs` | Test-only: the status bar draws each severity in its colour and a click clears a warning. |
| `ui/top_bar/folder_picker_escape_tests.rs` | Test-only: Escape closes the folder picker. |
| `ui/file_browser/pickers_tests.rs` | Test-only: the folder browser's pick and confirm. |
| `ui/file_browser/sample_search_tests.rs` | Test-only: the Samples search through real frames: the memo, debounce, folder sweep, Rescan and "Indexing…". |
| `ui/file_browser/samples_tab_tests.rs` | Test-only: the Samples tab's Project section and its place above the filter box. |
| `ui/file_browser/sample_libraries_tests.rs` | Test-only: the sample library dialog. |
| `ui/luthier_ui/canvas.rs` | The Luthier top view's canvas: cabinet, holes, bridge, strings, rattles and mics drawn from the plugin's params. |
| `ui/luthier_ui/ruler.rs` | The Luthier string ruler under the canvas: the selected string as a strip with centimetre ticks. |
| `ui/luthier_ui/top_view.rs` | The Luthier top view's gestures: palette row, canvas clicks, drags, scrolls, context menu, info line. |
| `ui/native_gui_live_tests.rs` | Test-only, live (ignored; needs a display and the real Vital): a native plugin GUI docks and stays mapped in its wrapper. |
| `ui/effects_ui/panel_resize_tests.rs` | Test-only: `PanelResize`, what each bundled panel lets the user resize, the builder it makes, a third-party plugin's tabs, a generator editor vs the piano roll. |
| `ui/effects_ui/wrapper_bar_tests.rs` | Test-only: the plugin wrapper bar: tab strip, GUI scale and keyboard pills, retry pill, external window button. |
| `ui/effects_ui/arpeggiatore_window_tests.rs` | Test-only: the Arpeggiatore panel in its wrapper window on a MIDI effects chain, the real `.clap`: its panel not the generic one, the dropdowns' entries, one undo step per pick or turn, one line, the fit, automation read back, no audio tap. |
| `ui/effects_ui/file_drop_tests.rs` | Test-only: files dropped from the file manager on instrument, audio-effect and MIDI-effect windows through real frames: handed to the fake plugin's `clap.preset-load` (one window-undo step, undone), refused with its words, the "did not take" line, never decoded as audio on a third-party instrument, several at once; a kit file on the Drum Kit's panel imports the kit. |
| `ui/effects_ui/effect_window_tests.rs` | Test-only: the wrapper windows: one bar and one tab rule, Claim MIDI, modal hide, owner accent. |
| `ui/effects_ui/header_controls_tests.rs` | Test-only: the chain power toggle and the effect slot header knobs. |
| `ui/effects_ui/generic_panel_tests.rs` | Test-only: the one generic panel: parameter order, rows, many parameters, keep-on-one-core. |
| `ui/effects_ui/control_layout_tests.rs` | Test-only: a 5,000-parameter slot's layout built once over many frames, rebuilt after a rescan or a swap. |
| `ui/effects_ui/chain_pane_tests.rs` | Test-only: the effect chain pane: knob tapers and the mini curve slots. |
| `ui/effects_ui/source_pickers_tests.rs` | Test-only: the sidechain picker. |
| `ui/effects_ui/effects_ui_tests.rs` | Test-only: undo events from the effects pane, and a pane knob's drag as one main-window undo step. |
| `ui/effects_ui/native_gui_service_tests.rs` | Test-only: the native GUI service. |
| `ui/parametric_eq_ui/analyzer_tests.rs` | Test-only: the EQ analyzer draws continuously across the FFT crossover and band-width seams. |
| `ui/parametric_eq_ui/channel_tests.rs` | Test-only: the EQ's Channel and Mid/Side Gain knobs sit beside Type and Out, and the split-graph rule. |
| `ui/parametric_eq_ui/heard_tests.rs` | Test-only: the EQ draws a band's heard value while an Add/Multiply lane is current, falls back to the set value after, and a token drag edits from the base. |
| `ui/parametric_eq_ui/heatmap_tests.rs` | Test-only: the EQ heatmap's image is rebuilt per row, not per frame, and a removed slot frees it. |
| `ui/parametric_eq_ui/lane.rs` | One graph of the EQ panel (`Lane`: the single graph, the Mid half or the Side half; `GraphLane`: its bands, gain and analyzer data). |
| `ui/parametric_eq_ui/shape_tests.rs` | Test-only: a hash of every shape the EQ's single graph paints, in each Display mode. |
| `ui/parametric_eq_ui/split_tests.rs` | Test-only: the EQ's split graph: when it appears, the heading pills, each half's curve, spectra and tokens, size and axis labels. |
| `ui/stereo_imager_ui/readouts.rs` | The Stereo Imager's three readouts: `Correlation` (the output's left against right over ~300 ms), `MonoInput` (the input's side 60 dB under its mid for one second of audio, counted from the tap's frame stamps), `scope_point` (the 45 degree vectorscope mapping), `Readouts` (the per-slot state in egui memory, one capped tap read per frame, a repaint only while audible audio arrives) and their drawing into the `Panes` places. |
| `ui/stereo_imager_ui/tests.rs` | Test-only: the Stereo Imager panel headless inside a `ParamUndo`: a control and one undo step per parameter in each mode, a reset, three panes in one row at one height, one centre per line, borderless pills that fit, the value texts, Listen and its lit heading, one size in every mode, the reserved places and axis labels, the mono line, the hidden parameters on the real `.clap`, the readouts' maths and their drawing through a fed tap (bar, mono mark, scope, size, repaints), the splits' taper, the probe against the bundled plugin. |
| `ui/meter_bridge_ui.rs` | Slim Meter Bridge's panel (`BundledEffectKind::MeterBridge`): a read-only `MeterBridgeView` in, a `MeterBridgeAction` out; three rows that fold by their headings (`PaneOptions::foldable`), all open at first: Channels, Tonal balance, the Stereo and Loudness panes (row 3 folds as one by either heading, `PaneOptions::fold_key`, and reads "Stereo · Loudness" at the full row width, `PaneOptions::folded_title`); `draw_panel` returns the content size the window follows (`fit_window_on_change`, `Width`: 640 px wide at least, the height of the open rows). |
| `ui/meter_bridge_ui/tonal_pane.rs` | The Tonal balance pane: Coarse / Fine, Difference, the legend (centred between the controls and Reset) and Reset over a log 20 Hz - 20 kHz canvas, each curve smoothed through its band points by `widgets::smooth_through`, on the EQ analyser's scale and tilt (its constants, `freq_to_x` and frequency grid), or the Difference as one curve, +/- 12 dB. |
| `ui/meter_bridge_ui/stereo_pane.rs` | The Stereo pane: a width bar per band per side and a correlation bar each (`widgets::correlation_bar`). |
| `ui/meter_bridge_ui/loudness_pane.rs` | The Loudness and dynamics pane: a label column (units in the labels) and three equally wide columns, evenly spaced (Song, Ref, bare one-decimal numbers from `reading_text`, a dash for none; the meters), the "reference is x.x LU louder / quieter" and "incomplete since Reset" sentences as hovers on the values (`differences`, `value_hover`), the Reset pill level with the headings and under it two `widgets::level_bar`s (-36 to 0 LUFS, the integrated value as a tick). |
| `ui/widgets/level_bar.rs` | `level_bar`: a vertical bar over a range filled to a value (one colour or `BarColour::Zones`) with an optional tick line (the Loudness pane; the Channels row's hold line). |
| `ui/widgets/level_bar_tests.rs` | Test-only: the tick line at its value, a value past the range clamps. |
| `ui/widgets/smooth_curve.rs` | `smooth_through`: points in, a denser monotone cubic (Fritsch-Carlson) polyline through them out, never overshooting between two points; the Tonal balance curves. |
| `ui/widgets/smooth_curve_tests.rs` | Test-only: through every point, inside each pair's y range, flat for equal ys. |
| `ui/meter_bridge_ui/channels_pane.rs` | The Channels row: `channel_feeds` (the reference tracks cabled to the owner first, a separator, the other tracks in Mixer order, then the owner's pair, from `SourcePicks`), a pair of `level_bar`s each with the name under it in a sideways `ScrollArea`; the 20 dB/s fall and 1.5 s hold in egui memory per track. |
| `ui/meter_bridge_ui/channels_tests.rs` | Test-only: the bars' heights, the three colours at their thresholds, the fall and the hold, the list and its order on Master and on a Bus, the separator, tracks added, deleted and re-cabled, sideways scroll. |
| `ui/meter_bridge_ui/tests.rs` | Test-only: the song in the selection colour and the reference in its track colour, one curve without a second input, a Reset action, a slot that is no Bridge. |
| `ui/effects_ui/meter_bridge_window_tests.rs` | Test-only: the Meter Bridge's window sizing in headless frames: each row folds by its heading and the window follows, width-only resize from 640 px, the three window sizes. |
| `ui/effects_ui/stereo_imager_window_tests.rs` | Test-only: the Stereo Imager in its wrapper window on a track's effect chain, the real `.clap`: its panel and not the generic one, one fixed size, the stereo tap. |
| `ui/chorus_ui/tests.rs` | Test-only: the Chorus panel headless: every control and pane drawn, Hz free and the division synced, one row in signal order, the three Type pills, a double-click reset, the measured size, tapers, borderless pills, the probe against the bundled plugin. |
| `ui/flanger_ui/tests.rs` | Test-only: the Flanger panel headless: every pane and control drawn, a negative delay drawing its magnitude, the curve at the readout's delay or Manual (not while asleep), the handle's drag (Manual and Feedback, one undo step) and the right-click reset, the tapers, the probe against the bundled plugin. |
| `ui/phaser_ui/tests.rs` | Test-only: the Phaser panel headless: every pane and control drawn, the notch at the readout's frequency or Centre (not while asleep), the handle's drag (Centre and Feedback, one undo step) and the right-click reset, the tapers, the probe against the bundled plugin. |
| `ui/deesser_ui/tests.rs` | Test-only: the De-esser panel headless: the display above two panes of one height and every label, Listen and Band as one undo step each, the taper, the probe against the bundled plugin. |
| `ui/lfo_macher_ui/tests.rs` | Test-only: the LFO panel through real pointer input, the history and the window size. |
| `ui/schrittmacher_ui/tests.rs` | Test-only: the Schrittmacher panel through real pointer input and undo. Also in `src/midi_generator/CLAUDE.md`. |
| `ui/file_browser/navigation.rs` | `NavItem`, `BrowserSelection`, `handle_list_navigation`, the selected-row fill, `filter_and_rank`, `search_active`, `step_file_selection`. |
| `ui/file_browser/sample_libraries.rs` | `SampleLibrary`, path remapping, `SampleDirCache` (its folder listings a `polled_cache::PolledCache`, swept every 4 s while idle), the Samples tab library tree, the libraries manager window and its edits. |
| `ui/file_browser/pickers.rs` | The standalone pickers: `draw_sample_picker`, `draw_file_picker` reading the shared `PolledCache` of listings (`shared_cache`, `forget_dir_entries` after the app's own writes), `draw_folder_browser`, `FolderPick`, `dir_up_header`. |
| `ui/file_browser/plugin_rows.rs` | A plugin row and its menu, the tab tree (`draw_plugin_tree`: Native, Discovered, From web, Hidden; the Effects tab's groups by type, MIDI first: `effect_type_groups`), grouping, the Kind and Category menus, the drag hint per resolved kind (`plugin_row_hover`), hidden and unloadable rows, `open_url`, `begin_plugin_drag`. |
| `ui/file_browser/plugin_tabs.rs` | The Insts and Effects tabs: `draw_plugin_tab`, and the Clips tab's MIDI file browser. |
| `ui/file_browser/sample_search.rs` | The Samples search: a per-library name index built on a `OneShot` (until it lands the library shows "Indexing…"), ranked results memoized per (query, index version) with display strings ready; `SampleDirCache` owns it, so `clear`, the 4 s idle mtime sweep and Rescan make an index rebuild. The typed query reaches it 200 ms after the last key or at once on Enter/Up/Down (`BrowserFilters::settle_samples`, `applied`). |
| `ui/file_browser/samples_tab.rs` | The Samples tab body: `draw_samples_tab`, the Project section, sample clip rows in library order; the `Sort` pill (`heading_with_sort`) reorders the library once. |
| `ui/file_browser/clips_tab.rs` | The Clips tab: `draw_clips_tab`, the sample-clip colour menu, MIDI, generator and Automation rows; a MIDI or Automation clip wears its first track's colour (`automation_clip_color`: the DAW accent on the Tempo row only, grey unplaced); rows in library order, its own `Sort` pill reorders the MIDI and Automation libraries once. |
| `ui/tracks/actions.rs` | The Tracks pane's deferred actions (`TracksPaneActions`) applied after the row loop. |
| `ui/tracks/stretch_grips.rs` | A sample clip's stretch grips in the lower corners: geometry and the drag-to-ratio function (`ClipStretch`), the readout text; hit-tested by `fade_handles.rs`, wired by `lane_gestures.rs`. |
| `ui/tracks/fade_handles.rs` | A sample clip's fade triangles, tension circles and gain semicircle in the lane: geometry, hit-testing and gesture-to-data functions, wired by `lane_gestures.rs`, painted by `draw_lane`. |
| `ui/tracks/indent.rs` | The track hierarchy's indentation bars: one per level in the header gutter. |
| `ui/tracks/reorder.rs` | The track reorder drag's target: slot under the pointer, insertion line or drop-into mark. |
| `ui/tracks/segment_rows.rs` | One stack of track rows (`draw_segment_rows`), the song's in the scrolling list and the Reference tracks' in the pinned strip below it, drawn by the same row painters; `collapsed_band_clicks`. |
| `ui/tracks/take_row_header.rs` | A take row's header in the header column (`draw_take_row_headers`): the name in the track name pill (`take_row_name`: the postfix of a generated name, else the full name) and the "hear this take" speaker toggle; keeps `TracksView::heard_take` in step with the lit row's clips. |
| `ui/tracks/central_panel_smoke_tests/ab_button.rs` | Test-only: a Reference row's A/B button where Mute and Solo sit, exclusive, a click on the lit one returns the song. |
| `ui/tracks/central_panel_smoke_tests/reference_strip.rs` | Test-only: the pinned strip through real frames: scroll and zoom shared, heights, what skips a reference, clips between the stacks, Tracks and Mixer rows level. |
| `ui/tracks/central_panel_smoke_tests/take_rows.rs` | Test-only: a Samples lane with two overlapping takes of different files through real frames: the fold triangle, the take rows' height and clip boxes, the fold closing them, the take band taking no track drag, cut or click-through, a folded track keeping its fold before its rows are found. |
| `ui/tracks/row.rs` | One Tracks-pane row: background, the lane's frame and painted contents, whole-row drop and reorder checks (`RowCtx`, `will_record`), the shared take box. |
| `ui/tracks/lane_gestures.rs` | What a press, drag and release on a track's lane does: clicks, the eraser, clip/fade/stretch drags, the hover cursor. |
| `ui/tracks/automation_lane.rs` | The automation lane: point snapping, `AutomationLaneMap`, instance rects, double-click and point-edit decisions, `draw_automation_instances`. |
| `ui/tracks/lane_selection.rs` | The clip-selection and clip-menu gestures every lane shares (`clip_click`, `erasing_press`, `menu_click`): no `Track`, no `RowCtx`; called by `lane_gestures.rs` and `tempo_row.rs`. A set drag is one mechanism for every owner too: `DragPayload::Instance` with its `source`, dropped on any lane (`drop_clip_set`), shadows on the tracks and the row. |
| `ui/tracks/automation_lane_gestures.rs` | The owner-free gestures on placed automation clips (`automation_lane_gestures`: clicks, eraser, point/curve/edge/body drags in, `LaneAction`s out); the Tracks lane (`lane_gestures.rs`'s `automation_lane`) and the piano roll's clip-bound lane (`SlimphonicApp::apply_lane_actions`) both call it. |
| `ui/tracks/sections_lane.rs` | The sections lane under the ruler (drawn while the song has a section): `draw_sections_lane` takes a `SectionsView` and returns `SectionAction`s (create on a double-click, select, a bar-snapped move or resize committed on release, rename, remove, colour; the right button per `Controls::rmb_on_item`); the section name field's popup (`draw_section_name_popup`, over `InlineRename::popup` like the clip rename's), anchored where it was opened; applied by `app_sections.rs`. |
| `ui/tracks/tempo_row.rs` | The tempo row under the ruler: `draw_tempo_row` takes a `TempoRowView` and returns a `TempoRowOutput` (the height step, a select and an expand click, the shared lane gestures' `LaneAction`s with `LaneOwner::TempoRow`, a Browser drop's beat); the played tempo line, the start-tempo triangle (draggable, snapped as a tempo clip's points) and dotted hold line; applied by `app_tempo_row.rs` and `app_tempo_menu.rs`. |
| `ui/tracks/drop_zones.rs` | Where a drag lands: `row_drop_target`, `TracksRow`/`TracksDropZone`, the drop areas and hints below the last track. |
| `ui/tracks/os_drop.rs` | Audio and MIDI files dragged in from the OS file manager (`widgets::OsFileDrop`): landed on the focus track at the playhead end to end, or on a new track, as one undo step; a kit file makes a Drum Kit track; a project folder or `project.json` opens through File > Open's path; the hover tint. |
| `ui/tracks/header.rs` | A track's header, whole: `draw_row_header`, name button and its menus, input knobs, mute/solo, fold triangle, height buttons, row colours, armed pulse, separator, instrument picker. |
| `ui/tracks/hit_test.rs` | What a press lands on: `lane_click`, `hit_test_body`/`hit_test_edges`, `classify_press`, edge grabs, `select_or_open`, `finish_box_select`. |
| `ui/tracks/lane_draw.rs` | A track's timeline lane: `draw_lane`, note silhouettes, the performed mark (`performed_mark`), crossfades, fade curves, clip waveforms. |
| `ui/tracks/piano_roll_windows.rs` | The piano-roll pop-out windows (`draw_piano_roll_windows`) and the ghost clips they show. |
| `ui/tracks/track_menus.rs` | The track context menu and its colour, freeze, bake and group entries, plus the voices readout. |
| `ui/tracks/armed_pulse_tests.rs` | Test-only: the armed-track pulse period and its bar timing. |
| `ui/tracks/automation_lane_tests.rs` | Test-only: the lane's automation coordinate round-trips and press-priority routing. |
| `ui/tracks/central_panel_smoke_tests.rs` | Test-only: the whole Tracks pane through a real frame: the shared fixtures (`populated_app`, `frame`, `click`, ...) and the topic files below. |
| `ui/tracks/central_panel_smoke_tests/clip_selection_and_rename.rs` | Test-only: clip multi-selection, box select, clip edits and the rename shortcuts. |
| `ui/tracks/central_panel_smoke_tests/freeze_links_and_expanded_rows.rs` | Test-only: freeze menus and frozen lanes, linked-track dialogs, expanded rows. |
| `ui/tracks/central_panel_smoke_tests/gui_frame_bench.rs` | Test-only: `bench_gui_frame`, the ignored release benchmark of one populated Mixer + Tracks frame, tessellation included (the GUI gate of the dependency refresh). |
| `ui/tracks/central_panel_smoke_tests/lane_clicks_and_fades.rs` | Test-only: empty-lane clicks and the browser tab, mute/group row painting, rename keys, fade and stretch handles. |
| `ui/tracks/central_panel_smoke_tests/layout_drops_and_row_drag.rs` | Test-only: separator and zone layout, drops onto lanes, input knobs, row multi-selection and row drags. |
| `ui/tracks/central_panel_smoke_tests/selection_on_mute_and_drop.rs` | Test-only: Mute and Solo leave the selected track alone; a clip dropped or moved onto a track selects it, a refused drop does not. |
| `ui/tracks/central_panel_smoke_tests/os_file_drop.rs` | Test-only: audio, MIDI and other files (a kit among them) dropped from the OS file manager onto the Tracks pane. |
| `ui/tracks/central_panel_smoke_tests/placements_and_menus.rs` | Test-only: placement delete/erase/menu gestures and the name menus. |
| `ui/tracks/sections_lane_tests.rs` | Test-only: the sections lane through real frames: the row's height and the Mixer's alignment, the double-click, drags clamped at neighbours, Escape, the right button per scheme, click and Delete against the clip selection, the three ways to name the loop area (trimmed, and the Status line), F2 on a section or a clip. |
| `ui/tracks/tempo_row_tests.rs` | Test-only: the tempo row through real frames: visibility, height buttons, alignment with the Mixer, double-click, Ctrl+drag, drops, the drawn lines. |
| `ui/tracks/cut_tool_tests.rs` | Test-only: the Cut tool in the Tracks pane through real frames: the overlay taking the press (no rubber band, move, menu, eraser or stamp), a click at the snapped beat, a selected set, a drag across lanes (skipping 3 px rows, frozen tracks and the tempo row), the right button, cut-repeat, no undo step for an empty cut, Escape, Edit and Paint unchanged. |
| `ui/tracks/listen_tool_tests.rs` | Test-only: the Listen tool in the Tracks pane through real frames: a held press playing from the snapped beat and the release putting playhead and start position back, no primary press selecting, moving or stamping, a right-click acting as in Edit. |
| `ui/tracks/paint_tool_tests.rs` | Test-only: the Paint tool in the Tracks pane through real frames: a drag stamping end to start (rightwards and leftwards, skipping an occupied slot, one undo step), a click and a press keeping the source's offset from the grid, a click stamping once, a fast drag filling every slot, a drag whose first slot is skipped as its own undo step, a one-bar clip on the bars of 7/8, snap off, an automation lane and a sample clip, the hint with nothing loaded (none for a clip of the wrong kind), Paint on a clip as Edit, copies sharing the library clip. |
| `ui/tracks/tracks_tool_tests.rs` | Test-only: the Tracks header's tool pills (at the lanes' left edge, a click switches) and keys 1 / 2 / 3. |
| `ui/tracks/automation_lane_gestures_tests.rs` | Test-only: the shared automation-lane gestures through real input, the piano roll's lane included (Ctrl+drag copy, trims, same actions as the Tracks lane). |
| `ui/tracks/crossfade_drawing_tests.rs` | Test-only: the complement fade drawn under an overlapping clip. |
| `ui/tracks/waveform_law_tests.rs` | Test-only: every waveform painter draws its heights through `waveform_scale` (quiet peaks by the square root, gain before the law, the law as a parameter). |
| `ui/tracks/groovebox_pattern_wins_tests.rs` | Test-only: a Groovebox track's clips draw dimmed while its Play runs. |
| `ui/tracks/lane_click_tests.rs` | Test-only: what counts as a double click in a lane. |
| `ui/tracks/midi_instance_drag_tests.rs` | Test-only: MIDI instance edge hit-testing and drag position, grow and shrink. |
| `ui/tracks/midi_take_visual_tests.rs` | Test-only: a MIDI take's armed pulse and growing box, the note silhouette, the performed mark. |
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
| `ui/effects_ui/control_layout.rs` | What the panels derive from a whole control list, memoized per list until `effects::control_info_generation` moves (a rescan, a swap, a new slot): the promoted control, the module grouping (`control_layout`) and the knob formats (`effect_knob_formats`). |
| `ui/effects_ui/header_controls.rs` | The slot header knob (`draw_header_knob`), `bypass_toggle`, the chain power toggle and the pane's heading row (`chain_header`). |
| `ui/effects_ui/wrapper_bar.rs` | The wrapper bar: `wrapper_bar_panel`/`wrapper_bar_strip`, the tab strip, native-size caps and `wrapper_window_size`, the GUI scale and keyboard pills, the external-window button, the editor retry pill, the scale/keys/sleep/one-core pick appliers. |
| `ui/effects_ui/native_gui_service.rs` | Native GUI embedding: `PluginGuiAccess`/`NativeGuiAccess`, `draw_native_gui_or_fallback`, the hidden-GUI service schedule, companion placement. |
| `ui/effects_ui/instrument_panels.rs` | `BundledInstrumentKind`, `panel_knob_formats`, `seed_control_tapers`, `draw_instrument_panel` (the bundled instruments' own panels). |
| `ui/effects_ui/effect_window.rs` | An effect's editor window: `draw_effect_editor_window` and `SlimphonicApp::draw_effect_windows`, with the effect wrapper's key playing. |
| `ui/effects_ui/source_pickers.rs` | The wrapper bar's slot source pickers: sidechain and MIDI-in sources, the MIDI input claim picker. |
| `ui/effects_ui/chain_pane.rs` | The MIDI and audio effects pane: `draw_effect_chain_ui`, slot look, the one-row `draw_effect_row` and `draw_chain_group`, drop index and line (a dropped plugin lands in the block of its kind), slot editor request, `draw_bottom_panel`, `instrument_editor_view`; `slot_face` (the kinds whose box body is a live drawing, the Compressor, the EQ, the Stereo Imager, the Wummsgeber, the Flanger and the Phaser) and `face_with_knobs` (a face's skeleton: the square drawing at the left, a column of small knobs at the right). |
| `ui/effects_ui/add_menu.rs` | The pane's one Add button (`draw_add_button`, the three-line "+" box, measured) and its menu: a search field over `file_browser`'s `draw_plugin_type_menu`; `RowPlugins`, what the row knows of the installed plugins. |
| `ui/effects_ui/instrument_window.rs` | The instrument editor windows: `draw_instrument_windows`, `draw_instrument_window`. |
| `ui/triadic_synth_ui/display_tests.rs` | Test-only: the oscillator display blocks' geometry, scrollbar edits and scope ring. |
| `ui/triadic_synth_ui/lfo_pane.rs` | The Triadic Synth's LFO→Osc pane left of the Osc rows, one narrow column (Bram's layout, 2026-11-04): the SIN TRI SQR / SAW RND1 RND2 matrix (the Mod section's small pills); Free / Sync left, Retrig right; rate (`rate_control`, no value line), phase and jitter, fade in and fade out under rate and phase (`knob_column`); "Targets" with a row per oscillator (name, a lit `dropdown`, a signed depth knob (right raises the target from its setting, left lowers it), evenly apart, centred on one line: lesson 26); a level line per heard row across the gap to its Osc row's middle (`ropes`). |
| `ui/triadic_synth_ui/scope.rs` | What an oscillator display shows: a static waveform cycle, noise, or a live chaos phosphor trace. |

## Fonts

- **GUI:** `egui` + `eframe` — immediate-mode, self-contained (X11/
  Wayland + OpenGL only, no system GTK/Qt). The face is DejaVu Sans
  Condensed (`assets/fonts/`, tracked, with its licence; DejaVu Sans Mono
  for monospace), set up by `fonts::font_definitions()`: DejaVu alone, egui's
  built-in fonts compiled out (`default_fonts` off), no emoji fallback, so a glyph
  DejaVu lacks draws as a box (`icons.rs` checks every icon; Play, Pause, Stop and
  Record are painted, `icons::paint_icon`). Tight on purpose: `fonts::text_breathing_room` (two
  measured spaces) is added on top of tabs', pills' and buttons' own
  padding. Anything that measures text headlessly (panel probes, width
  tests) uses `fonts::context()`, a context with these fonts at the
  window's scale, never `Context::default()`.

## UI layout and panels

What each region and each plugin panel does, in full: `docs/ui-layout.md`. Read the entry for the
region or panel you are changing before you change it.

# Lessons

One line per lesson of `StyleGuideAndTips.md`; the full text, with the examples and the
reasons, is in `docs/ui-lessons.md` (read the lesson before working in its area). Lessons 25, 26 and 27 follow in full.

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
- **Clipboard keys** — Ctrl+C/X/V arrive as `Copy`/`Cut`/`Paste` events, never key presses: read them through `timeline::clipboard_events`. Paste arrives only while the OS clipboard holds text, so a copy writes a marker (`ctx.copy_text`).
- **Layer rule** (`widgets::popups`, `CABLE_ORDER`) — Background panels; the Mixer's cables on `Order::Middle`; dialogs, menus and `ComboBox` lists on `Order::Foreground` (a dropdown opened from a dialog is submitted later, so it lands above); tooltips, drag ghosts and plugin overlays on `Order::Tooltip`. Never lift a dialog above Foreground to beat something painted at Foreground: lower that something.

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
| A filter or search field | `widgets::filter_field` |
| A message in a plugin panel | none: a panel shows no message text. Its own warnings and failures sit behind `widgets::callout(.., CalloutKind::Warning, ..)` beside Browse (closing its popup drops them), neutral facts behind `CalloutKind::Info`; outcomes go to the Status bar (`KitWindow::post`, `InstrumentWindowAction::Status`) |
| Menu entry (context menu, `menu_button`, `picker_popup`) | stays a flat egui entry, marked `// not a pill: <why>`; a top-level menu opens through `context_menu_until_closed` / `menu_button_until_closed` (closes on `ui.close()` or a click outside; egui 0.32 closes on every click otherwise) |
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

**Borders** (Bram, 2026-11-10): every outline is `theme::BORDER_WIDTH` (1 px), drawn
`StrokeKind::Inside` on a filled face so it never grows the shape; a line that is not a
border (curve, grid, playhead, cable) says so with `// line, not a border: <what>`
(`no_border_wider_than_one_pixel`).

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

## 27. The gaps of a plugin panel: three numbers from `panes.rs`

Bram, 2026-12-06: panes sat too close. A panel never types a gap or a `ROW_GAP`/`PANE_GAP`
const of its own (`button_audit.rs`, `plugin_panels_take_the_gap_between_panes_from_panes_rs`).

- `widgets::PANEL_ROW_GAP` (6): between panes in a row, between pane rows, and between a
  graph, scope or strip and the pane row beside it.
- `widgets::TOP_ROW_GAP` (8, the panel's outer margin): between the top row (Init, Browse,
  the preset bar) and the panes under it, by calling `top_row_gap(ui)` right after that row
  (it subtracts the item spacing that follows).
- `widgets::BLOCK_GAP` (3): between the parts of one block (a waveform and its scrollbar, a
  curve and its readout, the pills of one group, the Sampler's info strip and piano strip).

A panel of pane rows only sets `item_spacing = vec2(PANEL_ROW_GAP, PANEL_ROW_GAP)`; one that
stacks blocks with parts (the Sampler, the Saturation) sets the vertical spacing to
`BLOCK_GAP` and adds `PANEL_ROW_GAP - BLOCK_GAP` between a block and a pane row. Not standardised: the
Drum Kit (few panes; its own spacing below its top row), spacing inside a pane
(`KNOB_SPACING`, `PILL_SPACING`, `PANE_MARGIN`), the preset bar's `BAR_GAP`, the Triadic
Synth's column gaps, the Parametric EQ, Meter Bridge, Groovebox, Schrittmacher and Luthier
layouts, and the DAW chrome.

## Selection visuals

A selected clip or note is outlined 1 px in `palette().selection_stroke` (the brightest
grey, the clip-text tone); a note's outline is drawn inside its edge (`StrokeKind::Inside`), near-white
when selected and the pure accent (`clip_fill`) when not, no glow; a selected note is only outlined (its fill shows its velocity by
`widgets::level_fill`, the Groovebox colour law); its velocity bar and the selected EQ band
fill with `selection_fill` (the five note lanes' bars too). There is no yellow `selected_note` any more. The Tracks
ruler's clip-range band is `daw_accent` at 0.35.

## Testing

- Panel tests sit in `*_tests.rs` / `tests.rs` beside the panel (`ui/effects_ui/gui_scale_tests.rs`, `ui/lfo_macher_ui/tests.rs`, `ui/tracks/*_tests.rs`); drive egui headless (`headless_frame::run_frame` with raw input events, never `Context::run` directly), as the neighbours do.
- Audits that read `src/ui`: `button_audit.rs`, `widgets/popups.rs`, `icons.rs` (all in `docs/guards.md`): a new widget builds on `pill_core`.
- A viewport's commands are reported under `ViewportId::ROOT`. `docs/recipes.md` has the rest.
