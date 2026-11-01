use super::*;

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
        // 1x: a plain clip, so tests can assert exact sample values.
        let shared = EngineShared::new(1);
        shared.publish_tracks(tracks);
        Self {
            shared,
            scratch: Mutex::new(CallbackScratch::new(channels, 48_000)),
            channels,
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
                48000,
                &self.shared,
                &mut scratch,
            )
        });
        output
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
        mix_callback(output, 2, 48000, &self.shared, &mut scratch.callback);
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

/// A Stop (as `AudioEngine::stop_at` does it: transport stopped, playhead
/// back to 0, generation bumped) resets on the audio thread in the next
/// block: one `reset`, a note-off for every sounding pitch (clip notes
/// and a held live key), every deadline cleared. Playing again from 0
/// then attacks each clip note exactly once.
#[test]
fn a_stop_resets_every_instrument_on_the_next_block() {
    let (track, calls) = spy_track(1);
    track.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.0,
            length_beats: 3.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
    ]);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    track.note_on(70, 100);
    harness.render_block();
    assert_eq!(
        notes_and_resets(&calls),
        vec![Spied::On(60), Spied::On(64), Spied::On(70)]
    );
    calls.lock_ignore_poison().clear();

    harness.playing.store(false, Ordering::Relaxed);
    harness.playhead_samples.store(0, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    assert_eq!(
        notes_and_resets(&calls),
        vec![Spied::Reset, Spied::Off(60), Spied::Off(64), Spied::Off(70)]
    );
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
    for pitch in [60, 64, 70] {
        assert!(!track.is_note_active(pitch));
        assert_eq!(track.scheduled_note_off_sample(pitch), i64::MAX);
    }

    calls.lock_ignore_poison().clear();
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..20 {
        harness.render_block();
    }
    let calls = notes_and_resets(&calls);
    for pitch in [60, 64] {
        let ons = calls.iter().filter(|c| **c == Spied::On(pitch)).count();
        assert_eq!(
            ons, 1,
            "exactly one attack of {pitch} after Stop: {calls:?}"
        );
    }
}

/// A clip-bound lane on track 1 from `(beat, percent)` points.
fn midi_lane(
    target: crate::midi_clip::MidiAutomationTarget,
    points: &[(f32, f32)],
) -> crate::automation::PlacedMidiAutomation {
    let last = points.last().expect("points").0;
    crate::automation::PlacedMidiAutomation {
        track_id: 1,
        target,
        track: crate::automation::PlacedAutomationTrack {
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

/// A flat clip-bound lane sends its value once, not every block; a
/// seek, a loop wrap, a Stop and a new instrument each re-send it once.
#[test]
fn clip_bound_automation_sends_only_on_change_seek_wrap_reset_or_new_instrument() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness.midi_automation.publish(vec![
        midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 100.0), (4.0, 100.0)]),
        midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 50.0), (4.0, 50.0)]),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..20 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)]
    );

    calls.lock_ignore_poison().clear();
    harness.post_seek(1.0);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a seek"
    );

    // 4 beats at 120 bpm = 96 000 samples: a block wrapping at 100
    // frames in, then the first block after it re-sends.
    calls.lock_ignore_poison().clear();
    harness
        .playhead_samples
        .store(96_000 - 100, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(controllers(&calls), vec![], "the wrapping block itself");
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a loop wrap"
    );

    // Stop resets the instrument; playing again re-sends.
    calls.lock_ignore_poison().clear();
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a Stop"
    );

    let fresh = Arc::new(Mutex::new(Vec::new()));
    track.set_instrument(Some(Box::new(SpyInstrument {
        calls: fresh.clone(),
    })));
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&fresh),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "a new instrument gets the current values"
    );
}

/// A live CC 1 / pitch bend takes that controller over from the
/// clip's lane for the rest of the pass: the lane stays quiet on it,
/// other lanes and other live CCs carry on, and after the wrap the
/// lane sends its current value again.
#[test]
fn a_live_controller_silences_its_clip_lane_until_the_wrap() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness.midi_automation.publish(vec![
        midi_lane(
            MidiAutomationTarget::ModWheel,
            &[(0.0, 100.0), (4.0, 100.0)],
        ),
        midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 75.0), (4.0, 75.0)]),
        // Moving, so it keeps sending while the others are overridden.
        midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 0.0), (4.0, 100.0)]),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    let bend = controller_slot(MidiAutomationTarget::PitchBend, 75.0).1;
    let lane_sends = |calls: &Mutex<Vec<Spied>>| {
        let all = controllers(calls);
        (
            all.iter().filter(|c| **c == Spied::Cc(1, 127)).count(),
            all.iter().filter(|c| **c == Spied::Bend(bend)).count(),
            all.iter().filter(|c| matches!(c, Spied::Cc(74, _))).count(),
        )
    };
    assert_eq!(lane_sends(&calls), (1, 1, 1));

    calls.lock_ignore_poison().clear();
    track.control_change(1, 20);
    track.pitch_bend(1000);
    track.control_change(7, 90);
    for _ in 0..100 {
        harness.render_block();
    }
    let seen = controllers(&calls);
    let not_cc74: Vec<_> = seen
        .iter()
        .filter(|c| !matches!(c, Spied::Cc(74, _)))
        .cloned()
        .collect();
    assert_eq!(
        &not_cc74[..3],
        &[Spied::Cc(1, 20), Spied::Bend(1000), Spied::Cc(7, 90)],
        "the live values reach the instrument"
    );
    let (mod_wheel, pitch, cc74) = lane_sends(&calls);
    assert_eq!((mod_wheel, pitch), (0, 0), "no lane re-send: {seen:?}");
    assert!(cc74 > 10, "CC74's lane keeps sending, got {cc74}");

    calls.lock_ignore_poison().clear();
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block();
    }
    // The wrap block itself may send too (the live CC left the lane's
    // cache empty), then the first block of the new pass re-sends.
    let (mod_wheel, pitch, _) = lane_sends(&calls);
    assert!(mod_wheel >= 1 && pitch >= 1, "the wrap hands both back");
    let last_mod_wheel = controllers(&calls)
        .into_iter()
        .rfind(|c| matches!(c, Spied::Cc(1, _)));
    assert_eq!(last_mod_wheel, Some(Spied::Cc(1, 127)));
}

/// A moving lane still sends every change, and only changes: a ramp
/// from 0 to 100% over 4 beats (96 000 samples) crosses each of the 128
/// CC values once, so 375 blocks of 256 send at most 128 messages, each
/// different from the previous.
#[test]
fn clip_bound_automation_sends_every_change_of_a_ramp() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(8.0f32);
    harness.midi_automation.publish(vec![midi_lane(
        MidiAutomationTarget::ModWheel,
        &[(0.0, 0.0), (4.0, 100.0)],
    )]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..(96_000 / 256) {
        harness.render_block();
    }
    let values: Vec<u8> = controllers(&calls)
        .into_iter()
        .map(|c| match c {
            Spied::Cc(1, v) => v,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert!(
        values.len() > 100 && values.len() <= 128,
        "{} sends",
        values.len()
    );
    assert!(
        values.windows(2).all(|w| w[1] > w[0]),
        "strictly rising: {values:?}"
    );
    assert_eq!(values[0], 0);
    assert!(*values.last().unwrap() >= 126);
}

#[test]
fn muted_and_instrument_less_tracks_acknowledge_a_reset_in_one_block() {
    let (muted, calls) = spy_track(1);
    muted.set_muted(true);
    let bus = TrackHandle::new(2);
    let harness = MixHarness::new(vec![muted.clone(), bus.clone()]);
    harness.reset_generation.store(3, Ordering::Release);
    harness.render_block();
    assert_eq!(muted.reset_applied.load(Ordering::Relaxed), 3);
    assert_eq!(bus.reset_applied.load(Ordering::Relaxed), 3);
    assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
}

#[test]
fn a_busy_instrument_acknowledges_the_reset_on_a_later_block() {
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.reset_generation.store(1, Ordering::Release);
    {
        let _busy = track.instrument.lock_for_test();
        harness.render_block();
    }
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 0);
    harness.render_block();
    assert_eq!(track.reset_applied.load(Ordering::Relaxed), 1);
    assert_eq!(notes_and_resets(&calls), vec![Spied::Reset]);
}

#[test]
fn waiting_for_acks_returns_nothing_while_the_callback_runs() {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    let track = engine.add_track(1);
    let stop = Arc::new(AtomicBool::new(false));
    let callback = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                driver.pump(256);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    };
    let target = engine
        .shared
        .reset_generation
        .fetch_add(1, Ordering::Release)
        + 1;
    let left = wait_for_reset_acks(
        std::slice::from_ref(&track),
        target,
        engine.heartbeat_counter(),
        std::time::Duration::from_secs(2),
    );
    stop.store(true, Ordering::Relaxed);
    callback.join().unwrap();
    assert!(left.is_empty());
}

#[test]
fn waiting_for_acks_gives_up_early_on_a_dead_stream() {
    let (track, _calls) = spy_track(1);
    let heartbeat = AtomicU64::new(0);
    let start = std::time::Instant::now();
    let left = wait_for_reset_acks(
        std::slice::from_ref(&track),
        1,
        &heartbeat,
        std::time::Duration::from_secs(2),
    );
    assert_eq!(left.len(), 1);
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
}

#[test]
fn reset_offline_resets_and_renders_once_off_the_calling_thread() {
    let (track, calls) = spy_track(1);
    track.note_on(60, 100);
    track.reset_offline(48_000);
    let calls = calls.lock_ignore_poison().clone();
    assert_eq!(&calls[..2], &[Spied::Reset, Spied::Off(60)]);
    assert_eq!(calls.len(), 3);
    let Spied::Render(thread) = calls[2] else {
        panic!("expected one render last, got {calls:?}");
    };
    assert_ne!(
        thread,
        std::thread::current().id(),
        "rendered on a helper thread"
    );
    assert!(!track.is_note_active(60));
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
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 1.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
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

/// Renders `blocks` more 512-frame blocks and returns how often note A
/// started.
fn onsets_of_a_over(
    harness: &MixHarness,
    events: &Mutex<Vec<(u8, bool, u32)>>,
    blocks: usize,
) -> usize {
    events.lock_ignore_poison().clear();
    for _ in 0..blocks {
        harness.render_frames(512);
    }
    let events = events.lock_ignore_poison();
    events.iter().filter(|e| e.0 == 60 && e.1).count()
}

#[test]
fn a_mid_block_wrap_cuts_clip_notes_and_restarts_at_the_exact_frame() {
    // Block 1 is [47288, 47800); the wrap block [47800, 48312) wraps at 200.
    let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 200), (60, true, 200)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 312);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn a_block_ending_exactly_on_the_loop_end_wraps_at_the_next_block_start() {
    // Block 2 is [47488, 48000): no wrap inside it.
    let (harness, events) = loop_wrap_setup(48_000 - 1024);
    harness.render_frames(512);
    assert_eq!(*events.lock_ignore_poison(), vec![]);
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 0), (60, true, 0)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn the_stop_flag_parks_the_playhead_on_the_loop_end_instead_of_wrapping() {
    // A 2-beat loop is 48 000 samples; the setup block plays 512 of the 712 before the end.
    let (harness, _events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.stop_at_loop_end.store(true, Ordering::Relaxed);
    harness.render_frames(512);
    assert!(
        !harness.playing.load(Ordering::Relaxed),
        "the block that crosses the end stops the transport"
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    harness.render_frames(512);
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        48_000,
        "a stopped transport stays parked"
    );
}

#[test]
fn the_stop_flag_stops_a_block_that_starts_on_the_loop_end_without_playing_it() {
    let (harness, _events) = loop_wrap_setup(48_000 - 1024);
    harness.stop_at_loop_end.store(true, Ordering::Relaxed);
    harness.render_frames(512);
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
    assert!(harness.playing.load(Ordering::Relaxed));
    harness.render_frames(512);
    assert!(!harness.playing.load(Ordering::Relaxed));
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 48_000);
}

#[test]
fn a_loop_shortened_behind_the_playhead_cuts_at_offset_0_and_plays_from_0() {
    // 50 000 is inside the 4-beat loop, past the 2-beat one.
    let (harness, events) = loop_wrap_setup(50_000 - 512);
    harness.render_frames(512);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(64, false, 0), (60, true, 0)]
    );
    assert_eq!(harness.playhead_samples.load(Ordering::Relaxed), 512);
    assert_eq!(
        onsets_of_a_over(&harness, &events, 50),
        0,
        "no second attack of A"
    );
}

#[test]
fn a_held_live_key_keeps_sounding_across_the_wrap() {
    let (harness, events) = loop_wrap_setup(48_000 - 200 - 512);
    harness.published_tracks()[0].note_on(70, 100);
    harness.render_frames(512);
    let events = events.lock_ignore_poison();
    // At whatever offset its arrival gives (step 5.3's one-block delay).
    assert!(
        events.iter().any(|e| e.0 == 70 && e.1),
        "the live key was delivered"
    );
    assert!(
        !events.iter().any(|e| e.0 == 70 && !e.1),
        "the wrap must not cut a held live key: {events:?}"
    );
    assert!(harness.published_tracks()[0].is_note_active(70));
}

#[test]
fn loop_wrap_offset_covers_every_case() {
    assert_eq!(loop_wrap_offset(0, 512, 48_000), None);
    assert_eq!(
        loop_wrap_offset(47_488, 512, 48_000),
        None,
        "ends exactly on the loop end"
    );
    assert_eq!(loop_wrap_offset(47_800, 512, 48_000), Some(200));
    assert_eq!(loop_wrap_offset(48_000, 512, 48_000), Some(0));
    assert_eq!(
        loop_wrap_offset(60_000, 512, 48_000),
        Some(0),
        "shortened loop"
    );
    assert_eq!(loop_wrap_offset(47_999, 512, 48_000), Some(1));
    assert_eq!(loop_wrap_offset(123, 512, 0), None, "no loop");
}

/// 120 BPM at 48kHz: one beat is 24000 samples, so a note placed at
/// sample 100 must reach the instrument at offset 100 of the first
/// 256-frame block, and its end at sample 180 in the same block.
#[test]
fn notes_are_delivered_with_their_sample_offset_inside_the_block() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![PlacedMidiNote {
        start_beat: 100.0 / 24000.0,
        length_beats: 80.0 / 24000.0,
        note: 60,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
    }]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 100), (60, false, 180)]
    );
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
        }
    }
    fn peak(&self) -> f32 {
        self.level
    }
    fn discard_monitor(&self) {}
    fn losses(&self) -> crate::audio_input::InputLosses {
        Default::default()
    }
    fn is_alive(&self) -> bool {
        true
    }
}

/// A Recording track's bound input (`TrackHandle::input`) is a live
/// signal path, distinct from its Sampler-driven clip playback: even
/// with the transport stopped and no clips placed, a bound track's
/// live input must still reach Master (this is the "monitor" a
/// Recording track's input knob shows a VU meter for).
#[test]
fn a_bound_track_s_live_input_reaches_master() {
    let track = TrackHandle::new(1);
    track.set_input_gain(100.0);
    track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track]);
    // No playback at all -- this is monitoring, not clip playback.
    harness.playing.store(false, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().any(|&s| s.abs() > 0.01),
        "a bound track's live input should reach master even while stopped, got silence"
    );
}

/// Muting a bound track silences its live input exactly like
/// everything else on it -- the monitor "switch" is just mute, per
/// `plans/20260919.AudioInput.md`.
#[test]
fn muting_a_bound_track_silences_its_live_input() {
    let track = TrackHandle::new(1);
    track.set_input_gain(100.0);
    track.set_input(Some(Arc::new(ToneCapture { level: 0.25 })));
    track.set_routes_to_master(true);
    track.set_muted(true);
    let harness = MixHarness::new(vec![track]);
    let output = harness.render_block();
    assert!(
        output.iter().all(|&s| s.abs() < 1e-6),
        "a muted bound track's live input must not reach master"
    );
}

