# Audio engine (`audio.rs`, `audio/`, `audio_backend/`)

Loaded when a file under `src/audio/` is read; `audio.rs` (the mixer) and
`audio_backend/` are outside that directory, so read this file before
editing them too. The root `CLAUDE.md` lists the real-time invariants in
short; the full rules, with their reasons, are the next section, and they
hold for every change that touches code the audio thread runs, wherever it
sits (the plugin hosts, the bundled plugins, the readouts the GUI draws).
Recording and input capture: `src/audio_input/CLAUDE.md`.

## Map

| File | Owns |
|---|---|
| `atomic_value.rs` | `AtomicF32`: lock-free f32 shared between the GUI writer and the audio-thread reader. |
| `audio.rs` | The mixer: `AudioEngine`, `mix_callback`, `EngineProcess`, transport, master mix, stream handling and rebuilds. |
| `audio/bus_routing_tests.rs` | Test-only: the shared fixtures of the engine mixing tests (`MixHarness`, test instruments); hosts the submodules below. |
| `audio/bus_routing_tests/engine_backend_tests.rs` | Test-only: `AudioEngine` on the fake backend: stream open, rebuild, events, the frame clock. |
| `audio/bus_routing_tests/loop_range_tests.rs` | Test-only: where a playing block wraps at the loop range, what plays after, the range handover and the mid-block wrap offsets. |
| `audio/bus_routing_tests/clip_player_tests.rs` | Test-only: the clip player inside `render_track`, a Sample or Recording track's clips played from a published schedule. |
| `audio/bus_routing_tests/cost_log_tests.rs` | Test-only: the cause log's writes, CSV round trip and full ring, and that a run without the log times nothing. |
| `audio/bus_routing_tests/frozen_tests.rs` | Test-only: the frozen player inside `render_track`: what a frozen track plays and skips, its latency, its way back. |
| `audio/bus_routing_tests/graph_fixture.rs` | Test-only: a seeded random track graph (buses, cycles, sidechains, automation, MIDI route) for the golden digests of the mix. |
| `audio/bus_routing_tests/graph_model.rs` | Test-only: a list-scheduling model of the track graph on several threads, fed with measured per-track costs. |
| `audio/bus_routing_tests/midi_stage_tests.rs` | Test-only: a track's MIDI effects stage in the callback: transposed notes at their offsets, slot order, the pass-through slots, bypass-flagged events merged, live flags, missed locks, the log after the chain (no instrument, frozen), mute, no allocation, parallel equals serial. |
| `audio/bus_routing_tests/midi_stage_tests/group_chain_tests.rs` | Test-only: a Group's MIDI chain in the pre-pass: its output on every member at the written offsets, once per block, before the member's own chain, live keys recorded once as played, the path switch, mute, freeze, missed locks, a member back from a mute or a freeze chasing the Group's sounding notes, no allocation, parallel equals serial. |
| `audio/bus_routing_tests/live_hold_tests.rs` | Test-only: the live hold in the drain by a test rule: a held note's off and expressions shifted alike, controllers not, at-once and deviceless sources, no stale shift, a held note sounding with no new key, a same-key re-press, a missed lock, Stop, panic, reset, seek, wrap, mute, freeze, render, a swap, each route, the recorder's beat, a full line, no allocation, parallel equals serial; then by the real grid: every zone straight and swung in 4/4 and 7/8, the cycle at a loop range, the song end and with a take running, a key after a wrap, never held while stopped, counting in, rendering or off, a held key's length, no allocation with swing, parallel equals serial; and Latch with Grid assist: a latch release's offs and the new key on one frame, offs first, held early, at once late and with assist off, through a MIDI chain, the key's shift ended, an unflagged off at once. |
| `audio/bus_routing_tests/midi_capture_tests.rs` | Test-only: the audio-thread capture of live MIDI events for the recorder (lane and song beat). |
| `audio/bus_routing_tests/note_expression_tests.rs` | Test-only: placed notes' expressions and release velocity on their way to the instrument. |
| `audio/bus_routing_tests/automation_tests.rs` | Test-only: automation through the callback: clip-bound lanes, user overrides, plugin-parameter targets, knob tapers. |
| `audio/bus_routing_tests/adjust_tests.rs` | Test-only: Add and Multiply lanes through the callback: the heard value's block, lapse, latch, render stop, serial across a rebuild, parallel equals serial, no allocation. |
| `audio/bus_routing_tests/bench_tests.rs` | Test-only: the mixer benchmarks run by hand (`bench_mix_callback*`, `bench_realistic_song`, `bench_expression_block`). |
| `audio/bus_routing_tests/input_stage_tests.rs` | Test-only: the live input path: a bound track's monitor and the Input gain and pan stage. |
| `audio/bus_routing_tests/bypass_latency_tests.rs` | Test-only: switching a latent slot or its chain on and off during playback (track, Master, Group member) equals never switching, to the bit; refill, missed lock, sums, allocation. |
| `audio/bus_routing_tests/latency_tests.rs` | Test-only: plugin latency compensation and the sidechain taps behind it. |
| `audio/bus_routing_tests/link_tick_tests.rs` | Test-only: the Link tick in `EngineProcess::process` (one per callback at the heard time; none for a render or freewheeling). |
| `audio/bus_routing_tests/metering_tests.rs` | Test-only: level meters and the metronome: per-channel readings, clicks, count-in, the master chain. |
| `audio/bus_routing_tests/note_timing_tests.rs` | Test-only: when notes reach an instrument: sample offsets, retriggers, catch-up onsets, live events, the segment scan. |
| `audio/bus_routing_tests/realtime_safety_tests.rs` | Test-only: caught panics, dropout counters and no allocation on the audio thread. |
| `audio/bus_routing_tests/reference_meter_tests.rs` | Test-only: a Reference's own loudness meter: same LUFS as Master for the same file, built and freed on the GUI, no push on other tracks, a missed try_lock skips, no allocation. |
| `audio/bus_routing_tests/reference_tests.rs` | Test-only: a Reference track beside the song: the master sum skips its 0-gain cable (NaN stays out), its unity output stage, its latency delays the song. |
| `audio/bus_routing_tests/bad_audio_tests.rs` | Test-only: a NaN or infinity from a plugin is silenced, counted (`plugin_bad_audio`) and the plugin reset. |
| `audio/bus_routing_tests/reset_tests.rs` | Test-only: the reset handshake: a Stop resets every instrument, the acks the GUI waits for. |
| `audio/bus_routing_tests/routing_tests.rs` | Test-only: the track graph: buses, fan-out, mute, edge gains, clipping, a reroute published with a removal. |
| `audio/bus_routing_tests/tempo_map_tests.rs` | Test-only: the engine on a ramp map installed by the test: notes, loop wraps, installs, muted tracks, clock ticks and delayed transports at the frames `seconds_at` gives, serial and parallel. |
| `audio/bus_routing_tests/tempo_map_bench_tests.rs` | Test-only: `bench_tempo_map` (ignored): 64 tracks with dense notes, 200 clips each, latent slots and a short loop, per-block percentiles on a flat and a ramp map and the install block; run once per build and compared by alternating an old and a new binary. |
| `audio/bus_routing_tests/time_gate_tests.rs` | Test-only: the time gate: three fixture projects (MIDI with expressions, sample clips, a loop range with tempo changes) with pinned hashes of their per-block event logs and renders, serial and parallel, the gate for song-time arithmetic (re-pinned onto `time.rs` in Z1a). |
| `audio/bus_routing_tests/track_input_tests.rs` | Test-only: a Recording track's input from a rope in the callback: exact content at rope gain, other ropes not recorded, the latency the feed reports, no allocation. |
| `audio/bus_routing_tests/transport_tests.rs` | Test-only: loop length, a seek with a tempo change, MIDI clock out, the block transport. |
| `audio/bus_routing_tests/render_tests.rs` | Test-only: offline renders against the same engine on the fake backend: what is written, where it stops, the stream coming back. |
| `audio/bus_routing_tests/render_tests/overs_tests.rs` | Test-only: the master's overs in a render: counted before the hard clip, trimmed by path and chain latency, in file frames; none from stems, freeze or bake, none in playback. |
| `audio/bus_routing_tests/sync_latency_tests.rs` | Test-only: tempo-synced effects and sidechains behind a path with latency. |
| `audio/dropouts.rs` | `DropoutCounters`, `DropoutSnapshot`: every way the audio thread loses a block, counted. |
| `audio/render.rs` | Offline rendering, Export's core: the live engine pumped at full speed on an `OfflineStream` into a temporary 32-bit float WAV of the master. |
| `audio/ab_stage.rs` | `AbStage`: the A/B switch at the end of `render_master` (a Reference's block, delayed by Master's chain latency, crossfaded 5 ms with the song; live only). |
| `audio/bus_routing_tests/ab_tests.rs` | Test-only: the A/B switch: off is bit-identical, the crossfade's slope, the same click frame behind a 4,097-frame Master plugin, renders and the meter point unchanged, no allocation, parallel equals serial. |
| `audio/bus_routing_tests/pair_tap_tests.rs` | Test-only: a Meter Bridge's `StereoPair` tap on Master: both inputs sample-aligned behind 512- and 4,097-frame Master plugins, silence without a pick, nothing fed by an export, no allocation, the song's bits unchanged. |
| `audio/metronome.rs` | The master bus's metronome click generator, where its clicks fall in a block, and `render_metronome`/`render_click` (the click mixed onto the output). |
| `audio/automation.rs` | Track-bound and clip-bound automation per block: `apply_track_automation` (Absolute lanes move the knob, Add and Multiply lanes stamp the heard value), `slot_input_latency`, `send_clip_automation`. |
| `audio/block_clock.rs` | `BlockClock`, `begin_block` (pending Stop/seek, transport, loop wrap, the pass's `cycle` when it wraps), `heard_lateness` and `heard_lateness_ns` (the one master delay every external sync adds to a heard time: the anchored start, MIDI clock out, `song_beat_heard_at`), `anchor_lead_ns`/`anchor_holds`/`anchor_split_frame` (the anchored start's one heard-time arithmetic), `beats_played`, `rescale_ratio`. |
| `audio/import_resample.rs` | Import-time resampling (`resample_stereo_sinc`, `StreamingResampler`) and the `load_audio_file_resampled*` loaders. |
| `audio/import_resample/tests.rs` | Test-only: every supported audio format decodes and resamples from `test_fixtures/`. |
| `audio/latency_compensation.rs` | Plugin-delay compensation arithmetic (`compute_latency_compensation_into`), pure. |
| `audio/latency_compensation/tests.rs` | Test-only: the compensation arithmetic on small graphs. |
| `audio/routing.rs` | `plan_routing` (master ramp, edges, order, compensation, output sizing), `copy_sidechain_tap`, `copy_note_log`. |
| `audio/scratch.rs` | The per-callback scratch: `CallbackScratch`, `PhaseTimes`, `TaskScratch`, `RoutingScratch` and their reserved sizes. |
| `audio/hardware_bus.rs` | Hardware Buses in the callback: `HardwareBlock` (the backend's extra-output buffers and when the block is heard), the write of an Audio Output Bus's post-fader sum into its slots, the forward of roped notes to a MIDI Output Bus's queue, the latency measurement's ping write (`play_ping`). |
| `audio/track_mix.rs` | `render_tracks`, `GraphCtx`, `render_track` and `render_master`: one block's tracks and master stage; `grid_hold`, the block's Grid assist rule. |
| `note_log.rs` | `TapEvent`, `RecordingSink`: the per-block log of the notes a track sends, for effects that take its MIDI. |
| `note_input.rs` | `NoteInput`: a slot's cross-block delay queue that puts incoming notes on the slot's own clock, and the held notes it must end. |
| `audio/bus_routing_tests/note_log_tests.rs` | Test-only: the per-track note log: contents, gating, a missed lock, overflow, no allocation. |
| `audio/bus_routing_tests/note_alignment_tests.rs` | Test-only: a vocoder-shaped fake behind latency gets audio, sidechain and notes in the same frame; stop, mute, route, latency and bypass end held notes. |
| `audio/bus_routing_tests/own_track_notes_tests.rs` | Test-only: an effect that takes its own track ("This track") or a routed track as its note source: clip notes on their audio's frame, after the MIDI effects, live keys while stopped once, serial equals parallel, no allocation. |
| `audio/midi_stage.rs` | A track's MIDI effects stage: the block's notes collected, split on `BYPASS`, run through the MIDI chain (`EffectChain::process_notes`), merged and replayed into the instrument and the note log; `MidiStageScratch`, one per task scratch; `NoteDelayLine`, the per-track queues that hold notes going around a latent chain (bypassing notes, a Group member's own notes) back by its latency, and `LiveHold`, the third, holding live note-ons back for Play helpers with a shift per key their offs and expressions follow; `SoundingNotes`, a Group's record of its output's sounding notes, which a member back from a mute or a freeze chases. |
| `audio/clip_player.rs` | The clip player: `ClipSchedule`, `ScheduledClip`, `play_block`, the per-track `PlayerState`; a Sample or Recording track's clips played by the engine. |
| `audio/frozen.rs` | `FrozenAudio`: a rendered buffer a frozen track plays at its dry or wet tap, with `copy_block`. |
| `audio/track_render.rs` | One or more tracks' dry or wet signal rendered to song-aligned files, and `crop_track_render` (the base of Freeze and Bake). |
| `audio/wrap_split.rs` | `for_each_run`: a block split at the loop wrap into runs of consecutive song frames, shared by the frozen and clip players. |
| `audio/cost_log.rs` | The cause log (`SLIMPHONIC_COST_LOG`): the entry types, the two rings, the CSV columns with their writers and parsers, the logger thread. |
| `audio/cost_log/report.rs` | The cause log's report: reads the two CSVs and says, per overrun and xrun, whether it was heard and what caused it. Pure functions. |
| `audio/parallel.rs` | The parallel track graph: the Dag built from `plan_routing`'s order, the per-slot scratch, the worker-count decision with hysteresis, the contention cap (late wakes, CPU pressure), the task around `render_track` (runs on `ThreadPool::run_dag`; off unless the GUI sets the cap). |
| `audio/bus_routing_tests/hardware_bus_tests.rs` | Test-only: an Output Bus's sum in its extra-output slots and not in Master, roped MIDI forwarded with due times never early, an Input Bus monitoring its port, no allocation with all three. |
| `audio/bus_routing_tests/graph_parallel_tests.rs` | Test-only: graph on against off, bit for bit; panics, kept-on-one-core, restarts, fan-out plugins, serial cases, the worker-count table. |
| `audio/preview.rs` | `PreviewPlayer` (Browser sample audition) and `PreviewStream` (streamed preview ring). |
| `audio/schedule/placed_notes.rs` | `CurvedNote` (GUI side), `PlacedNotes` (published): placed notes with their mid-note Tuning/Pressure/Brightness points. |
| `audio/schedule.rs` | `PlacedMidiNote`, `SortedNotes`: placed notes as the audio thread sees them; per-block scheduling. |
| `audio/test_signal.rs` | Test signal whose every stretch names its source position, and `locate`, which finds that position in rendered audio. |
| `audio/latency_line.rs` | `LatencyLine`: a latent effect slot's input kept `latency` frames, fed every block; a dry-bypassed slot (or one in a switched-off chain) plays it back, crossfaded 3 ms in and out, and refills the plugin for `latency` frames on return, so the latency sums count every slot and a bypass never moves the audio. |
| `audio/stereo_delay.rs` | `StereoDelay`: preallocated whole-sample delay for sidechain alignment, and the store behind `LatencyLine`. |
| `audio/track_graph.rs` | `TrackGraph`, `GraphRoutes`: the track list and all connections, published to the audio thread as one value. |
| `audio/track_handle.rs` | `TrackHandle`: the per-track state both threads share; the live-event ring's entry points. |
| `audio_backend/auto.rs` | `AutoBackend`: every built candidate plus an `auto_order` and a `BackendPolicy` (`Auto` walks the order, one advance on a failed open, counted by `fallback_count`; `Only(name)` pins one and never falls back, but the driver backend pinned is `Auto`; a backend with drivers is walked only once one is picked; `set_policy`, `retry_preferred`; the Audio popup's Backend row and the saved `backend` setting drive it), and `BackendReport` (which runs and why: popup, `[smoke]`, cost log). |
| `audio_backend/auto/tests.rs` | Test-only: `AutoBackend` selection, advance and retry on two fakes, the engine falling back, and which driver is opened or refused. |
| `audio_backend/cpal.rs` | `CpalBackend`: output through cpal (ALSA); inputs through libpulse on Linux, WASAPI on Windows, `NoInputs` elsewhere; the fallback when no JACK server answers. |
| `audio_backend/pulse_volume.rs` | Linux only. A Pulse source's system volume as dB over its base volume (`source_gain`, `set_source_gain`), and the Pulse source behind a JACK client's description. Blocking, one short Pulse session per call (`pulse_input::with_pulse_context`). |
| `audio_backend/pulse_input.rs` | Linux only. The libpulse inputs of the cpal backend (JACK has its own, `jack/input.rs`). `PulseInputBackend`: one libpulse record stream and capture thread per source, shared by bound tracks. |
| `audio_backend/wasapi_input.rs` | Windows only. `WasapiInputBackend`: the cpal backend's inputs there, one cpal input stream per device, shared by bound tracks; a device at another rate than the engine is converted to it and the user told once (`InputNotice::Converted`). `CaptureFeed` is what the callback does with a block: to `f32`, the conversion (`resampling::SampleRateConverter`, reserved up front, so no allocation), latency (the converter's lookahead included), `produce`, `SilenceWatch` (two seconds of exact zeros, which is what Windows' microphone privacy switch gives). |
| `audio_backend/wasapi_input/tests.rs` | Test-only: the rate conversion, the sample formats, the feed's timestamps and the silence watch; no device is opened. |
| `audio_backend/jack.rs` | Linux only. `JackBackend`: output through a dlopened libjack (pipewire-jack): a client with two output ports (`out_1`, `out_2`) whose process callback runs the engine; `start` links the ports to the default sink or restores the last stream's routing (`last_links`, memory only); `output_links`/`relink_outputs` let the GUI notice lost links and relink. |
| `audio_backend/jack/api.rs` | The JACK ABI by hand: `JackFns` (the bound function pointers, `resolve` over a lookup), the library candidates, the process-wide load, `guard` for every trampoline. |
| `audio_backend/jack/client.rs` | `Client`: one open JACK client (name rule per `ClientKind`, exact-name retry, rate, quantum, version); closes on drop. |
| `audio_backend/jack/stream.rs` | `JackStream` and the state every callback shares (`ProcessState`: the process side apart from the atomics `Shared`); drop order deactivate, close, free; why the app raises the callback thread itself. |
| `audio_backend/jack/ports.rs` | The pure link rules: `playback_targets` (`system:playback_1/2`, else the first two physical audio inputs), `LinkSnapshot`, `links_to_restore` (a non-empty snapshot with a target still there wins over the default; an empty one restores the default), `remembered` (an empty link list never replaces the memory) and `outputs_lost` (no main port has any link). |
| `audio_backend/jack/callbacks.rs` | The eight `extern "C"` trampolines (all under `api::guard`) over safe functions: `render_cycle` (interleave, `run_block`, de-interleave, refuse past 8192 frames, panic to silence), deadline and latency conversions. |
| `audio_backend/jack/input.rs` | `JackInputBackend` (an `AudioInputBackend`): capture ports listed grouped by client (`group_sources`, `resolve_pick`), one `DeviceFeed` per open device (our `in_<n>` ports plus the producer), `feed_cycle` run by the process callback before the engine's block, `JackInputs` (the published feed list, the attached client, the hot-plug flag); feeds outlive the stream and re-register their ports on the next client. |
| `audio_backend/jack/output.rs` | `JackOutputs`: the extra mono output ports beside `out_1`/`out_2`, one `OutputSlot` per slot the engine asked for (`set_extra_outputs`), a published list; `extra_outputs` builds the block's zeroed `ExtraOutputs` in the process callback; `group_playback` lists the physical playback ports by client. Slots outlive the stream and re-register on the next client. |
| `audio_backend/jack/bench.rs` | Test-only, ignored: `bench_jack_capture_feed`, the worst call of the feed with 16 taps and a take 2 s late, old (`produce`) vs new (`feed_cycle`), at quanta 128 and 1024. |
| `audio_backend/jack/live_tests.rs` | Test-only, ignored (`SLIMPHONIC_JACK_LIVE=1`): a referee client in the test process records the stream bit for bit; an unlinked client gets cycles; auto-connect and the user-route snapshot (silent: zeros). |
| `audio_backend/jack/tests.rs` | Test-only: symbol resolution on a fake table, candidates, name rule, the retry decision; the process body's unit tests on fake ports (silence on panic or refusal, no allocation); two ignored live tests (`SLIMPHONIC_JACK_LIVE=1`). |
| `audio_backend/asio.rs` | Windows only. The low-latency driver backend, playback only: `installed_drivers` (the registry, loads nothing) and `DriverBackend`, which opens the picked one after a trial (known-good per driver, rate and size until it is lost). `follow_driver` takes the driver's own rate, and its size if that changed. |
| `audio_backend/asio/api.rs` | The driver interface by hand (layouts, vtable) and `Driver`, one created driver: rate, sizes, buffers, start, stop; stopped and released on drop. |
| `audio_backend/asio/driver_thread.rs` | `DriverThread`: the one apartment thread a driver lives on, waiting on window messages and commands; every command has a time limit, and a driver that misses it is barred for the run (`Barred`) and its thread abandoned. |
| `audio_backend/asio/callbacks.rs` | The functions a driver calls. No user pointer, so each set finds its stream through a static `Slot`; `detach` clears it and waits until no callback is inside. A hung driver keeps its slot. |
| `audio_backend/asio/stream.rs` | `DriverStream` and `StreamState` (what the callbacks play), `Trial` (the driver's real rate, measured in silence before the engine plays), `convert` to the driver's sample types; after a hang the state is leaked, never freed. |
| `audio_backend/asio/tests.rs` | Test-only: all of the above on a fake driver behind a real vtable; no driver is loaded. |
| `audio_backend/no_inputs.rs` | `NoInputs`: the input backend where there is no capture yet (lists nothing, `open` errs); selected off Linux and Windows. |
| `audio_backend/fake.rs` | Test-only: `FakeBackend`, `FakeDriver`, `FakeInputBackend`: scripted streams and captures the test pumps block by block. |
| `audio_backend/offline.rs` | A stream with no device: its own thread pumps blocks through the engine into an `OfflineSink` (what `audio::render` renders on); `HeadlessBackend`, the no-device backend of `--self-test`, built by nothing else. |
| `audio_backend/worker_context.rs` | `WorkerContext`: what a backend hands the engine so the thread pool's workers can join and leave the stream's real-time class. |
| `audio_backend/worker_context/tests.rs` | The priority-hint tests: a zero hint keeps the role constants, a set one is requested exactly. |
| `audio_backend/mod.rs` | The backend seam: `AudioBackend`, `Process`, `DuplexBlock`, `StreamEvents`; nothing else names a platform audio API. `audio_backend/worker_context.rs`: the `WorkerContext` a stream hands the pool's workers to join (and leave) on their own threads. |
| `live_events.rs` | `LiveEvent`, `LiveEventQueue`, `LiveTiming`: wait-free ring delivering live note/controller events to the audio thread; `LiveSource` tags each event with its device, channel and recording lane, and `BlockCapture`/`CapturedEvent` date it for the MIDI recorder; `GridHold`, Grid assist's rule for the live hold (`BlockCapture::hold_frames`). |
| `lock.rs` | `LockIgnorePoison`, `AudioMutex`, `StructuralGuard`: poison-tolerant locks; `try_lock_audio` versus `lock_structural`. |
| `loop_range.rs` | `LoopRange`, `SongLoop`, `TransportStart`: the song's loop range as a placed clip with no content. |
| `metering.rs` | Allocation-free peak, RMS, A-weighted and short-term-LUFS measurement, plus VU ballistics; `LevelMeter`, the loudness chart's meter (the Master's and each capture's). |
| `oversampling.rs` | `ChannelOversampler`: 2/4/8x oversampled hard clip for the master bus, stages of `waveshaping::HalfbandStage`. |
| `plugin_readouts.rs` | `PluginReadouts`, `EnvelopeReading`, `ATTENTION_*` flags: lock-free per-plugin readouts and attention bits for the GUI. |
| `published.rs` | `Published<T>`: GUI-built value handed to the audio thread through a mailbox, with publish-if-changed. |
| `rt_priority.rs` | Real-time status bookkeeping (`RtRole`, `RtStatus`), the audio-thread and PipeWire raises that record into it, and the FTZ/DAZ denormal mode for threads that render audio; the OS scheduling calls are in `src/platform/rt`. |
| `platform/mod.rs` | The one place OS calls live, and the per-platform graph constants; Linux implementations, stubs elsewhere. |
| `platform/clock.rs` | `now_ns`: the monotonic clock every live event and block is stamped with; `clock_gettime` on Linux, `Instant` elsewhere. |
| `platform/sleep.rs` | `until_monotonic_ns`, `set_timer_slack_ns`: the MIDI clock sender's absolute-deadline sleep and timer-slack request; `clock_nanosleep`/`prctl` on Linux, `thread::sleep` to the deadline elsewhere (high-resolution on Windows). |
| `platform/dylib.rs` | `Library` (the OS's own type), `open` (every symbol bound now, `RTLD_NOW\|RTLD_LOCAL` on Linux), `this` (the running executable, tests). |
| `platform/fd.rs` | `poll_ready`, `Ready`, `RawFd`, the `FD_*` bits: the plugin run loop's zero-timeout poll; `poll` on Linux, a silent stub elsewhere. |
| `platform/fs.rs` | `set_executable`, `is_executable`, `free_bytes`, `exchange` (atomic swap of two paths), `passwd_home`, `libc_version`: the web catalogue's file-system calls; `chmod`/`statvfs`/`renameat2`/`getpwuid_r` on Linux, stubs elsewhere. |
| `platform/gui_thread.rs` | `prepare` (DPI awareness, OLE), `drain_messages`: what a plugin's windows need of a host child's main thread on Windows; nothing on Linux. |
| `platform/process.rs` | `is_alive`, `exit_signal`, `own_executable`, `kill`, `die_with_parent`: process questions for the catalogue's install locks, the probe child and the sandbox's host child; `/proc` and `prctl` on Linux, process handles and a job object that ends with the app on Windows (`end_with_this_process`). |
| `platform/doorbell.rs` | `Doorbell`: an eventcount over a non-private futex, on Windows over an event (`Sleeper`, passed to `ring` and `wait`), for a word in shared memory; the wake-up of the plugin sandbox and of `gui_wake`. |
| `platform/shm.rs` | `SharedMemory`: a memfd mapped populated, touched and `mlock`ed (`create`, `from_fd`), shared with a child; on Windows a mapping of the paging file, touched but not locked. |
| `platform/channel.rs` | `Channel`: a socketpair whose far end becomes a child's fd 0, bytes and file descriptors (`SCM_RIGHTS`) over it. |
| `platform/channel/win.rs` | `Channel` on Windows: a named pipe with overlapped I/O as the child's stdin. A write is copied and returns at once; the next one waits for it, on the app's end 2 s at most; a pending write is cancelled only on drop. Handles are duplicated into the child, never inherited. |
| `platform/os.rs` | `Os` (Linux, Windows, MacOs) with `Os::CURRENT` by cfg, its `Display` and `target_folder`: the value the per-OS tables key on, and the two seam shapes. |
| `platform/cpu.rs` | The count of performance cores (not SMT siblings) worth running audio workers on; sysfs on Linux, the highest efficiency class on Windows. |
| `platform/memory.rs` | The app's resident memory for the Top menu's readout; `/proc/self/statm` on Linux. |
| `platform/open_url.rs` | Windows only: `open_web_page` hands a checked http(s) address to the default browser (`ShellExecuteW`); elsewhere egui opens links itself. |
| `platform/stdout.rs` | Moving fd 1 or 2 onto a pipe the app reads (`stream_into_pipe`, keeping the old target for a terminal copy) and the local calendar time (`local_time`), for `app_log.rs`. |
| `platform/signals.rs` | `install_crash_recorder` (SIGSEGV/BUS/ILL/FPE/ABRT write `~/.cache/slimphonic/crashes/<pid>.crash`, then chain to std's handler or the default; async-signal-safe, no allocation; read by `crash_record.rs`), `install_exit_recorder` (an `on_exit` hook recording an `exit` made while the run state is `Running`/`Closing`, then `_exit`). | `docs/session-model.md` |
| `platform/signals/win.rs` | `install_crash_recorder` on Windows: the unhandled-exception filter (and, for heap corruption alone, a vectored handler) writes the same record, from static buffers, once per process. A plugin that installs its own crash reporter replaces the filter, and that crash may go unreported. | `docs/windows-port.md` |
| `platform/trash.rs` | The freedesktop wastebasket by hand: `put` moves a file into `Trash/files` (or the volume's `.Trash-<uid>`) with its `.trashinfo`, `release` removes it when undo takes the file out again (redo goes through `put`), `is_in_wastebasket`; `TrashError` (`NoBin`: only a permanent delete is left) and `bin_name` on every system; a stub refuses on macOS. |
| `platform/trash/recycle_bin.rs` | The same three calls on Windows: `IFileOperation` with a progress sink, behind a hard link that keeps the file when the shell loses it (`put_by`, the decision over injected steps); refuses in a test build. |
| `platform/trash/recycle_bin_tests.rs` | Test-only: every answer of `put_by` keeps the file or its new place and leaves no link; `$R` and `$I` names. |
| `platform/trash/tests.rs` | Test-only: two files of one name get two names; the recorded path is percent-encoded. |
| `platform/suspend.rs` | `SuspendInhibitor` (`set(wanted, reason)`, released on drop): keeps the system from suspending while the app plays, records or exports; the bus calls run on its own worker thread, never a frame. Linux asks `org.gnome.SessionManager.Inhibit` (suspend only), logind's `sleep` lock when that fails; `SLIMPHONIC_INHIBIT=0` and test builds ask nothing. |
| `platform/suspend/tests.rs` | Test-only: the inhibitor with a recording fake lock (`FakeLock`), the fallback order, and one ignored live test on the session bus. |
| `platform/camera/mod.rs` | A webcam's latest picture (`cameras`, `Camera::open`, `latest`, `state`): one thread of its own lists, opens, reads and closes, and nothing joins it. |
| `platform/camera/decode.rs` | A camera's MJPEG, YUYV or NV12 bytes to RGBA; they are untrusted, so sizes are checked and the JPEG decoder limited and guarded. |
| `platform/camera/linux.rs` | The V4L2 backend: one entry per camera from `/dev/video*`, the format choice, the 200 ms read. |
| `platform/camera/native.rs` | The Windows and Mac backend over the `cameras` crate. |
| `platform/camera/stub.rs` | Other systems: no cameras. |
| `platform/camera/test_source.rs` | Test-only: moving colour bars, a camera that never delivers, one that fails. |
| `platform/camera/tests.rs` | Test-only: the thread's promises, the failure reasons, the conversions against known pixels, hostile data. |
| `platform/test_tmp.rs` | Test builds only: one temporary root per test run (`TMPDIR` set before `main`, removed at exit, roots of dead runs swept). |
| `platform/test_stack.rs` | Windows test builds only: 8 MiB test threads (`RUST_MIN_STACK` set before `main`), as MSVC debug frames overflow libtest's 2 MiB. |
| `platform/pressure.rs` | Linux pressure stall information: the share of the last ten seconds in which a runnable task waited for a CPU. |
| `platform/rt/mod.rs` | Real-time scheduling primitives: what the OS offers, nothing about who asks (that is `rt_priority`). |
| `platform/rt/linux.rs` | `SCHED_FIFO`, RealtimeKit over D-Bus, the `RLIMIT_RTTIME` guard and the PipeWire data-loop raise. |
| `platform/rt/windows.rs` | MMCSS "Pro Audio": a thread registers itself (the cpal callback in its first block, the workers as they join), the word that tells the helper thread what the callback got, the slot given back on demotion or thread end. |
| `platform/rt/windows/tests.rs` | Test-only: what the register call's answer means, and what another thread reads of the callback's. |
| `platform/rt/stub.rs` | Real-time scheduling where nothing is implemented: threads stay at normal priority and say why. |
| `transport_fields.rs` | `MusicalFields`: bar/beat/meter fields a plugin wants from the transport, shared by CLAP and VST3. |

## Real-time rules

Rules that actually hold in this codebase, not just aspirations. "The audio
thread" means the callback and the graph's workers alike ("The parallel track
graph" below):

- The extra-output write of an Output Bus and the note forward of a MIDI Output Bus (`audio/hardware_bus.rs`) are loops over preallocated buffers (`ExtraOutputs`, `TaskScratch::note_scratch`, the wait-free `NoteOutQueue`), reading their `Published` targets by `try_lock` and borrowing them, never cloning an `Arc`.
- The GUI is woken through `gui_wake::wake()` (an atomic swap and a doorbell ring, allowed on the
  audio thread and the workers), never polled: an idle app draws no frame. It is called where a plugin
  asks for attention, a level lights, a backend asks for a rebuild and a `OneShot` ends.
- A plugin's output is checked once where it comes back, never anywhere else: after an instrument's
  `render` (`track_mix.rs`) and after an effect slot's `process_with_sidechain`
  (`EffectChain::process_with_notes`), whatever the format and sandboxed or not
  (`plugin_readouts::AudioGuard`). A NaN, an infinity or a magnitude above +120 dBFS (1e6, a finite
  1e38 overflows in the host's own sums) begins an episode: that plugin's block is silence (not the
  dry input: a broken effect passing dry would hide the fault and jump the level), `plugin_bad_audio`
  counts it, and the plugin's own `reset` runs on the episode's FIRST bad block only. The plugin stays
  silent, whatever it returns, until it has written `CLEAN_RUN_FRAMES` (half a second) of clean
  blocks since its last bad one; that holds over a sandboxed effect's reset, which voids its frames
  in flight and plays the input for them. It then returns with a linear fade-in over one block. The
  Status bar says "<name> produced invalid audio; it was silenced." once per episode, an offline
  render says it in its own words (`RenderEnd::bad_audio_blocks`). The check reads only: sane
  audio is bit-identical. It covers plugins, not the rest of the engine: a NaN that enters from
  elsewhere reaches the meters as the meters' own robustness handles it
  (`the_master_meter_recovers_after_inf_and_nan`); audio files cannot bring one in, because
  `audio_decode` replaces every invalid sample by silence off the audio thread and the loader says
  how many (`invalid_samples_warning`). The app's own mixing, gains and clipping need no check of
  their own: sane input gives sane output.
- Song time (beats, seconds, frames) is converted only in `src/time.rs`, the one place that
  holds the rounding rule: a position in frames is the exact frame rounded half down, a
  length the difference of two rounded edges, floor only for a superset window.
  No file in `src/` does tempo arithmetic of its own (`time_audit.rs` fails the build on a `* 60.0`,
  `/ tempo` and the like; a line that is not song time carries `// not song time: <why>`).
- The tempo is not an atomic but the **tempo map** (`tempo_map.rs`), handed over like any
  other GUI-built value: the GUI compiles it (the tempo row's clips cut into segments, flat from the start tempo
  without clips or while a MIDI clock drives it: `SlimphonicApp::played_map`; a render runs on `project_map`, published before `begin_render`) and publishes it on
  change (`AudioEngine::publish_map`, `publish_if_changed`, each offer a new `map_generation`); `mix_callback` calls `tempo_map.refresh()` and then makes the one
  `tempo_map.current()` of the whole engine (`time_audit.rs` checks it) before `begin_block`,
  so a block, its workers included, converts song time through one map. Readers get it as a
  `SongClock` (the map, the sample rate and the block's segment hints) from `BlockClock`,
  never the map's own lookups; a flat map gives `time.rs`'s bits. An install remaps the
  playhead (a flat map over a flat map by the tempo ratio, any other from the beat the last
  block stored) and each track's note-off deadlines from their beats in `render_track`
  (`TrackHandle::map_generation_applied`, before the muted return); a clip schedule resolved
  by another generation is resolved again on the audio thread until the GUI republishes.
  The count-in is one bar at the published map's *start* tempo (`published_start_bpm`), whatever
  the playhead; `begin_render` reads the published copy, so an export's range, tail and stop
  frame are the map's seconds; clock out ticks are `frame_at_tick`; `crop_track_render` (Freeze,
  Bake) takes the map. Tempo bounds are one constant, `time::TEMPO_RANGE` (40..300), and
  `time_audit.rs` fails a second tempo range literal in `src/` (a search window carries
  `// not a tempo bound: <why>`); the played tempo of a map is kept within a quarter of the
  range's start and four times its end (`tempo_map::PLAYED_BPM_FLOOR`/`CEILING`).
- Every value the audio thread reads live (volume, pan, mute, ...)
  is a plain atomic owned by `TrackHandle` or `EngineShared`, but for three process-wide statics: `automation_override::EPOCH`
  and `audio.rs`'s `BLOCK_PERIOD_NS` (each one relaxed load) and the song's swing,
  which the callback reads once per block for Grid assist from `song_swing.rs`'s store
  (`song_swing::current`, two relaxed loads), because the `com.slimphonic.swing` CLAP extension
  reads the same store from a plugin's `process` and has no engine handle to find it on. A value the GUI writes and the
  audio thread reads (volume, pan, the master levels, `cpu_load`) is an `AtomicF32`
  (`atomic_value.rs`); a value the audio thread writes for itself or the GUI (the level and
  `last_*_gain` readings, latencies) is an `AtomicU32`/`AtomicBool` holding an `f32` by its
  bit pattern (`store_f32`/`load_f32` in `audio.rs`). The GUI thread writes these directly;
  there is no command queue.
- **A heard value is a stamp, never a write.** An Add or Multiply automation lane does not
  move the knob: the pass (`audio/automation.rs`) stamps `(block serial, heard)` into the
  control's `AtomicF32` (`stamp_heard`) and every reader that hands a control to a plugin or
  the mix takes `delivered_value(serial)` (heard if the stamp is this block's, else `value`),
  so a lapse (Stop, a deleted lane, a missed `try_lock`) needs no cleanup. The serial is
  `EngineShared::block_serial`: one writer (the callback), never reset, carried into every new
  stream by `EngineProcess::new`; plugins get it as `TransportInfo::block_serial`. Serial 0
  (outside the engine) hears nothing.
- A GUI-built value that *isn't* a single atomic (the track list itself,
  each track's notes, routes and bound input, the automation lists, the
  preview source) is handed over through `published::Published` (an
  `rt_handoff::Mailbox`): the GUI publishes a new copy, the audio thread
  installs it at block start and retires the old one, and the GUI frees
  that (`AudioEngine::collect_retired`, once per frame). No lock is shared,
  so neither side can make the other miss or wait, and the audio thread
  never allocates or frees for it. What's left behind a `Mutex` the audio
  thread `try_lock()`s is either audio-thread-only (commented as such at
  the field) or one of the render-critical plugin locks (the instrument
  slot, an effect chain's `slots`, an effect slot's `processor`), which
  other threads take only for rare structural edits. A `try_lock` failure
  just means that block skips whatever it was about to read, never a
  stall. Every lock site goes through `lock::LockIgnorePoison` rather than
  `.lock().unwrap()`: the callback's `catch_unwind` (below) would otherwise
  leave a poisoned mutex that reads as "busy" forever.
- Every hosted plugin is split in two. Its **audio half** sits behind a
  `lock::AudioMutex` (`TrackHandle::instrument`, `EffectSlot::processor`,
  and the chain's `EffectChain::slots`), which has only two accesses:
  `try_lock_audio` for the audio thread, and `lock_structural` for the GUI
  to add, remove or replace a plugin, held for a pointer swap only, never
  around plugin code or I/O. Its **main-thread half**
  (`clap_host::ClapMainThread`, `vst3_host::Vst3Gui`, behind `native_gui`,
  a lock the audio thread never takes) serves every main-thread call both
  specs allow alongside `process()`: parameter reads and adoption, state
  save/load, latency, GUI, timers, presets, pad and sample loads (which the
  bundled plugins hand to `process()` through a `Mailbox`). So no GUI
  action other than a structural edit can make the audio thread miss a
  render lock; `lock_discipline_tests.rs` proves it by holding every render
  lock while the GUI paths run. Live note/CC/pitch-bend events from the
  MIDI thread and the GUI go through `live_events.rs` (a wait-free
  single-consumer ring the callback drains while it holds the instrument),
  and per-frame GUI readouts (gain reduction, sampler playhead, Luthier
  readouts) come from `plugin_readouts.rs` (atomics the plugin wrapper
  publishes after each `process`).
- A sandboxed effect's audio half (`plugin_sandbox::proxy::SandboxedEffect`) sits in the
  same `AudioMutex` and touches only the shared block: its atomics, `copy_nonoverlapping`
  into and out of the rings, and the doorbell's `FUTEX_WAKE` (Windows: `SetEvent`). It never waits for the child:
  frames not back in time play the input (`docs/plugin-hosting.md`, "Sandbox"), except in a
  block with no deadline (`TransportInfo::offline`: a render, JACK freewheel), where it waits
  up to 2 s and a render fails naming the plugin (`render::note_stalled_plugin`). Its latency
  is the plugin's plus the pipeline delay, so compensation and the render's trims need nothing
  of their own.
- A placed note's expressions and release velocity are fixed-size `Copy` data on the audio
  path (`ExpressionValues` in `PlacedMidiNote` and `Onset`, `scheduled_release`'s
  `[AtomicU8; 128]` per pitch): no allocation, nothing new to free.
- **Mid-note expression points** (`schedule/placed_notes.rs`, `schedule_segment`): `PlacedNotes` holds
  the sorted notes, per note a (start, count) range of its points per curve kind, all
  points (absolute `f64` beats), and `order`, the non-first points by beat, so a block
  binary-searches the few it plays. The first point of a curve rides on the note-on as
  `ExpressionValues`. `PointStream` sends a segment's points in frame order after the
  note-ons (a point on a note-on's frame follows it) through `note_expression_at`, and
  only while a clip note holds the pitch (`own_note_holds`): the published notes never overlap
  on a key (`cut_same_key_overlaps`), so that note is the point's own; a live key that
  suppressed the catch-up, a wrap or a stop ends a note's points. A catch-up onset sends the curve's value at the segment start
  (`PlacedNotes::value_at_sample`), not its first point. No allocation, no lock; points
  are per track, so the parallel graph is unchanged.
- **Accepted residual risk, by the user's decision (2026-09-25):**
  replacing an instrument, or adding or removing an effect, *during
  playback* has a sub-microsecond window (the structural pointer swap) in
  which that one track or effect can lose one block. The dropout counters
  count it (`lost_instrument_lock`, `lost_effect_lock`). Closing it would
  mean moving plugin ownership into audio-thread-only state. That is
  deliberately not done: don't reopen it unless the counters show losses
  during plugin swaps or users hear a glitch while swapping plugins during
  playback.
- **One Ableton Link tick per callback** (`link_sync/audio.rs`, `LinkAudio::tick`, called in
  `mix_callback` after the transport stamp, before the clock-out and the tracks; workers never
  call Link; none for a render or freewheeling; Ableton Link off costs one relaxed load). It
  calls the shim's `slim_link_audio_tick`, which may read Link's lock-free state, do arithmetic
  on a stack copy, apply the GUI's request once and commit only when the request changed
  something (a futex wake at most); never allocate, lock or create a Link object. The session
  sits behind an owner claim (`compare_exchange`; a failed claim skips the tick) and reaches the
  callback through `Published`; only the GUI thread drops it (that joins Link's threads). A
  vendored-Link update redoes the audit in `third_party/ableton_link/README.md`. Detail:
  `docs/audio-engine.md`, "Ableton Link tick". The anchored start may lie up to two bars
  plus 1 s ahead for a launch (`seek_anchored_within`; every other caller keeps 2 s) and holds
  the transport also before it plays.
- **A plugin's restart takes no lock** (`plugin_restart.rs`, both formats):
  a restart request only sets `ATTENTION_RESTART`; the GUI's per-frame pass
  runs a suspend handshake and the format's cycle with no lock held, the
  effect passing dry and the instrument silent meanwhile. Detail:
  `docs/plugin-hosting.md`.
- Events are sample-accurate: every scheduled note carries its frame offset
  into the block (`Instrument::note_on_at`, CLAP `header.time`, VST3
  `sampleOffset`), and beat-to-sample arithmetic is `f64`. Fader/pan/master
  gain ramp linearly across the block (`ramp_gain`), and the audio threads
  enable FTZ/DAZ so denormals can't stall them. The plugin side must honour
  that frame offset too, or notes drift: every bundled instrument renders up
  to each event's `header.time` before applying it, and its `reset` restores
  the start-up state; the pattern and the tests a new instrument needs are
  in `plugins/CLAUDE.md`.
- Per-frame GUI-to-audio snapshots (note lists, automation) are republished
  only when they changed (`Published::publish_if_changed`).
- The callback itself is wrapped in `std::panic::catch_unwind`: a panic
  anywhere inside it produces one silent block instead of permanently
  killing the stream (a real, previously-shipped bug class: the transport's
  play/stop flag and playhead position are plain atomics with no way to
  tell whether anything is still alive to act on them, so a dead callback
  thread was otherwise invisible from the GUI). A separate heartbeat counter
  plus GUI-side watchdog (`SlimphonicApp::check_audio_watchdog`) detects a
  *stalled-but-not-panicked* callback (observed live: an ALSA underrun the
  driver didn't cleanly recover from) and rebuilds the stream. A backend's own request
  (`StreamEvents::shutdown`/`reset_requested`) skips the heartbeat timeout: the next pass
  rebuilds. Every failed rebuild doubles the wait before the next (`watchdog_wait_secs`) and
  is said once per run of failures in the Status bar. A render postpones every rebuild (the
  request stays pending until it ends); a running take is finished first, keeping what it
  recorded.
- `playhead_samples` has exactly one writer: the callback itself. A GUI-side
  `stop()`/`seek()` posts a request (`pending_seek`) instead of writing the
  atomic directly; two direct writers used to race, with visibly
  inconsistent results depending on which write landed last. The playhead
  is in samples, so a tempo change rescales it (and every frozen note-off
  deadline) at the next block, keeping the beat position (`begin_block`).
  `AudioEngine::stop_at(beats)` stops with the playhead on a start position;
  every caller names where. `seek_anchored(beats, at_ns)` also posts `pending_anchor_ns`: the
  callback that applies the seek adds the time from `at_ns` to when its block is heard (the
  block's callback time plus output latency plus the master lateness `heard_lateness_ns`,
  1..=2 s, not while rendering) to the position, so
  an external clock's Start sounds on time; the advanced position is an ordinary seek's. An anchor
  still ahead holds the transport and splits the callback at its frame (`docs/audio-engine.md`,
  "Anchored start").
- A JACK input feed (`jack/input.rs`, `feed_cycle`) runs inside the process callback before
  `process`, from the same cycle's port buffers, and takes its locks with `try_lock` only; a busy
  lock skips that device's cycle and counts (`StreamEvents::input_feed_missed`). The time it
  took reaches the block as `capture_ns`, which the cause log adds to the callback's cost.
- A take's cut on an output-clock device is budgeted per call (`capture_core::take_budget`: a
  few blocks' frames, at least 4096): a take that starts late is cut over several callbacks, so
  no single call grows with how far back it starts (`bench_capture_catch_up`: worst call 56 µs
  with 16 taps and a take 3 s late, against 1.6 ms for the one-shot cut).

## Audio I/O

- **Audio I/O:** behind one `audio_backend::AudioBackend` trait (one
  callback per block, a `DuplexBlock` with the output to
  fill; platform `#[cfg]`s only in its backend files and
  `src/platform/`). Two real backends on Linux, chosen by `AutoBackend` (below):
  `audio_backend::cpal`, `cpal` output, ALSA (via whatever ALSA itself routes to,
  PipeWire's ALSA compatibility layer on a modern desktop; see
  `cpal::pick_target_sample_rate`'s own doc comment for a real
  gotcha this caused: that layer's "default" device advertises a
  misleadingly wide sample-rate range that doesn't reflect what its own
  shared graph actually runs natively), plus one libpulse capture per
  input device, shared by every track bound to it; and `audio_backend::jack`
  ("The JACK backend" below). Tests run the engine
  on `audio_backend::fake` (blocks pumped by the test, no sound server;
  `FakeInputBackend` for scripted capture devices). A render runs on
  `audio_backend::offline::OfflineStream`, a stream with no device: its
  own normal-priority thread (FTZ/DAZ set like a callback's) pumps blocks
  at full speed and hands each to an `OfflineSink`, which stops it.

## The engine

In full: `docs/audio-engine.md`. Read it before changing how the engine renders a block.

A track's notes pass its MIDI effects chain before the instrument (`audio/midi_stage.rs`;
`docs/audio-engine.md`, "The MIDI effects stage"): the stage runs under the instrument lock,
since the live-key ring has one consumer; `StageKeys` keeps two bits per key (the chain's
output, a `BYPASS` note) and force-ends the chain's keys wherever its plugins stop being called;
`NoteDelayLine` holds notes that go around a latent chain back by its latency, and a third
line, `StageDelays::hold`, holds live note-ons back before the chain (`TrackHandle::drain_live_events_filtered`, reached through `TrackHandle::consume_live`). A Group's chain
runs once per block in the pre-pass before the graph (`track_mix::run_group_chains`, into
`group_out`), and `app_midi::note_sink` has two answers: the Group while its chain runs
(`TrackHandle::midi_effects_run`, the audio thread's own `midi_stage::runs`), else the members.

The Backend choice (Audio popup: Auto · JACK · ALSA, or WASAPI on Windows) is the `backend` key of `settings.json`
(`settings::BackendSetting`, `load_backend`/`save_backend`), read by `default_backend` at
start-up; `SLIMPHONIC_BACKEND` wins over it. A change in the popup rebuilds at once
(`AudioEngine::set_backend_policy`); a failed one keeps the old backend.
`AutoBackend` (`audio_backend/auto.rs`) holds the built candidates and walks the automatic
order, JACK then cpal (`auto_order` in `audio_backend/mod.rs`); the engine's follow-up (the
selection, a fallback, a rebuild's reasons, the rate and the timing) is in `docs/audio-engine.md`.

## The JACK backend (`audio_backend/jack.rs`, `jack/`)

Linux only; pipewire-jack's `libjack.so.0` is dlopened and every function bound by hand
(`jack/api.rs`), so the build needs nothing and a machine without the library simply has no JACK
candidate. The facts below come from the J0 measurements (`docs/design-notes.md`, "20260927. JACK
and recording robustness"); none of JACK's own claims about real time is trusted.

- **The client.** One client per stream, named by `ClientKind` (`jack/client.rs`): the app asks
  for exactly `Slimphonic` and retries once without the exact-name option when the name is
  taken; the smoke run is `Slimphonic Smoke` and the short-lived list-the-server open
  `Slimphonic Probe`, which never insist. Two output ports, `out_1` and `out_2`.
- **The process callback** runs the engine's block through `callbacks::render_cycle` (interleave,
  `run_block`, de-interleave; a cycle past 8192 frames is refused with silence). Every
  trampoline runs under `api::guard`, so a panic never unwinds into C: it becomes silence and a
  rebuild request (`StreamEvents::shutdown`, which never allocates).
- **The raise.** On pipewire-jack the process thread is `pw-data-loop` at `SCHED_OTHER`: the
  portal refuses its own request, and JACK's `is_realtime` says nothing. The first callback sends
  its thread id to `raise_audio_thread_priority_async`, which raises it through RealtimeKit,
  verifies the result against the kernel and stores the settled priority in the stream's
  `CallbackPriority`; it also puts `RLIMIT_RTTIME` back, because the library's own module sets
  soft = hard. The pool's workers read that priority (`docs/audio-engine.md`, "Worker priority").
- **The quantum** is whatever the buffer-size callback last said (`jack_get_buffer_size` reads 0
  right after activate). The Buffer dropdown is a request, not a reopen:
  `jack_set_buffer_size` forces the server's quantum for every client of the graph and reverts
  when our client closes, so the popup shows "requested 128 / running 1024" and says it sets
  PipeWire's quantum for every app.
- **Links.** `start` connects the two ports to the default sink (`system:playback_1/2`, else the
  first two physical audio inputs; `jack/ports.rs`). The last stream's routing is kept in memory
  only (`last_links`) and restored after a rebuild; a target that vanished is skipped, and a
  routing none of whose targets is left falls back to the default. An empty link list is never
  remembered: links PipeWire dropped (a suspend, an output device switch) are no routing, so a
  rebuild after them links the default again (Bram, 2026-11-14). Nothing is saved to disk: a
  patchbay owns routing.
- **Lost links.** PipeWire can drop our links while the callback keeps running into unlinked
  ports, which the watchdog cannot see. `AudioStream::output_links` reports `Lost` when no main
  output port has any link (one unlinked port is a mono or custom routing, left alone);
  `SlimphonicApp::check_output_links` asks once a second from the GUI's per-frame pass and calls
  `relink_outputs(Duration::ZERO)`, one `jack_connect` per port and no retry, so a frame never
  waits; it tries again the next second while still lost. `SLIMPHONIC_JACK_AUTO_RECONNECT=0`
  (`env_switch.rs`, read once into `PerfReadouts::jack_auto_reconnect`) leaves a loss unlinked and
  only reported. The Audio popup's "Reconnect audio" relinks with the start's 2 s retry. Extra
  outputs (an Output Bus) are not checked.
- **Events** reach the engine through `StreamEvents`: `shutdown` (server gone), `reset_requested`
  (a rate change), `latency_changed` (the timing fit must not read it as drift), `freewheel` (the
  wall clock then says nothing about frames: the fit pauses and a take is refused), `xrun`, and
  `input_feed_missed`.
- **Lost output device (cpal).** cpal's error callback runs on its ALSA worker thread (the
  callback's own, between periods). `cpal::error_needs_rebuild` sorts the error kinds:
  `DeviceNotAvailable` (the device vanished; ALSA's worker then ends, so no block comes again),
  `StreamInvalidated` and `HostUnavailable` call `reset_requested(OUTPUT_DEVICE_LOST)` besides the
  count and the log; every other kind is counted and logged only. The rebuild re-queries the
  current default device (`CpalBackend::open` never remembers one); on Windows a default that does
  not open is taken by its id. cpal reports no change of default to that stream, so
  `check_output_links` asks it once a second (`AudioStream::default_moved_away`) and requests the
  same rebuild. The Status bar says "Audio output device was lost; reconnected to <device>." or,
  when nothing opens, "Audio output device was lost; no output could be opened: <why>" once
  (`PerfReadouts::output_device_lost`); the retries follow the watchdog's back-off
  (`watchdog_wait_secs`, doubling to 30 s) without repeating it.
- **Lost low-latency driver (Windows).** After a stall or a failed reopen the watchdog keeps the
  driver selected (`AudioBackend::stay_on_driver`) and opens it again once a second, in silence,
  for 4 s (`PerfReadouts::driver_lost_at`); only a block says it is back, else it falls back. A
  driver barred by a time limit, or one that stalls or asks for restarts more than 3 times in
  10 s, falls back at once.
- **Inputs.** A Recording track's source is a group of capture ports of one client
  (`jack/input.rs`; `src/audio_input/CLAUDE.md`). Each open
  device is a `DeviceFeed` that `feed_cycle` fills before `process`, so the monitor adds no
  latency and takes on different inputs are sample-aligned by construction. The block carries
  `capture_ns` and `deadline_ns` (JACK knows when it needs the output back).
- **Extra outputs.** `AudioStream::set_extra_outputs` registers one mono port per slot
  (`jack/output.rs`, at most `MAX_EXTRA_OUTPUTS` = 32), links it to the names given and publishes
  the list; all of it off the real-time thread, a removed port unregistered only after the cycle
  that may still read the old list. Each cycle the callback zeroes every slot's buffer and hands
  it to `process` in `DuplexBlock::extra_outputs` (a fixed array, no allocation). cpal refuses
  them ("needs JACK"). An Audio Output Bus writes its slots (`audio/hardware_bus.rs`,
  `docs/audio-engine.md` "Hardware Buses").
- **Latency of a client-to-client link.** pipewire-jack's port latency already holds the quantum
  and nothing is added to it; a software loopback (our out into our in) still arrives one quantum
  late, which the reported ranges do not show.
- **Tests.** `jack/tests.rs` (fake tables and fake ports, silent), `jack/live_tests.rs` and
  `app_inputs/alignment_tests/jack_live.rs` (`SLIMPHONIC_JACK_LIVE=1`, `--ignored`, release:
  `docs/guards.md`), and the smoke run per backend (`docs/guards.md`).

## The parallel track graph (`audio/parallel.rs`, `thread_pool.rs`)

The Threads setting (CPU popup: Off · Auto, default Auto, `settings::Threads`)
lets the mixer render tracks that do not depend on each other on several
cores. Output is bit for bit the serial mix at every worker count; only the
order things run in changes (`plans/20261018.ParallelGraph.md`, built as
U−1 to U4; `docs/design-notes.md` has the record).

- **The cap**, recomputed by the GUI each frame (`push_graph_settings`,
  `parallel::graph_cap`): 0 when Off, else the least of the pool size, the
  performance cores less 2, less the live input captures and our PipeWire data
  loop, and the workers that are real-time now. At least one core stays free of
  real-time work. The same sum without the last term (`parallel::graph_need`)
  is how many workers may ask for real-time (`set_wanted_realtime`, pushed by
  `push_graph_settings`); RealtimeKit's per-user thread limit (25) is not spent
  on workers the mixer cannot use.
- **Per chunk, on the callback** (`GraphScratch::plan`, after `plan_routing`):
  a light song (k 0 and the last block's summed track costs under the target)
  skips building the Dag at all. Otherwise the Dag is built from `order` (Kahn's
  processed prefix; tracks left in a routing cycle run on the caller after the
  join, in `order`), seeded longest remaining path first from each track's
  `last_cost_ns`. `workers_wanted`: the target is `GRAPH_TARGET_SHARE` (25 %) of
  the chunk's budget, each thread charged `WAKE_P99_NS`; threads enough for the
  budget, at most as many as there are heaviest chains in the total, and one spare
  thread beyond what the last block needed. The hysteresis rises at once and
  gives one worker back per second of calmer audio. Serial blocks with the
  graph on time their tracks every 8th block (`SERIAL_MEASURE_EVERY`).
- **Serial when** (counted in `graph_serial_blocks` while the graph is on): cap
  0, k 0, more than `MAX_GRAPH_CHANNELS` (8) outputs, a render (Export, always;
  bit-identical either way, so reconsider once live playback has proven itself),
  more than `MAX_DAG_TASKS` (256) tasks, or the pool busy with a plugin's job.
- **A new real-time rule: the callback may wait for a task a worker claimed**,
  bounded by that plugin's `process`, as a hung plugin hangs the callback today.
  Everything this file says of "the audio thread" holds for the callback and
  its workers alike: no allocation, no blocking lock (each worker's allocations
  and frees are counted in tests and asserted 0). Every wait loop spins, then
  yields (caller and workers share one `SCHED_FIFO` priority, and an
  equal-priority spinner is never preempted). The join is a drop guard whose
  `Drop` sets `abort` first and cannot panic.
- **Per-track buffers live on `TrackHandle`**: `output` (post-fader,
  post-compensation), `sidechain_tap` and `note_out` are `RwLock`s taken only
  with `try_write`/`try_read`; the Dag guarantees no overlap, so a miss counts
  `graph_buffer_miss` (0 expected; a count is a scheduling bug or a GUI edit
  mid-block), never a stall. Stamped buffers are read and written only through `Stamped::read`
  (`Read::Fresh`/`Stale`/`Busy`), `write`, `try_open` and `resize`, which count a busy lock; a
  hardware-output buffer lost counts `hardware_out_lost`, its own counter. Each is a `Stamped` buffer carrying the
  `block_serial` that last wrote it, stored only after a successful write; a
  reader gets the data only for its own block's serial, so a muted or skipped
  source never hands over last block's data: a stale tap reads as zeros (still
  aligned), a stale note log as `false` (held notes end once).
- **Hardware Bus state on `TrackHandle`** (`docs/audio-engine.md`, "Hardware Buses"): two
  atomics, `drain_monitor` (the input stage drops the live input; set on a take track and on an
  Input Bus whose take track plays) and `return_latency` (frames, added to `own_latency()`), and
  three `Published` targets read by `try_lock` and borrowed, never cloned: `hardware_out` (an Audio
  Output Bus's slots), `midi_out` (a MIDI Output Bus's `NoteOutQueue` and channel) and `ping` (a
  measurement's five frames). The rules above hold unchanged for all of them.
- **Panics**: each task runs in `catch_unwind`; a panic aborts the run (unclaimed
  tasks skipped, running ones waited for) and the caller panics inside
  `render_in_blocks`' `catch_unwind`, as a serial panic would.
- **Workers** (`thread_pool.rs`): `pool_size_for(performance cores)` workers,
  spawned once, never despawned. Each joins the open stream's `WorkerContext`
  (the backend hands it out, `AudioStream::worker_context`) on its own thread,
  outside any run; only workers that are real-time in the current context are
  invited (`real_time_workers`). The invited ones are whichever are real-time,
  not the first k, so any slot can run a task and every slot's scratch is sized
  (a test whose workers are all real-time hides this). A `SIGXCPU` demotion or a failed join leaves a
  worker out until the next context. A plugin's `request_exec` arriving during a
  graph run executes inline on the calling thread. A worker beyond the wanted
  count never asks. A Stop publishes a new context generation once if some
  wanted worker was refused (`retry_refused_realtime`); if that is not enough,
  the CPU popup's "Increase DAW priority" button runs `pkexec` once
  (`app_rt_raise.rs`) to raise rtkit's thread limits, then the workers rejoin.
- **Keep on one core**: a track holding a plugin on `app_tracks::KEEP_ON_ONE_CORE`
  (empty so far) or one the user checked on its Generic tab
  (`PluginPrefs::keeps_on_one_core`) has `TrackHandle::process_on_caller` set;
  its task runs on the caller only. The GUI raises the flag before a swap
  brings such a plugin in and lowers it once it is gone.
- **Contention** (`ContentionCap`): an invited worker that arrives later than
  `WAKE_P99_NS` + a quarter block (`ThreadPool::set_late_after_ns`,
  `last_run_was_late`) counts `graph_worker_late`; three such runs in a row, or
  the GUI's once-a-second `platform::pressure::cpu_some_avg10` above
  `PSI_BACKOFF_AVG10` (20 %, provisional), give one worker back
  (`graph_backoffs`); five calm seconds take one again. None of the `graph_*`
  counters is in `dropout_total`.
- **CPU readings**: the callback's load stays the whole block's wall time; a
  track's or plugin's load is measured on whichever thread ran it, so their sum
  may exceed it.
- **Proof**: `graph_fixture`'s golden digests (the serial refactor against the
  pre-graph mix), `graph_on_matches_graph_off_bit_for_bit_over_a_hundred_and_twenty_seeds`,
  `every_worker_count_from_zero_to_three_matches_the_serial_mix`, and a `loom`
  model of the hand-out (`thread_pool/loom_model.rs`, about 11 minutes, not in
  the ritual): `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="--cfg
  slimphonic_loom" cargo test --release loom_ -- --ignored --nocapture`. Speed:
  `bench_worker_wake_latency` (the source of `WAKE_P99_NS`).

### 24. Parallel summation stays bit-identical only if the order of every float add is fixed

Floating-point addition is not associative, so "the same sources summed"
differs in the last bits with the order. The graph keeps today's order, not
an equivalent one: a Bus or Group, when its task starts, zeroes its `received`
scratch, adds each source's `output` × edge gain in `order`, counting only
sources earlier in `order` (`pos[src] < pos[dst]`, so a cycle source placed
later adds nothing, as before), then adds that scratch to its own buffer. Every
track does the fold even with no sources (`t + 0.0` turns `-0.0` into `+0.0`,
and the serial mix did it). Master sums the direct-to-master tracks in `order`
after the join, and the stems are taken there too. Two tempting shortcuts break
it: accumulating into the destination as each source finishes (arrival order)
and skipping the fold for a track without sources; both would pass a "sounds
the same" check and fail a digest. Test any change to the mix against the serial render
over many seeds and worker counts, with exact equality.

### The cause log (`audio/cost_log.rs`)

`SLIMPHONIC_COST_LOG=<file>`, read once when the engine is built, writes the
file (one row per rendered chunk: the device callback's fields repeated, then
the chunk's phase times, the graph's `k`, invited and late workers and their
arrivals) and `<file stem>.tracks.csv` (one row per track per chunk, its
`last_cost_ns`). Unset, `EngineShared::cost_log` is `None`, `PhaseTimes` stays
`None` and no extra clock is read. On, the callback only pushes fixed-size
entries into two preallocated `SpscQueue` rings (no allocation, no lock); a
normal-priority thread drains them every 50 ms. A full ring drops the entry and
counts `cost_log_dropped` (outside `dropout_total`). Slack is logged two ways
(`slack_a_ns` from the reported output latency, `slack_b_ns` from the ring fill)
and `late_ns` says how late a callback came; both `b` and `late` need the
device buffer the backend requested (`DuplexBlock::device_buffer_frames`, 0
for the fake and offline backends). While logging, every serial block times its
tracks, and nothing is logged during a render. The columns live in
`CALLBACK_CSV_COLUMNS` / `TRACK_CSV_COLUMNS` beside `callback_row` / `track_row`,
with `parse_callback_row` / `parse_track_row` for the report. `cost_log/report.rs`
turns the two files into one page (heard or not under both slack definitions, the
cause of each overrun and xrun, the track worth freezing, the S1 and S3 what-ifs):
`SLIMPHONIC_COST_LOG_READ=<file> cargo test --release cost_log_report -- --ignored --nocapture`.
The `xruns` column is the xrun counter at the callback, so a step marks where one fell.

## The clip player and the frozen player

In full: `docs/audio-engine.md`. Read the section before changing `audio/clip_player.rs` or
`audio/frozen.rs`.

## The engine's own files and neighbours

**The engine's own files** (`audio.rs` is the mixer; the rest sit in
`audio/`): `track_handle.rs` (`TrackHandle`, the per-track state both threads
share), `track_graph.rs` (the track list and every connection, published to
the audio thread as one value), `schedule.rs` (placed notes as the audio
thread sees them, and the per-block note scheduling), `dropouts.rs` (the
dropout counters), `metronome.rs` (the master bus's click and where it falls:
once per beat unit of the denominator, eighths in 6/8 and 7/8, the bar's first
accented; every click of a block, before and after a loop wrap, each side in
its own song time, so a range starting between beats clicks at its next beat,
not at the wrap; the count-in is one true bar), `preview.rs` (the Browser's
sample-audition voice and its streamed preview) and `render.rs` (render mode
and the offline render, above).

- `atomic_value.rs` (`AtomicF32`, the GUI-writes/audio-reads convention in
  "Real-time rules" above)
- `audio_backend/` (the `AudioBackend`/`AudioStream`/`Process` seam,
  `DuplexBlock`, `FrameClock`; `cpal.rs` with its input capture
  in `pulse_input.rs` (Linux) or `wasapi_input.rs` (Windows; `no_inputs.rs` elsewhere), the test-only `fake.rs` and `offline.rs`,
  the render's device-less stream (Export plays through it, not test-only); a backend
  hands out per-device captures, `AudioBackend::inputs`; `FrameTiming` places a stream's frames on the wall clock)
- `lock.rs` (`LockIgnorePoison`, and `AudioMutex`, the audio half's lock; see
  "Real-time rules" above)
- `published.rs` (`Published<T>`, the GUI-to-audio handoff described under
  "Real-time rules" above; the track list and every route between tracks go out
  as one `audio::TrackGraph`, so a routing edit reaches the audio thread
  whole: routes are staged on each `TrackHandle` and published by
  `AudioEngine::commit_routes` or a track-list edit)
- `live_events.rs` (the MIDI/GUI-to-audio event ring)
- `plugin_readouts.rs` (lock-free per-plugin meter readouts)
- `metering.rs` (peak/LUFS/dB(A) measurement + VU-meter ballistics)
- `rt_priority.rs` (real-time scheduling for every thread that renders audio —
  the callback thread, the `clap.thread-pool` workers, the input capture
  thread — plus the FTZ/DAZ denormal mode they all set; the OS calls
  themselves live in `src/platform/rt`)

## Testing

- Engine behaviour: `audio/bus_routing_tests/` (one file per concern: `render_tests`, `graph_parallel_tests`, `loop_range_tests`, `clip_player_tests`, `frozen_tests` ...; fixtures in `graph_fixture.rs`, signals in `audio/test_signal.rs`). Extend the file of the concern; a new concern gets a new file there.
- The engine runs headless on `audio_backend::fake` (`FakeDriver::pump`, `pump_blocks`, `output`).
- Audio-thread allocation: `cost_log_tests.rs` with `crates/alloc_counter`. GUI-never-blocks: `src/lock_discipline_tests.rs`.
- A track's published state: `TrackHandle::published_curved_notes`, `drain_live_events`. More: `docs/recipes.md`; guards: `docs/guards.md`.
