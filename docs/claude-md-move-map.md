# Where the old `CLAUDE.md` and `StyleGuideAndTips.md` went

On 2026-10-17 the single 206 KB `CLAUDE.md` (loaded into every session) and
the 73 KB `StyleGuideAndTips.md` were split by area; the text was moved, not
rewritten. A check of every non-blank old line against the new files found
97.9 % verbatim, 0.8 % split between list items (the "smaller modules" run-on
list became one bullet per module) and 1.2 % deliberately reworded: section
headings, the intro paragraphs, and "see X above/below" cross-references now
naming the file X moved to. Nothing was dropped.

## Old `CLAUDE.md`

| Old section | Now in |
|---|---|
| Intro, design goals | `CLAUDE.md` |
| The `plans/` / StyleGuide / review-guide notes | `CLAUDE.md`, "How these docs are laid out"; the `plans/` part also heads `docs/design-notes.md` |
| Tech stack: language, decode, MIDI, realtime scheduling, serialization, web catalogue | `CLAUDE.md` |
| Tech stack: Audio I/O | `src/audio/CLAUDE.md` (one line in `CLAUDE.md`) |
| Tech stack: GUI and fonts | `src/ui/CLAUDE.md`, "Fonts" (one line in `CLAUDE.md`) |
| Tech stack: plugin hosting intro | `CLAUDE.md` |
| Plugin hosting: CLAP bullet | `src/clap_host/CLAUDE.md` |
| Plugin hosting: LADSPA, the format-neutral layer, the format registry | `docs/plugin-hosting.md` |
| Plugin hosting: VST3 bullet | `src/vst3_host/CLAUDE.md` |
| Architecture: audio-engine intro, loop range, master mix/routing/PDC | `src/audio/CLAUDE.md` |
| Architecture: atomics, `Published`, audio/main-thread halves, accepted residual risk, sample-accurate events, `publish_if_changed`, `catch_unwind`, single-writer playhead | `CLAUDE.md` |
| Architecture: plugin restarts | `docs/plugin-hosting.md`, "Restarts" (summary in `CLAUDE.md`) |
| Architecture: "the plugin side must honour that frame offset" | `plugins/CLAUDE.md` (summary in `CLAUDE.md`) |
| Architecture: session model, the `app_*.rs` list | `docs/session-model.md` |
| Core data-model patterns | `docs/session-model.md` (brief version in `CLAUDE.md`) |
| Automation: track-bound, user override, clip-bound | `docs/session-model.md` |
| Automation: plugin-side changes (parameter sync) | `docs/plugin-hosting.md`, "Parameter sync" |
| Project file format | `docs/session-model.md` |
| UI layout (five regions, wrapper window, knobs) | `src/ui/CLAUDE.md` (one line per region in `CLAUDE.md`) |
| Where things live: intro, `crates/` list | `crates/CLAUDE.md` |
| Where things live: `chaos_osc` | `crates/chaos_osc/CLAUDE.md` |
| Where things live: `plugins/` | `plugins/CLAUDE.md` |
| Where things live: `midi_generator` | `src/midi_generator/CLAUDE.md` |
| Where things live: `src/ui/` beyond the regions, Tracks split, shared widgets, `span_edit`, `computer_keyboard` | `src/ui/CLAUDE.md` |
| Where things live: the engine's own files | `src/audio/CLAUDE.md` |
| Where things live: `src/web_catalog/` | `src/web_catalog/CLAUDE.md` |
| Where things live: `effects.rs`/`instrument.rs`, `plugin_*.rs`, `param_mirror`, `transport_fields`, `fd_waker`, `audio_role`, `thread_pool` | `docs/plugin-hosting.md`, "The hosting abstractions and modules" |
| Where things live: `atomic_value`, `audio_backend/`, `lock`, `published`, `live_events`, `plugin_readouts`, `metering`, `rt_priority` | `src/audio/CLAUDE.md` |
| Where things live: `audio_input`, `take_writer`, `take_timing`, `clock_drift`, `take_drift` | `src/audio_input/CLAUDE.md` |
| Where things live: `time_signature`, `loop_range`, `clip_placement`, `edit_history`, `plugin_files`, `track_hierarchy`, `track_selection`, `routing_graph`, `load_safety`, `midi`, `midi_sync`, `settings` | `docs/session-model.md`, "Session modules" |
| Where things live: `name_color`, `theme`, `waveform_overview` | `src/ui/CLAUDE.md` |
| Design notes (every entry but two) | `docs/design-notes.md`, verbatim |
| Design notes: A. Triadic Synth | `plugins/slimphonic_triadic_synth/CLAUDE.md` (pointer left in `docs/design-notes.md`) |
| Design notes: 20260925. Luthier (open) | `crates/physmod_core/CLAUDE.md` (pointers in `docs/design-notes.md` and `plugins/slimphonic_luthier/CLAUDE.md`) |
| Established conventions | `CLAUDE.md`; the before-commit ritual is now `scripts/ritual.sh`, plus a `.clap` rebuild bullet |

## Old `StyleGuideAndTips.md`

The file is now an index; each section kept its number and heading.

| Sections | Now in |
|---|---|
| 1-8, 10, 14, 16, 17, 19-23 (egui, panels, Tracks pane) | `docs/ui-lessons.md` (one line each in `src/ui/CLAUDE.md`, "Lessons") |
| 25 (the DAW look) | `src/ui/CLAUDE.md` |
| 9 (working in this repo) | `CLAUDE.md` |
| 11, host side (FFI headers, logging, param events, main-thread calls, Known Vital behaviours) | `src/clap_host/CLAUDE.md` |
| 11, bundled-plugin side (`clap_plugin_support`, `Mailbox` hand-off, warm-up and `reset`) | `plugins/CLAUDE.md` |
| 12 (COM/vtable ABI) | `src/vst3_host/CLAUDE.md` |
| 13 (diagnosing a hosting segfault) | `docs/plugin-hosting.md` |
| 15 (DSP gain-staging), 18 (rebuilding a loaded plugin) | `plugins/CLAUDE.md` |

`crates/clap_abi/CLAUDE.md` and `crates/vst3_abi/CLAUDE.md` are short
pointers to sections 11 and 12.

## Second trim, 2026-10-17 evening

Agents now carry their own rules (`.claude/agents/implementer.md`,
`.claude/agents/explorer.md`) and the managing session has a skill
(`.claude/skills/subagents-manager/SKILL.md`), so the root `CLAUDE.md` lost
what only one of those readers needed:

| Root section | Now in |
|---|---|
| Architecture: the real-time rules in full (atomics, `Published`, the two plugin halves, residual risk, restarts, sample-accurate events, `catch_unwind`, single-writer playhead, `stop_at`) | `src/audio/CLAUDE.md`, "Real-time rules" (the invariants stay in the root as a short list) |
| Before every commit: the ritual's steps, the smoke-run recipe and its gotchas | `scripts/ritual.sh --help` (the root keeps one bullet, plus the benchmark bullet) |
| Hybrid worktree/master workflow: the stash-aside procedure, worktree cleanup, parallel plugin/app work | `.claude/skills/subagents-manager/SKILL.md` (the root keeps the rules that bind everyone) |
| "9. Working in this repo generally": isolation beside a concurrent agent, `git add -A`, the live `DISPLAY`, piping `cargo run` | folded into the root's "Established conventions" |
