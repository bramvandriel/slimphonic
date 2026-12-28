# Guards: what can fail a change, and how to satisfy it

Bram's rule: **put code in the most logical place. Never work around a guard by moving code
somewhere illogical, splitting a file oddly or hiding a literal.** A guard you cannot
satisfy logically: stop and say so in your report; the managing session decides (and may
change the guard). Run the guard's test alone first: `cargo test --quiet <test name>`.

All paths are relative to the repo root; the tests are in the app crate unless stated.

## Source-text audits (they read `src/`)

| Test (file) | Trips when | How to satisfy it |
|---|---|---|
| `the_map_tables_name_every_source_file_and_only_real_ones` (`src/docs_map_tests.rs`) | A new `.rs` file in `src/` has no row in a Map table, or a row names a file that is gone (rename, delete). | Add `\| `path` \| Test-only: ... or the concept it owns \|` to the Map of the area `CLAUDE.md` for its directory, or of `docs/code-map.md` for a file directly in `src/`. Rows use the path relative to `src/`. |
| `every_crate_and_plugin_directory_has_a_row` (same) | A new `crates/*` or `plugins/*` directory has no `crates/x/` row. | Add the row to `crates/CLAUDE.md` or `plugins/CLAUDE.md`. |
| `every_style_guide_index_entry_names_an_existing_heading` (same) | A numbered lesson in `StyleGuideAndTips.md` points at a heading that moved. | Keep the `## N.` heading in the file the index names. |
| `no_source_file_grows_past_7000_lines` (`src/source_audit.rs`) | Any `src/**/*.rs` has more than 7,000 lines. | Stop and tell the managing session. Never squeeze code to fit. Past 4,000 lines (any `.rs` under `src`, `crates`, `plugins` or `tools`) `scripts/ritual.sh` only prints a warning ("files past 4,000 lines"); the managing session schedules the split. |
| `song_time_is_converted_only_in_time_rs`, `the_tempo_range_is_written_once_in_time_rs` (`src/time_audit.rs`) | Tempo arithmetic (`* 60.0`, `/ tempo`) outside `time.rs`; a numeric tempo range or clamp literal (`40.0..=300.0`) outside it. | Convert through `time.rs` / the tempo map; bound with `time::TEMPO_RANGE`. A line that is not song time: `// not song time: <why>`; a search window that is not a limit: `// not a tempo bound: <why>`. |
| `bundled_plugin_paths_go_through_one_function` (`src/source_audit.rs`) | A `.rs` file (tests included) spells a bundled plugin's path, `plugins/slimphonic_<x>/…/<file>.clap`. | Get it from `plugin_library::bundled_clap`; a fake path in a test must not look like a bundled one. |
| `file_kind_extensions_are_listed_only_in_their_homes` (`src/source_audit.rs`) | `"aiff"`, `"aif"`, `"m4a"`, `"aac"` or `"mid"` in a production line outside `file_kind.rs` (`"wav"`, `"flac"`, `"mp3"`, `"ogg"` are export's encodings too, `"midi"` a folder and a kind, so they are not looked for). | Ask `FileKind::of` / `FileKind::extensions` (`src/file_kind.rs`); a new audio format goes into `audio_decode::AUDIO_EXTENSIONS` with its `symphonia` feature. |
| `the_vst3_bundle_subdir_is_one_literal` (`src/source_audit.rs`) | The VST3 binary folder literal appears outside `plugin_library.rs`. | Use `plugin_library::bundle_binary`. |
| `every_canonical_path_comes_from_platform_fs` (`src/source_audit.rs`) | `.canonicalize()` or `fs::canonicalize(` in a production line outside `platform/fs.rs`. | Call `crate::platform::fs::canonicalize`: on Windows std's form keeps the `\\?\` prefix and never equals ours. |
| `only_the_webview2_loader_names_the_runtimes_dll_and_registry_key` (`src/source_audit.rs`) | The WebView2 runtime's registry key, client DLL or entry point, or the loader `webview2-com` carries, in a production line outside `online_libraries/win/loader.rs`. | Ask `loader::find_runtime` / `loader::create_environment`. |
| `every_webview2_callback_runs_under_the_guard` (`src/source_audit.rs`) | A `...Handler::create(..)` under `online_libraries/win/` whose body does not call `guarded(`: a panic in it would end the app. | `Box::new(move \|_, _\| guarded(serial, "what", \|\| ..))`. |
| `clap_downcasts_stay_where_they_are_allowed` (`src/source_audit.rs`) | `as_clap_main_mut` or `with_clap_main_thread` in a production line of a file not on `CLAP_DOWNCAST_FILES`, or a listed file that no longer uses them. A sandboxed plugin's half is no `ClapMainThread`, so such a call never reaches it. | What every plugin needs becomes a `NativeGui` method (as `note_names`, `init_state`, `load_state`). A bundled plugin's own panel, or a CLAP feature the sandbox goes without, gets a row with its reason. |
| `a_pads_parameter_is_reached_through_pad_control` (`src/source_audit.rs`) | A production line of `ui/drumkit_ui.rs` or `ui/groovebox_ui.rs` indexes `controls[..]` with `SLOTS_PER_PAD` or `MODE_BASE_ID +` (by a pad). | Ask `drumkit_ui::pad_control` / `pad_mode_control`: `None` for a banked pad (pads past 16 have no parameters). |
| `no_closure_holding_the_egui_context_lock_takes_the_context_again` (`src/source_audit.rs`) | A single-line `.memory(\|`, `.memory_mut(\|`, `.data(\|`, `.data_mut(\|`, `.input(\|` or `.input_mut(\|` closure whose body takes the context or the `ui` again (`ui.ctx()`, `ctx.viewport_id()`, `ui.id()`, `bar_key(ui.ctx())`): the context lock is not re-entrant and a waiting writer between the two reads deadlocks the app. | Compute the value before the closure (`let key = bar_key(ui.ctx()); ui.memory(\|m\| ... key)`). Multi-line closures are not scanned: read them. |
| `every_spawned_thread_inherits_the_test_settings_root` (`src/source_audit.rs`) | A production `thread::spawn`, `thread::Builder::new` or scope `spawn` with neither `inherit_test_root` nor `// no settings on this thread: <why>` within three lines above to twelve below. A redirected test's settings folder is per thread, so a thread that reads settings, state or data folders without the root reads the shared unredirected one. | Take `let root = settings::inherit_test_root();` before the spawn and call `root.apply();` first in the closure (`one_shot.rs` does it for every `OneShot` and `WorkerThread`); a thread that reaches no settings path says so with the marker. |
| `no_caller_takes_a_param_snapshot` (`src/source_audit.rs`) | A window copies every parameter value before it draws to diff after. | Undo comes with the control: `param_undo`'s `EditScope` / `Gesture`. |
| `every_bundled_plugin_is_committed_for_this_target` (`src/source_audit.rs`) | A bundled plugin's `.clap` for this target is missing. | `scripts/ritual.sh rebuild-clap <plugin>` and commit the binary with its source. |
| `no_border_wider_than_one_pixel` (`src/ui/button_audit.rs`) | A stroke wider than `theme::BORDER_WIDTH` in `src/ui`. | 1 px `StrokeKind::Inside`, or `// line, not a border: <what>` (`src/ui/CLAUDE.md` lesson 25). |
| `the_installed_tempo_map_is_read_once_per_block_in_mix_callback` (`src/time_audit.rs`) | A second `tempo_map.current()` read, or one outside `mix_callback`. | Take the block's `SongClock` from `BlockClock` (`src/audio/CLAUDE.md`). |
| `boolean_env_switches_are_read_through_env_switch` (`src/source_audit.rs`) | `var_os("SLIMPHONIC_` or `var("SLIMPHONIC_` in a production line outside `env_switch.rs`, for a variable not on the value-carrying list (`SMOKE_SECS`, `BACKEND`, `COST_LOG`, `PRESETS_OUT`, `PRESETS_WAV`, `BENCH_BASELINE`, `BENCH_ONLY`, `LIVE_CLAP` ...). | A boolean switch goes through `env_switch::read` / `read_off_by_default` and is listed in its header; a new value-carrying variable joins the list in the test. |
| `no_hover_text_is_typed_in_the_code` (`src/texts/tests.rs`) | A production line outside Luthier's files calls `on_hover_text(` or `on_disabled_hover_text(` with a string literal, `format!(` or `&format!(` (also on the next line). | Put the text in `config/texts/en.json` and read it with `texts::text` / `texts::fill`; a hover that only shows data (a path, a parameter's name and value, a reading) gets `// not a text: <why>` on the line or the line above. Hover texts handed to our own helpers as a parameter are not scanned. |
| `whether_a_step_was_made_is_asked_through_an_undo_mark` (`src/source_audit.rs`) | `undo_stack.len()` in a production line outside `app_undo.rs`: at 50 steps the history drops its oldest as it pushes, so the length stops telling whether a step was made. | `let mark = app.undo_mark()`, then `app.made_step_since(mark)`, or `app.retract_to(mark)` to take the steps back. |
| `slimphonic_app_stays_grouped` (`src/source_audit.rs`) | `SlimphonicApp` has more fields than its cap. | New state goes into an `app_state` group (`src/app_state.rs`), or `Track::view` for per-track view state. |
| `vendored_link_and_asio_keep_their_licences` (`src/source_audit.rs`) | A header under `third_party/ableton_link/` lost its licence header (Link's GPL-2.0-or-later text, asio's Boost line; two Link files carry none upstream and are listed), `NOTICE` stops naming both licences, or a licence file is missing. | Restore the file unmodified from the tag (`third_party/ableton_link/README.md` has the recipe); vendored files are never edited. |
| `no_displayed_string_says_link_without_ableton` (`src/ui/link_ui/tests.rs`) | A string in a production line of `app_link_sync.rs` or `ui/link_ui.rs` has "Link" not preceded by "Ableton " (comments and `eprintln!` log lines are skipped). | Say "Ableton Link" in full wherever the feature is named in text; never "Link" alone or "Slimphonic Link". |
| `no_bare_button_in_the_daw_chrome` (`src/ui/button_audit.rs`) | A stock egui button, toggle, radio, checkbox or slider in `src/ui/` chrome (plugin panels in `PLUGIN_PANEL_FILES` are exempt). | Build on `widgets::pill_core` (`pill_button`, `pill_toggle`, `flat_field`; `button_pill`/`toggle_pill` in plugin panels). A menu entry or hit area under a painted widget: `// not a pill: <why>` on the line or the three above. |
| `no_second_pill_painter` (same) | `look::fill_rect(` outside `widgets/buttons.rs` and `widgets/look.rs`. | Paint pill faces through `pill_core`; a non-pill face is marked `// not a pill: <why>`. |
| `no_second_modal_backdrop` (same) | A production line outside `widgets/popups.rs` with an id ending `backdrop"`, or a screen-sized `Sense::click()` allocation (a hand-built modal backdrop: the first click on it raises it over its dialog and disables the dialog). | Build the dialog on `widgets::modal_window` (or `confirm_modal`); a full-screen layer that is not a modal's: `// not a modal: <why>`. |
| `no_add_enabled_ui_in_the_ui` (same) | `add_enabled_ui` anywhere in `src/` production code. | Use `widget_state_scope` (inactive, not faded). A justified use: `// not inactive: <why>` within three lines above. |
| `every_right_click_menu_closes_the_house_way`, `every_popup_opens_through_popups_rs`, `every_text_field_goes_through_flat_field` (`src/ui/widgets/popups.rs`) | a bare `.context_menu(` (use `MenuUntilClosedExt::context_menu_until_closed`); `Popup::menu(`, `Popup::from_response(`, `Popup::context_menu(`, `Popup::new(`, `Popup::from_toggle_button_response(`, `ComboBox::` or `MenuButton::new(` outside `popups.rs` (use `dropdown`, `popup_below`, `menu_button_until_closed`: they keep `POPUP_GAP`); a `DragValue::new` / `TextEdit::singleline` / `text_edit_singleline` without `flat_field` within 12 lines above (files in `OWN_LOOK` exempt). | `widgets::dropdown`; wrap fields in `widgets::flat_field`. |
| `no_glyph_literal_outside_icons_rs` (`src/ui/icons.rs`) | A symbol character literal (arrows, play marks ...) in production code outside `icons.rs`. | Add the icon to `ui::icons` and call it. |
| `only_tools_rs_spawns_processes` (`src/web_catalog/tools_tests.rs`) | `Command::new` in any file but `web_catalog/tools.rs` (two test files are exempt). | Route the program through `web_catalog::tools` (a new `Tool` and an argv builder there). |
| `only_platform_names_os_scheduling_calls`, `process_memory_mb_lives_in_platform` (`src/platform/mod.rs`) | The first is tree-wide: any `.rs` under `src/` outside its `ALLOWED` list (`platform/`, `fd_waker.rs`, `embedded_gui.rs`, `audio_backend/jack/` and `pulse*`, `online_libraries/child/`, `web_catalog/manifest.rs`, `plugin_library.rs`, one `#[path]` test file) naming `libc::`, `zbus`, `RLIMIT_`, `std::os::{unix,fd,linux}`, `libloading::os::`, `"/proc`, `"/sys`, `"/tmp`, `Contents/x86_64-linux` or `.so"` in a production line. The second: the Top menu's memory readout. | Put the OS call behind `platform` (or an existing seam) with a stub for other systems; a genuinely Linux-only file goes on `ALLOWED` with a one-line reason. |
| `the_piano_rolls_row_height_is_read_only_by_the_pitch_axis` (`src/source_audit.rs`) | A production line of `piano_roll.rs` or `piano_roll/` outside `pitch_axis.rs` names `ROW_H` (a `use` line passes). | Ask `PitchAxis::span` / `row_of` / `pitch_at_y` / `rows_in`; a line that is no row position: `// not a row position: <why>` on it or the three above. |
| `the_piano_rolls_picking_paths_never_walk_the_raw_note_list` (`src/source_audit.rs`) | A production line of `piano_roll.rs` or `piano_roll/` walks a list named `notes` (`notes.iter()`, `.iter_mut()`, `.retain(`, `.drain(`, `for .. in notes`, a chained `.iter()`), unless it or the two lines after pick by id or by the selection (`.id ==`, `selected.contains(`). On the Scale tab a note outside the scale is locked, so a path that picks notes without the selection must not see it. A list under another name, or a chain broken over more lines, slips past: the tests of each picking path (`piano_roll/lock_tests.rs`) are the other half. | Pick through `lock::editable_notes(notes, axis)`; a painter, an extent or an id lookup says why with `// reads every note: <why>` on the line or the three above. |
| `a_scales_intervals_are_read_only_by_the_scale_steps_builder` (`src/source_audit.rs`) | A production line outside `computer_keyboard.rs` reads `.intervals()` (a `KeyboardScale`'s semitones). | Build `scale.steps(root)` (`scale_steps::Scale`) and ask it (`contains`, `pitch_class_mask`, `step_of`, `pitch_of`, `shift`, `degrees`); a line that is no scale maths: `// not scale maths: <why>` on it or the three above. |
| `a_pianos_key_colours_and_row_shades_come_from_the_piano_keys_widget_only` (`src/source_audit.rs`) | A production line anywhere in `src/` outside `ui/widgets/piano_keys.rs` names `WHITE_KEY`, `BLACK_KEY` or `is_black_key`, or picks `extreme_bg_color` / `faint_bg_color` by a `black` name within four lines. | Ask `widgets::key_colours` / `row_background`; a line that draws no piano: `// not a drawn piano: <why>` on it or the three above. |
| `every_waveform_height_goes_through_the_waveform_scale_crate` (`src/source_audit.rs`) | A production line anywhere in `src/` multiplies by half a plot's height (`half_h`, `half_height`, `height() * 0.5`, `0.5 * height()`, `height() / 2.0`) with no `waveform_scale` / `law(` on it or the three lines above and no marker, or the shared waveform painters (`ui/widgets/waveform.rs`, `ui/tracks/lane_draw.rs`) stop calling it. | Turn the peak into a height with `waveform_scale::height` / `signed` before scaling to pixels (clip gain first). A line that is a dB axis, a meter or a transfer curve, not a waveform: `// not a waveform height: <why>` on it or the three above (per line, never per file). |
| `the_automation_points_and_the_clip_handles_use_one_painter` and its neighbours (`src/ui/tracks/fade_handles.rs`) | `include_str!` checks that fades and automation points share `paint_handle_dot`. | Reuse those painters instead of a second one. |
| `the_shortcuts_help_file_has_the_f1_lists_groups_and_functions` (`src/piano_roll/tools_menu_tests.rs`) | `help/PianoRollShortcuts.md` and the piano roll's F1 list (`piano_roll::SHORTCUTS` plus `actions::ROLL`) differ in a group, a function text or the order. The keys are not compared. | Change the file's row with the list's, word for word; check its key by hand. |

`scripts/ritual.sh --windows-check` (on demand and in CI, not in the full ritual) runs `cargo check --all-targets --target x86_64-pc-windows-gnu` and fails when a file with errors is not in `scripts/windows-check-known.txt` (empty: add a file only with a reason and the unit that removes it) and on any warning except dead code ("never used"), which the Linux-only features leave behind until a Windows arm exists. It needs `gcc-mingw-w64-x86-64`: the export encoders (`src/encoders.rs`) build C sources. Gate an import only one arm uses with that arm's `cfg`.
Fix the file with a seam (`docs/windows-port.md`), then delete its line: the list only shrinks; a listed file with no errors is reported as clear.
A test that uses an OS call (`libc`, `/proc`, `std::os::unix`, a pipe) is gated `cfg(all(test, target_os = "linux"))` (a module) or `cfg(target_os = "linux")` (a function) so `cargo test` still builds on Windows.
`every_windows_marker_is_in_the_handbook` (`src/source_audit.rs`) fails when a file with a `// WINDOWS:` marker is not named in the handbook's marker section (`docs/windows-port.md`).
`windows_check_known_names_only_existing_files` (`src/source_audit.rs`) fails when the list names a file that is gone; rename the line with the file.

Each audit skips test modules (`source_audit::production_lines`, `is_test_module_file`):
a test file must be a `#[cfg(test)] mod x;` file (`cfg(all(test, ..))` counts too) or named `*tests*` / `tests.rs` to be skipped.

## Behaviour guards worth knowing

| Test (file) | What it pins | If it fails |
|---|---|---|
| `clap_contract_matches_golden_for_every_bundled_plugin` (`src/clap_host/contract_tests.rs`, goldens in `testdata/clap_contract/`) | Only what a host depends on, for every bundled plugin: descriptor, ports, each parameter's id, name, module, range and flags, latency, tail, the extensions that answer. No defaults, display texts or state bytes (a retuned default leaves the goldens alone; text round trips are `every_parameter_text_round_trips`, state round trips are asserted in the same test): projects store parameters by name and automation by index. | If the change is deliberate (a parameter added, renamed or re-ranged, a port changed): `SLIMPHONIC_UPDATE_GOLDEN=1 cargo test clap_contract`, commit the goldens with the plugin. It needs the committed `.clap` files, so rebuild a changed plugin first (`scripts/ritual.sh rebuild-clap <plugin>`). |
| `the_*_renders_to_its_pinned_bits` and `the_pianos_chorus_voicing_renders_to_its_pinned_bits` (`crates/piano_core/src/golden_tests.rs`) | Six renders of the whole piano engine (grand and electric sets, 44.1 and 48 kHz) and the chorus voicing, each to a hash of its output bits (x86-64; the renders have a value each for Linux and Windows). A change in `piano_core`, `chorus`, `string_resonance` or `waveshaping` that alters the piano's sound fails here. | A refactoring must not move them. A deliberate sound change re-pins the hashes in the same commit, with the reason in the file's header and, when it is measurable, the difference rendered before and after. |
| `every_fixture_decodes_to_its_golden` (`crates/audio_decode/src/golden_tests.rs`, goldens in `testdata/decode_golden/`, `<fixture>.windows.txt` where Windows decodes to other bits) | The sample count, a hash of the PCM, peak and RMS of every `test_fixtures/tone.*` decode. | If the decode change is deliberate (a symphonia upgrade): report the peak difference, then `SLIMPHONIC_UPDATE_GOLDEN=1 cargo test golden` in `crates/audio_decode` (on Linux first, then on Windows: each writes only its own files) and commit the goldens. |
| `gui_paths_complete_and_do_their_work_while_every_render_lock_is_held` and two more (`src/lock_discipline_tests.rs`) | The GUI never takes an audio lock; structural edits take one only for a pointer swap. | Do the work through the published copy / pointer swap (`src/audio/CLAUDE.md`). |
| `nothing_is_allocated_on_the_callback_or_the_workers_with_the_log_on` (`src/audio/bus_routing_tests/cost_log_tests.rs`) | No allocation on the audio thread (`alloc_counter`). | Preallocate; see "Real-time rules" in `src/audio/CLAUDE.md`. |
| `every_bundled_plugin_processes_safely_while_the_main_thread_calls_in` (`src/clap_host/concurrency_tests.rs`), `bundled_sleep_tests.rs` | Every committed `.clap` survives concurrent main-thread calls and honours the sleep rules. | The `.clap` may be stale: rebuild it. |

## The ritual's per-project checks

- **Untracked source file** (`check_no_untracked_sources` in `scripts/ritual.sh`, every run but `--merge-check` and `--smoke-only`): any untracked, not-ignored `*.rs` under `src/`, `crates/*/src/`, `plugins/*/src/`, `tools/*/src/` (or their `build.rs`, `benches/`, `tests/`) fails at once with "untracked source files (git add them, or delete them): ...". It trips when a new file was never `git add`ed (the ritual would pass on the file left on disk and the commit break for everyone else). Stage new files by name before the ritual.
- `scripts/ritual.sh --no-smoke` (the app): build, test, clippy with warnings denied on stable
  only (the `+1.99.1` clippy is CI's), `cargo fmt --check`, then the size warning (never a failure).
- `scripts/ritual.sh --auto [--no-smoke]`: the same ritual, tiered by the changed files (it judges the
  uncommitted changes, new files included, so run it before committing; a clean tree or an
  empty change list is refused unless
  `--base <ref>` is given), announcing the tier, the
  deciding file and the steps. **docs** (only `*.md`, `docs/`, `.claude/`, `LICENSE*`): the
  source-reading audits of this file. **plugin** (only files of a `crates/<x>` that the app's `cargo tree` (normal, build and dev
  dependencies, all targets) does not contain, or of a `plugins/<x>`, its `.clap` included, next to
  docs files): each changed project's own run, for a changed crate also every bundled plugin that
  compiles it, the app tests named in `PLUGIN_APP_TESTS` (the ones that load the committed
  `.clap`), the docs audits if docs changed too, licences; no whole-app suite, app clippy or smoke.
  A crate the app links, or a tree cargo cannot compute, is full. Order docs < plugin < normal <
  full: a plugin file next to a `src/ui/` file is normal plus the plugin's project runs.
  `--merge-check` treats plugin like full (the smoke song plays the committed `.clap`).
  `scripts/ritual.sh --self-test` checks these decisions without building (CI runs it; run it
  after editing `tier_of_path`). **tests** (only app test files: `src/*tests.rs`, `src/*tests/*.rs`):
  the app's test, clippy and fmt, no build, licences or smoke. **normal** (only `src/ui/`, `src/fonts.rs`, `src/theme.rs`,
  `assets/` except `assets/presets/`, `config/palette.json`): build, the whole test suite, stable
  clippy, fmt, licences; no smoke run. **full**: everything
  else, and any doubt (a git error, a merge or rebase under way), plus
  `--crate`/`--plugin` for each changed `crates/<x>` / `plugins/<x>`. The lower tiers are
  allow-lists in `tier_of_path`; extend them only on evidence. `--base <ref>` judges against <ref>, `--dry-run` prints the decision only. `--merge-check` (the managing session, on master
  after a cherry-pick) takes the tier over `origin/master..HEAD` and runs the build and both smoke
  runs only when it is full or plugin, built with the fast profile (`[profile.fast]`), not release.
