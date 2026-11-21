//! The time gate: three fixture projects (MIDI with expressions and automation, sample clips,
//! a loop range with a tempo change) rendered through the real callback, serial and on the
//! parallel graph, each leaving an event log (every note, expression, controller, clock tick,
//! metronome click, wrap, plugin transport position and clip frame, with the block and the
//! offset in it) and the audio. The FNV-1a hashes of both are pinned, so a later change to how
//! song time becomes frames can show exactly which events moved. Test instruments and effects
//! only, and only `+ - * /` and `sqrt` in their DSP, so the hashes hold on every machine (the
//! engine's own clip fades and pan law are the one libm the audio still passes through).
//! `write_time_gate_logs` (ignored) writes the logs and renders for a difference report.

use super::clip_player_tests::{constant, input, ramp, schedule_at};
use super::graph_fixture::{Fnv, Rng};
use super::sync_latency_tests::slot_of;
use super::*;
use crate::clip_mix::{self, ClipFade};
use crate::effects::{Effect, EffectControl};
use crate::instrument::TransportInfo;
use crate::midi_clip::{
    ExpressionPoint, ExpressionValues, MidiAutomationTarget, NoteExpressionKind,
};
use crate::midi_sync::clock_out::ClockMessage;
use crate::thread_pool::ThreadPool;
use std::fmt;
use std::sync::atomic::AtomicU32;

mod compare;

const RATE: u64 = 48_000;
/// Block sizes, cycled: odd ones so block edges fall everywhere in the song.
const BLOCK_SIZES: [usize; 6] = [256, 480, 177, 1024, 64, 333];

fn block_len(block: usize) -> usize {
    BLOCK_SIZES[block % BLOCK_SIZES.len()]
}

/// The output frame block `block` starts at, when the song plays from frame 0 without a seek.
fn edge_frame(block: usize) -> u64 {
    let cycle: usize = BLOCK_SIZES.iter().sum();
    let whole = (block / BLOCK_SIZES.len() * cycle) as u64;
    whole
        + BLOCK_SIZES[..block % BLOCK_SIZES.len()]
            .iter()
            .sum::<usize>() as u64
}

/// The beat (as a note stores it, `f32`) that `frame` is at, at `tempo` BPM.
fn beat_of_frame(frame: u64, tempo: f64) -> f32 {
    (frame as f64 * tempo / 60.0 / RATE as f64) as f32
}

/// One thing the gate saw. `src` is the track (instrument) or 10 + track (its effect).
#[derive(Clone, Debug, PartialEq)]
enum Ev {
    NoteOn {
        src: u8,
        block: u32,
        off: u32,
        note: u8,
        vel: u8,
    },
    NoteOff {
        src: u8,
        block: u32,
        off: u32,
        note: u8,
        vel: u8,
    },
    Expr {
        src: u8,
        block: u32,
        off: u32,
        note: u8,
        kind: NoteExpressionKind,
        value: f32,
    },
    Cc {
        src: u8,
        block: u32,
        off: u32,
        cc: u8,
        value: u8,
    },
    Bend {
        src: u8,
        block: u32,
        off: u32,
        value: u16,
    },
    /// The transport a plugin sees at the start of a block.
    Position {
        src: u8,
        block: u32,
        beats: f64,
        playhead: u64,
        frame_clock: u64,
        tempo: f32,
        loop_beats: (f64, f64),
        playing: bool,
    },
    /// The automated control value the effect processes with.
    Param {
        src: u8,
        block: u32,
        value: f32,
    },
    Clock {
        block: u32,
        off: u32,
        message: ClockMessage,
    },
    Click {
        block: u32,
        off: u32,
    },
    Playhead {
        block: u32,
        frames: u32,
        before: u64,
        after: u64,
    },
    Wrap {
        block: u32,
        before: u64,
        after: u64,
    },
    /// A clip as the player is given it (frames, resolved in the schedule).
    Clip {
        track: u8,
        id: u64,
        start: i64,
        len: i64,
        source_offset: i64,
        fade_in: i64,
        fade_out: i64,
        declick: i64,
    },
}

impl Ev {
    fn kind(&self) -> &'static str {
        match self {
            Ev::NoteOn { .. } => "note_on",
            Ev::NoteOff { .. } => "note_off",
            Ev::Expr { .. } => "expression",
            Ev::Cc { .. } => "cc",
            Ev::Bend { .. } => "pitch_bend",
            Ev::Position { .. } => "position",
            Ev::Param { .. } => "param",
            Ev::Clock {
                message: ClockMessage::Tick,
                ..
            } => "clock_tick",
            Ev::Clock { .. } => "clock_other",
            Ev::Click { .. } => "click",
            Ev::Playhead { .. } => "playhead",
            Ev::Wrap { .. } => "wrap",
            Ev::Clip { .. } => "clip",
        }
    }
}

