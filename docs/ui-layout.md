# GUI: the regions and panels in full

Moved from `src/ui/CLAUDE.md` so it does not load with every GUI file. Read the region or panel
you are changing before you change it. The region names themselves are in the root `CLAUDE.md`.

**Windowing backend:** the app is always an X11 client (its event loop is forced to X11).
On a Wayland desktop it runs under XWayland; fractional scaling under some compositors
may render it slightly soft (a compositor setting, not ours).

## UI layout

Five-region `eframe` layout. These are the agreed names for each
region — use them consistently in code comments, commit messages, and
conversation, not ad hoc descriptions like "the left panel":

- **Top menu** (`TopBottomPanel::top`, id `"top_bar"`, `ui/top_bar.rs`)
  — full width. Beside File the Settings menu (`draw_settings_menu`): Audio… (first) opens the audio settings dialog (`draw_audio_settings_dialog`: device, sample rate, buffer, backend, status lines, and on Windows "Driver:", the installed low-latency drivers and "None", grey with the reason as its hover while none is installed: a pick posts "Opening {name}…", opens the driver a frame later (`ask_for_driver`, a Buffer pick under a driver too) and is saved, or is refused in the Status bar while the old stream plays on; closes on Escape or a click outside); Control scheme… opens its dialog (`ui/controls_ui.rs`); UI scale (`ui/ui_scale.rs`) is a submenu of 90 to 200 %, saved in `settings.json`; a step is inactive when the screen would hold less than 1024 x 600 points at it; a pick closes every other window and destroys every plugin GUI, and the main window keeps its pixels, growing only below 1024 x 600; Collaboration… opens a modal with one field, "Your name" (the name others see in a shared song, `app_presence.rs`), Save (Enter) and Cancel (Escape). Leaving the project (Quit, File > New, Open) asks (`ask_leave`), always "There are still unsaved changes.", but only for a project that is not a saved folder: a song saved to a folder asks nothing, it is written (the same save as Ctrl+S; a read-only window writes nothing) and left, a
  never-saved one Quit without saving / Save and Quit (Save As) / Cancel (Open has no Save As), a package with changes Save and Quit (which saves and packs first) / Quit without saving / Cancel (New and Open: Save and continue / Continue without saving); an empty untitled
  session and a clean saved project leave unasked; the title's " *" means a change is not yet
  on disk. **The welcome screen** (`ui/welcome_dialog.rs`, Settings > Welcome screen…) is a modal
  without a title bar, every text but the title at the app's font size and one line spacing
  (`LINE_SPACING`): two boxes of equal width and rows of one form and height (three lines), a line between them. Get ready: Playback
  (where the sound goes, with Test unless nothing plays; right under it a line whose link opens the audio
  settings, the same dialog as Settings > Audio…, over the screen), Recording ("Records from" the
  system's default input, whose Test records 3 s in memory, closes the input and plays them
  back once, or "No input device" without a button; either Test ends a running recording, as
  closing the screen does), Samples (the starter pack once
  published: its state in the row's line and one button; no row once it is there), Plugins (Find…, where the
  catalogue is available). Start: the first song in `assets/songs/demo`, a Choose dropdown of
  `templates`, Start empty; the first two are inactive while their folder is empty. Every button has one width, the widest's. Under them
  a line, "New here?" with three tabs and two triangle buttons (the topic before and after, greyed at the ends) over
  another line, and one topic, opening on the first and never saved. A tab, a triangle or the Left and Right keys
  (not while a value box, a dropdown or a question has them) change it: the old one slides out and the new one in,
  0.2 s, neither taking input meanwhile. The area is as high as the tallest topic, so nothing under it moves. While
  the first topic has not been left, 10 s without input nudge it 14 pt left and back (the next topic peeks in at the
  right), and again every 10 s; an idle screen asks for no other frames. **Getting around**: the window map (the Tracks
  pane in two parts, Tracks and Clips) with six steps (1 to 3 down the first column, 4 to 6 down the second; the
  hovered step lights its area). **Creating music**: two texts side by side, under them a knob bound to nothing and,
  level with it, two bars, five rows high and without a key column, of the piano roll's own note grid
  (`piano_roll::draw_practice_grid`, never marking the song changed); Space starts and stops a loop over them at the
  song's tempo, each note sounding the Test tone at its pitch, and leaving the topic or any button but the foot's
  checkbox stops it; the texts name the control scheme's keys. **Playing notes**: "Your computer keyboard plays
  notes" (names the song's key; a piano without labels over the notes the letter keys play in the song's scale; a
  letter, only on this topic, or a click sounds the Test tone, the Triadic Synth's Saw at full Chaos, at that pitch,
  silent while the input's Test records). Then a foot with "Show this when Slimphonic starts" (`show_welcome` in `settings.json`) and Close
  (Escape), which also shows the starter pack in the Browser when it finished downloading while
  the screen was open. The middle scrolls
  when the window is too low. It opens at start unless that box is off, a crashed session is
  reopening, or the run is `--safe-mode`, `--self-test` or a smoke run. Only Close and a song to
  start with (demo, template, empty) close it; Manage plugins, its own window, opens over it. **About Slimphonic…**
  (`ui/about_dialog.rs`, the last entry, under Welcome screen…) is a modal: version, links to
  slimphonic.eu, GitHub and Licences (the installed doc folder, else the project's page), and
  under "Something not working?" the details line with Report a problem… (a GitHub new-issue
  address with title and body filled in; nothing is sent by the app) and Copy these details;
  Close or Escape. A start that reports a crash pins its Status line, with "Report…" opening this dialog. File > Save Version… (Ctrl+Alt+S) names and keeps a version; File > Versions… opens the Versions modal (`ui/versions_ui.rs`, state in `app_versions.rs`; disabled with "No versions yet"): kept versions, a separator, the automatic ones; pick a row, then Revert or Cancel; F2 / the row menu renames, Delete removes. Global transport (Play/Pause, Stop, Record), tempo, time
  signature with the unlabelled swing knob beside it (`swing.rs`) and the computer keyboard's key
  selector (root, scale, octave) after it, before Grid, project name, the CPU popup (its
  Threads rows read "using k of N cores" and "n of M workers real-time", M being
  the workers the mixer can use, in the warning colour while RealtimeKit refused
  some (`workers_text`), and end in an "Increase DAW priority" pill while fewer workers are
  real-time than the mixer could use, after a Stop retried; it runs `pkexec`
  once, `app_rt_raise.rs`) (Sample
  Rate / Buffer / Backend / Output — the Output row's "Reconnect audio" pill relinks the
  outputs to the playback device under JACK (the app also does that by itself within a second
  of noticing them unlinked, `check_output_links`) and reopens the stream on ALSA, refused while
  a take records there; moved off the bar itself and into one button's popup
  so they don't crowd it; the master clip's own oversampling factor,
  a third control that used to live here too, is no longer user-
  facing — `audio::default_oversampling_factor` alone decides it now,
  keyed off the project's sample rate), the **tempo field** (stopped it shows the tempo at the playhead without adjustments, playing the tempo heard; one decimal at rest and while dragged so it does not jump between 120 and 120.5, up to two decimals while typed; an edit always changes the start tempo, and the Status bar says so when a tempo clip sets the tempo at the playhead; only a start-tempo edit asks to restretch) whose right-click menu (`draw_tempo_menu`, `app_tempo_menu.rs`) has "Tap" (the menu stays open; `tempo_tap.rs`) and the checkable "Show tempo row" above the sync entries and, under them, the active sync mode's offset field ("Send offset" or "Follow offset", ms, -100..=100, drag with the fine key for 0.1 steps, double-click resets, beside its share of a sixteenth at the current tempo; none in Internal; `draw_sync_offset_field`, saved in `settings.json` per mode), then, under a separator, the **Ableton Link** checkbox (`ui/link_ui.rs`, `link_view`: "Ableton Link: Disabled", or "Ableton Link: Enabled (2 peers)"; a checkbox, not a fourth radio, because it combines with Send MIDI clock and turns Follow MIDI clock off, with a Status line) and, shown only while it is on and indented under it, "Start Stop Sync" (saved; off by default). While Ableton Link is on, the tempo field shows the session's tempo and a peer-count digit in the accent colour sits where Follow shows "EXT" ("0" alone, "9+" past nine; the digit carries no name), the field's tooltip reads "Ableton Link: Enabled, 2 peers" ("no peers" alone; after 10 s alone it adds "No peers found. Other Ableton Link apps must be on the same network, and a firewall must allow UDP port 20808.") and the field stays editable: an edit changes the project's tempo and is sent to the session. While a quantized launch waits (Play with peers) the Play button's face fills from the left with the bar's progress, under the icon (`paint_launch_fill`; Escape or a second Play cancels), and the **Controls** dialog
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
  Master's too; LADSPA has no reset). The MIDI button (the Top menu's dialog-button width, `top_menu_button_width`, shared with Links) opens the device table, one line per device: the power glyph (`power_toggle`, enabled), the name
  (weak when lost) with "(not connected)", "→ <claiming track>" and a red "(failed)" (the error on hover)
  after it, and in the last column right-aligned the "MPE" pill of a present device or a "Reassign"
  dropdown of a lost one (the connected devices as selectable rows, as the Bus window's source rows).
  Key presses show only on the button. Under the table, after a separator, two weak lines say devices
  connect by themselves and a fixed Instrument is claimed on its Generic tab ("Claim MIDI device:").
  The **Play helpers** group sits in Settings > "Play helpers…" (`ui/play_helpers_ui.rs`): a
  Grid assist pill with the Top menu's grid beside it, read-only ("Grid 1/4"); Strength, a knob
  0..100 % with its value, inactive while Grid assist is off; a Latch pill. Grid assist and
  Strength are saved per machine, Latch starts off.
  **Tutorial mode** sits in Settings > "Tutorial mode…" (`ui/tutorial_ui.rs`), a modal: Webcam (a
  dropdown, asked for at each opening: "Looking for webcams…", "No webcam found", "The system does
  not allow access to the webcam", a kept one that is gone "{name} (not connected)"); Microphone
  (the interfaces' picks as the Recording dialog names them) with the voice-over track's level
  beside it; "Add voice-over track" (a muted Recording track "Voice-over" at the end, one undo
  step; greyed while the song has one on that input); the "Tutorial mode" pill, lit while on,
  greyed without a webcam; two weak lines about the screen recorder and the muted track; Close (or
  Escape), which leaves the mode as it is. The webcam and microphone are kept in `settings.json`;
  the mode is off at every start.
- **Status bar** (`TopBottomPanel::top`, id `"feedback_row"`) — full
  width, 22px, directly below the Top menu. Transient feedback only: one
  notice (`SlimphonicApp::status`, `app_state::StatusLine`) with a severity.
  An Info (a confirmation or progress line) is drawn in the text colour and
  fades out after 4 s; a Warn (degraded but working, or an action refused;
  palette `status_warn`, drawn after the warning sign) and an Error (a failure to act on; `status_error`)
  stay until replaced or until the bar is clicked, which also copies the full text to the OS clipboard; a notice posted with
  `status.pin(key, ..)` (`StatusLine::pin`) keeps a notice of a STATE beside it, drawn first through the same
  `draw_status_notice`: it stays until its cause ends (`unpin`) or a click on its text dismisses it (it
  returns only with other text); the read-only notice of a song open elsewhere is the first.
  A notice posted with `status.offer(text, StatusAction)` carries a one-click pill before its text (the text is cut short at the row's end, its hover showing all of it) and stays likewise
  until replaced, dismissed or acted on. The one offer today is `StatusAction::AdoptTempo`: a take
  recorded while a MIDI clock or Ableton Link set a tempo that differs from the project's by over
  0.01 BPM says "Recorded at 128 BPM; the project is at 120 BPM." with a "Use 128 BPM" pill;
  a click makes it the project's start tempo, one undo step, no restretch question. A writer picks its
  severity with `status.info/warn/error`. `StatusLine::post` is the one rule for notices arriving
  together: the same notice again only restarts its time, and a newcomer never replaces a more
  severe one younger than `HOLD_SECS` (1 s); `post_limited` adds a per-source minimum interval for
  sources that repeat (plugin log, restart notices). Beside it: live drag-and-drop status, and the controller-link
  readout ("param (track · plugin) ← device CC n", greyed while half of the
  pair is missing) with the Link button, left of the note monitor
  (`ui/links_ui.rs`; the Link button always opens the Links dialog, Ctrl+L
  links the pending pair at once). Not a right-click
  menu — that's a separate, unrelated concept (context menus on tracks/
  clips).
- **Browser** (`SidePanel::left`, id `"file_browser"`, `ui/
  file_browser.rs`) — fixed width, always visible. Hidden files and folders are never listed, in any browser or picker (`polled_cache::read_dir_entries`). A "Browser" heading
  (no separator) over four tabs on `widgets::tab_strip` (touching, one
  shared border between neighbours; the top of the strip level with the
  Tracks pane's separator line): Samples, Instruments (its "Discovered" grouped by
  `PluginCategory`, "Native" flat), Effects (Native and Discovered each grouped by type, `effect_type_groups`: a "MIDI"
  group first (every plugin `PluginPrefs::kind_of` calls a MIDI effect, the bundled Arpeggiatore and
  third-party alike, with no Category menu), then the `EffectGroup`s, Vocal among them, the user's
  choice else the CLAP category; its From web lists `midi-effect` entries too; a filter flattens both), Clips (every droppable library
  clip, grouped `Project MIDI` (a configured Schrittmacher lists here with the ▦ glyph),
  `Project automation` (a configured LFO-macher lists here with the ▦ glyph),
  `Generators` (the two templates, "Schrittmacher (for MIDI)" and
  "LFO-macher (for automation)"; the LFO one drags onto an Automation lane)
  and `Browse for more` (a heading like the others);
  its `.mid` file rows import on a click, and drag onto an
  Instrument or Group lane to import and place, `DragPayload::MidiFile`). There is no Web tab
  (removed 2026-10-31): the catalogue is the plugin tabs' From web section and the Manage
  plugins dialog. The Samples tab opens with a `Project` section (the
  project's sample clips, or "no project samples yet"; a row's right-click menu has
  Rename and Delete (a clip has no colour of its own: its dot is its first placing track's, grey unplaced): Delete is one undo step that removes the clip and its placements and moves
  its WAV to the wastebasket as the broom does, a file outside the project's `samples/`
  being left alone; clips named alike up to a final lowercase letter after a digit
  (`names::letter_group`, two or more: "Vox take 02a", "02b") are one foldable row of the stem at
  the first one's place, folded at first (egui memory, not saved), its one menu entry Rename
  renaming every clip and keeping each letter in one undo step; an icon-only broom pill
  right-aligned on its heading cleans up unused samples and WAVs when the project has a folder; a `Sort` pill sits at its far right, and the Clips tab's
  `Project MIDI` heading carries one too),
  then, under one separator, a `Libraries` heading over the libraries (an empty
  list starts with the starter pack, `starter_pack::PACK`: `Download the starter pack`; it fills
  `~/Samples/Slimphonic Starter Pack`, an ordinary library, and shows megabytes and Cancel while
  it runs; a sample file row's right-click menu has Rename and Delete, no key: Delete moves the file to the system wastebasket as one undo step, no question asked, Ctrl+Z brings it back (`SlimphonicApp::delete_sample_file`, `platform::trash`; on Windows a file the Recycle Bin cannot take asks "Delete for good?" first, and a yes clears the undo history); refused while the open song uses the file (a track's sample, a library clip, what a plugin state names, a kept version) and in a read-only song's folder; the selection goes to the next file in its folder, the previous one for the last; never a folder or a library heading; the Filter box of every tab is `widgets::filter_field`: no separator under it; with text it shows a dim X at its right edge inside the field, and a click on it or Escape in the focused field empties it; the Manage plugins filter and the Add menu's search are the same widget); the tab ends in a bottom row with
  Manage libraries at the left and `Gain` plus the `Preview gain` knob at the right edge (-24..0 dB,
  default -6, double-click resets, saved as `preview_gain_db` in `settings.json`, never the song: a
  Browser audition goes straight to the output, past the Master effects).
  A **SoundFont** (`.sfz`, `.sf2`) is a row in its folder, among the sounds, its sound folders
  ordinary folders below it: its own icon, then at the right in weak text the size of what it
  needs (texts and sounds, or the `.sf2`). An `.sf2` row unfolds (its arrow, or Right) to its
  presets by bank and number, rows that preview, drag, filter and Enter as an `.sfz` does; the
  file's row stands for its first preset. One preset is the path
  `<file>.sf2/<name>.<bank>-<program>` (`file_kind::preset_path`), so picker, arrows, drag, bar,
  undo and songs carry it like a file. For an `.sfz`: the hover gives name, folder and the number of sounds. A `.sfz` that
  another file in the library includes is a fragment and is not listed, here, in search hits or
  in the preset picker. Both come from the library's index, built on its worker: until it has
  read the folder, every `.sfz` shows, without a size. A click or Up/Down plays one note through
  the preview: the sound of the region middle C starts at velocity 100 (attack regions, default
  key switch), else of the nearest key, at its own pitch; before the index has read the file a
  worker reads it, and the sound plays if the row is still selected. One that cannot be read or
  has no playable sound says "<name> could not be played: <reason>". What a SoundFont becomes is
  one rule (`soundfont::drop_sound_font`), for Enter, a double click, a drag from here and files
  from the system alike: a drum kit (`sfz::is_drum_kit`) is a Drum Kit, anything else the
  SoundFont Player, a new track taking the file's name, one undo step. Enter and double click
  always make a new track. A drag (`DragPayload::SoundFont`) let go on a track holding the player
  loads it there (a drum kit too), a drum kit on a Drum Kit track loads there, on every other row
  it makes a track below (the gap under the row lights instead of the row), below the tracks or on
  the Mixer's empty space at the end; a frozen or held track refuses it. Several files make a
  track each, at the end. A part that an `.sfz` beside it or one folder up includes is refused,
  naming the whole. In the player's window a drop loads there; a drop on a Drum Kit window is a
  drop on its track (no pad lights under it); a Groovebox window imports it; another editor window
  takes nothing. Its row menu has Add as Drum Kit, Add as SoundFont Player, Rename and Open
  Folder, no Delete. A Drum Kit's and a player's track menu has "Open in" the other of the two:
  same track and name, one undo step, pad changes not carried over, greyed with no SoundFont
  file; both also have "Collect anyway ({size})" while the song collects and the SoundFont is
  over 20 MB.
  `BROWSER_MIN_WIDTH` is measured, not guessed: the fit test
  (`tabs.rs`) checks the last tab's right edge fits at that width.
  Nothing in the Browser sorts per frame: project clips list in library (creation) order, and a
  `Sort` press reorders the libraries themselves by name in natural order (`sort_sample_library`,
  `sort_clip_libraries`; one undo step, saved with the project). A typed filter still ranks.
  Keys typed into a text field are that field's: the field that had the keyboard when the frame
  began (`ComputerKeys::text_field_at_frame_start`, noted before anything draws) turns the Browser's
  Enter, arrows and Left/Right off (`BrowserKeys::for_frame`), so an Enter confirming a search, a
  rename or a dialog field never adds the selected row. The Browser's own Filter box keeps Up/Down,
  and its Enter adds a row only when an arrow chose it since the text last changed and since the box
  gained focus (`BrowserFilters::chosen_from_box`); otherwise Enter applies the query at once and the
  box keeps the keyboard. Editing a Filter box's text clears that tab's selection. Tab in the
  Filter box moves the keyboard to Tracks like Tab on a row (`handle_fixed_keys` takes Tab
  whatever has focus; egui's own traversal would step into the sample rows).
  **Ctrl+PageUp / Ctrl+PageDown** switch to the previous / next Browser tab, wrapping, while the
  Browser has the keyboard (`Action::BrowserTabPrev/Next`, `LeftTab::stepped`). The selected row's
  cursor is `plugin_pane_stroke` grey while the Browser has the keyboard, `pane_fill` otherwise
  (`selected_row_fill`).
  Every Browser row that is a folder on disk (a sample library's heading and its folders, an
  Online libraries service row, a folder of the Clips tab's `.mid` browser) has "Open Folder" in
  its right-click menu (`open_folder_entry`): the system's file manager shows it
  (`web_catalog::tools::show_folder`: `xdg-open`, not egui's `open_url`, whose `webbrowser` would
  hand a `file://` folder to the web browser); inactive while the folder does not exist, a failure
  to start the opener a Status bar line. The plugin tabs' groups are categories, not folders.
  The Samples tab organises its folders (`app_sample_folders.rs`). A folder row's menu has New
  folder, Rename and Delete, a library heading's menu New folder: the new folder's name opens for
  typing, and undo removes it while it is empty. A file, a `.sf2` or a folder dragged onto a
  folder row or library heading moves there as one undo step (the row is outlined while it would);
  its own folder takes nothing, nothing moves into itself or onto a taken name, and a move is
  only ever a rename (another disk is refused). An instrument is never parted from its sounds: an
  `.sfz` alone, a folder holding one that needs a file outside it, and a folder of sounds of one
  the Browser has read are refused, naming the folder that holds it all. Clips and the Sampler
  follow a move as they follow a rename; both, their undo and redo too, are refused while a
  plugin's state names something inside (a Drum Kit pad, the SoundFont Player), and inside the
  open song's folder only what lies in `samples/` moves, and not a file a version saved by name
  uses. A Project row moves nothing. Delete asks,
  naming the number of files, and puts the folder in the wastebasket, which alone brings it back;
  it is refused while the song uses a file inside. A library's own top folder is neither moved nor
  deleted.
  The Samples tab's `Online libraries` section has a row per service, a tree row like a
  library folder's: the triangle or the name shows or hides that service's downloads (its folder
  under the download root, ordinary sample rows, "No downloads yet" while empty), and an
  underlined link in parentheses after the name ("download samples", "download SoundFonts", or
  "open" for a library the user added) opens the Online libraries window on it; the name is cut
  short first so the link always shows. Like a library's heading, the row is no
  keyboard item (the arrows pass over it); the folders and files under it take the keys as a
  library's do (`with_sample_tree` finds a folder's tree, library or service).
  **One tree navigator for every Browser list** (`handle_tree_navigation`, `NavRow`): while
  drawing, each visible row registers its key, depth and, for a folder, whether it is open; one
  call after the rows reads the keys. Up / Down step to the previous / next visible row;
  **Right** opens a closed folder and the cursor stays on it, on an open folder it steps to the
  first child; **Left** closes an open folder, else steps to the parent; **Enter** folds or
  unfolds a folder and on a leaf acts as a double-click does (adds the sample or plugin). The
  Samples tab's library and Online service headings (rows at depth 0, so Left on a top-level
  folder climbs to its library) with their folders, the Instruments and Effects tabs' headers (Native, Discovered,
  From web, Hidden and the category groups: `fold_header`, a `NavItem::Group`, selectable, its
  fold egui's own `CollapsingState`, found by the id the header derives) and the effects pane's Add menu all use it; the Add menu
  reads Left and Right only while its search box is empty (otherwise they move the caret).
  The Clips tab registers flat rows with its own (the whole tab one scroll area) and reads Left
  and Right itself for its `.mid` folder.
  A From web row whose plugin is installed (an update waiting) drags onto a track like
  Instruments/Effects rows do (`web_tab.rs`). Both tabs draw through one path: `PluginSection { title,
  plugins, grouped }` per section, `Grouping { labels, group_of }` for Instruments, `effect_type_groups` for Effects (MIDI,
  then `PluginPrefs::effect_group_of`, both sections; Instruments: `plugin_prefs::PluginPrefs::category_of`, Discovered
  only), `PluginListCtx` for the shared arguments, header ids salted per tab; the UI only
  calls the resolver. The Instruments and Effects tabs list "Native" (a plugin loaded from a
  bundled plugin's own directory, `AnyPluginInfo::is_bundled`, never by its "Slim " name),
  "Discovered" (both collapsible entry points, open by default; both tabs end in an always
  visible "Manage plugins" button, as the Samples tab ends in "Manage libraries", which opens
  `ui/plugin_manager.rs`; its tree has a ★ pill right of the Filter that keeps only the catalogue's editor's picks, ANDed with the Filter, on at first start and saved in `settings.json` as `plugin_picks_only`; its footer has a left-aligned Rescan pill, `rescan_plugins`, which also loads again the libraries skipped after they crashed a scan), **"From web"** (closed by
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
  the reason on hover (`draw_unloadable_rows`; a quarantined library too, a web install beside its
  status, with the start-up re-check's reason when it stayed out).
  Every plugin row there has a right-click menu: Hide (Unhide on a hidden one), a Category
  submenu on a non-bundled instrument or audio effect (every category or effect group, the current one checked, and "Use
  default (<label>)" while the user's own choice is set; a deferred `PluginRowActions`
  action like Hide), plus Uninstall when Slimphonic installed it (`WebCatalog::record_for_path`); the Manual/Website/Support
  links left these tabs. Neither tab browses folders: the scan, the catalogue installer and
  Rescan cover every installed plugin (a file elsewhere goes into `~/.clap`, or `CLAP_PATH`).
  The pickers list `visible_plugins`; `plugin_facts` and a track already
  using a hidden plugin read the raw scan. A row's "Details…", or a double-click on an installed
  entry, opens the inspector (`ui/web_inspector.rs`) as its own OS
  viewport, placed through `WindowPlacements` under a per-entry key
  (`web_inspector::placement_key`).
- **Groovebox song pattern in the lane:** a Groovebox with no MIDI draws its pattern from 0 to the song's last bar as a faint clip (`lane_draw::draw_midi_instance`, loop points at every pass), not clickable and not in the model (`app_groovebox_song.rs`).
- **Groovebox row knobs:** Len writes its number in the knob's centre (`IntKnob::value_in_centre`, the small font, `fonts::SMALL_FONT_SIZE`); Offs and Vel show theirs on hover and drag.
- **Drag and drop of files** (`ui/tracks/os_drop.rs`): a file dragged in the app (a Browser sample or MIDI row) and one dragged in from the OS file manager are judged by one resolution and land through one path. The rows and the zones below the tracks resolve the drag each frame to one `DropTarget` (`take_drop_target`): `Lane { idx, beat, over }` (the track's row, the beat snapped, the clip under the pointer), `BelowTracks` (a new track), `Browser` (OS files only) or `Elsewhere`; an OS drag is first mapped to the payload of its first audio or MIDI file (`os_drop_payload`), so the same rows light up as for an in-app drag, with the same highlight. `land_files(files, target)` applies it, one undo step per drop (a ZIP and the files beside it too), one Status line. The OS stand-in for the pointer is `OsFileDrop::pos`, from `embedded_gui::main_window_pointer` (an X11 `QueryPointer` on the main window, on Windows `GetCursorPos` within its client area; read on the hover and release frames; `None` on the remaining systems, then the drop is Elsewhere). While files hover, the ghost beside the pointer reads "N files" (mid-pane without a position); Elsewhere has no tint of its own. Where the files land: on a lane, that track at that beat (several files follow each other end to end; a file the lane cannot take stays on its lane and is refused with the in-app line saying why); one sample file on a placed clip replaces that clip's sample; below the tracks, a new track; on the Browser, only into the Project lists (sounds in the Samples tab's Project section, MIDI files in the Clips tab), onto no track, and a file already listed is said to be ("<name> is already in the project."); elsewhere (no position, or nothing under it) on the focus track at the playhead, or on a new track. A **ZIP** is unpacked through the sound-pack path (`app_online_libraries::extract_pack_to_temp`: listed and checked like a plugin archive, macOS litter removed) into the project's download staging, the files given today's date so the 30-day prune of staged files leaves them, and its audio and MIDI files join the Project lists wherever the ZIP is dropped, placed nowhere. A ZIP without audio or MIDI files says so. Files that land on no list or track (not audio, MIDI, kit, project or ZIP) are named as skipped. A folder holding
  a `project.json`, or a `project.json` itself (`FileKind::Project`), opens that project through File >
  Open's own path (`request_open_project`, so its question about unsaved work comes first) and
  nothing else in the drop lands, the rest named as ignored; while a dialog is open, an export or a
  recording runs, nothing opens and the line says why. A kit file (`FileKind::Kit`) makes a new Drum
  Kit track with the kit imported (`add_drum_kit_track_with_kit`, `drumkit_ui::import_kit`), one undo
  step per kit; a refused kit (it does not parse, or none of its sounds is on disk) leaves no
  track and no step, and the Status line says why.
  (A project or a kit ignores where it is dropped: no row lights for one.)
  Save As is a file-like dialog (`draw_folder_picker_window`): the "Song name:" field first (prefilled with the project's name, `.slimphonic` shown after it; Enter saves), a rule, the browser of places (the way-up button and the path on one line with the small New folder button at its right end, then a list of one height that scrolls), a rule, two `form_row`s with the labels left and the pills right-aligned ("Save as:": Package | Folder pills, one `.slimphonic` file the app works on in a working folder beside it, or a project folder; `docs/session-model.md`, "Project packages"; it starts on what the song is, a package for one never saved, `ProjectHome::save_format`; and "Samples:"), and Save, which saves into `<browsed folder>/<name>.slimphonic` and creates it. The New folder button (every folder browser has it, `draw_folder_list`) opens a "Create new folder" modal (name field, OK / Cancel, Enter and Escape; a refused name shows red with OK off) that only makes an ordinary folder to browse into. Save As and Open start in the folder that held the last saved project (`settings.json` `project_folder`, written after every Manual save of a saved song), else in the user's home (Documents on Windows). A project row (shown without its suffix, marked "(project)") is no place to save into, and a refusal (a file of that name, a non-empty folder, a package or working folder of that name, a place inside another song, no name) shows as a red line under the buttons with Save off. Open picks a project row with a click and opens it with a double-click, whatever its folder is called; a `*.slimphonic` file is listed there too, marked "(package)" (never in Save As), and a package's working folder is listed as "(working copy of …; opens the package)". For a package with unsaved changes the quit / New / Open question has a middle button, Quit without saving (Continue without saving for New / Open), which drops them.
  Every dialog that opens in its own OS window (folder picker, library dialog, plugin manager, plugin inspector, `BrowseDialog`) is drawn through `widgets::dialog_viewport`, which closes it on Escape or its close button and calls `note_misdrop`; a content closure that must see Escape first consumes the key before it returns.
  The windows of their own that take no files (piano roll, automation editor, Bus window, plugin
  manager, plugin inspector, library dialog) each call `widgets::note_misdrop` in their frame; winit
  shows every X11 window as accepting a file drag, so a drop there posts "Files can be dropped on the
  main window, a track's plugin window or a pad" once (`take_misdrop` in `update`) instead of
  vanishing. The drag cursor itself is not changed (that needs the XDND relay on those windows).
- **Tracks** (`CentralPanel`, `ui/tracks.rs`) — **Up / Down** select the previous / next track in track order (collapsed rows and a folded Group's members included; the Tracks list scrolls it into view, `TracksView::scroll_to_track`), **Right / Left** with no clip selected make the selected track one height step larger / smaller (a selected Group steps its members; Right on a member a folded parent holds unfolds the parent), as undo steps like the +/- buttons; neither runs while the Browser has the keyboard or a text field has focus (`handle_fixed_keys`); **Tab** / **Shift+Tab** move the keyboard between the Browser and Tracks (`SlimphonicApp::browser_active`, as a click does; egui's own Tab focus move is cancelled) and the region that has it wears a 1 px black frame inside its visible bounds (`widgets::keyboard_frame`; the Browser's ends before its separator line); the header has "Tracks" over the names and "Clips" over the clip area, at the lanes' left edge (last frame's value), and at the clip area's right end, beside the Mixer, the Edit / Paint / Cut / Listen pills (`widgets::EditTool`, keys **1** / **2** / **3** / **4** when no field has the keyboard; `TracksView::tool`, not saved); a clip area too narrow for both leaves "Clips" out, one narrower than the pills cuts them off at the lanes' left edge (`widgets::HeaderArea`); below the last track each side shows its "Drop ... here" hint where it fits, the first lines level at the names' hint's place below the "+ Add" row (`drop_zones::draw_below_tracks_drop_zones`); **Paint** (with a clip picked up on the cursor, one that fits the lane) stamps on a press on empty lane space and a drag keeps stamping end to start on that lane, to the right or the left (`lane_gestures::empty_press`, `paint_drag_continue`; slots are `span_edit::PaintRun`, the piano roll's paint rule): the step is the picked-up clip's drawn length rounded up to the grid measured from the on-grid start, so every copy keeps the clip's offset (the exact length with snap off), fixed at the press; in Paint a click on a project clip's row in the Browser (a Samples-tab Project row, a Clips-tab MIDI, generator or automation row) loads it as the brush instead of unloading it (`BrowserSelection::clicked_clip`, read where the Browser's click unloads); a slot that would overlap any clip on the lane (earlier stamps of the drag too) is skipped by `PaintRun::reach`, the step runs to the next grid or bar line after the clip's end (`clip_placement::stamp_step`), the whole drag is one undo step (`StampAction`, `stamp_clips`), with nothing picked up the Status bar says "Click a clip first to pick it up"; on a clip Paint is Edit; an automation lane stamps the same way. Every stamp, a plain click in Edit too, keeps the picked-up clip's offset from the grid (`clip_placement::stamped_start`: its signed distance from its nearest grid line under the grid now, added to the snapped pointer beat; snap off: the pointer's own beat), and an Edit click stamps where it aimed even over a neighbour; in **Listen** a primary press held on a lane plays the song from the grid line at or left of the pointer (`Controls::snap` off: the pointer's own beat; `lane_gestures::lane_listen` reports it, the shared cut line marks it) and the release stops and puts the playhead and the start position back; a press on a sample clip (the one drawn on top, not on a frozen track) plays that clip alone from that line to its trimmed end through the Browser's preview voice (a `PreviewStream` the clip player renders into, `app_listen::ClipFeed`: the clip's own gain, fades and edge declick, the start ramped in, a second at the press and the rest a half second a frame; played at the track's fader and pan (`audio::pan_law`) alone, no Preview gain, effects or mute; nothing plays until its audio is rendered) with no transport, so `plays_locally` stays false; a press on a MIDI clip (not on a frozen track) plays that placement's song notes alone on its own track, so its instrument, effects, fader and mute apply, from that line to its trimmed end once, a note already held at the line sounding from it (loops expanded as in the song; one start tempo, so a tempo ramp inside it is not followed; `start_placement_preview`), silent after that until the release; no primary gesture edits (the lanes' primary paths are skipped where `EditTool::edits` is false, the secondary button acts as in Edit), the press is refused with a Status line while the song plays, an export runs, or (the song press only: a clip press starts no transport) a take would start; it plays locally (`SlimphonicApp::plays_locally`, shared with the export and Groovebox Play): nothing goes to Link peers or as MIDI clock and no outside clock steers it, and Escape, a lost focus, another tool, a dialog or a transport command ends it (`app_listen.rs`); in **Cut** one overlay per lane rect (`hit_test::finish_cut`, registered after the rows so it takes every press on a lane: no rubber band, move, trim, eraser stroke, clip menu, double-click or "+") draws the line at the pointer's cut beat (`CutLine`, snapped by `Controls::cut_snap`), over the row under the pointer until a press, then over the rows between the press and the pointer; a click (a one-row drag) cuts the clips under it, whatever is selected, a drag from one lane to another every clip the line crosses on the rows between the press and the release (an unfolded track's layer rows are each a row of their own (`segment_rows::CutRow`), its empty lane none: a click there cuts nothing and shows no line; a folded track is one row, all its clips; all clip kinds; not the tempo row, not frozen tracks, the first named on the Status bar), the right button also drops each shorter part, the copy modifier cuts on every grid line to the clip's end, Escape, a scroll or a pan drops the line; the overlay sits inside the scroll area after the rows so its scrollbar still wins, only rows on screen are reached (a release past the pane is clamped to it), a collapsed track and a folded Group's members among them: they are cut like any other row; the lane "+" button and the clip-name tooltips are inert in Cut; Ctrl+E (`split_selected_clips_at_playhead`) is the same `cut_clips`: both halves stay selected, a sample clip's fades are split with it (the left part keeps the fade-in, the right the fade-out), an LFO-macher clip's right part restarts its cycle; one `CutAction`, applied by `cut_on_lanes` through `cut_clips` as one undo step; the track list, top to
  bottom, one row per `Track` regardless of `TrackKind` (see the root `CLAUDE.md`, "Core data-model patterns"). Per row, left to right: a gutter holding
  the hierarchy's indentation (`ui/tracks/indent.rs`: one narrow dark
  bar per level of `track_hierarchy::depth`, `INDENT_BAR_WIDTH` wide,
  lit in the parent's selected-row colour, a plain one not painted on a Collapsed row; nothing else in the row
  moves, and the drag's insertion line starts where the landing depth's
  bars end; there is no reorder handle, a track drags by its background,
  name or a Bus's placeholder lane, never from an empty lane of a track
  with clips, which a later box selection takes), two small
  knobs side by side, Pan then Input gain (an Instrument track, a Reference track (Gain and Pan are all its level, no Mute or Solo, no Mixer fader), a Recording track with a bound input, or a Bus standing for a hardware audio Input; the gain
  knob carries a VU disc fed by the capture's latest block peak, `InputCapture::peak`; a plain Bus and an unbound Recording track draw none but keep the knobs and their values in the model, `Track::has_input_knobs`; only a Samples track has none, Bram 2026-11-28); every pan knob reads -100 % .. +100 %; the input stage, `audio::input_stage_gains`, the
  Mixer's `pan_law` normalized to unity at the center), name (a button —
  clicking opens whatever picker/editor/rename that kind's name button
  means, per `draw_track_name_button`; its right-click menu has "Add Track below", the "+ Add"
  menu as a pop-out: the new track lands right under the right-clicked track (the anchor even
  with several selected) and its subtree, in its Group if the Group takes that kind, else under
  the nearest ancestor whose parent does, the top level last; not on a Reference track), mute/solo (not on Automation),
  then the timeline lane. Deliberately not called "Sequencer." Mute and Solo only toggle: they
  never change which track is selected; switching Solo on for a muted track unmutes it (switching it off leaves Mute alone).
  **The reference strip.** Reference tracks (`TrackKind::is_outside_mix`) are not drawn among the
  song's rows, wherever they sit in `tracks`: `track_layout::compute` gives every row a `Segment`
  (Main or Reference) by kind and a y within it, and `content_height` (the add row, the drop zones)
  is the Main stack's. They are drawn by the same row functions (`segment_rows::draw_segment_rows`)
  in a `Panel::bottom("tracks_reference_strip")` pinned at the pane's floor, above the scrollbar
  footer (`TRACKS_FOOTER_HEIGHT`, the lower of the two bottom panels) and the effects pane,
  sharing the timeline's horizontal scroll and zoom, the lanes' left edge of last frame (`lanes_left`) and every overlay a row paints (loop range,
  grid). The Mixer's strip stands on Master's pane instead, so it carries an empty floor
  (`mixer::strip_floor`: the footer's height plus the pane's own bottom margin less
  `MASTER_PANE_LINE_OFFSET`, 13 px) that makes both strips level row for row. The list's floor
  (`list_floor`) is what those panels leave; the list's content clip is cut to its own area
  (`tracks::clip_to_list_area`: egui widens it by 3 px, so a row would paint and take presses
  over the pinned rows and the strip), the Mixer's list too. No row limit: it grows by a row per reference, and a reference takes every height state
  as a Samples track does (the strip is a bottom panel sized by `reference_height`, so an
  expanded one grows upwards; its height buttons hang at the bottom). A reference skips, by its kind, the row drag (`start_track_drag` only
  selects), Shift ranges (`click_track` ranges within one stack), the rubber band (`empty_press`
  starts none; the band's rows are the Main stack's) and grouping (`group_tracks`); its clips are
  dragged to and from the song's tracks as between any two Samples lanes. Selecting one shows its effect chain.
  The Cut tool works there: `finish_cut` runs once per segment on that segment's rows and lane
  area (the strip's after the scroll area), so a cut line never spans both; the eraser and
  Ctrl+V on a selected reference go through the shared lane and `track_holds_clip_kind` paths. Only
  + Add makes a Reference track; a dropped file never does, it adds a clip to one that is there.
  A reference's fader and output pan are no automation or link targets (`parameters::strip_knob_offered`); load clears a stored Mute or Solo.
  **A/B**: a reference row's Mute / Solo space holds one `daw_toggle_button` "A/B" (`draw_mute_solo`); lit
  means that reference plays instead of the song, one at a time, a click on the lit one returns the song, and
  the key left of `1` (physical Backquote, `app_ab.rs`) switches between the song and the last selected
  reference (not in a text field or a modal; listed in `FIXED_KEYS`). Runtime only (`AbState`), never
  saved or an undo step; the song returns on open, New, Export, Freeze, Bake and a deleted reference.
  A **sample clip** on a Sample or Recording lane carries its handles
  (`ui/tracks/fade_handles.rs`; the data is on the instance, the fades the
  lane draws come from `clip_mix::resolve_clips`, the same call the engine plays):
  a triangle in each top corner sets the fade length (it ignores the grid; where both of a clip's triangles are under the pointer, left of the point between them picks the fade-in and right of it the fade-out; a fade dragged into a manual one pushes it shorter), a circle at the fade's middle bends its curve by a vertical drag
  (one value, `curve::clip_fade_shape`: 0 the straight line, up towards a steep
  mirrored J that rises early, down towards a steep J that holds back), and a right press on a triangle, a
  circle or the gain semicircle resets it (length and curve back to automatic:
  the straight line, heard as a sine) in every
  control scheme. The eraser's sweep skips the handles, so
  a right-drag starting there erases nothing. The **gain semicircle** on the
  lower edge drags the clip's gain in dB (every selected clip moves together;
  a clip under 48 px has none). Each clip is drawn only where it is seen
  (`ui/tracks/clip_shape.rs`, per screen column): where a fade of a clip has another clip below it the
  two meet along that fade's curve (the upper clip under it, the clip below above it, the level the
  engine plays), with a 3 px void between the two fills, cut at the box's top and bottom and closing gradually where the curve runs flat along one (`clip_shape::Gap`, the one geometry of fills, waveform and edge lines; a selected clip that meets another gets its box's borders only where they are seen, the white edge line along the void doing the rest) (the clips are solid boxes in the row's track colour, a waveform in white, the name in black; what a lone fade cuts away is the track colour see-through, outlined); every fade's curve is stroked from the box's bottom corner to its top, in the track's colour, white when its clip is selected, and over a clip below as two lines, one on each clip's edge of the void, clear lane between; under a clip's body the clip
  below is not drawn, and a fade with nothing below is stroked as a curve inside its box. A box cropped
  past its sample keeps its bare tail only where no other clip plays. A silent clip (`plays` false) is not drawn, hit or grabbed. A press, a click and the hover belong to the clip drawn at that point (`clip_shape::sample_clip_at`, through `lane_gestures::lane_hit`: above a border's curve the clip below; a stub, a clip the resolver left out and a bare tail are hit by their whole box): select, the clip menu, rename, the eraser, the Listen press, a file dropped on a clip, the hover cursor and the start of a drag (a press with such an owner looks at its edges only; on the empty lane every clip's free edge is still grabbed from just outside); a clip another covers completely is not drawn, selected or not (a rubber band or Ctrl+A still selects it; its region is empty, so it has no handles). A clip's handles exist only where the clip is seen, and show while the pointer is in its seen part or it is selected; the gain semicircle sits at the middle of the columns where the clip reaches the box's bottom. A side whose fade has a clip below it is a **border** (`clip_shape::border_sides`): the border itself is the handle, a drag on it up or down bends the curve (one undo step, a right-click resets it), grabbed from either side of it; that side has a free side's length dot and curve circle (shown near its curve too) and no stretch grip. A grip in each lower corner (`ui/tracks/stretch_grips.rs`)
  stretches the clip to a new length: the clip redraws at once, the end snaps to the grid
  while Snap is on, a readout names ratio, tempo and bars, and the drop is one
  undo step; the clip's edge still crops. The Play menu's "Declick clip edges" switch is the
  project option for the 3 ms edge ramp. **What a press would grab lights up** (the mouse
  pointers stay as they are): the crop edge (`lane_gestures::edge_under`, the hit test the press
  and the resize cursor read; a handle under the pointer wins, none under Cut or Listen) gets
  `widgets::paint_crop_edge`, a 2 px `selection_stroke` line just inside the clip's edge, centred
  and shorter than the clip (off the rounded corners, never the Cut line's full height), also
  while the edge is dragged and for the grabbed clip alone; a stretch grip's two lines turn the
  same colour, 2 px, hovered and for the whole drag. Sample, MIDI and automation clips on a lane
  light this way (layer rows and folded lanes included), and so does the sections lane (its hovered
  edge, not while dragged); the tempo row does not. A dragged gain dot or stretch grip keeps its
  clip's handles shown. A single note in the piano roll lights the same line while its edge would resize
  (the press's own `edge_grab_inside`); the selection box's border keeps its own 1 px line.
  A double-click on a sample clip, or Open in its menu, opens the **Sample editor**
  (`ui/tracks/sample_editor_window.rs`), one at a time: the clip's whole source as it
  sounds, with 6 dB of room above full scale and a quiet line at plus and minus 100 %, what the clip
  trims away dimmed, a line in the selected clip's border colour at each end of the played part (drawn
  only, not dragged), its fades with their handles, always shown and larger than on the lane (a drag sets
  the length or bends the curve, a right-click makes it automatic again), the playhead; under it the
  controls in three groups between vertical separators. Gain: its label over a large knob (the clip's gain over the Sampler's slice Gain range, -24
  to +12 dB; the lane's gain handle sets values beyond it). Pills, two by two: Normalize (Off, Peak, RMS)
  and Reverse (greyed, saying why, on a sample of a minute or longer), over Remove DC and Swap L/R. Tune,
  two lines of a label, a small knob and a pill: Step (semitones) with Keep length (off by default: a tune changes the length; greyed, saying why, on
  a clip stretched to the song's tempo), over Fine (cents) with Keep onsets (greyed where it has no
  effect); both knobs set the clip's one tune. Each control changes this placed clip alone as one undo
  step; then a line saying what was done to its time and, where Keep onsets does something, how many
  onsets the full render kept (each a tick at the bottom of the waveform, where its attack sounds: the
  place an even stretch gives it) or that the stretch was too extreme to keep any. Space plays or stops the song, and the undo keys
  take the song's own steps. It closes with its clip or track, on an undo past the clip's creation and on
  Freeze.
  The **sections lane** (`ui/tracks/sections_lane.rs`, plan `20261210.Sections.md`) is one row between the
  ruler and the tempo row, one ruler-height tall (`app_sections::ROW_HEIGHT`), drawn only while the song has a
  section (no toggle; the last removal takes it away). Like the ruler it is pinned above the scrolling list;
  its height joins `track_layout::timeline_header_height`
  (`sections_row_height`) so the Mixer's rows stay aligned; the header column stays
  empty. A section is a bar over its span in `name_color::muted` of its name's colour (`color_for_name`) or its
  override, its name at the left, outlined 1 px when selected. A view goes in, `SectionAction`s come out
  (`apply_section_actions`). A body drag moves and an edge drag resizes through the clips' own `classify_press`
  and `resize_placement`, snapped to bars (with a key that ignores the grid: to the grid; Snap off: free), drawn clamped by
  `sections::clamp_edit` and committed once on release (one undo step); Escape ends the drag in egui and nothing
  commits. A double-click on empty lane makes a section from that bar line (`add_section_at`) and opens its name
  field; a click selects it (clearing the clip selection) and puts the start position at its start; the scheme's
  rename gesture or F2 renames; the right button follows `Controls::rmb_on_item` (removes, or the menu: Rename,
  Change color with its reset entry, Remove). Delete with a section selected removes only it; a click on a clip,
  a box selection or a click on a track deselects it. The **loop area** becomes a section three ways, all
  opening the one name field over it in the ruler (`SectionName::LoopArea`, a popup like a clip's rename,
  default name "Section n"): the "+" at its right end (hover "New section"), the scheme's rename gesture on it,
  and F2 when nothing else is selected (the last fallback of `rename_selection`). Enter makes the section over
  the free part of the span (`add_section_over`); with none free the Status bar says "No room: the loop area is
  inside a section"; Escape cancels; the loop area never changes.
  Sections show across the pane: `lane_draw::draw_timeline_overlays` (one painter for the loop tint and the
  sections, lanes and tempo row) washes each in its muted colour at `theme::SECTION_TINT_ALPHA` under the clips,
  and `timeline::draw_section_lines` draws a 1 px line at each edge over them and in the Tracks ruler; the
  spans are culled to the view once a frame (`sections_lane::visible_spans`).
  The **Tempo row** (`ui/tracks/tempo_row.rs`, plan `20261101.TempoEffects.md`) is the first item of the
  scrolling list, under the pinned ruler and sections row, outside `tracks`: it scrolls out of view with
  the list. It shows only while `TempoRowState::shown` is set
  (the tempo menu's "Show tempo row"), empty or not; hidden, it is no drop target and takes part in
  nothing. Its header has only the word "Tempo" (`header::draw_tempo_label`: an inert name
  pill, so it sits where an Instrument track's name does); a click on the header selects the row
  (`Selection::TempoRow`, which lights only the row and empties the MIDI and audio effects pane), and a selected
  row shows the standard height buttons (`header::draw_height_buttons`, keyed by `header::RowId`),
  which step only the row. Collapsed, the shared click band (`row::collapsed_row_clicks`) selects it, and
  a plain click while selected expands it, as for tracks. The Mixer holds a plain allocation of its
  height at the top of its own scroll area, so the track rows stay aligned. The lane is `automation_lane_gestures` with `LaneOwner::TempoRow` (double-click on empty
  lane makes a one-bar tempo clip at the tempo there and opens its editor, discarded if closed untouched;
  Ctrl+drag copies; its clips take the clip selection's click, box, selected stroke and placed-clip menu
  like a track lane's, the row's `TempoRowOutput` carrying the click, the clear and the menu), the clips drawn by `draw_automation_instances`, the tempo the song plays as one line
  in the playhead colour (clamped to the row's edges outside 40..300), and the start tempo as a triangle at
  beat 0 with a dotted hold line.
  While the tempo comes from outside (`SlimphonicApp::tempo_from_outside`: Follow MIDI clock, or Ableton
  Link; Send keeps the row working) the row is drawn inactive (`TempoRowView::disabled`: the
  pane's grey over the lane, the name in the inactive text) and inert: no lane gestures, menu,
  drop or start-tempo drag; it still selects and steps its height. The name's hover says why
  (`tempo_row::DISABLED_HOVER`). The map is already flat at the clock's tempo then (`played_map`).
  Above the list, pinned there (the ruler and the sections row are outside the scroll area; the wheel
  over them does not scroll the list, accepted 2026-12-14; the Mixer's stand-in for both is one band of
  `timeline_header_height` above its own scroll area), one playhead (`draw_playhead`, painted once by
  `draw_central_panel` after the rows, from the ruler to the floor of the list and the pinned strip, over
  clips and note names and under popups; no lane or ruler draws its own), the ruler (`ui/timeline.rs`'s `draw_ruler`, returning a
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
  A ruler click while something plays also moves that playing position
  (`PanelResult::seek_to` to `seek_editor_to`: the song's start position stays).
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
  the Group's x, left of any input knobs; no number beside it, the thin rows below show the amount) and folds them the same way (`toggle_fold`, one undo step,
  saved); a double-click on a Group's name or header, or on the placeholder lane of a Group or Bus without a MIDI lane, does the same (Edit and Paint only; renaming by double-click wins on the name). A Samples or Recording track **shows layers** (`clip_mix::layers`: `Shown`) only where something would otherwise be out of sight: a clip is silent, one lies wholly under later ones (one, or several end to end: two equal passes, the upper one cut), three or more are at one point (touching does not count), two start at the same time, or two overlap by at least 90 % of the longer one (any other overlap of two, a short clip on a longer one included, is an ordinary crossfade: `Offered`, the control alone with nothing under the folded lane): the layers icon shows in the header (also for a Recording track; `PaintedIcon::Layers`, skewed sheets, a pile while folded and apart while open), and under the lane, folded and `Shown`, one thin line per layer row (`Track::view.layer_rows`, written once a frame by `refresh_track_layout`: a clip's row is decided by its sample, not its start: samples in natural name order each take the first row holding no sample they overlap, all chops of one sample on one row, and a sample whose own chops overlap gets one sub-row per stacked level (its chops packed by start, so they can still swap rows while they overlap), each placed like a sample on the first row it does not overlap (those chops packed by start); held while a mouse button is down or a clip drag runs, so a row never moves under the pointer) shows that row's clips as dark boxes, lit where each is heard, a selected clip's box outlined 1 px in `selection_stroke` (`row::draw_layer_rows`; a press on a line is the track row's). Unfolded (`layers_open`, view state, no undo step, not saved) the lane is empty (`RowCtx::lane_clips` is `LaneClips::Empty`: no clip drawn, hit, grabbed, erased or listened to, no fade handle; it still takes drops, stamps and the rubber band) and each layer row is a standard-height row under it holding that row's clips, each whole and dark with the clip as the folded lane draws it laid over it, lit where it is heard (`draw_sample_clips` with `SampleClips::on_row`: a dark pass, then the lit one; a silent clip stays dark, drawn at its own gain with its fade curves dark: `SampleClips::silent`, the lone resolves of `handled_clips`); one thin signal line (2 px, the playhead's colour; `row::draw_signal_line`, over the rows and their handles, per pixel column from `clip_shape::signal_y`) runs through what is heard: along the middle of the top heard clip's row, across from the lower clip's row to the upper's over a fade that has a clip below it (by its level), a straight step where the heard clip changes with no fade, none where nothing is heard, and while the transport plays a glowing dot on it at the playhead; a clip on its row has every handle and gesture of a clip that overlaps nothing (the lane's own gestures run once per row over `lane_sample_clips(track, row)` with `row.lane_clips` at `LaneClips::Layer(k)`: hit by the whole box, no border sides, every handle, a silent clip's too (`handled_clips` resolves it alone as if it played), rename, eraser, a file dropped onto it; Listen on a silent clip plays that clip alone; a stamp always plays, whatever clip was picked up), a plain left-click on a clip on a row selects it, loads it and lights it (`set_sample_heard`: it plays and comes to the front, one undo step, none when nothing later overlaps it; a Ctrl, range or rename click lights nothing), a right press on a clip with a heard part darkens it (silent, one undo step; through `handle_reset`, so a right-drag from it under the eraser erases nothing) and on a silent or wholly covered clip is today's right-click (the menu or the delete, per Controls), so the menu of a heard clip is reached by darkening it first or on the folded lane (the menu has no "Bring to front": lighting is that), a click on a row's empty space clears the selection and stamps nothing, and a move that ends on the same track keeps the stacking order (`move_sample_instance`, `shift_set` skip `raise_to_top` while `TrackView::layers_unfolded`); the row grows by `RowLayout::layers_height` (none while Collapsed or hidden by a folded Group), the header and the Mixer's strip stay at the top, and the lane, its gestures and the drop highlight and the landing preview use the row less that part; the whole row takes a drop. Two small animations, one clock (`ui_time`) and one constant (`app_follow::LAYER_ANIMATION_SECS`, the page jump's 0.15 s and its `ease_out`; 0 turns both off): when the layers' height changes (a row appears or goes, the triangle) `refresh_track_layout` eases it from the height shown then to the new one (`TrackView::layers_from`, `layers_changed_at`, `layers_target`; the layout is computed again with `layers_shown`; a track new to the layout, a song just opened, shows it at once) and the Tracks and Mixer rows below move with it, the layer rows clipped to the track's row meanwhile (folding switches to the thin lines at once and the height eases down); a dropped sample clip (move, set move or Ctrl+drag copy released on a track whose layers are unfolded: `TracksView::in_flight`, `ClipsInFlight`, filled by `start_clip_flight`) is held on the lane where the landing preview showed it while the rows ease, then eases down to its row; meanwhile it is not drawn at its row nor found there (`lane_sample_clips`) and is painted once by `draw_lane_contents` on a lifted rect, through the row's own clip drawing; `update` asks for frames (`pace::keep_moving`) while either runs. A track with member tracks and layers shows both, the fold triangle above the layers icon. A selected row shows two small round buttons
  (`widgets::round_step_button`), hung on the row's edge that stays put by its `Segment`, - nearest it
  (- above + at the top of a song row, + above - at the bottom of a reference's), so neither moves
  as the row changes height, that step the selection's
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
  "Group X (n instruments)"). Every lane that takes a MIDI or automation clip (not a frozen
  lane, a Sample or Recording lane, the Tempo Track or a track that cannot sound a clip) draws a
  small square "+" (the effect pane's black box with the grey outline; `lane_add_button`,
  `lane_gestures.rs`) at the first bar line after its last clip, the lane's start when empty,
  shown only on a selected track and hidden while a drag-and-drop runs or that spot is scrolled
  out of view; its click is the
  double-click on empty lane at that bar (`start_new_clip_at`, one function for both).
  A clip that lands on a track (a Browser sample, MIDI or generator, a moved or copied clip of
  any kind) focuses that track (`drop_on_track` calls `focus_track`: a multi-selection holding it
  stays); a refused drop selects nothing.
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
  Vel, Rel, Pan, Tune (the four per-note lanes, `draw_note_value_lane`) or one controller's curve
  (Pitch Bend, Mod Wheel, a CC), which belongs to the clip. Pan and Tune are bipolar bars about a
  centre line, the others unipolar; a note at its default
  draws a ghost tick. The readout while dragging is `Vel 90`, `Rel 64`, `L 30 %`/`R 30 %`, `+2.00 st`.
  A controller's curve covers the whole clip (200 px lane; picking one writes nothing):
  double-click adds a point (anywhere while it is empty), drag moves, a drag on the line bends,
  right-click deletes (the first and last too, an empty curve is gone), "Set value…" as
  elsewhere, the roll's snap. Pitch Bend shows its centre line; a dense recording draws its line
  without point circles. Listen edits nothing. Each edit is a step of the roll's own undo.
  A note's Tuning, aftertouch (Pressure) and Brightness curves are drawn in the note itself, one
  line each (white, black above velocity 100; Tuning and Brightness fainter; a value holds to the
  next point, Tuning over ±12; a note without a curve, a single value included, looks as ever),
  and cannot be edited there. A curve is cropped by a resize or a cut
  (what stays plays where it did) and travels with a moved note; a note with a Tuning curve shows
  its start value in the Tune lane, which leaves it alone. A tempo edit adds "Aftertouch and bends
  inside notes follow the new tempo too." to the restretch question, or says it on the Status bar.
  A drag on a selected note moves the whole selection by the same delta, an unselected
  note alone; double-click resets; one undo step per gesture. Model and snaps: `docs/session-model.md`,
  "Per-note expressions".
  The piano roll's Performance toggle, its pane and the played view: "The piano roll's performance
  panel" below.
  **Piano roll toolbar.** Two rows, each on one vertical centre. The first
  (`piano_roll::draw_name_row`): the clip's **Clip name** field (200 px; "Clip name", not "Name", so it is not read as one of the track names on show), once the clip is placed
  the **Instrument** dropdown picking the track it plays through (a name too long for the 800 px
  window is cut short: the dropdown is sized after the undo/redo pair's width is reserved), then
  **undo and redo**, always drawn (an unplaced clip shows the name and the pair; Ctrl+Z / Ctrl+Y
  for this window). The second (`draw_toolbar`): the **Piano / Scale** tabs (`widgets::tab_strip_styled`,
  see "The Scale tab" below) | the mode pills | Grid and Snap | **Ghost
  notes** (three states, `MidiClip.ghost_notes`: off, on, Expand, which also outlines every ghost an octave up and down in a dimmer colour; a click or Alt + V steps it; the pill is `widgets::pill_cycle`, `PillLit::Bright` in Expand) | the **Tools** menu (`piano_roll/tools_menu.rs`: Quantize now, Quantize…, Glue, Legato, Chop, Duplicate, each with its keys; Quantize… opens a small modal (`piano_roll/quantize_dialog.rs`): Strength in percent and the Starts, Ends and Keep length toggles (Keep length greyed with Ends on, Apply inactive with Starts and Ends off); Apply quantizes as one undo step and saves the settings per user, Enter applies, Escape and a click outside cancel, and Quantize now / Alt + Q / Ctrl + U apply the saved ones; `Tool::apply` is the one place a command runs, for the key and the menu alike; an entry that would change nothing is greyed with its reason; Quantize, Glue and Legato act on every note of the clip, locked off-scale notes included, when nothing is selected; Alt + Q / Ctrl + U quantize, Alt + U chops), then Performance at the window's right edge. A key held with the mouse in the key column takes a subtler tint on a white key than on a black one (`PRESSED_WHITE_KEY_BLEND`). F1 shows the shortcut list;
  there is no button for it.
  **The Scale tab** (`MidiClip::pitch_view`, `piano_roll/pitch_axis.rs`). The Piano tab has a row per
  semitone (12..=127); the Scale tab has a row only per note of the song's scale in that range
  (the key from the Top menu, `NoteKey`), its key column coloured and labelled by pitch (every row
  has its label, the octave line sits on each root). Everything else is the one note grid: the same
  select, move, resize, paint, cut, paste, ghost notes, lower lane, performance pane and undo. A
  drag, and Up / Down, move the selection by **scale rows**, so C-E-G in C major dragged up one row
  becomes D-F-A and the chord keeps its shape (Ctrl + Up / Down: one octave, the scale's note
  count); on either tab a move stops the whole selection at the grid's edge (`PitchAxis::cut_shift`).
  A note **outside the scale** has no row: it is drawn as a 3 px line on the boundary between the two rows around its pitch
  (two in a three-semitone gap sit 2 px either side, the lower pitch below) in the off-key colour,
  and it is **locked**: it plays, but cannot be selected, moved, copied, cut, painted over or
  reached by the lower lane, a press on its line does nothing (a press on an in-scale note's edge
  under it still grabs that note), and it has no hover or count (`piano_roll/lock.rs`). Switching
  tabs, an undo, a paste or a change of the song's key can leave one in the selection: it is
  dropped before anything reads it. The Piano tab edits it. With the performance pane's Arp or
  Humanize on, a locked note's outline stays at its written place and its fill and added notes are
  3 px lines of their own. The tab is saved per clip (the clip's `pitch_view`, "Session model") and
  is no undo step, but a switch marks the project changed. The tab is **not available** (drawn
  inactive, with a hover saying why; the clip opens on Piano and keeps its saved value) for a clip
  whose rows are named notes (a Drum Kit's pads, `clap.note-name`): `piano_roll::scale_tab_available`.
  The window opens centred on the clip's first notes on both tabs; a tab switch keeps the pitch at
  the viewport's centre.
  The other editors label their name the same way (`automation_ui::CLIP_NAME_LABEL`,
  `AUTOMATION_NAME_LABEL`): the automation clip editor and the LFO-macher "Automation name"; the
  Groovebox "Clip name" (the clip Bake MIDI places, its hover says, the track's name while
  empty); the Schrittmacher "Clip name" on a line of its own above the preset bar, the generator
  clip's own name. All five are one field, `widgets::name_field`, keyed by the editor window it
  sits in (`EditorWindow`): typing changes nothing until the field lets go of it (Enter or a
  click elsewhere), then one undo step renames through `SlimphonicApp::commit_editor_name`, as
  the Clips tab renames; Escape in the field cancels, as in-place renames do: the typing is
  dropped and the name stays (the editor still closes on that Escape, as it did); an editor
  closed any other way (its close button, Escape in the main window, another editor opening)
  commits what is still typed first (`commit_typed_name`), and deleting the clip drops it. A new clip's piano roll opens
  ready to play: the field takes the keyboard only on a click. Ctrl+Z in the field is the field's own, never the window's.
  **Piano roll modes.** The toolbar's **Edit**, **Paint** and **Cut** pills, first on the second row,
  each a glyph, not a word: a pen, a brush, a knife (`icons::PaintedIcon::Pen`/`Brush`/`Knife`
  through `widgets::pill_painted`, as wide as a pill around `icons::TOOL_PILL_SLOT`; the hover names the
  mode and its key) (`widgets::EditTool`; keys **1**, **2** and **3**, not while the Clip name
  field has the keyboard). The mode is per open window
  (`app_state::PianoRollWindows`), not saved: every piano roll opens in Edit. In Edit and Paint it
  changes only what a primary drag on empty space does: in Edit it draws a selection box; in Paint it
  lays notes back to back on the row the drag began on, the first where a click would place it
  (`snap_place`, whatever Snap or the grid modifier say), slot k at `first + k * step` on either side once the pointer reaches it, the step being the
  note length rounded up to the grid (`clip_placement::stamp_step`; the exact length with Snap off
  or bypassed), each note keeping its own length (`span_edit::paint_slots`). A slot a note of that pitch overlaps at all is skipped, never shortened
  or removed, and stays visited; dragging back removes nothing; no slot starts before beat 0 or past
  the grid's end. With the control scheme's copy modifier held at the press
  (Ctrl by default), the drag instead places one note, one grid step long, and resizes its right edge
  like any note's (snapped, never shorter than one step). The whole drag is one undo step and drops
  the selection, even when there is one. In every mode a click on the background (off the notes,
  locked ones included, the box's handles and the key column), left or right button, drops the
  selection with no undo step; the selection modifier keeps it, except where the click edits. In
  Edit and Paint a left click there (or a drag too short to be a box) that drops several notes
  does only that, so the note takes a second click; otherwise it also places one note, dropping
  the selection with the modifier held too. A press on a note, the right button,
  the wheel, a middle drag and the key column behave the same in both modes. In **Listen** (key **4**) a primary press held on a note sounds that note at its velocity while the button is down, and one held on empty space scrubs: a cut line follows the pointer and the notes under it sound at their velocities as it moves (`piano_roll/listen.rs`, `PanelResult::listened`, sent to the clip's preview tracks by the window); time does not run, release stops everything, nothing is selected, moved or placed, and nothing sounds while the song plays. In **Cut** a click on a note splits it at the pointer's beat (nearest grid
  line while snapping, unsnapped with the grid modifier) through `edit_ops::split_note`: the
  left part keeps the id, start, velocity and the curve points before the cut, with the default
  release velocity; the right part gets a new id, the note's release velocity and each curve opening
  with the value in force at the cut, the later points rebased, so both sound as the whole did; a cut
  within `MIN_CUT_PART` of an end does nothing. Alt+U's chop is built on the same split. A click cuts the
  note under the pointer only, whatever is selected; the parts of a selected note stay selected. A right-click also deletes each
  cut note's shorter part (of equal halves, the right). With the control scheme's cut-repeat
  modifier held (Alt, or Ctrl where Alt is reserved) the note is cut there and on every grid line
  after it to its end, with either button, nothing deleted. A drag with either button, from a note
  or empty space (except the primary button on a selection box handle), draws a vertical cut line at the press's snapped beat over the rows between press
  and pointer; on release every note on those rows the beat falls inside is cut, the right button
  dropping each shorter part (`edit_ops::line_cut_targets`); Escape drops the line. Every Cut
  gesture is one undo step, none when nothing was cut, and rings nothing. Hovering a note shows the
  cut it would take; both lines are 1 px in the palette's `selection_stroke`. In Cut a press never
  moves, resizes or value-drags a note, a click on empty space does nothing, and there is no box
  select, eraser or note menu; the wheel, a middle drag, the key column and the keys are unchanged. Every placed or painted note takes the length and velocity of the last
  clicked or edited note: a click on a note sets both, a resize sets the length, a velocity value
  drag, the velocity wheel on a note and the Velocity lane set the velocity
  (`MidiClip::default_length`, `default_velocity`).
  A row that will record shows the armed pulse (`RowCtx::will_record`, audio or MIDI: an armed Recording
  track, or an Instrument/Group that is the focus or claims a device while Record is on, or has "Record
  now"); once a take runs it draws the growing take box (`take_box_rect`) and, for MIDI, the note
  silhouette (`note_silhouette_rects`), the same shapes for both media; a looped audio take's box
  shows only the pass being recorded (`ActiveTake::box_span`). "Overdub" is labelled on a
  looping MIDI take.
- **Mixer** (`SidePanel::right`, id `"mixer"`, `ui/mixer.rs`) — fixed
  width, always visible: 140 points, 260 while tutorial mode is on (`Tutorial::mixer_width`; the
  rows' knobs keep their size and place, the extra room is the cables'). In tutorial mode the
  webcam's picture lies over the Master pane (`ui/mixer/tutorial_picture.rs`): the pane's full
  width, at most 3:4 of it high, cropped to fill, not mirrored, painted only, so clicks, drags,
  scroll and keys reach Master; the cables stop at its top edge. With the pointer within 40
  points it fades out in 0.2 s and, after 1 s away, back in 0.2 s; a drag that began there and
  a carried cable keep it away. A camera that fails leaves the column wide and says why once
  on the Status bar. One row per track, vertically aligned with the
  Tracks region's rows: both panes place every row from the one layout
  pass, `track_layout::compute` (each track's `HeightState`, sizes from
  `settings::TrackLayoutConfig`), computed once per frame into
  `SlimphonicApp::track_layout`; no drawing code works out a row's y
  itself. This is why an Automation track still reserves a same-height
  empty mixer row rather than being skipped outright; so does a `Midi` track (`!makes_audio()`):
  no strip, no connectors, no rope into its Bus. An Expanded Samples, Recording or Reference
  row is taller by `RowLayout::strip_height`, the room under its clips for the names of their
  notes and chords (none above unfolded layers); a press there is the lane's
  (`RowCtx::press_area`), and the lane's background and grid run through it. The names,
  near-white as in every note strip, stand in a frame that shows from behind the clip, filled so that nothing of
  the lane shows through it (`ui/tracks/note_strips.rs`), once the file is
  analysed and only for a clip with something named; where two clips overlap the strip is empty,
  unless both read the same name there. Pan/
  volume knobs, an IN/OUT connector pair (two stacked circles as tall as the
  knobs; ropes run from a source's OUT to a target's IN, Master has IN only;
  a drag from either circle pulls a cable from OUT past 16 px, except a drag
  that starts on an IN showing the focus track's gain needle, which edits that
  gain and never pulls) for cable-based routing to Master or
  a bus. A connector always shows its mark (IN "<", OUT ">") unless a cable is drawn at it or
  it shows the gain needle (`plugged`, read from the lists the rope pass draws): under a cable
  OUT is filled in its colour and IN stays empty. The needle is painted last, after the ropes
  (`MixerFrame::needles`); no connector has an arc. A selected track also draws its
  incoming ropes thinner (`INCOMING_ROPE_WIDTH_SCALE`, tip a quarter thinner again) landing on
  its IN, and its outgoing ropes with a 30 % thicker base (`RopeTaper`).
  **The reference strip** (`ui/mixer/reference_strip.rs`): Reference tracks' rows are drawn by the same
  `draw_mixer_row` in a `Panel::bottom("mixer_reference_strip")` directly above the Master pane
  (added after it), row for row level with the Tracks pane's strip. A reference row has Pan and Gain
  knobs (the input stage, hover "Pan" / "Gain") and no connectors: its computed cable to Master
  is never drawn.
  A knob currently targeted by an Automation track has a ring around it
  (`plans/D.Automation.md` section 5).
- **MIDI and audio effects** (`TopBottomPanel::bottom`, id `"bottom_panel"`,
  `ui/effects_ui.rs`) — a plain click on its bare background switches the
  Browser to Effects (as an empty lane click goes to Clips and the empty
  header area below the last track to Instruments; selection never does).
  Empty by default. When a track or Master is
  selected, shows its effect chain (LADSPA/CLAP slots, either format
  through the same `EffectChain`) plus a read-only summary of its
  current routing. Routing *management* (pulling/dropping cables) lives
  entirely in the Mixer pane; this pane only displays the result.
  A track that plays notes into an instrument, or a Group with an instrument below it
  (`track_hierarchy::takes_midi_effects`), shows its **MIDI effects** first, in one row with the
  audio chain: the MIDI slots, a 1 px separator in the gap, the audio slots, then the one **Add**
  button at the row's end. The whole row is one horizontal `ScrollArea` (`draw_effect_row`, its
  persisted offset keyed on the audio chain), so there is one scrollbar and the separator scrolls
  with it; an empty MIDI group takes no width (a Group's Add button says in its hover that its MIDI
  effects act on the notes it sends its instruments). The Add button (`add_menu.rs`) is narrow, the
  same on every track and on Master, and says on three centred lines "+", "Add", "effect", its width
  the widest line measured plus breathing room, as tall as a slot; it is absent when every chain
  shown is full. Its menu is a search field over the installed, not hidden, effects as the
  Effects tab's type tree (`effect_type_groups`, drawn by `draw_plugin_type_menu` over the
  Browser's own `draw_plugin_groups` and row painter, so rows look alike): "MIDI" first, then
  Reverb, Delay ... Other, collapsed; a click on a header opens it, a click on a plugin adds it
  and closes the menu (it closes on a click outside or Escape, not on a header click). The rows
  read the plugin's full name ("Slim Reverb"), have no drag, no Hide / Kind / Category / Uninstall
  menu and no "From web" or "Hidden". "MIDI" shows only where the track takes MIDI effects and its
  MIDI chain has room, the audio types only while the audio chain has room. A query of two
  characters lists the matches flat across the types; Enter adds the first match (or the row
  Up/Down reached), Escape closes. A pick goes to the MIDI chain when `PluginPrefs::kind_of` is a
  MIDI effect, else the audio chain (`effect_role_of`), appended, one undo step, no editor. A
  Browser double-click or drop does the same by kind: a plugin let go anywhere on the row lands in
  the block of its kind, at the pointer when it is over that block, else at that block's end (the
  line shows where); a MIDI effect on a track without a MIDI group is refused with a Status bar
  line, and a carried MIDI slot moves only to another MIDI chain. Master and a Midi track have no
  MIDI group. A MIDI-chain slot's
  wrapper has no sleep checkbox (it is always kept awake). An
  effect dragged onto the row lands where a vertical line in the
  drop-highlight colour shows (`effect_drop_index`): in a gap or the left
  40 % of a slot, before it; over the rest of a slot, after it; past the
  last slot, appended (`add_effect_to_chain_at`; the Add menu appends). A drop
  also opens the new slot's editor (`open_editor`); the Add menu's add does not.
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
  latency kept: a line plays its input as late as the plugin). `is_bypassed`/`set_bypassed` read and write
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
  fill down to the strip's floor). The Master chart itself is
  `widgets::loudness_chart`, one widget for drawing and behaviour: the
  reading "<value> <unit>" ("-16 LUFS") sits inside the canvas top left, the value a whole number
  right-aligned in a slot as wide as "-88" and "-∞", so the unit never moves; a click cycles LUFS,
  dB and dB(A) and restarts the curve (the hover text says what each measures). Per mode, the same
  for every chart: LUFS is short-term (3 s), reading and line as measured; dB and dB(A) read with the
  Mixer meter's ballistics (no hold, 24 dB/s) and plot with a 0.15 s release. The Master's chart spans
  the Pan knob to the connector's right edge; its mode is not saved. Each Reference track adds one thinner curve in its track colour (`loudness_chart`'s `extra`, keyed by track id so a deleted reference's history goes; the song's curve is drawn last, on top; the reading stays the song's); the Recording and Bus charts pass none. The Recording dialog's and the Bus window's
  Level row (above Gain and "Arm for recording") use it unchanged, fed by the capture's own meter (run only while the row is drawn: `draw_level_row` asks each frame, so LUFS needs up to 3 s to settle after a dialog opens)
  (dB from the per-frame peak), beside a light drawn like the Mixer's VU discs
  (`vu_light_ui`, `vu_fill_and_clip`): filled by its own held peak (the Mixer's ballistics, in every
  chart mode) and flickering while that is at full scale and for `INPUT_CLIP_LINGER_SECONDS` (1 s) after
  the last full-scale reading (`LevelRow::clip_linger_left`, restarted with the row). An active
  slot's header underline, curve and knob arcs are in the track's accent (Master's selection accent on Master); a
  bypassed slot's underline is plain and its curve, knob arcs and text
  grey (`slot_look`). A slot whose plugin is not running is in the warning
  colour all through, its name behind ⚠ and the reason in the name's hover:
  a missing one says "⚠ Missing" (its menu adds Rescan and reload, Locate…, Install and
  Replace…); a sandboxed one whose child died says "⚠ <plugin> crashed —" (or
  "stopped responding") with a Restart pill, the same line its wrapper bar shows
  (`missing_plugin_ui::failed_notice`).
- **Plugin wrapper window** (`ui/effects_ui.rs`, instrument and effect
  editors alike): a bar of tabs at `TAB_STRIP_HEIGHT` (the selected tab
  drawn in front of its neighbours, no separator before the buttons,
  glyphs from `icons`) on the panes' grey (`theme::wrapper_bar_fill`,
  `pane_fill` in `config/palette.json`, the one colour for both) from
  the window's top edge down to the tabs' baseline, which runs edge to
  edge (`wrapper_tab_strip` on `tab_strip_styled`); the tabs are filled
  with the window's background (the open one's label in the accent), bar
  labels are plain light grey (`bar_text`), buttons keep their own frames. Then the panel.
  No window is narrower than its bar (`bar_floor(gui, mix, pickers)`, from what the bar draws: native
  GUI pills, Mix knob, source pickers; a third-party plugin gets the same computed floor, and a
  failure, not-responding or Retry notice is not covered by it): 353 pt tabs, undo/redo and Pin (an instrument without a GUI,
  measured 345), +22 the Mix knob (effect, 367), +128 the GUI pills (full bar 503, measured 495),
  +197 each picker (one: 572, measured 564); all measured by `the_narrowest_wrapper_holds_its_bar_without_overlap`.
  A **Pin** toggle sits at the bar's right edge on instrument and effect windows (`pin_toggle`, hover
  "Keep this window open"); `EditorPins` (`app_state/editor_pins.rs`, runtime only, never saved) holds
  the pinned windows and `SlimphonicApp::editor_may_close` is the one question every close path asks:
  opening another editor, Escape, the clip editors and the tempo row leave a pinned window open. Its
  own close button first unpins, the next closes. A new or opened project and a deleted slot or track
  close it; so do Export, Freeze and Bake (the pin is forgotten: pin it again yourself).
  Opening a wrapper (`open_editor`) opens a protected plugin's own window too, in front of it, even
  one closed before (`bring_external_window`); closed while the wrapper stays open, it stays shut.
  Its close button and Escape in it give the main window the focus; a close by the app does not.
  What the user may resize is one fact per bundled panel, `PanelResize` (`native_gui_service.rs`),
  stated beside the panel's size in `dedicated_effect_window_size` (effects) or the size match in
  `instrument_window.rs` (instruments), so a new kind cannot compile without it, and applied by
  `PanelResize::apply` on the per-frame builder: `Fixed` (not resizable), `Width` (height pinned),
  `Both`. Delay, Reverb, Gate, Compressor, Limiter, Saturation, Wummsgeber, Zuiver, Drum Kit,
  Triadic Synth, Groovebox are Fixed; Parametric EQ, Transient Shaper, Arpeggiatore Width; Sampler and
  Luthier Both. It holds on every tab, the Generic one included. A plugin with no bundled panel is
  Both on Generic and, on Native, Fixed once its created GUI refuses `can_resize`
  (`PluginGuiAccess::gui_fixed_size`), else Both. A generator clip's editor is not resizable, the
  piano roll is. A programmatic `InnerSize` still resizes a non-resizable window on X11 (winit
  rewrites the min/max hints to the new size), so Groovebox's refit and a native GUI's own resize work.
  A file dropped on the window (from the file manager on any wrapper; a Browser sample on an
  instrument's) goes by one rule, `plugin_file_drop::drop_use` (a drop over a docked native GUI
  first meets the XDND relay of `docs/plugin-hosting.md`, which hands the plugin's own window the
  files it takes itself and joins this rule with the rest; on Windows the plugin's window gets a
  file from Explorer directly, and a Browser file this rule leaves to the plugin as an OLE drop): an audio file on an empty instrument slot or the Sampler loads as its sample
  (`load_wav_as_sampler`, the first of several only, the rest named on the Status bar);
  a MIDI file on an instrument track's window (`DropUse::Midi`, any plugin) is a clip on that track at
  the playhead (`land_dropped_midi`, the main window's drop; one undo step, files end to end), an
  effect's window offers it to the plugin like any other file;
  one of our own preset files for the plugin whose panel has a preset bar (`DropUse::OurPreset`:
  `presets::is_preset_file`, a `.triadic` on the Triadic Synth) is kept on the track and loaded by
  the window's next frame through the bar's own reader (`preset_ui::load_dropped_preset`), as
  picking it in the bar: the same undo step, the name the bar shows, the same Status lines (none
  on success); a preset of another of our plugins is named ("X was not offered to P: it is a preset
  for Drum Kit.", `presets::owner_of_preset_file`) and never tried on the plugin; anything else
  is handed to the plugin (`NativeGui::load_file`: CLAP `clap.preset-load`,
  location kind FILE, the absolute path, the load key the plugin's preset discovery gave, if
  any; offered only when a preset-discovery provider declares the file's extension and names
  this plugin in it; in-process or in its host child), so a kit or a third-party plugin never
  reaches the audio decoder. An accepted load is one step of
  the window's undo holding the plugin's state from before it ("Loaded X into P.", Info); a
  refusal says so, in the plugin's words when it gave `on_error` any ("P did not load X: ...");
  a file the plugin does not open is not offered, and gives "X was not offered to P: it lists only .fxp,
  .h2p files." (its declared extensions, five at most then an ellipsis), "...: it holds no preset
  for this plugin." or, for a plugin with no preset-discovery factory, "...: it does not say
  which files it opens; use its own browser."; a VST3 plugin takes a `.vstpreset` made for its
  own class (a `.vstpreset` for another plugin gives "...: it is a preset for another plugin.",
  any other file "...: it lists only .vstpreset files."; an unreadable one is refused with the
  reader's reason, `vst3_host/preset_file.rs`); a plugin without `clap.preset-load` gives "P did not take X, a kit file (.sfz, .idf): it has no way
  to load a dropped file; use its own open or import." (the kind and its extensions from
  `FileKind::described`).
  The Generic tab of a third-party plugin that loads files (`PluginFacts::loads_files`, from
  `app_tracks::file_loading_row_of`; never a bundled plugin, whose panel has a preset bar) has a
  "Load preset file..." pill beside "Reload plugin": it opens the file browser dialog the Sampler's
  Browse uses (`BrowseDialog`, every file listed) and hands the chosen file to
  `drop_files_on_plugin_window` through `GenericHeadActions::preset_file`, so the check, the
  Status line and the undo step are a dropped file's.
  Several files go in order, one notice for all at its most severe. The Drum Kit's and the
  Groovebox's pads take their own drops (`drumkit_ui::DragState`): files from the file manager go
  through one function, `drumkit_ui::drop_files_on_pads`. Audio files fill consecutive pads from
  the selected one (the Drum Kit: to pad 16; the Groovebox: to its 16th row, the rows
  following), the Status line saying "5 files loaded onto pads 3-7; 2 did not fit."; a file
  that is neither audio nor a kit is refused by name ("x.txt is not an audio file or a kit.");
  a file takes its pad when its header reads (`load_pad`), and sounds that only decoding finds bad
  are counted in one line after the load (`unreadable_sounds`, kits and song load too);
  a kit file (either panel) imports the kit as a pick in the preset picker does and wins over any
  other file in the drop, which the line names as ignored (the Groovebox adds how many of the
  kit's pads it has no row for). Pad loads are not undo steps (they mark the project changed). A
  Browser drag still lands on the pad under the pointer (`draw_pad`).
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
  all) the "Size: auto" pill and the keyboard pill (no Latch pill: Latch is switched in the MIDI
  dialog alone), the external-window and retry buttons, an
  effect's pickers and Mix knob, and always undo/redo; a pick made while the Native tab is
  not shown only stores the choice. An instrument's "Claim MIDI: [summary]" dropdown is not in
  the bar: it sits on the Generic tab's own row under "Keep on one core" (`draw_generic_panel`'s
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
  `apply_keyboard_events`), so notes keep playing while it has the OS focus, unless its keyboard pill (below) is selected. What the wrapper grabs from a docked GUI (`embedded_gui::KeyGrab`):
  Ctrl+Space always, as the transport; bare Space, and the letters, which play
  notes (a digit is the plugin's), unless the bar's keyboard pill is selected ("typing here":
  `keyboard_pill`, a `button_pill` showing only the ⌨ glyph, lit in the owner's accent,
  shown on every tab for a plugin with a native GUI, remembered per plugin,
  `PluginPrefs::keys_to_plugin`; selected, they go to the plugin, to type a preset name).
  An instrument's Generic tab ends in a piano strip (`piano_strip`, the Sampler's height and
  range) under the parameter list: the held key plays the track like the Sampler's, through
  `GenericHeadActions::held_key` and `step_strip_key`, so a closed tab or hidden window
  releases it. A plugin that answers `com.slimphonic.key-range` (the Slim Wind Instruments) has the
  keys it cannot sound greyed on that strip; they still play when clicked, and nothing else reads
  the range. An effect's Generic tab has no strip.
  Instrument and effect wrappers alike: an instrument's grabbed letters play its own track,
  an effect's play where the computer keyboard plays (`play_effect_wrapper_keys`, the focus
  track's MIDI destination, `live_routes`), both through `play_grabbed_keys`. A VST3
  view is offered each grabbed key first (`onKeyDown`) and keeps the ones it consumes
  (`docs/plugin-hosting.md`, "Keys in a native GUI"). Both
  wrappers take their tabs from `wrapper_first_tab`:
  "Native" (the plugin's own GUI) or "Slimphonic" (a bundled plugin's
  panel), then "Generic"; Generic alone for a plugin with neither. A plugin whose GUI is a window of its own that can't be embedded (`NativeGui::external_window`: CLAP `clap.gui` floating-only on X11; an LV2 external UI next) gets a "❐ Plugin window" button on the bar instead (`external_window_button`): it opens and closes that window and shows it open while it is, the plugin closing it itself (CLAP `gui.closed`; `was_destroyed` is destroyed by the host) turning it off; while open the window comes and goes with its wrapper (`hide_editor` hides it, reopening the editor shows it) and is serviced like an embedded GUI. None of the CLAPs installed here (2026-10-16) is floating-only (`live_gui_apis_of_installed_plugins` lists them); the fake plugin's `clap.gui` is. The
  effect wrapper's bar has the promoted Mix knob but no Bypass (that is
  the slot's, in the MIDI and audio effects pane). Every Generic tab is one
  `draw_generic_panel`: the facts line (`ui/plugin_facts.rs`: format,
  version, licence; vendor and path on hover; bundled ids are MIT OR Apache-2.0, the
  rest from the catalogue entry whose ids include the plugin; then the loaded
  instance's latency, an instrument's voices (`clap.voice-info`: "voices N/M", a static count)
  and the host-call rates, in that order), a separator, then a row with "Reload plugin" (state
  saved, a new instance with it under the same slot id, applied after the
  frame by `reload_effect`/`reload_instrument`) and, for instruments, Test
  Note, then the "May be put to sleep when silent" checkbox (per plugin type,
  `docs/plugin-hosting.md`), the "Keep on one core" checkbox (per plugin type,
  `PluginPrefs::keeps_on_one_core`; greyed and checked for a plugin on
  `app_tracks::KEEP_ON_ONE_CORE`) with its "Auto: ..." line, for a third-party CLAP or VST3
  plugin the "Crash protection (sandbox)" checkbox (shows whether this instance runs in a host
  child; a toggle is `apply_crash_protection_pick`: pref saved, this slot reloaded, one Status
  line, no undo step; the facts line adds ", sandboxed" for a sandboxed instance), an instrument's Claim MIDI row, a separator (all of these head rows and the parameter list are one vertical scroll area; an instrument's key strip stays fixed under it), then each parameter as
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
step per sweep. The placed clip's menu (Open, Clone, Rename…, Consolidate on one of several selected clips of a track, Remove;
Clone makes a new library clip under the next name, as the Browser's does for MIDI, and places a copy of
this placement, trim and fades included, on the same lane at the first bar line at or after its end where it
is free for its whole length, and selects it, one undo step; greyed with the reason on a frozen or held lane) is
`draw_clip_menu` in `ui/tracks/actions.rs`, an Area at the click that a
press elsewhere or Escape closes; the piano roll's note menu is one
entry, "Delete note". Where right-click means the menu, a curve point's menu (`ui/point_menu.rs`, one for every free-drawn curve) offers "Set value…" (types the value in the axis's unit, Enter applies, Escape cancels) and, on a point that may go (an interior one; any of a controller curve's), "Delete". Never erased: tracks, library clips, the loop
range, knobs.

**Clip selection in the Tracks pane** (`docs/session-model.md`, "Clip
selection"): a clip click follows `click_mods`; every selected clip gets the
selected stroke in `draw_lane`, except a sample clip another covers wholly on the folded lane (its box is empty there), whose stroke is on its thin strip. A press on an empty lane, or on the lanes
area below the last track, arms the shared `widgets::select_box::SelectBox`;
dragging past its 8 px travel paints the box clipped to the lanes and a
release selects the clips whose row and span overlap it, across rows, the
selection modifier (`box_adds`) adding. A shorter press is the ordinary
empty-lane click and fires nothing else (the 6-8 px dead zone selects
nothing); a box never starts a track reorder and never selects tracks.
Dragging a clip of a set of two or more draws `RowCtx::set_drag`
(the `SetDragPlan` and the frame's delta, computed once at pane level): every
member is hidden on its row and drawn as a placed clip at `start + delta` on its own lane
(`draw_landed_copy`; the tempo row shifts its members in the list it draws), every
lane is a drop target and the cursor-row preview is suppressed. A single dragged placement is
drawn the same way where it will land (`RowCtx::dragging_copy`); only something not placed yet
(a Browser clip, a new generator) still shows `draw_landing_preview`'s empty box. Trimming an edge of a selected clip moves
the same edge of every selected clip by the trimmed clip's snapped travel, each clamped by its own
limits, one undo step (`SlimphonicApp::trim_clips`, any kind, any track). A sample clip's right edge
never passes the end of its audio (`InstanceDragState::max_length`, from `SampleClipInstance::audio_end_length`,
the length the lane draws); a clip already longer keeps it until its edge is dragged. Ctrl+C/X/V sit
beside Ctrl+D in `ui/tracks.rs` (they read the Copy/Cut/Paste events through
`timeline::clipboard_events`, as the piano roll does; a copy also writes the marker text "Slimphonic clips" to the OS clipboard, since egui-winit sends Paste only with text there), all behind `i.focused` and the same
text-edit guards. In the piano roll the box is the same widget; the arrow
keys transpose the selected notes and ring only a lone note, and the grid
modifier with Left/Right nudges by `FINE_NUDGE_BEATS` instead of a grid step.
Two or more selected notes show a faint **selection box** behind them (`piano_roll/selection_box.rs`,
in every tool, no outline): rounded out to whole bars, or tight around the notes when the box drag
that made the selection was released with the grid modifier held (`MidiClip::tight_box`, the
selected ids at that release; the box is tight only while it equals the selection, so
paste, duplicate or a copy drag (new ids) gives a bar-rounded box again; arrow keys, or Ctrl+A
over the same notes, keep it tight). It is at least 3 rows high. In Edit, Paint and Cut (there with the primary button; not in Listen) its left and right
borders are **handles**: a 6 px strip just outside each border over the box's full height (just
inside at beat 0), a note under the pointer wins, a click on a strip does nothing. Dragging one
(`DragState::Stretch`) scales the selected notes' starts, ends and curve points about the other
border (`edit_ops::stretch`: pure proportion, off-grid results stay, velocity and pan are
untouched); the box follows the handle meanwhile and re-rounds at release. The handle's beat is the
pointer's, snapped like a resize unless the grid modifier is held (the border's own start is also a snap
point), between beat 0 and the grid's end as drawn at the press, and never closer to the other
border than the shortest selected note's smallest length allows (a note already shorter does not
jump). One undo step, only when the notes changed; Escape restores them.

**The Recording track's source popup** (`ui/audio_input_ui.rs`, built from the shared `ui/input_source_ui.rs`, which the Bus window reuses): the left column, *Audio source*, is a
tree in a 480 px scroll area: **Connected tracks** (the roped tracks; a new one comes from pulling a
rope in the Mixer) and **Audio interfaces**, both drawn by `draw_pick_folder` (each category can be left out, and an outputs mode lists playback ports by device): a triangle and the name,
the Mono/Stereo or channel picks below, closed until opened (the categories start open, so the first
two levels show). Audio interfaces has **one folder per sound card** (`SourceInfo.card`, else the
product name, else a source alone), named after the hardware ("M4"; two cards of one name get
"(2)"); a card with several sources (a MOTU M4's HiFi profile publishes six) lists one pick per
source named by its port ("Mic In 1L", "Line In R", "Stereo Mic In 1L+1R"), the one-channel ones
first, no L/R rows for a stereo source whose sides are also offered alone; a card on one source
keeps L, R, L+R or In 1..N plus pairs. This is display only: the binding stored is the source id
and the channels. A new opening shows the folder holding the selected pick open and scrolls the
row into view; the rest start closed, and the user's own folding holds until the dialog closes.
The right pane's title is "(none selected)" until a source is chosen, then the tree's names
("Internal Microphone, L", "M4, Mic In 1L") or the roped track's name; the Level row is one state
shared by whichever dialog is open, restarted at each opening (and the capture's peak since the last
opening dropped). The light has its own held peak, whatever the chart shows; the capture
leaves a new capture's first 300 ms (before the saved Gain lands) out of its peak. Then a folded **Hidden** category holding the folded "Internal / computer audio",
which also takes this app's own JACK client. An empty category keeps its header and a weak hint; fold
state is egui memory, not saved, and starts over at every opening (`open_epoch` in the folder ids). The arm pills and "Go wild" share one width (the widest label plus 12 px
each side); Disconnect has its own width with the same padding. "Go wild: record now!" starts
the transport at once with no count-in (a running count-in is cancelled), records until Stop (or the end of its 13th pass over the loop range) and
keeps the dialog open: its pill reads "Stop recording" meanwhile and is the main window's Stop; a
click outside still closes the dialog. The Bus window's pane follows the same rule.

## The Bus window

A left-click on a Bus's name (the click that selects it, then the next, or a double-click) opens its
window (`ui/bus_window.rs`, `EditorWindow::Bus`, one editor window at a time like the others; a
Group has none). A click on the name while the window is open brings it back in front of the main
window (`TrackView::bus_window_focus_until`, Focus re-sent for half a second). Top to bottom, labels left and values right-aligned in one column
(`widgets::form_row`, as in the Export dialog), each line's elements on one vertical centre: **Kind**
(None | Output | Input pills); when not None **Signal** (Audio | MIDI), then a separator (none
under the Bus name) and a second pane that Kind + Signal decide: **MIDI** (either kind): **Channel**
(Output, 1..16) and **Port**, a dropdown of the MIDI devices. **Output + Audio**: **Width** (Mono |
Stereo), then the playback ports in the shared source tree's outputs mode (one folder per device; a
stereo pick is a left/right pair of one device, `stereo_pairs`: FL+FR, RL+RR, SL+SR, FLC+FRC,
TFL+TFR, TRL+TRR, AUX even+odd; names without positions pair consecutively). **Input + Audio**: the
Recording dialog's two panes (`input_source_ui.rs`): *Audio source*, the interfaces alone (no
Connected tracks, no Hidden / Internal computer audio, no Disconnect: Kind None covers that), with
Level, Gain and the arm pills and Go wild on the right; a channel pick sets the Bus's port
(`input_pick_to_port_pick`), the Gain knob and Go wild act on the Bus's own binding, and the arm
pills arm its take track (`BusAction::SetArm`). The window's width is fixed (two 220 px panes); its
height follows the measured content each frame (`ViewportCommand::InnerSize` on a change), so no
scroll bar shows (the tree scrolls inside its 300 px area).
A new kind or signal clears the port and renames the Bus "Audio OUT", "MIDI OUT", "Audio IN" or
"MIDI IN" ("Bus" for None; made unique, `bus_default_name`), over any name the user gave it (Bram,
2026-11-08); a port pick keeps the name. A saved port the hardware no longer offers stays named, in
grey, with "is not connected". The first arm makes the take track, and the Bus never records itself. The foot holds one **latency row** per hardware rope the Bus is an end of
(an Output Bus: one per Input Bus it returns into; an Input Bus: one), `→/← <other Bus>`
**[Measure latency]** value, trim knob. The value is the applied latency (base × (1 + trim)) in ms
to a tenth; typing sets a new base and resets the trim (edit-then-commit like the tempo field), and
an unmuted take track makes it read "playing takes". The trim knob is centred, −100..+100 %, one undo
step per drag, no automation target and no "link to a hardware knob" in its menu (it is no
parameter). Both ends of a rope show and edit the same fields (the Input Bus's). Measure latency is
lit in the track colour until the pair has a measurement, disabled while the transport plays or a
measurement runs. While it runs the button shows the pings still to leave (5 down to 0) and blinks, and
the result is a Status line ("Latency 10.8 ms", "(approximate)", "Unstable (±x ms): try again" or "No signal
back on <port>: <n> of 5 pings unanswered; ..." ending in the input's peak and "raise the device's level"
under -40 dB, "check the cable" under -80 dB; a MIDI-answered pair says "No note-on came back on <port>: <n>
of 5 pings unanswered"). The replies of a pair with a MIDI end may lie 3 ms apart, an audio pair 1 ms;
`SLIMPHONIC_LATENCY_DEBUG=1` prints one stderr line per ping (planned, sent, onset, peak, key, channel). A pair never measured shows a grey hint above its
row for an audio pair ("Set the unit to dry or bypass") and for a MIDI Output Bus returning as audio
("Sends C4 on channel <n>: use a patch that sounds it, with a fast attack"); a pair answered by MIDI has none. An Input Bus with no
rope shows the hint "Connect an Output Bus's OUT to this Bus's IN to measure its latency".

**The hardware rope** is pulled in the Mixer from an Output Bus's OUT onto an Input Bus's row (an
Output Bus's OUT takes no other drop and draws no cable to Master), drawn grey along the
same curve as a route (`draw_rope`, the ribbon and plug nub of a route, in `HARDWARE_ROPE_GREY`), nothing printed on it, only
while one of its two Buses is selected. Connecting opens the receiving Bus's window; the eraser and a
right-click remove it (`disconnect_hardware_rope`). Refusals (a track onto an Input Bus, a second rope
from one Output Bus, a loop, an Output Bus's cable dropped anywhere but on an Input Bus) say why in
the Status bar.

A **take track** (the Recording or Instrument track under an Input Bus) has one Mute pill the
height of the usual Mute/Solo pair and no Solo: unmuted, it plays its takes and the Bus stops
mixing the live input. A MIDI take track's name button reads "← <port>" where an empty
instrument's "pick" would be and opens no picker. Selecting it or its Bus draws the rope between
them in the Mixer. An audio take track also arms from its Bus's Arm row (the track's own Recording
row shows the same arm back). A MIDI Output Bus with a port has the mirror image, a **send track**
(an Instrument track under it, "<Bus> send", routed into the Bus): its name button reads "→ <port>"
and opens no picker, and a MIDI clip may be placed on it with no instrument; its clips and keys are
the notes sent to the port.

**The MIDI and audio effects pane's heading row** (`chain_header`, Master and a track alike): title,
name, `Latency: 12.3 ms` ("0 ms" when none, always shown, no hover), `In:`, `Out:`, the chain power
pill at the right, "on" in the track's accent (the DAW accent on Master), as the slots' bypass toggles are. The latency is the track's MIDI chain plus its audio chain
(`EffectChain::gui_latency_samples`, the engine's `counts_latency` rule: a bypassed or switched-off
audio slot still counts), never the instrument's; Master reads its chain.

**An embedded face** is the body of a standard effect box (`chain_pane.rs`): `slot_face` is the one
per-kind table, `slot_outer_width` the one width rule. The box draws its own frame, Title-case name,
header (on/off and the promoted knob, `raised_row`) and thin accent line, then, for a running slot with
a face, gives the face a child `Ui` of the body's rect (the inner width x 106 px) in place of the curve
strip and the parameter rows; the drawing is the panel's own, never a second one. Selection, bypass,
drag, drop, the slot menu and the double-click that opens the editor are the standard box's. A missing
or failed slot and every other effect keep the standard rows. The Compressor
(`compressor_ui::draw_face`): its transfer curve at the left, the panel's `dynamics_graph` with both
handles and the level dot, a square with a gap of 6 px (`FACE_TOP_EXTRA` and `FACE_GAP`) between the
heading's rule and it and the same under it, taking the body's whole height otherwise, and
at its right, level with its top, one column of knobs (the Compressor's `FACE_KNOBS`: KNE, ATK, REL, OUT, no values) drawn by
`face_with_knobs` (the one skeleton of a face: it hands the square drawing its side, then draws the Body-font
three-letter labels and `KnobSize::S` knobs at the standard rows' height and gap, a pan from its centre),
which later kinds call too. A face shows no knob the drawing (its handles) or the box's heading knob
already sets. The Limiter's and the Gate's boxes (`limiter_ui::draw_face`,
`gate_ui::draw_face`, one box wide) draw the same way from their panels' graph builders
(`limiter_graph`, `gate_graph`), all three through `dynamics_face` (curve and knobs): GAI, KNE,
REL, AHD and RNG, KNE, ATK, HLD, REL. The Parametric EQ's box is two boxes and the gap wide (336 x 144 px)
and its face (`parametric_eq_ui::draw_face`) is the panel's graph across the whole body (322 x 106 px,
`GraphStyle::face`: 12 px tokens, no zone pills or axis labels, a split Mid/Side graph as two halves) with
the spectrum behind the curve from the panel's analyzer state (`analyze_lanes`, advanced once per
pass), its gestures in place (a right-click on a token is the band's type menu, not the slot's),
repainting every 50 ms (the panel's 16 ms); no knob column. The Stereo Imager's box
(`stereo_imager_ui::draw_face`, one box wide) shows the panel's vectorscope (the same `draw_scope` on the
same `Readouts`, in the face's square) at the left and at the right the current
mode's knobs through `face_with_knobs` (`FACE_LABELS` beside `SHOWN[mode][0]`: BAL, WID, MID, SID, STZ (Stereoize); L, R; POS, SPR, TIM, SHD); it repaints only while audible
audio arrives. The Wummsgeber's box (`wummsgeber_ui::draw_face`, one box wide) is the panel's own
`draw_cycle_view` across the whole body (curve editable, live waveform and phase line, the Tracks pane's
grid handed down in `RowPlugins`), no knob column, with a waveform memory of its own beside the open
editor's. The Flanger's and the Phaser's boxes (`flanger_ui::draw_face`, `phaser_ui::draw_face`, one box
wide) show the panel's live response graph with its handle in the face's
square and four knobs through `face_with_knobs` (RAT, DEP, LOW, WID; RAT, DEP, STG, WID; with Sync on RAT
is the synced division, `chorus_ui::rate_face_row`); the graph repaints
every 33 ms, only while the plugin reports a live sweep. The Transient Shaper's box
(`transient_shaper_ui::draw_face`, one box wide) shows the panel's scrolling scope (`draw_scope`, the
history shared with the open editor) in the face's square and five knobs (TRN, TAI, SNS, LEN, OUT)
through `face_with_knobs`, its bipolar rows from the centre. Every face label shows its
parameter's full name on hover.

**An Output Bus in the MIDI and audio effects pane** shows the line "An Output Bus sends straight to its
port" instead of a chain (`OUTPUT_BUS_TAKES_NO_EFFECTS`); a drop of an effect onto it is refused.

**The Export dialog's row.** In the Quality pane, only while an Input Bus has live external audio, a
checkbox (the High-quality row's `checkbox_ui`, ticked by default per dialog) "External hardware:
record in real time first". Ticked, the footer runs the real-time pass first (it is audible: the
Bus passes the live input to Master meanwhile) and then the render; unticked, a warning line
"External hardware is not in the file" shows under it and the render is the offline one.

**The Export dialog's Check and report.** A **Check** pill beside Export renders the dialog's range
and rate with no formats and no stems and writes no file: its render goes to a scratch folder in the
system's temp folder (never the output folder, which is not made), removed when the check ends, is
cancelled or fails. The done stage, after a check and after any export with a master, shows a block
(`ui/export_ui/report.rs`, a read-only view in, a `Jump` out): Loudness (integrated), Loudest 3 s
(max short-term), Range (LRA, a dash under 3 s), True peak, Overs ("none" or "N samples above full
scale", with "Measured after clipping." under the block). With Normalise's gain the block is headed
"The mix, before Normalise" and a last line gives "Written file: -14.0 LUFS, -1.0 dBTP (gain +2.3 dB)".
True peak, Loudest 3 s and the overs count are clickable when a position exists: the playhead goes to
the range start plus that frame (in the render's rate, converted through the tempo map), the dialog
stays open and the Status bar says "Playhead at the true peak, bar 17, beat 2". No verdicts, colours
or targets.

## The piano roll's performance panel

The model, the order of the sections, their rules and Print: `docs/session-model.md`, "MIDI
clip performance". This is what the user sees.

**The toggle.** The piano roll's toolbar ends, right-aligned, with a **Performance** button. It
only shows or hides the pane (`MidiClip::show_performance_pane`, view state: not saved, not
undone). It never switches the clip's performance on or off: the sections play whether the pane
shows or not, and a section left at its off value changes nothing. When shown, the pane lies over
the right `PANE_WIDTH` (166 px) of the note grid (from below the toolbar to the window's foot, the
lower lanes included). The window keeps one size, `piano_roll::WINDOW_SIZE` (800 x 664, which
fits the whole pane without a scroll, and leaves 104 px on a 1366 x 768 screen), with the pane on or off: the grid, its rulers, lanes and
key column always span the whole width, and notes under the pane are reached by scrolling. The
pane is opaque, on its own `Order::Middle` area (`performance_pane::overlay`), so it hides the
notes, the playhead and the lanes under it and takes every pointer event over it: egui's hit test
and `layer_id_at` stop at it, and the grid's raw pointer reads (Ctrl+wheel zoom, middle-drag pan,
the right-click note menu and eraser) check `rect_contains_pointer`. It slides in from the
window's right edge when the button turns it on and back out when it turns off
(`ctx.animate_bool_with_time`, `SLIDE_SECONDS` 0.15 s; repaints only while it moves), driven by
state, so a load slides alike; a window opening with it shown shows it in place. Its area measures
itself unseen on the first frame it ever shows, as every egui area does. A generator clip has no
pane.

**The frame.** The pane is a DAW window frame (`egui::Frame::window`: the window fill, a 1 px
stroke, the window's margin and corner), not a plugin pane: no accent band. Its shadow is the
window frame's mirrored to fall to the left and below, away from the window's right edge the pane
sits against (`pane_frame`). The frame is as tall as its contents.

**The pane** (`piano_roll/performance_pane.rs`; a read-only `PaneView` in, one `PaneEdit` and a
Print click out, the edit applied by `draw_panel` as one clip-history step per gesture, pushed at
its start). Each section is a title above its controls, left-aligned, with the section's
explanation on the title's hover. Every control is a house widget: mid-sized arc knobs
(`KnobSize::M`, 20 px) with the value on hover and while dragging, a caption under each, 48 px
cells (`CELL_WIDTH`) in rows of up to three, `widgets::dropdown`, `pill_toggle`, `pill_button`.
Top to bottom:
- **Arp**: a pattern dropdown across the row with **Off** as its first entry and no caption (its line is
  as high as the dropdown, no caption room under it), then
  a line with the **Rate** knob and the Range knob (inactive for "Guitar picking" and "Guitar
  strum", which have their own range). Rate steps through the grid's divisions
  (`GRID_LABELS`, 1/1 to 1/12) through `division_knob`, the one stepping knob the Arp and the
  rate controls share (`ui/widgets/rate_control.rs`); no value shows in the knob, so its caption
  reads the current division and the hover and drag name it. A turn is one clip-history step.
- **Chance** (its own block, a ruler above it): Chance and
  Skew knobs and a **Root** checkbox (Protect root).
- **Strum**: a direction dropdown with **Off** first, and the Speed knob.
- **Flam**: Time, Level and Above. A Time or a Level of 0 is off.
- **Humanize**: Timing, Length and Release.
- **Randomize**: Velocity, Pan and Tuning. All three are Humanize's amounts in the model
  (`Humanize::velocity`, `pan`, `tuning`); the pane titles them apart.
- **Velocity**: Range and Offset.

A thin horizontal ruler (`ui.separator()`) lies between every two blocks: after Arp, Chance,
Strum, Flam, Humanize, Randomize and Velocity, after the Rand line and after Init; none above
the first block. Every knob resets to its section's default on a double-click, one undo step
(the house knob's; a right-click types a value, as on every knob).

There is no power switch on any row: a section is off when its values say so (Chance 100, Arp
and Strum Off, Flam Time or Level 0, Humanize and Randomize all 0, Velocity 100 % and 0).
Timing amounts read as a percentage, the hover adding the time: "12% of a 1/4 step (= 15 ms at
120 BPM)". The rows sit in a vertical scroll area: in the default window they all fit, a shorter
window scrolls them above the **foot**, pinned at the pane's bottom: **Rand** (a new seed, one step) and
**each pass** (a different random result on every loop pass, a toggle) on one line, a ruler,
then **Print** (inactive while the performance changes no note) and **Init** (every section back
to its default in one undo step, leaving the seed, each pass and the checkbox; inactive while
every section already is) as wide as the Arp dropdown, one under the other, a ruler, and under
the foot the checkbox **Ignore other MIDI effects**: ticked, this clip's notes go around the
track's MIDI effects. It is unchecked by
default (`MidiClip::skips_midi_effects`) and applies only while the performance is on. There is no
Played view button: the played view below is always on.

**The played view** (`piano_roll/played_view.rs`, view state only, always on): while the
performance changes notes, each note's outline stays where it is written and its fill moves to
where and how it plays (start, length, velocity). A note none of whose generated notes plays (all
its Arp steps dropped by Chance) is its outline alone; a note the panel added (an Arp step beyond
a tone's first, a grace note) is a fill alone at half opacity, under the written notes. The hover
names a played pan or tuning that differs from the written one. Clicks and drags edit the
outline: hit-testing never reads the played view. With each pass on and the song playing, it
shows the pass the song plays under the editor's placement, otherwise the first. Fills are not
swung, and ghost notes of other clips stay written. In the lower lane each bar keeps the written
value and gets a 6 px value mark (a horizontal line from the bar's left edge, the note's start, in the bar's colour)
at the played velocity, pan or tuning; Release velocity marks the written value. The view is kept per open piano roll in
`app_state/performed_notes.rs`, rebuilt only when the clip, the pass or the bar length changes.

**Playback in the grid.** A note flashes white as the playhead passes its played start and fades
back over a sixteenth of a bar of playhead travel (`note_flash`; a looped clip flashes every
pass). A sounding pitch tints its grid row and its key with a muted shade of the note colour, a
white key a little more of it, a key held with the mouse the strongest shade (`SoundingTint`).

**The computer keyboard** always plays notes; a plugin window's own keyboard pill hands the letters
to that plugin. It plays from a focused piano roll as it does from an instrument window
(fed into the frame's `KeyboardFeed`, applied once by `apply_keyboard_events`); a Ctrl or Alt
chord stays the piano roll's shortcut, a focused Name field keeps its letters, a modal dialog
(Quantize) pauses it as in the main window, and a generator's editor keeps its keys to itself.

**The Tracks lane** marks a clip whose panel changes its notes with a small **P** at its top
right, on the name's line in the name's font (`fonts::small_font`) and colour (`clip_text`)
(`lane_draw::performed_mark`), left out on a box too small for the name; the lane itself draws
the written notes.

## The Sampler's panel

The Sampler's editor window (`ui/sampler_ui.rs`, the Slicer's lower row and its waveform
gestures in `ui/sampler_ui/slice_pane.rs`), top to bottom.

Every pane of a row has one
height and the last pane of each row stretches to the panel's width; each row's pane widths
are measured (`RowSizes`), so the window never jumps, whatever the mode.

The window is resizable and never smaller than its measured size. Room beyond it goes to the
waveform alone: the plot, its info strip and scrollbar take the extra width, the plot the extra
height (the panes keep their measured sizes, left-aligned; the lower rows and the piano strip
move down with the plot). A wider plot reveals more of the sample at the same seconds per point
(`follow_width`, the one place a resize touches the view, clamped to the sample), it does not
stretch the picture; peaks are bucketed one per drawn point (256..=4096), zoomed out from an
overview of each trace, zoomed in from the frames, by the lanes' rule but only once each point
has a whole bucket (`waveform_overview::too_coarse`; `ui/widgets/sample_display.rs`).

Between the plot and its scrollbar, here and in the Sample editor, a **note strip** names the notes
and chords found in the sample (`ui/widgets/note_strip.rs`, 13 points, always reserved; nothing in it
answers the pointer): "?" where a pitch has no certain name, "…" while the file waits for its
analysis, no frame when there is nothing. The Sampler names the file as recorded, mirrored under
Reverse in Playback; the Sample editor what the clip plays, stretched, mirrored and tuned. The names
follow the "Note names" setting (`KeyboardLayout::note_key`): sharps under Default; By key, the
project's key when enough of the sample lies in it (`chords::names_follow_key`), else sharps.

- **Browse for Sample**, a pill above the panes.
- **The top row, the sample's own panes:** Sample (Normalize, one pill cycling Off, Peak and
  RMS and reading the mode while on; Swap L/R, Remove DC) | Tune (Step, the Coarse Tune, over Fine, label-left rows of the small knob) | Stretch (its
  switch; Length, the bars the play region fills at the Sample Tempo: text and a knob flush
  right (`ValueKnob` over `LogRaw`; a drag or wheel snaps to the ladder 1/4 .. 32 bars, those
  within the tempo range, and with the fine key to whole beats; a double-click puts back
  the automatic length, `app_samples::automatic_tempo`; typing takes any length); Keep onsets;
  and, for a WAV that states its own tempo (ACID chunk, read once per sample into
  `WaveformCache::file_tempo`), a small read-only line "Was 90, now 65 BPM", "Was 90 BPM" with
  Stretch off) | Envelope (its switch in the heading, the AHDSR knobs) | Output (Delay, the voice's
  start delay, sound and envelope together, then Gain). The Envelope Curve,
  Lin by default, is on the Generic tab only.
- **The info strip:** the file name; its tempo says "other keys repitch" only in Playback; in Slicer mode, while a slice point is hovered or
  dragged, the timing readout in its place ("Slice 3: 12 % late (15 ms)", "Slice 3: on the
  sixteenth"): the point's distance from the nearest sixteenth of the Sample Tempo, counted
  from Play Start, as a percentage of a sixteenth with milliseconds second.
- **The waveform:** Play Start and Play End in both modes (in Slicer mode their hovers, and
  the Sample Tempo's, say that their automation takes effect a moment late), the dimmed
  outside, the onsets the plugin found (the marker snap reads them, mirrored under Reverse
  in Playback), the envelope overlay. Playback adds the loop markers.
- **Playback | Slicer**, a toggle under the waveform (the Mode param). Slicer is inactive
  without a sample. With the whole-sample Reverse on, a switch also flips Play Start and Play
  End, in the same undo step, so the same audio stays selected; in Slicer mode the waveform
  is drawn unreversed. In Slicer mode the Grid snap pill sits beside the toggle (Playback has
  it in its Loop pane; one state).
- **The lower row in Playback:** Keys (two columns: Key track, the Root readout and Detect; Keep tempo (the Keys Keep Tempo switch; its hover says every key plays at the song tempo with Stretch on, as long as the sample with it off) and the
  whole-sample Reverse; the pills all one width, the Root row's or wider; Keep
  tempo is always usable, and has no pill in Slicer mode) | Loop (its switch in the
  heading, Loop Mode Off or not: off, everything under it is inactive and inert, as in
  Stretch, and on again it plays the mode last used, Forward at first
  (`WaveformCache::last_loop_mode`); the modes Forward, Fwd + release and Ping-Pong stacked;
  Grid, Start→0 and End→0; Xfade, its label level with the first pill row), which takes the rest of the width.
- **The lower row in Slicer mode:** Slicing | Slice | Play. Under the Beats method the Slicing pane has the same Length row.

  - Slicing: the method pills Divisions, Beats, Onsets, Manual, and only the chosen method's
    controls, label-left rows of the knob (Beats' Length row's style) beside the pills from
    the heading's rule down, the pane one size in every method: Count; the grid dropdown (entries that would give more than 64 slices
    inactive) with the Sample Tempo and its halve and double, since Beats and the MIDI clip
    are only as right as that tempo; Sensitivity (how many of the hits found become slices,
    strongest first) and Min length. Into Manual the slices shown become manual points.
  - Slice: "Slice N" for the selected slice, or "Select a slice" with its controls inactive:
    Reverse and Active side by side, Gain in dB and Pitch in whole semitones; a double-click
    resets a knob. A setting on a computed slice makes it a manual point in place. A slice
    switched off (Active unlit) keeps its place and stays a cut, but has no key: the active
    slices take the keys from the base key in order, so the keys after it move down, and
    Play Through runs on through it. Create MIDI clip and Send to Drum Kit leave it out.
  - Play: One-shot | Gate and Mono | Poly, with Create MIDI clip and Send to Drum Kit under them
    (the same width); Play through, White keys only and the Base key field in a column right
    of them. A drag or a typed note sets the base; a right-click hands it back to the plugin.
    Create MIDI clip (inactive without an active slice) places the active slices in order as a
    clip on the Sampler's track at the bar under the playhead, selected, the window staying
    open; its hover says that without Stretch the clip keeps time only at the sample's own
    tempo. Send
    to Drum Kit writes a WAV per active slice, then makes a Drum Kit track right under the
    Sampler's with a pad per active slice, one after another (pad and file named by the
    slice's number), and the clip on the pad keys; it is lit while the files are written,
    and a click then does nothing.
- **The waveform in Slicer mode:** each slice is a numbered line at its played start,
  computed slices and manual points in two theme colours (`onset_tick`, `slice_manual`), a
  reversed slice's number after an arrow; in Onsets each onset is a mark on the floor whose
  height is its strength, dimmed when Sensitivity leaves it out; the sounding slice is lit
  with a faint fill; a slice switched off is veiled as what lies outside the play region is,
  its line grey; no loop markers. Gestures: a click on a slice's region selects it and
  plays it while held, as a strip key does (no Latch, no Grid assist); a click outside every
  region, or Escape, deselects; a line drags its point through the marker snap, between its
  neighbours, one undo step (the first slice sits on Play Start and moves with it; the play
  markers win where they meet a line); a right-click on a line deletes it or opens its menu,
  as the control scheme's right-click on an item says, the hover naming the gesture (the
  menu also holds "Deactivate slice" or "Activate slice"); a double-click adds a manual
  point.
- **The piano strip** at the foot: the keys that hold a slice are tinted, the sounding one's
  more; in Slicer mode the strip shows no Root and a right-click sets none.
- **The Status bar** says when slices were left out over 64 or above key 127, once per change.
- **Ctrl+Z in the window** undoes the newest of its edits across both histories, a knob
  through the window's parameter undo or a slice-table edit through app undo
  (`edit_history::UndoLanes`); the clip Create MIDI clip placed is left to the main window's undo.

## The preset bar and picker

Triadic Synth, Drum Kit, Groovebox, Schrittmacher and Luthier draw one bar (`ui/preset_ui.rs`):
◂, the name box (one width, 220 pt, a longer name cut and shown whole on hover; "No preset", or
"Init" after Init), ▸, the preset's category and author (one width, 130 pt, cut and whole on
hover, kept while empty), Init, Save. Opening Save closes the picker. The name box opens the picker
under it (`ui/preset_picker.rs`): "Where" (Factory, User, the preset libraries added by the user),
a Filter field over the list, the details of the pick. A subfolder is a row that opens. With text
in the filter the list holds the hits of every folder of "Where", subfolders included, each with
its folder. A click or Up/Down loads at once, a double click or Enter also closes, Escape clears
the filter and then closes; the arrows of the bar step through the list as it stands, filter
included (never opened: the loaded preset's folder), from the file last tried, so a broken one
does not stop them; an arrow with nothing to step to opens the picker. The selection follows a
change of what is loaded (undo, a drop). "Manage libraries…" opens the plugin's preset libraries.

The Drum Kit and the Groovebox list kits (`.sfz`) too (`drumkit_ui/kit_source.rs`): "Where" is
Factory, User, the bundled kits and, once they show a preset or kit, the sample libraries and the
Online libraries' download folders (no preset libraries); "Manage libraries…" is the Browser's
sample libraries dialog. A picked or dropped kit that wrote the pads is one undo step and the
bar's name; a file that cannot be read changes neither. The `.idf` beside a `.sfz` with its own
name, else the first, names the pads; a dropped `.idf` takes the `.sfz` the same way.

## The Drum Kit's panel

`ui/drumkit_ui.rs`: the preset bar, the 4x4 grid of pads, the Pad settings.
The panel shows pads 1-16 only (the owner, 2026-11-20: a kit holds any number of pads, its
interface exposes 16; the pages of 2026-11-17 are gone). The plugin keeps up to 128: pads past
16 keep their sounds and keys and play from their keys and from MIDI clips, a kit
import loads them all. The sounds load in the background: the preset bar's name box fills as the
SoundFont Player's does, Export and freeze wait, a file that cannot be read is one Status line
afterwards, and a kit whose `.sfz` is gone is looked for as the player's is. The panel shows no
message text (the pinned size is 688 x 296.4, the preset bar's width).
A load's result is split in two (`drumkit_ui/kit_report.rs`, `KitOutcome`): what was done goes to
the app's Status bar as an Info, with, after a kit import or drop, "This window shows 16 pads: the
other 8 play but are not shown." (`hidden_pads_line`, the one home of the count and the sentence,
shared with the Groovebox and Send to Drum Kit); the plugin's own warnings and failures (a kit's
`LoadWarnings`, a file that would not load, "not audio files or kits", "No .sfz file found")
wait behind an orange warning mark (`widgets::callout`) after the preset bar's buttons (on the
Drum Kit after "Export kit…"), as on the Groovebox. A result with only problems sends a short Warn to the Status bar.
Hovering the mark shows the text; a click opens it under the mark until a click outside or
Escape, and closing it drops the message and the mark; a new problem replaces an unread one;
Init clears both. The selected pad is 1-16; a stored one beyond is clamped. Only pads
1-16 have parameters (`pad_control` and `pad_mode_control` are `None` past pad 16,
`choke_group_of` is 0; no code indexes `controls[]` by a pad itself, an audit checks). Files
dropped on the pads fill from the selected pad up to pad 16.

## The Piano's panel

`ui/piano_ui.rs` (found by plugin id, `BundledInstrumentKind::Piano`): a read-only `PianoView` in
(`piano_view`), one `PianoAction::SetSound` out (`apply_piano_action`); the knobs are the shared
large knob and write their own controls. Top row: the **Grand | Upright | Electric | Harpsichord** pills (the plugin's
Sound parameter; each tooltip is the set's short credit and licence, `piano.sound.*` in the texts file)
(the piano has no preset bar), then a permanent neutral info icon, right-aligned on the row, (`widgets::callout`, Info)
holding the four full credits, one per line: who made the samples, what was done to them and
the licence, the Grand's with its CC BY 3.0 link (the owner, 2026-11-29: CC-BY 3.0 asks for the
credit in a reasonable manner, and the mark in the window plus the README's credits is that;
reading it does not remove it; `Sound::credit_line`, in the code because the texts file takes
short lines only). A thin rule (`widgets::selector_rule`) separates the pills from the settings. Then two rows of knobs, all the large size: row one Tone, Dynamics, Resonance, Mechanics, Width
(0..130 %) and Level (dB) for every sound; row two, only while the sound is Electric, Tremolo,
Chorus and Drive, each centred under a row-one column starting at the leftmost (on the Grand,
the Upright and the Harpsichord row two is empty; Tune, Polyphony, Pedal and Tremolo rate are on the Generic tab).
When the plugin could not load its sets, its newest ERROR in `clap.log`
(`plugin_log::last_error_of`, kept by display name; any INFO the plugin logs, its "Sounds
loaded", clears it, so a second, healthy Piano clears the line of one that failed) replaces the knob row
with one line; the selector stays. The window is fixed and the same for all four sounds: its content
size (two knob rows and the key strip; the four pills and the mark fit the six columns, also at 150 %) is measured once per display scale (`measure_panel_size`), so switching
Sound never resizes it. At the foot sits the key strip, at one place for every Sound (the empty second row keeps its space), as wide as the knob row (`widgets::playable_strip`, the Generic tab's), every key lit
(the engine sounds all of them, so the plugin offers no `com.slimphonic.key-range`); a click plays a key.

## The Winds' panel

`ui/winds_ui.rs` (`BundledInstrumentKind::Winds`), in the Piano's shape (`WindsView` in, `WindsAction`s out, params by
name): one labelled row of pills per instrument family (Trumpet: Open, Straight, Harmon; Brass, Woodwinds, Harmonica; `INSTRUMENTS` holds each instrument's
family, so a new one is one line; a family without an instrument draws no row), each pill one Instrument value and only the chosen
one lit, every instrument pill one width (measured over all planned names, so the rows
stay columns when instruments arrive), the credits behind the (i) mark at the end of the first row, a rule under the rows
(`widgets::selector_rule`, the Piano's too), five knobs (Breath, Vibrato, Vibrato rate, Level, and Section, the players on each key, 1 to 3, its number in the
knob's centre) and, as a sixth column under the caption "Play", one tri-state one-line pill twice a knob's face wide, centred on the knob faces (`control_cycle_pill`:
"Mono" unlit for Chords, lit for Mono, "Glide" bright; one hover) and the key strip with only
the chosen instrument's keys lit. Texts: `winds.*` in the texts file. A failed set load replaces the knobs with one line.

## The SoundFont Player's panel

`ui/soundfont_ui.rs` (`BundledInstrumentKind::SoundFont`): a read-only `SoundfontView` in, the
held key out; all it knows is the parameters and `com.slimphonic.soundfont`. The preset bar over
its own picker source: "Where" is User (own saved versions), then the sample libraries and download
folders that hold a SoundFont (the kit source's, `preset_ui::library_places`); a picked or dropped
SoundFont loads as one undo step (nothing changes when the file has no playable sound). The name is
there at once; a load longer than 0.2 s fills the name box from the left. The line of info is the
file's size and licence (`source.json` beside it), or the count of missing sounds; the (i) mark
says the memory, what is not played, the missing sounds and unnamed controllers; a failed load is a
warning mark. Below: the file's own knobs (parameters it names, eight and a "N more" fold) in a
pane titled with the instrument's name, the five "Shape" knobs, a row of key switches (eight in
view, a scrollbar for more; a held pill plays its key) and the key strip, unplayable keys greyed
and switches dark, the one in force in the accent. Empty: one line. The window follows the panel
and grows while the picker or the Save dialog is open. Own versions are ordinary presets carrying
the state. In the picker an `.sf2` opens like a folder of its presets; a preset's name is in the
name box, the `.sf2`'s first in the line of info. A MIDI bank select or program change does not
pick another preset of the file. An automation lane or MIDI link on a controller the file neither names nor uses is grey
("Not used by this SoundFont") and moves nothing until a file names or uses it.

## The Chorus's panel

`ui/chorus_ui.rs` (`BundledEffectKind::Chorus`, found by plugin id): one row of three panes in
signal order, built the Delay's way (controls looked up by name, the shared knob and pill calls
write them, no view or actions of its own; the height probes draw against `probe_controls`, never
the real controls). **Chorus**: the Type pills (Classic | Ensemble | Wide, each with its own
hover) spanning the three knob columns below, the Free/Sync pills over the Rate knob, then Rate,
Depth and Width (all large). Rate is `widgets::param_rate_control` over Rate and Rate Division
(Hz on a log taper while free, a label from `note_values::CHORUS_LABELS` while synced; the Delay's
Time knob is the same call). **Tone**: High cut, Low cut and Colour as three `widgets::label_knob_row`s
(label flush left, small knob flush right). **Out**: Mix. The window is
fixed, 430.8 x 154 measured once per display scale (`measure_panel_size`); Rate, Low cut and High
cut tapers are declared in `tapered_knob_format`.

## The Flanger's panel

`ui/flanger_ui.rs` (`BundledEffectKind::Flanger`, no tap): two columns. **Flanger** (left): the
Style pills Clean, Bucket and Tape across the pane (`style_pills`, three equal pills), the live comb
graph exactly as wide as the pane's inner width (three large-knob columns; |H| in dB, fixed
-36..+36, on the EQ's log frequency axis and grid; the curve is `flanger::response`, one column per
2 px, each drawing the power mean of eight samples as the line and a faint band (`widgets::response_graph`, alpha 0.18) from
its lowest to its highest sample; a column holding half a tooth or more of the comb (`ENVELOPE_TEETH`) draws the comb's
exact envelope instead, `flanger::tooth_envelope` (mean, lowest, highest over one tooth), blended in over the quarter tooth before
(`RESOLVED_TEETH`), so the picture does not flicker as the sweep moves; Bucket's low-pass shows; Tape draws `flanger::tape_response`, the
comb with no loop gain and only Feedback's sign as the wet's polarity: a drawing shows only what is heard), then Delay (log, 0.1 to 15 ms), Feedback and Low cut (log, the lowest position reads Off) as
one row of three large knobs, each column as wide as the widest of the three labels needs (so
"Feedback" stays on one line) and the graph as wide as the three. The curve follows the delay the plugin reports through
`com.slimphonic.sweep` (`PluginReadouts::sweep`, polled after each block, read by the panel outside
any tap); without it, Delay, also while the flanger sleeps or is bypassed, and a sandboxed flanger
has no live readout and draws at Delay. One handle sits at 500 / Delay Hz (x: the first notch, a
peak below zero Feedback) and at Feedback (y, -95..+95 % over the graph's height): a drag sets both
as one undo step, a right-click resets both. **Tape** has no Feedback amount (its sign is the
polarity): the Feedback knob's cell holds one Invert pill (lit while Feedback is negative; a click
flips the sign, keeping the magnitude, from 0 setting -1 %, one undo step), the handle moves Delay
only and a reset resets Delay only. **Sweep** (right, top): Free/Sync, Rate and Depth as large
knobs (Rate without a value line under it, its value shows while dragged or scrolled), Envelope (the Env
parameter, -100..+100 %, how far the input's level pushes the sweep) and Env release (20 ms to 2 s,
time taper) as label-left rows; in Tape they take the inactive look, since Tape's sweep ignores Env
(`crates/flanger/src/sweep.rs`, `read_cell`). **Out** (under Sweep, as wide): Width and Mix; Sweep
and Out together are as tall as Flanger (`PANEL_ROW_GAP` between them). The window is one size in
every Style and fixed (`measure_panel_size`); the tapers are in `tapered_knob_format`.

## The Phaser's panel

`ui/phaser_ui.rs` (`BundledEffectKind::Phaser`, no tap): the Flanger's layout, the same two columns
at the same width (`ui/sweep_panel.rs`'s `SweepPanel`, one layout the two panels are given their
words and cells for). **Phaser** (left): the Clean / Vintage Style pills, the response graph
(`widgets::response_graph`, the curve `phaser::response` at the Mix control's value with the level
gain, drawn like the Flanger's: a line and a faint band per 2 px column from eight samples) as wide as the pane, at the frequency the plugin reports through
`com.slimphonic.sweep` (`PluginReadouts::sweep`, Hz here), Centre while it sleeps, is bypassed or
sandboxed, and under it one row of three large knobs: Centre (log), Feedback and Stages (stepped
2 to 12, the stage count in the knob's centre, `knob_control_ui_value_in_centre`).
One handle sits at Centre (x) and Feedback (y, -90..+90 % over the graph's height): a drag sets
both as one undo step, a right-click resets both. **Sweep** (right, top): Free/Sync, Rate without
a value line, Depth, Envelope and Env release. **Out** (right, bottom): Width and Mix. The handle's
edit and the live readout are the Flanger's (`flanger_ui::handle_edit`, `live_sweep`). The window
is fixed (`measure_panel_size`), as wide as the Flanger's; the tapers are in `tapered_knob_format`.

## The De-esser's panel

`ui/deesser_ui.rs` (`BundledEffectKind::DeEsser`, a mono tap): the level display on top across the
panel's width, with no graph (`dynamics_top_row_with(.., None, WaveformOverlay::DE_ESSER, ..)`:
the Gate's `LEVELS` strip with the gain line on a 0 to -24 dB axis, so the default 8 dB is a third
of the strip; the line is the plugin's `dynamics-meter` reading, pushed per block on the tap's
frame stamps like every dynamics panel's), then two panes of one height with their knobs on the
floor (`on_floor`). The panel is 320 px wide (`PANEL_WIDTH`, the Transient Shaper scope's floor);
the panes' natural widths are scaled so the row fills it edge to edge with `PANEL_ROW_GAP`
between them (`pane_sizes`, local: the Gate's `pane_widths` is for its three panes). **Detect**:
Frequency (M, log, Hz/kHz through `KnobFormat::Frequency`) with the Listen toggle directly under
it, centred in the pane. **Reduce**: Threshold (L) and Range (M) side by side, each in a cell as
tall as the L knob with the knob centred (one knob centre, one label line), under them the Split | Wide pills (the `Band` choice, `control_pill_row`)
spanning the two columns. The window is fixed (`measure_panel_size`); the one taper is in
`tapered_knob_format`.

## The Slim Stereo Imager's panel

`ui/stereo_imager_ui.rs` (`BundledEffectKind::StereoImager`, found by plugin id; a stereo spectrum
tap for the readouts): a row of Mode pills (Balance, Per channel, Position), then three panes at one
height, controls looked up by name through the shared knob and pill calls. **The mode's pane**
shows only that mode's controls (the table `SHOWN`, one list of names per mode, drawn and tested
from the same table; Mode, Output and Listen are heard in every mode), the pan first in each, a
pan labelled "Pan" in both Balance and Position: Balance (Pan, Width, Mid gain, Side gain; Low,
Mid, High width, Stereoize with the "Mono input" mark beside it; Low split under Low width, Swap L/R, High split under High width),
Per channel (Pan L, Pan R; Ø L, Ø R), Position (Pan, Spread, Time, Shadow, the mono line under
them: `mono_line` reads `stereo::pair_positions(Position pan, Spread)`, never drawn in the other
modes). **Stereo**: the vectorscope square (the output as a phosphor XY trace turned 45 degrees,
mono a vertical line, "L" and "R" at the top ends of the diagonals, auto gain with a slow release)
over the correlation bar at its width (the OUTPUT's left against right over ~300 ms, dimmed while
a side is silent). **Output**: the Output knob and the Listen pills (Off, Mid, Side, Left, Right);
the heading is lit while Listen is not Off. The "Mono input" mark (`widgets::callout`) appears
once the INPUT's side has been 60 dB under its mid for one second of audio (frame stamps of the
tap; cleared at once by a side signal). One window size in every mode: a probe pass draws the
three mode panes and the mode pane takes the widest and tallest; the scope's side is what is left
of the shared height (`probe_layout`). Values read in the house formats: "100%", "-50 % / 0 % /
+100 %" (`KnobFormat::Pan`), "60°" (Spread), "3.0 dB", the splits on a log taper
(`tapered_knob_format`). `Panes` returns the readouts' places; `stereo_imager_ui/readouts.rs` holds
their maths and per-slot state (egui memory), read once per frame from the tap (at most 2048
frames), repainting only while audible audio arrives. The window is fixed, one measured size per
display scale (`measure_panel_size`).

**What the controls do** (the plugin, `plugins/slimphonic_stereo_imager/src/chain.rs`). There is no
on/off switch anywhere: every Balance default leaves the sound as it is (Position at its defaults already narrows the image, Spread 60°), a control moved off its default
turns its stage on, and a double-click puts it back (a stage at its defaults costs nothing and is
bit-exact). The order is Polarity, Swap, Stereoize, the side stage (Mid gain, Side gain,
Width, the three bands), Pan with the head, Output, Listen. **Mode** picks which controls are heard; the others keep their values, silent. **Width** (0 to 200 %) scales only the side
(left minus right, halved) and leaves the mid alone: 0 % is mono (left equals right whatever else is
set), 200 % twice the side. **Balance pan** is a stereo pan, a balance of the pair, not a mono pan: each
channel moves towards the edge Pan turns to with the Mixer's constant-power law, so a sound
panned fully to the left is still audible fully to the right, never silent, and a centred sound
is up to 6 dB louder on the one side at full Pan (Output is the remedy). Per channel's Pan L and Pan R place the
two input channels separately (rest at -100 % and +100 %). **Position** stands two sources at
`stereo::pair_positions(Pan, Spread)`, Spread 0–90° each side of the pair's centre, the pair
narrowing towards an edge; **Time** and **Shadow** (0-100 %) are how a head hears them (hard pan = 90 degrees): Time delays the far side up to 0.66 ms,
Shadow dulls it and lets it hear the sound; Shadow alone keeps the mono sum, Time costs it. The
**mono line** (`mono_line`, `stereo::head::mono_dip` of the two Position sources) under the Position row reads "Mono: safe"
or "Mono: -11 dB at 1.2 kHz", the worst dip in a mono sum and where. **The three bands** (Low, Mid, High width, split at Low split 40-800 Hz and High split
1-12 kHz) widen or narrow the side per band; they engage when any band width leaves 100 % and
release one second after all three are back at 100 % (a sweep through 100 % never releases them),
and while they run the phase turns, as in any crossover; the splits alone change nothing.
**Stereoize** adds a smeared, high-passed (220 Hz) copy of the mid to the side: the mono sum stays
exactly as it was and each channel is coloured, the bass stays centred. **Listen** (Off, Mid, Side, Left, Right) listens to one part of
the image and plays in an export too.

## The Zuiver's panel

`ui/zuiver_ui.rs` (`BundledEffectKind::Zuiver`): a read-only `ZuiverView` in (`zuiver_view`, built from
the slot's controls and `PluginReadouts::zuiver`), `ZuiverAction`s out (`apply_zuiver_action`, one
parameter write each, one undo step), so a test drives it without a plugin. Fixed size, measured once
per display scale (`measure_panel_size`, longest latency text "latency 107 ms"; 466.8 x 188 with the
safety margin, it was 452.7 x 200). Two rows. **Notes**, left to right: the **Fixed** and **From midi**
pills stacked (the plugin's MIDI parameter, Off and On; a right-click on Fixed writes the song's key
and scale into the set, one undo step), the piano with the semitone row under it, and **Glide**
(drawn log-like through `KnobFormat`, 25 ms at 0.52; the time the voice takes to reach the note,
higher is slower), **Amount** and **Linger**, large (`KnobSize::L`) knobs with their labels above.
Linger is a plain linear knob in milliseconds (0 to 2000, 250 by default), "Latch" from 1990 up, and is
drawn inactive (`widget_state_scope_why`) while Fixed is chosen, since it only acts on played notes.
Nothing is printed beside the keyboard.

**The piano** (`widgets::equal_column_piano`, 168 x 44 px) is twelve equal 14 px columns, one per pitch
class from C4: a white key is its column over the full height (its letter, no octave digit, near the
top) plus the lower 40 % of the black columns beside it, split in the middle by a thin line; a black
key is a dark column exactly over its own semitone, from the top down to 60 % of the height. It shows
what the pills select. With **Fixed** the set is lit (`selection.bg_fill`), a click toggles a key and
a right-click removes it (`PianoStripResponse::clicked` / `right_clicked`), and no played note shows.
With **From midi** the Fixed set is not drawn and the keys cannot be clicked (the hover says the
played notes are the targets): a held key shows in the piano roll's note colour (`midi_clip_fill`) at
full strength, a latched one at 0.8, a lingering one by its share of the Linger time left. Under it
(`widgets::equal_column_scale_row`, 12 px) the semitone row: the same twelve columns shaded as the piano
roll shades its rows (`extreme_bg_color` for black notes, `faint_bg_color` for white ones) with thin
lines between them, and the two triangles inside it, both pointing up, the bright one over the dim
one. The dim one (weak text colour) is the MEASURED pitch of the voice, the bright one
(`selection.bg_fill`, the accent) the pitch Zuiver holds it to now (`ZuiverReadout::output_hz`, so a
slow Glide shows as a slow glide and Amount 50 stops halfway). Both fold octaves: `semitone_position`
puts a pitch class at its column's centre and cents on the continuous axis, wrapping at the border
between B and C (B plus 60 cents is just left of C's centre at the left end). Each is hidden while no
voice is heard, the bright one also when nothing is corrected (From midi with nothing played, or an
empty set); positions come straight from the readout (repainted every 50 ms while voiced), with no
easing, and the readout already describes the audio heard now.

Second row (the Character pane takes the width the Notes pane has left): **Mode** (Fast and Precise
side by side, "latency 30 ms" or "107 ms" under them; the pane is as wide as the longest text needs,
so it never changes width; one restart on a change) and **Character** (the **Voice** knob, large and
centre-origin like Pan: `pan_knob_control_ui`, neutral in the middle, the arc drawn from there,
double-click resets to the middle; one large knob's width, 28 px, of gap, then Humanize, Vibrato and
Hold as `label_knob_row_with` rows, small knobs at the right).

## Name tags

A small flat tag (`widgets::name_tag`, in the person's colour from `name_color::person_color`, grey when
they are not seen any more, a name past 70 px cut with "…"; not a button) names who holds a piece
(`SaveState::holder_tag`: mine too, nothing while I am alone in the song). Where: the Tracks lane's left
edge, bottom left (a track's Sound and Lane: one tag when one person holds both, " S" and " L" marked when
they differ or only one is held; a lane-less Bus or Group shows its Sound's at the same spot of the empty
area; not on a Collapsed row or a layer row), a clip's box bottom right (the visible part of the box, only
where it is 60 x 28 px, and for a sample clip only where no clip above covers the corner), the right end of
a Clips-tab MIDI or automation row and of a Samples-tab Project row (the name is cut before it), last in
the Top menu's row (the Song, after the People pill), and right-aligned on the Master label's line (cut to the pane; no knob moves). Hover (only where a `Ui` paints it: rows, tempo field, Master) `tags.*` in
`config/texts/en.json`.

## The People pill

"People 3" (`ui/people_ui.rs`, `pill_button`, me included) comes last in the Top menu's row, before the Song's tag, only while somebody else is in the song or holds a piece (`SaveState::others_here`, `people_count`: ids of `Watch::people` and of the holders, mine left out, windows of one id are one person). Its list (`popup_below`, 320 px wide, scrolling past 12 rows) is built only while open (`people_view`): one block per person, me first with "(you)", then the others by name; the name tag (grey with "not here any more" when they hold pieces but are not there; "not editing anything" when they hold none), then a row per held piece in the song's order (`piece_label`, cut to the width) with "Take over…" (closes the list, opens the take-over question) or, on mine, "Give back" (`give_back`), greyed while the piece has unsaved changes (hover "Save the song first", `people.save_first`) or a take records on it; an open editor does not block it. `PeopleAction` is returned to `draw_top_bar`.

## Waveform height

Every waveform is drawn with a square-root height law (Bram, 2026-11-28): a take at -40 dB fills
10 % of the half height instead of 1 %, -20 dB fills 32 %, full scale still reaches the top. The
law is `crates/waveform_scale` (`Scale::{Linear, SquareRoot, Decibel}`); its `DEFAULT` constant is
the one line that sets it for the whole app. Lane clips and the live take (`tracks/lane_draw.rs`,
clip gain first, then the law) and the shared peaks painter (`widgets::waveform_peaks_ui` and
`waveform_rms_ui`: the Sampler, Drum Kit and Groovebox views, the dynamics scopes, the Wummsgeber
cycle view) both go through it; a source audit (`docs/guards.md`) fails a new painter that scales a
peak by a half height without it. Not waveforms, so linear or their own axis: meters, the loudness
chart, the dynamics amplitude chart and gain trace (dB), spectra, automation lanes, the fade curves
and the Sampler's envelope overlay (both are drawn from the bottom edge on their own 0..1 axis); overlays that show a gain (fades, envelopes, the Wummsgeber's shape) keep their own linear 0-to-1 scale over the plot and are not bent by the waveform law (Bram 2026-11-28).

## `src/ui/` beyond the five regions

**The missing-plugins dialog** (`ui/missing_plugins_dialog.rs`): after a song opens with plugins that are not running, a modal lists one row per plugin with its status and, where it helps, Install, Install again or Go to website; Continue or Escape closes it. **Install all** shows only while every row not back in place can be installed, and takes the entries one at a time, each once: the next starts when no question is open and no install runs, a no skips only that one, and closing the dialog starts no more.

**Popups, one rule** (Bram, 2026-12-21): every menu, dropdown, picker and right-click menu opens `widgets::POPUP_GAP` (2 points) from what opened it (below it, or above when it flips; from the pointer for a right-click), and no entry wraps: a menu is as wide as its widest entry, one longer than 480 points is cut with an ellipsis (`popups.rs`: `popup_below`, `dropdown`, `menu_button_until_closed`, the `*_until_closed` openers; submenus keep egui's own offset).

**`src/ui/` beyond the five regions**: one file per bundled plugin's
own GUI panel — `arpeggiatore_ui.rs` (a MIDI effect's: one Arp pane with Pattern and Rate
dropdowns in the clip Arp's words and Range and Gate knobs, no spectrum or sidechain tap),
`chorus_ui.rs` ("The Chorus's panel" above), `flanger_ui.rs` ("The Flanger's panel" above), `phaser_ui.rs` ("The Phaser's panel" above), `deesser_ui.rs` ("The De-esser's panel" above), `compressor_ui.rs`, `delay_ui.rs`, `drumkit_ui.rs` ("The Drum Kit's panel" above),
`gate_ui.rs`, `limiter_ui.rs` (the transfer graph and one chart: input level fill, output level line and, as the one accent line, the gain reduction on a magnified 0 to -18 dB axis while the levels keep 0 to -48 (3 dB is 25 px; the Compressor's -48 dB would give 9), the output's 400 ms LUFS only as a "x.x LUFS" number at the top left; four panes Ceiling (Ceiling, Knee), Release (Auto, Release, Ahead), Detect (TP, Delta, Link), Gain (Match pill over the Gain knob, as Auto sits over Release's)), `luthier_ui.rs` (with `luthier_ui/`: the
top-view `canvas.rs`, its gestures in `top_view.rs`, the string
`ruler.rs`), `parametric_eq_ui.rs` (a row of four layout pills on top (no hover text), a separator under it above the Analyzer row, Stereo / Mid/side A / Mid/side B / Stereo + Side: a pick resets all seven bands (Type, Freq, Gain 0, Q, Slope, Channel) to the layout in one undo step, Output, Mid and Side Gain stay; a mid/side group's boundary cut filters (the Mid group's last band, a low-pass; the Side group's first, a high-pass) start switched on and fully open, at 20 kHz and 20 Hz (an Off band would store no kind); the lit pill is the one whose seven Channel values match the bands now, none after the Generic tab or automation set another pattern; there is no per-band Channel knob, the param stays; the selected band's row: Type, Slope, Freq, Gain, Q; Mid, Side and Out gain knobs at the right; `graph_is_split` says whether any Channel base or Mid/Side Gain base is off its default or an Absolute lane covers one; when it says so the graph is two halves in the same rect, a "Mid" heading pill (the zone pill's drawing) over the left and "Side" over the right, each a full graph in every Display mode: Mid draws the bands whose Channel is Stereo or Mid plus Mid Gain over the (L+R)/2 spectra, Side those whose Channel is Stereo or Side plus Side Gain over the (L-R)/2 spectra; a band's token is drawn once (`Lane::shows_token`: a Stereo or Mid band's in the Mid half, a Side band's in the Side half; the curves stay as `hears` says, so a Stereo band's token in the Mid half moves the Side curve too); a token's right-click menu offers the Type only (the Slope is the band row's knob); zone names appear only in the single graph), `piano_ui.rs` ("The Piano's panel" above),
`reverb_ui.rs`, `sampler_ui.rs` ("The Sampler's panel" above), `saturation_ui.rs`,
`transient_shaper_ui.rs` (a scrolling scope over four panes: Shape, Release,
Bands, Out; the scope is `widgets::dynamics::dynamics_scroll_scope`, which
draws the audio tap's pre/post peaks over two seconds and the plugin's own
applied gain from the gain-trace ring on `PluginReadouts`, 256 blocks of one
packed atomic each), `triadic_synth_ui.rs` (with `triadic_synth_ui/scope.rs`: what
an oscillator's display shows, a basic waveform's or Noise's still
`StaticTrace` and the live `ChaosScope`, which drops from 30 to 10 fps while
`audio_load::is_busy`: the CPU light's reading, published by the light each
frame into the context's memory, busy from 70 % until under 50 %; its Output pane is the Filter
(its LFO's row between the cutoff's fades) and, under its own "Out" heading (a separator above it), the Gain knob; the Filter
opens with a "drive" knob row, then a separator (the Pitch block sits atop the middle
pane, as wide as the Output pane: one cycle pill reading Legato, Legato, Mono over Voice Mode (values 0, 2, 1, off look, lit, bright;
one width for the widest word, the hover the state's text) with the Glide knob right, unlabelled and
active in every state, then "bend in", "vibrato" (rate and depth) and "bend out"; under it LFO -> Osc: four shape pills filling the
width, then one line with the Sync and Retrig pills at one width, "rate" and its knob flush right
(label centred between Retrig and the knob), then a plain "Targets" label and
the target rows): the Amp Envelope section is gone, each oscillator has its own envelope
(no Hold) in its Osc row, which reads large level, display, step over fine, atk dec over
sus rel (mid knobs, `knob_grid`), Mod or Unison; the Filter's fades read "cutoff fade-in"
and "cutoff fade-out"),
`wummsgeber_ui.rs` — each dispatched by plugin
id through `effects::BundledEffectKind` (`EffectSlot::bundled_kind`)
and `effects_ui::BundledInstrumentKind` (a hosted third-party plugin
falls back to a generic slider panel
instead of getting one of these). Plus `list_click.rs` (per-item
double-click for list rows and lanes, and the rename click),
`automation_ui.rs` (the automation-lane editor, not a plugin panel)
and `timeline.rs` (the shared waveform/timeline-view widget the
Sampler waveform editor and the track lanes are all built
from), and `window_placement.rs` (where every editor window opens:
a clip's editor opened by a double-click on the clip just below its visible part, above it
where only that fits (`beside_clip`); any other, or one that fits neither way, halfway between the opening click and the Tracks pane's lane area, on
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
continuous, editing through `param_widget` like a knob, so it
latches automation and is one param-undo step per gesture; not
`timeline::draw_span_scrollbar`, which pans a view), `xy_scope` (the
flat, rounded black scope screen, `PhosphorRing`'s fixed ring of points
drawn as an XY trace fading with age, and a plain one-cycle trace), and
`inline_rename`, the one in-place rename box every renamable row, track, pad and placed
clip uses, opened by a gesture over the item, and `name_field`, the Name field that stands in
an editor window's header for as long as the window is open), `icons.rs` (every glyph the UI draws as a named
`&str` constant; two tests: each renders under `fonts::font_definitions()`,
and no other file in `src/ui` spells one as a literal; plus
`paint_metronome`, the top bar's painted click toggle, pendulum in the
accent when on), `plugin_facts.rs` (the wrapper's facts line), `src/fonts.rs`
(font definitions, `context()`, the breathing-room values), and `panel_probe.rs` (what a plugin panel
measures itself with: its `probe_controls`, a probe `EffectSlot`,
`PerScale::measure`; each effect panel's `probe_controls` is tested against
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

## The Slim Meter Bridge's panel

`ui/meter_bridge_ui.rs` (`BundledEffectKind::MeterBridge`): a read-only `MeterBridgeView` and a returned
`MeterBridgeAction`, in three rows, each folding by its heading (`PaneOptions::foldable`; the state is in egui memory, never
saved), all open at first, top to bottom: Channels, Tonal balance, then Stereo and Loudness. Row 1 is Channels
(`channels_pane.rs`): a pair of vertical peak meters (left, right,
`widgets::level_bar` over -60 to 0 dBFS, green below -12, yellow to -3, red above, the hold line as its tick) per
track cabled to the Bridge's owner (on Master every track cabled to it, Buses, Groups and references through their
computed edge included): the reference tracks first (in their own order), a thin vertical separator, then the other
tracks in Mixer order, each name in its track colour under its bars, then the owner's own pair last (Master's on
Master); the separator is drawn only when there is a reference. The row scrolls sideways when they do not fit. The peaks are the `TrackHandle`'s
post-fader readings and Master's (`SourcePicks::levels` / `master_levels`, read with the picks); the GUI side falls
back at 20 dB/s and holds the peak 1.5 s, per shown track in egui memory under the row (dropped with the track), and
asks for the next frame only while a bar or a hold line is still moving. `draw_meter_bridge` takes a closure that
builds the list, run only while the row is open. Row 2 is Tonal balance (`meter_bridge_ui/tonal_pane.rs`). Row 3 is
the Stereo (`stereo_pane.rs`) and Loudness (`loudness_pane.rs`) panes side by side, each half the width and
the same height (`lower_pane_height`: the taller of the two panes measured with everything shown, 183 px, the Loudness pane the taller; the Stereo
pane's rows are 13 px high and it keeps 6 px under its lowest Corr bar, the Loudness rows are 16 px apart); the row folds as one by either heading, because both panes keep their fold state
under one key (`PaneOptions::fold_key`, "Stereo · Loudness"), and folded it is one heading reading "Stereo · Loudness"
(`PaneOptions::folded_title`) as wide as the whole row. The Loudness pane is a label column (each row's unit sits in its label: "Integrated LUFS", "Range (LRA) LU") and three equally wide columns, Song, Ref and the meters, one even gap between the four (widths measured from the text: the widest of "-100.0", the headings, the two bars and "Reset" with its padding); the values are bare numbers with one decimal, right-aligned under their headings (Song and Ref in the reference's colour, grey while there is none). The meters column is the Reset pill, as wide as the column and level with the headings, and under it the two bars, down to the pane's floor; the pane ends under "Low-end crest". "reference is x.x LU louder / quieter (short-term)" and "(integrated)" are the hover of the Ref values of those two rows, "incomplete since Reset" the hover of the Integrated row's values. The window resizes
in width only, from the 640 px design width: `draw_panel` returns the content size (640 wide, as tall as the open
rows) and the effect window passes it to `fit_window_on_change` with `PanelResize::Width`, which pins the height by
minimum and maximum and takes the content width as the narrowest; closing the window forgets the size last sent
(`forget_fitted_size`), so a reopened window is refitted to the rows as they are folded. The panes and the canvas
stretch with the width. Content sizes (the window adds the wrapper bar and margins: 656 wide, 48 more tall): all open
640 x 592 (window 656 x 640), Channels folded 640 x 485, Tonal balance folded 640 x 378, Stereo and Loudness folded
640 x 448.

Tonal balance: the song's average spectrum in the selection colour (the accent) and the reference's in its track
colour, both as measured (no level matching), over 20 Hz - 20 kHz on the EQ analyser's dB range (0 to -84) and tilt
(1.5 dB/oct about 1 kHz). Each curve is drawn smooth through its band points (`widgets::smooth_through`, a monotone cubic that never overshoots
between two bands; the values are the bands'). The legend (Song and the reference's name, elided when long) is centred
between the last control and Reset. Each is the power average of the last 3 s (no peak hold), at two resolutions the
Coarse / Fine pills switch: third-octave bands (31) or twelfth-octave bands (121), centred on 10^(k/10) and
10^(k/40) Hz so 1 kHz is a centre. The Difference pill (only with a reference) draws ONE curve instead: song minus
reference in dB, +/- 12 dB around a 0 line (negative where the reference is louder). Reset is the panel's one Reset (below).
Without a reference (nothing followed or picked) it is a single-column analyser: one curve, no Difference. The
analysis runs only while the panel is shown, in the app's per-frame drain (`meter_bridge/tonal.rs`: one analysis
per 8192-frame hop, at most four per side per frame); Coarse / Fine / Difference are egui memory per slot, never
saved. The picker on its wrapper bar is labelled "Compare with:" and reads "Follow: <name>" (right-click: back to Follow).

Stereo (`meter_bridge/stereo.rs`, kept only while the panel is shown): per side and per band, Low below 120 Hz, Mid
120 Hz - 2 kHz, High above (`crates/crossover`'s `Lr4Split3` on the mid signal (L+R)/2 and the side signal (L-R)/2),
the **width** = side energy / (mid + side energy) summed over the last 3 s (thirty tenth-of-a-second buckets plus
the one filling), 0 (mono) to 1 (all side), a dash while the band is silent; drawn as a bar per band per side in
the song's and the reference's colours with the number at the right. Under them one **correlation** bar per side:
the shared `Correlation` (left against right over about 0.3 s), drawn by `widgets::correlation_bar` (the Stereo
Imager's bar, moved there), dimmed while a side is silent.

Tonal balance, Stereo and the Momentary and Short-term loudness keep moving while the transport is stopped (the Bridge's tap is fed whenever audio passes, and the panel repaints while audible frames arrive); the Integrated loudness, the range, the true peak and the lines built from them advance only while the transport plays. The Channels row keeps moving, it reads the track meters.

Loudness and dynamics (`meter_bridge/dynamics.rs`, counted whenever the transport plays, panel open or not, so
the integrated figures cover what was played): two columns, song and reference (a dash for every reference figure
while no reference is followed or picked), one decimal, the units Master's chart uses. **Momentary** LUFS: the last
400 ms block; **Short-term** LUFS: the last 3 s (a dash before 3 s); **Integrated** LUFS: BS.1770 with both gates
(`loudness::LoudnessMeter`, one per side); **Range (LRA)** LU: EBU Tech 3342, a dash until 60 s are counted;
**True peak** dBTP: the highest 8x-oversampled peak since Reset; **PLR** dB = true peak minus integrated; **PSR** dB =
the true peak of the last 3 s minus short-term; **Low-end crest** dB = peak minus RMS of the band below 120 Hz (one
LR4 low-pass on the mono mix) over the last 3 s, both from the same window (a sine reads 3.0 dB). The
"reference is x.x LU louder / quieter" sentences (hovers on the Ref values), "level with the song, 0.0 LU" inside half a
tenth; nothing is changed by it (no level matching). Beside them two vertical bars (`widgets::level_bar`, -36 to 0
LUFS) move with the short-term value, the integrated value a tick across each. "incomplete since Reset" is shown when
the tap dropped frames while the transport played. The integrated value is recomputed once per counted second and the range every fifth, so a
reading is at most that stale. A stop counts nothing toward the song (Momentary and Short-term still follow the audio). The transport is read once per GUI frame, and the 100 ms sub-block a start or a stop cuts is not counted (under 100 ms of the song, plus that frame's delay). A seek or loop wrap continues, a
tap gap is skipped and flagged, a sample-rate change starts over.

**One Reset** (the Reset pill in the Tonal balance pane and the one in the Loudness pane send the same action):
clears the spectrum averages, the stereo readings and both sides' loudness, range, true peak and the incomplete mark.
