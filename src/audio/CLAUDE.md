# Audio engine (`audio.rs`, `audio/`, `audio_backend/`)

Loaded when a file under `src/audio/` is read; `audio.rs` (the mixer) and
`audio_backend/` are outside that directory, so read this file before
editing them too. The real-time rules every change must keep (atomics,
`Published`, the plugin's audio half, `catch_unwind`, the single-writer
playhead) are in the root `CLAUDE.md`, "Architecture"; this file is the
engine-only detail. Recording and input capture: `src/audio_input/CLAUDE.md`.

## Audio I/O

- **Audio I/O:** behind one `audio_backend::AudioBackend` trait (one
  callback per block, a `DuplexBlock` with the inputs and the output to
  fill; platform `#[cfg]`s only in its backend files and
  `rt_priority.rs`). Today's backend, `audio_backend::cpal_pulse`:
  `cpal` output, ALSA on Linux (via whatever ALSA itself routes to —
  PipeWire's ALSA compatibility layer on a modern desktop; see
  `cpal_pulse::pick_target_sample_rate`'s own doc comment for a real
  gotcha this caused: that layer's "default" device advertises a
  misleadingly wide sample-rate range that doesn't reflect what its own
  shared graph actually runs natively), plus one libpulse capture per
  input device, shared by every track bound to it. Tests run the engine
  on `audio_backend::fake` (blocks pumped by the test, no sound server;
  `FakeInputBackend` for scripted capture devices).

## The engine

**Audio engine** (`audio.rs`) — runs on the backend's callback
thread: `EngineProcess` is the `audio_backend::Process` every stream
calls once per block, `mix_callback` per sub-block of at most
`MAX_BLOCK_FRAMES`. The engine never names a platform API; a stream
reports xruns, errors and shutdown through `StreamEvents` (the
dropout counters), and stamps every block on the engine's monotonic
`FrameClock` (blocks and frames, kept across stream rebuilds; its
block count is the watchdog's heartbeat). Each block also records
when its first frame is heard (`FrameTiming`, from the callback time
and reported output latency) and, per rendered block, its output
frame and song position plus where playback last started and
stopped (`take_timing::TransportStampCell`, a seqlock of plain
atomics): what frame-exact takes are resolved from. Real-time-safety
rules that actually hold in this codebase, not just aspirations:
those in the root `CLAUDE.md`, plus these engine-only ones:

- **The loop wraps to a range, at its exact frame.** The GUI pushes
  the song end (`set_song_end_beats`) and the loop range
  (`set_loop_range`: both ends packed in one `AtomicU64`,
  `schedule::AtomicLoopRange`, so no torn pair; `(0, song_end)`
  without a range) every frame. One pure function, `schedule::
  wrap_plan`, decides each block: a pass ends at the range end while
  the audio-thread latch `RoutingScratch::wrap_to_range` is set, else
  at the song end, and every wrap lands on the range start and sets
  the latch. The latch is re-decided from the playhead (`pos < end`)
  only on a seek, a fresh Play, a range change and when recording
  stops, never per block: a block ending exactly on the range end (or
  a tempo rescale rounding onto it) would otherwise play on to the
  song end. A range that is NaN, negative, empty or shorter than the
  block in samples is ignored (`LoopSamples::resolve`). After a wrap
  the scheduler chases notes and sample clips that span the range
  start (`schedule_block`). While a take runs (`set_recording`) the
  transport never wraps; it plays on past the range and the song end.
  Plugins get the cycle this block plays (`TransportInfo::
  loop_start_beats`/`loop_end_beats`: the range, or its start to the
  song end past it), reported inactive while a take runs (CLAP
  `IS_LOOP_ACTIVE` off; VST3 `kCycleValid` without `kCycleActive`).
  MIDI clock out relocates to the range start at a wrap, and the
  metronome clicks the song's beat units on each side of a wrap.
- Owns the master mix, per-track routing graph (any track can route
  to any other, 1-to-N fan-out — resolved as a topological sort each
  block, see `plan_routing`'s own comment on why; plugin delay
  compensation delays a track feeding a Bus or Group to that sum's
  latest input, and the tracks going to Master to the latest path
  there, `compute_latency_compensation_into`), transport, and the
  oversampled hard-clip on the master bus (`oversampling.rs` — clips
  at a higher rate than the output, then filters back down, so the
  clip's own harmonics don't fold back as aliasing). The output stream
  is 32-bit float, so there is no master-bus dither.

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
not at the wrap; the count-in is one true bar) and `preview.rs` (the Browser's
sample-audition voice and its streamed preview).

- `atomic_value.rs` (`AtomicF32`, the GUI-writes/audio-reads convention in
  the root `CLAUDE.md`, "Architecture")
- `audio_backend/` (the `AudioBackend`/`AudioStream`/`Process` seam,
  `DuplexBlock`, `FrameClock`; `cpal_pulse.rs` with its libpulse input capture
  in `cpal_pulse/pulse_input.rs`, and the test-only `fake.rs`; a backend
  delivers inputs either in the block or through per-device captures,
  `InputDelivery`; `FrameTiming` places a stream's frames on the wall clock)
- `lock.rs` (`LockIgnorePoison`, and `AudioMutex`, the audio half's lock; see
  the root `CLAUDE.md`, "Architecture")
- `published.rs` (`Published<T>`, the GUI-to-audio handoff described under
  the root `CLAUDE.md`, "Architecture"; the track list and every route between tracks go out
  as one `audio::TrackGraph`, so a routing edit reaches the audio thread
  whole: routes are staged on each `TrackHandle` and published by
  `AudioEngine::commit_routes` or a track-list edit)
- `live_events.rs` (the MIDI/GUI-to-audio event ring)
- `plugin_readouts.rs` (lock-free per-plugin meter readouts)
- `metering.rs` (peak/LUFS/dB(A) measurement + VU-meter ballistics)
- `rt_priority.rs` (real-time scheduling for every thread that renders audio —
  the callback thread, the `clap.thread-pool` workers, the input capture
  thread — plus the FTZ/DAZ denormal mode they all set)