impl fmt::Display for Ev {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ev::NoteOn {
                src,
                block,
                off,
                note,
                vel,
            } => {
                write!(f, "b{block} +{off} t{src} on {note} v{vel}")
            }
            Ev::NoteOff {
                src,
                block,
                off,
                note,
                vel,
            } => {
                write!(f, "b{block} +{off} t{src} off {note} v{vel}")
            }
            Ev::Expr {
                src,
                block,
                off,
                note,
                kind,
                value,
            } => write!(
                f,
                "b{block} +{off} t{src} expr {note} {kind:?} {value} ({:08x})",
                value.to_bits()
            ),
            Ev::Cc {
                src,
                block,
                off,
                cc,
                value,
            } => {
                write!(f, "b{block} +{off} t{src} cc{cc} {value}")
            }
            Ev::Bend {
                src,
                block,
                off,
                value,
            } => {
                write!(f, "b{block} +{off} t{src} bend {value}")
            }
            Ev::Position {
                src,
                block,
                beats,
                playhead,
                frame_clock,
                tempo,
                loop_beats,
                playing,
            } => {
                write!(
                    f,
                    "b{block} t{src} pos beats {beats:.9} ({:016x}) playhead {playhead} \
                     clock {frame_clock} tempo {tempo} loop {:.9}..{:.9} playing {playing}",
                    beats.to_bits(),
                    loop_beats.0,
                    loop_beats.1
                )
            }
            Ev::Param { src, block, value } => {
                write!(f, "b{block} t{src} param {value} ({:08x})", value.to_bits())
            }
            Ev::Clock {
                block,
                off,
                message,
            } => write!(f, "b{block} +{off} clock {message:?}"),
            Ev::Click { block, off } => write!(f, "b{block} +{off} click"),
            Ev::Playhead {
                block,
                frames,
                before,
                after,
            } => {
                write!(f, "b{block} playhead {before} + {frames} -> {after}")
            }
            Ev::Wrap {
                block,
                before,
                after,
            } => write!(f, "b{block} wrap {before} -> {after}"),
            Ev::Clip {
                track,
                id,
                start,
                len,
                source_offset,
                fade_in,
                fade_out,
                declick,
            } => {
                write!(
                    f,
                    "t{track} clip {id} start {start} len {len} source {source_offset} \
                     fade_in {fade_in} fade_out {fade_out} declick {declick}"
                )
            }
        }
    }
}

type Log = Arc<Mutex<Vec<Ev>>>;

fn position(src: u8, block: u32, t: &TransportInfo) -> Ev {
    Ev::Position {
        src,
        block,
        beats: t.song_pos_beats,
        playhead: t.playhead_samples,
        frame_clock: t.frame_clock,
        tempo: t.tempo_bpm,
        loop_beats: (t.loop_start_beats, t.loop_end_beats),
        playing: t.playing,
    }
}

// ---- The test instrument and effect ------------------------------------------------------

struct Voice {
    note: u8,
    inc: f32,
    phase: f32,
    env: f32,
    gate: bool,
    vel: f32,
    tuning: f32,
    pressure: f32,
    brightness: f32,
    pan: f32,
}

enum Act {
    On(u8, u8),
    Off(u8),
    Expr(u8, NoteExpressionKind, f32),
    Cc(u8),
    Bend(u16),
}

/// A saw/square voice whose every event takes effect on its own frame, so the audio carries the
/// event frames. Logs what it is told and the transport it is rendered with.
struct GateSynth {
    src: u8,
    log: Log,
    block: Arc<AtomicU32>,
    voices: Vec<Voice>,
    pending: Vec<(u32, Act)>,
    cc_gain: f32,
    bend: f32,
}

impl GateSynth {
    fn new(src: u8, log: Log, block: Arc<AtomicU32>) -> Self {
        Self {
            src,
            log,
            block,
            voices: Vec::new(),
            pending: Vec::new(),
            cc_gain: 1.0,
            bend: 1.0,
        }
    }

    fn block(&self) -> u32 {
        self.block.load(Ordering::SeqCst)
    }

    fn push(&self, ev: Ev) {
        self.log.lock_ignore_poison().push(ev);
    }

