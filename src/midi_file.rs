//! A minimal Standard MIDI File (SMF) codec: just enough to round-trip a
//! channel's piano-roll notes as a real, genuinely interchangeable `.mid`
//! file (Type 0, single track) — not a project-specific format. Handles
//! note on/off, a tempo meta event, and running status on read; anything
//! fancier (multiple tracks, SMPTE division, other meta/sysex events) is
//! skipped rather than misparsed.
//!
//! A note's own tuning, pressure and brightness (CC74) travel as MPE (MIDI Polyphonic Expression,
//! MMA RP-053), the standard other DAWs read and write: when any note carries one,
//! the file opens with the MPE Configuration Message (a lower zone of 15 member
//! channels) and each member channel's pitch-bend range (RPN 0, ±12, ±48 when a tuning needs it), every
//! note sounds on a member channel of its own, and its pitch bend, channel pressure and CC74
//! go just before its note-on, the later points of its curves at their ticks. A file with no tuning, pressure or brightness is written exactly as
//! before. On read, a note on a member channel takes the bend and pressure in force at
//! its note-on; a bend, pressure or CC74 arriving while notes sound on a member channel adds
//! a point to the curve of every note sounding on it. The writer does the same for a curve's
//! later points, except for two notes that share a member channel (more than fifteen at
//! once): their start values are written, their in-note points are not, with one warning.
//!
//! `read_smf` is lenient by design for *malformed* input too, not just
//! unsupported features: a truncated or corrupted track stops cleanly
//! and reports what happened via `LoadWarnings` rather than either
//! panicking (every read goes through a bounds-checked `Cursor`) or
//! silently dropping the rest of the file. See `plans/20260924.UntrustedInputHardening.md`.

use crate::load_safety::LoadWarnings;
use crate::midi_clip::{ExpressionPoint, NoteExpression, NoteExpressionKind};
use crate::time_signature::TimeSignature;
use std::io;
use std::path::Path;

const TICKS_PER_QUARTER: u32 = 480;

pub struct SmfNote {
    pub note: u8,
    pub start_beat: f32,
    pub length_beats: f32,
    pub velocity: u8,
    /// The note-off's velocity; 64 for a note ended by a note-on with
    /// velocity 0, which carries none.
    pub release_velocity: u8,
    /// The note's Tuning (MPE pitch bend, semitones within ±`MPE_WIDE_BEND_RANGE`), Pressure
    /// (channel pressure) and Brightness (CC74) curves; a kind without an entry is neutral.
    /// Pan lives in project.json, not here.
    pub expressions: Vec<NoteExpression>,
}

/// The kinds a `.mid` carries.
const SMF_KINDS: [NoteExpressionKind; 3] = [
    NoteExpressionKind::Tuning,
    NoteExpressionKind::Pressure,
    NoteExpressionKind::Brightness,
];

/// The pitch-bend range written for every member channel, in semitones, unless a note's
/// tuning needs the wider one.
const MPE_BEND_RANGE: f32 = 12.0;
/// The wide range: the Tuning expression's own.
const MPE_WIDE_BEND_RANGE: f32 = 48.0;
/// Member channels of the MPE lower zone: MIDI channels 2..16 (indices 1..=15).
const MPE_MEMBERS: u8 = 15;

impl SmfNote {
    /// A clip note as written to a file: its Tuning, Pressure and Brightness curves.
    pub fn of(n: &crate::midi_clip::MidiNote) -> Self {
        SmfNote {
            note: n.note,
            start_beat: n.start_beat,
            length_beats: n.length_beats,
            velocity: n.velocity,
            release_velocity: n.release_velocity,
            expressions: n
                .expressions
                .iter()
                .filter(|e| SMF_KINDS.contains(&e.kind))
                .cloned()
                .collect(),
        }
    }

    /// The curve of `kind`, empty when the note has none.
    fn curve(&self, kind: NoteExpressionKind) -> &[ExpressionPoint] {
        self.expressions
            .iter()
            .find(|e| e.kind == kind)
            .map_or(&[], |e| &e.points)
    }

    /// The clip note this file note becomes, numbered `id`.
    pub fn into_note(self, id: u64) -> crate::midi_clip::MidiNote {
        let mut note = crate::midi_clip::MidiNote {
            id,
            note: self.note,
            start_beat: self.start_beat,
            length_beats: self.length_beats,
            velocity: self.velocity,
            release_velocity: self.release_velocity,
            expressions: Vec::new(),
        };
        for kind in SMF_KINDS {
            let (lo, hi) = kind.range();
            let mut points: Vec<ExpressionPoint> = self
                .curve(kind)
                .iter()
                .filter(|p| !p.value.is_nan() && p.offset_beats.is_finite())
                .map(|p| ExpressionPoint {
                    offset_beats: p.offset_beats.max(0.0),
                    value: p.value.clamp(lo, hi),
                })
                .collect();
            points.sort_by(|a, b| a.offset_beats.total_cmp(&b.offset_beats));
            // The first point is at the note's start; a curve flat at neutral is no entry.
            if let Some(first) = points.first_mut() {
                first.offset_beats = 0.0;
            }
            if points.iter().all(|p| p.value == kind.default_value()) {
                continue;
            }
            note.expressions.push(NoteExpression { kind, points });
        }
        note
    }
}

/// A note's MPE pitch-bend value for `tuning` semitones, 14 bits, 8192 centre.
fn bend_value(tuning: f32, range: f32) -> u16 {
    (8192.0 + (tuning / range * 8192.0).round()).clamp(0.0, 16383.0) as u16
}

/// A sounding note on read: start tick, velocity, and its tuning, pressure and brightness
/// curves (the `SMF_KINDS` order), each starting with its value at the note-on.
struct HeldNote {
    start: u32,
    velocity: u8,
    curves: [Vec<ExpressionPoint>; 3],
}

/// Adds a point to a curve being read: at the same offset it replaces the last one, an
/// unchanged value adds nothing.
fn push_point(points: &mut Vec<ExpressionPoint>, offset_beats: f32, value: f32) {
    match points.last_mut() {
        Some(last) if last.offset_beats == offset_beats => last.value = value,
        Some(last) if last.value == value => {}
        _ => points.push(ExpressionPoint {
            offset_beats,
            value,
        }),
    }
}

fn beat_to_ticks(beat: f32) -> u32 {
    (beat.max(0.0) * TICKS_PER_QUARTER as f32).round() as u32
}

/// The order the loader numbers a clip's notes in, and the saver predicts:
/// what survives a trip through the SMF's ticks (start, pitch, end,
/// velocities), so the project file can name a note by the id it will have
/// after loading.
pub fn order_key(n: &SmfNote) -> (u32, u8, u32, u8, u8) {
    order_key_of(
        n.note,
        n.start_beat,
        n.length_beats,
        n.velocity,
        n.release_velocity,
    )
}

/// [`order_key`] of a clip's note, without building its `SmfNote`.
pub(crate) fn clip_note_order_key(n: &crate::midi_clip::MidiNote) -> (u32, u8, u32, u8, u8) {
    order_key_of(
        n.note,
        n.start_beat,
        n.length_beats,
        n.velocity,
        n.release_velocity,
    )
}

fn order_key_of(
    note: u8,
    start_beat: f32,
    length_beats: f32,
    velocity: u8,
    release_velocity: u8,
) -> (u32, u8, u32, u8, u8) {
    let start = beat_to_ticks(start_beat);
    let end = beat_to_ticks(start_beat + length_beats).max(start + 1);
    (start, note, end, velocity.max(1), release_velocity.min(127))
}

