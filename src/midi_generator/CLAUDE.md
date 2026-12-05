# Generators (Schrittmacher and LFO-macher)

A generator is a library clip with a brain, not a new clip kind: a
`MidiClip` for the Schrittmacher, an `AutomationLibraryClip` for the
LFO-macher. See `docs/session-model.md`, "Core data-model patterns" and
"Automation", and the design records, `docs/design-notes.md`, "20261010. MIDI
generators / Schrittmacher" and "20261024. LFO-macher". The Browser's
Generators group lists both templates through `GeneratorTemplate`
(`Midi(GeneratorKind)` | `Lfo`), kept apart from
`GeneratorKind` so no MIDI path can be handed the LFO.

**The LFO-macher** has the same layering: `automation/lfo.rs` is pure (`LfoGenerator`,
`render(lfo, bpm, bar_beats, length)` -> points, shapes Sine, Triangle, Saw up, Saw
down, Square, Random hold, Perlin, Custom; pipeline wave, steps, smooth, fade
envelope, polarity, clamp; simplified in one pass to 0.5 % of the lane, linear in the
cycles, so a dense render is milliseconds and a resize drag re-renders every frame),
`AutomationLibraryClip::points_for` renders a length on first use and hands out a shared
`Arc`, and the audio thread only ever sees ordinary placed points. `automation/blend.rs`
crossfades overlapping clips (a fade can grow an instance into its neighbour). The
editor is `ui/lfo_macher_ui.rs`: thumbnails (Init and six factory sounds) as wide as the
example-run view under a header row ("Automation name", the mode dropdown, undo and redo), then the Shape (the Custom curve only for Custom, its room always kept; a click on Random
hold or Perlin draws a new seed), Rate, Level and Fade panes, all as tall as the
tallest, the row ending at the run view's right edge (Fade takes the rest); undo is Ctrl+Z/Ctrl+Y alone. A positive fade tension swells early. Pulse width, Smooth and Steps are off the panel
(`shape_detail_knobs`, kept) but still in the model; there is no Invert (Phase at 180°
does it). Its edits are `LfoEdit`s applied by `SlimphonicApp::apply_lfo_edits`.

**`src/midi_generator.rs`** and **`midi_generator/schrittmacher.rs`** —
the generator primitive (`Generator`, `GeneratorKind`, `Phase`,
`GeneratorEdit`/`GestureEdge`; `render` is a pure function of the
parameters and the bar length) and its first kind: 8 rows of 16 steps,
time in ticks at 24 per beat, the cycle the lcm of the rows' lengths
capped at 16 bars, Pulse and Gate modes, per-row offset (no mute or solo since
2026-10-25: every row is in the MIDI it makes) and the row operations (a Fill label over 2 / 3 / 4 / 6 on one line, which light every n-th step from the first and clear the rest; nudge, randomize; there is no Invert). "Bake MIDI" (`GeneratorEdit.bake`, `SlimphonicApp::bake_generator`) keeps the rendered notes and loop, drops the generator and its history in one undo step, and the open window turns into the piano roll. The editor is
`ui/generator_ui.rs` (dispatch by kind, `GeneratorPanelCtx`, the
window's measured size, the history-driven undo) over
`ui/schrittmacher_ui.rs` (the panel: the clip's own name on a line of its own ("Clip name", `widgets::name_field`, renamed through `commit_editor_name` as the Clips tab does, one undo step, also when the window closes mid-typing), three bars and eight rows; the
preset shim files presets under the pseudo plugin id `com.slimphonic.
generator.schrittmacher`, `.schrittmacher` files in `assets/presets/
schrittmacher/`) and `ui/widgets/step_row.rs`, the reusable step-sequencer row (velocity per
cell, any length) with `ui/widgets/note_selector.rs`'s two-box note picker
(`widgets::note_selector_edit`, over a note range).
`project.rs`'s `GeneratorData` is the hand-mapped schema (rates, modes
and phase as strings, steps as 16-character strings), validated into
`LoadWarnings`.