    fn apply(&mut self, act: &Act, sample_rate: u32) {
        match *act {
            Act::On(note, vel) => {
                self.voices.retain(|v| v.note != note);
                let mut hz = 440.0f32;
                for _ in 69..note {
                    hz *= 1.059_463_1;
                }
                for _ in note..69 {
                    hz /= 1.059_463_1;
                }
                self.voices.push(Voice {
                    note,
                    inc: hz / sample_rate as f32,
                    phase: 0.0,
                    env: 0.0,
                    gate: true,
                    vel: vel as f32 / 127.0,
                    tuning: 0.0,
                    pressure: 0.0,
                    brightness: 0.5,
                    pan: 0.0,
                });
            }
            Act::Off(note) => {
                if let Some(v) = self
                    .voices
                    .iter_mut()
                    .rev()
                    .find(|v| v.note == note && v.gate)
                {
                    v.gate = false;
                }
            }
            Act::Expr(note, kind, value) => {
                if let Some(v) = self.voices.iter_mut().rev().find(|v| v.note == note) {
                    match kind {
                        NoteExpressionKind::Pan => v.pan = value,
                        NoteExpressionKind::Tuning => v.tuning = value,
                        NoteExpressionKind::Pressure => v.pressure = value,
                        NoteExpressionKind::Brightness => v.brightness = value,
                    }
                }
            }
            Act::Cc(value) => self.cc_gain = value as f32 / 127.0,
            Act::Bend(value) => self.bend = 1.0 + (value as f32 - 8192.0) / 8192.0 * 0.1,
        }
    }
}

