# Recording and external input

Loaded when a file under `src/audio_input/` is read. It also covers
`audio_input.rs`, `take_writer*`, `take_timing.rs`, `clock_drift*` and
`take_drift*` (read it before editing those), and the session side,
`app_inputs.rs` (`docs/session-model.md`). The recording plan's status
(JACK next): `docs/design-notes.md`, "20260927. JACK and recording
robustness".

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
- `take_writer.rs` (the writer thread a running take drains its capture into,
  through `wav_writer::WavFile` like the Recorder plugin; a failed write ends
  the take at once with its error, and the final `fsync` runs on that thread,
  never the GUI's; a take's length once its stop is known caps the file, which
  can otherwise hold frames captured while the stop was being resolved)
- `take_timing.rs` (where a take starts and stops: the callback's transport
  stamps, and mapping an output frame to the input frame a device captured
  while it was heard)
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
  same way, is cut exactly as before)