- `--plugin <name>` / `--crate <path>`: that project's own test, clippy (warnings
  denied) and fmt, each from its own directory. A change in `plugins/` or `crates/` needs this
  as well as the app run: a lint the app build never sees (a dead field in the plugin) fails
  here, as CI does. `--app` adds the app run.
- `scripts/ritual.sh rebuild-clap <plugin>`: release-builds and replaces the committed
  `.clap` through `X.clap.tmp` + `mv`. Never `cp` onto a `.clap` (a running app has it mmap'd:
  SIGBUS). Commit the rebuilt binary with its source.
- The smoke run (`SLIMPHONIC_SMOKE=1`, plays out loud) belongs to the managing session. It plays the
  song once per backend (`SLIMPHONIC_BACKEND=cpal`, then `jack`), each `[smoke]` line naming its
  backend; with no JACK server the jack run is reported as skipped, and `SLIMPHONIC_SMOKE_JACK=1`
  makes that a failure. `[smoke] shutdown done` comes before the plugins' exit calls,
  `[smoke] exit done` after them: a fault at close is placed by which of the two was printed.
- `clap_host/param_sweep_tests.rs` (`sweeping_every_bundled_parameter_never_restarts_or_changes_latency`) is ignored on purpose, run only in an adversarial review: `cargo test sweeping_ -- --ignored`.
- The live JACK tests need a running server and are ignored: `SLIMPHONIC_JACK_LIVE=1 cargo test
  --release live_ -- --ignored --test-threads=1`. They are silent (our output is linked to nothing
  but a referee client inside the test). `jack/live_tests.rs`:
  `live_sound_out_reaches_a_referee_client_bit_for_bit`, `live_an_unlinked_client_gets_cycles`,
  `live_auto_connect_links_the_default_sink_silently`, `live_a_user_route_survives_a_rebuild`,
  `live_a_buffer_request_changes_the_running_quantum_and_reverts_on_close` (changes the server's
  quantum for about 2 s, for every client), `live_workers_join_at_the_callbacks_priority`;
  `app_inputs/alignment_tests/jack_live.rs`:
  `live_two_tracks_on_the_built_in_mic_give_sample_identical_takes` (needs a microphone) and
  `live_a_software_loopback_lands_on_the_grid`; `jack/live_tests.rs`:
  `jack_extra_output_port_appears_and_links` (an extra output port registers and links). The External
  Hardware units added no audit test; their tests are ordinary ones (`hardware_bus_tests.rs`,
  `app_bus_hardware.rs`). They belong to the managing session, as the smoke run does.
