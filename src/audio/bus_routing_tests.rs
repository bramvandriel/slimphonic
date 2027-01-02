use super::*;

/// The flat 120 BPM map and its clock at 48 kHz: the song time of the tests that only
/// need some.
pub(super) static FLAT_120: TempoMap = TempoMap::flat(120.0);
pub(super) fn song_120() -> SongClock<'static> {
    SongClock::new(&FLAT_120, 48_000.0)
}

/// A constant signal regardless of note state.
struct ConstantInstrument;
impl Instrument for ConstantInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for frame in output.chunks_mut(out_channels) {
            if let [l, r, ..] = frame {
                *l += gain_l;
                *r += gain_r;
            }
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Records every note-on/off pitch, for scheduling tests.
struct NoteTrackingInstrument {
    on: Arc<Mutex<Vec<u8>>>,
    off: Arc<Mutex<Vec<u8>>>,
}
impl NoteTrackingInstrument {
    fn with_off_tracking(on: Arc<Mutex<Vec<u8>>>, off: Arc<Mutex<Vec<u8>>>) -> Self {
        Self { on, off }
    }
}
impl Instrument for NoteTrackingInstrument {
    fn note_on(&mut self, note: u8, _velocity: u8) {
        self.on.lock_ignore_poison().push(note);
    }
    fn note_off(&mut self, note: u8) {
        self.off.lock_ignore_poison().push(note);
    }
    fn render(
        &mut self,
        _output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// One callback's worth of shared mixer state, fabricated directly
/// rather than via a real `AudioEngine` and backend stream. Derefs to its
/// `EngineShared`, so tests read and write the transport directly.
struct MixHarness {
    shared: EngineShared,
    /// The callback's state, kept across `render_block` calls like the
    /// real callback's: routing, metronome, meters and oversamplers carry
    /// over from block to block, and building it (weighting filters,
    /// oversamplers) stays out of every block.
    scratch: Mutex<CallbackScratch>,
    /// Output channels of every `render_frames` block.
    channels: usize,
    sample_rate: u32,
}

impl std::ops::Deref for MixHarness {
    type Target = EngineShared;
    fn deref(&self) -> &EngineShared {
        &self.shared
    }
}

impl MixHarness {
    fn new(tracks: Vec<Arc<TrackHandle>>) -> Self {
        Self::with_channels(tracks, 2)
    }

    /// A harness whose `render_frames` blocks have `channels` output channels.
    fn with_channels(tracks: Vec<Arc<TrackHandle>>, channels: usize) -> Self {
        Self::with_format(tracks, channels, 48_000)
    }

    /// A stereo harness running at `sample_rate`.
    fn with_rate(tracks: Vec<Arc<TrackHandle>>, sample_rate: u32) -> Self {
        Self::with_format(tracks, 2, sample_rate)
    }

    fn with_format(tracks: Vec<Arc<TrackHandle>>, channels: usize, sample_rate: u32) -> Self {
        // 1x: a plain clip, so tests can assert exact sample values.
        let shared = EngineShared::new(1);
        shared.publish_tracks(tracks);
        Self {
            shared,
            scratch: Mutex::new(CallbackScratch::new(channels, sample_rate)),
            channels,
            sample_rate,
        }
    }

    /// The `block_serial` of the block `render_*` last ran.
    fn last_serial(&self) -> u64 {
        self.scratch.lock_ignore_poison().routing.block_serial - 1
    }

    /// Renders one 256-frame stereo block and returns it.
    fn render_block(&self) -> Vec<f32> {
        self.render_frames(256)
    }

    /// Renders one `frames`-frame block (stereo unless built
    /// `with_channels`) and returns it.
    fn render_frames(&self, frames: usize) -> Vec<f32> {
        let mut output = vec![0.0f32; frames * self.channels];
        let mut scratch = self.scratch.lock_ignore_poison();
        crate::lock::as_audio_thread(|| {
            mix_callback(
                &mut output,
                self.channels,
                self.sample_rate,
                &self.shared,
                &mut scratch,
                &mut HardwareBlock::none(),
            )
        });
        output
    }

    /// One `mix_callback` call with `hardware`'s extra outputs, into `output`.
    fn mix_with_hardware(
        &self,
        output: &mut [f32],
        scratch: &mut BlockScratch,
        hardware: &mut HardwareBlock<'_>,
    ) {
        crate::lock::as_audio_thread(|| {
            mix_callback(
                output,
                2,
                self.sample_rate,
                &self.shared,
                &mut scratch.callback,
                hardware,
            )
        });
    }

    /// Renders one block into `scratch.output`, reusing every buffer
    /// in `scratch`, as the real callback does across blocks: once
    /// they have grown, this allocates nothing.
    fn render_into(&self, scratch: &mut BlockScratch) {
        scratch.output.fill(0.0);
        let mut output = std::mem::take(&mut scratch.output);
        self.mix_block(&mut output, scratch);
        scratch.output = output;
    }

    /// One `mix_callback` call into `output`, with `scratch`'s buffers
    /// (its own `output` unused).
    fn mix_block(&self, output: &mut [f32], scratch: &mut BlockScratch) {
        crate::lock::as_audio_thread(|| self.mix_into(output, scratch));
    }

    fn mix_into(&self, output: &mut [f32], scratch: &mut BlockScratch) {
        mix_callback(
            output,
            2,
            48000,
            &self.shared,
            &mut scratch.callback,
            &mut HardwareBlock::none(),
        );
    }

    /// What `AudioEngine::collect_retired` does, for the harness.
    fn collect_retired(&self) {
        self.tracks.collect_retired();
        self.tracks
            .with_published(|graph| graph.tracks.iter().for_each(|t| t.collect_retired()));
        self.automation_tracks.collect_retired();
        self.midi_automation.collect_retired();
        self.preview.collect_retired();
    }
}

/// The real callback's persistent state (`CallbackScratch`, built
/// the same way `build_stream` builds it) plus an output buffer, for
/// `MixHarness::render_into`.
struct BlockScratch {
    output: Vec<f32>,
    callback: CallbackScratch,
}

impl BlockScratch {
    fn new(frames: usize) -> Self {
        Self {
            output: vec![0.0f32; frames * 2],
            callback: CallbackScratch::new(2, 48_000),
        }
    }
}

/// Records every note event with the intra-block offset it was
/// delivered at, `(pitch, is_on, offset)`, in delivery order.
struct OffsetTrackingInstrument {
    events: Arc<Mutex<Vec<(u8, bool, u32)>>>,
}
impl Instrument for OffsetTrackingInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(
        &mut self,
        note: u8,
        _velocity: u8,
        _channel: u8,
        offset_frames: u32,
        _live: bool,
    ) {
        self.events
            .lock_ignore_poison()
            .push((note, true, offset_frames));
    }
    fn note_off_at(
        &mut self,
        note: u8,
        _velocity: u8,
        _channel: u8,
        offset_frames: u32,
        _live: bool,
    ) {
        self.events
            .lock_ignore_poison()
            .push((note, false, offset_frames));
    }
    fn render(
        &mut self,
        _output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// What `SpyInstrument` saw, in call order.
#[derive(Clone, Debug, PartialEq)]
enum Spied {
    On(u8),
    Off(u8),
    Reset,
    Render(std::thread::ThreadId),
    Cc(u8, u8),
    Bend(u16),
}

/// Records every call; `note_on`/`note_off` also cover the `_at`
/// variants through `Instrument`'s defaults.
struct SpyInstrument {
    calls: Arc<Mutex<Vec<Spied>>>,
}
impl Instrument for SpyInstrument {
    fn note_on(&mut self, note: u8, _velocity: u8) {
        self.calls.lock_ignore_poison().push(Spied::On(note));
    }
    fn note_off(&mut self, note: u8) {
        self.calls.lock_ignore_poison().push(Spied::Off(note));
    }
    fn render(
        &mut self,
        _output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        self.calls
            .lock_ignore_poison()
            .push(Spied::Render(std::thread::current().id()));
    }
    fn reset(&mut self) {
        self.calls.lock_ignore_poison().push(Spied::Reset);
    }
    fn control_change(&mut self, cc: u8, value: u8) {
        self.calls.lock_ignore_poison().push(Spied::Cc(cc, value));
    }
    fn pitch_bend(&mut self, value_14bit: u16) {
        self.calls
            .lock_ignore_poison()
            .push(Spied::Bend(value_14bit));
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn spy_track(id: u64) -> (Arc<TrackHandle>, Arc<Mutex<Vec<Spied>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(SpyInstrument {
        calls: calls.clone(),
    })));
    (track, calls)
}

/// `calls` without the renders, for asserting on note traffic.
fn notes_and_resets(calls: &Mutex<Vec<Spied>>) -> Vec<Spied> {
    calls
        .lock_ignore_poison()
        .iter()
        .filter(|c| !matches!(c, Spied::Render(_)))
        .cloned()
        .collect()
}

/// A placed controller curve on track 1 from `(beat, percent)` points.
fn midi_lane(
    target: crate::midi_clip::MidiAutomationTarget,
    points: &[(f32, f32)],
) -> crate::automation::PlacedMidiAutomation {
    let last = points.last().expect("points").0;
    crate::automation::PlacedMidiAutomation {
        track_id: 1,
        target,
        track: crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: None,
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: last,
                points: points
                    .iter()
                    .enumerate()
                    .map(
                        |(i, &(time_beats, value))| crate::automation::AutomationPoint {
                            id: i as u64 + 1,
                            time_beats,
                            value,
                            tension: 0.0,
                        },
                    )
                    .collect::<Vec<_>>()
                    .into(),
            }],
        },
    }
}

/// Just the controller traffic `SpyInstrument` saw.
fn controllers(calls: &Mutex<Vec<Spied>>) -> Vec<Spied> {
    calls
        .lock_ignore_poison()
        .iter()
        .filter(|c| matches!(c, Spied::Cc(..) | Spied::Bend(_)))
        .cloned()
        .collect()
}

/// `OffsetTrackingInstrument`'s shared event log.
type NoteEvents = Arc<Mutex<Vec<(u8, bool, u32)>>>;

/// A 2-beat loop at 120 BPM / 48 kHz is 48 000 samples. Note A (60)
/// starts the loop; note B (64) starts at beat 1.5 and runs past the
/// loop end. The harness starts at `playhead` with a 4-beat loop, so a
/// first 512-frame block (events discarded) catches B up and it is
/// sounding; then the loop is set to 2 beats.
fn loop_wrap_setup(playhead: u64) -> (MixHarness, NoteEvents) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 1.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        },
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(4.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness.playhead_samples.store(playhead, Ordering::Relaxed);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, true, 0)],
        "setup: B is caught up and sounding"
    );
    events.lock_ignore_poison().clear();
    harness.song_end_beats.set(2.0f32);
    (harness, events)
}

