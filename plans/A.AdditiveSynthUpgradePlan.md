# Additive Synth overhaul

Goal: take the bundled "Additive Synth" CLAP instrument
(`plugins/minimal_daw_synth/synth_clap.c`) from a bare 3-oscillator
mixer to a small, focused synth in the spirit of FL Studio's 3xOsc —
per-oscillator unison, simple FM/AM cross-modulation, a filter with its
own envelope, and one LFO — without turning it into a Vital/Serum-style
wavetable monster. "Best in class" here means *best in its class*: a
clean 3-oscillator synth, not a feature-for-feature clone of a
$/€200 flagship.

This was a review document, and is now the build plan. Start with steps 1–3 and pause there for user review. When OK, do start with steps 4–6.

## Current state (what exists today)

- `synth_clap.c`: 3 oscillators (`NUM_OSC = 3`), each with a Waveform
  (Saw/Sine/Pyramid/Block/Noise, stepped) and a Level param. Naive (non-band-limited) waveform generation — which will create audibly aliases at high notes and Saw waves.
- One amp envelope, already a full AHDSR with tension (curve shape)
  controls on attack/decay/release — this part can be re-used and is more
  sophisticated than 3xOsc's own envelope.
- **Fully mono internally**: `plugin_process` writes the identical
  `amp` value to `out_l[f]` and `out_r[f]` — there is no stereo signal
  path at all yet. This matters a lot below: pan, unison width, and
  detune-for-width all need a real per-sample L/R split that doesn't
  exist today.
- 16-voice polyphony (`MAX_VOICES`), brute-force voice stealing (steals
  voice 0 if all are busy — not oldest/quietest).
