# Luthier (`crates/physmod_core`, `plugins/slimphonic_luthier`)

The crate in one paragraph is in `crates/CLAUDE.md`; this is the
instrument's status, from its design record (still open). The panel is
`src/ui/luthier_ui.rs`.

- **20260925. Luthier** — the physically modelled string instrument
  (plan `20260925.Luthier.md`; phases 0-4 merged). Phase 5 + the canvas
  part of 6 built on one branch (plan 29, Bram's five recommendations):
  placed mics (one, or a pair to left and right; Omni / Cardioid with
  proximity; plan 9's zone law on the true signed distance; only the
  difference between the mics delays a channel, no latency; the Init a
  close cardioid pair at the phase-1 loudness), the top-view canvas
  (drag mics, aim handles, rattles, sympathetic strings, the exciter;
  palette, context menu, Delete, snapping, an info line), the string
  ruler, an inspector following the canvas's selection, the panel laid
  out wide (980 x 532 pt, 1167 x 729 with Workshop), and four mic
  setups. Every position is a param (no canvas extension, no layout
  mailbox). A fourth Shape, Grand (a concert grand's ribbed board from
  49 Hz, no air mode, the wing outline on the canvas), carries the lid
  as a body property: `body::radiation_toward` gives the mic stage a
  level and a high shelf toward each point (open side brighter, the
  spine side shaded, closed darker all round), so a pair either side
  of an open Grand differs ~11 dB at 1-4 kHz. Since Bram's play tests
  (2026-10-05..07): a voice budget of 35 % of the period with a
  degradation ladder before stealing (2nd polarisation, then unison) and
  hammered notes strung 1/2/n by key; the hammer's push kept off the board
  (`engine::strike_relief`) and treble heads held light
  (`instrument::hammer_mass_cap`); Brightness voices the hammer felt; open
  boards radiate as acceleration under 500 Hz; `body::level_norm` keeps
  level steady over Size/Thickness; the mic distance law is weak
  (`mics::DISTANCE_EXP`); a split bow (elasto-plastic in the bass,
  table bow in the treble on High) with a Bow attack param; bowed notes
  heard with their velocity (`NoteSpec::heard`); Unison detune; at most 4
  rattles. Six factory presets in `assets/presets/luthier/` (tracked; all
  of `assets/presets/` is), each carrying the plugin's whole state, built
  by `crates/physmod_core/tests/factory_presets.rs` (re-run it, never
  hand-edit the files; `tests/voicing.rs` `diag_survey` measures a preset
  key by key). Open: the violin's low strings a little dark (the
  elasto-plastic bow's bristle corner), MPE (phase 7), a symmetric pair's
  width on the other Shapes (near mono today: each mode is heard at one
  antinode; a multipole radiation model is the proposed next step).
  Since 2026-10-08 (review campaign, `plans/20261007.LuthierReview.md`):
  fixed the radiation shelf (radiativity on the strings' directs), a real
  hammer speed, the damper (soft landing, push kept off the board), the
  note-off/steal bugs (a plain note-off answers one note-on, a note steals
  at most one voice), NOTE_END (one CLAP note-end per note), T60 following
  pitch, locking unisons, the Harp Shape, phantom partials and the tension
  glide; CPU work (body retune and early-outs, a partitioned-FFT residual
  FIR; opt-level 3 and a running guard sum measured and declined) and a
  halved test run (120 s to 61 s). Still open: Old Upright unison nulls,
  the Eco finger, piano levels under the knee, the Init hammer compass
  above MIDI 72, and a user-adjustable glide.
