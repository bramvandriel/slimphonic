# Design notes (`plans/`, local only)

Feature-level design docs live in `plans/`: the first ones lettered
`A.`–`Z.` in the order they were written, everything after that prefixed
with its date (`20260918.`). Finished ones move to `plans/done/`. `plans/`
is gitignored on purpose: working notes, local to whoever is working on
the project. Because a fresh clone has none of them, this file summarizes
what each plan decided and which of it shipped. It is tracked and never
loaded automatically; the root `CLAUDE.md` points here.

The plans are gitignored, so this is the record of what they decided.
Letters are chronological. **Done** (`plans/done/`):

- **A. Additive/Triadic Synth overhaul** — the current design, kept
  current: `plugins/slimphonic_triadic_synth/CLAUDE.md`.
- **B. Tweaks 2026-09-09** — Solo buttons, grid options, piano-roll
  copy/paste, generic envelope widgets, the Tracks-pane scrollbar.
- **F. Parametric EQ** — 7 bands on `crates/biquad`, coefficient
  smoothing, sample-accurate param events, 2x oversampling near
  Nyquist, and a spectrum analyzer. Its Linear Phase FFT mode, an
  Input Gain and the ±24 dB range were dropped on 2026-09-18 (Standard
  IIR + auto 2x only, ±16 dB): at 512-2048 taps the FIR resolved low
  bands worse than the biquads, for latency and pre-ringing. Since
  2026-09-27 each filter type has its own Q range on a log knob
  (`biquad::eq_q_range`: pass 0.5-6 resonant, shelves 0.4-2, bells 0.1-18),
  slopes are true Butterworth cascades (-3 dB at the handle), the drawn
  curve comes from the exact sections the audio uses
  (`eq_band_response_db`), and the heatmap always shows Post. Since
  2026-10-02 the analyzer draws 1/24-octave band power (tones read their
  true level, pink noise reads flat, tilt 1.5 dB/oct) with its long and
  short FFTs cross-faded over 300-800 Hz: a hard switch at 250 Hz drew a
  seam there (`parametric_eq_ui/analyzer_tests.rs`). Since 2026-10-12
  the plugin offers its total response (bands plus Output Gain) as a
  static `clap.mini-curve-display/3` gain-response curve
  (`plugins/slimphonic_parametric_eq/src/mini_curve.rs`), computed with
  the panel's own `biquad::eq_curve_db` on the host's axes, so its
  effect slot shows the EQ's shape; a band moving in `process`, a
  `params.flush` or a state load asks for `on_main_thread` once, which
  tells the host `changed` while it looks. A bypassed or muted slot is
  not processed, but every block hands its plugin the pending param
  changes (CLAP `params.flush`, VST3 a zero-sample `process`;
  `Effect::deliver_pending_params`), so its state and curve follow.
  Since 2026-11-23 the parameters are regrouped (six per band with a
  Channel, then Output, Mid and Side Gain; state v3): lanes and
  controller links saved on the EQ now point elsewhere, accepted.
  Mid/side engine (same day): a band's Channel (Stereo, Mid, Side) picks what it filters and Mid Gain and
  Side Gain scale the lanes after the bands; a Channel change fades the band out and in over 5 ms each, per path.
  Since 2026-11-23 the graph splits into Mid and Side halves (heading pills, a full graph each,
  per-lane curve, spectra and tokens) whenever a Channel or Mid/Side Gain base leaves Stereo/0
  (`parametric_eq_ui/split_tests.rs`; `SpectrumTap::copy_latest_mid_side` feeds the Side lane).
  The per-band Channel knob left the panel on 2026-12-13 for four layout pills (the param stays: Generic tab, automation).
  2026-12-22 (Bram: the Demo Song's crackle at the start): the latency is sticky. A Low-pass automated across fs/4 restarted the plugin twice per Play and tripped the host's restart limiter; now once an activation has run at 2x it reports 31 frames until the next `activate` and the 1x path is delayed by the same 31 (aligned paths, no comb in the crossfade), so at most one restart per activation. `EQ_REFERENCE_HASH` moved for it (the render sweeps through 2x and back; verified by an independent reader). A fresh EQ that never needs 2x still reports 0.
- **G. Better Sampler** — `crates/resampling` (voices, cubic/sinc
  interpolation, AHDSR with the same tension curve as the Triadic
  Synth's) and
  `crates/sample_asset` (non-destructive edits, loop points, crossfade),
  the Rust Sampler plugin, and the shared waveform editor widgets.
- **I. Recorder + wave editor** — **the Recorder was removed on 2026-11-05** (a
  Recording track fed by a rope from another track does its job; recording Master was
  left out on purpose: a loop risk and a UI break). Restore from `423d7395`:
  `git checkout 423d7395 -- plugins/slimphonic_recorder src/ui/recorder_ui.rs
  testdata/clap_contract/recorder.txt`, then redo by hand the hooks listed in the
  removal commit message. It was the Recorder effect (transparent
  pass-through, crash-safe WAV writer thread, punch in/out, retroactive
  "Capture"), hitpoint slicing, a spectrogram. Comping and elastic
  time/pitch were explicitly scoped out.
- **K. Reverb** — an 8-line Householder FDN with in-loop damping,
  modulation and shimmer, fed by per-side Hadamard diffusers whose own
  tap is the early sound (R1/R1b: no fixed reflection taps); chosen over a
  2-line plate for echo density. R2: damping is a Decay ratio per band applied by line
  length (every line rings alike), modulation depth follows line length, the tank stops
  shrinking at a 15 ms shortest line (Size then scales only the diffuser's reach), 12 kHz
  input cut; chosen over one shelf gain for all lines.
- **M. VST3 review** — `crates/vst3_abi` + `vst3_host.rs` (single
  process, same-or-split controller, one stereo bus, notes and pitch
  bend; no GUI or state persistence then; both shipped since, see
  "20260920. VST3 GUI" below).
- **N. Drum Kit** — 16 pads, choke groups, a Glue/Transients/Warmth
  bus, SFZ/IDF
  import. Since 2026-10-30 (Bram: the Drum Kit gets every behaviour SFZ
  compatibility needs, the panel unchanged for now) a pad held an SFZ key's
  regions as layers of the kit's own playing, since replaced by the shared engine
  ("Drum Kit and Groovebox on the shared engine" below, which holds where they
  differ): velocity and
  controller ranges (live MIDI CCs, `set_ccN` defaults), round robin per
  region (sfizz's counting, not Sforzando's shared counter), random layers,
  release triggers, exclusive groups across pads (`off_mode` fast as a 6 ms
  fade, normal through the layer's release, time over `off_time`; silent
  `*silence` layers), gain, pan, width, tune, offset (+random), end, the
  velocity curve, the amplitude envelope with its `ampeg_delay` (played in
  Run mode; Gate and Envelope keep the pad's), the region start delay
  (`delay`, `delay_random`, `delay_ccN`), polyphony per sample. The
  start delay lives in two shared places, so every instrument has it:
  `envelope::AdsrParams::delay_secs` (a Delay stage before the Attack) and
  `resampling::VoicePool::delay_newest` (the whole voice waits); no
  widget shows either yet. Since the same day (Bram) the envelope's Decay
  and Release can fall exponentially (`envelope::Fall::Exponential`: the
  same dB every moment, to -78 dB at the stage time, sfizz's curve; a Decay
  reaches a sustain above that sooner, `decay_stage_secs`; at least 10 ms,
  `MIN_EXP_STAGE_SECS`, so a zero Release doesn't click); the Attack stays
  linear. Exponential is the default of the Drum Kit and Groovebox pads' own
  envelopes and every SFZ layer; the Sampler's Envelope Curve parameter
  (Lin or Exp, on the Generic tab, its panel has no pills for it) defaults
  to Lin since 2026-11-15 (Bram); Run and Gate keep their linear ramps, the
  Triadic Synth stays linear. The Sampler's Delay knob (Hold's knob over 0..1 s) is the start
  delay, not the envelope delay. The Sampler's state is version 5 (version 4
  loads, the two new params at their defaults). Voice limits (Bram, same day): a layer's
  `note_polyphony` caps the hits of its pad and `polyphony` the hits of
  its layer (of its `group` on the pad, when it has one); past the cap the
  oldest hits fade out over 6 ms, all the layers one hit started together
  and never the hit that is starting (`pad.rs`'s `limit_hits`, on voice
  ids that name the hit and layer). Envelope shapes (`ampeg_attack_shape`,
  `_decay_shape`, `_release_shape`): ARIA's and sfizz's `x^(1 + s)` (mirrored
  for a negative `s`) is the envelope crate's own power curve with
  `k = 1 + |s|`, so a shaped region plays every stage linearly with the shape
  as its tension (`tension_for_shape`), the unset ones at ARIA's defaults
  (attack 0, decay and release -10.36, SFZ 1's fall); `envelope_curve`
  takes tensions to ±1.5 for it (shapes to about ±21; the widgets stay at ±1).
  Filters and EQ (Bram, same day): a region's two filters (`fil_*`, `fil2_*`:
  1-, 2-, 4- and 6-pole low and high pass, band pass and reject, peak, shelves;
  the cutoff moved by key tracking and the controllers' starting values,
  velocity tracking per hit, resonance as the peak's dB = the cookbook Q) and
  three EQ bands (`eqN_*`, with `vel2gain`/`vel2freq`) become up to nine
  biquad sections of `crates/biquad` (`first_order` added for the 1-pole
  types) in a voice's own `resampling::VoiceFilter`, built at the hit's note-on
  only for a layer that has one (`Layer::filtered`). What a kit doesn't use
  costs nothing: no filter is `None` per voice, width 1, pan 0, no delay, no
  limit and no `off_by` each skip their step, and a pad no hit has woken is one
  flag a segment (`PadVoice::sounding`). The corpus's unplayed opcodes fell from
  3.3 million region uses to 26,000 (`off_shape`, live keyswitch ranges,
  `on_loccN` triggers, `rt_decay`, crossfades). Controller modulations are
  evaluated once, at the starting values (cutoffs and EQ included). A kit keeps its own keys: every key
  is a pad (up to 128, `CLAP_DRUMKIT_MAX_PADS`), named for the piano roll;
  the panel shows the first 16. Not played: filters, EQ, LFOs, pitch
  envelopes, keyswitch changes, the off fade's shape, crossfades
  (`xfin`/`xfout`), `rt_decay`, CC-triggered regions; the import lists
  what a kit uses of those. A corpus report over the sfzinstruments drum kits
  (`tools/sfz_corpus/fetch.py`) parsed 1,808 files.
  State version 8 (version 7 still loads). Before that: one sample per pad, no velocity layers. Since 2026-10-25 a note's
  Tuning and Pan expressions retune and place the hit its note-on started
  (`resampling::VoicePool::express_newest`; older hits still ringing on
  the pad keep theirs), for the Groovebox's per-step pitch and pan; the bench shows
  the kit bit-identical without expressions and its cost within noise. Since 2026-11-23 a layer's own pan and width are baked into its pool's sample at build (SFZ's order: pan, then width; a placed mono sample becomes stereo, pools keyed by file, end, pan and width), so a note's Pan (`position`) combines with them and no longer erases the layer's pan; the "first layer's width wins" quirk is gone. A panned mono layer is held as a stereo copy (twice its size), and layers of one file with different placements each get their own pool and so their own voice capacity (a fast roll across velocity layers with different pans can overlap more tails than before); the file is decoded once however many placements bake from it. Since 2026-10-01 the
  Warmth is `crates/warmth` (level-matched; the old `saturation::warm`
  got up to +13 dB louder on pink noise). Since 2026-10-11 every pad has
  its own AHDSR (`crates/envelope`, eight params per pad). Since
  2026-10-17 (Bram: samples always played to the end, even at Release 0)
  one automatable, stepped Mode per pad (`PadMode`, three pills in Pad
  Settings) replaces the "Note-off stops sample" and "Envelope" switches:
  the cause was that two switches had to be on together, the Envelope
  switch alone shaped a one-shot that ignored note-off, so its Release
  knob did nothing. Run (default) plays to the end, bit for bit as before;
  Gate stops on note-off through a fixed envelope (A 0, D 0, S 100 %,
  R 3 ms, no click); Envelope shows the knobs, whose defaults are Gate's,
  and releases over its Release (0 is the envelope's 1 ms shortest
  stage, never a hard cut). Choke groups still cut at once. State version
  7; versions 2-6 load with their switches mapped (note-off stops: Gate,
  with the Envelope switch too: Envelope, else Run). Pressing a pad with
  the mouse is note-on, releasing it note-off. A sample dropped on a pad
  selects it; renaming a pad keeps every pad in place (the field is drawn
  in a child `Ui` inside the tile). Param events land on their own
  frame. The panel: pads 10 % larger (61.6 px), the panes as tall as
  the grid; Pad Settings has volume/pan/tune as one row of labelled
  knobs, then the Mode pills and, in Envelope, the envelope through the
  shared `draw_adsr_knob_cluster`; the top button reads "Browse for sample N";
  pad numbers in the panes' label grey; the window is measured from a
  layout pass (`drumkit_ui::measure_panel_size`). Also since 2026-10-11
  the bus runs Glue, then Transients (`transient_core::DrumPunch`, one
  automatable param, stored 0-100 with 50 neutral and drawn as a centred knob reading -100 % .. +100 %;
  since 2026-10-17 the knob's whole travel is a fifth of `DrumPunch`'s,
  0.4..0.6 (`punch_amount`: what -20..+20 % was; neutral still exactly
  0.5); landing on its own frame), then Warmth
  (Warmth used to run before Glue). Transients always runs, so the kit
  reports its 72-sample lookahead through `clap.latency`; at 50 % it is
  the old output through the LR4 all-pass at 150 Hz, delayed (no level
  change; a kick's first 10 ms read 0.5 dB lower, its peak 0.75 dB, as
  the low band's phase turns). The voice tests check the pads with the
  bus left out (a test-only `voices_only`), and the default-envelope test
  also the whole output, bit for bit, against the old voice through a
  neutral `DrumPunch`. Cost: about 5.5 µs per 256-frame block.
- **Mastering plan 2.3b, Export Check (2026-11-24)** — the Export dialog's Check button (the export
  job with no formats, stems or files, its scratch in the system temp folder) and the measurement
  report after a check and after every export with a master; a click on the true peak, the loudest
  3 s or the first over moves the playhead there (`app_export.rs`'s `jump_to_export_frame`). The
  report is the mix before Normalise, plus the written file's line when a gain applied.
- **O. Dynamics** — `crates/dynamics_core` shared by Gate (with a
  hysteresis/hold state machine), Compressor (since 20261018 nine params:
  a Knee knob centred on the Threshold, program-dependent release, calculated makeup, an Output knob, a fixed
  lookahead and a bias-corrected start; see "20261017. Simple
  Compressor") and Limiter
  (true peak, lookahead, input Gain with an optional Match; Mastering plan 2.1a, 2026-11-23:
  Dither is gone (Bram), parameters regrouped in signal order with ids renumbered and
  `STATE_VERSION` 2, nothing kept for old states or lanes; the restart for a Lookahead change
  waits until the wish has rested 250 ms, so a drag costs one restart and its final value
  always latches; the gain-reduction readout is the block's deepest reduction; 2.1b: the chart's
  accent line is that reduction on a 0 to -18 dB axis, the LUFS line is gone and only its number stays);
  shared transfer-curve graph and gain-reduction meter widgets; `com.slimphonic.dynamics.meter`.
  Gate review (Bram, 2026-10-31: hard to get it to remove a noise floor):
  its Attack and Release were swapped (the shared follower's "attack"
  moves the gain down, which for a gate is closing), and its raw peak
  detector read silence at every zero crossing. Now Attack opens, Release
  closes, the detector is `DetectorMode::PeakDecay` (10 ms fall), the
  hysteresis is fixed at `GATE_HYSTERESIS_DB` (4 dB) and the lookahead at
  5 ms (both knobs gone, state version 2; Ratio and Knee stay, the curve
  makes them plain), Hold defaults to 20 ms, and the plugin reports its
  detector level. The panel reads Shape (Thres, Range, Ratio, Knee),
  Envelope (Attack, Hold, Release), Sidechain; no meter; the
  Compressor's slow level overlay (`WaveformOverlay::LEVELS`); the graph
  draws the Range floor, a faint close line and a dot at the gain the
  gate applies (`LevelDot::AppliedGain`); 10 % wider than its panes.
- **R. Saturation** — `crates/waveshaping` (five ADAA-antialiased
  curves, bitcrusher, 2x/4x oversampling). Custom is the last Character:
  a free-drawn curve (2-16 points with a tension per segment, stored as
  params like the Wummsgeber shape, `waveshaping::sanitize_custom_curve`)
  edited with `automation_ui::edit_curve_points`, baked into the ADAA
  lookup tables when it changes.
- **S. main.rs refactor** — the `SlimphonicApp` impl split by domain into
  the `app_*.rs` files listed above; a pure file move.
- **V. Mid-stream changes** — a plugin's latency change now re-runs
  compensation, and note scheduling remembers the tempo it was
  scheduled at.
- **D. Automation** — the design behind `parameters.rs`/`automation.rs`:
  one `ParameterId` for every automatable value, summed-then-clipped
  targets, the user's input wins over automation (now for the rest of
  the pass, not just the drag), and two never-merged
  binding mechanisms (track-bound vs clip-bound).
- **P. Sidechain** — real sidechain routing for CLAP effects (a tap, not
  a route; a deletion warning). Since 2026-10-02 the source is a
  "Sidechain:" dropdown in the effect editor's bar (no Routing tab),
  listing only the tracks routed into that track at any gain (the Mixer's
  "Sidechain to this track" is a gain-0 route); a source whose cable is
  removed stays selected, marked "(not routed)". A VST3 effect's aux
  input takes it too since 2026-10-13 (`bus_layout.rs`). A Master-chain
  effect gets the dropdown too, listing the tracks routed to Master; the
  Mixer's Master connector has the same right-click "Route/Sidechain to
  Master" menu as a track's.
- **Q. Wummsgeber** — rests while the song is stopped (unducked, no stopped clock; Bram 2026-12-13). Single band, Sync and Audio trigger. The shape is
  a free-drawn level curve (2-16 points), stored as plain params ("Shape
  Points" plus a Time/Level/Tension triple per slot) and edited on the
  cycle view with the automation clip editor's own gesture function
  (`automation_ui::edit_curve_points`, both ends time-pinned and sharing
  one level: `sanitize_shape` and the `linked_end_values` rule, so the
  wrap never clicks); it replaced the Attack/Hold/Release/Curve knobs.
  Ten curated shapes (`wummsgeber_core::PRESETS`, the first the default)
  sit on a thumbnail strip above it, and one Mix knob (0 to -40 dB,
  stored as a positive amount) sets how deep level 0 ducks. In Audio
  mode a played-out cycle holds unity until the next hit. The cycle view
  draws the sidechain behind the output, darker, whenever one is
  connected, in either mode (`SpectrumTap::with_sidechain`; Audio mode
  only until 2026-10-17), else the input. Deferred: multiband. Since 2026-10-17 the level curve,
  one cycle with Mix applied, is also its effect slot's mini curve
  (`plugins/slimphonic_wummsgeber/src/mini_curve.rs`): a static
  `clap.mini-curve-display/3` time series (the draft has no kind for a
  level over one repeating cycle; a time series' window is here one
  cycle), x one cycle across, y the linear gain on the host's range
  (Slimphonic suggests 0..1), so a deeper Mix reads as a deeper dip;
  `changed` on a Mix or shape edit in `process`, a flush or a state load.
  No playhead: the draft has no marker, and a dynamic curve would mean a
  30 Hz re-render for one line. The bookkeeping it shares with the EQ's
  curve is `clap_plugin_support::MiniCurveHost`. Also since 2026-10-17
  (Bram) the cycle view draws the main window's grid under the curve and
  a Grid pane holds its own Snap pill: in Sync mode the Tracks pane's
  division and the song's beat unit over the Rate's cycle, whose own edges
  are the bar lines (a cycle starts on a multiple of its length, not on
  the song's bars, so a 1/1 cycle in 6/8 shows eight eighths, not a bar
  line at three quarters); in Audio mode, where a cycle starts on a hit,
  sixteenths of the cycle with its quarters as beats. With Snap on a
  point's time snaps to that grid through `span_edit::SnapGrid` (with a
  `scale`: the shape's time is a fraction of the cycle) and its level to
  the automation editor's value grid, the same `edit_curve_points` rule;
  Alt places it freely. Snap is GUI state (the context's memory, per
  slot, off by default), not a param: nothing plays differently.
- **T./U. Threading review** — the checklist and the audit; every
  finding fixed except the process-wide VST3 library dedupe (harmless).
- **Y. Mixer Volume/Pan as plugin parameters** — the addressing change
  shipped (`ParameterOwner::TrackStrip`).
- **Z. Architecture review 2026-09-17** — best-practice research plus a
  code review; everything in its work order shipped in v0.5.0, the
  TriadicSynth rebuild followed on 2026-09-19 once `clap.h` was
  vendored, and CI (`.github/workflows/ci.yml`: the before-commit
  ritual minus the smoke run, for the app, every `crates/*` and every
  `plugins/*` on its own) the same day.
- **20260918. Rename to Slimphonic** — done in three commits (strings
  and docs; crate/directory names; `com.slimphonic.*` ids and the
  settings dir), tagged v0.6.0. Bundled plugin display names are
  "Slim X"; the host trims that prefix for track/slot labels.
- **W./X. Plugin parameter sync** — shipped in v0.7.0 as the budgeted
  main-thread poll plus dirty-flag priority path described under
  "Automation" above (X's Strategy 3 folded into W; Strategy 1 — acting
  on the event payload itself on the audio thread — and 2 rejected).
  VST3 polling followed with the VST3 GUI, its priority path with V7.
- **20260919. Recording track (audio input)** — a track can bind one
  external input (`audio_input.rs`'s `AudioInputBackend`/`InputCapture`
  traits, a libpulse backend — introspection + `Simple` record streams,
  no bindgen): same lane, same placed-clip behavior as a Samples track,
  plus live monitoring mixed into `mix_callback` and, armed, a take
  written by `take_writer.rs` and placed as an ordinary sample clip on
  Stop, at the song position its first frame was heard at (frame-
  stamped since 2026-10-02, see the JACK entry). Default name "Record"; its header
  keeps its Input gain / Input pan knobs (drawn while an input is bound, with the VU disc; hiding them was tried and reverted the same day, Bram 2026-11-28: the track's Input gain after the source Gain is useful and carries the input VU). A Bus has them in the model whatever its Kind (drawn only for Kind Input, always automation targets, values never reset: the simpler rule, Bram 2026-11-28); only a Samples track has none and loads them neutral, with a load warning;
  "Record now" (Go wild) always starts the transport at once, with no count-in, and records until Stop (or the end of its 13th pass over the loop range), its dialog staying open; a take that started outside the loop range never loops the song. Desktop/application audio (a step 6 the plan documents but
  doesn't build) is still open; the live waveform and loss reporting
  shipped since (see the JACK entry under Open).
- **20260919.RecordingTrackSplit** — `TrackKind::Recording` split out
  from `TrackKind::Sample` into its own kind, instead of a Sample track
  that grows recording controls once an input happens to be bound. The
  earlier shape read as one confusing track type to users (a single
  "+ Sample / Recording track" menu item; every Sample track defaulted
  to the name "Record" whether or not it was ever going to record).
  `TrackKind::supports_sample_clips()` is the one predicate every
  sample-clip-related call site (lane hit-testing, drag/drop,
  project-load/undo instrument-kind restore, ...) is
  written against instead of comparing to `TrackKind::Sample` directly
  — that's what makes Recording a structural superset of Samples rather
  than a second place to remember to update. A plain Samples track has
  no input gain knob and no recording UI at all; `app_inputs.rs`'s
  connect/arm/take machinery, and `ui/tracks.rs`'s name-button input
  dialog, are gated on `TrackKind::Recording` specifically.
- **20260919.WaveformLodAndInlineAutomation** — two independent pieces.
  Part A: the Tracks-pane sample-clip waveform became a fixed-density,
  per-channel overview (`waveform_overview.rs`'s `WaveformOverview`, 256
  buckets/sec, coarsened instead of exceeding a 1M-bucket cap) computed
  off the GUI thread by a small worker shaped like `sample_preview.rs`'s
  `PreviewDecoder`, and drawn per pixel column (`ui/tracks.rs`'s
  `columns_for`-based `draw_waveform_columns`/`draw_clip_waveform`:
  min/max-merged when zoomed out, each bucket repeated across its own
  span when zoomed in — no interpolation either way) instead of the old
  fixed 200-point mono overview that combed apart past ~200px. Stereo
  draws as a shared centre line, left rectified up and right rectified
  down; mono stays a symmetric envelope. The three synchronous decodes it
  replaced (drop, project open, a finished take) are gone: a take's
  overview is instead folded live by `take_writer.rs` as it writes,
  block by block, which also gives a growing take a real live waveform
  in place of the old level bar. Part B: a placed automation clip's lane
  box is now editable in place — an interior point's tiny 3px hit zones
  (`LANE_POINT_HIT_RADIUS`/`LANE_LINE_HIT_DISTANCE`, deliberately far
  tighter than the editor's own) win a press ahead of the existing edge/
  body gestures, drag to move (never the first or last point — that stays
  the existing edge-drag's job), double-click near the curve to add one,
  right-click one to delete it; every other double-click still opens the
  full editor, the deliberate escape hatch for anything the tight zones
  make awkward. The three mutations (`insert_point`/`move_point`/
  `delete_point`) and their shared hit tests (`interior_point_near`,
  `curve_distance`, both closure-mapped like `segment_screen_points`)
  live in `ui/automation_ui.rs`, `pub(crate)` so `ui/tracks.rs`'s lane
  code and the editor's own `handle_point_and_curve_interaction` call the
  same functions rather than each having its own copy; the lane's own
  coordinate mapping (`ui/tracks.rs`'s `AutomationLaneMap`) and gesture
  priority (`classify_automation_press`, evaluated before the generic,
  kind-agnostic `classify_press`) stay lane-local. A lane edit is applied
  through the deferred-action pattern every other lane mutation in this
  file already uses (`StyleGuideAndTips.md` section 16) and pushes both
  the app undo stack and the edited clip's own editor history, so an open
  editor on the same clip undoes it in order; because the lane redraws
  every placement from the library each frame, editing a point from one
  placement is visibly live on every other placement of the same clip
  with no extra code. Part C (2026-09-20): a segment's tension is now
  bendable from the lane too, dragging the curve itself (priority 3,
  between the edge and the plain body drag), sharing `automation_ui::
  bend_segment` with the editor so both reach the same fixed bug: the
  bend direction now follows the mouse on screen — dragging up always
  bows the curve up and down always bows it down — whichever way the
  segment itself rises or falls, instead of the old fixed tension sign
  that only read right for a rising segment. The clip's own first and
  last point are also draggable from the lane now (value only — time
  stays the edge drag's job, since a last-point time-drag would
  otherwise resize the library clip itself). Part D (2026-09-20): the
  piano roll's own clip-bound automation lane (Pitch Bend/Mod Wheel/CC,
  the "Vel" pane's other modes) now reuses Parts B/C's rendering and
  point/segment editing verbatim instead of its old, separate opaque-box-
  plus-16-sample-preview drawing and whole-instance-drag-only
  interaction. `ui/tracks.rs`'s `AutomationLaneMap`, `automation_instance_
  rect`/`_at`, `classify_automation_double_click`, and `AutomationPointEdit`
  are now `pub(crate)`, and its former inline box/curve drawing is its own
  `draw_automation_instances` function, called from both `draw_lane` and
  `piano_roll.rs`'s `draw_panel`; every variant of `AutomationPointEdit`
  only ever names a library `clip_id`, never a track, so the exact same
  `SlimphonicApp` apply methods (`app_automation.rs`) handle an edit from
  either lane. `AutomationLaneMap` is driven purely by whatever `egui::
  Rect` it's given (never a fixed row height), confirmed
  by `ui/tracks.rs`'s `automation_lane_tests` round-tripping it at a
  much taller rect, not just assumed — which is what let the piano roll
  give its own lane real room: `AUTOMATION_LANE_HEIGHT` (200px) replaces
  `VELOCITY_LANE_HEIGHT` (64px, still used for Velocity itself) whenever
  `active_automation_target` is set, borrowed from the note grid's own
  share of the window. Only edge-resize (still not built, as before) and
  the whole-instance move stay lane-specific — a single clip-bound lane
  has no cross-track/Ctrl-duplicate concept, so that drag stays its own
  plain move-within-the-lane rather than reusing the Tracks-pane's.
- **20260920. Browser-pane filter/search fixes** — two, both reported
  live. One shared `browser_filter: String` field became `ui::
  BrowserFilters` (one string per `LeftTab` — Samples/Instruments/
  Effects/Clips), so switching tabs mid-search no longer carries an
  unrelated query over. Separately, the Samples tab's search only ever
  covered libraries the user had left manually expanded: each library's
  whole section is drawn inside an `egui::CollapsingHeader::show(..)`,
  whose body closure simply never runs while collapsed — sub-folder
  search already correctly bypassed *their* own expand state (`draw_
  sample_library_body`'s own `search_active` branch never reads/writes
  `expanded: HashSet<PathBuf>`, so it was always genuinely a non-issue
  one level down), but a collapsed library was skipped outright, one
  level up. Fixed the same way: while a query is active, `draw_file_
  browser` skips the `CollapsingHeader` entirely for every library
  (a plain heading instead) rather than forcing it open — never reading
  *or writing* its persisted open/closed memory, so it's exactly as the
  user left it once the query clears, with nothing to secretly save and
  restore.
- **20260920. Piano roll interaction fixes** — three, all reported live.
  A click on empty grid space with an active selection briefly only
  cleared it; since 2026-09-24 one click both clears it and places a
  note (requested live: the two-step version felt slow).
  Resizing the piano roll's own pop-out window no longer restretches the
  timeline (fewer/more beats fitting per pixel on every resize) — `ui::
  preserve_zoom_across_resize` rescales `visible_bars` to hold a
  constant beats-per-pixel zoom instead, called from `draw_panel` right
  before `TimelineView::new`; the Tracks pane's own equivalent field
  (`SlimphonicApp::tracks_visible_bars`) has the identical latent issue
  but wasn't wired up, since only the piano roll (an independently
  resized OS window) was actually reported. The velocity lane's scroll
  wheel (previously not handled at all) now nudges by one step per notch
  the same way a knob does (`ui/widgets/knob.rs`'s own `raw_scroll_delta`-
  while-hovered convention), but which note(s) it reaches depends on
  selection state (`velocity_scroll_targets`, a pure function per this
  file's own `notes_selected_last` precedent for testability): hovering
  a *selected* note's bar moves the whole selection together; hovering
  an unselected one while a selection is active is a no-op; with no
  selection, only the hovered note(s) move.
- **20260920. Drum Kit Browser-pane sample loading, generalized** — a
  "Browse for sample…" button (`ui/file_browser.rs`'s `draw_sample_
  picker`, reused by the existing per-pad "Load Sample…" dialog too,
  both on the same configured library roots/format filter instead of
  each walking the filesystem on their own), plus real drag-and-drop
  from a Browser-pane sample row onto a Drum Kit pad, generalized to
  *any* open instrument editor's own window (CLAP or VST3, bundled or
  third-party). A plugin editor is its own OS viewport, so a drop
  crosses a real window boundary; the app's own `SlimphonicApp::
  dragging` (`DragPayload::Wav`) can't just be read from a target
  viewport's own `ctx.input()` — confirmed live, after three earlier
  wrong theories (WindowLevel spam, a hover-triggered `AlwaysOnTop`
  stealing the initial click, and a real-but-insufficient editor-
  window-repositioned-every-frame bug) failed to explain a drag that
  wouldn't even *start*, that the actual blocker was two independent
  things: (1) `eframe`'s own repaint scheduling — with a second OS
  viewport open and competing for the winit event loop's wake cadence,
  the root window wasn't repainting on every mouse-motion event during
  a held-button gesture, so `egui`'s drag-threshold detection (which
  needs several separate frames of accumulated motion) never saw the
  movement and the gesture always resolved as a plain click; fixed with
  an unconditional `if ctx.input(|i| i.pointer.any_down()) { ctx.
  request_repaint(); }` in `main.rs::update()`. (2) Once dragging did
  start, a target viewport's own pointer state turned out to be
  fundamentally unusable for resolving the drop anyway: X11's implicit
  pointer grab keeps every subsequent motion/release event routed to
  the *originating* window (the Browser pane's) for the whole gesture,
  so a Drum Kit window that never saw the original press stayed frozen
  at whatever `hover_pos()`/`primary_down()` held before the drag began
  — an earlier `!primary_down()`-based "resolved" check read that
  permanent freeze as an instant, spurious drop. Fixed with `effects_
  ui::AppDrag`: the ROOT window computes the drag's global screen
  position and release state itself (`root_global_cursor_pos`/`root_
  drag_released`, the only side that actually receives the events) and
  hands both down, translated into each open editor's own local
  coordinates, every frame — a target window never trusts its own
  pointer state for this. (`main.rs::update()` also had to stop
  clearing `self.dragging` *before* `draw_instrument_windows` ran on
  the release frame — a plain ordering bug that silently ate the very
  last step, the actual drop, even after both bugs above were fixed.)

  Generalized beyond Drum Kit on request: `AppDrag` (`effects_ui.rs`)
  is computed once per open instrument editor, not gated to one plugin
  id, and `WindowLevel::AlwaysOnTop`-while-dragging (keyed per viewport,
  not one shared id) already applied to every editor. Every editor
  *other* than Drum Kit resolves a landed drop (app-internal or a real
  OS file drop alike) through `SlimphonicApp::load_wav_as_sampler` —
  the same function a same-window drop onto the track's own Tracks-pane
  lane already goes through (`clap.state` if the loaded plugin accepts
  it, a fresh Sampler if the track is empty, a friendly message
  otherwise) — so this needed no per-plugin-format code at all; it's
  the same call regardless of CLAP or VST3, bundled or third-party.
  Deliberately still out of scope, and not achievable without it: true
  drop delivery *into* a hosted third-party plugin's own native GUI
  content (e.g. dropping a sample directly onto Vital's own on-screen
  drop zone) — that would need this app acting as a genuine X11 XDND
  drag *source*, which doesn't exist anywhere in this dependency stack
  on Linux (`winit::WindowBuilder::with_drag_and_drop` is a Windows-only
  no-op here, confirmed by grepping `winit`'s own source). A hosted
  plugin's editor still gets the same window-level treatment and ghost
  visual, but a drop on it is only ever resolved by this host via `load_
  wav_as_sampler`, same as any other editor — never handed to the
  plugin's own GUI directly.

  Two more fixes, both reported live once the core mechanism worked:
  the drag ghost used to render in a Drum Kit (or any) editor from the
  moment a Browser-pane drag started, well before the cursor had
  actually reached that window (`AppDrag::local_pos` is known, and
  non-`None`, from the first frame — it only needs both windows' outer
  rects, not real proximity) — now gated on the translated position
  actually falling inside that viewport's own `screen_rect()`. And a
  pad's own "drop here" highlight only ever lit up for the app's own
  precisely-tracked drag, never a real OS file drag: X11's XDND gives
  no position at all, at any point in the gesture (confirmed against
  winit's own X11 event processor: `XdndPosition` fires on every real
  move but carries no coordinates, and `XdndDrop` carries none either;
  `egui::HoveredFile`/`DroppedFile` have no position field to receive
  one if it existed), so per-pad precision was never actually possible
  for an OS drag, only accidentally sometimes-right by reading a stale
  position. `DragState::precise` distinguishes the two: the app's own
  drag targets whichever pad the pointer is geometrically over, as
  before; an OS drag now honestly targets whichever pad is already
  selected (the same one "Browse for sample…" already loads onto)
  rather than pretending at per-pixel accuracy it can't have.

  Two more real bugs, found via live diagnostics after the above still
  landed on the wrong pad (or no pad at all) despite `precise` reading
  `true` throughout the hover:
  - `root_global_cursor_pos` (ROOT's own `hover_pos()`, translated to
    screen space) reliably went `None` on the *exact* release frame,
    even though it tracked correctly across every frame leading up to
    it: the X11 implicit grab that lets ROOT track a drag across the
    window boundary ends the instant the button is released, and the
    window manager can immediately report the cursor as having left
    ROOT's own window right then. Fixed by caching the last known-good
    position every frame it's available and falling back to it exactly
    when released but the fresh value has just gone missing.
  - Even once resolved, a drop consistently landed one pad-row too high
    whenever released in roughly the top half of a pad (never the
    bottom half) — a vertical offset just under one pad's height.
    Root cause: the position translation used `ViewportInfo::
    outer_rect` for both windows, which egui's own doc comment defines
    as "the content rectangle *plus decoration chrome*" (the window
    manager's title bar) — while `hover_pos()` and every widget rect
    (a pad's own included) are measured relative to the *content* area
    alone (`inner_rect`). Fixed by switching both sides of the
    translation to `inner_rect`; the unrelated, pre-existing use of
    `outer_rect` for centering a *newly opened* editor window was left
    alone, since positioning a window via `with_position` legitimately
    wants its own outer/window-manager position.
- **20260924. Untrusted input hardening** — grew out of two adversarial
  reviews (a CPU-hot-path pass, and a follow-up chapter on untrusted
  input this app had never specifically looked at), reframed from a
  security/exploitation lens — doesn't fit a local, single-user,
  non-networked app — to reliability: no process isolation exists, so
  a panic anywhere while loading foreign content used to kill the
  whole process, and several load paths silently returned an empty or
  degenerate result on a real failure with no the Status line at all.
  `load_safety.rs`'s two primitives (see "Established conventions"
  below) now back every foreign-content entry point: `midi_file.rs`'s
  event parser replaced raw slice indexing with a bounds-checked
  private `Cursor`, so a truncated `.mid` file stops cleanly and
  reports why instead of panicking; `crates/sfz`/`crates/idf`'s
  `parse_file` return `Result` instead of silently yielding an empty
  kit on an unreadable file, and the Drum Kit importer reports
  category-level warnings ("one or more regions had no sample
  assigned", ...) rather than per-entry tracking, by explicit request;
  `crates/sample_asset` gained one canonical `safe_frame_count` (the
  original "channels == 0 panics" claim behind this step was disproven
  while implementing it — every call site already clamped); and
  `open_project` threads one shared `LoadWarnings` through the whole
  load — previously each bad MIDI clip overwrote the previous one's
  the Status line, and a successful load's own "Project ready."
  overwrote all of it again one layer up — validating every by-id and
  by-position cross-reference (MIDI/sample/automation instances,
  automation targets, route targets, sidechain sources) instead of
  silently constructing a dangling one. `plans/done/20260924.
  UntrustedInputHardening.md` has the full design and findings.
- **2026-PluginLayout (+ 20260921.PluginLayoutReview)** — the
  plugin-panel accent restyle: accent-lined panes with measured titles
  (`widgets::titled_pane`), accent passed explicitly rather than through
  repurposed `Visuals` fields, and the "measure, don't guess" layout
  technique now in `StyleGuideAndTips.md` section 2.
- **20260924. Audio real-time hardening** — real-time priority that
  actually works (rtkit, PipeWire's data loop), every plugin split into
  an audio half and a main-thread half so no GUI action but a
  structural swap can make the audio thread miss a lock, `rt_handoff`
  (`Mailbox`, `SpscRing`), dropout counters, smoke mode, a warm-up block
  after activate, and headless Vital tests; see "Audio engine" above.
  Still open, on the user's side only: the manual Vital session (Phase
  6 B+C), live acceptance on a balanced/performance power profile, and
  the parked idle-xrun experiment.
- **20260925. Feedback Roel** — a tester's list, all shipped 2026-09-27:
  smaller edge grab zones, Ctrl+Shift+S / Alt+S snap toggle, Del/
  Backspace for clips and notes, colour overrides (8x8 swatches; clips
  from the Browser, every track kind from its name button; right-click
  on a placed clip still removes it), Sampler AHDSR on and root C4,
  immediate preset loading, the docked native plugin GUI, Recording
  track disarm/feedback warning/mic label, piano-roll playable keys and
  silent group drags, Space plays the song, automation that moves the
  knob (`taper.rs`), the hidden-scrollbar effect pane, Saturation and
  Parametric EQ reworks, undo that keeps unchanged instruments, and
  MIDI clip loopStart/loopEnd (`midi_clip::content_segments`, shared by
  playback and drawing).
- **L. CLAP extensions review** — built from it: latency/PDC, tail
  (queried, but nothing consumes it and no bundled plugin implements it),
  note-ports (a `RESCAN_ALL` restarts the plugin), audio-ports and
  audio-ports-config host side (2026-10-12: every rescan flag; `NAMES`
  live, the rest through a real `request_restart`, `clap_host/
  restart.rs`; a port list change can add or drop the sidechain input
  and the slot follows), preset-load, undo, context-menu, thread-pool,
  thread-check, posix-fd-support (2026-10-12, with one run loop for both
  formats and the fd waker; Firefly Synth 2's editor needed it), the host
  side of state (`mark_dirty`, 2026-10-12: a change in a plugin's own
  window that no param shows is unsaved work), log
  (errors/warnings to the status bar,
  `plugin_log.rs`, lock-free from the audio thread), track-info (plus
  VST3's `IInfoListener`: name and colour), voice-info (a "voices" line
  heading an Instrument track's name-button right-click menu; the
  Sampler and the Triadic Synth report it) and param-indication (automation state
  and colour, no `set_mapping`); `clap_host/live_host_ext_tests.rs` checks
  them against Surge XT and Vital. Deliberately not built: `render` (no
  offline export yet), multi-I/O `audio-ports-config` (one stereo in/out
  per slot is an architecture assumption), `remote-controls` and
  param-indication `set_mapping` (no hardware controller support),
  surround/ambisonic (stereo by design), and the drafts transport-control
  and triggers (nothing needs them). mini-curve-display/3 shipped on
  2026-10-12 (`plans/20261012.ClapHostRound2.md` R6, R7): the curve
  strip in the effect slot, the Slim Parametric EQ its first plugin.
  Since 2026-10-09 (`plans/20261009.ClapCompleteness.md`): per-port
  audio buffers, a test probe plugin (`plugins/slimphonic_test_probe`),
  the full transport fields and the record flag, the note port index,
  gesture begin/end by edge detection, `IS_LIVE`, parameter metadata
  (flags, module, value text) in the generic panel and the target list,
  `clap_host_params`, descriptor metadata and category grouping in the
  Browser, `set_scale` (X11 sizes stay physical pixels; the wrapper
  divides by the scale once) and the plugin's global context menu on the
  wrapper bar's right-click. Deferred: MPE, note expressions and
  `PARAM_MOD` (a data-model project), aux outputs, a `clap.tail`
  consumer and preset discovery.
- **C. Audio quality** — shipped: float output (no master dither),
  automatic master oversampling, the start-up sample-rate choice, the
  CPU-load light and the elastic Mixer cables. Decided 2026-09-27: no
  generic routing-cable widget yet (the cables stay in `ui/mixer.rs`
  until automation routing needs them), no central routing from-to
  matrix (routes stay on `Track::route_targets` and the sidechain taps),
  external sync is its own feature (MIDI clock from the BPM field's
  right-click menu), and the Clip/Note shared base moved to the
  structure-refactor plan.
- **20260926. Structure refactor** — Parts A and B all merged (B5, the
  `clap_host` split, included; the last leftover, physmod_core's
  allocator test, `a9526a3`), and section C's Clip/Note shared base
  shipped as `clip_placement::Placement`/`PlacedClip` (`39b0106`; see
  "Core data-model patterns").
- **20261002. Adversarial review of everything since 2026-09-26** — a
  209-commit range reviewed per `AdversarialReviewGuide.md` (three
  read-only reviewers; the UI-widget-reuse hunt was the special request);
  all 25 units of its work order shipped by 2026-10-02 (master `9bb8c9f`):
  the CLAP param-adoption race, the MIDI clock tempo estimator's crash
  path, a seek at the wrong tempo, double-click/long-press through the
  shared `list_click` helpers, NaN and size guards on untrusted input, and
  the panel-section consolidation (`ParamCurve`, the shared dynamics
  sections, `InlineRename`, `BrowseDialog`). Left as is by choice:
  `decode_mono_or_stereo` taking its channel count from the last packet.
- **20261010. MIDI generators / Schrittmacher** — Bram's ask: things that
  drag, place, trim, audition, save and undo like a MIDI clip but whose
  notes come from an algorithm, and a first one, a step sequencer named
  Schrittmacher. Decision: a generator is a `MidiClip`
  with a brain (`generator: Option<Generator>`, the rendered notes a
  cache), not a fourth clip kind: that would have meant about 60 match
  sites in ten files and a parallel instance list every lane function
  must learn, for something a MIDI instance already does. Bram's calls:
  a per-clip phase toggle (clip start or song bars), no "Convert to
  MIDI clip", a fixed 8 rows, a rate list from 1/32 to Bar with
  triplets, a preset bar (Init, Four-on-the-floor, Waterfall), a drop
  that places without opening the editor, edges that drag like any
  clip's, and the name picked from ten candidates. Natural length: the
  smallest multiple of the cycle that is at least one bar and a whole
  number of beats, so a clip never ends mid-loop. Left out on purpose:
  parameter automation, MIDI channels, groove, other generator kinds and
  probability. Review: a reviewer's 22 findings went into the plan, a
  Sonnet dry run said "no" on the undo path and the plan was fixed, and
  a one-shot G1 test build then said "yes". The Samples tab's Project
  section (G0) shipped with it. Round 2 (2026-10-10, play-test): a step
  holds its own velocity (0 = off; a click cycles off, the row's default,
  127 = the accent; right-click clears, a vertical drag sets one cell,
  colour is a pure law of velocity and default), a dropped Schrittmacher
  follows the DAW's root and scale (`Schrittmacher::init_for`, bottom row =
  root; `init()` stays the Drum Kit pads), the note is a two-box selector
  limited to C0..B8, and the Accent knob and MIDI-channels switch are gone.
  "Bake MIDI" (Bram, 2026-10-24; named "Make MIDI clip" until 2026-10-25) bakes a generator clip's rendered notes into a plain MIDI clip in one undo step; its note names follow the keyboard key like the piano roll.
  Since 2026-10-25 (Bram) a row has no mute or solo: they made it unclear which MIDI a
  clip ends up with, and the Slim Groovebox leaves them out for the same reason. The row
  menu gained Fill 2/3/4/6 the same day. Also since 2026-10-25 a step carries a pitch
  (a note offset, ±12, a real note number in the MIDI, so the most standard form) and a
  pan (the note's Pan expression), set with a fixed Shift + drag shared with the
  Groovebox (`widgets::step_row`); `GeneratorData` rows store them as optional `pitch` and
  `pan` lists, absent when all zero.
- **20261011. Slim Transient Shaper** — Bram's ask: FL's simplicity with
  two bands, Couture's level independence, a threshold-free detector,
  enhance and dampen, a Transpire-style non-linearity, a simple way to
  shape the release curve, large knobs for the key functions; CPU first
  class ("90 % of the function at 50 % of the load"). Research verdicts:
  SPL's differential envelope (two envelopes, the gap is the control; no
  thresholds), Couture's level independence (a two-band program-dependent
  RMS detector, about 14 ms of latency so the action is aligned with the
  event) and FL's shapes (Sharp/Medium/Soft attack and release) all
  settle on the same detector; done on the log level it is a ratio, level
  independent by construction. Trades: detection at hop 8 rather than per
  sample, no oversampling (the per-hop ramp keeps the control signal
  band-limited), a fixed 1.5 ms lookahead rather than a knob, two bands
  rather than three. Two reviews reshaped v1: a hop-8 boxcar RMS rippled
  on bass (a one-pole RMS per band, a deadband), no lookahead put the
  boost after the peak, sustain boosted silence (the floor), Detail had
  an infinite slope at zero (bounded form), the gain stepped per hop (a
  ramp), and there was no release time or shape (Release plus two
  bipolar Curve knobs). Measured: the crossover sums flat to 0.006 dB,
  the shaper costs 22 ns per stereo frame, the plugin 6.7 µs per 256-frame
  block still against the Compressor's 12.3 in the same bench run. The
  moving figure (27-30 µs) is the DSP of non-default settings (Drive's
  Warmth, Clip, Detail and the curves' `powf`), not the parameter path:
  a per-field `set_params` costs 0.06 µs and moved it from 29.5 to 27.0.
  Left out on purpose: a third band, M/S, a sidechain input, Pump, and a
  dry/wet on the high band (FL's Split Balance). Factory presets are not
  built because effects have no preset bar yet (only the instruments and
  the Schrittmacher draw one); `Init`, `Snare snap`, `Kick tighten`,
  `Room tamer`, `Detail lift` and `Soft rounder` are specified in the
  plan. `transient_core::drum_punch` is the Drum Kit's "Transients" knob
  (see "N. Drum Kit"). Since 2026-10-11 (Bram's interface feedback) the controls are
  named by what they do and sit in three label-left panes, Detect / Shape / Out: Transient gain
  (was Attack), Tail gain (Sustain), Sensitivity (Detail), Transient length (Speed, now a 2..30 ms
  knob), Tail length (Release), Bite/Round and Drop/Fade (the curves), Low band freq (Split), Low
  band share (Low), Auto level (Link; the plugin's pill and parameter were removed 2026-12-20 because
  it measured louder-moving with Tail gain, the plugin runs `link: false`; the engine keeps Link
  for the Drum Kit's `drum_punch`), Ceiling (Clip). Mix is the linear crossfade of the Compressor
  and Gate since then (the spillover law gave +6 dB at 50 %); the parameter ids after Auto level
  moved down by one.
  2026-11-20: the first hit after digital silence measured 39 dB from the -120 dB floor (the 15 dB
  cap, audible distortion, against 18 dB for a loop's hits), so the detector's fast follower is
  never read more than 20 dB above the slow one (`MAX_RISE_DB`) and its followers hold still under
  the floor instead of sinking, so a hit after a break of any length reads the same. Low band share
  now also shapes hits: the low band takes that share of the high band's attack gain (the low band's
  own attack pair, 3 ms against the Transient length, was idle at the defaults), the tail unchanged.
- **20261012. CLAP host round 2** (`plans/20261012.ClapHostRound2.md`,
  two reviews folded in) — R0 (no `flush` on an inactive plugin,
  `destroy` after a failed `init`/`activate`), R5 (an unoffered host
  extension logged once per instance), R4 (draft-id aliases both ways),
  R1 (`posix-fd-support`, `plugin_run_loop.rs`, `fd_waker.rs`, Firefly
  Synth 2), R2 (`mark_dirty`, effect slots in the dirty check), R6/R7
  (mini-curve-display, the EQ's curve) and R3, all 2026-10-12. R3: a
  real `request_restart` as a suspend handshake rather than a placeholder
  swap under the structural lock (that would have held a render lock
  around `activate`); Bram chose "right away, also while playing" over
  deferring to Stop. Live-checked on Vital, Surge XT and Odin 2 while
  rendering (`live_host_ext_restart_while_rendering`). Left out: the
  plugin side of `audio-ports-config` (this host never selects a
  configuration). The handshake and its driver moved to
  `plugin_restart.rs` (E3) when VST3's `restartComponent` got its own
  cycle on it (V5, `plans/20261013.Vst3HostCompleteness.md`).
- **20261017. Plugins may sleep when silent** (finding F7 and decision 3 of
  `plans/done/20261009.ClapCompleteness.md`, which parked it; Bram approved
  host, effects and bundled plugins on 2026-10-17) — the CLAP host now acts
  on `process`'s status (`plugin_sleep.rs` for the rules, `clap_host/sleep.rs`
  for the calls): `SLEEP`, `CONTINUE_IF_NOT_QUIET` after 1.0 s of quiet (100 ms until 2026-10-18)
  (peak at or under -120 dBFS) and `TAIL` once `clap.tail`'s frames ran out
  with the output quiet stop the plugin (`stop_processing`, then not called;
  an instrument adds nothing, an effect, whose input is quiet too, outputs
  silence; `steady_time` counts on); a note or MIDI event, a param change,
  a plugin's flush, its `request_process` (no longer a no-op), Play/Stop,
  tempo or meter, and for an effect input above the line wake it
  (`start_processing`, a deferred `reset`, then the block, its events on
  their frames). The CPU popup says "sleeping". Measured idle (balanced,
  256-frame blocks): the Slim Reverb 116.7 µs to 0.44, the Triadic Synth
  1.86 to 0.19, Actuate (`CONTINUE_IF_NOT_QUIET` every block) 133.5 to
  0.90. Bundled plugins: Reverb and Delay `TAIL` with `clap.tail`; Triadic,
  Sampler and Luthier `SLEEP` once no voice sounds; Drum Kit, EQ,
  Saturation, Portable Gain (removed 2026-11-09 as an experiment) `CONTINUE_IF_NOT_QUIET`, the Compressor,
  Limiter and Gate only once their gain is back at rest; Wummsgeber,
  Recorder (removed) and Transient Shaper never (see `plugins/CLAUDE.md`). VST3's
  `kOutputsSilent`/silence flags are not used yet. After the review the
  same day: a plugin stays awake a tenth after any wake (no stop/start per
  block under automation), a held note keeps an instrument awake on
  `CONTINUE_IF_NOT_QUIET`/`TAIL`, `TAIL` without `clap.tail` is
  `CONTINUE_IF_NOT_QUIET`, and the Delay's, Reverb's, Saturation's and
  Drum Kit's glides and followers stand where silence would have taken
  them after a sleep.
- **20261012. Instrument categories** — Bram's ask: cluster synths like effects, reliably
  and scalably. CLAP features and VST3 sub-categories only tell the role (drums, sampler, a
  bare synth) and are sometimes wrong (Aeolus, an organ, says "virtual analog"), so the method
  comes from curation: the catalogue's top-level `categories` list, generated by the refresh
  tool from a per-entry `formats.clap.categories` map in each overlay (VST3-only entries:
  `formats.vst3.categories`) plus `categories.json` (the bundled Slim instruments), checked
  for coverage of every instrument id (a `both` entry's through its committed probe output,
  `probes/<catalog_id>.json`). Ten mutually exclusive groups, in order: Subtractive and
  Virtual Analog, Wavetable, FM, Additive and spectral, Physical modelling, Keys and organs,
  Samplers, Drums, Modular (hosts too), Other. The first rule that fits wins: one instrument
  family (Drums, Keys) whatever the engine; recordings (Samplers); a patchable environment
  or host (Modular); the primary synthesis method; else Other (a bare "synthesizer" too,
  and a synth with no dominant method). Resolution: the user's override, the
  curated row (own key, then the alias), the metadata (`plugin_category::from_metadata`;
  VST3 sub-categories through `IPluginFactory2`, `Vst3PluginInfo::sub_categories`), Other.
  The user's override (K-C3): the row menu's Category submenu, saved as settings
  `plugin_categories` under the key of the row it was made on; "Use default" clears both of
  the plugin's keys. A VST3 class is an instrument by its "Instrument" sub-category (V10,
  2026-10-16), not by having an event input. The
  pickers stay flat. `web_try_again` and every other rescan go through `rescan_plugins`,
  which updates the Web tab's scanned ids.
- **20261015. Musically correct time signatures** — Bram: "do a correct 6/8 and
  7/8". Until then a bar was `time_sig_num` quarters whatever the denominator
  (6/8 played as six quarters). Now `time_signature::quarters_per_bar` is the
  single rule (`num * 4 / den`), routed through every bar: the Tracks grid and
  ruler, the piano roll and the waveform tempo grids, loop and song length,
  bar snapping, MIDI clip and Schrittmacher lengths (a `Bar` step is a true
  bar; the natural length counts whole beat units of the meter it was rendered
  in, `MidiClip::generator_meter`), the metronome and count-in, `.mid` export
  (now with an `FF 58` time signature) and the CLAP/VST3 bar fields. Choices:
  the metronome clicks every beat unit (eighths in 6/8 and 7/8, no
  dotted-quarter grouping), accent on each bar's first; the grid draws bar
  lines at true bars, beat lines at the beat unit, and the snap grid stays
  "1/N of a quarter", with the bar lines always part of it since 2026-10-16
  (`span_edit::SnapGrid`); tempo stays quarters per minute. The Top menu offers 2/4,
  3/4, 4/4, 5/4, 6/8, 7/8 and 12/8. MIDI clock and Song Position are quarter-
  based by spec and unchanged; automation clips keep their own 4/4 editor
  grid. 4/4 (and every /4 meter) is unchanged.
- **20260920. VST3 GUI** — native `IPlugView` embedding (X11 XEmbed only):
  `Vst3Gui` owns the controller, the view and every GUI-hosting host
  object (`IHostApplication`, `IMessage`/`IAttributeList`,
  `IComponentHandler`+`IComponentHandler2`, a combined `IPlugFrame`+
  `Linux::IRunLoop`), with real reference counting; a split pair is
  connected through `IConnectionPoint`. `plugin_gui::NativeGui` makes the
  wrapper/companion-window machinery format-agnostic (CLAP's
  `ClapMainThread` implements it too; `ui/effects_ui.rs`'s
  `NativeGuiAccess` reaches either). Parameters mirror both ways
  (`Vst3Gui::pump`), `poll_plugin_params` covers VST3 off the controller
  with no audio lock, and component and controller state round-trip
  through `Vst3SavedState`. Everything it left open shipped with the
  VST3 host-completeness plan below; still not built: keyboard forwarding
  into the view and `IContextMenu`.
- **20261013. VST3 host completeness** (`plans/20261013.Vst3HostCompleteness.md`
  plus its adversarial review, binding) — the VST3 host brought to the
  spec and to what JUCE, VSTGUI and u-he plugins expect, in 19 merged
  units. V0 (hotfix): `setupProcessing` before `setActive` (JUCE prepares
  inside `setActive`, so Surge ran at 44.1 kHz; A4 479 -> 440 Hz).
  Extractions shared with CLAP: E1 the callback guard
  (`plugin_callback_guard.rs`, `CallbackGuard`; CLAP's `host_ext` on it
  since 2026-10-16), E2 `rt_handoff::BoundedMpsc`, E3 the restart
  handshake (`plugin_restart.rs`), E4 the lifecycle gate
  (`plugin_lifecycle.rs`), E5 the dirty-param cursor, E6 state-load
  suppression on `PluginReadouts`, E7 the param-delivery gate, E8
  `transport_fields.rs`. V1 thread-safe, guarded host callbacks; V2 the
  fake VST3 plugin, the spec's bring-up order with checked results
  (`Bringup::fail`), teardown order, controls starting at real values;
  V3 `ProcessContext` every block and the zero-sample flush; V4 bus
  layout (`bus_layout.rs`, sidechain on the aux input); V5 every
  `restartComponent` flag on the suspend handshake; V6 MIDI through the
  `IMidiMapping` table, channels, release velocity, `kIsLive`; V7 output
  parameter changes on the priority path; V8 parameter presentation (step
  counts, lists, units, value text) and the plugin's own bypass; V9 the
  editor (content scale, resize rules, focus); V10 scan by sub-category,
  `moduleinfo.json`, `ModuleEntry` once, `$VST3_PATH`. Bram's answers:
  a `kIsBypass` param is the slot's Bypass (dry bypass only without
  one); `kReloadComponent` reloads in place with its state through the
  restart path; `performEdit` off the main thread is accepted with one
  warning; JUCE's "MIDI CC" proxy params are hidden; editors get the
  display scale; instrument vs effect by the `Instrument` sub-category.
  Follow-ups of 2026-10-16: the live state round trip is exact for Surge
  XT (the 1-2 % that "differed" were the test reading a controller the
  host had never synced; what remains are params Surge owns itself, its
  FX slots and three discrete params with no `stepCount`, listed in
  `plugin_owned_param`), a refused saved state is a project open's
  `LoadWarnings` line, `systemTime` is filled. Left: event output buses
  off; an instrument's extra outputs not mixed; sidechain only on bus 1
  `kAux`; `activateBus(false)` results ignored; channel aftertouch (no
  source); the MIDI-map drop and refused-id counters not shown; a
  restart's warm-up report latches like a plugin edit; an instrument's
  bypass param unused; `Compatibility` (`Vst3PluginInfo::replaces`)
  unused; JUCE editors open at the display scale times their own Xft.dpi
  scale (Surge 2.25x at 1.5; CLAP's `set_scale` the same); live checks of
  RipplerX, Geonkick and Graillon 3 once installed (the round trip test
  is now strict for every plugin it finds).
- **20261016. Loop range on the timeline** — Bram's ask: select a part of
  the Tracks timeline that snaps to the grid and repeats, and have Space in
  the piano roll play that piece rather than seek to the clip. His answers:
  a drag on the ruler creates the range, its edges resize and its body
  moves it, a right-click removes it (no context menu, no Loop button, no
  Ctrl+L; `enabled` stays in the model, always on); every gesture is one
  app undo step and the range is saved, the start position is neither. A
  ruler click sets the **start position** (snapped to the grid and bars while Snap is on, Alt free) and moves the
  playhead; a range edit sets it to the range start (and the playhead
  while not playing); Play plays from the playhead, Pause keeps both, the
  first Stop returns to the start position and a second to 0
  (`loop_range::TransportStart`). Where it wraps: before the range end the
  song plays into it and jumps to its start; at or past it, on to the song
  end, then to the range start. A review made that a latch
  (`RoutingScratch::wrap_to_range`, set on every wrap, re-decided only on a
  seek, Play, a range change or when recording stops; `schedule::
  wrap_plan`), since a block ending exactly on the range end otherwise
  played on to the song end. Notes and sample clips spanning the range
  start are chased each pass. A take begun past the range end (or with no range) never wraps the song (the
  recording flag raised before Play; one started in it wraps at the range), and plugins see the loop inactive then.
  Snapping: the bar lines are always in the grid (`span_edit::SnapGrid`),
  for every site, so a 7/8 range snaps to 3.5 on a quarter grid. Built on
  the clip primitive (Bram): the range is a `PlacedClip` the lanes' hit
  testing, press classification, resize and move run on, generalised by
  `has_content_bounds`; only creation is its own. The editors' Space
  (piano roll, generator, automation clip editor) plays from the range
  start when there is one, the start position untouched, and stop the song
  (the Stop button) while it plays; the piano roll
  draws the song playhead mapped into the clip (`app_midi::
  song_to_content_beat`). Colour: derived from the palette's `playhead`
  (`theme::loop_range_colors`: edges in it, band 30 %, lane tint 7 %).
  Left out: a Loop on/off button and loop recording (takes per pass).
- **20261017. Compressor start** (`plans/20261017.CompressorStart.md`) —
  Bram: the Compressor's first moments after Play or a silence were loud.
  Not a reset bug: from silence it starts at 0 dB reduction, its 5 ms RMS
  reads low while it fills, and the 10 ms attack needs 30-40 ms to catch
  up, with makeup at full value at once (a drum loop over a bass note
  with makeup +9 peaked at +10.0 dBFS in its first 200 ms against +5.5
  settled). Bram chose A + C + D: (A) `dynamics_core::LevelDetector`'s RMS
  divides its mean square by the weight it has seen, `1 - c^n`, floored
  at 1 ms, counted from a reset or a mean square under -120 dBFS; settled,
  it is the old reading bit for bit; only the Compressor uses RMS. (C) A
  Lookahead switch, on by default: the audio, dry and wet, runs 10 ms
  behind the detector, reported through `clap.latency`; flipping it asks
  for a host restart, the Limiter's way, which re-reads the latency. (D)
  With Lookahead on, the first 9 ms of signal after a reset or silence
  attack three times as fast (`DynamicsProcessor::set_fast_start`). Off is
  the old Compressor plus A. The rule (Bram): never louder than settled; a
  soft first hit is acceptable. A first hit is attacked as if held, so it
  comes out softer than the same hit a bar later (a settled run meets each
  hit with the normal attack), and no setting gets both a held note and a
  drum hit within 1 dB; 3x for 9 ms is the gentlest pair that keeps a
  0 dBFS 1 kHz sine at most +1 dB over settled in every 10 ms of its first
  50 ms (`start_tests::fast_start_sweep`; 4x for 15 ms left the first drum
  hit 4.0 dB soft, this 3.3). Measured with `start_tests::start_numbers`
  (peak per 10 ms window over the same window a bar later, before -> now):
  the sine +12.8/+5.8/+2.3 -> +0.85/+0.34/+0.15 dB in 0-30 ms; a sparse
  drum loop +1.4/+0.5/+0.2 -> -3.3/-1.2/-0.7; the loop over a bass note
  +4.4/+1.4/+0.5 -> -2.0/-0.8/-0.5, its first 200 ms with makeup +9 at
  +10.0 dBFS against +5.5 settled before, +0.2 against +2.2 now. Lookahead
  also changes the transient character (the settled loop peaks 3-4 dB
  lower). 1:1 is now an exact pass (`GainComputer::gain_db` returns 0 at
  ratio 1), and `LookaheadBuffer` reads its integer tap with `read_int`
  (bit for bit the same; the Gate and Limiter benefit when next rebuilt).
  Partly superseded the same day by "20261017. Simple Compressor": the
  Lookahead switch and Makeup went, and the fast start became a law of
  the Attack. 2026-12-20 (Bram): the fast start runs only after a reset or
  at least 1 s of quiet at the detector (at or under -120 dBFS, the host's own
  sleep line, so dither counts; host sleep counted), not after every silence: a
  loop whose hits have shorter gaps keeps its set Attack (a third hit after 200 ms
  of silence passed at 3 ms whatever the Attack said). "Never louder than settled"
  holds after Play and after 1 s of quiet; after shorter pauses the set Attack
  decides. With the external Sidechain the re-arm leaves the gain alone (a silent
  key must not drop the reduction of the playing main signal).
- **20261017. Simple Compressor** (`plans/20261017.SimpleCompressor.md`,
  v2) — Bram: fewer knobs, no manual makeup, a curve that gets steeper
  instead of lower. 14 params became 8 (state version 3, renumbered):
  Threshold, Amount (0..100 %, the slope above the knee `1 - 0.95 A`, so
  25/50/75/100 % read ~1.3/1.9/3.5/20:1; 0 % is an exact pass), Attack
  (0.1..100 ms) and Release (20 ms..2 s) on log knobs, Mix, Character
  (Smooth: a 12 dB upper knee, fully linked, 5 ms RMS; Punchy: 3 dB, half
  linked, 1 ms RMS), Sidechain and Ignore Bass (a 2nd-order sidechain
  high-pass at 120 Hz). Ratio, Knee, Auto Release, Makeup, Auto Makeup,
  SC HP/LP, Stereo Link and Lookahead went. The curve is `Knee::Upper`:
  1:1 exactly to the threshold, the knee above it, so Amount steepens
  without moving the knee down (the Gate and Limiter keep the centred
  knee). Release is always program-dependent (`ProgramDependentEnvelope`:
  a follower 10x slower in attack and release beside the knob's, the
  deeper wins: a single hit recovers at the knob's time, sustained
  reduction slowly). The makeup is always level-matched
  (`LevelMatchedMakeup`: K-weighted input over output power, one-pole 3 s,
  clamped 0..18 dB, read unslewed for the first 50 ms, then 20 dB/s,
  frozen below -70 dBFS), applied to the wet before Mix, and 0 dB with
  the Sidechain on so ducking gets quieter; both averages carry the same
  start weight, so their ratio is bias-corrected as it stands. The
  K-weighting design moved to `biquad::k_weighting_coeffs`, which the
  app's LUFS meter now builds from too (f64 state there, bit for bit as
  before; f32 `biquad::KWeighting` in the plugin). Lookahead is always on:
  the audio runs a constant 10 ms behind (`clap.latency` 480 at 48 kHz,
  no restart), the detector reads that full 10 ms ahead during the fast
  start, then its own delay grows by one sample every other sample until
  it reads 1 ms ahead, so a slow attack keeps the punch (settled drum
  peaks at Attack 30 ms within 0.01 dB of no lookahead). A silence (the
  RMS detector under -120 dBFS) is a reset for the gain, makeup and
  detector lookahead, so each Play and each restart after a pause sounds
  identical (and the slow follower can't hold the plugin awake). The
  fast start's law, re-swept per Attack at Amount 50 and 100 %
  (`start_tests::fast_start_sweep`): for the first 5 ms the attack is at
  most 10 ms (the divisor is `max(1, attack / 10 ms)`); the level-matched
  makeup, starting on its own reading, does most of the work, and a
  harder fast start only made first hits softer. Measured
  (`start_numbers`, peak per 10 ms window of the first 50 ms over the same
  window a bar later): defaults, sine +0.01/-0.52/-0.54/-0.46/-0.39,
  drums -0.86/-0.81/-0.14/+0.16/+0.24 (before: +0.85/+0.34/+0.15/+0.08/
  +0.05 and -3.34/-1.18/-0.68/-0.47/-0.43); nothing above +0.74 dB
  across Attack 1/10/30/100 ms at Amount 50 and 100 %. Level
  (`level_numbers`, settled K-weighted output over input, Threshold
  -40/-25/-10, Amount 0..100 %): pink within +0.37 dB, sine 0.00, drums
  within -0.08. Cost (`bench_clap_host`, balanced profile, interleaved):
  20.7 µs per 256-frame block still against 14.2 before, mostly the
  makeup's four K-weighting filters. The panel then got a live level dot
  on the curve (the block's highest linked detector level, held like the
  reduction meter) and an "auto +x.x dB" makeup readout in the graph's
  corner, both from two fields appended to `ClapDynamicsMeter`; the
  graph's handles already dragged Threshold and Amount, and Character,
  Sidechain and Ignore Bass take their names as typed text.
  v3 (Bram, 2026-10-18, after playing it): Character went and a Knee knob
  came back (0..24 dB, default 12, the upper knee); link fixed at 100 %,
  RMS window fixed at 5 ms. Nine params, state version 4: Threshold,
  Amount, Knee, Attack, Release, Mix, Ignore Bass, Bass Freq (40..400 Hz,
  default 120, the detector high-pass whichever signal drives it; moving
  it keeps the filter's state, `SidechainFilter::set_high_pass`, which the
  Gate's SC HP knob gets too) and a hidden, non-automatable "Sidechain".
  No Sidechain toggle: the sidechain is on exactly when the wrapper's
  dropdown names a source. The host fills the sidechain port with silence
  without one, so the plugin can't tell; `EffectSlot::set_sidechain_source`
  writes the hidden param (1 with a source, 0 without) for any plugin with
  a hidden param of that name (`effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`,
  the convention a bundled plugin uses; the Gate's own pill may adopt it).
  Every path goes through it: the dropdown, project load (after the
  plugin state, so the two agree; a dropped link sets it to 0), undo of a
  removed slot, and a deleted source track (`disconnect_sidechains_from`).
  Undoing a track deletion still doesn't reconnect a surviving slot's
  sidechain (it never did). Panel: panes Compress (Thres, Amount, Knee),
  Envelope (Attack over Release, label-left rows), Sidechain (Ignore Bass,
  then a Bass freq row with room kept while off; greyed and inert without
  a source) and Output (Mix); the graph is as wide as the Compress pane
  (an in-frame probe on the probe controls); 486x275 measured became
  476x241. The waveform overlay (`WaveformOverlay`, Gate/Limiter/
  Saturation unchanged with `PLAIN`) shows three times the window (it
  scrolls a third as fast), the input delayed by the slot's latency so a
  1:1 setting draws both traces on top of each other, and the plugin's
  gain from the existing per-block gain ring (`PluginReadouts::
  gain_trace`, already filled for every tapped slot with a meter) in the
  accent, 0 dB at the top edge to -24 dB at the bottom. The transfer curve
  is also a `clap.mini-curve-display/3` transfer curve (input -60..0 dB
  across, output -60..0 dB up, no makeup), so the MIDI and audio effects slot
  draws it with no app change. Not done: a sidechain listen.
  Makeup that follows the knobs (Bram, 2026-10-18: turning Thres down
  or Amount up left the track ~16 dB quieter, still 6.6 dB short after
  7.5 s, under the 3 s power average): `LevelMatchedMakeup` now averages
  the applied reduction in dB, weighted by K-weighted input power (quiet
  tails and silence don't count), over 1.5 s; a move of a knob that
  shapes the reduction (Threshold, Amount, Knee, Attack, Release, Ignore
  Bass, Bass Freq) calls `follow_change`, which forgets over 0.2 s for the
  next 3 s; slew 40 dB/s; clamp, freeze, restart and bias-corrected start
  as before; Sidechain still exactly 0 dB. A plain 0.3 s average either
  missed the second or moved a drum loop's makeup 1.3 dB. Pink noise
  -10/50 -> -40/100, shortfall at 0.25/0.5/1/2/4 s: 14.8/14.3/13.4/11.6/8.5
  dB before, 5.5/2.0/0.6/0.4/0.2 after (`makeup_tests::
  makeup_step_numbers`); steady drum loop settled peak-to-peak 0.11 dB at
  the defaults, 0.30 at -40/100 (12 dB down). The reverse move is held
  by the release itself (the reduction still ~5 dB a second later), the
  output up to 1.5 dB over the input meanwhile. Settled level (`level_
  numbers`): pink within +0.33 dB, sine 0.00, drums within -0.23, every
  existing test unchanged; cost the same (balanced, interleaved:
  23.9 µs still, 18.4 moving, against 23.6/18.9).
  S6 (Bram, 2026-10-18, "as FabFilter does it"): the knee is centred on
  the Threshold (`T - W/2 .. T + W/2`, `GainComputer`'s own soft knee the
  Gate and Limiter already used; `Knee::Upper` and its law are gone), so
  past the knee, and at 0 dB in, the output is the hard-knee line through
  the Threshold for every Knee, bit for bit: Knee changes only the
  curvature, Knee 0 is the same hard corner. The Knee 12 table at
  Threshold -20, inputs -30/-26/-23/-20/-17/-14/-8/-4/0: 25 % -30/-26/
  -23.09/-20.36/-17.80/-15.43/-10.85/-7.80/-4.75, 50 % .../-23.18/-20.71/
  -18.60/-16.85/-13.70/-11.60/-9.50, 75 % .../-23.27/-21.07/-19.40/-18.27/
  -16.55/-15.40/-14.25, 100 % .../-23.36/-21.43/-20.21/-19.70/-19.40/
  -19.20/-19.00 (the upper knee ended 6 x (1 - s) dB higher). The level
  tests' pink and sine moved 6 dB down (-26 dBFS RMS), as -40/100 now
  asks 19 dB of the 18 dB makeup; the fast-start sweep still passes the
  current law everywhere (worst +0.79 dB, drums at Amount 100, Attack 3).
  The makeup carries over a silence: the detector's silence rule still
  restarts the gain path and the detector lookahead (so the plugin still
  sleeps), but only `reset`/`activate` restarts the makeup, so every Play
  still sounds the same. Sparse drums (`test_util::sparse_drums`, digital
  silence between hits) had the makeup swing with every hit (peak-to-peak
  5.3 dB at the defaults, 0..18 dB at -40/100); now 0.30 dB and 0.60 dB
  (-40/100 with the drums 12 dB down), settled level +0.24 and +1.26 dB
  over the input (the +1.26 is the makeup law's: a hit whose reduction
  falls 20 dB over its decay comes out louder under a makeup matching the
  power-weighted mean reduction in dB). A knob set before any signal no
  longer opens the 3 s follow window (nothing to forget), which the
  sample-0 silence restart used to clear. Open: after a knob move on
  sparse drums the follow window (0.2 s, 3 s of measured signal, about
  7 s of wall time there) tracks each hit's reduction, up to 3 dB from a
  settled run for those seconds (`makeup_step_numbers`).
  The overlay shows amplitude (`WaveformOverlay::amplitude`, the
  Compressor's only): per pixel column the peak level in dBFS of the same
  latency-aligned tap, input filled from the bottom in the dim colour,
  output a 1.5 px grey line over it (a filled output would hide the input
  wherever the makeup lifts it above), and the gain in the accent, all on
  one axis from 0 dB(FS) at the top to -48 dB at the bottom (the gain's
  floor moved from -24), so input minus output reads as the gain line's
  depth; silence draws at the bottom edge.
  U11 (Bram, 2026-10-29, "with high compression it sounds clearly
  quieter; it must be predictable"): the measured makeup
  (`LevelMatchedMakeup`, deleted from `dynamics_core` with its tests)
  gave different loudness for different material and over time. Now the
  makeup is `makeup_db(threshold, amount, knee)`: minus the static
  curve's gain at `MAKEUP_REFERENCE_DB` = -12 dBFS, clamped 0..18 dB
  (the one tunable: a typical program level, where input and output
  then stand equally loud), a constant that follows a parameter change
  in a 10 ms linear ramp (`GainRamp`; the first sample after a reset
  takes its targets at once), 0 dB with the Sidechain on. A new Output
  knob (-24..+24 dB, state version 5) trims the whole output after Mix.
  The constant makeup no longer softens the first moments, so the fast
  start's law was re-swept: for the first 10 ms the attack is at most
  3 ms (was 5 ms and 10 ms). The panel's "auto" readout shows the
  calculated value; the Compress knobs sit closer to make room for
  Output beside Mix.
  2026-10-30 (Bram: a high Amount, "effectively a cap", lost loudness
  the makeup missed): the makeup is now the larger of that reduction at
  -12 dBFS and half the curve's reduction at full scale, so it grows with
  Amount at any Threshold under 0 dB, also one at or above the reference
  level, where the reference alone gave 0 (default -20/50/12: 3.8 ->
  4.75 dB; a reference-level sine then comes out up to a few dB louder
  where the second term wins). The panel lost its gain-reduction meter
  (the overlay, widened into its place, draws the gain), the overlay
  scrolls 2.5 times slower (15 Gate windows, the tap's ring doubled to
  2^17), and the Output pane reads Gain (the Output param) then Mix.
- **20261017. Export** (`plans/20261017.Export.md`) — Bram's ask: File >
  Export. Decided (Bram, all recommended answers): one renderer, the live
  engine on an offline stream, at the project rate; several formats from
  one render (WAV 16/24/32f via our own writer; FLAC, MP3, OGG through the
  system's `libsndfile.so.1`, dlopened; the E0 spike confirmed 1.2.2 with
  LAME writes them all, a gapless LAME tag included); range defaults to
  the loop range when one is set; tail Ring out (until -96 dBFS for 0.5 s,
  capped at 30 s) or Cut; dither only for integer PCM (24-bit + TPDF
  default), never for float, MP3 or OGG; normalise off by default, a true
  peak above -1 dBTP on a lossy file only warns; exports in
  `<project>/Exports/`; Ctrl+Shift+E; MIDI export later, its own item.
  Shipped 2026-10-18, units E0-E7. **E1 (offline render core):**
  `audio_backend::offline::OfflineStream` (its own normal-priority thread
  pumping blocks at full speed into an `OfflineSink`, synthetic times, no
  inputs), the engine's render mode (`audio::render`: no loop wrap, no
  metronome, count-in, MIDI clock out, preview or live input, and a stop
  beat where every scheduled note ends and nothing new starts while audio
  runs on), `AudioEngine::begin_render`/`poll_render`/`wait_render`
  (`RenderJob`, `RenderProgress` with cancel, `RenderEnd` with the dropout
  counters' growth and `lost_blocks`), the latency trim (the latest path
  into Master plus the master chain, from the first playing block), the
  tail, a temporary float WAV of the master in `render_temp_dir(out)`
  (removed on cancel or failure), and the device stream reopened after
  with the playhead where it was and every plugin reset. A render starts
  with one stopped block it throws away (the Stop reset and panic land
  there), so it equals pressing Play at the range start after a Stop, bit
  for bit (tested against the fake backend), and two renders are
  identical. Notes spanning the range start are chased, as Play does
  (the plan's "aren't heard" was wrong about Play). While rendering, every
  transport command and stream rebuild is refused or ignored, the
  watchdog stands aside, `is_playing` reads false and `playhead_beats` the
  position it returns to. `SlimphonicApp::export_blocked_reason`: a
  running take or the Record button blocks Export.
  **E2 (plugin offline mode):** `clap.render` bound (`set(OFFLINE)` before,
  `REALTIME` after, from `app_export::prepare_render`/`restore_after_render`);
  a plugin with `has_hard_realtime_requirement` stays real time and makes
  the render run paced at 1x (`OfflineStream::set_paced`, named in the
  footer); VST3 gets `kOffline` through the existing suspend-handshake
  restart cycle (`Vst3Gui::switch_render_mode`, not counted as a restart)
  and in every block's `ProcessData`; the master clip runs 8x during a
  render (`ActiveRender::clip_factor_before` restores it, also on cancel).
  The clip is not in delay compensation: only clipping blocks pass its
  halfband filters, which shift them a few frames (existing, live too).
  **E3 (DSP crates):** `crates/loudness` (BS.1770-4 integrated loudness
  with both gates, 4x true peak, sample peak; EBU 3341 cases within 0.03 LU;
  K-weighting from `biquad::k_weighting_coeffs`, the one design the
  Compressor also uses; `metering::KWeighting` re-exports it),
  `resampling::SampleRateConverter` (Kaiser-sinc batch SRC, about -127 dB
  stopband, flat to 20 kHz; `take_drift` shares the kernel, bit for bit
  as before), `dither::NoiseShapedQuantiser` (TPDF plus a 9-tap F-weighted
  error-feedback shaper for 16-bit), `wav_writer` 16/24-bit PCM with a
  `LIST/INFO` chunk. **E4 (output pipeline):** `src/sndfile.rs`, the only
  file naming libsndfile (dlopened once; per-format availability through
  `sf_format_check`, a missing library greys out FLAC/MP3/OGG, < 1.1 only
  MP3; tags before the first write, compression level before bitrate mode,
  FLAC written as integers from our own quantiser, every write's frame count
  and `sf_close` checked; our own ID3v2.3 tag prepended to MP3s, since
  libsndfile writes ID3v2 only for fields over 30 characters);
  `src/export_pipeline.rs`: measure, then per output gain, SRC (MP3 capped
  at 48 kHz), dither only for integer PCM, encode to `.part` and rename
  once every output finished; normalise Peak or Loudness (never past the
  true-peak ceiling, the note says where it stopped); a lossy file with a
  true peak above -1 dBTP warns. `audio_decode` decodes gapless, so a
  re-imported MP3 lines up. **E5 (dialog):** `ui/export_ui.rs`, File >
  Export… and Ctrl+Shift+E: a modal with Render, Format, Quality and Output
  panes, hidden rows that don't apply, a replace prompt, progress with
  speed and cancel, and a done report (peak, true peak, LUFS-I, warnings);
  `settings::ExportSettings` remembers all but range, file name and title;
  Space doesn't start the transport while it is open. **E6 (stems):** one
  file per checked track (`<name> - 03 Bass.wav`), its post-fader output
  tapped after its compensation delay (`StemTaps`, preallocated, handed over
  in `RenderMode`), from the same pass as the master; a stem is trimmed by
  the Master path latency only, the tail ends when the master and every
  stem are quiet, stems are never normalised. They sum to the master exactly: the
  Master pan is a balance (`master_balance`, unity at centre, only the far
  side lowered), as on every major DAW's stereo out. Opt-in "Through master
  chain" (off by default) renders each stem in a pass of its own through the
  Master fader, balance, effects and clip, as if it alone reached Master
  (`RenderJob::stems_through_master`, `passes_of`); with a compressor or
  limiter on Master such stems no longer add up exactly. `audio_decode` stops at the
  container's frame count, so an Ogg loop re-imports at its exact length
  (Vorbis's last packet decodes whole, past the final granule position).
  Open: a 32-bit float WAV carries no INFO tags; Wrap tail (E8) and Export MIDI (E9) are later asks.
- **20261018. RenderQuality** (`plans/20261018.RenderQuality.md`) — Bram's
  ask: our nonlinear plugins at a higher quality when Export renders, with
  the Export dialog's "High-quality render" checkbox as the one control (no
  per-plugin switch; Luthier left as is; no whole-project 2x/4x render, a
  niche technique that changes the sound). Shipped: R1, Export restarts
  plugins whose latency changes for the render before it starts
  (`finish_pending_restarts`) and `clap_plugin_support::render`; R2a, every
  Slim nonlinearity band-limited in playback too (ADAA on the Delay's
  feedback clip and the Shaper's Clip, 7-16 dB less aliasing; the rule in
  `plugins/CLAUDE.md`), Saturation's Oversampling param removed (2x
  playback, 4x export); R2b, 2x in export for Portable Gain, Warmth (Drum
  Kit, Shaper Drive), the Shaper's Clip and the Delay's feedback clip
  through a 63-tap `OfflineOversampler2x` (10-28 dB less aliasing; the
  15-tap one reached under 10), the Delay's read position moved so echo
  times stay put; the Triadic's nonlinearities are per voice or in the comb
  loop and stay. `Oversampler2x` keeps the output sample on the input's
  grid (exactly 7 samples; it kept the one half a sample later, 6.5
  against the 7 reported) and `Oversampler4x` holds one 2x-rate sample
  between its stages (exactly 11), so Saturation's reported latency is
  exact.
- **20261019. Control schemes** (`plans/20261019.ControlSchemes.md`) — Bram's
  ask: a compact settings menu for the mouse gestures, presets for the DAWs
  his users come from, and right-drag as an eraser everywhere. Decided: one
  `controls::Controls` of five choices (precision, copy and selection
  modifiers; right-click deletes or opens the menu, Shift+right-click the
  other; rename by Shift+click or double-click, F2 and Ctrl+R always) with
  presets Slimphonic, Ableton, FL Studio, Bitwig, Cubase and Custom;
  self-repairing rules instead of validation (precision and copy swap, Shift
  never both renames and toggles, Alt off the press-time roles on Linux until
  the user says Alt-drag works); one query API every gesture decision asks
  through `controls::current()`, `describe` for help texts; a fixed set of
  DAW-wide keys (section E of the plan) and no bare-letter shortcuts (the
  keyboard plays notes). Shipped 2026-10-23, one unit each: C1 the model,
  settings and presets; C2 every snap, selection-click and copy-drag site
  onto the scheme (the piano roll's note toggle became the selection
  modifier, Ctrl by default); C3 right-click and the eraser (`app_eraser.rs`,
  the placed clip's menu, the knob's right-click menu, the note menu); C4 the
  rename gesture (`list_click::rename_click` replaced the long-press;
  Ctrl+Shift ranges where Shift+click renames; a second click on a selected
  Browser clip row opens it); C5 the Controls dialog (`ui/controls_ui.rs`) and
  `describe` in the piano roll's F1 help; C6 these docs. Deviations: a knob's
  double-click still resets (typing a value is in its menu); beside a docked
  native GUI the knob's right-click opens the value box directly (no room for
  a menu); the placed clip and the Browser sample row rename on the click
  form only, their double-click keeps its job; in a double-click-rename
  preset a double-click on an already selected track name opens its editor
  on the first click (the fixed second-click-opens rule). The fixed keys
  (section E) shipped the same day in `app_keys.rs`: Ctrl+N/O/S/Shift+S
  (Save As took Ctrl+Shift+S from the snap toggle, which keeps Alt+S),
  Home/End, Ctrl+Shift+R/F9, Ctrl+Shift+M, Ctrl+A/Ctrl+Shift+A, Esc (the
  clip selection only, so an editor's Escape never empties the Filters &
  Effects pane), Ctrl+E split at the playhead, Alt+Q/Ctrl+U quantize the
  clip start, Ctrl++/=/- and Ctrl+0 (reset view: zoom and heights),
  Ctrl+1/2/3 grid, Ctrl+T, F11, and F1 as a shared shortcuts window whose
  gesture rows read the scheme.
- **20261023. Clip multi-selection** (`plans/20261023.ClipSelection.md`) —
  item M of the Wilco feedback: clips on the Tracks pane get the selection and
  editing gestures notes have on the piano roll. Decided: one generic
  `selection::IdSelection<Id>` (ids in click order, an anchor, the control
  scheme's four click rules) for clips, with no migration of the track
  selection and notes keeping their `HashSet` (the piano roll shares the box
  widget instead); a range click selects the clips whose span intersects the
  box between the anchor and the clicked clip; a set moves in time only, each
  clip on its own track, one snapped delta clamped at beat 0, one undo step;
  a copy-drag copies the whole set; Ctrl+D duplicates the block right after
  itself; Delete, Ctrl+E and Alt+Q/Ctrl+U act on the set (a right-click delete
  and the menu's Remove first did too; reversed by Bram, 2026-10-24: a
  right-click acts on one clip, Del on the set); Ctrl+C/X/V keep
  row offsets, paste at the playhead on the focus track and share the library
  clip (Make unique stays a menu action). Shipped, one unit each: M1 the
  selection core (66d3631); M2 the shared `ui/widgets/select_box.rs` and the
  Tracks box (75a525a); M3 set drag, copy-drag and Ctrl+D (1856119); M4 the
  clipboard (9f53802); M5 this entry and the docs.
  Deviations worth remembering: the clip click is queued as `actions.clip_click`
  because a range needs every track; a press never changes the selection, and
  an unselected clip dragged alone becomes the sole selection at the drop so
  a toggle-click survives; a set drag needs `SetDragPlan` and a
  `duplicate_set_to_create` action (a row cannot read other tracks), every
  lane is a drop target during it and the cursor-row preview is off; the
  Tracks box is finished at pane level (`finish_box_select`) and a 6-8 px
  press selects nothing and fires no click, left as is; `ClipboardClip` also
  carries `top_track_id` so a paste after a cut finds the source rows; the
  Status bar speaks only when a paste skipped a clip. Left out: vertical
  moves of a clip set, selecting notes across clips, a track-selection
  migration to `IdSelection`, a range rule for notes, "Make unique" on paste,
  the Mixer.

- **20261023. Live-check fixes after the Wilco plan** — Bram's checks of
  2026-10-23: the arrow-key transpose of a group of notes is silent (only a lone note rings); trimming a clip is
  one undo step; the precision modifier gives a fine nudge of 1/48 beat
  (`span_edit::FINE_NUDGE_BEATS`) and Left/Right nudge selected clips and
  notes (a1b9f65); the Controls dialog is narrower, its first preset is
  called Default and the precision Alt pill explains why it works (cd8c156);
  a linked Automation Track's target picker lists the last three tweaked
  parameters in its parent's reach (`RecentTouches`, bb478d6). Bram,
  2026-10-24: the precision row's Alt pill is greyed like the other two until
  "Alt with the mouse works on this desktop" is ticked (the explanatory hover
  and the precision exception are gone). Placing a note or clip with snap on
  favours the left line (`span_edit::snap_place`, two thirds of a cell);
  moves keep nearest rounding.
  Bram's later live checks: a CC lane is picked from a named list
  (`midi_clip::NAMED_CCS`, `cc_name`, `cc_is_automatable`; "Other CC..." for the
  rest), the lane's corner label is the short form (`short_label`) at the key
  names' left edge, a right-button eraser press clears the clip selection, and
  selections draw 1 px `selection_stroke` with `selection_fill` instead of yellow.
  Change Instrument lists only the instrument plugins.

- **20261024. Piano roll play range** (`plans/20261024.PianoRollRange.md`) —
  the piano roll gets the Tracks pane's ruler with a selectable range, and
  Space plays that range. Bram's eleven decisions: clip-local bars from 1; the
  editor maps through the placement it was opened from, else the earliest;
  an unplaced clip auditions (see deviations); content the placement does not
  play may be selected, the song silent there and the clip's MIDI sounding;
  a loop-extended placement counts its first occurrence; the roll's range
  wins only while the roll has the focus; runtime only, cleared with the
  editor; loops until Stop, which returns to where Play began and a second
  Stop to the range start; a new selection moves the editor playhead to its
  start while stopped; the Tracks playhead parks in the MIDI-only stretch;
  the Tracks ruler shows the mapped span as a second band. Shipped: P1 the
  `ClipTime` mapping and the shared ruler (9891c49), P2 clip play, the
  engine's `stop_at_loop_end` flag and the second band (d1ea65d), P3 this
  entry and the docs. Deviations: an unplaced clip cannot clip-play (Q3: no
  track to sound through, Space is a no-op); the flag is also set when the
  range starts before the audible part; a block crossing the span end plays
  up to one block past it; a range edited during clip play applies on the next
  Play; Q9 applies to any gesture that moves the range start while stopped.
  Out of scope: saving the range, per-instance ranges, a play-once mode for
  the Tracks range, the automation editor. Afterwards (3bf6fbf, Bram's live
  check): a placement that repeats its content (a generator clip, or a looped
  clip placed longer than its length) is the whole placement for `ClipTime`,
  so Space in a generator window loops the song over it.

- `CLAUDE-scaffolding-era.md` — the original CLAUDE.md, kept for history.

**Open:**

- **20260925. Luthier** — the physically modelled string instrument; its
  status and open items: `crates/physmod_core/CLAUDE.md`.

- **20260927. JACK and recording robustness**
  (`plans/20260927.JackAndRecordingRobustness.md` v7, built 2026-11-06/07; the recording audit
  before it is in `plans/done/`). The ask (Bram, 2026-11-06): start towards the Windows port by
  using JACK here first; earlier and still binding: JACK with cpal + libpulse as the automatic
  fallback so it "just works with minimal dependencies" (2026-10-27), takes recorded together end
  up perfectly synced on both paths (2026-10-02), the project's rate follows the server's
  (2026-10-01). Decisions (Bram, 2026-11-06): (1) J0, the seam, J1 and J2 are the road to Windows;
  the rate-request UI, record offset and loopback calibration leave for External Hardware's ping;
  (2) the Buffer dropdown keeps working under JACK as a request and shows "requested 128 / running
  1024"; (3) External Hardware is built after J2, on JACK ports; (4) cpal stays the default until
  the A/B passes, then JACK is selected automatically; (5) a take when the stream must rebuild
  (server gone, watchdog, fallback) ends, keeps and places what was written and says so in the
  Status bar; (6) the Audio popup gets a Backend row (Auto, JACK, ALSA), saved in `settings.json`,
  `SLIMPHONIC_BACKEND` wins.
  Built, one commit each, ritual clean: the seam A1 `8cd2e98f` (cpal output builds everywhere,
  libpulse is Linux-only), A2 `79b9a27a` (seam events, a rate list), A3 `abb3fb36` (plugins and
  oversampling follow the granted rate; the watchdog ends takes cleanly), A4 `9b5de5ba` (blocks
  carry the backend's deadline and capture time, one slack formula), A5a `7c803b9e`
  (`AutoBackend`, `BackendReport`), A5b `20015f40` (one input backend, the engine's), A6
  `b8ca6e2b` (worker context with an exact priority); JACK output J1a `1117d26b` (libjack
  dlopened by hand), J1b1 `ab79e2c7` (process callback, the app raises the thread), J1b2
  `8595ed64` (rate change, shutdown and freewheel), J1c1 `fd4077f6` (links to the default sink,
  restored after a rebuild, memory only), J1c2 `83be3ef8` (Backend row, Retry, watchdog reason),
  J1d `82467d5b` (buffer request without a rebuild), J1e `3afc08b0` (workers join at the
  callback's priority; the graph stays serial until it is known); JACK inputs J2a1 `52ab5f4a`
  (budgeted take cut, `History` no longer memsets on the audio thread), J2a2 `25aaf68c`
  (output-clock devices: a fixed take delta, no fit, no resampling), J2b `00427854` (a Recording
  track from JACK capture ports, fed before `process`), J2c `2d44ca0c` (a JACK input dies only with
  its source, a project finds its input across backends by name, our output ports carry the
  feedback flag); J1f `36beaf9d` (the smoke run plays once per backend; a JACK run with no server
  is reported as skipped, `SLIMPHONIC_SMOKE_JACK=1` makes it a failure), F1 `7f19290e` (five
  follow-ups: the backend-change Status line keeps the recording note, a vanished link target is
  skipped, a failed switch returns to the running backend, a successful open clears stale
  attempts, a rebuild re-applies the chosen buffer) and the flip `beaeea6c`.
  Verdict (Bram, 2026-11-07): switching smooth, no more dropouts than cpal, strong CPU
  performance, so the automatic order is JACK, then cpal (`auto_order`); a machine without a JACK
  server falls back to cpal with the Status bar saying so.
  The J0 findings that changed the design (spike on this laptop, PipeWire 1.0.5): the process
  thread is `pw-data-loop` at `SCHED_OTHER` and stays so (the portal refuses, module-rt logs
  success anyway, and `jack_is_realtime` is no evidence), so the app raises the thread through
  RealtimeKit itself and puts back `RLIMIT_RTTIME`, which the library sets soft = hard; WirePlumber
  links nothing, so the stream links its own ports; `jack_get_buffer_size` reads 0 right after
  activate, and `jack_set_buffer_size` is the only sound request: it forces every client's
  quantum, reverting on close (the environment routes need the variable before the open, in a
  process that already has threads); port latency already holds the quantum, so nothing is added to
  it; and a client-to-client link costs one quantum the ranges do not report (a software loopback
  landed 128 frames late). Live on this laptop: sound out reaches a referee client bit for bit
  with 0 xruns, the callback thread RR 10, workers equal to the callback, two tracks on the
  built-in mic give sample-identical takes (input latency 1056 frames); the take catch-up's worst
  call fell from 1.6 ms to 56 µs (16 taps, 3 s late).
  Deviations: A2 adds no `AudioStream::output_latency_frames` (the per-block field exists); A5a's
  failed open advances the selection and returns, the engine reopens once; J1c2 keeps every
  candidate and an `auto_order`; J2b registers every channel of a source.
  Open: the M4 loopback (whether the physical path hides the same quantum), J2d (the A/B again with
  two tracks recording), External
  Hardware (multi-channel output, the ping, the rate-request UI, `DeviceInfo` channel names), the
  Windows plan (`AdversarialReviewGuide.md`, chapter 10, lists what blocks a build), and the
  heavy-song cause-log check of J1e. Not built: JACK MIDI, transport, native PipeWire.
  The recording audit's steps, which shipped before it:
  Built (step 1, the fallback's quick wins): writer
  health (a failed write stops the take at once, keeps and places what
  was written, says why; a track then waits for Stop or disarm before
  retrying; takes finish and `fsync` off the GUI thread; a new take
  clears leftover ring audio), reconnecting inputs after a rate change
  (a take's header uses its capture's rate), and silence-fill with loss
  reporting (dropout counters `take_audio_lost`/`monitor_overflows`/
  `monitor_starved` in the CPU popup and smoke line, a status-bar line
  during a take, the track tooltip; a muted track's monitor is drained,
  not left to overflow). Step 2 built: the `audio_backend` trait with
  cpal/libpulse as its first implementation, a fake backend for tests,
  and the engine's `FrameClock`. S1+S2 built for the fallback (Bram:
  takes recorded together must be perfectly synced): one capture per
  device shared by its tracks, and frame-stamped takes (`take_timing.rs`:
  a take's start and stop map from the callback's transport stamps to
  an exact device frame through one delta per device, from both sides'
  `FrameTiming` plus a per-device record offset, `settings.rs`'s
  `input_record_offsets_us`, no UI yet), so takes armed together start
  and stop on the same frame and sit on the grid; proven end to end in
  `app_inputs/alignment_tests.rs`, live by `pulse_input.rs`'s ignored
  `live_two_tracks_on_one_source_record_sample_identical_takes`, and by
  hand with `take_writer/compare.rs` (M4 loopback). S7 built for the
  fallback: clock drift measured per device against the output
  (`clock_drift.rs`; live on this laptop under PipeWire, the MOTU M4 is
  locked to the output but the onboard input runs +58 ppm, 35 ms per 10
  minutes; `clock_drift/live_tests.rs`'s ignored `live_input_drift`, and
  the Audio popup's "Input clocks" row), takes on a drifting device
  stopped by the measured drift and resampled onto the output's clock
  after Stop (`take_drift.rs`; two devices at +100/-80 ppm stay within a
  sample over 10 minutes, `alignment_tests.rs`), and the monitor rate-
  steered (`monitor_rate.rs`). Takes on different devices start
  together (`clock_drift::CaptureLatency`; live, M4 vs onboard: their
  capture times moved 4-5 ms apart under the old 160 ms average, now
  about 0.3 ms once a device has been connected two minutes, 1-2 ms in
  its second half minute, no better than before in its first 30 s;
  `clock_drift/live_tests.rs`'s ignored
  `live_capture_offset`). Windows/macOS later behind the same trait.
- **20260927. External sync** — MIDI clock follow and send shipped (the
  BPM field's right-click menu, `midi_sync/`, `app_midi_sync.rs`; manual
  test recipe in `MidiSyncTesting.md`). Ableton Link: decided 2026-10-01
  to build it as an optional, Link-enabled build (Link is GPLv2+ or a
  commercial licence), then put on hold by Bram pending that licence
  question; since the app became GPL-3.0-or-later (2026-10-27) Link fits
  the ordinary build, and it was built 2026-11-21/22 (the entry "Ableton Link"
  at the end of this file).
- **20261009. Visual tweaks** — Bram's eye checks of 2026-10-09/10 as
  units V1-V10 and W1-W16 (all merged). Decisions: the face stays DejaVu Sans
  Condensed (he first asked for more glyphs, which made DejaVu a
  fallback; then he liked the tight look and asked for room around it
  instead, the two-space rule); icon picks are `ui/icons.rs` (∿ sample,
  ⚙ effect, ⟲/⟳ undo/redo also in the top bar, ▣ drum kit,
  ▾/▸ folds; 🥁 and 🎛 were missing from the fonts); the metronome is
  painted, not a glyph; Vital is a generic `manual-link` entry, not a
  special case; a Group with an instrument gets a lane and plays on
  every instrument below, and behaves as an Instrument lane there;
  a collapsed track is its ordinary row at 3 px, not a coloured line;
  the Triadic Synth's filter fades are in semitones (-48..+48) (Wilco W13, 2026-10-23: Lorenz and Logistic removed from the waveform list, a comb ignores the fades and ramps its wet share in over 5 ms, the Generic tab groups the parameters under modules Osc 1, Osc 2, Osc 3, Amp envelope, Mix, Filter, LFO, Voice, Output). Live
  MIDI and the computer keyboard aimed at a Group play every instrument
  below it (`SlimphonicApp::live_input_targets`), and clips a Group keeps
  after its last instrument left still count for the song length.
- **20260922. Preset management** — built for the Triadic Synth, Luthier
  and Drum Kit (`presets.rs`, one JSON file per preset, the Load dialog
  that loads on selection, the Init / Load / arrows / Save bar in
  `ui/preset_ui.rs`; `PresetFile.state` carries a plugin's whole
  `clap.state` where `preset_carries_state`). Factory presets live in
  `assets/presets/<plugin>/`, tracked in git; a preset's params are
  written sorted by name (`PresetFile`'s `serialize_sorted`), so a re-save
  diffs only what changed. The Triadic Synth's factory set (33 files and
  its generator `presets/triadic_factory.rs`) was deleted on 2026-12-13,
  before the synth's parameter rework. On 2027-01-02 a new set of 30 followed (recipes looked
  up online, levels matched by K-weighted loudness, a little Chaos or LFO in most; no generator
  in the tree: the files are the source, and Bram edits them by loading and saving). The Sampler has no presets
  (Bram's decision). Open: factory Drum Kit presets, a Presets tab. On 2026-11-16 a file
  dropped on a plugin's window became a preset load (Bram's methods 1 and 2,
  `plugin_file_drop::drop_use`): audio loads as the sample only on an empty slot or the
  Sampler, anything else goes to the plugin through `clap.preset-load` as a file; the probe of
  the installed plugins found Sforzando refusing an `.sfz` that way while Surge XT and
  Zebralette3 answer "loaded"; VST3 had no `.vstpreset` reader then, and forwarding the drop
  to the plugin's embedded window was set aside; both were built on 2026-11-20 (see
  "20261117. Files dropped on plugin windows" below).
- **20261004. Test-suite review** — every test timed and assessed; the
  speed and cleanup work shipped on 2026-10-08 (`Tests: ...` commits up to
  `d409910`: the `fft` crate built optimized in dev, the monitor-drift
  tests shortened with a control that can fail, `MixHarness` keeping one
  scratch across blocks, UI sweeps on the real layout, stress runs
  bounded by work, a whole-`process` allocation test for every bundled
  effect, the missing-plugin "skipping" tests failing instead, ~20
  redundant tests gone) and the physmod_core suite halved (Luthier D8).
  Still open: the 72 s recording-alignment test (`app_inputs/
  alignment_tests.rs`: shorter simulated time at a larger ppm, the long
  one `#[ignore]`d), the Luthier panel id test, and the Sampler's param
  changes landing on their own frame (the test is committed `#[ignore]`d:
  it applies `PARAM_VALUE` at block start; the Drum Kit's land on their
  frame since 2026-10-11).
- **20261007. Grouping and flexible track height** — Step 1 shipped
  (2026-10-08, master `3583b64`): multi-select with Shift/Ctrl and a block
  drag, persisted track ids and a hierarchy (`track_hierarchy.rs`, `app_
  grouping.rs`), the Group Track with Ctrl+G/Ctrl+Shift+G and the reroute
  dialog, delay compensation per Bus/Group sum, Linked Automation Tracks,
  indentation bars. Step 2 (flexible track height) shipped (2026-10-08):
  each track is Collapsed (a thin line, its clips marked), Standard or
  Expanded (Hidden exists, unused), placed by one layout pass
  (`track_layout::compute`, read by the Tracks pane and the Mixer alike;
  `settings::TrackLayoutConfig`); +/- buttons on selected rows step the
  whole selection, a Linked Automation Track follows its parent. A Group's
  disclosure triangle folds it: its members store their heights and draw
  Collapsed (`track_layout::fold_changes`, also run on every hierarchy
  edit, so a track dropped in or out folds or unfolds); Ctrl+0 unfolds
  everything and puts every track at Standard. All of it saved and
  undoable, one step per action. Later (2026-10-17, Bram): a track holding
  Linked Automation Tracks folds them with the same triangle and the same
  `folded` flag (`toggle_fold`); a folded track left holding nothing
  unfolds, deletions included.
- **20261013. Format-neutral plumbing, then LV2** (`plans/20261013.Lv2Host.md`
  plus its binding adversarial review) — chapter 1, making a new plugin
  format cheap: E9, then F1 (one format registry: `PluginKey`, scan roots,
  the catalogue `Format`, the probe, the Browser), F2 (a format-neutral
  entry lock), F3 (external-window editors), F4 (unloadable plugins
  greyed), F5 (plugin files copied into the project). Chapter 2 (LV2
  itself, L0-L9) waits for a gate: Ildaeil hosting the finish-line plugins
  first. Gate result (2026-10-16, `plans/20261016.IldaeilGate.md`):
  partly. Inside Ildaeil 1.3 the Guitarix, GxPlugins, x42 and AVLDrums
  plugins sound, keep state and dock their editors, but Ildaeil exposes no
  parameters (no automation), its plugin list is empty here without the
  system `carla` package (and always for instruments: 1.3 drops plugins
  without an audio input), Zyn's editor stays black and Yoshimi crashes the
  app on teardown. Decided (Bram, 2026-10-16): chapter 2 is not built; LV2
  plugins are used inside Ildaeil ("no need to automate LV2 plugins").
  No system Carla needed (Bram chose this over installing `carla`): Ildaeil's
  binaries get their bundle directory from `clap_entry.init` instead of their
  own file (`clap_host/library.rs`'s `init_path`, a named exception to the
  spec), so Ildaeil uses the Carla tools its `Ildaeil.clap/` folder ships,
  which a Web-tab install places whole; `clap_host/ildaeil_tests.rs`'s
  ignored `ildaeil_uses_its_own_carla_tools` checks it on the gate's
  unpacked copy (its own binary path, 247 LV2 plugins listed by its
  `carla-discovery-native`, no `/usr/lib/carla`). The instrument list stays
  empty in 1.3 whatever the path. E9 shipped (2026-10-16): `plugin_source.rs` (see "Plugin
  hosting"); the project schema's per-format `InstrumentData`/
  `EffectSlotData` variants became one `PluginData` with a tagged
  `PluginSourceData`. Choices: restoring stays part of loading (not a
  `NativeGui::restore_state`), since VST3 restores inside its bring-up; a
  state the plugin takes now wins over the saved params for VST3 as it
  did for CLAP (VST3 used to apply the params on top), and a refused
  CLAP state is now reported as VST3's was. F1 shipped (2026-10-16):
  `plugin_format.rs` (see "Plugin hosting"); the catalogue's `Format`
  became the registry's `PluginFormat` (records still say "Clap"/"Vst3").
  Choices: `AnyPluginInfo` became a trait object rather than an enum
  with one dispatch arm, so a format's scan record answers for itself;
  `PluginKey` became a struct of format and canonical id; the facts line
  takes name and vendor from the scan, then the catalogue (a VST3 now
  shows its class name); the probe child still picks the format by
  extension. F4 shipped (2026-10-16): every format's scan also returns the
  files it could not load, listed greyed under the Browser's "Hidden" with
  the reason on hover (see "UI layout"). Choices: both tabs list them (a
  failed file says nothing of what it holds); a quarantined web install is
  listed there too, with the Web tab's Try again named in its reason; the
  scans no longer log a skipped file (the Browser says it); a separate
  list beside `available_plugins`, not an `AnyPluginInfo` variant, so no
  picker, drop or key path has to filter it out. F5 shipped (2026-10-16):
  the files a plugin's state names are copied into the project on save
  and named relative to it (`plugin_files.rs`, see "Project file format").
  Choices: the hook is a scope the plugin's own state save and load call
  into (LV2's `state:mapPath` shape), not a rewrite of a saved
  `SavedPluginState`, since only the plugin can read its state; CLAP gets
  it through this host's own `com.slimphonic.state-paths` extension, so
  only the bundled Drum Kit uses it (its binary rebuilt); the Sampler
  needed nothing (its file is the host's `sample_path`, sent as raw PCM);
  the live plugin keeps naming the original path, so a later save copies
  again only if the file changed (`copy_into_samples` compares contents)
  and the session remembers each copy (`SlimphonicApp::
  plugin_file_copies`): once the original is deleted, a save names the
  copy and a samples cleanup keeps it; a file inside the project keeps its relative name even while
  missing. Known gap: renaming a sample file or folder in the Browser
  updates `sample_path` and the library clips but not a Drum Kit pad
  pointing at it. **Chapter 1 is complete**; chapter 2 (LV2) waits for
  its Ildaeil gate, and its L5 maps `state:mapPath` onto
  `plugin_files::abstract_path`/`absolute_path`.
- **E./H. Collaboration** — research only: shared-folder sync with
  ULIDs, per-unit files, advisory lock files and conflict prompts. No
  code.
- **20261129. Collaboration, stage B (format)** — `project.json` is gone: a song is
  `song.json`, `master/master.json`, `tracks/<id>/{sound,lane}.json`, `clips/<id>.json`
  (`project/pieces.rs`), Save writes only the pieces whose bytes changed, Load joins them
  (a track needs both halves; a deleted one is a `"deleted": true` tombstone; an old
  `project.json` folder is refused untouched). B4: the per-machine part is a side file under `settings::state_dir()/projects/<project id>/`,
  keyed by the project id and a hash of the folder's path (`pieces::machine_file`), never in the song folder or its versions.
  B5: the same key names a machine folder (`pieces::machine_folder`, side file beside it) holding `frozen/` and `takes/`: frozen audio and the take still recording live there; `complete_take` (and crash recovery) moves a finished take into `samples/` under its content name through `store_sample`. A `frozen/` in a song folder is ignored. B5f: a finishing take is hashed in the machine folder, the marker names its final `samples/` path (`TakeEntry::final_path`), then it moves, then the placement's id goes into the marker (`instance_id`); recovery looks at exactly those two places and places a take unless its own placement is in the project. An empty or missing take leaves no marker entry. A clip left in a machine `takes/` folder by a failed move is moved into `samples/` by the next Manual save. B5g: a failed Save As puts the session back as one (`SaveAsRollback`: library and instrument sample paths, plugin file copies, the freeze folder) and Save As always copies frozen audio; a stranded machine take is copied in, never moved; recovery acts only on a file directly in this song's `takes/` and a final path directly in its `samples/`, keeps a take whose header says 0 frames but has audio behind it (nothing repairs a header after a crash), and places a take whose move fails from the machine folder; a finished take moves `Synced`; the machine key resolves symlinks of the nearest existing ancestor. Open: machine folders of songs that no longer exist are not pruned.
  Plugin-state, `.mid` and sample names were as before in that unit (B23b below changes them). The project id lives in `SaveState::project_id`. `revision` is no
  longer saved or kept. Review round: Save tombstones only pieces the session had (`AutosaveState::live`), Revert forgets the write cache first.
- **20261009. Web plugin catalogue** — the Browser's Web tab: a curated
  catalogue of free plugins, installed into the user's own
  `~/.clap`/`~/.vst3` on their behalf (no root). **We link, never
  redistribute**: every entry names its licence (and source, when open) and points at
  the upstream release asset; an entry we may not fetch (Vital: download
  needs an account and the licence forbids redistribution; Vitalium: no
  binary release, distro packages only) is the generic `manual-link`
  kind, one "open the page" button plus a distro hint. Decisions (Bram,
  2026-10-09): editor's picks first with a "Show all" toggle; CLAP only
  when an archive holds both formats, VST3 only for VST3-only plugins
  (Geonkick, RipplerX, FILT-R, the ZL plugins); Cardinal (1.1 GB, a
  confirm step above 200 MB) and Shortcircuit XT (experimental) listed
  with warnings; LSP listed, installs through `7z`; the CLAP scan reads
  `*.clap/` bundle directories (Cardinal, Ildaeil); no runtime refresh
  in v1; the data lives in a separate public repo,
  `github.com/bramvandriel/slimphonic-catalog` (`linux.json`, the
  per-plugin `overlay/`, a dated Open Audio Stack snapshot in `oas/`,
  `tools/catalog_refresh.py`), seeded from the CC0 Open Audio Stack
  registry. Safety, in one paragraph: the download is killed past its
  declared size, the sha256 is checked before anything is read, the
  archive is listed first and only matched members are extracted (a
  64x expansion cap, a 100 000-member cap), no symlinks survive, every
  hit is loaded in a child process (`SLIMPHONIC_PROBE`) before it
  reaches the plugin folder, a crash while loading in-process leaves a
  quarantine marker, a path the entry did not record is never replaced,
  and files move by rename (a mapped library is never overwritten).
  GitHub now redirects release assets to `release-assets.
  githubusercontent.com`, allowed beside `objects.`. C13 shipped
  2026-10-18: a minisign-signed runtime refresh (`web_catalog/refresh.rs`,
  `minisign-verify` 0.3.0) checks the catalogue repo's raw `linux.json`
  + `.minisig` once a day when the Web tab opens, takes it only if the
  signature verifies against Bram's key (97C258F2D52E3872, secret half
  offline), it passes `validate`, its `min_app_version` fits and its
  `generated_at` is newer; caches it and re-verifies the cache on every
  start. No signature published is quiet; any refusal is one Status bar
  line. Deferred: sending the corrections in the repo's `upstream/` to
  Open Audio Stack (no PRs yet, the token cannot fork); Windows/macOS
  manifests; root installs through PackageKit. Known quirks: DPF-Plugins'
  three plugins share MVerb's id; Six Sines' and Shortcircuit XT's VST3
  crash in the probe, so only their CLAP is listed; the "installed by
  your system" refusal depends on the ids the probe recorded (present
  for all 32 entries now; 43 entries since 2026-10-10: K1 added eleven
  from awesome-linux-clap-list, SpectMorph is experimental, and the OAS
  registry is stale on Actuate and Floe, which are on the upstream list; 45 since 2026-10-11: Sunset Circuits, and The Usual Suspects as a `manual-link` since it needs ROMs from the user's own hardware; Firefly Synth 2 added 2026-10-12 once this host offered `clap.posix-fd-support` (its editor calls it without checking; its binary sits in `Contents/x86_64-linux/` of the `.clap` bundle). Four visibility tiers since 2026-10-10 (`plans/20261010.PluginTiers.md`): Editor's pick,
Default, Hidden by user (`settings.json` `hidden_plugins`) and Hidden by the Editor (the
catalogue's top-level `hidden` list, generated from `hidden.json` in the catalogue repo:
30 LADSPA plugins from caps and TAP at first); the user's `unhidden_plugins` overrides an
Editor hide. Listing only, via `PluginPrefs::hidden_by`/`visible_plugins`/`partition_hidden`.
Added the same evening: a `manual-link` entry
  whose ids are scanned is `EntryStatus::InstalledByUser` (shows the
  version, no Open button; Vital), and the label for a plugin from the
  system's folders reads "system-installed". Any installed entry drags
  from its Web row (`begin_plugin_drag`, CLAP preferred; the row drags
  the first scanned plugin); an entry with several plugins (Surge XT,
  Dragonfly, DPF, LSP) shows one draggable chip per plugin under its
  selected row, not in the inspector, because a drag cannot start in a
  secondary OS viewport (X11 grab). A glob hit that is a bundle
  directory (`ProM.clap/`) is extracted by its directory member alone
  (`archive::extract_members`; its thousands of inner files, some with
  `[ ]` in their names, are still inspected by `safe_members` and
  checked after extraction) instead of by file names the tool would
  refuse as wildcards. The probe re-executes `/proc/self/exe`
  (`web_catalog/probe.rs`), not `current_exe()`, which reads "(deleted)"
  once a rebuild replaces the running binary and made a live install
  fail. **Free closed source (2026-10-12, Bram):** the open-source-only rule is replaced by
  this policy: free closed-source plugins (freeware, donationware) may be listed, marked by
  `license.kind` `free-closed-source` (no `source`), shown with a "closed source" badge in
  the picks and in their own "Free (closed source)" group under "Show all", the inspector
  saying "Free, closed source; downloaded from <vendor> (<host>)". One-click install only
  where the vendor offers a direct download (`install.kind` `vendor-download`, the same
  pipeline and checks), else `manual-link`; vendor hosts are exact names in
  `VENDOR_ASSET_HOSTS` (GitHub's in `GITHUB_ASSET_HOSTS`, each kind held to its own list)
  (`tal-software.com`, `dl.u-he.com` and the hosts its
  downloads redirect to, `uhe-dl.b-cdn.net` and `u-he.com`; `www.auburnsounds.com`). The first batch: TAL's free
  set (NoiseMaker, Filter-2, Reverb-4, Chorus-LX, Vocoder, Bitcrusher; unversioned URLs, so
  `rolling_tag`), MT Power DrumKit 2 (VST3, donationware with a nag screen, so not a pick)
  and u-he's Triple Cheese, Zebralette 3 and Podolski (picks; Triple Cheese and Podolski
  ship no CLAP on Linux, so their VST3 goes in). u-he's tarballs hold the library inside a
  data folder and an `install.sh` that copies to `~/.u-he/<Name>` and symlinks the library
  into the plugin folders: `InstallTo::UHeData` does the copy itself, never the script,
  never a link. The u-he plugins also exposed three VST3 host bugs, fixed with them: the
  scan initialised a component with a null host context, the warm-up block passed null
  parameter and event lists and every block a null `inputs` when no input bus is counted,
  and `Event` was 56 bytes where the SDK's is 48, so `getEvent` overran the plugin's own
  event (crash on the first note). Flechtwerk stays out (Bram). MT Power DrumKit 2
  was removed on 2026-10-17 (silent in every headless check and in the app, Bram), and its
  host `cdn1.resources.manda-audio.com` with it. Graillon 3 (Auburn Sounds' free edition, 2026-10-12, not a pick): a direct,
  versioned zip from `www.auburnsounds.com`; its CLAP is an effect (`audio-effect`,
  `pitch-correction`); its VST3 has an event input but, since V10 classifies by
  sub-category, should list under Effects too (not installed here to check); its MIDI-driven correction waits for MIDI into effects.
- **20261018. Standard widgets, panes and the wrapper bar** (Bram, during the Compressor
  work; `plans/done/20261017.SimpleCompressor.md`, `plans/done/20261018.SamplerRecorderPanes.md`)
  — every standard panel widget is active or inactive (`widgets::widget_state_scope`,
  `titled_pane_in_state`): inactive is a bypassed effect slot's look (`inactive_look`, shared
  with `slot_look`), never egui's disabled fade. The standard pill for a button or toggle is
  borderless (`button_pill`, `toggle_pill`, the Triadic's Off/FM/AM/RM look); every Slim effect,
  the Drum Kit, Luthier and Schrittmacher use it (the bordered pill is left only in Export).
  An effect's editor window takes its owner's accent (the track's colour, Master's selection
  accent). The Sampler (Envelope | Pitch | Output above the waveform, Sample | Loop | Stretch
  below, Browse for Sample) and the Recorder (Record | Punch | Capture, Edit | Take | Slice |
  Send) are titled panes measured from their own layout. The wrapper bar gained a per-plugin
  Plugin-scale pill (Auto/100/125/150 %, app setting) and a keyboard pill (selected = typing
  into the plugin, on instrument and effect wrappers, per plugin), lost the preset path field
  (`clap.preset-load` kept), and draws every popup and hover text above a docked native GUI in
  an always-on-top overlay (`ui/wrapper_overlay.rs`; the header knob's boxes inside the bar).
  VST3 plugins sleep like CLAP ones (`vst3_host/sleep.rs`; never `setProcessing(false)`; an
  infinite tail or an event output never sleeps), and every format waits 1.0 s of quiet. A
  non-resizable VST3 view that asked for a size before attach gets one `onSize` after it
  (RipplerX). Smoke runs hold a machine-wide lock and only the managing session runs them.
- **20261018. MIDI recording, devices and controller links**
  (`plans/20261018.MidiRecording.md`) — Bram's ask: record MIDI, use several
  MIDI devices at once, and link a hardware knob to a parameter and record its
  moves as automation. Research verdicts: always-on retrospective capture is
  the most praised recording feature anywhere (kept for later), and the least
  fiddly start is recording onto the selected track without arming (Logic);
  Cubase's per-port "include in All MIDI Inputs" flag shaped the claims, and
  FL's "link the last tweaked" is the one Bram likes for knobs.
  Decided: the focus track records, no arm button, and the first event
  instantiates the clip; the loop overdubs while only MIDI records and the
  transport stops wrapping once audio does (changed 2026-12-13: a recording of either kind loops over a range it began before the end of, and never otherwise); bounds round to bars; the take is
  placed and stays; every unlinked controller goes to clip lanes; several
  devices share a pool that follows the focus, and a track may claim a device
  (once `<Device> all/keys/pads`) from the wrapper bar's "Claim MIDI"; linking
  is "link the last tweaked" (Ctrl+L at once, the Link button opens the
  dialog), 1-to-N, saved, undoable; automation is Latch onto a Linked
  Automation Track, replacing the span; a linked CC is never also raw CC;
  absolute encoders jump and relative encoders are read as relative; no
  quantize on input; the armed pulse and growing take box are the only
  indicators (no record dot). Shipped, one unit each: R1 the capture queue
  (`LiveSource`, `CapturedEvent`, `BlockCapture`), `set_take_flags` and the
  no-wrap rule; R2 MIDI takes (`midi_take.rs`, `app_midi_record.rs`); R3 the
  pulse and take box for both media, "Record now", "Overdub"; D1 the
  multi-device `MidiManager` (registry, held table, hotplug poll, device list);
  D2 claims and the pure `route` over a per-frame `LiveRoutes`; M1a the links
  model and the MIDI-thread divert; M1b the Link button, Status bar readout,
  Links dialog and knob dot; M2 Latch recording of linked knobs with
  `automation::record_points`/`replace_span`; R4 the docs (`docs/session-model.md`
  "Live input", "Takes", "Controller links").
  Removed (Bram 2026-11-28): the name menu's "Record now" for MIDI
  (`record_midi_now`, `Takes::midi_record_now`, `start_transport_for_recording`):
  the Record button and arming are the one way to record.
  Deviations worth remembering: a track claiming a connected device records
  without the focus (it would otherwise play unrecorded); later-pass-wins is
  pass detection in `record_points` (a drop in the sample beat), not a stable
  sort; inactive links are not saved; the Link button always opens the dialog
  (it manages existing links too); a focus change never ends a MIDI take;
  a recorded parameter returns to its pre-take value at Stop; only a present
  device yields a claim route, so an absent claimed device means silence, not
  the pool; the claim list closes on every pick. Deferred: retrospective
  capture (C1), Replace mode (O1), the Focus bank and right-click link (M3),
  pad-channel learn (D3), device identity by USB path for identical twins
  (D4), count-in pickups (R5), a multi-select overlay for the claim list,
  `midi_sync` on the registry, and
  `next_index` being max+1, which lets a forgotten highest-index device's index
  be reused.
  W11 (2026-10-23) removed the keys/pads halves.
  Wilco unit W3 later revised the 30 s pending expiry (none now), Relink
  (removed), the mode combo (text with a right-click override) and the Link
  placement (links first, "Add new link" last).

- **20261024. Window management: one editor stays open** (Bram's redesign,
  approved 2026-10-24). At most one editor window is open, of any kind
  (plugin instrument or effect editor, piano roll, automation editor); it stays
  open until a second one is opened, and nothing else closes it behind the
  user's back; Escape always closes it; the user's own move, hide and close
  stay. One `EditorWindow` enum (`editor_window.rs`) serves the policy and the
  window placement; one `open_editor` opens every kind. Removed: the
  click-in-the-Tracks-pane close, the main-window focus rising edge that
  closed piano rolls, `editor_opened_this_frame`. Two calls of Bram's: starting
  an export still closes the open editor; a focused native plugin GUI keeps
  Escape for itself. Supersedes the 2026-10-11 one-editor-window policy's
  click-to-close. Consequence: opening any editor (adding an automation lane
  inside a piano roll included) closes the open one, and a still-empty new
  clip discards itself then, as on any close (a clip with automation lanes is
  not empty).

- **20261024. Six Sines investigation: silence sleep, scratch memory, host-call
  counters** (approved by Bram, 2026-10-24). Six Sines answers `CONTINUE` forever
  and rendered ~100 us of silence per 256-frame block. An instrument with a plain
  `CONTINUE`, no held note and no event for `QUIET_SECONDS` of quiet output now
  sleeps as after `CONTINUE_IF_NOT_QUIET` (a departure from the CLAP contract:
  free-running state stops while asleep; the "May be put to sleep" switch is the
  escape hatch; effects unchanged). `bench_idle_sleep` on Six Sines, balanced power
  profile: 98 us idle block before, 9-11 us after (the rest is the per-block scan of
  every parameter's pending state, which a sleeping plugin still pays) and 0.37 us
  once the mirror got a dirty flag (writers raise it through a hook in `AtomicF32`,
  a 128-block full scan is the net; mix_callback unchanged); forbidden-sleep stays
  82-100 us. Also served:
  `clap.scratch-memory/1` (dropped again on 2026-10-29: a draft extension) and per-instance counters of `request_flush`, `request_callback`,
  `request_restart`, `params.rescan` and `request_process`, shown as rates in the
  wrapper's facts line while non-zero.

- **20261024. Per-note expressions** (`plans/20261024.NoteExpressions.md`) —
  Bram's scope: build the foundation, with one value per note for pan, tuning,
  pressure and release velocity; a curve per note later, so the model allows
  points over the note's length; neutral defaults, since most users never look
  at these (a default stores and sends nothing). Shipped: N1 model, SMF
  release velocity, project file and CLAP playback (0098163), N2 the piano
  roll's five-lane bottom pane (a02767f), N3 this entry and the docs. Deviations
  from the plan's build log: the saver names notes by the id they get after a
  reload (the loader numbers the `.mid`'s notes in `midi_file::order_key`
  order, not the session ids); expression events carry `note_id` -1, as the
  note-ons do; the release velocity on the wire is 64 by default where 0 was sent
  before (a live key's note-off still sends 0); generator clips save no expressions;
  pressure and release snap to 1/127 regardless of the precision modifier.
  Out of scope: curves per note, the other CLAP expression kinds (volume,
  vibrato, expression, brightness), VST3 note expression, SMF export of
  expressions, recording expressions from MPE controllers.
- **20261025. Slim Groovebox** (`plans/20261025.SlimGroovebox.md`, built as U0 to U8
  on 2026-10-25) — Bram's ask: a drum step sequencer as one instrument, the Drum Kit's
  sound with Schrittmacher steps. Built as the "sketch" model: the Drum Kit's engine under
  a second descriptor (`com.slimphonic.groovebox` in `drumkit.clap`, kits shared under
  the Drum Kit's preset id) plus a host-side pattern on `Track::groovebox`
  (`midi_generator/groovebox.rs`), present exactly while the instrument is the Groovebox,
  in every undo checkpoint and `project.json`. Up to 16 rows (row i = pad note 36 + i),
  four slots A..D of step settings, one plugin-wide Length in sixteenths from the meter's
  list, every step a sixteenth (a per-row step duration was built and removed on Bram's
  first try: "no need for that in this tool"); the pattern is exactly Length × 1/16 (D2:
  nothing rings past the end). Steps carry velocity, pitch (a Tuning expression)
  and pan (a Pan expression), which the Drum Kit plays per hit (U2b) and `.mid` files
  carry as MPE (U2c, its own entry). The panel (`ui/groovebox_ui.rs`): the kit preset bar,
  Length, Clear, the slots and Bake MIDI on top; one Schrittmacher-high row per pad
  (pad two cells wide, Vol/Pan/Tune/Choke, the Mode dropdown whose Env opens the envelope
  dialog, Len/Off/Vel, the steps, the row menu); a Plus row that also takes a dropped
  sample onto the next pad; the window refits per rows and Length. Bram's calls: D1a (the
  pattern sounds only during Groovebox Play, never in the song; G1, 2026-11-09: a Groovebox
  with no MIDI plays its slot through the song, `app_groovebox_song.rs`), D3a (Space in the window
  plays it from the bar under the playhead, O1a, through clip play's loop override), D4a
  (the window's Ctrl+Z undoes its newest edit, knob or step: `UndoLanes` orders the
  window's parameter undo and app undo), D5a (the pattern belongs to the instance), O4a
  (removing the last row empties its pad, undo brings the sample back), O6b (Bake MIDI
  makes a library clip "Groovebox A 1"; on first try Bram asked for it placed on the track
  where the pattern sits, the playhead then at its end), O7a (rows grow to the filled pads;
  only grows), a slot picked while playing waits for the wrap, step clicks sound while
  stopped (C1a), the step gestures are fixed (the one exception to the control scheme),
  "when in doubt, make the pads wider". Measured, not as first drawn: the knobs and pills
  did not fit under the preset bar beside a pad, so the pad stands under Init and Load and
  the kit button stretches to the timing block's right edge. A step holds a level, not a
  velocity (Bram's pick A, proportional, 2026-10-25, the Schrittmacher too): it plays at
  level × the row's Vel / 100, capped at 127 (`steps::played_velocity`), so a normal step
  is the row's velocity, an accent 1.27 times it, and turning Vel down makes the whole row
  quieter while every step keeps its colour; a baked clip holds the played velocities.
  Not built: chaining slots, a
  per-row mute or solo (removed from the Schrittmacher too), the pattern in the song.
- **20261025. Per-note tuning and pressure in `.mid` files as MPE** (Groovebox U2c,
  `plans/20261025.SlimGroovebox.md`, 4.0c and 8.1 R5) — Bram's ask: store per-note
  pitch the standard way before anything of our own. A channel pitch bend bends every
  note on its channel, so MPE (MMA RP-053) is the standard for it: plain MIDI 1.0, read
  and written by Bitwig, Live, Logic, Cubase, Reaper and Studio One. Bram's calls: MPE
  (M1a), the `.mid` as the source for Tuning and Pressure (M2a, S1a), Pan staying in
  `project.json` (S2a: MPE has no per-note pan). Rules: written only when a note has a
  tuning or pressure; every note then on a member channel (round robin, the soonest-free
  shared past fifteen at once); at one tick note-offs, then bends and pressures, then
  note-ons; read by (channel, key), the bend at the note-on, a tuning to the cent, a
  bend past ±12 clamped and one inside a note dropped, each with one warning per file;
  without a configuration message channel bends are not note tunings, as before.
- **20261024. LFO-macher** (`plans/20261024.LfoMacher.md`, built in one go
  as L-pre-a to L4) — Bram's ask: the Schrittmacher's sibling for
  automation, a clip on an Automation track holding an LFO, longer or
  shorter at will, a double-click opens its editor. Decision: the same
  shape as the MIDI generator, a library `AutomationLibraryClip` with
  `generator: Option<LfoGenerator>` (its `points` a flat stub, a render
  cache beside it), not a fourth clip kind: lanes, Groups, undo, save and
  the Browser stay the automation clip's own. `automation/lfo.rs` is pure
  (`render(lfo, bpm, bar_beats, length)`: wave, steps, smooth, fade
  envelope, polarity, clamp, then thinned by a best-first Douglas-Peucker to
  0.5 % of the lane and at most 4096 points); the layering is `lfo.rs` ->
  `AutomationLibraryClip::points_for` -> the two resolvers ->
  `PlacedAutomationTrack::new` (the crossfade ramps) -> audio, which never
  knows a generator exists. Bram's calls (Q1-Q15): beat-synced plus a free Hz
  mode (rendered at the project tempo, re-rendered on a tempo change), repeated
  cycles, Sine / Triangle / Saw up / Saw down / Square / Random hold / Perlin
  / Custom, any Automation lane, Depth in and Depth out with a tension each
  (fixed lengths, so a clip accepts no length under their sum in whole bars),
  Centre + Depth + Bipolar/Up/Down, defaults Sine, 1 bar, 50 %, 50 %, no
  fades, six factory sounds as drawn thumbnails (no Load/Save), the editor
  curve-on-top with an example run (fade-in, two steady cycles at least,
  fade-out) whose fade envelopes drag. Left out on purpose: Delay, Cycles,
  Convert to points, Load/Save, clip-bound lanes (a drop there is refused),
  VST3-style per-voice modulation, relative modulation, a split of a
  generated instance (refused with a Status bar line), a left trim (the left
  edge moves the placement; cycles start at the placement). **Behaviour
  change: overlapping automation clips on one lane now crossfade.** Before, the
  first clip in the lane's Vec won where two overlapped; now each placed clip
  carries `fade_in_beats`/`fade_out_beats` (`automation/blend.rs`, worked out
  on the GUI thread in `PlacedAutomationTrack::new`) and `evaluate_track`
  takes the weighted mean: two clips cross linearly from the earlier one's
  value at the overlap start to the later one's at its end, three to five
  chained clips are continuous at every joint, a clip inside another fades in
  and out over its whole length, clips ending together end on the later one.
  A project that overlapped clips sounds different now (smoother). Deviations
  from the plan, all recorded: the template enum is `GeneratorTemplate`
  (`Midi(GeneratorKind)` | `Lfo`) with a `GeneratorTarget`, not a
  `GeneratorKind::Lfo`, so no MIDI path can be handed an LFO; `minimal_length`
  is not a `PlacedClip` method (an instance cannot see its library clip):
  `InstanceDragState::begin` takes the minimum from the caller and
  `classify_press` gets a closure for it, a generated instance's resize state
  loses its content bounds in `ui/tracks/row.rs`; `PlacedAutomationTrack::new`
  did not exist and was added with `with_target` for the multi-target fan-out;
  the clip-bound lane refusal is structural (the piano roll takes no library
  drop; a drop on a non-Automation track gets a Status bar line); the run
  view draws the render's polyline, not `paint_curve`'s per-point dots;
  the free-rate knob needed `format_frequency` to show two decimals below
  10 Hz; the Hz range is 0.01 to 20 on the Frequency taper and the division
  list runs slowest first so a clockwise knob is faster. The Delay's Free/Sync
  pills were sized to their labels first, and its Time knob became
  `widgets::rate_control` (value in, value out, the raw float in egui memory),
  a pinned-size test holding the Delay's look.
  **2026-10-25, Bram's first round.** Rendering: the best-first Douglas-Peucker
  with a 4096-point cap was replaced by a one-pass cone simplifier (no cap below
  2^17): the cap had put a 1/16 sine over 32 bars 1.8 % and a 1/32T one over 16
  bars 5.3 % of the lane off, and the RDP took 45-110 ms for the latter (now
  1.5 ms; `bench_lfo_render`). A cycle starting exactly at the clip's end no
  longer turns the last 1/48 cycle into a slide. The flicker of a dragged edge was
  the lane falling back to the stub at a length not rendered yet, plus a 25-vertex
  shape per segment: `points_for` now renders on demand and returns a shared
  `Arc`, placed clips keep clip-relative points (`origin_beats`), and lanes draw
  `curve_polyline`. The natural length is stored at creation and edits, not
  re-derived each frame, so a meter change moves no placement. Editor (Bram's
  calls): no undo buttons (keys only); thumbnails as wide as the run view; Pulse
  width, Smooth, Steps and New seed off the panel, Invert gone (2026-10-26) (a Random hold/Perlin
  click draws a new seed; the three knobs' code kept); the Custom curve only for
  Custom; all panes one height; Sync over Rate and Free over Phase; the polarity
  pills stacked beside Centre and Depth (stacked under them, Level became the
  tallest pane); Fade in/Fade out rows of an AHDSR-style knob, 0-8 bars in eighths,
  with the tension on top; the run view's middle line bright, a moved baseline
  fainter, cycle lines in the grid's grey, and Down's fade envelope on its moving
  bottom. **Second round, same day:** the Shape pane keeps the Custom curve's room
  for every shape (no height change on Custom); the pane row ends exactly at the
  example run's right edge (the Fade pane takes the rest, its knobs flush right),
  won by Shape pills at the label plus 4 px a side, Sync/Free at `pill_width_tight`
  with each Rate column its own knob's width, and the polarity pills back under
  Centre and Depth in a pane as wide as Rate. The fade tension runs the other way
  (positive swells early), the envelope drag and the Fade-in swell preset with it.
- **20261024. Cables carry MIDI** (`plans/20261024.MidiRoutes.md`, v3, built
  in one go as R1a to R5) — Bram's ask: a vocoder (audio in plus MIDI in)
  hosted as an effect. Decisions (Bram): one route, one rope, all signals
  (no MIDI flag on routes, no second rope); the receiver picks, through a
  "MIDI in" dropdown on the wrapper bar of an effect whose plugin declares a
  note input (CLAP note-ports, VST3 active event bus), the Sidechain
  dropdown's twin; instruments are not offered MIDI from ropes in the
  interface (the code does not block it); only Instrument tracks are
  sources in v1; hardware MIDI out is a later plan. Shape: `SlotSource {
  id, cleared }` with `EffectSlot::sidechain` and `::midi` through undo,
  fingerprint, deletion and the project file (`midi_source_track_id`); a
  MIDI pick lives only with its rope (`sync_midi_inputs` on `stage_routes`
  clears it, flagged so undo restores both); the source track logs its
  notes per block (`note_log.rs`: `TapEvent`, the `RecordingSink`
  decorator over `Instrument`, `TrackHandle::note_out`, written only while
  `note_listeners > 0`, even with no instrument or a missed lock);
  `Effect::set_notes` is a pre-call, no trait sweep. **The alignment rule
  (mandatory):** a receiving slot delays the notes by exactly its own
  `slot_late`, the number the chain shifts `set_transport` by and aligns the
  sidechain to, through a preallocated cross-block queue (`note_input.rs`),
  so audio, sidechain and notes coincide however long the chains are; a
  Stop, seek, panic, source or latency change, bypass or a muted, unlistened
  or unrouted source empties the queue and ends held notes with note-offs.
  Counted overflow: `midi_events_dropped` (dropout popup and `[smoke]`).
  Deviations from the plan: held notes use the existing
  `plugin_sleep::HeldNotes` (given `drain`/`is_held`), tracked at the slot
  (`NoteInput`) for the note-offs and again in each plugin half for the
  sleep rules, not a new type in `clap_host/note_events.rs`, which holds the
  shared conversions only; `copy_note_log` is a `TrackHandle` method (the
  audio.rs wrapper adds the route, mute and listener checks); the chain
  gained `process_with_notes` (`process` stays for tests); a note-off whose
  note a flush already ended is not sent; `has_note_port` reaches the slot
  through `NativeGui::has_note_input` after a restart rather than a field on
  `RestartReport`; a VST3 effect gets notes only (no CC, bend or
  expression); `SlotInput` names the kind for `add_slot_route` and the
  picker. A missed instrument lock with a listened track no longer defers
  that block's clip notes to a catch-up onset: the instrument loses them,
  the log keeps them. Prepared for later, not built: the **MIDI send
  track** (a track kind whose name pill opens an output picker, holding MIDI
  clips and automation, ropes in, a Mixer connector only, mute without solo)
  with a timed output thread reading a track's `note_out` the way a slot
  does, stamping entries from the transport's wall-clock mapping with a
  latency offset, notes-off on Stop and panic, and MIDI clock out; nothing
  in the log or queue assumes the reader is an effect slot.
- **20261018. Parallel track graph** (`plans/20261018.ParallelGraph.md`, built as
  U−1 to U4, 2026-10-26/27; `plans/20261017.MultiCore.md` before it concluded that
  voice threading inside a synth is not worth it and a host-side track graph is)
  — the mixer renders tracks that do not depend on each other on the
  `clap.thread-pool` workers, bit for bit the serial mix at every worker count
  (the summation order is kept, lesson 24 in `src/audio/CLAUDE.md`). Order of
  work: a muted sidechain tap made silent (U−1), measurements (U0: wake p99
  350 µs on an ordinary thread), the `src/platform/` seam (U1a), a serial
  refactor proven against golden digests (U2), the pool's task-graph runner (U1)
  with a `loom` model of its hand-out (U1b) and the stream's `WorkerContext`,
  real-time workers only, `SIGXCPU` demotion (U1c), the executor (U3a), the
  Threads Off · Auto setting in the CPU popup with its readouts (U3b; gate:
  `bench_heavy_synths` 2.75x at 64 frames, 2.81x at 256), "Keep on one core" per
  plugin on the Generic tab (U3c), and the contention back-off (U4: late wakes,
  PSI `some avg10` above 20 %). Bram's choices: Off · Auto only, no core
  pinning, at least one core free, Export always serial, the setting in the CPU
  popup as two buttons. After his live check (2026-10-27: 5 of 6 cores, far
  fewer overruns, no audible glitches) the default became Auto and the formula
  less prudent: target 25 % of the block instead of 40 %, one spare thread past
  the heaviest-chain bound (a greedy schedule over p threads only promises
  total / p + the longest chain), and a worker given back after a second of
  calmer audio instead of eight chunks. Deviations from the plan: one
  `run_dag` per chunk instead of a session opened before the automation (no
  pre-wake overlap); the cap by chain count rounds up and gets the spare; a
  user's "Keep on one core" is a list (unchecking removes the row), so a plugin
  on the built-in list cannot be released. Open: Bram's `stress -c 8` run to
  confirm `PSI_BACKOFF_AVG10`.
  Fix 2026-10-28 (`2788f9bb`): only the real-time workers are invited, and live
  they can be the last slots (5 and 6 of 6), but `GraphScratch::run` sized only
  slots 0..=k, so a track rendered there came out empty and Master skipped it,
  heard as tracks taking turns in Auto. Every slot's scratch is now sized. Tests
  missed it because every test worker was real-time, so the invited ones were
  always 1..=k; one now leaves the first workers out.
- **20261027. Render-ahead: decided against** (`plans/done/20261027.RenderAhead.md`,
  U6 of the parallel graph) — rendering tracks without live input ahead of the
  playhead (Reaper's anticipative FX, Cubase's ASIO-Guard) was planned, answered
  by Bram, reviewed five times and not built (Bram, 2026-10-27). Live, Bitwig,
  FL Studio, Pro Tools and Ardour play smoothly without it; it only absorbs
  in-app work peaks during playback (nothing for xruns from outside the app),
  its users toggle it off for late knobs, plugins with their own input and
  displays ahead of the playhead, and building it safely means a second engine
  clock and two handover protocols on the audio path. Instead, if overruns
  remain: the worker count from the busiest recent blocks, freezing a track, an
  optional safety buffer while nothing is live, the performance power profile
  while playing; a cause log of each overrun (the plan's R0) to choose among
  them. The plan file keeps the research, the complaints and the review findings.
- **20261027. Licensing** (no plan; Bram's decision of 2026-10-27). The app is
  GPL-3.0-or-later (root `LICENSE`): a full DAW is what a closed fork would take,
  and Steinberg's ASIO SDK (GPLv3 or proprietary since 2025-10) and Ableton Link
  (GPLv2+) then fit a Windows or Link build without a separate licence. The
  building blocks (`crates/*`, `plugins/*`, `tools/clap_gui_probe`) are
  `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`, symlinked into each),
  reusable anywhere; they never take code from the app. GPLv2 was ruled out: it
  cannot combine with the Apache-2.0 dependencies (cpal) or the ASIO SDK. The VST3
  SDK is MIT since 3.8 (`crates/vst3_abi/LICENSE-STEINBERG-VST3`); the CLAP headers'
  notice is `crates/clap_abi/LICENSE-CLAP`. The dependency tree is permissive plus
  symphonia's MPL-2.0, both GPL-compatible.
- **20261027. Smooth playback: cause log, freeze and bake**
  (`plans/20261027.SmoothPlayback.md` v4.1, built 2026-10-27/28). Overruns in
  Bram's sessions had unknown causes (our own work or the system outside), so the
  plan measured first and added the cheaper measures after: a chain switch, a way
  to take a heavy track out of the callback for good, and a log to choose among
  the rest. Built in Bram's order (C0, S0, S2), one unit per commit:
  - **C0** (`c221c57a`, `6b1607e1`, power symbol `fe55d475`): a power toggle in
    the MIDI and audio effects heading switches the whole chain off and on, saved with
    the project, kept by undo checkpoints, not an undo step itself (like a slot's
    Bypass). The gate is per slot (off slots still get parameters and note
    suspends) and `EffectChain::skip_block()` is shared with the frozen player;
    turning the chain on publishes its pending reset with Release.
  - **Cause log, S0a1** (`35151aad`): `SLIMPHONIC_COST_LOG` writes a CSV row per
    rendered chunk and a per-track cost CSV, through two preallocated rings
    (a new `rt_handoff::SpscQueue`) drained by a normal-priority thread, allocated
    only with the switch set. **S0b** (`5fdd47f8`): an `xruns` column and a
    one-page report (heard or not, cause class, which track is worth freezing,
    S1/S3 what-ifs) read by the `cost_log_report` test.
  - **S2a track render** (`8c8cea96`): `render_track` gets `Dry` and `Wet` stem
    taps, each trimmed by its own lateness, plus a beat-line crop, so one track's
    signal renders to a song-aligned float WAV. **S2b frozen player**
    (`901f8040`): a track plays a buffer at its tap instead of its plugins, with
    latency 0 for what the file replaces and a clean way back. Plugin sleep stays
    on during a track render (the ring-out ends at -96 dBFS, far above its
    threshold).
  - **Freeze, S2c1-S2c4** (`faaa8abc`, `1a9b18bc`, `b7422f99`, `8cc4d585`,
    `ad72c8b4`): Freeze and Freeze with effects in the track menu, a modal render
    with Cancel and an edit generation, a decode cache undo reads, a project-file
    block validated on load (a bad file loads the track unfrozen with a warning;
    frozen WAVs decode synchronously inside `load_guarded`). Locks (S2c2): clips,
    editors, arming, claims and input knobs are locked, a snowflake shows in the
    name and in the chain toggle's place. Out of date (S2c3): a per-input
    `FreezeDigest` kept in memory only (a saved hash would break on a toolchain
    change and mark every track stale on reopen), `stale` saved and sticky until
    Refreeze or Unfreeze; the track keeps playing, is marked with a warning-coloured
    snowflake and the menu offers Refreeze, which like the first freeze leaves a
    wet track's chain switch alone. Lifecycle (S2c4): saves bring frozen audio
    into the project's `frozen/` folder, Freeze and Unfreeze act on the whole
    selection in one render and one undo step, a Status-bar warning above 1 GB
    and no cap.
  - **Bake, S2d1-S2d2** (`50a80d57`, `e7701eaf`, `3f6418e2`): a track's sound
    becomes a sample clip for good, dry or wet, replacing the track in place in
    one undo step (MIDI clips leave the lane but stay in the library; no un-bake
    after a reopen). A bake that would cut a connection (`BakeCasualty`: MIDI
    routes, device claims, controller links, automation targets on the removed
    plugins) asks first, lists each in plain words, asks again if the list grew
    during the render, removes the rendered files on Cancel and, on Continue,
    cleans up in the same undo step. The keyboard playing a track is no casualty.
    Bake audio takes Instrument tracks; Bake audio + effects also takes Sample and
    Recording tracks.
  - **Not built, and why:** S1 (one worker kept awake through a heavy song), S3
    (safety periods), S0a2/S0a3 (serial-reason counts, join wait, system context)
    and S0c (heard events and the latched light in the CPU popup) all wait for
    Bram's cause logs from heavy sessions; the report decides which are needed.
    S4 is the docs unit.
- **20261027. Clip player, fades, clip gain, crossfades**
  (`plans/20261027.ClipPlayerAndMissingPlugins.md` Part A, with the review
  findings R and Bram's answers; built 2026-10-28 as CP1-CP4). A Sample or
  Recording track used to play through a hidden Sampler fed notes, which could not
  fade, crossfade or gain a clip and let stacked takes play doubled. Decisions:
  - **D1 top wins, both kept:** where clips overlap the top one plays, the covered
    one stays on the lane (non-destructive) and is silent except inside a
    crossfade; layering is two tracks. **D2:** the stacking order is the order of
    `Track::sample_instances`, later on top; a fade or gain edit does not reorder.
  - **D3-D5 crossfade:** a clip below plays the complement of the envelope of each
    clip above, its weight its own envelope times those. Bram's mix (R8): equal
    power for overlap-length crossfades, equal gain for the 10 ms punch-in ones
    (usually takes of one performance); `resolve_clips` tags each crossfade with
    its law. A partial overlap crossfades over the whole overlap (REAPER/FL), a
    punch-in and a full cover behave as in Cubase/Logic. A fade is auto until the
    user drags it (right-click returns it to auto) and is clamped at resolve time,
    so a tempo change never rewrites the stored value. **Superseded 2026-12-15
    (Bram, 2026-12-14: "One cap: 25 % everywhere"):** every handover is the overlap
    of the two clips, at most 25 % of the shorter, always equal power; the 10 ms
    equal-gain punch-in rule is gone (`clip_mix::HANDOVER_SHARE`).
  - **D6 declick:** every edge gets a 3 ms raised-cosine ramp, now the project
    switch "Declick clip edges" (Bram, R8), saved with the project and in the Play
    menu; the discontinuity ramp after a seek stays regardless. **D7:** fade
    lengths in seconds (the audio does not stretch), gain in dB, -96 is silence.
    **D8:** `SCurve` and `Single` with tension through the `curve` crate's law.
    **D9:** no Sampler on Sample and Recording tracks; tune, reverse, loop and
    normalize are the Sampler's.
  - **Built:** CP1 `57c481ec` (data, `curve::fade_gain`, `clip_mix::resolve_clips`,
    Bring to front, read-only fade lines), CP2a `7f212fd9` (the engine plays the
    clips: beats converted per block, one wrap split shared with the frozen
    player, decoding on a worker into one cache shared with freeze), CP2b
    `2eadfc30` (the hidden Sampler removed; an old project's saved Sampler is
    ignored with one warning), CP3 `7ec32613` (fade triangles, tension circle,
    envelope code shared with the LFO editor), CP4 `268bb090` (gain semicircle,
    crossfade complements, covered strip, the declick switch, right-press resets
    and the eraser skipping handles). The crossfade complements and the covered
    strip are gone since 2026-12-15 (see "Overlapping sample clips: the handover,
    the border, layers and the mark").
  - **Complement follows the correlation** (Bram, 2026-12-22): the clip below plays
    `-r g + sqrt(1 - g^2 (1 - r^2))` of the clip above, `r` the measured correlation of the
    two over their overlap (the lower of the channels both sound in, 1/64 steps, first 3 s,
    GUI side, measured on the drop and not during a drag; `r_in` and `r_out` each against the
    clip their fade crosses): equal power for strangers, equal
    gain for a cut clip's halves. One `r` per overlap is accepted; the freeze hash needs no
    `r` as it follows from the hashed sample paths and placements.
  - **One curve per fade** (Bram, 2026-10-31): the S/single shapes and the
    equal-power/equal-gain laws gave way to one value per fade, `curve::sine_fade`
    (a window on one sine wave: sin at +100 %, the steepest S at +-50 %, the line at
    0, the end of a cosine at -100 %), and the clip below follows its mirror in time
    (`sine_fade_mirror`): +100 % is the equal-power crossfade, 0 equal gain, and
    what the lane draws is symmetric and plays. The curve is automatic until dragged
    (a crossfade's is the sine, a plain fade's the line; a punch-in's was the line until 2026-12-15; right-press
    resets it); the project stores `curve` (null = automatic) and ignores an older
    file's `shape`/`tension`, so those fades load automatic. Cost: about 18 ns a
    sample for a fade and its mirror against 7.5 for the old law (`bench_sine_fade`,
    balanced profile), only inside fades; `bench_mix_callback_clips`' crossfade-heavy
    stack 49 us per 256-frame block. 2026-12-21 (Bram: "flat-to-S-to-skewed-S, not very
    intuitive"): the sine window and its time mirror are replaced. The drawn shape is
    `eased(t, -k)` (0 the straight line, down a steep J, up its mirror), what plays is
    `sin(pi/2 * shape)` (`clip_fade_gain`), and the clip below keeps `sqrt(1 - g^2)` for every
    curve, so the drawn line is the border and two unrelated sounds keep a steady level; the
    automatic curve is 0 everywhere (at 0 it is the old +100 % crossfade). Same architecture.
    2026-12-23 (Bram, two fades that touch): the side of their common point picks the triangle,
    and a fade dragged into a manual one pushes it shorter instead of both scaling.
  - **Part B shipped separately** as MP2: a missing plugin keeps its slot and state
    as a placeholder (`missing_plugin.rs`, `app_missing.rs`).
- **20261028. Sampler: simpler, then stretch** (`plans/20261028.Sampler.md`, reviewed
  twice; Part A the simpler panel, Part B stretch, G1 stretch for a clip on a Samples
  track). Bram's calls: the Output Gain knob stays an L knob at the pane's top right;
  Sinc is the goal interpolation and leaves the panel (Generic tab); root detection
  runs only on Detect plus the file's own `smpl` root on load, never on every load
  (changed 2026-10-31, Bram: a load with no root in the file runs the detector and sets
  the root when it is sure, `Detected::is_certain`: 80 % of frames voiced, 90 % of
  those within 50 cents of the median; else the root stays);
  right-click on a piano-strip key sets the root, left-click plays it, a drag glides;
  stretch follows the song tempo from the transport only (no Speed knob); Keep onsets
  is on by default; the play markers snap to grid, zero crossings and onsets, and the
  precision modifier frees a drag. No crop rendering for clips (the edge stays a
  non-destructive trim). Every render reads the decoded original with one ratio, so
  repeated stretches never stack interpolation error; a cache entry is keyed by
  (sample, rate, ratio).
  - **Built, Part A:** A0 `05938b17` (`SincTable`/`SincBank` in `crates/resampling`, one
    bank per Sampler instance). **The default stays Cubic:** the gate (balanced
    profile, 256-frame blocks, 64 voices) wanted Sinc's worst block within 2x of
    Cubic's, and it measured 2050 us against 595 us (median 415 us against 124 us).
    A1 `91e2a630` (panes; `titled_pane_with_switch` puts the power switch in the heading),
    A2a `060b7343` (Play Start/End replace Start Offset; `MarkerSet::clamped`, state v2),
    A2b `05cded51` (markers, the dimmed outside, loop body drag, `marker_snap`),
    A3 `2d01d186` (the piano strip, `widgets::piano_keys` shared with the piano roll),
    A4 `f840f6f9` (`crates/pitch_detect`, YIN, the Detect pill on the decode worker),
    A5 `a11264b8` (`crates/wav_meta`: one RIFF walker, `smpl` and ACID chunks;
    `tempo_estimate` for the bars and tempo readout).
  - **Built, Part B:** B1 `56285080` (`crates/onsets`, spectral flux; it replaced the
    Recorder's RMS detector, whose Sens slider is now 0..1). B2 `ffd5acf8` and
    `2593ed7d` (`crates/stretch`, a port of the design of Signalsmith Stretch (MIT);
    `stretch_offline` keeps each onset's attack unstretched, guarded 10 ms before to
    50 ms after, and returns a `TimeMap` from input to output frames; only the attack
    is ducked, the rest stretches). B3 `a9e4d1de` (Stretch, Sample Tempo and Keep
    Onsets params, state v3; the derive worker bakes the edit-applied sample, stretches
    it from the raw asset and aborts when a newer request waits; loop and markers follow
    the `TimeMap`; `VoicePool::retime` moves sounding voices with a 5 ms fade-in;
    `clap_plugin_support::transport_tempo` is shared with the Delay and Wummsgeber).
    B4 `e407bea1` and `7de53561` (the STRETCH pane, the grid and info strip following the
    sample's own tempo, the RMS core in waveform traces, the `onset_tick` colour).
  - **Built, G1:** G1a `6577d848` (`ClipStretch` Off/ToTempo/ratio on a sample clip,
    the library entry's tempo from ACID or the estimate, "Stretch to song tempo" in the
    clip menu, each (sample, ratio) rendered on the clip decode worker, the nearest
    earlier render playing until the new one lands). G1b `1522c52d` (stretch grips in the
    lower corners: the clip redraws at its new length while dragging, the end snaps to
    the grid, the readout names ratio, tempo and bars, the drop is one undo step; the
    edge still crops). Keep onsets is a switch per clip since 2026-12-27 (`48679e80`, on by
    default); the clip carries no label, its length is the feedback.
  - **Built since:** A0b `bfd4dffd` (the contiguous fast path; Sinc is the default),
    G2 `54a41503` (Keys Keep Tempo, opt-in; kept by Bram on 2026-11-03 and finished in
    `219232a3`, see the 20261029 review fixes entry).
  - **Not built:** slicing, and crop rendering (dropped by Bram).
- **20261101. MPE input and per-note curves** (`plans/20261101.MpeInput.md` v3, reviewed twice;
  Bram answered D1–D5 as recommended; built M1a, M2, M1b, M3, M6, M4a, M4b, M5 2026-11-01..03).
  Shipped: live notes carry their MIDI channel; an MPE switch per device (also set by the
  device's MPE configuration message), member-channel bend, pressure and CC74 become per-note
  Tuning, Pressure and the new Brightness expression, poly aftertouch per-note pressure; Tuning
  ±48 st (Groovebox ±12); a MIDI take records curves (thinned, at most 512 points); the `.mid`
  keeps them as MPE; placed notes play their curve points mid-note, admitted after notes in every
  note queue (`note_input::admit`, `bench_expression_block`); the piano roll draws a note's curve
  in its lane, a drag moves the whole curve (D4), shortening truncates it. Not shipped: VST3 MPE
  (D5), drawing or editing single curve points, curve-aware swing.
  Since 2027-01-02 (Bram): curves live in the note only. The Pressure and Bright lanes and the
  lane's curve code are gone, each curve is a line in the note and is not edited, and changes
  of a note's span crop it (`MidiNote::crop`) where they used to slide or truncate it.
- **20261031. Browser tree and Manage plugins** (Bram's asks, no plan file). The Samples and
  Clips tabs tidied (broom on the Project heading, a Libraries heading); the Instruments and
  Effects tabs became one tree each (Native, Discovered, From web with Editor's picks / All
  other, Hidden), the From web rows drawn by the old Web tab's row code; both tabs end in a
  "Manage plugins" button opening `ui/plugin_manager.rs` (Instruments / Effects, a both-kinds
  entry listed in the two, each
  System-installed / Slimphonic-managed / Not yet installed, details and actions on the
  right). The Web tab was then removed and the Insts tab renamed Instruments (the Browser's
  minimum width 227 to 237 pt for it); a missing plugin's Install opens the dialog on its
  entry. The separate Details window stays for a From web row. What kind of file a path
  names got one home on 2026-11-16, `FileKind` in `src/file_kind.rs` (Audio, Midi, Kit,
  Other by extension, the Audio list being `audio_decode::AUDIO_EXTENSIONS`), after an `.sfz`
  dropped on a plugin window was decoded as a sample; the same day the consistency review
  gained its fourth shape, a concept with no home.
- **20261030. Compartments** (`plans/20261030.Compartments.md` v3, reviewed once; built
  2026-10-30 and 31, one implementer per unit, each a pure move or a compiler-checked regroup,
  test count unchanged). Shipped:
  - **Test modules in their own files** (F0): `ui/tracks.rs` 10,749 to 3,874 lines, and the
    same for `effects_ui.rs`, `file_browser.rs`, `app_project_io.rs`, `app_tracks.rs`,
    `piano_roll.rs`. `src/ui/CLAUDE.md`'s lessons moved to `docs/ui-lessons.md` (D1).
  - **State groups** (S1-S5): `src/app_state/` holds `Takes`, `ComputerKeys`, `Renames`,
    `Dialogs`, `PerfReadouts`, `SaveState`, `IdCounters` (`fresh_*`/`raise_*_past`, today's
    arithmetic kept) and `TracksView`; `SlimphonicApp` 180 to 115 fields. A track's per-frame
    GUI state is `Track::view` (`TrackView`), declared last so the plugin's GUI drops before
    its companion window (Vital's `BadWindow`).
  - **Splits by concept** (F1-F3): `ui/tracks/`, `ui/effects_ui/`, `ui/file_browser/`;
    `tracks.rs` 965, `effects_ui.rs` 433, `file_browser.rs` 437 lines.
  - **Audits read whole files** (`source_audit::production_lines`): before, they stopped at a
    file's first test module and missed about 19,000 production lines; the full read found
    three stock buttons in the Browser (now pills) and three unmarked menu entries.
  - **Guards** (G1): `SlimphonicApp` at most 120 fields, no file past 4,000 lines (two listed
    exceptions), and the two conventions in `CLAUDE.md`.
  Not built, and why (plan section 7): a session-model crate (`Track` still holds the engine
  handle and egui types), converting existing panels to view-in/actions-out, per-group undo
  and save. Follow-up seen: `Track::param_undo` is reset with the view state and could join it.
- **20261029. Review fixes** (`plans/20261029.ReviewFixes.md` v6, from the adversarial
  review `plans/20261029.AdversarialReview.md` of `54a41503`; units U1-U11 built in
  order, one commit each, ritual-clean). Bram's decisions:
  - **D2, unsaved work** (U1a-U1c): a project is unsaved when an undo step was made,
    undone or redone since the save, or a plugin's state changed; no fingerprint of the
    saved data. The audit's missing steps became undo steps: tempo, meter, declick,
    every Mixer knob (one step per gesture, `GestureEdge`/`knob_gesture_edge`), mute,
    chain power, bypass, source picks, drawn cables, a clip rename, CC-lane and
    Automation-target edits, a linked-CC burst; plugin parameters go to the slot's own
    `param_undo`. A freeze goes stale on the edits it missed (`e8b7e354`, `72f4cb44`,
    `f8d1d7c9`, `0c18fa49`, `281b6393`, `64411c7c`, `e4ff8451`).
  - **D3, bad clips** (U2): `project.json` loads the rest and drops the bad clips with a
    report, no backup file; one `placement_from_data` with a `PlacementAudit`. Deviation:
    an id above 2^53 refuses the whole project (`c94c75b5`, `9eed9e1e`).
  - **D13, stretched clips** (U3): silence, then a quick render (`stretch_quick`, about
    10x faster than `stretch_offline`), then the full one, a 3 ms fade at every buffer
    change, the waveform dimmed meanwhile; renders are asked at mouse-up and after a
    150 ms calm otherwise; Export, Freeze and Bake wait up to 30 s; one length rule
    (`clip_mix::stretched_source_secs`) for the lane and the engine (`051f5661`,
    `255b9808`).
  - **D5, scratch memory** (U7a): the host no longer offers the draft
    `clap.scratch-memory`; `is_audio_thread` is true only inside `lock::as_audio_thread`
    (`d87283d0`). Live check of Six Sines, Zebralette 3 and FireflySynth 2 is Bram's;
    the simple single-buffer version returns only if one misbehaves.
  - **D11, thread pool** (U6b): a worker the mixer no longer wants leaves real time,
    plugin pool tasks run only on real-time workers, and a loaded plugin pool keeps one
    real-time worker, Threads Off included (`a4043bbd`).
  - **D12, editor crash marker** (U7c): the plugin loads and plays, its editor opens only
    on Retry (`b33a3de8`).
  - **D7, JACK:** its placeholders are deleted (`a0d98ea4`, U10a); **D8:** the Map-table
    test (`docs_map_tests.rs`) fails for a source file with no Map row or a row naming a
    missing file (U10b).
  - **U11:** the Compressor's makeup is calculated from Threshold, Amount and Knee, with
    an Output knob after Mix (`06f7d9e9`).
  - Also shipped: one admission rule for host event queues (`fc2e2be6`), dropped
    instrument events counted (`81f31bf2`), `ParamEvents` shared by four effects
    (`3c17cf98`), `Stamped` per-track buffers (`a311f1c6`), the Delay's LFO phases
    restored on reset and a shared `MiniCurve` trait (`e74b2298`), a damaged
    `settings.json` kept and never overwritten (`312cea6d`), house widgets in place of
    stock ones (`3dfb8a5f`, `e6d45fec`), the Env dialog's peaks off the GUI thread
    (`0c90a4fb`).
  - **Keys Keep Tempo kept** (D15, Bram 2026-11-03, as Live's Simpler with Warp, Bitwig and
    Logic's Quick Sampler do it); U0, the revert, was cancelled. Built `219232a3`: the release
    anchor is a distance on the voice that `retime` scales, the stretchers are prefaulted and
    share their tables, at most 12 keys stretch at once (`resampling::KEEP_TEMPO_VOICES`, a
    13th takes the oldest's, faded since `4d1d9bc9`), the hover states the 64 ms latency; the
    switch sits in the Keys pane, "Keep tempo" (`185433cd`). **Left open:** PC6 (the Sampler's
    raw PCM cap: `state_load_raw_pcm` still reads any frame count), U3c only if measured. D6,
    `params.rescan(ALL)`, is its own later plan (a data-model change).
    A stretched key is cut-invariant since 2026-11-23: its output bits no longer depend on the host's block cuts (anchored time map in `stretch`).
- **20261029. Online libraries** (`plans/20261029.OnlineLibraries.md`, reviewed by two fresh
  reviewers; section 7 binding; built 2026-10-30, branch `online-libraries`). Splice,
  BandLab and Freesound as their real websites in an editor window, their downloads in
  `~/Samples/Online/<Service>/<yyyy-mm-dd>/` (a folder per day since Bram's 2026-10-30
  test, packs unpacked inside it; a name downloaded again replaces its copy in any earlier
  day folder), listed under "Online libraries" in the Samples tab. Came
  from a Python WebKitGTK prototype Bram tested live (`tools/web_sounds_probe/`).
  - **Decided:** a web child of our own binary (`SLIMPHONIC_WEB`) with GTK 3 and WebKitGTK
    4.1 loaded by dlopen, never in the app process (Bram's D1); the window on the plugin
    wrappers' bar, tab strip and docking (`draw_native_gui_or_fallback` with the child as
    a `PluginGuiAccess`), one tab per service plus Info, Back and Forward beside the tabs
    (Bram), 1800 x 1000 by default and freely resizable, the size kept for the session
    (Bram, 2026-10-30); a row click opens the window and the row (D2); the child stays 15
    minutes after the window hides, never while downloading (D8); a downloaded pack is
    unpacked whole after the plugin installer's checks and the archive deleted (D4); site
    knowledge is data (recipes), checked in the page by a watcher in its own JavaScript
    world; signed out shows the site's login once, signed in the compact view; a weekly
    canary checks the public pages and opens an issue on a change.
  - **Built differently from the plan:** the wrapper shell was not moved into its own file
    (O3-pre); its pieces were made visible to `ui` in place and the tab strip took any
    labels (`wrapper_bar_strip`), to keep the diff in `effects_ui.rs` small while another
    build ran. `Wanted::everything` became `archive::safe_pack_members` and
    `extract_whole` (a pack names no member on the tools' command line, so `[ ]` in names
    is fine). The canary opens its issue on the first changed week, not the second.
  - **Not built:** Sign out from the Info tab, the xvfb fixture tests in CI (the online
    check covers the pages live), and the XEMBED focus handshake, which waits on Bram's
    run of the docking spike (`tools/web_sounds_probe/xembed_spike.py`).
- **20261015. Swing** (`plans/20261015.Swing.md`; reviewed 2026-10-31 by the plan-review
  skill: the core held, the plan's integration point and its recording, freeze and
  Groovebox gaps were wrong or missing). Bram's decisions, 2026-10-31: amount first,
  built to take accent and feel later (D1); notes recorded in a swung project are
  stored un-swung (D2); every view shows notes as written (D3); the Groovebox follows
  the project swing (D4); a small unlabelled knob beside the time signature, nothing
  more yet (D5). Built: `swing.rs` (`Swing::warp`/`unwarp`/`apply`: sixteenth pairs per
  bar, the second one's onset at the amount, 50..75 %; positions inside a sixteenth
  move in proportion; a bar's odd sixteenth plays straight), applied once to every
  note list `publish_midi_notes` hands over (clips, running takes, Groovebox Play),
  `unwarp` on every captured event in `record_captured`; the swing is a song setting
  (`SongSettings`, one undo step per knob gesture), saved as `swing` (defaulted to 50
  for older songs), and in the freeze digest of a track playing MIDI ("the swing
  changed"). Not yet: per-clip
  Follow/Off/own, Bake swing, an 1/8 grid.
  Decided 2026-10-31 (Bram): the timing model is swing plus feel and nothing more; no
  accent (loudness); humanize and push/drag are to be solved another way, not in
  `swing.rs`. Feel (`Swing::feel_ms`, +-30 ms: the off-beat sixteenth later, laid back,
  or earlier, pushing, a fixed time on top of the amount) is in the code, warped and
  unwarped like the amount and in the freeze digest, but not on the knob and not saved.
- **20261101. Tempo** (`plans/20261101.TempoEffects.md`, v7.1, reviewed twice; built 2026-11-01..03
  in units Z0..C1). Bram's decisions: a tempo map in the engine, no audio stretching, rubato,
  random drift or tempo detection; a tempo row of clips over the Tracks, in two kinds (absolute
  *tempo clips* in BPM that crossfade and hold, relative *adjustment clips* that multiply for
  their own length), reusing the automation clip and editor; the start tempo is a triangle at
  t = 0. Built: `time.rs` (the one rounding rule and the only tempo arithmetic, audited; Z0
  gate of fingerprints, Z1a/Z1b), `tempo_map.rs` (closed-form seconds/beat/bpm over linear-in-BPM
  segments, error-bounded cut into at most 1024; A0), the engine reading song time through one
  `Published<TempoMap>` per block with hints and remaps of playhead and note-off deadlines (A1),
  sample clips, the song end, takes, export, freeze, bake, the LFO-macher's renders, the clock
  and count-in on the map (A2..A4, `TEMPO_RANGE` 40..300), `LaneOwner` and one
  `automation_lane_gestures` for every lane (R1a/R1b), typed point values (R2), the row's model
  (`AutomationClipKind`, `evaluate_tempo_row`, `compile`, saved and undone, B1), the row in the
  Tracks pane with "-"/"+", double-click, Ctrl+drag, the Browser drop and the Clips tab's "Tempo
  clips" (B2), `EditorProfile` (BPM, factor, percent axes and snap, B3), and C1: the tempo
  field's right-click menu ("Add tempo change", "Add ritardando" x0.7 eased, "Add accelerando"
  x1.3, "Add fermata" the last beat at x0.5, two stacked for four times; each on the loop range,
  else the last bar, else bar 1, on the row, opened in the editor; "Tap", the median of the last
  eight intervals from the fourth tap, gap over 2 s starts over, one undo step per run, the menu
  stays open; "Show/Hide tempo row"), the draggable start-tempo triangle (one undo step per
  drag), the field's rule (stopped: the tempo at the playhead without adjustments; playing: the
  tempo heard) and the restretch dialog asked for start-tempo edits only (once per Tap run,
  never for a row edit). The row's clips take part in the clip selection (click, box, Delete,
  Ctrl+C/X/V/D, set moves, the placed clip's menu; `SelectionOwner::TempoRow`; a paste sends tempo
  kinds to the row and knob clips to the selected track by `AutomationClipKind::fits`). Not built:
  everything in the plan's section 10 (audio stretching, rubato, meter changes
  along the song, per-track tempo, tempo from plugins).
- **20261214. Triadic Synth panel round** (Bram's look at the panel; panel code only, no plugin or
  parameter change). Decided: "Targets" a plain label; Voice Mode one cycle pill, the word per state
  (Poly off look, Legato lit, Mono bright; `control_cycle_pill` takes the three words, width from the
  widest), the Glide knob right, unlabelled and active in every state (Poly keeps its glide); the
  Pitch rows "bend in" / "bend out"; the Filter's fades "cutoff fade-in" / "cutoff fade-out"; each
  Osc row two lines of four large knobs (level, pan, step, fine over the envelope; `AdsrLayout::NoHold`);
  "Out" a main heading over Gain; the LFO shape pills fill the pane's width; the clock block two
  columns (Free / Sync / Retrig stacked, rate / phase / jitter label-left rows). Nothing of the panel is
  open.
  Same day, the Drive (`plans/20261214.TriadicDriveGlue.md`, engine unit D1; the panel row is D2).
  Bram's decisions: a per-voice drive before the filter (not on the summed voices, where a chord
  intermodulates, and not after the filter, which Slim Saturation in the chain already is); one
  knob labelled `drive`, no curve choice; no compressor ("drop the compressor-idea"). Built: param
  83 "Drive", a soft clip under first-order ADAA between the oscillators and the filter, bit for bit
  absent at 0, half of the pre-gain given back as level (Bram: "Half given back"; at full drive a
  quiet patch about 12 dB louder, one full-level saw about 6 dB quieter); the constants (24 dB,
  headroom 2.4, blend 5 %, make-up 0.5) are Bram's ear to move.
- **20261102. Triadic Synth update** (`plans/done/20261102_TriadicSynthUpdate.md` v1.5, reviewed three
  times; built 2026-11-02..04 in units U1, U2, U3a-U3d, U4, U5, U6). Bram's scope rule: the Triadic
  files only (plus the shared widgets, `crates/analog_character` and one transport helper). Decided:
  the Chaos knob on the basic waveforms is analog character instead of the skew (Skew removed), Chaos 0
  bit for bit the clean wave; one new crate, `crates/analog_character` (`Feature`, `Draws`, `Drift`,
  the seed from note, voice slot and a per-note counter that Stop resets, so playback, export and
  freeze match), every waveform number in one `CALIBRATION` table in `crates/chaos_osc/src/analog.rs`,
  tuned by Bram's ear, no listening files first. Built: U1 + U2 `c84aafb0` (orbit sine, curved saw
  with a finite reset, block with imprecise width and tilt, curved unequal triangle, per-voice slop,
  per-cycle jitter, drift, a little stereo width on every shape); U3a `a6b6859b` (one LFO type,
  `lfo::LfoCursor`, playing the oscillators' own clean shapes plus sample-and-hold and smooth noise
  from the Noise hash; the old LFO runs on it, f32 rounding only); U3b `8a180be3` (the LFO -> Osc:
  a per-voice LFO, Retrig or Free, fade in and out, a row per oscillator with a target and a
  bipolar depth, on a 64-frame grid from note-on); U3c `0887f35f` (Jitter: per voice and row a
  random rate and phase, an even spread toward 1); U3d `7c807a9c` (Sync to a division of the song
  through `clap_plugin_support::host_transport` and `HostTransport::beat_at`, the one beat-at-a-frame
  rule, following tempo ramps and loop wraps inside a block); U4 `8dc03f5d` (the pane, ropes from
  each heard row); U5 `d638af1c` (Filter Chaos, param 66, `filter_chaos.rs`: per-note cutoff slop and
  drift, a soft clip on the SVF's band-pass state, lopsided toward 1, and a damping that reaches
  self-oscillation only when fed; no ladder, no circuit model; Filter Chaos 0 bit for bit); U6
  `85dda0bd` (the Wummsgeber, the Recorder and the Luthier read the transport through the same
  helper; the Wummsgeber's cycle follows a ramp inside a block). Changed by Bram after the build: the
  pane is one narrow column (`4a7330a2`, `8dc82dcc`: SIN TRI SQR / SAW RND1 RND2, a Phase knob,
  param 67); Chaos grows in one straight line to its maximum at 1, with no knee at 0.8, and the
  sine's precession turns its shape, not its phase (`e888d171`); the Saw-Block first became the
  average of Saw and Block (`04d5b5b5`), then its own shape again (`20fc7bcd`), its analog version
  keeping the clean wave's offset (`785a7a07`, 2026-11-20); Osc 3's row targets Detune and Width
  (`8f6ef41d`); every row moves its target to one side of its setting (`OscTarget::applied`,
  2026-11-14); the old LFO's module is "Filter LFO", its param names unchanged so presets keep their
  values. The whole design: `plugins/slimphonic_triadic_synth/CLAUDE.md`. Not built: F3 (a Drive
  before the filter, only if Bram asks), the Groovebox and Drum Kit slop (dropped by Bram); of the
  plugin-library section, Helm, ZynAddSubFX and Easy Effects were dropped and the gaps it named
  (noise reduction, convolution, a de-esser) are each a later plan of their own.
- **20261104. Automation modes** (`plans/done/20261104.AutomationModes.md`, v3, reviewed twice;
  built 2026-11-04..05 in units U1..U8, plus side units). Bram's decisions: a clip's mode belongs
  to the library clip, chosen in a dropdown after its name in both editors: Absolute (today's
  rule, with the latch until the song loops: a MIDI controller has no release), Add (-50..+50 %
  of rotation) and Multiply (x0.5..x2, log2); switching keeps the drawn shape; one generic
  implementation for every plugin format (the host computes the heard value); the tempo row
  offers Absolute and Multiply, a piano-roll lane Absolute only; no depth knob (the LFO-macher's
  Level is the depth); a knob glow in the automation track's colour instead of a ring; automation
  clips wear their first track's colour, tempo clips the DAW accent; the tempo row shown only by
  a saved "Show tempo row" toggle (not an undo step, hidden in old projects), a track-like row
  (`Selection::TempoRow`, the shared height buttons and collapsed click through `RowId`), its
  four preset entries gone. Built: `ClipDomain` + `ClipMode` replacing `AutomationClipKind`
  (old clips are dropped on load, no migration); per-mode published lanes and one
  `automation::combine` shared with the tempo row; a heard slot (block serial + value) beside
  each control, read by every delivery path through `delivered_value`, never writing the knob's
  value, lapsing by itself; while adjusted no `get_value` poll adopts, a plugin GUI edit counts
  only from its own signal (CLAP value inside a gesture, VST3 `performEdit`, `RESCAN_VALUES`),
  and a state load keeps the base; the clip editor's and the LFO-macher's header row with the
  mode in each editor's history; the LFO-macher on the tempo row, Multiply only, rendered at the
  start tempo; `GlowSlot` in `ui/widgets/knob.rs`. Cost measured: about 11 ns per automated
  parameter on the Absolute-only path (+7 % of that phase, accepted by Bram); 65 adjusted
  targets in 23-28 us of a 53 us budget. Not built: modulation per note or travelling with a
  MIDI clip, dragging a modulator onto a knob, Add/Multiply on piano-roll lanes.
- **20261107. Windows port prework** (`plans/20261107.WindowsPrework.md`, built 2026-11-07 in units
  W0..W7). The ask (Bram): make the Windows port a matter of filling stubs, not of finding
  Linux assumptions, without writing any Windows code from Linux. Decisions: (1) `x86_64-pc-windows-msvc`
  for users, `-gnu` as the cross-check; (2) every seam has a Linux arm and a non-Linux stub that compiles and
  answers an error, `None` or "not on this system", marked `// WINDOWS:`; (3) LADSPA absent on Windows;
  (4) online libraries answer `NOT_AVAILABLE` until a WebView2 child exists; (5) the web catalogue absent
  until a `windows.json`; (6) bundled `.clap` files in `plugins/<crate>/<target triple>/`; (7) the
  cross-check runs on demand and in CI, not in the full ritual. Built: W0 `1173073b` (the ratchet:
  `ritual --windows-check`, the known list, the CI job, `platform::Os`), W1 `487a7ceb` (`platform::sleep`),
  W2a `6ad2a41a` (`platform::dylib`), W2b `c5672b55` (plugin search roots, VST3 bundle binary), W2c
  `806127b8` (the fifteen `.clap` files move; `plugin_library::bundled_clap`), W3 `8363a2e4`
  (`platform::{fs,process}`), W4 `cfe4d847` (`platform::fd`), W5 `d78a199d` (every Linux-only test gated),
  W6 `05448352` (online libraries, LADSPA and the catalogue gated, each in one place), W7 (the check blocks on
  warnings, the tree-wide OS-call guard, chapter 10, the handbook with its marker test, the plugin headers).
  Two seam shapes: a per-OS table (a pure function of `platform::Os`, all three arms tested on Linux) and a
  per-OS call (Linux arm byte for byte, a non-Linux stub proven by the cross-check only). The Windows session
  starts with `docs/windows-port.md`: "First day on Windows" and the marker table. Known deviations: the
  test-only Windows `platform::dylib::this()` arm is written from Linux and unverified (the first line to
  check); `fd_waker`'s epoll arm stays outside `platform/` (the guard allows the file); the catalogue's glibc
  facts answer `None` off Linux; the cross-check ignores dead-code warnings until the Windows arms exist.
- **20261107. External hardware** (`plans/20261107.ExternalHardware.md` v4 and its
  `.judgement-calls.md`; built the night of 2026-11-07/08 in units U2..U9, the "U4a asks Bram first"
  line lifted by Bram). The ask (Bram, 2026-11-04): send MIDI or audio out, process it on external
  hardware and record the audio back as part of the DAW setup. Decisions, one line each: D1 hardware
  lives on Buses, never a plugin or a Group; D2 one Bus has one kind, Output or Input (Audio or MIDI)
  or none; D3 an Output Bus sends its IN straight to the port, no Bus effects; D4 an armed Input Bus
  gets one take track (Recording for audio, an Instrument track with no instrument for MIDI); D5
  Master unchanged (ask again after the build); D6 no MIDI lanes on a Bus; D7 the take track feeds its
  Bus; D8 the hardware rope is grey and dotted, nothing printed; D9 the latency row (Measure latency,
  editable value, trim knob not automatable) sits in both Buses' windows, each naming the other; D10
  an Output Bus's rows are a list that can grow, v1 allows one Input Bus (one marked check); D11
  connecting opens the receiving window, five pings, the button counts down 5..0; D12 the take track
  has one Mute, muted by default, unmuting it drops the Bus's live input and silences the Output Bus,
  recording forces it muted; D13 solo: the take track follows its Bus; D14 no feedback: an Input Bus
  may not lead into its own Output Bus (`connection_edges`); D15 removing the rope keeps the measured
  latency, reconnecting the same pair brings it back; D16 Export offers a real-time pass before the
  offline one when an Input Bus has live audio; D17 IN over OUT in one Mixer widget (built before the
  units); D18 several interfaces through the backend seams, built on JACK ports; D19 an Input Bus's IN
  takes only the hardware rope; D20 the pass's takes are thrown away, the project unchanged; D21 the
  round trip is lined up by delay compensation, no early MIDI. Built: U2 `a0f0faa9` (backend seam:
  extra mono outputs beside the stereo mix, JACK ports per slot, fake backend, cpal refuses), U3
  `bcc6c0f1` (MIDI out: one ring and one schedule for clock and notes, stable output ids), U4a
  `b77a2471` (Bus kinds, the Bus window, saving), U4b `98c6210d` (Output Buses send, MIDI Output
  Buses forward roped notes, Input Buses monitor), U5 `ddc02866` (take tracks, `InputOrigin::Parent`,
  mute and solo rules), U6a `47e31d2d` (hardware rope data, loop check, the latency as the Bus's own
  in plugin-delay compensation), U6b `cf7ded41` (the rope drawn, the latency rows), U7 `60f2c852` (Measure
  latency, five pings), U7b `76093109` (any Output Bus returns to any Input Bus: the 2x2 send/count
  table), U8 `2d718052` + `78bafb77` (Export's real-time pass), U9 (these docs). Judgement calls (the
  file has the reasons): the engine keeps rendering stereo, extra outputs are planar mono slots,
  capped at 32; cpal lists none, so an Audio Output Bus says "needs JACK"; removing a JACK port waits
  for the running cycle (GUI wait capped at 100 ms); port names are sanitised and made unique; one
  generic ring and schedule serve clock and notes; the applied latency is capped at
  `MAX_COMPENSATION_SAMPLES` (65,536 frames) not 2 s; audio ports read "Input 1..n"; the hardware
  types live in `app_bus_hardware.rs`; the Bus window gained an Arm row; a MIDI Input Bus's take
  track exists once a port is picked; a muted take track still captures live MIDI; the slot counter
  lives in `HardwareBuses`, not `IdCounters`; an Input Bus port pick skips the feedback confirmation;
  the take track's rope is computed, not stored; the latency is the Bus's own, so takes need no extra
  offset; a reply window ends at the next ping (a round trip over 300 ms reads as no reply); a MIDI
  ping with an audio reply counts the first onset (within 128 frames); the pass's state lives in the
  Export dialog's `Stage::RealTime`; the pass records 4 s of ring-out; a take track the pass made is
  removed again. Still for Bram to check live: the loop through the M4, a real MIDI synth, a tape
  delay (and whether 4 s of ring-out and a 300 ms reply window are enough for it), MIDI to MIDI end to
  end, the Arm row, "← <port>" on the MIDI take track. Deferred: D10's one Output Bus to several Input
  Buses, a stem of the return, multichannel cpal/ALSA outputs, Master (D5), Windows outputs
  (`docs/windows-port.md`).
- **20261108. Crash recovery and continuous save** (`plans/20261108.CrashRecovery.md` v3.3; built
  on 2026-11-08 in units U1..U6). Bram's ask: after a crash the DAW restarts and almost all work
  is still there, saved continuously, never during a real-time operation. Decided (six points):
  atomic writes first (temp + rename, sweeps after `project.json`); an unsaved project gets a real
  hidden folder under the state directory; continuous save writes the project folder and
  `versions/` keeps the way back (state at open, each manual Save, every 15 minutes, ten in all;
  no per-project off switch); never a full save during playback (a Model tier: model and `.mid`
  files only, no plugin asked, no fsync), a take, an Export or a latency measurement; a crash is
  found by a session marker, not a crash handler (pid, start time and boot id; a `Reopening`
  stage stops a crash loop); a logout or kill is no clean quit: the signal's default action ends the app, the marker stays
  and the next start recovers (the relaunch supervisor and the terminate path were removed again
  on 2026-12-04). Shipped (branch hashes): U1 `4464039f` (crash-safe writes, Save
  As refuses a non-empty folder, unchanged files not rewritten, a save-cost bench), U2a
  `e2517102` (`ProjectHome`) and U2b `c110e04d` (the hidden folder), U3a `4a3183c3` + `9b701543`
  (the three tiers and the scheduler), U3b `01658a11` (Quit, New and Open ask one question), U4a
  `986a73e6` (session marker, reopen, same-folder refusal), U4b `85d6bc17` (terminate path, takes
  in the marker), U4c `7ac752cc` (versions and File > Revert to…), U5 `ca9520c7` (the
  supervisor), U6 (these docs, `revert_keeps_sample_paths_intact`). Judgement calls: the Model
  tier stays inside `save_project` as a `SaveTier`, not a second writer; Revert keeps the current
  state as a manual version first; a failed version never fails the save; nothing is written
  from a panic handler. U7 `a6c2b244`: `slimphonic --safe-mode <folder>` opens a project with every
  plugin kept but not loaded, saved state kept; command line only. Non-goals kept: undo history across a crash, collaboration
  locks, merge. Account: `docs/session-model.md`, "Save, autosave and crash recovery".
- **20261108. Bus window feedback and Bus transitions** (`plans/done/20261108.BusWindowFeedback.md`
  v2; `plans/20261108.BusTransitions.md` v5, reviewed twice, partly built). Bram's feedback on the
  External hardware Bus window and his question how MIDI reaches a MIDI Output Bus. Decided: the
  rows read Kind, Signal, Width or Channel, Port; Stereo offers only real L/R pairs, read from the
  port names (FL+FR, RL+RR, AUX even+odd; consecutive pairs when the names say nothing,
  `stereo_pairs`); the Bus window and the Export dialog share `widgets::form_row` (labels left,
  values right-aligned, the Port dropdown 345 wide); MIDI reaches a MIDI Output Bus through a
  **send track** under it, the mirror of the Input Bus's take track (option C, chosen over a lane on
  the Bus and over an instrument slot that is a port: no engine change, the Bus keeps port, channel
  and latency). Built: B1 `facf3295`, B2 `748e9785`, B3 `922486b0` (take and send tracks share one
  child-track path, `child_track_kind`), R0 `807ea213` (removing the port keeps the send track, "→ no
  port"; undo refreshes the roles in the same frame through `refresh_bus_children`). Then the
  transitions review ("check all permutations of set-ups and then changing that set-up"), Bram's
  decisions: a child track whose role changes or goes is deleted, its clips staying in the Browser,
  Ctrl+Z restoring all; cables into an Output Bus stay and are mixed into its port; a signal change
  forgets the pair's measurement; a send track shows Mute only; a track cabled only into an Output
  Bus renders silent offline and Export says so. Built: C1 `41b12045` (cables leave their connector
  horizontally and arc wider with distance, `rope_belly`, the hardware rope a plain grey ribbon,
  `HARDWARE_ROPE_GREY`; every Bus gets a name colour), L1 `19b6c4e1` (a pair with MIDI tolerates
  3 ms of jitter, `max_spread_of`; a failed measurement names the input's peak and the unanswered
  pings; `SLIMPHONIC_LATENCY_DEBUG`), T1 `46170bd0` (`settle_child`, the first step of every hardware
  change, one composed Status line; a stale child unlinked on load with a line,
  `cut_loose_from_bus`), and the same night a Bus named after its Kind and Signal (`486a263b`) and
  short child names, Take and MIDI (`1dc6e2c6`). T2's look came with the MIDI track kind (next
  entry). Built 2026-11-29 (closing decisions): T3 (`Track::carries_audio_for_routing`: Connect a
  track and the audio sidechain list no longer offer an Output Bus anew, a pick in use stays
  listed; before, only a Midi track, which makes no audio, was left out), T4 (Export's "<n> tracks
  feed hardware and are not in the file", `tracks_feeding_hardware_only`) and, replacing T1b, the
  measurement forgotten on change: no fingerprint, no project-file change (`forget_pair_measurement`).
  Account:
  `docs/session-model.md`, "External hardware".
- **20261109. The MIDI track kind** (`plans/done/20261109.MidiTrack-brief.md`, no plan; built
  `867ec33a`). Bram: the MIDI child of a hardware Bus (the send track, and the take track of a MIDI
  Input Bus) becomes its own kind, `TrackKind::Midi`: notes only, no instrument, audio, knobs,
  effects or Mixer strip; no backward compatibility for old children. The objective was
  simplification: every difference is a `TrackKind` question answered once in `main.rs`
  (`plays_notes`, `makes_audio`, `records_midi`, `takes_midi_clips_without_instrument`,
  `is_hardware_child_kind`), replacing the role exceptions (`is_midi_bus_child`,
  `accepts_midi_clips_without_instrument`, the extra lane gate). Project tag `"midi"`. A Midi track
  is its own MIDI destination, cannot freeze, is no audio sidechain source but is a MIDI source,
  and draws the empty aligned Mixer row an Automation track gets. Not offered in the Add menu;
  MIDI Volume/Pan knobs not wanted (Bram). The engine did not
  change.
- **20261109. Consistency fixes** (`plans/done/20261109.ConsistencyFixes.md`, from wave 1 of the
  consistency review; units C1-C21, one implementer at a time, built 2026-11-09). Bram: fix 12 of the
  13 wave-1 bugs (the Sampler and Drum Kit raw-MIDI part of bug 13 left out) and work through the
  ranked opportunities; each change judged on four merits, more robust, easier to understand, more
  re-use, and fewer lines only as hygiene. Shipped: C1 `3c4312b8` (a missing or bad plugin state
  file is a `LoadWarnings` line, `read_saved_state`), C2 `dd5eccee` (`NativeGui::load_state`, VST3
  through setState), C3 `58f315c7` (dropout counters declare their kind once, `CounterKind`;
  `SpscQueue`), C4 `2f2c95f8` (`settings::update` with a write kind; user writes never skipped), C5
  `e8943bdb` (`OneShot` for the off-GUI jobs; decode workers catch a panic and respawn), C6
  `e2e05afd` (a dead audio input is reopened when its source returns, `revive_dead_inputs`), C7
  `62e00493` (clock ports by device id, `midi::resolve_port`), C8 `b4f5bde0` (`ScanCache` for every
  format; Rescan refreshes LADSPA too), C9 `2c449c91` (Mix in the Gate and Compressor and the Drum
  Kit's Glue glide), C10 `3fc32dcc` (`platform::fs::write_atomic_with` and `copy_atomic`; one
  `sweep_unused`), C11 `a0157532` (one parameter-event reader in `clap_plugin_support`), C12
  `ce95624b` (every bundled plugin runs the shared `clap_test_host` checks; the Triadic Synth gains
  `clap.state`), C13 `823004d4` (`LatencyCell`, `ext_lookup`), C14 `4a0c7e2c` (`StoredId` and
  `stored_choice`; an unknown id reported once), C15 `60a242b2` (`EditorFocus`), C16 `9319694d`
  (`BackendId`), C17 `a43c1fb4` (`Stamped` reads Fresh, Stale or Busy; `hardware_out_lost`), C18
  `742b5f29` and C19 `1029fb87` (the Status line's severities, `StatusLine::post` and
  `post_limited`), C20 `7a84daab` (`PluginHost`, shared by the effect slot and the instrument
  track), C21 `d0d30d7c` (stale docs; `NativeGui::tick`). Left for Bram after C21: the smaller items
  (an `Acked` generation helper, `AudioOwned<T>`, the `compressor` crate onto `dynamics_core`,
  idle-poll repaints) and wave 2, which became the 2026-11-17 review and its "20261120. Structural
  findings" entry.
- **20261109. Note gestures** (`plans/done/20261109.NoteGestures.md` v4, reviewed once; built
  2026-11-09/10 in units N0-N6). Bram's decisions: no single click deletes anything; right-click
  unchanged; the value modifier plus a drag on a note sets velocity (up/down) or pan (left/right),
  Ctrl+Shift where Alt is reserved, which replaces the old grid-free copy-drag on Ctrl+Shift; a
  velocity fill by the Groovebox's colour law; a ramp FL Studio style; a "Double-click a note"
  Controls row, Delete in the Ableton preset only. Shipped: N0 `be8e1d98` (one lower-lane path:
  Velocity joins the other five note lanes, a drag sweeps an absolute value onto the notes it
  crosses, a wheel burst is one undo step, double-click resets), N1 `c5507c20` and `c7c757a9`
  (`widgets::level_fill` shared by steps and notes; the outline drawn inside the note, the accent,
  near-white when selected, no glow), N2 `0b093ce0` (`Controls::value_drag`, the whole selection
  by one delta, Escape cancels; the axis rule shared with `step_row`), N3 `3c50f456` (the velocity
  wheel over a note or a lit step, without scrolling the view), N4 `b4c40a46` (a right-drag in a
  note lower lane draws a ramp, set on release on the selected notes in its span, or all), N5
  `972215ec` (`NoteDoubleClick`, only a note that existed before the first press), N6 `a9150aa7`
  (a Schrittmacher step sounds on click while stopped; F1 lists the step gestures, shared with the
  Groovebox). Built otherwise than the plan: the velocity wheel is Alt + wheel only where the desktop
  leaves Alt free and Shift + wheel where it keeps it (Cinnamon zooms on Alt + wheel; `486eeacf`,
  `Controls::velocity_wheel`); level colours top out at what 116 showed, not full white
  (`level_top`). Left out on purpose: clip deletion by double-click, a Groovebox cross on notes, a
  step clipboard shared by the Groovebox and Schrittmacher, a Reaper preset.
- **20261111. Review majors** (`plans/done/20261111.ReviewMajors.md` v2, from the adversarial review
  `plans/20261111.AdversarialReview.md`; built 2026-11-11/12, one implementer at a time). Bram's
  decisions: Save As is refused while a take runs, as Export is; Save As of a never-saved project
  drops the undo history (no path remap), regular saves must not break undo; an SFZ over 16 MB is
  refused with one error; an app undo empties a clip's piano-roll history only for clips it changed;
  a frozen track in an export tail is cut at the range end. Shipped: R1 `dd9b2f0d`
  (`release_track_input`, `save_as_blocked_reason`), R2 `e9bbae05` (a missing sample source is one
  warning, not a failed save), R3 `c6593aff` (a failed load leaves a blank unsaved project,
  `reset_to_blank_project`), R4 `32058f37` (a muted rope-fed track still cuts its take and drains its
  live ring), R5 `bf7fa840` (the Saturation's stable ln cosh), R6 `7eef56e9` (SFZ: regular files
  only, one budget, `MAX_SFZ_BYTES`), R7 `62091ea6` (archive tools under C.UTF-8), R8 `0d1cb62d`
  (built wider: parameter undo comes with the control through `parameters::apply_edit`, and the
  snapshot/diff mechanism went), R9 `6b24b3f9` (`snapshot_clone` without editor histories), R10
  `7d6a4af0` (placed notes published only when they change: `Versioned` notes and a per-track key),
  R11 `a1ab8e81` (`TimelineView::visible_bar_range`), R12 `107972f0` (`PolledCache` for listings,
  presets, `settings.json` and the recent list), R13 `405e12de`, R14 `9e7b4caa` (`ControlLayout`
  memo), R15 `1e63fa38`, R16 `19dcada6` (the EQ heatmap as one texture). Queue 2 (Bram: "all other
  findings are ok to fix"): a sample file or folder rename is its own undo step that moves the file
  back (`cc472c53`); each dynamics and other bundled effect applies a parameter at its frame through
  one `SegmentWalker` (`5214af35`, `93b1be4f`); the Sampler, Drum Kit, Triadic Synth and Luthier
  decode notes through one shared reader with wildcard note-offs and chokes (`deed738a`,
  `8818e9c5`, `292cb8c7`); `slimphonic.log` with one rotated file (`a3974dc3`); a
  frame-independent watchdog for the smoke run (`993dc919`; its terminate half was removed later, see
  `git log -- src/app_session_marker.rs`); the undo state as one
  `UndoState` group (`f4f97a09`); and the hosting, engine, session, UI, web/IO and crate minors
  (`3c20c8cd`, `5807e5ef`, `081b9560`, `88684e40`, `d2a45428`, `bdf206b8`, `4c7b83e5`). Left: an
  Arc-shared clip content in snapshots, only if R9's counter shows note copies as the cost.
- **20261112. Plugin sandbox: crash-isolated hosting** (`plans/20261112.PluginSandbox.md` v3,
  reviewed twice; built 2026-11-12/13). Bram's ask: "so that plugin-crashes do not take down our
  entire DAW anymore", the lighter variant, least code, one extra block of latency accepted, off by
  default and turned on per plugin and per user (a Generic-tab checkbox, "Crash protection
  (sandbox)") or by Slimphonic after a crash it attributes to a plugin. Decided: one host child per
  sandboxed plugin (our own binary under `SLIMPHONIC_PLUGIN_HOST`), a pipelined shared block
  (memfd, eventcount doorbell, rings for audio, sidechain, notes, parameters, edits, readouts and
  the plugin's note-out) one block `D` late, `D` only growing; a dead or hung child plays dry or
  silent and shows "crashed — Restart" through the missing-plugin look; renders wait for the child
  (bit-exact Export, Freeze, Bake); the plugin's own window runs in the child and docks through the
  existing companion window; keyboard transparency dropped; CLAP indications, context menu, voice
  info, mini curve and `clap.undo` deltas dropped; note names, value text and state kept. The
  crash record (a small signal handler writing registers, stack words and `/proc/self/maps`, read
  at the next start) replaced the plan's per-call decorators: no hot-path cost, plugin threads
  covered. Shipped: crash record a67c4700, scan quarantine 33c811d7, U0 (bench), U1 66c9cef7, U2a
  6b825ab6, U2b 0ffc8176, U2c 9540f6e1, U2d 2aa32885, U3a 2b4c16b5, U3b+c bc2008dc, FX1 556043be,
  U4 ee56a121, U5a e315df4c, ring resync 13640679, U5b baa8dbcf, U6 bc7f15a4, U5c 7bc43e2f, U7b
  76edb0c1. U0's numbers: ~8 µs per sandboxed plugin per block on the audio thread, no late frames
  with one block of delay up to 16 children; the loaded rows wait for a real-time run. Left: VST3
  output events, the child's own `mark_dirty`, a render-switch restart longer than 2 s, show/hide
  lost on a full socket, Bram's live check of real plugin windows. Account: `docs/plugin-hosting.md`
  "Sandbox", `src/plugin_sandbox/CLAUDE.md`.
- **20261113. MIDI performance panel and the chord crate** (`plans/20261113.MidiPerformancePanel.md`
  v07, plan 1 of 3 beside `20261113.MidiEffects.md` and `20261113.PlayHelpers.md`; reviewed three
  times; built 2026-11-13/14). The ask: a pane in the piano roll that changes how a clip's written
  notes play without changing the notes, and a Print that writes the result into real notes.
  Decided (Bram): the settings are a field of `MidiClip`, saved in `project.json`, never in the
  `.mid`; one pure function per placement on the GUI thread, before swing, the audio thread
  untouched; the sections in a fixed order, Chance, Arp, Strum, Flam, Humanize, Velocity, then the
  song's swing, then the track's MIDI effects (plan 2); every timing amount a percentage of the
  1/4 step, never ticks, with the milliseconds at the song's tempo in the hover; Chance in
  Ableton's sense (the chance a note plays) with a Protect root built on a real chord-naming crate;
  a light clip Arp (typed MIDI only; switching it on sets the clip to bypass the track's MIDI
  effects); no automation of the settings, no presets, no panel on a generator clip; the views
  (Tracks lane, Clips tab, ghost notes, lower lane) stay on the written notes; the audition and
  clip play go through the panel and swing as the song does; panel edits join the clip's own
  history, Print is a main-window step; the project's key (root and scale) moves from
  `settings.json` into the project, D minor when new or absent, so Protect root plays alike on
  every machine. Randomness is keyed on note content (pitch, start on the `.mid`'s tick grid,
  rank), not note ids, which a load renumbers. Shipped (master hashes): the seeded-mix pre-work
  `55959bff` (`xorshift::mix`/`seed`, the one seeded mix), U0 `04338bd0` (the project's key), U1
  `f5049425` (model, carriers, project block), U2 `a39ee767` (`perform`, Velocity, the song), U3
  and U4 together `a61a0aed` (clip play outside the placement and the audition on one builder), U5
  `6539a703` (the pane), U6 `9fb51d41` (Humanize, seed, Vary per pass, Dice), U7 `28da1f3f`
  (played view, lane mark, placement memo), U8 `60cca0ff` (Strum and the chord grouping), U9
  `bbd0a358` (`crates/chords` A: table, `identify`, inverse), U11 `0f25322f` (Flam, built before
  Chance), U10 `ebdee02e` (Chance, Protect root, the key joining the caches), U12 `d539bd35`
  (`crates/arp_patterns`, the Arp), U13 `fe367f7f` (Print), Bram's piano roll tweaks `6c03bf37`
  (the toolbar's Performance toggle replaces the pane's master switch, the window width follows it,
  the computer keyboard plays from a focused piano roll, the sounding-row tint, the note flash),
  U14 `64a0f06e` (`crates/chords` B: `name`, `parse`, the spelling table moved in, the Billboard
  fixtures), U15 (these docs). Built otherwise than the plan says: `perform` takes the clip's root
  flags (`Option<&[bool]>`, named once per chord of the written notes and cached per clip), not
  the key; it returns one `Vec<ExpandedNote>` whose notes carry `added` and `step`, not a
  parallel kind list; Chance groups the placement's notes per pass while Protect root reads the
  written chords (grouped per loop zone); Velocity's stored centre is an `Option<f32>`, cleared by
  a Reset centre pill; the MIDI effects checkbox sits under the pane, outside its foot; the played
  view also lists as skipped a tone the Arp never plays at its own octave. Account:
  `docs/session-model.md`, "MIDI clip performance" and "The project's key"; `docs/ui-layout.md`,
  "The piano roll's performance panel"; `crates/CLAUDE.md` (`chords`, `arp_patterns`). For Bram
  to judge: the 71 inversion readings (`INVERSION_HOMONYMS`, `crates/chords/src/table_tests.rs`);
  the nine Arp pattern definitions (each `Pattern`'s doc comment); the toolbar's Name field
  narrowed to 120 px; the sounding-row tint taken from the note colour; with Vary per pass on, the
  played view applies the pass under the playhead to notes before the loop start too; swing in a
  looped audition matches the song only when the loop sits on bar lines; a trimmed placement
  protects the root of the whole written chord; exact duplicate notes (same pitch and tick) may
  draw anew after Print without Arp; a flat Print leaves clip-bound automation lanes as they are
  although the trim and the loop change. Left: chord names in the piano roll and a chord track
  (the rest of `crates/chords`). The MIDI effects chain itself (plan 2) is the next entry.
- **20261113. MIDI effects, Arpeggiatore and LibreArp** (`plans/done/20261113.MidiEffects.md` v04, plan
  2 of 3; reviewed twice; built 2026-11-14). The ask: plugins that take notes and give notes,
  stacked before the instrument, ours (Arpeggiatore) and third-party alike. Decided (Bram): the
  Filters & Effects pane becomes **MIDI and audio effects**, a narrow MIDI block at its left, a
  1 px separator, then the audio chain; one model for every MIDI effect; written notes go clip
  performance, swing, the track's MIDI effects in their order, the instrument; live keys enter at
  the MIDI effects; a recording holds the notes as played; a clip can bypass the track's MIDI
  effects (its checkbox); a MIDI chain's latency is compensated like any plugin latency, a
  sandboxed slot's pipeline delay included; labels in the grid's vocabulary (1/1 .. 1/12 of a
  beat). Mechanism as built: a track's MIDI chain is the existing `EffectChain` with
  `EffectRole::Midi` (`TrackHandle::midi_effects`, `EffectChainId::TrackMidi`,
  `Sound::midi_effects`/`midi_effects_off`), so load, save, undo, missing plugins, automation
  and wrapper windows are the audio chain's code; Master has none. A plugin's kind is
  `HostedKind` (Instrument, Effect, MidiEffect) in place of `is_instrument`, resolved by
  `PluginPrefs::kind_of` (the user's Kind menu, then the catalogue's `midi-effect` entries, then
  the scan: CLAP `note-effect` wins over `instrument`; a VST3 has no MIDI effect class). Notes come
  back through `Effect::take_notes` (CLAP: a per-call `OutputContext` and `clap.note-ports`
  outputs; VST3: event output 0 switched on for the Midi role only, `NoteOutListObj`; the sandbox:
  the child's `take_notes` over the wire, `D` late like the audio). `TapEvent` carries flags
  (`LIVE`, `BYPASS`, `GROUP`). The engine's stage (`audio/midi_stage.rs`) runs where the notes were
  fed before, under the instrument lock (the live ring keeps one consumer), with its lists in the
  per-thread `TaskScratch`; two held bits per (channel, key) and force-ends wherever the chain's
  plugins stop being called; `NoteDelayLine` holds notes that go around a latent chain back by its
  latency; the note log is written after the chain and carries its lateness to listening slots
  and MIDI Output Buses. A Group with instruments below it has a MIDI chain too: "one chain, run
  first", a pre-pass before the track graph runs the Group's notes through it into `group_out`,
  which each member plays before its own chain. Swing became `crates/swing`, offered to bundled
  plugins in the app's process as the host extension `com.slimphonic.swing`;
  `clap_plugin_support` gained note-port tables and note output. Shipped (master hashes): U1
  `7fac2d09` (the rename), U2a `5db233db` (`HostedKind`), U2b `6b5b1170` (`kind_of`, the Browser
  group, Manage plugins' branch, the Kind menu), U3 `baa037a9` (CLAP note output), U4 `16a158d4`
  (VST3 note output), U5 `bea7a8dd` (the session's chain), U6a `6bfbeee4` (the stage), U6b
  `8634ce02` (held bits, force-ends), U6c `19c8b765` (sleep, latency, bench), U7 `e37608f1` (the
  clip bypass bit), U8 `65efe5c2` (the pane's MIDI block), U10 `fc8697b9` (`crates/swing`, the
  extension, the plugin helpers), U11a `19d4be2d` and U11b `b57ea275` (Arpeggiatore and its
  `.clap`), U12 `0009ee8e` (its panel), U12b `e76287b9` and U12c `8d45650c` (a Group's chain), U9
  `c80011bf` (MIDI effects in the sandbox), U9b `8e5ef655` (`NoteDelayLine`), `0f092b8c` (the note
  log's lateness), U13 `ff05fb7f` (TeAr in the catalogue), U13b `e405042e` (GitLab as a trusted
  source, LibreArp), U14 (these docs). Built otherwise than the plan says: the stage runs inside
  the instrument lock, not before it (on a missed lock live keys stay queued, as before); a
  MIDI-chain slot is always kept awake, so a plugin's own sleep request is not honoured either
  (Bram: good enough); a wrongly listed plugin moves with a Kind menu of its own, not the Category
  menu; a Group adds none of its MIDI chain's latency to its own audio; the test plugin first
  became TeAr (LGPL-3.0, a CLAP from a GitHub release), since LibreArp's only Linux binary is on
  GitLab, which Bram then made a trusted host like GitHub (`gitlab-asset`, open source only), and
  LibreArp (VST3, its kind forced by the catalogue) followed. Benchmark (`bench_mix_callback`, 8
  Triadic Synth tracks + 1 Reverb, power-saver): old 455.6 µs, new 460.7 µs mean, inside the run
  spread; about 1.4 µs per MIDI slot per block. Decided against: **one signal path for a Group**
  (the Group always the sender): it would give every Group the pre-pass's edge behaviour (a member
  muted or soloed away mid-note loses the note until the next onset, unfreezing does not re-chase,
  one pitch on a member's clip and the Group's arrives as on, on, off, off, a member claiming a
  device also gets the Group's keys). Bram: "Keep two paths": `app_midi::note_sink` sends a Group's
  notes to the Group only while its chain runs (`TrackHandle::midi_effects_run`, the audio
  thread's own rule), else straight to the members. Not in the plan: MPE through third-party MIDI
  effects beyond what `TapEvent` carries, MIDI effects on Master, "Print through MIDI effects", a
  humanize MIDI effect. Account: `docs/audio-engine.md`, "The MIDI effects stage";
  `docs/plugin-hosting.md`, "Kinds" and "Notes out of an effect"; `docs/ui-layout.md`, the MIDI
  and audio effects pane and the Browser; `src/web_catalog/CLAUDE.md`; `plugins/CLAUDE.md`
  (`slimphonic_arpeggiatore`); `crates/CLAUDE.md` (`swing`). Left: the unit **"Group path:
  chase"** (bring a member muted or soloed away mid-note, and an unfrozen member, up to the direct
  path's chase while the Group's chain runs); Arpeggiatore's Windows `.clap`
  (`x86_64-pc-windows-msvc`, as its neighbours have); the catalogue's `linux.json` signature for
  the TeAr and LibreArp regeneration (the catalogue repo's two commits wait for Bram's minisign
  key before they are pushed).
  Closed 2026-11-15: the two suspected note-off defects around a muted MIDI chain are not defects
  (`4cc98e9a`, tests only: a bypassing note across a mute ends as on a chainless track; a stray
  off for a dropped on reaches only keys the mute ends anyway); "Group path: chase" shipped
  (`b7b918b1`, with `0b50a7b6` for a muted member's bypassing notes); the open points settled
  (`3aff9351`): a MIDI-chain slot's parameters are automation targets like an audio slot's (its
  lane read where its notes are, behind the MIDI slots before it), a MIDI effect's audio output
  is never heard, and a slot taking notes from a track behind a latent chain gets them with that
  track's audio. The benchmark of the chase and the bypass fix (`bench_mix_callback*`,
  power-saver, three alternating rounds) showed no measurable cost: both builds swing 466..486 µs
  per 256-frame block. Knowingly left: on a member behind a Group's latent chain, the member's
  own MIDI chain gets a transport and automation early by the Group chain's latency, and an
  instrument's automation is read at the playhead even behind a latent MIDI chain (both only
  with a sandboxed MIDI effect); the same key from a Group and its member (on, on, off, on)
  waits for Bram's choice (a union for every overlap, a union across sources only, or leave it).
  The Play helpers (plan 3) are the next entry.
- **20261113. Play helpers** (`plans/done/20261113.PlayHelpers.md` v05, plan 3 of 3; reviewed
  twice, unit 4 redesigned and reviewed once more; built 2026-11-14/15). The ask: help for
  playing MIDI live, to the grid and with held chords. Decided (Bram, 2026-11-13): the helpers
  are DAW-wide, in a Play helpers group at the bottom of the MIDI dialog (Top menu), since they
  shape what is recorded and so belong to the player, not an instrument. **Grid assist** follows
  the Top menu's grid (1/1 .. 1/12 of a beat, no setting of its own) with four fixed zones per
  step: a key in the first third is late for the step, from a third to the half early for the
  step's centre, from the half to two thirds late for the centre, in the last third early for the
  next step; live, an early key is held until its target and a late one sounds at once. The
  **record Strength** (0..100 %) moves a recorded note that far towards the same target; the take
  as played stays one undo step away. **Latch** keeps the last notes sounding after the keys are
  let go until the next ones are played, with a Latch pill on the plugin wrapper mirroring the one
  state. With Grid assist off nothing is held and nothing is quantized. Mechanism as built: one
  pure rule, `src/grid_assist.rs` (`step_at` on `SnapGrid`'s own lines through
  `span_edit::lines_around`, so 7/8 at one beat has the short step 3..3.5; `target`, `held`,
  `target_beat`, `recorded_shift`), which the live hold and the record quantize both call, so
  what is heard and what is recorded agree. The live hold is a third `NoteDelayLine`
  (`StageDelays::hold`, a `LiveHold` with a shift per (channel, key) that a note's off and
  expressions follow), acting in the one live drain, `TrackHandle::drain_live_events_filtered`,
  before the MIDI effects and every route; the plan's `InstrumentSlot` queue was dropped after a
  fact check against plan 2's code (v05: the line already sat outside the instrument lock, on
  every track, surviving a swap). Every live event first reaches its sink on one path
  (`LiveEvent::tap`, `TapEvent::send`). The grid reaches the audio thread as one atomic,
  `EngineShared::grid_assist` (the division while on, 0 off), and the swing through one store,
  `src/song_swing.rs`, read by the callback once per block and by the CLAP swing extension; the
  callback builds `GridHold` into `BlockCapture::grid` while the transport plays, and
  `begin_block` exports the pass's cycle so a downbeat played just before the loop or the song
  turns sounds on its first frame. Latch lives in the MIDI thread's held table, per device; the
  offs of a latched chord a key press replaces carry `LiveSource::latch_release`, and the hold
  times them as that press, so with Grid assist on the old chord ends on the frame the new one
  starts, offs first. The record Strength moves a take's notes where they are read
  (`midi_take::RecordQuantize`: `running_take_notes` and the clips made on Stop), never where
  they are stored; Stop makes the clips as played in one undo step and the moved notes in a
  second, pushed only when a note moved. Shipped (master hashes): U1 `bd14f9af` (the rule), U2
  `5eb2ee4a` (the group and its settings), U3 `bd764b8e` (Latch, the wrapper pill) and
  `304ff289` (the wrapper's minimum width per bar, 520 with the pill), U4a `832931a6` (one live
  path), U4b `060a6f24` (the hold by a test rule), U4c `d7bc9658` (Grid assist audible), U4d
  `2c18d4a6` (Latch with the hold), U5 `773b26a7` (record Strength), U6 (these docs). Decided
  during the build (2026-11-15; Q1 and Q2 on the recommended answers, Bram's to overrule): a
  same key pressed again within a step waits behind the earlier note, both sounding in order
  with their lengths; a seek and a loop wrap do not drop a held note (it sounds at most a step
  later); a full hold line (past 768 notes) refuses a note-on and counts it, its off going at
  once; the Latch pill shows on instrument and MIDI-effect wrappers, not on audio effects, which
  never hear the notes; a device's keys down are derived from its held entries (an MPE key counts
  once), not kept as a count; Strength defaults to 100 %, Grid assist to off, both saved per
  machine in `settings.json`, Latch starts off and is never saved; a live note-on of velocity 0
  reaches the instrument as the note-off it means. Built otherwise than the plan says: the record
  Strength moves only a note's start, so its length and its expression offsets stand. Benchmark
  (`bench_mix_callback`, power-saver): with Grid assist off no measurable cost (475.5 against
  474.5 µs per block); on, with a key on every track every block, +14 µs, 1.6 %
  (`bench_mix_callback_grid_assist`). Accepted: a tempo-map install does not remap a held note's
  due frame (off the new grid by at most a step times the tempo change); a latch release's offs
  and the new on are separate pushes, so a block boundary between them has them judged at
  different offsets; in a take that did not wrap, a note early for the clip's end lands on the
  end; a chord rolled across a zone edge splits, each tone following its own zone; a grid change
  during a take may be heard on the old grid and made on the new one. Account:
  `docs/audio-engine.md`, "The live hold" and "Grid assist's rule"; `docs/session-model.md`,
  Latch, the Play helpers group and "The record Strength"; `docs/ui-layout.md`, the MIDI dialog
  and the wrapper bar. Not in the plan: scale lock for hardware keyboards, Capture. Left for
  Bram, by feel with a keyboard: Latch, the live hold and the record Strength. On 2026-11-16 the
  wrapper's Latch pill was removed at Bram's wish, and every wrapper's minimum width is 450 again;
  Latch is switched in the MIDI dialog.
- **20261115. Slicer** (`plans/done/20261115.Slicer.md` v06a; four review rounds; built
  2026-11-15..17). The ask (Bram, 2026-11-14/15): "a Slicer functionality. It must sit in the
  Sampler", the Sampler's panes regrouped ("top part sample related, lower part gets two
  versions: sample playback mode and slicer mode", a toggle below the waveform), knobs that
  steer the automatic slicing, proposals the user can drag and delete, and "a way to expose
  more than 16 samples in drumkit". From his reading of other DAWs: settings that stick, no
  automatic slices or looping by surprise, enough levers, one window. Decided (Bram,
  2026-11-14/15): the Slicer is a mode of the Sampler, not a second plugin (B1); the top row
  holds the sample's own panes with one AHDSR for both modes before Output (B3); Root, Key
  track and Loop are Playback's, and so is the whole-sample Reverse (B4); a dragged or added
  point becomes manual and survives every knob turn, a deleted proposal stays deleted until
  the method changes (B6); slices start on a C the app picks so most sit low in the middle of
  the keyboard, with White keys only and a typed base (B7), and that base, once chosen, holds
  (B20); a slice stops at the next point unless Play through (B8); per slice gain, pitch and
  reverse (B10), reverse through a mirror of the sample (B22); a slice never clicks however
  it stops, and a new one can cut the playing one (B23, Mono beside Poly, Poly the default:
  B19, B25); state version 6 only, no loader for older Sampler state (B12); a new Sampler
  opens in Playback, the Slicer's method and knobs are remembered and a swapped sample keeps
  its settings (B16); Send to Drum Kit writes a WAV per slice (B17); the Drum Kit keeps its
  panel and gains banks A, B, C ... (B24), parameters for 16 pads only, banked pads playing
  on their layer settings, not automatable (B28); automation of Play Start, Play End and
  Sample Tempo may lag in Slicer mode (B29); and (2026-11-15) the mirror is built "always and
  immediately when slicer mode is activated", never in Playback. **Shipped:** the Sampler
  panel regrouped (Sample | Tune | Stretch with Bars as a drag field | Envelope | Output over
  the waveform), a Playback | Slicer toggle under it, and in Slicer mode four methods
  (Divisions, Beats, Onsets, Manual) with their knobs, numbered slice lines and strength marks
  on the waveform, click to select and audition, drag, delete by the control scheme,
  double-click to add, a Slice pane (Reverse, Gain, Pitch), a timing readout against the
  sixteenth, tinted strip keys, "To MIDI clip" (the slices in order on the Sampler's track)
  and "Send to Drum Kit" (a WAV per slice, a Drum Kit track with a pad per slice and the clip
  on it); the Drum Kit's panel shows all 128 pads in banks of 16. Mechanism: the slice table
  is `sample_asset::SliceTable`, owned by the plugin as state and read and set by the app
  through `com.slimphonic.sampler.slices`, every edit one app undo step that cuts no voice;
  the plugin resolves it on the main thread from `onsets::detect_ranked`, snaps each start
  back to a zero crossing and hands the result to `process` through a mailbox tagged with the
  asset generation; each note is one `VoicePool::note_on_slice` with its own end, and every
  stop fades (fading steals in a pool of twice the polyphony); a reversed slice plays forward
  over a mirror appended to every Slicer-mode build; `clap.note-name` names the slice keys.
  The account: `plugins/slimphonic_sampler/CLAUDE.md`, "Slicer mode"; `crates/CLAUDE.md`
  (`sample_asset`, `onsets`, `resampling`); `docs/ui-layout.md`, "The Sampler's panel";
  `docs/session-model.md` (`app_samples.rs`, `app_undo.rs`, `app_slice_kit.rs`).
  **Withdrawn 2026-11-20 (the owner):** B24 (banks A, B, C ... in the Drum Kit's panel) and the
  panel part of B26 (the bank pills and the all-128 panel) are gone: "drum kit holds any number
  of pads, but its interface exposes only 16". The panel shows pads 1-16 and one line when a kit
  holds more ("This window shows 16 pads: the other N play but are not shown."); B28
  (parameters for 16 pads only) stands. Send to Drum Kit still sends all slices: slices past
  16 land on pads 17 and up with their keys, play from them and from the clip, and its Status
  line says how many are not shown.
  **Reviews:** round 1 (the code, and other DAWs' manuals and forums) and rounds 2 and 3
  (readiness) were folded in before the build; round 4 (2026-11-15, one fresh reviewer, no
  Blocker, five Majors) gave corrections that changed the design: a table is installed only
  for its asset's generation, a newer one waiting in one slot for its swap (C1); the pool
  stores twice the polyphony so a fading steal never cuts, and a slice voice starts in one
  call with no search (C2); the mirror comes with Slicer mode, not with the first reversed
  slice (C3, then Bram's rule above); Delay stays live in the Envelope pane with the switch
  off (C4); the top row's width measured at R1 for Bram (C5); a clicked slice plays as a
  strip key, without Latch or Grid assist (C6); the zero-crossing search takes a direction,
  the Playback snap keeping its outward one (C7); the asset's own length L as its own field
  before the mirror (C8); no gate on the Mode fade (C9); the detector at load only for Onsets
  (C10). **Decided during the build:** Bram said "build it entirely in one go", so the plan's
  stops were not waited for; these judgements are therefore still his: the slice fades (0.5
  ms in, 2 ms out) and the 3 ms snap window by ear, with the listening files in
  `~/.cache/slimphonic/live/slicer-listen/`; the regrouped panel's width (787 px, natural
  856; 787 x 502 after Send to Drum Kit) and the "Direction" pane that holds Reverse alone;
  the Sensitivity and Min length defaults (0.5, eight slices on a two-bar break; 50 ms); the
  slice knobs resetting on a double-click (the house rule) where the plan said a right-click;
  the bank pills on a row of their own above the Drum Kit's grid. Taken by the managing
  session: the detector at load only for Onsets (C10, 2026-11-15); the resampler's end-check
  cost accepted (2026-11-15); twice the storage for fading steals (C2); Sensitivity made a
  rank on 2026-11-16 (`SliceTable::passing_onsets`: the `round(n ^ s)` strongest of the `n`
  onsets in the play region), after the first law, a strength threshold, proved nearly inert
  (detected strengths bunch near 1). **Measured:** `detect_ranked` about 0.5 s per minute of
  48 kHz audio on power-saver (ten times the plan's mark; `detect` pays the same); the
  per-frame end check costs every pool 2-4 % (64 voices per 256-frame block: 237 to 246 µs
  cubic, 490 to 501 µs sinc); the Sampler's chord64 benchmark with slice playback within 1 %
  of the build before it; memory for 10 s of stereo 3.84 MB in
  Playback, 11.5 MB in Slicer mode (19.2 MB with band copies). **Accepted limits:**
  automation of Play Start, Play End and Sample Tempo lags in Slicer mode (B29; their hovers
  say so); a reversed slice plays forward until a Slicer build is installed, and inside the 5
  ms after a switch from Playback; an existing project gives one "refused its saved state"
  warning per Sampler track, losing nothing (parameters by name, the sample as raw PCM); the
  Grid snap follows the song tempo unless Stretch is on, while Beats and the timing readout
  use the Sample Tempo, so a snapped point can read as off the sixteenth; a slice file's
  fade-out ends at about 1 % of the level, not silence; `copy_into_samples` now names a taken
  copy "kick (2).wav" (`project::free_sample_path`, shared with the slice files). Shipped
  (master hashes): R1 `00a3d36c`, R2 `7cc52e8f`, S1 `4124074e`, S2 `9b0e25ae`, S3 `e2cd2b75`,
  S4a `a4ab1942`, S4b `0cb842e3`, S4c `5d496cbf`, S4d `d240ea31`, S4e1 `88a708ed`, S4e2
  `ebc1fa76` and `00091a70` (the Mode switch's one rule, `plays_as_slicer`), S5 `dc75f8dc`, S6a
  `93759861`, S6b `dac92034`, the Sensitivity law `a5277ef4`, S7a `347f92e2`, S7b `768d1fd6`, S8
  `b3b2e829`, S9 `2d0bf6e2`, K1 `6ad2cd7e`, K2a `4f440329`, K2b `71c4aa30`, S10 (these docs).
  Left out on purpose: warp markers (a slice point plus a target beat; decided after comping,
  since the Slicer and Stretch already cover most loop use, and the Slicer lays down what warp
  would need: ranked onsets, the table, editing on the waveform, the shared zero-crossing
  search), cutting a lane clip into clips, an effects chain per slice (one stereo output; it
  needs multi-output plugins), a Pitch method, "16 Levels", REX import, adding a point at the
  playhead while the sample plays.
- **20261117. Files dropped on plugin windows** — `plans/20261117.PluginFileDrops.md` (units
  1-10, built 2026-11-20) and `plans/20261120.XdndLiveTest.md`. Bram's ask: Sforzando must take
  a dropped file (an X11 solution that does not block Windows or macOS), no plugin may say
  "loaded" to a file it cannot use, `.vstpreset` files must be droppable. Decided: a file is
  offered to a plugin only when it says it can take it, never a blind `from_location`. CLAP:
  the preset-discovery factory declares file types and `get_metadata` names the plugin
  (`clap_host/preset_discovery.rs`, read lazily at the first drop, once per library, nothing at
  load or scan; the gate sits in `ClapMainThread::load_preset_file` and passes the found
  `load_key`; `FileLoad::NotOffered` carries the honest Status line). VST3: a `.vstpreset`
  whose class id is the plugin's (`vst3_host/preset_file.rs`, untrusted-input reader, applied
  through `load_state`, `load_file` on `Vst3Gui`, sandboxed through `LoadFile`). Window undo is
  format-neutral (`SavedPluginState::encode`/`decode_state`). `DropUse` is
  `Sample`, `Midi`, `OurPreset`, `Plugin`; our own preset on its plugin's window loads through
  the preset bar's reader, a MIDI file on an instrument window becomes a clip at the playhead,
  and the Generic tab has a "Load preset file…" pill for plugins that take files. Small cases
  built: several files fill consecutive pads of the Drum Kit and Groovebox (a kit imports), a
  project folder or `project.json` on the main window opens it (asking about unsaved work), a
  kit file makes a new Drum Kit track, and windows that take no files say so in one Status line
  (`widgets::note_misdrop`). The XDND relay (`embedded_gui/xdnd_relay.rs` pure,
  `xdnd_io.rs` I/O; `SLIMPHONIC_XDND_RELAY=0` turns it off) points winit's wrapper window's
  `XdndProxy` at a relay window and forwards or rewrites the XDND messages to the plugin's own
  window, or takes the drop itself over the bar; it is off for the Online libraries window.
  **Its X code has never run against a display: the pure logic is tested, the I/O is
  unverified, pending Bram's live test (`plans/20261120.XdndLiveTest.md`).** Probe of the
  installed plugins' declared file types (sandboxed child, an `.sfz` offered): Graillon 3
  `.patch`, ChowMultiTool `.chowpreset`, Zebralette3 `.h2p`, Surge XT `.fxp`, sforzando
  `.nonya` (a placeholder: it never takes an `.sfz` through preset-load, so Sforzando depends
  on the relay), Six Sines and Six Sines Seven Outs have preset-load but no discovery factory
  ("does not say which files it opens"); ChowKick, Dexed, Dragonfly x4, Fire, Odin2, TAL x3,
  TeAr, Vital and Surge XT Effects have no preset-load. Not built: positioned drops (onto a
  lane, a pad, the Browser as a library), dropping a `.clap`/`.vst3` to install it, dragging
  files out of the app (winit and egui have no drag-source API), the floating-companion
  variant of the relay, and any change of the drag cursor on windows that take no files (winit
  marks every X11 window as accepting). Windows and macOS: the plugin's own child window takes
  the drop with no host work, the relay seam is a no-op there (`docs/windows-port.md`).
- **20261119. Investigations** (`plans/done/20261119.Investigations.md`: read-only findings,
  each fix built afterwards as its own commit). **An automated EQ band not shown:** an Add or
  Multiply lane stamps the heard value and leaves the base, and the panels read the base; the panels
  and knobs now draw the heard value while drags still edit the set one
  (`EffectControl::shown_value`, `f0007619`, `d0ea24d8`, `61b97324`, `6bf2404f`). **A MIDI clock
  follower ~42 ms late:** the sender was right; the follower started at GUI wake plus a block plus
  the output latency. Start and Continue now carry their arrival time and begin the song as far in
  as it is heard after it (`AudioEngine::seek_anchored`, `213c5a9c`), with a Send or Follow offset in
  ms per mode (`send_offset_ms`, `follow_offset_ms`, `4f4d86a9`) and a phase lock (`ff7189e9`);
  a followed clock's tempo is a live override, not the project's (`7d95e3d9`). **GUI freezes and
  disk growth, one bug:** a Drum Kit playing samples from outside the project had them copied into
  `samples/` again by every save, each an extra " (n)" file fsynced on the GUI thread (884 MB in
  2.5 min measured). Fixed: an existing copy is reused (`dfa323ff`, `065363a7`), an autosave copies
  no plugin state's samples (`b3384332`), the Full autosave no longer fsyncs (`durability_of`,
  `13a7d557`); a slow frame names its cause in `slimphonic.log` (`FrameTrace`, `0624a2e7`); the
  unbounded folders are pruned on close (online downloads after 30 days, `05103409`; retired data
  folders, `RETIRED_DATA_DIRS`, `56b97a06`), and Clean Up keeps what a kept version names
  (`7761b0a7`). **The Transient Shaper's first hit:** see its entry ("2026-11-20"). **The Triadic
  Saw-Block under Chaos:** the tilt removed the clean wave's DC at any Chaos; option 1 taken, the tilt
  keeps the offset (`SAW_BLOCK_MEAN`, `785a7a07`). **Underruns while dragging a note during
  playback** (2026-11-21): a drag wrote every moved note each frame and bumped the notes' generation;
  it now writes only on a real change (`87b4615b`), and the stream-error line carries the time and
  counts a burst (`bcf280a5`). Cause not established; not built: ending the voices of notes dragged
  away from their pitch.
- **20261120. Structural findings** (`plans/20261120.StructuralFindings.md`, still in `plans/`; the
  build plan of the 2026-11-17 consistency review, built 2026-11-20). Bram's binding decisions: the
  same-key overlap fixes the restart only; a Group of all-muted members, Drum Kit pad edits in undo:
  leave. Shipped: S1 `52adc451` (every undo push capped at 50, `retract_revision` the one save-aware
  retraction), S2 `f13d068e` (every boolean `SLIMPHONIC_` switch through `env_switch`,
  `read_off_by_default`; the `NO_` switches renamed positive: `REALTIME=0`, `INHIBIT=0`,
  `SUPERVISOR=0`), E1a `94a57dc1` (`LiveFate`: a block settles a track's live ring in one place,
  always under the instrument lock), E2 `937ea510` (`forget_instrument_notes` for a swap and a
  restart alike), E3a `bdc6b9e2` and E3b `39003844` (`key_set::KeySet`, `AtomicKeySet`; the MIDI
  stage's `HeldNotes` is `StageKeys`, the MIDI thread's `DownKeys`), E4 `7030240b`
  (`note_queue::admit_with`), E5 `a2a57989` (`QUERIED_EXTENSIONS`), K1 `20976e70`
  (`widgets::ValueKnob`; the LFO-macher's private knobs went), W1 `eeb68218` (`WrapperBarOutcome`),
  W2 `d9bb1696` (`InstrumentWindowAction`), W3 `a28a7903` (a step carries the window that made it),
  W4 `f7201d94` (`edit_history::WorkingCopy`), W5 `e188e78a` (`menu_dismissed`,
  `Controls::rmb_deletes`), W6 `50e85a5d` (a keyed `PerScale`), W7 `729cc1ac`
  (`ui::test_geometry`), P1 `0c4d8d7e` (`MainThreadReport`), P2 `4ed3c7c4`, S3 `ccade789`, S4
  `3916540b`. The same-key units U1a (`3fb9fc55`) and U1b (`c1c03cf9`) were built and then replaced
  the next day by the "20261120. Two notes on one key" rule (next entry): U1b was removed
  (`acddc51d`) and U1c was settled there; a live key released over a clip note restarts that note on
  the release's own frame, behind the live off (`56a58fb7`, `9ffecb0e`; `docs/audio-engine.md`). Not
  built: E6 (one `push_live` entry point in place of the thirteen live wrappers on `TrackHandle`),
  E1b (a frozen track capturing its live keys; `frozen_record_blocker` still refuses), K2's Play
  helpers Strength knob, P3 (the mini-curve plugins still wrap `state_load`). Dropped (plan section
  4): "report once" latches, on/off param reads, an `anchored_menu`, a `NotesEnd` enum, a shared
  `DueQueue`.
- **20261120. Two notes on one key** (`plans/done/20261120.SameKeyOverlaps.md` v2). Bram's report: a
  short loud note inside a long soft one on one key left the key loud to the long note's end, and a
  soft note starting inside a loud one replaced it. Other DAWs mostly trim the earlier note in the
  editor; MIDI 1.0 leaves it to the receiver; our host sends note id -1. Decided (Bram): the newest
  note owns the key, a playback rule only: no note is trimmed in the data, the piano roll keeps and
  draws overlaps, old projects and `.mid` files load as saved. Shipped, unit A `2bdaffc4`: the
  published copy of a track's notes (and the audition's) is cut at the next same-key start,
  `cut_same_key_overlaps` in `schedule/placed_notes.rs`, called by `PlacedNotes::new` and
  `clip_alone_notes`; of notes starting together the longer, then the louder, is kept; the key ends
  at the newest note's own end and an older note's later end is never sent or restarted. One O(n)
  pass per publish on the GUI thread; the audio thread lost U1a's code. Unit B (one owner check
  across clips, live keys and a Group's output) was dropped on 2026-11-21: it needed six key sets, a
  per-block collect and sort on every plain track and seven rewritten tests. So between sources there
  is no rule: each on and off is passed as written and the instrument decides (`acddc51d` removed
  U1b's Group exception). Account: `docs/audio-engine.md`, "Two sources on one key" and "Two notes on
  one key of one track".

**Sampler Stretch pane: Length and the file's tempo (2026-11-21, `plans/20261121.SamplerStretchPane.md`).**
Shipped as proposed. The Tempo field and the halve/double pills are gone; one Length row (bars,
a knob flush right) edits the Sample Tempo through the bars it implies, snapping to a ladder of
bars (to whole beats with the precision key) and resetting to the automatic length on a
double-click. The Slicer's Beats method uses the same row. A WAV with its own (ACID) tempo gets
a small line "Was 90, now 65 BPM" under Keep onsets, from a per-sample cache. No param or
project-file change; the panel is 20 px lower than before and as wide.

**Ableton Link (2026-11-19..22, `plans/20261119.AbletonLink.md`).**
Built as proposed, one unit at a time; Bram's answers are binding and listed here. Decided:
Link's source and its one dependency (asio) vendored unmodified in `third_party/ableton_link/`,
our own small C++ shim compiled by `build.rs` with the `cc` crate (no cmake, no bindgen, no
`abl_link` wrapper, whose `LinkAudio` object and missing `try/catch` were the reasons against),
always built on Linux (no Cargo feature) and a stub elsewhere; GPL-2.0-or-later Link under the
app's GPL-3.0-or-later, notices appended to `THIRD-PARTY-LICENSES.txt` from
`third_party/ableton_link/NOTICE`; the name always "Ableton Link" in full, state shown as
Enabled or Disabled, no badge or logo. Scope: tempo, beat and phase, a quantized start, and an
opt-in Start Stop Sync; Link 5 Arrangement Sync and Link Audio are out. Tempo: a peer's tempo is
a live override in `tempo_row.external_bpm` (the project's tempo sits underneath and returns when
Ableton Link goes off, not marked changed); the user's own edit changes the project and the
session both; the Tempo Track is disabled while a peer sets the tempo; Follow MIDI clock moved to
the same rule; Send MIDI clock combines, Follow excludes. **Trim instead of slips:** v01 planned
one-frame playhead slips to hold phase; the shipped lock is Follow's PI controller turning the
phase error into a tempo trim of at most 0.5 %, because a slip is a discontinuity a sustained
sample can click on, the trim reuses the map publication and playhead rescale a flat-to-flat
tempo change already has, one controller serves both syncs, and the sound card's clock offset
(tens of ppm) is far under the cap. Cost: an unwarped long sample clip drifts from the grid by
the trim times its length (3 ms a minute at 50 ppm), and a take recorded under the trim is
short or long by the same amount, so a take is stretched after Stop to the project time it
covers (`take_drift::TrimTrack`, `DriftCorrection::with_trim`, in the device-drift resampling
pass; Follow MIDI clock takes too). The lock compares Link's beat with beats *played* since the
latest start (`beats_played`), so loops and seeks are no error. Play beside peers is a quantized
launch on the session's bar (the engine holds an anchored start up to two bars plus 1 s ahead,
`seek_anchored_within`); alone, Play and the count-in work as before. A seek beside peers keeps
the place in the bar. A take recorded at a session tempo different from the project's offers,
with one click, to adopt that tempo (one undo step, no restretch question). Shipped:
everything above, with the one Link tick per callback behind an owner claim and `Published`
(`docs/audio-engine.md`), the sync menu's checkbox and Start Stop Sync, the peer digit, tooltip
and no-peers hint after 10 s, the Play button's launch fill, and the saved settings
`link_enabled` and `link_start_stop_sync`. Where the build differs from the plan: the lock
holds within 0.25 ms in simulation (the plan said 0.2 ms; the shared law settles slightly off
under steady drift, and retuning it would change Follow too) and a latency step is back under
1 ms within 5 s (plan: 3 s; the trim cap is 5 ms a second); the launch's safe lead is a 50 ms
constant, so about 2-3 % of presses wait one bar more; the anchor's ahead limit is per caller;
the align counter is its own number; a seek while our launch waits announces stop and start in
one frame (a peer may see the stop); the take correction covers device-input takes and not a
take from an internal route; the adopt offer skips the restretch dialog. The field cap of
`SlimphonicApp` went 117 to 118 for `LinkState`. **Open:** Link's tick evaluates at the raw
callback time plus latency while the GUI's lock reads the drift fit's heard time (a possible
constant offset on a jittery backend); a launch the engine hears late (a stream rebuild
outlasting the wait) leaves the references wrong until the lock corrects it. **Never checked
by a person yet:** everything on screen and every manual check (`LinkTesting.md`); nothing was
measured against a second app, and the 0.25 ms figure is in simulation. Before the first
release that ships it: the mail to Ableton about the naming (the plan's Appendix A) and a
release tag whose source includes the vendored Link, asio and the shim.

- **20261121. Slim Piano** (`plans/20261121.SlimPiano.md` v3 with Bram's answers, the build log
  `plans/20261121.SlimPiano.decisions.md`, the review `plans/20261122.PianoCoreReview.md`; built
  2026-11-22; listed as a bundled plugin and its three sets (grand, upright, electric, 34 MB)
  committed the same day, the catalogue entry still to file). A sampled grand and an electric piano in one CLAP
  instrument, `plugins/slimphonic_piano/` over `crates/piano_core`, with `crates/string_resonance`
  and `crates/chorus` and the offline `tools/piano_set_builder`; where each lives:
  `crates/CLAUDE.md`, `plugins/CLAUDE.md` ("The Slim Piano"), `docs/ui-layout.md` ("The Piano's
  panel"), `docs/code-map.md` ("Tools"). **Decided (Bram, 2026-11-21):** a concert grand first;
  small ("a lot smaller than 80 MB"; the plan aimed at 15-25 MB per set); standalone, no Luthier
  dependency; the electric piano in the same plugin and engine with Tremolo, Chorus and Drive
  knobs only while it is the sound; the unison from the neighbouring root, scaled by Width; build
  everything, record every sound decision with its measurement, and correct by ear later.
  **Shipped.** The grand is Accurate-Salamander (Salamander by A. Holm, remastered by
  C. Yamauchi, CC BY 3.0) cut by the builder; the electric is the mda ePiano's data (P. Kellett,
  MIT), 31 files, 1.3 MB, no Wurlitzer. Engine: one voice per note (a blend pair of two between
  layers), the nearest root re-pitched with the tuner's stretch kept, sample-accurate, the
  strike-seeded variation, a two-stage decay re-applied over each flattened loop plus an ageing
  low-pass, damper and sustain, sostenuto and soft pedals, a resonance bank, the grand's unison
  and Width, release and pedal noises (Mechanics), and for the electric Drive, Chorus and Tremolo.
  The electric's chorus sweeps a triangle and runs its wet through a 150 Hz low cut (Bram, 2026-11-23; `crates/chorus` lost its plain-sine `Lfo` path with it).
  The plugin has 14 parameters (ids and state version 2: `plugins/CLAUDE.md`), two engines so a
  Sound switch cuts no note, a panel with the selector, six knobs, a second row of
  three electric-only knobs, a credit line and a failure line (factory presets were built and
  removed 2026-11-22 on Bram's call; Touch renamed Dynamics). **The measured set** (`S1`, scored against the full 16-layer patch, release,
  power-saver): **4 layers, long notes, Vorbis q6, `blend_secs` 0.3 s**, 13.5 MB on disk (plus
  1.3 MB electric), 141 MB in RAM, loaded in 0.33 s on 4 threads and 1.12 s on one. The runner-up,
  the plan's 4 x medium, is 8.8 MB and 92 MB but its held-note level is 2.33 dB RMS off the
  source against 1.66; 5 layers x long (3.19 timbre against 3.48) needed 177 MB and 1.6 s on one
  thread; length decided the sustain score, layers the timbre. q6 is 0.23 dB (third octaves) from
  the WAV set in the top two octaves; 0.3 s agrees with 0 after 0.45 s and is smoother in the
  strike, and the infinite blend combs a partial by 7 dB. Whether these sound right is
  Bram's to judge: the scores are numbers against the source, not listening.
  **Judgements the build made** (each with its numbers in the decisions log):
  the grand's source files are level-equalised per layer (`vol_factor.txt`), so a choice by loudness
  picked arbitrary layers; the builder takes the layers whose SFZ velocity ranges hold evenly spaced
  velocities (a layer's `velocity_centre` is the middle of its range) and the engine sets level by
  the Touch law, the source's own law `(1 - 0.985) + 0.985 v^2` kept as `f + (1 - f) v^p` with
  floors -24, -32, -36 dB over Touch 0, 0.5, 1 (largest step 0.43 dB at C4). Real piano tails are
  partly noise and beating strings, so the loops are loose (normalised correlation about 0.4; at a
  strict threshold almost no note had one) and every tonal note gets one; the load-time cross-fade is
  equal-power for the seam's measured correlation and as long as the mismatch asks (half the loop
  x min(mismatch / 1.414, 1), at least 5 ms; real fades 0.05-0.35 s), and 20 ms windows at the wrap
  differ from the loop's mean by -0.24 dB median, -9.4 to +6.4 dB across 118 loops: the spread the
  untouched loop range has too. The softest layer's tail was noise and rumble raised by the
  source's level equalisation (a 12.4 dB step at C4 between v31 and v32): at the four roots where
  it sits over 2 dB above the next layer's (C2, C4, D#6, D#7) the builder takes the sound after
  0.4 s from the next layer's recording of that key in an equal-power fade; C4's step is 1.5 dB
  now, C6's 3.4 dB is left. A blend pair's weights are divided by `sqrt(1 + 2 w1 w2 rho)` with
  `rho` the measured correlation of the two layers' strikes (equal power only holds for unrelated
  takes) and its tilt is the measured shelf that takes a voice to the next layer's brightness,
  capped at 6 dB, so some steps between layers stay where they differ by over 12 dB. The decay is
  fitted per file, flattened out of the loop span at build time and multiplied back by the engine
  (the level is continuous at the loop start; held 10 s at v100, the largest 250 ms window differs
  from the source's own note by 1.4 dB on A0, 3.5 on C2, 7.3 on C4 and 20 on C6); the ageing low-pass half-lives (A0 8 s, C2 1 s,
  C4 0.35 s, C6 8 s) were fitted to the source's centroid. The source instrument (a Yamaha C5) has
  full dampers to E6, a half damper on F6 and none from F#6: the damper T60 runs 0.9 s at A0 to
  0.22 s at F6 (0.4 and 0.1 until 2026-11-22: Bram found the release too short) and F6 acts as a half pedal (damper, bank and release-noise rule). The resonance bank
  is fed 0.8 * 3.16 * level^2 of the voices' mid sum (default 0.5 is 2 dB under the first law's top; Resonance 1 is
  10 dB over it, from 2026-11-22; it was linear, 0.8 at 1), its strings freed by the pedal, held keys and sostenuto, strings above F6 always free.
  The unison is the plan's -6 dB at 0.5-2 cents; its mono check **fails on the real grand** (C6: a
  50 ms window 9.7 dB lower, at 150-250 ms where the note is 32-40 dB down; C4: one third-octave
  band 3.17 dB lower against a 3 dB limit) and -8 or -10 dB does not cure it, so the numbers stay
  and the check is the `#[ignore]`d `mono_check_real_grand`; if a thin moment in the mono sum of
  high notes is heard, a 300 ms unison fade-in is the next thing to try. The noises play at the
  source's own, quiet level (release -37 dB, pedal down -39, up -45 re the files, notes at their
  equalised level; Mechanics 1 was that level, the default 0.3; since 2026-11-22 the gain is 4 * m^2, so 1 is 12 dB over it and 0.3 about as before), from a pool of their own
  that never takes a note's voice and never feeds the bank. The electric reads mda's data as it is:
  mda's 50-frame loop cross-fade is not baked in (the engine's fade does it), three real layers
  with ghost layers at the top two roots, one exponential per sample from mda's own formula, and no
  flattening of the loop. **Drive** is the soft clip `SoftClipCubic` through `Adaa` (+0..12 dB in,
  the same gain out): a quiet note passes at unity (under 0.05 dB), loud playing compresses, with
  **no make-up gain** (a static make-up would lift every soft note; a full-scale tone at Drive 1
  loses 12.9 dB; chord rms -0.31, -0.59, -2.02 dB at Drive 0.25, 0.5, 1) and odd harmonics only;
  the folded line of a 5 kHz full-scale tone at Drive 1 is -30.1 dB against -19.7 bare (first-order
  ADAA, no oversampling). Bram chose to build Warmth's make-up on a 32-frame grid too (A) and the
  piano's own Drive (C): `warmth` now computes its make-up once per 32 frames (the Drum Kit's and
  the Transient Shaper's pinned renders moved by at most -57 dB re peak, level 0.002 dB, and were
  re-pinned; Drum Kit's Warmth 121.6 to 96.9 ns per stereo frame). The **chorus** is the house
  law (`mix_law`: the dry stays at full gain while the wet rises to full at mix 0.5, the classic
  chorus, then fades to vibrato at 1), reached by the piano's knob on its first half (0..0.5; the
  top is +2.98 dB, never vibrato), voiced 0.6 Hz, 11 +- 4 ms, 90 degrees apart; the first build
  was a plain crossfade, which dips 3 dB in the middle (Bram's call, 2026-11-22).
  **CPU** (power-saver, `bench_piano_engine` in one process on 2026-11-22; the clocks swing 2.5-3x
  between runs, so the figures are of one run): R1, 64 held notes with 32 blend pairs, 16 unison
  voices, 16 noises and the bank awake: median 910 us (17.1 % of a 256-frame block at 48 kHz, p90
  1517 us) against the budget 640 us (12 %): **missed**; without the blends 660 us, notes alone
  469 us. R2, a pedalled ten-note chord restruck: median 290 us (5.4 %) against 213 us (4 %):
  **missed** (the same chord struck once 222 us, 4.2 %). R4, the electric's three effects
  against the plain electric chord: 16.8 us in this run and 15.0 us through the `.clap`
  (`bench_piano_voices`) against 20 us: **met** (the first Drive made it 31.3 us). No sound was
  changed for R1 and R2; one bit-identical saving was made (a looping voice past its loop's end
  took a 64-bit modulo per cubic read, now one per frame; 3-10 % of a block).
  Bram, 2026-11-22: the missed R1 and R2 budgets are accepted as they are until the piano is
  found too slow in use; no sound is traded for CPU before then.
  **Differs from the plan:** length long, not the medium its Balanced set named; the layer choice
  and the manifest's `velocity_centre`, `kind`, `noises` and the per-gap measurements (the plan's
  `velocity_max` and a level rule); the Touch law and the morph position taken from the velocity
  itself, not the plan's dB law and `v^e`; a coherence-corrected blend; the loose loops; the unison
  mono check failing; Drive and the chorus law as above; the engine measures nothing at `new`
  (`balance` runs in the builder: 20 ms to 0.06 ms); the alias test is weaker than the plan's
  (the cubic's images are asserted under -25 dB, not the plan's -60: a top root with partials to
  16.8 kHz measures -31 dB).
  **Not done.** Release velocity: `clap_plugin_support::NoteEvent::Off` carries it since
  2026-11-23 and the release noise follows it (the note-expressions entry); no Wurlitzer;
  the per-instance failure line is per plugin name, so a healthy second Piano clears a failed one's.
  **Never heard by a person:** every sound judgement here (the loops, the pp notes, the unison,
  the resonance level, Mechanics, the presets, the electric, Drive's loss of loud level, the
  chorus voicing) is provisional. The built sets are in `~/.cache/slimphonic/live/piano-sets/`,
  the listening files per unit in `~/.cache/slimphonic/live/piano-listen/` (`S1`, `T4`, `E6`,
  `E7`, `P3`, `D2` ... each with a `README.txt`) and the decisions log (one table per unit:
  what was chosen, the alternatives, the numbers, what to listen for) in `plans/`; none of them is
  in git.
  **Loop wobble (2026-11-22):** the grand's held tails pulsed (C4 with unison 7.6 dB peak to peak in
  the 25 ms level against 3.1 dB for one voice; 17 dB in the left channel). Two causes, two engine
  fixes, no new sound: (1) the unison voice reads the neighbouring root, whose tail holds more of
  its strike than the note's, so it rose from its designed -10 dB to -2..-7 dB and beat with the
  note; `ageing::Cap` multiplies its gain by `min(1, decay_note(t) / decay_own_file(t))` (both
  fits from the manifest, each at its own pace through its file, never a boost, frozen from the
  unison's loop start, where it follows the note's decay); (2) each lap of a loop replayed a slice
  of the note's own beat plus the fit's error, a tremolo at 1/loop length (1.2-2 Hz): `set::level_loop`
  divides the span by its own 50 ms level (both channels in power, so the image stays; the
  window wraps round the loop), normalised to the level at the loop start, for every looped file.
  Follow-up (review): the levelling runs AFTER the cross-fade (before it, the fade slid the loop's
  last ~30 % back to the unlevelled envelope before the loop), the turn-up is limited to 10 dB
  (`LEVEL_MAX_GAIN_DB`; measured largest turn-ups 12.4 dB at most, the soft layers 10.9), the
  unison's cap is not built for a decay that is `from_strike`, and the ears are levelled
  together (each alone cut the worse ear's and the balance ripple by half on the grand but
  turned up more; never chosen by ear; the switch for it went 2027-01-01). The electric is
  untouched
  within 0.4 dB. What is left is the unison's own beating (a unison at -10 dB swings a partial by 5.7 dB by
  design) and fast stochastic beating in the soft layers. Numbers: the decisions log.
  **The Upright (2026-11-22):** a third sound, Grand | Upright | Electric (Sound 0, 1, 2; three
  engines; the manifest says `kind: grand`, the engine tells only the electric apart). Notes from the
  Meta Piano (Meta Open Sound, CC0 1.0: 88 keys x 4 real velocity layers, 48 kHz / 24 bit, an
  upright), key-release and pedal noises from Upright Piano, Knight of the Versilian Community
  Sample Library (sampled by Simon Dalzell, CC0 1.0); **both are credited** in the set's
  `CREDITS.txt`, the README and the panel's tooltip. Chosen by Bram's ear from a trial of both
  sources; Meta over the Knight's notes because it has four real layers (the Knight two). Built
  with the grand's recipe: 4 layers, a root every minor third on the grand's roots (21, 24, ...,
  108), long, Vorbis q6: 16 MB of notes and 1.1 MB of noises (52 files: a release noise for each of
  the Knight's own 44 keys, its F1 left out for being at -75 dBFS rms where the quietest real one
  is -70, and four pedal-down and four pedal-up takes), 140.7 MB in RAM, 425 ms alone. The noises
  are voiced against the notes to the grand's levels (re a v100 middle C: release -46.3 dB at
  Mechanics 0.3 and -25.4 at 1.0, pedal -72.2 and -51.3, both within 0.1 dB of the grand's) by
  `release_db` -12.9 and `pedal_db` -36.4 in `sources.json`. The Meta C8's stored tuning was
  +43 ct, the strongest of three detuned strings in a 0.1 s window; the strings' centroid over 0.5 s
  is +36 ct in all four layers and the roots below it run +23, +27, +32 (A7, A#7, B7), so
  `cents_override` stores +36. All three sets are loaded at start: 285.3 MB and 571 ms on three
  threads (grand 142.6, upright 140.7, electric 2.1 MB). An engine with nothing to play costs 0.15 us
  per 256-frame block, so the third is free while idle; `bench_piano_voices` against the committed two-engine `.clap`, interleaved (power-saver): worst 1064 us against 1058, chord10 406 against 404, chord10 held 286 against 289, electric_fx 233 against 233, 0.99-1.01x everywhere.
  The builder gained `--noise-source`, `--root-step`, name patterns and per-layer ranges (`kind:
  named`) and now writes each set's README, LICENSE and CREDITS.txt from
  `tools/piano_set_builder/texts/`. Committed and listed with the other two sets on 2026-11-22.
- **20261122. A note's own Pan, Tuning, Pressure and Brightness in the bundled instruments**
  (`plans/20261122.NoteExpressions.md`; built 2026-11-23 in units A, B, C and three review-fix
  units). Bram: every bundled instrument answers Pan and Tuning per note, Brightness is the
  cutoff (a tilt on sampled instruments), Pressure a swell; Luthier left out (on hold). One rule
  everywhere: neutral values (pan 0.5, tuning 0, pressure 0, brightness 0.5) leave the output bit
  for bit as it was and skip the work; no pin moved. Shared: `crates/note_expression`
  (`NoteExpressions`: `set(kind, value)` in CLAP's ranges, `tune_ratio`, `next_gains` = the
  balance law, (1, 1) at centre, times a 0..+6 dB swell, ramped 5 ms; `tilt_gain` and
  `cutoff_ratio` on one geometric ramp, so no power per frame; a value set before the voice's
  first frame is its starting value, not a ramp; `ramp_to_neutral`; `Tilt`, 2 kHz first order,
  +-12 dB nominal) and typed kinds in `clap_plugin_support` (`ExpressionKind`,
  `NoteEvent::Expression { note, kind, value }`, `NoteEvent::Off { note, release_velocity }`).
  The host sends key and note id -1, so an expression addresses the newest note on its key, not
  every note on it as CLAP words it (a conscious choice: an older note under the pedal keeps its
  values). Built: A `c74de53b` (`resampling::Voice` holds the expressions,
  `VoicePool::express_newest` / `express_where`; the Drum Kit and Groovebox), B `02cecdf4` (the
  Sampler, slices too, a slice's own pitch times the tuning; the Triadic Synth:
  `AudioState::express`, tuning moves pitch, key tracking and comb, gains on the voice sum over
  the oscillators' own pan, brightness scales the cutoff by up to 3 octaves and does nothing
  with Filter Type Off), C `89db23a7` (the Slim Piano: `Engine::express` queues the event on a
  `FrameQueue` for its frame and reaches every voice of the note, main, blend partner and unison;
  brightness folded into the voice's one tilt; the bank and the noises untouched; the release
  noise follows the key's release velocity, 127 against 13 about 20 dB apart, none sent = 64 as
  before). Review fixes `8e7400c9`, `81387f92`, `a05480ff`: a Triadic legato or glide-back note
  starts neutral; the tilt filter is cleared the frame brightness lands on neutral; a Keys Keep
  Tempo voice delays every kind until its effect reaches the output (`DelayedExpressions`, a
  ring of 36 per kind; a full ring keeps each kind's last value; tuning by `lead` in Bypass and
  by `(2 - pitch) * half_block` in Stretch, exact for the pitch at the note-on, up to about 24 ms
  off after an octave retune); every layer of a Drum Kit hit and its release layer take the
  note's values, a note-on that picks no layer leaves the ringing hit alone; a Piano expression
  goes to the sound its note started on (`key_sound`) and skips stolen notes. Cost at neutral:
  inside the noise (64 sample voices +2 to 3 % cubic, +1 % sinc; the piano within +-4 %); all
  four on every piano note about +1 %. Known and left: the tilt is lopsided (+12.5 dB up, -8.4 dB
  down at 8 kHz; mirroring it is a filter change, the piano's own tilt shares the form); a
  note's own pan is placed after Width on the Grand and Upright (a panned or swelling voice
  renders after the summed side stage and narrows itself first), so a hard-left note is hard
  left at every Width; tuning a
  piano note up also shortens its decay; each `resampling::Voice` carries the 1.2 KB ring inline;
  the Arpeggiatore passes expressions through but its generated notes on other keys get none.
  Not built: N6 (the lanes showing what an instrument answers, VST3 instruments).

- **20261123. Slim Chorus** (`plans/20261123.SlimChorus.md` v3; units C0 to C3). A bundled CLAP
  effect, `com.slimphonic.chorus`, on `crates/chorus` with the tempo values in `crates/note_values`.
  Decided by Bram: B1 knobs plus a Type switch (Classic, Ensemble, Wide); B2 Classic is Juno-style
  (triangle LFO, right side inverted, shallow); B3 Ensemble has the Rate LFO plus a fixed 6 Hz
  shimmer; B4 Wide's cross-feed is at half strength, so mono keeps reduced level; B5 Low and High
  cut on the wet only; B6 Mix full range (50 % the full chorus, 100 % the wet alone, the send
  setting); B7 extras Width, tempo-synced Rate, Colour (the Warmth stage), no Feedback. Code:
  `crates/note_values` (C0), `crates/chorus` topology and clock (C1a to C1c), `plugins/slimphonic_chorus`
  (`lib.rs`, `tone.rs`; C2a), registration (C2b), the panel `src/ui/chorus_ui.rs` (C3: the Delay's
  pattern, one row Chorus | Tone | Out (Tone: three label-and-small-knob rows); the Delay's rate, Free/Sync and cut-knob code lifted into
  `ui/widgets/rate_control.rs` so both panels share it). Left for Bram's ear (`plugins/slimphonic_chorus`
  listening files in `~/.cache/slimphonic/live/chorus-listen/plugin/`): each Type's base delay and
  maximum depth, the shimmer's amount, Wide at cross-feed 0.5 against 1.0, Colour's strength (Warmth
  was tuned on drums), the Low cut default, the Type trims. Review findings (engine and plugin
  reviews, no Major) are queued as C1d.
- **20261123. Performance pane rework** (`plans/20261123.PerformancePane.md` v01; units P1 to P5, see
  `git log --grep="Performance pane P"`; built 2026-11-24; all of it shipped). The ask (Bram, after playing with it): a narrower
  pane without the on/off buttons, Velocity that no longer moves Flam's grace notes alone, Chance on
  the Arp's steps rather than on the long notes under them, a standard DAW frame, and no Played view
  button. Decided (Bram, 2026-11-23): off is a value of each section (Arp and Strum with "Off"
  first, Flam Time or Level 0), so every section switch and its project key leave; the chain runs
  Arp, Chance, Velocity, Strum, Flam, Humanize (velocity jitter survives a Range of 0); Chance Skew
  and Protect root read the written chord and each Arp step rolls on its own; Print without Arp,
  the stored Velocity centre and the Reset centre pill are removed (Chance can no longer be
  printed from the written notes); layout B, titles above the rows, about 170 px (166 built);
  Pan and Tuning get a Randomize row; the Arp Rate is a knob through the shared `division_knob`;
  the pane is a window frame with its shadow to the left and below, and the Played view button
  goes (the view stays on). Decided (Bram, 2026-11-24, replacing the plan's first answer on
  "Clip skips other MIDI effects"): the pane's visibility must never decide whether an effect
  plays, so `Performance::enabled` stays in the model, on, written by nothing in the UI, and the
  toolbar button only shows or hides the pane (`MidiClip::show_performance_pane`); the checkbox
  defaults to unchecked, saved only when ticked, so no track surprises anyone; a section at its
  default costs no CPU, which is why "nothing is on" is derived (`Performance::is_neutral()`, the
  first line of `perform`) and not stored. Built otherwise than the plan says: the Arp's pattern
  dropdown spans the row with Rate and Range on a line under it; the Arp Rate knob shows no value
  inside, its caption reads the division; the default piano roll window is 760 x 640 so the pane
  needs no scroll. Account: `docs/session-model.md`, "MIDI clip performance"; `docs/ui-layout.md`,
  "The piano roll's performance panel".

## Effects "Vocal" group and effect categories

Decided (Bram, 2026-11-26): TAL-Vocoder and Graillon were lost in Other, so the Effects tab has a
Vocal group (`EffectGroup`, `plugin_category.rs`) for `vocoder` (a non-standard CLAP feature
TAL declares, kept in `EXTRA_CATEGORY_FEATURES` beside the header mirror), `pitch-correction` and
`de-esser`. Any non-bundled audio effect, CLAP, VST3 or LADSPA, takes the same right-click
Category menu as instruments (one generic `category_menu`); the choice is saved in
`settings.json` as `plugin_effect_categories`, aliases handled as for
instruments. No catalogue curation for effects.

## Zuiver pitch-correct

Plan `plans/20261127.ZuiverPitchCorrect.md` (v09, built 2026-11-28 in units U2 to U5d on branch
`zuiver`; the account of the code: `plugins/CLAUDE.md`, "Slim Zuiver pitch-correct", and the crates'
sections in `crates/CLAUDE.md`). An audio effect that pulls a voice to a set of notes, with a note
input of its own; two engines behind Mode: **Fast** (our TD-PSOLA, `crates/psola`, to sing
through) and **Precise** (our phase vocoder, `stretch::pitch`, for a recorded vocal); no Rubber
Band, no Voice selector, no listening files.

Decided (Bram, 2026-11-27/28): name "Zuiver pitch-correct" (descriptor "Slim Zuiver pitch-correct", the app drops "Slim "; CLAP id `com.slimphonic.zuiver`);
**D-F** Fast's floor is 100 Hz and Precise's 70 Hz (one `PitchTracker`, the floor a construction
argument; below it a Fast voice passes untouched, never tracked at its octave); **D-L** Fast clamps
the correction to +-400 cents (covers every gap of a scale or a triad); no host song-key extension:
Notes is written from the song key at insert (`add_effect_to_chain_at`, inside the insert's own undo
step; paste, duplicate, undo and project load restore the slot's own notes) and by the panel's
"From song" pill (one undo step), never automatically after that; in another host Notes defaults to
D minor. MIDI On replaces Notes by the played notes (held chord; a released note lingers for Linger
sixteenths, 0..16, 16 is Latch; with nothing held, lingering or latched, nothing is corrected: since 2026-11-28 there is no fallback to Notes, MIDI Off alone is the Notes set); the
clears (stop, start, seek, MIDI Off) run after the block's events; a loop wrap clears nothing.
Live play into an open effect window (a live queue on the slot, a `LiveTarget` on the route): built 2026-11-28 and removed the same day, in favour of "This track" and routed sources (Bram): an effect gets notes only from its selected source, and live keys always go to the focus track's instruments.

Built otherwise than the plan says: Fast's latency is 30.4 ms (1461 frames at 48 kHz, 4 to 8 ms
over the plan's 22 to 26 ms estimate, inside the 31 ms stop rule; since 2026-11-28 20.2 ms, 970 frames: the mark is chosen after its segment length, the lookup holds the newest stamped estimate forward and the correlation window ends at the mark, Bram; Voice above 0 cuts a grain to one input period either side of its mark, so the +-3 dB comb at +6 is gone) and Precise's 106.7 ms (5120
frames, not about 85 ms: a block's work is split over the interval after it so no call carries a
whole block, 13 to 17 % of the 64-frame budget against 40 % unsplit); the Mode hover says both. U4b
was split in three (correction, MIDI and Linger, Precise wired in) and the dedicated panel came
last. Review-driven changes: Precise turns the phase per peak, not per bin, and resets its turns
only after a quiet window; Fast reseeds a mark that lies off the pulses (an octave slip recovers
within two periods); a note onset obeys Glide; the arrival rule (a quick centre for 150 ms after a
note change, see the open decisions); Zuiver sleeps when idle; Fast works at 16 to 192 kHz.

Precise's slew limit (Bram 2026-11-28): the applied correction changes by at most 700 cents per second (`PRECISE_MAX_CENTS_PER_S`; a semitone takes 143 ms, a hard-tuned 50 cent vibrato is only partly followed), because overlapping 85 ms blocks cancel across a faster change; lowest 5 ms level on a high glide with vibrato 0.55 / 0.74 -> 0.83 / 0.85 (hard-tune / defaults). Fast has no limit.
Precise's strictness (Bram 2026-11-28 ~22:50): the base is 1200 cents/s (a semitone 83 ms) and the limit fades out with the Glide snap blend (`1200 / snap`, Glide 0 to 10 ms), so Glide 0 has none (full robotic; lowest level on the high glide 0.55 hard-tune, 0.78 defaults; the hard-tune bar dropped from 0.8 by his decision).

High notes (H1, Bram 2026-11-28): no correction above about 940 Hz (A#5), faded out from 830 Hz
(G#5), the voice handed to the untouched signal from 950 Hz until it is under 900 Hz again; it
ends the tracker's chatter at its 1060 Hz edge (a singer loses the correction on the top octave
of a soprano's range, not the voice).

Open decisions for the owner (Backlog, `plans/20261109.Backlog.md`):
- **Fast latency about 20 ms** instead of 30: use the newest stamped estimate instead of waiting for
  the tracker's worst-case lag (R2), pick the mark after the segment length is known (R1) and
  correlate behind the candidate (R3); cost, the correction lands up to one output period late (12 ms
  at the floor, 5 ms at 200 Hz). Recommended R1+R2+R3, not built.
- **Voice comb (the Character parameter, renamed Voice 2026-11-28):** +-3 dB at +6 in Fast; taper each grain to zero at +-P_in and divide by the
  window sum; also trims about 2 ms of latency. Recommended, not built.
- **Vibrato and Glide (the Speed parameter, renamed Glide 2026-11-28):** at Vibrato 100 only the slow centre (3 Hz split) is corrected,
  so Glide below about 150 ms changes little and a scoop into a note passes as wobble. Decided (Bram 2026-11-28): the default is 0, the method stays.
- **Arrival trade-off:** a quick centre makes a singer arriving 40 cents off settle in 25 to 30 ms
  (was 85 to 168) but note changes got rougher in the sung-line test (the four loosened bounds:
  Fast 18 and 14 cents, Precise 38 and 25); revert recipe in the Backlog.
Round 2 (Bram, 2026-11-28, `plans/20261109.Backlog.md` Z-UI2): Speed is now **Glide** (the time to
the note: higher is slower) and Character **Voice** (a centre-origin knob), no backward compatibility;
The MIDI parameter defaults to off (2026-11-29): a fresh Zuiver opens on Fixed, with the song key as its Notes. From midi with nothing held, lingering or latched corrects nothing (the fallback to the Fixed set is
gone); the keyboard shows only what the choice selects and is not clickable under From midi; Mode's
pills sit side by side; the Feel pane is **Character**; Glide, Amount, Linger and Voice are L knobs;
the piano is twelve equal columns over a semitone row shaded like the piano roll's rows.
Known limits (not decisions): Precise's vowel colour at large shifts on higher voices, its smear of
quick note changes, a loud burst right after a phrase not transparent until a quiet gap, the
tracker's octave limits (`plugins/CLAUDE.md`).

## Loudness chart as one widget (Bram 2026-11-28, `plans/20261109.Backlog.md`)

The Master's chart and the Recording dialog's and Bus window's Level row are one widget
(`ui/widgets/loudness_chart.rs`) that owns the mode (LUFS, dB, dB(A); a click cycles and restarts the
curve), draws "<value> <unit>" inside the canvas (value right-aligned in a fixed slot) and fixes the
timings per mode: no caller chooses ballistics. LUFS became short-term (3 s, `metering::LevelMeter`, thirty
100 ms sub-blocks; the momentary value is gone, nothing else read it), dB is the momentary peak, dB(A)
stays 400 ms. Each capture runs its own `LevelMeter`; the full-scale light keeps its own peak hold. The
Master chart spans the knobs and the connector; the mode is not saved.

## Waveforms drawn by the square root (Bram 2026-11-28, `plans/20261109.Backlog.md`)

Every waveform's vertical size is the square root of its peak, so a quiet take is visible
(-40 dB draws 10 %, -20 dB 32 %). One small crate, `crates/waveform_scale`, holds the law and a
`DEFAULT` constant; flipping it reverts the whole app to linear or to dB (linear from -48 dB). The
alternatives weighed: linear (the old look: quiet material is a sliver), dB (loud material becomes a
solid block, and -48 dB of range is mostly noise floor) and the average of linear and square root
(a compromise nobody asked for). Gain applies before the law, so turning a clip up still grows it.
No setting and no control: the owner wants one house look, with the constant as the escape hatch. Overlays that show a gain (fades, envelopes, the Wummsgeber's shape) keep their own linear 0-to-1 scale over the plot, not the law (Bram 2026-11-28; a first version bent them to meet the wave and was undone).


## The Scale tab: the piano roll's second grid (Bram 2026-11-28, `plans/20261128.ScaleGrid.md` v4.2)

Bram asked for a second tab in the piano roll that shows the notes grid with only the notes of the
song's scale as rows, everything working as on the Piano tab, a dragged chord keeping its distance.
The plan weighed a second copy of the note grid against one grid with a swappable vertical axis and
took the second: `piano_roll/pitch_axis.rs`, `PitchAxis::Piano | Scale`, built once per frame, owns
every row position, hit test and scroll offset (`source_audit` keeps `ROW_H` out of the rest).

Decided (Bram, 2026-11-28):
- **D1** a chord dragged on the Scale tab keeps its distance in **scale rows** (C-E-G up one row in C
  major is D-F-A); semitones are impossible on a scale grid.
- **D2** a note outside the scale is a **locked** 3 px line in the off-key colour on the boundary
  between its two neighbouring rows (two in a three-semitone gap sit 2 px either side, the lower
  pitch below): it cannot be selected, moved, copied, cut, painted over or reached by the lower
  lane. Rejected: forcing it into the scale once edited (a snap rule in every operation, and a
  chord changes shape). No hover text and no count.
- **D3** toolbar: row 1 name, instrument, undo/redo (always drawn); row 2 the Piano / Scale tabs,
  modes, Grid and Snap, Ghost notes, Performance at the right edge.
- **D4** the tab is per clip and saved in the project (`pitch_view`, `"scale"`, left out for Piano),
  no undo step.
- **D5** a drag or an arrow move that reaches the grid's edge stops the **whole selection** (no
  note leaves 12..=127 further than it is), on both tabs: a chord keeps its shape; a note below 12
  may rise but not sink.
- **D6** a clip whose rows are named notes (a Drum Kit) has the Scale tab inactive and opens on
  Piano; **D7** (a Chromatic scale does the same) builds nothing: no such scale exists, the one
  place to extend is `scale_tab_available`.

Shipped in six units on `go-wild`: U0a the axis, the key-row painter and the central
`key_colours` / `row_background`; U0b D5; U1 `crates/scale_steps` with every scale question of the
app on it (`KeyboardScale::steps`, an audit against `.intervals()`); U2a the tab, `pitch_view`, the
toolbar; U2b the lock and its look; U3 the docs.

Where the code differs from the plan:
- `PitchAxis::Scale(ScaleRows)` is a small `Copy` value of bit operations, not a table; `scale_steps`
  is `Scale { root, degrees }` with `step_of`, `pitch_of`, `shift`, `contains`, `pitch_class_mask`
  and eight app sites on it, not the four first counted.
- The arrow keys move partway at the edge (`cut_shift`), where the plan only named the refusal of a
  move that leaves a note below 12.
- Rule 2 of the lock is `lock::EditableNotes`, a borrowed view with no copy: the lane's
  `reached_notes`, `ramp_targets` and `velocity_scroll_targets` and Cut's `line_cut_targets` take
  any iterator of notes, so a test passes a plain list and the grid passes the view. Its audit
  (`the_piano_rolls_picking_paths_never_walk_the_raw_note_list`) reads lines naming `notes`, and
  lets a walk keyed by an id or by the selection pass: a list under another name slips by.
- A press is hit-tested against editable notes first; one that hits none and lies on a locked line
  (plus a pixel) is swallowed, so a locked line over an in-scale note's edge never blocks that note.
- A locked rect is snapped to whole pixels at draw time (its top is on a half pixel by
  construction); the three Scale-tab line tests of U2a now accept half a pixel. `note_fill`
  already took its background from `row_background(pitch)` from U0a on. The line height stays 3
  (`LINE_H`); 5 (1 + 3 + 1) is the fallback if Bram's eye finds the 1 px middle too thin with the
  Arp.
- A tab switch marks the project changed with `edit_history::note_edit()`: `pitch_view` is not in
  the app undo's `MidiClipSnapshot`, which feeds the freeze digest.
- Found on the way: the arrow-key "scroll to reveal" never worked (it looked the scroll area up by
  an id its child `Ui` does not share); the area now publishes its own id, which the reveal and the
  middle-drag vertical pan read.

## Tracks tools: Edit, Paint, Cut (Bram 2026-11-30, `plans/20261130.TracksTools.md`)

Shipped. The Tracks header gets the piano roll's three tools (keys 1 / 2 / 3, `TracksView::tool`,
not saved); Paint stamps the picked-up clip end to start, Cut cuts every clip a line crosses.
Notes and clips are both spans on a beat axis, so each rule exists once and both views call it:
`widgets::EditTool` (the pills), `span_edit::cut_parts` (the cut rule: drop-shorter, equal halves
drop the right part, the first survivor keeps the id), `widgets::CutLine` (press, release, the
line), `span_edit::PaintRun` (the paint slots), and one stamp (`stamp_clips`, `StampAction`)
that a plain click, a Browser drop and a Paint drag all go through.

- A clip is cut by two edge trims of a clone (`ClipInstanceCopy::split_at`), so a sample clip's
  audio stays put across a tempo ramp; the left half keeps the fade-in and the right the
  fade-out; an LFO-macher clip's right half restarts its cycle. Ctrl+E is the same `cut_clips`.
- Every stamp keeps the picked-up clip's offset from the grid (`clip_placement::stamped_start`).
- A cut leaves the selection alone except that both halves of a selected clip stay selected.
- Cut skips frozen tracks (named on the Status bar) and the tempo row; a collapsed track and a
  folded Group's members are cut like any other row on screen (Bram: the exception only added
  complexity). A scroll, a pan or Escape drops the line.
- Tidy unit: `finish_cut` takes one `CutOverlay` struct (no `too_many_arguments`). Not done: the
  piano roll's cut press runs through egui's drag response and its paint run lives in its own
  `DragState`, so a shared input handler or a `PaintStroke` widget would have added code, not
  removed it.

## Slim Stereo Imager (Bram 2026-11-30, `plans/20261130.SlimStereoImager.md` v6.1)

Shipped: a bundled CLAP effect and its panel (`ui/stereo_imager_ui.rs`, readouts in `stereo_imager_ui/readouts.rs`).

- **D1** the name is Slim Stereo Imager. **D2** two panes: Basic (Width, Swap L/R, Polarity per channel, Pan) with no latency and no filtering. **D3** no Bass Mono in Basic: Width of the lowest band at 0 % covers it. **D4** Advanced always there: Mid and Side gain, Solo, vectorscope, bands, Dual pan, Rotation, a delay per channel, Stereoize. **D5** three bands, split on `crates/crossover`, no new crossover code. **D6** no on/off switches: every default keeps the signal, moving a control turns its stage on (the bands release one second after all three widths are back at 100 %).
- The pan law moved into `crates/stereo` and the Mixer, the EQ, the Piano and the Triadic Synth call it there; Stereoize's smear is `delay_line::SchroederAllpass`.
- Left over: the knob rows' grid, Pan L / Pan R arcs at rest, the Delay's sample count in the hover (plan item; the panel's hover now gives it), the tap read only by the panel.
- Benchmark 2026-12-01 (balanced profile, per block): still 1.73 us, basic 7.09, everything 18.53, moving 46.49.

### Position: Time and Shadow (`plans/20261201.StereoImager.Position.md`, 2026-12-01)

Shipped: Rotation and Delay L / R are gone (19 parameters, `stereo::rotate` removed); Time and Shadow
place each channel as a head hears it (`stereo::head`: Woodworth delay, Brown-Duda shadow shelf).
Decided: a complementary near/far pair, so Shadow alone keeps the mono sum exactly; hard pan = 90
degrees (a headphone model); Time capped at the head's 0.66 ms; no Mono-safe switch, because the mono
line (`mono_dip`) shows the dip. Known and accepted: the far side loses about 2 dB at 10 kHz while its
delay is under one sample.

### Collaboration B23b: state, notes and samples by content (2026-12-04)

Plugin state files are `tracks/<id>/<sha256>.clapstate|vst3state` (Master: `master/`), written
once and named in the Sound's or Master's manifest; a Model autosave writes none and a Full or
Manual save removes the unnamed ones of the live pieces' folders (tombstoned tracks' folders are
not walked). A MIDI clip's notes are `clips/<id>.mid` beside its piece (manifest entry with the
file's SHA-256), rewritten in place; `midi/` and `plugins/` no longer exist, and a folder in that
layout is simply invalid input (a missing state file is the existing warning). Versions and
Revert copy exactly `pieces::song_files`; Revert removes the files the version lacks, listed
before the pieces are overwritten. `OWN_FILES` and the midi sweep are gone: a deleted clip keeps
its `.mid` with its tombstone.

Samples (same unit, second commit): `samples/<stem>-<hash8>.<ext>` through `project::store_sample`
(copy or move). Decided: dedup by the full hash under any stem (`Kick.wav` and `kick.wav` are one
file), hashing on the GUI thread; the old age/length shortcut and the numbered `kick (2)` names are
gone. A bake or slice export of bytes already in `samples/` reuses that file and never deletes it on
failure. Two takes or two bakes of identical audio are one file. Left as they were: a take still
recording keeps its temporary name (B5: in this machine's folder, not `samples/`), a crashed
session's recovered take is moved into `samples/` under its content name (B5), and the Drum Kit's pad name shows
the file stem including the suffix (the plugin reads the path).

Review fixes (same day): one "may this file go?" check (`free_to_go`) for Delete and an
export pass's discard; a finished take is renamed before the marker lists it as placed (recovery
also follows a take renamed just before a crash); slice exports write through unique temporary
names; a failed Save As gives back what the autosave knew (`take_files`/`restore_files`), a failed
Revert keeps `live`; a `.mid` that differs from
its manifest hash is warned at open; a version reports a missing companion; Clean Up ignores the
state files of tombstoned pieces.

- **20261204. Collaboration B7a: a version names its state files** (`plans/20261204.B7.Facts.md`).
  A version copies the pieces and `.mid` files only (`app_versions::piece_files`); the content-named
  state files stay in the song folder and `remove_unused_state` deletes one only when neither the
  song's pieces nor any version names it (after a Manual or Full save and a Revert; an unreadable version
  keeps all). Revert copies no state file; Save As brings no versions along.
  20261204 X2: the `saving` marker and its open warning, the move of an unsaved song's versions on Save As
  and the side-file entries kept for tracks that did not load are removed: a torn save opens without a
  warning (atomic files, Song last), the hidden folder's versions go with it, a track that failed to
  load loses its view state on the next save.
  2026-12-04: a simpler failed Save As (no rollback) was tried and withdrawn: every shape left a path where a never-saved song's takes stayed behind in the hidden folder.
  Not built (stage C): writer ids in state names, the seven-day sample rule, kept versions, 60-day
  pruning.

## Pin on plugin wrapper windows (P1, `plans/20261203.ReferenceTrack.md`, 2026-12-04)
The one-editor policy gets one exception the user controls: a Pin toggle on every instrument and effect
window (`app_state::EditorPins`, runtime only). `editor_may_close` is the single predicate; Escape and
other editors opening skip a pinned window, its [X] unpins first. Project new/open close pinned windows
too; Export, Freeze and Bake close pinned windows and forget the pins (Bram 2026-12-20: pin it again yourself).
Any window of ours that closes gives the focus to the main window, pinned windows open or not (only plugin wrappers
can be pinned; tested). Bram, 2026-12-28: "I strongly prefer **one** set of rules and a simpler code base".

## Foldable panes (W1, `plans/20261203.ReferenceTrack.md`, 2026-12-04)
`widgets::titled_pane_with(ui, title, PaneOptions, contents)` is the one titled pane; `titled_pane`,
`_in_state` and `_with_switch` wrap it. `PaneOptions::fold` (`Never` by default, `StartsOpen`, `StartsFolded`)
adds a disclosure triangle and a clickable heading row; folded, the contents do not run and the pane
returns `None`. State: egui memory per title under the caller's id scope, never saved. `fit_window_on_change`
moved to `native_gui_service.rs` for effect windows and sends min and max height as well for a `Width`
window. The Slim Meter Bridge is the first user. The Pin toggle is now a `PillStyle::PANEL` pill like the bar's others.

## Reference Mastering: reference tracks and the Slim Meter Bridge (`plans/20261203.ReferenceTrack.md`, 2026-12-03 to 12-05)
Decided with Bram (2026-12-04): a reference is a `TrackKind::Reference` track, pinned near Master, feeding Master through a
cable that cannot be cut and playing at its true file level; an A/B button (and a key) switches Master's output between the
song and the last selected reference with a 5 ms crossfade, never saved. The analysis lives in a bundled effect, Slim Meter
Bridge, in Master's chain: it passes audio through bit for bit, takes the reference as a sidechain-style second input
(Follow: the reference last selected or listened to, or a fixed pick) and every number is computed on the GUI side from a
`StereoPair` tap. Nothing is level-matched or changed automatically: Tonal balance draws both curves as measured and the
Loudness pane shows the difference in LU. Shipped so far: the Reference kind, the pinned strips, A/B, the Pin toggle,
foldable panes, the Bridge's host side ("Add reference track" adds it in one undo step) and its panel in two foldable rows:
Tonal balance, Stereo (width per band over 3 s, correlation) and Loudness and dynamics (momentary, short-term, integrated,
range, true peak, PLR, PSR, low-end crest, the difference line, two level bars). The loudness is read always; the integrated figures, range and true peak count only while the transport plays (a stop moves Momentary, Short-term, the spectra and the stereo readings only), a tap gap is skipped and flagged "incomplete since Reset". The Channels row (a pair of peak meters per track, cabled to the
owner) and L1, the reference curves in Master's loudness chart (one `LevelMeter` per Reference on its `TrackHandle`, one
thinner curve per reference in its track colour under the song's), are built: the plan is complete.
The drop line that made a Reference track is removed (built 2026-12-28; Bram: "dragging samples in must never create a
reference track by accident. Only +Add -> Reference track").

## Project packages: a song as one `.slimphonic` file (`plans/20261130.ProjectPackage.md`, 2026-12-04 to 12-05)

Decided (Bram, 2026-11-30): a package is an ordinary zip any zip tool opens (the `zip` crate, extras off, wrapped in `crates/project_package`); new projects keep "Keep references" for samples; the working folder sits beside the package, also in a synced folder (no extra copying); Save As preselects Folder for a never-saved project, Package one click away; a package is single-user. The app never edits the zip: it unpacks to `<name>_<YYYYMMDD>.slimphonic-open/` and packs on every user Save, the autosave writes only the working folder and the `*` stays until the next Save.

Shipped: the `.slimphonic` suffix on project folders (hidden in every shown name, never a load check) and the Save As dialog (song name, Folder or Package, Samples row); `ProjectHome::Package`, `package.json` with a save serial, the pack step and its rollback; opening a package into `.partial` then the working folder; the leftover table (same song and serial continued, one ahead or no serial continued as an unfinished save, otherwise refused with "move the folder aside", never "delete"); the close rule (the working folder is deleted when the package holds the song or after "Quit without saving"); Revert keeping the package home; the Save / Quit without saving / Cancel question. Details: `docs/session-model.md`, "Project packages".

Waits: the collaboration plan's presence module, for "already open on another machine", the "which one do you keep" question for a replaced package and a read-only package folder; a progress dialog (the Wait cursor only, a `BusyJob` cannot report progress) unless P0's measurements ask for one. Two windows unpacking one package at once, and a working folder whose package is gone (opens as a plain folder), are left unhandled on purpose.

## Take tracking, one place and one state (T1, `plans/20261205.TakeTracking.md`, 2026-12-05)

A take stays in the machine folder's `takes/` until the user's Save: `complete_take` places the clip on that file; `bring_take_into_song`, `name_finished_take`, `final_path`, `instance_id`, `TrackedTake` and `keep_unplaced_audio` are gone, and each project write drops the marker entries of takes no longer running. `gather_media` copies a take of this song into `samples/` (this song's machine `takes/` is always in `Gather.owned`, the leaving song's in every Save As); `Gather.copied` lists every copy, and a Manual save leaves the originals in `takes/` for the 30-day cleanup (a Save As always empties Undo and Redo). Reversed 2026-12-21: a save used to delete the originals (`retire_copied_takes`) and empty Undo, and Revert to an automatic version made before that save named a deleted original. A package's "Quit without saving" now keeps takes finished since the last save. Open: the unused takes of a Save As from an unsaved song, and a take whose save failed after its copy, wait in the machine folder for the 30-day cleanup (T2).

T2: recovery is only from a crashed session's marker, when its song opens (`recover_waiting_takes` in every open; a marker the start did not reopen is parked as `Stage::Waiting`, and `recover_crashed_session` removes one written over 30 days ago); nothing is adopted from a scan of `takes/`. One 30-day rule deletes everything unused: an unsaved song untouched that long with its audio, and a take in `takes/` not modified that long that the song on disk does not name (the machine folder records its song in a `song` file, since its name is a hash; a song folder whose parent folder is missing too, such as an unmounted drive, counts as not gone and keeps every take); a song a live session has open (computed once at start) is skipped.


## Pieces only: no `ProjectFile` between the session and the pieces (`plans/20261205.PiecesOnly.md`, 2026-12-05)

Save and load used to hop through a third shape, `ProjectFile` with `TrackData`, that never touched disk. Three units removed it: the test helpers moved onto the piece files (P2), Save builds `Pieces` directly and `split` went with a one-process byte comparison as proof (P1), and the load applies the pieces themselves (P3). What `join` did besides copying lives in `pieces::tracks` (dedupe, tombstones, pairing, order, the two merges, documented on `TrackPieces`), `libraries` and `tempo_row`; `SongRead` holds the pieces and `apply_project` destructures each without `..`. `refuse_oversized_ids` still refuses the whole song, scanning each decoded piece. The saved format did not change.

## Plugin boilerplate (`plans/20261205.PluginBoilerplate.md`, 2026-12-05)

Every bundled plugin hand-wrote its audio-port callbacks and every effect repeated the start of `process`. B1 moved the audio ports (and the four instruments' note ports) into two const tables in `clap_plugin_support` (`PluginAudioPorts`, `PluginNotePorts`); test_probe keeps its own because its awkward spec is the point. B2 added `ParamEvents::fill` and `audio_io::port_channels(ports, count, index, min_channels)` with `stereo_slices[_mut]`, and the status codes come from `clap_abi`. The two prologue families stay: five effects need a stereo input and output and otherwise only apply parameters, five need only the output (a missing input is silence, a mono input is L = R); the helper also takes a null channel pointer, a port with no channels and a null port list as a missing port, where the old checks read invalid memory. The Parametric EQ keeps its own event lines (it pushes its re-apply events between the clear and the host's). The proof is the bit-compare benchmark and the unchanged contract goldens.

## Test review (2026-12-05)

Three independent reviewers read the test code at 5e4e89c8: 363,691 test lines against 329,188
production lines (1.10), 11,428 tests. The tests that run were mostly sound; the weight was
scaffolding each file rebuilt (about 70 scratch-folder types, 68 frame runners, the test-app line
written 770 times), about 11,000 lines of switched-off harnesses left by finished plans, one test
per control or plugin for one rule, and tests that something removed stays removed. Decided
(Bram): delete the listening writers, the piano / Triadic / tempo research tables, the settled
one-off benchmarks, the app-side re-tests of plugin DSP and the duplicate Chorus and sleep tests;
shrink the audit self-tests to one table; narrow the plugin contract golden files to what a host
depends on (done: ids, ports, parameter ids, names, ranges and flags; no defaults, display texts or state bytes); keep `native_gui_live_tests.rs`.
The six rules that came out of it are in `.claude/agents/implementer.md` ("Tests").

## Crate split: considered twice, not built (2026-12-05 and 12-06)

Two cuts of the app package were measured and neither was built (Bram, 2026-12-06: a lot of work for little benefit). Reopen only with a new reason; measure again first, the numbers below age.

- **Base + engine under the app** (for build time). 91 % of `src/` is one import cycle (audio, the hosts, `ui`, `project`, `settings`, every `app_*`). The 41 clean leaf modules are 5 % of the lines. Base plus engine is 28 % of the lines for about 25 cut points, and about 10 % of commits would stay inside those crates; 62 % of commits touch `ui`, which cannot move (27 files hold an `impl SlimphonicApp`).
- **The bundled plugins' panels beside the DAW** (for agents and reviewers): a kit crate (`ui/widgets`, `theme`, `fonts`, `icons`, `panel_probe`; 11.6k production lines), a panels crate (the 20 `*_ui` panels; 22.7k), the app on both. No panel's production code names `SlimphonicApp` or `Track`, and the kit names neither `settings` nor `app_state`: the boundary exists by convention (handles and plain data in, edits out). But every panel names engine types inside the cycle (`EffectSlot`, `EffectControl`, `InstrumentHandle`, `TrackHandle`, the taps), so a panels crate needs the engine cut under it or an interface layer. Cut points: 25 to 30 for the kit, 40 to 45 with the 13 effect panels, about 100 with the instrument panels (Sampler, Drum Kit and Groovebox carry most). Under 5 % of commits would stay inside; 73 of 361 touch a panel and something outside it.
- Cheaper steps towards the same goal, also not built: a source audit listing what a panel file may import; moving what panels borrow from each other (the Groovebox from the Drum Kit's panel, the Meter Bridge from the EQ's analyser) into shared widget files.

## Presence (`plans/20261206.Presence.md`, 2026-12-06)

The first slice of the collaboration plan's stages C and D: every open window of a saved song writes `people/<session>.json` into the song folder; a second open of the same song, on this computer or another through a synced folder, opens read-only instead of being refused (Bram: open one song twice to simulate two people). Decided: identity is the session (no person id, no names, no colours), no worker thread (a 5 s poll on the GUI thread), heartbeat 120 s and gone after 150 s without a counter change, a session on this computer is answered by its session marker at once, read-only is enforced at the write funnels and recording is refused while read-only so no take is made that Save cannot keep. A package keeps its refusal. Shipped; locks, pieces in the envelope and the People pill are not.

## Stereo Imager modes (`plans/20261206.StereoImagerModes.md`, 2026-12-07)

The Imager grew three modes in a new Mode parameter (id 0, default Balance, automatable): Balance
(Width, pan, Mid/Side gain, Stereoize, the three bands, Swap), Per channel (Pan L, Pan R, Ø L, Ø R)
and Position (pan, Spread, Time, Shadow). Only the chosen mode's controls are heard; the others keep
their values and are silent until their mode is chosen. Position puts two sources at angles:
`stereo::pair_positions(pan, spread)` with Spread 0..90 degrees (default 60), the pair's centre
turned by the pan and its half-width narrowed towards the edge, so the head's level, Time and
Shadow laws are unchanged code; choosing Position at its defaults already narrows the image. Each
mode has its own pan ("Balance pan", "Position pan"; switching modes never moves one). The
parameters are grouped by mode (Mode first, then Balance, Per channel, Position, then Output and
Listen); Solo became Listen and now plays in an export. Pre-1.0, so ids renumbered without
migration. The panel shows the Mode pills over three panes (the mode's controls, Stereo, Output)
in one window size, from one table of shown names that the draw and the tie test both read.
Shipped whole, plugin and panel.

## Sections (`plans/20261210.Sections.md`, 2026-12-10)

Named, coloured song spans on the shared `Placement`. Shipped so far (S1a): the headless model
(`sections.rs`, `app_sections.rs`, the `Sections` state group), save in the Song piece, undo and
New; the lane (S1b): the row under the ruler while a section exists, bar-snapped move and resize
through the clips' hit test and resize code, the double-click, click, rename, right-button and
Delete rules, and naming the loop area into a section (the ruler's "+", its rename gesture, F2). The pane (S2): a faint wash in each section's colour under the clips of
every lane and a line at each edge over the clips and in the ruler, one shared overlay painter.

## Slim Flanger (`plans/20261211.Flanger.md`, 2026-12-12)

Bram gave the design away ("surprise me"). Decided: its own bundled effect, not a Chorus type
(the Chorus has no feedback by decision, and its engine renders the wet in 256-frame chunks,
which a loop as short as 0.1 ms cannot use). Shipped: `crates/sweep_clock` (the Chorus's
phase-chasing clock, moved out and shared), `crates/flanger`, `plugins/slimphonic_flanger`
(`flanger.clap`), the panel `ui/flanger_ui.rs`.

- **The comb** is Dattorro's form, so the notches stay full at every Feedback; below zero they
  move to DC and its multiples, the hollow sound (full text: `crates/flanger/src/lib.rs` header).
- **The sweep** is a triangle in the logarithm of the delay around Delay. Sync locks it to the
  song's beat while playing; Free mode free-runs (the host sends no song seconds).
- **Tape** (through-zero) delays the input by a constant 2 ms, reported as latency with Tape on
  or off: the switch needs no restart and can be automated (same header).
- **The panel** draws the crate's own `response` at the delay the sweep has now, read through
  a new readout extension, `com.slimphonic.sweep`; one handle sets Delay and Feedback.
- **Cost** (offline host bench, power-saver, µs per 256-frame block): still 17.8, moving 23.3;
  the Chorus 15.8 and 48.9, the Delay 20.0 and 33.1.
- Not built, offered: an envelope follower, an embedded face in the effects row.

## Slim Phaser (`plans/20261212.Phaser.md`, 2026-12-12)

The second effect built in one go from the feature-development skill; the design was the
author's, the choices listed for Bram. Shipped: `sweep_clock::LogSweep` (the Flanger's
log-triangle sweep, moved out for both), `crates/phaser`, `plugins/slimphonic_phaser`
(`phaser.clap`), the panel `ui/phaser_ui.rs`, `widgets::response_graph` (the Flanger's graph,
now shared, with the sweep pane and the handle's drag).

- **The chain** is 2 to 12 first-order all-passes, swept in the logarithm of their frequency
  around Centre. The feedback is solved without a delay in the loop, so the notches stay
  where the formula puts them, and stay full at Mix 100 % (50 % before Modulation round 2) for every Feedback (the mathematics:
  `crates/phaser/src/lib.rs` header; a reviewer redid it by simulation before any code, which
  moved the soft clip onto the loop term alone and the loop high-pass to positive Feedback).
- **Stages** is a choice of the even counts, a large knob with the count in its centre in the
  Flanger's two-column layout (`ui/sweep_panel.rs`, shared; Bram 2026-12-13, first a stepped bar
  under the graph); a change dips the loop for 5 ms and swaps at the bottom.
- **The panel** draws the crate's own `response` at the frequency the sweep has now
  (`com.slimphonic.sweep`, unit-free: the Flanger sends ms, the Phaser Hz).
- **Dropped:** a shared helper for the plugins' cell-by-cell loop: built, measured as more
  lines than the three copies, never merged.
- **Cost** (offline host bench, power-saver, µs per 256-frame block): still 11.9, moving
  17.8; in the same run the Flanger 12.0 and 16.4, the Chorus 11.0 and 34.4.
- Not built, offered: an envelope follower, LFO shapes, a barber-pole mode, a drive knob.

## Slim De-esser (`plans/20261212.DeEsser.md`, 2026-12-12)

The third effect built from the feature-development skill, with its two rules of 2026-12-12:
one or two paid features in the design, and a panel laid out like the median of the leading
de-essers. Shipped: `crates/deesser`, `plugins/slimphonic_deesser` (`deesser.clap`, the
Browser's Vocal group), the panel `ui/deesser_ui.rs`.

- **The two paid features:** the Threshold is relative (the high band's level against the
  whole signal's, so it follows the singer's level by itself), and what is removed can be
  seen (the reduction line on the level display) and heard (Listen).
- **The split** is the in-phase LR4 crossover; the reduction is taken off the high band (in
  Wide off the whole signal), so no band is cut deeper than Range. A first design that
  subtracted a filtered copy over-cut by 2 dB at 10 kHz: a reviewer measured it before any code.
- **The law:** an s comes down to the Threshold and never past it, capped by Range; under
  -66 dBFS a gate closes the detection, or silence reads as sibilance. An sh sits below the
  6 kHz default: Frequency is how it is reached (1.1 dB of cut at 6 kHz, 5.0 at 3 kHz).
- **Measured at the defaults** (synthetic signals): an s 4.5 dB, a male s 3.5, a female s 6.4,
  an s under a vowel 10 dB louder 4.4; a vowel under 0.01 dB; the s caught in 2.2 ms. No
  listening test on a voice was part of the build.
- **The panel:** the level display across the top at 320 px (the first build measured 224 px,
  narrower than every other dynamics panel), Detect (Frequency, Listen) and Reduce (Threshold
  large, Range, Split / Wide), each centred in its pane. No gain-reduction bar and no transfer
  curve (Bram's standing decision; no de-esser shows a curve).
- **Dropped:** a shared `DynamicsMeterCell` for the four dynamics plugins: built, measured at
  78 lines against the 44 it saved, never merged.
- **Cost** (offline host bench, power-saver, µs per 256-frame block): still 16.9, moving
  17.4; in the same run the Compressor 17.1 and 16.0, the Gate 9.7 and 13.8.
- Not built, offered: a detection-level mark on the Threshold knob, a mid/side mode,
  lookahead.

## One look for the effect boxes (`plans/20261212.EmbeddedLook.md`, 2026-12-12)

Bram saw the first embedded faces drawn in the plugin panels' look and turned it down: the
standard box (dark, thin line, Title case heading) is the template, and a live drawing is
something any box can hold. Shipped, E1 to E4e:

- **One box.** Every effect in the MIDI and audio effects pane is the standard box, tighter
  than before (inner 150 x 130, a 24 px header, the heading one pixel up). The panel-look
  face, its scaling and recolouring code and the pane scaffolding it needed are gone.
- **A face is a body.** `slot_face` (`ui/effects_ui/chain_pane.rs`) lists the kinds whose body
  is a live drawing; the box hands the kind a child `Ui` of its body. Nine kinds: the EQ (two
  boxes wide) and the Wummsgeber fill the body; the Compressor, Limiter, Gate, Stereo Imager,
  Flanger, Phaser and Transient Shaper draw a square filling the body less a 6 px gap above and below, with four or five small knobs beside
  it, three-letter labels, the full name on hover.
- **One skeleton.** `face_with_knobs` is the square and the knob column, the lookup by
  parameter name and the centre-origin rule included; `dynamics_face` is the three transfer
  curves. A kind adds a table of (parameter, label, format) and a few lines, about 45 with its
  drawing lifted out of the panel so panel and box draw the same thing.
- **State per view.** The editor window is another viewport on the same egui memory, so a
  gesture's state keyed on the slot alone was cleared by the view without the press: a handle
  grab is keyed per view (`dynamics_graph`, `response_graph`, the Wummsgeber's curve editor).
  History that both views only read (the Transient Shaper's scope) stays shared. No test covers
  two viewports.
- **Labels are not selectable** anywhere (`fonts::apply_text_style_sizes`), so a drag from a
  heading reorders the effect; a label that takes a click says so with `Sense::CLICK`.
- Known and left: the Limiter's handle can hardly be grabbed in the box (2.4 px per dB; its
  CEI knob is beside it); a box's level dot asks for no repaint of its own.
- Not built: short labels for third-party plugins, a face for the Saturation, Delay, Reverb,
  Chorus, De-esser, Zuiver or Meter Bridge.

## Modulation round 2 (`plans/20261212.ModulationRound2.md`, 2026-12-13)

Bram's ear after the Flanger and the Phaser: Mix at 100 % should be the full effect, and both
want an envelope and an analog character. Shipped, M1 to M4, on both effects:

- **Mix** is `dry + mix x wet`: 100 % is the deepest notch (it was 50 %). A level gain in closed
  form keeps white noise at its Feedback 0 level, so Feedback no longer changes the loudness.
- **Env and Env release:** the input's level (`sweep_clock::Follower`, read per cell) moves the
  centre of the sweep up to two octaves, either way, with its own slope limit; nothing is added
  at Env 0, bit for bit.
- **Style** (a stepped parameter, two pills; Clean is bit for bit the old sound, pinned by a
  hash taken before the code changed). The Flanger's **Bucket**: a 2-pole low-pass on the
  loop's read (9 kHz, falling with the delay above 11.4 ms), a driven cubic clip and a 1 ms
  delay floor. The Phaser's **Vintage**: the same driven clip and a
  sweep that falls for 55 % of its cycle (`LogSweep`'s skew). A switch morphs the one loop over
  20 ms. The clip is a raw cubic, not ADAA, on purpose: ADAA's half-sample memory detunes a
  comb and breaks a loop solved in closed form.
- **Panels:** Tape moved to the Flanger's Feedback pane and Width to the Phaser's Out pane, so
  both read Sweep, the loop's pane with the Style pills, Out (Width, Mix).
- **Cost** (offline host bench, power-saver, old and new in one process, µs per 256-frame
  block, still / moving): Flanger 13.0 / 20.7 against 12.2 / 17.8; Phaser 19.1 / 28.8 against
  14.3 / 20.4. "Moving" wiggles Style too; "still" is Clean alone. Without the stage factors
  (2026-12-13, the crate's own bench, separate processes): 4 stages 18.5 to 13.4, 12 stages
  moving 42.0 to 30.8.
- **Open, for Bram's ear:** Bucket's darkening is only above 11.4 ms of delay. (The Phaser's stage factors are gone, Bram 2026-12-13.)
- Not built: Style-specific ranges, a drive knob, presets.

## Repaint only when something changed (`plans/20261212.Repaint.md`, 2026-12-12)

Bram asked for one generic behaviour: redraw only when something changed, and cap what moves.
His three decisions: 60 a second for the playhead and drags on every screen; 20 a second for
everything that moves while the audio load is high; a stopped, silent app draws nothing.

- **One pace** (`ui/pace.rs`): whatever moves calls `keep_moving(ctx, Pace::Motion)` (what the
  eye follows) or `Pace::Live` (a readout of sound, 20 a second always). No loop calls
  `request_repaint()`. A delayed repaint goes through `repaint_delay_for`: egui brings a
  delayed request forward by a predicted frame, so a bare 16 ms meant "right now".
- **One bell** (`gui_wake.rs`): whatever happens off the GUI thread (a plugin's request, a lit
  meter, a finished job, a backend asking for a rebuild) calls `wake()`, wait-free and safe on
  the audio thread; a thread turns it into one repaint, at most 20 a second. The plugin
  service's 100 ms poll and the Mixer's poll, which were the real idle floor, are gone.
- **Idle** is one frame a second, the housekeeping tick, not zero.
- **The guard** is behavioural: a stopped, silent app with a plugin asks for no frame. A source
  audit could not tell a loop from a one-shot request.
- **Measuring:** `SLIMPHONIC_FRAME_LOG=1` prints the frame rate once a second. Bram's three
  readings (stopped, playing, stopped with the Meter Bridge open) were not taken.
- Left: `luthier_ui.rs` still asks for an immediate redraw (the Luthier is on hold).

## Piano roll: the selection box (`plans/20261210.SelectionBox.md`, 2026-12-13)

Bram's ask: a faint box behind several selected notes whose left and right borders stretch the
selection; tight around the notes with the precision modifier, rounded out to bars without; at
least three rows high. The simplest alternative, a "Stretch x2 / /2" pair in the tools menu,
gave no free ratio and no answer to "what is stretched, about which point".

- **The box is computed each frame** from the selection (`piano_roll/selection_box.rs`: `span`,
  `rows`), so no geometry is stored. Shown in every tool, with two or more notes selected.
- **Tight or bar-rounded is one remembered set** (`MidiClip::tight_box`: the selected ids at the
  release of a box drag made with precision). One writer, one reader: the box is tight while
  that set equals the selection, so paste, duplicate and a copy drag (new ids) round it again
  with no code of their own, and arrow keys keep it tight. Not saved, not in the undo snapshot.
- **The stretch is pure proportional** (`edit_ops::stretch`, Bram's D2): starts and ends scale
  about the border that stays, ends computed from that border so a stretch to a bar line lands
  on it; a note's curve points scale with it; nothing is re-snapped. Only the handle snaps
  (not with precision), and its own start counts as a grid line.
- **The handles** are 6 px strips just outside the borders, in the Edit tool, under any note
  (a note wins); inside the border where the box starts at beat 0. Limits fixed at the press:
  beat 0, the end of the grid as drawn, the smallest note length. One undo step, Escape cancels.
- Left out: a box or stretch for clips in Tracks, vertical handles, quantize after a stretch.
- Not tested: the limit at the grid's end; a selection that changes during the drag.

## Named versions (`plans/20261210.Versions.md`, 2026-12-13)

Bram's ask: Ctrl+Alt+S saves a named version that is never pruned, and File > Versions… lists
the named ones first. The simplest alternative, "Save As under another name", makes a second
song with its own samples and no way back from inside the first.

- **A kept version is a fourth kind, not a second store** (`VersionWhy::Kept`, folder
  `<stamp>-kept`, the name in a one-line `name.txt` read as untrusted input, `version_name`).
  `names_to_prune` never drops one; the existing "any version names it" rules keep its state
  files and samples alive.
- **One keep path** (`keep_version`): `name.txt` written atomically, then the folder renamed. It
  serves Save Version, "Rename and keep" on an automatic row and the rename of a kept row (a
  folder renamed onto itself). It refuses a version that names a recording still in the machine
  folder's `takes/`; from the save itself (`copied_now`) the takes that save just copied are
  left out: its version names their copies.
- **Save Version is the Manual save with a one-shot slot** (`save.keep_next_version`, taken by
  `version_after_write`), so one Save Version writes one version and the keep happens before a
  package is packed. A never-saved song carries the name through the folder picker as
  `AfterSave::KeepVersion`. The prune runs after the rename.
- **One place composes a save's Status line** (`post_saved`, `post_save_result(issues, lead)`):
  `Saved version "{name}"` leads the save's own notes; an ordinary save's texts are unchanged.
- **The Versions dialog** (`ui/versions_ui.rs`) is a modal list read once at opening and after
  each rename or delete: kept rows, a separator, automatic rows; nothing selected at opening, so
  picking a row and then Revert is the question; F2 or the rename gesture names a row, Delete
  removes one folder. The state before a revert is its own kind (`-beforerevert`).
- **A package carries its kept versions** (`kept_version_files`, added to the pack's list before
  its dedup); automatic ones never. A rename, keep or delete of a kept version marks the
  package behind.

Not built: a note per version, comparing two versions, automatic versions in a package. Up and
Down in the dialog are its own few lines (the Browser's list navigation starts at the first row
on Up, the dialog at the last). Known and left: "Yesterday" is the date 24 hours ago, wrong for
an hour on a daylight-saving day; a revert's own save can prune the chosen version when it is the
oldest of a full group (the revert then fails, nothing lost).

## Takes: record passes, see the stack, combine the best parts (`plans/20261207.Comping.md`, 2026-12-07 to 12-13)

Bram's ask: "how to do comping in our DAW in an untuitive way", after a look at how other DAWs
do it. The interface says "takes", never "comping". The groundwork is the take tracking above
(`complete_take`, the 30-day rule for unused takes), which this entry does not repeat.

- **Takes are ordinary clips stacked on a lane; the take rows are a view of the stack.** No
  mark on a clip, no silent clips, no flatten: what sounds is what the lane's top-wins rule
  says, so a hand-stacked clip and a recorded pass are the same thing. (Superseded
  2026-12-15: a clip now plays or is silent, and layers replaced the take rows; see the
  next entry.) Logic, Bitwig, Reason
  and REAPER 7 keep a hidden comp state beside the clips, which loses sync after an edit.
- **A looped audio recording makes one clip per pass.** With a loop range the take no longer
  stops the transport from wrapping (`schedule::no_wrap(recording, started_in_range)`, one latch
  for audio and MIDI takes); `PassStampCell` records the wrap count and, per wrap, the output
  frame, range-start beat and lateness. After 13 passes ("still more than enough") every
  running take ends exactly where pass 14 would begin (`StopAnchor::At`, `follow_loop_passes`).
  At Stop the writer thread splits the drift-corrected file into one lettered file per pass
  (`set_parts`, `write_parts`), each with its overview and fsynced, before the take is ready;
  the original is not deleted, so a crash before the marker swap recovers it whole. The last
  complete pass lies on top; the first pass's lead-in sounds.
- **Names** are `<Track> take <YYMMDD> <NN><letter>` with the local day (`take_file_name`,
  `first_unused_take_number`); an unlooped take has no letter.
- **The stack is drawn stepped** on every sample lane: a clip's top edge steps down 3 px per
  clip below it, its bottom edge up per clip above, at most two steps, so buried clips peek out.
  One function serves the painter and the hit test. A selected clip keeps its top step (Bram,
  12-11), so the older takes still peek out. A click selects. A move, paste or duplicate keeps
  the relative stacking order (`selection_members`).
- **Take rows** lie under a track, below the lane and above its linked rows (`clip_mix::take_rows`,
  `TrackView::take_rows`, `RowLayout::takes_height`), opened by the existing fold triangle
  (`draw_fold_control`) and shown whenever the track is unfolded: no control of their own, one
  fold state per track. Two clips form a
  stack when they overlap by more than half the shorter one (a whole-song pass under punch-ins
  joins one stack; Bram kept the rule). Instances group by sample and the song position of the
  file's frame 0; separate stacks share rows. A row is the samples lane with no horizontal move
  and no stretch, drawn through `draw_sample_clips`; rows are one standard lane height and are
  recomputed only while no drag is active, so they never jump under the pointer. The row menu
  offers only Remove and Bring to front.
- **Picking** is a gesture on a row: a horizontal drag selects a range
  (`TracksView::take_range`), dragging it up copies it to any sample lane
  (`DragPayload::TakeSpan`, `copy_take_span`). The copy starts 10 ms before the piece where the
  take has audio, so with the lane's 10 ms inside-another-clip fade both joins are complete; one
  undo step. The Cut tool works on a row (`take_row_cut`). A pick shows on its take as an "in
  use" span (`TakeRows::in_use`); dragging a span's edge moves the join, the abutting pick
  following (`move_take_join`).
- **Each row has a header**: a name pill (the postfix of a generated name, else the clip's name;
  a row holding several takes names its clip at or nearest the playhead) and a speaker toggle
  "Hear this take in the song" (`HeardTake`, applied in `publish_clip_schedules`; not saved, ends
  on Escape, a fold, a recording or opening a song). The Listen tool also works on rows.
- **"Remove covered takes"** in the track menu deletes clips heard only inside the 10 ms
  crossfades of the clips above them (`ResolvedClip::removable`, `clip_mix::removable_ids`,
  `remove_covered_takes`, one undo step). The strict "fully covered" test missed a take hidden
  under picks that meet at a join, hence the tolerance (the manager's choice; Bram has not ruled
  on it, and the entry's hover still says "fully covered"). Their files fall under the 30-day
  rule.
- **The Browser's Samples tab** folds names equal up to a final letter after a number
  (`names::letter_group`, two or more), so the passes show as one entry "Vox take 261207 02";
  renaming the group renames every take and keeps each postfix (`draw_sample_clip_rows`). The
  Browser knows nothing about takes.

Shipped, by unit (commits in the backlog): K0 stacking order, K3 stepped drawing, K4a
`take_rows`, K4b rows and fold triangle, K5a to K5e (copy, live rows, range drag, Cut, in-use
spans and join, row header and hear toggle), K6 Remove covered takes, K1a engine passes, K1b
stop at 13 and the live box, K2a writer split and one clip per pass, K2b names, K7 Browser
grouping.

Left out: MIDI takes (a looped MIDI take still overdubs into one clip), picking across several
tracks at once, a comp editor window, snapping cuts to zero crossings or transients, more than 13
passes, take rating, A/B comp alternatives, swapping the take under a pick by key (G3, later), the
per-recording tint of the plan's design 9 (no decision recorded). Limits: the engine plays 64 clips
per block and buried clips count, so five full 13-pass recordings on one span exceed it, fewer once
picks are added (stated, not solved); a crash during a looped recording recovers one long unsplit
clip; the transport stops a GUI frame into pass 14 (heard, not recorded); on cpal a pass may sit
under 8 frames off the range start. Known and left: removal can lengthen a remaining clip's
automatic fade; an unreadable pick file still counts as covering; after a join move across a tempo
change the pick's 10 ms lead keeps its length in beats from the old position; a wrap before the
take's first frame still counts toward the 13 (Bram accepted, 2026-12-13), so such a take has 12
passes; a Stop in the same GUI frame as the 13th wrap leaves a few ms of pass 14 as a tail.

2026-12-14: the take rows, their gestures (range pick, copy to the lane, Cut on a row, in-use spans, moving a join), the row header with the "hear this take" toggle and "Remove covered takes" were removed again (Bram: "start with a clean slate"); recording one clip per pass, the names and the Browser grouping stay. The next shape (layers, a mark per piece that plays) is planned separately. The stepped drawing of overlapping clips and its click-through pick went the same day; a lane draws overlapping clips at full height again, the top one covering the rest. A looped take is two undo steps since then: the first undo leaves the whole, unsplit recording as one clip, the second removes it.

## Overlapping sample clips: the handover, the border, layers and the mark (`plans/20261214.TakesLayers.md` section 9, `plans/20261215.LayersAndMarks.md`, 2026-12-14 to 12-15)

Bram's ask, after stopping the first shape of the takes ("a mess"): overlapping clips on a
Samples track meet along the fade's shape; the track unfolds into its layers, each clip shown
once; "we cannot postpone revealing the mark (that determines which clip is heard)". He decided
the shape in Q&A rounds: rows derived and packed by time, lit and dark plus a signal line,
left-click lights and right-click darkens, "No cuts, last lit wins", small animations when
rows change, and "I want to test it before iterating further".

- **One rule decides sound and picture.** `clip_mix::resolve_track_with` is the only place
  that says what a lane plays: among the clips that play, the top of the stack is heard, with
  a handover to the clip below. The engine, the lane's drawing, the clicks and the signal line
  all read its result (or `clip_shape`, which is built on it). No engine code changed.
- **The handover (K1).** Where a clip's edge lies inside a clip below, the automatic fade is
  the overlap, at most `HANDOVER_SHARE` (25 %) of the shorter clip, always equal power; the
  10 ms rule for a clip inside another is gone. A fade set by hand still wins. Other DAWs
  crossfade a join in 4 ms to 500 ms: Bram listens before changing the cap.
- **A clip is drawn where it is seen (K2a to K2b2).** `ui/tracks/clip_shape.rs` gives a clip's
  seen region per pixel column; two clips meet along the fade's curve with a 3 px see-through
  gap with each clip's anti-aliased line on its own edge of it, a handover under 3 px is a straight edge. A press, a click
  and the hover belong to the clip drawn at the point. The border is the handle: a drag up or down
  bends the curve; a border side has the fade dot and curve circle of a free side (also near its
  curve) but no stretch grip, and a clip's
  handles exist only where it is seen. Not built: dropping the crop edge on a border side (the
  border's curve takes that press on any lane tall enough for handles).
- **The mark is one saved flag plus the stack (M1, M4).** `SampleClipInstance::plays`, written
  only when false; a silent clip is not heard, covers nothing and is not on the folded lane.
  Lighting a clip (`set_sample_heard`) sets the flag and brings it to the front, so "last lit
  wins" is the stacking order that already existed; the clip menu's "Bring to front" went with
  it. The schedule key and the freeze hash include the flag. A copy and a cut's halves keep
  it; a stamp and every new clip play; Listen plays a silent clip alone. No path loses a
  silent take: every "used" decision works from the whole sample library.
- **Layers are derived, never stored (M2a).** A track shows layers (`clip_mix::layers`)
  only where something would otherwise be out of sight (2026-12-24, Bram): one is silent, one
  lies wholly under later ones (one, or several end to end), three or more are at one point
  (touching does not count; a staggered 1-2-3 is crossfades, not a stack), two start at the same
  time, or two overlap by at least 90 % of the longer one (the longer, so a short clip on a long
  one stays a crossfade). Any other overlap of two is a crossfade the fade lines handle: it only
  offers the layers icon, with no lines while folded (2026-12-30, Bram).
  `clip_mix::layer_rows` packs per sample
  (2026-12-19, Bram: "Rows per sample in name order, second row only while chops overlap"):
  samples in name order each take the first row holding no sample they overlap, so a clip's
  row never follows its start time; only a sample's own overlapping chops are packed by start
  into further rows. `refresh_track_layout` is the one writer of `Track::view.layer_rows` and
  holds them while a mouse button is down, so a row never changes under the pointer. Layer
  rows are sub-rows inside the track's one row (`RowLayout::layers_height`), so the Mixer,
  reorder and drop targets keep working per track. Folding is view state (no undo, not saved).
- **Folded and unfolded (M2a, M2b).** Folded, the lane shows only what is heard and one thin
  line per layer shows each clip dark, lit where it is heard (the outline carries it on 3 px).
  Unfolded, the lane is empty and takes no clip gesture; each clip is drawn whole on its row,
  dark, with the heard part drawn over it as the folded lane would draw it. The rule "a
  covered clip, selected, draws whole" and `ResolvedClip::fully_covered` are gone.
- **One set of gestures (M3).** The lane's own gesture functions run once per layer row,
  restricted to the row's clips through one accessor (`lane_sample_clips`, `LaneClips`); the
  first shape died of a second set of gestures. On a row a clip is hit by its whole box and has
  every handle of a lone clip; a move that stays on an unfolded track keeps the stacking order;
  a row's empty space stamps nothing.
- **Light and dark (M4).** A plain click on a clip on a row lights it (one undo step, none when
  it is already heard); a right press on a clip with a heard part darkens it under both
  Controls settings, through `handle_reset`, the one place both secondary paths ask; a dark
  clip gets today's right-click. A selection click and the scheme's rename click light nothing.
- **The signal line (M5).** `clip_shape::signal_y`: per beat, the top clip heard and, inside a
  fade with a clip below, the crossing by the fade's level; drawn 2 px in the accent on an
  unfolded track, with a dot at the playhead while playing.
- **Two animations, one clock (M6).** The layers' height eases in `LAYER_ANIMATION_SECS`
  (0.15 s, the page jump's `ease_out`, on `ui_time`); a clip dropped on an unfolded track waits
  on the lane while the rows ease, then eases to its row. Repaints through
  `pace::keep_moving`; egui's own `animate_*` is not used.

Left out, by Bram's word or as non-goals: picking a time range by dragging across a row (every
other DAW has it; the first thing to add if whole clips prove too coarse), switching the heard
row by key while the loop plays, cutting a clip automatically, a handover with a place or
length of its own, dragging the signal line, a comp lane while unfolded ("the same thing shown
twice"), saving which tracks are unfolded, "at most two heard" (dropped 2026-12-15: three
clips may sound where two handovers overlap). Known and left: to hear take A, then B, then A
again, B must be cut first; the rubber band and Select All on a folded track also select
silent and buried clips (as buried clips always were); Consolidate (Ctrl+J, named Join until 2026-12-19) renders what is heard, so a chosen
silent clip is left out and removed; Bake clears a track's silent layers with the rest; with
three clips a middle one can be heard quietly while the folded lane does not draw it; a
selected, wholly covered clip still shows its selection outline on the folded lane.

## Triadic Synth: an envelope per oscillator, a slimmer LFO→Osc, a pitch start and end (`plans/20261213.TriadicEnvelopes.md`, 2026-12-13 to 12-14)

**The ask** (Bram, 2026-12-13, abridged, spelling kept): "i want to change triadic to make it both
simpler and more powerful: instead of one ahdsr curve, remove the central one and give each triadic it's own
adsr curve (no hold), knobs in a 2x2 grid in each osc row; simplify the main lfo, reduce options
(only tri, saw, rand), remove fade-in and fade-out; add tone frequency controls above the lfo
panel that work like the cutoff-freq-controls in the last pane (tones can quickly drop at start to
mimic the tick of an 808 kick); add a gain at the end of the chain (and bottom of right panel) that
can boost muted presets. no backward compatibility, no need to save presets."

**What was decided** (the plugin's own `plugins/slimphonic_triadic_synth/CLAUDE.md` has the
detailed description; this is the why):

- **One envelope per oscillator**, Attack, Decay, Sustain, Release, no Hold, each stage keeping its
  tension ("it sits on the knob anyway, visually small"). It sits before the modulation, so it
  shapes what an oscillator sends as well as what is heard. The old central Amp envelope is gone.
- **A sender's envelope scales its modulation.** While it is at 0, an FM target plays unmodulated,
  an AM target plays at full level, an RM target is silent (ring modulation multiplies by the
  sender). At the default Sustain 0.7 a held FM or AM patch is 0.7 as deep as before; no make-up.
- **When a voice ends.** Only after note-off, on the frame the last *contributing* oscillator's
  envelope is idle, at once if none contributes (an oscillator contributes when it is heard or
  modulates one that does). The voice then fades over the 3 ms steal fade, so a ring (resonance,
  comb) lasts through the longest Release (Bram: "filter rings as long as longest delay"); a
  longer ring is shortened to it: accepted, commented.
- **A non-contributing oscillator pays no curve**: its tensions count as 0 for the block (Bram: "do
  investigate if we can avoid calculating curves if level of an oscillator is 0"). Accepted edge:
  a note-off during such an oscillator's Attack or Decay releases from the straight-line level,
  heard only if its Level is raised then (Bram: "it is fine to miss the release tail if a level
  gets raised mid-note; just comment").
- **LFO→Osc has four shapes**, TRI SAW SQR RND in that order, default Triangle (was Sine); RND is
  the smooth random (Bram's "Random LFO: smooth"; "squareis the one to put back"). Sine and the
  stepped random left it, and the depth's fade-in and fade-out are deleted. Retrig, Phase and
  jitter stay ("I still like jitter and there seems to be room for it"). The Filter LFO is
  untouched, and the two LFOs stay two. No Sustain target ("Agree, no new target").
- **One pitch start and end for all three oscillators**, "Pitch Start/End Time/Semitones" (time
  0..32 s, -48..+48 semitones). Start: the note begins that far off and lands on it after the
  time (default 30 ms). End: from note-off it moves that far away. Everything that follows the
  note's pitch follows it (the plugin's `CLAUDE.md` lists it); the filter's keytrack does not.
  Mono restarts the start on every note, Legato only on a detached one; glide and the pitch start
  multiply. Both amounts 0 is bit-identical to no fade.
- **The panel**: left column "Pitch" (Poly Mono Legato and glide in one row, then the "start" and
  "end" rows) over LFO→Osc, as wide as the Filter column; right column Filter, Filter LFO, a light
  separator, Gain (Output Gain keeps -24..+12 dB, default -9). "max voices" has no control; the
  Voices parameter stays on the Generic tab. Legato stays a pill, glide is not coupled to it.
- **No factory presets**: the 33 files and their generator are deleted; Init resets to defaults.
- **2027-01-02** (Bram, "we must group better"): vibrato is its own LFO in the Pitch pane, between "bend in" and "bend out"; the Filter LFO is rate and depth on the cutoff; the amp LFO (tremolo) is gone.

**What shipped** (merged 2026-12-13 to 12-14):

- T0 `0ae26e82`, T1 `c66f9748`, `a6401e08` (in `78c5d4ba..3525cfda`): the presets and
  `triadic_factory.rs` go; `crates/envelope` returns `t` at tension 0 without `powf`,
  `AdsrParams::exponents()` / `CurveExponents` once per block and `Envelope::advance_with`.
- T2 `6511614c` + review commits, T4 `e467f3b5` + review commits (`6e56ad74..f9af6e18`): the
  `Voice` holds three envelopes, the flags `Voice::released` and `Voice::alive` replace the
  single envelope's stage and idle tests, `ModChain` (a voice's cross-mod settings for a block)
  carries each sender's envelope level per frame (`env`); the panel's 2x2
  grid is `widgets::draw_adsr_knob_cluster` with `AdsrLayout` (Row or Grid2x2).
- T3 `299f7da2` + two review commits (`f93082c7..caad7347`): `BlockSettings::contributes`, copied
  once per render call to `Voice::contributes`, read by the finish and `Voice::loudness`.
- T5a `e7a5f527` + review (`caad7347..5ec6c3bc`): `LfoShape::OSC_ROW`; "Osc LFO Phase In/Out",
  `VoiceLfo::release` and the stepped-random shape deleted; params 81 to 79.
- T5b `bbb65721` + `344e1f07`, T6 `5f523c72` + review (`5ec6c3bc..c3a1195b`): the "Pitch" module
  (params 79 to 83), a second `dsp::CutoffFade` per voice multiplying the per-voice pitch ratio,
  `landed_ratio`; the panel's `left_column`, `pitch_contents`, `fade_row` and `column_shortfall`
  (panel 814 x 374 to 852 x 377; open for Bram's eye: the mode pills are as wide as their labels,
  and a separator sits between the Pitch block and the LFO→Osc heading).

**Measured** (offline bench, power-saver, 16 voices, µs per 256-frame block, new against old
unless a twin is named; 0 differing samples on the old rows of T1, T3 and T5b; T5a's LFO→Osc rows
differ, its default shape went from Sine to Triangle; T2 changes the sound by design):

- T1: burst rows 1.24-1.26x faster ("burst saw" 143.8 to 114.2), sustained rows 0.97-1.06x.
- T2 (gate tripped, Bram: "merge as measured"): default saw 140.6 vs 119.7 (+17 %), "burst tap
  saw" +31 %, heavy FM and unison patches +2..7 %, "burst: 3 tensions" 188.0 vs 127.9 (+47 %).
- T3: "burst: 3 tensions" +21 % (was +47 %); "burst: 3 heard, tensions" +32 % (187 to 248, about
  60 µs, 1.1 % of a block), the price of three heard curved envelopes. Bram, final: "curved,
  heard oscillators will not be sped up by changing how we calculate tension."
- T5a: 0.95-1.01x. T5b: "burst: pitch fade" +8 % (C3 135.5 to 147.3, C6 132.9 to 143.2); "Rössler
  1+2, pitch +36" +10 % from C3 (481.5 to 531.3) but +38 % from C6 (563.9 to 778.5): the voice
  plays up to three octaves higher during the fade and the chaos generator costs more at a high
  pitch (not proven by its own row). Bram: "I accept the +38% change".

**Decided against and left out:** a lookup table for the curves ("OK, drop the look-up-table-idea";
at most about 3 % of a block, about 45 lines); a pitch fade per oscillator; new LFO targets.

**Open:** the five hover texts are proposed, not confirmed by Bram (`pitch_start_time`,
`pitch_start_semitones`, `pitch_end_time`, `pitch_end_semitones`, `gain`). An LFO→Mod amount row
into a chaos target: the I0 reads the frame's amount since 2026-12-14; a square edge still
leaves up to about 10 cents for some 80 ms (the one-poles' answer to the ripple's step),
accepted by Bram.

**Panel round, 2026-12-14 (Bram):** the Voice Mode pill reads Legato (off look), Legato (lit),
Mono (bright); the rate / phase / jitter labels sit centred between their buttons and knobs; a
separator above the Out heading; Osc LFO Retrig is off in a fresh Init (the engine default, Free).
**Drive** is one knob ("drive") under the Filter heading, then a separator (Bram: "build the
one-knob version, just Drive. Decided"); its hover text is proposed, not confirmed.

## Distribution groundwork: the installed layout, --version and --self-test (`plans/20261129.Distribution.md`, 2026-12-14)

Bram, 2026-11-29: "prepare to make this a distributable, for now called Slimphonic DAW (alpha). I
think we need to install Docker and do some tests to make it an apt install. What are other ways of
easy distribution on the most common Linux versions? Mint has this nice Software Manager."

- **U1, the installed layout:** `plugin_library::resources_root()` is `$SLIMPHONIC_DATA_DIR`, else
  `<exe folder>/../lib/slimphonic` when it exists, else the checkout. One root that mirrors the
  checkout (`plugins/`, `assets/presets/`, `assets/drumkits`). A preset loaded from the factory
  folder is saved back there only from the checkout; from an installed root Save goes to the
  user's preset folder.
- **U2, `--version` and `--self-test`:** `slimphonic --version` prints `Slimphonic <version>`.
  `--self-test` runs headless: the bundled plugins load by path, the smoke song renders offline
  and must be audible (peak above -60 dBFS), exit 0 or 1. The process points `HOME` at a
  temporary folder and loads no third-party plugin (the scan is skipped). The engine runs on
  `HeadlessBackend`, a device-free backend only the self-test builds, so the render needs no sound
  server.
- **Decided:** the route is our own signed apt repository first, then an AppImage. Bram also wants
  the Debian and Ubuntu archives later.
- **Proposed for the archives, not decided:** the package puts data under share and links it, the
  app keeping one root.
- **U3 and U4, the `.deb` (2026-12-24):** app id `eu.slimphonic.Slimphonic` (the domain is
  slimphonic.eu), `packaging/linux/` and `scripts/release.sh`. The plugins sit in
  `/usr/lib/slimphonic`; sounds and presets in `/usr/share/slimphonic`, linked from there. No
  `.slimphonic` file type: the app opens a song from its command line only with `--safe-mode`.
  The script's build sets `SLIMPHONIC_INSTALLED`: no checkout path in the binary.
- **Waiting on Bram:** an icon, a signing key, the repository host.

## Collaboration C3: which pieces changed (`plans/20261207.C3.ChangedPieces.md`, 2026-12-14)

- **For:** the lock unit (C4) needs to know which piece an edit touched. No user-visible change, no
  audio-thread code, no file written.
- **The look:** every 0.25 s poll that finds the change pair moved builds all pieces with
  `build_all_pieces` (the save's own builder, nothing written), hashes the encoded pieces and keeps
  the names that differ from the last look in `save.pieces.changed`. The baseline is the last
  look, never the disk: New, Open and a Save As into another folder reset it (that look lists
  nothing).
- **`steady` (the look only; the save writes every live value):** automated and read-only controls
  and an automated strip knob (written at its default) are left out, as `plugin_hash` skips them;
  `pitch_view` (the piano roll's tab, no undo step) is not written; a `.mid` is encoded again only
  when its clip's `expansion_key` moved; a Sound's and the Master's hash also takes the plugins'
  dirty epochs.
- **A Manual save** (a Save As into the same folder too) copies media in with no undo step: it makes
  a forced look before (pending edits stay listed) and re-baselines after.
- **A retracted step** after a look: the revision winds back as before and the next look is forced
  (`force_next`), so a later edit on the reused number is seen and a retraction is no edit.
- **Delay:** the look rides the poll's frames and requests none, so an edit made while idle is found
  within about 1.25 s.
- **Not built:** deriving "unsaved changes" from the pieces (Bram dropped it).

### C4: a lock file per person (`plans/20261214.C4.Locks.md`)

- **For:** the first edit of a piece of a saved song writes it, as held, into this installation's
  `locks/<id as 16 hex>.json` before the piece is saved; leaving the song (the home moves, quit,
  `on_exit`) frees everything. No user-visible change; nothing is refused yet (C6 to C8).
- **The rule** (`collab/locks.rs`): among everybody's entries for a piece the highest generation
  decides, a tie goes to the lower id; held means its owner, free or no entry means free. A take
  writes one above the highest seen. Pieces are spelled by file name (`song.json`,
  `tracks/<id>/sound.json`), the string the watch already lists.
- **Take before write:** `save_project_from` looks before every write into the song's own folder;
  the re-baselining look after a Manual save takes nothing. A read-only window takes the baseline
  look only, so its edits are taken when it becomes the writer.
- **Decided by the manager:** a persistent id per installation in `settings.json`, not the session
  nonce; locks follow presence, no `collab_mode`; "complete locally" waits for stage D; `Nobody`
  and `Gate` come with C6a; another holder's piece that I edited is left alone, still saved; no
  display name in the file; the `locks/` folder is read once per first take, no cap on file count.

### C6a: a Lane another installation holds cannot be edited (`plans/20261214.C6.EditGate.md`)

- **For:** the Lane (name, colour, placed clips) of a track another installation holds refuses
  the edits a frozen track refuses, naming the holder's host in the Status bar. Frozen tracks
  behave as before; one machine sees nothing.
- **How:** `MyLocks::others` read at a take, at becoming the writer and every 5 s while it is not
  empty; `edit_refusal(piece)` answers; `refuse_lane_edit` replaces `refuse_if_frozen` at the Lane
  sites, the lane's one gate (`row.rs`) and the Cut tool, an OS drop and rename and colour ask it.
- **Not yet:** Sound, Master (C6b), Song and Clip (C6c), reorder, delete, take-over.

### C6b1: a Sound or the Master another installation holds (`plans/20261214.C6.EditGate.md`)

- **For:** the header's input knobs, Mute, the Mixer strip's knobs, Master's two knobs and the
  effect chains' slot rows and power toggle of a held piece are greyed with the holder's text on
  hover; the effect edits that bypass a widget (apply, Add, a Browser drop, a slot move) are
  refused in the Status bar. Solo, selection and the Mixer's connector stay.
- **How:** `MyLocks::edit_refusal` is the text's one home; `held_scope` is the greyed look,
  `refuse_if_held` the refusal; `EffectChainId::piece` maps a chain to its piece; `RowCtx` holds
  `&MyLocks`. `apply_chain_edits` runs every frame and asks only when an edit is carried.
- **Not yet:** cables, the instrument swap, group moves (C6b2); parameter undo and redo (D6).

### C6b1x: machine-local actions on a held Sound (`plans/20261214.C6.EditGate.md`)

- **For:** under a hold, restarting a crashed plugin, retrying or installing a missing one and
  a strip knob's controller link still work; Replace, Remove and Locate are refused with the
  holder's text from the pane and from the wrapper windows alike.
- **How:** the gate moved into `apply_missing_action` (`MissingAction::machine_local`: Restart,
  Retry, Install); `held_scope` raises a hold depth read by `widget_state::under_hold()`, which
  lets a parameter knob's Shift+right-click (read from the pointer and the knob's rect, the cover
  takes the hover) open its menu with the link entry alone, and a missing or failed slot's
  right-click open a menu of its machine-local actions (`slot_menu_target`).
- **Not yet:** Locate stays refused: it rebinds a path saved in the song's Sound, so it waits for
  Bram's decision on a per-machine located path.

### C6b2: cables, the instrument, group moves (`plans/20261214.C6.EditGate.md`)

- **For:** the rest of a held Sound is refused with the holder's text: a new route or sidechain
  (the source's Sound; a rope that becomes a Recording track's input also the target's), an
  erased route, a hardware rope (the Input Bus's), a rope input bound or let go, Clear incoming
  connections, the instrument swap, a group move, grouping or ungrouping that changes a held
  track's routes or moves a held Lane, and a Bus's Kind and Signal. The Mixer's endpoint gain
  knob does not turn while the selected source's Sound is held.
- **How:** each gate sits in the applier before its undo step (`draw_rope` through
  `adopting_track`, `erase_route`, `connect_hardware_rope`, `disconnect_hardware_rope`,
  `connect_track_source`, `disconnect_track_input` for a rope source only, `clear_incoming_connections`
  now takes every Bus at once, `change_instrument_busy`, `apply_bus_action` where the role
  changes); the three group edits share `refuse_regroup` (Lanes of the moved tracks, Sounds of
  the tracks whose `routes_after` differ; a dissolved Group's feeders are asked by
  `refuse_removal`, C9), decided before anything changes. A reorder asks the Lane of every track whose order key the save would change
  (`pieces::order_keys` keeps the longest ascending run, so an unmoved neighbour can be rekeyed).
  A Bus becoming an Input Bus also asks its feeders' Sounds (their routes are cut) and its Lane
  (the rename); the instrument swap asks the Lane too (the rename). Binding a hardware input
  over a rope input asks the Sound. The endpoint gain knob (`MixerFrame::selected_source_hold`,
  `ConnectorLook::held`) does not turn, scroll or take a drag while the source's Sound is held,
  its needle is drawn inactive and IN says why on hover; a press on a needle pulls no cable
  (C6c2), a pull from OUT stays (a refusal in the gain loop would warn on every frame of a drag).
- **Not yet:** a full renumbering of the order keys asks the moved Lanes only (C8b's backstop);
  undo and redo of a routing step is D6's.

### C6c1: the Song another installation holds (`plans/20261214.C6.EditGate.md`)

- **For:** every edit of the Song piece is refused with the holder's text (`<name> holds the
  Song settings`): the key, the meter, the tempo (typed, dragged, Tap, the tempo row's triangle,
  adopting a session tempo), swing, declick, sections (add, remove, rename, colour, move or
  resize), and the tempo row (a new tempo clip, a move, trim, erase, point or curve edit, and
  Delete, Cut, Duplicate, paste, a set trim, the Rename key and the clip menu's Rename and
  Remove on a selected tempo clip).
  The meter dropdown, the swing knob, the declick checkbox and a tempo clip's editor are greyed
  with the text on hover; the tempo field itself is not (its menu holds per-machine entries, and
  its writers refuse); the loop range, grid, snap, count-in and follow mode stay free.
- **How:** `refuse_if_held(PieceName::Song)` sits before the undo step in
  `set_keyboard_layout`, `set_time_signature`, `apply_start_tempo` and `tap_tempo`, in
  `add_section_over`, `remove_section` and `edit_section`, and in `add_row_clip`;
  `apply_tempo_row_output` drops every editing `LaneAction` and a Browser drop when it is
  refused (clicks and opening an editor stay). `refuse_owner_edit` is the one gate by who holds
  a placement (a Lane for a track, the Song for the tempo row); the clip menu asks it, and the
  selection keys, paste and the set drag go through `editable` (C8a). The swing knob and the declick checkbox sit in
  `held_scope` and write nothing while held. An Ableton Link peer's tempo is only
  `tempo_row.external_bpm`, and MIDI clock follow writes a per-machine display value: neither
  edits the Song.
- **Not yet:** Clip pieces (C6c2); the project name and the samples choice are written by Save As;
  the key picker is one widget with the per-machine octave and spelling, so only its key write is
  refused; undo and redo of a Song step is D6's.

### C6c2: a Clip another installation holds (`plans/20261214.C6.EditGate.md`)

- **For:** every edit of a library clip's content on a clip another installation holds is
  refused with `<host> holds this clip`: its colour, name (the rename popup does not open), points,
  sample tempo (halve, double, detect), deletion and, for the sorts, the order (refused whole while
  any Clip piece is held; the Clips tab's also while the Song is, when there are tempo clips). A piano roll or an automation editor of a held clip does not open, and
  an open one closes when the clip becomes held, pinned ones too. A tempo clip is Song data: its
  edits ask the Song and its editor still opens, greyed. A press on a Mixer endpoint needle
  never pulls a cable.
- **How:** `refuse_clip_edit(ClipRef)` (`app_freeze.rs`; `clip_piece` gives the Song for a tempo
  clip) sits before the undo step in the library edits of `app_clips.rs`, `app_midi.rs`,
  `app_samples.rs` and `app_automation.rs` (one gate at the top of `apply_automation_point_edit`),
  in `erase_automation_point` and in `start_clip_rename`; a refused rename returns `Ok`, since an
  `Err` makes the name field overwrite the holder's text. `open_editor` asks `editor_piece`, and `close_held_editors` runs
  where `others` is rebuilt (`take_listed_pieces`, `reread_others`).
- **Not yet:** undo and redo (D6).

### C7: a plugin window and the last writers of a held Sound or the Master (`plans/20261214.C6.EditGate.md`)

- **For:** the plugin window of a held Sound (its instrument, a track effect) or of a held
  Master effect does not open (the holder's text in the Status bar), and an open one closes
  when the piece becomes held, pinned too; with the window shut, panels, presets, the Groovebox,
  window file drops and a plugin's own GUI cannot write. Four more writers are refused: a
  linked hardware knob (nothing moves, no undo step, no take), a sample loaded into a Sampler
  whose Lane is held (it renames the track), a new sidechain or MIDI pick in another track's
  effect window that would add a route from a held source, and the rename of a sample file or folder a held Sound or
  Clip points at (before the file moves). A Bus window and the online libraries are never
  closed by a hold.
- **How:** `editor_piece` also answers an instrument window (the Sound) and an effect window
  (the Sound of the track holding the slot, or the Master); `close_window` is the one place a
  window closes, for `close_editors_except` and `close_held_editors`, which now says why through
  `refuse_if_held`. `ParameterOwner::piece` maps a parameter to its piece; `apply_linked_cc`
  skips a held target. `refuse_held_sample_move` serves both renames.
- **Not yet:** undo and redo (D6); automation playback (not an edit) and a
  plugin changing its own parameters with its window closed are left alone.

### C8a: an action over several clips or tracks acts on the ones I may edit

- **For:** with clips on three lanes selected and one lane held by another installation, Delete,
  Cut, Ctrl+D, Consolidate, Quantize, the arrow keys, a set drag, Ctrl+E and Paste act on the other two
  and the Status bar says `Skipped Drums (held by studio-pc)` or, for several,
  `Skipped Drums and 2 more (held by others)` ("the tempo row" names its clips); renaming and
  colouring several tracks do the same. Nothing left to act on: no undo step and the plain
  `edit_refusal` text. A set drag's move is judged over the members that act alone, so a skipped
  clip at beat 0 clamps nothing. A frozen lane among the members still refuses the whole
  action. A skipped clip stays selected where the action keeps its members selected (Delete);
  Cut copies only what it removes. A track armed before its Lane was held starts no take (said
  once, through `takes_held_off`); a running take goes on.
- **How:** `editable_of` (`app_freeze.rs`) is the one rule over items and their `LaneOwner`s;
  `editable` (placements) and `editable_tracks` (a frozen track may still be renamed and
  coloured) wrap it, `cut_clips` and paste call it directly. With nothing
  held only the frozen rule is left. The drag's preview leaves the skipped clips out too.
- **Not yet:** group moves and cables stay refused whole (half a regroup is no result).

### C9: a delete or a Bake that would change a held piece is refused whole

- **For:** deleting tracks, Buses or Groups, deleting a library clip, and Bake never rewrite a
  piece another installation holds ("a DELETE of something others depend on is refused with
  their names"): nothing changes, no dialog opens, no undo step is taken, and the Status bar
  names the holder. Not like C8a: half a delete is no result. Freeze is per machine and asks
  nobody.
- **How:** `pieces_of_removal(ids)` (`app_routing.rs`) lists what a removal goes through or
  rewrites: each track's Sound and Lane, the Sound of a survivor routed into one, and the piece
  of every surviving chain (the Master's too) with a slot whose sidechain or MIDI source is one;
  `refuse_removal` asks them. `request_delete_tracks` asks before the dialog, `answer_delete`
  again (a hold may arrive while it is open), `ungroup_tracks` asks the dissolved Group, and
  `apply_bus_action` asks the subtree of the take or send track a new Kind or Signal deletes
  (`settle_child`); a port pick stays free. Bake asks `bake_refusal` in `begin_bake`, before the
  casualties question and the render, and in `apply_bake`, whose `Err` discards the stems: each
  target's Sound and Lane and, for an Instrument track (replaced by a new track), its removal's
  pieces plus the Lane of every track whose link or automation target names it. The older
  writers `replace_missing` (the placeholder's piece and the Lanes whose targets it cuts) and
  `print_midi_clip` (the Lane of the placement it switches) ask their Lanes too.
  `refuse_clip_delete` (`app_freeze.rs`) adds, to the clip's own gate, the Lane of each track
  placing it, the Song for a tempo placement and a MIDI clip's piece for its own automation
  lane; a frozen lane does not refuse (its placements go today).
- **Not yet:** undo and redo over a held piece (D6). Out of scope: `remove_effect` rewrites no
  other piece, controller links are per machine, Export's temporary `remove_track`.

### C10a: a piece I hold is given back after two minutes of rest

- **For:** "a lock is given back when the piece has rested (not touched for a few minutes, and
  saved)", two minutes here; "an open editor keeps its piece". A lock is never freed while an
  edit of that piece is not safely on disk. Silent: no Status text, no undo step, no new save.
- **How:** `MyLocks::touched` (by piece file name) holds `edited` (the last look that listed the
  piece, stamped in `take_listed_pieces` before its early return) and `used` (the last pass an
  editor window was open on it: `editor_piece`, plus a Bus window's Sound and a tempo clip's
  editor, the Song). `SaveState::saved_at` is the `ui_time` of the last Full or Manual save that
  wrote everything: a plugin state file that could not be written (`SaveWriter::state_failed`)
  makes it not count (what a plugin declines to hand over still counts as saved), a Model save
  or a Save As never counts. `rest_pieces(pair)`, after the poll's look, frees (one
  `locks::free`, one write) every held piece with `edited <= saved_at` and `REST_SECS` since the
  later of `edited` and `used`, only when the look holds the poll's change pair (so an export
  or freeze that blocks looks blocks rest) and nothing records (`recording && playing`, a take, a
  MIDI take). When that pair is the one of the last whole save (`saved_pair`) nothing is left to
  save, so `saved_at` moves to now: a piece listed after its save (an empty clip closed, a
  freeze that held the look) still rests. A failed write is said as at a take and tried again a
  rest period later. After a crash my file says held and nothing took the pieces: `reread_others`
  loads it into `locks.file` when that is empty, with `edited` and `used` at the open and the
  open's pair (before a take is recovered into the song) as `saved_pair`. No wake-up of its own:
  the housekeeping tick (`poll_hotplug`) draws a frame a second.
- **Not yet:** the menu entry "Give back" (C10b), take-over (C11).

### C12a: the first save after an open writes only what differs; a save keeps files it does not know

- **For:** a song in a synced folder: computer B opens it before all of A's files arrived; B's
  first save must not write old pieces over A's, and its sweep must not delete A's new state file.
- **How:** `read_pieces` hashes (`pieces::Hash::of`, the one `WrittenFiles` uses) the bytes of
  every piece file it read, tombstones included, and of each live clip's `.mid` (a deleted clip's
  is not read); `SongRead::read` carries them and `apply_project` installs them into
  `WrittenFiles` after `clear_previous_project`, so `write_if_changed` skips a file whose bytes
  are what the open read. Nothing else fills it: a value the load repaired, a recovered take, an
  edit or a plugin state that differs encodes other bytes and is written as before; a file gone
  from disk is written (`unchanged` also asks `is_file`). `remove_unused_state` takes the state
  files the session KNOWS (`AutosaveState::known_state`: `SongRead::state_named` at the open, each
  Full or Manual save's `in_use`; cleared, taken and restored with `live`) instead of folders, and
  asks the pieces on disk as a version is asked: a file they name stays, an unreadable piece keeps
  everything. `write_project_with` does not sweep while `locks.others` holds anything. A Revert
  still sweeps every unnamed file. A version that is pruned or deleted makes the files it
  named known (`drop_version`). A state file the session never saw (a crash's leftover) is
  never swept now (E2 prunes).
- **Not yet:** who may write a piece, and a file that moved on disk under a piece I changed
  (C12b): a file the open read and nobody here edited is skipped even if another computer
  changed it since.

## Harpsichord: a fourth sound in the Slim Piano (`plans/20261220.Harpsichord.md` v5, 2026-12-20)

- **Decided** (Bram): the VCSL harpsichord as a fourth Sound, shown as "Harpsichord", credited in
  the (i) box; stored as in the pianos (a recording every third note: 21 of 61 notes, 60 release
  sounds); a light response to velocity (4 dB soft to hard at Dynamics 50 %, 8 dB at 100 %, half of
  it as tilt; release sounds at full level whatever the release velocity; Tone a tilt of up to
  6 dB on a one-layer set; no soft pedal, no unison, quick dampers on every key).
- **Shipped** in three units (`git log -i --grep=harpsichord`): H1 (`SetKind::Harpsichord`, the velocity
  law), H2 (the set, built by `tools/piano_set_builder`), H3 (the loader's
  list over `SET_DIRS`, `SOUND_COUNT` 4, the fourth pill and its texts, `piano.clap` rebuilt,
  `testdata/clap_contract/piano.txt`: Sound's range is 0..3). `STATE_VERSION` stays 3: a choice
  gains a value, the layout is unchanged; a saved Sound of 0..2 means what it did.
- **Measured:** the set is 29.0 MB decoded and 2.8 MB on disk (the plan's trial: 29 MB and
  2.7 MB), the four sets together 314.4 MB decoded (the three before: 285.4 MB); decoded in a
  debug build, alone 1.6 s against the grand's 11.0 s and all four on four threads 12.1 s (the
  grand sets the time); in a release build all four sets load in 480 ms against 442 ms for
  three, 314 MB decoded against 285 MB; an idle engine 18 us per 256-frame block in debug, a
  held chord 313 us.
- **Only Bram's ear can judge:** the response to velocity, the release level, how fast the
  dampers stop the string, Resonance at 50 %, the level against the grand, the range of Tone.
- **Not yet:** the CPU benchmark of old against new (run at the merge).

## Slim Winds: the first listen (`plans/20261220.SlimWinds.md` v02, 2026-12-20)

Shown name since 2026-12-21: "Slim Wind Instruments" (Bram); the ids, crate and folder keep `winds`.

- **What shipped (W3):** `plugins/slimphonic_winds` (`com.slimphonic.winds`) over `crates/wind_core`,
  a trumpet and a tenor sax, four parameters (Instrument, Breath, Level, Tune) on the Generic tab,
  no panel. This is a FIRST LISTEN, not the instrument: the parameter list and its order may
  change until stage S3, and the plan stops here if one player does not get louder under the wheel
  or a long note does not live. Slurs, vibrato, Solo/Chords and CC 2 (S2) are not in.
- **Breath:** the highest of the mod wheel (CC 1) and the Breath parameter; a note's own Pressure
  counts inside the engine; `reset` (every Stop) puts the wheel back to 0. CC 64 does nothing.
- **Moved:** the piano plugin's loading cache is `piano_core::shared`, used by both plugins;
  `piano_core::fade_frames` is public and the set builder calls it.
- **Only Bram's ear can judge:** the plan's five "Listen for" questions (a held note for 20 s, the
  wheel swell, strike hard then fade, low to high, next to the piano).
- **Playable keys (2026-12-21):** the Generic tab's keyboard greys the keys outside the chosen
  instrument's roots through the custom `com.slimphonic.key-range` (a 128-bit mask, read at each
  draw: no `changed`). The standard `clap.note-name` was rejected: a non-empty list hides the piano
  roll's Scale tab, forces its Piano view and turns ghost notes off, so it would have changed the
  roll for a plugin that only wants a greyed strip. A plugin without the extension plays every key.
- **Kind menu removed (2026-12-21):** the Browser's Kind submenu and the user's kind override
  (`plugin_kinds` in `settings.json`) are gone: the catalogue's few MIDI effects are curated and a
  test checks every id in each format (Bram: "we need to make sure that we do not make errors
  ourselves"); `kind_of` is the curated kind, else the scan's.
- **Section** (Bram, 2026-12-28): "i want a section toggle, that adds two players from neighboring
  notes (different samples, repitched) and your timing proposal, plus the brightness bloom", for the
  instrument only. Built that day (`git log -- plugins/slimphonic_winds crates/wind_core`), then made a
  knob, 1 to 6 players on a key: its own recording, at 2 the nearer neighbouring root repitched (the pair
  panned 0.15 either way), at 3 both (0.3 either side; a neighbour more than 9 semitones away is left out,
  and two players left at 3 take the pair's positions), these at -6 and +7 cents, 10 to 30 ms late, the
  level kept. The CPU per note grows with the players. Its Linux `.clap` must be rebuilt on Linux.
- **Section 4 to 6** (Bram, 2026-12-28): 4 doubles the own player, 5 the first neighbour too, 6 all three,
  wider at each step (0.45, 0.52, 0.6). First "Doubles from the other take"; but horn A1, D5 and F5 and tuba
  D4 have one take, which serves as both, so 18 of the horn's 45 keys and 7 of the tuba's 29 would have
  doubled the same recording anyway. Then "Add 4 to 6 as plain unison": a double is the same recording as
  its original at +4, +2 and -4 cents, with its own entry, drift and vibrato; a missing neighbour takes its
  double with it.
- **Section stops at 3 for now** (Bram, 2026-12-28, after listening): "for now limit the Section to 3. Too
  many artefacts and 'artificial vibes' beyond 3. Keep the code though; maybe we'll come up with something
  better later". The plugin's parameter ends at 3; 4 to 6 stay in `wind_core`, tested and benched.
- **Bloom is not in** (Bram, 2026-12-28: "Section only"): it had to be built on the tone tilt, and made a
  trumpet note's first 50 ms only 0.1 to 0.5 dB darker.
- **Older songs** (Bram, 2026-12-28: "Accept (Recommended)"): the changed control list makes the plugin
  refuse a state saved before Section; the host then loads the song's saved parameter values and reports
  it as a warning.
- **The panel** (Bram, 2026-12-28) has Section as its fifth knob, and one Trumpet row (Open, Straight,
  Harmon) in place of a Trumpet pill under Brass and a "Trumpet mute" row.
- **Open for Bram's ear:** whether Section at 2 and 3 sounds like a section or like a chorus (computed:
  partials beat at about 1.5 to 3.3 Hz at A4). 4 to 6 he judged artificial (above).
- **An idea, not decided:** a "Synth" amount that mixes two detuned saws (`chaos_osc`, `biquad`) under
  the recordings, about 150 to 200 lines. First Bram tries a Triadic track under a Winds track.
- **Equal loudness** (Bram, 2026-12-28: "they do not sound as loud / differences are too large to not
  notice"; "Mutes: they can be 3 to 6 dB lower than their open trumpet counterpart; try to close the gap
  a bit but not entirely"): `TRIM_DB` (`params.rs`), a gain per instrument in its engine, so Level reads
  0.0 dB on each and the engine ringing out after a switch keeps its own. Measured as integrated loudness
  (BS.1770, `crates/loudness`; dB(A) was not the target, its curve takes too much off a tuba) of one 10 s
  phrase through the plugin at 48 kHz, the same notes moved by octaves into each middle. The common point
  is the median of the eleven values before (-22.4 LUFS). The tuba's trim is set on its low register: at
  the phrase's keys (48 to 60) it is 3 to 5 LU louder than at 36 to 46, where bass lines are and where,
  untrimmed there, it read 2 to 5 LU under the horn and bassoon. Over all roots and three chord shapes
  the worst four-note chord at full velocity was the trumpet at +6.0 dBTP and is now the tuba at +5.5
  (root 58), then the trombone at +4.9. Shorter phrases (8 notes) read up to 4 LU differently.

  | | Trumpet | Sax | Clarinet | Flute | Bassoon | Oboe | Horn | Tuba | Trombone | Straight | Harmon |
  |---|---|---|---|---|---|---|---|---|---|---|---|
  | LUFS before | -20.6 | -20.5 | -20.6 | -19.0 | -15.5 | -27.5 | -28.1 | -22.4 | -23.0 | -27.5 | -33.4 |
  | Trim, dB | -2.0 | -2.0 | -2.0 | -3.5 | -7.0 | +5.0 | +5.5 | +2.5 | +0.5 | +0.5 | +6.5 |
  | LUFS after | -22.6 | -22.5 | -22.6 | -22.5 | -22.5 | -22.5 | -22.6 | -19.9 | -22.5 | -27.0 | -26.9 |

  Not evened: the spread inside an instrument (held notes over its range; flute up to 32 LU, its low keys;
  trumpet 23 LU at velocity 0.4). It is in the VSCO recordings themselves (flute C4 to A6 -54 to -26 dB
  soft), not a fault; evening it needs per-key gains.

## 20261221. Drag and drop in one shape (`plans/20261221.DragAndDrop.md`, 2026-12-21 to 12-22)

- **Decided** (Bram, 2026-12-21): one resolution and one apply path for in-app and OS drags, no
  separate crate (everything is app vocabulary); XWayland is the route under Wayland; a dropped
  ZIP's contents go only into the lists (sounds: Project list, MIDI files: Clips tab), wherever it
  is dropped, nothing placed on a track; macOS position later, with the macOS port; an audio effect
  on a MIDI track's row: "I go for option (3): don't light up", the drop adds nothing and the
  Status bar says where to drop it.
- **Shipped:** D1 one `drag_label` and one `chain_takes` rule (`41f3e0bf`, `76c5681f`, review
  follow-up `98defe50`); D2 the pointer seam, `OsFileDrop::pos` from an X11 `QueryPointer` on the
  main window's kept connection (`embedded_gui::main_window_pointer`, `None` elsewhere; `48551de0`, `19a8956d`); D3 OS
  files resolved by position through the in-app rows and highlight, the OS path's own `fits` and
  painter removed (`DropTarget`, `take_drop_target`, `land_files`; `d1c73955`, `3a5e80e8`); D4 a drop on the Browser joins
  the Project lists and lands on no track, a drop on a clip replaces its sample (`9ddcd0bb`); D5 a dropped ZIP
  unpacked through the sound-pack path into the project's staging (files dated today, read-only
  members too), one undo step and one Status line with the files beside it; D6 the docs; D0
  (2026-12-22, Bram: "For now we decide that Slimphonic must always run through XWayland"): the
  event loop is forced to X11 (`with_x11`), so a Wayland desktop connects through `DISPLAY`
  (XWayland); `WAYLAND_DISPLAY` still passed to pkexec and the long-lived child env. egui-winit's
  `wayland` feature stays on (with winit's `wayland-dlopen`): without it egui-winit drops
  `with_app_id`, on X11 too, and no plugin window could dock.
- **Left:** Bram checks on a Wayland session whether QueryPointer follows a drag from a
  Wayland-native file manager (else an XdndProxy on the main window, about +150 lines); the
  Windows pointer (`GetCursorPos` + `ScreenToClient`) waits for the Windows day; the same ZIP
  dropped twice lists twice (accepted); a project or a kit ignores where it is dropped (no
  row lights for one; accepted).

## About and the problem report (2026-12-24)

- Settings > About Slimphonic… (`ui/about_dialog.rs`), and "Report…" on the pinned Status line
  of a start that names a crash, which opens the dialog. The report is a GitHub new-issue address
  made from the dialog only, so the details are seen before they leave; they never hold a path,
  a user, song or device name.
- TODO: by email once info@slimphonic.eu works.

## Compiled encoders (`plans/20261225.CompiledEncoders.md` v2, 2026-12-26)

- **Decided** (Bram): FLAC, MP3 and OGG are encoded by crates compiled into the app, on every
  system; this replaces E4's libsndfile (`src/sndfile.rs`) in the Export entry above.
  `flac-codec`, not `flacenc` (which made a 24-bit sweep 7.5 times larger than PCM);
  `mp3lame-encoder` (LAME), its LGPL-3.0 accepted in `about.toml` for the two LAME crates only;
  `vorbis_rs` (libvorbis with aoTuV and Lancer). The formats offered are unchanged.
- **Shipped:** `src/encoders.rs`, the only file naming the three. The ID3v2 block goes first, and
  LAME's info frame is overwritten at the end, so an MP3 re-imports at the exact length; an empty
  chunk never reaches libvorbis, which takes it for the end of the stream. No format is ever
  greyed out, so the dialog's reason hover is gone.
- **Checked on Linux (2026-12-28):** `flac -t` reports ok on a 24-bit export; ffmpeg decodes FLAC,
  MP3 and OGG and reads title and artist; `release.sh` refuses a binary with an encoder symbol in
  `nm -D`; the app does not use libsndfile (libpulse0 brings it anyway).
- **Left:** Bram's comparison of the old and new sound on Linux.

## Plugin sandbox on Windows (`plans/20261226.WindowsPluginSandbox.md` v3, 2026-12-26 to 12-28)

- **Decided** (Bram, 2026-12-26): Crash protection follows the same rules as on Linux; a protected
  plugin's editor is a separate window of its host child. The reason is the plan author's: one
  embedded in ours lets a stuck plugin freeze the app.
- **Shipped:** U1 shared memory, named-pipe channel, job object (`accb3248`, `0bcbe326`); U2 the
  doorbell on an event (`5d0613a7`, `de603c9b`); U3 the child's main thread (`70e674fd`, `c818176b`,
  `78a0a3ae`); U4 the editor window, protection on (`ea6828fb`, `1306c914`). Then one click opens the
  wrapper and the plugin's window in front of it, closing the wrapper returns the focus, and a
  window that shows keeps its maximised size (`fe8e0343`, `7b3af0a5`;
  `NativeGui::bring_external_window`).
- **Left:** a clean shut-down of the child: the app always kills it, so a protected plugin's
  `deinit` or `ExitDll` never runs. Bram, 2026-12-28: "4 Seconds, and make it a remark on the next
  start-up." So the child is asked to stop, waited for 4 seconds, then ended by force, and a forced end
  is remarked on at the next start; that remark's wording is his to give. On Linux: the
  `// LINUX-CHECK:` lines in `platform/` and `plugin_sandbox/`, and the sandbox benchmark (`plugin_sandbox/bench.rs`) old against new, since U2
  changed the shared doorbell code.

## One sample editor for the Sampler and for sample clips (`plans/20261226.SampleEditor.md` v4, 2026-12-26 to 12-28)

- **Decided** (Bram, 2026-12-26): a double-click on a sample clip opens an editor window; its settings
  belong to the placed clip, never to the file or to another placement; the Sampler and the editor are
  two users of shared code. Reverse plays a mirror appended to the prepared sound; a sample of a minute
  or longer cannot be reversed, by one constant (`REVERSIBLE_MAX_SECS`). Normalize is Off, Peak or RMS
  over the whole source. The changed sound of the Sampler's Reverse (S8a below) is accepted. 2026-12-27:
  Keep length off by default, Keep onsets on. 2026-12-28: Keep onsets gets "No Sensitivity control",
  the ticks and the count stay (measured: the Slicer's rank rule keeps only a subset of what the bake
  keeps, and the bake is shared with the Sampler); the clip's gain handle, unlike the knobs, does not
  turn on a sideways drag: "Stay vertical (Recommended)".
- **The plan author's design:** one bake (`sample_asset::bake`) and one display
  (`ui/widgets/sample_display.rs`); Normalize as a gain, so it is instant; a clip stretched to the song's
  tempo keeps its length whatever the switch says.
- **Shipped:** S1 to S7: the bake (`9597861a`), Reverse (`d23a5b45`), the edits (`fae27aa7`), the shared
  display (`a1540324`), the window (`7714bbd6`), its controls (`a2ccfce2`, `ebc80c90`), Tune
  (`48679e80`). After first use: opening below the clip (`e77869c9`), 6 dB of headroom and the trim
  lines (`9e837b5f`), three groups of controls (`68ef08a9`), Keep length off (`f1e86c98`), the fade
  handles (`c76cb3eb`), the ticks and the count of the kept onsets (`7076da7e`: `Baked::onsets`, kept
  per render key in `ClipAudio::onsets`).
- **Shipped, Keep onsets keeps the beat** (2026-12-28; `git log -- crates/stretch crates/onsets`). Bram:
  "With 'keep onsets', the timing of a looped beat sample with faster and slower sections destroys the
  timing ... Industrial Beat is a good example of that effect.", then "now improve onset detection and
  handling, by default so the sampler and sample editor all benefit. Build your option 1: each onset
  lands (roughly) where an even stretch would put it".
  - `guarded_map` (`crates/stretch/src/lib.rs`) puts each kept onset at its even position and gives every
    gap between two kept attacks (10 ms before the onset to 50 ms after) its own ratio. `onsets::detect`
    also finds a hit on the first frame, when it is loud enough.
  - Distance from the even position, in ms, over every onset found, the ones given up included:

    | Material | Ratio | Found | Kept | Worst kept | Worst of all |
    |---|---|---|---|---|---|
    | 18 made onsets, uneven | 1.2, 0.8, 0.5 | 18 | 18 | 0.00 | 0.00 |
    | 25 made onsets 40 ms apart | 1.2, 0.8 | 25 | 13 | 0.00 | 8.00 |
    | the same | 0.5 | 25 | 7 | 0.00 | 20.00 |
    | Industrial Beat | 1.2, 0.8 | 5 | 5 | 0.08 | 0.08 |
    | the same | 0.5 | 5 | 3 | 0.19 | 15.83 |
    | Electro 1 97bpm | 1.2 | 10 | 9 | 0.01 | 8.06 |
    | the same | 0.8 | 10 | 9 | 2.25 | 8.06 |
    | the same | 0.5 | 10 | 7 | 5.62 | 21.49 |

  - Accepted limits: at half or double speed only some attacks stay kept; of two close hits the later
    gives way, however strong it is; at large ratios there may be a dip before a hit (not listened to);
    a first hit within 25 ms that does not fit is held from the first frame, off by its time x
    |ratio - 1|; a hit within Min length of Play Start takes no place in the Slicer's ranking and gets
    no slice of its own.
  - To confirm by Bram: "onsets not kept: the stretch is too extreme", the managing session's wording,
    which replaced "onsets not kept: too many for this stretch".
- **Later, not built: onsets the user can move** (option 2; other DAWs call them warp markers), picked up
  and dragged in the Sample editor. It needs a saved list per clip with a target position for each,
  drags on the ticks, snap, undo and a new render per move. `stretch_offline` already takes the caller's
  onsets, but `guarded_map` works out their even positions itself and would have to take the targets;
  nothing stores a clip's own onsets today (`ClipEdits::keep_onsets` is a switch).
- **Known limit, a clip stretched with Keep onsets is drawn as if stretched evenly.** The zoomed-out
  waveform (`draw_clip_waveform` in `ui/tracks/lane_draw.rs` reads the overview by
  `source_secs_per_beat`) and the note names (`NamedArea::placed` in `sample_analysis.rs`) are right at
  the kept onsets, as closely as "Worst kept" above, and off only inside a gap between two: by at most
  50 ms x |ratio - 1|, where a kept attack ends (10 ms at 0.8, 25 ms at 0.5), a held first hit's own
  offset on top. Cure, if that ever shows: keep the
  render's `TimeMap` (`crates/stretch/src/lib.rs`, `map_frame` and `unmap_frame`; `Baked::map` holds it)
  per render key beside `ClipAudio::onsets` (`app_clip_audio.rs`), and place the overview's columns, the
  names and the ticks through it. A clip without one draws as today.
- **Left, one header for the clip editors:** the piano roll, the automation editor and the Sample
  editor share a row with the name, undo and redo, the play buttons and a slot for the editor's own
  tools; the Sample editor's "Stretched to ... %" readout moves into it. The Sampler is no clip editor
  and keeps its own. Bram settled the play buttons on 2026-12-27: "In song" (Space: this clip looped in
  the song) and "Alone" (Ctrl+Space, and only that key: this clip by itself; the automation editor has
  none), the Top menu's Play icon and the same triangle in a clip-shaped outline, the running one lit
  with a Stop square, hovers "Play this clip in the context of the song (Space)" and "Play this clip
  only, by itself (Ctrl+Space)". Today Space in the Sample editor plays the song from the clip.
  Files: the name rows in `piano_roll.rs` (at `CLIP_NAME_LABEL`), `ui/automation_ui.rs` and
  `ui/tracks/sample_editor_window.rs`; the keys in `ui/tracks/piano_roll_windows.rs`; `ui/icons.rs`; for
  "In song" `toggle_clip_play` (`app_clip_play.rs`), widened from a MIDI clip to any clip's range; for
  "Alone" `toggle_clip_preview` (`app_clip_preview.rs`). **Not ready to brief:** how "Alone" plays a sample
  clip was left to be costed. The candidate is the Listen tool's `listen_clip_feed` (`app_listen.rs`): it
  plays the prepared sound with the clip's gain and fades at the track's fader and pan, but without the
  track's effects, and once, not looped. The rest of the header has no written design.
- **Left, an undo history per sample clip.** The rule to follow is the other editors': a clip editor
  keeps its own short history (`edit_history.rs`, `EditHistory`, drawn by `undo_redo_controls` in
  `ui/widgets/buttons.rs`), and its undo buttons and keys step that instead of the song's, as
  `SampleEditorAction::Step` in `ui/tracks/sample_editor_window.rs` does today. **Not ready to brief:** no
  plan covers it. To settle first: where the history lives (a MIDI clip holds its own, but a placed
  sample clip is copied and is part of the song's undo state), and what the song's undo does with an
  edit made in the editor.
- **Left, S8a, the Sampler's Playback Reverse through the same mirror** (only a Slicer build has one
  today). The mirror is built in both modes and Reverse leaves the baked edits. `LoopedSampleSource`
  (`crates/sample_asset/src/lib.rs`) gets a window, an origin and a length, applied at every read, with
  silence outside it: Playback reads `(0, L)`, or `(L, L)` reversed, the Slicer `(0, 2L)`. Markers, loop
  limits, voices and the playhead stay in `0..L`, so no loop crossfade reads across the seam; the marker
  and playhead mapping mirrors in `regions.rs` and `playhead.rs`, a sounding voice across a new build in
  `derive_link.rs`. A sample of a minute or longer has no mirror and plays forward. Reverse stays bit for
  bit as it was without stretch, tune and band copies; with them it is stretched first and reversed
  then, as a reversed slice is (accepted by Bram, 2026-12-26; he judges it by ear). A sample then takes
  three times its size in memory, about five with stereo band copies (accepted the same day).
- **Left, S8b, the clean-up after S8a.** One comparison of `DeriveRequest` (`derive.rs`) replaces the
  tuple of `current_key` and the second one in `request_derive` (`derive_link.rs`); `slicer_mode` in the
  request, `mirrored`, `has_mirror` and `mirror_still_playing` go. The raw-asset fallbacks (`regions.rs`,
  `render.rs`, `playhead.rs`, `notes.rs`) go only if the first build can always be there: check the
  failed-build path (`derive_failure_tests.rs`) first. S1, S8a and S8b together must end below zero
  production lines; stop and report if not.

## Notes and chords shown on samples (`plans/20261226.SampleNotesAndChords.md` v5.2, 2026-12-26 to 12-28)

- **Decided** (Bram, 2026-12-26): major, minor, power and dominant 7 chords and single notes; "?" where a
  pitch has no certain name, nothing on drums and noise; no click, hover or correction. Sharps, unless
  about 80 % of the notes lie in the project's key or the sample has few of them (the author counts
  sounding time, and "few" is under 8 named areas). On the lanes only an Expanded Samples, Recording or
  Reference row, in a frame behind the clip; where two clips overlap the strip stays empty unless both
  read the same name. One table in the song keyed by the sample file, saved with it. The piano roll's
  naming stays as it is, to be reconsidered once all of this is built. 2026-12-27: a certain bass that is
  not the root stands after a slash ("C/A"), left off where it does not fit. 2026-12-28, all built that
  day: the "Note names" choice of each machine (`KeyboardLayout::note_key`) comes before the key
  ("Setting first (Recommended)"), so the rule above holds only under By key; "I want the band under a
  clip not to be transparent, that confuses which areas got detected." and "give the 'pop-out' below
  sample clips the 35% darkeded fill so that there are no grid lines visible through it", on the "Tracks
  lanes only": there the fill is the track's darkened colour and the border its full colour, while the
  Sampler and the Sample editor keep their unfilled frame. The names are near-white in all three (Bram:
  "write the detected note in the near-white instead of the accent color", for "one simple rule across all
  renderings"); first answered "The track's own colour", then replaced by this, since on a track without a
  colour of its own (a Reference track) that came to about 1.5:1 on its own darkened fill.
- **Shipped:** the detector (`crates/pitch_detect/src/harmony.rs`, `DETECTOR_VERSION` 6, its known limits
  in the module's doc); the background analysis, one file at a time (`sample_analysis.rs`, `44ca0478`);
  the strip in the Sampler and the Sample editor (`ui/widgets/note_strip.rs`, `06e16e17`, `414004e4`);
  the taller rows (`RowLayout::strip_height`, `48cb3e3c`, `bc5f55b0`); the names on the lanes
  (`ui/tracks/note_strips.rs`, `7cadf39b`, `ec88b39c`, `f42bea35`).
- **Tried and dropped:** taking a note's overtones off the chord evidence and whitening the spectrum
  gained nothing on 3,901 made sounds. The next evidence is Bram's own loops, not another detector unit.
- **Left, unit 4c:** the clip's gain handle and its two stretch grips reach down through the strip, in
  paint and in grab (`ui/tracks/fade_handles.rs`: `handles_visible`, the gain grab), so they are easier to
  take; a press elsewhere in the strip already takes the clip above it.
- **Saved with the song** (`plans/20261228.SavedNoteNames.md`, unit 2b): first every sample a song
  used was saved, with sizes, per-entry checks and warnings. Bram, 2026-12-29: "I regret one
  decision [...] the detected chords+notes should have been saved only when a folder or .slimphonic
  package holds the samples, not for all samples in the project. And it should have been a
  nice-to-have on load: if it is there, let's use it. Otherwise, let's analyze and show the result
  (and maybe save it with a later version)." So `samples/notes.json` (`sample_analysis/saved.rs`)
  holds only the samples in the song's own `samples/`, by file name, under one detector number. A
  Manual save writes it, unless somebody else is in the song. A table of another detector, or one
  that cannot be read, is ignored in silence. A sample a save has just taken into the song is
  analysed again under its new path, and a later save keeps its names.
- **Left, one assembly:** `ui/tracks/note_strips.rs` and `ui/tracks/sample_editor_window.rs` each build a
  clip's names (tune, ratio, mirror); the next unit in either makes it one function.
- **Open for Bram:** under By key the strip writes notes outside the scale in the key's flats (Db, Eb
  and Ab in C major too), like its chord names, while the piano roll writes C#, D# and G#; and on a long
  sample mostly outside the key the strip falls back to sharps.

## What a MIDI clip plays on (`plans/20261227.ClipPlaysOn.md` v2.1, 2026-12-27, not built)

- **The ask** (Bram): the piano roll's Instrument selector becomes a line of text; and a clip opened from
  the Browser that is on no track must be heard (a user wrote notes in one and heard nothing).
- **Decided** (Bram, 2026-12-27): no dialog. A placed clip reads "Clip plays on {track}". An unplaced one has a
  warning sign, a label and a dropdown: silent, then "Test tone" (the default: the Welcome screen's saw,
  from one shared function, through the Master), then every track that takes notes. The choice lasts for
  the session, carries over to the next unplaced clip and is never saved. The other texts were
  proposals: ask him.
- **Rules** (the plan author's, reviewed once): a placed clip plays on the track of the placement it was
  opened from, else the first that places it (`ClipTime::resolve`). One function resolves the target;
  added notes, the key column and its lights, Listen, Space and Ctrl+Space all follow it, in the piano
  roll and in a generator's window. On an unplaced clip Space and Ctrl+Space both use the clip-alone
  loop (`ClipPlay`, `step_midi_only`); `ClipPreview` does not learn the saw. Typed notes follow the target
  only while Record is off, so a take loses none. A play stops when its target changes. New and Open
  return the choice to the test tone; a chosen track that is gone reads as the test tone too. An unplaced
  clip is silent in an export.
- **The voice** (the author's design): one engine `TrackHandle` that `app.tracks` does not know, no hidden
  track, with an in-process `Instrument` of 16 voices on `chaos_osc::analog::AnalogOsc`, the oldest taken
  when all sound. One note peaks where the Welcome test tone does at preview gain 0 dB, so the voice makes
  up the track pan law's 3 dB. A fixed event array, no allocation; notes honour their frame offset.
  `AudioEngine::set_track_order` (`audio.rs`) replaces the whole list, so it must append the saw's handle,
  or a reorder or an undo drops it.
- **Units, in order:** P1 the label, with the selector and `MidiClip::preview_track_id`
  (`src/midi_clip.rs`, about line 392) removed (`piano_roll.rs`, `ui/tracks/piano_roll_windows.rs`,
  `app_clip_preview.rs`); S the saw voice, first used
  by the Welcome screen's piano keys (`audio.rs`, `ui/welcome_dialog.rs`; benchmark at the merge); P2a the
  unplaced clip's target, sign, label and dropdown (`app_clip_play.rs`, `app_clip_preview.rs`,
  `app_midi.rs`, `ui/schrittmacher_ui.rs`); P2b typed and played notes (`live_routes` in `app_tracks.rs`);
  W the Welcome practice notes on the saw voice (read `ae73b0ce` first: it changed how they play after
  the plan was written). P1 can be briefed from this; the rules, the voice's design and the units need
  one more review before S.
- **Open for Bram:** on 2026-12-28 he asked whether the built-in voice can still be built, so that the
  Welcome screen's notes follow their length. S and W would do that; until then every Welcome note is a
  fixed half second (`test_tone` in `ui/welcome_dialog.rs`) and a clip on no track is silent. Not decided.

## The remembered plugin scan (2026-12-28)

- **The ask** (Bram, 2026-12-28): "I believe this scan-and-remember (aslo for faster start-up) is nice to
  have and the last thing to finish here."
- **Shipped, unit 1** (see `git log -- src/plugin_library.rs`; `KnownLibraries`, `FileStamp` and
  `Rescan` there): what each CLAP and VST3 file listed is kept in `plugin-scan-clap.json` and
  `plugin-scan-vst3.json` in the state folder, by path, modified time and size, for this build of the
  app only. A start, and the rescan after an install, open only what is new or changed. A file that
  failed is not remembered, since the cause can lie outside it: every scan tries it again. Only the
  Manage plugins Rescan forgets what is saved and opens everything. LADSPA is not saved.
- **Open, cause unknown:** on the Windows machine the first start opened 28 CLAP and 24 VST3 files, the
  second none and one ("plugin scan: 24 files, 1 opened"), with no failure line in the log.
- **Left, unit 2, for Linux too** (Bram, 2026-12-28: "Linux queue, text OK (Recommended)"): new or changed
  plugin files are opened and closed in the existing probe child (`web_catalog/probe.rs`,
  `SLIMPHONIC_PROBE`) first. One that faults or gives an error, in its shut-down code too, is shown to the
  user and set to run with Crash protection. Only the module is opened and closed: no instance, no
  editor. The approved text: "This plugin did not open and close cleanly when Slimphonic checked it, so
  it runs with Crash protection. You can turn that off on its Generic tab."

## Comparing the two pitch detectors on the Starter Pack (2026-12-28, scored; one shared function not built)

- **The ask** (Bram, 2026-12-28): "with single notes, the root detector in Sampler seemed more robust on
  real samples than our current chord & notes detector. I want to test this further later on, but maybe
  you can also use our own sample library (Slim Starter Pack) with known pitches to test both algorithms
  and see which one is best". Put off the same day, then run that day after all.
- **The two:** the root detector is `pitch_detect::detect_root` (YIN, `crates/pitch_detect/src/lib.rs`);
  the notes and chords come from `pitch_detect::analyse` (`harmony.rs` beside it), which calls
  `detect_root` on each area it cuts and keeps only a certain reading (`Detected::is_certain`: confidence
  0.8, agreement 0.9). So on a single note a difference comes from how the areas are cut, from those
  bars, or from what `analyse` checks after them, not from another pitch algorithm. The Sampler's own
  detect button (`ui/sampler_ui.rs`) applies no such bar; a sample dropped on a track does
  (`app_samples.rs`).
- **The sounds:** `src/starter_pack.rs` downloads the pack (a release zip) into the user's samples folder:
  349 files, `ABOUT.txt` among them. 128 have a name that ends in a pitch ("Bass 808 Long C1.wav",
  "Bassoon F2.wav", "Keys Celesta C5.wav"), some of them drums, cymbals and vocals. `crates/wav_meta`
  reads the root note of a `smpl` or `acid` chunk; whether the pack's files carry one, and whether it
  agrees with the name, is not checked.
- **The result** (2026-12-28, a scratch scorer, not committed: the lean-tests rule in `CLAUDE.md`): the 45
  files with a note in the name in Vocals, Synths and Brass & Winds, 27 single notes and 18 chords. Only
  8 of the 45 are recordings.

  | | Detect, raw | Detect with the certainty bar | `analyse` |
  |---|---|---|---|
  | exactly right | 25 | 22 | 34 |
  | right note, wrong octave | 10 | 0 | 0 |
  | wrong note | 4 | 0 | 5 |
  | no answer | 6 | 23 | 6 |
  | single notes exactly right, of 27 | 24 | 22 | 23 |

  By note name alone the folded raw answer is right on 26 of the 27 single notes, `analyse` on 23. With
  the certainty bar the two never disagree. `analyse` gets 11 of the 18 chord files right and fails all
  six major-seventh and minor-seventh ones: it has no such shapes (a unit of its own, not built).
- **Left, for Linux, one "root of this sample" function** (Bram asked "should we drop the separate
  detector of Sampler, and work with one crate across our DAW, the new note/chord-detector?", then: "Put
  it in the linux handover yes, do not build today"). Both already live in `crates/pitch_detect`, so
  what is left to share is the choice between their answers.
  - Today Detect reads the play region with the raw `detect_root`: an uncertain answer is used too, with
    "(low confidence)" in the Status bar. Detect and a sample load both fold the root by whole octaves
    into A3..F5 (`fold_root` in `app_samples.rs`, called through `apply_detected_root`).
  - The unit: one function, used by Detect: `analyse`'s main note when it has one, else today's folded
    raw answer, so a sample that gets a root today still gets one. No "main note" exists in the code
    yet: define it first (which area counts, and what a chord gives).
  - Before building: a test on real recordings with known pitches, since the pack has only those 8.
  - Bram decides by ear whether Detect keeps folding into A3..F5 when the detector is certain.

## The missing plugins of a song (`plans/20261223.MissingPlugins.md` v03, 2026-12-23 to 12-28)

- **The ask** (Bram, 2026-12-22): a song with plugins that are not installed should say so in one view,
  with a way to install them. Agreed (2026-12-23): no Cancel, since the song is already safely open, and
  "Install all" still asks about large downloads and licences.
- **Shipped:** MP0, an installed plugin is found by its format and id when the saved path is wrong; MP1,
  the dialog (`ui/missing_plugins_dialog.rs`); MP2, Install all. `docs/ui-layout.md` has the behaviour.
- **Install all** works from the rows, not from a second list of what can be installed: the queue holds
  entry ids, one each however many plugins an entry has, lives in the dialog so closing it stops it, and
  an entry no row offers any more is dropped. It waits for every install, one the user started by hand
  included.
- **Not built:** "Don't show again for this song", should a song with a plugin you never install nag.

## Surge XT with its presets (2026-12-29)

- **The ask** (Bram): "start the effort to make surge xt work on windows with presets, and fix tal
  vocoder too". The plugins-only archives hold no patches or wavetables, on either system.
- **Shipped:** an entry's `content` is installed by the one Install button (`web_catalog/content.rs`);
  Surge XT is a one-click install on Windows, with the pack on both; TAL-Vocoder on Windows installs
  from TAL's ZIP. The pack is one folder in the record, never a file list: the record keeps how many
  files and bytes were placed, and a folder that no longer has both stays, so a patch saved into it
  is not lost. No wastebasket: a folder is beyond what the Windows Recycle Bin code can guard.
- **Not handled:** the official Windows installer's `%ProgramData%\Surge XT` is read before ours;
  our copy is then unused, not harmful.

## Tutorial mode (`plans/20261231.TutorialMode.md`, 2026-12-31)

- **The ask** (Bram): the teacher visible inside Slimphonic's own window, so any screen recorder
  films picture and program in one go. Slimphonic records no video and no screen.
- **Decided:** the picture is not mirrored; no screen recording, key display, click effects or
  ducking (the recorder does these, or nobody asked); no new audio code: the voice-over is an
  ordinary Recording track, muted so viewers do not hear the voice twice; the mode is off at
  every start, the choices are kept.
- **Shipped:** `platform/camera` (one wrapper, a backend per system, its own thread nothing waits
  for), the wider Mixer with the picture over Master that fades from the pointer, and the Settings
  dialog with the voice-over track.
- **Not proven:** the Mac, which also has no microphone input yet.

## Drum Kit and Groovebox on the shared engine (`plans/20270101.DrumKitOnEngine.md`, 2026-12-31)

- **The ask** (Bram): "upgrade Drum Kit and Groovebox to use the same engine. If their sounds
  change slightly in the process, but improve in general, that is OK", with maximum code reuse.
- **Decided:** a kit is at most one `.sfz` plus single files; `sfz::regions` is the one reading
  of an SFZ and `crates/region_loader` the one loader; each pad is a part of one engine; a pad
  change swaps the engine, the other pads fading too; no old state is read.
- **Shipped:** the kit plays what the player plays of its `.sfz` (pan at constant power, choke
  copies chosen by poly pressure), loads in the background, and a lost `.sfz` is looked for.
- **Not built (nobody asked):** reverse, mute and solo per pad, an output per pad, the file's
  own SFZ knobs on the panel.

## Measuring tools removed (2027-01-01)

The cause log's report, the Online libraries' page benchmark and the drag-and-drop debug state
machine are removed on Bram's word; the last version is in commit `3a2e333f`.

## Controller curves belong to the MIDI clip (2027-01-02)

- **The ask** (Bram): "wheel movements: make them like you propose (A): part of the midi clip
  itself. No need to hide it if it has no data as it is somewhat hidden 'be default' for
  inexperienced users. Remove the ability to reuse such cuves; they are not clips in the normal
  sense and do not need to be shared between clips anyway".
- One curve per target in `MidiClip::controllers`, played, consolidated and printed over the
  notes' own `content_segments` stretches. Detail: `docs/session-model.md`, "Controller curves".

## Guitar picking and Guitar strum (2027-01-02)

- **The ask** (Bram): a guitar option in the Arp menu rather than a new button; "keep simple
  rules for the missing notes, it needs to be good, not perfect"; "do try to pay [some]
  attention to the lowest notes typed in a chord, for example if the user wants to stay in an
  instruments range. ... our own wind instruments sometimes have only two octaves."
- **The grip** (`crates/arp_patterns/src/guitar.rs`): open position, frets 0 to 4; the lowest
  held class is the bass, each higher string takes the lowest fret with a held class, a missing
  class takes a doubled tone's or the fifth's string. The grip then moves by octaves so the bass
  is the lowest note as typed: nothing below it, nothing more than two octaves above.
