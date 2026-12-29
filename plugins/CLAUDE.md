# Bundled plugins (`plugins/`)

**`plugins/`** — one Cargo project per bundled CLAP plugin, all Rust
(the host and plugins build against `crates/clap_abi`; the header-only
CLAP SDK vendored unmodified in `third_party/clap` is the reference
that crate was transcribed from, and nothing compiles against it),
each building a `.clap` binary that's *committed to the repo*, not built as part of the main `cargo build` — see any one
plugin's own `Cargo.toml` doc comment for that convention (rebuild
into `X.clap.tmp` and `mv` it over `X.clap`, never `cp` onto it: a
running app has the old one mmap'd and dies with SIGBUS):
`slimphonic_arpeggiatore`, `_chorus`, `_compressor`, `_deesser`, `_delay`, `_drumkit`, `_flanger`, `_gate`,
`_limiter`, `_luthier`, `_meter_bridge`, `_parametric_eq`, `_phaser`, `_piano`, `_reverb`, `_sampler`,
`_saturation`, `_soundfont`, `_stereo_imager`, `_transient_shaper`, `_triadic_synth`, `_winds`, `_wummsgeber` (all effects except
Drum Kit, Luthier, Piano, Sampler, SoundFont Player, Triadic Synth and Winds; Arpeggiatore is a MIDI effect, a CLAP
`note-effect` the Browser lists under "MIDI effects").
`slimphonic_test_probe` is a test fixture, not a product: it
records what a host sends it and the lifecycle calls it gets, asks for a restart on a param edge, crashes, hangs or stalls on a param inside a sandbox host child only, sits outside every scan root and out of
the install script. Every one builds on `crates/clap_plugin_support` for its
CLAP plumbing, so its own `lib.rs` holds only its DSP, its parameter
table and whatever extensions are its own.

## Map