/// A note ending mid-block used to be re-fired as a "catch-up"
/// onset in that same block (the sweep ran first, cleared its
/// active flag, and the note still ended after `block_start`),
/// giving every note a one-block blip at its end.
#[test]
fn a_note_ending_mid_block_is_released_once_and_not_retriggered() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![PlacedMidiNote {
        start_beat: 0.0,
        length_beats: 300.0 / 24000.0,
        note: 60,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
    }]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..3 {
        harness.render_block();
    }
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 0), (60, false, 44)]
    );
}

/// Two overlapping same-pitch notes across a block boundary: the
/// first one's note-off (due at sample 300, offset 44 of block 2)
/// is pulled forward to the second's onset (sample 280, offset 24)
/// and delivered *before* it, so the retrigger isn't cut short.
#[test]
fn an_overlapping_same_pitch_retrigger_gets_off_then_on_at_the_new_onset() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    track.set_midi_notes(vec![
        PlacedMidiNote {
            start_beat: 0.0,
            length_beats: 300.0 / 24000.0,
            note: 60,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            start_beat: 280.0 / 24000.0,
            length_beats: 2.0,
            note: 60,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    harness.render_block();
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 0), (60, false, 24), (60, true, 24)]
    );
}

/// A fader move must ramp across the next block, not step: after
/// one block at full volume, dropping the fader to zero yields a
/// block that starts near full level and ends near silence.
#[test]
fn a_fader_move_ramps_across_the_block_instead_of_stepping() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    let harness = MixHarness::new(vec![track.clone()]);
    // Full level here is sqrt(0.5): only the track's centered pan costs
    // anything, the master's centered balance is unity.
    let first = harness.render_block();
    assert!(
        (first[0] - 0.5f32.sqrt()).abs() < 0.01,
        "first block should be at full level, got {}",
        first[0]
    );
    track.set_output_gain(0.0);
    let second = harness.render_block();
    let start = second[0];
    let mid = second[128 * 2];
    let end = second[255 * 2];
    assert!(
        start > 0.65,
        "the ramp should start near the old level, got {start}"
    );
    assert!(
        mid > 0.3 && mid < 0.4,
        "halfway through the block the gain should be about half, got {mid}"
    );
    assert!(
        end.abs() < 0.01,
        "the ramp should end at the new level, got {end}"
    );
    let third = harness.render_block();
    assert!(
        third.iter().all(|&s| s == 0.0),
        "once settled the new level applies to the whole block"
    );
}

/// `level_l_dbfs`/`level_r_dbfs` feed the Mixer's Pan/Gain VU meters
/// (see their own doc comment) and must read each channel
/// independently, not one combined peak: a hard-panned track should
/// leave the opposite channel reading genuine silence.
#[test]
fn post_fader_metering_is_split_by_channel() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(0.0); // hard left
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_block(); // let the fader/pan ramp settle
    harness.render_block();
    assert!(
        track.level_l_dbfs() > -1.0,
        "hard-left pan should read loud on the left channel, got {}",
        track.level_l_dbfs()
    );
    assert_eq!(
        track.level_r_dbfs(),
        f32::NEG_INFINITY,
        "hard-left pan should leave the right channel silent, got {}",
        track.level_r_dbfs()
    );

    track.set_pan(100.0); // hard right
    harness.render_block();
    harness.render_block();
    assert_eq!(
        track.level_l_dbfs(),
        f32::NEG_INFINITY,
        "hard-right pan should leave the left channel silent, got {}",
        track.level_l_dbfs()
    );
    assert!(
        track.level_r_dbfs() > -1.0,
        "hard-right pan should read loud on the right channel, got {}",
        track.level_r_dbfs()
    );
}

/// `master_level_l_dbfs`/`master_level_r_dbfs` feed the Mixer's
/// Master Pan/Gain VU discs the same way the per-track ones do --
/// same split-by-channel guarantee, this time driven by Master's own
/// Pan knob rather than a track's.
#[test]
fn master_post_clip_metering_is_split_by_channel() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    // Centered track pan: both channels reach Master with equal
    // content, so Master's own hard pan below is what creates the
    // left/right difference this test checks.
    track.set_pan(crate::DEFAULT_PAN);
    let harness = MixHarness::new(vec![track]);
    harness.master_pan.set(0f32); // hard left
    harness.render_block(); // let the master-pan ramp settle
    harness.render_block();
    let left = harness.master_level_l_dbfs.get();
    let right = harness.master_level_r_dbfs.get();
    // -10dB, not 0dB: the centered track pan's own equal-power law
    // already costs the surviving channel ~-3dB before Master's hard
    // pan (which, being fully to one side, costs it nothing further)
    // -- well clear of both silence and of a tight 0dB bound.
    assert!(
        left > -10.0,
        "hard-left master pan should read loud on the left channel, got {left}"
    );
    assert_eq!(
        right,
        f32::NEG_INFINITY,
        "hard-left master pan should leave the right channel silent, got {right}"
    );

    harness.master_pan.set(100f32); // hard right
    harness.render_block();
    harness.render_block();
    let left2 = harness.master_level_l_dbfs.get();
    let right2 = harness.master_level_r_dbfs.get();
    assert_eq!(
        left2,
        f32::NEG_INFINITY,
        "hard-right master pan should leave the left channel silent, got {left2}"
    );
    assert!(
        right2 > -10.0,
        "hard-right master pan should read loud on the right channel, got {right2}"
    );
}

/// Panics inside `render` exactly once (its first call), then behaves
/// like `ConstantInstrument` — models a plugin bug that
/// `build_stream`'s `catch_unwind` is meant to survive.
struct PanicOnceInstrument {
    panicked: bool,
}
impl Instrument for PanicOnceInstrument {
    fn note_on(&mut self, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _note: u8) {}
    fn render(
        &mut self,
        output: &mut [f32],
        _out_channels: usize,
        _sample_rate: u32,
        gain_l: f32,
        _gain_r: f32,
        _transport: &crate::instrument::TransportInfo,
    ) {
        if !self.panicked {
            self.panicked = true;
            panic!("simulated plugin crash inside render");
        }
        for s in output.iter_mut() {
            *s += gain_l;
        }
    }
    fn reset(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// The panic unwinds through the callback's live guards on `tracks`
/// and the track's `instrument`, poisoning both. With plain
/// `try_lock()` every later block would see `Err(Poisoned)` and mix
/// nothing, forever — `lock::LockIgnorePoison` is what makes the
/// next block render normally instead.
#[test]
fn a_panic_caught_in_one_block_does_not_silence_every_later_block() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(PanicOnceInstrument { panicked: false })));
    track.set_input_gain(100.0);
    let harness = MixHarness::new(vec![track.clone()]);
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| harness.render_block()));
    assert!(first.is_err(), "the first block should have panicked");
    assert!(
        harness.tracks.current_is_poisoned(),
        "the panic should have poisoned the track list's mutex"
    );
    let second = harness.render_block();
    assert!(
        energy(&second) > 0.0,
        "the block after a caught panic must still carry the instrument's signal"
    );
}

fn energy(buf: &[f32]) -> f32 {
    buf.iter().map(|s| s.abs()).sum()
}

#[test]
fn track_routed_to_a_bus_reaches_master_through_it() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert!(
        energy(&output) > 0.0,
        "expected the source track's signal to reach master via the bus, got silence"
    );
}

#[test]
fn a_track_can_fan_out_to_master_and_a_bus_at_once() {
    // 1-to-N: routed to master and a bus at once must reach both.
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    // A distinctive bus gain so its contribution is distinguishable.
    bus.set_output_gain(37.0);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(true);

    let reference = TrackHandle::new(0);
    reference.set_instrument(Some(Box::new(ConstantInstrument)));
    reference.set_input_gain(100.0);
    reference.set_output_gain(100.0);
    reference.set_pan(50.0);
    let direct_only = energy(&MixHarness::new(vec![reference]).render_block());

    let combined = energy(&MixHarness::new(vec![source, bus]).render_block());
    assert!(combined > direct_only, "expected the bus's contribution to add on top of the direct-to-master path, got {combined} (direct alone was {direct_only})");
}

/// Starting or seeking into the middle of a note must still trigger
/// it (`catch_up_onset`).
#[test]
fn starting_playback_mid_note_still_triggers_it() {
    let on = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(NoteTrackingInstrument {
        on: on.clone(),
        off: Arc::new(Mutex::new(Vec::new())),
    })));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    // At the harness's 120bpm, one beat is 24000 samples @ 48kHz — a
    // 4-beat-long note spans samples [0, 96000).
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        velocity: 100,
        start_beat: 0.0,
        length_beats: 4.0,
        release_velocity: 64,
        expressions: Default::default(),
    }]);

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    // Squarely inside the note, nowhere near its start sample.
    harness.playhead_samples.store(10_000, Ordering::Relaxed);
    harness.render_block();

    assert_eq!(*on.lock_ignore_poison(), vec![60], "expected the in-progress note to be triggered on the first block after the playhead jumped into the middle of it");
}

/// The catch-up path must fire only on the block right after a jump —
/// not keep retriggering the same in-progress note on every
/// subsequent block of ordinary, continuous playback.
#[test]
fn mid_note_catch_up_does_not_repeat_on_later_blocks() {
    let on = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(NoteTrackingInstrument {
        on: on.clone(),
        off: Arc::new(Mutex::new(Vec::new())),
    })));
    track.set_input_gain(100.0);
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    track.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        velocity: 100,
        start_beat: 0.0,
        length_beats: 4.0,
        release_velocity: 64,
        expressions: Default::default(),
    }]);

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.playhead_samples.store(10_000, Ordering::Relaxed);
    harness.render_block();
    // The harness doesn't advance the playhead; simulate one block.
    harness
        .playhead_samples
        .store(10_000 + 256, Ordering::Relaxed);
    harness.render_block();

    assert_eq!(
        *on.lock_ignore_poison(),
        vec![60],
        "expected exactly one note_on total, not a retrigger on the following continuous block"
    );
}

#[test]
fn a_track_not_routed_anywhere_still_goes_straight_to_master() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let harness = MixHarness::new(vec![source]);
    let output = harness.render_block();
    assert!(
        energy(&output) > 0.0,
        "expected an unrouted track's signal to reach master directly"
    );
}

#[test]
fn muting_a_bus_silences_everything_routed_into_it() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus.set_muted(true);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert_eq!(
        energy(&output),
        0.0,
        "muting the bus should silence the source routed into it too"
    );
}

#[test]
fn a_routing_edges_own_gain_of_zero_silences_just_that_connection() {
    // A zero edge gain is real attenuation.
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    source.set_route_targets(vec![(bus.clone(), 0.0)]);
    source.set_routes_to_master(false);

    let harness = MixHarness::new(vec![source, bus]);
    let output = harness.render_block();
    assert_eq!(
        energy(&output),
        0.0,
        "a routing edge with gain 0 should pass nothing through"
    );
}

#[test]
fn two_sources_feeding_one_bus_at_different_gains_contribute_proportionally() {
    // Each connection into a bus carries its own gain.
    let quiet_source = TrackHandle::new(0);
    quiet_source.set_instrument(Some(Box::new(ConstantInstrument)));
    quiet_source.set_input_gain(100.0);
    quiet_source.set_output_gain(100.0);
    quiet_source.set_pan(50.0);

    let loud_source = TrackHandle::new(0);
    loud_source.set_instrument(Some(Box::new(ConstantInstrument)));
    loud_source.set_input_gain(100.0);
    loud_source.set_output_gain(100.0);
    loud_source.set_pan(50.0);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);

    quiet_source.set_route_targets(vec![(bus.clone(), 25.0)]);
    quiet_source.set_routes_to_master(false);
    loud_source.set_route_targets(vec![(bus.clone(), 100.0)]);
    loud_source.set_routes_to_master(false);

    let quiet_only =
        energy(&MixHarness::new(vec![quiet_source.clone(), bus.clone()]).render_block());
    let loud_only = energy(&MixHarness::new(vec![loud_source.clone(), bus.clone()]).render_block());
    assert!(
            loud_only > quiet_only * 2.0,
            "expected the 100%-gain connection to contribute noticeably more than the 25%-gain one, got quiet={quiet_only} loud={loud_only}"
        );
}

#[test]
fn master_output_is_hard_clipped_to_full_scale() {
    // Two full-gain sources sum past ±1.0 pre-clip.
    let a = TrackHandle::new(0);
    a.set_instrument(Some(Box::new(ConstantInstrument)));
    a.set_input_gain(100.0);
    a.set_output_gain(100.0);
    a.set_pan(50.0);

    let b = TrackHandle::new(0);
    b.set_instrument(Some(Box::new(ConstantInstrument)));
    b.set_input_gain(100.0);
    b.set_output_gain(100.0);
    b.set_pan(50.0);

    let harness = MixHarness::new(vec![a, b]);
    harness.master_volume.set(100f32);
    let output = harness.render_block();

    assert!(output.iter().all(|&s| (-1.0..=1.0).contains(&s)), "expected every sample clamped within [-1.0, 1.0], found one outside that range: {output:?}");
    assert!(
        output.iter().any(|&s| s.abs() > 0.99),
        "expected the summed signal to actually reach the clip boundary, got max {:?}",
        output.iter().cloned().fold(0.0f32, |m, s| m.max(s.abs()))
    );
}

/// The loop must wrap at `loop_length_beats`, not a fixed span.
#[test]
fn playback_wraps_at_the_custom_loop_length() {
    // 120 BPM: a 2-beat loop is 48000 samples.
    let harness = MixHarness::new(vec![]);
    harness.tempo_bpm.set(120f32);
    harness.song_end_beats.set(2.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    // 200 samples before the loop point, so this one 256-frame
    // block crosses it.
    harness
        .playhead_samples
        .store(48000 - 200, Ordering::Relaxed);
    harness.render_block();
    let after = harness.playhead_samples.load(Ordering::Relaxed);
    assert_eq!(
        after,
        256 - 200,
        "expected the playhead to wrap at the 2-beat custom loop point, not run past it"
    );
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

/// 4 beats at 120 bpm / 48 kHz: the harness's loop in the override
/// tests below.
const FOUR_BEAT_LOOP_SAMPLES: u64 = 96_000;

/// A harness playing a 4-beat loop from 0, with track 1's Volume held
/// at 80% by automation.
fn volume_automated_harness() -> (Arc<TrackHandle>, MixHarness) {
    let track = TrackHandle::new(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness
        .automation_tracks
        .publish(vec![volume_automation(1, 80.0)]);
    harness.playing.store(true, Ordering::Relaxed);
    (track, harness)
}

fn automated_volume() -> f32 {
    80.0 / 100.0 * crate::VOLUME_MAX
}

/// The user's value wins over automation from the first touch to the
/// end of the pass, not just while the knob is held; the loop, a Stop
/// and a fresh Play each hand the parameter back.
#[test]
fn a_user_override_lasts_the_rest_of_the_pass() {
    let (track, harness) = volume_automated_harness();
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A drag: pressed, moved, released. Automation stays off it for
    // the rest of the pass, well after the release.
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    harness.render_block();
    track.volume_control.set_user_controlled(false);
    for _ in 0..50 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0, "released, still the user's");
    assert!(track.volume_control.is_automation_overridden());

    // The loop wraps: automation drives it again from the wrap block.
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    harness.render_block();
    assert!(!track.volume_control.is_automation_overridden());
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A scroll or typed value (a plain widget edit, no drag) latches
    // too; Stop then Play hands it back.
    crate::parameters::apply_user_edit(&track.volume_control, 30.0);
    let _ = crate::parameters::take_pending_touch();
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0);
    harness.playing.store(false, Ordering::Relaxed);
    harness.post_seek(0.0);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    assert!(!track.volume_control.is_automation_overridden(), "Stop");
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A tweak while stopped doesn't carry into the next Play.
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    track.volume_control.set_user_controlled(false);
    harness.render_block();
    assert_eq!(track.output_gain(), 30.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);
}

/// A stream rebuild (buffer size change, watchdog) hands the callback a
/// fresh `RoutingScratch`; seeded as `build_stream` does, it continues
/// the transport rather than reading as a fresh Play, so an override
/// survives. Unseeded, the same rebuild would end it.
#[test]
fn a_stream_rebuild_keeps_user_overrides() {
    let (track, harness) = volume_automated_harness();
    harness.reset_generation.fetch_add(1, Ordering::Release); // an earlier Stop
    harness.render_block();
    crate::parameters::apply_user_edit(&track.volume_control, 30.0);
    let _ = crate::parameters::take_pending_touch();
    harness.render_block();
    assert_eq!(track.output_gain(), 30.0);

    let rebuild = |seeded: bool| {
        let mut fresh = RoutingScratch::new();
        if seeded {
            fresh.continue_transport(
                harness.playing.load(Ordering::Acquire),
                harness.reset_generation.load(Ordering::Acquire),
            );
        }
        harness.scratch.lock_ignore_poison().routing = fresh;
        harness.render_block();
    };
    rebuild(true);
    assert_eq!(track.output_gain(), 30.0, "kept across a rebuild");
    assert!(track.volume_control.is_automation_overridden());

    rebuild(false);
    assert!(
        !track.volume_control.is_automation_overridden(),
        "an unseeded scratch reads as a fresh Play"
    );
}

/// A drag held across the loop wrap stays the user's through it, and
/// its release latches the new pass.
#[test]
fn a_drag_held_across_the_wrap_owns_the_new_pass_after_release() {
    let (track, harness) = volume_automated_harness();
    harness.render_block();
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block(); // the wrap, then the new pass
    }
    assert_eq!(track.output_gain(), 30.0, "held through the wrap");

    track.volume_control.set_user_controlled(false);
    for _ in 0..50 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0, "released in the new pass");

    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);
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
        .find(|(n, _)| *n == name)
        .map(|(_, v)| *v)
        .unwrap()
}