## Map

| File | Owns |
|---|---|
| `midi_generator.rs` | The generator primitive: `Generator`, kinds, `Phase`, edits; rendering as a pure function of parameters and bar length. |
| `midi_generator/schrittmacher.rs` | Schrittmacher: 8 rows of up to 16 steps, own rate and length per row; a step's pitch is a real note offset (clamped to `NOTE_RANGE`) and its pan the note's Pan expression; a Gate run breaks where either changes. |
| `midi_generator/groovebox.rs` | The Slim Groovebox's pattern: up to 16 rows (row i = pad i, on the key the kit put it: `groovebox_ui::pad_keys`, 36 + i on a fresh kit), four slots of step settings, every step a sixteenth, the plugin-wide Length (sixteenths, from the meter's list; a meter change from the Top menu moves it to the nearest offered value, in the same undo step as the meter) and row count; `render` gives exactly Length sixteenths of notes, cut at the end, Run rows half a step, a note clipped at its row's next hit, pitch and pan as Tuning and Pan expressions. |
| `midi_generator/steps.rs` | The row operations every step sequencer shares (fill, nudge, randomize: sparse and weighted to the beat, about four hits in sixteen, `RANDOM_HIT_CHANCE`; clear) over a row of any length, carrying a step's pitch and pan; an off step is always neutral. A step holds a level (`NORMAL_LEVEL` 100, `ACCENT_LEVEL` 127) and plays at `played_velocity(level, row velocity)`: the row's velocity scales every step in proportion, capped at 127, in the render, the audition and a baked clip alike. |
| `ui/generator_ui.rs` | The generator clip's editor window: dispatch by kind and what every kind's panel shares. Also in `src/ui/CLAUDE.md`. |
| `ui/schrittmacher_ui.rs` | The Schrittmacher editor panel: the clip's name ("Clip name"), preset bar, global controls, eight rows. Also in `src/ui/CLAUDE.md`. |
| `automation/lfo.rs` | The LFO-macher's model and pure renderer: `LfoGenerator`, `render`, `envelope`, the division table, point budget. |
| `automation/blend.rs` | The overlap crossfade: each placed clip's fade-in and fade-out ramps and its weight. |
| `ui/lfo_macher_ui.rs` | The LFO-macher editor panel: thumbnails, example-run view, Shape/Rate/Level/Fade panes, `LfoEdit`. Also in `src/ui/CLAUDE.md`. |
| `ui/lfo_macher_ui/tests.rs` | Test-only: the LFO panel through real pointer input and undo. |
| `ui/widgets/rate_control.rs` | The synced-or-free rate knob, value in and out; shared with the Delay. |
| `ui/groovebox_ui.rs` | The Slim Groovebox's panel over `Track::groovebox`. Also in `src/ui/CLAUDE.md`. |
| `ui/schrittmacher_ui/tests.rs` | Test-only: the Schrittmacher panel through real pointer input and undo. Also in `src/ui/CLAUDE.md`. |
| `ui/widgets/note_selector.rs` | A MIDI note picker of two boxes, pitch class and octave. Also in `src/ui/CLAUDE.md`. |
| `ui/widgets/step_row.rs` | A step-sequencer row of velocity cells with click, right-click and drag editing, optional pitch and pan lanes (fixed Shift + drag, the cross with its dot), groups of any size, an audition report, and the shared tool menu (`StepTool`). Also in `src/ui/CLAUDE.md`. |


A Groovebox track with no MIDI clips (own lane or a Group above) plays its selected slot through the whole song, to the end of the song's last bar (`app_groovebox_song.rs`); its lane draws that as a faint looped clip.

## Testing

- Generator behaviour is tested from the app side: `app_midi/generator_tests.rs`; the pure pieces (`steps.rs`) in `midi_generator.rs`'s `tests` module.
- The Groovebox plugin has its own tests in its plugin project (`scripts/ritual.sh --plugin <name>`).
- `docs/recipes.md`, `docs/guards.md`.