fn write_vlq(buf: &mut Vec<u8>, value: u32) {
    let mut bytes = vec![(value & 0x7F) as u8];
    let mut v = value >> 7;
    while v > 0 {
        bytes.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
    bytes.reverse();
    buf.extend_from_slice(&bytes);
}

/// The Marker (`FF 06`) texts a clip's loop is stored under: the end and
/// (when not the clip's start) the start of the looped region. Standard
/// meta events, so the file stays a plain SMF -- other software shows
/// them as markers, and "loopStart"/"loopEnd" is the common convention
/// loop-aware players read.
const LOOP_END_MARKER: &str = "loopEnd";
const LOOP_START_MARKER: &str = "loopStart";

/// What `read_smf` gets back out of a file.
pub struct SmfContents {
    pub notes: Vec<SmfNote>,
    /// The first tempo meta event, if any. Unused by the app (a clip
    /// plays at the project's tempo); the round-trip tests check it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub tempo_bpm: Option<f32>,
    /// The first time-signature meta event, if any. Unused by the app (a
    /// clip plays in the project's meter); the round-trip tests check it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub time_signature: Option<TimeSignature>,
    /// A `loopEnd` marker's position, in beats.
    pub loop_end_beat: Option<f32>,
    /// A `loopStart` marker's position, in beats.
    pub loop_start_beat: Option<f32>,
}

/// The tempo a clip's `.mid` file carries: the song's tempo map as seen from the beat where
/// the clip starts on the song. A flat map is the one tempo event the file always had.
#[derive(Clone, Debug)]
pub(crate) struct ClipTempo {
    map: crate::tempo_map::TempoMap,
    offset_beat: f64,
}

/// A ramp is written as steps no more than this many BPM apart.
const RAMP_STEP_BPM: f64 = 0.5;

impl ClipTempo {
    /// The map from song beat `offset_beat` on (beat 0 of the file).
    pub(crate) fn seen_from(map: &crate::tempo_map::TempoMap, offset_beat: f32) -> Self {
        Self {
            map: map.clone(),
            offset_beat: f64::from(offset_beat.max(0.0)),
        }
    }

    /// `(tick, micros per quarter)` over the first `len_beats` of the file, the first at tick 0.
    /// A ramp segment is cut into steps of at most [`RAMP_STEP_BPM`] (one tick at the
    /// finest), so the written tempo stays within that of the ramp.
    fn events(&self, len_beats: f32) -> Vec<(u32, u32)> {
        let micros = |bpm: f64| crate::time::micros_per_quarter(bpm.max(1.0));
        let (map, offset) = (&self.map, self.offset_beat);
        let end = offset + f64::from(len_beats);
        let mut at: Vec<(f64, u32)> = vec![(offset, micros(map.bpm_at(offset)))];
        for seg in &map.segments {
            let mut t = seg.start_beat.max(offset);
            let step = if seg.from_bpm == seg.to_bpm {
                f64::INFINITY
            } else {
                let slope = (seg.to_bpm - seg.from_bpm).abs() / (seg.end_beat - seg.start_beat);
                (RAMP_STEP_BPM / slope).max(1.0 / f64::from(TICKS_PER_QUARTER))
            };
            while t < seg.end_beat.min(end) {
                at.push((t, micros(map.bpm_at(t))));
                t += step;
            }
        }
        if let Some(last) = map
            .segments
            .last()
            .filter(|s| s.end_beat > offset && s.end_beat < end)
        {
            at.push((last.end_beat, micros(map.bpm_at(last.end_beat))));
        }
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(at.len());
        for (beat, m) in at {
            let tick = beat_to_ticks(((beat - offset) as f32).max(0.0));
            match out.last_mut() {
                Some(prev) if prev.0 == tick => prev.1 = m,
                Some(prev) if prev.1 == m => {}
                _ => out.push((tick, m)),
            }
        }
        out
    }
}

impl From<f32> for ClipTempo {
    fn from(bpm: f32) -> Self {
        Self {
            map: crate::tempo_map::TempoMap::flat(f64::from(bpm.max(1.0))),
            offset_beat: 0.0,
        }
    }
}

/// Writes `notes` as a Type-0 SMF at `path`, with tempo and time-signature
/// meta events so the
/// file is meaningful on its own if opened elsewhere — standalone note
/// data with no reference back to whatever instrument last played it —
/// and, for a clip with a loop `(start, end)`, a `loopEnd` marker (plus a
/// `loopStart` one when the start isn't the clip's start). The file's
/// total length (its End of Track position) is padded out to a whole
/// number of the meter's bars (`TimeSignature::quarters_per_bar`, the SMF
/// division being ticks per quarter like an engine beat) covering the last
/// note's end (and the loop end), not just cut off right after it. `Ok(Some)` carries one
/// warning for the caller to show (curves that could not be written).
#[cfg(test)]
pub fn write_smf(
    path: &Path,
    notes: &[SmfNote],
    tempo: impl Into<ClipTempo>,
    meter: TimeSignature,
    loop_beats: Option<(f32, f32)>,
) -> io::Result<Option<String>> {
    let (file, lost) = smf_bytes(notes, tempo, meter, loop_beats);
    crate::platform::fs::write_atomic(path, &file, crate::platform::fs::Durability::Synced)?;
    Ok(lost)
}

/// The file `write_smf` writes, and its warning, without touching the disk: the save compares
/// it with what it wrote last time.
pub fn smf_bytes(
    notes: &[SmfNote],
    tempo: impl Into<ClipTempo>,
    meter: TimeSignature,
    loop_beats: Option<(f32, f32)>,
) -> (Vec<u8>, Option<String>) {
    let tempo = tempo.into();
    // At one tick: the MPE setup, then note-offs, then bends, pressures and markers, then
    // note-ons, so a channel freed and reused on the same tick (a note clipped at the next
    // one) ends, retunes and starts in that order.
    const SETUP: u8 = 0;
    const OFF: u8 = 1;
    const CONTROL: u8 = 2;
    const ON: u8 = 3;
    struct Ev {
        tick: u32,
        order: u8,
        bytes: Vec<u8>,
    }
    let non_neutral = |n: &SmfNote, kind: NoteExpressionKind| {
        n.curve(kind)
            .iter()
            .any(|p| p.value != kind.default_value())
    };
    let mpe = notes
        .iter()
        .any(|n| SMF_KINDS.iter().any(|&k| non_neutral(n, k)));
    // A neutral brightness is written too once any note is not, so a reused channel does
    // not carry the last note's CC74.
    let any_brightness = notes
        .iter()
        .any(|n| non_neutral(n, NoteExpressionKind::Brightness));
    let wide = notes.iter().any(|n| {
        n.curve(NoteExpressionKind::Tuning)
            .iter()
            .any(|p| p.value.abs() > MPE_BEND_RANGE)
    });
    let bend_range = if wide {
        MPE_WIDE_BEND_RANGE
    } else {
        MPE_BEND_RANGE
    };
    let mut events: Vec<Ev> = Vec::with_capacity(notes.len() * 4 + 80);
    if mpe {
        let cc = |channel: u8, controller: u8, value: u8| Ev {
            tick: 0,
            order: SETUP,
            bytes: vec![0xB0 | channel, controller, value],
        };
        // MPE Configuration Message on the master channel: RPN 6, 15 member channels.
        for (controller, value) in [(101, 0), (100, 6), (6, MPE_MEMBERS), (101, 127), (100, 127)] {
            events.push(cc(0, controller, value));
        }
        // Each member channel's pitch-bend range, RPN 0.
        for channel in 1..=MPE_MEMBERS {
            for (controller, value) in [
                (101, 0),
                (100, 0),
                (6, bend_range as u8),
                (38, 0),
                (101, 127),
                (100, 127),
            ] {
                events.push(cc(channel, controller, value));
            }
        }
    }
    // Each note's member channel: the next one free at its start, round robin; with all
    // fifteen sounding, the one that frees soonest is shared.
    let mut channel_of = vec![0u8; notes.len()];
    // Notes sounding together on one channel (more than fifteen at once).
    let mut shares_channel = vec![false; notes.len()];
    if mpe {
        let mut order: Vec<usize> = (0..notes.len()).collect();
        order.sort_by_key(|&i| (beat_to_ticks(notes[i].start_beat), notes[i].note));
        let mut busy_until = [0u32; MPE_MEMBERS as usize];
        let mut next = 0usize;
        for i in order {
            let n = &notes[i];
            let start = beat_to_ticks(n.start_beat);
            let end = beat_to_ticks(n.start_beat + n.length_beats).max(start + 1);
            let members = MPE_MEMBERS as usize;
            let slot = (0..members)
                .map(|k| (next + k) % members)
                .find(|&c| busy_until[c] <= start)
                .unwrap_or_else(|| (0..members).min_by_key(|&c| busy_until[c]).unwrap_or(0));
            busy_until[slot] = busy_until[slot].max(end);
            next = (slot + 1) % members;
            channel_of[i] = slot as u8 + 1;
        }
    }
    let tick_span = |n: &SmfNote| {
        let start = beat_to_ticks(n.start_beat);
        (
            start,
            beat_to_ticks(n.start_beat + n.length_beats).max(start + 1),
        )
    };
    if mpe {
        for channel in 1..=MPE_MEMBERS {
            // (end, note) of the notes still sounding on this channel.
            let mut sounding: Vec<(u32, usize)> = Vec::new();
            let mut on_channel: Vec<usize> = (0..notes.len())
                .filter(|&i| channel_of[i] == channel)
                .collect();
            on_channel.sort_by_key(|&i| tick_span(&notes[i]).0);
            for i in on_channel {
                let (start, end) = tick_span(&notes[i]);
                sounding.retain(|&(e, _)| e > start);
                if !sounding.is_empty() {
                    shares_channel[i] = true;
                    for &(_, j) in &sounding {
                        shares_channel[j] = true;
                    }
                }
                sounding.push((end, i));
            }
        }
    }
    let mut lost_curves = false;
    let mut last_end_beat = 0.0f32;
    for (i, (n, &channel)) in notes.iter().zip(&channel_of).enumerate() {
        let (start, end) = tick_span(n);
        if mpe {
            let first = |kind: NoteExpressionKind| {
                n.curve(kind)
                    .first()
                    .map_or(kind.default_value(), |p| p.value)
            };
            // One message of `kind` carrying `value`, on this note's member channel.
            let message = |kind: NoteExpressionKind, value: f32| match kind {
                NoteExpressionKind::Tuning => {
                    let bend = bend_value(value, bend_range);
                    vec![0xE0 | channel, (bend & 0x7F) as u8, (bend >> 7) as u8]
                }
                NoteExpressionKind::Pressure => {
                    vec![
                        0xD0 | channel,
                        (value.clamp(0.0, 1.0) * 127.0).round() as u8,
                    ]
                }
                _ => vec![
                    0xB0 | channel,
                    74,
                    crate::midi_clip::cc74_from_brightness(value),
                ],
            };
            for kind in SMF_KINDS {
                if kind == NoteExpressionKind::Brightness && !any_brightness {
                    continue;
                }
                events.push(Ev {
                    tick: start,
                    order: CONTROL,
                    bytes: message(kind, first(kind)),
                });
                for p in n.curve(kind).iter().skip(1) {
                    let tick =
                        start + (p.offset_beats.max(0.0) * TICKS_PER_QUARTER as f32).round() as u32;
                    if tick <= start || tick >= end {
                        continue;
                    }
                    if shares_channel[i] {
                        lost_curves = true;
                        continue;
                    }
                    events.push(Ev {
                        tick,
                        order: CONTROL,
                        bytes: message(kind, p.value),
                    });
                }
            }
        }
        events.push(Ev {
            tick: start,
            order: ON,
            bytes: vec![0x90 | channel, n.note, n.velocity.max(1)],
        });
        events.push(Ev {
            tick: end,
            order: OFF,
            bytes: vec![0x80 | channel, n.note, n.release_velocity.min(127)],
        });
        last_end_beat = last_end_beat.max(n.start_beat + n.length_beats);
    }
    let marker = |text: &str, beat: f32| {
        let mut bytes = vec![0xFF, 0x06];
        write_vlq(&mut bytes, text.len() as u32);
        bytes.extend_from_slice(text.as_bytes());
        Ev {
            tick: beat_to_ticks(beat),
            order: CONTROL,
            bytes,
        }
    };
    if let Some((loop_start, loop_end)) = loop_beats.filter(|&(_, end)| end > 0.0) {
        if loop_start > 0.0 {
            events.push(marker(LOOP_START_MARKER, loop_start));
        }
        events.push(marker(LOOP_END_MARKER, loop_end));
        last_end_beat = last_end_beat.max(loop_end);
    }

    let bar_beats = meter.bar_beats();
    let bars = (last_end_beat / bar_beats).ceil().max(1.0);
    let track_end_tick = beat_to_ticks(bars * bar_beats);

    // The first tempo goes in the header; a changing map adds the rest in time order.
    let tempo_events = tempo.events(bars * bar_beats);
    let micros_per_quarter = tempo_events[0].1;
    for &(tick, micros) in &tempo_events[1..] {
        events.push(Ev {
            tick,
            order: SETUP,
            bytes: vec![
                0xFF,
                0x51,
                0x03,
                (micros >> 16) as u8,
                (micros >> 8) as u8,
                micros as u8,
            ],
        });
    }
    events.sort_by_key(|e| (e.tick, e.order));

    let mut track = Vec::new();
    write_vlq(&mut track, 0);
    track.extend_from_slice(&[0xFF, 0x51, 0x03]);
    track.push((micros_per_quarter >> 16) as u8);
    track.push((micros_per_quarter >> 8) as u8);
    track.push(micros_per_quarter as u8);
    // FF 58: numerator, log2 denominator, MIDI clocks per metronome click
    // (one beat unit at 24 per quarter), 32nds per quarter.
    let click_clocks = (meter.beat_unit() * 24.0).round().clamp(1.0, 255.0) as u8;
    write_vlq(&mut track, 0);
    track.extend_from_slice(&[
        0xFF,
        0x58,
        0x04,
        meter.num.clamp(1, 255) as u8,
        meter.den.max(1).ilog2() as u8,
        click_clocks,
        8,
    ]);

    let mut last_tick = 0u32;
    for e in &events {
        write_vlq(&mut track, e.tick - last_tick);
        track.extend_from_slice(&e.bytes);
        last_tick = e.tick;
    }
    write_vlq(&mut track, track_end_tick.saturating_sub(last_tick));
    track.extend_from_slice(&[0xFF, 0x2F, 0x00]); // end of track

    let mut file = Vec::new();
    file.extend_from_slice(b"MThd");
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes()); // format 0
    file.extend_from_slice(&1u16.to_be_bytes()); // ntrks
    file.extend_from_slice(&(TICKS_PER_QUARTER as u16).to_be_bytes());
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&(track.len() as u32).to_be_bytes());
    file.extend_from_slice(&track);

    let warning = lost_curves.then(|| {
        "notes sharing an MPE channel (more than fifteen sounding at once) lost their \
         in-note expression curves; their start values were kept"
            .to_string()
    });
    (file, warning)
}