/// `dropout_total` without `overrun_blocks`, which times a block against
/// the wall clock and so trips on a loaded full test run; every other
/// counter must still be zero.
fn dropout_total_except_overruns(harness: &MixHarness) -> u64 {
    let snapshot = harness.dropouts.snapshot();
    dropout_total(&snapshot) - counter(harness, "overrun_blocks")
}

#[test]
fn a_busy_instrument_counts_one_lost_instrument_block() {
    let track = TrackHandle::new(0);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.render_block();
    assert_eq!(dropout_total_except_overruns(&harness), 0);

    let _busy = track.instrument.lock_for_test();
    harness.render_block();
    assert_eq!(counter(&harness, "lost_instrument_lock"), 1);
    assert_eq!(
        dropout_total_except_overruns(&harness),
        1,
        "nothing else was lost"
    );
}

#[test]
fn dropout_total_leaves_out_stream_errors_and_breakdown_lists_non_zero_ones() {
    let counters = DropoutCounters::default();
    counters.stream_errors.fetch_add(3, Ordering::Relaxed);
    counters.xruns.fetch_add(2, Ordering::Relaxed);
    counters.lost_effect_lock.fetch_add(1, Ordering::Relaxed);
    let snapshot = counters.snapshot();
    assert_eq!(dropout_total(&snapshot), 3);
    assert_eq!(
        dropout_breakdown(&snapshot),
        "xruns=2 stream_errors=3 lost_effect_lock=1"
    );
    counters.reset();
    assert_eq!(dropout_breakdown(&counters.snapshot()), "");
}

/// An input's losses land on their own counters and count as dropouts.
#[test]
fn input_losses_add_to_their_own_dropout_counters() {
    let counters = DropoutCounters::default();
    counters.add_input_losses(crate::audio_input::InputLosses {
        take_lost_frames: 960,
        take_loss_blocks: 2,
        monitor_overflows: 1,
        monitor_starved: 3,
    });
    let snapshot = counters.snapshot();
    assert_eq!(
        dropout_breakdown(&snapshot),
        "take_audio_lost=2 monitor_overflows=1 monitor_starved=3"
    );
    assert_eq!(dropout_total(&snapshot), 6);
}

/// The input monitor path on the audio thread: a muted track's monitor
/// is drained (so it neither overflows nor counts), an unmuted one that
/// runs dry counts a starved block, and neither allocates or frees.
#[test]
fn the_input_monitor_path_counts_starvation_drains_muted_inputs_and_never_allocates() {
    use crate::audio_input::{AudioInputBackend, InputChannels, InputPick};
    let inputs = crate::audio_backend::fake::FakeInputBackend::new(&[("in", 1)]);
    let pick = InputPick {
        source_id: "in".to_string(),
        source_channels: 1,
        channels: InputChannels::Mono(0),
    };
    // Two taps on one device: each block feeds both.
    let live = inputs.open(&pick, 48_000).unwrap();
    let muted = inputs.open(&pick, 48_000).unwrap();
    let live_track = TrackHandle::new(1);
    live_track.set_input_gain(100.0);
    live_track.set_routes_to_master(true);
    live_track.set_input(Some(live.clone()));
    let muted_track = TrackHandle::new(2);
    muted_track.set_routes_to_master(true);
    muted_track.set_muted(true);
    muted_track.set_input(Some(muted.clone()));
    let harness = MixHarness::new(vec![live_track, muted_track]);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let block_frames = crate::effects::MAX_BLOCK_FRAMES;
    let input = vec![0.25; block_frames];
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };

    // A block and a little more: the monitor starts once a capture block
    // (the fake's 512 frames) more than it reads is queued.
    inputs.pump("in", &input, 0, 0);
    inputs.pump("in", &input[..512], 0, 0);
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) with live input");
    assert!(
        scratch.output.iter().any(|&s| s != 0.0),
        "the input is heard"
    );
    assert_eq!(muted.losses(), Default::default());

    // Nothing captured for this block: the running monitor starves once.
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) on a starved block");
    assert_eq!(live.losses().monitor_starved, 1);

    // Seconds of input on the muted track: drained every block, so its
    // ring never fills and nothing counts.
    for _ in 0..(48_000 * 3 / block_frames) {
        inputs.pump("in", &input, 0, 0);
        harness.render_into(&mut scratch);
    }
    assert_eq!(muted.losses(), Default::default());
    let mut rest = vec![0.0; 64];
    assert_eq!(muted.pop_monitor_stereo(&mut rest), 0, "drained, not left");
    harness.collect_retired();
}

#[test]
fn mix_callback_does_not_allocate_once_warmed_up() {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(100.0);
    source.set_pan(50.0);
    source.set_routes_to_master(true);

    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus.set_routes_to_master(true);

    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    // A note from before the loop end to past it, and one at the loop
    // start, so a wrap block cuts one and starts the other.
    source.set_midi_notes(vec![
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.5,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 1.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
    ]);

    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(2.0f32);
    // Automation on the source's Volume and a clip-bound mod-wheel lane,
    // both overridden by the user below, so the measured wrap ends
    // live overrides.
    harness
        .automation_tracks
        .publish(vec![volume_automation(0, 80.0)]);
    let mut lane = midi_lane(
        crate::midi_clip::MidiAutomationTarget::ModWheel,
        &[(0.0, 100.0), (4.0, 100.0)],
    );
    lane.track_id = 0;
    harness.midi_automation.publish(vec![lane]);
    // 2 beats at 120 BPM / 48 kHz: each block below starts 100 samples
    // before the loop end, so it wraps.
    let before_loop_end = 48_000 - 100;
    harness
        .playhead_samples
        .store(before_loop_end, Ordering::Relaxed);

    let mut scratch = BlockScratch::new(256);
    let mut run_one_block = || harness.render_into(&mut scratch);

    run_one_block(); // warm-up: lets every scratch buffer grow once
    let source = harness.published_tracks()[0].clone();
    harness
        .playhead_samples
        .store(before_loop_end, Ordering::Relaxed);

    source.volume_control.set_user_controlled(true);
    source.volume_control.set_user_controlled(false);
    source.control_change(1, 20);
    assert!(source.volume_control.is_automation_overridden());

    let before = alloc_counter::thread_alloc_count();
    run_one_block(); // a loop wrap, ending both overrides
    let wrapped_to = harness.playhead_samples.load(Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    run_one_block(); // a Stop's reset
                     // The dropout-counting path too: a busy instrument.
    {
        let _busy = source.instrument.lock_for_test();
        run_one_block();
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after, "mix_callback should not allocate once every one of its own scratch buffers has already grown to fit");
    assert_eq!(wrapped_to, 256 - 100, "the measured block really wrapped");
    assert!(!source.volume_control.is_automation_overridden());
    assert_eq!(
        source.reset_applied.load(Ordering::Relaxed),
        1,
        "the measured window really reset"
    );
    assert_eq!(
        harness
            .dropouts
            .lost_instrument_lock
            .load(Ordering::Relaxed),
        1
    );
}

/// A seek and a tempo change landing in the same block (a MIDI clock
/// Song Position and tempo adoption in one GUI frame) put the playhead
/// on the seek's beat at the new tempo.
#[test]
fn a_seek_alongside_a_tempo_change_lands_on_its_beat() {
    let harness = MixHarness::new(vec![]);
    harness.song_end_beats.set(256f32);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..10 {
        harness.render_block();
    }
    // Posted at 120 BPM, then the tempo changes before the next block.
    harness.post_seek(128.0);
    harness.tempo_bpm.set(128f32);
    harness.render_block();
    let beats = harness.playhead_samples.load(Ordering::Relaxed) as f64 / 48_000.0 / 60.0 * 128.0;
    let one_block = 256.0 / 48_000.0 / 60.0 * 128.0;
    assert!(
        (beats - (128.0 + one_block)).abs() < 1e-3,
        "beat {beats}, not 128 plus one block"
    );
}

/// The playhead is kept in samples; a tempo change rescales it, and every
/// frozen note-off deadline with it (`begin_block`), so the song stays on
/// the same beat and a note sounding across the change ends in the block
/// holding its own end beat: not at its old-tempo sample deadline (late
/// on a slowdown, stuck on when a big speedup puts that deadline behind
/// the playhead), and not early.
#[test]
fn a_tempo_change_keeps_the_beat_position_and_note_ends() {
    // (from BPM, to BPM, note length in beats, blocks before the change)
    for (from, to, length, blocks_before) in [(120.0, 240.0, 8.0, 200), (20.0, 300.0, 1.0, 390)] {
        let on = Arc::new(Mutex::new(Vec::new()));
        let off = Arc::new(Mutex::new(Vec::new()));
        let track = TrackHandle::new(0);
        track.set_instrument(Some(Box::new(NoteTrackingInstrument::with_off_tracking(
            on.clone(),
            off.clone(),
        ))));
        track.set_routes_to_master(true);
        track.set_midi_notes(vec![PlacedMidiNote {
            note: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: length,
            release_velocity: 64,
            expressions: Default::default(),
        }]);
        let harness = MixHarness::new(vec![track]);
        harness.tempo_bpm.set(from as f32);
        harness.playing.store(true, Ordering::Relaxed);
        let beats = |tempo: f64| {
            harness.playhead_samples.load(Ordering::Relaxed) as f64 / 48_000.0 / 60.0 * tempo
        };
        for _ in 0..blocks_before {
            harness.render_block();
        }
        assert_eq!(*on.lock_ignore_poison(), vec![60], "{from} BPM: started");
        assert!(off.lock_ignore_poison().is_empty(), "{from} BPM: sounding");
        let before = beats(from);

        harness.tempo_bpm.set(to as f32);
        harness.render_block();
        let after = beats(to);
        let one_block = 256.0 / 48_000.0 / 60.0 * to;
        assert!(
            (after - (before + one_block)).abs() < 1.0 / 48_000.0 / 60.0 * to,
            "{from} -> {to} BPM: beat position kept: {before} -> {after}"
        );

        let mut ended_at = None;
        for _ in 0..1000 {
            harness.render_block();
            if !off.lock_ignore_poison().is_empty() {
                ended_at = Some(beats(to));
                break;
            }
        }
        let ended_at = ended_at.unwrap_or_else(|| panic!("{from} -> {to} BPM: stuck on"));
        assert!(
            (length as f64..length as f64 + one_block + 1e-9).contains(&ended_at),
            "{from} -> {to} BPM: ended in the block holding beat {length}: {ended_at}"
        );
    }
}

/// "Send MIDI clock" through the real callback: Start, ticks, a loop
/// wrap's Song Position Pointer + Continue, a tempo change, a seek and a
/// Stop all reach the queue in time order, with no allocation or free on
/// the audio thread.
#[test]
fn midi_clock_out_is_queued_by_the_callback_without_allocating() {
    use crate::midi_sync::clock_out::ClockMessage::*;
    let harness = MixHarness::new(vec![]);
    harness.song_end_beats.set(2.0f32);
    harness
        .midi_clock_out_enabled
        .store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(1000);
    harness.render_into(&mut scratch); // warm-up, stopped: nothing queued
    assert_eq!(harness.midi_clock_out.pop(), None);

    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    harness.playing.store(true, Ordering::Relaxed);
    // 60 blocks of 1000 frames: past the 2-beat (48_000-sample) loop end.
    for _ in 0..60 {
        harness.render_into(&mut scratch);
    }
    harness.tempo_bpm.set(150f32);
    for _ in 0..5 {
        harness.render_into(&mut scratch);
    }
    harness.post_seek(0.52);
    harness.render_into(&mut scratch);
    harness.playing.store(false, Ordering::Relaxed);
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) on the audio thread");

    let queued: Vec<_> = std::iter::from_fn(|| harness.midi_clock_out.pop()).collect();
    assert!(
        queued.windows(2).all(|w| w[0].0 <= w[1].0),
        "due times in order"
    );
    let messages: Vec<_> = queued.iter().map(|(_, m)| *m).collect();
    assert_eq!(messages[..2], [Start, Tick]);
    let wrap = messages.iter().position(|m| *m == SongPosition(0)).unwrap();
    assert_eq!(messages[wrap + 1], Continue);
    assert_eq!(
        messages[..wrap].iter().filter(|m| **m == Tick).count(),
        48,
        "one pass of the 2-beat loop"
    );
    // The seek (beat 0.52) relocates to the
    // next sixteenth (3), and Stop is last.
    assert!(messages.contains(&SongPosition(3)));
    assert_eq!(
        messages
            .iter()
            .filter(|m| matches!(m, SongPosition(_)))
            .count(),
        2,
        "the wrap and the seek relocate; the tempo change doesn't"
    );
    assert_eq!(*messages.last().unwrap(), Stop);
}

/// Automation targeting a hosted plugin's parameter (an effect-chain
/// slot here) must write into its control.
#[test]
fn plugin_param_automation_writes_into_the_targeted_effect_control() {
    let track = TrackHandle::new(1);
    let control = crate::effects::EffectControl::new(
        "Amount".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        200.0,
        0.0,
    );
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        vec![control.clone()],
        Box::new(crate::effects::NoopEffect),
        None,
    );
    let slot_id = slot.id;
    track.effects.edit(|slots| slots.push(slot));

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    // A flat 50% clip covering beat 0 (the harness never advances the
    // playhead).
    harness
        .automation_tracks
        .publish(vec![crate::automation::PlacedAutomationTrack {
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 4.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value: 50.0,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 4.0,
                        value: 50.0,
                        tension: 0.0,
                    },
                ]
                .into(),
            }],
        }]);

    harness.render_block();
    // 50% of 0..200 is 100: scaled into the control's native range.
    assert_eq!(control.value.get(), 100.0, "automation should have scaled its 50% value into the control's own 0..200 native range and written it");

    // A drag in progress wins over automation.
    control.set_user_controlled(true);
    control.value.set(7.0);
    harness.render_block();
    assert_eq!(control.value.get(), 7.0, "a manual edit in progress should win over automation, not get immediately overwritten on the next block");

    // Released: still the user's for the rest of the pass.
    control.set_user_controlled(false);
    harness.render_block();
    assert_eq!(control.value.get(), 7.0);

    // Stop, then Play: automation drives it again.
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(
        control.value.get(),
        100.0,
        "automation should drive the control again in a new pass"
    );
}

