# Recording and external input

Loaded when a file under `src/audio_input/` is read. It also covers
`audio_input.rs`, `take_writer*`, `take_timing.rs`, `clock_drift*` and
`take_drift*` (read it before editing those), and the session side,
`app_inputs.rs` (`docs/session-model.md`). Inputs come from libpulse under
the cpal backend (`audio_backend/pulse_input.rs`; on Windows from WASAPI,
`audio_backend/wasapi_input.rs`, which converts a device at another rate
to the engine's before `produce`) and from JACK's capture
ports under the JACK backend (`audio_backend/jack/input.rs`, a device on the
output's clock). The recording plan's status: `docs/design-notes.md`, "20260927. JACK and recording
robustness".

## Map

| File | Owns |
|---|---|
| `app_inputs.rs` | Model glue for a Recording track's input and each take's life (`TakeStart`, `ActiveTake`); a saved source id another backend does not list is found by name there (`match_source_across_backends`); prose in `docs/session-model.md`. |
| `audio_input.rs` | `InputSource`, `InputChannels`, feedback-risk checks: the backend-agnostic input traits (`AudioInputBackend::default_source`: the system's default input, for the welcome screen's recording test) and device registry. |
| `audio_input/capture_core.rs` | `CaptureCore`, `History`: one track's tap on a capture device; monitor and take rings, loss counters, the level meter. |
| `audio_input/capture_core/bench.rs` | Test-only, ignored: the take catch-up's worst call, old (uncapped) vs `take_budget`. |
| `audio_input/device_capture.rs` | `CaptureDevice`, `DeviceTap`, `DeviceProducer`: one capture thread per device feeding a tap per bound track. |
| `audio_input/track_feed.rs` | `TrackFeed`, `RoutedBlock`: a Recording track's input taken from one rope into it; the audio thread fills a history, the take window is cut from it by `CaptureCore`, clock = engine output frames. |
| `audio_input/monitor_rate.rs` | `MonitorReader`: rate control of a tap's monitor ring against input/output clock drift. |
| `audio_input/monitor_rate/tests.rs` | Test-only: monitor ring rate control against scripted drift. |
| `clock_drift.rs` | `DriftFit`, `RelativeDrift`, `relative_drift`: clock drift between the output and each capture device. |
| `clock_drift/live_tests.rs` | Test-only, ignored: live measurement of capture-device drift and capture-time steadiness on this machine. |
| `clock_drift/tests.rs` | Test-only: drift fitting tests, and the `Jitter` source other tests share. |
| `take_drift.rs` | `FitMark`, `DriftReading`, `reading`: drift correction of a take's frames on the no-JACK fallback, and `TrimTrack` / `with_trim`, the phase lock's trim (Ableton Link, Follow MIDI clock) folded into the same resampling pass. |
| `take_drift/tests.rs` | Test-only: take drift correction. |
| `take_timing.rs` | `TransportStamps`, `StartAnchor`, `StopAnchor`, `resolve_start`: frame-stamped take start and stop on the device clock. |
| `take_writer.rs` | `TakeWriter`, `TakeSink`: writes a Recording track's input to a WAV in this machine's `takes/` folder (`pieces::machine_folder`), where a finished take stays, its clip naming that file, until the user's Save copies it into the song's `samples/` under its content name (the original stays for the 30-day cleanup, so Undo and an older version still find it); a take a crashed session left is recovered only from that session's marker, when its song opens, and stays there the same way (a file in `takes/` that no marker lists and no clip names is adopted by nothing: the 30-day cleanup removes it); take naming and numbering. |
| `take_writer/compare.rs` | Test-only, ignored: by-hand check that two takes recorded together are aligned. |


- `audio_input.rs` (a Sample track's external input: the
  `AudioInputBackend`/`InputCapture` traits; `DeviceRegistry`/`CaptureDevice`,
  one capture thread per device whose blocks feed a `DeviceTap` per bound
  track, so tracks on one interface are sample-aligned by construction; and
  `CaptureCore`, a tap's rings, loss counters and take window, a range of the
  device's input frames cut from a short history: take audio that overflows
  the take ring is written as silence, so a take never shortens; whole frames
  only; its monitor ring is read through `monitor_rate::MonitorReader`, a
  cubic at a rate a PI controller on the ring's level steers, so a drifting
  input monitors without the starve/discard clicks, and a locked one, inside
  the controller's deadband, bit for bit at ratio 1) — `crates/`-style
  DSP-adjacent code, but small enough to stay a plain `src/` module; the
  model/UI glue is `app_inputs.rs`/`ui/audio_input_ui.rs`, which also
  reconnects an input whose rate no longer matches the engine's)
- The capture's level meter: `CaptureCore::produce_monitor` runs one `metering::LevelMeter` over the picked channels (preallocated in `new`, behind a mutex only the producer `try_lock`s, fed after the settling time) and stores short-term LUFS and dB(A) in atomics (`InputCapture::level_lufs`/`level_dba`) for the Level chart; the peak stays `take_peak_hold`, always on. The meter is gated: `draw_level_row` calls `InputCapture::want_level_meter` every frame it draws, which stores one second of frames in `meter_wanted_frames`; the producer counts it down by each block (`run_meter`), and while it is 0 it does no metering and publishes -inf once; a new request first `reset`s the meter (allocation-free: `LevelMeter::reset`, `SubBlocks::reset`), so the 3 s window holds nothing from before (LUFS needs up to 3 s to settle after a dialog opens). Cost per block: per frame, two K-weighting biquads and a 6-pole A-weighting filter per channel, plus 30 adds and two logs; the JACK backend feeds the same `produce_monitor` from its process callback, so there it is audio-thread work.
- `track_feed.rs` (an in-engine `InputCapture`: `render_track` calls `hand_rope_to_input` once per
  block after the routed-in sum, handing the picked edge's contribution (source output times rope
  gain; silence when the source wrote nothing) to `push_routed`, which appends it to a preallocated
  `History` and runs `CaptureCore::produce_take`; no allocation, `try_lock` only. `pop_monitor_stereo`
  is empty: the audio is already in the track's sum. `routed_source`/`routed_latency` tell the GUI it
  is a feed and the delay its audio arrives with (`incoming_max_latency`); `release`, called by
  `TrackHandle::set_input` on the capture it replaces, ends a take still draining from it. Frame
  indices are the engine's output frames, so `take_timing::resolve_*_rendered` (no master
  lateness) place it. No drift, device delta or record offset.)
- Output-clock devices (`InputClock::output_clock`: the JACK inputs, and later ASIO/Core Audio): frames
  arrive inside the audio callback via `DeviceProducer::produce_on_output_clock`, so there is no drift
  fit, no `frame0_ns`, no resampling; `advance_take_timing` sets the delta to input latency + output
  latency (`AudioEngine::output_latency_frames`) + record offset, and the monitor
  (`CaptureCore::on_output_clock`) keeps only the newest block instead of steering. The take cut is
  budgeted per call (`capture_core::take_budget`).
- The JACK input backend (`audio_backend/jack/input.rs`): a source is a group of one client's
  capture ports, so one capture device per client group, however many tracks bind its channels. An
  open device is a `DeviceFeed` (our own `in_<n>` ports linked to the source's, plus the producer);
  `feed_cycle` fills every published feed in the process callback before the engine's block, with
  `try_lock` only. Feeds belong to the registry and outlive the stream: a rebuild re-registers their
  ports on the new client and the gap is silence. A device is `mark_dead`ed only when the server shuts
  down, its source port disappears (`retire_missing`) or the backend is torn down; a rebuild
  never kills it. Our own output ports carry the feedback flag, so connecting to them (a
  loopback of what the app plays) asks for the feedback confirm
  (`feedback_risk_message`); a loopback through another client is not flagged, JACK does not say
  which client is the sink's monitor.
- A saved binding found on the other backend: `app_inputs::match_source_across_backends` matches a
  JACK id's client part against a Pulse source's description, or the saved `source_name` against a
  source's own name; the binding keeps its saved id until the user rebinds.
- `take_writer.rs` (the writer thread a running take drains its capture into,
  through `wav_writer::WavFile`; a failed write ends
  the take at once with its error, and the final `fsync` runs on that thread,
  never the GUI's; a take's length once its stop is known caps the file, which
  can otherwise hold frames captured while the stop was being resolved). After the length cut
  and the drift correction, `set_parts` spans (`TakePart`) are copied out of the finished file
  into synced files of their own (`write_parts`), each with its overview, before the take is
  ready; `take_parts` returns them only when all landed, else the error is set and the one
  original file stands (it is never modified or removed by the split))
- `take_timing.rs` (where a take starts and stops: the callback's transport
  stamps, and mapping an output frame to the input frame a device captured
  while it was heard)
  A take's placement reads song time through the tempo map, never a flat tempo: the
  stamps carry each block's own beat (a later map install does not move it), a take
  starts at that beat, an audio take's length is seconds (beats at the tempo where it
  starts, `take_writer::frames_to_local_beats`, drawn by `TempoMap::drawn_len_beats`), and
  a MIDI note's length is the difference of its two captured map beats.