/// A fixed-tone stand-in for a real Pulse capture, for the input-
/// mixing test below: no rings, no thread, just a constant value on
/// every `pop_monitor_stereo`.
struct ToneCapture {
    level: f32,
}
impl crate::audio_input::InputCapture for ToneCapture {
    fn pop_monitor_stereo(&self, out: &mut [f32]) -> usize {
        out.fill(self.level);
        out.len() / 2
    }
    fn pop_take(&self, _out: &mut [f32]) -> usize {
        0
    }
    fn clear_take(&self) {}
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn begin_take(&self, _start_frame: u64) {}
    fn end_take(&self, _stop_frame: u64) {}
    fn take_complete(&self) -> bool {
        true
    }
    fn clock(&self) -> crate::audio_input::InputClock {
        crate::audio_input::InputClock {
            device: 0,
            frame0_ns: None,
            frames_captured: 0,
            output_clock: None,
        }
    }
    fn discard_monitor(&self) {}
    fn losses(&self) -> crate::audio_input::InputLosses {
        Default::default()
    }
    fn is_alive(&self) -> bool {
        true
    }
}

fn energy(buf: &[f32]) -> f32 {
    buf.iter().map(|s| s.abs()).sum()
}

/// An Automation track holding `track_id`'s Volume at `percent` for 100
/// beats.
fn volume_automation(track_id: u64, percent: f32) -> crate::automation::PlacedAutomationTrack {
    let point = |id, time_beats| crate::automation::AutomationPoint {
        id,
        time_beats,
        value: percent,
        tension: 0.0,
    };
    crate::automation::PlacedAutomationTrack {
        mode: Default::default(),
        target: Some(crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackStrip(track_id),
            0,
        )),
        clips: vec![crate::automation::PlacedAutomationClip {
            origin_beats: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
            start_beats: 0.0,
            length_beats: 100.0,
            points: vec![point(1, 0.0), point(2, 100.0)].into(),
        }],
    }
}