/// Automation moves a tapered knob, not its value: on a log frequency
/// knob (20 Hz..20 kHz) two tracks at 25 % each sum in knob travel to
/// 50 %, the knob's middle, which is the geometric mean (~632 Hz), not
/// the arithmetic one (10 kHz). A linear control beside it is unchanged.
#[test]
fn automation_sums_in_knob_travel_and_follows_a_log_taper() {
    let track = TrackHandle::new(1);
    let control = |name: &str, min: f32, max: f32| {
        crate::effects::EffectControl::new(
            name.to_string(),
            Arc::new(AtomicF32::new(min)),
            min,
            max,
            min,
        )
    };
    let cutoff = control("Cutoff", 20.0, 20_000.0);
    cutoff.range.set_taper(crate::taper::Taper::Log);
    let amount = control("Amount", 0.0, 200.0);
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        vec![cutoff.clone(), amount.clone()],
        Box::new(crate::effects::NoopEffect),
        None,
    );
    let slot_id = slot.id;
    track.effects.edit(|slots| slots.push(slot));

    let flat = |index: usize, value: f32| crate::automation::PlacedAutomationTrack {
        target: Some(crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
            index,
        )),
        clips: vec![crate::automation::PlacedAutomationClip {
            origin_beats: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
            start_beats: 0.0,
            length_beats: 4.0,
            points: [0.0, 4.0]
                .into_iter()
                .enumerate()
                .map(|(id, time_beats)| crate::automation::AutomationPoint {
                    id: id as u64,
                    time_beats,
                    value,
                    tension: 0.0,
                })
                .collect(),
        }],
    };
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(vec![flat(0, 25.0), flat(0, 25.0), flat(1, 50.0)]);
    harness.render_block();

    let geometric_mean = (20.0f32 * 20_000.0).sqrt();
    assert!(
        (cutoff.value.get() - geometric_mean).abs() < 0.5,
        "50 % of a log knob's travel is {geometric_mean} Hz, got {}",
        cutoff.value.get()
    );
    assert_eq!(amount.value.get(), 100.0, "a linear control stays linear");
}

#[test]
fn metronome_click_decays_to_near_silence_by_its_own_end() {
    let mut click = Metronome::new();
    click.trigger(false, 48_000);
    assert_eq!(click.remaining, click.total);
    let mut peak = 0.0f32;
    let mut last = 0.0f32;
    for _ in 0..click.total {
        last = click.next_sample(48_000);
        peak = peak.max(last.abs());
    }
    // A sine starting at phase 0 begins at a zero-crossing, not a
    // peak (no discontinuous jump at onset) -- the real amplitude
    // check is that it reaches close to full scale early on (a touch
    // under, since the decay is already acting during the ramp-up to
    // the sine's own first peak), then decays from there.
    assert!(
        peak > 0.8 * METRONOME_GAIN,
        "expected the click to reach close to its full gain, got peak {peak}"
    );
    assert!(
        last.abs() < 0.05,
        "expected the click to have decayed to near-silence by its own end, got {last}"
    );
    assert_eq!(click.remaining, 0, "the click must report itself finished");
    assert_eq!(click.next_sample(48_000), 0.0, "silent once finished");
}

#[test]
fn metronome_accent_and_regular_beats_use_different_frequencies() {
    let mut click = Metronome::new();
    click.trigger(true, 48_000);
    assert_eq!(click.freq_hz, METRONOME_ACCENT_HZ);
    click.trigger(false, 48_000);
    assert_eq!(click.freq_hz, METRONOME_REGULAR_HZ);
    assert_ne!(METRONOME_ACCENT_HZ, METRONOME_REGULAR_HZ);
}

#[test]
fn metronome_stays_silent_while_playing_if_not_enabled() {
    let harness = MixHarness::new(Vec::new());
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(false, Ordering::Relaxed);
    let output = harness.render_block();
    assert!(
        output.iter().all(|&s| s == 0.0),
        "no click should sound with the metronome toggle off"
    );
}

#[test]
fn metronome_clicks_on_the_downbeat_when_enabled_and_playing() {
    let harness = MixHarness::new(Vec::new());
    harness.playing.store(true, Ordering::Relaxed);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    // The playhead starts at sample 0, exactly the downbeat: the very
    // first block must contain an audible click.
    let output = harness.render_block();
    assert!(
        output.iter().any(|&s| s.abs() > 0.05),
        "expected an audible click right at the downbeat"
    );
}

#[test]
fn count_in_clicks_without_advancing_the_playhead_or_flipping_playing() {
    let harness = MixHarness::new(Vec::new());
    // `AudioEngine::start_count_in`'s own arithmetic, inlined: one
    // 4/4 bar at 120 BPM, 48kHz.
    harness.time_sig_num.store(4, Ordering::Relaxed);
    harness.tempo_bpm.set(120f32);
    let bar_samples = beats_to_sample(4.0, 120.0, 48_000.0) as u32;
    harness
        .count_in_target_samples
        .store(bar_samples, Ordering::Relaxed);

    let mut heard_a_click = false;
    let mut blocks_rendered = 0;
    while harness.count_in_target_samples.load(Ordering::Relaxed) > 0 {
        let output = harness.render_block();
        if output.iter().any(|&s| s.abs() > 0.05) {
            heard_a_click = true;
        }
        assert!(
                !harness.playing.load(Ordering::Relaxed),
                "a count-in must never flip `playing` itself -- only the GUI does, once it sees `take_count_in_finished`"
            );
        assert_eq!(
            harness.playhead_samples.load(Ordering::Relaxed),
            0,
            "the playhead must not advance during a count-in"
        );
        blocks_rendered += 1;
        assert!(blocks_rendered < 1000, "count-in never finished");
    }
    assert!(
        heard_a_click,
        "expected at least one audible click during the count-in"
    );
    assert!(
        harness.count_in_finished.load(Ordering::Relaxed),
        "the finished flag must be set once the bar completes"
    );
}

/// Step 5.3: live events reach the instrument at the offsets their
/// arrival times give, notes and controllers alike.
#[test]
fn live_events_reach_the_instrument_at_their_arrival_offsets() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(OffsetTrackingInstrument {
        events: events.clone(),
    })));
    let prev = 5_000_000_000;
    let ms = 1_000_000;
    track.live_events.push_at(
        crate::live_events::LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        },
        prev + 2 * ms,
        crate::live_events::LiveSource::NONE,
    );
    track.live_events.push_at(
        crate::live_events::LiveEvent::NoteOff {
            note: 60,
            channel: 0,
        },
        prev + 7 * ms,
        crate::live_events::LiveSource::NONE,
    );
    let timing = crate::live_events::LiveTiming {
        prev_block_start_ns: prev,
        sample_rate: 48_000,
        frames: 512,
    };
    let mut slot = track.instrument.lock_for_test();
    track.drain_live_events(
        slot.as_mut().unwrap().as_mut(),
        &timing,
        &crate::live_events::BlockCapture::NONE,
    );
    drop(slot);
    assert_eq!(
        *events.lock_ignore_poison(),
        vec![(60, true, 96), (60, false, 336)]
    );
}

/// Step 5.1: after `reactivate_instrument(44_100)` a plugin activated
/// at 48 kHz really runs at 44.1 kHz. The Sampler's default tone is a
/// 440 Hz sine recorded at 48 kHz; rendered at the session rate it
/// stays 440 Hz, so the same number of output frames holds 48/44.1
/// times as many cycles once the plugin knows the new rate.
#[test]
fn a_reactivated_plugin_runs_at_the_new_sample_rate() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins/slimphonic_sampler/sampler.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Sampler");
    let crossings = |track: &TrackHandle, rate: u32| {
        track.note_on(60, 127);
        let mut out = vec![0.0f32; 9_600 * 2];
        for block in out.chunks_mut(512 * 2) {
            track.render_for_test(block, 2, rate, 1.0, 1.0);
        }
        track.note_off(60);
        let mut silence = vec![0.0f32; 48_000 * 2];
        track.render_for_test(&mut silence, 2, rate, 1.0, 1.0);
        out.chunks(2)
            .skip(100)
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|w| (w[0][0] < 0.0) != (w[1][0] < 0.0))
            .count() as f64
    };
    let track = TrackHandle::new(1);
    let (sampler, _) = crate::clap_host::instantiate_instrument(&info, 48_000, 512).expect("loads");
    track.set_instrument(Some(sampler));
    let at_48k = crossings(&track, 48_000);
    assert!(track.reactivate_instrument(44_100));
    let at_44k = crossings(&track, 44_100);
    let ratio = at_44k / at_48k;
    assert!(
        (ratio - 48_000.0 / 44_100.0).abs() < 0.02,
        "{at_48k} crossings at 48 kHz, {at_44k} after switching to 44.1 kHz"
    );
}

/// Step 4.2: with every buffer pre-sized, not even the *first* block
/// (a full `MAX_BLOCK_FRAMES` one, with notes, a route into a bus,
/// track automation and a live input) allocates or frees, and neither
/// does the block after a track is removed.
#[test]
fn mix_callback_does_not_allocate_or_free_on_first_block() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_routes_to_master(true);
    source.set_input(Some(Arc::new(ToneCapture { level: 0.1 })));
    source.set_midi_notes(
        (0..8)
            .map(|k| PlacedMidiNote {
                note: 60 + k,
                start_beat: k as f32 * 0.02,
                length_beats: 0.05,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
            })
            .collect(),
    );
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(true);
    source.set_route_targets(vec![(bus.clone(), 80.0)]);
    let spare = TrackHandle::new(3);
    spare.set_instrument(Some(Box::new(ConstantInstrument)));
    spare.set_routes_to_master(true);
    let harness = MixHarness::new(vec![source.clone(), bus.clone(), spare.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(vec![crate::automation::PlacedAutomationTrack {
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(2),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 16.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value: 20.0,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 16.0,
                        value: 90.0,
                        tension: 0.3,
                    },
                ]
                .into(),
            }],
        }]);
    let mut scratch = BlockScratch::new(crate::effects::MAX_BLOCK_FRAMES);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };

    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(counts(), before, "(allocations, frees) in the first block");
    assert!(
        scratch.output.iter().any(|&s| s != 0.0),
        "the block had audio"
    );

    let mut kept = harness.published_tracks();
    kept.retain(|t| !Arc::ptr_eq(t, &spare));
    harness.publish_tracks(kept);
    let before = counts();
    harness.render_into(&mut scratch);
    assert_eq!(
        counts(),
        before,
        "(allocations, frees) after removing a track"
    );
    harness.collect_retired();
}

/// Step 4.1: a callback longer than `MAX_BLOCK_FRAMES` is rendered
/// in blocks that each fit, every frame gets signal, and the playhead
/// advances by the whole callback.
#[test]
fn a_callback_longer_than_max_block_frames_renders_in_blocks() {
    let track = TrackHandle::new(1);
    track.set_instrument(Some(Box::new(ConstantInstrument)));
    track.set_input_gain(100.0);
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(1000.0f32);
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let frames = max * 2 + 1000;
    let mut output = vec![0.0f32; frames * 2];
    // Sized like the real callback's state, for at most one block.
    let mut scratch = BlockScratch::new(max);
    let mut block_frames = Vec::new();
    let panicked = render_in_blocks(&mut output, 2, &mut 0, |block| {
        block_frames.push(block.len() / 2);
        harness.mix_block(block, &mut scratch);
    });
    assert_eq!(panicked, 0);
    assert_eq!(block_frames, vec![max, max, 1000]);
    assert!(
        output.chunks(2).all(|f| f[0] != 0.0 && f[1] != 0.0),
        "every frame carries the instrument"
    );
    assert_eq!(
        harness.playhead_samples.load(Ordering::Relaxed),
        frames as u64
    );
}

/// A panicking block is silenced on its own; the blocks around it
/// still render.
#[test]
fn a_panicking_block_is_silenced_without_the_rest_of_the_callback() {
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let mut output = vec![0.0f32; (max * 2 + 10) * 2];
    let mut calls = 0;
    let mut consecutive = 0;
    let panicked = render_in_blocks(&mut output, 2, &mut consecutive, |block| {
        calls += 1;
        block.fill(1.0);
        if calls == 2 {
            panic!("a block panics");
        }
    });
    assert_eq!(panicked, 1);
    assert!(output[..max * 2].iter().all(|&s| s == 1.0));
    assert!(output[max * 2..max * 4].iter().all(|&s| s == 0.0));
    assert!(output[max * 4..].iter().all(|&s| s == 1.0));
    assert_eq!(consecutive, 0, "the chunk after the panic rendered");
}

/// Step 4.3: panicking chunks are counted in a row across callbacks,
/// so a callback of several chunks that all panic still reaches the
/// rebuild threshold, and any chunk that renders resets the count.
#[test]
fn consecutive_panics_count_chunks_across_callbacks() {
    let max = crate::effects::MAX_BLOCK_FRAMES;
    let mut consecutive = 0;
    // Three callbacks of three chunks each, all panicking.
    for _ in 0..3 {
        let mut output = vec![0.0f32; max * 3 * 2];
        let panicked = render_in_blocks(&mut output, 2, &mut consecutive, |_| panic!("always"));
        assert_eq!(panicked, 3);
    }
    assert_eq!(consecutive, 9);
    assert!(consecutive >= REBUILD_AFTER_CONSECUTIVE_PANICS);
    // One good chunk resets it.
    let mut output = vec![0.0f32; 16];
    render_in_blocks(&mut output, 2, &mut consecutive, |_| {});
    assert_eq!(consecutive, 0);
}

/// Step 2.19's proof. For 2 s another thread publishes notes, routes,
/// automation and an input binding and collects retirees as fast as it
/// can, while this thread renders: rendering neither allocates nor
/// frees, and once the publisher stops, its last values are the ones
/// the audio side uses.
#[test]
fn publishing_while_rendering_never_allocates_on_the_audio_thread_and_every_change_lands() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_routes_to_master(true);
    let bus = TrackHandle::new(2);
    bus.set_routes_to_master(true);
    let notes_for = |i: u64| -> Vec<PlacedMidiNote> {
        (0..4)
            .map(|k| PlacedMidiNote {
                note: 48 + ((i + k) % 24) as u8,
                start_beat: k as f32 * 0.5,
                length_beats: 0.25,
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
            })
            .collect()
    };
    let automation_for = |i: u64| {
        let value = (i % 100) as f32;
        vec![crate::automation::PlacedAutomationTrack {
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(2),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 8.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 8.0,
                        value,
                        tension: 0.0,
                    },
                ]
                .into(),
            }],
        }]
    };
    let capture: Arc<dyn crate::audio_input::InputCapture> = Arc::new(ToneCapture { level: 0.1 });
    let harness = MixHarness::new(vec![source.clone(), bus.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.song_end_beats.set(8.0f32);

    // Warm-up, with every published shape present, so every scratch
    // buffer the real callback keeps has grown.
    let mut scratch = BlockScratch::new(256);
    for i in 0..200 {
        source.set_midi_notes(notes_for(i));
        source.set_route_targets(vec![(bus.clone(), 50.0)]);
        harness.commit_routes();
        harness.automation_tracks.publish(automation_for(i));
        source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
        harness.render_into(&mut scratch);
        harness.collect_retired();
    }

    // Both sides run until each has done `ROUNDS`, or for at most 2 s on
    // a loaded machine.
    const ROUNDS: u64 = 2_000;
    let stop = AtomicBool::new(false);
    let published = AtomicU64::new(0);
    let (last, allocs, deallocs, blocks) = std::thread::scope(|scope| {
        let publisher = scope.spawn(|| {
            let mut i = 0u64;
            while !stop.load(Ordering::Relaxed) {
                i += 1;
                source.set_midi_notes(notes_for(i));
                source.set_route_targets(vec![(bus.clone(), (i % 100) as f32)]);
                harness.commit_routes();
                harness.automation_tracks.publish(automation_for(i));
                source.set_input(i.is_multiple_of(2).then(|| capture.clone()));
                harness.collect_retired();
                published.store(i, Ordering::Relaxed);
            }
            i
        });
        let allocs_before = alloc_counter::thread_alloc_count();
        let deallocs_before = alloc_counter::thread_free_count();
        let start = std::time::Instant::now();
        let mut blocks = 0u64;
        while start.elapsed() < std::time::Duration::from_secs(2)
            && (blocks < ROUNDS || published.load(Ordering::Relaxed) < ROUNDS)
        {
            harness.render_into(&mut scratch);
            blocks += 1;
        }
        let allocs = alloc_counter::thread_alloc_count() - allocs_before;
        let deallocs = alloc_counter::thread_free_count() - deallocs_before;
        stop.store(true, Ordering::Relaxed);
        (
            publisher.join().expect("publisher"),
            allocs,
            deallocs,
            blocks,
        )
    });
    assert_eq!(allocs, 0, "rendering allocated while values were published");
    assert_eq!(deallocs, 0, "rendering freed while values were published");
    assert!(blocks > 100 && last > 100, "both sides really ran");

    // The publisher's last frame, then a block to install it.
    harness.collect_retired();
    harness.render_into(&mut scratch);
    assert_eq!(
        source.midi_notes.current().unwrap().notes(),
        notes_for(last)
    );
    let graph = harness.tracks.current().unwrap();
    assert!(Arc::ptr_eq(&graph.tracks[1], &bus));
    assert_eq!(graph.routes[0].to_tracks, vec![(1, (last % 100) as f32)]);
    drop(graph);
    assert_eq!(
        **harness.automation_tracks.current().unwrap(),
        automation_for(last)
    );
    assert_eq!(
        source.input.current().unwrap().is_some(),
        last.is_multiple_of(2)
    );
    // No lost blocks. (`overrun_blocks` is wall-clock timing, which a
    // loaded test machine can trip; it isn't what this proves.)
    assert_eq!(counter(&harness, "lost_instrument_lock"), 0);
    assert_eq!(counter(&harness, "lost_effect_lock"), 0);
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
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(dir)
            .join(file);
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

#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback() {
    let tracks = bench_song_tracks(TrackHandle::new);
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    let mut scratch = BlockScratch::new(256);
    for _ in 0..200 {
        harness.render_into(&mut scratch);
    }
    const BATCH: usize = 1000;
    let mut per_block: Vec<f64> = (0..7)
        .map(|_| {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                harness.render_into(&mut scratch);
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
        })
        .collect();
    per_block.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] mix_callback, 8 TriadicSynth tracks + 1 Reverb: {:.2} µs per 256-frame block \
             (median of 7 x {BATCH}); lost blocks: {:?}",
        per_block[3],
        harness.dropouts.snapshot()
    );
}