| Plugin | Owns |
|---|---|
| `plugins/slimphonic_arpeggiatore/` | Slim Arpeggiatore, a CLAP note effect (`note-effect`, no audio ports, one note port in and one out) on `arp_patterns`: the keys held (`engine.rs`) play as steps of a Pattern at a Rate of the grid (1/1 .. 1/12), over a Range of octaves, each sounding a Gate's share of a step; while the transport plays a step starts on the first frame at or past each grid line of the host transport (`engine::Timeline`, loop wraps and ramps followed), swung as the song is when the host offers `com.slimphonic.swing` (`clap_plugin_support::host_swing`, once per block; straight in a sandbox child or another host), the gate following the swung length; stopped, the steps run free from the key press at the transport's tempo (120 BPM without one), a start handing over to the grid's next line and a stop back to free run; every input event on its own frame. Expressions and other MIDI pass through. Its panel is the generic one until its own (unit 12). |
| `plugins/slimphonic_chorus/` | Slim Chorus, a CLAP effect on `crates/chorus` (Classic, Ensemble and Wide Types; a Type change crossfades) with its own wet chain (`tone.rs`: Low cut and High cut 12 dB/oct, Colour through `warmth` never oversampled, Width), Rate free or synced to a `note_values::CHORUS` division: while the transport plays the sweep follows the song position (`HostTransport::beat_at`, loop wraps included, the rate its mean over the segment; a jump is chased, never stepped), stopped it free-runs at the division's rate at the last tempo. The wet chain rests once a Mix of 0 has faded out (`Chorus::process_with` counts the frame, so block cuts never change a bit). `TAIL` with a tail of the longest line plus the Low cut's ring. |
| `plugins/slimphonic_compressor/` | The bundled Compressor, a CLAP effect on `dynamics_core`: a curve whose Amount pivots on the Threshold, with a Knee knob centred on it (it changes only the curvature), program-dependent release, a makeup calculated from Threshold, Amount and Knee alone, an Output knob, a fixed 10 ms lookahead, its transfer curve as a mini curve (`mini_curve.rs`); the only meter that also reports its makeup (the Limiter and Gate report the detector level too) (`ClapDynamicsMeter`); a hidden "Sidechain" param the host sets from its sidechain-source dropdown (`effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM`). |
| `plugins/slimphonic_deesser/` | Slim De-esser, a CLAP effect on `crates/deesser` (listed in `plugin_library::BUNDLED`; the Browser's Vocal group through its `de-esser` feature; its panel: `src/ui/deesser_ui.rs`): five parameters (Threshold, Range, Frequency in Hz, Band Split or Wide, Listen), `STATE_VERSION` 1. No latency, no `clap.tail`: `process` returns `CONTINUE_IF_NOT_QUIET` (the host's second of quiet outlasts the gain's release). `com.slimphonic.dynamics.meter` reports the block's deepest gain (at most 0, exactly 0 at rest) and nothing else. The first `set` after `activate` or `reset` snaps, so `activate` does not call it. |
| `plugins/slimphonic_delay/` | The bundled stereo Delay, a CLAP effect on `biquad`, `delay_line`, `mix_law` and `ducker`: Mod Depth up to +-3 ms, Drive x3, a level-neutral Schroeder all-pass Diffusion (the line is read earlier by its latency), Duck of the wet only. The free Time knob ends at 2,000 ms; a synced time goes up to 6 s (1/1 at 40 BPM), the line sized for it at `activate` (about 2.3 MB per instance at 48 kHz). |
| `plugins/slimphonic_drumkit/` | The bundled Drum Kit, a CLAP instrument: 128 pads, the first 16 with their own parameters (notes 36..=51 until a kit moves them), the rest (not shown in the panel, which has 16) playing on their layer settings alone, not automatable, each on its own key, each holding one sample or an SFZ key's layers (`src/pad.rs`: velocity and controller ranges with live CCs, round robin, random, release triggers, exclusive groups with their off modes, gain, pan, width, tune, offset, end, velocity curve, envelope, polyphony), with envelope, choke groups and Glue. A note's Tuning and Pan expressions (CLAP note expressions, sent right after the note-on) retune and place that hit on top of the pad's Tune and Pan and the layer's own pan and width (baked into the layer's sample at load, so a note's Pan combines with them). Its `.clap` also offers the same instrument as `com.slimphonic.groovebox` ("Slim Groovebox", `plugin_entry!` with two descriptors), which the host gives its step-sequencer panel (`ui/groovebox_ui.rs`). The drum-pad extension (`com.slimphonic.drumkit.pad`) loads (one file, or `load_pad_layers`), clears and renames pads, moves them to a key (`set_pad_key`; a keyless pad that takes a sample through `load_pad` or `load_pad_layers` gets 36 + its index, else the next free key above, else the nearest free one below, `key_a_keyless_pad`, never in a state load), sets the controllers' starting values and reads a pad's file back (`get_pad_path`, the Groovebox's Env dialog). The key rule runs on the main thread from those two load calls only, for any keyless pad. The Sampler's Send to Drum Kit fills pads through `load_pad_layers`, a slice's gain and pitch in the layer's `gain_db` and `tune_cents`. |
| `plugins/slimphonic_flanger/` | Slim Flanger, a CLAP effect on `crates/flanger` (listed in `plugin_library::BUNDLED`, panel `ui/flanger_ui.rs`; `com.slimphonic.sweep` serves the left delay in ms after each block for its graph): twelve parameters (Delay, Depth, Rate, Sync, Rate Division, Feedback, Low cut with its lowest position Off as the value 19 (anything under 20 Hz reads Off), Width, Mix, Env, Env release, Style (Clean, Bucket: the analog-pedal loop of `crates/flanger`, or Tape: through-zero, on the Clean loop); Env's reach lengthens the tail), Rate free or synced to a `note_values::CHORUS` division exactly as the Chorus does (locked to the song position while it plays, stopped it free-runs at the last tempo, 120 before any). Style Tape is through-zero flanging: the input is always delayed by D0 (2 ms in whole samples, 96 at 48 kHz), reported once per activation as `clap.latency` (Tape or not, never a restart), and Tape's wet reads that input line at D0 plus a linear triangle offset that crosses the dry (no feedback amount, Feedback's sign is the polarity), crossfaded 20 ms against the comb; with Tape on `com.slimphonic.sweep` serves the signed offset in ms. `TAIL` with `clap.tail` = the passes for the loop to fall from its peak gain `2 / (1 - |g|)` to -120 dBFS (10 dB headroom) times the longest delay, plus D0, the Low cut's ring and a margin (7.4 s at 95 % with the longest sweep); its sleep catch-up is `Flanger::advance`. |
| `plugins/slimphonic_gate/` | The bundled Gate/Expander, a CLAP effect on `dynamics_core` plus `HysteresisGate`: Attack opens, Hold, Release closes; a peak detector with a 10 ms fall, fixed 4 dB hysteresis and 5 ms lookahead; a Mix (dry and wet both delayed); a hidden "Sidechain" param the host sets from its sidechain-source dropdown; a dynamics meter extension reporting reduction and detector level. |
| `plugins/slimphonic_limiter/` | The bundled Limiter, a CLAP effect whose sample peak never passes its Ceiling (default -1 dB; `gain_path.rs`: infinite-ratio `GainComputer`, held minimum over N frames, upward-only release in dB, a moving average of N, applied to audio delayed N - 1 + 12; the true peak (`loudness::TruePeak`, 8x with 24 taps per phase) within 0.15 dB of the ceiling by a 128-tap reference meter on cymbal-, music- and 20 kHz-limited noise from 3 ms; raw white noise, most of whose energy sits where no detector this short reads exactly, still overshoots by about 1.3 dB, and at Lookahead 0 the gain jumps from one sample to the next so about 1 dB remains): Lookahead (N frames) is latched at `activate`, a change asks for a restart once the wish has rested `RESTART_SETTLE_MS` (250 ms of processed frames, silent blocks too; one request per settled value) while `latency.get` keeps the running latency; Gain (0..+24 dB, `input_gain.rs`: smoothed 10 ms, applied before the detector and the delay, so the limiter limits the gained signal) and Match (output lowered by the Gain the audio was pushed with, read from a history of the smoothed gain delayed by the latency, ramped 10 ms, also applied in an offline render; at Gain 0 the bits are the limiter's alone); parameters in signal order (Gain, Ceiling, Knee, Lookahead, Release, Auto Release, Stereo Link, True Peak, Match, Delta Monitor), `STATE_VERSION` 2; the gain-reduction readout is the block's deepest reduction, the limiter's only (not Gain, not Match), and the meter's input level is the block's highest detector level of either channel after Gain (what the curve's x axis means; -inf in silence); Auto Release reads the gain on a 64-frame grid; Delta Monitor (the gained, delayed dry minus the limited signal, then Match) is ignored in an offline render. |
| `plugins/slimphonic_luthier/` | Slim Luthier, the bundled physical-modelling string instrument, a thin CLAP wrapper over `physmod_core`. |
| `plugins/slimphonic_meter_bridge/` | The Slim Meter Bridge (`com.slimphonic.meter_bridge`; features audio-effect, analyzer, utility), a CLAP effect that changes nothing: the output is the main input bit for bit (copied per channel, nothing when the host runs it in place), whatever its second stereo input, "Compare with", carries (declared as the Gate declares its sidechain, so the host's sidechain picker appears). No parameters, no state, no latency (only `clap.audio-ports` is offered); every measurement is the host's, from taps (`plans/20261203.ReferenceTrack.md`). Returns `CONTINUE`. Its readings (tonal balance, stereo, loudness and dynamics) are all computed on the app's GUI side from the tap (`docs/plugin-hosting.md`). The two instrument-only sample-accuracy tests and the param tests do not apply (no events, no parameters). |
| `plugins/slimphonic_parametric_eq/` | The bundled 7-band parametric EQ, a CLAP effect on `biquad`. Parameters: six per band at position `band * 6 + slot` (id `band * 10 + slot`; Type, Freq, Gain, Q, Slope, Channel = Stereo/Mid/Side), then Output Gain, Mid Gain, Side Gain (positions 42-44, ids 1000-1002, +-16 dB); `locate(id)` is the one id-to-parameter map, globals first. State version 3. `params.rs` holds the ids, specs and value text, `bands.rs` the bands per path (`BandSet`), the Channel fade and the mid/side encode; `lib.rs` the CLAP glue and `AudioState`. A Stereo band filters left and right as ever; a Mid or Side band encodes (mid = (L + R) / 2, side = (L - R) / 2), filters that one lane and decodes, in band order (`EQ_REFERENCE_HASH` pins the all-Stereo render with both gains at 0). A Channel change fades the band to bypass over 5 ms, switches there (both filter instances rebuilt from the atomics: the idle one missed every event) and fades in over 5 ms; the fade state lives per path (`BandSet`), a slice is cut at the frame the fade reaches bypass, and an Off band has no fade to run. Mid Gain and Side Gain (smoothed 10 ms, skipped while both are exactly 0 dB) scale the lanes after the path crossfade, before Output Gain. An Off band switched on is rebuilt from its atomics and fades in from bypass; a path that has rendered nothing since it was built (a state restored after `activate`) takes every band at its stored Channel at once. A Mid or Side Gain that is back at 0 dB is snapped to 1 within 1e-4 and its stage skipped again. The mini curve shows Stereo and Mid bands and Mid Gain (what a mono listener hears). Above a quarter of the rate the whole cascade runs at 2x through a 63-tap `waveshaping::HalfbandStage` (latency 31 frames, flat to 18 kHz); `biquad::eq_design_rate` is the one function that says which rate, for the audio path and every drawn curve (the panel cannot see the hysteresis state, the mini curve reads it from the latency); a switch waits for the running 5 ms crossfade and starts on the frame it ends. The latency is sticky: once an activation has run at 2x (or `activate` chose it, with the hysteresis of the held latency) it reports 31 frames until the next `activate` and the 1x path is delayed by 31 (`LatencyDelay`, on its input, pushed while 2x runs so a fade into 1x starts on real delayed input; `reset` at 2x latches too), so automation restarts the plugin at most once; an EQ that never needs 2x reports 0. The output does not depend on where processing is cut: the 32-sample coefficient schedule is a countdown in `EqBand`, a fade piece ends where its fade does, and the path crossfade blends only the frames it still covers (`fade_tests.rs`). |
| `plugins/slimphonic_phaser/` | Slim Phaser, a CLAP effect on `crates/phaser` (listed in `plugin_library::BUNDLED`, panel `ui/phaser_ui.rs`; `com.slimphonic.sweep` serves the left channel's centre frequency in Hz after each block): twelve parameters (Centre, Depth, Rate, Sync, Rate Division, Stages as a choice of 2 to 12 whose index is `2 (i + 1)` stages, Feedback -90..+90 %, Width, Mix, Env, Env release, Style (Clean, or Vintage: the analog-pedal stages, loop and sweep of `crates/phaser`); Env's reach lowers the tail's lowest frequency), Rate free or synced exactly as the Flanger's. No latency. `TAIL` with `clap.tail` = `phaser::tail_seconds` at the sweep's lowest frequency plus a 0.1 s margin (18.6 s at 12 stages, +-90 % and a 30 Hz floor: one pass is the stages' delay at that frequency, `stages / (pi fc)`); its sleep catch-up is `Phaser::advance`. Its cell-by-cell segment loop is a copy of the Chorus's and the Flanger's, on purpose. |
| `plugins/slimphonic_piano/` | The Slim Piano (`com.slimphonic.piano`), a CLAP instrument wrapping `piano_core` (`lib.rs` the descriptor, `Shared`, the extensions and the state; `params.rs` the table; `process.rs` the audio half; `loader.rs` the sound sets; `plugin_tests.rs`, `alloc_tests.rs`, `loader_tests.rs`, `real_set_tests.rs` the end-to-end run on the committed sets, `test_set.rs` one synthetic grand, upright, electric and harpsichord set per process). Detail and what a maintainer must know: "The Slim Piano" below. |
| `plugins/slimphonic_reverb/` | The bundled algorithmic Reverb, a CLAP effect built on an 8-channel feedback delay network. |
| `plugins/slimphonic_sampler/` | The bundled Sampler (`plugins/slimphonic_sampler/CLAUDE.md`: its file map and Slicer mode), a CLAP instrument on `resampling` and `sample_asset`; sample loaded through `clap.state` (version 6, with the Slicer's slice table). Its Mode param switches between Playback (the whole sample from its markers) and Slicer (the sample cut into up to 64 slices, each on its own key, with its own end, gain, pitch and reverse, every stop a fade; the table is plugin state behind `com.slimphonic.sampler.slices`). Params include Play Start/End (markers, `MarkerSet`), Stretch, Sample Tempo, Keep Onsets and Keys Keep Tempo; Stretch renders on the derive worker with `stretch`, never in `process`, and follows the transport tempo. Keys Keep Tempo (`resampling/src/keep_tempo.rs`) repitches then stretches back per voice, delays every voice to one common latency (`clap.latency`, a restart on change; `activate` builds the stretchers). |
| `plugins/slimphonic_saturation/` | The bundled Saturation, a CLAP effect: seven character models with ADAA, fixed oversampling (2x, 4x for Export), a free-drawn Custom curve. |
| `plugins/slimphonic_soundfont/` | The Slim SoundFont Player (`com.slimphonic.soundfont`), a CLAP instrument playing the `.sfz` its state names, through `crates/sfz` and `crates/region_engine`; it needs nothing of the app. `load.rs` (path to engine and `Description`, with a cancel flag and a byte counter; 16-bit files held as i16, loop points from the file; up to four decoding threads, one player at a time), `worker.rs` (the background thread per pick, cancel, the mailbox to the audio thread and back), `process.rs` (events on their frames; a moved parameter sets the engine's controller, a MIDI controller only the engine's, until the parameter moves, Stop or CC 121; a sounding engine is faded out before the next one), `state.rs` (path through `state-paths`, fingerprint, values by id, controller names), `params.rs` (ids for ever: 0 Attack, 1 Release, 2 Tone, 3 Tune, 4 Level, 100..=227 controllers 0..=127, hidden and "CC n" until the file names one: "Vibrato (CC 21)", through `PluginParams::info` and a `RESCAN_INFO`). A state or the host's pick (`com.slimphonic.soundfont`: `load`, `status`) starts the load; the old sound plays on until the new one is complete. |
| `plugins/slimphonic_stereo_imager/` | The bundled Stereo Imager, a CLAP effect in three modes (`Mode`: Balance, Per channel, Position; only the chosen mode's controls are heard, the rest forced neutral in `Shared::settings`; Balance: Width, Pan, Swap, Mid/Side gain, bands, Stereoize; Per channel: Pan L/R, polarity; Position: Pan, Spread in degrees, Time, Shadow, two sources placed by `stereo::pair_positions`; always Output and Listen, which an offline render plays too) (`chain.rs`, blocks in `stages.rs`; every skip, fade and hold decision per frame, every stage skipped at its neutral values, no on/off switches). 21 parameters, state version 3. Order: Polarity, Swap, Stereoize, the side stage (Mid gain, Side gain, Width, three bands), Pan/Dual pan with the head (`stages::Head`: Time delays the far side up to the head's 0.66 ms, Shadow dulls it; a complementary near/far pair, so Shadow alone keeps the mono sum), Output, Listen. Crates: `stereo` (the laws, `stereo::head`, Stereoize), `crossover` (the band split), `delay_line` (the head's delay and the Stereoize smear). Latency 0. Its panel is `ui/stereo_imager_ui.rs`. Tests: the block-cut test (`a_block_cut_gives_the_same_bits`) and the per-frame decisions in `tests/advanced.rs`; the instrument-only sample-accuracy pair does not apply to an effect. |
| `plugins/slimphonic_test_probe/` | Test fixture: a CLAP plugin for the host tests, declaring the awkward parts of the spec and recording what the host does. |
| `plugins/slimphonic_transient_shaper/` | The bundled Transient Shaper, a CLAP effect wrapping `transient_core`; reports latency and a gain meter. |
| `plugins/slimphonic_triadic_synth/` | The bundled Triadic Synth, a CLAP instrument: three oscillators, cross-mod chain, unison, per-voice filter. |
| `plugins/slimphonic_winds/` | The Slim Wind Instruments (`com.slimphonic.winds`), a CLAP instrument wrapping `wind_core`: a trumpet, a tenor sax, a clarinet (slur family: the sax's key change), a flute (Plain) and a bassoon (the sax's key change; roots B-flat 1 to C5, a gap from C3 to G3 that transposes keys 51 and 52 by 3 semitones, an exception for Bram's ear) and an oboe (the sax's key change; roots B-flat 3 to F6, nine roots 3 to 5 semitones apart), a horn (the trumpet's valve transitions on the F horn's table; roots A1 to F5, eleven roots 3 to 4 semitones apart, a gap from C4 to D5 that transposes keys 61 to 73 by up to 7 semitones (the horn's exception, for Bram's ear); A1, D5 and F5 were recorded once, that one take serving as both layers through `loud_override`) and a tuba (the B-flat tuba's table; roots B-flat 1 to D4, eight roots, keys between them 2 semitones from a root; D4 one take as both; its sources stop after 1.5 to 3 s, so its loops are 0.8 s, `loop_secs`, and the builder refuses any take whose source falls 10 dB inside its loop) a trombone (slide positions; roots F2 to G4, nine roots, no key more than 2 semitones from its root) and the trumpet with a straight or a Harmon mute (Instrument values of their own with the trumpet's transitions; roots B-flat 3 to A5, their recordings' lower level kept) (`sounds/{trumpet,tenor_sax,clarinet,flute,bassoon,oboe,horn,tuba,trombone,trumpet_straight,trumpet_harmon}` beside the `.clap`, through `piano_core::shared`'s cache), only the chosen one in memory (4 to 15 MB per set, held as 16-bit, as its load reports: trumpet 11.3, tenor sax 14.5, clarinet 10.9, flute 10.1, bassoon 11.0, oboe 10.8, horn 12.2, tuba 4.0, trombone 8.3, the muted trumpets 9.8 and 9.7): `activate` loads it; an Instrument change makes the audio thread ask (`Loader::want`, `request_callback`), `on_main_thread` starts a worker that decodes the set and builds the engine, and the engine reaches `process` through a `Mailbox` (`install`), the old one sounding until then and ringing out beside the new one until silent, then handed back through a second mailbox (`release`) to be freed on the main thread; a set that fails to load is silence and reported from `on_main_thread`. `KEY_RANGES` (a test holds it to the committed sets) answers the key range before a set has loaded. `TRIM_DB` evens the instruments' loudness, part of each engine's notes. Parameters Instrument, Breath, Level, Tune, Play (Chords default: every key on its own; Mono: one note, every move a new attack; Mono glide: one note, a move slurs on the Glide, always by grains that keep each recording's colour), Glide (0 to 60 ms, default 15, not on the app's panel, only on the Generic tab), Vibrato, Vibrato rate (the app's own panel `src/ui/winds_ui.rs` draws them, Tune and Glide only on the Generic tab) and Section (1 to 3, default 1: the players on each key) (new ones append; `STATE_VERSION` 5). The channel's breath is the highest of the mod wheel (CC 1), the breath controller (CC 2) and Breath, a note's own Pressure on top inside the engine; `reset` (every Stop) puts both controllers back to 0; bend +-2 semitones, CC 120/123 end notes, CC 64 does nothing. Sleeps (`SLEEP`) once no note sounds. `com.slimphonic.key-range` (`clap_abi`) answers the chosen instrument's lowest to highest root as a 128-bit mask; the Generic tab's keyboard greys the other keys (a plugin without it plays every key; the host asks at each draw, so there is no `changed`). `lib.rs` the descriptor, `Shared`, the extensions and the state; `params.rs` the table; `process.rs` the audio half; `loader.rs` the sets and the report; `test_set.rs` one synthetic pair of sets per process. |
| `plugins/slimphonic_wummsgeber/` | The Wummsgeber, a CLAP effect: a sync-locked or audio-triggered repeating gain-ducking envelope on `wummsgeber_core`; its cycle reads the song clock through `clap_plugin_support::host_transport`, a tempo ramp followed inside the block and a loop wrapped where it ends (`transport_tests.rs`); while the song is stopped the Sync cycle rests (gain 1, the readout held at phase 1.0 as Audio mode between hits, so the panel's cycle drawing freezes, the 1 ms gain smoother carrying both edges; Audio trigger mode, keyed by the signal, works on), Bram 2026-12-13. The Recorder and the Luthier read the transport through the same helper. |
| `plugins/slimphonic_zuiver/` | Slim Zuiver pitch-correct (the descriptor name; the app shows "Zuiver pitch-correct"), a CLAP effect with a note input: it hears the voice on the mono sum and pulls it to a note of its set, in Fast (`crates/psola`) or Precise (`crates/stretch` `pitch`). Map, order of work, latencies and limits: "Slim Zuiver pitch-correct" below. |

Each committed `.clap` sits in `plugins/<crate>/<target triple>/` (`platform::Os::target_folder`); code reaches it only through `plugin_library::bundled_clap`, an audit forbids a spelled-out path. Rebuild one with `scripts/ritual.sh rebuild-clap <name>`; check one as
its own project with `scripts/ritual.sh --plugin <name>`. Every plugin
builds for `x86-64-v2` through the repo root's `.cargo/config.toml`, so
build it from inside the repo (cargo finds that file by walking up from
the current directory); `x86-64-v3` (AVX2) is not planned, since it would
exclude the Celeron/Pentium Silver machines sold until about 2020. Design history
per plugin is in `docs/design-notes.md` (F. Parametric EQ, G. Sampler,
I. Recorder (removed), K. Reverb, N. Drum Kit, O. Dynamics, Q. Wummsgeber,
R. Saturation, 20261011. Slim Transient Shaper, 20261127. Zuiver pitch-correct, 20261115. Slicer, 20261121. Slim Piano); the Triadic Synth's is in
its own `CLAUDE.md`, the Luthier's in `crates/physmod_core/CLAUDE.md`.

## Slim Zuiver pitch-correct

An audio effect with one note input (CLAP id `com.slimphonic.zuiver`, panel `ui/zuiver_ui.rs`). One
detector (`pitch_detect::PitchTracker`), one note choice (`pitch_detect::follow`, Hold's hysteresis),
two shifters behind the Mode parameter: **Fast**, our TD-PSOLA (`crates/psola`, to sing through) and
**Precise**, our phase vocoder (`crates/stretch/src/pitch.rs`, for a recorded vocal). Plan and
decisions: `docs/design-notes.md`, "Zuiver pitch-correct".

| File (`src/`) | Owns |
|---|---|
| `lib.rs` | The ten parameters (ids are saved state, never reorder; Notes is a stepped 12-bit pitch-class mask; Linger is 0 to 2000 ms, default 250, from 1990 on "Latch"; Glide (was Speed) is the time to the note, Voice (was Character) the formant shift; with MIDI On and nothing held, lingering or latched nothing is corrected (no fallback to Notes; MIDI Off is the Notes set and the default, so a fresh Zuiver opens on Fixed); state version 2, a version 1 blob (Linger in sixteenths) is refused), `Shared` (atomics the main-thread callbacks touch), the CLAP entry points: state, `clap.latency` (per Mode), `clap.note-ports`, the readouts extension, the sleep answer. |
| `engine.rs` | `Engine`: tracker, `Follow`, `Correction`, `MidiTargets`, ring and the Mode's shifter, all allocated in `new` (from `activate`); `process_staged` cuts a block into chunks. |
| `correction.rs` | Pure per-estimate glide: Glide (was Speed), Humanize, Vibrato (3 Hz centre/wobble split), Hold, Amount, the ratio clamp (Fast +-400 cents, `FAST_MAX_CENTS`), and Precise's slew limit on the applied cents (`PRECISE_MAX_CENTS_PER_S`, 1200 cents/s from Glide 10 ms up: a semitone takes 83 ms; the limit is `1200 / snap` below that, so none at Glide 0; Fast has none, bit-identical). |
| `midi_targets.rs` | The played notes as the target set: held chord, Linger in milliseconds per note, counted in frames rendered (never the tempo), Latch; clears at stop, start, seek (more than 1/16 beat off the expected advance, the only use of the transport; a loop wrap clears nothing) and MIDI Off, after the block's events; `is_idle`; the readout masks. |
| `ring.rs` | `EstimateRing`: one `(ratio, f0, voiced, detected)` per estimate in a fixed power-of-two array; `shown(frame)` is what the readout reads. |
| `readouts.rs` | The plain atomics behind `com.slimphonic.zuiver.readouts`. |

Order per chunk (at most `Engine::chunk()` frames: 1024, or the tracker's `max_call_frames` when
lower; the output never depends on the host's block size, 16 to 192 kHz): mono sum -> tracker ->
each estimate through `Follow` (the note) and `Correction` (the glide, the target set read at the
moment the estimate was made, so a played note is heard about 5 ms later in Fast, 85 ms in Precise; a low voice's correction lands later, up to about 11 ms at 100 Hz, 2.5 ms at 200 Hz and none above about 414 Hz, because the grain spacing is decided one period before the grain sounds)
-> `EstimateRing` -> shifter with a lookup `input frame -> (ratio, f0, voiced)` over the ring. The
ring's contract: stamps strictly increase, a frame between two stamps takes the NEWER estimate, a
frame no estimate covers (past the newest, before the first, older than the window) reads
`(1.0, 0.0, false)`; `count` is absolute, so a slot of an earlier lap is never read.

Latency is per Mode and `Mode` is not automatable: Fast 970 frames (20.2 ms at 48 kHz, the 100 Hz
floor's mark-search bound; a correction lands up to one output period after the audio it describes), Precise 5120 frames (106.7 ms: one 0.08 s block plus one interval). A Mode
change restarts the plugin once (`clap.latency` changed). Idle sleep: with no key held, no linger
running and no latch in a playing song (`MidiTargets::is_idle`) `process` answers
`CONTINUE_IF_NOT_QUIET`, else `CONTINUE`; a latch sleeps only while stopped (a latched chord that
slept through a playing song would read the song's advance as a seek). A sleep leaves no stale state (the plugin is fully settled after the host's quiet second); it moves the stream position, so a shifted Precise voice differs from a never-sleeping one in phase unless the sleep was a whole number of 1024-frame intervals, never in level (`pause_tests.rs`). The readout extension is
filled once per block (heard and output Hz, voiced, held, latched, 12 linger shares as 0..255) and
polled by the host into `PluginReadouts::zuiver` (`docs/plugin-hosting.md`). Heard and output Hz
(the output is heard x the ratio applied, 0 with no note to pull to) describe the audio the user hears
now, not the newest estimate: the ring is read at the stream position less the Mode's latency
(`Engine::process_staged`), because the newest estimate runs ahead of the sound by the latency less
the detector's lag (about 85 ms in Precise, 15 ms in Fast) and the panel's triangles would lead it.

Known limits, for a maintainer not to rediscover:
- Fast's floor is 100 Hz (D-F): a voice below it is unvoiced and passes untouched, never tracked at
  its octave. Fast clamps the correction to +-400 cents (D-L); Precise's floor is 70 Hz.
- No correction above about 940 Hz (A#5), fading out from 830 Hz (G#5): the tracker's edge is
  1060 Hz and a voice with vibrato there flipped voiced and unvoiced about 11 times a second (a
  crossfade and reseeded marks each time). `correction::high_fade` scales the applied cents; above
  950 Hz (`HIGH_ZONE_ENTER_HZ`) until it is under 900 Hz again (`HIGH_ZONE_LEAVE_HZ`) the engine
  writes the ring unvoiced at ratio 1 (the shifter's exact dry path) and resets `Follow` and
  `Correction`, so the way out glides from nothing. Fast's shifter is built for the tracker's edge
  (`CEILING_MARGIN`), not 1000 Hz.
- The tracker: a fundamental more than about 17 dB under the second harmonic can lock an octave up
  (a test is ignored); a voice with real alternation may lock an octave down, harmless for
  pitch-class correction.
- Precise changes vowel colour at large shifts on higher voices (+-5 st: 1.7 / 2.8 dB at 150 Hz,
  3.9 / 3.4 at 220, 4.5 / 6.9 at 330; the table is `the_envelope_holds_at_150_220_and_330_hz` in
  `crates/stretch/src/pitch/tests.rs`; reading a narrow formant off sparse harmonics, dB
  interpolation was worse). It smears quick note changes. A loud burst right after a phrase is not
  bit-transparent until a quiet gap (about +2.7 dB residual; a quiet consonant is within 0.53 dB).
- Precise dips in level while its ratio changes from block to block on a high voice (the phase
  step uses the mean of the two blocks' ratios, `ratio_prev`; the rest is the overlap of blocks of
  different ratios). Measured lowest 5 ms level against the input, a vowel gliding 600 to 950 Hz
  with 5.5 Hz +-50 cent vibrato (`precise_keeps_its_level_on_a_high_glide_with_vibrato`): 0.48
  (hard-tune: Glide 0, Hold 0) and 0.51 (defaults) before the mean, 0.55 and 0.74 after. Hard-tune
  stays low because the note choice jumps by semitones; a slew limit on the applied cents is the
  owner's decision.
- Latch holds the chord: keys let go within 50 ms (`LATCH_CHORD_MS`) of the last one latch with it. While keys are still held, classes let go within those 50 ms stay targets, as Linger keeps them. In Fast a voiced note (100 Hz and up) with no target stays voiced at ratio 1 while Voice is not 0 (an unvoiced grain stream is hoarse); the output triangle still shows only a held-to note (`ring`'s `targeted`).
- Voice (was Character) above 0 in Fast colours the sound; the envelope follows the moved one within 0.6 dB at +6 (the grain is one input period either side of its mark).
- The default Vibrato is 0 (owner, 2026-11-28), so Glide acts on the whole pitch; at Vibrato 100 only
  the slow centre (3 Hz split) is corrected and Glide below about 150 ms changes little. A sung
  +-30 cent vibrato at 6 Hz comes out at 12.7 of 60 cents peak to peak in Fast and in Precise (its
  1200 cents/s limit no longer binds there; 22.9 at the old 700) at the defaults, 0 in Precise at Glide 0.

## The Slim Piano: its sounds

- **Sounds sit beside the `.clap`, not in it.** `loader.rs` reads
  `<folder of the real piano.clap>/../sounds/<set>` for each of `SET_DIRS` (grand, upright, electric, harpsichord; the path from
  `clap_plugin_support::plugin_path()`, canonicalised, so the `~/.clap` symlink and the
  repository layout both land on `plugins/slimphonic_piano/sounds/`). All four sets are decoded in
  `init` (on four threads) into a `Weak` cache keyed by canonical folder behind a per-folder `Mutex` (`piano_core::shared`, shared with the Slim Wind Instruments): two
  instances decode once, the last one dropped frees them, a failed decode leaves a dead `Weak`
  so the next instance retries. A missing set is reported once as an ERROR through `clap.log`
  ("Sound files missing: <path>", which the Status bar shows and the panel keeps as its failure
  line, and which replaces the knobs) and only that sound plays silence, the others play on;
  the plugin's INFO "Sounds loaded", logged when all four sets are in, ends the failure line.
- **No key range**: the engine plays every key 0..=127 of every Sound (the nearest root, re-pitched,
  `piano_core::keymap::plan`), so the piano does not offer `com.slimphonic.key-range` and no key is greyed.
- **Four engines, so a Sound switch cuts nothing.** `activate` builds one `Engine` per set
  (`engines[sound_of(Sound)]`: Grand 0, Upright 1, Electric 2, Harpsichord 3); a note-on goes to the current
  Sound's engine, every other event (note-off, choke, pedals, every parameter) to all four, and
  the later ones render into a scratch and are summed in. An engine with nothing to play costs
  about 0.15 us per 256-frame block (18 us idle in a debug build), so the extra ones are free while idle. Polyphony sizes all at
  `activate`; a change asks the host for one restart. Tune reaches all. The pedal noise comes
  from the current sound's engine only (`route_pedal_noises`). The upright's manifest says
  `kind: grand`: the engine tells only the electric and the harpsichord (`SetKind::Harpsichord`: a light velocity law, no soft pedal or unison, quick dampers, full release sounds) apart, so no `Upright` kind exists.
- **Parameter ids are dense and stored by id**: 0 Tone, 1 Dynamics, 2 Resonance, 3 Mechanics,
  4 Width, 5 Level, 6 Tune, 7 Polyphony, 8 Pedal, 9 Sound, 10 Tremolo, 11 Chorus, 12 Drive,
  13 Tremolo rate. New ones append. Sound is 0 Grand, 1 Upright, 2 Electric, 3 Harpsichord (a project that
  saved Electric as 1 reads as Upright: pre-1.0, no migration). `STATE_VERSION` stays 3: the
  value 3 appends to a choice, the layout is the same; a blob of an older layout is refused. `testdata/clap_contract/piano.txt` pins the ids, names and ranges.
- **The sets are in git** (2026-11-22, with Bram's go: about 34 MB, grand 14, upright 18,
  electric 1.7; the harpsichord, 2.8, joined 2026-12-20): `plugins/slimphonic_piano/sounds/{grand,upright,electric,harpsichord}`, each with `manifest.json`,
  the audio, `README`, `LICENSE` and (grand, upright, harpsichord) `CREDITS.txt`, written by
  `tools/piano_set_builder` from `tools/piano_set_builder/texts/<set>/` (the texts are the source of
  truth), the audio marked binary in `.gitattributes`. Changing a set adds its whole size to the
  history again: do it rarely. The plugin's `real_set_tests.rs` run on them in every test run.
- **Listed**: `bundled_plugin_dirs` (`src/clap_host/scan.rs`), `tools/install_clap_plugins.sh`
  (the symlink in `~/.clap` resolves to the repository's `.clap`, so `sounds/` is found),
  `bundled_sleep_tests.rs`, and `bundled_plugin_tests.rs`'s `piano_hosting_tests` (the committed
  `piano.clap` plays all four sounds). **Open: the catalogue.** `web_catalog::manifest`'s
  `the_vendored_catalogue_files_every_bundled_instrument` still skips `slimphonic_piano` until
  `clap:com.slimphonic.piano` is filed in the catalogue repo's overlay and `catalog/linux.json`
  regenerated (the root `CLAUDE.md` has the steps). Release velocity is not passed to the
  engine: `clap_plugin_support`'s `NoteEvent::Off` carries none, so every note-off plays as
  "not sensed" (64).

## Events land on their own frame; `reset` restores the start-up state

The host schedules every event sample-accurately (root `CLAUDE.md`,
"Architecture"):

- **The plugin side must honour that frame offset too, or notes drift.**
  A plugin that applies all of a block's events at frame 0 starts and
  stops every note up to one whole buffer early (10.7 ms at 512
  frames/48 kHz, 21 ms at 1024), by a different amount per note:
  audible jitter against the other tracks, note lengths that wobble,
  and timing that changes with the Buffer setting. The Triadic Synth
  did exactly this until 2026-09-27. The fix, and the pattern every
  bundled instrument's `process` follows (Triadic Synth, Sampler,
  Drum Kit, Luthier): walk the time-ordered input events and, before
  applying each one, render the block from the last rendered frame up
  to that event's `header.time` (clamped to the block); apply it; after
  the last event, render the rest. Note-on, note-off, param changes
  and MIDI all land on their own frame that way, at no extra cost, since
  `render` works on any sub-slice of the block. An instrument walks with
  `clap_plugin_support::event_walk` (`Step::Render`, `Param`, `Note`: both event kinds merged
  lazily, a parameter before a note at one frame, nothing collected or capped; the Triadic
  Synth, the Piano, the Drum Kit and the Sampler walk with it: the Sampler too applies a
  parameter change at its frame, the output gain per rendered range; an event stamped out
  of order is applied late, so a test's event list is time-sorted as CLAP delivers it). For an
  effect's parameters the walk is `clap_plugin_support::SegmentWalker` over the sorted `ParamEvents`: each
  segment hands back the events to apply (`set_value` each, then re-derive
  everything computed from the atomics) and the frames to render after them.
  Every bundled effect uses it; the EQ hands each segment's events to its bands on the segment's
  first frame, and renders a segment longer than its scratch buffers in chunks. Setting
  every atomic before the loop, then re-deriving at event times, does not work:
  the atomics already hold the block's last values, so the change lands at
  frame 0. Proof: `clap_test_host::assert_param_step_lands_on_its_frame`
  (`a_param_step_lands_on_its_own_frame` in each effect). An effect declares
  `in_place_pair = u32::MAX`: it reads the input while it writes the output.
  Instruments' proof: the Triadic
  Synth's `a_note_starts_on_its_own_frame` and `mid_block_events_match_
  a_block_split_at_their_frames` (`plugins/slimphonic_triadic_synth/
  src/plugin_tests.rs`); a new instrument needs the same two tests.
  `reset` (which the host calls on every Stop) likewise returns an
  instrument to its start-up state, so each Play sounds identical
  (`reset_returns_to_the_start_up_state`).

## What `process` returns: letting the host sleep a plugin

The host stops calling a plugin that says it may sleep and wakes it on the
next note, param change, input or transport change (`docs/plugin-hosting.md`,
"Sleeping plugins"). `crates/clap_plugin_support`'s sleep module is the
plugin side: `is_quiet`/`QUIET_PEAK` (-120 dBFS), `TailCell` with
`PluginTail` and `Instance::tail_ext()` for `clap.tail`, `passes_to_fall`
and `tail_frames` to work a tail out, `SleepGap` for how long it slept
(from `steady_time`), `delay_line::Lfo::advance` (the Triadic's `LfoCursor::advance`) for
a free-running LFO to catch up on that time, and `Instance::
request_process` to be woken after handing `process` something through a
mailbox (the Sampler's and Drum Kit's state loads and pad loads, the
Luthier's residual table). What each returns, and why:

- **Reverb, Delay, Chorus: `TAIL`** with `clap.tail` (worked out every block into
  a `TailCell`). A delay's repeats have silent gaps, so the output going
  quiet can't decide; the tail is the predelay plus the fall to -120 dBFS
  of the tank, plus the input diffuser at its longest (Reverb), or the
  repeats' fall at the loop gain, Diffusion's worst boost included, from
  what the loop builds up to (Delay; at a loop gain of 1 or more it is
  infinite). Both catch their modulation LFOs up on the time the host let
  them sleep (`SleepGap` reads it from `steady_time`, which a muted track
  or a dry-bypassed slot doesn't advance, so there the LFO waits, as it
  always did), and their parameter glides stand on their targets after a
  sleep (a change that woke them alone may have left one halfway).
  `the_reported_tail_covers_the_ring_out`/`_covers_the_repeats` measure it.
  The Chorus's tail is its longest line (base, farthest tap, depth, shimmer: 17.25 ms) plus
  the Low cut's ring, `3.4 / corner` seconds (130 dB of a 12 dB/oct high-pass's fall), and a
  short margin; its sleep catch-up moves the chorus on by `advance` and clears the wet chain
  (`the_reported_tail_covers_the_line_and_the_low_cut`).
- **Triadic Synth, Sampler, Luthier: `SLEEP`** once no voice sounds (the
  Luthier: once its own plan-26 sleep took it): the output is exact
  silence until the next note. The Triadic's free-running LFO catches up
  on a sleep the same way (not on a mute).
- **Drum Kit: `CONTINUE_IF_NOT_QUIET`** once no pad sounds (the bus rings
  out first). **EQ, Saturation: `CONTINUE_IF_NOT_QUIET`**
  always. **Compressor, Limiter, Gate: `CONTINUE_IF_NOT_QUIET`** only once
  their gain is at rest (no reduction; the Gate fully closed), or a sleep
  mid-release would wake to a stale gain. (The Compressor's slow release
  follower would take seconds; a second of digital silence (host sleep counted) or a
  `reset` resets its gain at once; the makeup carries over it,
  so it stands where it was after a sleep too.) After a sleep the Saturation's
  Auto-Gain and the Drum Kit's Glue envelope stand where the silence
  would have taken them. The host keeps every plugin awake a second
  after any wake, which settles the short knob glides (5-15 ms).
- **Wummsgeber, Transient Shaper: `CONTINUE`** always: the
  Wummsgeber's cycle runs (and draws) on with or without input while the song plays or in Audio
  mode (stopped in Sync it rests at gain 1 and could sleep; it does not yet), and the
  Transient Shaper's level
  followers have no simple rest to wait for.
  `test_probe` is a fixture and continues.

A new plugin decides the same way: `SLEEP` only when its output is exact
silence until an event, `TAIL` when its memory has gaps, `CONTINUE_IF_NOT_
QUIET` when it decays smoothly, and `CONTINUE` for anything that must run
on unheard. `bundled_sleep_tests.rs` (the app) checks every bundled `.clap`.

## 11. Hosting third-party CLAP plugins / real-time audio engine work (the bundled-plugin side)

The host side of this section is in `src/clap_host/CLAUDE.md`.

- **A new bundled Rust plugin starts from `crates/clap_plugin_support`,
  not from a copy of another plugin's `lib.rs`.** `Instance<Shared,
  AudioState>` is the object behind `plugin_data` (atomics in `Shared`,
  DSP state in `AudioState`, reached only through `Instance::audio_of`
  from the audio-thread callbacks; main-thread-only state such as a GUI
  goes in a `MainThreadCell` inside `Shared`). `impl PluginParams for
  Shared` plus a `ParamSpec` table gives the whole `clap.params`
  (`Instance::params_ext()`) and, for a params-only state,
  `Instance::f64_state_ext::<MAGIC, VERSION>()`. The ports are two tables, not
  callbacks: `impl PluginAudioPorts for Shared` (`AudioPort::stereo(name)`, `.in_place(n)`;
  id = index, the first of a direction is main) gives `Instance::audio_ports_ext()`, and
  `impl PluginNotePorts for Shared` gives `Instance::note_ports_ext()`; only `slimphonic_test_probe`
  keeps hand-written ports (its awkward spec is the point). `process` opens with
  `inst.events.fill(proc.in_events)` (the block's parameter events, sorted) and reads each port
  through `port_channels(ports, count, index, min_channels)` (`None` for a port that is missing,
  null or too narrow; mono is L = R at `min_channels` 1), then `stereo_slices[_mut]` where it
  wants slices; the status codes (`CLAP_PROCESS_CONTINUE` ...) come from `clap_abi`, never a
  local `const`. A choice or switch is
  `ParamSpec::choice(name, labels, default_index)` / `::switch` (`choice_in`,
  `switch_in` with a module): the default `value_to_text`/`text_to_value` show and
  parse its words (any case, never its index: a bare "3" is refused), a plain stepped parameter shows an
  integer, and only a continuous parameter's unit text is the plugin's own override
  (one that reads text back in another scale, "50%" for 0.5, scales it back).
  A value from outside is stored through `PluginParams::apply_value` (flush, state
  load and the plugin's own event loop call it), which rounds and clamps a stepped
  one so `value(id)` is always a step (`assert_process_never_allocates` fails a loop that
  calls the raw `set_value`, and a `params.flush` that allocates). A `ParamSpec` is all
  `'static`, so `spec` never allocates; a name formatted per id (a pad's, a band's) is the
  plugin's `PluginParams::names` override, read by `params.get_info` only. Every plugin's tests call
  `clap_plugin_support::assert_param_text_round_trips::<Shared>()`
  (`every_parameter_text_round_trips`).
  `single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin)` writes
  the descriptor, factory and `clap_entry` (`plugin_entry!(plugins: [(INFO, create), ..])`
  for a `.clap` holding several, as the Drum Kit's does). Every callback it provides
  already runs in `ffi_guard`; the plugin's own callbacks do the same
  (`process` in `guarded_process`). Calls into the host go through its
  null-safe helpers: `Instance::request_callback(plugin)` (fine from
  `process`), `host_extension::<T>(host, CLAP_EXT_...)` (from `init` on;
  cache the pointer there). A host `changed` that is `[main-thread]` (a
  mini curve, voice info, note names) is sent from `on_main_thread`,
  after `process` set a flag and asked for the callback once (for a mini
  curve that is `MiniCurveHost`, used by the EQ's, the Wummsgeber's and
  the Compressor's `mini_curve.rs`; `curve_value` is the shared value scale). Before this crate every plugin
  carried its own copy of all of it, and one (Luthier) had no panic
  guards at all.
- **A bundled plugin hands data to `process()` through `rt_handoff::
  Mailbox`, never by mutating shared state from a main-thread
  callback.** A sample load, a pad load or a state load builds the new
  value on the main thread, offers it, and `process()` takes it at the
  start of a block and retires the old one for the main thread to free;
  a main-thread callback writing into state `process()` reads is a data
  race the host no longer serializes away.
- **The host warms every plugin up, so a plugin's `reset` must restore
  its start-up state.** After each activation or reactivation, before
  the audio thread can process the instance, the host renders one
  silent block with no events and a stopped transport on an audio-role
  thread, then calls `reset` (VST3: `setProcessing(false)`/`(true)`);
  see `ClapPluginCore::warm_up`/`Vst3Core::warm_up`. Lazy first-block
  allocations then happen off the audio thread. The block runs with the
  default params, so anything `reset` leaves alone carries into the
  first real block: Wummsgeber's `reset` didn't reset its gain smoother,
  and its first real block started ducked. A bundled plugin's `reset`
  puts back everything `activate` sets up (smoothers, envelopes,

## 15. DSP gain-staging and smoothing gotchas that read as "distortion"

Two more real, user-reported "it sounds bad" issues this session, both
in a plugin's own signal path rather than the GUI layer above.

- **An exponential one-pole smoother's per-sample step is
  *proportional to how far the target just moved*.** That's correct
  for continuous small nudges (a Free-mode ms knob being dragged), but
  a discrete, large jump (a Sync-mode division snapping between whole
  musical ratios) produces a much faster *initial* slew than intended
  — and if that smoothed value doubles as a delay line's own
  instantaneous read-playback-speed, an uncapped jump is audible as a
  sharp pitch-shift "zip," not a click. Fix: a rate-limited tick
  variant that clamps the *absolute* per-sample step
  (`current += step.clamp(-max_step, max_step)`) regardless of how far
  the target moved — a bigger jump just takes proportionally longer to
  settle, instead of slewing faster.
- **`tanh`-based soft-clip saturation needs makeup gain divided by the
  *pre-gain*, not by `tanh(pre_gain)`.** `tanh(x) ≈ x` for small `x`,
  so pre-gaining a typically-quiet signal before `tanh()` boosts it by
  nearly the *full* pre-gain factor before any real nonlinearity even
  engages — this is the actual mechanism behind a Drive knob making
  everything louder instead of warmer. Confirmed via researching
  standard saturator design (not guessed): divide the saturated output
  by `pre_gain` itself. Dividing by `tanh(pre_gain)` instead (an
  earlier, reverted attempt) is *unsafe* — `tanh(pre_gain) < pre_gain`
  always, so that divisor is smaller, and can push output back over
  unity; `1/pre_gain` is the strictly safer bound.
- **Any instantaneous, discontinuous gain jump inside a plugin's own
  process path — not just a UI-exposed knob — needs smoothing across
  the transition, or it aliases into audible high-frequency harmonics
  and ticks.** Wummsgeber's per-cycle volume envelope applying a sudden
  gain drop raw, sample-to-sample, was exactly this: correct in
  average/RMS terms, but the sharp discontinuity itself is a broadband
  click. The general fix is the same in spirit as the time-smoother
  point above — smooth the *applied* gain value itself (not just the
  knob that sets its target), so the signal the plugin actually
  multiplies by never has a same-sample step discontinuity.

## How Slim effects must sound: every nonlinearity is band-limited

Every nonlinear stage is band-limited: ADAA at minimum, in playback and export alike; oversampled where distortion is the point (Saturation: 2x playback, 4x export); more oversampling when rendering offline for Export (`clap.render`, `clap_plugin_support::render`). A raw nonlinearity needs a stated reason (Saturation's Crush). Delay's feedback clip (`FeedbackClip`) and the Transient Shaper's Clip (`transient_core`, `Adaa<SoftClipCubic>`) are the ADAA examples; first-order ADAA on a hard-driven clip lowers aliasing by roughly 7 to 16 dB, not more.

The rule for every effect (the owner, 2026-11-01): the dry path is untouched, at most delayed by a whole number of samples; phase or filter tricks go on the wet, as Saturation's Mix does.

Export's 2x path (R2b): `waveshaping::OfflineOversampler2x` (63-tap halfbands, exactly 31 samples of latency; the playback `Oversampler2x` is exactly 7 and `Oversampler4x` 11, both keeping the output sample on the input's grid), built at activation when `RenderMode::is_offline()`, nothing allocated in `process`. Drum Kit and Transient Shaper's Drive (`Warmth::set_oversampled`, residual only; the dry part and the bypass are delayed by `LatencyDelay` to match), the Shaper's Clip, and Delay's feedback clip use it; each reports its latency through `clap.latency`, except Delay, which reads its line that much early so repeats keep their times. First-order ADAA delays by half an oversampled sample, so every ADAA user takes the aligned types (`AdaaOversampler2x`, `OfflineAdaaOversampler2x`, and `Oversampler4x`'s inner stage): an even-length decimator (14 taps live, 62 offline, same 7 / 31 / 11 samples) makes up + ADAA + down a whole number of base samples, and Saturation's Mix, whose dry is only a whole-sample delay, never phases (Tube, Diode and Custom subtract only a 0.5 Hz mean of the distortion, so the wet follows the curve and a small signal is not turned). Delay's feedback clip and the Transient Shaper's Clip still use the unaligned `OfflineOversampler2x`. Triadic is unchanged: its only nonlinearities are per voice and inside the tuned comb loop, where oversampling detunes the comb. Alias gain against playback is 10 to 29 dB on 5.3, 7.7, 11.2 and 14.4 kHz tones (the 15-tap design reached 4 to 10).

## 18. Rebuilding a plugin the host may have loaded

Rebuild a committed `.clap` with `scripts/ritual.sh rebuild-clap <plugin>`, never by writing over
the old file in place (`cp new.so X.clap`):
a running Slimphonic (or any host) has `X.clap`
`dlopen`ed, i.e. memory-mapped, and truncating or rewriting that file
under it makes the next page fault on the old code a SIGBUS — it
happened for real, the app died two seconds after a worktree rebuilt
`luthier.clap` while Bram played it. Rebuild with
`scripts/ritual.sh rebuild-clap <plugin>`: it builds beside the `.clap` as `X.clap.tmp` and `mv`s it over. The
rename swaps the directory entry; the running process keeps the old
inode and picks up the new binary on its next launch. The install script
`tools/install_clap_plugins.sh` symlinks the rebuilt file in place.

## Testing

- Each plugin tests itself (`scripts/ritual.sh --plugin <name>`: test, clippy, fmt); a new instrument needs the two sample-accuracy tests named above, and `crates/clap_test_host` drives it through the C ABI.
- Every plugin with parameters makes one call, `clap_test_host::standard_plugin_tests!` (entry, id, `instrument`, then optional `shared`, `tempo`, `step`; its doc comment has the rules), inside a test module of its crate. It expands to `every_parameter_text_round_trips`, `process_neither_allocates_nor_frees`, `process_with_5000_param_events_allocates_nothing`, `process_runs_safely_while_state_is_loaded_and_read` and, for an effect, `a_param_step_lands_on_its_own_frame` (`step`: a parameter that is audible on noise; an instrument or MIDI effect has none, its output is silent without notes). A plugin whose text test has extra checks leaves `shared` out and keeps its own. Every instrument also `whole_and_split`; a plugin's own test stays only where it proves more.
- The app side checks every committed `.clap`: `clap_host/bundled_plugin_tests.rs`, `bundled_sleep_tests.rs`, `contract_tests.rs` (goldens: `docs/guards.md`). Rebuild the `.clap` before those run.
- `docs/recipes.md`.
