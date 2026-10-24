# MIDI generators

A generator is a `MidiClip` with a brain, not a fourth clip kind: see
`docs/session-model.md`, "Core data-model patterns", and the design
record, `docs/design-notes.md`, "20261010. MIDI generators /
Schrittmacher".

**`src/midi_generator.rs`** and **`midi_generator/schrittmacher.rs`** —
the generator primitive (`Generator`, `GeneratorKind`, `Phase`,
`GeneratorEdit`/`GestureEdge`; `render` is a pure function of the
parameters and the bar length) and its first kind: 8 rows of 16 steps,
time in ticks at 24 per beat, the cycle the lcm of the rows' lengths
capped at 16 bars, Pulse and Gate modes, per-row offset, the solo/mute
law and the row operations (nudge, invert, randomize). "Make MIDI clip" (`GeneratorEdit.bake`, `SlimphonicApp::bake_generator`) keeps the rendered notes and loop, drops the generator and its history in one undo step, and the open window turns into the piano roll. The editor is
`ui/generator_ui.rs` (dispatch by kind, `GeneratorPanelCtx`, the
window's measured size, the history-driven undo) over
`ui/schrittmacher_ui.rs` (the panel: three bars and eight rows; the
preset shim files presets under the pseudo plugin id `com.slimphonic.
generator.schrittmacher`, `.schrittmacher` files in `assets/presets/
schrittmacher/`) and `ui/widgets/step_row.rs`, the reusable step-sequencer row (velocity per
cell, any length) with `ui/widgets/note_selector.rs`'s two-box note picker
(`widgets::note_selector`, over a note range).
`project.rs`'s `GeneratorData` is the hand-mapped schema (rates, modes
and phase as strings, steps as 16-character strings), validated into
`LoadWarnings`.

## Map

| File | Owns |
|---|---|
| `midi_generator.rs` | The generator primitive: `Generator`, kinds, `Phase`, edits; rendering as a pure function of parameters and bar length. |
| `midi_generator/schrittmacher.rs` | Schrittmacher: 8 rows of up to 16 steps, own rate and length per row, solo/mute law, row operations. |
| `ui/generator_ui.rs` | The generator clip's editor window: dispatch by kind and what every kind's panel shares. Also in `src/ui/CLAUDE.md`. |
| `ui/schrittmacher_ui.rs` | The Schrittmacher editor panel: preset bar, global controls, eight rows. Also in `src/ui/CLAUDE.md`. |
| `ui/schrittmacher_ui/tests.rs` | Test-only: the Schrittmacher panel through real pointer input and undo. Also in `src/ui/CLAUDE.md`. |
| `ui/widgets/note_selector.rs` | A MIDI note picker of two boxes, pitch class and octave. Also in `src/ui/CLAUDE.md`. |
| `ui/widgets/step_row.rs` | A step-sequencer row of velocity cells with click, right-click and drag editing. Also in `src/ui/CLAUDE.md`. |

