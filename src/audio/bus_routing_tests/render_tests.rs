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
pub(super) struct Log {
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
    slot.store_latency(latency as u32);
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

pub(super) fn fake_engine() -> (AudioEngine, FakeDriver) {
    let (backend, driver) = FakeBackend::new((RATE, RATE));
    let engine = AudioEngine::with_backend(Box::new(backend)).expect("the fake device opens");
    (engine, driver)
}

pub(super) fn note(note: u8, start_beat: f32, length_beats: f32) -> PlacedMidiNote {
    PlacedMidiNote {
        note,
        start_beat,
        length_beats,
        velocity: 100,
        release_velocity: 64,
        expressions: Default::default(),
        bypass: false,
    }
}

/// One instrument track playing `notes` straight into master.
pub(super) fn add_track(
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
pub(super) fn song() -> Vec<PlacedMidiNote> {
    vec![note(60, 0.0, 1.0), note(64, 1.5, 2.0), note(67, 2.25, 0.5)]
}

pub(super) struct TempDir(std::path::PathBuf);

impl TempDir {
    pub(super) fn new(name: &str) -> Self {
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

pub(super) fn job(start_beats: f64, end_beats: f64, tail: TailMode, dir: &TempDir) -> RenderJob {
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
pub(super) fn render(
    engine: &mut AudioEngine,
    job: RenderJob,
) -> (Vec<f32>, RenderedAudio, RenderEnd) {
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

/// Writes a NaN into every block it processes.
struct NanEffect;

impl crate::effects::Effect for NanEffect {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        buffer[0] = f32::NAN;
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn an_offline_render_with_a_bad_plugin_reports_it_and_writes_a_finite_file() {
    let (mut engine, _driver) = fake_engine();
    let (track, _log) = add_track(&engine, song(), 0.9995, false);
    add_effect(&track.effects, Box::new(NanEffect), 0);
    let dir = TempDir::new("bad-plugin");
    let (samples, audio, end) = render(&mut engine, job(0.5, 3.0, TailMode::Cut, &dir));
    assert!(!samples.is_empty());
    assert!(samples.iter().all(|s| s.is_finite()), "the file is finite");
    assert!(
        end.bad_audio_blocks() > 0,
        "the render says a plugin was bad"
    );
    assert_eq!(
        end.lost_blocks(),
        0,
        "no gap that rendering again would close"
    );
    audio.remove_files();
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
fn an_export_tail_plays_no_frozen_audio_past_the_range_end() {
    let (mut engine, _driver) = fake_engine();
    let (track, _) = add_track(&engine, Vec::new(), 0.0, false);
    // Two beats of constant audio, more than the range needs.
    let frames = 2 * BEAT as usize;
    let buffer = Arc::new(AudioBuffer {
        samples: vec![0.25; frames * 2],
        frames,
    });
    track.set_frozen(Some(FrozenAudio::new(buffer, 0, TapPoint::Wet)));
    let dir = TempDir::new("frozen-tail");
    // The end falls inside a block.
    let end_beats = 1.0 + 100.0 / BEAT as f64;
    let (samples, audio, _) = render(&mut engine, job(0.0, end_beats, TailMode::RingOut, &dir));
    assert_eq!(audio.frames, BEAT + 100, "the file ends on the range end");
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
fn a_render_with_a_bypassed_latent_slot_is_bit_identical_to_the_slot_active() {
    let rendered = |bypassed: bool| {
        let (mut engine, _driver) = fake_engine();
        let (track, _) = add_track(&engine, vec![note(60, 0.0, 0.5)], 0.0, true);
        add_delay(&track.effects, 300);
        track.effects.snapshot()[0].set_bypassed(bypassed);
        let dir = TempDir::new(if bypassed { "bypassed" } else { "active" });
        let (samples, audio, _) = render(&mut engine, job(0.0, 1.0, TailMode::Cut, &dir));
        let latency = audio.latency_frames;
        audio.remove_files();
        (samples, latency)
    };
    assert_eq!(rendered(true), rendered(false));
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
        tap: TapPoint::PostFader,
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
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(b.id()));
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
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(source(&track)));
    harness.master_effects.edit(|slots| slots.push(slot));
    (harness, track, seen)
}

#[test]
fn a_master_effect_hears_its_sidechain_source_track_bit_for_bit() {
    let (harness, track, seen) = master_sidechain_rig(|t| t.id());
    harness.render_block();
    let tap = track.sidechain_tap.contents();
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

// ---- Track renders (`track_render.rs`): the dry and wet taps and the crop.

/// Delays the wrapped instrument's output by `latency` frames, as a
/// lookahead synth does (the track's latency is set to match by the test).
struct LateInstrument {
    inner: HeldNoteInstrument,
    line: std::collections::VecDeque<f32>,
    /// Frames of full-scale-plus noise after each reset, a lookahead plugin's start-up garbage
    /// inside its latency (0: none); `burst_left` counts it down.
    burst: usize,
    burst_left: usize,
}

impl LateInstrument {
    fn new(inner: HeldNoteInstrument, latency: usize) -> Self {
        Self {
            inner,
            line: std::iter::repeat_n(0.0, latency * 2).collect(),
            burst: 0,
            burst_left: 0,
        }
    }
}

impl Instrument for LateInstrument {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.inner.note_on(note, velocity);
    }
    fn note_off(&mut self, note: u8) {
        self.inner.note_off(note);
    }
    fn note_on_at(&mut self, note: u8, velocity: u8, ch: u8, offset: u32, live: bool) {
        self.inner.note_on_at(note, velocity, ch, offset, live);
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, ch: u8, offset: u32, live: bool) {
        self.inner.note_off_at(note, velocity, ch, offset, live);
    }
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &crate::instrument::TransportInfo,
    ) {
        let mut fresh = vec![0.0; output.len()];
        self.inner.render(
            &mut fresh,
            out_channels,
            sample_rate,
            gain_l,
            gain_r,
            transport,
        );
        for (frame, s) in output
            .chunks_mut(out_channels)
            .zip(fresh.chunks(out_channels))
        {
            let noise = if self.burst_left > 0 { 2.0 } else { 0.0 };
            self.burst_left = self.burst_left.saturating_sub(1);
            for (out, &s) in frame.iter_mut().zip(s) {
                self.line.push_back(s);
                *out += self.line.pop_front().unwrap() + noise;
            }
        }
    }
    fn reset(&mut self) {
        self.burst_left = self.burst;
        self.inner.reset();
        let latency = self.line.len();
        self.line = std::iter::repeat_n(0.0, latency).collect();
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A track playing one impulse (0.5) at `at_beat`, `latency` frames late,
/// fader at 80.
fn late_impulse_track(engine: &AudioEngine, at_beat: f32, latency: usize) -> Arc<TrackHandle> {
    let (track, _) = add_track(engine, vec![note(60, at_beat, 0.25)], 0.0, true);
    let log = Arc::new(Mutex::new(Log::default()));
    track.set_instrument(Some(Box::new(LateInstrument::new(
        HeldNoteInstrument::new(0.0, true, log),
        latency,
    ))));
    track
        .instrument_latency
        .store(latency as u32, Ordering::Relaxed);
    track
}

/// Renders the taps of `tracks` and reads every file back.
pub(super) fn render_taps(
    engine: &mut AudioEngine,
    tracks: &[(&TrackHandle, TapPoint)],
    end_beats: f64,
    dir: &TempDir,
) -> (Vec<Vec<f32>>, RenderedAudio) {
    let ids = tracks.iter().map(|(t, p)| (t.id(), *p)).collect();
    engine
        .begin_track_render(ids, end_beats, dir.0.clone(), None)
        .expect("the render starts");
    let end = engine.wait_render().expect("a render ran");
    assert_eq!(end.lost_blocks(), 0);
    let audio = end.result.expect("rendered");
    assert!(audio.master.is_none());
    let files = audio.stems.iter().map(|s| wav_samples(&s.path)).collect();
    (files, audio)
}

/// Every non-silent frame of a stereo file: `(frame, left, right)`.
fn sounding_frames(samples: &[f32]) -> Vec<(usize, f32, f32)> {
    samples
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, f)| f[0] != 0.0 || f[1] != 0.0)
        .map(|(i, f)| (i, f[0], f[1]))
        .collect()
}

#[test]
fn dry_and_wet_taps_put_the_impulse_on_its_song_frame_without_the_fader() {
    let (mut engine, _driver) = fake_engine();
    let track = late_impulse_track(&engine, 1.0, 100);
    track.set_input_gain(50.0);
    track.set_input_pan(25.0);
    add_delay(&track.effects, 200);
    add_effect(&track.effects, Box::new(GainEffect(0.5)), 0);
    let (in_l, in_r) = input_stage_gains(50.0, 25.0);
    let dir = TempDir::new("taps");
    let (files, audio) = render_taps(
        &mut engine,
        &[(&track, TapPoint::Dry), (&track, TapPoint::Wet)],
        3.0,
        &dir,
    );
    // The fader (80) and the output's compensation are in neither file.
    let dry = sounding_frames(&files[0]);
    let wet = sounding_frames(&files[1]);
    assert_eq!(dry.len(), 1, "{dry:?}");
    assert_eq!(wet.len(), 1, "{wet:?}");
    assert_eq!(dry[0].0, BEAT as usize, "the dry impulse's song frame");
    assert_eq!(wet[0].0, BEAT as usize, "the wet impulse's song frame");
    assert!((dry[0].1 - 0.5 * in_l).abs() < 1e-6 && (dry[0].2 - 0.5 * in_r).abs() < 1e-6);
    assert!((wet[0].1 - 0.25 * in_l).abs() < 1e-6 && (wet[0].2 - 0.25 * in_r).abs() < 1e-6);
    audio.remove_files();
    assert!(!dir.0.exists());
}

#[test]
fn a_wet_tap_waiting_for_a_slower_sidechain_source_is_still_aligned() {
    let (mut engine, _driver) = fake_engine();
    let track = late_impulse_track(&engine, 1.0, 0);
    // A source 150 frames late: the track's whole input waits for it.
    let source = late_impulse_track(&engine, 2.0, 150);
    let slot = effect_slot(Box::new(GainEffect(0.5)), 0);
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(source.id()));
    track.effects.edit(|slots| slots.push(slot));
    let dir = TempDir::new("taps-wait");
    let (files, audio) = render_taps(
        &mut engine,
        &[(&track, TapPoint::Dry), (&track, TapPoint::Wet)],
        3.0,
        &dir,
    );
    let dry = sounding_frames(&files[0]);
    let wet = sounding_frames(&files[1]);
    assert_eq!(dry.iter().map(|f| f.0).collect::<Vec<_>>(), [BEAT as usize]);
    assert_eq!(wet.iter().map(|f| f.0).collect::<Vec<_>>(), [BEAT as usize]);
    assert!((dry[0].1 - 0.5).abs() < 1e-6 && (wet[0].1 - 0.25).abs() < 1e-6);
    audio.remove_files();
}

#[test]
fn a_wet_render_contains_audio_routed_in_and_the_dry_one_does_not() {
    let (mut engine, _driver) = fake_engine();
    let track = late_impulse_track(&engine, 1.0, 0);
    add_delay(&track.effects, 64);
    let feeder = late_impulse_track(&engine, 2.0, 0);
    feeder.set_routes_to_master(false);
    feeder.set_route_targets(vec![(track.clone(), 100.0)]);
    engine.commit_routes();
    let dir = TempDir::new("taps-routed");
    let (files, audio) = render_taps(
        &mut engine,
        &[(&track, TapPoint::Dry), (&track, TapPoint::Wet)],
        4.0,
        &dir,
    );
    let frames = |f: &[f32]| sounding_frames(f).iter().map(|f| f.0).collect::<Vec<_>>();
    assert_eq!(frames(&files[0]), [BEAT as usize]);
    assert_eq!(frames(&files[1]), [BEAT as usize, 2 * BEAT as usize]);
    // The feeder's own fader (80, centred: -3 dB) is part of what it routes in.
    let routed = sounding_frames(&files[1])[1];
    assert!(
        (routed.1 - 0.5 * 0.8 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6,
        "{routed:?}"
    );
    audio.remove_files();
}

#[test]
fn cancelling_a_track_render_leaves_no_file_and_the_stream_comes_back() {
    let (mut engine, driver) = fake_engine();
    let track = late_impulse_track(&engine, 1.0, 0);
    let dir = TempDir::new("taps-cancel");
    let progress = engine
        .begin_track_render(
            vec![(track.id(), TapPoint::Wet)],
            100.0,
            dir.0.clone(),
            None,
        )
        .expect("the render starts");
    progress.cancel();
    let end = engine.wait_render().expect("a render ran");
    assert_eq!(end.result.err(), Some(RenderError::Cancelled));
    assert!(!dir.0.exists(), "the temporary folder goes with its file");
    assert!(driver.has_stream() && !engine.is_rendering());
}

#[test]
fn a_track_render_refuses_post_fader_taps_and_no_tracks() {
    let (mut engine, _driver) = fake_engine();
    let track = late_impulse_track(&engine, 1.0, 0);
    let dir = TempDir::new("taps-refused");
    assert!(engine
        .begin_track_render(vec![], 2.0, dir.0.clone(), None)
        .is_err());
    assert!(engine
        .begin_track_render(
            vec![(track.id(), TapPoint::PostFader)],
            2.0,
            dir.0.clone(),
            None
        )
        .is_err());
    assert!(!engine.is_rendering());
}

#[test]
fn dry_and_wet_tap_recording_allocates_nothing_on_the_audio_thread() {
    let source = TrackHandle::new(1);
    source.set_instrument(Some(Box::new(ConstantInstrument)));
    source.set_output_gain(100.0);
    source.set_routes_to_master(true);
    add_effect(&source.effects, Box::new(GainEffect(0.5)), 0);
    source.set_midi_notes(vec![note(60, 0.0, 4.0)]);
    let harness = MixHarness::new(vec![source.clone()]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render.enter_with_tap_points(
        &[
            (1, TapPoint::Dry),
            (1, TapPoint::Wet),
            (1, TapPoint::PostFader),
        ],
        4096,
    );
    let mut scratch = BlockScratch::new(256);
    harness.render_into(&mut scratch); // warm-up
    harness.render.clear_taps_for_test();
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..4 {
        harness.render_into(&mut scratch);
        harness.render.clear_taps_for_test();
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after, "a dry or wet tap must not allocate");
    harness.render_into(&mut scratch);
    let dry = harness.render.tap_samples_at(1, TapPoint::Dry);
    let wet = harness.render.tap_samples_at(1, TapPoint::Wet);
    assert_eq!(dry.len(), scratch.output.len());
    assert!(dry.iter().any(|&s| s != 0.0));
    assert!(dry
        .iter()
        .zip(&wet)
        .all(|(d, w)| (d * 0.5 - w).abs() < 1e-6));
    harness.collect_retired();
}

/// A stereo float WAV of `frames` frames, silent except for the given
/// `(frame, value)` samples (both channels).
fn write_stem(path: &std::path::Path, frames: usize, sounds: &[(usize, f32)]) {
    let mut samples = vec![0.0f32; frames * 2];
    for &(frame, value) in sounds {
        samples[frame * 2] = value;
        samples[frame * 2 + 1] = value;
    }
    let mut file = wav_writer::WavFile::create(path, 2, RATE).unwrap();
    file.append_samples(&samples, &mut Vec::new()).unwrap();
    file.finalize();
}

fn crop(
    dir: &TempDir,
    frames: usize,
    sounds: &[(usize, f32)],
    denominator: u32,
) -> Result<Option<TrackRenderOutput>, String> {
    std::fs::create_dir_all(&dir.0).unwrap();
    let stem = dir.0.join("stem.wav");
    write_stem(&stem, frames, sounds);
    crop_track_render(
        &stem,
        &dir.0.join("out.wav"),
        &TempoMap::flat(120.0),
        denominator,
        0.0,
    )
}

#[test]
fn a_crop_snaps_to_the_beat_lines_of_a_ramp_map() {
    let map = super::tempo_map_tests::ramp_map();
    let at = |beat: f64| super::tempo_map_tests::frame_of(&map, beat) as usize;
    let dir = TempDir::new("crop-ramp");
    std::fs::create_dir_all(&dir.0).unwrap();
    let stem = dir.0.join("stem.wav");
    let first = at(5.0) + 100;
    write_stem(&stem, first + 50, &[(first, 0.5), (first + 49, 0.25)]);
    let out = crop_track_render(&stem, &dir.0.join("out.wav"), &map, 4, 0.0)
        .unwrap()
        .expect("something to keep");
    assert_eq!(out.start_beat, 5.0);
    assert_eq!(
        out.frames,
        (at(6.0) - at(5.0)) as u64,
        "a beat on the ramp, not a flat one"
    );
    assert_ne!(out.frames, BEAT);
}

#[test]
fn two_bars_of_leading_silence_move_the_start_two_bars() {
    let dir = TempDir::new("crop-bars");
    let at = 8 * BEAT as usize + 100;
    let out = crop(&dir, at + 50, &[(at, 0.5), (at + 49, 0.25)], 4)
        .unwrap()
        .expect("something to keep");
    assert_eq!(out.start_beat, 8.0);
    // The end rounds up to beat 9; the file ends sooner, so zeros pad it.
    assert_eq!(out.frames, BEAT);
    assert_eq!((out.sample_rate, out.meter_denominator), (RATE, 4));
    let samples = wav_samples(&out.path);
    assert_eq!(samples.len() as u64, out.frames * 2);
    assert_eq!(samples[200], 0.5);
    assert_eq!(samples[(149) * 2], 0.25);
    assert!(!dir.0.join("out.wav.tmp").exists());
}

#[test]
fn the_crop_lands_on_beats_in_four_four_and_six_eight() {
    let quiet = TempDir::new("crop-meters");
    let sounds = [(18_000usize, 0.5f32), (50_000, 0.5)];
    // /4: a beat is 24000 frames at 120 BPM: 18000 floors to beat 0, 50001
    // rounds up to beat 3.
    let four = crop(&quiet, 60_000, &sounds, 4).unwrap().unwrap();
    assert_eq!((four.start_beat, four.frames), (0.0, 3 * BEAT));
    // /8: a beat is 12000 frames: 18000 floors to 12000, 50001 up to 60000.
    let eight = crop(&quiet, 60_000, &sounds, 8).unwrap().unwrap();
    assert_eq!((eight.start_beat, eight.frames), (0.5, 48_000));
    // A sound exactly on a beat line stays on it.
    let on_line = crop(&quiet, 60_000, &[(24_000, 0.5)], 4).unwrap().unwrap();
    assert_eq!((on_line.start_beat, on_line.frames), (1.0, BEAT));
}

#[test]
fn silence_shorter_than_a_beat_survives_at_the_edges() {
    let dir = TempDir::new("crop-edges");
    let out = crop(&dir, 60_000, &[(10_000, 0.5), (30_000, 0.25)], 4)
        .unwrap()
        .unwrap();
    assert_eq!((out.start_beat, out.frames), (0.0, 2 * BEAT));
    let samples = wav_samples(&out.path);
    assert!(samples[..20_000].iter().all(|&s| s == 0.0));
    assert_eq!(samples[20_000], 0.5);
    assert_eq!(samples[60_000], 0.25);
    assert!(samples[60_002..].iter().all(|&s| s == 0.0));
}

#[test]
fn a_track_that_never_rises_above_minus_96_dbfs_gives_nothing_to_render() {
    let dir = TempDir::new("crop-silent");
    // -100 dBFS is 1e-5.
    let out = crop(&dir, 10_000, &[(5_000, 1.0e-5)], 4).unwrap();
    assert_eq!(out, None);
    assert!(!dir.0.join("out.wav").exists() && !dir.0.join("out.wav.tmp").exists());
    let out = crop(&dir, 10_000, &[], 4).unwrap();
    assert_eq!(out, None);
}

#[test]
fn a_failing_crop_writer_leaves_no_file() {
    let dir = TempDir::new("crop-fail");
    super::super::track_render::FAIL_AFTER_FRAMES.with(|f| f.set(Some(1)));
    let result = crop(&dir, 40_000, &[(100, 0.5), (39_000, 0.5)], 4);
    super::super::track_render::FAIL_AFTER_FRAMES.with(|f| f.set(None));
    assert!(result.unwrap_err().contains("injected"));
    assert!(!dir.0.join("out.wav").exists() && !dir.0.join("out.wav.tmp").exists());
    // A destination that can't be created fails the same way.
    let stem = dir.0.join("stem.wav");
    let missing = dir.0.join("no-such-folder").join("out.wav");
    assert!(crop_track_render(&stem, &missing, &TempoMap::flat(120.0), 4, 0.0).is_err());
}

// ---- Frozen tracks in an offline render (`frozen.rs`).

/// A song of a track with an effect chain, a feeder routed into it and a
/// plain track, all into master. A feeder joining a latent instrument is
/// not aligned with it (the strip adds its latencies, it does not delay
/// either path), so a dry file, which is song-aligned, can only match it
/// where the instrument has no latency.
fn frozen_song(
    engine: &AudioEngine,
    instrument_latency: usize,
    with_feeder: bool,
) -> Arc<TrackHandle> {
    let track = late_impulse_track(engine, 1.0, instrument_latency);
    track.set_midi_notes(vec![note(60, 1.0, 0.25), note(64, 2.5, 0.25)]);
    track.set_input_gain(70.0);
    track.set_input_pan(30.0);
    add_delay(&track.effects, 64);
    add_effect(&track.effects, Box::new(GainEffect(0.5)), 0);
    if with_feeder {
        let feeder = late_impulse_track(engine, 2.0, 30);
        feeder.set_routes_to_master(false);
        feeder.set_route_targets(vec![(track.clone(), 100.0)]);
    }
    add_track(engine, song(), 0.999, false);
    engine.commit_routes();
    track
}

/// The song's master over four beats.
fn song_master(engine: &mut AudioEngine, dir: &TempDir) -> Vec<f32> {
    let (master, audio, end) = render(engine, job(0.0, 4.0, TailMode::Cut, dir));
    assert_eq!(end.lost_blocks(), 0);
    audio.remove_files();
    master
}

fn frozen_equals_unfrozen(name: &str, tap: TapPoint, instrument_latency: usize, with_feeder: bool) {
    let (mut engine, _driver) = fake_engine();
    let track = frozen_song(&engine, instrument_latency, with_feeder);
    let dir = TempDir::new(name);
    let unfrozen = song_master(&mut engine, &dir);
    assert!(unfrozen.iter().any(|&s| s != 0.0));

    let (files, audio) = render_taps(&mut engine, &[(&track, tap)], 4.0, &dir);
    let buffer = Arc::new(AudioBuffer {
        frames: files[0].len() / 2,
        samples: files[0].clone(),
    });
    audio.remove_files();
    track.set_frozen(Some(FrozenAudio::new(buffer, 0, tap)));
    let frozen = song_master(&mut engine, &dir);
    assert!(
        track.frozen_blocks_played.load(Ordering::Relaxed) > 0,
        "the buffer was played"
    );
    let first_diff = unfrozen.iter().zip(&frozen).position(|(a, b)| a != b);
    assert!(
        unfrozen == frozen,
        "the frozen {tap:?} master differs at {first_diff:?} of {}",
        unfrozen.len()
    );
}

#[test]
fn a_song_with_a_latent_track_frozen_wet_renders_the_same_master_bit_for_bit() {
    frozen_equals_unfrozen("frozen-wet", TapPoint::Wet, 100, true);
}

#[test]
fn a_song_with_a_latent_track_frozen_dry_renders_the_same_master_bit_for_bit() {
    frozen_equals_unfrozen("frozen-dry-late", TapPoint::Dry, 100, false);
}

#[test]
fn a_song_with_a_fed_track_frozen_dry_renders_the_same_master_bit_for_bit() {
    frozen_equals_unfrozen("frozen-dry-fed", TapPoint::Dry, 0, true);
}

/// Installs the ramp map as the engine's published one, as the GUI will once the tempo row can.
fn publish_ramp(engine: &AudioEngine) -> TempoMap {
    let mut map = super::tempo_map_tests::ramp_map();
    map.generation = engine.shared.map_generation() + 1;
    engine.shared.tempo_map.publish(map.clone());
    map
}

#[test]
fn an_export_s_range_and_stop_frame_follow_a_ramp_map() {
    let (mut engine, _driver) = fake_engine();
    let map = publish_ramp(&engine);
    let (_, log) = add_track(&engine, vec![note(64, 8.0, 4.0)], 0.0, false);
    let dir = TempDir::new("ramp-range");
    let (samples, audio, _) = render(&mut engine, job(2.0, 10.0, TailMode::RingOut, &dir));
    let at = |beat: f64| super::tempo_map_tests::frame_of(&map, beat) as u64;
    assert_eq!(
        audio.frames,
        at(10.0) - at(2.0),
        "range and tail at the map's seconds"
    );
    assert_ne!(audio.frames, 8 * BEAT, "not the flat length");
    assert_eq!(samples.len() as u64, 2 * audio.frames);
    let log = log.lock_ignore_poison();
    let off = log.notes.iter().find(|e| !e.on).expect("the note ended");
    assert_eq!(off.sample, at(10.0), "on the stop beat's frame");
    drop(log);
    audio.remove_files();
}

#[test]
fn a_count_in_is_a_bar_at_the_start_tempo_even_on_a_ramp_map() {
    let (engine, _driver) = fake_engine();
    let map = publish_ramp(&engine);
    assert_eq!(map.start_bpm, 120.0);
    engine.start_count_in(1);
    let target = engine
        .shared
        .count_in_target_samples
        .load(Ordering::Relaxed);
    assert_eq!(u64::from(target), 4 * BEAT, "four quarters at 120 BPM");
}

#[test]
fn clock_out_ticks_sit_on_the_map_s_seconds_of_each_24th() {
    let map = super::tempo_map_tests::ramp_map();
    let song = crate::tempo_map::SongClock::new(&map, f64::from(RATE));
    for k in 0..24 * 16 {
        let want = crate::time::frame_at_seconds(map.seconds_at(k as f64 / 24.0), f64::from(RATE));
        assert_eq!(song.frame_at_tick(k, 24), want, "tick {k}");
    }
}

#[test]
fn the_same_after_an_export() {
    let (mut engine, driver) = fake_engine();
    let seen = Arc::new(Mutex::new(Vec::new()));
    engine.add_track(900).set_instrument(Some(Box::new(
        super::engine_backend_tests::ActivationCounter(seen.clone()),
    )));
    let dir = TempDir::new("rate-after-export");
    engine
        .begin_render(job(0.0, 1.0, TailMode::Cut, &dir))
        .unwrap();
    // The server grants another rate when the render hands the device back.
    driver.grant_on_next_open(96_000);
    let end = engine.wait_render().unwrap();
    end.result.unwrap().remove_files();
    assert_eq!(engine.sample_rate, 96_000);
    assert_eq!(engine.plugin_rate, 96_000);
    assert_eq!(*seen.lock_ignore_poison(), vec![96_000]);
    assert_eq!(engine.oversampling_factor(), 1);
}

#[test]
fn an_offline_render_counts_a_plugin_restart_as_a_lost_block() {
    let end = |counter: &str| {
        let counters = DropoutCounters::default();
        let (_, c) = counters
            .named()
            .into_iter()
            .find(|(k, _)| k.name == counter)
            .unwrap();
        c.fetch_add(1, Ordering::Relaxed);
        RenderEnd {
            result: Err(RenderError::Cancelled),
            dropouts: counters.snapshot(),
            stream_error: None,
        }
    };
    assert_eq!(end("plugin_restarts").lost_blocks(), 1);
    assert_eq!(end("lost_effect_lock").lost_blocks(), 1);
    assert_eq!(
        end("xruns").lost_blocks(),
        0,
        "a live-only counter is no gap"
    );
}

mod overs_tests;