- `clock_drift.rs` (each stream's actual rate: a `DriftEstimator` per stream
  thread fits frames against the wall clock, robust to jitter, outliers and
  xruns, published through `FrameTiming`; the output from its heard times, a
  capture from its read times' lower envelope, since libpulse's reported
  capture latency is a sawtooth that wanders; a capture's frame 0 is that line
  less `CaptureLatency`, the reported latency net of each read's lateness
  averaged over a sliding two minutes, its first 20 s dropped, so devices'
  takes start together)
- `take_drift.rs` (clock-drift correction for takes on the fallback: one
  `DeviceTakeMap` per device with takes running moves the stop by the drift
  measured between start and stop, and the writer then resamples the file onto
  the output's clock, a Kaiser-windowed sinc, about -100 dB to 20 kHz; a
  device not clearly drifting, at least 8 frames and a significant rate the
  same way, is cut exactly as before). `TrimTrack` records the phase lock's trim steps over a
  take (`DriftCorrection::with_trim`): the same pass also stretches the file to the project
  time it covers, and a take with no trim is left bit for bit; a take recorded from an
  internal route is not corrected
- **A looped take's end** (`app_inputs.rs`, `split_at_passes`, `complete_take`): where the stop is
  applied, each stored pass stamp inside the take becomes a start frame in the FINAL file
  (`pass_file_frame` for an uncorrected or rope take, `DriftCorrection::frame_of` for a corrected
  one), and `writer.set_parts` gets one `TakePart` per pass, named beside the original with a pass
  letter ending the stem ("Vox take 261207 02b.wav", `take_writer::part_file_name`; a part name that exists means no split, the take lands
  whole). The writer writes and syncs every part before the take is ready. Only then does
  `complete_take` replace the original's marker entry by one per part (`replace_take_in_marker`,
  one write), register the parts and place them as a second undo step (the first leaves the
  whole original as one clip), the passes in order and the
  last complete pass on top (after a manual stop the cut-short last pass goes under the one
  before it). The original file is never deleted, and registered only for that first step: the 30-day cleanup takes it. A
  crash before the marker write recovers the original whole; after it, the parts in stack order.

## Input gain

The system runs an internal microphone at 100 %, which can be +60 dB over its base volume
(PipeWire's 0 dB), and a capture at that setting clips. So the first connect of a source sets
its system volume to 0 dB (Status line says so), the Recording dialog's Gain knob (-20..+30 dB)
changes it, and the value is kept per source description in `settings.json` (`input_gains`)
and re-applied at every later connect. `AudioInputBackend::gain`/`set_gain` do it (Pulse by
source name, JACK by finding the Pulse source with the client's description; both through
`audio_backend/pulse_volume.rs`); the Pulse round trip blocks, so `app_inputs.rs` runs it on a
worker (`spawn_gain_work`) and lands the result in `poll_pending_input_connects`. The live
test is `pulse_volume::tests::live_internal_mic_gain_reads_and_restores`
(`SLIMPHONIC_PULSE_LIVE=1`, ignored).

## Testing

- Each concern keeps its tests beside it (`take_drift/tests.rs`, `clock_drift/live_tests.rs`, `take_writer*`); extend the one of the file you change.
- Takes: `MidiTake::start` + `close_open_notes` (`src/midi_take.rs`). The engine side runs on `audio_backend::fake::with_capture_inputs`.
- See `docs/recipes.md` and `docs/guards.md`.