- Params round-trip through the project file *by name*
  (`src/main.rs`'s `snapshot_tracks`: `handle.controls.iter().map(|ctl|
  (ctl.name.clone(), ctl.value.get()))`), not by numeric ID. There is no need for backward compatibility (!) so a better, more generic approach can be developed in the update.
- UI: `src/ui/effects_ui.rs`'s `draw_generic_instrument_panel` is
  shared by every bundled/discovered CLAP instrument. It special-cases
  params by exact name match — an "Osc N Waveform"/"Osc N Level" pair
  gets `draw_osc_control`'s icon-picker-plus-knob layout, an ADSR-named
  octet gets `draw_adsr_knob_cluster`, everything else falls through to
  a plain slider. This name-matching approach doesn't scale to ~10
  params per oscillator plus a filter and an LFO (see Phase 6).

## Research: what 3xOsc and comparable synths actually do

(Full findings on request — summarized here per topic, applied inline
in each phase below.)

- **3xOsc**: 3 identical osc strips (waveform, coarse ±12 semitone steps,
  fine ±1 semitone continuous, a Phase-offset knob that doubles as its only
  "stereo" control, a Detune slider for L/R micro-offset, invert-phase,
  and a Mix Level on osc 2/3 only — osc 1 is the implicit 100%
  reference). Cross-mod is a single fixed switch: "AM OSC 3" rings osc
  3 against osc 1+2, no depth knob, no arbitrary routing. No filter, no
  LFO, no envelope in the plugin itself at all — it deliberately pushes
  those to the host.
- **Ableton Operator**: continuous FM via an Amt (depth) + Tune (ratio)
  knob pair per operator, plus a Feedback knob for self-FM on
  oscillators with no modulation input.
- **Consensus "clean and simple" pattern**: one oscillator-strip layout
  learned once and repeated 2–3×, a *small fixed* set of modulation
  destinations rather than a free matrix, and no wavetable
  browser/spectral tools. That's the ceiling of complexity this plan
  aims for.

## Phase 0 — DSP foundation (prerequisite, not user-visible on its own)

Two changes everything else depends on:

1. **Real stereo signal path.** `plugin_process` needs to accumulate
   separate L/R gains per oscillator (and later per unison voice)
   instead of writing one mono `amp` to both channels. Mechanically:
   compute `sample_l`/`sample_r` per oscillator using an equal-power pan
   law (`gain_l = cos(pan_angle)`, `gain_r = sin(pan_angle)`,
   `pan_angle = (pan * 0.5 + 0.5) * PI/2`), sum across oscillators, then
   `× envelope × velocity` same as today.
2. **Band-limited oscillators.** Replace the naive Saw/Block generation
   with PolyBLEP-corrected versions (a small, well-known correction
   term added right at the waveform discontinuity, sized by the current
   phase increment `freq/sample_rate`). Sine is already alias-free and can be left naive initially. This isn't optional for block, saw, and pyramid waves.
   And this must be built before Phase 2 — stacking 4–7 detuned copies of an aliased Saw
   multiplies the aliasing artifacts.

No new params, no UI change yet. 

## Phase 1 — Oscillator core: tune, phase, pan

Per oscillator (×3), add:

| Param | Range | Notes |
|---|---|---|
| Coarse Tune | −24..+24 semitones, stepped | |
| Fine Tune | −100..+100 cents, continuous | |
| Pan | −1..+1 | needs Phase 0's stereo path |

No phase randomization. To avoid unwanted clicks, use a sawtooth and pyramid implementation with a phasing that starts neutral (0) at start (t=0).

Level/Waveform stay exactly as-is (including osc 1 defaulting to 1.0,
osc 2/3 to 0.0 — no reason to disturb that convention). No "on/off"
param: `level == 0` already skips processing, matches the existing
convention and 3xOsc's own (a fader at zero *is* off).

9 new params (3 × 3 oscillators).

## Phase 2 — Per-oscillator unison

| Param (×3 oscillators) | Range | Default |
|---|---|---|
| Unison Voices | 1..5, stepped | 1 (off) |
| Unison Detune | 0..50 cents | 7 |
| Unison Width | 0..100 % | 70 |

Voice `k` of `N` (`N` = Unison Voices) gets:
- detune (cents) = `Detune × (2k/(N−1) − 1)` for `N > 1`, else 0
- pan = `Width × (2k/(N−1) − 1)` for `N > 1`, else the oscillator's own
  Pan
- gain scaled by `1/√N` so stacking voices doesn't just get louder

**Struct impact**: `Voice.phases[NUM_OSC]` becomes
`Voice.phases[NUM_OSC][MAX_UNISON]` (`MAX_UNISON = 7`). Worst-case cost:
16 voices × 3 oscillators × 5 unison = 240 oscillator evaluations per
sample. That should be comfortably fine on a modern desktop CPU for a
"minimal" DAW, but it's the first place to profile if the app-wide CPU
meter (assuming one exists) climbs after this phase — flagging now
rather than promising a number I haven't measured.

9 new params.

## Phase 3 — Simple cross-modulation (FM / AM / RM)

Deliberately *not* a full N×N operator matrix — a fixed, simple serial
chain, closer to 3xOsc's single switch than to Operator's free routing:

- **Osc 1 → Osc 2**: Mod Type (stepped: Off / FM / AM / RM), Mod Amount
  (0..100%)
- **Osc 2 → Osc 3**: Mod Type (Off / FM / AM / RM), Mod Amount (0..100%)

Chaining osc 3 → osc 2 → osc 1 lets osc 3 reach osc 1 indirectly if
both slots are engaged, without ever needing a target-picker dropdown
or risking a modulation cycle. A modulator keeps mixing into the output
at its own Level too if that's nonzero — the UI can visually hint "set Level to 0 to hear this as pure modulation" but the DSP doesn't force it.

- **FM**: implemented as phase modulation (cheap, stable) — the
  modulator's raw bipolar sample × Amount × a fixed max-index constant
  is added directly to the carrier's phase before waveform lookup, not
  true exponential FM. This is what most "simple FM" synth controls
  actually do under the hood.
- **AM**: `carrier ×= (1 + modulator × amount)` — keeps some of the dry
  carrier, smoother.
- **RM**: `carrier ×= modulator × amount` — full bipolar multiply, more
  clangorous/metallic. Cheap to offer both once AM is implemented, and
  it's the one thing 3xOsc's single switch can't do.

4 new params.

## Phase 4 — Filter

One filter, applied after the 3 oscillators (and their cross-mod) are
summed, before the amp envelope multiplies in — so filter and its own
envelope shape the timbre, amp envelope shapes the volume, same
ordering every subtractive synth uses.

| Param | Range |
|---|---|
| Filter Type | stepped: Off / LP / HP / BP |
| Cutoff | 20 Hz..20 kHz, log |
| Resonance | 0..100 % (mapped to Q ≈ 0.5..8) |
| Env Amount | −100..+100 % |
| Keytrack | 0..100 % |

DSP: a state-variable filter (SVF/"TPT" topology) — one cheap,
numerically stable core produces LP/HP/BP simultaneously, so "Filter
Type" just picks which output to route rather than needing 3 separate
filter implementations. Coefficients recomputed once per `process()`
block (not per-sample) initially — the standard cheap approximation;
if block-rate modulation produces audible zipper noise on fast envelope
segments, per-sample coefficient smoothing is a follow-up polish item,
not a blocker for this phase.

5 new params.

## Phase 5 — Filter envelope

A second instance of the *already-shared* `Envelope`/`AdsrValues`/
`env_advance` from `plugins/common/adsr.h` — zero new DSP code, just a
second `Envelope` per voice and a second, identically-shaped 8-param
cluster (Filter Attack/Attack Tension/Hold/Decay/Decay Tension/Sustain/
Release/Release Tension), reusing `draw_adsr_knob_cluster` verbatim on
the UI side. Because the amp envelope's cluster is already this exact
shape, the user gets a familiar control for free the moment they see
it — no new UI pattern to learn.

8 new params.

## Phase 6 — simple LFO

One free-running LFO (shared timebase across voices — no per-note
retrigger option in this phase, to avoid a second "should this reset on
every note-on" decision).

| Param | Range |
|---|---|
| LFO Rate | 0.05..20 Hz, log |
| Pitch Depth | 0..100 % → ± up to 50 cents vibrato |
| Filter Depth | 0..100 % → adds to Phase 4's cutoff modulation |
| Amp Depth | 0..100 % → tremolo |

LFO Shape is always a sine. No routing matrix — matches the "small
fixed destination set" pattern from the research above.

4 new params.

## Phase 7 — UI

The current name-matching approach in `draw_generic_instrument_panel`
stops scaling well past this point (it's fine for 2 params per
oscillator; unworkable for many more params). Proposed change: give the Additive
Synth its own dedicated panel function — `draw_additive_synth_panel`,
likely worth its own file (`src/ui/additive_synth_ui.rs`, matching the
existing split of `widgets.rs`/`timeline.rs` out of what used to be
monolithic files) rather than growing `effects_ui.rs` further — invoked
in place of `draw_generic_instrument_panel` specifically for this
plugin's `plugin_id`, while every other CLAP instrument (including the
Sampler) keeps using the generic panel unchanged.

Layout (flat, no tabs — the 3xOsc lesson: one learned layout, repeated):

0. On the top, horizontal row: reuse the (existing) Amp ADSR cluster
1. Three identical (horizontally aligned)oscillator strips (waveform icons, Level, Pan,  Coarse/Fine, unison settings) stacked on top of each other. Osc 2 and Osc 3 panes are higher to accomodate for a row for their "Mod →" functionalities).
2. To the right of the three stacked Osc strips: a Filter column, as high as the three Osc rows combined. Buttons reuse the existing large knob elements for Cutoff + Resonance + Env Amount + Keytrack knobs. 
3. To the right of the filter: an LFO column: on/off toggle, Rate knob, 3 depth knobs.
4. Below all this, in a separate pane on the bottom: the Filter Envelope's
   8-knob cluster via the existing `draw_adsr_knob_cluster`. 

The GUI will be tight and minimal, but still the wrapper window's default size needs to grow - let's settle on defaults after testing. `egui::ScrollArea` is already wrapping the panel as a safety net regardless of exact sizing.

## Compatibility notes

No need to do any backward compatibility. The plugin's CLAP id (`com.minimaldaw.additive_synth`) and name have become silly given the amount of changes. We will call this synth TriWave, CLAP id will become com.minimaldaw.triwave_synth

## Suggested execution order

Each phase is a separate, independently build-and-listen-tested
checkpoint (this plugin has no C test harness, so verification is
`cargo build` for the Rust side plus manually loading the plugin via
the `run` workflow and listening — same as any other DSP change in this
project so far):

0. DSP foundation (stereo path + band-limiting) —    ask user to test and verify by ear that nothing regressed and aliasing is reduced.
1. Oscillator tune/phase/pan.
2. Unison.
3. Cross-modulation.
4. Filter.
5. Filter envelope.
6. LFO.
7. Dedicated UI panel — pulled forward to right after Phase 1 if the
   generic panel starts feeling cramped before all of 2–6 land; otherwise
   done last, once every param it needs to lay out actually exists.

