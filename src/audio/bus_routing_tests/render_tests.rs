//! Offline renders (`render.rs`) against the same engine played through
//! the fake backend: what a render writes, where it stops, what it trims,
//! and that the device stream comes back.

use super::*;
use crate::audio_backend::fake::{FakeBackend, FakeDriver};

const RATE: u32 = 48_000;
/// One beat at 120 BPM, 48 kHz.
const BEAT: u64 = 24_000;
const BLOCK: usize = 512;
/// The master clip's delay during a render (8x), trimmed off the master file.
const CLIP_LATENCY: u32 = 13;
/// The master clip's delay at the engine's default factor (4x at 48 kHz),
/// in playback.
const PLAYBACK_CLIP_LATENCY: usize = 11;

/// A note event the instrument saw, at its song sample.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NoteEvent {
    sample: u64,
    note: u8,
    on: bool,
}

/// What the instrument logs: every note event and every block's transport.
#[derive(Default)]
struct Log {
    notes: Vec<NoteEvent>,
    blocks: Vec<crate::instrument::TransportInfo>,
}

/// Sounds while a note is held, sample-accurately, with a ramp counting
/// frames since its last reset (so state an earlier pass left would
/// show); after the last note-off its level falls by `decay` per frame (0:
/// at once, 1: never). With `impulse` it sounds only on each note-on's
/// frame.
struct HeldNoteInstrument {
    held: [bool; 128],
    pending: Vec<(u32, u8, bool)>,
    level: f32,
    decay: f32,
    impulse: bool,
    frames_since_reset: u64,
    log: Arc<Mutex<Log>>,
}

impl HeldNoteInstrument {
    fn new(decay: f32, impulse: bool, log: Arc<Mutex<Log>>) -> Self {
        Self {
            held: [false; 128],
            pending: Vec::new(),
            level: 0.0,
            decay,
            impulse,
            frames_since_reset: 0,
            log,
        }
    }
}