/// `bench_mix_callback` with the cause log off and on, in batches that
/// alternate within one process (the machine's clocks swing between runs):
/// the log's cost per 256-frame block is the difference of the medians.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_cost_log() {
    let tracks = bench_song_tracks(TrackHandle::new);
    let mut harness = MixHarness::new(tracks);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("slimphonic-cost-bench-{}.csv", std::process::id()));
    let log = Arc::new(cost_log::CostLog::open(&path, 64, 1 << 17, false).unwrap());
    let mut scratch = BlockScratch::new(256);
    const BATCH: usize = 1000;
    let mut batch = |harness: &mut MixHarness, on: bool| {
        harness.shared.cost_log = on.then(|| log.clone());
        scratch.callback.phases = on.then(PhaseTimes::default);
        let start = std::time::Instant::now();
        for _ in 0..BATCH {
            scratch.callback.cost.begin_callback(0);
            harness.render_into(&mut scratch);
        }
        let per_block = start.elapsed().as_secs_f64() * 1e6 / BATCH as f64;
        log.drain_now().unwrap();
        per_block
    };
    for _ in 0..2 {
        batch(&mut harness, false);
        batch(&mut harness, true);
    }
    let (mut off, mut on) = (Vec::new(), Vec::new());
    for _ in 0..9 {
        off.push(batch(&mut harness, false));
        on.push(batch(&mut harness, true));
    }
    off.sort_by(|a, b| a.total_cmp(b));
    on.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] mix_callback cost log, 8 TriadicSynth tracks + 1 Reverb: off {:.2} µs, on {:.2} µs \
         per 256-frame block (median of 9 interleaved x {BATCH}); ring drops: {}",
        off[4],
        on[4],
        harness.dropouts.snapshot().iter().find(|(n, _)| *n == "cost_log_dropped").unwrap().1
    );
}

/// `bench_mix_callback_overhead`'s song: 32 trivial tracks, 24 of them via 8
/// buses, 8 volume-automated, looping.
fn overhead_harness() -> MixHarness {
    let buses: Vec<Arc<TrackHandle>> = (100..108)
        .map(|id| {
            let bus = TrackHandle::new(id);
            bus.set_routes_to_master(true);
            bus
        })
        .collect();
    let mut tracks: Vec<Arc<TrackHandle>> = (0..32)
        .map(|id| {
            let track = TrackHandle::new(id);
            track.set_instrument(Some(Box::new(ConstantInstrument)));
            track.set_output_gain(10.0);
            if id < 24 {
                track.set_route_targets(vec![(buses[id as usize % 8].clone(), 100.0)]);
                track.set_routes_to_master(id % 3 == 0);
            } else {
                track.set_routes_to_master(true);
            }
            track
        })
        .collect();
    tracks.extend(buses);
    let harness = MixHarness::new(tracks);
    harness
        .automation_tracks
        .publish((0..8).map(|id| volume_automation(id, 50.0)).collect());
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

/// Offline CPU benchmark of `mix_callback`'s own work, run by hand like
/// `bench_mix_callback`: 32 tracks with a trivial instrument (so the
/// mixer, not a plugin, dominates), 24 routed through 8 buses with a
/// fan-out to master, 8 of them volume-automated, playing a looping
/// song. Prints µs per 256-frame block, the median of several batches.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_overhead() {
    let harness = overhead_harness();
    let mut scratch = BlockScratch::new(256);
    for _ in 0..500 {
        harness.render_into(&mut scratch);
    }
    const BATCH: usize = 500;
    let mut per_block: Vec<f64> = (0..7)
        .map(|_| {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                harness.render_into(&mut scratch);
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
        })
        .collect();
    per_block.sort_by(|a, b| a.total_cmp(b));
    println!(
        "[bench] mix_callback overhead, 32 trivial tracks via 8 buses: {:.2} µs per 256-frame \
         block (median of 7 x {BATCH})",
        per_block[3]
    );
}

/// The p99 of a parked worker's wake-up at a 256-frame cadence, ns, from
/// `thread_pool::tests::bench_worker_wake_latency` (release, balanced power
/// profile, ordinary non-real-time threads, 2026-10-26).
const BENCH_WAKE_P99_NS: u64 = 349_801;

/// A bundled plugin's first entry, as `bench_song_tracks` loads them.
fn bundled_plugin(dir: &str, file: &str) -> crate::clap_host::ClapPluginInfo {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("plugins")
        .join(dir)
        .join(file);
    crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{file} loads"))
}

/// A bundled effect in a slot, optionally keyed by `sidechain_source`.
fn bundled_effect_slot(
    dir: &str,
    file: &str,
    name: &str,
    sidechain_source: Option<u64>,
) -> Arc<crate::effects::EffectSlot> {
    let info = bundled_plugin(dir, file);
    let (effect, controls) =
        crate::clap_host::instantiate(&info, 48_000, 256).expect("the effect loads");
    let source = crate::plugin_source::PluginSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    let slot = crate::effects::EffectSlot::new(name.into(), source, controls, effect, None);
    slot.set_sidechain_source(sidechain_source);
    slot
}

/// Deterministic noise in -0.5..0.5 from `rng`.
fn bench_noise(rng: &mut graph_fixture::Rng, len: usize) -> Vec<f32> {
    (0..len)
        .map(|_| (rng.next() & 0xFFFF) as f32 / 65_536.0 - 0.5)
        .collect()
}

/// `bench_realistic_song`: 16 tracks, ids 1-16. Sources: 6 Triadic synths
/// (1-6), 4 Samplers (7-10), 3 Drum Kits (11-13). Buses: 14 Reverb, fed by
/// Triadic 1-4; 15 Compressor, keyed by Drum Kit 1 (id 11) and fed by
/// Triadic 5-6 and the Samplers; 16 parametric EQ, fed by the Drum Kits.
/// Every bus goes to Master; sources go only to their bus.
fn bench_realistic_tracks() -> Vec<Arc<TrackHandle>> {
    use crate::clap_host::{self, ClapInstrument};
    let mut rng = graph_fixture::Rng::new(2026);
    let synth = bundled_plugin("slimphonic_triadic_synth", "triadic_synth.clap");
    let sampler = bundled_plugin("slimphonic_sampler", "sampler.clap");
    let kit = bundled_plugin("slimphonic_drumkit", "drumkit.clap");
    let smoke: Vec<PlacedMidiNote> = crate::app_smoke::smoke_clip(1)
        .notes
        .iter()
        .map(|n| PlacedMidiNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: 64,
            expressions: Default::default(),
        })
        .collect();
    // The smoke clip, shifted by up to an octave down per track.
    let melody = |rng: &mut graph_fixture::Rng| -> Vec<PlacedMidiNote> {
        let shift = rng.below(13) as u8;
        smoke
            .iter()
            .map(|n| PlacedMidiNote {
                note: n.note.saturating_sub(shift),
                ..*n
            })
            .collect()
    };
    // Kick on 1 and 3, snare on 2 and 4, a hat on most sixteenths.
    let drums = |rng: &mut graph_fixture::Rng| -> Vec<PlacedMidiNote> {
        let mut notes = Vec::new();
        for step in 0..32u32 {
            let mut hit = |note: u8, velocity: u8| {
                notes.push(PlacedMidiNote {
                    note,
                    start_beat: step as f32 * 0.25,
                    length_beats: 0.1,
                    velocity,
                    release_velocity: 64,
                    expressions: Default::default(),
                });
            };
            if step % 8 == 0 {
                hit(36, 110);
            } else if step % 8 == 4 {
                hit(37, 100);
            }
            if rng.chance(7, 8) {
                hit(38, 70 + rng.below(40) as u8);
            }
        }
        notes
    };
    let dir = std::env::temp_dir().join(format!("slim_bench_realistic_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut tracks: Vec<Arc<TrackHandle>> = Vec::new();
    for id in 1..=13u64 {
        let track = TrackHandle::new(id);
        track.set_output_gain(80.0);
        track.set_routes_to_master(false);
        let notes = match id {
            1..=6 => {
                let (instrument, _) =
                    clap_host::instantiate_instrument(&synth, 48_000, 256).expect("synth loads");
                track.set_instrument(Some(instrument));
                melody(&mut rng)
            }
            7..=10 => {
                let (mut instrument, controls) =
                    clap_host::instantiate_instrument(&sampler, 48_000, 256)
                        .expect("sampler loads");
                controls
                    .iter()
                    .find(|c| c.has_name("Envelope"))
                    .expect("an Envelope switch")
                    .value
                    .set(1.0);
                let frames = 48_000 * 10;
                let buffer = AudioBuffer {
                    samples: bench_noise(&mut rng, frames * 2),
                    frames,
                };
                let loaded = instrument
                    .as_any_mut()
                    .downcast_mut::<ClapInstrument>()
                    .and_then(|s| s.main_thread_mut())
                    .map(|main| main.load_sample(&buffer));
                assert_eq!(loaded, Some(true), "the sample loads");
                track.set_instrument(Some(instrument));
                melody(&mut rng)
            }
            _ => {
                let (mut instrument, _) =
                    clap_host::instantiate_instrument(&kit, 48_000, 256).expect("kit loads");
                let main = instrument
                    .as_any_mut()
                    .downcast_mut::<ClapInstrument>()
                    .and_then(|k| k.main_thread_mut())
                    .expect("the kit's main-thread half");
                // Kick, snare, hat: a decaying 70 Hz tone and two noise bursts.
                let burst = bench_noise(&mut rng, 24_000);
                let pads: [Vec<f32>; 3] = [
                    (0..24_000)
                        .map(|i| {
                            let t = i as f32 / 48_000.0;
                            (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.15).exp()
                        })
                        .collect(),
                    burst
                        .iter()
                        .enumerate()
                        .map(|(i, s)| s * (-(i as f32) / 6_000.0).exp())
                        .collect(),
                    burst[..4_800]
                        .iter()
                        .enumerate()
                        .map(|(i, s)| s * 0.5 * (-(i as f32) / 900.0).exp())
                        .collect(),
                ];
                for (pad, mono) in pads.iter().enumerate() {
                    let wav = dir.join(format!("kit{id}_pad{pad}.wav"));
                    let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
                    wav_writer::write_wav_f32(&wav, 2, 48_000, &stereo).unwrap();
                    assert!(
                        main.load_drum_pad(pad as u32, &wav.to_string_lossy()),
                        "pad {pad} loads"
                    );
                }
                track.set_instrument(Some(instrument));
                drums(&mut rng)
            }
        };
        track.set_midi_notes(notes);
        tracks.push(track);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let reverb = TrackHandle::new(14);
    reverb.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_reverb",
            "reverb.clap",
            "Reverb",
            None,
        ))
    });
    let compressor = TrackHandle::new(15);
    compressor.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_compressor",
            "compressor.clap",
            "Compressor",
            Some(11),
        ))
    });
    let eq = TrackHandle::new(16);
    eq.effects.edit(|chain| {
        chain.push(bundled_effect_slot(
            "slimphonic_parametric_eq",
            "parametric_eq.clap",
            "EQ",
            None,
        ))
    });
    for (track, bus) in tracks.iter().zip((0..13).map(|i| match i {
        0..=3 => &reverb,
        4..=9 => &compressor,
        _ => &eq,
    })) {
        track.set_route_targets(vec![(bus.clone(), 100.0)]);
    }
    for bus in [&reverb, &compressor, &eq] {
        bus.set_routes_to_master(true);
        bus.set_output_gain(80.0);
    }
    tracks.extend([reverb, compressor, eq]);
    tracks
}

/// `bench_realistic_song`'s harness, playing a looping 8 beats.
fn bench_realistic_song() -> MixHarness {
    let harness = MixHarness::new(bench_realistic_tracks());
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    harness
}