/// Sounding notes by (channel, key), oldest first: overlapping notes of one key (the piano roll
/// allows them) each end at their own note-off, first in, first out.
type HeldNotes = std::collections::HashMap<(u8, u8), std::collections::VecDeque<HeldNote>>;

/// A bend (curve 0), pressure (1) or CC74 (2) value arriving on a member channel: a point on
/// the curve of every note sounding on it, `tick - start` after its note-on.
fn add_points(
    active: &mut HeldNotes,
    channel: u8,
    tick: u32,
    division: u32,
    curve: usize,
    value: f32,
) {
    for held in active
        .iter_mut()
        .filter(|(&(ch, _), _)| ch == channel)
        .flat_map(|(_, queue)| queue.iter_mut())
        .filter(|h| h.start <= tick)
    {
        let offset = (tick - held.start) as f32 / division as f32;
        push_point(&mut held.curves[curve], offset, value);
    }
}

/// A bounds-checked read cursor over one track's own byte range — every
/// read returns `None` instead of panicking once it runs past the end,
/// replacing this file's old raw `data[pos]`/`data[pos + 1]` indexing,
/// which had no consistent bounds check before most per-event reads
/// (found by an adversarial performance review). Kept private to this
/// file, not extracted into a shared crate: no second binary-format
/// consumer exists yet, and this project's own convention is to extract
/// on the *second* real use, not preemptively.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn peek_u8(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// `None` (and the cursor left unmoved) if `n` bytes aren't actually
    /// available — never partially advances.
    fn skip(&mut self, n: usize) -> Option<()> {
        let new_pos = self.pos.checked_add(n)?;
        if new_pos > self.data.len() {
            return None;
        }
        self.pos = new_pos;
        Some(())
    }

    fn read_vlq(&mut self) -> Option<u32> {
        let mut value = 0u32;
        loop {
            let b = self.read_u8()?;
            value = (value << 7) | (b & 0x7F) as u32;
            if b & 0x80 == 0 {
                break;
            }
        }
        Some(value)
    }
}