/// Proven with the `#[cfg(test)]` counting allocator, not by
/// inspection. Every scratch buffer is built once outside the measured
/// call, exactly like `build_stream`. Two routed tracks give the graph
/// real data. The first call is a warm-up that lets every buffer grow.
fn counter(harness: &MixHarness, name: &str) -> u64 {
    harness
        .dropouts
        .snapshot()
        .iter()
        .find(|(n, _)| n.name == name)
        .map(|(_, v)| *v)
        .unwrap()
}

/// Offline CPU benchmark of `mix_callback`, run by hand:
/// `cargo test --release bench_mix_callback -- --ignored --nocapture --test-threads=1`.
/// Eight tracks, each a real TriadicSynth playing the smoke song's
/// two-bar clip (`app_smoke::smoke_clip`) on a loop, one of them into
/// a Reverb. Prints µs per 256-frame block, the median of several
/// batches, for comparing builds. It reuses one `BlockScratch` across
/// blocks, as the real callback does, so no per-block setup is timed.
/// `bench_mix_callback`'s song: eight tracks from `new_track`, each a real
/// TriadicSynth playing the smoke song's two-bar clip, the first into a
/// Reverb.
fn bench_song_tracks(new_track: impl Fn(u64) -> Arc<TrackHandle>) -> Vec<Arc<TrackHandle>> {
    use crate::clap_host;
    use crate::effects::EffectSlot;
    use crate::plugin_source::PluginSource;
    let bundled = |dir: &str, file: &str| {
        let path = crate::plugin_library::bundled_clap(dir, file);
        clap_host::plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("{file} loads"))
    };
    let synth = bundled("slimphonic_triadic_synth", "triadic_synth.clap");
    let notes: Vec<PlacedMidiNote> = crate::app_smoke::smoke_clip(1)
        .notes
        .iter()
        .map(|n| PlacedMidiNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: 64,
            expressions: Default::default(),
            bypass: false,
        })
        .collect();
    let tracks: Vec<Arc<TrackHandle>> = (1..=8)
        .map(|id| {
            let track = new_track(id);
            let (instrument, _) =
                clap_host::instantiate_instrument(&synth, 48_000, 256).expect("synth loads");
            track.set_instrument(Some(instrument));
            track.set_midi_notes(notes.clone());
            track
        })
        .collect();
    let reverb = bundled("slimphonic_reverb", "reverb.clap");
    let (effect, controls) = clap_host::instantiate(&reverb, 48_000, 256).expect("reverb loads");
    let source = PluginSource::Clap {
        path: reverb.path.clone(),
        plugin_id: reverb.plugin_id.clone(),
    };
    let slot = EffectSlot::new("Reverb".into(), source, controls, effect, None);
    tracks[0].effects.edit(|slots| slots.push(slot));
    tracks
}