fn median_ns(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

/// Measures `harness`' 256-frame blocks phase by phase and prints what a
/// parallel track graph could win, by list scheduling over the medians.
fn report_phases(name: &str, harness: &MixHarness) {
    use graph_model::*;
    const FRAMES: usize = 256;
    const BLOCKS: usize = 1500;
    let n = harness.tracks.with_published(|graph| graph.tracks.len());
    harness.scratch.lock_ignore_poison().phases = Some(PhaseTimes {
        tracks: vec![0; n],
        ..Default::default()
    });
    for _ in 0..200 {
        harness.render_frames(FRAMES);
    }
    let mut serial_parts: [Vec<u64>; 5] = Default::default();
    let mut per_track: Vec<Vec<u64>> = vec![Vec::new(); n];
    for _ in 0..BLOCKS {
        harness.render_frames(FRAMES);
        let scratch = harness.scratch.lock_ignore_poison();
        let times = scratch.phases.as_ref().expect("timing is on");
        for (part, v) in serial_parts.iter_mut().zip([
            times.begin_block,
            times.plan_routing,
            times.track_automation,
            times.clip_automation,
            times.render_master,
        ]) {
            part.push(v);
        }
        for (samples, &v) in per_track.iter_mut().zip(&times.tracks) {
            samples.push(v);
        }
    }
    let serial: Vec<u64> = serial_parts.iter_mut().map(|v| median_ns(v)).collect();
    let costs: Vec<u64> = per_track.iter_mut().map(|v| median_ns(v)).collect();
    let (edges, ready_at_start) = {
        let scratch = harness.scratch.lock_ignore_poison();
        let routing = &scratch.routing;
        let edges = forward_edges(&routing.order, &routing.combined_edges[..n]);
        let mut has_pred = vec![false; n];
        edges.iter().flatten().for_each(|&t| has_pred[t] = true);
        (edges, has_pred.iter().filter(|p| !**p).count())
    };
    let serial_ns: u64 = serial.iter().sum();
    let tracks_ns: u64 = costs.iter().sum();
    let total_ns = serial_ns + tracks_ns;
    let wake = BENCH_WAKE_P99_NS;
    println!(
        "[bench] phases, {name}: {n} tracks, {FRAMES} frames (median of {BLOCKS} blocks), \
         wake p99 {wake} ns"
    );
    println!(
        "[bench]   serial parts ns: begin_block {}, plan_routing {}, track automation {}, \
         clip automation {}, render_master {} = {serial_ns}",
        serial[0], serial[1], serial[2], serial[3], serial[4]
    );
    println!("[bench]   track ns, in track order: {costs:?} = {tracks_ns}");
    println!(
        "[bench]   serial total {total_ns} ns; critical path {} ns (serial parts + longest \
         chain of tracks); {ready_at_start} tracks ready at block start",
        serial_ns + critical_path_ns(&costs, &edges)
    );
    for workers in [2usize, 4, 6] {
        let modelled = modelled_makespan(&costs, serial_ns, &edges, workers, wake);
        println!(
            "[bench]   {workers} workers: modelled {modelled} ns, speedup {:.2}x",
            total_ns as f64 / modelled as f64
        );
    }
    let budget_ns = (FRAMES as u64 * 1_000_000_000) / 48_000;
    println!(
        "[bench]   decision 16 picks k = {} of 6 (budget {budget_ns} ns, tracks {tracks_ns} ns)",
        parallel::workers_wanted(
            tracks_ns,
            critical_path_ns(&costs, &edges),
            budget_ns,
            wake,
            ready_at_start,
            6
        )
    );
}

/// Off against the graph on, block by block in one process (the machine's
/// clocks swing between runs): the median and p99 wall time of a
/// `frames`-frame block for each mode, and what the formula chose. The
/// graph's pool is private with six simulated real-time workers; the
/// callback thread here is an ordinary thread.
fn report_graph_ab(name: &str, harness: &MixHarness) {
    const BLOCKS: usize = 480;
    harness.scratch.lock_ignore_poison().phases = None;
    let pool = Arc::new(crate::thread_pool::ThreadPool::with_workers(6));
    let _ = harness.graph_hooks.pool.set(pool);
    harness.graph_hooks.set_allow_render(true);
    // (label, cap, forced worker count)
    let modes: [(&str, u32, Option<usize>); 5] = [
        ("off", 0, None),
        ("k=2", 6, Some(2)),
        ("k=4", 6, Some(4)),
        ("k=6", 6, Some(6)),
        ("formula", 6, None),
    ];
    for frames in [64usize, 256] {
        let mut times: Vec<Vec<u64>> = vec![Vec::new(); modes.len()];
        let mut formula_k = 0;
        let mut output = vec![0.0f32; frames * 2];
        let period = std::time::Duration::from_nanos(frames as u64 * 1_000_000_000 / 48_000);
        // Ten blocks per mode in a row, the first two thrown away: the block
        // after a switch pays for the instruments' state moving between cores,
        // which steady playback never does.
        for round in 0..(BLOCKS / 8 + 10) {
            for (m, (_, cap, force)) in modes.iter().enumerate() {
                harness.graph_cap.store(*cap, Ordering::Relaxed);
                harness.graph_hooks.force_k(*force);
                for block in 0..10 {
                    output.fill(0.0);
                    let start = std::time::Instant::now();
                    crate::lock::as_audio_thread(|| {
                        mix_callback(
                            &mut output,
                            2,
                            48_000,
                            &harness.shared,
                            &mut harness.scratch.lock_ignore_poison(),
                        )
                    });
                    let took = start.elapsed();
                    if round >= 10 && block >= 2 {
                        times[m].push(took.as_nanos() as u64);
                    }
                    // A callback comes once per period: the workers really
                    // park in between, so the next wake is a real one.
                    std::thread::sleep(period);
                }
            }
            formula_k = harness.scratch.lock_ignore_poison().graph.workers_now();
        }
        let off_median = median_ns(&mut times[0].clone());
        println!(
            "[bench] graph on/off, {name}, {frames} frames (budget {} ns):",
            { frames as u64 * 1_000_000_000 / 48_000 }
        );
        for ((label, _, _), samples) in modes.iter().zip(&mut times) {
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p99 = samples[samples.len() * 99 / 100];
            println!(
                "[bench]   {label:8} median {median:>9} ns, p99 {p99:>9} ns, \
                 {:.2}x vs off",
                off_median as f64 / median as f64
            );
        }
        println!("[bench]   the formula's last k: {formula_k}");
    }
    harness.graph_cap.store(0, Ordering::Relaxed);
}

/// Where the time of a 256-frame block goes, phase by phase and track by
/// track, and what a parallel track graph could win (a list-scheduling
/// model, `graph_model`), on three songs: `bench_song_tracks`' eight
/// synths, `bench_mix_callback_overhead`'s 32+8 trivial tracks and
/// `bench_realistic_song`'s 16 tracks with three buses:
/// `cargo test --release bench_mix_callback_phases -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_mix_callback_phases() {
    let synths = MixHarness::new(bench_song_tracks(TrackHandle::new));
    synths.song_end_beats.set(8.0f32);
    synths.playing.store(true, Ordering::Relaxed);
    report_phases("8 Triadic synths + 1 Reverb", &synths);
    report_graph_ab("8 Triadic synths + 1 Reverb", &synths);
    let trivial = overhead_harness();
    report_phases("32 trivial tracks via 8 buses", &trivial);
    report_graph_ab("32 trivial tracks via 8 buses", &trivial);
    let realistic = bench_realistic_song();
    report_phases("realistic song (16 tracks, 3 buses)", &realistic);
    report_graph_ab("realistic song (16 tracks, 3 buses)", &realistic);
}

/// One installed third-party CLAP instrument on track `id`, with `preset`
/// loaded through `clap.preset-load` (a file location) and the result
/// printed, playing `notes`. `None`, with the reason printed, when the
/// plugin or the preset file is missing or the preset is refused.
fn heavy_synth_track(
    id: u64,
    plugin: &std::path::Path,
    preset: &std::path::Path,
    notes: Vec<PlacedMidiNote>,
) -> Option<Arc<TrackHandle>> {
    use crate::clap_host::{self, ClapInstrument};
    let name = plugin.file_stem()?.to_string_lossy().into_owned();
    if !preset.exists() {
        println!("[bench]   {name}: no preset at {}", preset.display());
        return None;
    }
    let info = clap_host::plugins_in_file(plugin)
        .ok()?
        .into_iter()
        .next()?;
    let (mut instrument, _) = clap_host::instantiate_instrument(&info, 48_000, 256).ok()?;
    let main = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()?
        .main_thread_mut()?;
    let before = main.save_state();
    let accepted = main.load_preset(&preset.to_string_lossy());
    let mut result = None;
    for _ in 0..400 {
        main.run_requested_main_thread_callback();
        if let Some(r) = main.take_preset_result() {
            result = Some(r);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Vital offers no `clap.preset-load`, but its state is the preset's
    // JSON with a trailing NUL, so the file loads as state.
    let as_state = !accepted
        && preset.extension().is_some_and(|e| e == "vital")
        && std::fs::read(preset)
            .map(|mut bytes| {
                bytes.push(0);
                main.load_state(&bytes)
            })
            .unwrap_or(false);
    // Some plugins apply a preset on their next `process` (Surge XT), so
    // the state is compared after a few rendered blocks, below.
    println!(
        "[bench]   track {id}: {name}, preset {:?}: preset-load accepted {accepted}, \
         result {result:?}, loaded as state {as_state}",
        preset.file_name().unwrap_or_default()
    );
    if !(accepted || as_state) || matches!(result, Some(Err(_))) {
        return None;
    }
    let mut scratch = vec![0.0f32; 512];
    let transport = crate::instrument::TransportInfo::default();
    for _ in 0..8 {
        scratch.fill(0.0);
        crate::lock::as_audio_thread(|| {
            instrument.render(&mut scratch, 2, 48_000, 1.0, 1.0, &transport)
        });
    }
    let main = instrument
        .as_any_mut()
        .downcast_mut::<ClapInstrument>()?
        .main_thread_mut()?;
    println!(
        "[bench]   track {id}: state differs from the init state: {}",
        main.save_state() != before
    );
    let track = TrackHandle::new(id);
    track.set_output_gain(50.0);
    track.set_instrument(Some(instrument));
    track.set_midi_notes(notes);
    Some(track)
}

/// The smoke clip as a three-note chord stack (root, +4, +7), shifted down
/// by `shift` semitones: pad-like polyphony.
fn chord_stack(shift: u8) -> Vec<PlacedMidiNote> {
    crate::app_smoke::smoke_clip(1)
        .notes
        .iter()
        .flat_map(|n| {
            [0u8, 4, 7].map(|up| PlacedMidiNote {
                note: (n.note + up).saturating_sub(shift),
                start_beat: n.start_beat,
                length_beats: n.length_beats,
                velocity: n.velocity,
                release_velocity: 64,
                expressions: Default::default(),
            })
        })
        .collect()
}

/// Bram's heavier scenario: 2 Vital, 2 Surge XT and 2 Six Sines, each on a
/// non-init preset, playing three-note chords straight to Master, phase by
/// phase and with the parallel model (`report_phases`). Needs the three
/// plugins installed (`~/.clap/Vital.clap`, `/usr/lib/clap/Surge XT.clap`,
/// `~/.clap/Six Sines.clap`), Vital's "In The Mix" presets, Surge's factory
/// patches and two Six Sines factory patches in `~/.cache/slimphonic-bench/`;
/// a missing one is skipped and named:
/// `cargo test --release bench_heavy_synths -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_heavy_synths() {
    let home = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let vital = home.join(".clap/Vital.clap");
    let surge = std::path::PathBuf::from("/usr/lib/clap/Surge XT.clap");
    let sines = home.join(".clap/Six Sines.clap");
    let vital_presets = home.join(".local/share/vital/In The Mix/Presets");
    let surge_patches = std::path::PathBuf::from("/usr/share/surge-xt/patches_factory");
    let cache = home.join(".cache/slimphonic-bench");
    let wanted = [
        (1, &vital, vital_presets.join("Analog Pad.vital")),
        (2, &vital, vital_presets.join("Strings Section.vital")),
        (3, &surge, surge_patches.join("Pads/Bell Pad.fxp")),
        (4, &surge, surge_patches.join("Keys/Church.fxp")),
        (5, &sines, cache.join("SixSines-Beauty Grit.sxsnp")),
        (6, &sines, cache.join("SixSines-Afterschool Special.sxsnp")),
    ];
    println!("[bench] heavy synths: loading");
    let tracks: Vec<Arc<TrackHandle>> = wanted
        .iter()
        .filter_map(|(id, plugin, preset)| {
            heavy_synth_track(*id, plugin, preset, chord_stack(*id as u8 * 2))
        })
        .collect();
    if tracks.is_empty() {
        println!("[bench] heavy synths: none loaded, skipping");
        return;
    }
    let harness = MixHarness::new(tracks);
    harness.song_end_beats.set(8.0f32);
    harness.playing.store(true, Ordering::Relaxed);
    report_phases(
        "2 Vital + 2 Surge XT + 2 Six Sines, non-init presets",
        &harness,
    );
    report_graph_ab(
        "2 Vital + 2 Surge XT + 2 Six Sines, non-init presets",
        &harness,
    );
}

/// `SortedNotes::in_segment` never drops a note the full scan would
/// act on: over random, unsorted, overlapping notes (long, zero-length,
/// negative-start) and random segments and tempos, every note that
/// starts in the segment or spans its start is in the slice.
#[test]
fn in_segment_keeps_every_note_the_full_scan_would_consider() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rand = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as f32 / (1u64 << 31) as f32
    };
    for round in 0..200 {
        let notes: Vec<PlacedMidiNote> = (0..(1 + round % 60))
            .map(|_| PlacedMidiNote {
                note: 60,
                start_beat: rand() * 64.0 - 2.0,
                length_beats: match (rand() * 4.0) as u32 {
                    0 => 0.0,
                    1 => rand() * 40.0,
                    _ => rand() * 0.5,
                },
                velocity: 100,
                release_velocity: 64,
                expressions: Default::default(),
            })
            .collect();
        let sorted = SortedNotes::new(notes.clone());
        for _ in 0..50 {
            let tempo = 40.0 + rand() as f64 * 200.0;
            let sr = 48_000.0;
            let seg_start = (rand() as f64 * 70.0 * 60.0 / tempo * sr) as i64 - 4_000;
            let seg_end = seg_start + 1 + (rand() * 1024.0) as i64;
            let slice = sorted.in_segment(seg_start, seg_end, tempo, sr);
            for n in &notes {
                let start = beats_to_sample(n.start_beat as f64, tempo, sr);
                let end = beats_to_sample(n.end_beat(), tempo, sr);
                let onset = start >= seg_start && start < seg_end;
                let spans = start < seg_start && end > seg_start;
                if onset || spans {
                    assert!(
                        slice.contains(n),
                        "{n:?} missing for [{seg_start}, {seg_end}) at {tempo} bpm"
                    );
                }
            }
        }
    }
}

/// Notes published out of order still play in time order.
#[test]
fn unsorted_notes_play_in_order() {
    let (track, calls) = spy_track(1);
    track.set_midi_notes(vec![
        PlacedMidiNote {
            note: 67,
            start_beat: 1.0,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
        PlacedMidiNote {
            note: 64,
            start_beat: 0.5,
            length_beats: 0.1,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        },
    ]);
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..200 {
        harness.render_block();
    }
    let ons: Vec<Spied> = notes_and_resets(&calls)
        .into_iter()
        .filter(|c| matches!(c, Spied::On(_)))
        .collect();
    assert_eq!(ons, vec![Spied::On(60), Spied::On(64), Spied::On(67)]);
}

/// Offline benchmark of the per-block note scan (`schedule_block`),
/// run by hand: `cargo test --release bench_note_scan -- --ignored
/// --nocapture --test-threads=1`. 20 tracks x 5 000 placed notes (four
/// per beat, so the song is 1 250 beats), a 128-frame block walking
/// forward through the song, and a do-nothing instrument, so only the
/// scan itself is timed. Prints µs per block for all 20 tracks.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_note_scan() {
    const TRACKS: u64 = 20;
    const NOTES: usize = 5_000;
    const FRAMES: usize = 128;
    let notes: Vec<PlacedMidiNote> = (0..NOTES)
        .map(|i| PlacedMidiNote {
            note: 36 + (i % 48) as u8,
            start_beat: i as f32 * 0.25,
            length_beats: 0.2,
            velocity: 100,
            release_velocity: 64,
            expressions: Default::default(),
        })
        .collect();
    let tracks: Vec<Arc<TrackHandle>> = (1..=TRACKS)
        .map(|id| {
            let track = TrackHandle::new(id);
            track.set_midi_notes(notes.clone());
            track
        })
        .collect();
    crate::lock::as_audio_thread(|| {
        for track in &tracks {
            track.refresh_published();
        }
        let mut instrument = ConstantInstrument;
        let mut note_offs = Vec::with_capacity(NOTES_RESERVED);
        let mut note_ons = Vec::with_capacity(NOTES_RESERVED);
        let mut base: i64 = 0;
        let mut block = |base: &mut i64| {
            for track in &tracks {
                schedule_block(
                    track,
                    &mut instrument,
                    &mut note_offs,
                    &mut note_ons,
                    *base,
                    FRAMES,
                    None,
                    0,
                    false,
                    None,
                    120.0,
                    48_000.0,
                );
            }
            *base += FRAMES as i64;
        };
        // The previous full scan's per-note work (both conversions, the
        // onset/span tests, `is_note_active`), over every note, as the
        // interleaved reference: the old code can't be built into the
        // same process otherwise.
        let mut full_base: i64 = 0;
        let full_scan = |base: &mut i64| {
            let mut hits = 0usize;
            let seg_end = *base + FRAMES as i64;
            for track in &tracks {
                let notes = track.midi_notes.current().expect("published");
                for n in notes.notes() {
                    let start = beats_to_sample(n.start_beat as f64, 120.0, 48_000.0);
                    let end = beats_to_sample(n.end_beat(), 120.0, 48_000.0);
                    let onset = start >= *base && start < seg_end;
                    let spans = start < *base && end > *base && !track.is_note_active(n.note);
                    hits += (onset || spans) as usize;
                }
            }
            *base += FRAMES as i64;
            std::hint::black_box(hits);
        };
        for _ in 0..200 {
            block(&mut base);
            full_scan(&mut full_base);
        }
        const BATCH: usize = 2_000;
        let mut new_us = Vec::new();
        let mut full_us = Vec::new();
        for _ in 0..7 {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                block(&mut base);
            }
            new_us.push(start.elapsed().as_secs_f64() * 1e6 / BATCH as f64);
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                full_scan(&mut full_base);
            }
            full_us.push(start.elapsed().as_secs_f64() * 1e6 / BATCH as f64);
        }
        new_us.sort_by(|a, b| a.total_cmp(b));
        full_us.sort_by(|a, b| a.total_cmp(b));
        let budget_us = FRAMES as f64 / 48_000.0 * 1e6;
        println!(
            "[bench] note scan, {TRACKS} tracks x {NOTES} notes, µs per {FRAMES}-frame block \
                 (median of 7 x {BATCH}; {budget_us:.0} µs budget): schedule_block {:.2} \
                 ({:.2} %) | full-scan reference {:.2} ({:.2} %)",
            new_us[3],
            new_us[3] / budget_us * 100.0,
            full_us[3],
            full_us[3] / budget_us * 100.0,
        );
    });
}

