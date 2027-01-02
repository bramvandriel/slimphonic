# `chaos_osc`

- `chaos_osc` — the Triadic Synth's chaos oscillators (`AnyChaos`, by
  value, no allocation; three: Rössler, Duffing, Hénon; Lorenz and
  Logistic were dropped in the Wilco feedback round, the Triadic's waveform
  list renumbered) and its one waveform list, `waveform::WAVEFORMS`: each
  entry's `OscWave` (`Basic(BasicWave)` or `Chaos(Kind)`) and name, in
  Bram's order (Sine, Triangle, Block, Saw, Saw-Block, the three
  generators, Noise); its `Family` names the Freedom control ("Chaos",
  "Freedom", "Slope") and says which oscillators reach it (the basic five
  every one, the rest Osc 1 and 2; the five come first, checked at compile
  time, so a Waveform value is the same index everywhere). The plugin's
  params and dispatch and the panel's scrollbar, hover and display all
  read it (`waveforms`, `names`, `waveform_at`, `DEFAULT_WAVE`), and
  `Kind::ALL`/`Kind::name` derive from it: never list waveforms anywhere
  else. Calibration is `prepare()`'s alone: it returns
  the `&'static Calibrations` every `AnyChaos::new` needs, so no
  generator can calibrate where it is made (the Triadic Synth calls it in
  `activate`; the panel's scope on first use; about 140 ms, power-saver,
  40 of it the stereo balances measured on one thread per generator).
  Every generator sits in the middle (2026-10-17, Bram: Duffing sounded
  panned right): its two outputs are levelled to equal K-weighted loudness
  per Freedom (`balance.rs`, `output::StereoBalance`, measured at A2 and
  A4, Freedom 0/0.5/1, interpolated), and Duffing's x and ẋ, much unlike
  in brightness, are turned 45° (L = (x + ẋ)/√2, R = (x − ẋ)/√2), so both
  channels carry both; L and R within 0.5 dB K-weighted and the mono sum
  within 3 dB of the stereo energy for every generator
  (`every_generator_sits_in_the_middle`; the crate doc's "Stereo" has the
  numbers).
  It also stores each generator's starts on its attractor: 256 points
  spread over a flow's 2000-orbit calibration run (7.38 orbits apart), 256
  map states each with the 16-point table its iterates filled, and
  Duffing's 32 per drive level at nine levels over the freedom range (four
  runs from random points, each settled 48 cycles). A note starts from a
  seed-chosen one (Duffing's at the level nearest its freedom, so
  `AnyChaos::new` takes the freedom), nudged by 1e-6, a map at a random
  point of its cycle: every note differs (Bram), is tuned from its first
  cycle (the first three cycles read as any later three,
  `every_generator_is_tuned_from_its_first_cycles`) and costs about
  0.1 µs (`examples/new_cost.rs`; the per-note Duffing settle it replaced
  cost 77 µs alone, 22 in a chord). Also the six basic waveforms
  (`basic::BasicWave`, `basic.rs`, `waveform_sample`) and their Chaos
  (`analog.rs`, 2026-11-02, `plans/20261102_TriadicSynthUpdate.md`; the
  old skew is gone): at 0 the clean waveform bit for bit, with Chaos an
  analog model per waveform (the sine an orbit read from two turned
  directions, Kepler-timed, precessing, with a moon; Kepler is a series
  guess and one Halley step on our own polynomial sines, not libm, because
  every stacked copy pays it, `orbit_sample` inlined so a copy's fixed
  angles fold away; the saw's curved
  ramp and finite reset; the block's imprecise width and tilt; the
  triangle's curved, unequal slopes; the saw-block both; the tilt filters the wave's
  AC part only, `y = HP(x - DC) + DC`, with `basic::SAW_BLOCK_MEAN` (-0.4, derived from the
  clean shape's own constants) as the Saw-Block's DC, so Chaos never moves its offset or
  gives a note a start bump), plus per-note
  slop, per-cycle jitter, shape drift with a voice-shared temperature,
  and a little width. `CALIBRATION` is the one table of numbers (a start
  and a max per feature, one straight line between). The sine's
  precession turns the orbit's shape, not its phase, so it flows into the
  clean sine as Chaos goes to 0 (`a_little_chaos_is_close_to_the_clean_waveform`). `AnalogOsc` is one copy's state (the synth
  keeps one per oscillator and unison voice); `AnalogSettings::
  nominal_sample` is the stateless shape a stacked FM copy and the
  panel's picture play. Tests: `analog_tests.rs` (Chaos 0 bit-identical,
  bounded and DC-free, stereo sine, block sag, aliasing no worse than
  clean; `cycle_sample` takes any phase step above 0, past Nyquist too, and never panics a clamp);
  their phase wraps use a truncating floor, not `%` (an `fmod` call),
  and give the same bits (tested against the `%` version). Noise's
  freedom is its spectral slope, 1/f^(2m) in power (`NoiseSlope`: white
  at 0, bit for bit the old noise; pink at 0.5; brown at 1): first-order
  shelves two octaves apart from 20 Hz up to the sample rate (six at
  48 kHz), each zero at its pole times 4^m, behind a 5 Hz DC block,
  levelled to the white noise's loudness (Bram: white, pink and brown
  equally loud) by its K-weighted level (`biquad::KWeighting`, ITU-R
  BS.1770's weighting, chosen over A, which discounts bass far more than
  the ear does at playing level, and 468, made for hiss), integrated when
  m or the rate changes; measured within 0.06 dB/octave of the target and
  0.1 dB of white's K-weighted level (44.1-96 kHz; pink's RMS is then
  2.6 dB above white's, brown's 9), about 1.3 skewed saws' CPU (nothing
  at m = 0). It needs a `NoiseState` per stream, so an oscillator's block
  settings are a `Shape` (skew plus slope), the one code the synth and
  the panel's noise display both play; `Shape::keeps_state` says whether a
  waveform's samples change that state (Noise with a slope only), so a
  caller may skip drawing anything else and lose nothing. CPU (2026-10-17
  speed pass, the Triadic CLAUDE.md has the numbers): `f64` throughout,
  one out-of-line `AnyChaos::next` call per sample; an inline `ceil`,
  cached `f0/fs` and cached skew divisions measured no faster, and two
  generators in f64x2 lockstep would save at most about 8 %. The crate's top doc comment is
  the one place for each generator's equations, tuning, Freedom law (with
  numbers), level, starts, step sizes and escape guards. In short: the
  flow (Rössler) is tuned by phase-time integration (the
  model advanced each sample by the time its rotation plane needs to turn
  2π·f0/fs, the leftover angle fed back; no section PLL), Freedom blending
  their speed toward the calibrated mean (its factor refreshed every 4
  samples) and their output toward raw X/Y; the map (Hénon)
  is 16-point per-cycle breakpoint waves, fresh iterates
  replacing points faster as Freedom rises; Duffing is not a flow but
  driven at the note, Freedom raising the drive. A non-finite Freedom is
  ignored; an escape guard reseeds from a stored start and crossfades
  over 2 ms. All tuned within a cent at Freedom 0 up to 1760 Hz (tests);
  `examples/cpu.rs` and `examples/wildness.rs` measure cost and
  wildness. The app links it too (built optimized in dev): the Triadic
  Synth panel's scopes animate the same generators.