/// Reads notes (and, if present, the first tempo meta event) back out of an
/// SMF. Lenient: merges all tracks' note events together and skips event
/// types it doesn't need, so files from other tools still load. Also
/// lenient about *malformed* input: a track that runs out of bytes
/// mid-event stops there (keeping whatever complete events it already
/// parsed) and moves on to the next track, rather than aborting the
/// whole file — the caller decides what to do with the returned
/// `LoadWarnings` (see that type's own doc comment for why this isn't
/// just silently dropped).
pub fn read_smf(path: &Path) -> io::Result<(SmfContents, LoadWarnings)> {
    let data = std::fs::read(path)?;
    let mut warnings = LoadWarnings::default();
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a MIDI file",
        ));
    }
    // The 14-byte fixed header is already provably in bounds by the
    // check just above; only the variable-length per-track content
    // below needs the cursor treatment. The header's own length (6 today,
    // longer allowed for future fields) says where the tracks start.
    let header_len = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if header_len < 6 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "MIDI header too short",
        ));
    }
    let ntrks = u16::from_be_bytes([data[10], data[11]]);
    let division = u16::from_be_bytes([data[12], data[13]]).max(1) as u32;
    let mut pos = 8usize.saturating_add(header_len);

    let neutral_brightness = NoteExpressionKind::Brightness.default_value();
    let mut notes = Vec::new();
    let mut tempo_bpm = None;
    let mut time_signature = None;
    let mut loop_end_beat = None;
    let mut loop_start_beat = None;
    // Sounding notes by (channel, key).
    let mut active = HeldNotes::new();
    // MPE: the member channels of the lower zone once its configuration message is read,
    // each channel's selected RPN, pitch-bend range, bend and pressure.
    let mut mpe_members = 0u8;
    let mut rpn = [(127u8, 127u8); 16];
    let mut bend_range = [2.0f32; 16];
    let mut bend = [8192u16; 16];
    let mut pressure = [0.0f32; 16];
    let mut brightness = [neutral_brightness; 16];
    let mut tunings_clamped = false;

    for track_index in 0..ntrks.max(1) {
        if pos + 8 > data.len() || &data[pos..pos + 4] != b"MTrk" {
            break;
        }
        pos += 4;
        let track_len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let track_end = (pos + track_len).min(data.len());

        let mut cursor = Cursor {
            data: &data[..track_end],
            pos,
        };
        let mut tick = 0u32;
        let mut running_status = 0u8;
        let mut truncated = false;

        'events: while cursor.pos < track_end {
            let Some(delta) = cursor.read_vlq() else {
                truncated = true;
                break 'events;
            };
            // Saturating: a crafted file's deltas can sum past `u32::MAX`.
            tick = tick.saturating_add(delta);

            let Some(peek) = cursor.peek_u8() else {
                truncated = true;
                break 'events;
            };
            let status = if peek & 0x80 != 0 {
                cursor.pos += 1; // consume the byte just peeked
                running_status = peek;
                peek
            } else {
                running_status
            };

            if status == 0xFF {
                let (Some(meta_type), Some(len)) = (cursor.read_u8(), cursor.read_vlq()) else {
                    truncated = true;
                    break 'events;
                };
                let len = len as usize;
                if meta_type == 0x51 && len == 3 {
                    let (Some(b0), Some(b1), Some(b2)) =
                        (cursor.read_u8(), cursor.read_u8(), cursor.read_u8())
                    else {
                        truncated = true;
                        break 'events;
                    };
                    let micros = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
                    tempo_bpm = Some(60_000_000.0 / micros.max(1) as f32);
                } else if meta_type == 0x58 && len == 4 {
                    let start = cursor.pos;
                    if cursor.skip(len).is_none() {
                        truncated = true;
                        break 'events;
                    }
                    let (num, den_pow) = (cursor.data[start], cursor.data[start + 1]);
                    if time_signature.is_none() && den_pow < 32 {
                        time_signature = Some(TimeSignature::new(num as u32, 1 << den_pow));
                    }
                } else if meta_type == 0x06 {
                    let start = cursor.pos;
                    if cursor.skip(len).is_none() {
                        truncated = true;
                        break 'events;
                    }
                    let text = &cursor.data[start..cursor.pos];
                    let beat = tick as f32 / division as f32;
                    if text.eq_ignore_ascii_case(LOOP_END_MARKER.as_bytes()) {
                        loop_end_beat = Some(beat);
                    } else if text.eq_ignore_ascii_case(LOOP_START_MARKER.as_bytes()) {
                        loop_start_beat = Some(beat);
                    }
                } else if cursor.skip(len).is_none() {
                    truncated = true;
                    break 'events;
                }
            } else if status == 0xF0 || status == 0xF7 {
                let Some(len) = cursor.read_vlq() else {
                    truncated = true;
                    break 'events;
                };
                if cursor.skip(len as usize).is_none() {
                    truncated = true;
                    break 'events;
                }
            } else {
                let hi = status & 0xF0;
                let data_len = match hi {
                    0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 2,
                    0xC0 | 0xD0 => 1,
                    _ => 0,
                };
                // Only actually read bytes a real data_len calls for --
                // the original raw-indexing version read one byte
                // unconditionally even for the (rare) data_len == 0
                // "unrecognized status" case, which could itself run
                // past the end of a track that ends immediately after
                // such a status byte.
                let mut note = 0u8;
                let mut vel = 0u8;
                if data_len >= 1 {
                    match cursor.read_u8() {
                        Some(b) => note = b,
                        None => {
                            truncated = true;
                            break 'events;
                        }
                    }
                }
                if data_len >= 2 {
                    match cursor.read_u8() {
                        Some(b) => vel = b,
                        None => {
                            truncated = true;
                            break 'events;
                        }
                    }
                }

                // A data byte with the high bit set is a status byte: malformed,
                // and a key >= 128 would never get a note-off scheduled.
                if (note | vel) & 0x80 != 0 {
                    truncated = true;
                    break 'events;
                }

                let channel = status & 0x0F;
                let member = mpe_members > 0 && (1..=mpe_members).contains(&channel);
                if hi == 0xB0 {
                    let c = usize::from(channel);
                    match note {
                        101 => rpn[c].0 = vel,
                        100 => rpn[c].1 = vel,
                        6 if rpn[c] == (0, 6) && channel == 0 => {
                            mpe_members = vel.min(MPE_MEMBERS);
                            // A member channel's range is 48 semitones until its RPN 0.
                            for range in bend_range.iter_mut().skip(1) {
                                *range = 48.0;
                            }
                        }
                        6 if rpn[c] == (0, 0) => bend_range[c] = f32::from(vel),
                        74 => {
                            let value = crate::midi_clip::brightness_from_cc74(vel);
                            brightness[c] = value;
                            if member {
                                add_points(&mut active, channel, tick, division, 2, value);
                            }
                        }
                        _ => {}
                    }
                } else if hi == 0xE0 {
                    let value = (u16::from(vel) << 7) | u16::from(note);
                    let c = usize::from(channel);
                    bend[c] = value;
                    if member {
                        let semitones = (f32::from(value) - 8192.0) / 8192.0 * bend_range[c];
                        if semitones.abs() > MPE_WIDE_BEND_RANGE {
                            tunings_clamped = true;
                        }
                        let tuning = semitones.clamp(-MPE_WIDE_BEND_RANGE, MPE_WIDE_BEND_RANGE);
                        // To the cent: a 14-bit bend gives back what was written.
                        let tuning = (tuning * 100.0).round() / 100.0;
                        add_points(&mut active, channel, tick, division, 0, tuning);
                    }
                } else if hi == 0xD0 {
                    let value = f32::from(note.min(127)) / 127.0;
                    pressure[usize::from(channel)] = value;
                    if member {
                        add_points(&mut active, channel, tick, division, 1, value);
                    }
                } else if hi == 0x90 && vel > 0 {
                    let starts = if member {
                        let c = usize::from(channel);
                        let semitones = (f32::from(bend[c]) - 8192.0) / 8192.0 * bend_range[c];
                        if semitones.abs() > MPE_WIDE_BEND_RANGE {
                            tunings_clamped = true;
                        }
                        let tuning = semitones.clamp(-MPE_WIDE_BEND_RANGE, MPE_WIDE_BEND_RANGE);
                        [(tuning * 100.0).round() / 100.0, pressure[c], brightness[c]]
                    } else {
                        [0.0, 0.0, neutral_brightness]
                    };
                    let start_point = |value| {
                        vec![ExpressionPoint {
                            offset_beats: 0.0,
                            value,
                        }]
                    };
                    active
                        .entry((channel, note))
                        .or_default()
                        .push_back(HeldNote {
                            start: tick,
                            velocity: vel,
                            curves: starts.map(start_point),
                        });
                } else if hi == 0x80 || hi == 0x90 {
                    // Note-on velocity 0 is a note-off with no velocity of its own.
                    let release_velocity = if hi == 0x80 {
                        vel
                    } else {
                        crate::midi_clip::DEFAULT_RELEASE_VELOCITY
                    };
                    let held = active.get_mut(&(channel, note)).and_then(|q| q.pop_front());
                    if let Some(held) = held {
                        let mut expressions = Vec::new();
                        for (kind, points) in SMF_KINDS.into_iter().zip(held.curves) {
                            if points.iter().all(|p| p.value == kind.default_value()) {
                                continue;
                            }
                            let mut curve = NoteExpression { kind, points };
                            curve.thin(kind.thin_tolerance());
                            expressions.push(curve);
                        }
                        notes.push(SmfNote {
                            note,
                            start_beat: held.start as f32 / division as f32,
                            length_beats: (tick - held.start).max(1) as f32 / division as f32,
                            velocity: held.velocity,
                            release_velocity,
                            expressions,
                        });
                    }
                }
            }
        }

        if truncated {
            warnings.push(format!(
                "track {} was truncated or malformed and stopped early",
                track_index + 1
            ));
        }
        pos = track_end;
    }

    if tunings_clamped {
        warnings.push(format!(
            "pitch bends beyond ±{MPE_WIDE_BEND_RANGE} semitones were clamped to it"
        ));
    }
    Ok((
        SmfContents {
            notes,
            tempo_bpm,
            time_signature,
            loop_end_beat,
            loop_start_beat,
        },
        warnings,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    /// The test-only counterpart of `Cursor::read_vlq`, kept separate
    /// and allowed to panic on malformed input: it only ever reads a
    /// buffer this same test just wrote itself, never foreign content,
    /// so a bug here should fail loudly, not degrade gracefully.
    fn read_vlq_from_own_output(data: &[u8], pos: &mut usize) -> u32 {
        let mut value = 0u32;
        loop {
            let b = data[*pos];
            *pos += 1;
            value = (value << 7) | (b & 0x7F) as u32;
            if b & 0x80 == 0 {
                break;
            }
        }
        value
    }

    /// A hand-built SMF: `header` as the MThd body, then one track of
    /// `events`.
    fn smf(header: &[u8], events: &[u8]) -> std::path::PathBuf {
        let mut data = b"MThd".to_vec();
        data.extend_from_slice(&(header.len() as u32).to_be_bytes());
        data.extend_from_slice(header);
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(events.len() as u32).to_be_bytes());
        data.extend_from_slice(events);
        let path = std::env::temp_dir().join(format!(
            "smf_hand_{}_{}.mid",
            std::process::id(),
            header.len() * 1000 + events.len()
        ));
        std::fs::write(&path, data).unwrap();
        path
    }

    /// One note, C4, a beat long at 480 ticks per beat.
    const ONE_NOTE: [u8; 9] = [0x00, 0x90, 60, 100, 0x83, 0x60, 0x80, 60, 0];

    /// The header's own length field is honoured: a longer MThd (allowed
    /// by the spec, for future fields) still finds the track after it.
    #[test]
    fn a_longer_header_is_skipped_by_its_own_length() {
        let header = [0, 0, 0, 1, 0x01, 0xE0, 0xAB, 0xCD];
        let path = smf(&header, &ONE_NOTE);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        std::fs::remove_file(path).ok();
    }

    /// Delta times summing past `u32::MAX` saturate rather than overflow
    /// (a panic in a debug build).
    #[test]
    fn huge_delta_times_saturate() {
        let mut events = Vec::new();
        for _ in 0..20 {
            // The largest VLQ delta, then a running-status-free no-op
            // (a zero-length text meta event).
            events.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0x01, 0x00]);
        }
        events.extend_from_slice(&ONE_NOTE);
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn round_trips_notes_and_tempo() {
        let dir = std::env::temp_dir().join(format!("smf_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        let notes_in = vec![
            SmfNote {
                note: 60,
                start_beat: 0.0,
                length_beats: 1.0,
                velocity: 100,
                release_velocity: 64,
                expressions: Vec::new(),
            },
            SmfNote {
                note: 64,
                start_beat: 0.5,
                length_beats: 0.5,
                velocity: 80,
                release_velocity: 64,
                expressions: Vec::new(),
            },
            SmfNote {
                note: 67,
                start_beat: 1.0,
                length_beats: 2.0,
                velocity: 127,
                release_velocity: 64,
                expressions: Vec::new(),
            },
        ];
        write_smf(&path, &notes_in, 140.0, TimeSignature::COMMON, None).unwrap();

        let (contents, warnings) = read_smf(&path).unwrap();
        let (notes_out, tempo_out) = (contents.notes, contents.tempo_bpm);
        assert_eq!(
            contents.loop_end_beat, None,
            "no loop point written, none read"
        );
        assert!(
            warnings.into_status_message("test").is_none(),
            "a well-formed file we just wrote ourselves should never produce a warning"
        );
        assert_eq!(notes_out.len(), 3);
        assert!(approx(tempo_out.unwrap(), 140.0), "tempo: {:?}", tempo_out);

        let mut sorted: Vec<&SmfNote> = notes_out.iter().collect();
        sorted.sort_by(|a, b| a.start_beat.partial_cmp(&b.start_beat).unwrap());

        assert_eq!(sorted[0].note, 60);
        assert!(approx(sorted[0].start_beat, 0.0));
        assert!(approx(sorted[0].length_beats, 1.0));
        assert_eq!(sorted[0].velocity, 100);

        assert_eq!(sorted[1].note, 64);
        assert!(approx(sorted[1].start_beat, 0.5));
        assert!(approx(sorted[1].length_beats, 0.5));
        assert_eq!(sorted[1].velocity, 80);

        assert_eq!(sorted[2].note, 67);
        assert!(approx(sorted[2].start_beat, 1.0));
        assert!(approx(sorted[2].length_beats, 2.0));
        assert_eq!(sorted[2].velocity, 127);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_release_velocity_round_trips_through_the_note_off() {
        let dir = std::env::temp_dir().join(format!("smf_test_release_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("release.mid");
        let note = |pitch, start, release_velocity| SmfNote {
            note: pitch,
            start_beat: start,
            length_beats: 1.0,
            velocity: 90,
            release_velocity,
            expressions: Vec::new(),
        };
        let notes = vec![note(60, 0.0, 100), note(62, 2.0, 0), note(64, 4.0, 64)];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let (contents, _) = read_smf(&path).unwrap();
        let releases: Vec<(u8, u8)> = contents
            .notes
            .iter()
            .map(|n| (n.note, n.release_velocity))
            .collect();
        assert_eq!(releases, [(60, 100), (62, 0), (64, 64)]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A note-on with velocity 0 ends a note without saying how fast.
    #[test]
    fn a_note_ended_by_a_zero_velocity_note_on_releases_at_the_default() {
        let events = [
            0x00, 0x90, 60, 100, // note on
            0x83, 0x60, 0x90, 60, 0, // 480 ticks later: note on, velocity 0
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.notes.len(), 1);
        assert_eq!(contents.notes[0].release_velocity, 64);
        std::fs::remove_file(path).ok();
    }

    /// A clip's loop point is stored as a standard Marker meta event
    /// (`FF 06`, text "loopEnd") and read back from it -- even past the
    /// last note, where the file is padded to cover it.
    #[test]
    fn a_loop_point_round_trips_as_a_standard_loop_end_marker() {
        let dir = std::env::temp_dir().join(format!("smf_test_loop_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("loop.mid");
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        write_smf(
            &path,
            &notes,
            120.0,
            TimeSignature::COMMON,
            Some((0.0, 6.5)),
        )
        .unwrap();

        let data = std::fs::read(&path).unwrap();
        let marker = [&[0xFF, 0x06, 7][..], b"loopEnd"].concat();
        assert!(
            data.windows(marker.len()).any(|w| w == marker.as_slice()),
            "the loop point must be a plain FF 06 Marker named loopEnd"
        );
        let (contents, warnings) = read_smf(&path).unwrap();
        assert!(warnings.into_status_message("test").is_none());
        assert_eq!(contents.loop_end_beat, Some(6.5));
        assert_eq!(
            contents.loop_start_beat, None,
            "a loop from the clip's start writes no loopStart"
        );
        assert_eq!(contents.notes.len(), 1);

        write_smf(
            &path,
            &notes,
            120.0,
            TimeSignature::COMMON,
            Some((4.0, 8.0)),
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        let marker = [&[0xFF, 0x06, 9][..], b"loopStart"].concat();
        assert!(data.windows(marker.len()).any(|w| w == marker.as_slice()));
        let (contents, _) = read_smf(&path).unwrap();
        assert_eq!(contents.loop_start_beat, Some(4.0));
        assert_eq!(contents.loop_end_beat, Some(8.0));

        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let data = std::fs::read(&path).unwrap();
        assert!(
            !data.windows(2).any(|w| w == [0xFF, 0x06]),
            "no loop point, no marker"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The file's total length in ticks: every event's delta, End of Track
    /// included.
    fn total_track_ticks(path: &Path) -> u32 {
        let data = std::fs::read(path).unwrap();
        let track_len = u32::from_be_bytes(data[18..22].try_into().unwrap()) as usize;
        let track = &data[22..22 + track_len];
        let mut pos = 0usize;
        let mut total_ticks = 0u32;
        while pos < track.len() {
            total_ticks += read_vlq_from_own_output(track, &mut pos);
            let status = track[pos];
            pos += 1;
            if status == 0xFF {
                let meta_type = track[pos];
                pos += 1;
                let len = read_vlq_from_own_output(track, &mut pos) as usize;
                pos += len;
                if meta_type == 0x2F {
                    break; // end of track
                }
            } else {
                pos += 2; // note on/off: two data bytes
            }
        }
        total_ticks
    }

    #[test]
    fn pads_length_to_a_whole_bar() {
        let dir = std::env::temp_dir().join(format!("smf_test_bar_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        // A note ending at beat 1.5, in 4/4 (bars are 4 beats) — the file
        // should run to the end of bar 1 (beat 4), not stop right after
        // the note, so total ticks == 4 beats * TICKS_PER_QUARTER.
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.5,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        assert_eq!(
            total_track_ticks(&path),
            4 * TICKS_PER_QUARTER,
            "expected padding out to a full 4/4 bar"
        );

        // In eighth meters a bar is num/2 quarters: a note ending at 4.0
        // fills two bars of 6/8 (6 quarters) and two of 7/8 (7 quarters).
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 3.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        for (meter, quarters) in [((6, 8), 6), ((7, 8), 7), ((3, 2), 6)] {
            let ts = TimeSignature::new(meter.0, meter.1);
            write_smf(&path, &notes, 120.0, ts, None).unwrap();
            assert_eq!(
                total_track_ticks(&path),
                quarters * TICKS_PER_QUARTER,
                "{ts:?}"
            );
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_time_signature_round_trips_as_a_standard_meta_event() {
        let dir = std::env::temp_dir().join(format!("smf_test_meter_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("meter.mid");
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        // FF 58 04 nn dd cc bb: dd is log2 of the denominator, cc the
        // MIDI clocks in one beat unit (12 for an eighth).
        for (num, den, bytes) in [
            (4, 4, [4u8, 2, 24, 8]),
            (6, 8, [6, 3, 12, 8]),
            (7, 8, [7, 3, 12, 8]),
            (2, 2, [2, 1, 48, 8]),
        ] {
            let ts = TimeSignature::new(num, den);
            write_smf(&path, &notes, 120.0, ts, None).unwrap();
            let data = std::fs::read(&path).unwrap();
            let event = [&[0xFF, 0x58, 0x04][..], &bytes].concat();
            assert!(
                data.windows(event.len()).any(|w| w == event.as_slice()),
                "{num}/{den}"
            );
            let (contents, warnings) = read_smf(&path).unwrap();
            assert!(warnings.into_status_message("test").is_none());
            assert_eq!(contents.time_signature, Some(ts));
            assert_eq!(contents.notes.len(), 1);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_data_byte_with_the_high_bit_set_is_reported_and_never_becomes_a_note() {
        let dir = std::env::temp_dir().join(format!("smf_test_highbit_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");
        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let mut data = std::fs::read(&path).unwrap();
        let at = data.windows(3).position(|w| w == [0x90, 60, 100]).unwrap();
        data[at + 1] = 200;
        std::fs::write(&path, &data).unwrap();

        let (contents, warnings) = read_smf(&path).unwrap();
        assert!(
            contents.notes.is_empty(),
            "a key >= 128 must not become a note"
        );
        assert!(warnings.into_status_message("test").is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncated_track_reports_a_warning_and_keeps_notes_parsed_before_the_cut() {
        let dir = std::env::temp_dir().join(format!("smf_test_trunc_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        let notes = vec![SmfNote {
            note: 60,
            start_beat: 0.0,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();

        // Chop the last 3 bytes off a well-formed file -- lands mid-event
        // (the end-of-track meta event, at minimum), simulating a file
        // truncated by a crash mid-write or a bad download.
        let mut data = std::fs::read(&path).unwrap();
        data.truncate(data.len() - 3);
        std::fs::write(&path, &data).unwrap();

        let (_contents, warnings) = read_smf(&path).unwrap();
        assert!(
            warnings.into_status_message("test").is_some(),
            "a truncated track must be reported, not silently accepted"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn garbage_after_a_valid_header_does_not_panic() {
        let dir = std::env::temp_dir().join(format!("smf_test_garbage_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.mid");

        // A real header claiming one track, followed by a track chunk
        // whose own declared length reaches past the end of the file,
        // and whose actual bytes are meaningless.
        let mut data = Vec::new();
        data.extend_from_slice(b"MThd");
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&480u16.to_be_bytes());
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&1000u32.to_be_bytes()); // claims far more than is actually present
        data.extend_from_slice(&[0x00, 0x90, 0xFF]); // a lone, incomplete note-on
        std::fs::write(&path, &data).unwrap();

        let (_contents, warnings) = read_smf(&path).unwrap();
        assert!(warnings.into_status_message("test").is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    // ------------------------------------------------------------------ MPE

    fn mpe_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("smf_mpe_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tuned(note: u8, start: f32, length: f32, tuning: f32, pressure: f32) -> SmfNote {
        SmfNote {
            note,
            start_beat: start,
            length_beats: length,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }
        .with(NoteExpressionKind::Tuning, &[(0.0, tuning)])
        .with(NoteExpressionKind::Pressure, &[(0.0, pressure)])
    }

    impl SmfNote {
        /// This note with `kind`'s curve set to `(offset, value)` points.
        fn with(mut self, kind: NoteExpressionKind, points: &[(f32, f32)]) -> Self {
            self.expressions.retain(|e| e.kind != kind);
            if points.iter().any(|p| p.1 != kind.default_value()) {
                self.expressions.push(NoteExpression {
                    kind,
                    points: points
                        .iter()
                        .map(|&(offset_beats, value)| ExpressionPoint {
                            offset_beats,
                            value,
                        })
                        .collect(),
                });
            }
            self
        }

        /// The curve of `kind` as `(offset, value)` pairs.
        fn pairs(&self, kind: NoteExpressionKind) -> Vec<(f32, f32)> {
            self.curve(kind)
                .iter()
                .map(|p| (p.offset_beats, p.value))
                .collect()
        }

        /// The value at the note's start.
        fn at_start(&self, kind: NoteExpressionKind) -> f32 {
            self.curve(kind)
                .first()
                .map_or(kind.default_value(), |p| p.value)
        }
    }

    /// Written and read back, sorted by start then pitch.
    fn round_trip(tag: &str, notes: &[SmfNote]) -> (Vec<SmfNote>, String) {
        let dir = mpe_dir(tag);
        let path = dir.join("t.mid");
        write_smf(&path, notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let (mut contents, warnings) = read_smf(&path).unwrap();
        contents.notes.sort_by(|a, b| {
            (a.start_beat, a.note)
                .partial_cmp(&(b.start_beat, b.note))
                .unwrap()
        });
        std::fs::remove_dir_all(&dir).ok();
        (
            contents.notes,
            warnings.into_status_message("x").unwrap_or_default(),
        )
    }

    #[test]
    fn overlapping_and_duplicate_notes_of_one_key_all_survive_a_round_trip() {
        let notes = [
            tuned(60, 0.0, 2.0, 0.0, 0.0),
            tuned(60, 1.0, 2.0, 0.0, 0.0),
            tuned(64, 4.0, 1.0, 0.0, 0.0),
            tuned(64, 4.0, 1.0, 0.0, 0.0),
        ];
        let (read, _) = round_trip("overlap", &notes);
        let spans: Vec<_> = read
            .iter()
            .map(|n| (n.note, n.start_beat, n.length_beats))
            .collect();
        assert_eq!(
            spans,
            [
                (60, 0.0, 2.0),
                (60, 1.0, 2.0),
                (64, 4.0, 1.0),
                (64, 4.0, 1.0)
            ]
        );
    }

    #[test]
    fn a_file_without_tuning_or_pressure_is_plain_midi_on_one_channel() {
        let dir = mpe_dir("plain");
        let path = dir.join("t.mid");
        let notes = [tuned(60, 0.0, 1.0, 0.0, 0.0), tuned(64, 1.0, 1.0, 0.0, 0.0)];
        write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let data = std::fs::read(&path).unwrap();
        for on in [[0x90, 60, 100], [0x90, 64, 100]] {
            assert_eq!(
                data.windows(3).filter(|w| *w == on).count(),
                1,
                "{on:02x?} on channel 1"
            );
        }
        assert!(
            !data.windows(3).any(|w| w == [0xB0, 101, 0]),
            "no MPE configuration in a plain file"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tuning_and_pressure_round_trip_as_mpe() {
        let notes = [
            tuned(36, 0.0, 0.5, 3.0, 0.0),
            tuned(38, 0.0, 0.5, -12.0, 0.5),
            tuned(42, 0.5, 0.25, 0.0, 0.0),
        ];
        let (back, warnings) = round_trip("basic", &notes);
        assert!(warnings.is_empty(), "{warnings}");
        let got: Vec<(u8, f32, f32)> = back
            .iter()
            .map(|n| {
                (
                    n.note,
                    n.at_start(NoteExpressionKind::Tuning),
                    n.at_start(NoteExpressionKind::Pressure),
                )
            })
            .collect();
        assert_eq!(
            got,
            [(36, 3.0, 0.0), (38, -12.0, 64.0 / 127.0), (42, 0.0, 0.0)]
        );
    }

    #[test]
    fn same_key_notes_back_to_back_keep_their_own_tunings() {
        // Each clipped at the next, as the Groovebox writes them: off, bend, on at one tick.
        let notes: Vec<SmfNote> = (0..8)
            .map(|i| tuned(36, i as f32 * 0.25, 0.25, i as f32 - 4.0, 0.0))
            .collect();
        let (back, _) = round_trip("same_key", &notes);
        assert_eq!(back.len(), 8);
        for (i, n) in back.iter().enumerate() {
            assert_eq!(
                n.at_start(NoteExpressionKind::Tuning),
                i as f32 - 4.0,
                "note {i}"
            );
            assert!(
                (n.length_beats - 0.25).abs() < 1e-4,
                "note {i}: {}",
                n.length_beats
            );
        }
    }

    #[test]
    fn sixteen_tuned_notes_at_once_share_a_channel_and_still_read_back() {
        let notes: Vec<SmfNote> = (0..16)
            .map(|i| tuned(40 + i as u8, i as f32 * 0.01, 4.0, (i % 12) as f32, 0.0))
            .collect();
        let (back, _) = round_trip("sixteen", &notes);
        assert_eq!(back.len(), 16);
        for (i, n) in back.iter().enumerate() {
            assert_eq!(
                n.at_start(NoteExpressionKind::Tuning),
                (i % 12) as f32,
                "note {i}"
            );
        }
    }

    /// A file from another DAW: the configuration message, a ±48 bend range (the MPE
    /// default for member channels), a bend that moves inside a held note, pressure that
    /// arrives after a note-on, and an untuned note on the master channel.
    #[test]
    fn a_third_party_mpe_file_reads_its_bends_as_points_in_each_note() {
        let mut events = vec![
            0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 6, 0x00, 0xB0, 6, 15, // MCM: 15 members
            // Channel 2: a quarter of +48 up (+12), then the note.
            0x00, 0xE1, 0x00, 0x50, // 0x50 << 7 = 10240 = 8192 + 2048
            0x00, 0x91, 60, 100,
        ];
        events.extend_from_slice(&[
            0x60, 0xE1, 0x00, 0x60, // a bend inside the held note: a point at 0.2 beat
            0x00, 0xD2, 90, // pressure on channel 3, before its note
            0x00, 0x92, 62, 80, // channel 3's note takes it
            0x10, 0xD1, 127, // channel 2's pressure after its note-on: taken
            0x00, 0x90, 64, 70, // the master channel: plain
            0x81, 0x00, 0x81, 60, 64, 0x00, 0x82, 62, 64, 0x00, 0x80, 64, 64, 0x00, 0xFF, 0x2F,
            0x00,
        ]);
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (mut contents, warnings) = read_smf(&path).unwrap();
        std::fs::remove_file(&path).ok();
        contents.notes.sort_by_key(|n| n.note);
        let got: Vec<(u8, f32, f32)> = contents
            .notes
            .iter()
            .map(|n| {
                (
                    n.note,
                    n.at_start(NoteExpressionKind::Tuning),
                    n.at_start(NoteExpressionKind::Pressure),
                )
            })
            .collect();
        assert_eq!(
            got,
            [(60, 12.0, 0.0), (62, 0.0, 90.0 / 127.0), (64, 0.0, 0.0)]
        );
        assert_eq!(
            contents.notes[0].pairs(NoteExpressionKind::Tuning),
            [(0.0, 12.0), (0.2, 24.0)]
        );
        assert_eq!(
            contents.notes[0].pairs(NoteExpressionKind::Pressure),
            [(0.0, 0.0), (112.0 / 480.0, 1.0)]
        );
        assert!(warnings.into_status_message("x").is_none());
    }

    fn kind_curve(note: &SmfNote, kind: NoteExpressionKind) -> Vec<(f32, f32)> {
        note.pairs(kind)
    }

    #[test]
    fn tuning_pressure_and_brightness_curves_round_trip_through_the_file() {
        use NoteExpressionKind as K;
        let bright = |cc: u8| crate::midi_clip::brightness_from_cc74(cc);
        let tuning = [(0.0, 1.0), (0.25, 2.5), (0.5, -1.0), (1.0, 0.0), (1.5, 3.0)];
        let pressure = [(0.0, 0.0), (0.25, 20.0 / 127.0), (0.5, 90.0 / 127.0)];
        let brightness = [(0.0, bright(40)), (0.75, bright(100)), (1.25, bright(10))];
        let note = tuned(60, 0.0, 2.0, 0.0, 0.0)
            .with(K::Tuning, &tuning)
            .with(K::Pressure, &pressure)
            .with(K::Brightness, &brightness);
        let (back, warnings) = round_trip("curves", &[note, tuned(64, 2.0, 1.0, 0.0, 0.0)]);
        assert_eq!(warnings, "");
        assert_eq!(kind_curve(&back[0], K::Tuning), tuning);
        assert_eq!(kind_curve(&back[0], K::Pressure), pressure);
        assert_eq!(kind_curve(&back[0], K::Brightness), brightness);
        assert!(back[1].expressions.is_empty());
    }

    #[test]
    fn a_plus_and_minus_twenty_four_semitone_slide_round_trips_with_the_wide_range() {
        use NoteExpressionKind as K;
        let slide = [(0.0, -24.0), (0.5, 0.0), (1.0, 24.0)];
        let note = tuned(60, 0.0, 2.0, 0.0, 0.0).with(K::Tuning, &slide);
        let dir = mpe_dir("slide");
        let path = dir.join("t.mid");
        write_smf(&path, &[note], 120.0, TimeSignature::COMMON, None).unwrap();
        let data = std::fs::read(&path).unwrap();
        // RPN 0 data entry: 48 semitones on the first member channel.
        assert!(data.windows(3).any(|w| w == [0xB1, 6, 48]));
        let (contents, _) = read_smf(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(kind_curve(&contents.notes[0], K::Tuning), slide);
    }

    #[test]
    fn a_curve_starting_neutral_and_rising_keeps_its_first_point() {
        use NoteExpressionKind as K;
        let rise = [(0.0, 0.0), (0.5, 0.8)];
        let note = tuned(60, 0.0, 1.0, 0.0, 0.0).with(K::Pressure, &rise);
        let (back, _) = round_trip("rise", &[note]);
        let got = kind_curve(&back[0], K::Pressure);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (0.0, 0.0));
        assert_eq!(got[1].0, 0.5);
        assert!((got[1].1 - 0.8).abs() < 0.005);
    }

    #[test]
    fn notes_sharing_a_member_channel_keep_start_values_and_lose_in_note_points() {
        use NoteExpressionKind as K;
        // Sixteen at once: the sixteenth shares the channel of the one that frees soonest.
        let notes: Vec<SmfNote> = (0..16)
            .map(|i| {
                tuned(40 + i as u8, i as f32 * 0.01, 4.0, 1.0, 0.0)
                    .with(K::Tuning, &[(0.0, 1.0), (1.0, 5.0)])
            })
            .collect();
        let dir = mpe_dir("shared");
        let path = dir.join("t.mid");
        let warning = write_smf(&path, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let (mut contents, _) = read_smf(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let warning = warning.expect("one warning");
        assert!(warning.contains("sharing an MPE channel"), "{warning}");
        contents.notes.sort_by_key(|n| n.note);
        let with_curve = contents
            .notes
            .iter()
            .filter(|n| n.pairs(K::Tuning).len() == 2)
            .count();
        // The two sharing a channel (the first and the sixteenth) are flat at their start.
        assert_eq!(with_curve, 14);
        for n in &contents.notes {
            assert!(n.at_start(K::Tuning) != 0.0);
        }
    }

    #[test]
    fn a_dense_in_note_bend_stream_is_thinned_to_the_point_cap() {
        let mut events = vec![
            0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 6, 0x00, 0xB0, 6, 15, 0x00, 0x91, 60, 100,
        ];
        for i in 0..3000u32 {
            let value = 8192 + (i % 2000) * 3;
            events.extend_from_slice(&[0x01, 0xE1, (value & 0x7F) as u8, (value >> 7) as u8]);
        }
        events.extend_from_slice(&[0x01, 0x81, 60, 64, 0x00, 0xFF, 0x2F, 0x00]);
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, _) = read_smf(&path).unwrap();
        std::fs::remove_file(&path).ok();
        let n = contents.notes[0].curve(NoteExpressionKind::Tuning).len();
        assert!(
            (2..=crate::midi_clip::MAX_EXPRESSION_POINTS).contains(&n),
            "{n}"
        );
    }

    #[test]
    fn a_file_without_curves_is_written_as_plain_midi_bytes() {
        let dir = mpe_dir("bytes");
        let path = dir.join("t.mid");
        write_smf(
            &path,
            &[tuned(60, 0.0, 1.0, 0.0, 0.0)],
            120.0,
            TimeSignature::COMMON,
            None,
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let track = &data[22..];
        assert_eq!(
            track,
            [
                0x00, 0xFF, 0x51, 3, 0x07, 0xA1, 0x20, // 120 bpm
                0x00, 0xFF, 0x58, 4, 4, 2, 24, 8, // 4/4
                0x00, 0x90, 60, 100, // note-on
                0x83, 0x60, 0x80, 60, 64, // off after 480 ticks
                0x8B, 0x20, 0xFF, 0x2F, 0x00, // end of track at four beats
            ]
        );
    }

    #[test]
    fn a_bend_past_forty_eight_semitones_is_clamped_with_a_warning() {
        let events = [
            0x00, 0xB0, 101, 0, 0x00, 0xB0, 100, 6, 0x00, 0xB0, 6, 15, 0x00, 0xB1, 101, 0, 0x00,
            0xB1, 100, 0, 0x00, 0xB1, 6, 96, 0x00, 0xE1, 0x7F, 0x7F, // about +96
            0x00, 0x91, 60, 100, 0x60, 0x81, 60, 64, 0x00, 0xFF, 0x2F, 0x00,
        ];
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, warnings) = read_smf(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(contents.notes[0].at_start(NoteExpressionKind::Tuning), 48.0);
        let message = warnings.into_status_message("x").unwrap_or_default();
        assert!(message.contains("clamped"), "{message}");
    }

    #[test]
    fn without_an_mpe_configuration_channel_bends_are_not_note_tunings() {
        let events = [
            0x00, 0xE1, 0x00, 0x50, 0x00, 0x91, 60, 100, 0x60, 0x81, 60, 64, 0x00, 0xFF, 0x2F, 0x00,
        ];
        let path = smf(&[0, 0, 0, 1, 0x01, 0xE0], &events);
        let (contents, warnings) = read_smf(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(contents.notes[0].at_start(NoteExpressionKind::Tuning), 0.0);
        assert!(warnings.into_status_message("x").is_none());
    }

    #[test]
    fn brightness_and_a_wide_tuning_round_trip_as_mpe() {
        let bright = tuned(60, 0.0, 1.0, 24.0, 0.0);
        let want =
            crate::midi_clip::brightness_from_cc74(crate::midi_clip::cc74_from_brightness(0.8));
        let bright = bright.with(NoteExpressionKind::Brightness, &[(0.0, want)]);
        let plain = tuned(64, 1.0, 1.0, 0.0, 0.0);
        let (back, warnings) = round_trip("bright", &[bright, plain]);
        assert_eq!(warnings, "");
        assert_eq!(back[0].at_start(NoteExpressionKind::Tuning), 24.0);
        assert_eq!(back[0].at_start(NoteExpressionKind::Brightness), want);
        assert!((want - 0.8).abs() < 0.01);
        assert_eq!(back[1].at_start(NoteExpressionKind::Brightness), 0.5);
    }

    #[test]
    fn a_neutral_brightness_alone_does_not_make_a_file_mpe() {
        let dir = mpe_dir("bright_plain");
        let path = dir.join("t.mid");
        write_smf(
            &path,
            &[tuned(60, 0.0, 1.0, 0.0, 0.0)],
            120.0,
            TimeSignature::COMMON,
            None,
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(!data.windows(3).any(|w| w == [0xB1, 74, 64]));
        assert!(!data.windows(2).any(|w| w == [0xB1, 101]));
    }

    /// The tempo meta events of a written file, as `(absolute tick, micros per quarter)`.
    fn tempo_events(path: &Path) -> Vec<(u32, u32)> {
        let data = std::fs::read(path).unwrap();
        let mut pos = data.windows(4).position(|w| w == b"MTrk").unwrap() + 8;
        let (mut tick, mut out) = (0u32, Vec::new());
        let mut status = 0u8;
        loop {
            tick += read_vlq_from_own_output(&data, &mut pos);
            let b = data[pos];
            if b == 0xFF {
                let (kind, len) = (data[pos + 1], data[pos + 2] as usize);
                if kind == 0x51 {
                    let d = &data[pos + 3..pos + 6];
                    out.push((tick, u32::from_be_bytes([0, d[0], d[1], d[2]])));
                }
                pos += 3 + len;
                if kind == 0x2F {
                    return out;
                }
            } else {
                if b & 0x80 != 0 {
                    status = b;
                    pos += 1;
                }
                pos += if (0xC0..0xE0).contains(&status) { 1 } else { 2 };
            }
        }
    }

    fn ramp_note(start: f32) -> SmfNote {
        SmfNote {
            note: 60,
            start_beat: start,
            length_beats: 1.0,
            velocity: 100,
            release_velocity: 64,
            expressions: Vec::new(),
        }
    }

    #[test]
    fn a_clip_mid_written_under_a_ramp_carries_its_tempo_changes() {
        use crate::tempo_map::{Segment, TempoMap};
        let seg = |start_beat, end_beat, from_bpm, to_bpm| Segment {
            start_beat,
            end_beat,
            from_bpm,
            to_bpm,
            start_secs: 0.0,
        };
        let map = TempoMap::new(
            120.0,
            vec![
                seg(0.0, 4.0, 120.0, 120.0),
                seg(4.0, 12.0, 120.0, 180.0),
                seg(12.0, 40.0, 180.0, 180.0),
            ],
        );
        let path = std::env::temp_dir().join(format!("smf_ramp_{}.mid", std::process::id()));
        // The clip sits at song beat 2: the ramp starts at its beat 2 and ends at its beat 10.
        let notes = [ramp_note(0.0), ramp_note(15.0)];
        write_smf(
            &path,
            &notes,
            ClipTempo::seen_from(&map, 2.0),
            TimeSignature::COMMON,
            None,
        )
        .unwrap();
        let events = tempo_events(&path);
        std::fs::remove_file(&path).ok();
        assert_eq!(events[0], (0, 500_000), "the tempo where the clip starts");
        assert_eq!(
            *events.last().unwrap(),
            (4800, 333_333),
            "180 BPM from beat 10"
        );
        let bpm = |m: u32| 60_000_000.0 / f64::from(m);
        for pair in events.windows(2) {
            assert!(pair[0].0 < pair[1].0, "ticks rise: {events:?}");
            assert!(
                (bpm(pair[1].1) - bpm(pair[0].1)).abs() <= RAMP_STEP_BPM + 0.01,
                "a step is within half a BPM: {pair:?}"
            );
        }
        for &(tick, micros) in &events {
            let song_beat = 2.0 + f64::from(tick) / f64::from(TICKS_PER_QUARTER);
            assert!(
                (bpm(micros) - map.bpm_at(song_beat)).abs() <= RAMP_STEP_BPM + 0.01,
                "tick {tick}: {} vs {}",
                bpm(micros),
                map.bpm_at(song_beat)
            );
        }
        assert!(events.len() > 100, "the ramp is stepped: {}", events.len());
    }

    #[test]
    fn a_flat_song_writes_the_same_mid_bytes_as_before() {
        let dir = std::env::temp_dir();
        let (a, b) = (
            dir.join(format!("smf_flat_a_{}.mid", std::process::id())),
            dir.join(format!("smf_flat_b_{}.mid", std::process::id())),
        );
        let notes = [ramp_note(0.0), ramp_note(5.5)];
        write_smf(&a, &notes, 120.0, TimeSignature::COMMON, None).unwrap();
        let flat = ClipTempo::seen_from(&crate::tempo_map::TempoMap::flat(120.0), 9.0);
        write_smf(&b, &notes, flat, TimeSignature::COMMON, None).unwrap();
        let (bytes_a, bytes_b) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        std::fs::remove_file(&a).ok();
        std::fs::remove_file(&b).ok();
        assert_eq!(bytes_a, bytes_b);
        // The header every file had: one tempo (500000 micros) and the meter, then the notes.
        let header = [
            0, 0xFF, 0x51, 3, 0x07, 0xA1, 0x20, 0, 0xFF, 0x58, 4, 4, 2, 24, 8,
        ];
        assert_eq!(&bytes_a[22..22 + header.len()], &header);
    }
}