/// The real path end to end: the bundled Parametric EQ loaded onto a
/// track by the app, an Automation track targeting Band 1 Freq, its clip
/// resolved by the app and applied by the callback. A clip value is knob
/// travel: 50 % is the knob's middle, the geometric mean of 20 Hz..20 kHz
/// (~632 Hz), and 10 % less travel is a tenth of the knob's three decades
/// lower (about one octave), not 2 kHz less.
#[test]
fn automating_the_real_parametric_eq_freq_turns_its_knob() {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
    else {
        eprintln!("skipping: parametric_eq.clap not found");
        return;
    };
    let mut app = crate::SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    let track_idx = app.add_track(crate::InstrumentKind::Bus);
    let track_id = app.tracks[track_idx].id;
    let handle = app.tracks[track_idx].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    let freq_index = slot
        .controls
        .iter()
        .position(|c| c.has_name("Band 1 Freq"))
        .expect("Band 1 Freq");
    let freq = slot.controls[freq_index].clone();

    let auto_idx = app.add_automation_track();
    app.tracks[auto_idx].automation_targets = vec![crate::parameters::ParameterId::PluginParam(
        crate::parameters::ParameterOwner::TrackEffect(track_id, slot.id),
        freq_index,
    )];
    app.add_automation_clip_at(auto_idx, 0.0);
    // A new clip starts where the knob is: its travel, not its value.
    let knob_percent = (freq.value.get() / 20.0).ln() / 1000f32.ln() * 100.0;
    let seeded = app.automation_library[0].points[0].value;
    assert!(
        (seeded - knob_percent).abs() < 0.01,
        "a new clip seeds at the knob's {knob_percent} %, got {seeded} %"
    );

    let harness = MixHarness::new(app.tracks.iter().map(|t| t.track.clone()).collect());
    harness.playing.store(true, Ordering::Relaxed);
    let mut value_at = |percent: f32| {
        for clip in &mut app.automation_library {
            for p in &mut clip.points {
                p.value = percent;
            }
        }
        harness
            .automation_tracks
            .publish(app.resolve_automation_tracks());
        harness.render_block();
        freq.value.get()
    };
    let mid = value_at(50.0);
    let geometric_mean = (20.0f32 * 20_000.0).sqrt();
    assert!(
        (mid - geometric_mean).abs() < 1.0,
        "50 % of the Freq knob is {geometric_mean} Hz, got {mid}"
    );
    let ratio = mid / value_at(40.0);
    assert!(
        (ratio - 1000f32.powf(0.1)).abs() < 0.01,
        "10 % down the knob divides the frequency by 1000^0.1, got {ratio}"
    );
}

/// The instrument side of the same path: the bundled Triadic Synth on an
/// Instrument track, an Automation track on its Filter Cutoff (a
/// frequency knob) and on a Filter Fade In Time (an envelope time knob).
/// Each lands where its knob's travel puts it.
#[test]
fn automating_the_real_triadic_synth_turns_its_knobs() {
    let mut app = crate::SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    let track_idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    let track_id = app.tracks[track_idx].id;
    let controls = match &app.tracks[track_idx].slot {
        crate::InstrumentSlot::Plugin(handle) => handle.controls.clone(),
        _ => {
            eprintln!("skipping: the Triadic Synth didn't load");
            return;
        }
    };
    let index_of = |name: &str| {
        controls
            .iter()
            .position(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("{name}"))
    };
    let targets = [
        (index_of("Filter Cutoff"), crate::taper::Taper::Log),
        (
            index_of("Filter Fade In Time"),
            crate::taper::Taper::AdsrTime,
        ),
    ];
    for (index, _) in targets {
        let auto_idx = app.add_automation_track();
        app.tracks[auto_idx].automation_targets =
            vec![crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::Instrument(track_id),
                index,
            )];
        app.add_automation_clip_at(auto_idx, 0.0);
        // The next clip's editor would otherwise discard this untouched one.
        app.automation_library
            .last_mut()
            .unwrap()
            .discard_if_closed_untouched = None;
    }
    for clip in &mut app.automation_library {
        for p in &mut clip.points {
            p.value = 30.0;
        }
    }
    let harness = MixHarness::new(app.tracks.iter().map(|t| t.track.clone()).collect());
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(app.resolve_automation_tracks());
    harness.render_block();
    for (index, taper) in targets {
        let control = &controls[index];
        let want = taper.value_at(0.3, control.min(), control.max());
        let linear = control.min() + 0.3 * (control.max() - control.min());
        let got = control.value.get();
        assert!(
            (got - want).abs() <= want.abs() * 1e-4,
            "'{}': 30 % of the knob is {want}, got {got} (linear would be {linear})",
            control.name()
        );
    }
}

/// Deleting a Bus and rerouting its source to Master is one publish: the
/// staged reroute is invisible to the audio thread until the track list
/// without the Bus goes out with it, so no block sees the source routed
/// to a Bus that is gone (silent) or to both (doubled).
#[test]
fn a_reroute_and_a_track_removal_reach_the_audio_thread_together() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_pan(50.0);
    let bus = TrackHandle::new(2);
    bus.set_output_gain(37.0);
    bus.set_pan(50.0);
    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_routes_to_master(false);
    let reference = TrackHandle::new(3);
    reference.set_instrument(Some(Box::new(ConstantInstrument)));
    reference.set_output_gain(100.0);
    reference.set_pan(50.0);

    let harness = MixHarness::new(vec![source.clone(), bus.clone()]);
    let through_bus = harness.render_block();
    assert!(energy(&through_bus) > 0.0);

    // Staged only: the audio thread still plays the old graph.
    source.set_route_targets(Vec::new());
    source.set_routes_to_master(true);
    assert_eq!(harness.render_block(), through_bus);

    // The removal publishes the reroute with it.
    harness.publish_tracks(vec![source.clone()]);
    let direct = harness.render_block();
    let expected = MixHarness::new(vec![reference]).render_block();
    assert_eq!(direct, expected, "straight to Master, at full level");
    let graph = harness.tracks.current().unwrap();
    assert_eq!(graph.tracks.len(), 1);
    assert_eq!(graph.routes[0].to_tracks, Vec::new());
    assert_eq!(graph.routes[0].to_master, Some(100.0));
}

mod clip_player_tests;
mod cost_log_tests;
mod engine_backend_tests;
mod frozen_tests;
mod graph_fixture;
mod graph_model;
mod graph_parallel_tests;
mod loop_range_tests;
mod midi_capture_tests;
mod note_alignment_tests;
mod note_expression_tests;
mod note_log_tests;
mod render_tests;
mod sync_latency_tests;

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
    let tap = track.sidechain_tap.read_ignore_poison().clone();
    (track, harness, tap)
}

/// A centered Input pan leaves the signal bit for bit as the input gain
/// alone made it (`signal * gain / 100`).
#[test]
fn a_centered_input_pan_is_bit_identical_to_the_gain_alone() {
    for gain in [100.0f32, 73.0, 37.5, 120.0] {
        let (_, _, tap) = input_stage_tap(ramp_left, ramp_right, gain, crate::DEFAULT_PAN);
        let g = gain / 100.0;
        for (k, frame) in tap.chunks(2).enumerate() {
            assert_eq!(
                frame[0].to_bits(),
                (ramp_left(k) * g).to_bits(),
                "L {k} at {gain}"
            );
            assert_eq!(
                frame[1].to_bits(),
                (ramp_right(k) * g).to_bits(),
                "R {k} at {gain}"
            );
        }
    }
}

/// Input pan and the Mixer's pan are one law ([`pan_law`]); the input
/// stage's is only normalized to unity at the center.
#[test]
fn the_input_pan_law_is_the_mixer_pan_law_normalized_to_the_center() {
    let (center, _) = pan_law(0.5);
    for pan in [0.0f32, 10.0, 25.0, 50.0, 70.0, 100.0] {
        let (l, r) = pan_law(pan / 100.0);
        let (in_l, in_r) = input_stage_gains(100.0, pan);
        assert!((in_l - l / center).abs() < 1e-6, "{pan}");
        assert!((in_r - r / center).abs() < 1e-6, "{pan}");
    }
    assert_eq!(input_stage_gains(80.0, 50.0), (0.8, 0.8));
}

/// Hard left/right: a mono source keeps its power in one channel, a
/// stereo source keeps just that side, as the Mixer's pan does.
#[test]
fn a_hard_input_pan_moves_a_mono_and_a_stereo_source_to_one_side() {
    let root2 = std::f32::consts::SQRT_2;
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    let (_, _, mono_left) = input_stage_tap(half, half, 100.0, 0.0);
    let (_, _, mono_right) = input_stage_tap(half, half, 100.0, 100.0);
    let (_, _, stereo_left) = input_stage_tap(half, quarter, 100.0, 0.0);
    let (_, _, stereo_right) = input_stage_tap(half, quarter, 100.0, 100.0);
    for k in 0..256 {
        let at = |tap: &[f32]| (tap[k * 2], tap[k * 2 + 1]);
        let (l, r) = at(&mono_left);
        assert!(close(l, 0.5 * root2) && r == 0.0, "mono left {l} {r}");
        assert!(
            close(l * l, 0.5 * 0.5 + 0.5 * 0.5),
            "the mono source's power"
        );
        let (l, r) = at(&mono_right);
        assert!(l == 0.0 && close(r, 0.5 * root2), "mono right {l} {r}");
        let (l, r) = at(&stereo_left);
        assert!(close(l, 0.5 * root2) && r == 0.0, "stereo left {l} {r}");
        let (l, r) = at(&stereo_right);
        assert!(l == 0.0 && close(r, 0.25 * root2), "stereo right {l} {r}");
    }
}

/// On a stereo source, Input pan at `p` sounds as the Mixer pan at `p`
/// does: the master output is the same either way.
#[test]
fn input_pan_on_a_stereo_source_matches_the_mixer_pan() {
    let master = |input_pan: f32, mixer_pan: f32| {
        let track = TrackHandle::new(1);
        track.set_instrument(Some(Box::new(StereoSignalInstrument {
            left: half,
            right: quarter,
        })));
        track.set_input_pan(input_pan);
        track.set_pan(mixer_pan);
        MixHarness::new(vec![track]).render_block()
    };
    for pan in [0.0f32, 25.0, 70.0, 100.0] {
        let by_input = master(pan, crate::DEFAULT_PAN);
        let by_mixer = master(crate::DEFAULT_PAN, pan);
        assert!(energy(&by_input) > 0.0);
        for (a, b) in by_input.iter().zip(&by_mixer) {
            assert!((a - b).abs() < 1e-5, "pan {pan}: {a} vs {b}");
        }
    }
}

/// An Input pan move ramps across the next block: no step.
#[test]
fn an_input_pan_move_ramps_across_the_block() {
    let (track, harness, _) = input_stage_tap(half, half, 100.0, crate::DEFAULT_PAN);
    track.set_input_pan(0.0);
    harness.render_block();
    let tap = track.sidechain_tap.read_ignore_poison().clone();
    let right: Vec<f32> = tap.chunks(2).map(|f| f[1]).collect();
    let left: Vec<f32> = tap.chunks(2).map(|f| f[0]).collect();
    let frames = right.len() as f32;
    assert!(
        (right[0] - 0.5).abs() <= 0.5 / frames + 1e-6,
        "starts where it was"
    );
    assert_eq!(*right.last().unwrap(), 0.0, "ends at the new pan");
    assert!((left.last().unwrap() - 0.5 * std::f32::consts::SQRT_2).abs() < 1e-6);
    for pair in right.windows(2) {
        let step = pair[0] - pair[1];
        assert!(step > 0.0 && step <= 0.5 / frames + 1e-6, "no step: {step}");
    }
    for pair in left.windows(2) {
        assert!(pair[1] >= pair[0], "left rises smoothly");
    }
}