/// A stereo signal that changes every frame (`left`/`right` of the frame
/// index), added scaled by the render's gains as the CLAP/VST3 hosts do.
struct StereoSignalInstrument {
    left: fn(usize) -> f32,
    right: fn(usize) -> f32,
}
impl Instrument for StereoSignalInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        for (k, frame) in output.chunks_mut(out_channels).enumerate() {
            if let [l, r, ..] = frame {
                *l += (self.left)(k) * gain_l;
                *r += (self.right)(k) * gain_r;
            }
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn ramp_left(k: usize) -> f32 {
    0.3 + 0.001_3 * k as f32
}
fn ramp_right(k: usize) -> f32 {
    -0.2 + 0.000_7 * k as f32
}
fn half(_: usize) -> f32 {
    0.5
}
fn quarter(_: usize) -> f32 {
    0.25
}

/// One track playing `left`/`right` at Input gain `gain` and Input pan
/// `pan`; returns its post-input-stage signal (the sidechain tap: no
/// effects, nothing routed in) after one block.
fn input_stage_tap(
    left: fn(usize) -> f32,
    right: fn(usize) -> f32,
    gain: f32,
    pan: f32,
) -> (Arc<TrackHandle>, MixHarness, Vec<f32>) {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(StereoSignalInstrument { left, right })));
    track.set_input_gain(gain);
    track.set_input_pan(pan);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_block();
    let tap = track.sidechain_tap.contents();
    (track, harness, tap)
}

