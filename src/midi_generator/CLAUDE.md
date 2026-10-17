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
law and the row operations (nudge, invert, randomize). The editor is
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