/// Input gain and Input pan are automatable track knobs: an automation
/// curve moves them.
#[test]
fn automation_moves_the_input_gain_and_pan_knobs() {
    use crate::parameters::strip;
    let automation = |index: usize, percent: f32| {
        let point = |id, time_beats| crate::automation::AutomationPoint {
            id,
            time_beats,
            value: percent,
            tension: 0.0,
        };
        crate::automation::PlacedAutomationTrack {
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(1),
                index,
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
    };
    let track = TrackHandle::new(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.automation_tracks.publish(vec![
        automation(strip::INPUT_GAIN, 25.0),
        automation(strip::INPUT_PAN, 80.0),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.input_gain() - 0.25 * crate::VOLUME_MAX).abs() < 1e-3);
    assert!((track.input_pan() - 80.0).abs() < 1e-3);
}

/// One impulse (1.0 on both channels) on the first frame it renders.
struct ImpulseInstrument {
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
        if !self.fired {
            output[0] += gain_l;
            output[1] += gain_r;
            self.fired = true;
        }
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

/// A track playing one impulse through a plugin reporting (and delaying
/// by) `latency` frames.
fn impulse_track(id: u64, latency: u32) -> Arc<TrackHandle> {
    let track = TrackHandle::new(id);
    track.set_instrument(Some(Box::new(ImpulseInstrument { fired: false })));
    track.set_output_gain(100.0);
    track.set_pan(50.0);
    if latency > 0 {
        let slot = crate::effects::EffectSlot::new(
            "Latency".to_string(),
            crate::plugin_source::PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            Vec::new(),
            Box::new(LatencyEffect {
                // Interleaved stereo: two samples per frame.
                history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
            }),
            None,
        );
        slot.latency.store(latency, Ordering::Relaxed);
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

/// Plan 1.11: a Group (a Bus with members) sums children whose plugins
/// report different latencies aligned, and its sum reaches Master aligned
/// with a slower track routed there directly, to the frame. Each source
/// plays alone (the others muted) to see where its impulse lands.
#[test]
fn a_groups_children_of_different_latency_reach_master_aligned() {
    let arrival = |audible: u64| {
        let fast = impulse_track(1, 0);
        let slow = impulse_track(2, 64);
        let group = TrackHandle::new(3);
        group.set_output_gain(100.0);
        group.set_pan(50.0);
        let direct = impulse_track(4, 100);
        for child in [&fast, &slow] {
            child.set_route_targets(vec![(group.clone(), 100.0)]);
            child.set_routes_to_master(false);
        }
        for t in [&fast, &slow, &direct] {
            t.set_muted(t.id() != audible);
        }
        let harness = MixHarness::new(vec![fast, slow, group, direct]);
        impulse_frames(&harness.render_block())
    };
    assert_eq!(arrival(1), vec![100], "the child without latency");
    assert_eq!(arrival(2), vec![100], "the child with 64 frames");
    assert_eq!(arrival(4), vec![100], "the direct track, the latest path");
}

/// A plugin reporting 100 000 frames of latency is compensated for only
/// `MAX_COMPENSATION_SAMPLES`, with one warning; the direct track waits
/// exactly that long and nothing overflows.
#[test]
fn an_absurd_reported_latency_is_clamped_with_a_warning() {
    let reported = clamp_plugin_latency(100_000, "Test plugin");
    assert_eq!(reported, MAX_COMPENSATION_SAMPLES as u32);
    let warning = take_latency_clamp_warning().expect("the clamp warns");
    assert!(
        warning.contains("Test plugin") && warning.contains("100000"),
        "{warning}"
    );
    assert!(take_latency_clamp_warning().is_none(), "once");
    assert_eq!(clamp_plugin_latency(500, "x"), 500, "in range is untouched");
    assert!(take_latency_clamp_warning().is_none());

    let slow = impulse_track(1, 100_000);
    for slot in slow.effects.snapshot() {
        slot.latency.store(reported, Ordering::Relaxed);
    }
    let direct = impulse_track(2, 0);
    slow.set_muted(true);
    let harness = MixHarness::new(vec![slow, direct]);
    let frames = MAX_COMPENSATION_SAMPLES + 256;
    assert_eq!(
        impulse_frames(&harness.render_frames(frames)),
        vec![MAX_COMPENSATION_SAMPLES]
    );
}

/// The transport every plugin sees carries the engine's loop (always on,
/// over the song's length without a range) and the recording flag the GUI
/// sets.
#[test]
fn a_block_s_transport_carries_the_loop_and_the_recording_flag() {
    let shared = EngineShared::new(1);
    let mut routing = RoutingScratch::new();
    let first = begin_block(&shared, &mut routing, 48_000, 256, 0).transport;
    assert_eq!(
        (first.loop_start_beats, first.loop_end_beats),
        (
            0.0,
            total_beats(crate::time_signature::TimeSignature::COMMON) as f64
        )
    );
    assert!(!first.recording);

    shared.song_end_beats.set(64.0);
    shared.audio_take.store(true, Ordering::Relaxed);
    let second = begin_block(&shared, &mut routing, 48_000, 256, 0).transport;
    assert_eq!(
        (second.loop_start_beats, second.loop_end_beats),
        (0.0, 64.0)
    );
    assert!(second.recording);

    shared.loop_range.store(8.0, 16.0);
    let third = begin_block(&shared, &mut routing, 48_000, 256, 0).transport;
    assert_eq!((third.loop_start_beats, third.loop_end_beats), (8.0, 16.0));
}

/// Every block carries the monotonic clock at its start (VST3's
/// `systemTime`): set, never going back, and the clock `now_ns` reads.
#[test]
fn a_block_s_transport_carries_the_monotonic_system_time() {
    let shared = EngineShared::new(1);
    let mut routing = RoutingScratch::new();
    let before = crate::live_events::now_ns() as i64;
    let first = begin_block(&shared, &mut routing, 48_000, 256, 0).transport;
    let second = begin_block(&shared, &mut routing, 48_000, 256, 256).transport;
    let after = crate::live_events::now_ns() as i64;
    assert!(before > 0);
    assert!(
        before <= first.system_time_ns,
        "{before} {}",
        first.system_time_ns
    );
    assert!(first.system_time_ns <= second.system_time_ns);
    assert!(second.system_time_ns <= after);
}

/// The audio thread's live drain flags its events, a scheduled one doesn't.
#[test]
fn the_live_event_drain_marks_events_live() {
    #[derive(Default)]
    struct Seen(Vec<(&'static str, bool)>);
    impl crate::instrument::Instrument for Seen {
        fn note_on(&mut self, _: u8, _: u8) {}
        fn note_off(&mut self, _: u8) {}
        fn note_on_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("on", live));
        }
        fn note_off_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("off", live));
        }
        fn control_change_at(&mut self, _: u8, _: u8, _: u8, _: u32, live: bool) {
            self.0.push(("cc", live));
        }
        fn pitch_bend_at(&mut self, _: u16, _: u8, _: u32, live: bool) {
            self.0.push(("pb", live));
        }
        fn render(
            &mut self,
            _: &mut [f32],
            _: usize,
            _: u32,
            _: f32,
            _: f32,
            _: &crate::instrument::TransportInfo,
        ) {
        }
        fn reset(&mut self) {}
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    use crate::live_events::LiveEvent;
    let handle = TrackHandle::new(1);
    for event in [
        LiveEvent::NoteOn {
            note: 60,
            velocity: 100,
            channel: 0,
        },
        LiveEvent::NoteOff {
            note: 60,
            channel: 0,
        },
        LiveEvent::PitchBend(9000),
        LiveEvent::ControlChange { cc: 1, value: 5 },
    ] {
        handle
            .live_events
            .push_at(event, 1, crate::live_events::LiveSource::NONE);
    }
    let mut seen = Seen::default();
    handle.drain_live_events(
        &mut seen,
        &crate::live_events::LiveTiming::IMMEDIATE,
        &crate::live_events::BlockCapture::NONE,
    );
    assert_eq!(
        seen.0,
        [("on", true), ("off", true), ("pb", true), ("cc", true)]
    );
}

#[test]
fn mix_callback_with_stem_taps_does_not_allocate() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_routes_to_master(true);
    let bus = TrackHandle::new(2);
    bus.set_output_gain(100.0);
    bus.set_routes_to_master(true);
    source.set_route_targets(vec![(bus.clone(), 100.0)]);
    source.set_midi_notes(vec![PlacedMidiNote {
        note: 60,
        start_beat: 0.0,
        length_beats: 4.0,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
    }]);
    let ids = [source.id(), bus.id()];
    let harness = MixHarness::new(vec![source, bus]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render.enter_with_taps(&ids, 4096);
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // warm-up
    harness.render.clear_taps_for_test();

    let before = alloc_counter::thread_alloc_count();
    for _ in 0..4 {
        harness.render_into(&mut scratch);
        harness.render.clear_taps_for_test();
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(
        before, after,
        "a stem tap must not allocate on the audio thread"
    );
    harness.render_into(&mut scratch);
    assert_eq!(
        harness.render.tap_samples(ids[0]).len(),
        scratch.output.len()
    );
    assert!(harness.render.tap_samples(ids[0]).iter().any(|&s| s != 0.0));
    assert_eq!(
        harness.render.tap_samples(ids[1]).len(),
        scratch.output.len()
    );
    harness.collect_retired();
}

/// Scales everything by `gain`, standing in for a Limiter pulling a loud mix
/// down by 12 dB.
struct DuckingEffect {
    gain: f32,
}
impl crate::effects::Effect for DuckingEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer.iter_mut().for_each(|s| *s *= self.gain);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn master_slot(
    effect: Box<dyn crate::effects::Effect>,
    latency: u32,
) -> Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Master test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        effect,
        None,
    );
    slot.latency.store(latency, Ordering::Relaxed);
    slot
}

fn peak_dbfs(output: &[f32]) -> f32 {
    let peak = output.iter().fold(0.0f32, |p, s| p.max(s.abs()));
    20.0 * peak.log10()
}

#[test]
fn the_metronome_peaks_at_minus_six_dbfs_with_and_without_a_master_limiter() {
    for ducked in [false, true] {
        let harness = MixHarness::new(Vec::new());
        if ducked {
            harness
                .master_effects
                .edit(|slots| slots.push(master_slot(Box::new(DuckingEffect { gain: 0.25 }), 0)));
        }
        harness.playing.store(true, Ordering::Relaxed);
        harness.metronome_enabled.store(true, Ordering::Relaxed);
        let peak = peak_dbfs(&harness.render_frames(2048));
        assert!(
            (peak + 6.0).abs() < 0.1,
            "click peak {peak} dBFS (master chain ducking: {ducked})"
        );
    }
}

#[test]
fn the_metronome_click_lands_with_the_music_whatever_the_master_chain_latency() {
    for latency in [0u32, 480] {
        let onset = |metronome: bool| {
            let track = impulse_track(1, 0);
            let harness = MixHarness::new(vec![track.clone()]);
            if latency > 0 {
                harness.master_effects.edit(|slots| {
                    let delay = LatencyEffect {
                        history: std::iter::repeat_n(0.0, 2 * latency as usize).collect(),
                    };
                    slots.push(master_slot(Box::new(delay), latency))
                });
            }
            harness.playing.store(true, Ordering::Relaxed);
            harness
                .metronome_enabled
                .store(metronome, Ordering::Relaxed);
            track.set_muted(metronome);
            let output = harness.render_frames(2048);
            output
                .chunks(2)
                .position(|f| f[0].abs() > 1e-6)
                .expect("something sounds")
        };
        let music = onset(false);
        let click = onset(true);
        assert!(
            music.abs_diff(click) <= 48,
            "master latency {latency}: impulse at {music}, click at {click}"
        );
    }
}

/// What a sidechain effect keyed on `track` would be handed for the block
/// `harness` last rendered (`copy_sidechain_tap`'s zeros when stale).
fn tap_as_read(track: &Arc<TrackHandle>, harness: &MixHarness, frames: usize) -> Vec<f32> {
    let mut scratch = Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2);
    let latency = copy_sidechain_tap(
        std::slice::from_ref(track),
        &[0],
        track.id(),
        harness.last_serial(),
        frames * 2,
        &mut scratch,
        &AtomicU64::new(0),
    );
    assert_eq!(latency, Some(0), "a stale tap still aligns");
    scratch
}

/// A muted source sends silence to the effects keyed on it, from the next
/// block on, not its last block repeated.
#[test]
fn a_muted_sidechain_source_taps_silence_from_the_next_block() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    assert!(tap.iter().any(|v| *v != 0.0));
    track.set_muted(true);
    for _ in 0..2 {
        harness.render_block();
        let muted = tap_as_read(&track, &harness, 256);
        assert_eq!(muted.len(), tap.len());
        assert!(muted.iter().all(|v| *v == 0.0));
    }
}

#[test]
fn unmuting_a_sidechain_source_restores_its_tap() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    track.set_muted(true);
    harness.render_block();
    track.set_muted(false);
    harness.render_block();
    let back = tap_as_read(&track, &harness, 256);
    assert!(back.iter().any(|v| *v != 0.0));
    assert_eq!(back, tap);
}

/// A track whose tap write was busy for one block hands zeros of the
/// block's length, not last block's audio, and the next block is current.
#[test]
fn a_track_skipped_for_one_core_sends_no_stale_sidechain() {
    let (track, harness, tap) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    assert_eq!(tap_as_read(&track, &harness, 256), tap);
    {
        let _busy = track.sidechain_tap.write_ignore_poison();
        harness.render_block();
    }
    let skipped = tap_as_read(&track, &harness, 256);
    assert_eq!(skipped.len(), tap.len());
    assert!(skipped.iter().all(|v| *v == 0.0));
    harness.render_block();
    assert_eq!(tap_as_read(&track, &harness, 256), tap);
}

/// The three buffers are stamped one by one: a busy tap write leaves the
/// output current, a busy output write leaves the tap current.
#[test]
fn a_failed_tap_write_with_a_good_output_write_reads_stale() {
    let (track, harness, _) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    {
        let _busy = track.sidechain_tap.write_ignore_poison();
        harness.render_block();
    }
    let serial = harness.last_serial();
    assert!(track.output.is_current(serial));
    assert!(!track.sidechain_tap.is_current(serial));
    {
        let _busy = track.output.write_ignore_poison();
        harness.render_block();
    }
    let serial = harness.last_serial();
    assert!(!track.output.is_current(serial));
    assert!(track.sidechain_tap.is_current(serial));
}

/// The stale path fills the scratch within its capacity.
#[test]
fn a_stale_sidechain_read_allocates_nothing() {
    let (track, harness, _) = input_stage_tap(half, quarter, 100.0, crate::DEFAULT_PAN);
    track.set_muted(true);
    harness.render_block();
    let mut scratch = Vec::with_capacity(crate::effects::MAX_BLOCK_FRAMES * 2);
    let tracks = [track.clone()];
    let serial = harness.last_serial();
    let misses = AtomicU64::new(0);
    let mut read = || {
        copy_sidechain_tap(&tracks, &[0], 1, serial, 512, &mut scratch, &misses);
    };
    read();
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    read();
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(after, before, "(allocations, frees) of a stale read");
}

/// A source feeding `bus` at `gain`, with a fixed level so nothing clips.
fn level_source(bus: &Arc<TrackHandle>, gain: f32) -> Arc<TrackHandle> {
    let source = TrackHandle::new(0);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_input_gain(100.0);
    source.set_output_gain(20.0);
    source.set_pan(50.0);
    source.set_route_targets(vec![(bus.clone(), gain)]);
    source.set_routes_to_master(false);
    source
}

fn plain_bus() -> Arc<TrackHandle> {
    let bus = TrackHandle::new(0);
    bus.set_input_gain(100.0);
    bus.set_output_gain(100.0);
    bus.set_pan(50.0);
    bus
}

#[test]
fn a_muted_source_feeds_nothing_into_its_bus() {
    let render = |with_muted_source: bool| {
        let bus = plain_bus();
        let mut tracks = vec![level_source(&bus, 100.0)];
        if with_muted_source {
            let muted = level_source(&bus, 100.0);
            muted.set_muted(true);
            tracks.push(muted);
        }
        tracks.push(bus);
        let harness = MixHarness::new(tracks);
        let blocks = [harness.render_block(), harness.render_block()];
        assert_eq!(counter(&harness, "graph_buffer_miss"), 0);
        blocks
    };
    let alone = render(false);
    assert!(energy(&alone[1]) > 0.0);
    assert_eq!(render(true), alone);
}

#[test]
fn a_cycle_source_placed_later_feeds_nothing_this_block() {
    // A <-> B: Kahn's order leaves both as leftovers, so A renders first and
    // B's feed into A has not happened yet; A's feed into B has.
    let both_ways = {
        let a = level_source(&plain_bus(), 100.0);
        let b = level_source(&a, 100.0);
        b.set_routes_to_master(true);
        a.set_routes_to_master(true);
        a.set_route_targets(vec![(b.clone(), 50.0)]);
        b.set_route_targets(vec![(a.clone(), 100.0)]);
        let harness = MixHarness::new(vec![a, b]);
        [harness.render_block(), harness.render_block()]
    };
    let one_way = {
        let b = plain_bus();
        let a = level_source(&b, 50.0);
        a.set_routes_to_master(true);
        let harness = MixHarness::new(vec![a, b.clone()]);
        b.set_routes_to_master(true);
        b.set_instrument(Some(Box::new(ConstantInstrument)));
        b.set_output_gain(20.0);
        [harness.render_block(), harness.render_block()]
    };
    assert!(energy(&one_way[1]) > 0.0);
    assert_eq!(both_ways, one_way);
}

#[test]
fn a_stream_rebuild_publishes_its_worker_context_to_the_global_pool() {
    let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let mut engine = AudioEngine::with_backend(Box::new(backend)).unwrap();
    let first = engine.stream.as_ref().unwrap().worker_context().generation;
    engine.set_buffer_size(Some(256)).unwrap();
    let second = engine.stream.as_ref().unwrap().worker_context().generation;
    assert!(
        second > first,
        "each opened stream carries a newer generation"
    );
    assert!(
        crate::clap_host::global_thread_pool_context_generation() >= second,
        "the rebuild published the new stream's context"
    );
}

/// What the graph costs a light song: 40 trivial tracks at 64 frames, off
/// against on with the formula choosing no worker, interleaved in one process:
/// `cargo test --release bench_graph_overhead -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run by hand with --release -- --ignored --nocapture --test-threads=1"]
fn bench_graph_overhead() {
    let harness = overhead_harness();
    let _ = harness
        .graph_hooks
        .pool
        .set(Arc::new(crate::thread_pool::ThreadPool::with_workers(6)));
    harness.graph_hooks.set_allow_render(true);
    let mut output = vec![0.0f32; 64 * 2];
    let mut run = |cap: u32| {
        harness.graph_cap.store(cap, Ordering::Relaxed);
        let start = std::time::Instant::now();
        for _ in 0..200 {
            output.fill(0.0);
            crate::lock::as_audio_thread(|| {
                mix_callback(
                    &mut output,
                    2,
                    48_000,
                    &harness.shared,
                    &mut harness.scratch.lock_ignore_poison(),
                )
            });
        }
        start.elapsed().as_nanos() as u64 / 200
    };
    let (mut off, mut on) = (Vec::new(), Vec::new());
    for round in 0..60 {
        let a = run(0);
        let b = run(6);
        if round >= 10 {
            off.push(a);
            on.push(b);
        }
    }
    let (off, on) = (median_ns(&mut off), median_ns(&mut on));
    println!(
        "[bench] graph overhead, 40 tracks, 64 frames: off {off} ns, auto(k=0) {on} ns, {:+.1} %",
        (on as f64 / off as f64 - 1.0) * 100.0
    );
}