/// One impulse (1.0 on both channels) on the first frame it renders, or `delay` frames later
/// (an instrument that is late by that much and reports it).
struct ImpulseInstrument {
    delay: usize,
    fired: bool,
}
impl Instrument for ImpulseInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        let frames = output.len() / 2;
        if self.fired {
            return;
        }
        if self.delay >= frames {
            self.delay -= frames;
            return;
        }
        output[2 * self.delay] += gain_l;
        output[2 * self.delay + 1] += gain_r;
        self.fired = true;
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A pure delay, as a plugin with that much latency would be.
struct LatencyEffect {
    history: std::collections::VecDeque<f32>,
}
impl crate::effects::Effect for LatencyEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        for s in buffer.iter_mut() {
            self.history.push_back(*s);
            *s = self.history.pop_front().unwrap_or(0.0);
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A slot whose plugin delays by (and reports) `latency` frames of stereo audio.
fn latency_slot(latency: u32) -> Arc<crate::effects::EffectSlot> {
    latency_slot_wide(latency, 2)
}

/// `latency_slot` for audio of `channels` interleaved channels.
fn latency_slot_wide(latency: u32, channels: usize) -> Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Latency".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        Box::new(LatencyEffect {
            history: std::iter::repeat_n(0.0, channels * latency as usize).collect(),
        }),
        None,
    );
    slot.store_latency(latency);
    slot
}

/// A track playing one impulse through a plugin reporting (and delaying
/// by) `latency` frames.
fn impulse_track(id: u64, latency: u32) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(ImpulseInstrument {
        delay: 0,
        fired: false,
    })));
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    if latency > 0 {
        let slot = latency_slot(latency);
        track.effects.edit(|slots| slots.push(slot));
    }
    track
}

/// The frames at which `output` (stereo) holds a nonzero left sample.
fn impulse_frames(output: &[f32]) -> Vec<usize> {
    output
        .chunks(2)
        .enumerate()
        .filter(|(_, f)| f[0].abs() > 1e-6)
        .map(|(i, _)| i)
        .collect()
}

mod ab_tests;
mod adjust_tests;
mod automation_tests;
mod bad_audio_tests;
mod bench_tests;
mod bypass_latency_tests;
mod clip_player_tests;
mod cost_log_tests;
mod engine_backend_tests;
mod frozen_tests;
mod graph_fixture;
mod graph_model;
mod graph_parallel_tests;
mod hardware_bus_tests;
mod input_stage_tests;
mod latency_tests;
mod link_tick_tests;
mod live_hold_tests;
mod loop_range_tests;
mod metering_tests;
mod midi_capture_tests;
mod midi_stage_tests;
mod note_alignment_tests;
mod note_expression_tests;
mod note_log_tests;
mod note_timing_tests;
mod own_track_notes_tests;
mod pair_tap_tests;
mod realtime_safety_tests;
mod reference_meter_tests;
mod reference_tests;
mod render_tests;
mod reset_tests;
mod routing_tests;
mod sync_latency_tests;
mod tempo_map_bench_tests;
mod tempo_map_tests;
mod time_gate_tests;
mod track_input_tests;
mod transport_tests;
