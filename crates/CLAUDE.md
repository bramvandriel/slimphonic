# Crates (`crates/`)

The `app_*.rs` split above and the five UI regions below cover the
session-model/GUI core, but a lot of this codebase's own weight lives
in two directories neither section names: `crates/` (shared DSP and
plugin plumbing, 58 of them) and `plugins/` (the bundled CLAP plugins
themselves, 24 of them). Both follow the same convention — small, focused, one concern
per crate/plugin, not one big shared DSP or plugin-template blob — so
"where's the compressor's gain-reduction math" and "where's the
compressor's own CLAP plumbing" are two different, smaller places to
look, not one large file.

## Map

| Crate | Owns |
|---|---|
| `crates/analog_character/` | Analog imperfections as reusable parts: the Chaos-to-strength law (`Feature`: off below a start, one straight line to its max at 1), per-note `seed`, `Draws`, a mean-reverting `Drift`. |
| `crates/alloc_counter/` | Test-only: a counting global allocator proving a hot path neither allocates nor frees, per thread. |
| `crates/test_tmp/` | Test-only: `TestDir`, a unique scratch folder under the temp dir that removes itself on drop, panics included. |
| `crates/arp_patterns/` | Arpeggiator patterns: `Pattern` (eleven, each with a stable id) and `step`, the tones one step of an arpeggio plays over the held pitches and a Range of octaves; no allocation, for the clip Arp and an arpeggiator plugin alike. |
| `crates/audio_decode/` | Audio file decoding through `symphonia` (`AudioFileDecoder`, `decode_audio_file`) for the app, Sampler and Drum Kit, and the list of what it decodes (`AUDIO_EXTENSIONS`, `has_audio_extension`). `symphonia` is MPL-2.0, the one non-permissive dependency of a building block: GPL-compatible, per file, used unmodified. |
| `crates/biquad/` | Biquad filter DSP (RBJ cookbook): coefficients, single section, cascades; no CLAP or GUI. |
| `crates/chaos_osc/` | Chaos oscillators as stereo oscillators, plus the Triadic Synth's basic waveforms and their Chaos (analog character, `analog.rs`). |
| `crates/chords/` | Chord identification: `identify` names the chord sounding notes form (a jazz table of kinds, alterations on top, a scored reading, key-aware ties, `fallback`), and the inverse (`Chord::pitch_classes`, `role_of`, `notes_in`, `canonical`, `all_chords`); chord names (`Chord::name`, `parse`) and the one letter spelling of notes (`SpellingKey`, `Spelling`, `note_name`) the app's note names use. |
| `crates/chorus/` | A stereo chorus in the shape of `warmth::Warmth` (`new`, `set`, `process_stereo(l, r, mix)`, `reset`, `advance`): two modulated `delay_line` taps, the right LFO a stereo phase ahead, mixed by the house `mix_law` under a 10 ms mix ramp; `ChorusSettings` is `#[non_exhaustive]` (`Default` or `electric_piano()`, the Slim Piano's one-tap triangle voicing; `classic()`, `wide()` and `ensemble()`, a `Voicing` of N taps with a sweep shape, a cross-feed, a loudness trim and a 6 Hz shimmer; `set` crossfades to another Type over 20 ms (a linear gain law, measured within 1.4 dB of the steady levels on mono pink noise); `set_clock(Some(Clock { cycles, cycles_per_frame }))` makes the main sweep follow a tempo line); `process_with(l, r, mix, |wet_l, wet_r, woke| ..)` runs a plugin's own wet chain between the delay and the mix. Detail below. |
| `crates/clap_abi/` | The raw CLAP C ABI: `#[repr(C)]` structs, vtables, extension ids and event constants, written once. |
| `crates/clap_plugin_support/` | Plugin-side plumbing shared by bundled Rust CLAP plugins: C-string and stream helpers on top of `clap_abi`; `param_events.rs`, a block's parameter events in a fixed-capacity list that never grows on the audio thread, and `SegmentWalker`, which cuts a block at those events so each value lands on its own frame; `note_events.rs`, a block's note events decoded once (`NoteEvent`: on, off with its release velocity (`None` when not sensed), choke, expression with a typed `ExpressionKind` (pan, tuning, pressure, brightness, `Other(id)`), MIDI notes folded in, `-1` wildcards as `NoteMatch` `None`s); `audio_ports.rs`, a plugin's `clap.audio-ports` table (`PluginAudioPorts`, `AudioPort::stereo`/`in_place`, `Instance::audio_ports_ext`); `audio_io.rs`, one port of a block (`port_channels(ports, count, index, min_channels)`, `stereo_slices[_mut]`), with `ParamEvents::fill` (in `param_events.rs`) the start of an effect's `process`; `note_out.rs`, a plugin's `clap.note-ports` table (`PluginNotePorts`, `Instance::note_ports_ext`) and its outgoing notes at a frame (`push_note_on`, `push_note_off`); `swing_ext`/`host_swing`, the song's swing from the app's `com.slimphonic.swing`; `key_range.rs`, `com.slimphonic.key-range` (`PluginKeyRange::key_range` on the shared state gives `Instance::key_range_ext`; `key_mask`, `NO_KEYS`). |
| `crates/clap_test_host/` | Test-only: a minimal in-process CLAP host driving a plugin through its real C ABI; a dev-dependency. |
| `crates/compressor/` | A small stereo-linked VCA-style bus compressor with a mix knob; the Drum Kit's "glue". |
| `crates/crossover/` | Linkwitz-Riley 4th-order crossover splitting into in-phase low and high bands (`Lr4Crossover`, `StereoLr4`), the all-pass their sum equals (`Lr4Allpass`), a three-band split that sums flat (`Lr4Split3`), and `prime` for engaging on a held level. |
| `crates/curve/` | A reusable free-draw curve: sorted points with per-segment tension, monotonic in time (`CurvePoint`, `interpolate`). |
| `crates/decibel/` | The one dB/gain conversion: `db_to_gain` / `gain_to_db` (and `_f64`), `gain_to_db_floored`; `-inf` dB is gain 0, gain 0 is `-inf` dB. |
| `crates/deesser/` | A split-band de-esser: `crossover::StereoLr4` at Frequency, the high band's level against the whole signal's (2 ms RMS, linked by the maximum) read against Threshold with a 6 dB knee, the reduction capped at Range and gated off under about -60 dBFS, smoothed once (0.5 ms attack, 15 ms release); Split turns the high band down, Wide the whole signal, Listen outputs what was removed; `DeEsser::new`, `set(&Settings)`, `process_stereo`, `reset`, `deepest_gain_db` (the block's lowest gain, for the meter). Frequency retunes the crossover on a 32-frame grid counted across calls, so any block cut gives the same bits; latency 0. |
| `crates/delay_line/` | Delay primitives: `DelayLine`, `FirstOrderAllpass`, `SchroederAllpass` (the Delay's diffuser section, the Stereoize smear) and `Lfo`, shared by the Delay and Reverb. |
| `crates/dither/` | Triangular-PDF dither noise (`TpdfDither`, used by the Slim Piano's sample set and the export) and `NoiseShapedQuantiser` (TPDF plus Wannamaker's 9-tap F-weighted error feedback) for 16-bit export. |
| `crates/ducker/` | The wet-signal ducker the Reverb and the Delay share (`Ducker`, `DuckSettings`, the Duck Amount/Attack/Release ranges): a peak detector on the dry input sets the depth, Attack and Release move the gain linearly in dB. |
| `crates/dynamics_core/` | Shared DSP core for Gate, Compressor and Limiter: gain computer (an infinite ratio is the Limiter's brick wall, `GainComputer::limiter`), level detector, envelope follower; the Limiter's `PeakHoldWindow` (minimum of the last N, a monotonic queue) and `MovingAverage` (fixed-point mean of the last N, never above the true mean), `MIN_GAIN_DB`. |
| `crates/envelope/` | The one amplitude envelope every bundled instrument plays: an optional start delay (`AdsrParams::delay_secs`, `Stage::Delay`), then AHDSR; `envelope_curve` for the widgets. |
| `crates/flanger/` | A stereo flanger: the normal mode (Dattorro's feedback comb, `wet = (g + s) * hp(read)` so the notches are full at every Feedback) and Tape (through-zero: the input always delayed by D0 = `pre_delay_samples`, 2 ms in whole samples, reported as `latency()`; Tape's wet reads that line at D0 plus a linear triangle offset, Feedback's sign only, crossfaded over 20 ms): `Flanger::new(sample_rate)`, `set(&FlangerSettings)` (Manual, Depth, Rate, Feedback, Low cut as `Option` with `None` a bit-exact bypass, Width, Mix, tape, Env and its release; clamped; Env moves the centre of the sweep up to two octaves with the input's level, shorter delay for a positive Env, as its own offset limited to 0.12 samples per sample and added after Manual's limiter, nothing added at Env 0; `Style::Bucket`, an analog pedal: a ramp over 20 ms morphs the one loop into a 2-pole low-pass on the read (cutoff `min(9 kHz, 102.4 kHz / delay in ms)`), a driven raw cubic clip (not ADAA, on purpose: it would detune the comb) and a 1 ms delay floor (the sweep then runs from the floor up to Manual x k, and the panel draws the handle and resting curve at the floored delay); `Style::Clean` runs none of it, bit for bit), `set_clock`, `reset`, `process_stereo(l, r)` in place, `left_delay_ms`; the sweep is a triangle in log delay between Manual / k and Manual x k, read once per 16-frame cell, every glide counted in cells or frames so any block cut gives the same bits; `response(delay, feedback, low_cut, sample_rate, freq, mix, style)` is the comb's `|H|` with the level gain for a graph (`tape_response(delay, negative, low_cut, sample_rate, freq, mix)` Tape's: no loop, the sign alone); `tooth_envelope(delay, (feedback, sign), low_cut, sample_rate, freq, mix, style)` gives `(mean, lowest, highest)` of `|H|` over the one tooth around a frequency, in closed form, for a graph column wider than a tooth (Tape: Feedback 0, the sign kept); Mix is `out = dry + mix * wet` (1 is the full effect) and `level_gain` keeps white noise at its Feedback 0 level. Mix 0 is the input delayed by D0, bit for bit (values under 1e-15, -0.0 included, are flushed by `DelayLine::write`). |
| `crates/fft/` | A minimal radix-2 Cooley-Tukey FFT for the EQ's Linear Phase convolution, and the band analysis on it (`bands.rs`) the EQ's display and the Meter Bridge read: `BandPlan::new(short_len, long_len)` once per pair of lengths, then `BandAnalysis::new(&plan, samples, n, sample_rate)`; `power_at` / `level_db_at(freq)` read the band around a frequency and `power_between(lo, hi)` any band, the two FFTs cross-faded; silence reads -120 dB. No columns, tilt or drawing. |
| `crates/idf/` | A minimal reader for MusE Instrument Definition Files: note number to drum name. |
| `crates/note_values/` | The tempo-synced note values (`LFO`, `CHORUS`, their `_LABELS`; `NoteValue::quarters(quarters_per_bar)`): label plus a length in quarters or in bars, slowest first; index-stable, saved by index or label. |
| `crates/mix_law/` | One shared dry/wet mixing law (`dry_wet_gains`) so every effect's Mix knob uses the same curve (not the Flanger and Phaser, which add the wet to a full dry, nor the Compressor, Gate and Transient Shaper, which crossfade linearly). |
| `crates/phaser/` | A stereo phaser: N (2..12) TPT first-order all-passes swept in the log of their frequency on `sweep_clock::LogSweep`'s cells, with the feedback solved in closed form (no unit delay; a 60 Hz loop high-pass for Feedback > 0 only; only the loop term soft-clipped) so the notches are full and fixed at Mix 100 % whatever Feedback says (the Mix knob is the old law at half its value; `level_gain` keeps white noise at its Feedback 0 level); `Phaser::new`, `set(&PhaserSettings)` (Env and its release move the centre up to two octaves with the input's level, higher for a positive Env; `lowest_fc_hz` counts that reach), `set_clock`, `frames_to_next_cell`, `advance`, `process_stereo`, `lowest_fc_hz`, `left_fc_hz`; a Stages change dips the loop and the shifted share over 5 ms each way and swaps the count at the bottom; `Style::Vintage` (an analog pedal: a ramp over 20 ms morphs the loop's clip into a driven raw cubic (not ADAA, on purpose: it would detune the notches) and makes the sweep fall for 55 % of its cycle; `Clean` is bit for bit as before); `response(.., mix)` is `\|H\|` with the level gain for a graph (the app's Phaser panel links the crate for it), `tail_seconds` the ring-out. The Slim Phaser plugin's DSP. |
| `crates/physmod_core/` | Physical-modelling DSP core for Slim Luthier: FDTD and waveguide strings, exciters, bridge, body. |
| `crates/note_expression/` | A voice's per-note expressions: `NoteExpressions` (pan, tuning, pressure, brightness in CLAP's ranges; neutral is bit-identical and skippable, ramps of about 5 ms that count frames), `balance_gains` (a re-export of `stereo::balance`), `Tilt` (brightness as a 2 kHz first-order shelf) and `NoteStack` (the keys held, last note priority; the Triadic Synth's Mono and Legato and the Winds' Solo); no CLAP dependency, no allocation. |
| `crates/onsets/` | Onset detection of a mono buffer (`detect`: spectral flux, adaptive threshold, attack search; `mono_of`); the Sampler's marker snap. `detect_ranked`, its sibling (not its base): every candidate onset ascending with a strength `(flux - median) / max_flux` in 0..1, for the Slicer to filter by its own Sensitivity and Min length; about 0.5 s per minute of audio in release on power-saver (the FFT; `time_per_minute_of_audio`, ignored). |
| `crates/pitch_detect/` | YIN pitch: offline `detect_root` (a note, cents and confidence; the Sampler's Detect pill) and the streaming `PitchTracker` (one `Estimate` per 2.67 ms hop, octave guards, strictly increasing stamps; the pitch corrector's detector) and `Follow`, the note choice with Hold's hysteresis; `analyse` (`harmony.rs`, offline): the areas of a whole sample that hold one note or one chord (major, minor, power, dominant 7), `Unclear` where pitched sound has no certain name, nothing for noise and drums. |
| `crates/piano_core/` | The Slim Piano's engine and sound-set format: the one definition of `manifest.json` (`manifest`; `tools/piano_set_builder` writes it, the plugin reads it), `SoundSet::load` (every file decoded once, held as 16-bit, loops cross-faded) and the `Engine` (velocity-layer voices with a morph between layers, the Touch level law, damper and pedals, a sympathetic-resonance bank, the grand's unison and Width, seeded strike variation, mechanical noises, the electric's Drive, Chorus and Tremolo). Public: `Engine`, `Caps`, `SoundSet`, `LoadError`, `SetKind`, `fade_frames`, `manifest`, `balance`, `shared` (the process-wide `Weak` cache of loaded sets per canonical folder, `Loaded::load_in` for a plugin's sets on one thread each, `sounds_dir`, `LoadFailure`: the Slim Piano's and the Slim Wind Instruments' loading). Detail below; `golden_tests.rs` pins six renders and the chorus voicing to their output bits (x86-64, a value each for Linux and Windows). |
| `crates/psola/` | The Fast pitch shifter (TD-PSOLA) for the Zuiver pitch corrector, not linked by the app: `Shifter::process` takes stereo frames, the tracker's 12 kHz history and a lookup from an input frame to `(ratio, f0, voiced)`; pitch marks snapped by correlation (coarse on the 12 kHz signal, then full rate), grains two output periods long resampled by Character with one anti-alias low-pass, a 5 ms crossfade to the delayed dry at every voicing change. `latency_frames` is the one function the plugin reports (its `Config` takes `PitchTracker::estimate_lag_frames()` and `decimated_lag_samples()`); calls are tracker-then-shifter in chunks of at most `PitchTracker::max_call_frames()`; no allocation in `process`. |
| `crates/loudness/` | BS.1770-4 loudness: `biquad::KWeighting` re-exported, the general `IirFilter`, and `LoudnessMeter` (gated integrated LUFS, short-term, max short-term, loudness range, true peak, sample peak; the gated readings come from two fixed 0.1 LU histograms and a 30-value ring, so memory and the cost of a read never grow; Integrated equals the list form (exact per-bin sums) unless blocks lie within 0.05 LU of the relative gate, Loudness Range typically within 0.1 LU of the list form, at worst about 0.2; `take_recent_true_peak` is the max since the last call); `TruePeak` (a finer interpolator than BS.1770's 4x: 8x, 24 taps per phase, Kaiser beta 8, one channel, allocation-free, `push` per sample or `process` per block, group delay `GROUP_DELAY_FRAMES` = 12; a doubled ring and tap-major rows, bit for bit the plain shift-and-dot form kept in its tests as the reference); `SubBlocks` (the one 100 ms K-weighted accumulator, `push_frame` -> the channel-summed mean square on a non-drifting boundary, shared by `LoudnessMeter` and the app's Master meter); `lufs(mean_square)` (the one -0.691); `short_term` (EBU Tech 3341) as a pure function over 100 ms channel-summed K-weighted mean squares. |
| `crates/resampling/` | Sample-playback resampling and pitch shifting: playback ratio, cubic and sinc interpolation (`SincBank`, one table per Sampler instance), voices over `PlaybackSource` (`retime` moves sounding voices when a stretch lands); a Keys Keep Tempo voice is cut-invariant (its stretcher's anchored map sets the frames each chunk reads; `lag` is two per-frame sums, `drain` counts rendered frames from the one the source ended on); a slice's voice in one call (`note_on_slice`, `VoiceSpan`: start, end with its fade, fade-in, tuning), `fade_out_all`/`fade_out_where`, steals that fade (`STEAL_FADE_SECS`), which kind of voice still sounds (`any_voice_with_end`) and the fade of the voices past a frame (`fade_out_ends_from`); `batch` is the streaming sample-rate converter (about -120 dB stopband; for files, and for a Windows microphone at another rate than the engine, whose callback needs `reserve` first and adds `lookahead` to the latency) on the `SincKernel` the take drift correction shares. |
| `crates/region_engine/` | The SoundFont player's engine. Choosing regions: `Region` (what SFZ, SF2 and the Drum Kit build, every value resolved, SFZ's defaults), `Bank::new` (per-key and per-controller lists, the region caps; off the audio thread) and `Chooser` (held keys, pedals, controllers, key switches, round robin, random; `note_on`, `note_off`, `controller`, `released` write `Start`s into the caller's `Starts`, no allocation). Playing: `Engine::new(bank, sounds, rate, seed)`, `event(Event)` at the frame the next `render` starts with (the caller cuts its block, as `event_walk` does), `set_sample_rate`, `silent`, `release_all`, `steals`; after `new` no allocation or lock, any block cut gives the same bits. A region's `group`/`off_by`, `off_mode` and polyphonies say what its start silences; 256 voices sound and as many fade; each voice reads its own sound (`resampling::SincBank`), its `envelope` (`Fall::Exponential`, sfizz's -90 dB) stepped every 16 frames, pan, width and position as sfizz has them, `note_expression` on top. What moves a voice is its region's routes (`Route`: a `Source`, controller, note value, LFO or envelope, through a curve, times an optional second one, onto a `Target`; LFOs' and envelopes' are added every 16 frames, the others when a controller moved; a step ramps over 128 frames at 48 kHz), its two filters (`Filter`, sfizz's laws on `biquad`'s coefficients), up to eight LFOs (`Lfo`), a pitch and a filter envelope (`mod_egs`) and three EQ bands (peaking `Filter`s); what the last three need per voice is lent from a pool (`Extra`), so a plain voice carries none of it. `amp_random` and `pitch_random` are drawn per voice; every random series starts again at a reset, so two exports are alike. Every region is one `Part`'s (`Region::part`, 256 of them; `set_part`, neutral by default): gain, balance, tune (gliding or from the next hit), attack and release factors, an envelope of its own, `run`, a choke group between parts (`choke`, which the caller calls on a hit, sounding or not; `cut_part` for a host's choke) and a hit limit that a polyphony of the part's regions replaces. Poly pressure (`Event::PolyPressure`) is per key for `lopolyaft` conditions and for the regions it starts (a cymbal's grab: a region without a sample makes no sound and only silences), and a voice whose region reads it takes no pressure swell. The player's Attack, Release and Tune are part 0's; its other knobs are `set_tone` (a low pass over all voices, open is bit for bit not there) and `set_level`. The sounds: `SoundData` (16-bit kept as 16-bit, else f32) and `Playback` (a region's frame range and loop, clamped; `fill` copies any stretch as f32 with wraps and sfizz's S-curve crossfade, `wrap` moves a `Playhead`; no allocation). The rules are sfizz's. |
| `crates/region_loader/` | A `region_engine` instrument from files, for a plugin. `Loader` (main thread): `start(Request { instrument, files, silence_allowed }, reduce, edit, host)` (`reduce` cuts the parsed `.sfz` down before its sounds are chosen; without `silence_allowed` a load with nothing readable fails) reads an `.sfz`, or an `.sf2` preset, and/or single sound files (each one region: its own pitch on every key, linear velocity, once) on a thread of its own, `edit` having the regions (the files' last) before the bank; `take_found` gives the `Description`; 16-bit held as 16-bit, loop points from the file, four decoding threads, one loader at a time, sounds an engine still holds shared by path, size and time. `AudioSide` (audio thread): the engine, `send`, `midi` and what MIDI has moved, `swap_in` (fades the old engine over 6 ms, swaps at a block's start) and `adopt`; no allocation or free. |
| `crates/rt_handoff/` | Wait-free GUI-to-audio-thread handoff: `Mailbox`, `SpscRing`, `BoundedMpsc`, `SeqCell` (one writer's `[u64; N]` snapshot, the cell under the transport stamp, drift fit and MIDI tick stamp); no audio-side allocation. |
| `crates/sample_asset/` | `SampleAsset`, its non-destructive edit stack (`SampleEdits` the switches, `Measures` what a scan, `measure`, found), loop points and crossfade looping; `bake.rs`: `bake` (edits, then stretch with onsets, then tune, off the audio thread) and `with_mirror`; the one zero-crossing search (`zero_crossing_near`, `CrossingSearch::Outward` for `snap_to_zero_crossing`, `Backward` for slice starts, a DC offset removed). `slice_table.rs`: the Slicer's `SliceTable` (method and knobs, manual points, suppressed positions, base key and White keys; every edit rule as a method; `resolve` to at most 64 slices with their keys; Sensitivity by rank, `passing_onsets`; `base_key_for`; versioned bytes that keep what is valid and count the rest) and the slice fade and snap-window constants, which the app's slice export bakes into its files too. |
| `crates/scale_steps/` | The one place for "which notes are in this scale": `Scale::new(root, intervals)`, `contains`, `pitch_class_mask` (bit 0 = C), `step_of` (off-scale: the step below plus a positive alteration), `pitch_of`, `shift` (in-scale pitches only), `degrees`, `len`. Step 0 is the root at pitch `root` (0..=11), steps count across octaves, results outside 0..=127 are `None`; the app builds it only through `KeyboardScale::steps` (`source_audit` keeps `intervals()` out of the rest). `chords::Key` takes the mask it gives; no dependency between the two. |
| `crates/sf2/` | A SoundFont 2 reader, from the 2.04 specification: `Sf2::open` (tables only; presets by bank and program, `info`), `preset` (one preset as zones: each preset x instrument zone pair with its sample, its generators by number in SF2 units, not yet clamped, and its modulators as the file has them with the nine defaults FluidSynth plays), `read` (one sound's frames, by seek). `sm24` unused, SF3 refused, the file untrusted, 64,000 zones a preset at most. `find`/`PresetHeader::number` (bank and program), `preview` and `fingerprint` (length and tables) serve the SoundFont Player and the app; `fixture` (feature) builds a small file for tests. |
| `crates/sfz/` | An SFZ parser (`SfzInstrument`, `SfzRegion`, `parse`, `parse_file`): the header hierarchy, includes and defines, every opcode a sample player needs to pick and shape a hit, curves and controller modulations at their starting values, and a count of the opcodes it has no field for (`opcodes.rs`: sfizz's aliases in one table); the Drum Kit importer reads it. `regions` turns an instrument into `region_engine`'s `Region`s (controller modulations, filters, the simple and numbered LFOs, the pitch and filter envelopes and the crossfades as routes, the EQ as bands; what does not play is named in `unsupported`), with the controllers' start values and the key switches' names; `RegionSet::add_player_mix` adds the player's own CC 7 and 10 routes where the file claims none. And the one answer to "what does this instrument need": `needs(path, limit_root, audio_extensions)` (texts and sounds with sizes, names not found, top folder, fingerprint, the sound a list plays for it; names found across `\`, case and `..`, never through an absolute path or a link out of the folder), `includes` (the fragments a list hides) and `is_instrument`; 64,000 regions, 16,384 on a key and 1,024 opcodes in a header at most. `is_drum_kit(name, sound names)`: whether a file is a drum kit. |
| `crates/smoothing/` | Parameter smoothing: `one_pole_coeff(time_constant_ms, sample_rate)` (the one `exp(-1 / (tau * sr))`), `one_pole_gain_secs` (the `1 - exp(..)` step of a `value += coef * (target - value)` glide, in seconds, `f64`) and `OnePoleSmoother` (a parameter glide against zipper noise: `tick`, `tick_arriving`, `tick_rate_limited`, `snap`, `rearm`/`follow`); no dependency. |
| `crates/stereo/` | Shared stereo building blocks: Mid/Side (`mid_side::encode`, `decode`, `side_step`), the one constant-power pan law (`constant_power`, the Mixer's, and `constant_power_unity`, unity at the centre; every instrument's internal pan uses them), the one balance law (`balance`, -1..1), the image positions of a pair (`image_gains`, `moved_position`), the `head` model (Woodworth delay, Brown-Duda shadow shelf, `mono_dip`), and `Stereoize` (the mid, high-passed at 220 Hz and smeared by four Schroeder all-passes, added to the side: the mono sum and the bass stay put). Callers: the Mixer (`audio.rs` pan law), the Parametric EQ (Mid/Side), the Slim Piano (`piano_core`), the Triadic Synth, the Stereo Imager and `note_expression` (`balance_gains`). |
| `crates/project_package/` | The container of a `.slimphonic` project: `write` (files relative to a root as one ordinary zip, audio stored, the rest deflated at level 1, fixed timestamp), `list`, `unpack` (into an empty folder; skips unsafe names, symlinks, encrypted, case-duplicates, other methods, `__MACOSX/`, corrupt data, and reports each; refuses a package listing a name twice). Wraps the `zip` crate with deflate only; its tests run `unzip`, `zip` and `7z` when installed. |
| `crates/stretch/` | Phase-vocoder time stretcher (tempo change, pitch kept): `Stretcher` streams, `stretch_buffer` does a whole buffer. A Rust port of the design of Signalsmith Stretch (MIT, `LICENSE-SIGNALSMITH`); `Stretcher` is time-stretch only. `pitch::PitchShifter` is the Precise pitch and formant shifter (time ratio 1, own state, not the Stretcher's). `set_rate` / `input_needed` / `process_anchored` stream on an anchored time map (a block's input position follows from its output frame alone, so any cut of a render into calls gives the same bits; a new anchor only when the rate value changes); `process` is the per-call-ratio path. |
| `crates/string_resonance/` | The Slim Piano's sympathetic-resonance bank (`Bank`): 88 strings as coupled-form f32 resonators (a detuned fundamental pair from A1 and an inharmonic second partial per string, 252 in all), per-string damping that slews without a click, retunable in place, asleep it costs nothing; `process` ADDS stereo output panned by key position. No dependency on `physmod_core`. |
| `crates/sweep_clock/` | The sweep clock a modulated-delay effect shares: `ClockLine`, a phase that chases its target instead of stepping; `Clock`, `CLOCK_RATE_RANGE` and `CELL` (the Chorus re-exports them); `LogSweep`, the unit-free log-triangle sweep (phase, Depth/Width/2 Hz-scale glides, cell stepping, `jump`) the Flanger maps to delays; `Follower` (the running peak of both input channels read per cell, 5 ms attack, release from Env release, 0 at -48 dB to 1 at 0 dB; `LogSweep::push` feeds it) gives each `Cell` an `offset_oct` = Env x level x `ENV_REACH_OCT` (2) octaves, exactly 0 at Env 0; `set_skew` (default 0.5, glided in cells) makes the fall take that fraction of the cycle, 0.5 being the plain triangle bit for bit; `loop_clip(y, b, drive)`, the Flanger's and the Phaser's raw cubic loop clip. |
| `crates/swing/` | The swing warp: `Swing` (amount, feel in ms), `warp` and its exact inverse `unwarp` over plain quarters-per-bar and `bpm_at`; no allocation, for the app's notes and a bundled note effect alike. |
| `crates/transient_core/` | The Slim Transient Shaper's DSP: a two-band, threshold-free transient shaper, plus `drum_punch`. |
| `crates/vst3_abi/` | Hand-transcribed VST3 COM/vtable ABI for hosting one main stereo bus with note input. |
| `crates/warmth/` | A one-knob "warmth" stage: gentle low-order saturation plus soft top-end roll-off, level-matched by a follower whose make-up is computed every 32 frames and ramped between (a block split anywhere gives the same bits). The Drum Kit's and the Transient Shaper's user; the Slim Piano's Drive is not this. |
| `crates/wav_meta/` | A WAV's own metadata: a RIFF chunk walker (`riff::chunks`), the `smpl` root note, fine tune and loop, the `acid` tempo and beats, read defensively (`read`); of a FLAC, the `smpl` chunk kept in its `riff` application blocks. |
| `crates/wav_writer/` | WAV writing: 32-bit float (header, one-shot `write_wav_f32`, the crash-safe streaming `WavFile`) and 16/24-bit PCM with `LIST/INFO` tags (`write_wav_pcm`, `PcmWavFile`). |
| `crates/waveform_scale/` | The vertical display law of every waveform the app draws (`Scale`: square root by default, linear, dB; `height`, `signed`); `DEFAULT` is the one line that reverts them all. |
| `crates/waveshaping/` | The Saturation plugin's waveshapers with first-order ADAA antialiasing (`Waveshaper`, `Adaa`); the Slim Piano's Drive is `SoftClipCubic` through `Adaa` too. |
| `crates/wind_core/` | The Slim Wind Instruments' engine over a `piano_core` wind `SoundSet` (two takes per root): one note per key (16, the next takes the quietest, a key struck again fades its older note, a key outside the roots' range is silent), `dynamic = strike + breath * (1 - strike)` smoothed over 20 ms, the take that supplies most of the mix attacks alone and the other joins at the same file position over 100 ms once past the root's settling frame, then the two are crossfaded linearly in amplitude by the dynamic on a level law that is dB-linear through each root's own measured levels at the takes' centres; a slow drift of pitch (+-3 ct) and level (+-0.3 dB) seeded by key and strike count; per-note pan, tuning, brightness and Pressure (= breath), bend +-2 semitones, a key let go decays with a 60 ms time constant (-20 dB after 138 ms, off at -60 dB) and counts and is stolen first while it falls, all notes off takes 80 ms, a choke the steal fade (both multiply with a running release). Play (`set_play`, `Play`: Chords, Mono, Mono glide; Mono and Mono glide share one line logic, `settle_line`, and differ in the move): in Mono every move (a key struck over a held one, or the sounding key let go with another held) ends the sounding note in the steal fade (`steal_key`) and attacks the new one, no glide, no transition. In Mono glide a key struck over a held one slurs, with no attack: the new note starts in its steady part (`Slur`: both takes joined) at the loop position found by a normalised correlation (`Voice::phase_match`, over one period of the new note's pitch, 0.1 to 0.16 ms on the real sets; at most one slur per frame: the line moves from the note that sounded to the highest key struck, or back to the newest held key once the sounding one and any others are let go) that sounds in phase with the old one, the two cross-fading over 40 ms on one pitch line (`Slide`, `set_glide_secs`); letting go of the sounding key slurs back to the newest key still held (`note_expression::NoteStack`, each held key keeping its own velocity, pressure and expressions); within one frame note-offs apply before note-ons and of several note-ons only the highest sounds. Vibrato (`set_vibrato`): pitch, level and tilt together, entering 0.25 to 0.55 s in, deeper with more breath, seeded by key and strike count, a slur counting as a strike. Transitions (`transition.rs`, `Engine::set_family`, `Family`: Plain, Saxophone, Trumpet, Horn, Tuba, Trombone; the plugin switches one off by naming it `Plain`): over a slur a level dip, tilt lift and pitch offset that follow the frames since it, a pure function of the keys and the target's strike count: a saxophone key change, a brass lip flip, passing partials (a pitch staircase, from each instrument's open series and primary-fingering table: the B-flat trumpet, the F horn, the B-flat tuba with three valves) or valve break; the trombone's table holds slide positions, another position being a 30 ms, 3 dB soft dip with no scoop and no glide. Glide is capped at 60 ms (`MAX_GLIDE_SECS`). Colour (always on): a glide's old note moves by `resampling::GrainReader` (pitch-synchronous grains on the root's known period grid, marks on a peak) instead of by reading speed, so its colour stays, the new note entering unbent when the glide ends (`Engine::glide_end`, driven by `pending` and not the FIFO event queue), matched in phase against a render of a copy of the old voice (`Voice::phase_match_rendered`) and cross-faded on equal power when the match is poor (`POOR_MATCH`); a jump (glide 0, passing partials) is not coloured. Section (`set_section`, 1 to 6 players, 1 by default and then bit for bit one player): a note is up to six voices sharing an `age`, its own root, at 2 the nearer root beside it (the lower at a tie), at 3 both (`section_plan`, one more than 9 semitones from the key, `MAX_SHIFT`, left out), at 4 to 6 a double of each in turn on the same recording, detuned (`DETUNE_CENTS`), panned by how many sound (`GAINS`: a pair 0.15 either way, three with the neighbours at 0.3, six out to 0.6), each with its own drift and vibrato, the added ones entering 10 to 30 ms late (`entry_ms`, seeded by key and strike), at the first root's level and 1 / sqrt(count) each; every end, steal and slur takes them all. Events are queued on absolute frames and weights move on `piano_core`'s 32-frame grid, so any block cut gives the same bits; no allocation. `Engine`, `Family`, `MAX_NOTES`. |
| `crates/wummsgeber_core/` | Shared DSP core of the Wummsgeber ducker/shaper: one repeating free-drawn level curve, tempo-synced or triggered. |
| `crates/xorshift/` | `XorShift64Star`, a small deterministic RNG so tests can pin a seed without `rand`. |

**`crates/`** — pure DSP/data (plus the CLAP ABI and the plugin-side
plumbing on top of it), no `egui`, each independently `cargo test`-able:
- `alloc_counter` — test-only (a dev-dependency of the app and the
  bundled plugins): the counting `#[global_allocator]` (allocations,
  frees and reallocs, per thread) that lets a test prove a hot path
  neither allocates nor frees; never linked into a real build.
- `arp_patterns` — `step(pattern, step, held, range, random, &mut out)` writes the
  tones one step plays (held tone, semitones from it, steps it rings) into a
  `MAX_STEP_TONES` buffer and returns how many; `held` is the pitches, low to high; each `Pattern`'s doc comment is its definition (Bram judges them by ear). Pure and
  allocation-free, so the performance panel's clip Arp (`midi_performance.rs`) and a real-time
  arpeggiator share one set of patterns. `L` is the held tones repeated over the Range's
  octaves, low to high. The eleven: Up (`L` low to high, again from the bottom), Down (high to
  low), Up-Down (up then down, top and bottom once per turn), Random (any entry of `L`, by the
  random number), Alberti (lowest, top, then each inner tone alternating with the top, once per
  octave of the Range), Broken (up two, back one over `L`), Extended (up then down, top and
  bottom twice), Waltz (the lowest alone, then the others together on the next two steps, per
  octave) and Octave bass (the lowest alternating with itself an octave up; a Range of 3 walks
  0, +1, +2, +1), and Guitar picking and Guitar strum, which play the guitar grip of the held
  chord (`guitar.rs`: standard tuning, frets 0 to 4, moved so its bass is the lowest held note)
  and ignore the Range. Each `Pattern` has a stable `id` for saved files.
- `audio_decode` — `AudioFileDecoder` (packet-at-a-time decode, as
  stereo or as decoded), `decode_audio_file` (whole file, stereo) and
  `decode_mono_or_stereo` (keeps mono mono; the Sampler's and Drum Kit's
  sample loads), with the foreign-input rules written once: a truncated
  tail keeps what decoded, a bad packet is skipped, no audio is an error.
  `fmt_trim` shows a PCM or float WAV whose `fmt ` chunk is longer than 16 bytes (other than
  18, WAVEFORMATEX, and 40, the extensible form, which `symphonia` accepts) as one with 16:
  a synthesized 36-byte head, then the file from the end of its `fmt ` chunk, through a seekable
  view (found by `wav_meta::riff::chunks`; nothing buffered, the file untouched, the RIFF size
  left as it is so a streamed WAV still reads).
  `AUDIO_EXTENSIONS` lists what it decodes, each backed by a `symphonia` feature in its
  `Cargo.toml`; the app's `FileKind::Audio` is this list, so a format added here shows up in
  the Browser, the pickers and the drops at once.
- `biquad` — RBJ-cookbook filters (and `BiquadCoeffs::first_order`, a 6 dB/oct section; the Parametric EQ's own core, plus
  every other plugin's Tone/DC-block stage), and BS.1770's K-weighting
  (`KWeighting`, the one implementation for the app's LUFS meter, the
  Compressor's makeup and the Triadic Synth's loudness balance: any rate, f64
  state, no allocation, plus `power_at`; `loudness` and `chaos_osc` re-export it). `eq_curve_db` is the one
  summed EQ response (each band's sections built once, then evaluated
  per point; equal bit for bit to summing `eq_band_response_db`): the
  EQ panel's curve and the EQ plugin's mini curve both call it.
- `analog_character` — the parts of an analog imperfection, with no
  numbers of its own: `Feature` (off below a start, then one straight line
  to its max at Chaos 1; Bram 2026-11-03: no bend at 0.8), `seed` (a
  note's parts to one seed),
  `Draws`, `Drift` (a slow Ornstein-Uhlenbeck walk with spread 1, stepped
  every 64 samples from the note's start, smoothed). The Triadic Synth's
  basic waveforms use it through `chaos_osc::analog`; a Groovebox per-pad
  slop would bring its own numbers.
- `chaos_osc` — the Triadic Synth's chaos oscillators and the one
  waveform list; see `crates/chaos_osc/CLAUDE.md`.
- `chords` — `identify(notes, key, opts)` reads simultaneously sounding notes as one
  `Chord { root, kind, alterations, omissions, bass }`. Each `Kind`'s row (`Kind::shape`)
  lists its tones, the optional ones (dropped free), the omittable ones (dropped at a
  cost) and its family and prior; b5 #5 b9 #9 #11 b13 are read on top of a kind, never
  rows (41 kinds). Every sounding pitch class is tried as the root (an absent root too with
  `Options::rootless`) and the `Score` decides, field by field, smaller winning: unexplained
  notes, missing root, the bass's role (so the bass decides C6 against Am7), costly omissions,
  optional omissions, alterations, a 13 without its seventh, the kind's prior (triad, seventh,
  sixth or add, extended, sus, power, quartal), then with a key the non-diatonic tones and a root
  outside the scale, then a fixed order; `Reading` keeps up to eight `alternates` and `why`
  shows the winning score. A chord is
  canonical (`Chord::canonical`): an alteration giving another kind's set is that kind.
  Nothing explained, or one pitch class: the bass is the root, `fallback` set. The
  catalogue of readings is the test files (`ambiguity_tests.rs`, and `INVERSION_HOMONYMS` in
  `table_tests.rs`: the 71 inversions whose bass hands the reading to another root).
  Names: `Chord::name(Spelling)` writes one house style, the symbols in `Kind::symbol`
  ("", "m", "maj7", "m7b5", "6/9", "q3" ...), alterations after it in the order b5 #5 b9 #9
  #11 b13 (bracketed only after a bare major triad, "C(#5)", where they would join the
  root), costly omissions as "(no5)", optional ones never shown, then "/bass". `parse`
  reads that and the common variants (maj/M/Δ, m/min/-, ø, °, +, sus = sus4, alt = 7 b5 #5
  b9 #9, add/omit/no, brackets and commas) into the canonical chord, a name meaning its
  kind with every optional tone; `ParseError` gives a byte offset and a reason. Spelling:
  `SpellingKey { tonic, intervals: [u8; 7] }` spells a heptatonic key (the app's
  `midi_clip::spelling_intervals` turns a `KeyboardScale` into its seven), `note_name` is
  the app's note names, `Spelling::Key`, `Flats` or `Sharps` the chord names' root and bass.
  `names_follow_key` says whether a sample's names are spelt by the key at all: with fewer than 8
  named areas always, else when `IN_SCALE_SHARE` (0.8) of the sounding time is in the scale.
  `testdata/billboard_chord_labels.txt` is the McGill Billboard vocabulary (CC0, source in
  its header), read by a Harte reader in `billboard_tests.rs` only.
- `chorus` — a stereo chorus. To own one: `Chorus::new(sample_rate)` in the
  plugin's audio state, `set(&settings)` (start from `Default` or
  `ChorusSettings::electric_piano()` and assign fields; the struct is
  `#[non_exhaustive]`), `reset` in `reset`, `advance(frames)` after a stretch of
  skipped silence, and `process_stereo(left, right, mix)` once per block (it
  smooths the mix over 10 ms itself). `mix` 0..1 goes through `mix_law::
  dry_wet_gains`: 0 is the input bit for bit, 0.5 is the full classic chorus (dry
  at full gain plus the full wet, about 3 dB louder), 1 is pure vibrato (the dry
  faded out). A caller that wants the chorus and never the vibrato maps its knob
  onto 0..0.5, as the Slim Piano's does. The line is written at every mix, so a
  raised mix replays nothing older than the delay.
  A plugin with its own wet chain calls `process_with(l, r, mix, |wet_l, wet_r, woke| ..)`: the
  closure changes each chunk of the delayed signal in place before the mix, and `woke` is true on
  the first chunk after the chain rested (clear its filters). The chain rests while the mix has
  settled at 0 (the wet skipped, the dry untouched) and the rest begins on the exact frame the
  mix ramp ends, so any block cut gives the same bits; the caller counts nothing.
  A `Voicing` (`ChorusSettings::voicing`) gives up to
  `MAX_TAPS` taps per side (`Tap`: offset from the base, phase), a `Shape` (sine or
  triangle), a `cross_feed` (L = wL - g wR; `WIDE_CROSS_FEED` is Wide's 0.5), a `trim` (the
  three Types' wets match within 0.5 dB on pink noise) and a `shimmer_ms` (`SHIMMER_HZ` = 6,
  free-running, at any Depth; Ensemble's 0.15). Every voicing sweeps from one `f64` phase
  and glides its depth target, `depth * min(1, 2 Hz / rate)`, over 20 ms (a rate that jumps is as safe as a
  depth that does; a depth set before any audio snaps). `set` edits the
  voicing in place when it is the same Type (knobs) and otherwise fades the new one in and the
  old out over `SWITCH_MS` (up to `MAX_LAYERS` = 3 at once, one render loop and one set of
  phases, frame-counted so block cuts stay exact; a fourth Type takes a silent layer, else the
  quietest). `advance` alone uses the closed-form skip. The sweep lives in
  `sweep.rs`. `set_clock(Option<Clock>)`, called at each cell start (`frames_to_next_cell() == CELL`), so
  block cuts drop out (`Clock`: LFO cycles at the next frame, cycles per frame; a rate clamped to
  `CLOCK_RATE_RANGE` 0.01..40 Hz, which also bounds `rate_hz`, so a stopped synced plugin free-runs at its division's rate above 10 Hz): each cell's phase is the
  line's; a difference to the running phase (first clock after free-running, a seek, a loop
  wrap) is chased the shortest way at 0.75..1.25 x the rate, never stepped (half a cycle in two
  cycles of the LFO); `None` free-runs on from the phase reached; the 6 Hz shimmer ignores it; before any audio
  the first clock just sets the phase;
  `advance` moves the phase at the clock's rate. Above 40 Hz the phase never locks (it runs
  at most 50 Hz). Re-setting the clock from one exact line at each cut gives bit-identical
  renders (`clocked_splits_agree_within_minus_100_db` measures it).
- `clap_abi` / `vst3_abi` — the raw, hand-transcribed C/COM ABI structs
  both hosts (`clap_host.rs`/`vst3_host.rs`) *and* every bundled Rust
  CLAP plugin build against — one shared, byte-for-byte-correct
  source of truth for the wire format, not copied per plugin. Our own
  extensions grow by appending fields the caller pre-fills with
  `Default` (`ClapDynamicsMeter` gained `input_level_db` and
  `makeup_db`, which only the Compressor writes), so a plugin built
  against the old struct still works unrebuilt.
- `clap_plugin_support` — what every bundled Rust plugin builds on,
  one layer above `clap_abi`: `Instance<Shared, AudioState>` (the
  object behind `plugin_data`, with the one `Sync` argument for the
  shared/audio split), `MainThreadCell` for main-thread-only state, `MainThreadReport` (ask once, report on the main thread; `VoiceInfoHost`, `NoteNameHost` on it),
  `ParamSpec` + `PluginParams` (a whole `clap.params` from one
  description per parameter), the magic/version/f64-per-param state
  format, the stream and C-string helpers, the null-safe host calls
  (`request_callback`/`Instance::request_callback`, `host_extension`,
  `MiniCurveHost` and `curve_value` for a `clap.mini-curve-display/3`
  curve,
  `abstract_state_path`/`absolute_state_path` for a state that names
  files), the sleep side of `process` (`TailCell`/`Instance::tail_ext`,
  `SleepGap`, `request_process`; `plugins/CLAUDE.md`, "What `process`
  returns"),
  the host's transport read once (`host_transport` gives a
  `HostTransport`: playing, song position, tempo and its per-frame ramp,
  the loop; `HostTransport::beat_at` is the one beat-at-a-frame rule,
  ramps and loop wraps included; `transport_tempo` is its tempo alone),
  a note effect's side of notes (`note_out.rs`: `NotePort` and `PluginNotePorts` give
  `Instance::note_ports_ext`, a whole `clap.note-ports` from two constant tables;
  `push_note_on`/`push_note_off` send a note at a frame, `IS_LIVE` on request), the song's
  swing (`swing_ext` looked up once, `host_swing` per block: the app's
  `com.slimphonic.swing`, straight in another host or a sandbox child),
  and `single_plugin_entry!` (descriptor, factory, `clap_entry`; `plugin_entry!` for a
  `.clap` with several descriptors, `single_plugin_entry!` being its one-pair form), all
  inside `clap_abi::ffi_guard`. See `StyleGuideAndTips.md` section 11.
- `clap_test_host` — test-only (a dev-dependency of the bundled
  plugins and the app): a minimal in-process CLAP host that drives a
  plugin through its real C ABI, plus the shared concurrency test
  (`process` on one thread while another saves/loads state and reads
  params and latency; `TestPlugin::set_transport` sends a playing
  transport with a song position and a tempo ramp). It offers `clap.voice-info` and
  `clap.mini-curve-display/3` host side (axes for a gain response and a
  time series, each narrower than the app's), counting their `changed` calls
  (and any made off the main thread). The Rust plugins run it in-crate; the app's
  `clap_host/concurrency_tests.rs` runs it on every committed `.clap`
  as the host loads it.
- `compressor` / `dynamics_core` — `compressor` is an older, small
  bus-compressor core; `dynamics_core` is the newer shared core behind
  the three real Dynamics plugins (Gate, Compressor, Limiter) — check
  which one a given plugin actually depends on before assuming. Only the
  Compressor uses its RMS detector, which is bias-corrected from a reset
  or a silence (it reads the true level from 1 ms on, the old reading bit
  for bit once settled), and on that start it attacks faster for the first
  moments of signal (`fast_start_attack` in the plugin). All three share
  `GainComputer`'s centred knee (`W/2` either side of the threshold, so
  past the knee the curve is the hard-knee line whatever the width); also
  only the Compressor's: `amount_to_ratio` (its Amount as a ratio, shared
  with the app's graph), the program-dependent release
  (`ProgramDependentEnvelope`: a second follower 10x slower in attack and
  release beside the knob's, the deeper wins; off, the plain follower bit
  for bit). The Compressor's makeup is no longer here: it is a
  pure function of its parameters (`makeup_db` in the plugin). The Gate and Limiter keep Peak
  detection and their own lookahead knob.
- `crossover` — the Linkwitz-Riley 4th-order two-band split
  (`Lr4Crossover`, `StereoLr4` for a pair sharing one frequency; 0.006 dB
  flat when the bands are summed, retunable mid-stream with its state
  kept; `prime(x)` sets the state of a held level so engaging has no step).
  `Lr4Allpass` is the one biquad an LR4's low + high equals; `Lr4Split3`
  splits into low, mid and high with the low band through the upper split's
  all-pass, so the three sum to the input through two all-passes (flat in
  level). The Transient Shaper, the Wummsgeber and the Drum Kit use the
  two-band split; anything that wants to process bands separately and sum
  them without a seam should.
- `curve` — the free-draw point+tension curve model automation and the
  Wummsgeber envelope shape are both built from; `eased` is the tension law
  alone, public for a ramp that is not a segment (the LFO-macher's fades).
  `clip_fade_shape` is the clip fades' drawn one-value curve (`eased(t, -k)`: the
  straight line at 0, a J towards -1, its mirror towards +1) and `clip_fade_gain` what
  plays, `sin(pi/2 * shape)`; the clip below keeps `sqrt(1 - g^2)` (`clip_mix::complement`).
- `decibel` — the one amplitude dB/gain pair, never inline `10f32.powf(db / 20.0)` or
  `20.0 * g.log10()`; a caller that must not see `-inf` uses `gain_to_db_floored` with its own
  named floor (`dynamics_core::level_db`, `sfz::amplitude_to_db`).
- `delay_line` — the circular-buffer/fractional-delay primitive behind
  the Delay plugin's own taps *and* the Reverb's FDN tank; `SchroederAllpass` (the Delay's
  diffuser section, also the smear inside `stereo::Stereoize`).
- `ducker` — the Reverb's and the Delay's Duck Amount/Attack/Release: `Ducker::next_gain` takes
  the dry input frame and returns the wet gain (exactly 1.0 while nothing is ducked); the
  param ranges are constants here so both plugins publish the same ones.
- `dither` — TPDF dither (`TpdfDither`: the export and the piano set) and the noise-shaped quantiser.
- `envelope` — the one AHDSR amplitude envelope (`Envelope`,
  `AdsrParams`, the tension curve `envelope_curve`) every bundled
  instrument plays: the Triadic Synth directly, the Sampler through
  `resampling`'s voices (which re-export it); the Sampler's
  drawn curve (`ui/widgets/waveform.rs`'s `envelope_curve_points`) mirrors it. A
  note-off before Sustain releases to the lower of the release curve
  and the curve the held note would have followed, so a tap never rings
  longer or louder than holding the key. `retrigger` (a mono synth's next
  note) starts the Attack from the level it is at, never from 0; a plain
  `trigger` is bit for bit as before. `delay_secs` (SFZ's `ampeg_delay`,
  no widget shows it yet) waits before the Attack at the level the Attack
  starts from (silence, or a retrigger's level); at 0 the Delay stage is
  never entered, bit for bit as before. `exp_depth` (how far an exponential fall goes; 9.0),
  `release_follows_held` and `end_at_zero_sustain` are the SoundFont player's to change; their
  defaults (`AdsrParams::DEFAULT`) are what every other instrument plays. `Fall::Shaped` (the
  SoundFont player's `ampeg_*_shape`) reads each stage's tension field as SFZ's shape
  (`shape_curve`). A caller with several envelopes per voice computes
  `AdsrParams::exponents` once per block and calls `Envelope::advance_with` (plain `advance` works out only the exponent of the curve it is following, none in Sustain); tension 0 costs no
  `powf`. A new instrument uses this.
- `fft` — hand-rolled radix-2 FFT and the two-length band analysis (the
  Parametric EQ's display, the Meter Bridge).
- `idf` / `sfz` — importers for two third-party drum-kit/instrument
  formats (MusE `.idf`, SFZ) the Drum Kit importer reads.
- `note_values` — the tempo-synced note values a rate knob steps through: `LFO` (19, "16 bars" to
  "1/32T", labels saved in projects) and `CHORUS` (its "4 bars" to "1/16T" slice), each with a
  `_LABELS` slice for `RateSpec`. A bar entry scales with the meter through
  `quarters(quarters_per_bar)`. Never reorder: an index is what gets stored. The Delay's and the
  Triadic Synth's own lists have not joined yet.
- `mix_law` — the one shared dry/wet mixing curve.
- `physmod_core` — the Luthier's physical-modelling string DSP and its
  parameter table (`physmod_core::params`), its canvas geometry
  (`physmod_core::canvas`: the cabinet outlines in Size units, bridge
  points, hole layouts, polar mic placement with the inside / close /
  far distance travel, signed distance to the outline) and its mics
  (`mics.rs`: one or two, each mode heard by its nearness to the mic).
  The app links it too, so the Luthier panel's canvas draws the same
  geometry and ids the plugin computes with. Also here: the Harp body
  template (Shape 4, `bridge.rs`/`body`), the mechanics layer's own mic
  send, the damper's pad relief, strings 2-3 stored as offsets from the
  main row, phantom partials and the tension-modulation glide (the
  string engine); the residual FIR is a partitioned FFT convolution
  (`residual.rs`, on `crates/fft`).
- `note_expression` — one voice's note expressions, written once for every bundled
  instrument: `NoteExpressions` (`set(kind, value)` in the ranges a CLAP host sends,
  `tune_ratio`, `next_gains` = the balance law times a 0..+6 dB pressure swell, `next_brightness` and
  `tilt_gain`), `balance_gains` and `Tilt`. A value set before the voice's first frame is its
  starting value; one set later ramps over 5 ms counted in frames, so block cuts change
  nothing. `powf` runs on an event only (the tilt's gain follows the linear offset as a
  geometric ramp). The tilt copies the Slim Piano's form (`x + (g - 1) * highpass(x)`, 2 kHz).
- `resampling` — pitch-ratio/playback-rate core behind the Sampler's
  own voice architecture. A voice carries a `note_expression::NoteExpressions` (a note's
  pan, tuning, pressure and brightness, all neutral, so bit for bit as before and no work,
  until set): `VoicePool::express_newest` sets them on the newest voice of a note,
  `express_where(pick, kind, value)` on every voice a host's address picks. `delay_newest` holds
  a voice back a number of frames before it starts at all (SFZ's `delay`: playhead
  and envelope still). `fade_out_where(pick, frames)` ramps voices out and ends them (a host's
  wildcard note-off or choke) and `fade_out_all` all of them (a Mono slice's cut); a running
  fade is never lengthened.
  The Slicer's voices start through `note_on_slice(note, id, ratio, envelope, gain,
  VoiceSpan)`: start frame, an optional end frame (silent there, after a linear fade of
  `end_fade_frames` that follows the playhead's distance, so a retune or `retime`, which
  maps the end with the playhead, still lands on it), a fade-in and the note's tuning, set
  on the pushed voice with no search. A steal or a lowered limit fades the oldest voice not
  already ending over `STEAL_FADE_SECS` (2 ms; a voice no block rendered yet is removed:
  cutting it is silent), and the limit counts only voices not ending (the Sampler's both
  modes). So does a Keys Keep Tempo key that finds all 12
  stretchers taken: it fades the oldest stretched voice (`assign_stretchers`) and waits, silent,
  for that voice's stretcher, which `free_faded_stretchers` takes the frame the fade is done,
  inside the block when it ends in it (so the key starts within 2 ms, and no more than 12
  stretchers are ever in use); a pool that steals nothing renders bit for bit
  as before (`feature_render`'s pins in `voice_end_tests.rs`). `VoicePool::new(capacity)` stores twice the
  polyphony so those fades have room; when the storage still fills, the oldest fading voice
  is cut (the fallback). The cost: about 1 us per note-on at 256 stored voices (scans and
  `Vec::remove` of a large `Voice`), and the per-frame end check costs a plain voice about
  2-4 % (`bench.rs`'s `bench_voice_pool_64_voices`, and `voice_end_tests.rs`'s
  `bench_three_128_note_chords_on_one_frame`; 64 voices per
  256-frame block, 237 to 246 us cubic and 490 to 501 us sinc, power-saver), accepted.
  `any_voice_with_end` tells which kind of voice still sounds (the Sampler's Mode switch
  follows it) and `fade_out_ends_from(frame, frames)` fades the voices with an end whose
  playhead is at or past `frame`, saying whether there were any (the Sampler keeps its
  mirrored build until they are gone).
- `onsets` — `detect(mono, rate, &Config)` returns onset frames: spectral flux,
  an adaptive threshold, then a search back to the attack's start. A hit on the first frame counts
  (the first window is measured against silence, when it is loud enough to be a hit). The Sampler's
  marker snap and Keep onsets (`sample_asset::bake`) use it. `detect_ranked(mono, &Config)` is its sibling, not its
  base (`detect`'s attack search and spacing keep the earlier of two, so its result cannot
  be rebuilt from a ranked list): every candidate onset, ascending by frame, each a
  `RankedOnset { frame, strength }` with strength `(flux - median) / max_flux` in 0..1. The
  Sampler's Slicer filters it by its own Sensitivity and Min length, and its Playback marker
  snap reads the same list. Both cost about 0.5 s per minute of 48 kHz audio in power-saver
  (the FFT), so the Sampler runs it at load only in Slicer mode slicing by Onsets.
- `piano_core` — the Slim Piano's engine, in modules: `manifest` (every field
  validated on read, the error names field and file; the set's `kind` is
  `grand`, `electric`, `harpsichord` or `wind` (a wind root carries `settled`, the frame from where
  its note is the steadied one, required for that kind only and at or before the loop; `SoundSet::load`
  does not level a wind loop, its cross-fade stays, and `write_balanced` measures its tilt but trims
  nothing; `wind_core` plays it); what follows from it:
  a harpsichord (`plucked()`) has a light velocity law (`touch::plucked_db`: 8 dB x Touch x
  (velocity - 100) / 126, the tilt half of it, 0 dB at velocity 100 and Touch 0.5's calibration),
  ignores the soft pedal and the release velocity, has no unison and its own damper law (T60 0.5 s at F1 to 0.13 s at F6, full
  strength on every key, so a release sound on every key; `damper_t60`, `damper_strength`,
  `damper_rate` and `string_damping` take the kind). A set of one layer, of any kind, takes Tone as
  a tilt of up to `TILT_DB` either way, the level kept by `level_keep`), `set` (`SoundSet::load` decodes each distinct file once
  on up to 4 threads, dithered to 16-bit with a file-name seed so a load is
  bit-identical, each loop cross-faded by its `seam_mismatch` and then levelled (`level_loop`: divided by
  its own 50 ms level, both ears together, wrapping, turned up by at most `LEVEL_MAX_GAIN_DB`, so a
  lap holds no beat or slope of the note and the engine's decay carries the level), `source` (the
  looped 16-bit `PlaybackSource`), `balance` (the layer measurements the builder
  writes into the manifest: tilt, coherence and shelf power per root and gap, so
  `Engine::new` measures nothing), `keymap` (nearest root, re-pitched, the
  tuner's stretch interpolated), `touch` (the level law `f + (1 - f) v^p`),
  `morph` (the layer coordinate, a blend pair of two voices in the middle half
  of a gap, the measured tilt, `blend_secs`), `ageing` and `damper` (the decay
  re-applied over a flattened loop, the damper T60 by register, F6 a half damper,
  none above), `resonance` (the `string_resonance` bank fed with the voices' mid
  sum; sustain, held keys and sostenuto free its strings), `unison` (its voice is capped by
  `ageing::Cap`: never louder against its note than the two manifest decays say, so a root whose
  tail holds more of its strike does not beat in the tail), `width`,
  `variation`, `noise` (release and pedal noises from their own pool),
  `ep_fx` (the electric's Drive, Chorus and Tremolo: Drive is
  `waveshaping::SoftClipCubic` through `Adaa`, +0..12 dB in and the same gain
  out, so a quiet note is unity and loud playing compresses; Chorus is the
  `chorus` crate with a triangle sweep, the knob on mix 0..0.5 and a 150 Hz low cut on its wet (`process_with` with the high-pass on the wet); each a bit-exact bypass at 0), and
  small shared parts: `grid` (the one 32-frame grid every gradual thing sits on),
  `frame_queue`, `equal_power`, `tally`. Events are applied on absolute frames,
  so a block cut anywhere renders the same bits; `note_on`, `note_off` and
  `render` allocate nothing and take no lock (`engine.rs`'s header has the calling
  rules). Real sets are not needed to test: `test_support.rs` writes synthetic
  ones.
- `pitch_detect` — `detect_root` runs YIN on a mono buffer and returns the note,
  cents and a confidence, or `None` (the Sampler's Detect pill, on the decode
  worker). `PitchTracker` runs the same YIN core (`yin.rs`) on a stream: it
  low-passes and decimates to 12 kHz, reports an `Estimate` (`frame`, `f0_hz`,
  `confidence`, `voiced`, `rms`) per hop of 128 frames at 48 kHz, never
  allocates in `process` and gives the same estimates however the stream is cut
  into blocks. A voice outside `floor..ceiling` (each with a 6 % margin) is unvoiced, never read an octave
  off; four octave guards (first dip, continuity, 4/8-hop jump proof, move toward
  the note) hold a tracked note (continuity may swap the first dip only for an octave of
  it: a pure tone dips as deep at 3T, and a held twelfth-down lock would never end); voicing starts at -50 dB, ends at -55 dB or after
  3 hops with no dip, and the last pitch is held 20 ms. Read `voiced`, not
  `f0_hz > 0`. Stamps are strictly increasing: a consumer fills every ring slot
  between two stamps with the newer estimate (module doc in `tracker.rs`). Known
  limit: a fundamental more than about 17 dB under the second harmonic is read an
  octave up, and a voice with real alternation may lock an octave down (harmless for pitch-class
  correction). `Follow` (`follow.rs`, pure, no plugin types) turns estimates into a note:
  `step(&estimate, attract, keep, hold)` gives `Followed { current_note (MIDI number, octave
  included), cents_from_note, note_changed, voicing_ended }`; the sets are 12-bit pitch
  classes, a `keep`-only note stays current but is never chosen fresh, Hold (0..1) is a
  hysteresis of up to 45 cents (`hysteresis_cents`); an accepted octave jump is simply a
  note change an octave away. `analyse(mono, sample_rate, keep_going)` (`harmony.rs`; `None` once `keep_going`, asked before each piece, says stop) cuts a sample at its
  `onsets` and long cuts in pieces of 0.4 s or more, reads each as a note by `detect_root` (its
  fundamental must sound, or a chord would read as the low note its period suggests) or as a chord
  by `fft::BandAnalysis` per semitone from D3 to B6 folded onto the pitch classes, off-pitch
  samples included, and merges equal neighbours with no silence between them. A chord over its own
  root two or three octaves down repeats like that low note: strong partials 4 to 6, or 8, 10 and
  12, with nothing between them tell them apart (with something between, perhaps a bright lone
  note, it is `Unclear`). `Unclear` is every piece with a clear period, or with more than
  `PITCHED_SHARE` of its power in semitones that stand apart, and no certain name; a
  dominant seventh without that share is taken for noise and gives nothing. A chord's
  `bass` is a second `detect_root` on each piece low-passed at 200 Hz, its first 0.1 s (a
  kick) left out, kept when all certain pieces agree. Positions are in seconds.
  `sounding_time` folds the areas into seconds per pitch class and the count of named ones, both
  for `chords::names_follow_key`; an unclear area is in neither.
  The known limits are in the module doc. Raise
  `DETECTOR_VERSION` with every change that can alter a result.
- `psola` — the Fast shifter, TD-PSOLA (`lib.rs`: `Shifter`, `Config`, `latency_frames`;
  `marks.rs`: the pitch marks, the next one at the last plus the period and snapped (+-0.25 period)
  by normalised cross-correlation, coarse on the tracker's 12 kHz history and then at full rate,
  and reseeded where the snapped mark's sample is under half the loudest near it; `history.rs`:
  the sample rings, raw, anti-aliased and the copy of the 12 kHz signal). Output frame `t` shows
  input frame `t - latency` at ratio 1: `latency_frames(&Config)` is one pure function of the
  constants (`LatencyBounds`: the largest of the marks term, the longest output period plus the
  mark search's reach less the half period and a quarter a mark may sit from nominal; the lookup
  term, the estimate lag plus a hop; and the grain reads): 970 frames, 20.2 ms at 48 kHz with
  the 100 Hz floor (892 at 44.1, 1935 at 96 kHz), and the plugin reports exactly that. The lookup
  is never asked past the output position less the estimate lag and a hop: a frame beyond holds
  that estimate forward, so a correction lands up to one output period (12.6 ms at the floor)
  late; a grain's mark is chosen once its own segment length is known, and the correlation
  windows end just past the candidate mark. The ratio is clamped to +-400 cents where it is read
  (`MAX_CORRECTION_CENTS`), Character to +-6 st (`MAX_CHARACTER_ST`, one anti-alias low-pass, grains
  read faster than real time use the filtered copy). Calls are tracker-then-shifter in chunks of at
  most `max_call_frames` (a longer call is a `debug_assert` failure, a zero-filled gap in release).
  Output does not depend on the cut of the stream; `process` allocates nothing. Limits: a
  voiced path delay of up to half a period wanders (inherent to PSOLA); Character above 0 reads a
  voiced grain faster than real time, so it is cut to one input period either side of its mark
  (a Hann taper in input time) and the pair's window sum divided out (floor 0.15): the envelope
  follows the moved one within 0.6 dB at +6 (it was a comb of 4.3 dB); Character leaving exactly 0
  crossfades the unvoiced stream between the exact delayed input and its jittered grains over
  5 ms; at 100 Hz and below a voice is
  not tracked (the floor), so it passes as the delayed input.
- `rt_handoff` — wait-free handoff to the audio thread with no
  allocation or deallocation there: `Mailbox<T>` (owned values in, the
  replaced ones handed back to be freed elsewhere), `SpscRing` (the
  `f32` sample ring the input capture and preview streams use) and
  `BoundedMpsc<T: Copy, N>` (pushes from any thread, a full queue drops
  and counts; `plugin_log.rs`'s queue is built on it).
- `sample_asset` — `SampleAsset` plus its non-destructive edit list
  (trim/gain/fade/loop-points) — what the Sampler/wave editor
  UI all actually edit.
  - `zero_crossing_near(samples, dc, from, window, CrossingSearch)` is the one
    zero-crossing search: `Outward` (nearest either way) for the Playback marker snap
    (`snap_to_zero_crossing`), `Backward` for a slice start, which never moves into its own
    attack; no crossing inside the window leaves the point where it is.
  - `SliceTable` (`slice_table.rs`) is the Sampler's Slicer settings: the method
    (`Divisions`, `Beats`, `Onsets`, `Manual`) and `SliceKnobs` (Count 2..64, a
    `BeatGrid`, Sensitivity, Min length in ms), manual points (each with gain, pitch,
    reverse and active), suppressed positions, the base key and White keys. `resolve` gives
    at most `MAX_SLICES` (64) slices over the play region with their keys and the counts dropped
    (`over_max`, `keys_over_127`). Sensitivity is a rank, not a threshold:
    `passing_onsets` keeps the `round(n ^ s)` strongest of the `n` onsets in the play
    region (0 the strongest alone, 1 all; one within Min length of Play Start, whose slice is
    there anyway, passes without a place in the rank), the one rule `resolve` and the panel's dimmed
    marks share. Only active slices get keys, in order from the base key (a slice switched
    off keeps its place, has none, and the automatic base key counts the active ones): the
    one place a key is given a slice. The edit rules are methods: an edited proposal (moved,
    or its gain, pitch, reverse or active set) becomes manual and its position is suppressed,
    so a knob turn never loses it; a deleted proposal stays deleted until the method changes; `set_method(Manual,
    shown)` keeps the shown points as manual ones; `clear_for_new_sample` drops what
    described the old audio (points, suppressed positions, base key). `to_bytes`/
    `from_bytes` (the plugin's state) keep what is valid in order and count the rest.
  - `SLICE_FADE_IN_SECS` (0.5 ms), `SLICE_FADE_OUT_SECS` (2 ms) and
    `SLICE_SNAP_WINDOW_SECS` (3 ms) are read by the Sampler and by the app's slice export
    (`src/slice_export.rs`), which bakes the two fades into every file it writes: changing
    them changes what Send to Drum Kit writes as well as what the Sampler plays.
- `stretch` — a phase-vocoder time stretcher after the design of Signalsmith
  Stretch (MIT, `LICENSE-SIGNALSMITH`): `Stretcher` streams, `stretch_buffer` does
  a buffer, `stretch_offline` a whole sample with each onset's attack kept
  unstretched and a `TimeMap` (input to output frames, both ways) for the markers
  and loop; it polls an abort hook per STFT interval. Each kept onset lands where an even stretch
  puts it, every gap between two guards (10 ms before to 50 ms after) at its own ratio
  (`guarded_map`); one whose guard touches the one before, or leaves a gap a ratio outside
  `RATIO_RANGE`, is given up (`Stretched::onsets` lists the kept), except a first hit within 25 ms,
  held from frame 0 and off by its time x |ratio - 1|. `stretch_quick` renders a
  clip's first, rougher version from decimated mono slices. `Stretcher` is time only: no pitch
  shift (see `pitch` below). `Stretcher::new` allocates; `process` and `flush` allocate nothing, so a
  `Stretcher` built off the audio thread may stream on it. `stretch_buffer`,
  `stretch_offline` and `stretch_quick` allocate: never on the audio thread. The ratio is
  bounded in one place, `RATIO_RANGE` (1/8..8) through `bounded_ratio`; the Sampler and the
  app's clip stretch read it. At 1/16 a click train through the plain fallback came out silent.
  - `pitch::PitchShifter` (`pitch.rs`, the Zuiver pitch corrector's Precise mode; the API mirrors
    `psola::Shifter`): `PitchShifter::new(sample_rate)`, `process(&Input { left, right, character_st },
    lookup, out_l, out_r)` with the same `Lookup` (`&dyn Fn(u64) -> (ratio, f0_hz, voiced)` by absolute
    input frame), `reset`, `latency_frames`. Stereo in one complex FFT; per block the peaks of the
    summed power each move by `(ratio - 1) * f` bins (f from the phase advance) and are turned by
    the extra advance (one turn per peak, the same over its region), the stretcher's vertical phase
    prediction runs on the moved spectra (no horizontal one), and the formant envelope (the power
    smoothed by a triangle one f0 wide, a fixed 150 Hz without a usable f0) is divided out
    where a bin came from and put back where it lands, read at `f / a` for Character (+-12 st).
    The ratio is read at each block's centre inside `process` (clamped 0.25..4; unvoiced is
    ratio 1), so any cut of the stream into calls gives the same bits. Latency is
    `pitch::latency_frames(sample_rate)`: one 0.08 s block (4096 frames at 44.1 and 48 kHz, 8192
    at 96 kHz) plus one interval, because a block's work is split into 19 units over the interval
    after it, no call carrying a whole block (no allocation in `process`, `new` touches every
    page). Chunk the calls as small as the host's block; a call of any length is fine. Not in the
    Sampler's code: the stretcher's size and every pinned output are unchanged.
- `string_resonance` — `Bank::new(sample_rate, &tuning)` once per instance (88
  fundamentals in Hz; `equal_temperament` is the plain scale), then per
  block `process(mono_in, out_l, out_r)`, which ADDS into the outputs, plus the
  settings `set_damped(key, 0..1)` (0 a free string, 1 damped; at 0.98 or more a
  string is not fed), `set_skip(key, bool)` (a key that already sounds from its
  sample is not fed), `set_width`, `set_t60_scale` (0.5..1.5, undamped T60s only)
  and `set_tuning`. Check `is_asleep` to skip work; `reset` keeps the settings.
  Housekeeping runs on a 32-frame grid counted across calls.
- `swing` — `Swing::warp(beat, quarters_per_bar, bpm_at)` moves every second sixteenth of
  a pair (paired from each bar line) to `amount` of the pair, plus Feel's milliseconds at the
  tempo where the pair starts; `unwarp` is its exact inverse; beats before 0 and a bar's odd
  sixteenth stay. The app's `swing.rs` wraps it with the song's meter and tempo map
  (`src/pinned_table.in` pins the app's output from before the move, bit for bit); a bundled
  note effect reads the song's value through `clap_plugin_support::host_swing`.
- `transient_core` — the Transient Shaper's DSP (`TransientShaper`,
  `ShaperParams`, the pieces in `blocks`). The input is split by
  `crossover`; each band's mono level is a one-pole RMS read every `HOP`
  (8) samples in dB, and two follower pairs on that log level give an
  attack (fast over slow) and a sustain (a held peak over a tracking
  level), both dB differences, so the result does not depend on how loud
  the input is. A 1 dB deadband absorbs bass ripple and a floor fades
  the shaping out below about -85 dB (the followers hold still there, and
  the attack never reads more than `MAX_RISE_DB` = 20 dB, so a hit after
  silence reads like any other); only the high band has an attack pair, and
  the low band takes Low band share of that attack gain plus its own tail; Detail bends the attack rise (small
  hits count for more, bounded slope at zero); two Curve knobs bend the
  attack and sustain gains inside their caps (`bend`). The gain goes to
  the bands as a per-hop linear ramp, applied to bands delayed by a fixed
  1.5 ms lookahead (`clap.latency`), so a boost lands on the peak and a cut
  catches the leading edge; Link subtracts a 300 ms average of the applied
  gain so loudness stays near unity. The Mix and Output gains slew at a
  fixed rate per frame (5 ms for a change of 1), so any block cut gives the
  same bits; the first frame after `new` or `reset` takes the knobs as they
  stand. `set_params` recomputes per field
  (`per_field_param_changes_match_full_recomputation`). `drum_punch` is
  the one-knob mapping over the same engine (`DrumPunch`, 0.5 neutral,
  fixed drum settings): the Drum Kit's bus "Transients" knob, after
  Glue and before Warmth, with its 72-sample latency reported; the kit
  hands it only 0.4..0.6 over the knob's whole travel.
- `warmth` — the one-knob, level-matched Warmth stage (the Drum Kit's
  bus; meant for any synth that wants one): biased-tanh saturation
  normalized to unity small-signal gain, a blended treble shelf, ADAA
  on the nonlinear residual only, and a slow, stereo-linked,
  loudness-weighted level follower (no pumping: dry and wet energies
  decay together between hits), so the knob stays within 1 dB of the
  dry loudness on pink noise and drums (the follower's energy averages, `sqrt` and gain
  smoothing run once per 32 frames, its gain ramps linearly between grid points). Amount 0 is a bit-identical
  bypass. To reuse it: own a `warmth::Warmth` in the plugin's audio
  state, `set_sample_rate` at activate, `reset` in `reset`, and call
  `process_stereo(.., amount 0..1)` once per block (it
  smooths the amount itself); draw the param with `ui/widgets/`'s
  `warmth_knob` (label, 0-100 % of the control's range, hover help).
- `xorshift` — the one public seeded RNG (`XorShift64Star`, a zero seed
  replaced), for anything a test must pin or a randomize button needs;
  `physmod_core` and `dither` still carry private ones.
- `wav_meta` — `riff::chunks` is the one top-level chunk walker (`wav_writer`
  and the freeze header read use it); `read` returns `WavMeta` with the
  `smpl`/`acid` data and warning lines (for a FLAC its `STREAMINFO` and the
  `smpl` chunk `flac --keep-foreign-metadata` kept), never panics on crafted bytes.
- `wav_writer` — float WAV output: `write_wav_f32` (one shot),
  `copy_float_wav_with_tags` and `PcmWavFile::create_float` (tags go
  before `data`: symphonia ignores a `LIST` after it), and
  `WavFile`, the crash-safe streaming writer (header re-flushed
  periodically) the take writer records through.
- `waveshaping` — the Saturation plugin's own ADAA/oversampled curve
  library (hard clip, soft clip, tanh, tube, diode, bitcrusher,
  custom-curve); the Slim Piano's Drive uses `SoftClipCubic` through `Adaa`.
- `wummsgeber_core` — the Wummsgeber ducker/shaper's own DSP, shared
  the same "core crate + thin CLAP wrapper" shape as `dynamics_core`.

DSP gain-staging and smoothing gotchas: `plugins/CLAUDE.md`, section 15.

## Testing

- Each crate is tested alone (`scripts/ritual.sh --crate crates/<name>`); its tests must compile with warnings denied even if only the app uses it.
- Shared fixtures: `clap_test_host` (in-process CLAP host), `alloc_counter` (allocation proofs), `xorshift` (seeded RNG).
- `docs/recipes.md`, `docs/guards.md`.