impl Instrument for GateSynth {
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_at(note, velocity, 0, 0, false);
    }
    fn note_off(&mut self, note: u8) {
        self.note_off_at(note, 0, 0, 0, false);
    }
    fn note_on_at(&mut self, note: u8, velocity: u8, _channel: u8, off: u32, _live: bool) {
        self.push(Ev::NoteOn {
            src: self.src,
            block: self.block(),
            off,
            note,
            vel: velocity,
        });
        self.pending.push((off, Act::On(note, velocity)));
    }
    fn note_off_at(&mut self, note: u8, velocity: u8, _channel: u8, off: u32, _live: bool) {
        self.push(Ev::NoteOff {
            src: self.src,
            block: self.block(),
            off,
            note,
            vel: velocity,
        });
        self.pending.push((off, Act::Off(note)));
    }
    fn note_expression_at(
        &mut self,
        note: u8,
        _channel: u8,
        _note_id: i32,
        kind: NoteExpressionKind,
        value: f32,
        off: u32,
        _live: bool,
    ) {
        self.push(Ev::Expr {
            src: self.src,
            block: self.block(),
            off,
            note,
            kind,
            value,
        });
        self.pending.push((off, Act::Expr(note, kind, value)));
    }
    fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_at(cc, value, 0, 0, false);
    }
    fn pitch_bend(&mut self, value: u16) {
        self.pitch_bend_at(value, 0, 0, false);
    }
    fn control_change_at(&mut self, cc: u8, value: u8, _channel: u8, off: u32, _live: bool) {
        self.push(Ev::Cc {
            src: self.src,
            block: self.block(),
            off,
            cc,
            value,
        });
        self.pending.push((off, Act::Cc(value)));
    }
    fn pitch_bend_at(&mut self, value: u16, _channel: u8, off: u32, _live: bool) {
        self.push(Ev::Bend {
            src: self.src,
            block: self.block(),
            off,
            value,
        });
        self.pending.push((off, Act::Bend(value)));
    }
    fn render(
        &mut self,
        output: &mut [f32],
        out_channels: usize,
        sample_rate: u32,
        gain_l: f32,
        gain_r: f32,
        transport: &TransportInfo,
    ) {
        self.push(position(self.src, self.block(), transport));
        let frames = output.len() / out_channels;
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_by_key(|(off, _)| *off);
        let mut next = 0;
        for (k, frame) in output.chunks_mut(out_channels).enumerate() {
            while next < pending.len() && (pending[next].0 as usize).min(frames - 1) <= k {
                self.apply(&pending[next].1, sample_rate);
                next += 1;
            }
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for v in self.voices.iter_mut() {
                v.phase += v.inc * (1.0 + v.tuning * 0.057_762_265) * self.bend;
                if v.phase >= 1.0 {
                    v.phase -= 1.0;
                }
                let saw = v.phase * 2.0 - 1.0;
                let square = if v.phase < 0.5 { 1.0 } else { -1.0 };
                let wave = saw * (1.0 - v.brightness) + square * v.brightness;
                if v.gate {
                    v.env = (v.env + 0.02).min(1.0);
                } else {
                    v.env *= 0.997;
                }
                let s = wave * v.env * v.vel * (0.5 + 0.5 * v.pressure) * 0.1 * self.cc_gain;
                l += s * (1.0 - v.pan.max(0.0));
                r += s * (1.0 + v.pan.min(0.0));
            }
            if let [fl, fr, ..] = frame {
                *fl += l * gain_l;
                *fr += r * gain_r;
            }
        }
        self.voices.retain(|v| v.gate || v.env > 1e-5);
        pending.clear();
        self.pending = pending;
    }
    fn reset(&mut self) {
        self.voices.clear();
        self.pending.clear();
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Scales its audio by its one control (0..200 is 0..2x) and logs the value and the transport
/// it gets each block.
struct GateGain {
    src: u8,
    log: Log,
    block: Arc<AtomicU32>,
    control: Arc<AtomicF32>,
}

impl Effect for GateGain {
    fn process(&mut self, buffer: &mut [f32], _channels: usize, _sample_rate: u32) {
        let value = self.control.get();
        let block = self.block.load(Ordering::SeqCst);
        self.log.lock_ignore_poison().push(Ev::Param {
            src: self.src,
            block,
            value,
        });
        let gain = value / 100.0;
        for s in buffer.iter_mut() {
            *s *= gain;
        }
    }
    fn set_transport(&mut self, transport: &TransportInfo, _playhead_samples: u64) {
        let block = self.block.load(Ordering::SeqCst);
        self.log
            .lock_ignore_poison()
            .push(position(self.src, block, transport));
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

// ---- The projects ------------------------------------------------------------------------

struct Project {
    harness: MixHarness,
    logs: Vec<Log>,
    block: Arc<AtomicU32>,
    /// Events known before the first block (the clips as scheduled).
    plan: Vec<Ev>,
    /// (block, BPM): the tempo set just before that block renders.
    tempo_changes: Vec<(usize, f32)>,
    blocks: usize,
}

impl Project {
    /// An empty project; `finish` gives it its tracks once they are built.
    fn start() -> Self {
        Self {
            harness: MixHarness::new(vec![]),
            logs: Vec::new(),
            block: Arc::new(AtomicU32::new(0)),
            plan: Vec::new(),
            tempo_changes: Vec::new(),
            blocks: 0,
        }
    }

    fn finish(&mut self, tracks: Vec<Arc<TrackHandle>>, tempo: f32, song_end: f32, blocks: usize) {
        self.harness = MixHarness::new(tracks);
        self.harness.playing.store(true, Ordering::Relaxed);
        self.harness.publish_tempo(tempo);
        self.harness.song_end_beats.set(song_end);
        self.blocks = blocks;
    }

    fn mixing_track(id: u64) -> Arc<TrackHandle> {
        let track = TrackHandle::new(id);
        track.set_input_gain(100.0);
        track.set_output_gain(100.0);
        track.set_pan(50.0);
        track.set_routes_to_master(true);
        track
    }

    /// A track with a `GateSynth` into Master.
    fn synth_track(&mut self, id: u64) -> Arc<TrackHandle> {
        let log: Log = Arc::default();
        self.logs.push(log.clone());
        let track = Self::mixing_track(id);
        track.set_instrument(Some(Box::new(GateSynth::new(
            id as u8,
            log,
            self.block.clone(),
        ))));
        track
    }

    /// A `GateGain` on `track`; returns its slot id (automation targets it).
    fn gain_effect(&mut self, track: &TrackHandle) -> u64 {
        let log: Log = Arc::default();
        self.logs.push(log.clone());
        let control = EffectControl::new(
            "Amount".into(),
            Arc::new(AtomicF32::new(100.0)),
            0.0,
            200.0,
            100.0,
        );
        let effect = GateGain {
            src: 10 + track.id as u8,
            log,
            block: self.block.clone(),
            control: control.value.clone(),
        };
        let slot = slot_of(Box::new(effect), 0, vec![control]);
        let id = slot.id;
        track.effects.edit(|chain| chain.push(slot));
        id
    }
}

fn pn(note: u8, start: f32, len: f32, vel: u8) -> PlacedMidiNote {
    PlacedMidiNote {
        note,
        start_beat: start,
        length_beats: len,
        velocity: vel,
        release_velocity: vel / 2,
        expressions: Default::default(),
        bypass: false,
    }
}

/// `note` with expression curves of `(offset beats, value)` points; each first point is the
/// value the note-on carries.
fn curved(
    mut note: PlacedMidiNote,
    tuning: &[(f32, f32)],
    pressure: &[(f32, f32)],
    brightness: &[(f32, f32)],
) -> CurvedNote {
    let points = |p: &[(f32, f32)]| -> Vec<ExpressionPoint> {
        p.iter()
            .map(|&(offset_beats, value)| ExpressionPoint {
                offset_beats,
                value,
            })
            .collect()
    };
    note.expressions = ExpressionValues {
        pan: None,
        tuning: tuning.first().map(|p| p.1),
        pressure: pressure.first().map(|p| p.1),
        brightness: brightness.first().map(|p| p.1),
    };
    CurvedNote {
        note,
        curves: [points(tuning), points(pressure), points(brightness)],
    }
}

fn automation_of(
    target: crate::parameters::ParameterId,
    points: &[(f32, f32)],
) -> crate::automation::PlacedAutomationTrack {
    let mut lane = midi_lane(MidiAutomationTarget::Cc(0), points);
    lane.track.target = Some(target);
    lane.track
}

fn lane_on(
    track_id: u64,
    target: MidiAutomationTarget,
    points: &[(f32, f32)],
) -> crate::automation::PlacedMidiAutomation {
    let mut lane = midi_lane(target, points);
    lane.track_id = track_id;
    lane
}

const MIDI_TEMPO: f32 = 117.3;

/// Project 1: four synth tracks at 117.3 BPM (a beat is not a whole number of frames). Notes
/// all over, on and one frame either side of block edges, one ending exactly on an edge; curves
/// of Tuning, Pressure and Brightness inside notes; clip-bound CC and pitch-bend lanes; an
/// Automation track on a test effect's parameter.
fn midi_project() -> Project {
    let mut p = Project::start();
    let tempo = MIDI_TEMPO as f64;
    let t1 = p.synth_track(1);
    let mut rng = Rng::new(0x7157);
    let mut notes: Vec<PlacedMidiNote> = (0..24)
        .map(|_| {
            pn(
                48 + rng.below(24) as u8,
                rng.below(7000) as f32 / 1000.0,
                (100 + rng.below(1500)) as f32 / 1000.0,
                40 + rng.below(80) as u8,
            )
        })
        .collect();
    notes.push(pn(60, 2.0, 1.0, 90));
    notes.push(pn(60, 2.5, 1.0, 70));
    t1.set_midi_notes(notes);

    let t2 = p.synth_track(2);
    t2.set_curved_notes(vec![
        curved(
            pn(62, 0.5, 2.0, 100),
            &[(0.0, 0.0), (0.4, 1.5), (1.1, -2.0)],
            &[(0.0, 0.2), (0.9, 0.9)],
            &[],
        ),
        curved(
            pn(67, 3.1, 1.7, 90),
            &[(0.0, -1.0), (0.77, 0.5), (1.3, 2.25)],
            &[],
            &[(0.0, 0.2), (1.0, 0.9)],
        ),
        CurvedNote::plain(PlacedMidiNote {
            expressions: ExpressionValues {
                pan: Some(-0.5),
                ..Default::default()
            },
            ..pn(55, 5.25, 2.4, 80)
        }),
    ]);

    let t3 = p.synth_track(3);
    let mut edge_notes = Vec::new();
    for (k, block) in [20usize, 60, 120, 301].into_iter().enumerate() {
        let edge = edge_frame(block);
        let long = beat_of_frame(3000, tempo);
        for (j, delta) in [-1i64, 0, 1].into_iter().enumerate() {
            let at = beat_of_frame((edge as i64 + delta) as u64, tempo);
            edge_notes.push(pn(60 + 2 * k as u8 + 4 * j as u8, at, long, 100));
        }
        // Ends exactly on the edge.
        let from = beat_of_frame(edge - 6000, tempo);
        edge_notes.push(pn(
            72 + k as u8,
            from,
            beat_of_frame(edge, tempo) - from,
            85,
        ));
    }
    t3.set_midi_notes(edge_notes);

    let t4 = p.synth_track(4);
    t4.set_midi_notes(vec![
        pn(50, 0.0, 0.25, 110),
        pn(52, 7.5, 0.9, 90),
        pn(48, 4.0, 2.0, 60),
    ]);

    // The test effect sits on track 1.
    let slot_id = p.gain_effect(&t1);
    p.finish(vec![t1, t2, t3, t4], MIDI_TEMPO, 8.5, 520);
    p.harness.automation_tracks.publish(vec![automation_of(
        crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
            0,
        ),
        &[(0.0, 30.0), (2.5, 80.0), (6.0, 55.0), (9.0, 90.0)],
    )]);
    p.harness.midi_automation.publish(vec![
        lane_on(
            1,
            MidiAutomationTarget::Cc(74),
            &[(0.0, 10.0), (1.3, 100.0), (3.7, 20.0), (8.0, 90.0)],
        ),
        lane_on(
            1,
            MidiAutomationTarget::PitchBend,
            &[(0.0, 50.0), (2.2, 70.0), (5.1, 30.0)],
        ),
        lane_on(
            3,
            MidiAutomationTarget::Cc(74),
            &[(0.0, 100.0), (6.0, 40.0)],
        ),
    ]);
    p
}

const CLIP_TEMPO: f32 = 133.0;

/// Project 2: sample clips on four tracks at 133 BPM, the tempo going to 150 mid-play. Fades,
/// a stretched clip (its buffer the stretched length, its beats from the stretch rule), two
/// butt-joined clips, a crossfade over a clip below and a trimmed start.
fn clip_project() -> Project {
    let mut p = Project::start();
    let tempo = CLIP_TEMPO as f64;
    let sample_track =
        |p: &mut Project, id: u64, clips: &[(clip_mix::ClipInput, Arc<AudioBuffer>)]| {
            let schedule = schedule_at(tempo, true, clips);
            for c in &schedule.clips {
                p.plan.push(Ev::Clip {
                    track: id as u8,
                    id: c.clip.id,
                    start: c.clip.start_frame,
                    len: c.clip.len_frames,
                    source_offset: c.clip.source_offset_frames,
                    fade_in: c.clip.fade_in_frames,
                    fade_out: c.clip.fade_out_frames,
                    declick: c.clip.declick_frames,
                });
            }
            let track = Project::mixing_track(id);
            track.set_clip_schedule(schedule);
            track
        };
    // Track 1: a cropped clip with manual fades, then a stretched clip.
    let long = ramp(120_000);
    let mut a = input(1, 0.25, 2.0, &long);
    a.fade_in = ClipFade {
        manual_secs: Some(0.2),
        tension: Some(0.3),
    };
    a.fade_out = ClipFade {
        manual_secs: Some(0.3),
        tension: None,
    };
    let natural = 70_000usize;
    let secs = clip_mix::stretched_source_secs(
        natural as f32 / RATE as f32,
        Some((RATE as u32, natural)),
        1.37,
    );
    let stretched = ramp((secs * RATE as f64).round() as usize);
    let b = input(
        2,
        3.5,
        clip_mix::beats_of_secs(secs, CLIP_TEMPO) as f64,
        &stretched,
    );
    let t1 = sample_track(&mut p, 1, &[(a, long.clone()), (b, stretched)]);
    // Track 2: two clips joined edge to edge.
    let steady = constant(90_000, 0.4);
    let c = input(3, 1.0, 1.37, &steady);
    let d = input(4, c.start_beat + c.length_beats, 1.9, &steady);
    let t2 = sample_track(&mut p, 2, &[(c, steady.clone()), (d, steady)]);
    // Track 3: a clip over another, crossfading with it.
    let under = constant(100_000, -0.3);
    let over = ramp(80_000);
    let e = input(5, 0.0, 3.0, &under);
    let f = input(6, 1.1, 1.3, &over);
    let t3 = sample_track(&mut p, 3, &[(e, under), (f, over)]);
    // Track 4: a trimmed start.
    let mut g = input(7, 4.4, 2.2, &long);
    g.trim_beats = 0.35;
    let t4 = sample_track(&mut p, 4, &[(g, long)]);
    p.finish(vec![t1, t2, t3, t4], CLIP_TEMPO, 16.0, 600);
    p.tempo_changes = vec![(150, 150.0)];
    p
}

const LOOP_BLOCKS: usize = 1000;
const LOOP_TEMPO_CHANGES: [(usize, f32); 3] = [(200, 97.7), (430, 143.1), (700, 120.0)];

fn set_up_loop(harness: &MixHarness) {
    harness.publish_tempo(120.0);
    harness.song_end_beats.set(8.0f32);
    harness.loop_range.store(2.0, 4.0);
    harness
        .midi_clock_out_enabled
        .store(true, Ordering::Relaxed);
}

/// Project 3: two synth tracks looping beats 2..4 from the start, the tempo changing three
/// times while playing (once before a wrap, twice after); notes exactly on the loop start and
/// ending exactly on the loop end, one across each, a curved note across the wrap; MIDI clock
/// out on. The metronome's clicks come from a tracks-free render (`click_events`), so the
/// project's audio hash does not pass through the click's `sin`.
fn loop_project() -> Project {
    let mut p = Project::start();
    let t1 = p.synth_track(1);
    t1.set_midi_notes(vec![
        pn(60, 2.0, 0.5, 100),
        pn(62, 3.5, 0.5, 100),
        pn(64, 3.75, 1.0, 90),
        pn(65, 1.5, 1.0, 80),
        pn(67, 0.0, 0.25, 70),
        pn(69, 2.0, 1.0, 95),
        pn(71, 3.0, 1.0, 85),
    ]);
    let t2 = p.synth_track(2);
    t2.set_curved_notes(vec![
        curved(
            pn(55, 2.5, 1.2, 100),
            &[(0.0, 0.0), (0.5, 2.0), (1.0, -1.0)],
            &[(0.0, 0.1), (0.8, 0.8)],
            &[],
        ),
        CurvedNote::plain(pn(48, 4.0, 1.0, 90)),
    ]);
    p.finish(vec![t1, t2], 120.0, 8.0, LOOP_BLOCKS);
    set_up_loop(&p.harness);
    p.harness.midi_automation.publish(vec![lane_on(
        1,
        MidiAutomationTarget::Cc(74),
        &[(0.0, 20.0), (3.0, 90.0), (8.0, 50.0)],
    )]);
    p.tempo_changes = LOOP_TEMPO_CHANGES.to_vec();
    p
}

// ---- Rendering ----------------------------------------------------------------------------

struct Outcome {
    events: Vec<Ev>,
    audio: Vec<f32>,
    millis: u128,
}

fn graph_on(harness: &MixHarness) {
    harness.enable_graph_for_test(Arc::new(ThreadPool::with_workers(3)), 3, Some(3));
}

fn render(project: Project, parallel: bool) -> Outcome {
    let Project {
        harness,
        logs,
        block,
        plan,
        tempo_changes,
        blocks,
    } = project;
    if parallel {
        graph_on(&harness);
    }
    let started = std::time::Instant::now();
    let mut events = plan;
    let mut audio = Vec::new();
    let mut start = 0u64;
    for b in 0..blocks {
        if let Some(&(_, bpm)) = tempo_changes.iter().find(|(at, _)| *at == b) {
            harness.publish_tempo(bpm);
        }
        block.store(b as u32, Ordering::SeqCst);
        let frames = block_len(b);
        let before = harness.playhead_samples.load(Ordering::Relaxed);
        audio.extend(harness.render_frames(frames));
        let after = harness.playhead_samples.load(Ordering::Relaxed);
        for log in &logs {
            events.append(&mut log.lock_ignore_poison());
        }
        while let Some((due_ns, message)) = harness.midi_clock_out.pop() {
            // The harness never begins a backend callback, so a message's due time is its
            // output frame at 48 kHz, truncated to ns.
            let frame = (due_ns as u128 * RATE as u128).div_ceil(1_000_000_000) as u64;
            events.push(Ev::Clock {
                block: b as u32,
                off: (frame - start) as u32,
                message,
            });
        }
        events.push(Ev::Playhead {
            block: b as u32,
            frames: frames as u32,
            before,
            after,
        });
        if after < before + frames as u64 {
            events.push(Ev::Wrap {
                block: b as u32,
                before,
                after,
            });
        }
        start += frames as u64;
    }
    Outcome {
        events,
        audio,
        millis: started.elapsed().as_millis(),
    }
}

/// The metronome's clicks for project 3's transport: a render with no tracks and the metronome
/// on, the onsets read off the output (a click's first sample is exactly 0, the next is not).
fn click_events(parallel: bool) -> Vec<Ev> {
    let harness = MixHarness::new(vec![]);
    set_up_loop(&harness);
    harness.metronome_enabled.store(true, Ordering::Relaxed);
    harness.playing.store(true, Ordering::Relaxed);
    if parallel {
        graph_on(&harness);
    }
    let mut left = Vec::new();
    for b in 0..LOOP_BLOCKS {
        if let Some(&(_, bpm)) = LOOP_TEMPO_CHANGES.iter().find(|(at, _)| *at == b) {
            harness.publish_tempo(bpm);
        }
        left.extend(harness.render_frames(block_len(b)).chunks(2).map(|f| f[0]));
    }
    let mut events = Vec::new();
    let (mut block, mut block_start) = (0usize, 0usize);
    for i in 0..left.len().saturating_sub(1) {
        while i >= block_start + block_len(block) {
            block_start += block_len(block);
            block += 1;
        }
        if left[i] == 0.0 && left[i + 1] != 0.0 {
            events.push(Ev::Click {
                block: block as u32,
                off: (i - block_start) as u32,
            });
        }
    }
    events
}

/// The three projects' outcomes, by index.
fn run(index: usize, parallel: bool) -> Outcome {
    let project = match index {
        0 => midi_project(),
        1 => clip_project(),
        _ => loop_project(),
    };
    let mut outcome = render(project, parallel);
    if index == 2 {
        outcome.events.extend(click_events(parallel));
    }
    outcome
}

const NAMES: [&str; 3] = ["midi", "clips", "loop"];

fn log_text(events: &[Ev]) -> String {
    events.iter().map(|e| format!("{e}\n")).collect()
}

fn events_hash(events: &[Ev]) -> u64 {
    let mut hash = Fnv::new();
    for byte in log_text(events).bytes() {
        hash.push_u32(byte as u32);
    }
    hash.0
}

fn audio_hash(audio: &[f32]) -> u64 {
    let mut hash = Fnv::new();
    for &s in audio {
        hash.push_f32(s);
    }
    hash.0
}

fn counts(events: &[Ev]) -> std::collections::BTreeMap<&'static str, usize> {
    let mut by_kind = std::collections::BTreeMap::new();
    for e in events {
        *by_kind.entry(e.kind()).or_insert(0) += 1;
    }
    by_kind
}

/// Per project (midi, clips, loop): the hash of the event log and of the audio, pinned after
/// the move onto `time.rs` (plan Z1a); `compare_time_gate_logs` shows what that moved.
// midi: on t1 the newest note owns the key in a same-key overlap (keys 64 and 52): each key's
// final off moved from the earlier, longer note's end to the newer note's own end (2 offs).
const EVENT_HASHES: [u64; 3] = [0x0e9b332413aaf5c0, 0x5201a1b34d978e9d, 0x06c6eade9c5cd43b];
/// Per system: the clips project resamples, and the resampler's `cos`/`powf` come from the
/// platform's C maths library, whose last bits differ between glibc and the MSVC runtime.
#[cfg(not(windows))]
const AUDIO_HASHES: [u64; 3] = [0x9b9a3c41f1a6b745, 0x2300fa1d89adcf91, 0x6390f8e4f233d535];
#[cfg(windows)]
const AUDIO_HASHES: [u64; 3] = [0x9b9a3c41f1a6b745, 0x2cd07bf7f247c34d, 0x6390f8e4f233d535];

#[test]
fn time_gate_event_logs_match() {
    let actual: Vec<u64> = (0..3).map(|i| events_hash(&run(i, false).events)).collect();
    let mismatches: Vec<String> = (0..3)
        .filter(|&i| actual[i] != EVENT_HASHES[i])
        .map(|i| {
            format!(
                "    {:#018x}, // {}, was {:#018x}",
                actual[i], NAMES[i], EVENT_HASHES[i]
            )
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "the event logs changed; hashes now:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn time_gate_audio_matches() {
    let actual: Vec<u64> = (0..3).map(|i| audio_hash(&run(i, false).audio)).collect();
    let mismatches: Vec<String> = (0..3)
        .filter(|&i| actual[i] != AUDIO_HASHES[i])
        .map(|i| {
            format!(
                "    {:#018x}, // {}, was {:#018x}",
                actual[i], NAMES[i], AUDIO_HASHES[i]
            )
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "the audio changed; hashes now:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn the_time_gate_is_the_same_twice() {
    for (i, name) in NAMES.iter().enumerate() {
        let (a, b) = (run(i, false), run(i, false));
        assert_eq!(
            events_hash(&a.events),
            events_hash(&b.events),
            "{} events",
            name
        );
        assert_eq!(audio_hash(&a.audio), audio_hash(&b.audio), "{} audio", name);
    }
}

#[test]
fn the_parallel_graph_gives_the_same_events_and_audio_as_the_serial_mix() {
    for (i, name) in NAMES.iter().enumerate() {
        let (serial, parallel) = (run(i, false), run(i, true));
        assert_eq!(serial.events, parallel.events, "{} events", name);
        assert_eq!(
            audio_hash(&serial.audio),
            audio_hash(&parallel.audio),
            "{} audio",
            name
        );
    }
}

#[test]
fn every_time_gate_project_logs_what_it_is_there_to_pin() {
    let wanted: [&[&str]; 3] = [
        &[
            "note_on",
            "note_off",
            "expression",
            "cc",
            "pitch_bend",
            "position",
            "param",
        ],
        &["clip", "playhead"],
        &[
            "note_on",
            "note_off",
            "expression",
            "clock_tick",
            "clock_other",
            "click",
            "wrap",
            "position",
        ],
    ];
    for (i, name) in NAMES.iter().enumerate() {
        let outcome = run(i, false);
        let seen = counts(&outcome.events);
        for kind in wanted[i] {
            assert!(
                seen.get(kind).copied().unwrap_or(0) > 0,
                "{} logs no {kind}: {seen:?}",
                name
            );
        }
        assert!(
            outcome.audio.iter().any(|&s| s != 0.0),
            "{} is silent",
            name
        );
    }
}

/// Writes each project's event log (text) and render (32-bit float WAV), serial and parallel,
/// to `$SLIMPHONIC_TIME_GATE_DIR`, else `<target dir>/time_gate/`, for the difference report;
/// prints the counts and the time of each render:
/// `cargo test --bin slimphonic write_time_gate_logs -- --ignored --nocapture`
#[test]
#[ignore = "writes files for the step-zero difference report"]
fn write_time_gate_logs() {
    let dir = std::env::var_os("SLIMPHONIC_TIME_GATE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("CARGO_TARGET_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target"))
                .join("time_gate")
        });
    std::fs::create_dir_all(&dir).unwrap();
    for (i, name) in NAMES.iter().enumerate() {
        for (parallel, tag) in [(false, "serial"), (true, "parallel")] {
            let outcome = run(i, parallel);
            let stem = format!("{}_{tag}", name);
            std::fs::write(dir.join(format!("{stem}.log")), log_text(&outcome.events)).unwrap();
            wav_writer::write_wav_f32(
                &dir.join(format!("{stem}.wav")),
                2,
                RATE as u32,
                &outcome.audio,
            )
            .unwrap();
            eprintln!(
                "{stem}: {} ms, events {:#018x}, audio {:#018x}, {:?}",
                outcome.millis,
                events_hash(&outcome.events),
                audio_hash(&outcome.audio),
                counts(&outcome.events)
            );
        }
    }
    eprintln!("written to {}", dir.display());
}
