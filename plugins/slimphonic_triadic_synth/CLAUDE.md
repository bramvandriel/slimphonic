# Slim Triadic Synth

Its oscillators and the one waveform list are `crates/chaos_osc`
(`crates/chaos_osc/CLAUDE.md`); the panel is `src/ui/triadic_synth_ui.rs`;
it has no factory presets (deleted 2026-12-13 ahead of the parameter rework; the preset bar
and a user's own presets work as for every instrument, `docs/design-notes.md`, "20260922.
Preset management"). The design, from its record (plan A and later):

- **A. Additive/Triadic Synth overhaul** — the bundled synth became a
  real 3-oscillator instrument: per-osc unison, FM/AM/RM cross-mod, a
  filter, one LFO. The filter's own envelope was later dropped for a
  per-voice cutoff fade-in/fade-out (a time and a bipolar amount each,
  swept geometrically in Hz). Since 2026-10-17 (Bram) the fade is an
  offset in octaves from the live cutoff (`dsp::CutoffFade`), so a moved
  Cutoff is followed at once and a fade of 0 semitones does nothing at
  any time, bit for bit; a Fade Out of 0 starts no fade on release (an
  unfinished Fade In carries on). Written in C at first; ported to Rust on
  `crates/clap_plugin_support` on 2026-09-26, bit-identical output. Since then its events land on their
  own frame (the block renders up to each one) and `reset` restores the
  start-up state, like every other bundled instrument. Unison reworked
  2026-10-11 after an A/B with Vital: up to 7 voices, random start
  phases per note (seeded, reset by `reset`), a detune that bunches
  toward the centre (`dsp::unison_voice`, Vital's curve, close to the
  JP-8000's), detuned voices on alternating sides spread evenly over the centre +/- Width (every
  oscillator sits in the centre), defaults
  40 cents and Width 100 (Vital's); a modulated stack gives every voice
  its own detuned modulator(s), so FM/AM stay harmonic, and a stacked
  source modulates as its one-voice self. One voice is bit-identical to
  before. Since
  2026-10-16 (Bram, a listening build; no backward compatibility): unison is Osc 3's alone (Osc 1 and
  2's unison params are gone, ids renumbered), every oscillator has a
  Freedom param, and the Waveform values index `chaos_osc::waveform`'s
  one list (T5, Bram's picks and order): Sine, Triangle, Block, Saw (the
  default), Saw-Block on all three, then on Osc 1 and 2 Rössler, Duffing,
  Hénon and Noise last (Lorenz and Logistic followed Chua and the Standard map out in the Wilco feedback round, 2026-10-23: the list
  renumbered, saved songs shift). A chaos generator is one per voice, X left and Y right (levelled
  to the middle, Duffing's turned 45°: `crates/chaos_osc`), centred at
  equal power (`dsp::pan_gains`), feeding cross-mod with its mid; Freedom is its tuned-to-free
  blend, and a basic waveform's Chaos, its analog character (since
  2026-11-02, replacing the skew; `chaos_osc::analog`; 0 bit-identical):
  `Voice::analog` holds one state per oscillator and unison voice, drawn
  at note-on from `analog_character::seed(key, slot, notes_started)`, and
  `Voice::temperature` one shared drift per voice; a basic oscillator is
  stereo inside then, its cross-mod signal the mid; a stacked FM copy
  plays the nominal shape; drift and jitter run on the voice's own clock,
  so any buffer size renders the same (`analog_tests.rs`). FM into a chaos
  target is pitch-neutral (Bram): the exponential bend, which averages
  sharp (+33 cents at Amount 0.2, +200 at 0.5 under a sine), is divided
  by I0(c·ln 2), its exact mean under a full-scale sine, then by what two
  20 ms one-poles measure is left (any other modulator, DC included), so
  the average pitch stays within ±5 cents of the note at any Amount
  (`fm_into_a_chaos_target_keeps_the_note_s_pitch`, measured within 1.5); the I0 takes the sender's
  envelope as the sine's amplitude and the frame's Mod amount (an LFO→Osc "Mod amt" row included,
  also from a knob at 0), per frame, so a slow Attack or a Release is no pitch scoop. A stepped
  Amount (a SQR row's edge) leaves the pitch up to about 10 cents off for some 80 ms, sharp or
  flat with the sender's phase at the step: the one-poles' answer to the ripple growing at once
  (accepted, Bram 2026-12-14).
  The plugin's source is `params.rs` (ids, `PARAM_SPECS`, what a Waveform
  value plays, what a Filter Type value selects), `comb.rs` (the combs),
  `voice.rs` (note-on/off, stealing, the chaos lifecycle),
  `render.rs` (`BlockSettings` once per block, then per voice
  `Voice::render` over `oscillators`, which hands each to
  `chaos_osc_sample` or `basic_osc_sample`) and `lib.rs` (the audio
  state, the CLAP glue). The panel (C3): per
  oscillator a display block as tall as the Unison column, the same
  geometry in all three panes (`osc_block_side`, measured): a flat black
  scope screen, the Waveform as a stepped pill scrollbar under it (11
  entries on Osc 1 and 2, five on Osc 3; hover names the entry under the
  pointer; a double-click resets it to Saw) and Freedom/Chaos as a
  continuous one on its right (0 at the bottom, a double-click resets to
  0); the waveform buttons, the combo and the Freedom knob are gone.
  A chaos generator is drawn live (`triadic_synth_ui/scope.rs`'s
  `ChaosScope`): the panel runs its own `chaos_osc` generator at A3 and
  48 kHz, slowed to 3 cycles a second, every third sample into a
  288-point phosphor ring (about four cycles) drawn as segments that fade
  with age; it advances only while drawn in the focused editor window (by
  wall time, at most 0.15 s a step) and asks for frames at about 30 fps
  only then (Bram: an editor is an immediate viewport, so its repaints
  are the whole app's), 10 fps while the audio engine is busy (the CPU
  light's reading from 70 % until it falls under 50 %, `ui/audio_load.rs`,
  which the light publishes each frame); unfocused it holds its last
  frame. An oscillator that cannot be heard (`osc_used`: Level 0, no LFO row raising it, not
  modulating a used one) is drawn in the weak text colour and held still. The panes'
  shared sizes are measured once per panel (`panel_layout`). A basic waveform
  is one still cycle (clean at Chaos 0; with Chaos, a fixed note's
  `AnalogOsc` settled at 220 Hz, so a Block's sag and moved edge show), Noise a still stretch with its slope
  (the bar reads "Slope" for Noise: white, pink at 50 %, brown at 100 %,
  in the synth as on the screen).
  Measured (release, power-saver): the open, focused panel 0.38-0.40 ms a
  frame with two chaos displays, 0.33 with none (`bench_triadic_panel_frame`).
  The combs (2026-10-17, `plans/20261017.TriadicComb.md`, Bram: a comb
  that cleans up chaos): Filter Type 4-7 are C1 (positive feedback over a
  period: every harmonic), C1 twice, C2 (negative feedback over half a
  period: the odd harmonics) and C2 twice, one stepped param since only
  one filter runs at a time; the panel's C1 and C2 buttons sit after
  Off/LP/HP/BP and each cycles off, once (lit as selected), twice (bright,
  almost white, a dark label; `widgets::control_cycle_pill`, `PillLit`).
  `comb.rs`: per voice and channel a 10 Hz DC block, the input times
  (1 − g), the read through a 4-point Lagrange interpolator and the
  linear-phase damping FIR [a, 1 − 2a, a] (one sample, subtracted), a soft
  clip (transparent to 4, never past 8), lines preallocated at `activate`
  (`CombLines`, 2 MiB at 48 kHz); the delay follows the note times the
  first oscillator heard (its Coarse and Fine) with bend and vibrato,
  never what a chaos generator or FM does, slewed 3 ms; a loop under 3
  samples is a whole (C1) or odd (C2) multiple. Resonance is the decay:
  60 dB in N = 2·350^(R/100) periods, capped at 4 s, g ≤ 0.995, the
  damping's loss at the fundamental made up so T60 is exact (measured
  within 0.4 %, -6 % where the ceiling bites). Filter Mix (new, 0-100 %,
  100) is dry to filtered for every type; LP/HP/BP at 100 are bit for bit
  what they were. The filter's Fade knobs sweep a comb's tuning
  (its base frequency, by the same octave offset as an SVF's cutoff;
  `CutoffFade::next_ratio`; Wilco feedback Q23): its wet share is Filter
  Mix with a fixed 5 ms linear onset from the note start
  (`dsp::COMB_ONSET_SECS`, `Voice::comb_onset`; the first sample is dry).
  After the comb, the LP as in LP mode (Cutoff,
  Keytrack, LFO), Q fixed at 0.707 since Resonance is the comb's. A switch
  to or from a comb fades the old filter out and the new one in (5 ms
  each on an S-curve, the new one settling 2 ms unheard first), once to
  twice crossfades over 10 ms with the second comb joining warm (its line
  a copy of the first's), a cold comb's input fades in over 5 ms, and
  Filter Mix slews through two 5 ms one-poles: no click
  (`comb_changes_do_not_click`, a curvature detector that does see a
  0.01 step). Measured: in tune within 2 cents for harmonics 1-8 from C1
  to C7 below a third of the rate at 44.1/48/96 kHz (worst 1.98), 3 above
  (C7's 8th at 44.1 kHz, the interpolator's phase near Nyquist); C2's even
  harmonics at least 20 dB down below a quarter of the rate from R 50
  (15 dB at C7's 6th, 12.5 kHz); on every chaos generator at Freedom 1 the
  harmonics rise over the rest by 18-36 dB at R 75 once, 37-64 twice; a
  saw passes C1 within 0.5 dB. Cost (power-saver, 16 voices, 256 frames):
  a saw through C1 or C2 about 395 µs against 296 through LP, 448 twice
  (`bench_triadic_synth_voices`).
  LP, HP and BP twice (2026-12-19, Bram: "Click twice = -24dB/oct"): Filter Type 8-10, the
  panel's LP/HP/BP cycle like C1/C2. A second SVF per channel after the first (`Voice::filter2`),
  same type and cutoff (one `tan`, `SvfCoefs::second_stage`), fixed Q 1/√2, BP scaled to unity
  at the centre (`Svf::process_second`): LP/HP 12 -> 24 dB/oct, BP 6 -> 12 per side. Resonance
  and Filter Chaos act on the first stage only. Once <-> twice is no filter switch: the second
  stage's share slews over 10 ms (`Voice::filter_twice`, starting from silence: the first
  stage's state holds what an HP or BP takes out; not run at 0; a voice starts at 1 on a twice type). Measured slopes within 1.5 dB of
  nominal (`twice_doubles_the_slope_of_lp_hp_and_bp`). No makeup of its own: on a saw against
  Off LP/HP/BP twice are -0.8/-1.4/-1.6 dB (once +0.3/+0.9/-1.0), inside the 2 dB; on Duffing
  HP and BP twice lose 2.8 and 6 dB by nature, like a resonant BP. Cost: 16 voices of a saw
  through LP twice 302 µs a block against 253 once (`bench_triadic_synth_voices`).
  The LFO (2026-11-03, plan 20261102 section 7, U3a): one LFO type,
  `lfo::LfoCursor` (phase, cycle count, a salt for its noise values),
  whose shapes are the oscillators' own clean functions (Sine, Triangle,
  Saw, Block as Square, through `chaos_osc::basic::waveform_sample`) and
  the Noise hash read per cycle (`smooth_noise`: value noise). Vibrato
  ("Vibrato Rate/Depth", module "Pitch", depth 0..50 cents each way) and
  the Filter LFO ("Filter LFO Rate/Depth", module "Filter LFO", 100 % is 2
  octaves each way) are two free-running sine `lfo::GlobalLfo`s, each at
  its own rate, shared by every voice; their sleep catch-up is
  `LfoCursor::advance` over the slept frames. The LFO -> Osc (U3b):
  params ("Osc LFO Shape/Rate/Retrig", "Osc n LFO Target/Depth", module
  "LFO -> Osc"; Shape is TRI, SAW, SQR, RND (smooth noise) through
  `LfoShape::OSC_ROW`, the global LFOs playing Sine; each row its own target list,
  `OscTarget::row`: Osc 1 and 2 end in Mod amount, Osc 3 (which sends no
  cross-mod and holds the unison) in Detune and Width);
  `lfo::VoiceLfo` per voice, evaluated every `LFO_GRID` (64) frames from
  note-on with each row's applied value interpolated between grid points.
  One rule for every target (2026-11-14, Bram; `OscTarget::applied`): the
  LFO is read as 0..1 (`lfo::unipolar`) from the wave's bottom
  (2026-11-14, Bram: "start at the setting"; `LfoShape::osc_row_start`,
  where the rows read the cursor: Sine and
  Triangle from their trough, Saw from the foot of its ramp, Square low
  for the first half cycle, the noise shapes as they are), so a Retrig row
  begins at its setting and a Saw is a clean ramp away from it (a negative
  depth plays the falling ramp), and the target
  moves to `clamp(base + d · u · span)`, `base` its own setting
  (`OscLfoSettings::base`, read from the knob `OscTarget::knob` names), so
  a positive depth only raises it and a negative one only lowers it. Level, Mod amount, Chaos,
  Detune and Width span their knob's whole range (`OscTarget::reach`, from
  `PARAM_SPECS`) and act as that knob turned: the row is an offset added
  to the Level (times the waveform's balance gain) or to the Amount
  (the knob with the mod wheel's share, which is the row's `base`: the wheel
  adds up to 25 points to both routes, `render::WHEEL_AMOUNT`), so a row that
  may raise a Level or an Amount at 0 makes that oscillator or route run
  (`OscLfoSettings::may_raise`). Fine is a bend of up to 100 cents from the pitch, as a
  ratio so no `pow2` runs per sample. Chaos on Noise moves its slope, a
  `NoiseSlope` remade per grid step and voice; the unison voices, `render::UnisonSpread`, are
  worked out at both ends of a grid step and interpolated per frame, so no
  `pow2` or pan law runs per sample); Retrig
  restarts the voice's cursor at note-on and on a Mono/Legato retrigger;
  Free reads one shared cursor as base + frames × step from its last
  rate change (`AudioState::osc_lfo_*`), so any buffer size renders the
  same (Retrig is off in a fresh Init, Bram 2026-12-14); the depth is not faded and the LFO runs on through the release. A Chaos
  row remakes the oscillator's `AnalogSettings` (or a generator's
  Freedom) per grid point (`Voice::apply_lfo_chaos`; `ensure_generators`
  reads the same offset); Noise ignores it. With no row heard (every
  depth 0 or target None) no LFO -> Osc code runs and the output is bit
  for bit the build before; `bench_triadic_synth_
  voices`, power-saver: 0.96-1.05x of the build before on every scenario,
  the heaviest patch with every row heard 1829 µs against 1792 without.
  Tests: `lfo.rs`'s and `lfo_tests.rs` (buffer sizes, reset, depth 0, each
  destination heard).
  `motion.rs`: after each block the LFO rows' and the Filter LFO's present knob values of the
  newest sounding voice, for the panel's knobs (`com.slimphonic.param.motion`).
  Jitter (U3c, "Osc LFO Jitter", 0..1, Aparillo's idea): each
  row of each voice reads the LFO apart, a random rate share (up to 10 %)
  and phase (up to half a cycle) per note up to 0.5, the phases moving to
  an even spread over voices (note-on count mod 16) and rows (a third of a
  cycle) toward 1, the rates wobbling slowly (0.3 Hz value noise, up to
  15 %) from 0.75; a jittered row keys its own noise values. At 0 every
  row reads the voice's cursor, and on Free every voice the same value
  (`without_jitter_every_voice_reads_the_same_free_value`). The note's
  draws come from its seed salted with `LFO_SEED_SALT`; a Mono/Legato
  retrigger keeps them (`VoiceLfo::restart`).
  Sync (U3d, params 75 "Osc LFO Sync" and 76 "Osc LFO Division", the
  table `params::LFO_DIVISIONS`, 4/1 to 1/32T, default 1/4): while the song
  plays the LFO follows the song clock (`lfo::SyncClock` over
  `clap_plugin_support::HostTransport::beat_at`, read per grid point at
  the sub-block's place in the host block, `AudioState::block_offset`, so
  tempo ramps and loop wraps are followed); Free reads the song position
  (wrapped at the loop's end) over the division, Retrig runs at the
  synced rate from note-on. With the song
  stopped the Free cursor runs at the division's rate at the host's
  tempo (120 BPM whenever the host sends none). Under a ramp the host's per-block positions differ
  in the last bits with the buffer size, so the synced tests hold within
  -100 dB (`lfo_tests.rs`); unsynced stays bit for bit.
  Filter Chaos (U5, `filter_chaos.rs`, plan section 8, Bram:
  no ladder, no circuit models): per-note cutoff slop and a slow drift
  (LP/HP/BP and a comb's low-pass, from the note's seed salted with
  `FILTER_SEED_SALT`, drawn at every note-on), a soft clip x/√(1 + (d·x)²)
  on the SVF's band-pass state (`Svf::process_clipped`), lopsided from
  0.6, and a damping k = 1/q − r·(R/100)⁴·(1/8 + 0.05) that crosses zero
  at the top of Resonance, so a fed filter self-oscillates at its cutoff,
  bounded by the clip; unfed it stays silent (Bram). The numbers are one
  `FILTER_CALIBRATION` table; the makeup stays `svf_makeup(filter_q(R))`.
  The clip sits inside the filter's feedback loop and is not band-limited,
  the comb's exception again (a smooth curve, no oversampling). At 0 none
  of it runs, bit for bit as before; `filter_chaos_tests.rs`. The panel's
  filter row gained a fifth knob, "chaos".
  The panel (U4, reworked to Bram's layout 2026-11-03 and 2026-11-04,
  `src/ui/triadic_synth_ui/lfo_pane.rs`): the middle pane right of the
  Osc rows, as wide as the Filter column (T6, 2026-12-14): a Pitch block (one
  cycle pill reading Legato (off look, Poly), Legato (lit) and Mono (bright), values 0, 2, 1, with the unlabelled Glide knob
  right-aligned on its row, then the "bend in" row of the pitch time and semitone knobs,
  "vibrato" (rate and depth) and "bend out"), then LFO→Osc: the shape row TRI SAW SQR RND (RND smooth noise), four
  equal pills filling the width; one line with the Sync pill (lit: a note length, off: Hz),
  the Retrig pill, then "rate" (the label centred between Retrig and the knob; Hz or the division
  through `widgets::rate_control`, no value line, `DIVISION_LABELS` mirroring the plugin) with its
  knob flush right ("Osc LFO Jitter" is on the Generic tab only); a plain "Targets"
  label: Osc 1-3, each its name, a target
  dropdown (its label lit in the accent while the row does something,
  `DropdownOpts::lit`) and a signed depth knob at the right (right raises
  the target from its setting, left lowers it), the dropdown
  as far from both; a level line across the gap from each heard row's
  pane edge to the middle of its Osc row, none at depth 0. The three
  columns (Osc rows, middle pane, Output) are one `COLUMN_GAP` (18) apart;
  the panel is 853 x 374 pt (the Osc rows decide the height; the drive row and the two separators fit inside it). The right
  column is Filter (a "drive" knob row under the heading, a separator, then the filter's own
  rows, the last three "cutoff fade-in", "cutoff LFO", "cutoff fade-out", as the Pitch block
  has its bends and vibrato), a separator, then an "Out" heading over the Gain knob ("Output Gain"). The
  headings use the arrow glyph without spaces (`icons::LEADS_TO`:
  "Mod→Osc 2"), the plugin's module names too ("LFO→Osc"); param names keep "->",
  since presets store them by name. Each Osc row reads in working
  order: a large level knob, the display block, step over fine, a separator, its own envelope
  as a 2x2 (atk dec over sus rel, no Hold; the tensions are on the Generic tab only; both are
  `knob_grid`, mid knobs), a separator, Mod or Unison.
  Per-frame work is done per frame, not per voice-frame: the vibrato and
  filter-LFO ratios fill a buffer each, both SVF channels
  share one coefficient set, and a landed cutoff fade is evaluated once a
  block; bit-identical to before. `bench_triadic_synth_voices` prices 16
  voices from C3 and C6 (and note-on bursts) against a baseline: the
  heaviest basic patch (Osc 3 unison 7 fed by stacked FM, all skewed)
  is about 36 % of a 256-frame block in power-saver (33 % balanced). Voices (review
  T4, Bram: a Voices param, no per-voice cost budget): a "Voices" param
  (1-16, default 8 since the 2026-10-17 speed pass; no knob on the panel, only the Generic tab) caps
  how many sound; a note past it steals the quietest released voice,
  else the oldest held one, and the stolen voice fades out over 3 ms
  (`STEAL_FADE_SECS`) in its own slot (32 slots for 16 voices) while
  the new note starts on its frame, so a steal never clicks; lowering
  Voices fades the excess out the same way. A key struck again while
  its note is held fades that note (one held voice per key; note-off is
  by key), a released one rings on. `clap.voice-info` reports Voices out
  of 16 and calls `changed` from `on_main_thread` when it moves.
  Glide and Voice Mode (2026-10-17, `plans/20261017.TriadicGlide.md`,
  Bram: two controls, as nearly every synth has them, rather than a glide
  that forces one voice): Glide (0-2 s, the ADSR-time taper, off below
  1 ms) is a constant time, linear in semitones, per voice, landing on the
  note exactly at the glide time (`Voice::start_glide`/`step_glide`); the
  oscillators, Osc 3's unison, the chaos generators' time, the comb's
  delay and the filter's keytrack all follow the gliding pitch (frame by
  frame, only while a glide runs: off a glide the pitch is the note and
  every scenario renders as before, bit for bit). Voice Mode (a stepped
  param, the panel's Poly / Legato / Mono cycle pill in the Pitch block, on one row
  with Glide): Poly allocates
  and steals as before, and with Glide a new voice slides from the last
  note played while anything still sounds (after silence a note starts
  on pitch); Mono is one voice that glides on every note, also after a
  release from where it was, and retriggers the envelope from its level
  (`envelope::Envelope::retrigger`), the fades from their start and the
  velocity over 3 ms, with no steal; Legato is one voice that glides only
  when notes overlap, the envelopes running on, and starts a detached
  note fresh (on pitch, the envelope retriggered from its level). Both
  keep a preallocated 128-key note stack (last-note priority): letting go
  of the sounding key glides back to the newest key still held without
  retriggering, the last key up releases. A Voice Mode change releases
  every sounding voice and forgets the held keys. The panel's Osc rows
  grow when the Output pane's content (now with the pills row) needs
  more than three of them give it, so the two columns end level
  (`output_shortfall`, measured once with the layout).
  `glide_tests.rs` holds the proofs. There are no factory presets now.
  Speed pass (2026-10-17, Bram's list): a section that does nothing runs
  no code, bit for bit as before (0 differing samples
  in all 38 scenarios, three of which switch Levels, Amounts, LFO depths
  and Filter Type on and off under held notes). A basic oscillator nobody
  hears or reads (`BlockSettings::basic_runs`: Level 0 and the next one
  not reading its signal) only moves its phases on, its stack copies'
  too (`Voice::skip_basic_osc`, `ModChain::skip_stacked`), so it comes
  back where it would have been; Noise with a slope keeps filter state
  and always runs (`Shape::keeps_state`). A route at Amount 0 runs no
  modulation code (`mod_active`: FM adds 0, AM scales by exactly 1); RM
  at 0 silences its target, which then runs nothing. Unison 1 takes a
  single-voice path. A global LFO at depth 0 (or no voice sounding):
  only its phase moves, no sine. A voice not on a comb
  keeps the comb onset's clock running. Filter Off already
  ran nothing, and a chaos generator only runs while heard or modulating
  (it keeps running under a route at Amount 0: its state would otherwise
  jump when the mod wheel brings the route in). `bench_triadic_synth_
  voices` (balanced, 16 voices pinned, µs per 256-frame block, against
  the build before, interleaved): default saw 104 against 172, a "sections
  off" patch (Osc 2 and a 7-voice Osc 3 at Level 0, FM routes at 0, LFO at
  depth 0, filter Off) 146 against 1005, saw + LFO + LP 202 against 278,
  the combs 1.2x, Lorenz (since removed) 1+2 509 against 536, the heaviest patch (Osc 3
  unison 7 fed FM 1>2>3, all skewed: everything heard) 1778 against 1768,
  unchanged. Tried and dropped, measured no faster (or slower): an inline
  exact `ceil` in the flows' and Duffing's substep count (libm's is a call
  on baseline x86-64; Lorenz went 1.05x to 0.96x), caching `f0/fs` in the
  generators, caching the skew's per-split divisions. Not built, with
  numbers: two voices' generators in lockstep as f64x2 (running two
  generators interleaved gains 1-3 %, so the code is throughput-bound,
  not latency-bound; the Lorenz integrator core is 10 of its 48 ns a
  sample and 5.8 ns a lane as f64x2, so at most about 8 % of a chaos
  voice, while lanes need masks for differing substep counts, the
  Freedom blend's `ln`/`exp`, Duffing's `sin_cos` and escapes, and the
  synth renders a voice at a time); voices on `clap.thread-pool`
  (`thread_pool.rs`'s `bench_thread_pool_coordination`: 17-19 µs a job
  for the unpark calls alone, 37 worst; a parked worker's real wake is
  46-75 µs median, 350 µs p99, `bench_worker_wake_latency`; paid per rendered sub-block, so
  it only pays above about 3 µs a voice, and the heaviest patch would go
  from about 1780 to 450-940 µs, worst cases twice the median; but the
  audio thread then waits on other threads finishing their tasks, and
  each voice would need its own output buffer summed in voice order to
  stay bit for bit: not done; `plans/20261017.MultiCore.md` concludes voice
  threading is not worth it and a host-side parallel track graph is the better route).
  Loudness balance (2026-10-17, Bram: the waveforms and the filters
  differed a lot in loudness; `balance.rs`, measured with `loudness_diag.rs`'s
  helpers, K-weighted per BS.1770 with both channels summed). Measured first: the chaos
  generators (Osc 1, Level 1, held C3) sit within 1.2 dB of each other,
  -10.7 LUFS under the old fixed -6 dB trim; the basic five ranged from
  1.5 dB under (triangle) to 3.6 over (block), noise 2.7 over. Each basic
  waveform now has a gain to the generators' mean (sine -0.2 dB, triangle
  +1.5, block -3.6, saw +1.1, saw-block -1.2, noise -2.7), on what is heard
  only (a waveform modulating the next oscillator keeps its full scale):
  all within 0.1 dB of each other, the generators -12.9..-15.2 around
  them (`the_basic_waveforms_are_as_loud_as_the_chaos_generators`, ±1.5).
  The filters: a resonant BP gained up to +5..+10 dB on a broadband chaos
  map while C2 at R 75 lost 15-20 there, so Bram's impression held. Each
  type now has a makeup gain, slewed per voice like Filter Mix (two 5 ms
  one-poles, so a type switch or a Resonance move doesn't step): LP and
  HP keep a unity passband and make up only the resonance peak,
  (Q·√2)^(-1/8) (+0.4 dB at R 0, -1.9 at 50, -2.4 at 90); BP, whose power
  on a broadband source goes as Q, takes 2/√Q (+9 dB at R 0, -0.3 at 50,
  -2.6 at 90; peak gain 2√Q); a comb 0.13 (1.2 times that for twice) of
  its broadband loss 10·log10((1 + g)/(1 − g)) (C1 +1.4 dB at R 50, +2.2
  at 75; C2 +1.7, +2.6), the largest share under which a harmonic source,
  which a comb passes whole, stays within 2 dB of Off. Mean of C3 and C4,
  against Off: on a saw every LP/BP at 1 kHz (R 0/50/90), HP at 500 Hz
  R 50 and every comb setting within 2 dB (`every_filter_type_on_a_saw_
  is_near_off`), on Duffing at Freedom 0.5 the same but the resonant BP
  (`..._on_a_chaos_generator_...`), a resonant BP within 2 dB of C2 on a
  saw (`a_resonant_bp_is_about_as_loud_as_c2`). What no fixed gain fixes,
  by nature: an HP or BP at 1 kHz takes most of a C3 note away (HP R 0
  -9 dB on a saw), the smooth flow (Rössler) has nothing at
  1 kHz to pass, and a comb removes the noise that is most of a chaos
  map's or noise's loudness (C2 R 75 on Hénon at Freedom 0.5 -13 dB,
  resonant BP there +3): that is the cleaning, and making it up would put
  a harmonic source 10 dB or more over Off. Output Gain (-24 to
  +12 dB, default -9; no panel control, the Generic tab and automation
  reach it) replaced the fixed -6 dB trim, slewed the same way: the
  default patch's C3-E3-G3-C4 chord at full velocity peaks at -0.45 dBFS
  since its Sustain is 100 % (`the_default_patch_s_chord_does_not_clip`); a three-oscillator patch at Levels
  0.6/0.45/0.35 -13.2 LUFS, peaks -2.4; three saws at full Level still go
  over 0 dBFS (+6.8), which Output Gain or the Levels are there for. Every scenario
  now differs from a build before this (the trim and the waveform gains).
  One envelope per oscillator (2026-12-13, Bram: "remove the central one and give each triadic
  its own adsr curve (no hold)", tension kept, "before Modulation so it can shape that too";
  plan `20261213.TriadicEnvelopes.md`): ids 6-26 are "Osc n Attack/Attack Tension/Decay/Decay
  Tension/Sustain/Release/Release Tension" (`osc_env(o, ENV_*)`, module "Osc n"); the Amp
  envelope is gone, and every id after it moved up 13 (the parameter numbers quoted above are
  from before). `Voice::env` is three `Envelope`s, advanced per frame with the block's
  `CurveExponents` (`advance_with`); `ModChain::env` is each one's level this frame and scales
  both what the oscillator sends as cross-modulation (`osc_raw`, a stacked Osc 3's modulator
  copies too) and what is heard of it (its Level), before the filter; the voice after the filter
  keeps velocity only. So a sender at envelope 0 leaves an FM target unmodulated, an AM target at
  full level and silences an RM target, and at Sustain 0.7 a held FM or AM patch is
  0.7 as deep (no make-up). The defaults are as if there were no envelope (Bram, 2026-12-19):
  Attack 0, Decay 5 ms, Sustain 100 %, Release 5 ms; the tensions default curved (Attack -30 %,
  Decay and Release -50 %: fast first, then slow; curved, 5 ms starts about as steeply as a 2 ms
  straight line, so a note-off doesn't click). `Voice::released` (set by a note-off, cleared by a note-on or
  retrigger) is the only test of "the key is up"; no code outside `Voice` reads an envelope's
  stage. `Voice::alive` is the slot in use: a voice finishes on the frame its last contributing
  envelope goes idle after a note-off (at once when none contributes), which starts the 3 ms
  steal fade (`steal_left`, never restarted or lengthened); the fade's end idles the envelopes
  and frees the slot, so a ring (a resonant filter or comb) longer than the longest Release is
  shortened to it. A held note never finishes, an envelope at Sustain 0 staying in Sustain;
  stealing takes the loudest contributing envelope
  times the velocity. An oscillator contributes when it is heard or modulates one that contributes
  (`BlockSettings::contributes`, copied to `Voice::contributes` by the render); one that does not
  gets its three tensions as 0 for the block, so its envelope keeps its times but runs no `powf`
  (accepted, Bram 2026-12-14: a note-off during its Attack or Decay takes the straight-line level,
  heard only if its Level is raised during that release). Mono retriggers all three, Legato none.
  `envelope_tests.rs` has the proofs.
  The LFO→Osc lost its depth fades (Phase In, Phase Out) and two shapes (Sine, sample-and-hold)
  on 2026-12-14 (Bram: "simplify the main lfo … remove fade-in and fade-out"; Square and jitter
  kept): Shape is TRI, SAW, SQR, RND, and every id after Retrig moved down 2.
  Pitch fade (2026-12-14, Bram: "tones can quickly drop at start to mimic the tick of an 808
  kick"): module "Pitch", ids 79-82 appended: "Pitch Start Time" (default 30 ms), "Pitch Start
  Semitones" (-48..48, 0), "Pitch End Time" (200 ms), "Pitch End Semitones" (0). A note starts
  Start Semitones off its pitch and lands on it linearly in octaves over the time; from the
  note-off it moves End Semitones away over its time. `Voice::pitch_fade` is a second
  `dsp::CutoffFade` (its raw octave offset only), started, retriggered and released at the
  filter fade's three sites, so Mono restarts the Start fade on every note, Legato on a detached
  note only, and Glide and the fade multiply. Its ratio multiplies the per-frame `vibrato_ratio`
  in `Voice::render`, so all three oscillators, a unison stack's modulator copies, an unheard
  oscillator's phase, the chaos generators' tuned part and the comb's tuning follow (the comb's
  3 ms slew trails a fast fade slightly); the filter's keytrack reads `self.pitch` and does not.
  At 0 semitones the ratio is exactly 1.0 and `x * 1.0 == x` in f64, so the output is bit for
  bit the build before at any time; a landed fade is read once a block (`landed_ratio`).
  Proofs: `glide_tests.rs`.
  Drive (2026-12-14, "Drive", 0..100 %, module "Filter"; Bram: per voice before the
  filter, one knob, no compressor; plan `20261214.TriadicDriveGlue.md`): a soft clip per voice and
  channel straight after `oscillators()` and before the dry copy, so Filter Mix, a comb's input
  and Filter Off all take the driven signal; the cross-mod signal never enters it, and velocity
  (applied after the filter) does not change it, the Levels and envelopes do. With `a` the knob,
  `g` = 24 dB x `a` (`DRIVE_MAX_DB`) and `H` = `DRIVE_HEADROOM`:
  `wet = (H/g) g^0.5 clip(x g/H)`, half of the pre-gain given back as level (`DRIVE_MAKEUP`,
  Bram 2026-12-14: "Half given back"; at full drive a quiet patch is about 12 dB louder and one
  full-Level saw about 6 dB quieter, loud and quiet squeezed towards each other),
  `out = x + b (wet - x)`, `clip` = `SoftClipCubic` under `waveshaping::Adaa` (one per channel in
  `Voice`), `b` the Slim Piano's smoothstep over the knob's first 5 % (`DRIVE_BLEND_AMOUNT`) so
  leaving 0 is no step on a hot patch. `H` is 2.4: three centred saws at full Level and Output Gain
  0 dB peak at 2.395 per channel (measured with the loudness helpers, one C3 note), so an ordinary
  patch starts below the clip. Steady peak (after the attack) against Drive 0 at 5 / 30 / 60 / 100 %:
  one full-Level saw +0.15, +1.72, -1.16, -5.96 dB; three saws -4.10, -7.10, -10.70, -15.50 dB; a
  Level 0.03 sine at 1 kHz +0.58, +3.58, +7.18, +11.94 dB. Accepted: past the blend the whole voice
  goes through first-order ADAA, a two-tap average (-2 dB at 10 kHz, half a sample late); no DC
  blocker for a lopsided wave. The knob is smoothed once per frame (20 ms, `tick_arriving`, exactly
  0 at rest) into `drive_buf`, beside the global LFOs' ratios, so no `powf` runs per voice-sample (nor per
  frame while the knob rests: one law for the block); at 0 nothing is filled and each voice resets
  its ADAA, so the output is bit for bit the build before. `start_voice` resets the histories and,
  with nothing sounding, snaps the smoother to the knob (a note on frame 0 is as one on frame 1);
  a Mono or Legato retrigger keeps the histories. Proofs:
  `drive_tests.rs`.
  Pitch ceiling (2026-12-19): every oscillator's phase step is capped at `render::MAX_PHASE_STEP`
  (0.45 of the sample rate, just under Nyquist; the chaos generators' note at `0.45 * sr`) where
  it is last formed, since Step, Fine, the bends, the LFO and glide only add up and the top key
  reached 50 kHz; below it nothing changes, bit for bit.