impl Instrument for HeldNoteInstrument {
    fn note_on(&mut self, note: u8, _velocity: u8) {
        self.pending.push((0, note, true));
    }
    fn note_off(&mut self, note: u8) {
        self.pending.push((0, note, false));
    }
    fn note_on_at(&mut self, note: u8, _velocity: u8, _ch: u8, offset: u32, _live: bool) {
        self.pending.push((offset, note, true));
    }
    fn note_off_at(&mut self, note: u8, _velocity: u8, _ch: u8, offset: u32, _live: bool) {
        self.pending.push((offset, note, false));
    }
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        _sample_rate: u32,
        _gain_l: f32,
        _gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        self.pending.sort_by_key(|&(offset, _, _)| offset);
        let mut log = self.log.lock_ignore_poison();
        log.blocks.push(*transport);
        let mut next = 0;
        for (frame, out) in output.chunks_mut(out_channels).enumerate() {
            let mut struck = false;
            while let Some(&(offset, note, on)) = self.pending.get(next) {
                if offset as usize > frame {
                    break;
                }
                self.held[note as usize] = on;
                struck |= on;
                log.notes.push(NoteEvent {
                    sample: transport.playhead_samples + frame as u64,
                    note,
                    on,
                });
                next += 1;
            }
            if self.held.iter().any(|&h| h) {
                self.level = 0.5;
            } else {
                self.level *= self.decay;
            }
            let ramp = 0.8 + 0.2 * (self.frames_since_reset % 100) as f32 / 100.0;
            let s = if self.impulse {
                if struck {
                    0.5
                } else {
                    0.0
                }
            } else {
                self.level * ramp
            };
            for o in out.iter_mut() {
                *o += s;
            }
            self.frames_since_reset += 1;
        }
        self.pending.clear();
    }
    fn reset(&mut self) {
        self.held = [false; 128];
        self.pending.clear();
        self.level = 0.0;
        self.frames_since_reset = 0;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Delays its input by `latency` frames, as a lookahead plugin does.
struct DelayEffect {
    line: std::collections::VecDeque<f32>,
    latency: usize,
}

impl DelayEffect {
    fn new(latency: usize) -> Self {
        let mut effect = Self {
            line: Default::default(),
            latency,
        };
        crate::effects::Effect::reset(&mut effect);
        effect
    }
}

impl crate::effects::Effect for DelayEffect {
    fn process(&mut self, buffer: &mut [f32], channels: usize, _sample_rate: u32) {
        for frame in buffer.chunks_mut(channels) {
            for s in frame.iter_mut() {
                self.line.push_back(*s);
                *s = self.line.pop_front().unwrap();
            }
        }
    }
    fn reset(&mut self) {
        self.line = std::iter::repeat_n(0.0, self.latency * 2).collect();
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn effect_slot(
    effect: Box<dyn crate::effects::Effect>,
    latency: usize,
) -> Arc<crate::effects::EffectSlot> {
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        effect,
        None,
    );
    slot.latency.store(latency as u32, Ordering::Relaxed);
    slot
}

fn add_effect(chain: &EffectChain, effect: Box<dyn crate::effects::Effect>, latency: usize) {
    let slot = effect_slot(effect, latency);
    chain.edit(|slots| slots.push(slot));
}

fn add_delay(chain: &EffectChain, latency: usize) {
    add_effect(chain, Box::new(DelayEffect::new(latency)), latency);
}

/// Scales its input: linear.
struct GainEffect(f32);

impl crate::effects::Effect for GainEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer.iter_mut().for_each(|s| *s *= self.0);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Clips hard at `limit`: nonlinear, so a stem through it differs from its
/// share of the summed mix.
struct ClipEffect(f32);

impl crate::effects::Effect for ClipEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer
            .iter_mut()
            .for_each(|s| *s = s.clamp(-self.0, self.0));
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Silences its input wherever the sidechain is above 0.1.
struct DuckEffect;

impl crate::effects::Effect for DuckEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        if let Some(sidechain) = sidechain {
            for (s, c) in buffer.iter_mut().zip(sidechain) {
                if c.abs() > 0.1 {
                    *s = 0.0;
                }
            }
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn fake_engine() -> (AudioEngine, FakeDriver) {
    let (backend, driver) = FakeBackend::new((RATE, RATE), 0);
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    (engine, driver)
}

fn note(note: u8, start_beat: f32, length_beats: f32) -> PlacedMidiNote {
    PlacedMidiNote {
        note,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
    }
}

/// One instrument track playing `notes` straight into master.
fn add_track(
    engine: &AudioEngine,
    notes: Vec<PlacedMidiNote>,
    decay: f32,
    impulse: bool,
) -> (Arc<TrackHandle>, Arc<Mutex<Log>>) {
    let log = Arc::new(Mutex::new(Log::default()));
    // Distinct ids: stems find their track by id.
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let track = engine.add_track(NEXT_ID.fetch_add(1, Ordering::Relaxed));
    track.set_instrument(Some(Box::new(HeldNoteInstrument::new(
        decay,
        impulse,
        log.clone(),
    ))));
    track.set_output_gain(80.0);
    track.set_routes_to_master(true);
    engine.commit_routes();
    track.set_midi_notes(notes);
    (track, log)
}

/// Notes before, across and inside the range `[0.5, 3)` beats, one held
/// across its end.
fn song() -> Vec<PlacedMidiNote> {
    vec![note(60, 0.0, 1.0), note(64, 1.5, 2.0), note(67, 2.25, 0.5)]
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "slimphonic-render-test-{name}-{}",
            std::process::id()
        )))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn job(start_beats: f64, end_beats: f64, tail: TailMode, dir: &TempDir) -> RenderJob {
    RenderJob {
        start_beats,
        end_beats,
        tail,
        temp_dir: dir.0.clone(),
        master: true,
        stems: Vec::new(),
        stems_through_master: false,
        paced_by: None,
    }
}

/// Renders `job` to the end; the file's interleaved samples and what came
/// back.
fn render(engine: &mut AudioEngine, job: RenderJob) -> (Vec<f32>, RenderedAudio, RenderEnd) {
    engine.begin_render(job).expect("the render starts");
    let mut end = engine.wait_render().expect("a render ran");
    assert_eq!(end.stream_error, None);
    let audio = std::mem::replace(&mut end.result, Err(RenderError::Cancelled)).expect("rendered");
    let bytes = std::fs::read(audio.master.as_ref().unwrap()).unwrap();
    let samples = bytes[wav_writer::WAV_HEADER_LEN as usize..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    (samples, audio, end)
}

#[test]
fn a_render_is_bit_identical_to_playing_the_range_from_a_stop() {
    let range_frames = (3 * BEAT - BEAT / 2) as usize;
    let played = {
        let (engine, driver) = fake_engine();
        add_track(&engine, song(), 0.999, false);
        engine.stop_at(0.5);
        engine.panic();
        driver.pump(BLOCK);
        engine.set_playing(true);
        let mut out = Vec::new();
        while out.len() < (range_frames + PLAYBACK_CLIP_LATENCY) * 2 {
            driver.pump(BLOCK);
            out.extend(driver.output());
        }
        // Playback comes out of the clip late; a render trims that off.
        out.drain(..PLAYBACK_CLIP_LATENCY * 2);
        out.truncate(range_frames * 2);
        out
    };
    let (mut engine, driver) = fake_engine();
    let (_, log) = add_track(&engine, song(), 0.999, false);
    let dir = TempDir::new("identical");
    let (rendered, audio, end) = render(&mut engine, job(0.5, 3.0, TailMode::Cut, &dir));
    assert_eq!(audio.frames, range_frames as u64);
    assert_eq!(audio.latency_frames, CLIP_LATENCY);
    assert!(played.iter().any(|&s| s != 0.0));
    let first_diff = rendered.iter().zip(&played).position(|(a, b)| a != b);
    assert!(
        rendered == played,
        "the render differs from playback at {first_diff:?} of {} ({:?} vs {:?})",
        rendered.len(),
        first_diff.map(|i| rendered[i]),
        first_diff.map(|i| played[i])
    );
    assert_eq!(end.lost_blocks(), 0);
    assert!(
        end.dropouts.iter().all(|(_, n)| *n == 0),
        "{:?}",
        end.dropouts
    );
    // Plugins saw a song playing straight through, not a take or a loop.
    let log = log.lock_ignore_poison();
    let playing: Vec<_> = log.blocks.iter().filter(|t| t.playing).collect();
    assert!(playing
        .iter()
        .all(|t| !t.recording && t.loop_start_beats == 0.0 && t.loop_end_beats == 0.0));
    drop(log);
    // The device stream is back, the transport stopped where it was.
    assert!(driver.has_stream() && !engine.is_rendering());
    assert!(driver.pump(BLOCK));
    assert!(!engine.is_playing());
    assert_eq!(engine.playhead_beats(), 0.0);
    audio.remove_files();
    assert!(!dir.0.exists(), "the temporary folder goes with its file");
}

#[test]
fn two_renders_of_the_same_range_are_bit_identical() {
    let (mut engine, driver) = fake_engine();
    let (track, _log) = add_track(&engine, song(), 0.9995, false);
    add_delay(&track.effects, 300);
    add_delay(&engine.master_effects, 64);
    let dir = TempDir::new("twice");
    let (first, audio, _) = render(&mut engine, job(0.5, 3.0, TailMode::RingOut, &dir));
    // Playback in between leaves every plugin and delay line in some state.
    engine.set_playing(true);
    driver.pump_blocks(40, BLOCK);
    engine.stop_at(1.25);
    driver.pump(BLOCK);
    let (second, again, _) = render(&mut engine, job(0.5, 3.0, TailMode::RingOut, &dir));
    assert_eq!(audio.latency_frames, 364 + CLIP_LATENCY);
    assert!(audio.tail_frames() > 0);
    assert_eq!(audio.frames, again.frames);
    assert!(first == second, "the second render differs");
    assert!(driver.pump(BLOCK));
    assert_eq!(engine.playhead_beats(), 1.25, "back where it stopped");
    again.remove_files();
}

#[test]
fn a_render_plays_on_past_the_song_end_and_the_loop_range() {
    let (mut engine, _driver) = fake_engine();
    let (_, log) = add_track(&engine, vec![note(60, 0.0, 0.25)], 0.0, false);
    engine.set_song_end_beats(2.0);
    engine.set_loop_range(0.5, 1.5);
    let dir = TempDir::new("nowrap");
    let (_, audio, _) = render(&mut engine, job(0.0, 4.0, TailMode::Cut, &dir));
    assert_eq!(audio.frames, 4 * BEAT);
    let log = log.lock_ignore_poison();
    let positions: Vec<u64> = log
        .blocks
        .iter()
        .filter(|t| t.playing)
        .map(|t| t.playhead_samples)
        .collect();
    assert!(positions.len() as u64 * BLOCK as u64 >= 4 * BEAT);
    assert!(
        positions.windows(2).all(|w| w[1] == w[0] + BLOCK as u64),
        "the song position never jumps back"
    );
    let onsets = log.notes.iter().filter(|e| e.on).count();
    assert_eq!(onsets, 1, "the note at the song start plays once");
    drop(log);
    audio.remove_files();
}

#[test]
fn a_note_held_across_the_range_end_ends_on_the_end_frame() {
    let (mut engine, _driver) = fake_engine();
    let (_, log) = add_track(&engine, song(), 0.0, false);
    let dir = TempDir::new("noteoff");
    let (samples, audio, _) = render(&mut engine, job(0.5, 3.0, TailMode::RingOut, &dir));
    let end = 3 * BEAT;
    let log = log.lock_ignore_poison();
    let off = log
        .notes
        .iter()
        .find(|e| e.note == 64 && !e.on)
        .expect("note 64 ended");
    assert_eq!(off.sample, end, "on the range's end frame");
    assert!(
        log.notes.iter().all(|e| !e.on || e.sample < end),
        "nothing starts past the end"
    );
    drop(log);
    // Silent at once after the note-off: the tail is empty, and the last
    // frame of the range still sounds.
    assert_eq!(audio.frames, end - BEAT / 2);
    assert!(samples[samples.len() - 1] != 0.0);
    audio.remove_files();
}

#[test]
fn plugin_latency_is_trimmed_off_the_start() {
    let (mut engine, _driver) = fake_engine();
    let (track, _) = add_track(&engine, vec![note(60, 0.0, 0.5)], 0.0, true);
    add_delay(&track.effects, 300);
    add_delay(&engine.master_effects, 100);
    let dir = TempDir::new("latency");
    let (samples, audio, _) = render(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
    assert_eq!(audio.latency_frames, 400 + CLIP_LATENCY);
    assert!(
        samples[0] != 0.0 && samples[1] != 0.0,
        "the impulse is on frame 0"
    );
    assert!(samples[2..].iter().all(|&s| s == 0.0));
    audio.remove_files();
}

#[test]
fn a_clipping_impulse_lands_on_frame_0_of_the_master_file() {
    let (mut engine, _driver) = fake_engine();
    let (track, _) = add_track(&engine, vec![note(60, 0.0, 0.5)], 0.0, true);
    // Loud enough that the master clip's 8x cascade runs, not its bypass.
    track.set_output_gain(400.0);
    let dir = TempDir::new("clip-latency");
    let (samples, audio, _) = render(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
    assert_eq!(audio.latency_frames, CLIP_LATENCY);
    let peak = samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
        .unwrap();
    assert_eq!(peak.0 / 2, 0, "the clipped impulse peaks on frame 0 (left)");
    assert!(
        *peak.1 > 0.5 && *peak.1 <= 1.05,
        "clipped, not bypassed: {}",
        peak.1
    );
    audio.remove_files();
}

#[test]
fn a_ring_out_ends_after_the_last_frame_above_minus_96_dbfs() {
    let (mut engine, _driver) = fake_engine();
    let decay = 0.999f32;
    add_track(&engine, vec![note(60, 0.0, 1.0)], decay, false);
    let dir = TempDir::new("tail");
    let (samples, audio, _) = render(&mut engine, job(0.0, 1.0, TailMode::RingOut, &dir));
    let threshold = 10f32.powf(TAIL_QUIET_DBFS / 20.0);
    // The level starts at 0.5 at most and falls by `decay` per frame.
    let bound = ((threshold / 0.5).ln() / decay.ln()).ceil() as u64;
    assert!(audio.tail_frames() > 0 && audio.tail_frames() <= bound);
    let last = &samples[samples.len() - 2..];
    assert!(last.iter().any(|s| s.abs() > threshold), "{last:?}");
    audio.remove_files();
}

#[test]
fn a_tail_that_never_falls_quiet_stops_at_the_cap() {
    let (mut engine, _driver) = fake_engine();
    add_track(&engine, vec![note(60, 0.0, 1.0)], 1.0, false);
    let dir = TempDir::new("cap");
    let (_, audio, _) = render(&mut engine, job(0.0, 1.0, TailMode::RingOut, &dir));
    assert_eq!(audio.range_frames, BEAT);
    assert_eq!(audio.tail_frames(), (TAIL_CAP_SECONDS * RATE as f64) as u64);
    audio.remove_files();
}

#[test]
fn a_cancelled_render_removes_its_file_and_brings_the_stream_back() {
    let (mut engine, driver) = fake_engine();
    add_track(&engine, song(), 1.0, false);
    engine.seek(2.0);
    driver.pump(BLOCK);
    let dir = TempDir::new("cancel");
    // Twenty minutes: still running when the cancel lands.
    let progress = engine
        .begin_render(job(0.0, 2400.0, TailMode::RingOut, &dir))
        .unwrap();
    assert!(engine.is_rendering());
    assert!(!driver.pump(BLOCK), "the device stream is closed");
    assert_eq!(engine.playhead_beats(), 2.0);
    progress.cancel();
    let end = engine.wait_render().unwrap();
    assert_eq!(end.result.unwrap_err(), RenderError::Cancelled);
    assert_eq!(progress.phase(), RenderPhase::Cancelled);
    assert!(!dir.0.exists(), "the file and its folder are gone");
    assert!(!engine.is_rendering());
    assert!(driver.pump(BLOCK), "the device stream is back");
    assert_eq!(engine.playhead_beats(), 2.0);
}

#[test]
fn recording_blocks_a_render() {
    let (mut engine, driver) = fake_engine();
    engine.set_take_flags(true, false);
    let dir = TempDir::new("recording");
    assert!(engine
        .begin_render(job(0.0, 1.0, TailMode::Cut, &dir))
        .is_err());
    assert!(!engine.is_rendering());
    assert!(!dir.0.exists());
    assert!(driver.pump(BLOCK), "the device stream kept running");
}

#[test]
fn an_empty_range_is_refused() {
    let (mut engine, driver) = fake_engine();
    let dir = TempDir::new("empty");
    for (start, end) in [(1.0, 1.0), (2.0, 1.0), (f64::NAN, 1.0), (-1.0, 1.0)] {
        assert!(engine
            .begin_render(job(start, end, TailMode::Cut, &dir))
            .is_err());
    }
    assert!(driver.pump(BLOCK));
}

#[test]
fn the_stop_offset_is_where_the_stop_beat_falls_in_a_block() {
    assert_eq!(render::stop_offset(0, 512, 1000), None);
    assert_eq!(render::stop_offset(512, 512, 1000), Some(488));
    assert_eq!(render::stop_offset(1000, 512, 1000), Some(0));
    assert_eq!(render::stop_offset(4096, 512, 1000), Some(0));
    assert_eq!(
        render::stop_offset(488, 512, 1000),
        None,
        "ends exactly on it"
    );
}

fn wav_samples(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap();
    bytes[wav_writer::WAV_HEADER_LEN as usize..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn stem_of(track: &TrackHandle, number: usize, name: &str) -> StemTrack {
    StemTrack {
        track_id: track.id(),
        number,
        name: name.to_string(),
    }
}

/// Renders `job` and reads back the master (if any) and every stem.
fn render_all(
    engine: &mut AudioEngine,
    job: RenderJob,
) -> (Option<Vec<f32>>, Vec<Vec<f32>>, RenderedAudio) {
    engine.begin_render(job).expect("the render starts");
    let end = engine.wait_render().expect("a render ran");
    assert_eq!(end.lost_blocks(), 0);
    let audio = end.result.expect("rendered");
    let master = audio.master.as_deref().map(wav_samples);
    let stems = audio.stems.iter().map(|s| wav_samples(&s.path)).collect();
    (master, stems, audio)
}

/// The largest difference between the master and the sum of the stems (taken
/// before the master): a centred Master leaves the mix at unity.
fn largest_sum_error(master: &[f32], stems: &[Vec<f32>]) -> f32 {
    assert!(stems.iter().all(|s| s.len() == master.len()));
    (0..master.len())
        .map(|i| (stems.iter().map(|s| s[i]).sum::<f32>() - master[i]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn stems_sum_to_the_master_when_nothing_sits_between_them() {
    for tail in [TailMode::RingOut, TailMode::Cut] {
        let (mut engine, _driver) = fake_engine();
        let (a, _) = add_track(&engine, song(), 0.9995, false);
        let (b, _) = add_track(&engine, vec![note(67, 0.25, 1.5)], 0.999, false);
        b.set_output_gain(50.0);
        let dir = TempDir::new("sum");
        let mut j = job(0.0, 3.0, tail, &dir);
        j.stems = vec![stem_of(&a, 1, "A"), stem_of(&b, 2, "B")];
        let (master, stems, audio) = render_all(&mut engine, j);
        let master = master.unwrap();
        assert!(master.iter().any(|&s| s != 0.0));
        assert!(master.iter().all(|s| s.abs() < 1.0));
        let error = largest_sum_error(&master, &stems);
        eprintln!("largest stem-sum error ({tail:?}): {error:e}");
        assert!(error <= 1e-6, "{error}");
        assert_eq!(audio.stems.len(), 2);
        assert_eq!(
            (audio.stems[1].number, audio.stems[1].name.as_str()),
            (2, "B")
        );
        audio.remove_files();
        assert!(!dir.0.exists(), "every temporary file goes");
    }
}

#[test]
fn a_plugin_s_latency_keeps_the_stems_aligned_with_each_other_and_the_master() {
    let (mut engine, _driver) = fake_engine();
    let (slow, _) = add_track(&engine, vec![note(60, 0.0, 0.5)], 0.0, true);
    add_delay(&slow.effects, 300);
    let (fast, _) = add_track(&engine, vec![note(64, 0.0, 0.5)], 0.0, true);
    add_delay(&engine.master_effects, 100);
    let dir = TempDir::new("stem-latency");
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.stems = vec![stem_of(&slow, 1, "Slow"), stem_of(&fast, 2, "Fast")];
    let (master, stems, audio) = render_all(&mut engine, j);
    let master = master.unwrap();
    // The master is late by the path (300) and its chain (100); a stem by the
    // path alone, so all three put the impulse on frame 0.
    assert_eq!(audio.latency_frames, 400 + CLIP_LATENCY);
    for (name, samples) in [
        ("master", &master),
        ("slow", &stems[0]),
        ("fast", &stems[1]),
    ] {
        let first = samples.iter().position(|&s| s != 0.0).unwrap();
        assert_eq!(first, 0, "{name}'s impulse");
    }
    assert!(largest_sum_error(&master, &stems) <= 1e-6);
    audio.remove_files();
}

#[test]
fn a_stem_that_rings_longer_than_the_master_keeps_the_render_going() {
    let (mut engine, _driver) = fake_engine();
    // Heard on the master, and over at once.
    let (_, _) = add_track(&engine, vec![note(60, 0.0, 1.0)], 0.0, false);
    // Not routed to Master, so the master never hears its long ring.
    let (quiet_route, _) = add_track(&engine, vec![note(64, 0.0, 1.0)], 0.999, false);
    quiet_route.set_routes_to_master(false);
    engine.commit_routes();
    let dir = TempDir::new("stem-tail");
    let mut j = job(0.0, 1.0, TailMode::RingOut, &dir);
    j.stems = vec![stem_of(&quiet_route, 2, "Ringing")];
    let (master, stems, audio) = render_all(&mut engine, j);
    let threshold = 10f32.powf(TAIL_QUIET_DBFS / 20.0);
    assert!(audio.tail_frames() > 1000, "{}", audio.tail_frames());
    let master = master.unwrap();
    assert_eq!(master.len(), stems[0].len());
    assert_eq!(master.len() as u64, audio.frames * 2);
    let last = &stems[0][stems[0].len() - 2..];
    assert!(last.iter().any(|s| s.abs() > threshold), "{last:?}");
    audio.remove_files();
}

#[test]
fn stems_alone_write_no_master() {
    let (mut engine, _driver) = fake_engine();
    let (a, _) = add_track(&engine, song(), 0.0, false);
    let dir = TempDir::new("stems-only");
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.master = false;
    j.stems = vec![stem_of(&a, 1, "A")];
    let (master, stems, audio) = render_all(&mut engine, j);
    assert!(master.is_none() && audio.master.is_none());
    assert_eq!(stems[0].len() as u64, BEAT * 2);
    audio.remove_files();
    assert!(!dir.0.exists());
    let mut none = job(0.0, 1.0, TailMode::Cut, &dir);
    none.master = false;
    assert!(engine.begin_render(none).is_err());
}

#[test]
fn master_pan_is_a_balance_unity_at_the_centre_and_only_lowering_the_far_side() {
    assert_eq!(master_balance(0.5), (1.0, 1.0));
    assert_eq!(master_balance(1.0), (0.0, 1.0));
    assert_eq!(master_balance(0.0), (1.0, 0.0));
    assert_eq!(master_balance(0.75), (0.5, 1.0));
    assert_eq!(master_balance(0.25), (1.0, 0.5));
    assert_eq!(master_balance(7.0), (0.0, 1.0), "clamped");
    // Unity gain leaves a block bit for bit as it was.
    let mut block: Vec<f32> = (0..64).map(|i| (i as f32 * 0.37).sin()).collect();
    let before = block.clone();
    let (l, r) = master_balance(0.5);
    assert_eq!(ramp_gain(&mut block, 0, 2, l, l), l);
    assert_eq!(ramp_gain(&mut block, 1, 2, r, r), r);
    assert_eq!(block, before);
}

#[test]
fn master_pan_ramps_smoothly_between_blocks() {
    let mut block = vec![1.0f32; 128];
    let (l0, _) = master_balance(0.5);
    let (l1, _) = master_balance(0.75);
    ramp_gain(&mut block, 0, 2, l0, l1);
    let left: Vec<f32> = block.iter().step_by(2).copied().collect();
    let steps: Vec<f32> = left.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps
        .iter()
        .all(|s| (s - steps[0]).abs() < 1e-6 && *s < 0.0));
    assert!((left[left.len() - 1] - l1).abs() < 1e-6);
    assert!(block.iter().skip(1).step_by(2).all(|&r| r == 1.0));
}

/// Two impulse tracks, one with a plugin delay, a Master chain, rendered as
/// master and as stems either way.
fn through_master_rig(
    through: bool,
    master_chain: impl FnOnce(&AudioEngine),
) -> (Vec<f32>, Vec<Vec<f32>>, RenderedAudio, TempDir) {
    let (mut engine, _driver) = fake_engine();
    let (slow, _) = add_track(&engine, vec![note(60, 0.0, 0.5)], 0.0, true);
    add_delay(&slow.effects, 300);
    let (fast, _) = add_track(&engine, vec![note(64, 0.25, 0.5)], 0.0, true);
    master_chain(&engine);
    let dir = TempDir::new(if through { "through" } else { "tapped" });
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.stems = vec![stem_of(&slow, 1, "Slow"), stem_of(&fast, 2, "Fast")];
    j.stems_through_master = through;
    let (master, stems, audio) = render_all(&mut engine, j);
    (master.unwrap(), stems, audio, dir)
}

#[test]
fn through_master_stems_of_a_linear_chain_sum_to_the_master_and_land_on_frame_zero() {
    let (master, stems, audio, _dir) = through_master_rig(true, |engine| {
        add_delay(&engine.master_effects, 100);
        add_effect(&engine.master_effects, Box::new(GainEffect(0.5)), 0);
    });
    assert_eq!(audio.latency_frames, 400 + CLIP_LATENCY);
    assert!(stems.iter().all(|s| s.len() == master.len()));
    for (name, samples) in [
        ("master", &master),
        ("slow", &stems[0]),
        ("fast", &stems[1]),
    ] {
        assert!(samples.iter().any(|&s| s != 0.0), "{name} is silent");
    }
    assert_eq!(stems[0].iter().position(|&s| s != 0.0), Some(0));
    assert_eq!(master.iter().position(|&s| s != 0.0), Some(0));
    assert!(largest_sum_error(&master, &stems) <= 1e-6);
    assert_eq!(
        audio.stems.iter().map(|s| s.frames).collect::<Vec<_>>(),
        [BEAT; 2]
    );
    audio.remove_files();
}

#[test]
fn through_master_stems_equal_a_render_with_every_other_track_silent() {
    let (mut engine, _driver) = fake_engine();
    let (a, _) = add_track(&engine, vec![note(60, 0.0, 1.5)], 0.99, false);
    let (b, _) = add_track(&engine, vec![note(64, 0.5, 1.5)], 0.99, false);
    add_effect(&engine.master_effects, Box::new(ClipEffect(0.1)), 0);
    let dir = TempDir::new("nonlinear");
    let mut j = job(0.0, 2.0, TailMode::Cut, &dir);
    j.master = false;
    j.stems = vec![stem_of(&a, 1, "A"), stem_of(&b, 2, "B")];
    j.stems_through_master = true;
    let (none, stems, audio) = render_all(&mut engine, j);
    assert!(none.is_none());
    audio.remove_files();
    let notes_a = vec![note(60, 0.0, 1.5)];
    let notes_b = vec![note(64, 0.5, 1.5)];
    for (i, (keep, other)) in [(&a, &b), (&b, &a)].into_iter().enumerate() {
        let kept = if i == 0 { &notes_a } else { &notes_b };
        a.set_midi_notes(Vec::new());
        b.set_midi_notes(Vec::new());
        keep.set_midi_notes(kept.clone());
        let _ = other;
        let alone = TempDir::new("alone");
        let (master, _, audio) = render_all(&mut engine, job(0.0, 2.0, TailMode::Cut, &alone));
        assert_eq!(master.unwrap(), stems[i], "stem {i}");
        audio.remove_files();
    }
    // The clipper does bite: the stems do not add up to the clipped mix.
    assert!(stems[0].iter().any(|s| s.abs() > 0.09));
}

#[test]
fn a_sidechain_from_a_track_that_is_no_stem_still_reaches_the_stem_s_effect() {
    let (mut engine, _driver) = fake_engine();
    let (a, _) = add_track(&engine, vec![note(60, 0.0, 2.0)], 0.0, false);
    let (b, _) = add_track(&engine, vec![note(64, 1.0, 1.0)], 0.0, false);
    let slot = effect_slot(Box::new(DuckEffect), 0);
    slot.sidechain_source.store(b.id(), Ordering::Relaxed);
    a.effects.edit(|slots| slots.push(slot));
    let render_a = |engine: &mut AudioEngine, name: &str| {
        let dir = TempDir::new(name);
        let mut j = job(0.0, 2.0, TailMode::Cut, &dir);
        j.master = false;
        j.stems = vec![stem_of(&a, 1, "A")];
        j.stems_through_master = true;
        let (_, mut stems, audio) = render_all(engine, j);
        audio.remove_files();
        stems.remove(0)
    };
    let ducked = render_a(&mut engine, "duck");
    b.set_midi_notes(Vec::new());
    let plain = render_a(&mut engine, "plain");
    let second_beat = 2 * BEAT as usize;
    let max = |s: &[f32]| s[second_beat..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(max(&plain) > 0.1, "{}", max(&plain));
    assert!(max(&ducked) < 0.01, "{}", max(&ducked));
    assert_eq!(ducked[..second_beat], plain[..second_beat]);
}

#[test]
fn through_master_passes_are_counted_and_the_master_pass_comes_first() {
    let (mut engine, _driver) = fake_engine();
    let (a, _) = add_track(&engine, song(), 0.9, false);
    let (b, _) = add_track(&engine, song(), 0.9, false);
    let dir = TempDir::new("passes");
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.stems = vec![stem_of(&a, 1, "A"), stem_of(&b, 2, "B")];
    j.stems_through_master = true;
    let progress = engine.begin_render(j).unwrap();
    assert_eq!((progress.pass(), progress.passes()), (1, 3));
    let end = engine.wait_render().unwrap();
    assert_eq!(progress.pass(), 3);
    end.result.unwrap().remove_files();
    // Stems only: one pass per stem, no master pass.
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.master = false;
    j.stems = vec![stem_of(&a, 1, "A"), stem_of(&b, 2, "B")];
    j.stems_through_master = true;
    assert_eq!(engine.begin_render(j).unwrap().passes(), 2);
    engine.wait_render().unwrap().result.unwrap().remove_files();
    // Not through Master: one pass whatever the stems.
    let mut j = job(0.0, 1.0, TailMode::Cut, &dir);
    j.stems = vec![stem_of(&a, 1, "A")];
    assert_eq!(engine.begin_render(j).unwrap().passes(), 1);
    engine.wait_render().unwrap().result.unwrap().remove_files();
}

#[test]
fn cancelling_during_the_third_pass_removes_every_file() {
    let (mut engine, driver) = fake_engine();
    let tracks: Vec<_> = (0..3)
        .map(|i| add_track(&engine, vec![note(60 + i, 0.0, 1.0)], 0.99, false).0)
        .collect();
    let dir = TempDir::new("cancel-pass");
    // Seconds a pass: still running when the cancel lands.
    let mut j = job(0.0, 40.0, TailMode::RingOut, &dir);
    j.stems = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| stem_of(t, i + 1, "T"))
        .collect();
    j.stems_through_master = true;
    let progress = engine.begin_render(j).unwrap();
    assert_eq!(progress.passes(), 4);
    while progress.pass() < 3 {
        assert!(
            engine.poll_render().is_none(),
            "ended before the third pass"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    progress.cancel();
    let end = engine.wait_render().unwrap();
    assert_eq!(end.result.unwrap_err(), RenderError::Cancelled);
    assert!(!dir.0.exists(), "every file and the folder are gone");
    assert!(driver.pump(BLOCK), "the device stream is back");
}

/// Keeps the sidechain it was handed on its last block (`None` when it got
/// none), and leaves the audio alone.
type SeenSidechain = Arc<Mutex<Option<Vec<f32>>>>;

struct SidechainRecorder(SeenSidechain);

impl crate::effects::Effect for SidechainRecorder {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        _buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        let mut seen = self.0.lock_ignore_poison();
        match (seen.as_mut(), sidechain) {
            (Some(kept), Some(new)) => {
                kept.clear();
                kept.extend_from_slice(new);
            }
            (_, new) => *seen = new.map(<[f32]>::to_vec),
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A tone track routed to Master and a Master-chain recorder reading it
/// (or `source` id, when given).
fn master_sidechain_rig(
    source: impl Fn(&Arc<TrackHandle>) -> u64,
) -> (MixHarness, Arc<TrackHandle>, SeenSidechain) {
    let track = TrackHandle::new(7);
    track.set_instrument(Some(Box::new(StereoSignalInstrument {
        left: ramp_left,
        right: ramp_right,
    })));
    track.set_routes_to_master(true);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.commit_routes();
    let seen = Arc::new(Mutex::new(None));
    let slot = effect_slot(Box::new(SidechainRecorder(seen.clone())), 0);
    slot.sidechain_source
        .store(source(&track), Ordering::Relaxed);
    harness.master_effects.edit(|slots| slots.push(slot));
    (harness, track, seen)
}

#[test]
fn a_master_effect_hears_its_sidechain_source_track_bit_for_bit() {
    let (harness, track, seen) = master_sidechain_rig(|t| t.id());
    harness.render_block();
    let tap = track.sidechain_tap.lock_ignore_poison().clone();
    let heard = seen.lock_ignore_poison().clone().expect("a sidechain");
    assert!(tap.iter().any(|s| *s != 0.0));
    assert_eq!(
        heard.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
        tap.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
    );
}

#[test]
fn a_master_effect_with_a_missing_source_gets_no_sidechain() {
    let (harness, _track, seen) = master_sidechain_rig(|_| 999);
    harness.render_block();
    harness.render_block();
    assert!(seen.lock_ignore_poison().is_none());
}

#[test]
fn a_master_sidechain_block_allocates_nothing_once_warmed_up() {
    let (harness, _track, seen) = master_sidechain_rig(|t| t.id());
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch);
    harness.render_into(&mut scratch);
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..4 {
        harness.render_into(&mut scratch);
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after, "a Master sidechain must not allocate");
    assert!(seen.lock_ignore_poison().is_some());
}
